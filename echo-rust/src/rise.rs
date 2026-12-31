// Echo - Copyright (C) 2026 Echocapture and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Settings on its way out of the menu's dark and back into it: one dark shape that grows from the menu, lets go of
//! it near the top and floats. Drawn here step by step; the real Settings window takes over once it's up.
use crate::img::Image;
use crate::win::{FineTimer, Layer, Win};
use std::time::Instant;

const FILLET: f32 = 147.0; // how far its foot curves out into the menu
const ROUND: f32 = 26.0; // Settings' own corners

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// The nearest of two shapes, melted together where they're less than `k` apart.
fn melt(a: f32, b: f32, k: f32) -> f32 {
    if k < 0.01 {
        return a.min(b);
    }
    let h = (k - (a - b).abs()).max(0.0) / k;
    a.min(b) - h * h * k * 0.25
}

/// `a` with `f` 256ths of `b` in it.
fn blend(a: u8, b: u8, f: u32) -> u8 {
    ((a as u32 * (256 - f) + b as u32 * f) >> 8) as u8
}

/// Where it is and how fast it goes. It can turn around on the way without a jerk.
struct Spring {
    to: f32,
    off: f32, // how far from there it was at `start`…
    speed: f32,
    pull: f32,
    start: Instant,
}

impl Spring {
    fn at(&self, t: f32) -> (f32, f32) {
        let b = self.speed + self.pull * self.off;
        let e = (-self.pull * t).exp();
        (self.to + (self.off + b * t) * e, (b - self.pull * (self.off + b * t)) * e)
    }
}

/// Settings as drawn, ready to copy: solid BGRA, and its plain colour row by row.
struct Card {
    w: usize,
    h: usize,
    px: Vec<u8>,
    plain: Vec<[u8; 3]>,
}

impl Card {
    /// From Settings' own window. `base`: the same without anything on it.
    fn new(win: &Win, base: &Image) -> Card {
        let (w, h) = (win.size.get().0 as usize, win.size.get().1 as usize);
        let plain: Vec<[u8; 3]> = (0..h).map(|y| {
            let c = base.get(base.w / 2, (y as i32).min(base.h - 1));
            [c[2], c[1], c[0]]
        }).collect();
        let mut px = win.pixels(w as i32, h as i32, |p| p.to_vec()).unwrap_or_else(|| vec![0; w * h * 4]);
        for (row, c) in px.chunks_exact_mut(w * 4).zip(&plain) {
            for p in row.chunks_exact_mut(4).filter(|p| p[3] < 255) {
                let k = 255 - p[3] as u32; // (the corners are see-through)
                for i in 0..3 {
                    p[i] = (p[i] as u32 + c[i] as u32 * k / 255).min(255) as u8;
                }
                p[3] = 255;
            }
        }
        Card { w, h, px, plain }
    }
}

pub struct Rise {
    pub win: Win,
    s: f32,
    card: Card,
    menu: Vec<u8>,        // the menu's own picture where the shape stands: down to where the menu is solid
    cover: Vec<u32>,      // how solid the menu is there, row by row (of 256)
    x: i32,               // the window's left edge
    w: usize,             // its width
    top: i32,             // where Settings' top edge ends up
    menu_y: i32,
    floor: i32,           // the bottom of the screen
    pub up: bool,
    go: Option<Spring>,   // None until the first step: the clock starts when there is time to draw
    pull: f32,
    from: f32,
    seen: (f32, f32, Option<Instant>), // how visible Settings' contents are: from, to, since
    drawn: Option<(i32, u32)>,
    same: usize,          // how many of its rows, from the top, stay the same while it moves
    filled: usize,        // how many rows the last step drew
    pub steps: Vec<(f32, f32, i32)>, // when each was drawn, how long that took (ms), and where the top was
    began: Instant,
    _fine: FineTimer,
}

