//! Bounded rotating file logger (`TuckPane.log` + `.1`, 20 MiB cap) and sanitized panic hook.

use chrono::Utc;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use tracing_subscriber::{
    EnvFilter, fmt, fmt::MakeWriter, layer::SubscriberExt, util::SubscriberInitExt,
};
use tuckpane_core::models::AppPaths;
pub const MAX_LOG_FILE_BYTES: u64 = 20 * 1024 * 1024;
pub const REDACTED_HOME_PLACEHOLDER: &str = "<USER_HOME>";
pub fn backup_log_path(log_path: &Path) -> PathBuf {
    let mut os = log_path.as_os_str().to_os_string();
    os.push(".1");
    PathBuf::from(os)
}
struct Inner(PathBuf, u64, u64, Option<File>);
fn open_log(path: &Path, trunc: bool) -> io::Result<(File, u64)> {
    path.parent().map(fs::create_dir_all).transpose()?;
    let mut o = OpenOptions::new();
    o.create(true).write(trunc).truncate(trunc).append(!trunc);
    let f = o.open(path)?;
    let len = if trunc {
        0
    } else {
        f.metadata().map_or(0, |m| m.len())
    };
    Ok((f, len))
}
impl Inner {
    fn write_bytes(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.3.is_none() {
            let (f, len) = open_log(&self.0, false)?;
            (self.3, self.2) = (Some(f), len);
        }
        let inc = buf.len() as u64;
        if self.2 > 0 && self.2.saturating_add(inc) > self.1 {
            let _ = self.3.take().map(|mut f| f.flush());
            let bk = backup_log_path(&self.0);
            let _ = (fs::remove_file(&bk), fs::rename(&self.0, &bk));
            (self.3, self.2) = (Some(open_log(&self.0, true)?.0), 0);
        }
        let err = || io::Error::other("log file unavailable");
        self.3.as_mut().ok_or_else(err)?.write_all(buf)?;
        self.2 = self.2.saturating_add(inc);
        Ok(buf.len())
    }
}
#[derive(Clone)]
pub struct RotatingFileWriter(Arc<Mutex<Inner>>);
impl RotatingFileWriter {
    pub fn open(path: impl Into<PathBuf>, max_bytes: u64) -> io::Result<Self> {
        let path = path.into();
        let (f, size) = open_log(&path, false)?;
        let inner = Inner(path, max_bytes.max(1), size, Some(f));
        Ok(Self(Arc::new(Mutex::new(inner))))
    }
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn write_line_flushed(&self, line: &str) {
        let mut g = self.lock();
        let _ = g.write_bytes(line.as_bytes());
        let _ = (!line.ends_with('\n')).then(|| g.write_bytes(b"\n"));
        let _ = g.3.as_mut().map(Write::flush);
    }
}
impl Write for RotatingFileWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.lock().write_bytes(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.lock().3.as_mut().map_or(Ok(()), Write::flush)
    }
}
impl<'a> MakeWriter<'a> for RotatingFileWriter {
    type Writer = Self;
    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}
fn env_filter() -> EnvFilter {
    EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"))
}
pub fn init_stderr_only_tracing() {
    let f = env_filter();
    let _ = fmt().with_env_filter(f).with_target(false).try_init();
}
pub fn init_logging(paths: &AppPaths) -> Option<RotatingFileWriter> {
    let w = RotatingFileWriter::open(paths.log_path(), MAX_LOG_FILE_BYTES).ok();
    let err = fmt::layer().with_target(false).with_writer(io::stderr);
    let fl = w.as_ref().map(|w| {
        fmt::layer()
            .with_ansi(false)
            .with_target(true)
            .with_writer(w.clone())
    });
    let r = tracing_subscriber::registry().with(env_filter());
    let _ = r.with(err).with(fl).try_init();
    install_sanitized_panic_hook(w.clone());
    w
}
pub fn install_sanitized_panic_hook(writer: Option<RotatingFileWriter>) {
    let home = dirs::home_dir().or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from));
    std::panic::set_hook(Box::new(move |info| {
        let line = format_panic_line(info, home.as_deref());
        let _ = writer.as_ref().map(|w| w.write_line_flushed(&line));
        eprint!("{line}");
    }));
}
fn format_panic_line(info: &PanicHookInfo<'_>, home: Option<&Path>) -> String {
    let cur = std::thread::current();
    let th = cur.name().unwrap_or("unnamed");
    let loc = match info.location() {
        Some(l) => {
            let f = sanitize_user_paths(l.file(), home);
            format!("{f}:{}:{}", l.line(), l.column())
        }
        None => "<unknown>".into(),
    };
    let p = info.payload();
    let s = p.downcast_ref::<&str>().copied();
    let raw = s.or_else(|| p.downcast_ref::<String>().map(String::as_str));
    let msg = sanitize_user_paths(raw.unwrap_or("non-string panic payload"), home);
    format!(
        "[PANIC] {} thread={th} at {loc}: {msg}\n",
        Utc::now().to_rfc3339()
    )
}
pub fn sanitize_user_paths(input: &str, home_dir: Option<&Path>) -> String {
    let Some(home) = home_dir else {
        return input.into();
    };
    let raw = home.to_string_lossy();
    let t = raw.trim().trim_end_matches(['\\', '/']);
    if t.is_empty() {
        return input.into();
    }
    let (bs, sl) = (t.replace('/', "\\"), t.replace('\\', "/"));
    let out = replace_ci(input, &bs, REDACTED_HOME_PLACEHOLDER);
    if sl != bs {
        replace_ci(&out, &sl, REDACTED_HOME_PLACEHOLDER)
    } else {
        out
    }
}
fn replace_ci(hay: &str, needle: &str, repl: &str) -> String {
    let low = |s: &str| {
        s.chars()
            .map(|c| c.to_lowercase().next().unwrap_or(c))
            .collect::<Vec<_>>()
    };
    let (nl, hc) = (low(needle), hay.chars().collect::<Vec<_>>());
    let n = nl.len();
    if n == 0 || hc.len() < n {
        return hay.into();
    }
    let (hl, mut out, mut i) = (low(hay), String::with_capacity(hay.len()), 0);
    while i < hc.len() {
        if i + n <= hc.len() && hl[i..i + n] == nl[..] {
            out.push_str(repl);
            i += n;
        } else {
            out.push(hc[i]);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotating_writer_and_path_sanitization() {
        let dir = std::env::temp_dir().join(format!("tp-log-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let log = AppPaths::from_test_root(&dir).log_path();
        let w = RotatingFileWriter::open(&log, 128).expect("open");
        for i in 0..8 {
            w.write_line_flushed(&format!("line-{i:02}-0123456789abcdef0123456789abcdef"));
        }
        assert!(
            log.is_file()
                && backup_log_path(&log).is_file()
                && fs::metadata(&log).unwrap().len() <= 128
        );
        assert!(fs::read_to_string(&log).unwrap().contains("line-07"));
        let _ = fs::remove_dir_all(&dir);
        let raw =
            r"panic at C:\Users\Alice示例\TuckPane\src\main.rs and c:/users/alice示例/AppData";
        let out = sanitize_user_paths(raw, Some(Path::new(r"C:\Users\Alice示例")));
        assert_eq!(
            out,
            r"panic at <USER_HOME>\TuckPane\src\main.rs and <USER_HOME>/AppData"
        );
    }
}
