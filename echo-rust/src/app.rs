// Echo - Copyright (C) 2026 Bogzies and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Echo itself: one loop that handles windows, timers and finished work, and everything the menu can do.
use crate::config::*;
use crate::img::Image;
use crate::media::{self, Gallery};
use crate::net::{self, Update};
use crate::overlay::Overlay;
use crate::recorder::{self, Recorder};
use crate::theme::*;
use crate::toast::{Click, Look, Toasts};
use crate::tray::{Tray, TrayMenu};
use crate::win::{self, Ev, FineTimer, Hotkeys, Win};
use crate::{error, info, report, warn};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::SeqCst};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

type Job = Box<dyn FnOnce(&mut App) + Send>;
type Local = Box<dyn FnOnce(&mut App)>;

// -- work handed to the main loop ------------------------------------------------
static WAKE: AtomicIsize = AtomicIsize::new(0);

#[derive(Clone)]
pub struct Post(Sender<Job>);

impl Post {
    /// Run `f` on the main loop, soon.
    pub fn run(&self, f: impl FnOnce(&mut App) + Send + 'static) {
        let _ = self.0.send(Box::new(f));
        unsafe { SetEvent(WAKE.load(SeqCst) as _) };
    }
}

struct Anim {
    win: Win,
    from: (f32, f32, f32),
    to: (f32, f32, f32),
    start: Instant,
    ms: f32,
    done: Option<Local>,
}

/// The settings as other threads see them.
static SHARED: RwLock<Option<Cfg>> = RwLock::new(None);
fn shared_cfg() -> Cfg {
    SHARED.read().unwrap().clone().unwrap_or_else(|| Cfg(defaults()))
}

pub static KEYS_PAUSED: AtomicBool = AtomicBool::new(false); // Settings is recording a new shortcut
static MENU_OPEN: AtomicBool = AtomicBool::new(false);

// -- the moment a shortcut was pressed --------------------------------------------
#[derive(Default)]
struct Shot {
    snapped: bool, // the screen is copied: the menu may cover it
    file: Option<ShotFile>,
    thumb: Option<Image>,
    ready: bool,
}

/// The screen as a finished picture file: half the memory of the bare picture, which would be kept while the menu is open.
struct ShotFile {
    png: Vec<u8>,
    black: bool,
}

pub struct Press {
    pub t: f64,
    pub prev: isize,
    pub app: String,
    shot: Arc<(Mutex<Shot>, Condvar)>,
}

impl Press {
    /// `grab`: also take a picture of the screen (only when it might be used).
    pub fn new(grab: bool) -> Arc<Press> {
        let (t, prev) = (now(), win::foreground());
        let p = Arc::new(Press { t, prev, app: win::app_name(prev), shot: Default::default() });
        let shot = p.shot.clone();
        std::thread::spawn(move || {
            let raw = grab.then(win::snap).flatten();
            shot.0.lock().unwrap().snapped = true;
            shot.1.notify_all();
            let full = raw.map(|r| r.image());
            let thumb = full.as_ref().map(|f| f.thumb(crate::media::THUMB));
            let file = full.and_then(|f| {
                let black = f.px.chunks_exact(4).step_by(997).all(|q| q[0] < 10 && q[1] < 10 && q[2] < 10);
                let mut png = vec![];
                crate::img::encode_png(&f, &mut png).inspect_err(|e| warn!("couldn't keep the screenshot: {e}")).ok()?;
                png.shrink_to_fit();
                Some(ShotFile { png, black })
            });
            *shot.0.lock().unwrap() = Shot { snapped: true, file, thumb, ready: true };
            shot.1.notify_all();
        });
        p
    }

    /// The menu gets ready while the screen is copied (30 ms in 4K), and waits here before it shows itself.
    pub fn snapped(&self) {
        let g = self.shot.0.lock().unwrap();
        drop(self.shot.1.wait_timeout_while(g, Duration::from_secs(1), |s| !s.snapped));
    }

    fn wait(&self) -> std::sync::MutexGuard<'_, Shot> {
        let g = self.shot.0.lock().unwrap();
        self.shot.1.wait_timeout_while(g, Duration::from_secs(5), |s| !s.ready).unwrap().0
    }
    fn take_shot(&self) -> Option<ShotFile> {
        self.wait().file.take()
    }
    fn thumb(&self) -> Option<Image> {
        self.wait().thumb.clone()
    }
}

/// A full-screen OpenGL game Echo made a little shorter: is that all right?
struct AskGl {
    key: String,
    name: String,
    left: Option<Instant>, // since when you're out of the game
    card: Option<u64>,
}

struct LastApp {
    stem: String,
    game: bool,
    name: String,
    path: String,
}

pub struct App {
    pub cfg: Cfg,
    pub pending: Vec<(String, serde_json::Value)>, // settings that wait for the recording to end
    pub scale: f32,
    pub sw: i32,
    pub sh: i32,
    pub ff: PathBuf,
    pub post: Post,
    rx: Receiver<Job>,
    timers: Vec<(Instant, u64, Local)>,
    next_id: u64,
    anims: Vec<Anim>,
    fine: Option<FineTimer>,
    anim_due: Option<Instant>,
    pub ov: Option<Box<Overlay>>,
    pub toasts: Toasts,
    pub rec: Arc<Recorder>,
    pub capturing: bool, // false while waiting for a game ("Only while gaming")
    stopping: bool,
    pub saving: usize, // saves reading the buffer right now (the capture must not pause)
    last_app: Option<LastApp>,
    game_pid: Option<u32>,
    game_streak: u32,
    last_game: Option<Instant>,
    played: crate::played::Played, // which game was on the screen when: clips are named after it
    game_shown: Option<(isize, u32, String)>, // the last game's window
    unstick: crate::unstick::Unstick,
    ask_gl: Option<AskGl>,
    asked_gl: Vec<String>, // asked since Echo started
    pub gallery: Arc<Gallery>,
    hotkeys: Hotkeys,
    menu_stand_in: Option<String>, // the menu's keys for now, when the chosen ones don't work
    keys_warned: bool,
    keys_retry: Option<u64>,
    pub tray: Tray,
    pub tray_menu: Option<TrayMenu>,
    pub update: Option<Update>, // the newer version on offer, once a check has found one
    pub updating: bool,
    update_toast: u64,
    checking: bool,
    news_busy: bool,
    reporting: bool,
    hello: u64,
    started: Arc<(Mutex<bool>, Condvar)>,
    quitting: bool,
    done: bool,
}

