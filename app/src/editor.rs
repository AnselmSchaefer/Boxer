//! The query editor: colours behind the text, completions below it, and the history.

use crate::app::App;
use crate::host;
use crate::syntax::{self, Kind};
use polder_runtime::DomElement;

const HISTORY: &str = "boxer.history";
const HISTORY_LEN: usize = 50;
const OFFERS: usize = 8;
/// Longer texts are not coloured: every key press colours the whole text again.
const COLOURED: usize = 20_000;
const LINES: std::ops::RangeInclusive<usize> = 4..=14;

pub fn load_history() -> Vec<String> {
    host::stored(HISTORY).and_then(|h| serde_json::from_str(&h).ok()).unwrap_or_default()
}

impl App {
    /// Puts a statement into the editor without running it.
    pub fn edit(&mut self, text: &str) {
        host::text_area("query").set_value(text);
        self.close_offers();
        self.paint();
    }

    /// Colours the text again and makes room for its lines.
    pub fn paint(&mut self) {
        let text = host::text_area("query").value();
        let paint = self.out.paint.clone();
        paint.0.replace_children();
        if text.len() > COLOURED {
            paint.set_text(&text);
        } else {
            for (kind, piece) in syntax::tokens(&text) {
                if kind == Kind::Plain && piece.is_empty() {
                    continue;
                }
                paint.append_child(&self.el("span", kind.css(), piece));
            }
        }
        // A last empty line has no height without something in it.
        paint.append_child(&self.el("span", "", "\n "));
        let lines = (text.matches('\n').count() + 1).clamp(*LINES.start(), *LINES.end());
        if lines != self.lines {
            self.lines = lines;
            self.out.query.set_attr("rows", &lines.to_string());
            // The graph gets the height the editor leaves (see --tall in style.css).
            self.out.main.set_attr("style", &format!("--lines:{lines}"));
            self.request_frame();
        }
        self.follow_scroll();
    }

    /// Keeps the colours under the text when the editor scrolls.
    pub fn follow_scroll(&self) {
        let area = host::text_area("query");
        let (x, y) = (-area.scroll_left(), -area.scroll_top());
        self.out.paint.set_attr("style", &format!("transform:translate({x}px,{y}px)"));
    }

    /// After typing: colours, and what could complete the word.
    pub fn typed(&mut self) {
        self.step = None;
        self.paint();
        let area = host::text_area("query");
        let text = area.value();
        let caret = syntax::byte_index(&text, area.selection_start() as usize);
        let (start, words) = syntax::complete(&text, caret, &self.known, OFFERS);
        self.offers = (start, words, 0);
        self.show_offers();
    }

    fn show_offers(&self) {
        let list = &self.out.suggest;
        list.0.replace_children();
        for (i, word) in self.offers.1.iter().enumerate() {
            let b = self.button(if i == self.offers.2 { "on" } else { "" }, word, "data-offer", &i.to_string());
            b.set_attr("tabindex", "-1");
            list.append_child(&b);
        }
        if !self.offers.1.is_empty() {
            list.append_child(&self.el("small", "", "Tab"));
        }
    }

    pub fn close_offers(&mut self) {
        self.offers = Default::default();
        self.show_offers();
    }

    /// Completes the word with one of the offers.
    pub fn accept(&mut self, which: usize) {
        let (start, words, _) = std::mem::take(&mut self.offers);
        if let Some(word) = words.get(which) {
            let area = host::text_area("query");
            let text = area.value();
            let caret = syntax::byte_index(&text, area.selection_start() as usize);
            let before = format!("{}{word}", &text[..start]);
            let at = syntax::utf16_index(&before, before.len()) as u32;
            area.set_value(&(before + &text[caret..]));
            area.set_selection_range(at, at);
            self.paint();
        }
        self.show_offers();
    }

    /// A key in the editor other than Ctrl+Enter; true if it is used up.
    pub fn editor_key(&mut self, key: &str, ctrl: bool, shift: bool) -> bool {
        if ctrl {
            return match key {
                "ArrowUp" => self.step_history(1),
                "ArrowDown" => self.step_history(-1),
                _ => false,
            };
        }
        let n = self.offers.1.len();
        if n == 0 || shift {
            return false;
        }
        match key {
            "Tab" => self.accept(self.offers.2),
            "Escape" => self.close_offers(),
            "ArrowDown" => {
                self.offers.2 = (self.offers.2 + 1) % n;
                self.show_offers();
            }
            "ArrowUp" => {
                self.offers.2 = (self.offers.2 + n - 1) % n;
                self.show_offers();
            }
            "ArrowLeft" | "ArrowRight" | "Home" | "End" => {
                self.close_offers();
                return false;
            }
            _ => return false,
        }
        true
    }

    /// Ctrl+Up goes to older statements, Ctrl+Down back to newer ones.
    fn step_history(&mut self, by: isize) -> bool {
        let next = self.step.map_or(-1, |s| s as isize) + by;
        if let Some(q) = usize::try_from(next).ok().and_then(|i| self.ui.history.with_untracked(|h| h.get(i).cloned())) {
            self.edit(&q);
            self.step = Some(next as usize);
        }
        true
    }

    pub fn remember(&mut self, query: &str) {
        self.step = None;
        self.ui.history.update(|history| {
            history.retain(|q| q != query);
            history.insert(0, query.to_string());
            history.truncate(HISTORY_LEN);
        });
        self.save_history();
    }

    pub fn clear_history(&mut self) {
        self.step = None;
        self.ui.history.set(Vec::new());
        self.save_history();
    }

    fn save_history(&self) {
        let json = self.ui.history.with_untracked(|history| serde_json::json!(history).to_string());
        host::store(HISTORY, &json);
    }

    /// The query itself is the key. Reuse its button when it moves to the front.
    pub fn update_history(&mut self) {
        let mut previous = std::mem::take(&mut self.history_rows);
        self.out.history.0.replace_children();
        let queries = self.ui.history;
        queries.with(|history| {
            for q in history {
                let b = previous.remove(q).unwrap_or_else(|| {
                    let one_line = q.split_whitespace().collect::<Vec<_>>().join(" ");
                    let b = self.button("past", &one_line, "data-edit", q);
                    b.set_attr("title", q);
                    b
                });
                self.out.history.append_child(&b);
                self.history_rows.insert(q.clone(), b);
            }
        });
        if self.history_rows.is_empty() {
            self.out.history.append_child(&self.el("p", "muted", "none yet"));
        } else {
            self.out.history.append_child(&self.button("link", "Clear history", "data-clear", ""));
        }
    }
}
