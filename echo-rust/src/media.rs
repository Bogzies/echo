// Echo - Copyright (C) 2026 Bogzies and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Recent captures and their thumbnails, the preview player, trimming, and the Recycle Bin. Nothing here draws.
use crate::audio::{Frame, Speaker, RATE};
use crate::config::*;
use crate::copies::Copies;
use crate::img::{self, Image};
use crate::win::{self, re, FineTimer, Proc};
use crate::{error, info};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

macro_rules! sv { ($($x:expr),* $(,)?) => { vec![$($x.to_string()),*] } }

pub struct Probe {
    pub dur: f64,
    pub cover: bool,
    pub size: (i32, i32),
    pub colors: Colors,
    /// a video the graphics card can play from start to finish
    pub card: bool,
    /// your voice and the PC's sound are in it on their own as well
    pub split: bool,
    pub tracks: usize,
    pub fps: f64,
}

/// How a picture's bytes are laid out. Video comes from ffmpeg in its own compact form (a brightness for each pixel,
/// colours for every four): a third of the work of having ffmpeg make it ready for the screen.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Colors {
    #[default]
    Bgra,
    Bt601,
    Bt709,
    Hdr { full: bool }, // (ffmpeg makes normal pictures of it: see hdr.rs)
}

impl Colors {
    pub fn is_hdr(self) -> bool {
        matches!(self, Colors::Hdr { .. })
    }

    /// What its pictures are once they've come from ffmpeg.
    fn shown(self) -> Colors {
        if self.is_hdr() { Colors::Bt709 } else { self }
    }
}

/// From ffmpeg's description of a video, like "yuv420p(tv, bt709, progressive)".
fn colors_of(info: &str) -> Colors {
    let Some(c) = re!(r"Video:[^\n]*?\b(yuvj?4\d\dp|nv12)\w*(?:\(([^)]*)\))?").captures(info) else { return Colors::Bgra };
    let tags = c.get(2).map(|m| m.as_str()).unwrap_or("");
    for t in tags.split(',').map(|t| t.trim().split('/').next().unwrap_or("")) {
        match t {
            "bt709" => return Colors::Bt709,
            "bt470bg" | "smpte170m" | "unknown" => return Colors::Bt601,
            "" | "tv" | "pc" | "progressive" | "top first" | "bottom first" => {}
            _ if tags.contains("smpte2084") => return Colors::Hdr { full: tags.contains("pc") },
            _ => return Colors::Bgra, // something unusual: ffmpeg knows best
        }
    }
    Colors::Bt601 // (not said: what ffmpeg assumes too)
}

pub fn probe(ff: &Path, path: &Path) -> Result<Probe, String> {
    let e = win::run(ff, &["-hide_banner".to_string(), "-i".into(), path.display().to_string()], None, 20.0)?.err;
    let n = |s: &str| s.parse::<f64>().unwrap_or(0.0);
    let dur = re!(r"Duration: (\d+):(\d+):(\d+(?:\.\d+)?)").captures(&e).map(|c| n(&c[1]) * 3600.0 + n(&c[2]) * 60.0 + n(&c[3]));
    let size = re!(r"Video:[^\n]*?\b(\d{2,5})x(\d{2,5})\b").captures(&e).map(|c| (n(&c[1]) as i32, n(&c[2]) as i32));
    let small = size.is_some_and(|s| s.0 <= 4096 && s.1 <= 4096);
    let colors = colors_of(&e);
    Ok(Probe { dur: dur.unwrap_or(0.0), cover: e.contains("(attached pic)"), size: size.unwrap_or((1920, 1080)), colors,
        card: small && (colors.is_hdr() && re!(r"Video: hevc[^\n]*?\byuv420p10le\(").is_match(&e) || re!(r"Video: h264[^\n]*?\byuv420p\(([^)]*)\)").captures(&e).is_some_and(|c| !c[1].contains("pc"))),
        split: re!(r"Audio:").find_iter(&e).count() == 3 && re!(r"handler_name\s*: My voice").is_match(&e),
        tracks: re!(r"Stream #[^\n]*Audio:").find_iter(&e).count(),
        fps: re!(r"Video:[^\n]*?, (\d+(?:\.\d+)?) tbr").captures(&e).map(|c| n(&c[1])).filter(|f| (10.0..=240.0).contains(f)).unwrap_or(FPS),
    })
}

/// How wide the small pictures are.
pub const THUMB: i32 = 720;

pub fn frame_at(ff: &Path, path: &Path, t: f64, cover: bool, colors: Colors) -> Option<Image> {
    let (hdr, dir) = to_normal(colors, "");
    let mut a = sv!["-hide_banner", "-v", "error", "-threads", "2"]; // (more would only take more memory: it's one picture)
    if !cover {
        a.extend(sv!["-ss", format!("{:.3}", t.max(0.0))]);
    }
    a.extend(sv!["-i", path.display(), "-map", if cover { "0:v:1" } else { "0:v:0" }, "-frames:v", "1", "-vf", format!("scale={THUMB}:-2{hdr}"), "-f", "image2pipe", "-c:v", "ppm", "-pix_fmt", "rgb24", "-"]);
    img::read_ppm(&win::run_at(ff, &a, dir, 30.0, BELOW_NORMAL).ok()?.out)
}

/// `count` evenly spaced pictures as one wide one (for the trim timeline).
/// For an HDR clip: the filters that give it normal colors, and the folder ffmpeg has to run in for them.
fn to_normal(colors: Colors, then: &str) -> (String, Option<&'static Path>) {
    match (colors, crate::hdr::folder) {
        (Colors::Hdr { .. }, f) => f().map_or_else(Default::default, |d| (format!(",{}", crate::hdr::filter(then)), Some(d))),
        _ => Default::default(),
    }
}

pub fn filmstrip(ff: &Path, path: &Path, dur: f64, count: i32, height: i32, colors: Colors) -> Option<Image> {
    let (hdr, dir) = to_normal(colors, "");
    // One jump for each picture, to the nearest whole picture in the file: reading all of a long 4K clip would keep
    // the processor busy for many seconds.
    // (only whole pictures are decoded, on one thread: this runs while two players are busy too)
    let mut a = sv!["-hide_banner", "-v", "error", "-filter_complex_threads", "1"];
    let (mut f, mut all) = (String::new(), String::new());
    for i in 0..count {
        let at = (i as f64 + 0.5) * dur / count as f64;
        a.extend(sv!["-threads", "1", "-skip_frame", "nokey", "-noaccurate_seek", "-ss", format!("{at:.3}"), "-an", "-i", path.display()]);
        f += &format!("[{i}:v:0]trim=end_frame=1,setpts=0,scale=-2:{height}[p{i}];");
        all += &format!("[p{i}]");
    }
    f += &format!("{all}hstack=inputs={count}{hdr}[o]");
    a.extend(sv!["-filter_complex", f, "-map", "[o]", "-frames:v", "1", "-f", "image2pipe", "-c:v", "ppm", "-pix_fmt", "rgb24", "-"]);
    img::read_ppm(&win::run_at(ff, &a, dir, 120.0, BELOW_NORMAL).ok()?.out)
}

fn encoder_args(enc: &str, q: i64) -> Vec<String> {
    let hw = match enc.split('_').next().unwrap_or("") {
        "nvenc" => sv!["-c:v", "h264_nvenc", "-preset", "p2", "-rc", "vbr", "-cq", q, "-b:v", "0"],
        "amf" => sv!["-c:v", "h264_amf", "-rc", "cqp", "-qp_i", q, "-qp_p", q],
        "qsv" => sv!["-c:v", "h264_qsv", "-global_quality", q],
        _ => {
            // half the processor at most, so the PC stays usable
            let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
            return sv!["-c:v", "libx264", "-preset", "veryfast", "-crf", q, "-threads", (n / 2).clamp(2, 12), "-pix_fmt", "yuv420p"];
        }
    };
    [hw, sv!["-pix_fmt", "nv12"]].concat()
}

/// What a clip's three sounds are: the mix (what every player plays), then the PC and your voice for Edit.
pub fn track_names() -> Vec<String> {
    let mut a = sv!["-disposition:a:0", "default", "-disposition:a:1", "0", "-disposition:a:2", "0"];
    for (i, n) in ["All sound", "PC sound", "My voice"].iter().enumerate() {
        a.extend(sv![format!("-metadata:s:a:{i}"), format!("handler_name={n}")]);
    }
    a
}

/// Rename over `dst`, waiting while another program briefly holds the file (antivirus, search, NVIDIA's gallery).
pub fn safe_replace(src: &Path, dst: &Path, tries: u32) -> Result<(), String> {
    for i in 1.. {
        match std::fs::rename(src, dst) {
            Ok(()) => return Ok(()),
            Err(e) if i >= tries || !matches!(e.raw_os_error(), Some(5 | 32 | 33)) => return Err(why(&e)),
            Err(_) => std::thread::sleep(Duration::from_millis(250)),
        }
    }
    Ok(())
}

/// What Edit made of a clip.
#[derive(Clone, Debug, Default)]
pub struct Job {
    /// (from, to, speed) of each piece that stays, in order
    pub segs: Vec<(f64, f64, f64)>,
    pub crop: Option<(i32, i32, i32, i32)>, // x, y, width, height in the video's own pixels
    /// how loud: the PC and your voice (a clip with one sound: only the first counts)
    pub gains: [f32; 2],
    /// parts of each of the two that are silent (from, to: moments of the original)
    pub quiet: [Vec<[f64; 2]>; 2],
    pub split: bool,
    pub tracks: usize,
    pub fps: f64,
    /// nothing was cut, slowed or cropped: the picture can stay exactly as it is
    pub same_picture: bool,
    pub colors: Colors,
}

/// Parts in order, and those that touch as one.
pub fn joined(parts: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut v = parts.to_vec();
    v.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let mut out: Vec<[f64; 2]> = vec![];
    for [a, b] in v {
        match out.last_mut().filter(|l| a <= l[1] + 2.0 * EDGE) {
            Some(l) => l[1] = l[1].max(b),
            None => out.push([a, b]),
        }
    }
    out
}

/// How long a sound takes to go silent and to come back, so neither clicks.
const EDGE: f64 = 0.005;

