// Echo - Copyright (C) 2026 Echocapture and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Clips other programs recorded in HDR, shown (and edited) in the colors a normal screen has. Without this they'd
//! look flat and grey. ffmpeg does it with a table made here once: that costs next to nothing.
use crate::config::*;
use crate::error;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, Weak};

const TABLE: &str = "hdr colors.cube";
const N: usize = 33;
const WHITE: f32 = 203.0; // how bright normal white is in HDR, in nits
const KNEE: f32 = 0.5; // up to here (of white) everything stays as bright as it is…
const PEAK: f32 = 1000.0 / WHITE; // …and what's brighter, up to this, shares what's left

/// Where the table is: ffmpeg has to run in this folder. (Its filters stumble over full Windows paths.)
pub fn folder() -> Option<&'static Path> {
    static MADE: OnceLock<bool> = OnceLock::new();
    let ok = *MADE.get_or_init(|| {
        let f = data().join(TABLE);
        if f.is_file() {
            return true;
        }
        let r = write_whole(&f, |tmp| std::fs::write(tmp, table()).map_err(|e| why(&e)));
        r.inspect_err(|e| error!("couldn't write the table for HDR colors: {e}")).is_ok()
    });
    ok.then(data)
}

/// The filters that turn an HDR picture into a normal one (`then`: what comes after them).
pub fn filter(then: &str) -> String {
    // (from here on it's an ordinary picture, and says so)
    format!("format=gbrp10le,lut3d=file={}:interp=tetrahedral,setparams=color_primaries=bt709:color_trc=bt709{then}", TABLE.replace(' ', "\\ "))
}

/// The same, as compact pictures, done by the graphics card (any that knows Vulkan).
pub fn on_card() -> String {
    // (it's told the colors are normal already, so it changes nothing itself: the table does it all)
    let normal = "color_primaries=bt709:color_trc=bt709";
    format!("setparams={normal},libplacebo=lut={}:lut_type=normalized:colorspace=bt709:{normal}:range=tv:format=yuv420p", TABLE.replace(' ', "\\ "))
}

/// The same, as compact pictures.
pub fn filter_yuv() -> String {
    filter(",scale=out_color_matrix=bt709:out_range=tv,format=yuv420p,setparams=colorspace=bt709:range=tv")
}

fn nits(v: f32) -> f32 {
    let p = v.powf(1.0 / 78.84375);
    10000.0 * ((p - 0.8359375).max(0.0) / (18.8515625 - 18.6875 * p)).powf(1.0 / 0.1593017578125)
}

fn convert(c: [f32; 3]) -> [f32; 3] {
    normal(c.map(|v| nits(v) / WHITE)).map(gamma)
}

/// The same in light: 1 is normal white.
fn normal(l: [f32; 3]) -> [f32; 3] {
    // from the wide colors of HDR to those of normal screens
    let m = [[1.6605, -0.5876, -0.0728], [-0.1246, 1.1329, -0.0083], [-0.0182, -0.1006, 1.1187]];
    let c = m.map(|r| (r[0] * l[0] + r[1] * l[1] + r[2] * l[2]).max(0.0));
    // rises more and more slowly from the knee on, and reaches full white at the peak
    let curve = |v: f32| {
        if v <= KNEE {
            return v;
        }
        let (x, room) = ((v.min(PEAK) - KNEE) / (1.0 - KNEE), (PEAK - KNEE) / (1.0 - KNEE));
        KNEE + (1.0 - KNEE) * x * (1.0 + x / (room * room)) / (1.0 + x)
    };
    // (half with the color kept exactly, half each color on its own: very bright ones turn paler, as they do for the eye)
    let top = c.iter().fold(0f32, |a, b| a.max(*b));
    let k = if top <= KNEE { 1.0 } else { curve(top) / top };
    c.map(|v| (v * k + curve(v)) / 2.0)
}

