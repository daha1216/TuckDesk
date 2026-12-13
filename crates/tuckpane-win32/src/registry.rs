//! Windows Registry integration (auto-start, Explorer context menus) and animation policy reader.
//! Live HKCU writes are blocked when `TUCKPANE_TEST_ROOT` is set; context-menu writes roll back on failure.

use crate::error::{
    Result, Win32Error, pcw, same_path_icase, to_wide_null, wide_slice_to_string, win_ok,
};
use crate::shell_ops::notify_shell_assoc_changed;
use crate::single_instance::TEST_ROOT_ENV_VAR;
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use windows::core::{BOOL, PCWSTR, PWSTR};
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const STARTUP_VAL: &str = "TuckPane";
const LEGACY_VAL: &str = "GlassFolder";
const DIR_VERB: &str = r"Software\Classes\Directory\shell\TuckPane.CreateOrganizerHere";
const DIR_PREF: &str = r"Software\TuckPane\FolderContextMenu";
const FILE_VERB: &str = r"Software\Classes\*\shell\TuckPane.Collect";
const FILE_PREF: &str = r"Software\TuckPane\FileContextMenu";
const DESK_VERB: &str = r"Software\Classes\DesktopBackground\Shell\TuckPane.CreateOrganizer";
const DESK_PREF: &str = r"Software\TuckPane\DesktopContextMenu";
const DESKTOP_ACTIONS: [(&str, &str); 4] = [
    ("01Drawer", "--create-organizer"),
    ("02Note", "--create-note"),
    ("03Todo", "--create-todo"),
    ("04Organize", "--organize-desktop"),
];
fn desktop_verb(key: &str) -> String {
    format!(r"{DESK_VERB}\shell\{key}")
}
fn desktop_command(exe: &Path, flag: &str) -> String {
    format!("\"{}\" {flag}", exe.display())
}
fn is_test_env() -> bool {
    cfg!(test) || std::env::var_os(TEST_ROOT_ENV_VAR).is_some_and(|v| !v.is_empty())
}
#[derive(Debug, Clone, PartialEq, Eq)]
enum RegVal {
    Str(String),
    Dword(u32),
}
type RegMap = HashMap<String, RegVal>;
fn kv<const N: usize>(items: [(&str, RegVal); N]) -> RegMap {
    items.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}