/// ffmpeg's words to silence these parts (joined) of a piece from `a` to `b`. Exact: it fades just outside each part.
fn silence(parts: &[[f64; 2]], a: f64, b: f64) -> String {
    let len = b - a;
    let mut f = String::new();
    for [x, y] in parts.iter().map(|p| [p[0] - a, p[1] - a]).filter(|p| p[1] > 0.0 && p[0] < len) {
        let (starts, ends) = (x > EDGE, y < len - EDGE);
        let m = (x.max(0.0) + y.min(len)) / 2.0;
        f += &match (starts, ends) {
            (false, false) => ",volume=0".to_string(),
            (false, true) => format!(",afade=t=in:st={y:.4}:d={EDGE}"),
            (true, false) => format!(",afade=t=out:st={:.4}:d={EDGE}", x - EDGE),
            // out up to the middle, in from there on (each alone would silence the rest of the piece)
            (true, true) => format!(",afade=t=out:st={:.4}:d={EDGE}:enable='lt(t,{m:.4})',afade=t=in:st={y:.4}:d={EDGE}:enable='gte(t,{m:.4})'", x - EDGE),
        };
    }
    if f.is_empty() { f } else { format!(",asetnsamples=n=240:p=0{f}") }
}

impl Job {
    /// The silent parts of one of the clip's sounds.
    fn quiet_in(&self, track: usize) -> Vec<[f64; 2]> {
        joined(&self.quiet[usize::from(self.split && track == 2)])
    }
    /// The sounds of the new clip: each one a mix of the old clip's sounds (which, how loud).
    /// A muted voice (or PC) is really gone from the file, not just quiet.
    fn sounds(&self) -> Vec<Vec<(usize, f32)>> {
        let [a, b] = self.gains;
        if !self.split {
            return if a <= 0.0 { vec![] } else { (0..self.tracks).map(|i| vec![(i, a)]).collect() };
        }
        match (a > 0.0, b > 0.0) {
            (false, false) => vec![],
            (true, false) => vec![vec![(1, a)]],
            (false, true) => vec![vec![(2, b)]],
            _ if a == 1.0 && b == 1.0 && self.quiet.iter().all(Vec::is_empty) => (0..3).map(|i| vec![(i, 1.0)]).collect(),
            _ => vec![vec![(1, a), (2, b)], vec![(1, a)], vec![(2, b)]],
        }
    }

    /// ffmpeg's words for all of it, without the encoder: what goes in, and what comes out.
    fn args(&self, src: &Path, hdr: Option<String>) -> (Vec<String>, Vec<String>) {
        let sounds = self.sounds();
        let plain = self.segs.len() == 1 && self.segs[0].2 == 1.0;
        let as_is = self.quiet.iter().all(Vec::is_empty) && sounds.iter().enumerate().all(|(i, s)| *s == vec![(i, 1.0)]);
        let (mut inputs, mut out, mut f) = (vec![], vec![], vec![]);
        for (a, b, _) in &self.segs {
            if !self.same_picture {
                inputs.extend(sv!["-ss", format!("{a:.4}"), "-t", format!("{:.4}", b - a)]);
            }
            inputs.extend(sv!["-i", src.display()]);
        }
        let crop = self.crop.map(|(x, y, w, h)| format!("crop={w}:{h}:{x}:{y}"));
        // the picture
        if self.same_picture || (plain && crop.is_none() && hdr.is_none()) {
            out.extend(sv!["-map", "0:v:0"]);
        } else {
            let n = self.segs.len();
            for (i, (_, _, speed)) in self.segs.iter().enumerate() {
                let mut v: Vec<String> = crop.iter().cloned().chain(hdr.clone()).collect();
                if !plain {
                    v.push(format!("setpts=PTS/{speed},fps={}:start_time=0", self.fps));
                }
                f.push(format!("[{i}:v:0]{}[v{i}]", v.join(",")));
            }
            let v = if n > 1 { (0..n).map(|i| format!("[v{i}]")).collect::<String>() } else { String::new() };
            if n > 1 {
                f.push(format!("{v}concat=n={n}:v=1:a=0[v]"));
            }
            out.extend(sv!["-map", if n > 1 { "[v]" } else { "[v0]" }]);
        }
        // the sound
        if plain && as_is {
            for i in 0..sounds.len() {
                out.extend(sv!["-map", format!("0:a:{i}")]);
            }
        } else {
            let mut used: Vec<usize> = sounds.iter().flatten().map(|s| s.0).collect();
            used.sort();
            let all = used.clone();
            used.dedup();
            let n = self.segs.len();
            for k in &used {
                let parts = self.quiet_in(*k);
                for (i, (a, b, speed)) in self.segs.iter().enumerate() {
                    let len = (b - a) / speed;
                    let quiet = if too_slow_to_hear(*speed) { ",volume=0" } else { "" };
                    let mut x = format!("[{i}:a:{k}]{LINE_UP}{}{}{quiet},apad,atrim=0:{len:.4}", silence(&parts, *a, *b), tempo(*speed));
                    if i > 0 {
                        x += ",afade=t=in:d=0.005"; // (a cut in the middle of a sound would click)
                    }
                    if i + 1 < n {
                        x += &format!(",afade=t=out:st={:.4}:d=0.005", (len - 0.005).max(0.0));
                    }
                    f.push(format!("{x}[s{k}_{i}]"));
                }
                let uses = all.iter().filter(|x| *x == k).count();
                let from: String = (0..n).map(|i| format!("[s{k}_{i}]")).collect();
                let to: String = (0..uses).map(|u| format!("[t{k}_{u}]")).collect();
                f.push(format!("{from}concat=n={n}:v=0:a=1,asplit={uses}{to}"));
            }
            let mut taken = [0usize; 64];
            for (j, s) in sounds.iter().enumerate() {
                let mut names = String::new();
                for (k, g) in s {
                    f.push(format!("[t{k}_{}]volume={g:.4}[g{j}_{k}]", taken[*k]));
                    taken[*k] += 1;
                    names += &format!("[g{j}_{k}]");
                }
                let mix = if s.len() > 1 { "amix=inputs=2:normalize=0:duration=longest,alimiter=limit=0.98:level=false:attack=1:release=50:latency=1" } else { "anull" };
                f.push(format!("{names}{mix}[o{j}]"));
                out.extend(sv!["-map", format!("[o{j}]")]);
            }
        }
        if !f.is_empty() {
            let f = f.join(";").replace("concat=n=1:v=0:a=1,", "");
            out.splice(0..0, sv!["-filter_complex", f]);
        }
        if sounds.len() == 3 && self.split {
            out.extend(track_names());
        }
        (inputs, out)
    }
}

/// Save an edited clip as a new file. Re-encoded, so every cut is exact (only the sound changed: the picture is copied).
pub fn save_edit(ff: &Path, src: &Path, job: &Job, out: &Path, enc: &str, q: i64) -> Result<(), String> {
    let tmp = with_suffix(out, ".part");
    let t = Instant::now();
    let run = |e: &str, read: &[&str]| {
        let hdr = (job.colors.is_hdr() && !job.same_picture && crate::hdr::folder().is_some()).then(|| if read.contains(&"-init_hw_device") { crate::hdr::on_card() } else { crate::hdr::filter_yuv() });
        let (inputs, outputs) = job.args(src, hdr);
        let mut video = if job.same_picture { sv!["-c:v", "copy"] } else { encoder_args(e, q) };
        if read.contains(&"-hwaccel_output_format") {
            video.truncate(video.len() - 2); // (no -pix_fmt: the pictures are the card's own)
        }
        let mut from = vec![];
        for x in &inputs {
            if x == "-i" {
                from.extend(read.iter().map(|x| x.to_string())); // (for each piece)
            }
            from.push(x.clone());
        }
        let hdr_way = read.contains(&"-init_hw_device");
        if hdr_way {
            from = from.into_iter().filter(|x| x != "-init_hw_device" && x != "vulkan").collect(); // (once is enough, and first)
            from.splice(0..0, sv!["-init_hw_device", "vulkan"]);
        }
        let args = [sv!["-hide_banner", "-v", "error", "-y"], from, outputs.clone(), video, sv!["-c:a", "aac", "-b:a", "320k", "-movflags", "+faststart", "-f", "mp4", tmp.display()]].concat();
        win::run_at(ff, &args, if job.colors.is_hdr() { crate::hdr::folder() } else { None }, 7200.0, BELOW_NORMAL).and_then(|r| if r.ok && tmp.exists() { Ok(()) } else { Err(win::tail(r.err.trim(), 300)) })
    };
    // The graphics card reads and writes the video. Which card it is may not be known yet (no game since Echo started):
    // one that isn't there says no at once. The processor only when no card can: at 4K it's ten times slower.
    let card = ["-hwaccel", "d3d11va", "-threads", "4"];
    // (NVIDIA: the pictures never leave the card, three times faster. Cropping needs them outside)
    let whole = ["-hwaccel", "cuda", "-hwaccel_output_format", "cuda", "-threads", "4"];
    let plain = ["-threads", "4"]; // (every piece has its own reader: without a limit, gigabytes of memory at 4K)
    // (an HDR clip: the card also makes the colors normal, fifteen times less work)
    let hdr = ["-init_hw_device", "vulkan", "-hwaccel", "d3d11va", "-threads", "4"];
    let known = if enc == "native" { "nvenc" } else { enc.split('_').next().unwrap_or("") };
    let encs: Vec<&str> = match known {
        _ if job.same_picture => vec!["copy"],
        "" => vec!["nvenc", "amf", "qsv", "cpu"],
        "nvenc" | "amf" | "qsv" => vec![known, "cpu"],
        _ => vec!["cpu"],
    };
    let mut r = Err(String::new());
    'all: for e in encs {
        let ways: &[&[&str]] = match e {
            "copy" => &[&[]],
            _ if job.colors.is_hdr() => &[&hdr, &card, &plain],
            "nvenc" if job.crop.is_none() => &[&whole, &card, &plain],
            _ => &[&card, &plain],
        };
        for way in ways {
            r = run(e, way);
            if r.is_err() && !src.exists() {
                // a USB drive that dropped out is often back in seconds: once more, from the start
                info!("the clip's drive went away while saving, waiting for it");
                let t = Instant::now();
                while !src.exists() && t.elapsed().as_secs() < 30 {
                    std::thread::sleep(Duration::from_millis(500));
                }
                if !src.exists() {
                    r = Err("The drive with this clip was disconnected.".into());
                    break 'all;
                }
                std::thread::sleep(Duration::from_secs(1));
                r = run(e, way);
            }
            match &r {
                Ok(()) => {
                    info!("edit saved with {e} in {:.1} s", t.elapsed().as_secs_f64());
                    break 'all;
                }
                Err(why) if why.contains("No space left") => break 'all,
                Err(why) => info!("saving the edit with {e} failed: {why}"),
            }
        }
    }
    let r = r.and_then(|_| safe_replace(&tmp, out, 40));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r.map_err(|e| if e.is_empty() { "ffmpeg failed".into() } else { e })
}

