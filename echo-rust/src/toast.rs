// Echo - Copyright (C) 2026 Bogzies and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Notices in the top-right corner, the update card, and the small "REC" capsule.
use crate::app::App;
use crate::config::*;
use crate::img::*;
use crate::net::Update;
use crate::text::{font, Kind::*, A};
use crate::theme::*;
use crate::win::{self, Ev, Layer, Win};
use std::f32::consts::PI;
use std::path::PathBuf;
use std::time::Instant;

#[derive(Clone)]
pub enum Click {
    Reveal(PathBuf),
    UpdateCard,
}

#[derive(Clone, Default)]
pub struct Look {
    icon: &'static str, // "" is Echo's own mark
    color: Option<Rgba>,
    busy: bool,
    ms: u64,
    progress: Option<f32>,
    click: Option<Click>,
}

impl Look {
    pub fn icon(icon: &'static str) -> Look {
        Look { icon, ms: 4000, ..Default::default() }
    }
    pub fn echo() -> Look {
        Look::icon("")
    }
    pub fn error() -> Look {
        Look::icon(icon::ERROR).color(RED)
    }
    pub fn color(mut self, c: Rgba) -> Look {
        self.color = Some(c);
        self
    }
    /// How long it stays; 0: until something replaces it.
    pub fn ms(mut self, ms: u64) -> Look {
        self.ms = ms;
        self
    }
    pub fn busy(mut self) -> Look {
        self.busy = true;
        self.ms(0)
    }
    pub fn progress(mut self, p: f32) -> Look {
        self.progress = Some(p);
        self
    }
    pub fn click(mut self, c: Click) -> Look {
        self.click = Some(c);
        self
    }
}

enum About {
    Update(Update),
    OpenGl(String, String), // may this game's window be made shorter? (its key in the settings, the question)
}

struct Card {
    about: About,
    hover: Option<bool>, // Some(true): the main button, Some(false): the other one
    boxes: [(i32, i32, i32, i32); 2],
}

struct Toast {
    id: u64,
    win: Win,
    size: (i32, i32),
    m: i32,
    title: String,
    sub: String,
    look: Look,
    timer: Option<u64>,
    shown: bool,
    closing: bool,
    since: Instant,
    card: Option<Card>,
    under: Option<Under>,
    morphing: bool, // the card is shrinking into this notice
}

/// What lies under Echo's moving mark, so that moving it doesn't take drawing the whole notice again.
struct Under {
    im: Image,
    at: (i32, i32),
    dia: i32,
}

struct Pill {
    win: Win,
    start: f64,
    h: i32,
}

#[derive(Default)]
pub struct Toasts {
    items: Vec<Toast>,
    rec: Option<Pill>,
    next: u64,
    on_top: bool,
}

/// Echo's mark, animated: a dot sending out rings that grow and fade, like an echo.
/// How far from its middle the moving mark reaches.
fn mark_reach(dia: i32) -> i32 {
    dia * 7 / 10 + 2
}

fn echo_mark(im: &mut Image, cx: i32, cy: i32, dia: i32, phase: f32) {
    let s = (dia as f32 * 1.4).floor();
    let g = glow((dia as f32 * 0.5) as i32);
    paste_mid(im, &g, cx, cy);
    let (x, y) = (cx as f32, cy as f32);
    for k in 0..3 {
        let p = (phase + k as f32 / 3.0).fract();
        im.ring(x, y, s * (0.13 + 0.33 * p), s * 0.034 * (1.0 - 0.45 * p), 0.0, 7.0, acc((240.0 * (1.0 - p).powf(1.7)) as u8));
    }
    let r = s * 0.115;
    im.ellipse(x - r, y - r, x + r, y + r, acc(255));
}

fn px(v: f32) -> i32 {
    v as i32
}

pub fn line_w(s: f32, k: f32) -> f32 {
    (k * s).round().max(1.0)
}

/// The glowing circle with an icon in it.
pub fn badge(im: &mut Image, cx: i32, cy: i32, dia: i32, glyph: &str, size: f32, color: Rgba) {
    paste_mid(im, &glow(dia), cx, cy);
    paste_mid(im, &disc(dia, acc(255)), cx, cy);
    font(Icons, size).centered(im, cx as f32, cy as f32, glyph, color);
}

