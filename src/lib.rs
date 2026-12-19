//! SkyClaude: real-time computer use for Claude on Windows.
//!
//! * [`capture`]: always-on screen watcher (DXGI desktop duplication, GDI fallback)
//! * [`actions`]: the 17 computer-toolset actions on real mouse and keyboard
//! * [`agent`]: streaming Claude API loop that acts while Claude is still writing
//! * [`mcp`]: MCP server so Claude Code and the Claude desktop app can drive the PC
//! * [`ui`]: overlay with a command box, push-to-talk and a live log

pub mod actions;
pub mod agent;
pub mod capture;
pub mod config;
pub mod hotkeys;
pub mod imaging;
pub mod input;
pub mod mcp;
pub mod ui;
pub mod uia;
pub mod voice;