// -- names ----------------------------------------------------------------------------
static NAMES_TAKEN: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

/// The first of make(1), make(2)... that is free, also counting saves still being written.
pub fn free_name(make: impl Fn(u32) -> PathBuf) -> PathBuf {
    let mut g = NAMES_TAKEN.lock().unwrap();
    let taken = g.get_or_insert_with(HashSet::new);
    let out = (1..).map(make).find(|p| !taken.contains(p) && !p.exists()).unwrap();
    if taken.len() > 500 {
        taken.clear();
    }
    taken.insert(out.clone());
    out
}

fn out_path(cfg: &Cfg, app: &str, t: f64, ext: &str, suffix: &str) -> PathBuf {
    let mut folder = videos_folder(cfg);
    if cfg.b("per_game_folders") {
        folder = win::game_folder(&folder, app).unwrap_or_else(|_| folder.join(app)); // (the drive dropped out just now: save_safely moves it)
    }
    let base = format!("{app} {}", stamp(t));
    free_name(|n| folder.join(if n == 1 { format!("{base}{suffix}.{ext}") } else { format!("{base} ({n}){suffix}.{ext}") }))
}

fn not_where_chosen(cfg: &Cfg, out: &Path) -> bool {
    let low = |p: &Path| p.to_string_lossy().to_lowercase().replace('/', "\\");
    chosen_folder(cfg).is_some_and(|c| !low(out).starts_with(low(&c).trim_end_matches('\\')))
}

/// write(path); if the save drive dropped out, the same thing on this PC instead, so the moment is never lost.
/// Returns (result, path, saved on this PC instead).
fn save_safely<T>(cfg: &Cfg, out: PathBuf, mut write: impl FnMut(&Path) -> Result<T, String>) -> Result<(T, PathBuf, bool), String> {
    let e = match write(&out) {
        Ok(r) => {
            let here = not_where_chosen(cfg, &out);
            return Ok((r, out, here));
        }
        Err(e) => e,
    };
    let mut dir = default_folder();
    if cfg.b("per_game_folders") {
        dir = dir.join(out.parent().and_then(Path::file_name).unwrap_or_default());
    }
    if e.starts_with("Nothing has been") || out.parent() == Some(&dir) {
        return Err(e);
    }
    error!("couldn't write to {} ({e}); saving on this PC instead", out.display());
    let _ = std::fs::remove_file(&out); // a half-written file, if the drive is back
    std::fs::create_dir_all(&dir).map_err(|e| why(&e))?;
    let alt = dir.join(out.file_name().unwrap_or_default());
    Ok((write(&alt)?, alt, true))
}

/// The main screen as it is now: width, height, and how big Windows draws things on it.
fn screen_now() -> (i32, i32, f32) {
    // tests: pretend that the main screen is this one ("width,height,scale", or the same in <data>\size.txt)
    #[cfg(not(feature = "ship"))]
    if let Some([w, h, s]) = std::fs::read_to_string(data().join("size.txt")).ok().or(std::env::var("ECHO_SIZE").ok()).and_then(|v| <[f32; 3]>::try_from(v.split(',').filter_map(|n| n.trim().parse().ok()).collect::<Vec<_>>()).ok()) {
        return (w as i32, h as i32, s);
    }
    let (w, h) = win::main_size();
    (w, h, win::scale())
}

