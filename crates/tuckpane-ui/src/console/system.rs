//! **系统 (System)** tab — 6 bento cards:
//! 1. 本地诊断  2. 系统集成  3. 运行与语言  4. 默认存储与目录  5. 应用更新自动同步  6. 自动收纳规则.

use std::path::Path;

use gpui_kit::component::input::Input;
use gpui_kit::component::select::{Select, SelectEvent};
use gpui_kit::component::switch::Switch;
use tuckpane_core::engine::{AutoOrganizePlannedMove, AutoOrganizeRules};
use tuckpane_core::models::{AutoOrganizeRule, AutoOrganizeSource as Src};
use tuckpane_win32::registry::{ContextMenuScope as Scope, ContextMenuStatus as Status};
use uuid::Uuid;

use crate::console::prelude::*;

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
    const SRC_PAIRS: [(&str, Src); 2] = [("AutoOrganizeSourceDesktop", Src::Desktop), ("AutoOrganizeSourceDownloads", Src::Downloads)];
    const AUTO_PRESETS: [(&str, &str); 4] = [("documents", "AutoOrganizePresetDocs"), ("images", "AutoOrganizePresetImages"), ("archives", "AutoOrganizePresetArchives"), ("shortcuts", "AutoOrganizePresetShortcuts")];
}

pub(crate) struct SystemPage {
    controller: Ctrl,
    pub(super) auto_page: bool,
    lang_sel: Sel<AppLanguage>,
    target_sel: Sel<Uuid>,
    source_sel: Sel<Src>,
    ext_in: Inp,
    pat_in: Inp,
    sel_org: Option<Uuid>,
    sel_src: Src,
    diag_status: Option<String>,
    sync_status: Option<String>,
    auto_msg: Option<String>,
    welcome: welcome::Welcome,
    preview: Vec<AutoOrganizePlannedMove>,
    custom_source: Option<std::path::PathBuf>,
    icons: IconCueRunner,
    _subscriptions: Vec<Subscription>,
}

impl SystemPage {
    pub fn new(ctrl: Ctrl, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let c = ctrl.read(cx);
        let (i18n, s, orgs) = (
            c.i18n(),
            c.settings().clone(),
            c.active_organizers()
                .filter(|o| {
                    o.placement_mode != tuckpane_core::models::OrganizerPlacementMode::Station
                })
                .cloned()
                .collect::<Vec<_>>(),
        );

        let lang_sel = new_select(enum_options(i18n, &LANG_PAIRS), Some(&s.language), w, cx);
        let targets: Opts<Uuid> = orgs
            .iter()
            .map(|o| SelectOption::new(o.name.clone(), o.id))
            .collect();
        let init_t = targets.first().map(|o| o.value);
        let target_sel = new_select(targets, init_t.as_ref(), w, cx);
        let rule = init_t
            .and_then(|id| orgs.iter().find(|o| o.id == id))
            .and_then(|o| o.auto_organize_rules.first())
            .cloned();
        let init_src = rule.as_ref().map(|r| r.source).unwrap_or(Src::Desktop);
        let source_sel = new_select(enum_options(i18n, &SRC_PAIRS), Some(&init_src), w, cx);
        let eph: Sh = i18n
            .get("AutoOrganizeExtensionsPlaceholder")
            .to_string()
            .into();
        let pph: Sh = i18n
            .get("AutoOrganizePatternsPlaceholder")
            .to_string()
            .into();
        let ext_in = new_inp(eph, rule.as_ref().map(|r| r.extensions.as_str()), w, cx);
        let pat_in = new_inp(pph, rule.as_ref().map(|r| r.name_patterns.as_str()), w, cx);

        let custom_source = init_t.and_then(|id| {
            ctrl.read(cx)
                .state()
                .extensions
                .custom_sources
                .get(&id)
                .cloned()
        });
        let s2 = sub_select(&lang_sel, w, cx, |t, _, &l, _, cx| {
            t.controller.update(cx, |c, cx| c.set_language(l, cx));
        });
        let s3 = cx.subscribe_in(
            &target_sel,
            w,
            |t, _, ev: &SelectEvent<Opts<Uuid>>, w, cx| {
                let SelectEvent::Confirm(target) = ev;
                t.sel_org = *target;
                t.load_rule(w, cx);
                cx.notify();
            },
        );
        let s4 = sub_select(&source_sel, w, cx, |t, _, &src, _, cx| {
            t.sel_src = src;
            t.custom_source = None;
            cx.notify();
        });
        Self::start_suggestions(&ctrl, cx);
        Self {
            welcome: Default::default(),
            controller: ctrl,
            auto_page: false,
            lang_sel,
            target_sel,
            source_sel,
            ext_in,
            pat_in,
            sel_org: init_t,
            sel_src: init_src,
            diag_status: None,
            sync_status: None,
            auto_msg: None,
            preview: vec![],
            custom_source,
            icons: IconCueRunner::new(),
            _subscriptions: vec![s2, s3, s4],
        }
    }

