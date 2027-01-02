// Echo - Copyright (C) 2026 Bogzies and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! The rolling buffer: ffmpeg records the screen and sound as short pieces, and saving joins them.
use crate::config::*;
use crate::win::{self, *};
use crate::{audio, error, info, media, warn};
use std::collections::HashMap;
use std::io::{BufRead, Read, Seek};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const SEG: f64 = 4.0; // seconds per piece
/// In the pieces the sound is stored this much later than its picture, and saving moves it back. ffmpeg pauses the
/// picture capture whenever the sound is more than ~0.1 s behind, and the sound always arrives ~0.1 s late.
const SOUND_LATE: f64 = 0.16;
const LIST: &str = "pieces.csv"; // ffmpeg's own list of the pieces: name, start, end

macro_rules! sv { ($($x:expr),* $(,)?) => { vec![$($x.to_string()),*] } }

#[derive(Default)]
struct Times {
    t0: Option<f64>,
    read: u64,
    start: HashMap<u32, f64>,
    next: (u32, f64),
}

#[derive(Default)]
struct State {
    proc: Option<Arc<Proc>>,
    session: Option<PathBuf>,
    encoder: String,
    new_grab: bool,
    status: String,
    sigs: HashMap<String, String>, // buffer folder -> how it was recorded (what can be joined)
    split: std::collections::HashSet<String>, // buffer folders with your voice on its own as well
    epochs: HashMap<String, f64>,  // buffer folder -> the time (on Echo's clock) its pictures and sound count from
}

pub struct Recorder {
    pub cfg: Cfg,
    pub ff: PathBuf,
    stop: AtomicBool,
    expected_stop: AtomicBool,
    st: Mutex<State>,
    times: Mutex<HashMap<String, Times>>,
    rec_start: Mutex<Option<f64>>,
    protect: Mutex<Vec<f64>>,
}

pub fn recording_size(cfg: &Cfg) -> ((i32, i32), (i32, i32)) {
    let (sw, sh) = screen_or_main(cfg.i("monitor")).map(|s| (s.w, s.h)).unwrap_or((1920, 1080));
    let want = cfg.i("resolution") as i32;
    if want <= 0 || want >= sh {
        return ((sw, sh), (sw, sh));
    }
    (((sw as f64 * want as f64 / sh as f64 / 2.0).round_ties_even() as i32 * 2, want), (sw, sh))
}

/// Is this height less than half the screen's?
fn far(full: (i32, i32), h: i32) -> bool {
    h * 2 < full.1
}

/// Record your voice and the PC's sound each on their own too, next to the normal mix?
fn split_voice(cfg: &Cfg) -> bool {
    cfg.b("separate_voice") && cfg.b("record_audio") && cfg.b("record_mic")
}

/// The quality's top bitrate, scaled down for smaller sizes.
pub fn bitrate_cap(cfg: &Cfg) -> i64 {
    let mb = cfg.i("max_bitrate_mbps");
    let ((w, h), (sw, sh)) = recording_size(cfg);
    if (w, h) == (sw, sh) { mb } else { ((mb as f64 * (w * h) as f64 / (sw as f64 * sh as f64)).round() as i64).max(8) }
}

pub fn resolution_name(w: i32, h: i32) -> String {
    let n = [(4320, "8K"), (2160, "4K"), (1440, "1440p"), (1080, "1080p"), (720, "720p"), (480, "480p")];
    match n.iter().find(|n| n.0 == h) {
        Some((_, n)) if w >= h * 16 / 9 - 8 => if w <= h * 16 / 9 + 8 { n.to_string() } else { format!("{n} ultrawide") },
        _ => format!("{w}×{h}"),
    }
}

/// Run a screen capture as a filter graph instead of an input: ffmpeg pauses reading an input that gets ahead of the
/// others, which lost pictures. With `epoch` the pictures are timed by the clock from then, like the sound.
fn as_graph(src: Vec<String>, vargs: Vec<String>, epoch: Option<f64>) -> (Vec<String>, &'static str, Vec<String>) {
    let Some(i) = src.iter().position(|a| a == "lavfi") else { return (src, "0:v", vargs) };
    let mut graph = src[i + 2].clone();
    let mut out: Vec<String> = src[..i - 1].iter().chain(&src[i + 3..]).cloned().collect();
    if let Some(e) = epoch {
        let (name, rest) = graph.split_once(',').map(|(a, b)| (a.to_string(), format!(",{b}"))).unwrap_or((graph.clone(), String::new()));
        graph = format!("{name},setpts='if(eq(N,0),st(9,RTCTIME/1000000-{e:.3}-T));(T+ld(9))/TB'{rest}");
    }
    for a in out.iter_mut().filter(|a| *a == "-filter_threads") {
        *a = "-filter_complex_threads".into();
    }
    let mut vargs = vargs;
    if let Some(j) = vargs.iter().position(|a| a == "-vf") {
        graph += &format!(",{}", vargs[j + 1]);
        vargs.drain(j..j + 2);
    }
    out.extend(sv!["-filter_complex", graph + "[v]"]);
    (out, "[v]", vargs)
}

fn fallback(enc: &str) -> Option<&'static str> {
    match enc {
        "amf_direct" => Some("amf"),
        "qsv_direct" => Some("qsv"),
        "native" => Some("nvenc_card"),
        "nvenc_card" => Some("nvenc_cuda"),
        "nvenc_cuda" => Some("nvenc"),
        _ => None,
    }
}

fn piece_number(name: &str) -> Option<u32> {
    name.strip_prefix("seg_")?.strip_suffix(".ts")?.parse().ok()
}

