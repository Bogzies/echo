// Echo - Copyright (C) 2026 Bogzies and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Settings: the panel in the middle of the screen, over the menu.
use crate::app::{App, Post, KEYS_PAUSED};
use crate::audio::{self, Meter};
use crate::config::*;
use crate::img::*;
use crate::overlay::{make_background, Mode, Overlay};
use crate::rise::Rise;
use crate::recorder::{bitrate_cap, recording_size, resolution_name};
use crate::text::{font, Kind::*, A};
use crate::theme::*;
use crate::toast::{badge, dot, in_box, line_w, Look};
use crate::win::{self, Ev, Layer, Win};
use crate::{error, info};
use serde_json::{json, Value};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::Mutex;
use std::time::{Duration, Instant};

type Box4 = (i32, i32, i32, i32);

/// lowest to highest, so the right arrow raises the quality (like every other setting)
const QUALITY: [(i64, &str, i64, &str); 4] = [(28, "Smaller files", 25, "Good detail, smallest files"), (23, "Balanced", 50, "Sharp, medium-size files"), (20, "High", 80, "Very sharp, bigger files"), (17, "Highest", 100, "Most detail, biggest files")];
const RESTART: [&str; 10] = ["separate_voice", "buffer_minutes", "quality", "max_bitrate_mbps", "fps", "record_audio", "monitor", "resolution", "record_mic", "mic_device"];
const HOTKEYS: [&str; 3] = ["menu_hotkey", "quick_clip_hotkey", "screenshot_hotkey"];
const VIDEO: usize = 2;
const SOUND: usize = 3;
const LOOK: usize = 4;
const ACROSS: usize = 5; // looks side by side
const TABS: [(&str, &str); 6] = [("Shortcuts", "\u{E765}"), ("Saving", "\u{E8B7}"), ("Video", "\u{E714}"), ("Sound", "\u{E767}"), ("Look", "\u{E790}"), ("System", "\u{E713}")];
// the page, in the design's units: the edges, where the cards start, the space between them, the whole height
const SIDE: f32 = 34.0;
const WIDE: f32 = 992.0;
const TOP: f32 = 106.0;
const GAP: f32 = 14.0;
const HIGH: f32 = 612.0;
const SLIDE: f32 = 0.18; // seconds a switch takes from one side to the other

enum Kind {
    Toggle,
    Choice(Vec<(Value, String)>),
    Slider,
    Hotkey { optional: bool },
    Folder,
    Button(&'static str, fn(&mut App)),
}

struct Row {
    tab: usize,
    key: &'static str,
    label: String,
    kind: Kind,
    icon: &'static str,
    sub: String, // what it's about, under its name
}

/// The changes in this version; None while they load.
type News = Option<Result<Vec<String>, String>>;

struct Slide {
    key: &'static str,
    from: f32, // 0: off, 1: on
    start: Instant,
    _fine: win::FineTimer,
}

pub struct Panel {
    pub win: Win,
    cfg: Cfg,
    rows: Vec<Row>,
    sel: usize,
    dirty: bool,
    note: Option<(String, Instant)>,
    tab_hover: Option<usize>,
    capturing: Option<(&'static str, Box<dyn Fn()>)>, // recording new keys for this one; call to stop
    meter: Option<Meter>,
    testing: bool,    // hearing yourself
    bar: f32,         // what the level bar shows (0 to 1)
    bar_at: Instant,  // when it last moved
    bar_n: u32,       // how many times it was drawn
    strip: Option<(Image, i32, i32)>, // Settings where the bar goes, without the bar
    fine: Option<win::FineTimer>,
    drag: Option<usize>, // the slider being dragged
    screen_hover: Option<usize>,
    slide: Option<Slide>, // the switch that is moving
    drawn: u32,
    folder: String, // looked up once per visit: asking an external drive on every redraw kept waking it
    autostart: bool,
    news: Option<News>,
    news_hover: Option<bool>, // Some(true): All updates
    // where things are, for the mouse
    rows_at: Vec<(usize, Box4)>,
    opts_at: Vec<(usize, usize, Box4)>, // a setting's choices
    opt_hover: Option<(usize, usize)>,
    list: Option<usize>, // the list of microphones is open; the line the mouse or the arrows are on
    list_at: Vec<(usize, Box4)>,
    field_at: Option<Box4>,
    tabs_at: Vec<Box4>,
    slider_at: Option<(usize, i32, i32, Box4)>, // its row, where 0% and 100% are
    screens_at: Vec<Box4>,
    looks_at: Vec<Box4>,
    look_hover: Option<usize>,
    news_at: [Box4; 3], // the page, All updates, Close
    base: Option<Rc<Image>>,
}

static MICS: Mutex<Vec<String>> = Mutex::new(vec![]);

/// Read the microphone list on its own thread (Windows can take a moment).
pub fn read_mics(post: &Post) {
    let post = post.clone();
    std::thread::spawn(move || {
        let names = audio::microphone_names();
        let mut m = MICS.lock().unwrap();
        if !names.is_empty() && *m != names {
            *m = names;
            post.run(|a| {
                a.with_ov(|o, _| {
                    if let Some(p) = &mut o.panel {
                        p.rows = rows(&p.cfg);
                        p.dirty = true;
                    }
                })
            });
        }
    });
}

fn rows(c: &Cfg) -> Vec<Row> {
    let mut out: Vec<Row> = vec![];
    let mut add = |tab: usize, key: &'static str, icon: &'static str, label: &str, kind: Kind, sub: &str| out.push(Row { tab, key, label: label.into(), kind, icon, sub: sub.into() });
    let pick = |v: &[(i64, &str)]| Kind::Choice(v.iter().map(|(v, l)| (json!(v), l.to_string())).collect());
    let quick = say_length(c.i("quick_clip_seconds")).replace("1 minute", "minute");
    add(0, "menu_hotkey", "\u{E765}", "Open the Echo menu", Kind::Hotkey { optional: false }, "Works in games too");
    add(0, "quick_clip_hotkey", "\u{E714}", &format!("Save the last {quick}"), Kind::Hotkey { optional: true }, "Without opening the menu");
    add(0, "screenshot_hotkey", "\u{E722}", "Take a screenshot", Kind::Hotkey { optional: true }, "Without opening the menu");
    add(1, "videos_folder", "\u{E838}", "Save captures to", Kind::Folder, "");
    add(1, "per_game_folders", "\u{E8B7}", "A folder for each game", Kind::Toggle, "Named after the game. If there is one already, Echo adds to it.");
    let modes = vec![(json!("games"), "Only while gaming".into()), (json!("always"), "Always".into())];
    add(1, "capture_mode", "\u{E7FC}", "Capture in the background", Kind::Choice(modes), "Always, or only while a game is in front");
    add(1, "buffer_minutes", "\u{E81C}", "Keep in the background", pick(&[(5, "5 min"), (10, "10 min"), (15, "15 min"), (30, "30 min")]), "");
    add(2, "quality", "\u{E9E9}", "Video quality", pick(&QUALITY.map(|q| (q.0, q.1))), "");
    let mut full = c.clone();
    full.set("resolution", 0);
    let (_, (sw, sh)) = recording_size(&full);
    let mut sizes: Vec<(Value, String)> = [480, 720, 1080, 1440].iter().filter(|r| **r < sh).map(|r| (json!(r), format!("{r}p"))).collect();
    let whole = resolution_name(sw, sh);
    sizes.push((json!(0), if whole.chars().count() > 5 { "Full".into() } else { whole }));
    add(2, "resolution", "\u{E740}", "Resolution", Kind::Choice(sizes), "");
    add(2, "fps", "\u{EC4A}", "Frame rate", pick(&[(30, "30 fps"), (60, "60 fps")]), "60 is smoother, 30 makes smaller files");
    let screens = (0..win::screens().len().max(1)).map(|i| (json!(i), format!("Screen {}", i + 1))).collect();
    add(2, "monitor", "\u{E7F4}", "Screen to record", Kind::Choice(screens), "");
    add(2, "unfreeze_games", "\u{E9A6}", "Record full-screen OpenGL games", Kind::Toggle, "Makes their window 1 pixel shorter");
    add(3, "record_audio", "\u{E7FC}", "Record game sound", Kind::Toggle, "Everything you hear, friends included");
    add(3, "record_mic", "\u{E720}", "Record my microphone", Kind::Toggle, "Your own voice");
    let mut mics = MICS.lock().unwrap().clone();
    let cur = c.s("mic_device").to_string();
    if !cur.is_empty() && !mics.contains(&cur) {
        mics.push(cur); // not read yet (or unplugged): still show the one you picked
    }
    let mics = std::iter::once((json!(""), "Windows default".to_string())).chain(mics.into_iter().map(|n| (json!(n), n))).collect();
    add(3, "mic_device", "\u{E720}", "Microphone", Kind::Choice(mics), "");
    add(3, "mic_volume", "\u{E767}", "Microphone volume", Kind::Slider, "");
    add(3, "mic_test", "\u{E7F6}", "Test your mic", Kind::Button("Start", |a| a.with_ov(|o, _| o.toggle_mic_test())), "Hear how you'll sound in clips");
    add(3, "separate_voice", "\u{E8D6}", "Keep my voice separate", Kind::Toggle, "Change or mute it later in Edit");
    let styles = THEMES.iter().map(|t| (json!(t.key), t.name.to_string())).collect();
    add(4, "menu_style", "\u{E790}", "Menu style", Kind::Choice(styles), "");
    add(5, "autostart", "\u{E7E8}", "Start Echo with Windows", Kind::Toggle, "Starts quietly when you sign in");
    add(5, "check_updates", "\u{E895}", "Check for updates daily", Kind::Toggle, "Echo shows a notice, you decide");
    add(5, "update_now", "\u{E896}", "Check for updates", Kind::Button("Check now", App::check_updates), "Look for a newer Echo now");
    add(5, "whats_new", "\u{E946}", "What's new", Kind::Button("Show", App::whats_new), "What changed in your version");
    add(5, "report_bug", "\u{EBE8}", "Report a bug", Kind::Button("Report", |a| a.open_link(&bug_url())), "Opens GitHub, needs a free account");
    add(5, "save_report", "\u{E9F9}", "Save a report", Kind::Button("Save", App::save_report), "Your PC parts, settings and logs in one file");
    out
}

/// Windows' folder picker. Blocks, so it runs on its own thread.
pub fn choose_folder(owner: isize, title: &str, start: &str) -> windows::core::Result<Option<String>> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::*;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let r = (|| {
            let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            d.SetOptions(d.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
            d.SetTitle(&HSTRING::from(title))?;
            if let Ok(i) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(start), None) {
                let _ = d.SetFolder(&i);
            }
            if d.Show(Some(HWND(owner as _))).is_err() {
                return Ok(None); // cancelled
            }
            let p = d.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as _));
            Ok(Some(s))
        })();
        CoUninitialize();
        r
    }
}

