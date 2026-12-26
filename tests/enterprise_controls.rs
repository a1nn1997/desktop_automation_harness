//! Enterprise control regressions: scoped/expiring approvals, default-mode
//! backwards compatibility, and independent revalidation after approval.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ann_harness::approval::{ApprovalDecision, ApprovalRequest, ApprovalScope};
use ann_harness::permission::PermissionMode;
use ann_harness::tools::fs::Workspace;
use ann_harness::tools::ToolRegistry;
use serde_json::json;

fn registry_with_workspace(dir: &std::path::Path) -> (Arc<ToolRegistry>, std::path::PathBuf) {
    let ws = dir.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let registry = Arc::new(ToolRegistry::new());
    let workspace = Arc::new(Workspace::new(&ws).unwrap());
    ann_harness::tools::fs::register(&registry, workspace);
    (registry, ws)
}

#[tokio::test]
async fn approval_gate_requires_scoped_decision_and_revalidates_before_execution() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, ws) = registry_with_workspace(dir.path());
    let data = dir.path().join("data");
    registry.set_audit_path(data.join("audit.jsonl"));
    registry.set_permission_mode(PermissionMode::Default);

    let seen: Arc<Mutex<Vec<ApprovalRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_by_handler = seen.clone();
    let registry_for_handler = registry.clone();
    registry.set_approval_handler(Arc::new(move |request: ApprovalRequest| {
        seen_by_handler.lock().unwrap().push(request.clone());
        let decision = match request.arguments["path"].as_str().unwrap_or("") {
            "approved.txt" => ApprovalDecision::approve(&request),
            "wrong-id.txt" => {
                let mut forged = ApprovalDecision::approve(&request);
                forged.request_id = "apr-forged-by-adapter".into();
                forged
            }
            "denied.txt" => ApprovalDecision::deny(&request, "user said no"),
            "mode-switch.txt" => {
                // Simulate a concurrent policy change while the approval is
                // pending. Even an approved decision must be revalidated.
                registry_for_handler.set_permission_mode(PermissionMode::ReadOnly);
                ApprovalDecision::approve(&request)
            }
            _ => ApprovalDecision::deny(&request, "unexpected path"),
        };
        Box::pin(async move { Ok(decision) })
    }));

    // Approved once -> executes exactly that action.
    let ok = registry
        .call(
            "write_file",
            json!({"path": "approved.txt", "content": "TOP_SECRET_VALUE"}),
        )
        .await
        .unwrap();
    assert!(!ok.is_error, "{}", ok.joined_text());
    assert_eq!(
        std::fs::read_to_string(ws.join("approved.txt")).unwrap(),
        "TOP_SECRET_VALUE"
    );
    let summary = seen.lock().unwrap().clone();
    assert_eq!(summary.len(), 1);
    assert_eq!(summary[0].tool, "write_file");
    assert_eq!(summary[0].effect, "mutate");
    assert_eq!(summary[0].mode, "default");
    assert_eq!(summary[0].scope, ApprovalScope::SingleAction);
    assert!(summary[0].expires_at > summary[0].created_at);

    // Read-only effects do not require approval.
    let read = registry
        .call("read_file", json!({"path": "approved.txt"}))
        .await
        .unwrap();
    assert!(!read.is_error);
    assert_eq!(read.joined_text(), "TOP_SECRET_VALUE");
    assert_eq!(
        seen.lock().unwrap().len(),
        1,
        "read control must not request approval"
    );

    // Forged request ID is rejected independently by the registry.
    let forged = registry
        .call(
            "write_file",
            json!({"path": "wrong-id.txt", "content": "nope"}),
        )
        .await
        .unwrap();
    assert!(forged.is_error, "{}", forged.joined_text());
    assert!(forged.joined_text().contains("approval denied"));
    assert!(!ws.join("wrong-id.txt").exists());

    // Explicit denial is returned as an error and has no side effect.
    let denied = registry
        .call(
            "write_file",
            json!({"path": "denied.txt", "content": "nope"}),
        )
        .await
        .unwrap();
    assert!(denied.is_error);
    assert!(denied.joined_text().contains("user said no"));
    assert!(!ws.join("denied.txt").exists());

    // Policy changed to ReadOnly under the pending approval: approval is
    // revalidated and the write is refused.
    let revalidated = registry
        .call(
            "write_file",
            json!({"path": "mode-switch.txt", "content": "nope"}),
        )
        .await
        .unwrap();
    assert!(revalidated.is_error, "{}", revalidated.joined_text());
    assert!(revalidated.joined_text().contains("permission denied"));
    assert!(!ws.join("mode-switch.txt").exists());

    let requests = seen.lock().unwrap();
    let unique: std::collections::HashSet<_> = requests.iter().map(|r| r.id.clone()).collect();
    assert_eq!(unique.len(), requests.len(), "approval IDs must be unique");
    let audit = std::fs::read_to_string(data.join("audit.jsonl")).unwrap();
    assert!(
        audit.contains("\"event\":\"approval_requested\""),
        "{audit}"
    );
    assert!(audit.contains("\"event\":\"approval_granted\""), "{audit}");
    assert!(audit.contains("\"event\":\"approval_denied\""), "{audit}");
    assert!(
        audit.contains("\"event\":\"approval_revalidation_denied\""),
        "{audit}"
    );
    assert!(
        !audit.contains("TOP_SECRET_VALUE"),
        "approval audit logs must not contain argument values: {audit}"
    );
}

#[tokio::test]
async fn approval_timeout_denies_without_side_effect_and_legacy_default_still_works() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, ws) = registry_with_workspace(dir.path());
    let data = dir.path().join("data");
    registry.set_audit_path(data.join("audit.jsonl"));
    registry.set_permission_mode(PermissionMode::Default);

    // Without an adapter handler, legacy Default callers keep historical
    // behavior; the desktop UI always installs the approval handler.
    let legacy = registry
        .call(
            "write_file",
            json!({"path": "legacy.txt", "content": "legacy"}),
        )
        .await
        .unwrap();
    assert!(!legacy.is_error, "{}", legacy.joined_text());
    assert_eq!(
        std::fs::read_to_string(ws.join("legacy.txt")).unwrap(),
        "legacy"
    );

    // With a handler attached, silence past the TTL is a denial, never consent.
    registry.set_approval_ttl(Duration::from_secs(1));
    registry.set_approval_handler(Arc::new(|_request: ApprovalRequest| {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_secs(10)).await;
            Ok(ApprovalDecision::approve(&ApprovalRequest::new(
                "unused",
                ann_harness::permission::Effect::Mutate,
                PermissionMode::Default,
                json!({}),
                Duration::from_secs(1),
            )))
        })
    }));
    let started = Instant::now();
    let timed_out = registry
        .call(
            "write_file",
            json!({"path": "timed-out.txt", "content": "nope"}),
        )
        .await
        .unwrap();
    let elapsed = started.elapsed();
    assert!(timed_out.is_error, "{}", timed_out.joined_text());
    assert!(timed_out.joined_text().contains("approval expired"));
    assert!(
        elapsed < Duration::from_secs(4),
        "approval timeout took too long: {elapsed:?}"
    );
    assert!(!ws.join("timed-out.txt").exists());
    let audit = std::fs::read_to_string(data.join("audit.jsonl")).unwrap();
    assert!(audit.contains("\"event\":\"approval_expired\""), "{audit}");
}
