// Echo - Copyright (C) 2026 Bogzies and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Windows itself: screens, windows that are one see-through picture, app names, processes.
use crate::config::*;
use crate::img::Image;
use crate::info;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

// -- screens -----------------------------------------------------------------
#[derive(Clone, Copy, Debug)]
pub struct Screen {
    pub handle: isize,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// Every screen, the main one first.
pub fn screens() -> Vec<Screen> {
    // tests: pretend to have these ("x,y,w,h;...")
    #[cfg(not(feature = "ship"))]
    if let Ok(v) = std::env::var("ECHO_SCREENS") {
        let n = |m: &str| m.split(',').filter_map(|n| n.parse().ok()).collect::<Vec<i32>>();
        return v.split(';').map(n).filter(|m| m.len() == 4).map(|m| Screen { handle: 0, x: m[0], y: m[1], w: m[2], h: m[3] }).collect();
    }
    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> i32 {
        let out = &mut *(out as *mut Vec<(bool, Screen)>);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(m, &mut mi) != 0 {
            let r = mi.rcMonitor;
            out.push((mi.dwFlags & 1 == 0, Screen { handle: m as isize, x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top }));
        }
        1
    }
    let mut found: Vec<(bool, Screen)> = vec![];
    unsafe { EnumDisplayMonitors(null_mut(), null(), Some(cb), &mut found as *mut _ as LPARAM) };
    found.sort_by_key(|f| f.0);
    found.into_iter().map(|f| f.1).collect()
}

pub fn screen_or_main(i: i64) -> Option<Screen> {
    let s = screens();
    s.get(i.max(0) as usize).or(s.first()).copied()
}

pub fn main_size() -> (i32, i32) {
    unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

/// How big Windows draws things on the main screen, as it's set now (1.5: 150%).
pub fn scale() -> f32 {
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    let (mut x, mut y) = (96u32, 96u32);
    // SAFETY: fills in two numbers; there is always a main screen.
    unsafe { GetDpiForMonitor(MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY), MDT_EFFECTIVE_DPI, &mut x, &mut y) };
    x.max(96) as f32 / 96.0
}

pub fn win11() -> bool {
    #[cfg(not(feature = "ship"))]
    if std::env::var_os("ECHO_OLD_CAPTURE").is_some() {
        return false;
    }
    static B: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *B.get_or_init(|| {
        let k = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
        let b = reg_text(windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE, k, "CurrentBuild");
        b.and_then(|b| b.parse::<u32>().ok()).unwrap_or(0) >= 22000
    })
}

pub fn cursor_pos() -> (i32, i32) {
    let mut p = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut p) };
    (p.x, p.y)
}

/// Added to a key that is only repeating because it's held down.
pub const HELD: u32 = 0x10000;

// -- events and windows ----------------------------------------------------------
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ev {
    Move(i32, i32, bool), // x, y, left button held
    Down(i32, i32),
    Up,
    Wheel(i32),
    Leave,
    Key(u32),
    Char(u32), // half a character, or a whole one (UTF-16)
    FocusOut,
    Close,
    Tray(u32),
    TaskbarMade,
    Setup(u32), // how far the installer is, of 1000
    #[cfg(not(feature = "ship"))]
    Test(u32),
}

thread_local! {
    static EVENTS: RefCell<VecDeque<(isize, Ev)>> = const { RefCell::new(VecDeque::new()) };
    static HANDS: RefCell<HashSet<isize>> = RefCell::new(HashSet::new());
    static EMPTY: RefCell<HashSet<isize>> = RefCell::new(HashSet::new());
    static TRACKED: RefCell<HashSet<isize>> = RefCell::new(HashSet::new());
}

pub fn next_event() -> Option<(isize, Ev)> {
    EVENTS.with(|e| e.borrow_mut().pop_front())
}

static TASKBAR: AtomicU32 = AtomicU32::new(0);
pub const WM_TRAY: u32 = WM_APP + 7;
pub const WM_TEST: u32 = WM_APP + 8;
const WM_SETUP: u32 = WM_APP + 9; // (also in installer/Echo.iss)

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let id = h as isize;
    let push = |e: Ev| EVENTS.with(|q| q.borrow_mut().push_back((id, e)));
    let (x, y) = ((l & 0xFFFF) as i16 as i32, (l >> 16 & 0xFFFF) as i16 as i32);
    match m {
        WM_MOUSEMOVE => {
            if TRACKED.with(|t| t.borrow_mut().insert(id)) {
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                TrackMouseEvent(&mut t);
            }
            push(Ev::Move(x, y, w & 1 != 0));
        }
        0x02A3 => {
            // WM_MOUSELEAVE
            TRACKED.with(|t| t.borrow_mut().remove(&id));
            push(Ev::Leave);
        }
        // (the mouse goes through to the menu behind it, but never to what's behind the menu)
        WM_NCHITTEST if EMPTY.with(|e| e.borrow().contains(&id)) => return HTTRANSPARENT as LRESULT,
        WM_LBUTTONDOWN => {
            SetCapture(h);
            push(Ev::Down(x, y));
        }
        WM_LBUTTONUP => {
            ReleaseCapture();
            push(Ev::Up);
        }
        WM_MOUSEWHEEL => push(Ev::Wheel((w >> 16 & 0xFFFF) as i16 as i32)),
        // (Windows repeats a key that's held down: Esc and Backspace go back one step only, but Backspace also types)
        WM_KEYDOWN if l >> 30 & 1 == 1 && w == 0x1B => {}
        WM_KEYDOWN if l >> 30 & 1 == 1 && w == 8 => push(Ev::Key(HELD | 8)),
        WM_KEYDOWN => push(Ev::Key(w as u32)),
        // Alt is often still held when the menu opens (Alt+X): it must not open a window menu or beep
        WM_SYSKEYDOWN if w != 0x73 => push(Ev::Key(w as u32)),
        WM_CHAR => push(Ev::Char(w as u32)),
        WM_SYSKEYUP | WM_SYSCHAR => {}
        WM_SYSCOMMAND if w & 0xFFF0 == SC_KEYMENU as usize => {}
        WM_KILLFOCUS => push(Ev::FocusOut),
        WM_CLOSE => push(Ev::Close),
        WM_MOUSEACTIVATE if GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE != 0 => return MA_NOACTIVATE as LRESULT,
        WM_SETCURSOR => {
            let hand = HANDS.with(|s| s.borrow().contains(&id));
            SetCursor(LoadCursorW(null_mut(), if hand { IDC_HAND } else { IDC_ARROW }));
            return 1;
        }
        WM_TRAY => push(Ev::Tray(l as u32)),
        WM_SETUP => push(Ev::Setup(w as u32)),
        #[cfg(not(feature = "ship"))]
        WM_TEST => push(Ev::Test(w as u32)),
        WM_QUERYENDSESSION => return 1,
        _ if m != 0 && m == TASKBAR.load(SeqCst) => push(Ev::TaskbarMade),
        _ => return DefWindowProcW(h, m, w, l),
    }
    0
}

const CLASS: &str = "EchoWindow";

pub fn register_class() {
    unsafe {
        let name = wide(CLASS);
        let mut c: WNDCLASSW = std::mem::zeroed();
        c.lpfnWndProc = Some(wndproc);
        c.hInstance = GetModuleHandleW(null());
        c.lpszClassName = name.as_ptr();
        RegisterClassW(&c);
        TASKBAR.store(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()), SeqCst);
    }
}

pub fn make_window(ex: u32, title: &str) -> isize {
    unsafe {
        let h = CreateWindowExW(ex, wide(CLASS).as_ptr(), wide(title).as_ptr(), WS_POPUP, -32000, -32000, 1, 1, null_mut(), null_mut(), GetModuleHandleW(null()), null());
        h as isize
    }
}

struct Surface {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    w: i32,
    h: i32,
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}

fn surface(w: i32, h: i32) -> Option<Surface> {
    unsafe {
        let screen = GetDC(null_mut());
        let dc = CreateCompatibleDC(screen);
        ReleaseDC(null_mut(), screen);
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..std::mem::zeroed() };
        let mut bits = null_mut();
        let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, bmp);
        Some(Surface { dc, bmp, old, bits: bits.cast(), w, h })
    }
}

