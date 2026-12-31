// Echo - Copyright (C) 2026 Echocapture and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Reading the web (WinHTTP), and finding and downloading a newer Echo.
use crate::config::*;
use crate::win::re;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Networking::WinHttp::*;

struct H(*mut core::ffi::c_void);
impl Drop for H {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

const OFFLINE: &str = "Check your internet connection.";

/// GET `url`, handing over the body piece by piece as (piece, total size or 0).
pub fn get(url: &str, secs: i32, mut each: impl FnMut(&[u8], u64) -> Result<(), String>) -> Result<(), String> {
    let last = || format!("{OFFLINE} ({})", std::io::Error::last_os_error());
    unsafe {
        let u = wide(url);
        let mut c: URL_COMPONENTS = std::mem::zeroed();
        c.dwStructSize = size_of::<URL_COMPONENTS>() as u32;
        (c.dwHostNameLength, c.dwUrlPathLength, c.dwExtraInfoLength) = (u32::MAX, u32::MAX, u32::MAX);
        if WinHttpCrackUrl(u.as_ptr(), 0, 0, &mut c) == 0 {
            return Err("not a web address".into());
        }
        let host: Vec<u16> = std::slice::from_raw_parts(c.lpszHostName, c.dwHostNameLength as usize).iter().copied().chain([0]).collect();
        let https = c.nScheme == WINHTTP_INTERNET_SCHEME_HTTPS;
        let agent = wide(&format!("Echo/{}", VERSION.replace(' ', "-")));
        let s = H(WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0));
        WinHttpSetTimeouts(s.0, secs * 1000, secs * 1000, secs * 1000, secs * 1000);
        let con = H(WinHttpConnect(s.0, host.as_ptr(), c.nPort, 0));
        let r = H(WinHttpOpenRequest(con.0, wide("GET").as_ptr(), c.lpszUrlPath, null(), null(), null(), if https { WINHTTP_FLAG_SECURE } else { 0 }));
        if r.0.is_null() {
            return Err(last());
        }
        let head = wide("Accept: application/vnd.github+json, application/json, */*");
        if WinHttpSendRequest(r.0, head.as_ptr(), u32::MAX, null(), 0, 0, 0) == 0 || WinHttpReceiveResponse(r.0, null_mut()) == 0 {
            return Err(last());
        }
        let number = |what: u32| -> u64 {
            let mut b = [0u16; 32];
            let mut n = 64;
            if WinHttpQueryHeaders(r.0, what, null(), b.as_mut_ptr().cast(), &mut n, null_mut()) == 0 {
                return 0;
            }
            String::from_utf16_lossy(&b[..n as usize / 2]).trim().parse().unwrap_or(0)
        };
        let code = number(WINHTTP_QUERY_STATUS_CODE);
        if code != 200 {
            return Err(format!("the site answered {code}"));
        }
        let total = number(WINHTTP_QUERY_CONTENT_LENGTH);
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let mut n = 0;
            if WinHttpReadData(r.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut n) == 0 {
                return Err(last());
            }
            if n == 0 {
                return Ok(());
            }
            each(&buf[..n as usize], total)?;
        }
    }
}

