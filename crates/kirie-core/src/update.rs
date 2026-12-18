//! Self-update.
//!
//! A background check asks GitHub which release is the latest, downloads `kirie.exe` next to the
//! running copy and checks it against the release's `SHA256SUMS.txt`. The new file is only
//! *staged* (`kirie.exe.new`); it replaces the running one at the next start, or when the user
//! chooses "Restart to update". Windows lets a running executable be renamed but not
//! overwritten, so the swap is two renames and the old copy (`kirie.exe.old`) is deleted by the
//! next process.
//!
//! The network work is done by the `curl.exe` that ships with Windows 10 1803 and later, run
//! without a window: no HTTP or TLS code in Kirie. Only `https://github.com` is contacted, and
//! the version that reaches a URL or a path is checked to be `digits.digits.digits` first.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, OnceLock};

use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ,
};
use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};

use crate::win::wide;

/// The running version.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

const REPO: &str = "Joansitoh/kirie";
const ASSET: &str = "kirie.exe";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Anything smaller than this is not a Kirie executable.
const MIN_EXE_BYTES: usize = 100_000;
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Kirie";

/// Where the updater is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Nothing has been checked yet.
    Idle,
    Checking,
    /// The last check found nothing newer.
    UpToDate,
    /// Downloading this version.
    Downloading(String),
    /// This version is downloaded and verified; it goes in at the next start.
    Ready(String),
    /// The last check or download failed (no network, no `curl.exe`, a folder that is not
    /// writable, a checksum that does not match...).
    Failed,
}

static STATE: Mutex<State> = Mutex::new(State::Idle);
static NOTIFY: OnceLock<fn()> = OnceLock::new();
static RESTART: OnceLock<fn()> = OnceLock::new();

fn lock() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// `notify` runs on the updater's thread whenever the state changes (post a message to the UI
/// thread from it); `restart` runs on the UI thread when the user asks to update now.
pub fn set_hooks(notify: fn(), restart: fn()) {
    let _ = NOTIFY.set(notify);
    let _ = RESTART.set(restart);
}

pub fn state() -> State {
    lock().clone()
}

fn set_state(s: State) {
    {
        let mut g = lock();
        if *g == s {
            return;
        }
        *g = s;
    }
    if let Some(n) = NOTIFY.get() {
        n();
    }
}

/// Looks for a newer release in the background and, if there is one, downloads it. Does
/// nothing while a check is running or an update is already waiting to be applied.
pub fn check() {
    {
        let mut g = lock();
        if matches!(*g, State::Checking | State::Downloading(_) | State::Ready(_)) {
            return;
        }
        *g = State::Checking;
    }
    if let Some(n) = NOTIFY.get() {
        n();
    }
    if std::thread::Builder::new().name("kirie-update".into()).spawn(run_check).is_err() {
        set_state(State::Failed);
    }
}

/// What clicking "check for updates" does: restart into a downloaded update, or check again.
pub fn activate() {
    match state() {
        State::Ready(_) => {
            if let Some(restart) = RESTART.get() {
                restart();
            }
        }
        State::Checking | State::Downloading(_) => {}
        _ => check(),
    }
}

fn run_check() {
    let result = (|| -> Result<State, String> {
        let latest = latest_version()?;
        if !is_newer(&latest, CURRENT) {
            return Ok(State::UpToDate);
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        if staged(&exe).is_some_and(|(v, _)| v == latest) {
            return Ok(State::Ready(latest));
        }
        set_state(State::Downloading(latest.clone()));
        stage(&exe, &latest).inspect_err(|_| discard(&exe))?;
        Ok(State::Ready(latest))
    })();
    set_state(result.unwrap_or(State::Failed));
}

// --- Network -------------------------------------------------------------------------------

fn curl_path() -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    PathBuf::from(root).join("System32").join("curl.exe")
}

