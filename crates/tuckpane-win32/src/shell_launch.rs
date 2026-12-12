//! Windows Shell launch, Explorer reveal, natural sort, reparse-point safety, and Recycle Bin delete.

use crate::error::{
    HRESULT_ERROR_CANCELLED, Result, Win32Error, opt_pcw, pcw, run_ifile_op, run_on_sta_thread,
    sh_item, to_wide_double_null, to_wide_null, win_ok,
};
use std::cmp::Ordering;
use std::mem::size_of;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use windows::Win32::Foundation::{ERROR_CANCELLED, GetLastError, S_OK};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FindClose, FindFirstFileW,
    WIN32_FIND_DATAW,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
pub const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
pub const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
pub const IO_REPARSE_TAG_APPEXECLINK: u32 = 0x8000_001B;
const CLOUD_REPARSE_MASK: u32 = 0xFFFF_0FFF;
const CLOUD_REPARSE_TAG_BASE: u32 = 0x9000_001A;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchOutcome {
    Launched,
    CancelledByUser,
}
pub fn launch_with_shell(path: &Path, verb: Option<&str>) -> Result<LaunchOutcome> {
    if path.as_os_str().is_empty() {
        return Err(Win32Error::InvalidArgument(
            "launch path must not be empty".into(),
        ));
    }
    let is_lnk = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
    let wd = resolve_launch_working_dir(path, is_lnk);
    let base = SEE_MASK_FLAG_LOG_USAGE | SEE_MASK_NOASYNC;
    let (m1, m2) = if is_lnk {
        (base, base | SEE_MASK_INVOKEIDLIST)
    } else {
        (base | SEE_MASK_INVOKEIDLIST, base)
    };
    shell_exec(path, verb, wd.as_deref(), m1)
        .or_else(|e1| shell_exec(path, verb, wd.as_deref(), m2).or(Err(e1)))
}
fn resolve_launch_working_dir(path: &Path, is_lnk: bool) -> Option<std::path::PathBuf> {
    if is_lnk {
        return None;
    }
    if path.is_dir() {
        Some(path.to_path_buf())
    } else {
        path.parent()
            .filter(|p| !p.as_os_str().is_empty() && p.is_dir())
            .map(Path::to_path_buf)
            .or_else(|| {
                std::env::var_os("USERPROFILE")
                    .map(std::path::PathBuf::from)
                    .filter(|p| p.is_dir())
            })
    }
}
struct ComStaGuard(bool);
impl Drop for ComStaGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}
fn shell_exec(
    path: &Path,
    verb: Option<&str>,
    wd: Option<&Path>,
    mask: u32,
) -> Result<LaunchOutcome> {
    let _com = ComStaGuard(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) } == S_OK);
    let (fw, vw, dw) = (
        to_wide_null(path),
        verb.map(to_wide_null),
        wd.map(to_wide_null),
    );
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: mask,
        lpVerb: opt_pcw(vw.as_ref()),
        lpFile: pcw(&fw),
        lpDirectory: opt_pcw(dw.as_ref()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    match unsafe { ShellExecuteExW(&mut info) } {
        Ok(()) => Ok(LaunchOutcome::Launched),
        Err(e)
            if unsafe { GetLastError() } == ERROR_CANCELLED
                || e.code().0 == HRESULT_ERROR_CANCELLED =>
        {
            Ok(LaunchOutcome::CancelledByUser)
        }
        Err(e) => Err(Win32Error::windows("ShellExecuteExW", e)),
    }
}
pub fn reveal_in_explorer(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty() {
        return Err(Win32Error::InvalidArgument(
            "reveal path must not be empty".into(),
        ));
    }
    Command::new("explorer.exe")
        .raw_arg(format!(
            "/select,\"{}\"",
            path.to_string_lossy().replace('/', "\\")
        ))
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    Ok(())
}
pub fn compare_logical(a: &str, b: &str) -> Ordering {
    let (wa, wb) = (to_wide_null(a), to_wide_null(b));
    unsafe { StrCmpLogicalW(pcw(&wa), pcw(&wb)) }.cmp(&0)
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReparseKind {
    None,
    SafeCloudFile { tag: u32 },
    SafeAppExecLink { tag: u32 },
    BlockedSymlink { tag: u32 },
    BlockedMountPoint { tag: u32 },
    OtherReparse { tag: u32 },
}
pub_structs! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ReparseInspection { pub is_directory: bool, pub is_reparse_point: bool, pub reparse_tag: Option<u32>, pub kind: ReparseKind }
}
impl ReparseInspection {
    getters! {
        pub const fn is_safe(&self) -> bool = matches!(self.kind, ReparseKind::None | ReparseKind::SafeCloudFile { .. } | ReparseKind::SafeAppExecLink { .. });
    }
}
pub const fn classify_reparse_tag(tag: u32) -> ReparseKind {
    match tag {
        IO_REPARSE_TAG_SYMLINK => ReparseKind::BlockedSymlink { tag },
        IO_REPARSE_TAG_MOUNT_POINT => ReparseKind::BlockedMountPoint { tag },
        IO_REPARSE_TAG_APPEXECLINK => ReparseKind::SafeAppExecLink { tag },
        t if (t & CLOUD_REPARSE_MASK) == CLOUD_REPARSE_TAG_BASE => {
            ReparseKind::SafeCloudFile { tag }
        }
        _ => ReparseKind::OtherReparse { tag },
    }
}
pub fn inspect_reparse_point(path: &Path) -> Result<ReparseInspection> {
    let s = path.to_string_lossy();
    let trimmed = s.trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        return Err(Win32Error::InvalidArgument("path must not be empty".into()));
    }
    let w = to_wide_null(trimmed);
    let mut data = WIN32_FIND_DATAW::default();
    let h = win_ok("FindFirstFileW", unsafe {
        FindFirstFileW(pcw(&w), &mut data)
    })?;
    let _ = unsafe { FindClose(h) };
    let attrs = data.dwFileAttributes;
    let is_rp = (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;
    let (tag, kind) = if is_rp {
        (
            Some(data.dwReserved0),
            classify_reparse_tag(data.dwReserved0),
        )
    } else {
        (None, ReparseKind::None)
    };
    Ok(ReparseInspection {
        is_directory: (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0,
        is_reparse_point: is_rp,
        reparse_tag: tag,
        kind,
    })
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecycleOutcome {
    Recycled,
    CancelledByUser,
}
pub fn send_to_recycle_bin(path: &Path) -> Result<RecycleOutcome> {
    if !path.exists() {
        return Err(Win32Error::InvalidArgument(format!(
            "missing path: {}",
            path.display()
        )));
    }
    let owned = path.to_path_buf();
    let flags = FOF_ALLOWUNDO
        | FOF_NOCONFIRMATION
        | FOF_SILENT
        | FOF_NOERRORUI
        | FOFX_NOCOPYHOOKS
        | FOFX_RECYCLEONDELETE;
    if let Ok(ok) = run_on_sta_thread("tuckpane-recycle-sta", move || {
        run_ifile_op(flags, |op| {
            let item = sh_item(&owned)?;
            win_ok("IFileOperation::DeleteItem", unsafe {
                op.DeleteItem(&item, None)
            })
        })
    }) {
        return Ok(if ok {
            RecycleOutcome::Recycled
        } else {
            RecycleOutcome::CancelledByUser
        });
    }
    let dn = to_wide_double_null(path);
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: pcw(&dn),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        ..Default::default()
    };
    let rc = unsafe { SHFileOperationW(&mut op) };
    if op.fAnyOperationsAborted.as_bool() || rc == ERROR_CANCELLED.0 as i32 {
        Ok(RecycleOutcome::CancelledByUser)
    } else if rc != 0 {
        Err(Win32Error::ErrorCode {
            api: "SHFileOperationW",
            code: rc as u32,
        })
    } else {
        Ok(RecycleOutcome::Recycled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::test_temp_dir;

    #[test]
    fn logical_sort_reparse_classifier_and_temp_file_inspection() {
        let mut names = vec!["item10.txt", "item2.txt", "item1.txt"];
        names.sort_by(|a, b| compare_logical(a, b));
        assert_eq!(names, ["item1.txt", "item2.txt", "item10.txt"]);
        assert!(
            matches!(
                classify_reparse_tag(IO_REPARSE_TAG_SYMLINK),
                ReparseKind::BlockedSymlink { .. }
            ) && matches!(
                classify_reparse_tag(IO_REPARSE_TAG_APPEXECLINK),
                ReparseKind::SafeAppExecLink { .. }
            )
        );
        let dir = test_temp_dir("reparse");
        let f = dir.join("ok.txt");
        std::fs::write(&f, b"ok").unwrap();
        let ins = inspect_reparse_point(&f).unwrap();
        assert_eq!(
            resolve_launch_working_dir(&dir.join("WeChat.lnk"), true),
            None
        );
        assert_eq!(resolve_launch_working_dir(&dir, false), Some(dir.clone()));
        assert_eq!(resolve_launch_working_dir(&f, false), Some(dir.clone()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!ins.is_reparse_point && ins.is_safe());
    }
}
