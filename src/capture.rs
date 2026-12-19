//! Always-on screen watcher.
//!
//! A background thread keeps the latest frame of the primary monitor in memory, so a
//! screenshot costs nothing at the moment Claude asks for it. It uses DXGI Desktop
//! Duplication, which only hands out a new frame when something on screen changed; that
//! also tells us exactly when the screen settles after an action. When duplication is not
//! available (some remote sessions, secure desktop) it falls back to GDI BitBlt polling.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// One captured frame, BGRA, top-down rows, no padding.
#[derive(Clone)]
pub struct Frame {
    pub id: u64,
    pub width: u32,
    pub height: u32,
    pub bgra: Arc<Vec<u8>>,
    pub at: Instant,
}

impl Frame {
    pub fn from_bgra(width: u32, height: u32, bgra: Vec<u8>) -> Frame {
        Frame {
            id: 1,
            width,
            height,
            bgra: Arc::new(bgra),
            at: Instant::now(),
        }
    }

    /// Cheap fingerprint of a region (screen pixels): a 16x16 grid of sampled luminance.
    pub fn signature(&self, region: Option<Rect>) -> [u8; 256] {
        let r = region.unwrap_or(Rect {
            x: 0,
            y: 0,
            w: self.width as i32,
            h: self.height as i32,
        });
        let r = r.clamp_to(self.width as i32, self.height as i32);
        let mut sig = [0u8; 256];
        if r.w <= 0 || r.h <= 0 {
            return sig;
        }
        for gy in 0..16 {
            for gx in 0..16 {
                let x = r.x + (gx * r.w) / 16 + r.w / 32;
                let y = r.y + (gy * r.h) / 16 + r.h / 32;
                let x = x.clamp(0, self.width as i32 - 1) as usize;
                let y = y.clamp(0, self.height as i32 - 1) as usize;
                let i = (y * self.width as usize + x) * 4;
                let p = &self.bgra[i..i + 3];
                sig[(gy * 16 + gx) as usize] =
                    ((p[0] as u32 * 29 + p[1] as u32 * 150 + p[2] as u32 * 77) >> 8) as u8;
            }
        }
        sig
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn from_corners(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        let (a, b) = (x0.min(x1), y0.min(y1));
        Rect {
            x: a,
            y: b,
            w: (x0.max(x1) - a).max(1),
            h: (y0.max(y1) - b).max(1),
        }
    }

    pub fn clamp_to(self, width: i32, height: i32) -> Rect {
        let x0 = self.x.clamp(0, width);
        let y0 = self.y.clamp(0, height);
        let x1 = (self.x + self.w).clamp(0, width);
        let y1 = (self.y + self.h).clamp(0, height);
        Rect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        }
    }
}

const GRID_W: u32 = 48;
const GRID_H: u32 = 27;
/// More than this many of the 48x27 cells must change for a change to count as big.
const BIG_CHANGE_CELLS: usize = 6;

/// 48x27 cells of averaged luminance (9 samples per cell).
pub fn coarse_grid(f: &Frame) -> Vec<u8> {
    let mut g = Vec::with_capacity((GRID_W * GRID_H) as usize);
    if f.width == 0 || f.height == 0 {
        return g;
    }
    for cy in 0..GRID_H {
        for cx in 0..GRID_W {
            let mut sum = 0u32;
            for sy in 0..3 {
                for sx in 0..3 {
                    let x = ((cx * 3 + sx) * f.width / (GRID_W * 3) + f.width / (GRID_W * 6))
                        .min(f.width - 1) as usize;
                    let y = ((cy * 3 + sy) * f.height / (GRID_H * 3) + f.height / (GRID_H * 6))
                        .min(f.height - 1) as usize;
                    let i = (y * f.width as usize + x) * 4;
                    let p = &f.bgra[i..i + 3];
                    sum += (p[0] as u32 * 29 + p[1] as u32 * 150 + p[2] as u32 * 77) >> 8;
                }
            }
            g.push((sum / 9) as u8);
        }
    }
    g
}

