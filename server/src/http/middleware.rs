use std::time::Instant;

use laravel::http::{Next, Request, Response, middleware};

/// Cross-origin isolation (fine-grained `performance.now()` in Firefox), no caching, and an `app`
/// entry in `Server-Timing`: the time from this middleware to the finished response, so the
/// framework's share is visible next to `total`.
///
/// It also takes Laravel's `X-Content-Type-Options: nosniff` off `application/wasm`. With it,
/// Firefox components-v4 refuses `import("./boxer.wasm")`: the Fetch standard's nosniff rule admits
/// only JavaScript MIME types for script loads and has no exception for Wasm modules yet.
#[middleware]
pub async fn isolate(request: Request, next: Next) -> Response {
    let started = Instant::now();
    let mut response = next.run(request).await;
    if response.headers().get("content-type").is_some_and(|t| t.as_bytes().starts_with(b"application/wasm")) {
        response.headers_mut().remove("x-content-type-options");
    }
    let app = format!("app;dur={:.3}", started.elapsed().as_secs_f64() * 1e3);
    let timing = match response.headers().get("server-timing").and_then(|v| v.to_str().ok()) {
        Some(handler) => format!("{handler}, {app}"),
        None => app,
    };
    response.with_headers([
        ("cache-control", "no-store".to_string()),
        ("cross-origin-opener-policy", "same-origin".to_string()),
        ("cross-origin-embedder-policy", "require-corp".to_string()),
        ("server-timing", timing),
    ])
}

/// Lets only Boxer's own page (and tools such as curl) use the API. Without this, any website open
/// in a browser on this machine could send Cypher to the local server:
///
/// - `Origin`, when a browser sends it, must be this server;
/// - a body must be declared as JSON, which another site cannot send without asking first (a CORS
///   preflight, which Boxer never grants);
/// - on a loopback connection `Host` must be a loopback name, so a domain that points at
///   127.0.0.1 (DNS rebinding) is refused too.
#[middleware]
pub async fn same_origin(request: Request, next: Next) -> laravel::Result<Response> {
    let host = request.header("host").unwrap_or_default().to_owned();
    let name = host.rsplit_once(':').map_or(host.as_str(), |(name, _)| name);
    let configured = laravel::config().server.host.to_string();
    let host_ok = matches!(name, "localhost" | "127.0.0.1" | "[::1]") || !matches!(configured.as_str(), "127.0.0.1" | "::1" | "localhost");
    let origin_ok = request
        .header("origin")
        .is_none_or(|o| o.split_once("://").is_some_and(|(_, origin_host)| origin_host == host));
    if !host_ok || !origin_ok {
        laravel::abort!(403);
    }
    let allowed = request
        .header("content-type")
        .is_some_and(|t| t.starts_with("application/json") || t.starts_with("application/octet-stream"));
    if request.method().as_str() == "POST" && !allowed {
        laravel::abort!(415);
    }
    Ok(next.run(request).await)
}
