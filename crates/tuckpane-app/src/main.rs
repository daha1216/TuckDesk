#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! TuckDesk Windows desktop entrypoint.

mod cli;
mod logging;
mod runtime;
mod sandbox_demo;
use crate::{cli::AppCliOptions, runtime::AppRuntime, sandbox_demo::prepare_sandbox_demo};
use gpui_kit::QuitMode;
use tracing::{info, warn};
use tuckpane_core::models::AppPaths;
use tuckpane_win32::{
    desktop_layer::{find_desktop_icon_view, register_taskbar_created_message},
    display::{enumerate_displays, primary_display},
    single_instance::{
        ForwardResult as Fwd, PrimaryLaunchAction, SingleInstanceGuard, SingleInstanceNames,
        scrub_launch_environment,
    },
    window::{supports_system_backdrop, windows_build_number},
};
#[cfg(windows)]
fn attach_parent_console_for_cli() {
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    unsafe extern "system" {
        fn AttachConsole(dw_process_id: u32) -> i32;
    }
    let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}
fn run_smoke_check() -> i32 {
    #[cfg(windows)]
    attach_parent_console_for_cli();
    let Ok(ds) = enumerate_displays()
        .inspect_err(|e| eprintln!("smoke-check failed: enumerate_displays: {e}"))
    else {
        return 1;
    };
    let prim = primary_display().ok();
    let p = prim.as_ref();
    let dv = find_desktop_icon_view(false)
        .ok()
        .map_or(0isize, |v| v.def_view.0);
    let nm = p.map_or("unknown", |d| d.device_name.as_str());
    let w = p.map_or(0, |d| d.monitor_rect.width());
    let h = p.map_or(0, |d| d.monitor_rect.height());
    let dpi = p.map_or(96, |d| d.dpi_x);
    let msg = register_taskbar_created_message();
    let mtx = SingleInstanceNames::from_env().primary_mutex;
    let wb = windows_build_number();
    let bd = supports_system_backdrop();
    let tm = AppPaths::from_env().is_test_mode;
    println!(
        "tuckpane-app smoke-check OK: displays={}, primary={nm} ({w}x{h} @ {dpi}dpi), def_view={dv}, taskbar_created_msg={msg:?}, mutex={mtx}, win_build={wb}, backdrop_supported={bd}, test_mode={tm}",
        ds.len(),
    );
    0
}
fn main() {
    let scrubbed = scrub_launch_environment();
    let cli = AppCliOptions::from_env();
    let action = cli.primary_action();
    if matches!(action, PrimaryLaunchAction::SmokeCheck) {
        logging::init_stderr_only_tracing();
        std::process::exit(run_smoke_check());
    }
    // The capture sweep clicks controls and mutates layout. Never run it against a live profile.
    let demo =
        cli.sandbox_demo || (cli.screenshot_dir.is_some() && !AppPaths::from_env().is_test_mode);
    let (paths, fixture, root) = if demo {
        let env_r = std::env::var_os("TUCKPANE_TEST_ROOT")
            .filter(|v| !v.is_empty())
            .map(Into::into);
        match prepare_sandbox_demo(env_r) {
            Ok(f) => (f.paths.clone(), Some(f.clone()), Some(f.root)),
            Err(e) => {
                eprintln!("failed to prepare --sandbox-demo workspace: {e}");
                std::process::exit(1);
            }
        }
    } else {
        (AppPaths::from_env(), None, None)
    };
    let _log = logging::init_logging(&paths);
    if scrubbed > 0 {
        info!(scrubbed, "scrubbed inherited Electron/Node env vars");
    }
    if let Some(ref f) = fixture {
        info!(root = %f.root.display(), log = %paths.log_path().display(), "prepared --sandbox-demo");
    }
    let g_res = match root.as_deref() {
        Some(r) => SingleInstanceGuard::acquire_for_test_root(Some(r)),
        None => SingleInstanceGuard::acquire_from_env(),
    };
    let Ok(guard) = g_res.inspect_err(|e| warn!(error = %e, "single-instance guard failed")) else {
        std::process::exit(1);
    };
    if guard.recovered_abandoned() {
        warn!("recovered abandoned single-instance mutex");
    }
    let launch = match &action {
        PrimaryLaunchAction::Collect(paths) => format!("Collect({})", paths.len()),
        PrimaryLaunchAction::OpenNoteFiles(paths) => format!("OpenNoteFiles({})", paths.len()),
        PrimaryLaunchAction::CreateOrganizerIn(_) => "CreateOrganizerIn".into(),
        PrimaryLaunchAction::CreateTodoIn(_) => "CreateTodoIn".into(),
        PrimaryLaunchAction::CreateNoteIn(_) => "CreateNoteIn".into(),
        other => format!("{other:?}"),
    };
    if !guard.is_primary() {
        info!(%launch, "existing instance detected; forwarding CLI launch");
        match guard.forward_env_args() {
            Ok(Fwd::ForwardedCopyData) => info!("forwarded via WM_COPYDATA"),
            Ok(Fwd::SignaledFallbackEvent) => info!("signaled via fallback event"),
            Ok(Fwd::NotDelivered) => warn!("forwarded launch not acknowledged"),
            Err(e) => warn!(error = %e, "failed to forward CLI launch"),
        }
        return;
    }
    let (shots, theme) = (cli.screenshot_dir, cli.theme_override);
    info!(
        %launch, sandbox = demo, ?theme, ?shots, win_build = windows_build_number(),
        backdrop = supports_system_backdrop(), log = %paths.log_path().display(),
        "starting TuckDesk GPUI Fast desktop runtime"
    );
    let app = gpui_kit::application().with_quit_mode(QuitMode::Explicit);
    app.with_assets(gpui_kit::assets::AllAssets).run(move |cx| {
        gpui_kit::init(cx);
        AppRuntime::bootstrap(paths, guard, action, fixture, shots, theme, cx);
    });
}
