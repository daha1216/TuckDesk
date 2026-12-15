//! **系统 (System)** tab — 6 bento cards:
//! 1. 本地诊断  2. 系统集成  3. 运行与语言  4. 默认存储与目录  5. 应用更新自动同步  6. 自动收纳规则.

use std::path::Path;

use gpui_kit::component::switch::Switch;
use tuckpane_win32::registry::{ContextMenuScope as Scope, ContextMenuStatus as Status};

use crate::console::prelude::*;
use uuid::Uuid;

mod auto;
mod collect;
mod welcome;

const ICON_EXPORT_DIAG: u64 = icon_motion_id("console:system:export-diagnostics");
const ICON_SCAN_UPDATES: u64 = icon_motion_id("console:system:scan-updates");
const ICON_SYNC_LOCKED: u64 = icon_motion_id("console:system:sync-locked");
const ICON_REPAIR_FOLDER: u64 = icon_motion_id("console:system:repair-folder-menu");
const ICON_REPAIR_DESKTOP: u64 = icon_motion_id("console:system:repair-desktop-menu");
const ICON_AUTO_RUN: u64 = icon_motion_id("console:system:auto-organize-run");

macro_rules! sys_specs {
    ($($item:item)*) => { $($item)* };
}
sys_specs! {
    const TOG_AUTO_SYNC: ToggleSpec = gs_toggle!("sys-auto-sync-updates-switch", "DesktopUpdateSyncToggleTitle", auto_sync_desktop_updates_enabled);

    const LANG_PAIRS: [(&str, AppLanguage); 3] = [("LanguageChinese", AppLanguage::ChineseSimplified), ("LanguageEnglish", AppLanguage::English), ("LanguageJapanese", AppLanguage::Japanese)];

}

pub(crate) struct SystemPage {
    controller: Ctrl,
    pub(super) auto_page: bool,
    lang_sel: Sel<AppLanguage>,
    auto: auto::AutoForm,
    diag_status: Option<String>,
    sync_status: Option<String>,
    welcome: welcome::Welcome,
    icons: IconCueRunner,
    _subscriptions: Vec<Subscription>,
}

impl SystemPage {
    pub fn new(ctrl: Ctrl, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let c = ctrl.read(cx);
        let lang_sel = new_select(
            enum_options(c.i18n(), &LANG_PAIRS),
            Some(&c.language()),
            w,
            cx,
        );
        let s2 = sub_select(&lang_sel, w, cx, |t, _, &l, _, cx| {
            t.controller.update(cx, |c, cx| c.set_language(l, cx));
        });
        let mut subs = vec![s2];
        let auto = auto::AutoForm::new(&ctrl, w, cx, &mut subs);
        Self::start_suggestions(&ctrl, cx);
        Self {
            welcome: Default::default(),
            controller: ctrl,
            auto_page: false,
            lang_sel,
            auto,
            diag_status: None,
            sync_status: None,
            icons: IconCueRunner::new(),
            _subscriptions: subs,
        }
    }

    pub fn sync_from_controller(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let c = self.controller.read(cx);
        sync_select_items(
            &self.lang_sel,
            enum_options(c.i18n(), &LANG_PAIRS),
            Some(&c.language()),
            w,
            cx,
        );
        self.auto.sync(&self.controller, w, cx);
        cx.notify();
    }

    sys_specs! {
        fn run_sync_scan(&mut self, cue: u64, locked: bool, cx: &mut Context<Self>) {
            self.icons.fire(&self.controller, cue, SemanticIconKind::Pulse, cx);
            let rep = self.controller.update(cx, |c, cx| {
                if locked {
                    c.resolve_locked_desktop_updates(cx)
                } else {
                    c.sync_desktop_updates(cx)
                }
            });
            let i18n = self.controller.read(cx).i18n();
            self.sync_status = Some(if rep.locked > 0 {
                i18n.format(
                    "DesktopUpdateSyncLockedFormat",
                    &[&rep.locked.to_string(), &rep.locked_names.join(", ")],
                )
            } else if rep.mismatched > 0 && rep.synced == 0 {
                i18n.format(
                    "DesktopUpdateSyncRegistryMismatchFormat",
                    &[&rep.mismatched.to_string(), &rep.mismatched_names.join(", ")],
                )
            } else if rep.synced == 0 && rep.deduplicated == 0 {
                i18n.get("DesktopUpdateSyncCleanStatus").to_string()
            } else {
                i18n.format(
                    "DesktopUpdateSyncResultFormat",
                    &[
                        &rep.synced.to_string(),
                        &rep.deduplicated.to_string(),
                        &rep.mismatched.to_string(),
                    ],
                )
            });
            cx.notify();
        }
        fn run_repair_app_paths(&mut self, cx: &mut Context<Self>) {
            let rep = self
                .controller
                .update(cx, |c, cx| c.repair_app_update_paths(cx));
            let i18n = self.controller.read(cx).i18n();
            self.sync_status = Some(match i18n.language() {
                AppLanguage::ChineseSimplified => format!(
                    "路径修复完成：已修复 {} 项，无需更改 {} 项，失败 {} 项。",
                    rep.repaired, rep.unchanged, rep.failed
                ),
                AppLanguage::English => format!(
                    "Path repair complete: {} repaired, {} unchanged, {} failed.",
                    rep.repaired, rep.unchanged, rep.failed
                ),
                AppLanguage::Japanese => format!(
                    "パス修復完了：修復 {} 件、変更なし {} 件、失敗 {} 件。",
                    rep.repaired, rep.unchanged, rep.failed
                ),
            });
            cx.notify();
        }

    }

