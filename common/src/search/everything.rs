//! Opt-in filename searches through the user's signed Everything CLI, with no second index.
//! UTF-8 exports go to an in-memory pipe because ES console output loses Unicode names.
use super::{Exclude, hidden, sort_paths};
use std::{fs, hash::{BuildHasher, Hasher}, io, os::windows::{ffi::OsStrExt, process::CommandExt}, path::{Path, PathBuf}, process::{Command, Stdio}, thread, time::{Duration, Instant}};
use sha2::{Digest, Sha256};
use windows_sys::Win32::{Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE}, Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation}, Storage::FileSystem::{ReadFile, PIPE_ACCESS_INBOUND}, System::Threading::{GetCurrentProcess, OpenProcessToken}};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateNamedPipeW(name: *const u16, access: u32, mode: u32, instances: u32, output: u32, input: u32, timeout: u32, security: *const std::ffi::c_void) -> HANDLE;
    fn ConnectNamedPipe(pipe: HANDLE, overlapped: *mut std::ffi::c_void) -> i32;
}

const ES_HASH: &str = "3be7185707e8023cd9295dbcb7a3fa4092a3d8f52b7fa92a0b84243ab40d12f3";
const LIMIT: usize = 10_001;
const BYTES: usize = 8 * 1024 * 1024;

fn ordinary_user() -> bool {
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 { return false; }
        let (mut elevation, mut count) = (TOKEN_ELEVATION { TokenIsElevated: 1 }, 0);
        let ok = GetTokenInformation(token, TokenElevation, &mut elevation as *mut _ as _, size_of::<TOKEN_ELEVATION>() as u32, &mut count);
        CloseHandle(token);
        ok != 0 && elevation.TokenIsElevated == 0
    }
}

fn executable() -> Option<PathBuf> {
    if !ordinary_user() { return None; }
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    if !local.join(r"WinRust\everything-search.enabled").is_file() { return None; }
    let exe = PathBuf::from(std::env::var_os("USERPROFILE")?).join(r".local\bin\es.exe");
    // Pin the Authenticode-valid voidtools 1.1.0.37 binary inspected for this integration.
    // An update needs review before its new executable can run inside the shell.
    if fs::metadata(&exe).ok()?.len() > 4 * 1024 * 1024 { return None; }
    let bytes = fs::read(&exe).ok()?;
    (bytes.len() < 4 * 1024 * 1024 && format!("{:x}", Sha256::digest(&bytes)) == ES_HASH).then_some(exe)
}

fn regex(q: &str) -> Option<String> {
    if q.trim().is_empty() || q.len() > 1024 || q.chars().any(char::is_control) { return None; }
    let mut out = String::from("(?i)^");
    for term in q.split_whitespace() {
        let wildcard = term.contains(['*', '?']);
        out.push_str(if wildcard { "(?=" } else { "(?=.*" });
        for c in term.chars() {
            match c {
                '*' => out.push_str(".*"),
                '?' => out.push('.'),
                '\\' | '.' | '^' | '$' | '|' | '(' | ')' | '[' | ']' | '{' | '}' | '+' => { out.push('\\'); out.push(c); }
                _ => out.push(c),
            }
        }
        if wildcard { out.push('$'); }
        out.push(')');
    }
    out.push_str(".*$");
    Some(out)
}

struct Pipe(HANDLE);
impl Drop for Pipe { fn drop(&mut self) { unsafe { CloseHandle(self.0); } } }

fn pipe() -> Option<(Pipe, String)> {
    let state = std::collections::hash_map::RandomState::new();
    let nonce = state.build_hasher().finish();
    let name = format!(r"\\.\pipe\WinRust-Everything-{}-{nonce:x}", std::process::id());
    let wide: Vec<u16> = std::ffi::OsStr::new(&name).encode_wide().chain([0]).collect();
    let handle = unsafe { CreateNamedPipeW(wide.as_ptr(), PIPE_ACCESS_INBOUND | 0x00080000 /* FIRST_PIPE_INSTANCE */, 1 /* PIPE_NOWAIT */, 1, 0, 65536, 0, std::ptr::null()) };
    if handle == INVALID_HANDLE_VALUE { return None; }
    unsafe { ConnectNamedPipe(handle, std::ptr::null_mut()); }
    Some((Pipe(handle), name))
}

fn parse(bytes: &[u8], scope: Option<&str>) -> Option<Vec<String>> {
    let text = std::str::from_utf8(bytes).ok()?.trim_start_matches('\u{feff}');
    let scope = scope.map(|p| format!("{}\\", p.trim_end_matches('\\').to_lowercase()));
    let mut out = Vec::new();
    for line in text.lines().map(str::trim_end).filter(|s| !s.is_empty()) {
        // Exported rows are paths only. Reject actions, relative paths and extra columns.
        if !Path::new(line).is_absolute() || line.contains(['\t', '\0', '\u{1}', '\u{2}']) { return None; }
        if scope.as_ref().is_some_and(|p| !line.to_lowercase().starts_with(p)) { continue; }
        out.push(line.to_string());
        if out.len() > LIMIT { return None; }
    }
    Some(out)
}

