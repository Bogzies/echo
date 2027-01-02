// Echo - Copyright (C) 2026 Bogzies and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! The menu at the bottom of the screen: Create, recent gameplay, the preview and delete. (Settings is in
//! settings.rs, Edit in edit.rs, the title box in title.rs: all parts of the same menu.)
use crate::app::{free_name, App, Press};
use crate::config::*;
use crate::fly::{Fly, Pic, Rect};
use crate::img::*;
use crate::media::{self, Cap, Pixels, Player, Recycle};
use crate::recorder;
use crate::rise::Rise;
use crate::settings::Panel;
use crate::text::{font, Kind::*, A};
use crate::theme::*;
use crate::toast::{in_box, line_w, Click, Look};
use crate::win::{self, re, Ev, Layer, Win};
use crate::{error, info, warn};
use chrono::{DateTime, Local, NaiveDateTime};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;

#[path = "edit.rs"]
mod edit;
#[path = "title.rs"]
mod title;
#[path = "shelf.rs"]
mod shelf;

type Box4 = (i32, i32, i32, i32);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Main,
    Clips,
    Viewer,
    Confirm,
    Edit,
    EditAsk,
    Settings,
    Shelf, // all captures in a row
}
use Mode::*;

#[derive(Clone)]
enum Act {
    Shot,
    Clips,
    Record,
    Folder,
    Settings,
    SeeAll,
    Clip(i64),
    BackToMain,
    View(Cap),
    Edit,
    Copy,
    Confirm,
    Reveal,
    LeaveViewer,
    Delete,
    KeepIt,
    AskSave,
    SaveEdit(bool),
    BackToEdit,
    DropEdit,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Button,
    Thumb,
    More, // "See all", next to the title over the picture
    Gear,
}

struct Item {
    icon: String,
    label: String,
    sub: String,
    act: Act,
    glyph: bool, // an icon (not text) in the circle
    dim: bool,
    color: Option<Rgba>,
    kind: Kind,
}

fn item(icon: &str, label: &str, act: Act) -> Item {
    Item { icon: icon.into(), label: label.into(), sub: String::new(), act, glyph: true, dim: false, color: None, kind: Kind::Button }
}
impl Item {
    fn sub(mut self, s: &str) -> Item {
        self.sub = s.into();
        self
    }
    fn red(mut self) -> Item {
        self.color = Some(RED);
        self
    }
    fn cap(&self) -> Option<&Cap> {
        if let Act::View(c) = &self.act { Some(c) } else { None }
    }
}

/// Which item to select when the first row is shown again.
enum Pick {
    Default,
    Gear,
    More,
    Clips,
    Cap(PathBuf),
    Label(String),
}

/// The big preview in the middle of the screen. Video pictures go straight into the window's own pixels, so
/// playback is smooth without redrawing the whole window.
struct Preview {
    win: Win,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    vx: i32, // where the video starts, inside the window
    vy: i32,
    vw: i32,
    vh: i32,
    frame: Option<Pixels>,
    other: Option<(Pixels, (i32, i32))>, // newer than `frame`, made for a preview of this other size: resized only once it's drawn here
    over: Option<(Vec<u8>, i32, i32, i32, i32)>, // controls on top: premultiplied BGRA, x, y, w, h
    corner: Vec<u8>,                             // the video's rounded corner (one, top left), as a mask
    r: i32,
    under: [[u8; 4]; 2], // the frame's colour under the video's corners: at the top, at the bottom
    pad: i32,       // the frame around it
    marks: Marks,
    quiet: bool,    // not on show yet (the video is still flying in): don't draw
}

/// Edit's frames on the picture: the part that stays (the rest is dark; how dark), and frames to drag.
#[derive(Clone, Default, PartialEq)]
struct Marks {
    keep: Option<(Box4, bool)>,
    frames: Vec<(Box4, bool)>, // where, and with thirds inside
    line: i32,
}

/// The frame and shadow around a preview of one size: slow to draw, so it's kept, and Edit's is drawn before it's needed.
struct Frame {
    size: (i32, i32), // of the video
    w: i32,
    h: i32,
    m: i32,       // the shadow around it
    hole: Box4,  // where the video goes: isn't kept
    back: [[u8; 4]; 2], // the colour there, at the top and at the bottom
    px: Vec<u8>, // premultiplied BGRA, without the hole
}

impl Frame {
    fn new(s: f32, vw: i32, vh: i32) -> Frame {
        let px = |v: f32| (v * s) as i32;
        let (pad, r) = (px(10.0), px(20.0) as f32);
        let blur = px(14.0).max(2);
        let m = blur * 3;
        let (cw, ch) = (vw + 2 * pad, vh + 2 * pad);
        let (w, h) = (cw + 2 * m, ch + 2 * m);
        let mut chrome = Image::new(w, h, [0; 4]);
        chrome.paste(&shadow(cw, ch, r, blur, 170), 0, px(8.0));
        chrome.paste(&rrect(cw, ch, r, card(255), Some(fg(34)), line_w(s, 1.0)), m, m);
        let (mut px, hole) = (vec![0; w as usize * 4], (m + pad, m + pad, m + pad + vw, m + pad + vh));
        for row in chrome.px.chunks_exact_mut(w as usize * 4) {
            premul_bgra(row, &mut px); // (in place: a second one of these is 17 MB)
            row.copy_from_slice(&px);
        }
        let back = [hole.1, hole.3 - 1].map(|y| std::array::from_fn(|i| chrome.px[((y * w + hole.0) * 4) as usize + i]));
        let mut f = Frame { size: (vw, vh), w, h, m, hole, back, px: vec![] };
        let parts = f.parts();
        f.px.reserve_exact(parts.iter().map(|r| r.len()).sum());
        parts.into_iter().for_each(|r| f.px.extend_from_slice(&chrome.px[r]));
        f
    }

    /// The bytes around the hole, piece by piece.
    fn parts(&self) -> Vec<std::ops::Range<usize>> {
        let (row, (x0, y0, x1, y1)) = (self.w as usize * 4, self.hole);
        let (x0, y0, x1, y1) = (x0 as usize * 4, y0 as usize, x1 as usize * 4, y1 as usize);
        let sides = (y0..y1).flat_map(|y| [y * row..y * row + x0, y * row + x1..(y + 1) * row]);
        std::iter::once(0..y0 * row).chain(sides).chain(std::iter::once(y1 * row..self.h as usize * row)).collect()
    }

    fn draw(&self, p: &mut [u8]) {
        let mut from = 0;
        for r in self.parts() {
            let n = r.len();
            p[r].copy_from_slice(&self.px[from..from + n]);
            from += n;
        }
        let (row, (x0, y0, x1, y1)) = (self.w as usize * 4, self.hole);
        for y in y0 as usize..y1 as usize {
            p[y * row + x0 as usize * 4..y * row + x1 as usize * 4].chunks_exact_mut(4).for_each(|q| q.copy_from_slice(&self.back[0]));
        }
    }
}

impl Preview {
    fn new(s: f32, f: &Frame, cx: i32, bottom: i32) -> Preview {
        let px = |v: f32| (v * s) as i32;
        let (pad, (vw, vh), w, h) = (px(10.0), f.size, f.w, f.h);
        let win = Layer::new(false, true);
        win.pixels(w, h, |p| f.draw(p));
        let (vx, vy) = (f.m + pad, f.m + pad);
        let vr = px(12.0);
        let mask = rrect_raw(vr * 4, vr * 4, vr as f32, WHITE, None, 0.0); // (only its corner counts)
        let corner = (0..vr).flat_map(|y| (0..vr).map(move |x| (x, y))).map(|(x, y)| mask.get(x, y)[3]).collect();
        let c = Preview { x: cx - w / 2, y: bottom - h, win, w, h, vx, vy, vw, vh, frame: None, other: None, over: None, corner, r: vr, under: f.back, pad, marks: Marks::default(), quiet: false };
        c.win.x.set(c.x);
        c.win.y.set(c.y);
        c // (not drawn yet)
    }

    fn put(&mut self, f: Option<Pixels>) {
        if f.as_ref().is_some_and(|f| !f.fits(self.vw, self.vh)) {
            return; // made for a preview of another size (Edit's is smaller), and only ready now
        }
        (self.frame, self.other) = (f, None);
        self.refresh();
    }

    /// Show a picture made for a preview of another size. While this one isn't on show, resizing it can wait.
    fn put_from(&mut self, f: Pixels, size: (i32, i32)) {
        self.other = Some((f, size));
        if !self.quiet {
            self.unveil();
        }
    }

    /// The newest picture of the video, and its size.
    fn newest(&self) -> Option<(Pixels, (i32, i32))> {
        self.other.clone().or_else(|| Some((self.frame.clone()?, (self.vw, self.vh))))
    }

    /// It's on show from now on: draw it.
    fn unveil(&mut self) {
        self.quiet = false;
        if let Some((f, size)) = self.other.take() {
            self.frame = Some(Arc::new(f.scaled(size, (self.vw, self.vh))));
        }
        self.refresh();
    }

    /// Redraw the current picture with the controls (if any) on top.
    fn refresh(&self) {
        if !self.quiet {
            self.paint();
            self.win.show_changed((self.vx, self.vy, self.vw, self.vh));
        }
    }

    /// Where the frame around the video is on the screen.
    fn outer(&self) -> Rect {
        ((self.x + self.vx - self.pad) as f32, (self.y + self.vy - self.pad) as f32, (self.vw + 2 * self.pad) as f32, (self.vh + 2 * self.pad) as f32)
    }

    /// The video as it's drawn right now.
    fn picture(&self) -> Option<Pic> {
        let (vw, vh) = (self.vw as usize, self.vh as usize);
        self.win.pixels(self.w, self.h, |p| {
            let row = |y: usize| ((self.vy as usize + y) * self.w as usize + self.vx as usize) * 4;
            let mut px = Vec::with_capacity(vw * vh * 4);
            (0..vh).for_each(|y| px.extend_from_slice(&p[row(y)..row(y) + vw * 4]));
            Pic::new(vw, vh, px)
        })
    }

    fn paint(&self) {
        let (vw, vh, r) = (self.vw as usize, self.vh as usize, self.r as usize);
        self.win.pixels(self.w, self.h, |p| {
            let mut tmp = vec![];
            let row = |y: usize| ((self.vy as usize + y) * self.w as usize + self.vx as usize) * 4;
            for y in 0..vh {
                let d = &mut p[row(y)..row(y) + vw * 4];
                match &self.frame {
                    Some(f) => f.row(y, vw, vh, d, &mut tmp),
                    None => d.chunks_exact_mut(4).for_each(|q| q.copy_from_slice(&[0, 0, 0, 255])),
                }
            }
            if let Some(((x0, y0, x1, y1), black)) = self.marks.keep {
                let (x0, x1) = (x0.clamp(0, self.vw) as usize * 4, x1.clamp(0, self.vw) as usize * 4);
                for y in 0..vh {
                    let d = &mut p[row(y)..row(y) + vw * 4];
                    let dark = |d: &mut [u8]| d.chunks_exact_mut(4).for_each(|q| (q[0], q[1], q[2]) = if black { (q[0] / 16, q[1] / 16, q[2] / 16) } else { (q[0] / 4, q[1] / 4, q[2] / 4) });
                    if (y as i32) < y0 || y as i32 >= y1 {
                        dark(d);
                    } else {
                        dark(&mut d[..x0]);
                        dark(&mut d[x1..]);
                    }
                }
            }
            for ((x0, y0, x1, y1), thirds) in &self.marks.frames {
                let mut bar = |a: i32, b: i32, c: i32, d: i32, k: u32| {
                    for y in b.max(0)..d.min(self.vh) {
                        for x in a.max(0)..c.min(self.vw) {
                            let i = row(y as usize) + x as usize * 4;
                            p[i..i + 3].iter_mut().for_each(|v| *v = (*v as u32 + (255 - *v as u32) * k / 255) as u8);
                        }
                    }
                };
                let (w, n) = (self.marks.line, 1);
                if *thirds {
                    for i in 1..3 {
                        let (x, y) = (x0 + (x1 - x0) * i / 3, y0 + (y1 - y0) * i / 3);
                        bar(x, y0 + w, x + n, y1 - w, 110);
                        bar(x0 + w, y, x1 - w, y + n, 110);
                    }
                }
                for (a, b, c, d) in [(*x0, *y0, *x1, y0 + w), (*x0, y1 - w, *x1, *y1), (*x0, y0 + w, x0 + w, y1 - w), (x1 - w, y0 + w, *x1, y1 - w)] {
                    bar(a, b, c, d, 255);
                }
                // thicker corners, to pull
                let (l, t) = ((w * 9).min((x1 - x0) / 3).min((y1 - y0) / 3), w * 2);
                for (cx, sx) in [(*x0, 1), (*x1, -1)] {
                    for (cy, sy) in [(*y0, 1), (*y1, -1)] {
                        let span = |c: i32, s: i32, n: i32| if s > 0 { (c, c + n) } else { (c - n, c) };
                        let ((a, c), (b, d)) = (span(cx, sx, l), span(cy, sy, t));
                        bar(a, b, c, d, 255);
                        let ((a, c), (b, d)) = (span(cx, sx, t), span(cy, sy, l));
                        bar(a, b, c, d, 255);
                    }
                }
            }
            if let Some((o, ox, oy, ow, oh)) = &self.over {
                let (ox, oy, ow, oh) = (*ox as usize, *oy as usize, *ow as usize, *oh as usize);
                for y in 0..oh.min(vh - oy) {
                    let d = &mut p[row(oy + y) + ox * 4..];
                    for (q, c) in d.chunks_exact_mut(4).zip(o[y * ow * 4..(y + 1) * ow * 4].chunks_exact(4)) {
                        let k = 255 - c[3] as u32;
                        if k < 255 {
                            for i in 0..3 {
                                q[i] = (c[i] as u32 + q[i] as u32 * k / 255).min(255) as u8;
                            }
                        }
                    }
                }
            }
            for cy in 0..r {
                for cx in 0..r {
                    let k = self.corner[cy * r + cx] as u32;
                    if k == 255 {
                        continue;
                    }
                    for (x, y, u) in [(cx, cy, 0), (vw - 1 - cx, cy, 0), (cx, vh - 1 - cy, 1), (vw - 1 - cx, vh - 1 - cy, 1)] {
                        let d = row(y) + x * 4;
                        for i in 0..4 {
                            p[d + i] = ((p[d + i] as u32 * k + self.under[u][i] as u32 * (255 - k)) / 255) as u8;
                        }
                    }
                }
            }
        });
    }

