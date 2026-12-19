//! Drives the real `skyclaude mcp` binary over stdio, the way Claude Code does.
//! Runs in dry-run mode, so the mouse and keyboard are never touched.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Mcp {
    fn start() -> Mcp {
        let home = std::env::temp_dir().join(format!("skyclaude-test-{}", std::process::id()));
        let mut child = Command::new(env!("CARGO_BIN_EXE_skyclaude"))
            .args(["mcp", "--dry-run"])
            .env("SKYCLAUDE_HOME", &home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start skyclaude mcp");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Mcp {
            child,
            stdin,
            stdout,
            next_id: 1,
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        writeln!(
            self.stdin,
            "{}",
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
        )
        .unwrap();
        self.stdin.flush().unwrap();
        loop {
            let mut line = String::new();
            assert!(
                self.stdout.read_line(&mut line).unwrap() > 0,
                "server closed stdout"
            );
            let v: Value = serde_json::from_str(&line).expect("stdout carries only JSON-RPC");
            if v["id"] == json!(id) {
                return v;
            }
        }
    }

    fn notify(&mut self, method: &str) {
        writeln!(
            self.stdin,
            "{}",
            json!({"jsonrpc": "2.0", "method": method})
        )
        .unwrap();
        self.stdin.flush().unwrap();
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        self.request("tools/call", json!({"name": name, "arguments": args}))["result"].clone()
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

#[test]
fn full_session_over_stdio() {
    let mut s = Mcp::start();
    let init = s.request("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}));
    assert_eq!(init["result"]["serverInfo"]["name"], "skyclaude");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    s.notify("notifications/initialized");

    let tools = s.request("tools/list", json!({}));
    let names: Vec<String> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    for want in [
        "screen",
        "act",
        "wait_for_change",
        "ui_elements",
        "windows",
        "agent_task",
        "stop",
    ] {
        assert!(names.iter().any(|n| n == want), "missing tool {want}");
    }

    // A real screenshot of this desktop.
    let shot = s.call("screen", json!({}));
    assert_eq!(shot["isError"], false, "{shot}");
    let content = shot["content"].as_array().unwrap();
    assert!(content[0]["text"].as_str().unwrap().contains("DRY RUN"));
    let img = &content[1];
    assert_eq!(img["type"], "image");
    assert_eq!(img["mimeType"], "image/jpeg");
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(img["data"].as_str().unwrap())
        .unwrap();
    let decoded = image::load_from_memory(&bytes).expect("valid JPEG");
    assert!(decoded.width() >= 320 && decoded.width() <= 2576);
    // Not a blank frame: a desktop has more than one colour. (CI runners may show an empty
    // desktop, so only check this on a real PC.)
    if std::env::var_os("CI").is_none() {
        let rgb = decoded.to_rgb8();
        let first = rgb.get_pixel(0, 0).0;
        assert!(
            rgb.pixels().any(|p| p.0 != first),
            "screenshot is a single solid colour"
        );
    }

    // A batch of actions (dry run) returns its log and the settled screen.
    let act = s.call(
        "act",
        json!({"actions": [
            {"action": "mouse_move", "coordinate": [100, 100]},
            {"action": "left_click", "coordinate": [200, 150], "text": "ctrl"},
            {"action": "type", "text": "สวัสดี SkyClaude"},
            {"action": "key", "text": "ctrl+a"},
            {"action": "scroll", "scroll_direction": "down", "scroll_amount": 3},
            {"action": "zoom", "region": [0, 0, 400, 300]}
        ]}),
    );
    assert_eq!(act["isError"], false, "{act}");
    let log = act["content"][0]["text"].as_str().unwrap();
    assert!(log.contains("6. zoom: ok"), "{log}");
    assert!(log.contains("type \"สวัสดี SkyClaude\""), "{log}");
    assert!(act["content"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["type"] == "image"));

    // Errors come back as tool errors, not protocol errors.
    let bad = s.call("screen", json!({"region": [1, 2, 3]}));
    assert_eq!(bad["isError"], true);
    let unknown = s.request("does/not/exist", json!({}));
    assert_eq!(unknown["error"]["code"], -32601);

    // wait_for_change times out cleanly on a still region.
    let w = s.call(
        "wait_for_change",
        json!({"timeout_ms": 300, "region": [0, 0, 5, 5]}),
    );
    assert_eq!(w["isError"], false, "{w}");

    let win = s.call("windows", json!({}));
    assert_eq!(win["isError"], false);

    let stop = s.call("stop", json!({}));
    assert_eq!(stop["content"][0]["text"], "Stopped.");
    // After stop, the next act resets the switch and runs again.
    let again = s.call(
        "act",
        json!({"actions": [{"action": "wait", "duration": 0.05}], "screenshot": false}),
    );
    assert_eq!(again["isError"], false);
    assert!(again["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("1. wait 0.05s: ok"));
}
