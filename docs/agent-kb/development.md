# Development

Run formatting and a fast compile check:

```sh
cargo fmt --all -- --check
cargo check -p snow_frontend_egui --no-default-features
```

The default build enables the repository's Ethernet, printer, AFP, and audio
features. Use the normal full release build before shipping:

```sh
cargo build --release
```

When extending the agent API:

1. Add a serializable core command where possible.
2. Keep parsing and socket I/O in `frontend_egui/src/agent.rs`.
3. Dispatch only from `SnowGui::poll_agent`.
4. Add a protocol example and feature-map entry here.
5. Preserve the offscreen input firewall in `main.rs` and `app.rs`.