/// The exact picture at `t` (or the part of it inside `crop`) as a picture file, full size.
pub fn save_frame(ff: &Path, src: &Path, t: f64, crop: Option<(i32, i32, i32, i32)>, out: &Path, colors: Colors) -> Result<(), String> {
    let (hdr, dir) = to_normal(colors, "");
    let tmp = with_suffix(out, ".part");
    let f = crop.map(|(x, y, w, h)| format!("crop={w}:{h}:{x}:{y}")).unwrap_or("null".into());
    let a = sv!["-hide_banner", "-v", "error", "-y", "-ss", format!("{:.4}", t.max(0.0)), "-i", src.display(), "-map", "0:v:0", "-frames:v", "1", "-vf", format!("{f}{hdr}"), "-c:v", "png", "-pix_fmt", "rgb24", "-f", "image2", "-update", "1", tmp.display()];
    let r = win::run(ff, &a, dir, 60.0).and_then(|r| if r.ok && tmp.exists() { Ok(()) } else { Err(win::tail(r.err.trim(), 300)) });
    let r = r.and_then(|_| safe_replace(&tmp, out, 40));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r.map_err(|e| if e.is_empty() { "ffmpeg failed".into() } else { e })
}

pub enum Recycle {
    Done,
    /// The drive has no Recycle Bin, Windows asked to delete for good, and the answer was No.
    Kept,
    Failed(String),
}

pub fn recycle(path: &Path) -> Recycle {
    use windows_sys::Win32::UI::Shell::*;
    let mut from = wide_path(path);
    from.push(0);
    let flags = FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING;
    unsafe {
        let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
        op.wFunc = FO_DELETE;
        op.pFrom = from.as_ptr();
        op.fFlags = flags as u16;
        let r = SHFileOperationW(&mut op);
        if op.fAnyOperationsAborted != 0 {
            return Recycle::Kept;
        }
        if r != 0 || path.exists() {
            return Recycle::Failed(format!("Couldn't move it to the Recycle Bin (error {r})."));
        }
    }
    Recycle::Done
}

// -- captures --------------------------------------------------------------------
#[derive(Default)]
pub struct Info {
    pub dur: f64,
    pub size: (i32, i32),
    pub thumb: Option<Arc<Image>>,
    pub ready: bool,
    pub bytes: Option<u64>,
    pub colors: Option<Colors>, // (a video, once it's been read)
    pub card: bool,             // the graphics card can play it
    pub split: bool,            // your voice is in it on its own too
    pub tracks: usize,
    pub fps: f64,
    busy: bool,
    bad: bool, // it's there, but no picture can be made of it
}

impl Info {
    /// It wasn't there when it was going to be read.
    fn missing(&self) -> bool {
        self.ready && self.bytes.is_none()
    }
}

pub struct Capture {
    pub path: PathBuf,
    pub mtime: f64,
    pub video: bool,
    pub info: Mutex<Info>,
}
pub type Cap = Arc<Capture>;

fn ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

impl Capture {
    fn new(path: &Path, mtime: f64) -> Cap {
        let i = Info { size: (1920, 1080), ..Default::default() };
        Arc::new(Capture { path: path.into(), mtime, video: ext(path) == "mp4", info: Mutex::new(i) })
    }
    pub fn dur(&self) -> f64 {
        self.info.lock().unwrap().dur
    }
}

pub fn mtime(p: &Path) -> Option<f64> {
    Some(p.metadata().ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64())
}

pub type Files = Vec<(f64, PathBuf)>;

#[derive(Default)]
struct Known {
    scan: Option<(Instant, Files)>, // newest first
    scanning: bool,
    cache: HashMap<PathBuf, Cap>,
    gone: HashSet<PathBuf>, // being deleted: already off the list, maybe still on the disk
    todo: VecDeque<Cap>,
    wants: VecDeque<(Cap, bool)>, // for the row with all captures: only their small pictures (and keep it at hand?)
}

/// Knows the newest captures and makes their thumbnails in the background.
pub struct Gallery {
    ff: PathBuf,
    folder: Box<dyn Fn() -> PathBuf + Send + Sync>,
    changed: Box<dyn Fn() + Send + Sync>,
    k: Mutex<Known>,
    wake: Condvar,
    copies: Copies,
}

impl Gallery {
    pub fn new(ff: &Path, folder: impl Fn() -> PathBuf + Send + Sync + 'static, changed: impl Fn() + Send + Sync + 'static) -> Arc<Gallery> {
        let g = Arc::new(Gallery { ff: ff.into(), folder: Box::new(folder), changed: Box::new(changed), k: Default::default(), wake: Condvar::new(), copies: Copies::new(data().join("small pictures")) });
        let w = Arc::downgrade(&g);
        std::thread::spawn(move || {
            while let Some(g) = w.upgrade() {
                let next = {
                    let mut k = g.wake.wait_timeout_while(g.k.lock().unwrap(), Duration::from_secs(5), |k| k.todo.is_empty() && k.wants.is_empty()).unwrap().0;
                    k.todo.pop_front().map(|c| (c, None)).or_else(|| k.wants.pop_front().map(|(c, keep)| (c, Some(keep))))
                };
                match next {
                    Some((c, None)) => {
                        g.load(&c);
                        g.keep_copy(&c);
                    }
                    Some((c, Some(keep))) => g.picture(&c, keep),
                    None => {}
                }
            }
        });
        g.rescan();
        g
    }

