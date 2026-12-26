//! Universal model gateway: one vendor-neutral OpenAI-compatible client for
//! hosted providers, self-hosted gateways and local Ollama/llama.cpp servers,
//! plus a streaming tool-calling agent loop that executes tool calls through
//! the local MCP registry.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock, Weak};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{object_schema, opt_bool, opt_str, opt_u64, req_str, truncate_chars, ToolRegistry};
use crate::mcp::protocol::CallToolResult;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HarnessConfig {
    pub api_key: Option<String>,
    /// OpenAI-compatible base URL, for example `https://api.openai.com/v1`,
    /// `https://openrouter.ai/api/v1`, `https://api.deepseek.com/v1` or a local
    /// Ollama endpoint at `http://127.0.0.1:11434/v1`.
    pub base_url: String,
    pub model: String,
    pub request_timeout_secs: u64,
    pub max_steps: usize,
    pub max_tokens: Option<u32>,
    /// When no API key is set, probe local OpenAI-compatible servers (Ollama)
    /// and use the first one with a usable model.
    pub auto_discover_local: bool,
    /// Additional local OpenAI-compatible base URLs to probe during discovery.
    pub local_urls: Vec<String>,
    /// Optional `reasoning_effort` request field. When unset, local models get
    /// `"none"` so thinking models (Qwen 3.5, etc.) reply promptly and can call
    /// tools. Set to `""` to omit the field entirely.
    pub reasoning_effort: Option<String>,
    /// Explicit model context window in tokens. When set, the input budget is
    /// this window minus the output reservation. Never inferred from the model
    /// name or reported billing counters.
    #[serde(default)]
    pub context_window_tokens: Option<usize>,
    /// Explicit input token budget, capped by context_window - output reserve
    /// when a window is configured.
    #[serde(default)]
    pub context_input_budget_tokens: Option<usize>,
    /// Tokens reserved for the response; defaults to max_tokens or 4096.
    #[serde(default)]
    pub context_output_reserve_tokens: Option<usize>,
    /// Compaction trigger fraction of the input budget (default 0.80).
    #[serde(default)]
    pub context_threshold_ratio: Option<f64>,
    /// Target occupancy fraction after compaction (default 0.60).
    #[serde(default)]
    pub context_target_ratio: Option<f64>,
    /// Compaction backend: `node-bridge`, `native` or `auto`.
    #[serde(default)]
    pub compaction_backend: Option<String>,
    /// Optional directory containing the JS compaction bridge packages.
    /// Legacy config key `node_bridge_root` is accepted as an alias.
    #[serde(default, alias = "node_bridge_root")]
    pub node_bridge_root: Option<String>,
    /// Explicit image-input capability override for the configured model.
    /// `None` uses the conservative built-in model-family classifier; set
    /// `true` for a custom/local vision endpoint or `false` to force explicit
    /// unsupported-model handling for a text-only model.
    #[serde(default)]
    pub vision_capable: Option<bool>,
    /// Saved OpenCode API credential used by the shared model-preset bucket
    /// (covers both OpenCode Go and OpenCode presets).
    /// Kept separately from `api_key` so switching between local Ollama and
    /// OpenCode presets does not lose the credential.
    #[serde(default)]
    pub opencode_api_key: Option<String>,
    /// Saved Sarvam AI API credential used by the shared model-preset bucket.
    #[serde(default)]
    pub sarvam_api_key: Option<String>,
    /// Runtime-only per-origin credentials so switching providers does not
    /// send one provider's key to another endpoint.
    #[serde(skip)]
    pub provider_keys: BTreeMap<String, String>,
}

impl Default for HarnessConfig {
    fn default() -> Self {
        Self {
            api_key: None,
            base_url: String::new(),
            model: String::new(),
            request_timeout_secs: 120,
            max_steps: 16,
            max_tokens: None,
            auto_discover_local: true,
            local_urls: Vec::new(),
            reasoning_effort: None,
            context_window_tokens: None,
            context_input_budget_tokens: None,
            context_output_reserve_tokens: None,
            context_threshold_ratio: None,
            context_target_ratio: None,
            compaction_backend: None,
            node_bridge_root: None,
            vision_capable: None,
            opencode_api_key: None,
            sarvam_api_key: None,
            provider_keys: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// Raw JSON string as returned by the model (may be malformed).
    pub arguments: String,
}

/// Normalized provider termination reasons. Unknown/missing reasons are never
/// treated as successful completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProviderTermination {
    Completed,
    LengthExceeded,
    ToolCalls,
    ContentFiltered,
    Cancelled,
    Timeout,
    ProviderError,
    InterruptedStream,
    #[default]
    Unknown,
}

impl ProviderTermination {
    pub fn from_raw(raw: Option<&str>) -> Self {
        let Some(raw) = raw.map(str::trim).filter(|r| !r.is_empty()) else {
            return ProviderTermination::Unknown;
        };
        match raw.to_ascii_lowercase().as_str() {
            "stop" | "end_turn" | "completed" | "complete" => ProviderTermination::Completed,
            "length" | "max_tokens" | "max_output_tokens" | "token_limit" => {
                ProviderTermination::LengthExceeded
            }
            "tool_calls" | "function_call" | "tool_use" => ProviderTermination::ToolCalls,
            "content_filter" | "content_filtered" | "safety" | "refusal" => {
                ProviderTermination::ContentFiltered
            }
            "cancelled" | "canceled" | "abort" | "aborted" => ProviderTermination::Cancelled,
            "timeout" | "timed_out" | "deadline_exceeded" => ProviderTermination::Timeout,
            "error" | "provider_error" => ProviderTermination::ProviderError,
            "interrupted" | "interrupted_stream" | "incomplete" | "disconnected" => {
                ProviderTermination::InterruptedStream
            }
            _ => ProviderTermination::Unknown,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ProviderTermination::Completed => "completed",
            ProviderTermination::LengthExceeded => "length_exceeded",
            ProviderTermination::ToolCalls => "tool_calls",
            ProviderTermination::ContentFiltered => "content_filtered",
            ProviderTermination::Cancelled => "cancelled",
            ProviderTermination::Timeout => "timeout",
            ProviderTermination::ProviderError => "provider_error",
            ProviderTermination::InterruptedStream => "interrupted_stream",
            ProviderTermination::Unknown => "unknown",
        }
    }

    pub fn is_success_completion(self) -> bool {
        matches!(self, ProviderTermination::Completed)
    }

    pub fn stop_reason(self) -> &'static str {
        match self {
            ProviderTermination::Completed => "completed",
            ProviderTermination::LengthExceeded => "output_truncated",
            ProviderTermination::ToolCalls => "tool_calls",
            ProviderTermination::ContentFiltered => "content_filtered",
            ProviderTermination::Cancelled => "cancelled",
            ProviderTermination::Timeout => "timed_out",
            ProviderTermination::ProviderError => "provider_error",
            ProviderTermination::InterruptedStream => "interrupted_stream",
            ProviderTermination::Unknown => "unknown_termination",
        }
    }

    pub fn terminal_outcome(self) -> TerminalOutcome {
        match self {
            ProviderTermination::Completed | ProviderTermination::ToolCalls => {
                TerminalOutcome::Completed
            }
            ProviderTermination::LengthExceeded => TerminalOutcome::OutputTruncated,
            ProviderTermination::ContentFiltered
            | ProviderTermination::InterruptedStream
            | ProviderTermination::Unknown => TerminalOutcome::PartiallyCompleted,
            ProviderTermination::Cancelled => TerminalOutcome::Cancelled,
            ProviderTermination::Timeout => TerminalOutcome::TimedOut,
            ProviderTermination::ProviderError => TerminalOutcome::ProviderError,
        }
    }
}

/// Unified terminal classification shared by CLI output, UI events and sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TerminalOutcome {
    #[default]
    Completed,
    PartiallyCompleted,
    AwaitingApproval,
    PermissionDenied,
    InvalidConfiguration,
    InvalidInput,
    ProviderError,
    InvalidProviderResponse,
    ContextExhausted,
    OutputTruncated,
    MaximumTurnsExceeded,
    SessionConflict,
    PersistenceFailure,
    Cancelled,
    TimedOut,
    InternalError,
}