/// A borderless, always-on-top window whose whole look is one see-through picture.
pub struct Layer {
    pub hwnd: isize,
    pub x: Cell<i32>,
    pub y: Cell<i32>,
    pub alpha: Cell<f32>,
    pub size: Cell<(i32, i32)>,
    pub alive: Cell<bool>,
    surf: RefCell<Option<Surface>>,
    whole: Cell<bool>, // Windows has all of these pixels: later it's enough to give it what changed
}
pub type Win = Rc<Layer>;

#[cfg(not(feature = "ship"))]
thread_local!(pub static LAYERS: RefCell<Vec<std::rc::Weak<Layer>>> = const { RefCell::new(vec![]) });

impl Layer {
    /// `shareable`: seen by Discord and other screen sharing (the menu); notices stay out of captures.
    pub fn new(activate: bool, shareable: bool) -> Win {
        Layer::with(WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | if activate { 0 } else { WS_EX_NOACTIVATE }, shareable)
    }

    /// An ordinary window, with a place in the taskbar: the installer's.
    pub fn app(title: &str) -> Win {
        let l = Layer::with(WS_EX_LAYERED | WS_EX_APPWINDOW, true);
        let name = wide(title);
        // SAFETY: plain calls on this thread's own window. Icon 1 is the one in this exe (build.rs).
        unsafe {
            let h = l.hwnd as HWND;
            SetWindowLongPtrW(h, GWL_STYLE, (WS_POPUP | WS_SYSMENU | WS_MINIMIZEBOX) as isize);
            SetWindowTextW(h, name.as_ptr());
            let i = LoadIconW(GetModuleHandleW(null()), 1 as *const u16);
            for k in [ICON_SMALL, ICON_BIG] {
                SendMessageW(h, WM_SETICON, k as usize, i as isize);
            }
        }
        l
    }

    /// A window with no pixels of its own: for a stage (stage.rs) to show pictures in.
    pub fn empty() -> Win {
        let l = Layer::with(WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE, true);
        EMPTY.with(|e| e.borrow_mut().insert(l.hwnd));
        l
    }

    /// A picture that is never seen as a window: Windows keeps it, for a stage to show.
    pub fn hidden() -> Win {
        use windows_sys::Win32::Graphics::Dwm::*;
        let l = Layer::with(WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, true);
        l.alpha.set(255.0);
        (l.x.set(-32000), l.y.set(-32000));
        let on = 1i32;
        // SAFETY: a plain call that reads four bytes.
        unsafe { DwmSetWindowAttribute(l.hwnd as HWND, DWMWA_CLOAK as u32, (&raw const on).cast(), 4) };
        l
    }

    /// Where a window without pixels is.
    pub fn cover(&self, (x, y, w, h): (i32, i32, i32, i32)) {
        if self.alive.get() && (self.x.get(), self.y.get(), self.size.get()) != (x, y, (w, h)) {
            (self.x.set(x), self.y.set(y), self.size.set((w, h)));
            // SAFETY: a plain call.
            unsafe { SetWindowPos(self.hwnd as HWND, null_mut(), x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW) };
        }
    }

    fn with(ex: u32, shareable: bool) -> Win {
        let hwnd = make_window(ex, APP);
        if !shareable {
            unsafe { SetWindowDisplayAffinity(hwnd as HWND, WDA_EXCLUDEFROMCAPTURE) };
        }
        let l = Rc::new(Layer { hwnd, x: Cell::new(0), y: Cell::new(0), alpha: Cell::new(0.0), size: Cell::new((0, 0)), alive: Cell::new(true), surf: RefCell::new(None), whole: Cell::new(false) });
        #[cfg(not(feature = "ship"))]
        LAYERS.with(|v| v.borrow_mut().push(Rc::downgrade(&l)));
        l
    }

    fn update(&self, pixels: bool) {
        unsafe {
            let blend = BLENDFUNCTION { BlendOp: 0, BlendFlags: 0, SourceConstantAlpha: self.alpha.get().clamp(0.0, 255.0) as u8, AlphaFormat: 1 };
            let at = POINT { x: self.x.get(), y: self.y.get() };
            let s = self.surf.borrow();
            match (&*s, pixels) {
                (Some(s), true) => {
                    let (zero, size) = (POINT { x: 0, y: 0 }, SIZE { cx: s.w, cy: s.h });
                    let ok = UpdateLayeredWindow(self.hwnd as HWND, null_mut(), &at, &size, s.dc, &zero, 0, &blend, ULW_ALPHA);
                    self.whole.set(ok != 0);
                }
                _ => {
                    UpdateLayeredWindow(self.hwnd as HWND, null_mut(), &at, null(), null_mut(), null(), 0, &blend, ULW_ALPHA);
                }
            }
        }
    }

    /// The window's own pixels (premultiplied BGRA), made to size.
    pub fn pixels<R>(&self, w: i32, h: i32, f: impl FnOnce(&mut [u8]) -> R) -> Option<R> {
        let mut s = self.surf.borrow_mut();
        if s.as_ref().is_none_or(|s| (s.w, s.h) != (w, h)) {
            *s = None;
            *s = surface(w, h);
            self.whole.set(false);
        }
        let s = s.as_ref()?;
        self.size.set((w, h));
        Some(f(unsafe { std::slice::from_raw_parts_mut(s.bits, (w * h * 4) as usize) }))
    }

    pub fn draw(&self, im: &Image, x: i32, y: i32, alpha: f32) {
        if !self.alive.get() {
            return;
        }
        self.pixels(im.w, im.h, |p| im.premul_bgra(p));
        self.x.set(x);
        self.y.set(y);
        self.alpha.set(alpha);
        self.show();
    }

    /// Put the current pixels on screen.
    pub fn show(&self) {
        if !self.alive.get() {
            return;
        }
        self.update(true);
        unsafe {
            if IsWindowVisible(self.hwnd as HWND) == 0 {
                ShowWindow(self.hwnd as HWND, SW_SHOWNOACTIVATE);
            }
        }
    }

    /// Put the current pixels on screen when only those in this part (x, y, w, h) have changed: less to copy.
    pub fn show_changed(&self, (x, y, w, h): (i32, i32, i32, i32)) {
        if self.alive.get() && self.whole.get() {
            if let Some(s) = &*self.surf.borrow() {
                let blend = BLENDFUNCTION { BlendOp: 0, BlendFlags: 0, SourceConstantAlpha: self.alpha.get().clamp(0.0, 255.0) as u8, AlphaFormat: 1 };
                let (at, zero, size) = (POINT { x: self.x.get(), y: self.y.get() }, POINT { x: 0, y: 0 }, SIZE { cx: s.w, cy: s.h });
                let part = RECT { left: x, top: y, right: x + w, bottom: y + h };
                let info = UPDATELAYEREDWINDOWINFO { cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32, hdcDst: null_mut(), pptDst: &at, psize: &size, hdcSrc: s.dc, pptSrc: &zero, crKey: 0, pblend: &blend, dwFlags: ULW_ALPHA, prcDirty: &part };
                // SAFETY: everything `info` points to lives until the end of this block.
                if unsafe { UpdateLayeredWindowIndirect(self.hwnd as HWND, &info) } != 0 {
                    return;
                }
            }
        }
        self.show();
    }

    /// Change only a part of the picture on screen.
    pub fn patch(&self, im: &Image, x: i32, y: i32) {
        let (w, h) = self.size.get();
        if !self.alive.get() || x < 0 || y < 0 || x + im.w > w || y + im.h > h {
            return;
        }
        let mut part = vec![0; im.px.len()];
        im.premul_bgra(&mut part);
        let n = (im.w * 4) as usize;
        self.pixels(w, h, |p| {
            for (i, row) in part.chunks_exact(n).enumerate() {
                let at = (((y + i as i32) * w + x) * 4) as usize;
                p[at..at + n].copy_from_slice(row);
            }
        });
        self.show_changed((x, y, im.w, im.h));
    }

