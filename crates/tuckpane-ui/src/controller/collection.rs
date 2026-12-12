//! Explorer sends each selected document separately. Keep paths in memory until
//! the user chooses a drawer, and persist only the most recent destinations.
use super::*;

const RECENT_LIMIT: usize = 5;

pub(super) fn merge_selection(
    current: &mut Vec<PathBuf>,
    incoming: impl IntoIterator<Item = PathBuf>,
) {
    let key = |p: &Path| normalize_path_str(&normalize_path(p)).to_lowercase();
    let mut seen: HashSet<_> = current.iter().map(|p| key(p)).collect();
    current.extend(incoming.into_iter().filter(|p| seen.insert(key(p))));
}

fn remember_target(ids: &mut Vec<Uuid>, id: Uuid) {
    ids.retain(|other| *other != id);
    ids.insert(0, id);
    ids.truncate(RECENT_LIMIT);
}

impl AppController {
    pub fn install_default_menus(&mut self, cx: &mut Context<Self>) {
        if self.paths.is_test_mode
            || self.paths.uses_legacy_roots
            || self.is_state_write_protected()
            || !matches!(self.state_load_status, StateLoadStatus::FreshInstall)
            || !crate::console::is_installed_distribution()
        {
            return;
        }
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        for scope in [
            ContextMenuScope::Directory,
            ContextMenuScope::DesktopBackground,
        ] {
            if matches!(
                ContextMenuService::live(exe.clone(), scope).accepts_install_default(),
                Ok(true)
            ) && let Err(e) = self.sync_context_menu(scope, true, false, cx)
            {
                tracing::warn!(error=%e,?scope,"could not register default shell menu");
            }
        }
    }

    pub fn accepts_shell_path(&self, path: &Path) -> bool {
        path.is_absolute()
            && !path
                .components()
                .any(|c| c == std::path::Component::ParentDir)
            && (!self.paths.is_test_mode
                || [
                    &self.paths.desktop_root,
                    &self.paths.user_root,
                    &self.paths.local_root,
                ]
                .iter()
                .any(|root| path.starts_with(root)))
    }

    pub fn queue_collection(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) -> bool {
        if paths.is_empty() || paths.iter().any(|p| !self.accepts_shell_path(p)) {
            return false;
        }
        merge_selection(&mut self.rt.pending_collection, paths);
        cx.notify();
        true
    }

    pub fn cancel_collection(&mut self, cx: &mut Context<Self>) {
        if !self.rt.pending_collection.is_empty() {
            self.rt.pending_collection.clear();
            cx.notify();
        }
    }

    pub(crate) fn pending_collection(&self) -> &[PathBuf] {
        &self.rt.pending_collection
    }

    pub(crate) fn collection_targets(&self) -> Vec<(Uuid, String, bool)> {
        let recent = &self.state.extensions.recent_drawers;
        let mut drawers: Vec<_> = self
            .active_organizers()
            .filter(|o| matches!(o.placement_mode, Pm::Floating | Pm::Positioned))
            .map(|o| (o, recent.iter().position(|id| *id == o.id)))
            .collect();
        drawers.sort_by_key(|(o, idx)| {
            (
                idx.unwrap_or(usize::MAX),
                std::cmp::Reverse(o.created_at_utc),
            )
        });
        drawers
            .into_iter()
            .map(|(o, idx)| (o.id, o.name.clone(), idx.is_some()))
            .collect()
    }

    pub(crate) fn collect_into(&mut self, target: Option<Uuid>, cx: &mut Context<Self>) -> Res<()> {
        self.ensure_writable()?;
        if self.pending_collection().is_empty() {
            return Ok(());
        }
        if self.pending_collection().iter().any(|p| !p.is_file()) {
            return Err(self.i18n.get("FileMenuMissing").to_owned());
        }
        let id = match target {
            Some(id)
                if self
                    .collection_targets()
                    .iter()
                    .any(|(candidate, _, _)| *candidate == id) =>
            {
                id
            }
            Some(_) => return Err(self.i18n.get("StorageFolderMissing").to_owned()),
            None => {
                let draft = self.draft_organizer(CreateOrganizerSpec::default(), |_| {})?;
                let batch = super::creation::FollowUp::Collect(self.rt.pending_collection.clone());
                self.start_creation(vec![draft], batch, cx)?;
                self.rt.pending_collection.clear();
                cx.notify();
                return Ok(());
            }
        };
        self.finish_collection(id, self.rt.pending_collection.clone(), true, cx)?;
        self.rt.pending_collection.clear();
        cx.notify();
        Ok(())
    }

    pub(super) fn remember_collection(&mut self, id: Uuid, focus: bool, cx: &mut Context<Self>) {
        self.mutate_state(cx, |s| {
            remember_target(&mut s.extensions.recent_drawers, id)
        });
        if focus {
            self.activate_tab(id, cx);
            self.focus_and_expand_organizer(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explorer_invocations_merge_once_in_selection_order() {
        let mut pending = vec![PathBuf::from(r"C:\Inbox\One.txt")];
        merge_selection(
            &mut pending,
            [
                PathBuf::from(r"c:\inbox\ONE.txt"),
                PathBuf::from(r"C:\Inbox\Two.txt"),
            ],
        );
        merge_selection(
            &mut pending,
            [
                PathBuf::from(r"C:\Inbox\Two.txt"),
                PathBuf::from(r"D:\Inbox\One.txt"),
            ],
        );
        assert_eq!(
            pending,
            [
                r"C:\Inbox\One.txt",
                r"C:\Inbox\Two.txt",
                r"D:\Inbox\One.txt"
            ]
            .map(PathBuf::from)
        );
    }

    #[test]
    fn targets_are_recent_first_without_duplicates_or_file_paths() {
        let mut recent = vec![];
        for id in 1..=7 {
            remember_target(&mut recent, Uuid::from_u128(id));
        }
        remember_target(&mut recent, Uuid::from_u128(4));
        assert_eq!(recent, [4, 7, 6, 5, 3].map(Uuid::from_u128));
    }
}
