use skyclaude::actions::Executor;
use skyclaude::agent::{Agent, Emit, Event};
use skyclaude::capture::Screen;
use skyclaude::config::Config;
use skyclaude::input::Input;
use skyclaude::{hotkeys, imaging, mcp, ui, uia};
use std::sync::Arc;
use std::time::{Duration, Instant};

const HELP: &str = "\
SkyClaude - real-time computer use for Claude on Windows

USAGE
  skyclaude                 open the overlay (type, or hold F8 to talk)
  skyclaude mcp             run as an MCP server for Claude Code / Claude desktop
  skyclaude run \"<task>\"    do one task from the terminal with the built-in agent
  skyclaude setup           show how to connect SkyClaude to Claude
  skyclaude shot [file]     save what Claude would see (JPEG)
  skyclaude elements        list the foreground window's controls
  skyclaude bench [secs]    measure capture and encoding speed

OPTIONS
  --dry-run                plan and log actions without touching mouse or keyboard
  --model <id>             Claude model for the built-in agent (default claude-opus-5-5)
  --effort <level>         low | medium | high | xhigh | max (default low)

Settings: %USERPROFILE%\\.skyclaude\\config.toml
Stop anytime: Ctrl+Alt+End, or throw the mouse into the top-left corner.";

fn main() {
    unsafe {
        use windows::Win32::UI::HiDpi::*;
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut cfg = Config::load();
    if take_flag(&mut args, "--dry-run") {
        cfg.dry_run = true;
    }
    if let Some(m) = take_value(&mut args, "--model") {
        cfg.model = m;
    }
    if let Some(e) = take_value(&mut args, "--effort") {
        cfg.effort = e;
    }
    let cfg = cfg.sanitized();
    let cmd = args.first().cloned().unwrap_or_default();
    let rest: Vec<String> = args.iter().skip(1).cloned().collect();
    let code = match cmd.as_str() {
        "" | "ui" => cmd_ui(cfg),
        "mcp" => cmd_mcp(cfg),
        "run" => cmd_run(cfg, rest.join(" ")),
        "setup" => cmd_setup(),
        "shot" => cmd_shot(cfg, rest.first().cloned()),
        "elements" => cmd_elements(cfg),
        "bench" => cmd_bench(cfg, rest.first().and_then(|s| s.parse().ok()).unwrap_or(3)),
        "-h" | "--help" | "help" => {
            println!("{HELP}");
            0
        }
        "-V" | "--version" | "version" => {
            println!("skyclaude {}", env!("CARGO_PKG_VERSION"));
            0
        }
        other => {
            eprintln!("unknown command {other:?}\n\n{HELP}");
            2
        }
    };
    std::process::exit(code);
}

fn take_flag(args: &mut Vec<String>, flag: &str) -> bool {
    let before = args.len();
    args.retain(|a| a != flag);
    args.len() != before
}

fn take_value(args: &mut Vec<String>, flag: &str) -> Option<String> {
    let i = args.iter().position(|a| a == flag)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
}

fn executor(cfg: &Config) -> Arc<Executor> {
    let screen = Screen::start(cfg.capture_fps);
    let _ = screen.wait_first(Duration::from_secs(3));
    Arc::new(Executor::new(
        screen,
        Arc::new(Input::new(cfg.dry_run)),
        cfg.clone(),
    ))
}

fn cmd_ui(cfg: Config) -> i32 {
    hide_own_console();
    let exec = executor(&cfg);
    match ui::run(cfg, exec) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("skyclaude: {e:#}");
            1
        }
    }
}

/// When started by double-click Windows gives us a console of our own; close it.
fn hide_own_console() {
    unsafe {
        use windows::Win32::System::Console::*;
        let mut ids = [0u32; 4];
        if GetConsoleProcessList(&mut ids) == 1 {
            let _ = FreeConsole();
        }
    }
}

fn cmd_mcp(cfg: Config) -> i32 {
    hotkeys::spawn(&cfg, false, |_| {});
    let exec = executor(&cfg);
    match mcp::serve(exec) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("skyclaude: {e:#}");
            1
        }
    }
}

fn cmd_run(cfg: Config, task: String) -> i32 {
    if task.trim().is_empty() {
        eprintln!("usage: skyclaude run \"<what to do>\"");
        return 2;
    }
    hotkeys::spawn(&cfg, false, |_| {});
    let exec = executor(&cfg);
    let started = Instant::now();
    let emit: Emit = Arc::new(move |e| {
        let t = started.elapsed().as_secs_f32();
        match e {
            Event::Action(a) => eprintln!("[{t:5.1}s] • {a}"),
            Event::ActionFailed(a) => eprintln!("[{t:5.1}s] ✗ {a}"),
            Event::Note(n) => eprintln!("[{t:5.1}s] … {n}"),
            Event::Usage {
                input,
                output,
                cache_read,
                cache_write,
            } => {
                eprintln!("[{t:5.1}s]   tokens: {input} in, {cache_read} cached, {cache_write} cache-write, {output} out")
            }
            _ => {}
        }
    });
    if cfg.dry_run {
        eprintln!("dry run: actions are logged, not performed");
    }
    let mut agent = Agent::new(cfg, exec, emit);
    match agent.run(&task, None) {
        Ok(t) => {
            println!("{t}");
            0
        }
        Err(e) => {
            eprintln!("skyclaude: {e:#}");
            1
        }
    }
}