trait RegStore {
    fn read(&self, key: &str) -> Result<Option<RegMap>>;
    fn write(&mut self, key: &str, vals: &RegMap) -> Result<()>;
    fn del_tree(&mut self, key: &str) -> Result<()>;
    fn set_val(&mut self, key: &str, name: &str, val: RegVal) -> Result<()>;
    fn del_val(&mut self, key: &str, name: &str) -> Result<()>;
}
#[derive(Debug, Default, Clone, Copy)]
pub struct LiveHkcu;
struct HkeyGuard(HKEY);
impl Drop for HkeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { RegCloseKey(self.0) };
        }
    }
}
fn open_hkcu(key: &str, sam: REG_SAM_FLAGS, create: bool) -> Result<Option<HkeyGuard>> {
    let (w, mut h) = (to_wide_null(key), HKEY::default());
    if create {
        win_ok("RegCreateKeyExW", unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                pcw(&w),
                Some(0),
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                sam,
                None,
                &mut h,
                None,
            )
            .ok()
        })?;
        Ok(Some(HkeyGuard(h)))
    } else {
        let result = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, pcw(&w), Some(0), sam, &mut h) };
        // Access denied must not be mistaken for a missing preference on first launch.
        if matches!(result, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
            return Ok(None);
        }
        win_ok("RegOpenKeyExW", result.ok())?;
        Ok(Some(HkeyGuard(h)))
    }
}
fn allow_write() -> Result<()> {
    if is_test_env() {
        Err(Win32Error::msg(
            "registry",
            "HKCU writes blocked in tests or under TUCKPANE_TEST_ROOT",
        ))
    } else {
        Ok(())
    }
}
fn put_val(h: HKEY, name: &str, val: &RegVal) -> Result<()> {
    let nw = (!name.is_empty()).then(|| to_wide_null(name));
    let np = nw.as_ref().map_or(PCWSTR::null(), |w| pcw(w));
    match val {
        RegVal::Str(s) => {
            let w = to_wide_null(s);
            let b = unsafe { std::slice::from_raw_parts(w.as_ptr() as *const u8, w.len() * 2) };
            win_ok("RegSetValueExW", unsafe {
                RegSetValueExW(h, np, Some(0), REG_SZ, Some(b)).ok()
            })
        }
        RegVal::Dword(v) => win_ok("RegSetValueExW", unsafe {
            RegSetValueExW(h, np, Some(0), REG_DWORD, Some(&v.to_le_bytes())).ok()
        }),
    }
}
impl RegStore for LiveHkcu {
    fn read(&self, key: &str) -> Result<Option<RegMap>> {
        if is_test_env() {
            return Ok(None);
        }
        let Some(g) = open_hkcu(key, KEY_READ, false)? else {
            return Ok(None);
        };
        let (mut map, mut idx, mut nb, mut db) =
            (RegMap::new(), 0u32, vec![0u16; 512], vec![0u8; 4096]);
        loop {
            let (mut nl, mut dl, mut vt) = (nb.len() as u32, db.len() as u32, 0u32);
            let e = unsafe {
                RegEnumValueW(
                    g.0,
                    idx,
                    Some(PWSTR::from_raw(nb.as_mut_ptr())),
                    &mut nl,
                    None,
                    Some(&mut vt),
                    Some(db.as_mut_ptr()),
                    Some(&mut dl),
                )
            };
            if e == ERROR_NO_MORE_ITEMS {
                break;
            }
            win_ok("RegEnumValueW", e.ok())?;
            let name = String::from_utf16_lossy(&nb[..nl as usize]);
            match REG_VALUE_TYPE(vt) {
                REG_DWORD if dl >= 4 => {
                    map.insert(
                        name,
                        RegVal::Dword(u32::from_le_bytes([db[0], db[1], db[2], db[3]])),
                    );
                }
                REG_SZ => {
                    let ws: Vec<u16> = db[..dl as usize]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_le_bytes(*c))
                        .collect();
                    map.insert(name, RegVal::Str(wide_slice_to_string(&ws)));
                }
                _ => {}
            }
            idx += 1;
        }
        Ok(Some(map))
    }
    fn write(&mut self, key: &str, vals: &RegMap) -> Result<()> {
        allow_write()?;
        let Some(g) = open_hkcu(key, KEY_READ | KEY_WRITE, true)? else {
            return Ok(());
        };
        if let Ok(Some(old)) = self.read(key) {
            for k in old
                .keys()
                .filter(|k| !vals.keys().any(|v| v.eq_ignore_ascii_case(k)))
            {
                let nw = to_wide_null(k);
                let _ = unsafe { RegDeleteValueW(g.0, pcw(&nw)) };
            }
        }
        for (n, v) in vals {
            put_val(g.0, n, v)?;
        }
        Ok(())
    }
    fn del_tree(&mut self, key: &str) -> Result<()> {
        allow_write()?;
        let w = to_wide_null(key);
        let result = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, pcw(&w)) };
        if !matches!(result, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
            win_ok("RegDeleteTreeW", result.ok())?;
        }
        Ok(())
    }
    fn set_val(&mut self, key: &str, name: &str, val: RegVal) -> Result<()> {
        allow_write()?;
        if let Some(g) = open_hkcu(key, KEY_WRITE, true)? {
            put_val(g.0, name, &val)?;
        }
        Ok(())
    }
    fn del_val(&mut self, key: &str, name: &str) -> Result<()> {
        allow_write()?;
        if let Some(g) = open_hkcu(key, KEY_WRITE, false)? {
            let nw = to_wide_null(name);
            let _ = unsafe { RegDeleteValueW(g.0, pcw(&nw)) };
        }
        Ok(())
    }
}
fn find_str<'a>(m: &'a RegMap, k: &str) -> Option<&'a str> {
    m.iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(k))
        .and_then(|(_, v)| match v {
            RegVal::Str(s) => Some(s.as_str()),
            _ => None,
        })
}
fn find_dword(m: &RegMap, k: &str) -> Option<u32> {
    m.iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(k))
        .and_then(|(_, v)| match v {
            RegVal::Dword(d) => Some(*d),
            _ => None,
        })
}
pub_structs! {
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct StartupApplyReport { pub dry_run: bool, pub enabled: bool, pub command_line: Option<String>, pub removed_legacy_value: bool }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ContextMenuState { pub status: ContextMenuStatus, pub executable: Option<PathBuf> }
}
#[allow(private_bounds)]
pub struct StartupRegistryService<S: RegStore = LiveHkcu>(S);
impl StartupRegistryService<LiveHkcu> {
    pub fn live() -> Self {
        Self(LiveHkcu)
    }
}
#[allow(private_bounds)]
impl<S: RegStore> StartupRegistryService<S> {
    pub fn is_enabled(&self) -> Result<bool> {
        Ok(self
            .0
            .read(RUN_KEY)?
            .is_some_and(|m| find_str(&m, STARTUP_VAL).is_some_and(|s| !s.trim().is_empty())))
    }
    pub fn apply(
        &mut self,
        enabled: bool,
        exe: &Path,
        dry_run: bool,
    ) -> Result<StartupApplyReport> {
        let had_legacy = self
            .0
            .read(RUN_KEY)?
            .is_some_and(|m| find_str(&m, LEGACY_VAL).is_some());
        let full = std::path::absolute(exe).unwrap_or_else(|_| exe.to_path_buf());
        let cmd = enabled.then(|| format!("\"{}\" --startup", full.to_string_lossy()));
        if !dry_run {
            self.0.del_val(RUN_KEY, LEGACY_VAL)?;
            match &cmd {
                Some(c) => self
                    .0
                    .set_val(RUN_KEY, STARTUP_VAL, RegVal::Str(c.clone()))?,
                None => self.0.del_val(RUN_KEY, STARTUP_VAL)?,
            }
        }
        Ok(StartupApplyReport {
            dry_run,
            enabled,
            command_line: cmd,
            removed_legacy_value: had_legacy,
        })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextMenuScope {
    Directory,
    File,
    DesktopBackground,
}
impl ContextMenuScope {
    const fn keys(self) -> (&'static str, &'static str) {
        match self {
            Self::Directory => (DIR_VERB, DIR_PREF),
            Self::File => (FILE_VERB, FILE_PREF),
            Self::DesktopBackground => (DESK_VERB, DESK_PREF),
        }
    }
    fn cmd_key(self) -> String {
        format!("{}\\command", self.keys().0)
    }
    fn selection_model(self) -> &'static str {
        // Explorer forwards one invocation per document. The primary process
        // merges those invocations into the same pending selection.
        if self == Self::File {
            "Document"
        } else {
            "Single"
        }
    }
    fn build_cmd(self, exe: &Path) -> String {
        let full = std::path::absolute(exe).unwrap_or_else(|_| exe.to_path_buf());
        match self {
            Self::DesktopBackground => format!("\"{}\" --create-organizer", full.to_string_lossy()),
            Self::File => format!("\"{}\" --collect \"%1\"", full.to_string_lossy()),
            Self::Directory => format!(
                "\"{}\" --create-organizer-in \"%1\"",
                full.to_string_lossy()
            ),
        }
    }
    fn parse_exe(self, cmd: Option<&str>) -> Option<PathBuf> {
        let c = cmd?;
        let rest = c.strip_prefix('"')?;
        let end = rest.find('"').filter(|&i| i > 0)?;
        let p = Path::new(rest.get(..end)?);
        (p.is_absolute() && c.eq_ignore_ascii_case(&self.build_cmd(p)))
            .then(|| std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()))
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextMenuStatus {
    Disabled,
    Enabled,
    Broken,
    OtherCopy,
    Unverified,
}
#[allow(private_bounds)]
pub struct ContextMenuService<S: RegStore = LiveHkcu> {
    store: S,
    exe: PathBuf,
    scope: ContextMenuScope,
    exists: fn(&Path) -> std::io::Result<bool>,
    notify: fn(),
}
impl ContextMenuService<LiveHkcu> {
    pub fn live(exe: PathBuf, scope: ContextMenuScope) -> Self {
        Self::new_inner(
            LiveHkcu,
            exe,
            scope,
            Path::try_exists,
            notify_shell_assoc_changed,
        )
    }
}
#[allow(private_bounds)]
impl<S: RegStore> ContextMenuService<S> {
    fn new_inner(
        store: S,
        exe: PathBuf,
        scope: ContextMenuScope,
        exists: fn(&Path) -> std::io::Result<bool>,
        notify: fn(),
    ) -> Self {
        Self {
            store,
            exe: std::path::absolute(&exe).unwrap_or(exe),
            scope,
            exists,
            notify,
        }
    }
    fn single_target(&self) -> Result<Option<PathBuf>> {
        let m = self.store.read(&self.scope.cmd_key())?;
        Ok(self
            .scope
            .parse_exe(m.as_ref().and_then(|v| find_str(v, ""))))
    }
    /// A legacy command can still belong to a live installation. Verify its
    /// target independently of whether the menu has the current cascade layout.
    fn desktop_state(&self, verb: &RegMap) -> Result<ContextMenuState> {
        use ContextMenuStatus::*;
        let unverified = ContextMenuState {
            status: Unverified,
            executable: None,
        };
        let legacy = self.store.read(&self.scope.cmd_key())?;
        let command = legacy.as_ref().and_then(|m| find_str(m, ""));
        let owner = find_str(verb, "OwnerExecutable").map(Path::new);
        let target = self.scope.parse_exe(command);
        let Some(exe) = owner.or(target.as_deref()).filter(|p| p.is_absolute()) else {
            return Ok(unverified);
        };
        if legacy.is_some() && target.as_deref().is_none_or(|t| !same_path_icase(t, exe)) {
            return Ok(unverified);
        }

        let mut complete = legacy.is_none()
            && find_str(verb, "SubCommands") == Some("")
            && find_str(verb, "MUIVerb") == Some("TuckDesk");
        let mut linked = legacy.is_some();
        for (name, flag) in DESKTOP_ACTIONS {
            let child = desktop_verb(name);
            let label = self.store.read(&child)?;
            complete &= label
                .as_ref()
                .and_then(|v| find_str(v, "MUIVerb"))
                .is_some_and(|s| !s.trim().is_empty());
            let Some(cmd) = self.store.read(&format!(r"{child}\command"))? else {
                complete = false;
                continue;
            };
            if !find_str(&cmd, "")
                .is_some_and(|s| s.eq_ignore_ascii_case(&desktop_command(exe, flag)))
            {
                return Ok(unverified);
            }
            linked = true;
        }
        let status = if same_path_icase(exe, &self.exe) {
            if complete { Enabled } else { Broken }
        } else if (self.exists)(exe)? {
            OtherCopy
        } else if linked
            && owner.is_some()
            && exe.file_name().and_then(|s| s.to_str()).is_some_and(|s| {
                s.eq_ignore_ascii_case("TuckPane.exe") || s.eq_ignore_ascii_case("TuckDesk.exe")
            })
        {
            Broken
        } else {
            Unverified
        };
        Ok(ContextMenuState {
            status,
            executable: Some(exe.to_owned()),
        })
    }
    /// Defaults never repair, take over a verb, or reverse an explicit opt-out.
    pub fn accepts_install_default(&self) -> Result<bool> {
        let (verb, pref) = self.scope.keys();
        Ok(self.scope != ContextMenuScope::File
            && self.store.read(pref)?.is_none()
            && self.store.read(verb)?.is_none()
            && self.store.read(&self.scope.cmd_key())?.is_none())
    }
    pub fn read_state(&self) -> Result<ContextMenuState> {
        let (vk, pk) = self.scope.keys();
        let Some(verb) = self.store.read(vk)? else {
            let pref = self.store.read(pk)?;
            let status = if pref.as_ref().and_then(|m| find_dword(m, "Enabled")) == Some(1) {
                ContextMenuStatus::Broken
            } else {
                ContextMenuStatus::Disabled
            };
            return Ok(ContextMenuState {
                status,
                executable: pref
                    .as_ref()
                    .and_then(|m| find_str(m, "OwnerExecutable"))
                    .map(PathBuf::from),
            });
        };
        if self.scope == ContextMenuScope::DesktopBackground {
            return self.desktop_state(&verb);
        }
        let ok = find_str(&verb, "MultiSelectModel") == Some(self.scope.selection_model())
            && find_str(&verb, "").is_some_and(|s| !s.trim().is_empty());
        let tgt = self.single_target()?;
        let Some(t) = tgt else {
            return Ok(ContextMenuState {
                status: ContextMenuStatus::Broken,
                executable: find_str(&verb, "OwnerExecutable").map(PathBuf::from),
            });
        };
        let status = if !(self.exists)(&t)? || !ok {
            ContextMenuStatus::Broken
        } else if same_path_icase(&t, &self.exe) {
            ContextMenuStatus::Enabled
        } else {
            ContextMenuStatus::OtherCopy
        };
        Ok(ContextMenuState {
            status,
            executable: Some(t),
        })
    }
    /// Keep the existing application-owned verb key, replacing the old single
    /// command with a native Explorer cascade. No shared CommandStore entries.
    pub fn enable_desktop(&mut self, labels: [&str; 4]) -> Result<()> {
        self.write_desktop(labels, false)
    }
    /// Only the explicit repair action may adopt a verified, missing executable.
    pub fn repair_desktop(&mut self, labels: [&str; 4]) -> Result<()> {
        self.write_desktop(labels, true)
    }
    fn write_desktop(&mut self, labels: [&str; 4], repair: bool) -> Result<()> {
        if self.scope != ContextMenuScope::DesktopBackground || !(self.exists)(&self.exe)? {
            return Err(Win32Error::msg("registry", "invalid desktop menu target"));
        }
        self.ensure_owner(repair)?;
        let exe = self.exe.clone();
        let owner = RegVal::Str(exe.to_string_lossy().into_owned());
        let icon = RegVal::Str(format!("\"{}\",0", exe.display()));
        let root = kv([
            ("MUIVerb", RegVal::Str("TuckDesk".into())),
            ("Icon", icon.clone()),
            ("OwnerExecutable", owner.clone()),
            ("SubCommands", RegVal::Str(String::new())),
        ]);
        let pref = kv([("Enabled", RegVal::Dword(1)), ("OwnerExecutable", owner)]);
        self.tx(move |s| {
            s.write(DESK_VERB, &root)?;
            s.del_tree(&ContextMenuScope::DesktopBackground.cmd_key())?;
            for ((key, flag), label) in DESKTOP_ACTIONS.into_iter().zip(labels) {
                let child = desktop_verb(key);
                s.write(
                    &child,
                    &kv([
                        ("MUIVerb", RegVal::Str(label.to_owned())),
                        ("Icon", icon.clone()),
                    ]),
                )?;
                s.write(
                    &format!(r"{child}\command"),
                    &kv([("", RegVal::Str(desktop_command(&exe, flag)))]),
                )?;
            }
            s.write(DESK_PREF, &pref)
        })
    }
    pub fn enable(&mut self, label: &str) -> Result<()> {
        if self.scope == ContextMenuScope::DesktopBackground {
            return self.enable_desktop([label, "New note", "New to-do", "Organize desktop"]);
        }
        if !(self.exists)(&self.exe)? {
            return Err(Win32Error::msg(
                "registry",
                format!("missing exe: {}", self.exe.display()),
            ));
        }
        let exe = self.exe.to_string_lossy().into_owned();
        let (vk, pk) = self.scope.keys();
        let ck = self.scope.cmd_key();
        let verb = kv([
            ("", RegVal::Str(label.into())),
            ("Icon", RegVal::Str(format!("\"{exe}\",0"))),
            (
                "MultiSelectModel",
                RegVal::Str(self.scope.selection_model().into()),
            ),
            ("OwnerExecutable", RegVal::Str(exe.clone())),
        ]);
        let cmd = kv([("", RegVal::Str(self.scope.build_cmd(&self.exe)))]);
        let pref = kv([
            ("Enabled", RegVal::Dword(1)),
            ("OwnerExecutable", RegVal::Str(exe)),
        ]);
        self.tx(move |s| {
            s.write(vk, &verb)?;
            s.write(&ck, &cmd)?;
            s.write(pk, &pref)
        })
    }
    fn ensure_owner(&self, repair: bool) -> Result<()> {
        let (vk, _) = self.scope.keys();
        let Some(verb) = self.store.read(vk)? else {
            return Ok(());
        };
        let allowed = if self.scope == ContextMenuScope::DesktopBackground {
            let state = self.desktop_state(&verb)?;
            match state.status {
                ContextMenuStatus::Enabled => true,
                ContextMenuStatus::Broken => {
                    repair
                        || state
                            .executable
                            .as_deref()
                            .is_some_and(|o| same_path_icase(o, &self.exe))
                }
                _ => false,
            }
        } else {
            self.single_target()?
                .or_else(|| find_str(&verb, "OwnerExecutable").map(PathBuf::from))
                .is_some_and(|o| same_path_icase(&o, &self.exe))
        };
        if !allowed {
            return Err(Win32Error::ContextMenuOwnership);
        }
        Ok(())
    }
    pub fn disable(&mut self) -> Result<()> {
        let (vk, pk) = self.scope.keys();
        self.ensure_owner(false)?;
        let pref = kv([
            ("Enabled", RegVal::Dword(0)),
            (
                "OwnerExecutable",
                RegVal::Str(self.exe.to_string_lossy().into_owned()),
            ),
        ]);
        self.tx(move |s| {
            s.del_tree(vk)?;
            s.write(pk, &pref)
        })
    }
    fn tx(&mut self, op: impl FnOnce(&mut S) -> Result<()>) -> Result<()> {
        let (vk, pk) = self.scope.keys();
        let mut keys = vec![vk.to_string(), self.scope.cmd_key(), pk.to_string()];
        if self.scope == ContextMenuScope::DesktopBackground {
            keys.push(format!(r"{vk}\shell"));
            for (key, _) in DESKTOP_ACTIONS {
                let child = desktop_verb(key);
                keys.push(format!(r"{child}\command"));
                keys.push(child);
            }
        }
        let snaps: Vec<_> = keys
            .iter()
            .map(|k| Ok((k.clone(), self.store.read(k)?)))
            .collect::<Result<_>>()?;
        if let Err(err) = op(&mut self.store) {
            for (k, snap) in snaps {
                let _ = match snap {
                    Some(v) => self.store.write(&k, &v),
                    None => self.store.del_tree(&k),
                };
            }
            return Err(err);
        }
        (self.notify)();
        Ok(())
    }
}
pub fn is_client_area_animation_enabled() -> bool {
    let mut on = BOOL(1);
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut on as *mut _ as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .map_or(true, |()| on.as_bool())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default, Clone)]
    struct Mem {
        keys: HashMap<String, RegMap>,
        fail: Option<&'static str>,
    }
    impl Mem {
        fn norm(k: &str) -> String {
            k.trim_matches('\\').to_ascii_lowercase()
        }
    }
    impl RegStore for Mem {
        fn read(&self, k: &str) -> Result<Option<RegMap>> {
            Ok(self.keys.get(&Self::norm(k)).cloned())
        }
        fn write(&mut self, k: &str, v: &RegMap) -> Result<()> {
            if self.fail.is_some_and(|f| f.eq_ignore_ascii_case(k)) {
                return Err(Win32Error::msg("registry", "fail"));
            }
            self.keys.insert(Self::norm(k), v.clone());
            Ok(())
        }
        fn del_tree(&mut self, k: &str) -> Result<()> {
            let p = Self::norm(k);
            self.keys
                .retain(|x, _| x != &p && !x.starts_with(&format!("{p}\\")));
            Ok(())
        }
        fn set_val(&mut self, k: &str, n: &str, v: RegVal) -> Result<()> {
            let e = self.keys.entry(Self::norm(k)).or_default();
            e.retain(|x, _| !x.eq_ignore_ascii_case(n));
            e.insert(n.into(), v);
            Ok(())
        }
        fn del_val(&mut self, k: &str, n: &str) -> Result<()> {
            if let Some(e) = self.keys.get_mut(&Self::norm(k)) {
                e.retain(|x, _| !x.eq_ignore_ascii_case(n));
            }
            Ok(())
        }
    }