pub fn signatures_differ(a: &[u8; 256], b: &[u8; 256]) -> bool {
    a.iter().zip(b.iter()).any(|(x, y)| x.abs_diff(*y) > 6)
}

struct State {
    frame: Option<Frame>,
    last_change: Instant,
    /// Last change that touched more than a few spots (ignores spinners, blinking carets,
    /// animated avatars).
    last_big_change: Instant,
    grid: Option<Vec<u8>>,
    backend: &'static str,
    error: Option<String>,
    origin: (i32, i32),
}

/// Shared handle to the watcher.
pub struct Screen {
    state: Mutex<State>,
    cv: Condvar,
}

impl Screen {
    /// Start watching the primary monitor in a background thread.
    pub fn start(fps: u32) -> Arc<Screen> {
        let screen = Arc::new(Screen::empty());
        let s = screen.clone();
        std::thread::Builder::new()
            .name("skyclaude-capture".into())
            .spawn(move || capture_thread(s, fps))
            .expect("spawn capture thread");
        screen
    }

    fn empty() -> Screen {
        Screen {
            state: Mutex::new(State {
                frame: None,
                last_change: Instant::now(),
                last_big_change: Instant::now(),
                grid: None,
                backend: "starting",
                error: None,
                origin: (0, 0),
            }),
            cv: Condvar::new(),
        }
    }

    /// A screen that always shows one fixed frame (tests, dry runs without a desktop).
    pub fn fixed(frame: Frame) -> Arc<Screen> {
        let s = Screen::empty();
        {
            let mut st = s.state.lock().unwrap();
            st.frame = Some(frame);
            st.backend = "fixed";
        }
        Arc::new(s)
    }

    /// Replace the frame of a fixed screen (tests).
    pub fn push_frame(&self, frame: Frame) {
        let origin = self.origin();
        let bgra = Arc::try_unwrap(frame.bgra).unwrap_or_else(|a| (*a).clone());
        self.publish(frame.width, frame.height, bgra, true, origin);
    }

