//! Tool abstraction and registry shared by every integration layer.

pub mod exec_tools;
pub mod freefall;
pub mod fs;
pub mod fs_extended;
pub mod harness;
pub mod misc;
pub mod plan;
pub mod shell;
pub mod web_tools;

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, RwLock};

use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use serde_json::{json, Value};

use crate::mcp::protocol::{CallToolResult, ToolDescriptor};

/// A callable MCP tool.
#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn input_schema(&self) -> Value;
    async fn call(&self, args: Value) -> Result<CallToolResult>;
}

type Handler = Arc<
    dyn Fn(Value) -> Pin<Box<dyn Future<Output = Result<CallToolResult>> + Send>> + Send + Sync,
>;

/// A tool built from a name, description, schema and async closure.
pub struct FunctionTool {
    name: String,
    description: String,
    schema: Value,
    handler: Handler,
}

impl FunctionTool {
    pub fn new<F, Fut>(
        name: impl Into<String>,
        description: impl Into<String>,
        schema: Value,
        f: F,
    ) -> Self
    where
        F: Fn(Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<CallToolResult>> + Send + 'static,
    {
        Self {
            name: name.into(),
            description: description.into(),
            schema,
            handler: Arc::new(move |args| Box::pin(f(args))),
        }
    }
}

#[async_trait]
impl Tool for FunctionTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn input_schema(&self) -> Value {
        self.schema.clone()
    }

    async fn call(&self, args: Value) -> Result<CallToolResult> {
        (self.handler)(args).await
    }
}

/// Name-indexed collection of tools. Cloning the `Arc` is cheap; tools may hold
/// a `Weak<ToolRegistry>` to call siblings (e.g. the harness agent loop).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolOrigin {
    BuiltIn,
    External,
}

