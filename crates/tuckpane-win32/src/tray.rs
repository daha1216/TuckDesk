//! Notification area commands for TuckDesk. The existing GUID keeps the shell preference.

use crate::error::{ChannelBridge, Result, Win32Error};
use crossbeam_channel::select;
use std::sync::atomic::Ordering;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
pub const TUCKPANE_TRAY_GUID: u128 = 0x019d_2f2d_0bfb_7ff0_98f5_d930_93bb_0b5d;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum TrayCommand {
    OpenConsole = 1,
    ShowAll = 2,
    HideAll = 3,
    ToggleStartup = 4,
    CancelTransfer = 5,
    Exit = 6,
    NewDrawer = 7,
    NewNote = 8,
    NewTodo = 9,
    OrganizeDesktop = 10,
    UndoOrganize = 11,
}
const MENU_IDS: [&str; 11] = [
    "tuckpane.tray.1.open_console",
    "tuckpane.tray.2.show_all",
    "tuckpane.tray.3.hide_all",
    "tuckpane.tray.4.toggle_startup",
    "tuckpane.tray.5.cancel_transfer",
    "tuckpane.tray.6.exit",
    "tuckdesk.tray.new_drawer",
    "tuckdesk.tray.new_note",
    "tuckdesk.tray.new_todo",
    "tuckdesk.tray.organize",
    "tuckdesk.tray.undo",
];
impl TrayCommand {
    pub const ALL: [TrayCommand; 11] = [
        Self::OpenConsole,
        Self::ShowAll,
        Self::HideAll,
        Self::ToggleStartup,
        Self::CancelTransfer,
        Self::Exit,
        Self::NewDrawer,
        Self::NewNote,
        Self::NewTodo,
        Self::OrganizeDesktop,
        Self::UndoOrganize,
    ];
    getters! {
        pub const fn menu_id(self) -> &'static str = MENU_IDS[self as usize - 1];
        pub fn from_menu_id(id: &MenuId) -> Option<Self> = Self::ALL.into_iter().find(|c| c.menu_id() == id.as_ref());
    }
}
pub_structs! {
    #[derive(Debug, Clone)]
    pub struct TrayMenuLabels {
        pub tooltip: String, pub open_console: String, pub new_drawer: String,
        pub new_note: String, pub new_todo: String, pub organize: String, pub undo:Option<String>, pub show_all: String, pub hide_all: String,
        pub toggle_startup: String, pub cancel_transfer: String,
        pub exit: String, pub startup_checked: bool, pub transfer_active: bool,
    }
    pub struct TrayMenuHandles { pub menu: Menu, pub toggle_startup: CheckMenuItem, pub cancel_transfer: MenuItem }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    Command(TrayCommand),
    LeftClick,
    DoubleClick,
}
impl TrayMenuHandles {
    pub fn build(l: &TrayMenuLabels) -> Result<Self> {
        use TrayCommand as C;
        let menu = Menu::new();
        let mi = |c: C, t: &str, en: bool| MenuItem::with_id(c.menu_id(), t, en, None);
        let toggle_startup = CheckMenuItem::with_id(
            C::ToggleStartup.menu_id(),
            &l.toggle_startup,
            true,
            l.startup_checked,
            None,
        );
        let cancel_transfer = mi(C::CancelTransfer, &l.cancel_transfer, l.transfer_active);
        let add = |c, label| {
            menu.append(&mi(c, label, true))
                .map_err(|e| Win32Error::msg("tray", e.to_string()))
        };
        let sep = || {
            menu.append(&PredefinedMenuItem::separator())
                .map_err(|e| Win32Error::msg("tray", e.to_string()))
        };
        add(C::NewDrawer, &l.new_drawer)?;
        add(C::NewNote, &l.new_note)?;
        add(C::NewTodo, &l.new_todo)?;
        sep()?;
        add(C::OrganizeDesktop, &l.organize)?;
        if let Some(label) = &l.undo {
            add(C::UndoOrganize, label)?;
        }
        add(C::ShowAll, &l.show_all)?;
        add(C::HideAll, &l.hide_all)?;
        if l.transfer_active {
            menu.append(&cancel_transfer)
                .map_err(|e| Win32Error::msg("tray", e.to_string()))?;
        }
        sep()?;
        add(C::OpenConsole, &l.open_console)?;
        menu.append(&toggle_startup)
            .map_err(|e| Win32Error::msg("tray", format!("tray menu: {e}")))?;
        add(C::Exit, &l.exit)?;
        Ok(Self {
            menu,
            toggle_startup,
            cancel_transfer,
        })
    }
    pub fn set_startup_checked(&self, checked: bool) {
        self.toggle_startup.set_checked(checked);
    }
}
pub struct TrayEventBridge(ChannelBridge<TrayEvent>);
impl TrayEventBridge {
    pub fn start(cap: usize) -> Result<Self> {
        ChannelBridge::start("tuckpane-tray-bridge", cap, |stop_rx, tx, running| {
            let (tray_rx, menu_rx) = (TrayIconEvent::receiver(), MenuEvent::receiver());
            while running.load(Ordering::Acquire) {
                select! {
                    recv(stop_rx) -> _ => break,
                    recv(menu_rx) -> msg => {
                        let Ok(ev) = msg else { break };
                        if let Some(c) = TrayCommand::from_menu_id(ev.id()) { let _ = tx.try_send(TrayEvent::Command(c)); }
                    }
                    recv(tray_rx) -> msg => {
                        let Ok(ev) = msg else { break };
                        let mapped = match ev {
                            TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } => Some(TrayEvent::LeftClick),
                            TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } => Some(TrayEvent::DoubleClick),
                            _ => None,
                        };
                        if let Some(m) = mapped { let _ = tx.try_send(m); }
                    }
                }
            }
        })
        .map(Self)
    }
    getters! {
        pub fn events(&self) -> async_channel::Receiver<TrayEvent> = self.0.events();
        pub fn is_running(&self) -> bool = self.0.is_running();
    }
    pub fn stop(&mut self) {
        self.0.stop();
    }
}
pub_structs! {
    pub struct TrayHost { guid:u128, _tray_icon: TrayIcon, menu_handles: TrayMenuHandles, bridge: TrayEventBridge }
}
impl TrayHost {
    pub fn notify(&self, title: &str, text: &str) -> bool {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Shell::{
            NIF_GUID, NIF_INFO, NIIF_INFO, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
        };
        let data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: HWND(self._tray_icon.window_handle()),
            guidItem: windows_core::GUID::from_u128(self.guid),
            uFlags: NIF_INFO | NIF_GUID,
            dwInfoFlags: NIIF_INFO,
            szInfoTitle: notification_text(title),
            szInfo: notification_text(text),
            ..Default::default()
        };
        // SAFETY: the tray and its message window live until after this synchronous call.
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &data).as_bool() }
    }
    pub fn create(labels: &TrayMenuLabels, icon_rgba: Option<(Vec<u8>, u32, u32)>) -> Result<Self> {
        Self::create_with_guid(labels, icon_rgba, TUCKPANE_TRAY_GUID)
    }
    pub fn create_with_guid(
        labels: &TrayMenuLabels,
        icon_rgba: Option<(Vec<u8>, u32, u32)>,
        guid: u128,
    ) -> Result<Self> {
        let menu_handles = TrayMenuHandles::build(labels)?;
        let icon = match icon_rgba {
            Some((rgba, w, h)) => Icon::from_rgba(rgba, w, h)
                .map_err(|e| Win32Error::msg("tray", format!("icon: {e}")))?,
            None => {
                Icon::from_resource(1, Some((32, 32))).or_else(|_| build_default_tray_icon())?
            }
        };
        let tray_icon = TrayIconBuilder::new()
            .with_id("tuckpane.tray")
            .with_guid(guid)
            .with_tooltip(&labels.tooltip)
            .with_icon(icon)
            .with_menu(Box::new(menu_handles.menu.clone()))
            .with_menu_on_left_click(false)
            .build()
            .map_err(|e| Win32Error::msg("tray", format!("TrayIconBuilder: {e}")))?;
        Ok(Self {
            guid,
            _tray_icon: tray_icon,
            menu_handles,
            bridge: TrayEventBridge::start(64)?,
        })
    }
    getters! {
        pub fn events(&self) -> async_channel::Receiver<TrayEvent> = self.bridge.events();
        pub fn menu_handles(&self) -> &TrayMenuHandles = &self.menu_handles;
    }
}
fn notification_text<const N: usize>(text: &str) -> [u16; N] {
    let mut buf = [0; N];
    let mut n = 0;
    for ch in text.chars().filter(|&c| c != '\0') {
        if n + ch.len_utf16() >= N {
            break;
        }
        n += ch.encode_utf16(&mut buf[n..]).len();
    }
    buf
}

