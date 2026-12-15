//! A single draft drives the shortcuts, manual filters, preview and save.
use super::*;
use crate::controller::{OrganizeDraft, OrganizePreview};
use gpui_kit::component::input::{Input, InputEvent};
use gpui_kit::component::select::{Select, SelectEvent};
use std::path::PathBuf;
use tuckpane_core::engine::AutoOrganizeRules as Rules;
use tuckpane_core::models::{AutoOrganizeSource as Src, OrganizerPlacementMode as Mode};
use uuid::Uuid;

const PRESETS: [&str; 6] = [
    "documents",
    "images",
    "media",
    "archives",
    "shortcuts",
    "installers",
];
const PAGE_SIZE: usize = 40;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SourceChoice {
    Desktop,
    Downloads,
    Custom,
}

fn sources(lang: AppLanguage, custom: Option<&Path>) -> Opts<SourceChoice> {
    vec![
        SelectOption::new(
            tr(lang, "桌面", "Desktop", "デスクトップ").to_owned(),
            SourceChoice::Desktop,
        ),
        SelectOption::new(
            tr(lang, "下载", "Downloads", "ダウンロード").to_owned(),
            SourceChoice::Downloads,
        ),
        SelectOption::new(
            custom
                .and_then(Path::file_name)
                .map(|v| v.to_string_lossy().into_owned())
                .unwrap_or_else(|| {
                    tr(lang, "其他文件夹…", "Other folder…", "他のフォルダー…").to_owned()
                }),
            SourceChoice::Custom,
        ),
    ]
}

fn targets(ctrl: &Ctrl, cx: &App) -> Opts<Uuid> {
    ctrl.read(cx)
        .active_organizers()
        .filter(|o| o.placement_mode != Mode::Station)
        .map(|o| SelectOption::new(o.name.clone(), o.id))
        .collect()
}

fn preset_extensions(key: &str) -> Vec<String> {
    Rules::parse_extensions(Some(&Rules::create_preset(key, Src::Desktop).extensions))
}

fn toggle_preset(value: &str, key: &str) -> String {
    let mut exts = Rules::parse_extensions(Some(value));
    let preset = preset_extensions(key);
    if preset.iter().all(|e| exts.contains(e)) {
        exts.retain(|e| !preset.contains(e));
    } else {
        for ext in preset {
            if !exts.contains(&ext) {
                exts.push(ext);
            }
        }
    }
    exts.join(", ")
}

fn choice(draft: &OrganizeDraft) -> SourceChoice {
    if draft.custom.is_some() {
        SourceChoice::Custom
    } else if draft.source == Src::Desktop {
        SourceChoice::Desktop
    } else {
        SourceChoice::Downloads
    }
}

pub(super) struct AutoForm {
    target: Sel<Uuid>,
    source: Sel<SourceChoice>,
    drawer: Option<Uuid>,
    source_kind: SourceChoice,
    custom: Option<PathBuf>,
    moving: bool,
    extensions: Inp,
    patterns: Inp,
    advanced: bool,
    preview: Option<(OrganizeDraft, OrganizePreview)>,
    visible: usize,
    generation: u64,
    scanning: bool,
    message: Option<String>,
}