impl TerminalOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            TerminalOutcome::Completed => "completed",
            TerminalOutcome::PartiallyCompleted => "partially_completed",
            TerminalOutcome::AwaitingApproval => "awaiting_approval",
            TerminalOutcome::PermissionDenied => "permission_denied",
            TerminalOutcome::InvalidConfiguration => "invalid_configuration",
            TerminalOutcome::InvalidInput => "invalid_input",
            TerminalOutcome::ProviderError => "provider_error",
            TerminalOutcome::InvalidProviderResponse => "invalid_provider_response",
            TerminalOutcome::ContextExhausted => "context_exhausted",
            TerminalOutcome::OutputTruncated => "output_truncated",
            TerminalOutcome::MaximumTurnsExceeded => "maximum_turns_exceeded",
            TerminalOutcome::SessionConflict => "session_conflict",
            TerminalOutcome::PersistenceFailure => "persistence_failure",
            TerminalOutcome::Cancelled => "cancelled",
            TerminalOutcome::TimedOut => "timed_out",
            TerminalOutcome::InternalError => "internal_error",
        }
    }

    pub fn is_completed(self) -> bool {
        matches!(self, TerminalOutcome::Completed)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatResponse {
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    /// Raw provider finish reason preserved for diagnostics.
    pub finish_reason: Option<String>,
    #[serde(default)]
    pub termination: ProviderTermination,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub termination_detail: Option<String>,
    pub usage: Value,
    /// The assistant message object, to append verbatim to the conversation.
    pub raw_message: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentStep {
    pub step: usize,
    pub tool: String,
    pub arguments: Value,
    pub output: String,
    pub is_error: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentLoopResult {
    pub answer: String,
    pub stop_reason: String,
    pub steps: Vec<AgentStep>,
    pub usage: Value,
    #[serde(default)]
    pub outcome: TerminalOutcome,
    #[serde(default)]
    pub provider_termination: ProviderTermination,
    #[serde(default)]
    pub provider_finish_reason: Option<String>,
}

impl AgentLoopResult {
    /// Whether this turn has no recoverable assistant outcome and should have
    /// its reserved session user message removed instead of committed.
    pub fn session_should_abort(&self) -> bool {
        matches!(self.stop_reason.as_str(), "cancelled" | "empty_response")
            || (matches!(
                self.outcome,
                TerminalOutcome::InvalidProviderResponse
                    | TerminalOutcome::ProviderError
                    | TerminalOutcome::TimedOut
            ) && self.answer.trim().is_empty()
                && self.steps.is_empty())
    }
}

/// One streaming delta from the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamDelta {
    Content(String),
    Reasoning(String),
}

#[derive(Debug, Clone)]
struct RuntimeState {
    ready: bool,
    local: bool,
    provider: String,
    error: Option<String>,
}

pub struct ModelGateway {
    cfg: RwLock<HarnessConfig>,
    state: RwLock<RuntimeState>,
    client: reqwest::Client,
    discovery_lock: tokio::sync::Mutex<()>,
    /// Optional skill/plugin integrations injected into agent sessions
    /// created by `gateway_agent` and `run_agent`.
    integrations: RwLock<
        Option<(
            Arc<crate::skills::SkillRegistry>,
            Arc<crate::plugins::PluginManager>,
        )>,
    >,
}

const NO_PROVIDER_ERROR: &str = "No model provider is configured and no local OpenAI-compatible server was found. \
Set HARNESS_BASE_URL + HARNESS_API_KEY + HARNESS_MODEL (or harness.base_url/model in config) for any OpenAI-compatible provider, \
or start Ollama / another local model server.";

impl ModelGateway {
    pub fn new(cfg: HarnessConfig) -> Result<Self> {
        // No client-wide timeout: streaming responses can legitimately run
        // longer than request_timeout_secs while text is still arriving. Total
        // timeouts are applied per request for non-streaming calls and as idle
        // timeouts between stream chunks.
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .build()
            .context("building LLM HTTP client")?;
        let key = resolve_key(&cfg);
        let local = is_local_url(&cfg.base_url);
        let ready = (key.is_some() && !cfg.base_url.trim().is_empty()) || local;
        let provider = provider_name(&cfg.base_url, local, ready);
        Ok(Self {
            cfg: RwLock::new(cfg),
            state: RwLock::new(RuntimeState {
                ready,
                local,
                provider: provider.into(),
                error: None,
            }),
            client,
            discovery_lock: tokio::sync::Mutex::new(()),
            integrations: RwLock::new(None),
        })
    }

    pub fn config(&self) -> HarnessConfig {
        self.cfg.read().expect("harness config poisoned").clone()
    }

    pub fn replace_config(&self, mut config: HarnessConfig) {
        {
            let old = self.cfg.read().expect("harness config poisoned").clone();
            let old_origin = provider_origin(&old.base_url);
            let new_origin = provider_origin(&config.base_url);
            if old_origin != new_origin {
                if let Some(key) = old.api_key.clone().filter(|k| !k.trim().is_empty()) {
                    config.provider_keys.entry(old_origin).or_insert(key);
                }
                if config.api_key.is_none() {
                    config.api_key = config.provider_keys.get(&new_origin).cloned();
                }
            }
        }
        let local = is_local_url(&config.base_url);
        let ready = local || (resolve_key(&config).is_some() && !config.base_url.trim().is_empty());
        let provider = provider_name(&config.base_url, local, ready);
        *self.cfg.write().expect("harness config poisoned") = config;
        let mut state = self.state.write().expect("harness state poisoned");
        state.local = local;
        state.ready = ready;
        state.provider = provider;
        state.error = None;
    }

    pub fn api_key(&self) -> Option<String> {
        resolve_key(&self.config())
    }

    /// Human-readable provider name, e.g. "Ollama (local)" or "DeepSeek API".
    pub fn provider_label(&self) -> String {
        let state = self.state.read().expect("harness state poisoned");
        if let Some(err) = &state.error {
            if !state.ready {
                return format!("not connected ({})", truncate_chars(err, 120));
            }
        }
        state.provider.clone()
    }

    /// The active model and endpoint, e.g. "qwen3.5:4b @ http://127.0.0.1:11435/v1".
    pub fn model_label(&self) -> String {
        let cfg = self.config();
        format!("{} @ {}", cfg.model, cfg.base_url)
    }

    /// Whether the active provider is a local OpenAI-compatible server.
    pub fn is_local(&self) -> bool {
        self.state.read().expect("harness state poisoned").local
    }

    /// Whether the selected model accepts OpenAI-style image_url content parts.
    /// Explicit configuration always wins; otherwise only known multimodal model
    /// families are considered vision-capable. Unknown/text-only models are
    /// rejected explicitly by the chat tool loop instead of silently dropping
    /// image data or sending an invalid part to a provider that cannot decode it.
    pub fn supports_images(&self, model: Option<&str>) -> bool {
        let cfg = self.config();
        if let Some(explicit) = cfg.vision_capable {
            return explicit;
        }
        let configured = model
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .unwrap_or(&cfg.model)
            .to_ascii_lowercase();
        const VISION_HINTS: &[&str] = &[
            "vision",
            "gpt-4o",
            "gpt-4.1",
            "gpt-4-turbo",
            "gpt-5",
            "claude-3",
            "claude-4",
            "gemini",
            "llava",
            "pixtral",
            "internvl",
            "minicpm-v",
            "deepseek-vl",
            "qwen-vl",
            "qwen2-vl",
            "qwen2.5-vl",
            "qwen3-vl",
            "qwen2.5vl",
            "qwen2vl",
            "qwen3vl",
            "gemma-3",
            "gemma3",
            "gemma4",
            "mistral-small-3.1",
            "-vl",
            "vl-",
            "omni-moderation",
        ];
        VISION_HINTS.iter().any(|hint| configured.contains(hint))
    }

    pub fn set_model(&self, model: &str) {
        let mut cfg = self.cfg.write().expect("harness config poisoned");
        cfg.model = model.trim().to_string();
    }

    /// Point the harness at a different endpoint (and optionally model). This
    /// resets discovery so the next call re-resolves the provider.
    pub fn set_provider(&self, base_url: &str, model: Option<&str>, api_key: Option<&str>) {
        let mut cfg = self.cfg.write().expect("harness config poisoned");
        let old_origin = provider_origin(&cfg.base_url);
        let new_base = base_url.trim().trim_end_matches('/').to_string();
        let new_origin = provider_origin(&new_base);
        cfg.base_url = new_base;
        if let Some(m) = model {
            cfg.model = m.trim().to_string();
        }
        if old_origin != new_origin {
            // Keep the old credential only under the origin it belongs to.
            if let Some(old_key) = cfg.api_key.take().filter(|k| !k.trim().is_empty()) {
                cfg.provider_keys.entry(old_origin).or_insert(old_key);
            }
            cfg.api_key = api_key
                .map(str::trim)
                .filter(|k| !k.is_empty())
                .map(str::to_string)
                .or_else(|| cfg.provider_keys.get(&new_origin).cloned());
            // Preset-specific limits must not carry over to a different provider.
            cfg.context_window_tokens = None;
            cfg.vision_capable = None;
            cfg.reasoning_effort = None;
        } else if let Some(k) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
            cfg.api_key = Some(k.to_string());
        }
        let local = is_local_url(&cfg.base_url);
        let has_key = resolve_key(&cfg).is_some() && !cfg.base_url.trim().is_empty();
        let provider = provider_name(&cfg.base_url, local, has_key || local);
        drop(cfg);
        let mut state = self.state.write().expect("harness state poisoned");
        state.ready = has_key || local;
        state.local = local;
        state.provider = provider;
        state.error = None;
    }

    /// Set or clear the API key for the current provider at runtime (used by
    /// the CLI `/login` and `/logout` compatibility commands).
    pub fn set_api_key(&self, key: Option<&str>) {
        let mut cfg = self.cfg.write().expect("harness config poisoned");
        cfg.api_key = key
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .map(str::to_string);
        let local = is_local_url(&cfg.base_url);
        let has_key = resolve_key(&cfg).is_some() && !cfg.base_url.trim().is_empty();
        let provider = provider_name(&cfg.base_url, local, has_key || local);
        drop(cfg);
        let mut state = self.state.write().expect("harness state poisoned");
        state.ready = has_key || local;
        state.local = local;
        state.provider = provider;
        state.error = None;
    }

    /// Update the optional `reasoning_effort` request field at runtime.
    pub fn set_reasoning_effort(&self, effort: Option<&str>) {
        let mut cfg = self.cfg.write().expect("harness config poisoned");
        cfg.reasoning_effort = effort
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string);
    }

    fn endpoint(&self, cfg: &HarnessConfig) -> String {
        format!("{}/chat/completions", cfg.base_url.trim_end_matches('/'))
    }

    fn models_endpoint(cfg: &HarnessConfig) -> String {
        format!("{}/models", cfg.base_url.trim_end_matches('/'))
    }

    /// Resolve the provider on first use: if there is no API key, probe local
    /// OpenAI-compatible servers (Ollama) and adopt one with a usable model.
    pub async fn ensure_ready(&self) -> Result<()> {
        if self.state.read().expect("harness state poisoned").ready {
            return Ok(());
        }
        let _guard = self.discovery_lock.lock().await;
        if self.state.read().expect("harness state poisoned").ready {
            return Ok(());
        }

        let cfg = self.config();
        let key = self.api_key();
        if key.is_some() {
            if cfg.base_url.trim().is_empty() {
                return Err(self.mark_failed(
                    "HARNESS_BASE_URL is not set. Configure an OpenAI-compatible endpoint (for example \
                     https://api.openai.com/v1, https://openrouter.ai/api/v1 or http://127.0.0.1:11434/v1) \
                     or unset HARNESS_API_KEY to auto-discover a local model server.",
                ));
            }
            let local = is_local_url(&cfg.base_url);
            if local && cfg.reasoning_effort.is_none() {
                self.cfg
                    .write()
                    .expect("harness config poisoned")
                    .reasoning_effort = Some("none".into());
            }
            let provider = provider_name(&cfg.base_url, local, true);
            self.mark_ready(local, &provider);
            return Ok(());
        }

        let explicit_base = cfg.base_url.trim_end_matches('/').trim().to_string();
        let base_is_custom = !explicit_base.is_empty();
        if !cfg.auto_discover_local && !is_local_url(&explicit_base) && !base_is_custom {
            return Err(self.mark_failed(NO_PROVIDER_ERROR));
        }

        // Candidate endpoints, in discovery order.
        let mut candidates: Vec<String> = Vec::new();
        let mut push = |url: String| {
            let url = normalize_base_url(&url);
            if !url.is_empty() && !candidates.iter().any(|c| c == &url) {
                candidates.push(url);
            }
        };
        if base_is_custom || is_local_url(&explicit_base) {
            push(explicit_base.clone());
        }
        if cfg.auto_discover_local {
            for url in &cfg.local_urls {
                push(url.clone());
            }
            for var in ["HARNESS_BASE_URL", "OLLAMA_HOST", "OLLAMA_BASE_URL"] {
                if let Ok(v) = std::env::var(var) {
                    if !v.trim().is_empty() {
                        push(v);
                    }
                }
            }
            for port in [11434u16, 11435, 11436] {
                push(format!("http://127.0.0.1:{port}/v1"));
            }
        }
        if candidates.is_empty() {
            return Err(self.mark_failed(NO_PROVIDER_ERROR));
        }

        // Probe every candidate so an explicitly configured model or a coding
        // model (qwen/coder) wins over an arbitrary model on another port.
        struct Found {
            base_url: String,
            models: Vec<String>,
        }
        let mut found: Vec<Found> = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        for url in &candidates {
            match probe_models(&self.client, url).await {
                Ok(models) if !models.is_empty() => found.push(Found {
                    base_url: url.clone(),
                    models,
                }),
                Ok(_) => errors.push(format!("{url}: no models")),
                Err(e) => errors.push(format!("{url}: {}", truncate_chars(&e.to_string(), 120))),
            }
        }

        // An explicitly configured base URL (custom remote without key) may not
        // expose /models; trust the user's endpoint/model selection.
        if found.is_empty() && base_is_custom {
            let local = is_local_url(&explicit_base);
            if local && cfg.reasoning_effort.is_none() {
                self.cfg
                    .write()
                    .expect("harness config poisoned")
                    .reasoning_effort = Some("none".into());
            }
            self.mark_ready(
                local,
                if local {
                    "OpenAI-compatible (local)"
                } else {
                    "OpenAI-compatible"
                },
            );
            return Ok(());
        }
        if found.is_empty() {
            let detail = if errors.is_empty() {
                String::new()
            } else {
                format!(" [{}]", errors.join("; "))
            };
            return Err(self.mark_failed(&format!("{NO_PROVIDER_ERROR}{detail}")));
        }

        // 1) If an explicit model is configured and exists anywhere, use it.
        let configured = cfg.model.trim().to_string();
        let explicit_model = !configured.is_empty();
        let mut choice: Option<(String, String)> = None;
        if explicit_model {
            for f in &found {
                if f.models.iter().any(|m| m == &configured) {
                    choice = Some((f.base_url.clone(), configured.clone()));
                    break;
                }
            }
        }
        // 2) Otherwise prefer a model that looks like a coding model.
        if choice.is_none() {
            'outer: for f in &found {
                for m in &f.models {
                    let lower = m.to_ascii_lowercase();
                    if lower.contains("qwen")
                        || lower.contains("coder")
                        || lower.contains("deepseek")
                    {
                        choice = Some((f.base_url.clone(), m.clone()));
                        break 'outer;
                    }
                }
            }
        }
        // 3) Fall back to the first reachable server / first model.
        let (base_url, model) = choice.unwrap_or_else(|| {
            let f = &found[0];
            (f.base_url.clone(), f.models[0].clone())
        });
        let local = is_local_url(&base_url);
        let provider = if local {
            "Ollama (local)"
        } else {
            "OpenAI-compatible"
        };
        {
            let mut guard = self.cfg.write().expect("harness config poisoned");
            guard.base_url = base_url;
            guard.model = model;
            if local && guard.reasoning_effort.is_none() {
                guard.reasoning_effort = Some("none".into());
            }
        }
        self.mark_ready(local, provider);
        Ok(())
    }

    fn mark_ready(&self, local: bool, provider: &str) {
        let mut state = self.state.write().expect("harness state poisoned");
        state.ready = true;
        state.local = local;
        state.provider = provider.to_string();
        state.error = None;
    }

    fn mark_failed(&self, msg: &str) -> anyhow::Error {
        let mut state = self.state.write().expect("harness state poisoned");
        state.ready = false;
        state.error = Some(msg.to_string());
        anyhow!("{msg}")
    }

    /// List models available from the active provider (or discovered local server).
    pub async fn list_models(&self) -> Result<Vec<String>> {
        self.ensure_ready().await?;
        let cfg = self.config();
        let key = self.api_key();
        let mut req = self.client.get(Self::models_endpoint(&cfg));
        if let Some(k) = key.as_deref() {
            req = req.bearer_auth(k);
        }
        let resp = req.send().await.context("listing models")?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!(
                "model list returned {status}: {}",
                truncate_chars(&text, 300)
            );
        }
        let value: Value = serde_json::from_str(&text).context("parsing model list JSON")?;
        let models = parse_model_list(&value);
        if models.is_empty() {
            bail!("provider returned no models");
        }
        Ok(models)
    }

    // Serialize the projection directly into the HTTP buffer. No intermediate
    // JSON tree, even for image-bearing messages and multi-step tool loops.
    #[allow(clippy::too_many_arguments)]
    fn post_chat(
        &self,
        cfg: &HarnessConfig,
        messages: &[Cow<'_, Value>],
        tools: &[&Value],
        model: Option<&str>,
        temperature: Option<f64>,
        max_tokens: Option<u32>,
        stream: bool,
        opencode_session_id: Option<&str>,
    ) -> reqwest::RequestBuilder {
        #[derive(Serialize)]
        struct StreamOptions {
            include_usage: bool,
        }
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            max_tokens: Option<u32>,
            messages: &'a [Cow<'a, Value>],
            model: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            reasoning_effort: Option<&'a str>,
            stream: bool,
            #[serde(skip_serializing_if = "Option::is_none")]
            stream_options: Option<StreamOptions>,
            #[serde(skip_serializing_if = "Option::is_none")]
            temperature: Option<f64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            tool_choice: Option<&'static str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            tools: Option<&'a [&'a Value]>,
        }
        let effective_model = model
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .unwrap_or(&cfg.model);
        let replays_reasoning = provider_replays_reasoning(&cfg.base_url, effective_model);
        let filtered: Option<Vec<Value>> = if replays_reasoning {
            None
        } else {
            let mut changed = false;
            let mut out = Vec::with_capacity(messages.len());
            for message in messages {
                let value = message.as_ref();
                if value
                    .as_object()
                    .map(|o| o.contains_key("reasoning_content"))
                    .unwrap_or(false)
                {
                    let mut cloned = value.clone();
                    if let Some(obj) = cloned.as_object_mut() {
                        obj.remove("reasoning_content");
                    }
                    changed = true;
                    out.push(cloned);
                } else {
                    out.push(value.clone());
                }
            }
            changed.then_some(out)
        };
        let wire: Vec<Cow<'_, Value>> = match &filtered {
            Some(values) => values.iter().map(Cow::Borrowed).collect(),
            None => messages.iter().map(|m| Cow::Borrowed(m.as_ref())).collect(),
        };
        let body = Body {
            model: effective_model,
            messages: &wire,
            stream,
            stream_options: (stream && reports_streamed_usage(&cfg.base_url)).then_some(
                StreamOptions {
                    include_usage: true,
                },
            ),
            temperature,
            max_tokens: max_tokens.or(cfg.max_tokens),
            reasoning_effort: match cfg.reasoning_effort.as_deref() {
                Some("") => None,
                None if self.is_local() => Some("none"),
                other => other,
            },
            tool_choice: (!tools.is_empty()).then_some("auto"),
            tools: (!tools.is_empty()).then_some(tools),
        };
        let mut req = self.client.post(self.endpoint(cfg)).json(&body);
        if !stream {
            req = req.timeout(Duration::from_secs(cfg.request_timeout_secs.max(1)));
        }
        if let Some(key) = resolve_key(cfg) {
            req = req.bearer_auth(key);
        }
        if is_opencode_go_url(&cfg.base_url) {
            let session = opencode_session_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|id| format!("harness-{id}"))
                .unwrap_or_else(|| conversation_session_id(messages));
            req = req.header("x-opencode-session", session).header(
                "User-Agent",
                concat!("Ann-Harness/", env!("CARGO_PKG_VERSION")),
            );
        }
        req
    }

    pub async fn chat(
        &self,
        messages: Vec<Value>,
        tools: Option<Vec<Value>>,
        model: Option<&str>,
        temperature: Option<f64>,
        max_tokens: Option<u32>,
    ) -> Result<ChatResponse> {
        self.ensure_ready().await?;
        let cfg = self.config();
        let sensitive = || redaction_fragments_for(&cfg, &messages);
        let wire: Vec<_> = messages.iter().map(Cow::Borrowed).collect();
        let schemas: Vec<_> = tools.iter().flatten().collect();
        let mut attempt = 0usize;
        let (status, text) = loop {
            let resp = match self
                .post_chat(
                    &cfg,
                    &wire,
                    &schemas,
                    model,
                    temperature,
                    max_tokens,
                    false,
                    None,
                )
                .send()
                .await
            {
                Ok(resp) => resp,
                // Only a request that never reached the provider is safe to
                // repeat: one that timed out may still be running and billed.
                Err(err) if err.is_connect() && attempt < 2 => {
                    attempt += 1;
                    tokio::time::sleep(retry_delay(None, attempt)).await;
                    continue;
                }
                Err(err) => return Err(transport_provider_error(&err, &sensitive())),
            };
            let status = resp.status();
            let retry_after = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            let text = resp.text().await.context("reading LLM response")?;
            if !status.is_success() && retryable_status(status.as_u16()) && attempt < 2 {
                attempt += 1;
                tokio::time::sleep(retry_delay(retry_after.as_deref(), attempt)).await;
                continue;
            }
            break (status, text);
        };
        if !status.is_success() {
            return Err(http_provider_error(status, &text, &sensitive()));
        }
        let value: Value = serde_json::from_str(&text).context("parsing LLM response JSON")?;
        let parsed = parse_chat_response(&value)?;
        validate_single_completion(&parsed)?;
        Ok(parsed)
    }

    /// Like [`Self::chat`] but asks the provider to stream and invokes
    /// `on_delta` for every content / reasoning chunk.
    #[allow(clippy::too_many_arguments)]
    pub async fn chat_stream<F>(
        &self,
        messages: Vec<Value>,
        tools: Option<Vec<Value>>,
        model: Option<&str>,
        temperature: Option<f64>,
        max_tokens: Option<u32>,
        on_delta: &mut F,
    ) -> Result<ChatResponse>
    where
        F: FnMut(StreamDelta),
    {
        self.chat_stream_cancellable(
            messages,
            tools,
            model,
            temperature,
            max_tokens,
            None,
            on_delta,
        )
        .await?
        .ok_or_else(|| anyhow!("chat stream cancelled"))
    }

    /// Streaming chat with cooperative cancellation. When `cancel` becomes true
    /// while waiting for headers, streaming SSE chunks, or reading a non-SSE
    /// body, the request future is dropped immediately and `Ok(None)` is
    /// returned; no further deltas are emitted after cancellation.
    #[allow(clippy::too_many_arguments)]
    pub async fn chat_stream_cancellable<F>(
        &self,
        messages: Vec<Value>,
        tools: Option<Vec<Value>>,
        model: Option<&str>,
        temperature: Option<f64>,
        max_tokens: Option<u32>,
        cancel: Option<Arc<AtomicBool>>,
        on_delta: &mut F,
    ) -> Result<Option<ChatResponse>>
    where
        F: FnMut(StreamDelta),
    {
        let wire: Vec<_> = messages.iter().map(Cow::Borrowed).collect();
        let schemas: Vec<_> = tools.iter().flatten().collect();
        self.stream_projection_with_session(
            &wire,
            &schemas,
            model,
            temperature,
            max_tokens,
            cancel,
            None,
            on_delta,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn stream_projection_with_session<F>(
        &self,
        messages: &[Cow<'_, Value>],
        tools: &[&Value],
        model: Option<&str>,
        temperature: Option<f64>,
        max_tokens: Option<u32>,
        cancel: Option<Arc<AtomicBool>>,
        opencode_session_id: Option<&str>,
        on_delta: &mut F,
    ) -> Result<Option<ChatResponse>>
    where
        F: FnMut(StreamDelta),
    {
        if is_cancel_requested(&cancel) {
            return Ok(None);
        }
        self.ensure_ready().await?;
        if is_cancel_requested(&cancel) {
            return Ok(None);
        }
        let cfg = self.config();
        // Extract redaction fragments only when a diagnostic actually needs them.
        let sensitive = || {
            sensitive_for_iter(
                messages.iter().map(|v| v.as_ref()),
                resolve_key(&cfg).as_deref(),
            )
        };
        let timeout_secs = cfg.request_timeout_secs.max(1);
        let mut attempt = 0usize;
        let resp = loop {
            let request = self.post_chat(
                &cfg,
                messages,
                tools,
                model,
                temperature,
                max_tokens,
                true,
                opencode_session_id,
            );
            let send = tokio::time::timeout(Duration::from_secs(timeout_secs), request.send());
            let res = tokio::select! {
                _ = wait_for_cancel(&cancel) => return Ok(None),
                r = send => r,
            };
            match res {
                Ok(Ok(resp)) => {
                    let status = resp.status();
                    if status.is_success() {
                        break resp;
                    }
                    let retry_after = resp
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    let text = tokio::select! {
                        _ = wait_for_cancel(&cancel) => return Ok(None),
                        text = resp.text() => text.unwrap_or_default(),
                    };
                    if retryable_status(status.as_u16()) && attempt < 2 {
                        attempt += 1;
                        let delay = retry_delay(retry_after.as_deref(), attempt);
                        tracing::warn!(status = %status, attempt, delay_ms = delay.as_millis() as u64, "transient provider error; retrying");
                        if !sleep_cancellable(delay, &cancel).await {
                            return Ok(None);
                        }
                        continue;
                    }
                    return Err(http_provider_error(status, &text, &sensitive()));
                }
                Ok(Err(err)) => {
                    // See `chat`: a request that timed out may already be billed.
                    if err.is_connect() && attempt < 2 {
                        attempt += 1;
                        let delay = retry_delay(None, attempt);
                        tracing::warn!(error = %err, attempt, "transient provider transport error; retrying");
                        if !sleep_cancellable(delay, &cancel).await {
                            return Ok(None);
                        }
                        continue;
                    }
                    return Err(transport_provider_error(&err, &sensitive()));
                }
                Err(_) => {
                    // Not repeated: the provider may already be generating (and
                    // billing) an answer to the request that timed out.
                    return Err(anyhow!(
                        "LLM request failed [timeout]: request timed out after {timeout_secs}s"
                    ));
                }
            }
        };
        let content_type = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();

        if !content_type.contains("text/event-stream") {
            // Provider ignored `stream: true` and returned a regular JSON body.
            let text = tokio::select! {
                _ = wait_for_cancel(&cancel) => return Ok(None),
                text = resp.text() => text.context("reading LLM response")?,
            };
            if is_cancel_requested(&cancel) {
                return Ok(None);
            }
            let value: Value = serde_json::from_str(&text).context("parsing LLM response JSON")?;
            let parsed = parse_chat_response(&value)?;
            if let Some(c) = parsed.content.as_ref().filter(|c| !c.is_empty()) {
                if !is_cancel_requested(&cancel) {
                    on_delta(StreamDelta::Content(c.clone()));
                }
            }
            return Ok(Some(parsed));
        }

        let mut stream = resp.bytes_stream();
        let mut buf = bytes::BytesMut::new();
        let mut scanned = 0;
        let mut content = String::new();
        let mut reasoning_content = String::new();
        let mut calls: BTreeMap<usize, PartialToolCall> = BTreeMap::new();
        let mut finish_reason: Option<String> = None;
        let mut usage = json!({});
        let mut done_seen = false;
        let mut stream_error: Option<String> = None;
        let mut provider_stream_error = false;
        let mut emit = |delta: StreamDelta| {
            if !is_cancel_requested(&cancel) {
                on_delta(delta);
            }
        };

        'stream_loop: loop {
            let next = tokio::select! {
                _ = wait_for_cancel(&cancel) => return Ok(None),
                next = tokio::time::timeout(Duration::from_secs(timeout_secs), stream.next()) => next,
            };
            let next = match next {
                Ok(next) => next,
                Err(_) => {
                    stream_error = Some(format!(
                        "LLM stream stalled [timeout]: no data for {timeout_secs}s"
                    ));
                    break;
                }
            };
            let Some(chunk) = next else { break };
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(err) => {
                    let kind = if err.is_timeout() {
                        ProviderErrorKind::Timeout
                    } else {
                        ProviderErrorKind::Connection
                    };
                    stream_error = Some(format!(
                        "LLM stream interrupted [{}]: {}",
                        kind.as_str(),
                        sanitize_provider_text(&format!("{err:#}"), &sensitive())
                    ));
                    break;
                }
            };
            // Frame before decoding: a transport chunk can split a UTF-8 scalar.
            buf.extend_from_slice(&chunk);
            while let Some(pos) = buf[scanned..].iter().position(|&b| b == b'\n') {
                if is_cancel_requested(&cancel) {
                    return Ok(None);
                }
                let frame = buf.split_to(scanned + pos + 1);
                scanned = 0;
                let line = String::from_utf8_lossy(&frame);
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix("data:") {
                    if rest.trim() == "[DONE]" {
                        done_seen = true;
                        break 'stream_loop;
                    }
                }
                if let Err(err) = process_sse_line(
                    trimmed,
                    &mut content,
                    &mut reasoning_content,
                    &mut calls,
                    &mut finish_reason,
                    &mut usage,
                    sensitive,
                    &mut emit,
                ) {
                    provider_stream_error = true;
                    stream_error = Some(format!("{err:#}"));
                    break 'stream_loop;
                }
            }
            scanned = buf.len();
        }
        let buf = String::from_utf8_lossy(&buf);
        if stream_error.is_none() && !buf.trim().is_empty() {
            if is_cancel_requested(&cancel) {
                return Ok(None);
            }
            let trimmed = buf.trim();
            if trimmed
                .strip_prefix("data:")
                .map(|r| r.trim() == "[DONE]")
                .unwrap_or(false)
            {
                done_seen = true;
            } else if let Err(err) = process_sse_line(
                trimmed,
                &mut content,
                &mut reasoning_content,
                &mut calls,
                &mut finish_reason,
                &mut usage,
                sensitive,
                &mut emit,
            ) {
                provider_stream_error = true;
                stream_error = Some(format!("{err:#}"));
            }
        }
        if is_cancel_requested(&cancel) {
            return Ok(None);
        }

        let termination = if let Some(raw) = finish_reason.as_deref() {
            ProviderTermination::from_raw(Some(raw))
        } else if provider_stream_error {
            ProviderTermination::ProviderError
        } else if stream_error.is_some() || !done_seen {
            ProviderTermination::InterruptedStream
        } else {
            ProviderTermination::Unknown
        };
        let termination_detail = stream_error.or_else(|| match termination {
            ProviderTermination::InterruptedStream if done_seen => {
                Some("stream ended without a finish_reason event".to_string())
            }
            ProviderTermination::InterruptedStream => {
                Some("stream ended before finish_reason or [DONE]".to_string())
            }
            ProviderTermination::Unknown => {
                Some("provider ended stream without a recognized finish_reason".to_string())
            }
            _ => None,
        });

        let tool_calls: Vec<ToolCall> = calls
            .into_values()
            .enumerate()
            .filter(|(_, c)| !c.name.is_empty())
            .map(|(i, c)| ToolCall {
                id: c.id.unwrap_or_else(|| format!("call_{i}")),
                name: c.name,
                arguments: if c.arguments.trim().is_empty() {
                    "{}".into()
                } else {
                    c.arguments
                },
            })
            .collect();

        let mut message = serde_json::Map::new();
        message.insert("role".into(), json!("assistant"));
        if content.is_empty() && !tool_calls.is_empty() {
            message.insert("content".into(), Value::Null);
        } else {
            message.insert("content".into(), json!(content));
        }
        if !reasoning_content.is_empty() {
            message.insert("reasoning_content".into(), json!(reasoning_content));
        }
        if !tool_calls.is_empty() {
            message.insert(
                "tool_calls".into(),
                Value::Array(
                    tool_calls
                        .iter()
                        .map(|c| {
                            json!({
                                "id": c.id,
                                "type": "function",
                                "function": {"name": c.name, "arguments": c.arguments},
                            })
                        })
                        .collect(),
                ),
            );
        }
        let raw_message = Value::Object(message);
        Ok(Some(ChatResponse {
            content: if content.is_empty() {
                None
            } else {
                Some(content)
            },
            reasoning_content: if reasoning_content.is_empty() {
                None
            } else {
                Some(reasoning_content)
            },
            tool_calls,
            finish_reason,
            termination,
            termination_detail,
            usage,
            raw_message,
        }))
    }

    /// Attach the skill catalog and plugin instructions/commands so sessions
    /// created by `gateway_agent` and `run_agent` receive them.
    pub fn set_integrations(
        &self,
        skills: Arc<crate::skills::SkillRegistry>,
        plugins: Arc<crate::plugins::PluginManager>,
    ) {
        *self.integrations.write().expect("integrations poisoned") = Some((skills, plugins));
    }

    /// Attach configured skill/plugin integrations to a chat session.
    pub fn attach_integrations(
        &self,
        session: crate::chat::ChatSession,
    ) -> crate::chat::ChatSession {
        let guard = self.integrations.read().expect("integrations poisoned");
        match guard.as_ref() {
            Some((skills, plugins)) => session.with_integrations(skills.clone(), plugins.clone()),
            None => session,
        }
    }

    /// Run a tool-calling agent loop against the local registry (one-shot).
    pub async fn run_agent(
        &self,
        registry: &ToolRegistry,
        task: &str,
        system: Option<&str>,
        model: Option<&str>,
        allowed_tools: Option<&[String]>,
        max_steps: Option<usize>,
    ) -> Result<AgentLoopResult> {
        let base = match system {
            Some(system) => crate::chat::ChatSession::with_system(system, None),
            None => crate::chat::ChatSession::default(),
        };
        let mut session = self.attach_integrations(base);
        if let Some(steps) = max_steps {
            session.max_steps = Some(steps);
        }
        let mut sink = |_ev: crate::chat::AgentEvent| {};
        session
            .send(self, registry, task, model, allowed_tools, &mut sink)
            .await
    }
}