    #[test]
    fn desktop_cascade_upgrades_legacy_verb_and_rolls_back_as_a_unit() {
        let exe = PathBuf::from(r"C:\Program Files\TuckDesk\TuckDesk.exe");
        let scope = ContextMenuScope::DesktopBackground;
        let mut service =
            ContextMenuService::new_inner(Mem::default(), exe.clone(), scope, |_| Ok(true), || {});
        let legacy = scope.cmd_key();
        service
            .store
            .write(DESK_VERB, &kv([("", RegVal::Str("Old".into()))]))
            .unwrap();
        service
            .store
            .write(&legacy, &kv([("", RegVal::Str(scope.build_cmd(&exe)))]))
            .unwrap();
        assert_eq!(
            service.read_state().unwrap().status,
            ContextMenuStatus::Broken
        );
        let original = service.store.keys.clone();
        service.store.fail = Some(DESK_PREF);
        let labels = ["新建抽屉", "新建便签", "新建待办", "整理桌面"];
        assert!(service.enable_desktop(labels).is_err());
        assert_eq!(service.store.keys, original);
        service.store.fail = None;
        service.enable_desktop(labels).unwrap();
        assert_eq!(
            service.read_state().unwrap().status,
            ContextMenuStatus::Enabled
        );
        assert!(service.store.read(&legacy).unwrap().is_none());
        for ((key, flag), label) in DESKTOP_ACTIONS.into_iter().zip(labels) {
            let child = desktop_verb(key);
            let values = service.store.read(&child).unwrap().unwrap();
            assert_eq!(find_str(&values, "MUIVerb"), Some(label));
            let command = service
                .store
                .read(&format!(r"{child}\command"))
                .unwrap()
                .unwrap();
            assert_eq!(
                find_str(&command, ""),
                Some(desktop_command(&exe, flag).as_str())
            );
        }
        let mut other = ContextMenuService::new_inner(
            service.store.clone(),
            r"D:\Other.exe".into(),
            scope,
            |_| Ok(true),
            || {},
        );
        assert_eq!(
            other.read_state().unwrap().status,
            ContextMenuStatus::OtherCopy
        );
        assert!(other.disable().is_err() && other.enable_desktop(labels).is_err());
        let installed = service.store.keys.clone();
        service.store.fail = Some(DESK_PREF);
        assert!(service.disable().is_err());
        assert_eq!(service.store.keys, installed);
        service.store.fail = None;
        service.store.del_tree(&desktop_verb("03Todo")).unwrap();
        assert_eq!(
            service.read_state().unwrap().status,
            ContextMenuStatus::Broken
        );
        service.enable_desktop(labels).unwrap();
        service.disable().unwrap();
        assert_eq!(
            service.read_state().unwrap().status,
            ContextMenuStatus::Disabled
        );
    }

