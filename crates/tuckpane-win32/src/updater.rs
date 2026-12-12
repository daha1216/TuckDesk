//! Native Windows WinHTTP release updater: distribution detection, GitHub Releases check,
//! cancellable streaming download with SHA-256 verification, config backup, and Shell launch.

use crate::error::{pcw, same_path_icase, to_wide_null, wide_slice_to_string};
use crate::shell_launch::{launch_with_shell, reveal_in_explorer};
use chrono::Local;
use sha2::{Digest, Sha256};
use std::cmp::Ordering as CmpOrdering;
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::ERROR_NO_MORE_ITEMS;
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegEnumKeyExW,
    RegOpenKeyExW, RegQueryValueExW,
};
use windows::core::{PCWSTR, PWSTR};

pub const DEFAULT_RELEASE_REPO: &str = "daha1216/TuckDesk";

const USER_AGENT: &str = "TuckDesk";
const GITHUB_ACCEPT: &str = "Accept: application/vnd.github+json\r\n";
const HTTP_TIMEOUT_MS: i32 = 10_000;
const MAX_REDIRECTS: usize = 10;
const MAX_TEXT_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const STREAM_BUF_BYTES: usize = 32 * 1024;
const HKCU_UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";

#[derive(Debug, Clone)]
pub struct ReleaseCheckResult {
    pub latest_version: String,
    pub has_update: bool,
    pub release_notes: String,
    pub asset_name: Option<String>,
    pub download_url: Option<String>,
    pub sha256_url: Option<String>,
    pub html_url: String,
}

struct WinHttpGuard(*mut c_void);

impl Drop for WinHttpGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            let _ = unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

struct HkeyGuard(HKEY);

impl Drop for HkeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { RegCloseKey(self.0) };
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedUrl {
    https: bool,
    host: String,
    port: u16,
    path_and_query: String,
}

/// Returns `true` when running from an installed distribution (`unins000.exe` next to exe or
/// an `HKCU\...\Uninstall\*` entry whose `InstallLocation` matches the executable directory).
pub fn detect_installed_distribution() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(dir) = exe.parent() else {
        return false;
    };
    detect_installed_in_dir(dir, true)
}

fn detect_installed_in_dir(exe_dir: &Path, check_registry: bool) -> bool {
    if exe_dir.join("unins000.exe").is_file() {
        return true;
    }
    if !check_registry {
        return false;
    }
    let abs_dir = std::path::absolute(exe_dir).unwrap_or_else(|_| exe_dir.to_path_buf());
    check_hkcu_uninstall_location(&abs_dir)
}

