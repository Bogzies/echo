// Echo - Copyright (C) 2026 Echocapture and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Pictures (RGBA, straight alpha) and everything that draws on them.
use std::f32::consts::PI;

pub type Rgba = [u8; 4];
pub type Rgb = [u8; 3];

#[derive(Clone)]
pub struct Image {
    pub w: i32,
    pub h: i32,
    pub px: Vec<u8>,
}

#[inline]
fn div255(a: u32) -> u32 {
    ((a >> 8) + a) >> 8
}

/// Lay one pixel over another (the usual "over", straight alpha).
#[inline]
pub fn over(dst: &mut [u8], s: Rgba) {
    let sa = s[3] as u32;
    if sa == 0 {
        return;
    }
    if sa == 255 {
        dst.copy_from_slice(&s);
        return;
    }
    let blend = dst[3] as u32 * (255 - sa);
    let outa = sa * 255 + blend;
    let c1 = sa * 255 * 255 * 128 / outa;
    let c2 = 255 * 128 - c1;
    for i in 0..3 {
        let t = s[i] as u32 * c1 + dst[i] as u32 * c2;
        dst[i] = (div255(t + (0x80 << 7)) >> 7) as u8;
    }
    dst[3] = div255(outa + 0x80) as u8;
}

pub fn mul_a(c: Rgba, k: f32) -> Rgba {
    [c[0], c[1], c[2], (c[3] as f32 * k + 0.5) as u8]
}

#[derive(Clone, Copy, PartialEq)]
pub enum Filter {
    Bilinear,
    Lanczos,
}

/// Straight RGBA to premultiplied BGRA.
pub fn premul_bgra(px: &[u8], out: &mut [u8]) {
    for (o, p) in out.chunks_exact_mut(4).zip(px.chunks_exact(4)) {
        let a = p[3] as u32;
        if a == 255 {
            o.copy_from_slice(&[p[2], p[1], p[0], 255]);
        } else if a == 0 {
            o.copy_from_slice(&[0; 4]);
        } else {
            let m = |v: u8| div255(v as u32 * a + 0x80) as u8;
            o.copy_from_slice(&[m(p[2]), m(p[1]), m(p[0]), p[3]]);
        }
    }
}

impl Image {
    pub fn new(w: i32, h: i32, c: Rgba) -> Image {
        let (w, h) = (w.max(1), h.max(1));
        let mut px = vec![0u8; (w * h * 4) as usize];
        if c != [0; 4] {
            for p in px.chunks_exact_mut(4) {
                p.copy_from_slice(&c);
            }
        }
        Image { w, h, px }
    }

    #[inline]
    fn at(&self, x: i32, y: i32) -> usize {
        ((y * self.w + x) * 4) as usize
    }

    pub fn get(&self, x: i32, y: i32) -> Rgba {
        let i = self.at(x, y);
        [self.px[i], self.px[i + 1], self.px[i + 2], self.px[i + 3]]
    }

    #[inline]
    pub fn blend(&mut self, x: i32, y: i32, c: Rgba) {
        if x >= 0 && y >= 0 && x < self.w && y < self.h {
            let i = self.at(x, y);
            over(&mut self.px[i..i + 4], c);
        }
    }

    /// Lay `im` over this picture at x, y; parts hanging over the edge are cut off.
    pub fn paste(&mut self, im: &Image, x: i32, y: i32) {
        self.paste_faded(im, x, y, 255);
    }

