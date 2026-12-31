// Echo - Copyright (C) 2026 Echocapture and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Full-screen OpenGL games that record as a frozen picture. When such a window covers the whole screen exactly, its
//! pictures go straight to the monitor and no screen capture sees them. One row shorter, they go through Windows
//! again. Echo only resizes the window from outside; nothing is put into the game.
use crate::info;
use crate::config::wide;
use crate::win::Screen;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::{BLACK_BRUSH, GetStockObject};
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Goes up while the recorder has to help itself to pictures because the screen sends none.
pub static NO_PICTURES: AtomicU32 = AtomicU32::new(0);

type Box4 = (i32, i32, i32, i32); // left, top, right, bottom

fn place(h: isize) -> Option<Box4> {
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        (GetWindowRect(h as HWND, &mut r) != 0).then_some((r.left, r.top, r.right, r.bottom))
    }
}

fn put(h: isize, b: Box4, wait: bool) -> bool {
    // (not waiting: a game that hangs must not hang Echo)
    let how = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSENDCHANGING | if wait { 0 } else { SWP_ASYNCWINDOWPOS };
    unsafe { SetWindowPos(h as HWND, null_mut(), b.0, b.1, b.2 - b.0, b.3 - b.1, how) != 0 }
}

fn uses_opengl(pid: u32) -> bool {
    unsafe {
        let s = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid);
        if s == INVALID_HANDLE_VALUE {
            return false; // a protected game: leave it alone
        }
        let mut m: MODULEENTRY32W = std::mem::zeroed();
        m.dwSize = size_of::<MODULEENTRY32W>() as u32;
        let (mut more, mut found) = (Module32FirstW(s, &mut m), false);
        while more != 0 && !found {
            let n = m.szModule.iter().position(|c| *c == 0).unwrap_or(m.szModule.len());
            found = String::from_utf16_lossy(&m.szModule[..n]).eq_ignore_ascii_case("opengl32.dll");
            more = Module32NextW(s, &mut m);
        }
        CloseHandle(s);
        found
    }
}

/// A black line over the row the game no longer covers, or the desktop would shine through.
struct Line(isize);

impl Line {
    fn new(x: i32, y: i32, w: i32) -> Line {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || unsafe {
            let name = wide("EchoLine");
            let mut c: WNDCLASSW = std::mem::zeroed();
            c.lpfnWndProc = Some(DefWindowProcW);
            c.hInstance = GetModuleHandleW(null());
            c.lpszClassName = name.as_ptr();
            c.hbrBackground = GetStockObject(BLACK_BRUSH);
            RegisterClassW(&c); // (fails when it's there already, which is fine)
            let ex = WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
            let h = CreateWindowExW(ex, name.as_ptr(), name.as_ptr(), WS_POPUP, x, y, w, 1, null_mut(), null_mut(), c.hInstance, null());
            let _ = tx.send(h as isize);
            if h.is_null() {
                return;
            }
            ShowWindow(h, SW_SHOWNOACTIVATE);
            let mut m: MSG = std::mem::zeroed();
            while IsWindow(h) != 0 && GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
                DispatchMessageW(&m);
            }
        });
        Line(rx.recv().unwrap_or(0))
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { PostMessageW(self.0 as HWND, WM_CLOSE, 0, 0) };
        }
    }
}

struct Shrunk {
    win: isize,
    full: Box4,
    short: Box4,
    since: Instant,
    away: bool, // you left the game, and its window was minimized or put back
    line: Option<Line>,
}

#[derive(Default)]
pub struct Unstick {
    now: Option<Shrunk>,
    seen: u32,
    lately: u8, // one bit a second: did pictures fail to come?
    tries: (isize, u32),
    rest: Option<(isize, Instant)>, // leave this window alone until then
}

impl Unstick {
    /// Once a second with the window in front. `game`: it may be helped (a game, being captured, setting on).
    pub fn tick(&mut self, h: isize, pid: u32, game: bool, screen: impl Fn() -> Option<Screen>) {
        let n = NO_PICTURES.load(SeqCst);
        self.lately = (self.lately << 1 | (n != self.seen) as u8) & 0b111;
        self.seen = n;
        let stuck = self.lately.count_ones() >= 2;
        if h == 0 {
            return; // (between two windows)
        }
        if self.now.as_ref().is_some_and(|s| unsafe { IsWindow(s.win as HWND) } == 0) {
            self.now = None;
        }
        if let Some(s) = &mut self.now {
            if s.win != h || !game {
                self.put_back(false);
                return;
            }
            if place(h) == Some(s.short) {
                s.away = false;
                if s.line.is_none() {
                    s.line = Some(Line::new(s.short.0, s.short.3, s.short.2 - s.short.0));
                }
                if stuck && s.since.elapsed().as_secs() >= 5 {
                    info!("one row shorter didn't bring the picture back; leaving this window alone for a while");
                    self.put_back(false);
                    self.now = None;
                    self.rest_for(h, 120);
                }
                return;
            }
            s.line = None;
            if place(h) != Some(s.full) {
                self.now = None; // the game picked another size itself
            } else if !s.away {
                self.tries = if self.tries.0 == h { (h, self.tries.1 + 1) } else { (h, 1) };
                if self.tries.1 >= 3 {
                    info!("the game keeps its full size; leaving it alone for a while");
                    self.now = None;
                    self.tries = (0, 0);
                    self.rest_for(h, 600);
                    return;
                }
            }
        }
        if !game || self.rest.is_some_and(|(w, t)| w == h && Instant::now() < t) {
            return;
        }
        let known = self.now.is_some();
        if !known && !stuck {
            return;
        }
        let Some(s) = screen() else { return };
        let full = (s.x, s.y, s.x + s.w, s.y + s.h);
        if place(h) != Some(full) || !known && !uses_opengl(pid) {
            return;
        }
        let short = (full.0, full.1, full.2, full.3 - 1);
        if !put(h, short, false) {
            info!("a full-screen OpenGL game sends no pictures, and its window can't be changed");
            self.now = None;
            self.rest_for(h, 3600);
            return;
        }
        if !known {
            info!("a full-screen OpenGL game sends no pictures: making its window one row shorter");
        }
        self.lately = 0;
        self.now = Some(Shrunk { win: h, full, short, since: Instant::now(), away: false, line: Some(Line::new(short.0, short.3, short.2 - short.0)) });
    }

    /// Has the window in front been made shorter, and do its pictures come since?
    pub fn helped(&self) -> bool {
        self.lately == 0 && self.now.as_ref().is_some_and(|s| !s.away && s.since.elapsed().as_secs() >= 4)
    }

    fn rest_for(&mut self, h: isize, secs: u64) {
        self.rest = Some((h, Instant::now() + Duration::from_secs(secs)));
    }

    /// The game's window gets its own size back (when you leave the game, or Echo closes). `closing`: be sure it's
    /// done, a change still on its way is lost when Echo ends.
    pub fn put_back(&mut self, closing: bool) {
        let Some(s) = &mut self.now else { return };
        s.line = None;
        if std::mem::replace(&mut s.away, true) && !closing {
            return;
        }
        // (a minimized window isn't touched: it's looked at again when it comes back)
        if unsafe { IsIconic(s.win as HWND) } == 0 && place(s.win) == Some(s.short) {
            put(s.win, s.full, closing && unsafe { IsHungAppWindow(s.win as HWND) } == 0);
        }
        if closing {
            self.now = None; // (a last look while Echo closes must not make it shorter again)
            self.lately = 0;
        }
    }
}