    pub fn backend(&self) -> &'static str {
        self.state.lock().unwrap().backend
    }

    pub fn error(&self) -> Option<String> {
        self.state.lock().unwrap().error.clone()
    }

    /// Top-left of the captured monitor in virtual-desktop coordinates.
    pub fn origin(&self) -> (i32, i32) {
        self.state.lock().unwrap().origin
    }

    pub fn latest(&self) -> Option<Frame> {
        self.state.lock().unwrap().frame.clone()
    }

    pub fn last_change(&self) -> Instant {
        self.state.lock().unwrap().last_change
    }

    /// Wait up to `timeout` for the first frame.
    pub fn wait_first(&self, timeout: Duration) -> Option<Frame> {
        let deadline = Instant::now() + timeout;
        let mut st = self.state.lock().unwrap();
        while st.frame.is_none() {
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            st = self.cv.wait_timeout(st, deadline - now).unwrap().0;
        }
        st.frame.clone()
    }

    /// After an action at `since`, wait until the screen has changed and then stayed still
    /// for `quiet`; give up after `max`. If nothing changes within a short grace period the
    /// current frame is returned right away (the action had no visible effect yet).
    ///
    /// Small changes (a blinking caret, a spinner, an animated avatar) don't keep it waiting:
    /// after a big change it settles once no *big* change follows for `quiet`.
    pub fn wait_settled(&self, since: Instant, quiet: Duration, max: Duration) -> Option<Frame> {
        // Some UI (WinUI dialogs, menus) starts redrawing only a few hundred ms after input.
        let grace = Duration::from_millis(550).min(max);
        let mut st = self.state.lock().unwrap();
        loop {
            let now = Instant::now();
            let any = st.last_change > since;
            let big = st.last_big_change > since;
            if big && now.duration_since(st.last_big_change) >= quiet {
                break;
            }
            if any && !big && now.duration_since(st.last_change) >= quiet {
                break;
            }
            if !big && now.duration_since(since) >= grace {
                break;
            }
            if now.duration_since(since) >= max {
                break;
            }
            st = self
                .cv
                .wait_timeout(st, Duration::from_millis(15))
                .unwrap()
                .0;
        }
        st.frame.clone()
    }

    /// Wait until the given region (screen pixels) looks different from now, or timeout.
    /// Returns the new frame and whether it changed.
    pub fn wait_change(&self, region: Option<Rect>, timeout: Duration) -> (Option<Frame>, bool) {
        let start = Instant::now();
        let base = match self.latest() {
            Some(f) => f,
            None => return (self.wait_first(timeout), true),
        };
        let base_sig = base.signature(region);
        let mut seen = base.id;
        let mut st = self.state.lock().unwrap();
        loop {
            if let Some(f) = &st.frame {
                if f.id != seen {
                    seen = f.id;
                    if signatures_differ(&base_sig, &f.signature(region)) {
                        return (Some(f.clone()), true);
                    }
                }
            }
            let el = start.elapsed();
            if el >= timeout {
                return (st.frame.clone(), false);
            }
            st = self
                .cv
                .wait_timeout(st, (timeout - el).min(Duration::from_millis(50)))
                .unwrap()
                .0;
        }
    }

    fn publish(&self, width: u32, height: u32, bgra: Vec<u8>, changed: bool, origin: (i32, i32)) {
        let frame = Frame {
            id: 0,
            width,
            height,
            bgra: Arc::new(bgra),
            at: Instant::now(),
        };
        let grid = coarse_grid(&frame);
        let mut st = self.state.lock().unwrap();
        let big = match &st.grid {
            Some(prev) if prev.len() == grid.len() => {
                prev.iter()
                    .zip(&grid)
                    .filter(|(a, b)| a.abs_diff(**b) > 8)
                    .count()
                    > BIG_CHANGE_CELLS
            }
            _ => true,
        };
        let id = st.frame.as_ref().map(|f| f.id + 1).unwrap_or(1);
        let now = Instant::now();
        st.frame = Some(Frame { id, ..frame });
        st.grid = Some(grid);
        st.origin = origin;
        if changed {
            st.last_change = now;
            if big {
                st.last_big_change = now;
            }
        }
        self.cv.notify_all();
    }

    fn set_backend(&self, backend: &'static str, error: Option<String>) {
        let mut st = self.state.lock().unwrap();
        st.backend = backend;
        if error.is_some() {
            st.error = error;
        }
    }
}

fn capture_thread(screen: Arc<Screen>, fps: u32) {
    let interval = Duration::from_millis((1000 / fps.max(1)) as u64);
    loop {
        // A fresh duplication can hand out a blank first frame, and on a still screen no
        // newer frame follows. Seed with a GDI capture so there is always a true picture.
        if let Some((w, h, buf)) = gdi::grab() {
            let origin = screen.origin();
            screen.publish(w, h, buf, true, origin);
            screen.set_backend("gdi-seed", None);
        }
        match dxgi::Duplicator::new() {
            Ok(mut dup) => {
                screen.set_backend("dxgi", None);
                if let Err(e) = dup.run(&screen, interval) {
                    screen.set_backend("dxgi-restarting", Some(format!("{e}")));
                    std::thread::sleep(Duration::from_millis(250));
                    continue;
                }
            }
            Err(e) => {
                screen.set_backend("gdi", Some(format!("DXGI duplication unavailable: {e}")));
                gdi::run(&screen, interval, Duration::from_secs(5));
                // Try DXGI again after a while (for example after leaving the secure desktop).
            }
        }
    }
}

mod dxgi {
    use super::Screen;
    use anyhow::{anyhow, Result};
    use std::time::{Duration, Instant};
    use windows::core::Interface;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    use windows::Win32::Graphics::Dxgi::*;