    fn walk(&self) -> Files {
        fn dir(d: &Path, deeper: bool, out: &mut Files) {
            for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                let (p, Ok(t)) = (e.path(), e.file_type()) else { continue };
                if t.is_dir() {
                    if deeper {
                        dir(&p, false, out); // one level down: the per-game folders
                    }
                } else if ["mp4", "png", "jpg", "jpeg"].contains(&ext(&p).as_str()) {
                    let m = e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
                    out.extend(m.map(|m| (m.as_secs_f64(), p)));
                }
            }
        }
        let mut out = vec![];
        dir(&(self.folder)(), true, &mut out);
        out.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        out
    }

    /// Look through the save folder in the background: a sleeping external drive can take seconds to wake,
    /// and the menu must never wait for that.
    pub fn rescan(self: &Arc<Self>) {
        if std::mem::replace(&mut self.k.lock().unwrap().scanning, true) {
            return;
        }
        let g = self.clone();
        std::thread::spawn(move || {
            let mut files = g.walk();
            let news = {
                let mut k = g.k.lock().unwrap();
                k.scanning = false;
                k.gone.retain(|p| files.iter().any(|f| f.1 == *p)); // really gone now: nothing left to hide
                files.retain(|f| !k.gone.contains(&f.1));
                let new = k.scan.as_ref().is_none_or(|s| s.1 != files);
                let tidy = new.then(|| files.clone());
                for c in k.cache.values().filter(|c| files.iter().any(|f| f.1 == c.path)) {
                    let mut i = c.info.lock().unwrap();
                    i.ready = i.ready && !i.missing(); // (its drive is back: read it after all)
                }
                k.scan = Some((Instant::now(), files));
                tidy
            };
            if let Some(files) = news {
                g.copies.tidy(&files);
                (g.changed)();
            }
        });
    }

    /// The newest `n`, straight from the last look (never touching the disk here). `load`: read their
    /// lengths and thumbnails ahead.
    pub fn recent(self: &Arc<Self>, n: usize, load: bool) -> Vec<Cap> {
        let mut out = vec![];
        let old = {
            let mut k = self.k.lock().unwrap();
            let files: Files = k.scan.as_ref().map(|s| s.1.iter().take(n).cloned().collect()).unwrap_or_default();
            for (m, p) in files {
                let hit = k.cache.get(&p).filter(|c| c.mtime == m).cloned();
                if let Some(c) = hit.as_ref().filter(|c| load && !k.todo.iter().any(|t| Arc::ptr_eq(t, c)) && { let i = c.info.lock().unwrap(); !i.ready && !i.busy }) {
                    k.todo.push_back(c.clone()); // (only known by name so far)
                    self.wake.notify_one();
                }
                out.push(hit.unwrap_or_else(|| {
                    let c = Capture::new(&p, m);
                    if load {
                        k.cache.insert(p, c.clone());
                        k.todo.push_back(c.clone());
                        self.wake.notify_one();
                    }
                    c
                }));
            }
            if k.cache.len() > 40 {
                k.cache.retain(|_, c| Arc::strong_count(c) > 1); // (not the ones on show)
            }
            k.scan.as_ref().is_none_or(|s| s.0.elapsed().as_secs_f64() >= 1.5)
        };
        if old {
            self.rescan();
        }
        out
    }

    pub fn count(&self) -> usize {
        self.k.lock().unwrap().scan.as_ref().map_or(0, |s| s.1.len())
    }

    /// The menu is closed: only the newest one's picture stays, for the next time.
    pub fn slim(&self) {
        let k = &mut *self.k.lock().unwrap();
        k.wants.clear();
        let newest = k.scan.as_ref().and_then(|s| s.1.first());
        k.cache.iter().filter(|c| newest.is_none_or(|n| n.1 != *c.0)).for_each(|c| self.free_picture(c.1));
    }

    /// All of them, newest first, straight from the last look. Nothing is read.
    pub fn list(&self) -> Vec<Cap> {
        let k = &mut *self.k.lock().unwrap();
        let Known { scan, cache, .. } = k;
        scan.iter().flat_map(|s| &s.1).map(|(m, p)| match cache.get(p).filter(|c| c.mtime == *m) {
            Some(c) => c.clone(),
            None => {
                let c = Capture::new(p, *m);
                cache.insert(p.clone(), c.clone());
                c
            }
        }).collect()
    }

    /// Read the small pictures of these, in this order, instead of the ones asked for before.
    /// (With `false` it only has to be there for later.)
    pub fn want(&self, list: Vec<(Cap, bool)>) {
        let mut k = self.k.lock().unwrap();
        k.wants = list.into_iter().filter(|(c, keep)| {
            let (none, tried) = { let i = c.info.lock().unwrap(); (i.thumb.is_none(), i.bad) };
            let copy = self.copies.has(&c.path, c.mtime);
            // (a file that can't be read isn't tried again and again, but one whose drive was gone for a moment is)
            if *keep { none && (copy || !tried) } else { !copy && !(none && tried) }
        }).collect();
        if !k.wants.is_empty() {
            self.wake.notify_one();
        }
    }

    /// Its small picture isn't on show anymore: the copy on the disk is enough.
    pub fn free_picture(&self, c: &Cap) {
        let mut i = c.info.lock().unwrap();
        if i.thumb.is_some() && self.copies.has(&c.path, c.mtime) {
            i.thumb = None;
        }
    }

    fn keep_copy(&self, c: &Cap) {
        let (t, dur) = { let i = c.info.lock().unwrap(); (i.thumb.clone(), i.dur) };
        if let Some(t) = t.filter(|_| (!c.video || dur > 0.0) && !self.copies.has(&c.path, c.mtime)) {
            self.copies.put(&c.path, c.mtime, &t, dur);
        }
    }

    /// Only the small picture: from the copy, or else from the capture itself.
    fn picture(&self, c: &Cap, keep: bool) {
        if c.info.lock().unwrap().thumb.is_none() {
            if let Some((im, dur)) = self.copies.get(&c.path, c.mtime) {
                {
                    let mut i = c.info.lock().unwrap();
                    i.thumb = Some(Arc::new(im));
                    if i.dur == 0.0 {
                        i.dur = dur;
                    }
                }
                return (self.changed)();
            }
            {
                let mut i = c.info.lock().unwrap();
                i.ready = false; // (read before, but its picture was let go since, or its drive was gone)
            }
            self.load(c);
        }
        self.keep_copy(c);
        if !keep {
            self.free_picture(c);
        }
    }

    /// Echo just saved this: it shows up instantly.
    pub fn prime(&self, path: &Path, thumb: Option<Image>, dur: f64) {
        let Some(m) = mtime(path) else { return };
        let c = Capture::new(path, m);
        {
            let mut i = c.info.lock().unwrap();
            i.dur = dur;
            i.thumb = thumb.map(Arc::new);
        }
        {
            let mut k = self.k.lock().unwrap();
            k.gone.remove(path);
            if let Some(s) = k.scan.as_mut() {
                s.1.retain(|f| f.1 != path);
                s.1.insert(0, (m, path.into()));
            }
            k.cache.insert(path.into(), c.clone());
            k.todo.push_back(c);
        }
        self.wake.notify_one();
        (self.changed)();
    }

    /// You deleted this one: off the list at once, while the file is still being moved.
    pub fn hide(&self, path: &Path) {
        let mut k = self.k.lock().unwrap();
        k.gone.insert(path.into());
        if let Some(s) = k.scan.as_mut() {
            s.1.retain(|f| f.1 != path);
        }
    }

    /// It couldn't be deleted (or you said No): back on the list.
    pub fn unhide(self: &Arc<Self>, path: &Path) {
        self.k.lock().unwrap().gone.remove(path);
        self.rescan();
    }

    /// It's gone, or not what it was.
    pub fn refresh(self: &Arc<Self>, path: &Path) {
        {
            let mut k = self.k.lock().unwrap();
            k.cache.remove(path);
            if let Some(s) = k.scan.as_mut() {
                s.1.retain(|f| f.1 != path);
            }
        }
        self.copies.forget(path);
        self.rescan();
    }

    pub fn newest_clips(&self, n: usize) -> Vec<PathBuf> {
        let k = self.k.lock().unwrap();
        k.scan.iter().flat_map(|s| &s.1).filter(|f| ext(&f.1) == "mp4").take(n).map(|f| f.1.clone()).collect()
    }

    /// Read this one's length and thumbnail now, ahead of the rest (it's being opened).
    pub fn ensure(self: &Arc<Self>, c: &Cap) {
        if !c.info.lock().unwrap().ready {
            let (g, c) = (self.clone(), c.clone());
            std::thread::spawn(move || {
                g.load(&c);
                g.keep_copy(&c);
            });
        }
    }

    fn load(&self, c: &Cap) {
        let (mut dur, mut thumb) = {
            let mut i = c.info.lock().unwrap();
            if i.ready || i.busy {
                return;
            }
            i.busy = true;
            (i.dur, i.thumb.clone())
        };
        if thumb.is_none() {
            thumb = self.copies.get(&c.path, c.mtime).map(|t| Arc::new(t.0));
        }
        let (mut size, mut colors, mut more) = (None, None, None);
        if c.video {
            match probe(&self.ff, &c.path) {
                Ok(p) => {
                    dur = p.dur;
                    size = Some(p.size);
                    colors = Some(p.colors);
                    more = Some((p.card, p.split, p.tracks, p.fps));
                    {
                        // (known at once: the picture takes longer, and the clip may be opened before that)
                        let mut i = c.info.lock().unwrap();
                        (i.size, i.colors) = (p.size, colors);
                        (i.card, i.split, i.tracks, i.fps) = (p.card, p.split, p.tracks, p.fps);
                    }
                    if thumb.is_none() {
                        let cover = p.cover.then(|| frame_at(&self.ff, &c.path, 0.0, true, Colors::Bgra)).flatten();
                        thumb = cover.or_else(|| frame_at(&self.ff, &c.path, dur - 0.5, false, p.colors)).or_else(|| frame_at(&self.ff, &c.path, 0.0, false, p.colors)).map(Arc::new);
                    }
                }
                Err(e) => error!("thumbnail failed for {}: {e}", c.path.display()),
            }
        } else {
            size = img::size_of(&c.path);
            if thumb.is_none() {
                match img::open(&c.path) {
                    Ok(im) => {
                        size = Some((im.w, im.h));
                        thumb = Some(Arc::new(im.thumb(THUMB)));
                    }
                    Err(e) => error!("thumbnail failed for {}: {e}", c.path.display()),
                }
            }
        }
        {
            let mut i = c.info.lock().unwrap();
            i.dur = dur;
            i.thumb = thumb;
            i.colors = colors;
            if let Some(m) = more {
                (i.card, i.split, i.tracks, i.fps) = m;
            }
            i.size = size.unwrap_or(i.size);
            i.bytes = c.path.metadata().ok().map(|m| m.len());
            i.bad = i.thumb.is_none() && i.bytes.is_some();
            i.ready = true;
            i.busy = false;
        }
        (self.changed)();
    }

    /// Its length, size and sounds are needed right now (Edit): read them if that hasn't happened yet.
    pub fn read_now(&self, c: &Cap) {
        self.load(c);
        for _ in 0..200 {
            if c.info.lock().unwrap().ready {
                break;
            }
            std::thread::sleep(Duration::from_millis(20)); // (being read already)
        }
    }

    /// It has a new name: the same capture, in the same place.
    pub fn renamed(&self, old: &Cap, to: &Path) -> Cap {
        let c = Capture::new(to, old.mtime);
        {
            let (o, mut i) = (old.info.lock().unwrap(), c.info.lock().unwrap());
            *i = Info { dur: o.dur, size: o.size, thumb: o.thumb.clone(), ready: o.ready, bytes: o.bytes, colors: o.colors, card: o.card, split: o.split, tracks: o.tracks, fps: o.fps, busy: false, bad: o.bad };
        }
        self.copies.renamed(&old.path, to, old.mtime);
        let mut k = self.k.lock().unwrap();
        k.gone.remove(to);
        for f in k.scan.iter_mut().flat_map(|s| &mut s.1).filter(|f| f.1 == old.path) {
            f.1 = to.into();
        }
        k.cache.remove(&old.path);
        k.cache.insert(to.into(), c.clone());
        c
    }
}

// -- the preview player --------------------------------------------------------------
const FPS: f64 = 60.0;
const SOUND_BIT: usize = 4096 * 4; // ~85 ms of 48 kHz stereo 16-bit

/// A piece of the clip to play, from `a` to `b` (None: to the end), at some speed.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Seg {
    pub a: f64,
    pub b: Option<f64>,
    pub speed: f64,
}

/// ffmpeg's words for playing sound faster or slower without changing how voices sound.
fn tempo(speed: f64) -> String {
    let (mut left, mut out) = (speed, String::new());
    while left > 2.0 + 1e-6 || left < 0.5 - 1e-6 {
        let k = if left > 1.0 { 2.0 } else { 0.5 };
        out += &format!(",atempo={k}");
        left /= k;
    }
    if (left - 1.0).abs() > 1e-6 { out + &format!(",atempo={left:.4}") } else { out }
}

/// Slower than this, sound is only a strange drone: it's left out.
pub fn too_slow_to_hear(speed: f64) -> bool {
    speed < 0.4
}

/// (a clip's sounds don't all begin at exactly the same moment: fill up the start with silence)
const LINE_UP: &str = "aresample=48000:async=1:first_pts=0";
const BELOW_NORMAL: u32 = 0x4000;

pub struct Picture {
    pub data: Vec<u8>,
    pub colors: Colors,
}
pub type Pixels = Arc<Picture>;

impl Picture {
    pub fn fits(&self, w: i32, h: i32) -> bool {
        let n = (w * h) as usize;
        self.data.len() == if self.colors == Colors::Bgra { n * 4 } else { n * 3 / 2 }
    }

    /// The same picture (`w` by `h`) at another size: quick rather than perfect, for a moment on the way.
    pub fn scaled(&self, (w, h): (i32, i32), (tw, th): (i32, i32)) -> Picture {
        fn plane<const N: usize>(s: &[u8], w: usize, h: usize, d: &mut [u8], tw: usize, th: usize) {
            let place = |i: usize, to: usize, from: usize| {
                let at = ((i as f32 + 0.5) * from as f32 / to as f32 - 0.5).clamp(0.0, (from - 1) as f32);
                let i = (at as usize).min(from.saturating_sub(2));
                (i, (i + 1).min(from - 1), ((at - i as f32) * 128.0) as u32)
            };
            let cols: Vec<_> = (0..tw).map(|x| place(x, tw, w)).collect();
            let part = if tw * th < 1_000_000 { th } else { th.div_ceil(2) }.max(1);
            std::thread::scope(|sc| {
                for (k, d) in d.chunks_mut(part * tw * N).enumerate() {
                    let cols = &cols;
                    sc.spawn(move || {
                        let mut line = vec![0u8; w * N];
                        for (y, d) in d.chunks_exact_mut(tw * N).enumerate() {
                            let (y0, y1, v) = place(k * part + y, th, h);
                            let (a, b) = (&s[y0 * w * N..(y0 + 1) * w * N], &s[y1 * w * N..(y1 + 1) * w * N]);
                            line.iter_mut().zip(a).zip(b).for_each(|((l, a), b)| *l = ((*a as u16 * (128 - v) as u16 + *b as u16 * v as u16 + 64) >> 7) as u8);
                            for (d, (x0, x1, u)) in d.chunks_exact_mut(N).zip(cols) {
                                let (a, b) = (&line[x0 * N..][..N], &line[x1 * N..][..N]);
                                for i in 0..N {
                                    d[i] = ((a[i] as u32 * (128 - u) + b[i] as u32 * u + 64) >> 7) as u8;
                                }
                            }
                        }
                    });
                }
            });
        }
        let (w, h, tw, th) = (w as usize, h as usize, tw as usize, th as usize);
        let bgra = self.colors == Colors::Bgra;
        let mut data = vec![0; if bgra { tw * th * 4 } else { tw * th * 3 / 2 }];
        if bgra {
            plane::<4>(&self.data, w, h, &mut data, tw, th);
        } else {
            let (l, c) = data.split_at_mut(tw * th);
            let (u, v) = c.split_at_mut(tw * th / 4);
            plane::<1>(&self.data, w, h, l, tw, th);
            plane::<1>(&self.data[w * h..], w / 2, h / 2, u, tw / 2, th / 2);
            plane::<1>(&self.data[w * h * 5 / 4..], w / 2, h / 2, v, tw / 2, th / 2);
        }
        Picture { data, colors: self.colors }
    }

