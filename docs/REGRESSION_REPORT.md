# Regression report: milestone 2

All gates pass: formatting, build, 216 Rust tests (197 without the desktop feature), clippy without errors (style warnings remain), 42 external checks.

Existing test changed: one label assertion expected a two-request turn to call its 6 total output tokens "final output". That was defect UI-12, so it now expects "total output". Two test fixtures gained the new optional usage field.

---

# Previous milestone

# Regression report

| Gate | Result |
|---|---|
| `cargo fmt --check`, `cargo check --all-targets` | PASS |
| `cargo test --workspace` | PASS: 203 (187 existing, 16 new) |
| `cargo test --no-default-features` | PASS: 188 |
| `cargo clippy --workspace --all-targets` | PASS: 0 errors, style warnings remain |
| `cargo build --release` | PASS |
| Original `harness_check.py` | PASS: 16/16 |
| Original `edges.py` | PASS: 26/26, five runs |

`harness_extended.py` was not run in this phase. No existing assertion was changed. `CheckpointStore::create` has a new parameter, so its unit-test calls were updated.
