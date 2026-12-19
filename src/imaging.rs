//! Screenshot scaling, encoding and the mapping between Claude's image space and the screen.

use crate::capture::{Frame, Rect};
use base64::Engine;

/// Model image limits for the computer toolset (Claude 4.7 and later).
pub const MAX_EDGE: u32 = 2576;
pub const MAX_VISUAL_TOKENS: u32 = 4784;

pub fn visual_tokens(w: u32, h: u32) -> u32 {
    w.div_ceil(28) * h.div_ceil(28)
}

/// Largest size with the screen's aspect ratio whose long edge is at most `max_edge`
/// and which fits the model's image limits (the toolset rejects oversized images).
pub fn fit_size(w: u32, h: u32, max_edge: u32) -> (u32, u32) {
    let max_edge = max_edge.clamp(1, MAX_EDGE);
    let fits = |a: u32, b: u32| {
        a.div_ceil(28) * 28 <= MAX_EDGE
            && b.div_ceil(28) * 28 <= MAX_EDGE
            && visual_tokens(a, b) <= MAX_VISUAL_TOKENS
    };
    let long = w.max(h).max(1) as f64;
    let mut scale = (max_edge as f64 / long).min(1.0);
    loop {
        let a = ((w as f64 * scale).round() as u32).max(1);
        let b = ((h as f64 * scale).round() as u32).max(1);
        if fits(a, b) || scale < 0.05 {
            return (a, b);
        }
        scale *= 0.98;
    }
}

/// Maps between the screenshot Claude sees and real screen pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    pub screen_w: u32,
    pub screen_h: u32,
    pub image_w: u32,
    pub image_h: u32,
    /// Monitor top-left in virtual-desktop coordinates.
    pub origin: (i32, i32),
}

impl Geometry {
    pub fn new(screen_w: u32, screen_h: u32, max_edge: u32, origin: (i32, i32)) -> Geometry {
        let (image_w, image_h) = fit_size(screen_w, screen_h, max_edge);
        Geometry {
            screen_w,
            screen_h,
            image_w,
            image_h,
            origin,
        }
    }

    /// Image coordinates -> absolute screen (virtual desktop) coordinates.
    pub fn to_screen(&self, x: f64, y: f64) -> (i32, i32) {
        let x = x.clamp(0.0, (self.image_w - 1) as f64);
        let y = y.clamp(0.0, (self.image_h - 1) as f64);
        let sx = (x + 0.5) * self.screen_w as f64 / self.image_w as f64;
        let sy = (y + 0.5) * self.screen_h as f64 / self.image_h as f64;
        (
            self.origin.0 + (sx as i32).min(self.screen_w as i32 - 1),
            self.origin.1 + (sy as i32).min(self.screen_h as i32 - 1),
        )
    }

    /// Absolute screen coordinates -> image coordinates.
    pub fn to_image(&self, x: i32, y: i32) -> (i32, i32) {
        let lx = (x - self.origin.0) as f64;
        let ly = (y - self.origin.1) as f64;
        (
            (lx * self.image_w as f64 / self.screen_w as f64).floor() as i32,
            (ly * self.image_h as f64 / self.screen_h as f64).floor() as i32,
        )
    }

    /// Image-space rectangle -> monitor-local screen rectangle.
    pub fn rect_to_screen(&self, r: Rect) -> Rect {
        let sx = self.screen_w as f64 / self.image_w as f64;
        let sy = self.screen_h as f64 / self.image_h as f64;
        Rect {
            x: (r.x as f64 * sx) as i32,
            y: (r.y as f64 * sy) as i32,
            w: ((r.w as f64 * sx).ceil() as i32).max(1),
            h: ((r.h as f64 * sy).ceil() as i32).max(1),
        }
        .clamp_to(self.screen_w as i32, self.screen_h as i32)
    }
}

