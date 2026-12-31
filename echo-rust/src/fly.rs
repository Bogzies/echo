// Echo - Copyright (C) 2026 Echocapture and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! The video on its way between its small picture in the menu and the middle of the screen, and back.
//! Windows gets the pictures once and does the moving and stretching (stage.rs). Where it can't, every step is drawn
//! here and handed over in one piece.
use crate::img::{Image, Rgba};
use crate::stage::{Sheet, Stage};
use crate::win::{FineTimer, Layer, Win};
use std::path::PathBuf;
use std::time::Instant;

/// A solid picture (BGRA) with half, quarter… size copies, so it stays clean however small it's shown.
pub struct Pic {
    w: usize,
    h: usize,
    pub px: Vec<u8>,
    half: Option<Box<Pic>>,
}

impl Pic {
    pub fn new(w: usize, h: usize, px: Vec<u8>) -> Pic {
        let half = (w > 500 && h > 3).then(|| {
            let (w2, h2) = (w / 2, h / 2);
            let mut out = vec![0u8; w2 * h2 * 4];
            for (y, row) in out.chunks_exact_mut(w2 * 4).enumerate() {
                let (a, b) = (&px[2 * y * w * 4..][..w2 * 8], &px[(2 * y + 1) * w * 4..][..w2 * 8]);
                for ((o, a), b) in row.chunks_exact_mut(4).zip(a.chunks_exact(8)).zip(b.chunks_exact(8)) {
                    for i in 0..4 {
                        o[i] = ((a[i] as u16 + a[i + 4] as u16 + b[i] as u16 + b[i + 4] as u16 + 2) / 4) as u8;
                    }
                }
            }
            Box::new(Pic::new(w2, h2, out))
        });
        Pic { w, h, px, half }
    }

    /// One to be drawn at sizes close to its own.
    pub fn plain(w: usize, h: usize, px: Vec<u8>) -> Pic {
        Pic { w, h, px, half: None }
    }

    /// Put it in a picture of `ow` x `oh` at this place and size, over whatever is there.
    pub fn draw_to(&self, out: &mut [u8], (ow, oh): (i32, i32), (x, y): (i32, i32), (w, h): (i32, i32)) {
        let (a, b) = ((-x).clamp(0, w), (ow - x).clamp(0, w));
        if a >= b {
            return;
        }
        let from = Scaled::new(self, w as usize, h as usize);
        let (mut line, mut tmp) = (vec![0; w as usize * 4], vec![]);
        for r in (-y).max(0)..h.min(oh - y) {
            from.row(r as usize, &mut line, &mut tmp);
            let at = (((y + r) * ow + x + a) * 4) as usize;
            out[at..at + ((b - a) * 4) as usize].copy_from_slice(&line[(a * 4) as usize..(b * 4) as usize]);
        }
    }

    /// A picture of the video, without the small copies: it won't be drawn much smaller. It goes in memory that was
    /// used before: new memory for every picture costs as much as a third of the work.
    fn video_in(mut px: Vec<u8>, p: &crate::media::Picture, w: usize, h: usize, team: usize) -> Pic {
        px.resize(w * h * 4, 0);
        Pic::video_to(&mut px, p, w, h, team);
        Pic { w, h, px, half: None }
    }

    fn video_to(px: &mut [u8], p: &crate::media::Picture, w: usize, h: usize, team: usize) {
        let part = h.div_ceil(team).max(1);
        std::thread::scope(|s| {
            for (k, d) in px.chunks_mut(part * w * 4).enumerate() {
                s.spawn(move || {
                    let mut tmp = vec![];
                    for (y, d) in d.chunks_exact_mut(w * 4).enumerate() {
                        p.row(k * part + y, w, h, d, &mut tmp);
                    }
                });
            }
        });
    }

    /// (Windows has the picture: it isn't needed here.)
    fn none() -> Pic {
        Pic { w: 0, h: 0, px: vec![], half: None }
    }

    pub fn of(im: &Image) -> Pic {
        Pic::new(im.w as usize, im.h as usize, im.px.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 255]).collect())
    }

    fn for_width(&self, w: usize) -> &Pic {
        let mut p = self;
        while let Some(h) = p.half.as_ref().filter(|h| h.w >= w) {
            p = h;
        }
        p
    }
}