    pub fn paste_faded(&mut self, im: &Image, x: i32, y: i32, alpha: u32) {
        let (sx, sy) = ((-x).max(0), (-y).max(0));
        let w = (im.w - sx).min(self.w - x.max(0));
        let h = (im.h - sy).min(self.h - y.max(0));
        if w <= 0 || h <= 0 {
            return;
        }
        for r in 0..h {
            let s = im.at(sx, sy + r);
            let d = self.at(x.max(0), y.max(0) + r);
            let n = (w * 4) as usize;
            let src = &im.px[s..s + n];
            let dst = &mut self.px[d..d + n];
            for (dp, sp) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                if alpha >= 255 && (dp[3] == 0 || sp[3] == 255) && sp[3] != 0 {
                    dp.copy_from_slice(sp); // (nothing under it, or nothing to see through)
                } else if sp[3] != 0 {
                    let a = if alpha >= 255 { sp[3] } else { (sp[3] as u32 * alpha / 255) as u8 };
                    over(dp, [sp[0], sp[1], sp[2], a]);
                }
            }
        }
    }

    /// Made bigger by repeating its middle column and row; the edges stay as they are.
    pub fn pulled(self, w: i32, h: i32) -> Image {
        if (w, h) == (self.w, self.h) {
            return self;
        }
        let mut out = Image::new(w, h, [0; 4]);
        let (mx, my) = (self.w / 2, self.h / 2);
        let (more_x, more_y) = ((w - self.w) as usize, h - self.h);
        for y in 0..h {
            let from = if y < my { y } else if y < my + more_y { my } else { y - more_y };
            let s = &self.px[self.at(0, from)..][..self.w as usize * 4];
            let o = out.at(0, y);
            let d = &mut out.px[o..o + w as usize * 4];
            let m = mx as usize * 4;
            d[..m].copy_from_slice(&s[..m]);
            d[m..m + more_x * 4].chunks_exact_mut(4).for_each(|p| p.copy_from_slice(&s[m..m + 4]));
            d[m + more_x * 4..].copy_from_slice(&s[m..]);
        }
        out
    }

    pub fn rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: Rgba) {
        // (both ends included, like Pillow)
        for y in y0.max(0)..=y1.min(self.h - 1) {
            for x in x0.max(0)..=x1.min(self.w - 1) {
                let i = self.at(x, y);
                over(&mut self.px[i..i + 4], c);
            }
        }
    }

    /// Multiply the see-throughness by another picture's.
    pub fn mask_by(&mut self, m: &Image) {
        for (p, q) in self.px.chunks_exact_mut(4).zip(m.px.chunks_exact(4)) {
            p[3] = div255(p[3] as u32 * q[3] as u32 + 0x80) as u8;
        }
    }

    pub fn crop(&self, x0: i32, y0: i32, x1: i32, y1: i32) -> Image {
        let mut out = Image::new(x1 - x0, y1 - y0, [0; 4]);
        for y in y0.max(0)..y1.min(self.h) {
            let (a, b) = (x0.max(0), x1.min(self.w));
            if b > a {
                let s = self.at(a, y);
                let d = out.at(a - x0, y - y0);
                let n = ((b - a) * 4) as usize;
                out.px[d..d + n].copy_from_slice(&self.px[s..s + n]);
            }
        }
        out
    }

    /// Average whole blocks of n x n pixels into one (quick shrinking).
    pub fn reduce(&self, n: i32) -> Image {
        if n <= 1 {
            return self.clone();
        }
        let (w, h) = ((self.w + n - 1) / n, (self.h + n - 1) / n);
        let mut out = Image::new(w, h, [0; 4]);
        let mut sums = vec![[0u32; 5]; w as usize];
        for y in 0..h {
            sums.iter_mut().for_each(|s| *s = [0; 5]);
            for yy in y * n..((y + 1) * n).min(self.h) {
                let row = &self.px[self.at(0, yy)..self.at(0, yy) + (self.w * 4) as usize];
                for (block, s) in row.chunks((n * 4) as usize).zip(sums.iter_mut()) {
                    for p in block.chunks_exact(4) {
                        s[0] += p[0] as u32;
                        s[1] += p[1] as u32;
                        s[2] += p[2] as u32;
                        s[3] += p[3] as u32;
                        s[4] += 1;
                    }
                }
            }
            let o = out.at(0, y);
            for (x, s) in sums.iter().enumerate() {
                for k in 0..4 {
                    out.px[o + x * 4 + k] = ((s[k] + s[4] / 2) / s[4].max(1)) as u8;
                }
            }
        }
        out
    }

    pub fn resize(&self, w: i32, h: i32, f: Filter) -> Image {
        let (w, h) = (w.max(1), h.max(1));
        if (w, h) == (self.w, self.h) {
            return self.clone();
        }
        let kx = kernel(self.w, w, f);
        let ky = kernel(self.h, h, f);
        // premultiplied while resizing, so see-through edges don't pick up colour
        let opaque = self.px.chunks_exact(4).all(|p| p[3] == 255);
        let (y_from, y_to) = (ky.iter().map(|k| k.0).min().unwrap(), ky.iter().map(|k| k.0 + k.1.len()).max().unwrap());
        let wide = w as usize * 4;
        let mut mid = vec![0f32; wide * (y_to - y_from)];
        let team = if self.w as usize * (y_to - y_from) < 400_000 { 1 } else { std::thread::available_parallelism().map(|n| n.get() / 2).unwrap_or(1).clamp(1, 8) };
        let part = (y_to - y_from).div_ceil(team).max(1);
        std::thread::scope(|sc| {
            for (n, part_mid) in mid.chunks_mut(part * wide).enumerate() {
                let kx = &kx;
                let mut work = move || {
                    let mut line = vec![0f32; self.w as usize * 4];
                    for (j, to) in part_mid.chunks_exact_mut(wide).enumerate() {
                        let y = y_from + n * part + j;
                        let row = &self.px[self.at(0, y as i32)..self.at(0, y as i32) + (self.w * 4) as usize];
                        for (p, l) in row.chunks_exact(4).zip(line.chunks_exact_mut(4)) {
                            let a = if opaque { 1.0 } else { p[3] as f32 / 255.0 };
                            l[0] = p[0] as f32 * a;
                            l[1] = p[1] as f32 * a;
                            l[2] = p[2] as f32 * a;
                            l[3] = p[3] as f32;
                        }
                        for (to, (from, ws)) in to.chunks_exact_mut(4).zip(kx) {
                            let mut t = [0f32; 4];
                            for (q, wt) in line[from * 4..].chunks_exact(4).zip(ws) {
                                for k in 0..4 {
                                    t[k] += q[k] * wt;
                                }
                            }
                            to.copy_from_slice(&t);
                        }
                    }
                };
                if team == 1 { work() } else { sc.spawn(work); }
            }
        });
        let mut out = Image::new(w, h, [0; 4]);
        let part = (h as usize).div_ceil(team).max(1);
        std::thread::scope(|sc| {
            for (rows, ky) in out.px.chunks_mut(part * wide).zip(ky.chunks(part)) {
                let mid = &mid;
                let mut work = move || {
                    let mut acc = vec![0f32; wide];
                    for (row, (from, ws)) in rows.chunks_exact_mut(wide).zip(ky) {
                        acc.iter_mut().for_each(|v| *v = 0.0);
                        for (j, wt) in ws.iter().enumerate() {
                            let o = (from + j - y_from) * wide;
                            for (a, v) in acc.iter_mut().zip(&mid[o..o + wide]) {
                                *a += v * wt;
                            }
                        }
                        for (p, a) in row.chunks_exact_mut(4).zip(acc.chunks_exact(4)) {
                            let al = a[3].clamp(0.0, 255.0);
                            let k = if opaque || al < 0.5 { 1.0 } else { 255.0 / al };
                            for i in 0..3 {
                                p[i] = (a[i] * k + 0.5).clamp(0.0, 255.0) as u8;
                            }
                            p[3] = (al + 0.5) as u8;
                        }
                    }
                };
                if team == 1 { work() } else { sc.spawn(work); }
            }
        });
        out
    }

    /// Shrink or enlarge to fill w x h exactly, cutting off what doesn't fit (centred).
    pub fn fit(&self, w: i32, h: i32) -> Image {
        let (sw, sh) = (self.w as f32, self.h as f32);
        let want = w as f32 / h as f32;
        let (cw, ch) = if sw / sh > want { (sh * want, sh) } else { (sw, sw / want) };
        let (x, y) = (((sw - cw) / 2.0).round() as i32, ((sh - ch) / 2.0).round() as i32);
        let c = self.crop(x, y, x + (cw.round() as i32).max(1), y + (ch.round() as i32).max(1));
        c.resize(w, h, Filter::Lanczos)
    }

    /// Fit inside w x h, keeping the shape.
    pub fn contain(&self, w: i32, h: i32, enlarge: bool) -> Image {
        let k = (w as f32 / self.w as f32).min(h as f32 / self.h as f32);
        if k >= 1.0 && !enlarge {
            return self.clone();
        }
        let (nw, nh) = ((self.w as f32 * k).round() as i32, (self.h as f32 * k).round() as i32);
        let n = ((1.0 / k) / 3.0) as i32;
        if n > 1 { self.reduce(n).resize(nw, nh, Filter::Lanczos) } else { self.resize(nw, nh, Filter::Lanczos) }
    }

    /// A small copy `w` wide (for thumbnails).
    pub fn thumb(&self, w: i32) -> Image {
        let h = ((w as f32 * self.h as f32 / self.w as f32).round() as i32).max(1);
        let n = self.w / w / 3;
        if n > 1 { self.reduce(n).resize(w, h, Filter::Bilinear) } else { self.resize(w, h, Filter::Bilinear) }
    }

    /// Premultiplied BGRA into `out` (what see-through windows want).
    pub fn premul_bgra(&self, out: &mut [u8]) {
        premul_bgra(&self.px, out);
    }

    pub fn blur_alpha(&mut self, sigma: f32) {
        let mut a: Vec<f32> = self.px.chunks_exact(4).map(|p| p[3] as f32).collect();
        blur(&mut a, self.w as usize, self.h as usize, sigma);
        for (p, v) in self.px.chunks_exact_mut(4).zip(a) {
            p[3] = (v + 0.5).clamp(0.0, 255.0) as u8;
        }
    }

    // -- smooth shapes ------------------------------------------------------
    pub fn ellipse(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, c: Rgba) {
        let (cx, cy, rx, ry) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0, (x1 - x0) / 2.0, (y1 - y0) / 2.0);
        for y in y0.floor() as i32 - 1..=y1.ceil() as i32 + 1 {
            for x in x0.floor() as i32 - 1..=x1.ceil() as i32 + 1 {
                let (dx, dy) = ((x as f32 + 0.5 - cx) / rx, (y as f32 + 0.5 - cy) / ry);
                let d = ((dx * dx + dy * dy).sqrt() - 1.0) * rx.min(ry);
                let k = (0.5 - d).clamp(0.0, 1.0);
                if k > 0.0 {
                    self.blend(x, y, mul_a(c, k));
                }
            }
        }
    }

    /// Part of a ring from angle a0 to a1 (radians, clockwise from the right), `width` thick, inside radius r.
    pub fn ring(&mut self, cx: f32, cy: f32, r: f32, width: f32, a0: f32, a1: f32, c: Rgba) {
        let mid = r - width / 2.0;
        let full = a1 - a0 >= 2.0 * PI - 1e-4;
        let e = r.ceil() as i32 + 2;
        for y in cy as i32 - e..=cy as i32 + e {
            for x in cx as i32 - e..=cx as i32 + e {
                let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
                let mut d = ((dx * dx + dy * dy).sqrt() - mid).abs() - width / 2.0;
                if !full {
                    let t = (dy.atan2(dx) - a0).rem_euclid(2.0 * PI);
                    if t > a1 - a0 {
                        // past the ends: round caps
                        let cap = |a: f32| ((dx - mid * a.cos()).powi(2) + (dy - mid * a.sin()).powi(2)).sqrt() - width / 2.0;
                        d = cap(a0).min(cap(a1));
                    }
                }
                let k = (0.5 - d).clamp(0.0, 1.0);
                if k > 0.0 {
                    self.blend(x, y, mul_a(c, k));
                }
            }
        }
    }
}