pub struct ToolRegistry {
    tools: RwLock<BTreeMap<String, Arc<dyn Tool>>>,
    origins: RwLock<BTreeMap<String, ToolOrigin>>,
    /// Backwards-compatible names that resolve to canonical tools without
    /// appearing in the model/tool catalog.
    aliases: RwLock<BTreeMap<String, String>>,
    // Immutable schema snapshot only. Never cache permissions, arguments or results.
    model_catalog: RwLock<Option<Arc<[crate::chat::ModelTool]>>>,
    /// Tools disabled by the user (persisted next to the other app state).
    disabled: RwLock<BTreeSet<String>>,
    state_path: RwLock<Option<PathBuf>>,
    permission_mode: RwLock<crate::permission::PermissionMode>,
    audit_path: RwLock<Option<PathBuf>>,
    hooks: RwLock<Option<Arc<crate::hooks::HookManager>>>,
    approval_handler: RwLock<Option<crate::approval::ApprovalHandler>>,
    approval_ttl_secs: RwLock<u64>,
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self {
            tools: RwLock::new(BTreeMap::new()),
            origins: RwLock::new(BTreeMap::new()),
            aliases: RwLock::new(BTreeMap::new()),
            model_catalog: RwLock::new(None),
            disabled: RwLock::new(BTreeSet::new()),
            state_path: RwLock::new(None),
            permission_mode: RwLock::new(crate::permission::PermissionMode::Default),
            audit_path: RwLock::new(None),
            hooks: RwLock::new(None),
            approval_handler: RwLock::new(None),
            approval_ttl_secs: RwLock::new(crate::approval::DEFAULT_APPROVAL_TTL.as_secs()),
        }
    }

    /// Create a registry whose enabled/disabled state is persisted in `path`.
    pub fn with_state(path: impl Into<PathBuf>) -> Self {
        let registry = Self::new();
        let path = path.into();
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(value) = serde_json::from_str::<Value>(&text) {
                if let Some(items) = value.get("disabled").and_then(Value::as_array) {
                    let names: BTreeSet<String> = items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                    *registry
                        .disabled
                        .write()
                        .expect("tool disabled state poisoned") = names;
                }
            }
        }
        *registry
            .state_path
            .write()
            .expect("tool state path poisoned") = Some(path);
        registry
    }

    /// Install the adapter approval handler used by `AskEveryTime` (`Default`)
    /// mode for governed actions. Without a handler, non-UI/legacy callers keep
    /// the historical auto-approve behavior; the desktop UI always installs one.
    pub fn set_approval_handler(&self, handler: crate::approval::ApprovalHandler) {
        *self
            .approval_handler
            .write()
            .expect("approval handler poisoned") = Some(handler);
    }

    pub fn clear_approval_handler(&self) {
        *self
            .approval_handler
            .write()
            .expect("approval handler poisoned") = None;
    }

    pub fn has_approval_handler(&self) -> bool {
        self.approval_handler
            .read()
            .expect("approval handler poisoned")
            .is_some()
    }

    /// Override how long an approval request remains valid (minimum 1 second).
    pub fn set_approval_ttl(&self, ttl: std::time::Duration) {
        *self
            .approval_ttl_secs
            .write()
            .expect("approval ttl poisoned") = ttl.as_secs().max(1);
    }

    fn approval_ttl(&self) -> std::time::Duration {
        std::time::Duration::from_secs(
            *self
                .approval_ttl_secs
                .read()
                .expect("approval ttl poisoned"),
        )
    }

    pub fn set_hook_manager(&self, hooks: Arc<crate::hooks::HookManager>) {
        *self.hooks.write().expect("hook manager poisoned") = Some(hooks);
    }

    pub fn set_permission_mode(&self, mode: crate::permission::PermissionMode) {
        *self
            .permission_mode
            .write()
            .expect("permission mode poisoned") = mode;
    }

    pub fn permission_mode(&self) -> crate::permission::PermissionMode {
        *self
            .permission_mode
            .read()
            .expect("permission mode poisoned")
    }

    pub fn set_audit_path(&self, path: impl Into<PathBuf>) {
        *self.audit_path.write().expect("audit path poisoned") = Some(path.into());
    }

    /// Append a structured audit record (JSON line) to `<data_dir>/audit.jsonl`.
    pub fn record_audit(&self, event: Value) {
        let Some(path) = self.audit_path.read().expect("audit path poisoned").clone() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut line = serde_json::to_string(&event).unwrap_or_default();
        line.push('\n');
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            use std::io::Write;
            let _ = file.write_all(line.as_bytes());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            }
        }
    }

    pub fn state_path(&self) -> Option<PathBuf> {
        self.state_path
            .read()
            .expect("tool state path poisoned")
            .clone()
    }

    fn save_disabled(&self) -> Result<()> {
        let Some(path) = self.state_path() else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        let names: Vec<String> = self
            .disabled
            .read()
            .expect("tool disabled state poisoned")
            .iter()
            .cloned()
            .collect();
        let body = serde_json::to_string_pretty(&json!({ "disabled": names }))?;
        crate::task_state::write_text_atomic(&path, &body)
    }

    /// Enable or disable a registered tool. Disabled tools disappear from
    /// `descriptors()`/`names()` and direct calls return an error.
    pub fn set_enabled(&self, name: &str, enabled: bool) -> Result<()> {
        let name = self.resolve_name(name);
        if !self.contains(&name) {
            bail!("Unknown tool: {name}");
        }
        {
            let mut disabled = self.disabled.write().expect("tool disabled state poisoned");
            if enabled {
                disabled.remove(&name);
            } else {
                disabled.insert(name.clone());
            }
            self.invalidate_catalog();
        }
        self.save_disabled()?;
        Ok(())
    }

    pub fn is_enabled(&self, name: &str) -> bool {
        let name = self.resolve_name(name);
        !self
            .disabled
            .read()
            .expect("tool disabled state poisoned")
            .contains(&name)
    }

    pub fn disabled_names(&self) -> Vec<String> {
        self.disabled
            .read()
            .expect("tool disabled state poisoned")
            .iter()
            .cloned()
            .collect()
    }

    /// Register a tool and clear any stale disabled flag left from a previous
    /// registration of the same name (used when re-registering plugin/connector tools).
    pub fn clear_disabled(&self, name: &str) {
        let name = self.resolve_name(name);
        let mut disabled = self.disabled.write().expect("tool disabled state poisoned");
        if disabled.remove(&name) {
            self.invalidate_catalog();
            drop(disabled);
            let _ = self.save_disabled();
        }
    }

    pub fn register(&self, tool: Arc<dyn Tool>) -> &Self {
        self.register_with_origin(tool, ToolOrigin::BuiltIn)
    }

    /// Register a tool proxied from an external server or user definition.
    /// External tools never inherit built-in permission classifications.
    pub fn register_external(&self, tool: Arc<dyn Tool>) -> &Self {
        self.register_with_origin(tool, ToolOrigin::External)
    }

    /// Register a backwards-compatible alias that resolves to an existing
    /// canonical tool. Aliases stay out of `names()` and `descriptors()`.
    pub fn register_alias(&self, alias: impl Into<String>, canonical: impl Into<String>) -> &Self {
        self.aliases
            .write()
            .expect("tool aliases poisoned")
            .insert(alias.into(), canonical.into());
        self
    }

    fn resolve_name(&self, name: &str) -> String {
        self.aliases
            .read()
            .expect("tool aliases poisoned")
            .get(name)
            .cloned()
            .unwrap_or_else(|| name.to_string())
    }

    fn register_with_origin(&self, tool: Arc<dyn Tool>, origin: ToolOrigin) -> &Self {
        let name = tool.name().to_string();
        self.aliases
            .write()
            .expect("tool aliases poisoned")
            .remove(&name);
        let mut tools = self.tools.write().expect("tool registry poisoned");
        if tools.insert(name.clone(), tool).is_some() {
            tracing::warn!(tool = %name, "overwrote previously registered tool");
        }
        self.origins
            .write()
            .expect("tool origins poisoned")
            .insert(name, origin);
        self.invalidate_catalog();
        drop(tools);
        self
    }

    pub fn origin(&self, name: &str) -> ToolOrigin {
        let name = self.resolve_name(name);
        self.origins
            .read()
            .expect("tool origins poisoned")
            .get(&name)
            .copied()
            .unwrap_or(ToolOrigin::BuiltIn)
    }

    pub fn register_fn<F, Fut>(
        &self,
        name: impl Into<String>,
        description: impl Into<String>,
        schema: Value,
        f: F,
    ) -> &Self
    where
        F: Fn(Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<CallToolResult>> + Send + 'static,
    {
        self.register(Arc::new(FunctionTool::new(name, description, schema, f)))
    }

    pub fn unregister(&self, name: &str) -> bool {
        let name = self.resolve_name(name);
        let mut tools = self.tools.write().expect("tool registry poisoned");
        let removed = tools.remove(&name).is_some();
        self.origins
            .write()
            .expect("tool origins poisoned")
            .remove(&name);
        self.aliases
            .write()
            .expect("tool aliases poisoned")
            .retain(|alias, target| alias != &name && target != &name);
        if removed {
            self.invalidate_catalog();
        }
        removed
    }

    fn invalidate_catalog(&self) {
        *self.model_catalog.write().expect("model catalog poisoned") = None;
    }

    pub(crate) fn model_catalog(&self) -> Arc<[crate::chat::ModelTool]> {
        if let Some(cached) = self
            .model_catalog
            .read()
            .expect("model catalog poisoned")
            .as_ref()
        {
            return cached.clone();
        }
        // Publish under the same read locks as descriptors(). Mutations invalidate
        // while holding their write lock, so an old build cannot replace a new one.
        let disabled = self.disabled.read().expect("tool disabled state poisoned");
        let tools = self.tools.read().expect("tool registry poisoned");
        let mut slot = self.model_catalog.write().expect("model catalog poisoned");
        slot.get_or_insert_with(|| {
            tools
                .values()
                .filter(|t| !disabled.contains(t.name()))
                .map(|t| {
                    crate::chat::ModelTool::new(ToolDescriptor {
                        name: t.name().to_owned(),
                        description: t.description().to_owned(),
                        input_schema: t.input_schema(),
                    })
                })
                .collect()
        })
        .clone()
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        let name = self.resolve_name(name);
        self.tools
            .read()
            .expect("tool registry poisoned")
            .get(&name)
            .cloned()
    }

    pub fn contains(&self, name: &str) -> bool {
        let name = self.resolve_name(name);
        self.tools
            .read()
            .expect("tool registry poisoned")
            .contains_key(&name)
    }

    pub fn len(&self) -> usize {
        self.tools.read().expect("tool registry poisoned").len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Names of enabled tools.
    pub fn names(&self) -> Vec<String> {
        let disabled = self.disabled.read().expect("tool disabled state poisoned");
        self.tools
            .read()
            .expect("tool registry poisoned")
            .keys()
            .filter(|n| !disabled.contains(*n))
            .cloned()
            .collect()
    }

    /// Names of every registered tool, including disabled ones (management UI).
    pub fn all_names(&self) -> Vec<String> {
        self.tools
            .read()
            .expect("tool registry poisoned")
            .keys()
            .cloned()
            .collect()
    }

    pub fn descriptors(&self) -> Vec<ToolDescriptor> {
        let disabled = self.disabled.read().expect("tool disabled state poisoned");
        self.tools
            .read()
            .expect("tool registry poisoned")
            .values()
            .filter(|t| !disabled.contains(t.name()))
            .map(|t| ToolDescriptor {
                name: t.name().to_string(),
                description: t.description().to_string(),
                input_schema: t.input_schema(),
            })
            .collect()
    }

    /// Invoke a tool. Tool-level failures are returned as `is_error` results;
    /// only an unknown tool name produces an `Err` (which the server maps to
    /// JSON-RPC `-32602`).
    pub async fn call(&self, name: &str, args: Value) -> Result<CallToolResult> {
        let canonical = self.resolve_name(name);
        let Some(tool) = self.get(&canonical) else {
            bail!("Unknown tool: {name}");
        };
        let name = canonical.as_str();
        if !self.is_enabled(name) {
            bail!("Tool `{name}` is disabled; enable it in Settings/Tools or with the tools CLI");
        }
        let args = if args.is_null() { json!({}) } else { args };
        if !args.is_object() {
            return Ok(CallToolResult::error(
                "tool arguments must be a JSON object",
            ));
        }
        let mode = self.permission_mode();
        let external = self.origin(name) == ToolOrigin::External;
        let denial = if external && mode.is_restricted() {
            Some(format!(
                "permission denied: external tool `{name}` has unknown capabilities and is blocked in mode `{}`",
                mode.as_str()
            ))
        } else {
            crate::permission::denial_reason(mode, name, &args)
        };
        if let Some(reason) = denial {
            let keys: Vec<String> = args
                .as_object()
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default();
            self.record_audit(json!({
                "ts": chrono::Utc::now().to_rfc3339(),
                "event": "permission_denied",
                "tool": name,
                "mode": mode.as_str(),
                "effect": crate::permission::classify_call(name, &args).as_str(),
                "reason": reason,
                "argument_keys": keys,
            }));
            return Ok(CallToolResult::error(reason));
        }
        let hooks = self.hooks.read().expect("hook manager poisoned").clone();
        let hook_input = args.clone();
        if let Some(hooks) = &hooks {
            let pre = hooks.pre_tool_use("registry", name, &args).await;
            for err in &pre.errors {
                tracing::warn!(tool = name, error = %err, "PreToolUse hook error");
                self.record_audit(json!({
                    "ts": chrono::Utc::now().to_rfc3339(),
                    "event": "hook_error", "hook_event": "PreToolUse", "tool": name, "error": err
                }));
            }
            if let Some(reason) = &pre.denied {
                self.record_audit(json!({
                    "ts": chrono::Utc::now().to_rfc3339(),
                    "event": "hook_denied", "hook_event": "PreToolUse", "tool": name, "reason": reason
                }));
                return Ok(CallToolResult::error(format!(
                    "permission denied by PreToolUse hook: {reason}"
                )));
            }
        }
        // Governed actions in AskEveryTime (Default) mode require a scoped,
        // expiring, independently validated approval when an adapter handler is
        // attached. Policy is re-evaluated after the await so a mode change or
        // revocation during approval cannot be bypassed.
        let effect = crate::permission::classify_call(name, &args);
        let approval_handler = self
            .approval_handler
            .read()
            .expect("approval handler poisoned")
            .clone();
        let current_mode = self.permission_mode();
        let governed_approval = if current_mode == crate::permission::PermissionMode::Default
            && matches!(
                effect,
                crate::permission::Effect::Mutate | crate::permission::Effect::Unknown
            ) {
            approval_handler
        } else {
            None
        };
        if let Some(handler) = governed_approval {
            let request = crate::approval::ApprovalRequest::new(
                name,
                effect,
                current_mode,
                args.clone(),
                self.approval_ttl(),
            );
            let mut audit = request.audit_json();
            if let Some(obj) = audit.as_object_mut() {
                obj.insert("ts".into(), json!(chrono::Utc::now().to_rfc3339()));
                obj.insert("event".into(), json!("approval_requested"));
            }
            self.record_audit(audit);
            let timeout = std::time::Duration::from_secs(self.approval_ttl().as_secs().max(1));
            let raw = tokio::time::timeout(timeout, handler(request.clone())).await;
            let now = chrono::Utc::now();
            let validation = match raw {
                Ok(Ok(decision)) => crate::approval::validate_decision(&request, &decision, now),
                Ok(Err(err)) => crate::approval::DecisionValidation::Denied(format!(
                    "approval handler failed: {:#}",
                    err
                )),
                Err(_) => crate::approval::DecisionValidation::Expired,
            };
            let meta = request.audit_json();
            match validation {
                crate::approval::DecisionValidation::Approved => {
                    // Independent revalidation after approval.
                    let post_mode = self.permission_mode();
                    if let Some(reason) = crate::permission::denial_reason(post_mode, name, &args) {
                        self.record_audit(json!({
                            "ts": chrono::Utc::now().to_rfc3339(),
                            "event": "approval_revalidation_denied",
                            "request_id": meta["request_id"],
                            "tool": name,
                            "mode": post_mode.as_str(),
                            "reason": reason,
                        }));
                        return Ok(CallToolResult::error(format!(
                            "approval could not be applied: {reason}"
                        )));
                    }
                    if !self.contains(name) || !self.is_enabled(name) {
                        let reason = format!("tool `{name}` is no longer available or enabled");
                        self.record_audit(json!({
                            "ts": chrono::Utc::now().to_rfc3339(),
                            "event": "approval_revalidation_denied",
                            "request_id": meta["request_id"],
                            "tool": name,
                            "reason": reason,
                        }));
                        return Ok(CallToolResult::error(reason));
                    }
                    self.record_audit(json!({
                        "ts": chrono::Utc::now().to_rfc3339(),
                        "event": "approval_granted",
                        "request_id": meta["request_id"],
                        "tool": name,
                        "effect": effect.as_str(),
                        "scope": request.scope.as_str(),
                    }));
                }
                crate::approval::DecisionValidation::Denied(reason)
                | crate::approval::DecisionValidation::Invalid(reason) => {
                    self.record_audit(json!({
                        "ts": chrono::Utc::now().to_rfc3339(),
                        "event": "approval_denied",
                        "request_id": meta["request_id"],
                        "tool": name,
                        "effect": effect.as_str(),
                        "reason": reason,
                    }));
                    return Ok(CallToolResult::error(format!("approval denied: {reason}")));
                }
                crate::approval::DecisionValidation::Expired => {
                    self.record_audit(json!({
                        "ts": chrono::Utc::now().to_rfc3339(),
                        "event": "approval_expired",
                        "request_id": meta["request_id"],
                        "tool": name,
                        "effect": effect.as_str(),
                        "reason": "approval request expired or timed out; no consent is implied",
                    }));
                    return Ok(CallToolResult::error(
                        "approval expired: no decision was received before the request timeout",
                    ));
                }
            }
        }
        let subagent_tool = matches!(name, "agent_fork" | "subagent" | "gateway_agent");
        if let Some(hooks) = &hooks {
            if subagent_tool {
                let start = hooks.subagent_start("registry", name, &hook_input).await;
                for err in &start.errors {
                    tracing::warn!(tool = name, error = %err, "SubagentStart hook error");
                    self.record_audit(json!({
                        "ts": chrono::Utc::now().to_rfc3339(),
                        "event": "hook_error", "hook_event": "SubagentStart", "tool": name, "error": err
                    }));
                }
                if let Some(reason) = &start.denied {
                    self.record_audit(json!({
                        "ts": chrono::Utc::now().to_rfc3339(),
                        "event": "hook_denied", "hook_event": "SubagentStart", "tool": name, "reason": reason
                    }));
                    return Ok(CallToolResult::error(format!(
                        "permission denied by SubagentStart hook: {reason}"
                    )));
                }
            }
        }
        // Final fail-closed policy check immediately before execution. This
        // catches permission revocation that occurred while hooks or approval
        // waits were in flight.
        let execute_mode = self.permission_mode();
        let execute_external = self.origin(name) == ToolOrigin::External;
        let execute_denial = if execute_external && execute_mode.is_restricted() {
            Some(format!(
                "permission denied: external tool `{name}` has unknown capabilities and is blocked in mode `{}`",
                execute_mode.as_str()
            ))
        } else {
            crate::permission::denial_reason(execute_mode, name, &args)
        };
        if let Some(reason) = execute_denial {
            self.record_audit(json!({
                "ts": chrono::Utc::now().to_rfc3339(),
                "event": "permission_denied",
                "phase": "pre_execute",
                "tool": name,
                "mode": execute_mode.as_str(),
                "effect": effect.as_str(),
                "reason": reason,
            }));
            return Ok(CallToolResult::error(reason));
        }
        let call_result = match tool.call(args).await {
            Ok(result) => result,
            Err(err) => {
                tracing::warn!(tool = name, error = %format!("{err:#}"), "tool call failed");
                CallToolResult::error(format!("{err:#}"))
            }
        };
        if let Some(hooks) = &hooks {
            if call_result.is_error {
                let failure = hooks
                    .tool_failure("registry", name, &hook_input, &call_result.joined_text())
                    .await;
                for err in &failure.errors {
                    tracing::warn!(tool = name, error = %err, "ToolFailure hook error");
                    self.record_audit(json!({
                        "ts": chrono::Utc::now().to_rfc3339(),
                        "event": "hook_error", "hook_event": "ToolFailure", "tool": name, "error": err
                    }));
                }
                if let Some(reason) = &failure.denied {
                    self.record_audit(json!({
                        "ts": chrono::Utc::now().to_rfc3339(),
                        "event": "hook_denied", "hook_event": "ToolFailure", "tool": name, "reason": reason
                    }));
                }
            }
            if subagent_tool {
                let stop = hooks
                    .subagent_stop(
                        "registry",
                        name,
                        &hook_input,
                        call_result.is_error,
                        &call_result.joined_text(),
                    )
                    .await;
                for err in &stop.errors {
                    tracing::warn!(tool = name, error = %err, "SubagentStop hook error");
                    self.record_audit(json!({
                        "ts": chrono::Utc::now().to_rfc3339(),
                        "event": "hook_error", "hook_event": "SubagentStop", "tool": name, "error": err
                    }));
                }
                if let Some(reason) = &stop.denied {
                    self.record_audit(json!({
                        "ts": chrono::Utc::now().to_rfc3339(),
                        "event": "hook_denied", "hook_event": "SubagentStop", "tool": name, "reason": reason
                    }));
                }
            }
            let post = hooks
                .post_tool_use(
                    "registry",
                    name,
                    &hook_input,
                    call_result.is_error,
                    &call_result.joined_text(),
                )
                .await;
            for err in &post.errors {
                tracing::warn!(tool = name, error = %err, "PostToolUse hook error");
                self.record_audit(json!({
                    "ts": chrono::Utc::now().to_rfc3339(),
                    "event": "hook_error", "hook_event": "PostToolUse", "tool": name, "error": err
                }));
            }
            if let Some(reason) = &post.denied {
                self.record_audit(json!({
                    "ts": chrono::Utc::now().to_rfc3339(),
                    "event": "hook_denied", "hook_event": "PostToolUse", "tool": name, "reason": reason
                }));
            }
        }
        Ok(call_result)
    }
}

/// Build a JSON Schema for a tool's object arguments.
pub fn object_schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
    })
}

