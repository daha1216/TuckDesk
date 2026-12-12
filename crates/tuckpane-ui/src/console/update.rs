//! **更新 (Update)** tab — Brand Hero Status Banner Card + `Collapsible` download drawer,
//! Update & Data Protection 3-column micro-card grid, and Release Notes & Backup Recovery card.

use gpui_kit::component::progress::Progress;
use gpui_kit::component::spinner::Spinner;

use crate::console::prelude::*;
use crate::widgets::bento_card;
use std::path::PathBuf;
use tuckpane_core::models::{OrganizerPlacementMode, backup};

const ICON_UPDATE_CHECK: u64 = icon_motion_id("console:update:check");

pub(crate) struct UpdatePage {
    controller: Ctrl,
    icons: IconCueRunner,
    plan: Option<backup::RestorePlan>,
    reading: bool,
    old_items: Vec<(uuid::Uuid, PathBuf, Vec<String>)>,
}
impl UpdatePage {
    pub fn new(controller: Ctrl, _cx: &mut Context<Self>) -> Self {
        Self {
            controller,
            icons: IconCueRunner::new(),
            plan: None,
            reading: false,
            old_items: vec![],
        }
    }
}

impl UpdatePage {
    fn choose_restore(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        spawn_path_picker(
            &self.controller,
            "LayoutSnapshotRestore",
            "StorageFolderPickerError",
            true,
            w,
            cx,
            |page, res, _, cx| {
                let Ok(dir) = res else { return };
                let paths = page.controller.read(cx).paths().clone();
                let current = page.controller.read(cx).state().clone();
                page.reading = true;
                page.plan = None;
                cx.notify();
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { backup::prepare_restore(&paths, &current, &dir) })
                        .await;
                    let _ = this.update(cx, |page, cx| {
                        page.reading = false;
                        match result {
                            Ok(p) => page.plan = Some(p),
                            Err(e) => page
                                .controller
                                .update(cx, |c, cx| c.set_toast(e.to_string(), cx)),
                        }
                        cx.notify();
                    });
                })
                .detach();
            },
        );
    }

    fn find_legacy(&mut self, cx: &mut Context<Self>) {
        let c = self.controller.read(cx);
        let folders = c
            .organizers()
            .iter()
            .filter(|o| o.placement_mode == OrganizerPlacementMode::Dock)
            .filter_map(|o| {
                let path = c.paths().resolve_organizer_storage_path(o).ok()?;
                let children = c
                    .organizers()
                    .iter()
                    .filter(|v| v.container_organizer_id == Some(o.id))
                    .map(|v| v.name.clone())
                    .collect::<Vec<_>>();
                Some((o.id, path, children))
            })
            .collect::<Vec<_>>();
        let missing = c.i18n().get("StorageFolderMissing").to_owned();
        cx.spawn(async move |this, cx| {
            let items = cx
                .background_executor()
                .spawn(async move {
                    folders
                        .into_iter()
                        .map(|(id, dir, mut children)| {
                            match std::fs::read_dir(&dir) {
                                Ok(files) => children.extend(
                                    files
                                        .flatten()
                                        .map(|e| e.file_name().to_string_lossy().into_owned()),
                                ),
                                Err(_) => children.push(missing.clone()),
                            }
                            (id, dir, children)
                        })
                        .collect()
                })
                .await;
            let _ = this.update(cx, |t, cx| {
                t.old_items = items;
                cx.notify();
            });
        })
        .detach();
    }
}
impl Render for UpdatePage {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rm = self
            .icons
            .advance(&self.controller, "console.update", w, cx);
        let c = self.controller.read(cx);
        let (tokens, i18n, u) = (c.tokens(w), c.i18n(), c.update_state().clone());
        let p = PageCtx::new(&tokens, i18n, &self.controller);
        let t = p.t;
        let raw = u.status.trim();
        let (latest, ready) = (i18n.get("UpdateLatest"), i18n.get("UpdateReady"));
        let (checking, dl) = (i18n.get("UpdateChecking"), i18n.get("UpdateDownloading"));
        let busy = u.checking || u.downloading;
        let installer = u
            .asset_name
            .as_deref()
            .is_some_and(|name| !name.to_ascii_lowercase().ends_with(".zip"));
        let can_install = !busy
            && u.prepared.is_none()
            && u.download_url.is_some()
            && u.available_version.is_some()
            && !c.paths().is_test_mode
            && !c.is_state_write_protected();
        let saving = c.backup_busy();
        let blocked = saving || self.reading || busy || c.is_state_write_protected();
        let legacy = c
            .organizers()
            .iter()
            .filter(|o| o.placement_mode == OrganizerPlacementMode::Dock)
            .cloned()
            .collect::<Vec<_>>();
        let pct_v = u.progress.unwrap_or(0.0).clamp(0.0, 100.0);

