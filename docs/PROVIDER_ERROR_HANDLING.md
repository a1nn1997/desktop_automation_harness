# Provider Error Handling

## Typed termination model (`src/tools/harness.rs`)

`ProviderTermination`: `Completed`, `LengthExceeded`, `ToolCalls`, `ContentFiltered`, `Cancelled`, `Timeout`, `ProviderError`, `InterruptedStream`, `Unknown`.

Raw finish-reason aliases are normalized (`stop`/`end_turn`/`completed`, `length`/`max_tokens`/`max_output_tokens`/`token_limit`, `tool_calls`/`function_call`/`tool_use`, content filter/safety/refusal, cancel/abort, timeout/deadline, error, interrupted/incomplete/disconnected, unknown). Raw provider finish reason is preserved in `ChatResponse.finish_reason`, `AgentLoopResult.provider_finish_reason` and CLI JSON.

`TerminalOutcome` provides the unified terminal classification: Completed, PartiallyCompleted, AwaitingApproval, PermissionDenied, InvalidConfiguration, InvalidInput, ProviderError, InvalidProviderResponse, ContextExhausted, OutputTruncated, MaximumTurnsExceeded, SessionConflict, PersistenceFailure, Cancelled, TimedOut, InternalError.

## Streaming behavior

- Tracks `[DONE]`, raw finish reason, provider SSE error events, and connection/read failures.
- Cancellation still short-circuits via `tokio::select!` and returns `Ok(None)` without emitting late deltas.
- Interrupted read/provider error returns a structured response with partial content, `InterruptedStream` or `ProviderError`, and detail instead of silently losing partial output.
- Missing finish reason with `[DONE]` → `Unknown`; stream ending without finish reason or `[DONE]` / read error → `InterruptedStream`.
- Non-SSE JSON fallback is validated with the same response parser and validation rules.

## Structural validation

`parse_chat_response` rejects:
- missing or non-array `choices`; empty `choices`;
- missing/non-object assistant `message`;
- unsupported assistant content types (string, array-of-text parts, null allowed);
- non-array `tool_calls`; malformed tool-call entries missing function/name.

Tool-only responses (`content: null`, valid tool calls) and multimodal content arrays remain valid.

`validate_single_completion` is used by non-streaming single-shot callers (`harness.chat`, `deepseek_chat`, `/btw`): rejects empty/blank response, truncated `length`, content-filtered, cancelled, timeout, provider error, interrupted stream, and unknown/missing finish reasons with actionable errors.

## Agent loop behavior (`src/chat.rs`)

- **Empty response:** ordinary blank/whitespace/null response with no tool calls and Completed/Unknown/ToolCalls termination is retried at most once (two total provider attempts). Persistent empty response returns `empty_response` / `InvalidProviderResponse`, empty assistant content, no dangling messages.
- **Length/truncation:** returns `outcome=output_truncated`, `stop_reason=output_truncated`, `termination=length_exceeded`, preserves partial text, and never executes any tool calls in that response.
- **Invalid/truncated tool arguments:** all calls in that response are validated before any executes; any malformed/non-object argument rejects the response (`invalid_tool_arguments` / `InvalidProviderResponse`) with zero tool effects.
- **Content filtered / interrupted / timeout / provider error / unknown:** non-completed outcomes; partial text preserved if present; no tool call executes on non-tool termination.
- **Valid tool-only / tool_calls:** calls validated, executed once through `ToolRegistry::call`, results appended, next model step continues; normal completion remains `completed`.
- **Max steps:** existing `max_steps` → `MaximumTurnsExceeded` / `error_max_turns` exit 1.
- **Cancellation:** partial turn rolled back in memory and session reservation aborted; no subsequent tool call executes.

## Cross-adapter terminal mapping

| Condition | CLI JSON subtype | CLI exit | Outcome / stop_reason | UI | MCP/deepseek tools |
|---|---|---|---|---|---|
| Normal completion | `success` | 0 | `completed` / `completed` | Ready | success |
| Max turns | `error_max_turns` | 1 | `maximum_turns_exceeded` / `max_steps` | Info max steps | error for `deepseek_agent` |
| Length truncated | `error_output_truncated` | 1 | `output_truncated` / `output_truncated` | Error entry + partial text | `is_error`/error |
| Empty after retry | `error_empty_response` | 1 | `invalid_provider_response` / `empty_response` | Error entry | error |
| Invalid tool args/protocol | `error_invalid_response` | 1 | `invalid_provider_response` / `invalid_tool_arguments` | Error entry | error |
| Content filtered | `error_content_filtered` | 1 | `partially_completed` / `content_filtered` | Error entry | error |
| Interrupted stream | `error_interrupted_stream` | 1 | `partially_completed` / `interrupted_stream` | Error entry | error |
| Unknown/missing finish | `error_incomplete` | 1 | `partially_completed` / `unknown_termination` | Error entry | error |
| HTTP 4xx/5xx / malformed JSON | `error_during_execution` | 1 | structured error result | error | tool error |
| Cancellation | `error_cancelled` | 1 | `cancelled` / `cancelled` | Stopped by user | cancelled/error |

## Tested provider failures

- HTTP 400, 401, 403, 404, 429, 500, 503 and malformed JSON: nonzero exit with structured `is_error=true` result containing status/parse context.
- Truncated `length` response: partial `PARTIAL` preserved, exit 1, raw finish reason `length`, no tool execution.
- Missing finish reason, interrupted stream, content filter, empty/whitespace/null content, empty choices, missing message, truncated tool args, valid tool-only/multimodal parsing all covered.