impl Panel {
    fn value(&self, r: &Row) -> Value {
        match r.key {
            "videos_folder" => json!(self.folder),
            "autostart" => json!(self.autostart),
            k => self.cfg.0.get(k).cloned().unwrap_or(Value::Null),
        }
    }
    /// How far a switch is: 0 off, 1 on, in between while it moves.
    fn switch(&self, r: &Row) -> f32 {
        let to = (self.value(r) == true) as i32 as f32;
        match &self.slide {
            Some(m) if m.key == r.key => {
                let k = (m.start.elapsed().as_secs_f32() / SLIDE).min(1.0);
                m.from + (to - m.from) * (1.0 - (1.0 - k).powi(3)) // quick at first, soft landing
            }
            _ => to,
        }
    }
    /// Where the microphone's slider is. (100% is twice as loud as the mic itself, so quiet mics can be helped too.)
    fn percent(&self) -> i64 {
        (self.cfg.f("mic_volume") * 50.0).round().clamp(0.0, 100.0) as i64
    }
    /// The line under a setting's name.
    fn sub(&self, r: &Row) -> String {
        let c = &self.cfg;
        let gb = |sec: i64| (bitrate_cap(c) * sec) as f64 / 8.0 / 1000.0;
        match r.key {
            "videos_folder" => self.folder.clone(),
            "buffer_minutes" => format!("Uses up to about {:.1} GB of temporary space", gb(c.i("buffer_minutes") * 60)),
            "quality" => format!("Up to about {:.1} GB for 10 minutes", gb(600)),
            "resolution" => {
                let ((w, h), full) = recording_size(c);
                if (w, h) == full { format!("Your whole screen, {w}×{h}") } else { format!("Your screen, shrunk to {w}×{h}") }
            }
            _ => r.sub.clone(),
        }
    }
    fn tab(&self) -> usize {
        self.rows[self.sel].tab
    }
    /// The picked option, if the setting has one of them.
    fn picked(&self, r: &Row) -> Option<usize> {
        let v = self.value(r);
        if let Kind::Choice(o) = &r.kind { o.iter().position(|o| o.0 == v) } else { None }
    }
}

fn gain_of(percent: i64) -> Value {
    json!(percent as f64 / 50.0)
}

impl Overlay {
    fn toggle_mic_test(&mut self) {
        let Some(p) = &mut self.panel else { return };
        p.testing = !p.testing;
        if let Some(m) = &p.meter {
            m.hear(p.testing);
        }
        p.dirty = true;
    }

    fn slide_to(&mut self, x: i32) {
        let Some(p) = &self.panel else { return };
        let Some((r, x0, x1, _)) = p.slider_at else { return };
        let to = (((x - x0) as f64 / (x1 - x0).max(1) as f64).clamp(0.0, 1.0) * 100.0).round() as i64;
        if to != p.percent() {
            self.set_value(r, gain_of(to));
        }
    }

    fn ps(&self, v: f32) -> i32 {
        (v * self.s) as i32
    }

    pub fn listening(&self) -> bool {
        self.panel.as_ref().is_some_and(|p| p.capturing.is_some())
    }

    pub fn enter_settings(&mut self, a: &mut App) {
        self.drop_shelf(a);
        self.mode = Mode::Settings;
        let mut cfg = a.cfg.clone();
        for (k, v) in &a.pending {
            cfg.set(k, v.clone()); // changes waiting for a recording to end
        }
        let folder = videos_folder(&cfg).display().to_string();
        let win = Layer::new(false, true);
        win.own(&self.win);
        self.panel = Some(Panel {
            win: win.clone(),
            rows: rows(&cfg),
            cfg,
            sel: 0,
            dirty: false,
            note: None,
            tab_hover: None,
            capturing: None,
            meter: None,
            testing: false,
            bar: 0.0,
            bar_at: Instant::now(),
            bar_n: 0,
            strip: None,
            fine: None,
            drag: None,
            screen_hover: None,
            slide: None,
            drawn: 0,
            folder,
            autostart: autostart_on(),
            news: None,
            news_hover: None,
            rows_at: vec![],
            opts_at: vec![],
            opt_hover: None,
            list: None,
            list_at: vec![],
            field_at: None,
            tabs_at: vec![],
            slider_at: None,
            screens_at: vec![],
            looks_at: vec![],
            look_hover: None,
            news_at: Default::default(),
            base: None,
        });
        read_mics(&a.post);
        let im = self.render_panel(a);
        let x = (self.w - im.w) / 2;
        let y = ((self.sh - im.h) / 2).min(self.sh - self.ps(84.0) - im.h).max(self.ps(12.0));
        win.draw(&im, x, y, 0.0); // (it shows itself once the shape is up)
        let Some(base) = self.panel.as_ref().and_then(|p| p.base.clone()) else { return };
        match &mut self.rise {
            Some(r) => {
                r.repaint(&win, &base);
                r.turn(true); // it was still going down
            }
            None => {
                self.rise = Some(Rise::new(&win, &base, &self.win, &self.bg, self.y0, self.s, true));
                // (when the menu itself is still coming up: after that)
                let wait = 210u64.saturating_sub(self.opened.elapsed().as_millis() as u64).max(1);
                a.after_ov(self.id, wait, Overlay::rise_step);
            }
        }
        self.veil_plan = Some((0, 140));
        self.dirty = true;
    }

    fn rise_step(&mut self, a: &mut App) {
        let t = Instant::now();
        let Some(r) = &mut self.rise else { return };
        if r.step() {
            if let Some(p) = self.panel.as_ref().filter(|_| r.up) {
                p.win.place(p.win.x.get(), p.win.y.get(), 255.0); // the same picture, so nobody sees the change
            }
            self.last_rise = std::mem::take(&mut r.steps);
            self.rise = None;
            return;
        }
        a.next_step(self.id, t, 4.0, Overlay::rise_step);
    }

    pub fn flush_panel(&mut self, a: &mut App) {
        if self.panel.as_mut().is_some_and(|p| std::mem::take(&mut p.dirty)) {
            let im = self.render_panel(a);
            if let Some(p) = &self.panel {
                p.win.redraw(&im);
                if let (Some(r), Some(b)) = (&mut self.rise, &p.base) {
                    r.repaint(&p.win, b);
                }
            }
        }
    }

    /// Settings are open and something is about to replace Echo: keep what was changed.
    pub fn keep_settings(&mut self, a: &App) {
        if let Some(p) = self.panel.as_ref().filter(|p| p.cfg != a.cfg) {
            p.cfg.save();
        }
    }

    /// `sink`: back down into the menu; otherwise the menu goes too, and it fades away with it.
    pub fn leave_settings(&mut self, a: &mut App, sink: bool) {
        let Some(p) = self.panel.take() else { return };
        if let Some((_, stop)) = &p.capturing {
            stop();
            KEYS_PAUSED.store(false, SeqCst);
        }
        let w = p.win.clone();
        if self.modal {
            w.destroy(); // (the folder picker is open over it)
            self.rise = None;
        } else if !sink {
            let w = self.rise.take().map(|r| r.win.clone()).unwrap_or(w);
            a.animate(&w.clone(), (w.x.get(), w.y.get() + self.ps(20.0), 0), 140, Some(Box::new(move |_| w.destroy())));
        } else if let Some(r) = &mut self.rise {
            r.turn(false); // it was still coming up
        } else if let Some(b) = &p.base {
            self.rise = Some(Rise::new(&w, b, &self.win, &self.bg, self.y0, self.s, false));
            self.sinking = Some(w);
            a.after_ov(self.id, 1, |o, a| {
                o.rise_step(a);
                if let Some(w) = o.sinking.take() {
                    w.destroy(); // (only now: the shape shows the same in its place)
                }
            });
        }
        let new = p.cfg;
        let changed: Vec<&String> = new.0.iter().filter(|(k, v)| a.cfg.0.get(*k) != Some(v)).map(|c| c.0).collect();
        if changed.is_empty() {
            if !a.pending.is_empty() {
                a.pending.clear(); // changed back to what's in use
                new.save();
            }
            return;
        }
        info!("settings changed: {changed:?}");
        new.save();
        let (video, other): (Vec<_>, Vec<_>) = changed.into_iter().partition(|k| RESTART.contains(&k.as_str()));
        let recording = a.rec.rec_start().is_some();
        if video.is_empty() || recording || a.busy_saving() {
            // Video settings can't change mid-recording, or while a clip is still being copied out of the buffer
            // (starting the capture again would wipe it): they start the moment it's saved.
            let mut c = a.cfg.clone();
            for k in other {
                c.set(k, new.0[k].clone());
            }
            let waiting: Vec<(String, Value)> = video.iter().map(|k| (k.to_string(), new.0[*k].clone())).collect();
            if recording && !waiting.is_empty() && waiting != a.pending {
                a.toast("Settings saved", "Video changes start after your recording", Look::icon(icon::RECORD).color(RED).ms(4000));
            }
            a.pending = waiting;
            a.set_cfg(c);
            a.register_hotkeys();
        } else {
            a.pending.clear();
            a.reload();
        }
    }

    fn set_value(&mut self, r: usize, v: Value) {
        let Some(p) = &mut self.panel else { return };
        let key = p.rows[r].key;
        p.dirty = true;
        let from = matches!(p.rows[r].kind, Kind::Toggle).then(|| p.switch(&p.rows[r]));
        self.store(key, v);
        if let (Some(p), Some(from)) = (&mut self.panel, from) {
            p.slide = Some(Slide { key, from, start: Instant::now(), _fine: win::FineTimer::new() });
        }
    }

