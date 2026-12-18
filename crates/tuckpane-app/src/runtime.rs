//! Multi-window GPUI + Win32 desktop runtime coordinator (`AppRuntime`).

use crate::sandbox_demo::SandboxDemoFixture;
mod capture;
mod documents;
mod file_drag;
mod personalization;
mod picker;
mod reminders;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Bounds, Context, Entity, Global, Pixels,
    Render, Styled as _, Subscription, TitlebarOptions, WeakEntity, Window,
    WindowBackgroundAppearance as WinBg, WindowBounds, WindowKind, WindowOptions, point, px, size,
};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};
use tuckpane_core::layout::{DisplayInfo as CDisp, *};
use tuckpane_core::models::{
    GlobalSettings as Glob, OrganizerDefinition as Org, OrganizerDockEdge as Edge,
    OrganizerExpandedContentMode as ContentMode, OrganizerExpansionMode as ExpMode,
    OrganizerPlacementMode as PlaceMode, *,
};
use tuckpane_ui::controller::TransitionPlanState;
use tuckpane_ui::{AppController as Ctrl, AppearancePreference as Appear, *};
use tuckpane_win32::display::{DisplayInfo as WDisp, PhysicalPoint as Pt, PhysicalRect as Phys, *};

use tuckpane_win32::window::{
    CornerPreference as Corner, RawHwnd as Hwnd, SystemBackdrop as Backdrop, *,
};
use tuckpane_win32::{
    desktop_layer::*, hooks::*, ole_drag::*, shell_events::*, single_instance::*, tray::*,
    wallpaper::*, watcher::*,
};
use uuid::Uuid;
type Cx<'a> = Context<'a, AppRuntime>;
type Rx<T> = async_channel::Receiver<T>;
type Tx<T> = async_channel::Sender<T>;
// One bit per active blur radius (1–48 px), one set per window family.
type BackdropSig = (bool, [u64; 2]);
type BlurCache = HashMap<u8, Vec<CachedMonitorBackdrop>>;
type Material = (WinBg, Backdrop, Corner);
type ViewWin<V> = (AnyWindowHandle, Entity<V>, Option<Hwnd>);

// The root window is a GPUI Root, so keep a weak reference to the actual editor.
// Read its current path when opening a document again: the title can rename it.
trait OpenDocument {
    fn key(&self, cx: &App) -> Option<String>;
    fn window_state(&self, cx: &App) -> Option<(PathBuf, productivity::DocumentWindowState)>;
    fn prepare_close(&self, w: &mut Window, cx: &mut App) -> bool;
}
impl<V: productivity::DesktopDocument> OpenDocument for WeakEntity<V> {
    fn key(&self, cx: &App) -> Option<String> {
        self.upgrade().map(|view| norm_key(view.read(cx).path()))
    }
    fn window_state(&self, cx: &App) -> Option<(PathBuf, productivity::DocumentWindowState)> {
        let editor = self.upgrade()?;
        let view = editor.read(cx);
        Some((view.path().to_path_buf(), view.window_state()?))
    }
    fn prepare_close(&self, w: &mut Window, cx: &mut App) -> bool {
        self.update(cx, |view, cx| view.prepare_close(w, cx))
            .unwrap_or(true)
    }
}
type DocumentWindows = HashMap<AnyWindowHandle, (Box<dyn OpenDocument>, Option<Hwnd>)>;
const ORG_MAT: Material = (WinBg::Transparent, Backdrop::None, Corner::DoNotRound);
const DISPLAY_DEBOUNCE: Duration = Duration::from_millis(250);
const STARTUP_TRIM_DELAY: Duration = Duration::from_secs(5);
const IDLE_TRIM_INTERVAL: Duration = Duration::from_secs(300);
const CONSOLE_TRIM_DELAY: Duration = Duration::from_secs(10);
const TOPOLOGY_INIT_SAVE_DELAY: Duration = Duration::from_secs(2);
const TOPOLOGY_SAVE_DEBOUNCE: Duration = Duration::from_millis(800);
const UPDATE_CHECK_INITIAL_DELAY: Duration = Duration::from_secs(30);
const UPDATE_CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const CONSOLE_AUX_FILE: &str = "console-window-state.json";

const TARGETS: [ThemeTarget; 2] = [ThemeTarget::Organizer, ThemeTarget::Station];