fn cmd_setup() -> i32 {
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "skyclaude.exe".into());
    let json_exe = exe.replace('\\', "\\\\");
    println!(
        "Connect SkyClaude to Claude\n\n\
         Claude Code (any terminal):\n  claude mcp add skyclaude -- \"{exe}\" mcp\n\n\
         Claude desktop app: Settings > Developer > Edit Config, and add to claude_desktop_config.json:\n  \
         {{ \"mcpServers\": {{ \"skyclaude\": {{ \"command\": \"{json_exe}\", \"args\": [\"mcp\"] }} }} }}\n\n\
         Built-in real-time agent (overlay and `skyclaude run`): sign in once with\n  ant auth login\n\
         or set ANTHROPIC_API_KEY. Usage is billed to that Claude Console account.\n\n\
         Settings file: {}",
        Config::path().display()
    );
    0
}

fn cmd_shot(cfg: Config, file: Option<String>) -> i32 {
    let exec = executor(&cfg);
    let file = file.unwrap_or_else(|| "skyclaude-shot.jpg".into());
    match exec.screenshot() {
        Ok(s) => {
            if let Err(e) = std::fs::write(&file, &s.jpeg) {
                eprintln!("skyclaude: {e}");
                return 1;
            }
            println!(
                "{file}: {}x{} JPEG, {} KB, capture via {}",
                s.width,
                s.height,
                s.jpeg.len() / 1024,
                exec.screen.backend()
            );
            0
        }
        Err(e) => {
            eprintln!("skyclaude: {e:#}");
            1
        }
    }
}

fn cmd_elements(cfg: Config) -> i32 {
    let exec = executor(&cfg);
    match exec.ui_elements(200) {
        Ok(t) => {
            print!("{t}");
            0
        }
        Err(e) => {
            eprintln!("skyclaude: {e:#}");
            1
        }
    }
}

fn cmd_bench(cfg: Config, secs: u64) -> i32 {
    let t0 = Instant::now();
    let screen = Screen::start(60);
    let Some(first) = screen.wait_first(Duration::from_secs(5)) else {
        eprintln!("no frame: {}", screen.error().unwrap_or_default());
        return 1;
    };
    println!("first frame after {} ms", t0.elapsed().as_millis());
    let geo = imaging::Geometry::new(
        first.width,
        first.height,
        cfg.image_max_edge,
        screen.origin(),
    );
    println!(
        "monitor {}x{} -> Claude sees {}x{} ({} visual tokens)",
        geo.screen_w,
        geo.screen_h,
        geo.image_w,
        geo.image_h,
        imaging::visual_tokens(geo.image_w, geo.image_h)
    );

    let mut times = Vec::new();
    let mut size = 0;
    for _ in 0..15 {
        let f = screen.latest().unwrap();
        let t = Instant::now();
        let s = imaging::full_shot(&f, &geo, cfg.jpeg_quality);
        times.push(t.elapsed().as_secs_f64() * 1000.0);
        size = s.jpeg.len();
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!(
        "screenshot ready to send: median {:.1} ms, worst {:.1} ms, {} KB JPEG",
        times[times.len() / 2],
        times[times.len() - 1],
        size / 1024
    );

    let start_id = screen.latest().map(|f| f.id).unwrap_or(0);
    std::thread::sleep(Duration::from_secs(secs));
    let end_id = screen.latest().map(|f| f.id).unwrap_or(0);
    println!("capture backend: {}", screen.backend());
    println!(
        "screen changes seen in {secs}s: {} (only changes produce frames)",
        end_id - start_id
    );

    let t = Instant::now();
    let _ = screen.wait_settled(
        Instant::now(),
        Duration::from_millis(cfg.settle_quiet_ms),
        Duration::from_millis(cfg.settle_max_ms),
    );
    println!(
        "settle wait with no action: {} ms (grace for late redraws)",
        t.elapsed().as_millis()
    );
    let t = Instant::now();
    let n = uia::elements(150).map(|e| e.len()).unwrap_or(0);
    println!(
        "UI Automation: {n} controls in {} ms",
        t.elapsed().as_millis()
    );
    0
}