/// A picture about to be drawn at a certain size: where each column comes from.
struct Scaled<'a> {
    p: &'a Pic,
    h: usize,
    cols: Vec<(u32, u32)>, // where its two pixels begin, and how much of each (in 1/256ths: two halves of a number)
}

impl<'a> Scaled<'a> {
    fn new(p: &'a Pic, w: usize, h: usize) -> Scaled<'a> {
        let p = p.for_width(w);
        let cols = if p.w == w { vec![] } else {
            (0..w).map(|x| {
                let v = ((x as f32 + 0.5) * p.w as f32 / w as f32 - 0.5).clamp(0.0, (p.w - 1) as f32);
                let i = (v as usize).min(p.w.saturating_sub(2));
                {
                    let f = ((v - i as f32) * 256.0) as u32;
                    (i as u32 * 4, (256 - f) | f << 16)
                }
            }).collect()
        };
        Scaled { p, h, cols }
    }

    fn row(&self, y: usize, out: &mut [u8], tmp: &mut Vec<u8>) {
        let (p, n) = (self.p, self.p.w * 4);
        let v = ((y as f32 + 0.5) * p.h as f32 / self.h as f32 - 0.5).clamp(0.0, (p.h - 1) as f32);
        let (i, f) = (v as usize, (v.fract() * 256.0) as u32);
        let a = &p.px[i * n..(i + 1) * n];
        let src = if f == 0 || i + 1 >= p.h { a } else {
            tmp.resize(n, 0);
            between(a, &p.px[(i + 1) * n..(i + 2) * n], f as u16, tmp);
            tmp
        };
        if self.cols.is_empty() {
            return out.copy_from_slice(src);
        }
        stretch(src, &self.cols, out);
    }
}

/// `a` with `f` 256ths of `b` in it.
fn between(a: &[u8], b: &[u8], f: u16, out: &mut [u8]) {
    #[inline(always)]
    fn go(a: &[u8], b: &[u8], f: u16, out: &mut [u8]) {
        for ((o, a), b) in out.iter_mut().zip(a).zip(b) {
            *o = ((*a as u16 * (256 - f) + *b as u16 * f) >> 8) as u8;
        }
    }
    #[target_feature(enable = "avx2")]
    fn wide(a: &[u8], b: &[u8], f: u16, out: &mut [u8]) {
        go(a, b, f, out)
    }
    if std::arch::is_x86_feature_detected!("avx2") {
        // SAFETY: this processor has AVX2.
        unsafe { wide(a, b, f, out) }
    } else {
        go(a, b, f, out)
    }
}

/// Each pixel of `out` from two neighbours in `src`.
fn stretch(src: &[u8], cols: &[(u32, u32)], out: &mut [u8]) {
    let mut done = 0;
    if std::arch::is_x86_feature_detected!("avx2") {
        assert!(cols.iter().all(|c| c.0 as usize + 8 <= src.len()) && out.len() >= cols.len() * 4);
        // SAFETY: this processor has AVX2, and every place read or written was checked just above.
        unsafe { stretch_avx2(src, cols, out) };
        done = cols.len() / 4 * 4;
    }
    for (o, (at, f)) in out.chunks_exact_mut(4).zip(cols).skip(done) {
        let s = &src[*at as usize..*at as usize + 8];
        for i in 0..4 {
            o[i] = ((s[i] as u32 * (f & 0xFFFF) + s[i + 4] as u32 * (f >> 16)) >> 8) as u8;
        }
    }
}

/// Four pixels at a time; the last few (when it doesn't divide by four) are left.
///
/// # Safety
/// The processor has AVX2, 8 bytes can be read from each place in `cols`, and `out` holds 4 bytes for each of them.
#[target_feature(enable = "avx2")]
unsafe fn stretch_avx2(src: &[u8], cols: &[(u32, u32)], out: &mut [u8]) {
    use std::arch::x86_64::*;
    // the two pixels' blues side by side, then their greens…
    let pairs = _mm_setr_epi8(0, 4, 1, 5, 2, 6, 3, 7, 8, 12, 9, 13, 10, 14, 11, 15);
    let two = |a: (u32, u32), b: (u32, u32)| {
        // SAFETY: the caller promised 8 readable bytes at both places.
        let px = unsafe { _mm_unpacklo_epi64(_mm_loadl_epi64(src.as_ptr().add(a.0 as usize).cast()), _mm_loadl_epi64(src.as_ptr().add(b.0 as usize).cast())) };
        let k = _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(_mm_set1_epi32(a.1 as i32)), _mm_set1_epi32(b.1 as i32));
        _mm256_srli_epi32::<8>(_mm256_madd_epi16(_mm256_cvtepu8_epi16(_mm_shuffle_epi8(px, pairs)), k))
    };
    for (o, c) in out.chunks_exact_mut(16).zip(cols.chunks_exact(4)) {
        let v = _mm256_permute4x64_epi64::<0b11_01_10_00>(_mm256_packs_epi32(two(c[0], c[1]), two(c[2], c[3])));
        // SAFETY: `o` is 16 bytes long.
        unsafe { _mm_storeu_si128(o.as_mut_ptr().cast(), _mm_packus_epi16(_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v))) };
    }
}