    pub struct Duplicator {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        dup: IDXGIOutputDuplication,
        staging: Option<(ID3D11Texture2D, u32, u32)>,
        origin: (i32, i32),
        last: Option<Vec<u8>>,
    }

    impl Duplicator {
        pub fn new() -> Result<Duplicator> {
            unsafe {
                let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
                // The primary monitor is the output whose desktop rectangle starts at (0, 0).
                let mut chosen: Option<(IDXGIAdapter1, IDXGIOutput, (i32, i32))> = None;
                let mut first: Option<(IDXGIAdapter1, IDXGIOutput, (i32, i32))> = None;
                let mut ai = 0;
                while let Ok(adapter) = factory.EnumAdapters1(ai) {
                    let mut oi = 0;
                    while let Ok(output) = adapter.EnumOutputs(oi) {
                        let desc = output.GetDesc()?;
                        if desc.AttachedToDesktop.as_bool() {
                            let r = desc.DesktopCoordinates;
                            let item = (adapter.clone(), output.clone(), (r.left, r.top));
                            if r.left == 0 && r.top == 0 && chosen.is_none() {
                                chosen = Some(item);
                            } else if first.is_none() {
                                first = Some(item);
                            }
                        }
                        oi += 1;
                    }
                    ai += 1;
                }
                let (adapter, output, origin) = chosen
                    .or(first)
                    .ok_or_else(|| anyhow!("no monitor attached to the desktop"))?;

                let mut device = None;
                let mut context = None;
                D3D11CreateDevice(
                    &adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )?;
                let device = device.ok_or_else(|| anyhow!("no D3D11 device"))?;
                let context = context.ok_or_else(|| anyhow!("no D3D11 context"))?;
                let output1: IDXGIOutput1 = output.cast()?;
                let dup = output1.DuplicateOutput(&device)?;
                Ok(Duplicator {
                    device,
                    context,
                    dup,
                    staging: None,
                    origin,
                    last: None,
                })
            }
        }

        pub fn run(&mut self, screen: &Screen, interval: Duration) -> Result<()> {
            loop {
                let started = Instant::now();
                self.grab(screen)?;
                let spent = started.elapsed();
                if spent < interval {
                    std::thread::sleep(interval - spent);
                }
            }
        }

        fn grab(&mut self, screen: &Screen) -> Result<()> {
            unsafe {
                let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut resource: Option<IDXGIResource> = None;
                match self.dup.AcquireNextFrame(250, &mut info, &mut resource) {
                    Ok(()) => {}
                    Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                        // Nothing changed. Make sure a first frame exists for callers.
                        if self.last.is_none() {
                            return Ok(());
                        }
                        return Ok(());
                    }
                    Err(e) => return Err(anyhow!("AcquireNextFrame: {e}")),
                }
                let result = (|| -> Result<()> {
                    // LastPresentTime == 0 means only the mouse pointer moved (or, on the very
                    // first frame, that the image may not be ready yet). Keep the GDI seed then.
                    if info.LastPresentTime == 0
                        && (self.last.is_some() || screen.latest().is_some())
                    {
                        return Ok(());
                    }
                    let resource = resource.ok_or_else(|| anyhow!("no frame resource"))?;
                    let texture: ID3D11Texture2D = resource.cast()?;
                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    texture.GetDesc(&mut desc);
                    if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
                        return Err(anyhow!("unexpected desktop format {:?}", desc.Format));
                    }
                    let (w, h) = (desc.Width, desc.Height);
                    let need_new =
                        !matches!(&self.staging, Some((_, sw, sh)) if *sw == w && *sh == h);
                    if need_new {
                        let sdesc = D3D11_TEXTURE2D_DESC {
                            Width: w,
                            Height: h,
                            MipLevels: 1,
                            ArraySize: 1,
                            Format: desc.Format,
                            SampleDesc: desc.SampleDesc,
                            Usage: D3D11_USAGE_STAGING,
                            BindFlags: 0,
                            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                            MiscFlags: 0,
                        };
                        let mut tex = None;
                        self.device.CreateTexture2D(&sdesc, None, Some(&mut tex))?;
                        self.staging =
                            Some((tex.ok_or_else(|| anyhow!("no staging texture"))?, w, h));
                    }
                    let staging = &self.staging.as_ref().unwrap().0;
                    self.context.CopyResource(staging, &texture);
                    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                    self.context
                        .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                    let row = (w * 4) as usize;
                    let mut buf = vec![0u8; row * h as usize];
                    let src = mapped.pData as *const u8;
                    for y in 0..h as usize {
                        std::ptr::copy_nonoverlapping(
                            src.add(y * mapped.RowPitch as usize),
                            buf.as_mut_ptr().add(y * row),
                            row,
                        );
                    }
                    self.context.Unmap(staging, 0);
                    let changed = match &self.last {
                        Some(prev) => prev.len() != buf.len() || prev != &buf,
                        None => true,
                    };
                    if changed || self.last.is_none() {
                        self.last = Some(buf.clone());
                        screen.publish(w, h, buf, changed, self.origin);
                    }
                    Ok(())
                })();
                let _ = self.dup.ReleaseFrame();
                result
            }
        }
    }
}