/// Crop `region` (monitor pixels; whole frame when None) and scale it to `out_w` x `out_h`,
/// producing tightly packed RGB. Downscaling averages boxes of source pixels (sharp text,
/// no aliasing); upscaling is bilinear.
pub fn scale_rgb(frame: &Frame, region: Option<Rect>, out_w: u32, out_h: u32) -> Vec<u8> {
    let r = region
        .unwrap_or(Rect {
            x: 0,
            y: 0,
            w: frame.width as i32,
            h: frame.height as i32,
        })
        .clamp_to(frame.width as i32, frame.height as i32);
    let (rw, rh) = (r.w.max(1) as usize, r.h.max(1) as usize);
    let (ow, oh) = (out_w.max(1) as usize, out_h.max(1) as usize);
    let stride = frame.width as usize * 4;
    let src = &frame.bgra;
    let mut out = vec![0u8; ow * oh * 3];
    if rw >= ow && rh >= oh {
        for oy in 0..oh {
            let y0 = r.y as usize + oy * rh / oh;
            let y1 = (r.y as usize + (oy + 1) * rh / oh).max(y0 + 1);
            for ox in 0..ow {
                let x0 = r.x as usize + ox * rw / ow;
                let x1 = (r.x as usize + (ox + 1) * rw / ow).max(x0 + 1);
                let (mut b, mut g, mut rr, mut n) = (0u32, 0u32, 0u32, 0u32);
                for y in y0..y1 {
                    let row = &src[y * stride..];
                    for x in x0..x1 {
                        let p = &row[x * 4..x * 4 + 3];
                        b += p[0] as u32;
                        g += p[1] as u32;
                        rr += p[2] as u32;
                        n += 1;
                    }
                }
                let o = (oy * ow + ox) * 3;
                out[o] = (rr / n) as u8;
                out[o + 1] = (g / n) as u8;
                out[o + 2] = (b / n) as u8;
            }
        }
    } else {
        for oy in 0..oh {
            let fy = ((oy as f64 + 0.5) * rh as f64 / oh as f64 - 0.5).clamp(0.0, (rh - 1) as f64);
            let y0 = fy.floor() as usize;
            let y1 = (y0 + 1).min(rh - 1);
            let ty = fy - y0 as f64;
            for ox in 0..ow {
                let fx =
                    ((ox as f64 + 0.5) * rw as f64 / ow as f64 - 0.5).clamp(0.0, (rw - 1) as f64);
                let x0 = fx.floor() as usize;
                let x1 = (x0 + 1).min(rw - 1);
                let tx = fx - x0 as f64;
                let px = |x: usize, y: usize, c: usize| {
                    src[(r.y as usize + y) * stride + (r.x as usize + x) * 4 + c] as f64
                };
                let o = (oy * ow + ox) * 3;
                for (oc, sc) in [(0usize, 2usize), (1, 1), (2, 0)] {
                    let top = px(x0, y0, sc) * (1.0 - tx) + px(x1, y0, sc) * tx;
                    let bot = px(x0, y1, sc) * (1.0 - tx) + px(x1, y1, sc) * tx;
                    out[o + oc] = (top * (1.0 - ty) + bot * ty).round() as u8;
                }
            }
        }
    }
    out
}

pub fn encode_jpeg(rgb: &[u8], w: u32, h: u32, quality: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgb.len() / 8);
    // jpeg-encoder (SIMD) is several times faster than the image crate's encoder.
    let enc = jpeg_encoder::Encoder::new(&mut out, quality);
    if enc
        .encode(rgb, w as u16, h as u16, jpeg_encoder::ColorType::Rgb)
        .is_err()
    {
        out.clear();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
        enc.encode(rgb, w, h, image::ExtendedColorType::Rgb8)
            .expect("jpeg encode");
    }
    out
}

/// A ready-to-send screenshot.
pub struct Shot {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub frame_id: u64,
}

impl Shot {
    pub fn base64(&self) -> String {
        base64::engine::general_purpose::STANDARD.encode(&self.jpeg)
    }
}

/// The whole monitor at the geometry's image size.
pub fn full_shot(frame: &Frame, geo: &Geometry, quality: u8) -> Shot {
    let rgb = scale_rgb(frame, None, geo.image_w, geo.image_h);
    Shot {
        jpeg: encode_jpeg(&rgb, geo.image_w, geo.image_h, quality),
        width: geo.image_w,
        height: geo.image_h,
        frame_id: frame.id,
    }
}

