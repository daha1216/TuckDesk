//! Prepare the same source, filters and transfer policy for preview, one-off
//! runs and the background scheduler. Never look up real downloads in a fixture.
use super::*;
#[cfg(test)]
mod tests;
use crate::console::tr;
use tuckpane_core::models::{AutoOrganizeRule, OrganizeTransfer};

type Source = AutoOrganizeSource;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OrganizeDraft {
    pub drawer: Uuid,
    pub source: Source,
    pub custom: Option<PathBuf>,
    pub extensions: String,
    pub patterns: String,
    pub move_originals: bool,
}

fn source_path(paths: &AppPaths, source: Source, custom: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = custom {
        return Some(normalize_path(dir));
    }
    if source == Source::Desktop {
        return Some(paths.desktop_root.clone());
    }
    if paths.is_test_mode {
        return Some(paths.desktop_root.parent()?.join("Downloads"));
    }
    dirs::download_dir()
}

fn moves_originals(
    state: &AppStateV2,
    id: Uuid,
    source: Source,
    custom: Option<&Path>,
    dir: &Path,
) -> bool {
    let desktop = custom.is_none() && source == Source::Desktop;
    state
        .extensions
        .organize_transfers
        .get(&id)
        .filter(|pref| normalize_lookup_key(&pref.source_directory) == normalize_lookup_key(dir))
        .map_or(desktop, |pref| pref.move_originals)
}

impl OrganizeDraft {
    pub(crate) fn load(paths: &AppPaths, state: &AppStateV2, drawer: Uuid) -> Self {
        let rule = state
            .organizers
            .iter()
            .find(|o| o.id == drawer)
            .and_then(|o| o.auto_organize_rules.first());
        let custom = state.extensions.custom_sources.get(&drawer).cloned();
        let source = if custom.is_some() {
            Source::Downloads
        } else {
            rule.map_or(Source::Desktop, |r| r.source)
        };
        let move_originals = source_path(paths, source, custom.as_deref())
            .is_some_and(|dir| moves_originals(state, drawer, source, custom.as_deref(), &dir));
        Self {
            drawer,
            source,
            custom,
            move_originals,
            extensions: rule.map(|r| r.extensions.clone()).unwrap_or_default(),
            patterns: rule.map(|r| r.name_patterns.clone()).unwrap_or_default(),
        }
    }

    pub(crate) fn empty(&self) -> bool {
        self.extensions.trim().is_empty() && self.patterns.trim().is_empty()
    }

    fn validate(&self, paths: &AppPaths, state: &AppStateV2, lang: AppLanguage) -> Res<PathBuf> {
        let Some(org) = state.organizers.iter().find(|o| {
            o.id == self.drawer
                && o.placement_mode != Pm::Station
                && state.is_active_organizer(o.id)
        }) else {
            return Err(tr(
                lang,
                "请先选择抽屉。",
                "Choose a drawer first.",
                "引き出しを選択してください。",
            )
            .into());
        };
        if AutoOrganizeRules::parse_extensions(Some(&self.extensions)).is_empty()
            && AutoOrganizeRules::parse_patterns(Some(&self.patterns)).is_empty()
        {
            return Err(tr(
                lang,
                "请先选择文件类型，或在高级设置中填写筛选条件。",
                "Choose a file type or add a custom filter.",
                "ファイルの種類または詳細条件を選択してください。",
            )
            .into());
        }
        let src = source_path(paths, self.source, self.custom.as_deref())
            .ok_or_else(|| unavailable(lang))?;
        let target = paths
            .resolve_organizer_storage_path(org)
            .map_err(|_| unavailable(lang))?;
        let (from, to) = checked_pair(paths, &src, &target, lang)?;
        if creates_loop(paths, state, self.drawer, &from, &to) {
            return Err(tr(
                lang,
                "这些抽屉会把文件来回收纳，请换一个来源文件夹。",
                "This would create a loop between drawers. Choose a different source.",
                "循環が発生するため別の整理元を選択してください。",
            )
            .into());
        }
        Ok(src)
    }

