//! Self-update from GitHub Releases: the only part of Shelf that touches the network.
//!
//! A check asks the GitHub API for the latest release; a newer `shelf.exe` is downloaded
//! next to the running executable, verified (size, PE header, SHA-256 published by GitHub)
//! and swapped in place. A running exe cannot be overwritten but can be renamed, so the
//! old file becomes `*.old` and is removed on the next start. The new version takes over
//! when Shelf is started again (the settings page and the tray menu offer a restart).

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Networking::WinHttp::*;
use windows::core::PCWSTR;

const API_HOST: &str = "api.github.com";
const API_PATH: &str = "/repos/ZhulinskiiDanil/shelf/releases/latest";
/// Assets are only taken from this repository's release downloads.
const ASSET_PREFIX: &str = "https://github.com/ZhulinskiiDanil/shelf/releases/download/";
const ASSET_NAME: &str = "shelf.exe";
const MAX_JSON: usize = 2 << 20;
const MAX_EXE: u64 = 200 << 20;
const FIRST_CHECK: std::time::Duration = std::time::Duration::from_secs(30);
const CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(6 * 3600);

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    Idle,
    Checking,
    Downloading(String),
    /// Nothing newer; the local time of the check ("14:05").
    UpToDate(String),
    /// Swapped in on disk; runs after a restart.
    Ready(String),
    Failed(String),
}

static STATE: Mutex<State> = Mutex::new(State::Idle);
static BUSY: AtomicBool = AtomicBool::new(false);

pub fn state() -> State {
    STATE.lock().unwrap().clone()
}

/// The version waiting for a restart, if any.
pub fn ready() -> Option<String> {
    match state() {
        State::Ready(v) => Some(v),
        _ => None,
    }
}

pub fn status_text() -> String {
    let now = format!("Установлена версия {}", env!("CARGO_PKG_VERSION"));
    let st = match state() {
        State::Idle => "Обновления ещё не проверялись".to_string(),
        State::Checking => "Проверяю…".to_string(),
        State::Downloading(v) => format!("Скачиваю версию {v}…"),
        State::UpToDate(at) => format!("Это последняя версия (проверено в {at})"),
        State::Ready(v) => format!("Версия {v} установлена — перезапустите Shelf, чтобы она заработала"),
        State::Failed(e) => format!("Не удалось обновить: {e}"),
    };
    format!("{now}\n{st}")
}

pub fn button_text() -> &'static str {
    match state() {
        State::Ready(_) => "Перезапустить Shelf",
        State::Checking | State::Downloading(_) => "Проверяю…",
        _ => "Проверить обновления",
    }
}

fn set_state(s: State) {
    *STATE.lock().unwrap() = s;
    crate::run_on_main(crate::settings::update_changed);
}

/// Background checks while `[update] auto` is on. Not in debug builds: a development
/// build should never replace itself.
pub fn start_background() {
    if cfg!(debug_assertions) {
        return;
    }
    std::thread::spawn(|| {
        std::thread::sleep(FIRST_CHECK);
        cleanup();
        loop {
            if crate::config::current().update.auto {
                check(false);
            }
            std::thread::sleep(CHECK_EVERY);
        }
    });
}

/// Checks now and installs a newer version. `manual`: asked for from the settings.
pub fn check(manual: bool) {
    if ready().is_some() || BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        set_state(State::Checking);
        let res = run();
        match &res {
            Ok(Some(v)) => {
                log::info!("update: {v} installed, runs after a restart");
                if !manual {
                    let v = v.clone();
                    crate::run_on_main(move || crate::notify("Shelf обновлён", &format!("Версия {v} заработает после перезапуска (трей → «Перезапустить»)")));
                }
            }
            Ok(None) => log::info!("update: up to date"),
            Err(e) => log::warn!("update: {e}"),
        }
        set_state(match res {
            Ok(Some(v)) => State::Ready(v),
            Ok(None) => State::UpToDate(clock()),
            Err(e) => State::Failed(e),
        });
        BUSY.store(false, Ordering::SeqCst);
    });
}