    fn store(&mut self, key: &'static str, v: Value) {
        let Some(p) = &mut self.panel else { return };
        match key {
            "videos_folder" => {
                p.folder = v.as_str().unwrap_or("").into();
                reg_set(&reg_key(), "VideosFolder", Some(&p.folder));
                p.cfg.set("save_folder", "");
            }
            "autostart" => {
                set_autostart(v == true);
                p.autostart = autostart_on();
            }
            _ => {
                if key == "quality" {
                    if let Some(q) = QUALITY.iter().find(|q| json!(q.0) == v) {
                        p.cfg.set("max_bitrate_mbps", q.2);
                    }
                }
                if key == "unfreeze_games" {
                    // a fresh start: Echo asks again for each game
                    p.cfg.set("opengl_on", json!([]));
                    p.cfg.set("opengl_off", json!([]));
                }
                p.cfg.set(key, v);
                if key == "mic_volume" {
                    audio::set_mic_gain(p.cfg.f(key) as f32); // heard straight away
                }
                if key == "monitor" {
                    p.rows = rows(&p.cfg); // (the sizes to choose from are that screen's)
                    if p.rows.iter().find(|r| r.key == "resolution").is_some_and(|r| p.picked(r).is_none()) {
                        p.cfg.set("resolution", 0);
                    }
                }
                if key == "menu_style" {
                    set_theme(p.cfg.s("menu_style")); // show the new style straight away, everywhere at once
                    p.base = None;
                    self.restyle();
                }
            }
        }
    }

    /// Left / right on a setting; `wrap`: Enter goes round.
    fn change(&mut self, r: usize, step: isize, wrap: bool) {
        let Some(p) = &self.panel else { return };
        let row = &p.rows[r];
        let v = match &row.kind {
            Kind::Toggle => json!(p.value(row) != true),
            Kind::Choice(o) => {
                let i = p.picked(row);
                let j = match i {
                    None => 0,
                    Some(i) if wrap => (i + 1) % o.len(),
                    Some(i) => i.saturating_add_signed(step).min(o.len() - 1),
                };
                if i == Some(j) {
                    return;
                }
                o[j].0.clone()
            }
            Kind::Slider if !wrap => {
                let now = p.percent();
                let to = (now + 5 * step as i64).clamp(0, 100);
                if to == now {
                    return;
                }
                gain_of(to)
            }
            _ => return,
        };
        self.set_value(r, v);
    }

    fn activate(&mut self, a: &mut App) {
        let Some(p) = &self.panel else { return };
        let r = p.sel;
        match &p.rows[r].kind {
            Kind::Choice(_) if p.rows[r].key == "mic_device" => self.open_list(),
            Kind::Toggle | Kind::Choice(_) => self.change(r, 1, true),
            Kind::Slider => {}
            Kind::Folder => self.pick_folder(a, r),
            Kind::Hotkey { .. } => self.capture_keys(a),
            Kind::Button(_, f) => {
                let f = *f;
                a.after(0, f); // (some of them close or change this menu)
            }
        }
    }

    fn open_list(&mut self) {
        let Some(p) = &mut self.panel else { return };
        let Some(r) = p.rows.iter().position(|r| r.key == "mic_device") else { return };
        (p.sel, p.list, p.dirty) = (r, Some(p.picked(&p.rows[r]).unwrap_or(0)), true);
    }
    /// Close the list of microphones; with `pick`, use that one.
    fn close_list(&mut self, pick: Option<usize>) {
        let Some(p) = &mut self.panel else { return };
        (p.list, p.dirty) = (None, true);
        let r = p.sel;
        if let (Some(k), Kind::Choice(o)) = (pick, &p.rows[r].kind) {
            if let Some(v) = o.get(k).map(|o| o.0.clone()).filter(|v| *v != p.value(&p.rows[r])) {
                self.set_value(r, v);
            }
        }
    }

    fn pick_folder(&mut self, a: &mut App, r: usize) {
        let Some(p) = self.panel.as_ref().filter(|_| !self.modal) else { return };
        self.modal = true;
        self.rise = None;
        p.win.place(p.win.x.get(), p.win.y.get(), 0.0);
        let (owner, title, start, id, post) = (self.win.hwnd, p.rows[r].label.clone(), p.folder.clone(), self.id, a.post.clone());
        std::thread::spawn(move || {
            let got = choose_folder(owner, &title, &start).unwrap_or_else(|e| {
                error!("folder picker failed: {e}");
                None
            });
            post.run(move |a| {
                a.with_ov(|o, a| {
                    if o.id == id {
                        o.folder_picked(a, r, got);
                    }
                })
            });
        });
    }

    fn folder_picked(&mut self, a: &mut App, r: usize, got: Option<String>) {
        self.modal = false;
        let Some(p) = &mut self.panel else { return };
        p.win.place(p.win.x.get(), p.win.y.get(), 255.0);
        p.dirty = true;
        self.refocus();
        if let Some(f) = got {
            match std::fs::create_dir_all(Path::new(&f)) {
                Ok(()) => self.set_value(r, json!(f)),
                Err(e) => self.say(a, &format!("Can't use that folder: {e}")),
            }
        }
    }

    fn capture_keys(&mut self, a: &mut App) {
        let Some(p) = &mut self.panel else { return };
        KEYS_PAUSED.store(true, SeqCst);
        let (id, post) = (self.id, a.post.clone());
        let stop = win::listen_keys(move |keys| {
            post.run(move |a| {
                a.after(300, |_| KEYS_PAUSED.store(false, SeqCst));
                a.with_ov(|o, a| {
                    if o.id == id {
                        o.keys_captured(a, &keys);
                    }
                });
            });
        });
        p.capturing = Some((p.rows[p.sel].key, Box::new(stop)));
        p.dirty = true;
    }

    fn keys_captured(&mut self, a: &mut App, keys: &str) {
        let Some(p) = &mut self.panel else { return };
        let Some((key, _)) = p.capturing.take() else { return };
        p.dirty = true;
        let Some(r) = p.rows.iter().position(|r| r.key == key) else { return };
        let optional = matches!(p.rows[r].kind, Kind::Hotkey { optional: true });
        let parts: Vec<&str> = keys.split('+').collect();
        let last = *parts.last().unwrap_or(&"");
        let is_mod = |k: &str| ["ctrl", "alt", "shift", "windows"].contains(&k);
        let mods: Vec<&str> = parts.iter().copied().filter(|p| is_mod(p)).collect();
        let fkey = last.len() > 1 && last.starts_with('f') && last[1..].parse::<u32>().is_ok();
        match keys {
            "" | "esc" => {}
            "delete" | "backspace" if optional => self.set_value(r, json!("")),
            "delete" | "backspace" => self.say(a, "This shortcut can't be turned off. Pick new keys instead."),
            _ if is_mod(last) => self.say(a, "Add a letter, number or F key to that."),
            _ if mods.is_empty() && !fkey => self.say(a, &format!("Add Ctrl, Alt or Shift: “{keys}” alone would trigger while you type.")),
            // Shift+A is just a capital A: it would fire every time you type one
            _ if mods == ["shift"] && last.chars().count() == 1 => self.say(a, &format!("Shift alone isn't enough: “{keys}” is what you type for a capital. Add Ctrl or Alt.")),
            _ if win::parse_keys(keys).is_none() => self.say(a, "Windows can't use those keys as a shortcut. Pick other keys."),
            _ if HOTKEYS.iter().any(|k| *k != key && same_hotkey(p.cfg.s(k), keys)) => self.say(a, "Another Echo shortcut already uses those keys."),
            _ if key != "menu_hotkey" && same_hotkey(a.menu_stand_in(), keys) => self.say(a, "The menu is using those keys for now. Pick other keys."),
            _ => self.set_value(r, json!(keys)),
        }
    }

    /// A short message at the bottom of Settings (instead of a pop-up).
    fn say(&mut self, a: &mut App, text: &str) {
        if let Some(p) = &mut self.panel {
            p.note = Some((text.into(), Instant::now() + Duration::from_secs(4)));
            p.dirty = true;
            a.after_ov(self.id, 4050, |o, _| {
                if let Some(p) = &mut o.panel {
                    p.dirty = true;
                }
            });
        }
    }

    // -- What's new: a page in the middle of Settings -----------------------------------------
    pub fn news_open(&self) -> bool {
        self.panel.as_ref().is_some_and(|p| p.news.is_some())
    }
    pub fn show_news(&mut self, n: News) {
        if let Some(p) = self.panel.as_mut().filter(|p| p.capturing.is_none()) {
            p.news = Some(n);
            p.dirty = true;
        }
    }
    fn close_news(&mut self) {
        if let Some(p) = &mut self.panel {
            (p.news, p.news_hover, p.dirty) = (None, None, true);
            p.win.hand(false);
        }
    }

    // -- input ------------------------------------------------------------------------------------
    #[allow(clippy::too_many_arguments)]
    pub fn panel_key(&mut self, a: &mut App, dx: isize, dy: i32, tab: isize, enter: bool, back: bool, delete: bool) {
        if self.news_open() {
            if enter || back {
                self.close_news();
            }
            return;
        }
        let Some(p) = &mut self.panel else { return };
        if let Some(k) = p.list {
            let most = if let Kind::Choice(o) = &p.rows[p.sel].kind { o.len() - 1 } else { 0 };
            if dy != 0 {
                (p.list, p.dirty) = (Some(k.saturating_add_signed(dy as isize).min(most)), true);
            } else if enter {
                self.close_list(Some(k));
            } else {
                self.close_list(None);
            }
            return;
        }
        if p.tab() == LOOK && (dx != 0 || dy != 0 || enter) {
            // the arrows move a ring around the looks, Enter picks (so passing through changes nothing)
            let at = p.look_hover.or(index(p.cfg.s("menu_style"))).unwrap_or(0);
            let to = at as i32 + dx as i32 + dy * ACROSS as i32;
            if enter {
                let r = p.sel;
                return self.set_value(r, json!(THEMES[at].key));
            }
            if (0..THEMES.len() as i32).contains(&to) {
                (p.look_hover, p.dirty) = (Some(to as usize), true);
                return;
            }
            if dy == 0 {
                return;
            }
        }
        if dy != 0 {
            p.look_hover = None;
            p.sel = p.sel.saturating_add_signed(dy as isize).min(p.rows.len() - 1);
            p.dirty = true;
        } else if tab != 0 {
            let t = (p.tab() + TABS.len()).wrapping_add_signed(tab) % TABS.len();
            self.go_tab(t);
        } else if dx != 0 {
            let r = p.sel;
            if matches!(p.rows[r].kind, Kind::Hotkey { .. } | Kind::Button(..) | Kind::Folder) {
                // nothing to change with the arrows: go to the card beside it
                let to = r.saturating_add_signed(dx).min(p.rows.len() - 1);
                if p.rows[to].tab == p.rows[r].tab {
                    (p.sel, p.dirty) = (to, true);
                }
                return;
            }
            self.change(r, dx, false);
        } else if enter {
            self.activate(a);
        } else if back {
            self.leave_settings(a, true);
            self.back_from_settings(a);
        } else if delete && matches!(p.rows[p.sel].kind, Kind::Hotkey { optional: true }) {
            let r = p.sel;
            self.set_value(r, json!(""));
        }
    }