    fn legacy_desktop() -> ContextMenuService<Mem> {
        let scope = ContextMenuScope::DesktopBackground;
        let old = Path::new(r"C:\Old\TuckPane.exe");
        let mut store = Mem::default();
        let owner = RegVal::Str(old.display().to_string());
        store
            .write(
                DESK_VERB,
                &kv([
                    ("", RegVal::Str("TuckPane".into())),
                    ("OwnerExecutable", owner.clone()),
                ]),
            )
            .unwrap();
        store
            .write(
                &scope.cmd_key(),
                &kv([("", RegVal::Str(scope.build_cmd(old)))]),
            )
            .unwrap();
        store
            .write(
                DESK_PREF,
                &kv([("Enabled", RegVal::Dword(1)), ("OwnerExecutable", owner)]),
            )
            .unwrap();
        ContextMenuService::new_inner(
            store,
            r"C:\Now\TuckDesk.exe".into(),
            scope,
            |p| Ok(p != Path::new(r"C:\Old\TuckPane.exe")),
            || {},
        )
    }

    #[test]
    fn only_explicit_repair_can_rebind_a_removed_tuckpane_desktop_menu() {
        let mut svc = legacy_desktop();
        let labels = ["新建抽屉", "新建便签", "新建待办", "整理桌面"];
        let old = svc.store.keys.clone();
        assert_eq!(svc.read_state().unwrap().status, ContextMenuStatus::Broken);
        assert!(!svc.accepts_install_default().unwrap());
        assert!(svc.disable().is_err());
        assert!(svc.enable_desktop(labels).is_err());
        assert_eq!(svc.store.keys, old);
        svc.store.fail = Some(DESK_PREF);
        assert!(svc.repair_desktop(labels).is_err());
        assert_eq!(svc.store.keys, old);
        svc.store.fail = None;
        svc.repair_desktop(labels).unwrap();
        let state = svc.read_state().unwrap();
        assert_eq!(state.status, ContextMenuStatus::Enabled);
        assert_eq!(state.executable.as_ref(), Some(&svc.exe));
        assert!(svc.store.read(&svc.scope.cmd_key()).unwrap().is_none());
        let pref = svc.store.read(DESK_PREF).unwrap().unwrap();
        assert_eq!(find_str(&pref, "OwnerExecutable"), svc.exe.to_str());
        svc.disable().unwrap();
        assert_eq!(
            svc.read_state().unwrap().status,
            ContextMenuStatus::Disabled
        );
    }