impl AutoForm {
    pub(super) fn new(
        ctrl: &Ctrl,
        w: &mut Window,
        cx: &mut Context<SystemPage>,
        subs: &mut Vec<Subscription>,
    ) -> Self {
        let options = targets(ctrl, cx);
        let drawer = options.first().map(|o| o.value);
        let c = ctrl.read(cx);
        let i18n = c.i18n();
        let initial = c.load_organize_draft(drawer.unwrap_or_default());
        let source_kind = choice(&initial);
        let source = new_select(
            sources(c.language(), initial.custom.as_deref()),
            Some(&source_kind),
            w,
            cx,
        );
        let target = new_select(options, drawer.as_ref(), w, cx);
        let extensions = new_inp(
            i18n.get("AutoOrganizeExtensionsPlaceholder")
                .to_owned()
                .into(),
            Some(&initial.extensions),
            w,
            cx,
        );
        let patterns = new_inp(
            i18n.get("AutoOrganizePatternsPlaceholder")
                .to_owned()
                .into(),
            Some(&initial.patterns),
            w,
            cx,
        );
        subs.push(
            cx.subscribe_in(&target, w, |p, _, ev: &SelectEvent<Opts<Uuid>>, w, cx| {
                let SelectEvent::Confirm(id) = ev;
                if *id != p.auto.drawer {
                    p.auto.load(&p.controller, *id, w, cx);
                    cx.notify();
                }
            }),
        );
        subs.push(sub_select(&source, w, cx, |p, _, &src, w, cx| {
            if src == SourceChoice::Custom {
                // A cancelled picker keeps the previous label and policy.
                set_sel(&p.auto.source, &p.auto.source_kind, w, cx);
                p.choose_source(w, cx);
            } else {
                p.auto.select_source(&p.controller, src, None, w, cx);
            }
        }));
        for input in [&extensions, &patterns] {
            subs.push(cx.subscribe_in(input, w, |p, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    p.auto.invalidate();
                    cx.notify();
                }
            }));
        }
        Self {
            target,
            source,
            drawer,
            source_kind,
            custom: initial.custom,
            moving: initial.move_originals,
            extensions,
            patterns,
            advanced: !initial.patterns.is_empty(),
            preview: None,
            visible: PAGE_SIZE,
            generation: 0,
            scanning: false,
            message: None,
        }
    }

    fn invalidate(&mut self) {
        self.preview = None;
        self.visible = PAGE_SIZE;
        self.scanning = false;
        self.generation = self.generation.wrapping_add(1);
        self.message = None;
    }

    fn draft(&self, cx: &App) -> Option<OrganizeDraft> {
        Some(OrganizeDraft {
            drawer: self.drawer?,
            source: if self.source_kind == SourceChoice::Desktop {
                Src::Desktop
            } else {
                Src::Downloads
            },
            custom: self.custom.clone(),
            move_originals: self.moving,
            extensions: self.extensions.read(cx).value().trim().to_owned(),
            patterns: self.patterns.read(cx).value().trim().to_owned(),
        })
    }

    fn load(
        &mut self,
        ctrl: &Ctrl,
        id: Option<Uuid>,
        w: &mut Window,
        cx: &mut Context<SystemPage>,
    ) {
        self.invalidate();
        self.drawer = id;
        let draft = ctrl.read(cx).load_organize_draft(id.unwrap_or_default());
        self.source_kind = choice(&draft);
        self.custom = draft.custom;
        self.moving = draft.move_originals;
        self.advanced = !draft.patterns.is_empty();
        sync_select_items(
            &self.source,
            sources(ctrl.read(cx).language(), self.custom.as_deref()),
            Some(&self.source_kind),
            w,
            cx,
        );
        set_inp(&self.extensions, draft.extensions, w, cx);
        set_inp(&self.patterns, draft.patterns, w, cx);
    }

    fn select_source(
        &mut self,
        ctrl: &Ctrl,
        kind: SourceChoice,
        path: Option<PathBuf>,
        w: &mut Window,
        cx: &mut Context<SystemPage>,
    ) {
        if self.source_kind == kind && self.custom == path {
            return;
        }
        let saved = ctrl
            .read(cx)
            .load_organize_draft(self.drawer.unwrap_or_default());
        self.moving = if choice(&saved) == kind && saved.custom == path {
            saved.move_originals
        } else {
            kind == SourceChoice::Desktop
        };
        self.source_kind = kind;
        self.custom = path;
        self.invalidate();
        sync_select_items(
            &self.source,
            sources(ctrl.read(cx).language(), self.custom.as_deref()),
            Some(&kind),
            w,
            cx,
        );
        cx.notify();
    }

    pub(super) fn sync(&mut self, ctrl: &Ctrl, w: &mut Window, cx: &mut Context<SystemPage>) {
        let opts = targets(ctrl, cx);
        if self
            .drawer
            .is_none_or(|id| !opts.iter().any(|o| o.value == id))
        {
            self.load(ctrl, opts.first().map(|o| o.value), w, cx);
        }
        sync_select_items(&self.target, opts, self.drawer.as_ref(), w, cx);
        let i18n = ctrl.read(cx).i18n();
        sync_select_items(
            &self.source,
            sources(i18n.language(), self.custom.as_deref()),
            Some(&self.source_kind),
            w,
            cx,
        );
        for (input, key) in [
            (&self.extensions, "AutoOrganizeExtensionsPlaceholder"),
            (&self.patterns, "AutoOrganizePatternsPlaceholder"),
        ] {
            input.update(cx, |i, cx| {
                i.set_placeholder(Sh::from(i18n.get(key).to_owned()), w, cx)
            });
        }
    }
}