    pub fn redraw(&self, im: &Image) {
        self.draw(im, self.x.get(), self.y.get(), self.alpha.get());
    }

    pub fn place(&self, x: i32, y: i32, alpha: f32) {
        if self.alive.get() {
            self.x.set(x);
            self.y.set(y);
            self.alpha.set(alpha);
            self.update(false);
        }
    }

    /// A copy of what it shows now, in the same place: to fade away while this one changes. (Clicks go through it.)
    /// It comes to the very front, or with `near` right in front of this one, behind what's over it.
    pub fn ghost(&self, near: bool) -> Win {
        let (w, h) = self.size.get();
        let px = if w > 0 && h > 0 { self.pixels(w, h, |p| p.to_vec()) } else { None };
        self.ghost_of(px.as_deref(), near)
    }

    /// The same with other pixels, as many as this one has.
    pub fn ghost_of(&self, px: Option<&[u8]>, near: bool) -> Win {
        let g = Layer::new(false, true);
        // SAFETY: plain calls on two windows of this thread.
        unsafe {
            let ex = GetWindowLongPtrW(g.hwnd as HWND, GWL_EXSTYLE);
            SetWindowLongPtrW(g.hwnd as HWND, GWL_EXSTYLE, ex | WS_EX_TRANSPARENT as isize);
            if near {
                let over = GetWindow(self.hwnd as HWND, GW_HWNDPREV);
                SetWindowPos(g.hwnd as HWND, if over.is_null() { HWND_TOPMOST } else { over }, 0, 0, 0, 0, SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE);
            }
        }
        let (w, h) = self.size.get();
        if let Some(px) = px {
            g.pixels(w, h, |p| p.copy_from_slice(px));
        }
        g.x.set(self.x.get());
        g.y.set(self.y.get());
        g.alpha.set(self.alpha.get());
        g.show();
        g
    }

    pub fn hand(&self, on: bool) {
        HANDS.with(|h| if on { h.borrow_mut().insert(self.hwnd) } else { h.borrow_mut().remove(&self.hwnd) });
    }

    pub fn own(&self, owner: &Layer) {
        unsafe { SetWindowLongPtrW(self.hwnd as HWND, GWLP_HWNDPARENT, owner.hwnd) };
    }

    /// To the very front of the always-on-top windows, without taking the keyboard.
    pub fn raise(&self) {
        unsafe { SetWindowPos(self.hwnd as HWND, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE) };
    }

    pub fn destroy(&self) {
        if self.alive.replace(false) {
            self.hand(false);
            TRACKED.with(|t| t.borrow_mut().remove(&self.hwnd));
            EMPTY.with(|e| e.borrow_mut().remove(&self.hwnd));
            *self.surf.borrow_mut() = None;
            unsafe { DestroyWindow(self.hwnd as HWND) };
        }
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        self.destroy();
    }
}

pub fn foreground() -> isize {
    unsafe { GetForegroundWindow() as isize }
}

pub fn force_foreground(hwnd: isize) {
    unsafe {
        let h = hwnd as HWND;
        let fg = GetForegroundWindow();
        let cur = GetCurrentThreadId();
        let other = if fg.is_null() { 0 } else { GetWindowThreadProcessId(fg, null_mut()) };
        let join = other != 0 && other != cur;
        if join {
            AttachThreadInput(other, cur, 1);
        }
        SetForegroundWindow(h);
        BringWindowToTop(h);
        SetFocus(h);
        if join {
            AttachThreadInput(other, cur, 0);
        }
        if GetForegroundWindow() != h {
            // Windows blocks background apps from taking focus; any key press lifts that. 0xE8 is an
            // unassigned key, so no app reacts to it.
            keybd_event(0xE8, 0, 0, 0);
            keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
            SetForegroundWindow(h);
            SetFocus(h);
            info!("focus fallback used, foreground ok: {}", GetForegroundWindow() == h);
        }
    }
}

pub fn has_focus(hwnd: isize) -> bool {
    unsafe { GetFocus() as isize == hwnd }
}

pub fn is_window(h: isize) -> bool {
    unsafe { IsWindow(h as HWND) != 0 }
}

pub fn set_foreground(h: isize) {
    unsafe { SetForegroundWindow(h as HWND) };
}

pub fn mouse_down() -> bool {
    unsafe { [1, 2, 4].iter().any(|k| GetAsyncKeyState(*k) as u16 & 0x8000 != 0) }
}

// -- which app is that? --------------------------------------------------------
pub fn window_pid(h: isize) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h as HWND, &mut pid) };
    pid
}

pub fn window_exe(h: isize) -> (u32, String) {
    let pid = window_pid(h);
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if p.is_null() {
            return (pid, String::new());
        }
        let mut buf = [0u16; 1024];
        let mut n = 1024;
        let ok = QueryFullProcessImageNameW(p, 0, buf.as_mut_ptr(), &mut n) != 0;
        CloseHandle(p);
        (pid, if ok { String::from_utf16_lossy(&buf[..n as usize]) } else { String::new() })
    }
}

pub fn process_alive(pid: u32) -> bool {
    unsafe {
        let p = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if p.is_null() {
            return GetLastError() == 5; // a protected game: it's there
        }
        let r = WaitForSingleObject(p, 0) == WAIT_TIMEOUT;
        CloseHandle(p);
        r
    }
}

/// Are these two windows on different screens?
pub fn on_other_screens(a: isize, b: isize) -> bool {
    unsafe { MonitorFromWindow(a as HWND, MONITOR_DEFAULTTONEAREST) != MonitorFromWindow(b as HWND, MONITOR_DEFAULTTONEAREST) }
}

/// Full-screen and borderless games: no title bar, covering the whole screen.
pub fn covers_screen(h: isize) -> bool {
    unsafe {
        let h = h as HWND;
        let mut r: RECT = std::mem::zeroed();
        if h.is_null() || IsIconic(h) != 0 || GetWindowRect(h, &mut r) == 0 {
            return false;
        }
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi) == 0 {
            return false;
        }
        let m = mi.rcMonitor;
        // (one row may be missing: see unstick.rs)
        r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom - 1 && GetWindowLongW(h, GWL_STYLE) as u32 & WS_CAPTION != WS_CAPTION
    }
}

const DESKTOP: [&str; 14] = ["", "explorer", "shellexperiencehost", "searchhost", "startmenuexperiencehost", "applicationframehost", "pythonw", "python", "echo", "echorust", "textinputhost", "lockapp", "echo rust", "echo-setup"];
const GENERIC: [&str; 19] = ["game", "application", "launcher", "client", "main", "app", "unity", "unityplayer", "unity player", "unrealgame", "unreal engine", "win64", "x64", "player", "start", "", " ", "-", "."];
const NOT_GAMES: &str = " brave chrome msedge firefox opera opera_gx vivaldi arc iexplore waterfox librewolf vlc mpc-hc64 mpc-hc mpc-be64 mpv potplayermini64 potplayermini wmplayer video.ui microsoft.media.player netflix plex kodi stremio spotify itunes applemusic discord discordptb discordcanary slack teams ms-teams zoom whatsapp telegram obs64 obs32 streamlabs|obs nvidia|app nvidia|overlay nvcontainer steam steamwebhelper epicgameslauncher eadesktop origin battle.net upc ubisoftconnect galaxyclient xboxpcapp gamebar riotclientservices riotclientux playnite.desktopapp code devenv notepad notepad++ winword excel powerpnt outlook acrobat photoshop afterfx premiere|pro resolve blender taskmgr mmc cmd powershell windowsterminal wt conhost claude chatgpt systemsettings snippingtool photos mspaint ";
const GAME_FOLDERS: [&str; 11] = ["\\steamapps\\common\\", "\\epic games\\", "\\xboxgames\\", "\\ea games\\", "\\ubisoft game launcher\\games\\", "\\gog games\\", "\\gog galaxy\\games\\", "\\riot games\\", "\\rockstar games\\", "\\battlestate games\\", "\\amazon games\\library\\"];

