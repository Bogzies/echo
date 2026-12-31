// Echo - Copyright (C) 2026 Echocapture and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! A capture's title under the preview: click it to type a new one. The file gets the same name; its date stays.
use super::*;

const LONGEST: usize = 100;

pub(super) struct Typing {
    text: Vec<char>,
    at: usize,
    all: bool, // everything is selected: typing starts over
    half: u32, // the first half of a character that comes in two
    blink: Instant,
    was: String,
}

/// The name of the file with a new title: the date (which sorts it, and is shown) stays.
fn new_stem(stem: &str, title: &str) -> String {
    if let Some(m) = re!(r"^(.*?)((?: Screenshot)? \d{4}\.\d{2}\.\d{2} - \d{2}\.\d{2}\.\d{2}[.\d]*(?:\.DVR)?)$").captures(stem) {
        return format!("{title}{}", &m[2]);
    }
    match re!(r"^(.*?)( \d{4}-\d{2}-\d{2} \d{2}-\d{2}-\d{2}(?: \(\d+\))?)(.*)$").captures(stem) {
        Some(m) => format!("{title}{}", &m[2]),
        None => title.to_string(),
    }
}

fn clean(title: &str) -> String {
    let t = re!(r"\s+").replace_all(title, " ");
    t.trim().trim_end_matches(['.', ' ']).to_string()
}

fn allowed(c: char) -> bool {
    !c.is_control() && !r#"\/:*?"<>|"#.contains(c)
}

impl Overlay {
    pub(super) fn start_typing(&mut self) {
        let Some(c) = self.cap.as_ref().filter(|_| self.mode == Viewer && self.typing.is_none() && self.fly.is_none()) else { return };
        let was = capture_name(c).0;
        let text: Vec<char> = was.chars().take(LONGEST).collect();
        self.typing = Some(Typing { at: text.len(), text, all: true, half: 0, blink: Instant::now(), was });
        self.dirty = true;
    }

    /// Redraw for the blinking line in the title box.
    pub(super) fn blink(&mut self, a: &mut App) {
        if self.typing.is_some() {
            self.dirty = true;
            a.after_ov(self.id, 500, Overlay::blink);
        }
    }

    pub(super) fn type_char(&mut self, unit: u32) {
        let Some(t) = &mut self.typing else { return };
        let c = match unit {
            0xD800..=0xDBFF => {
                t.half = unit;
                return;
            }
            0xDC00..=0xDFFF => char::from_u32(0x10000 + ((t.half.wrapping_sub(0xD800) & 0x3FF) << 10) + (unit - 0xDC00)),
            _ => char::from_u32(unit),
        };
        if let Some(c) = c.filter(|c| allowed(*c)) {
            t.put(&[c]);
            self.dirty = true;
        }
    }

    pub(super) fn type_key(&mut self, a: &mut App, k: VIRTUAL_KEY) {
        let held = |k: VIRTUAL_KEY| unsafe { GetAsyncKeyState(k as i32) } < 0;
        let ctrl = held(VK_CONTROL) && !held(VK_MENU);
        let Some(t) = &mut self.typing else { return };
        t.blink = Instant::now();
        let n = t.text.len();
        match k {
            VK_RETURN => return self.end_typing(a, true),
            VK_ESCAPE => return self.end_typing(a, false),
            VK_BACK if t.all => t.put(&[]),
            VK_DELETE if t.all => t.put(&[]),
            VK_BACK if t.at > 0 => {
                t.at -= 1;
                t.text.remove(t.at);
            }
            VK_DELETE if t.at < n => {
                t.text.remove(t.at);
            }
            VK_LEFT => t.at = if t.all { 0 } else { t.at.saturating_sub(1) },
            VK_RIGHT => t.at = if t.all { n } else { (t.at + 1).min(n) },
            VK_HOME => t.at = 0,
            VK_END => t.at = n,
            VK_A if ctrl => {
                (t.all, t.at) = (n > 0, n);
                self.dirty = true;
                return;
            }
            VK_C if ctrl => {
                let _ = win::copy_text(&t.text.iter().collect::<String>());
                return;
            }
            VK_V if ctrl => {
                let p: Vec<char> = win::pasted_text().unwrap_or_default().chars().map(|c| if c.is_whitespace() { ' ' } else { c }).filter(|c| allowed(*c)).collect();
                t.put(&p);
            }
            _ => return,
        }
        t.all = false;
        self.dirty = true;
    }

    pub(super) fn end_typing(&mut self, a: &mut App, save: bool) {
        let Some(t) = self.typing.take() else { return };
        self.dirty = true;
        let title = clean(&t.text.iter().collect::<String>());
        if !save || title.is_empty() || title == t.was {
            return;
        }
        let Some(cap) = self.cap.clone() else { return };
        let stem = cap.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let (new, ext) = (new_stem(&stem, &title), cap.path.extension().unwrap_or_default().to_string_lossy().into_owned());
        let same = |p: &Path| p.to_string_lossy().to_lowercase() == cap.path.to_string_lossy().to_lowercase(); // (only big and small letters changed)
        let first = cap.path.with_file_name(format!("{new}.{ext}"));
        let to = if same(&first) { first } else { free_name(|n| cap.path.with_file_name(if n == 1 { format!("{new}.{ext}") } else { format!("{new} ({n}).{ext}") })) };
        // the preview holds the file open: let go of it, and carry on from the same moment
        let at = self.player.as_ref().map(|p| (self.pos(), p.paused()));
        self.stop_player();
        self.title = title;
        let (g, post, id) = (a.gallery.clone(), a.post.clone(), self.id);
        std::thread::spawn(move || {
            let r = media::safe_replace(&cap.path, &to, 20);
            post.run(move |a| {
                let now = match &r {
                    Ok(()) => g.renamed(&cap, &to),
                    Err(e) => {
                        a.toast("Couldn't change the title", e, Look::error().ms(6000));
                        cap.clone()
                    }
                };
                a.with_ov(|o, a| {
                    for n in o.nav.iter_mut().filter(|n| n.path == cap.path) {
                        *n = now.clone();
                    }
                    if o.id != id || o.cap.as_ref().is_none_or(|c| c.path != cap.path) {
                        o.gallery_changed(a);
                        return;
                    }
                    o.cap = Some(now.clone());
                    match o.mode {
                        Viewer => {
                            let keep = o.sel;
                            o.resume = at;
                            o.enter_viewer(a, now);
                            o.sel = keep.min(o.items.len() - 1);
                        }
                        Main | Clips => o.gallery_changed(a),
                        _ => {}
                    }
                    o.dirty = true;
                });
            });
        });
    }