    #[test]
    fn repair_rechecks_the_target_and_preserves_live_or_unverified_registrations() {
        let mut svc = legacy_desktop();
        let labels = ["Drawer", "Note", "Todo", "Organize"];
        assert_eq!(svc.read_state().unwrap().status, ContextMenuStatus::Broken);
        let old = svc.store.keys.clone();
        svc.exists = |_| Ok(true);
        assert_eq!(
            svc.read_state().unwrap().status,
            ContextMenuStatus::OtherCopy
        );
        assert!(svc.repair_desktop(labels).is_err());
        svc.exists = |p| {
            if p.ends_with("TuckPane.exe") {
                Err(std::io::ErrorKind::PermissionDenied.into())
            } else {
                Ok(true)
            }
        };
        assert!(svc.repair_desktop(labels).is_err());
        assert_eq!(svc.store.keys, old);

        let mut svc = legacy_desktop();
        let key = svc.scope.cmd_key();
        for cmd in [
            r#""C:\Now\TuckDesk.exe" --create-organizer"#,
            r#""C:\Old\TuckPane.exe" --unknown"#,
        ] {
            svc.store
                .set_val(&key, "", RegVal::Str(cmd.into()))
                .unwrap();
            let conflict = svc.store.keys.clone();
            assert_eq!(
                svc.read_state().unwrap().status,
                ContextMenuStatus::Unverified
            );
            assert!(svc.repair_desktop(labels).is_err());
            assert_eq!(svc.store.keys, conflict);
        }
    }

