//! The overlay: a small always-on-top panel with a command box, hold-to-talk, and a live log.
//! Screenshots never include it (it is excluded from capture), and it hides itself for a
//! moment if Claude clicks where it sits.

use crate::actions::Executor;
use crate::agent::{Agent, AgentState, Emit, Event};
use crate::config::Config;
use crate::hotkeys::{self, Hotkey};
use crate::input;
use crate::voice::{self, VoiceCmd, VoiceEvent};
use eframe::egui;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::*;

enum Msg {
    Agent(Event),
    Voice(VoiceEvent),
    Hotkey(Hotkey),
}

enum Cmd {
    Run(String),
    Reset,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    User,
    Action,
    Fail,
    Note,
    Reply,
    Error,
    Info,
}

struct Line {
    kind: Kind,
    text: String,
}

struct App {
    cfg: Config,
    rx: Receiver<Msg>,
    cmd: Sender<Cmd>,
    inbox: Sender<String>,
    voice: Sender<VoiceCmd>,
    log: Vec<Line>,
    input: String,
    state: AgentState,
    listening: bool,
    transcribing: bool,
    model_missing: bool,
    downloading: Option<(u64, u64)>,
    tokens: (u64, u64, u64),
    hwnd: isize,
    last_other_window: isize,
    focus_box: bool,
    dry_run: bool,
}

pub fn run(cfg: Config, exec: Arc<Executor>) -> anyhow::Result<()> {
    let (w, h) = (400.0, 540.0);
    let pos = bottom_right(w, h);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("SkyClaude")
            .with_inner_size([w, h])
            .with_min_inner_size([300.0, 280.0])
            .with_position(pos)
            .with_always_on_top()
            .with_icon(Arc::new(app_icon())),
        ..Default::default()
    };
    eframe::run_native(
        "SkyClaude",
        options,
        Box::new(move |cc| {
            install_fonts(&cc.egui_ctx);
            style(&cc.egui_ctx);
            let hwnd = hwnd_of(cc);
            Ok(Box::new(App::new(cfg, exec, cc.egui_ctx.clone(), hwnd)))
        }),
    )
    .map_err(|e| anyhow::anyhow!("window: {e}"))
}

/// A small drawn icon: a falling drop on a blue disc.
fn app_icon() -> egui::IconData {
    const N: usize = 64;
    let mut rgba = vec![0u8; N * N * 4];
    let c = N as f32 / 2.0;
    for y in 0..N {
        for x in 0..N {
            let (fx, fy) = (x as f32 + 0.5 - c, y as f32 + 0.5 - c);
            let r = (fx * fx + fy * fy).sqrt();
            let i = (y * N + x) * 4;
            // Disc with a soft edge.
            let a = (c - r).clamp(0.0, 1.0);
            if a <= 0.0 {
                continue;
            }
            let mut px = [52u8, 110, 220];
            // Drop: a circle (lower part) with a triangle up to a point.
            let (dx, dy) = (fx, fy - 5.0);
            let in_ball = dx * dx + dy * dy <= 13.0 * 13.0;
            let in_tip = fy < 5.0 && fy > -22.0 && dx.abs() <= (fy + 22.0) * 13.0 / 27.0;
            if in_ball || in_tip {
                px = [245, 247, 250];
            }
            rgba[i..i + 4].copy_from_slice(&[px[0], px[1], px[2], (a * 255.0) as u8]);
        }
    }
    egui::IconData {
        rgba,
        width: N as u32,
        height: N as u32,
    }
}

fn hwnd_of(cc: &eframe::CreationContext) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(w)) => w.hwnd.get(),
        _ => 0,
    }
}

fn bottom_right(w: f32, h: f32) -> [f32; 2] {
    unsafe {
        let mut r = windows::Win32::Foundation::RECT::default();
        let ok = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut r as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok();
        let scale = windows::Win32::UI::HiDpi::GetDpiForSystem() as f32 / 96.0;
        if !ok || scale <= 0.0 {
            return [40.0, 40.0];
        }
        [
            r.right as f32 / scale - w - 16.0,
            r.bottom as f32 / scale - h - 40.0,
        ]
    }
}