fn check_hkcu_uninstall_location(exe_dir: &Path) -> bool {
    let root_w = to_wide_null(HKCU_UNINSTALL_KEY);
    let mut root_h = HKEY::default();
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            pcw(&root_w),
            Some(0),
            KEY_READ,
            &mut root_h,
        )
    }
    .is_err()
    {
        return false;
    }
    let root_guard = HkeyGuard(root_h);
    let val_w = to_wide_null("InstallLocation");
    let mut name_buf = vec![0u16; 512];
    let mut data_buf = vec![0u8; 4096];
    let mut idx = 0u32;
    loop {
        let mut name_len = name_buf.len() as u32;
        let status = unsafe {
            RegEnumKeyExW(
                root_guard.0,
                idx,
                Some(PWSTR::from_raw(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            )
        };
        if status == ERROR_NO_MORE_ITEMS || status.is_err() {
            break;
        }
        idx += 1;
        let sub_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        let sub_w = to_wide_null(&sub_name);
        let mut sub_h = HKEY::default();
        if unsafe { RegOpenKeyExW(root_guard.0, pcw(&sub_w), Some(0), KEY_READ, &mut sub_h) }
            .is_err()
        {
            continue;
        }
        let sub_guard = HkeyGuard(sub_h);
        let mut vtype = REG_VALUE_TYPE::default();
        let mut dlen = data_buf.len() as u32;
        let q = unsafe {
            RegQueryValueExW(
                sub_guard.0,
                pcw(&val_w),
                None,
                Some(&mut vtype),
                Some(data_buf.as_mut_ptr()),
                Some(&mut dlen),
            )
        };
        if q.is_ok() && vtype == REG_SZ && dlen >= 2 {
            let ws: Vec<u16> = data_buf[..dlen as usize]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            let loc = wide_slice_to_string(&ws);
            let trimmed = loc.trim().trim_matches('"');
            if !trimmed.is_empty() {
                let loc_path = Path::new(trimmed);
                let abs_loc =
                    std::path::absolute(loc_path).unwrap_or_else(|_| loc_path.to_path_buf());
                if same_path_icase(&abs_loc, exe_dir) {
                    return true;
                }
            }
        }
    }
    false
}

/// Stable builds use GitHub's latest stable release. Preview builds also
/// consider published previews, including when no stable release exists.
pub fn check_latest_github_release(
    current_version: &str,
    repo: &str,
) -> std::result::Result<ReleaseCheckResult, String> {
    let repo = repo.trim();
    let repo = if repo.is_empty() {
        DEFAULT_RELEASE_REPO
    } else {
        repo
    };
    let endpoint = if is_preview_build(current_version) {
        "releases?per_page=30"
    } else {
        "releases/latest"
    };
    let url = format!("https://api.github.com/repos/{repo}/{endpoint}");
    let cancel = AtomicBool::new(false);
    let body = http_get_string(&url, Some(GITHUB_ACCEPT), &cancel)?;
    parse_github_release_json(
        current_version,
        repo,
        &body,
        detect_installed_distribution(),
    )
}

/// Copies `state.json` to `{updates_dir}/config-backups/{YYYYMMDD-HHMMSS}-{version}/state.json`.
pub fn backup_config_for_update(
    state_path: &Path,
    updates_dir: &Path,
    version: &str,
) -> std::result::Result<PathBuf, String> {
    if !state_path.is_file() {
        return Err(format!(
            "state file does not exist: {}",
            state_path.display()
        ));
    }
    let ts = Local::now().format("%Y%m%d-%H%M%S").to_string();
    let safe_ver = sanitize_version_segment(version);
    let dir = updates_dir
        .join("config-backups")
        .join(format!("{ts}-{safe_ver}"));
    fs::create_dir_all(&dir)
        .map_err(|e| format!("failed to create backup directory {}: {e}", dir.display()))?;
    let dest = dir.join("state.json");
    fs::copy(state_path, &dest)
        .map_err(|e| format!("failed to copy state.json to {}: {e}", dest.display()))?;
    Ok(dest)
}

/// Only produced by verification against a named entry in the release manifest.
/// The path alone is never sufficient authorization for a deferred installer.
#[derive(Debug, Clone)]
pub struct VerifiedPackage {
    path: PathBuf,
    sha256: String,
}
impl VerifiedPackage {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn recheck(&self) -> std::result::Result<(), String> {
        let mut digest = Sha256::new();
        let mut file = File::open(&self.path).map_err(|e| e.to_string())?;
        std::io::copy(&mut file, &mut digest).map_err(|e| e.to_string())?;
        if hex::encode(digest.finalize()) != self.sha256 {
            return Err("Update package changed after verification".into());
        }
        Ok(())
    }
}

/// Streams a release asset to `dest_path` with progress/cancellation and a required SHA-256 check.
pub fn download_and_verify_release(
    url: &str,
    sha256_url: Option<&str>,
    dest_path: &Path,
    cancel: &AtomicBool,
    on_progress: impl Fn(f32),
) -> std::result::Result<VerifiedPackage, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    let sum_url = sha256_url
        .filter(|u| !u.trim().is_empty())
        .ok_or_else(|| "Release checksum manifest missing".to_owned())?;
    if let Some(parent) = dest_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create download dir {}: {e}", parent.display()))?;
    }
    let download_res = http_download_to_file(url, dest_path, cancel, &on_progress);
    let actual_sha256 = match download_res {
        Ok(hash) => hash,
        Err(err) => {
            let _ = fs::remove_file(dest_path);
            return Err(err);
        }
    };
    {
        if cancel.load(Ordering::Relaxed) {
            let _ = fs::remove_file(dest_path);
            return Err("cancelled".into());
        }
        let sums_text = match http_get_string(sum_url, None, cancel) {
            Ok(txt) => txt,
            Err(err) => {
                let _ = fs::remove_file(dest_path);
                return Err(err);
            }
        };
        let target_name = dest_path
            .file_name()
            .and_then(|n| n.to_str())
            .or_else(|| url_basename(url))
            .unwrap_or("");
        if let Err(err) = verify_sha256_against_sums(&actual_sha256, target_name, &sums_text) {
            let _ = fs::remove_file(dest_path);
            return Err(err);
        }
    }
    on_progress(1.0);
    Ok(VerifiedPackage {
        path: dest_path.to_path_buf(),
        sha256: actual_sha256,
    })
}