impl Rise {
    /// `panel`: Settings' window, in its place. `bg`: the menu without its buttons, which begins at `menu_y`.
    pub fn new(panel: &Win, base: &Image, menu: &Win, bg: &Image, menu_y: i32, s: f32, up: bool) -> Rise {
        let (at, card) = ((panel.x.get(), panel.y.get()), Card::new(panel, base));
        let reach = (FILLET * s) as i32;
        let x = (at.0 - reach).max(0);
        let w = (at.0 + card.w as i32 + reach).min(bg.w) - x;
        let rows = (0..bg.h).find(|y| bg.get(0, *y)[3] == 255).unwrap_or(0);
        let under = (0..rows).flat_map(|y| (x..x + w).flat_map(move |x| { let c = bg.get(x, y); [c[2], c[1], c[0], 255] })).collect();
        let cover = (0..rows).map(|y| bg.get(0, y)[3] as u32 * 256 / 255).collect();
        let mut r = Rise { win: Layer::new(false, true), s, card, menu: under, cover, x, w: w as usize, top: at.1, menu_y, floor: menu_y + bg.h, up, go: None, pull: 0.0, from: at.1 as f32, seen: (1.0, 1.0, None), drawn: None, same: 0, filled: 0, steps: vec![], began: Instant::now(), _fine: FineTimer::new() };
        if up {
            r.from = r.solid() as f32 + 80.0 * s;
        }
        r.win.own(menu);
        r.aim(up);
        r
    }

    /// Where the menu is solid from.
    fn solid(&self) -> i32 {
        self.menu_y + self.cover.len() as i32
    }

    fn aim(&mut self, up: bool) {
        self.up = up;
        self.pull = if up { 15.0 } else { 12.9 };
    }

    fn target(&self) -> f32 {
        if self.up { self.top as f32 } else { self.solid() as f32 + 337.0 * self.s }
    }

    fn seen(&self) -> f32 {
        let (a, b, t) = self.seen;
        a + (b - a) * smooth(t.map_or(0.0, |t| t.elapsed().as_secs_f32() / 0.1))
    }

    /// The other way, from where it is now.
    pub fn turn(&mut self, up: bool) {
        self.seen = (self.seen(), if up { 1.0 } else { 0.0 }, Some(Instant::now()));
        if let Some(g) = &self.go {
            let (y, v) = g.at(g.start.elapsed().as_secs_f32());
            self.aim(up);
            self.go = Some(Spring { to: self.target(), off: y - self.target(), speed: v, pull: self.pull, start: Instant::now() });
        } else {
            self.aim(up);
        }
    }

    pub fn repaint(&mut self, panel: &Win, base: &Image) {
        self.card = Card::new(panel, base);
        self.drawn = None;
    }

    /// Settings' own coordinates for a place in this window.
    pub fn to_card(&self, x: i32, y: i32) -> (i32, i32) {
        (x - ((self.w - self.card.w) / 2) as i32, y)
    }

    /// Draw where it is by now. True once it has arrived.
    pub fn step(&mut self) -> bool {
        if self.go.is_none() {
            (self.go, self.began) = (Some(Spring { to: self.target(), off: self.from - self.target(), speed: 0.0, pull: self.pull, start: Instant::now() }), Instant::now());
            if !self.up {
                self.seen = (1.0, 0.0, Some(Instant::now()));
            }
        }
        let Some(g) = &self.go else { return true };
        let (y, _) = g.at(g.start.elapsed().as_secs_f32());
        let there = if self.up { (y - g.to).abs() < 0.5 && self.seen() >= 1.0 } else { y > self.solid() as f32 + FILLET * self.s };
        let y = if there && self.up { self.top } else { y.round() as i32 };
        self.draw(y);
        there
    }

