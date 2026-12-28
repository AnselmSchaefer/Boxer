use laravel::http::middleware::{LimitBody, Timeout};
use laravel::prelude::*;

use crate::http::{handlers, middleware::same_origin};

/// Registered in the `api` group, so every path gets the `/api` prefix.
pub fn api(route: &mut Router) {
    route.middleware(same_origin).group(|route| {
        // relate bounds each statement itself (BOXER_QUERY_TIMEOUT) and really stops it;
        // Laravel's 30 s limit would only stop waiting.
        route.post("/cypher", handlers::cypher).middleware(Timeout::none());
        route.post("/layout", handlers::layout).middleware(LimitBody::megabytes(420)).middleware(Timeout::none());
        route.post("/stop", handlers::stop);
        route.get("/schema", handlers::schema);
    });
}