/// Launches a downloaded `.exe` installer via ShellExecute or reveals `.zip` in Explorer.
pub fn launch_downloaded_update(path: &Path) -> std::result::Result<(), String> {
    if !path.exists() {
        return Err(format!("downloaded update not found: {}", path.display()));
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "exe" || ext == "msi" {
        launch_with_shell(path, None)
            .map(|_| ())
            .map_err(|e| format!("failed to launch installer: {e}"))
    } else {
        reveal_in_explorer(path).map_err(|e| format!("failed to reveal update package: {e}"))
    }
}

// -----------------------------------------------------------------------------
// WinHTTP Native Transport (System Proxy + TLS 1.2/1.3 + 10s Timeout + Redirects)
// -----------------------------------------------------------------------------

fn open_winhttp_session() -> std::result::Result<WinHttpGuard, String> {
    let agent = to_wide_null(USER_AGENT);
    let mut handle = unsafe {
        WinHttpOpen(
            pcw(&agent),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    };
    if handle.is_null() {
        handle = unsafe {
            WinHttpOpen(
                pcw(&agent),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        };
    }
    if handle.is_null() {
        return Err(format!(
            "WinHttpOpen failed: {}",
            windows::core::Error::from_thread()
        ));
    }
    let guard = WinHttpGuard(handle);
    let _ = unsafe {
        WinHttpSetTimeouts(
            guard.0,
            HTTP_TIMEOUT_MS,
            HTTP_TIMEOUT_MS,
            HTTP_TIMEOUT_MS,
            HTTP_TIMEOUT_MS,
        )
    };
    let tls_12_13: u32 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
    let tls_12_only: u32 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
    let tls_ok = unsafe {
        WinHttpSetOption(
            Some(guard.0),
            WINHTTP_OPTION_SECURE_PROTOCOLS,
            Some(&tls_12_13.to_ne_bytes()),
        )
    }
    .is_ok();
    if !tls_ok {
        let _ = unsafe {
            WinHttpSetOption(
                Some(guard.0),
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                Some(&tls_12_only.to_ne_bytes()),
            )
        };
    }
    Ok(guard)
}

struct OpenResponse {
    _session: WinHttpGuard,
    _connect: WinHttpGuard,
    request: WinHttpGuard,
    content_length: Option<u64>,
}

fn winhttp_open_get(
    url: &str,
    extra_headers: Option<&str>,
    cancel: &AtomicBool,
) -> std::result::Result<OpenResponse, String> {
    let session = open_winhttp_session()?;
    let mut current_url = url.to_string();
    let mut include_extra_headers = extra_headers.is_some();

    for _hop in 0..=MAX_REDIRECTS {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let parsed = parse_url(&current_url)?;
        let host_w = to_wide_null(&parsed.host);
        let connect_raw = unsafe { WinHttpConnect(session.0, pcw(&host_w), parsed.port, 0) };
        if connect_raw.is_null() {
            return Err(format!(
                "WinHttpConnect failed for {}: {}",
                parsed.host,
                windows::core::Error::from_thread()
            ));
        }
        let connect = WinHttpGuard(connect_raw);

        let verb_w = to_wide_null("GET");
        let path_w = to_wide_null(&parsed.path_and_query);
        let flags = if parsed.https {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let req_raw = unsafe {
            WinHttpOpenRequest(
                connect.0,
                pcw(&verb_w),
                pcw(&path_w),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                flags,
            )
        };
        if req_raw.is_null() {
            return Err(format!(
                "WinHttpOpenRequest failed: {}",
                windows::core::Error::from_thread()
            ));
        }
        let request = WinHttpGuard(req_raw);

        let disable_redirects = WINHTTP_DISABLE_REDIRECTS;
        let _ = unsafe {
            WinHttpSetOption(
                Some(request.0),
                WINHTTP_OPTION_DISABLE_FEATURE,
                Some(&disable_redirects.to_ne_bytes()),
            )
        };

        let hdr_w = extra_headers
            .filter(|_| include_extra_headers)
            .map(to_wide_null);
        let hdr_slice = hdr_w.as_deref().map(|w| &w[..w.len().saturating_sub(1)]);

        unsafe { WinHttpSendRequest(request.0, hdr_slice, None, 0, 0, 0) }
            .map_err(|e| format!("WinHttpSendRequest failed: {e}"))?;
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        unsafe { WinHttpReceiveResponse(request.0, std::ptr::null_mut()) }
            .map_err(|e| format!("WinHttpReceiveResponse failed: {e}"))?;

        let status = query_status_code(request.0)?;
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let location = query_header_string(request.0, WINHTTP_QUERY_LOCATION)
                .ok_or_else(|| format!("HTTP {status} redirect without Location header"))?;
            let next_url = resolve_redirect_url(&parsed, &location)?;
            if next_url_changed_host(&parsed, &next_url) {
                include_extra_headers = false;
            }
            current_url = next_url;
            continue;
        }
        if !(200..300).contains(&status) {
            return Err(format!("HTTP request failed with status {status}"));
        }
        let content_length = query_header_string(request.0, WINHTTP_QUERY_CONTENT_LENGTH)
            .and_then(|s| s.trim().parse::<u64>().ok());
        return Ok(OpenResponse {
            _session: session,
            _connect: connect,
            request,
            content_length,
        });
    }
    Err(format!("too many HTTP redirects (>{MAX_REDIRECTS})"))
}

fn query_status_code(req: *mut c_void) -> std::result::Result<u32, String> {
    let mut status = 0u32;
    let mut len = std::mem::size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast::<c_void>()),
            &mut len,
            std::ptr::null_mut(),
        )
    }
    .map_err(|e| format!("WinHttpQueryHeaders(status) failed: {e}"))?;
    Ok(status)
}

fn query_header_string(req: *mut c_void, query_flag: u32) -> Option<String> {
    let mut byte_len = 0u32;
    let _ = unsafe {
        WinHttpQueryHeaders(
            req,
            query_flag,
            PCWSTR::null(),
            None,
            &mut byte_len,
            std::ptr::null_mut(),
        )
    };
    if byte_len == 0 || byte_len > 64 * 1024 {
        return None;
    }
    let wchar_len = (byte_len as usize).div_ceil(2) + 1;
    let mut buf = vec![0u16; wchar_len];
    let mut actual_bytes = (buf.len() * 2) as u32;
    unsafe {
        WinHttpQueryHeaders(
            req,
            query_flag,
            PCWSTR::null(),
            Some(buf.as_mut_ptr().cast::<c_void>()),
            &mut actual_bytes,
            std::ptr::null_mut(),
        )
    }
    .ok()?;
    let units = (actual_bytes as usize / 2).min(buf.len());
    Some(wide_slice_to_string(&buf[..units]))
}

