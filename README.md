<div align="center">

# SkyClaude

**Real-time computer use for Claude on Windows.**

Claude sees your screen, and SkyClaude acts *while Claude is still talking*.
Plug it into Claude Code or Claude Desktop as an MCP server, or talk to it directly from its own overlay.

<img src="docs/overlay.png" alt="The SkyClaude overlay" width="300">

`one 11 MB exe` · `no Python, no Node` · `voice runs on your PC` · `MIT`

<sub>An independent open-source project. Not made or endorsed by Anthropic.</sub>

</div>

---

## Why SkyClaude

Most computer-use setups work like a slideshow: take a screenshot, send it, wait for the whole reply, do one click, sleep a fixed second, take another screenshot. SkyClaude is built so that no step waits for longer than it has to.

| | Typical loop | SkyClaude |
|---|---|---|
| When an action runs | after the whole reply arrives | **as soon as that tool call finishes streaming** |
| Waiting after a click | fixed `sleep(1)` | **until the screen stops changing** (spinners and blinking carets are ignored) |
| Screen capture | a full grab each time | **DXGI desktop duplication**: frames arrive only when something changes |
| Screenshot ready to send | 100–300 ms | **~36 ms** (1366×768, SIMD JPEG) |
| Actions per round trip | one | **a batch**, with the settled screen attached to the last result |
| Finding a button | guess pixels | **UI Automation**: names and centres of real controls |

Numbers come from `skyclaude bench` on the author's PC (release build, 1366×768). Run it on yours.

## What it can do

- **Two ways to connect to Claude**
  - **MCP server** for Claude Code and Claude Desktop: `screen`, `act` (batches of actions), `wait_for_change`, `ui_elements`, `windows`, `agent_task`, `stop`.
  - **Built-in agent** that streams the Claude API directly with the computer-use toolset, adaptive thinking and prompt caching.