    fn go_tab(&mut self, t: usize) {
        if let Some(p) = &mut self.panel {
            p.sel = p.rows.iter().position(|r| r.tab == t).unwrap_or(0);
            (p.look_hover, p.opt_hover, p.list) = (None, None, None);
            p.dirty = true;
        }
    }

    pub fn panel_event(&mut self, a: &mut App, e: Ev) {
        if let Ev::Down(..) = e {
            a.after_ov(self.id, 15, |o, _| o.refocus());
        }
        let Some(p) = &mut self.panel else { return };
        if p.news.is_some() {
            let [page, all, close] = p.news_at;
            let at = |x, y| if in_box(all, x, y) { Some(true) } else { in_box(close, x, y).then_some(false) };
            match e {
                Ev::Down(x, y) => match at(x, y) {
                    Some(true) => {
                        a.after(0, |a| a.open_link(RELEASES_PAGE));
                    }
                    Some(false) => self.close_news(),
                    None if !in_box(page, x, y) => self.close_news(), // a click beside it
                    None => {}
                },
                Ev::Move(..) | Ev::Leave => {
                    let h = if let Ev::Move(x, y, _) = e { at(x, y) } else { None };
                    if h != p.news_hover {
                        p.news_hover = h;
                        p.win.hand(h.is_some());
                        p.dirty = true;
                    }
                }
                _ => {}
            }
            return;
        }
        let (tab_at, row_at) = (
            |p: &Panel, x, y| p.tabs_at.iter().position(|b| in_box(*b, x, y)),
            |p: &Panel, x, y| p.rows_at.iter().find(|r| in_box(r.1, x, y)).map(|r| r.0),
        );
        if p.capturing.is_some() {
            return;
        }
        if let Some(hot) = p.list {
            let at = |p: &Panel, x, y| p.list_at.iter().find(|l| in_box(l.1, x, y)).map(|l| l.0);
            match e {
                Ev::Move(x, y, _) => {
                    if let Some(k) = at(p, x, y).filter(|k| *k != hot) {
                        (p.list, p.dirty) = (Some(k), true);
                    }
                }
                Ev::Down(x, y) => {
                    let k = at(p, x, y);
                    self.close_list(k); // (a click beside it only closes it)
                }
                Ev::Wheel(d) => self.panel_key(a, 0, if d < 0 { 1 } else { -1 }, 0, false, false, false),
                _ => {}
            }
            return;
        }
        match e {
            Ev::Wheel(d) => {
                p.sel = p.sel.saturating_add_signed(if d < 0 { 1 } else { -1 }).min(p.rows.len() - 1);
                p.dirty = true;
            }
            Ev::Leave => {
                p.dirty |= p.tab_hover.take().is_some() | p.screen_hover.take().is_some() | p.look_hover.take().is_some() | p.opt_hover.take().is_some();
            }
            Ev::Up => p.drag = None,
            Ev::Move(x, _, true) if p.drag.is_some() => self.slide_to(x),
            Ev::Move(x, y, _) => {
                p.drag = None;
                let m = p.screens_at.iter().position(|b| in_box(*b, x, y));
                p.dirty |= m != p.screen_hover;
                p.screen_hover = m;
                let l = p.looks_at.iter().position(|b| in_box(*b, x, y));
                p.dirty |= l != p.look_hover;
                p.look_hover = l;
                let o = p.opts_at.iter().find(|o| in_box(o.2, x, y)).map(|o| (o.0, o.1));
                p.dirty |= o != p.opt_hover;
                p.opt_hover = o;
                let t = tab_at(p, x, y);
                p.dirty |= t != p.tab_hover;
                p.tab_hover = t;
                if let Some(i) = row_at(p, x, y).filter(|i| *i != p.sel) {
                    p.sel = i;
                    p.dirty = true;
                }
            }
            Ev::Down(x, y) => {
                if let Some(t) = tab_at(p, x, y) {
                    return self.go_tab(t);
                }
                if let Some((r, ..)) = p.slider_at.filter(|s| in_box(s.3, x, y)) {
                    (p.sel, p.drag, p.dirty) = (r, Some(r), true);
                    return self.slide_to(x);
                }
                if let Some(i) = p.looks_at.iter().position(|b| in_box(*b, x, y)) {
                    let r = p.sel;
                    if p.cfg.s("menu_style") != THEMES[i].key {
                        self.set_value(r, json!(THEMES[i].key));
                    }
                    return;
                }
                if let Some(i) = p.screens_at.iter().position(|b| in_box(*b, x, y)) {
                    let Some(r) = p.rows.iter().position(|r| r.key == "monitor") else { return };
                    (p.sel, p.dirty) = (r, true);
                    if p.cfg.i("monitor") != i as i64 {
                        self.set_value(r, json!(i));
                    }
                    return;
                }
                if let Some((r, k, _)) = p.opts_at.iter().find(|v| in_box(v.2, x, y)).copied() {
                    (p.sel, p.dirty) = (r, true);
                    let Kind::Choice(o) = &p.rows[r].kind else { return };
                    let v = o[k].0.clone();
                    if v != p.value(&p.rows[r]) {
                        self.set_value(r, v);
                    }
                    return;
                }
                if let Some(i) = row_at(p, x, y) {
                    p.sel = i;
                    p.dirty = true;
                    if !matches!(p.rows[i].kind, Kind::Choice(_) | Kind::Slider) || p.rows[i].key == "mic_device" {
                        self.activate(a); // (clicking the name of a setting with choices only selects it)
                    }
                }
            }
            _ => {}
        }
    }

    // -- look ---------------------------------------------------------------------------------------
    fn render_panel(&mut self, a: &mut App) -> Image {
        let s = self.s;
        let px = |v: f32| (v * s) as i32;
        self.run_meter(a);
        let id = self.id;
        let Some(p) = &mut self.panel else { return Image::new(1, 1, [0; 4]) };
        p.drawn = p.drawn.wrapping_add(1);
        if p.slide.as_ref().is_some_and(|m| m.start.elapsed().as_secs_f32() >= SLIDE) {
            p.slide = None; // it has arrived
        }
        if p.slide.is_some() {
            a.after_ov(id, 7, |o, _| {
                if let Some(p) = &mut o.panel {
                    p.dirty = true;
                }
            });
        }
        let cur = p.tab();
        let (w, h) = (px(SIDE * 2.0 + WIDE), px(HIGH));
        // a solid rounded panel (no outline)
        let base = p.base.get_or_insert_with(|| {
            let sh = t().shade;
            tinted_panel(w, h, 26.0 * s, [sh[0], sh[1], sh[2], 255])
        });
        let mut im = (**base).clone();
        // the tabs, in one long capsule on top
        let (tf, icf) = (font(Semibold, 16.0 * s), font(Icons, 17.0 * s));
        let (tab_h, edge, ty) = (px(44.0), px(5.0), px(29.0));
        let widths: Vec<i32> = TABS.iter().map(|(n, _)| tf.len(n) as i32 + px(68.0)).collect();
        let all = widths.iter().sum::<i32>() + (TABS.len() as i32 - 1) * px(4.0);
        let mut tx = (w - all) / 2;
        im.paste(&rrect(all + 2 * edge, tab_h + 2 * edge, tab_h as f32 / 2.0 + edge as f32, fg(13), None, 0.0), tx - edge, ty - edge);
        p.tabs_at.clear();
        for (i, (name, glyph)) in TABS.iter().enumerate() {
            let (on, tw) = (i == cur, widths[i]);
            let hov = p.tab_hover == Some(i) && !on;
            if on || hov {
                im.paste(&rrect(tw, tab_h, tab_h as f32 / 2.0, if on { acc(255) } else { fg(20) }, None, 0.0), tx, ty);
            }
            let (cy, c) = ((ty + tab_h / 2) as f32, if on { on_acc(255) } else { fg(if hov { 235 } else { 170 }) });
            icf.centered(&mut im, (tx + px(29.0)) as f32, cy, glyph, c);
            tf.draw(&mut im, (tx + px(48.0)) as f32, cy, name, c, A::Lm);
            p.tabs_at.push((tx, ty, tx + tw, ty + tab_h));
            tx += tw + px(4.0);
        }
        p.screens_at.clear();
        p.looks_at.clear();
        let mut pen = Pen { p, im: &mut im, s, at: Places::default() };
        let mut place = None; // for the screens or the level bar
        match cur {
            0 => pen.shortcuts(),
            1 => pen.saving(),
            VIDEO => place = Some(pen.video()),
            SOUND => place = Some(pen.sound()),
            LOOK => {}
            _ => pen.system(),
        }
        pen.foot();
        let at = pen.at;
        (p.rows_at, p.opts_at, p.slider_at, p.field_at) = (at.rows, at.opts, at.slider, at.field);
        p.strip = None;
        match (cur, place) {
            (VIDEO, Some(b)) => draw_screens(p, &mut im, s, b),
            (SOUND, Some(b)) => {
                let mut part = Image::new(b.2 - b.0, b.3 - b.1, [0; 4]);
                part.paste(&im, -b.0, -b.1);
                let mut with = part.clone();
                draw_level(p, &mut with, s);
                im.paste(&with, b.0, b.1);
                p.strip = Some((part, b.0, b.1));
            }
            (LOOK, _) => draw_looks(p, &mut im, s, (px(SIDE), px(TOP + 2.0), px(SIDE + WIDE), px(HIGH - 54.0))),
            _ => {}
        }
        draw_list(p, &mut im, s, h);
        if p.list.is_some() {
            p.strip = None; // (the list lies over the level bar)
        }
        if p.news.is_some() {
            draw_news(p, &mut im, s, w, h);
        }
        im
    }

    /// The level meter runs only while the Sound page is open.
    fn run_meter(&mut self, a: &mut App) {
        let id = self.id;
        let Some(p) = &mut self.panel else { return };
        p.testing &= p.tab() == SOUND && p.news.is_none();
        let on = p.tab() == SOUND && p.news.is_none();
        let want = on.then(|| p.cfg.s("mic_device").to_string());
        if p.meter.as_ref().map(|m| &m.name) == want.as_ref() {
            return;
        }
        let was = p.meter.is_some();
        p.meter = want.map(|n| Meter::new(&n, p.testing));
        if p.meter.is_none() {
            (p.fine, p.bar) = (None, 0.0);
        } else if !was {
            (p.fine, p.bar_at) = (Some(win::FineTimer::new()), Instant::now());
            a.after_ov(id, 16, Overlay::tick_meter);
        }
    }