impl SystemPage {
    pub(in crate::console) fn transfer_changed(&mut self, cx: &mut Context<Self>) {
        if self.auto_page {
            self.auto.invalidate();
            self.auto.message = Some(String::new());
        }
        cx.notify();
    }

    fn set_move_preference(&mut self, value: bool, cx: &mut Context<Self>) {
        self.auto.moving = value;
        self.auto.invalidate();
        cx.notify();
    }

    fn choose_source(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let drawer = self.auto.drawer;
        spawn_path_picker(
            &self.controller,
            "ChooseFolder",
            "StorageFolderPickerError",
            true,
            w,
            cx,
            move |p, res, w, cx| {
                if let Ok(dir) = res
                    && p.auto.drawer == drawer
                {
                    p.auto
                        .select_source(&p.controller, SourceChoice::Custom, Some(dir), w, cx);
                }
            },
        );
    }

    fn save_auto(&mut self, enable: Option<bool>, w: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.auto.draft(cx) else {
            return;
        };
        let c = self.controller.read(cx);
        let current = c
            .state()
            .extensions
            .scheduled_drawers
            .contains(&draft.drawer);
        let i18n = c.i18n();
        let clear = enable.is_none() && draft.empty();
        let result = self.controller.update(cx, |c, cx| {
            if enable == Some(false) || clear {
                c.stop_organizing(draft.drawer, clear, cx)
            } else {
                c.save_organize_draft(&draft, enable.unwrap_or(current), cx)
            }
        });
        self.auto.invalidate();
        self.auto.message = Some(match result {
            Ok(()) if clear => {
                self.auto.load(&self.controller, Some(draft.drawer), w, cx);
                i18n.get("AutoOrganizeRuleCleared").into()
            }
            Ok(()) if enable == Some(true) => tr(
                i18n.language(),
                "规则已保存，自动收纳已开启。",
                "Rule saved. Automatic organizing is on.",
                "ルールを保存し、自動整理を有効にしました。",
            )
            .into(),
            Ok(()) if enable == Some(false) => tr(
                i18n.language(),
                "已暂停自动收纳，保留原规则。",
                "Automatic organizing paused. Rule kept.",
                "ルールを保持して自動整理を停止しました。",
            )
            .into(),
            Ok(()) => i18n.get("AutoOrganizeRuleSaved").into(),
            Err(e) => e,
        });
        cx.notify();
    }

