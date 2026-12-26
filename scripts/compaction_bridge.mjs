// Versioned local adapter used by Harness's Rust ContextManager to run the
// optional Node.js compaction bridge through its public package APIs. The
// bridge can target any OpenAI-compatible provider; it is not tied to one model
// vendor. Harness retains ownership of sessions, permissions, tool execution,
// persistence and request validation. This helper performs one bounded
// compaction request against a private temporary session store and returns
// validated summary metadata to the parent process.
import http from 'node:http';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const PROTOCOL = 'harness-compaction-bridge/v1';

function fail(code, message, actionable, extra = {}) {
  return {
    protocol: PROTOCOL,
    request_id: currentRequestId,
    ok: false,
    error: { code, message, actionable, ...extra },
  };
}

const WRAPPER_COMPACTION_CODES = new Set([
  'summary',
  'busy',
  'changed',
  'commit',
  'persistence',
  'cancelled',
]);

function collectErrorChain(error) {
  const out = [];
  const seen = new Set();
  const visit = (value, depth = 0) => {
    if (!value || depth > 8) return;
    if (typeof value === 'object') {
      if (seen.has(value)) return;
      seen.add(value);
    }
    if (typeof value !== 'object' && typeof value !== 'function' && typeof value !== 'string') {
      return;
    }
    out.push(value);
    if (typeof value === 'object') {
      if (value.cause !== undefined && value.cause !== null) visit(value.cause, depth + 1);
      if (Array.isArray(value.errors)) {
        for (const member of value.errors) visit(member, depth + 1);
      }
      if (value.handler && value.handler !== value) visit(value.handler, depth + 1);
    }
  };
  visit(error);
  return out;
}

function renderErrorChain(error) {
  const chain = collectErrorChain(error);
  const parts = [];
  for (const item of chain) {
    let message = '';
    if (typeof item === 'string') message = item;
    else if (item && typeof item.message === 'string') message = item.message || item.name || '';
    else if (item && typeof item === 'object') message = String(item);
    message = (message || '').trim();
    if (message && !parts.includes(message)) parts.push(message);
  }
  return parts.join(': ');
}

function statusOf(error) {
  for (const item of collectErrorChain(error)) {
    if (!item || typeof item !== 'object') continue;
    const candidates = [item.status, item.statusCode, item.failure?.status, item.response?.status];
    for (const candidate of candidates) {
      if (Number.isInteger(candidate) && candidate >= 100 && candidate <= 599) return candidate;
    }
  }
  return undefined;
}

function classifyBridgeError(error) {
  const chain = collectErrorChain(error);
  const outer = chain[0];
  const outerCode = outer && typeof outer === 'object' && typeof outer.code === 'string' ? outer.code : '';
  const outerMessage = outer && typeof outer === 'object' && typeof outer.message === 'string'
    ? outer.message
    : (typeof outer === 'string' ? outer : String(outer || ''));
  // Prefer the underlying provider/LLM failure over the bridge's manual-compaction
  // wrapper ("manual compaction could not produce a smaller summary") so the
  // real endpoint error and code reach Harness unchanged.
  const provider = chain.find((item) =>
    item && typeof item === 'object'
    && typeof item.code === 'string' && item.code.length > 0
    && !WRAPPER_COMPACTION_CODES.has(item.code)
  );
  const status = statusOf(error);
  const causeCode = provider?.code || '';
  const causeMessage = provider?.message || '';
  const code = provider?.code || outerCode || 'BRIDGE_COMPACTION_FAILED';
  const message = provider ? provider.message : renderErrorChain(error);
  const context = provider && outerMessage && provider.message !== outerMessage ? outerMessage : '';
  return {
    code,
    message: message || outerMessage || 'Compaction bridge failed',
    context,
    cause_code: causeCode,
    cause_message: causeMessage,
    status,
    cause_chain: renderErrorChain(error),
  };
}