    fn handle_folder(&mut self, diag: bool, w: &mut Window, cx: &mut Context<Self>) {
        if diag {
            self.icons.fire(
                &self.controller,
                ICON_EXPORT_DIAG,
                SemanticIconKind::Nudge,
                cx,
            );
            cx.notify();
        }
        let tk = pick(
            diag,
            "DiagnosticsExport",
            "SelectDefaultStorageDirectoryTitle",
        );
        let ek = pick(
            diag,
            "DiagnosticsTitle",
            "DefaultStorageDirectoryErrorTitle",
        );
        spawn_path_picker(
            &self.controller,
            tk,
            ek,
            true,
            w,
            cx,
            move |t, res, w, cx| {
                let dir = match res {
                    Ok(d) => d,
                    Err(e) => {
                        if diag {
                            t.diag_status = Some(e);
                            cx.notify();
                        }
                        return;
                    }
                };
                let i18n = t.controller.read(cx).i18n();
                if diag {
                    match t.controller.update(cx, |c, cx| {
                        c.export_diagnostics_zip(Some(dir.as_path()), cx)
                    }) {
                        Ok(p) => {
                            t.icons.fire(
                                &t.controller,
                                ICON_EXPORT_DIAG,
                                SemanticIconKind::Pop,
                                cx,
                            );
                            t.diag_status = Some(format!(
                                "{} ({})",
                                i18n.get("DiagnosticsExported"),
                                p.to_string_lossy()
                            ));
                        }
                        Err(_) => {
                            let m = i18n.get("DiagnosticsExportFailed").to_string();
                            t.diag_status = Some(m.clone());
                            show_error_dialog(w, cx, i18n, ek, m);
                        }
                    }
                } else {
                    let res_val = t
                        .controller
                        .read(cx)
                        .validate_custom_storage_directory(&dir);
                    match res_val {
                        Ok(v) => mutate_gs(&t.controller, cx, |g| {
                            g.default_storage_directory = Some(v.to_string_lossy().into_owned())
                        }),
                        Err(e) => {
                            t.controller.update(cx, |c, cx| c.set_toast(e.clone(), cx));
                            show_error_dialog(w, cx, i18n, ek, e);
                        }
                    }
                }
                cx.notify();
            },
        );
    }