#[derive(Debug, Default)]
struct PartialToolCall {
    id: Option<String>,
    name: String,
    arguments: String,
}

fn retryable_status(status: u16) -> bool {
    matches!(status, 429 | 502 | 503 | 504)
}

fn retry_delay(retry_after: Option<&str>, attempt: usize) -> Duration {
    if let Some(raw) = retry_after {
        if let Ok(secs) = raw.trim().parse::<u64>() {
            return Duration::from_millis((secs.saturating_mul(1000)).min(5_000));
        }
    }
    let base_ms = 250u64.saturating_mul(1u64 << attempt.min(4));
    // Small deterministic jitter derived from the attempt number.
    Duration::from_millis(base_ms + (attempt as u64 * 37) % 120)
}

/// Sleep for `delay` while honoring cancellation. Returns false if cancelled.
async fn sleep_cancellable(delay: Duration, cancel: &Option<Arc<AtomicBool>>) -> bool {
    tokio::select! {
        _ = wait_for_cancel(cancel) => false,
        _ = tokio::time::sleep(delay) => true,
    }
}

fn provider_replays_reasoning(url: &str, model: &str) -> bool {
    url_host(url).as_deref() == Some("api.deepseek.com")
        || (is_opencode_go_url(url) && url_path(url).contains("/go"))
        // Local OpenAI-compatible servers/proxies commonly emulate DeepSeek
        // thinking mode; keep the field so tool calls remain valid.
        || is_local_url(url)
        || model.to_ascii_lowercase().contains("deepseek")
}

