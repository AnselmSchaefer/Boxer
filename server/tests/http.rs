//! The HTTP surface, through Laravel's full middleware and routing pipeline, on an empty in-memory
//! database (src/testing.rs).

use laravel::testing::prelude::*;

#[laravel::test]
async fn the_page_is_served_cross_origin_isolated(app: Application) {
    app.get("/")
        .await
        .assert_ok()
        .assert_see("Boxer")
        .assert_header("cross-origin-opener-policy", "same-origin")
        .assert_header("cross-origin-embedder-policy", "require-corp")
        .assert_header("cache-control", "no-store");
    // Laravel's security headers stay on everything but Wasm (see http::middleware::isolate).
    app.get("/style.css").await.assert_ok().assert_header("x-content-type-options", "nosniff");
}

#[laravel::test]
async fn a_statement_answers_with_table_graph_and_timings(app: Application) {
    let q = json!({ "query": "CREATE p = (:Person {name: $name})-[:KNOWS]->(:Person {name: 'Ben'}) RETURN p", "params": { "name": " Ada " } });
    let r = app.post("/api/cypher").json(q).await;
    r.assert_ok().assert_json(json!({ "rowCount": 1, "queryType": "rw", "stats": { "nodesCreated": 2 } }));
    // The space around " Ada " survives Laravel's TrimStrings.
    assert_eq!(r.json()["graph"]["nodes"][0]["props"]["name"], " Ada ");
    let timing = r.header("server-timing").expect("server-timing").to_owned();
    for entry in ["db;dur=", "extra;dur=", "enc;dur=", "total;dur=", "app;dur="] {
        assert!(timing.contains(entry), "{entry} missing from {timing}");
    }
    app.get("/api/schema").await.assert_ok().assert_json(json!({ "nodes": 2, "relationships": 1, "database": ":memory:", "readOnly": false }));
}

#[laravel::test]
async fn mistakes_are_explained(app: Application) {
    let bad = app.post("/api/cypher").json(json!({ "query": "MATCH (n RETURN n" })).await;
    bad.assert_bad_request();
    assert!(bad.json()["error"].as_str().unwrap().contains("syntax error"));
    app.post("/api/cypher").json(json!({ "query": "  " })).await.assert_bad_request();
    app.post("/api/cypher").json(json!({ "statement": "RETURN 1" })).await.assert_bad_request();
}

#[laravel::test]
async fn other_websites_cannot_use_the_api(app: Application) {
    let q = json!({ "query": "RETURN 1 AS one" });
    let from = |origin: &str, host: &str| {
        app.post("/api/cypher").header("host", host).header("origin", origin).json(q.clone())
    };
    from("http://127.0.0.1:8096", "127.0.0.1:8096").await.assert_ok().assert_header_missing("access-control-allow-origin");
    from("https://evil.example", "127.0.0.1:8096").await.assert_forbidden();
    from("null", "127.0.0.1:8096").await.assert_forbidden();
    // DNS rebinding: the page's own host name points at 127.0.0.1.
    from("http://evil.example:8096", "evil.example:8096").await.assert_forbidden();
    // What a cross-site form or a no-cors fetch could send without a preflight.
    app.post("/api/cypher").header("host", "127.0.0.1").header("content-type", "text/plain").body(q.to_string()).await.assert_status(415);
}

#[laravel::test]
async fn a_running_statement_can_be_stopped(app: Application) {
    app.post("/api/cypher").json(json!({ "query": "UNWIND range(1, 5000) AS i CREATE (:A {i: i})" })).await.assert_ok();
    let slow = json!({ "query": "MATCH (a:A), (b:A), (c:A) WHERE a.i + b.i + c.i = -1 RETURN count(*)", "run": "1-1" });
    let stop = async {
        while app.post("/api/stop").json(json!({ "run": "1-1" })).await.json()["stopped"] == 0 {}
    };
    let (answer, ()) = laravel::task::join!(app.post("/api/cypher").json(slow), stop);
    answer.assert_bad_request().assert_json(json!({ "error": "Stopped." }));
    app.post("/api/stop").json(json!({ "run": "1-1" })).await.assert_ok().assert_json(json!({ "stopped": 0 }));
    app.post("/api/stop").json(json!({})).await.assert_bad_request();
}

#[laravel::test]
async fn answers_are_compressed_for_clients_that_can_read_it(app: Application) {
    use std::io::Read;
    let q = json!({ "query": "UNWIND range(1, 500) AS i RETURN i, 'the same words again' AS text" });
    let ask = |encodings: &str| app.post("/api/cypher").header("accept-encoding", encodings).json(q.clone());
    let plain = ask("identity").await;
    plain.assert_ok().assert_header_missing("content-encoding");
    // What Firefox accepts over plain HTTP, and over HTTPS.
    let gzip = ask("gzip, deflate").await;
    gzip.assert_ok().assert_header("content-encoding", "gzip").assert_header_contains("vary", "accept-encoding");
    let zstd = ask("gzip, deflate, br, zstd").await;
    zstd.assert_ok().assert_header("content-encoding", "zstd");
    let mut text = String::new();
    flate2::read::GzDecoder::new(&gzip.bytes()[..]).read_to_string(&mut text).unwrap();
    assert_eq!(text, plain.text());
    assert!(gzip.bytes().len() * 5 < plain.bytes().len() && zstd.bytes().len() * 5 < plain.bytes().len());
    app.get("/style.css").header("accept-encoding", "gzip").await.assert_ok().assert_header("content-encoding", "gzip");
}

#[laravel::test]
async fn force_layout_uses_the_supplied_topology_only(app: Application) {
    use base64::prelude::*;
    let ask = |nodes: usize, bytes: &[u8]| app.post("/api/layout").json(json!({
        "nodes": nodes, "edges": BASE64_STANDARD.encode(bytes)
    }));
    let edge = [0, 0, 0, 0, 1, 0, 0, 0];
    let answer = ask(2, &edge).await;
    answer.assert_ok();
    let mut sim = cytoscapers::ForceSim::force(2, &[0], &[1], None);
    while !sim.settled() { sim.step(); }
    let packed = app.post("/api/layout").json(json!({
        "nodes": 2, "edges": BASE64_STANDARD.encode(edge), "compact": true
    })).await;
    packed.assert_ok();
    let expected: Vec<_> = (0..2).flat_map(|i| [sim.x[i] as f32, sim.y[i] as f32])
        .flat_map(f32::to_le_bytes).collect();
    assert_eq!(packed.json(), json!(BASE64_STANDARD.encode(&expected)));
    assert_eq!(answer.json(), serde_json::from_str::<serde_json::Value>(&serde_json::to_string(&(sim.x, sim.y)).unwrap()).unwrap());
    ask(1, &edge).await.assert_bad_request();
    ask(2, &edge[..7]).await.assert_bad_request();
    ask(10_000_001, &[]).await.assert_bad_request();

    // Binary BXL1 layout endpoint: raw u32 edge pairs in -> raw f32 position pairs out.
    let mut bin_req = Vec::from(*b"BXL1");
    bin_req.extend_from_slice(&2u32.to_le_bytes());
    bin_req.extend_from_slice(&edge);
    let bin_res = app
        .post("/api/layout")
        .header("content-type", "application/octet-stream")
        .body(bin_req)
        .await;
    bin_res.assert_ok().assert_header("content-type", "application/octet-stream");
    assert_eq!(bin_res.bytes(), expected.as_slice());

    app.get("/api/schema").await.assert_json(json!({ "nodes": 0, "relationships": 0 }));
}