fn install_fonts(ctx: &egui::Context) {
    // egui's built-in fonts have no Thai (or CJK) glyphs; add system fonts as fallbacks.
    let mut fonts = egui::FontDefinitions::default();
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    for (name, file) in [
        ("leelawadee", "LeelawUI.ttf"),
        ("tahoma", "tahoma.ttf"),
        ("yahei", "msyh.ttc"),
        ("segoe-emoji", "seguiemj.ttf"),
    ] {
        let path = std::path::Path::new(&windir).join("Fonts").join(file);
        if let Ok(bytes) = std::fs::read(&path) {
            fonts
                .font_data
                .insert(name.into(), Arc::new(egui::FontData::from_owned(bytes)));
            for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts.families.entry(fam).or_default().push(name.into());
            }
        }
    }
    ctx.set_fonts(fonts);
}

fn style(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    let bg = egui::Color32::from_rgb(24, 24, 26);
    v.panel_fill = bg;
    v.window_fill = bg;
    v.extreme_bg_color = egui::Color32::from_rgb(16, 16, 18);
    v.widgets.noninteractive.bg_stroke =
        egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(44, 44, 48));
    v.selection.bg_fill = egui::Color32::from_rgb(70, 90, 140);
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
    });
}

impl App {
    fn new(cfg: Config, exec: Arc<Executor>, ctx: egui::Context, hwnd: isize) -> App {
        let (tx, rx) = channel::<Msg>();
        let (cmd_tx, cmd_rx) = channel::<Cmd>();
        let (inbox_tx, inbox_rx) = channel::<String>();

        if hwnd != 0 {
            input::set_overlay(hwnd);
            // Keep the overlay out of every screenshot, ours included. Set
            // SKYCLAUDE_SHOW_IN_CAPTURE=1 to record a demo video with the overlay visible.
            if std::env::var_os("SKYCLAUDE_SHOW_IN_CAPTURE").is_none() {
                unsafe {
                    let _ = SetWindowDisplayAffinity(HWND(hwnd as *mut _), WDA_EXCLUDEFROMCAPTURE);
                }
            }
        }

        let t = tx.clone();
        let c = ctx.clone();
        let emit: Emit = Arc::new(move |e| {
            let _ = t.send(Msg::Agent(e));
            c.request_repaint();
        });
        let agent_cfg = cfg.clone();
        std::thread::Builder::new()
            .name("skyclaude-agent".into())
            .spawn(move || {
                let mut agent = Agent::new(agent_cfg, exec, emit);
                for cmd in cmd_rx {
                    match cmd {
                        Cmd::Reset => agent.reset(),
                        Cmd::Run(text) => {
                            let mut next = Some(text);
                            while let Some(t) = next.take() {
                                let _ = agent.run(&t, Some(&inbox_rx));
                                // Instructions that arrived as the task finished start the next one.
                                let late: Vec<String> = inbox_rx.try_iter().collect();
                                if !late.is_empty() && !input::killed() {
                                    next = Some(late.join("\n"));
                                }
                            }
                        }
                    }
                }
            })
            .expect("spawn agent thread");

        let t = tx.clone();
        let c = ctx.clone();
        let voice = voice::spawn(cfg.clone(), move |e| {
            let _ = t.send(Msg::Voice(e));
            c.request_repaint();
        });

        let t = tx.clone();
        let c = ctx.clone();
        hotkeys::spawn(&cfg, cfg!(feature = "voice"), move |h| {
            let _ = t.send(Msg::Hotkey(h));
            c.request_repaint();
        });

        App {
            dry_run: cfg.dry_run,
            cfg,
            rx,
            cmd: cmd_tx,
            inbox: inbox_tx,
            voice,
            log: Vec::new(),
            input: String::new(),
            state: AgentState::Idle,
            listening: false,
            transcribing: false,
            model_missing: false,
            downloading: None,
            tokens: (0, 0, 0),
            hwnd,
            last_other_window: 0,
            focus_box: true,
        }
        .with_intro()
    }