    fn render_menu_row(
        &self,
        p: PageCtx<'_>,
        scope: Scope,
        status: Status,
        cx: &mut Context<Self>,
    ) -> AnyEl {
        let (pref, id_p, cue) = match scope {
            Scope::File => (
                "FileMenu",
                "sys-file-menu",
                icon_motion_id("console:system:repair-file-menu"),
            ),
            Scope::Directory => ("FolderMenu", "sys-folder-menu", ICON_REPAIR_FOLDER),
            Scope::DesktopBackground => ("DesktopMenu", "sys-desktop-menu", ICON_REPAIR_DESKTOP),
        };
        let (suf, pv, pt) = match status {
            Status::Enabled => ("Enabled", Spv::Success, p.tr("已启用", "Enabled", "有効")),
            Status::Disabled => ("Disabled", Spv::Neutral, p.tr("未启用", "Off", "無効")),
            Status::Broken => (
                "Broken",
                Spv::Danger,
                p.tr("需修复", "Needs repair", "要修復"),
            ),
            Status::Unverified => {
                return any(setting_action_row(
                    p.t,
                    p.s(&format!("{pref}Title")),
                    Some(p.s("ContextMenuUnverified").into()),
                    status_pill(
                        p.t,
                        Spv::Warning,
                        p.tr("无法确认", "Unverified", "確認不可"),
                    ),
                ));
            }
            Status::OtherCopy => (
                "OtherCopy",
                Spv::Warning,
                p.tr("其他副本", "Other copy", "別コピー"),
            ),
        };
        let err = format!("{pref}ErrorTitle");
        if scope == Scope::DesktopBackground && status == Status::OtherCopy {
            return any(setting_action_row(
                p.t,
                p.s("DesktopMenuTitle"),
                Some(p.s("DesktopMenuOtherCopy").into()),
                status_pill(p.t, pv, pt),
            ));
        }
        let (c_t, err_r) = (self.controller.clone(), err.clone());
        let sw = Switch::new(Sh::from(format!("{id_p}-switch"))).checked(status == Status::Enabled);
        let sw = sw.on_change(move |v, w, cx| {
            run_ctrl_op(&c_t, w, cx, &err, |c, cx| {
                c.sync_context_menu(scope, *v, false, cx)
            });
        });
        // A stale desktop registration needs an explicit repair, not a second
        // switch that cannot safely claim another installation's menu.
        let trail = row(10.0).child(status_pill(p.t, pv, pt)).when(
            !(scope == Scope::DesktopBackground && status == Status::Broken),
            |d| d.child(sw),
        );
        let main = setting_action_row(
            p.t,
            p.s(&format!("{pref}Title")),
            Some(p.s(&format!("{pref}{suf}")).into()),
            trail,
        );
        let needs_rep = matches!(status, Status::Broken | Status::OtherCopy);
        any(col(6.0).child(main).when(needs_rep, |d| {
            let rid = Sh::from(format!("{id_p}-repair"));
            let rep = p.ibtn(
                &self.icons,
                rid,
                Ic::RotateCw,
                cue,
                &format!("{pref}Repair"),
            );
            let rep = rep.click(cx, move |t, w, cx| {
                t.icons
                    .fire(&t.controller, cue, SemanticIconKind::Pulse, cx);
                run_ctrl_op(&t.controller, w, cx, &err_r, |c, cx| {
                    c.sync_context_menu(scope, true, true, cx)
                });
                cx.notify();
            });
            d.child(div().pb(px(4.0)).child(rep))
        }))
    }
}

impl Render for SystemPage {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.icons
            .advance(&self.controller, "console.system", w, cx);
        let (tokens, i18n, s, startup_on, fm, dm, def_dir, upd, has_err) = {
            let c = self.controller.read(cx);
            (
                c.tokens(w),
                c.i18n(),
                c.settings().clone(),
                c.is_startup_enabled(),
                c.context_menu_state(Scope::Directory),
                c.context_menu_state(Scope::DesktopBackground),
                resolve_default_storage_str(c),
                c.desktop_update_state().clone(),
                c.last_error().is_some(),
            )
        };
        let p = PageCtx::new(&tokens, i18n, &self.controller);
        let t = p.t;
        if !self.auto_page && !self.controller.read(cx).pending_collection().is_empty() {
            return page_scroll_shell(
                "console-collect-scroll",
                16.0,
                self.collection_header(p),
                vec![self.collection_card(p, cx)],
            );
        }

        let d_info = col(4.0).grow().ch2(
            txt_m(13.0, t.ink_primary, p.s("DiagnosticsTitle")),
            txt(12.0, t.ink_secondary, p.s("DiagnosticsDescription")),
        );
        let d_info = d_info
            .when(has_err, |d| {
                d.child(txt_m(
                    12.0,
                    t.warning,
                    i18n.format("DiagnosticsInternalErrorNoticeFormat", &["1"]),
                ))
            })
            .opt_child(self.diag_status.clone().map(|st| txt(12.0, t.accent, st)));
        let d_btn = p.ibtn(
            &self.icons,
            "sys-export-diagnostics",
            Ic::Download,
            ICON_EXPORT_DIAG,
            "DiagnosticsExport",
        );
        let d_btn = d_btn.click(cx, |t, w, cx| t.handle_folder(true, w, cx));
        let c_diag = p.sec(
            Ic::CircleAlert,
            p.s("DiagnosticsTitle"),
            row_b(16.0).ch2(d_info, d_btn),
        );

        let c_st = self.controller.clone();
        let st_cb = move |v: &bool, w: &mut Window, cx: &mut App| {
            run_ctrl_op(&c_st, w, cx, "StartupErrorTitle", |c, cx| {
                c.sync_startup_registry(*v, cx)
            });
        };
        let st_row = any(setting_switch_row(
            t,
            "sys-startup-switch",
            p.s("StartupTitle"),
            None,
            startup_on,
            false,
            st_cb,
        ));
        let int_t = p.tr("系统集成", "System integration", "システム統合");
        let c_int = p.card(
            Ic::Settings,
            int_t,
            [
                st_row,
                self.render_menu_row(p, Scope::Directory, fm.status, cx),
                self.render_menu_row(p, Scope::DesktopBackground, dm.status, cx),
                self.render_menu_row(
                    p,
                    Scope::File,
                    self.controller
                        .read(cx)
                        .context_menu_state(Scope::File)
                        .status,
                    cx,
                ),
            ],
        );