/// Runs curl (https only, redirects only to https) and returns what it printed.
fn curl(args: &[&str]) -> Result<String, String> {
    let out = Command::new(curl_path())
        .args(["--silent", "--show-error", "--proto", "=https", "--proto-redir", "=https"])
        .args(args)
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The newest published release, read from where `/releases/latest` redirects to (no API, so
/// no rate limit and no JSON).
fn latest_version() -> Result<String, String> {
    let url = format!("https://github.com/{REPO}/releases/latest");
    let redirect = curl(&["--max-time", "20", "--output", "NUL", "--write-out", "%{redirect_url}", url.as_str()])?;
    parse_latest(&redirect).ok_or_else(|| "no release".to_string())
}

/// `https://github.com/<repo>/releases/tag/v0.3.0` -> `0.3.0`.
fn parse_latest(redirect: &str) -> Option<String> {
    let tag = redirect.trim().rsplit_once("/tag/v")?.1;
    parse_version(tag)?;
    Some(tag.to_string())
}

/// Downloads and verifies `version` into `<exe>.new`, with `<exe>.new.txt` saying what it is.
fn stage(exe: &Path, version: &str) -> Result<(), String> {
    parse_version(version).ok_or("bad version")?;
    let (part, new, meta) = (sibling(exe, ".part"), sibling(exe, ".new"), sibling(exe, ".new.txt"));
    let base = format!("https://github.com/{REPO}/releases/download/v{version}");

    let sums_url = format!("{base}/SHA256SUMS.txt");
    let sums = curl(&["--fail", "--location", "--max-time", "30", sums_url.as_str()])?;
    let expected = parse_sums(&sums, ASSET).ok_or("no checksum for the executable")?;

    let _ = std::fs::remove_file(&meta);
    let part_arg = part.to_string_lossy().into_owned();
    let exe_url = format!("{base}/{ASSET}");
    curl(&["--fail", "--location", "--max-time", "900", "--output", part_arg.as_str(), exe_url.as_str()])?;

    let bytes = std::fs::read(&part).map_err(|e| e.to_string())?;
    if bytes.len() < MIN_EXE_BYTES || !bytes.starts_with(b"MZ") {
        return Err("not an executable".into());
    }
    if hex(&sha256(&bytes)) != expected {
        return Err("checksum mismatch".into());
    }
    drop(bytes);
    std::fs::rename(&part, &new).map_err(|e| e.to_string())?;
    std::fs::write(&meta, format!("{version}\n{expected}\n")).map_err(|e| e.to_string())
}

// --- Applying ------------------------------------------------------------------------------

/// `<exe><suffix>`: `kirie.exe.new` and friends, on the same volume as the executable.
fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    let mut s = exe.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// The staged version and its checksum, if a complete staged update exists.
fn staged(exe: &Path) -> Option<(String, String)> {
    let text = std::fs::read_to_string(sibling(exe, ".new.txt")).ok()?;
    let mut lines = text.lines();
    let version = lines.next()?.trim().to_string();
    let hash = lines.next()?.trim().to_string();
    parse_version(&version)?;
    (hash.len() == 64 && sibling(exe, ".new").exists()).then_some((version, hash))
}

fn discard(exe: &Path) {
    for suffix in [".part", ".new", ".new.txt"] {
        let _ = std::fs::remove_file(sibling(exe, suffix));
    }
}

/// Puts a staged update in place of the running executable (after checking it once more).
/// The running process keeps going from the renamed `.old` file; start the new one with
/// [`relaunch`]. Returns the version that was installed.
pub fn apply_staged(exe: &Path) -> Result<String, String> {
    let (version, hash) = staged(exe).ok_or("nothing staged")?;
    if !is_newer(&version, CURRENT) {
        discard(exe);
        return Err("not newer".into());
    }
    let new = sibling(exe, ".new");
    let bytes = std::fs::read(&new).map_err(|e| e.to_string())?;
    if hex(&sha256(&bytes)) != hash {
        discard(exe);
        return Err("checksum mismatch".into());
    }
    drop(bytes);
    let old = sibling(exe, ".old");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(exe, &old).map_err(|e| e.to_string())?;
    if let Err(e) = std::fs::rename(&new, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(e.to_string());
    }
    let _ = std::fs::remove_file(sibling(exe, ".new.txt"));
    record_version(exe, &version);
    Ok(version)
}

/// Keeps what `install.ps1` reads (`version.txt`) and what "Apps & features" shows in step
/// with the new version. Only touches them for an installation made by that script.
fn record_version(exe: &Path, version: &str) {
    let Some(file) = exe.parent().map(|d| d.join("version.txt")).filter(|f| f.exists()) else { return };
    let _ = std::fs::write(file, version);
    let key = wide(UNINSTALL_KEY);
    let name = wide("DisplayVersion");
    let value = wide(version);
    unsafe {
        let mut h: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, KEY_SET_VALUE, &mut h) == 0 {
            RegSetValueExW(h, name.as_ptr(), 0, REG_SZ, value.as_ptr() as *const u8, (value.len() * 2) as u32);
            RegCloseKey(h);
        }
    }
}

/// Starts `exe` again with `args`. The new process waits for this one to exit before it takes
/// the single-instance lock (`--restarted-from`, see [`wait_for_process`]).
pub fn relaunch(exe: &Path, args: &[String]) -> bool {
    Command::new(exe)
        .arg("--restarted-from")
        .arg(std::process::id().to_string())
        .args(args)
        .stdin(Stdio::null())
        .spawn()
        .is_ok()
}

/// Blocks (at most 15 s) until process `pid` has exited.
pub fn wait_for_process(pid: u32) {
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if !h.is_null() {
            WaitForSingleObject(h, 15_000);
            CloseHandle(h);
        }
    }
}

