// Echo - Copyright (C) 2026 Echocapture and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! The icon by the clock, and its right-click menu in Echo's own style.
use crate::app::App;
use crate::config::*;
use crate::img::*;
use crate::text::{font, Kind::*, A};
use crate::theme::*;
use crate::toast::line_w;
use crate::win::{self, Ev, Layer, Win};
use crate::{info, warn};
use std::time::Instant;
use windows_sys::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub struct Tray {
    pub hwnd: isize,
    icon: HICON,
}

impl Tray {
    pub fn new() -> Tray {
        let d = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
        let im = echo_icon(d);
        let mut bgra = vec![0u8; (d * d * 4) as usize];
        im.premul_bgra(&mut bgra);
        let icon = unsafe {
            let color = CreateBitmap(d, d, 1, 32, bgra.as_ptr().cast());
            let mask = CreateBitmap(d, d, 1, 1, vec![0u8; (d * d) as usize].as_ptr().cast());
            let i = CreateIconIndirect(&ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color });
            DeleteObject(color);
            DeleteObject(mask);
            i
        };
        Tray { hwnd: win::make_window(WS_EX_TOOLWINDOW, &format!("{} tray", win::instance())), icon }
    }

    fn send(&self, what: u32) -> bool {
        unsafe {
            let mut n: NOTIFYICONDATAW = std::mem::zeroed();
            n.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            n.hWnd = self.hwnd as _;
            n.uID = 1;
            n.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            n.uCallbackMessage = win::WM_TRAY;
            n.hIcon = self.icon;
            for (d, c) in n.szTip.iter_mut().zip(wide(APP)) {
                *d = c;
            }
            Shell_NotifyIconW(what, &n) != 0
        }
    }

    pub fn show(&self) {
        self.send(NIM_DELETE);
        if !self.send(NIM_ADD) {
            warn!("the taskbar didn't take the tray icon (it's added when the taskbar starts)");
        }
    }
    pub fn hide(&self) {
        self.send(NIM_DELETE);
    }
}

type Action = fn(&mut App);

/// Opens at the mouse, closes when you click elsewhere or press Esc.
pub struct TrayMenu {
    pub win: Win,
    items: Vec<(&'static str, String, String, Action)>,
    sel: Option<usize>,
    x: i32, // where the window goes (the panel is `m` further in)
    y: i32,
    w: i32,
    h: i32,
    m: i32,
    opened: Instant,
    was_down: bool,
}

struct Size {
    s: f32,
}
impl Size {
    fn px(&self, v: f32) -> i32 {
        (v * self.s) as i32
    }
    fn row(&self) -> i32 {
        self.px(34.0)
    }
    /// where the first row starts, inside the panel
    fn top(&self) -> i32 {
        self.px(56.0) + self.px(6.0) + self.px(2.0)
    }
}

impl TrayMenu {
    pub fn toggle(a: &mut App) {
        if a.tray_menu.is_some() {
            return TrayMenu::close(a, None);
        }
        let s = a.scale;
        let z = Size { s };
        let mut items: Vec<(&'static str, String, String, Action)> = vec![
            ("\u{E700}", "Open Echo menu".into(), a.pretty_hotkey(), App::tray_open_menu),
            (icon::FOLDER, "Open captures folder".into(), String::new(), App::tray_open_folder),
            (icon::GEAR, "Settings".into(), String::new(), App::tray_open_settings),
            ("\u{E895}", "Check for updates".into(), String::new(), App::check_updates),
            (icon::NEWS, "What's new".into(), String::new(), App::whats_new),
            ("\u{EB51}", "Support Echo on Ko-fi".into(), String::new(), |_| {
                win::open(SUPPORT_URL);
            }),
            ("\u{E7E8}", "Quit Echo".into(), String::new(), App::quit),
        ];
        if let Some(u) = &a.update {
            // a newer version is already known: offer it instead of checking again
            items[3] = (icon::UPDATE, format!("Update to Echo {}", u.version), String::new(), App::open_update_card);
        }
        let mut width = 236.0;
        if let Some((game, name)) = a.game_choice() {
            let short = if name.chars().count() <= 14 { name } else { name.chars().take(13).collect::<String>().trim_end_matches([' ', ':', '-']).to_string() + "…" };
            let text = if game { format!("Don't count {short} as a game") } else { format!("Count {short} as a game") };
            items.insert(1, (icon::GAME, text, String::new(), App::tray_toggle_game));
            width = 272.0;
        }
        let (w, h) = (z.px(width), z.px(56.0) + items.len() as i32 * z.row() + 2 * z.px(6.0) + z.px(6.0));
        let m = z.px(8.0).max(2) * 3;
        let (px, py) = win::cursor_pos();
        let e = z.px(8.0);
        let x = (px - w).max(e).min(a.sw - w - e) - m;
        let y = (py - h - z.px(6.0)).max(e).min(a.sh - h - e) - m;
        let t = TrayMenu { win: Layer::new(true, false), items, sel: None, x, y, w, h, m, opened: Instant::now(), was_down: true };
        let win = t.win.clone();
        win.draw(&t.render(a), x, y + z.px(10.0), 0.0);
        a.tray_menu = Some(t);
        win::force_foreground(win.hwnd);
        a.animate(&win, (x, y, 255), 160, None);
        a.after(60, TrayMenu::watch_clicks);
    }