fn mix(to: &mut [u8], from: &[u8], k: u32) {
    let k = k as u16;
    for (a, b) in to.iter_mut().zip(from) {
        *a = ((*a as u16 * (256 - k) + *b as u16 * k) >> 8) as u8;
    }
}

pub type Rect = (f32, f32, f32, f32);

/// The pictures Windows has, when it does the work.
struct Shown {
    stage: Stage,
    now: Vec<Sheet>, // with its half, quarter… size copies
    before: Vec<Sheet>,
    tile: Option<Sheet>,
    gone: Vec<Sheet>, // off the stage from the next step on
}

/// The one to show at this width: never one that has to be stretched, if there's a bigger one.
fn show_best(v: &[Sheet], (w, h): (f32, f32), alpha: f32) -> windows_core::Result<()> {
    let best = v.iter().rposition(|s| s.size().0 as f32 >= w).unwrap_or(0);
    v.iter().enumerate().try_for_each(|(i, s)| s.show((w, h), if i == best { alpha } else { 0.0 }))
}

impl Shown {
    fn new(win: &Win, edge: Rgba, now: &Pic, tile: Option<&Pic>) -> windows_core::Result<Shown> {
        let stage = Stage::new(win, [edge[2], edge[1], edge[0], 255])?;
        let now = Shown::sheets(&stage, None, now)?;
        let tile = tile.map(|t| stage.add(now.last().map(|n| (true, n)), t.w, t.h, |p| p.copy_from_slice(&t.px))).transpose()?;
        Ok(Shown { stage, now, before: vec![], tile, gone: vec![] })
    }

    fn sheets(stage: &Stage, by: Option<(bool, &Sheet)>, p: &Pic) -> windows_core::Result<Vec<Sheet>> {
        let (mut v, mut next) = (vec![], Some(p));
        while let Some(p) = next {
            v.push(stage.add(by, p.w, p.h, |d| d.copy_from_slice(&p.px))?);
            next = p.half.as_deref();
        }
        Ok(v)
    }

    fn take_away(&mut self, v: Vec<Sheet>) {
        v.iter().for_each(|s| self.stage.remove(s));
        self.gone.extend(v);
    }
}

pub struct Fly {
    shown: Option<Shown>, // (before `win`: it has to go first)
    pub win: Win,
    pub path: PathBuf,
    pub small: Rect,
    big: Rect,
    pad: (f32, f32),  // the frame around the video: small, big
    round: (f32, f32), // corners: small, big
    inner: f32,       // the video's own, inside the frame
    edge: Rgba,       // the frame's colour
    from: f32,        // 0: small, 1: big
    to: f32,
    start: Instant,
    secs: f32,
    tile: Option<Pic>, // its look in the menu
    now: Pic,
    before: Option<(Pic, Instant)>, // what `now` replaced a moment ago
    pub real: bool,   // `now` is the video itself, not its thumbnail
    pub landed: Option<Instant>,
    drawn: f32,
    filled: (usize, usize), // the size of the last one drawn
    pub steps: Vec<(f32, f32)>, // when each was drawn and how long that took, in ms
    _fine: FineTimer,
}

const BLEND: f32 = 0.12; // seconds from the thumbnail to the video itself

