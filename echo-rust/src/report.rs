// Echo - Copyright (C) 2026 Echocapture and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! The report file from Settings > System > "Save a report": the PC's parts, Echo's settings and logs, how smooth
//! the newest clips are, and the app crashes Windows noted this week. It is only saved on this PC: nothing is sent.
use crate::config::*;
use crate::win::{self, args, re};
use chrono::Local;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
use windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows_sys::Win32::System::SystemInformation::*;

fn reg(key: &str, name: &str) -> String {
    reg_text(HKEY_LOCAL_MACHINE, key, name).unwrap_or_default()
}

fn run(exe: &str, a: &[String], secs: f64) -> Result<String, String> {
    Ok(String::from_utf8_lossy(&win::run(Path::new(exe), a, None, secs)?.out).into_owned())
}

const GB: f64 = 1073741824.0;

fn pc_parts(folder: &Path) -> String {
    let nt = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let mut out = vec![
        format!("Windows:    build {}.{} ({})", reg(nt, "CurrentBuild"), reg(nt, "UBR"), reg(nt, "DisplayVersion")),
        format!("Processor:  {} ({} threads)", reg(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString").trim(), std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0)),
    ];
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    unsafe { GlobalMemoryStatusEx(&mut m) };
    let g = |v: u64| v as f64 / GB;
    out.push(format!("Memory:     {:.0} GB, {:.1} GB free now; with the page file {:.0} GB, {:.1} GB free", g(m.ullTotalPhys), g(m.ullAvailPhys), g(m.ullTotalPageFile), g(m.ullAvailPageFile)));
    for i in 0..12 {
        let key = format!(r"SYSTEM\CurrentControlSet\Control\Class\{{4d36e968-e325-11ce-bfc1-08002be10318}}\{i:04}");
        let name = reg(&key, "DriverDesc");
        if !name.is_empty() {
            let size = reg(&key, "HardwareInformation.qwMemorySize").parse::<u64>().ok().filter(|s| *s > 0);
            let size = size.map(|s| format!(", {:.0} GB", g(s))).unwrap_or_default();
            out.push(format!("Graphics:   {name}{size}, driver {} ({})", reg(&key, "DriverVersion"), reg(&key, "DriverDate")));
        }
    }
    let sched = match reg(r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers", "HwSchMode").as_str() {
        "1" => "off",
        "2" => "on",
        _ => "default",
    };
    out.push(format!("GPU scheduling: {sched}"));
    if let Some(smi) = find_ffmpeg_like("nvidia-smi") {
        let q = args(["--query-gpu=memory.used,memory.total,utilization.gpu,utilization.encoder,temperature.gpu", "--format=csv,noheader"]);
        if let Ok(t) = run(&smi, &q, 20.0) {
            out.push(format!("NVIDIA now: {}", t.trim()));
        }
    }
    out.push(format!("Screens:    {}", win::screens().iter().map(|s| format!("{}x{}", s.w, s.h)).collect::<Vec<_>>().join(", ")));
    for (what, p) in [("Clips go to", folder), ("Buffer is on", data())] {
        let root = PathBuf::from(format!("{}\\", win::drive_of(p).to_uppercase()));
        let kind = match unsafe { GetDriveTypeW(wide_path(&root).as_ptr()) } {
            2 => "removable",
            3 => "fixed",
            4 => "network",
            _ => "?",
        };
        out.push(match win::free_space(&root) {
            Some(f) => format!("{what}: {} ({kind} drive, {:.0} GB free)", root.display(), g(f)),
            None => format!("{what}: {} (can't be read)", root.display()),
        });
    }
    out.join("\n")
}

fn find_ffmpeg_like(name: &str) -> Option<String> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(format!("{name}.exe"))).find(|p| p.is_file()).map(|p| p.display().to_string())
}

/// How evenly a clip's pictures and sound were recorded, from its packets (nothing is decoded).
pub fn clip_health(ff: &Path, path: &Path) -> Result<String, String> {
    let mut a = args(["-v", "error", "-i"]);
    a.push(path.display().to_string());
    a.extend(args(["-map", "0:v:0", "-map", "0:a:0?", "-c", "copy", "-f", "framecrc", "-"]));
    let text = run(&ff.display().to_string(), &a, 60.0)?;
    let mut base = [0.0; 2];
    let mut rows: [Vec<(f64, i64)>; 2] = [vec![], vec![]];
    for line in text.lines() {
        if let Some(c) = re!(r"^#tb (\d+): (\d+)/(\d+)").captures(line) {
            let n = |i: usize| c[i].parse::<f64>().unwrap_or(1.0);
            if let Some(b) = base.get_mut(n(1) as usize) {
                *b = n(2) / n(3);
            }
        } else if !line.starts_with('#') {
            let f: Vec<i64> = line.split(',').take(5).filter_map(|x| x.trim().parse().ok()).collect();
            if f.len() == 5 && (0..2).contains(&f[0]) {
                rows[f[0] as usize].push((f[2] as f64 * base[f[0] as usize], f[4]));
            }
        }
    }
    let [v, s] = &mut rows;
    if v.len() < 30 {
        return Ok("too short to check".into());
    }
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    s.sort_by(|a, b| a.0.total_cmp(&b.0));
    let gaps = |r: &[(f64, i64)]| r.windows(2).map(|w| w[1].0 - w[0].0).collect::<Vec<f64>>();
    let (g, length) = (gaps(v), v[v.len() - 1].0 - v[0].0);
    let mut sizes: Vec<i64> = v.iter().map(|x| x.1).collect();
    sizes.sort();
    let usual = sizes[sizes.len() / 2] as f64;
    let same = v.iter().filter(|x| (x.1 as f64) < usual * 0.04).count() as f64 / v.len() as f64; // tiny = the same picture again
    let top = |g: &[f64]| g.iter().cloned().fold(0.0, f64::max) * 1000.0;
    let mut out = format!("{length:.0} s, {:.1} pictures a second, {:.0}% of them repeats, longest wait {:.0} ms, {} waits over 50 ms", v.len() as f64 / length.max(0.1), same * 100.0, top(&g), g.iter().filter(|x| **x > 0.05).count());
    if !s.is_empty() {
        let g = gaps(s);
        out += &format!("; sound: longest gap {:.0} ms, {} gaps over 30 ms", top(&g), g.iter().filter(|x| **x > 0.03).count());
    }
    Ok(out)
}

