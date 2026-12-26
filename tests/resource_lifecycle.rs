use ann_harness::{config::Config, AppRuntime};
use std::sync::Arc;

#[tokio::test]
async fn runtime_releases_registered_tool_graph() {
    let dir = tempfile::tempdir().unwrap();
    let config = Config {
        data_dir: Some(dir.path().join("data")),
        ..Config::default()
    };
    let runtime = AppRuntime::build_offline(config, dir.path()).await.unwrap();
    let registry = Arc::downgrade(&runtime.registry);
    let sessions = Arc::downgrade(&runtime.sessions);
    runtime.shutdown();
    drop(runtime);
    assert!(registry.upgrade().is_none());
    assert!(sessions.upgrade().is_none());
}

#[tokio::test]
async fn idle_scheduler_does_not_pin_the_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let config = Config {
        data_dir: Some(dir.path().join("data")),
        ..Config::default()
    };
    let runtime = AppRuntime::build_offline(config, dir.path()).await.unwrap();
    let scheduler = Arc::downgrade(&runtime.scheduler);
    runtime.start_scheduler();
    drop(runtime);
    tokio::task::yield_now().await;
    assert!(scheduler.upgrade().is_none());
}

#[tokio::test]
async fn independent_http_calls_do_not_hold_a_transport_lock_over_io() {
    use ann_harness::mcp::McpClient;
    use axum::{routing::post, Json, Router};
    use serde_json::{json, Value};
    use tokio::sync::Barrier;
    use tokio::time::{timeout, Duration};

    let barrier = Arc::new(Barrier::new(2));
    let app = Router::new().route(
        "/",
        post(move |Json(req): Json<Value>| {
            let barrier = barrier.clone();
            async move {
                let result = match req["method"].as_str() {
                    Some("tools/list") => json!({"tools":[]}),
                    Some("probe") => {
                        barrier.wait().await;
                        req["params"].clone()
                    }
                    _ => json!({}),
                };
                Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = McpClient::connect_http("local", &url, None).await.unwrap();
    let pair = timeout(Duration::from_secs(5), async {
        tokio::try_join!(
            client.request("probe", json!([1])),
            client.request("probe", json!([2]))
        )
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(pair, (json!([1]), json!([2])));
    client.close().await;
    server.abort();
}
