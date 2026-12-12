//! Formal invariant property tests (`proptest`) & `CE-16/17/18` regressions for `tuckpane-win32`.

use proptest::prelude::*;
use std::ffi::c_void;
use std::mem::size_of;
use std::path::PathBuf;
use tuckpane_win32::display::{DisplayInfo, PhysicalRect, best_display_for_rect};
use tuckpane_win32::shell_icons::{
    IconSnapshot, MAX_RASTER_THUMBNAIL_EDGE_PX, strip_windows_jumbo_wireframe_if_present,
};
use tuckpane_win32::single_instance::{
    COPYDATA_MAGIC, PrimaryLaunchAction, clean_shell_path_arg, decode_copydata_payload,
    decode_copydata_unaligned_bytes, encode_copydata_payload, parse_cli_args,
};
use tuckpane_win32::wallpaper::{
    MonitorWallpaperBuffer, WALLPAPER_BACKDROP_MAX_DIM, WallpaperPosition as WP,
    blur_and_tint_bgra_fast, blur_and_tint_rgba_fast, render_wallpaper_to_monitor_bgra,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
fn grad_rgba([w, h]: [u32; 2], [r0, g0, b0]: [u8; 3], [dr, dg, db]: [u8; 3]) -> Vec<u8> {
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let r = r0.wrapping_add(((x * u32::from(dr)) >> 3) as u8);
            let g = g0.wrapping_add(((y * u32::from(dg)) >> 3) as u8);
            let b = b0.wrapping_add((((x + y) * u32::from(db)) >> 4) as u8);
            out.extend_from_slice(&[r, g, b, 255]);
        }
    }
    out
}
fn lerp_rect(a: PhysicalRect, b: PhysicalRect, t: f64) -> PhysicalRect {
    let f = |u, v| (f64::from(u) + (f64::from(v) - f64::from(u)) * t).round() as i32;
    PhysicalRect::from_ltrb(
        f(a.left, b.left),
        f(a.top, b.top),
        f(a.right, b.right),
        f(a.bottom, b.bottom),
    )
}
fn unaligned_cds(offset: usize, cds: COPYDATASTRUCT) -> Vec<u8> {
    let mut buf = vec![0xAAu8; offset + size_of::<COPYDATASTRUCT>() + 8];
    unsafe { std::ptr::write_unaligned(buf.as_mut_ptr().add(offset).cast(), cds) };
    buf
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn prop_spatial_locked_software_acrylic_zero_delta_rgb(
        ml in -3840i32..=3840, mt in -2160i32..=2160, mw in 320i32..=3840, mh in 240i32..=2160,
        pos in prop::sample::select(vec![WP::Center, WP::Tile, WP::Stretch, WP::Fit, WP::Fill, WP::Span]),
        dark in any::<bool>(),
        strength in prop_oneof![0.0f32..=2.0, Just(f32::NAN), Just(f32::INFINITY), Just(-1.0)],
        rx0 in 0i32..200, ry0 in 0i32..160, rw0 in 60i32..320, rh0 in 60i32..240,
        rx1 in 0i32..200, ry1 in 0i32..160, rw1 in 60i32..320, rh1 in 60i32..240,
        t in 0.0f64..=1.0, r0 in any::<u8>(), g0 in any::<u8>(), b0 in any::<u8>(),
    ) {
        let mon = PhysicalRect::from_xywh(ml, mt, mw, mh);
        let virt = PhysicalRect::from_ltrb(ml.min(-1920), mt.min(0), mon.right.max(1920), mon.bottom.max(1080));
        let src = grad_rgba([48, 32], [r0, g0, b0], [5, 7, 3]);
        let raw = render_wallpaper_to_monitor_bgra(Some((48, 32, &src)), mon, virt, pos, [r0, g0, b0], WALLPAPER_BACKDROP_MAX_DIM);
        prop_assert!(raw.width > 0 && raw.height > 0 && raw.bgra.len() == (raw.width * raw.height * 4) as usize);
        let (bw, bh, bgra) = blur_and_tint_bgra_fast(raw.width, raw.height, &raw.bgra, dark, strength);
        let rgba_in: Vec<u8> = raw.bgra.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
        let (rw, rh, rgba) = blur_and_tint_rgba_fast(raw.width, raw.height, &rgba_in, dark, strength);
        prop_assert!(rw == bw && rh == bh && bgra.len() == raw.bgra.len());
        prop_assert!(rgba.as_chunks::<4>().0.iter().zip(bgra.as_chunks::<4>().0).all(|(a, b)| [a[2], a[1], a[0], a[3]] == *b));
        let bd = MonitorWallpaperBuffer { monitor_rect: mon, width: bw, height: bh, bgra };
        let start = PhysicalRect::from_xywh(ml + rx0, mt + ry0, rw0, rh0).clamp_inside(mon);
        let end = PhysicalRect::from_xywh(ml + rx1, mt + ry1, rw1, rh1).clamp_inside(mon);
        let tr = lerp_rect(start, end, t).clamp_inside(mon);
        prop_assert!(tr.left >= mon.left && tr.right <= mon.right && tr.top >= mon.top && tr.bottom <= mon.bottom);
        for (lx, ly) in [(0, 0), (tr.width() / 2, tr.height() / 2), (tr.width() - 1, tr.height() - 1)] {
            let (sx, sy) = (tr.left + lx, tr.top + ly);
            let p1 = bd.sample_screen_bgra(sx, sy);
            let p2 = bd.sample_screen_bgra(end.left + (sx - end.left), end.top + (sy - end.top));
            prop_assert!(p1 == p2 && p1[3] == 255);
        }
        let _ = bd.sample_screen_bgra(mon.left - 500, mon.bottom + 500);
    }

    #[test]
    fn prop_single_instance_copydata_unaligned_and_cli_unicode_roundtrip(
        offset in 1usize..=7, trunc_cds in 0usize..size_of::<COPYDATASTRUCT>(),
        dir in "[a-zA-Z0-9 _中文Üü\\-]{1,16}", file in "[a-zA-Z0-9 _中文Üü\\-]{1,14}", quote in any::<bool>(),
    ) {
        let (dc, fc) = (dir.trim(), file.trim());
        prop_assume!(!dc.is_empty() && !fc.is_empty());
        let dir_raw = format!(r"C:\Work\{dc}");
        let dir_arg = if quote { format!("\"{dir_raw}\"") } else { dir_raw.clone() };
        let note_a = format!(r"C:\Notes\{fc}.tucknote");
        let args = vec!["--create-organizer-in".into(), dir_arg, note_a.clone(), format!("\"{}\"", note_a.to_uppercase())];
        let payload = encode_copydata_payload(&args).expect("encode");
        let cds = COPYDATASTRUCT { dwData: COPYDATA_MAGIC, cbData: payload.len() as u32, lpData: payload.as_ptr() as *mut c_void };
        let (sz, raw) = (size_of::<COPYDATASTRUCT>(), unaligned_cds(offset, cds));
        let dec = unsafe { decode_copydata_unaligned_bytes(&raw[offset..offset + sz]) }.expect("decode");
        prop_assert_eq!(&dec, &args);
        let trunc_err = unsafe { decode_copydata_unaligned_bytes(&raw[offset..offset + trunc_cds]) }.is_err();
        prop_assert!(trunc_err);
        prop_assert!(decode_copydata_payload(COPYDATA_MAGIC, &payload[..payload.len() / 2]).is_err());
        prop_assert!(decode_copydata_payload(COPYDATA_MAGIC ^ 1, &payload).is_err());
        let req = parse_cli_args(&dec);
        prop_assert!(req.create_organizer_in == Some(PathBuf::from(&dir_raw)) && req.note_files.len() == 1);
    }

    #[test]
    fn prop_jumbo_256_wireframe_strip_and_full_bleed_zero_false_positive(
        cw in 24u32..=72, ch in 24u32..=72, bp in 0u32..=4, ba in 120u8..=255,
        r0 in any::<u8>(), g0 in any::<u8>(), b0 in any::<u8>(), dr in 1u8..=16, dg in 1u8..=16, db in 1u8..=16,
    ) {
        let mut wf = IconSnapshot { width: 256, height: 256, premultiplied_rgba: vec![0; 256 * 256 * 4] };
        let set = |s: &mut IconSnapshot, x: u32, y: u32, px: [u8; 4]| {
            let o = ((y * 256 + x) * 4) as usize;
            s.premultiplied_rgba[o..o + 4].copy_from_slice(&px);
        };
        for i in bp..=(255 - bp) {
            for (x, y) in [(i, bp), (i, 255 - bp), (bp, i), (255 - bp, i)] {
                set(&mut wf, x, y, [140, 140, 140, ba]);
            }
        }
        let (x0, y0) = ((256 - cw) / 2, (256 - ch) / 2);
        let mut bl = IconSnapshot { width: 256, height: 256, premultiplied_rgba: vec![0; 256 * 256 * 4] };
        for y in y0..y0 + ch {
            for x in x0..x0 + cw {
                set(&mut wf, x, y, [r0, g0, b0, 255]);
                set(&mut bl, x, y, [r0, g0, b0, 255]);
            }
        }
        prop_assert!(strip_windows_jumbo_wireframe_if_present(&mut wf));
        prop_assert!((wf.width, wf.height) == (MAX_RASTER_THUMBNAIL_EDGE_PX, MAX_RASTER_THUMBNAIL_EDGE_PX) && wf.premultiplied_rgba[3] == 0);
        let raw = grad_rgba([256, 256], [r0, g0, b0], [dr, dg, db]);
        let mut photo = IconSnapshot { width: 256, height: 256, premultiplied_rgba: raw.clone() };
        prop_assert!(!strip_windows_jumbo_wireframe_if_present(&mut photo) && photo.premultiplied_rgba == raw);
        prop_assert!(!strip_windows_jumbo_wireframe_if_present(&mut bl));
    }
}