function actionableFor(details) {
  const code = String(details.code || '').toUpperCase();
  const message = String(details.message || '').toLowerCase();
  if (code === 'AUTH' || code.includes('AUTHENTICATION') || code === 'INVALID_CREDENTIAL'
      || code.includes('API_KEY') || code === 'MISSING_PROVIDER_CREDENTIAL'
      || message.includes('incorrect api key') || message.includes('invalid api key')
      || message.includes('unauthorized')) {
    return 'Check the configured Harness provider API key, account permissions and base URL, then retry compaction.';
  }
  if (code === 'TIMEOUT' || code.includes('TIMEOUT') || message.includes('timed out') || message.includes('timeout')) {
    return 'The configured model endpoint timed out during summarization; check endpoint load/latency or raise harness.request_timeout_secs, then retry.';
  }
  if (code === 'TRANSPORT' || code.includes('CONNECT') || code.includes('ECONN') || code.includes('NETWORK')
      || message.includes('connection refused') || message.includes('fetch failed') || message.includes('error sending request')) {
    return 'Could not connect to the configured Harness provider endpoint; verify base_url/network, or select compaction_backend "native" / "auto".';
  }
  if (code === 'CONTEXT_WINDOW_EXCEEDED' || code.includes('CONTEXT') || message.includes('context length')
      || message.includes('context window') || message.includes('too many tokens')) {
    return 'The summarization request exceeded the configured model context window; raise harness.context_window_tokens or reduce the conversation range, then retry.';
  }
  if (code === 'summary' || code.includes('SUMMAR')) {
    return 'The provider did not produce a smaller valid summary; the previous projection is preserved. Retry, reduce the compacted range, or select compaction_backend "native".';
  }
  return 'Check the configured Harness provider endpoint/model and the installed @deepseek-ai packages, or select compaction_backend "native" / "auto".';
}

let currentRequestId = null;

async function readStdin() {
  let body = '';
  for await (const chunk of process.stdin) body += chunk;
  return body;
}

function packageResolver(rootInput) {
  const candidates = [];
  const raw = resolve(rootInput || '');
  candidates.push(raw);
  candidates.push(join(raw, '@deepseek-ai'));
  candidates.push(join(raw, 'node_modules', '@deepseek-ai'));
  const scope = candidates.find((candidate) =>
    existsSync(join(candidate, 'dsh-compaction-basic', 'package.json')) &&
    existsSync(join(candidate, 'dsh-llm', 'package.json')) &&
    existsSync(join(candidate, 'dsh-session-store', 'package.json'))
  );
  if (!scope) {
    throw Object.assign(new Error(`compaction bridge packages were not found under ${raw}`), {
      code: 'BRIDGE_PACKAGES_NOT_FOUND',
      actionable: 'Install @deepseek-ai/dsh-compaction-basic (observed v0.3.0-rc.4) and set harness.node_bridge_root or HARNESS_NODE_BRIDGE_ROOT to the node_modules/@deepseek-ai directory; or set compaction_backend to "native".',
    });
  }
  return scope;
}

async function importPkg(scope, name) {
  const entry = join(scope, name, 'lib', 'index.js');
  if (!existsSync(entry)) {
    throw Object.assign(new Error(`package ${name} is missing lib/index.js`), {
      code: 'BRIDGE_PACKAGE_INCOMPLETE',
      actionable: `Reinstall @deepseek-ai packages under ${scope}.`,
    });
  }
  return await import(pathToFileURL(entry).href);
}

function textOfContent(content) {
  if (typeof content === 'string') return content;
  if (Array.isArray(content)) {
    const parts = [];
    for (const part of content) {
      if (typeof part === 'string') parts.push(part);
      else if (part && typeof part === 'object') {
        if (typeof part.text === 'string') parts.push(part.text);
        else if (part.type === 'image_url' || part.type === 'image') parts.push('[image data omitted from compaction input]');
        else parts.push(JSON.stringify(part));
      }
    }
    return parts.join('\n');
  }
  if (content === null || content === undefined) return '';
  return JSON.stringify(content);
}

function messageText(message) {
  const role = String(message.role || 'user');
  let text = textOfContent(message.content);
  if (message.tool_calls && Array.isArray(message.tool_calls)) {
    const calls = message.tool_calls.map((call) => call?.function?.name || call?.name || 'tool').join(', ');
    if (calls) text += `\n[tool_calls: ${calls}]`;
  }
  if (role === 'tool') {
    const id = message.tool_call_id || 'tool';
    text = `[tool_result id=${id}]\n${text}`;
  } else if (role === 'system') {
    text = `[system note]\n${text}`;
  }
  return text || '(empty message)';
}

function extractSummary(result) {
  const summary = result && result.summary;
  if (typeof summary === 'string') return summary.trim();
  if (Array.isArray(summary)) {
    return summary.map((part) => {
      if (typeof part === 'string') return part;
      if (part && typeof part.text === 'string') return part.text;
      return '';
    }).join('').trim();
  }
  return '';
}

