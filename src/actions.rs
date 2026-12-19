//! Runs computer-toolset actions (the same 17 members Claude's `computer_toolset_20260801`
//! uses), shared by the built-in agent loop and the MCP server.

use crate::capture::{Frame, Rect, Screen};
use crate::config::Config;
use crate::imaging::{self, Geometry, Shot};
use crate::input::{self, Button, Input};
use crate::uia;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Every member of the computer toolset.
pub const MEMBERS: [&str; 17] = [
    "screenshot",
    "zoom",
    "left_click",
    "right_click",
    "middle_click",
    "double_click",
    "triple_click",
    "left_click_drag",
    "mouse_move",
    "left_mouse_down",
    "left_mouse_up",
    "cursor_position",
    "scroll",
    "type",
    "key",
    "hold_key",
    "wait",
];

pub struct Outcome {
    pub text: String,
    pub image: Option<Shot>,
}

impl Outcome {
    fn ok() -> Outcome {
        Outcome {
            text: "OK".into(),
            image: None,
        }
    }
    fn text(t: impl Into<String>) -> Outcome {
        Outcome {
            text: t.into(),
            image: None,
        }
    }
}

pub struct Executor {
    pub screen: Arc<Screen>,
    pub input: Arc<Input>,
    pub cfg: Config,
    last_action: Mutex<Option<Instant>>,
    geometry: Mutex<Option<Geometry>>,
    /// Refuse to type into password fields (UI Automation check).
    pub guard_passwords: bool,
}

impl Executor {
    pub fn new(screen: Arc<Screen>, input: Arc<Input>, cfg: Config) -> Executor {
        Executor {
            screen,
            input,
            cfg,
            last_action: Mutex::new(None),
            geometry: Mutex::new(None),
            guard_passwords: true,
        }
    }

    /// The current mapping between Claude's image space and the screen.
    pub fn geometry(&self) -> Result<Geometry> {
        let frame = self.frame()?;
        let origin = self.screen.origin();
        let mut g = self.geometry.lock().unwrap();
        let fresh = Geometry::new(frame.width, frame.height, self.cfg.image_max_edge, origin);
        if g.map(|old| old != fresh).unwrap_or(true) {
            *g = Some(fresh);
        }
        Ok(fresh)
    }

    fn frame(&self) -> Result<Frame> {
        self.screen
            .latest()
            .or_else(|| self.screen.wait_first(Duration::from_secs(3)))
            .ok_or_else(|| {
                anyhow!(
                    "no screen frame yet ({})",
                    self.screen
                        .error()
                        .unwrap_or_else(|| self.screen.backend().into())
                )
            })
    }

    fn touched(&self) {
        *self.last_action.lock().unwrap() = Some(Instant::now());
    }

    /// The latest frame once the screen has settled after our last action.
    pub fn settled_frame(&self) -> Result<Frame> {
        let last = *self.last_action.lock().unwrap();
        if let Some(t) = last {
            if t.elapsed() < Duration::from_millis(self.cfg.settle_max_ms) {
                if let Some(f) = self.screen.wait_settled(
                    t,
                    Duration::from_millis(self.cfg.settle_quiet_ms),
                    Duration::from_millis(self.cfg.settle_max_ms),
                ) {
                    return Ok(f);
                }
            }
        }
        self.frame()
    }

    pub fn screenshot(&self) -> Result<Shot> {
        let f = self.settled_frame()?;
        let g = self.geometry()?;
        Ok(imaging::full_shot(&f, &g, self.cfg.jpeg_quality))
    }

    pub fn zoom(&self, region: Rect) -> Result<Shot> {
        let f = self.settled_frame()?;
        let g = self.geometry()?;
        Ok(imaging::zoom_shot(&f, &g, region, self.cfg.jpeg_quality))
    }