    #[test]
    fn install_defaults_respect_opt_out_and_existing_verbs() {
        for scope in [
            ContextMenuScope::Directory,
            ContextMenuScope::DesktopBackground,
        ] {
            let mut svc = ContextMenuService::new_inner(
                Mem::default(),
                PathBuf::from(r"C:\App\TuckDesk.exe"),
                scope,
                |_| Ok(true),
                || {},
            );
            assert!(svc.accepts_install_default().unwrap());
            svc.enable("Start").unwrap();
            assert!(!svc.accepts_install_default().unwrap());
            svc.disable().unwrap();
            assert!(!svc.accepts_install_default().unwrap());
            svc.store.del_tree(scope.keys().1).unwrap();
            svc.store
                .set_val(scope.keys().0, "", RegVal::Str("Other".into()))
                .unwrap();
            assert!(!svc.accepts_install_default().unwrap());
        }
    }

    #[test]
    fn file_verb_is_opt_in_collects_documents_and_rolls_back() {
        let scope = ContextMenuScope::File;
        let mut svc = ContextMenuService::new_inner(
            Mem::default(),
            PathBuf::from(r"C:\App Files\TuckDesk.exe"),
            scope,
            |_| Ok(true),
            || {},
        );
        assert_eq!(
            svc.read_state().unwrap().status,
            ContextMenuStatus::Disabled
        );
        assert!(!svc.accepts_install_default().unwrap());
        svc.store.fail = Some(FILE_PREF);
        assert!(svc.enable("收纳到抽屉").is_err());
        assert_eq!(
            svc.read_state().unwrap().status,
            ContextMenuStatus::Disabled
        );
        svc.store.fail = None;
        svc.enable("收纳到抽屉").unwrap();
        assert_eq!(svc.read_state().unwrap().status, ContextMenuStatus::Enabled);
        let v = svc.store.read(FILE_VERB).unwrap().unwrap();
        assert_eq!(find_str(&v, "MultiSelectModel"), Some("Document"));
        let cmd = svc.store.read(&scope.cmd_key()).unwrap().unwrap();
        assert_eq!(
            find_str(&cmd, ""),
            Some(r#""C:\App Files\TuckDesk.exe" --collect "%1""#)
        );
        assert!(svc.store.read(DIR_VERB).unwrap().is_none());
        svc.disable().unwrap();
        assert_eq!(
            svc.read_state().unwrap().status,
            ContextMenuStatus::Disabled
        );
    }

    #[test]
    fn startup_and_context_menu_lifecycle_with_rollback() {
        let mut m = Mem::default();
        m.set_val(
            RUN_KEY,
            LEGACY_VAL,
            RegVal::Str(r#""C:\Old\GlassFolder.exe""#.into()),
        )
        .unwrap();
        let (mut s, exe) = (
            StartupRegistryService(m),
            Path::new(r"C:\Apps\TuckPane.exe"),
        );
        assert!(s.apply(true, exe, true).unwrap().removed_legacy_value && !s.is_enabled().unwrap());
        assert!(s.apply(true, exe, false).unwrap().removed_legacy_value && s.is_enabled().unwrap());
        assert!(s.apply(false, exe, false).is_ok() && !s.is_enabled().unwrap());
        let (a, b) = (
            PathBuf::from(r"C:\A\TuckPane.exe"),
            PathBuf::from(r"C:\B\TuckPane.exe"),
        );
        let mk = |st, p| {
            ContextMenuService::new_inner(st, p, ContextMenuScope::Directory, |_| Ok(true), || {})
        };
        let mut sa = mk(Mem::default(), a.clone());
        sa.enable("Create Organizer Here").unwrap();
        assert_eq!(sa.read_state().unwrap().status, ContextMenuStatus::Enabled);
        let mut sb = mk(sa.store.clone(), b);
        assert!(
            sb.read_state().unwrap().status == ContextMenuStatus::OtherCopy
                && sb.disable().is_err()
        );
        let mut sf = mk(
            Mem {
                fail: Some(DIR_PREF),
                ..Default::default()
            },
            a,
        );
        assert!(
            sf.enable("Rollback").is_err()
                && sf.read_state().unwrap().status == ContextMenuStatus::Disabled
        );
        let _ = is_client_area_animation_enabled();
    }
}
