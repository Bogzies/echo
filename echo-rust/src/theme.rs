// Echo - Copyright (C) 2026 Echocapture and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Menu styles, and the ready-made pieces (discs, glows, shadows) drawn in them.
use crate::img::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

pub struct Theme {
    pub key: &'static str,
    pub name: &'static str,
    pub fg: Rgb,
    pub shade: Rgb,
    pub panel: Rgb,
    pub card: Rgb,
    pub tile: Rgb,
    pub strip: Rgb,
    pub accent: Rgb,
    pub on: Rgb,
    pub glow: Rgb,
    pub glow_a: u8,
    pub gloss: Option<(Rgb, Rgb)>,
    pub sky: Option<(Rgb, Rgb)>,
    pub bubbles: bool,
    pub lines: bool,
}

macro_rules! theme {
    ($k:literal, $n:literal, $fg:expr, $shade:expr, $panel:expr, $card:expr, $tile:expr, $strip:expr, $acc:expr, $on:expr, $glow:expr, $ga:expr, $gloss:expr, $sky:expr, $b:expr, $l:expr) => {
        Theme { key: $k, name: $n, fg: $fg, shade: $shade, panel: $panel, card: $card, tile: $tile, strip: $strip, accent: $acc, on: $on, glow: $glow, glow_a: $ga, gloss: $gloss, sky: $sky, bubbles: $b, lines: $l }
    };
}

pub static THEMES: [Theme; 15] = [
    theme!("classic", "Classic", [255, 255, 255], [5, 6, 10], [13, 14, 19], [20, 21, 27], [34, 36, 44], [38, 40, 48], [255, 255, 255], [14, 15, 20], [255, 255, 255], 105, None, None, false, false),
    theme!("midnight", "Midnight", [236, 243, 255], [5, 10, 26], [11, 17, 36], [16, 24, 48], [28, 40, 70], [32, 45, 78], [150, 200, 255], [6, 14, 32], [120, 180, 255], 120, None, None, false, false),
    theme!("neon", "Neon", [255, 255, 255], [4, 3, 10], [12, 9, 22], [18, 13, 32], [34, 26, 56], [38, 30, 62], [255, 64, 170], [255, 255, 255], [0, 225, 255], 140, None, None, false, false),
    theme!("sunset", "Sunset", [255, 244, 236], [14, 7, 6], [26, 15, 12], [34, 20, 16], [56, 36, 30], [62, 40, 34], [255, 152, 72], [32, 14, 6], [255, 120, 60], 125, None, None, false, false),
    theme!("forest", "Forest", [238, 255, 246], [4, 12, 9], [10, 22, 17], [14, 30, 23], [28, 50, 40], [32, 56, 44], [120, 230, 170], [5, 24, 14], [90, 220, 150], 115, None, None, false, false),
    theme!("light", "Light", [22, 24, 30], [238, 240, 245], [248, 249, 252], [255, 255, 255], [222, 225, 232], [212, 216, 224], [24, 26, 34], [255, 255, 255], [70, 80, 110], 70, None, None, false, false),
    theme!("aero", "Aero", [12, 42, 76], [220, 241, 253], [238, 249, 255], [250, 253, 255], [198, 229, 247], [186, 221, 243], [28, 140, 224], [255, 255, 255], [80, 200, 255], 135, Some(([120, 212, 255], [14, 100, 196])), Some(([236, 250, 255], [188, 226, 248])), true, false),
    theme!("aero_night", "Aero Night", [226, 244, 255], [9, 32, 58], [13, 42, 74], [18, 52, 90], [28, 72, 114], [32, 80, 124], [34, 160, 232], [255, 255, 255], [70, 230, 205], 125, Some(([110, 214, 255], [8, 84, 168])), Some(([24, 68, 110], [6, 22, 44])), true, false),
    theme!("dorfic_forest", "Forest Glass", [212, 238, 228], [6, 20, 18], [10, 30, 27], [14, 38, 34], [24, 56, 51], [28, 62, 57], [30, 172, 136], [255, 255, 255], [60, 226, 172], 120, Some(([112, 232, 192], [6, 104, 82])), Some(([20, 54, 49], [3, 13, 12])), false, true),
    theme!("dorfic_abyss", "Abyss", [214, 240, 255], [3, 8, 16], [6, 14, 26], [9, 20, 36], [18, 36, 60], [22, 42, 68], [0, 170, 230], [255, 255, 255], [0, 210, 255], 130, Some(([110, 225, 255], [0, 86, 150])), Some(([12, 30, 52], [1, 4, 9])), false, true),
    theme!("dorfic_bio", "Bio", [222, 246, 214], [4, 12, 6], [8, 20, 11], [12, 28, 16], [24, 48, 28], [28, 54, 32], [110, 200, 30], [10, 26, 4], [150, 255, 70], 120, Some(([196, 250, 110], [58, 140, 10])), Some(([18, 44, 24], [2, 8, 4])), true, false),
    theme!("dorfic_storm", "Storm", [226, 232, 238], [14, 17, 21], [22, 26, 31], [28, 33, 39], [44, 50, 58], [50, 57, 66], [150, 168, 186], [14, 18, 24], [90, 200, 210], 110, Some(([236, 242, 248], [96, 112, 130])), Some(([44, 52, 62], [8, 10, 13])), false, true),
    theme!("dorfic_ember", "DORFic", [240, 232, 224], [12, 11, 10], [20, 18, 17], [28, 25, 23], [46, 41, 37], [52, 46, 41], [255, 102, 0], [255, 255, 255], [255, 120, 30], 110, Some(([255, 176, 72], [200, 64, 0])), Some(([40, 34, 30], [6, 5, 5])), false, true),
    theme!("eco", "Eco", [16, 56, 34], [224, 245, 232], [238, 251, 241], [250, 255, 250], [200, 234, 204], [186, 226, 192], [74, 176, 36], [255, 255, 255], [150, 230, 70], 135, Some(([186, 240, 96], [40, 136, 24])), Some(([206, 238, 255], [204, 240, 176])), true, false),
    theme!("aurora", "Aurora", [238, 232, 255], [16, 10, 38], [24, 16, 54], [32, 22, 70], [52, 38, 100], [58, 44, 110], [146, 92, 250], [255, 255, 255], [80, 240, 200], 120, Some(([206, 172, 255], [94, 44, 204])), Some(([42, 22, 88], [7, 6, 22])), false, false),
];