#[allow(clippy::too_many_arguments)]
fn process_sse_line<F>(
    line: &str,
    content: &mut String,
    reasoning_content: &mut String,
    calls: &mut BTreeMap<usize, PartialToolCall>,
    finish_reason: &mut Option<String>,
    usage: &mut Value,
    sensitive: impl FnOnce() -> Vec<String>,
    on_delta: &mut F,
) -> Result<()>
where
    F: FnMut(StreamDelta),
{
    let Some(data) = line.strip_prefix("data:") else {
        return Ok(());
    };
    let data = data.trim();
    if data.is_empty() || data == "[DONE]" {
        return Ok(());
    }
    let Ok(value) = serde_json::from_str::<Value>(data) else {
        return Ok(());
    };
    if let Some(err) = value.get("error") {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| value.to_string());
        let code = err
            .get("code")
            .and_then(Value::as_str)
            .or_else(|| err.get("type").and_then(Value::as_str));
        let kind = classify_provider_error(None, code, &format!("{} {}", code.unwrap_or(""), msg));
        let msg = sanitize_provider_text(&msg, &sensitive());
        bail!("LLM stream error [{}]: {}", kind.as_str(), msg);
    }
    if value.get("usage").map(Value::is_object).unwrap_or(false) {
        *usage = value["usage"].clone();
    }
    let Some(choice) = value.pointer("/choices/0") else {
        return Ok(());
    };
    if let Some(fr) = choice.get("finish_reason").and_then(Value::as_str) {
        *finish_reason = Some(fr.to_string());
    }
    let Some(delta) = choice.get("delta") else {
        return Ok(());
    };

    if let Some(text) = delta_content(delta.get("content")) {
        if !text.is_empty() {
            content.push_str(&text);
            on_delta(StreamDelta::Content(text));
        }
    }
    let reasoning_value = delta
        .get("reasoning_content")
        .filter(|v| !v.is_null())
        .or_else(|| delta.get("reasoning"));
    if let Some(reasoning) = delta_content(reasoning_value) {
        if !reasoning.is_empty() {
            reasoning_content.push_str(&reasoning);
            on_delta(StreamDelta::Reasoning(reasoning));
        }
    }
    if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
        for (pos, tc) in tcs.iter().enumerate() {
            let index = tc
                .get("index")
                .and_then(Value::as_u64)
                .map(|i| i as usize)
                .unwrap_or(pos);
            let entry = calls.entry(index).or_default();
            if let Some(id) = tc.get("id").and_then(Value::as_str) {
                if !id.is_empty() {
                    entry.id = Some(id.to_string());
                }
            }
            if let Some(func) = tc.get("function") {
                if let Some(name) = func.get("name").and_then(Value::as_str) {
                    if !name.is_empty() && entry.name != name {
                        entry.name.push_str(name);
                    }
                }
                match func.get("arguments") {
                    Some(Value::String(s)) => entry.arguments.push_str(s),
                    Some(Value::Null) | None => {}
                    Some(other) => entry.arguments.push_str(&other.to_string()),
                }
            }
        }
    }
    Ok(())
}