    fn preview_auto(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.auto.draft(cx) else {
            return;
        };
        self.auto.invalidate();
        let generation = self.auto.generation;
        let job = self.controller.read(cx).draft_scan(draft.clone());
        self.auto.scanning = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { job.run() })
                .await;
            let _ = this.update(cx, |p, cx| {
                if p.auto.generation != generation {
                    return;
                }
                p.auto.scanning = false;
                if p.auto.draft(cx).as_ref() == Some(&draft) {
                    match result {
                        Ok(preview) => p.auto.preview = Some((draft, preview)),
                        Err(e) => p.auto.message = Some(e),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn run_auto(&mut self, cx: &mut Context<Self>) {
        let Some((approved, preview)) = self.auto.preview.take() else {
            return;
        };
        if self.auto.draft(cx).as_ref() != Some(&approved) {
            self.auto.invalidate();
            cx.notify();
            return;
        }
        self.icons
            .fire(&self.controller, ICON_AUTO_RUN, SemanticIconKind::Nudge, cx);
        self.auto.message = Some(
            self.controller
                .update(cx, |c, cx| {
                    c.organize_from_preview(approved, preview.items, cx)
                })
                .err()
                .unwrap_or_default(),
        );
        cx.notify();
    }

    fn undo_auto(&mut self, cx: &mut Context<Self>) {
        self.auto.invalidate();
        let i18n = self.controller.read(cx).i18n();
        self.auto.message = Some(
            match self
                .controller
                .update(cx, |c, cx| c.undo_auto_organize_detailed(cx))
            {
                Ok(r) => i18n.format(
                    "AutoOrganizeUndoResultFormat",
                    &[
                        &r.restored.to_string(),
                        &r.skipped.to_string(),
                        &r.failed.to_string(),
                    ],
                ),
                Err(e) => e,
            },
        );
        cx.notify();
    }

    pub(super) fn render_auto(&self, p: PageCtx<'_>, cx: &mut Context<Self>) -> Div {
        let t = p.t;
        let c = self.controller.read(cx);
        let Some(draft) = self
            .auto
            .draft(cx)
            .filter(|d| c.organizer(d.drawer).is_some())
        else {
            return p.sec(
                Ic::Sparkles,
                p.s("AutoOrganizeTitle"),
                txt(
                    13.,
                    t.ink_secondary,
                    p.tr(
                        "先在「抽屉与中转站」里新建一个抽屉。",
                        "Create a drawer in Drawers and Station first.",
                        "先に引き出しを作成してください。",
                    ),
                ),
            );
        };
        let active = c.transfer_active();
        let on = c
            .state()
            .extensions
            .scheduled_drawers
            .contains(&draft.drawer);
        let rule_count = c
            .organizer(draft.drawer)
            .map_or(0, |org| org.auto_organize_rules.len());
        let dirty = draft != c.load_organize_draft(draft.drawer);
        let clear = draft.empty() && rule_count == 1;
        let has_undo = c.has_auto_organize_undo();
        let hint = if on && dirty {
            p.tr(
                "更改尚未保存，后台仍按原规则收纳。",
                "Save changes to update the active rule.",
                "保存するまで以前のルールが適用されます。",
            )
        } else if on {
            p.tr(
                "文件保持稳定 30 秒后自动处理。",
                "Files are organized after 30 seconds without changes.",
                "ファイルの変更が 30 秒間ない場合に整理します。",
            )
        } else {
            p.tr(
                "开启时保存规则，文件稳定 30 秒后自动处理。",
                "Turn on to save and organize files after 30 seconds without changes.",
                "オンにすると保存し、変更が 30 秒間ないファイルを整理します。",
            )
        };
        let state = if dirty {
            status_pill(t, Spv::Warning, p.tr("待保存", "Unsaved", "未保存"))
        } else if on {
            status_pill(t, Spv::Success, p.tr("已开启", "On", "有効"))
        } else {
            status_pill(t, Spv::Neutral, p.tr("未开启", "Off", "無効"))
        };
        let select_src = col(5.)
            .grow()
            .child(txt_m(
                13.,
                t.ink_primary,
                p.tr("来源文件夹", "From", "整理元"),
            ))
            .child(Select::new(&self.auto.source).small());
        let select_dst = col(5.)
            .grow()
            .child(txt_m(
                13.,
                t.ink_primary,
                p.tr("收纳到", "To drawer", "整理先"),
            ))
            .child(Select::new(&self.auto.target).small());
        let mut body = col(12.).child(row(14.).w_full().ch2(select_src, select_dst));
        if let Some(path) = &draft.custom {
            let choose = Button::new("auto-source-pick")
                .secondary()
                .xsmall()
                .label(p.tr("更换文件夹", "Change folder", "変更"))
                .click(cx, |page, w, cx| page.choose_source(w, cx));
            body = body.child(
                row(8.).ch2(
                    txt(12., t.ink_secondary, path.display().to_string())
                        .grow()
                        .truncate(),
                    choose,
                ),
            );
        }

        let advanced = Button::new("auto-advanced")
            .ghost()
            .xsmall()
            .label(if self.auto.advanced {
                p.tr("收起高级设置", "Hide advanced", "詳細設定を閉じる")
            } else {
                p.tr("高级设置", "Advanced", "詳細設定")
            })
            .click(cx, |page, _, cx| {
                page.auto.advanced = !page.auto.advanced;
                cx.notify();
            });
        let mut types = row(6.).flex_wrap();
        let exts = Rules::parse_extensions(Some(&draft.extensions));
        let mut custom_exts = exts.clone();
        for key in PRESETS {
            let group = preset_extensions(key);
            let full = group.iter().all(|e| exts.contains(e));
            if full {
                custom_exts.retain(|ext| !group.contains(ext));
            }
            let button = Button::new(Sh::from(format!("auto-preset-{key}")))
                .small()
                .label(welcome::name(p.lang, key));
            let button = if full {
                button.primary()
            } else {
                button.secondary()
            };
            types = types.child(button.click(cx, move |page, w, cx| {
                let value = toggle_preset(&page.auto.extensions.read(cx).value(), key);
                set_inp(&page.auto.extensions, value, w, cx);
                page.auto.invalidate();
                cx.notify();
            }));
        }
        let mut filters = col(7.).ch2(
            row_b(8.).ch2(
                txt_m(
                    13.,
                    t.ink_primary,
                    p.tr(
                        "文件类型（可多选）",
                        "File types · Select one or more",
                        "ファイルの種類（複数可）",
                    ),
                ),
                advanced,
            ),
            types,
        );
        if self.auto.advanced {
            for (k, input) in [
                ("AutoOrganizeExtensionsLabel", &self.auto.extensions),
                ("AutoOrganizePatternsLabel", &self.auto.patterns),
            ] {
                filters = filters.child(
                    col(4.).ch2(txt(12., t.ink_secondary, p.s(k)), Input::new(input).small()),
                );
            }
            filters = filters.child(txt(
                12.,
                t.ink_secondary,
                p.tr(
                    "扩展名或文件名满足任一项即可。* 代表任意长度的文字，? 代表一个字符。",
                    "Either filter can match. * matches any text and ? matches one character.",
                    "拡張子またはファイル名で一致します。* は任意の文字列、? は 1 文字です。",
                ),
            ));
        } else if !draft.patterns.is_empty() || !custom_exts.is_empty() {
            filters = filters.child(txt(
                12.,
                t.ink_secondary,
                p.tr(
                    "已设置自定义条件，可在高级设置中查看。",
                    "View custom filters in Advanced.",
                    "詳細設定でカスタム条件を確認できます。",
                ),
            ));
        }
        body = body.ch2(filters, card_divider(t));

        let move_hint = if draft.move_originals {
            p.tr(
                "普通文件移入抽屉，原位置不再保留。程序和安装包只建快捷方式。",
                "Move files out of the source. Apps and installers stay in place with shortcuts.",
                "元の場所から移動します。アプリとインストーラーはショートカットのみ作成します。",
            )
        } else {
            p.tr(
                "只在抽屉里创建快捷方式，原文件保留在原位置。",
                "Create shortcuts in the drawer and keep originals in place.",
                "元の場所にファイルを残し、ショートカットのみ作成します。",
            )
        };
        let move_switch = setting_switch_row(
            t,
            "auto-move-originals",
            p.tr("移动原文件", "Move original files", "元のファイルを移動"),
            Some(move_hint.into()),
            draft.move_originals,
            active,
            cx.listener(|page, v: &bool, _, cx| page.set_move_preference(*v, cx)),
        );
        let scheduled = setting_switch_row(
            t,
            "auto-run-enabled",
            p.tr("自动收纳到此抽屉", "Organize automatically", "自動整理"),
            Some(hint.into()),
            on,
            active || (!on && draft.empty()),
            cx.listener(|page, v: &bool, w, cx| page.save_auto(Some(*v), w, cx)),
        );
        body = body
            .child(col(3.).ch2(move_switch, scheduled))
            .child(card_divider(t));

        let save = if clear {
            Button::new("auto-org-save").secondary().small().label(p.tr(
                "清除规则",
                "Clear rule",
                "ルールを消去",
            ))
        } else {
            p.bp("auto-org-save", None, "AutoOrganizeSaveRule")
        };
        let save = save
            .disabled(active || (!clear && draft.empty()) || !dirty)
            .click(cx, |page, w, cx| page.save_auto(None, w, cx));
        let preview = self
            .auto
            .preview
            .as_ref()
            .filter(|(d, _)| d == &draft)
            .map(|(_, p)| p);
        let inspect = p
            .bs("auto-org-preview", Some(Ic::Eye), "AutoOrganizePreview")
            .disabled(active || draft.empty() || self.auto.scanning)
            .click(cx, |page, _, cx| page.preview_auto(cx));
        let mut actions = row(8.).flex_wrap().ch2(save, inspect);
        if preview.is_some_and(|v| !v.items.is_empty()) && !active {
            actions = actions.child(
                p.ibtn(
                    &self.icons,
                    "auto-org-run",
                    Ic::Play,
                    ICON_AUTO_RUN,
                    "AutoOrganizeRun",
                )
                .click(cx, |page, _, cx| page.run_auto(cx)),
            );
        }
        if has_undo {
            actions = actions.child(
                p.bg("auto-org-undo", Some(Ic::Undo2), "AutoOrganizeUndo")
                    .click(cx, |page, _, cx| page.undo_auto(cx)),
            );
        }
        if active {
            actions = actions.child(
                p.bs("auto-org-stop", None, "TrayCancelTransfer")
                    .click(cx, |page, _, cx| {
                        page.controller.update(cx, |c, _| c.cancel_transfer(false))
                    }),
            );
        }
        let message = if active {
            Some(self.controller.read(cx).transfer_label().to_owned())
        } else if self.auto.scanning {
            Some(p.tr("正在预览…", "Scanning…", "確認中…").to_owned())
        } else if self.auto.message.as_deref() == Some("") {
            self.controller
                .read(cx)
                .transfer_result()
                .map(str::to_owned)
        } else {
            self.auto.message.clone()
        };
        body = body
            .child(actions)
            .opt_child(message.map(|v| txt(12., t.ink_secondary, v)));
        if let Some(preview) = preview {
            let count = preview.items.len();
            let links = preview
                .items
                .iter()
                .filter(|i| i.plan.creates_shortcut)
                .count();
            let summary = if count == 0 {
                p.s("AutoOrganizePreviewEmpty")
            } else {
                format!(
                    "{} {}   ·   {} {}",
                    p.tr("将移动", "Move", "移動"),
                    count - links,
                    p.tr("将创建快捷方式", "Shortcuts", "ショートカット"),
                    links
                )
            };
            body = body.child(txt_m(13., t.ink_primary, summary));
            if preview.conflicts > 0 {
                body = body.child(txt(
                    12.,
                    t.ink_secondary,
                    format!(
                        "{} {}",
                        p.tr(
                            "同时匹配多个抽屉，已跳过",
                            "Skipped due to conflicting rules",
                            "複数のルールに一致し除外"
                        ),
                        preview.conflicts
                    ),
                ));
            }
            if preview.unavailable > 0 {
                body = body.child(txt(
                    12.,
                    t.ink_secondary,
                    format!(
                        "{} {}",
                        p.tr(
                            "文件正在使用或无法访问，已跳过",
                            "In use or unavailable",
                            "使用中またはアクセス不可"
                        ),
                        preview.unavailable
                    ),
                ));
            }
            for (i, item) in preview.items.iter().take(self.auto.visible).enumerate() {
                let item = &item.plan;
                let verb = if item.creates_shortcut {
                    p.tr("创建快捷方式", "Shortcut", "リンク")
                } else {
                    p.tr("移动", "Move", "移動")
                };
                let name = Path::new(&item.source_path)
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy();
                let skip = Button::new(Sh::from(format!("skip-auto-{i}")))
                    .ghost()
                    .xsmall()
                    .disabled(active)
                    .label(p.tr("本次跳过", "Skip once", "今回除外"))
                    .click(cx, move |page, _, cx| {
                        if let Some((_, plan)) = &mut page.auto.preview
                            && i < plan.items.len()
                        {
                            plan.items.remove(i);
                            cx.notify();
                        }
                    });
                body = body.child(
                    row(8.)
                        .ch2(
                            txt(
                                12.,
                                t.ink_primary,
                                format!("{name}   →   {}", item.target_organizer_name),
                            )
                            .grow()
                            .truncate(),
                            txt_m(12., t.ink_secondary, verb),
                        )
                        .child(skip),
                );
            }
            if self.auto.visible < count {
                body = body.child(
                    Button::new("auto-preview-more")
                        .ghost()
                        .small()
                        .label(p.tr("显示更多", "Show more", "さらに表示"))
                        .click(cx, |page, _, cx| {
                            page.auto.visible += PAGE_SIZE;
                            cx.notify();
                        }),
                );
            }
        }
        setting_section_card(
            t,
            Ic::Sparkles,
            p.s("AutoOrganizeTitle"),
            Some(any(state)),
            None,
            body,
        )
    }
}

// Only the isolated demo calls this. Use the same form and handlers as the settings page.
impl crate::console::ConsoleWindowView {
    #[doc(hidden)]
    pub fn qa_auto(&self, step: &str, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let c = self.controller.read(cx);
        if !c.paths().is_test_mode || std::env::var_os("TUCKDESK_PROBE_AUTO").is_none() {
            return false;
        }
        let Some(root) = c.paths().desktop_root.parent().map(Path::to_owned) else {
            return false;
        };
        self.system_page.update(cx, |p, cx| {
            if !p.auto_page {
                return false;
            }
            match step {
                "filters" => {
                    p.auto
                        .select_source(&p.controller, SourceChoice::Downloads, None, w, cx);
                    let value = toggle_preset(&toggle_preset("", "documents"), "images");
                    set_inp(
                        &p.auto.extensions,
                        toggle_preset(&value, "installers"),
                        w,
                        cx,
                    );
                    cx.notify();
                    !p.auto.moving
                }
                "preview" => {
                    p.preview_auto(cx);
                    true
                }
                "ready" => p.auto.preview.as_ref().is_some_and(|(_, preview)| {
                    preview.items.len() == 3
                        && preview.items.iter().all(|v| v.plan.creates_shortcut)
                }),
                "run" => {
                    p.run_auto(cx);
                    true
                }
                "undo" => {
                    p.undo_auto(cx);
                    true
                }
                "custom" => {
                    p.auto.select_source(
                        &p.controller,
                        SourceChoice::Custom,
                        Some(root.join("待归档")),
                        w,
                        cx,
                    );
                    let was_safe = !p.auto.moving;
                    p.set_move_preference(true, cx);
                    p.auto.advanced = true;
                    was_safe
                }
                "start" | "stop" => {
                    p.auto.advanced = false;
                    let on = step == "start";
                    p.save_auto(Some(on), w, cx);
                    p.auto.drawer.is_some_and(|id| {
                        p.controller
                            .read(cx)
                            .state()
                            .extensions
                            .scheduled_drawers
                            .contains(&id)
                            == on
                    })
                }
                _ => false,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preset_toggles_merge_and_remove_without_losing_custom_extensions() {
        let docs = toggle_preset(".log，PDF", "documents");
        let both = toggle_preset(&docs, "images");
        assert_eq!(both.matches(".pdf").count(), 1);
        assert!(both.contains(".jpg"));
        assert_eq!(
            toggle_preset(&toggle_preset(&both, "documents"), "images"),
            ".log"
        );
    }
}