/// Starts the executable again; the new instance asks this one to quit.
pub fn restart() {
    match std::env::current_exe().and_then(|exe| std::process::Command::new(exe).spawn()) {
        Ok(_) => log::info!("update: restarting"),
        Err(e) => {
            log::error!("update: restart failed: {e}");
            set_state(State::Failed(format!("не удалось перезапустить: {e}")));
        }
    }
}

fn clock() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:02}:{:02}", t.wHour, t.wMinute)
}

/// Removes what the previous update left behind (the replaced exe, a broken download).
fn cleanup() {
    if let Ok(exe) = std::env::current_exe() {
        for ext in ["exe.old", "exe.new"] {
            let _ = std::fs::remove_file(exe.with_extension(ext));
        }
    }
}

fn run() -> Result<Option<String>, String> {
    let mut json = Vec::new();
    let status = http_get(API_HOST, API_PATH, |chunk| {
        json.extend_from_slice(chunk);
        json.len() <= MAX_JSON
    })?;
    if status != 200 {
        return Err(format!("GitHub ответил {status}"));
    }
    let rel = parse_release(&String::from_utf8_lossy(&json))?;
    if !is_newer(&rel.version, env!("CARGO_PKG_VERSION")) {
        return Ok(None);
    }
    log::info!("update: {} is available ({} bytes)", rel.version, rel.size);
    set_state(State::Downloading(rel.version.clone()));
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let new = exe.with_extension("exe.new");
    let res = download(&rel, &new).and_then(|_| swap(&exe, &new));
    if res.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    res.map(|_| Some(rel.version))
}

fn download(rel: &Release, to: &Path) -> Result<(), String> {
    use std::io::Write;
    let (host, path) = split_url(&rel.url).ok_or("неожиданный адрес файла")?;
    let mut file = std::fs::File::create(to).map_err(|e| format!("нет доступа к папке программы: {e}"))?;
    let mut data = Vec::with_capacity(rel.size as usize);
    let status = http_get(&host, &path, |chunk| {
        data.extend_from_slice(chunk);
        data.len() as u64 <= rel.size
    })?;
    if status != 200 {
        return Err(format!("загрузка: сервер ответил {status}"));
    }
    verify(&data, rel)?;
    file.write_all(&data).and_then(|_| file.sync_all()).map_err(|e| format!("не удалось записать файл: {e}"))
}

/// The download is exactly what the release lists: size, a Windows executable, SHA-256.
fn verify(data: &[u8], rel: &Release) -> Result<(), String> {
    if data.len() as u64 != rel.size {
        return Err("файл скачан не полностью".into());
    }
    if !data.starts_with(b"MZ") {
        return Err("скачанный файл — не программа".into());
    }
    if sha256(data)? != rel.sha256 {
        return Err("контрольная сумма не совпала".into());
    }
    Ok(())
}

fn sha256(data: &[u8]) -> Result<String, String> {
    use windows::Win32::Security::Cryptography::*;
    let mut out = [0u8; 32];
    // BCryptHash takes a u32 length: hash in one call (the exe is far below 4 GB).
    let st = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) };
    if st.is_err() {
        return Err(format!("SHA-256: {st:?}"));
    }
    Ok(out.iter().map(|b| format!("{b:02x}")).collect())
}

/// Puts `new` in place of `exe`; the replaced file is kept as `*.old` until the next start.
fn swap(exe: &Path, new: &Path) -> Result<(), String> {
    let old = exe.with_extension("exe.old");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(exe, &old).map_err(|e| format!("не удалось заменить программу: {e}"))?;
    if let Err(e) = std::fs::rename(new, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(format!("не удалось заменить программу: {e}"));
    }
    Ok(())
}

#[derive(Debug, PartialEq)]
struct Release {
    version: String,
    url: String,
    size: u64,
    sha256: String,
}