fn json(url: &str) -> Result<Value, String> {
    let mut all = vec![];
    get(url, 10, |b, _| {
        all.extend_from_slice(b);
        if all.len() > 2_000_000 { Err("the answer is too long".into()) } else { Ok(()) }
    })?;
    serde_json::from_slice(&all).map_err(|e| e.to_string())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Update {
    pub version: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
    pub changes: Vec<String>,
}

pub fn feed() -> String {
    match std::env::var("ECHO_UPDATE_FEED") {
        Ok(f) if !f.is_empty() => f,
        _ if UPDATE_REPO.is_empty() => String::new(),
        _ => format!("https://api.github.com/repos/{UPDATE_REPO}/releases/latest"),
    }
}

fn version_numbers(v: &str) -> Vec<u64> {
    let mut n: Vec<u64> = re!(r"\d+").find_iter(v).take(4).filter_map(|m| m.as_str().parse().ok()).collect();
    if n.is_empty() {
        n.push(0);
    }
    n
}

pub fn newer(a: &str) -> bool {
    version_numbers(a) > version_numbers(VERSION)
}

/// A release's text as plain lines: one per "- " bullet (or per line without bullets), Markdown removed.
pub fn release_changes(body: &str) -> Vec<String> {
    let lines: Vec<&str> = body.lines().map(str::trim).collect();
    let bullet = |l: &&str| ["- ", "* ", "+ ", "•"].iter().any(|b| l.starts_with(b));
    let mut pick: Vec<&str> = lines.iter().copied().filter(|l| bullet(&l)).collect();
    if pick.is_empty() {
        pick = lines.into_iter().filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
    }
    let clean = |l: &str| {
        let l = l.trim_start_matches(['-', '*', '+', '•', ' ', '\t']);
        let l = re!(r"!?\[([^\]]*)\]\([^)]*\)").replace_all(l, "$1");
        re!(r"(\*\*|__|`)").replace_all(&l, "").trim().to_string()
    };
    let keep = |l: &String| !l.is_empty() && !l.chars().all(|c| "-=_*".contains(c)) && !l.to_lowercase().starts_with("full changelog");
    pick.into_iter().map(clean).filter(keep).take(12).collect()
}

/// The newest version on offer, if there is one to offer.
pub fn fetch_update() -> Result<Option<Update>, String> {
    let feed = feed();
    if feed.is_empty() {
        return Ok(None);
    }
    let d = json(&feed)?;
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let info = if d.get("tag_name").is_some() {
        let on = |k: &str| d.get(k).and_then(Value::as_bool).unwrap_or(false);
        if on("draft") || on("prerelease") {
            return Ok(None);
        }
        let none = vec![];
        let exes: Vec<&Value> = d.get("assets").and_then(Value::as_array).unwrap_or(&none).iter().filter(|a| text(a, "name").to_lowercase().ends_with(".exe")).collect();
        let Some(a) = exes.iter().find(|a| text(a, "name").to_lowercase().contains("setup")).or(exes.first()) else { return Ok(None) };
        Update {
            version: text(&d, "tag_name").trim_start_matches(['v', 'V']).trim().replace('-', " "),
            url: text(a, "browser_download_url"),
            size: a.get("size").and_then(Value::as_u64).unwrap_or(0),
            sha256: text(a, "digest").strip_prefix("sha256:").unwrap_or("").into(),
            changes: release_changes(&text(&d, "body")),
        }
    } else {
        let changes = d.get("changes").and_then(Value::as_array);
        Update {
            version: text(&d, "version"),
            url: text(&d, "url"),
            size: d.get("size").and_then(Value::as_u64).unwrap_or(0),
            sha256: text(&d, "sha256"),
            changes: changes.map(|c| c.iter().filter_map(|v| v.as_str().map(String::from)).take(12).collect()).unwrap_or_default(),
        }
    };
    // only ever download over https (plain http is allowed just for testing on this PC)
    let ok = ["https://", "http://127.0.0.1", "http://localhost"].iter().any(|p| info.url.starts_with(p));
    Ok((ok && !info.version.is_empty()).then_some(info))
}

fn news_file() -> PathBuf {
    data().join("whatsnew.json")
}

/// What changed in this version, if it was read before.
pub fn kept_news() -> Option<Vec<String>> {
    let v: Value = serde_json::from_slice(&std::fs::read(news_file()).ok()?).ok()?;
    if v.get("version")?.as_str()? != VERSION {
        return None;
    }
    let c: Vec<String> = v.get("changes")?.as_array()?.iter().filter_map(|c| c.as_str().map(String::from)).collect();
    (!c.is_empty()).then_some(c)
}

pub fn fetch_news() -> Result<Vec<String>, String> {
    if UPDATE_REPO.is_empty() {
        return Ok(vec!["Echo, rewritten in Rust. This is a test version, to compare with the Python one.".into(), "It has its own settings, folder and shortcuts, and doesn't update itself.".into()]);
    }
    let d = json(&format!("https://api.github.com/repos/{UPDATE_REPO}/releases/tags/{}", VERSION.replace(' ', "-")))?;
    let mut c = release_changes(d.get("body").and_then(Value::as_str).unwrap_or(""));
    if c.is_empty() {
        c.push("Fixes and improvements.".into());
    }
    let _ = std::fs::write(news_file(), serde_json::json!({"version": VERSION, "changes": c}).to_string());
    Ok(c)
}

pub fn update_dir() -> PathBuf {
    data().join("update")
}

pub fn clean_old_updates() {
    for e in std::fs::read_dir(update_dir()).into_iter().flatten().flatten() {
        if e.path().extension().is_some_and(|x| x == "exe" || x == "part") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Download the new installer and make sure it arrived whole.
pub fn download(info: &Update, mut progress: impl FnMut(u64, u64)) -> Result<PathBuf, String> {
    let dir = update_dir();
    std::fs::create_dir_all(&dir).map_err(|e| why(&e))?;
    let out = dir.join(format!("Echo-Setup-{}.exe", re!(r"[^0-9A-Za-z.]").replace_all(&info.version, "")));
    write_whole(&out, |part| {
        let mut f = std::fs::File::create(part).map_err(|e| why(&e))?;
        let (mut h, mut got, mut want, mut head) = (Sha256::new(), 0u64, info.size, vec![]);
        get(&info.url, 30, |b, total| {
            f.write_all(b).map_err(|e| why(&e))?;
            h.update(b);
            if head.len() < 2 {
                head.extend_from_slice(&b[..b.len().min(2)]);
            }
            got += b.len() as u64;
            want = if total > 0 { total } else { info.size };
            progress(got, want);
            Ok(())
        })?;
        if (want > 0 && got != want) || (info.size > 0 && got != info.size) {
            return Err("The download was cut short.".into());
        }
        let hash: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if !info.sha256.is_empty() && !hash.eq_ignore_ascii_case(&info.sha256) {
            return Err("The download was damaged.".into());
        }
        if !head.starts_with(b"MZ") {
            return Err("The download isn't an installer.".into());
        }
        Ok(())
    })?;
    Ok(out)
}