pub fn build_default_tray_icon() -> Result<Icon> {
    const S: u32 = 32;
    let mut rgba = vec![0u8; (S * S * 4) as usize];
    for y in 4..28 {
        for x in 4..28 {
            let i = ((y * S + x) * 4) as usize;
            let px = if x == 4 || x == 27 || y == 4 || y == 27 {
                [210, 232, 255, 255]
            } else {
                [56, 132, 244, 240]
            };
            rgba[i..i + 4].copy_from_slice(&px);
        }
    }
    Icon::from_rgba(rgba, S, S).map_err(|e| Win32Error::msg("tray", format!("default icon: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_text_leaves_space_for_nul_and_complete_surrogate_pairs() {
        assert_eq!(notification_text::<3>("a🎉b"), [97, 0, 0]);
        let full = notification_text::<4>("a🎉b");
        assert_eq!(String::from_utf16(&full[..3]).unwrap(), "a🎉");
        assert_eq!(full[3], 0);
    }

    #[test]
    fn legacy_invocation_ids_are_retired() {
        for old in [
            "tuckpane.tray.7.search_organizers",
            "tuckpane.tray.8.toggle_peek",
        ] {
            assert_eq!(TrayCommand::from_menu_id(&MenuId::new(old)), None);
        }
    }

    #[test]
    fn tray_commands_bridge_and_default_icon() {
        assert!(
            TrayCommand::ALL.len() == 11
                && TrayCommand::ALL
                    .iter()
                    .all(|&c| TrayCommand::from_menu_id(&MenuId::new(c.menu_id())) == Some(c))
        );
        let mut b = TrayEventBridge::start(16).unwrap();
        assert!(b.is_running() && build_default_tray_icon().is_ok());
        b.stop();
        assert!(!b.is_running());
    }
}
