//! Drag, paste, file picker and Explorer collection resolve to the same
//! validated transfer. Only station references are committed synchronously.
use super::*;
use tuckpane_win32::ole_drag::DropEffect;
use tuckpane_win32::organized_file::copy_file_without_replace;
use tuckpane_win32::shell_ops::ShellFileOpOutcome;

#[derive(Clone, Copy)]
enum Origin {
    FileDrop,
    PickerOrPaste,
    Drawer(Uuid),
    ExplorerMenu { focus: bool },
}

struct DropBatch {
    target: Uuid,
    origin: Origin,
    dest: PathBuf,
    paths: Vec<(PathBuf, DropEffect)>,
    language: AppLanguage,
}

impl AppController {
    pub fn set_move_on_drop(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.state.extensions.move_on_drop != enabled {
            self.mutate_state(cx, |s| s.extensions.move_on_drop = enabled);
        }
    }

    /// Only a file directly inside its managed drawer can be moved by a
    /// drawer-to-drawer gesture. Mapping, search and station paths stay external.
    pub fn can_drag_move(&self, source: Uuid, paths: &[PathBuf]) -> bool {
        let Some(org) = self.organizer(source) else {
            return false;
        };
        if !Self::owns_removable_folder(org) || self.is_station(source) || paths.is_empty() {
            return false;
        }
        let Some(root) = self.organizer_storage_path(source) else {
            return false;
        };
        paths.iter().all(|p| {
            p.parent()
                .is_some_and(|parent| parent.as_os_str().eq_ignore_ascii_case(root.as_os_str()))
        })
    }

    pub fn receive_file_drop(
        &mut self,
        target: Uuid,
        source: Option<Uuid>,
        paths: Vec<PathBuf>,
        effect: DropEffect,
        cx: &mut Context<Self>,
    ) -> Res<()> {
        self.enqueue_import(
            target,
            source.map_or(Origin::FileDrop, Origin::Drawer),
            paths,
            effect,
            cx,
        )
    }

    pub(in crate::controller) fn finish_collection(
        &mut self,
        target: Uuid,
        paths: Vec<PathBuf>,
        focus: bool,
        cx: &mut Context<Self>,
    ) -> Res<()> {
        self.enqueue_import(
            target,
            Origin::ExplorerMenu { focus },
            paths,
            DropEffect::Move,
            cx,
        )
    }

    pub(crate) fn import_paths_into_organizer(
        &mut self,
        target: Uuid,
        paths: Vec<PathBuf>,
        copy: bool,
        cx: &mut Context<Self>,
    ) -> Res<()> {
        let effect = if copy {
            DropEffect::Copy
        } else {
            DropEffect::Move
        };
        self.enqueue_import(target, Origin::PickerOrPaste, paths, effect, cx)
    }

    fn enqueue_import(
        &mut self,
        target: Uuid,
        origin: Origin,
        paths: Vec<PathBuf>,
        effect: DropEffect,
        cx: &mut Context<Self>,
    ) -> Res<()> {
        let source = match origin {
            Origin::Drawer(id) => Some(id),
            _ => None,
        };
        if source == Some(target) || paths.is_empty() || effect == DropEffect::None {
            return Ok(());
        }
        self.ensure_can_organize()?;
        if self.is_station(target) {
            let count = self.stage_references(target, &paths, cx)?;
            self.report_staged(target, count, cx);
            return Ok(());
        }
        let dest = self.require_dir(target)?;
        let internal = source.is_some_and(|from| self.can_drag_move(from, &paths));
        let paths = paths
            .into_iter()
            .map(|p| {
                let desktop = source.is_none()
                    && DropValidator::is_from_desktop(&p, Some(&self.paths.desktop_root), None);
                let action = if effect == DropEffect::Copy {
                    DropEffect::Copy
                } else if effect == DropEffect::Link
                    || (!matches!(origin, Origin::FileDrop) && !internal && !desktop)
                    || DropValidator::is_executable_extension(&p)
                {
                    DropEffect::Link
                } else {
                    DropEffect::Move
                };
                (p, action)
            })
            .collect();
        let plan = DropBatch {
            target,
            origin,
            dest,
            paths,
            language: self.language(),
        };
        self.start_transfer(cx, move |token| plan.run(|| token.load(Ordering::Acquire)));
        Ok(())
    }
}

impl DropBatch {
    fn run(mut self, mut cancelled: impl FnMut() -> bool) -> TransferResult {
        use tuckpane_core::engine::normalize_match_path;
        // Validate and execute exactly the same ordered set. Explorer may
        // send an item more than once in a multi-selection.
        let mut seen = HashSet::new();
        self.paths
            .retain(|(p, _)| seen.insert(normalize_match_path(&path_str(p)).to_lowercase()));
        let mut result = TransferResult {
            source: match self.origin {
                Origin::Drawer(id) => Some(id),
                _ => None,
            },
            collection: match self.origin {
                Origin::ExplorerMenu { focus } => Some(focus),
                _ => None,
            },
            drop_target: Some(self.target),
            ..Default::default()
        };
        let i18n = I18n::new(self.language);
        if !self.dest.is_dir() {
            result.validation_error = Some(i18n.get("StorageFolderMissing").to_string());
            return result;
        }
        let raw: Vec<_> = self.paths.iter().map(|(p, _)| path_str(p)).collect();
        let validation =
            DropValidator::validate_batch_with_reparse_policy(&raw, &self.dest, &i18n, |p| {
                inspect_reparse_point(p).is_ok_and(|v| v.is_safe())
            });
        if !validation.is_valid {
            result.validation_error = Some(validation.errors.join("\n"));
            return result;
        }
        for (path, effect) in self.paths {
            if cancelled() {
                result.unstarted.push(path_str(&path));
                continue;
            }
            match transfer(&path, &self.dest, effect) {
                Ok(change) => result.done.push((self.target, change)),
                Err(_) => result.report.failed += 1,
            }
        }
        result
    }
}

