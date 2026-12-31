// Echo - Copyright (C) 2026 Echocapture and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! How loud a clip is along its length: the lines Edit draws under it. They're worked out once, right after a clip is
//! saved, and kept: reading the sound out of a big clip takes as long as reading all of it, half a minute from a USB
//! hard drive.
use crate::config::*;
use crate::info;
use crate::win::Proc;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

const RATE: usize = 8000;
const PER_SEC: usize = 20; // values kept for each second
const KEPT: usize = 1000; // clips
const BELOW_NORMAL: u32 = 0x4000;

/// For each sound, the loudest moment of every 1/20 second: the square root (as it's drawn), 0 to 255.
#[derive(Clone, Default)]
pub struct Lines {
    pub tracks: Vec<Vec<u8>>,
    pub done: bool,
}

impl Lines {
    /// `n` values from 0 to 1 over the whole length; fewer while the clip is still being read.
    pub fn bars(&self, n: usize, dur: f64) -> Vec<Vec<f32>> {
        let all = (dur * PER_SEC as f64).max(1.0);
        let at = |i: usize| (i as f64 * all / n as f64) as usize;
        let bar = |t: &Vec<u8>, i: usize| {
            let (a, b) = (at(i).min(t.len()), at(i + 1).max(at(i) + 1).min(t.len()));
            t[a..b].iter().max().map_or(0.0, |v| (*v as f32 / 255.0).powi(2))
        };
        self.tracks.iter().map(|t| (0..n).filter(|i| self.done || at(i + 1) <= t.len()).map(|i| bar(t, i)).collect()).collect()
    }

    fn pack(&self) -> Vec<u8> {
        let n = self.tracks.iter().map(Vec::len).min().unwrap_or(0);
        let mut out = vec![b'E', 1, self.tracks.len() as u8];
        self.tracks.iter().for_each(|t| out.extend_from_slice(&t[..n]));
        out
    }

    fn unpack(b: &[u8], tracks: usize) -> Option<Lines> {
        let b = b.strip_prefix(&[b'E', 1, tracks as u8])?;
        if tracks == 0 || b.is_empty() || b.len() % tracks != 0 {
            return None;
        }
        Some(Lines { tracks: b.chunks_exact(b.len() / tracks).map(<[u8]>::to_vec).collect(), done: true })
    }
}

fn folder() -> PathBuf {
    data().join("sound lines")
}

/// Where a clip's lines are kept. By size and time, not by name: they stay right when it's renamed or moved.
fn place(clip: &Path) -> Option<PathBuf> {
    let m = clip.metadata().ok()?;
    let t = m.modified().ok()?.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    Some(folder().join(format!("{}-{}", m.len(), t.as_millis())))
}

fn keep(at: &Path, l: &Lines) {
    let dir = folder();
    let r = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(at, l.pack()));
    if let Err(e) = r {
        info!("could not keep a clip's sound lines: {}", why(&e));
        return;
    }
    let mut all: Vec<_> = std::fs::read_dir(&dir).into_iter().flatten().flatten().filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
    if all.len() > KEPT {
        all.sort();
        all.iter().take(all.len() - KEPT).for_each(|e| drop(std::fs::remove_file(&e.1)));
    }
}

