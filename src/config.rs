//! Settings, read from `%USERPROFILE%\.skyclaude\config.toml` (created with defaults on first run).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Claude model for the built-in agent loop.
    pub model: String,
    /// Effort: low | medium | high | xhigh | max. Low keeps each step quick.
    pub effort: String,
    /// Fast mode (Opus 5.5 only): faster output at 2x the token price.
    pub fast_mode: bool,
    /// Longest edge of the screenshots sent to Claude, in pixels.
    pub image_max_edge: u32,
    /// JPEG quality of those screenshots (1-100).
    pub jpeg_quality: u8,
    /// Capture rate of the background screen watcher.
    pub capture_fps: u32,
    /// After an action, the screen must stay still this long before it counts as settled.
    pub settle_quiet_ms: u64,
    /// Never wait longer than this for the screen to settle.
    pub settle_max_ms: u64,
    /// Attach a fresh screenshot to the last action result of every turn (saves a round trip).
    pub auto_screenshot: bool,
    /// Plan and log actions without moving the mouse or pressing keys.
    pub dry_run: bool,
    /// Hold this key to talk (voice builds only).
    pub talk_key: String,
    /// Press this combo to stop everything at once.
    pub stop_key: String,
    /// Press this combo to show the command box.
    pub focus_key: String,
    /// Whisper model file name inside `~/.skyclaude/models`.
    pub whisper_model: String,
    /// Spoken language for Whisper ("auto", "en", "th", ...).
    pub voice_language: String,
    /// API version header.
    pub anthropic_version: String,
    /// Opt into server-side refusal fallbacks.
    pub fallbacks: bool,
    /// Steps the agent may take for one instruction before it stops and asks.
    pub max_steps: u32,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            model: "claude-opus-5-5".into(),
            effort: "low".into(),
            fast_mode: false,
            image_max_edge: 1366,
            jpeg_quality: 72,
            capture_fps: 15,
            settle_quiet_ms: 140,
            settle_max_ms: 1500,
            auto_screenshot: true,
            dry_run: false,
            talk_key: "F8".into(),
            stop_key: "ctrl+alt+End".into(),
            focus_key: "ctrl+alt+Space".into(),
            whisper_model: "ggml-base.bin".into(),
            voice_language: "auto".into(),
            anthropic_version: "2026-10-21".into(),
            fallbacks: true,
            max_steps: 60,
        }
    }
}

pub fn home_dir() -> PathBuf {
    let base = std::env::var_os("SKYCLAUDE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join(".skyclaude")))
        .unwrap_or_else(|| PathBuf::from(".skyclaude"));
    let _ = std::fs::create_dir_all(&base);
    base
}

impl Config {
    pub fn path() -> PathBuf {
        home_dir().join("config.toml")
    }

    pub fn load() -> Config {
        let path = Self::path();
        match std::fs::read_to_string(&path) {
            Ok(text) => match toml::from_str::<Config>(&text) {
                Ok(c) => c.sanitized(),
                Err(e) => {
                    eprintln!(
                        "skyclaude: {} is invalid ({e}); using defaults",
                        path.display()
                    );
                    Config::default()
                }
            },
            Err(_) => {
                let c = Config::default();
                let _ = c.save();
                c
            }
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let text = toml::to_string_pretty(self).unwrap_or_default();
        std::fs::write(Self::path(), text)
    }

    pub fn sanitized(mut self) -> Config {
        self.image_max_edge = self.image_max_edge.clamp(320, 2576);
        self.jpeg_quality = self.jpeg_quality.clamp(10, 100);
        self.capture_fps = self.capture_fps.clamp(1, 60);
        self.settle_quiet_ms = self.settle_quiet_ms.clamp(30, 2000);
        self.settle_max_ms = self.settle_max_ms.clamp(100, 10_000);
        self.max_steps = self.max_steps.clamp(1, 500);
        if !["low", "medium", "high", "xhigh", "max"].contains(&self.effort.as_str()) {
            self.effort = "low".into();
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_round_trip_through_toml() {
        let c = Config::default();
        let text = toml::to_string_pretty(&c).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.model, c.model);
        assert_eq!(back.image_max_edge, c.image_max_edge);
    }

    #[test]
    fn partial_file_keeps_other_defaults() {
        let c: Config = toml::from_str("dry_run = true\neffort = \"silly\"").unwrap();
        let c = c.sanitized();
        assert!(c.dry_run);
        assert_eq!(c.effort, "low");
        assert_eq!(c.model, "claude-opus-5-5");
    }
}