mod gdi {
    use super::{signatures_differ, Frame, Screen};
    use std::time::{Duration, Instant};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    pub fn grab() -> Option<(u32, u32, Vec<u8>)> {
        unsafe {
            let w = GetSystemMetrics(SM_CXSCREEN);
            let h = GetSystemMetrics(SM_CYSCREEN);
            if w <= 0 || h <= 0 {
                return None;
            }
            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            let bmp = CreateCompatibleBitmap(screen_dc, w, h);
            let old = SelectObject(mem_dc, bmp.into());
            let ok = BitBlt(
                mem_dc,
                0,
                0,
                w,
                h,
                Some(screen_dc),
                0,
                0,
                SRCCOPY | CAPTUREBLT,
            )
            .is_ok();
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut buf = vec![0u8; (w * h * 4) as usize];
            let lines = GetDIBits(
                mem_dc,
                bmp,
                0,
                h as u32,
                Some(buf.as_mut_ptr() as *mut _),
                &mut info,
                DIB_RGB_COLORS,
            );
            SelectObject(mem_dc, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            if !ok || lines == 0 {
                return None;
            }
            Some((w as u32, h as u32, buf))
        }
    }

    /// Poll with BitBlt for `duration`, then return so the caller can retry DXGI.
    pub fn run(screen: &Screen, interval: Duration, duration: Duration) {
        let until = Instant::now() + duration;
        let mut prev: Option<[u8; 256]> = None;
        while Instant::now() < until {
            let t = Instant::now();
            if let Some((w, h, buf)) = grab() {
                let f = Frame::from_bgra(w, h, buf);
                let sig = f.signature(None);
                let changed = prev.map(|p| signatures_differ(&p, &sig)).unwrap_or(true);
                prev = Some(sig);
                let bgra = std::sync::Arc::try_unwrap(f.bgra).unwrap_or_else(|a| (*a).clone());
                screen.publish(w, h, bgra, changed, (0, 0));
            }
            let spent = t.elapsed();
            if spent < interval {
                std::thread::sleep(interval - spent);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, v: u8) -> Frame {
        Frame::from_bgra(w, h, vec![v; (w * h * 4) as usize])
    }

    #[test]
    fn signature_detects_region_changes_only_inside_region() {
        let a = solid(64, 64, 10);
        let mut px = vec![10u8; 64 * 64 * 4];
        // Paint the bottom-right quarter white.
        for y in 32..64 {
            for x in 32..64 {
                let i = (y * 64 + x) * 4;
                px[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        let b = Frame::from_bgra(64, 64, px);
        let top_left = Some(Rect {
            x: 0,
            y: 0,
            w: 32,
            h: 32,
        });
        let bottom_right = Some(Rect {
            x: 32,
            y: 32,
            w: 32,
            h: 32,
        });
        assert!(!signatures_differ(
            &a.signature(top_left),
            &b.signature(top_left)
        ));
        assert!(signatures_differ(
            &a.signature(bottom_right),
            &b.signature(bottom_right)
        ));
        assert!(signatures_differ(&a.signature(None), &b.signature(None)));
    }

    #[test]
    fn rect_clamps_and_orders_corners() {
        let r = Rect::from_corners(50, 40, 10, 5);
        assert_eq!(
            r,
            Rect {
                x: 10,
                y: 5,
                w: 40,
                h: 35
            }
        );
        let c = Rect {
            x: -5,
            y: 90,
            w: 20,
            h: 20,
        }
        .clamp_to(100, 100);
        assert_eq!(
            c,
            Rect {
                x: 0,
                y: 90,
                w: 15,
                h: 10
            }
        );
    }

    #[test]
    fn wait_settled_returns_fast_when_nothing_changes() {
        let s = Screen::fixed(solid(8, 8, 1));
        let t = Instant::now();
        let f = s.wait_settled(
            Instant::now(),
            Duration::from_millis(100),
            Duration::from_secs(2),
        );
        assert!(f.is_some());
        assert!(t.elapsed() < Duration::from_millis(900));
    }

    #[test]
    fn wait_settled_waits_for_quiet_after_change() {
        let s = Screen::fixed(solid(8, 8, 1));
        let since = Instant::now();
        let s2 = s.clone();
        std::thread::spawn(move || {
            for v in 2..6u8 {
                std::thread::sleep(Duration::from_millis(40));
                s2.push_frame(solid(8, 8, v * 20));
            }
        });
        let f = s
            .wait_settled(since, Duration::from_millis(120), Duration::from_secs(3))
            .unwrap();
        // The last pushed frame (value 100) must be the one we settle on.
        assert_eq!(f.bgra[0], 100);
    }

    #[test]
    fn small_animation_does_not_block_settling() {
        let s = Screen::fixed(solid(480, 270, 10));
        let s2 = s.clone();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop2 = stop.clone();
        // A "spinner": one small square keeps flipping.
        std::thread::spawn(move || {
            let mut on = false;
            while !stop2.load(std::sync::atomic::Ordering::SeqCst) {
                on = !on;
                let mut px = vec![10u8; 480 * 270 * 4];
                if on {
                    for y in 0..10 {
                        for x in 0..10 {
                            let i = (y * 480 + x) * 4;
                            px[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
                        }
                    }
                }
                s2.push_frame(Frame::from_bgra(480, 270, px));
                std::thread::sleep(Duration::from_millis(30));
            }
        });
        std::thread::sleep(Duration::from_millis(100));
        let t = Instant::now();
        s.wait_settled(
            Instant::now(),
            Duration::from_millis(120),
            Duration::from_secs(3),
        );
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let waited = t.elapsed();
        assert!(
            waited < Duration::from_millis(900),
            "waited {waited:?} on a tiny animation"
        );
    }

    #[test]
    fn coarse_grid_size() {
        let g = coarse_grid(&solid(1920, 1080, 128));
        assert_eq!(g.len(), (GRID_W * GRID_H) as usize);
        assert!(g.iter().all(|v| (v.abs_diff(128)) <= 1));
    }

    #[test]
    fn wait_change_sees_a_change() {
        let s = Screen::fixed(solid(8, 8, 1));
        let s2 = s.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            s2.push_frame(solid(8, 8, 200));
        });
        let (f, changed) = s.wait_change(None, Duration::from_secs(2));
        assert!(changed);
        assert_eq!(f.unwrap().bgra[0], 200);
        let (_, changed) = s.wait_change(None, Duration::from_millis(100));
        assert!(!changed);
    }
}
