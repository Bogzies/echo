// Echo - Copyright (C) 2026 Echocapture and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Text, drawn with FreeType and laid out the way Pillow does, so it lands on the same pixels.
use crate::img::{Image, Rgba};
use freetype_sys::*;
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::ptr::null_mut;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Regular,
    Semibold,
    Icons,
}

struct Glyph {
    index: u32,
    adv: i64, // 26.6
    left: i32,
    top: i32,
    w: i32,
    h: i32,
    a: Vec<u8>,
}

pub struct Font {
    face: FT_Face,
    asc: i64,
    desc: i64,
    glyphs: RefCell<HashMap<char, Rc<Glyph>>>,
}

struct Laid {
    items: Vec<(Rc<Glyph>, i64)>,
    adv: i64,
}

fn pixel(v: i64) -> i32 {
    ((v + 32) >> 6) as i32
}

#[derive(Clone, Copy, PartialEq)]
pub enum A {
    Ls,
    Lm,
    Lt,
    Rm,
    Ms,
}

impl Font {
    fn glyph(&self, c: char) -> Rc<Glyph> {
        if let Some(g) = self.glyphs.borrow().get(&c) {
            return g.clone();
        }
        let g = Rc::new(unsafe {
            let index = FT_Get_Char_Index(self.face, c as u32 as _);
            let mut out = Glyph { index, adv: 0, left: 0, top: 0, w: 0, h: 0, a: vec![] };
            if FT_Load_Glyph(self.face, index, FT_LOAD_DEFAULT as _) == 0 {
                let slot = (*self.face).glyph;
                out.adv = (*slot).metrics.horiAdvance as i64;
                if FT_Render_Glyph(slot, FT_RENDER_MODE_NORMAL) == 0 {
                    let b = &(*slot).bitmap;
                    out.left = (*slot).bitmap_left as i32;
                    out.top = (*slot).bitmap_top as i32;
                    out.w = b.width as i32;
                    out.h = b.rows as i32;
                    for y in 0..out.h {
                        let row = b.buffer.offset((y * b.pitch as i32) as isize);
                        out.a.extend_from_slice(std::slice::from_raw_parts(row, out.w as usize));
                    }
                }
            }
            out
        });
        self.glyphs.borrow_mut().insert(c, g.clone());
        g
    }

    fn lay(&self, text: &str) -> Laid {
        let mut items: Vec<(Rc<Glyph>, i64)> = vec![];
        let mut x = 0i64;
        let mut last = 0;
        for c in text.chars() {
            let g = self.glyph(c);
            if last != 0 && g.index != 0 {
                let mut d = FT_Vector { x: 0, y: 0 };
                if unsafe { FT_Get_Kerning(self.face, last, g.index, FT_KERNING_DEFAULT as _, &mut d) } == 0 {
                    x += pixel(d.x as i64) as i64; // (Pillow counts kerning in 64ths of a pixel)
                }
            }
            last = g.index;
            let adv = g.adv;
            items.push((g, x));
            x += adv;
        }
        Laid { items, adv: x }
    }

    pub fn len(&self, text: &str) -> f32 {
        self.lay(text).adv as f32 / 64.0
    }

    /// (width, ink top above the baseline, ink bottom below it)
    fn bounds(&self, l: &Laid) -> (i32, i32, i32) {
        let (mut top, mut bot, mut right) = (i32::MIN, i32::MAX, pixel(l.adv));
        for (g, x) in &l.items {
            if g.w > 0 {
                top = top.max(g.top);
                bot = bot.min(g.top - g.h);
                right = right.max(pixel(*x) + g.left + g.w);
            }
        }
        if top == i32::MIN { (right, 0, 0) } else { (right, top, bot) }
    }

    pub fn draw(&self, im: &mut Image, x: f32, y: f32, text: &str, c: Rgba, a: A) {
        let l = self.lay(text);
        let px = (x + 0.5).floor() as i32
            - match a {
                A::Rm => pixel(l.adv),
                A::Ms => pixel(l.adv / 2),
                _ => 0,
            };
        let base = (y - 0.5).ceil() as i32
            + match a {
                A::Lm | A::Rm => pixel((self.asc + self.desc) / 2),
                A::Lt => self.bounds(&l).1,
                _ => 0,
            };
        for (g, gx) in &l.items {
            let (ox, oy) = (px + pixel(*gx) + g.left, base - g.top);
            for r in 0..g.h {
                for q in 0..g.w {
                    let v = g.a[(r * g.w + q) as usize] as u32;
                    if v > 0 {
                        im.blend(ox + q, oy + r, [c[0], c[1], c[2], (v * c[3] as u32 / 255) as u8]);
                    }
                }
            }
        }
    }