    fn point(&self, v: &Value, field: &str) -> Result<(i32, i32)> {
        let arr = v
            .get(field)
            .and_then(|c| c.as_array())
            .ok_or_else(|| anyhow!("{field} must be [x, y]"))?;
        if arr.len() != 2 {
            bail!("{field} must be [x, y]");
        }
        let x = arr[0]
            .as_f64()
            .ok_or_else(|| anyhow!("{field}[0] must be a number"))?;
        let y = arr[1]
            .as_f64()
            .ok_or_else(|| anyhow!("{field}[1] must be a number"))?;
        let g = self.geometry()?;
        if x < 0.0 || y < 0.0 || x >= g.image_w as f64 + 1.0 || y >= g.image_h as f64 + 1.0 {
            bail!(
                "{field} [{x}, {y}] is outside the {}x{} screenshot",
                g.image_w,
                g.image_h
            );
        }
        Ok(g.to_screen(x, y))
    }

    fn opt_point(&self, v: &Value, field: &str) -> Result<Option<(i32, i32)>> {
        match v.get(field) {
            None | Some(Value::Null) => Ok(None),
            Some(_) => self.point(v, field).map(Some),
        }
    }

    fn str_field<'a>(v: &'a Value, field: &str) -> Result<&'a str> {
        v.get(field)
            .and_then(|t| t.as_str())
            .ok_or_else(|| anyhow!("{field} (string) is required"))
    }

    /// Run one member action. `input` is the member's own fields (no `action` key needed).
    pub fn run(&self, name: &str, v: &Value) -> Result<Outcome> {
        input::check()?;
        match name {
            "screenshot" => Ok(Outcome {
                text: String::new(),
                image: Some(self.screenshot()?),
            }),
            "zoom" => {
                let r = v
                    .get("region")
                    .and_then(|r| r.as_array())
                    .ok_or_else(|| anyhow!("region must be [x0, y0, x1, y1]"))?;
                let n: Vec<i32> = r
                    .iter()
                    .filter_map(|x| x.as_f64())
                    .map(|x| x.round() as i32)
                    .collect();
                if n.len() != 4 {
                    bail!("region must be [x0, y0, x1, y1]");
                }
                Ok(Outcome {
                    text: String::new(),
                    image: Some(self.zoom(Rect::from_corners(n[0], n[1], n[2], n[3]))?),
                })
            }
            "left_click" | "right_click" | "middle_click" | "double_click" | "triple_click" => {
                let mods = input::parse_modifiers(v.get("text").and_then(|t| t.as_str()))?;
                if let Some((x, y)) = self.opt_point(v, "coordinate")? {
                    self.input.move_to(x, y)?;
                }
                let (b, n) = match name {
                    "right_click" => (Button::Right, 1),
                    "middle_click" => (Button::Middle, 1),
                    "double_click" => (Button::Left, 2),
                    "triple_click" => (Button::Left, 3),
                    _ => (Button::Left, 1),
                };
                self.input.click(b, n, &mods)?;
                self.touched();
                Ok(Outcome::ok())
            }
            "left_click_drag" => {
                let from = self.point(v, "start_coordinate")?;
                let to = self.point(v, "coordinate")?;
                let mods = input::parse_modifiers(v.get("text").and_then(|t| t.as_str()))?;
                self.input.drag(from, to, &mods)?;
                self.touched();
                Ok(Outcome::ok())
            }
            "mouse_move" => {
                let (x, y) = self.point(v, "coordinate")?;
                self.input.move_to(x, y)?;
                self.touched();
                Ok(Outcome::ok())
            }
            "left_mouse_down" => {
                self.input.button(Button::Left, true)?;
                self.touched();
                Ok(Outcome::ok())
            }
            "left_mouse_up" => {
                self.input.button(Button::Left, false)?;
                self.touched();
                Ok(Outcome::ok())
            }
            "cursor_position" => {
                let (x, y) =
                    input::cursor_pos().ok_or_else(|| anyhow!("cursor position unavailable"))?;
                let (ix, iy) = self.geometry()?.to_image(x, y);
                Ok(Outcome::text(format!("X={ix}, Y={iy}")))
            }
            "scroll" => {
                let dir = Self::str_field(v, "scroll_direction")?;
                let amount = v.get("scroll_amount").and_then(|a| a.as_u64()).unwrap_or(3) as u32;
                let mods = input::parse_modifiers(v.get("text").and_then(|t| t.as_str()))?;
                if let Some((x, y)) = self.opt_point(v, "coordinate")? {
                    self.input.move_to(x, y)?;
                }
                self.input.scroll(dir, amount, &mods)?;
                self.touched();
                Ok(Outcome::ok())
            }
            "type" => {
                let text = Self::str_field(v, "text")?;
                if self.guard_passwords
                    && !self.input.dry_run
                    && uia::focused_is_password() == Some(true)
                {
                    bail!("refused: keyboard focus is in a password field. SkyClaude never types passwords; ask the user to type it themselves.");
                }
                self.input.type_text(text)?;
                self.touched();
                Ok(Outcome::ok())
            }
            "key" => {
                let text = Self::str_field(v, "text")?;
                let repeat = v.get("repeat").and_then(|r| r.as_u64()).unwrap_or(1) as u32;
                self.input.press_combo(text, repeat)?;
                self.touched();
                Ok(Outcome::ok())
            }
            "hold_key" => {
                let text = Self::str_field(v, "text")?;
                let secs = v
                    .get("duration")
                    .and_then(|d| d.as_f64())
                    .context("duration (seconds) is required")?;
                self.input.hold_combo(text, secs)?;
                self.touched();
                Ok(Outcome::ok())
            }
            "wait" => {
                let secs = v.get("duration").and_then(|d| d.as_f64()).unwrap_or(1.0);
                input::sleep_checked(Duration::from_secs_f64(secs.clamp(0.0, 300.0)))?;
                Ok(Outcome::ok())
            }
            other => bail!(
                "unknown action {other:?}; expected one of: {}",
                MEMBERS.join(", ")
            ),
        }
    }

    /// Text list of on-screen controls, with click points in screenshot coordinates.
    pub fn ui_elements(&self, max: usize) -> Result<String> {
        let g = self.geometry()?;
        let els = uia::elements(max)?;
        let mut out = format!("Foreground window: \"{}\"\n", uia::foreground_title());
        if let Some(f) = uia::focused_summary() {
            out.push_str(&format!("Keyboard focus: {f}\n"));
        }
        if els.is_empty() {
            out.push_str(
                "No named controls found (the app may draw its own UI; use the screenshot).\n",
            );
        }
        for (i, e) in els.iter().enumerate() {
            let (cx, cy) = e.center();
            let (ix, iy) = g.to_image(cx, cy);
            if ix < 0 || iy < 0 || ix >= g.image_w as i32 || iy >= g.image_h as i32 {
                continue;
            }
            out.push_str(&format!(
                "[{i}] {} \"{}\" at ({ix}, {iy}){}\n",
                e.kind,
                input::truncate(&e.name, 80),
                if e.enabled { "" } else { " (disabled)" }
            ));
        }
        Ok(out)
    }
}

