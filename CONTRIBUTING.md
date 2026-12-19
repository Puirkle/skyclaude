# Contributing to SkyClaude

Thanks for helping. A few things make reviews quick.

## Build and test

```powershell
cargo build                          # with voice (needs CMake and LLVM/libclang)
cargo build --no-default-features    # without voice
cargo test --no-default-features     # the whole suite
```

The tests never move your mouse or type: they run in dry-run mode, and the agent test talks
to a mock of the Claude API on `127.0.0.1`, so no API key or tokens are needed.

If `whisper-rs-sys` fails with size errors or "Unable to find libclang", point `LIBCLANG_PATH`
at a folder that holds `libclang.dll` (for example `C:\Program Files\LLVM\bin`).

## Layout

| File | What it does |
|---|---|
| `src/capture.rs` | DXGI desktop duplication, GDI fallback, settle and change detection |
| `src/imaging.rs` | scaling, JPEG encoding, screenshot-to-screen coordinates |
| `src/input.rs` | SendInput mouse and keyboard, key names, the stop switch |
| `src/uia.rs` | UI Automation: controls, focus, windows |
| `src/actions.rs` | runs each computer-use action |
| `src/agent.rs` | streaming Claude API loop |
| `src/mcp.rs` | MCP server over stdio |
| `src/ui.rs` | the overlay |
| `src/voice.rs` | push-to-talk with whisper.cpp |

## Pull requests

- Keep each pull request to one change, and add a test when you can.
- Run `cargo fmt` and `cargo clippy --no-default-features`.
- Anything that sends input must respect `input::check()` (the stop switch) and `dry_run`.
- Never weaken the password-field guard or the stop hotkey.

## Reporting a security problem

Please don't open a public issue. See [SECURITY.md](SECURITY.md).