impl App {
    pub fn new() -> Option<App> {
        let cfg = Cfg::load();
        crate::audio::set_mic_gain(cfg.f("mic_volume") as f32);
        *SHARED.write().unwrap() = Some(cfg.clone());
        set_theme(cfg.s("menu_style"));
        let Some(ff) = find_ffmpeg(cfg.s("ffmpeg")) else {
            win::message_box("ffmpeg was not found.\n\nInstall it with:\nwinget install Gyan.FFmpeg\n\nthen start Echo again.");
            return None;
        };
        let (tx, rx) = channel();
        let post = Post(tx);
        WAKE.store(unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) } as isize, SeqCst);
        let p = post.clone();
        let gallery = Gallery::new(&ff, || videos_folder(&shared_cfg()), move || p.run(|a| a.with_ov(|o, a| o.gallery_changed(a))));
        let (sw, sh, scale) = screen_now();
        let mut a = App {
            rec: Recorder::new(&cfg, &ff),
            cfg,
            pending: vec![],
            scale,
            sw,
            sh,
            ff,
            post,
            rx,
            timers: vec![],
            next_id: 1,
            anims: vec![],
            fine: None,
            anim_due: None,
            ov: None,
            toasts: Toasts::default(),
            capturing: false,
            stopping: false,
            saving: 0,
            last_app: None,
            game_pid: None,
            game_streak: 0,
            played: Default::default(),
            game_shown: None,
            last_game: None,
            unstick: Default::default(),
            ask_gl: None,
            asked_gl: vec![],
            gallery,
            hotkeys: Hotkeys::default(),
            menu_stand_in: None,
            keys_warned: false,
            keys_retry: None,
            tray: Tray::new(),
            tray_menu: None,
            update: None,
            updating: false,
            update_toast: 0,
            checking: false,
            news_busy: false,
            reporting: false,
            hello: 0,
            started: Default::default(),
            quitting: false,
            done: false,
        };
        crate::settings::read_mics(&a.post);
        if a.cfg.games_only() {
            a.idle_recorder();
            // a buffer left behind (Echo was closed by force): clear it now, not when a game starts
            std::thread::spawn(|| std::fs::remove_dir_all(buffer_root()));
        } else {
            a.start_recorder();
        }
        a.register_hotkeys();
        a.tray.show();
        a.watch_games();
        a.after(1000, |a| a.check_started(0));
        a.after(800, |_| win::give_back_focus());
        a.after(4000, |a| crate::overlay::warm(a));
        a.start_update_checks();
        let p = a.post.clone();
        win::on_opened_again(move || {
            p.run(|a| {
                let keys = a.pretty_hotkey();
                a.toast(&format!("{APP} is already running"), &format!("Press {keys} to open the menu"), Look::echo().ms(4500));
            })
        });
        Some(a)
    }

    // -- the loop ----------------------------------------------------------------------
    pub fn after(&mut self, ms: u64, f: impl FnOnce(&mut App) + 'static) -> u64 {
        self.next_id += 1;
        self.timers.push((Instant::now() + Duration::from_millis(ms), self.next_id, Box::new(f)));
        self.next_id
    }
    /// The next step of the menu's animation, if this one began at `t`: about every `ms`, in time with the screen.
    pub fn next_step(&mut self, id: u64, t: Instant, ms: f64, f: fn(&mut Overlay, &mut App)) {
        self.next_id += 1;
        self.timers.push((win::beat(t, ms), self.next_id, Box::new(move |a| {
            if a.ov.as_ref().is_some_and(|o| o.id == id) {
                a.with_ov(f);
            }
        })));
    }
    pub fn cancel(&mut self, id: u64) {
        self.timers.retain(|t| t.1 != id);
    }
    /// Ease a window's position and opacity to `to` = (x, y, alpha).
    pub fn animate(&mut self, w: &Win, to: (i32, i32, i32), ms: u32, done: Option<Local>) {
        self.anims.retain(|a| a.win.hwnd != w.hwnd);
        let from = (w.x.get() as f32, w.y.get() as f32, w.alpha.get());
        self.anims.push(Anim { win: w.clone(), from, to: (to.0 as f32, to.1 as f32, to.2 as f32), start: Instant::now(), ms: ms as f32, done });
    }
    pub fn stop_anim(&mut self, w: &Win) {
        self.anims.retain(|a| a.win.hwnd != w.hwnd);
    }

    fn step_anims(&mut self) {
        let mut ended = vec![];
        self.anims.retain_mut(|a| {
            if !a.win.alive.get() {
                return false;
            }
            let k = (a.start.elapsed().as_secs_f32() * 1000.0 / a.ms).min(1.0);
            let e = 1.0 - (1.0 - k).powi(3);
            let m = |a: f32, b: f32| a + (b - a) * e;
            a.win.place(m(a.from.0, a.to.0).round() as i32, m(a.from.1, a.to.1).round() as i32, m(a.from.2, a.to.2));
            if k >= 1.0 {
                ended.extend(a.done.take());
            }
            k < 1.0
        });
        for f in ended {
            self.guard(|a| f(a));
        }
        if self.anims.is_empty() {
            self.fine = None;
        } else if self.fine.is_none() {
            self.fine = Some(FineTimer::new());
        }
    }

    /// One thing going wrong must not take Echo down: it's in the log, and Echo carries on.
    fn guard(&mut self, f: impl FnOnce(&mut App)) {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self))).is_err() {
            error!("a menu task failed");
            MENU_OPEN.store(self.ov.is_some(), SeqCst);
        }
    }

    pub fn run(&mut self) {
        let wake = WAKE.load(SeqCst) as windows_sys::Win32::Foundation::HANDLE;
        while !self.done {
            unsafe {
                let mut m: MSG = std::mem::zeroed();
                while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&m); // (letters, for typing a title)
                    DispatchMessageW(&m);
                }
            }
            while let Some((h, e)) = win::next_event() {
                self.guard(|a| a.event(h, e));
            }
            while let Ok(f) = self.rx.try_recv() {
                self.guard(|a| f(a));
            }
            let now = Instant::now();
            while let Some(i) = (0..self.timers.len()).filter(|i| self.timers[*i].0 <= now).min_by_key(|i| (self.timers[*i].0, self.timers[*i].1)) {
                let f = self.timers.swap_remove(i).2;
                self.guard(|a| f(a));
            }
            self.guard(|a| a.with_ov(|o, a| o.flush(a)));
            if !self.anims.is_empty() || self.fine.is_some() {
                if self.anim_due.is_none_or(|t| t <= Instant::now()) {
                    let t = Instant::now();
                    self.step_anims();
                    self.anim_due = (!self.anims.is_empty()).then(|| win::beat(t, 4.0));
                }
            }
            win::wait_event(wake, self.timers.iter().map(|t| t.0).chain(self.anim_due).min());
        }
    }

    fn event(&mut self, h: isize, e: Ev) {
        if h == self.tray.hwnd {
            return match e {
                Ev::Tray(WM_LBUTTONUP) => self.tray_open_menu(),
                Ev::Tray(WM_RBUTTONUP) => TrayMenu::toggle(self),
                Ev::TaskbarMade => self.tray.show(), // Explorer started again
                #[cfg(not(feature = "ship"))]
                Ev::Test(n) => crate::tests::command(self, n),
                _ => {}
            };
        }
        if self.tray_menu.as_ref().is_some_and(|t| t.win.hwnd == h) {
            return TrayMenu::event(self, e);
        }
        if Toasts::event(self, h, e) {
            return;
        }
        self.with_ov(|o, a| o.event(a, h, e));
    }

    pub fn with_ov(&mut self, f: impl FnOnce(&mut Overlay, &mut App)) {
        if let Some(mut o) = self.ov.take() {
            f(&mut o, self);
            if !o.closing {
                self.ov = Some(o);
            }
            MENU_OPEN.store(self.ov.is_some(), SeqCst);
        }
    }
    pub fn after_ov(&mut self, id: u64, ms: u64, f: impl FnOnce(&mut Overlay, &mut App) + 'static) -> u64 {
        self.after(ms, move |a| {
            if a.ov.as_ref().is_some_and(|o| o.id == id) {
                a.with_ov(f);
            }
        })
    }

    /// Free what the menu used and return idle memory to Windows, so Echo stays small.
    pub fn trim_memory(&mut self) {
        self.after(1500, |a| {
            if a.ov.is_none() {
                drop_big_sprites();
                win::trim_memory();
            }
        });
    }

    pub fn set_cfg(&mut self, c: Cfg) {
        crate::audio::set_mic_gain(c.f("mic_volume") as f32);
        *SHARED.write().unwrap() = Some(c.clone());
        self.cfg = c;
    }

    // -- capture -------------------------------------------------------------------------
    pub fn start_recorder(&mut self) {
        self.rec = Recorder::new(&self.cfg, &self.ff);
        self.rec.start();
        self.capturing = true;
    }

    /// The recorder was stopped: go on as before. (While a pause is still emptying the buffer, a new capture would lose
    /// its first pieces to that: it starts within a second after it, see game_tick.)
    fn capture_again(&mut self) {
        if !self.stopping && (self.capturing || !self.cfg.games_only()) {
            self.start_recorder();
        } else {
            self.idle_recorder();
        }
    }

    /// Not capturing: a recorder that was never started (it has nothing to save).
    fn idle_recorder(&mut self) {
        self.rec = Recorder::new(&self.cfg, &self.ff);
        self.rec.set_status("waiting");
        self.capturing = false;
    }

    /// Once a second: which app is in front, and is it a game?
    fn watch_games(&self) {
        let post = self.post.clone();
        std::thread::spawn(move || {
            let (me, mut names) = (std::process::id(), HashMap::<String, String>::new());
            let mut called = (0, String::new(), String::new()); // (pid, title, the name for its clips)
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let h = win::foreground();
                let (pid, path) = win::window_exe(h);
                if pid == me {
                    post.run(|a| a.game_tick(None)); // Echo's own window
                    continue;
                }
                let stem = win::stem_of(&path).to_lowercase();
                let title = win::title(h);
                if (called.0, &called.1) != (pid, &title) {
                    called = (pid, title.clone(), win::name_from(&path, &title));
                }
                let clips = called.2.clone();
                let name = if win::is_java(&stem) {
                    win::app_name(h) // (every Java game is the same .exe)
                } else {
                    if !path.is_empty() && !names.contains_key(&stem) {
                        names.insert(stem.clone(), win::name_from(&path, ""));
                    }
                    names.get(&stem).cloned().unwrap_or_default()
                };
                post.run(move |a| {
                    // a protected game (anti-cheat) won't say what it is: go by its window
                    let game = if path.is_empty() { win::covers_screen(h) } else { win::is_game(&path, h, &a.cfg.list("game_apps"), &a.cfg.list("not_game_apps")) };
                    // (what this game is called in the list of answers; every Java game is the same .exe)
                    let key = if win::is_java(&stem) { name.to_lowercase() } else { stem.clone() };
                    a.note_game(h, pid, game, clips);
                    a.game_tick(Some((LastApp { stem, game, name: name.clone(), path }, pid)));
                    let help = game && a.capturing && a.cfg.b("unfreeze_games") && !a.cfg.list("opengl_off").contains(&key);
                    let screen = a.cfg.i("monitor");
                    a.unstick.tick(h, pid, help, || win::screen_or_main(screen));
                    if h != 0 {
                        a.opengl_question(key, name, game);
                    }
                });
            }
        });
    }

    /// An NVIDIA card with no game on it: previews may use its video chip. (A running game gets the card to itself.)
    pub fn card_is_free(&self) -> bool {
        static NVIDIA: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let there = |f: &str| std::path::Path::new(&std::env::var("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32").join(f).exists();
        *NVIDIA.get_or_init(|| there("nvcuvid.dll") && there("nvcuda.dll")) && !self.game_pid.is_some_and(win::process_alive)
    }

    /// Once a second: ask about a game that was made shorter, but only once you're out of it.
    fn opengl_question(&mut self, key: String, name: String, game: bool) {
        if self.unstick.helped() && !key.is_empty() && self.ask_gl.is_none() && !self.asked_gl.contains(&key) && !self.cfg.list("opengl_on").contains(&key) {
            let name = if name.is_empty() || name == "Desktop" { "this game".into() } else { name };
            self.ask_gl = Some(AskGl { key, name, left: None, card: None });
            return;
        }
        let Some(q) = &mut self.ask_gl else { return };
        if game {
            // playing (again): never over a game
            q.left = None;
            if let Some(c) = q.card.take() {
                self.dismiss(c);
            }
            return;
        }
        if let Some(c) = q.card {
            if !self.toasts.is_up(c) {
                // no answer: leave it at that until Echo starts again
                self.asked_gl.extend(self.ask_gl.take().map(|q| q.key));
            }
            return;
        }
        if q.left.get_or_insert_with(Instant::now).elapsed().as_secs() >= 3 && self.ov.is_none() {
            let (key, name) = (q.key.clone(), q.name.clone());
            let id = Toasts::ask_opengl(self, key, &name);
            if let Some(q) = &mut self.ask_gl {
                q.card = Some(id);
            }
        }
    }

    pub fn opengl_answer(&mut self, key: String, yes: bool) {
        self.ask_gl = None;
        let mut c = self.cfg.clone();
        let k = if yes { "opengl_on" } else { "opengl_off" };
        let mut v = c.list(k);
        v.retain(|a| *a != key);
        v.push(key.clone());
        c.set(k, v);
        self.set_cfg(c);
        self.save_cfg();
        info!("full-screen OpenGL recording stays {} for {key} (set by the user)", if yes { "on" } else { "off" });
        if !yes {
            self.toast("Turned off for this game", "To record it, play in borderless or windowed mode", Look::icon(icon::GAME).ms(6000));
        }
    }

    /// Once a second: remember which game is on the screen.
    fn note_game(&mut self, h: isize, pid: u32, game: bool, name: String) {
        if game {
            self.game_shown = (name != "Desktop").then_some((h, pid, name));
        }
        // a chat clicked on another screen: the game still shows
        let shows = |g: isize| game || h != 0 && win::covers_screen(g) && win::on_other_screens(g, h);
        if let Some((_, pid, name)) = self.game_shown.as_ref().filter(|g| shows(g.0)) {
            self.played.saw(*pid, name.clone(), now());
        }
    }

    fn game_tick(&mut self, front: Option<(LastApp, u32)>) {
        self.look_at_screen();
        let always = !self.cfg.games_only();
        let Some((app, pid)) = front else {
            if always && !self.capturing && !self.stopping {
                info!("capture starts (always on)");
                self.start_recorder();
            }
            return;
        };
        let (game, stem) = (app.game, app.stem.clone());
        if !win::is_desktop(&stem) {
            self.last_app = Some(app);
        }
        if game {
            if self.game_streak == 0 || self.game_pid != Some(pid) {
                info!("game in front: {} (pid {pid})", if stem.is_empty() { "(protected)" } else { &stem });
            }
            self.game_streak += 1;
            self.last_game = Some(Instant::now());
            self.game_pid = Some(pid);
        } else {
            if self.game_streak > 0 {
                info!("game left the front (now {stem})");
            }
            self.game_streak = 0;
        }
        // Quit to desktop: the game is gone, so stop now. Alt-tab (the game still runs): keep capturing for
        // 30 seconds, so coming straight back doesn't lose the buffer.
        if let Some(p) = self.game_pid.filter(|p| !game && self.capturing && !win::process_alive(*p)) {
            info!("the game closed (pid {p})");
            self.game_pid = None;
            self.last_game = None;
        }
        let recent = self.last_game.is_some_and(|t| t.elapsed().as_secs() < 30);
        let want = always || self.rec.rec_start().is_some() || self.game_streak >= 2 || (self.capturing && recent);
        if want && !self.capturing && !self.stopping {
            info!("capture starts ({})", if game { &stem } else { "always on" });
            self.start_recorder();
        } else if !want && self.capturing && self.ov.is_none() && !self.busy_saving() {
            self.stop_capture();
        }
    }

    /// No game (closed, or not in front for 30 s): stop capturing and empty the buffer.
    fn stop_capture(&mut self) {
        info!("capture paused");
        let (rec, post) = (self.rec.clone(), self.post.clone());
        self.stopping = true;
        self.idle_recorder();
        std::thread::spawn(move || {
            rec.stop();
            let _ = std::fs::remove_dir_all(buffer_root());
            post.run(|a| a.stopping = false);
        });
    }

    pub fn nothing_to_save(&mut self) {
        self.toast("Nothing to save yet", "Echo keeps gameplay only while you play a game.", Look::icon(icon::HISTORY).ms(4500));
    }

    /// For the tray menu: (counts as a game, name) of the last app in front.
    pub fn game_choice(&self) -> Option<(bool, String)> {
        self.last_app.as_ref().filter(|a| self.cfg.games_only() && !a.path.is_empty()).map(|a| (a.game, a.name.clone()))
    }

    pub fn tray_toggle_game(&mut self) {
        let Some(l) = &mut self.last_app else { return };
        let (stem, name, game) = (l.stem.clone(), l.name.clone(), l.game);
        l.game = !game;
        let mut c = self.cfg.clone();
        for (k, add) in [("game_apps", !game), ("not_game_apps", game)] {
            let mut v = c.list(k);
            v.retain(|a| *a != stem);
            if add {
                v.push(stem.clone());
            }
            v.sort();
            c.set(k, v);
        }
        self.set_cfg(c);
        self.save_cfg();
        if game {
            self.last_game = None; // stop now, not after the usual while for coming back to a game
        }
        info!("{stem} is {} a game (set by the user)", if game { "not" } else { "now" });
        let (a, b) = if game { (format!("{name} isn't a game"), "Echo won't capture while it's in front.") } else { (format!("{name} counts as a game"), "Echo captures while it's in front.") };
        self.toast(&a, b, Look::icon(icon::GAME).ms(4000));
    }

    /// Tell the user once recording has really begun (or that it couldn't).
    fn check_started(&mut self, tries: u32) {
        let st = self.rec.status();
        self.hello = if st == "waiting" {
            self.toast(&format!("{APP} is ready"), "It starts capturing when you play a game", Look::echo().ms(5500))
        } else if let Some(e) = st.strip_prefix("error: ") {
            self.toast("Capture isn't running", e, Look::error().ms(10000))
        } else if st == "recording" && !self.rec.segments().is_empty() {
            let keys = self.pretty_hotkey();
            self.toast(&format!("{APP} is capturing"), &format!("Press {keys} to open the menu"), Look::echo().ms(5500))
        } else if tries < 60 {
            self.after(500, move |a| a.check_started(tries + 1));
            return;
        } else {
            0
        };
        *self.started.0.lock().unwrap() = true;
        self.started.1.notify_all();
        self.trim_memory();
    }

    // -- shortcuts ------------------------------------------------------------------------
    pub fn register_hotkeys(&mut self) {
        if let Some(id) = self.keys_retry.take() {
            self.cancel(id);
        }
        let mut plan: Vec<(&'static str, String)> = ["menu_hotkey", "screenshot_hotkey", "quick_clip_hotkey"].iter().map(|k| (*k, self.cfg.s(k).to_string())).filter(|p| !p.1.is_empty()).collect();
        self.menu_stand_in = None;
        let bad = plan.iter().any(|p| p.0 == "menu_hotkey" && win::parse_keys(&p.1).is_none() && p.1 != MENU_KEYS);
        if bad {
            // keys Windows doesn't know: the standard ones for now, only in this session. Your choice stays saved,
            // and Echo keeps trying it.
            plan[0].1 = MENU_KEYS.into();
            self.menu_stand_in = Some(MENU_KEYS.into());
            self.keys_retry = Some(self.after(30000, |a| a.register_hotkeys()));
        }
        let (post, map) = (self.post.clone(), plan.clone());
        let refused = self.hotkeys.start(
            plan.iter().map(|p| p.1.clone()).collect(),
            Arc::new(move |keys: &str| {
                if KEYS_PAUSED.load(SeqCst) {
                    return;
                }
                let Some(what) = map.iter().find(|m| m.1 == keys).map(|m| m.0) else { return };
                let post = post.clone();
                std::thread::spawn(move || {
                    let p = Press::new(what == "screenshot_hotkey" || !MENU_OPEN.load(SeqCst));
                    post.run(move |a| match what {
                        _ if a.quitting => {}
                        "menu_hotkey" => a.toggle_menu(p),
                        "screenshot_hotkey" => a.save_screenshot(p),
                        _ => {
                            let sec = a.cfg.i("quick_clip_seconds");
                            a.save_clip(p, sec)
                        }
                    });
                });
            }),
        );
        if !refused.is_empty() {
            warn!("can't use these shortcuts: {refused:?}");
        }
        if bad && !self.keys_warned {
            self.keys_warned = true;
            let keys = self.pretty_hotkey();
            self.toast("Your menu shortcut didn't work", &format!("Using {keys} for now. Pick new keys in Settings."), Look::error().color(AMBER).ms(8000));
        } else if !bad {
            self.keys_warned = false;
        }
        info!("shortcuts: {plan:?}");
    }

    pub fn menu_stand_in(&self) -> &str {
        self.menu_stand_in.as_deref().unwrap_or("")
    }

    pub fn pretty_hotkey(&self) -> String {
        pretty_keys(self.menu_stand_in.as_deref().unwrap_or(self.cfg.s("menu_hotkey")))
    }

    // -- saving ------------------------------------------------------------------------------
    /// The main screen can get another size while Echo runs (a game in full screen, another monitor, Windows' settings).
    fn look_at_screen(&mut self) {
        let now = screen_now();
        if now == (self.sw, self.sh, self.scale) || self.ov.as_ref().is_some_and(|o| o.modal) {
            return;
        }
        info!("the main screen is {}x{} at {:.0}% now", now.0, now.1, now.2 * 100.0);
        (self.sw, self.sh, self.scale) = now;
        Toasts::screen_changed(self);
        if let Some(p) = self.ov.as_ref().map(|o| o.press.clone()) {
            self.with_ov(|o, a| o.close(a, false));
            Overlay::open(self, p); // (it was made for the other size)
            MENU_OPEN.store(true, SeqCst);
        }
    }

    pub fn toggle_menu(&mut self, p: Arc<Press>) {
        if self.ov.is_some() {
            self.with_ov(|o, a| o.close(a, true));
        } else {
            self.look_at_screen();
            Overlay::open(self, p);
            MENU_OPEN.store(true, SeqCst);
        }
    }

    pub fn show_error(&mut self, title: &str, e: &str) {
        error!("{title}: {e}");
        let text = if e.contains("No space left") {
            "The drive is full. Free up some space, then try again."
        } else if win::re!(r"@ [0-9a-fA-F]{8,}\]|ffmpeg failed|Invalid data|Error opening|Conversion failed").is_match(e) {
            "Something went wrong while writing the file. Try again in a moment." // (the details are in the log)
        } else {
            e
        };
        self.toast(title, &text.chars().take(160).collect::<String>(), Look::error().ms(8000));
    }

    fn saved_one(&mut self) {
        self.saving = self.saving.saturating_sub(1);
        self.apply_pending();
        self.trim_memory();
    }

    pub fn save_screenshot(&mut self, p: Arc<Press>) {
        self.saving += 1;
        let (rec, capturing, cfg, g, post) = (self.rec.clone(), self.capturing, self.cfg.clone(), self.gallery.clone(), self.post.clone());
        std::thread::spawn(move || {
            let r = (|| {
                let out = out_path(&cfg, &p.app, p.t, "png", ""); // (here, not on the main loop: the drive may be asleep)
                let img = p.take_shot();
                let black = img.as_ref().is_none_or(|i| i.black);
                let from_video = black && capturing && !rec.segments().is_empty();
                if img.is_none() && !from_video {
                    return Err("The screen couldn't be read.".to_string());
                }
                save_safely(&cfg, out, |path| {
                    // exclusive-fullscreen games can come out black: use the video buffer instead
                    if from_video {
                        match write_whole(path, |tmp| rec.frame_at(p.t, tmp)) {
                            Ok(()) => return Ok(crate::img::open(path).ok().map(|i| i.thumb(crate::media::THUMB))),
                            Err(e) => warn!("couldn't take it from the video ({e}); saving the screen as it was grabbed"),
                        }
                    }
                    let i = img.as_ref().ok_or("The screen couldn't be read.")?;
                    write_whole(path, |tmp| std::fs::write(tmp, &i.png).map_err(|e| why(&e)))?;
                    Ok(p.thumb())
                })
            })();
            match r {
                Ok((thumb, saved, here)) => {
                    g.prime(&saved, thumb, 0.0);
                    post.run(move |a| {
                        a.toast("Screenshot saved", if here { "Save drive not found · saved on this PC" } else { "" }, Look::icon(icon::CAMERA).click(Click::Reveal(saved)));
                    });
                }
                Err(e) => post.run(move |a| a.show_error("Couldn't save screenshot", &e)),
            }
            post.run(App::saved_one);
        });
    }

    pub fn save_clip(&mut self, p: Arc<Press>, sec: i64) {
        if !self.capturing {
            return self.nothing_to_save();
        }
        let toast = self.toast("Saving video clip…", &format!("Last {}", say_length(sec)), Look::icon(icon::VIDEO).busy());
        self.saving += 1;
        // the buffer as it is now (a settings change can't swap it mid-save)
        let (rec, cfg, g, post, ff) = (self.rec.clone(), self.cfg.clone(), self.gallery.clone(), self.post.clone(), self.ff.clone());
        let from = p.t - rec.buffered_seconds(p.t).min(sec as f64);
        let app = self.played.mostly(from, p.t).unwrap_or_else(|| p.app.clone());
        std::thread::spawn(move || {
            let out = out_path(&cfg, &app, p.t, "mp4", "");
            match save_safely(&cfg, out, |path| rec.export(p.t - sec as f64, p.t, path)) {
                Ok((dur, saved, here)) => {
                    let mut sub = clock(dur);
                    if dur < sec as f64 - recorder::SEG {
                        sub += "  ·  all that was recorded so far";
                    }
                    if here {
                        sub += "  ·  save drive not found, saved on this PC";
                    }
                    let thumb = p.thumb().or_else(|| media::frame_at(&ff, &saved, dur - 0.5, false, media::Colors::Bt709));
                    g.prime(&saved, thumb, dur);
                    post.run(move |a| {
                        a.set_toast(toast, "Video clip saved", &sub, Look::icon(icon::VIDEO).click(Click::Reveal(saved)));
                    });
                }
                Err(e) => post.run(move |a| {
                    a.dismiss(toast);
                    a.show_error("Couldn't save video clip", &e);
                }),
            }
            p.take_shot(); // (not needed any more: free it)
            post.run(App::saved_one);
        });
    }

    /// `from_menu`: when the menu was opened to do this (it may be in the video: cut it out).
    pub fn toggle_recording(&mut self, from_menu: Option<f64>) {
        let Some(start) = self.rec.rec_start() else {
            if !self.capturing {
                // waiting for a game: start capturing for this recording
                if self.stopping {
                    self.toast("One moment", "Echo is still pausing. Try again in a second.", Look::icon(icon::RECORD).ms(2500));
                    return;
                }
                self.start_recorder();
            }
            let t = now() + if from_menu.is_some() { 0.6 } else { 0.0 };
            self.rec.set_rec_start(Some(t));
            Toasts::set_recording(self, Some(t));
            let keys = self.pretty_hotkey();
            self.toast("Recording", &format!("{keys} › Stop recording to finish"), Look::icon(icon::RECORD).color(RED).ms(4000));
            return;
        };
        let end = from_menu.unwrap_or_else(now).max(start);
        let rec = self.rec.clone();
        rec.protect_from(start); // keep the pieces until it's saved
        rec.set_rec_start(None);
        Toasts::set_recording(self, None);
        let toast = self.toast("Saving recording…", &clock(end - start), Look::icon(icon::VIDEO).busy());
        let app = self.played.mostly(start, end).unwrap_or_else(|| win::app_name(win::foreground()));
        let (cfg, g, post, ff) = (self.cfg.clone(), self.gallery.clone(), self.post.clone(), self.ff.clone());
        std::thread::spawn(move || {
            let out = out_path(&cfg, &app, start, "mp4", " (recording)");
            match save_safely(&cfg, out, |path| rec.export(start, end, path)) {
                Ok((dur, saved, here)) => {
                    g.prime(&saved, media::frame_at(&ff, &saved, dur - 0.5, false, media::Colors::Bt709), dur);
                    let sub = clock(dur) + if here { "  ·  save drive not found, saved on this PC" } else { "" };
                    post.run(move |a| {
                        a.set_toast(toast, "Recording saved", &sub, Look::icon(icon::VIDEO).click(Click::Reveal(saved)));
                    });
                }
                Err(e) => post.run(move |a| {
                    a.dismiss(toast);
                    a.show_error("Couldn't save recording", &e);
                }),
            }
            rec.unprotect(start);
            post.run(App::apply_pending);
        });
    }

    pub fn busy_saving(&self) -> bool {
        self.saving > 0 || self.rec.protected()
    }

    /// Store the settings in use, and with them the changes that wait for a recording to end.
    pub fn save_cfg(&self) {
        let mut c = self.cfg.clone();
        for (k, v) in &self.pending {
            c.set(k, v.clone());
        }
        c.save();
    }

    /// Video settings changed during a recording: put them into effect now it's saved.
    pub fn apply_pending(&mut self) {
        if !self.pending.is_empty() && self.rec.rec_start().is_none() && !self.busy_saving() && !self.quitting {
            info!("applying settings changed meanwhile: {:?}", self.pending);
            self.pending.clear();
            self.reload();
        }
    }

    pub fn reload(&mut self) {
        let c = Cfg::load();
        set_theme(c.s("menu_style"));
        self.set_cfg(c);
        self.rec.stop();
        self.capture_again();
        self.register_hotkeys();
    }

    // -- from the tray and Settings ------------------------------------------------------------
    pub fn tray_open_menu(&mut self) {
        if self.ov.is_none() {
            let p = Press::new(true);
            self.toggle_menu(p);
        }
        self.hold_focus();
    }

    pub fn tray_open_settings(&mut self) {
        if self.ov.is_none() {
            let p = Press::new(true);
            self.toggle_menu(p);
        }
        self.with_ov(|o, a| o.to_settings(a));
        self.hold_focus();
    }

    /// Opened from the tray: make sure the menu really has the keyboard, a moment after Windows has finished
    /// moving focus around.
    fn hold_focus(&mut self) {
        for ms in [80, 250] {
            self.after(ms, |a| a.with_ov(|o, _| o.refocus()));
        }
    }

    pub fn tray_open_folder(&mut self) {
        win::open(&videos_folder(&self.cfg).display().to_string());
    }

    pub fn open_link(&mut self, url: &str) {
        self.with_ov(|o, a| o.close(a, false)); // the browser comes to the front (no taskbar flash)
        win::open(url);
    }

    /// Look for a newer Echo now and say what was found.
    pub fn check_updates(&mut self) {
        if self.updating || self.checking {
            return;
        }
        if self.update.is_some() {
            return self.open_update_card();
        }
        self.checking = true;
        let t = self.toast("Checking for updates…", &format!("You have Echo {VERSION}"), Look::icon(icon::UPDATE).ms(0));
        let post = self.post.clone();
        std::thread::spawn(move || {
            let r = net::fetch_update();
            post.run(move |a| {
                a.checking = false;
                match r {
                    Err(e) => {
                        info!("update check failed: {e}");
                        a.set_toast(t, "Couldn't check for updates", "Check your internet connection and try again.", Look::error().ms(5000));
                    }
                    Ok(Some(u)) if net::newer(&u.version) => {
                        info!("update available: {}", u.version);
                        a.dismiss(t);
                        a.update = Some(u);
                        a.open_update_card(); // you asked: show what's new straight away
                    }
                    Ok(_) => {
                        a.set_toast(t, "Echo is up to date", &format!("You have the newest version ({VERSION})."), Look::icon(icon::DONE).ms(4000));
                    }
                }
            });
        });
    }

    /// What changed in the version you have, as a page over Settings.
    pub fn whats_new(&mut self) {
        self.tray_open_settings();
        if let Some(c) = net::kept_news() {
            return self.with_ov(|o, _| o.show_news(Some(Ok(c)))); // no waiting, no internet needed
        }
        self.with_ov(|o, _| o.show_news(None));
        if std::mem::replace(&mut self.news_busy, true) {
            return;
        }
        let post = self.post.clone();
        std::thread::spawn(move || {
            let r = net::fetch_news();
            if let Err(e) = &r {
                info!("couldn't read what's new: {e}");
            }
            post.run(move |a| {
                a.news_busy = false;
                a.with_ov(|o, _| {
                    if o.news_open() {
                        o.show_news(Some(r));
                    }
                });
            });
        });
    }

    /// One text file on the desktop, shown in its folder.
    pub fn save_report(&mut self) {
        if std::mem::replace(&mut self.reporting, true) {
            return;
        }
        self.with_ov(|o, a| o.close(a, false));
        let toast = self.toast("Making your report…", "This can take a moment", Look::icon(icon::NEWS).busy());
        let r = &self.rec;
        let state = format!("capturing: {}, recorder: {}, encoder: {}, buffered: {:.0} s", self.capturing, r.status(), r.encoder(), r.buffered_seconds(now()));
        let (cfg, g, ff, post) = (self.cfg.clone(), self.gallery.clone(), self.ff.clone(), self.post.clone());
        std::thread::spawn(move || {
            let desk = win::known_folder(&win::FOLDER_DESKTOP).unwrap_or_else(home);
            let out = desk.join(format!("Echo report {}.txt", stamp(now())));
            let r = report::make(&out, &cfg, &ff, &videos_folder(&cfg), &g.newest_clips(4), &state);
            post.run(move |a| {
                a.reporting = false;
                match r {
                    Ok(()) => {
                        win::reveal(&out);
                        a.set_toast(toast, "Report saved on your desktop", "Send that file to whoever is helping you", Look::icon(icon::NEWS).click(Click::Reveal(out)));
                    }
                    Err(e) => {
                        a.dismiss(toast);
                        a.show_error("Couldn't make the report", &e);
                    }
                }
            });
        });
    }

    /// Quit, but never in the middle of saving: a recording still running is stopped and saved first.
    pub fn quit(&mut self) {
        if std::mem::replace(&mut self.quitting, true) {
            return;
        }
        self.with_ov(|o, a| o.close(a, true));
        if self.rec.rec_start().is_some() {
            self.toggle_recording(None);
        }
        self.quit_when_saved(Instant::now(), false);
    }

    fn quit_when_saved(&mut self, since: Instant, told: bool) {
        if self.busy_saving() && since.elapsed().as_secs() < 900 {
            if !told {
                self.toast("Finishing your save…", "Echo closes as soon as it's done", Look::icon(icon::VIDEO).busy());
            }
            self.after(200, move |a| a.quit_when_saved(since, true));
            return;
        }
        self.shut_down();
        self.done = true;
    }

    fn shut_down(&mut self) {
        self.unstick.put_back(true);
        self.rec.stop();
        self.hotkeys.stop();
        self.tray.hide();
        let _ = std::fs::remove_dir_all(buffer_root());
    }

    // -- updates ----------------------------------------------------------------------------------
    /// Shortly after start (once "Echo is capturing" is up), then once a day. Nothing about you is sent: Echo only
    /// reads the latest version number.
    fn start_update_checks(&self) {
        if net::feed().is_empty() {
            return;
        }
        let (post, started) = (self.post.clone(), self.started.clone());
        std::thread::spawn(move || {
            let _ = started.1.wait_timeout_while(started.0.lock().unwrap(), Duration::from_secs(45), |s| !*s);
            std::thread::sleep(Duration::from_secs(1));
            net::clean_old_updates();
            loop {
                if shared_cfg().b("check_updates") {
                    match net::fetch_update() {
                        Ok(Some(u)) if net::newer(&u.version) => {
                            info!("update available: {}", u.version);
                            post.run(|a| a.update_found(u));
                        }
                        Ok(_) => {}
                        Err(e) => info!("update check failed: {e}"),
                    }
                }
                std::thread::sleep(Duration::from_secs(24 * 3600));
            }
        });
    }

    fn update_found(&mut self, u: Update) {
        if self.updating {
            return;
        }
        self.update = Some(u.clone());
        if self.toasts.card_open() {
            return;
        }
        if self.toasts.is_up(self.hello) {
            self.after(500, |a| a.update_found(u)); // right after "Echo is capturing" goes
            return;
        }
        self.toast(&format!("Echo {} is available", u.version), "Click to see what's new", Look::icon(icon::UPDATE).ms(7000).click(Click::UpdateCard));
    }

    pub fn open_update_card(&mut self) {
        if let Some(u) = self.update.clone().filter(|_| !self.updating) {
            Toasts::show_card(self, u);
        }
    }

    /// `card`: the update card that was clicked; it shrinks into the download notice.
    pub fn install_update(&mut self, card: u64) {
        let Some(u) = self.update.clone().filter(|_| !self.updating) else { return self.dismiss(card) };
        if self.rec.rec_start().is_some() {
            Toasts::shrink(self, card, "Stop your recording first", "Then update from the tray menu.", Look::error().ms(5000));
            return;
        }
        self.updating = true;
        let title = format!("Updating Echo to {}", u.version);
        self.update_toast = Toasts::shrink(self, card, &title, "Downloading...", Look::icon(icon::UPDATE).busy().progress(0.0));
        info!("downloading update {} from {}", u.version, u.url);
        let post = self.post.clone();
        std::thread::spawn(move || {
            let mut last = None::<Instant>;
            let r = net::download(&u, |got, total| {
                if last.is_none_or(|l| l.elapsed().as_millis() >= 250) || got == total {
                    last = Some(Instant::now());
                    let mb = |v: u64| v as f64 / 1e6;
                    let sub = if total > 0 { format!("Downloading... {}%  ({:.0} of {:.0} MB)", got * 100 / total, mb(got), mb(total)) } else { format!("Downloading... {:.0} MB", mb(got)) };
                    let title = title.clone();
                    post.run(move |a| a.say_update(&title, &sub, got as f32 / total.max(1) as f32));
                }
            });
            post.run(move |a| match r {
                Ok(path) => a.install_downloaded(title, path),
                Err(e) => {
                    error!("update download failed: {e}");
                    a.updating = false;
                    let e = if e.ends_with('.') { &e } else { "Check your internet connection." };
                    a.set_toast(a.update_toast, "Couldn't update Echo", &format!("{e} Try again from the tray menu."), Look::error().ms(8000));
                }
            });
        });
    }

    fn say_update(&mut self, title: &str, sub: &str, frac: f32) {
        // (if the notice was clicked away, this brings back one fresh notice)
        self.update_toast = self.set_toast(self.update_toast, title, sub, Look::icon(icon::UPDATE).busy().progress(frac));
    }

    fn install_downloaded(&mut self, title: String, path: PathBuf) {
        if self.rec.rec_start().is_some() {
            // a recording started during the download: don't cut it off
            self.updating = false;
            self.set_toast(self.update_toast, "Update downloaded", "Stop your recording, then update from the tray menu.", Look::icon(icon::UPDATE).ms(6000));
            return;
        }
        if self.busy_saving() {
            self.say_update(&title, "Finishing your save first…", 1.0);
            self.after(300, |a| a.install_downloaded(title, path));
            return;
        }
        self.say_update(&title, "Installing. Echo will be back in a few seconds.", 1.0);
        self.after(1200, move |a| {
            if a.rec.rec_start().is_some() || a.busy_saving() {
                a.install_downloaded(title, path); // something began in that moment: that goes first
            } else {
                a.run_installer(path);
            }
        });
    }

    /// Close Echo, then let the installer replace it (silently) and start the new Echo.
    fn run_installer(&mut self, path: PathBuf) {
        use std::os::windows::process::CommandExt;
        info!("installing update from {}", path.display());
        self.with_ov(|o, a| o.keep_settings(a));
        self.shut_down();
        // Started through "cmd /c start" so the installer isn't Echo's child: it closes Echo together with
        // everything Echo started.
        let dir = net::update_dir();
        let cmd = format!("/d /c start \"\" \"{}\" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /UPDATED=1 \"/LOG={}\"", path.display(), dir.join("install-log.txt").display());
        match Command::new("cmd.exe").raw_arg(cmd).creation_flags(NO_WINDOW).current_dir(&dir).spawn() {
            Ok(_) => std::process::exit(0),
            Err(e) => {
                self.updating = false;
                self.capture_again();
                self.register_hotkeys();
                self.tray.show();
                self.set_toast(self.update_toast, "Couldn't update Echo", &e.to_string(), Look::error().ms(8000));
            }
        }
    }
}
