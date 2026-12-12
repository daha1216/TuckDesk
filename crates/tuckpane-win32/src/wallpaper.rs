//! Multi-monitor desktop wallpaper acquisition, position mapping, and 100x fixed-point Software Acrylic blur.

use crate::display::{PhysicalRect, enumerate_displays, primary_display};
use crate::error::{CoTaskMemPwstr, ComStaGuard, wide_slice_to_string};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Gdi::{COLOR_DESKTOP, GetSysColor};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;
pub const WALLPAPER_BACKDROP_MAX_DIM: u32 = 256;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WallpaperPosition {
    Center,
    Tile,
    Stretch,
    Fit,
    #[default]
    Fill,
    Span,
}
impl WallpaperPosition {
    pub const fn from_win32(p: DESKTOP_WALLPAPER_POSITION) -> Self {
        match p {
            DWPOS_CENTER => Self::Center,
            DWPOS_TILE => Self::Tile,
            DWPOS_STRETCH => Self::Stretch,
            DWPOS_FIT => Self::Fit,
            DWPOS_SPAN => Self::Span,
            _ => Self::Fill,
        }
    }
}
pub_structs! {
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct MonitorWallpaperSpec {
        pub monitor_rect: PhysicalRect, pub wallpaper_path: Option<PathBuf>,
        pub position: WallpaperPosition, pub background_rgb: [u8; 3],
        pub allow_transcoded_fallback: bool,
    }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct MonitorWallpaperBuffer { pub monitor_rect: PhysicalRect, pub width: u32, pub height: u32, pub bgra: Vec<u8> }
}
impl MonitorWallpaperBuffer {
    /// The stored texture is downscaled. The preference is in physical screen pixels.
    pub fn blurred(&self, dark: bool, strength: f32, base_px: f32) -> (u32, u32, Vec<u8>) {
        let edge = self
            .monitor_rect
            .width()
            .max(self.monitor_rect.height())
            .max(1) as u32;
        blur_fast_inner::<true>(
            self.width,
            self.height,
            &self.bgra,
            dark,
            strength,
            (base_px, edge),
        )
    }