    /// The title in the middle of the menu, with a small pencil beside it, or the box to type in.
    pub(super) fn draw_name(&mut self, im: &mut Image, center: i32) {
        let s = self.s;
        let f = font(Semibold, 30.0 * s);
        let base = self.shift() + self.px(112.0);
        let most = self.w as f32 * 0.6;
        let Some(t) = &self.typing else {
            self.title = f.ellipsize(&self.title, most);
            let n = f.len(&self.title);
            let x = center - (n / 2.0) as i32;
            self.draw_title(im, x, &self.title, 30.0);
            self.name_box = (0, 0, -1, -1);
            if self.mode == Viewer {
                let ix = x as f32 + n + 26.0 * s;
                font(Icons, 17.0 * s).centered(im, ix, base as f32 - 10.0 * s, "\u{E70F}", fg(if self.name_hot { 255 } else { 120 }));
                self.name_box = (x - self.px(14.0), base - self.px(36.0), ix as i32 + self.px(24.0), base + self.px(16.0));
            }
            return;
        };
        let text: String = t.text.iter().collect();
        let n = f.len(&text);
        let inner = (n + 6.0 * s).clamp(260.0 * s, most) as i32;
        let (pad, h) = (self.px(20.0), self.px(54.0));
        let (w, x0, y0) = (inner + 2 * pad, center - inner / 2 - pad, base - self.px(38.0));
        im.paste(&rrect(w, h, 11.0 * s, card(235), Some(acc(255)), line_w(s, 2.0)), x0, y0);
        // drawn on its own, so a long title slides inside the box
        let before = f.len(&t.text[..t.at].iter().collect::<String>());
        let slide = (before + 4.0 * s - inner as f32).max(0.0);
        let mut b = im.crop(x0 + pad, y0 + self.px(4.0), x0 + pad + inner, y0 + h - self.px(4.0));
        let left = if n < inner as f32 { (inner as f32 - n) / 2.0 } else { -slide };
        if t.all && !t.text.is_empty() {
            b.rect(left as i32 - 2, self.px(5.0), (left + n) as i32 + 2, b.h - self.px(5.0), acc(90));
        }
        f.draw(&mut b, left, (base - y0 - self.px(4.0)) as f32, &text, fg(250), A::Ls);
        if !t.all && t.blink.elapsed().as_millis() % 1000 < 520 {
            let x = (left + before) as i32;
            b.rect(x, self.px(6.0), x + (1.5 * s) as i32, b.h - self.px(6.0), acc(255));
        }
        im.paste(&b, x0 + pad, y0 + self.px(4.0));
        self.name_box = (x0, y0, x0 + w, y0 + h);
    }

    #[cfg(not(feature = "ship"))]
    pub(super) fn describe_title(&self) -> serde_json::Value {
        serde_json::json!({"box": self.name_box, "typing": self.typing.as_ref().map(|t| t.text.iter().collect::<String>()), "all": self.typing.as_ref().map(|t| t.all)})
    }
}

impl Typing {
    /// Type or paste at the line.
    fn put(&mut self, c: &[char]) {
        if std::mem::take(&mut self.all) {
            self.text.clear();
            self.at = 0;
        }
        let room = LONGEST.saturating_sub(self.text.len());
        for c in c.iter().take(room) {
            self.text.insert(self.at, *c);
            self.at += 1;
        }
        self.blink = Instant::now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_date_stays_in_the_name() {
        assert_eq!(new_stem("Reanimal 2026-12-28 05-41-15", "Boss fight"), "Boss fight 2026-12-28 05-41-15");
        assert_eq!(new_stem("Reanimal 2026-12-28 05-41-15 (2)", "Boss fight"), "Boss fight 2026-12-28 05-41-15 (2)");
        assert_eq!(new_stem("Desktop 2026-11-25 05-41-15 (trimmed)", "Desktop (short)"), "Desktop (short) 2026-11-25 05-41-15");
        assert_eq!(new_stem("Onimusha  Warlords 2026.09.29 - 09.45.14.03.DVR", "Hit"), "Hit 2026.09.29 - 09.45.14.03.DVR");
        assert_eq!(new_stem("AION 2 Screenshot 2026.10.07 - 20.10.32.74", "City"), "City Screenshot 2026.10.07 - 20.10.32.74");
        assert_eq!(new_stem("holiday", "Trip"), "Trip");
    }

    #[test]
    fn titles_are_fit_for_a_file() {
        assert_eq!(clean("  a   b.. "), "a b");
        assert!(!allowed('?') && !allowed('\\') && !allowed('\n') && allowed('é') && allowed('&'));
    }
}
