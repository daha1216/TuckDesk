//! Conflict-safe 3-group global hotkey manager (`QuickHide`, `Search`, `Peek`) with atomic rollback.

use crate::error::{ChannelBridge, Result, Win32Error};
use crossbeam_channel::select;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum HotkeyGroup {
    QuickHide = 0x0054_5001,
    Search = 0x0054_5002,
    Peek = 0x0054_5003,
}
impl HotkeyGroup {
    pub const ALL: [HotkeyGroup; 3] = [Self::QuickHide, Self::Search, Self::Peek];
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::QuickHide => "QuickHide",
            Self::Search => "Search",
            Self::Peek => "Peek",
        }
    }
}
pub_structs! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub struct HotkeyCombo { pub modifiers: Modifiers, pub code: Code }
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct HotkeyBindings { pub quick_hide: Option<HotkeyCombo>, pub search: Option<HotkeyCombo>, pub peek: Option<HotkeyCombo> }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct HotkeyTriggerEvent { pub group: HotkeyGroup, pub hotkey_id: u32 }
}
impl HotkeyCombo {
    pub const fn new(modifiers: Modifiers, code: Code) -> Self {
        Self { modifiers, code }
    }
    pub fn to_hotkey(self) -> HotKey {
        HotKey::new(
            (!self.modifiers.is_empty()).then_some(self.modifiers),
            self.code,
        )
    }
    pub fn hotkey_id(self) -> u32 {
        self.to_hotkey().id()
    }
}
pub mod presets {
    use super::*;
    macro_rules! p { ($($n:ident => ($m:expr, $c:expr);)*) => { $(pub fn $n() -> HotkeyCombo { HotkeyCombo::new($m, $c) })* }; }
    p! {
        ctrl_alt_h => (Modifiers::CONTROL | Modifiers::ALT, Code::KeyH);
        ctrl_alt_space => (Modifiers::CONTROL | Modifiers::ALT, Code::Space);
        ctrl_shift_space => (Modifiers::CONTROL | Modifiers::SHIFT, Code::Space);
        ctrl_alt_backquote => (Modifiers::CONTROL | Modifiers::ALT, Code::Backquote);
        ctrl_alt_f => (Modifiers::CONTROL | Modifiers::ALT, Code::KeyF);
        ctrl_alt_k => (Modifiers::CONTROL | Modifiers::ALT, Code::KeyK);
        ctrl_alt_p => (Modifiers::CONTROL | Modifiers::ALT, Code::KeyP);
        ctrl_alt_g => (Modifiers::CONTROL | Modifiers::ALT, Code::KeyG);
        ctrl_alt_shift_p => (Modifiers::CONTROL | Modifiers::ALT | Modifiers::SHIFT, Code::KeyP);
    }
}
impl HotkeyBindings {
    pub fn get(&self, g: HotkeyGroup) -> Option<HotkeyCombo> {
        match g {
            HotkeyGroup::QuickHide => self.quick_hide,
            HotkeyGroup::Search => self.search,
            HotkeyGroup::Peek => self.peek,
        }
    }
    pub fn set(&mut self, g: HotkeyGroup, c: Option<HotkeyCombo>) {
        match g {
            HotkeyGroup::QuickHide => self.quick_hide = c,
            HotkeyGroup::Search => self.search = c,
            HotkeyGroup::Peek => self.peek = c,
        }
    }
    pub fn validate_no_duplicates(&self) -> Result<()> {
        let mut seen = HashMap::new();
        for g in HotkeyGroup::ALL {
            if let Some(c) = self.get(g)
                && let Some(prev) = seen.insert(c, g)
            {
                return Err(Win32Error::HotkeyConflict(format!(
                    "{} and {} share {}",
                    prev.display_name(),
                    g.display_name(),
                    c.to_hotkey()
                )));
            }
        }
        Ok(())
    }
}
pub trait HotkeyBackend {
    fn register_hotkey(&mut self, hk: HotKey) -> Result<()>;
    fn unregister_hotkey(&mut self, hk: HotKey) -> Result<()>;
}
pub struct SystemHotkeyBackend(GlobalHotKeyManager);
impl SystemHotkeyBackend {
    pub fn new() -> Result<Self> {
        GlobalHotKeyManager::new()
            .map(Self)
            .map_err(|e| Win32Error::msg("hotkey", format!("manager: {e}")))
    }
}
impl HotkeyBackend for SystemHotkeyBackend {
    fn register_hotkey(&mut self, hk: HotKey) -> Result<()> {
        self.0
            .register(hk)
            .map_err(|e| Win32Error::msg("hotkey", format!("register `{hk}`: {e}")))
    }
    fn unregister_hotkey(&mut self, hk: HotKey) -> Result<()> {
        self.0
            .unregister(hk)
            .map_err(|e| Win32Error::msg("hotkey", format!("unregister `{hk}`: {e}")))
    }
}
pub struct HotkeyController<B: HotkeyBackend = SystemHotkeyBackend> {
    backend: B,
    active: HotkeyBindings,
    id_to_group: Arc<RwLock<HashMap<u32, HotkeyGroup>>>,
}
impl HotkeyController<SystemHotkeyBackend> {
    pub fn new_system() -> Result<Self> {
        Ok(Self::with_backend(SystemHotkeyBackend::new()?))
    }
}
impl<B: HotkeyBackend> HotkeyController<B> {
    pub fn with_backend(backend: B) -> Self {
        Self {
            backend,
            active: HotkeyBindings::default(),
            id_to_group: Arc::new(RwLock::new(HashMap::new())),
        }
    }
    getters! {
        pub fn active_bindings(&self) -> HotkeyBindings = self.active;
        pub fn group_lookup(&self) -> Arc<RwLock<HashMap<u32, HotkeyGroup>>> = Arc::clone(&self.id_to_group);
    }
    pub fn apply_bindings(&mut self, target: HotkeyBindings) -> Result<()> {
        target.validate_no_duplicates()?;
        if target == self.active {
            return Ok(());
        }
        let (mut unreg, mut reg): (Vec<HotkeyCombo>, Vec<HotkeyCombo>) = (Vec::new(), Vec::new());
        for g in HotkeyGroup::ALL {
            if self.active.get(g) != target.get(g)
                && let Some(c) = self.active.get(g)
            {
                if let Err(err) = self.backend.unregister_hotkey(c.to_hotkey()) {
                    for r in unreg.into_iter().rev() {
                        let _ = self.backend.register_hotkey(r.to_hotkey());
                    }
                    return Err(err);
                }
                unreg.push(c);
            }
        }
        for g in HotkeyGroup::ALL {
            if self.active.get(g) != target.get(g)
                && let Some(c) = target.get(g)
            {
                if let Err(err) = self.backend.register_hotkey(c.to_hotkey()) {
                    for a in reg.into_iter().rev() {
                        let _ = self.backend.unregister_hotkey(a.to_hotkey());
                    }
                    for r in unreg.into_iter().rev() {
                        let _ = self.backend.register_hotkey(r.to_hotkey());
                    }
                    return Err(err);
                }
                reg.push(c);
            }
        }
        self.active = target;
        self.sync_lookup();
        Ok(())
    }
    pub fn unregister_all(&mut self) {
        for g in HotkeyGroup::ALL {
            if let Some(c) = self.active.get(g) {
                let _ = self.backend.unregister_hotkey(c.to_hotkey());
            }
        }
        self.active = HotkeyBindings::default();
        self.sync_lookup();
    }
    fn sync_lookup(&self) {
        if let Ok(mut map) = self.id_to_group.write() {
            map.clear();
            for g in HotkeyGroup::ALL {
                if let Some(c) = self.active.get(g) {
                    map.insert(c.hotkey_id(), g);
                }
            }
        }
    }
}
impl<B: HotkeyBackend> Drop for HotkeyController<B> {
    fn drop(&mut self) {
        self.unregister_all();
    }
}
pub struct HotkeyEventBridge(ChannelBridge<HotkeyTriggerEvent>);
impl HotkeyEventBridge {
    pub fn start(group_lookup: Arc<RwLock<HashMap<u32, HotkeyGroup>>>, cap: usize) -> Result<Self> {
        ChannelBridge::start("tuckpane-hotkey-bridge", cap, move |stop_rx, tx, running| {
            let hk_rx = GlobalHotKeyEvent::receiver();
            while running.load(Ordering::Acquire) {
                select! {
                    recv(stop_rx) -> _ => break,
                    recv(hk_rx) -> msg => {
                        let Ok(ev) = msg else { break };
                        if ev.state() == HotKeyState::Pressed
                            && let Some(group) = group_lookup.read().ok().and_then(|m| m.get(&ev.id()).copied())
                        {
                            let _ = tx.try_send(HotkeyTriggerEvent { group, hotkey_id: ev.id() });
                        }
                    }
                }
            }
        })
        .map(Self)
    }
    getters! {
        pub fn events(&self) -> async_channel::Receiver<HotkeyTriggerEvent> = self.0.events();
        pub fn is_running(&self) -> bool = self.0.is_running();
    }
    pub fn stop(&mut self) {
        self.0.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    #[derive(Default)]
    struct Mock {
        reg: HashSet<u32>,
        blocked: HashSet<u32>,
    }
    impl HotkeyBackend for Mock {
        fn register_hotkey(&mut self, hk: HotKey) -> Result<()> {
            if self.blocked.contains(&hk.id()) || !self.reg.insert(hk.id()) {
                Err(Win32Error::msg("hotkey", "err"))
            } else {
                Ok(())
            }
        }
        fn unregister_hotkey(&mut self, hk: HotKey) -> Result<()> {
            self.reg.remove(&hk.id());
            Ok(())
        }
    }

    #[test]
    fn hotkey_conflict_rollback_swap_and_bridge() {
        let mut bk = Mock::default();
        bk.blocked.insert(presets::ctrl_alt_k().hotkey_id());
        let mut ctrl = HotkeyController::with_backend(bk);
        let init = HotkeyBindings {
            quick_hide: Some(presets::ctrl_alt_h()),
            search: Some(presets::ctrl_alt_f()),
            peek: Some(presets::ctrl_alt_p()),
        };
        ctrl.apply_bindings(init).unwrap();
        let dup = HotkeyBindings {
            search: init.quick_hide,
            ..init
        };
        assert!(matches!(
            ctrl.apply_bindings(dup),
            Err(Win32Error::HotkeyConflict(_))
        ));
        let bad = HotkeyBindings {
            quick_hide: Some(presets::ctrl_alt_space()),
            search: Some(presets::ctrl_alt_k()),
            peek: Some(presets::ctrl_alt_p()),
        };
        assert!(ctrl.apply_bindings(bad).is_err() && ctrl.active_bindings() == init);
        let swap = HotkeyBindings {
            quick_hide: Some(presets::ctrl_alt_f()),
            search: Some(presets::ctrl_alt_h()),
            peek: Some(presets::ctrl_alt_g()),
        };
        ctrl.apply_bindings(swap).unwrap();
        let mut b = HotkeyEventBridge::start(ctrl.group_lookup(), 16).unwrap();
        assert!(b.is_running());
        b.stop();
        assert!(!b.is_running());
    }
}