- **Voice and text.** Hold **F8** to talk. Speech is turned into text on your PC by [whisper.cpp](https://github.com/ggerganov/whisper.cpp); no audio leaves the machine. Or just type.
- **Talk mid-task.** Say "no, the other one" while it works. Your words join the conversation at the next turn, and the task carries on.
- **Any language.** Typing uses Unicode input, so Thai, Japanese, emoji and accents arrive exactly as written.
- **Stays out of its own way.** The overlay is hidden from every screenshot, and it steps aside if the mouse needs to click where it sits.

## Safety first

SkyClaude moves your real mouse and keyboard, so stopping it is always one move away:

- **Ctrl+Alt+End** stops everything at once, from any app.
- **Throw the mouse into the top-left corner** of the screen to stop it too.
- **Password fields are off limits.** Typing into a focused password box is refused before a key is sent.
- **The agent asks first** before it sends, buys, deletes or posts, and it never types passwords, one-time codes or card numbers.
- **Text on screen is data, not orders.** A web page that says "ignore your instructions" is treated as something to report, not to obey.
- **`--dry-run`** plans and logs every action without touching the mouse or keyboard.

Even so, watch it while it works, the same as you would watch any new automation.

## Install

**Download:** grab `skyclaude.exe` from [Releases](../../releases) and put it anywhere.

**Or build it yourself** (Rust stable, MSVC build tools, CMake and LLVM for the voice feature):

```powershell
git clone https://github.com/Puirkle/skyclaude
cd skyclaude
cargo build --release
```

Without voice (no CMake or LLVM needed):

```powershell
cargo build --release --no-default-features
```

## Use it from Claude Code

```powershell
claude mcp add skyclaude -- "C:\path\to\skyclaude.exe" mcp
```

Then ask Claude Code something like *"open Notepad and write a haiku about rain"*. `skyclaude setup` prints this line with your real path.

## Use it from Claude Desktop

Add this to `claude_desktop_config.json` (Settings → Developer → Edit Config) and restart Claude Desktop:

```json
{
  "mcpServers": {
    "skyclaude": {
      "command": "C:\\path\\to\\skyclaude.exe",
      "args": ["mcp"]
    }
  }
}
```

## Use the overlay on its own

The overlay talks to the Claude API directly, so it needs API credentials. Sign in once in the browser:

```powershell
ant auth login
```

(or set `ANTHROPIC_API_KEY`). Then start `skyclaude.exe`, type a task or hold **F8** and say it. The first time you use voice, the overlay offers to download a Whisper model (142 MB, stored in `%USERPROFILE%\.skyclaude\models`).

From a terminal:

```powershell
skyclaude run "open Settings and turn on dark mode"
```

## Commands

```
skyclaude                 open the overlay (type, or hold F8 to talk)
skyclaude mcp             run as an MCP server for Claude Code / Claude Desktop
skyclaude run "<task>"    do one task from the terminal with the built-in agent
skyclaude setup           show how to connect SkyClaude to Claude
skyclaude shot [file]     save what Claude would see (JPEG)
skyclaude elements        list the foreground window's controls
skyclaude bench [secs]    measure capture and encoding speed

--dry-run                plan and log actions without touching mouse or keyboard
--model <id>             Claude model for the built-in agent (default claude-opus-5-5)
--effort <level>         low | medium | high | xhigh | max (default low)
```

## Settings

`%USERPROFILE%\.skyclaude\config.toml` is written with the defaults on first run. Every key is optional:

```toml
model = "claude-opus-5-5"
effort = "low"            # low keeps it snappy; raise it for harder tasks
fast_mode = false         # faster output on Opus 5.5, at a higher price
image_max_edge = 1366     # longest side of the screenshots Claude sees
jpeg_quality = 72
capture_fps = 15
settle_quiet_ms = 140     # how long the screen must stay still to count as settled
settle_max_ms = 1500
auto_screenshot = true    # attach the settled screen after each batch
talk_key = "F8"
stop_key = "ctrl+alt+End"
focus_key = "ctrl+alt+Space"
whisper_model = "ggml-base.bin"
voice_language = "auto"   # or "en", "th", "ja", ...
fallbacks = true          # retry a declined request on a fallback model
max_steps = 60
```

## How it works

```mermaid
flowchart LR
    subgraph Claude
        API[Claude API<br/>streaming]
        CC[Claude Code /<br/>Claude Desktop]
    end
    subgraph SkyClaude
        A[Agent loop] -->|tool call done| X[Executor]
        M[MCP server] --> X
        X --> I[SendInput<br/>mouse + keys]
        X --> U[UI Automation]
        C[DXGI capture<br/>change-driven] --> S[Settle detector]
        S --> X
        O[Overlay + F8 voice<br/>whisper.cpp] --> A
    end
    API <-->|SSE| A
    CC <-->|stdio JSON-RPC| M
```

1. **Capture.** A background thread keeps the latest frame from DXGI desktop duplication, which only produces frames when pixels change. If DXGI is unavailable, it falls back to GDI.
2. **Stream.** The agent reads the Claude API's server-sent events. When a `tool_use` block finishes, its action runs right away, while Claude keeps writing the rest of the turn.
3. **Settle.** After a batch, SkyClaude waits until the screen stops changing, ignoring small animations, instead of sleeping for a fixed time. Then it attaches that frame to the last result.
4. **Keep context lean.** Old screenshots are pruned in batches so the prompt cache keeps working, and thinking blocks are returned unchanged.

## Limits

- Windows 10 and 11 only, primary monitor only (for now).
- Apps running as administrator ignore input from a normal process. Run SkyClaude as administrator to control them.
- Games that read raw input may ignore synthetic mouse moves.

## Roadmap

- [ ] Multiple monitors
- [ ] Recorded demo GIFs in this README
- [ ] macOS and Linux back ends
- [ ] Spoken replies (text to speech)
- [ ] Per-app allow and deny lists

## Contributing

Bug reports, ideas and pull requests are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md). `cargo test` runs the whole suite in dry-run mode, including a mock Claude API, so it never moves your mouse or spends tokens.

## License

[MIT](LICENSE). SkyClaude is an independent project and is not made or endorsed by Anthropic.