/// Short human-readable description of an action, for logs and the overlay.
pub fn describe(name: &str, v: &Value) -> String {
    let pt = |f: &str| {
        v.get(f).and_then(|c| c.as_array()).map(|a| {
            format!(
                "({}, {})",
                a.first().and_then(|x| x.as_f64()).unwrap_or(0.0),
                a.get(1).and_then(|x| x.as_f64()).unwrap_or(0.0)
            )
        })
    };
    match name {
        "type" => format!(
            "type \"{}\"",
            input::truncate(v.get("text").and_then(|t| t.as_str()).unwrap_or(""), 40)
        ),
        "key" | "hold_key" => format!(
            "{name} {}",
            v.get("text").and_then(|t| t.as_str()).unwrap_or("")
        ),
        "scroll" => format!(
            "scroll {} {}{}",
            v.get("scroll_direction")
                .and_then(|t| t.as_str())
                .unwrap_or("?"),
            v.get("scroll_amount").and_then(|t| t.as_u64()).unwrap_or(3),
            pt("coordinate")
                .map(|p| format!(" at {p}"))
                .unwrap_or_default()
        ),
        "left_click_drag" => format!(
            "drag {} → {}",
            pt("start_coordinate").unwrap_or_default(),
            pt("coordinate").unwrap_or_default()
        ),
        "wait" => format!(
            "wait {}s",
            v.get("duration").and_then(|t| t.as_f64()).unwrap_or(1.0)
        ),
        _ => match pt("coordinate") {
            Some(p) => format!("{} {p}", name.replace('_', " ")),
            None => name.replace('_', " "),
        },
    }
}