    // The compatibility rule and its sidecar preferences are a single edit.
    // Keep the IDs, age constraint and additional rules from older versions.
    fn apply(&self, state: &mut AppStateV2, source_dir: PathBuf, scheduled: bool) {
        let id = self.drawer;
        let Some(org) = state.organizers.iter_mut().find(|o| o.id == id) else {
            return;
        };
        if org.auto_organize_rules.is_empty() {
            org.auto_organize_rules.push(AutoOrganizeRule::default());
        }
        let rule = &mut org.auto_organize_rules[0];
        rule.enabled = true;
        rule.source = if self.custom.is_some() {
            Source::Downloads
        } else {
            self.source
        };
        rule.extensions = self.extensions.trim().to_owned();
        rule.name_patterns = self.patterns.trim().to_owned();
        let ext = &mut state.extensions;
        if let Some(custom) = &self.custom {
            ext.custom_sources.insert(id, custom.clone());
        } else {
            ext.custom_sources.remove(&id);
        }
        if self.move_originals != (rule.source == Source::Desktop) {
            ext.organize_transfers.insert(
                id,
                OrganizeTransfer {
                    source_directory: source_dir,
                    move_originals: self.move_originals,
                },
            );
        } else {
            ext.organize_transfers.remove(&id);
        }
        if scheduled {
            ext.scheduled_drawers.insert(id);
        } else {
            ext.scheduled_drawers.remove(&id);
        }
    }
}

// Mapped drawers can be outside the app's managed storage. Do not let a
// chain of active rules move files back to their original folder.
fn creates_loop(
    paths: &AppPaths,
    state: &AppStateV2,
    drawer: Uuid,
    from: &Path,
    to: &Path,
) -> bool {
    let origin = normalize_lookup_key(from);
    let mut queue = vec![normalize_lookup_key(to)];
    let mut visited = HashSet::new();
    while let Some(next) = queue.pop() {
        if next == origin {
            return true;
        }
        if !visited.insert(next.clone()) {
            continue;
        }
        for org in &state.organizers {
            if org.id == drawer
                || org.placement_mode == Pm::Station
                || !state.extensions.scheduled_drawers.contains(&org.id)
                || !state.is_active_organizer(org.id)
            {
                continue;
            }
            let custom = state
                .extensions
                .custom_sources
                .get(&org.id)
                .map(PathBuf::as_path);
            let matches = org
                .auto_organize_rules
                .iter()
                .filter(|r| r.enabled)
                .filter_map(|r| source_path(paths, r.source, custom))
                .any(|p| {
                    p.canonicalize()
                        .is_ok_and(|dir| normalize_lookup_key(&dir) == next)
                });
            if matches
                && let Ok(dest) = paths.resolve_organizer_storage_path(org)
                && let Ok(dest) = dest.canonicalize()
            {
                queue.push(normalize_lookup_key(&dest));
            }
        }
    }
    false
}

fn unavailable(lang: AppLanguage) -> String {
    tr(
        lang,
        "无法访问来源或抽屉目录，请检查路径和权限。",
        "Check the source and drawer paths and permissions.",
        "整理元と引き出しのパスやアクセス権を確認してください。",
    )
    .into()
}