fn folder_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

type Piece = (f64, PathBuf);

impl Recorder {
    pub fn new(cfg: &Cfg, ff: &Path) -> Arc<Recorder> {
        Arc::new(Recorder {
            cfg: cfg.clone(),
            ff: ff.into(),
            stop: false.into(),
            expected_stop: false.into(),
            st: Mutex::new(State { status: "starting".into(), ..Default::default() }),
            times: Default::default(),
            rec_start: Default::default(),
            protect: Default::default(),
        })
    }

    pub fn start(self: &Arc<Self>) {
        let _ = std::fs::remove_dir_all(buffer_root());
        let _ = std::fs::create_dir_all(buffer_root());
        let (a, b) = (self.clone(), self.clone());
        std::thread::Builder::new().name("recorder".into()).spawn(move || a.supervise()).ok();
        std::thread::Builder::new().name("cleanup".into()).spawn(move || b.cleanup_loop()).ok();
    }

    pub fn stop(&self) {
        self.stop.store(true, SeqCst);
        let p = self.st.lock().unwrap().proc.clone();
        if let Some(p) = p {
            p.kill();
            p.wait(5000);
        }
    }

    pub fn status(&self) -> String {
        self.st.lock().unwrap().status.clone()
    }
    pub fn set_status(&self, s: &str) {
        self.st.lock().unwrap().status = s.into();
    }
    pub fn encoder(&self) -> String {
        self.st.lock().unwrap().encoder.clone()
    }
    pub fn rec_start(&self) -> Option<f64> {
        *self.rec_start.lock().unwrap()
    }
    pub fn set_rec_start(&self, t: Option<f64>) {
        *self.rec_start.lock().unwrap() = t;
    }
    pub fn protect_from(&self, t: f64) {
        self.protect.lock().unwrap().push(t);
    }
    pub fn unprotect(&self, t: f64) {
        let mut p = self.protect.lock().unwrap();
        if let Some(i) = p.iter().position(|v| *v == t) {
            p.remove(i);
        }
    }
    pub fn protected(&self) -> bool {
        !self.protect.lock().unwrap().is_empty()
    }

    fn wait_stop(&self, secs: f64) -> bool {
        let end = Instant::now() + Duration::from_secs_f64(secs);
        while !self.stop.load(SeqCst) {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            std::thread::sleep(left.min(Duration::from_millis(100)));
        }
        true
    }

    // -- capture ----------------------------------------------------------------
    fn video_args(&self, enc: &str, new_grab: bool) -> (Vec<String>, Vec<String>) {
        let c = &self.cfg;
        let (fps, q, mb) = (c.i("fps"), c.i("quality"), bitrate_cap(c));
        let ((w, h), full) = recording_size(c);
        let shrink = (w, h) != full;
        let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        // Smaller resolution: shrunk on a few processor threads, with standard HD colour tags.
        let mut src = if shrink { sv!["-filter_threads", (cores / 2).clamp(2, 8)] } else { vec![] };
        let sc = if shrink { format!("scale=w={w}:h={h}:flags=bilinear:out_color_matrix=bt709:out_range=tv,") } else { String::new() };
        let hd = sv!["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv"];
        let tags = if shrink { hd.clone() } else { vec![] };
        // Every picture the screen shows, then the ones nearest each 1/fps of a second. The edges between two slots
        // shift a little away from pictures that come too close to them, so they can't flip back and forth (judder).
        let pick = format!(
            "setpts='st(1,T*{fps}-ld(0));st(2,floor(ld(1)+0.5));st(3,ld(1)-ld(2));\
             st(0,ld(0)+0.08*(gt(ld(3),0.42)-lt(ld(3),-0.42)));\
             st(0,ld(0)-sgn(ld(0))*gt(abs(ld(0)),0.75));ld(2)/{fps}/TB',fps={fps}"
        );
        let screen = screen_or_main(c.i("monitor"));
        let grab = if new_grab {
            // NVIDIA, smaller resolution: shrunk while it's captured, so the pictures never leave the graphics card
            // ("nvenc_card"). To less than half that looks jagged: then only to half, and "nvenc_cuda" does the rest.
            let size = match enc {
                "nvenc_card" => Some((w, h)),
                "nvenc_cuda" if far(full, h) => Some((full.0 / 4 * 2, full.1 / 4 * 2)),
                _ => None,
            };
            let size = size.map(|(w, h)| format!(":width={w}:height={h}:resize_mode=scale:scale_mode=bicubic")).unwrap_or_default();
            format!("gfxcapture=hmonitor={}:max_framerate=1000:capture_cursor=1{size},{pick}", screen.map(|s| s.handle).unwrap_or(0))
        } else {
            format!("ddagrab=output_idx={}:framerate=480:dup_frames=0:draw_mouse=1,{pick}", c.i("monitor"))
        };
        let threads = src.clone();
        src.extend(sv!["-f", "lavfi", "-i", grab]);
        let dl = format!("hwdownload,format=bgra,{sc}");
        let download = sv!["-vf", format!("{dl}format=nv12")];
        let rate = sv!["-maxrate", format!("{mb}M"), "-bufsize", format!("{}M", mb * 2), "-g", fps, "-bf", "0"];
        let half = format!("{}M", mb / 2);
        let nvenc = [sv!["-c:v", "h264_nvenc", "-preset", "p4", "-rc", "vbr", "-cq", q, "-b:v", "0"], rate.clone()].concat();
        let amf = [sv!["-c:v", "h264_amf", "-quality", "speed", "-rc", "vbr_peak", "-b:v", half], rate.clone()].concat();
        let qsv = [sv!["-c:v", "h264_qsv", "-preset", "veryfast", "-global_quality", q], rate.clone()].concat();
        let x264 = [sv!["-c:v", "libx264", "-preset", "veryfast", "-crf", q], rate].concat();
        let v = match enc {
            // NVIDIA, smaller resolution: shrunk on the graphics card
            "nvenc_cuda" => [sv!["-vf", format!("hwdownload,format=bgra,hwupload_cuda,scale_cuda=w={w}:h={h}")], nvenc].concat(),
            "nvenc_card" => nvenc,
            "nvenc" => [if shrink { download } else { vec![] }, tags, nvenc].concat(),
            // AMD at full size: the captured pictures go straight to the encoder
            "amf_direct" => [hd, amf].concat(),
            "amf" => if shrink { [download, tags, amf].concat() } else { [sv!["-vf", "hwdownload,format=bgra"], hd, amf].concat() },
            "qsv_direct" => {
                let vpp = if shrink { format!(",vpp_qsv=w={w}:h={h}:format=nv12") } else { String::new() };
                [sv!["-vf", format!("hwmap=derive_device=qsv,format=qsv{vpp}")], hd, qsv].concat()
            }
            "qsv" => [download, tags, qsv].concat(),
            "cpu" => [sv!["-vf", format!("{dl}format=yuv420p")], tags, x264].concat(),
            _ => {
                // "gdi": old-style capture, where nothing else works (only the chosen screen)
                let mut g = [threads, sv!["-f", "gdigrab", "-framerate", fps, "-draw_mouse", "1"]].concat();
                if let Some(s) = screen {
                    g.extend(sv!["-offset_x", s.x, "-offset_y", s.y, "-video_size", format!("{}x{}", s.w / 2 * 2, s.h / 2 * 2)]);
                }
                g.extend(sv!["-i", "desktop"]);
                return (g, [sv!["-vf", format!("{sc}format=yuv420p")], tags, x264].concat());
            }
        };
        (src, v)
    }