fn http_get_string(
    url: &str,
    extra_headers: Option<&str>,
    cancel: &AtomicBool,
) -> std::result::Result<String, String> {
    let resp = winhttp_open_get(url, extra_headers, cancel)?;
    let mut data = Vec::new();
    let mut chunk = vec![0u8; STREAM_BUF_BYTES];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let mut avail = 0u32;
        unsafe { WinHttpQueryDataAvailable(resp.request.0, &mut avail) }
            .map_err(|e| format!("WinHttpQueryDataAvailable failed: {e}"))?;
        if avail == 0 {
            break;
        }
        let to_read = (avail as usize).min(chunk.len()) as u32;
        let mut read = 0u32;
        unsafe {
            WinHttpReadData(
                resp.request.0,
                chunk.as_mut_ptr().cast::<c_void>(),
                to_read,
                &mut read,
            )
        }
        .map_err(|e| format!("WinHttpReadData failed: {e}"))?;
        if read == 0 {
            break;
        }
        if data.len().saturating_add(read as usize) > MAX_TEXT_RESPONSE_BYTES {
            return Err("HTTP text response exceeded maximum allowed size".into());
        }
        data.extend_from_slice(&chunk[..read as usize]);
    }
    String::from_utf8(data).map_err(|e| format!("response is not valid UTF-8: {e}"))
}

fn http_download_to_file(
    url: &str,
    dest_path: &Path,
    cancel: &AtomicBool,
    on_progress: &impl Fn(f32),
) -> std::result::Result<String, String> {
    let resp = winhttp_open_get(url, None, cancel)?;
    let mut file = File::create(dest_path)
        .map_err(|e| format!("failed to create {}: {e}", dest_path.display()))?;
    let mut hasher = Sha256::new();
    let mut chunk = vec![0u8; STREAM_BUF_BYTES];
    let mut downloaded = 0u64;
    let total = resp.content_length.filter(|&n| n > 0);
    on_progress(0.0);

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let mut avail = 0u32;
        unsafe { WinHttpQueryDataAvailable(resp.request.0, &mut avail) }
            .map_err(|e| format!("WinHttpQueryDataAvailable failed: {e}"))?;
        if avail == 0 {
            break;
        }
        let to_read = (avail as usize).min(chunk.len()) as u32;
        let mut read = 0u32;
        unsafe {
            WinHttpReadData(
                resp.request.0,
                chunk.as_mut_ptr().cast::<c_void>(),
                to_read,
                &mut read,
            )
        }
        .map_err(|e| format!("WinHttpReadData failed: {e}"))?;
        if read == 0 {
            break;
        }
        let bytes = &chunk[..read as usize];
        file.write_all(bytes)
            .map_err(|e| format!("failed to write {}: {e}", dest_path.display()))?;
        hasher.update(bytes);
        downloaded = downloaded.saturating_add(read as u64);
        if let Some(total_bytes) = total {
            let ratio = (downloaded as f64 / total_bytes as f64).clamp(0.0, 1.0) as f32;
            on_progress(ratio);
        }
    }
    file.flush()
        .map_err(|e| format!("failed to flush {}: {e}", dest_path.display()))?;
    Ok(hex::encode(hasher.finalize()))
}

// -----------------------------------------------------------------------------
// Pure Parsing, SemVer, Asset Selection, URL & SHA-256 Logic (Unit Tested)
// -----------------------------------------------------------------------------

fn parse_url(raw: &str) -> std::result::Result<ParsedUrl, String> {
    let trimmed = raw.trim();
    let (https, rest, default_port) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r, 443u16)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r, 80u16)
    } else {
        return Err(format!("unsupported URL scheme: {trimmed}"));
    };
    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].to_string()),
        None => match rest.find('?') {
            Some(idx) => (&rest[..idx], format!("/{}", &rest[idx..])),
            None => (rest, "/".to_string()),
        },
    };
    if authority.is_empty() {
        return Err(format!("URL missing host: {trimmed}"));
    }
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let end = stripped
            .find(']')
            .ok_or_else(|| format!("malformed IPv6 host in URL: {trimmed}"))?;
        let h = &stripped[..end];
        let after = &stripped[end + 1..];
        let p = if let Some(port_s) = after.strip_prefix(':') {
            port_s
                .parse::<u16>()
                .map_err(|_| format!("invalid port in URL: {trimmed}"))?
        } else {
            default_port
        };
        (format!("[{h}]"), p)
    } else if let Some((h, port_s)) = authority.rsplit_once(':') {
        let p = port_s
            .parse::<u16>()
            .map_err(|_| format!("invalid port in URL: {trimmed}"))?;
        (h.to_string(), p)
    } else {
        (authority.to_string(), default_port)
    };
    if host.is_empty() {
        return Err(format!("URL host is empty: {trimmed}"));
    }
    Ok(ParsedUrl {
        https,
        host,
        port,
        path_and_query,
    })
}