    pub fn sync_from_controller(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let c = self.controller.read(cx);
        let (i18n, s, orgs) = (
            c.i18n(),
            c.settings().clone(),
            c.active_organizers()
                .filter(|o| {
                    o.placement_mode != tuckpane_core::models::OrganizerPlacementMode::Station
                })
                .cloned()
                .collect::<Vec<_>>(),
        );

        sync_select_items(
            &self.lang_sel,
            enum_options(i18n, &LANG_PAIRS),
            Some(&s.language),
            w,
            cx,
        );
        sync_select_items(
            &self.source_sel,
            enum_options(i18n, &SRC_PAIRS),
            Some(&self.sel_src),
            w,
            cx,
        );
        let targets: Opts<Uuid> = orgs
            .iter()
            .map(|o| SelectOption::new(o.name.clone(), o.id))
            .collect();
        if self
            .sel_org
            .is_none_or(|id| !orgs.iter().any(|o| o.id == id))
        {
            self.sel_org = targets.first().map(|o| o.value);
        }
        sync_select_items(&self.target_sel, targets, self.sel_org.as_ref(), w, cx);
        let eph: Sh = i18n
            .get("AutoOrganizeExtensionsPlaceholder")
            .to_string()
            .into();
        let pph: Sh = i18n
            .get("AutoOrganizePatternsPlaceholder")
            .to_string()
            .into();
        self.ext_in
            .update(cx, |i, cx| i.set_placeholder(eph, w, cx));
        self.pat_in
            .update(cx, |i, cx| i.set_placeholder(pph, w, cx));
        cx.notify();
    }

