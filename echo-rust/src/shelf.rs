// Echo - Copyright (C) 2026 Echocapture and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! "See all": the menu grows and shows all your captures in a row. (Part of the menu, overlay.rs.)
//! Only still pictures, and only of what's in view: the row has its own window, copied together from ready-made
//! cards, so moving through it costs next to nothing.
use super::*;
use crate::win::FineTimer;

const TALL: f32 = 788.0; // the menu's height with the row in it
const TOP: f32 = 118.0; // where the row's own window begins
const MID: f32 = 148.0; // the middle of the cards, in that window
const HIGH: f32 = 324.0;
const CW: f32 = 400.0;
const CH: f32 = 225.0;
const MORE: f32 = 60.0; // how much wider the chosen one is
const SPACE: f32 = 26.0;
pub(super) const NONE: usize = usize::MAX; // no button is chosen: a card in the row is

/// A card as it's copied to the screen (premultiplied BGRA).
struct Art {
    look: (usize, i64), // the picture it was made from, and the length on it
    small: Pic,
    name: Vec<u8>,
    big: Option<Pic>, // the same as the chosen one
}

#[derive(Clone, Copy, PartialEq)]
enum Spot {
    Arrow(usize),
    Card(usize),
}

pub(super) struct Shelf {
    pub win: Win,
    pub y: i32,
    all: Vec<Cap>,
    pub list: Vec<Cap>, // (all, or only the videos or pictures)
    only: usize,
    pub at: usize,
    grown: Vec<(usize, f32)>, // the ones that are, or still are, bigger: how much
    scroll: f32,
    to: f32,
    size: (i32, i32), // a card's
    more: i32,
    pitch: i32,
    margin: i32,
    arts: HashMap<PathBuf, Art>,
    ring: (i32, Vec<u8>), // round the chosen one: a small one, drawn longer
    arrows: Vec<(i32, Vec<u8>)>, // left, right, and the same with the mouse on them
    hot: Option<usize>,
    pills: [Box4; 3],
    pill_hot: Option<usize>,
    menu: Option<(i32, i32, Option<Image>)>, // while the menu is tall: what it was
    bg: Option<Image>, // while it isn't: the tall one's background
    slow: bool,        // …only kept in the looks where it takes a while to draw: they're big
    pub drawn: bool,                 // the whole menu is on the screen: later only the parts that change
    pub fresh: bool,
    moving: Option<FineTimer>,
    last: Instant,
    asked: Vec<usize>,
    wheel: i32,
    pub cost: (u32, f32, f32), // steps drawn, ms for all of them, the slowest
}

impl Shelf {
    fn grow(&self, i: usize) -> f32 {
        self.grown.iter().find(|g| g.0 == i).map_or(0.0, |g| g.1)
    }

    /// Where a card is in the row's window.
    fn place(&self, s: f32, i: usize) -> Box4 {
        let before: f32 = self.grown.iter().filter(|g| g.0 < i).map(|g| g.1).sum();
        let x = self.margin as f32 - self.scroll + (i as i32 * self.pitch) as f32 + before * self.more as f32;
        let w = self.size.0 + (self.grow(i) * self.more as f32).round() as i32;
        let h = (w as f32 * CH / CW).round() as i32;
        (x.round() as i32, (MID * s) as i32 - h / 2, w, h)
    }

    fn most(&self, w: i32) -> f32 {
        (self.list.len() as i32 * self.pitch + self.more - (self.pitch - self.size.0) - (w - 2 * self.margin)).max(0) as f32
    }

    /// The cards that can be seen, and `extra` on both sides.
    fn seen(&self, w: i32, extra: usize) -> std::ops::Range<usize> {
        let from = ((self.scroll - self.margin as f32 - (self.size.0 + self.more) as f32) / self.pitch as f32).floor().max(0.0) as usize;
        let to = ((self.scroll + (w - self.margin) as f32) / self.pitch as f32).ceil().max(0.0) as usize;
        from.saturating_sub(extra).min(self.list.len())..(to + extra).min(self.list.len())
    }

    fn arrow_on(&self, w: i32, i: usize) -> bool {
        if i == 0 { self.to > 1.0 } else { self.to < self.most(w) - 1.0 }
    }

    /// The middle of an arrow.
    fn arrow_at(&self, s: f32, w: i32, i: usize) -> (i32, i32) {
        let off = (66.0 * s) as i32;
        (if i == 0 { off } else { w - off }, (MID * s) as i32)
    }