fn checked_pair(
    paths: &AppPaths,
    src: &Path,
    target: &Path,
    lang: AppLanguage,
) -> Res<(PathBuf, PathBuf)> {
    let checked = |p: &Path| -> Res<PathBuf> {
        if !p.is_absolute() || !p.is_dir() || unsafe_reparse(p) {
            return Err(unavailable(lang));
        }
        let canonical = fs::canonicalize(p).map_err(|_| unavailable(lang))?;
        if paths.is_test_mode {
            let root = paths
                .desktop_root
                .parent()
                .and_then(|r| r.canonicalize().ok());
            if root.is_none_or(|r| !canonical.starts_with(r)) {
                return Err(unavailable(lang));
            }
        }
        Ok(canonical)
    };
    let (from, to) = (checked(src)?, checked(target)?);
    if paths.local_root.join("drawer-picker.json").is_file() {
        let picker = paths.desktop_root.join(AppPaths::DRAWER_FOLDER);
        if normalize_lookup_key(src) == normalize_lookup_key(&picker)
            || picker
                .canonicalize()
                .is_ok_and(|p| normalize_lookup_key(&from) == normalize_lookup_key(&p))
        {
            return Err(tr(
                lang,
                "请选择抽屉入口以外的来源。",
                "Choose a source outside the drawer shortcuts folder.",
                "引き出しのショートカット以外の場所を選択してください。",
            )
            .into());
        }
    }
    if paths_overlap(src, target) || paths_overlap(&from, &to) {
        return Err(tr(
            lang,
            "来源和抽屉目录不能相同或互相包含。",
            "Choose separate folders that are not nested.",
            "整理元と引き出しには別々の階層のフォルダーを選択してください。",
        )
        .into());
    }
    if [&paths.local_root, &paths.user_root]
        .iter()
        .any(|p| src.starts_with(p) || p.canonicalize().is_ok_and(|r| from.starts_with(r)))
    {
        return Err(tr(
            lang,
            "请选择 TuckDesk 数据目录以外的来源。",
            "Choose a source outside TuckDesk's data folders.",
            "TuckDesk のデータフォルダー以外を選択してください。",
        )
        .into());
    }
    Ok((from, to))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ObservedMove {
    pub plan: AutoOrganizePlannedMove,
    pub(super) identity: FileIdentity,
}
impl ObservedMove {
    pub(super) fn observe(plan: AutoOrganizePlannedMove) -> Option<Self> {
        let identity = FileIdentity::read_for_organize(Path::new(&plan.source_path)).ok()?;
        Some(Self { plan, identity })
    }
}

#[derive(Default)]
pub(crate) struct OrganizePreview {
    pub items: Vec<ObservedMove>,
    pub conflicts: usize,
    pub unavailable: usize,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    Initial,
    Scheduled,
    Drawer(Uuid),
}

struct SourceGroup {
    source: PathBuf,
    targets: Vec<AutoOrganizeTarget>,
}

/// Group aliases of a directory before resolving conflicts. An inactive drawer
/// must not block the sole active rule. A manual preview never includes a
/// different drawer's files.
pub(super) fn scan(paths: &AppPaths, state: &AppStateV2, scope: Scope) -> Res<OrganizePreview> {
    scan_with_links(paths, state, scope, &mut ShortcutIndex::default())
}

pub(super) fn scan_with_links(
    paths: &AppPaths,
    state: &AppStateV2,
    scope: Scope,
    links: &mut ShortcutIndex,
) -> Res<OrganizePreview> {
    let lang = state.global_settings.language;
    let requested = match scope {
        Scope::Drawer(id) => Some(id),
        _ => None,
    };
    let mut groups: BTreeMap<String, SourceGroup> = BTreeMap::new();
    for org in &state.organizers {
        if org.placement_mode == Pm::Station
            || !state.is_active_organizer(org.id)
            || (scope != Scope::Initial
                && requested != Some(org.id)
                && !state.extensions.scheduled_drawers.contains(&org.id))
        {
            continue;
        }
        let Ok(target) = paths.resolve_organizer_storage_path(org) else {
            continue;
        };
        let custom = state
            .extensions
            .custom_sources
            .get(&org.id)
            .map(PathBuf::as_path);
        for rule in org.auto_organize_rules.iter().filter(|r| r.enabled) {
            let Some(src) = source_path(paths, rule.source, custom) else {
                continue;
            };
            let from = match checked_pair(paths, &src, &target, lang) {
                Ok((from, to)) if !creates_loop(paths, state, org.id, &from, &to) => from,
                Ok(_) => continue,
                Err(e) if requested == Some(org.id) => return Err(e),
                Err(_) => continue,
            };
            let group = groups
                .entry(normalize_lookup_key(&from))
                .or_insert_with(|| SourceGroup {
                    source: src.clone(),
                    targets: Vec::new(),
                });
            let move_originals = moves_originals(state, org.id, rule.source, custom, &src);
            let mut active = rule.clone();
            active.source = if group.source == paths.desktop_root {
                Source::Desktop
            } else {
                Source::Downloads
            };
            if let Some(t) = group.targets.iter_mut().find(|t| t.organizer_id == org.id) {
                t.rules.push(active);
                // Two rules can resolve to the same physical directory. A link is the safe common choice.
                if !move_originals {
                    t.move_originals = Some(false);
                }
            } else {
                group.targets.push(AutoOrganizeTarget {
                    organizer_id: org.id,
                    organizer_name: org.name.clone(),
                    target_directory: path_str(&target),
                    rules: vec![active],
                    move_originals: Some(move_originals),
                });
            }
        }
    }
    let mut preview = OrganizePreview::default();
    let now = Utc::now();
    for SourceGroup { source, targets } in groups.into_values() {
        let selected = requested.and_then(|id| targets.iter().find(|t| t.organizer_id == id));
        if requested.is_some() && selected.is_none() {
            continue;
        }
        let mut candidates = Vec::new();
        let kind = if source == paths.desktop_root {
            Source::Desktop
        } else {
            Source::Downloads
        };
        if collect_auto_organize_candidates(&source, kind, &mut candidates).is_err() {
            if requested.is_some() {
                return Err(unavailable(lang));
            }
            continue;
        }
        if let Some(t) = selected {
            candidates.retain(|c| {
                t.rules
                    .iter()
                    .any(|r| AutoOrganizeRules::matches_rule(r, c, now))
            });
        }
        let result = AutoOrganizeRules::evaluate_detailed(&candidates, &targets, now);
        preview.conflicts += result.conflicts;
        for item in result.items {
            if requested.is_some_and(|id| item.target_organizer_id != id) {
                continue;
            }
            if item.creates_shortcut
                && links
                    .destination(
                        Path::new(&item.source_path),
                        Path::new(&item.target_directory),
                    )
                    .is_none()
            {
                continue;
            }
            if let Some(observed) = ObservedMove::observe(item) {
                preview.items.push(observed);
            } else {
                preview.unavailable += 1;
            }
        }
    }
    preview
        .items
        .sort_by_cached_key(|v| v.plan.source_path.to_lowercase());
    Ok(preview)
}

pub(crate) struct DraftScan {
    paths: AppPaths,
    state: AppStateV2,
    draft: OrganizeDraft,
}
impl DraftScan {
    fn revalidate(self, approved: Vec<ObservedMove>) -> Res<Vec<ObservedMove>> {
        let lang = self.state.global_settings.language;
        let mut preview = self.run()?;
        let approved: HashMap<_, _> = approved
            .into_iter()
            .map(|m| (m.plan.source_path.clone(), m))
            .collect();
        preview
            .items
            .retain(|m| approved.get(&m.plan.source_path) == Some(m));
        if preview.items.len() != approved.len() {
            return Err(tr(
                lang,
                "文件或规则已变化，请重新预览。",
                "Files or rules changed. Preview again.",
                "ファイルまたはルールが変わりました。再度プレビューしてください。",
            )
            .into());
        }
        Ok(preview.items)
    }
    pub(crate) fn run(mut self) -> Res<OrganizePreview> {
        let id = self.draft.drawer;
        let source = self.draft.validate(
            &self.paths,
            &self.state,
            self.state.global_settings.language,
        )?;
        let scheduled = self.state.extensions.scheduled_drawers.contains(&id);
        self.draft.apply(&mut self.state, source, scheduled);
        scan(&self.paths, &self.state, Scope::Drawer(id))
    }
}

impl AppController {
    pub(crate) fn load_organize_draft(&self, id: Uuid) -> OrganizeDraft {
        OrganizeDraft::load(&self.paths, &self.state, id)
    }

    pub(crate) fn draft_scan(&self, draft: OrganizeDraft) -> DraftScan {
        DraftScan {
            paths: self.paths.clone(),
            state: self.state.clone(),
            draft,
        }
    }

    pub(crate) fn save_organize_draft(
        &mut self,
        draft: &OrganizeDraft,
        scheduled: bool,
        cx: &mut Context<Self>,
    ) -> Res<()> {
        self.ensure_can_organize()?;
        let source = draft.validate(&self.paths, &self.state, self.language())?;
        self.mutate_state(cx, |state| draft.apply(state, source, scheduled));
        self.rt.schedule.reset_drawer(draft.drawer);
        if scheduled {
            // Start observing immediately instead of waiting out an idle polling cycle.
            self.tick_organizing(cx);
        }
        Ok(())
    }

    pub(crate) fn stop_organizing(
        &mut self,
        id: Uuid,
        clear: bool,
        cx: &mut Context<Self>,
    ) -> Res<()> {
        self.ensure_can_organize()?;
        self.mutate_state(cx, |s| {
            s.extensions.scheduled_drawers.remove(&id);
            if clear {
                if let Some(org) = s.organizers.iter_mut().find(|o| o.id == id) {
                    org.auto_organize_rules.clear();
                }
                s.extensions.custom_sources.remove(&id);
                s.extensions.organize_transfers.remove(&id);
            }
        });
        self.rt.schedule.reset_drawer(id);
        Ok(())
    }

    pub(crate) fn organize_from_preview(
        &mut self,
        draft: OrganizeDraft,
        approved: Vec<ObservedMove>,
        cx: &mut Context<Self>,
    ) -> Res<()> {
        self.ensure_can_organize()?;
        if approved.is_empty() {
            return Err(self.i18n.get("AutoOrganizePreviewEmpty").into());
        }
        let job = self.draft_scan(draft);
        self.start_transfer(cx, move |token| match job.revalidate(approved) {
            Ok(items) => transfer_files(items, || token.load(Ordering::Acquire)),
            Err(e) => TransferResult {
                validation_error: Some(e),
                ..Default::default()
            },
        });
        Ok(())
    }
}