/// Read them from a video, telling `now` about each new bit. Not `done` if that went wrong on the way.
fn read(ff: &Path, src: &Path, split: bool, dur: f64, mut now: impl FnMut(&Lines)) -> Lines {
    let n = if split { 2 } else { 1 };
    let mut l = Lines { tracks: vec![vec![]; n], done: false };
    let tidy = "aresample=48000:async=1:first_pts=0,aresample=8000,aformat=sample_fmts=s16:channel_layouts=mono";
    // (both in one go: each needs the whole file read)
    let f = if split { format!("[0:a:1]{tidy}[p];[0:a:2]{tidy}[v];[p][v]join=inputs=2:channel_layout=stereo:map=0.0-FL|1.0-FR[o]") } else { format!("[0:a:0]{tidy}[o]") };
    let mut c = Command::new(ff);
    c.args(["-hide_banner", "-v", "error", "-i"]).arg(src).args(["-filter_complex", &f, "-map", "[o]", "-f", "s16le", "-"]);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let Ok(p) = Proc::start(&mut c, BELOW_NORMAL) else { return l };
    let Some(mut pipe) = p.stdout() else { return l };
    let step = RATE / PER_SEC * n * 2; // bytes for one value of each
    let (mut buf, mut have) = (vec![0u8; step * PER_SEC], 0);
    loop {
        match pipe.read(&mut buf[have..]) {
            Ok(0) | Err(_) => break,
            Ok(k) => have += k,
        }
        let whole = have / step * step;
        for part in buf[..whole].chunks_exact(step) {
            let mut top = [0u16; 2];
            for s in part.chunks_exact(2 * n) {
                for (t, b) in top.iter_mut().zip(s.chunks_exact(2)) {
                    *t = (*t).max(i16::from_le_bytes([b[0], b[1]]).unsigned_abs());
                }
            }
            for (t, v) in l.tracks.iter_mut().zip(top) {
                t.push(((v as f32 / 32768.0).sqrt() * 255.0).round() as u8);
            }
        }
        if whole > 0 {
            buf.copy_within(whole..have, 0);
            have -= whole;
            now(&l);
            #[cfg(not(feature = "ship"))]
            if let Some(ms) = std::env::var("ECHO_SLOW_DISK").ok().and_then(|v| v.parse().ok()) {
                std::thread::sleep(Duration::from_millis(ms)); // (tests: a slow drive)
            }
        }
    }
    let ok = p.wait(5000) == Some(0);
    p.kill();
    l.done = ok && l.tracks[0].len() as f64 >= dur * PER_SEC as f64 * 0.9;
    l
}

/// A clip was just saved: work its lines out now, from `src` (the same video, on a quicker drive or still in memory).
pub fn prepare(ff: &Path, src: &Path, clip: &Path, split: bool, dur: f64) {
    let Some(at) = place(clip) else { return };
    let t = Instant::now();
    let l = read(ff, src, split, dur, |_| ());
    if l.done {
        keep(&at, &l);
        info!("sound lines ready in {:.1} s", t.elapsed().as_secs_f64());
    }
}

type Reading = Arc<Mutex<(Lines, bool)>>; // the lines so far, and whether it's over
static BUSY: Mutex<Option<HashMap<PathBuf, Reading>>> = Mutex::new(None);

/// A clip's lines, from what was kept or from the clip itself: then `show` gets them bit by bit.
pub fn find(ff: &Path, clip: &Path, split: bool, dur: f64, mut show: impl FnMut(Lines)) {
    let Some(at) = place(clip) else { return };
    if let Some(l) = std::fs::read(&at).ok().and_then(|b| Lines::unpack(&b, if split { 2 } else { 1 })) {
        return show(l);
    }
    // (one reader for a clip, also when Edit is closed and opened again meanwhile)
    let reading = {
        let mut busy = BUSY.lock().unwrap();
        let busy = busy.get_or_insert_default();
        busy.entry(at.clone()).or_insert_with(|| {
            let r = Reading::default();
            let (ff, clip, to) = (ff.to_path_buf(), clip.to_path_buf(), r.clone());
            std::thread::spawn(move || {
                let mut last = Instant::now();
                let l = read(&ff, &clip, split, dur, |l| {
                    if last.elapsed().as_millis() >= 100 {
                        last = Instant::now();
                        to.lock().unwrap().0 = l.clone();
                    }
                });
                if l.done {
                    keep(&at, &l);
                }
                *to.lock().unwrap() = (Lines { done: true, ..l }, true);
                BUSY.lock().unwrap().get_or_insert_default().remove(&at);
            });
            r
        }).clone()
    };
    let mut seen = 0;
    for i in 0.. {
        std::thread::sleep(Duration::from_millis(if i < 10 { 30 } else { 200 }));
        let (l, over) = reading.lock().unwrap().clone();
        let n = l.tracks.first().map_or(0, Vec::len);
        if over || (i >= 10 && n > seen) {
            seen = n;
            show(l);
        }
        if over {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_survive_being_kept() {
        let l = Lines { tracks: vec![vec![0, 128, 255, 10], vec![7; 4]], done: true };
        let back = Lines::unpack(&l.pack(), 2).unwrap();
        assert_eq!(back.tracks, l.tracks);
        assert!(Lines::unpack(&l.pack(), 1).is_none() && Lines::unpack(b"E\x01\x02", 2).is_none() && Lines::unpack(b"", 1).is_none());
        let b = back.bars(2, 0.2);
        assert_eq!((b[0].len(), b[0][1]), (2, 1.0));
        assert_eq!(back.bars(8, 0.2)[0].len(), 8); // (more bars than values)
        let half = Lines { done: false, ..back };
        assert_eq!(half.bars(4, 0.4)[0].len(), 2); // (only as far as it's been read)
    }
}
