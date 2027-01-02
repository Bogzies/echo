// Echo - Copyright (C) 2026 Bogzies and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! The installer's window: Echo's mark pulsing over the choices, in the Classic look. Echo-Setup.exe opens it; it asks
//! what to install where, then runs that same Echo-Setup.exe silently and shows how far it is.
//! It ends with 0: installed, 1: closed by the user, 3: please use the plain installer instead.
use crate::config::*;
use crate::img::*;
use crate::text::{font, Kind::*, A};
use crate::theme::*;
use crate::win::{self, Ev, Layer, Win};
use std::f32::consts::PI;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::mpsc::{channel, Receiver};
use std::time::Instant;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const W: f32 = 920.0;
const H: f32 = 600.0;
const EDGE: f32 = 34.0; // room around the window for its shadow
const ROUND: f32 = 14.0;
const MARK: (f32, f32, f32) = (460.0, 158.0, 84.0); // the middle of Echo's mark, and its size
const ROW: f32 = 425.0; // the middle of the round buttons
const STEP: f32 = 8.0; // table entries for each pixel of distance
const BACK: [u32; 3] = [10, 6, 5]; // the Classic background, as blue, green, red

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Clips,
    Desktop,
    Install,
    Autostart,
    Folder,
    Start,
    Again,
    Plain,
    Minimize,
    Close,
}

#[derive(PartialEq)]
enum Page {
    Choose,
    Installing,
    Done,
    Failed,
}

/// What the plain installer hands over on the command line.
struct Ask {
    setup: PathBuf,
    exe: String,
    dir: PathBuf,
    clips: PathBuf,
    desktop: bool,
    autostart: bool,
    installed: bool,
}

impl Ask {
    fn read() -> Option<Ask> {
        let a: Vec<String> = std::env::args().skip(2).collect();
        let [setup, exe, dir, clips, desktop, autostart, installed] = <[String; 7]>::try_from(a).ok()?;
        Some(Ask { setup: setup.into(), exe, dir: dir.into(), clips: clips.into(), desktop: desktop == "1", autostart: autostart == "1", installed: installed == "1" })
    }
}

/// The pulsing background: how bright each pixel is depends only on how far it is from the mark's middle.
struct Pulse {
    s: f32,
    w: usize,
    far: Vec<u16>,  // for each pixel: its place in the table
    fade: Vec<u32>, // for each line: how much of the pulse is seen (to 65536)
    table: Vec<u32>,
}

/// A quick swell and a slow fade, over and over.
fn beat(x: f32) -> f32 {
    let x = x.rem_euclid(1.0);
    if x < 0.22 { (x / 0.22 * PI / 2.0).sin().powi(2) } else { (((x - 0.22) / 0.78 * PI).cos() + 1.0) / 2.0 }
}

impl Pulse {
    fn new(s: f32, w: usize, h: usize) -> Pulse {
        let (cx, cy) = (MARK.0 * s, MARK.1 * s);
        let mut far = Vec::with_capacity(w * h);
        let mut most = 0;
        for y in 0..h {
            for x in 0..w {
                let d = ((x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy) * STEP) as u16;
                most = most.max(d);
                far.push(d);
            }
        }
        let fade = (0..h).map(|y| (((430.0 - y as f32 / s) / 170.0).clamp(0.0, 1.0).powf(0.8) * 65536.0) as u32).collect();
        Pulse { s, w, far, fade, table: vec![0; most as usize + 1] }
    }