pub const WHITE: Rgba = [255, 255, 255, 255];
pub const RED: Rgba = [255, 70, 70, 255];
pub const GREEN: Rgba = [80, 220, 120, 255];
pub const AMBER: Rgba = [255, 190, 90, 255];
pub const WAITING: Rgba = [150, 152, 165, 255];

pub mod icon {
    pub const CAMERA: &str = "\u{E722}";
    pub const HISTORY: &str = "\u{E81C}";
    pub const RECORD: &str = "\u{E7C8}";
    pub const STOP: &str = "\u{E71A}";
    pub const FOLDER: &str = "\u{E838}";
    pub const BACK: &str = "\u{E72B}";
    pub const PLAY: &str = "\u{E768}";
    pub const PAUSE: &str = "\u{E769}";
    pub const ERROR: &str = "\u{E783}";
    pub const GEAR: &str = "\u{E713}";
    pub const TRIM: &str = "\u{E8C6}";
    pub const SAVE: &str = "\u{E74E}";
    pub const REPLACE: &str = "\u{E8AB}";
    pub const DELETE: &str = "\u{E74D}";
    pub const CLOSE: &str = "\u{E711}";
    pub const VIDEO: &str = "\u{E714}";
    pub const UPDATE: &str = "\u{E896}";
    pub const NEWS: &str = "\u{E946}";
    pub const GAME: &str = "\u{E7FC}";
    pub const DONE: &str = "\u{E73E}";
    pub const LEFT: &str = "\u{E76B}";
    pub const RIGHT: &str = "\u{E76C}";
}

thread_local! {
    static CUR: Cell<usize> = const { Cell::new(0) };
    static SPRITES: RefCell<(u64, HashMap<Key, (u64, Rc<Image>)>)> = RefCell::new((0, HashMap::new()));
}

