# Dashboard contributor notes

- Keep business/state invariants in `src/domain.rs`, OpenTelemetry decoding in `src/telemetry.rs`, and HTTP handlers in `src/web.rs`.
- Do not capture or expose prompts/tool output by default; keep the server bound to localhost.
- Run `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets --all-features -- -D warnings`, and `cargo test --locked --all-features`.