    /// `t`: seconds since the start. One pulse takes three.
    fn at(&mut self, t: f32) {
        let (p, s, size) = (t / 3.0, self.s, MARK.2);
        let glow = 0.12 * beat(p);
        let part = [(0.0, 0.344, 1.0), (0.656, 0.178, 0.86), (1.0, 0.149, 0.42)];
        let parts: Vec<(f32, f32, f32)> = (0..3)
            .map(|k| {
                let (at, wide, light) = part[k];
                let b = beat(p - k as f32 * 0.1);
                let g = size * (1.0 + 0.05 * b);
                (at * g, wide * g, light * (0.45 + 0.55 * b))
            })
            .collect();
        let waves: Vec<(f32, f32, f32)> = (0..3)
            .map(|k| {
                let q = (p + k as f32 / 3.0).rem_euclid(1.0);
                (100.0 + q * 420.0, 5.0 - 3.0 * q, 0.34 * (1.0 - q).powf(1.5) * (q * 8.0).min(1.0))
            })
            .collect();
        for (i, v) in self.table.iter_mut().enumerate() {
            let r = (i as f32 + 0.5) / STEP / s;
            let mut l = (((parts[0].1 - r) * s + 0.5).clamp(0.0, 1.0)) * parts[0].2;
            for (at, wide, light) in parts[1..].iter().chain(&waves) {
                l = l.max(((wide / 2.0 - (r - at).abs()) * s + 0.5).clamp(0.0, 1.0) * light);
            }
            l += glow * (-(r / 150.0).powi(2)).exp();
            *v = (l.min(1.0) * 65535.0) as u32;
        }
    }

    /// The background with `ui` over it. (`lines`: the window's own pixels, `skip`: the shadow's width.)
    fn paint(&self, out: &mut [u8], line: usize, skip: usize, ui: &[u8]) {
        // tiny, even noise: without it the soft glow would show as steps
        const NOISE: [[u32; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
        for (y, ((far, ui), &fade)) in self.far.chunks_exact(self.w).zip(ui.chunks_exact(self.w * 4)).zip(&self.fade).enumerate() {
            let at = ((y + skip) * line + skip) * 4;
            let noise = &NOISE[y & 3];
            for (x, ((o, u), &d)) in out[at..at + self.w * 4].chunks_exact_mut(4).zip(ui.chunks_exact(4)).zip(far).enumerate() {
                let v = (self.table[d as usize] as u64 * fade as u64 >> 16) as u32;
                let (n, k) = (noise[x & 3] << 12, 255 - u[3] as u32);
                for c in 0..3 {
                    let b = ((BACK[c] << 16) + (255 - BACK[c]) * v + n) >> 16;
                    o[c] = ((b * k + 127) / 255 + u[c] as u32).min(255) as u8;
                }
                o[3] = 255;
            }
        }
    }
}

/// "D:\Games\Clips" as "Games \ Clips".
fn short(p: &Path) -> String {
    let all: Vec<String> = p.components().filter(|c| !matches!(c, std::path::Component::RootDir)).map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    all[all.len().saturating_sub(2)..].join(" \\ ")
}

/// Can files be put there? (Makes the folder to find out, and leaves nothing behind.)
fn writable(dir: &Path) -> bool {
    let first = dir.ancestors().take_while(|d| !d.exists()).last().map(Path::to_path_buf);
    let probe = dir.join("echo-test.tmp");
    let ok = std::fs::create_dir_all(dir).is_ok() && std::fs::write(&probe, b"1").is_ok();
    let _ = std::fs::remove_file(&probe);
    if let Some(first) = first {
        // (only folders it just made, and only while they're empty)
        for d in dir.ancestors().take_while(|d| d.starts_with(&first)) {
            let _ = std::fs::remove_dir(d);
        }
    }
    ok
}

/// The keys that open the menu: the user's own when Echo was here before.
fn menu_keys() -> Vec<String> {
    let old = std::env::var_os("LOCALAPPDATA").and_then(|d| std::fs::read(Path::new(&d).join(APP).join("config.json")).ok());
    let old = old.and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()).and_then(|v| v["menu_hotkey"].as_str().map(str::to_string));
    let name = |k: &str| k.chars().take(1).flat_map(char::to_uppercase).chain(k.chars().skip(1)).collect();
    old.filter(|k| !k.is_empty()).unwrap_or_else(|| MENU_KEYS.into()).split('+').map(name).collect()
}

struct Setup {
    ask: Ask,
    win: Win,
    s: f32,
    size: (i32, i32), // of the window without its shadow
    page: Page,
    hover: Option<Hit>,
    focus: Option<Hit>, // picked with the keyboard
    note: String,       // something to tell about the chosen folder
    picking: Option<(Hit, Receiver<Option<String>>)>,
    child: Option<Child>,
    done: f32, // 0 to 1: how far the files are, as the installer says
    shown: f32,
    keys: Vec<String>,
}

impl Setup {
    fn hits(&self) -> Vec<(Hit, [f32; 4])> {
        let col = |i: f32| [39.0 + i * 174.0, 372.0, 185.0 + i * 174.0, 522.0];
        let mut v = vec![(Hit::Close, [W - 46.0, 0.0, W, 36.0]), (Hit::Minimize, [W - 92.0, 0.0, W - 46.0, 36.0])];
        match self.page {
            Page::Choose => {
                v.extend([(Hit::Clips, col(0.0)), (Hit::Desktop, col(1.0)), (Hit::Install, col(2.0)), (Hit::Autostart, col(3.0))]);
                if !self.ask.installed {
                    v.push((Hit::Folder, col(4.0)));
                }
            }
            Page::Installing => {
                v.remove(0);
            }
            Page::Done => v.push((Hit::Start, col(2.0))),
            Page::Failed => v.extend([(Hit::Again, col(2.0)), (Hit::Plain, col(3.0))]),
        }
        v
    }