pub fn index(key: &str) -> Option<usize> {
    THEMES.iter().position(|t| t.key == key)
}

pub fn set_theme(key: &str) {
    CUR.with(|c| c.set(index(key).unwrap_or(0)));
}

/// Draw something in another style than the one in use.
pub fn in_theme<R>(i: usize, f: impl FnOnce() -> R) -> R {
    let was = CUR.with(|c| c.replace(i));
    let r = f();
    CUR.with(|c| c.set(was));
    r
}

pub fn t() -> &'static Theme {
    &THEMES[CUR.with(|c| c.get())]
}

fn with(c: Rgb, a: u8) -> Rgba {
    [c[0], c[1], c[2], a]
}
pub fn fg(a: u8) -> Rgba {
    with(t().fg, a)
}
pub fn acc(a: u8) -> Rgba {
    with(t().accent, a)
}
pub fn on_acc(a: u8) -> Rgba {
    with(t().on, a)
}
pub fn card(a: u8) -> Rgba {
    with(t().card, a)
}
pub fn panel(a: u8) -> Rgba {
    with(t().panel, a)
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Key(u8, usize, [i32; 6], Rgba, Option<Rgba>);

/// Drawn once, then reused; when full, the least recently used go.
pub fn cached(kind: u8, n: [i32; 6], a: Rgba, b: Option<Rgba>, make: impl FnOnce() -> Image) -> Rc<Image> {
    let key = Key(kind, CUR.with(|c| c.get()), n, a, b);
    let hit = SPRITES.with(|s| {
        let s = &mut *s.borrow_mut();
        s.0 += 1;
        s.1.get_mut(&key).map(|e| {
            e.0 = s.0;
            e.1.clone()
        })
    });
    hit.unwrap_or_else(|| {
        let im = Rc::new(make());
        SPRITES.with(|s| {
            let s = &mut *s.borrow_mut();
            while s.1.len() >= 160 {
                let old = s.1.iter().min_by_key(|e| e.1 .0).map(|e| e.0.clone()).unwrap();
                s.1.remove(&old);
            }
            s.1.insert(key, (s.0, im.clone()));
        });
        im
    })
}

fn mix(a: Rgb, b: Rgb, f: f32) -> Rgb {
    let m = |i: usize| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * f + 0.5) as u8;
    [m(0), m(1), m(2)]
}

fn fade_down(im: &mut Image, top: Rgb, bottom: Rgb) {
    let (w, h) = (im.w as usize, im.h);
    for y in 0..h {
        // (as Pillow stretches a two-pixel picture: flat for the first and last quarter)
        let c = mix(top, bottom, ((y as f32 + 0.5) / h as f32 * 2.0 - 0.5).clamp(0.0, 1.0));
        for p in im.px[y as usize * w * 4..(y as usize + 1) * w * 4].chunks_exact_mut(4) {
            p[..3].copy_from_slice(&c);
        }
    }
}

fn sky_for(c: Rgba) -> Option<(Rgb, Rgb)> {
    let rgb = [c[0], c[1], c[2]];
    t().sky.filter(|_| rgb == t().panel || rgb == t().shade)
}

/// A smooth rounded shape in the menu's style: glossy or sky-coloured where the style asks for it.
pub fn rrect(w: i32, h: i32, r: f32, fill: Rgba, outline: Option<Rgba>, width: f32) -> Rc<Image> {
    let n = [w, h, (r * 64.0) as i32, (width * 64.0) as i32, 0, 0];
    cached(0, n, fill, outline, || {
        let gloss = t().gloss.filter(|_| [fill[0], fill[1], fill[2]] == t().accent && fill[3] >= 200);
        if gloss.is_none() && sky_for(fill).is_none() {
            return rrect_raw(w, h, r, fill, outline, width);
        }
        let mut im = rrect_raw(w, h, r, fill, None, 0.0);
        if let Some((top, bottom)) = gloss {
            glossy(&mut im, r, top, bottom);
        } else if let Some((top, bottom)) = sky_for(fill) {
            fade_down(&mut im, top, bottom);
        }
        if outline.is_some() {
            im.paste(&rrect_raw(w, h, r, [0; 4], outline, width), 0, 0);
        }
        im
    })
}