/// A capsule in the menu's style: glowing circle with the icon, then the text. With `progress` the circle gets a
/// ring that fills up. Returns the picture and the margin (for the shadow) around the capsule.
fn render(s: f32, title: &str, sub: &str, l: &Look, phase: f32) -> (Image, i32, Option<Under>) {
    let mut under = None;
    let (tf, sf) = (font(Semibold, 18.0 * s), font(Regular, 14.5 * s));
    let (h, dia) = (px(76.0 * s), px(50.0 * s));
    let (padl, gap, padr) = (px(13.0 * s), px(16.0 * s), px(32.0 * s));
    let maxw = (420.0 * s).floor();
    let (title, sub) = (tf.ellipsize(title, maxw), sf.ellipsize(sub, maxw));
    let tw = tf.len(&title).max(sf.len(&sub));
    let w = px(260.0 * s).max((padl + dia + gap + padr) + tw as i32);
    let blur = px(10.0 * s).max(2);
    let m = blur * 3;
    let mut im = Image::new(w + 2 * m, h + 2 * m, [0; 4]);
    im.paste(&shadow(w, h, h as f32 / 2.0, blur, 150), 0, px(6.0 * s));
    im.paste(&rrect(w, h, h as f32 / 2.0, panel(242), Some(fg(30)), line_w(s, 1.0)), m, m);
    let (cx, cy) = (m + padl + dia / 2, m + h / 2);
    let size = 20.0 * s;
    if l.icon.is_empty() {
        let r = mark_reach(dia);
        under = Some(Under { im: im.crop(cx - r, cy - r, cx + r + 1, cy + r + 1), at: (cx - r, cy - r), dia });
        echo_mark(&mut im, cx, cy, dia, phase);
    } else if let Some(p) = l.progress {
        paste_mid(&mut im, &glow(dia), cx, cy);
        let (r, wid) = ((dia + px(16.0 * s)) as f32 / 2.0, 3.2 * s);
        let (x, y) = (cx as f32, cy as f32);
        im.ring(x, y, r - wid / 2.0, wid, 0.0, 7.0, fg(46));
        if p > 0.0 {
            im.ring(x, y, r - wid / 2.0, wid, -PI / 2.0, -PI / 2.0 + 2.0 * PI * p.min(1.0), acc(255));
        }
        paste_mid(&mut im, &disc(dia, acc(255)), cx, cy);
        font(Icons, size).centered(&mut im, x, y, l.icon, l.color.unwrap_or(on_acc(255)));
    } else if l.busy {
        paste_mid(&mut im, &rrect(dia, dia, dia as f32 / 2.0, fg(24), Some(fg(80)), line_w(s, 1.5)), cx, cy);
        font(Icons, size).centered(&mut im, cx as f32, cy as f32, l.icon, l.color.unwrap_or(fg(255)));
    } else {
        badge(&mut im, cx, cy, dia, l.icon, size, l.color.unwrap_or(on_acc(255)));
    }
    let tx = (m + padl + dia + gap) as f32;
    if sub.is_empty() {
        tf.draw(&mut im, tx, cy as f32, &title, fg(255), A::Lm);
    } else {
        tf.draw(&mut im, tx, (cy - px(2.0 * s)) as f32, &title, fg(255), A::Ls);
        sf.draw(&mut im, tx, (cy + px(7.0 * s)) as f32, &sub, fg(160), A::Lt);
    }
    (im, m, under)
}