    fn hit(&self, x: i32, y: i32) -> Option<Hit> {
        let (x, y) = (x as f32 / self.s - EDGE, y as f32 / self.s - EDGE);
        self.hits().iter().find(|(_, b)| x >= b[0] && x < b[2] && y >= b[1] && y < b[3]).map(|h| h.0)
    }

    /// Everything over the pulse.
    fn face(&self) -> Image {
        let s = self.s;
        let px = |v: f32| (v * s).round() as i32;
        let mut im = Image::new(self.size.0, self.size.1, [0; 4]);
        // (darker behind the words: a ring passing there doesn't run through them)
        let mid = |im: &mut Image, y: f32, kind, size: f32, text: &str, a: u8| {
            let f = font(kind, size * s);
            let (tw, th, blur) = (f.len(text) as i32, px(size * 0.7), px(9.0));
            paste_mid(im, &shadow(tw, th, th as f32 / 2.0, blur, 225), px(W / 2.0), px(y));
            f.mid(im, W / 2.0 * s, y * s, text, fg(a));
        };
        let button = |im: &mut Image, i: f32, hit: Hit, glyph: &str, name: &str, sub: &str, on: bool, big: bool| {
            let (cx, cy) = (px(112.0 + i * 174.0), px(ROW));
            let lit = self.hover == Some(hit);
            let off = hit == Hit::Folder && self.ask.installed;
            if big {
                let d = px(if lit { 112.0 } else { 106.0 });
                paste_mid(im, &glow(d), cx, cy);
                paste_mid(im, &disc(d, acc(255)), cx, cy);
                font(Icons, 40.0 * s).centered(im, cx as f32, cy as f32, glyph, on_acc(255));
            } else {
                let line = if on { Some((fg(255), 2.0)) } else { Some((fg(28), 1.0)) };
                let c = if lit { [62, 65, 77, 255] } else { [34, 36, 44, 255] };
                let d = px(72.0);
                paste_mid(im, &rrect(d, d, d as f32 / 2.0, c, line.map(|l| l.0), crate::toast::line_w(s, line.map_or(1.0, |l| l.1))), cx, cy);
                font(Icons, 27.0 * s).centered(im, cx as f32, cy as f32, glyph, fg(if off { 90 } else { 255 }));
            }
            if self.focus == Some(hit) {
                im.ring(cx as f32, cy as f32, (if big { 62.0 } else { 43.0 }) * s, 2.0 * s, 0.0, 7.0, fg(200));
            }
            let y = if big { 500.0 } else { 484.0 };
            font(Semibold, 15.5 * s).mid(im, cx as f32, y * s, name, fg(if off { 120 } else { 255 }));
            let f = font(Regular, 13.5 * s);
            f.mid(im, cx as f32, (y + 21.0) * s, &f.ellipsize(sub, 164.0 * s), fg(if off { 90 } else { 165 }));
        };
        let onoff = |v: bool| if v { "On" } else { "Off" };
        let mut foot = "";
        match self.page {
            Page::Choose => {
                mid(&mut im, 300.0, Semibold, 34.0, APP, 255);
                mid(&mut im, 332.0, Regular, 16.0, if self.note.is_empty() { "Save the moment after it happens" } else { &self.note }, if self.note.is_empty() { 165 } else { 255 });
                button(&mut im, 0.0, Hit::Clips, icon::FOLDER, "Save clips to", &short(&self.ask.clips), false, false);
                button(&mut im, 1.0, Hit::Desktop, "\u{E7F4}", "Desktop shortcut", onoff(self.ask.desktop), self.ask.desktop, false);
                button(&mut im, 2.0, Hit::Install, icon::UPDATE, if self.ask.installed { "Update" } else { "Install" }, "", false, true);
                button(&mut im, 3.0, Hit::Autostart, "\u{E7E8}", "Start with Windows", onoff(self.ask.autostart), self.ask.autostart, false);
                button(&mut im, 4.0, Hit::Folder, "\u{EDA2}", "Install to", &short(&self.ask.dir), false, false);
                foot = VERSION;
            }
            Page::Installing => {
                mid(&mut im, 300.0, Semibold, 34.0, if self.ask.installed { "Updating" } else { "Installing" }, 255);
                self.keys_line(&mut im, 521.0, "Press", "to open Echo later");
                foot = "Copying files";
            }
            Page::Done => {
                mid(&mut im, 300.0, Semibold, 34.0, "You're all set", 255);
                button(&mut im, 2.0, Hit::Start, icon::PLAY, "Start Echo", "", false, true);
                self.keys_line(&mut im, 541.0, "Press", "at any time");
                foot = "Echo is installed";
            }
            Page::Failed => {
                mid(&mut im, 300.0, Semibold, 34.0, "That didn't work", 255);
                mid(&mut im, 332.0, Regular, 16.0, "Echo couldn't be installed. Your clips and settings are safe.", 165);
                button(&mut im, 2.0, Hit::Again, "\u{E72C}", "Try again", "", false, true);
                button(&mut im, 3.0, Hit::Plain, "\u{E8A9}", "Plain installer", "With more details", false, false);
            }
        }
        if !foot.is_empty() {
            let foot = if foot == VERSION { foot.to_string() } else { format!("{foot}  \u{B7}  {VERSION}") };
            let (x, y) = (40.0 * s, 571.0 * s);
            im.ellipse(x - 3.5 * s, y - 3.5 * s, x + 3.5 * s, y + 3.5 * s, GREEN);
            font(Regular, 13.5 * s).draw(&mut im, x + 13.0 * s, y, &foot, fg(140), A::Lm);
        }
        for (hit, glyph, x) in [(Hit::Minimize, "\u{E921}", W - 69.0), (Hit::Close, "\u{E8BB}", W - 23.0)] {
            let lit = self.hover == Some(hit);
            if lit {
                let c = if hit == Hit::Close { [196, 43, 28, 255] } else { fg(30) };
                im.rect(px(x - 23.0), 0, px(x + 23.0), px(36.0), c);
            }
            let off = hit == Hit::Close && self.page == Page::Installing;
            font(Icons, 10.5 * s).centered(&mut im, x * s, 18.0 * s, glyph, fg(if off { 70 } else if lit { 255 } else { 200 }));
        }
        im
    }

