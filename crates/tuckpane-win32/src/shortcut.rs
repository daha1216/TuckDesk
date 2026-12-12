//! Windows Shell shortcut (`.lnk`) integrity inspection and relocation repair.

use crate::error::{
    ComStaGuard, Result, Win32Error, pcw, same_path_icase, to_wide_null, wide_slice_to_string,
    win_ok,
};
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM, STGM_READ, STGM_READWRITE,
};
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{
    IShellLinkDataList, IShellLinkW, SLDF_HAS_DARWINID, SLDF_HAS_RELPATH, SLDF_RUNAS_USER,
    SLGP_RAWPATH, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{GUID, Interface};
const PKEY_APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9f4c_2855_9f79_4b39_a8d0_e1d4_2de1_d5f3),
    pid: 5,
};
pub_structs! {
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ShortcutInspection {
        pub raw_target_path: String, pub expanded_target_path: String,
        pub raw_working_directory: String, pub effective_working_directory: String,
        pub arguments: String, pub icon_path: String, pub icon_index: i32,
        pub show_command: i32, pub flags: u32, pub app_user_model_id: Option<String>,
        pub is_msi_advertised: bool, pub requires_elevation: bool,
        pub is_virtual_shell_target: bool, pub has_relative_path: bool,
    }
}
pub fn expand_environment_strings(input: &str) -> String {
    let t = input.trim();
    if t.is_empty() || !t.contains('%') {
        return t.into();
    }
    let w = to_wide_null(t);
    let req = unsafe { ExpandEnvironmentStringsW(pcw(&w), None) };
    if req == 0 {
        return t.into();
    }
    let mut buf = vec![0u16; req as usize];
    if unsafe { ExpandEnvironmentStringsW(pcw(&w), Some(&mut buf)) } == 0 {
        t.into()
    } else {
        wide_slice_to_string(&buf).trim().into()
    }
}
fn create_shell_link() -> Result<(ComStaGuard, IShellLinkW, IPersistFile)> {
    let com = ComStaGuard::init();
    let link: IShellLinkW = win_ok("CoCreateInstance(ShellLink)", unsafe {
        CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
    })?;
    let persist: IPersistFile = win_ok("IShellLinkW::cast(IPersistFile)", link.cast())?;
    Ok((com, link, persist))
}
fn load_shell_link(
    path: &Path,
    mode: STGM,
) -> Result<(ComStaGuard, IShellLinkW, IPersistFile, Vec<u16>)> {
    let (com, link, persist) = create_shell_link()?;
    let w = to_wide_null(path);
    win_ok("IPersistFile::Load", unsafe { persist.Load(pcw(&w), mode) })?;
    Ok((com, link, persist, w))
}
fn read_wide_field(fill: impl FnOnce(&mut [u16]) -> windows::core::Result<()>) -> String {
    let mut buf = vec![0u16; 32768];
    if fill(&mut buf).is_ok() {
        wide_slice_to_string(&buf).trim().into()
    } else {
        String::new()
    }
}
pub fn create_shortcut(
    shortcut_path: &Path,
    target_path: &Path,
    arguments: Option<&str>,
    working_dir: Option<&Path>,
    icon_path: Option<&Path>,
    icon_index: i32,
) -> Result<()> {
    if shortcut_path.as_os_str().is_empty() || target_path.as_os_str().is_empty() {
        return Err(Win32Error::InvalidArgument(
            "shortcut_path and target_path must not be empty".into(),
        ));
    }
    if let Some(parent) = shortcut_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    if shortcut_path.exists() {
        clear_readonly(shortcut_path);
    }
    let (_com, link, persist) = create_shell_link()?;
    let tw = to_wide_null(target_path);
    win_ok("IShellLinkW::SetPath", unsafe { link.SetPath(pcw(&tw)) })?;
    if let Some(args) = arguments
        && !args.is_empty()
    {
        let aw = to_wide_null(args);
        win_ok("IShellLinkW::SetArguments", unsafe {
            link.SetArguments(pcw(&aw))
        })?;
    }
    let derived_wd = if working_dir.is_some() {
        None
    } else if target_path.is_dir() {
        Some(target_path.to_path_buf())
    } else {
        target_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
    };
    if let Some(wd) = working_dir.or(derived_wd.as_deref())
        && !wd.as_os_str().is_empty()
    {
        let ww = to_wide_null(wd);
        win_ok("IShellLinkW::SetWorkingDirectory", unsafe {
            link.SetWorkingDirectory(pcw(&ww))
        })?;
    }
    if let Some(icon) = icon_path
        && !icon.as_os_str().is_empty()
    {
        let iw = to_wide_null(icon);
        win_ok("IShellLinkW::SetIconLocation", unsafe {
            link.SetIconLocation(pcw(&iw), icon_index)
        })?;
    }
    let sw = to_wide_null(shortcut_path);
    win_ok("IPersistFile::Save", unsafe {
        persist.Save(pcw(&sw), true)
    })?;
    Ok(())
}
pub fn inspect_link(shortcut_path: &Path) -> Result<ShortcutInspection> {
    if !is_lnk_file(shortcut_path) {
        return Err(Win32Error::msg(
            "shortcut",
            format!("expected .lnk file: {}", shortcut_path.display()),
        ));
    }
    let (_com, link, _persist, _) = load_shell_link(shortcut_path, STGM_READ)?;
    let flags = link
        .cast::<IShellLinkDataList>()
        .ok()
        .and_then(|d| unsafe { d.GetFlags() }.ok())
        .unwrap_or(0);
    let app_user_model_id = link
        .cast::<IPropertyStore>()
        .ok()
        .and_then(|s| unsafe { s.GetValue(&PKEY_APP_USER_MODEL_ID) }.ok())
        .map(|p| p.to_string().trim().to_string())
        .filter(|s| !s.is_empty());
    let mut raw_target = read_wide_field(|b| unsafe {
        link.GetPath(b, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)
    });
    if raw_target.is_empty() {
        raw_target = read_wide_field(|b| unsafe { link.GetPath(b, std::ptr::null_mut(), 0) });
    }
    let expanded = expand_environment_strings(&raw_target);
    let raw_wd = read_wide_field(|b| unsafe { link.GetWorkingDirectory(b) });
    let arguments = read_wide_field(|b| unsafe { link.GetArguments(b) });
    let mut icon_index = 0i32;
    let icon_path = read_wide_field(|b| unsafe { link.GetIconLocation(b, &mut icon_index) });
    let show_command = unsafe { link.GetShowCmd() }
        .ok()
        .map(|s| s.0)
        .filter(|&v| v > 0)
        .unwrap_or(SW_SHOWNORMAL.0);
    let is_msi = (flags & SLDF_HAS_DARWINID.0 as u32) != 0;
    let requires_elevation = (flags & SLDF_RUNAS_USER.0 as u32) != 0;
    let has_relative_path = (flags & SLDF_HAS_RELPATH.0 as u32) != 0;
    let is_virtual = is_msi
        || expanded.is_empty()
        || expanded.starts_with("::")
        || expanded
            .get(..6)
            .is_some_and(|h| h.eq_ignore_ascii_case("shell:"));
    Ok(ShortcutInspection {
        effective_working_directory: resolve_effective_wd(&raw_wd, &expanded, shortcut_path),
        raw_target_path: raw_target,
        expanded_target_path: expanded,
        raw_working_directory: raw_wd,
        arguments,
        icon_path,
        icon_index,
        show_command,
        flags,
        app_user_model_id,
        is_msi_advertised: is_msi,
        requires_elevation,
        is_virtual_shell_target: is_virtual,
        has_relative_path,
    })
}
pub fn repair_moved_shortcut_if_needed(orig_src: Option<&Path>, dest: &Path) -> Result<bool> {
    if !is_lnk_file(dest) {
        return Ok(false);
    }
    let ins = inspect_link(dest)?;
    if ins.is_msi_advertised || ins.is_virtual_shell_target {
        return Ok(false);
    }
    let par = |p: &Path| {
        std::path::absolute(p)
            .ok()
            .and_then(|a| a.parent().map(Path::to_path_buf))
    };
    let (orig_dir, dest_dir) = (orig_src.and_then(par), par(dest));
    let dir_changed =
        matches!((&orig_dir, &dest_dir), (Some(a), Some(b)) if !same_path_icase(a, b));
    let Some(target) = resolve_existing_target(&ins.expanded_target_path, orig_dir.as_deref())
    else {
        return Ok(false);
    };
    let target_par = if target.is_dir() {
        target.clone()
    } else {
        target.parent().map(Path::to_path_buf).unwrap_or_default()
    };
    let desired_wd =
        compute_desired_wd(&ins.raw_working_directory, orig_dir.as_deref(), &target_par);
    let exp_wd = expand_environment_strings(&ins.raw_working_directory);
    let needs_wd = desired_wd
        .as_ref()
        .is_some_and(|d| !d.to_string_lossy().eq_ignore_ascii_case(&exp_wd));
    let target_str = target.to_string_lossy().into_owned();
    let needs_target = !target_str.eq_ignore_ascii_case(&ins.expanded_target_path);
    let needs_rel = ins.has_relative_path && dir_changed;
    let icon = resolve_relative_icon(&ins.icon_path, orig_dir.as_deref());
    let needs_icon = icon
        .as_ref()
        .is_some_and(|r| !r.to_string_lossy().eq_ignore_ascii_case(&ins.icon_path));
    if !needs_wd && !needs_target && !needs_rel && !needs_icon {
        return Ok(false);
    }
    clear_readonly(dest);
    let (_com, link, persist, dw) = load_shell_link(dest, STGM_READWRITE)?;
    if needs_target || needs_rel {
        update_link_flags(&link, 0, SLDF_HAS_RELPATH.0 as u32);
        let tw = to_wide_null(&target_str);
        win_ok("IShellLinkW::SetPath", unsafe { link.SetPath(pcw(&tw)) })?;
        let _ = unsafe { link.SetRelativePath(pcw(&dw), 0) };
    }
    if needs_wd && let Some(wd) = &desired_wd {
        let w = to_wide_null(wd);
        win_ok("IShellLinkW::SetWorkingDirectory", unsafe {
            link.SetWorkingDirectory(pcw(&w))
        })?;
    }
    if needs_icon && let Some(ic) = &icon {
        let w = to_wide_null(ic);
        win_ok("IShellLinkW::SetIconLocation", unsafe {
            link.SetIconLocation(pcw(&w), ins.icon_index)
        })?;
    }
    if ins.requires_elevation {
        update_link_flags(&link, SLDF_RUNAS_USER.0 as u32, 0);
    }
    win_ok("IPersistFile::Save", unsafe {
        persist.Save(pcw(&dw), true)
    })?;
    Ok(true)
}
fn update_link_flags(link: &IShellLinkW, set_bits: u32, clear_bits: u32) {
    if let Ok(dl) = link.cast::<IShellLinkDataList>()
        && let Ok(cur) = unsafe { dl.GetFlags() }
    {
        let next = (cur & !clear_bits) | set_bits;
        if next != cur {
            let _ = unsafe { dl.SetFlags(next) };
        }
    }
}
fn resolve_effective_wd(raw_wd: &str, target: &str, shortcut: &Path) -> String {
    let exp = expand_environment_strings(raw_wd);
    if !exp.is_empty() && Path::new(&exp).is_dir() {
        return exp;
    }
    if !target.is_empty() {
        let t = Path::new(target);
        if t.is_dir() {
            return target.into();
        }
        if t.is_file()
            && let Some(p) = t.parent()
            && p.is_dir()
        {
            return p.to_string_lossy().into_owned();
        }
    }
    shortcut
        .parent()
        .filter(|p| p.is_dir())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| std::env::var("USERPROFILE").unwrap_or_default())
}
fn resolve_existing_target(expanded: &str, orig_dir: Option<&Path>) -> Option<PathBuf> {
    if expanded.is_empty() {
        return None;
    }
    let p = Path::new(expanded);
    let c = if p.is_absolute() {
        p.to_path_buf()
    } else {
        orig_dir?.join(p)
    };
    c.exists().then(|| std::path::absolute(&c).unwrap_or(c))
}
fn compute_desired_wd(raw_wd: &str, orig_dir: Option<&Path>, target_par: &Path) -> Option<PathBuf> {
    let exp = expand_environment_strings(raw_wd);
    if !exp.is_empty() {
        let wp = Path::new(&exp);
        if wp.is_absolute() && wp.is_dir() {
            return Some(wp.to_path_buf());
        }
        if !wp.is_absolute()
            && let Some(o) = orig_dir
        {
            let c = o.join(wp);
            if c.is_dir() {
                return Some(std::path::absolute(&c).unwrap_or(c));
            }
        }
    }
    (!target_par.as_os_str().is_empty() && target_par.is_dir()).then(|| target_par.to_path_buf())
}
fn resolve_relative_icon(raw_icon: &str, orig_dir: Option<&Path>) -> Option<PathBuf> {
    let exp = expand_environment_strings(raw_icon);
    let p = Path::new(&exp);
    if exp.is_empty() || p.is_absolute() {
        return None;
    }
    let c = orig_dir?.join(p);
    c.is_file().then(|| std::path::absolute(&c).unwrap_or(c))
}
fn is_lnk_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
}
#[allow(clippy::permissions_set_readonly_false)]
fn clear_readonly(path: &Path) {
    if let Ok(m) = std::fs::metadata(path) {
        let mut p = m.permissions();
        if p.readonly() {
            p.set_readonly(false);
            let _ = std::fs::set_permissions(path, p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::test_temp_dir;

    #[test]
    fn lnk_repair_strips_relpath_anchors_working_dir_and_preserves_args_and_runas() {
        let root = test_temp_dir("shortcut");
        let (desk, org, app) = (
            root.join("Desk"),
            root.join("Org\\Nested"),
            root.join("AppBin"),
        );
        for d in [&desk, &org, &app] {
            std::fs::create_dir_all(d).unwrap();
        }
        let target = app.join("demo.txt");
        std::fs::write(&target, b"demo").unwrap();
        let (orig, moved) = (desk.join("Demo.lnk"), org.join("Demo.lnk"));
        {
            let (_c, link, persist) = create_shell_link().unwrap();
            let (tw, aw, ow) = (
                to_wide_null(&target),
                to_wide_null("--profile work"),
                to_wide_null(&orig),
            );
            unsafe { link.SetPath(pcw(&tw)) }.unwrap();
            unsafe { link.SetArguments(pcw(&aw)) }.unwrap();
            let _ = unsafe { link.SetRelativePath(pcw(&ow), 0) };
            update_link_flags(&link, SLDF_RUNAS_USER.0 as u32, 0);
            unsafe { persist.Save(pcw(&ow), true) }.unwrap();
        }
        std::fs::copy(&orig, &moved).unwrap();
        assert!(repair_moved_shortcut_if_needed(Some(&orig), &moved).unwrap());
        let after = inspect_link(&moved).unwrap();
        assert!(after.requires_elevation && after.arguments == "--profile work");
        assert!(
            after
                .raw_working_directory
                .eq_ignore_ascii_case(&app.to_string_lossy())
        );
        assert!(!repair_moved_shortcut_if_needed(Some(&moved), &moved).unwrap());
        let created = root.join("Sub\\Created.lnk");
        create_shortcut(
            &created,
            &target,
            Some("--flag 1"),
            Some(&app),
            Some(&target),
            2,
        )
        .unwrap();
        let ci = inspect_link(&created).unwrap();
        assert!(
            ci.expanded_target_path
                .eq_ignore_ascii_case(&target.to_string_lossy())
        );
        assert_eq!(ci.arguments, "--flag 1");
        assert_eq!(ci.icon_index, 2);
        let _ = std::fs::remove_dir_all(&root);
    }
}