/// The update notice, opened up: what's new in the version on offer, then Later / Update now.
fn render_card(s: f32, c: &Card) -> (Image, i32, [(i32, i32, i32, i32); 2]) {
    let info = match &c.about {
        About::Update(u) => u,
        About::OpenGl(_, ask) => return render_question(s, ask, c.hover),
    };
    let (w, pad) = (px(440.0 * s), px(24.0 * s));
    let (tf, sf, bf) = (font(Semibold, 18.0 * s), font(Regular, 14.5 * s), font(Regular, 14.5 * s));
    let (line_h, gap, dia) = (px(21.0 * s), px(7.0 * s), px(44.0 * s));
    let textw = (w - 2 * pad - px(18.0 * s)) as f32;
    let (mut items, mut used): (Vec<Vec<String>>, usize) = (vec![], 0);
    let plain = vec!["Fixes and improvements.".to_string()];
    for ch in if info.changes.is_empty() { &plain } else { &info.changes } {
        let l = bf.wrap(ch, textw, 3);
        if used + l.len() > 11 {
            items.push(vec!["…and more".into()]);
            break;
        }
        used += l.len();
        items.push(l);
    }
    let body_h = items.iter().map(|l| l.len() as i32 * line_h).sum::<i32>() + gap * (items.len() as i32 - 1);
    let btn_h = px(42.0 * s);
    let h = pad * 2 + dia + px(20.0 * s) + px(s) + 2 * px(18.0 * s) + px(10.0 * s) + body_h + px(24.0 * s) + btn_h;
    let blur = px(12.0 * s).max(2);
    let m = blur * 3;
    let mut im = Image::new(w + 2 * m, h + 2 * m, [0; 4]);
    let r = px(22.0 * s) as f32;
    im.paste(&shadow(w, h, r, blur, 160), 0, px(6.0 * s));
    im.paste(&rrect(w, h, r, panel(246), Some(fg(30)), line_w(s, 1.0)), m, m);
    let (x0, mut y) = (m + pad, m + pad);
    let cy = y + dia / 2;
    badge(&mut im, x0 + dia / 2, cy, dia, icon::UPDATE, 18.0 * s, on_acc(255));
    let tx = x0 + dia + px(14.0 * s);
    let room = (w - pad - (tx - m)) as f32;
    let mut sub = format!("You have {VERSION}");
    if info.size > 0 {
        sub += &format!("  ·  {:.0} MB download", info.size as f64 / 1e6);
    }
    tf.draw(&mut im, tx as f32, (cy - px(2.0 * s)) as f32, &tf.ellipsize(&format!("Echo {} is available", info.version), room), fg(255), A::Ls);
    sf.draw(&mut im, tx as f32, (cy + px(5.0 * s)) as f32, &sf.ellipsize(&sub, room), fg(160), A::Lt);
    y += dia + px(20.0 * s);
    hline(&mut im, x0, y, w - 2 * pad, line_w(s, 1.0) as i32, fg(30));
    y += px(s) + px(18.0 * s);
    font(Semibold, 12.5 * s).draw(&mut im, x0 as f32, (y + px(9.0 * s)) as f32, "WHAT'S NEW", fg(140), A::Lm);
    y += px(18.0 * s) + px(10.0 * s);
    for l in &items {
        let more = l[0] == "…and more";
        if !more {
            dot(&mut im, x0 + px(4.0 * s), y + line_h / 2, px(3.0 * s));
        }
        for (k, t) in l.iter().enumerate() {
            bf.draw(&mut im, (x0 + px(18.0 * s)) as f32, (y + k as i32 * line_h + line_h / 2) as f32, t, fg(if more { 140 } else { 225 }), A::Lm);
        }
        y += l.len() as i32 * line_h + gap;
    }
    y += px(24.0 * s) - gap;
    let boxes = buttons(&mut im, s, m + w - pad, y, ("Later", 110.0), ("Update now", 170.0), c.hover);
    (im, m, boxes)
}

/// Two buttons side by side, ending at `right`: the other one, then the main one. Returns where they are.
fn buttons(im: &mut Image, s: f32, right: i32, y: i32, other: (&str, f32), main: (&str, f32), hover: Option<bool>) -> [(i32, i32, i32, i32); 2] {
    let (btf, btn_h) = (font(Semibold, 15.0 * s), px(42.0 * s));
    let (bl, bu) = (px(other.1 * s), px(main.1 * s));
    let ux = right - bu;
    let lx = ux - px(10.0 * s) - bl;
    let (hl, hu, round) = (hover == Some(false), hover == Some(true), btn_h as f32 / 2.0);
    im.paste(&rrect(bl, btn_h, round, fg(if hl { 34 } else { 16 }), Some(fg(60)), line_w(s, 1.0)), lx, y);
    btf.mid(im, (lx + bl / 2) as f32, (y + btn_h / 2) as f32, other.0, fg(if hl { 255 } else { 210 }));
    im.paste(&rrect(bu, btn_h, round, acc(if hu { 255 } else { 232 }), None, 0.0), ux, y);
    btf.mid(im, (ux + bu / 2) as f32, (y + btn_h / 2) as f32, main.0, on_acc(255));
    [(lx, y, lx + bl, y + btn_h), (ux, y, ux + bu, y + btn_h)]
}