    /// "Press [Ctrl] [Alt] [C] at any time", in the middle.
    fn keys_line(&self, im: &mut Image, y: f32, before: &str, after: &str) {
        let s = self.s;
        let (f, b) = (font(Regular, 16.0 * s), font(Semibold, 15.5 * s));
        let (gap, pad) = (10.0 * s, 12.0 * s);
        let caps: Vec<f32> = self.keys.iter().map(|k| (b.len(k) + 2.0 * pad).round()).collect();
        let wide = f.len(before) + f.len(after) + gap * (self.keys.len() + 1) as f32 + caps.iter().sum::<f32>();
        let mut x = (W * s - wide) / 2.0;
        f.draw(im, x, y * s, before, fg(255), A::Lm);
        x += f.len(before) + gap;
        let h = (30.0 * s).round();
        for (k, w) in self.keys.iter().zip(caps) {
            im.paste(&rrect(w as i32, h as i32, 8.0 * s, [34, 36, 44, 204], Some(fg(56)), crate::toast::line_w(s, 1.0)), x.round() as i32, (y * s - h / 2.0).round() as i32);
            b.mid(im, x + w / 2.0, y * s, k, fg(255));
            x += w + gap;
        }
        f.draw(im, x, y * s, after, fg(255), A::Lm);
    }

