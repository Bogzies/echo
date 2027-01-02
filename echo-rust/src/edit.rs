// Echo - Copyright (C) 2026 Bogzies and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Edit: trim, cut, volume, crop, speed and save a frame for videos; crop and blur for pictures. Nothing touches the
//! file until Save, and what you see is what you get. (Part of the menu in overlay.rs, in a taller window.)
use super::*;
use crate::media::{Job, Seg};
use std::cell::RefCell;

const TALL: f32 = 480.0; // the menu's height here (it's 408 elsewhere)
const SPEEDS: [f64; 6] = [0.25, 0.5, 1.0, 1.5, 2.0, 4.0];

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Tool {
    Trim,
    Cut,
    Volume,
    Crop,
    Speed,
    Frame,
    Blur,
}
const FOR_VIDEO: [Tool; 6] = [Tool::Trim, Tool::Cut, Tool::Volume, Tool::Crop, Tool::Speed, Tool::Frame];
const FOR_PICTURE: [Tool; 2] = [Tool::Crop, Tool::Blur];

impl Tool {
    fn look(self) -> (&'static str, &'static str) {
        match self {
            Tool::Trim => (icon::TRIM, "Trim"),
            Tool::Cut => ("", "Cut"), // (drawn)
            Tool::Volume => ("\u{E767}", "Volume"),
            Tool::Crop => ("\u{E7A8}", "Crop"),
            Tool::Speed => ("\u{EC4A}", "Speed"),
            Tool::Frame => (icon::CAMERA, "Save frame"),
            Tool::Blur => ("\u{E7B3}", "Blur"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Shape {
    Whole,
    Wide,
    Square,
    Upright,
    Free,
}
impl Shape {
    fn ratio(self) -> Option<f64> {
        match self {
            Shape::Wide => Some(16.0 / 9.0),
            Shape::Square => Some(1.0),
            Shape::Upright => Some(9.0 / 16.0),
            _ => None,
        }
    }
}

type Part = [f64; 4]; // x, y, width, height, as parts of the picture (0 to 1)
const ALL: Part = [0.0, 0.0, 1.0, 1.0];

/// Everything you changed. Undo is simply an older one of these.
#[derive(Clone, PartialEq, Debug)]
struct Plan {
    a: f64,
    b: f64,
    cuts: Vec<[f64; 2]>,
    vol: [f32; 2],
    mute: [bool; 2],
    quiet: Vec<(usize, [f64; 2])>, // silent parts: of which sound (0: the PC, 1: your voice), from and to
    shape: Shape,
    crop: Part,
    speed: f64,                   // of the whole clip, or of what's not in a part
    parts: Vec<([f64; 2], f64)>, // parts with a speed of their own
    boxes: Vec<(Part, bool)>, // hidden parts of a picture; true: a solid box
}

impl Plan {
    fn new(dur: f64) -> Plan {
        Plan { a: 0.0, b: dur, cuts: vec![], vol: [1.0; 2], mute: [false; 2], quiet: vec![], shape: Shape::Whole, crop: ALL, speed: 1.0, parts: vec![], boxes: vec![] }
    }

    /// The pieces that stay: from, to, speed.
    fn segs(&self) -> Vec<(f64, f64, f64)> {
        let mut cuts = self.cuts.clone();
        cuts.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let (mut keep, mut t) = (vec![], self.a);
        for [x, y] in cuts {
            if y <= t || x >= self.b {
                continue;
            }
            keep.push((t, x));
            t = y;
        }
        keep.push((t, self.b));
        let mut parts = self.parts.clone();
        parts.sort_by(|a, b| a.0[0].total_cmp(&b.0[0]));
        let mut out: Vec<(f64, f64, f64)> = vec![];
        for (x, y) in keep {
            let mut t = x;
            for ([p, q], speed) in parts.iter().filter(|p| p.0[0] < y && p.0[1] > x && p.1 != self.speed) {
                out.extend([(t, p.max(t), self.speed), (p.max(t), q.min(y), *speed)]);
                t = q.min(y);
            }
            out.push((t, y, self.speed));
        }
        out.retain(|s| s.1 - s.0 > 0.03);
        out
    }

    fn len(&self) -> f64 {
        self.segs().iter().map(|s| (s.1 - s.0) / s.2).sum()
    }

    /// Where a moment of the original is in the new clip.
    fn at(&self, t: f64) -> f64 {
        self.segs().iter().map(|s| (t.clamp(s.0, s.1) - s.0) / s.2).sum()
    }

    fn gains(&self) -> [f32; 2] {
        [0, 1].map(|i| if self.mute[i] { 0.0 } else { self.vol[i] })
    }

    /// The silent parts of each sound.
    fn quiet(&self) -> [Vec<[f64; 2]>; 2] {
        [0, 1].map(|i| self.quiet.iter().filter(|q| q.0 == i).map(|q| q.1).collect())
    }

    /// The other silent parts of this sound.
    fn other_quiet(&self, i: usize, one: usize) -> Vec<[f64; 2]> {
        self.quiet.iter().enumerate().filter(|(k, q)| *k != i && q.0 == one).map(|(_, q)| q.1).collect()
    }

    /// The other parts with their own speed.
    fn other_parts(&self, i: usize) -> Vec<[f64; 2]> {
        others(&self.parts.iter().map(|p| p.0).collect::<Vec<_>>(), i)
    }

    /// Let the preview sound like this.
    fn tune(&self, p: &Player) {
        p.gains(self.gains());
        p.quiet(self.quiet());
    }

    /// The part of the picture that stays, in its own pixels.
    fn crop_px(&self, (w, h): (i32, i32), even: bool) -> Option<Box4> {
        let c = self.crop;
        if self.shape == Shape::Whole || c == ALL {
            return None;
        }
        let e = |v: f64| if even { v as i32 & !1 } else { v as i32 };
        let (x, y) = (e(c[0] * w as f64 + 0.5), e(c[1] * h as f64 + 0.5));
        let (cw, ch) = (e((c[2] * w as f64).round()).min(e((w - x) as f64)), e((c[3] * h as f64).round()).min(e((h - y) as f64)));
        (cw < w || ch < h).then_some((x, y, cw.max(2), ch.max(2)))
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Grip {
    Start,
    End,
    CutEdge(usize, usize),
    CutAll(usize),
    PartEdge(usize, usize),
    PartAll(usize),
    QuietEdge(usize, usize),
    QuietAll(usize),
    /// on an empty bit of this sound's line: drag to silence a part, a click only goes there
    Draw(usize),
    Seek,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Do {
    NewCut,
    DropCut,
    NewQuiet,
    DropQuiet,
    DropPart,
    Shape(Shape),
    Speed(f64),
    Whole,
    ThisPart,
    SaveFrame,
    Step(i32),
    Solid(bool),
    DropBox,
}

#[derive(Clone, PartialEq, Debug)]
enum Opt {
    Time(&'static str, Grip),
    Pill(String, bool, Do),
    Volume(usize),
    Say(String, String), // plain words, then bold ones
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Tool(usize),
    Opt(usize),
    Slide(usize),
    Mute(usize),
    Bin,
    Line,
    Back,
    Undo,
    Save,
}

enum Drag {
    Line(Grip, f64, Plan),
    Volume(usize, Plan),
    /// a frame on the picture (None: the crop): which corner or side, where it was, where the mouse went down
    Frame(Option<usize>, (i32, i32), Part, (f64, f64), Plan),
}

pub(super) struct Edit {
    cap: Cap,
    dur: f64,
    fps: f64,
    size: (i32, i32),
    split: bool,
    tracks: usize,
    tools: &'static [Tool],
    tool: usize,
    plan: Plan,
    first: Plan,
    undo: Vec<Plan>,
    cut: usize,
    fast: usize,         // the part with its own speed you're working on
    hush: Option<usize>, // the silent part you're working on
    roomy: bool,         // there's space for one more button next to the sliders
    shown_box: Option<usize>,
    solid: bool,
    paused: bool,
    frame: i64, // Save frame: which picture is on show
    focus: Option<usize>,
    hover: Option<Hit>,
    hits: Vec<(Hit, Box4)>,
    opts: Vec<Opt>,
    drag: Option<Drag>,
    timer: Option<(u64, f64)>,
    strip: Option<Image>,
    waves: Option<Vec<Vec<f32>>>,
    waves_asked: bool,
    waves_done: bool,
    head: Option<Head>,
    full: Option<Arc<Image>>,
    fit: Option<Image>,
    label: Option<(bool, i64, i64)>,
    menu: (i32, i32, Image), // the menu's own height, place and background, for afterwards
}

impl Edit {
    fn now(&self) -> Tool {
        self.tools[self.tool]
    }
    fn changed(&self) -> bool {
        self.plan != self.first
    }
    fn grips(&self) -> Vec<(Grip, f64)> {
        let mut g = vec![];
        match self.now() {
            Tool::Cut => {
                if let Some(c) = self.plan.cuts.get(self.cut) {
                    g.extend([(Grip::CutEdge(self.cut, 0), c[0]), (Grip::CutEdge(self.cut, 1), c[1])]);
                }
            }
            Tool::Speed => {
                if let Some((p, _)) = self.plan.parts.get(self.fast) {
                    g.extend([(Grip::PartEdge(self.fast, 0), p[0]), (Grip::PartEdge(self.fast, 1), p[1])]);
                }
            }
            _ => {}
        }
        g.extend([(Grip::Start, self.plan.a), (Grip::End, self.plan.b)]);
        g
    }
    /// How fast what you're working on is: the chosen part, or the whole clip.
    fn speed(&self) -> f64 {
        self.plan.parts.get(self.fast).map_or(self.plan.speed, |p| p.1)
    }
    fn time_of(&self, g: Grip) -> f64 {
        let p = &self.plan;
        match g {
            Grip::Start => p.a,
            Grip::End => p.b,
            Grip::CutEdge(i, e) => p.cuts[i][e],
            Grip::CutAll(i) => p.cuts[i][0],
            Grip::PartEdge(i, e) => p.parts[i].0[e],
            Grip::PartAll(i) => p.parts[i].0[0],
            Grip::QuietEdge(i, e) => p.quiet[i].1[e],
            Grip::QuietAll(i) => p.quiet[i].1[0],
            Grip::Draw(_) => self.hush.and_then(|i| p.quiet.get(i)).map_or(0.0, |q| q.1[0]),
            Grip::Seek => 0.0,
        }
    }
    /// Move a grip, as far as it can go.
    fn put(&mut self, g: Grip, t: f64) {
        let old = self.plan.clone();
        let (p, least) = (&mut self.plan, 0.1);
        match g {
            Grip::Start => p.a = t.min(p.b - 0.5).max(0.0),
            Grip::End => p.b = t.max(p.a + 0.5).min(self.dur),
            // (parts of the same kind never lie over each other)
            Grip::CutEdge(i, e) => p.cuts[i] = pulled(p.cuts[i], e, t, least, &others(&p.cuts, i), self.dur),
            Grip::CutAll(i) => p.cuts[i] = moved(p.cuts[i], t, &others(&p.cuts, i), self.dur),
            Grip::PartEdge(i, e) => p.parts[i].0 = pulled(p.parts[i].0, e, t, least, &p.other_parts(i), self.dur),
            Grip::PartAll(i) => p.parts[i].0 = moved(p.parts[i].0, t, &p.other_parts(i), self.dur),
            Grip::QuietEdge(i, e) => p.quiet[i].1 = pulled(p.quiet[i].1, e, t, least, &p.other_quiet(i, p.quiet[i].0), self.dur),
            Grip::QuietAll(i) => p.quiet[i].1 = moved(p.quiet[i].1, t, &p.other_quiet(i, p.quiet[i].0), self.dur),
            Grip::Draw(_) | Grip::Seek => {}
        }
        if p.len() < 0.3 {
            self.plan = old; // (something has to stay)
        }
    }
    fn options(&self) -> Vec<Opt> {
        let p = &self.plan;
        let pill = |t: &str, on: bool, d: Do| Opt::Pill(t.into(), on, d);
        let length = || Opt::Say("New length  ".into(), format!("{}  of  {}", tstamp(p.len()), tstamp(self.dur)));
        match self.now() {
            Tool::Trim => vec![Opt::Time("Start", Grip::Start), Opt::Time("End", Grip::End), length()],
            Tool::Cut if p.cuts.is_empty() => vec![pill("Cut a part out", false, Do::NewCut), Opt::Say("Removes a part from the middle".into(), String::new())],
            Tool::Cut => {
                let i = self.cut.min(p.cuts.len() - 1);
                vec![Opt::Time("From", Grip::CutEdge(i, 0)), Opt::Time("To", Grip::CutEdge(i, 1)), pill("Another cut", false, Do::NewCut), pill("Put it back", false, Do::DropCut), length()]
            }
            Tool::Volume if self.tracks == 0 => vec![Opt::Say("This video has no sound".into(), String::new())],
            Tool::Volume => {
                let mut v = vec![Opt::Volume(0)];
                if self.split {
                    v.push(Opt::Volume(1));
                }
                if self.roomy {
                    v.push(pill("Mute a part", false, Do::NewQuiet));
                }
                v
            }
            Tool::Crop => {
                let mut v: Vec<Opt> = [("Original", Shape::Whole), ("Wide 16:9", Shape::Wide), ("Square 1:1", Shape::Square), ("Upright 9:16", Shape::Upright), ("Free", Shape::Free)].into_iter().map(|(t, s)| pill(t, p.shape == s, Do::Shape(s))).collect();
                if p.shape != Shape::Whole {
                    v.push(Opt::Say("Drag the frame, or its corners".into(), String::new()));
                }
                v
            }
            Tool::Speed => {
                let mut v: Vec<Opt> = SPEEDS.iter().map(|s| pill(&format!("{s}x"), self.speed() == *s, Do::Speed(*s))).collect();
                v.extend([pill("Whole clip", p.parts.is_empty(), Do::Whole), pill("This part", !p.parts.is_empty(), Do::ThisPart)]);
                v.push(if media::too_slow_to_hear(self.speed()) { Opt::Say("No sound at this speed".into(), String::new()) } else { Opt::Say("New length  ".into(), tstamp(p.len())) });
                v
            }
            Tool::Frame => vec![pill("Save this moment as a picture", false, Do::SaveFrame), pill("\u{E76B}", false, Do::Step(-1)), pill("\u{E76C}", false, Do::Step(1)), Opt::Say("One picture back or on".into(), String::new())],
            Tool::Blur => {
                let mut v = vec![pill("Blur", !self.solid, Do::Solid(false)), pill("Solid box", self.solid, Do::Solid(true))];
                if self.shown_box.is_some() {
                    v.push(pill("Remove", false, Do::DropBox));
                }
                v.push(Opt::Say("Drag a box over what you want to hide".into(), String::new()));
                v
            }
        }
    }
}

thread_local! {
    /// An edit you were in the middle of when the menu closed (you clicked a game, say): it's there when you come back.
    static LEFT: RefCell<Option<(PathBuf, f64, Plan)>> = const { RefCell::new(None) };
}

/// Hide a part of a picture. Blur keeps only a handful of colours from it, so nothing can be read any more.
fn hide(im: &mut Image, part: Part, solid: bool) {
    let (w, h) = (im.w as f64, im.h as f64);
    let (x0, y0) = ((part[0] * w) as i32, (part[1] * h) as i32);
    let (x1, y1) = ((((part[0] + part[2]) * w).ceil() as i32).min(im.w), (((part[1] + part[3]) * h).ceil() as i32).min(im.h));
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let b = if solid {
        Image::new(x1 - x0, y1 - y0, [12, 12, 14, 255])
    } else {
        let cell = (h / 36.0).max(6.0);
        let few = |n: i32| ((n as f64 / cell).round() as i32).max(1);
        im.crop(x0, y0, x1, y1).resize(few(x1 - x0), few(y1 - y0), Filter::Bilinear).resize(x1 - x0, y1 - y0, Filter::Bilinear)
    };
    let n = (b.w * 4) as usize;
    for y in 0..b.h {
        let (d, s) = ((((y0 + y) * im.w + x0) * 4) as usize, y as usize * n);
        im.px[d..d + n].copy_from_slice(&b.px[s..s + n]);
    }
}

/// The player from before (the viewer's, or Edit's on the way back), still going while the new one gets ready.
pub(super) struct Before {
    pub player: Player,
    pub size: (i32, i32),
    pub until: f64, // where the new one begins
    pub shown: u64,
    pub since: Instant,
}
const HAND_OVER: f64 = 0.45;

/// The playhead on the timeline, and what's under it.
struct Head {
    x: i32,
    y: i32,
    left: i32, // where `under` begins
    under: Image,
    pic: std::rc::Rc<Image>,
}

impl Overlay {
    fn up(&self, v: f32) -> i32 {
        self.h - self.px(v)
    }

    /// x, y, width, height of the timeline
    fn line(&self) -> Box4 {
        let w = ((self.w as f32 * 0.65) as i32).min(self.px(1660.0));
        ((self.w - w) / 2, self.up(404.0), w, self.px(66.0))
    }

    /// A new, smaller or bigger, preview in place of the current one, already showing the same picture.
    /// It grows or shrinks there, unless the old one wasn't in its place yet.
    pub(super) fn swap_card(&mut self, a: &mut App, mut new: Preview, morph: bool) {
        let old = self.card.take();
        let last = old.as_ref().and_then(|o| o.newest());
        new.other = last.clone();
        new.win.own(&self.win);
        self.card = Some(new);
        match (&old, last) {
            (Some(o), Some(last)) if morph => self.start_morph(a, o.outer(), last),
            _ => {
                if let Some(c) = &mut self.card {
                    c.unveil();
                    c.win.place(c.x, c.y, 255.0);
                }
            }
        }
        if let Some(o) = old {
            a.stop_anim(&o.win); // (only now: what replaces it is on the screen)
            o.win.destroy();
        }
    }

    pub(super) fn enter_edit(&mut self, a: &mut App) {
        let Some(cap) = self.cap.clone() else { return };
        self.check_fly();
        self.end_morph();
        let flying = self.fly.take().is_some();
        a.gallery.read_now(&cap);
        let (dur, fps, size, split, tracks) = {
            let i = cap.info.lock().unwrap();
            (i.dur, if i.fps > 0.0 { i.fps } else { 60.0 }, i.size, i.split, i.tracks)
        };
        if cap.video && dur <= 0.6 {
            a.toast("Can't edit this clip", if dur > 0.0 { "It's too short." } else { "Echo couldn't read how long it is." }, Look::error().ms(5000));
            return;
        }
        let at = self.pos();
        // (it plays on until Edit's own player is ready, unless there's an edit to go on with)
        let old = self.still_playing(at, dur);
        self.clear_controls();
        // a taller window, for the timeline
        let h = self.px(TALL);
        let bg = self.tall.take().unwrap_or_else(|| make_background(self.w, h, self.s));
        let menu = (self.h, self.y0, std::mem::replace(&mut self.bg, bg));
        (self.h, self.y0) = (h, self.sh - h);
        self.slide_menu(a);
        let first = Plan::new(dur);
        let left = LEFT.take().filter(|l| l.0 == cap.path && l.1 == cap.mtime && l.2.b <= dur).map(|l| l.2);
        self.edit = Some(Box::new(Edit {
            dur,
            fps,
            size,
            split,
            tracks,
            tools: if cap.video { &FOR_VIDEO } else { &FOR_PICTURE },
            tool: 0,
            undo: left.iter().map(|_| first.clone()).collect(),
            plan: left.unwrap_or_else(|| first.clone()),
            first,
            cut: 0,
            fast: 0,
            hush: None,
            roomy: true,
            shown_box: None,
            solid: false,
            paused: false,
            frame: 0,
            focus: None,
            hover: None,
            hits: vec![],
            opts: vec![],
            drag: None,
            timer: None,
            strip: None,
            waves: None,
            waves_asked: false,
            waves_done: false,
            head: None,
            full: None,
            fit: None,
            label: None,
            menu,
            cap: cap.clone(),
        }));
        self.mode = Mode::Edit;
        self.title = "Edit".into();
        let (top, foot) = self.edit_place(cap.video);
        let card = self.make_card(top, foot);
        self.swap_card(a, card, !flying);
        let (vw, vh) = self.card.as_ref().map(|c| (c.vw, c.vh)).unwrap();
        let (id, post, ff, path) = (self.id, a.post.clone(), a.ff.clone(), cap.path.clone());
        if cap.video {
            let (colors, easy, len) = {
                let i = cap.info.lock().unwrap();
                (i.colors, i.card, i.dur)
            };
            let p = Player::new(&a.ff, &cap.path, (vw, vh), len, colors, a.cfg.f("preview_volume") as f32);
            p.on_card(a.card_is_free(), easy);
            p.pair(split);
            self.player = Some(p);
            self.shown_frame = 0;
            let old = old.filter(|_| self.edit.as_ref().is_some_and(|e| !e.changed()));
            self.replay(a, if old.is_some() { at + HAND_OVER } else { at });
            if let (Some(old), Some(p)) = (old, &self.player) {
                p.wait(true);
                self.before = Some(old);
            }
            let (_, _, w, h) = self.line();
            std::thread::spawn(move || {
                let Some(mut im) = media::filmstrip(&ff, &path, dur, 14, h, colors.unwrap_or_default()).map(|i| i.resize(w, h, Filter::Lanczos)) else { return };
                im.mask_by(&rrect_raw(w, h, h as f32 * 0.14, WHITE, None, 0.0));
                post.run(move |a| a.with_ov(|o, _| o.for_edit(id, &path, |e| e.strip = Some(im))));
            });
            if !std::mem::replace(&mut self.ticking, true) {
                self.tick(a);
            }
        } else {
            std::thread::spawn(move || match img::open(&path) {
                Ok(im) => {
                    let fit = im.contain(vw, vh, true);
                    let im = Arc::new(im);
                    post.run(move |a| {
                        a.with_ov(|o, _| {
                            o.for_edit(id, &path, |e| {
                                e.size = (im.w, im.h);
                                e.full = Some(im);
                                e.fit = Some(fit);
                            });
                            o.show_picture();
                        })
                    });
                }
                Err(e) => error!("could not open {}: {e}", path.display()),
            });
        }
        self.show_marks();
        self.dirty = true;
    }

    fn for_edit(&mut self, id: u64, path: &Path, f: impl FnOnce(&mut Edit)) {
        if self.id == id {
            if let Some(e) = self.edit.as_mut().filter(|e| e.cap.path == path) {
                f(e);
                self.dirty = true;
            }
        }
    }

    /// Where Edit's preview goes: its top and foot on the screen.
    pub(super) fn edit_place(&self, video: bool) -> (i32, i32) {
        (self.px(40.0), self.sh - self.px(TALL) + self.px(if video { 37.0 } else { 90.0 }))
    }

    /// What plays now, to go on until a new player takes over a moment later. (None if it's paused or nearly at its end.)
    fn still_playing(&mut self, at: f64, dur: f64) -> Option<Before> {
        let now = self.player.take();
        let (player, size) = match self.before.take() {
            Some(b) => (b.player, b.size),
            None => (now?, self.card.as_ref().map(|c| (c.vw, c.vh))?),
        };
        let until = at + HAND_OVER;
        (!player.paused() && at > 0.0 && until + 0.5 < dur).then(|| Before { player, size, until, shown: 0, since: Instant::now() })
    }

    /// From Edit back to the viewer: the big preview again, from the same moment, playing on all the way.
    pub(super) fn leave_edit(&mut self, a: &mut App, cap: Cap) {
        let at = self.pos();
        let old = self.still_playing(at, cap.dur());
        // (only where the edit left the clip as it is: no cut and no other speed just ahead)
        let old = old.filter(|o| self.edit.as_ref().is_some_and(|e| e.plan.segs().iter().any(|s| s.2 == 1.0 && s.0 <= at && s.1 > o.until + 0.05)));
        self.resume = cap.video.then(|| (old.as_ref().map_or(at, |o| o.until), false));
        self.end_morph();
        self.end_edit(a);
        self.before = old;
        let card = self.big_card();
        self.mode = Mode::Viewer;
        self.swap_card(a, card, true);
        self.enter_viewer(a, cap);
    }

    /// The new player goes on from here.
    pub(super) fn hand_over(&mut self) {
        self.before = None;
        if let Some(p) = &self.player {
            p.wait(false);
        }
    }

    /// Back to the menu's own size. (The preview is still the small one.)
    pub(super) fn end_edit(&mut self, a: &mut App) {
        let Some(e) = self.edit.take() else { return };
        LEFT.set(None);
        if let Some((t, _)) = e.timer {
            a.cancel(t);
        }
        let (h, y0, bg) = e.menu;
        self.tall = Some(std::mem::replace(&mut self.bg, bg));
        (self.h, self.y0) = (h, y0);
        self.slide_menu(a);
        self.stop_player();
        if let Some(c) = &mut self.card {
            c.marks = Marks::default();
        }
        self.dirty = true;
    }

    /// The menu closes in the middle of an edit: keep it for next time.
    pub(super) fn keep_edit(&mut self) {
        if let Some(e) = self.edit.as_ref().filter(|e| e.changed()) {
            LEFT.set(Some((e.cap.path.clone(), e.cap.mtime, e.plan.clone())));
        }
    }

    // -- playing ------------------------------------------------------------------------------
    /// Play the clip as it would be saved, from `at` in the original (or show just that picture, when paused).
    fn replay(&mut self, a: &mut App, at: f64) {
        self.hand_over();
        let (Some(e), Some(p)) = (&mut self.edit, &mut self.player) else { return };
        if let Some((t, _)) = e.timer.take() {
            a.cancel(t);
        }
        e.plan.tune(p);
        if e.paused {
            p.show(at.min(e.dur - 0.15).max(0.0));
        } else {
            let s: Vec<Seg> = e.plan.segs().iter().map(|s| Seg { a: s.0, b: Some(s.1), speed: s.2 }).collect();
            p.play_pieces(&s, at, false);
        }
        self.dirty = true;
    }

    /// Show the picture at `t` soon: while something is dragged, not for every step.
    fn peek(&mut self, a: &mut App, t: f64) {
        let id = self.id;
        self.hand_over();
        let Some(e) = &mut self.edit else { return };
        if let Some(w) = &mut e.timer {
            w.1 = t;
            return;
        }
        let n = a.after_ov(id, 90, |o, _| {
            if let (Some(e), Some(p)) = (&mut o.edit, &mut o.player) {
                if let Some((_, t)) = e.timer.take() {
                    p.show(t.min(e.dur - 0.15).max(0.0));
                }
            }
        });
        e.timer = Some((n, t));
    }

    pub(super) fn pos(&self) -> f64 {
        if let Some(b) = &self.before {
            return b.player.pos();
        }
        self.player.as_ref().map(|p| p.pos()).unwrap_or(0.0)
    }

    fn edit_pause(&mut self, a: &mut App) {
        let at = self.pos();
        self.hand_over();
        let (Some(e), Some(p)) = (&mut self.edit, &self.player) else { return };
        e.paused = !e.paused;
        if e.paused {
            p.pause(true);
            if e.now() == Tool::Frame {
                self.show_frame(at);
            }
        } else {
            self.replay(a, at);
        }
        self.dirty = true;
    }

    /// Save frame: stand still on one exact picture.
    fn show_frame(&mut self, at: f64) {
        let (Some(e), Some(p)) = (&mut self.edit, &mut self.player) else { return };
        e.paused = true;
        e.frame = ((at * e.fps).round() as i64).clamp(0, ((e.dur - 0.05) * e.fps) as i64);
        p.show(((e.frame as f64 - 0.25) / e.fps).max(0.0));
        self.dirty = true;
    }

    /// The time under the picture, bottom left. Called while the video plays.
    pub(super) fn edit_label(&mut self) {
        let pos = self.pos();
        let s = self.s;
        let bh = self.px(70.0);
        let (Some(e), Some(card)) = (self.edit.as_mut().filter(|e| e.cap.video), &mut self.card) else { return };
        let key = Some((e.paused, (e.plan.at(pos) * 4.0) as i64, (e.plan.len() * 10.0) as i64));
        if key == e.label {
            return;
        }
        e.label = key;
        let text = format!("{} / {}", clock(e.plan.at(pos)), clock(e.plan.len()));
        let f = font(Semibold, 14.5 * s);
        let w = (f.len(&text) + 130.0 * s) as i32;
        let mut im = Image::new(w.min(card.vw), bh, [0; 4]);
        for y in 0..bh {
            for x in 0..im.w {
                let (u, v) = (x as f32 / im.w as f32, y as f32 / bh as f32);
                im.blend(x, y, [0, 0, 0, (200.0 * v.powf(1.2) * (1.0 - u * u)) as u8]);
            }
        }
        let cy = bh as f32 - 28.0 * s;
        font(Icons, 19.0 * s).centered(&mut im, 34.0 * s, cy, if e.paused { icon::PLAY } else { icon::PAUSE }, WHITE);
        f.draw(&mut im, 64.0 * s, cy, &text, WHITE, A::Lm);
        card.overlay(Some((im, 0, card.vh - bh)));
        card.refresh();
    }

    // -- changing things ----------------------------------------------------------------------
    /// Make one change, that Undo takes back in one go.
    fn make_change(&mut self, a: &mut App, at: Option<f64>, f: impl FnOnce(&mut Edit)) {
        let pos = self.pos();
        let Some(e) = &mut self.edit else { return };
        let old = e.plan.clone();
        f(e);
        if e.cap.video && e.plan.len() < 0.3 {
            e.plan = old.clone();
        }
        if e.plan != old {
            e.undo.push(old.clone());
            self.after_change(a, &old, at.unwrap_or(pos));
        }
        self.dirty = true;
    }

    fn after_change(&mut self, a: &mut App, old: &Plan, at: f64) {
        self.show_marks();
        let Some(e) = &mut self.edit else { return };
        e.label = None;
        e.cut = e.cut.min(e.plan.cuts.len().saturating_sub(1));
        e.fast = e.fast.min(e.plan.parts.len().saturating_sub(1));
        e.shown_box = e.shown_box.filter(|i| *i < e.plan.boxes.len());
        e.hush = e.hush.filter(|i| *i < e.plan.quiet.len());
        if !e.cap.video {
            self.show_picture();
        } else if e.plan.segs() != old.segs() {
            self.replay(a, at);
        } else if let Some(p) = &self.player {
            e.plan.tune(p);
        }
        self.edit_label();
        self.dirty = true;
    }

    fn edit_undo(&mut self, a: &mut App) {
        let pos = self.pos();
        let Some(e) = self.edit.as_mut().filter(|e| e.drag.is_none()) else { return };
        if let Some(p) = e.undo.pop() {
            let old = std::mem::replace(&mut e.plan, p);
            e.focus = None;
            self.after_change(a, &old, pos);
        }
    }

    fn pick_tool(&mut self, a: &mut App, i: usize) {
        let pos = self.pos();
        let Some(e) = &mut self.edit else { return };
        if i >= e.tools.len() || i == e.tool {
            return;
        }
        e.tool = i;
        e.focus = None;
        let t = e.now();
        if t == Tool::Frame {
            self.show_frame(pos);
        }
        if t == Tool::Volume {
            self.ask_waves(a);
        }
        self.show_marks();
        self.dirty = true;
    }

    fn wave_bars(&self) -> usize {
        (self.line().2 / self.px(4.0).max(3)).max(1) as usize
    }

    fn ask_waves(&mut self, a: &mut App) {
        let w = self.wave_bars();
        let id = self.id;
        let Some(e) = &mut self.edit else { return };
        if e.tracks == 0 || std::mem::replace(&mut e.waves_asked, true) {
            return;
        }
        let (ff, post, path, dur, split) = (a.ff.clone(), a.post.clone(), e.cap.path.clone(), e.dur, e.split);
        std::thread::spawn(move || {
            crate::lines::find(&ff, &path, split, dur, |l| {
                let (v, done, path) = (l.bars(w, dur), l.done, path.clone());
                post.run(move |a| a.with_ov(|o, _| o.for_edit(id, &path, |e| (e.waves, e.waves_done) = (Some(v), done))));
            });
        });
    }

    fn edit_do(&mut self, a: &mut App, d: Do) {
        let pos = self.pos();
        match d {
            Do::NewCut => self.make_change(a, None, |e| {
                let Some(c) = room(&e.plan.cuts, e.plan.a, e.plan.b, pos, e.dur) else { return };
                e.plan.cuts.push(c);
                e.cut = e.plan.cuts.len() - 1;
            }),
            Do::DropCut => self.make_change(a, None, |e| {
                if e.cut < e.plan.cuts.len() {
                    e.plan.cuts.remove(e.cut);
                }
            }),
            Do::NewQuiet => self.make_change(a, None, |e| {
                // in the sound you last worked on; at first that's your voice
                let one = match e.hush.and_then(|i| e.plan.quiet.get(i)) {
                    Some(q) => q.0,
                    None => usize::from(e.split && !e.plan.mute[1]),
                };
                let Some(q) = room(&e.plan.quiet()[one], e.plan.a, e.plan.b, pos, e.dur) else { return };
                e.plan.quiet.push((one, q));
                e.hush = Some(e.plan.quiet.len() - 1);
            }),
            Do::DropQuiet => self.make_change(a, None, |e| {
                if let Some(i) = e.hush.take().filter(|i| *i < e.plan.quiet.len()) {
                    e.plan.quiet.remove(i);
                }
            }),
            Do::Shape(s) => self.make_change(a, None, |e| {
                e.plan.shape = s;
                let (w, h) = (e.size.0 as f64, e.size.1 as f64);
                e.plan.crop = match s.ratio() {
                    Some(r) if w / h > r => [(1.0 - h * r / w) / 2.0, 0.0, h * r / w, 1.0],
                    Some(r) => [0.0, (1.0 - w / r / h) / 2.0, 1.0, w / r / h],
                    None if s == Shape::Free => [0.1, 0.1, 0.8, 0.8],
                    None => ALL,
                };
            }),
            Do::Speed(s) => self.make_change(a, None, |e| match e.plan.parts.get_mut(e.fast) {
                Some(p) => p.1 = s,
                None => e.plan.speed = s,
            }),
            Do::Whole => self.make_change(a, None, |e| {
                e.plan.speed = e.speed();
                e.plan.parts.clear();
            }),
            Do::ThisPart => self.make_change(a, None, |e| {
                let taken: Vec<_> = e.plan.parts.iter().map(|p| p.0).collect();
                let Some(p) = room(&taken, e.plan.a, e.plan.b, pos, e.dur) else { return };
                // the first takes over the clip's speed. (Choosing a part means you want it to look different)
                let speed = std::mem::replace(&mut e.plan.speed, 1.0);
                e.plan.parts.push((p, if speed == 1.0 { 0.5 } else { speed }));
                e.fast = e.plan.parts.len() - 1;
            }),
            Do::DropPart => self.make_change(a, None, |e| {
                if e.fast < e.plan.parts.len() {
                    e.plan.parts.remove(e.fast);
                }
            }),
            Do::SaveFrame => self.save_frame(a),
            Do::Step(n) => self.step_frame(n),
            Do::Solid(on) => {
                if let Some(e) = &mut self.edit {
                    e.solid = on;
                }
                self.make_change(a, None, |e| {
                    if let Some(b) = e.shown_box.and_then(|i| e.plan.boxes.get_mut(i)) {
                        b.1 = on;
                    }
                });
            }
            Do::DropBox => self.make_change(a, None, |e| {
                if let Some(i) = e.shown_box.take() {
                    e.plan.boxes.remove(i);
                }
            }),
        }
    }

    fn step_frame(&mut self, n: i32) {
        let pos = self.pos();
        let Some(e) = self.edit.as_ref().filter(|e| e.cap.video) else { return };
        let at = if e.paused && e.now() == Tool::Frame { e.frame as f64 / e.fps } else { pos };
        self.show_frame(at + n as f64 / e.fps);
    }

    // -- saving -----------------------------------------------------------------------------------
    fn ask_save(&mut self, a: &mut App) {
        let Some(e) = &mut self.edit else { return };
        if !e.changed() {
            a.toast("Nothing to save yet", "Change something first.", Look::icon(icon::SAVE).ms(2500));
            return;
        }
        e.drag = None;
        self.slide_menu(a);
        self.mode = Mode::EditAsk;
        self.title = "Save your edit".into();
        self.items = vec![
            item(icon::SAVE, "Save a copy", Act::SaveEdit(false)).sub("Your original is kept"),
            item(icon::REPLACE, "Replace original", Act::SaveEdit(true)).sub("The original goes to the Recycle Bin"),
            item(icon::BACK, "Back", Act::BackToEdit).sub("Keep editing"),
        ];
        self.sel = 0;
        self.dirty = true;
    }

    fn ask_leave(&mut self, a: &mut App) {
        if !self.edit.as_ref().is_some_and(|e| e.changed()) {
            return self.back_to_viewer(a);
        }
        self.slide_menu(a);
        self.mode = Mode::EditAsk;
        self.title = "Leave without saving?".into();
        self.items = vec![item(icon::SAVE, "Save", Act::AskSave), item(icon::CLOSE, "Don't save", Act::DropEdit).red().sub("Your changes are lost, the original stays as it is"), item(icon::BACK, "Keep editing", Act::BackToEdit)];
        self.sel = 0;
        self.dirty = true;
    }

    pub(super) fn act_edit(&mut self, a: &mut App, act: Act) {
        match act {
            Act::AskSave => self.ask_save(a),
            Act::BackToEdit => {
                self.slide_menu(a);
                self.mode = Mode::Edit;
                self.items.clear();
                self.dirty = true;
            }
            Act::DropEdit => self.back_to_viewer(a),
            Act::SaveEdit(r) => self.save_edit(a, r),
            _ => {}
        }
    }

    fn save_edit(&mut self, a: &mut App, replace: bool) {
        let Some(e) = &self.edit else { return };
        let (cap, plan, full) = (e.cap.clone(), e.plan.clone(), e.full.clone());
        if !cap.video && full.is_none() {
            return;
        }
        let on_grid = |t: f64| ((t * e.fps).round() / e.fps).min(e.dur);
        let segs: Vec<_> = plan.segs().into_iter().map(|(x, y, s)| (on_grid(x), on_grid(y), s)).filter(|s| s.1 - s.0 > 0.02).collect();
        let crop = plan.crop_px(e.size, cap.video);
        let colors = cap.info.lock().unwrap().colors.unwrap_or_default();
        let job = Job { same_picture: crop.is_none() && segs == [(0.0, on_grid(e.dur), 1.0)], segs, crop, gains: plan.gains(), quiet: plan.quiet(), split: e.split, tracks: e.tracks, fps: e.fps, colors };
        let len = if cap.video { plan.len() } else { 0.0 };
        let kind = if cap.video { "mp4" } else { "png" };
        let out = beside(&cap.path, "edited", kind);
        let what = if cap.video { clock(len) } else { "Picture".into() };
        let toast = a.toast(if replace { "Replacing the original…" } else { "Saving your edit…" }, &what, Look::icon("\u{E70F}").busy());
        let enc = match (a.rec.encoder(), a.cfg.s("encoder")) {
            (e, "auto") => e, // (empty: nothing captured yet)
            (_, chosen) => chosen.to_string(),
        };
        let (q, ff, g, post) = (a.cfg.i("quality"), a.ff.clone(), a.gallery.clone(), a.post.clone());
        a.saving += 1; // (Echo doesn't close or pause in the middle of it)
        std::thread::spawn(move || {
            // always written as a new file first: the original is only touched once that's safe
            let made = match full {
                Some(im) => {
                    let mut im = (*im).clone();
                    for (b, solid) in &plan.boxes {
                        hide(&mut im, *b, *solid);
                    }
                    if let Some((x, y, w, h)) = crop {
                        im = im.crop(x, y, x + w, y + h);
                    }
                    let tmp = with_suffix(&out, ".part");
                    let r = write_png(&im, &tmp).map_err(|e| why(&e)).and_then(|_| media::safe_replace(&tmp, &out, 40));
                    if r.is_err() {
                        let _ = std::fs::remove_file(&tmp);
                    }
                    r
                }
                None => media::save_edit(&ff, &cap.path, &job, &out, &enc, q),
            };
            let r = made.map(|_| {
                let (mut path, mut say) = (out.clone(), ("Edit saved", what.clone(), false));
                if replace {
                    say = match replace_with(&g, &cap.path, &out) {
                        Ok(p) => {
                            path = p;
                            ("Original replaced", format!("{what}  ·  the old one is in the Recycle Bin"), false)
                        }
                        Err(why) => ("Saved as a copy instead", format!("Couldn't replace the original: {why}"), true),
                    };
                }
                let thumb = if cap.video { media::frame_at(&ff, &path, (len - 0.5).max(0.0), false, if job.same_picture { job.colors } else { media::Colors::Bt709 }) } else { None };
                g.prime(&path, thumb, len);
                (path, say)
            });
            let made = r.as_ref().ok().map(|(p, _)| p.clone()).filter(|_| cap.video && job.tracks > 0);
            post.run(move |a| {
                a.saving -= 1;
                match r {
                    Ok((path, (title, sub, failed))) => {
                        let l = Look::icon("\u{E70F}").click(Click::Reveal(path));
                        a.set_toast(toast, title, &sub, if failed { l.color(RED).ms(7000) } else { l });
                    }
                    Err(e) => {
                        a.dismiss(toast);
                        a.show_error("Couldn't save the edit", &e);
                    }
                }
                a.apply_pending();
            });
            if let Some(p) = made {
                if let Ok(i) = media::probe(&ff, &p) {
                    crate::lines::prepare(&ff, &p, &p, i.split, i.dur); // (muting one leaves only the mix)
                }
            }
        });
        self.leave_viewer(a); // also lets go of the original (the preview had it open)
    }

    fn save_frame(&mut self, a: &mut App) {
        let Some(e) = &self.edit else { return };
        let (src, t, crop) = (e.cap.path.clone(), (e.frame as f64 - 0.25) / e.fps, e.plan.crop_px(e.size, true));
        let out = beside(&src, "frame", "png");
        let colors = e.cap.info.lock().unwrap().colors.unwrap_or_default();
        let (ff, g, post) = (a.ff.clone(), a.gallery.clone(), a.post.clone());
        a.saving += 1;
        std::thread::spawn(move || {
            let r = media::save_frame(&ff, &src, t, crop, &out, colors);
            if r.is_ok() {
                g.prime(&out, None, 0.0);
            }
            post.run(move |a| {
                a.saving -= 1;
                match r {
                    Ok(()) => {
                        a.toast("Picture saved", "Next to your clip", Look::icon(icon::CAMERA).click(Click::Reveal(out)));
                    }
                    Err(e) => a.show_error("Couldn't save the picture", &e),
                }
                a.apply_pending();
            });
        });
    }

    // -- the frames on the picture ---------------------------------------------------------------
    /// Where the picture itself is on the preview (it can have black beside it).
    fn picture_box(&self) -> Option<(f64, f64, f64, f64)> {
        let (e, c) = (self.edit.as_ref()?, self.card.as_ref()?);
        let (w, h) = (e.size.0.max(1) as f64, e.size.1.max(1) as f64);
        let k = (c.vw as f64 / w).min(c.vh as f64 / h);
        Some(((c.vw as f64 - w * k) / 2.0, (c.vh as f64 - h * k) / 2.0, w * k, h * k))
    }

    fn show_marks(&mut self) {
        let Some((x, y, w, h)) = self.picture_box() else { return };
        let (Some(e), Some(c)) = (&self.edit, &mut self.card) else { return };
        let on = |p: Part| ((x + p[0] * w).round() as i32, (y + p[1] * h).round() as i32, (x + (p[0] + p[2]) * w).round() as i32, (y + (p[1] + p[3]) * h).round() as i32);
        let mut m = Marks { line: ((2.5 * self.s) as i32).max(2), ..Default::default() };
        if e.plan.shape != Shape::Whole {
            let tool = e.now() == Tool::Crop;
            m.keep = Some((on(e.plan.crop), !tool));
            if tool {
                m.frames.push((on(e.plan.crop), true));
            }
        }
        if e.now() == Tool::Blur {
            if let Some((b, _)) = e.shown_box.and_then(|i| e.plan.boxes.get(i)) {
                m.frames.push((on(*b), false));
            }
        }
        if m != c.marks {
            c.marks = m;
            c.refresh();
        }
    }

    /// The picture with everything hidden that you covered.
    fn show_picture(&mut self) {
        let (Some(e), Some(c)) = (&self.edit, &mut self.card) else { return };
        let Some(fit) = &e.fit else { return };
        let mut im = fit.clone();
        for (b, solid) in &e.plan.boxes {
            hide(&mut im, *b, *solid);
        }
        let mut full = Image::new(c.vw, c.vh, [0, 0, 0, 255]);
        full.paste(&im, (c.vw - im.w) / 2, (c.vh - im.h) / 2);
        let mut b = vec![0; full.px.len()];
        full.premul_bgra(&mut b);
        (c.frame, c.other) = (Some(Arc::new(media::Picture { data: b, colors: media::Colors::Bgra })), None);
        self.show_marks();
        if let Some(c) = &self.card {
            c.refresh();
        }
    }

    pub(super) fn edit_card_event(&mut self, a: &mut App, ev: Ev) {
        let Some((bx, by, bw, bh)) = self.picture_box() else { return };
        let (near, label) = (self.px(22.0) as f64, (self.px(230.0), self.px(64.0)));
        let Some((cx, cy, ch)) = self.card.as_ref().map(|c| (c.vx, c.vy, c.vh)) else { return };
        let Some(e) = &mut self.edit else { return };
        let to = |x: i32, y: i32| (((x - cx) as f64 - bx) / bw, ((y - cy) as f64 - by) / bh);
        // which corner or side of a frame is under the mouse: (0, 0) is its inside
        let side = |p: Part, x: f64, y: f64| -> Option<(i32, i32)> {
            let one = |v: f64, lo: f64, n: f64, all: f64| -> Option<i32> {
                let (d0, d1, r) = ((v - lo) * all, (v - lo - n) * all, near.min(n * all / 3.0));
                if d0 < -near || d1 > near { None } else if d0 < r { Some(-1) } else if d1 > -r { Some(1) } else { Some(0) }
            };
            Some((one(x, p[0], p[2], bw)?, one(y, p[1], p[3], bh)?))
        };
        match ev {
            Ev::Down(x, y) => {
                a.after_ov(self.id, 15, |o, _| o.refocus());
                let (fx, fy) = to(x, y);
                let on_label = e.cap.video && x - cx < label.0 && y - cy > ch - label.1;
                match e.now() {
                    Tool::Crop if !on_label => {
                        if e.plan.shape == Shape::Whole {
                            return if e.cap.video { self.edit_pause(a) };
                        }
                        let r = e.plan.crop;
                        if let Some(mut s) = side(r, fx, fy) {
                            if e.plan.shape != Shape::Free && (s.0 == 0 || s.1 == 0) {
                                s = (0, 0); // (a fixed shape is sized by its corners)
                            }
                            e.drag = Some(Drag::Frame(None, s, r, (fx, fy), e.plan.clone()));
                        }
                    }
                    Tool::Blur => {
                        let before = e.plan.clone();
                        let found = e.shown_box.into_iter().chain((0..e.plan.boxes.len()).rev()).find_map(|i| Some((i, side(e.plan.boxes[i].0, fx, fy)?)));
                        if let Some((i, s)) = found {
                            e.shown_box = Some(i);
                            e.solid = e.plan.boxes[i].1;
                            e.drag = Some(Drag::Frame(Some(i), s, e.plan.boxes[i].0, (fx, fy), before));
                        } else if (0.0..=1.0).contains(&fx) && (0.0..=1.0).contains(&fy) {
                            e.plan.boxes.push(([fx, fy, 0.0, 0.0], e.solid));
                            let i = e.plan.boxes.len() - 1;
                            e.shown_box = Some(i);
                            e.drag = Some(Drag::Frame(Some(i), (1, 1), [fx, fy, 0.0, 0.0], (fx, fy), before));
                        }
                        self.show_marks();
                        self.dirty = true;
                    }
                    _ if e.cap.video => self.edit_pause(a),
                    _ => {}
                }
            }
            Ev::Move(x, y, true) => {
                let (fx, fy) = to(x, y);
                let Some(Drag::Frame(which, (sx, sy), r, (x0, y0), _)) = &e.drag else { return };
                let (which, sx, sy, r) = (*which, *sx, *sy, *r);
                let part = if (sx, sy) == (0, 0) {
                    [(r[0] + fx - x0).clamp(0.0, 1.0 - r[2]), (r[1] + fy - y0).clamp(0.0, 1.0 - r[3]), r[2], r[3]]
                } else {
                    // width for each bit of height, in parts of the picture
                    let ratio = if which.is_none() { e.plan.shape.ratio().map(|q| q * e.size.1 as f64 / e.size.0 as f64) } else { None };
                    resized(r, (sx, sy), (fx - x0, fy - y0), ratio, if which.is_none() { 0.1 } else { 0.0 })
                };
                match which {
                    None => e.plan.crop = part,
                    Some(i) => e.plan.boxes[i].0 = part,
                }
                if which.is_some() { self.show_picture() } else { self.show_marks() }
                self.dirty = true;
            }
            Ev::Up => {
                let Some(Drag::Frame(which, _, _, _, before)) = e.drag.take() else { return };
                if let Some(i) = which {
                    let b = e.plan.boxes[i].0;
                    if b[2] * bw < 6.0 || b[3] * bh < 6.0 {
                        e.plan.boxes.remove(i); // only a click
                        e.shown_box = None;
                    }
                }
                if e.plan != before {
                    e.undo.push(before);
                }
                if which.is_some() { self.show_picture() } else { self.show_marks() }
                self.dirty = true;
            }
            _ => {}
        }
    }

    // -- the menu window ---------------------------------------------------------------------------
    fn edit_time_at(&self, x: i32) -> f64 {
        let (x0, _, w, _) = self.line();
        ((x - x0) as f64 / w as f64).clamp(0.0, 1.0) * self.edit.as_ref().map(|e| e.dur).unwrap_or(0.0)
    }

    fn edit_slide(&mut self, a: &mut App, i: usize, x: i32) {
        let Some(e) = &mut self.edit else { return };
        if let Some(b) = e.hits.iter().find(|h| h.0 == Hit::Slide(i)).map(|h| h.1) {
            let m = (12.0 * self.s) as i32; // (the box is a little wider than the bar)
            let v = ((x - b.0 - m) as f32 / (b.2 - b.0 - 2 * m).max(1) as f32).clamp(0.0, 1.0);
            e.plan.vol[i] = (v * 100.0).round() / 100.0;
            e.plan.mute[i] = false;
            if let Some(p) = &self.player {
                e.plan.tune(p);
            }
        }
        let _ = a;
        self.dirty = true;
    }

    pub(super) fn edit_event(&mut self, a: &mut App, ev: Ev) {
        let (reach, at_line) = (self.px(15.0), self.line());
        match ev {
            Ev::Move(x, y, true) if self.edit.as_ref().is_some_and(|e| e.drag.is_some()) => {
                let t = self.edit_time_at(x);
                let Some(e) = &mut self.edit else { return };
                match &e.drag {
                    Some(Drag::Volume(i, _)) => {
                        let i = *i;
                        self.edit_slide(a, i, x);
                    }
                    Some(Drag::Line(g, off, _)) => {
                        let (g, off) = (*g, *off);
                        let show = if g == Grip::Seek {
                            t
                        } else if let Grip::Draw(one) = g {
                            // from where the mouse went down to where it is; back at the start: nothing
                            let Some(Drag::Line(_, _, before)) = &e.drag else { return };
                            e.plan.quiet.clone_from(&before.quiet);
                            e.hush = None;
                            let (from, to) = (off.min(t), off.max(t));
                            if (to - from) / e.dur * at_line.2 as f64 >= reach as f64 / 2.0 {
                                // (only as far as the next silent part)
                                let (lo, hi) = free_around(&e.plan.quiet()[one], [off, off], e.dur);
                                let to = to.min(hi).max(from.max(lo) + 0.1).min(hi);
                                let from = from.max(lo).min(to - 0.1).max(lo);
                                if to - from > 0.09 {
                                    e.plan.quiet.push((one, [from, to]));
                                    e.hush = Some(e.plan.quiet.len() - 1);
                                }
                            }
                            t
                        } else {
                            if let (Grip::QuietAll(i), true) = (g, e.split) {
                                // (it can be moved to the other sound too)
                                let up = (y - at_line.1) as f64 / at_line.3 as f64;
                                let (one, [x, y]) = (usize::from(up > 0.5), e.plan.quiet[i].1);
                                if (up - 0.5).abs() > 0.12 && gaps(&e.plan.other_quiet(i, one), 0.0, e.dur).iter().any(|g| g.1 - g.0 >= y - x) {
                                    e.plan.quiet[i].0 = one;
                                }
                            }
                            e.put(g, t - off);
                            e.time_of(g)
                        };
                        e.label = None;
                        self.peek(a, show);
                        self.dirty = true;
                    }
                    _ => {}
                }
            }
            Ev::Move(x, y, _) => {
                let Some(e) = &mut self.edit else { return };
                let h = e.hits.iter().find(|h| in_box(h.1, x, y)).map(|h| h.0);
                if h != e.hover {
                    e.hover = h;
                    self.dirty = true;
                }
            }
            Ev::Leave => {
                if let Some(e) = &mut self.edit {
                    e.hover = None;
                    self.dirty = true;
                }
            }
            Ev::Down(x, y) => {
                let (t, pos) = (self.edit_time_at(x), self.pos());
                let Some(e) = &mut self.edit else { return };
                let Some(h) = e.hits.iter().find(|h| in_box(h.1, x, y)).map(|h| h.0) else { return };
                match h {
                    Hit::Tool(i) => self.pick_tool(a, i),
                    Hit::Back => self.ask_leave(a),
                    Hit::Undo => self.edit_undo(a),
                    Hit::Save => self.ask_save(a),
                    Hit::Bin => {
                        let d = if e.now() == Tool::Speed { Do::DropPart } else { Do::DropQuiet };
                        self.edit_do(a, d);
                    }
                    Hit::Mute(i) => self.make_change(a, None, |e| e.plan.mute[i] = !e.plan.mute[i]),
                    Hit::Slide(i) => {
                        e.drag = Some(Drag::Volume(i, e.plan.clone()));
                        self.edit_slide(a, i, x);
                    }
                    Hit::Opt(i) => match e.opts.get(i).cloned() {
                        Some(Opt::Pill(_, _, d)) => {
                            e.focus = None;
                            self.edit_do(a, d);
                        }
                        Some(Opt::Time(_, g)) => {
                            e.focus = Some(i);
                            let t = e.time_of(g);
                            e.paused = true;
                            self.replay(a, t);
                        }
                        _ => {}
                    },
                    Hit::Line => {
                        let px = |t: f64| at_line.0 + (at_line.2 as f64 * t / e.dur) as i32;
                        // in Volume each sound has its own line, with its own parts
                        let one = usize::from(e.split && y >= at_line.1 + at_line.3 / 2);
                        let volume = e.now() == Tool::Volume && e.tracks > 0;
                        let mut near = e.grips();
                        if volume {
                            let mut q: Vec<usize> = (0..e.plan.quiet.len()).filter(|i| e.plan.quiet[*i].0 == one).collect();
                            q.sort_by_key(|i| e.hush != Some(*i)); // (the chosen one first)
                            let edges = q.iter().flat_map(|i| [0, 1].map(|k| (Grip::QuietEdge(*i, k), e.plan.quiet[*i].1[k])));
                            near = edges.chain(near).collect();
                        }
                        let mut g = near.into_iter().filter(|g| (px(g.1) - x).abs() <= reach).min_by_key(|g| (px(g.1) - x).abs()).map(|g| g.0);
                        if g.is_none() && e.now() == Tool::Cut {
                            if let Some(i) = e.plan.cuts.iter().position(|c| (c[0]..c[1]).contains(&t)) {
                                e.cut = i;
                                g = Some(Grip::CutAll(i));
                            }
                        }
                        if g.is_none() && e.now() == Tool::Speed {
                            if let Some(i) = e.plan.parts.iter().position(|p| (p.0[0]..p.0[1]).contains(&t)) {
                                e.fast = i;
                                g = Some(Grip::PartAll(i));
                            }
                        }
                        if volume && g.is_none() {
                            let on = |i: &usize| e.plan.quiet[*i].0 == one && (e.plan.quiet[*i].1[0]..e.plan.quiet[*i].1[1]).contains(&t);
                            g = e.hush.filter(on).or_else(|| (0..e.plan.quiet.len()).rev().find(on)).map(Grip::QuietAll);
                            if g.is_none() && (px(pos) - x).abs() > reach {
                                g = Some(Grip::Draw(one)); // (the red line itself can still be dragged along)
                            }
                        }
                        if volume {
                            e.hush = match g {
                                Some(Grip::QuietEdge(i, _) | Grip::QuietAll(i)) => Some(i),
                                Some(Grip::Draw(_)) => None,
                                _ => e.hush,
                            };
                        }
                        let g = g.unwrap_or(Grip::Seek);
                        let seek = matches!(g, Grip::Seek | Grip::Draw(_));
                        let (from, before) = (e.time_of(g), e.plan.clone());
                        e.drag = Some(Drag::Line(g, if let Grip::Draw(_) = g { t } else if seek { 0.0 } else { t - from }, before));
                        self.peek(a, if seek { t } else { from });
                        self.dirty = true;
                    }
                }
            }
            Ev::Up => {
                let pos = self.pos();
                let Some(e) = &mut self.edit else { return };
                let Some(d) = e.drag.take() else { return };
                let (before, at) = match d {
                    Drag::Line(g, _, before) => {
                        let t = e.time_of(g);
                        // paused: the exact picture there. Playing: carry on from a moment before it
                        let back = |by: f64| if e.paused { t } else { (t - by).max(e.plan.a) };
                        let at = match g {
                            Grip::Draw(_) if e.plan != before => back(1.5),
                            Grip::Seek | Grip::Draw(_) => e.timer.map(|t| t.1).unwrap_or(pos),
                            Grip::Start => t,
                            Grip::End => back(2.0),
                            _ => back(1.5),
                        };
                        (before, Some(at))
                    }
                    Drag::Volume(_, before) => (before, None),
                    Drag::Frame(.., before) => (before, None),
                };
                let frame = e.now() == Tool::Frame;
                if e.plan != before {
                    e.undo.push(before);
                }
                match at {
                    Some(t) if frame => {
                        if let Some((n, _)) = e.timer.take() {
                            a.cancel(n);
                        }
                        self.show_frame(t);
                    }
                    Some(t) => self.replay(a, t),
                    None => {}
                }
                self.dirty = true;
            }
            _ => {}
        }
    }

    pub(super) fn edit_key(&mut self, a: &mut App, k: VIRTUAL_KEY) {
        let held = |k: VIRTUAL_KEY| unsafe { GetAsyncKeyState(k as i32) } < 0;
        let Some(e) = self.edit.as_mut().filter(|e| e.drag.is_none()) else { return };
        let video = e.cap.video;
        let can: Vec<usize> = e.opts.iter().enumerate().filter(|o| !matches!(o.1, Opt::Say(..))).map(|o| o.0).collect();
        let next = |f: Option<usize>, d: i32| -> Option<usize> {
            let at = f.and_then(|f| can.iter().position(|c| *c == f));
            match at {
                None => if d > 0 { can.first() } else { can.last() }.copied(),
                Some(i) => i.checked_add_signed(d as isize).and_then(|i| can.get(i)).copied(),
            }
        };
        match k {
            VK_Z if held(VK_CONTROL) => self.edit_undo(a),
            VK_LEFT | VK_RIGHT => {
                let d = if k == VK_LEFT { -1 } else { 1 };
                match e.focus.and_then(|f| e.opts.get(f)).cloned() {
                    Some(Opt::Time(_, g)) => {
                        let t = e.time_of(g) + d as f64 * if held(VK_SHIFT) { 1.0 } else { 0.1 };
                        e.paused = true;
                        self.make_change(a, Some(t), |e| e.put(g, t));
                    }
                    Some(Opt::Volume(i)) => self.make_change(a, None, |e| {
                        e.plan.vol[i] = ((e.plan.vol[i] * 20.0).round() / 20.0 + d as f32 * 0.05).clamp(0.0, 1.0);
                        e.plan.mute[i] = false;
                    }),
                    Some(_) => e.focus = next(e.focus, d).or(e.focus),
                    None => {
                        let n = e.tools.len() as i32;
                        let i = (e.tool as i32 + d + n) % n;
                        self.pick_tool(a, i as usize);
                    }
                }
            }
            VK_DOWN => e.focus = e.focus.or(next(None, 1)),
            VK_UP => e.focus = None,
            VK_TAB => e.focus = next(e.focus, if held(VK_SHIFT) { -1 } else { 1 }),
            VK_SPACE if video => self.edit_pause(a),
            VK_RETURN | VK_SPACE => match e.focus.and_then(|f| e.opts.get(f)).cloned() {
                Some(Opt::Pill(_, _, d)) => self.edit_do(a, d),
                Some(Opt::Volume(i)) => self.make_change(a, None, |e| e.plan.mute[i] = !e.plan.mute[i]),
                _ if k == VK_RETURN => self.ask_save(a),
                _ => {}
            },
            VK_ESCAPE | VK_BACK => {
                if e.focus.take().is_none() {
                    self.ask_leave(a);
                }
            }
            VK_DELETE => match e.now() {
                Tool::Cut => self.edit_do(a, Do::DropCut),
                Tool::Volume if e.hush.is_some() => self.edit_do(a, Do::DropQuiet),
                Tool::Speed if !e.plan.parts.is_empty() => self.edit_do(a, Do::DropPart),
                Tool::Blur if e.shown_box.is_some() => self.edit_do(a, Do::DropBox),
                _ => {}
            },
            VK_OEM_COMMA if video => self.step_frame(-1),
            VK_OEM_PERIOD if video => self.step_frame(1),
            VK_1..=VK_9 => self.pick_tool(a, (k - VK_1) as usize),
            _ => return,
        }
        self.dirty = true;
    }

    pub(super) fn edit_hints(&self) -> Vec<(&'static str, &'static str)> {
        let Some(e) = &self.edit else { return vec![] };
        let mut h = vec![];
        match e.focus.and_then(|f| e.opts.get(f)) {
            Some(Opt::Time(..)) => h.push(("← →", "0.1 second")),
            Some(Opt::Volume(_)) => h.extend([("← →", "Volume"), ("Enter", "Mute")]),
            Some(_) => h.extend([("← →", "Move"), ("Enter", "Select")]),
            None => {
                if e.cap.video {
                    if e.now() == Tool::Frame {
                        h.push(("<  >", "One picture"));
                    }
                    h.push(("Space", if e.paused { "Play" } else { "Pause" }));
                    if e.now() == Tool::Speed && !e.plan.parts.is_empty() {
                        h.push(("Del", "Remove part"));
                    }
                    if e.now() == Tool::Volume && e.tracks > 0 {
                        h.push(if e.hush.is_some() { ("Del", "Unmute part") } else { ("Drag", "Mute a part") });
                    }
                } else if e.now() == Tool::Blur {
                    h.push(("Drag", "Draw a box"));
                }
                h.extend([("← →", "Tools"), ("Ctrl Z", "Undo"), ("Enter", "Save")]);
            }
        }
        h.push(("Esc", "Back"));
        h
    }

    // -- drawing -------------------------------------------------------------------------------------
    pub(super) fn draw_edit(&mut self, im: &mut Image) {
        let Some(mut e) = self.edit.take() else { return };
        e.roomy = self.w as f32 / self.s >= 1000.0;
        e.opts = e.options();
        e.hits.clear();
        if e.focus.is_some_and(|f| f >= e.opts.len()) {
            e.focus = None;
        }
        if e.cap.video {
            self.draw_line(im, &mut e);
        }
        self.draw_tools(im, &mut e);
        self.draw_options(im, &mut e);
        // last: what's under it has to be complete, to put it back when the playhead moves on
        e.head = (e.cap.video && self.player.is_some()).then(|| {
            let (x0, y0, w, h) = self.line();
            let (o, t) = (self.px(12.0), self.px(2.5).max(2));
            let pic = rrect(t, h + 2 * o, t as f32 / 2.0, [255, 72, 72, 255], None, 0.0);
            let head = Head { x: self.head_x(&e, t), y: y0 - o, left: x0 - t, under: im.crop(x0 - t, y0 - o, x0 + w + t, y0 + h + o), pic };
            im.paste(&head.pic, head.x, head.y);
            head
        });
        self.hits = e.hits.iter().map(|h| h.1).collect();
        self.edit = Some(e);
    }

    /// Where the playhead's left edge belongs; `t`: how wide it is.
    fn head_x(&self, e: &Edit, t: i32) -> i32 {
        let (x0, _, w, _) = self.line();
        x0 + (w as f64 * self.pos().clamp(0.0, e.dur) / e.dur) as i32 - t / 2
    }

    /// Move the playhead along with the video: only its own few pixels are drawn, not the whole menu.
    pub(super) fn move_head(&mut self) {
        let Some(mut e) = self.edit.take() else { return };
        match &mut e.head {
            None => self.dirty = true,
            Some(_) if self.dirty => {} // (drawn in a moment anyway)
            Some(_) => {
                let x = self.head_x(&e, e.head.as_ref().map_or(0, |h| h.pic.w));
                if let Some(h) = e.head.as_mut().filter(|h| h.x != x) {
                    let old = std::mem::replace(&mut h.x, x);
                    let part = |from: i32, to: i32| {
                        let mut im = h.under.crop(from - h.left, 0, to - h.left, h.under.h);
                        im.paste(&h.pic, x - from, 0);
                        self.win.patch(&im, from, h.y);
                    };
                    let n = h.pic.w;
                    if (x - old).abs() < 64 {
                        part(x.min(old), x.max(old) + n);
                    } else {
                        part(old, old + n);
                        part(x, x + n);
                    }
                }
            }
        }
        self.edit = Some(e);
    }

    fn draw_line(&self, im: &mut Image, e: &mut Edit) {
        let s = self.s;
        let (x0, y0, w, h) = self.line();
        let at = |t: f64| x0 + (w as f64 * t.clamp(0.0, e.dur) / e.dur) as i32;
        let (y1, tool) = (y0 + h, e.now());
        let r = h as f32 * 0.14;
        let lanes = tool == Tool::Volume && e.tracks > 0;
        match (&e.strip, lanes) {
            (Some(p), false) => im.paste(p, x0, y0),
            _ => {
                let c = t().strip;
                im.paste(&rrect(w, h, r, [c[0], c[1], c[2], 255], None, 0.0), x0, y0);
            }
        }
        if lanes {
            let n = if e.split { 2 } else { 1 };
            let lh = h / n;
            for i in 0..n as usize {
                let my = y0 + lh * i as i32 + lh / 2;
                let g = e.plan.gains()[i];
                if e.split {
                    let c = fg(if g > 0.0 { 240 } else { 110 });
                    font(Semibold, 14.0 * s).draw(im, (x0 - self.px(18.0)) as f32, my as f32, ["PC sound", "My voice"][i], c, A::Rm);
                }
                let step = self.px(4.0).max(3);
                let bar = (step * 3 / 5).max(1);
                let col = fg(if g > 0.0 { 215 } else { 70 });
                let bars = self.wave_bars();
                let quiet = &e.plan.quiet()[i];
                match e.waves.as_ref().and_then(|v| v.get(i)) {
                    Some(v) => {
                        if !e.waves_done {
                            // (still being read: a thin line where the rest will come)
                            im.rect(x0 + (w as i64 * v.len() as i64 / bars as i64) as i32, my, x0 + w - 1, my, fg(60));
                        }
                        for (j, l) in v.iter().enumerate() {
                            let x = x0 + (w as i64 * j as i64 / bars as i64) as i32;
                            let k = (l.powf(0.5) * if g > 0.0 { 0.25 + 0.75 * g } else { 0.6 }).min(1.0);
                            let half = ((lh as f32 / 2.0 - 3.0 * s) * k) as i32;
                            let mid = (j as f64 + 0.5) * e.dur / bars as f64;
                            let col = if quiet.iter().any(|q| (q[0]..q[1]).contains(&mid)) { fg(55) } else { col };
                            im.rect(x, my - half, x + bar - 1, my + half, col);
                        }
                    }
                    None => im.rect(x0, my, x0 + w - 1, my, fg(60)),
                }
            }
        }
        let (xi, xo) = (at(e.plan.a), at(e.plan.b));
        im.rect(x0, y0, xi - 1, y1 - 1, [0, 0, 0, 175]);
        im.rect(xo, y0, x0 + w - 1, y1 - 1, [0, 0, 0, 175]);
        let lw = line_w(s, 3.0).max(2.0) as i32;
        // what's cut out: red, with stripes
        for (i, c) in e.plan.cuts.iter().enumerate() {
            let (a, b) = (at(c[0]), at(c[1]));
            im.rect(a, y0, b, y1 - 1, [90, 10, 14, 190]);
            let (gap, thick) = (self.px(12.0), self.px(4.0).max(2));
            for y in y0..y1 {
                for x in a..=b {
                    if (x + y).rem_euclid(gap) < thick {
                        im.blend(x, y, [255, 80, 80, 150]);
                    }
                }
            }
            if tool == Tool::Cut {
                let c = if i == e.cut { [255, 110, 110, 255] } else { [255, 110, 110, 120] };
                im.rect(a - lw / 2, y0 - lw, a + lw / 2, y1 + lw - 1, c);
                im.rect(b - lw / 2, y0 - lw, b + lw / 2, y1 + lw - 1, c);
            }
        }
        for (i, (p, speed)) in e.plan.parts.iter().enumerate().filter(|p| p.1.1 != 1.0 || tool == Tool::Speed) {
            let (a, b) = (at(p[0]), at(p[1]));
            let chosen = i == e.fast || tool != Tool::Speed;
            im.rect(a, y0, b, y1 - 1, [255, 255, 255, if chosen { 90 } else { 60 }]);
            if tool == Tool::Speed {
                let c = if chosen { WHITE } else { [255, 255, 255, 120] };
                im.rect(a - lw / 2, y0 - lw, a + lw / 2, y1 + lw - 1, c);
                im.rect(b - lw / 2, y0 - lw, b + lw / 2, y1 + lw - 1, c);
            }
            let (f, text) = (font(Semibold, 15.0 * s), format!("{speed}x"));
            if f.len(&text) < (b - a) as f32 {
                let (mx, my) = ((a + b) as f32 / 2.0, (y0 + h / 2) as f32);
                f.centered(im, mx + s, my + s, &text, [0, 0, 0, 160]);
                f.centered(im, mx, my, &text, WHITE);
            }
        }
        if lanes {
            self.draw_quiet(im, e);
        }
        im.rect(xi, y0 - lw, xo, y0 - 1, acc(255));
        im.rect(xi, y1, xo, y1 + lw - 1, acc(255));
        let grip = match &e.drag {
            Some(Drag::Line(g, ..)) => Some(*g),
            _ => None,
        };
        for (g, x) in [(Grip::Start, xi), (Grip::End, xo)] {
            let hw = self.px(if grip == Some(g) { 18.0 } else { 15.0 });
            im.paste(&rrect(hw, h + 2 * lw, 5.0 * s, acc(255), None, 0.0), x - hw / 2, y0 - lw);
            let k = self.px(11.0);
            im.rect(x - 1, y0 + h / 2 - k, x, y0 + h / 2 + k, on_acc(255));
        }
        // the times, underneath: this tool's first, and none on top of another
        let f = font(Semibold, 14.0 * s);
        let mut taken: Vec<(f32, f32)> = vec![];
        let label = self.draw_part_label(im, e);
        taken.extend(label.map(|l| (l.0 as f32, l.1 as f32)));
        for (g, t) in e.grips().into_iter().filter(|g| !matches!(g.0, Grip::PartEdge(..))) {
            let text = clock(t);
            let (n, x) = (f.len(&text), at(t) as f32);
            if taken.iter().all(|k| x + n / 2.0 + 8.0 * s < k.0 || x - n / 2.0 - 8.0 * s > k.1) {
                let c = if matches!(g, Grip::CutEdge(..)) { [255, 130, 130, 255] } else { fg(215) };
                f.centered(im, x, (y1 + self.px(24.0)) as f32, &text, c);
                taken.push((x - n / 2.0, x + n / 2.0));
            }
        }
        let (ex, ey) = (self.px(14.0), self.px(12.0));
        e.hits.extend(label.map(|l| (Hit::Bin, l.2)));
        e.hits.push((Hit::Line, (x0 - ex, y0 - ey, x0 + w + ex, y1 + ey)));
    }

    /// The silent parts, each on its own sound's line.
    fn draw_quiet(&self, im: &mut Image, e: &Edit) {
        let s = self.s;
        let (x0, y0, w, h) = self.line();
        let at = |t: f64| x0 + (w as f64 * t.clamp(0.0, e.dur) / e.dur) as i32;
        let lh = if e.split { h / 2 } else { h };
        // (the chosen one last, on top)
        let mut order: Vec<usize> = (0..e.plan.quiet.len()).collect();
        order.sort_by_key(|i| e.hush == Some(*i));
        for i in order {
            let (one, q) = e.plan.quiet[i];
            let chosen = e.hush == Some(i);
            let (a, b, top) = (at(q[0]), at(q[1]), y0 + lh * one as i32);
            let (pw, r) = ((b - a).max(2), 5.0 * s);
            im.paste(&rrect(pw, lh, r, [255, 80, 80, 45], None, 0.0), a, top);
            let (gap, thick) = (self.px(12.0), self.px(4.0).max(2));
            for y in top + 2..top + lh - 2 {
                for x in a + 2..b - 2 {
                    if (x + y).rem_euclid(gap) < thick {
                        im.blend(x, y, [255, 90, 90, 60]);
                    }
                }
            }
            let (c, lw) = if chosen { (acc(255), line_w(s, 2.5)) } else { ([255, 122, 122, 190], line_w(s, 1.5)) };
            im.paste(&rrect(pw, lh, r, [0; 4], Some(c), lw), a, top);
            if pw > self.px(44.0) {
                let (mx, my) = ((a + b) / 2, top + lh / 2);
                paste_mid(im, &disc(self.px(22.0), [11, 12, 16, 225]), mx, my);
                font(Icons, 11.5 * s).centered(im, mx as f32, my as f32, "\u{E74F}", WHITE);
            }
            if chosen {
                let (gw, gh, k) = (self.px(9.0), lh + self.px(6.0), self.px(6.0));
                for x in [a, b] {
                    im.paste(&rrect(gw, gh, 4.0 * s, acc(255), None, 0.0), x - gw / 2, top - self.px(3.0));
                    im.rect(x - 1, top + lh / 2 - k, x, top + lh / 2 + k, on_acc(255));
                }
            }
        }
    }

    /// Under the chosen part: its speed or what it silences, from when to when, and a bin to take it away. Returns
    /// where it starts and ends, and the bin.
    fn draw_part_label(&self, im: &mut Image, e: &Edit) -> Option<(i32, i32, Box4)> {
        let s = self.s;
        let (name, q) = match e.now() {
            Tool::Volume if e.tracks > 0 => {
                let (one, q) = *e.plan.quiet.get(e.hush?)?;
                (if !e.split { "Sound muted" } else { ["PC sound muted", "Voice muted"][one] }.to_string(), q)
            }
            Tool::Speed => e.plan.parts.get(e.fast).map(|p| (format!("Speed {}x", p.1), p.0))?,
            _ => return None,
        };
        let (x0, y0, lw, lh) = self.line();
        let f = font(Semibold, 14.0 * s);
        let text = format!("{name}   {} – {}", tstamp(q[0]), tstamp(q[1]));
        let (h, d) = (self.px(32.0), self.px(24.0));
        let w = f.len(&text) as i32 + self.px(16.0 + 10.0 + 4.0) + d;
        let mid = x0 + (lw as f64 * (q[0] + q[1]) / 2.0 / e.dur) as i32;
        let (x, cy) = ((mid - w / 2).clamp(x0, (x0 + lw - w).max(x0)), y0 + lh + self.px(30.0));
        let c = t().strip;
        im.paste(&rrect(w, h, h as f32 / 2.0, [c[0], c[1], c[2], 255], Some(fg(70)), line_w(s, 1.5)), x, cy - h / 2);
        f.draw(im, (x + self.px(16.0)) as f32, cy as f32, &text, fg(240), A::Lm);
        let bx = x + w - self.px(4.0) - d / 2;
        paste_mid(im, &disc(d, fg(if e.hover == Some(Hit::Bin) { 85 } else { 35 })), bx, cy);
        font(Icons, 12.0 * s).centered(im, bx as f32, cy as f32, icon::DELETE, fg(245));
        let r = self.px(18.0);
        Some((x, x + w, (bx - r, cy - h / 2, bx + r, cy + h / 2)))
    }

    /// A rounded button with words (and an icon): draws it with its left edge at x, returns its width.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_pill(&self, im: &mut Image, x: i32, cy: i32, icon: &str, text: &str, on: bool, hot: bool, ring: bool, dim: bool) -> i32 {
        let s = self.s;
        let w = self.pill_w(icon, text);
        let h = self.px(46.0);
        let (fill, line) = if on { (acc(255), acc(255)) } else { (fg(if hot { 48 } else { 28 }), fg(if hot { 95 } else { 52 })) };
        im.paste(&rrect(w, h, h as f32 / 2.0, fill, Some(line), line_w(s, 1.5)), x, cy - h / 2);
        if ring {
            let o = self.px(4.0);
            im.paste(&rrect(w + 2 * o, h + 2 * o, h as f32 / 2.0 + o as f32, [0; 4], Some(acc(255)), line_w(s, 2.0)), x - o, cy - h / 2 - o);
        }
        let c = if on { on_acc(255) } else { fg(if dim { 90 } else { 240 }) };
        let mut tx = (x + self.px(24.0)) as f32;
        if !icon.is_empty() {
            font(Icons, 17.0 * s).centered(im, tx + 9.0 * s, cy as f32, icon, c);
            tx += 27.0 * s;
        }
        if text.starts_with(|c: char| ('\u{E000}'..='\u{F8FF}').contains(&c)) {
            font(Icons, 15.0 * s).centered(im, (x + w / 2) as f32, cy as f32, text, c);
        } else {
            font(Semibold, 16.0 * s).draw(im, tx, cy as f32, text, c, A::Lm);
        }
        w
    }

    pub(super) fn pill_w(&self, icon: &str, text: &str) -> i32 {
        if text.starts_with(|c: char| ('\u{E000}'..='\u{F8FF}').contains(&c)) {
            return self.px(58.0);
        }
        (font(Semibold, 16.0 * self.s).len(text) + (48.0 + if icon.is_empty() { 0.0 } else { 27.0 }) * self.s) as i32
    }

    fn draw_tools(&self, im: &mut Image, e: &mut Edit) {
        let s = self.s;
        let (cy, m) = (self.up(234.0), self.px(60.0));
        let hot = |h: Hit| e.hover == Some(h);
        let wb = self.draw_pill(im, m, cy, icon::BACK, "Back", false, hot(Hit::Back), false, false);
        let ws = self.pill_w(icon::SAVE, "Save");
        let wu = self.pill_w("\u{E7A7}", "Undo");
        let (xs, xu) = (self.w - m - ws, self.w - m - ws - self.px(12.0) - wu);
        self.draw_pill(im, xs, cy, icon::SAVE, "Save", e.changed(), hot(Hit::Save), false, !e.changed());
        self.draw_pill(im, xu, cy, "\u{E7A7}", "Undo", false, hot(Hit::Undo) && !e.undo.is_empty(), false, e.undo.is_empty());
        let ph = self.px(23.0);
        let n = e.tools.len() as i32;
        let gap = self.px(136.0).min((self.w - 2 * (self.w - xu) - self.px(70.0)) / n);
        let mut hits = vec![(Hit::Back, (m, cy - ph, m + wb, cy + ph)), (Hit::Undo, (xu, cy - ph, xu + wu, cy + ph)), (Hit::Save, (xs, cy - ph, xs + ws, cy + ph))];
        for (i, tool) in e.tools.iter().enumerate() {
            let x = self.w / 2 + gap * (2 * i as i32 - n + 1) / 2;
            let (on, over) = (i == e.tool, hot(Hit::Tool(i)));
            let (glyph, name) = tool.look();
            let dia = self.px(if on { 98.0 } else { 88.0 });
            let mut it = item(glyph, name, Act::BackToEdit);
            it.dim = false;
            self.draw_button(im, &it, x, cy, dia, on);
            if over && !on {
                paste_mid(im, &rrect(dia, dia, dia as f32 / 2.0, fg(24), None, 0.0), x, cy);
            }
            if *tool == Tool::Cut {
                // two pieces with a gap between them
                let c = if on { on_acc(255) } else { fg(235) };
                let (w, h, lw) = (self.px(12.0), self.px(23.0), line_w(s, 2.2));
                for side in [-1, 1] {
                    paste_mid(im, &rrect(w, h, 3.0 * s, [0; 4], Some(c), lw), x + side * self.px(13.0), cy);
                }
                let t = (lw as i32).max(1);
                for k in -2..=2 {
                    let y = cy + k * self.px(7.0);
                    im.rect(x - t / 2, y - self.px(2.0), x - t / 2 + t - 1, y + self.px(2.0), c);
                }
            }
            font(Semibold, 16.0 * s).draw(im, x as f32, self.up(155.0) as f32, name, fg(if on { 255 } else { 175 }), A::Ms);
            let r = gap / 2;
            hits.push((Hit::Tool(i), (x - r, cy - self.px(52.0), x + r - 1, self.up(146.0))));
        }
        e.hits.extend(hits);
    }

    fn draw_options(&self, im: &mut Image, e: &mut Edit) {
        let s = self.s;
        let cy = self.up(92.0);
        let (f, fb) = (font(Regular, 16.0 * s), font(Semibold, 16.0 * s));
        let more = e.opts.iter().map(|o| if let Opt::Pill(t, ..) = o { self.pill_w("", t) + self.px(18.0) } else { 0 }).sum::<i32>();
        let slider = self.px(482.0).min((self.w - more - self.px(98.0)) / 2);
        let time = |g: Grip| tstamp(e.time_of(g));
        let widths: Vec<i32> = e.opts.iter().map(|o| match o {
            Opt::Time(n, g) => (f.len(n) + fb.len(&time(*g)) + 60.0 * s) as i32,
            Opt::Pill(t, ..) => self.pill_w("", t),
            Opt::Volume(_) => slider,
            Opt::Say(a, b) => (f.len(a) + fb.len(b)) as i32,
        }).collect();
        // a wider gap before the words, and between how fast and how much
        let gap = |i: usize| match (&e.opts[i - 1], &e.opts[i]) {
            (_, Opt::Say(..)) => self.px(24.0),
            (_, Opt::Pill(_, _, Do::Whole)) => self.px(42.0),
            (Opt::Volume(_), _) => self.px(18.0),
            _ => self.px(12.0),
        };
        let total: i32 = widths.iter().sum::<i32>() + (1..widths.len()).map(gap).sum::<i32>();
        let mut x = (self.w - total) / 2;
        let mut hits = vec![];
        for (i, o) in e.opts.iter().enumerate() {
            if i > 0 {
                x += gap(i);
            }
            let (w, ring, hot) = (widths[i], e.focus == Some(i), e.hover == Some(Hit::Opt(i)));
            let hh = self.px(23.0);
            match o {
                Opt::Pill(t, on, _) => {
                    self.draw_pill(im, x, cy, "", t, *on, hot, ring, false);
                    hits.push((Hit::Opt(i), (x, cy - hh, x + w, cy + hh)));
                }
                Opt::Time(n, g) => {
                    let line = if ring { acc(255) } else { fg(if hot { 95 } else { 52 }) };
                    im.paste(&rrect(w, 2 * hh, hh as f32, fg(if hot { 40 } else { 22 }), Some(line), line_w(s, if ring { 2.0 } else { 1.5 })), x, cy - hh);
                    let tx = (x + self.px(24.0)) as f32;
                    f.draw(im, tx, cy as f32, n, fg(165), A::Lm);
                    fb.draw(im, tx + f.len(n) + 12.0 * s, cy as f32, &time(*g), fg(250), A::Lm);
                    hits.push((Hit::Opt(i), (x, cy - hh, x + w, cy + hh)));
                }
                Opt::Say(a, b) => {
                    f.draw(im, x as f32, cy as f32, a, fg(165), A::Lm);
                    fb.draw(im, x as f32 + f.len(a), cy as f32, b, fg(245), A::Lm);
                }
                Opt::Volume(v) => {
                    let (h, v) = (self.px(60.0), *v);
                    let line = if ring { acc(255) } else { fg(52) };
                    im.paste(&rrect(w, h, h as f32 / 2.0, fg(26), Some(line), line_w(s, if ring { 2.0 } else { 1.5 })), x, cy - h / 2);
                    let (muted, vol) = (e.plan.mute[v], e.plan.vol[v]);
                    let c = fg(if muted { 110 } else { 245 });
                    let (name, glyph) = if !e.split { ("Sound", "\u{E767}") } else if v == 0 { ("PC sound", "\u{E767}") } else { ("My voice", "\u{E720}") };
                    font(Icons, 19.0 * s).centered(im, (x + self.px(33.0)) as f32, cy as f32, glyph, c);
                    fb.draw(im, (x + self.px(58.0)) as f32, cy as f32, name, c, A::Lm);
                    // mute, at the right end
                    let (d, mx) = (self.px(42.0), x + w - self.px(31.0));
                    let hot = e.hover == Some(Hit::Mute(v));
                    paste_mid(im, &rrect(d, d, d as f32 / 2.0, if muted { acc(255) } else { fg(if hot { 70 } else { 40 }) }, None, 0.0), mx, cy);
                    font(Icons, 16.0 * s).centered(im, mx as f32, cy as f32, if muted { "\u{E74F}" } else { "\u{E767}" }, if muted { on_acc(255) } else { fg(245) });
                    let (bx0, bx1) = (x + self.px(154.0), mx - self.px(94.0));
                    let th = self.px(5.0).max(3);
                    let bar = |im: &mut Image, n: i32, c: Rgba| {
                        if n >= th {
                            im.paste(&rrect(n, th, th as f32 / 2.0, c, None, 0.0), bx0, cy - th / 2);
                        }
                    };
                    bar(im, bx1 - bx0, fg(60));
                    let n = ((bx1 - bx0) as f32 * vol) as i32;
                    bar(im, n, if muted { fg(110) } else { acc(255) });
                    paste_mid(im, &disc(self.px(19.0), if muted { fg(150) } else { acc(255) }), bx0 + n, cy);
                    let text = if muted { "Muted".to_string() } else { format!("{:.0}%", vol * 100.0) };
                    fb.draw(im, (bx1 + self.px(16.0)) as f32, cy as f32, &text, c, A::Lm);
                    hits.push((Hit::Mute(v), (mx - d / 2, cy - d / 2, mx + d / 2, cy + d / 2)));
                    let m = (12.0 * s) as i32;
                    hits.push((Hit::Slide(v), (bx0 - m, cy - h / 2, bx1 + m, cy + h / 2)));
                }
            }
            x += w;
        }
        e.hits.extend(hits);
    }

    #[cfg(not(feature = "ship"))]
    pub(super) fn describe_edit(&self) -> serde_json::Value {
        let Some(e) = &self.edit else { return serde_json::Value::Null };
        let p = &e.plan;
        serde_json::json!({
            "tool": format!("{:?}", e.now()), "paused": e.paused, "undo": e.undo.len(), "changed": e.changed(), "focus": e.focus, "frame": e.frame,
            "hits": e.hits.iter().map(|h| (format!("{:?}", h.0), h.1)).collect::<HashMap<_, _>>(), "opts": e.opts.iter().map(|o| format!("{o:?}")).collect::<Vec<_>>(),
            "segs": p.segs(), "len": p.len(), "a": p.a, "b": p.b, "cuts": p.cuts, "gains": p.gains(), "quiet": p.quiet, "hush": e.hush, "crop": p.crop, "crop_px": p.crop_px(e.size, e.cap.video), "speed": e.speed(), "part": p.parts.get(e.fast).map(|p| p.0), "parts": p.parts,
            "boxes": p.boxes, "line": self.line(), "strip": e.strip.is_some(), "waves_done": e.waves_done, "wave_bars": e.waves.as_ref().map(|w| w[0].len()), "waves": e.waves.as_ref().map(|w| w.iter().map(|w| w.iter().cloned().fold(0f32, f32::max)).collect::<Vec<_>>()),
            "picture": self.picture_box().zip(self.card.as_ref()).map(|(b, c)| (b.0 + c.vx as f64, b.1 + c.vy as f64, b.2, b.3)), "split": e.split, "ready": e.fit.is_some(), "dur": e.dur, "fps": e.fps,
        })
    }
}

/// The free space between these parts, from `a` to `b`.
fn gaps(taken: &[[f64; 2]], a: f64, b: f64) -> Vec<(f64, f64)> {
    let mut taken = taken.to_vec();
    taken.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let (mut free, mut t) = (vec![], a);
    for [x, y] in taken {
        free.push((t, x.min(b)));
        t = t.max(y);
    }
    free.push((t, b));
    free.retain(|f| f.1 >= f.0);
    free
}

/// All but this one.
fn others(all: &[[f64; 2]], i: usize) -> Vec<[f64; 2]> {
    all.iter().enumerate().filter(|a| a.0 != i).map(|a| *a.1).collect()
}

/// How far a part can grow before it touches its neighbours.
fn free_around(others: &[[f64; 2]], [a, b]: [f64; 2], dur: f64) -> (f64, f64) {
    let mid = (a + b) / 2.0;
    let lo = others.iter().filter(|o| o[0] + o[1] < 2.0 * mid).map(|o| o[1]).fold(0.0, f64::max);
    let hi = others.iter().filter(|o| o[0] + o[1] >= 2.0 * mid).map(|o| o[0]).fold(dur, f64::min);
    (lo, hi)
}

/// A part with one edge pulled to `t`, as far as its neighbours let it.
fn pulled(p: [f64; 2], edge: usize, t: f64, least: f64, others: &[[f64; 2]], dur: f64) -> [f64; 2] {
    let (lo, hi) = free_around(others, p, dur);
    if edge == 0 { [t.min(p[1] - least).max(lo), p[1]] } else { [p[0], t.max(p[0] + least).min(hi)] }
}

/// A part moved to begin at `t`, or as close to it as there's space (also past a neighbour).
fn moved(p: [f64; 2], t: f64, others: &[[f64; 2]], dur: f64) -> [f64; 2] {
    let n = p[1] - p[0];
    let fits = gaps(others, 0.0, dur).into_iter().filter(|g| g.1 - g.0 >= n - 1e-9).map(|g| t.min(g.1 - n).max(g.0));
    let x = fits.min_by(|a, b| (a - t).abs().total_cmp(&(b - t).abs())).unwrap_or(p[0]);
    [x, x + n]
}

/// A small new piece where the video is now (or in the biggest free space), to drag to size.
fn room(taken: &[[f64; 2]], a: f64, b: f64, pos: f64, dur: f64) -> Option<[f64; 2]> {
    let n = (dur * 0.1).max(0.3); // (however long the clip is: as wide on the line, easy to grab)
    let free = gaps(&taken, a, b);
    let size = |f: &(f64, f64)| f.1 - f.0;
    let f = free.iter().find(|f| f.0 <= pos && pos < f.1 && size(f) > n * 1.5).or_else(|| free.iter().max_by(|a, b| size(a).total_cmp(&size(b)))).copied()?;
    let n = n.min(size(&f) * 0.6);
    if n < 0.1 {
        return None;
    }
    let edge = (size(&f) * 0.1).min(0.5);
    let x = pos.max(f.0 + edge).min(f.1 - n - edge).max(f.0);
    Some([x, x + n])
}

/// A frame pulled by a corner or a side, staying inside the picture (and in shape, if it has a fixed one).
fn resized(r: Part, (sx, sy): (i32, i32), (dx, dy): (f64, f64), ratio: Option<f64>, least: f64) -> Part {
    // one direction: where it is held fast, where the moving side goes
    let pull = |lo: f64, n: f64, s: i32, d: f64| -> (f64, f64) {
        match s {
            0 => (lo, lo + n),
            1 => (lo, (lo + n + d).clamp(0.0, 1.0)),
            _ => (lo + n, (lo + d).clamp(0.0, 1.0)),
        }
    };
    let ((ax, mut bx), (ay, mut by)) = (pull(r[0], r[2], sx, dx), pull(r[1], r[3], sy, dy));
    if least > 0.0 {
        // the crop never turns inside out, or gets tiny
        if sx != 0 {
            bx = if sx > 0 { bx.max(ax + least).min(1.0) } else { bx.min(ax - least).max(0.0) };
        }
        if sy != 0 {
            by = if sy > 0 { by.max(ay + least).min(1.0) } else { by.min(ay - least).max(0.0) };
        }
    }
    if let Some(q) = ratio {
        let (room_w, room_h) = (if sx > 0 { 1.0 - ax } else { ax }, if sy > 0 { 1.0 - ay } else { ay });
        let w = (bx - ax).abs().max((by - ay).abs() * q).max(least).min(room_w).min(room_h * q);
        bx = ax + w * sx as f64;
        by = ay + w / q * sy as f64;
    }
    [ax.min(bx), ay.min(by), (bx - ax).abs(), (by - ay).abs()]
}

/// A free name next to a capture: "Game 2026-11-25 05-41-15 (edited).mp4".
fn beside(src: &Path, word: &str, kind: &str) -> PathBuf {
    let stem = src.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let base = re!(r" \((?:trimmed|edited|frame)(?: \d+)?\)$").replace(&stem, "").into_owned();
    free_name(|n| src.with_file_name(if n == 1 { format!("{base} ({word}).{kind}") } else { format!("{base} ({word} {n}).{kind}") }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lens(p: &Plan) -> Vec<(f64, f64, f64)> {
        p.segs().into_iter().map(|(a, b, s)| ((a * 100.0).round() / 100.0, (b * 100.0).round() / 100.0, s)).collect()
    }

    #[test]
    fn pieces_that_stay() {
        let mut p = Plan::new(30.0);
        assert_eq!(lens(&p), [(0.0, 30.0, 1.0)]);
        (p.a, p.b) = (3.0, 24.0);
        p.cuts = vec![[10.0, 12.0], [5.0, 6.0]]; // in any order
        assert_eq!(lens(&p), [(3.0, 5.0, 1.0), (6.0, 10.0, 1.0), (12.0, 24.0, 1.0)]);
        assert!((p.len() - 18.0).abs() < 1e-9);
        p.cuts = vec![[1.0, 4.0], [3.5, 5.0], [23.0, 29.0]]; // over the ends, and over each other
        assert_eq!(lens(&p), [(5.0, 23.0, 1.0)]);
        p.cuts = vec![[10.0, 12.0]];
        p.parts = vec![([9.0, 13.0], 0.5)]; // slow around a cut
        assert_eq!(lens(&p), [(3.0, 9.0, 1.0), (9.0, 10.0, 0.5), (12.0, 13.0, 0.5), (13.0, 24.0, 1.0)]);
        assert!((p.len() - (6.0 + 2.0 + 2.0 + 11.0)).abs() < 1e-9);
        assert!((p.at(13.0) - 10.0).abs() < 1e-9);
        p.parts = vec![([20.0, 22.0], 4.0), ([9.0, 13.0], 0.5), ([15.0, 16.0], 1.0), ([22.0, 23.0], 2.0)]; // several, in any order
        assert_eq!(lens(&p), [(3.0, 9.0, 1.0), (9.0, 10.0, 0.5), (12.0, 13.0, 0.5), (13.0, 20.0, 1.0), (20.0, 22.0, 4.0), (22.0, 23.0, 2.0), (23.0, 24.0, 1.0)]);
        p.parts.clear();
        p.speed = 4.0;
        assert!((p.len() - 19.0 / 4.0).abs() < 1e-9);
    }

    #[test]
    fn parts_never_lie_over_each_other() {
        let o = [[4.0, 6.0], [10.0, 12.0]];
        assert_eq!(pulled([7.0, 9.0], 1, 11.0, 0.1, &o, 20.0), [7.0, 10.0]);
        assert_eq!(pulled([7.0, 9.0], 0, 1.0, 0.1, &o, 20.0), [6.0, 9.0]);
        assert_eq!(pulled([7.0, 9.0], 0, 9.5, 0.1, &o, 20.0), [8.9, 9.0]);
        assert_eq!(moved([7.0, 9.0], 8.5, &o, 20.0), [8.0, 10.0]); // up against its neighbour
        assert_eq!(moved([7.0, 9.0], 11.5, &o, 20.0), [12.0, 14.0]); // and past it
        assert_eq!(moved([7.0, 9.0], 19.5, &o, 20.0), [18.0, 20.0]);
        assert_eq!(moved([13.0, 18.0], 5.0, &o, 20.0), [12.0, 17.0]); // too long for the space between them
        // whatever you do, in any order
        let mut n = 7u64;
        let mut any = |m: f64| { n = n.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (n >> 33) as f64 / (1u64 << 31) as f64 * m };
        let mut all = vec![[1.0, 2.0], [3.0, 5.0], [5.0, 9.0], [15.0, 15.5]];
        for _ in 0..20_000 {
            let (i, k, t) = (any(4.0) as usize, any(3.0) as usize, any(24.0) - 2.0);
            let rest = others(&all, i);
            all[i] = if k == 2 { moved(all[i], t, &rest, 20.0) } else { pulled(all[i], k, t, 0.1, &rest, 20.0) };
            let mut s = all.clone();
            s.sort_by(|a, b| a[0].total_cmp(&b[0]));
            assert!(s.windows(2).all(|w| w[0][1] <= w[1][0] + 1e-9) && s[0][0] >= 0.0 && s[3][1] <= 20.0 + 1e-9, "{s:?}");
            assert!(s.iter().all(|p| p[1] - p[0] > 0.099), "{s:?}");
        }
    }

    #[test]
    fn frames_keep_their_shape_and_stay_inside() {
        let q = 9.0 / 16.0 * 9.0 / 16.0; // upright on a wide picture
        let r = [0.3, 0.0, q, 1.0];
        for (s, d) in [((1, 1), (0.5, 0.5)), ((-1, -1), (0.2, 0.4)), ((1, -1), (-0.9, 0.9)), ((-1, 1), (-3.0, 3.0))] {
            let n = resized(r, s, d, Some(q), 0.1);
            assert!((n[2] / n[3] - q).abs() < 1e-9, "{n:?}");
            assert!(n[0] >= -1e-9 && n[1] >= -1e-9 && n[0] + n[2] <= 1.0 + 1e-9 && n[1] + n[3] <= 1.0 + 1e-9, "{n:?}");
        }
        assert_eq!(resized([0.1, 0.1, 0.8, 0.8], (-1, 0), (0.2, 0.7), None, 0.1).map(|v| (v * 100.0).round()), [30.0, 10.0, 60.0, 80.0]);
    }

    #[test]
    fn crops_are_whole_even_pixels() {
        let mut p = Plan::new(1.0);
        assert_eq!(p.crop_px((1920, 1080), true), None);
        (p.shape, p.crop) = (Shape::Upright, [0.34, 0.0, 0.3164, 1.0]);
        let (x, y, w, h) = p.crop_px((1920, 1080), true).unwrap();
        assert_eq!((x % 2, y, w % 2, h), (0, 0, 0, 1080));
        p.crop = [0.7, 0.7, 0.3, 0.3];
        let (x, y, w, h) = p.crop_px((1919, 1079), true).unwrap();
        assert!(x + w <= 1919 && y + h <= 1079);
    }

    #[test]
    fn a_new_part_is_easy_to_grab() {
        for dur in [5.0, 60.0, 300.0, 1800.0] {
            for pos in [0.0, dur / 2.0, dur] {
                let [a, b] = room(&[], 0.0, dur, pos, dur).unwrap();
                assert!((b - a) / dur > 0.09 && a >= 0.0 && b <= dur, "{dur} {pos}: {a} {b}");
            }
        }
        // never over another one
        let [a, b] = room(&[[0.0, 130.0], [170.0, 300.0]], 0.0, 300.0, 150.0, 300.0).unwrap();
        assert!(a >= 130.0 && b <= 170.0 && b - a > 20.0);
    }

    #[test]
    fn hidden_means_hidden() {
        let mut im = Image::new(400, 200, [255, 255, 255, 255]);
        for x in 100..200 {
            im.rect(x, 90, x, 110, if x % 4 < 2 { [0, 0, 0, 255] } else { WHITE });
        }
        let mut solid = im.clone();
        hide(&mut im, [0.2, 0.4, 0.4, 0.2], false);
        let row: Vec<u8> = (110..190).map(|x| im.get(x, 100)[0]).collect();
        assert!(row.iter().max().unwrap() - row.iter().min().unwrap() < 40, "stripes still show");
        hide(&mut solid, [0.2, 0.4, 0.4, 0.2], true);
        assert!((80..240).all(|x| solid.get(x, 100) == [12, 12, 14, 255]));
        assert_eq!(solid.get(79, 100), WHITE);
    }
}
