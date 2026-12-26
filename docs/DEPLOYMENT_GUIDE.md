# Deployment Guide

## 1. Build

Prerequisites: Rust toolchain (workspace tested with Rust 1.95/Cargo), Linux build libraries for `eframe` X11/Wayland/GL when building default UI feature, and optional runtime tools (`git`, Ollama or another configured provider, optional desktop-control connector).

```bash
cd <repo>
cargo metadata --no-deps --format-version 1
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo test --workspace
cargo test --no-default-features
cargo clippy --workspace --all-targets
cargo build --release
```

- Default feature `ui` builds desktop UI; `--no-default-features` builds headless CLI/MCP without eframe.
- Candidate binaries remain in `target/release/` (`harness`, `mcp-ide`, `harness-ui`). **Do not install over production without explicit release authorization.**

## 2. Local standalone deployment (verified mode)

1. Run candidate directly: `target/release/harness --config <config.json> --workspace <dir>` or `harness-ui`.
2. Configure provider: set `HARNESS_BASE_URL`, `HARNESS_API_KEY` and `HARNESS_MODEL` for any OpenAI-compatible endpoint, or config `harness.base_url`/`model`. With no endpoint configured, Harness probes local Ollama at `127.0.0.1:11434/11435/11436` (`/v1`).
3. Data directory defaults under config; stores sessions, checkpoints, audit, hooks trust, plugin/etc. state. Back up `<data_dir>` as needed; checkpoints are bounded and not full-volume backups.
4. Desktop launcher: existing installation used `scripts/install.sh`/`harness install`; only run after release approval and backup.

## 3. Enterprise self-hosted (partial foundation)

- HTTP server: `harness serve-http --addr 127.0.0.1:8788`; exposes MCP at `POST /mcp`, health at `GET /health`, and the universal gateway at `GET /v1/models` and `POST /v1/chat/completions` (non-streaming). Configure `http_token` / `HARNESS_HTTP_TOKEN` to require `Authorization: Bearer`. Bind to localhost or place behind a TLS reverse proxy; the native server does not terminate TLS itself and refuses non-loopback binding without a token.
- Run one Harness process per workspace/data dir; cross-process concurrent writes to the same JSON data dir are not coordinated by file locks yet.
- SSO/SCIM/RBAC/tenancy/central audit export are **not implemented** in this candidate; do not position as compliance-certified enterprise deployment without additional services.

## 4. Hybrid / cloud provider deployment

- Point to any OpenAI-compatible endpoint via config/env; keys stay in config/process memory and are redacted in config output. Provider isolation keeps credentials per origin when switching providers.
- Data residency/cost routing/canary evaluation are future model-gateway features; currently one active endpoint/model per invocation.

## 5. Air-gapped deployment

- Preinstall binaries/dependencies, local model server/model weights, and any local speech engine later; disable optional connectors that require network access or point them at local endpoints.
- No automatic signed update channel/offline bundle exists yet; copy built candidate artifacts and verify SHA-256 manually.

## 6. Post-deploy validation

Run `harness doctor --json`, direct `read_file` check under `readOnly` (must deny writes), MCP initialize/tools call, checkpoint/rollback smoke in disposable workspace, and `/hooks` trust diagnostics. Confirm audit file is 0600 and checkpoints dir 0700.