    /// 60 times a second: move the bar, and draw only that part of Settings again.
    fn tick_meter(&mut self, a: &mut App) {
        let (id, s) = (self.id, self.s);
        let Some(p) = self.panel.as_mut() else { return };
        let Some(m) = &p.meter else { return };
        let (level, hearing) = (m.level(), m.hearing());
        let dt = p.bar_at.elapsed().as_secs_f32().min(0.1);
        p.bar_at = Instant::now();
        // what a clip would get, on the scale ears use: 60 dB from end to end
        let want = if level < 0.0 { -1.0 } else { ((20.0 * (level * p.cfg.f("mic_volume") as f32).max(1e-6).log10() + 60.0) / 60.0).clamp(0.0, 1.0) };
        let was = p.bar;
        p.bar = if want < 0.0 { want } else {
            let slow = if want > was { 0.035 } else { 0.18 }; // up quickly, down gently
            let v = was.max(0.0) + (want - was.max(0.0)) * (1.0 - (-dt / slow).exp());
            if (v - want).abs() < 0.0005 { want } else { v }
        };
        if p.bar != was && !p.dirty {
            if let Some((part, x, y)) = &p.strip {
                let mut im = part.clone();
                draw_level(p, &mut im, s);
                p.win.patch(&im, *x, *y);
                p.bar_n = p.bar_n.wrapping_add(1);
            }
        }
        let broke = p.testing && !hearing;
        if broke {
            (p.testing, p.dirty) = (false, true);
        }
        a.after_ov(id, 16, Overlay::tick_meter);
        if broke {
            self.say(a, if level < 0.0 { "Can't open this mic. Pick another one, or check that Windows lets apps use it." } else { "Can't play sound on your speakers or headset right now." });
        }
    }

    #[cfg(not(feature = "ship"))]
    pub fn describe_panel(&self) -> Value {
        let Some(p) = &self.panel else { return Value::Null };
        json!({"win": p.win.hwnd, "sel": p.rows[p.sel].key, "tab": TABS[p.tab()].0, "cfg": p.cfg.0, "folder": p.folder, "autostart": p.autostart,
            "rows": p.rows_at.iter().map(|(i, b)| json!([p.rows[*i].key, b])).collect::<Vec<_>>(),
            "opts": p.opts_at.iter().map(|(i, k, b)| json!([p.rows[*i].key, k, b])).collect::<Vec<_>>(), "list": p.list, "list_at": p.list_at,
            "options": p.rows.iter().filter_map(|r| if let Kind::Choice(o) = &r.kind { Some((r.key.to_string(), json!(o))) } else { None }).collect::<serde_json::Map<_, _>>(),
            "tabs": p.tabs_at, "note": p.note.as_ref().map(|n| &n.0), "listening": p.capturing.is_some(), "news": p.news.as_ref().map(|n| format!("{n:?}")),
            "news_at": p.news_at, "level": p.meter.as_ref().map(|m| m.level()), "bar": p.bar, "bar_n": p.bar_n, "testing": p.testing, "hearing": p.meter.as_ref().map(|m| m.hearing()), "percent": p.percent(), "slider": p.slider_at, "screens": p.screens_at, "looks": p.looks_at, "look_hover": p.look_hover, "drawn": p.drawn, "sliding": p.slide.is_some(), "strip": p.strip.as_ref().map(|t| (t.1, t.2, t.0.w, t.0.h))})
    }
}

/// Where the clickable things are.
#[derive(Default)]
struct Places {
    rows: Vec<(usize, Box4)>,
    opts: Vec<(usize, usize, Box4)>, // setting, which of its choices
    slider: Option<(usize, i32, i32, Box4)>,
    field: Option<Box4>, // the microphone's name, its list opens under it
}

/// Draws one page of Settings. Sizes and places are given in the design's units, `s` turns them into pixels.
struct Pen<'a> {
    p: &'a Panel,
    im: &'a mut Image,
    s: f32,
    at: Places,
}