    /// Centre by the ink itself, so icons sit exactly in the middle of their circle.
    pub fn centered(&self, im: &mut Image, cx: f32, cy: f32, text: &str, c: Rgba) {
        let (w, top, bot) = self.bounds(&self.lay(text));
        self.draw(im, cx - w as f32 / 2.0, cy - (top - bot) as f32 / 2.0, text, c, A::Lt);
    }

    /// Centred, but on one line with other words of this size (by the ink, "Keep" sat higher than "Turn").
    pub fn mid(&self, im: &mut Image, cx: f32, cy: f32, text: &str, c: Rgba) {
        self.draw(im, cx - self.len(text) / 2.0, cy, text, c, A::Lm);
    }

    pub fn ellipsize(&self, text: &str, maxw: f32) -> String {
        if self.len(text) <= maxw {
            return text.to_string();
        }
        let mut t: Vec<char> = text.chars().collect();
        while !t.is_empty() && self.len(&(t.iter().collect::<String>() + "…")) > maxw {
            t.pop();
        }
        t.iter().collect::<String>().trim_end().to_string() + "…"
    }

    pub fn wrap(&self, text: &str, maxw: f32, max_lines: usize) -> Vec<String> {
        let (mut lines, mut cur) = (vec![], String::new());
        for word in text.split_whitespace() {
            let trial = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
            if cur.is_empty() || self.len(&trial) <= maxw {
                cur = trial;
            } else {
                lines.push(std::mem::replace(&mut cur, word.to_string()));
            }
        }
        if !cur.is_empty() {
            lines.push(cur);
        }
        if lines.len() > max_lines {
            let rest = lines.split_off(max_lines - 1).join(" ");
            lines.push(self.ellipsize(&rest, maxw));
        }
        lines
    }
}

thread_local! {
    static LIB: OnceCell<FT_Library> = const { OnceCell::new() };
    static DATA: RefCell<HashMap<Kind, &'static [u8]>> = RefCell::new(HashMap::new());
    static FONTS: RefCell<HashMap<(Kind, i32), Rc<Font>>> = RefCell::new(HashMap::new());
}

fn data(kind: Kind) -> &'static [u8] {
    DATA.with(|d| {
        *d.borrow_mut().entry(kind).or_insert_with(|| {
            let dir = std::path::PathBuf::from(std::env::var("WINDIR").unwrap_or("C:\\Windows".into())).join("Fonts");
            let names: &[&str] = match kind {
                Kind::Regular => &["segoeui.ttf", "arial.ttf"],
                Kind::Semibold => &["seguisb.ttf", "segoeuib.ttf", "arialbd.ttf"],
                Kind::Icons => &["SegoeIcons.ttf", "segmdl2.ttf", "segoeui.ttf"],
            };
            let v = names.iter().find_map(|n| std::fs::read(dir.join(n)).ok()).unwrap_or_default();
            Box::leak(v.into_boxed_slice()) // (three fonts, kept as long as Echo runs)
        })
    })
}

pub fn font(kind: Kind, px: f32) -> Rc<Font> {
    let size = (px as i32).max(6);
    FONTS.with(|f| {
        f.borrow_mut()
            .entry((kind, size))
            .or_insert_with(|| {
                let lib = LIB.with(|l| {
                    *l.get_or_init(|| unsafe {
                        let mut lib: FT_Library = null_mut();
                        assert!(FT_Init_FreeType(&mut lib) == 0, "FreeType didn't start");
                        lib
                    })
                });
                let d = data(kind);
                unsafe {
                    let mut face: FT_Face = null_mut();
                    assert!(FT_New_Memory_Face(lib, d.as_ptr(), d.len() as _, 0, &mut face) == 0, "a Windows font is missing");
                    FT_Set_Pixel_Sizes(face, 0, size as _);
                    let m = &(*(*face).size).metrics;
                    Rc::new(Font { face, asc: m.ascender as i64, desc: m.descender as i64, glyphs: Default::default() })
                }
            })
            .clone()
    })
}