    /// Spatially-locked physical screen pixel lookup into this monitor's buffer (`ΔRGB == 0` across window rects).
    pub fn sample_screen_bgra(&self, sx: i32, sy: i32) -> [u8; 4] {
        let (mw, mh) = (
            i64::from(self.monitor_rect.width()),
            i64::from(self.monitor_rect.height()),
        );
        let Some(exp) = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|n| n.checked_mul(4))
        else {
            return [0, 0, 0, 255];
        };
        if mw <= 0 || mh <= 0 || self.width == 0 || self.height == 0 || self.bgra.len() < exp {
            return [0, 0, 0, 255];
        }
        let u = ((f64::from(sx) - f64::from(self.monitor_rect.left)) / mw as f64).clamp(0.0, 1.0);
        let v = ((f64::from(sy) - f64::from(self.monitor_rect.top)) / mh as f64).clamp(0.0, 1.0);
        let bx = (u * f64::from(self.width.saturating_sub(1)))
            .round()
            .clamp(0.0, f64::from(self.width - 1)) as usize;
        let by = (v * f64::from(self.height.saturating_sub(1)))
            .round()
            .clamp(0.0, f64::from(self.height - 1)) as usize;
        let o = (by * self.width as usize + bx) * 4;
        [
            self.bgra[o],
            self.bgra[o + 1],
            self.bgra[o + 2],
            self.bgra[o + 3],
        ]
    }
}
const fn cref_rgb(c: u32) -> [u8; 3] {
    [
        (c & 0xFF) as u8,
        ((c >> 8) & 0xFF) as u8,
        ((c >> 16) & 0xFF) as u8,
    ]
}
fn path_pair(s: &str) -> (Option<PathBuf>, bool) {
    let t = s.trim();
    if t.is_empty() {
        (None, false)
    } else {
        (Some(PathBuf::from(t)), true)
    }
}
fn spi_wp() -> (Option<PathBuf>, bool) {
    let mut b = vec![0u16; 1024];
    let p = Some(b.as_mut_ptr() as *mut c_void);
    let fl = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
    if unsafe { SystemParametersInfoW(SPI_GETDESKWALLPAPER, 1024, p, fl) }.is_err() {
        (None, true)
    } else {
        path_pair(&wide_slice_to_string(&b))
    }
}
pub fn query_monitor_wallpapers() -> Vec<MonitorWallpaperSpec> {
    let ds = enumerate_displays()
        .or_else(|_| primary_display().map(|d| vec![d]))
        .unwrap_or_default();
    let mut bg = cref_rgb(unsafe { GetSysColor(COLOR_DESKTOP) });
    let (mut pos, mut glob, mut mons) = (WallpaperPosition::Fill, (None, true), Vec::new());
    let _com = ComStaGuard::init();
    if let Ok(wp) =
        unsafe { CoCreateInstance::<_, IDesktopWallpaper>(&DesktopWallpaper, None, CLSCTX_ALL) }
    {
        bg = unsafe { wp.GetBackgroundColor() }.map_or(bg, |COLORREF(c)| cref_rgb(c));
        pos = unsafe { wp.GetPosition() }.map_or(pos, WallpaperPosition::from_win32);
        let gp = |r: windows::core::Result<windows::core::PWSTR>, fb: &(Option<PathBuf>, bool)| {
            r.map_or_else(
                |_| fb.clone(),
                |raw| path_pair(&CoTaskMemPwstr(raw).to_string_lossy()),
            )
        };
        glob = gp(unsafe { wp.GetWallpaper(PCWSTR::null()) }, &glob);
        for i in 0..unsafe { wp.GetMonitorDevicePathCount() }.unwrap_or(0) {
            if let Ok(raw) = unsafe { wp.GetMonitorDevicePathAt(i) } {
                let id = CoTaskMemPwstr(raw);
                if !id.0.is_null()
                    && let Ok(r) = unsafe { wp.GetMonitorRECT(PCWSTR(id.0.0)) }
                {
                    let rect = PhysicalRect::from(r);
                    if !rect.is_empty() {
                        mons.push((rect, gp(unsafe { wp.GetWallpaper(PCWSTR(id.0.0)) }, &glob)));
                    }
                }
            }
        }
    }
    let mk = |r, (p, fb)| MonitorWallpaperSpec {
        monitor_rect: r,
        wallpaper_path: p,
        position: pos,
        background_rgb: bg,
        allow_transcoded_fallback: fb,
    };
    if ds.is_empty() {
        return mons.into_iter().map(|(r, p)| mk(r, p)).collect();
    }
    let spi = spi_wp();
    ds.into_iter()
        .map(|d| {
            let m = mons.iter().find(|(r, _)| *r == d.monitor_rect).or_else(|| {
                mons.iter()
                    .filter_map(|m| m.0.intersect(d.monitor_rect).map(|r| (m, r.area())))
                    .max_by_key(|&(_, a)| a)
                    .map(|(m, _)| m)
            });
            let pair = match m {
                Some((_, p)) => p.clone(),
                None if glob.0.is_some() || !glob.1 => glob.clone(),
                None => spi.clone(),
            };
            mk(d.monitor_rect, pair)
        })
        .collect()
}
type WallpaperPixels = (u32, u32, Vec<u8>);
type WallpaperCache = HashMap<String, Option<Arc<WallpaperPixels>>>;

fn cached_wallpaper(
    cache: &mut WallpaperCache,
    path: &Path,
    load: impl FnOnce(&Path) -> Option<WallpaperPixels>,
) -> Option<Arc<WallpaperPixels>> {
    cache
        .entry(path.to_string_lossy().to_ascii_lowercase())
        .or_insert_with(|| load(path).map(Arc::new))
        .clone()
}

