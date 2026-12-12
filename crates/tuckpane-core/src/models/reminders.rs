//! Local one-shot reminders keyed by local path and task UUID in the v1 portable document.

use super::store::atomic_write;
use crate::documents::{DocumentStore, PortableTodoTask};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::{fs, io};
use uuid::Uuid;

const FILE: &str = "tuckdesk.reminders.json";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Reminder {
    due_utc: DateTime<Utc>,
    text: String,
}

type Entries = BTreeMap<Uuid, Reminder>;

type Documents = BTreeMap<PathBuf, Entries>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    version: u32,
    // An earlier preview stored task UUIDs only. Retain those records without
    // guessing which copy owns them or dispatching to an unrelated document.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    tasks: Entries,
    #[serde(default)]
    documents: Documents,
}

pub struct TodoReminders {
    path: PathBuf,
    legacy: Entries,
    entries: Documents,
}

fn key(path: &Path) -> PathBuf {
    let path = super::paths::normalize_path(path);
    #[cfg(windows)]
    let path = PathBuf::from(path.to_string_lossy().to_ascii_lowercase());
    path
}

impl TodoReminders {
    pub fn open(root: &Path) -> io::Result<Self> {
        let path = root.join(FILE);
        let (legacy, entries) = match fs::read(&path) {
            Ok(bytes) => {
                let data: Stored = serde_json::from_slice(&bytes)?;
                if !matches!(data.version, 1 | 2) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unsupported reminders format",
                    ));
                }
                (data.tasks, data.documents)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Default::default(),
            Err(e) => return Err(e),
        };
        Ok(Self {
            path,
            legacy,
            entries,
        })
    }

    pub fn due(&self, path: &Path, id: Uuid) -> Option<DateTime<Utc>> {
        self.entries.get(&key(path))?.get(&id).map(|r| r.due_utc)
    }
    pub fn next_due(&self) -> Option<DateTime<Utc>> {
        self.entries
            .values()
            .flat_map(|items| items.values())
            .map(|r| r.due_utc)
            .min()
    }
    fn commit(&mut self, mut documents: Documents) -> io::Result<bool> {
        documents.retain(|_, tasks| !tasks.is_empty());
        if self.entries == documents {
            return Ok(false);
        }
        let next = Stored {
            version: 2,
            tasks: self.legacy.clone(),
            documents,
        };
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        atomic_write(&self.path, &serde_json::to_vec(&next)?)?;
        self.entries = next.documents;
        Ok(true)
    }
    pub fn set(
        &mut self,
        path: &Path,
        task: &PortableTodoTask,
        due: Option<DateTime<Utc>>,
    ) -> io::Result<bool> {
        let mut next = self.entries.clone();
        let tasks = next.entry(key(path)).or_default();
        if let Some(due_utc) = due.filter(|_| !task.done) {
            tasks.insert(
                task.id,
                Reminder {
                    due_utc,
                    text: task.text.clone(),
                },
            );
        } else {
            tasks.remove(&task.id);
        }
        self.commit(next)
    }
    pub fn reconcile(&mut self, path: &Path, tasks: &[PortableTodoTask]) -> io::Result<bool> {
        let path = key(path);
        let Some(items) = self.entries.get(&path) else {
            return Ok(false);
        };
        if !tasks
            .iter()
            .any(|t| items.get(&t.id).is_some_and(|r| t.done || t.text != r.text))
        {
            return Ok(false);
        }
        let mut next = self.entries.clone();
        let items = next.entry(path).or_default();
        for task in tasks {
            if task.done {
                items.remove(&task.id);
            } else if let Some(r) = items.get_mut(&task.id) {
                r.text.clone_from(&task.text);
            }
        }
        self.commit(next)
    }
    /// Call only following a confirmed move. A copy never inherits source reminders.
    pub fn remap(&mut self, old: &Path, new: &Path) -> io::Result<bool> {
        if self.entries.is_empty() {
            return Ok(false);
        }
        let (old, new) = (key(old), key(new));
        if old == new || !self.entries.keys().any(|p| p.starts_with(&old)) || old.try_exists()? {
            return Ok(false);
        }
        let mut next = self.entries.clone();
        for (path, items) in &self.entries {
            let Ok(rest) = path.strip_prefix(&old) else {
                continue;
            };
            let dest = if rest.as_os_str().is_empty() {
                new.clone()
            } else {
                new.join(rest)
            };
            let Ok(doc) = DocumentStore::load_todo(&dest) else {
                continue;
            };
            for (&id, r) in items {
                if doc.tasks.iter().any(|t| t.id == id && !t.done)
                    && !next.get(&dest).is_some_and(|m| m.contains_key(&id))
                {
                    next.entry(dest.clone()).or_default().insert(id, r.clone());
                    if let Some(src) = next.get_mut(path) {
                        src.remove(&id);
                    }
                }
            }
        }
        self.commit(next)
    }
    pub fn deliver(
        &mut self,
        now: DateTime<Utc>,
        send: impl FnOnce(&str) -> bool,
    ) -> io::Result<bool> {
        // A missing path is not evidence of a move. Ignore unavailable documents
        // while still allowing other checklists to deliver their own reminders.
        let mut ready = Vec::new();
        for (path, items) in &self.entries {
            if !items.values().any(|r| r.due_utc <= now) {
                continue;
            }
            let Ok(doc) = DocumentStore::load_todo(path) else {
                continue;
            };
            for task in doc.tasks {
                if !task.done
                    && let Some(r) = items.get(&task.id)
                    && r.due_utc <= now
                {
                    ready.push((r.due_utc, path.clone(), task.id, task.text));
                }
            }
        }
        let Some((_, path, id, text)) = ready.into_iter().min_by_key(|item| item.0) else {
            return Ok(false);
        };
        let mut next = self.entries.clone();
        let Some(retry) = next.get_mut(&path).and_then(|items| items.remove(&id)) else {
            return Ok(false);
        };
        self.commit(next)?;
        if send(&text) {
            return Ok(true);
        }
        let mut failed = self.entries.clone();
        failed.entry(path).or_default().insert(id, retry);
        self.commit(failed)?;
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::documents::PortableTodoDocument;
    use crate::models::NoteTheme;
    use chrono::Duration;

    #[test]
    fn legacy_uuid_only_records_are_preserved_but_not_attached_to_a_copy() {
        let root = std::env::var_os("TUCKPANE_TEST_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join(Uuid::new_v4().to_string());
        fs::create_dir_all(&root).unwrap();
        let task = PortableTodoTask::new("Original".into());
        let copy = root.join("copy.tucktodo");
        let existing = Reminder {
            due_utc: Utc::now(),
            text: task.text.clone(),
        };
        let legacy = serde_json::json!({"version":1, "tasks":{task.id.to_string():existing}});
        fs::write(root.join(FILE), serde_json::to_vec(&legacy).unwrap()).unwrap();
        let mut book = TodoReminders::open(&root).unwrap();
        assert_eq!(book.due(&copy, task.id), None);
        assert!(book.next_due().is_none());
        book.set(&copy, &task, Some(Utc::now())).unwrap();
        let reloaded = TodoReminders::open(&root).unwrap();
        assert_eq!(reloaded.legacy.get(&task.id), Some(&existing));
        fs::remove_file(root.join(FILE)).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn reminders_follow_task_ids_across_reopens_and_are_consumed_only_on_success() {
        let root = std::env::var_os("TUCKPANE_TEST_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join(Uuid::new_v4().to_string());
        let now = Utc::now();
        let mut task = PortableTodoTask::new("项目周会".into());
        let mut book = TodoReminders::open(&root).unwrap();
        let original = root.join("original.tucktodo");
        let copy = root.join("copy.tucktodo");
        let moved = root.join("moved.tucktodo");
        let mut doc = PortableTodoDocument::new(NoteTheme::RainBlue);
        doc.tasks.push(task.clone());
        fs::create_dir_all(&root).unwrap();
        fs::write(&original, doc.to_json_string().unwrap()).unwrap();
        fs::copy(&original, &copy).unwrap();
        let later = now + Duration::minutes(10);
        book.set(&original, &task, Some(later)).unwrap();
        let mut book = TodoReminders::open(&root).unwrap();
        assert_eq!(book.due(&original, task.id), Some(later));
        assert_eq!(book.due(&copy, task.id), None);
        assert!(!book.remap(&original, &copy).unwrap());
        book.set(&copy, &task, Some(now)).unwrap();
        assert_eq!(book.due(&original, task.id), Some(later));
        book.set(&copy, &task, None).unwrap();
        assert_eq!(book.due(&original, task.id), Some(later));
        task.text = "修改后的会议".into();
        doc.tasks[0] = task.clone();
        fs::write(&original, doc.to_json_string().unwrap()).unwrap();
        assert!(
            book.reconcile(&original, std::slice::from_ref(&task))
                .unwrap()
        );
        assert!(!book.deliver(now, |_| panic!("too early")).unwrap());
        fs::rename(&original, &moved).unwrap();
        assert!(
            !book
                .deliver(later, |_| panic!("do not use a copy"))
                .unwrap()
        );
        assert!(book.remap(&original, &moved).unwrap());
        assert_eq!(book.due(&original, task.id), None);
        assert_eq!(book.due(&moved, task.id), Some(later));
        assert!(!book.deliver(later, |_| false).unwrap());
        assert!(book.deliver(later, |text| text == task.text).unwrap());
        let mut book = TodoReminders::open(&root).unwrap();
        assert!(book.next_due().is_none());
        assert!(!book.deliver(later, |_| panic!("duplicate")).unwrap());
        book.set(&original, &task, Some(later)).unwrap();
        task.done = true;
        assert!(book.reconcile(&original, &[task]).unwrap());
        assert!(TodoReminders::open(&root).unwrap().next_due().is_none());
        fs::remove_file(root.join(FILE)).unwrap();
        fs::remove_file(copy).unwrap();
        fs::remove_file(moved).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