    /// Write row `y` of a picture `w` wide as screen pixels (BGRA).
    pub fn row(&self, y: usize, w: usize, h: usize, to: &mut [u8], tmp: &mut Vec<[i32; 3]>) {
        if self.colors == Colors::Bgra {
            return to.copy_from_slice(&self.data[y * w * 4..(y + 1) * w * 4]);
        }
        let (n, half) = (w * h, w / 2);
        let c = n + y / 2 * half;
        let (l, u, v) = (&self.data[y * w..(y + 1) * w], &self.data[c..c + half], &self.data[c + n / 4..c + n / 4 + half]);
        // (red from v, green from u and v, blue from u; in 1/8192ths)
        let k = if self.colors == Colors::Bt709 { [14686, -1747, -4366, 17305] } else { [13075, -3209, -6660, 16525] };
        if std::arch::is_x86_feature_detected!("avx2") {
            assert!(w <= l.len() && half <= u.len().min(v.len()) && w * 4 <= to.len());
            // SAFETY: this processor has AVX2, and the lengths were checked just above.
            let done = unsafe { yuv_row_avx2(l, u, v, k, to, w / 16 * 16) };
            yuv_row(&l[done..], &u[done / 2..], &v[done / 2..], k, &mut to[done * 4..], tmp)
        } else {
            yuv_row(l, u, v, k, to, tmp)
        }
    }
}

/// The first `n` pixels (a multiple of 16), 16 at a time: exactly what `yuv_row` makes of them. Returns `n`.
///
/// # Safety
/// The processor has AVX2; `l` holds `n` bytes, `u` and `v` half as many, `to` four times as many.
#[target_feature(enable = "avx2")]
unsafe fn yuv_row_avx2(l: &[u8], u: &[u8], v: &[u8], k: [i32; 4], to: &mut [u8], n: usize) -> usize {
    use std::arch::x86_64::*;
    // two factors next to each other: brightness with one colour, or both colours
    let two = |a: i32, b: i32| _mm256_set1_epi32((a & 0xFFFF) | b << 16);
    let (kr, kg, kb, one) = (two(9539, k[0]), two(k[1], k[2]), two(9539, k[3]), two(9539, 4096));
    let (half, ones) = (_mm256_set1_epi32(4096), _mm256_set1_epi16(1));
    for x in (0..n).step_by(16) {
        // SAFETY: the caller promised that much room; each step reads 16 + 8 + 8 bytes and writes 64.
        unsafe {
            let y = _mm256_sub_epi16(_mm256_cvtepu8_epi16(_mm_loadu_si128(l.as_ptr().add(x).cast())), _mm256_set1_epi16(16));
            // (each colour counts for two pixels)
            let wide = |c: &[u8]| {
                let c = _mm_loadl_epi64(c.as_ptr().add(x / 2).cast());
                _mm256_sub_epi16(_mm256_cvtepu8_epi16(_mm_unpacklo_epi8(c, c)), _mm256_set1_epi16(128))
            };
            let (u, v) = (wide(u), wide(v));
            let sum = |a: __m256i, b: __m256i| _mm256_srai_epi32::<13>(_mm256_add_epi32(a, b));
            let with = |c: __m256i, k: __m256i| {
                _mm256_packs_epi32(sum(_mm256_madd_epi16(_mm256_unpacklo_epi16(y, c), k), half), sum(_mm256_madd_epi16(_mm256_unpackhi_epi16(y, c), k), half))
            };
            let (r, b) = (with(v, kr), with(u, kb));
            let g = _mm256_packs_epi32(
                sum(_mm256_madd_epi16(_mm256_unpacklo_epi16(y, ones), one), _mm256_madd_epi16(_mm256_unpacklo_epi16(u, v), kg)),
                sum(_mm256_madd_epi16(_mm256_unpackhi_epi16(y, ones), one), _mm256_madd_epi16(_mm256_unpackhi_epi16(u, v), kg)),
            );
            // blue and red, green and solid; then the four of each pixel together
            let (br, ga) = (_mm256_packus_epi16(b, r), _mm256_packus_epi16(g, _mm256_set1_epi16(255)));
            let (bg, ra) = (_mm256_unpacklo_epi8(br, ga), _mm256_unpackhi_epi8(br, ga));
            let (p, q) = (_mm256_unpacklo_epi16(bg, ra), _mm256_unpackhi_epi16(bg, ra));
            let o = to.as_mut_ptr().add(x * 4);
            _mm256_storeu_si256(o.cast(), _mm256_permute2x128_si256::<0x20>(p, q));
            _mm256_storeu_si256(o.add(32).cast(), _mm256_permute2x128_si256::<0x31>(p, q));
        }
    }
    n
}

#[inline(always)]
fn yuv_row(l: &[u8], u: &[u8], v: &[u8], k: [i32; 4], to: &mut [u8], tmp: &mut Vec<[i32; 3]>) {
    tmp.resize(u.len(), [0; 3]);
    for ((t, u), v) in tmp.iter_mut().zip(u).zip(v) {
        let (u, v) = (*u as i32 - 128, *v as i32 - 128);
        *t = [k[3] * u + 4096, k[1] * u + k[2] * v + 4096, k[0] * v + 4096];
    }
    for ((o, l), t) in to.chunks_exact_mut(8).zip(l.chunks_exact(2)).zip(tmp.iter()) {
        let (a, b) = ((l[0] as i32 - 16) * 9539, (l[1] as i32 - 16) * 9539);
        for i in 0..3 {
            o[i] = ((a + t[i]) >> 13).clamp(0, 255) as u8;
            o[i + 4] = ((b + t[i]) >> 13).clamp(0, 255) as u8;
        }
        o[3] = 255;
        o[7] = 255;
    }
}

struct Shared {
    ff: PathBuf,
    path: PathBuf,
    size: (i32, i32),
    len: f64, // how long the video is; 0: not known
    gen: AtomicU64,
    paused: AtomicBool,
    wait: AtomicBool, // show the first picture, but don't start yet
    volume: AtomicU32,
    pos: Mutex<f64>,
    frame: Mutex<(u64, Option<Pixels>)>,
    procs: Mutex<Vec<Arc<Proc>>>,
    /// play the PC's sound and your voice from their own tracks (Edit), each with its own volume
    pair: AtomicBool,
    gains: [AtomicU32; 2],
    /// the silent parts of each (joined)
    quiet: Mutex<[Vec<[f64; 2]>; 2]>,
    colors: OnceLock<Colors>,
    how: AtomicU8,
    card_free: AtomicBool, // the card may play it, if it turns out it can
}

/// How a video is decoded. On the processor: takes no graphics memory from a running game.
const SOFT: u8 = 0;
/// NVIDIA's video chip decodes and shrinks it: a tenth of the work for the processor. (Only when no game is running.)
const CARD: u8 = 1;
/// The processor can't keep up or doesn't know this video: whatever graphics card there is helps.
const HELP: u8 = 2;

/// Starting up on the graphics card takes a decoder about 200 MB that it never looks at again: after this long
/// that goes back to Windows.
const SETTLED: Duration = Duration::from_millis(500);

/// The decoders for one spot in the clip, started before it's clicked.
struct Ahead {
    t: f64,
    dead: AtomicBool,
    video: OnceLock<Option<Stream>>,
    sound: OnceLock<Option<Stream>>,
}

/// A pipe with room for `size` bytes: its reading end, and its writing end for the program that's started.
fn big_pipe(size: u32) -> std::io::Result<(std::fs::File, std::fs::File)> {
    use std::os::windows::io::FromRawHandle;
    let (mut r, mut w) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: on success both handles are new and ours alone, so each File may own one.
    unsafe {
        if windows_sys::Win32::System::Pipes::CreatePipe(&mut r, &mut w, std::ptr::null(), size) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok((std::fs::File::from_raw_handle(r as _), std::fs::File::from_raw_handle(w as _)))
    }
}

/// A running decoder and the first bit it made.
struct Stream {
    proc: Arc<Proc>,
    pipe: Mutex<Option<std::fs::File>>,
    first: Mutex<Option<Vec<u8>>>,
}

impl Ahead {
    fn cancel(&self) {
        self.dead.store(true, SeqCst);
        for s in [self.video.get(), self.sound.get()].into_iter().flatten().flatten() {
            *s.pipe.lock().unwrap() = None;
            s.proc.end();
        }
    }
}

pub struct Player {
    s: Arc<Shared>,
    ahead: Option<Arc<Ahead>>,
}

impl Shared {
    /// Something else plays from now on, and isn't paused. (With the picture locked: what played before can't show
    /// another one, or pause this, in between.)
    fn next_gen(&self) -> u64 {
        let _f = self.frame.lock().unwrap();
        self.paused.store(false, SeqCst);
        self.gen.fetch_add(1, SeqCst) + 1
    }

    fn live(&self, gen: u64) -> bool {
        self.gen.load(SeqCst) == gen
    }