    /// Graphics-card encoders first, each with its fastest way tried first; the processor only when none works.
    /// A short test recording picks the first that works here.
    fn pick_encoder(&self) -> Result<(String, bool), String> {
        let wanted = self.cfg.s("encoder");
        let mut order: Vec<&str> = match wanted {
            "auto" => vec!["nvenc_card", "nvenc_cuda", "nvenc", "amf_direct", "amf", "qsv_direct", "qsv", "cpu", "gdi"],
            "nvenc" => vec!["nvenc_card", "nvenc_cuda", "nvenc"],
            "native" => vec!["native", "nvenc_card", "nvenc_cuda", "nvenc"],
            w => std::iter::once(w).chain(fallback(w)).collect(),
        };
        let (size, full) = recording_size(&self.cfg);
        order.retain(|e| if size != full { *e != "amf_direct" } else { !["nvenc_cuda", "nvenc_card"].contains(e) });
        if far(full, size.1) {
            order.retain(|e| !["native", "nvenc_card"].contains(e)); // (shrinks jagged)
        }
        if !win11() {
            order.retain(|e| !["native", "nvenc_card"].contains(e)); // (older Windows draws a yellow border around what's captured this way)
        }
        let nudge = self.nudger();
        nudge.on.store(true, SeqCst); // (the test needs pictures even if the screen is still)
        for enc in order {
            // the newer capture gets a second try: ffmpeg's can crash when another program starts capturing too
            let tries: &[bool] = if ["native", "nvenc_card"].contains(&enc) { &[true, true] } else if win11() && enc != "gdi" { &[true, true, false] } else { &[false] };
            for (n, new) in tries.iter().enumerate() {
                if n == 1 && self.wait_stop(1.0) || self.stop.load(SeqCst) {
                    return Err("stopped".into());
                }
                let how = if *new { "new" } else { "old" };
                let r = if enc == "native" {
                    std::env::current_exe().map_err(|e| why(&e)).and_then(|me| win::run(&me, &[self.own_args(), sv!["test=1"]].concat(), None, 20.0))
                } else {
                    let (src, v) = self.video_args(enc, *new);
                    let (src, map, v) = as_graph(src, v, None);
                    let a = [sv!["-hide_banner", "-loglevel", "error"], src, sv!["-map", map, "-frames:v", "5"], v, sv!["-f", "null", "-"]].concat();
                    win::run(&self.ff, &a, None, 20.0)
                };
                match r {
                    Ok(r) if r.ok => {
                        info!("using encoder {enc}, {how} screen capture");
                        return Ok((enc.into(), *new));
                    }
                    Ok(r) => info!("encoder {enc} ({how} capture) unavailable ({}): {}", r.code, win::tail(r.err.trim(), 300)),
                    Err(e) => info!("encoder {enc} ({how} capture) failed: {e}"),
                }
            }
        }
        Err("No working screen capture / video encoder found.".into())
    }

    /// What Echo's own recorder needs to know.
    fn own_args(&self) -> Vec<String> {
        let c = &self.cfg;
        let (w, h) = recording_size(c).0;
        let screen = screen_or_main(c.i("monitor")).map(|s| s.handle).unwrap_or(0);
        sv!["--capture", format!("screen={screen}"), format!("w={}", w / 2 * 2), format!("h={}", h / 2 * 2), format!("fps={}", c.i("fps")), format!("quality={}", c.i("quality")), format!("max={}", bitrate_cap(c))]
    }

    fn nudger(&self) -> Nudger {
        let s = screen_or_main(self.cfg.i("monitor"));
        Nudger::new(s.map(|s| s.x).unwrap_or(0), s.map(|s| s.y).unwrap_or(0))
    }

