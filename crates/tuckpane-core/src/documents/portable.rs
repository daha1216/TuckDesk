//! Portable `.tucknote`/`.tucktodo` JSON v1 schemas, `TodoRules`, and atomic `DocumentStore`.

use crate::documents::html::NoteDoc;
use crate::models::NoteTheme;
use crate::models::store::move_with_retry;
use chrono::{DateTime, Duration, FixedOffset, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use uuid::Uuid;
pub const NOTE_FORMAT: &str = "TuckPane.Note";
pub const NOTE_VERSION: i32 = 1;
pub const TODO_FORMAT: &str = "TuckPane.Todo";
pub const TODO_VERSION: i32 = 1;
pub const NOTE_MIN_FONT_SIZE: f64 = 8.0;
pub const NOTE_MAX_FONT_SIZE: f64 = 48.0;
pub const NOTE_MAX_HTML_LENGTH: usize = 64 * 1024 * 1024;
pub const MAX_PORTABLE_FILE_BYTES: u64 = 64 * 1024 * 1024;
const TEMP_PREFIX: &str = ".tuckpane-doc-";
thiserror_enum! {
    pub enum DocumentError {
        "unknown portable document format: {0}" => UnknownFormat(String),
        "unsupported portable document version: {0}" => UnsupportedVersion(i32),
        "invalid font size: {0}" => InvalidFontSize(f64),
        "portable note HTML exceeds 64 MiB limit" => HtmlTooLarge,
        "portable document exceeds 64 MiB file limit" => FileTooLarge,
        "invalid portable window placement" => InvalidPlacement,
        "invalid or duplicate task ID" => InvalidTaskId,
        "invalid or unnormalized task text" => InvalidTaskText,
        "task done flag and completion timestamp are inconsistent" => InvalidCompletionState,
        "JSON parse/serialize error: {0}" => Json(#[from] serde_json::Error),
        "I/O error: {0}" => Io(#[from] std::io::Error),
        "unable to allocate unique filename in target directory" => NameCollisionExhausted,
        "document file was moved or deleted: {0}" => MissingFile(String),
    }
}
fn de_req_null<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    Option::<T>::deserialize(d)
}
fn de_utc<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<DateTime<Utc>>, D::Error> {
    let Some(t) = Option::<String>::deserialize(d)? else {
        return Ok(None);
    };
    let p = DateTime::<FixedOffset>::parse_from_rfc3339(&t)
        .map_err(|_| serde::de::Error::custom("completedAtUtc must be valid RFC 3339 UTC"))?;
    if p.offset().local_minus_utc() != 0 {
        return Err(serde::de::Error::custom(
            "completedAtUtc must have zero UTC offset",
        ));
    }
    Ok(Some(p.with_timezone(&Utc)))
}
fn validate_hdr(
    fmt: &str,
    exp_fmt: &str,
    ver: i32,
    exp_ver: i32,
    font: f64,
) -> Result<(), DocumentError> {
    if fmt != exp_fmt {
        return Err(DocumentError::UnknownFormat(fmt.into()));
    }
    if ver != exp_ver {
        return Err(DocumentError::UnsupportedVersion(ver));
    }
    if !font.is_finite() || !(NOTE_MIN_FONT_SIZE..=NOTE_MAX_FONT_SIZE).contains(&font) {
        return Err(DocumentError::InvalidFontSize(font));
    }
    Ok(())
}
pub_structs! {
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct PortableNotePlacement { pub monitor_device: String, pub x_dip: f64, pub y_dip: f64, pub width_dip: f64, pub height_dip: f64 }
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct PortableNoteDocument {
        pub format: String, pub version: i32, pub theme: NoteTheme, pub font_size: f64,
        pub show_ruled_lines: bool,
        #[serde(deserialize_with = "de_req_null")] pub placement: Option<PortableNotePlacement>,
        pub html: String,
    }
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct PortableTodoTask {
        pub id: Uuid, pub text: String, pub done: bool,
        #[serde(deserialize_with = "de_utc")] pub completed_at_utc: Option<DateTime<Utc>>,
    }
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct PortableTodoDocument {
        pub format: String, pub version: i32, pub theme: NoteTheme, pub font_size: f64,
        #[serde(deserialize_with = "de_req_null")] pub placement: Option<PortableNotePlacement>,
        pub tasks: Vec<PortableTodoTask>,
    }
}
impl Default for PortableNotePlacement {
    fn default() -> Self {
        Self {
            monitor_device: String::new(),
            x_dip: 0.0,
            y_dip: 0.0,
            width_dip: 360.0,
            height_dip: 300.0,
        }
    }
}
impl PortableNotePlacement {
    pub fn validate(&self, min_h: f64) -> Result<(), DocumentError> {
        let fin = [self.x_dip, self.y_dip, self.width_dip, self.height_dip]
            .iter()
            .all(|v| v.is_finite());
        if !fin
            || !(280.0..=1600.0).contains(&self.width_dip)
            || !(min_h..=1200.0).contains(&self.height_dip)
        {
            return Err(DocumentError::InvalidPlacement);
        }
        Ok(())
    }
}
impl Default for PortableNoteDocument {
    fn default() -> Self {
        Self {
            format: NOTE_FORMAT.into(),
            version: NOTE_VERSION,
            theme: NoteTheme::RainBlue,
            font_size: 14.0,
            show_ruled_lines: false,
            placement: None,
            html: String::new(),
        }
    }
}
impl PortableNoteDocument {
    pub fn new(theme: NoteTheme) -> Self {
        Self {
            theme,
            ..Self::default()
        }
    }
    pub fn validate(&self) -> Result<(), DocumentError> {
        validate_hdr(
            &self.format,
            NOTE_FORMAT,
            self.version,
            NOTE_VERSION,
            self.font_size,
        )?;
        if self.html.len() > NOTE_MAX_HTML_LENGTH {
            return Err(DocumentError::HtmlTooLarge);
        }
        if let Some(p) = &self.placement {
            p.validate(220.0)?;
        }
        Ok(())
    }
    pub fn from_json_str(json: &str) -> Result<Self, DocumentError> {
        let doc: Self = serde_json::from_str(json)?;
        doc.validate()?;
        Ok(doc)
    }
    pub fn to_json_string(&self) -> Result<String, DocumentError> {
        self.validate()?;
        Ok(serde_json::to_string(self)?)
    }
    pub fn to_rich_doc(&self) -> NoteDoc {
        NoteDoc::from_html(&self.html)
    }
}
impl PortableTodoTask {
    pub fn new(text: String) -> Self {
        Self {
            id: Uuid::new_v4(),
            text,
            done: false,
            completed_at_utc: None,
        }
    }
}
impl Default for PortableTodoDocument {
    fn default() -> Self {
        Self {
            format: TODO_FORMAT.into(),
            version: TODO_VERSION,
            theme: NoteTheme::RainBlue,
            font_size: 14.0,
            placement: None,
            tasks: Vec::new(),
        }
    }
}
impl PortableTodoDocument {
    pub fn new(theme: NoteTheme) -> Self {
        Self {
            theme,
            ..Self::default()
        }
    }
    pub fn validate(&self) -> Result<(), DocumentError> {
        validate_hdr(
            &self.format,
            TODO_FORMAT,
            self.version,
            TODO_VERSION,
            self.font_size,
        )?;
        let mut ids = HashSet::with_capacity(self.tasks.len());
        for t in &self.tasks {
            if t.id.is_nil() || !ids.insert(t.id) {
                return Err(DocumentError::InvalidTaskId);
            }
            let n = TodoRules::normalize_text(&t.text);
            if n.is_empty() || n != t.text {
                return Err(DocumentError::InvalidTaskText);
            }
            if t.done != t.completed_at_utc.is_some() {
                return Err(DocumentError::InvalidCompletionState);
            }
        }
        if let Some(p) = &self.placement {
            p.validate(340.0)?;
        }
        Ok(())
    }
    pub fn from_json_str(json: &str) -> Result<Self, DocumentError> {
        let doc: Self = serde_json::from_str(json)?;
        doc.validate()?;
        Ok(doc)
    }
    pub fn to_json_string(&self) -> Result<String, DocumentError> {
        self.validate()?;
        Ok(serde_json::to_string(self)?)
    }
}
pub struct TodoRules;
impl TodoRules {
    pub const COMPLETION_DELAY_MS: i64 = 3000;
    pub const FADE_DURATION_MS: i64 = 260;
    pub fn normalize_text(text: &str) -> String {
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }
    pub fn add<'a>(
        doc: &'a mut PortableTodoDocument,
        text: &str,
    ) -> Result<&'a PortableTodoTask, DocumentError> {
        let norm = Self::normalize_text(text);
        if norm.is_empty() {
            return Err(DocumentError::InvalidTaskText);
        }
        doc.tasks.push(PortableTodoTask::new(norm));
        doc.tasks.last().ok_or(DocumentError::InvalidTaskText)
    }
    pub fn update_text(task: &mut PortableTodoTask, text: &str) -> bool {
        let norm = Self::normalize_text(text);
        if norm.is_empty() || norm == task.text {
            return false;
        }
        task.text = norm;
        true
    }
    pub fn set_done(task: &mut PortableTodoTask, done: bool, now: DateTime<Utc>) {
        (task.done, task.completed_at_utc) = (done, done.then_some(now));
    }
    pub fn delete(doc: &mut PortableTodoDocument, id: Uuid) -> bool {
        let before = doc.tasks.len();
        doc.tasks.retain(|t| t.id != id);
        doc.tasks.len() != before
    }
    pub fn move_task(doc: &mut PortableTodoDocument, id: Uuid, target: usize) -> bool {
        if doc.tasks.len() < 2 {
            return false;
        }
        let Some(src) = doc.tasks.iter().position(|t| t.id == id) else {
            return false;
        };
        let dst = target.min(doc.tasks.len() - 1);
        if src == dst {
            return false;
        }
        let t = doc.tasks.remove(src);
        doc.tasks.insert(dst, t);
        true
    }
    pub fn remove_expired(doc: &mut PortableTodoDocument, now: DateTime<Utc>) -> usize {
        let (delay, before) = (
            Duration::milliseconds(Self::COMPLETION_DELAY_MS),
            doc.tasks.len(),
        );
        doc.tasks
            .retain(|t| !(t.done && t.completed_at_utc.is_some_and(|c| now - c >= delay)));
        before - doc.tasks.len()
    }
    pub fn get_opacity(task: &PortableTodoTask, now: DateTime<Utc>) -> f64 {
        let (true, Some(c)) = (task.done, task.completed_at_utc) else {
            return 1.0;
        };
        let el = (now - c).num_milliseconds() as f64;
        let st = (Self::COMPLETION_DELAY_MS - Self::FADE_DURATION_MS) as f64;
        if el <= st {
            1.0
        } else if el >= Self::COMPLETION_DELAY_MS as f64 {
            0.0
        } else {
            1.0 - (el - st) / Self::FADE_DURATION_MS as f64
        }
    }
}
pub struct DocumentStore;
impl DocumentStore {
    getters! {
        pub fn load_note(path: &Path) -> Result<PortableNoteDocument, DocumentError> = read_bounded(path).and_then(|j| PortableNoteDocument::from_json_str(&j));
        pub fn save_note(path: &Path, doc: &PortableNoteDocument) -> Result<(), DocumentError> = save_existing(path, doc.to_json_string()?);
        pub fn create_note(dir: &Path, name: &str, doc: &PortableNoteDocument) -> Result<PathBuf, DocumentError> = create_doc(dir, &create_portable_note_filename(name), doc.to_json_string()?);
        pub fn load_todo(path: &Path) -> Result<PortableTodoDocument, DocumentError> = read_bounded(path).and_then(|j| PortableTodoDocument::from_json_str(&j));
        pub fn save_todo(path: &Path, doc: &PortableTodoDocument) -> Result<(), DocumentError> = save_existing(path, doc.to_json_string()?);
        pub fn create_todo(dir: &Path, name: &str, doc: &PortableTodoDocument) -> Result<PathBuf, DocumentError> = create_doc(dir, &create_portable_todo_filename(name), doc.to_json_string()?);
    }
}
fn read_bounded(path: &Path) -> Result<String, DocumentError> {
    if fs::metadata(path)?.len() > MAX_PORTABLE_FILE_BYTES {
        return Err(DocumentError::FileTooLarge);
    }
    Ok(fs::read_to_string(path)?)
}
fn save_existing(path: &Path, json: String) -> Result<(), DocumentError> {
    let miss = || DocumentError::MissingFile(path.to_string_lossy().into_owned());
    if !path.exists() {
        return Err(miss());
    }
    let bytes = json.into_bytes();
    if bytes.len() as u64 > MAX_PORTABLE_FILE_BYTES {
        return Err(DocumentError::FileTooLarge);
    }
    let tmp = write_temp_new(path.parent().ok_or_else(miss)?, &bytes)?;
    Ok(move_with_retry(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })?)
}
fn create_doc(dir: &Path, filename: &str, json: String) -> Result<PathBuf, DocumentError> {
    let bytes = json.into_bytes();
    if bytes.len() as u64 > MAX_PORTABLE_FILE_BYTES {
        return Err(DocumentError::FileTooLarge);
    }
    if !dir.is_dir() {
        return Err(DocumentError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "dir missing",
        )));
    }
    let req = dir.join(filename);
    let stem = req
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = req
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    for attempt in 0..128 {
        let cand = if attempt == 0 && !req.exists() {
            req.clone()
        } else {
            let mut n = attempt.max(2);
            loop {
                let p = dir.join(format!("{stem} ({n}){ext}"));
                if !p.exists() {
                    break p;
                }
                n += 1;
            }
        };
        let tmp = write_temp_new(dir, &bytes)?;
        match fs::rename(&tmp, &cand) {
            Ok(()) => return Ok(cand),
            Err(_) if cand.exists() => {
                let _ = fs::remove_file(&tmp);
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                return Err(DocumentError::Io(e));
            }
        }
    }
    Err(DocumentError::NameCollisionExhausted)
}
getters! {
    pub fn create_portable_note_filename(name: &str) -> String = create_portable_filename(name, "便签", ".tucknote");
    pub fn create_portable_todo_filename(name: &str) -> String = create_portable_filename(name, "待办", ".tucktodo");
}
pub fn is_reserved_windows_device_name(name: &str) -> bool {
    let u = name.trim_end_matches([' ', '.']).to_ascii_uppercase();
    matches!(
        u.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$" | "CONIN$" | "CONOUT$"
    ) || (u.len() == 4
        && (b'1'..=b'9').contains(&u.as_bytes()[3])
        && (u.starts_with("COM") || u.starts_with("LPT")))
}
fn create_portable_filename(name: &str, fallback: &str, ext: &str) -> String {
    let base = if name.trim().is_empty() {
        fallback
    } else {
        name.trim()
    };
    let clean = |s: &str| s.trim_end_matches([' ', '.']).to_string();
    let mut safe: String = clean(
        &base
            .chars()
            .map(|c| {
                if (c as u32) < 0x20
                    || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
                {
                    '_'
                } else {
                    c
                }
            })
            .collect::<String>(),
    );
    if safe.chars().count() > 120 {
        safe = clean(&safe.chars().take(120).collect::<String>());
    }
    if safe.is_empty() {
        safe = fallback.into();
    }
    if is_reserved_windows_device_name(safe.split('.').next().unwrap_or(&safe)) {
        safe.insert(0, '_');
    }
    format!("{safe}{ext}")
}
fn write_temp_new(dir: &Path, bytes: &[u8]) -> Result<PathBuf, DocumentError> {
    let tmp = dir.join(format!("{TEMP_PREFIX}{}.tmp", Uuid::new_v4().simple()));
    let mut f = OpenOptions::new().create_new(true).write(true).open(&tmp)?;
    f.write_all(bytes)?;
    f.flush()?;
    f.sync_all()?;
    Ok(tmp)
}