fn resolve_redirect_url(base: &ParsedUrl, location: &str) -> std::result::Result<String, String> {
    let loc = location.trim();
    if loc.is_empty() {
        return Err("empty redirect Location header".into());
    }
    let scheme = if base.https { "https" } else { "http" };
    let default_port = if base.https { 443 } else { 80 };
    let origin = if base.port == default_port {
        format!("{scheme}://{}", base.host)
    } else {
        format!("{scheme}://{}:{}", base.host, base.port)
    };
    let resolved = if loc.starts_with("https://") || loc.starts_with("http://") {
        loc.to_string()
    } else if let Some(rest) = loc.strip_prefix("//") {
        format!("{scheme}://{rest}")
    } else if loc.starts_with('/') {
        format!("{origin}{loc}")
    } else {
        let base_path = base
            .path_and_query
            .split('?')
            .next()
            .unwrap_or("/")
            .rsplit_once('/')
            .map_or("/", |(dir, _)| dir);
        let prefix = if base_path.ends_with('/') {
            base_path.to_string()
        } else {
            format!("{base_path}/")
        };
        format!("{origin}{prefix}{loc}")
    };
    if base.https && resolved.starts_with("http://") {
        return Err("refused insecure HTTPS-to-HTTP redirect".into());
    }
    Ok(resolved)
}

fn next_url_changed_host(prev: &ParsedUrl, next_url: &str) -> bool {
    parse_url(next_url).is_ok_and(|next| {
        !next.host.eq_ignore_ascii_case(&prev.host)
            || next.port != prev.port
            || next.https != prev.https
    })
}

fn url_basename(url: &str) -> Option<&str> {
    let without_query = url.split(['?', '#']).next()?;
    let tail = without_query.rsplit('/').next()?;
    (!tail.is_empty()).then_some(tail)
}

fn sanitize_version_segment(version: &str) -> String {
    let cleaned: String = version
        .trim()
        .trim_start_matches(['v', 'V'])
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(['.', '_', '-']);
    if trimmed.is_empty() {
        "unknown".into()
    } else {
        trimmed.to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SemVer {
    core: Vec<u64>,
    pre: Option<String>,
}

fn parse_semver(raw: &str) -> Option<SemVer> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let without_build = trimmed.split('+').next().unwrap_or("");
    let (core_str, pre) = match without_build.split_once('-') {
        Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
        Some((c, _)) => (c, None),
        None => (without_build, None),
    };
    if core_str.is_empty() {
        return None;
    }
    let mut core = Vec::new();
    for part in core_str.split('.') {
        core.push(part.parse::<u64>().ok()?);
    }
    Some(SemVer { core, pre })
}

fn compare_prerelease(a: &str, b: &str) -> CmpOrdering {
    let mut ia = a.split('.');
    let mut ib = b.split('.');
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return CmpOrdering::Equal,
            (None, Some(_)) => return CmpOrdering::Less,
            (Some(_), None) => return CmpOrdering::Greater,
            (Some(sa), Some(sb)) => {
                let ord = match (sa.parse::<u64>(), sb.parse::<u64>()) {
                    (Ok(na), Ok(nb)) => na.cmp(&nb),
                    (Ok(_), Err(_)) => CmpOrdering::Less,
                    (Err(_), Ok(_)) => CmpOrdering::Greater,
                    (Err(_), Err(_)) => sa.cmp(sb),
                };
                if ord != CmpOrdering::Equal {
                    return ord;
                }
            }
        }
    }
}

fn compare_semver(a: &SemVer, b: &SemVer) -> CmpOrdering {
    let max_len = a.core.len().max(b.core.len());
    for i in 0..max_len {
        let va = a.core.get(i).copied().unwrap_or(0);
        let vb = b.core.get(i).copied().unwrap_or(0);
        match va.cmp(&vb) {
            CmpOrdering::Equal => {}
            non_eq => return non_eq,
        }
    }
    match (&a.pre, &b.pre) {
        (None, None) => CmpOrdering::Equal,
        (None, Some(_)) => CmpOrdering::Greater,
        (Some(_), None) => CmpOrdering::Less,
        (Some(pa), Some(pb)) => compare_prerelease(pa, pb),
    }
}

fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(cur), Some(lat)) => compare_semver(&lat, &cur) == CmpOrdering::Greater,
        _ => {
            let c = current.trim().trim_start_matches(['v', 'V']);
            let l = latest.trim().trim_start_matches(['v', 'V']);
            !l.is_empty() && l != c
        }
    }
}

fn select_release_assets(
    assets: &[(String, String)],
    prefer_installer: bool,
) -> (Option<(String, String)>, Option<String>) {
    let mut sha256_url: Option<String> = None;
    for (name, url) in assets {
        let lower = name.to_ascii_lowercase();
        if lower == "sha256sums.txt" {
            sha256_url = Some(url.clone());
            break;
        }
        if sha256_url.is_none() && lower.contains("sha256") && lower.ends_with(".txt") {
            sha256_url = Some(url.clone());
        }
    }

    if sha256_url.as_deref().is_none_or(|url| url.is_empty()) {
        return (None, None);
    }
    let mut best: Option<(i32, String, String)> = None;
    for (name, url) in assets {
        let Some(score) = score_windows_x64_asset(name, prefer_installer) else {
            continue;
        };
        if best.as_ref().is_none_or(|(bs, _, _)| score > *bs) {
            best = Some((score, name.clone(), url.clone()));
        }
    }
    (best.map(|(_, n, u)| (n, u)), sha256_url)
}

