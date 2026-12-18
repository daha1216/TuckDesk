//! Auto-organize file operations. Never replace an existing destination, never
//! recursively delete a directory, and never undo an unrecognized change.
use crate::error::{pcw, to_wide_null};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use std::path::Path;
use windows::Win32::Foundation::{FILETIME, HANDLE};
use windows::Win32::Storage::FileSystem::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileIdentity {
    volume: u32,
    index: u64,
    created: u64,
    written: u64,
    size: u64,
}

fn open(path: &Path, delete: bool) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0 | if delete { DELETE.0 } else { 0 })
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
}

fn stamp(time: FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

impl FileIdentity {
    /// Folder timestamps change whenever children are added or removed.
    pub fn same_object(self, other: Self) -> bool {
        (self.volume, self.index, self.created) == (other.volume, other.index, other.created)
    }
    pub fn read(path: &Path) -> io::Result<Self> {
        Self::from_file(&open(path, false)?)
    }
    /// A metadata-only open can succeed even when the writer denies all sharing.
    /// Request data access without reading bytes, so in-flight downloads wait.
    pub fn read_for_organize(path: &Path) -> io::Result<Self> {
        use std::os::windows::fs::MetadataExt;
        let file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES.0 | FILE_READ_DATA.0)
            .share_mode(FILE_SHARE_READ.0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(path)?;
        if file.metadata()?.file_attributes() & (FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0)
            != 0
        {
            return Err(io::Error::other("protected file"));
        }
        Self::from_file(&file)
    }

    /// Include the identity of a directory for rename/undo only. The deletion
    /// path still accepts regular files exclusively and never follows a link.
    pub fn read_for_move(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES.0)
            .share_mode(FILE_SHARE_READ.0)
            .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
            .open(path)?;
        Self::from_handle(&file, true)
    }
    fn from_file(file: &File) -> io::Result<Self> {
        Self::from_handle(file, false)
    }
    fn from_handle(file: &File, allow_directory: bool) -> io::Result<Self> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // The borrowed file owns this handle for the entire call.
        unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }
            .map_err(io::Error::other)?;
        let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
        if index == 0
            || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
            || (!allow_directory && info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0)
        {
            return Err(io::Error::other("not an identifiable regular file"));
        }
        Ok(Self {
            volume: info.dwVolumeSerialNumber,
            index,
            created: stamp(info.ftCreationTime),
            written: stamp(info.ftLastWriteTime),
            size: (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow),
        })
    }
    pub fn remove_if_same(self, path: &Path) -> io::Result<bool> {
        let file = open(path, true)?;
        if Self::from_file(&file)? != self {
            return Ok(false);
        }
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        // Delete only through the exact handle checked above, even if the name changes.
        unsafe {
            SetFileInformationByHandle(
                HANDLE(file.as_raw_handle()),
                FileDispositionInfo,
                (&raw const disposition).cast(),
                std::mem::size_of_val(&disposition) as u32,
            )
        }
        .map_err(io::Error::other)?;
        Ok(true)
    }
}

pub fn move_without_replace(src: &Path, dst: &Path) -> io::Result<()> {
    let (from, to) = (to_wide_null(src), to_wide_null(dst));
    // MOVEFILE_COPY_ALLOWED delegates cross-volume file copying to Windows.
    // Directories can only be renamed on the same volume. Never copy a tree
    // and then delete it recursively when one item may be locked or skipped.
    let flags = if src.is_dir() {
        MOVE_FILE_FLAGS(0)
    } else {
        MOVEFILE_COPY_ALLOWED | MOVEFILE_WRITE_THROUGH
    };
    unsafe { MoveFileExW(pcw(&from), pcw(&to), flags) }.map_err(io::Error::other)?;
    if src.try_exists()? {
        // Windows can report a successful copy when source deletion failed.
        // Leave both copies intact and don't add an unsafe undo entry.
        return Err(io::Error::other("source was retained after copying"));
    }
    Ok(())
}

/// Atomic destination claim, including when a different process wins a name race.
pub fn copy_file_without_replace(src: &Path, dst: &Path) -> io::Result<()> {
    let (s, d) = (to_wide_null(src), to_wide_null(dst));
    unsafe { CopyFileW(pcw(&s), pcw(&d), true) }.map_err(io::Error::other)
}