/// A region (image coordinates) at full resolution, scaled to fit the usual screenshot size.
pub fn zoom_shot(frame: &Frame, geo: &Geometry, region_img: Rect, quality: u8) -> Shot {
    let sr = geo.rect_to_screen(region_img);
    let (w, h) = fit_size(sr.w as u32, sr.h as u32, geo.image_w.max(geo.image_h));
    // Upscale small regions so details are readable, but never past the usual size.
    let scale = (geo.image_w as f64 / w as f64)
        .min(geo.image_h as f64 / h as f64)
        .max(1.0);
    let (w, h) = fit_size(
        (w as f64 * scale) as u32,
        (h as f64 * scale) as u32,
        geo.image_w.max(geo.image_h),
    );
    let rgb = scale_rgb(frame, Some(sr), w, h);
    Shot {
        jpeg: encode_jpeg(&rgb, w, h, quality),
        width: w,
        height: h,
        frame_id: frame.id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_size_respects_limits() {
        for (w, h) in [
            (1920, 1080),
            (2560, 1440),
            (3840, 2160),
            (1366, 768),
            (1080, 1920),
            (5120, 1440),
        ] {
            for edge in [1024, 1280, 1920, 2576] {
                let (a, b) = fit_size(w, h, edge);
                assert!(a.max(b) <= edge, "{w}x{h}@{edge} -> {a}x{b}");
                assert!(
                    visual_tokens(a, b) <= MAX_VISUAL_TOKENS,
                    "{w}x{h}@{edge} -> {a}x{b}"
                );
                let ar = w as f64 / h as f64;
                assert!(((a as f64 / b as f64) - ar).abs() / ar < 0.02);
            }
        }
        assert_eq!(fit_size(1280, 720, 1280), (1280, 720));
        assert_eq!(fit_size(1920, 1080, 1280), (1280, 720));
    }

    #[test]
    fn geometry_round_trips() {
        let g = Geometry::new(1920, 1080, 1280, (0, 0));
        assert_eq!((g.image_w, g.image_h), (1280, 720));
        assert_eq!(g.to_screen(0.0, 0.0), (0, 0));
        assert_eq!(g.to_screen(1279.0, 719.0), (1919, 1079));
        assert_eq!(g.to_screen(640.0, 360.0), (960, 540));
        let (x, y) = g.to_image(960, 540);
        assert_eq!((x, y), (640, 360));
        // Out-of-range input is clamped onto the screen.
        assert_eq!(g.to_screen(-50.0, 5000.0), (0, 1079));
        let offset = Geometry::new(1920, 1080, 1280, (-1920, 0));
        assert_eq!(offset.to_screen(0.0, 0.0), (-1920, 0));
        assert_eq!(offset.to_image(-1920, 0), (0, 0));
    }

    #[test]
    fn downscale_averages_and_converts_bgr_to_rgb() {
        // 4x2 frame: left half blue (B=255), right half red (R=255).
        let mut px = Vec::new();
        for _y in 0..2 {
            for x in 0..4 {
                if x < 2 {
                    px.extend_from_slice(&[255, 0, 0, 255])
                } else {
                    px.extend_from_slice(&[0, 0, 255, 255])
                }
            }
        }
        let f = Frame::from_bgra(4, 2, px);
        let rgb = scale_rgb(&f, None, 2, 1);
        assert_eq!(rgb, vec![0, 0, 255, 255, 0, 0]);
    }

    #[test]
    fn zoom_region_is_upscaled_within_limits() {
        let f = Frame::from_bgra(1920, 1080, vec![128; 1920 * 1080 * 4]);
        let g = Geometry::new(1920, 1080, 1280, (0, 0));
        let shot = zoom_shot(&f, &g, Rect::from_corners(100, 100, 420, 280), 70);
        assert!(shot.width <= 1280 && shot.height <= 720);
        assert!(
            shot.width > 320,
            "small regions are enlarged: {}",
            shot.width
        );
        assert!(visual_tokens(shot.width, shot.height) <= MAX_VISUAL_TOKENS);
        assert_eq!(&shot.jpeg[..2], &[0xFF, 0xD8]);
    }
}