    /// The ring that fills up, as a small picture over the rest.
    fn ring(&self) -> Image {
        let s = self.s;
        let n = (118.0 * s) as i32;
        let c = n as f32 / 2.0;
        let mut im = Image::new(n, n, [0; 4]);
        im.ring(c, c, 56.0 * s, 6.0 * s, 0.0, 7.0, fg(40));
        if self.shown > 0.002 {
            im.ring(c, c, 56.0 * s, 6.0 * s, -PI / 2.0, -PI / 2.0 + 2.0 * PI * self.shown.min(0.9999), fg(255));
        }
        font(Semibold, 25.0 * s).mid(&mut im, c, c, &format!("{}%", (self.shown * 100.0).round()), fg(255));
        im
    }

    fn pick(&mut self, what: Hit) {
        let (start, title) = if what == Hit::Clips { (&self.ask.clips, "Where should Echo save your clips?") } else { (&self.ask.dir, "Where should Echo be installed?") };
        // (the folder itself may not be there yet: open the nearest one that is)
        let start = start.ancestors().find(|d| d.is_dir()).unwrap_or(start).display().to_string();
        let (tx, rx) = channel();
        let owner = self.win.hwnd;
        std::thread::spawn(move || {
            let _ = tx.send(crate::settings::choose_folder(owner, title, &start).ok().flatten());
        });
        self.picking = Some((what, rx));
    }

    fn picked(&mut self, what: Hit, folder: PathBuf) {
        // a program, or a whole drive, gets a folder of its own
        let root = folder.parent().is_none();
        let own = folder.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(APP));
        let folder = if root || (what == Hit::Folder && !own) { folder.join(APP) } else { folder };
        if !writable(&folder) {
            self.note = "Windows doesn't allow that folder. Please pick another one.".into();
            return;
        }
        self.note.clear();
        if what == Hit::Clips {
            self.ask.clips = folder;
        } else {
            self.ask.dir = folder;
        }
    }

    fn install(&mut self) {
        let tasks: Vec<&str> = [(self.ask.desktop, "desktopicon"), (self.ask.autostart, "autostart")].iter().filter(|t| t.0).map(|t| t.1).collect();
        let c = Command::new(&self.ask.setup)
            .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"])
            .raw_arg(format!("\"/DIR={}\" \"/CLIPS={}\" \"/TASKS={}\" /WINDOW={}", self.ask.dir.display(), self.ask.clips.display(), tasks.join(","), self.win.hwnd))
            .spawn();
        (self.done, self.shown) = (0.0, 0.0);
        self.page = match c {
            Ok(c) => {
                self.child = Some(c);
                Page::Installing
            }
            Err(_) => Page::Failed,
        };
    }