/// After a full-screen OpenGL game: may Echo go on making its window a little shorter?
fn render_question(s: f32, ask: &str, hover: Option<bool>) -> (Image, i32, [(i32, i32, i32, i32); 2]) {
    let (w, pad, dia, line_h) = (px(470.0 * s), px(24.0 * s), px(44.0 * s), px(21.0 * s));
    let (tf, bf) = (font(Semibold, 18.0 * s), font(Regular, 14.5 * s));
    let left = pad + dia + px(14.0 * s);
    let body = bf.wrap("Echo made its window 1 pixel shorter so your clips work. This can add a tiny delay in the game.", (w - pad - left) as f32, 4);
    let title = tf.wrap(ask, (w - pad - left) as f32, 2); // (a long name takes two lines)
    let title_h = px(24.0 * s);
    let top = px(10.0 * s) + title.len() as i32 * title_h;
    let btn_h = px(42.0 * s);
    let h = pad + top + body.len() as i32 * line_h + px(20.0 * s) + btn_h + pad;
    let blur = px(12.0 * s).max(2);
    let m = blur * 3;
    let mut im = Image::new(w + 2 * m, h + 2 * m, [0; 4]);
    let r = px(22.0 * s) as f32;
    im.paste(&shadow(w, h, r, blur, 160), 0, px(6.0 * s));
    im.paste(&rrect(w, h, r, panel(246), Some(fg(30)), line_w(s, 1.0)), m, m);
    badge(&mut im, m + pad + dia / 2, m + pad + dia / 2, dia, icon::GAME, 18.0 * s, on_acc(255));
    for (k, t) in title.iter().enumerate() {
        tf.draw(&mut im, (m + left) as f32, (m + pad + k as i32 * title_h + title_h / 2) as f32, t, fg(255), A::Lm);
    }
    for (k, t) in body.iter().enumerate() {
        bf.draw(&mut im, (m + left) as f32, (m + pad + top + k as i32 * line_h + line_h / 2) as f32, t, fg(200), A::Lm);
    }
    let boxes = buttons(&mut im, s, m + w - pad, m + h - pad - btn_h, ("Turn off", 120.0), ("Keep on", 140.0), hover);
    (im, m, boxes)
}

/// A bullet.
pub fn dot(im: &mut Image, x: i32, y: i32, r: i32) {
    let (x, y, r) = (x as f32 + 0.5, y as f32 + 0.5, r as f32 + 0.5);
    im.ellipse(x - r, y - r, x + r, y + r, fg(200));
}

impl App {
    /// Show a notice; the number it returns is for changing or closing it later.
    pub fn toast(&mut self, title: &str, sub: &str, look: Look) -> u64 {
        self.toasts.next += 1;
        let id = self.toasts.next;
        self.toasts.items.push(new(id, None));
        self.set_toast(id, title, sub, look)
    }

    /// Change a notice (or, if it was closed meanwhile, show a fresh one).
    pub fn set_toast(&mut self, id: u64, title: &str, sub: &str, look: Look) -> u64 {
        let s = self.scale;
        let Some(t) = self.toasts.items.iter_mut().find(|t| t.id == id && !t.closing) else { return self.toast(title, sub, look) };
        let echo = look.icon.is_empty() && !t.shown;
        (t.title, t.sub) = (title.into(), sub.into());
        let (ms, old) = (look.ms, t.timer.take());
        t.look = look;
        if !t.morphing {
            t.redraw(s);
        }
        if let Some(o) = old {
            self.cancel(o);
        }
        if ms > 0 {
            let timer = self.after(ms, move |a| a.dismiss(id));
            if let Some(t) = self.toasts.items.iter_mut().find(|t| t.id == id) {
                t.timer = Some(timer);
            }
        }
        if echo {
            self.after(40, move |a| animate_mark(a, id));
        }
        layout(self);
        id
    }

    pub fn dismiss(&mut self, id: u64) {
        let s = self.scale;
        let Some(t) = self.toasts.items.iter_mut().find(|t| t.id == id && !t.closing) else { return };
        t.closing = true;
        let (w, timer) = (t.win.clone(), t.timer.take());
        timer.iter().for_each(|x| self.cancel(*x));
        self.animate(&w, (w.x.get(), w.y.get() - px(20.0 * s), 0), 200, Some(Box::new(move |a: &mut App| {
            a.toasts.items.retain(|t| t.id != id); // (closes its window)
            layout(a);
            if a.toasts.items.is_empty() {
                a.trim_memory();
            }
        })));
    }
}

