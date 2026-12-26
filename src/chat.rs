//! Stateful, streaming agent chat used by the `harness` CLI and desktop UI.
//!
//! Unlike the one-shot `deepseek_agent` MCP tool, a [`ChatSession`] keeps the
//! conversation history (including tool calls and tool results) so the model
//! behaves like an interactive coding agent such as Claude Code or OpenCode.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::Result;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::context::{self, CompactionFailure, CompactionOptions, ContextManager, ContextStatus};
use crate::mcp::protocol::ToolDescriptor;
use crate::plugins::PluginManager;
use crate::skills::SkillRegistry;
use crate::tools::harness::{
    AgentLoopResult, AgentStep, DeepSeekHarness, ProviderTermination, StreamDelta, TerminalOutcome,
};
use crate::tools::{truncate_chars, ToolRegistry};

/// No message-count cap by default: the token budget and its traceable
/// compaction bound the projection. A count cap would drop turns silently.
const DEFAULT_MAX_HISTORY_MESSAGES: usize = usize::MAX;
const TOOL_OUTPUT_TO_MODEL_CHARS: usize = 30_000;
const TOOL_OUTPUT_EVENT_CHARS: usize = 2_000;
/// Total extra attempts allowed for a structurally valid but empty assistant
/// response before returning a structured invalid-response failure.
const MAX_EMPTY_RESPONSE_RETRIES: u8 = 1;

/// Maximum serialized size of the tool definitions sent to a local model.
/// Local Ollama/llama.cpp servers usually run with modest context windows
/// (4k-16k tokens), while the full Harness catalog of ~95 tools is ~15k tokens.
const LOCAL_TOOL_BUDGET_BYTES: usize = 26_000;
const LOCAL_MAX_EXTRA_TOOLS: usize = 14;

/// Core tools always exposed to local models: coding loop, web, planning,
/// skills and Freefall desktop control. Every other registered tool remains
/// reachable through `run_code` (`await tools.call(name, args)`).
const LOCAL_CORE_TOOLS: &[&str] = &[
    "read",
    "read_file",
    "write",
    "write_file",
    "edit",
    "edit_file",
    "apply_patch",
    "list_dir",
    "glob",
    "grep",
    "bash",
    "run_command",
    "run_code",
    "read_image",
    "web_search",
    "web_fetch",
    "todo_write",
    "ask_user_question",
    "skill",
    "skills_list",
    "present",
    "open_code_plan",
    "freefall_act",
    "freefall_decide",
    "freefall_observe",
    "freefall_point",
    "freefall_run_task",
    "freefall_set_mode",
    "freefall_status",
    "freefall_stop",
    "freefall_task_status",
    "freefall_tasks",
];

pub(crate) struct ModelTool {
    name: String,
    definition: Value,
    search_name: String,
    name_terms: HashSet<String>,
    description_terms: HashSet<String>,
    bytes: usize,
    tokens: usize,
}

impl ModelTool {
    pub(crate) fn new(d: ToolDescriptor) -> Self {
        let mut definition = json!({"type":"function","function":{
            "name": d.name, "description": d.description,
        }});
        definition["function"]["parameters"] = d.input_schema;
        Self {
            search_name: d.name.to_ascii_lowercase(),
            name_terms: query_terms(&d.name),
            description_terms: query_terms(&d.description),
            bytes: definition.to_string().len() + 2,
            tokens: context::estimate_value_tokens(&definition).saturating_add(2),
            name: d.name,
            definition,
        }
    }
}

/// Replace only exact repetitions of long read results still present in this
/// request. Keep every call/result ID, the first copy and all changed versions.
/// A compaction removing the original automatically makes the next copy full.
fn wire_messages<'a>(system: &'a Value, messages: &'a [Value]) -> Vec<Cow<'a, Value>> {
    let mut wire = Vec::with_capacity(messages.len() + 1);
    wire.push(Cow::Borrowed(system));
    let mut calls = HashMap::new();
    let mut reads = HashMap::new();
    for msg in messages {
        match msg["role"].as_str() {
            Some("assistant") => {
                calls.clear();
                for c in msg["tool_calls"].as_array().into_iter().flatten() {
                    let f = &c["function"];
                    if let (Some(id), Some(name @ ("read" | "read_file")), Some(args)) = (
                        c["id"].as_str(),
                        f["name"].as_str(),
                        f["arguments"].as_str(),
                    ) {
                        calls.insert(id, (name, args));
                    }
                }
            }
            Some("tool") => {
                if let (Some(id), Some(text)) =
                    (msg["tool_call_id"].as_str(), msg["content"].as_str())
                {
                    if let Some(key) = calls.remove(id) {
                        if text.len() >= 1024
                            && !text.contains("[truncated")
                            && !text.contains("omitted from projection")
                            && msg.as_object().is_some_and(|o| o.len() == 3)
                        {
                            let previous = reads.entry(key).or_insert((text, id));
                            if previous.0 == text && previous.1 != id {
                                let mut reference = json!({"role":"tool","tool_call_id":id});
                                reference["content"] = Value::String(format!(
                                    "[Repeated read: identical output to tool call {} above.]",
                                    previous.1
                                ));
                                wire.push(Cow::Owned(reference));
                                continue;
                            }
                            *previous = (text, id);
                        } else {
                            reads.remove(&key);
                        }
                    }
                }
            }
            _ => calls.clear(),
        }
        wire.push(Cow::Borrowed(msg));
    }
    wire
}

fn query_terms(text: &str) -> HashSet<String> {
    const STOP: &[&str] = &[
        "the", "and", "for", "with", "use", "this", "that", "from", "into", "then", "than", "you",
        "your", "are", "can", "will", "please", "one", "short", "about", "current", "reply",
        "what", "how", "when", "where", "which", "have", "has", "was", "were", "its", "our", "all",
        "any", "not", "but", "try", "let", "just", "want", "need", "make", "get", "set", "first",
        "second", "next", "last", "previous", "again", "another", "same", "now", "only", "each",
        "exactly", "say", "answer",
    ];
    text.split(|c: char| !c.is_alphanumeric())
        .filter_map(|w| {
            let w = w.to_ascii_lowercase();
            if w.len() < 3 || STOP.contains(&w.as_str()) {
                return None;
            }
            let stem = w.strip_suffix('s').filter(|s| s.len() >= 3).unwrap_or(&w);
            Some(stem.to_string())
        })
        .collect()
}

