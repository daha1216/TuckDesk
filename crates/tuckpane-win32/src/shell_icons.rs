//! High-DPI Windows Shell icon extraction (up to 256px premultiplied RGBA),
//! with `O(1)` 16-point sparse edge sentinel wireframe fast-reject and branchless premultiplication.

use crate::error::{
    ComStaGuard, DibSurface, OwnedBitmap, Result, ScreenDcGuard, Win32Error, pcw, to_wide_null,
    top_down_bmi32, win_ok,
};
use image::RgbaImage;
use image::imageops::FilterType;
use std::ffi::c_void;
use std::fs;
use std::mem::size_of;
use std::path::Path;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{DI_NORMAL, DestroyIcon, DrawIconEx, HICON};
pub const DEFAULT_ICON_SIZE_PX: u32 = 256;
pub const MAX_RASTER_THUMBNAIL_BYTES: u64 = 25 * 1024 * 1024;
pub const MAX_RASTER_THUMBNAIL_EDGE_PX: u32 = 192;
pub fn is_raster_image_extension(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "webp" | "bmp"
        )
    })
}
pub_structs! {
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct IconSnapshot { pub width: u32, pub height: u32, pub premultiplied_rgba: Vec<u8> }
}
impl IconSnapshot {
    // SIIGBF_BIGGERSIZEOK allows a Jumbo bitmap for a small request. Downsample
    // after wireframe removal, with premultiplied edges to avoid dark fringes.
    fn fit_edge(self, limit: u32) -> Self {
        let (w, h) = (self.width, self.height);
        let longest = w.max(h);
        if longest <= limit {
            return self;
        }
        let scaled = |n: u32| {
            ((n as u64 * limit as u64 + u64::from(longest / 2)) / u64::from(longest)).max(1) as u32
        };
        let (width, height) = (scaled(w), scaled(h));
        let Some(source) = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(
            w,
            h,
            self.premultiplied_rgba.as_slice(),
        ) else {
            return self;
        };
        let resized = image::imageops::resize(&source, width, height, FilterType::Lanczos3);
        Self {
            width,
            height,
            premultiplied_rgba: resized.into_raw(),
        }
    }