    fn with_intro(mut self) -> App {
        let talk = if cfg!(feature = "voice") {
            format!(" Hold {} to talk.", self.cfg.talk_key)
        } else {
            String::new()
        };
        self.push(Kind::Info, format!(
            "Tell me what to do on this PC.{talk} Stop anytime: {} or throw the mouse to the top-left corner.",
            self.cfg.stop_key
        ));
        if self.dry_run {
            self.push(
                Kind::Info,
                "Dry run is on: actions are planned and logged, not performed.".into(),
            );
        }
        self
    }

    fn push(&mut self, kind: Kind, text: String) {
        // Merge consecutive notes so the log stays short.
        self.log.push(Line { kind, text });
        if self.log.len() > 400 {
            self.log.drain(..100);
        }
    }

    fn running(&self) -> bool {
        self.state != AgentState::Idle
    }

    fn submit(&mut self, text: String) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.push(Kind::User, text.clone());
        // Give the keyboard back to the app the user was working in.
        if self.last_other_window != 0 {
            crate::uia::focus_hwnd(self.last_other_window);
        }
        if self.running() {
            let _ = self.inbox.send(text);
        } else {
            self.state = AgentState::Thinking;
            let _ = self.cmd.send(Cmd::Run(text));
        }
    }

    fn drain(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Agent(e) => match e {
                    Event::State(s) => self.state = s,
                    Event::Note(n) => self.push(Kind::Note, n),
                    Event::Text(_) => {}
                    Event::Action(a) => self.push(Kind::Action, a),
                    Event::ActionFailed(a) => self.push(Kind::Fail, a),
                    Event::Done(t) => self.push(Kind::Reply, t),
                    Event::Error(e) => self.push(Kind::Error, e),
                    Event::Usage {
                        input,
                        output,
                        cache_read,
                        ..
                    } => {
                        self.tokens.0 += input;
                        self.tokens.1 += output;
                        self.tokens.2 += cache_read;
                    }
                },
                Msg::Voice(v) => match v {
                    VoiceEvent::Listening => self.listening = true,
                    VoiceEvent::Transcribing => {
                        self.listening = false;
                        self.transcribing = true;
                    }
                    VoiceEvent::Transcript(t) => {
                        self.listening = false;
                        self.transcribing = false;
                        self.submit(t);
                    }
                    VoiceEvent::ModelMissing(_) => {
                        self.model_missing = true;
                        self.listening = false;
                    }
                    VoiceEvent::Download(d, t) => self.downloading = Some((d, t)),
                    VoiceEvent::Ready => {
                        self.listening = false;
                        self.transcribing = false;
                        if self.downloading.take().is_some() {
                            self.model_missing = false;
                            self.push(Kind::Info, "Voice model ready.".into());
                        }
                    }
                    VoiceEvent::Error(e) => {
                        self.listening = false;
                        self.transcribing = false;
                        self.downloading = None;
                        self.push(Kind::Error, e);
                    }
                },
                Msg::Hotkey(h) => match h {
                    Hotkey::Stop => self.push(Kind::Info, "Stopped.".into()),
                    Hotkey::Focus => {
                        self.focus_box = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                    Hotkey::TalkDown => {
                        let _ = self.voice.send(VoiceCmd::Start);
                    }
                    Hotkey::TalkUp => {
                        let _ = self.voice.send(VoiceCmd::Stop);
                    }
                },
            }
        }
    }

    fn track_foreground(&mut self) {
        let fg = unsafe { GetForegroundWindow() }.0 as isize;
        if fg != 0 && fg != self.hwnd {
            self.last_other_window = fg;
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain(ctx);
        self.track_foreground();
        if self.running() || self.listening || self.transcribing || self.downloading.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }

        let muted = egui::Color32::from_rgb(140, 140, 148);
        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let (label, color) = if self.listening {
                    ("Listening…", egui::Color32::from_rgb(220, 80, 80))
                } else if self.transcribing {
                    ("Hearing you…", egui::Color32::from_rgb(220, 160, 60))
                } else {
                    match self.state {
                        AgentState::Idle => ("Ready", egui::Color32::from_rgb(90, 180, 110)),
                        AgentState::Thinking => {
                            ("Thinking", egui::Color32::from_rgb(110, 140, 230))
                        }
                        AgentState::Acting => ("Acting", egui::Color32::from_rgb(230, 170, 70)),
                    }
                };
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 5.0, color);
                ui.label(egui::RichText::new(label).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .button("Stop")
                        .on_hover_text(format!("Stop everything ({})", self.cfg.stop_key))
                        .clicked()
                    {
                        input::kill();
                        self.push(Kind::Info, "Stopped.".into());
                    }
                    if ui
                        .button("New")
                        .on_hover_text("Forget this conversation")
                        .clicked()
                    {
                        input::kill();
                        let _ = self.cmd.send(Cmd::Reset);
                        self.log.clear();
                        self.tokens = (0, 0, 0);
                    }
                });
            });
            ui.add_space(2.0);
        });

        egui::TopBottomPanel::bottom("bottom").show(ctx, |ui| {
            ui.add_space(6.0);
            if self.model_missing && cfg!(feature = "voice") {
                ui.horizontal_wrapped(|ui| match self.downloading {
                    Some((d, t)) => {
                        let frac = if t > 0 { d as f32 / t as f32 } else { 0.0 };
                        ui.add(egui::ProgressBar::new(frac).text(format!(
                            "Voice model {} / {} MB",
                            d >> 20,
                            t >> 20
                        )));
                    }
                    None => {
                        ui.label(
                            egui::RichText::new("Voice needs a Whisper model (runs on this PC).")
                                .color(muted),
                        );
                        if ui.button("Download (142 MB)").clicked() {
                            let _ = self.voice.send(VoiceCmd::DownloadModel);
                            self.downloading = Some((0, 0));
                        }
                    }
                });
                ui.add_space(4.0);
            }
            ui.horizontal(|ui| {
                let hint = if self.running() {
                    "Add an instruction…"
                } else {
                    "What should I do?"
                };
                let edit = egui::TextEdit::singleline(&mut self.input)
                    .hint_text(hint)
                    .desired_width(ui.available_width() - 64.0);
                let resp = ui.add(edit);
                if self.focus_box {
                    resp.request_focus();
                    self.focus_box = false;
                }
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button("Send").clicked() || enter {
                    let t = std::mem::take(&mut self.input);
                    self.submit(t);
                    resp.request_focus();
                }
            });
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "{} · {} effort{} · {}k in / {}k out",
                        self.cfg.model,
                        self.cfg.effort,
                        if self.dry_run { " · dry run" } else { "" },
                        (self.tokens.0 + self.tokens.2) / 1000,
                        self.tokens.1 / 1000
                    ))
                    .small()
                    .color(muted),
                );
            });
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for line in &self.log {
                        let (prefix, color) = match line.kind {
                            Kind::User => ("›", egui::Color32::from_rgb(235, 235, 240)),
                            Kind::Action => ("•", egui::Color32::from_rgb(170, 175, 190)),
                            Kind::Fail => ("✗", egui::Color32::from_rgb(230, 120, 100)),
                            Kind::Note => ("…", egui::Color32::from_rgb(130, 150, 200)),
                            Kind::Reply => ("✓", egui::Color32::from_rgb(120, 200, 140)),
                            Kind::Error => ("!", egui::Color32::from_rgb(235, 110, 110)),
                            Kind::Info => (" ", muted),
                        };
                        let text =
                            egui::RichText::new(format!("{prefix} {}", line.text)).color(color);
                        let text = if line.kind == Kind::User {
                            text.strong()
                        } else {
                            text
                        };
                        ui.label(text);
                    }
                });
        });
    }
}