#[test]
fn ce_16_17_18_exact_counterexample_regressions() {
    let (pl, sz) = (
        encode_copydata_payload(&["--search".into()]).unwrap(),
        size_of::<COPYDATASTRUCT>(),
    );
    for off in 1..=7 {
        let cds = COPYDATASTRUCT {
            dwData: COPYDATA_MAGIC,
            cbData: pl.len() as u32,
            lpData: pl.as_ptr() as *mut c_void,
        };
        let buf = unaligned_cds(off, cds);
        assert_eq!(
            unsafe { decode_copydata_unaligned_bytes(&buf[off..off + sz]) }.unwrap(),
            vec!["--search"]
        );
    }
    let bad = unaligned_cds(
        3,
        COPYDATASTRUCT {
            dwData: COPYDATA_MAGIC,
            cbData: 8,
            lpData: std::ptr::null_mut(),
        },
    );
    assert!(unsafe { decode_copydata_unaligned_bytes(&bad[3..3 + sz]) }.is_err());
    let (empty, mon) = (
        PhysicalRect::from_xywh(0, 0, 0, 0),
        PhysicalRect::from_xywh(-3840, -1080, 1920, 1080),
    );
    let b0 = render_wallpaper_to_monitor_bgra(Some((0, 0, &[])), mon, mon, WP::Fill, [1, 2, 3], 64);
    let be = render_wallpaper_to_monitor_bgra(None, empty, empty, WP::Span, [0; 3], 64);
    assert!(
        b0.width > 0
            && (be.width, be.height) == (0, 0)
            && be.sample_screen_bgra(i32::MIN, i32::MAX) == [0, 0, 0, 255]
    );
    assert!(
        blur_and_tint_bgra_fast(0, 10, &[], true, f32::NAN)
            .2
            .is_empty()
    );
    assert!(
        blur_and_tint_rgba_fast(4, 4, &[1, 2], false, f32::INFINITY)
            .2
            .is_empty()
    );
    let big = PhysicalRect::from_ltrb(i32::MIN + 10, 0, -10, 100);
    let cl = PhysicalRect::from_xywh(-100, 0, 50, 50).clamp_inside(big);
    assert!(cl.left >= big.left && cl.right <= big.right);
    let ds = [DisplayInfo {
        hmonitor: 1,
        device_name: "D".into(),
        monitor_rect: mon,
        work_area: mon,
        dpi_x: 96,
        dpi_y: 96,
        is_primary: true,
    }];
    assert!(best_display_for_rect(PhysicalRect::from_xywh(i32::MAX - 10, 0, 5, 5), &ds).is_some());
    assert!(
        clean_shell_path_arg("\"").is_none()
            && clean_shell_path_arg("\"\"").is_none()
            && clean_shell_path_arg("   ").is_none()
    );
    assert_eq!(clean_shell_path_arg("D:\""), Some(PathBuf::from("D:\\")));
    let req = parse_cli_args([
        r"C:\Übung\Note.tucknote",
        r"c:\übung\note.TUCKNOTE",
        r#""C:\ÜBUNG\NOTE.tucknote""#,
    ]);
    assert!(
        req.note_files.len() == 1
            && req.primary_action() == PrimaryLaunchAction::OpenNoteFiles(req.note_files.clone())
    );
}