    fn spot(&self, s: f32, w: i32, x: i32, y: i32) -> Option<Spot> {
        let r = (32.0 * s) as i32;
        let arrow = (0..2).find(|i| self.arrow_on(w, *i) && { let c = self.arrow_at(s, w, *i); (x - c.0).pow(2) + (y - c.1).pow(2) <= r * r });
        arrow.map(Spot::Arrow).or_else(|| self.seen(w, 0).find(|i| { let b = self.place(s, *i); x >= b.0 && x < b.0 + b.2 && y >= b.1 && y < b.1 + b.3 }).map(Spot::Card))
    }

    pub fn find(&self, p: &Path) -> Option<usize> {
        self.list.iter().position(|c| c.path == p)
    }

    /// The list as it is now: a capture may have got another name, or be gone.
    pub fn renew(&mut self, g: &media::Gallery) {
        self.all = g.list();
        self.pick_kind();
    }

    fn pick_kind(&mut self) {
        self.list = self.all.iter().filter(|c| match self.only { 0 => true, 1 => c.video, _ => !c.video }).cloned().collect();
    }

    /// Scroll so that this one can be seen, with a bit of the next one.
    fn reveal(&mut self, w: i32, i: usize) {
        let x = (i as i32 * self.pitch) as f32;
        let (view, peek) = ((w - 2 * self.margin) as f32, self.pitch as f32 * 0.35);
        let right = x + (self.size.0 + self.more) as f32;
        if x - peek < self.to {
            self.to = x - peek;
        } else if right + peek > self.to + view {
            self.to = right + peek - view;
        }
        self.to = self.to.clamp(0.0, self.most(w));
    }

    /// Its pictures go back; the newest one is on the menu itself.
    fn let_go(&self, g: &media::Gallery, keep: std::ops::Range<usize>) {
        for (_, c) in self.list.iter().enumerate().filter(|(i, _)| !keep.contains(i)) {
            if self.all.first().is_some_and(|n| n.path == c.path) {
                continue;
            }
            g.free_picture(c);
        }
    }
}

fn premul(im: &Image) -> Vec<u8> {
    let mut v = vec![0; im.px.len()];
    im.premul_bgra(&mut v);
    v
}

/// Lay a ready-made picture `w` wide in the window's pixels. `solid`: nothing of its own is under it.
fn lay(out: &mut [u8], ow: i32, oh: i32, px: &[u8], w: i32, (x, y): (i32, i32), solid: bool) {
    let h = px.len() as i32 / 4 / w.max(1);
    let (a, b) = ((-x).clamp(0, w), (ow - x).clamp(0, w));
    if a >= b {
        return;
    }
    for r in (-y).max(0)..h.min(oh - y) {
        let src = &px[((r * w + a) * 4) as usize..((r * w + b) * 4) as usize];
        let at = (((y + r) * ow + x + a) * 4) as usize;
        let dst = &mut out[at..at + src.len()];
        if solid {
            dst.copy_from_slice(src);
        } else {
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)).filter(|p| p.1[3] > 0) {
                let k = 255 - s[3] as u32;
                for i in 0..4 {
                    d[i] = (s[i] as u32 + (d[i] as u32 * k + 127) / 255).min(255) as u8;
                }
            }
        }
    }
}

/// The ring at any size: its corners as they are, the lines between them longer. `k`: how much of it, of 256.
fn lay_ring(out: &mut [u8], (ow, oh): (i32, i32), (n, px): &(i32, Vec<u8>), (x, y, w, h): Box4, k: u32) {
    let c = n / 2;
    let from = |i: i32, len: i32| if i < c { i } else if i >= len - c { n - (len - i) } else { c };
    let line = px[(c * n * 4) as usize..].chunks_exact(4).take(c as usize).take_while(|p| p[3] > 0).count() as i32;
    for r in (-y).max(0)..h.min(oh - y) {
        let row = from(r, h);
        let side = if row == c { line } else { c }; // (between the corners there's only the line itself)
        let mid = if row < line || row >= n - line { side..w - side } else { 0..0 };
        for i in (0..side).chain(mid).chain(w - side..w).filter(|i| (0..ow).contains(&(x + i))) {
            let s = &px[((row * n + from(i, w)) * 4) as usize..][..4];
            let a = s[3] as u32 * k >> 8;
            if a > 0 {
                let d = &mut out[(((y + r) * ow + x + i) * 4) as usize..][..4];
                for j in 0..4 {
                    d[j] = ((s[j] as u32 * k >> 8) + (d[j] as u32 * (255 - a) + 127) / 255).min(255) as u8;
                }
            }
        }
    }
}