async function main() {
  const raw = await readStdin();
  let request;
  try {
    request = JSON.parse(raw);
  } catch (error) {
    process.stdout.write(JSON.stringify(fail('INVALID_REQUEST_JSON', `request was not valid JSON: ${error.message}`, 'Fix the Harness helper invocation.')));
    return;
  }
  currentRequestId = typeof request.request_id === 'string' ? request.request_id : null;
  if (!currentRequestId || request.protocol !== PROTOCOL) {
    process.stdout.write(JSON.stringify(fail('UNSUPPORTED_PROTOCOL', 'missing request_id or unsupported helper protocol', `Use protocol ${PROTOCOL}.`)));
    return;
  }
  if (!request.model || typeof request.model !== 'string') {
    process.stdout.write(JSON.stringify(fail('MISSING_MODEL', 'compaction request did not include the configured model', 'Configure harness.model before compacting.')));
    return;
  }
  if (!request.base_url || typeof request.base_url !== 'string') {
    process.stdout.write(JSON.stringify(fail('MISSING_PROVIDER', 'compaction request did not include the configured OpenAI-compatible base URL', 'Configure harness.base_url before compacting.')));
    return;
  }
  if (!Array.isArray(request.messages) || request.messages.length === 0) {
    process.stdout.write(JSON.stringify(fail('EMPTY_INPUT', 'no committed messages were supplied for compaction', 'Nothing can be compacted.')));
    return;
  }

  const scope = packageResolver(request.node_bridge_root);
  const [
    { Context },
    LlmRuntime,
    PiAi,
    Jsonl,
    Persisted,
    SessionStore,
    SessionProjection,
    TokenMeter,
    BasicCompaction,
  ] = await Promise.all([
    importPkg(scope, 'cordis').then((m) => m),
    importPkg(scope, 'dsh-llm').then((m) => m.default ?? m),
    importPkg(scope, 'dsh-llm-pi-ai'),
    importPkg(scope, 'dsh-session-persistence-jsonl'),
    importPkg(scope, 'dsh-session-data-persisted').then((m) => m.default ?? m),
    importPkg(scope, 'dsh-session-store').then((m) => m.default ?? m),
    importPkg(scope, 'dsh-session-projection').then((m) => m.default ?? m),
    importPkg(scope, 'dsh-token-meter').then((m) => m.default ?? m),
    importPkg(scope, 'dsh-compaction-basic').then((m) => m.default ?? m),
  ]);
  const llm = await importPkg(scope, 'dsh-llm');
  const sessionPkg = await importPkg(scope, 'dsh-session');
  const createUserMessage = llm.createUserMessage;
  const createAssistantMessage = llm.createAssistantMessage;
  const buildSessionHeader = sessionPkg.buildSessionHeader;
  const pkgVersion = JSON.parse(readFileSync(join(scope, 'dsh-compaction-basic', 'package.json'), 'utf8')).version;

  // The provider endpoint and model come exclusively from Harness's configured
  // provider. The helper never selects a cloud fallback or reads ambient keys.
  const apiKeyRef = 'HARNESS_BRIDGE_PROVIDER_KEY';
  const keyVal = process.env[apiKeyRef];
  if (!keyVal) {
    process.stdout.write(JSON.stringify(fail('MISSING_PROVIDER_CREDENTIAL', 'configured provider credential was not supplied to the helper', 'Configure the existing provider API key in Harness (local endpoints receive a placeholder credential).')));
    return;
  }

  const root = mkdtempSync(join(tmpdir(), 'harness-bridge-compact-'));
  const ctx = new Context();
  let detach = null;
  try {
    const models = [{ id: request.model, name: request.model, contextWindow: Number(request.context_window_tokens) || 128000 }];
    await ctx.plugin(LlmRuntime);
    await ctx.plugin(PiAi, {
      providers: {
        harness: {
          api: 'openai-completions',
          baseURL: request.base_url,
          apiKeyEnv: apiKeyRef,
          models,
        },
      },
    });
    await ctx.plugin(Jsonl, { root, compression: 'none' });
    await ctx.plugin(Persisted);
    await ctx.plugin(SessionStore);
    await ctx.plugin(SessionProjection);
    await ctx.plugin(TokenMeter);
    await ctx.plugin(BasicCompaction, {
      auto: false,
      thresholdRatio: Number(request.threshold_ratio) || 0.8,
      headroomTokens: Number(request.headroom_tokens) || 128,
      maxTokens: Number(request.max_tokens) || 256,
    });

    const sessionId = `harness-compact-${currentRequestId}`;
    const data = await ctx.sessionData.create(buildSessionHeader(sessionId));
    const session = ctx.sessions.prepare(data, { mode: 'create' });
    await data.flush();
    detach = ctx.sessions.enter(session);
    ctx.sessions.announce(session);

    let assistantTexts = 0;
    let priorCheckpoint = '';
    for (let i = 0; i < request.messages.length; i++) {
      const msg = request.messages[i] || {};
      const role = String(msg.role || 'user');
      const text = messageText(msg);
      if (role === 'assistant') assistantTexts++;
      if (role === 'system' || msg.source === 'compaction') priorCheckpoint = text;
      const turn = i;
      session.append('turn/start', { turn });
      session.append('step/start', { turn, step: 0 });
      if (role === 'assistant') {
        const assistant = createAssistantMessage({
          content: [{ type: 'text', text }],
          source: { provider: 'harness', model: request.model },
        });
        session.append('assistant/message', { turn, step: 0, message: assistant, stream: [] }, { surfaceOp: 'append' });
      } else {
        const user = createUserMessage({ content: [{ type: 'text', text }], source: { kind: 'user' } });
        session.append('user/message', user, { surfaceOp: 'append' });
      }
      session.append('step/end', { turn, step: 0 });
      session.append('turn/end', { turn, reason: { kind: 'completed' } });
    }

    // `compactNow` always retains the newest surface node verbatim. Append a
    // tiny boundary node after the supplied messages so every supplied message
    // is inside the bridge's selected compactable range and included in its summary.
    const boundaryTurn = request.messages.length;
    session.append('turn/start', { turn: boundaryTurn });
    session.append('step/start', { turn: boundaryTurn, step: 0 });
    const boundaryAssistant = createAssistantMessage({
      content: [{ type: 'text', text: '(compaction boundary)' }],
      source: { provider: 'harness', model: request.model },
    });
    session.append('assistant/message', { turn: boundaryTurn, step: 0, message: boundaryAssistant, stream: [] }, { surfaceOp: 'append' });
    session.append('step/end', { turn: boundaryTurn, step: 0 });
    session.append('turn/end', { turn: boundaryTurn, reason: { kind: 'completed' } });

    // the bridge's summarizer uses the latest routed request route or AgentOptions.
    // Supplying both keeps the configured Harness model/provider authoritative.
    const agent = {
      session,
      options: { provider: 'harness', model: request.model },
      runMaintenance: async (task) => {
        const controller = new AbortController();
        try {
          return await task(controller.signal);
        } finally {
          controller.abort();
        }
      },
    };
    const result = await ctx.compaction.compactNow(agent, new AbortController().signal);
    const summary = extractSummary(result);
    if (!summary || !summary.trim()) {
      throw Object.assign(new Error('Compaction bridge returned an empty summary'), {
        code: 'BRIDGE_EMPTY_SUMMARY',
        actionable: 'The configured provider returned no summary text. Check the model endpoint or select compaction_backend "native".',
      });
    }
    const response = {
      protocol: PROTOCOL,
      request_id: currentRequestId,
      ok: true,
      backend: 'node-bridge',
      package_version: pkgVersion,
      summary,
      compaction_id: result.compactionId || null,
      shadowed_range: result.shadowedRange || null,
      shadowed_seqs: result.shadowedSeqs || [],
      shadowed_token_count: result.shadowedTokenCount || 0,
      model: request.model,
      provider: 'harness',
      prior_checkpoint_seen: priorCheckpoint.length > 0,
      assistant_texts: assistantTexts,
    };
    process.stdout.write(JSON.stringify(response));
  } finally {
    try { if (detach) detach(); } catch {}
    try { await ctx.stop?.(); } catch {}
    try { rmSync(root, { recursive: true, force: true }); } catch {}
  }
}

main().catch((error) => {
  const details = classifyBridgeError(error);
  const actionable = error && error.actionable ? error.actionable : actionableFor(details);
  process.stdout.write(JSON.stringify(fail(details.code, details.message, actionable, {
    context: details.context,
    cause_code: details.cause_code,
    cause_message: details.cause_message,
    status: details.status,
    cause_chain: details.cause_chain,
  })));
  process.exitCode = 1;
});