        let badge = if busy {
            let (ic, lbl) = pick(u.checking, (Ic::Loader, checking), (Ic::Download, dl));
            let ind = pick(
                rm,
                any(icon_px(ic, 12.0, t.accent)),
                any(Spinner::new().xsmall().color(t.accent)),
            );
            inline_pill(t.active_pill, t.accent, ind, lbl)
        } else if let Some(av) = &u.available_version {
            let lbl = format!(
                "{} {}",
                i18n.get("UpdateAvailable"),
                format_version_tag(av, "v0.0.0")
            );
            any(status_pill(t, Spv::Accent, lbl))
        } else if !raw.is_empty() && raw == latest {
            inline_pill(
                t.success_bg,
                t.success,
                any(icon_px(Ic::CircleCheck, 12.0, t.success)),
                latest,
            )
        } else if !raw.is_empty() && raw != ready {
            let v = pick(
                raw == i18n.get("UpdatePreviousSuccess"),
                Spv::Success,
                Spv::Warning,
            );
            any(status_pill(t, v, raw.to_string()))
        } else {
            any(status_pill(t, Spv::Neutral, ready.to_string()))
        };

        let extra_note = (!raw.is_empty()
            && u.available_version.is_some()
            && ![ready, latest, checking, dl].contains(&raw))
        .then(|| raw.to_string());
        let chk_body = semantic_button_content(
            Ic::RefreshCw,
            14.0,
            self.icons.sample(ICON_UPDATE_CHECK),
            p.s("UpdateCheck"),
        );
        let chk_b = if can_install {
            Button::new("update-check-btn").secondary()
        } else {
            Button::new("update-check-btn").primary()
        };
        let chk_b = chk_b
            .disabled(busy || u.prepared.is_some())
            .child(chk_body)
            .click(cx, |t, _, cx| {
                t.icons.fire(
                    &t.controller,
                    ICON_UPDATE_CHECK,
                    SemanticIconKind::Pulse,
                    cx,
                );
                t.controller.update(cx, |c, cx| c.check_for_updates(cx));
                cx.notify();
            });
        let hero_acts = row(8.0)
            .flex_shrink_0()
            .when(!can_install && u.prepared.is_none(), |r| r.child(chk_b))
            .when(u.prepared.is_some(), |r| {
                r.child(
                    Button::new("update-unschedule")
                        .secondary()
                        .small()
                        .label(p.s("Cancel"))
                        .click(cx, |t, _, cx| {
                            t.controller.update(cx, |c, cx| c.cancel_update(cx))
                        }),
                )
            })
            .when(can_install && installer, |r| {
                r.child(
                    Button::new("update-on-exit")
                        .secondary()
                        .small()
                        .label(p.tr("退出时更新", "On exit", "終了時に更新"))
                        .click(cx, |t, _, cx| {
                            t.controller
                                .update(cx, |c, cx| c.start_download_and_install_update(true, cx))
                        }),
                )
            })
            .when(can_install, |r| {
                let ins = Button::new("update-install-btn")
                    .primary()
                    .ic(Ic::Download, 14.0)
                    .label(if installer {
                        p.tr("立即更新", "Install now", "今すぐ更新")
                    } else {
                        p.tr("下载便携包", "Download ZIP", "ZIP を取得")
                    });
                r.child(ins.click(cx, |t, _, cx| {
                    t.controller
                        .update(cx, |c, cx| c.start_download_and_install_update(false, cx));
                }))
            });

        let last_chk = u
            .last_checked
            .as_deref()
            .unwrap_or_else(|| i18n.get("UpdateNeverChecked"));
        let ver_el = txt_m(
            13.0,
            t.ink_secondary,
            format_version_tag(&u.current_version, "v0.0.0"),
        )
        .tab_nums();
        let port = status_pill(
            t,
            Spv::Neutral,
            p.s(pick(
                is_installed_distribution(),
                "UpdateInstalledEdition",
                "UpdatePortableEdition",
            )),
        );
        let title_row = row(8.0)
            .flex_wrap()
            .ch2(txt_sb(16.0, t.ink_primary, p.s("AppTitle")), ver_el)
            .ch2(port, badge);
        let chk_lbl = txt(
            12.0,
            t.ink_secondary,
            i18n.format("UpdateLastCheck", &[last_chk]),
        )
        .tab_nums();
        let chk_row = row(6.0)
            .flex_wrap()
            .ch2(icon_px(Ic::Clock, 12.5, t.ink_muted), chk_lbl);
        let hero_id = col(6.0)
            .grow()
            .ch2(title_row, chk_row)
            .opt_child(extra_note.map(|n| txt(12.0, t.ink_secondary, n)));