fn score_windows_x64_asset(name: &str, prefer_installer: bool) -> Option<i32> {
    let lower = name.to_ascii_lowercase();
    let is_exe = lower.ends_with(".exe");
    let is_zip = lower.ends_with(".zip");
    let is_msi = lower.ends_with(".msi");
    if !(is_exe || is_zip || is_msi) {
        return None;
    }
    const EXCLUDED_TOKENS: &[&str] = &[
        "arm64", "aarch64", "x86_32", "i686", "ia32", "win32", "32bit", "macos", "darwin", "osx",
        "linux", "ubuntu", "appimage", "symbols", "pdb", "debug", "source",
    ];
    if EXCLUDED_TOKENS.iter().any(|tok| lower.contains(tok)) {
        return None;
    }
    // Reject standalone `x86` when it is not `x86_64`
    if lower.contains("x86") && !lower.contains("x86_64") {
        return None;
    }

    if !lower.starts_with("tuckdesk-") && !lower.starts_with("tuckpane-") {
        return None;
    }
    if !lower
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        || !["x64", "amd64", "x86_64", "win64"]
            .iter()
            .any(|s| lower.contains(s))
    {
        return None;
    }
    let installer = is_msi || (is_exe && (lower.contains("setup") || lower.contains("installer")));
    let portable = is_zip && lower.contains("portable");
    if !(prefer_installer && installer || !prefer_installer && portable) {
        return None;
    }
    Some(i32::from(lower.starts_with("tuckdesk-")) * 2 + i32::from(is_exe))
}

fn is_preview_build(version: &str) -> bool {
    parse_semver(version).is_some_and(|v| v.pre.is_some())
}

fn newest_published_release(
    entries: &[serde_json::Value],
    previews: bool,
) -> Option<&serde_json::Value> {
    entries
        .iter()
        .filter_map(|entry| {
            if entry.get("draft")?.as_bool()? {
                return None;
            }
            let prerelease = entry.get("prerelease")?.as_bool()?;
            let version = parse_semver(entry.get("tag_name")?.as_str()?)?;
            if version.core.len() != 3 || (!previews && (prerelease || version.pre.is_some())) {
                return None;
            }
            Some((version, entry))
        })
        .max_by(|a, b| compare_semver(&a.0, &b.0))
        .map(|(_, entry)| entry)
}

fn parse_github_release_json(
    current_version: &str,
    repo: &str,
    body: &str,
    prefer_installer: bool,
) -> std::result::Result<ReleaseCheckResult, String> {
    let root: serde_json::Value = serde_json::from_str(body)
        .map_err(|e| format!("failed to parse GitHub release JSON: {e}"))?;
    let root = match root.as_array() {
        Some(entries) => newest_published_release(entries, is_preview_build(current_version))
            .ok_or_else(|| "No published TuckDesk release found".to_string())?,
        None => &root,
    };
    let raw_tag = root
        .get("tag_name")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "GitHub release JSON missing tag_name".to_string())?;
    let stripped = raw_tag.trim_start_matches(['v', 'V']);
    let latest_version = if stripped.is_empty() {
        raw_tag.to_string()
    } else {
        stripped.to_string()
    };
    let release_notes = root
        .get("body")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string();
    let html_url = root
        .get("html_url")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map_or_else(
            || format!("https://github.com/{repo}/releases"),
            ToString::to_string,
        );
    let assets: Vec<(String, String)> = root
        .get("assets")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let name = item.get("name")?.as_str()?.trim();
                    let url = item.get("browser_download_url")?.as_str()?.trim();
                    if name.is_empty() || url.is_empty() {
                        None
                    } else {
                        Some((name.to_string(), url.to_string()))
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    let (chosen_asset, sha256_url) = select_release_assets(&assets, prefer_installer);
    let (asset_name, download_url) = match chosen_asset {
        Some((n, u)) => (Some(n), Some(u)),
        None => (None, None),
    };
    let has_update = is_newer_version(current_version, &latest_version);

    Ok(ReleaseCheckResult {
        latest_version,
        has_update,
        release_notes,
        asset_name,
        download_url,
        sha256_url,
        html_url,
    })
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_expected_sha256(sums_text: &str, asset_filename: &str) -> Option<String> {
    let target = asset_filename.trim();
    let mut named: Option<String> = None;
    for raw_line in sums_text.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(first) = parts.next() else {
            continue;
        };
        if !is_valid_sha256_hex(first) {
            continue;
        }
        let rest = line[first.len()..].trim();
        if rest.is_empty() {
            continue;
        }
        let entry_name = rest
            .trim_start_matches('*')
            .trim_start_matches("./")
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(rest);
        if !target.is_empty() && entry_name.eq_ignore_ascii_case(target) {
            if named.is_some() {
                return None;
            }
            named = Some(first.to_ascii_lowercase());
        }
    }
    named
}