        let c_run = p.card(
            Ic::Globe,
            p.tr("语言", "Language", "言語"),
            [p.sel("LanguageLabel", &self.lang_sel, 200.0)],
        );

        let ch_b = p.bs(
            "sys-choose-default-storage",
            Some(Ic::FolderOpen),
            "ChooseFolder",
        );
        let ch_b = ch_b.click(cx, |t, w, cx| t.handle_folder(false, w, cx));
        let rs_b = p
            .bg("sys-reset-default-storage", None, "UseDefaultLocation")
            .click(cx, |t, _, cx| {
                mutate_gs(&t.controller, cx, |g| g.default_storage_directory = None);
            });
        let st_body = col(10.0).ch2(
            readonly_path_box(t, def_dir),
            row(8.0).flex_wrap().ch2(ch_b, rs_b),
        );
        let st_d = Some(p.s("DefaultStorageDirectoryDescription").into());
        let c_store = setting_section_card(
            t,
            Ic::FolderOpen,
            p.s("DefaultStorageDirectoryTitle"),
            None,
            st_d,
            st_body,
        );

        let rep_lbl = if upd.mismatched_apps > 0 {
            i18n.format(
                "DesktopUpdateSyncRepairPathsCountFormat",
                &[&upd.mismatched_apps.to_string()],
            )
        } else {
            p.s("DesktopUpdateSyncRepairPaths")
        };
        let scan_b = p.ibtn(
            &self.icons,
            "sys-scan-desktop-updates",
            Ic::RefreshCw,
            ICON_SCAN_UPDATES,
            "DesktopUpdateSyncScanNow",
        );
        let scan_b = scan_b.click(cx, |t, _, cx| t.run_sync_scan(ICON_SCAN_UPDATES, false, cx));
        let s_btns = row(8.0)
            .flex_wrap()
            .child(scan_b)
            .when(upd.locked_count > 0, |d| {
                let lb = p
                    .ibtn(
                        &self.icons,
                        "sys-resolve-locked-updates",
                        Ic::RefreshCw,
                        ICON_SYNC_LOCKED,
                        "DesktopUpdateSyncResolveLocked",
                    )
                    .primary();
                d.child(lb.click(cx, |t, _, cx| t.run_sync_scan(ICON_SYNC_LOCKED, true, cx)))
            })
            .when(upd.mismatched_apps > 0, |d| {
                let rb = Button::new("sys-repair-app-paths")
                    .secondary()
                    .small()
                    .label(rep_lbl.clone());
                d.child(rb.click(cx, |t, _, cx| t.run_repair_app_paths(cx)))
            });
        let display_sync_status = self
            .sync_status
            .clone()
            .or_else(|| (!upd.status.trim().is_empty()).then(|| upd.status.clone()));
        let s_body = any(col(8.0)
            .pt(px(4.0))
            .child(s_btns)
            .opt_child(display_sync_status.map(|st| txt(12.0, t.ink_secondary, st))));
        let sync_t = p.tr(
            "应用更新自动同步",
            "App update sync",
            "アプリ更新の自動同期",
        );
        let c_sync = p.card_w(
            Ic::RefreshCw,
            sync_t,
            None,
            8.0,
            [p.tog(&s, &TOG_AUTO_SYNC), s_body],
        );

        if self.auto_page {
            let hdr = p.header(
                "NavAuto",
                "选好来源、抽屉和文件类型，先预览，也可以开启自动收纳。",
                "Choose a source, drawer and file types. Preview once or turn on automatic organizing.",
                "整理元、引き出し、種類を選び、プレビューまたは自動整理を利用できます。",
            );
            page_scroll_shell(
                "console-auto-scroll",
                16.0,
                hdr,
                vec![any(self.render_auto(p, cx)), any(c_sync)],
            )
        } else {
            let hdr = p.header(
                "NavSystem",
                "设置启动方式、右键菜单、语言与存储位置。",
                "Choose startup, shell integration, language and storage.",
                "起動、右クリックメニュー、言語、保存先を設定します。",
            );
            let mut rows = vec![];
            if self.controller.read(cx).fresh_install() {
                rows.push(self.welcome_card(p, cx));
            }
            rows.extend([any(c_int), any(c_run), any(c_store), any(c_diag)]);
            page_scroll_shell("console-system-scroll", 16.0, hdr, rows)
        }
    }
}