fn gamma(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

/// For playing: changes compact pictures right where they are, a few ms each. (ffmpeg's way takes ten times longer.)
pub struct Fast {
    y: Vec<u8>,       // [u / 2][v / 2][y]
    uv: Vec<[u8; 2]>, // [u / 2][v / 2][brightness / 4]
}

impl Fast {
    /// Made when it's needed (some 50 ms), gone when no player uses it anymore.
    pub fn get(full: bool) -> Arc<Fast> {
        static KEPT: Mutex<[Weak<Fast>; 2]> = Mutex::new([Weak::new(), Weak::new()]);
        let kept = &mut KEPT.lock().unwrap()[usize::from(full)];
        kept.upgrade().unwrap_or_else(|| {
            let f = Arc::new(Fast::new(full));
            *kept = Arc::downgrade(&f);
            f
        })
    }

    fn new(full: bool) -> Fast {
        const FINE: usize = 4095;
        let light: Vec<f32> = (0..=FINE).map(|i| nits(i as f32 / FINE as f32) / WHITE).collect();
        let out: Vec<f32> = (0..=FINE).map(|i| gamma((i as f32 / FINE as f32).powi(2))).collect(); // (by the square root: finer in the dark)
        let of = |y: f32, u: f32, v: f32| {
            let (y, u, v) = if full { (y / 255.0, (u - 128.0) / 255.0, (v - 128.0) / 255.0) } else { ((y - 16.0) / 219.0, (u - 128.0) / 224.0, (v - 128.0) / 224.0) };
            let c = [y + 1.4746 * v, y - 0.16455 * u - 0.57135 * v, y + 1.8814 * u];
            let c = normal(c.map(|v| light[(v.clamp(0.0, 1.0) * FINE as f32 + 0.5) as usize])).map(|v| out[(v.clamp(0.0, 1.0).sqrt() * FINE as f32 + 0.5) as usize]);
            let y = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
            [16.0 + 219.0 * y, 128.0 + 224.0 * (c[2] - y) / 1.8556, 128.0 + 224.0 * (c[0] - y) / 1.5748].map(|v| (v + 0.5) as u8)
        };
        let (mut ys, mut uvs) = (vec![0; 128 * 128 * 256], vec![[128; 2]; 128 * 128 * 64]);
        let team = std::thread::available_parallelism().map_or(1, |n| n.get() / 2).clamp(1, 8);
        std::thread::scope(|s| {
            let of = &of;
            for (n, (ys, uvs)) in ys.chunks_mut((128usize.div_ceil(team)) * 128 * 256).zip(uvs.chunks_mut((128usize.div_ceil(team)) * 128 * 64)).enumerate() {
                s.spawn(move || {
                    for (i, (ys, uvs)) in ys.chunks_exact_mut(256).zip(uvs.chunks_exact_mut(64)).enumerate() {
                        let i = i + n * 128usize.div_ceil(team) * 128;
                        let (u, v) = ((i / 128 * 2) as f32 + 0.5, (i % 128 * 2) as f32 + 0.5);
                        ys.iter_mut().enumerate().for_each(|(y, o)| *o = of(y as f32, u, v)[0]);
                        uvs.iter_mut().enumerate().for_each(|(y, o)| {
                            let c = of(y as f32 * 4.0 + 1.5, u, v);
                            *o = [c[1], c[2]];
                        });
                    }
                });
            }
        });
        Fast { y: ys, uv: uvs }
    }

    /// `data`: a picture of w x h (both even), four bytes of brightness for one of each color.
    pub fn apply(&self, data: &mut [u8], (w, h): (i32, i32)) {
        let (w, h) = (w as usize, h as usize);
        if data.len() < w * h * 3 / 2 || w % 2 + h % 2 > 0 {
            return;
        }
        let (ys, uv) = data.split_at_mut(w * h);
        let (us, vs) = uv.split_at_mut(w * h / 4);
        for ((two, us), vs) in ys.chunks_exact_mut(w * 2).zip(us.chunks_exact_mut(w / 2)).zip(vs.chunks_exact_mut(w / 2)) {
            let (a, b) = two.split_at_mut(w);
            for (((a, b), u), v) in a.chunks_exact_mut(2).zip(b.chunks_exact_mut(2)).zip(us).zip(vs) {
                let at = (*u as usize >> 1) << 7 | *v as usize >> 1;
                let t = &self.y[at << 8..(at << 8) + 256];
                let sum = a[0] as usize + a[1] as usize + b[0] as usize + b[1] as usize;
                [*u, *v] = self.uv[at << 6 | sum >> 4];
                for y in a.iter_mut().chain(b.iter_mut()) {
                    *y = t[*y as usize];
                }
            }
        }
    }
}

fn table() -> String {
    use std::fmt::Write;
    let mut s = format!("LUT_3D_SIZE {N}\n");
    let at = |i: usize| i as f32 / (N - 1) as f32;
    for b in 0..N {
        for g in 0..N {
            for r in 0..N {
                let c = convert([at(r), at(g), at(b)]);
                let _ = writeln!(s, "{:.5} {:.5} {:.5}", c[0], c[1], c[2]); // (writing to a String can't fail)
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pq(n: f32) -> f32 {
        let y = (n / 10000.0).powf(0.1593017578125);
        ((0.8359375 + 18.8515625 * y) / (1.0 + 18.6875 * y)).powf(78.84375)
    }

    #[test]
    fn hdr_becomes_normal() {
        let near = |a: [f32; 3], b: [f32; 3], t: f32| assert!((0..3).all(|i| (a[i] - b[i]).abs() < t), "{a:?} {b:?}");
        for n in [0.1, 1.0, 100.0, 1000.0] {
            assert!((nits(pq(n)) / n - 1.0).abs() < 0.01);
        }
        near(convert([0.0; 3]), [0.0; 3], 0.001);
        let grey = |n: f32| convert([pq(n); 3])[0];
        near(convert([pq(WHITE * 0.214); 3]), [0.5; 3], 0.01); // (middle grey stays middle grey)
        near(convert([pq(1000.0); 3]), [1.0; 3], 0.01);
        let up: Vec<f32> = [5.0, 50.0, 150.0, 203.0, 400.0, 800.0, 1000.0].map(grey).into();
        assert!(up.windows(2).all(|w| w[1] > w[0]), "{up:?}");
        assert!(grey(203.0) > 0.85);
        // the fast way comes out the same
        let f = Fast::get(false);
        for rgb in [[0.45f32, 0.42, 0.5], [0.3, 0.2, 0.15], [0.55, 0.6, 0.65], [0.1, 0.1, 0.1]] {
            let y = 0.2627 * rgb[0] + 0.678 * rgb[1] + 0.0593 * rgb[2];
            let (u, v) = ((rgb[2] - y) / 1.8814, (rgb[0] - y) / 1.4746);
            let mut d = vec![(16.0 + 219.0 * y + 0.5) as u8; 16];
            d.extend([(128.0 + 224.0 * u + 0.5) as u8; 4]);
            d.extend([(128.0 + 224.0 * v + 0.5) as u8; 4]);
            f.apply(&mut d, (4, 4));
            let (y, u, v) = ((d[5] as f32 - 16.0) / 219.0, (d[17] as f32 - 128.0) / 224.0, (d[21] as f32 - 128.0) / 224.0);
            near([y + 1.5748 * v, y - 0.1873 * u - 0.4681 * v, y + 1.8556 * u], convert(rgb), 0.05); // (8 bits in, and every second step of color)
        }
        // the red of a normal screen, as HDR writes it, is that red again
        near(convert([0.6274, 0.0691, 0.0164].map(|v: f32| pq(v * 100.0))), [0.7298, 0.0, 0.0], 0.03);
    }
}