impl Overlay {
    // -- in and out ---------------------------------------------------------------------------------
    /// The row with all captures, on this one if it's there. (From the menu, or back from a capture.)
    pub(super) fn enter_shelf(&mut self, a: &mut App, pick: Option<PathBuf>) {
        let s = self.s;
        let back = self.shelf.is_some();
        let mut sh = self.shelf.take().unwrap_or_else(|| {
            let win = Layer::new(false, true);
            win.own(&self.win);
            let (cw, margin) = (self.px(CW), self.px(60.0));
            Box::new(Shelf { win, y: 0, all: vec![], list: vec![], only: 0, at: 0, grown: vec![], scroll: 0.0, to: 0.0, size: (cw, self.px(CH)), more: self.px(MORE), pitch: cw + self.px(SPACE), margin, arts: HashMap::new(), ring: (0, vec![]), arrows: vec![], hot: None, pills: [(0, 0, -1, -1); 3], pill_hot: None, menu: None, bg: None, slow: false, drawn: false, fresh: true, moving: None, last: Instant::now(), asked: vec![], wheel: 0, cost: (0, 0.0, 0.0) })
        });
        sh.renew(&a.gallery);
        if sh.all.is_empty() {
            self.shelf = Some(sh);
            return self.enter_main(a, Pick::Default); // (the last one was deleted)
        }
        sh.at = pick.and_then(|p| sh.find(&p)).unwrap_or(sh.at).min(sh.list.len().saturating_sub(1));
        sh.reveal(self.w, sh.at);
        sh.scroll = sh.to;
        sh.grown = vec![(sh.at, 1.0)];
        (sh.drawn, sh.fresh, sh.hot, sh.pill_hot) = (false, true, None, None);
        sh.asked.clear();
        self.mode = Mode::Shelf;
        self.title = "Create".into();
        self.cap = None;
        self.nav.clear();
        self.arrows = [None, None];
        self.items = self.main_items(a).into_iter().filter(|i| !matches!(i.kind, Kind::Thumb | Kind::More)).collect();
        self.sel = NONE;
        let h = self.px(TALL).min(self.sh.max(self.px(TALL - 28.0))); // (a bit less on a very low screen)
        if sh.menu.is_none() {
            let bg = sh.bg.take().unwrap_or_else(|| {
                let t = Instant::now();
                let bg = make_background(self.w, h, s);
                sh.slow = t.elapsed().as_millis() > 10;
                bg
            });
            let was = std::mem::replace(&mut self.bg, bg);
            sh.menu = Some((self.h, self.y0, sh.slow.then_some(was)));
            (self.h, self.y0) = (h, self.sh - h);
            self.slide_menu(a);
        }
        sh.y = self.y0 + self.px(TOP);
        a.stop_anim(&sh.win);
        sh.win.place(0, sh.y + if back { 0 } else { self.px(56.0) }, 0.0);
        self.shelf = Some(sh);
        self.dirty = true;
        a.after_ov(self.id, 1, move |o, a| {
            // (after the menu is redrawn)
            if let Some(sh) = o.shelf.as_ref().filter(|_| o.mode == Mode::Shelf) {
                a.animate(&sh.win, (0, sh.y, 255), if back { 150 } else { 220 }, None);
            }
        });
        self.ask_pictures(a);
    }

    /// The menu gets its own size back; the row waits unseen for when the capture is closed.
    pub(super) fn fold_shelf(&mut self, a: &mut App) {
        let Some(mut sh) = self.shelf.take() else { return };
        if let Some((h, y0, bg)) = sh.menu.take() {
            let bg = bg.unwrap_or_else(|| make_background(self.w, h, self.s));
            sh.bg = Some(std::mem::replace(&mut self.bg, bg)).filter(|_| sh.slow);
            (self.h, self.y0) = (h, y0);
            self.slide_menu(a);
            let w = sh.win.clone();
            a.animate(&sh.win, (0, sh.y, 0), 130, Some(Box::new(move |_| {
                w.pixels(1, 1, |_| ()); // (nothing to see: lets go of its memory)
            })));
            sh.moving = None;
        }
        self.shelf = Some(sh);
    }