fn kernel(src: i32, dst: i32, f: Filter) -> Vec<(usize, Vec<f32>)> {
    let scale = src as f64 / dst as f64;
    let fs = scale.max(1.0);
    let support = fs * if f == Filter::Lanczos { 3.0 } else { 1.0 };
    let sinc = |x: f64| if x == 0.0 { 1.0 } else { (x * std::f64::consts::PI).sin() / (x * std::f64::consts::PI) };
    (0..dst)
        .map(|i| {
            let c = (i as f64 + 0.5) * scale;
            let a = ((c - support + 0.5) as i64).max(0) as usize;
            let b = ((c + support + 0.5) as i64).min(src as i64) as usize;
            let mut ws: Vec<f64> = (a..b)
                .map(|x| {
                    let t = (x as f64 - c + 0.5) / fs;
                    match f {
                        Filter::Bilinear => (1.0 - t.abs()).max(0.0),
                        Filter::Lanczos => if t.abs() < 3.0 { sinc(t) * sinc(t / 3.0) } else { 0.0 },
                    }
                })
                .collect();
            let sum: f64 = ws.iter().sum();
            if sum != 0.0 {
                ws.iter_mut().for_each(|w| *w /= sum);
            }
            (a, ws.into_iter().map(|w| w as f32).collect())
        })
        .collect()
}