    fn supervise(self: Arc<Self>) {
        let mut tries = 0;
        let (encoder, new_grab) = loop {
            match self.pick_encoder() {
                Ok(found) => break found,
                Err(_) if self.stop.load(SeqCst) => return,
                Err(e) => {
                    error!("{e}");
                    self.set_status(&format!("error: {e}"));
                }
            }
            // it may work in a while (a driver was being updated, or the screen was off)
            if self.wait_stop([30.0, 60.0, 120.0, 300.0][tries.min(3)]) {
                return;
            }
            tries += 1;
        };
        {
            let mut st = self.st.lock().unwrap();
            (st.encoder, st.new_grab) = (encoder, new_grab);
        }
        let mut fails = 0;
        while !self.stop.load(SeqCst) {
            let began = Instant::now();
            self.expected_stop.store(false, SeqCst);
            if let Err(e) = self.run_session() {
                error!("couldn't start the capture: {e}");
            }
            if self.stop.load(SeqCst) {
                break;
            }
            // back quickly after a one-off stop (less gameplay missing); slower if it keeps failing
            fails = if began.elapsed().as_secs() < 15 && !self.expected_stop.load(SeqCst) { fails + 1 } else { 0 };
            if fails >= 3 {
                let mut st = self.st.lock().unwrap();
                // (Echo's own recorder, and shrinking while capturing, only exist with the newer capture)
                if st.new_grab && !["native", "nvenc_card"].contains(&st.encoder.as_str()) {
                    warn!("the newer screen capture keeps stopping, using the older one");
                    st.new_grab = false;
                    fails = 0;
                } else if let Some(f) = fallback(&st.encoder) {
                    warn!("encoder {} keeps stopping, using {f}", st.encoder);
                    st.encoder = f.into();
                    fails = 0;
                }
            }
            if self.wait_stop([0.3, 1.0, 3.0, 10.0][fails.min(3)]) {
                break;
            }
            warn!("capture stopped unexpectedly, restarting");
        }
    }

    fn run_session(self: &Arc<Self>) -> Result<(), String> {
        let sid = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
        let mut d = buffer_root().join(&sid);
        let mut n = 1;
        while d.exists() {
            n += 1; // restarted within the same second: never write over those pieces
            d = buffer_root().join(format!("{sid}-{n}"));
        }
        std::fs::create_dir_all(&d).map_err(|e| why(&e))?;
        let name = folder_name(&d);
        let (enc, new) = {
            let st = self.st.lock().unwrap();
            (st.encoder.clone(), st.new_grab)
        };
        let own = enc == "native";
        let (src, v) = if own { (self.own_args(), vec![]) } else { self.video_args(&enc, new) };
        let sound = self.cfg.b("record_audio") || self.cfg.b("record_mic");
        let split = split_voice(&self.cfg);
        // After a restart, earlier pieces recorded the same way are kept and joined on save. Ones that can't be
        // joined (the screen size changed) are dropped.
        let sig = format!("{src:?}{v:?}{sound}{split}{:?}", recording_size(&self.cfg).0);
        let drop: Vec<PathBuf> = {
            let mut st = self.st.lock().unwrap();
            st.sigs.insert(name.clone(), sig.clone());
            if split {
                st.split.insert(name.clone());
            }
            st.session = Some(d.clone()); // before anything else looks: the cleanup never removes the current one
            let old = std::fs::read_dir(buffer_root()).map_err(|e| why(&e))?.flatten().map(|e| e.path());
            let bad: Vec<PathBuf> = old.filter(|p| p.is_dir() && *p != d && st.sigs.get(&folder_name(p)) != Some(&sig)).collect();
            for p in &bad {
                st.sigs.remove(&folder_name(p));
            }
            bad
        };
        for p in drop {
            let _ = std::fs::remove_dir_all(p);
        }
        let epoch = (windows_time() * 1000.0).round() / 1000.0; // (what records compares it with Windows' clock, once)
        let epoch_here = epoch - clock_gap();
        let begin = Instant::now().checked_sub(Duration::from_secs_f64(SOUND_LATE)).unwrap_or_else(Instant::now);
        let plain = src.clone();
        let (src, map, v) = as_graph(src, v, Some(epoch));
        let clocked = own || map == "[v]";
        let mut a = sv!["-hide_banner", "-loglevel", "error"];
        if clocked {
            a = [sv!["-progress", "pipe:1", "-stats_period", "0.25"], a, sv!["-copyts"]].concat();
        }
        a.extend(src);
        if sound {
            a.extend(sv!["-thread_queue_size", "4096", "-f", "f32le", "-ar", "48000", "-ac", if split { 6 } else { 2 }, "-i", "pipe:0"]);
        }
        let from = if clocked { "0:a" } else { "1:a" };
        if split {
            // one stream carries all three, so they can never drift apart
            let part = |i: usize| format!("[s{i}]pan=stereo|c0=c{}|c1=c{}[a{i}]", 2 * i, 2 * i + 1);
            a.extend(sv!["-filter_complex", format!("[{from}]aresample=async=1000,asplit=3[s0][s1][s2];{};{};{}", part(0), part(1), part(2))]);
        }
        a.extend(sv!["-map", map]);
        if split {
            a.extend(sv!["-map", "[a0]", "-map", "[a1]", "-map", "[a2]", "-c:a", "aac", "-b:a", "320k", "-aac_coder:a:1", "fast", "-aac_coder:a:2", "fast"]);
        } else if sound {
            a.extend(sv!["-map", from, "-af", "aresample=async=1000", "-c:a", "aac", "-b:a", "320k"]);
        }
        a.extend(v);
        // Every picture goes to disk straight away (on a still screen ffmpeg held the last seconds back), and the
        // pieces are numbered, not named by the clock: after a hiccup several can come within one second.
        a.extend(sv!["-f", "segment", "-segment_time", SEG, "-segment_format", "mpegts", "-segment_format_options", "flush_packets=1:pes_payload_size=0", "-segment_list", d.join(LIST).display(), "-segment_list_type", "csv", d.join("seg_%06d.ts").display()]);
        let channels = if !sound { 0 } else if split { 6 } else { 2 };
        if own {
            a = [plain, sv![format!("epoch={epoch:.3}"), format!("sound={channels}"), format!("dir={}", d.display())]].concat();
        }
        info!("starting capture: {}", a.join(" "));
        let log = std::fs::OpenOptions::new().create(true).append(true).open(data().join("ffmpeg.log")).map_err(|e| why(&e))?;
        let mut cmd = Command::new(if own { std::env::current_exe().map_err(|e| why(&e))? } else { self.ff.clone() });
        cmd.args(&a).stderr(log);
        cmd.stdin(if sound { Stdio::piped() } else { Stdio::null() });
        cmd.stdout(if clocked { Stdio::piped() } else { Stdio::null() });
        let proc = Proc::start(&mut cmd, 0).map_err(|e| why(&e))?;
        let nudge = clocked.then(|| self.nudger());
        if let (Some(n), Some(out)) = (&nudge, proc.stdout()) {
            let (me, p, on) = (self.clone(), proc.clone(), n.on.clone());
            std::thread::spawn(move || me.watch_pictures(p, out, on));
        }
        {
            let mut st = self.st.lock().unwrap();
            if clocked {
                st.epochs.insert(name, epoch_here);
            }
            st.proc = Some(proc.clone());
            st.status = "recording".into();
        }
        if self.stop.load(SeqCst) {
            proc.kill(); // (stopped while it was starting)
        }
        if let Some(pipe) = proc.stdin() {
            let (me, p, c) = (self.clone(), proc.clone(), self.cfg.clone());
            std::thread::spawn(move || {
                let mic = c.b("record_mic").then(|| c.s("mic_device").to_string());
                let m = audio::Mix { game: c.b("record_audio"), mic, split, start: clocked.then_some(begin) };
                audio::mix(pipe, m, || me.stop.load(SeqCst) || !p.alive());
            });
        }
        // starting takes a lot of memory that recording never uses again (200 MB of 220): return it once
        if proc.wait(8000).is_none() {
            proc.trim_memory();
            proc.wait(u32::MAX);
        }
        self.set_status("restarting");
        Ok(())
    }