    /// The whole menu closes.
    pub(super) fn close_shelf(&mut self, a: &mut App) {
        if let Some(sh) = self.shelf.take() {
            let w = sh.win.clone();
            a.animate(&w.clone(), (0, sh.y + self.px(44.0), 0), 150, Some(Box::new(move |_| w.destroy())));
        }
    }

    pub(in crate) fn drop_shelf(&mut self, a: &mut App) {
        self.fold_shelf(a);
        if let Some(sh) = self.shelf.take() {
            a.gallery.slim();
            let w = sh.win.clone();
            a.animate(&w.clone(), (0, sh.y + self.px(40.0), 0), 130, Some(Box::new(move |_| w.destroy())));
        }
    }

    /// A picture is ready, or there's a new capture.
    pub(super) fn shelf_changed(&mut self, a: &mut App) {
        let Some(sh) = &mut self.shelf else { return };
        let now = a.gallery.list();
        if now.len() != sh.all.len() || now.iter().zip(&sh.all).any(|(a, b)| !Arc::ptr_eq(a, b)) {
            let on = sh.list.get(sh.at).map(|c| c.path.clone());
            sh.all = now;
            sh.pick_kind();
            sh.at = on.and_then(|p| sh.find(&p)).unwrap_or(sh.at).min(sh.list.len().saturating_sub(1));
            sh.grown = vec![(sh.at, 1.0)];
            sh.to = sh.to.min(sh.most(self.w));
            sh.scroll = sh.scroll.min(sh.most(self.w));
            sh.drawn = false;
            sh.asked.clear();
            self.dirty = true;
            if sh.all.is_empty() {
                return self.enter_main(a, Pick::Default);
            }
            self.ask_pictures(a);
        }
        if let Some(sh) = &mut self.shelf {
            sh.fresh = true;
        }
    }

    /// Have the pictures read of what's in view, then of what's next to it; let go of the others.
    fn ask_pictures(&mut self, a: &App) {
        let Some(sh) = &mut self.shelf else { return };
        let (seen, near) = (sh.seen(self.w, 0), sh.seen(self.w, 1));
        let mut want: Vec<usize> = seen.clone().chain(near.clone()).chain(sh.seen(self.w, 8)).collect();
        let mut had = std::collections::HashSet::new();
        want.retain(|i| had.insert(*i));
        if want == sh.asked {
            return;
        }
        sh.let_go(&a.gallery, near.clone());
        let keep: std::collections::HashSet<&Path> = sh.list[near.clone()].iter().map(|c| c.path.as_path()).collect();
        sh.arts.retain(|p, _| keep.contains(p.as_path()));
        a.gallery.want(want.iter().map(|i| (sh.list[*i].clone(), near.contains(i))).collect());
        sh.asked = want;
    }

    /// Where the capture's card is on the screen, for the video to fly from or to.
    pub(super) fn shelf_spot(&self, p: &Path) -> Option<Rect> {
        let sh = self.shelf.as_ref()?;
        let (x, y, w, h) = sh.place(self.s, sh.find(p)?);
        Some((x as f32, (sh.y + y) as f32, w as f32, h as f32))
    }

    // -- drawing --------------------------------------------------------------------------------------
    /// The line over the row: how many there are, and which kind to show.
    pub(super) fn draw_shelf_head(&mut self, im: &mut Image) {
        let s = self.s;
        let Some(mut sh) = self.shelf.take() else { return };
        let (tf, base) = (font(Semibold, 28.0 * s), self.px(110.0) as f32);
        tf.draw(im, sh.margin as f32, base, "Your captures", fg(245), A::Ls);
        font(Regular, 18.0 * s).draw(im, sh.margin as f32 + tf.len("Your captures") + 18.0 * s, base, &sh.list.len().to_string(), fg(150), A::Ls);
        let mut x = self.w - sh.margin;
        for (i, t) in ["All", "Videos", "Pictures"].into_iter().enumerate().rev() {
            let (w, cy, r) = (self.pill_w("", t), self.px(94.0), self.px(23.0));
            x -= w;
            self.draw_pill(im, x, cy, "", t, sh.only == i, sh.pill_hot == Some(i), false, false);
            sh.pills[i] = (x, cy - r, x + w, cy + r);
            x -= self.px(10.0);
        }
        if sh.list.is_empty() {
            let t = if sh.only == 1 { "No videos yet" } else { "No pictures yet" };
            font(Regular, 18.0 * s).draw(im, sh.margin as f32, self.px(TOP + MID) as f32, t, fg(120), A::Lm);
        }
        self.shelf = Some(sh);
    }

