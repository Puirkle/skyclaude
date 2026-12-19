//! Runs `skyclaude run` against a local mock of the Claude Messages API that streams real
//! event shapes. Checks the whole loop: streaming, acting while streaming, tool results with
//! `toolset_name`, the auto-attached screenshot, preserved thinking blocks, and recovery from
//! a 400 on an optional field. Dry run: nothing on the PC is touched, no API key is used.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

struct Captured {
    headers: Vec<(String, String)>,
    body: Value,
}

fn read_request(stream: &mut TcpStream) -> Captured {
    let mut r = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    r.read_line(&mut line).unwrap();
    let mut headers = Vec::new();
    let mut len = 0usize;
    loop {
        let mut h = String::new();
        r.read_line(&mut h).unwrap();
        let h = h.trim_end().to_string();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            let k = k.trim().to_lowercase();
            if k == "content-length" {
                len = v.trim().parse().unwrap();
            }
            headers.push((k, v.trim().to_string()));
        }
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).unwrap();
    Captured {
        headers,
        body: serde_json::from_slice(&body).unwrap(),
    }
}

fn sse(events: &[Value]) -> String {
    events
        .iter()
        .map(|e| format!("event: {}\ndata: {}\n\n", e["type"].as_str().unwrap(), e))
        .collect()
}

fn respond_sse(stream: &mut TcpStream, events: &[Value]) {
    let body = sse(events);
    write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{}", body.len(), body).unwrap();
    stream.flush().unwrap();
}

fn respond_400(stream: &mut TcpStream, msg: &str) {
    let body = json!({"type": "error", "error": {"type": "invalid_request_error", "message": msg}})
        .to_string();
    write!(stream, "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{}", body.len(), body).unwrap();
}

fn tool_use(index: u64, id: &str, name: &str, input: &str) -> Vec<Value> {
    vec![
        json!({"type": "content_block_start", "index": index, "content_block": {"type": "tool_use", "id": id, "name": name, "toolset_name": "computer", "input": {}}}),
        json!({"type": "content_block_delta", "index": index, "delta": {"type": "input_json_delta", "partial_json": input}}),
        json!({"type": "content_block_stop", "index": index}),
    ]
}