/// Gaussian blur as three box blurs (with a fractional radius), the way Pillow does it.
fn blur(a: &mut [f32], w: usize, h: usize, sigma: f32) {
    let s2 = sigma * sigma / 3.0;
    let l = (((12.0 * s2 + 1.0).sqrt() - 1.0) / 2.0).floor();
    let frac = (2.0 * l + 1.0) * (l * (l + 1.0) - 3.0 * s2) / (6.0 * (s2 - (l + 1.0) * (l + 1.0)));
    let r = l + frac;
    let mut line = vec![0f32; w.max(h)];
    let mut tmp = vec![0f32; w.max(h)];
    for y in 0..h {
        line[..w].copy_from_slice(&a[y * w..(y + 1) * w]);
        for _ in 0..3 {
            box1(&line[..w], &mut tmp[..w], r);
            line[..w].copy_from_slice(&tmp[..w]);
        }
        a[y * w..(y + 1) * w].copy_from_slice(&line[..w]);
    }
    for x in 0..w {
        for y in 0..h {
            line[y] = a[y * w + x];
        }
        for _ in 0..3 {
            box1(&line[..h], &mut tmp[..h], r);
            line[..h].copy_from_slice(&tmp[..h]);
        }
        for y in 0..h {
            a[y * w + x] = line[y];
        }
    }
}

