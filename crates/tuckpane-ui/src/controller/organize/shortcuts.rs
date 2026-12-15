//! Resolve existing references by target. A name collision in a different
//! directory must neither hide the new file nor cause repeated imports.
use super::*;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct LinkTarget {
    path: String,
    arguments_hash: [u8; 32],
}

pub(super) type Targets = HashMap<PathBuf, (FileIdentity, LinkTarget)>;
type Numbered = HashMap<String, Vec<PathBuf>>;

#[derive(Default)]
pub(super) struct ShortcutIndex {
    previous: Targets,
    pub(super) known: Targets,
    numbered: HashMap<PathBuf, Option<Numbered>>,
}

impl ShortcutIndex {
    pub(super) fn with_previous(previous: Targets) -> Self {
        Self {
            previous,
            ..Self::default()
        }
    }

    fn target(&mut self, path: &Path) -> Option<LinkTarget> {
        // A locked, replaced or unreadable reference is never overwritten.
        // Only reuse a Shell inspection when the file identity still matches.
        let identity = FileIdentity::read(path).ok()?;
        let target = if let Some((_, target)) =
            self.previous.remove(path).filter(|(id, _)| *id == identity)
        {
            target
        } else {
            let link = inspect_link(path).ok()?;
            if link.expanded_target_path.is_empty() {
                return None;
            }
            LinkTarget {
                path: normalize_lookup_key(Path::new(&link.expanded_target_path)),
                arguments_hash: Sha256::digest(link.arguments.as_bytes()).into(),
            }
        };
        self.known
            .insert(path.to_owned(), (identity, target.clone()));
        Some(target)
    }

    fn points_to(&mut self, path: &Path, src: &Path) -> Option<bool> {
        if !path.try_exists().ok()? {
            return Some(false);
        }
        let target = self.target(path)?;
        if target.path == normalize_lookup_key(src) {
            return Some(true);
        }
        // Shell links can be flattened by Windows. Compare the destination and
        // arguments rather than creating a new shortcut on every pass.
        Some(path_ext(src).eq_ignore_ascii_case("lnk") && self.target(src)? == target)
    }

    pub(super) fn destination(&mut self, src: &Path, directory: &Path) -> Option<PathBuf> {
        let file = src.file_name()?.to_str()?;
        let stem = src.file_stem()?.to_str()?;
        let (base, legacy) = if path_ext(src).eq_ignore_ascii_case("lnk") {
            (stem, file)
        } else {
            (file, stem)
        };
        let name = format!("{base}.lnk");
        if self.points_to(&directory.join(&name), src)? {
            return None;
        }
        // Older releases created report.lnk or app.lnk.lnk.
        if legacy != base
            && self.points_to(&directory.join(format!("{legacy}.lnk")), src) == Some(true)
        {
            return None;
        }

        // Look beyond gaps in the suffixes, e.g. after the user renames the first link.
        // Enumerate at most once per destination, never once per candidate.
        let numbered = self
            .numbered
            .entry(directory.to_owned())
            .or_insert_with(|| numbered_links(directory))
            .as_ref()?
            .get(&base.to_lowercase())
            .cloned()
            .unwrap_or_default();
        for path in numbered {
            if self.points_to(&path, src)? {
                return None;
            }
        }
        Some(allocate_unique_path(directory, &name))
    }
}

fn numbered_links(directory: &Path) -> Option<Numbered> {
    let mut result = Numbered::new();
    for entry in fs::read_dir(directory).ok()? {
        let path = entry.ok()?.path();
        if path_ext(&path).eq_ignore_ascii_case("lnk")
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            && let Some((base, n)) = stem.strip_suffix(')').and_then(|v| v.rsplit_once(" ("))
            && n.parse::<usize>().is_ok_and(|v| v >= 2)
        {
            result.entry(base.to_lowercase()).or_default().push(path);
        }
    }
    Some(result)
}