macro_rules! wire_svc {
    ($res:expr, $lbl:literal, $cb:expr, $cx:expr) => {
        $res.inspect_err(|e| warn!(error = %e, "{} unavailable", $lbl))
            .ok()
            .inspect(|s| Self::spawn_rx(s.events(), $cb, $cx))
    };
}
macro_rules! helper_fns {
    ($($item:item)*) => { $($item)* };
}
macro_rules! structs {
    ($( $(#[$m:meta])* $svis:vis struct $name:ident { $( $vis:vis $f:ident : $t:ty ),* $(,)? } )*) => {
        $( $(#[$m])* $svis struct $name { $( $vis $f: $t, )* } )*
    };
}
structs! {
    pub struct ActiveRuntime { pub _runtime: Entity<AppRuntime> }
    struct WinCtx { hwnd: Option<Hwnd>, dark: bool, weak: WeakEntity<AppRuntime>, ctrl: Entity<Ctrl> }
    struct OrgWin {
        owner: Rc<Cell<Uuid>>, win: ViewWin<OrganizerWindowView>, drop_target: Option<DropTargetRegistration>,
        mode: PlaceMode, bridge: TransitionBridgeOverlay, seq: u64, cloaked: bool, dark: Option<bool>,
    }
    #[derive(Default)]
    struct BgServices {
        reminder_timer: Option<gpui_kit::Task<()>>,
        document_timer: Option<gpui_kit::Task<()>>,
        walls: Arc<Vec<MonitorWallpaperBuffer>>, wall_ep: u64, wall_busy: bool, wall_dirty: bool,
        blur_running: bool,
        wall_loaded: bool, disp_gen: u64, bd_sig: Option<BackdropSig>,
        dv: Option<DesktopIconView>, tray: Option<TrayHost>, shell: Option<ShellBroadcastMonitor>,
 last_lang: Option<AppLanguage>,
        picker: picker::PickerSync,
        last_auto_sync_desktop: Option<bool>,
        topo_save_ep: u64, saving_auto_topology: bool, last_layout_sig: Option<u64>,
 _mouse: Option<DesktopMouseHook>, station_wake_tx: Option<Tx<()>>,
        watch: HashMap<Uuid, DirectoryWatcher>, rec: Option<DesktopReconcilerWatcher>,
        _act: Option<ActWatcher>,
    }
    #[derive(Default)]
    struct WinSlots {
        editor: Option<ViewWin<DrawerAppearanceView>>, editor_generation: u64,
        con: Option<ViewWin<ConsoleWindowView>>, con_max: bool, trim_ep: u64,
pending_rename: HashSet<Uuid>,
        orgs: HashMap<Uuid, OrgWin>, opening_orgs: HashSet<Uuid>, resync_orgs: bool,
        trans: HashMap<Uuid, u64>,
        docs: [DocumentWindows; 2], opening_docs:HashSet<String>,
    }
    pub struct AppRuntime {
        c: Entity<Ctrl>, w: WinSlots, bg: BgServices, window_book: documents::WindowBook, _guard: Arc<SingleInstanceGuard>,
        _subs: Vec<Subscription>, fixture: Option<SandboxDemoFixture>,
        shot_dir: Option<PathBuf>, cap_tabs: bool, theme_override: Option<Appear>,
        stop: Arc<AtomicBool>,
    }
}
impl Global for ActiveRuntime {}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ConsoleAux {
    #[serde(default)]
    maximized: bool,
    #[serde(default)]
    appearance: SavedAppearance,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum SavedAppearance {
    #[default]
    System,
    Light,
    Dark,
}
impl From<Appear> for SavedAppearance {
    fn from(v: Appear) -> Self {
        match v {
            Appear::System => Self::System,
            Appear::Light => Self::Light,
            Appear::Dark => Self::Dark,
        }
    }
}
impl From<SavedAppearance> for Appear {
    fn from(v: SavedAppearance) -> Self {
        match v {
            SavedAppearance::System => Self::System,
            SavedAppearance::Light => Self::Light,
            SavedAppearance::Dark => Self::Dark,
        }
    }
}
struct ActWatcher(Arc<AtomicBool>, Option<JoinHandle<()>>);
impl Drop for ActWatcher {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
        let _ = self.1.take().map(JoinHandle::join);
    }
}
helper_fns! {
    impl OrgWin {
        fn new(owner: Rc<Cell<Uuid>>, win: ViewWin<OrganizerWindowView>, drop_target: Option<DropTargetRegistration>, mode: PlaceMode, dark: bool) -> Self {
            Self { owner, win, drop_target, mode, bridge: TransitionBridgeOverlay::new(), seq: 0, cloaked: false, dark: Some(dark) }
        }
        fn hwnd(&self) -> Option<Hwnd> { self.win.2.filter(|h| h.is_valid()) }
        fn begin_cloak(&mut self, id: Uuid, qhide: bool) {
            let Some(h) = self.hwnd() else { return };
            if !qhide && !self.cloaked && let Ok(r) = get_window_bounds(h) && !r.is_empty() {
                let _ = self.bridge.capture_and_show(r, Some(h), is_topmost(h)).inspect_err(|e| debug!(organizer_id = %id, error = %e, "bridge degraded"));
            }
            if !self.cloaked { let _ = set_cloaked(h, true); self.cloaked = true; }
        }
        fn finish_reveal(&mut self, seq: u64) {
            if self.seq != seq || (!self.cloaked && !self.bridge.is_visible()) { return; }
            if self.cloaked { let _ = self.hwnd().map(|h| set_cloaked(h, false)); self.cloaked = false; }
            self.bridge.hide();
        }
    }
}
impl AppRuntime {
    pub fn bootstrap(
        paths: AppPaths,
        guard: SingleInstanceGuard,
        action: PrimaryLaunchAction,
        fixture: Option<SandboxDemoFixture>,
        shot_dir: Option<PathBuf>,
        theme_override: Option<Appear>,
        cx: &mut App,
    ) {
        let (rtx, rrx) = async_channel::unbounded();
        let cap_tabs = crate::cli::AppCliOptions::from_env().capture_console_tabs;
        let saved_aux = std::fs::read_to_string(paths.local_root.join(CONSOLE_AUX_FILE))
            .ok()
            .and_then(|s| serde_json::from_str::<ConsoleAux>(&s).ok())
            .unwrap_or_default();
        let con_max = saved_aux.maximized;
        let window_book = documents::WindowBook::open(&paths.local_root);
        let router = Arc::new(move |r| {
            let _ = rtx.try_send(r);
        });
        let c = cx.new(|cx| {
            let controller = Ctrl::load_config(paths, Some(router));
            controller.observe_writes(cx);
            controller
        });
        cx.set_global(TuckPaneAppState {
            controller: c.clone(),
        });
        let pref = theme_override.unwrap_or_else(|| saved_aux.appearance.into());
        c.update(cx, |ctrl, cx| ctrl.set_appearance(pref, None, cx));
        let init_s = c.read(cx).settings().clone();
        let init_layout_sig = org_layout_sig(c.read(cx).organizers());
        motion::sync_gpui_reduce_motion_for_settings(&init_s, cx);
        let dv = find_desktop_icon_view(true).ok();
        let dv_h = dv.map_or(0isize, |v| v.def_view.0);
        let (tb, wb, bd) = (
            register_taskbar_created_message(),
            windows_build_number(),
            supports_system_backdrop(),
        );
        info!(def_view = dv_h, taskbar_msg = ?tb, win_build = wb, backdrop_supported = bd, "Win32 desktop layer probe complete");
        let rt = cx.new(|cx| {
            let sub = cx.subscribe(&c, |rt: &mut Self, _, ev, cx| rt.on_ctrl_event(ev, cx));
            let w = WinSlots {
                con_max,
                ..Default::default()
            };
            let bg = BgServices {
                dv,
                last_lang: Some(init_s.language),
                last_auto_sync_desktop: Some(init_s.auto_sync_desktop_updates_enabled),
                last_layout_sig: init_s
                    .auto_apply_topology_snapshots
                    .then_some(init_layout_sig),
                ..Default::default()
            };
            let stop = Arc::new(AtomicBool::new(false));
            Self {
                c: c.clone(),
                window_book,
                w,
                bg,
                _guard: Arc::new(guard),
                _subs: vec![sub],
                fixture,
                shot_dir,
                cap_tabs,
                theme_override,
                stop,
            }
        });
        cx.set_global(ActiveRuntime {
            _runtime: rt.clone(),
        });
        rt.update(cx, |rt, cx| {
            rt.reload_wallpapers(cx);
            rt.start_bg_services(rrx, cx);
            rt.upd(cx, |c, cx| c.refresh_all_organizers(cx));
            rt.sync_org_windows(cx);
            rt.sync_watchers(cx);
            if rt.c.read(cx).settings().auto_apply_topology_snapshots {
                rt.schedule_auto_topology_save(TOPOLOGY_INIT_SAVE_DELAY, cx);
            }
            rt.dispatch_launch(action, cx);
            rt.schedule_shots(cx);
            rt.restore_interrupted_documents(cx);
        });
    }
    fn rd<R>(&self, cx: &Cx<'_>, f: impl FnOnce(&Ctrl) -> R) -> R {
        f(self.c.read(cx))
    }
    fn upd<R>(&self, cx: &mut Cx<'_>, f: impl FnOnce(&mut Ctrl, &mut Context<Ctrl>) -> R) -> R {
        self.c.update(cx, f)
    }
    fn is_dark(&self, cx: &Cx<'_>) -> bool {
        self.c
            .read(cx)
            .appearance()
            .resolves_dark(cx.window_appearance())
    }
    fn ensure_dv(&mut self) -> Option<DesktopIconView> {
        if !self.bg.dv.is_some_and(|v| v.is_still_valid()) {
            self.bg.dv = find_desktop_icon_view(true).ok();
        }
        self.bg.dv
    }
    fn org_snap(&self, id: Uuid, cx: &Cx<'_>) -> Option<(Org, bool, Glob)> {
        let c = self.c.read(cx);
        Some((
            c.organizer_for_window(id)?,
            c.is_organizer_expanded(id),
            c.settings().clone(),
        ))
    }
    fn after(
        &self,
        d: Duration,
        cx: &mut Cx<'_>,
        f: impl FnOnce(&mut Self, &mut Cx<'_>) + 'static,
    ) {
        let stop = Arc::clone(&self.stop);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(d).await;
            if !stop.load(Ordering::Acquire) {
                let _ = this.update(cx, f);
            }
        })
        .detach();
    }
    fn spawn_rx<T: 'static>(
        rx: Rx<T>,
        f: impl Fn(&mut Self, T, &mut Cx<'_>) + 'static,
        cx: &mut Cx<'_>,
    ) {
        cx.spawn(async move |this, cx| {
            while let Ok(m) = rx.recv().await {
                if this.update(cx, |rt, cx| f(rt, m, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }
    fn spawn_loop<S: 'static, F>(&self, mut st: S, tick: F, cx: &mut Cx<'_>)
    where
        F: Fn(&mut Self, &mut S, &mut Cx<'_>) -> Option<Duration> + 'static,
    {
        let stop = Arc::clone(&self.stop);
        cx.spawn(async move |this, cx| {
            while !stop.load(Ordering::Acquire) {
                let Ok(Some(w)) = this.update(cx, |rt, cx| tick(rt, &mut st, cx)) else {
                    break;
                };
                cx.background_executor().timer(w).await;
            }
        })
        .detach();
    }
    fn open_win<V: Render, F1, F2>(
        &self,
        trans: bool,
        opts: WindowOptions,
        cx: &mut Cx<'_>,
        build: F1,
        ready: F2,
    ) where
        F1: FnOnce(&mut Window, WinCtx, &mut App) -> Entity<V> + 'static,
        F2: FnOnce(&mut Self, ViewWin<V>, bool, &mut Cx<'_>) + 'static,
    {
        self.open_win_opt(trans, opts, cx, build, move |rt, res, cx| {
            if let Some((vw, dark)) = res {
                ready(rt, vw, dark, cx);
            }
        });
    }
    fn open_win_opt<V: Render, F1, F2>(
        &self,
        trans: bool,
        opts: WindowOptions,
        cx: &mut Cx<'_>,
        build: F1,
        ready: F2,
    ) where
        F1: FnOnce(&mut Window, WinCtx, &mut App) -> Entity<V> + 'static,
        F2: FnOnce(&mut Self, Option<(ViewWin<V>, bool)>, &mut Cx<'_>) + 'static,
    {
        let (ctrl, weak) = (self.c.clone(), cx.entity().downgrade());
        let meta = Rc::new(RefCell::new((None, None, false)));
        let m_in = Rc::clone(&meta);
        let win = cx.open_window(opts, move |win, cx| {
            let (pref, lang) = {
                let c = ctrl.read(cx);
                (c.appearance(), c.language())
            };
            let dark = sync_gpui_theme(pref, lang, Some(win), cx).is_dark;
            let hwnd = hwnd_from_window_handle(win).ok();
            let view = build(
                win,
                WinCtx {
                    hwnd,
                    dark,
                    weak,
                    ctrl,
                },
                cx,
            );
            *m_in.borrow_mut() = (Some(view.clone()), hwnd, dark);
            cx.new(|cx| {
                let mut r = gpui_kit::base::Root::new(view, win, cx);
                if trans {
                    r.style().background = Some(gpui_kit::transparent_black().into());
                }
                r
            })
        });
        cx.spawn(async move |this, cx| {
            let outcome = match win.await {
                Ok(w) => {
                    let (v, hwnd, dark) = {
                        let mut m = meta.borrow_mut();
                        (m.0.take(), m.1, m.2)
                    };
                    v.map(|v| ((w.into(), v, hwnd), dark))
                }
                Err(_) => None,
            };
            let _ = this.update(cx, |rt, cx| ready(rt, outcome, cx));
        })
        .detach();
    }
    fn start_organizing_loop(&self, cx: &mut Cx<'_>) {
        self.spawn_loop(
            (),
            |rt, _, cx| {
                let enabled = rt.rd(cx, |c| !c.state().extensions.scheduled_drawers.is_empty());
                if enabled {
                    rt.upd(cx, |c, cx| c.tick_organizing(cx));
                }
                Some(Duration::from_secs(if enabled { 10 } else { 30 }))
            },
            cx,
        );
    }
    fn start_bg_services(&mut self, rrx: Rx<WindowRouteRequest>, cx: &mut Cx<'_>) {
        Self::spawn_rx(rrx, Self::handle_route, cx);
        Self::spawn_rx(self._guard.forwarded_launches(), Self::handle_forwarded, cx);
        let (atx, arx) = async_channel::bounded(4);
        let (g, stop) = (Arc::clone(&self._guard), Arc::clone(&self.stop));
        let b = thread::Builder::new().name("tuckpane-single-instance-watch".into());
        let th = b
            .spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    match g.wait_for_activation(Duration::from_millis(250)) {
                        Ok(true) => {
                            let _ = atx.try_send(());
                        }
                        Ok(false) => {}
                        Err(_) => break,
                    }
                }
            })
            .ok();
        self.bg._act = Some(ActWatcher(Arc::clone(&self.stop), th));
        Self::spawn_rx(arx, |rt, (), cx| rt.open_console(cx), cx);
        self.spawn_loop(
            false,
            |rt, armed, _cx| {
                let dv_ok = rt.bg.dv.is_some_and(|v| v.is_still_valid());
                if *armed && !dv_ok {
                    rt.apply_org_band();
                }
                *armed = true;
                Some(Duration::from_secs(if dv_ok { 8 } else { 2 }))
            },
            cx,
        );
        if self.shot_dir.is_some() {
            return;
        }
        self.recreate_tray(cx);
        self.arm_reminders(cx);
        let sh = ShellBroadcastMonitor::start_default();
        self.bg.shell = wire_svc!(sh, "ShellBroadcastMonitor", Self::handle_shell, cx);

        let mh = DesktopMouseHook::start(64);
        self.bg._mouse = wire_svc!(mh, "DesktopMouseHook", Self::handle_mouse, cx);
        let (st_tx, st_rx) = async_channel::bounded(1);
        self.bg.station_wake_tx = Some(st_tx);
        let s2 = Arc::clone(&self.stop);
        cx.spawn(async move |this, cx| run_station_poll(this, st_rx, s2, cx).await)
            .detach();
        self.after(STARTUP_TRIM_DELAY, cx, |_, cx| {
            trim_heap_bg("post-startup HeapCompact completed", cx);
        });
        self.spawn_loop(
            false,
            |rt, armed, cx| {
                if *armed && rt.w.con.is_none() && rt.w.trans.is_empty() {
                    trim_heap_bg("periodic idle HeapCompact completed", cx);
                }
                *armed = true;
                Some(IDLE_TRIM_INTERVAL)
            },
            cx,
        );
        if self.fixture.is_none()
            && self.shot_dir.is_none()
            && !self.c.read(cx).paths().is_test_mode
        {
            self.upd(cx, |c, cx| c.install_default_menus(cx));
            self.spawn_loop(
                false,
                |rt, armed, cx| {
                    if !*armed {
                        *armed = true;
                        return Some(UPDATE_CHECK_INITIAL_DELAY);
                    }
                    rt.upd(cx, |c, cx| c.check_for_updates(cx));
                    Some(UPDATE_CHECK_INTERVAL)
                },
                cx,
            );
            self.start_organizing_loop(cx);
            self.spawn_loop(
                false,
                |rt, armed, cx| {
                    if !*armed {
                        *armed = true;
                        return Some(Duration::from_secs(45));
                    }
                    rt.upd(cx, |c, cx| c.start_daily_backup(cx));
                    Some(Duration::from_secs(3600))
                },
                cx,
            );
        }
    }
    fn recreate_tray(&mut self, cx: &mut Cx<'_>) {
        self.bg.tray = None;
        let c = self.c.read(cx);
        let mut labels = build_tray_labels(c);
        let res = if c.paths().is_test_mode {
            labels.tooltip.push_str(" · Preview");
            TrayHost::create_with_guid(&labels, None, Uuid::new_v4().as_u128())
        } else {
            TrayHost::create(&labels, None)
        };
        self.bg.tray = wire_svc!(res, "TrayHost", Self::handle_tray, cx);
    }
    fn handle_forwarded(&mut self, fwd: ForwardedLaunch, cx: &mut Cx<'_>) {
        use PrimaryLaunchAction as A;
        let req = fwd.parse_request();
        info!(argc = fwd.args.len(), "received forwarded CLI launch");
        if req.smoke_check {
            return;
        }
        let acts = [
            req.create_organizer_in.map(A::CreateOrganizerIn),
            req.create_note_in.map(A::CreateNoteIn),
            req.create_todo_in.map(A::CreateTodoIn),
            (!req.collect_files.is_empty()).then_some(A::Collect(req.collect_files)),
            (!req.note_files.is_empty()).then_some(A::OpenNoteFiles(req.note_files)),
            req.create_organizer.then_some(A::CreateOrganizer),
            req.create_note.then_some(A::CreateNote),
            req.create_todo.then_some(A::CreateTodo),
            req.organize_desktop.then_some(A::OrganizeDesktop),
            req.search.then_some(A::Search),
            req.peek.then_some(A::Peek),
        ];
        let mut ran = false;
        for a in acts.into_iter().flatten() {
            self.dispatch_launch(a, cx);
            ran = true;
        }
        if !ran && !req.is_startup {
            self.open_console(cx);
        }
    }
    fn handle_shell(&mut self, ev: ShellBroadcastEvent, cx: &mut Cx<'_>) {
        match ev {
            ShellBroadcastEvent::TaskbarCreated => {
                info!("TaskbarCreated; recreating tray and re-attaching organizers");
                if self.shot_dir.is_none() {
                    self.recreate_tray(cx);
                }
                self.bg.dv = None;
                self.apply_org_band();
            }
            ShellBroadcastEvent::DisplayChanged => {
                self.bg.disp_gen = self.bg.disp_gen.wrapping_add(1);
                let dg = self.bg.disp_gen;
                self.after(DISPLAY_DEBOUNCE, cx, move |rt, cx| {
                    if rt.bg.disp_gen != dg {
                        return;
                    }
                    info!(
                        "DisplayChanged; restoring layout, repositioning organizers, reloading wallpapers"
                    );
                    let ds = collect_core_displays();
                    let n = rt.upd(cx, |c, cx| {
                        c.auto_restore_layout_snapshot_for_displays(&ds, cx)
                    });
                    let _ = n.map(|count| {
                        info!(count, "applied topology layout snapshot on DisplayChanged")
                    });
                    rt.bg.topo_save_ep = rt.bg.topo_save_ep.wrapping_add(1).max(1);
                    rt.bg.last_layout_sig = Some(rt.rd(cx, |c| org_layout_sig(c.organizers())));
                    let ids: Vec<_> = rt.w.orgs.keys().copied().collect();
                    for id in ids {
                        let _ = rt.reposition_with_displays(id, &ds, cx);
                    }
                    rt.reload_wallpapers(cx);
                });
            }
            ShellBroadcastEvent::SettingChanged { action, ref area } => {
                let (theme, wall) = (ev.is_theme_or_color_change(), ev.is_wallpaper_change());
                debug!(action, ?area, theme, wall, "SettingChanged");
                let (pref, lang, s) =
                    self.rd(cx, |c| (c.appearance(), c.language(), c.settings().clone()));
                motion::sync_gpui_reduce_motion_for_settings(&s, cx);
                let _ = sync_gpui_theme(pref, lang, None, cx);
                if let Some(con) = &self.w.con {
                    let _ = con.0.update(cx, |_, w, cx| {
                        let _ = sync_gpui_theme(pref, lang, Some(w), cx);
                        w.refresh();
                    });
                }
                self.sync_all_chrome(cx);
                if wall {
                    self.reload_wallpapers(cx);
                } else if theme {
                    self.sync_backdrops(cx);
                    self.after(Duration::from_millis(60), cx, |rt, cx| {
                        rt.sync_all_chrome(cx);
                        rt.sync_backdrops(cx);
                    });
                }
                cx.refresh_windows();
            }
            ShellBroadcastEvent::PowerResume => {
                info!("PowerResume; re-attaching desktop layer and refreshing wallpapers");
                self.apply_org_band();
                self.reload_wallpapers(cx);
                cx.refresh_windows();
            }
        }
    }
    fn dispatch_launch(&mut self, action: PrimaryLaunchAction, cx: &mut Cx<'_>) {
        use PrimaryLaunchAction as A;
        let todo = matches!(action, A::CreateTodoIn(_));
        match action {
            A::SmokeCheck => {}
            A::StartupSilent => info!("startup silent mode; desktop ready"),
            A::OpenConsole => self.open_console(cx),
            A::OrganizeDesktop => self.open_console_at(Some(ConsoleTab::Auto), cx),
            A::Collect(paths) => {
                if self.upd(cx, |c, cx| c.queue_collection(paths, cx)) {
                    self.open_console_at(Some(ConsoleTab::System), cx);
                }
            }
            A::CreateNote => self.create_from_tray(TrayCommand::NewNote, cx),
            A::CreateTodo => self.create_from_tray(TrayCommand::NewTodo, cx),
            A::Search | A::Peek => self.open_console(cx),
            A::CreateOrganizer => {
                self.create_from_tray(TrayCommand::NewDrawer, cx);
            }
            A::CreateOrganizerIn(dir) => {
                if !self.c.read(cx).accepts_shell_path(&dir) {
                    return;
                }
                let f = dir.file_name().map(|n| n.to_string_lossy().into_owned());
                let name = f
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Folder".into());
                let mut spec = CreateOrganizerSpec::default();
                (spec.name, spec.custom_directory) = (name, Some(dir));
                if let Err(e) = self.upd(cx, |c, cx| c.create_organizer(spec, cx)) {
                    self.open_console(cx);
                    self.upd(cx, |c, cx| c.set_toast(e, cx));
                }
            }
            A::CreateNoteIn(dir) | A::CreateTodoIn(dir) => {
                let res = self.upd(cx, |c, cx| {
                    if !c.accepts_shell_path(&dir) || !dir.is_dir() {
                        return Err(c.i18n().get("MissingStorageMessage").to_owned());
                    }
                    let key = if todo {
                        "ContextNewTodo"
                    } else {
                        "ContextNewNote"
                    };
                    let name = c.i18n().get(key).to_owned();
                    if todo {
                        c.create_todo_in_dir(&dir, &name, cx)
                    } else {
                        c.create_note_in_dir(&dir, &name, cx)
                    }
                });
                if let Err(error) = res {
                    self.open_console(cx);
                    self.upd(cx, |c, cx| c.set_toast(error, cx));
                }
            }
            A::OpenNoteFiles(files) => {
                for p in files {
                    let ext = p.extension().and_then(|e| e.to_str());
                    if ext.is_some_and(|e| e.eq_ignore_ascii_case("tucktodo")) {
                        self.open_doc(1, p, cx);
                    } else {
                        self.open_doc(0, p, cx);
                    }
                }
            }
        }
    }
    fn on_ctrl_event(&mut self, ev: &AppEvent, cx: &mut Cx<'_>) {
        match ev {
            AppEvent::DrawerAppearanceChanged(_) => self.sync_backdrops(cx),
            AppEvent::RemindersChanged => self.arm_reminders(cx),
            AppEvent::OrganizersCreated(ids) => {
                self.sync_picker(cx);
                let ds = collect_core_displays();
                for &id in ids {
                    self.ensure_drawer_open(id, &ds, cx);
                }
                self.sync_backdrops(cx);
                self.track_layout(cx);
            }
            AppEvent::StateChanged
            | AppEvent::LanguageChanged(_)
            | AppEvent::AppearanceChanged(_) => {
                self.upd(cx, |c, cx| c.flush_evicted_backdrops(None, cx));
                let st = self.c.read(cx).is_startup_enabled();
                let s = self.c.read(cx).settings().clone();
                if matches!(ev, AppEvent::AppearanceChanged(_)) {
                    self.save_console_aux(cx);
                } else {
                    let lang_changed = matches!(ev, AppEvent::LanguageChanged(_))
                        || self.bg.last_lang != Some(s.language);
                    if lang_changed {
                        self.bg.last_lang = Some(s.language);
                        if self.shot_dir.is_none() {
                            self.recreate_tray(cx);
                        }
                    } else if let Some(t) = &self.bg.tray {
                        t.menu_handles().set_startup_checked(st);
                    }
                    // Editors observe the global pin preference themselves. Reapplying
                    // it for unrelated settings here would undo individual pins.
                    motion::sync_gpui_reduce_motion_for_settings(&s, cx);

                    if self.bg.last_auto_sync_desktop != Some(s.auto_sync_desktop_updates_enabled) {
                        self.sync_desktop_reconciler(cx);
                    }
                    if matches!(ev, AppEvent::StateChanged) {
                        self.sync_picker(cx);
                        let move_on_drop = self.c.read(cx).state().extensions.move_on_drop;
                        for target in self.w.orgs.values().filter_map(|w| w.drop_target.as_ref()) {
                            target.set_move_on_drop(move_on_drop);
                        }
                        if !self.c.read(cx).is_interaction_busy() {
                            let ids: Vec<Uuid> = self
                                .w
                                .orgs
                                .keys()
                                .copied()
                                .filter(|id| !self.w.trans.contains_key(id))
                                .collect();
                            if !ids.is_empty() {
                                let ds = collect_core_displays();
                                for id in ids {
                                    let _ = self.reposition_with_displays(id, &ds, cx);
                                }
                            }
                        }
                        self.track_layout(cx);
                    }
                }
                self.sync_all_chrome(cx);
                self.sync_backdrops(cx);
            }
            _ => {}
        }
    }
    fn handle_route(&mut self, req: WindowRouteRequest, cx: &mut Cx<'_>) {
        use WindowRouteRequest as R;
        match req {
            R::OpenConsole | R::FocusConsole => self.open_console(cx),

            R::OpenDrawerAppearance(id) => self.open_editor(id, cx),
            R::CloseDrawerAppearance(generation) => self.close_editor(generation, cx),
            R::BeginRename(id) => {
                self.w.pending_rename.insert(id);
                self.start_rename(id, cx);
            }
            R::OpenNote(p) => self.open_doc(0, p, cx),
            R::OpenTodo(p) => self.open_doc(1, p, cx),
            R::SyncOrganizerWindows => self.sync_org_windows(cx),
            R::BeginFileDrag { id, paths } => self.begin_file_drag(id, paths, cx),
            R::SwitchDrawerTab { from, to } => self.switch_drawer_tab(from, to, cx),
            R::FocusAndExpandOrganizer(id) => self.focus_org(id, cx),
            R::RepositionOrganizer { id, rect } => {
                if let Some(e) = self.w.orgs.get(&id)
                    && let Some(h) = e.win.2
                {
                    let _ = set_window_bounds(h, rect);
                    self.upd(cx, |c, _| c.set_organizer_window_rect(id, rect));
                    e.win.1.update(cx, |_, cx| cx.notify());
                }
            }
            R::SetOrganizerExpanded {
                id,
                expanded,
                epoch,
            } => {
                let _ = self.set_org_expanded(id, expanded, epoch, cx);
            }
            R::SetOrganizerTransitionBounds { id, rect, .. } => {
                if let Some(h) = self.w.orgs.get(&id).and_then(OrgWin::hwnd) {
                    let dark = self.is_dark(cx);
                    let _ = self.apply_org_mat(id, dark, cx);
                    if get_window_bounds(h).ok() != Some(rect) {
                        let _ = set_window_bounds(h, rect);
                    }
                    self.upd(cx, |c, _| c.set_organizer_window_rect(id, rect));
                }
            }
            R::CommitOrganizerRestingBounds {
                id,
                epoch,
                expanded,
            } => self.commit_org(id, epoch, expanded, cx),
            R::ApplyQuickHide(h) => self.apply_quick_hide(h, cx),

            R::RefreshTray => self.recreate_tray(cx),
            R::SyncWatchers => self.sync_watchers(cx),
            R::QuitApp => self.quit(cx),
        }
    }
    fn handle_tray(&mut self, ev: TrayEvent, cx: &mut Cx<'_>) {
        use TrayCommand as C;
        match ev {
            TrayEvent::LeftClick | TrayEvent::DoubleClick | TrayEvent::Command(C::OpenConsole) => {
                self.open_console(cx)
            }
            TrayEvent::Command(cmd @ (C::NewDrawer | C::NewNote | C::NewTodo)) => {
                self.create_from_tray(cmd, cx)
            }
            TrayEvent::Command(C::OrganizeDesktop) => {
                self.open_console_at(Some(ConsoleTab::Auto), cx)
            }
            TrayEvent::Command(C::UndoOrganize) => {
                self.upd(cx, |c, cx| {
                    let _ = c.undo_auto_organize_detailed(cx);
                });
                self.recreate_tray(cx);
            }
            TrayEvent::Command(C::ShowAll) => self.upd(cx, |c, cx| c.set_quick_hide(false, cx)),
            TrayEvent::Command(C::HideAll) => self.upd(cx, |c, cx| c.set_quick_hide(true, cx)),

            TrayEvent::Command(C::ToggleStartup) => {
                let next = !self.c.read(cx).is_startup_enabled();
                let res = self.upd(cx, |c, cx| c.sync_startup_registry(next, cx));
                let _ = res.inspect_err(|e| warn!(error = %e, "tray ToggleStartup failed"));
            }
            TrayEvent::Command(C::CancelTransfer) => self.upd(cx, |c, _| c.cancel_transfer(false)),
            TrayEvent::Command(C::Exit) => self.quit(cx),
        }
    }
    fn visible_app_window_rects(&self) -> Vec<Phys> {
        let mut rects = Vec::with_capacity(self.w.orgs.len() + 4);
        let mut push = |h: Option<Hwnd>| {
            if let Some(h) = h
                && is_window_visible(h)
                && let Ok(r) = get_window_bounds(h)
                && !r.is_empty()
            {
                rects.push(r);
            }
        };
        for e in self.w.orgs.values() {
            push(e.hwnd());
        }
        if let Some(view) = &self.w.editor {
            push(view.2);
        }
        if let Some(c) = &self.w.con {
            push(c.2);
        }

        for map in &self.w.docs {
            for &(_, h) in map.values() {
                push(h);
            }
        }
        rects
    }
    fn collapse_if_outside_app(&mut self, point: Pt, cx: &mut Cx<'_>) {
        let (col, busy) = self.rd(cx, |c| {
            (
                c.settings().collapse_on_outside_click,
                c.is_interaction_busy(),
            )
        });
        if !col {
            return;
        }
        let rects = self.visible_app_window_rects();
        if should_collapse_on_outside_click(point, &rects, busy) {
            self.upd(cx, |c, cx| c.collapse_all_collapsible_organizers(cx));
        }
    }
    fn handle_mouse(&mut self, ev: MouseHookEvent, cx: &mut Cx<'_>) {
        match ev {
            MouseHookEvent::OutsideMouseDown { point } => {
                self.collapse_if_outside_app(point, cx);
            }
            MouseHookEvent::DesktopEmptyClick { point } => {
                self.upd(cx, |c, cx| {
                    c.set_marquee_selected_organizers(HashSet::new(), cx)
                });
                self.collapse_if_outside_app(point, cx);
            }
            MouseHookEvent::MarqueeUpdated { rect } | MouseHookEvent::MarqueeCompleted { rect } => {
                if !self.c.read(cx).settings().desktop_marquee_selection_enabled {
                    return;
                }
                let mut hit = HashSet::new();
                for (&id, e) in &self.w.orgs {
                    if e.mode == PlaceMode::Floating
                        && let Some(Ok(b)) = e.win.2.map(get_window_bounds)
                        && rect.left < b.right
                        && rect.right > b.left
                        && rect.top < b.bottom
                        && rect.bottom > b.top
                    {
                        hit.insert(id);
                    }
                }
                self.upd(cx, |c, cx| c.set_marquee_selected_organizers(hit, cx));
            }
        }
    }
    fn open_console(&mut self, cx: &mut Cx<'_>) {
        self.open_console_at(None, cx);
    }
    fn open_console_at(&mut self, tab: Option<ConsoleTab>, cx: &mut Cx<'_>) {
        if let Some(e) = &self.w.con {
            if focus_window(e.2, e.0, cx) {
                if let Some(tab) = tab {
                    select_tab(e, tab, cx);
                }
                return;
            }
            self.w.con = None;
        }
        let (title, saved) = self.rd(cx, |c| {
            (
                c.i18n().get("AppTitle").to_string(),
                c.state().console_placement.clone(),
            )
        });
        let (w, h) = saved.as_ref().map_or((960.0, 680.0), |p| {
            (
                p.width_dip.clamp(820.0, 1600.0),
                p.height_dip.clamp(560.0, 1100.0),
            )
        });
        let bd_ok = supports_system_backdrop();
        let ds = enumerate_displays().unwrap_or_default();
        let restore = self
            .shot_dir
            .is_none()
            .then(|| saved.map(|cp| resolve_console_placement(&cp, self.w.con_max, &ds)))
            .flatten();
        let bg = pick(bd_ok, WinBg::MicaBackdrop, WinBg::Opaque);
        let mut opts = win_opts(
            centered_dip(w, h, 0.0, 0.0),
            WindowKind::Normal,
            bg,
            true,
            true,
        );
        if let Some(placement) = restore
            && let Some(display) = best_display_for_rect(placement.normal_rect, &ds)
        {
            select_display(&mut opts, display);
            opts.window_bounds = Some(WindowBounds::Windowed(dip_bounds(
                placement.normal_rect,
                display.scale_factor(),
                820.,
                560.,
            )));
        }
        opts.titlebar = Some(TitlebarOptions {
            title: Some(title.into()),
            appears_transparent: true,
            traffic_light_position: None,
        });
        opts.is_minimizable = true;
        opts.window_min_size = Some(size(px(820.0), px(560.0)));
        let build = move |win: &mut Window, wc: WinCtx, cx: &mut App| {
            if let Some(h) = wc.hwnd {
                let (bd, cr) = pick(
                    bd_ok,
                    (Backdrop::Mica, Corner::Round),
                    (Backdrop::None, Corner::Default),
                );
                apply_material(h, bd, cr, wc.dark);
                let _ = restore.map(|s| {
                    set_window_placement(h, s)
                        .inspect_err(|e| debug!(error = %e, "restore Console failed"))
                });
            }
            on_close(win, wc.weak, cx, |rt, w, cx| {
                let h = hwnd_from_window_handle(w)
                    .ok()
                    .or_else(|| rt.w.con.as_ref().and_then(|c| c.2));
                let _ = h.map(|h| rt.save_console_pos(h, cx));
                rt.upd(cx, |c, cx| c.cancel_collection(cx));
                rt.w.con = None;
                if rt.shot_dir.is_none() {
                    rt.w.trim_ep = rt.w.trim_ep.wrapping_add(1);
                    let ep = rt.w.trim_ep;
                    rt.after(CONSOLE_TRIM_DELAY, cx, move |rt, cx| {
                        if rt.w.trim_ep == ep && rt.w.con.is_none() {
                            trim_heap_bg("post-Console-close HeapCompact completed", cx);
                        }
                    });
                }
                true
            });
            cx.new(|cx| ConsoleWindowView::new(wc.ctrl, win, cx))
        };
        self.open_win(false, opts, cx, build, move |rt, vw, _, cx| {
            if let Some(tab) = tab {
                select_tab(&vw, tab, cx);
            }
            rt.w.con = Some(vw);
        });
    }

    fn wake_poller_for(&self, mode: PlaceMode) {
        let tx = match mode {
            PlaceMode::Station => self.bg.station_wake_tx.as_ref(),

            _ => None,
        };
        let _ = tx.map(|tx| tx.try_send(()));
    }
    /// Keep the HWND, compositor surface and OLE registration on tab switches.
    fn switch_drawer_tab(&mut self, from: Uuid, to: Uuid, cx: &mut Cx<'_>) {
        let ctrl = self.c.read(cx);
        if ctrl.active_tab_for(to) != Some(to) || self.w.orgs.contains_key(&to) {
            return;
        }
        // Several wheel events can get queued before the runtime receives the latest route.
        let previous = std::iter::once(from)
            .chain(self.w.orgs.keys().copied())
            .find(|id| self.w.orgs.contains_key(id) && ctrl.active_tab_for(*id) == Some(to));
        let Some((old, mut slot)) =
            previous.and_then(|id| self.w.orgs.remove(&id).map(|slot| (id, slot)))
        else {
            self.sync_org_windows(cx);
            return;
        };
        if let Some(target) = ctrl.organizer(to) {
            slot.mode = target.placement_mode;
        }
        // The STA and the GPUI receiver run on the same thread. Flush events that
        // were posted on the outgoing tab before changing the window's identity.
        if let Some(registration) = slot.drop_target.as_ref() {
            let pending = registration.events();
            while let Ok(event) = pending.try_recv() {
                self.handle_ole_drop(old, event, cx);
            }
        }
        self.dismiss_editor_for(old, cx);
        self.w.trans.remove(&old);
        self.upd(cx, |c, cx| c.release_tab_window(old, cx));
        slot.owner.set(to);
        let ready = slot
            .win
            .0
            .update(cx, |_, w, cx| {
                slot.win
                    .1
                    .update(cx, |view, cx| view.activate_tab_in_place(to, w, cx));
            })
            .is_ok();
        if !ready {
            self.sync_org_windows(cx);
            return;
        }
        let cloaked = slot.cloaked;
        self.w.orgs.insert(to, slot);
        let _ = self.reposition(to, cx);
        if cloaked {
            let _ = self.schedule_reveal(to, cx);
        }
        self.start_rename(to, cx);
    }

    fn track_layout(&mut self, cx: &mut Cx<'_>) {
        if self.bg.saving_auto_topology {
            return;
        }
        let ctrl = self.c.read(cx);
        if !ctrl.settings().auto_apply_topology_snapshots {
            self.bg.last_layout_sig = None;
            return;
        }
        let sig = org_layout_sig(ctrl.organizers());
        if self.bg.last_layout_sig != Some(sig) {
            self.bg.last_layout_sig = Some(sig);
            self.schedule_auto_topology_save(TOPOLOGY_SAVE_DEBOUNCE, cx);
        }
    }

    fn ensure_drawer_open(&mut self, id: Uuid, ds: &[CDisp], cx: &mut Cx<'_>) {
        if self.w.orgs.contains_key(&id) || self.w.opening_orgs.contains(&id) {
            return;
        }
        let Some((index, org)) = self.rd(cx, |c| {
            c.root_organizers()
                .into_iter()
                .enumerate()
                .find(|(_, o)| o.id == id)
                .map(|(idx, o)| (idx, o.clone()))
        }) else {
            return;
        };
        self.w.opening_orgs.insert(id);
        self.open_org_window(&org, index, ds, cx);
    }
    fn sync_org_windows(&mut self, cx: &mut Cx<'_>) {
        self.sync_picker(cx);
        let roots: Vec<_> = self.rd(cx, |c| c.root_organizers().into_iter().cloned().collect());
        let want: HashSet<_> = roots.iter().map(|o| o.id).collect();
        let stale: Vec<_> = self
            .w
            .orgs
            .keys()
            .copied()
            .filter(|id| !want.contains(id))
            .collect();
        for id in stale {
            self.dismiss_editor_for(id, cx);
            if let Some(e) = self.w.orgs.remove(&id) {
                self.upd(cx, |c, _| c.remove_organizer_window_rect(id));
                let _ = e.win.0.update(cx, |_, w, _| w.remove_window());
            }
        }
        let ds = collect_core_displays();
        for (idx, org) in roots.iter().enumerate() {
            if let Some(e) = self.w.orgs.get_mut(&org.id) {
                e.mode = org.placement_mode;
                let _ = self.reposition_with_displays(org.id, &ds, cx);
            } else if self.w.opening_orgs.contains(&org.id) {
                self.w.resync_orgs = true;
            } else {
                self.w.opening_orgs.insert(org.id);
                self.open_org_window(org, idx, &ds, cx);
            }
            self.wake_poller_for(org.placement_mode);
        }
    }
    fn open_org_window(&mut self, org: &Org, idx: usize, ds: &[CDisp], cx: &mut Cx<'_>) {
        let Some((projected, exp, s)) = self.org_snap(org.id, cx) else {
            self.w.opening_orgs.remove(&org.id);
            return;
        };
        let qhide = self.c.read(cx).is_quick_hide_active();
        let (rect, sc) = org_phys_rect(&projected, exp, &s, idx, ds);
        let b = dip_bounds(rect, sc, 24.0, 24.0);
        let mut opts = win_opts(b, WindowKind::PopUp, ORG_MAT.0, false, false);
        if let Ok(display) = display_from_point(Pt::new(
            rect.left + rect.width() / 2,
            rect.top + rect.height() / 2,
        )) {
            select_display(&mut opts, &display);
        }
        let (id, mode) = (org.id, org.placement_mode);
        if !self.bg.wall_loaded && self.wants_backdrop(cx) {
            self.reload_wallpapers(cx);
        }
        self.upd(cx, |c, _| c.set_organizer_window_rect(id, rect));
        let dv = self.ensure_dv().map(|v| v.def_view);
        let owner = Rc::new(Cell::new(id));
        let close_owner = owner.clone();
        let drop_slot = Rc::new(RefCell::new((None, None)));
        let drop_in = Rc::clone(&drop_slot);
        let move_on_drop = self.c.read(cx).state().extensions.move_on_drop;
        let build = move |win: &mut Window, wc: WinCtx, cx: &mut App| {
            if let Some(h) = wc.hwnd {
                init_cloaked_popup(h, rect, wc.dark, !qhide, |h| {
                    attach_band(h, dv);
                    win.set_background_appearance(ORG_MAT.0);
                    let effect = if mode == PlaceMode::Station {
                        DropEffect::Link
                    } else {
                        DropEffect::Move
                    };
                    match DropTargetRegistration::register_gpui_drawer(
                        h,
                        effect,
                        tuckpane_core::engine::DropValidator::is_executable_extension,
                    ) {
                        Ok(reg) => {
                            reg.set_move_on_drop(move_on_drop);
                            let rx = reg.events();
                            *drop_in.borrow_mut() = (Some(reg), Some(rx));
                        }
                        Err(e) => {
                            warn!(organizer_id = %id, error = %e, "cannot accept Windows file drops")
                        }
                    }
                });
            }
            on_close(win, wc.weak, cx, move |rt, _, cx| {
                let id = close_owner.get();
                // The same drawer can already have been opened in a newer slot.
                if rt
                    .w
                    .orgs
                    .get(&id)
                    .is_none_or(|slot| !Rc::ptr_eq(&slot.owner, &close_owner))
                {
                    return true;
                }
                rt.dismiss_editor_for(id, cx);
                rt.w.trans.remove(&id);
                rt.w.opening_orgs.remove(&id);
                rt.w.orgs.remove(&id);
                rt.upd(cx, |c, cx| {
                    c.remove_organizer_window_rect(id);
                    c.set_organizer_drop_hovered(id, false, cx);
                });
                true
            });
            cx.new(|cx| OrganizerWindowView::new(wc.ctrl, id, win, cx))
        };
        self.open_win_opt(true, opts, cx, build, move |rt, outcome, cx| {
            rt.w.opening_orgs.remove(&id);
            if let Some((vw, dark)) = outcome {
                let still_root = rt.rd(cx, |c| c.root_organizers().iter().any(|o| o.id == id));
                if !still_root || rt.w.orgs.contains_key(&id) {
                    let _ = vw.0.update(cx, |_, w, _| w.remove_window());
                } else {
                    let (reg, rx) = {
                        let mut s = drop_slot.borrow_mut();
                        (s.0.take(), s.1.take())
                    };
                    if let Some(rx) = rx {
                        let active = owner.clone();
                        Self::spawn_rx(
                            rx,
                            move |rt, ev, cx| rt.handle_ole_drop(active.get(), ev, cx),
                            cx,
                        );
                    }
                    rt.w.orgs
                        .insert(id, OrgWin::new(owner, vw, reg, mode, dark));
                    rt.upd(cx, |c, cx| c.report_window_availability(id, true, cx));
                    rt.start_rename(id, cx);
                    rt.wake_poller_for(mode);
                }
            } else if rt.c.read(cx).organizer(id).is_some() {
                rt.upd(cx, |c, cx| {
                    c.remove_organizer_window_rect(id);
                    c.report_window_availability(id, false, cx);
                });
                rt.open_console(cx);
            }
            if std::mem::take(&mut rt.w.resync_orgs) {
                rt.sync_org_windows(cx);
            }
        });
    }
    fn handle_ole_drop(&mut self, id: Uuid, ev: OleDropEvent, cx: &mut Cx<'_>) {
        self.upd(cx, |c, cx| match ev {
            OleDropEvent::DragEnter { .. } | OleDropEvent::DragOver { .. } => {
                c.set_organizer_drop_hovered(id, true, cx)
            }
            OleDropEvent::DragLeave { .. } => c.set_organizer_drop_hovered(id, false, cx),
            OleDropEvent::Drop {
                paths,
                from_drawer,
                effect,
                ..
            } => {
                c.set_organizer_drop_hovered(id, false, cx);
                let _ = c
                    .receive_file_drop(id, from_drawer.map(Uuid::from_u128), paths, effect, cx)
                    .map_err(|e| c.set_toast(e, cx));
            }
        });
    }
    fn wants_backdrop(&self, cx: &Cx<'_>) -> bool {
        self.rd(cx, |c| backdrop_sig(false, c.state()).1 != [0, 0])
    }
    fn clear_wallpapers(&mut self, cx: &mut Cx<'_>) {
        let had = !self.bg.walls.is_empty() || self.bg.bd_sig.is_some();
        self.bg.walls = Arc::default();
        (self.bg.bd_sig, self.bg.wall_loaded, self.bg.wall_dirty) = (None, false, false);
        if had {
            self.upd(cx, |c, cx| {
                c.set_all_monitor_backdrops(HashMap::new());
                c.notify_monitor_backdrops_updated(cx);
            });
            trim_heap_bg("wallpaper buffers released; HeapCompact completed", cx);
        }
    }
    fn reload_wallpapers(&mut self, cx: &mut Cx<'_>) {
        if !self.wants_backdrop(cx) {
            self.bg.wall_ep = self.bg.wall_ep.wrapping_add(1).max(1);
            self.clear_wallpapers(cx);
            return;
        }
        if self.bg.wall_busy {
            self.bg.wall_dirty = true;
            return;
        }
        (self.bg.wall_busy, self.bg.wall_dirty) = (true, false);
        self.bg.wall_ep = self.bg.wall_ep.wrapping_add(1).max(1);
        let ep = self.bg.wall_ep;
        let init = backdrop_sig(self.is_dark(cx), self.c.read(cx).state());
        let stop = Arc::clone(&self.stop);
        cx.spawn(async move |this, cx| {
            let (raw, map) = cx
                .background_executor()
                .spawn(async move {
                    let raw = capture_monitor_wallpapers();
                    let map = build_backdrops(&raw, init, BlurCache::new());
                    (raw, map)
                })
                .await;
            if stop.load(Ordering::Acquire) {
                return;
            }
            let _ = this.update(cx, |rt, cx| {
                rt.bg.wall_busy = false;
                let dirty = std::mem::take(&mut rt.bg.wall_dirty);
                if !rt.wants_backdrop(cx) {
                    drop((raw, map));
                    rt.clear_wallpapers(cx);
                    return;
                }
                if rt.bg.wall_ep == ep {
                    (rt.bg.walls, rt.bg.wall_loaded) = (Arc::new(raw), true);
                    rt.bg.bd_sig = Some(init);
                    rt.upd(cx, |c, cx| {
                        c.set_all_monitor_backdrops(map);
                        c.notify_monitor_backdrops_updated(cx);
                    });
                    rt.refresh_blur(cx);
                }
                if dirty {
                    rt.reload_wallpapers(cx);
                }
            });
        })
        .detach();
    }
    fn sync_backdrops(&mut self, cx: &mut Cx<'_>) {
        if !self.wants_backdrop(cx) {
            self.bg.wall_ep = self.bg.wall_ep.wrapping_add(1).max(1);
            self.clear_wallpapers(cx);
            return;
        }
        if self.bg.walls.is_empty() {
            if !self.bg.wall_loaded {
                self.reload_wallpapers(cx);
            }
        } else {
            self.refresh_blur(cx);
        }
    }
    // Keep at most one blur job in flight. A slider drag may replace the
    // desired radii repeatedly, so only publish a result that is still live.
    fn refresh_blur(&mut self, cx: &mut Cx<'_>) {
        if self.bg.blur_running || self.bg.wall_busy || self.bg.walls.is_empty() {
            return;
        }
        let sig = backdrop_sig(self.is_dark(cx), self.c.read(cx).state());
        if self.bg.bd_sig == Some(sig) {
            return;
        }
        let mut cache = BlurCache::new();
        if self.bg.bd_sig.is_some_and(|s| s.0 == sig.0) {
            let c = self.c.read(cx);
            for target in TARGETS {
                for b in c.monitor_backdrops(target) {
                    let images = cache.entry(b.blur_px).or_default();
                    if !images
                        .iter()
                        .any(|i| i.monitor_rect_phys == b.monitor_rect_phys)
                    {
                        images.push(b.clone());
                    }
                }
            }
        }
        self.bg.blur_running = true;
        let walls = self.bg.walls.clone();
        let ep = self.bg.wall_ep;
        cx.spawn(async move |this, cx| {
            let map = cx
                .background_executor()
                .spawn(async move { build_backdrops(&walls, sig, cache) })
                .await;
            let _ = this.update(cx, |rt, cx| {
                rt.bg.blur_running = false;
                if ep == rt.bg.wall_ep && sig == backdrop_sig(rt.is_dark(cx), rt.c.read(cx).state())
                {
                    rt.bg.bd_sig = Some(sig);
                    rt.upd(cx, |c, cx| {
                        c.set_all_monitor_backdrops(map);
                        c.notify_monitor_backdrops_updated(cx);
                    });
                }
                rt.refresh_blur(cx);
            });
        })
        .detach();
    }
    fn schedule_reveal(&mut self, id: Uuid, cx: &mut Cx<'_>) -> Option<()> {
        let e = self.w.orgs.get_mut(&id)?;
        e.seq = e.seq.wrapping_add(1).max(1);
        let (seq, handle, weak) = (e.seq, e.win.0, cx.entity().downgrade());
        let ok = handle
            .update(cx, |_, win, _| {
                win.on_next_frame(move |_, cx| {
                    cx.spawn(async move |cx| {
                        let _ = weak.update(cx, |rt, _| {
                            let _ = rt.w.orgs.get_mut(&id).map(|e| e.finish_reveal(seq));
                        });
                    })
                    .detach();
                });
                win.refresh();
            })
            .is_ok();
        if !ok {
            let _ = self.w.orgs.get_mut(&id).map(|e| e.finish_reveal(seq));
        } else {
            self.after(Duration::from_millis(50), cx, move |rt, _| {
                let _ = rt.w.orgs.get_mut(&id).map(|e| e.finish_reveal(seq));
            });
        }
        Some(())
    }
    fn apply_org_mat(&mut self, id: Uuid, dark: bool, cx: &mut Cx<'_>) -> Option<()> {
        let e = self.w.orgs.get_mut(&id)?;
        let h = e.hwnd()?;
        if e.dark == Some(dark) {
            return None;
        }
        e.dark = Some(dark);
        let handle = e.win.0;
        let (bg, bd, cr) = ORG_MAT;
        let ok = handle
            .update(cx, |_, w, _| w.set_background_appearance(bg))
            .is_ok();
        apply_material(h, bd, cr, dark);
        if !ok {
            cx.spawn(async move |this, cx| {
                let same = this.update(cx, |rt, _| {
                    rt.w.orgs.get(&id).is_some_and(|e| e.dark == Some(dark))
                });
                if same.unwrap_or(false) {
                    let _ = handle.update(cx, |_, w, _| w.set_background_appearance(bg));
                    if h.is_valid() {
                        apply_material(h, bd, cr, dark);
                    }
                }
            })
            .detach();
        }
        Some(())
    }
    fn apply_org_rect(
        &mut self,
        id: Uuid,
        rect: Phys,
        cx: &mut Cx<'_>,
        f: impl FnOnce(&mut Ctrl, &mut Context<Ctrl>),
    ) {
        let Some(h) = self.w.orgs.get(&id).and_then(OrgWin::hwnd) else {
            return;
        };
        let dark = self.is_dark(cx);
        let rchg = get_window_bounds(h).ok() != Some(rect);
        let (mchg, cloaked) = self
            .w
            .orgs
            .get(&id)
            .map_or((true, false), |e| (e.dark != Some(dark), e.cloaked));
        let need = rchg || mchg || cloaked;
        if need {
            let qhide = self.c.read(cx).is_quick_hide_active();
            if rchg || mchg {
                let _ = self.w.orgs.get_mut(&id).map(|e| e.begin_cloak(id, qhide));
            }
            if mchg {
                let _ = self.apply_org_mat(id, dark, cx);
            }
            if rchg {
                let _ = set_window_bounds(h, rect);
                // Lay out against the new swap chain size before the reveal. A synchronous
                // DwmFlush here would block every other window on the same UI thread.
                if let Some(slot) = self.w.orgs.get(&id) {
                    let _ = slot.win.0.update(cx, |_, w, cx| w.bounds_changed(cx));
                }
            }
        }
        self.upd(cx, |c, cx| {
            c.set_organizer_window_rect(id, rect);
            f(c, cx);
        });
        let _ = self
            .w
            .orgs
            .get(&id)
            .map(|e| e.win.1.update(cx, |_, cx| cx.notify()));
        if need {
            let _ = self.schedule_reveal(id, cx);
        }
    }
    fn set_org_expanded(&mut self, id: Uuid, exp: bool, ep: u64, cx: &mut Cx<'_>) -> Option<()> {
        let ep = if ep == 0 {
            self.upd(cx, |c, _| c.next_transition_epoch())
        } else {
            ep
        };
        if self.c.read(cx).is_stale_transition_epoch(id, ep) {
            return None;
        }
        if !exp {
            self.dismiss_editor_for(id, cx);
        }
        let e = self.w.orgs.get(&id)?;
        e.hwnd()?;
        let mode = e.mode;
        let (org, _, s) = self.org_snap(id, cx)?;
        self.w.trans.insert(id, ep);
        let plan = motion::should_animate_for_settings(&s)
            .then(|| transition_plan(&org, &s, mode, ep, exp))
            .flatten();
        let Some((canvas, state)) = plan else {
            self.commit_org(id, ep, exp, cx);
            return Some(());
        };
        self.apply_org_rect(id, canvas, cx, move |c, cx| {
            c.set_transition_plan_state(id, Some(state));
            c.emit_organizer_transition_prepared(id, ep, exp, cx);
        });
        self.after(Duration::from_millis(750), cx, move |rt, cx| {
            let live = !rt.c.read(cx).is_stale_transition_epoch(id, ep)
                && rt.w.trans.get(&id).copied() == Some(ep);
            if live {
                debug!(organizer_id = %id, ep, exp, "watchdog committing resting bounds");
                rt.commit_org(id, ep, exp, cx);
            }
        });
        Some(())
    }
    fn commit_org(&mut self, id: Uuid, ep: u64, exp: bool, cx: &mut Cx<'_>) {
        let stale = ep != 0
            && (self.c.read(cx).is_stale_transition_epoch(id, ep)
                || self.w.trans.get(&id).is_some_and(|&a| a != ep));
        if stale {
            return;
        }
        self.w.trans.remove(&id);
        if self.w.orgs.get(&id).and_then(OrgWin::hwnd).is_none() {
            self.upd(cx, |c, cx| {
                c.emit_organizer_transition_committed(id, ep, exp, cx)
            });
            return;
        }
        let Some((org, _, s)) = self.org_snap(id, cx) else {
            return;
        };
        let rest = org_phys_rect(&org, exp, &s, 0, &collect_core_displays()).0;
        self.apply_org_rect(id, rest, cx, move |c, cx| {
            c.emit_organizer_transition_committed(id, ep, exp, cx);
        });
    }
    fn poll_station(
        &mut self,
        enter: &mut HashMap<Uuid, Instant>,
        leave: &mut HashMap<Uuid, Instant>,
        cx: &mut Cx<'_>,
    ) -> Option<u64> {
        let ids: Vec<_> = self
            .w
            .orgs
            .iter()
            .filter(|(_, e)| e.mode == PlaceMode::Station)
            .map(|(&id, _)| id)
            .collect();
        if ids.is_empty() {
            enter.clear();
            leave.clear();
            return None;
        }
        let s = self.c.read(cx).settings().clone();
        let poll = if enter.is_empty() && leave.is_empty() {
            48u64
        } else {
            24u64
        };
        let blocked = self.rd(cx, |c| c.is_quick_hide_active() || c.is_interaction_busy());
        let Some(cur) = (!blocked).then(cursor_position).and_then(Result::ok) else {
            enter.clear();
            leave.clear();
            return Some(poll);
        };
        let act =
            Glob::normalize_station_activation_distance_dip(s.station_activation_distance_dip);
        let exp_ms = Glob::normalize_station_hover_expand_delay_ms(s.station_hover_expand_delay_ms)
            .max(0) as u64;
        let col_ms = s.station_pointer_leave_collapse_delay_ms.clamp(100, 3000) as u64;
        let (ptr, ds, now, mut ops) = (
            PointPx::new(cur.x, cur.y),
            collect_core_displays(),
            Instant::now(),
            Vec::new(),
        );
        for id in ids {
            let (Some(e), Some((org, exp, _))) = (self.w.orgs.get(&id), self.org_snap(id, cx))
            else {
                continue;
            };
            let (wk, sc) = resolve_org_display(&org, &ds)
                .map_or((RectPx::new(0, 0, 1920, 1040), 1.0), |d| {
                    (d.work, d.scale.max(1.0))
                });
            let tab = to_rect_px(org_phys_rect(&org, false, &s, 0, &ds).0);
            let in_band = StationTransitionMath::is_pointer_in_activation_band(
                org.dock_edge,
                wk,
                tab,
                ptr,
                act,
                sc,
            );
            if !exp {
                leave.remove(&id);
                if dwell(enter, id, in_band, exp_ms, now) {
                    ops.push((id, true));
                }
            } else {
                enter.remove(&id);
                if org.expansion_mode == ExpMode::AlwaysExpanded {
                    leave.remove(&id);
                    continue;
                }
                let r = e
                    .win
                    .2
                    .and_then(|h| get_window_bounds(h).ok())
                    .unwrap_or_else(|| org_phys_rect(&org, true, &s, 0, &ds).0);
                let pad = (12.0 * sc).round() as i32;
                let near = cur.x >= r.left - pad
                    && cur.x <= r.right + pad
                    && cur.y >= r.top - pad
                    && cur.y <= r.bottom + pad;
                if dwell(leave, id, !(in_band || near), col_ms, now) {
                    ops.push((id, false));
                }
            }
        }
        if !ops.is_empty() {
            self.upd(cx, |c, cx| {
                for (id, exp) in ops {
                    c.set_organizer_expanded(id, exp, cx);
                }
            });
        }
        Some(poll)
    }
    fn reposition(&self, id: Uuid, cx: &mut Cx<'_>) -> Option<()> {
        self.reposition_with_displays(id, &collect_core_displays(), cx)
    }
    fn reposition_with_displays(&self, id: Uuid, ds: &[CDisp], cx: &mut Cx<'_>) -> Option<()> {
        let e = self.w.orgs.get(&id)?;
        let h = e.win.2?;
        let (org, exp, s) = self.org_snap(id, cx)?;
        let idx = self.rd(cx, |c| {
            c.root_organizers()
                .iter()
                .position(|o| o.id == id)
                .unwrap_or(0)
        });
        let rect = org_phys_rect(&org, exp, &s, idx, ds).0;
        if get_window_bounds(h).ok() != Some(rect) {
            let _ = set_window_bounds(h, rect);
            let _ = e.win.0.update(cx, |_, w, cx| w.bounds_changed(cx));
        }
        self.upd(cx, |c, _| c.set_organizer_window_rect(id, rect));
        e.win.1.update(cx, |_, cx| cx.notify());
        Some(())
    }
    fn create_from_tray(&mut self, cmd: TrayCommand, cx: &mut Cx<'_>) {
        let result = self.upd(cx, |c, cx| {
            let dir = c.paths().notes_root();
            match cmd {
                TrayCommand::NewDrawer => c.create_organizer(Default::default(), cx).map(|_| ()),
                TrayCommand::NewNote => c
                    .create_note_in_dir(&dir, c.i18n().get("ContextNewNote"), cx)
                    .map(|_| ()),
                TrayCommand::NewTodo => c
                    .create_todo_in_dir(&dir, c.i18n().get("ContextNewTodo"), cx)
                    .map(|_| ()),
                _ => Ok(()),
            }
        });
        if let Err(reason) = result {
            self.open_console(cx);
            self.upd(cx, |c, cx| c.set_toast(reason, cx));
        }
    }
    fn start_rename(&mut self, id: Uuid, cx: &mut Cx<'_>) {
        if !self.w.orgs.contains_key(&id) || !self.w.pending_rename.remove(&id) {
            return;
        }
        self.focus_org(id, cx);
        if let Some(e) = self.w.orgs.get(&id) {
            let view = e.win.1.clone();
            let _ = e.win.0.update(cx, |_, w, cx| {
                view.update(cx, |v, cx| v.request_inline_rename(w, cx))
            });
        }
    }
    fn focus_org(&mut self, id: Uuid, cx: &mut Cx<'_>) {
        self.upd(cx, |c, cx| c.activate_tab(id, cx));
        if !self.w.orgs.contains_key(&id)
            && !self
                .w
                .orgs
                .keys()
                .any(|&other| self.c.read(cx).active_tab_for(other) == Some(id))
        {
            self.ensure_drawer_open(id, &collect_core_displays(), cx);
        }
        let anim = motion::should_animate_for_settings(self.c.read(cx).settings());
        self.upd(cx, |c, cx| {
            if c.is_quick_hide_active() {
                c.set_quick_hide(false, cx);
            }
            c.set_organizer_expanded(id, true, cx);
        });
        if !anim {
            let _ = self.reposition(id, cx);
        }
        if let Some(e) = self.w.orgs.get(&id) {
            let _ = e.win.2.map(show_window_normal);
            let _ = e.win.0.update(cx, |_, w, _| w.activate_window());
        }
    }
    fn save_console_aux(&self, cx: &Cx<'_>) {
        if self.shot_dir.is_some() {
            return;
        }
        let (root, ro, pref) = self.rd(cx, |c| {
            (
                c.paths().local_root.clone(),
                c.is_state_write_protected(),
                c.appearance(),
            )
        });
        if !ro && std::fs::create_dir_all(&root).is_ok() {
            let aux = ConsoleAux {
                maximized: self.w.con_max,
                appearance: pref.into(),
            };
            let _ =
                serde_json::to_vec(&aux).map(|b| std::fs::write(root.join(CONSOLE_AUX_FILE), b));
        }
    }
    fn save_console_pos(&mut self, h: Hwnd, cx: &mut Cx<'_>) -> Option<()> {
        if self.shot_dir.is_some() || !h.is_valid() {
            return None;
        }
        let saved = get_window_placement(h).ok()?;
        if saved.normal_rect.is_empty() {
            return None;
        }
        let cp = placement_from_saved(saved, &enumerate_displays().unwrap_or_default());
        self.w.con_max = saved.maximized;
        self.save_console_aux(cx);
        self.upd(cx, |c, cx| {
            c.mutate_state(cx, |s| s.console_placement = Some(cp))
        });
        Some(())
    }
    fn apply_org_band(&mut self) {
        let dv = self.ensure_dv().map(|v| v.def_view);
        if dv.is_none() {
            warn!("failed to probe SHELLDLL_DefView");
            return;
        }
        for h in self.w.orgs.values().filter_map(OrgWin::hwnd) {
            attach_band(h, dv);
        }
    }
    fn apply_quick_hide(&mut self, hidden: bool, cx: &mut Cx<'_>) {
        if hidden {
            self.close_editor(0, cx);
        }
        for e in self.w.orgs.values_mut() {
            if hidden {
                e.seq = e.seq.wrapping_add(1).max(1);
                e.bridge.hide();
            }
            if let Some(h) = e.hwnd() {
                if hidden {
                    if e.cloaked {
                        let _ = set_cloaked(h, false);
                        e.cloaked = false;
                    }
                    hide_window(h);
                } else {
                    show_window_no_activate(h);
                }
            }
        }
    }
    fn sync_all_chrome(&mut self, cx: &mut Cx<'_>) {
        let dark = self.is_dark(cx);
        let singles = [
            self.w.con.as_ref().and_then(|e| e.2),
            self.w.editor.as_ref().and_then(|e| e.2),
        ];
        let docs = self.w.docs.iter().flat_map(|d| d.values().map(|&(_, h)| h));
        for h in singles
            .into_iter()
            .chain(docs)
            .flatten()
            .filter(|h| h.is_valid())
        {
            let _ = (set_border_color_none(h), set_immersive_dark_mode(h, dark));
        }
        let ids: Vec<_> = self
            .w
            .orgs
            .iter()
            .filter(|(id, e)| !self.w.trans.contains_key(id) && e.hwnd().is_some())
            .map(|(&id, _)| id)
            .collect();
        for id in ids {
            let _ = self.apply_org_mat(id, dark, cx);
        }
    }
    fn schedule_auto_topology_save(&mut self, delay: Duration, cx: &mut Cx<'_>) {
        if self.shot_dir.is_some() {
            return;
        }
        self.bg.topo_save_ep = self.bg.topo_save_ep.wrapping_add(1).max(1);
        let ep = self.bg.topo_save_ep;
        let dg = self.bg.disp_gen;
        self.after(delay, cx, move |rt, cx| {
            if rt.bg.topo_save_ep != ep || rt.bg.disp_gen != dg {
                return;
            }
            let ok = rt.rd(cx, |c| {
                c.settings().auto_apply_topology_snapshots
                    && !c.is_interaction_busy()
                    && !c.organizers().is_empty()
                    && !c.is_state_write_protected()
            });
            if !ok {
                return;
            }
            let ds = collect_core_displays();
            if ds.is_empty() {
                return;
            }
            rt.bg.saving_auto_topology = true;
            rt.upd(cx, |c, cx| c.auto_save_topology_snapshot(&ds, cx));
            rt.bg.saving_auto_topology = false;
        });
    }

    fn sync_desktop_reconciler(&mut self, cx: &mut Cx<'_>) {
        let (auto, root) = self.rd(cx, |c| {
            (
                c.settings().auto_sync_desktop_updates_enabled,
                c.paths().desktop_root.clone(),
            )
        });
        self.bg.last_auto_sync_desktop = Some(auto);
        if !auto {
            self.bg.rec = None;
        } else if self.bg.rec.is_none() && root.is_dir() {
            let rec = DesktopReconcilerWatcher::for_roots(
                vec![("desktop".into(), root)],
                DEFAULT_DESKTOP_RECONCILER_DEBOUNCE,
                64,
            );
            let on_ev = |rt: &mut Self, _: DebouncedWatchBatch, cx: &mut Cx<'_>| {
                rt.upd(cx, |c, cx| c.sync_desktop_updates_if_enabled(cx));
            };
            self.bg.rec = wire_svc!(rec, "DesktopReconcilerWatcher", on_ev, cx);
        }
    }
    fn sync_watchers(&mut self, cx: &mut Cx<'_>) {
        let dirs: Vec<_> = self.rd(cx, |c| {
            let mut out = Vec::new();
            for o in c.active_organizers() {
                if let Some(d) = c.organizer_storage_path(o.id).filter(|d| d.is_dir()) {
                    out.push((o.id, d));
                }
            }
            out
        });
        let want: HashSet<_> = dirs.iter().map(|(id, _)| *id).collect();
        self.bg.watch.retain(|id, _| want.contains(id));
        for (id, dir) in dirs {
            if self.bg.watch.contains_key(&id) {
                continue;
            }
            let cfg = DirectoryWatcherConfig::for_organizer(id.to_string(), dir);
            let res = DirectoryWatcher::start(cfg);
            if let Ok(w) = res
                .inspect_err(|e| debug!(organizer_id = %id, error = %e, "DirectoryWatcher skipped"))
            {
                Self::spawn_rx(
                    w.events(),
                    move |rt, _, cx| rt.upd(cx, |c, cx| c.refresh_organizer_items(id, cx)),
                    cx,
                );
                self.bg.watch.insert(id, w);
            }
        }
        self.sync_desktop_reconciler(cx);
    }
    fn quit(&mut self, cx: &mut Cx<'_>) {
        if self.upd(cx, |c, _| c.defer_quit_while_creating()) {
            return;
        }
        if self.c.read(cx).transfer_active() {
            self.upd(cx, |c, _| c.cancel_transfer(true));
            return;
        }
        // Do this before signalling background shutdown. A failed save must be retryable.
        let mut failed = None;
        for (&handle, (doc, hwnd)) in self.w.docs.iter().flatten() {
            let saved = handle
                .update(cx, |_, win, cx| doc.prepare_close(win, cx))
                .unwrap_or_else(|_| doc.key(cx).is_none());
            if !saved {
                failed.get_or_insert((handle, *hwnd));
            }
        }
        if let Some((handle, hwnd)) = failed {
            focus_window(hwnd, handle, cx);
            return;
        }
        let _ = self
            .w
            .con
            .as_ref()
            .and_then(|c| c.2)
            .map(|h| self.save_console_pos(h, cx));

        if let Err(e) = self.upd(cx, |c, _| c.flush_state_for_exit()) {
            warn!(error = %e, "state save failed, keeping the session open");
            let hint = match self.c.read(cx).language() {
                AppLanguage::ChineseSimplified => {
                    "设置保存失败，已保留当前窗口。解决问题后再次退出即可重试。"
                }
                AppLanguage::Japanese => {
                    "設定を保存できませんでした。問題を解決したら、もう一度終了してください。"
                }
                AppLanguage::English => {
                    "Settings could not be saved. Your session is still open. Quit again to retry."
                }
            };
            self.open_console(cx);
            self.upd(cx, |c, cx| c.set_toast(format!("{hint} {e}"), cx));
            return;
        }
        if let Err(e) = self.upd(cx, |c, cx| c.finish_pending_update(cx)) {
            self.open_console_at(Some(ConsoleTab::Update), cx);
            self.upd(cx, |c, cx| c.set_toast(e, cx));
            return;
        }
        self.finish_document_layout(cx);
        self.stop.store(true, Ordering::Release);
        self.bg = BgServices::default();
        self.upd(cx, |c, cx| c.clear_icon_cache(cx));

        cx.quit();
    }
}
// Background loops, chrome, theme and geometry.
fn pick<T>(c: bool, a: T, b: T) -> T {
    if c { a } else { b }
}
async fn sleep_ms(ms: u64, cx: &AsyncApp) {
    if ms > 0 {
        cx.background_executor()
            .timer(Duration::from_millis(ms))
            .await;
    }
}
fn trim_heap_bg(msg: &'static str, cx: &mut Cx<'_>) {
    cx.spawn(async move |_, cx| {
        cx.background_executor()
            .spawn(async { trim_process_heap_safely() })
            .await;
        debug!("{msg}");
    })
    .detach();
}

fn select_tab(con: &ViewWin<ConsoleWindowView>, tab: ConsoleTab, cx: &mut Cx<'_>) -> bool {
    let v = con.1.clone();
    con.0
        .update(cx, |_, w, cx| {
            v.update(cx, |v, cx| v.select_tab(tab, w, cx))
        })
        .is_ok()
}
async fn run_station_poll(
    this: WeakEntity<AppRuntime>,
    wake_rx: Rx<()>,
    stop: Arc<AtomicBool>,
    cx: &mut AsyncApp,
) {
    let (mut en, mut lv) = (HashMap::new(), HashMap::new());
    while !stop.load(Ordering::Acquire) {
        let Ok(ms) = this.update(cx, |rt, cx| rt.poll_station(&mut en, &mut lv, cx)) else {
            break;
        };
        match ms {
            Some(ms) => sleep_ms(ms, cx).await,
            None if wake_rx.recv().await.is_err() => break,
            None => {}
        }
    }
}

fn transition_plan(
    org: &Org,
    s: &Glob,
    mode: PlaceMode,
    ep: u64,
    exp: bool,
) -> Option<(Phys, TransitionPlanState)> {
    let ds = collect_core_displays();
    // A canvas spanning different desktops would have no single pixel scale
    // and could briefly intercept input on an unrelated monitor.
    let compact = resolve_org_display(org, &ds);
    let expanded = expanded_display(org, s, &ds).or(compact);
    if compact.map(|d| &d.device) != expanded.map(|d| &d.device) {
        return None;
    }
    let (cmp_r, sc) = org_phys_rect(org, false, s, 0, &ds);
    let (exp_r, _) = org_phys_rect(org, true, s, 0, &ds);
    let (epx, cpx) = (to_rect_px(exp_r), to_rect_px(cmp_r));
    let (canvas, plan, ts, cr) = match mode {
        PlaceMode::Floating | PlaceMode::Positioned => {
            let (ts, cw, ch, ctr, cr) = compact_tile_geom(org, s, cmp_r, sc);
            let p = TransitionCanvasMath::drawer(epx, cpx, sc, ts, cw, ch, ctr);
            (to_phys_rect(p.canvas_bounds), p, ts, cr)
        }
        PlaceMode::Station => {
            let cw = (f64::from(cmp_r.width()) / sc).max(1.0);
            let ch = (f64::from(cmp_r.height()) / sc).max(1.0);
            let tab = StationTransitionMath::EDGE_TAB_THICKNESS_DIP;
            let p = TransitionCanvasMath::create(epx, cpx, sc, tab, cw, ch);
            (exp_r, p, tab, 8.0)
        }
        PlaceMode::Dock => return None,
    };
    let st = TransitionPlanState {
        epoch: ep,
        plan,
        target_expanded: exp,
        compact_tile_size_dip: ts,
        compact_corner_radius_dip: cr,
        prepared: true,
    };
    Some((canvas, st))
}
fn on_close(
    win: &mut Window,
    weak: WeakEntity<AppRuntime>,
    cx: &mut App,
    f: impl Fn(&mut AppRuntime, &mut Window, &mut Cx<'_>) -> bool + 'static,
) {
    win.on_window_should_close(cx, move |w, cx| {
        weak.update(cx, |rt, cx| f(rt, w, cx)).unwrap_or(true)
    });
}
fn dwell(map: &mut HashMap<Uuid, Instant>, id: Uuid, active: bool, ms: u64, now: Instant) -> bool {
    if !active {
        map.remove(&id);
        return false;
    }
    let t0 = *map.entry(id).or_insert(now);
    let hit = now.saturating_duration_since(t0) >= Duration::from_millis(ms);
    if hit {
        map.remove(&id);
    }
    hit
}
helper_fns! {
    fn focus_window(h: Option<Hwnd>, handle: AnyWindowHandle, cx: &mut Cx<'_>) -> bool {
        let Some(h) = h.filter(|h| h.is_valid()) else { return false; };
        show_window_normal(h);
        let _ = handle.update(cx, |_, w, _| w.activate_window());
        true
    }
    fn init_cloaked_popup(h: Hwnd, rect: Phys, dark: bool, show: bool, extra: impl FnOnce(Hwnd)) {
        let _ = (set_cloaked(h, true), set_transitions_disabled(h, true));
        let _ = (set_window_bounds(h, rect), apply_tool_window_style(h, true));
        extra(h);
        apply_material(h, ORG_MAT.1, ORG_MAT.2, dark);
        let _ = set_cloaked(h, false);
        if show { show_window_no_activate(h); } else { hide_window(h); }
    }
    // The pinned Windows backend uses the HMONITOR value as DisplayId.
    // Creating on the primary display first would apply WM_DPICHANGED to
    // bounds that are already expressed in the target monitor's physical pixels.
    fn select_display(opts:&mut WindowOptions,display:&WDisp) {
        opts.display_id=Some((display.hmonitor as u64).into());
    }
    fn win_opts(b: Bounds<Pixels>, kind: WindowKind, bg: WinBg, focus: bool, resz: bool) -> WindowOptions {
        let mut o = WindowOptions { window_bounds: Some(WindowBounds::Windowed(b)), titlebar: None, show: true,
            focus, kind, is_movable: focus, is_resizable: resz, is_minimizable: false, window_background: bg, ..WindowOptions::default() };
        if o.kind == WindowKind::PopUp { o.inactive_frame_interval = None; }
        o
    }
    fn apply_material(h: Hwnd, bd: Backdrop, cr: Corner, dark: bool) {
        let _ = (set_border_color_none(h), set_immersive_dark_mode(h, dark));
        let _ = (set_system_backdrop(h, bd), set_corner_preference(h, cr));
    }
    fn apply_acrylic(h: Hwnd, dark: bool, bd_ok: bool, top: bool) {
        let _ = (apply_tool_window_style(h, false), set_topmost(h, top));
        apply_material(h, pick(bd_ok, Backdrop::Acrylic, Backdrop::None), pick(bd_ok, Corner::Round, Corner::DoNotRound), dark);
    }
    fn attach_band(h:Hwnd,dv:Option<Hwnd>){
        let _=set_topmost(h,false);
        if let Some(dv)=dv { let _=(attach_to_desktop_owner(h,dv),place_in_desktop_peer_band(h,dv)); }
    }
    fn build_tray_labels(c: &Ctrl) -> TrayMenuLabels {
        let t = |k| c.i18n().get(k).to_string();
        TrayMenuLabels { tooltip: t("AppTitle"), open_console: t("TrayOpenConsole"),
organize:t("NavAuto"),undo:c.has_auto_organize_undo().then(||t("AutoOrganizeUndo")),new_drawer:t("DrawerNew"), new_note:t("ContextNewNote"),new_todo:t("ContextNewTodo"), show_all:t("TrayShowAll"),hide_all:t("TrayHideAll"),
            toggle_startup: t("TrayStartup"), cancel_transfer: t("TrayCancelTransfer"), exit: t("TrayExit"),
            startup_checked: c.is_startup_enabled(), transfer_active: c.transfer_active() }
    }

    fn org_layout_sig(orgs: &[Org]) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        orgs.len().hash(&mut h);
        for o in orgs {
            o.id.hash(&mut h);
            o.placement_mode.as_i32().hash(&mut h);
            o.dock_edge.as_i32().hash(&mut h);
            o.layout.rows.hash(&mut h);
            o.layout.columns.hash(&mut h);
            o.compact_scale.to_bits().hash(&mut h);
            o.canvas_scale.to_bits().hash(&mut h);
            for p in [&o.position, &o.expanded_position] {
                p.is_some().hash(&mut h);
                if let Some(wp) = p {
                    wp.monitor_device.hash(&mut h);
                    wp.x_dip.to_bits().hash(&mut h);
                    wp.y_dip.to_bits().hash(&mut h);
                    wp.saved_work_area_width_dip.to_bits().hash(&mut h);
                    wp.saved_work_area_height_dip.to_bits().hash(&mut h);
                }
            }
        }
        h.finish()
    }
    fn backdrop_sig(is_dark: bool, state: &AppStateV2) -> BackdropSig {
        let mut radii = [0u64; 2];
        for org in &state.organizers {
            if !state.is_active_organizer(org.id) {continue;}
            let slot = usize::from(org.placement_mode == PlaceMode::Station);
            let px = tuckpane_ui::controller::appearance::DrawerAppearance::resolve(
                state, org.id, TARGETS[slot],
            ).blur_px();
            if px > 0 { radii[slot] |= 1u64 << px; }
        }
        (is_dark, radii)
    }
    fn pick_win_display(ds: &[WDisp], pred: impl Fn(&WDisp) -> bool) -> Option<&WDisp> {
        ds.iter().find(|d| pred(d)).or_else(|| ds.iter().find(|d| d.is_primary)).or_else(|| ds.first())
    }
    fn disp_origin_scale(d: Option<&WDisp>) -> (i32, i32, f64) {
        d.map_or((0, 0, 1.0), |d| (d.work_area.left, d.work_area.top, d.scale_factor().max(1.0)))
    }
    fn to_rect_px(r: Phys) -> RectPx { RectPx::new(r.left, r.top, r.right, r.bottom) }
    fn to_phys_rect(r: RectPx) -> Phys { Phys::from_ltrb(r.left, r.top, r.right, r.bottom) }
    fn dip_bounds(r: Phys, sc: f64, min_w: f64, min_h: f64) -> Bounds<Pixels> {
        let (x, y) = ((f64::from(r.left) / sc) as f32, (f64::from(r.top) / sc) as f32);
        Bounds::new(point(px(x), px(y)), size(px((f64::from(r.width()) / sc).max(min_w) as f32), px((f64::from(r.height()) / sc).max(min_h) as f32)))
    }
    fn clamp_rect_to_work(r: Phys, wk: RectPx) -> Phys {
        let (w, h) = (r.width().min(wk.width()).max(16), r.height().min(wk.height()).max(16));
        Phys::from_xywh(r.left.clamp(wk.left, (wk.right - w).max(wk.left)), r.top.clamp(wk.top, (wk.bottom - h).max(wk.top)), w, h)
    }
    fn primary_win_display() -> Option<WDisp> {
        enumerate_displays().ok().and_then(|l| pick_win_display(&l, |d| d.is_primary).cloned())
    }
    fn norm_key(path: &Path) -> String {
        let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        abs.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase()
    }
    fn should_collapse_on_outside_click(point: Pt, app_rects: &[Phys], interaction_busy: bool) -> bool {
        !interaction_busy && is_point_outside_rects(point, app_rects)
    }
}
fn build_backdrops(
    raw: &[MonitorWallpaperBuffer],
    (is_dark, qs): BackdropSig,
    mut cache: BlurCache,
) -> HashMap<ThemeTarget, Vec<CachedMonitorBackdrop>> {
    let mut out: HashMap<_, Vec<_>> = HashMap::new();
    for (target, mut mask) in TARGETS.into_iter().zip(qs) {
        while mask != 0 {
            let q = mask.trailing_zeros() as u8;
            mask &= mask - 1;
            let list = cache.entry(q).or_insert_with(|| {
                raw.iter()
                    .filter_map(|r| {
                        let (w, h, b) = r.blurred(is_dark, 1.0, f32::from(q));
                        let image = render_image_from_straight_bgra(w, h, b)?;
                        Some(CachedMonitorBackdrop {
                            blur_px: q,
                            monitor_rect_phys: r.monitor_rect,
                            image,
                        })
                    })
                    .collect()
            });
            if !list.is_empty() {
                out.entry(target).or_default().extend(list.iter().cloned());
            }
        }
    }
    out
}
fn placement_from_saved(saved: SavedWindowPlacement, ds: &[WDisp]) -> ConsolePlacement {
    let r = saved.normal_rect;
    let c = Pt::new(r.left + r.width() / 2, r.top + r.height() / 2);
    let d = pick_win_display(ds, |d| d.monitor_rect.contains_point(c));
    let (wl, wt, sc) = disp_origin_scale(d);
    ConsolePlacement {
        x_dip: f64::from(r.left - wl) / sc,
        y_dip: f64::from(r.top - wt) / sc,
        width_dip: (f64::from(r.width()) / sc).clamp(820.0, 3840.0),
        height_dip: (f64::from(r.height()) / sc).clamp(560.0, 2160.0),
        monitor_device: d.map_or_else(String::new, |d| d.device_name.clone()),
    }
}
fn resolve_console_placement(
    p: &ConsolePlacement,
    maximized: bool,
    ds: &[WDisp],
) -> SavedWindowPlacement {
    let d = pick_win_display(ds, |d| {
        !p.monitor_device.is_empty() && d.device_name.eq_ignore_ascii_case(&p.monitor_device)
    });
    let (wl, wt, sc) = disp_origin_scale(d);
    let rect = Phys::from_xywh(
        wl + (p.x_dip * sc).round() as i32,
        wt + (p.y_dip * sc).round() as i32,
        (p.width_dip.clamp(820.0, 3840.0) * sc).round() as i32,
        (p.height_dip.clamp(560.0, 2160.0) * sc).round() as i32,
    );
    clamp_window_placement_to_displays(
        SavedWindowPlacement {
            normal_rect: rect,
            maximized,
        },
        ds,
    )
}
fn resolve_org_display<'a>(org: &Org, ds: &'a [CDisp]) -> Option<&'a CDisp> {
    let dev = org
        .position
        .as_ref()
        .map_or("", |p| p.monitor_device.as_str());
    ds.iter()
        .find(|d| !dev.is_empty() && d.device.eq_ignore_ascii_case(dev))
        .or_else(|| ds.iter().find(|d| d.is_primary))
        .or_else(|| ds.first())
}
fn expanded_display<'a>(o: &Org, s: &Glob, ds: &'a [CDisp]) -> Option<&'a CDisp> {
    if !s.remember_expanded_organizer_position || o.placement_mode == PlaceMode::Station {
        return None;
    }
    let target = &o.expanded_position.as_ref()?.monitor_device;
    ds.iter()
        .find(|d| !target.is_empty() && d.device.eq_ignore_ascii_case(target))
}
fn org_phys_rect(o: &Org, exp: bool, s: &Glob, idx: usize, ds: &[CDisp]) -> (Phys, f64) {
    let expanded = exp.then(|| expanded_display(o, s, ds)).flatten();
    let disp = expanded.or_else(|| resolve_org_display(o, ds));
    let (wk, sc) = disp.map_or((RectPx::new(0, 0, 1920, 1040), 1.0), |d| {
        (d.work, d.scale.max(1.0))
    });
    let snap = |v: f64| pick(exp, (v * sc).round() as i32, (v * sc).ceil() as i32);
    match o.placement_mode {
        PlaceMode::Station => {
            let tab = pick(
                matches!(o.dock_edge, Edge::Left | Edge::Right),
                (14.0, 148.0),
                (148.0, 14.0),
            );
            let (wd, hd) = if exp {
                expanded_window_size_dip(o)
            } else {
                tab
            };
            let (w, h) = (snap(wd), snap(hd));
            let (x, y) = match o.dock_edge {
                Edge::Right => (wk.right - w, wk.top + (wk.height() - h) / 2),
                Edge::Left => (wk.left, wk.top + (wk.height() - h) / 2),
                Edge::Top => (wk.left + (wk.width() - w) / 2, wk.top),
                Edge::Bottom => (wk.left + (wk.width() - w) / 2, wk.bottom - h),
            };
            (Phys::from_xywh(x, y, w, h), sc)
        }
        PlaceMode::Floating | PlaceMode::Positioned | PlaceMode::Dock => {
            let (wd, hd) = if exp {
                expanded_window_size_dip(o)
            } else {
                organizer::compact_window_size_dip(o, s)
            };
            let (w, h) = (snap(wd), snap(hd));
            let ep = o.expanded_position.as_ref().filter(|p| {
                exp && s.remember_expanded_organizer_position
                    && (p.monitor_device.is_empty() || expanded.is_some())
            });
            let (x, y) = match (ep.or(o.position.as_ref()), disp) {
                (Some(p), Some(d)) => {
                    CompactPlacementMath::resolve_restored_origin_px(p, d, w, h, None)
                }
                _ => {
                    let b = (48.0 * sc).round() as i32;
                    (
                        wk.left + b + (idx as i32) * (110.0 * sc).round() as i32,
                        wk.top + b,
                    )
                }
            };
            (clamp_rect_to_work(Phys::from_xywh(x, y, w, h), wk), sc)
        }
    }
}
fn compact_tile_geom(o: &Org, s: &Glob, r: Phys, scale: f64) -> (f64, f64, f64, Vec2, f32) {
    let sc = pick(scale.is_finite() && scale > 0.0, scale, 1.0);
    let cw = (f64::from(r.width()) / sc).max(1.0);
    let ch = (f64::from(r.height()) / sc).max(1.0);
    let metrics = organizer::TileLayout::new(o, s, ch as f32);
    let ts = f64::from(metrics.size);
    let cy = f64::from(metrics.top) + ts * 0.5;
    let rad = (ts * 0.26).clamp(8.0, 20.0) as f32;
    (ts, cw, ch, Vec2::new((cw * 0.5) as f32, cy as f32), rad)
}

fn centered_dip(w: f64, h: f64, dx: f64, dy: f64) -> Bounds<Pixels> {
    let (wl, wt, ww, wh) = primary_win_display().map_or((0.0, 0.0, 1920.0, 1040.0), |d| {
        let (s, wa) = (d.scale_factor().max(1.0), d.work_area);
        (
            f64::from(wa.left) / s,
            f64::from(wa.top) / s,
            f64::from(wa.width()) / s,
            f64::from(wa.height()) / s,
        )
    });
    Bounds::new(
        point(
            px((wl + ((ww - w) * 0.5 + dx).max(16.0)) as f32),
            px((wt + ((wh - h) * 0.5 + dy).max(16.0)) as f32),
        ),
        size(px(w as f32), px(h as f32)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_separate_expanded_position_uses_its_own_monitor_and_scale() {
        let monitor = |device: &str, x: i32, scale: f64| CDisp {
            device: device.into(),
            monitor: RectPx::new(x, 0, x + 3840, 2160),
            work: RectPx::new(x, 0, x + 3840, 2064),
            scale,
            is_primary: x == 0,
        };
        let displays = [monitor("main", 0, 2.), monitor("portrait", 3840, 2.5)];
        let position = |device: &str| {
            Some(WidgetPosition {
                monitor_device: device.into(),
                x_dip: 36.,
                y_dip: 32.,
                ..Default::default()
            })
        };
        let org = Org {
            position: position("main"),
            expanded_position: position("portrait"),
            placement_mode: PlaceMode::Positioned,
            ..Default::default()
        };
        let s = Glob {
            remember_expanded_organizer_position: true,
            ..Default::default()
        };
        let check = |expanded, ds: &[CDisp], s: &Glob| {
            let (b, sc) = org_phys_rect(&org, expanded, s, 0, ds);
            (b.left, b.top, sc)
        };
        assert_eq!(check(true, &displays, &s), (3930, 80, 2.5));
        assert_eq!(check(false, &displays, &s), (72, 64, 2.));
        assert_eq!(check(true, &displays[..1], &s), (72, 64, 2.));
        assert_eq!(
            check(
                true,
                &displays,
                &Glob {
                    remember_expanded_organizer_position: false,
                    ..Default::default()
                }
            ),
            (72, 64, 2.)
        );
    }

    #[test]
    fn runtime_material_backdrops_placement_and_geometry() {
        assert_eq!(
            ORG_MAT,
            (WinBg::Transparent, Backdrop::None, Corner::DoNotRound)
        );
        let mk = |x, w, h, v| MonitorWallpaperBuffer {
            monitor_rect: Phys::from_xywh(x, 0, w, h),
            width: 16,
            height: 9,
            bgra: vec![v; 576],
        };
        let raw = vec![mk(0, 3840, 2160, 120), mk(-1920, 1920, 1080, 60)];
        let mut state = AppStateV2::default();
        let first = Uuid::new_v4();
        state.organizers = vec![
            Org {
                id: first,
                placement_mode: PlaceMode::Floating,
                ..Org::default()
            },
            Org {
                id: Uuid::new_v4(),
                placement_mode: PlaceMode::Floating,
                ..Org::default()
            },
            Org {
                id: Uuid::new_v4(),
                placement_mode: PlaceMode::Station,
                ..Org::default()
            },
        ];
        let sig = backdrop_sig(true, &state);
        let map = build_backdrops(&raw, sig, BlurCache::new());
        let org_img = &map[&ThemeTarget::Organizer][0].image;
        assert!(
            sig.1 == [1 << 24, 1 << 24]
                && Arc::ptr_eq(org_img, &map[&ThemeTarget::Station][0].image)
                && !map.contains_key(&ThemeTarget::Dock)
        );
        let mut custom = Glob::default();
        (
            custom.theme_blur_strength,
            custom.station_solid_color_mode,
            custom.dock_theme_blur_strength,
        ) = (0.0, true, 0.4);
        state
            .extensions
            .appearance_overrides
            .entry(first)
            .or_default()
            .insert("Blur".into(), 0.5.into());
        let custom_map = build_backdrops(&raw, backdrop_sig(true, &state), BlurCache::new());
        let radii: Vec<_> = custom_map[&ThemeTarget::Organizer]
            .iter()
            .map(|b| b.blur_px)
            .collect();
        assert_eq!(radii, [12, 12, 24, 24]);
        state.extensions.appearance_overrides.clear();
        state.global_settings = custom;
        let cm = build_backdrops(&raw, backdrop_sig(false, &state), BlurCache::new());
        assert!(
            !cm.contains_key(&ThemeTarget::Organizer)
                && !cm.contains_key(&ThemeTarget::Station)
                && !cm.contains_key(&ThemeTarget::Dock)
        );
        let wds = vec![WDisp {
            hmonitor: 1,
            device_name: r"\\.\DISPLAY1".into(),
            monitor_rect: Phys::from_ltrb(0, 0, 1920, 1080),
            work_area: Phys::from_ltrb(0, 0, 1920, 1040),
            dpi_x: 120,
            dpi_y: 120,
            is_primary: true,
        }];
        let saved = SavedWindowPlacement {
            normal_rect: Phys::from_xywh(125, 100, 1200, 850),
            maximized: true,
        };
        let cp = placement_from_saved(saved, &wds);
        let rest = resolve_console_placement(&cp, true, &wds);
        assert!(
            rest.maximized
                && rest.normal_rect == saved.normal_rect
                && (cp.x_dip - 100.0).abs() < 0.01
        );
        let cds = vec![CDisp::new(
            r"\\.\DISPLAY1",
            RectPx::new(0, 0, 1920, 1080),
            RectPx::new(0, 0, 1920, 1040),
            1.0,
            true,
        )];
        let s = Glob::default();
        let mut fl = Org {
            placement_mode: PlaceMode::Floating,
            compact_scale: 1.56,
            hide_name: false,
            ..Default::default()
        };
        let (cr, sc) = org_phys_rect(&fl, false, &s, 0, &cds);
        let (ts, cw, ch, cn, rad) = compact_tile_geom(&fl, &s, cr, sc);
        assert!(
            (ts - 60.84).abs() < 0.01
                && (rad - 15.8184).abs() < 0.02
                && (cn.x - cw as f32 * 0.5).abs() < 0.01
                && cn.y < ch as f32 * 0.5
        );
        fl.hide_name = true;
        assert!((compact_tile_geom(&fl, &s, cr, sc).3.y - ch as f32 * 0.5).abs() < 0.01);
        for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
            let st = Org {
                placement_mode: PlaceMode::Station,
                dock_edge: edge,
                ..Default::default()
            };
            let (t, d) = (
                org_phys_rect(&st, false, &s, 0, &cds).0,
                org_phys_rect(&st, true, &s, 0, &cds).0,
            );
            match edge {
                Edge::Left => assert_eq!((t.left, d.left), (0, 0)),
                Edge::Right => assert_eq!((t.right, d.right), (1920, 1920)),
                Edge::Top => assert_eq!((t.top, d.top), (0, 0)),
                Edge::Bottom => assert_eq!((t.bottom, d.bottom), (1040, 1040)),
            }
        }
        // CollapseOnOutsideClick physical-coordinate boundary regression (192dpi 200% + multi-monitor)
        let app_rects = [
            Phys::from_xywh(1448, 779, 980, 920),
            Phys::from_xywh(-1920, 100, 640, 520),
        ];
        for p in [(1448, 779), (1938, 1239), (2427, 1698), (-1600, 360)] {
            assert!(!should_collapse_on_outside_click(
                Pt::new(p.0, p.1),
                &app_rects,
                false
            ));
        }
        for p in [(1447, 779), (2428, 1239), (100, 100)] {
            assert!(should_collapse_on_outside_click(
                Pt::new(p.0, p.1),
                &app_rects,
                false
            ));
        }
        assert!(!should_collapse_on_outside_click(
            Pt::new(100, 100),
            &app_rects,
            true
        ));
        // Solid vs Glass wallpaper backdrop admission
        let mut solid = Glob {
            solid_color_mode: true,
            ..Glob::default()
        };
        let org_fl = Org {
            placement_mode: PlaceMode::Floating,
            ..Org::default()
        };
        let org_dk = Org {
            placement_mode: PlaceMode::Dock,
            ..Org::default()
        };
        state.global_settings = solid.clone();
        state.organizers = vec![org_fl, org_dk];
        assert_eq!(backdrop_sig(false, &state).1, [0, 0]);
        solid.solid_color_mode = false;
        state.global_settings = solid;
        assert_eq!(backdrop_sig(false, &state).1, [1 << 24, 0]);

        // ConsoleAux appearance persistence + backward-compat with Maximized-only JSON
        let legacy_aux: ConsoleAux = serde_json::from_str(r#"{"Maximized":true}"#).unwrap();
        assert_eq!(
            legacy_aux,
            ConsoleAux {
                maximized: true,
                appearance: SavedAppearance::System
            }
        );
        let dark_aux = ConsoleAux {
            maximized: false,
            appearance: Appear::Dark.into(),
        };
        let rt_aux: ConsoleAux =
            serde_json::from_str(&serde_json::to_string(&dark_aux).unwrap()).unwrap();
        assert_eq!(Appear::from(rt_aux.appearance), Appear::Dark);

        let mut lo = Org::default();
        let sig0 = org_layout_sig(std::slice::from_ref(&lo));
        lo.position = Some(WidgetPosition {
            monitor_device: r"\\.\DISPLAY1".into(),
            x_dip: 100.0,
            y_dip: 200.0,
            saved_work_area_width_dip: 1920.0,
            saved_work_area_height_dip: 1040.0,
        });
        assert_ne!(sig0, org_layout_sig(std::slice::from_ref(&lo)));
    }
}
