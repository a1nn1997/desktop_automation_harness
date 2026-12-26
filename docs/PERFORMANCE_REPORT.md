# Performance: conversation memory (2026-12-20)

Single runs on one machine, local fixture.

| Measurement | Before | After |
|---|---|---|
| Resume and one turn, 1,000-turn session | 0.14 s, 34 MB | 0.17 s, 46 MB |
| Resume and one turn, 5,000-turn session | 0.61 s, 130 MB | 0.76 s, 152 MB |
| Shell RSS after 100 / 400 turns | 27 / 76 MB | 42 / 70 MB |
| Compactions, 100 turns, 12k budget | 180 | 23 |

File descriptors (9) and threads (21) stayed constant. Memory still grows with conversation length because the full history is kept. Desktop RSS and heap allocations were not measured.

---

# Earlier phases

# Performance Report

## 1. Measured observations (this phase, reference host)

Measurements below are single-run engineering observations, not statistically controlled p95 benchmarks.

| Measurement | Observed | Notes |
|---|---|---|
| Full release build (`cargo build --release`, final source) | **180.83 s wall; 2,125,664 KB peak RSS (~2.03 GiB, build process)** | Includes eframe/egui + LTO; release profile `opt-level=3`, `lto=true`; measured by `/usr/bin/time` |
| Library unit test suite (`cargo test --workspace`) | ~2.6 s lib tests; total suite ~5 s excluding compile | Debug profile, 142 tests in Phase 2; current Phase 3 suite is 158 tests (~4–5 s) |
| Enterprise control tests | ~1.00 s | Includes intentional 1 s approval TTL timeout test |
| Streaming cancellation test | <2 s asserted; actual test file 0.25 s total | 5 s delayed server canceled at 150 ms |
| Release startup (`harness --version`, 10 runs) | **min 2.54 ms; median 2.97 ms; mean 3.00 ms; max 3.50 ms** | Executable invocation/version output only on reference host; not graphical UI cold start, provider discovery or model load |

## 2. Performance targets from the plan

| Target | Measurement status |
|---|---|
| Voice first partial transcript <700 ms p95 | **Unverified / blocked**: voice pipeline not implemented; no STT engine |
| Voice final transcript <1500 ms p95 | **Unverified / blocked** |
| First synthesized audio after sentence <1000 ms p95 | **Unverified / blocked**; no TTS engine |
| Interruption <250 ms p95 | **Unverified / blocked** |
| Model routing/cost/latency optimization | Not implemented; single configured provider endpoint |
| Context utilization tracking | Estimated via character heuristic; usage now persisted; not exact tokenizer-based |

## 3. Resource bounds implemented

- Piped stdin: 4 MiB cap.
- Attachments: 512 KiB/file, 2 MiB total; max checked before provider call.
- Checkpoints: 2000 files, 2 MiB/file, 32 MiB total; skipped entries reported.
- Hook output: 64 KiB per stdout/stderr; timeout default 10 s, capped 120 s; approval TTL default 120 s.
- Tool output to model/event: truncated (30k/2k char constants in `chat.rs`; 64k/4k hook caps).
- Local model tool schema budget: `LOCAL_TOOL_BUDGET_BYTES = 26_000`, max 14 extra tools.

## 4. Known bottlenecks / risks

- `refresh_review_summary` runs synchronous local `git` commands on the UI thread when called from Environment Retry/tab refresh; should move to background worker with epoch/cancellation.
- `ChatSession` mutex is held across provider streaming, serializing a session's turns (intentional consistency; limits concurrent steering).
- UI/co-work/agent task spawning has no global semaphore or queue backpressure.
- JSON session/management stores rewrite whole files; large histories/checkpoints can grow storage (checkpoint prune keeps 60 per session; no compression/encryption).
- Release binary size ~26 MB and cold release build ~3 min; debug/UI startup metrics require dedicated measurement.

## 5. Required future measurement plan

1. Add reproducible benchmark scripts for startup, time-to-first-token, tokens/sec, peak RSS/VRAM, UI frame time, queue wait, checkpoint snapshot/restore throughput.
2. Measure local Qwen3.5 4B / Ollama on reference RTX 3060 Laptop 6 GB + ~14 GiB RAM; separate CPU speech processing to preserve VRAM.
3. Run soak/load tests with bounded concurrency and resource pressure; record p50/p95/p99 under documented conditions before claiming SLOs.