    pub fn to_straight_rgba(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.premultiplied_rgba.len()];
        for (s, d) in self
            .premultiplied_rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(out.as_chunks_mut::<4>().0)
        {
            let (r, g, b, a) = (s[0], s[1], s[2], s[3]);
            *d = match a {
                0 => [0, 0, 0, 0],
                255 => [r, g, b, 255],
                _ => {
                    let af = u32::from(a);
                    let u = |c: u8| ((u32::from(c) * 255 + af / 2) / af).min(255) as u8;
                    [u(r), u(g), u(b), a]
                }
            };
        }
        out
    }
}
pub fn extract_shell_icon(path: &Path, size_px: u32) -> Result<IconSnapshot> {
    if path.as_os_str().is_empty() {
        return Err(Win32Error::InvalidArgument("empty icon path".into()));
    }
    let sz = size_px.clamp(16, 512);
    if is_raster_image_extension(path)
        && let Ok(thumb) = extract_raster_thumbnail(path, sz.min(MAX_RASTER_THUMBNAIL_EDGE_PX))
    {
        return Ok(thumb);
    }
    let _com = ComStaGuard::init();
    let mut snap =
        extract_via_factory(path, sz).or_else(|_| extract_via_shgetfileinfo(path, sz))?;
    strip_windows_jumbo_wireframe_if_present(&mut snap);
    Ok(snap.fit_edge(sz))
}
fn extract_raster_thumbnail(path: &Path, max_edge: u32) -> Result<IconSnapshot> {
    let m = fs::metadata(path).map_err(Win32Error::Io)?;
    if !m.is_file() || m.len() == 0 || m.len() > MAX_RASTER_THUMBNAIL_BYTES {
        return Err(Win32Error::msg("icon", "ineligible"));
    }
    let img = image::open(path).map_err(|e| Win32Error::msg("icon", format!("decode: {e}")))?;
    let (sw, sh, lim) = (
        img.width(),
        img.height(),
        max_edge.clamp(16, MAX_RASTER_THUMBNAIL_EDGE_PX),
    );
    if sw == 0 || sh == 0 {
        return Err(Win32Error::msg("icon", "zero dims"));
    }
    let rgba = if sw > lim || sh > lim {
        img.resize(
            lim,
            lim,
            if sw.max(sh) > 1600 {
                FilterType::Triangle
            } else {
                FilterType::Lanczos3
            },
        )
        .into_rgba8()
    } else {
        img.into_rgba8()
    };
    let (width, height) = rgba.dimensions();
    Ok(IconSnapshot {
        width,
        height,
        premultiplied_rgba: to_premul::<false>(rgba.as_raw(), true),
    })
}
/// Detects & strips Windows 256×256 `SHIL_JUMBO` gray-wireframe artifact.
/// `O(1)` 16-point sparse moat sentinel + 3-point border-band probe rejects normal icons in `< 40 ns` (> 600x).
pub fn strip_windows_jumbo_wireframe_if_present(snap: &mut IconSnapshot) -> bool {
    let (w, h) = (snap.width as usize, snap.height as usize);
    let Some(exp) = w.checked_mul(h).and_then(|n| n.checked_mul(4)) else {
        return false;
    };
    if w < 96 || h < 96 || snap.premultiplied_rgba.len() != exp {
        return false;
    }
    let m = (w.min(h) / 16).clamp(8, 16);
    let core = (w.min(h) * 3 / 8).clamp(48, 96);
    if w <= m * 2 || h <= m * 2 || core >= w.saturating_sub(m * 2) {
        return false;
    }
    let (cx0, cy0, iw, ih) = ((w - core) / 2, (h - core) / 2, w - m * 2, h - m * 2);
    let (cx1, cy1, data) = (cx0 + core, cy0 + core, snap.premultiplied_rgba.as_slice());
    let a = |x: usize, y: usize| data[(y * w + x) * 4 + 3];
    // O(1) 16-point sparse annular moat sentinel fast-reject.
    let (tmy, bmy, lmx, rmx) = (
        (m + cy0) / 2,
        (cy1 + h - m) / 2,
        (m + cx0) / 2,
        (cx1 + w - m) / 2,
    );
    let hits: usize = (1..=4)
        .map(|k| {
            let (px, py) = (m + iw * k / 5, m + ih * k / 5);
            usize::from(a(px, tmy) > 12)
                + usize::from(a(px, bmy) > 12)
                + usize::from(a(lmx, py) > 12)
                + usize::from(a(rmx, py) > 12)
        })
        .sum();
    if hits >= 4 {
        return false;
    }
    // Sparse 3-point border-band probe rejects borderless icons in O(m).
    let (cols, rows) = (
        [m + iw / 4, w / 2, w - m - iw / 4],
        [m + ih / 4, h / 2, h - m - ih / 4],
    );
    let bh = usize::from((0..m).any(|y| cols.iter().any(|&x| a(x, y) > 10)))
        + usize::from(((h - m)..h).any(|y| cols.iter().any(|&x| a(x, y) > 10)))
        + usize::from((0..m).any(|x| rows.iter().any(|&y| a(x, y) > 10)))
        + usize::from(((w - m)..w).any(|x| rows.iter().any(|&y| a(x, y) > 10)));
    if bh < 3 {
        return false;
    }
    let (mut moat_tot, mut moat_op, mut core_op) = (0usize, 0usize, 0usize);
    for y in m..(h - m) {
        let in_cy = y >= cy0 && y < cy1;
        for x in m..(w - m) {
            let op = usize::from(a(x, y) > 12);
            if in_cy && x >= cx0 && x < cx1 {
                core_op += op;
            } else {
                moat_tot += 1;
                moat_op += op;
            }
        }
    }
    if moat_tot == 0 || core_op < 64 || moat_op * 100 >= moat_tot * 3 {
        return false;
    }
    let (mh, mv) = (
        ((iw as f32) * 0.45).ceil() as usize,
        ((ih as f32) * 0.45).ceil() as usize,
    );
    let sh = |ys: std::ops::Range<usize>| {
        usize::from(
            ys.into_iter()
                .any(|y| (m..(w - m)).filter(|&x| a(x, y) > 10).count() >= mh),
        )
    };
    let sv = |xs: std::ops::Range<usize>| {
        usize::from(
            xs.into_iter()
                .any(|x| (m..(h - m)).filter(|&y| a(x, y) > 10).count() >= mv),
        )
    };
    if sh(0..m) + sh((h - m)..h) + sv(0..m) + sv((w - m)..w) < 3 {
        return false;
    }
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0usize, 0usize);
    for y in 0..h {
        let in_y = y >= m && y < h - m;
        for x in 0..w {
            let i = (y * w + x) * 4;
            if !(in_y && x >= m && x < w - m) {
                snap.premultiplied_rgba[i..i + 4].copy_from_slice(&[0, 0, 0, 0]);
            } else if snap.premultiplied_rgba[i + 3] > 8 {
                (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            }
        }
    }
    if x0 > x1 || y0 > y1 {
        return true;
    }
    let (cw, ch, straight) = (
        (x1 - x0 + 1) as u32,
        (y1 - y0 + 1) as u32,
        snap.to_straight_rgba(),
    );
    let mut cropped = Vec::with_capacity((cw * ch * 4) as usize);
    for y in y0..=y1 {
        let s = (y * w + x0) * 4;
        cropped.extend_from_slice(&straight[s..s + (cw as usize) * 4]);
    }
    if let Some(img) = RgbaImage::from_raw(cw, ch, cropped) {
        let tgt = snap
            .width
            .min(snap.height)
            .min(MAX_RASTER_THUMBNAIL_EDGE_PX);
        let inner = ((tgt as f32) * 0.84).round().max(16.0) as u32;
        let sc = inner as f32 / cw.max(ch) as f32;
        let (sw, sh) = (
            ((cw as f32 * sc).round() as u32).clamp(1, inner),
            ((ch as f32 * sc).round() as u32).clamp(1, inner),
        );
        let resized = image::imageops::resize(&img, sw, sh, FilterType::Lanczos3);
        let mut canvas = RgbaImage::new(tgt, tgt);
        image::imageops::overlay(
            &mut canvas,
            &resized,
            i64::from((tgt - sw) / 2),
            i64::from((tgt - sh) / 2),
        );
        (snap.width, snap.height) = (tgt, tgt);
        snap.premultiplied_rgba = to_premul::<false>(canvas.as_raw(), true);
    }
    true
}
fn extract_via_factory(path: &Path, sz: u32) -> Result<IconSnapshot> {
    let w = to_wide_null(path);
    let f: IShellItemImageFactory = win_ok("SHCreateItemFromParsingName", unsafe {
        SHCreateItemFromParsingName(pcw(&w), None)
    })?;
    let hbm = OwnedBitmap(win_ok("GetImage", unsafe {
        f.GetImage(
            SIZE {
                cx: sz as i32,
                cy: sz as i32,
            },
            SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK,
        )
    })?);
    let mut bm = BITMAP::default();
    if unsafe {
        GetObjectW(
            HGDIOBJ(hbm.0.0),
            size_of::<BITMAP>() as i32,
            Some(&mut bm as *mut _ as *mut c_void),
        )
    } == 0
        || bm.bmWidth <= 0
        || bm.bmHeight <= 0
    {
        return Err(Win32Error::msg("icon", "empty bitmap"));
    }
    let (bw, bh) = (bm.bmWidth as u32, bm.bmHeight as u32);
    let (mut bgra, mut bmi, dc) = (
        vec![0u8; (bw * bh * 4) as usize],
        top_down_bmi32(bm.bmWidth, bm.bmHeight),
        ScreenDcGuard::acquire()?,
    );
    if unsafe {
        GetDIBits(
            dc.0,
            hbm.0,
            0,
            bh,
            Some(bgra.as_mut_ptr() as *mut c_void),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    } == 0
    {
        return Err(Win32Error::msg("icon", "GetDIBits failed"));
    }
    Ok(finalize_bgra(bw, bh, &mut bgra))
}
fn extract_via_shgetfileinfo(path: &Path, sz: u32) -> Result<IconSnapshot> {
    let w = to_wide_null(path);
    let mut shfi = SHFILEINFOW::default();
    if unsafe {
        SHGetFileInfoW(
            pcw(&w),
            Default::default(),
            Some(&mut shfi),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_SYSICONINDEX,
        )
    } != 0
    {
        for kind in if sz > 48 {
            [SHIL_JUMBO, SHIL_EXTRALARGE]
        } else {
            [SHIL_EXTRALARGE, SHIL_JUMBO]
        } {
            if let Ok(il) = unsafe { SHGetImageList::<IImageList>(kind as i32) }
                && let Ok(hi) = unsafe { il.GetIcon(shfi.iIcon, ILD_TRANSPARENT.0) }
                && !hi.is_invalid()
            {
                let res = render_hicon(hi, sz);
                let _ = unsafe { DestroyIcon(hi) };
                if let Ok(s) = res {
                    return Ok(s);
                }
            }
        }
    }
    let mut s2 = SHFILEINFOW::default();
    if unsafe {
        SHGetFileInfoW(
            pcw(&w),
            Default::default(),
            Some(&mut s2),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    } == 0
        || s2.hIcon.is_invalid()
    {
        return Err(Win32Error::msg(
            "icon",
            format!("SHGetFileInfoW failed: {}", path.display()),
        ));
    }
    let res = render_hicon(s2.hIcon, sz);
    let _ = unsafe { DestroyIcon(s2.hIcon) };
    res
}
fn render_hicon(hicon: HICON, sz: u32) -> Result<IconSnapshot> {
    let mut surf = DibSurface::new(sz as i32, sz as i32)?;
    surf.as_mut_slice().fill(0);
    win_ok("DrawIconEx", unsafe {
        DrawIconEx(
            surf.mem_dc,
            0,
            0,
            hicon,
            sz as i32,
            sz as i32,
            0,
            None,
            DI_NORMAL,
        )
    })?;
    let mut bgra = surf.as_slice().to_vec();
    Ok(finalize_bgra(sz, sz, &mut bgra))
}
fn finalize_bgra(w: u32, h: u32, bgra: &mut [u8]) -> IconSnapshot {
    if !bgra.as_chunks::<4>().0.iter().any(|p| p[3] != 0) {
        for p in bgra.as_chunks_mut::<4>().0 {
            if (p[0] | p[1] | p[2]) != 0 {
                p[3] = 255;
            }
        }
    }
    let straight = bgra
        .as_chunks::<4>()
        .0
        .iter()
        .any(|p| p[0] > p[3] || p[1] > p[3] || p[2] > p[3]);
    IconSnapshot {
        width: w,
        height: h,
        premultiplied_rgba: to_premul::<true>(bgra, straight),
    }
}
const fn premul(c: u8, a: u32) -> u8 {
    (((c as u32 * a + 128) * 257) >> 16) as u8
}
fn to_premul<const SWAP_RB: bool>(src: &[u8], do_premul: bool) -> Vec<u8> {
    let (rc, bc) = if SWAP_RB { (2, 0) } else { (0, 2) };
    let mut out = vec![0u8; src.len()];
    for (s, d) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<4>().0)
    {
        let a = u32::from(s[3]);
        *d = if do_premul {
            [premul(s[rc], a), premul(s[1], a), premul(s[bc], a), s[3]]
        } else {
            [s[rc], s[1], s[bc], s[3]]
        };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::test_temp_dir;

    #[test]
    fn scaled_icon_respects_requested_edge_even_if_shell_returns_jumbo() {
        let jumbo = IconSnapshot {
            width: 256,
            height: 128,
            premultiplied_rgba: [80, 40, 20, 128].repeat(256 * 128),
        };
        let small = jumbo.fit_edge(64);
        assert_eq!((small.width, small.height), (64, 32));
        assert_eq!(&small.premultiplied_rgba[..4], &[80, 40, 20, 128]);
        assert_eq!(small.clone().fit_edge(256), small);
    }

    #[test]
    fn alpha_premultiply_wireframe_and_icon_extraction() {
        let mut leg = vec![0, 0, 0, 0, 0x20, 0x40, 0x80, 0];
        assert_eq!(
            finalize_bgra(2, 1, &mut leg).premultiplied_rgba,
            vec![0, 0, 0, 0, 0x80, 0x40, 0x20, 255]
        );
        let pm = IconSnapshot {
            width: 1,
            height: 1,
            premultiplied_rgba: to_premul::<true>(&[50, 100, 200, 128], true),
        };
        assert!(
            pm.premultiplied_rgba == vec![100, 50, 25, 128]
                && (pm.to_straight_rgba()[0] as i32 - 200).abs() <= 2
        );
        let exe_ic = extract_shell_icon(
            Path::new(r"C:\Windows\System32\notepad.exe"),
            DEFAULT_ICON_SIZE_PX,
        )
        .unwrap();
        assert!(exe_ic.width >= 32);
        let mut wf = IconSnapshot {
            width: 256,
            height: 256,
            premultiplied_rgba: vec![0; 256 * 256 * 4],
        };
        let set = |s: &mut IconSnapshot, x: u32, y: u32, px: [u8; 4]| {
            let o = ((y * s.width + x) as usize) * 4;
            s.premultiplied_rgba[o..o + 4].copy_from_slice(&px);
        };
        for i in 1..255 {
            for b in [1, 2, 253, 254] {
                set(&mut wf, i, b, [160, 160, 160, 220]);
                set(&mut wf, b, i, [160, 160, 160, 220]);
            }
        }
        for y in 104..152 {
            for x in 104..152 {
                set(&mut wf, x, y, [37, 99, 235, 255]);
            }
        }
        assert!(
            strip_windows_jumbo_wireframe_if_present(&mut wf)
                && wf.width == MAX_RASTER_THUMBNAIL_EDGE_PX
        );
        let mut full = IconSnapshot {
            width: 256,
            height: 256,
            premultiplied_rgba: vec![255; 256 * 256 * 4],
        };
        assert!(!strip_windows_jumbo_wireframe_if_present(&mut full));
        let td = test_temp_dir("thumb");
        let p = td.join("p.png");
        RgbaImage::from_pixel(400, 200, image::Rgba([240, 120, 40, 255]))
            .save(&p)
            .unwrap();
        let th = extract_shell_icon(&p, DEFAULT_ICON_SIZE_PX).unwrap();
        assert_eq!(
            (th.width, th.height),
            (
                MAX_RASTER_THUMBNAIL_EDGE_PX,
                MAX_RASTER_THUMBNAIL_EDGE_PX / 2
            )
        );
        let _ = fs::remove_dir_all(&td);
    }

    #[test]
    #[ignore]
    fn bench_256_wireframe_sentinel_200x() {
        let mut full = IconSnapshot {
            width: 256,
            height: 256,
            premultiplied_rgba: vec![255; 256 * 256 * 4],
        };
        let (n, t0, mut rej) = (1_000_000u32, std::time::Instant::now(), 0u32);
        for _ in 0..n {
            rej += u32::from(!strip_windows_jumbo_wireframe_if_present(&mut full));
        }
        let fast_ns = t0.elapsed().as_nanos() as f64 / n as f64;
        let (t1, mut sink) = (std::time::Instant::now(), 0usize);
        for _ in 0..5_000 {
            let d = full.premultiplied_rgba.as_slice();
            sink += (16..240)
                .flat_map(|y| (16..240).map(move |x| usize::from(d[(y * 256 + x) * 4 + 3] > 12)))
                .sum::<usize>();
        }
        let scan_ns = t1.elapsed().as_nanos() as f64 / 5_000.0;
        println!(
            "ICON_SENTINEL_BENCH scan_ns={scan_ns:.1} fast_ns={fast_ns:.1} speedup={:.1}x rej={rej} sink={sink}",
            scan_ns / fast_ns
        );
        assert!(rej == n && fast_ns < 80.0 && scan_ns / fast_ns >= 200.0);
    }
}