/// A big picked card: the look's color without the shine, so the words on it stay easy to read.
pub fn picked_card(w: i32, h: i32, r: f32) -> Rc<Image> {
    cached(7, [w, h, (r * 64.0) as i32, 0, 0, 0], acc(255), None, || {
        let mut im = rrect_raw(w, h, r, acc(255), None, 0.0);
        if let Some((_, bottom)) = t().gloss {
            fade_down(&mut im, t().accent, bottom);
        }
        im
    })
}

pub fn disc(d: i32, c: Rgba) -> Rc<Image> {
    rrect(d, d, d as f32 / 2.0, c, None, 0.0)
}

fn glossy(im: &mut Image, r: f32, top: Rgb, bottom: Rgb) {
    let (w, h) = (im.w, im.h);
    let shape = rrect_raw(w, h, r, WHITE, None, 0.0);
    fade_down(im, top, bottom);
    let inset = ((w.min(h) as f32 * 0.07).round() as i32).max(1);
    let (sw, sh) = (w - 2 * inset, ((h as f32 * 0.48) as i32).max(2));
    if sw > 4 {
        let sr = (r - inset as f32).min(sh as f32 / 2.0).min(sw as f32 / 2.0).max(1.0);
        let mut shine = rrect_raw(sw, sh, sr, WHITE, None, 0.0);
        for y in 0..sh {
            let v = (y as f32 + 0.5) / sh as f32 * 255.0;
            let k = ((255.0 - v) * 0.62 + 18.0) / 255.0;
            for x in 0..sw {
                let i = ((y * sw + x) * 4 + 3) as usize;
                shine.px[i] = (shine.px[i] as f32 * k) as u8;
            }
        }
        im.paste(&shine, inset, inset);
    }
    let mut glow = shape;
    for y in 0..h {
        let v = (((y as f32 + 0.5) / h as f32 * 255.0 - 150.0).max(0.0) * 80.0 / 105.0) / 255.0;
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            glow.px[i..i + 3].copy_from_slice(&top);
            glow.px[i + 3] = (glow.px[i + 3] as f32 * v) as u8;
        }
    }
    im.paste(&glow, 0, 0);
}

pub fn glow(dia: i32) -> Rc<Image> {
    let (c, a) = (t().glow, t().glow_a);
    cached(1, [dia, 0, 0, 0, 0, 0], with(c, a), None, || {
        let pad = dia / 2;
        let mut im = Image::new(dia + 2 * pad, dia + 2 * pad, with(c, 0));
        im.ellipse(pad as f32, pad as f32, (pad + dia) as f32, (pad + dia) as f32, with(c, a));
        for p in im.px.chunks_exact_mut(4) {
            p[..3].copy_from_slice(&c);
        }
        im.blur_alpha(pad as f32 / 2.4);
        im
    })
}

/// A glow behind something `w` wide and `h` high.
pub fn wide_glow(w: i32, h: i32) -> Rc<Image> {
    cached(2, [w, h, 0, 0, 0, 0], [0; 4], None, || {
        let g = glow(h);
        g.resize(g.w + w - h, g.h, Filter::Lanczos)
    })
}

pub fn paste_mid(im: &mut Image, s: &Image, cx: i32, cy: i32) {
    im.paste(s, cx - s.w / 2, cy - s.h / 2);
}

/// The preview's frame and shadow are tens of MB: not worth keeping while the menu is closed (the rest is).
pub fn drop_big_sprites() {
    SPRITES.with(|s| s.borrow_mut().1.retain(|_, v| v.1.px.len() < 4 << 20));
}