impl Pen<'_> {
    fn px(&self, v: f32) -> i32 {
        (v * self.s) as i32
    }
    fn of(&self, key: &str) -> usize {
        self.p.rows.iter().position(|r| r.key == key).unwrap_or(0)
    }
    fn box4(&self, x: f32, y: f32, w: f32, h: f32) -> Box4 {
        (self.px(x), self.px(y), self.px(x + w), self.px(y + h))
    }
    fn plate(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, fill: Rgba, line: Option<(Rgba, f32)>) {
        let b = self.box4(x, y, w, h);
        let (c, lw) = line.map(|l| (Some(l.0), line_w(self.s, l.1))).unwrap_or((None, 0.0));
        self.im.paste(&rrect(b.2 - b.0, b.3 - b.1, r * self.s, fill, c, lw), b.0, b.1);
    }
    fn text(&mut self, kind: crate::text::Kind, size: f32, x: f32, cy: f32, t: &str, c: Rgba, a: A) {
        font(kind, size * self.s).draw(self.im, x * self.s, cy * self.s, t, c, a);
    }
    fn mid(&mut self, kind: crate::text::Kind, size: f32, cx: f32, cy: f32, t: &str, c: Rgba) {
        font(kind, size * self.s).mid(self.im, cx * self.s, cy * self.s, t, c);
    }
    fn glyph(&mut self, size: f32, cx: f32, cy: f32, g: &str, c: Rgba) {
        font(Icons, size * self.s).centered(self.im, cx * self.s, cy * self.s, g, c);
    }

    /// A card; the selected setting's card has a bright edge.
    fn card(&mut self, i: Option<usize>, x: f32, y: f32, w: f32, h: f32) {
        let on = i == Some(self.p.sel);
        self.plate(x, y, w, h, 16.0, fg(if on { 22 } else { 13 }), Some(if on { (acc(225), 1.8) } else { (fg(28), 1.0) }));
        if let Some(i) = i {
            let b = self.box4(x, y, w, h);
            self.at.rows.push((i, b));
        }
    }
    fn round_icon(&mut self, i: usize, cx: f32, cy: f32, dia: f32, size: f32) {
        self.plate(cx - dia / 2.0, cy - dia / 2.0, dia, dia, dia / 2.0, fg(24), Some((fg(36), 1.0)));
        let g = self.p.rows[i].icon;
        self.glyph(size, cx, cy, g, fg(235));
    }
    /// Icon, name, and what it's about.
    fn head(&mut self, i: usize, x: f32, cy: f32, room: f32) {
        self.round_icon(i, x + 21.0, cy, 42.0, 18.0);
        let (sub, room) = (self.p.sub(&self.p.rows[i]), (room - 57.0) * self.s);
        let (nf, sf) = (font(Semibold, 17.0 * self.s), font(Regular, 14.0 * self.s));
        let name = nf.ellipsize(&self.p.rows[i].label, room);
        let sub = if self.p.rows[i].key == "videos_folder" { short_path(&sub, |t| sf.len(t) <= room) } else { sf.ellipsize(&sub, room) };
        self.text(Semibold, 17.0, x + 57.0, cy - 11.0, &name, fg(255), A::Lm);
        self.text(Regular, 14.0, x + 57.0, cy + 12.0, &sub, fg(150), A::Lm);
    }

    /// A flat card: the setting on the left, its switch or button on the right.
    fn bar(&mut self, i: usize, x: f32, y: f32, w: f32, h: f32) {
        self.card(Some(i), x, y, w, h);
        let (cy, right) = (y + h / 2.0, x + w - 20.0);
        let used = match self.p.rows[i].kind {
            Kind::Toggle => {
                self.switch(i, right, cy);
                if self.p.rows[i].key == "check_updates" { 54.0 + 10.0 + self.check_now(right - 64.0, cy) } else { 54.0 }
            }
            Kind::Folder => self.button("Change", right, cy, None),
            Kind::Button(t, _) => {
                let t = if self.p.testing && self.p.rows[i].key == "mic_test" { "Stop" } else { t };
                let wide = (self.p.rows[i].tab == TABS.len() - 1).then_some(88.0); // (the System page's are all as wide)
                self.button(t, right, cy, wide)
            }
            _ => 0.0,
        };
        self.head(i, x + 20.0, cy, w - 40.0 - used - 16.0);
    }
    /// A taller card: the setting on top, its choices under it.
    fn tile(&mut self, i: usize, x: f32, y: f32, w: f32, h: f32) {
        self.card(Some(i), x, y, w, h);
        let (a, b) = (y + h / 2.0 - 27.0, y + h / 2.0 + 33.0);
        self.head(i, x + 20.0, a, w - 40.0);
        self.choices(i, x + 20.0, b - 20.0, w - 40.0, 40.0);
    }

    /// The little button beside the switch for daily updates: a row of its own, on the other one's card.
    fn check_now(&mut self, right: f32, cy: f32) -> f32 {
        let (i, w) = (self.of("update_now"), 106.0);
        let Kind::Button(t, _) = self.p.rows[i].kind else { return 0.0 };
        self.button(t, right, cy, Some(w));
        if i == self.p.sel {
            self.plate(right - w, cy - 19.0, w, 38.0, 19.0, fg(14), Some((acc(225), 1.8)));
        }
        let b = self.box4(right - w - 4.0, cy - 23.0, w + 8.0, 46.0);
        self.at.rows.insert(0, (i, b)); // (looked at before the card under it)
        w
    }

    fn button(&mut self, t: &str, right: f32, cy: f32, wide: Option<f32>) -> f32 {
        let w = wide.unwrap_or_else(|| font(Semibold, 15.0 * self.s).len(t) / self.s + 40.0);
        self.plate(right - w, cy - 19.0, w, 38.0, 19.0, fg(18), Some((fg(66), 1.2)));
        self.mid(Semibold, 15.0, right - w / 2.0, cy, t, fg(255));
        w
    }

    fn switch(&mut self, i: usize, right: f32, cy: f32) {
        let part = self.p.switch(&self.p.rows[i]);
        let (w, h) = (self.px(54.0), self.px(30.0));
        let (right, cy, edge) = (self.px(right), self.px(cy), self.px(4.0));
        let k = h - 2 * edge;
        let kx = right - w + edge + ((w - k - 2 * edge) as f32 * part).round() as i32;
        // off and on, the one fading into the other
        let much = (part * 255.0) as u32;
        for (track, knob, a) in [(fg(38), fg(190), 255 - much), (acc(235), on_acc(255), much)] {
            self.im.paste_faded(&rrect(w, h, h as f32 / 2.0, track, None, 0.0), right - w, cy - h / 2, a);
            self.im.paste_faded(&disc(k, knob), kx, cy - k / 2, a);
        }
    }

    /// All the choices side by side, the picked one filled.
    fn choices(&mut self, i: usize, x: f32, y: f32, w: f32, h: f32) {
        let Kind::Choice(o) = &self.p.rows[i].kind else { return };
        self.plate(x, y, w, h, h / 2.0, fg(18), None);
        let (picked, each, edge) = (self.p.picked(&self.p.rows[i]), (w - 8.0) / o.len() as f32, 4.0);
        for (k, (_, t)) in o.iter().enumerate() {
            let (bx, on) = (x + edge + k as f32 * each, picked == Some(k));
            let hov = self.p.opt_hover == Some((i, k)) && !on;
            if on || hov {
                self.plate(bx, y + edge, each, h - 2.0 * edge, h / 2.0 - edge, if on { acc(255) } else { fg(20) }, None);
            }
            let kind = if on { Semibold } else { Regular };
            let t = font(kind, 15.0 * self.s).ellipsize(t, (each - 8.0) * self.s);
            self.mid(kind, 15.0, bx + each / 2.0, y + h / 2.0, &t, if on { on_acc(255) } else { fg(if hov { 240 } else { 180 }) });
            let b = self.box4(bx, y, each, h);
            self.at.opts.push((i, k, b));
        }
    }

    // -- the pages ------------------------------------------------------------------------------
    fn shortcuts(&mut self) {
        let (w, h, y) = ((WIDE - 2.0 * GAP) / 3.0, 350.0, TOP);
        for k in 0..3 {
            let (i, x) = (self.of(HOTKEYS[k]), SIDE + k as f32 * (w + GAP));
            let cx = x + w / 2.0;
            self.card(Some(i), x, y, w, h);
            self.round_icon(i, cx, y + 96.0, 78.0, 30.0);
            let label = self.p.rows[i].label.clone();
            self.mid(Semibold, 18.0, cx, y + 170.0, &label, fg(255));
            let listening = self.p.capturing.as_ref().is_some_and(|c| c.0 == self.p.rows[i].key);
            let sub = if listening { "Esc cancels".into() } else { self.p.sub(&self.p.rows[i]) };
            self.mid(Regular, 14.0, cx, y + 196.0, &sub, fg(150));
            let cy = y + 257.0;
            let keys = self.p.value(&self.p.rows[i]).as_str().unwrap_or("").to_string();
            if listening || keys.is_empty() {
                let t = if listening { "Press the new keys…" } else { "Click to set" };
                let tw = font(Regular, 15.0 * self.s).len(t) / self.s + 36.0;
                self.plate(cx - tw / 2.0, cy - 19.0, tw, 38.0, 10.0, fg(if listening { 26 } else { 8 }), Some((if listening { acc(255) } else { fg(60) }, 1.2)));
                self.mid(Regular, 15.0, cx, cy, t, fg(if listening { 255 } else { 160 }));
                continue;
            }
            let kf = font(Semibold, 15.0 * self.s);
            let caps: Vec<(String, f32)> = keys.split('+').map(pretty_key).map(|l| (l.clone(), (kf.len(&l) / self.s + 26.0).max(38.0))).collect();
            let mut x = cx - (caps.iter().map(|c| c.1).sum::<f32>() + 8.0 * (caps.len() as f32 - 1.0)) / 2.0;
            for (l, kw) in &caps {
                self.plate(x, cy - 19.0, *kw, 38.0, 9.0, acc(235), None);
                self.mid(Semibold, 15.0, x + kw / 2.0, cy, l, on_acc(255));
                x += kw + 8.0;
            }
        }
    }

    fn saving(&mut self) {
        let half = (WIDE - GAP) / 2.0;
        self.bar(self.of("videos_folder"), SIDE, TOP, WIDE, 92.0);
        self.bar(self.of("per_game_folders"), SIDE, TOP + 92.0 + GAP, WIDE, 92.0);
        let y = TOP + 2.0 * (92.0 + GAP);
        self.tile(self.of("capture_mode"), SIDE, y, half, 152.0);
        self.tile(self.of("buffer_minutes"), SIDE + half + GAP, y, half, 152.0);
    }

    fn video(&mut self) -> Box4 {
        let (q, half) = (self.of("quality"), (WIDE - GAP) / 2.0);
        let sub = self.p.sub(&self.p.rows[q]);
        let label = self.p.rows[q].label.clone();
        self.text(Semibold, 17.0, SIDE + 2.0, TOP + 9.0, &label, fg(255), A::Lm);
        self.text(Regular, 14.0, SIDE + WIDE - 2.0, TOP + 9.0, &sub, fg(150), A::Rm);
        let b = self.box4(SIDE, TOP - 6.0, WIDE, 148.0);
        self.at.rows.push((q, b));
        let (w, y, h) = ((WIDE - 3.0 * GAP) / 4.0, TOP + 32.0, 110.0);
        let picked = self.p.picked(&self.p.rows[q]);
        for (k, (_, name, _, says)) in QUALITY.iter().enumerate() {
            let (x, on) = (SIDE + k as f32 * (w + GAP), picked == Some(k));
            let hov = self.p.opt_hover == Some((q, k)) && !on;
            if on && self.p.sel == q {
                self.plate(x - 4.0, y - 4.0, w + 8.0, h + 8.0, 20.0, [0; 4], Some((acc(225), 1.8)));
            }
            if on {
                let b = self.box4(x, y, w, h);
                self.im.paste(&picked_card(b.2 - b.0, b.3 - b.1, 16.0 * self.s), b.0, b.1);
            } else {
                self.plate(x, y, w, h, 16.0, fg(if hov { 28 } else { 13 }), Some((fg(if hov { 70 } else { 28 }), 1.0)));
            }
            let ink = |a| if on { on_acc(a) } else { fg(a) };
            for j in 0..4 {
                let bh = 8.0 + 6.0 * j as f32;
                self.plate(x + 18.0 + 11.0 * j as f32, y + 42.0 - bh, 7.0, bh, 3.0, ink(if j <= k { 255 } else { 60 }), None);
            }
            self.text(Semibold, 16.5, x + 18.0, y + 63.0, name, ink(255), A::Lm);
            self.text(Regular, 14.0, x + 18.0, y + 86.0, says, ink(165), A::Lm);
            let b = self.box4(x, y, w, h);
            self.at.opts.push((q, k, b));
        }
        let (y, h) = (y + h + GAP, 96.0);
        for (key, y) in [("resolution", y), ("fps", y + h + GAP)] {
            let i = self.of(key);
            self.card(Some(i), SIDE, y, half, h);
            let (label, sub) = (self.p.rows[i].label.clone(), self.p.sub(&self.p.rows[i]));
            self.text(Semibold, 17.0, SIDE + 20.0, y + 25.0, &label, fg(255), A::Lm);
            self.text(Regular, 14.0, SIDE + half - 20.0, y + 25.0, &sub, fg(150), A::Rm);
            self.choices(i, SIDE + 20.0, y + 45.0, half - 40.0, 38.0);
        }
        let (m, x, tall) = (self.of("monitor"), SIDE + half + GAP, 2.0 * h + GAP);
        self.card(Some(m), x, y, half, tall);
        let label = self.p.rows[m].label.clone();
        self.text(Semibold, 17.0, x + 20.0, y + 25.0, &label, fg(255), A::Lm);
        self.bar(self.of("unfreeze_games"), SIDE, y + tall + GAP, WIDE, 76.0);
        self.box4(x + 20.0, y + 46.0, half - 40.0, tall - 62.0)
    }

    /// Returns where the level bar goes.
    fn sound(&mut self) -> Box4 {
        let (half, h) = ((WIDE - GAP) / 2.0, 84.0);
        self.bar(self.of("record_audio"), SIDE, TOP, half, h);
        self.bar(self.of("record_mic"), SIDE + half + GAP, TOP, half, h);
        let y = TOP + h + GAP;
        self.card(None, SIDE, y, WIDE, 204.0);
        self.text(Semibold, 17.0, SIDE + 20.0, y + 28.0, "Microphone", fg(255), A::Lm);
        let (x0, x1) = (SIDE + 140.0, SIDE + WIDE - 24.0);
        for (key, name, cy) in [("mic_device", "Which one", y + 72.0), ("mic_volume", "Volume", y + 122.0)] {
            let i = self.of(key);
            if self.p.sel == i {
                self.plate(SIDE + 8.0, cy - 25.0, WIDE - 16.0, 50.0, 13.0, fg(14), Some((acc(225), 1.8)));
            }
            self.text(Regular, 15.5, SIDE + 20.0, cy, name, fg(210), A::Lm);
            let b = self.box4(SIDE + 8.0, cy - 25.0, WIDE - 16.0, 50.0);
            self.at.rows.push((i, b));
        }
        self.text(Regular, 15.5, SIDE + 20.0, y + 168.0, "Level", fg(210), A::Lm);
        // which one
        let (d, cy) = (self.of("mic_device"), y + 72.0);
        self.plate(x0, cy - 19.0, x1 - x0, 38.0, 11.0, fg(20), None);
        let row = &self.p.rows[d];
        let name = if let Kind::Choice(o) = &row.kind { self.p.picked(row).map(|n| o[n].1.clone()) } else { None }.unwrap_or_default();
        let name = font(Regular, 15.5 * self.s).ellipsize(&name, (x1 - x0 - 60.0) * self.s);
        self.text(Regular, 15.5, x0 + 16.0, cy, &name, fg(245), A::Lm);
        self.glyph(12.0, x1 - 20.0, cy, "\u{E70D}", fg(170));
        self.at.field = Some(self.box4(x0, cy - 19.0, x1 - x0, 38.0));
        // volume
        let (v, cy) = (self.of("mic_volume"), y + 122.0);
        let n = self.p.percent();
        self.text(Regular, 15.5, x1, cy, &format!("{n}%"), fg(245), A::Rm);
        let (a, b, yy, hh, k) = (self.px(x0), self.px(x1 - 62.0), self.px(cy), self.px(6.0), self.px(20.0));
        let kx = a + ((b - a) as f32 * n as f32 / 100.0) as i32;
        self.im.paste(&rrect(b - a, hh, hh as f32 / 2.0, fg(44), None, 0.0), a, yy - hh / 2);
        let (m, up) = ((a + b) / 2, self.px(9.0));
        self.im.rect(m - self.px(1.0), yy - up, m, yy + up, fg(80)); // the mic as it is
        if kx - a >= hh {
            self.im.paste(&rrect(kx - a, hh, hh as f32 / 2.0, acc(255), None, 0.0), a, yy - hh / 2);
        }
        paste_mid(self.im, &disc(k, acc(255)), kx, yy);
        let edge = self.px(16.0);
        self.at.slider = Some((v, a, b, (a - edge, self.px(cy - 24.0), b + edge, self.px(cy + 24.0))));
        let below = y + 204.0 + GAP;
        self.bar(self.of("mic_test"), SIDE, below, half, h);
        self.bar(self.of("separate_voice"), SIDE + half + GAP, below, half, h);
        self.box4(x0, y + 154.0, x1 - x0, 28.0)
    }

    fn system(&mut self) {
        let (half, h) = ((WIDE - GAP) / 2.0, 88.0);
        let (right, second, third) = (SIDE + half + GAP, TOP + h + GAP, TOP + 2.0 * (h + GAP));
        for (key, x, y, w) in [
            ("autostart", SIDE, TOP, half),
            ("check_updates", right, TOP, half),
            ("whats_new", SIDE, second, WIDE),
            ("report_bug", SIDE, third, half),
            ("save_report", right, third, half),
        ] {
            self.bar(self.of(key), x, y, w, h);
        }
    }

    /// One quiet line at the bottom: a message, or what's good to know about the selected setting.
    fn foot(&mut self) {
        let p = self.p;
        let row = &p.rows[p.sel];
        let (text, c) = match p.note.as_ref().filter(|n| n.1 > Instant::now()) {
            Some(n) => (n.0.clone(), AMBER),
            None => {
                let set = p.value(row).as_str().is_some_and(|k| !k.is_empty());
                let t = match row.key {
                    "separate_voice" => "Anyone you send the file to could also hear them apart. Adds about 5 MB a minute.",
                    "capture_mode" => "Wrong guess about a game? Use the tray menu to change it for that app.",
                    "mic_test" => "Use headphones, or the mic will also hear your speakers.",
                    "save_report" => "Nothing is sent by itself. You choose who gets the file.",
                    _ if matches!(row.kind, Kind::Hotkey { optional: true }) && set => "Click to pick other keys. Press Delete to turn it off.",
                    k if RESTART.contains(&k) => "Changing this restarts background recording.",
                    _ => "",
                };
                let t = if t.is_empty() && p.tab() == TABS.len() - 1 { format!("Echo {VERSION}") } else { t.into() };
                (t, fg(135))
            }
        };
        let text = font(Regular, 14.5 * self.s).ellipsize(&text, WIDE * self.s);
        self.mid(Regular, 14.5, SIDE + WIDE / 2.0, HIGH - 29.0, &text, c);
    }
}