pub fn is_desktop(stem: &str) -> bool {
    DESKTOP.contains(&stem)
}

pub fn stem_of(path: &str) -> String {
    Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn is_game(path: &str, hwnd: isize, yes: &[String], no: &[String]) -> bool {
    let low = path.to_lowercase();
    let stem = stem_of(&low);
    if low.ends_with(".scr") {
        return false; // a screensaver is full screen, but not a game
    }
    if yes.contains(&stem) {
        return true;
    }
    if no.contains(&stem) || is_desktop(&stem) || NOT_GAMES.contains(&format!(" {} ", stem.replace(' ', "|"))) {
        return false;
    }
    GAME_FOLDERS.iter().any(|f| low.contains(f)) || covers_screen(hwnd)
}

macro_rules! re {
    ($s:expr) => {{
        static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        R.get_or_init(|| regex::Regex::new($s).unwrap())
    }};
}
pub(crate) use re;

/// Make a name safe and tidy for a folder or file name.
pub fn clean_name(t: &str) -> String {
    let t = re!("[™®©]").replace_all(t, "");
    let t = re!(r#"[<>:"/\\|?*\x00-\x1f]"#).replace_all(&t, " ");
    let t = re!(r"\s+").replace_all(&t, " ");
    let trim = |s: &str| s.trim_matches([' ', '.']).to_string();
    let mut t = trim(&trim(&t).chars().take(60).collect::<String>());
    if re!(r"(?i)^(con|prn|aux|nul|com[0-9¹²³]|lpt[0-9¹²³])$").is_match(&t) {
        t += " (app)"; // names Windows keeps for devices
    }
    t
}

fn from_exe_name(stem: &str) -> String {
    let s = re!(r"(?i)[-_ ]?(win64|win32|x64|x86)?[-_ ]?shipping$").replace(stem, "").into_owned();
    let s = re!(r"(?i)[-_ ](win64|win32|x64|x86|dx11|dx12|vulkan)$").replace(&s, "").into_owned();
    let mut out = String::new();
    let mut last = ' ';
    for c in s.chars() {
        // CamelCase becomes Camel Case
        if (last.is_ascii_lowercase() && c.is_ascii_uppercase()) || (last.is_ascii_alphabetic() && c.is_ascii_digit()) {
            out.push(' ');
        }
        out.push(c);
        last = c;
    }
    clean_name(&out.replace('_', " "))
}

pub fn is_java(stem: &str) -> bool {
    ["java", "javaw"].contains(&stem)
}

/// "Minecraft* 1.21.4 - Multiplayer (LAN)" is Minecraft.
fn java_name(title: &str) -> String {
    let t = title.split(" - ").next().unwrap_or("");
    clean_name(&re!(r"\*?\s+v?\d+(\.\w+|w\d+\w).*$").replace(t, ""))
}

/// "Moon River - frame 235155 - 238 fps" is Moon River: a running counter would make every clip a new game.
fn without_counters(title: &str) -> String {
    let t = re!(r"(?i)[\s\-–—|:,;(\[]*\b(?:fps\s*[:=]?\s*\d[\d.,]*|\d[\d.,]*\s*fps)\b(?:\s*[)\]])?").replace_all(title, "");
    // (frames and milliseconds only as a part of their own: "Key Frame 2" can be a name)
    let t = re!(r"(?i)(?:^|\s+[\-–—]|[|:,;(\[])\s*(?:frames?(?:\s*time)?\s*[:=#]?\s*\d[\d.,]*(?:\s*ms)?|\d[\d.,]*\s*(?:frames?|ms))\s*(?:[)\]]|$|(\s[\-–—]|[|:,;]))").replace_all(&t, "$1");
    let t = t.trim_matches([' ', '-', '–', '—', '|', ':', ',', ';']);
    if t.is_empty() { title.into() } else { t.into() }
}

/// The best name for an app from its .exe and window title.
pub fn name_from(path: &str, title: &str) -> String {
    let stem = stem_of(path);
    if is_desktop(&stem.to_lowercase()) {
        return "Desktop".into();
    }
    if is_java(&stem.to_lowercase()) {
        let n = java_name(title); // the .exe only says "OpenJDK Platform binary"
        return if n.is_empty() { "Java".into() } else { n };
    }
    let usable = |t: &str| !GENERIC.contains(&t.to_lowercase().as_str()) && !re!(r"(?i)bootstrap|shipping|launcher|crash|helper|\.exe$").is_match(t);
    for c in exe_info(path) {
        let c = clean_name(&c);
        if usable(&c) {
            return c;
        }
    }
    let t = clean_name(&without_counters(title));
    if usable(&t) && t.chars().count() <= 50 {
        return t;
    }
    let n = from_exe_name(&stem);
    if n.is_empty() { "Desktop".into() } else { n }
}

pub fn title(h: isize) -> String {
    let mut b = [0u16; 256];
    let n = unsafe { GetWindowTextW(h as HWND, b.as_mut_ptr(), 256) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}

pub fn app_name(h: isize) -> String {
    name_from(&window_exe(h).1, &title(h))
}

/// FileDescription and ProductName of an .exe (what Task Manager shows).
fn exe_info(path: &str) -> Vec<String> {
    use windows_sys::Win32::Storage::FileSystem::*;
    let mut out = vec![];
    unsafe {
        let p = wide(path);
        let size = GetFileVersionInfoSizeW(p.as_ptr(), null_mut());
        if size == 0 {
            return out;
        }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(p.as_ptr(), 0, size, buf.as_mut_ptr().cast()) == 0 {
            return out;
        }
        let query = |q: &str| -> Option<(*const u16, u32)> {
            let (mut v, mut n) = (null_mut(), 0u32);
            (VerQueryValueW(buf.as_ptr().cast(), wide(q).as_ptr(), &mut v, &mut n) != 0 && n > 0).then_some((v as *const u16, n))
        };
        let mut langs = vec![];
        if let Some((v, n)) = query("\\VarFileInfo\\Translation") {
            langs = std::slice::from_raw_parts(v, n as usize / 2).chunks_exact(2).map(|c| (c[0], c[1])).collect();
        }
        langs.extend([(0x0409, 0x04B0), (0x0409, 0x04E4), (0, 0x04B0)]);
        for key in ["FileDescription", "ProductName"] {
            for (l, c) in &langs {
                if let Some((v, n)) = query(&format!("\\StringFileInfo\\{l:04x}{c:04x}\\{key}")) {
                    let s = String::from_utf16_lossy(std::slice::from_raw_parts(v, n as usize));
                    out.push(s.trim_end_matches('\0').trim().to_string());
                    break;
                }
            }
        }
    }
    out
}

fn folder_key(n: &str) -> String {
    n.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect() // (letters of every alphabet)
}

/// base\name, reusing a folder for the same game even if it's written a little differently.
pub fn game_folder(base: &Path, name: &str) -> std::io::Result<PathBuf> {
    let key = folder_key(name);
    if !key.is_empty() {
        if let Ok(d) = std::fs::read_dir(base) {
            for e in d.flatten() {
                if e.file_type().is_ok_and(|t| t.is_dir()) && folder_key(&e.file_name().to_string_lossy()) == key {
                    return Ok(e.path());
                }
            }
        }
    }
    let n = clean_name(name);
    let p = base.join(if n.is_empty() { "Desktop" } else { &n });
    std::fs::create_dir_all(&p)?;
    Ok(p)
}

/// Hand the keyboard to the app on top if Windows gave it to a hidden window of ours at start.
pub fn give_back_focus() {
    unsafe {
        let me = GetCurrentProcessId();
        let fg = GetForegroundWindow();
        if fg.is_null() || window_pid(fg as isize) != me || IsWindowVisible(fg) != 0 {
            return;
        }
        let mut h = GetTopWindow(null_mut());
        while !h.is_null() {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            if window_pid(h as isize) != me && IsWindowVisible(h) != 0 && IsIconic(h) == 0 && ex & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) == 0 && GetWindowTextLengthW(h) > 0 {
                SetForegroundWindow(h);
                return;
            }
            h = GetWindow(h, GW_HWNDNEXT);
        }
    }
}

// -- folders and files ---------------------------------------------------------
pub const FOLDER_VIDEOS: GUID = GUID::from_u128(0x18989B1D_99B5_455B_841C_AB7C74E4DDFC);
pub const FOLDER_DESKTOP: GUID = GUID::from_u128(0xB4BFCC3A_DB2C_424C_B029_7FE99A87C641);

pub fn known_folder(id: &GUID) -> Option<PathBuf> {
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::SHGetKnownFolderPath;
    unsafe {
        let mut p = null_mut();
        if SHGetKnownFolderPath(id, 0, null_mut(), &mut p) != 0 {
            return None;
        }
        let n = (0..).take_while(|i| *p.offset(*i) != 0).count();
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
        CoTaskMemFree(p.cast());
        Some(s.into())
    }
}

/// Open a folder or web page the way double-clicking would.
pub fn open(what: &str) -> bool {
    #[cfg(not(feature = "ship"))]
    if std::env::var_os("ECHO_NO_OPEN").is_some() {
        info!("would open {}", what);
        return true;
    }
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let r = unsafe { ShellExecuteW(null_mut(), wide("open").as_ptr(), wide(what).as_ptr(), null(), null(), SW_SHOWNORMAL) };
    let ok = r as isize > 32;
    if !ok {
        crate::error!("couldn't open {what} ({})", r as isize);
    }
    ok
}

pub fn reveal(p: &Path) {
    #[cfg(not(feature = "ship"))]
    if std::env::var_os("ECHO_NO_OPEN").is_some() {
        info!("would open {}", p.display());
        return;
    }
    let _ = Command::new("explorer").raw_arg(format!("/select,\"{}\"", p.display())).spawn();
}

// -- the clipboard ---------------------------------------------------------------------
/// Put these (format, bytes) on the clipboard, in place of what's there.
fn copy(what: &[(u32, &[u8])]) -> Result<(), String> {
    use windows_sys::Win32::System::{DataExchange::*, Memory::*};
    unsafe {
        let mut open = false;
        for _ in 0..20 {
            open = OpenClipboard(null_mut()) != 0;
            if open {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15)); // (another program has it for a moment)
        }
        if !open {
            return Err("Another program is using the clipboard. Try again.".into());
        }
        EmptyClipboard();
        let mut ok = true;
        for (f, b) in what {
            let m = GlobalAlloc(GMEM_MOVEABLE, b.len());
            let p = if m.is_null() { null_mut() } else { GlobalLock(m) };
            if p.is_null() {
                ok = false;
                continue;
            }
            std::ptr::copy_nonoverlapping(b.as_ptr(), p.cast(), b.len());
            GlobalUnlock(m);
            if SetClipboardData(*f, m).is_null() {
                GlobalFree(m);
                ok = false;
            }
        }
        CloseClipboard();
        if ok { Ok(()) } else { Err("Windows didn't take it.".into()) }
    }
}

/// A picture the way every Windows program can paste it.
pub fn dib(im: &Image) -> Vec<u8> {
    let row = (im.w as usize * 3).div_ceil(4) * 4;
    let mut out = Vec::with_capacity(40 + row * im.h as usize);
    for v in [40, im.w, im.h, 1 | 24 << 16, 0, (row * im.h as usize) as i32, 3780, 3780, 0, 0] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for y in (0..im.h as usize).rev() {
        let from = out.len();
        for p in im.px[y * im.w as usize * 4..(y + 1) * im.w as usize * 4].chunks_exact(4) {
            out.extend_from_slice(&[p[2], p[1], p[0]]);
        }
        out.resize(from + row, 0);
    }
    out
}

pub fn copy_picture(dib: &[u8], png: Option<&[u8]>) -> Result<(), String> {
    use windows_sys::Win32::System::DataExchange::RegisterClipboardFormatW;
    let mut what = vec![];
    if let Some(p) = png {
        what.push((unsafe { RegisterClipboardFormatW(wide("PNG").as_ptr()) }, p));
    }
    what.push((8, dib)); // CF_DIB
    copy(&what)
}

pub fn copy_text(t: &str) -> Result<(), String> {
    let b: Vec<u8> = wide(t).iter().flat_map(|c| c.to_le_bytes()).collect();
    copy(&[(13, &b)]) // CF_UNICODETEXT
}

pub fn pasted_text() -> Option<String> {
    use windows_sys::Win32::System::{DataExchange::*, Memory::*};
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return None;
        }
        let m = GetClipboardData(13);
        let p = if m.is_null() { null_mut() } else { GlobalLock(m) } as *const u16;
        let out = (!p.is_null()).then(|| {
            let most = (GlobalSize(m) / 2).min(4096);
            let s = std::slice::from_raw_parts(p, most);
            let t = String::from_utf16_lossy(&s[..s.iter().position(|c| *c == 0).unwrap_or(most)]);
            GlobalUnlock(m);
            t
        });
        CloseClipboard();
        out
    }
}