    /// Only the part of the menu below the row, or above it, has changed.
    pub(super) fn redraw_shelf_menu(&mut self, a: &App) {
        let (full, low) = (self.h, self.shift());
        let mut im = self.bg.crop(0, low, self.w, full);
        self.h = im.h;
        self.hits.clear();
        self.draw_row(&mut im);
        let y = self.h - self.px(30.0);
        self.draw_status(a, &mut im, y);
        self.draw_hints(&mut im, y);
        self.h = full;
        self.hits.iter_mut().for_each(|b| (b.1, b.3) = (b.1 + low, b.3 + low));
        self.win.patch(&im, 0, low);
    }

    fn redraw_shelf_head(&mut self) {
        let mut im = self.bg.crop(0, 0, self.w, self.px(TOP + 14.0));
        self.draw_shelf_head(&mut im);
        self.win.patch(&im, 0, 0);
    }

    fn shelf_art(&mut self, sh: &mut Shelf, i: usize, big: bool) {
        let c = sh.list[i].clone();
        let look = {
            let i = c.info.lock().unwrap();
            (i.thumb.as_ref().map_or(0, |t| Arc::as_ptr(t) as usize), i.dur as i64)
        };
        let (w, h) = sh.size;
        if sh.arts.get(&c.path).is_none_or(|a| a.look != look) {
            let small = Pic::plain(w as usize, h as usize, premul(&self.capture_card(&c, w, h)));
            let name = match sh.arts.remove(&c.path) {
                Some(a) => a.name,
                None => {
                    let mut im = Image::new(w, self.px(28.0), [0; 4]);
                    let (name, when) = capture_name(&c);
                    let (nf, wf, when) = (font(Semibold, 17.0 * self.s), font(Regular, 16.0 * self.s), friendly_when(when));
                    let (pad, gap) = (4.0 * self.s, 12.0 * self.s);
                    let name = nf.ellipsize(&name, w as f32 - wf.len(&when) - 2.0 * pad - gap);
                    let y = im.h as f32 / 2.0;
                    nf.draw(&mut im, pad, y, &name, fg(245), A::Lm);
                    wf.draw(&mut im, pad + nf.len(&name) + gap, y, &when, fg(150), A::Lm);
                    premul(&im)
                }
            };
            sh.arts.insert(c.path.clone(), Art { look, small, name, big: None });
        }
        if big && sh.arts.get(&c.path).is_some_and(|a| a.big.is_none()) {
            let bw = w + sh.more;
            let bh = (bw as f32 * CH / CW).round() as i32;
            let p = Pic::plain(bw as usize, bh as usize, premul(&self.capture_card(&c, bw, bh)));
            if let Some(a) = sh.arts.get_mut(&c.path) {
                a.big = Some(p);
            }
        }
    }

