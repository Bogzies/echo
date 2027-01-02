// Echo - Copyright (C) 2026 Bogzies and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Names, folders, settings, and small helpers.
use crate::theme;
use serde_json::{json, Map, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::System::Registry::*;

#[cfg(feature = "ship")]
mod id {
    pub const APP: &str = if cfg!(feature = "shiptest") { "Echo Ship Test" } else { "Echo" };
    pub const VERSION: &str = "Beta V62";
    pub const MENU_KEYS: &str = "ctrl+alt+c";
    pub const UPDATE_REPO: &str = "Bogzies/echo";
}
#[cfg(not(feature = "ship"))]
mod id {
    // the test version: its own name, folders, settings and shortcut, so it never touches the real Echo
    pub const APP: &str = "Echo Rust";
    pub const VERSION: &str = "Rust test 1";
    pub const MENU_KEYS: &str = "ctrl+alt+r";
    pub const UPDATE_REPO: &str = "";
}
pub use id::*;

pub const SUPPORT_URL: &str = "https://ko-fi.com/echocapture";
pub const RELEASES_PAGE: &str = "https://github.com/Bogzies/echo/releases";
pub const NO_WINDOW: u32 = 0x08000000;

pub fn bug_url() -> String {
    format!("https://github.com/Bogzies/echo/issues/new?template=bug_report.yml&version={}", VERSION.replace(' ', "%20"))
}

pub fn data() -> &'static Path {
    static D: OnceLock<PathBuf> = OnceLock::new();
    D.get_or_init(|| {
        let p = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(home).join(APP);
        let _ = std::fs::create_dir_all(&p);
        p
    })
}

pub fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| "C:\\".into())
}

pub fn buffer_root() -> PathBuf {
    data().join("buffer")
}

// -- log -----------------------------------------------------------------
static LOG: Mutex<Option<std::fs::File>> = Mutex::new(None);

pub fn write_log(level: &str, text: &str) {
    let mut f = LOG.lock().unwrap_or_else(|e| e.into_inner());
    if f.is_none() {
        let path = data().join("log.txt");
        // keep the log from growing for ever: the last 4 MB or so stay
        if path.metadata().map(|m| m.len() > 8 << 20).unwrap_or(false) {
            let _ = std::fs::rename(&path, data().join("log.old.txt"));
        }
        *f = std::fs::OpenOptions::new().create(true).append(true).open(path).ok();
    }
    if let Some(f) = f.as_mut() {
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S,%3f");
        let _ = f.write_all(format!("{now} {level} {text}\r\n").as_bytes());
    }
}
#[macro_export]
macro_rules! info { ($($a:tt)*) => { $crate::config::write_log("INFO", &format!($($a)*)) } }
#[macro_export]
macro_rules! warn { ($($a:tt)*) => { $crate::config::write_log("WARNING", &format!($($a)*)) } }
#[macro_export]
macro_rules! error { ($($a:tt)*) => { $crate::config::write_log("ERROR", &format!($($a)*)) } }

// -- settings ----------------------------------------------------------------
#[derive(Clone, PartialEq, Debug)]
pub struct Cfg(pub Map<String, Value>);