    /// Returns how the window should end, if it should.
    fn press(&mut self, hit: Hit) -> Option<i32> {
        if self.picking.is_some() {
            return None;
        }
        match hit {
            Hit::Clips | Hit::Folder => self.pick(hit),
            Hit::Desktop => self.ask.desktop ^= true,
            Hit::Autostart => self.ask.autostart ^= true,
            Hit::Install | Hit::Again => self.install(),
            Hit::Start => {
                if let Err(e) = Command::new(self.ask.dir.join(&self.ask.exe)).current_dir(&self.ask.dir).spawn() {
                    win::message_box(&format!("Echo is installed, but Windows couldn't start it.\n\n{}", why(&e)));
                }
                return Some(0);
            }
            Hit::Plain => return Some(3),
            // SAFETY: a plain call on this thread's own window.
            Hit::Minimize => unsafe {
                ShowWindow(self.win.hwnd as _, SW_MINIMIZE);
            },
            Hit::Close => return self.close(),
        }
        None
    }

    fn close(&self) -> Option<i32> {
        match self.page {
            Page::Installing => None,
            Page::Done => Some(0),
            _ => Some(1),
        }
    }

    fn key(&mut self, k: u32) -> Option<i32> {
        const TAB: u32 = 9;
        let all: Vec<Hit> = self.hits().iter().map(|h| h.0).filter(|h| !matches!(h, Hit::Close | Hit::Minimize)).collect();
        let main = all.iter().copied().find(|h| matches!(h, Hit::Install | Hit::Start | Hit::Again));
        let at = all.iter().position(|h| Some(*h) == self.focus);
        // SAFETY: a plain call.
        let back = k == 37 || (k == TAB && unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyState(16) } < 0);
        match k {
            27 => return self.close(),
            13 | 32 => return self.focus.filter(|f| all.contains(f)).or(main).and_then(|h| self.press(h)),
            TAB | 37 | 39 if !all.is_empty() => {
                self.focus = Some(match at {
                    Some(i) if back => all[(i + all.len() - 1) % all.len()],
                    Some(i) => all[(i + 1) % all.len()],
                    None => main.unwrap_or(all[0]),
                });
            }
            _ => {}
        }
        None
    }
}