pub fn drive_of(p: &Path) -> String {
    p.components().next().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).unwrap_or_default()
}

pub fn free_space(p: &Path) -> Option<u64> {
    let mut free = 0;
    unsafe { (windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(wide_path(p).as_ptr(), &mut free, null_mut(), null_mut()) != 0).then_some(free) }
}

/// A picture of the main screen, still the way Windows hands it over.
pub struct Snap(Surface);
unsafe impl Send for Snap {}

pub fn snap() -> Option<Snap> {
    let (w, h) = main_size();
    let s = surface(w, h)?;
    unsafe {
        let screen = GetDC(null_mut());
        let ok = BitBlt(s.dc, 0, 0, w, h, screen, 0, 0, SRCCOPY) != 0;
        ReleaseDC(null_mut(), screen);
        GdiFlush();
        ok.then_some(Snap(s))
    }
}

impl Snap {
    pub fn image(self) -> Image {
        let s = &self.0;
        let raw = unsafe { std::slice::from_raw_parts(s.bits, (s.w * s.h * 4) as usize) };
        let mut im = Image { w: s.w, h: s.h, px: raw.to_vec() };
        for p in im.px.chunks_exact_mut(4) {
            p.swap(0, 2);
            p[3] = 255;
        }
        im
    }
}

/// Return idle memory to Windows, so Echo stays small.
pub fn trim_memory() {
    unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) };
}

/// When the next step of an animation is due, if this one began at `t` and there should be one about every `ms`:
/// just after the screen has taken a picture. So each step is seen for equally long, and none is drawn that no
/// picture of the screen would show.
pub fn beat(t: std::time::Instant, ms: f64) -> std::time::Instant {
    use windows_sys::Win32::{Graphics::Dwm::*, System::Performance::*};
    let plain = t + std::time::Duration::from_secs_f64(ms / 1000.0);
    // SAFETY: plain calls that fill in what they're given.
    let (period, now, blank) = unsafe {
        let mut i: DWM_TIMING_INFO = std::mem::zeroed();
        i.cbSize = size_of::<DWM_TIMING_INFO>() as u32;
        let (mut f, mut q) = (0, 0);
        if DwmGetCompositionTimingInfo(null_mut(), &mut i) < 0 || QueryPerformanceFrequency(&mut f) == 0 || QueryPerformanceCounter(&mut q) == 0 {
            return plain;
        }
        let ms = 1000.0 / f as f64;
        #[cfg(not(feature = "ship"))]
        if let Some(hz) = std::env::var("ECHO_HZ").ok().and_then(|v| v.parse::<f64>().ok()) {
            i.qpcRefreshPeriod = (f as f64 / hz) as u64; // (tests: as if the screen were slower)
        }
        ({ i.qpcRefreshPeriod } as f64 * ms, q as f64 * ms, { i.qpcVBlank } as f64 * ms)
    };
    if !(1.5..60.0).contains(&period) || (blank - now).abs() > 1000.0 {
        return plain;
    }
    let every = (ms / period).round().max(1.0);
    let least = (now - t.elapsed().as_secs_f64() * 1000.0 + (every - 0.75) * period).max(now + 0.1);
    let next = blank + ((least - blank) / period).ceil() * period;
    std::time::Instant::now() + std::time::Duration::from_secs_f64((next - now).clamp(0.0, 100.0) / 1000.0)
}