pub fn defaults() -> Map<String, Value> {
    let v = json!({
        "menu_hotkey": MENU_KEYS, "screenshot_hotkey": "", "quick_clip_hotkey": "", "quick_clip_seconds": 60,
        "clip_lengths_seconds": [15, 30, 60, 120, 300, 900], "buffer_minutes": 15, "monitor": 0, "fps": 60,
        "quality": 23, "max_bitrate_mbps": 50, "resolution": 0, "record_audio": true, "record_friends": false,
        "record_mic": false, "separate_voice": true, "unfreeze_games": true, "mic_volume": 1.0, "mic_device": "", "preview_volume": 0.8, "encoder": "auto",
        "save_folder": "", "per_game_folders": true, "check_updates": true, "menu_style": "classic",
        "capture_mode": "always", "game_apps": [], "not_game_apps": [], "opengl_on": [], "opengl_off": [], "ffmpeg": "ffmpeg"
    });
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

const ENCODERS: [&str; 9] = ["auto", "native", "nvenc", "amf_direct", "amf", "qsv_direct", "qsv", "cpu", "gdi"];

impl Cfg {
    pub fn i(&self, k: &str) -> i64 {
        self.0.get(k).and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))).unwrap_or(0)
    }
    pub fn f(&self, k: &str) -> f64 {
        self.0.get(k).and_then(Value::as_f64).unwrap_or(0.0)
    }
    pub fn b(&self, k: &str) -> bool {
        self.0.get(k).and_then(Value::as_bool).unwrap_or(false)
    }
    pub fn s(&self, k: &str) -> &str {
        self.0.get(k).and_then(Value::as_str).unwrap_or("")
    }
    pub fn list(&self, k: &str) -> Vec<String> {
        let a = self.0.get(k).and_then(Value::as_array);
        a.map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_lowercase)).collect()).unwrap_or_default()
    }
    pub fn lengths(&self) -> Vec<i64> {
        let a = self.0.get("clip_lengths_seconds").and_then(Value::as_array);
        a.map(|a| a.iter().filter_map(|v| v.as_f64().map(|f| f as i64)).collect()).unwrap_or_default()
    }
    pub fn set(&mut self, k: &str, v: impl Into<Value>) {
        self.0.insert(k.to_string(), v.into());
    }
    pub fn games_only(&self) -> bool {
        self.s("capture_mode") == "games"
    }

    /// A setting of the wrong kind (edited by hand, damaged, or from another version) goes back to its
    /// default, one by one, so a single bad value can't stop Echo from starting.
    pub fn clean(saved: Map<String, Value>) -> Cfg {
        let mut out = Map::new();
        for (k, d) in defaults() {
            let v = saved.get(&k).cloned();
            let ok = |v: &Value| match &d {
                Value::Bool(_) => v.is_boolean(),
                Value::Number(_) => v.as_f64().is_some_and(|f| {
                    f >= 0.0 && (f >= 1.0 || !["buffer_minutes", "fps", "quick_clip_seconds", "max_bitrate_mbps"].contains(&k.as_str()))
                }),
                Value::String(_) => v.is_string(),
                Value::Array(_) if k == "clip_lengths_seconds" => {
                    v.as_array().is_some_and(|a| !a.is_empty() && a.iter().all(|x| x.as_f64().is_some_and(|f| f >= 1.0)))
                }
                Value::Array(_) => v.as_array().is_some_and(|a| a.iter().all(Value::is_string)),
                _ => false,
            };
            let v = match v {
                Some(v) if ok(&v) => match (&d, v.as_f64()) {
                    (Value::Number(n), Some(f)) if n.is_f64() => json!(f),
                    (Value::Number(_), Some(f)) => json!(f.min(1e9) as i64),
                    _ => v,
                },
                Some(v) => {
                    warn!("setting {k} = {v} isn't valid, using {d}");
                    d
                }
                None => d,
            };
            out.insert(k, v);
        }
        let mut c = Cfg(out);
        c.set("buffer_minutes", c.i("buffer_minutes").min(30));
        c.set("quality", c.i("quality").min(51));
        if c.s("menu_hotkey").is_empty() {
            c.set("menu_hotkey", MENU_KEYS); // (the menu always has a shortcut)
        }
        if !["always", "games"].contains(&c.s("capture_mode")) {
            c.set("capture_mode", "always");
        }
        if !ENCODERS.contains(&c.s("encoder")) {
            c.set("encoder", "auto");
        }
        if theme::index(c.s("menu_style")).is_none() {
            c.set("menu_style", "classic");
        }
        if c.s("ffmpeg").is_empty() {
            c.set("ffmpeg", "ffmpeg");
        }
        c
    }

    pub fn load() -> Cfg {
        let path = data().join("config.json");
        let mut read = std::fs::read(&path);
        for _ in 0..8 {
            // (another program, like a backup, can have it for a moment)
            if !read.as_ref().is_err_and(|e| e.kind() != std::io::ErrorKind::NotFound) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
            read = std::fs::read(&path);
        }
        let saved = match read {
            Ok(raw) => {
                let text = String::from_utf8_lossy(&raw);
                match serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) {
                    Ok(Value::Object(mut m)) => {
                        if let (Some(v), None) = (m.get("record_voice").and_then(Value::as_bool), m.get("record_friends")) {
                            m.insert("record_friends".into(), v.into()); // settings from Echo 1.2-1.4
                            m.insert("record_mic".into(), v.into());
                        }
                        m
                    }
                    other => {
                        error!("bad config.json, using defaults ({:?})", other.err());
                        Map::new()
                    }
                }
            }
            Err(e) => {
                let c = Cfg(defaults());
                if e.kind() == std::io::ErrorKind::NotFound {
                    c.save();
                } else {
                    error!("couldn't read config.json, using defaults for now: {e}"); // (the file stays as it is)
                }
                c.0
            }
        };
        Cfg::clean(saved)
    }

    pub fn save(&self) {
        let text = serde_json::to_string_pretty(&self.0).unwrap_or_default();
        if let Err(e) = write_whole(&data().join("config.json"), |tmp| std::fs::write(tmp, &text).map_err(|e| e.to_string())) {
            error!("couldn't save the settings: {e}");
        }
    }
}