fn new(id: u64, card: Option<Card>) -> Toast {
    Toast { id, win: Layer::new(false, false), size: (0, 0), m: 0, title: String::new(), sub: String::new(), look: Look::default(), timer: None, shown: false, closing: false, since: Instant::now(), card, under: None, morphing: false }
}

impl Toast {
    fn phase(&self) -> f32 {
        (self.since.elapsed().as_secs_f32() / 1.8).fract()
    }

    fn redraw(&mut self, s: f32) {
        let im = match &mut self.card {
            Some(c) => {
                let (im, m, boxes) = render_card(s, c);
                c.boxes = boxes;
                self.m = m;
                im
            }
            None => {
                let (im, m, under) = render(s, &self.title, &self.sub, &self.look, self.phase());
                (self.m, self.under) = (m, under);
                im
            }
        };
        // (its right edge stays where it is when the text changes)
        let x = self.win.x.get() + if self.shown { self.size.0 - im.w } else { 0 };
        self.size = (im.w, im.h);
        let (a, y) = (self.win.alpha.get(), self.win.y.get());
        self.win.draw(&im, x, y, a);
    }
}

fn animate_mark(a: &mut App, id: u64) {
    if let Some(t) = a.toasts.items.iter_mut().find(|t| t.id == id && !t.closing && t.look.icon.is_empty()) {
        if let Some(b) = &t.under {
            let (mut im, r) = (b.im.clone(), mark_reach(b.dia));
            echo_mark(&mut im, r, r, b.dia, t.phase());
            t.win.patch(&im, b.at.0, b.at.1);
        }
        a.after(40, move |a| animate_mark(a, id));
    }
}

fn layout(a: &mut App) {
    let s = a.scale;
    let gap = px(12.0 * s);
    let mut y = px(28.0 * s) + a.toasts.rec.as_ref().map(|r| r.h + gap).unwrap_or(0);
    let mut moves = vec![];
    for t in a.toasts.items.iter_mut().filter(|t| !t.closing && t.size.0 > 0) {
        let (x, ty) = (a.sw - px(28.0 * s) - (t.size.0 - t.m), y - t.m);
        if !t.shown {
            t.shown = true;
            t.win.place(x, ty - px(22.0 * s), 0.0); // slides down into place
            moves.push((t.win.clone(), x, ty, 260));
        } else if !t.morphing && (t.win.x.get(), t.win.y.get()) != (x, ty) {
            moves.push((t.win.clone(), x, ty, 180));
        }
        y += t.size.1 - 2 * t.m + gap;
    }
    for (w, x, y, ms) in moves {
        a.animate(&w, (x, y, 255), ms, None);
    }
    if !a.toasts.on_top {
        keep_on_top(a);
    }
}

/// Borderless games are always-on-top windows too, and jump in front whenever they're clicked or come back:
/// while notices show, keep putting them back in front.
fn keep_on_top(a: &mut App) {
    let t = &mut a.toasts;
    let mut any = false;
    for w in t.items.iter().filter(|t| !t.closing).map(|t| &t.win).chain(t.rec.as_ref().map(|r| &r.win)) {
        w.raise();
        any = true;
    }
    t.on_top = any;
    if any {
        a.after(250, keep_on_top);
    }
}