/// Picks `shelf.exe` out of a "latest release" answer of the GitHub API.
fn parse_release(json: &str) -> Result<Release, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|_| "непонятный ответ GitHub".to_string())?;
    let tag = v["tag_name"].as_str().ok_or("в ответе GitHub нет версии")?;
    let version = tag.trim_start_matches('v').to_string();
    parse_version(&version).ok_or_else(|| format!("непонятная версия «{tag}»"))?;
    let asset = v["assets"]
        .as_array()
        .and_then(|a| a.iter().find(|a| a["name"].as_str() == Some(ASSET_NAME)))
        .ok_or("в релизе нет shelf.exe")?;
    let url = asset["browser_download_url"].as_str().unwrap_or_default().to_string();
    if !url.starts_with(ASSET_PREFIX) {
        return Err("неожиданный адрес файла".into());
    }
    let size = asset["size"].as_u64().filter(|s| *s > 0 && *s <= MAX_EXE).ok_or("неожиданный размер файла")?;
    // Without a checksum the download cannot be verified: do not install it.
    let sha256 = asset["digest"]
        .as_str()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("у файла нет контрольной суммы")?
        .to_ascii_lowercase();
    Ok(Release { version, url, size, sha256 })
}

fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let mut it = s.trim().trim_start_matches('v').split('.').map(|p| p.parse::<u32>().ok());
    let v = (it.next()??, it.next()??, it.next()??);
    it.next().is_none().then_some(v)
}

fn is_newer(candidate: &str, current: &str) -> bool {
    matches!((parse_version(candidate), parse_version(current)), (Some(a), Some(b)) if a > b)
}

/// "https://host/path?query" → (host, "/path?query"). HTTPS only.
fn split_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("https://")?;
    let (host, path) = rest.split_once('/')?;
    (!host.is_empty() && !host.contains(['@', ':'])).then(|| (host.to_string(), format!("/{path}")))
}