fn box1(src: &[f32], out: &mut [f32], r: f32) {
    let n = src.len() as isize;
    let ri = r as isize;
    let edge = r - ri as f32;
    let k = 1.0 / (2.0 * r + 1.0);
    let g = |i: isize| src[i.clamp(0, n - 1) as usize];
    let mut sum: f32 = (-ri..=ri).map(g).sum();
    for i in 0..n {
        out[i as usize] = (sum + edge * (g(i - ri - 1) + g(i + ri + 1))) * k;
        sum += g(i + ri + 1) - g(i - ri);
    }
}

/// A smooth rounded rectangle, optionally with a line `width` thick just inside its edge.
pub fn rrect_raw(w: i32, h: i32, r: f32, fill: Rgba, outline: Option<Rgba>, width: f32) -> Image {
    let mut im = Image::new(w, h, [0; 4]);
    let (w, h) = (im.w, im.h);
    let r = r.min(w as f32 / 2.0).min(h as f32 / 2.0).max(0.0);
    let (hw, hh) = (w as f32 / 2.0, h as f32 / 2.0);
    let edge = (r.max(width).ceil() as i32 + 2).min(w);
    let pixel = |x: i32, y: i32| -> Rgba {
        let qx = (x as f32 + 0.5 - hw).abs() - hw + r;
        let qy = (y as f32 + 0.5 - hh).abs() - hh + r;
        let sd = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
        let co = (0.5 - sd).clamp(0.0, 1.0);
        match outline {
            None => mul_a(fill, co),
            Some(o) => {
                let ci = (0.5 - (sd + width)).clamp(0.0, 1.0);
                let (fa, oa) = (fill[3] as f32 * ci, o[3] as f32 * (co - ci).max(0.0));
                let a = fa + oa;
                if a <= 0.0 {
                    return [0; 4];
                }
                let m = |i: usize| ((fill[i] as f32 * fa + o[i] as f32 * oa) / a + 0.5) as u8;
                [m(0), m(1), m(2), (a + 0.5) as u8]
            }
        }
    };
    for y in 0..h {
        let row = im.at(0, y);
        if w <= 2 * edge + 1 {
            for x in 0..w {
                let o = row + x as usize * 4;
                im.px[o..o + 4].copy_from_slice(&pixel(x, y));
            }
            continue;
        }
        let mid = pixel(w / 2, y);
        for p in im.px[row..row + w as usize * 4].chunks_exact_mut(4) {
            p.copy_from_slice(&mid);
        }
        for x in 0..edge {
            let c = pixel(x, y);
            let (a, b) = (row + x as usize * 4, row + (w - 1 - x) as usize * 4);
            im.px[a..a + 4].copy_from_slice(&c);
            im.px[b..b + 4].copy_from_slice(&c);
        }
    }
    im
}

// -- files -------------------------------------------------------------------
pub fn write_png(im: &Image, path: &std::path::Path) -> std::io::Result<()> {
    encode_png(im, std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(path)?))
}