fn run(q: &str, scope: Option<&str>) -> Option<Vec<String>> {
    let exe = executable()?;
    let expression = regex(q)?;
    let (pipe, name) = pipe()?;
    let mut cmd = Command::new(exe);
    cmd.args(["-timeout", "1000", "-n", &LIMIT.to_string(), "-no-header", "-no-folder-append-path-separator", "-full-path-and-name", "-utf8-bom", "-export-txt", &name]);
    if let Some(folder) = scope { cmd.args(["-path", folder]); }
    cmd.args(["-regex", &expression]).creation_flags(0x08000000).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = cmd.spawn().ok()?;
    let start = Instant::now();
    let (mut bytes, mut connected) = (Vec::new(), false);
    loop {
        let mut chunk = [0u8; 16384];
        let mut read = 0;
        let ok = unsafe { ReadFile(pipe.0, chunk.as_mut_ptr(), chunk.len() as u32, &mut read, std::ptr::null_mut()) };
        let error = if ok == 0 { unsafe { GetLastError() } } else { 0 };
        if read > 0 { connected = true; bytes.extend_from_slice(&chunk[..read as usize]); }
        if bytes.len() > BYTES || start.elapsed() >= Duration::from_secs(2) {
            let _ = child.kill(); let _ = child.wait(); return None;
        }
        let status = match child.try_wait() { Ok(status) => status, Err(_) => { let _ = child.kill(); let _ = child.wait(); return None; } };
        if let Some(status) = status {
            if !status.success() { return None; }
            if read == 0 { return connected.then(|| parse(&bytes, scope)).flatten(); }
        }
        if ok == 0 && !matches!(error, 109 | 232 | 233 | 536) {
            let _ = child.kill(); let _ = child.wait(); return None;
        }
        if read == 0 { thread::sleep(Duration::from_millis(5)); }
    }
}

pub(super) fn all(q: &str, rules: &[Exclude]) -> Option<Vec<String>> {
    let mut paths = run(q, None)?;
    if paths.len() >= LIMIT { return None; }
    paths.retain(|p| !hidden(rules, p));
    sort_paths(&mut paths, q);
    paths.truncate(1000);
    Some(paths)
}

pub(super) fn drive(d: char, q: &str, rules: &[Exclude]) -> Option<io::Result<String>> {
    let scope = format!("{}:\\", d.to_ascii_uppercase());
    let mut paths = run(q, Some(&scope))?;
    // Fall back per drive for missing coverage or a capped export that could
    // omit the best matches before exclusions and ranking.
    if paths.is_empty() || paths.len() >= LIMIT { return None; }
    paths.retain(|p| !hidden(rules, p));
    sort_paths(&mut paths, q);
    let more = paths.len().saturating_sub(100);
    let mut reply: String = paths.into_iter().take(100).map(|p| format!("{p}\n")).collect();
    if more > 0 { reply.push_str(&format!("... {more} more\n")); }
    Some(Ok(reply))
}

pub(super) fn folder(folder: &str, q: &str) -> Option<(Vec<String>, bool)> {
    let mut paths = run(q, Some(folder))?;
    if paths.is_empty() { return None; } // retain the ordinary walk when index coverage is unknown
    // Exclusions and hard links can hide names. Always let the walk finish.
    paths.truncate(super::NAMED_MAX);
    Some((paths, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn regex_treats_everything_operators_as_literal_filename_text() {
        assert_eq!(regex("foo ext:txt | bar").unwrap(), "(?i)^(?=.*foo)(?=.*ext:txt)(?=.*\\|)(?=.*bar).*$");
        assert_eq!(regex("*.rs").unwrap(), "(?i)^(?=.*\\.rs$).*$");
        assert!(regex("x\ny").is_none());
    }
    #[test]
    fn unicode_export_and_scope_are_preserved_without_action_rows() {
        let rows = parse("\u{feff}C:\\Notes\\日本語.md\r\nD:\\other.txt\r\n".as_bytes(), Some(r"C:\Notes")).unwrap();
        assert_eq!(rows, [r"C:\Notes\日本語.md"]);
        assert!(parse(b"\x01action:launch\n", None).is_none());
        assert!(parse(b"relative.txt\n", None).is_none());
    }
    #[test]
    #[ignore = "temporary opt-in integration test against running Everything"]
    fn live_everything_query_preserves_real_paths() {
        assert!(ordinary_user());
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
        let rows = run("search", root.to_str()).expect("Everything query");
        assert!(rows.iter().any(|p| p.ends_with(r"common\src\search")), "{rows:?}");
        assert!(rows.iter().all(|p| Path::new(p).exists()));
        let rust = run("*.rs", root.to_str()).unwrap();
        assert!(!rust.is_empty());
        assert!(rust.iter().all(|p| p.to_lowercase().ends_with(".rs")));
        assert!(folder(root.to_str().unwrap(), "winrust-no-such-name-1399e4").is_none());
        let excluded = super::super::parse_excludes(&root.to_string_lossy());
        let reply = drive('C', "start_tests.rs", &excluded).unwrap().unwrap();
        assert!(reply.lines().all(|p| !hidden(&excluded, p)));
        if let Ok(path) = std::env::var("WINRUST_SEARCH_TEST_PATH") {
            let query = Path::new(&path).file_name().unwrap().to_str().unwrap();
            assert!(all(query, &[]).unwrap().iter().any(|p| p.eq_ignore_ascii_case(&path)));
            assert!(drive(path.chars().next().unwrap(), query, &[]).unwrap().unwrap().lines().any(|p| p.eq_ignore_ascii_case(&path)));
        }
    }
}