struct Handle(*mut core::ffi::c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

fn handle(h: *mut core::ffi::c_void) -> Result<Handle, String> {
    if h.is_null() { Err(net_error(windows::core::Error::from_thread())) } else { Ok(Handle(h)) }
}

fn net_error(e: windows::core::Error) -> String {
    log::debug!("update: winhttp {e}");
    "нет связи с GitHub".to_string()
}

/// HTTPS GET (redirects are followed by WinHTTP). `sink` gets the body in chunks and
/// returns false to stop (too much data). Returns the HTTP status.
fn http_get(host: &str, path: &str, mut sink: impl FnMut(&[u8]) -> bool) -> Result<u32, String> {
    let w = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    unsafe {
        let agent = w(concat!("Shelf/", env!("CARGO_PKG_VERSION")));
        let session = handle(WinHttpOpen(PCWSTR(agent.as_ptr()), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0))?;
        let _ = WinHttpSetTimeouts(session.0, 15_000, 15_000, 30_000, 30_000);
        let host_w = w(host);
        let conn = handle(WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), 443, 0))?;
        let (verb, path_w) = (w("GET"), w(path));
        let req = handle(WinHttpOpenRequest(conn.0, PCWSTR(verb.as_ptr()), PCWSTR(path_w.as_ptr()), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE))?;
        let headers: Vec<u16> = "Accept: application/vnd.github+json, application/octet-stream\r\n".encode_utf16().collect();
        WinHttpSendRequest(req.0, Some(&headers), None, 0, 0, 0).map_err(net_error)?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(net_error)?;
        let (mut status, mut len) = (0u32, size_of::<u32>() as u32);
        WinHttpQueryHeaders(req.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some(&mut status as *mut u32 as *mut _), &mut len, std::ptr::null_mut()).map_err(net_error)?;
        if status != 200 {
            return Ok(status);
        }
        let mut buf = vec![0u8; 64 << 10];
        loop {
            let mut got = 0u32;
            WinHttpReadData(req.0, buf.as_mut_ptr() as *mut _, buf.len() as u32, &mut got).map_err(net_error)?;
            if got == 0 {
                return Ok(status);
            }
            if !sink(&buf[..got as usize]) {
                return Err("ответ больше ожидаемого".into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "7e899ee827e9c8e55ebbd3cb384f427d75223c4770c74c8675f9a9463c5108cf";

    fn release_json(tag: &str, name: &str, url: &str, digest: &str) -> String {
        format!(r#"{{"tag_name":"{tag}","assets":[{{"name":"notes.txt","size":3}},{{"name":"{name}","size":4493824,"digest":"{digest}","browser_download_url":"{url}"}}]}}"#)
    }

    #[test]
    fn versions() {
        assert!(is_newer("1.7.1", "1.7.0"));
        assert!(is_newer("v1.10.0", "1.9.9"));
        assert!(is_newer("2.0.0", "1.99.99"));
        assert!(!is_newer("1.7.0", "1.7.0"));
        assert!(!is_newer("1.6.9", "1.7.0"));
        // Not a version: never an update.
        assert!(!is_newer("m16.1", "1.7.0"));
        assert!(!is_newer("1.8", "1.7.0"));
        assert!(!is_newer("1.8.0-beta", "1.7.0"));
    }

    #[test]
    fn release_parsing() {
        let url = format!("{ASSET_PREFIX}v1.8.0/shelf.exe");
        let r = parse_release(&release_json("v1.8.0", "shelf.exe", &url, &format!("sha256:{HASH}"))).unwrap();
        assert_eq!(r, Release { version: "1.8.0".into(), url: url.clone(), size: 4493824, sha256: HASH.into() });
        // Wrong asset name, a foreign host, no checksum, a milestone tag: all refused.
        assert!(parse_release(&release_json("v1.8.0", "other.exe", &url, &format!("sha256:{HASH}"))).is_err());
        assert!(parse_release(&release_json("v1.8.0", "shelf.exe", "https://example.com/shelf.exe", &format!("sha256:{HASH}"))).is_err());
        assert!(parse_release(&release_json("v1.8.0", "shelf.exe", &url, "")).is_err());
        assert!(parse_release(&release_json("v1.8.0", "shelf.exe", &url, "sha256:abc")).is_err());
        assert!(parse_release(&release_json("m17", "shelf.exe", &url, &format!("sha256:{HASH}"))).is_err());
        assert!(parse_release("<html>rate limit</html>").is_err());
    }

    #[test]
    fn urls() {
        assert_eq!(split_url("https://github.com/a/b?c=1"), Some(("github.com".into(), "/a/b?c=1".into())));
        assert_eq!(split_url("http://github.com/a"), None);
        assert_eq!(split_url("https://user@evil.com/a"), None);
        assert_eq!(split_url("https://github.com"), None);
    }

    #[test]
    fn checksum_and_verification() {
        assert_eq!(sha256(b"abc").unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let data = b"MZ fake exe".to_vec();
        let rel = |size: u64, sha: &str| Release { version: "9.9.9".into(), url: String::new(), size, sha256: sha.into() };
        let good = sha256(&data).unwrap();
        assert!(verify(&data, &rel(data.len() as u64, &good)).is_ok());
        assert!(verify(&data, &rel(data.len() as u64 + 1, &good)).is_err());
        assert!(verify(&data, &rel(data.len() as u64, HASH)).is_err());
        let text = b"<html>".to_vec();
        assert!(verify(&text, &rel(text.len() as u64, &sha256(&text).unwrap())).is_err());
    }

    #[test]
    fn swap_replaces_the_file_and_keeps_the_old_one() {
        let dir = std::env::temp_dir().join(format!("shelf-update-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (exe, new) = (dir.join("shelf.exe"), dir.join("shelf.exe.new"));
        std::fs::write(&exe, b"old").unwrap();
        std::fs::write(dir.join("shelf.exe.old"), b"older").unwrap();
        std::fs::write(&new, b"new").unwrap();
        swap(&exe, &new).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new");
        assert_eq!(std::fs::read(dir.join("shelf.exe.old")).unwrap(), b"old");
        assert!(!new.exists());
        // A missing download leaves the program where it was.
        assert!(swap(&exe, &new).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Talks to GitHub: `cargo test --release -- --ignored live`.
    #[test]
    #[ignore]
    fn live_latest_release_downloads_and_verifies() {
        let mut json = Vec::new();
        assert_eq!(http_get(API_HOST, API_PATH, |c| { json.extend_from_slice(c); true }).unwrap(), 200);
        let rel = parse_release(&String::from_utf8_lossy(&json)).unwrap();
        println!("latest: {} ({} bytes, {})", rel.version, rel.size, rel.sha256);
        let to = std::env::temp_dir().join(format!("shelf-update-live-{}.exe", std::process::id()));
        download(&rel, &to).unwrap();
        assert_eq!(std::fs::metadata(&to).unwrap().len(), rel.size);
        let _ = std::fs::remove_file(&to);
    }
}
