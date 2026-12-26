//! Scoped, expiring approval requests for governed tool actions.
//!
//! `ToolRegistry::call` creates one request per governed invocation, waits for
//! an adapter-provided handler (the desktop UI renders a native approval card),
//! and independently validates the returned decision before re-checking the
//! current permission mode and executing. Decisions are one-shot: the request
//! ID is random, bound to a single action/tool, and expires automatically.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::permission::{Effect, PermissionMode};

/// Default approval lifetime. Timeouts are denials, never implicit consent.
pub const DEFAULT_APPROVAL_TTL: Duration = Duration::from_secs(120);
/// Allowed clock skew when validating client-supplied decision timestamps.
const DECISION_SKEW_SECS: i64 = 5;

pub type ApprovalHandler = Arc<
    dyn Fn(
            ApprovalRequest,
        ) -> Pin<Box<dyn Future<Output = anyhow::Result<ApprovalDecision>> + Send>>
        + Send
        + Sync,
>;

/// Scope granted by a decision. Only a single governed action may be approved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalScope {
    #[default]
    SingleAction,
}

impl ApprovalScope {
    pub fn as_str(self) -> &'static str {
        match self {
            ApprovalScope::SingleAction => "single_action",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub id: String,
    pub tool: String,
    pub effect: String,
    pub mode: String,
    #[serde(default)]
    pub scope: ApprovalScope,
    /// Arguments shown to the approving human. Audit records never include
    /// these values; only argument key names are recorded.
    pub arguments: Value,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

impl ApprovalRequest {
    pub fn new(
        tool: &str,
        effect: Effect,
        mode: PermissionMode,
        arguments: Value,
        ttl: Duration,
    ) -> Self {
        let created_at = Utc::now();
        let ttl =
            chrono::Duration::from_std(ttl).unwrap_or_else(|_| chrono::Duration::seconds(120));
        Self {
            id: format!("apr-{}", Uuid::new_v4().simple()),
            tool: tool.to_string(),
            effect: effect.as_str().to_string(),
            mode: mode.as_str().to_string(),
            scope: ApprovalScope::SingleAction,
            arguments,
            created_at,
            expires_at: created_at + ttl,
        }
    }

    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        now > self.expires_at
    }

    /// Safe metadata for audit logs (no argument values).
    pub fn audit_json(&self) -> Value {
        let keys: Vec<String> = self
            .arguments
            .as_object()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        json!({
            "request_id": self.id,
            "tool": self.tool,
            "effect": self.effect,
            "mode": self.mode,
            "scope": self.scope.as_str(),
            "expires_at": self.expires_at.to_rfc3339(),
            "argument_keys": keys,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalDecision {
    pub request_id: String,
    pub approved: bool,
    #[serde(default)]
    pub scope: ApprovalScope,
    pub decided_at: DateTime<Utc>,
    #[serde(default)]
    pub reason: Option<String>,
}

impl ApprovalDecision {
    pub fn approve(request: &ApprovalRequest) -> Self {
        Self {
            request_id: request.id.clone(),
            approved: true,
            scope: request.scope,
            decided_at: Utc::now(),
            reason: None,
        }
    }

    pub fn deny(request: &ApprovalRequest, reason: impl Into<String>) -> Self {
        Self {
            request_id: request.id.clone(),
            approved: false,
            scope: request.scope,
            decided_at: Utc::now(),
            reason: Some(reason.into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionValidation {
    Approved,
    Denied(String),
    Invalid(String),
    Expired,
}

/// Independently validate a decision against the exact request it claims to
/// answer. Expiry, request identity, scope and decision timestamps are checked
/// again inside the execution engine; an adapter cannot bypass these checks.
pub fn validate_decision(
    request: &ApprovalRequest,
    decision: &ApprovalDecision,
    now: DateTime<Utc>,
) -> DecisionValidation {
    if decision.request_id != request.id {
        return DecisionValidation::Invalid(
            "approval decision does not match the pending request".into(),
        );
    }
    if decision.scope != request.scope {
        return DecisionValidation::Invalid(format!(
            "approval decision scope `{}` does not match required scope `{}`",
            decision.scope.as_str(),
            request.scope.as_str()
        ));
    }
    if request.is_expired(now) || now > request.expires_at {
        return DecisionValidation::Expired;
    }
    let skew = chrono::Duration::seconds(DECISION_SKEW_SECS);
    if decision.decided_at < request.created_at - skew || decision.decided_at > now + skew {
        return DecisionValidation::Invalid(
            "approval decision timestamp is outside the request validity window".into(),
        );
    }
    if decision.approved {
        DecisionValidation::Approved
    } else {
        DecisionValidation::Denied(
            decision
                .reason
                .as_deref()
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .unwrap_or("denied by user")
                .chars()
                .take(240)
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(ttl: Duration) -> ApprovalRequest {
        ApprovalRequest::new(
            "write_file",
            Effect::Mutate,
            PermissionMode::Default,
            json!({"path": "a.txt", "content": "secret"}),
            ttl,
        )
    }

    #[test]
    fn validates_exact_scope_identity_and_expiry() {
        let req = request(Duration::from_secs(30));
        let now = Utc::now();
        assert_eq!(
            validate_decision(&req, &ApprovalDecision::approve(&req), now),
            DecisionValidation::Approved
        );
        let denied = ApprovalDecision::deny(&req, "not needed");
        assert_eq!(
            validate_decision(&req, &denied, now),
            DecisionValidation::Denied("not needed".into())
        );
        let mut wrong_id = ApprovalDecision::approve(&req);
        wrong_id.request_id = "apr-other".into();
        assert!(matches!(
            validate_decision(&req, &wrong_id, now),
            DecisionValidation::Invalid(_)
        ));
        let expired_now = req.expires_at + chrono::Duration::seconds(1);
        assert_eq!(
            validate_decision(&req, &ApprovalDecision::approve(&req), expired_now),
            DecisionValidation::Expired
        );
        let mut future = ApprovalDecision::approve(&req);
        future.decided_at = now + chrono::Duration::seconds(60);
        assert!(matches!(
            validate_decision(&req, &future, now),
            DecisionValidation::Invalid(_)
        ));
        let audit = req.audit_json();
        assert!(!audit.to_string().contains("secret"), "{audit}");
        assert_eq!(audit["scope"], "single_action");
    }
}