/// write(tmp) to a ".part" file next to `path`, then rename it into place: nothing watching the folder
/// ever sees a half-written file.
pub fn write_whole(path: &Path, write: impl FnOnce(&Path) -> Result<(), String>) -> Result<(), String> {
    let tmp = with_suffix(path, ".part");
    let r = write(&tmp).and_then(|_| std::fs::rename(&tmp, path).map_err(|e| why(&e)));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// An io error as text; a full drive always reads the same, whatever language Windows is in.
pub fn why(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(112) | Some(39) => "No space left on the drive".into(),
        _ => e.to_string(),
    }
}

pub fn with_suffix(path: &Path, s: &str) -> PathBuf {
    let mut n = path.as_os_str().to_os_string();
    n.push(s);
    n.into()
}

// -- registry ----------------------------------------------------------------
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn wide_path(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain([0]).collect()
}

pub enum Reg {
    Text(String),
    Num(u64),
}

pub fn reg_read(root: HKEY, key: &str, name: &str) -> Option<Reg> {
    let (k, n) = (wide(key), wide(name));
    let (mut kind, mut size) = (0u32, 0u32);
    unsafe {
        if RegGetValueW(root, k.as_ptr(), n.as_ptr(), RRF_RT_ANY, &mut kind, std::ptr::null_mut(), &mut size) != 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize + 2];
        size = buf.len() as u32;
        if RegGetValueW(root, k.as_ptr(), n.as_ptr(), RRF_RT_ANY, &mut kind, buf.as_mut_ptr().cast(), &mut size) != 0 {
            return None;
        }
        buf.truncate(size as usize);
        Some(match kind {
            REG_DWORD => Reg::Num(u32::from_le_bytes(buf[..4].try_into().ok()?) as u64),
            REG_QWORD => Reg::Num(u64::from_le_bytes(buf[..8].try_into().ok()?)),
            _ => {
                let w: Vec<u16> = buf.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
                Reg::Text(String::from_utf16_lossy(&w))
            }
        })
    }
}

pub fn reg_text(root: HKEY, key: &str, name: &str) -> Option<String> {
    match reg_read(root, key, name)? {
        Reg::Text(s) => Some(s),
        Reg::Num(n) => Some(n.to_string()),
    }
}

pub fn reg_set(key: &str, name: &str, value: Option<&str>) -> bool {
    let (k, n) = (wide(key), wide(name));
    unsafe {
        match value {
            Some(v) => {
                let v = wide(v);
                RegSetKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr(), REG_SZ, v.as_ptr().cast(), v.len() as u32 * 2) == 0
            }
            None => RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr()) == 0,
        }
    }
}

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

pub fn autostart_on() -> bool {
    reg_text(HKEY_CURRENT_USER, RUN, APP).is_some()
}

pub fn set_autostart(on: bool) {
    let exe = std::env::current_exe().unwrap_or_default();
    reg_set(RUN, APP, on.then(|| format!("\"{}\"", exe.display())).as_deref());
}

// -- folders ---------------------------------------------------------------------
pub fn reg_key() -> String {
    format!("Software\\{APP}")
}

pub fn chosen_folder(cfg: &Cfg) -> Option<PathBuf> {
    let raw = reg_text(HKEY_CURRENT_USER, &reg_key(), "VideosFolder").filter(|s| !s.is_empty());
    let raw = raw.unwrap_or_else(|| cfg.s("save_folder").to_string());
    (!raw.is_empty()).then(|| PathBuf::from(expand_vars(&raw)))
}

pub fn default_folder() -> PathBuf {
    crate::win::known_folder(&crate::win::FOLDER_VIDEOS).unwrap_or_else(|| home().join("Videos")).join(APP)
}