/// Start-up housekeeping: removes the previous copy left by an update and staged files that are
/// no longer newer than what is running (the user installed that version another way).
pub fn cleanup(exe: &Path) {
    let _ = std::fs::remove_file(sibling(exe, ".old"));
    let _ = std::fs::remove_file(sibling(exe, ".part"));
    match staged(exe) {
        Some((v, _)) if is_newer(&v, CURRENT) => {}
        _ => discard(exe),
    }
}

// --- Versions and checksums ----------------------------------------------------------------

fn number(s: &str) -> Option<u32> {
    if s.is_empty() || s.len() > 6 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// `"1.2.3"` and nothing else (no `v`, no suffixes).
pub fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let mut parts = s.split('.');
    let v = (number(parts.next()?)?, number(parts.next()?)?, number(parts.next()?)?);
    parts.next().is_none().then_some(v)
}

/// `candidate` is a valid version newer than `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// The SHA-256 listed for `name` in a `SHA256SUMS.txt` (`<hash>  <file>` per line).
fn parse_sums(text: &str, name: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let mut it = line.split_whitespace();
        let (hash, file) = (it.next()?, it.next()?.trim_start_matches('*'));
        (file == name && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| hash.to_ascii_lowercase())
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 (FIPS 180-4).
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
        0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
        0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
        0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
        0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
        0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
        0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] =
        [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut block = [0u8; 64];
    let total = data.len() + 1 + 8;
    let padded = total.div_ceil(64) * 64;
    for start in (0..padded).step_by(64) {
        // Message bytes, then 0x80, zeros and the bit length, assembled one block at a time.
        for (i, slot) in block.iter_mut().enumerate() {
            let at = start + i;
            *slot = if at < data.len() {
                data[at]
            } else if at == data.len() {
                0x80
            } else if at >= padded - 8 {
                (((data.len() as u64) * 8) >> (8 * (padded - 1 - at))) as u8
            } else {
                0
            };
        }
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([block[4 * i], block[4 * i + 1], block[4 * i + 2], block[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(hex(&sha256(b"")), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(hex(&sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        // Two blocks.
        let two = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
        assert_eq!(hex(&sha256(two)), "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
        // The length field spills into a second block at 56 bytes.
        assert_eq!(hex(&sha256(&[b'a'; 56])), "b35439a4ac6f0948b6d6f9e3c6af0f5f590ce20f1bde7090ef7970686ec6738a");
        // Many blocks.
        assert_eq!(
            hex(&sha256(&vec![b'a'; 1_000_000])),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn versions_are_strict() {
        assert_eq!(parse_version("0.2.2"), Some((0, 2, 2)));
        for bad in
            ["", "1", "1.2", "1.2.3.4", "v1.2.3", "1.2.3-beta", "+1.2.3", "1..3", "1.2.x", "1.2.3 ", "9999999.0.0"]
        {
            assert_eq!(parse_version(bad), None, "{bad:?}");
        }
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("0.2.2", "0.2.2"));
        assert!(!is_newer("0.2.1", "0.2.2"));
        assert!(!is_newer("garbage", "0.2.2"));
        assert!(parse_version(CURRENT).is_some());
    }

    #[test]
    fn latest_comes_from_the_redirect() {
        assert_eq!(parse_latest("https://github.com/Joansitoh/kirie/releases/tag/v0.3.0").as_deref(), Some("0.3.0"));
        assert_eq!(parse_latest("https://github.com/Joansitoh/kirie/releases/tag/v0.3.0\n").as_deref(), Some("0.3.0"));
        // No release: GitHub redirects to the releases list instead.
        assert_eq!(parse_latest("https://github.com/Joansitoh/kirie/releases"), None);
        assert_eq!(parse_latest(""), None);
        // Nothing but a plain version ever gets into a URL or a path.
        assert_eq!(parse_latest("https://github.com/x/y/releases/tag/v1.0.0/../../evil"), None);
        assert_eq!(parse_latest("https://github.com/x/y/releases/tag/v1.0.0-rc1"), None);
    }

    #[test]
    fn checksums_are_looked_up_by_file_name() {
        let h = "ab".repeat(32);
        let text = format!("{}  kirie-v0.3.0-x86_64-windows.zip\n{}  kirie.exe\n", "cd".repeat(32), h.to_uppercase());
        assert_eq!(parse_sums(&text, "kirie.exe"), Some(h.clone()));
        assert_eq!(parse_sums(&format!("{h} *kirie.exe"), "kirie.exe"), Some(h));
        assert_eq!(parse_sums("abc  kirie.exe", "kirie.exe"), None, "short hash");
        assert_eq!(parse_sums(&"zz".repeat(32), "kirie.exe"), None);
        assert_eq!(parse_sums(&format!("{}  other.exe", "ab".repeat(32)), "kirie.exe"), None);
    }

    #[test]
    fn staged_files_sit_next_to_the_executable() {
        assert_eq!(
            sibling(Path::new(r"C:\Apps\Kirie\kirie.exe"), ".new"),
            PathBuf::from(r"C:\Apps\Kirie\kirie.exe.new")
        );
    }

    #[test]
    fn apply_swaps_the_files_and_rejects_a_bad_checksum() {
        let dir = std::env::temp_dir().join(format!("kirie-update-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("kirie.exe");
        let mut body = b"MZ".to_vec();
        body.extend_from_slice(&[7u8; 64]);
        std::fs::write(&exe, b"current").unwrap();
        std::fs::write(sibling(&exe, ".new"), &body).unwrap();
        // A checksum that does not match the staged file: refused, staging dropped.
        std::fs::write(sibling(&exe, ".new.txt"), format!("99.0.0\n{}\n", "00".repeat(32))).unwrap();
        assert!(apply_staged(&exe).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"current");
        assert!(!sibling(&exe, ".new").exists());
        // The right checksum: swapped in, the old copy kept as `.old`.
        std::fs::write(sibling(&exe, ".new"), &body).unwrap();
        std::fs::write(sibling(&exe, ".new.txt"), format!("99.0.0\n{}\n", hex(&sha256(&body)))).unwrap();
        assert_eq!(apply_staged(&exe).as_deref(), Ok("99.0.0"));
        assert_eq!(std::fs::read(&exe).unwrap(), body);
        assert_eq!(std::fs::read(sibling(&exe, ".old")).unwrap(), b"current");
        assert!(!sibling(&exe, ".new.txt").exists());
        // An update that is not newer than the running version is never applied.
        std::fs::write(sibling(&exe, ".new"), &body).unwrap();
        std::fs::write(sibling(&exe, ".new.txt"), format!("0.0.1\n{}\n", hex(&sha256(&body)))).unwrap();
        assert!(apply_staged(&exe).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