        let dl_lbl = pick(u.downloading || raw.is_empty(), dl, raw).to_string();
        let pct_lbl = txt_sb(12.0, t.ink_secondary, format!("{pct_v:.0}%"))
            .min_w(px(40.0))
            .flex()
            .justify_end()
            .tab_nums();
        let dl_r = row(10.0).child(pct_lbl).when(u.downloading, |d| {
            let cb = Button::new("update-cancel-btn")
                .ghost()
                .xsmall()
                .label(p.s("UpdateCancel"));
            d.child(cb.click(cx, |t, _, cx| {
                t.controller.update(cx, |c, cx| c.cancel_update(cx))
            }))
        });
        let dl_l = row(8.0).ch2(
            icon_px(Ic::Download, 13.5, t.accent),
            txt_m(12.5, t.ink_primary, dl_lbl),
        );
        let dl_bar = div().w_full().child(
            Progress::new("update-download-progress")
                .value(pct_v)
                .color(t.accent),
        );
        let dl_body = col(10.0)
            .pt(px(14.0))
            .ch2(card_divider(t), row_b(10.0).w_full().ch2(dl_l, dl_r))
            .child(dl_bar);
        let dl_reveal = collapsible_panel(
            "update-download-reveal",
            u.downloading || u.progress.is_some(),
            dl_body,
        );

        let logo = super::brand_mark(52.0);
        let hero_top = row_b(16.0)
            .w_full()
            .py(px(2.0))
            .ch2(row(14.0).grow().ch2(logo, hero_id), hero_acts);
        let hero_card = bento_card(
            t,
            Option::<Sh>::None,
            Option::<Sh>::None,
            col(0.0).w_full().ch2(hero_top, dl_reveal),
        );

        let mut grid = div().flex().flex_row().gap(px(12.0));
        let card_sh = shadow_box(t.shadow.alpha(pick(t.is_dark, 0.25, 0.04)), 1.0, 4.0);
        let g_items = [
            (Ic::Clock, t.active_pill, t.accent, p.tr("自动静默检查正式版", "Silent release checks", "正式版を毎日自動確認"), p.tr("每天后台检查官方正式版本，仅在此页面温和提示，不打扰日常使用。", "Checks official releases daily in the background and notifies quietly right here.", "公式リリースを毎日静かに確認し、このページでのみ控えめにお知らせします。")),
            (Ic::DatabaseBackup, t.warning_bg, t.warning, p.tr("更新前自动备份配置", "Automatic config backup", "更新前の自動バックアップ"), p.tr("下载前校验本地配置恢复点，备份失败时保留当前版本。", "Saves and backs up your current configuration before applying any update.", "ダウンロード前に現在の設定を保存・バックアップし、安全に移行できます。")),
            (Ic::FolderCheck, t.success_bg, t.success, p.tr("完整保留本地收纳数据", "Local data preserved", "ローカルデータを完全保持"), p.tr("配置恢复会保留现有文件。便携版下载后需解压替换程序。", "Keeps all organizer folders, notes, and to-dos intact, then restarts cleanly.", "整理フォルダやメモ・ToDo をすべて保持したまま更新し、完了後に再起動します。")),
        ];
        for (ic, bg, fg, ttl, desc) in g_items {
            let copy = col(4.0).ch2(
                txt_sb(13.0, t.ink_primary, ttl),
                txt(12.0, t.ink_secondary, desc).line_height(px(17.5)),
            );
            let c = card_col(12.0, t.card, t.border, 8.0)
                .grow()
                .p_(14.0)
                .shadow(vec![card_sh.clone()]);
            grid = grid.child(c.ch2(icon_tile(28.0, 8.0, bg, ic, 14.5, fg), copy));
        }
        let g_hdr = section_header(
            t,
            Ic::ShieldCheck,
            p.tr(
                "更新与数据保障",
                "Update & Data Protection",
                "更新とデータ保護",
            ),
            None,
        );
        let guarantees = col(8.0)
            .ch2(g_hdr, grid)
            .child(txt(11.5, t.ink_muted, p.s("UpdateDescription")).px(px(4.0)));