/// Runs the whole window. Returns the exit code.
pub fn run() -> i32 {
    let Some(ask) = Ask::read() else { return 3 };
    set_theme("classic");
    win::register_class();
    // (on a small screen it gets smaller, rather than hanging over the edge)
    #[allow(unused_mut)]
    let ((mut sw, mut sh), mut s) = (win::main_size(), win::scale());
    // tests: pretend that the main screen is this one ("width,height,scale")
    #[cfg(not(feature = "ship"))]
    if let Some([w, h, k]) = std::env::var("ECHO_SIZE").ok().and_then(|v| <[f32; 3]>::try_from(v.split(',').filter_map(|n| n.parse().ok()).collect::<Vec<_>>()).ok()) {
        (sw, sh, s) = (w as i32, h as i32, k);
    }
    let s = s.min(sw as f32 / (W + 20.0)).min(sh as f32 / (H + 120.0));
    let px = |v: f32| (v * s).round() as i32;
    let (w, h, m) = (px(W), px(H), px(EDGE));
    let (fw, fh) = (w + 2 * m, h + 2 * m);
    let w0 = Layer::app(&format!("{APP} Setup"));
    let mut a = Setup { ask, win: w0, s, size: (w, h), page: Page::Choose, hover: None, focus: None, note: String::new(), picking: None, child: None, done: 0.0, shown: 0.0, keys: menu_keys() };
    let mut pulse = Pulse::new(s, w as usize, h as usize);

    // the shadow, and the corners where it meets the window
    let round = ROUND * s;
    let mut edge = Image::new(fw, fh, [0; 4]);
    let blur = px(10.0);
    edge.paste(&shadow(w, h, round, blur, 150), m - 3 * blur, m - 3 * blur + px(4.0));
    let mut frame = vec![0u8; edge.px.len()];
    edge.premul_bgra(&mut frame);
    let shape = rrect_raw(w, h, round, WHITE, None, 0.0);
    let outline = rrect_raw(w, h, round, [0; 4], Some(fg(34)), crate::toast::line_w(s, 1.0));
    let (mut cut, r) = (vec![], round.ceil() as i32 + 1);
    for y in (0..r).chain(h - r..h) {
        for x in (0..r).chain(w - r..w) {
            let k = shape.get(x, y)[3] as u32;
            if k < 255 {
                let i = (((y + m) * fw + x + m) * 4) as usize;
                cut.push((i, k, [frame[i], frame[i + 1], frame[i + 2], frame[i + 3]]));
            }
        }
    }
    if a.win.pixels(fw, fh, |p| p.copy_from_slice(&frame)).is_none() {
        return 3;
    }
    drop((edge, frame, shape));
    (a.win.x.set((sw - fw) / 2), a.win.y.set((sh - fh) / 2));

    let layer = |im: &Image| {
        let mut v = vec![0u8; im.px.len()];
        im.premul_bgra(&mut v);
        v
    };
    let draw = |a: &Setup| {
        let mut im = a.face();
        im.paste(&outline, 0, 0);
        layer(&im)
    };
    // (when Windows is set to show no animations, the mark stays still)
    let still = !win::animations();
    let begin = Instant::now();
    let (mut now, mut old, mut since): (Vec<u8>, Vec<u8>, Instant) = (draw(&a), vec![], begin);
    let mut mix = vec![0u8; now.len()];
    let (mut drag, mut dirty, mut ending) = (None::<(i32, i32)>, false, None::<(Instant, i32)>);
    let mut last = begin;
    let mut first = true;
    loop {
        let t0 = Instant::now();
        while let Some((_, e)) = win::next_event() {
            if ending.is_some() {
                continue;
            }
            let was = (a.hover, a.focus);
            let mut end = None;
            match e {
                Ev::Move(_, _, true) if drag.is_some() => {
                    let (c, d) = (win::cursor_pos(), drag.unwrap_or_default());
                    a.win.place(c.0 - d.0, c.1 - d.1, a.win.alpha.get());
                }
                Ev::Move(x, y, _) => a.hover = a.hit(x, y),
                Ev::Leave => a.hover = None,
                Ev::Down(x, y) => {
                    a.focus = None;
                    match a.hit(x, y) {
                        Some(b) => {
                            end = a.press(b);
                            dirty = true;
                        }
                        None => {
                            let c = win::cursor_pos();
                            drag = Some((c.0 - a.win.x.get(), c.1 - a.win.y.get()));
                        }
                    }
                }
                Ev::Up => drag = None,
                Ev::Key(k) => {
                    end = a.key(k);
                    dirty = true;
                }
                Ev::Close => end = a.close(),
                Ev::Setup(v) => a.done = v as f32 / 1000.0,
                _ => {}
            }
            if (a.hover, a.focus) != was {
                a.win.hand(a.hover.is_some_and(|b| !matches!(b, Hit::Close | Hit::Minimize)));
                dirty = true;
            }
            ending = ending.or(end.map(|c| (Instant::now(), c)));
        }
        if let Some((what, r)) = &a.picking {
            match r.try_recv() {
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                got => {
                    let what = *what;
                    a.picking = None;
                    if let Ok(Some(f)) = got {
                        a.picked(what, f.into());
                    }
                    dirty = true;
                }
            }
        }
        let gone = last.elapsed().as_secs_f32();
        last = Instant::now();
        if a.page == Page::Installing {
            a.shown += (a.done - a.shown) * (1.0 - (-gone * 7.0).exp());
            let end = a.child.as_mut().and_then(|c| c.try_wait().ok().flatten());
            match end {
                Some(e) if !e.success() => {
                    (a.page, a.child, dirty) = (Page::Failed, None, true);
                }
                Some(_) => {
                    a.done = 1.0;
                    if a.shown > 0.995 {
                        (a.page, a.child, dirty) = (Page::Done, None, true);
                    }
                }
                None => {}
            }
            if dirty {
                a.hover = None;
            }
        }
        if std::mem::take(&mut dirty) {
            old = std::mem::replace(&mut now, draw(&a));
            since = Instant::now();
        }

        // SAFETY: a plain call.
        if unsafe { IsIconic(a.win.hwnd as _) } == 0 {
            let turn = (since.elapsed().as_secs_f32() / 0.16).min(1.0);
            let ui = if old.is_empty() || turn >= 1.0 {
                old = vec![];
                &now
            } else {
                let k = (turn * 256.0) as u32;
                for ((m, n), o) in mix.iter_mut().zip(&now).zip(&old) {
                    *m = ((*n as u32 * k + *o as u32 * (256 - k)) >> 8) as u8;
                }
                &mix
            };
            pulse.at(if still { 0.66 } else { begin.elapsed().as_secs_f32() });
            let ring = (a.page == Page::Installing).then(|| a.ring());
            a.win.pixels(fw, fh, |p| {
                pulse.paint(p, fw as usize, m as usize, ui);
                if let Some(r) = &ring {
                    let px = layer(r);
                    let (x0, y0) = (m + px_mid(W / 2.0, s) - r.w / 2, m + px_mid(ROW, s) - r.h / 2);
                    for (y, row) in px.chunks_exact(r.w as usize * 4).enumerate() {
                        let i = (((y0 + y as i32) * fw + x0) * 4) as usize;
                        for (o, u) in p[i..i + row.len()].chunks_exact_mut(4).zip(row.chunks_exact(4)) {
                            for c in 0..3 {
                                o[c] = ((o[c] as u32 * (255 - u[3] as u32) + 127) / 255 + u[c] as u32).min(255) as u8;
                            }
                        }
                    }
                }
                for (i, k, under) in &cut {
                    for c in 0..4 {
                        p[i + c] = ((p[i + c] as u32 * k + under[c] as u32 * (255 - k)) / 255) as u8;
                    }
                }
            });
            a.win.alpha.set(match ending {
                Some((t, _)) => 255.0 * (1.0 - t.elapsed().as_secs_f32() / 0.15).max(0.0),
                None => 255.0 * (begin.elapsed().as_secs_f32() / 0.2).min(1.0),
            });
            a.win.show();
        }
        if std::mem::take(&mut first) {
            win::force_foreground(a.win.hwnd);
        }
        if let Some((t, code)) = ending {
            if t.elapsed().as_millis() > 160 {
                return code;
            }
        }
        win::wait_until(win::beat(t0, 1000.0 / 60.0));
    }
}