/// Does Windows want to see animations? (Settings, Accessibility, Visual effects)
pub fn animations() -> bool {
    let mut on = 1i32;
    // SAFETY: fills in four bytes.
    unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut on).cast(), 0) == 0 || on != 0 }
}

/// Keep this thread's windows going until it's `until`.
pub fn wait_until(until: std::time::Instant) {
    // (an event that never comes: wait_event wants one)
    thread_local!(static NEVER: HANDLE = unsafe { CreateEventW(null(), 0, 0, null()) });
    loop {
        // SAFETY: plain calls on this thread's messages.
        unsafe {
            let mut m: MSG = std::mem::zeroed();
            while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        if std::time::Instant::now() >= until {
            return;
        }
        wait_event(NEVER.with(|h| *h), Some(until));
    }
}

/// Wait until something happens for this thread, `wake` is set, or it's `until`: exact to a fraction of a millisecond
/// when that's soon, for animations.
pub fn wait_event(wake: HANDLE, until: Option<std::time::Instant>) {
    use windows_sys::Win32::System::Threading::*;
    thread_local!(static CLOCK: HANDLE = unsafe { CreateWaitableTimerExW(null_mut(), null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS) });
    let left = until.map(|t| t.saturating_duration_since(std::time::Instant::now()));
    if left.is_some_and(|l| l.is_zero()) {
        return;
    }
    let mut ms = left.map_or(u32::MAX, |l| l.as_micros().div_ceil(1000).min(u32::MAX as u128 - 1) as u32);
    let (mut on, mut n) = ([wake, null_mut()], 1);
    let clock = CLOCK.with(|c| *c);
    if let Some(l) = left.filter(|l| l.as_millis() < 20 && !clock.is_null()) {
        let due = -((l.as_nanos() / 100).max(1) as i64);
        // SAFETY: the timer is this thread's own and lives as long as it.
        if unsafe { SetWaitableTimer(clock, &due, 0, None, null(), 0) } != 0 {
            (on[1], n, ms) = (clock, 2, ms + 5);
        }
    }
    // SAFETY: `n` valid handles.
    unsafe { MsgWaitForMultipleObjectsEx(n, on.as_ptr(), ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
}

/// Precise 1 ms timers while something moves; off again the moment nothing does.
pub struct FineTimer;
impl FineTimer {
    pub fn new() -> FineTimer {
        unsafe { windows_sys::Win32::Media::timeBeginPeriod(1) };
        FineTimer
    }
}
impl Drop for FineTimer {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::Media::timeEndPeriod(1) };
    }
}

// -- programs Echo starts ----------------------------------------------------------
pub struct Proc {
    child: Mutex<Child>,
    handle: isize,
    gently: AtomicU8, // how `end` works: 0 cuts it off, 1 lets it finish by itself, 2 it's finishing
}

static JOB: AtomicIsize = AtomicIsize::new(0);

impl Proc {
    /// Start a program without a window. `ours`: Windows ends it if Echo ever closes or crashes.
    pub fn start(cmd: &mut Command, flags: u32) -> std::io::Result<Arc<Proc>> {
        let child = cmd.creation_flags(NO_WINDOW | flags).spawn()?;
        let handle = child.as_raw_handle() as isize;
        unsafe {
            let mut job = JOB.load(SeqCst);
            if job == 0 {
                job = CreateJobObjectW(null(), null()) as isize;
                let mut i: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                i.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                SetInformationJobObject(job as HANDLE, JobObjectExtendedLimitInformation, (&i as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(), size_of_val(&i) as u32);
                if let Err(first) = JOB.compare_exchange(0, job, SeqCst, SeqCst) {
                    CloseHandle(job as HANDLE);
                    job = first;
                }
            }
            AssignProcessToJobObject(job as HANDLE, handle as HANDLE);
        }
        Ok(Arc::new(Proc { child: Mutex::new(child), handle, gently: 0.into() }))
    }
    pub fn stdin(&self) -> Option<ChildStdin> {
        self.child.lock().unwrap().stdin.take()
    }
    pub fn stdout(&self) -> Option<ChildStdout> {
        self.child.lock().unwrap().stdout.take()
    }
    pub fn alive(&self) -> bool {
        self.wait(0).is_none()
    }
    /// Its exit code, or None if it still runs after `ms`.
    pub fn wait(&self, ms: u32) -> Option<u32> {
        unsafe {
            if WaitForSingleObject(self.handle as HANDLE, ms) != WAIT_OBJECT_0 {
                return None;
            }
            let mut c = 0;
            GetExitCodeProcess(self.handle as HANDLE, &mut c);
            Some(c)
        }
    }
    /// Return the memory it doesn't use to Windows.
    pub fn trim_memory(&self) {
        unsafe { SetProcessWorkingSetSize(self.handle as HANDLE, usize::MAX, usize::MAX) };
    }
    pub fn kill(&self) {
        let _ = self.child.lock().unwrap().kill();
    }
    /// It works on the graphics card: cut off in the middle of that, now and then NVIDIA's driver reports an error
    /// (9 of 460 times; never when it could finish).
    pub fn on_card(&self) {
        self.gently.store(1, SeqCst);
    }
    /// It's not needed any more. One on the graphics card stops by itself once nobody reads what it writes
    /// (so close its pipe too); the others are cut off.
    pub fn end(self: &Arc<Self>) {
        match self.gently.compare_exchange(1, 2, SeqCst, SeqCst) {
            Err(0) => return self.kill(),
            Err(_) => return,
            Ok(_) => {}
        }
        let me = self.clone();
        std::thread::spawn(move || {
            if me.wait(2000).is_none() {
                me.kill();
            }
        });
    }
}

pub struct Output {
    pub ok: bool,
    pub code: u32,
    pub out: Vec<u8>,
    pub err: String,
}

/// Run a program to the end (or until `secs` have passed: then it's stopped, and that's an error).
pub fn run(exe: &Path, args: &[String], cwd: Option<&Path>, secs: f64) -> Result<Output, String> {
    run_at(exe, args, cwd, secs, 0)
}

pub fn run_at(exe: &Path, args: &[String], cwd: Option<&Path>, secs: f64, priority: u32) -> Result<Output, String> {
    use std::io::Read;
    let mut c = Command::new(exe);
    c.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    let p = Proc::start(&mut c, priority).map_err(|e| why(&e))?;
    let mut so = p.stdout().ok_or("no output")?;
    let mut se = p.child.lock().unwrap().stderr.take().ok_or("no output")?;
    let a = std::thread::spawn(move || {
        let mut b = vec![];
        let _ = so.read_to_end(&mut b);
        b
    });
    let b = std::thread::spawn(move || {
        let mut b = vec![];
        let _ = se.read_to_end(&mut b);
        b
    });
    let code = p.wait((secs * 1000.0).min(4e9) as u32);
    if code.is_none() {
        p.kill();
    }
    let (out, err) = (a.join().unwrap_or_default(), b.join().unwrap_or_default());
    let code = code.ok_or_else(|| format!("{} took too long", exe.display()))?;
    Ok(Output { ok: code == 0, code, out, err: String::from_utf8_lossy(&err).into_owned() })
}

pub fn args<const N: usize>(a: [&str; N]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

pub fn tail(s: &str, n: usize) -> String {
    let c: Vec<char> = s.chars().collect();
    c[c.len().saturating_sub(n)..].iter().collect()
}

// -- one Echo at a time --------------------------------------------------------------
pub fn first_copy() -> bool {
    unsafe {
        let n = wide(&format!("Local\\{}SingleInstance", instance().replace(' ', "")));
        let h = CreateMutexW(null(), 0, n.as_ptr());
        !(h.is_null() || GetLastError() == ERROR_ALREADY_EXISTS)
    }
}

fn again_name() -> Vec<u16> {
    wide(&format!("Local\\{}OpenedAgain", instance().replace(' ', "")))
}

pub fn tell_running_copy() -> bool {
    unsafe {
        let h = OpenEventW(EVENT_MODIFY_STATE, 0, again_name().as_ptr());
        if h.is_null() {
            return false;
        }
        SetEvent(h);
        CloseHandle(h);
        true
    }
}

pub fn on_opened_again(f: impl Fn() + Send + 'static) {
    std::thread::spawn(move || unsafe {
        let h = CreateEventW(null(), 0, 0, again_name().as_ptr());
        while !h.is_null() && WaitForSingleObject(h, INFINITE) == WAIT_OBJECT_0 {
            f();
        }
    });
}

pub fn message_box(text: &str) {
    unsafe { MessageBoxW(null_mut(), wide(text).as_ptr(), wide(APP).as_ptr(), MB_ICONINFORMATION | MB_SETFOREGROUND) };
}

// -- shortcuts -----------------------------------------------------------------------
fn named_vk(k: &str) -> Option<u32> {
    Some(match k {
        "space" => 0x20,
        "plus" => return char_vk('+'),
        "enter" => 0x0D,
        "tab" => 0x09,
        "backspace" => 0x08,
        "insert" => 0x2D,
        "delete" => 0x2E,
        "home" => 0x24,
        "end" => 0x23,
        "page up" => 0x21,
        "page down" => 0x22,
        "up" => 0x26,
        "down" => 0x28,
        "left" => 0x25,
        "right" => 0x27,
        "print screen" => 0x2C,
        "pause" => 0x13,
        "scroll lock" => 0x91,
        "esc" => 0x1B,
        "caps lock" => 0x14,
        "num lock" => 0x90,
        "menu" => 0x5D,
        "play/pause media" => 0xB3,
        "next track" => 0xB0,
        "previous track" => 0xB1,
        "stop media" => 0xB2,
        "volume up" => 0xAF,
        "volume down" => 0xAE,
        "volume mute" => 0xAD,
        // (the same signs as on other keys, but keys of their own)
        "num times" => 0x6A,
        "num plus" => 0x6B,
        "num minus" => 0x6D,
        "num point" => 0x6E,
        "num divide" => 0x6F,
        _ => return k.strip_prefix("num ").and_then(|n| n.parse().ok()).filter(|n| *n < 10).map(|n: u32| 0x60 + n),
    })
}

fn mod_bit(k: &str) -> Option<u32> {
    Some(match k.strip_prefix("left ").or(k.strip_prefix("right ")).unwrap_or(k) {
        "ctrl" | "control" => 2,
        "alt" | "alt gr" => 1,
        "shift" => 4,
        "windows" => 8,
        _ => return None,
    })
}

/// "ctrl+alt+c" as (modifiers, key), or None if it isn't something Windows knows.
pub fn parse_keys(hk: &str) -> Option<(u32, u32)> {
    let low = hk.to_lowercase();
    let parts: Vec<&str> = low.split('+').map(str::trim).collect();
    let (k, mods) = parts.split_last()?;
    let mut m = 0;
    for p in mods {
        m |= mod_bit(p)?;
    }
    if k.is_empty() || mod_bit(k).is_some() {
        return None;
    }
    if let Some(v) = named_vk(k) {
        return Some((m, v));
    }
    if let Some(n) = k.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
        return (1..=24).contains(&n).then_some((m, 0x6F + n));
    }
    let mut c = k.chars();
    let ch = c.next().filter(|_| c.next().is_none())?;
    Some((m, char_vk(ch)?))
}

fn char_vk(c: char) -> Option<u32> {
    let r = unsafe { VkKeyScanW(c as u32 as u16) };
    (r != -1 && (r >> 8) & 0xFF == 0).then_some(r as u32 & 0xFF)
}

type Fire = Arc<dyn Fn(&str) + Send + Sync>;

/// Shortcuts registered with Windows itself: they keep working while a game keeps the PC busy.
/// Ones Windows refuses (another app has them) are caught by a keyboard hook instead.
#[derive(Default)]
pub struct Hotkeys {
    thread: Option<(std::thread::JoinHandle<()>, u32)>,
}

struct Hook {
    keys: Vec<(u32, u32, String)>,
    fire: Option<Fire>,
    down: HashSet<u32>,
    /// Settings is listening for new keys: gets the shortcut once a key is let go
    listen: Option<Box<dyn FnOnce(String)>>,
}
thread_local! {
    static HOOK: RefCell<Hook> = RefCell::new(Hook { keys: vec![], fire: None, down: HashSet::new(), listen: None });
}

fn vk_mod(vk: u32) -> Option<(u32, &'static str)> {
    Some(match vk {
        0x11 | 0xA2 | 0xA3 => (2, "ctrl"),
        0x12 | 0xA4 | 0xA5 => (1, "alt"),
        0x10 | 0xA0 | 0xA1 => (4, "shift"),
        0x5B | 0x5C => (8, "windows"),
        _ => return None,
    })
}

fn vk_name(vk: u32) -> Option<String> {
    const NAMES: [&str; 33] = ["num times", "num plus", "num minus", "num point", "num divide", "space", "enter", "tab", "backspace", "insert", "delete", "home", "end", "page up", "page down", "up", "down", "left", "right", "print screen", "pause", "scroll lock", "esc", "caps lock", "num lock", "menu", "play/pause media", "next track", "previous track", "stop media", "volume up", "volume down", "volume mute"];
    if let Some(n) = NAMES.iter().find(|n| named_vk(n) == Some(vk)) {
        return Some(n.to_string());
    }
    if (0x70..=0x87).contains(&vk) {
        return Some(format!("f{}", vk - 0x6F));
    }
    if (0x60..=0x69).contains(&vk) {
        return Some(format!("num {}", vk - 0x60));
    }
    let c = unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_CHAR) } & 0x7FFF;
    char::from_u32(c).filter(|c| !c.is_control()).map(|c| if c == '+' { "plus".into() } else { c.to_lowercase().to_string() })
}