        let backup_line = u
            .backup_path
            .as_ref()
            .map(|bp| i18n.format("UpdateBackupLocation", &[&bp.to_string_lossy()]));
        let trail = u
            .available_version
            .as_deref()
            .map(|v| any(status_pill(t, Spv::Accent, format_version_tag(v, "v0.0.0"))));
        let notes_main = if !u.release_notes.trim().is_empty() {
            txt(13.0, t.ink_primary, u.release_notes.clone()).line_height(px(21.0))
        } else {
            let hint = p.tr(
                "点击上方「检查更新」获取最新正式版本与完整变更记录",
                "Click \"Check for updates\" above to fetch the latest release and changelog",
                "上の「更新を確認」をクリックすると、最新リリースと変更履歴を取得します",
            );
            let ic = icon_tile(40.0, 12.0, t.sidebar, Ic::FileText, 18.0, t.ink_muted)
                .bd(t.border_subtle);
            col(8.0)
                .center_flex()
                .pad(16.0, 22.0)
                .ch2(ic, txt_m(13.5, t.ink_primary, p.s("UpdateNoNotes")))
                .child(txt(12.0, t.ink_secondary, hint))
        };
        let notes_body = col(12.0)
            .child(notes_main)
            .when_some(backup_line, |d, line| {
                let r = card_row(8.0, t.sidebar, t.border_subtle, 8.0).pad(10.0, 8.0);
                d.ch2(
                    card_divider(t),
                    r.ch2(
                        icon_px(Ic::Archive, 13.5, t.ink_muted),
                        txt(12.0, t.ink_secondary, line).grow(),
                    ),
                )
            });
        let notes = setting_section_card(
            t,
            Ic::FileText,
            p.s("UpdateReleaseNotes"),
            trail,
            None,
            notes_body,
        );

        let hdr = p.header(
            "NavUpdate",
            "管理版本更新、自动检查策略与本地配置备份保障",
            "Manage app releases, automatic update checks, and local configuration backups",
            "アプリの更新確認、自動チェック方針、および設定バックアップを管理します",
        );
        let mut actions = row(8.0).flex_wrap();

        for (key, kind) in [
            ("ConfigBackup", backup::Kind::Settings),
            ("FullBackup", backup::Kind::Full),
        ] {
            actions = actions.child(
                Button::new(key)
                    .secondary()
                    .small()
                    .label(p.s(key))
                    .disabled(blocked)
                    .click(cx, move |t, _, cx| {
                        t.controller.update(cx, |c, cx| c.start_backup(kind, cx))
                    }),
            );
        }
        let browse = Button::new("browse-backups")
            .ghost()
            .small()
            .label(p.tr("打开备份目录", "Open backups", "保存先を開く"))
            .click(cx, |t, _, cx| {
                t.controller.update(cx, |c, cx| {
                    let dir = backup::root(c.paths());
                    if let Err(e) = std::fs::create_dir_all(&dir) {
                        c.set_toast(e.to_string(), cx);
                    } else {
                        let _ = c.launch_item(&dir, cx);
                    }
                })
            });
        let preview = Button::new("choose-restore")
            .ghost()
            .small()
            .label(p.tr("预览及恢复…", "Preview and restore…", "プレビューと復元…"))
            .disabled(blocked)
            .click(cx, Self::choose_restore);
        let help=p.tr("配置变更后每天自动备份一次，保留最近 10 份。完整备份还包含托管文件、便签和待办。映射目录和外部引用只记录位置。",
                     "Keep the last 10 daily changes. Full backups include managed files and documents. Mapped folders and references stay in place.",
                     "自動バックアップは最新 10 件を保持します。完全バックアップでは管理ファイルとメモも保存します。外部データは場所のみを記録します。");
        let mut controls = col(10.0)
            .child(txt(12.0, t.ink_secondary, help))
            .child(actions.ch2(browse, preview));
        if saving || self.reading {
            controls = controls.child(Spinner::new().xsmall().color(t.accent));
        }
        if let Some(plan) = &self.plan {
            let details = format!(
                "{} · {} {} · {} {}",
                plan.root.display(),
                plan.state.organizers.len(),
                p.s("NavOrganizers"),
                p.tr("待补回文件", "Files to restore", "復元ファイル"),
                plan.planned_files()
            );
            controls = controls.child(txt_m(12.5, t.ink_primary, details));
            let warning=p.tr("恢复前会备份当前配置。保留本机现有文件、提醒和中转条目。缺失的映射目录需手动找回。",
                "Current settings will be backed up. Existing files, reminders and station entries stay in place. Reconnect missing mappings manually.",
                "復元前に設定を保存します。既存ファイル、通知、ステーション項目を保持します。リンク先は手動で再接続してください。");
            controls = controls.child(txt(12.0, t.ink_secondary, warning));
            for (key, title, paths, color) in [
                (
                    "missing-linked",
                    p.tr(
                        "缺失目录（含映射），不自动创建",
                        "Missing folders including mappings, left untouched",
                        "未検出のフォルダー（作成しません）",
                    ),
                    &plan.unavailable,
                    t.warning,
                ),
                (
                    "kept-conflicts",
                    p.tr(
                        "冲突，保留当前版本",
                        "Conflicts kept locally",
                        "競合のため現在の内容を保持",
                    ),
                    &plan.conflicts,
                    t.warning,
                ),
                (
                    "missing-owned",
                    p.tr(
                        "仅补回这些缺失项",
                        "Only these missing items will be restored",
                        "以下の不足分のみ復元",
                    ),
                    &plan.missing,
                    t.ink_secondary,
                ),
            ] {
                if paths.is_empty() {
                    continue;
                }
                let list = div().id(key).max_h(px(124.)).overflow_y_scroll().children(
                    paths
                        .iter()
                        .map(|path| txt(12.0, color, path.display().to_string())),
                );
                controls = controls
                    .child(txt_m(12.0, color, format!("{title} ({})", paths.len())))
                    .child(list);
            }
            let label = if plan.full {
                p.tr(
                    "恢复配置并补回缺失文件",
                    "Restore settings and missing files",
                    "設定と不足ファイルを復元",
                )
            } else {
                p.tr(
                    "保留当前副本并恢复配置",
                    "Back up and restore settings",
                    "現在の設定を保存して復元",
                )
            };
            let restore = Button::new("apply-settings")
                .primary()
                .small()
                .label(label)
                .disabled(blocked)
                .click(cx, |t, _, cx| {
                    if let Some(plan) = t.plan.take() {
                        t.controller.update(cx, |c, cx| {
                            if let Err(e) = c.restore_backup(plan, cx) {
                                c.set_toast(e, cx)
                            }
                        });
                    }
                    cx.notify();
                });
            let cancel = Button::new("cancel-restore")
                .ghost()
                .small()
                .label(p.s("Cancel"))
                .click(cx, |t, _, cx| {
                    t.plan = None;
                    cx.notify()
                });
            controls = controls.child(row(8.0).ch2(restore, cancel));
        }
        let exports = p.sec(
            Ic::DatabaseBackup,
            p.tr("备份与恢复", "Backups", "バックアップと復元"),
            controls,
        );
        let mut sections = vec![any(hero_card), any(exports)];

