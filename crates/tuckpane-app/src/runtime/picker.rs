//! A real desktop folder lets standard Windows pickers navigate folder
//! shortcuts even with a file-type filter. Never mirror or move user files.
use super::*;
use std::{collections::BTreeMap, fs, io};
use tuckpane_win32::{
    organized_file::{FileIdentity, move_without_replace},
    shortcut::create_shortcut,
};

#[derive(Default)]
pub(super) struct PickerSync {
    desired: Option<Plan>,
    running: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct Plan {
    folder: PathBuf,
    ledger: PathBuf,
    enabled: bool,
    entries: BTreeMap<Uuid, (String, PathBuf)>,
}

impl AppRuntime {
    pub(super) fn sync_picker(&mut self, cx: &mut Cx<'_>) {
        let c = self.c.read(cx);
        if c.is_state_write_protected() {
            return;
        }
        let enabled = c.state().extensions.desktop_drawer_folder;
        let paths = c.paths();
        // Sandbox runs must keep their shortcuts inside their own desktop.
        if paths.is_test_mode && !paths.desktop_root.is_dir() {
            return;
        }
        let mut plan = Plan {
            folder: paths.desktop_root.join(AppPaths::DRAWER_FOLDER),
            ledger: paths.local_root.join("drawer-picker.json"),
            enabled,
            entries: BTreeMap::new(),
        };
        if enabled {
            for org in c
                .active_organizers()
                .filter(|o| o.placement_mode != PlaceMode::Station)
            {
                if let Some(path) = c.organizer_storage_path(org.id) {
                    plan.entries.insert(org.id, (org.name.clone(), path));
                }
            }
        }
        let sync = &mut self.bg.picker;
        if sync.desired.as_ref() == Some(&plan) {
            return;
        }
        sync.desired = Some(plan.clone());
        if sync.running {
            return;
        }
        sync.running = true;
        cx.spawn(async move |this, cx| {
            let mut work = plan;
            loop {
                let (finished, result) = cx.background_executor().spawn(async move {
                    let result = work.apply();
                    (work, result)
                }).await;
                let next = this.update(cx, |rt, cx| {
                    let sync = &mut rt.bg.picker;
                    if sync.desired.as_ref() != Some(&finished) {
                        return sync.desired.clone();
                    }
                    sync.running = false;
                    if let Err(e) = result {
                        warn!(kind=?e.kind(),"unable to synchronize desktop drawer shortcuts");
                        if e.kind() == io::ErrorKind::AlreadyExists && finished.enabled {
                            rt.upd(cx, |c, cx| c.mutate_state(cx, |s| {
                                s.extensions.desktop_drawer_folder = false;
                            }));
                        }
                        let message = match rt.c.read(cx).language() {
                            AppLanguage::ChineseSimplified => "无法更新桌面的「TuckDesk 抽屉」。请检查同名文件夹和写入权限。",
                            AppLanguage::English => "Could not update the desktop drawer folder. Check for name conflicts and write permissions.",
                            AppLanguage::Japanese => "デスクトップの引き出しを更新できません。同名フォルダーとアクセス権を確認してください。",
                        };
                        rt.upd(cx, |c, cx| c.set_toast(message, cx));
                    }
                    None
                }).ok().flatten();
                let Some(next) = next else { break };
                work = next;
            }
        }).detach();
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Ledger {
    directory: FileIdentity,
    links: BTreeMap<Uuid, Link>,
}
#[derive(serde::Serialize, serde::Deserialize)]
struct Link {
    name: String,
    target: PathBuf,
    stamp: FileIdentity,
}

fn safe_name(name: &str) -> String {
    let name: String = name
        .trim()
        .chars()
        .take(64)
        .map(|ch| {
            if ch.is_control() || r#"<>:"/\|?*"#.contains(ch) {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let name = name.trim_end_matches([' ', '.']);
    let device = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    if name.is_empty() {
        "Drawer".into()
    } else if matches!(
        device.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|p| {
        device
            .strip_prefix(p)
            .is_some_and(|n| n.chars().count() == 1 && n.chars().all(char::is_numeric))
    }) {
        format!("_{name}")
    } else {
        name.to_owned()
    }
}

impl Plan {
    fn apply(&self) -> io::Result<()> {
        let prior = match fs::read(&self.ledger) {
            Ok(bytes) => Some(serde_json::from_slice::<Ledger>(&bytes)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        if !self.enabled && prior.is_none() {
            return Ok(());
        }
        if !self.enabled && prior.as_ref().is_some_and(|l| l.links.is_empty()) {
            return Ok(());
        }
        if !self.folder.try_exists()? {
            if !self.enabled {
                return Ok(());
            }
            fs::create_dir(&self.folder)?;
        } else if !self.folder.is_dir()
            || prior.as_ref().is_none_or(|l| {
                !FileIdentity::read_for_move(&self.folder)
                    .is_ok_and(|id| id.same_object(l.directory))
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "unmanaged desktop folder",
            ));
        }
        let dir = FileIdentity::read_for_move(&self.folder)?;
        let mut ledger = prior
            .filter(|l| l.directory.same_object(dir))
            .unwrap_or(Ledger {
                directory: dir,
                links: BTreeMap::new(),
            });
        if self.enabled {
            atomic_write(&self.ledger, &serde_json::to_vec(&ledger)?)?;
        }
        let mut wanted = BTreeMap::new();
        let mut used = HashSet::new();
        for (&id, (title, path)) in &self.entries {
            if paths_overlap(&self.folder, path) {
                continue;
            }
            let stem = safe_name(title);
            for n in 1..=1000 {
                let name = if n == 1 {
                    format!("{stem}.lnk")
                } else {
                    format!("{stem} ({n}).lnk")
                };
                let file = self.folder.join(&name);
                if used.contains(&name.to_lowercase()) {
                    continue;
                }
                if file.try_exists()?
                    && !ledger.links.get(&id).is_some_and(|l| {
                        l.name == name && FileIdentity::read(&file).ok() == Some(l.stamp)
                    })
                {
                    continue;
                }
                used.insert(name.to_lowercase());
                wanted.insert(id, (name, path));
                break;
            }
        }
        let mut failed = wanted.len() != self.entries.len();
        for (id, link) in std::mem::take(&mut ledger.links) {
            if !link.name.ends_with(".lnk") || link.name.contains(['/', '\\', ':']) {
                continue;
            }
            let path = self.folder.join(&link.name);
            if !path.try_exists()? {
                continue;
            }
            let Ok(stamp) = FileIdentity::read(&path) else {
                ledger.links.insert(id, link);
                failed = true;
                continue;
            };
            if stamp != link.stamp {
                continue;
            }
            if wanted
                .get(&id)
                .is_some_and(|(name, target)| *name == link.name && **target == link.target)
            {
                ledger.links.insert(id, link);
            } else if stamp.remove_if_same(&path).is_err() {
                ledger.links.insert(id, link);
                failed = true;
            }
        }
        for (id, (name, target)) in wanted {
            if ledger.links.contains_key(&id) {
                continue;
            }
            let dst = self.folder.join(&name);
            let tmp = self
                .folder
                .join(format!(".tuckdesk-{}.lnk", Uuid::new_v4()));
            let create = || -> io::Result<FileIdentity> {
                if !target.is_dir() {
                    return Err(io::ErrorKind::NotFound.into());
                }
                drop(fs::File::create_new(&tmp)?);
                let r = create_shortcut(&tmp, target, None, Some(target), None, 0)
                    .map_err(|_| io::Error::other("shell shortcut"))
                    .and_then(|_| move_without_replace(&tmp, &dst));
                if r.is_err() {
                    let _ = fs::remove_file(&tmp);
                }
                r?;
                FileIdentity::read(&dst)
            };
            match create() {
                Ok(stamp) => {
                    ledger.links.insert(
                        id,
                        Link {
                            name,
                            target: target.clone(),
                            stamp,
                        },
                    );
                }
                Err(_) => failed = true,
            }
        }
        atomic_write(&self.ledger, &serde_json::to_vec(&ledger)?)?;
        if !self.enabled
            && ledger.links.is_empty()
            && FileIdentity::read_for_move(&self.folder)?.same_object(dir)
        {
            // Only an empty directory created by this installation can go away.
            match fs::remove_dir(&self.folder) {
                Ok(()) => {
                    fs::remove_file(&self.ledger)?;
                }
                Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => {}
                Err(e) => return Err(e),
            }
        }
        if failed {
            return Err(io::Error::other("some shortcuts unavailable"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuckpane_win32::shortcut::inspect_link;

    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn sample() -> (Fixture, Plan, PathBuf) {
        let root = std::env::temp_dir().join(format!("picker-{}", Uuid::new_v4()));
        let original = root.join("storage");
        fs::create_dir_all(&original).unwrap();
        fs::write(original.join("样本文档.pdf"), b"sample").unwrap();
        let plan = Plan {
            folder: root.join(AppPaths::DRAWER_FOLDER),
            ledger: root.join("drawer-picker.json"),
            enabled: true,
            entries: BTreeMap::from([(Uuid::from_u128(1), ("文档".into(), original.clone()))]),
        };
        (Fixture(root), plan, original)
    }
    #[test]
    fn picker_follows_updates_and_preserves_originals() {
        let (_root, mut plan, original) = sample();
        plan.apply().unwrap();
        let link = plan.folder.join("文档.lnk");
        let before = FileIdentity::read(&link).unwrap();
        let target = PathBuf::from(inspect_link(&link).unwrap().expanded_target_path);
        assert_eq!(
            target.canonicalize().unwrap(),
            original.canonicalize().unwrap()
        );
        assert_eq!(fs::read(target.join("样本文档.pdf")).unwrap(), b"sample");
        plan.apply().unwrap();
        assert_eq!(FileIdentity::read(&link).unwrap(), before);
        let other = original.with_file_name("second");
        fs::create_dir(&other).unwrap();
        plan.entries
            .insert(Uuid::from_u128(2), ("文档".into(), other.clone()));
        plan.apply().unwrap();
        assert!(plan.folder.join("文档 (2).lnk").exists());
        plan.entries.remove(&Uuid::from_u128(2));
        plan.entries
            .insert(Uuid::from_u128(1), ("新名称".into(), other.clone()));
        plan.apply().unwrap();
        assert_eq!(fs::read_dir(&plan.folder).unwrap().count(), 1);
        let dest = inspect_link(&plan.folder.join("新名称.lnk"))
            .unwrap()
            .expanded_target_path;
        assert_eq!(
            PathBuf::from(dest).canonicalize().unwrap(),
            other.canonicalize().unwrap()
        );
        plan.entries.clear();
        plan.enabled = false;
        plan.apply().unwrap();
        assert!(!plan.folder.exists());
        assert_eq!(fs::read(original.join("样本文档.pdf")).unwrap(), b"sample");
    }

    #[test]
    fn skip_unowned_and_replaced_items() {
        let (_root, mut plan, _original) = sample();
        fs::create_dir(&plan.folder).unwrap();
        assert!(plan.apply().is_err());
        assert_eq!(fs::read_dir(&plan.folder).unwrap().count(), 0);
        fs::remove_dir(&plan.folder).unwrap();
        plan.apply().unwrap();
        let link = plan.folder.join("文档.lnk");
        let user = plan.folder.join("用户.txt");
        fs::write(&link, b"replaced").unwrap();
        fs::write(&user, b"unrelated").unwrap();
        plan.apply().unwrap();
        assert!(plan.folder.join("文档 (2).lnk").is_file());
        plan.entries.clear();
        plan.enabled = false;
        plan.apply().unwrap();
        assert_eq!(fs::read(&link).unwrap(), b"replaced");
        assert_eq!(fs::read(&user).unwrap(), b"unrelated");
        assert_eq!(fs::read_dir(&plan.folder).unwrap().count(), 2);
        assert_eq!(safe_name("CON.txt"), "_CON.txt");
        assert_eq!(safe_name("../a:b"), ".._a_b");
    }
}