unsafe extern "system" fn hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == 0 {
        let k = &*(l as *const KBDLLHOOKSTRUCT);
        let vk = k.vkCode;
        if vk != 0xE8 {
            let up = w as u32 == WM_KEYUP || w as u32 == WM_SYSKEYUP;
            HOOK.with(|h| {
                let mut h = h.borrow_mut();
                if !up {
                    // a key let go while the PC was locked (Windows+L) never told us so
                    h.down.retain(|v| *v == vk || GetAsyncKeyState(*v as i32) < 0);
                    let first = h.down.insert(vk);
                    if first && h.fire.is_some() {
                        let mods = h.down.iter().filter_map(|v| vk_mod(*v)).fold(0, |a, m| a | m.0);
                        if let Some((_, _, name)) = h.keys.iter().find(|(m, v, _)| *v == vk && *m == mods) {
                            h.fire.as_ref().unwrap()(name);
                        }
                    }
                } else if h.down.contains(&vk) {
                    if h.listen.is_some() {
                        let mut names: Vec<String> = ["ctrl", "alt", "shift", "windows"].iter().filter(|n| h.down.iter().any(|v| vk_mod(*v).is_some_and(|m| m.1 == **n))).map(|n| n.to_string()).collect();
                        let mut rest: Vec<String> = h.down.iter().filter(|v| vk_mod(**v).is_none()).filter_map(|v| vk_name(*v)).collect();
                        rest.sort();
                        names.extend(rest);
                        if let Some(f) = h.listen.take() {
                            f(names.join("+"));
                            PostQuitMessage(0);
                        }
                    }
                    h.down.remove(&vk);
                }
            });
        }
    }
    CallNextHookEx(null_mut(), code, w, l)
}

unsafe fn pump(ids: &HashMap<usize, String>, fire: Option<&Fire>) {
    let mut m: MSG = std::mem::zeroed();
    while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
        if m.message == WM_HOTKEY {
            if let (Some(k), Some(f)) = (ids.get(&m.wParam), fire) {
                f(k);
            }
        }
        DispatchMessageW(&m);
    }
}