        if !legacy.is_empty() {
            let mut content = col(10.0).child(
                Button::new("find-dock")
                    .secondary()
                    .small()
                    .label(p.tr("预览内容", "Preview contents", "内容を確認"))
                    .click(cx, |t, _, cx| t.find_legacy(cx)),
            );
            for org in legacy {
                let id = org.id;
                let Some((_, dir, names)) = self.old_items.iter().find(|v| v.0 == id) else {
                    continue;
                };
                let dir = dir.clone();
                content = content
                    .child(txt_m(13.0, t.ink_primary, org.name.clone()))
                    .child(txt(12.0, t.ink_secondary, dir.display().to_string()));
                for name in names.iter().take(40) {
                    content = content.child(txt(12.0, t.ink_secondary, name.clone()));
                }
                let restore = Button::new(Sh::from(format!("legacy-restore-{id}")))
                    .secondary()
                    .small()
                    .label(p.s("DrawerRestore"))
                    .disabled(blocked)
                    .click(cx, move |t, _, cx| {
                        t.controller
                            .update(cx, |c, cx| c.restore_legacy_dock(id, cx))
                    });
                let open = Button::new(Sh::from(format!("legacy-open-{id}")))
                    .ghost()
                    .small()
                    .label(p.s("ContextOpenStorage"))
                    .click(cx, move |t, _, cx| {
                        t.controller.update(cx, |c, cx| {
                            let _ = c.launch_item(&dir, cx);
                        })
                    });
                content = content.child(row(8.0).ch2(restore, open));
            }
            sections.push(any(p.sec(Ic::FolderOpen, p.s("DrawerRecover"), content)));
        }
        sections.extend([any(guarantees), any(notes)]);
        page_scroll_shell("console-update-scroll", 18.0, hdr, sections)
    }
}

fn inline_pill(bg: Hsla, fg: Hsla, icon: AnyEl, label: &str) -> AnyEl {
    let p = row(5.0)
        .pill(9.0, 2.5, bg)
        .text_color(fg)
        .ts(11.5)
        .font_weight(FontWeight::MEDIUM);
    any(p.ch2(icon, label.to_string()))
}