pub fn shadow(w: i32, h: i32, r: f32, blur: i32, alpha: u8) -> Rc<Image> {
    cached(3, [w, h, (r * 64.0) as i32, blur, 0, 0], [0, 0, 0, alpha], None, || {
        // Only its corners and edges are special: blur a small one, then pull its middle row and column to size.
        let side = 2 * (r.ceil() as i32 + 3 * blur + 8) + 1;
        let (sw, sh) = (w.min(side), h.min(side));
        whole_shadow(sw, sh, r, blur, alpha).pulled(w + 6 * blur, h + 6 * blur)
    })
}

fn whole_shadow(w: i32, h: i32, r: f32, blur: i32, alpha: u8) -> Image {
    let pad = blur * 3;
    let mut im = Image::new(w + 2 * pad, h + 2 * pad, [0; 4]);
    im.paste(&rrect_raw(w, h, r, [0, 0, 0, alpha], None, 0.0), pad, pad);
    im.blur_alpha(blur as f32);
    im
}

/// Echo's icon: a dot with two rings rippling out from it, on a dark rounded square.
pub fn echo_icon(size: i32) -> Rc<Image> {
    cached(4, [size, 0, 0, 0, 0, 0], [0; 4], None, || {
        let s = size as f32;
        let mut im = rrect_raw(size, size, s * 0.24, [20, 22, 29, 255], None, 0.0);
        let c = s / 2.0;
        for (r, w, a) in [(0.36, 0.05, 110), (0.25, 0.06, 225)] {
            im.ring(c, c, s * r, s * w, 0.0, 7.0, [255, 255, 255, a]);
        }
        let r = s * 0.115;
        im.ellipse(c - r, c - r, c + r, c + r, WHITE);
        im
    })
}

/// The panel behind Settings: solid, or the style's sky.
pub fn tinted_panel(w: i32, h: i32, r: f32, c: Rgba) -> Rc<Image> {
    rrect(w, h, r, c, None, 0.0)
}

pub fn hline(im: &mut Image, x: i32, y: i32, w: i32, h: i32, c: Rgba) {
    im.rect(x, y, x + w - 1, y + h - 1, c);
}

#[cfg(test)]
mod speed {
    use super::*;
    use crate::img::Filter;
    #[test]
    fn pulled_shadows_are_the_same() {
        for (w, h, r, b, a) in [(900, 700, 30.0, 21, 170), (640, 90, 45.0, 12, 150), (333, 900, 7.5, 20, 160), (120, 60, 14.0, 9, 130)] {
            let (x, y) = (whole_shadow(w, h, r, b, a), shadow(w, h, r, b, a));
            assert_eq!((x.w, x.h), (y.w, y.h));
            let worst = x.px.iter().zip(&y.px).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(worst <= Some(1), "{w}x{h}: {worst:?}");
        }
    }

    #[test]
    #[ignore]
    fn drawing() {
        let mut t0 = std::time::Instant::now();
        let mut lap = |n: &str| { println!("{n:28} {:6.1} ms", t0.elapsed().as_secs_f64() * 1000.0); t0 = std::time::Instant::now(); };
        let sh = shadow(2636, 1488, 30.0, 21, 170); lap("shadow big");
        shadow(1539, 1100, 39.0, 40, 170); lap("shadow settings");
        shadow(600, 200, 30.0, 20, 170); lap("shadow notice");
        let r = rrect(2636, 1488, 30.0, card(255), Some(fg(34)), 1.5); lap("rrect big");
        let bg = crate::overlay::make_background(3840, 612, 1.5); lap("background"); let c = bg.clone(); lap("clone");
        let mut out = vec![0u8; c.px.len()]; lap("alloc"); c.premul_bgra(&mut out); lap("premul menu"); c.premul_bgra(&mut out); lap("premul menu again");
        let mut im = Image::new(2762, 1614, [0; 4]); lap("new big"); im.paste(&sh, 0, 0); lap("paste shadow"); im.paste(&r, 60, 60); lap("paste rrect");
        let mut out = vec![0u8; im.px.len()]; im.premul_bgra(&mut out); lap("premul big");
        let p = Image::new(3840, 2160, [9, 99, 200, 255]); lap("new 4K"); p.resize(480, 270, Filter::Lanczos); lap("4K to 480"); p.contain(2560, 1440, true); lap("4K to 2560");
    }
}
