# Before / After Comparison

| Defect | Before (reproduced/historical) | After (verified with Rust fixtures) |
|---|---|---|
| BUG-08 concurrent session writers | 2 processes resume one session: both exit 0 and reach provider; one turn missing in export (4/5 trials; deterministic under barrier). Shared fixed-temp stores can fail rename under 10-way startup. | 2 writers preserve all 6 messages; 10 writers preserve all 22 messages; both/ten exit 0; unique IDs/operation IDs; monotonic event seq; export matches disk; 100 concurrent store transactions and desktop+CLI merge preserved; abort/finalize race yields one terminal outcome; killed process restart valid. |
| BUG-08 crash/interrupted write | Rewriting full stale snapshot non-atomically/fixed temp could lose data or fail rename. | Unique hidden temp + write/fsync/rename/dir fsync; read-back verification; orphan temp ignored; interrupted reservation survives restart; read-only failure leaves previous state intact; legacy records migrate. |
| BUG-09 truncated response (`finish_reason=length`, `PARTIAL`) | Harness reported `stop_reason=completed`, exit 0; no raw finish metadata; truncated tool calls could execute. | Exit 1, `subtype=error_output_truncated`, `outcome=output_truncated`, `stop_reason=output_truncated`, `result=PARTIAL` preserved, `termination=length_exceeded`, `provider_finish_reason=length`; partial assistant persisted; probe file for truncated tool call absent; missing finish reason/interrupted stream/content filter distinct incomplete outcomes. |
| BUG-10 empty assistant response | Empty/whitespace/null content reported completed and exit 0; missing message defaulted `{}`; non-stream `deepseek_chat` returned empty success. | Exactly one bounded retry (2 attempts); then exit 1 `error_empty_response`, `outcome=invalid_provider_response`, `stop_reason=empty_response`, empty answer, no dangling session messages; empty choices/missing message/malformed tool calls structured failures; valid tool-only/multimodal preserved. |
| BUG-01 restricted mutation | Plan/readOnly could overwrite ORIGINAL→CHANGED. | Denied before side effect (exit 2/nonzero direct; model receives denial); no file created/overwritten; audit `permission_denied`; valid reads/acceptEdits allowed. |
| BUG-02 invalid permission mode | Bogus mode allowed direct tool execution. | Parser/startup validation rejects invalid/conflicting config/env/CLI before provider/tool; exit 1, no file, 0 provider calls. |
| BUG-03 piped stdin | Piped input omitted from `-p`/`run` provider request. | Prompt + `<stdin>` block included once preserving Unicode/CRLF/no trailing newline; stdin-only raw; invalid UTF-8/oversize fails before provider; other protocols do not consume stdin. |
| BUG-04 fork JSON | Human fork notice prefixed JSON output. | JSON stdout parses as one document; stream-json all lines independently parse; fork notice only stderr; parent history unchanged. |
| BUG-05 failure exit status | Max turns, HTTP 400, malformed provider JSON and empty choices returned exit 0. | All return exit 1 with structured result/outcome subtype; new test covers HTTP 400/401/403/404/429/500/503, malformed JSON, empty choices; success still exit 0. |
| BUG-06 attachments | Missing attachment allowed request to provider with misleading success. | Preflight before provider rejects missing/unreadable/dir/symlink/binary/non-UTF-8/oversize; actionable structured/stderr error; zero provider calls; valid files ordered/deduped. |
| BUG-07 async agent_fork | Accepted async launch returned MCP `isError=true`. | `isError` absent/false, distinct job IDs, `state=running`; wait/cancel lifecycle and unknown/duplicate cancel errors verified. |
| Shared JSON store atomic writes | Fixed `.json.tmp` path caused concurrent rename ENOENT. | All writers use unique temp + fsync + rename + cleanup helper; 10 concurrent CLI startup processes complete without rename races. |

## Verification totals

- Previous phase baseline tests: 142 passing.
- This phase final suite: **158 passing, 0 failed** with default features and with `--no-default-features` (see `RELEASE_ACCEPTANCE_REPORT.md` for final command output).
- New tests this phase: **16** (14 integration tests in `tests/cli_reliability.rs` + 2 unit tests in `src/tools/harness.rs`).