    fn status(a: &App) -> (Rgba, String) {
        if a.rec.status().starts_with("error") {
            (AMBER, "Capture isn't running".into())
        } else if let Some(t) = a.rec.rec_start() {
            (RED, format!("Recording  {}", clock(now() - t)))
        } else if !a.capturing {
            (WAITING, "Waiting for a game".into())
        } else {
            (GREEN, format!("Capturing · last {}", say_length(a.cfg.i("buffer_minutes") * 60)))
        }
    }

    fn render(&self, a: &App) -> Image {
        let z = Size { s: a.scale };
        let (s, m, w, h) = (z.s, self.m, self.w, self.h);
        let mut im = Image::new(w + 2 * m, h + 2 * m, [0; 4]);
        im.paste(&shadow(w, h, 14.0 * s, m / 3, 160), 0, z.px(5.0));
        im.paste(&rrect(w, h, 14.0 * s, panel(246), Some(fg(30)), line_w(s, 1.0)), m, m);
        // header: the Echo mark, name and what Echo is doing right now
        let ic = z.px(26.0);
        let (hx, hy) = (m + z.px(13.0), m + z.px(15.0));
        im.paste(&echo_icon(ic), hx, hy);
        let tx = hx + ic + z.px(10.0);
        font(Semibold, 13.5 * s).draw(&mut im, tx as f32, hy as f32, APP, fg(255), A::Lt);
        let (color, text) = TrayMenu::status(a);
        let (d, sf) = (z.px(6.0), font(Regular, 11.0 * s));
        im.paste(&disc(d, color), tx, hy + z.px(21.0));
        let room = (w - (tx - m) - z.px(12.0) - d) as f32;
        sf.draw(&mut im, (tx + d + z.px(6.0)) as f32, (hy + z.px(18.0)) as f32, &sf.ellipsize(&text, room), fg(150), A::Lt);
        hline(&mut im, m + z.px(12.0), m + z.px(56.0), w - z.px(24.0), line_w(s, 1.0) as i32, fg(30));
        let mut y = m + z.top();
        let (pad, rh) = (z.px(6.0), z.row());
        for (i, (glyph, label, hint, _)) in self.items.iter().enumerate() {
            let on = self.sel == Some(i);
            let (x0, x1) = (m + pad, m + w - pad);
            if on {
                im.paste(&rrect(x1 - x0, rh - z.px(4.0), 9.0 * s, acc(255), None, 0.0), x0, y + z.px(2.0));
            }
            let col = if on { on_acc(255) } else { fg(255) };
            let cy = (y + rh / 2) as f32;
            let red = label.starts_with("Quit") && !on;
            font(Icons, 12.0 * s).centered(&mut im, (x0 + z.px(18.0)) as f32, cy, glyph, if red { RED } else { col });
            let lf = font(Regular, 12.5 * s);
            lf.draw(&mut im, (x0 + z.px(36.0)) as f32, cy, &lf.ellipsize(label, (x1 - x0 - z.px(48.0)) as f32), col, A::Lm);
            font(Regular, 10.5 * s).draw(&mut im, (x1 - z.px(10.0)) as f32, cy, hint, if on { on_acc(150) } else { fg(110) }, A::Rm);
            y += rh;
        }
        im
    }