    pub(super) fn paint_shelf(&mut self) {
        let Some(mut sh) = self.shelf.take() else { return };
        let (t0, s, w, h) = (Instant::now(), self.s, self.w, self.px(HIGH));
        sh.fresh = false;
        let seen = sh.seen(w, 0);
        for i in seen.clone() {
            let big = sh.grow(i) == 1.0 && sh.moving.is_none(); // (sharp once it stands still: until then the small one, drawn bigger)
            self.shelf_art(&mut sh, i, big);
        }
        for (i, a) in sh.list.iter().enumerate() {
            if sh.grow(i) == 0.0 {
                if let Some(a) = sh.arts.get_mut(&a.path) {
                    a.big = None;
                }
            }
        }
        if sh.arrows.is_empty() {
            sh.arrows = (0..4).map(|i| self.render_arrow(i % 2, i > 1)).map(|im| (im.w, premul(&im))).collect();
        }
        let away = self.fly.as_ref().filter(|f| !f.opening() && f.landed.is_none()).map(|f| f.path.clone());
        let o = self.px(4.0);
        if sh.ring.0 == 0 {
            let n = 2 * self.px(20.0) + 1;
            sh.ring = (n, premul(&rrect_raw(n, n, 16.0 * s, [0; 4], Some(acc(255)), line_w(s, 3.0).max(2.0))));
        }
        let shown = &sh;
        sh.win.pixels(w, h, |p| {
            p.fill(0);
            for i in seen {
                let (x, y, cw, ch) = shown.place(s, i);
                let Some(art) = shown.arts.get(&shown.list[i].path) else { continue };
                let g = shown.grow(i);
                if away.as_ref().is_none_or(|a| *a != shown.list[i].path) {
                    if g > 0.0 {
                        art.big.as_ref().unwrap_or(&art.small).draw_to(p, (w, h), (x, y), (cw, ch));
                    } else {
                        lay(p, w, h, &art.small.px, cw, (x, y), true);
                    }
                }
                if g > 0.0 {
                    lay_ring(p, (w, h), &shown.ring, (x - o, y - o, cw + 2 * o, ch + 2 * o), (g * 256.0) as u32);
                }
                lay(p, w, h, &art.name, shown.size.0, (x, y + ch + self.px(10.0)), true);
            }
            // it fades out where it goes on
            let wide = self.px(150.0).min(w / 4) as usize;
            let left = (shown.scroll / shown.pitch as f32 * 2.0).clamp(0.0, 1.0);
            let right = ((shown.most(w) - shown.scroll) / shown.pitch as f32 * 2.0).clamp(0.0, 1.0);
            let ks: Vec<(u32, u32)> = (0..wide).map(|x| { let k = 1.0 - x as f32 / wide as f32; (256 - (240.0 * k * left) as u32, 256 - (240.0 * k * right) as u32) }).collect();
            if left > 0.0 || right > 0.0 {
                for row in p.chunks_exact_mut(w as usize * 4) {
                    for (d, k) in row.chunks_exact_mut(4).zip(&ks) {
                        d.iter_mut().for_each(|v| *v = (*v as u32 * k.0 >> 8) as u8);
                    }
                    for (d, k) in row.rchunks_exact_mut(4).zip(&ks) {
                        d.iter_mut().for_each(|v| *v = (*v as u32 * k.1 >> 8) as u8);
                    }
                }
            }
            for i in (0..2).filter(|i| shown.arrow_on(w, *i)) {
                let (aw, px) = &shown.arrows[i + if shown.hot == Some(i) { 2 } else { 0 }];
                let (cx, cy) = shown.arrow_at(s, w, i);
                lay(p, w, h, px, *aw, (cx - aw / 2, cy - aw / 2), false);
            }
        });
        sh.win.show();
        let ms = t0.elapsed().as_secs_f32() * 1000.0;
        sh.cost = (sh.cost.0 + 1, sh.cost.1 + ms, sh.cost.2.max(ms));
        self.shelf = Some(sh);
    }

    // -- moving ----------------------------------------------------------------------------------------
    fn move_shelf(&mut self, a: &mut App) {
        if let Some(sh) = self.shelf.as_mut().filter(|sh| sh.moving.is_none()) {
            sh.moving = Some(FineTimer::new());
            sh.last = Instant::now() - Duration::from_millis(8);
            self.shelf_step(a);
        }
    }

    fn shelf_step(&mut self, a: &mut App) {
        let t = Instant::now();
        let on = if self.sel == NONE { 1.0 } else { 0.0 };
        let Some(sh) = self.shelf.as_mut().filter(|sh| self.mode == Mode::Shelf && sh.moving.is_some()) else { return };
        let dt = sh.last.elapsed().as_secs_f32().min(0.04);
        sh.last = t;
        let near = |v: &mut f32, to: f32, secs: f32, close: f32| {
            *v += (to - *v) * (1.0 - (-dt / secs).exp());
            if (to - *v).abs() < close {
                *v = to;
            }
            *v != to
        };
        let mut busy = near(&mut sh.scroll, sh.to, 0.06, 0.5);
        if sh.grow(sh.at) == 0.0 && on > 0.0 {
            sh.grown.push((sh.at, 0.0));
        }
        let at = sh.at;
        for g in &mut sh.grown {
            busy |= near(&mut g.1, if g.0 == at { on } else { 0.0 }, 0.04, 0.008);
        }
        sh.grown.retain(|g| g.1 > 0.0);
        if !busy {
            sh.moving = None;
        }
        self.paint_shelf();
        self.ask_pictures(a);
        if busy {
            a.next_step(self.id, t, 8.3, Overlay::shelf_step);
        }
    }