/// Extract text from an OpenAI content field (string or array of text parts).
fn delta_content(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Array(parts)) => {
            let mut out = String::new();
            for part in parts {
                if let Some(t) = part.get("text").and_then(Value::as_str) {
                    out.push_str(t);
                } else if let Some(t) = part.as_str() {
                    out.push_str(t);
                }
            }
            if out.is_empty() {
                None
            } else {
                Some(out)
            }
        }
        _ => None,
    }
}

fn is_cancel_requested(cancel: &Option<Arc<AtomicBool>>) -> bool {
    cancel
        .as_ref()
        .map(|flag| flag.load(Ordering::SeqCst))
        .unwrap_or(false)
}

/// Resolves when the cancellation flag becomes true; never resolves if absent.
async fn wait_for_cancel(cancel: &Option<Arc<AtomicBool>>) {
    match cancel {
        Some(flag) => loop {
            if flag.load(Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        },
        None => std::future::pending::<()>().await,
    }
}

/// Structured provider failure categories shared by the chat client and the
/// Node compaction bridge so authentication, transport/connection, timeout,
/// context-overflow and ineffective-summarization failures are distinguishable
/// without parsing generic wrapper text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderErrorKind {
    Authentication,
    Timeout,
    Connection,
    ContextOverflow,
    IneffectiveSummarization,
    RateLimit,
    InvalidRequest,
    Server,
    Cancelled,
    Unknown,
}

impl ProviderErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderErrorKind::Authentication => "authentication",
            ProviderErrorKind::Timeout => "timeout",
            ProviderErrorKind::Connection => "connection",
            ProviderErrorKind::ContextOverflow => "context_overflow",
            ProviderErrorKind::IneffectiveSummarization => "ineffective_summarization",
            ProviderErrorKind::RateLimit => "rate_limit",
            ProviderErrorKind::InvalidRequest => "invalid_request",
            ProviderErrorKind::Server => "server",
            ProviderErrorKind::Cancelled => "cancelled",
            ProviderErrorKind::Unknown => "unknown",
        }
    }
}

