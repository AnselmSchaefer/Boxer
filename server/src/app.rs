use laravel::Application;
use laravel::foundation::ApplicationBuilder;
use laravel::http::layer;
use laravel::http::middleware::HandleCors;
use tower_http::CompressionLevel;
use tower_http::compression::CompressionLayer;

use crate::graph::{BoxerConfig, Graph};
use crate::http::middleware::isolate;
use crate::routes;

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_services(|app| {
            // Opening replays the log and may load sample data: synchronous work.
            app.singleton(async |app| {
                let config = app.config().section::<BoxerConfig>().clone();
                laravel::task::spawn_blocking(move || Graph::open(config)).await?
            });
        })
        .with_routing(|routing, _| {
            routing.api(routes::api).health("/up");
        })
        .with_middleware(|middleware, _| {
            // By default Laravel lets every website call `/api`. This API can change the
            // database, so only Boxer's own page may (see also `middleware::same_origin`).
            middleware.remove::<HandleCors>();
            // Global, so the static files in public/ get the headers too. First, so its `app`
            // timing covers the whole stack.
            middleware.prepend(isolate);
            // Outermost, so everything is compressed (zstd or gzip, whichever the client takes)
            // while it is being sent. Level 3: for 100,000 nodes, level 6 takes 2 to 4 times as long
            // and saves only a tenth.
            middleware.prepend(layer(CompressionLayer::new().quality(CompressionLevel::Precise(3))));
        })
        // Open the graph before the first request instead of during it.
        .booted(async |app| {
            app.resolve::<Graph>().await?;
            Ok(())
        })
}

pub fn create() -> Application {
    configure().create()
}