fn verify_sha256_against_sums(
    actual_hex: &str,
    asset_filename: &str,
    sums_text: &str,
) -> std::result::Result<(), String> {
    let expected = parse_expected_sha256(sums_text, asset_filename).ok_or_else(|| {
        format!("SHA256SUMS.txt does not contain an entry for `{asset_filename}`")
    })?;
    if actual_hex.eq_ignore_ascii_case(&expected) {
        Ok(())
    } else {
        Err(format!(
            "SHA-256 mismatch for `{asset_filename}`: expected {expected}, got {actual_hex}"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::test_temp_dir;

    #[test]
    fn semver_comparison_handles_tags_prereleases_and_segments() {
        assert!(is_newer_version("0.1.0", "0.2.0"));
        assert!(is_newer_version("v0.1.0", "v0.1.1"));
        assert!(is_newer_version("0.9.9", "1.0.0"));
        assert!(is_newer_version("0.1.0-beta.1", "0.1.0"));
        assert!(is_newer_version("0.1.0-alpha.2", "0.1.0-alpha.10"));
        assert!(is_newer_version("0.1.0", "0.1.0.1"));
        assert!(!is_newer_version("0.2.0", "0.2.0"));
        assert!(!is_newer_version("0.2.0", "v0.1.9"));
        assert!(!is_newer_version("0.2.0", "0.2.0-rc.1"));
        assert!(!is_newer_version("1.2.3+build.5", "1.2.3+build.9"));
    }

    #[test]
    fn tuckdesk_assets_require_matching_distribution_and_checksum() {
        let installer = "TuckDesk-Setup-0.2.0-x64.exe";
        let portable = "TuckDesk-Portable-0.2.0-x64.zip";
        let sums = "SHA256SUMS.txt";
        for (installed, expected, wrong) in
            [(true, installer, portable), (false, portable, installer)]
        {
            let select = |names: &[&str]| {
                let files = names
                    .iter()
                    .map(|n| (n.to_string(), format!("https://example.invalid/{n}")))
                    .collect::<Vec<_>>();
                select_release_assets(&files, installed).0.map(|v| v.0)
            };
            assert_eq!(select(&[sums, wrong, expected]).as_deref(), Some(expected));
            assert_eq!(select(&[sums, wrong]), None);
            assert_eq!(select(&[expected]), None);
            assert_eq!(select(&[sums, &format!("../{expected}")]), None);
            assert_eq!(select(&[sums, &expected.replace("x64", "arm64")]), None);
            assert_eq!(select(&[sums, &expected.replace("x64", "unknown")]), None);
        }
    }

    #[test]
    fn public_preview_feed_ignores_drafts_and_orders_numeric_versions() {
        let releases = serde_json::json!([
            {"tag_name":"v0.2.0-preview.9","draft":false,"prerelease":true},
            {"tag_name":"v0.2.0-preview.10","draft":false,"prerelease":true,"assets":[
                {"name":"TuckDesk-Setup-0.2.0-preview.10-x64.exe","browser_download_url":"https://example.invalid/setup"},
                {"name":"TuckDesk-Portable-0.2.0-preview.10-x64.zip","browser_download_url":"https://example.invalid/portable"},
                {"name":"SHA256SUMS.txt","browser_download_url":"https://example.invalid/checksums"}
            ]},
            {"tag_name":"v0.2.0","draft":true,"prerelease":false},
            {"tag_name":"not-a-version","draft":false,"prerelease":false}
        ]);
        let body = releases.to_string();
        let check = |version: &str, installed: bool| {
            parse_github_release_json(version, DEFAULT_RELEASE_REPO, &body, installed)
        };
        let next = check("0.2.0-preview.9", true).unwrap();
        assert!(next.has_update);
        assert_eq!(next.latest_version, "0.2.0-preview.10");
        assert_eq!(
            next.download_url.as_deref(),
            Some("https://example.invalid/setup")
        );
        let same = check("0.2.0-preview.10", false).unwrap();
        assert!(!same.has_update);
        assert_eq!(
            same.download_url.as_deref(),
            Some("https://example.invalid/portable")
        );
        assert!(check("0.1.0", false).is_err());
        let mut published = releases;
        published[2]["draft"] = false.into();
        for previews in [false, true] {
            let entry = newest_published_release(published.as_array().unwrap(), previews).unwrap();
            assert_eq!(entry["tag_name"], "v0.2.0");
        }
    }

    #[test]
    fn github_release_parsing_selects_windows_x64_and_sha256sums() {
        let json = r###"{
            "tag_name": "v0.3.2",
            "html_url": "https://github.com/daha1216/TuckDesk/releases/tag/v0.3.2",
            "body": "## Highlights\n- Native WinHTTP updater",
            "assets": [
                {"name": "TuckPane-0.3.2-linux-x86_64.AppImage", "browser_download_url": "https://example.invalid/linux"},
                {"name": "TuckPane-0.3.2-win-arm64.zip", "browser_download_url": "https://example.invalid/arm64"},
                {"name": "TuckPane-0.3.2-win-x86.exe", "browser_download_url": "https://example.invalid/x86"},
                {"name": "TuckPane-Setup-0.3.2-x64.exe", "browser_download_url": "https://example.invalid/setup-x64.exe"},
                {"name": "TuckPane-Portable-0.3.2-x64.zip", "browser_download_url": "https://example.invalid/portable-x64.zip"},
                {"name": "SHA256SUMS.txt", "browser_download_url": "https://example.invalid/SHA256SUMS.txt"}
            ]
        }"###;

        let installed = parse_github_release_json("0.1.0", DEFAULT_RELEASE_REPO, json, true)
            .expect("parse installed");
        assert_eq!(installed.latest_version, "0.3.2");
        assert!(installed.has_update);
        assert_eq!(
            installed.asset_name.as_deref(),
            Some("TuckPane-Setup-0.3.2-x64.exe")
        );
        assert_eq!(
            installed.download_url.as_deref(),
            Some("https://example.invalid/setup-x64.exe")
        );
        assert_eq!(
            installed.sha256_url.as_deref(),
            Some("https://example.invalid/SHA256SUMS.txt")
        );
        assert!(installed.release_notes.contains("Native WinHTTP updater"));

        let portable = parse_github_release_json("0.3.2", DEFAULT_RELEASE_REPO, json, false)
            .expect("parse portable");
        assert!(!portable.has_update);
        assert_eq!(
            portable.asset_name.as_deref(),
            Some("TuckPane-Portable-0.3.2-x64.zip")
        );
    }

    #[test]
    fn same_named_replacement_invalidates_a_delayed_install() {
        let dir = test_temp_dir("verified-exit");
        let path = dir.join("TuckDesk-Setup-0.2.0-x64.exe");
        fs::write(&path, b"one").unwrap();
        let package = VerifiedPackage {
            path: path.clone(),
            sha256: hex::encode(Sha256::digest(b"one")),
        };
        assert!(package.recheck().is_ok());
        fs::write(&path, b"two").unwrap();
        assert!(package.recheck().is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sha256_sums_verification_matches_and_rejects_mismatches() {
        let payload = b"tuckpane release binary payload";
        let actual = hex::encode(Sha256::digest(payload));
        let sums = format!(
            "# release checksums\n\
             0000000000000000000000000000000000000000000000000000000000000000  other.zip\n\
             {} *dist/TuckPane-Setup-0.3.2-x64.exe\n",
            actual.to_ascii_uppercase()
        );
        assert!(verify_sha256_against_sums(&actual, "tuckpane-setup-0.3.2-x64.exe", &sums).is_ok());
        assert!(
            verify_sha256_against_sums(
                "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
                "TuckPane-Setup-0.3.2-x64.exe",
                &sums
            )
            .is_err()
        );
        assert!(verify_sha256_against_sums(&actual, "missing.zip", &sums).is_err());
        assert!(verify_sha256_against_sums(&actual, "any.exe", &format!("{actual}\n")).is_err());
        let ambiguous = format!("{actual}  file.exe\n{actual}  file.exe");
        assert!(verify_sha256_against_sums(&actual, "file.exe", &ambiguous).is_err());
    }

    #[test]
    fn backup_config_creates_timestamped_copy_and_validates_source() {
        let tmp = test_temp_dir("upd-bak");
        let state = tmp.join("state.json");
        let updates = tmp.join("Updates");
        assert!(backup_config_for_update(&state, &updates, "0.2.0").is_err());

        fs::write(&state, r#"{"SchemaVersion":16}"#).expect("write state");
        let backup = backup_config_for_update(&state, &updates, "v0.2.0-rc.1").expect("backup ok");
        assert!(backup.is_file());
        assert_eq!(
            backup.file_name().and_then(|n| n.to_str()),
            Some("state.json")
        );
        let parent_name = backup
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("");
        assert!(parent_name.ends_with("-0.2.0-rc.1"));
        assert_eq!(
            fs::read_to_string(&backup).expect("read backup"),
            r#"{"SchemaVersion":16}"#
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn url_parsing_redirects_and_distribution_detection() {
        let base = parse_url("https://github.com/daha1216/TuckDesk/releases/download/v0.2.0/a.zip")
            .expect("parse url");
        assert!(base.https && base.host == "github.com" && base.port == 443);
        assert_eq!(
            resolve_redirect_url(&base, "https://objects.githubusercontent.com/file?sig=1")
                .expect("abs redirect"),
            "https://objects.githubusercontent.com/file?sig=1"
        );
        assert_eq!(
            resolve_redirect_url(&base, "/other/path").expect("root redirect"),
            "https://github.com/other/path"
        );
        assert!(resolve_redirect_url(&base, "http://insecure.example.com/a.zip").is_err());

        let tmp = test_temp_dir("upd-dist");
        assert!(!detect_installed_in_dir(&tmp, false));
        fs::write(tmp.join("unins000.exe"), b"stub").expect("write uninstaller");
        assert!(detect_installed_in_dir(&tmp, false));

        let cancel = AtomicBool::new(true);
        let err = download_and_verify_release(
            "https://example.invalid/a.zip",
            None,
            &tmp.join("a.zip"),
            &cancel,
            |_| {},
        )
        .expect_err("cancelled");
        assert_eq!(err, "cancelled");
        let _ = fs::remove_dir_all(&tmp);
    }
}
