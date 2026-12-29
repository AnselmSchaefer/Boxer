//! Page-lifetime Polder bindings. The graph, layout and frame buffers stay outside
//! the reactive runtime. Only discrete user actions and result changes notify it.

use crate::app::{App, with_app};
use crate::graph::Pick;
use crate::host::El;
use crate::panels::Sort;
use polder_runtime::{Derived, DomElement, Signal, ViewScope, create_effect};
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Graph,
    Table,
    Plan,
}

impl Tab {
    fn name(self) -> &'static str {
        match self {
            Self::Graph => "graph",
            Self::Table => "table",
            Self::Plan => "plan",
        }
    }
}

#[derive(PartialEq)]
pub enum Query {
    Running(f64),
    Stopping(f64),
    Finished(Vec<String>),
}

impl Query {
    pub fn started(&self) -> Option<f64> {
        match self {
            Self::Running(t) | Self::Stopping(t) => Some(*t),
            Self::Finished(_) => None,
        }
    }

    fn summary(&self) -> String {
        match self {
            Self::Running(_) => "Running …".into(),
            Self::Stopping(_) => "Stopping …".into(),
            Self::Finished(parts) => parts.join(" · "),
        }
    }
}

#[derive(Default)]
pub struct Hidden {
    pub labels: HashSet<String>,
    pub types: HashSet<String>,
}

#[derive(Clone, Copy)]
pub struct Ui {
    pub query: Signal<Query>,
    pub summary: Derived<String>,
    pub message: Signal<(String, bool)>,
    pub timing: Signal<String>,
    pub tab: Signal<Tab>,
    pub sort: Signal<Sort>,
    pub moving: Signal<bool>,
    pub paused: Signal<bool>,
    pub fast_zoom: Signal<bool>,
    pub selection: Signal<Option<Pick>>,
    pub styling: Signal<Option<String>>,
    pub hidden: Signal<Hidden>,
    pub history: Signal<Vec<String>>,
}

impl Ui {
    pub fn new(fast_zoom: bool, history: Vec<String>) -> Self {
        let query = Signal::new(Query::Finished(Vec::new()));
        Self {
            query,
            summary: Derived::new(move || query.with(Query::summary)),
            message: Signal::new((String::new(), false)),
            timing: Signal::new(String::new()),
            tab: Signal::new(Tab::Graph),
            sort: Signal::new(Sort::Original),
            moving: Signal::new(false),
            paused: Signal::new(false),
            fast_zoom: Signal::new(fast_zoom),
            selection: Signal::new(None),
            styling: Signal::new(None),
            hidden: Signal::new(Hidden::default()),
            history: Signal::new(history),
        }
    }

    pub fn pause_label(self) -> &'static str {
        if self.paused.get() {
            "Resume layout"
        } else {
            "Pause layout"
        }
    }

    pub fn zoom_label(self) -> &'static str {
        if self.fast_zoom.get() {
            "Zoom: fast"
        } else {
            "Zoom: crisp"
        }
    }

    /// Register these after installing App. Polder runs each effect once on mount.
    pub fn bind(self, scope: &mut ViewScope<El>, result: El, message: El, zoom: El) {
        let main = scope.root.clone();
        let on_off = |on| if on { "on" } else { "off" };
        scope.push_effect(create_effect(move || {
            main.set_attr("data-running", on_off(self.query.with(Query::started).is_some()));
        }));
        let tabs = result.clone();
        scope.push_effect(create_effect(move || tabs.set_attr("data-tab", self.tab.get().name())));
        scope.push_effect(create_effect(move || {
            result.set_attr("data-moving", on_off(self.moving.get()))
        }));
        scope.push_effect(create_effect(move || {
            let (text, error) = self.message.get();
            message.set_class(if error { "error" } else { "" });
            message.set_text(&text);
        }));
        scope.push_effect(create_effect(move || {
            zoom.set_class(if self.fast_zoom.get() { "on" } else { "" });
        }));
        scope.push_effect(create_effect(move || {
            let sort = self.sort.get();
            with_app(|app| app.table.sort(sort));
        }));
        scope.push_effect(create_effect(move || {
            let pick = self.selection.get();
            with_app(|app| app.render_inspector(pick));
        }));
        scope.push_effect(create_effect(move || {
            let label = self.styling.get();
            with_app(|app| app.show_choices(label.as_deref()));
        }));
        scope.push_effect(create_effect(move || {
            with_app(App::update_visibility);
        }));
        scope.push_effect(create_effect(move || {
            with_app(App::update_history);
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_state_drives_summary_and_retains_start_until_finished() {
        let ui = Ui::new(false, vec![]);
        ui.query.set(Query::Running(12.5));
        assert_eq!(ui.summary.get(), "Running …");
        ui.query.set(Query::Stopping(12.5));
        assert_eq!(ui.summary.get(), "Stopping …");
        assert_eq!(ui.query.with(Query::started), Some(12.5));
        ui.query.set(Query::Finished(vec!["3 rows".into(), "2 nodes".into()]));
        assert_eq!(ui.summary.get(), "3 rows · 2 nodes");
        assert_eq!(ui.query.with(Query::started), None);
    }
}