impl Fly {
    #[allow(clippy::too_many_arguments)]
    pub fn new(path: PathBuf, small: Rect, big: Rect, pad: f32, round: (f32, f32), edge: Rgba, tile: Pic, now: Pic, opening: bool) -> Fly {
        let at = if opening { 0.0 } else { 1.0 };
        let (win, shown) = Fly::stage(edge, &now, Some(&tile));
        let now = if shown.is_some() { Pic::none() } else { now };
        let mut f = Fly { shown, win, path, small, big, pad: (0.0, pad), round, inner: round.0, edge, from: at, to: at, start: Instant::now(), secs: 0.3, tile: Some(tile), now, before: None, real: !opening, landed: None, drawn: -1.0, filled: (0, 0), steps: vec![], _fine: FineTimer::new() };
        f.draw();
        f
    }

    /// Between the viewer's preview and Edit's: with its frame at both ends.
    pub fn morph(path: PathBuf, small: Rect, big: Rect, pad: f32, round: (f32, f32), edge: Rgba, (p, (w, h)): (&crate::media::Picture, (i32, i32)), opening: bool) -> Fly {
        let at = if opening { 0.0 } else { 1.0 };
        let now = Pic::video_in(vec![], p, w as usize, h as usize, 4);
        let (win, shown) = Fly::stage(edge, &now, None);
        let now = if shown.is_some() { Pic::none() } else { now };
        let mut f = Fly { shown, win, path, small, big, pad: (pad, pad), round: (round.1, round.1), inner: round.0, edge, from: at, to: 1.0 - at, start: Instant::now(), secs: 0.26, tile: None, now, before: None, real: true, landed: None, drawn: -1.0, filled: (0, 0), steps: vec![], _fine: FineTimer::new() };
        f.draw();
        f
    }

    fn stage(edge: Rgba, now: &Pic, tile: Option<&Pic>) -> (Win, Option<Shown>) {
        #[cfg(not(feature = "ship"))]
        if std::env::var_os("ECHO_NO_STAGE").is_some() {
            return (Layer::new(false, true), None);
        }
        let win = Layer::empty();
        match Shown::new(&win, edge, now, tile) {
            Ok(s) => (win, Some(s)),
            Err(e) => {
                crate::info!("Windows can't move the preview by itself: {e}");
                (Layer::new(false, true), None)
            }
        }
    }

    /// How often a step is worth it, in ms: they cost next to nothing when Windows does the work.
    pub fn pace(&self) -> f64 {
        if self.shown.is_some() { 4.0 } else { 8.3 }
    }

    /// The next picture of the video, on the way.
    pub fn next(&mut self, p: &crate::media::Picture, (w, h): (i32, i32)) {
        let (w, h) = (w as usize, h as usize);
        if let Some(s) = &mut self.shown {
            let fill = |d: &mut [u8]| Pic::video_to(d, p, w, h, 2);
            match s.now.first() {
                Some(n) if n.size() == (w, h) => n.fill(fill),
                n => {
                    if let Ok(new) = s.stage.add(n.map(|n| (true, n)), w, h, fill) {
                        let old = std::mem::replace(&mut s.now, vec![new]);
                        s.take_away(old);
                        self.drawn = -1.0;
                    }
                }
            }
            return;
        }
        self.now = Pic::video_in(std::mem::take(&mut self.now.px), p, w, h, 2);
        self.drawn = -1.0;
    }

    pub fn go(&mut self, to: f32, secs: f32) {
        (self.from, self.to, self.start, self.secs, self.landed) = (self.k(), to, Instant::now(), secs, None);
        self.steps.clear();
    }
    /// The first step: the clock starts now, not when the menu still had to be redrawn.
    pub fn begin(&mut self) {
        if self.steps.is_empty() {
            self.start = Instant::now();
        }
    }
    pub fn opening(&self) -> bool {
        self.to > 0.5
    }
    pub fn there(&self) -> bool {
        self.start.elapsed().as_secs_f32() >= self.secs
    }
    /// It has been waiting for the video long enough.
    pub fn late(&self) -> bool {
        self.start.elapsed().as_secs_f32() > self.secs + 1.2
    }
    pub fn settled(&self) -> bool {
        self.before.is_none()
    }
    fn k(&self) -> f32 {
        let t = (self.start.elapsed().as_secs_f32() / self.secs).min(1.0);
        self.from + (self.to - self.from) * (1.0 - (1.0 - t).powi(3)) // quick off, soft landing
    }

