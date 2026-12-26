//! Guards against paying twice for one request and against sending a
//! provider's API key to another provider.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mcp_ide::tools::harness::{DeepSeekHarness, HarnessConfig};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::process::Command;

/// A provider that accepts requests and never answers.
async fn silent_provider() -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            if stream.read(&mut buf).await.unwrap_or(0) > 0 {
                seen.fetch_add(1, Ordering::SeqCst);
            }
            open.push(stream);
        }
    });
    (url, hits)
}

#[tokio::test]
async fn a_request_that_timed_out_is_not_sent_again() {
    let (base_url, hits) = silent_provider().await;
    let harness = DeepSeekHarness::new(HarnessConfig {
        api_key: Some("test-key".into()),
        base_url,
        model: "m".into(),
        request_timeout_secs: 1,
        auto_discover_local: false,
        ..Default::default()
    })
    .unwrap();
    let messages = vec![json!({"role": "user", "content": "hi"})];

    let err = harness
        .chat(messages.clone(), None, None, None, None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("timeout"), "{err}");
    assert_eq!(hits.load(Ordering::SeqCst), 1, "plain request repeated");

    let err = harness
        .chat_stream(messages, None, None, None, None, &mut |_| {})
        .await
        .unwrap_err();
    assert!(err.to_string().contains("timeout"), "{err}");
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(hits.load(Ordering::SeqCst), 2, "streamed request repeated");
}

/// Run one prompt against a stand-in provider; returns the request heads.
async fn request_heads(env: &[(&str, &str)], base_url_in_env: bool) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let heads = Arc::new(Mutex::new(String::new()));
    let seen = heads.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = vec![0u8; 65536];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let text = String::from_utf8_lossy(&buf[..n]).into_owned();
            let head = text.split("\r\n\r\n").next().unwrap_or("").to_string();
            seen.lock().unwrap().push_str(&head.to_ascii_lowercase());
            let _ = stream
                .write_all(
                    b"HTTP/1.1 400 Bad Request\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
                )
                .await;
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let mut harness = json!({"auto_discover_local": false, "model": "m"});
    if !base_url_in_env {
        harness["base_url"] = json!(base_url);
    }
    let cfg = dir.path().join("harness.json");
    std::fs::write(
        &cfg,
        json!({
            "data_dir": dir.path().join("data"),
            "freefall": {"enabled": false, "auto_discover": false},
            "harness": harness,
        })
        .to_string(),
    )
    .unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_harness"));
    cmd.arg("--config")
        .arg(&cfg)
        .arg("--workspace")
        .arg(&ws)
        .args(["run", "hello"])
        .env("RUST_LOG", "error");
    for name in [
        "DEEPSEEK_API_KEY",
        "DEEPSEEK_BASE_URL",
        "HARNESS_API_KEY",
        "HARNESS_BASE_URL",
        "OLLAMA_HOST",
        "OLLAMA_BASE_URL",
    ] {
        cmd.env_remove(name);
    }
    if base_url_in_env {
        cmd.env("DEEPSEEK_BASE_URL", &base_url);
    }
    cmd.envs(env.iter().copied());
    let _ = tokio::time::timeout(Duration::from_secs(60), cmd.output()).await;
    let heads = heads.lock().unwrap().clone();
    assert!(heads.contains("/chat/completions"), "no request: {heads}");
    heads
}

#[tokio::test]
async fn deepseek_key_is_not_sent_to_another_provider() {
    let heads = request_heads(&[("DEEPSEEK_API_KEY", "ds-secret")], false).await;
    assert!(!heads.contains("ds-secret"), "{heads}");
}

#[tokio::test]
async fn keys_meant_for_the_configured_endpoint_are_sent() {
    let heads = request_heads(&[("HARNESS_API_KEY", "own-key")], false).await;
    assert!(heads.contains("bearer own-key"), "{heads}");
    let heads = request_heads(&[("DEEPSEEK_API_KEY", "ds-proxy")], true).await;
    assert!(heads.contains("bearer ds-proxy"), "{heads}");
}