    pub fn event(a: &mut App, e: Ev) {
        let z = Size { s: a.scale };
        let Some(t) = &a.tray_menu else { return };
        let (n, m) = (t.items.len(), t.m);
        let row = |x: i32, y: i32| {
            let y = y - m - z.top();
            (y >= 0 && y / z.row() < n as i32 && x >= m && x <= m + t.w).then(|| (y / z.row()) as usize)
        };
        let sel = match e {
            Ev::Move(x, y, _) => row(x, y),
            Ev::Leave => None,
            Ev::Key(k) if k == VK_UP as u32 => Some(t.sel.map(|s| (s + n - 1) % n).unwrap_or(n - 1)),
            Ev::Key(k) if k == VK_DOWN as u32 => Some(t.sel.map(|s| (s + 1) % n).unwrap_or(0)),
            Ev::Down(x, y) => return row(x, y).into_iter().for_each(|i| TrayMenu::pick(a, i)),
            Ev::Key(k) if k == VK_RETURN as u32 => return t.sel.into_iter().for_each(|i| TrayMenu::pick(a, i)),
            Ev::Key(k) if k == VK_ESCAPE as u32 => return TrayMenu::close(a, None),
            Ev::Close => return TrayMenu::close(a, None),
            _ => return,
        };
        if sel != t.sel {
            let mut t = a.tray_menu.take().unwrap();
            t.sel = sel;
            t.win.redraw(&t.render(a));
            a.tray_menu = Some(t);
        }
    }

    fn pick(a: &mut App, i: usize) {
        let Some((_, label, _, act)) = a.tray_menu.as_ref().and_then(|t| t.items.get(i)) else { return };
        info!("tray menu: {label}");
        let act = *act;
        TrayMenu::close(a, Some(act));
    }

    /// Right after a tray click the taskbar takes focus back, so this menu must not close on losing focus. Instead
    /// it closes on a click anywhere outside it, Esc, or picking an item - like Windows' menus.
    fn watch_clicks(a: &mut App) {
        let Some(t) = &mut a.tray_menu else { return };
        let down = win::mouse_down();
        let (x, y) = win::cursor_pos();
        let (x0, y0) = (t.x + t.m, t.y + t.m);
        let inside = (x0..=x0 + t.w).contains(&x) && (y0..=y0 + t.h).contains(&y);
        if down && !t.was_down && t.opened.elapsed().as_millis() > 250 && !inside {
            return TrayMenu::close(a, None);
        }
        t.was_down = down;
        a.after(40, TrayMenu::watch_clicks);
    }

    fn close(a: &mut App, then: Option<Action>) {
        let Some(t) = a.tray_menu.take() else { return };
        let (win, to) = (t.win.clone(), (t.x, t.y + (8.0 * a.scale) as i32, 0));
        a.animate(&win.clone(), to, 110, Some(Box::new(move |a: &mut App| {
            win.destroy();
            // only once this menu has fully gone: if the Echo menu opened while this one was still fading out,
            // Windows would move focus away and close it again at once
            match then {
                Some(f) => {
                    a.after(60, f);
                }
                None => a.trim_memory(),
            }
        })));
    }
}

#[cfg(not(feature = "ship"))]
impl TrayMenu {
    pub fn describe(&self) -> serde_json::Value {
        let i: Vec<&String> = self.items.iter().map(|i| &i.1).collect();
        serde_json::json!({"win": self.win.hwnd, "items": i, "x": self.x, "y": self.y, "m": self.m, "w": self.w, "h": self.h})
    }
}