/// App crashes and graphics driver resets Windows noted in the last 7 days.
fn crashes() -> Result<String, String> {
    let week = "TimeCreated[timediff(@SystemTime) <= 604800000]";
    let mut out = vec![];
    for (log, who) in [
        ("Application", "Provider[@Name='Application Error' or @Name='Application Hang']"),
        ("System", "Provider[@Name='Display' or @Name='nvlddmkm' or @Name='amdkmdag' or @Name='amduw23g' or @Name='igfx' or @Name='Microsoft-Windows-WHEA-Logger' or @Name='Microsoft-Windows-Resource-Exhaustion-Detector']"),
    ] {
        let xml = run("wevtutil", &args(["qe", log, &format!("/q:*[System[{who} and {week}]]"), "/c:15", "/rd:true", "/f:xml"]), 20.0)?;
        for ev in re!(r"(?s)<Event .*?</Event>").find_iter(&xml) {
            let ev = ev.as_str();
            let one = |r: &regex::Regex| r.captures(ev).map(|c| c[1].to_string()).unwrap_or("?".into());
            let when: String = one(re!(r#"SystemTime=['"]([^'"]+)"#)).chars().take(19).collect();
            let d: Vec<String> = re!(r"<Data[^>]*>([^<]*)</Data>").captures_iter(ev).map(|c| c[1].trim().to_string()).filter(|d| !d.is_empty()).collect();
            let d: String = d.join(" | ").chars().take(400).collect();
            out.push(format!("{when} UTC  {} {}: {d}", one(re!(r#"Provider Name=['"]([^'"]+)"#)), one(re!(r"<EventID[^>]*>(\d+)"))));
        }
    }
    Ok(if out.is_empty() { "none".into() } else { out.join("\n") })
}

fn tail(path: &Path, size: u64) -> Result<String, String> {
    let read = || -> std::io::Result<(u64, Vec<u8>)> {
        let mut f = std::fs::File::open(path)?;
        let start = f.metadata()?.len().saturating_sub(size);
        f.seek(std::io::SeekFrom::Start(start))?;
        let mut b = vec![];
        f.read_to_end(&mut b)?;
        Ok((start, b))
    };
    let (start, b) = read().map_err(|e| format!("not there: {e}"))?;
    let t = String::from_utf8_lossy(&b).replace("\r\n", "\n");
    Ok(if start > 0 { t.split_once('\n').map(|x| x.1.to_string()).unwrap_or_default() } else { t })
}

/// Take the Windows user name and the PC's name out.
fn private(mut text: String) -> String {
    let swap = |t: &str, pat: String, to: &str| regex::Regex::new(&pat).map(|r| r.replace_all(t, regex::NoExpand(to)).into_owned()).unwrap_or(t.to_string());
    let home = home().display().to_string();
    for p in [home.clone(), home.replace('\\', "/"), home.replace('\\', "\\\\")] {
        text = swap(&text, format!("(?i){}", regex::escape(&p)), "<user folder>");
    }
    for (var, to) in [("USERNAME", "<user>"), ("COMPUTERNAME", "<pc>")] {
        let name = std::env::var(var).unwrap_or_default();
        if name.chars().count() > 2 {
            text = swap(&text, format!(r"(?i)\b{}\b", regex::escape(&name)), to);
        }
    }
    text
}

/// Write the report. A part that fails says so, and the rest is still there.
pub fn make(out: &Path, cfg: &Cfg, ff: &Path, folder: &Path, clips: &[PathBuf], state: &str) -> Result<(), String> {
    let clip_lines = || {
        let l: Vec<String> = clips.iter().map(|c| {
            let when = crate::media::mtime(c).map(|t| local(t).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
            let name = c.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            format!("{when}  {name}\n    {}", clip_health(ff, c).unwrap_or_else(|e| format!("({e})")))
        }).collect();
        if l.is_empty() { "no clips".into() } else { l.join("\n") }
    };
    let parts = [
        ("PC", Ok(pc_parts(folder))),
        ("ECHO NOW", Ok(state.to_string())),
        ("SETTINGS", serde_json::to_string_pretty(&cfg.0).map_err(|e| e.to_string())),
        ("NEWEST CLIPS", Ok(clip_lines())),
        ("CRASHES THIS WEEK (Windows)", crashes()),
        ("ECHO LOG", tail(&data().join("log.txt"), 600_000)),
        ("CAPTURE LOG", tail(&data().join("ffmpeg.log"), 100_000)),
    ];
    let mut t = format!("{APP} report, Echo {VERSION}, {}\nSaved on this PC only. It has your PC's parts, Echo's settings and logs, and app crashes Windows noted this week.\n", Local::now().format("%Y-%m-%d %H:%M:%S"));
    for (title, body) in parts {
        t += &format!("\n===== {title} =====\n{}\n", body.unwrap_or_else(|e| format!("(couldn't be read: {e})")));
    }
    std::fs::write(out, format!("\u{feff}{}", private(t))).map_err(|e| why(&e))
}