pub fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("missing required string argument `{key}`"))
}

pub fn opt_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

pub fn opt_u64(args: &Value, key: &str) -> Result<Option<u64>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| anyhow!("argument `{key}` must be a non-negative integer")),
    }
}

pub fn opt_bool(args: &Value, key: &str) -> Result<Option<bool>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => bail!("argument `{key}` must be a boolean"),
    }
}

pub fn req_u64(args: &Value, key: &str) -> Result<u64> {
    opt_u64(args, key)?.ok_or_else(|| anyhow!("missing required integer argument `{key}`"))
}

/// Truncate to at most `max` chars, appending a marker when cut.
pub fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push_str(&format!("\n… [truncated at {max} chars]"));
    out
}

/// Parse a JSON string argument (defaulting to `{}` when absent).
pub fn opt_json(args: &Value, key: &str) -> Result<Value> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(json!({})),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(json!({})),
        Some(Value::String(s)) => {
            serde_json::from_str(s).with_context(|| format!("argument `{key}` is not valid JSON"))
        }
        Some(v) => Ok(v.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tool_enable_disable_persists_and_blocks_calls() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tools.json");
        let reg = ToolRegistry::with_state(&path);
        reg.register_fn("echo", "echo", object_schema(json!({}), &[]), |_| async {
            Ok(CallToolResult::text("hi"))
        });
        reg.register_fn("other", "other", object_schema(json!({}), &[]), |_| async {
            Ok(CallToolResult::text("ok"))
        });
        reg.set_enabled("echo", false).unwrap();
        assert!(reg.names().iter().all(|n| n != "echo"));
        assert!(reg.descriptors().iter().all(|d| d.name != "echo"));
        assert!(reg.all_names().contains(&"echo".to_string()));
        let blocked = reg.call("echo", json!({})).await;
        assert!(blocked.is_err());
        assert!(blocked.unwrap_err().to_string().contains("disabled"));

        let reopened = ToolRegistry::with_state(&path);
        reopened.register_fn("echo", "echo", object_schema(json!({}), &[]), |_| async {
            Ok(CallToolResult::text("hi"))
        });
        assert!(!reopened.is_enabled("echo"));
        reopened.set_enabled("echo", true).unwrap();
        assert_eq!(
            reopened
                .call("echo", json!({}))
                .await
                .unwrap()
                .joined_text(),
            "hi"
        );
    }

    #[tokio::test]
    async fn registry_dispatches_and_wraps_errors() {
        let reg = ToolRegistry::new();
        reg.register_fn(
            "echo",
            "echo args",
            object_schema(json!({"msg": {"type": "string"}}), &["msg"]),
            |args| async move { Ok(CallToolResult::text(req_str(&args, "msg")?.to_string())) },
        );
        reg.register_fn(
            "boom",
            "always fails",
            object_schema(json!({}), &[]),
            |_| async { bail!("kaboom") },
        );

        let ok = reg.call("echo", json!({"msg": "hi"})).await.unwrap();
        assert_eq!(ok.joined_text(), "hi");
        assert!(!ok.is_error);

        let failed = reg.call("boom", json!({})).await.unwrap();
        assert!(failed.is_error);
        assert!(failed.joined_text().contains("kaboom"));

        let unknown = reg.call("nope", json!({})).await;
        assert!(unknown.unwrap_err().to_string().contains("Unknown tool"));
    }
}