    /// The video's first picture is here: go on with that one.
    pub fn arrive(&mut self, mut p: Pic) {
        if let Some(s) = &mut self.shown {
            match Shown::sheets(&s.stage, s.now.first().map(|n| (false, n)), &p) {
                Ok(new) => {
                    let old = std::mem::replace(&mut s.now, new);
                    let older = std::mem::replace(&mut s.before, old);
                    s.take_away(older);
                }
                Err(e) => crate::info!("the video's picture didn't make it: {e}"),
            }
            p = Pic::none();
        }
        self.before = Some((std::mem::replace(&mut self.now, p), Instant::now()));
        self.real = true;
    }

    /// A step when Windows does the work: only where everything goes.
    fn move_on(&mut self, k: f32) -> windows_core::Result<()> {
        let Some(s) = &mut self.shown else { return Ok(()) };
        let l = |a: f32, b: f32| a + (b - a) * k;
        let (a, b) = (self.small, self.big);
        let (x, y, w, h) = (l(a.0, b.0), l(a.1, b.1), l(a.2, b.2), l(a.3, b.3));
        let (left, top) = (a.0.min(b.0).floor() as i32, a.1.min(b.1).floor() as i32);
        let (right, foot) = ((a.0 + a.2).max(b.0 + b.2).ceil() as i32, (a.1 + a.3).max(b.1 + b.3).ceil() as i32);
        self.win.cover((left, top, right - left, foot - top));
        let pad = l(self.pad.0, self.pad.1);
        let inner = (w - 2.0 * pad, h - 2.0 * pad);
        s.stage.place((x - left as f32, y - top as f32, w, h), l(self.round.0, self.round.1), pad, if pad > 0.0 { self.inner } else { 0.0 })?;
        show_best(&s.now, inner, 1.0)?;
        if let Some((_, since)) = &self.before {
            let t = (since.elapsed().as_secs_f32() / BLEND).min(1.0);
            show_best(&s.before, inner, 1.0 - t)?;
            if t >= 1.0 {
                self.before = None;
                let old = std::mem::take(&mut s.before);
                s.take_away(old);
            }
        }
        if let Some(t) = &s.tile {
            t.show(inner, (1.0 - k / 0.5).clamp(0.0, 1.0))?;
        }
        s.stage.commit()?;
        s.gone.clear();
        Ok(())
    }