pub fn videos_folder(cfg: &Cfg) -> PathBuf {
    if let Some(p) = chosen_folder(cfg) {
        if std::fs::create_dir_all(&p).is_ok() {
            return p;
        }
    }
    let p = default_folder(); // (also when the chosen drive is no longer connected)
    let _ = std::fs::create_dir_all(&p);
    p
}

pub fn expand_vars(s: &str) -> String {
    let re = regex::Regex::new("%([^%]+)%").unwrap();
    re.replace_all(s, |c: &regex::Captures| std::env::var(&c[1]).unwrap_or_else(|_| c[0].to_string())).into_owned()
}

pub fn find_ffmpeg(name: &str) -> Option<PathBuf> {
    let here = std::env::current_exe().ok()?.parent()?.join("ffmpeg.exe");
    if here.exists() {
        return Some(here);
    }
    let p = PathBuf::from(name);
    if p.is_absolute() && p.exists() {
        return Some(p);
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .flat_map(|d| [d.join(name), d.join(format!("{name}.exe"))])
        .find(|p| p.is_file())
}

// -- words -------------------------------------------------------------------------
pub fn say_length(sec: i64) -> String {
    if sec < 60 {
        return format!("{sec} seconds");
    }
    let (m, s) = (sec / 60, sec % 60);
    if s == 0 { format!("{m} minute{}", if m == 1 { "" } else { "s" }) } else { format!("{m}:{s:02}") }
}

pub fn short_length(sec: i64) -> String {
    match sec {
        s if s < 60 => format!("{s}s"),
        s if s % 60 == 0 => format!("{}m", s / 60),
        s => format!("{}:{:02}", s / 60, s % 60),
    }
}

pub fn clock(sec: f64) -> String {
    let s = sec.max(0.0) as i64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

pub fn same_hotkey(a: &str, b: &str) -> bool {
    let set = |s: &str| {
        let mut v: Vec<String> = s.to_lowercase().split('+').map(|p| p.trim().to_string()).collect();
        v.sort();
        v
    };
    !a.is_empty() && !b.is_empty() && set(a) == set(b)
}

pub fn pretty_keys(keys: &str) -> String {
    keys.split('+').map(pretty_key).collect::<Vec<_>>().join("+")
}

pub fn pretty_key(p: &str) -> String {
    if p.chars().count() == 1 {
        return p.to_uppercase();
    }
    let mut c = p.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase()).unwrap_or_default()
}

/// Tests: as if Windows' clock was set to another time, by this many seconds.
#[cfg(not(feature = "ship"))]
pub static CLOCK_SET: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// Windows' clock, in seconds since 1970. It can be set to another time at any moment (by hand, or from the internet
/// shortly after the PC starts): only for names, and for what other programs say.
pub fn windows_time() -> f64 {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    #[cfg(not(feature = "ship"))]
    let t = t + CLOCK_SET.load(std::sync::atomic::Ordering::SeqCst) as f64;
    t
}

/// Echo's own clock, which everything recorded counts by: Windows' time when Echo started, and then simply on.
pub fn now() -> f64 {
    static START: OnceLock<(f64, std::time::Instant)> = OnceLock::new();
    let (t, at) = START.get_or_init(|| (windows_time(), std::time::Instant::now()));
    t + at.elapsed().as_secs_f64()
}

/// How much further Windows' clock is than Echo's own.
pub fn clock_gap() -> f64 {
    windows_time() - now()
}

pub fn local(t: f64) -> chrono::DateTime<chrono::Local> {
    chrono::DateTime::from_timestamp(t.floor() as i64, (t.rem_euclid(1.0) * 1e9) as u32).unwrap_or_default().into()
}

/// A moment on Echo's clock, for a file's name.
pub fn stamp(t: f64) -> String {
    local(t + clock_gap()).format("%Y-%m-%d %H-%M-%S").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fraction_never_becomes_zero() {
        let mut m = defaults();
        for k in ["buffer_minutes", "fps", "quick_clip_seconds", "max_bitrate_mbps"] {
            m.insert(k.into(), json!(0.5));
        }
        let c = Cfg::clean(m);
        for k in ["buffer_minutes", "fps", "quick_clip_seconds", "max_bitrate_mbps"] {
            assert!(c.i(k) >= 1, "{k} = {}", c.i(k));
        }
    }
}