impl Hotkeys {
    /// Take over `wanted` (dropping the ones from before). Returns the ones that can't be used at all.
    pub fn start(&mut self, wanted: Vec<String>, fire: Fire) -> Vec<String> {
        self.stop();
        if wanted.is_empty() {
            return vec![];
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let t = std::thread::spawn(move || unsafe {
            let mut m: MSG = std::mem::zeroed();
            PeekMessageW(&mut m, null_mut(), WM_USER, WM_USER, PM_NOREMOVE); // (so messages can already reach us)
            let (mut ids, mut bad, mut hooked) = (HashMap::new(), vec![], vec![]);
            for (n, hk) in wanted.into_iter().enumerate() {
                match parse_keys(&hk) {
                    None => bad.push(hk),
                    Some((mo, vk)) => {
                        if RegisterHotKey(null_mut(), n as i32 + 1, mo | MOD_NOREPEAT, vk) != 0 {
                            ids.insert(n + 1, hk);
                        } else {
                            hooked.push((mo, vk, hk));
                        }
                    }
                }
            }
            let mut hh = null_mut();
            if !hooked.is_empty() {
                info!("Windows didn't take {:?}: using the keyboard hook for those", hooked.iter().map(|h| &h.2).collect::<Vec<_>>());
                HOOK.with(|h| {
                    let mut h = h.borrow_mut();
                    h.keys = hooked;
                    h.fire = Some(fire.clone());
                });
                hh = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), GetModuleHandleW(null()), 0);
            }
            let _ = tx.send((GetCurrentThreadId(), bad));
            pump(&ids, Some(&fire));
            for n in ids.keys() {
                UnregisterHotKey(null_mut(), *n as i32);
            }
            if !hh.is_null() {
                UnhookWindowsHookEx(hh);
            }
        });
        match rx.recv_timeout(std::time::Duration::from_secs(3)) {
            Ok((tid, bad)) => {
                self.thread = Some((t, tid));
                bad
            }
            Err(_) => vec![],
        }
    }

    pub fn stop(&mut self) {
        if let Some((t, tid)) = self.thread.take() {
            unsafe { PostThreadMessageW(tid, WM_QUIT, 0, 0) };
            let _ = t.join();
        }
    }
}

/// Listen for the next shortcut pressed anywhere, and hand it over as "ctrl+alt+c".
/// Returns a way to stop listening.
pub fn listen_keys(done: impl FnOnce(String) + Send + 'static) -> impl Fn() {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || unsafe {
        HOOK.with(|h| h.borrow_mut().listen = Some(Box::new(done)));
        let hh = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), GetModuleHandleW(null()), 0);
        let _ = tx.send(GetCurrentThreadId());
        pump(&HashMap::new(), None);
        UnhookWindowsHookEx(hh);
    });
    let tid = rx.recv().unwrap_or(0);
    move || unsafe {
        PostThreadMessageW(tid, WM_QUIT, 0, 0);
    }
}

/// A 1-pixel, almost invisible window, flickered only while the screen capture gets no pictures: Windows
/// sends one only when something on the screen changes, so on a still screen the recording would stall.
pub struct Nudger {
    pub on: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl Nudger {
    pub fn new(x: i32, y: i32) -> Nudger {
        let n = Nudger { on: Default::default(), stop: Default::default() };
        let (on, stop) = (n.on.clone(), n.stop.clone());
        std::thread::spawn(move || unsafe {
            let ex = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
            let h = CreateWindowExW(ex, wide("Static").as_ptr(), wide("").as_ptr(), WS_POPUP, x, y, 1, 1, null_mut(), null_mut(), null_mut(), null());
            if h.is_null() {
                return;
            }
            let (mut m, mut shown, mut a, mut tick): (MSG, bool, u8, u32) = (std::mem::zeroed(), false, 1, 0);
            while !stop.load(SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(50));
                while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&m);
                }
                if on.load(SeqCst) {
                    a = 3 - a; // 1/255 and 2/255: invisible, but the screen has changed
                    SetLayeredWindowAttributes(h, 0, a, LWA_ALPHA);
                    // In front of everything, also of what opened since: a full-screen OpenGL game goes around the
                    // screen capture (no pictures at all) until something is over it.
                    if !shown || tick % 10 == 0 {
                        SetWindowPos(h, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
                        shown = true;
                    }
                    tick += 1;
                } else if shown {
                    ShowWindow(h, SW_HIDE);
                    shown = false;
                }
            }
            DestroyWindow(h);
        });
        n
    }
}

impl Drop for Nudger {
    fn drop(&mut self) {
        self.stop.store(true, SeqCst);
    }
}

/// The app's name for its window and "already running" check. Test copies get their own, so they never meet the
/// Echo someone is using.
pub fn instance() -> String {
    #[cfg(not(feature = "ship"))]
    if let Ok(t) = std::env::var("ECHO_TEST_ID") {
        return format!("{APP} {t}");
    }
    APP.to_string()
}

#[cfg(test)]
mod checks {
    use super::*;

    #[test]
    fn games_in_other_alphabets_get_their_own_folder() {
        for (a, b) in [("Герои 3", "Ведьмак 3"), ("三國志 14", "信長の野望 14"), ("Pokémon 2", "Pokmon 2")] {
            assert_ne!(folder_key(a), folder_key(b), "{a}, {b}");
        }
        for (a, b) in [("Half-Life 2", "half life 2"), ("DOOM™ Eternal", "Doom Eternal"), ("Ведьмак 3", "ВЕДЬМАК: 3")] {
            assert_eq!(folder_key(a), folder_key(b), "{a}, {b}");
        }
    }

    #[test]
    fn every_key_is_registered_as_itself() {
        for vk in (0x60..=0x6B).chain(0x6D..=0x6F).chain(0x70..=0x87).chain(0x30..=0x39).chain(0x41..=0x5A) {
            let name = vk_name(vk).unwrap_or_default();
            assert_eq!(parse_keys(&format!("ctrl+alt+{name}")), Some((3, vk)), "{vk:#x} is called {name:?}");
        }
    }

    #[test]
    fn java_games_are_named_by_their_window() {
        let n = |t| name_from("C:\\x\\javaw.exe", t);
        for t in ["Minecraft 26.4.1 - Singleplayer", "Minecraft* 1.21.4 - Multiplayer (LAN)", "Minecraft", "Minecraft 26w14a", "Minecraft* 1.21"] {
            assert_eq!(n(t), "Minecraft");
        }
        assert_eq!(n("Project Zomboid"), "Project Zomboid");
        assert_eq!(n(""), "Java");
    }
}

#[cfg(test)]
mod name_tests {
    #[test]
    fn counters_are_not_part_of_a_name() {
        for (title, name) in [
            ("Moon River - frame 235155 - 238 fps", "Moon River"),
            ("Moon River - frame 997950 - 240 fps", "Moon River"),
            ("Moon River - 238 fps - frame 12", "Moon River"),
            ("Moon River", "Moon River"),
            ("Dolphin | FPS: 59.94 | Zelda", "Dolphin  Zelda"),
            ("Some Game (60 FPS)", "Some Game"),
            ("Some Game 2 - 16.6 ms", "Some Game 2"),
            ("Some Game [frame: 77]", "Some Game"),
            ("144 fps - Some Game", "Some Game"),
            // names, not counters
            ("Key Frame 2", "Key Frame 2"),
            ("Portal 2", "Portal 2"),
            ("Half-Life 2", "Half-Life 2"),
            ("FPS Chess", "FPS Chess"),
            ("Frame 313", "Frame 313"),
            ("Final Fantasy XIV: A Realm Reborn", "Final Fantasy XIV: A Realm Reborn"),
            ("60 FPS", "60 FPS"),
            ("", ""),
        ] {
            let got = super::without_counters(title);
            assert_eq!(super::clean_name(&got), super::clean_name(name), "{title}");
        }
        assert_eq!(super::name_from(r"C:\none\moon-river-game.exe", "Moon River - frame 235155 - 238 fps"), "Moon River");
    }
}