    /// While no new picture comes in, flicker the nudge window; if the screen still sends nothing (it's asleep or
    /// off), start the capture again after a while. (By the clock: an ffmpeg that waits for its first picture says
    /// nothing at all.)
    fn watch_pictures(&self, p: Arc<Proc>, out: std::process::ChildStdout, nudge: Arc<AtomicBool>) {
        let last = Arc::new(Mutex::new((-1, Instant::now())));
        let seen = last.clone();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                let Some(n) = line.strip_prefix("frame=").and_then(|n| n.trim().parse::<i64>().ok()) else { continue };
                let mut l = seen.lock().unwrap();
                if n != l.0 {
                    *l = (n, Instant::now());
                }
            }
        });
        while p.alive() {
            let (n, since) = *last.lock().unwrap();
            let still = since.elapsed().as_secs_f64();
            let help = still > if n > 0 { 0.4 } else { 1.0 };
            nudge.store(help, SeqCst);
            if help {
                crate::unstick::NO_PICTURES.fetch_add(1, SeqCst);
            }
            if still >= 10.0 {
                info!("no pictures from the screen for 10 s; starting the capture again");
                self.expected_stop.store(true, SeqCst);
                p.kill();
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    // -- which piece is from when? ---------------------------------------------------
    fn piece_time(&self, folder: &Path, name: &str, i: u32, epoch: Option<f64>) -> Option<f64> {
        let mut all = self.times.lock().unwrap();
        let c = all.entry(name.into()).or_default();
        if c.t0.is_none() {
            c.t0 = epoch.or_else(|| {
                let m = std::fs::metadata(folder.join("seg_000000.ts")).ok()?.created().ok()?;
                Some(m.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64() - clock_gap())
            });
        }
        let t0 = c.t0?;
        if !c.start.contains_key(&i) && i != c.next.0 {
            read_list(folder, c, epoch.is_some());
        }
        let (n, t) = c.next;
        Some(t0 + c.start.get(&i).copied().unwrap_or(t + (i as f64 - n as f64) * SEG))
    }

    /// (start time, file) of every piece, oldest first.
    pub fn segments(&self) -> Vec<Piece> {
        let folders: Vec<(String, PathBuf, Option<f64>)> = {
            let st = self.st.lock().unwrap();
            if st.session.as_ref().is_none_or(|s| !s.exists()) {
                return vec![];
            }
            st.sigs.keys().map(|n| (n.clone(), buffer_root().join(n), st.epochs.get(n).copied())).collect()
        };
        let mut out = vec![];
        for (name, dir, epoch) in folders {
            for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let file = e.file_name();
                if let Some(t) = piece_number(&file.to_string_lossy()).and_then(|i| self.piece_time(&dir, &name, i, epoch)) {
                    out.push((t, e.path()));
                }
            }
        }
        out.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        out
    }

    pub fn buffered_seconds(&self, at: f64) -> f64 {
        self.segments().first().map(|s| (at - s.0).max(0.0)).unwrap_or(0.0)
    }

    fn cleanup_loop(self: Arc<Self>) {
        while !self.wait_stop(5.0) {
            let mut keep = now() - self.cfg.f("buffer_minutes") * 60.0 - 2.0 * SEG;
            for p in self.protect.lock().unwrap().iter().copied().chain(self.rec_start()) {
                keep = keep.min(p - 2.0 * SEG);
            }
            let segs = self.segments();
            for w in segs.windows(2) {
                if w[1].0 < keep {
                    let _ = std::fs::remove_file(&w[0].1); // (still being read by a save: next time)
                }
            }
            let left: Vec<String> = self.segments().iter().filter_map(|s| s.1.parent().map(folder_name)).collect();
            let gone: Vec<String> = {
                let mut st = self.st.lock().unwrap();
                let cur = st.session.as_deref().map(folder_name).unwrap_or_default();
                let gone: Vec<String> = st.sigs.keys().filter(|n| **n != cur && !left.contains(n)).cloned().collect();
                for n in &gone {
                    st.sigs.remove(n);
                    st.epochs.remove(n);
                    st.split.remove(n);
                }
                gone
            };
            for n in gone {
                let _ = std::fs::remove_dir_all(buffer_root().join(&n));
                self.times.lock().unwrap().remove(&n);
            }
        }
    }

    // -- saving ----------------------------------------------------------------------
    /// ffmpeg input that joins these pieces, the folder to run in, and the list file (deleted when dropped).
    fn input(&self, chosen: &[Piece]) -> Result<(Vec<String>, PathBuf, TempFile), String> {
        let mut groups: Vec<(PathBuf, Vec<String>)> = vec![];
        for (_, p) in chosen {
            let dir = p.parent().unwrap_or(p).to_path_buf();
            match groups.last_mut() {
                // (at most 3,500 at a time, about 4 hours: ffmpeg can't have more files open at once)
                Some(g) if g.0 == dir && g.1.len() < 3500 => g.1.push(folder_name(p)),
                _ => groups.push((dir, vec![folder_name(p)])),
            }
        }
        // The names go in a file: Windows allows 32,767 characters on a command line, too few for a long recording.
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let list = format!("join-{}.txt", N.fetch_add(1, SeqCst));
        let path = buffer_root().join(&list);
        let (text, args, cwd) = if groups.len() == 1 {
            (groups[0].1.join("\n") + "\n", sv!["-i", format!("concatf:../{list}")], groups[0].0.clone())
        } else {
            let line = |g: &(PathBuf, Vec<String>)| {
                let d = folder_name(&g.0);
                format!("file 'concat:{}'\n", g.1.iter().map(|n| format!("{d}/{n}")).collect::<Vec<_>>().join("|"))
            };
            (groups.iter().map(line).collect(), sv!["-f", "concat", "-safe", "0", "-protocol_whitelist", "file,concat", "-i", list], buffer_root())
        };
        std::fs::write(&path, text).map_err(|e| why(&e))?;
        Ok((args, cwd, TempFile(path)))
    }

    /// Before an input whose sound is used. A quiet voice is so little data that its first bit can come after many
    /// megabytes of 4K video: look that far for every sound, or the clip can't be saved.
    fn find_sounds() -> Vec<String> {
        sv!["-probesize", "200M"]
    }

    fn span(&self, a: f64, b: f64) -> Result<Vec<Piece>, String> {
        let mut segs = self.segments();
        segs.retain(|s| s.0 <= b);
        if segs.is_empty() {
            return Err("Nothing has been recorded yet.".into());
        }
        let first = segs.iter().rposition(|s| s.0 <= a).unwrap_or(0);
        Ok(segs.split_off(first))
    }

    /// Wait until everything up to `t` is in the buffer: usually a few tenths of a second, never past 1.5 s after it.
    fn wait_for(&self, t: f64) {
        while now() < t + 1.5 && !self.has(t) {
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    /// Is every picture and sound up to `t` written? (Not sure: no.)
    fn has(&self, t: f64) -> bool {
        let segs = self.segments();
        let Some((start, path)) = segs.last() else { return false };
        let late = {
            let st = self.st.lock().unwrap();
            path.parent().is_some_and(|d| st.epochs.contains_key(&folder_name(d)))
        };
        let sounds = match self.cfg.b("record_audio") || self.cfg.b("record_mic") {
            true if split_voice(&self.cfg) => 3,
            on => usize::from(on),
        };
        let Some((first, last)) = piece_ends(path) else { return false };
        // (something later in the file: then what came before it is whole)
        let reached = |pts: u64, by: f64| start + pts.wrapping_sub(first) as f64 / 90000.0 >= by;
        last.iter().filter(|l| *l.0 != PICTURES).count() >= sounds && last.contains_key(&PICTURES)
            && last.iter().all(|(id, pts)| *pts >= first && reached(*pts, if *id != PICTURES && late { t + SOUND_LATE } else { t }))
    }

    /// Save [a, b] (on Echo's clock) to `out`. Returns the length.
    pub fn export(&self, a: f64, b: f64, out: &Path) -> Result<f64, String> {
        self.protect_from(a);
        let r = self.export_now(a, b, out);
        self.unprotect(a);
        r
    }

    fn export_now(&self, a: f64, b: f64, out: &Path) -> Result<f64, String> {
        self.wait_for(b);
        let chosen = self.span(a, b + SOUND_LATE)?; // (the last sound can be in the next piece)
        let t0 = chosen[0].0;
        // The picture can only begin on a key frame (one a second, from the start of each piece).
        let ss = (a.max(t0) - t0).floor();
        let mut dur = b - (t0 + ss);
        if dur < 1.0 {
            return Err("Nothing has been recorded yet.".into());
        }
        let tmp = TempFile(with_suffix(out, ".part"));
        // On another drive (maybe a slow one): built on the buffer's drive first, and copied over once.
        let size: u64 = chosen.iter().filter_map(|c| c.1.metadata().ok()).map(|m| m.len()).sum();
        let stage = self.stage(out, size).map(TempFile);
        let built = stage.as_ref().unwrap_or(&tmp).0.clone();
        let (inp, cwd, _list) = self.input(&chosen)?;
        let first = chosen[0].1.parent().map(folder_name).unwrap_or_default();
        let late = self.st.lock().unwrap().epochs.contains_key(&first); // sound stored late: read it further on
        let mut c = [sv!["-hide_banner", "-loglevel", "error", "-y"], Self::find_sounds(), sv!["-ss", format!("{:.6}", ss + sound_first(&chosen[0].1))], inp].concat();
        c.extend(sv!["-t", format!("{:.3}", if late { dur + SOUND_LATE } else { dur }), "-map", "0:v", "-map", "0:a?"]);
        if late {
            // (the sound that belongs to earlier pictures goes, the rest moves back to its own; no pictures past the end)
            c.extend(sv!["-bsf:v", format!("noise=drop=gte(pts*tb\\,{dur:.3})"), "-bsf:a", format!("noise=drop=lt(pts*tb\\,{SOUND_LATE}),setts=ts=TS-{SOUND_LATE}/TB")]);
        }
        if self.st.lock().unwrap().split.contains(&first) {
            c.extend(media::track_names());
        }
        // Room for the file's index at its start, four times what it takes (2 kB a second): so it opens quickly without
        // being written twice.
        let room = 65536 + (dur * 8192.0) as u64;
        c.extend(sv!["-c", "copy", "-moov_size", room, "-f", "mp4", built.display()]);
        let mut split = self.st.lock().unwrap().split.contains(&first);
        let mut r = win::run(&self.ff, &c, Some(&cwd), 900.0 + size as f64 / 10e6)?;
        if !r.ok && r.err.contains("moov_size") {
            warn!("the clip's index needed more room than {room}: writing it the longer way");
            if let Some(i) = c.iter().position(|x| x == "-moov_size") {
                c.splice(i..i + 2, sv!["-movflags", "+faststart"]);
            }
            r = win::run(&self.ff, &c, Some(&cwd), 900.0 + size as f64 / 10e6)?;
        }
        if !r.ok && split && !r.err.contains("No space left") {
            // better with only its normal sound than no clip at all
            warn!("saving with the separate sounds failed, trying without: {}", win::tail(r.err.trim(), 300));
            split = false;
            let n = media::track_names();
            if let Some(i) = c.windows(n.len()).position(|w| w == n.as_slice()) {
                c.drain(i..i + n.len());
            }
            c.iter_mut().filter(|x| *x == "0:a?").for_each(|x| *x = "0:a:0?".into());
            r = win::run(&self.ff, &c, Some(&cwd), 900.0 + size as f64 / 10e6)?;
        }
        if !r.ok || !built.exists() {
            return Err(if r.err.trim().is_empty() { "ffmpeg failed".into() } else { win::tail(r.err.trim(), 400) });
        }
        if chosen[0].1.parent() != chosen[chosen.len() - 1].1.parent() {
            // joined across a restart: the moments while it restarted aren't in the clip
            dur = media::probe(&self.ff, &built).ok().map(|p| p.dur).filter(|d| *d > 0.0).unwrap_or(dur);
        }
        if stage.is_some() {
            std::fs::copy(&built, &tmp.0).map_err(|e| why(&e))?;
        }
        media::safe_replace(&tmp.0, out, 40)?;
        // the lines Edit draws, while the clip is still on the quicker drive or in memory
        let (ff, clip) = (self.ff.clone(), out.to_path_buf());
        std::thread::spawn(move || crate::lines::prepare(&ff, stage.as_ref().map_or(&clip, |s| &s.0), &clip, split, dur));
        Ok(dur)
    }

    /// Where to build a clip that goes to another drive than the buffer's.
    fn stage(&self, out: &Path, size: u64) -> Option<PathBuf> {
        if drive_of(out) == drive_of(data()) {
            return None;
        }
        let dir = data().join("saving");
        std::fs::create_dir_all(&dir).ok()?;
        for e in std::fs::read_dir(&dir).ok()?.flatten() {
            // left over from a save that was cut short
            let old = e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok());
            if old.is_some_and(|o| o.as_secs() > 3600) {
                let _ = std::fs::remove_file(e.path());
            }
        }
        (free_space(&dir)? > size + (1 << 30)).then(|| dir.join(format!("{:.0}-{}.mp4", now() * 1e6, std::process::id())))
    }

    /// One picture from the buffer (when a normal screenshot comes out black).
    pub fn frame_at(&self, t: f64, out: &Path) -> Result<(), String> {
        self.wait_for(t);
        // the piece holding that moment and the one before it (the newest can be too fresh to open)
        let mut chosen = self.span(t - SEG - 0.1, t)?;
        let last = chosen[chosen.len() - 1].1.parent().map(Path::to_path_buf);
        chosen.retain(|c| c.1.parent() == last.as_deref());
        let mut said = String::new();
        for n in [chosen.len(), chosen.len() - 1] {
            if n == 0 {
                continue;
            }
            let (inp, cwd, _list) = self.input(&chosen[..n])?;
            let ss = sv!["-ss", format!("{:.3}", (t - chosen[0].0).max(0.0) + sound_first(&chosen[0].1))];
            // that exact moment, or (few pictures are stored of a still screen) the last one there is
            for (before, after) in [(ss, sv!["-frames:v", "1"]), (vec![], sv!["-update", "1"])] {
                let a = [sv!["-hide_banner", "-loglevel", "error", "-y"], before, inp.clone(), after, sv!["-f", "image2", "-c:v", "png", out.display()]].concat();
                let r = win::run(&self.ff, &a, Some(&cwd), 60.0)?;
                if out.exists() {
                    return Ok(());
                }
                said = r.err;
            }
        }
        Err(if said.trim().is_empty() { "ffmpeg failed".into() } else { win::tail(said.trim(), 400) })
    }
}

struct TempFile(PathBuf);
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Read the lines ffmpeg added to its list since last time.
const PICTURES: u16 = 0x100; // ffmpeg's number for the first stream; the sounds come after it

/// The time (in 1/90000 s) of the first picture in a piece, and the latest one of each stream near its end so far.
fn piece_ends(path: &Path) -> Option<(u64, HashMap<u16, u64>)> {
    const PACKET: usize = 188;
    const TAIL: u64 = 4 << 20;
    let mut f = std::fs::File::open(path).ok()?;
    let mut head = vec![];
    f.by_ref().take(PACKET as u64 * 64).read_to_end(&mut head).ok()?;
    let first = head.chunks_exact(PACKET).filter_map(packet_time).find(|p| p.0 == PICTURES)?.1;
    let len = f.seek(std::io::SeekFrom::End(0)).ok()?;
    let from = len.saturating_sub(TAIL) / PACKET as u64 * PACKET as u64;
    f.seek(std::io::SeekFrom::Start(from)).ok()?;
    let mut tail = Vec::with_capacity((len - from) as usize);
    f.take(len - from).read_to_end(&mut tail).ok()?;
    Some((first, tail.chunks_exact(PACKET).filter_map(packet_time).collect())) // (a later one replaces an earlier one)
}

/// How long a piece has sound before its first picture (a capture's first piece: up to a second). ffmpeg counts from
/// whichever comes first, Echo from the first picture.
fn sound_first(path: &Path) -> f64 {
    let Ok(f) = std::fs::File::open(path) else { return 0.0 };
    let mut f = std::io::BufReader::with_capacity(188 * 700, f);
    let (mut p, mut begin) = ([0; 188], u64::MAX);
    for _ in 0..20_000 {
        if f.read_exact(&mut p).is_err() {
            break;
        }
        let Some((id, pts)) = packet_time(&p) else { continue };
        begin = begin.min(pts);
        if id == PICTURES {
            let lead = (pts - begin) as f64 / 90000.0;
            return if lead > 0.05 { (lead * 1e6).ceil() / 1e6 } else { 0.0 };
        }
    }
    0.0
}

/// If a picture or a bit of sound begins in this packet: which stream, and when it's shown.
fn packet_time(p: &[u8]) -> Option<(u16, u64)> {
    let id = (p[1] as u16 & 31) << 8 | p[2] as u16;
    if p[0] != 0x47 || p[1] & 0x40 == 0 || id < PICTURES {
        return None;
    }
    let at = 4 + if p[3] & 0x20 != 0 { p[4] as usize + 1 } else { 0 };
    let h = p.get(at..at + 14).filter(|h| h.starts_with(&[0, 0, 1]) && h[7] & 0x80 != 0)?;
    let n = |i: usize| h[i] as u64;
    Some((id, (n(9) >> 1 & 7) << 30 | n(10) << 22 | (n(11) >> 1) << 15 | n(12) << 7 | n(13) >> 1))
}

fn read_list(folder: &Path, c: &mut Times, clocked: bool) {
    let mut new = vec![];
    let ok = std::fs::File::open(folder.join(LIST)).and_then(|mut f| {
        f.seek(std::io::SeekFrom::Start(c.read))?;
        f.read_to_end(&mut new)
    });
    if ok.is_err() {
        return;
    }
    let end = new.iter().rposition(|b| *b == b'\n').map(|i| i + 1).unwrap_or(0);
    c.read += end as u64;
    for line in String::from_utf8_lossy(&new[..end]).lines() {
        let f: Vec<&str> = line.trim().split(',').collect();
        if let [name, a, b] = f[..] {
            if let (Some(i), Ok(mut start), Ok(end)) = (piece_number(name), a.parse::<f64>(), b.parse::<f64>()) {
                if i == 0 && clocked {
                    start = (end - SEG).max(0.0); // the list says 0, but it's cut one piece-length after its first picture
                }
                c.start.insert(i, start);
                c.next = (i + 1, end);
            }
        }
    }
}

/// Test: put a ready-made buffer in place, and say what's in use.
#[cfg(not(feature = "ship"))]
impl Recorder {
    pub fn set_buffer(&self, folder: &Path, epoch: f64) {
        let mut st = self.st.lock().unwrap();
        let n = folder_name(folder);
        st.session = Some(folder.into());
        st.sigs.insert(n.clone(), String::new());
        st.epochs.insert(n, epoch);
    }
    pub fn details(&self) -> serde_json::Value {
        let st = self.st.lock().unwrap();
        serde_json::json!({"status": st.status, "session": st.session, "encoder": st.encoder, "grab": if st.new_grab { "new" } else { "old" }})
    }
}