    fn overlay(&mut self, im: Option<(Image, i32, i32)>) {
        self.over = im.map(|(im, x, y)| {
            let mut b = vec![0; im.px.len()];
            im.premul_bgra(&mut b);
            (b, x, y, im.w, im.h)
        });
    }
}

/// A still picture as preview pixels, with black around it.
fn letterbox(im: &Image, vw: i32, vh: i32) -> Pixels {
    let fit = im.contain(vw, vh, true);
    let mut c = Image::new(vw, vh, [0, 0, 0, 255]);
    c.paste(&fit, (vw - fit.w) / 2, (vh - fit.h) / 2);
    let mut b = vec![0; c.px.len()];
    c.premul_bgra(&mut b);
    Arc::new(media::Picture { data: b, colors: media::Colors::Bgra })
}

/// The bar over the video: where its parts are, in the preview window.
#[derive(Default)]
struct Controls {
    key: Option<(bool, i64, i32, Option<i32>)>,
    vol: Box4,
    seek: Box4,
}

/// While the menu's buttons are on their way back they can't be picked or clicked: nobody sees them yet.
struct Unseen {
    until: Instant,
    mouse: (i32, i32),        // where it was; as long as it stays there it picks nothing (Windows also reports a
    moved: Option<(i32, i32)>, // mouse that rests, whenever what's under it changes)
}

pub struct Overlay {
    pub id: u64,
    pub closing: bool,
    pub s: f32,
    pub w: i32,
    pub h: i32,
    pub sh: i32,
    pub y0: i32,
    pub win: Win,
    pub press: Arc<Press>,
    pub opened: Instant,
    pub mode: Mode,
    title: String,
    items: Vec<Item>,
    sel: usize,
    hits: Vec<Box4>,
    pub bg: Image,
    pub dirty: bool,
    thumbs: HashMap<(PathBuf, usize, i64), Rc<Image>>,
    pub modal: bool,
    last_fly: Vec<(f32, f32)>,
    morph: Option<(Fly, Mode, Option<Pixels>)>, // the preview on its way to Edit's size or back: to which, its last picture
    fly: Option<Fly>, // the video on its way to the middle or back
    pub panel: Option<Panel>, // Settings, while it's open
    pub rise: Option<Rise>,   // Settings on its way up or down
    pub sinking: Option<Win>, // its own window, until the way down begins
    pub last_rise: Vec<(f32, f32, i32)>,
    pub veil_plan: Option<(u64, u32)>, // the menu's next picture fades in: after so many ms, in so many
    unseen: Option<Unseen>, // the buttons are still on their way back
    rest: (i32, i32),       // where the mouse was when this page came or a key was pressed: it picks nothing while it stays there
    page: Mode,             // the one last drawn
    veil: Option<(Win, Mode)>, // what the menu showed before, over it, fading away
    // the preview
    cap: Option<Cap>,
    card: Option<Preview>,
    player: Option<Player>,
    shown_frame: u64,
    ticking: bool,
    ctl: Controls,
    ctl_until: Instant,
    mouse: Option<(i32, i32)>, // on the preview
    seek_plan: Option<u64>,
    vol_drag: bool,
    vol_dirty: bool,
    nav: Vec<Cap>, // every capture, read once per visit to the preview
    arrows: [Option<(Win, (bool, bool))>; 2],
    arrow_hover: Option<usize>,
    // the title being typed
    typing: Option<title::Typing>,
    name_box: Box4,
    name_hot: bool,
    resume: Option<(f64, bool)>, // the preview carries on from here (paused?)
    before: Option<edit::Before>,
    edit: Option<Box<edit::Edit>>,
    frames: Vec<Arc<Frame>>, // (the viewer's and Edit's)
    tall: Option<Image>, // the background for Edit's taller window
    shelf: Option<Box<shelf::Shelf>>, // the row with all captures, also while one of them is open
    under: Option<Win>, // the old menu, while the new one appears over it
}

const TW: f32 = 200.0;
const TH: f32 = 112.0;
const GAP: f32 = 170.0;

/// "Desktop 2026-11-25 05-41-15 (trimmed)" as "Desktop (trimmed)" and the time.
fn capture_name(c: &Cap) -> (String, DateTime<Local>) {
    let stem = c.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let when = |t: &str, f: &str| NaiveDateTime::parse_from_str(t, f).ok().and_then(|t| t.and_local_timezone(Local).earliest()).unwrap_or_else(|| local(c.mtime));
    // NVIDIA's names: "Onimusha  Warlords 2026.09.29 - 09.45.14.03.DVR", "AION 2 Screenshot 2026.10.07 - 20.10.32.74"
    if let Some(m) = re!(r"^(.*?)(?: Screenshot)? (\d{4}\.\d{2}\.\d{2} - \d{2}\.\d{2}\.\d{2})[.\d]*(?:\.DVR)?$").captures(&stem) {
        return (re!(r"\s+").replace_all(&m[1], " ").trim().to_string(), when(&m[2], "%Y.%m.%d - %H.%M.%S"));
    }
    match re!(r"^(.*?) (\d{4}-\d{2}-\d{2} \d{2}-\d{2}-\d{2})(.*)$").captures(&stem) {
        Some(m) => {
            let rest = re!(r"^ \(\d+\)").replace(&m[3], ""); // " (2)": a second save in the same second
            (format!("{}{rest}", &m[1]).trim().to_string(), when(&m[2], "%Y-%m-%d %H-%M-%S"))
        }
        None => (stem, local(c.mtime)),
    }
}

fn friendly_when(w: DateTime<Local>) -> String {
    let t = w.format("%-I:%M %p");
    match (Local::now().date_naive() - w.date_naive()).num_days() {
        0 => format!("Today {t}"),
        1 => format!("Yesterday {t}"),
        _ => format!("{}, {t}", w.format("%b %-d")),
    }
}