    fn open(&self, t: f64, dur: Option<f64>, sound: bool, speed: f64) -> std::io::Result<(Arc<Proc>, std::fs::File)> {
        let mut a = sv!["-hide_banner", "-v", "error"];
        if !sound {
            self.colors(); // (also finds out if the card can play it)
        }
        let how = self.how.load(SeqCst);
        if !sound {
            let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) / 2;
            let most = (4.0 * speed.max(1.0)) as usize; // (played faster: that many more pictures to decode)
            a.extend(match how {
                SOFT => sv!["-threads", n.clamp(1, most), "-filter_threads", "2"],
                CARD => sv!["-hwaccel", "cuda", "-hwaccel_output_format", "cuda", "-threads", "1", "-filter_threads", "1"],
                _ => sv!["-hwaccel", "auto"],
            });
        }
        a.extend(sv!["-ss", format!("{:.3}", t.max(0.0))]);
        if let Some(d) = dur {
            a.extend(sv!["-t", format!("{:.3}", d.max(0.05))]);
        }
        a.extend(sv!["-i", self.path.display()]);
        if !sound {
            a.extend(sv!["-map", "0:v:0", "-an"]);
        }
        if sound && self.pair.load(SeqCst) {
            let f = format!("[0:a:1]{LINE_UP}[p];[0:a:2]{LINE_UP}[v];[p][v]join=inputs=2:channel_layout=quad:map=0.0-FL|0.1-FR|1.0-BL|1.1-BR{}[o]", tempo(speed));
            a.extend(sv!["-filter_complex", f, "-map", "[o]", "-c:a", "pcm_s16le", "-f", "s16le", "-"]);
        } else if sound {
            a.extend(sv!["-map", "0:a:0", "-vn", "-af", format!("{LINE_UP}{}", tempo(speed)), "-f", "s16le", "-ac", "2", "-ar", RATE, "-"]);
        } else {
            let (w, h) = self.size;
            let pace = if speed == 1.0 { String::new() } else { format!("setpts=PTS/{speed},") };
            let (more, pix) = if self.colors() == Colors::Bgra { ("", "bgra") } else { (":force_divisible_by=2:out_range=tv,format=yuv420p", "yuv420p") };
            let more = match self.colors() {
                Colors::Hdr { full } => format!(":force_divisible_by=2:out_range={},format=yuv420p", if full { "pc" } else { "tv" }), // (as it is: Echo does the rest)
                _ => more.to_string(),
            };
            let scale = if how == CARD {
                format!("scale_cuda={w}:{h}:force_original_aspect_ratio=decrease:force_divisible_by=2:format=yuv420p,hwdownload,format=yuv420p")
            } else {
                format!("scale={w}:{h}:force_original_aspect_ratio=decrease{more}")
            };
            a.extend(sv!["-vf", format!("{pace}fps={FPS}:start_time=0,{scale},pad={w}:{h}:(ow-iw)/2:(oh-ih)/2"), "-pix_fmt", pix, "-f", "rawvideo", "-"]);
        }
        let mut c = Command::new(&self.ff);
        let (out, end) = big_pipe(if sound { 1 << 16 } else { self.frame_bytes() as u32 })?; // (a whole picture: in little pieces it costs more)
        c.args(&a).stdin(Stdio::null()).stdout(end).stderr(Stdio::null());
        let p = Proc::start(&mut c, if sound { 0 } else { BELOW_NORMAL })?;
        if !sound && how != SOFT {
            p.on_card();
        }
        Ok((p, out))
    }

    fn colors(&self) -> Colors {
        *self.colors.get_or_init(|| {
            let Ok(p) = probe(&self.ff, &self.path) else { return Colors::default() };
            if p.card && self.card_free.load(SeqCst) {
                self.how.store(CARD, SeqCst);
            }
            p.colors
        })
    }

    fn frame_bytes(&self) -> usize {
        let n = (self.size.0 * self.size.1) as usize;
        if self.colors() == Colors::Bgra { n * 4 } else { n * 3 / 2 }
    }

    /// Start a decoder and wait for its first `n` bytes.
    fn begin(&self, t: f64, dur: Option<f64>, sound: bool, speed: f64, n: usize) -> Option<Stream> {
        let (proc, mut pipe) = self.open(t, dur, sound, speed).ok()?;
        let mut first = vec![0; n];
        let got = fill(&mut pipe, &mut first);
        if got == 0 || (!sound && got < n) {
            proc.end();
            return None;
        }
        first.truncate(got);
        Some(Stream { proc, pipe: Mutex::new(Some(pipe)), first: Mutex::new(Some(first)) })
    }

    fn keep(&self, gen: u64, p: &Arc<Proc>) {
        self.procs.lock().unwrap().push(p.clone());
        if !self.live(gen) {
            p.end(); // (clicked somewhere else while it started)
        }
    }

    /// Bytes of one moment of sound: stereo, or two times stereo.
    fn sound_frame(&self) -> usize {
        if self.pair.load(SeqCst) { 8 } else { 4 }
    }

    /// Start the decoders for a piece before it's needed.
    fn get_ahead(self: &Arc<Self>, t: f64, seg: Seg) -> Arc<Ahead> {
        let h = Arc::new(Ahead { t, dead: false.into(), video: OnceLock::new(), sound: OnceLock::new() });
        for sound in [false, true] {
            let (h, s) = (h.clone(), self.clone());
            std::thread::spawn(move || {
                let n = if sound { SOUND_BIT / 4 * s.sound_frame() } else { s.frame_bytes() };
                let no = h.dead.load(SeqCst) || sound && too_slow_to_hear(seg.speed);
                let r = if no { None } else { s.begin(t, seg.b.map(|b| b - t), sound, seg.speed, n) };
                let _ = if sound { h.sound.set(r) } else { h.video.set(r) };
                if h.dead.load(SeqCst) {
                    return h.cancel();
                }
                if let (false, true, Some(Some(v))) = (sound, s.how.load(SeqCst) != SOFT, h.video.get()) {
                    std::thread::sleep(SETTLED); // (it's waiting for its turn by now)
                    v.proc.trim_memory();
                }
            });
        }
        h
    }

    /// Can the video be read? (A USB drive sometimes vanishes for a moment.)
    fn there(&self) -> bool {
        std::fs::File::open(&self.path).is_ok()
    }

    /// Wait until the video can be read (again). False: something else plays by now.
    fn wait_for_file(&self, gen: u64) -> bool {
        while self.live(gen) {
            if self.there() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        false
    }

    /// Play the pieces one after the other, over and over, beginning with piece `i` at `t`.
    fn run(self: Arc<Self>, gen: u64, segs: Vec<Seg>, mut i: usize, mut t: f64, mut hold: bool, mut ahead: Option<Arc<Ahead>>) {
        let _fine = FineTimer::new();
        if !self.wait_for_file(gen) {
            return ahead.iter().for_each(|h| h.cancel());
        }
        let hdr = if let Colors::Hdr { full } = self.colors() { Some(crate::hdr::Fast::get(full)) } else { None };
        struct Coming(Option<Arc<Ahead>>); // the piece after this one
        impl Drop for Coming {
            fn drop(&mut self) {
                if let Some(h) = self.0.take() {
                    h.cancel();
                }
            }
        }
        let mut coming = Coming(None);
        let mut pool: Vec<Pixels> = vec![];
        let mut again = false; // carrying on where the video suddenly ended
        while self.live(gen) {
            if let Some(h) = &ahead {
                while h.video.get().is_none() && self.live(gen) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                if !self.live(gen) {
                    return h.cancel();
                }
                if matches!(h.video.get(), Some(None)) {
                    h.cancel(); // that start failed: start again here
                    ahead = None;
                }
            }
            let Seg { b, speed, .. } = segs[i];
            let dur = b.map(|b| b - t);
            let how = self.how.load(SeqCst);
            let mut first = None;
            let opened = match ahead.as_ref().and_then(|h| h.video.get()).and_then(Option::as_ref) {
                Some(s) => {
                    first = s.first.lock().unwrap().take();
                    s.pipe.lock().unwrap().take().map(|p| (s.proc.clone(), p))
                }
                None => self.open(t, dur, false, speed).ok(),
            };
            let Some((proc, mut pipe)) = opened else { return };
            self.keep(gen, &proc);
            // sound and picture start together
            let quiet = hold || too_slow_to_hear(speed);
            let (go, ready) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(quiet)));
            if !quiet {
                let (me, go, ready, h) = (self.clone(), go.clone(), ready.clone(), ahead.take());
                std::thread::spawn(move || {
                    if let Err(e) = me.play_sound(gen, t, dur, speed, &go, &ready, h) {
                        info!("preview sound failed: {e}");
                    }
                    ready.store(true, SeqCst); // (no sound, or no speakers: the picture doesn't wait)
                });
            }
            ahead = None;
            if segs.len() > 1 && !hold && coming.0.is_none() {
                let next = segs[(i + 1) % segs.len()];
                coming.0 = Some(self.get_ahead(next.a, next));
            }
            let (mut start, mut n, mut behind) = (Instant::now(), 0u64, false);
            let (since, mut big) = (Instant::now(), how != SOFT);
            let mut settle = || {
                if big && since.elapsed() > SETTLED {
                    big = false;
                    proc.trim_memory();
                }
            };
            while self.live(gen) {
                let buf: Pixels = match first.take() {
                    Some(mut data) => {
                        if let Some(h) = &hdr {
                            h.apply(&mut data, self.size);
                        }
                        Arc::new(Picture { data, colors: self.colors().shown() })
                    }
                    None => {
                        // reuse a picture nobody shows any more
                        let mut p = match pool.iter().position(|p| Arc::strong_count(p) == 1) {
                            Some(i) => pool.swap_remove(i),
                            None => Arc::new(Picture { data: vec![0; self.frame_bytes()], colors: self.colors().shown() }),
                        };
                        let Some(v) = Arc::get_mut(&mut p) else { continue };
                        if fill(&mut pipe, &mut v.data) < v.data.len() {
                            break;
                        }
                        if let Some(h) = &hdr {
                            h.apply(&mut v.data, self.size);
                        }
                        p
                    }
                };
                if n == 0 {
                    if self.wait.load(SeqCst) && self.live(gen) {
                        {
                            let mut f = self.frame.lock().unwrap();
                            f.0 += 1;
                            f.1 = Some(buf.clone());
                        }
                        while self.wait.load(SeqCst) && self.live(gen) {
                            std::thread::sleep(Duration::from_millis(3));
                        }
                    }
                    let w = Instant::now();
                    while !ready.load(SeqCst) && w.elapsed().as_millis() < 300 {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    start = Instant::now();
                    go.store(true, SeqCst);
                }
                let due = start + Duration::from_secs_f64(n as f64 / FPS);
                let now = Instant::now();
                if due > now {
                    std::thread::sleep(due - now);
                } else if how != HELP && n > 30 && (now - due).as_secs_f64() > 0.5 && !self.paused.load(SeqCst) {
                    behind = true; // (it can't keep up with this clip)
                    break;
                }
                if self.paused.load(SeqCst) {
                    let from = Instant::now();
                    while self.paused.load(SeqCst) && self.live(gen) {
                        settle();
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    start += from.elapsed();
                }
                {
                    let mut f = self.frame.lock().unwrap();
                    if !self.live(gen) {
                        break;
                    }
                    if std::mem::take(&mut hold) {
                        self.paused.store(true, SeqCst); // show this one picture, then wait paused
                    }
                    f.0 += 1;
                    f.1 = Some(buf.clone());
                    *self.pos.lock().unwrap() = t + n as f64 / FPS * speed;
                }
                pool.push(buf);
                n += 1;
                settle();
            }
            drop(pipe);
            proc.end();
            if !self.live(gen) {
                return;
            }
            // Did the drive vanish? Then nobody is too slow: wait for it, and carry on from here.
            let odd = behind || n == 0;
            let gone = !self.there() || odd && {
                std::thread::sleep(Duration::from_millis(300)); // (Windows may need a moment to notice)
                !self.there()
            };
            // (back already, or cut off while it was paused: it ended long before it should)
            let end = if self.len > 0.0 { b.unwrap_or(self.len).min(self.len) } else { b.unwrap_or(0.0) };
            again &= n < 60; // (it played on well since then)
            let early = !odd && !again && t + n as f64 / FPS * speed < end - speed.max(1.0);
            if gone || early {
                if gone {
                    info!("preview: the video can't be reached, waiting for it");
                }
                self.procs.lock().unwrap().iter().for_each(|p| p.end());
                if let Some(h) = coming.0.take() {
                    h.cancel();
                }
                if !self.wait_for_file(gen) {
                    return;
                }
                if gone {
                    info!("preview: the video is back");
                }
                if n > 0 {
                    t = *self.pos.lock().unwrap();
                }
                again = early;
                continue;
            }
            // (ended at the same spot again: the file itself is damaged there, so on with the next piece)
            if odd && how != HELP && !(n == 0 && again) {
                let (who, next) = if how == CARD { ("graphics card", "processor") } else { ("processor", "graphics card") };
                info!("preview: the {who} {}, using the {next}", if behind { "can't keep up" } else { "couldn't decode it" });
                self.how.store(if how == CARD { SOFT } else { HELP }, SeqCst);
                self.procs.lock().unwrap().iter().for_each(|p| p.end());
                t = if behind { *self.pos.lock().unwrap() } else { t };
                continue;
            }
            if n == 0 {
                std::thread::sleep(Duration::from_millis(300)); // nothing decoded: don't spin
            }
            again = false;
            self.procs.lock().unwrap().retain(|p| p.alive());
            i = (i + 1) % segs.len(); // the next piece, or back to the start
            t = segs[i].a;
            ahead = coming.0.take();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn play_sound(&self, gen: u64, t: f64, dur: Option<f64>, speed: f64, go: &AtomicBool, ready: &AtomicBool, ahead: Option<Arc<Ahead>>) -> windows::core::Result<()> {
        if let Some(h) = &ahead {
            while h.sound.get().is_none() && self.live(gen) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let (mut first, mut opened) = (None, None);
        if let Some(s) = ahead.as_ref().and_then(|h| h.sound.get()).and_then(Option::as_ref) {
            first = s.first.lock().unwrap().take();
            opened = s.pipe.lock().unwrap().take().map(|p| (s.proc.clone(), p));
        }
        let Some((proc, mut pipe)) = opened.or_else(|| self.open(t, dur, true, speed).ok()) else { return Ok(()) };
        self.keep(gen, &proc);
        let fb = self.sound_frame(); // bytes of one moment
        let mut bit = vec![0; SOUND_BIT / 4 * fb];
        let mut pending = first.unwrap_or_default();
        if pending.is_empty() {
            let n = fill(&mut pipe, &mut bit);
            pending.extend_from_slice(&bit[..n]);
        }
        let r = (|| {
            if pending.is_empty() {
                return Ok(()); // the clip has no sound
            }
            let out = Speaker::open()?;
            unsafe {
                use windows_sys::Win32::System::Threading::*;
                SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
            }
            ready.store(true, SeqCst);
            while !go.load(SeqCst) {
                if !self.live(gen) {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            // 10 ms at a time; the volume glides within each, so starting, pausing and skipping never click
            let piece = 480 * fb;
            let each = || [0, 1].map(|i| f32::from_bits(self.gains[i].load(SeqCst)));
            let (mut ended, mut gain, mut mine) = (false, 0f32, each());
            // where in the clip this is, and how open each sound is: a silent part closes it in EDGE seconds
            let (mut at, step, slope) = (t, speed / 48000.0, 1.0 / (EDGE * 48000.0) as f32);
            let mut open: Option<[f32; 2]> = None;
            loop {
                if !ended && pending.len() < 4 * piece {
                    let n = fill(&mut pipe, &mut bit);
                    ended = n < bit.len();
                    pending.extend_from_slice(&bit[..n]);
                }
                let n = piece.min(pending.len() / fb * fb);
                if n == 0 {
                    break;
                }
                let (live, paused) = (self.live(gen), self.paused.load(SeqCst));
                if live && paused && gain == 0.0 {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                }
                let last = ended && pending.len() <= piece;
                let to = if live && !paused && !last { f32::from_bits(self.volume.load(SeqCst)) } else { 0.0 };
                let m = (n / fb).max(2) as f32 - 1.0;
                let to_mine = each();
                let quiet = self.quiet.lock().unwrap().clone();
                let shut = |j: usize, t: f64| quiet[j].iter().any(|q| q[0] - EDGE * speed <= t && t < q[1]);
                let from = open.unwrap_or_else(|| [0, 1].map(|j| if shut(j, at) { 0.0 } else { 1.0 }));
                let mut now = from;
                let a: Vec<Frame> = pending[..n].chunks_exact(fb).enumerate().map(|(i, b)| {
                    let part = i as f32 / m;
                    let k = (gain + (to - gain) * part) / 32768.0;
                    let mut f = [0f32; 2];
                    for (j, b) in b.chunks_exact(4).enumerate() {
                        if !quiet[j].is_empty() || now[j] < 1.0 {
                            let to = if shut(j, at + i as f64 * step) { 0.0 } else { 1.0 };
                            now[j] += (to - now[j]).clamp(-slope, slope);
                        }
                        let g = (mine[j] + (to_mine[j] - mine[j]) * part) * now[j];
                        f[0] += i16::from_le_bytes([b[0], b[1]]) as f32 * g;
                        f[1] += i16::from_le_bytes([b[2], b[3]]) as f32 * g;
                    }
                    f.map(|v| v.clamp(-32768.0, 32767.0) * k)
                }).collect();
                mine = to_mine;
                out.play(&a)?;
                gain = to;
                if !live {
                    break;
                }
                open = Some(if paused { from } else { now });
                if !paused {
                    at += (n / fb) as f64 * step;
                    pending.drain(..n); // (a piece faded out by a pause is played again after it)
                }
            }
            let end = Instant::now();
            while out.waiting()? > 0 && end.elapsed().as_millis() < 200 {
                std::thread::sleep(Duration::from_millis(2));
            }
            Ok(())
        })();
        proc.kill();
        r
    }
}

/// Fill `buf` from the pipe; returns how much came before it ended.
fn fill(pipe: &mut impl Read, buf: &mut [u8]) -> usize {
    let mut got = 0;
    while got < buf.len() {
        match pipe.read(&mut buf[got..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => got += n,
        }
    }
    got
}

impl Player {
    pub fn new(ff: &Path, path: &Path, size: (i32, i32), len: f64, colors: Option<Colors>, volume: f32) -> Player {
        Player {
            s: Arc::new(Shared {
                ff: ff.into(),
                path: path.into(),
                size,
                len,
                gen: 0.into(),
                paused: false.into(),
                wait: false.into(),
                volume: volume.to_bits().into(),
                pos: Mutex::new(0.0),
                frame: Mutex::new((0, None)),
                procs: Default::default(),
                colors: colors.map(OnceLock::from).unwrap_or_default(),
                how: SOFT.into(),
                card_free: false.into(),
                pair: false.into(),
                gains: [1f32, 1.0].map(|v| v.to_bits().into()),
                quiet: Default::default(),
            }),
            ahead: None,
        }
    }

    /// Get ready to play from `t` (the mouse rests there on the seek bar), so a click carries on at once.
    pub fn prepare(&mut self, t: Option<f64>, near: f64) {
        if let (Some(t), Some(o)) = (t, &self.ahead) {
            if (o.t - t).abs() <= near / 2.0 {
                return;
            }
        }
        if let Some(o) = self.ahead.take() {
            o.cancel();
        }
        self.ahead = t.map(|t| {
            self.s.get_ahead(t, Seg { a: t, b: None, speed: 1.0 })
        });
    }

    /// Play from `start` (default `a`), looping between a and b. `hold` shows just the picture at `start`.
    pub fn play(&mut self, a: f64, b: Option<f64>, start: Option<f64>, hold: bool, near: f64) {
        let s = &self.s;
        let gen = s.next_gen();
        self.end_all();
        let mut t = start.unwrap_or(a);
        let mut ahead = self.ahead.take();
        if let Some(h) = &ahead {
            if b.is_none() && !hold && (h.t - t).abs() <= near {
                t = h.t;
            } else {
                h.cancel();
                ahead = None;
            }
        }
        *self.s.pos.lock().unwrap() = t; // the bar jumps there straight away
        let s = self.s.clone();
        std::thread::Builder::new().name("player".into()).spawn(move || s.run(gen, vec![Seg { a, b, speed: 1.0 }], 0, t, hold, ahead)).ok();
    }

    /// Play an edited clip: only these pieces, in order, over and over, from the moment `start` in the original.
    pub fn play_pieces(&mut self, segs: &[Seg], start: f64, hold: bool) {
        // (a moment that was cut out: on with what comes after it)
        let i = segs.iter().position(|s| s.b.is_none_or(|b| start < b - 0.02)).unwrap_or(0);
        let Some(first) = segs.get(i) else { return };
        let t = if first.b.is_none_or(|b| start < b - 0.02) { start.max(first.a) } else { first.a };
        self.prepare(None, 0.0);
        let gen = self.s.next_gen();
        self.end_all();
        *self.s.pos.lock().unwrap() = t;
        let (s, segs) = (self.s.clone(), segs.to_vec());
        std::thread::Builder::new().name("player".into()).spawn(move || s.run(gen, segs, i, t, hold, None)).ok();
    }

    /// Let the graphics card play it (asked before `play`).
    /// `easy`: the card can play this clip. (Not known yet: the player finds out when it reads the clip itself.)
    pub fn on_card(&self, free: bool, easy: bool) {
        self.s.card_free.store(free, SeqCst);
        if free && easy && self.s.colors.get().is_some_and(|c| *c != Colors::Bgra) {
            self.s.how.store(CARD, SeqCst);
        }
    }
    #[cfg(not(feature = "ship"))]
    pub fn how(&self) -> u8 {
        self.s.how.load(SeqCst)
    }

    /// Play from the separate tracks of the PC and your voice? (Only a clip that has them.)
    pub fn pair(&self, on: bool) {
        self.s.pair.store(on, SeqCst);
    }
    /// How loud each of the two is (with one track: only the first counts).
    pub fn gains(&self, g: [f32; 2]) {
        for (a, v) in self.s.gains.iter().zip(g) {
            a.store(v.to_bits(), SeqCst);
        }
    }

    /// Which parts of each are silent (moments of the original).
    pub fn quiet(&self, q: [Vec<[f64; 2]>; 2]) {
        *self.s.quiet.lock().unwrap() = q.map(|v| joined(&v));
    }

    /// Show the picture at `t`, paused.
    pub fn show(&mut self, t: f64) {
        self.play_pieces(&[Seg { a: 0.0, b: None, speed: 1.0 }], t, true);
    }

    fn end_all(&self) {
        for p in self.s.procs.lock().unwrap().drain(..) {
            p.end(); // (its pipe is closed where it's read, a moment later)
        }
    }

    pub fn stop(&mut self) {
        self.prepare(None, 0.0);
        self.s.gen.fetch_add(1, SeqCst);
        self.end_all();
        self.s.frame.lock().unwrap().1 = None;
    }

    pub fn paused(&self) -> bool {
        self.s.paused.load(SeqCst)
    }
    /// Wait on the first picture (the video is still flying to its place), or go.
    pub fn wait(&self, on: bool) {
        self.s.wait.store(on, SeqCst);
    }
    pub fn pause(&self, on: bool) {
        self.s.paused.store(on, SeqCst);
    }
    pub fn volume(&self) -> f32 {
        f32::from_bits(self.s.volume.load(SeqCst))
    }
    pub fn set_volume(&self, v: f32) {
        self.s.volume.store(v.to_bits(), SeqCst);
    }
    pub fn pos(&self) -> f64 {
        *self.s.pos.lock().unwrap()
    }
    pub fn frame(&self) -> (u64, Option<Pixels>) {
        self.s.frame.lock().unwrap().clone()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fast_colours_are_the_same() {
        let mut n = 11u32;
        let mut dice = || { n = n.wrapping_mul(1664525).wrapping_add(1013904223); (n >> 24) as u8 };
        for colors in [Colors::Bt601, Colors::Bt709] {
            for w in [2usize, 14, 16, 18, 46, 512, 1000] {
                let h = 64;
                let p = Picture { data: (0..w * h * 3 / 2).map(|i| if i % 7 == 0 { [0, 255][i / 7 % 2] } else { dice() }).collect(), colors };
                let k = if colors == Colors::Bt709 { [14686, -1747, -4366, 17305] } else { [13075, -3209, -6660, 16525] };
                let (mut fast, mut plain, mut tmp) = (vec![9; w * 4], vec![7; w * 4], vec![]);
                for y in 0..h {
                    p.row(y, w, h, &mut fast, &mut tmp);
                    let c = w * h + y / 2 * (w / 2);
                    yuv_row(&p.data[y * w..][..w], &p.data[c..][..w / 2], &p.data[c + w * h / 4..][..w / 2], k, &mut plain, &mut tmp);
                    assert!(fast == plain, "{colors:?} {w} row {y}");
                }
            }
        }
    }

    /// How long a playing video's picture takes to become screen pixels.
    #[test]
    #[ignore]
    fn colours_speed() {
        let (w, h) = (2496, 1404);
        let p = Picture { data: (0..w * h * 3 / 2).map(|i| (i * 31 >> 4) as u8).collect(), colors: Colors::Bt709 };
        let (mut out, mut tmp) = (vec![0u8; w * h * 4], vec![]);
        for _ in 0..3 {
            let t = Instant::now();
            for _ in 0..100 {
                out.chunks_exact_mut(w * 4).enumerate().for_each(|(y, d)| p.row(y, w, h, d, &mut tmp));
            }
            println!("one picture {:.2} ms", t.elapsed().as_secs_f64() * 10.0);
        }
    }

    #[test]
    fn a_muted_voice_is_not_in_the_new_file() {
        let job = |gains, split| Job { segs: vec![(0.0, 9.0, 1.0)], gains, split, tracks: if split { 3 } else { 1 }, fps: 60.0, ..Default::default() };
        assert_eq!(job([1.0, 1.0], true).sounds().len(), 3);
        assert_eq!(job([0.8, 0.0], true).sounds(), vec![vec![(1, 0.8)]]);
        assert_eq!(job([0.0, 0.5], true).sounds(), vec![vec![(2, 0.5)]]);
        assert!(job([0.0, 0.0], true).sounds().is_empty());
        assert_eq!(job([0.8, 0.5], true).sounds()[0], vec![(1, 0.8), (2, 0.5)]);
        assert!(job([0.0, 1.0], false).sounds().is_empty());
    }

    #[test]
    fn silent_parts() {
        assert_eq!(joined(&[[5.0, 6.0], [1.0, 2.0], [1.5, 3.0], [3.001, 4.0]]), [[1.0, 4.0], [5.0, 6.0]]);
        assert_eq!(silence(&[[1.0, 2.0]], 3.0, 9.0), "");
        assert!(silence(&[[1.0, 9.0]], 3.0, 9.0).ends_with(",volume=0"));
        assert!(silence(&[[1.0, 4.0]], 3.0, 9.0).ends_with(",afade=t=in:st=1.0000:d=0.005"));
        assert!(silence(&[[8.0, 9.0]], 3.0, 9.0).ends_with(",afade=t=out:st=4.9950:d=0.005"));
        assert_eq!(silence(&[[4.0, 6.0]], 3.0, 9.0).matches("enable").count(), 2);
        // the mix is made again from the two, or the muted words would still be in it
        let j = Job { segs: vec![(0.0, 9.0, 1.0)], gains: [1.0; 2], quiet: [vec![], vec![[1.0, 2.0]]], split: true, tracks: 3, fps: 60.0, same_picture: true, ..Default::default() };
        assert_eq!(j.sounds()[0], vec![(1, 1.0), (2, 1.0)]);
        let f = j.args(Path::new("a.mp4"), None).1.join(" ");
        assert!(!f.contains("0:a:0") && f.contains("[0:a:2]") && f.matches("afade").count() == 2, "{f}");
    }

    #[test]
    fn tempo_stays_within_what_ffmpeg_takes() {
        assert_eq!(tempo(1.0), "");
        assert_eq!(tempo(4.0), ",atempo=2,atempo=2.0000");
        assert_eq!(tempo(0.5), ",atempo=0.5000");
        assert_eq!(tempo(0.25), ",atempo=0.5,atempo=0.5000");
        assert_eq!(tempo(1.5), ",atempo=1.5000");
    }

    #[test]
    fn video_colors_are_read_from_ffmpegs_words() {
        let of = |t: &str| colors_of(&format!("  Stream #0:0[0x1](und): Video: h264 (High) (avc1 / 0x31637661), {t}, 3840x2160, 80000 kb/s, 60 fps"));
        assert_eq!(of("yuv420p(tv, bt709, progressive)"), Colors::Bt709);
        assert_eq!(of("yuv420p(tv, bt470bg/unknown/unknown, progressive)"), Colors::Bt601);
        assert_eq!(of("yuv420p(progressive)"), Colors::Bt601);
        assert_eq!(of("yuv420p"), Colors::Bt601);
        assert_eq!(of("yuvj420p(pc, bt470bg/unknown/unknown)"), Colors::Bt601);
        assert_eq!(of("yuv420p10le(tv, bt2020nc/bt2020/smpte2084)"), Colors::Hdr { full: false });
        assert_eq!(of("gbrp(pc, gbr/unknown/unknown)"), Colors::Bgra);
    }

    /// The same as sums with exact numbers, with and without the faster instructions.
    #[test]
    fn compact_pictures_get_the_right_colors() {
        let (w, h) = (64usize, 4usize);
        let mut x = 7u32;
        let data: Vec<u8> = (0..w * h * 3 / 2).map(|_| { x = x.wrapping_mul(1103515245).wrapping_add(12345); (x >> 16) as u8 }).collect();
        for (colors, kr, kb) in [(Colors::Bt601, 0.299, 0.114), (Colors::Bt709, 0.2126, 0.0722)] {
            let p = Picture { data: data.clone(), colors };
            let (mut out, mut slow, mut tmp) = (vec![0; w * 4], vec![0; w * 4], vec![]);
            for y in 0..h {
                p.row(y, w, h, &mut out, &mut tmp);
                let c = w * h + y / 2 * w / 2;
                let k = if colors == Colors::Bt709 { [14686, -1747, -4366, 17305] } else { [13075, -3209, -6660, 16525] };
                yuv_row(&data[y * w..(y + 1) * w], &data[c..c + w / 2], &data[c + w * h / 4..c + w * h / 4 + w / 2], k, &mut slow, &mut tmp);
                assert_eq!(out, slow);
                for i in 0..w {
                    let l = (data[y * w + i] as f64 - 16.0) / 219.0;
                    let (u, v) = ((data[c + i / 2] as f64 - 128.0) / 224.0, (data[c + w * h / 4 + i / 2] as f64 - 128.0) / 224.0);
                    let (r, b) = (l + 2.0 * (1.0 - kr) * v, l + 2.0 * (1.0 - kb) * u);
                    let g = (l - kr * r - kb * b) / (1.0 - kr - kb);
                    for (j, want) in [b, g, r].into_iter().enumerate() {
                        let got = out[i * 4 + j] as f64;
                        assert!((got - (want * 255.0).clamp(0.0, 255.0)).abs() < 1.0, "{colors:?} {i} {j}: {got} not {}", want * 255.0);
                    }
                }
            }
        }
    }
}