fn short_path(path: &str, fits: impl Fn(&str) -> bool) -> String {
    let mut t = path.to_string();
    let mut rest = path;
    while !fits(&t) && rest.chars().count() > 8 {
        rest = &rest[rest.chars().next().map_or(0, char::len_utf8)..];
        t = format!("…{rest}");
    }
    t
}

/// The open list of microphones, over everything else.
fn draw_list(p: &mut Panel, im: &mut Image, s: f32, h: i32) {
    let px = |v: f32| (v * s) as i32;
    p.list_at.clear();
    let (Some(hot), Some(f)) = (p.list, p.field_at) else { return };
    let Some(row) = p.rows.iter().find(|r| r.key == "mic_device") else { return };
    let Kind::Choice(o) = &row.kind else { return };
    let (each, pad, y0) = (px(40.0), px(6.0), f.3 + px(6.0));
    let fit = (((h - px(14.0) - y0 - 2 * pad) / each).max(1) as usize).min(o.len());
    let first = (hot + 1).saturating_sub(fit).min(o.len() - fit);
    let (w, lh) = (f.2 - f.0, fit as i32 * each + 2 * pad);
    let blur = px(12.0).max(2);
    im.paste(&shadow(w, lh, 14.0 * s, blur, 170), f.0 - 3 * blur, y0 - 3 * blur + px(4.0));
    im.paste(&rrect(w, lh, 14.0 * s, panel(255), Some(fg(60)), line_w(s, 1.0)), f.0, y0);
    let picked = p.picked(row);
    for k in first..first + fit {
        let y = y0 + pad + (k - first) as i32 * each;
        if k == hot {
            im.paste(&rrect(w - 2 * pad, each, 10.0 * s, fg(26), None, 0.0), f.0 + pad, y);
        }
        let (on, cy) = (picked == Some(k), (y + each / 2) as f32);
        let tf = font(if on { Semibold } else { Regular }, 15.5 * s);
        tf.draw(im, (f.0 + px(16.0)) as f32, cy, &tf.ellipsize(&o[k].1, (w - px(70.0)) as f32), fg(if on || k == hot { 255 } else { 190 }), A::Lm);
        if on {
            font(Icons, 14.0 * s).centered(im, (f.2 - px(24.0)) as f32, cy, icon::DONE, acc(255));
        }
        p.list_at.push((k, (f.0, y, f.2, y + each)));
    }
}

/// The microphone's level: `im` is just the place for the bar.
fn draw_level(p: &Panel, im: &mut Image, s: f32) {
    let px = |v: f32| (v * s) as i32;
    let (h, cy, w) = (px(10.0), im.h / 2, im.w);
    if p.bar < 0.0 {
        return font(Regular, 15.0 * s).draw(im, 0.0, cy as f32, "Can't open this mic", AMBER, A::Lm);
    }
    im.paste(&rrect(w, h, h as f32 / 2.0, fg(30), None, 0.0), 0, cy - h / 2);
    let fill = w as f32 * p.bar;
    if fill >= 1.0 {
        // the whole bar in color, cut off at the level (to a part of a pixel, so slow moves are smooth too)
        let mut full = rrect_raw(w, h, h as f32 / 2.0, if p.bar < 0.9 { GREEN } else { AMBER }, None, 0.0);
        let row = (w * 4) as usize;
        for line in full.px.chunks_exact_mut(row) {
            for (x, c) in line.chunks_exact_mut(4).enumerate().skip(fill as usize) {
                c[3] = (c[3] as f32 * (fill - x as f32).clamp(0.0, 1.0)) as u8;
            }
        }
        im.paste(&full, 0, cy - h / 2);
    }
}

/// Every look as a small picture of itself; a click picks one.
fn draw_looks(p: &mut Panel, im: &mut Image, s: f32, area: Box4) {
    let px = |v: f32| (v * s) as i32;
    let (n, gap, apart) = (ACROSS as i32, px(16.0), px(34.0));
    let rows = (THEMES.len() as i32 + n - 1) / n;
    let under = px(25.0); // for the name
    let h = (area.3 - area.1 - (rows - 1) * gap) / rows - under;
    let w = (h * 13 / 10).min((area.2 - area.0 - (n - 1) * apart) / n);
    let left = (area.0 + area.2 - n * w - (n - 1) * apart) / 2;
    let nf = font(Semibold, 14.0 * s);
    let picked = index(p.cfg.s("menu_style")).unwrap_or(0);
    for i in 0..THEMES.len() {
        let (x, y) = (left + (i as i32 % n) * (w + apart), area.1 + (i as i32 / n) * (h + under + gap));
        let r = 13.0 * s;
        im.paste(&in_theme(i, || look_picture(w, h, r, s)), x, y);
        let (on, hov) = (i == picked, p.look_hover == Some(i));
        if on || hov {
            let o = px(5.0); // a ring around it, with a little air between
            im.paste(&rrect(w + 2 * o, h + 2 * o, r + o as f32, [0; 4], Some(if on { acc(255) } else { fg(150) }), line_w(s, if on { 2.5 } else { 2.0 })), x - o, y - o);
        }
        nf.draw(im, x as f32 + w as f32 / 2.0, (y + h + px(22.0)) as f32, THEMES[i].name, fg(if on { 255 } else if hov { 220 } else { 150 }), A::Ms);
        p.looks_at.push((x, y, x + w, y + h + under));
    }
}