/// Text used to match tools: the start of a message is the request itself,
/// anything far behind it is usually an attached file.
fn tool_query(message: &Value) -> &str {
    const MAX_QUERY_BYTES: usize = 4_000;
    let content = &message["content"];
    let text = content
        .as_str()
        .or_else(|| content.as_array()?.iter().find_map(|p| p["text"].as_str()))
        .unwrap_or("");
    let mut end = text.len().min(MAX_QUERY_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Tools for a local model: the stable core, then the extras matched by any
/// request of this conversation in order of first appearance. Schemas precede
/// the conversation in the prompt, so dropping or moving one would make the
/// server process the whole conversation again. If the budget is exceeded, the
/// most recent requests win. Depends only on the conversation, so a restarted
/// process sends the same prefix.
fn conversation_tools<'a>(
    descriptors: Vec<&'a ModelTool>,
    messages: &[Value],
) -> (Vec<&'a ModelTool>, usize) {
    let total = descriptors.len();
    let is_core = |d: &ModelTool| LOCAL_CORE_TOOLS.contains(&d.name.as_str());
    let mut queries = messages
        .iter()
        .rev()
        .filter(|m| m["role"] == "user")
        .map(tool_query);
    let (mut selected, omitted) =
        select_local_descriptors(descriptors.clone(), queries.next().unwrap_or(""));
    if omitted == 0 {
        return (selected, 0);
    }
    let core = selected.iter().filter(|d| is_core(d)).count();
    let mut used: usize = selected.iter().map(|d| d.bytes).sum();
    let mut groups = vec![selected.split_off(core)];
    let mut extras = groups[0].len();
    let mut seen: HashSet<&str> = groups[0].iter().map(|d| d.name.as_str()).collect();
    for query in queries {
        if extras >= LOCAL_MAX_EXTRA_TOOLS {
            break;
        }
        let mut group = Vec::new();
        for tool in select_local_descriptors(descriptors.clone(), query).0 {
            if is_core(tool) {
                continue;
            }
            if seen.contains(tool.name.as_str()) {
                // Requested earlier than assumed: move it to its first use.
                for later in &mut groups {
                    later.retain(|d| d.name != tool.name);
                }
                group.push(tool);
            } else if extras < LOCAL_MAX_EXTRA_TOOLS && used + tool.bytes <= LOCAL_TOOL_BUDGET_BYTES
            {
                seen.insert(&tool.name);
                used += tool.bytes;
                extras += 1;
                group.push(tool);
            }
        }
        groups.push(group);
    }
    selected.extend(groups.into_iter().rev().flatten());
    let omitted = total - selected.len();
    (selected, omitted)
}

/// Fit tool definitions into a local model's context window: keep the core
/// tools, then add tools whose name/description matches the user's request
/// until the serialized budget is reached. Returns `(selected, omitted)`.
fn select_local_descriptors<'a>(
    descriptors: Vec<&'a ModelTool>,
    user_text: &str,
) -> (Vec<&'a ModelTool>, usize) {
    if descriptors.iter().map(|d| d.bytes).sum::<usize>() <= LOCAL_TOOL_BUDGET_BYTES {
        return (descriptors, 0);
    }
    let total_count = descriptors.len();
    let terms = query_terms(user_text);
    let explicit: HashSet<_> = user_text
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let mut used = 0usize;
    let mut chosen: Vec<usize> = Vec::new();
    let mut candidates: Vec<(usize, usize)> = Vec::new();
    for (i, d) in descriptors.iter().enumerate() {
        if LOCAL_CORE_TOOLS.contains(&d.name.as_str()) {
            used += d.bytes;
            chosen.push(i);
            continue;
        }
        let name_l = &d.search_name;
        let mut score = if explicit.contains(name_l) { 1000 } else { 0 };
        for term in &terms {
            // A file verb alone does not request every connector that can read
            // a file. Explicit names and domain terms still select those tools.
            if matches!(
                term.as_str(),
                "read" | "file" | "write" | "text" | "change" | "txt" | "test"
            ) {
                continue;
            }
            if d.name_terms.contains(term) {
                score += 4;
            } else if d.description_terms.contains(term) {
                score += 1;
            }
        }
        if score > 0 {
            candidates.push((score, i));
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut extras = 0usize;
    for (_, i) in candidates {
        if extras >= LOCAL_MAX_EXTRA_TOOLS {
            break;
        }
        if used + descriptors[i].bytes > LOCAL_TOOL_BUDGET_BYTES {
            continue;
        }
        used += descriptors[i].bytes;
        chosen.push(i);
        extras += 1;
    }
    // Stable core first and selected extras last. Never let ranking jitter
    // permute an identical set of schemas between consecutive turns.
    let core_len = chosen.len() - extras;
    chosen[core_len..].sort_unstable();
    let selected: Vec<_> = chosen.into_iter().map(|i| descriptors[i]).collect();
    let omitted = total_count - selected.len();
    (selected, omitted)
}

/// Accumulated token usage and activity counters for a [`ChatSession`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub requests: u64,
    pub turns: u64,
    pub tool_calls: u64,
    /// Completion tokens of the most recent model response alone, unlike
    /// `completion_tokens` which adds up every request. `None` when the
    /// provider did not report usage for that response.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub final_completion_tokens: Option<u64>,
}

impl SessionUsage {
    pub fn accumulate(&mut self, delta: &Self) {
        self.prompt_tokens = self.prompt_tokens.saturating_add(delta.prompt_tokens);
        self.completion_tokens = self
            .completion_tokens
            .saturating_add(delta.completion_tokens);
        self.total_tokens = self.total_tokens.saturating_add(delta.total_tokens);
        self.requests = self.requests.saturating_add(delta.requests);
        self.turns = self.turns.saturating_add(delta.turns);
        self.tool_calls = self.tool_calls.saturating_add(delta.tool_calls);
        if delta.requests > 0 {
            self.final_completion_tokens = delta.final_completion_tokens;
        }
    }

    /// Difference between two cumulative snapshots, saturating at zero. Used to
    /// merge per-turn usage deltas across concurrent session writers.
    pub fn delta_since(&self, before: &Self) -> Self {
        Self {
            prompt_tokens: self.prompt_tokens.saturating_sub(before.prompt_tokens),
            completion_tokens: self
                .completion_tokens
                .saturating_sub(before.completion_tokens),
            total_tokens: self.total_tokens.saturating_sub(before.total_tokens),
            requests: self.requests.saturating_sub(before.requests),
            turns: self.turns.saturating_sub(before.turns),
            tool_calls: self.tool_calls.saturating_sub(before.tool_calls),
            final_completion_tokens: self
                .final_completion_tokens
                .filter(|_| self.requests > before.requests),
        }
    }
}

/// Outcome of compacting a conversation into a short summary.
#[derive(Debug, Clone)]
pub struct CompactionResult {
    pub before_messages: usize,
    pub after_messages: usize,
    pub used_model: bool,
    pub summary: String,
    pub backend: String,
    pub requested_backend: String,
    pub fallback_reason: Option<String>,
    pub degraded: bool,
    pub projection_version: u64,
    pub source_range: Option<String>,
    pub retained_range: Option<String>,
    pub usage: SessionUsage,
    pub error: Option<String>,
    pub cancelled: bool,
}

/// Live progress events emitted while the agent works.
#[derive(Debug, Clone)]
pub enum AgentEvent {
    TextDelta(String),
    ThinkingDelta(String),
    StepStart(usize),
    ToolStart {
        step: usize,
        tool: String,
        arguments: Value,
    },
    ToolEnd {
        step: usize,
        tool: String,
        is_error: bool,
        output: String,
    },
}

/// Multi-turn conversation with the tool-calling coding agent.
#[derive(Clone)]
pub struct ChatSession {
    pub system_prompt: String,
    /// Conversation messages (without the system prompt), OpenAI chat format.
    pub messages: Vec<Value>,
    pub max_steps: Option<usize>,
    pub max_history_messages: usize,
    /// Skill registry whose catalog and explicit `/name` invocations are
    /// injected into the conversation (DeepSeek Harness parity).
    pub skills: Option<Arc<SkillRegistry>>,
    /// Plugin manager whose enabled system prompts and slash commands are
    /// applied to the conversation.
    pub plugins: Option<Arc<PluginManager>>,
    /// Token usage and activity totals for this session.
    pub usage: SessionUsage,
    /// Shared context manager: recoverable committed history separate from the
    /// bounded model projection, compaction metadata and backend selection.
    pub context: ContextManager,
    /// Shared cancellation flag set by the UI/CLI to stop a running turn
    /// between model/tool steps.
    pub cancel_flag: Arc<AtomicBool>,
    /// Tool names hidden from the model for this session (e.g. interactive
    /// question tools during autonomous co-work runs).
    pub excluded_tools: HashSet<String>,
    /// Durable operation id of the next turn; links its context entries to the
    /// committed session history.
    pub operation_id: Option<String>,
    /// Results of finished background subagents, attached to the next message.
    pub background_reports: Option<String>,
    /// Optional durable session binding used to claim pending cross-session
    /// inbox messages while constructing the next model request and to release
    /// claims when a turn is cancelled or rolled back.
    pub session_store: Option<Arc<crate::sessions::SessionStore>>,
    pub session_id: Option<String>,
    /// Fingerprints of multimodal data URLs already validated in this live
    /// session so repeated requests do not re-decode the same image bytes.
    pub validated_image_fingerprints: HashSet<u64>,
    /// Validated image attachments for the next user turn, as
    /// `(mime_type, canonical_base64)`; consumed when `send` builds the user
    /// message and validated again by request sanitization.
    pub pending_user_images: Vec<(String, String)>,
    /// Last computed fixed request overhead (system prompt + active tool
    /// definitions) used by context status meters.
    pub last_overhead_tokens: usize,
}

impl Default for ChatSession {
    fn default() -> Self {
        Self {
            system_prompt: default_system_prompt(None, &[]),
            messages: Vec::new(),
            max_steps: None,
            max_history_messages: DEFAULT_MAX_HISTORY_MESSAGES,
            skills: None,
            plugins: None,
            usage: SessionUsage::default(),
            context: ContextManager::default(),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            excluded_tools: HashSet::new(),
            operation_id: None,
            background_reports: None,
            session_store: None,
            session_id: None,
            validated_image_fingerprints: HashSet::new(),
            pending_user_images: Vec::new(),
            last_overhead_tokens: 0,
        }
    }
}

impl ChatSession {
    pub fn new(workspace_root: &Path, tool_names: &[String]) -> Self {
        Self {
            system_prompt: default_system_prompt(Some(workspace_root), tool_names),
            ..Self::default()
        }
    }

    pub fn with_system(system: &str, max_steps: Option<usize>) -> Self {
        Self {
            system_prompt: system.to_string(),
            max_steps,
            ..Self::default()
        }
    }

    /// Attach the skill catalog and plugin instructions/commands to this
    /// session. The catalog and enabled plugin system prompts are refreshed
    /// from the registries on every model request.
    pub fn with_integrations(
        mut self,
        skills: Arc<SkillRegistry>,
        plugins: Arc<PluginManager>,
    ) -> Self {
        self.skills = Some(skills);
        self.plugins = Some(plugins);
        self
    }

    /// Bind this live conversation to its durable session so pending inbox
    /// messages are claimed as part of shared context construction.
    pub fn bind_session_store(
        &mut self,
        store: Arc<crate::sessions::SessionStore>,
        session_id: impl Into<String>,
    ) {
        let id = session_id.into();
        self.session_store = Some(store);
        self.session_id = if id.trim().is_empty() { None } else { Some(id) };
    }

    fn claim_pending_inbox(&self, operation_id: Option<&str>) -> Result<Vec<Value>> {
        match (&self.session_store, &self.session_id, operation_id) {
            (Some(store), Some(session_id), Some(operation_id))
                if !operation_id.trim().is_empty() =>
            {
                store.claim_inbox(session_id, operation_id).map_err(|e| {
                    anyhow::anyhow!(
                        "could not claim queued session messages for `{session_id}`: {e:#}"
                    )
                })
            }
            _ => Ok(Vec::new()),
        }
    }

    fn release_pending_inbox(&self, operation_id: Option<&str>) {
        if let (Some(store), Some(session_id), Some(operation_id)) =
            (&self.session_store, &self.session_id, operation_id)
        {
            if let Err(err) = store.release_inbox_claims(session_id, operation_id) {
                tracing::warn!(
                    session = %session_id,
                    operation = %operation_id,
                    error = %err,
                    "could not release queued session message claims after turn rollback"
                );
            }
        }
    }

    /// Validate or remove every image part in the model projection before a
    /// provider request. Valid images are canonicalized from the exact bytes
    /// that decoded successfully; invalid/unsupported/remote-URL images are
    /// replaced with a text marker so their bytes can never reach a provider.
    /// Recoverable history is not destroyed: projection messages are updated in
    /// place while preserving spans when the projection length matches.
    async fn sanitize_model_images(
        &mut self,
        cancel: Arc<AtomicBool>,
        vision_supported: bool,
        active_model: &str,
    ) -> std::result::Result<(), crate::image_validation::ImageValidationError> {
        let limits = crate::image_validation::ImageLimits::default();
        let mut changed = false;
        for message in &mut self.messages {
            let Some(parts) = message.get_mut("content").and_then(Value::as_array_mut) else {
                continue;
            };
            for part in parts.iter_mut() {
                let is_image = part
                    .get("type")
                    .and_then(Value::as_str)
                    .map(|t| t == "image_url" || t == "image")
                    .unwrap_or(false)
                    || part.get("image_url").is_some();
                if !is_image {
                    continue;
                }
                let url = part
                    .pointer("/image_url/url")
                    .and_then(Value::as_str)
                    .map(Cow::Borrowed)
                    .or_else(|| {
                        let data = part.pointer("/source/data").and_then(Value::as_str)?;
                        let media = part
                            .pointer("/source/media_type")
                            .and_then(Value::as_str)
                            .unwrap_or("image/png");
                        Some(Cow::Owned(format!("data:{media};base64,{data}")))
                    });
                let Some(url) = url else {
                    *part = json!({
                        "type": "text",
                        "text": format!(
                            "{}: invalid image part was omitted from the model request.",
                            crate::image_validation::ImageErrorCode::Corrupted.as_str()
                        )
                    });
                    changed = true;
                    continue;
                };
                let fingerprint = image_url_fingerprint(&url);
                if vision_supported && self.validated_image_fingerprints.contains(&fingerprint) {
                    continue;
                }
                match crate::image_validation::validate_image_data_url_async(
                    &url,
                    limits,
                    Some(cancel.clone()),
                )
                .await
                {
                    Ok(validated) => {
                        if !vision_supported {
                            *part = json!({
                                "type": "text",
                                "text": format!(
                                    "[image omitted from model request: {}]",
                                    crate::image_validation::model_vision_unsupported(
                                        active_model,
                                        true
                                    )
                                )
                            });
                            changed = true;
                            continue;
                        }
                        let canonical = format!(
                            "data:{};base64,{}",
                            validated.info.mime_type,
                            base64::engine::general_purpose::STANDARD.encode(&validated.bytes)
                        );
                        let replacement = json!({
                            "type": "image_url",
                            "image_url": {"url": canonical}
                        });
                        if *part != replacement {
                            *part = replacement;
                            changed = true;
                        }
                        if self.validated_image_fingerprints.len() > 256 {
                            self.validated_image_fingerprints.clear();
                        }
                        self.validated_image_fingerprints.insert(fingerprint);
                        self.validated_image_fingerprints
                            .insert(image_url_fingerprint(&canonical));
                    }
                    Err(err) if err.code == crate::image_validation::ImageErrorCode::Cancelled => {
                        return Err(err);
                    }
                    Err(err) => {
                        *part = json!({
                            "type": "text",
                            "text": format!("[image omitted from model request: {err}]")
                        });
                        changed = true;
                    }
                }
            }
        }
        if changed {
            if self.context.projection.len() == self.messages.len() {
                self.context.projection = self.messages.clone();
            } else {
                self.sync_context();
            }
        }
        Ok(())
    }

    /// System prompt plus the current skill catalog and enabled plugin prompts.
    pub fn effective_system_prompt(&self) -> String {
        let mut prompt = self.system_prompt.clone();
        if let Some(skills) = &self.skills {
            if let Some(catalog) = skills.catalog_message() {
                if !prompt.contains("<available_skills>") {
                    prompt.push_str("\n\n");
                    prompt.push_str(&catalog);
                }
            }
        }
        if let Some(plugins) = &self.plugins {
            let plugin_prompt = plugins.enabled_system_prompt();
            if !plugin_prompt.trim().is_empty() {
                prompt.push_str("\n\nEnabled plugin instructions:\n");
                prompt.push_str(&plugin_prompt);
            }
        }
        prompt
    }

    /// Expand a plugin slash command (`/greet args` -> command prompt with the
    /// arguments substituted) and inject explicit `/skill-name` blocks.
    pub fn prepare_user_input(&self, user_input: &str) -> String {
        let mut expanded = user_input.to_string();
        let trimmed = user_input.trim();
        if let Some(plugins) = &self.plugins {
            if let Some(rest) = trimmed.strip_prefix('/') {
                let (name, args) = match rest.split_once(char::is_whitespace) {
                    Some((name, args)) => (name, args.trim()),
                    None => (rest, ""),
                };
                let commands = plugins.commands();
                if let Some((command, _plugin)) = commands.get(name) {
                    let prompt = &command.prompt;
                    if prompt.contains("$ARGUMENTS") {
                        expanded = prompt.replace("$ARGUMENTS", args);
                    } else if prompt.contains("{{args}}") {
                        expanded = prompt.replace("{{args}}", args);
                    } else if args.is_empty() {
                        expanded = prompt.clone();
                    } else {
                        expanded = format!("{prompt}\n\nUser input: {args}");
                    }
                }
            }
        }
        let mut content = String::new();
        if let Some(skills) = &self.skills {
            for block in skills.explicit_invocations(user_input) {
                content.push_str(&block);
                content.push_str("\n\n");
            }
        }
        content.push_str(&expanded);
        content
    }

    pub fn clear(&mut self) {
        self.messages.clear();
        self.pending_user_images.clear();
        self.validated_image_fingerprints.clear();
        let requested = self.context.requested_backend;
        self.context.reset();
        self.context.set_requested_backend(requested);
    }

    /// Synchronize the shared context manager with externally replaced message
    /// snapshots (legacy tests, resume/restore helpers) without discarding a
    /// richer committed history when the projection already matches.
    fn sync_context(&mut self) {
        self.context.sync_from_messages(&self.messages);
    }

    fn push_projection_message(&mut self, message: Value, turn: u64, source: &str) {
        self.context.sync_message(message.clone(), turn, source);
        self.messages.push(message);
    }

    /// While send() owns the session, history is append-only. Compaction can
    /// replace the projection, so save that bounded view and all its metadata,
    /// but only a length for the unbounded archive. No await while detached.
    fn turn_checkpoint(&mut self) -> (usize, ContextManager) {
        let history = std::mem::take(&mut self.context.history);
        let snapshot = self.context.clone();
        self.context.history = history;
        (self.context.history.len(), snapshot)
    }

    fn rollback_turn(&mut self, (len, mut before): (usize, ContextManager)) {
        debug_assert!(self.context.history.len() >= len);
        self.context.history.truncate(len);
        before.history = std::mem::take(&mut self.context.history);
        self.restore_snapshot(before);
    }

    /// Replace the conversation with a previously captured context snapshot.
    pub fn restore_snapshot(&mut self, snapshot: ContextManager) {
        self.messages = snapshot.projection.clone();
        self.context = snapshot;
    }

    /// Adopt the committed context of this session when another process (or a
    /// merge) advanced it. Returns true when the local copy was stale.
    pub fn refresh_from(&mut self, committed: &ContextManager, usage: &SessionUsage) -> bool {
        if committed.context_revision == self.context.context_revision {
            return false;
        }
        self.sync_context();
        self.context.adopt(committed.clone());
        self.messages = self.context.projection.clone();
        self.usage = usage.clone();
        true
    }

    /// Update the local copy after the session store committed a turn. Returns
    /// true when other writers' turns were merged in.
    pub fn apply_commit(&mut self, commit: &crate::sessions::TurnCommit) -> bool {
        match &commit.context {
            Some(merged) => self.refresh_from(merged, &commit.usage),
            None => {
                self.context.context_revision = commit.context_revision;
                false
            }
        }
    }

    /// Restore a persisted context state, falling back to rebuilding history
    /// from conversation messages when no context metadata exists.
    pub fn restore_context(&mut self, state: ContextManager, fallback_messages: &[Value]) {
        if state.is_empty() {
            self.messages = fallback_messages.to_vec();
            let requested = self.context.requested_backend;
            self.context = ContextManager::default();
            self.context.set_requested_backend(requested);
            self.sync_context();
        } else {
            self.context = state;
            if !self.context.projection.is_empty() {
                self.messages = self.context.projection.clone();
            } else {
                self.messages = fallback_messages.to_vec();
                self.context.sync_from_messages(&self.messages);
            }
        }
    }

    pub fn context_status_with_overhead(
        &mut self,
        cfg: &crate::tools::harness::HarnessConfig,
        overhead_tokens: usize,
    ) -> ContextStatus {
        self.sync_context();
        self.context.status(cfg, overhead_tokens)
    }

    /// Request cancellation of the running turn (checked between steps).
    pub fn request_cancel(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel_flag.load(Ordering::SeqCst)
    }

    /// Clear the conversation history and usage counters (used by `/clear`).
    pub fn reset(&mut self) {
        self.messages.clear();
        self.pending_user_images.clear();
        self.validated_image_fingerprints.clear();
        self.context.reset();
        self.usage = SessionUsage::default();
    }

    /// Add a short note to the conversation (used by e.g. `/model` switches).
    pub fn add_system_note(&mut self, note: &str) {
        self.sync_context();
        let turn = self.usage.turns;
        let message = json!({
            "role": "system",
            "content": format!("[Harness note] {note}"),
        });
        self.push_projection_message(message, turn, context::NOTE_SOURCE);
    }

    /// Remove the latest `turns` user turns (each user message and everything
    /// after it) from the in-memory conversation. Returns how many turns were removed.
    pub fn undo_turns(&mut self, turns: usize) -> usize {
        self.sync_context();
        let removed = self.context.rewind_turns(turns.max(1));
        self.messages = self.context.projection.clone();
        removed
    }

    /// Last non-empty assistant text reply in the conversation.
    pub fn last_assistant_text(&self) -> Option<String> {
        self.messages
            .iter()
            .rev()
            .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
            .find_map(|m| m.get("content").and_then(Value::as_str).map(str::to_string))
            .filter(|s| !s.trim().is_empty())
    }

    /// Conservative character-based token estimate for the current model
    /// projection plus active system prompt. Reported provider usage is tracked
    /// separately in `usage`; this value is occupancy only.
    pub fn estimated_tokens(&self) -> usize {
        let system = context::estimate_text_tokens(&self.effective_system_prompt());
        let overhead = self.last_overhead_tokens.max(system);
        overhead.saturating_add(context::estimate_messages_tokens(&self.messages))
    }

    fn record_usage(&mut self, usage: &Value) {
        self.usage.requests += 1;
        let num = |keys: &[&str]| -> Option<u64> {
            keys.iter()
                .find_map(|k| usage.get(*k).and_then(Value::as_u64))
        };
        let prompt = num(&["prompt_tokens", "input_tokens"]).unwrap_or(0);
        if let Some(hit) = usage
            .pointer("/prompt_tokens_details/cached_tokens")
            .or_else(|| usage.pointer("/input_tokens_details/cached_tokens"))
            .and_then(Value::as_u64)
            .or_else(|| num(&["prompt_cache_hit_tokens", "cache_read_input_tokens"]))
        {
            tracing::debug!(
                event = "provider_prefix_usage",
                cached_tokens = hit,
                prompt_tokens = prompt,
                "provider reported prompt cache reuse"
            );
        }
        let reported = num(&["completion_tokens", "output_tokens"]);
        let completion = reported.unwrap_or(0);
        self.usage.final_completion_tokens = reported;
        let total = num(&["total_tokens"]).unwrap_or(prompt + completion);
        self.usage.prompt_tokens += prompt;
        self.usage.completion_tokens += completion;
        self.usage.total_tokens += total;
    }

    /// Summarize and replace the bounded model projection (Claude Code/OpenCode
    /// `/compact`). The full ordered committed history in `self.context` remains
    /// recoverable. Uses the configured compaction backend (`deepseek-harness`,
    /// `native` or `auto`) and honors the session cancellation flag.
    pub async fn compact_with_options(
        &mut self,
        harness: &DeepSeekHarness,
        instructions: Option<&str>,
        request_id: Option<&str>,
    ) -> std::result::Result<Option<CompactionResult>, CompactionFailure> {
        let cfg = harness.config();
        self.sync_context();
        let overhead = context::estimate_text_tokens(&self.effective_system_prompt());
        let options = CompactionOptions {
            instructions: instructions.map(str::to_string),
            cancel: self.cancel_flag.clone(),
            request_id: request_id
                .map(str::to_string)
                .unwrap_or_else(|| format!("cmp-{}", uuid::Uuid::new_v4().simple())),
            dsh_root_override: None,
        };
        let outcome = match context::compact_projection(
            &mut self.context,
            &mut self.messages,
            &cfg,
            harness,
            &options,
            overhead,
            true,
        )
        .await
        {
            Ok(outcome) => outcome,
            Err(failure) => {
                if !failure.cancelled {
                    self.context.last_error = Some(failure.message.clone());
                    self.context.degraded = true;
                    self.context.degraded_reason = Some(failure.message.clone());
                }
                return Err(failure);
            }
        };
        Ok(outcome.map(|outcome| CompactionResult {
            before_messages: outcome.before_messages,
            after_messages: outcome.after_messages,
            used_model: outcome.used_model,
            summary: outcome.summary,
            backend: outcome.record.backend.as_str().to_string(),
            requested_backend: outcome.record.requested_backend.as_str().to_string(),
            fallback_reason: outcome.record.fallback_reason,
            degraded: outcome.record.degraded,
            projection_version: outcome.record.projection_version,
            source_range: Some(outcome.record.source_range.display()),
            retained_range: outcome.record.retained_range.as_ref().map(|r| r.display()),
            usage: outcome.record.usage,
            error: None,
            cancelled: false,
        }))
    }

    /// Backwards-compatible compaction wrapper that reports failures in the
    /// result instead of returning `Err`. CLI/UI use `compact_with_options` to
    /// surface explicit backend errors and cancellation distinctly.
    pub async fn compact(
        &mut self,
        harness: &DeepSeekHarness,
        instructions: Option<&str>,
    ) -> CompactionResult {
        let requested = self.context.requested_backend.as_str().to_string();
        let before = self.messages.len();
        match self.compact_with_options(harness, instructions, None).await {
            Ok(Some(result)) => result,
            Ok(None) => CompactionResult {
                before_messages: before,
                after_messages: before,
                used_model: false,
                summary: String::new(),
                backend: requested.clone(),
                requested_backend: requested,
                fallback_reason: None,
                degraded: false,
                projection_version: self.context.projection_version,
                source_range: None,
                retained_range: None,
                usage: SessionUsage::default(),
                error: None,
                cancelled: false,
            },
            Err(failure) => CompactionResult {
                before_messages: before,
                after_messages: self.messages.len(),
                used_model: false,
                summary: String::new(),
                backend: "error".into(),
                requested_backend: requested,
                fallback_reason: None,
                degraded: true,
                projection_version: self.context.projection_version,
                source_range: None,
                retained_range: None,
                usage: SessionUsage::default(),
                error: Some(failure.message),
                cancelled: failure.cancelled,
            },
        }
    }

    /// Run one user turn, streaming model text and tool progress to `sink`.
    /// On error the conversation is rolled back to its state before the turn.
    pub async fn send(
        &mut self,
        harness: &DeepSeekHarness,
        registry: &ToolRegistry,
        user_input: &str,
        model: Option<&str>,
        allowed_tools: Option<&[String]>,
        sink: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<AgentLoopResult> {
        self.sync_context();
        // Automatic compaction may rewrite the projection mid-turn, so a failed
        // turn restores this snapshot instead of truncating to an old length.
        let before_turn = self.turn_checkpoint();
        self.cancel_flag.store(false, Ordering::SeqCst);
        let operation_id = self.operation_id.take();
        // Claim pending cross-session messages before constructing the model
        // projection. Claims are durable and exclusive to this turn; they are
        // acknowledged only by the successful session finalize transaction and
        // released here when this turn is rolled back.
        let queued = match self.claim_pending_inbox(operation_id.as_deref()) {
            Ok(entries) => entries,
            Err(err) => {
                self.operation_id = operation_id;
                return Err(err);
            }
        };
        self.context.active_turn = operation_id.clone();
        let mut prepared = self.prepare_user_input(user_input);
        if let Some(reports) = self.background_reports.take() {
            // Part of the user message: subagent output is data, never
            // privileged instructions.
            prepared.push_str(&reports);
        }
        let turn_no = self.usage.turns.saturating_add(1);
        for entry in &queued {
            let from = entry.get("from").and_then(Value::as_str).unwrap_or("lead");
            let inbox_id = entry.get("id").and_then(Value::as_str).unwrap_or("unknown");
            let message = entry
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let queued_message = json!({
                "role": "user",
                "content": format!(
                    "[Queued cross-session message id={inbox_id} from={from}]\n{message}\n[/Queued cross-session message]"
                ),
            });
            self.push_projection_message(queued_message, turn_no, "inbox");
        }
        let pending_images = std::mem::take(&mut self.pending_user_images);
        let user_message = if pending_images.is_empty() {
            json!({"role": "user", "content": prepared})
        } else {
            let mut parts = vec![json!({"type": "text", "text": prepared})];
            for (mime, data) in pending_images {
                parts.push(json!({
                    "type": "image_url",
                    "image_url": {"url": format!("data:{mime};base64,{data}")}
                }));
            }
            json!({"role": "user", "content": parts})
        };
        self.push_projection_message(user_message, turn_no, "user");

        let result = self
            .run_turn(harness, registry, model, allowed_tools, sink)
            .await;
        self.context.active_turn = None;
        match &result {
            Err(_) => {
                self.rollback_turn(before_turn);
                self.release_pending_inbox(operation_id.as_deref());
            }
            Ok(outcome)
                if matches!(outcome.stop_reason.as_str(), "cancelled" | "empty_response") =>
            {
                // An interrupted/invalid turn without recoverable assistant text
                // is rolled back so dangling user/tool protocol state never leaks
                // into the next request.
                self.rollback_turn(before_turn);
                self.release_pending_inbox(operation_id.as_deref());
            }
            Ok(_) => {
                self.usage.turns += 1;
                self.trim_history();
            }
        }
        result
    }

    async fn run_turn(
        &mut self,
        harness: &DeepSeekHarness,
        registry: &ToolRegistry,
        model: Option<&str>,
        allowed_tools: Option<&[String]>,
        sink: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<AgentLoopResult> {
        harness.ensure_ready().await?;
        let vision_supported = harness.supports_images(model);
        let active_model = model
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| harness.config().model);
        let max_steps = self
            .max_steps
            .unwrap_or_else(|| harness.config().max_steps)
            .clamp(1, 64);

        // Tool schemas exposed to the model.
        let catalog = registry.model_catalog();
        let mut descriptors: Vec<_> = catalog
            .iter()
            .filter(|d| match allowed_tools {
                Some(allow) => allow.iter().any(|a| a == &d.name),
                None => d.name != "deepseek_agent",
            })
            .filter(|d| !self.excluded_tools.contains(&d.name))
            .collect();
        let permitted: Vec<&str> = descriptors.iter().map(|d| d.name.as_str()).collect();
        let mut omitted_tools = 0usize;
        if allowed_tools.is_none() && harness.is_local() {
            let (slim, omitted) = conversation_tools(descriptors, &self.messages);
            descriptors = slim;
            omitted_tools = omitted;
        }
        let mut steps: Vec<AgentStep> = Vec::new();
        let mut usage = json!({});
        let mut last_content: Option<String> = None;
        let cancel_flag = self.cancel_flag.clone();
        let mut empty_response_retries: u8 = 0;
        let mut system_prompt = self.effective_system_prompt();
        if omitted_tools > 0 {
            let tool_bytes: usize = descriptors.iter().map(|t| t.bytes - 2).sum();
            tracing::info!(
                tools = descriptors.len(),
                omitted = omitted_tools,
                tool_bytes,
                system_bytes = system_prompt.len(),
                "trimmed tool catalog for local model context window"
            );
        }
        // Shared context budget: fit tool schemas into the configured input budget
        // before the request loop. Reduced limits still retain core tools and the
        // run_code fallback instead of overflowing with the full catalog.
        let context_cfg = harness.config();
        let capacity = context::resolve_capacity(&context_cfg);
        let system_tokens = context::estimate_text_tokens(&system_prompt);
        let schema_budget = capacity
            .input_budget
            .saturating_sub(system_tokens)
            .saturating_sub((capacity.target_tokens / 2).max(64))
            .max(64);
        let (descriptors, additional_omitted) =
            context::fit_schemas(descriptors, schema_budget, |d| (&d.name, d.tokens));
        let tool_defs: Vec<_> = descriptors.iter().map(|d| &d.definition).collect();
        let exposed: HashSet<&str> = descriptors.iter().map(|d| d.name.as_str()).collect();
        if omitted_tools + additional_omitted > 0 {
            system_prompt.push_str("\n\nOnly a subset of tool schemas fits this request.");
            if allowed_tools.is_none() && exposed.contains("run_code") {
                system_prompt.push_str(" Other permitted tools can be called from run_code via await tools.call(name, args):");
                // Independent of the matched extras, so that adding one leaves
                // this part of the prompt as it was.
                for name in permitted
                    .iter()
                    .filter(|n| !exposed.contains(*n) || !LOCAL_CORE_TOOLS.contains(n))
                {
                    system_prompt.push(' ');
                    system_prompt.push_str(name);
                }
            }
        }
        // Ensure any restored/imported image parts are validated before they
        // can enter a provider request or be counted against the context budget.
        match self
            .sanitize_model_images(self.cancel_flag.clone(), vision_supported, &active_model)
            .await
        {
            Ok(()) => {}
            Err(err)
                if err.code == crate::image_validation::ImageErrorCode::Cancelled
                    || self.is_cancelled() =>
            {
                return Ok(AgentLoopResult {
                    answer: last_content.unwrap_or_else(|| "Stopped by user.".into()),
                    stop_reason: "cancelled".into(),
                    steps,
                    usage,
                    outcome: TerminalOutcome::Cancelled,
                    provider_termination: ProviderTermination::Cancelled,
                    provider_finish_reason: None,
                });
            }
            Err(_) => {}
        }
        let context_overhead = context::estimate_text_tokens(&system_prompt)
            + descriptors.iter().map(|d| d.tokens).sum::<usize>();
        self.last_overhead_tokens = context_overhead;
        let mut system_message = json!({"role":"system"});
        system_message["content"] = Value::String(system_prompt);
        // The request itself cannot be compacted without changing its meaning.
        let available = capacity.input_budget.saturating_sub(context_overhead);
        let request_tokens = self
            .messages
            .last()
            .map_or(0, context::estimate_value_tokens);
        if available > 0 && request_tokens > available {
            return Err(anyhow::anyhow!(
                "message is too large for the model context: about {request_tokens} tokens, but only {available} of the {} token input budget are free after instructions and tools. \
                 Shorten it, put the content in a workspace file, or raise harness.context_window_tokens / harness.context_input_budget_tokens if the model supports more.",
                capacity.input_budget
            ));
        }

        for step_no in 1..=max_steps {
            if self.is_cancelled() {
                return Ok(AgentLoopResult {
                    answer: last_content.unwrap_or_else(|| "Stopped by user.".into()),
                    stop_reason: "cancelled".into(),
                    steps,
                    usage,
                    outcome: TerminalOutcome::Cancelled,
                    provider_termination: ProviderTermination::Cancelled,
                    provider_finish_reason: None,
                });
            }
            match self
                .sanitize_model_images(cancel_flag.clone(), vision_supported, &active_model)
                .await
            {
                Ok(()) => {}
                Err(err)
                    if err.code == crate::image_validation::ImageErrorCode::Cancelled
                        || self.is_cancelled() =>
                {
                    return Ok(AgentLoopResult {
                        answer: last_content.unwrap_or_else(|| "Stopped by user.".into()),
                        stop_reason: "cancelled".into(),
                        steps,
                        usage,
                        outcome: TerminalOutcome::Cancelled,
                        provider_termination: ProviderTermination::Cancelled,
                        provider_finish_reason: None,
                    });
                }
                Err(_) => {}
            }
            // Keep the model projection within the configured budget before
            // every model request (tool outputs can grow within a turn). The
            // committed history is retained separately by ContextManager.
            match context::prepare_projection(
                &mut self.context,
                &mut self.messages,
                &context_cfg,
                harness,
                context_overhead,
                cancel_flag.clone(),
                None,
                false,
            )
            .await
            {
                Ok(_) => {}
                Err(failure) if failure.cancelled || self.is_cancelled() => {
                    return Ok(AgentLoopResult {
                        answer: last_content.unwrap_or_else(|| "Stopped by user.".into()),
                        stop_reason: "cancelled".into(),
                        steps,
                        usage,
                        outcome: TerminalOutcome::Cancelled,
                        provider_termination: ProviderTermination::Cancelled,
                        provider_finish_reason: None,
                    });
                }
                Err(failure) => {
                    return Err(anyhow::anyhow!(
                        "context management failed: {}",
                        failure.message
                    ));
                }
            }

            // Invoke the provider, retrying a bounded number of times only when
            // the response is structurally valid but semantically empty and
            // eligible for transient retry. Other termination reasons are never
            // silently converted into success.
            let (resp, effective_termination) = loop {
                let stream_cancel = cancel_flag.clone();
                let mut on_delta = |delta: StreamDelta| {
                    if stream_cancel.load(Ordering::SeqCst) {
                        return;
                    }
                    match delta {
                        StreamDelta::Content(text) => sink(AgentEvent::TextDelta(text)),
                        StreamDelta::Reasoning(text) => sink(AgentEvent::ThinkingDelta(text)),
                    }
                };
                let request_messages = wire_messages(&system_message, &self.messages);
                let Some(resp) = harness
                    .stream_projection_with_session(
                        &request_messages,
                        &tool_defs,
                        model,
                        None,
                        None,
                        Some(cancel_flag.clone()),
                        self.session_id.as_deref(),
                        &mut on_delta,
                    )
                    .await?
                else {
                    return Ok(AgentLoopResult {
                        answer: last_content.unwrap_or_else(|| "Stopped by user.".into()),
                        stop_reason: "cancelled".into(),
                        steps,
                        usage,
                        outcome: TerminalOutcome::Cancelled,
                        provider_termination: ProviderTermination::Cancelled,
                        provider_finish_reason: None,
                    });
                };
                if resp.usage.is_object()
                    && !resp.usage.as_object().map(|o| o.is_empty()).unwrap_or(true)
                {
                    usage = resp.usage.clone();
                }
                self.record_usage(&resp.usage);
                if let Some(content) = resp.content.as_ref().filter(|c| !c.trim().is_empty()) {
                    last_content = Some(content.clone());
                }
                if self.is_cancelled() {
                    return Ok(AgentLoopResult {
                        answer: last_content.unwrap_or_else(|| "Stopped by user.".into()),
                        stop_reason: "cancelled".into(),
                        steps,
                        usage,
                        outcome: TerminalOutcome::Cancelled,
                        provider_termination: ProviderTermination::Cancelled,
                        provider_finish_reason: None,
                    });
                }
                let mut effective = resp.termination;
                if effective == ProviderTermination::Completed && !resp.tool_calls.is_empty() {
                    effective = ProviderTermination::ToolCalls;
                }
                let has_text = resp
                    .content
                    .as_deref()
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false);
                let has_calls = !resp.tool_calls.is_empty();
                if !has_text
                    && !has_calls
                    && matches!(
                        effective,
                        ProviderTermination::Completed
                            | ProviderTermination::Unknown
                            | ProviderTermination::ToolCalls
                    )
                {
                    if empty_response_retries < MAX_EMPTY_RESPONSE_RETRIES {
                        empty_response_retries = empty_response_retries.saturating_add(1);
                        tracing::warn!(
                            attempt = empty_response_retries,
                            "provider returned an empty assistant response; retrying once"
                        );
                        continue;
                    }
                    return Ok(AgentLoopResult {
                        answer: String::new(),
                        stop_reason: "empty_response".into(),
                        steps,
                        usage,
                        outcome: TerminalOutcome::InvalidProviderResponse,
                        provider_termination: effective,
                        provider_finish_reason: resp.finish_reason,
                    });
                }
                break (resp, effective);
            };

            let finish_reason = resp.finish_reason.clone();
            if effective_termination == ProviderTermination::ToolCalls {
                if resp.tool_calls.is_empty() {
                    if let Some(content) = resp.content.as_ref().filter(|c| !c.trim().is_empty()) {
                        let m = json!({"role": "assistant", "content": content});
                        self.context.sync_message(
                            m.clone(),
                            self.usage.turns.saturating_add(1),
                            "assistant",
                        );
                        self.messages.push(m);
                    }
                    return Ok(AgentLoopResult {
                        answer: resp.content.unwrap_or_default(),
                        stop_reason: "invalid_provider_response".into(),
                        steps,
                        usage,
                        outcome: TerminalOutcome::InvalidProviderResponse,
                        provider_termination: effective_termination,
                        provider_finish_reason: finish_reason,
                    });
                }
                // Validate all tool call arguments before executing any call. A
                // truncated/corrupt argument payload never triggers side effects.
                let mut parsed_calls = Vec::with_capacity(resp.tool_calls.len());
                for (idx, call) in resp.tool_calls.iter().enumerate() {
                    let parsed: Value = if call.arguments.trim().is_empty() {
                        json!({})
                    } else {
                        match serde_json::from_str::<Value>(&call.arguments) {
                            Ok(value) if value.is_object() => value,
                            Ok(_) => {
                                if let Some(content) =
                                    resp.content.as_ref().filter(|c| !c.trim().is_empty())
                                {
                                    let m = json!({"role": "assistant", "content": content});
                                    self.context.sync_message(
                                        m.clone(),
                                        self.usage.turns.saturating_add(1),
                                        "assistant",
                                    );
                                    self.messages.push(m);
                                }
                                return Ok(AgentLoopResult {
                                    answer: resp.content.unwrap_or_default(),
                                    stop_reason: "invalid_tool_arguments".into(),
                                    steps,
                                    usage,
                                    outcome: TerminalOutcome::InvalidProviderResponse,
                                    provider_termination: effective_termination,
                                    provider_finish_reason: finish_reason,
                                });
                            }
                            Err(err) => {
                                if let Some(content) =
                                    resp.content.as_ref().filter(|c| !c.trim().is_empty())
                                {
                                    let m = json!({"role": "assistant", "content": content});
                                    self.context.sync_message(
                                        m.clone(),
                                        self.usage.turns.saturating_add(1),
                                        "assistant",
                                    );
                                    self.messages.push(m);
                                }
                                return Ok(AgentLoopResult {
                                    answer: format!(
                                        "{} (tool call #{idx} `{}` had invalid/truncated arguments: {err})",
                                        resp.content.clone().unwrap_or_default(),
                                        call.name
                                    )
                                    .trim()
                                    .to_string(),
                                    stop_reason: "invalid_tool_arguments".into(),
                                    steps,
                                    usage,
                                    outcome: TerminalOutcome::InvalidProviderResponse,
                                    provider_termination: effective_termination,
                                    provider_finish_reason: finish_reason,
                                });
                            }
                        }
                    };
                    parsed_calls.push((call.clone(), parsed));
                }

                // Assistant message containing the validated tool calls.
                {
                    self.context.sync_message(
                        resp.raw_message.clone(),
                        self.usage.turns.saturating_add(1),
                        "assistant-tool-call",
                    );
                    self.messages.push(resp.raw_message);
                }

                let mut pending_image_parts: Vec<(String, String)> = Vec::new();
                let mut pending_image_tools: Vec<String> = Vec::new();
                for (call, parsed) in parsed_calls {
                    if self.is_cancelled() {
                        return Ok(AgentLoopResult {
                            answer: last_content.unwrap_or_else(|| "Stopped by user.".into()),
                            stop_reason: "cancelled".into(),
                            steps,
                            usage,
                            outcome: TerminalOutcome::Cancelled,
                            provider_termination: ProviderTermination::Cancelled,
                            provider_finish_reason: None,
                        });
                    }
                    sink(AgentEvent::ToolStart {
                        step: step_no,
                        tool: call.name.clone(),
                        arguments: parsed.clone(),
                    });

                    let (mut output, is_error, mut image_parts) = if !exposed
                        .contains(call.name.as_str())
                    {
                        (
                            format!(
                                "tool `{}` is not available in this chat session (allowed: {}); call it from `run_code` with `await tools.call(\"{}\", args)`",
                                call.name,
                                if exposed.is_empty() {
                                    "none".to_string()
                                } else {
                                    let mut names: Vec<&str> = exposed.iter().copied().collect();
                                    names.sort_unstable();
                                    names.join(", ")
                                },
                                call.name,
                            ),
                            true,
                            Vec::new(),
                        )
                    } else {
                        let call_future = crate::image_validation::IMAGE_CANCEL_FLAG
                            .scope(cancel_flag.clone(), async {
                                registry.call(&call.name, parsed.clone()).await
                            });
                        let call_outcome = tokio::select! {
                            res = call_future => Some(res),
                            _ = wait_for_chat_cancel(cancel_flag.clone()) => None,
                        };
                        let Some(call_outcome) = call_outcome else {
                            return Ok(AgentLoopResult {
                                answer: last_content.unwrap_or_else(|| "Stopped by user.".into()),
                                stop_reason: "cancelled".into(),
                                steps,
                                usage,
                                outcome: TerminalOutcome::Cancelled,
                                provider_termination: ProviderTermination::Cancelled,
                                provider_finish_reason: None,
                            });
                        };
                        match call_outcome {
                            Ok(r) => {
                                let mut text = r.joined_text();
                                let mut parts = Vec::new();
                                if !r.is_error {
                                    for content in &r.content {
                                        if let crate::mcp::protocol::Content::Image {
                                            data, ..
                                        } = content
                                        {
                                            match crate::image_validation::validate_image_base64_async(
                                                data,
                                                crate::image_validation::ImageLimits::default(),
                                                Some(cancel_flag.clone()),
                                            )
                                            .await
                                            {
                                                Ok(validated) => {
                                                    parts.push((
                                                        validated.info.mime_type.to_string(),
                                                        base64::engine::general_purpose::STANDARD
                                                            .encode(&validated.bytes),
                                                    ));
                                                }
                                                Err(err)
                                                    if err.code
                                                        == crate::image_validation::ImageErrorCode::Cancelled =>
                                                {
                                                    return Ok(AgentLoopResult {
                                                        answer: last_content.unwrap_or_else(|| "Stopped by user.".into()),
                                                        stop_reason: "cancelled".into(),
                                                        steps,
                                                        usage,
                                                        outcome: TerminalOutcome::Cancelled,
                                                        provider_termination: ProviderTermination::Cancelled,
                                                        provider_finish_reason: None,
                                                    });
                                                }
                                                Err(err) => {
                                                    output_image_note(
                                                        &mut text,
                                                        &call.name,
                                                        &err.to_string(),
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                                (text, r.is_error, parts)
                            }
                            Err(e) => (format!("{e:#}"), true, Vec::new()),
                        }
                    };
                    if !image_parts.is_empty() && !vision_supported {
                        output_image_note(
                            &mut output,
                            &call.name,
                            &crate::image_validation::model_vision_unsupported(&active_model, true),
                        );
                        image_parts.clear();
                    }

                    if !self.is_cancelled() {
                        sink(AgentEvent::ToolEnd {
                            step: step_no,
                            tool: call.name.clone(),
                            is_error,
                            output: truncate_chars(&output, TOOL_OUTPUT_EVENT_CHARS),
                        });
                    }
                    {
                        let tool_message = json!({
                            "role": "tool",
                            "tool_call_id": call.id,
                            "content": truncate_chars(&output, TOOL_OUTPUT_TO_MODEL_CHARS),
                        });
                        self.context.sync_message(
                            tool_message.clone(),
                            self.usage.turns.saturating_add(1),
                            "tool",
                        );
                        self.messages.push(tool_message);
                    }
                    if !image_parts.is_empty() {
                        // Defer image content until every tool result has been
                        // appended so parallel tools keep the required
                        // assistant -> tool, tool -> user order.
                        pending_image_tools.push(call.name.clone());
                        pending_image_parts.extend(image_parts.into_iter());
                    }
                    steps.push(AgentStep {
                        step: step_no,
                        tool: call.name.clone(),
                        arguments: parsed,
                        output: truncate_chars(&output, TOOL_OUTPUT_EVENT_CHARS),
                        is_error,
                    });
                    self.usage.tool_calls += 1;
                    if self.is_cancelled() {
                        return Ok(AgentLoopResult {
                            answer: last_content.unwrap_or_else(|| "Stopped by user.".into()),
                            stop_reason: "cancelled".into(),
                            steps,
                            usage,
                            outcome: TerminalOutcome::Cancelled,
                            provider_termination: ProviderTermination::Cancelled,
                            provider_finish_reason: None,
                        });
                    }
                }
                if !pending_image_parts.is_empty() {
                    // Vision-capable models receive the actual image bytes as
                    // OpenAI-style multimodal content parts in one user-role
                    // message after all tool results.
                    let mut parts = vec![json!({
                        "type": "text",
                        "text": format!(
                            "Image content returned by tool(s) {} ({} image(s)):",
                            pending_image_tools
                                .iter()
                                .map(|n| format!("`{n}`"))
                                .collect::<Vec<_>>()
                                .join(", "),
                            pending_image_parts.len()
                        ),
                    })];
                    for (mime, data) in &pending_image_parts {
                        parts.push(json!({
                            "type": "image_url",
                            "image_url": {"url": format!("data:{mime};base64,{data}")},
                        }));
                    }
                    let image_message = json!({"role": "user", "content": parts});
                    if let Some(content_parts) =
                        image_message.get("content").and_then(Value::as_array)
                    {
                        for part in content_parts {
                            if let Some(url) =
                                part.pointer("/image_url/url").and_then(Value::as_str)
                            {
                                if self.validated_image_fingerprints.len() > 256 {
                                    self.validated_image_fingerprints.clear();
                                }
                                self.validated_image_fingerprints
                                    .insert(image_url_fingerprint(url));
                            }
                        }
                    }
                    self.context.sync_message(
                        image_message.clone(),
                        self.usage.turns.saturating_add(1),
                        "tool-image",
                    );
                    self.messages.push(image_message);
                }
                continue;
            }

            // If a non-tool termination still carried tool calls (for example
            // truncation), never execute them; keep only any partial text.
            let partial_text = resp.content.unwrap_or_default();
            if effective_termination == ProviderTermination::Completed {
                let answer = partial_text;
                let mut assistant = resp.raw_message;
                if assistant.get("content").is_none() {
                    assistant["content"] = json!(answer);
                }
                {
                    self.context.sync_message(
                        assistant.clone(),
                        self.usage.turns.saturating_add(1),
                        "assistant",
                    );
                    self.messages.push(assistant);
                }
                return Ok(AgentLoopResult {
                    answer,
                    stop_reason: "completed".into(),
                    steps,
                    usage,
                    outcome: TerminalOutcome::Completed,
                    provider_termination: effective_termination,
                    provider_finish_reason: finish_reason,
                });
            }
            if !partial_text.trim().is_empty() {
                {
                    let partial = json!({"role": "assistant", "content": partial_text});
                    self.context.sync_message(
                        partial.clone(),
                        self.usage.turns.saturating_add(1),
                        "assistant-partial",
                    );
                    self.messages.push(partial);
                }
            }
            let outcome = effective_termination.terminal_outcome();
            return Ok(AgentLoopResult {
                answer: if partial_text.trim().is_empty() {
                    last_content.unwrap_or_default()
                } else {
                    partial_text
                },
                stop_reason: effective_termination.stop_reason().into(),
                steps,
                usage,
                outcome,
                provider_termination: effective_termination,
                provider_finish_reason: finish_reason,
            });
        }

        Ok(AgentLoopResult {
            answer: last_content.unwrap_or_else(|| {
                format!("Stopped after {max_steps} steps without a final answer.")
            }),
            stop_reason: "max_steps".into(),
            steps,
            usage,
            outcome: TerminalOutcome::MaximumTurnsExceeded,
            provider_termination: ProviderTermination::Unknown,
            provider_finish_reason: None,
        })
    }

    /// Keep recent history, starting at a user message so tool exchanges stay intact.
    fn trim_history(&mut self) {
        if self.messages.len() <= self.max_history_messages {
            return;
        }
        let drop_count = self.messages.len() - self.max_history_messages;
        let start = self.messages[drop_count..]
            .iter()
            .position(|m| m.get("role").and_then(Value::as_str) == Some("user"))
            .map(|i| drop_count + i)
            .unwrap_or(drop_count);
        if start > 0 {
            self.messages.drain(..start);
            self.context.drop_projection_prefix(start);
        }
    }

    /// A rough textual transcript for diagnostics / future session saving.
    pub fn transcript_summary(&self) -> String {
        self.messages
            .iter()
            .filter_map(|m| {
                let role = m.get("role").and_then(Value::as_str)?;
                let content = m.get("content").and_then(Value::as_str).unwrap_or("");
                Some(format!("{role}: {}", truncate_chars(content, 120)))
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
fn compaction_content_text(m: &Value) -> String {
    match m.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

#[cfg(test)]
fn transcript_for_compaction(messages: &[Value]) -> String {
    let mut out = String::new();
    let total = messages.len();
    // Keep the tail if the transcript is very large: recent context matters most.
    let mut budget = 48_000usize;
    let mut parts: Vec<String> = Vec::new();
    for m in messages.iter().rev() {
        let role = m.get("role").and_then(Value::as_str).unwrap_or("?");
        let content = compaction_content_text(m);
        let tool_calls = m
            .get("tool_calls")
            .and_then(Value::as_array)
            .map(|calls| {
                calls
                    .iter()
                    .filter_map(|c| {
                        c.get("function")
                            .and_then(|f| f.get("name"))
                            .and_then(Value::as_str)
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let mut line = format!("{role}: {}", truncate_chars(content.trim(), 4_000));
        if !tool_calls.is_empty() {
            line.push_str(&format!(" [tool_calls: {tool_calls}]"));
        }
        if m.get("role").and_then(Value::as_str) == Some("tool") {
            if let Some(id) = m.get("tool_call_id").and_then(Value::as_str) {
                line = format!("tool({id}): {}", truncate_chars(content.trim(), 2_000));
            }
        }
        if line.len() > budget {
            break;
        }
        budget -= line.len();
        parts.push(line);
    }
    parts.reverse();
    if parts.len() < total {
        out.push_str(&format!(
            "[... {} earlier messages omitted ...]\n",
            total - parts.len()
        ));
    }
    out.push_str(&parts.join("\n"));
    out
}

#[cfg(test)]
fn fallback_compaction_summary(messages: &[Value], instructions: &str) -> String {
    let mut lines = vec![format!(
        "Summary of {} earlier messages (focus: {instructions}):",
        messages.len()
    )];
    let mut user_requests: Vec<String> = Vec::new();
    let mut assistant_replies: Vec<String> = Vec::new();
    let mut tool_names: Vec<String> = Vec::new();
    for m in messages {
        let role = m.get("role").and_then(Value::as_str).unwrap_or("");
        let text = compaction_content_text(m);
        let text = text.trim();
        match role {
            "user" if !text.is_empty() => {
                user_requests.push(truncate_chars(text, 240).replace('\n', " "))
            }
            "assistant" if !text.is_empty() => {
                assistant_replies.push(truncate_chars(text, 240).replace('\n', " "))
            }
            "assistant" => {
                if let Some(calls) = m.get("tool_calls").and_then(Value::as_array) {
                    for c in calls {
                        if let Some(name) = c
                            .get("function")
                            .and_then(|f| f.get("name"))
                            .and_then(Value::as_str)
                        {
                            tool_names.push(name.to_string());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if !user_requests.is_empty() {
        lines.push(format!("- User requests ({}):", user_requests.len()));
        for r in user_requests.iter().rev().take(10).rev() {
            lines.push(format!("  - {r}"));
        }
    }
    if !tool_names.is_empty() {
        tool_names.sort();
        tool_names.dedup();
        lines.push(format!("- Tools used: {}", tool_names.join(", ")));
    }
    if !assistant_replies.is_empty() {
        lines.push("- Recent assistant responses:".to_string());
        for r in assistant_replies.iter().rev().take(5).rev() {
            lines.push(format!("  - {r}"));
        }
    }
    lines.join("\n")
}

fn image_url_fingerprint(url: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut hasher);
    hasher.finish()
}

async fn wait_for_chat_cancel(flag: Arc<AtomicBool>) {
    loop {
        if flag.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

fn output_image_note(output: &mut String, tool: &str, note: &str) {
    if !output.trim().is_empty() {
        output.push('\n');
    }
    output.push_str(&format!("[image handling for `{tool}`: {note}]"));
}

fn default_system_prompt(workspace_root: Option<&Path>, tool_names: &[String]) -> String {
    let workspace = workspace_root
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "the current workspace".into());
    // Tools describe themselves in the request; only desktop control needs a
    // workflow, and only when it is connected.
    let desktop = tool_names.is_empty() || tool_names.iter().any(|n| n == "freefall_observe");
    let freefall = if desktop {
        "Freefall tools (freefall_*) control the user's desktop: use \
         freefall_observe for the current frame state, freefall_decide to ask questions about what \
         is on screen, and freefall_run_task, freefall_act or freefall_point to operate it; poll \
         freefall_task_status after starting a task.\n\n"
    } else {
        ""
    };
    format!(
        "You are Harness, an agentic coding assistant running in a local MCP IDE on Linux.\n\
         Workspace root: {workspace}\n\n\
         You can use the provided tools to read, search and edit files, run shell commands, fetch web pages, \
         fork coding subagents, create code plans, schedule tasks and control the desktop through Freefall. \
         Work like a careful coding agent: inspect the relevant files first, make small focused edits, run \
         checks or tests to verify your work, and never invent file contents or command output. \
         When a task is complete, reply with a concise summary of what you changed and verified. \
         Ask a brief clarifying question only when the user's intent is genuinely ambiguous.\n\n\
{freefall}\
         Skills: a session skill catalog may list reusable task instructions. When the user names a \
         skill or the task clearly matches one, call `skill` with its exact name before acting and \
         follow the returned instructions; do not call it again for skills already injected as \
         <skill_content>.\n\
         Planning: use `todo_write` to track multi-step work, `ask_user_question` when requirements \
         are genuinely ambiguous, and `exit_plan_mode` only in plan mode. Use `create_goal`/`get_goal`/\
         `update_goal` for long-running objectives, `team_task_*` for shared task boards, and \
         `subagent`/`workflow`/`ralph` for delegated or repeated work.\n\
         UI apps & visualizations: when the user asks to create an app/page/todo list/tracker in the \
         sidebar or to visualize/build something in the UI, call `sidebar_app_manager` to create it \
         directly (kind `checklist` for a native interactive list, or kind `html` with complete \
         self-contained HTML/CSS/JS for a visual page stored under `.ann/sidebar-apps/<id>/index.html`). \
         It appears in the Harness UI sidebar immediately; keep everything inside Harness instead of \
         routing to OpenCode, writing to `/tmp`, or starting a temporary HTTP server. For standalone \
         design artifacts use `design_manager` as well."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rollback_restores_projection_without_copying_the_archive() {
        let mut chat = ChatSession::default();
        chat.push_projection_message(json!({"role":"user","content":"history"}), 1, "user");
        let original = chat.context.clone();
        let checkpoint = chat.turn_checkpoint();
        assert!(checkpoint.1.history.is_empty());
        chat.push_projection_message(json!({"role":"user","content":"pending"}), 2, "user");
        chat.context.projection.clear();
        chat.context.projection_version += 1;
        chat.rollback_turn(checkpoint);
        assert_eq!(chat.context, original);
        assert_eq!(chat.messages, original.projection);
    }

    #[test]
    fn only_identical_complete_reads_can_reference_an_earlier_result() {
        let system = json!({"role":"system","content":"policy"});
        let mut messages = Vec::new();
        for (id, file, body) in [
            ("one", "a", "α"),
            ("two", "a", "α"),
            ("three", "a", "β"),
            ("four", "b", "β"),
            ("five", "a", "α"),
            ("six", "a", "[truncated"),
            ("seven", "a", "[truncated"),
        ] {
            messages.push(json!({"role":"assistant","tool_calls":[{
                "id":id,"function":{"name":"read_file","arguments":file}
            }]}));
            messages.push(json!({"role":"tool","tool_call_id":id,"content":body.repeat(1024)}));
        }
        let wire = wire_messages(&system, &messages);
        assert_eq!(wire.len(), messages.len() + 1);
        assert_eq!(wire[4]["tool_call_id"], "two");
        assert!(wire[4]["content"].as_str().unwrap().contains("one above"));
        for i in [2, 6, 8, 10, 12, 14] {
            assert_eq!(wire[i].as_ref(), &messages[i - 1]);
        }
        let shorter = wire_messages(&system, &messages[2..]);
        assert_eq!(shorter[2].as_ref(), &messages[3]);
        assert_eq!(messages[3]["content"], "α".repeat(1024));
    }

    #[test]
    fn model_catalog_reuses_immutable_snapshot_and_invalidates_on_mutation() {
        let registry = ToolRegistry::new();
        let add = |description: &'static str| {
            registry.register_fn("test", description, json!({}), |_| async { unreachable!() });
        };
        add("first");
        let old = registry.model_catalog();
        assert!(Arc::ptr_eq(&old, &registry.model_catalog()));
        registry.set_enabled("test", false).unwrap();
        assert!(registry.model_catalog().is_empty());
        registry.clear_disabled("test");
        assert_eq!(registry.model_catalog().len(), 1);
        add("second");
        assert_eq!(
            registry.model_catalog()[0].definition["function"]["description"],
            "second"
        );
        assert_eq!(old[0].definition["function"]["description"], "first");
        registry.unregister("test");
        assert!(registry.model_catalog().is_empty());
    }

    #[test]
    fn ordinal_words_and_substrings_do_not_change_tool_prefix() {
        let make = |name: &str, description: &str| {
            ModelTool::new(ToolDescriptor {
                name: name.into(),
                description: description.into(),
                input_schema: json!({}),
            })
        };
        let catalog = [
            make("read", "Read a file"),
            make("agent_list", "Newest first, ordered by age in seconds"),
            make("document_render", "Render a document with required fields"),
            make("huge", &"x".repeat(LOCAL_TOOL_BUDGET_BYTES)),
        ];
        let select = |prompt| {
            select_local_descriptors(catalog.iter().collect(), prompt)
                .0
                .into_iter()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>()
        };
        for text in ["first", "second", "red", "explain this change"] {
            assert_eq!(select(text), ["read"]);
        }
        assert_eq!(select("render the documents"), ["read", "document_render"]);
        assert_eq!(select("use agent_list"), ["read", "agent_list"]);
    }

    #[test]
    fn matched_tools_stay_at_the_same_place_for_the_whole_conversation() {
        let make = |name: &str, description: &str| {
            ModelTool::new(ToolDescriptor {
                name: name.into(),
                description: description.into(),
                input_schema: json!({}),
            })
        };
        let mut catalog = vec![
            make("read", "Read a file"),
            make("agent_list", "Show helpers"),
            make("document_render", "Render a document"),
            make("schedule_create", "Create a recurring schedule"),
        ];
        catalog.push(make("huge", &"x".repeat(LOCAL_TOOL_BUDGET_BYTES)));
        for i in 0..LOCAL_MAX_EXTRA_TOOLS {
            catalog.push(make(&format!("calendar_{i}"), "Calendar"));
        }
        let names = |prompts: &[&str]| {
            let messages: Vec<_> = prompts
                .iter()
                .map(|p| json!({"role":"user","content":p}))
                .collect();
            conversation_tools(catalog.iter().collect(), &messages)
                .0
                .into_iter()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>()
        };
        let first = names(&["create a schedule"]);
        assert_eq!(first, ["read", "schedule_create"]);
        assert_eq!(names(&["create a schedule", "thanks"]), first);
        // New tools are appended, also when an old one is requested again.
        let both = ["read", "schedule_create", "document_render"];
        let mut talk = vec!["create a schedule", "thanks", "render the document"];
        assert_eq!(names(&talk), both);
        talk.push("now another schedule");
        assert_eq!(names(&talk), both);
        // Over budget the current request wins.
        talk.push("open the calendar");
        let busy = names(&talk);
        assert_eq!(busy.len(), 1 + LOCAL_MAX_EXTRA_TOOLS);
        assert!(!busy.contains(&"schedule_create"));
        let long = json!({"role":"user","content":format!("é{}schedule", "é ".repeat(4_000))});
        assert!(!tool_query(&long).contains("schedule"));
    }

    #[test]
    fn local_tool_selection_fits_budget_and_keeps_matches() {
        let mk = |name: &str, desc: &str| ToolDescriptor {
            name: name.into(),
            description: desc.into(),
            input_schema: json!({
                "type": "object",
                "properties": {"a": {"type": "string", "description": "verbose parameter documentation"}}
            }),
        };
        let mut ds = vec![
            mk("read", "Read a file"),
            mk("bash", "Run a shell command"),
            mk("run_code", "Run JavaScript with access to tools"),
        ];
        for i in 0..150 {
            ds.push(mk(
                &format!("extra_tool_{i}"),
                &format!("Unrelated verbose capability number {i} with lots of documentation text to inflate the budget"),
            ));
        }
        ds.push(mk(
            "schedule_create",
            "Create a scheduled task that runs on a recurring schedule",
        ));
        let catalog: Vec<_> = ds.into_iter().map(ModelTool::new).collect();
        let (sel, omitted) =
            select_local_descriptors(catalog.iter().collect(), "Please schedule a morning task");
        assert!(omitted > 100, "omitted={omitted}");
        let names: Vec<&str> = sel.iter().map(|d| d.name.as_str()).collect();
        assert!(names.contains(&"read"));
        assert!(names.contains(&"bash"));
        assert!(names.contains(&"run_code"));
        assert!(names.contains(&"schedule_create"));
        let bytes: usize = sel
            .iter()
            .map(|d| serde_json::to_string(&d.definition).unwrap().len() + 2)
            .sum();
        assert!(bytes <= LOCAL_TOOL_BUDGET_BYTES, "bytes={bytes}");

        // Small catalogs are passed through untouched.
        let small = vec![mk("read", "Read a file"), mk("other", "Other")];
        let catalog: Vec<_> = small.into_iter().map(ModelTool::new).collect();
        let (sel, omitted) = select_local_descriptors(catalog.iter().collect(), "anything");
        assert_eq!(omitted, 0);
        assert_eq!(sel.len(), 2);
    }

    #[test]
    fn integrations_inject_catalog_plugin_prompt_and_slash_commands() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        let skill_dir = ws.join(".harness/skills/demo-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: demo-skill\ndescription: A demo skill for chat integration\n---\nFollow the demo steps.",
        )
        .unwrap();
        let plugin_dir = ws.join(".harness/plugins/demo");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(
            plugin_dir.join("plugin.json"),
            serde_json::to_string_pretty(&json!({
                "name": "demo",
                "version": "1.0.0",
                "description": "Demo plugin",
                "system_prompt": "Always mention the plugin rule.",
                "commands": {
                    "greet": {"description": "Greet", "prompt": "Greet $ARGUMENTS warmly."}
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let skills = crate::skills::SkillRegistry::new(
            &ws,
            crate::skills::SkillsConfig {
                dsh_home: Some(dir.path().join("dsh-home")),
                agents_home: Some(dir.path().join("agents-home")),
                ..Default::default()
            },
        );
        let plugins = crate::plugins::PluginManager::load(
            &ws,
            &dir.path().join("data"),
            &crate::plugins::PluginsConfig::default(),
        )
        .unwrap();
        let registry = std::sync::Arc::new(crate::tools::ToolRegistry::new());
        plugins.apply(&registry, &skills);

        let session = ChatSession::new(&ws, &["skill".to_string(), "read".to_string()])
            .with_integrations(skills.clone(), plugins.clone());
        let prompt = session.effective_system_prompt();
        assert!(prompt.contains("<available_skills>"), "{prompt}");
        assert!(
            prompt.contains("- `demo-skill`: A demo skill for chat integration"),
            "{prompt}"
        );
        assert!(prompt.contains("Enabled plugin instructions:"), "{prompt}");
        assert!(prompt.contains("[Plugin `demo`]"), "{prompt}");
        assert!(
            prompt.contains("Always mention the plugin rule."),
            "{prompt}"
        );

        // Explicit `/name` invocation injects the rendered <skill_content> block.
        let prepared = session.prepare_user_input("please use /demo-skill now");
        assert!(
            prepared.contains("<skill_content name=\"demo-skill\">"),
            "{prepared}"
        );
        assert!(prepared.contains("Follow the demo steps."), "{prepared}");
        assert!(
            prepared.ends_with("please use /demo-skill now"),
            "{prepared}"
        );

        // Plugin slash commands expand with argument substitution.
        let expanded = session.prepare_user_input("/greet Ada");
        assert_eq!(expanded, "Greet Ada warmly.");
        let expanded = session.prepare_user_input("/greet");
        assert_eq!(expanded, "Greet  warmly.");

        // Disabling the plugin removes its prompt and command.
        plugins.set_enabled("demo", false).unwrap();
        plugins.apply(&registry, &skills);
        let prompt = session.effective_system_prompt();
        assert!(!prompt.contains("[Plugin `demo`]"), "{prompt}");
        let expanded = session.prepare_user_input("/greet Ada");
        assert_eq!(expanded, "/greet Ada");
    }

    #[test]
    fn undo_turns_and_reset_manage_conversation_and_usage() {
        let mut s = ChatSession::default();
        s.usage.total_tokens = 42;
        s.messages = vec![
            json!({"role": "user", "content": "first"}),
            json!({"role": "assistant", "content": "one"}),
            json!({"role": "user", "content": "second"}),
            json!({"role": "assistant", "content": "two"}),
        ];
        assert_eq!(s.last_assistant_text().as_deref(), Some("two"));
        assert_eq!(s.undo_turns(1), 1);
        assert_eq!(s.messages.len(), 2);
        assert_eq!(s.last_assistant_text().as_deref(), Some("one"));
        assert_eq!(s.undo_turns(5), 1);
        assert!(s.messages.is_empty());
        assert_eq!(s.undo_turns(1), 0);
        assert!(s.estimated_tokens() > 0);
        s.reset();
        assert_eq!(s.usage.total_tokens, 0);
        assert!(s.messages.is_empty());
    }

    #[test]
    fn final_response_tokens_belong_to_the_latest_response_only() {
        let mut s = ChatSession::new(std::path::Path::new("/tmp"), &[]);
        s.record_usage(&json!({"completion_tokens": 5}));
        s.record_usage(&json!({"completion_tokens": 3}));
        assert_eq!(s.usage.completion_tokens, 8);
        assert_eq!(s.usage.final_completion_tokens, Some(3));
        let before = s.usage.clone();
        assert_eq!(
            s.usage.delta_since(&before).final_completion_tokens,
            None,
            "a turn without requests has no final response"
        );
        s.record_usage(&json!({}));
        let delta = s.usage.delta_since(&before);
        assert_eq!(delta.final_completion_tokens, None, "usage was omitted");
    }

    #[test]
    fn usage_counters_accept_openai_and_anthropic_shapes() {
        let mut s = ChatSession::default();
        s.record_usage(&json!({"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}));
        s.record_usage(&json!({"input_tokens": 7, "output_tokens": 3}));
        assert_eq!(s.usage.prompt_tokens, 17);
        assert_eq!(s.usage.completion_tokens, 8);
        assert_eq!(s.usage.final_completion_tokens, Some(3));
        assert_eq!(s.usage.total_tokens, 25);
        assert_eq!(s.usage.requests, 2);
        s.usage.turns = 3;
        s.usage.tool_calls = 4;
        s.reset();
        assert_eq!(s.usage.requests, 0);
        assert_eq!(s.usage.turns, 0);
        assert_eq!(s.usage.tool_calls, 0);
    }

    #[test]
    fn compaction_fallback_summarizes_requests_tools_and_replies() {
        let messages = vec![
            json!({"role": "user", "content": "Fix the parser bug"}),
            json!({"role": "assistant", "content": null, "tool_calls": [
                {"id": "c1", "type": "function", "function": {"name": "read_file", "arguments": "{}"}}
            ]}),
            json!({"role": "tool", "tool_call_id": "c1", "content": "file contents"}),
            json!({"role": "assistant", "content": "Fixed the parser and added a test."}),
        ];
        let transcript = transcript_for_compaction(&messages);
        assert!(transcript.contains("user: Fix the parser bug"));
        assert!(transcript.contains("tool(c1): file contents"));
        assert!(transcript.contains("tool_calls: read_file"));
        let summary = fallback_compaction_summary(&messages, "bugs");
        assert!(summary.contains("focus: bugs"));
        assert!(summary.contains("Fix the parser bug"));
        assert!(summary.contains("Tools used: read_file"));
        assert!(summary.contains("Fixed the parser and added a test."));
    }

    #[test]
    fn history_trimming_keeps_exchanges_intact() {
        let mut s = ChatSession::default();
        s.max_history_messages = 4;
        s.messages = vec![
            json!({"role": "user", "content": "u1"}),
            json!({"role": "assistant", "content": null, "tool_calls": []}),
            json!({"role": "tool", "tool_call_id": "1", "content": "r1"}),
            json!({"role": "assistant", "content": "a1"}),
            json!({"role": "user", "content": "u2"}),
            json!({"role": "assistant", "content": "a2"}),
        ];
        s.trim_history();
        assert_eq!(s.messages.len(), 2);
        assert_eq!(s.messages[0]["role"], "user");
        assert_eq!(s.messages[0]["content"], "u2");
    }
}