/// Classify a provider/HTTP failure from status, provider code/type and its
/// redacted diagnostic text. Authentication and context overflow take
/// precedence over generic error wrappers so a bridge `ManualCompactionError`
/// with code `summary` still surfaces an underlying 401 as authentication.
pub fn classify_provider_error(
    status: Option<u16>,
    code: Option<&str>,
    message: &str,
) -> ProviderErrorKind {
    let code_l = code.unwrap_or("").to_ascii_lowercase();
    let msg_l = message.to_ascii_lowercase();
    let msg = format!("{code_l} {msg_l}");
    if code_l.contains("cancel") || code_l.contains("abort") {
        return ProviderErrorKind::Cancelled;
    }
    if matches!(status, Some(401) | Some(403))
        || code_l.contains("auth")
        || code_l.contains("invalid_credential")
        || code_l.contains("credential")
        || code_l.contains("invalid_api_key")
        || code_l.contains("unauthorized")
        || msg.contains("incorrect api key")
        || msg.contains("invalid api key")
        || msg.contains("invalid_api_key")
        || msg.contains("authentication failed")
        || msg.contains("unauthorized")
        || msg.contains("api key not valid")
        || msg.contains("permission denied")
    {
        return ProviderErrorKind::Authentication;
    }
    if code_l.contains("context_window")
        || code_l.contains("context_length")
        || code_l.contains("context_overflow")
        || msg.contains("context length exceeded")
        || msg.contains("context window exceeded")
        || msg.contains("maximum context length")
        || msg.contains("max context length")
        || msg.contains("context_length_exceeded")
        || msg.contains("context window")
        || msg.contains("prompt is too long")
        || msg.contains("input is too long")
        || msg.contains("messages is too long")
        || msg.contains("too many tokens")
        || msg.contains("exceeds the model context")
        || msg.contains("exceeded the model context")
    {
        return ProviderErrorKind::ContextOverflow;
    }
    if matches!(status, Some(408) | Some(504))
        || code_l.contains("timeout")
        || code_l.contains("timed_out")
        || code_l.contains("timedout")
        || code_l.contains("etimedout")
        || code_l.contains("deadline")
        || msg.contains("timed out")
        || msg.contains("timeout")
        || msg.contains("deadline exceeded")
    {
        return ProviderErrorKind::Timeout;
    }
    if code_l.contains("transport")
        || code_l.contains("connection")
        || code_l.contains("econnrefused")
        || code_l.contains("econnreset")
        || code_l.contains("enotfound")
        || code_l.contains("network")
        || code_l.contains("socket")
        || code_l.contains("dns")
        || msg.contains("connection refused")
        || msg.contains("failed to connect")
        || msg.contains("connect error")
        || msg.contains("error sending request")
        || msg.contains("client error (connect)")
        || msg.contains("dns error")
        || msg.contains("network is unreachable")
        || msg.contains("connection reset")
        || msg.contains("connection closed")
        || msg.contains("broken pipe")
        || msg.contains("getaddrinfo")
        || msg.contains("tcp connect error")
    {
        return ProviderErrorKind::Connection;
    }
    if code_l == "summary"
        || code_l.contains("ineffective")
        || code_l.contains("empty_summary")
        || msg.contains("could not produce a smaller")
        || msg.contains("summary is not smaller")
        || msg.contains("summarization produced no")
        || msg.contains("empty summary")
        || msg.contains("no summary text")
        || msg.contains("ineffective summar")
    {
        return ProviderErrorKind::IneffectiveSummarization;
    }
    if matches!(status, Some(429))
        || code_l.contains("rate_limit")
        || code_l.contains("rate limit")
        || code_l.contains("quota")
        || code_l.contains("throttl")
    {
        return ProviderErrorKind::RateLimit;
    }
    if matches!(status, Some(400) | Some(413) | Some(422))
        || code_l.contains("invalid_request")
        || code_l.contains("bad_request")
        || code_l.contains("invalid_args")
    {
        return ProviderErrorKind::InvalidRequest;
    }
    if status.map(|s| s >= 500).unwrap_or(false)
        || code_l.contains("server")
        || code_l.contains("internal")
    {
        return ProviderErrorKind::Server;
    }
    ProviderErrorKind::Unknown
}

fn sensitive_fragments_collect(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.chars().count() >= 6 && trimmed.chars().count() <= 12_000 {
                out.push(trimmed.to_string());
                // Also include distinctive sentinel-like tokens so provider
                // diagnostics that echo only part of a prompt are still redacted.
                for token in trimmed.split(|c: char| {
                    c.is_whitespace()
                        || matches!(
                            c,
                            ',' | ';' | ':' | '"' | '\'' | '(' | ')' | '[' | ']' | '{' | '}'
                        )
                }) {
                    let token = token.trim_matches('.');
                    let upper = token.chars().filter(|c| c.is_ascii_uppercase()).count();
                    if token.chars().count() >= 6
                        && (token.contains('_')
                            || token.contains('-')
                            || token.chars().any(|c| c.is_ascii_digit())
                            || upper >= 4)
                    {
                        out.push(token.to_string());
                    }
                }
            } else if trimmed.chars().count() > 12_000 {
                let head: String = trimmed.chars().take(600).collect();
                let tail: String = trimmed
                    .chars()
                    .rev()
                    .take(600)
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect();
                if !head.is_empty() {
                    out.push(head);
                }
                if !tail.is_empty() {
                    out.push(tail);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                sensitive_fragments_collect(item, out);
            }
        }
        Value::Object(map) => {
            for (key, item) in map {
                let key_l = key.to_ascii_lowercase();
                if key_l == "url" && item.as_str().is_some_and(|s| s.starts_with("data:")) {
                    continue;
                }
                sensitive_fragments_collect(item, out);
            }
        }
        _ => {}
    }
}

/// Collect configured credentials and the current request's user/content text
/// so provider diagnostics that echo them can be redacted before propagation
/// to errors, logs, CLI JSON or persisted session events.
pub fn collect_sensitive_fragments(messages: &[Value], api_key: Option<&str>) -> Vec<String> {
    sensitive_for_iter(messages, api_key)
}

fn sensitive_for_iter<'a>(
    messages: impl IntoIterator<Item = &'a Value>,
    api_key: Option<&str>,
) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        out.push(key.to_string());
    }
    for message in messages {
        if let Some(content) = message.get("content") {
            sensitive_fragments_collect(content, &mut out);
        }
        if let Some(calls) = message.get("tool_calls") {
            sensitive_fragments_collect(calls, &mut out);
        }
    }
    out.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let mut seen = std::collections::HashSet::new();
    out.retain(|item| seen.insert(item.clone()));
    out.truncate(128);
    out
}

/// Redact credentials, bearer tokens, sensitive request text and oversized
/// provider diagnostics while preserving the underlying provider message.
pub fn sanitize_provider_text(text: &str, sensitive: &[String]) -> String {
    let mut out = text.to_string();
    for secret in sensitive {
        if secret.chars().count() >= 4 && out.contains(secret) {
            out = out.replace(secret, "[REDACTED]");
        }
    }
    static PATTERNS: OnceLock<Vec<regex::Regex>> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        [
            r"(?i)(bearer\s+)[A-Za-z0-9._~+/=-]{4,}",
            r#"(?i)((?:api[_-]?key|access[_-]?token|refresh[_-]?token|auth[_-]?token|token|password|passwd|secret|authorization)\s*[:=]\s*["']?)[^\s"',;}\]]+"#,
            r"(?i)\bsk-[A-Za-z0-9_-]{6,}\b",
            r"(?i)\b(?:ghp|github_pat|xox[baprs])_[A-Za-z0-9_]{8,}\b",
            r"(?i)(https?://)[^/\s:@]+:[^/\s@]+@",
        ]
        .iter()
        .filter_map(|pattern| regex::Regex::new(pattern).ok())
        .collect()
    });
    for (idx, pattern) in patterns.iter().enumerate() {
        out = if idx == 0 || idx == 1 {
            pattern.replace_all(&out, "${1}[REDACTED]").into_owned()
        } else if idx == 4 {
            pattern.replace_all(&out, "${1}[REDACTED]@").into_owned()
        } else {
            pattern.replace_all(&out, "[REDACTED]").into_owned()
        };
    }
    truncate_chars(&out, 600)
}

fn extract_provider_error(body: &str) -> (Option<String>, String) {
    if let Ok(value) = serde_json::from_str::<Value>(body.trim()) {
        if let Some(err) = value.get("error") {
            let message = err
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| err.as_str().map(str::to_string))
                .unwrap_or_else(|| body.to_string());
            let code = err
                .get("code")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| err.get("type").and_then(Value::as_str).map(str::to_string));
            return (code, message);
        }
        if let Some(message) = value.get("message").and_then(Value::as_str) {
            return (None, message.to_string());
        }
    }
    (None, body.trim().to_string())
}

fn http_provider_error(
    status: reqwest::StatusCode,
    body: &str,
    sensitive: &[String],
) -> anyhow::Error {
    let (code, detail) = extract_provider_error(body);
    let class_text = format!("{} {}", code.as_deref().unwrap_or(""), detail);
    let kind = classify_provider_error(Some(status.as_u16()), code.as_deref(), &class_text);
    let detail = sanitize_provider_text(&detail, sensitive);
    let code_part = code
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(|c| format!(" (provider code {c})"))
        .unwrap_or_default();
    anyhow!(
        "LLM API returned {status} [{}]: {}{}",
        kind.as_str(),
        detail,
        code_part
    )
}

fn transport_provider_error(err: &reqwest::Error, sensitive: &[String]) -> anyhow::Error {
    let raw = format!("{err:#}");
    let kind = if err.is_timeout() {
        ProviderErrorKind::Timeout
    } else if err.is_connect() {
        ProviderErrorKind::Connection
    } else {
        let classified = classify_provider_error(None, None, &raw);
        if classified == ProviderErrorKind::Unknown {
            ProviderErrorKind::Connection
        } else {
            classified
        }
    };
    let detail = sanitize_provider_text(&raw, sensitive);
    anyhow!("LLM request failed [{}]: {}", kind.as_str(), detail)
}

fn redaction_fragments_for(cfg: &HarnessConfig, messages: &[Value]) -> Vec<String> {
    collect_sensitive_fragments(messages, resolve_key(cfg).as_deref())
}

fn url_host(url: &str) -> Option<String> {
    let after = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let authority = after.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority);
    if host_port.is_empty() {
        return None;
    }
    if host_port.starts_with('[') {
        return host_port
            .split_once(']')
            .map(|(h, _)| format!("{h}]").to_ascii_lowercase());
    }
    Some(
        host_port
            .split(':')
            .next()
            .unwrap_or(host_port)
            .to_ascii_lowercase(),
    )
}

/// Provider origin key (scheme://host:port) used to scope credentials.
fn provider_origin(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    let (scheme, rest) = match trimmed.split_once("://") {
        Some((s, r)) => (s.to_ascii_lowercase(), r),
        None => ("https".to_string(), trimmed),
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority);
    format!("{scheme}://{}", host_port.to_ascii_lowercase())
}

fn url_path(url: &str) -> String {
    let after = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    after
        .find('/')
        .map(|i| after[i..].to_ascii_lowercase())
        .unwrap_or_default()
}

fn resolve_key(cfg: &HarnessConfig) -> Option<String> {
    if let Some(key) = cfg
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
    {
        return Some(key.to_string());
    }
    if let Some(key) = cfg
        .provider_keys
        .get(&provider_origin(&cfg.base_url))
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
    {
        return Some(key);
    }
    let host = url_host(&cfg.base_url).unwrap_or_default();
    let provider_env = if host == "opencode.ai" {
        std::env::var("OPENCODE_API_KEY").ok()
    } else if host == "api.sarvam.ai" {
        std::env::var("SARVAM_API_KEY").ok()
    } else if host == "api.deepseek.com" {
        std::env::var("DEEPSEEK_API_KEY").ok()
    } else {
        None
    };
    provider_env
        .or_else(|| std::env::var("HARNESS_API_KEY").ok())
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
}

pub(crate) fn is_deepseek_url(url: &str) -> bool {
    url_host(url).as_deref() == Some("api.deepseek.com")
}