fn look_picture(w: i32, h: i32, r: f32, s: f32) -> Rc<Image> {
    cached(6, [w, h, 0, 0, 0, 0], [0; 4], None, || {
        let u = w as f32 / 130.0;
        let px = |v: f32| (v * u).round() as i32;
        let th = t();
        let mix = |a: Rgb, b: Rgb, k: f32| -> Rgba { let m = |i: usize| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * k) as u8; [m(0), m(1), m(2), 255] };
        let bar = |im: &mut Image, x: f32, cy: f32, len: f32, thick: f32, c: Rgba| im.paste(&rrect_raw(px(len), px(thick).max(2), px(thick).max(2) as f32 / 2.0, c, None, 0.0), px(x), px(cy) - px(thick).max(2) / 2);
        let mut im = Image::new(w, h, [0; 4]);
        let hh = h as f32 / u;
        // the screen in small: something behind it, Echo's menu along the bottom
        for y in 0..h {
            im.rect(0, y, w - 1, y, mix(mix(th.shade, th.accent, 0.42)[..3].try_into().unwrap(), mix(th.shade, th.accent, 0.16)[..3].try_into().unwrap(), y as f32 / h as f32 * 1.4));
        }
        let menu = make_background(w, h * 66 / 100, s * if th.bubbles { 0.15 } else { 0.36 });
        im.paste(&menu, 0, h - menu.h);
        // the viewer above it: a clip (sky, sun, hills) with its time bar
        let (cw, ch) = (px(74.0), (h as f32 * 0.41) as i32);
        let (cx, vy) = (w / 2, (h as f32 * 0.29) as i32);
        paste_mid(&mut im, &shadow(cw, ch, 5.0 * u, px(3.0).max(2), 110), cx, vy + px(1.5));
        let mut video = rrect_raw(cw, ch, 5.0 * u, WHITE, None, 0.0);
        let (a, b) = (mix(th.card, th.accent, 0.62), mix(th.card, th.glow, 0.22));
        for y in 0..ch {
            let c = mix([a[0], a[1], a[2]], [b[0], b[1], b[2]], y as f32 / ch as f32);
            video.px[(y * cw * 4) as usize..((y + 1) * cw * 4) as usize].chunks_exact_mut(4).for_each(|p| p[..3].copy_from_slice(&c[..3]));
        }
        let (fw, fh) = (cw as f32, ch as f32);
        let sun = fh * 0.13;
        video.ellipse(fw * 0.72 - sun, fh * 0.3 - sun, fw * 0.72 + sun, fh * 0.3 + sun, [255, 255, 255, 215]);
        let solid = |c: Rgba| [c[0], c[1], c[2]];
        // (peak, how high, how steep), far to near
        let near = if th.fg[0] < 128 { th.fg } else { th.shade };
        for (k, hills) in [[(0.30, 0.36, 1.25), (0.86, 0.5, 1.1)], [(0.06, 0.62, 0.9), (0.58, 0.6, 0.8)]].into_iter().enumerate() {
            let c = mix(solid(mix(th.accent, near, 0.45)), near, k as f32 * 0.55);
            for x in 0..cw {
                let top = hills.iter().map(|(at, hi, st)| hi + (x as f32 / fw - at).abs() * st * fw / fh * 0.55).fold(1.0, f32::min) * fh;
                for y in top as i32..ch {
                    video.blend(x, y, mul_a(c, (y as f32 + 1.0 - top).clamp(0.0, 1.0)));
                }
            }
        }
        let (bx, by, bw) = (px(6.0), ch - px(6.0), cw - 2 * px(6.0));
        let thick = px(2.0).max(2);
        video.paste(&rrect_raw(bw, thick, thick as f32 / 2.0, [255, 255, 255, 90], None, 0.0), bx, by);
        video.paste(&rrect_raw(bw * 2 / 5, thick, thick as f32 / 2.0, WHITE, None, 0.0), bx, by);
        video.mask_by(&rrect_raw(cw, ch, 5.0 * u, WHITE, None, 0.0));
        video.paste(&rrect_raw(cw, ch, 5.0 * u, [0; 4], Some(fg(120)), line_w(s, 1.0)), 0, 0);
        paste_mid(&mut im, &video, cx, vy);
        let cy = hh * 0.74;
        for (k, x) in [40.0, 65.0, 90.0].into_iter().enumerate() {
            if k == 1 {
                paste_mid(&mut im, &glow(px(24.0)), px(x), px(cy));
                paste_mid(&mut im, &disc(px(24.0), acc(255)), px(x), px(cy));
                paste_mid(&mut im, &disc(px(7.0), on_acc(255)), px(x), px(cy));
            } else {
                paste_mid(&mut im, &rrect(px(17.0), px(17.0), px(17.0) as f32 / 2.0, fg(34), Some(fg(90)), 1.0), px(x), px(cy));
            }
        }
        bar(&mut im, 53.0, hh * 0.925, 24.0, 3.0, fg(190));
        im.mask_by(&rrect_raw(w, h, r, WHITE, None, 0.0));
        im.paste(&rrect_raw(w, h, r, [0; 4], Some(fg(46)), line_w(s, 1.0)), 0, 0);
        im
    })
}

/// Your screens the way Windows has them arranged; a click picks one.
fn draw_screens(p: &mut Panel, im: &mut Image, s: f32, area: Box4) {
    let px = |v: f32| (v * s) as i32;
    let all = win::screens();
    let (Some(x0), Some(y0)) = (all.iter().map(|m| m.x).min(), all.iter().map(|m| m.y).min()) else { return };
    let (x1, y1) = (all.iter().map(|m| m.x + m.w).max().unwrap(), all.iter().map(|m| m.y + m.h).max().unwrap());
    let (aw, ah) = ((area.2 - area.0) as f32, (area.3 - area.1) as f32);
    let k = (aw / (x1 - x0) as f32).min(ah / (y1 - y0) as f32);
    let (ox, oy) = (area.0 as f32 + (aw - (x1 - x0) as f32 * k) / 2.0, area.1 as f32 + (ah - (y1 - y0) as f32 * k) / 2.0);
    let picked = Some(p.cfg.i("monitor") as usize).filter(|i| *i < all.len()).unwrap_or(0); // (unplugged: the main one)
    let gap = px(2.0);
    for (i, m) in all.iter().enumerate() {
        let (x, y) = ((ox + (m.x - x0) as f32 * k) as i32 + gap, (oy + (m.y - y0) as f32 * k) as i32 + gap);
        let (w, h) = (((m.w as f32 * k) as i32 - 2 * gap).max(4), ((m.h as f32 * k) as i32 - 2 * gap).max(4));
        let (on, hov) = (i == picked, p.screen_hover == Some(i));
        let r = (7.0 * s).min(w.min(h) as f32 / 2.0);
        if on {
            im.paste(&picked_card(w, h, r), x, y);
        } else {
            im.paste(&rrect(w, h, r, fg(if hov { 44 } else { 20 }), Some(fg(if hov { 150 } else { 70 })), line_w(s, 1.2)), x, y);
        }
        let (c, dim) = if on { (on_acc(255), on_acc(170)) } else { (fg(235), fg(140)) };
        let (nf, rf) = (font(Semibold, (h as f32 * 0.5).min(24.0 * s).max(9.0 * s)), font(Regular, 12.0 * s));
        let (cx, cy) = (x as f32 + w as f32 / 2.0, y as f32 + h as f32 / 2.0);
        let size = format!("{}×{}", m.w, m.h);
        let both = h > px(50.0) && rf.len(&size) < (w - px(8.0)) as f32;
        let name = (i + 1).to_string();
        let (nw, sw, sp) = (nf.len(&name), rf.len(&size), 9.0 * s);
        if !both && h > px(16.0) && nw + sp + sw < (w - px(12.0)) as f32 {
            // a flat, wide screen: side by side
            let x = cx - (nw + sp + sw) / 2.0;
            nf.draw(im, x, cy, &name, c, A::Lm);
            rf.draw(im, x + nw + sp, cy, &size, dim, A::Lm);
        } else {
            nf.centered(im, cx, if both { cy - 9.0 * s } else { cy }, &name, c);
        }
        if both {
            rf.centered(im, cx, cy + 14.0 * s, &size, dim);
        }
        p.screens_at.push((x, y, x + w, y + h));
    }
}

fn draw_news(p: &mut Panel, im: &mut Image, s: f32, w: i32, h: i32) {
    let px = |v: f32| (v * s) as i32;
    // Settings fades back behind it
    let sh = t().shade;
    im.paste(&tinted_panel(w, h, 26.0 * s, [sh[0], sh[1], sh[2], 185]), 0, 0);
    let (sw, pad) = (px(640.0), px(30.0));
    let (bf, btf) = (font(Regular, 16.0 * s), font(Semibold, 15.5 * s));
    let (line_h, gap, dia, btn_h) = (px(24.0), px(9.0), px(48.0), px(44.0));
    let top = pad + dia + 2 * px(22.0); // heading, line, space
    let bottom = px(28.0) + btn_h + pad; // space, buttons
    let room = h - px(56.0) - top - bottom; // the page always fits inside Settings
    let textw = (sw - 2 * pad - px(22.0)) as f32;
    let mut items: Vec<Vec<String>> = vec![];
    let list = matches!(p.news, Some(Some(Ok(_))));
    match p.news.as_ref().unwrap() {
        Some(Ok(changes)) => {
            let most = (room / line_h - 1).max(1); // (one line kept for "…and more")
            let mut used = 0;
            for c in changes {
                let l = bf.wrap(c, textw, 4);
                if used + l.len() as i32 + items.len() as i32 * gap / line_h > most {
                    items.push(vec!["…and more on the Echo page".into()]);
                    break;
                }
                used += l.len() as i32;
                items.push(l);
            }
        }
        None => items.push(vec!["Loading…".into()]),
        Some(Err(_)) => items.push(bf.wrap("Couldn't load what's new. Check your internet connection, or see every update on the Echo page.", textw, 3)),
    }
    let body = items.iter().map(|l| l.len() as i32 * line_h).sum::<i32>() + gap * (items.len() as i32 - 1);
    let sh = (h - px(56.0)).min(top + body + bottom);
    let (sx, sy) = ((w - sw) / 2, (h - sh) / 2);
    let (blur, r) = (px(14.0).max(2), px(22.0) as f32);
    im.paste(&shadow(sw, sh, r, blur, 170), sx - blur * 3, sy - blur * 3 + px(6.0));
    im.paste(&rrect(sw, sh, r, panel(255), Some(fg(30)), line_w(s, 1.0)), sx, sy);
    let (x0, mut y) = (sx + pad, sy + pad);
    let cy = y + dia / 2;
    badge(im, x0 + dia / 2, cy, dia, icon::NEWS, 20.0 * s, on_acc(255));
    let tx = (x0 + dia + px(16.0)) as f32;
    font(Semibold, 21.0 * s).draw(im, tx, (cy - px(2.0)) as f32, &format!("What's new in Echo {VERSION}"), fg(255), A::Ls);
    font(Regular, 15.0 * s).draw(im, tx, (cy + px(6.0)) as f32, "The version you have", fg(150), A::Lt);
    y += dia + px(22.0);
    hline(im, x0, y, sw - 2 * pad, line_w(s, 1.0) as i32, fg(30));
    y += px(22.0);
    for l in &items {
        let plain = !list || l[0].starts_with('…');
        if !plain {
            dot(im, x0 + px(5.0), y + line_h / 2, px(3.0));
        }
        for (k, t) in l.iter().enumerate() {
            let x = x0 + if plain { 0 } else { px(22.0) };
            bf.draw(im, x as f32, (y + k as i32 * line_h + line_h / 2) as f32, t, fg(if plain { 150 } else { 230 }), A::Lm);
        }
        y += l.len() as i32 * line_h + gap;
    }
    // buttons: All updates (quiet) and Close (like the selected item)
    let by = sy + sh - pad - btn_h;
    let (bc, ba) = (px(120.0), px(150.0));
    let cx = sx + sw - pad - bc;
    let ax = cx - px(10.0) - ba;
    let (ha, hc, round) = (p.news_hover == Some(true), p.news_hover == Some(false), btn_h as f32 / 2.0);
    im.paste(&rrect(ba, btn_h, round, fg(if ha { 34 } else { 16 }), Some(fg(60)), line_w(s, 1.0)), ax, by);
    btf.mid(im, ax as f32 + ba as f32 / 2.0, by as f32 + round, "All updates", fg(if ha { 255 } else { 210 }));
    im.paste(&rrect(bc, btn_h, round, acc(if hc { 255 } else { 232 }), None, 0.0), cx, by);
    btf.mid(im, cx as f32 + bc as f32 / 2.0, by as f32 + round, "Close", on_acc(255));
    p.news_at = [(sx, sy, sx + sw, sy + sh), (ax, by, ax + ba, by + btn_h), (cx, by, cx + bc, by + btn_h)];
}