fn pill_tick(a: &mut App, start: f64) {
    let (s, sw) = (a.scale, a.sw);
    let Some(p) = a.toasts.rec.as_mut().filter(|p| p.start == start) else { return };
    let f = font(Semibold, 15.0 * s);
    let h = px(44.0 * s);
    let w = px(54.0 * s) + f.len("REC   0:00:00") as i32;
    let blur = px(8.0 * s).max(2);
    let m = blur * 3;
    let mut im = Image::new(w + 2 * m, h + 2 * m, [0; 4]);
    im.paste(&shadow(w, h, h as f32 / 2.0, blur, 130), 0, px(4.0 * s));
    im.paste(&rrect(w, h, h as f32 / 2.0, panel(242), Some(fg(30)), line_w(s, 1.0)), m, m);
    let d = px(12.0 * s);
    let (dx, dy) = (m + px(20.0 * s), m + (h - d) / 2);
    paste_mid(&mut im, &glow(d), dx + d / 2, dy + d / 2);
    im.paste(&disc(d, RED), dx, dy);
    f.draw(&mut im, (m + px(42.0 * s)) as f32, (m + h / 2) as f32, &format!("REC   {}", clock(now() - start)), fg(255), A::Lm);
    let first = p.h == 0;
    p.h = h;
    let (x, y) = (sw - px(28.0 * s) - w - m, px(28.0 * s) - m);
    let win = p.win.clone();
    if first {
        win.draw(&im, x, y - px(16.0 * s), 0.0);
        a.animate(&win, (x, y, 255), 220, None);
    } else {
        win.redraw(&im);
        if (win.x.get(), win.y.get()) != (x, y) {
            win.place(x, y, win.alpha.get()); // (the screen has another size now)
        }
    }
    a.after(1000, move |a| pill_tick(a, start));
}

impl Toasts {
    /// The screen has another size: draw what's up for that, in its corner.
    pub fn screen_changed(a: &mut App) {
        let s = a.scale;
        a.toasts.items.iter_mut().filter(|t| !t.closing && !t.morphing && t.size.0 > 0).for_each(|t| t.redraw(s));
        layout(a);
    }

    pub fn set_recording(a: &mut App, start: Option<f64>) {
        a.toasts.rec = start.map(|start| Pill { win: Layer::new(false, false), start, h: 0 });
        if let Some(t) = start {
            pill_tick(a, t);
        }
        layout(a);
    }

    pub fn is_up(&self, id: u64) -> bool {
        self.items.iter().any(|t| t.id == id && !t.closing)
    }
    pub fn card_open(&self) -> bool {
        self.items.iter().any(|t| matches!(&t.card, Some(Card { about: About::Update(_), .. })) && !t.closing)
    }

    /// Ask about a full-screen OpenGL game; no answer in 25 seconds: it stays as it is.
    pub fn ask_opengl(a: &mut App, key: String, name: &str) -> u64 {
        let ask = format!("Keep recording {name} in full screen?");
        a.toasts.next += 1;
        let id = a.toasts.next;
        let mut t = new(id, Some(Card { about: About::OpenGl(key, ask.clone()), hover: None, boxes: Default::default() }));
        t.title = ask;
        t.redraw(a.scale);
        t.timer = Some(a.after(25_000, move |a| a.dismiss(id)));
        a.toasts.items.push(t);
        layout(a);
        id
    }

    /// Open the update card (one at a time); the "is available" notice makes way for it.
    pub fn show_card(a: &mut App, info: Update) {
        if a.toasts.card_open() {
            return;
        }
        let old: Vec<u64> = a.toasts.items.iter().filter(|t| matches!(t.look.click, Some(Click::UpdateCard))).map(|t| t.id).collect();
        old.into_iter().for_each(|id| a.dismiss(id));
        a.toasts.next += 1;
        let mut t = new(a.toasts.next, Some(Card { about: About::Update(info), hover: None, boxes: Default::default() }));
        t.redraw(a.scale);
        a.toasts.items.push(t);
        layout(a);
    }

    /// Turn the update card into an ordinary notice, shrinking into it.
    pub fn shrink(a: &mut App, id: u64, title: &str, sub: &str, look: Look) -> u64 {
        let s = a.scale;
        let Some(t) = a.toasts.items.iter_mut().find(|t| t.id == id && !t.closing) else { return a.toast(title, sub, look) };
        t.card = None;
        t.win.hand(false);
        let (cm, cw, ch) = (t.m, t.size.0 - 2 * t.m, t.size.1 - 2 * t.m);
        let (right, top) = (t.win.x.get() + cm + cw, t.win.y.get() + cm);
        let (goal, gm, _) = render(s, title, sub, &look, 0.0);
        (t.size, t.m, t.morphing) = ((goal.w, goal.h), gm, true); // its size from now on, for laying out the others
        let win = t.win.clone();
        a.stop_anim(&win);
        let start = Instant::now();
        a.set_toast(id, title, sub, look);
        morph(a, id, start, goal, gm, (cw, ch), (right, top));
        id
    }