    fn shelf_pick(&mut self, a: &mut App, i: usize, show: bool) {
        let w = self.w;
        let Some(sh) = &mut self.shelf else { return };
        if i >= sh.list.len() {
            return;
        }
        sh.at = i;
        if show {
            sh.reveal(w, i);
        }
        if std::mem::replace(&mut self.sel, NONE) != NONE {
            self.dirty = true;
        }
        self.move_shelf(a);
    }

    /// Move the row along; the chosen card stays in view.
    fn shelf_scroll(&mut self, a: &mut App, by: f32) {
        let w = self.w;
        let Some(sh) = &mut self.shelf else { return };
        sh.to = (sh.to + by).clamp(0.0, sh.most(w));
        let first = (sh.to / sh.pitch as f32).ceil() as usize;
        let last = ((sh.to + (w - 2 * sh.margin - sh.size.0) as f32) / sh.pitch as f32).floor().max(0.0) as usize;
        sh.at = sh.at.clamp(first, last.max(first)).min(sh.list.len().saturating_sub(1));
        self.move_shelf(a);
    }

    fn shelf_page(&mut self, a: &mut App, dir: i32) {
        let Some(sh) = &self.shelf else { return };
        let n = ((self.w - 2 * sh.margin) / sh.pitch - 1).max(1);
        self.shelf_scroll(a, (dir * n * sh.pitch) as f32);
    }

    fn shelf_only(&mut self, a: &mut App, only: usize) {
        let Some(sh) = self.shelf.as_mut().filter(|sh| sh.only != only) else { return };
        let on = sh.list.get(sh.at).map(|c| c.path.clone());
        sh.only = only;
        sh.pick_kind();
        sh.at = on.and_then(|p| sh.find(&p)).unwrap_or(0);
        (sh.to, sh.grown) = (0.0, vec![(sh.at, 1.0)]);
        sh.reveal(self.w, sh.at);
        sh.scroll = sh.to;
        sh.asked.clear();
        a.stop_anim(&sh.win);
        sh.win.place(0, sh.y, 0.0);
        a.animate(&sh.win, (0, sh.y, 255), 180, None);
        if std::mem::replace(&mut self.sel, NONE) != NONE {
            self.dirty = true;
        }
        self.redraw_shelf_head();
        self.paint_shelf();
        self.ask_pictures(a);
    }

    fn shelf_open(&mut self, a: &mut App, delete: bool) {
        let Some(c) = self.shelf.as_ref().and_then(|sh| sh.list.get(sh.at)).cloned() else { return };
        self.enter_viewer(a, c);
        if delete {
            self.enter_confirm(a);
        }
    }

    // -- input -------------------------------------------------------------------------------------------
    pub(super) fn shelf_key(&mut self, a: &mut App, vk: u32) {
        let held = vk & win::HELD != 0;
        let k = (vk & !win::HELD) as VIRTUAL_KEY;
        self.rest = win::cursor_pos();
        let Some((at, n, only)) = self.shelf.as_ref().map(|sh| (sh.at, sh.list.len(), sh.only)) else { return };
        let step = match k {
            VK_LEFT | VK_A => -1,
            VK_RIGHT | VK_D => 1,
            _ => 0,
        };
        if self.sel == NONE && step != 0 {
            // (held down, it keeps going)
            return if let Some(i) = at.checked_add_signed(step) { self.shelf_pick(a, i, true) };
        }
        if held {
            return;
        }
        let back = unsafe { GetKeyState(VK_SHIFT as i32) } < 0;
        match k {
            VK_ESCAPE | VK_BACK => self.enter_main(a, Pick::More),
            VK_TAB => self.shelf_only(a, (only + if back { 2 } else { 1 }) % 3),
            VK_PRIOR => self.shelf_page(a, -1),
            VK_NEXT => self.shelf_page(a, 1),
            VK_HOME => self.shelf_pick(a, 0, true),
            VK_END => self.shelf_pick(a, n.saturating_sub(1), true),
            VK_DELETE if self.sel == NONE => self.shelf_open(a, true),
            VK_RETURN | VK_SPACE if self.sel == NONE => self.shelf_open(a, false),
            VK_RETURN | VK_SPACE => self.act(a, self.sel),
            VK_DOWN | VK_S if self.sel == NONE => {
                self.sel = 0;
                self.dirty = true;
                self.move_shelf(a);
            }
            VK_UP | VK_W if self.sel != NONE => self.shelf_pick(a, at, true),
            _ if step != 0 => {
                let n = self.items.len();
                self.sel = (self.sel + n).wrapping_add_signed(step) % n;
                self.dirty = true;
            }
            _ => {}
        }
    }