/// Is this a member that changes nothing on screen?
pub fn is_observation(name: &str) -> bool {
    matches!(name, "screenshot" | "zoom" | "cursor_position")
}

pub fn shot_json(shot: &Shot) -> Value {
    json!({"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": shot.base64()}})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exec() -> (Executor, std::sync::MutexGuard<'static, ()>) {
        let g = input::test_lock();
        input::reset_kill();
        let frame = Frame::from_bgra(1920, 1080, vec![90; 1920 * 1080 * 4]);
        let cfg = Config {
            settle_max_ms: 200,
            image_max_edge: 1280,
            ..Default::default()
        };
        (
            Executor::new(Screen::fixed(frame), Arc::new(Input::new(true)), cfg),
            g,
        )
    }

    #[test]
    fn every_member_is_handled() {
        let (e, _g) = exec();
        let inputs: Vec<(&str, Value)> = vec![
            ("screenshot", json!({})),
            ("zoom", json!({"region": [0, 0, 200, 100]})),
            (
                "left_click",
                json!({"coordinate": [640, 360], "text": "shift"}),
            ),
            ("right_click", json!({})),
            ("middle_click", json!({"coordinate": [1, 1]})),
            ("double_click", json!({"coordinate": [10, 10]})),
            ("triple_click", json!({"coordinate": [10, 10]})),
            (
                "left_click_drag",
                json!({"start_coordinate": [10, 10], "coordinate": [100, 100]}),
            ),
            ("mouse_move", json!({"coordinate": [5, 5]})),
            ("left_mouse_down", json!({})),
            ("left_mouse_up", json!({})),
            ("cursor_position", json!({})),
            (
                "scroll",
                json!({"scroll_direction": "down", "scroll_amount": 2}),
            ),
            ("type", json!({"text": "hello"})),
            ("key", json!({"text": "ctrl+s", "repeat": 1})),
            ("hold_key", json!({"text": "shift", "duration": 0.01})),
            ("wait", json!({"duration": 0.01})),
        ];
        assert_eq!(inputs.len(), MEMBERS.len());
        for (name, v) in inputs {
            let out = e
                .run(name, &v)
                .unwrap_or_else(|err| panic!("{name}: {err}"));
            if name == "screenshot" || name == "zoom" {
                let img = out.image.expect("image");
                assert_eq!(&img.jpeg[..2], &[0xFF, 0xD8]);
            }
        }
        let g = e.geometry().unwrap();
        assert_eq!((g.image_w, g.image_h), (1280, 720));
        // The click at (640, 360) in image space landed mid-screen.
        assert!(e.input.take_log().iter().any(|l| l == "move 960,540"));
    }

    #[test]
    fn bad_inputs_are_errors_not_panics() {
        let (e, _g) = exec();
        assert!(e
            .run("left_click", &json!({"coordinate": [5000, 10]}))
            .is_err());
        assert!(e.run("left_click", &json!({"coordinate": "nope"})).is_err());
        assert!(e
            .run("scroll", &json!({"scroll_direction": "sideways"}))
            .is_err());
        assert!(e.run("type", &json!({})).is_err());
        assert!(e.run("key", &json!({"text": "notakey"})).is_err());
        assert!(e.run("zoom", &json!({"region": [1, 2]})).is_err());
        assert!(e.run("teleport", &json!({})).is_err());
    }

    #[test]
    fn kill_switch_stops_actions() {
        let (e, _g) = exec();
        input::kill();
        assert!(e.run("left_click", &json!({})).is_err());
        input::reset_kill();
        assert!(e.run("left_click", &json!({})).is_ok());
    }

    #[test]
    fn describes_actions() {
        assert_eq!(
            describe("left_click", &json!({"coordinate": [3, 4]})),
            "left click (3, 4)"
        );
        assert_eq!(describe("type", &json!({"text": "hi"})), "type \"hi\"");
        assert_eq!(describe("key", &json!({"text": "Return"})), "key Return");
    }
}