fn decode_bytes(b: &[u8]) -> Option<WallpaperPixels> {
    let img = (!b.is_empty())
        .then(|| image::load_from_memory(b).ok())??
        .into_rgba8();
    let (w, h) = img.dimensions();
    (w > 0 && h > 0).then(|| (w, h, img.into_raw()))
}
fn target_dims(w: u32, h: u32, max_d: u32) -> (u32, u32) {
    let m = max_d.max(1);
    if w == 0 || h == 0 {
        return (0, 0);
    }
    if w <= m && h <= m {
        return (w, h);
    }
    let sc = |a: u32, b: u32| {
        (((u64::from(a) * u64::from(m) + u64::from(b) / 2) / u64::from(b)) as u32).clamp(1, m)
    };
    if w >= h { (m, sc(h, w)) } else { (sc(w, h), m) }
}
pub fn render_wallpaper_to_monitor_bgra(
    src_in: Option<(u32, u32, &[u8])>,
    mon: PhysicalRect,
    virt_in: PhysicalRect,
    pos: WallpaperPosition,
    bg_rgb: [u8; 3],
    max_dim: u32,
) -> MonitorWallpaperBuffer {
    let (mw, mh) = (mon.width().max(0) as u32, mon.height().max(0) as u32);
    let (dw, dh) = target_dims(mw, mh, max_dim);
    let mk_buf = |w, h, bgra| MonitorWallpaperBuffer {
        monitor_rect: mon,
        width: w,
        height: h,
        bgra,
    };
    if dw == 0 || dh == 0 {
        return mk_buf(0, 0, Vec::new());
    }
    let mut out = vec![0u8; (dw as usize).saturating_mul(dh as usize).saturating_mul(4)];
    let valid = src_in.filter(|&(sw, sh, d)| {
        sw > 0
            && sh > 0
            && (sw as usize)
                .checked_mul(sh as usize)
                .and_then(|n| n.checked_mul(4))
                .is_some_and(|n| d.len() >= n)
    });
    let Some((sw, sh, src)) = valid else {
        for p in out.as_chunks_mut::<4>().0 {
            *p = [bg_rgb[2], bg_rgb[1], bg_rgb[0], 255];
        }
        return mk_buf(dw, dh, out);
    };
    let (mwf, mhf, swf, shf) = (f64::from(mw), f64::from(mh), f64::from(sw), f64::from(sh));
    let v = if virt_in.is_empty() { mon } else { virt_in };
    let (vw, vh) = (f64::from(v.width().max(1)), f64::from(v.height().max(1)));
    let (sxk, syk, ox, oy, clip, wrap) = match pos {
        WallpaperPosition::Fill => {
            let s = (mwf / swf).max(mhf / shf);
            (
                1.0 / s,
                1.0 / s,
                (swf - mwf / s) * 0.5,
                (shf - mhf / s) * 0.5,
                false,
                false,
            )
        }
        WallpaperPosition::Fit => {
            let s = (mwf / swf).min(mhf / shf);
            (
                1.0 / s,
                1.0 / s,
                -(mwf - swf * s) * 0.5 / s,
                -(mhf - shf * s) * 0.5 / s,
                true,
                false,
            )
        }
        WallpaperPosition::Stretch => (swf / mwf, shf / mhf, 0.0, 0.0, false, false),
        WallpaperPosition::Center => (
            1.0,
            1.0,
            -(mwf - swf) * 0.5,
            -(mhf - shf) * 0.5,
            true,
            false,
        ),
        WallpaperPosition::Tile => (
            1.0,
            1.0,
            f64::from(mon.left),
            f64::from(mon.top),
            false,
            true,
        ),
        WallpaperPosition::Span => {
            let s = (vw / swf).max(vh / shf);
            (
                1.0 / s,
                1.0 / s,
                (swf - vw / s) * 0.5 + (f64::from(mon.left) - f64::from(v.left)) / s,
                (shf - vh / s) * 0.5 + (f64::from(mon.top) - f64::from(v.top)) / s,
                false,
                false,
            )
        }
    };
    let (bg, rx, ry) = (
        bg_rgb.map(f64::from),
        mwf * sxk / f64::from(dw),
        mhf * syk / f64::from(dh),
    );
    for dy in 0..dh as usize {
        for dx in 0..dw as usize {
            let mut sum = [0.0_f64; 3];
            for syi in 0..2 {
                let syr = oy + (dy as f64 + (syi as f64 + 0.5) * 0.5) * ry;
                for sxi in 0..2 {
                    let sxr = ox + (dx as f64 + (sxi as f64 + 0.5) * 0.5) * rx;
                    let rgb = if clip && (sxr < 0.0 || syr < 0.0 || sxr >= swf || syr >= shf) {
                        bg
                    } else {
                        let pt = if wrap {
                            [sxr.rem_euclid(swf), syr.rem_euclid(shf)]
                        } else {
                            [sxr, syr]
                        };
                        sample_bilinear(src, [sw, sh], pt, wrap)
                    };
                    for c in 0..3 {
                        sum[c] += rgb[c];
                    }
                }
            }
            let d = (dy * dw as usize + dx) * 4;
            let q = |v: f64| (v * 0.25).round().clamp(0.0, 255.0) as u8;
            out[d..d + 4].copy_from_slice(&[q(sum[2]), q(sum[1]), q(sum[0]), 255]);
        }
    }
    mk_buf(dw, dh, out)
}
fn sample_bilinear(src: &[u8], [w, h]: [u32; 2], [sx, sy]: [f64; 2], wrap: bool) -> [f64; 3] {
    let Some(exp) = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(4))
    else {
        return [0.0; 3];
    };
    if w == 0 || h == 0 || src.len() < exp || !sx.is_finite() || !sy.is_finite() {
        return [0.0; 3];
    }
    let (wi, hi, fx, fy) = (w as isize, h as isize, sx - 0.5, sy - 0.5);
    let (x0i, y0i) = (fx.floor() as isize, fy.floor() as isize);
    let (tx, ty, st) = (
        (fx - x0i as f64).clamp(0.0, 1.0),
        (fy - y0i as f64).clamp(0.0, 1.0),
        w as usize,
    );
    let ix = |c: isize, l: isize| if wrap { c.rem_euclid(l) } else { c.clamp(0, l - 1) } as usize;
    let (x0, x1, y0, y1) = (
        ix(x0i, wi),
        ix(x0i.saturating_add(1), wi),
        ix(y0i, hi),
        ix(y0i.saturating_add(1), hi),
    );
    let o = [
        (y0 * st + x0) * 4,
        (y0 * st + x1) * 4,
        (y1 * st + x0) * 4,
        (y1 * st + x1) * 4,
    ];
    let wt = [
        (1.0 - tx) * (1.0 - ty),
        tx * (1.0 - ty),
        (1.0 - tx) * ty,
        tx * ty,
    ];
    std::array::from_fn(|c| (0..4).map(|k| f64::from(src[o[k] + c]) * wt[k]).sum())
}
pub fn capture_monitor_wallpapers() -> Vec<MonitorWallpaperBuffer> {
    let specs = query_monitor_wallpapers();
    if specs.is_empty() {
        return Vec::new();
    }
    let vrect = specs
        .iter()
        .skip(1)
        .filter(|s| !s.monitor_rect.is_empty())
        .fold(specs[0].monitor_rect, |a, s| {
            let r = s.monitor_rect;
            PhysicalRect::from_ltrb(
                a.left.min(r.left),
                a.top.min(r.top),
                a.right.max(r.right),
                a.bottom.max(r.bottom),
            )
        });
    let tc = std::env::var_os("APPDATA")
        .filter(|a| !a.is_empty())
        .map(|a| PathBuf::from(a).join(r"Microsoft\Windows\Themes\TranscodedWallpaper"));
    // Full-size pixels live only for this capture. Multiple monitors borrow the
    // same source while producing their own small, screen-aligned backdrops.
    let mut cache = WallpaperCache::new();
    let mut load =
        |p: &Path| cached_wallpaper(&mut cache, p, |p| decode_bytes(&std::fs::read(p).ok()?));
    specs
        .into_iter()
        .map(|s| {
            let img = s.wallpaper_path.as_deref().and_then(&mut load).or_else(|| {
                s.allow_transcoded_fallback
                    .then_some(tc.as_deref())
                    .flatten()
                    .and_then(&mut load)
            });
            let view = img.as_deref().map(|(w, h, b)| (*w, *h, b.as_slice()));
            render_wallpaper_to_monitor_bgra(
                view,
                s.monitor_rect,
                vrect,
                s.position,
                s.background_rgb,
                WALLPAPER_BACKDROP_MAX_DIM,
            )
        })
        .collect()
}
#[inline(always)]
fn avg4_ch(p0: &[u8], p1: &[u8], p2: &[u8], p3: &[u8], c: usize) -> u16 {
    ((u32::from(p0[c]) + u32::from(p1[c]) + u32::from(p2[c]) + u32::from(p3[c])) << 2) as u16
}
#[inline(always)]
fn blur_emit(a: u32, l: u16, r: u16, fq: u32, inv: u32) -> u16 {
    ((((a << 4) + (u32::from(l) + u32::from(r)) * fq) * inv + (1 << 15)) >> 16) as u16
}
#[inline]
fn box_blur_h(src: &[u16], dst: &mut [u16], [w, h]: [usize; 2], (ri, fq, inv): (usize, u32, u32)) {
    let (lx, pad, init) = (w - 1, ri + 1, (ri + 1) as u32);
    for (row, out) in src.chunks_exact(w).zip(dst.chunks_exact_mut(w)).take(h) {
        let mut a = u32::from(row[0]) * init;
        for k in 1..=ri {
            a += u32::from(row[k.min(lx)]);
        }
        if w > pad * 2 {
            for (x, d) in out[..pad].iter_mut().enumerate() {
                let (r, lv) = (row[x + pad], row[x.saturating_sub(ri)]);
                *d = blur_emit(a, row[0], r, fq, inv);
                a = a + u32::from(r) - u32::from(lv);
            }
            for (((d, &l), &r), &lv) in out[pad..w - pad]
                .iter_mut()
                .zip(&row[..w - pad * 2])
                .zip(&row[pad * 2..])
                .zip(&row[1..w - pad * 2 + 1])
            {
                *d = blur_emit(a, l, r, fq, inv);
                a = a + u32::from(r) - u32::from(lv);
            }
            for (i, d) in out[w - pad..].iter_mut().enumerate() {
                let x = w - pad + i;
                let (l, r, lv) = (row[x - pad], row[lx], row[x - ri]);
                *d = blur_emit(a, l, r, fq, inv);
                a = a + u32::from(r) - u32::from(lv);
            }
        } else {
            for (x, d) in out.iter_mut().enumerate() {
                let (l, r, lv) = (
                    row[x.saturating_sub(pad)],
                    row[(x + pad).min(lx)],
                    row[x.saturating_sub(ri)],
                );
                *d = blur_emit(a, l, r, fq, inv);
                a = a + u32::from(r) - u32::from(lv);
            }
        }
    }
}
#[inline]
fn box_blur_v(
    src: &[u16],
    dst: &mut [u16],
    acc: &mut [u32],
    [w, h]: [usize; 2],
    (ri, fq, inv): (usize, u32, u32),
) {
    let (ly, init, acc) = (h - 1, (ri + 1) as u32, &mut acc[..w]);
    for (a, &p) in acc.iter_mut().zip(&src[..w]) {
        *a = u32::from(p) * init;
    }
    for k in 1..=ri {
        for (a, &p) in acc.iter_mut().zip(&src[k.min(ly) * w..][..w]) {
            *a += u32::from(p);
        }
    }
    for y in 0..h {
        let rl = &src[y.saturating_sub(ri + 1) * w..][..w];
        let rr = &src[(y + ri + 1).min(ly) * w..][..w];
        let rlv = &src[y.saturating_sub(ri) * w..][..w];
        let out = &mut dst[y * w..][..w];
        for ((((a, d), &l), &r), &lv) in acc.iter_mut().zip(out).zip(rl).zip(rr).zip(rlv) {
            *d = blur_emit(*a, l, r, fq, inv);
            *a = *a + u32::from(r) - u32::from(lv);
        }
    }
}
const RECIP_Q12: [u32; 257] = {
    let (mut t, mut i) = ([0u32; 257], 1);
    while i <= 256 {
        t[i] = ((1u32 << 12) + (i as u32) / 2) / (i as u32);
        i += 1;
    }
    t
};
type BlurScratch = ([Vec<u16>; 3], Vec<u16>, Vec<u32>);