fn transfer(src: &Path, dir: &Path, action: DropEffect) -> Res<RecordedChange> {
    let name = src
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("invalid drop name")?;
    let link = action == DropEffect::Link
        && !src
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
    let dst = if link {
        allocate_unique_path(dir, &format!("{name}.lnk"))
    } else {
        allocate_unique_path(dir, name)
    };
    let moved = action == DropEffect::Move;
    if moved {
        err_str(FileIdentity::read_for_move(src))?;
        move_path_cross_volume(src, &dst)?;
        notify_shell_moved(src, &dst);
    } else {
        if link {
            publish_shortcut(src, &dst)?;
        } else if src.is_dir() {
            // Let Explorer provide its own directory-copy undo. Do not delete
            // directory trees in app undo, even if the parent name still matches.
            let mut opts = shell_opts(false);
            opts.no_confirmation = false;
            let name = dst
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or("invalid drop name")?;
            let outcome = err_str(shell_copy_item(src, dir, Some(name), opts))?;
            if !matches!(outcome, ShellFileOpOutcome::Completed) {
                return Err("copy cancelled".into());
            }
        } else {
            err_str(copy_file_without_replace(src, &dst))?;
        }
        notify_shell_created(&dst);
    }
    if !link {
        let _ = repair_moved_shortcut_if_needed(Some(src), &dst);
    }
    Ok(RecordedChange::capture(src, &dst, !moved))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_import_does_not_repeat_a_clipboard_or_shell_path() {
        let dir = std::env::temp_dir().join(format!("TuckDesk-batch-{}", Uuid::new_v4()));
        let dest = dir.join("files");
        fs::create_dir_all(&dest).unwrap();
        let path = dir.join("paper.txt");
        fs::write(&path, b"paper").unwrap();
        let plan = DropBatch {
            target: Uuid::new_v4(),
            origin: Origin::PickerOrPaste,
            dest: dest.clone(),
            paths: vec![
                (path.clone(), DropEffect::Copy),
                (path.clone(), DropEffect::Copy),
            ],
            language: AppLanguage::English,
        };
        let res = plan.run(|| false);
        let names = fs::read_dir(&dest).unwrap().count();
        fs::remove_dir_all(dir).unwrap();
        assert_eq!((res.done.len(), names), (1, 1));
    }

    #[test]
    fn cancellation_accounts_for_a_failed_item_and_only_undoes_successes() {
        let dir = std::env::temp_dir().join(format!("TuckDesk-partial-{}", Uuid::new_v4()));
        let dest = dir.join("files");
        fs::create_dir_all(&dest).unwrap();
        let file = |i| dir.join(format!("{i}.txt"));
        let paths = (0..10)
            .map(|i| {
                fs::write(file(i), b"paper").unwrap();
                (file(i), DropEffect::Move)
            })
            .collect();
        let plan = DropBatch {
            target: Uuid::new_v4(),
            origin: Origin::Drawer(Uuid::new_v4()),
            dest: dest.clone(),
            paths,
            language: AppLanguage::English,
        };
        let mut count = 0;
        let res = plan.run(|| {
            count += 1;
            if count == 5 {
                fs::rename(file(4), dir.join("external.txt")).unwrap();
            }
            count > 5
        });
        assert_eq!(
            (res.done.len(), res.report.failed, res.unstarted.len()),
            (4, 1, 5)
        );
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 4);
        for (_, change) in res.done {
            assert!(change.undo().unwrap());
        }
        assert!(dir.join("external.txt").is_file());
        assert!(!file(4).exists());
        assert!((0..10).filter(|i| *i != 4).all(|i| file(i).exists()));
        assert_eq!(fs::read_dir(dest).unwrap().count(), 0);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn selection_import_handles_unicode_url_comments() {
        let path = std::env::temp_dir().join(format!("TuckDesk-comments-{}.url", Uuid::new_v4()));
        fs::write(
            &path,
            "中文注释\r\n[InternetShortcut]\r\nUrl=https://example.com/\r\n",
        )
        .unwrap();
        let result = parse_url_shortcut_target(&path);
        fs::remove_file(path).unwrap();
        assert_eq!(result.as_deref(), Some("https://example.com/"));
    }

    #[test]
    fn move_copy_and_alias_do_not_overwrite_or_remove_modified_files() {
        let tmp = std::env::temp_dir().join(format!("TuckDesk-transfer-{}", Uuid::new_v4()));
        let dest = tmp.join("target");
        fs::create_dir_all(&dest).unwrap();
        let file = tmp.join("文档.txt");
        let existing = dest.join("文档.txt");
        fs::write(&file, b"source").unwrap();
        fs::write(&existing, b"unrelated").unwrap();
        for effect in [DropEffect::Move, DropEffect::Copy, DropEffect::Link] {
            let undo = transfer(&file, &dest, effect).unwrap();
            assert_eq!(file.exists(), effect != DropEffect::Move);
            assert_eq!(fs::read(&existing).unwrap(), b"unrelated");
            assert!(undo.undo().unwrap());
            assert_eq!(fs::read(&file).unwrap(), b"source");
            assert_eq!(fs::read_dir(&dest).unwrap().count(), 1);
        }
        let undo = transfer(&file, &dest, DropEffect::Copy).unwrap();
        fs::write(&undo.entry.moved_path, b"edit").unwrap();
        assert!(!undo.undo().unwrap());
        fs::remove_dir_all(tmp).unwrap();
    }
}