    fn draw(&mut self, y: i32) {
        let show = (self.seen() * 256.0) as u32;
        if self.drawn == Some((y, show)) {
            return;
        }
        let before = self.drawn.replace((y, show));
        let t0 = Instant::now();
        let (s, solid, menu_y, top) = (self.s, self.solid(), self.menu_y, self.top);
        let (cw, ch, w) = (self.card.w, self.card.h, self.w);
        let left = (w - cw) / 2;
        let over = top + ch as i32 > solid; // (on a small screen Settings reaches over the menu)
        let end = if over { (y + ch as i32).clamp(solid, self.floor.max(solid)) } else { solid };
        let rows = (end - y).max(1) as usize;
        let travel = (solid - top) as f32 + 35.0 * s;
        let far = (y - top) as f32 / travel; // 0: up, 1: in the menu
        let loose = smooth((0.14 - far) / 0.135); // how far it has let go
        let behind = if over { 256 - (smooth(1.0 - far * 4.0) * 256.0) as u32 } else { 256 }; // of the menu
        let (half, r) = (cw as f32 / 2.0, ROUND * s);
        let foot = FILLET * s * (1.0 - loose) + 40.0 * s * loose * (1.0 - smooth((loose - 0.8) / 0.2));
        let neck = half * (1.0 - loose) - 80.0 * s * loose;
        let soft = 93.0 * s * (loose * 3.0).min(1.0) * (1.0 - loose);
        // where the shape's edge is: negative inside. `dx` from the middle, `dy` below Settings' top edge
        let box_at = |dx: f32, dy: f32, h: f32| {
            let (qx, qy) = (dx - half + r, (dy - h / 2.0).abs() - h / 2.0 + r);
            qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
        };
        let (gap, tall) = ((solid - y) as f32, ch as f32);
        let edge = |dx: f32, dy: f32| {
            let c = if loose == 0.0 { box_at(dx, dy, tall + 2000.0 * s) } else { melt(box_at(dx, dy, tall), (dx - neck).max(tall - 40.0 * s - dy), soft) };
            melt(c, gap - dy, foot)
        };
        let (card, menu, cover) = (&self.card, &self.menu, &self.cover);
        let stride = w * 4;
        let max = (if over { self.floor } else { solid } - top.min(y)).max(1);
        // the rows above the menu, the foot and the place where it lets go are the same in every step
        let same = [(menu_y - y) as f32, tall - r, gap - foot, if loose > 0.0 { tall - 40.0 * s - soft } else { tall }].into_iter().fold(rows as f32, f32::min);
        let same = (same - 2.0).max(0.0) as usize;
        let first = if show >= 256 && before.is_some_and(|b| b.1 >= 256) { same.min(self.same) } else { 0 };
        let last = if before.is_some() { self.filled.max(rows) } else { max as usize };
        (self.same, self.filled) = (same, rows);
        let row = |i: usize, out: &mut [u8], line: &mut [u8]| {
            let my = y + i as i32 - menu_y;
            let below = my >= cover.len() as i32;
            let m = if my < 0 { 0 } else if below { 256 } else { cover[my as usize] };
            let on_card = i < ch;
            let plain = card.plain[i.min(ch - 1)];
            let bg = if below || menu.is_empty() { None } else { Some(&menu[my.max(0) as usize * stride..][..stride]) };
            // 1. its colours: Settings, and around it the way over to the menu's own
            if on_card {
                let (d, s) = (&mut line[left * 4..(left + cw) * 4], &card.px[i * cw * 4..(i + 1) * cw * 4]);
                if show >= 256 {
                    d.copy_from_slice(s);
                } else {
                    for (d, s) in d.chunks_exact_mut(4).zip(s.chunks_exact(4)) {
                        for k in 0..3 {
                            d[k] = blend(plain[k], s[k], show);
                        }
                        d[3] = 255;
                    }
                }
            } else {
                let f = ((i - ch) as f32 / (gap - tall).max(1.0) * 256.0).min(256.0) as u32;
                let b = bg.map_or(plain, |b| [b[left * 4], b[left * 4 + 1], b[left * 4 + 2]]);
                let c = [blend(plain[0], b[0], f), blend(plain[1], b[1], f), blend(plain[2], b[2], f), 255];
                line[left * 4..(left + cw) * 4].chunks_exact_mut(4).for_each(|p| p.copy_from_slice(&c));
            }
            // 2. the part that is surely inside; the rest pixel by pixel
            let dy = i as f32 + 0.5;
            let sure = if dy > r && (loose == 0.0 || dy < tall - r) { half - 1.0 } else if loose == 0.0 || on_card { half - r - 1.0 } else { 0.0 };
            let none = if gap - dy > foot { half + soft / 4.0 + 1.5 } else { f32::MAX };
            let mid = w as f32 / 2.0;
            let (a, b) = (((mid - sure).ceil() as usize).min(w), ((mid + sure) as usize).min(w));
            if a < b {
                let (o, l) = (&mut out[a * 4..b * 4], &line[a * 4..b * 4]);
                if below {
                    // the menu lies over it, except where Settings has come out in front
                    let k = if on_card { 256 - behind } else { 0 };
                    for (o, l) in o.iter_mut().zip(l) {
                        *o = ((*l as u32 * k) >> 8) as u8;
                    }
                } else if let (true, Some(bg)) = (m > 0, bg) {
                    let k = (m * behind) >> 8;
                    for ((o, l), b) in o.iter_mut().zip(l).zip(&bg[a * 4..b * 4]) {
                        *o = blend(*l, *b, k);
                    }
                } else {
                    o.copy_from_slice(l);
                }
            }
            // (it's the same on both sides)
            let last = if none < mid { (mid + none).ceil() as usize } else { w };
            out[last * 4..].fill(0);
            out[..(w - last) * 4].fill(0);
            for (x, twin) in (b..last).map(|x| (x, w - 1 - x)) {
                let dx = (x as f32 + 0.5 - mid).abs();
                let d = if below { box_at(dx, dy, tall) } else { edge(dx, dy) };
                let k = ((0.5 - d).clamp(0.0, 1.0) * 256.0) as u32;
                for x in [x, twin] {
                    let o = &mut out[x * 4..x * 4 + 4];
                    if k == 0 {
                        o.fill(0);
                        continue;
                    }
                    let side = dx >= half || (x < left || x >= left + cw);
                    let mut c = if side { [plain[0], plain[1], plain[2], 255] } else { [line[x * 4], line[x * 4 + 1], line[x * 4 + 2], 255] };
                    let mut k = k;
                    if below {
                        k = (k * (256 - behind)) >> 8;
                    } else if let Some(bg) = bg {
                        let out = if side { ((dx - half) / (FILLET * s) * 256.0).clamp(0.0, 256.0) as u32 } else { 0 };
                        let f = if side { out.max(m) } else { (m * behind) >> 8 };
                        for j in 0..3 {
                            c[j] = blend(c[j], bg[x * 4 + j], f);
                        }
                    }
                    for j in 0..4 {
                        o[j] = ((c[j] as u32 * k) >> 8) as u8;
                    }
                }
            }
        };
        self.win.pixels(w as i32, max, |px| {
            // (it has to be ready for the screen's next picture: a few hands for the big ones)
            let todo = rows - first;
            let each = todo.div_ceil(if todo < 300 { 1 } else { 3 }).max(1);
            let work = |from: usize, part: &mut [u8]| {
                let mut line = vec![0u8; stride];
                for (j, out) in part.chunks_exact_mut(stride).enumerate() {
                    row(first + from + j, out, &mut line);
                }
            };
            std::thread::scope(|t| {
                for (n, part) in px[first * stride..rows * stride].chunks_mut(each * stride).enumerate() {
                    let work = &work;
                    if (n + 1) * each >= todo { work(n * each, part) } else { t.spawn(move || work(n * each, part)); }
                }
            });
            px[rows * stride..last.min(max as usize) * stride].fill(0);
        });
        if y < end {
            (self.win.x.set(self.x), self.win.y.set(y), self.win.alpha.set(255.0));
            self.win.show_changed((0, first as i32, w as i32, last.min(max as usize) as i32 - first as i32));
        } else {
            self.win.place(self.x, y, 0.0);
        }
        self.steps.push((self.began.elapsed().as_secs_f32() * 1000.0, t0.elapsed().as_secs_f32() * 1000.0, y));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore]
    fn cost() {
        crate::win::register_class();
        // SAFETY: a plain call.
        unsafe { windows_sys::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE) };
        let (menu, panel) = (Layer::new(false, true), Layer::new(false, true));
        let bg = crate::overlay::make_background(3840, 612, 1.5);
        let im = crate::theme::rrect(1590, 918, 39.0, [5, 6, 10, 255], None, 0.0);
        panel.draw(&im, 1125, 621, 0.0);
        let mut r = Rise::new(&panel, &im, &menu, &bg, 1548, 1.5, true);
        for y in [1700, 1500, 1300, 1000, 800, 770, 740, 700, 660, 630, 621] {
            let (mut a, t) = (0.0, Instant::now());
            for _ in 0..40 {
                r.drawn = None;
                r.draw(y);
                a += r.steps.pop().unwrap().1;
            }
            let all = t.elapsed().as_secs_f32() * 25.0;
            let t = Instant::now();
            (0..40).for_each(|_| r.win.show_changed((0, 0, r.w as i32, 1670 - y)));
            println!("at {y}: {:.2} ms ({all:.2}), of that handing it to Windows {:.2}", a / 40.0, t.elapsed().as_secs_f32() * 25.0);
        }
        r.win.destroy();
    }

    /// Pictures of the way up on a 1920x1080 screen, where Settings reaches over the menu: SMALL=<file>
    #[test]
    #[ignore]
    fn small_screen() {
        crate::win::register_class();
        let (menu, panel) = (Layer::new(false, true), Layer::new(false, true));
        let mut all = Image::new(1920 * 2, 1080 * 4, [90, 127, 174, 255]);
        for (n, look) in ["classic", "aero"].iter().enumerate() {
            crate::theme::set_theme(look);
            let bg = crate::overlay::make_background(1920, 408, 1.0);
            let sh = crate::theme::t().shade;
            let im = crate::theme::rrect(1060, 612, 26.0, [sh[0], sh[1], sh[2], 255], None, 0.0);
            let mut on = (*im).clone();
            for i in 0..11 {
                on.rect(34, 20 + i * 52, 1026, 60 + i * 52, [200, 120, 60, 255]);
            }
            panel.draw(&on, 430, 234, 0.0);
            let mut r = Rise::new(&panel, &im, &menu, &bg, 672, 1.0, true);
            for (k, y) in [600, 330, 262, 234].into_iter().enumerate() {
                r.draw(y);
                let (w, h) = r.win.size.get();
                let mut p = Image::new(w, (y + 612).min(1080) - y, [0; 4]);
                r.win.pixels(w, h, |px| for (d, s) in p.px.chunks_exact_mut(4).zip(px.chunks_exact(4)) {
                    let a = (s[3] as u32).max(1);
                    d.copy_from_slice(&[(s[2] as u32 * 255 / a).min(255) as u8, (s[1] as u32 * 255 / a).min(255) as u8, (s[0] as u32 * 255 / a).min(255) as u8, s[3]]);
                });
                let (ox, oy) = (n as i32 * 1920, k as i32 * 1080);
                all.paste(&bg, ox, oy + 672);
                all.paste(&p, ox + r.x, oy + y);
            }
            r.win.destroy();
        }
        crate::img::write_png(&all.resize(1920, 2160, crate::img::Filter::Lanczos), std::path::Path::new(&std::env::var("SMALL").unwrap())).unwrap();
    }
}