    sys_specs! {
        fn load_rule(&mut self, w: &mut Window, cx: &mut Context<Self>) {
            let c = self.controller.read(cx);
            let rule = self.sel_org.and_then(|id| c.organizer(id)).and_then(|o| o.auto_organize_rules.first()).cloned();
            let (src, exts, pats) = rule.map_or((Src::Desktop, String::new(), String::new()), |r| (r.source, r.extensions, r.name_patterns));
            self.custom_source=self.sel_org.and_then(|id|c.state().extensions.custom_sources.get(&id).cloned());
            self.sel_src = src;
            set_sel(&self.source_sel, &src, w, cx);
            set_inp(&self.ext_in, exts, w, cx);
            set_inp(&self.pat_in, pats, w, cx);
        }
        fn save_rule(&mut self, cx: &mut Context<Self>) {
            let Some(tid) = self.sel_org else { return };
            let (exts, pats) = (self.ext_in.read(cx).value().trim().to_string(), self.pat_in.read(cx).value().trim().to_string());
            self.preview.clear();
            let (src, i18n, empty) = (if self.custom_source.is_some(){Src::Downloads}else{self.sel_src}, self.controller.read(cx).i18n(), exts.is_empty() && pats.is_empty());
            let ok = self.controller.update(cx, |c, cx| c.update_organizer(tid, |org| {
                if empty { org.auto_organize_rules.clear(); }
                else if let Some(r) = org.auto_organize_rules.first_mut() {
                    (r.enabled, r.source, r.extensions, r.name_patterns) = (true, src, exts.clone(), pats.clone()); }
                else { org.auto_organize_rules.push(AutoOrganizeRule {
                    id: Uuid::new_v4(), enabled: true, source: src, extensions: exts.clone(), name_patterns: pats.clone(), min_age_days: 0 }); }
            }, cx));
            if ok.is_ok() {
                self.controller.update(cx,|c,cx|c.mutate_state(cx,|s|{
                    if let Some(dir)=self.custom_source.clone().filter(|_|!empty){
                        s.extensions.custom_sources.insert(tid,dir);
                    }else{s.extensions.custom_sources.remove(&tid);}
                    if empty {s.extensions.scheduled_drawers.remove(&tid);}
                }));
                self.auto_msg = Some(i18n.get(pick(empty, "AutoOrganizeRuleCleared", "AutoOrganizeRuleSaved")).to_string()); }
            cx.notify();
        }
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
        fn run_auto_op(&mut self, kind: u8, cx: &mut Context<Self>) {
            let i18n = self.controller.read(cx).i18n();
            self.auto_msg = Some(match kind {
                0 => {
                    self.preview = self.controller.update(cx, |c, cx| c.preview_auto_organize(cx));
                    if self.preview.is_empty(){i18n.get("AutoOrganizePreviewEmpty").to_string()}else{
                        format!("{} · {}",i18n.get("AutoOrganizePreview"),self.preview.len())
                    }
                }
                1 => {
                    self.icons.fire(&self.controller, ICON_AUTO_RUN, SemanticIconKind::Nudge, cx);
                    let approved=std::mem::take(&mut self.preview);
                    match self.controller.update(cx, |c, cx| c.organize_selection(&approved,cx)) {
                        Ok(()) => String::new(),
                        Err(e) => e,
                    }
                }
                _ => match self.controller.update(cx, |c, cx| c.undo_auto_organize_detailed(cx)) {
                    Ok(r) => i18n.format(
                        "AutoOrganizeUndoResultFormat",
                        &[&r.restored.to_string(), &r.skipped.to_string(), &r.failed.to_string()],
                    ),
                    Err(e) => e,
                },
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
        let (tokens, i18n, s, startup_on, fm, dm, def_dir, upd, has_undo, has_err, has_orgs) = {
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
                c.has_auto_organize_undo(),
                c.last_error().is_some(),
                c.active_organizers().next().is_some(),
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

        let pl = p.tr("快捷预设", "Quick presets", "クイックプリセット");
        let mut presets = row(6.0)
            .flex_wrap()
            .child(txt_m(12.0, t.ink_secondary, pl).mr(px(4.0)));
        for (pk, lk) in AUTO_PRESETS {
            let b = Button::new(Sh::from(format!("auto-preset-{pk}")))
                .secondary()
                .xsmall()
                .label(p.s(lk));
            presets = presets.child(b.click(cx, move |t, w, cx| {
                let pr = AutoOrganizeRules::create_preset(pk, t.sel_src);
                set_inp(&t.ext_in, pr.extensions, w, cx);
                set_inp(&t.pat_in, pr.name_patterns, w, cx);
                cx.notify();
            }));
        }
        let sv_b = p
            .bp("auto-org-save", None, "AutoOrganizeSaveRule")
            .disabled(!has_orgs)
            .click(cx, |t, _, cx| t.save_rule(cx));
        let pv_b = p
            .bs("auto-org-preview", Some(Ic::Eye), "AutoOrganizePreview")
            .disabled(!has_orgs)
            .click(cx, |t, _, cx| t.run_auto_op(0, cx));
        let rn_b = p
            .ibtn(
                &self.icons,
                "auto-org-run",
                Ic::Play,
                ICON_AUTO_RUN,
                "AutoOrganizeRun",
            )
            .disabled(self.preview.is_empty() || self.controller.read(cx).transfer_active())
            .click(cx, |t, _, cx| t.run_auto_op(1, cx));
        let un_b = p
            .bg("auto-org-undo", Some(Ic::Undo2), "AutoOrganizeUndo")
            .disabled(!has_undo)
            .click(cx, |t, _, cx| t.run_auto_op(2, cx));

        let t_sel = Select::new(&self.target_sel)
            .small()
            .disabled(!has_orgs)
            .placeholder(p.s("ManageEmpty"));
        let s_sel = div().w_(164.0).child(Select::new(&self.source_sel).small());
        let browse = Button::new("auto-source-pick")
            .secondary()
            .small()
            .label(p.tr("选择其他目录", "Choose folder", "他のフォルダー"))
            .click(cx, |t, w, cx| {
                spawn_path_picker(
                    &t.controller,
                    "ChooseFolder",
                    "StorageFolderPickerError",
                    true,
                    w,
                    cx,
                    |pg, res, _, cx| {
                        if let Ok(dir) = res {
                            pg.custom_source = Some(dir);
                            pg.preview.clear();
                            cx.notify();
                        }
                    },
                );
            });
        let mut a_body =
            col(10.0).child(row(8.0).ch2(div().grow().child(t_sel), s_sel).child(browse));
        if let Some(path) = &self.custom_source {
            let clear = Button::new("auto-clear-source")
                .ghost()
                .xsmall()
                .label(p.s("Cancel"))
                .click(cx, |t, _, cx| {
                    t.custom_source = None;
                    t.preview.clear();
                    cx.notify();
                });
            a_body = a_body.child(
                row(6.0).ch2(
                    txt(12.0, t.ink_secondary, path.display().to_string())
                        .grow()
                        .truncate(),
                    clear,
                ),
            );
        }
        if let Some(id) = self.sel_org {
            let c = self.controller.read(cx);
            let on = c.state().extensions.scheduled_drawers.contains(&id);
            let available = c
                .organizer(id)
                .is_some_and(|o| !o.auto_organize_rules.is_empty());
            let ctl = self.controller.clone();
            let label = p.tr("自动收纳到此抽屉", "Organize automatically", "自動整理");
            let hint=p.tr("保存规则后可开启。文件稳定 30 秒后处理，桌面以外仅创建快捷方式。","Save a rule first. Wait 30 seconds for stable files. Outside the desktop, only shortcuts are created.","ルール保存後に有効化。30 秒待ち、デスクトップ以外はショートカットのみ作成します。");
            a_body = a_body.child(setting_switch_row(
                t,
                "auto-run-enabled",
                label,
                Some(hint.into()),
                on,
                !available && !on,
                move |v, _, cx| ctl.update(cx, |c, cx| c.schedule_organizing(id, *v, cx)),
            ));
        }
        for (k, inp) in [
            ("AutoOrganizeExtensionsLabel", &self.ext_in),
            ("AutoOrganizePatternsLabel", &self.pat_in),
        ] {
            a_body = a_body
                .child(col(4.0).ch2(txt(12.0, t.ink_secondary, p.s(k)), Input::new(inp).small()));
        }
        let r_act = row(8.0)
            .flex_wrap()
            .pt(px(2.0))
            .ch2(sv_b, pv_b)
            .ch2(rn_b, un_b);
        let active = self.controller.read(cx).transfer_active();
        let r_act = if active {
            r_act.child(
                p.bs("auto-org-stop", None, "TrayCancelTransfer")
                    .click(cx, |t, _, cx| {
                        t.controller.update(cx, |c, _| c.cancel_transfer(false));
                    }),
            )
        } else {
            r_act
        };
        let message = if active {
            Some(self.controller.read(cx).transfer_label().to_owned())
        } else if self.auto_msg.as_deref() == Some("") {
            self.controller
                .read(cx)
                .transfer_result()
                .map(str::to_owned)
        } else {
            self.auto_msg.clone()
        };
        let mut a_body = a_body
            .ch2(presets, card_divider(t))
            .child(r_act)
            .opt_child(message.map(|m| txt(12.0, t.ink_secondary, m)));
        for (i, item) in self.preview.iter().enumerate() {
            let verb = if item.creates_shortcut {
                p.tr("创建快捷方式", "Link", "リンク")
            } else {
                p.tr("移动", "Move", "移動")
            };
            let name = Path::new(&item.source_path)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            let summary = format!("{name}   →   {} · {verb}", item.target_organizer_name);
            let skip = Button::new(Sh::from(format!("skip-auto-{i}")))
                .ghost()
                .xsmall()
                .label(p.tr("跳过", "Skip", "除外"))
                .click(cx, move |t, _, cx| {
                    if i < t.preview.len() {
                        t.preview.remove(i);
                        t.auto_msg = None;
                        cx.notify();
                    }
                });
            a_body = a_body
                .child(row(6.0).ch2(txt(12.0, t.ink_primary, summary).grow().truncate(), skip));
        }
        let c_auto = p.sec(Ic::Sparkles, p.s("AutoOrganizeTitle"), a_body);

        if self.auto_page {
            let hdr = p.header(
                "NavAuto",
                "按规则收纳桌面文件，并查看最近一次整理记录。",
                "Choose how to organize desktop files and review recent changes.",
                "ルールでデスクトップを整理し、直近の履歴を確認します。",
            );
            page_scroll_shell(
                "console-auto-scroll",
                16.0,
                hdr,
                vec![any(c_auto), any(c_sync)],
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