pub(crate) fn is_opencode_go_url(url: &str) -> bool {
    let host = url_host(url).unwrap_or_default();
    host == "opencode.ai" && url_path(url).contains("/inference")
}

/// Stable per-conversation identifier required by OpenCode Go in the
/// `x-opencode-session` header. It hashes the first system and user messages so
/// every turn (including tool-call rounds) of a conversation reuses the same
/// routing/cache key while separate conversations get distinct keys.
fn conversation_session_id(messages: &[Cow<'_, Value>]) -> String {
    use std::fmt::Write as _;
    let mut system = None;
    let mut user = None;
    for message in messages {
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        match role {
            "system" | "developer" if system.is_none() => system = Some(message.as_ref()),
            "user" if user.is_none() => user = Some(message.as_ref()),
            _ => {}
        }
        if system.is_some() && user.is_some() {
            break;
        }
    }
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    for (label, message) in [("system", system), ("user", user)] {
        let Some(message) = message else { continue };
        ctx.update(label.as_bytes());
        ctx.update(b"\n");
        if let Ok(bytes) = serde_json::to_vec(message) {
            ctx.update(&bytes);
        }
        ctx.update(b"\n");
    }
    let digest = ctx.finish();
    let mut id = String::from("harness-");
    for byte in &digest.as_ref()[..16] {
        let _ = write!(&mut id, "{byte:02x}");
    }
    id
}

fn provider_name(base_url: &str, local: bool, ready: bool) -> String {
    if local {
        "OpenAI-compatible (local)".to_string()
    } else if !ready {
        "not connected".to_string()
    } else if is_opencode_go_url(base_url) {
        let host = url_host(base_url).unwrap_or_default();
        if host == "opencode.ai" && url_path(base_url).contains("/inference/go") {
            "OpenCode Go".to_string()
        } else {
            "OpenCode".to_string()
        }
    } else if url_host(base_url).as_deref() == Some("api.deepseek.com") {
        "DeepSeek API".to_string()
    } else if let Some(host) = url_host(base_url) {
        format!("OpenAI-compatible ({host})")
    } else {
        "OpenAI-compatible".to_string()
    }
}

/// Servers known to send token usage with a stream only when asked. Others are
/// not asked, because some reject request fields they do not know.
fn reports_streamed_usage(url: &str) -> bool {
    if is_local_url(url) {
        return true;
    }
    matches!(
        url_host(url).as_deref(),
        Some("api.openai.com") | Some("api.deepseek.com")
    )
}

pub(crate) fn is_local_url(url: &str) -> bool {
    let Some(host) = url_host(url) else {
        return false;
    };
    host == "localhost"
        || host == "[::1]"
        || host == "::1"
        || host
            .parse::<std::net::IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
}

/// Normalize `OLLAMA_HOST` style values ("127.0.0.1:11434") to a base URL.
pub fn normalize_base_url(raw: &str) -> String {
    let mut s = raw.trim().trim_end_matches('/').to_string();
    if s.is_empty() {
        return s;
    }
    if !s.contains("://") {
        s = format!("http://{s}");
    }
    let after_scheme = s
        .split_once("://")
        .map(|(_, rest)| rest.to_string())
        .unwrap_or_default();
    let has_path = after_scheme.contains('/');
    if !has_path {
        s.push_str("/v1");
    }
    s
}

fn parse_model_list(value: &Value) -> Vec<String> {
    let mut models = Vec::new();
    let items = value
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| value.get("models").and_then(Value::as_array))
        .cloned()
        .unwrap_or_default();
    for item in items {
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .or_else(|| item.get("name").and_then(Value::as_str))
            .or_else(|| item.get("model").and_then(Value::as_str));
        if let Some(id) = id {
            let id = id.trim().to_string();
            if !id.is_empty() && !models.contains(&id) {
                models.push(id);
            }
        }
    }
    models
}

async fn probe_models(client: &reqwest::Client, base_url: &str) -> Result<Vec<String>> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let resp = client
        .get(&url)
        .timeout(Duration::from_millis(900))
        .send()
        .await
        .with_context(|| format!("GET {url}"))?;
    let status = resp.status();
    if !status.is_success() {
        bail!("GET {url} returned {status}");
    }
    let value: Value = resp.json().await.context("parsing /models response")?;
    Ok(parse_model_list(&value))
}

/// Validate a non-streaming single-completion response for callers that expect
/// a completed result (side questions, compaction, `gateway_chat`).
fn validate_single_completion(resp: &ChatResponse) -> Result<()> {
    let has_text = resp
        .content
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let has_calls = !resp.tool_calls.is_empty();
    if !has_text && !has_calls {
        bail!(
            "provider returned an empty assistant response (content null/blank and no tool calls; finish_reason={:?})",
            resp.finish_reason
        );
    }
    match resp.termination {
        ProviderTermination::Completed => Ok(()),
        ProviderTermination::ToolCalls if has_calls => Ok(()),
        ProviderTermination::LengthExceeded => bail!(
            "model response was truncated because the output or context length limit was reached (finish_reason={:?})",
            resp.finish_reason
        ),
        ProviderTermination::ContentFiltered => bail!(
            "model response was stopped by content filtering (finish_reason={:?})",
            resp.finish_reason
        ),
        ProviderTermination::Cancelled => bail!("model response was cancelled by the provider"),
        ProviderTermination::Timeout => bail!("model provider timed out"),
        ProviderTermination::ProviderError => bail!(
            "model provider reported an error{}",
            resp.termination_detail
                .as_deref()
                .map(|d| format!(": {d}"))
                .unwrap_or_default()
        ),
        ProviderTermination::InterruptedStream => {
            bail!("model response stream was interrupted before completion")
        }
        ProviderTermination::ToolCalls => {
            bail!("provider reported finish_reason=tool_calls without any tool calls")
        }
        ProviderTermination::Unknown => bail!(
            "model response ended with unknown or missing finish_reason {:?}",
            resp.finish_reason
        ),
    }
}

/// Parse an OpenAI-compatible chat completion response into our flat shape.
/// Structural validation rejects empty/missing choices, missing assistant
/// messages, unsupported content types and malformed tool call entries.
pub fn parse_chat_response(value: &Value) -> Result<ChatResponse> {
    let choices = value
        .get("choices")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            anyhow!(
                "provider response has no choices array: {}",
                truncate_chars(&value.to_string(), 300)
            )
        })?;
    if choices.is_empty() {
        bail!("provider returned an empty choices array");
    }
    let choice = choices[0]
        .as_object()
        .ok_or_else(|| anyhow!("provider response choice is not an object"))?;
    let message_value = choice
        .get("message")
        .and_then(Value::as_object)
        .ok_or_else(|| anyhow!("provider response is missing the assistant message object"))?;
    let mut message_obj = message_value.clone();
    let reasoning_content = message_value
        .get("reasoning_content")
        .filter(|v| !v.is_null())
        .or_else(|| message_value.get("reasoning"))
        .and_then(|v| delta_content(Some(v)))
        .filter(|s| !s.is_empty());
    if let Some(reasoning) = &reasoning_content {
        message_obj
            .entry("reasoning_content".to_string())
            .or_insert_with(|| json!(reasoning));
    }
    let message = Value::Object(message_obj);
    let content = match message_value.get("content") {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Array(parts)) => delta_content(Some(&Value::Array(parts.clone()))),
        Some(Value::Null) | None => None,
        Some(other) => bail!(
            "provider response assistant content has unsupported type: {}",
            truncate_chars(&other.to_string(), 120)
        ),
    };
    let mut tool_calls = Vec::new();
    if let Some(calls_value) = message_value.get("tool_calls") {
        if !calls_value.is_null() {
            let calls = calls_value
                .as_array()
                .ok_or_else(|| anyhow!("provider response tool_calls must be an array"))?;
            for (i, c) in calls.iter().enumerate() {
                let c_obj = c
                    .as_object()
                    .ok_or_else(|| anyhow!("provider tool call #{i} is not an object"))?;
                let function = c_obj
                    .get("function")
                    .and_then(Value::as_object)
                    .ok_or_else(|| anyhow!("provider tool call #{i} is missing function object"))?;
                let name = function
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .ok_or_else(|| anyhow!("provider tool call #{i} is missing function name"))?;
                let arguments = match function.get("arguments") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Null) | None => String::new(),
                    Some(other) => other.to_string(),
                };
                tool_calls.push(ToolCall {
                    id: c_obj
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("call_{i}")),
                    name: name.to_string(),
                    arguments,
                });
            }
        }
    }
    let raw_finish = choice
        .get("finish_reason")
        .and_then(Value::as_str)
        .map(str::to_string);
    let termination = ProviderTermination::from_raw(raw_finish.as_deref());
    let termination_detail = if raw_finish.is_none() {
        Some("provider response omitted finish_reason".to_string())
    } else {
        None
    };
    let parsed = ChatResponse {
        content,
        reasoning_content,
        tool_calls,
        finish_reason: raw_finish,
        termination,
        termination_detail,
        usage: value.get("usage").cloned().unwrap_or_else(|| json!({})),
        raw_message: message,
    };
    Ok(parsed)
}