#[test]
fn agent_loop_against_mock_api() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let captured: Arc<Mutex<Vec<Captured>>> = Arc::new(Mutex::new(Vec::new()));
    let cap = captured.clone();
    let server = std::thread::spawn(move || {
        // 1st request: refuse the optional `fallbacks` field, like an older API would.
        let (mut s, _) = listener.accept().unwrap();
        cap.lock().unwrap().push(read_request(&mut s));
        respond_400(&mut s, "fallbacks: Extra inputs are not permitted");
        drop(s);

        // 2nd request (retry without fallbacks): think, then three actions in one turn.
        let (mut s, _) = listener.accept().unwrap();
        cap.lock().unwrap().push(read_request(&mut s));
        let mut ev = vec![
            json!({"type": "message_start", "message": {"id": "msg_1", "role": "assistant", "content": [], "usage": {"input_tokens": 1500, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 1400}}}),
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "Opening Notepad from Start."}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "SIG-A"}}),
            json!({"type": "content_block_stop", "index": 0}),
        ];
        ev.extend(tool_use(1, "toolu_a", "key", "{\"text\": \"super\"}"));
        ev.push(json!({"type": "ping"}));
        ev.extend(tool_use(2, "toolu_b", "type", "{\"text\": \"notepad\"}"));
        ev.extend(tool_use(3, "toolu_c", "key", "{\"text\": \"Return\"}"));
        ev.push(json!({"type": "message_delta", "delta": {"stop_reason": "tool_use", "stop_details": null}, "usage": {"output_tokens": 80}}));
        ev.push(json!({"type": "message_stop"}));
        respond_sse(&mut s, &ev);
        drop(s);

        // 3rd request: done.
        let (mut s, _) = listener.accept().unwrap();
        cap.lock().unwrap().push(read_request(&mut s));
        respond_sse(
            &mut s,
            &[
                json!({"type": "message_start", "message": {"usage": {"input_tokens": 300, "cache_read_input_tokens": 1400}}}),
                json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
                json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Opened Notepad."}}),
                json!({"type": "content_block_stop", "index": 0}),
                json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 6}}),
                json!({"type": "message_stop"}),
            ],
        );
    });

    let home = std::env::temp_dir().join(format!("skyclaude-agent-test-{}", std::process::id()));
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_skyclaude"))
        .args(["run", "open notepad", "--dry-run"])
        .env("SKYCLAUDE_HOME", &home)
        .env("ANTHROPIC_BASE_URL", format!("http://127.0.0.1:{port}"))
        .env("ANTHROPIC_API_KEY", "test-key-not-real")
        .output()
        .expect("run skyclaude");
    server.join().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "exit {:?}\nstdout: {stdout}\nstderr: {stderr}",
        out.status
    );
    assert_eq!(stdout.trim(), "Opened Notepad.");
    assert!(stderr.contains("• key super"), "{stderr}");
    assert!(stderr.contains("• type \"notepad\""), "{stderr}");
    assert!(stderr.contains("… Opening Notepad from Start."), "{stderr}");

    let reqs = captured.lock().unwrap();
    assert_eq!(reqs.len(), 3);

    // Request 1: the full feature set, correct headers, no sampling parameters.
    let r1 = &reqs[0];
    let h = |r: &Captured, k: &str| {
        r.headers
            .iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.clone())
    };
    assert_eq!(h(r1, "x-api-key").as_deref(), Some("test-key-not-real"));
    assert_eq!(h(r1, "anthropic-version").as_deref(), Some("2026-10-21"));
    assert!(h(r1, "anthropic-beta")
        .unwrap()
        .contains("server-side-fallback-2026-07-01"));
    assert_eq!(r1.body["model"], "claude-opus-5-5");
    assert_eq!(r1.body["stream"], true);
    assert_eq!(r1.body["fallbacks"], "default");
    assert_eq!(
        r1.body["tools"][0],
        json!({"type": "computer_toolset_20260801"})
    );
    assert_eq!(r1.body["thinking"]["type"], "adaptive");
    assert!(r1.body.get("temperature").is_none());
    let first_user = &r1.body["messages"][0]["content"];
    assert!(first_user[0]["text"]
        .as_str()
        .unwrap()
        .starts_with("open notepad"));
    assert_eq!(
        first_user[1]["type"], "image",
        "the first message carries the current screen"
    );

    // Request 2: retried without the refused field.
    let r2 = &reqs[1];
    assert!(r2.body.get("fallbacks").is_none());
    assert!(!h(r2, "anthropic-beta")
        .unwrap_or_default()
        .contains("server-side-fallback"));

    // Request 3: the assistant turn went back unchanged, then one result per call.
    let r3 = &reqs[2];
    let msgs = r3.body["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 3);
    let assistant = &msgs[1];
    assert_eq!(assistant["role"], "assistant");
    assert_eq!(assistant["content"][0]["type"], "thinking");
    assert_eq!(assistant["content"][0]["signature"], "SIG-A");
    assert_eq!(assistant["content"][1]["input"], json!({"text": "super"}));
    assert_eq!(assistant["content"][1]["toolset_name"], "computer");
    let results = msgs[2]["content"].as_array().unwrap();
    assert_eq!(results.len(), 3);
    for (r, id) in results.iter().zip(["toolu_a", "toolu_b", "toolu_c"]) {
        assert_eq!(r["type"], "tool_result");
        assert_eq!(r["tool_use_id"], id);
        assert_eq!(r["toolset_name"], "computer");
        assert!(r.get("is_error").is_none(), "{r}");
    }
    // The settled screen rides along with the last result.
    let last = results[2]["content"].as_array().unwrap();
    assert_eq!(last.last().unwrap()["type"], "image");
    assert_eq!(last.last().unwrap()["source"]["media_type"], "image/jpeg");
}