pub fn encode_png(im: &Image, to: impl std::io::Write) -> std::io::Result<()> {
    use std::io::Write;
    let mut e = png::Encoder::new(to, im.w as u32, im.h as u32);
    let opaque = im.px.chunks_exact(4).all(|p| p[3] == 255);
    e.set_color(if opaque { png::ColorType::Rgb } else { png::ColorType::Rgba });
    e.set_depth(png::BitDepth::Eight);
    e.set_compression(png::Compression::Fast);
    let bad = |e: png::EncodingError| match e {
        png::EncodingError::IoError(e) => e,
        e => std::io::Error::other(e.to_string()),
    };
    let mut w = e.write_header().map_err(bad)?;
    let mut s = w.stream_writer_with_size(1 << 18).map_err(bad)?;
    if opaque {
        // (row by row: a copy of the whole picture is 24 MB in 4K)
        let mut rgb = vec![0; im.w as usize * 3];
        for row in im.px.chunks_exact(im.w as usize * 4) {
            rgb.chunks_exact_mut(3).zip(row.chunks_exact(4)).for_each(|(o, p)| o.copy_from_slice(&p[..3]));
            s.write_all(&rgb)?;
        }
    } else {
        s.write_all(&im.px)?;
    }
    s.finish().map_err(bad)?;
    w.finish().map_err(bad)
}

pub fn open(path: &std::path::Path) -> Result<Image, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    if data.starts_with(&[0x89, b'P', b'N', b'G']) { read_png(&data) } else { read_jpeg(&data) }
}

fn spread(w: u32, h: u32, n: usize, src: &[u8]) -> Result<Image, String> {
    let need = w as usize * h as usize;
    if src.len() < need * n || need == 0 {
        return Err("the picture is damaged".into());
    }
    let mut px = Vec::with_capacity(need * 4);
    for p in src[..need * n].chunks_exact(n) {
        px.extend_from_slice(&match n {
            1 => [p[0], p[0], p[0], 255],
            2 => [p[0], p[0], p[0], p[1]],
            3 => [p[0], p[1], p[2], 255],
            _ => [p[0], p[1], p[2], p[3]],
        });
    }
    Ok(Image { w: w as i32, h: h as i32, px })
}

pub fn read_png(data: &[u8]) -> Result<Image, String> {
    let mut d = png::Decoder::new(std::io::Cursor::new(data));
    d.set_transformations(png::Transformations::normalize_to_color8());
    let mut r = d.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; r.output_buffer_size().ok_or("the picture is too big")?];
    let i = r.next_frame(&mut buf).map_err(|e| e.to_string())?;
    spread(i.width, i.height, i.color_type.samples(), &buf)
}

fn read_jpeg(data: &[u8]) -> Result<Image, String> {
    use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
    let o = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(data), o);
    let px = d.decode().map_err(|e| e.to_string())?;
    let (w, h) = d.dimensions().ok_or("no size in the picture")?;
    spread(w as u32, h as u32, 3, &px)
}

/// A picture as ffmpeg writes it with "-c:v ppm" (no unpacking needed).
pub fn read_ppm(data: &[u8]) -> Option<Image> {
    let mut at = 0;
    let mut word = || -> Option<String> {
        while data.get(at)?.is_ascii_whitespace() {
            at += 1;
        }
        let s = at;
        while !data.get(at)?.is_ascii_whitespace() {
            at += 1;
        }
        Some(String::from_utf8_lossy(&data[s..at]).into_owned())
    };
    if word()? != "P6" {
        return None;
    }
    let (w, h) = (word()?.parse().ok()?, word()?.parse().ok()?);
    if word()? != "255" {
        return None; // (two bytes for each color: read like this it would be noise)
    }
    spread(w, h, 3, data.get(at + 1..)?).ok()
}

/// Size of a picture file without reading all of it.
pub fn size_of(path: &std::path::Path) -> Option<(i32, i32)> {
    use std::io::Read;
    let mut head = Vec::new();
    std::fs::File::open(path).ok()?.take(1 << 18).read_to_end(&mut head).ok()?;
    if head.starts_with(&[0x89, b'P', b'N', b'G']) {
        let n = |i: usize| head.get(i..i + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as i32);
        return Some((n(16)?, n(20)?));
    }
    let mut i = 2;
    while i + 9 < head.len() {
        if head[i] != 0xFF {
            i += 1;
            continue;
        }
        let m = head[i + 1];
        if (0xC0..=0xCF).contains(&m) && ![0xC4, 0xC8, 0xCC].contains(&m) {
            let n = |j: usize| (head[j] as i32) << 8 | head[j + 1] as i32;
            return Some((n(i + 7), n(i + 5)));
        }
        if m == 0xFF {
            i += 1;
            continue;
        }
        i += 2 + ((head[i + 2] as usize) << 8 | head[i + 3] as usize);
    }
    None
}