/// Register the vendor-neutral `gateway_chat` and `gateway_agent` tools, with
/// `deepseek_chat` / `deepseek_agent` kept as compatibility aliases.
pub fn register(registry: &Arc<ToolRegistry>, cfg: HarnessConfig) -> Result<Arc<ModelGateway>> {
    let harness = Arc::new(ModelGateway::new(cfg)?);

    {
        let harness = harness.clone();
        registry.register_fn(
            "gateway_chat",
            "Send a single prompt to the active chat model through the universal gateway (any OpenAI-compatible provider or local Ollama/llama.cpp) with no tools and return its reply.",
            object_schema(
                json!({
                    "prompt": {"type": "string"},
                    "system": {"type": "string", "description": "Optional system prompt"},
                    "model": {"type": "string", "description": "Model override (defaults to the active model)"},
                    "temperature": {"type": "number", "minimum": 0, "maximum": 2},
                    "max_tokens": {"type": "integer", "minimum": 1}
                }),
                &["prompt"],
            ),
            move |args| {
                let harness = harness.clone();
                async move {
                    let prompt = req_str(&args, "prompt")?;
                    let mut messages = Vec::new();
                    if let Some(system) = opt_str(&args, "system") {
                        messages.push(json!({"role": "system", "content": system}));
                    }
                    messages.push(json!({"role": "user", "content": prompt}));
                    let temperature = args.get("temperature").and_then(Value::as_f64);
                    let max_tokens = opt_u64(&args, "max_tokens")?.map(|v| v as u32);
                    let resp = harness
                        .chat(messages, None, opt_str(&args, "model"), temperature, max_tokens)
                        .await?;
                    Ok(CallToolResult::text(resp.content.unwrap_or_default()))
                }
            },
        );
    }

    let weak: Weak<ToolRegistry> = Arc::downgrade(registry);
    let harness_for_tool = harness.clone();
    registry.register_fn(
        "gateway_agent",
        "Run the tool-calling coding agent on `task` using the active gateway provider. The model can call any registered MCP tool (filesystem, web, shell, freefall_*, agent_*, schedule_*) and returns the final answer plus the tool steps it took. Works with any configured OpenAI-compatible provider or local model.",
        object_schema(
            json!({
                "task": {"type": "string", "description": "The task for the agent"},
                "system": {"type": "string", "description": "Optional system prompt"},
                "model": {"type": "string", "description": "Model override"},
                "tools": {"type": "array", "items": {"type": "string"}, "description": "Optional allowlist of tool names"},
                "max_steps": {"type": "integer", "minimum": 1, "maximum": 64},
                "wait": {"type": "boolean", "description": "Kept for symmetry; the call always waits and returns the result"}
            }),
            &["task"],
        ),
        move |args| {
            let harness = harness_for_tool.clone();
            let weak = weak.clone();
            async move {
                let _ = opt_bool(&args, "wait")?;
                let registry = weak.upgrade().ok_or_else(|| anyhow!("tool registry no longer available"))?;
                let task = req_str(&args, "task")?;
                let allowed: Option<Vec<String>> = args
                    .get("tools")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect());
                let max_steps = opt_u64(&args, "max_steps")?.map(|v| v as usize);
                let base = match opt_str(&args, "system") {
                    Some(system) => crate::chat::ChatSession::with_system(system, max_steps),
                    None => {
                        let mut s = crate::chat::ChatSession::default();
                        if let Some(steps) = max_steps {
                            s.max_steps = Some(steps);
                        }
                        s
                    }
                };
                let mut session = harness.attach_integrations(base);
                let mut sink = |_ev: crate::chat::AgentEvent| {};
                let result = session
                    .send(&harness, &registry, task, opt_str(&args, "model"), allowed.as_deref(), &mut sink)
                    .await?;
                let summary = format!(
                    "{}\n\n---\noutcome: {} | stop_reason: {} | provider_termination: {} | finish_reason: {:?} | tool calls: {}",
                    result.answer,
                    result.outcome.as_str(),
                    result.stop_reason,
                    result.provider_termination.as_str(),
                    result.provider_finish_reason,
                    result.steps.len()
                );
                if result.outcome.is_completed() {
                    Ok(CallToolResult::text(summary))
                } else {
                    Ok(CallToolResult::error(summary))
                }
            }
        },
    );
    registry
        .register_alias("deepseek_chat", "gateway_chat")
        .register_alias("deepseek_agent", "gateway_agent");

    Ok(harness)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tool_call_responses() {
        let v = json!({
            "choices": [{
                "finish_reason": "tool_calls",
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {"name": "read_file", "arguments": "{\"path\":\"a.txt\"}"}
                    }]
                }
            }],
            "usage": {"total_tokens": 42}
        });
        let parsed = parse_chat_response(&v).unwrap();
        assert_eq!(parsed.tool_calls.len(), 1);
        assert_eq!(parsed.tool_calls[0].name, "read_file");
        assert_eq!(parsed.tool_calls[0].arguments, "{\"path\":\"a.txt\"}");
        assert!(parsed.content.is_none());
        assert_eq!(parsed.usage["total_tokens"], 42);
    }

    #[test]
    fn parses_plain_text_responses() {
        let v = json!({"choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": "hi"}}]});
        let parsed = parse_chat_response(&v).unwrap();
        assert_eq!(parsed.content.as_deref(), Some("hi"));
        assert!(parsed.tool_calls.is_empty());
    }

    #[test]
    fn normalizes_provider_termination_aliases() {
        for (raw, expected) in [
            (Some("stop"), ProviderTermination::Completed),
            (Some("end_turn"), ProviderTermination::Completed),
            (Some("length"), ProviderTermination::LengthExceeded),
            (Some("max_tokens"), ProviderTermination::LengthExceeded),
            (Some("tool_calls"), ProviderTermination::ToolCalls),
            (Some("function_call"), ProviderTermination::ToolCalls),
            (Some("content_filter"), ProviderTermination::ContentFiltered),
            (Some("cancelled"), ProviderTermination::Cancelled),
            (Some("timeout"), ProviderTermination::Timeout),
            (Some("provider_error"), ProviderTermination::ProviderError),
            (Some("interrupted"), ProviderTermination::InterruptedStream),
            (Some("weird_new_reason"), ProviderTermination::Unknown),
            (None, ProviderTermination::Unknown),
            (Some(""), ProviderTermination::Unknown),
        ] {
            assert_eq!(ProviderTermination::from_raw(raw), expected, "raw={raw:?}");
        }
    }

    #[test]
    fn response_structure_validation_rejects_bad_shapes_and_preserves_multimodal() {
        assert!(parse_chat_response(&json!({"choices": []})).is_err());
        assert!(parse_chat_response(&json!({"choices": [{"finish_reason": "stop"}]})).is_err());
        assert!(parse_chat_response(&json!({"choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": 42}}]})).is_err());
        assert!(parse_chat_response(&json!({"choices": [{"finish_reason": "tool_calls", "message": {"role": "assistant", "content": null, "tool_calls": [{"id": "c", "function": {}}]}}]})).is_err());
        let multimodal = parse_chat_response(&json!({
            "choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": [
                {"type": "text", "text": "caption "},
                {"type": "text", "text": "text"}
            ]}}]
        }))
        .unwrap();
        assert_eq!(multimodal.content.as_deref(), Some("caption text"));
        assert_eq!(multimodal.termination, ProviderTermination::Completed);

        let empty = parse_chat_response(&json!({
            "choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": "  "}}]
        }))
        .unwrap();
        assert!(validate_single_completion(&empty).is_err());
        let truncated = parse_chat_response(&json!({
            "choices": [{"finish_reason": "length", "message": {"role": "assistant", "content": "partial"}}]
        }))
        .unwrap();
        let err = validate_single_completion(&truncated)
            .unwrap_err()
            .to_string();
        assert!(err.contains("truncated"), "{err}");
        let tool_only = parse_chat_response(&json!({
            "choices": [{"finish_reason": "tool_calls", "message": {"role": "assistant", "content": null, "tool_calls": [{
                "id": "c1", "type": "function", "function": {"name": "read_file", "arguments": "{}"}
            }]}}]
        }))
        .unwrap();
        assert!(validate_single_completion(&tool_only).is_ok());
        assert_eq!(tool_only.tool_calls.len(), 1);
    }

    #[test]
    fn opencode_session_header_is_stable_per_conversation() {
        let first = json!({"role": "system", "content": "system A"});
        let user = json!({"role": "user", "content": "hello"});
        let assistant = json!({"role": "assistant", "content": "hi"});
        let tool = json!({"role": "tool", "content": "result"});
        let one = conversation_session_id(&[Cow::Borrowed(&first), Cow::Borrowed(&user)]);
        let two = conversation_session_id(&[
            Cow::Borrowed(&first),
            Cow::Borrowed(&user),
            Cow::Borrowed(&assistant),
            Cow::Borrowed(&tool),
        ]);
        // Fallback hash remains stable for tool-call rounds and distinct chats.
        assert_eq!(one, two);
        assert!(one.starts_with("harness-"));
        assert_eq!(one.len(), "harness-".len() + 32);

        let other_user = json!({"role": "user", "content": "different"});
        let other = conversation_session_id(&[Cow::Borrowed(&first), Cow::Borrowed(&other_user)]);
        assert_ne!(one, other);
        let other_system = json!({"role": "system", "content": "system B"});
        let other = conversation_session_id(&[Cow::Borrowed(&other_system), Cow::Borrowed(&user)]);
        assert_ne!(one, other);
    }

    #[test]
    fn normalizes_ollama_base_urls() {
        assert_eq!(
            normalize_base_url("127.0.0.1:11435"),
            "http://127.0.0.1:11435/v1"
        );
        assert_eq!(
            normalize_base_url("http://127.0.0.1:11435/v1/"),
            "http://127.0.0.1:11435/v1"
        );
        assert_eq!(
            normalize_base_url("https://api.deepseek.com"),
            "https://api.deepseek.com/v1"
        );
        assert_eq!(
            normalize_base_url("http://localhost:1234/v1"),
            "http://localhost:1234/v1"
        );
    }

    #[test]
    fn sse_line_assembles_streamed_tool_calls() {
        let mut content = String::new();
        let mut reasoning_content = String::new();
        let mut calls = BTreeMap::new();
        let mut finish = None;
        let mut usage = json!({});
        let mut deltas = Vec::new();
        let mut sink = |d: StreamDelta| deltas.push(d);
        let lines = [
            r#"data: {"choices":[{"delta":{"content":"Hel"}}]}"#,
            r#"data: {"choices":[{"delta":{"content":"lo"}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_9","function":{"name":"read_file","arguments":"{\"path\":"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a.txt\"}"}}]},"finish_reason":"tool_calls"}],"usage":{"total_tokens":7}}"#,
            "data: [DONE]",
        ];
        for line in lines {
            process_sse_line(
                line,
                &mut content,
                &mut reasoning_content,
                &mut calls,
                &mut finish,
                &mut usage,
                Vec::new,
                &mut sink,
            )
            .unwrap();
        }
        assert_eq!(content, "Hello");
        assert_eq!(finish.as_deref(), Some("tool_calls"));
        assert_eq!(usage["total_tokens"], 7);
        let call = calls.get(&0).unwrap();
        assert_eq!(call.id.as_deref(), Some("call_9"));
        assert_eq!(call.name, "read_file");
        assert_eq!(call.arguments, r#"{"path":"a.txt"}"#);
        assert_eq!(
            deltas,
            vec![
                StreamDelta::Content("Hel".into()),
                StreamDelta::Content("lo".into())
            ]
        );
    }
}