    /// Returns whether the event was for a notice.
    pub fn event(a: &mut App, h: isize, e: Ev) -> bool {
        let s = a.scale;
        if a.toasts.rec.as_ref().is_some_and(|r| r.win.hwnd == h) {
            return true;
        }
        let Some(t) = a.toasts.items.iter_mut().find(|t| t.win.hwnd == h) else { return false };
        let id = t.id;
        if t.closing {
            return true;
        }
        if let Some(c) = &mut t.card {
            let at = |x: i32, y: i32| (0..2).find(|i| in_box(c.boxes[*i], x, y)).map(|i| i == 1);
            match e {
                Ev::Down(x, y) => match at(x, y) {
                    None => {}
                    Some(yes) => match &c.about {
                        About::OpenGl(key, _) => {
                            let key = key.clone();
                            a.dismiss(id);
                            a.opengl_answer(key, yes);
                        }
                        About::Update(_) if yes => a.install_update(id),
                        About::Update(_) => a.dismiss(id),
                    },
                },
                Ev::Move(..) | Ev::Leave => {
                    let hover = if let Ev::Move(x, y, _) = e { at(x, y) } else { None };
                    if hover != c.hover {
                        c.hover = hover;
                        t.win.hand(hover.is_some());
                        t.redraw(s);
                    }
                }
                _ => {}
            }
        } else if let Ev::Down(..) = e {
            let click = t.look.click.clone();
            a.dismiss(id);
            match click {
                Some(Click::Reveal(p)) => win::reveal(&p),
                Some(Click::UpdateCard) => a.open_update_card(),
                None => {}
            }
        }
        true
    }

    /// The open card's window and buttons.
    #[cfg(not(feature = "ship"))]
    pub fn card(&self) -> Option<(isize, [(i32, i32, i32, i32); 2])> {
        self.items.iter().filter(|t| !t.closing).find_map(|t| t.card.as_ref().map(|c| (t.win.hwnd, c.boxes)))
    }

    #[cfg(not(feature = "ship"))]
    pub fn titles(&self) -> Vec<String> {
        self.items.iter().filter(|t| !t.closing).map(|t| format!("{} | {}", t.title, t.sub)).collect()
    }
}

pub fn in_box(b: (i32, i32, i32, i32), x: i32, y: i32) -> bool {
    b.0 <= x && x <= b.2 && b.1 <= y && y <= b.3
}

fn morph(a: &mut App, id: u64, start: Instant, goal: Image, gm: i32, (cw, ch): (i32, i32), (right, top): (i32, i32)) {
    let s = a.scale;
    let Some(t) = a.toasts.items.iter_mut().find(|t| t.id == id && !t.closing) else { return };
    let k = start.elapsed().as_secs_f32() / 0.18; // by the clock: a slow frame can't drag it out
    let (tw, th) = (goal.w - 2 * gm, goal.h - 2 * gm);
    if k >= 1.0 {
        t.morphing = false;
        t.win.place(right - tw - gm, top - gm, 255.0);
        t.size = (goal.w, goal.h);
        t.redraw(s); // (also shows what was set while it was shrinking)
        return layout(a);
    }
    let f = 1.0 - (1.0 - k).powi(3);
    let m = |a: i32, b: i32| (a as f32 + (b - a) as f32 * f) as i32;
    let (w, h) = (m(cw, tw), m(ch, th));
    let r = 22.0 * s + (h as f32 / 2.0 - 22.0 * s) * f;
    let blur = px(10.0 * s).max(2);
    let mut im = Image::new(w + 2 * gm, h + 2 * gm, [0; 4]);
    im.paste(&shadow(tw, th, (th / 2) as f32, blur, 150).resize(w + 2 * gm, h + 2 * gm, Filter::Bilinear), 0, px(6.0 * s));
    im.paste(&rrect_raw(w, h, r, panel(244), Some(fg(30)), line_w(s, 1.0)), gm, gm);
    if f > 0.88 {
        // the notice's own content fades in once the shape has nearly arrived
        let c = goal.crop(gm, gm, gm + w.min(tw), gm + h.min(th));
        im.paste_faded(&c, gm, gm, ((f - 0.88) / 0.12 * 255.0) as u32);
    }
    t.win.draw(&im, right - w - gm, top - gm, 255.0);
    a.after(8, move |a| morph(a, id, start, goal, gm, (cw, ch), (right, top)));
}