    pub fn draw(&mut self) {
        let k = self.k();
        if k == self.drawn && self.before.is_none() {
            return;
        }
        let t0 = Instant::now();
        self.drawn = k;
        if self.shown.is_some() {
            if let Err(e) = self.move_on(k) {
                crate::info!("a step of the preview went wrong: {e}");
            }
            self.steps.push((self.start.elapsed().as_secs_f32() * 1000.0, t0.elapsed().as_secs_f32() * 1000.0));
            return;
        }
        let l = |a: f32, b: f32| a + (b - a) * k;
        let (x, y) = (l(self.small.0, self.big.0), l(self.small.1, self.big.1));
        let (w, h) = (l(self.small.2, self.big.2).round() as usize, l(self.small.3, self.big.3).round() as usize);
        let pad = l(self.pad.0, self.pad.1).round() as usize;
        let (iw, ih) = (w - 2 * pad, h - 2 * pad);
        let (r_out, r_in) = (l(self.round.0, self.round.1), self.inner);
        let blend = self.before.as_ref().map(|b| (b.1.elapsed().as_secs_f32() / BLEND).min(1.0));
        let old = self.before.as_ref().zip(blend).filter(|b| b.1 < 1.0).map(|(b, t)| (Scaled::new(&b.0, iw, ih), ((1.0 - t) * 256.0) as u32));
        let tile_k = (1.0 - k / 0.5).clamp(0.0, 1.0);
        let tile = self.tile.as_ref().filter(|_| tile_k > 0.0).map(|t| (Scaled::new(t, iw, ih), (tile_k * 256.0) as u32));
        let now = Scaled::new(&self.now, iw, ih);
        let edge = [self.edge[2], self.edge[1], self.edge[0], 255];
        // how much of a pixel is inside a rounded corner
        let inside = |x: usize, y: usize, w: usize, h: usize, r: f32| {
            let near = |v: usize, n: usize| (r - (v.min(n - 1 - v) as f32 + 0.5)).max(0.0);
            let (dx, dy) = (near(x, w), near(y, h));
            if dx == 0.0 || dy == 0.0 { 256 } else { ((r - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0) * 256.0) as u32 }
        };
        let draw_row = |y: usize, d: &mut [u8], tmp: &mut Vec<u8>, line: &mut Vec<u8>| {
            if y < pad || y >= pad + ih {
                d.chunks_exact_mut(4).for_each(|p| p.copy_from_slice(&edge));
            } else {
                let iy = y - pad;
                d[..pad * 4].chunks_exact_mut(4).for_each(|p| p.copy_from_slice(&edge));
                d[(pad + iw) * 4..].chunks_exact_mut(4).for_each(|p| p.copy_from_slice(&edge));
                let v = &mut d[pad * 4..(pad + iw) * 4];
                now.row(iy, v, tmp);
                line.resize(iw * 4, 0);
                for (s, k) in old.iter().chain(&tile) {
                    s.row(iy, line, tmp);
                    mix(v, line, *k);
                }
                if pad > 0 && (iy as f32) < r_in || iy as f32 >= ih as f32 - r_in {
                    let n = (r_in as usize + 1).min(iw / 2);
                    for x in (0..n).chain(iw - n..iw) {
                        let c = if pad > 0 { inside(x, iy, iw, ih, r_in) } else { 256 };
                        mix(&mut v[x * 4..x * 4 + 4], &edge, 256 - c);
                    }
                }
            }
            if (y as f32) < r_out || y as f32 >= h as f32 - r_out {
                let n = (r_out as usize + 1).min(w / 2);
                for x in (0..n).chain(w - n..w) {
                    let c = inside(x, y, w, h, r_out);
                    d[x * 4..x * 4 + 4].iter_mut().for_each(|v| *v = ((*v as u32 * c) >> 8) as u8);
                }
            }
        };
        let (mw, mh) = (self.big.2.max(self.small.2).ceil() as i32 + 1, self.big.3.max(self.small.3).ceil() as i32 + 1);
        let stride = mw as usize * 4;
        // more than three hardly finish sooner and cost more, except at the start: nothing may hold up the video there
        let most = if self.steps.len() < 3 { 6 } else { 3 };
        // The window keeps one size, with nothing in the rest of it: a window that changes size gets new memory from
        // Windows every time, which costs as much as drawing it.
        let old = std::mem::replace(&mut self.filled, (w, h));
        self.win.pixels(mw, mh, |p| {
            for (y, d) in p.chunks_exact_mut(stride).enumerate().take(old.1) {
                let from = if y < h { w } else { 0 };
                if from < old.0 {
                    d[from * 4..old.0 * 4].fill(0);
                }
            }
            let team = std::thread::available_parallelism().map(|n| n.get() / 2).unwrap_or(2).clamp(1, most);
            let team = if h < 300 { 1 } else { team };
            let each = h.div_ceil(team);
            std::thread::scope(|s| {
                for (i, part) in p[..h * stride].chunks_mut(each * stride).enumerate() {
                    let draw_row = &draw_row;
                    let mut work = move || {
                        let (mut tmp, mut line) = (vec![], vec![]);
                        for (j, d) in part.chunks_exact_mut(stride).enumerate() {
                            draw_row(i * each + j, &mut d[..w * 4], &mut tmp, &mut line);
                        }
                    };
                    if i + 1 == h.div_ceil(each) { work() } else { s.spawn(work); }
                }
            });
        });
        (self.win.x.set(x.round() as i32), self.win.y.set(y.round() as i32), self.win.alpha.set(255.0));
        self.win.show_changed((0, 0, w.max(old.0) as i32, h.max(old.1) as i32));
        if blend.is_some_and(|b| b >= 1.0) {
            self.before = None;
        }
        self.steps.push((self.start.elapsed().as_secs_f32() * 1000.0, t0.elapsed().as_secs_f32() * 1000.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{Colors, Picture};

    /// Processor seconds used so far by this program.
    fn used() -> f64 {
        use windows_sys::Win32::{Foundation::FILETIME, System::Threading::*};
        let mut t = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
        let [a, b, c, d] = &mut t;
        unsafe { GetProcessTimes(GetCurrentProcess(), a, b, c, d) };
        [t[2], t[3]].iter().map(|t| ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) as f64 / 1e7).sum()
    }

    fn frame(w: usize, h: usize) -> Picture {
        let mut n = 7u32;
        let data = (0..w * h * 3 / 2).map(|i| { n = n.wrapping_mul(1664525).wrapping_add(1013904223); (60 + (i % w) * 100 / w) as u8 + (n >> 28) as u8 }).collect();
        Picture { data, colors: Colors::Bt709 }
    }

    #[test]
    fn the_fast_way_draws_the_same() {
        let mut n = 3u32;
        let mut dice = || { n = n.wrapping_mul(1664525).wrapping_add(1013904223); n >> 24 };
        for (w, h, to) in [(97usize, 5usize, 64usize), (64, 4, 97), (500, 3, 499), (2, 2, 7), (33, 6, 3)] {
            let px: Vec<u8> = (0..w * h * 4).map(|_| dice() as u8).collect();
            let p = Pic { w, h, px: px.clone(), half: None };
            let s = Scaled::new(&p, to, 9);
            let (mut out, mut tmp) = (vec![0; to * 4], vec![]);
            for y in 0..9 {
                s.row(y, &mut out, &mut tmp);
                let v = ((y as f32 + 0.5) * h as f32 / 9.0 - 0.5).clamp(0.0, (h - 1) as f32);
                let (i, f) = (v as usize, (v.fract() * 256.0) as u32);
                let up = |x: usize| if f == 0 || i + 1 >= h { px[i * w * 4 + x] as u32 } else { (px[i * w * 4 + x] as u32 * (256 - f) + px[(i + 1) * w * 4 + x] as u32 * f) >> 8 };
                for x in 0..to {
                    let v = ((x as f32 + 0.5) * w as f32 / to as f32 - 0.5).clamp(0.0, (w - 1) as f32);
                    let i = (v as usize).min(w - 2);
                    let f = ((v - i as f32) * 256.0) as u32;
                    for c in 0..4 {
                        assert_eq!(out[x * 4 + c] as u32, (up(i * 4 + c) * (256 - f) + up(i * 4 + 4 + c) * f) >> 8, "{w}x{h} to {to}: {x} {y} {c}");
                    }
                }
            }
        }
    }

    /// What each part of the way into Edit costs: processor time and waiting time for one step.
    #[test]
    #[ignore]
    fn way_into_edit() {
        crate::win::register_class();
        unsafe { windows_sys::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE) };
        let (w, h) = (2496usize, 1404usize);
        let p = frame(w, h);
        let lap = |what: &str, n: usize, f: &mut dyn FnMut(usize)| {
            let (c, t) = (used(), Instant::now());
            (0..n).for_each(&mut *f);
            println!("{what:34} processor {:5.2} ms, takes {:5.2} ms", (used() - c) * 1000.0 / n as f64, t.elapsed().as_secs_f64() * 1000.0 / n as f64);
        };
        lap("the video's picture ready to draw", 150, &mut |_| { std::hint::black_box(Pic::video_in(vec![], &p, w, h, 4)); });
        let (big, small) = ((600.0, 60.0, 2636.0, 1544.0), (630.0, 30.0, 2536.0, 1444.0));
        let mut f = Fly::morph("x".into(), small, big, 20.0, (18.0, 30.0), [20, 20, 24, 255], (&p, (w as i32, h as i32)), false);
        lap("one step, all of it", 150, &mut |i| {
            (f.secs, f.start) = (1000.0, Instant::now() - std::time::Duration::from_millis(1500 * i as u64));
            f.draw();
        });
        if f.shown.is_some() {
            return lap("a new picture of the video", 150, &mut |_| f.next(&p, (w as i32, h as i32)));
        }
        lap("  of that: handing it to Windows", 150, &mut |i| f.win.show_changed((0, 0, 2560 + i as i32 % 50, 1460)));
        f.win.destroy();
    }
}