    /// The mouse, over the row (`row`) or the rest of the menu. False: the menu does what it always does.
    pub(super) fn shelf_event(&mut self, a: &mut App, row: bool, e: &Ev) -> bool {
        let (s, w) = (self.s, self.w);
        let Some(sh) = &mut self.shelf else { return row };
        match *e {
            Ev::Wheel(d) => {
                // a card for every notch
                sh.wheel += d;
                let by = -sh.wheel as f32 / 120.0 * sh.pitch as f32;
                sh.wheel = 0;
                self.shelf_scroll(a, by);
            }
            Ev::Move(x, y, _) if row => {
                let spot = sh.spot(s, w, x, y);
                let hot = if let Some(Spot::Arrow(i)) = spot { Some(i) } else { None };
                if hot != sh.hot {
                    sh.hot = hot;
                    sh.fresh = true;
                }
                let y = y + sh.win.y.get() - self.win.y.get();
                let at = sh.at;
                if let Some(Spot::Card(i)) = spot.filter(|_| !self.rests(x, y)) {
                    if i != at || self.sel != NONE {
                        self.shelf_pick(a, i, false);
                    }
                }
            }
            Ev::Leave if row => {
                if sh.hot.take().is_some() {
                    sh.fresh = true;
                }
            }
            Ev::Down(x, y) if row => {
                a.after_ov(self.id, 15, |o, _| o.refocus());
                match sh.spot(s, w, x, y) {
                    Some(Spot::Arrow(i)) => self.shelf_page(a, if i == 0 { -1 } else { 1 }),
                    Some(Spot::Card(i)) => {
                        sh.at = i;
                        self.shelf_open(a, false);
                    }
                    None => {}
                }
            }
            Ev::Move(x, y, _) => {
                let hot = sh.pills.iter().position(|b| in_box(*b, x, y));
                if hot != sh.pill_hot {
                    sh.pill_hot = hot;
                    self.redraw_shelf_head();
                }
                let was = self.sel;
                if let Some(i) = self.hits.iter().position(|b| in_box(*b, x, y)).filter(|i| *i != was) {
                    if !self.rests(x, y) {
                        self.sel = i;
                        self.dirty = true;
                        if was == NONE {
                            self.move_shelf(a);
                        }
                    }
                }
                return true;
            }
            Ev::Down(x, y) => {
                if let Some(i) = sh.pills.iter().position(|b| in_box(*b, x, y)) {
                    self.shelf_only(a, i);
                } else {
                    return false;
                }
            }
            _ => return row,
        }
        true
    }

    #[cfg(not(feature = "ship"))]
    pub(super) fn describe_shelf(&self) -> serde_json::Value {
        let Some(sh) = &self.shelf else { return serde_json::Value::Null };
        let cards: Vec<_> = sh.seen(self.w, 0).map(|i| { let b = sh.place(self.s, i); (i, b.0, b.1 + sh.y, b.2, b.3, sh.list[i].info.lock().unwrap().thumb.is_some()) }).collect();
        let arrows: Vec<_> = (0..2).map(|i| sh.arrow_on(self.w, i).then(|| { let c = sh.arrow_at(self.s, self.w, i); (c.0, c.1 + sh.y) })).collect();
        serde_json::json!({"win": sh.win.hwnd, "y": sh.y, "n": sh.list.len(), "all": sh.all.len(), "at": sh.at, "only": sh.only, "scroll": sh.scroll, "to": sh.to, "most": sh.most(self.w), "grown": sh.grown,
            "cards": cards, "arrows": arrows, "pills": sh.pills, "moving": sh.moving.is_some(), "cost": sh.cost, "arts": sh.arts.len(), "pictures": sh.all.iter().filter(|c| c.info.lock().unwrap().thumb.is_some()).count(),
            "path": sh.list.get(sh.at).map(|c| c.path.display().to_string()), "alpha": sh.win.alpha.get(), "slow": sh.slow, "buttons": self.sel != NONE})
    }
}