fn px_mid(v: f32, s: f32) -> i32 {
    (v * s).round() as i32
}

#[cfg(test)]
mod checks {
    use super::*;

    #[test]
    fn folders_are_shown_short() {
        assert_eq!(short(Path::new(r"C:\Users\me\Videos\Echo")), r"Videos \ Echo");
        assert_eq!(short(Path::new(r"D:\Clips")), r"D: \ Clips");
        assert_eq!(short(Path::new(r"D:\")), "D:");
    }

    #[test]
    fn trying_a_folder_leaves_nothing_behind() {
        let top = std::env::temp_dir().join(format!("echo-writable-{}", std::process::id()));
        assert!(writable(&top.join("a").join("b")));
        assert!(!top.exists());
        std::fs::create_dir(&top).unwrap();
        std::fs::write(top.join("mine.txt"), b"x").unwrap();
        assert!(writable(&top));
        assert!(top.join("mine.txt").exists());
        std::fs::remove_dir_all(&top).unwrap();
    }

    #[test]
    fn the_pulse_has_no_jump_when_it_starts_over() {
        let mut p = Pulse::new(1.0, 920, 600);
        p.at(0.0);
        let a = p.table.clone();
        p.at(3.0);
        assert!(a.iter().zip(&p.table).all(|(a, b)| a.abs_diff(*b) < 700));
    }
}