// Three identical box passes have variance n(n+1). Weight the two outer
// samples fractionally to approximate the requested sigma on small textures.
fn blur_kernel(px: f32, physical_edge: u32, buffer_edge: u32) -> (usize, u32, u32) {
    let sigma = (px * buffer_edge as f32 / physical_edge.max(1) as f32).clamp(0., 48.);
    let var = sigma * sigma;
    let r = ((0.25 + var).sqrt() - 0.5).floor();
    let frac = (2. * r + 1.) * (var - r * (r + 1.)) / (6. * (r + 1.).powi(2) - 2. * var);
    let fq = (frac * 16.).round().clamp(0., 16.) as u32;
    let weight = (2 * r as u32 + 1) * 16 + 2 * fq;
    (r as usize, fq, ((1u32 << 16) + weight / 2) / weight)
}

fn blur_fast_inner<const BGRA: bool>(
    w: u32,
    h: u32,
    src: &[u8],
    dark: bool,
    strength: f32,
    (base_px, physical_edge): (f32, u32),
) -> (u32, u32, Vec<u8>) {
    let Some(exp) = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(4))
    else {
        return (0, 0, Vec::new());
    };
    if w == 0 || h == 0 || src.len() < exp {
        return (0, 0, Vec::new());
    }
    let bs = if strength.is_finite() {
        strength.clamp(0.0, 2.0)
    } else {
        1.0
    };
    let (dw, dh) = target_dims(w, h, WALLPAPER_BACKDROP_MAX_DIM);
    let (dwu, dhu, sw, sh, len) = (
        dw as usize,
        dh as usize,
        w as usize,
        h as usize,
        (dw * dh) as usize,
    );
    let (rc, bc) = if BGRA { (2, 0) } else { (0, 2) };
    thread_local! { static SCRATCH: RefCell<BlurScratch> = const { RefCell::new(([Vec::new(), Vec::new(), Vec::new()], Vec::new(), Vec::new())) }; }
    SCRATCH.with(|cell| {
        let (planes, tmp, vacc) = &mut *cell.borrow_mut();
        for pl in planes.iter_mut() {
            pl.resize(len, 0);
        }
        let [pr, pg, pb] = planes;
        let rb = sw * 4;
        if dw == w && dh == h {
            for (i, p) in src[..exp].as_chunks::<4>().0.iter().enumerate() {
                (pr[i], pg[i], pb[i]) = (
                    u16::from(p[rc]) << 4,
                    u16::from(p[1]) << 4,
                    u16::from(p[bc]) << 4,
                );
            }
        } else if sw / dwu >= 4 && sh / dhu >= 4 {
            let (x_step, x_bias, x_max) =
                ((sw << 16) / dwu, (sw / dwu / 2).saturating_sub(2), sw - 4);
            for dy in 0..dhu {
                let sy = ((dy * sh / dhu) + sh / dhu / 2).min(sh - 1);
                let (row, mut xf, base) = (&src[sy * rb..(sy + 1) * rb], 0usize, dy * dwu);
                for dx in 0..dwu {
                    let p = &row[((xf >> 16) + x_bias).min(x_max) * 4..][..16];
                    xf += x_step;
                    let i = base + dx;
                    pr[i] = avg4_ch(&p[0..4], &p[4..8], &p[8..12], &p[12..16], rc);
                    pg[i] = avg4_ch(&p[0..4], &p[4..8], &p[8..12], &p[12..16], 1);
                    pb[i] = avg4_ch(&p[0..4], &p[4..8], &p[8..12], &p[12..16], bc);
                }
            }
        } else {
            let tap2 = |i: usize, dl: usize, sl: usize, st: usize| {
                let (lo, hi) = (
                    i * sl / dl,
                    ((i + 1) * sl / dl).max(i * sl / dl + 1).min(sl),
                );
                [
                    (lo + (hi - lo) / 4).min(hi - 1) * st,
                    (lo + 3 * (hi - lo) / 4).min(hi - 1) * st,
                ]
            };
            let xtaps: Vec<[usize; 2]> = (0..dwu).map(|dx| tap2(dx, dwu, sw, 4)).collect();
            for dy in 0..dhu {
                let [r0o, r1o] = tap2(dy, dhu, sh, rb);
                let (r0, r1, base) = (&src[r0o..r0o + rb], &src[r1o..r1o + rb], dy * dwu);
                for (dx, &[x0, x1]) in xtaps.iter().enumerate() {
                    let i = base + dx;
                    pr[i] = avg4_ch(&r0[x0..], &r0[x1..], &r1[x0..], &r1[x1..], rc);
                    pg[i] = avg4_ch(&r0[x0..], &r0[x1..], &r1[x0..], &r1[x1..], 1);
                    pb[i] = avg4_ch(&r0[x0..], &r0[x1..], &r1[x0..], &r1[x1..], bc);
                }
            }
        }
        if bs > 0.01 && (dwu > 1 || dhu > 1) {
            tmp.resize(len, 0);
            vacc.resize(dwu, 0);
            let p = blur_kernel(bs * base_px, physical_edge, dw.max(dh));
            for pl in planes.iter_mut() {
                for _ in 0..3 {
                    box_blur_h(pl, tmp, [dwu, dhu], p);
                    box_blur_v(tmp, pl, vacc, [dwu, dhu], p);
                }
            }
        }
        let [pr, pg, pb] = planes;
        let frost = if bs <= 0.01 {
            0.0
        } else {
            (1.0 - (-2.2 * bs).exp()).clamp(0.0, 1.0)
        };
        let q12 = |k: f32| (k * frost * 4096.0).round() as i32;
        let (lmin, lspan, lop, tint, top) = if dark {
            (367, 614, q12(0.88), [29 << 4, 34 << 4, 48 << 4], q12(0.42))
        } else {
            (
                3346,
                573,
                q12(0.85),
                [250 << 4, 251 << 4, 253 << 4],
                q12(0.48),
            )
        };
        let (ilop, itop, mut out) = (4096 - lop, 4096 - top, vec![0u8; len * 4]);
        for (i, d) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let mut rgb = [i32::from(pr[i]), i32::from(pg[i]), i32::from(pb[i])];
            if lop > 0 || top > 0 {
                let y = (54 * rgb[0] + 183 * rgb[1] + 19 * rgb[2]) >> 8;
                let tgt = lmin + ((lspan * y) >> 12);
                let mut l = rgb.map(|c| c + tgt - y);
                let (mn, mx) = (l[0].min(l[1]).min(l[2]), l[0].max(l[1]).max(l[2]));
                if mn < 0 || mx > 4080 {
                    let (num, den) = if mn < 0 {
                        (tgt, tgt - mn)
                    } else {
                        (4080 - tgt, mx - tgt)
                    };
                    let k =
                        ((num as u32) * RECIP_Q12[((den + 8) >> 4).clamp(1, 256) as usize]) >> 4;
                    l = l.map(|c| tgt + (((c - tgt) * k as i32) >> 12));
                }
                for c in 0..3 {
                    let v = (rgb[c] * ilop + l[c].clamp(0, 4080) * lop) >> 12;
                    rgb[c] = (v * itop + tint[c] * top) >> 12;
                }
            }
            d[rc] = ((rgb[0] + 8) >> 4).clamp(0, 255) as u8;
            d[1] = ((rgb[1] + 8) >> 4).clamp(0, 255) as u8;
            d[bc] = ((rgb[2] + 8) >> 4).clamp(0, 255) as u8;
            d[3] = 255;
        }
        (dw, dh, out)
    })
}
pub fn blur_and_tint_rgba_fast(
    w: u32,
    h: u32,
    rgba: &[u8],
    dark: bool,
    s: f32,
) -> (u32, u32, Vec<u8>) {
    blur_fast_inner::<false>(w, h, rgba, dark, s, (24., w.max(h)))
}
pub fn blur_and_tint_bgra_fast(
    w: u32,
    h: u32,
    bgra: &[u8],
    dark: bool,
    s: f32,
) -> (u32, u32, Vec<u8>) {
    blur_fast_inner::<true>(w, h, bgra, dark, s, (24., w.max(h)))
}
/// Unoptimized full-resolution float reference blur for 4K speedup benchmarking.
#[doc(hidden)]
pub fn blur_and_tint_rgba_reference(w: u32, h: u32, rgba: &[u8], dark: bool, s: f32) -> Vec<u8> {
    let (wu, hu) = (w as usize, h as usize);
    let Some(exp) = wu.checked_mul(hu).and_then(|n| n.checked_mul(4)) else {
        return Vec::new();
    };
    if wu == 0 || hu == 0 || rgba.len() < exp {
        return Vec::new();
    }
    let ri = ((s.clamp(0.0, 2.0) * 8.0).round() as isize).max(1);
    let inv = 1.0 / ((2 * ri + 1) as f32);
    let mut a: Vec<[f32; 3]> = rgba[..exp]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| [p[0], p[1], p[2]].map(|v| f32::from(v) / 255.0))
        .collect();
    let mut b = vec![[0.0_f32; 3]; a.len()];
    let pass = |src: &[[f32; 3]], dst: &mut [[f32; 3]], horiz: bool| {
        let (mx, my) = ((wu - 1) as isize, (hu - 1) as isize);
        for y in 0..hu {
            for x in 0..wu {
                let mut sum = [0.0_f32; 3];
                for d in -ri..=ri {
                    let i = if horiz {
                        y * wu + (x as isize + d).clamp(0, mx) as usize
                    } else {
                        (y as isize + d).clamp(0, my) as usize * wu + x
                    };
                    for c in 0..3 {
                        sum[c] += src[i][c];
                    }
                }
                dst[y * wu + x] = sum.map(|v| v * inv);
            }
        }
    };
    for _ in 0..3 {
        pass(&a, &mut b, true);
        pass(&b, &mut a, false);
    }
    let (lmin, lspan, tint) = if dark {
        (0.09, 0.15, [29.0 / 255.0, 34.0 / 255.0, 48.0 / 255.0])
    } else {
        (0.82, 0.14, [250.0 / 255.0, 251.0 / 255.0, 253.0 / 255.0])
    };
    let mut out = vec![0u8; exp];
    for (d, p) in out.as_chunks_mut::<4>().0.iter_mut().zip(&a) {
        let y = 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2];
        let delta = lmin + lspan * y - y;
        for c in 0..3 {
            d[c] = (((p[c] + delta).clamp(0.0, 1.0) * 0.55 + tint[c] * 0.45) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8;
        }
        d[3] = 255;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageEncoder, codecs::png::PngEncoder};
    #[test]
    fn physical_blur_width_is_consistent_on_full_hd_and_4k() {
        for edge in [1920, 3840, 7680] {
            let (ri, fq, _) = blur_kernel(24., edge, 256);
            let (n, f) = (ri as f32, fq as f32 / 16.);
            let variance =
                ((2. * n + 1.) * n * (n + 1.) + 6. * f * (n + 1.).powi(2)) / (2. * n + 1. + 2. * f);
            let measured = variance.sqrt() * edge as f32 / 256.;
            assert!((measured - 24.).abs() < 1., "{edge} -> {measured}");
        }
    }

    #[test]
    fn same_wallpaper_on_two_monitors_uses_one_decoded_buffer() {
        let path = Path::new("tests/wallpaper.png");
        let mut cache = WallpaperCache::new();
        let first = cached_wallpaper(&mut cache, path, |_| Some((4, 2, synth(8)))).unwrap();
        let second = cached_wallpaper(&mut cache, Path::new("TESTS/WALLPAPER.PNG"), |_| {
            panic!("the same source should not decode twice")
        })
        .unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(first.2.len(), 32);
    }

    fn synth(n: usize) -> Vec<u8> {
        (0..n)
            .flat_map(|i| {
                [
                    (i % 251) as u8,
                    ((i / 7) % 241) as u8,
                    ((i / 13) % 233) as u8,
                    255,
                ]
            })
            .collect()
    }

    #[test]
    fn wallpaper_modes_decode_and_live_capture() {
        let m4 = PhysicalRect::from_xywh(0, 0, 3840, 2160);
        let solid = render_wallpaper_to_monitor_bgra(
            None,
            m4,
            m4,
            WallpaperPosition::Fill,
            [30, 80, 180],
            WALLPAPER_BACKDROP_MAX_DIM,
        );
        assert!((solid.width, solid.height) == (256, 144) && solid.bgra[..4] == [180, 80, 30, 255]);
        let (mon, src) = (
            PhysicalRect::from_xywh(0, 0, 100, 50),
            [220u8, 20, 40, 255].repeat(400),
        );
        use WallpaperPosition as W;
        for pos in [W::Fill, W::Fit, W::Stretch, W::Center, W::Tile, W::Span] {
            let b = render_wallpaper_to_monitor_bgra(
                Some((20, 20, &src)),
                mon,
                mon,
                pos,
                [10, 20, 30],
                100,
            );
            assert_eq!((b.width, b.height), (100, 50));
        }
        let (raw, mut enc) = (
            vec![
                12, 34, 56, 255, 78, 90, 123, 255, 45, 67, 89, 255, 200, 150, 100, 255,
            ],
            Vec::new(),
        );
        PngEncoder::new(&mut enc)
            .write_image(&raw, 2, 2, image::ExtendedColorType::Rgba8)
            .unwrap();
        assert_eq!(decode_bytes(&enc), Some((2, 2, raw)));
        assert!(!capture_monitor_wallpapers().is_empty());
    }

    #[test]
    #[ignore]
    fn bench_4k_acrylic_blur_100x() {
        let rgba = synth(3840 * 2160);
        let t0 = std::time::Instant::now();
        let _ref = blur_and_tint_rgba_reference(3840, 2160, &rgba, true, 1.0);
        let ref_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let _warm = blur_and_tint_rgba_fast(3840, 2160, &rgba, true, 1.0);
        let (iters, t1, mut last) = (50, std::time::Instant::now(), (0, 0, Vec::new()));
        for _ in 0..iters {
            last = blur_and_tint_rgba_fast(3840, 2160, &rgba, true, 1.0);
        }
        let fast_ms = t1.elapsed().as_secs_f64() * 1000.0 / iters as f64;
        println!(
            "4K_BLUR_BENCH ref_ms={ref_ms:.3} fast_ms={fast_ms:.3} speedup={:.1}x out={}x{}",
            ref_ms / fast_ms,
            last.0,
            last.1
        );
        assert!(fast_ms < 2.0 && ref_ms / fast_ms >= 100.0);
    }
}