fn thousands(v: f64) -> String {
    let t = format!("{v:.1}");
    let (a, b) = t.split_once('.').unwrap_or((&t, "0"));
    let mut out = String::new();
    for (i, c) in a.chars().enumerate() {
        if i > 0 && (a.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("{out}.{b}")
}

pub fn tstamp(t: f64) -> String {
    let t = t.max(0.0);
    let m = (t / 60.0).floor();
    format!("{m}:{:04.1}", ((t - m * 60.0) * 10.0).round().min(599.0) / 10.0)
}

/// One leaf, from its stem at (x, y).
fn leaf(im: &mut Image, x: f32, y: f32, len: f32, turn: f32, k: f32) {
    let (sin, cos) = turn.sin_cos();
    let r = len as i32 + 2;
    for py in (y as i32 - r).max(0)..(y as i32 + r).min(im.h) {
        for px in (x as i32 - r).max(0)..(x as i32 + r).min(im.w) {
            let (dx, dy) = (px as f32 + 0.5 - x, py as f32 + 0.5 - y);
            let (u, v) = ((dx * cos + dy * sin) / len, (dy * cos - dx * sin) / len);
            if !(0.0..=1.0).contains(&u) {
                continue;
            }
            let half = 0.62 * u.powf(0.75) * (1.0 - u).powf(0.9); // round near the stem, pointed at the tip
            let cover = ((half - v.abs()) * len + 0.5).clamp(0.0, 1.0);
            if cover <= 0.0 {
                continue;
            }
            let vein = (1.0 - v.abs() * len / (len * 0.012).max(0.7)).clamp(0.0, 1.0);
            let light = (0.5 - v / half.max(0.01) * 0.35 + u * 0.15 + vein * 0.5).clamp(0.0, 1.0);
            let m = |a: f32, b: f32| (a + (b - a) * light) as u8;
            im.blend(px, py, [m(58.0, 196.0), m(160.0, 240.0), m(40.0, 110.0), (255.0 * k * cover) as u8]);
        }
    }
}

pub fn make_background(w: i32, h: i32, s: f32) -> Image {
    let th = t();
    let mut im = Image::new(w, h, [0; 4]);
    for y in 0..h {
        let k = (y as f32 / (h as f32 * 0.2)).min(1.0);
        let k = k * k * (3.0 - 2.0 * k);
        let mut c = th.shade;
        if let Some((a, b)) = th.sky {
            let f = y as f32 / (h - 1).max(1) as f32;
            c = std::array::from_fn(|i| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * f) as u8);
        }
        let px = [c[0], c[1], c[2], (255.0 * k) as u8]; // (solid below the fade)
        let row = (y * w * 4) as usize;
        im.px[row..row + w as usize * 4].chunks_exact_mut(4).for_each(|p| p.copy_from_slice(&px));
    }
    let (fw, fh) = (w as f32, h as f32);
    if th.bubbles {
        // a few soft, glassy bubbles drifting up the sides
        const SPOTS: [(f32, f32, f32); 12] = [(0.10143, 0.66385, 22.7496), (0.18636, 0.60267, 25.1294), (0.11141, 0.68180, 15.3838), (0.05324, 0.63274, 35.3410), (0.13338, 0.81543, 34.2644), (0.03694, 0.49721, 52.7516), (0.81632, 0.82627, 37.8797), (0.92482, 0.32722, 43.4534), (0.97679, 0.92709, 36.9896), (0.91771, 0.70012, 44.4727), (0.82835, 0.30975, 35.0372), (0.89511, 0.33871, 26.7955)];
        for (fx, fy, r) in SPOTS {
            let r = (r * s).floor();
            let mut b = rrect_raw(2 * r as i32, 2 * r as i32, r, [255, 255, 255, 22], Some([255, 255, 255, 90]), line_w(s, 1.5));
            let (hx, hy, hr) = (r * 0.55, r * 0.45, (r / 3.0).floor().max(2.0));
            b.ellipse(hx - hr, hy - hr / 2.0, hx + hr, hy + hr / 2.0, [255, 255, 255, 108]);
            b.px.chunks_exact_mut(4).for_each(|p| p[..3].fill(255));
            b.blur_alpha((0.8 * s).max(0.6));
            im.paste(&b, (fw * fx) as i32 - r as i32, (fh * fy) as i32 - r as i32);
        }
    }
    if th.key == "eco" {
        // two young plants, where the menu has no text: where, how long, which way, how clearly
        const LEAVES: [(f32, f32, f32, f32, f32); 8] = [(0.19, 0.86, 92.0, -2.55, 0.75), (0.19, 0.86, 92.0, -0.6, 0.75), (0.19, 0.86, 128.0, -1.45, 0.9), (0.0, 0.33, 72.0, 0.35, 0.5), (0.81, 0.86, 92.0, -2.55, 0.75), (0.81, 0.86, 92.0, -0.6, 0.75), (0.81, 0.86, 128.0, -1.7, 0.9), (1.0, 0.33, 72.0, 2.8, 0.5)];
        for (fx, fy, len, turn, k) in LEAVES {
            leaf(&mut im, fw * fx, fh * fy, len * s, turn, k);
        }
    }
    if th.key == "aurora" {
        // northern lights: soft curtains, sharp below and fading upward
        for (base, wave, tall, shift, c, a) in [(0.62, 0.10, 0.42, 0.0, [70, 240, 190], 82.0), (0.80, 0.08, 0.40, 2.1, [150, 90, 255], 96.0), (0.50, 0.07, 0.30, 4.0, [60, 170, 255], 42.0)] {
            for x in 0..w {
                let t = x as f32 / fw * std::f32::consts::TAU;
                let foot = (base + wave * (t * 1.1 + shift).sin() + wave * 0.45 * (t * 2.7 + shift * 1.7).sin()) * fh;
                let ray = 0.72 + 0.28 * (t * 9.0 + shift * 3.0 + (t * 4.0).sin() * 1.6).sin(); // the curtain's folds
                let (top, soft) = (foot - tall * fh, fh * 0.05);
                for y in top.max(0.0) as i32..((foot + soft) as i32).min(h) {
                    let v = (foot - y as f32) / (tall * fh);
                    let k = if v < 0.0 { 1.0 + (y as f32 - foot) / -soft } else { (1.0 - v).powi(2) };
                    im.blend(x, y, [c[0], c[1], c[2], (a * ray * k.clamp(0.0, 1.0) * (y as f32 / (fh * 0.2)).min(1.0)) as u8]);
                }
            }
        }
    }
    if th.lines {
        // faint angled lines, like the edges of glass panes, one glowing in the accent colour
        let y0 = (fh * 0.18).floor();
        let slope = 0.55;
        let f = |c: Rgb, a: u8| [c[0], c[1], c[2], a];
        let mut lines: Vec<(f32, Rgba, f32)> = [(0.70, 22), (0.76, 14), (0.83, 26), (0.90, 12), (0.05, 14), (0.11, 20)].iter().map(|(x, a)| (*x, f(th.fg, *a), 1.2)).collect();
        lines.push((0.795, f(th.glow, 120), 2.4));
        for (fx, c, wid) in lines {
            let half = wid * s / 2.0 * (1.0f32 + slope * slope).sqrt();
            for y in y0 as i32..h {
                let cx = (fw * fx).floor() + (fh - y as f32 - 0.5) * slope;
                let fade = (y as f32 - y0) / (fh - y0); // fades in downward
                for x in (cx - half - 1.0) as i32..=(cx + half + 1.0) as i32 {
                    let k = (half + 0.5 - (x as f32 + 0.5 - cx).abs()).clamp(0.0, 1.0);
                    im.blend(x, y, mul_a(c, k * fade));
                }
            }
        }
    }
    im
}

/// Read the fonts and draw the common pieces ahead of time, so the first opening is as quick as the rest.
pub fn warm(a: &mut App) {
    if a.ov.is_none() {
        let s = a.scale;
        let mut im = Image::new(400, 100, [0; 4]);
        for (k, z) in [(Semibold, 30.0), (Semibold, 22.0), (Semibold, 24.0), (Semibold, 14.0), (Regular, 16.0), (Regular, 17.0)] {
            font(k, z * s).draw(&mut im, 0.0, 50.0, "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789:·←→ ", WHITE, A::Ls);
        }
        glow((120.0 * s) as i32);
        a.trim_memory();
    }
}

impl Overlay {
    fn px(&self, v: f32) -> i32 {
        (v * self.s) as i32
    }

    pub fn open(a: &mut App, press: Arc<Press>) {
        static ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let (s, w, sh) = (a.scale, a.sw, a.sh);
        let h = (408.0 * s) as i32;
        let past = Instant::now();
        let mut o = Box::new(Overlay {
            id: ID.fetch_add(1, std::sync::atomic::Ordering::SeqCst),
            closing: false,
            s,
            w,
            h,
            sh,
            y0: sh - h,
            win: Layer::new(true, true),
            press,
            opened: past,
            mode: Main,
            title: String::new(),
            items: vec![],
            sel: 0,
            hits: vec![],
            bg: make_background(w, h, s),
            dirty: false,
            thumbs: HashMap::new(),
            modal: false,
            last_fly: vec![],
            fly: None,
            morph: None,
            panel: None,
            rise: None,
            sinking: None,
            last_rise: vec![],
            veil_plan: None,
            unseen: None,
            rest: win::cursor_pos(),
            page: Main,
            veil: None,
            cap: None,
            card: None,
            player: None,
            shown_frame: 0,
            ticking: false,
            ctl: Controls::default(),
            ctl_until: past,
            mouse: None,
            seek_plan: None,
            vol_drag: false,
            vol_dirty: false,
            nav: vec![],
            arrows: [None, None],
            arrow_hover: None,
            typing: None,
            name_box: (0, 0, -1, -1),
            name_hot: false,
            resume: None,
            before: None,
            edit: None,
            tall: None,
            shelf: None,
            under: None,
            frames: vec![],
        });
        o.enter_main(a, Pick::Default);
        o.dirty = false;
        let im = o.render(a);
        o.win.pixels(im.w, im.h, |p| im.premul_bgra(p));
        o.press.snapped();
        o.win.place(0, o.y0 + o.px(44.0), 0.0);
        o.win.show();
        win::force_foreground(o.win.hwnd);
        a.animate(&o.win, (0, o.y0, 255), 200, None);
        a.ov = Some(o);
    }

    /// Redraw what changed (many changes in a burst become one redraw).
    pub fn flush(&mut self, a: &mut App) {
        self.check_fly();
        if self.closing {
            return;
        }
        if std::mem::take(&mut self.dirty) {
            if std::mem::replace(&mut self.page, self.mode) != self.mode {
                self.rest = win::cursor_pos();
            }
            if self.mode == Mode::Shelf && self.shelf.as_ref().is_some_and(|s| s.drawn) {
                self.redraw_shelf_menu(a); // (only the buttons change: the rest of the big window stays)
                return self.paint_fresh();
            }
            let im = self.render(a);
            if let Some((wait, ms)) = self.veil_plan.take() {
                self.put_veil(a, &im, wait, ms);
            } else if self.veil.as_ref().is_some_and(|v| v.1 != self.mode) {
                self.drop_veil(a);
            }
            self.win.redraw(&im);
            self.sync_arrows();
            if let Some(s) = self.shelf.as_mut().filter(|_| self.mode == Mode::Shelf) {
                s.drawn = true;
            }
        }
        self.paint_fresh();
        self.flush_panel(a);
    }

    fn paint_fresh(&mut self) {
        if self.mode == Mode::Shelf && self.shelf.as_ref().is_some_and(|s| s.fresh) {
            self.paint_shelf();
        }
    }

    /// Keep what the menu shows now over its next picture, only where they differ, and let that fade away.
    fn put_veil(&mut self, a: &mut App, next: &Image, wait: u64, ms: u32) {
        let old = self.veil.take().map(|v| v.0);
        if self.win.size.get() != (next.w, next.h) {
            return;
        }
        let mut px = vec![0; next.px.len()];
        next.premul_bgra(&mut px);
        self.win.pixels(next.w, next.h, |now| {
            if let Some(o) = &old {
                // one was still fading: what's seen is a bit of both
                let k = o.alpha.get().clamp(0.0, 255.0) as u32;
                o.pixels(next.w, next.h, |o| {
                    for (n, o) in now.chunks_exact_mut(4).zip(o.chunks_exact(4)).filter(|p| p.1[3] > 0) {
                        for i in 0..4 {
                            n[i] = ((n[i] as u32 * (255 - k) + o[i] as u32 * k) / 255) as u8;
                        }
                    }
                });
            }
            for (p, n) in px.chunks_exact_mut(4).zip(now.chunks_exact(4)) {
                let same = *p == *n;
                p.copy_from_slice(if same { &[0; 4] } else { n });
            }
        });
        let v = self.win.ghost_of(Some(&px), true);
        if let Some(o) = old {
            a.stop_anim(&o);
            o.destroy();
        }
        self.veil = Some((v.clone(), self.mode));
        a.after(wait, move |a| {
            if v.alive.get() {
                let (at, w) = ((v.x.get(), v.y.get(), 0), v.clone());
                a.animate(&v, at, ms, Some(Box::new(move |_| w.destroy())));
            }
        });
    }

    fn drop_veil(&mut self, a: &mut App) {
        if let Some((v, _)) = self.veil.take() {
            a.stop_anim(&v);
            v.destroy();
        }
    }

    pub fn restyle(&mut self) {
        self.bg = make_background(self.w, self.h, self.s);
        self.tall = None;
        self.frames.clear();
        self.thumbs.clear();
        self.dirty = true;
    }

    // -- drawing ----------------------------------------------------------------------------
    fn render(&mut self, a: &App) -> Image {
        let mut im = self.bg.clone();
        self.hits.clear();
        match self.mode {
            Settings => {}
            Mode::Edit => self.draw_edit(&mut im),
            Mode::Shelf => {
                self.draw_shelf_head(&mut im);
                self.draw_row(&mut im);
            }
            _ => self.draw_row(&mut im),
        }
        let y = self.h - self.px(30.0);
        self.draw_status(a, &mut im, y);
        self.draw_hints(&mut im, y);
        im
    }

    /// Edit's window is taller: how much further down everything else is.
    fn shift(&self) -> i32 {
        self.h - self.px(408.0)
    }

    fn draw_title(&self, im: &mut Image, x: i32, text: &str, size: f32) {
        font(Semibold, size * self.s).draw(im, x as f32, (self.shift() + self.px(112.0)) as f32, text, fg(245), A::Ls);
    }

    fn draw_status(&self, a: &App, im: &mut Image, y: i32) {
        let s = self.s;
        let mut x = self.px(60.0);
        let mut color = None;
        let text = if self.mode == Settings {
            "Changes are saved when you leave Settings".to_string()
        } else if let (Some(c), false) = (&self.cap, matches!(self.mode, Main | Clips | Mode::Shelf)) {
            let i = c.info.lock().unwrap();
            let kind = if c.video { format!("Video  ·  {}", clock(i.dur)) } else { "Screenshot".into() };
            let size = i.bytes.map(|b| format!("{} MB    ·    ", thousands(b as f64 / 1048576.0))).unwrap_or_default();
            let t = format!("{kind}    ·    {}×{}    ·    {size}{}", i.size.0, i.size.1, friendly_when(capture_name(c).1));
            match self.nav_pos().filter(|_| self.mode == Viewer) {
                Some(n) => format!("{} of {}    ·    {t}", n + 1, self.nav.len()),
                None => t,
            }
        } else {
            let (c, t) = if let Some(r) = a.rec.rec_start() {
                (RED, format!("Recording  {}", clock(now() - r)))
            } else if !a.capturing {
                (WAITING, "Waiting for a game: capture starts when you play".into())
            } else {
                (GREEN, format!("Saving the last {} in the background", clock(a.rec.buffered_seconds(self.press.t))))
            };
            color = Some(c);
            format!("{t}    ·    {}", self.press.app)
        };
        if let Some(c) = color {
            let d = self.px(10.0);
            im.paste(&disc(d, c), x, y - d / 2);
            x += d + self.px(12.0);
        }
        font(Regular, 16.0 * s).draw(im, x as f32, y as f32, &text, fg(150), A::Lm);
    }

    fn draw_hints(&self, im: &mut Image, y: i32) {
        let s = self.s;
        let mut x = self.w - self.px(60.0);
        let edit = self.edit_hints();
        let hints: &[(&str, &str)] = match self.mode {
            _ if self.typing.is_some() => &[("Enter", "Save title"), ("Esc", "Cancel")],
            Mode::Edit => &edit,
            Main => &[("← →", "Move"), ("Enter", "Select"), ("Esc", "Close")],
            Settings => &[("Tab", "Next tab"), ("↑ ↓", "Move"), ("← →", "Change"), ("Enter", "Edit"), ("Esc", "Done")],
            Mode::Shelf if (self.w as f32) < 1500.0 * s => &[("← →", "Move"), ("Enter", "Open"), ("Del", "Delete"), ("Esc", "Back")],
            Mode::Shelf => &[("← →", "Move"), ("Enter", "Open"), ("Tab", "Videos / Pictures"), ("Del", "Delete"), ("Esc", "Back")],
            Viewer => &[("Space", "Pause"), ("↑ ↓", "Newer / Older"), ("← →", "Move"), ("Enter", "Select"), ("Esc", "Back")],
            _ => &[("← →", "Move"), ("Enter", "Select"), ("Esc", "Back")],
        };
        let (kf, lf) = (font(Semibold, 14.0 * s), font(Regular, 16.0 * s));
        let kh = self.px(30.0);
        for (key, label) in hints.iter().rev() {
            x -= lf.len(label) as i32;
            lf.draw(im, x as f32, y as f32, label, fg(165), A::Lm);
            let kw = kf.len(key) as i32 + self.px(22.0);
            x -= kw + self.px(10.0);
            im.paste(&rrect(kw, kh, 7.0 * s, fg(22), Some(fg(95)), line_w(s, 1.2)), x, y - kh / 2);
            kf.centered(im, x as f32 + kw as f32 / 2.0, y as f32, key, fg(230));
            x -= self.px(34.0);
        }
    }

    fn draw_row(&mut self, im: &mut Image) {
        let s = self.s;
        let (cy, margin) = (self.shift() + self.px(196.0), self.px(60.0));
        let (tw, th, gap) = (self.px(TW), self.px(TH), self.px(GAP));
        let count = |k: Kind| self.items.iter().filter(|i| i.kind == k).count() as i32;
        let (nt, nb) = (count(Kind::Thumb), count(Kind::Button));
        let width = (nb - 1) * gap;
        let mut center = self.w / 2; // the Create buttons always sit in the middle
        if count(Kind::Gear) > 0 {
            center = center.min(self.w - margin - self.px(200.0) - width / 2);
        }
        let (mut t, mut b) = (0, 0);
        let xs: Vec<i32> = self.items.iter().map(|i| match i.kind {
            Kind::Thumb => {
                t += 1;
                margin + tw / 2 + (t - 1) * (tw + self.px(18.0))
            }
            Kind::Button => {
                b += 1;
                center - width / 2 + (b - 1) * gap
            }
            Kind::More => margin + font(Semibold, 24.0 * s).len("Latest") as i32 + self.px(18.0) + self.more_w() / 2,
            Kind::Gear => self.w - margin - self.px(56.0),
        }).collect();
        if nt > 0 {
            self.draw_title(im, margin, "Latest", 24.0);
        } else if self.mode == Main && self.w as f32 >= 1300.0 * s {
            font(Regular, 16.0 * s).draw(im, margin as f32, cy as f32, "Your captures will show up here", fg(90), A::Lm);
        }
        if let Some(i) = self.items.iter().position(|i| i.kind == Kind::Button) {
            if matches!(self.mode, Viewer | Confirm | EditAsk) {
                self.draw_name(im, center); // under the preview: in the middle, like the video and the buttons
            } else {
                self.draw_title(im, xs[i] - self.px(60.0), &self.title, 30.0);
            }
        }
        for i in 0..self.items.len() {
            let (on, x) = (i == self.sel, xs[i]);
            if self.items[i].kind == Kind::More {
                let b = self.draw_more(im, x, on);
                self.hits.push(b);
                continue;
            }
            let (rx, ry) = if let Some(c) = self.items[i].cap().cloned() {
                self.draw_thumb(im, &c, x, cy, tw, th, on);
                (tw / 2 + self.px(8.0), th / 2 + self.px(8.0))
            } else {
                let it = &self.items[i];
                let dia = self.px(match (it.kind == Kind::Gear, on) {
                    (false, true) => 120.0,
                    (false, false) => 100.0,
                    (true, true) => 96.0,
                    (true, false) => 80.0,
                });
                self.draw_button(im, it, x, cy, dia, on);
                let r = dia / 2 + self.px(22.0);
                (r, r)
            };
            self.hits.push((x - rx, cy - ry, x + rx, cy + ry));
        }
        let Some(it) = self.items.get(self.sel) else { return };
        let (mut label, mut sub) = (it.label.clone(), it.sub.clone());
        if let Some(c) = it.cap() {
            let (name, when) = capture_name(c);
            label = name;
            sub = friendly_when(when);
            let d = c.dur();
            if !c.video {
                sub += "  ·  Screenshot";
            } else if d > 0.0 {
                sub += &format!("  ·  {}", clock(d));
            }
        }
        let (lf, sf) = (font(Semibold, 22.0 * s), font(Regular, 17.0 * s));
        if self.typing.is_some() {
            let t = "Type a new title. The file gets the same name, and the date stays.";
            sf.draw(im, center as f32, (cy + self.px(110.0)) as f32, t, fg(190), A::Ms);
            return;
        }
        let half = lf.len(&label).max(sf.len(&sub)) / 2.0;
        let cx = (xs[self.sel] as f32).max(margin as f32 + half).min((self.w - margin) as f32 - half);
        lf.draw(im, cx, (cy + self.px(102.0)) as f32, &label, fg(255), A::Ms);
        sf.draw(im, cx, (cy + self.px(132.0)) as f32, &sub, fg(150), A::Ms);
    }

    fn more_w(&self) -> i32 {
        font(Semibold, 15.0 * self.s).len("See all") as i32 + self.px(32.0)
    }

    fn draw_more(&self, im: &mut Image, cx: i32, on: bool) -> Box4 {
        let s = self.s;
        let (w, h, cy) = (self.more_w(), self.px(32.0), self.shift() + self.px(103.0));
        let (fill, line, text) = if on { (acc(255), acc(255), on_acc(255)) } else { (fg(28), fg(52), fg(235)) };
        paste_mid(im, &rrect(w, h, h as f32 / 2.0, fill, Some(line), line_w(s, 1.5)), cx, cy);
        font(Semibold, 15.0 * s).centered(im, cx as f32, cy as f32, "See all", text);
        let more = self.px(6.0);
        (cx - w / 2 - more, cy - h / 2 - more, cx + w / 2 + more, cy + h / 2 + more)
    }

    fn draw_button(&self, im: &mut Image, it: &Item, cx: i32, cy: i32, dia: i32, on: bool) {
        let s = self.s;
        if on {
            paste_mid(im, &glow(dia), cx, cy);
            paste_mid(im, &disc(dia, acc(255)), cx, cy);
        } else {
            let (f, o) = if it.dim { (16, 34) } else { (28, 52) };
            paste_mid(im, &rrect(dia, dia, dia as f32 / 2.0, fg(f), Some(fg(o)), line_w(s, 1.5)), cx, cy);
        }
        let col = it.color.unwrap_or(if on { on_acc(255) } else { fg(if it.dim { 105 } else { 235 }) });
        let big = dia as f32 / 120.0;
        let f = if it.glyph { font(Icons, 44.0 * big) } else { font(Semibold, 31.0 * big) };
        f.centered(im, cx as f32, cy as f32, &it.icon, col);
    }

    fn thumb_card(&mut self, c: &Cap, tw: i32, th: i32) -> Rc<Image> {
        let (dur, thumb) = {
            let i = c.info.lock().unwrap();
            (i.dur, i.thumb.clone())
        };
        let key = (c.path.clone(), thumb.as_ref().map(|t| Arc::as_ptr(t) as usize).unwrap_or(0), dur as i64);
        if let Some(t) = self.thumbs.get(&key) {
            return t.clone();
        }
        if self.thumbs.len() > 24 {
            self.thumbs.clear();
        }
        let im = Rc::new(self.capture_card(c, tw, th));
        self.thumbs.insert(key, im.clone());
        im
    }

    /// A capture's small picture with rounded corners, and how long it is.
    fn capture_card(&self, c: &Cap, tw: i32, th: i32) -> Image {
        let s = self.s;
        let (dur, thumb) = {
            let i = c.info.lock().unwrap();
            (i.dur, i.thumb.clone())
        };
        let glyph = if c.video { icon::PLAY } else { icon::CAMERA };
        let mut im = match thumb {
            Some(t) => t.fit(tw, th),
            None => {
                let k = t().tile;
                let mut im = Image::new(tw, th, [k[0], k[1], k[2], 255]);
                font(Icons, 26.0 * s).centered(&mut im, tw as f32 / 2.0, th as f32 / 2.0, glyph, fg(90));
                im
            }
        };
        let f = font(Semibold, 12.5 * s);
        let text = if c.video && dur > 0.0 { clock(dur) } else { String::new() };
        let gw = self.px(14.0);
        let bw = self.px(16.0) + gw + if text.is_empty() { 0 } else { f.len(&text) as i32 + self.px(6.0) };
        let bh = self.px(24.0);
        let (bx, by) = (tw - bw - self.px(8.0), th - bh - self.px(8.0));
        im.paste(&rrect(bw, bh, bh as f32 / 2.0, [0, 0, 0, 170], None, 0.0), bx, by);
        let my = by as f32 + bh as f32 / 2.0;
        font(Icons, 11.0 * s).centered(&mut im, (bx + self.px(8.0)) as f32 + gw as f32 / 2.0, my, glyph, WHITE);
        f.draw(&mut im, (bx + self.px(8.0) + gw + self.px(6.0)) as f32, my, &text, WHITE, A::Lm);
        im.mask_by(&rrect_raw(tw, th, 12.0 * s, WHITE, None, 0.0));
        im
    }

    fn draw_thumb(&mut self, im: &mut Image, c: &Cap, cx: i32, cy: i32, tw: i32, th: i32, on: bool) {
        let s = self.s;
        let card = self.thumb_card(c, tw, th);
        let away = self.fly.as_ref().is_some_and(|f| !f.opening() && f.landed.is_none() && f.path == c.path);
        if on {
            let (w2, h2) = ((tw as f32 * 1.08) as i32, (th as f32 * 1.08) as i32);
            paste_mid(im, &wide_glow(w2, h2), cx, cy);
            let o = self.px(4.0);
            paste_mid(im, &rrect(w2 + 2 * o, h2 + 2 * o, 16.0 * s, [0; 4], Some(acc(255)), line_w(s, 3.0).max(2.0)), cx, cy);
            if !away {
                paste_mid(im, &card.resize(w2, h2, Filter::Lanczos), cx, cy);
            }
        } else if !away {
            paste_mid(im, &card, cx, cy);
            paste_mid(im, &rrect(tw, th, 12.0 * s, [0, 0, 0, 80], None, 0.0), cx, cy);
        }
    }

    // -- first row ----------------------------------------------------------------------------
    fn enter_main(&mut self, a: &mut App, pick: Pick) {
        self.drop_shelf(a);
        self.mode = Main;
        self.title = "Create".into();
        self.cap = None;
        self.nav.clear();
        self.tall = None; // (16 MB)
        self.arrows = [None, None];
        let items = self.main_items(a);
        let first = items.iter().position(|i| i.kind == Kind::Button).unwrap_or(0);
        self.sel = items.iter().position(|i| match &pick {
            Pick::Default => false,
            Pick::Gear => i.kind == Kind::Gear,
            Pick::More => i.kind == Kind::More,
            Pick::Clips => matches!(i.act, Act::Clips),
            Pick::Cap(p) => i.cap().is_some_and(|c| c.path == *p),
            Pick::Label(l) => i.kind != Kind::Thumb && i.label == *l,
        }).unwrap_or(first);
        self.items = items;
        self.dirty = true;
    }

    fn main_items(&self, a: &App) -> Vec<Item> {
        let avail = a.rec.buffered_seconds(self.press.t);
        let room = self.w as f32 - (120.0 + 150.0 + 3.0 * GAP + 240.0) * self.s >= (TW + 18.0) * self.s;
        let newest = a.gallery.recent(1, true).into_iter().next().filter(|_| room); // (not on a very small screen)
        let mut items: Vec<Item> = newest.into_iter().map(|c| Item { kind: Kind::Thumb, ..item("", "", Act::View(c)) }).collect();
        let n = a.gallery.count();
        if !items.is_empty() && n > 1 {
            items.push(Item { kind: Kind::More, ..item("", "All your captures", Act::SeeAll).sub(&format!("{n} videos and pictures")) });
        }
        items.push(item(icon::CAMERA, "Take screenshot", Act::Shot));
        items.push(item(icon::HISTORY, "Save recent gameplay", Act::Clips).sub(&if a.capturing { format!("Up to {} available", clock(avail)) } else { "Starts when you play a game".into() }));
        items.push(match a.rec.rec_start() {
            Some(r) => item(icon::STOP, "Stop recording", Act::Record).red().sub(&format!("{} recorded", clock(now() - r))),
            None => item(icon::RECORD, "Start new recording", Act::Record).red(),
        });
        items.push(item(icon::FOLDER, "Open captures", Act::Folder).sub(&format!("Videos › {APP}")));
        items.push(Item { kind: Kind::Gear, ..item(icon::GEAR, "Settings", Act::Settings).sub("Shortcuts, folders and quality") });
        items
    }

    /// A thumbnail finished loading (or a capture was added): refresh the row.
    pub fn gallery_changed(&mut self, a: &mut App) {
        if self.mode == Mode::Shelf {
            return self.shelf_changed(a);
        }
        self.dirty = true;
        if self.mode != Main {
            return;
        }
        let pick = match self.items.get(self.sel) {
            Some(i) if i.kind == Kind::Thumb => {
                // on Latest: stay there, also for a newer capture
                a.gallery.recent(1, true).first().map(|c| Pick::Cap(c.path.clone())).unwrap_or(Pick::Default)
            }
            Some(i) => Pick::Label(i.label.clone()),
            None => Pick::Default,
        };
        self.enter_main(a, pick);
    }

    fn enter_clips(&mut self, a: &mut App) {
        if !a.capturing {
            return a.nothing_to_save();
        }
        self.drop_shelf(a);
        self.mode = Clips;
        self.title = "Save recent gameplay".into();
        let avail = a.rec.buffered_seconds(self.press.t);
        let mut lengths = a.cfg.lengths();
        if a.cfg.i("buffer_minutes") >= 30 && !lengths.contains(&1800) {
            lengths.push(1800); // only when Echo keeps that much
        }
        self.items = lengths.into_iter().map(|sec| {
            let short = sec as f64 > avail + recorder::SEG;
            let sub = if short { format!("Only {} so far: saves all of it", clock(avail)) } else { String::new() };
            Item { glyph: false, dim: short, ..item(&short_length(sec), &format!("Last {}", say_length(sec)), Act::Clip(sec)).sub(&sub) }
        }).collect();
        self.items.push(item(icon::BACK, "Back", Act::BackToMain));
        self.sel = 2.min(self.items.len() - 1);
        self.dirty = true;
    }

    // -- the preview -----------------------------------------------------------------------------
    fn enter_viewer(&mut self, a: &mut App, cap: Cap) {
        let flies = self.card.is_none() && (self.mode == Mode::Shelf || self.mode == Main && self.items.first().and_then(Item::cap).is_some_and(|c| c.path == cap.path));
        self.fold_shelf(a);
        if !flies {
            self.fly = self.fly.take().filter(Fly::opening);
        }
        self.mode = Viewer;
        self.title = capture_name(&cap).0;
        if self.nav.is_empty() {
            self.nav = self.shelf.as_ref().map_or_else(|| a.gallery.list(), |s| s.list.clone()); // (each one's length and picture is read when it's opened)
        }
        self.typing = None;
        self.items = vec![item("\u{E70F}", "Edit", Act::Edit).sub(if cap.video { "Trim, sound, crop and speed" } else { "Crop, or blur a part" })];
        if !cap.video {
            self.items.push(item("\u{E8C8}", "Copy", Act::Copy).sub("Paste it anywhere"));
        }
        self.items.extend([item(icon::DELETE, "Delete", Act::Confirm), item(icon::FOLDER, "Show in folder", Act::Reveal), item(icon::BACK, "Back", Act::LeaveViewer)]);
        self.sel = 0;
        if self.card.is_none() {
            let c = self.big_card();
            c.win.own(&self.win);
            c.refresh();
            self.card = Some(c);
            if flies {
                self.fly_in(a, &cap);
            } else if let Some(c) = &self.card {
                a.animate(&c.win, (c.x, c.y, 255), 180, None);
            }
        }
        self.clear_controls();
        let resume = self.resume.take();
        self.get_edit_ready(a, cap.video);
        a.gallery.ensure(&cap);
        self.cap = Some(cap.clone());
        if cap.video {
            self.start_player(a, 0.0, None, resume.map(|r| r.0), resume.is_some_and(|r| r.1));
        } else {
            let (id, post, (vw, vh)) = (self.id, a.post.clone(), self.card.as_ref().map(|c| (c.vw, c.vh)).unwrap());
            std::thread::spawn(move || match img::open(&cap.path) {
                Ok(im) => {
                    let px = letterbox(&im, vw, vh);
                    drop(im);
                    post.run(move |a| {
                        a.with_ov(|o, _| {
                            // (only if this picture is still the one on show)
                            if o.id == id && o.cap.as_ref().is_some_and(|c| c.path == cap.path) {
                                if let Some(c) = &mut o.card {
                                    c.put(Some(px));
                                }
                            }
                        })
                    });
                }
                Err(e) => error!("could not open {}: {e}", cap.path.display()),
            });
        }
        self.dirty = true;
    }

    /// A preview as big as fits between `top` and `foot` (its frame's edges), with room for the arrows beside it.
    fn make_card(&mut self, top: i32, foot: i32) -> Preview {
        let (size, shadow) = (self.card_size(top, foot), 3 * self.px(14.0).max(2));
        let f = self.frames.iter().find(|f| f.size == size).cloned().unwrap_or_else(|| {
            let f = Arc::new(Frame::new(self.s, size.0, size.1));
            drop_big_sprites(); // (31 MB of what it was drawn from)
            self.keep_frame(f.clone());
            f
        });
        Preview::new(self.s, &f, self.w / 2, foot + shadow)
    }

    fn keep_frame(&mut self, f: Arc<Frame>) {
        self.frames.retain(|o| o.size != f.size);
        self.frames.truncate(2);
        self.frames.insert(0, f);
    }

    /// Edit opens at once if what it needs is drawn already: in the background, while you watch.
    fn get_edit_ready(&mut self, a: &App, video: bool) {
        let (top, foot) = self.edit_place(video);
        let size = self.card_size(top, foot);
        if self.frames.iter().any(|f| f.size == size) {
            return;
        }
        let (s, id, post, look) = (self.s, self.id, a.post.clone(), a.cfg.s("menu_style").to_string());
        std::thread::spawn(move || {
            set_theme(&look); // (each thread has its own)
            let f = Arc::new(Frame::new(s, size.0, size.1));
            post.run(move |a| {
                a.with_ov(|o, _| {
                    if o.id == id && t().key == look {
                        o.keep_frame(f);
                    }
                })
            });
        });
    }

    fn card_size(&self, top: i32, foot: i32) -> (i32, i32) {
        let pad = self.px(10.0);
        let mut vh = foot - top - 2 * pad;
        let mut vw = vh * 16 / 9;
        let most = self.w - 2 * self.px(64.0 + 29.0 + 14.0);
        if vw > most {
            vw = most;
            vh = vw * 9 / 16;
        }
        (vw & !1, vh & !1)
    }

    /// The viewer's. It hangs 58 into the empty, faded top of the menu window, so it isn't squeezed against the top
    /// of the screen.
    fn big_card(&mut self) -> Preview {
        let foot = self.y0 + self.px(100.0) - 3 * self.px(14.0).max(2);
        let high = self.y0 - self.px(22.0) - self.px(24.0); // (with its frame)
        self.make_card(foot - high, foot)
    }

    fn nav_pos(&self) -> Option<usize> {
        let p = &self.cap.as_ref()?.path;
        self.nav.iter().position(|c| c.path == *p)
    }

    /// The next newer (-1) or older (+1) capture.
    fn flip(&mut self, a: &mut App, step: i32) {
        let Some(c) = self.nav_pos().and_then(|i| i.checked_add_signed(step as isize)).and_then(|j| self.nav.get(j)).cloned() else { return };
        let keep = self.sel;
        self.stop_player();
        self.enter_viewer(a, c);
        self.sel = keep.min(self.items.len() - 1);
    }

    /// Show the < > arrows only in the preview, and only where there is something to go to.
    fn sync_arrows(&mut self) {
        let Some(c) = self.card.as_ref().filter(|_| matches!(self.mode, Viewer | Confirm) && self.fly.is_none() && self.morph.is_none()) else {
            self.arrows = [None, None];
            return;
        };
        let pos = self.nav_pos().filter(|_| self.mode == Viewer);
        let cy = c.y + c.vy + c.vh / 2;
        let off = self.px(10.0) + self.px(54.0);
        let spots = [(c.x + c.vx - off, pos.is_some_and(|i| i > 0)), (c.x + c.vx + c.vw + off, pos.is_some_and(|i| i + 1 < self.nav.len()))];
        for (i, (cx, ok)) in spots.into_iter().enumerate() {
            let hover = self.arrow_hover == Some(i);
            if self.arrows[i].as_ref().is_some_and(|a| a.1 == (ok, hover)) {
                continue;
            }
            let im = self.render_arrow(i, hover);
            let w = self.arrows[i].take().map(|a| a.0).unwrap_or_else(|| {
                let w = Layer::new(false, true);
                w.own(&self.win);
                w
            });
            w.draw(&im, cx - im.w / 2, cy - im.h / 2, if ok { 255.0 } else { 0.0 });
            self.arrows[i] = Some((w, (ok, hover)));
        }
    }

    fn render_arrow(&self, i: usize, hover: bool) -> Image {
        let s = self.s;
        let (d, m) = (self.px(58.0), self.px(20.0));
        let mut im = Image::new(d + 2 * m, d + 2 * m, [0; 4]);
        let c = im.w / 2;
        let col = if hover {
            paste_mid(&mut im, &glow(d), c, c);
            im.paste(&disc(d, acc(255)), m, m);
            on_acc(255)
        } else {
            im.paste(&rrect(d, d, d as f32 / 2.0, card(225), Some(fg(60)), line_w(s, 1.5)), m, m);
            fg(255)
        };
        let g = if i == 0 { icon::LEFT } else { icon::RIGHT };
        font(Icons, 20.0 * s).centered(&mut im, c as f32, c as f32, g, col);
        im
    }

    fn start_player(&mut self, a: &mut App, from: f64, to: Option<f64>, start: Option<f64>, hold: bool) {
        let (Some(card), Some(cap)) = (&self.card, &self.cap) else { return };
        let p = self.player.get_or_insert_with(|| {
            self.ctl_until = Instant::now() + Duration::from_millis(2500); // show the controls briefly
            self.shown_frame = 0;
            let (colors, easy, len) = {
                let i = cap.info.lock().unwrap();
                (i.colors, i.card, i.dur)
            };
            let p = Player::new(&a.ff, &cap.path, (card.vw, card.vh), len, colors, a.cfg.f("preview_volume") as f32);
            p.on_card(a.card_is_free(), easy);
            p
        });
        p.wait(self.before.is_some() || self.fly.as_ref().is_some_and(Fly::opening)); // (hand_over or check_fly lets it go)
        p.play(from, to, start, hold, 0.25);
        if !std::mem::replace(&mut self.ticking, true) {
            self.tick(a);
        }
    }

    fn tick(&mut self, a: &mut App) {
        let (Some(p), Some(card)) = (&self.player, &mut self.card) else {
            self.ticking = false;
            return;
        };
        let paused = p.paused();
        let (n, frame) = p.frame();
        if let Some(b) = &mut self.before {
            // the video from before goes on, in the new size, until the new player has its first picture
            if (n == 0 || b.player.pos() < b.until - 0.01) && b.since.elapsed().as_secs() < 3 {
                let (bn, f) = b.player.frame();
                if let Some(f) = f.filter(|_| bn != b.shown) {
                    b.shown = bn;
                    card.put_from(f, b.size);
                }
                if self.mode == Viewer {
                    self.update_controls();
                } else {
                    self.edit_label();
                }
                a.after_ov(self.id, 4, |o, a| o.tick(a));
                return;
            }
            self.hand_over();
            return self.tick(a);
        }
        let new = n != self.shown_frame && frame.is_some();
        if new {
            self.shown_frame = n;
            card.put(frame);
        }
        if self.mode == Viewer {
            self.update_controls();
        } else if self.edit.is_some() {
            self.edit_label();
        } else if self.ctl.key.take().is_some() {
            card.overlay(None);
        }
        if new && self.mode == Mode::Edit {
            self.move_head();
        }
        // 60 pictures a second need frequent checks while a video plays (but the next one isn't there right away); otherwise relax
        let ms = if !paused { if new { 10 } else { 4 } } else if self.seek_hover().is_some() { 15 } else { 40 };
        a.after_ov(self.id, ms, |o, a| o.tick(a));
    }

    fn update_controls(&mut self) {
        let hover = self.seek_hover();
        let Some(p) = &self.player else { return };
        let show = p.paused() || Instant::now() < self.ctl_until || self.vol_drag;
        // redrawn ~4 times a second, and as the mouse moves along the seek bar
        let key = show.then(|| (p.paused(), (self.pos() * 4.0) as i64, (p.volume() * 1000.0) as i32, hover));
        if key != self.ctl.key {
            let im = key.is_some().then(|| self.render_controls(hover));
            self.ctl.key = key;
            if let Some(c) = &mut self.card {
                c.overlay(im);
                c.refresh();
            }
        }
    }

    fn render_controls(&mut self, hover: Option<i32>) -> (Image, i32, i32) {
        let s = self.s;
        let (card, p, cap) = (self.card.as_ref().unwrap(), self.player.as_ref().unwrap(), self.cap.as_ref().unwrap());
        let (vw, bh) = (card.vw, self.px(70.0));
        let mut im = Image::new(vw, bh, [0, 0, 0, 255]);
        for (y, row) in im.px.chunks_exact_mut(vw as usize * 4).enumerate() {
            let v = (215.0 * (y as f32 / (bh - 1) as f32).powf(1.2)) as u8;
            row.chunks_exact_mut(4).for_each(|p| p[3] = v);
        }
        let cy = bh - self.px(28.0);
        let fy = cy as f32;
        let dur = cap.dur().max(0.1);
        let bx = self.px(34.0);
        font(Icons, 19.0 * s).centered(&mut im, bx as f32, fy, if p.paused() { icon::PLAY } else { icon::PAUSE }, WHITE);
        let tf = font(Semibold, 14.5 * s);
        let text = format!("{} / {}", clock(self.pos()), clock(dur));
        let tx = bx + self.px(30.0);
        tf.draw(&mut im, tx as f32, fy, &text, WHITE, A::Lm);
        // volume (right)
        let vol_w = self.px(118.0);
        let vx0 = vw - self.px(28.0) - vol_w;
        let ix = vx0 - self.px(24.0);
        font(Icons, 17.0 * s).centered(&mut im, ix as f32, fy, if p.volume() <= 0.001 { "\u{E74F}" } else { "\u{E767}" }, WHITE);
        let (th, knob) = (self.px(4.0).max(3), self.px(13.0));
        let bar = |im: &mut Image, x: i32, w: i32, c: Rgba| {
            if w >= th {
                im.paste(&rrect_raw(w, th, th as f32 / 2.0, c, None, 0.0), x, cy - th / 2);
            }
        };
        bar(&mut im, vx0, vol_w, [255, 255, 255, 70]);
        let fill = (vol_w as f32 * p.volume()) as i32;
        bar(&mut im, vx0, fill, WHITE);
        im.paste(&disc(knob, WHITE), vx0 + fill - knob / 2, cy - knob / 2);
        let vol = (vx0, cy - self.px(20.0), vx0 + vol_w, cy + self.px(20.0));
        // progress (middle): click to jump
        let (sx0, sx1) = (tx + tf.len(&text) as i32 + self.px(24.0), ix - self.px(30.0));
        let mut seek = (0, 0, -1, -1);
        if sx1 - sx0 > self.px(60.0) {
            bar(&mut im, sx0, sx1 - sx0, [255, 255, 255, 60]);
            bar(&mut im, sx0, ((sx1 - sx0) as f64 * (self.pos() / dur).min(1.0)) as i32, WHITE);
            seek = (sx0, cy - self.px(18.0), sx1, cy + self.px(18.0));
            if let Some(h) = hover {
                // the time a click would jump to, above the mouse
                let hx = (h - card.vx).clamp(sx0, sx1);
                let (tip, hf) = (clock((hx - sx0) as f64 / (sx1 - sx0) as f64 * dur), font(Semibold, 13.5 * s));
                let mark = self.px(14.0);
                im.paste(&rrect(self.px(2.0).max(2), mark, 1.0, WHITE, None, 0.0), hx - self.px(1.0), cy - mark / 2);
                let (pw, ph) = ((hf.len(&tip) + 18.0 * s) as i32, self.px(23.0));
                let x = (hx - pw / 2).min(vw - pw - self.px(4.0)).max(self.px(4.0));
                let y = cy - self.px(13.0) - ph;
                im.paste(&rrect(pw, ph, ph as f32 / 2.0, [245, 245, 248, 255], None, 0.0), x, y);
                hf.centered(&mut im, x as f32 + pw as f32 / 2.0, y as f32 + ph as f32 / 2.0, &tip, [16, 16, 20, 255]);
            }
        }
        let oy = card.vh - bh;
        let in_window = |b: Box4| (card.vx + b.0, card.vy + oy + b.1, card.vx + b.2, card.vy + oy + b.3);
        (self.ctl.vol, self.ctl.seek) = (in_window(vol), in_window(seek));
        (im, 0, oy)
    }

    /// Where the mouse is along the seek bar (x in the preview window), or None.
    fn seek_hover(&self) -> Option<i32> {
        let (x, y) = self.mouse?;
        let ok = self.mode == Viewer && !self.vol_drag && self.cap.as_ref()?.dur() > 0.0 && in_box(self.ctl.seek, x, y);
        ok.then_some(x)
    }

    /// (the time in the clip at x on the seek bar, how much time two pixels are)
    fn seek_time(&self, x: i32) -> (f64, f64) {
        let (x0, x1) = (self.ctl.seek.0, self.ctl.seek.2);
        let (dur, w) = (self.cap.as_ref().map(|c| c.dur()).unwrap_or(0.0), (x1 - x0).max(1) as f64);
        (((x - x0) as f64 / w).clamp(0.0, 1.0) * dur, (2.0 * dur / w).max(0.25))
    }

    /// The mouse rests on the seek bar: get that spot ready, so a click plays on at once.
    fn plan_seek(&mut self, a: &mut App) {
        if let Some(id) = self.seek_plan.take() {
            a.cancel(id);
        }
        if self.seek_hover().is_none() {
            if let Some(p) = &mut self.player {
                p.prepare(None, 0.0);
            }
            return;
        }
        self.seek_plan = Some(a.after_ov(self.id, 40, |o, _| {
            o.seek_plan = None;
            if let Some(x) = o.seek_hover() {
                let (t, near) = o.seek_time(x);
                if let Some(p) = &mut o.player {
                    p.prepare(Some(t), near);
                }
            }
        }));
    }

    fn set_volume(&mut self, a: &mut App, v: f32) {
        let v = v.clamp(0.0, 1.0);
        for p in self.player.iter().chain(self.before.as_ref().map(|b| &b.player)) {
            p.set_volume(v);
        }
        let mut c = a.cfg.clone();
        c.set("preview_volume", (v as f64 * 100.0).round() / 100.0);
        a.set_cfg(c);
        self.vol_dirty = true;
        self.show_controls();
    }

    fn show_controls(&mut self) {
        self.ctl_until = Instant::now() + Duration::from_millis(2500);
    }

    fn drag_volume(&mut self, a: &mut App, x: i32) {
        let (x0, x1) = (self.ctl.vol.0, self.ctl.vol.2);
        self.set_volume(a, (x - x0) as f32 / (x1 - x0).max(1) as f32);
    }

    fn card_event(&mut self, a: &mut App, e: Ev) {
        if self.typing.is_some() && matches!(e, Ev::Down(..)) {
            a.after_ov(self.id, 15, |o, _| o.refocus());
            return self.end_typing(a, true);
        }
        if self.mode == Mode::Edit && !matches!(e, Ev::Wheel(_)) {
            return self.edit_card_event(a, e);
        }
        match e {
            Ev::Move(x, y, held) if self.mode == Viewer && self.player.is_some() => {
                self.show_controls();
                self.mouse = Some((x, y));
                self.vol_drag &= held;
                self.plan_seek(a);
                if self.vol_drag {
                    self.drag_volume(a, x);
                }
            }
            Ev::Leave => {
                self.mouse = None;
                self.plan_seek(a);
            }
            Ev::Up => self.vol_drag = false,
            Ev::Wheel(d) if matches!(self.mode, Viewer | Mode::Edit) => {
                if let Some(v) = self.player.as_ref().map(|p| p.volume()) {
                    self.set_volume(a, v + d as f32 / 120.0 * 0.05);
                }
            }
            Ev::Down(x, y) => {
                a.after_ov(self.id, 15, |o, _| o.refocus());
                if self.mode != Viewer || self.player.is_none() {
                    return;
                }
                self.show_controls();
                let bar = self.ctl.key.is_some();
                let v = self.ctl.vol;
                let edge = self.px(8.0);
                if bar && in_box((v.0 - edge, v.1, v.2 + edge, v.3), x, y) {
                    self.vol_drag = true;
                    self.drag_volume(a, x);
                } else if bar && in_box(self.ctl.seek, x, y) {
                    let (t, near) = self.seek_time(x);
                    self.hand_over();
                    if let Some(p) = &mut self.player {
                        p.play(0.0, None, Some(t), false, near);
                    }
                } else {
                    self.toggle_pause();
                }
            }
            _ => {}
        }
    }

    fn toggle_pause(&mut self) {
        self.hand_over();
        if let Some(p) = &self.player {
            p.pause(!p.paused());
            self.show_controls();
        }
    }

    fn stop_player(&mut self) {
        (self.player, self.before) = (None, None);
        self.clear_controls(); // no play bar left behind (e.g. over the next photo)
    }

    fn clear_controls(&mut self) {
        self.ctl = Controls { seek: (0, 0, -1, -1), vol: (0, 0, -1, -1), key: None };
        if let Some(c) = &mut self.card {
            c.overlay(None);
        }
    }

    // -- the video flies from its small picture to the middle, and back --------------------------
    /// Where the newest capture's picture is on the screen.
    fn thumb_spot(&self, p: &Path) -> Rect {
        if let Some(r) = self.shelf_spot(p) {
            return r;
        }
        let on = self.items.get(self.sel).is_some_and(|i| i.kind == Kind::Thumb);
        let k = if on { 1.08 } else { 1.0 };
        let (tw, th) = (self.px(TW), self.px(TH));
        let (w, h) = ((tw as f32 * k).floor(), (th as f32 * k).floor());
        let (cx, cy) = ((self.px(60.0) + tw / 2) as f32, (self.y0 + self.px(196.0)) as f32);
        ((cx - w / 2.0).floor(), (cy - h / 2.0).floor(), w, h)
    }

    fn new_fly(&mut self, cap: &Cap, now: Option<Pic>) {
        let Some((big, pad, aspect)) = self.card.as_ref().map(|c| (c.outer(), c.pad as f32, c.vh as f32 / c.vw as f32)) else { return };
        let opening = now.is_none();
        let small = { let k = 1.08; let (x, y, w, h) = self.thumb_spot(&cap.path); if opening && self.shelf.is_none() && w < self.px(TW) as f32 * k - 1.0 { (x - w * 0.04, y - h * 0.04, w * k, h * k) } else { (x, y, w, h) } };
        let tile = if self.shelf.is_some() { Pic::of(&self.capture_card(cap, small.2 as i32, small.3 as i32)) } else { Pic::of(&self.thumb_card(cap, self.px(TW), self.px(TH))) };
        let now = now.unwrap_or_else(|| {
            // its thumbnail, until the video's first picture is there
            let (w, h) = (480, (480.0 * aspect) as i32);
            let thumb = cap.info.lock().unwrap().thumb.clone();
            match thumb {
                Some(t) => Pic::new(w as usize, h as usize, letterbox(&t, w, h).data.clone()),
                None => Pic::of(&Image::new(w, h, [0, 0, 0, 255])),
            }
        });
        let f = Fly::new(cap.path.clone(), small, big, pad, (12.0 * self.s, 20.0 * self.s), card(255), tile, now, opening);
        f.win.own(&self.win);
        self.fly = Some(f);
    }

    fn fly_in(&mut self, a: &mut App, cap: &Cap) {
        if self.fly.is_none() {
            self.new_fly(cap, None);
        }
        if let (Some(f), Some(c)) = (&mut self.fly, &mut self.card) {
            c.quiet = true;
            f.real = false;
            f.go(1.0, 0.32);
            a.after_ov(self.id, 1, Overlay::fly_step); // (after the menu is redrawn)
        }
    }

    fn fly_step(&mut self, a: &mut App) {
        let t = Instant::now();
        let Some(spot) = self.fly.as_ref().map(|f| self.thumb_spot(&f.path)) else { return };
        let Some(f) = &mut self.fly else { return };
        f.begin();
        if f.opening() {
            let Some(c) = &mut self.card else { return };
            if !f.real && c.frame.is_some() {
                c.paint();
                if let Some(p) = c.picture() {
                    f.arrive(p);
                }
            }
            f.draw();
            let slow = !f.real && f.late();
            match f.landed {
                None if f.there() && (f.real && f.settled() || slow) => {
                    // the real preview comes up behind it, shadow and all…
                    f.landed = Some(Instant::now());
                    c.unveil();
                    a.animate(&c.win, (c.x, c.y, 255), 70, None);
                }
                Some(t) if t.elapsed().as_millis() >= 80 => {
                    // …and takes over: the same picture, so nobody sees the change. Now the video starts
                    self.last_fly = std::mem::take(&mut f.steps);
                    self.fly = None;
                    self.dirty = true;
                    return;
                }
                _ => {}
            }
        } else {
            if f.landed.is_some() {
                self.last_fly = std::mem::take(&mut f.steps);
                self.fly = None; // (the menu has drawn its picture there by now)
                return;
            }
            f.small = spot;
            f.draw();
            if f.there() {
                f.landed = Some(Instant::now());
                match &mut self.shelf {
                    Some(s) if self.mode == Mode::Shelf => s.fresh = true,
                    _ => self.dirty = true,
                }
            }
        }
        let ms = f.pace();
        a.next_step(self.id, t, ms, Overlay::fly_step);
    }

    /// Something else was picked while the video was still flying in: put it in its place at once.
    fn check_fly(&mut self) {
        if self.morph.as_ref().is_some_and(|m| m.1 != self.mode || self.cap.as_ref().is_none_or(|c| c.path != m.0.path)) {
            self.end_morph();
        }
        if self.fly.as_ref().is_some_and(|f| f.opening() && (self.mode != Viewer || self.cap.as_ref().is_none_or(|c| c.path != f.path))) {
            self.fly = None;
            if let Some(c) = &mut self.card {
                c.unveil();
                c.win.place(c.x, c.y, 255.0);
            }
        }
        if let Some(p) = self.player.as_ref().filter(|_| self.fly.is_none() && self.before.is_none()) {
            p.wait(false);
        }
    }

    /// The preview grows or shrinks from `from` (what it was, and its last picture) to where it is now.
    pub(super) fn start_morph(&mut self, a: &mut App, from: Rect, (p, (w, h)): (Pixels, (i32, i32))) {
        let (Some(c), Some(cap)) = (&mut self.card, &self.cap) else { return };
        let (to, pad) = (c.outer(), c.pad as f32);
        let grow = to.2 > from.2;
        let (small, big) = if grow { (from, to) } else { (to, from) };
        let f = Fly::morph(cap.path.clone(), small, big, pad, (12.0 * self.s, 20.0 * self.s), card(255), (&p, (w, h)), grow);
        f.win.own(&self.win);
        c.quiet = true;
        c.win.place(c.x, c.y, 0.0);
        self.morph = Some((f, self.mode, Some(p)));
        a.after_ov(self.id, 1, Overlay::morph_step); // (after the menu is redrawn)
    }

    fn morph_step(&mut self, a: &mut App) {
        let t = Instant::now();
        let (Some((f, _, last)), Some(c)) = (&mut self.morph, &mut self.card) else { return };
        f.begin();
        // the video plays on, on the way
        if let Some((p, size)) = c.newest().filter(|p| last.as_ref().is_none_or(|l| !Arc::ptr_eq(l, &p.0))) {
            f.next(&p, size);
            *last = Some(p);
        }
        f.draw();
        match f.landed {
            None if f.there() => {
                f.landed = Some(Instant::now());
                c.unveil();
                a.animate(&c.win, (c.x, c.y, 255), 70, None);
            }
            Some(t) if t.elapsed().as_millis() >= 80 => {
                self.last_fly = std::mem::take(&mut f.steps);
                self.morph = None;
                self.dirty = true; // (the arrows come back)
                return;
            }
            _ => {}
        }
        let ms = f.pace();
        a.next_step(self.id, t, ms, Overlay::morph_step);
    }

    fn end_morph(&mut self) {
        if self.morph.take().is_some() {
            if let Some(c) = &mut self.card {
                c.unveil();
                c.win.place(c.x, c.y, 255.0);
            }
        }
    }

    /// The menu changes size: the new one appears over the old one, which stays solid and still until it's covered
    /// (two half see-through menus would let the game or the desktop shine through).
    /// To a lower one it goes just the same, backwards: the old one fades away, with the new one ready behind it.
    pub(super) fn slide_menu(&mut self, a: &mut App) {
        a.stop_anim(&self.win);
        let lower = self.y0 > self.win.y.get();
        let old = self.win.ghost(lower);
        self.under = Some(old.clone());
        if lower {
            self.win.place(0, self.y0, 0.0);
            a.after_ov(self.id, 1, move |o, a| {
                // (after the menu is redrawn)
                if !o.closing {
                    o.win.place(0, o.y0, 255.0);
                    let (at, w) = ((old.x.get(), old.y.get(), 0), old.clone());
                    a.animate(&old, at, 170, Some(Box::new(move |_| w.destroy())));
                }
            });
            return;
        }
        self.win.raise(); // (in front of it: clicks are for the new one)
        self.win.place(0, self.y0, 0.0);
        a.after_ov(self.id, 1, |o, a| {
            // (after the menu is redrawn)
            if !o.closing {
                a.animate(&o.win, (0, o.y0, 255), 170, None);
            }
        });
        a.after(210, move |a| {
            let (at, w) = ((old.x.get(), old.y.get(), 0), old.clone());
            a.animate(&old, at, 120, Some(Box::new(move |_| w.destroy())));
        });
    }

    fn close_card(&mut self, a: &mut App) {
        self.fly = None;
        self.end_morph();
        if std::mem::take(&mut self.vol_dirty) {
            a.save_cfg();
        }
        self.stop_player();
        if let Some(c) = self.card.take() {
            let w = c.win.clone();
            a.animate(&w.clone(), (c.x, c.y, 0), 140, Some(Box::new(move |_| w.destroy())));
        }
    }

    fn leave_viewer(&mut self, a: &mut App) {
        self.typing = None;
        self.end_edit(a);
        let cap = self.cap.clone();
        let pick = cap.as_ref().map(|c| Pick::Cap(c.path.clone())).unwrap_or(Pick::Default);
        self.check_fly();
        let newest = a.gallery.recent(1, true).into_iter().next();
        if let Some(s) = &mut self.shelf {
            s.renew(&a.gallery);
        }
        let there = |c: &Cap| match &self.shelf {
            Some(s) => s.find(&c.path).is_some(),
            None => newest.is_some_and(|n| n.path == c.path),
        };
        let Some(cap) = cap.filter(|c| self.card.is_some() && there(c)) else {
            self.close_card(a); // an older one has no picture in the menu to go back to: it fades away
            return self.go_back(a, pick);
        };
        let now = self.card.as_ref().filter(|_| self.fly.is_none()).and_then(|c| c.picture());
        if std::mem::take(&mut self.vol_dirty) {
            a.save_cfg();
        }
        self.stop_player();
        self.go_back(a, pick);
        if now.is_some() {
            self.new_fly(&cap, now);
        }
        if let Some(c) = self.card.take() {
            a.stop_anim(&c.win);
            c.win.destroy();
        }
        if let Some(f) = &mut self.fly {
            f.go(0.0, 0.28);
            a.after_ov(self.id, 1, Overlay::fly_step); // (after the menu is redrawn)
        }
    }

    /// From a capture to where it was opened: the row, or the menu itself.
    fn go_back(&mut self, a: &mut App, pick: Pick) {
        match pick {
            Pick::Cap(p) if self.shelf.is_some() => self.enter_shelf(a, Some(p)),
            _ if self.shelf.is_some() => self.enter_shelf(a, None),
            pick => self.enter_main(a, pick),
        }
    }

    // -- delete -------------------------------------------------------------------------------------
    fn enter_confirm(&mut self, a: &mut App) {
        self.mode = Confirm;
        self.title = "Delete this capture?".into();
        self.items = vec![item(icon::DELETE, "Move to Recycle Bin", Act::Delete).red().sub("You can restore it from the Recycle Bin"), item(icon::CLOSE, "Cancel", Act::KeepIt)];
        self.sel = 1;
        a.gallery.recent(2, true); // the next one's picture is ready if you do delete this
        self.dirty = true;
    }

    fn do_delete(&mut self, a: &mut App) {
        let Some(cap) = self.cap.take() else { return };
        self.close_card(a);
        let next = self.nav_next(&cap.path);
        a.gallery.hide(&cap.path); // the next capture takes its place straight away
        let (g, post) = (a.gallery.clone(), a.post.clone());
        std::thread::spawn(move || {
            let mut why = String::new();
            for _ in 0..10 {
                match media::recycle(&cap.path) {
                    Recycle::Done => return g.refresh(&cap.path),
                    Recycle::Kept => return g.unhide(&cap.path), // no Recycle Bin on that drive and you said No
                    Recycle::Failed(e) => why = e,
                }
                std::thread::sleep(Duration::from_millis(250)); // the preview may hold the file for a moment
            }
            g.unhide(&cap.path);
            post.run(move |a| {
                a.toast("Couldn't delete", &why, Look::error().ms(6000));
            });
        });
        self.go_back(a, next);
    }

    /// The one beside it, for when it's gone.
    fn nav_next(&self, p: &Path) -> Pick {
        let i = self.nav.iter().position(|c| c.path == p);
        i.filter(|_| self.shelf.is_some()).and_then(|i| self.nav.get(i + 1).or_else(|| self.nav.get(i.checked_sub(1)?))).map_or(Pick::Default, |c| Pick::Cap(c.path.clone()))
    }

    // -- input ------------------------------------------------------------------------------------------
    pub fn to_settings(&mut self, a: &mut App) {
        if matches!(self.mode, Viewer | Confirm | Mode::Edit | EditAsk) {
            self.leave_viewer(a);
        }
        if self.mode != Settings {
            self.enter_settings(a);
        }
    }

    /// Windows also reports a mouse that rests, whenever what's under it changes: is it that?
    /// (up and down not to the pixel: the menu may still be sliding)
    fn rests(&mut self, x: i32, y: i32) -> bool {
        let (now, at) = (win::cursor_pos(), (x + self.win.x.get(), y + self.win.y.get()));
        if now == self.rest && at.0 == now.0 && (at.1 - now.1).abs() <= self.px(48.0) {
            return true;
        }
        self.rest = now;
        false
    }

    /// The mouse is over this place in the menu: pick the button there.
    fn point_at(&mut self, x: i32, y: i32) {
        if let Some(i) = self.hits.iter().position(|b| in_box(*b, x, y)).filter(|i| self.mode == Main && *i != self.sel) {
            self.sel = i;
            self.dirty = true;
        }
    }

    pub fn back_from_settings(&mut self, a: &mut App) {
        self.enter_main(a, Pick::Gear);
        self.veil_plan = Some((200, 200)); // the buttons come back once Settings has gone down
        self.unseen = Some(Unseen { until: Instant::now() + Duration::from_millis(270), mouse: win::cursor_pos(), moved: None });
        a.after_ov(self.id, 275, |o, _| {
            if let Some((x, y)) = o.unseen.as_mut().filter(|n| n.until <= Instant::now()).and_then(|n| n.moved.take()) {
                o.point_at(x, y);
            }
        });
    }

    fn act(&mut self, a: &mut App, i: usize) {
        let Some(act) = self.items.get(i).map(|i| i.act.clone()) else { return };
        match act {
            Act::Shot => {
                self.close(a, true);
                a.save_screenshot(self.press.clone());
            }
            Act::Clips => self.enter_clips(a),
            Act::Record => {
                self.close(a, true);
                a.toggle_recording(Some(self.press.t));
            }
            Act::Folder => {
                self.close(a, false); // File Explorer comes to the front instead
                a.tray_open_folder();
            }
            Act::Settings => self.enter_settings(a),
            Act::SeeAll => {
                a.gallery.rescan();
                self.enter_shelf(a, None);
            }
            Act::Clip(sec) => {
                self.close(a, true);
                a.save_clip(self.press.clone(), sec);
            }
            Act::BackToMain => self.enter_main(a, Pick::Clips),
            Act::View(c) => self.enter_viewer(a, c),
            Act::Edit => self.enter_edit(a),
            Act::Copy => self.copy_picture(a),
            Act::Confirm => self.enter_confirm(a),
            Act::Reveal => {
                if let Some(c) = &self.cap {
                    win::reveal(&c.path);
                }
            }
            Act::LeaveViewer => self.leave_viewer(a),
            Act::Delete => self.do_delete(a),
            Act::KeepIt => self.back_to_viewer(a),
            Act::AskSave | Act::SaveEdit(_) | Act::BackToEdit | Act::DropEdit => self.act_edit(a, act),
        }
    }

    fn back_to_viewer(&mut self, a: &mut App) {
        let Some(c) = self.cap.clone() else { return };
        if self.edit.is_some() {
            return self.leave_edit(a, c);
        }
        self.hand_over();
        self.enter_viewer(a, c);
    }

    /// The picture on the clipboard, to paste in a chat, a document or a paint program.
    fn copy_picture(&mut self, a: &mut App) {
        let Some(c) = self.cap.clone() else { return };
        let (post, id) = (a.post.clone(), self.id);
        std::thread::spawn(move || {
            let r = std::fs::read(&c.path).map_err(|e| why(&e)).and_then(|data| img::open(&c.path).map(|im| (win::dib(&im), data)));
            post.run(move |a| {
                let png = c.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"));
                let r = r.and_then(|(dib, data)| win::copy_picture(&dib, png.then_some(&data[..])));
                match r {
                    Ok(()) => a.with_ov(|o, _| {
                        if o.id == id && o.cap.as_ref().is_some_and(|n| n.path == c.path) {
                            for i in o.items.iter_mut().filter(|i| matches!(i.act, Act::Copy)) {
                                (i.icon, i.label, i.sub) = (icon::DONE.into(), "Copied".into(), "Now paste it anywhere".into());
                            }
                            o.dirty = true;
                        }
                    }),
                    Err(e) => {
                        a.toast("Couldn't copy the picture", &e, Look::error().ms(6000));
                    }
                }
            });
        });
    }

    fn key(&mut self, a: &mut App, vk: u32) {
        if self.mode == Mode::Shelf {
            return self.shelf_key(a, vk);
        }
        if vk & win::HELD != 0 && self.typing.is_none() {
            return;
        }
        self.rest = win::cursor_pos();
        if self.unseen.take().is_some_and(|n| Instant::now() < n.until) {
            self.drop_veil(a); // a key doesn't wait for the buttons: they're there at once
        }
        let k = vk as VIRTUAL_KEY;
        if self.typing.is_some() {
            return self.type_key(a, k);
        }
        if self.mode == Mode::Edit {
            return self.edit_key(a, k);
        }
        if k == VK_F2 && self.mode == Viewer {
            self.start_typing();
            return self.blink(a);
        }
        let shift = unsafe { GetKeyState(VK_SHIFT as i32) } < 0;
        let (mut dx, mut dy, mut tab) = (0, 0, 0);
        let (mut enter, mut back) = (false, false);
        match k {
            VK_LEFT | VK_A => dx = -1,
            VK_RIGHT | VK_D => dx = 1,
            VK_UP | VK_W => dy = -1,
            VK_DOWN | VK_S => dy = 1,
            VK_TAB => tab = if shift { -1 } else { 1 },
            VK_PRIOR => tab = -1,
            VK_NEXT => tab = 1,
            VK_SPACE if self.mode == Viewer && self.player.is_some() => return self.toggle_pause(),
            VK_RETURN | VK_SPACE => enter = true,
            VK_ESCAPE | VK_BACK => back = true,
            VK_DELETE => {}
            VK_1..=VK_9 => {
                if !matches!(self.mode, Main | Settings) {
                    self.act(a, (k - VK_1) as usize);
                }
                return;
            }
            _ => return,
        }
        if self.mode == Settings {
            return self.panel_key(a, dx, dy, tab, enter, back, k == VK_DELETE);
        }
        let n = self.items.len();
        if dx != 0 && n > 0 {
            self.sel = (self.sel + n).wrapping_add_signed(dx) % n;
            self.dirty = true;
        } else if enter {
            self.act(a, self.sel);
        } else if dy != 0 && self.mode == Viewer {
            self.flip(a, dy);
        } else if back {
            match self.mode {
                Main => self.close(a, true),
                Clips => self.enter_main(a, Pick::Clips),
                Viewer => self.leave_viewer(a),
                Confirm => self.back_to_viewer(a),
                EditAsk => self.act_edit(a, Act::BackToEdit),
                _ => {}
            }
        }
    }

    pub fn event(&mut self, a: &mut App, h: isize, e: Ev) {
        if self.closing {
            return;
        }
        if self.panel.as_ref().is_some_and(|p| p.win.hwnd == h) {
            return self.panel_event(a, e);
        }
        if let Some(r) = self.rise.as_ref().filter(|r| r.win.hwnd == h) {
            // clicks count while it's still coming up
            let e = match e {
                Ev::Move(x, y, b) => { let (x, y) = r.to_card(x, y); Ev::Move(x, y, b) }
                Ev::Down(x, y) => { let (x, y) = r.to_card(x, y); Ev::Down(x, y) }
                e => e,
            };
            return if self.panel.is_some() { self.panel_event(a, e) };
        }
        if self.card.as_ref().is_some_and(|c| c.win.hwnd == h) {
            return self.card_event(a, e);
        }
        if let Some(i) = self.arrows.iter().position(|a| a.as_ref().is_some_and(|a| a.0.hwnd == h)) {
            match e {
                Ev::Down(..) => {
                    a.after_ov(self.id, 15, |o, _| o.refocus());
                    if self.mode == Viewer {
                        self.flip(a, if i == 0 { -1 } else { 1 });
                    }
                }
                Ev::Move(..) if self.arrow_hover != Some(i) => {
                    self.arrow_hover = Some(i);
                    self.sync_arrows();
                }
                Ev::Leave => {
                    self.arrow_hover = None;
                    self.sync_arrows();
                }
                _ => {}
            }
            return;
        }
        let row = self.shelf.as_ref().is_some_and(|s| s.win.hwnd == h);
        if row && self.mode != Mode::Shelf {
            return;
        }
        if self.mode == Mode::Shelf && (row || self.win.hwnd == h) && self.shelf_event(a, row, &e) {
            return;
        }
        if self.win.hwnd != h {
            return;
        }
        let hit = |o: &Overlay, x: i32, y: i32| o.hits.iter().position(|b| in_box(*b, x, y));
        match e {
            Ev::FocusOut => {
                a.after_ov(self.id, 200, |o, a| o.check_focus(a));
            }
            Ev::Close => self.close(a, true),
            Ev::Wheel(_) if self.mode == Settings => self.panel_event(a, e),
            Ev::Key(k) if !self.modal && !self.listening() => self.key(a, k),
            Ev::Char(c) => self.type_char(c),
            _ if self.mode == Mode::Edit => self.edit_event(a, e),
            Ev::Down(x, y) if self.typing.is_some() => {
                if !in_box(self.name_box, x, y) {
                    self.end_typing(a, true);
                }
            }
            Ev::Down(x, y) if self.mode == Viewer && in_box(self.name_box, x, y) => {
                self.start_typing();
                self.blink(a);
            }
            Ev::Move(..) if self.typing.is_some() => {}
            Ev::Move(x, y, _) if self.mode == Viewer && in_box(self.name_box, x, y) != self.name_hot => {
                self.name_hot = !self.name_hot;
                self.dirty = true;
            }
            Ev::Move(x, y, _) if self.mode == Main && self.unseen.is_some() => {
                let Some(n) = &mut self.unseen else { return };
                let still = win::cursor_pos() == n.mouse && (x + self.win.x.get(), y + self.win.y.get()) == n.mouse;
                if Instant::now() < n.until {
                    n.moved = (!still).then_some((x, y));
                } else if !still {
                    self.unseen = None;
                    self.point_at(x, y);
                }
            }
            // (except the gear, which is still the chosen one: Settings turns around)
            Ev::Down(x, y) if self.mode == Main && self.unseen.as_ref().is_some_and(|n| Instant::now() < n.until) && hit(self, x, y) != Some(self.sel) => {}
            Ev::Move(x, y, _) if self.mode != Settings && self.rests(x, y) => {}
            Ev::Move(x, y, _) if self.mode != Settings => {
                if let Some(i) = hit(self, x, y).filter(|i| *i != self.sel) {
                    self.sel = i;
                    self.dirty = true;
                }
            }
            Ev::Down(x, y) if self.mode != Settings => {
                if let Some(i) = hit(self, x, y) {
                    self.act(a, i);
                }
            }
            _ => {}
        }
    }

    // -- window -------------------------------------------------------------------------------------------
    /// Clicking Echo's own panels must never take the keyboard away from the menu.
    pub fn refocus(&mut self) {
        let h = self.win.hwnd;
        if !self.closing && !self.modal && !(win::foreground() == h && win::has_focus(h)) {
            win::force_foreground(h);
        }
    }

    fn check_focus(&mut self, a: &mut App) {
        #[cfg(not(feature = "ship"))]
        if std::env::var_os("ECHO_KEEP_OPEN").is_some() {
            return; // (tests, while someone uses the PC)
        }
        if self.modal || self.listening() || win::has_focus(self.win.hwnd) && win::foreground() == self.win.hwnd {
            return;
        }
        // Just opened (e.g. from the tray, while the taskbar pop-up is still closing): a brief focus grab by Windows
        // shouldn't close the menu. And neither should one of Echo's own windows.
        if self.opened.elapsed().as_millis() < 1200 || win::window_pid(win::foreground()) == std::process::id() {
            return self.refocus();
        }
        info!("menu lost focus, closing");
        self.close(a, false);
    }

    pub fn close(&mut self, a: &mut App, give_back: bool) {
        if self.closing {
            return;
        }
        self.leave_settings(a, false);
        self.closing = true;
        (self.rise, self.sinking) = (None, None);
        self.drop_veil(a);
        self.keep_edit();
        self.edit = None;
        if std::mem::take(&mut self.vol_dirty) {
            a.save_cfg();
        }
        (self.player, self.before) = (None, None);
        self.close_shelf(a);
        self.card = None;
        self.fly = None;
        self.morph = None;
        if let Some(w) = self.under.take() {
            w.destroy();
        }
        self.arrows = [None, None];
        self.thumbs.clear();
        self.nav.clear();
        a.gallery.slim();
        let (w, prev) = (self.win.clone(), self.press.prev);
        a.animate(&w.clone(), (0, self.y0 + self.px(44.0), 0), 150, Some(Box::new(move |a: &mut App| {
            // If another app has come to the front meanwhile, handing focus back would only make Windows flash the
            // old app's taskbar button.
            let fg = win::foreground();
            let ours = fg == 0 || win::window_pid(fg) == std::process::id();
            w.destroy();
            if give_back && ours && win::is_window(prev) && a.ov.is_none() {
                win::set_foreground(prev);
            }
            a.trim_memory();
        })));
    }

    #[cfg(not(feature = "ship"))]
    pub fn describe(&self) -> serde_json::Value {
        let i: Vec<String> = self.items.iter().map(|i| if let Some(c) = i.cap() { format!("[{}]", c.path.display()) } else { format!("{} | {}", i.label, i.sub) }).collect();
        serde_json::json!({
            "mode": format!("{:?}", self.mode), "title": self.title, "items": i, "sel": self.sel, "hits": self.hits,
            "cap": self.cap.as_ref().map(|c| c.path.display().to_string()), "dur": self.cap.as_ref().map(|c| c.dur()),
            "pos": self.player.as_ref().map(|_| self.pos()), "paused": self.player.as_ref().map(|p| p.paused()), "how": self.player.as_ref().map(|p| p.how()),
            "frames": self.player.as_ref().map(|p| p.frame().0), "edit": self.describe_edit(), "name": self.describe_title(),
            "seek": self.ctl.seek, "vol": self.ctl.vol, "nav": self.nav_pos(), "nav_n": self.nav.len(), "modal": self.modal,
            "win": self.win.hwnd, "card": self.card.as_ref().map(|c| c.win.hwnd), "fly": self.fly.as_ref().map(|f| f.opening()), "morph": self.morph.is_some(), "rise": self.rise.as_ref().map(|r| r.up), "last_rise": self.last_rise, "veil": self.veil.as_ref().is_some_and(|v| v.0.alive.get()), "last_fly": self.last_fly, "card_xy": self.card.as_ref().map(|c| (c.x, c.y)),
            "arrows": self.arrows.iter().map(|a| a.as_ref().map(|a| (a.0.hwnd, a.1.0))).collect::<Vec<_>>(),
            "panel": self.describe_panel(), "shelf": self.describe_shelf(),
        })
    }
}

/// Put the edited `new` file in place of the capture: the original goes to the Recycle Bin, and the new one takes
/// its name and date.
fn replace_with(g: &Arc<media::Gallery>, src: &Path, new: &Path) -> Result<PathBuf, String> {
    let old = src.metadata().and_then(|m| m.modified());
    for i in 1.. {
        match media::recycle(src) {
            Recycle::Done => break,
            Recycle::Kept => return Err("you chose to keep it".into()),
            Recycle::Failed(e) if i == 20 => {
                warn!("couldn't recycle {} for replace: {e}", src.display());
                return Err("it's in use or can't be moved to the Recycle Bin".into());
            }
            Recycle::Failed(_) => std::thread::sleep(Duration::from_millis(250)), // the preview may still hold it
        }
    }
    g.refresh(src);
    let src = &src.with_extension(new.extension().unwrap_or_default()); // (an edited jpg is a png now)
    if src.exists() {
        return Ok(new.into());
    }
    if let Err(e) = media::safe_replace(new, src, 20) {
        warn!("couldn't rename the edited file: {e}");
        return Ok(new.into()); // the new clip is there, under its own name
    }
    if let (Ok(t), Ok(f)) = (old, std::fs::File::options().write(true).open(src)) {
        let _ = f.set_modified(t); // keeps its place among your captures
    }
    Ok(src.into())
}

use crate::img;
