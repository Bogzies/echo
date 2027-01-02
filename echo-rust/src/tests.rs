// Echo - Copyright (C) 2026 Bogzies and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Only in the test build: lets a test program ask the running Echo what it's showing.
use crate::app::App;
use crate::config::*;
use serde_json::json;

/// WM_TEST: 1 = write what's on show to <data>\state.json; 2 = start as if a second copy was opened;
/// 3 = the tray menu at the mouse; 10.. = tray commands.
pub fn command(a: &mut App, n: u32) {
    match n {
        1 => {
            let mut ov = serde_json::Value::Null;
            a.with_ov(|o, _| ov = o.describe());
            let st = json!({"ov": ov, "toasts": a.toasts.titles(), "card": a.toasts.card(), "capturing": a.capturing, "rec": a.rec.rec_start(), "status": a.rec.status(), "encoder": a.rec.encoder(),
                "buffered": a.rec.buffered_seconds(now()), "saving": a.saving, "cfg": a.cfg.0, "pending": a.pending, "tray_menu": a.tray_menu.as_ref().map(|t| t.describe()), "scale": a.scale});
            let _ = write_whole(&data().join("state.json"), |t| std::fs::write(t, st.to_string()).map_err(|e| e.to_string()));
        }
        2 => a.tray_open_menu(),
        3 => crate::tray::TrayMenu::toggle(a),
        4 => a.tray_open_settings(),
        5 => a.quit(),
        6 => a.check_updates(),
        7 => a.whats_new(),
        8 => dump(),
        _ => {}
    }
}

/// Every window's picture as <data>\dump\<number>.png, and where they are in list.json.
fn dump() {
    let dir = data().join("dump");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    let mut list = vec![];
    crate::win::LAYERS.with(|v| {
        v.borrow_mut().retain(|l| l.upgrade().is_some());
        for l in v.borrow().iter().filter_map(|l| l.upgrade()).filter(|l| l.alive.get() && l.size.get().0 > 0) {
            let (w, h) = l.size.get();
            let mut im = crate::img::Image::new(w, h, [0; 4]);
            l.pixels(w, h, |p| {
                for (d, s) in im.px.chunks_exact_mut(4).zip(p.chunks_exact(4)) {
                    let a = s[3] as u32;
                    if a > 0 {
                        for i in 0..3 {
                            d[i] = (s[2 - i] as u32 * 255 / a).min(255) as u8;
                        }
                        d[3] = s[3];
                    }
                }
            });
            let _ = crate::img::write_png(&im, &dir.join(format!("{}.png", l.hwnd)));
            list.push(json!({"win": l.hwnd, "x": l.x.get(), "y": l.y.get(), "alpha": l.alpha.get(), "w": w, "h": h}));
        }
    });
    let _ = std::fs::write(dir.join("list.json"), json!(list).to_string());
}

/// EchoRust.exe --recorder <settings.json> <ffmpeg>: only the recorder, driven line by line (JSON in, JSON out).
pub fn recorder() {
    use std::io::{BufRead, Write};
    let a: Vec<String> = std::env::args().skip(2).collect();
    let v: serde_json::Value = serde_json::from_str(&a[0]).unwrap();
    let mut cfg = Cfg::load();
    for (k, v) in v.as_object().unwrap() {
        cfg.set(k, v.clone());
    }
    let r = crate::recorder::Recorder::new(&cfg, std::path::Path::new(&a[1]));
    for l in std::io::stdin().lock().lines().map_while(Result::ok) {
        let q: serde_json::Value = serde_json::from_str(&l).unwrap();
        let (s, f) = (|i: usize| q[i].as_str().unwrap_or("").to_string(), |i: usize| q[i].as_f64().unwrap_or(0.0));
        let ans = match s(0).as_str() {
            "start" => { r.start(); json!(null) }
            "stop" => { r.stop(); json!(null) }
            "details" => r.details(),
            "status" => json!(r.status()),
            "clock" => { CLOCK_SET.store(f(1) as i64, std::sync::atomic::Ordering::SeqCst); json!(now()) }
            "segments" => json!(r.segments()),
            "buffer" => { r.set_buffer(std::path::Path::new(&s(1)), f(2)); json!(null) }
            "export" => match r.export(f(1), f(2), std::path::Path::new(&s(3))) { Ok(d) => json!(d), Err(e) => json!({"error": e}) },
            "frame" => match r.frame_at(f(1), std::path::Path::new(&s(2))) { Ok(()) => json!(true), Err(e) => json!({"error": e}) },
            x => json!({"error": format!("what is {x}?")}),
        };
        println!("{ans}");
        let _ = std::io::stdout().flush();
    }
    r.stop();
}
