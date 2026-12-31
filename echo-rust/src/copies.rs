// Echo - Copyright (C) 2026 Echocapture and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Small pictures of your captures, kept on this PC's own drive: the captures may be on a slow one.
use crate::config::*;
use crate::img::{self, Image};
use crate::{info, media};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use windows::Win32::Foundation::GENERIC_WRITE;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows_core::HSTRING;

type Key = (u64, u64); // which file, and when it was made

pub struct Copies {
    dir: PathBuf,
    have: Mutex<Option<HashMap<Key, u32>>>, // …and how long it is, in ms
}

fn hash(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01b3))
}
fn of_path(p: &Path) -> u64 {
    hash(p.to_string_lossy().to_lowercase().as_bytes())
}
fn name((p, t): Key, ms: u32) -> String {
    format!("{p:016x}-{t:016x}-{ms}.jpg")
}

impl Copies {
    pub fn new(dir: PathBuf) -> Copies {
        Copies { dir, have: Mutex::new(None) }
    }

    fn with<R>(&self, f: impl FnOnce(&mut HashMap<Key, u32>) -> R) -> R {
        let mut have = self.have.lock().unwrap();
        f(have.get_or_insert_with(|| {
            let read = |n: &str| {
                let mut i = n.strip_suffix(".jpg")?.split('-');
                let mut hex = || u64::from_str_radix(i.next()?, 16).ok();
                Some(((hex()?, hex()?), i.next()?.parse().ok()?))
            };
            std::fs::read_dir(&self.dir).into_iter().flatten().flatten().filter_map(|e| read(&e.file_name().to_string_lossy())).collect()
        }))
    }

    pub fn has(&self, p: &Path, mtime: f64) -> bool {
        self.with(|h| h.contains_key(&(of_path(p), mtime.to_bits())))
    }

    /// The picture, and how long the video is.
    pub fn get(&self, p: &Path, mtime: f64) -> Option<(Image, f64)> {
        let k = (of_path(p), mtime.to_bits());
        let ms = self.with(|h| h.get(&k).copied())?;
        match img::open(&self.dir.join(name(k, ms))) {
            Ok(im) => Some((im, ms as f64 / 1000.0)),
            Err(_) => {
                self.with(|h| h.remove(&k));
                None
            }
        }
    }

    pub fn put(&self, p: &Path, mtime: f64, im: &Image, dur: f64) {
        let (k, ms) = ((of_path(p), mtime.to_bits()), (dur * 1000.0) as u32);
        let r = std::fs::create_dir_all(&self.dir).map_err(|e| why(&e)).and_then(|_| write_whole(&self.dir.join(name(k, ms)), |tmp| write_jpeg(im, tmp).map_err(|e| e.to_string())));
        match r {
            Ok(()) => self.with(|h| h.insert(k, ms)).filter(|old| *old != ms).into_iter().for_each(|old| self.drop_file(k, old)),
            Err(e) => info!("couldn't keep a small picture: {e}"),
        }
    }

    fn drop_file(&self, k: Key, ms: u32) {
        let _ = std::fs::remove_file(self.dir.join(name(k, ms)));
    }

    fn drop_where(&self, f: impl Fn(&Key) -> bool) {
        let gone: Vec<(Key, u32)> = self.with(|h| h.extract_if(|k, _| f(k)).collect());
        gone.into_iter().for_each(|(k, ms)| self.drop_file(k, ms));
    }

    /// The capture is gone, or another one has its name now.
    pub fn forget(&self, p: &Path) {
        let p = of_path(p);
        self.drop_where(|k| k.0 == p);
    }

    pub fn renamed(&self, old: &Path, new: &Path, mtime: f64) {
        let (a, b) = ((of_path(old), mtime.to_bits()), (of_path(new), mtime.to_bits()));
        if let Some(ms) = self.with(|h| h.remove(&a)) {
            if std::fs::rename(self.dir.join(name(a, ms)), self.dir.join(name(b, ms))).is_ok() {
                self.with(|h| h.insert(b, ms));
            }
        }
    }

    /// Only those of captures that are still there. (Nothing found: the drive may just be unplugged.)
    pub fn tidy(&self, files: &media::Files) {
        if !files.is_empty() {
            let there: HashSet<u64> = files.iter().map(|f| of_path(&f.1)).collect();
            self.drop_where(|k| !there.contains(&k.0));
        }
    }
}

fn write_jpeg(im: &Image, path: &Path) -> windows_core::Result<()> {
    // SAFETY: closed again on the same thread, once everything made in between is gone. (Else each new thread
    // that comes here would leave some of Windows' things behind.)
    unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED);
        let r = encode(im, path);
        if com.is_ok() {
            CoUninitialize();
        }
        r
    }
}

fn encode(im: &Image, path: &Path) -> windows_core::Result<()> {
    let bgr: Vec<u8> = im.px.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]].map(|v| (v as u32 * p[3] as u32 / 255) as u8)) // (black under see-through ones)
        .collect();
    // SAFETY: plain calls on objects of this thread; `bgr` holds `im.h` rows of `im.w` pixels.
    unsafe {
        let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let to = f.CreateStream()?;
        to.InitializeFromFilename(&HSTRING::from(path), GENERIC_WRITE.0)?;
        let e = f.CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())?;
        e.Initialize(&to, WICBitmapEncoderNoCache)?;
        let (mut frame, mut bag) = (None, None);
        e.CreateNewFrame(&mut frame, &mut bag)?;
        let frame = frame.ok_or_else(windows_core::Error::empty)?;
        frame.Initialize(bag.as_ref())?;
        frame.SetSize(im.w as u32, im.h as u32)?;
        frame.SetPixelFormat(&mut GUID_WICPixelFormat24bppBGR.clone())?;
        frame.WritePixels(im.h as u32, im.w as u32 * 3, &bgr)?;
        frame.Commit()?;
        e.Commit()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_and_let_go() {
        let dir = std::env::temp_dir().join(format!("echo-copies-{}", std::process::id()));
        let c = Copies::new(dir.clone());
        let mut im = Image::new(720, 405, [30, 90, 200, 255]);
        im.rect(0, 0, 360, 405, [220, 40, 10, 255]);
        let (a, b) = (Path::new("F:\\Game\\one.mp4"), Path::new("F:\\Game\\two.mp4"));
        c.put(a, 5.25, &im, 12.5);
        assert!(c.has(Path::new("f:\\game\\ONE.mp4"), 5.25) && !c.has(a, 6.0) && !c.has(b, 5.25));
        let c = Copies::new(dir.clone()); // (as after a restart)
        let (back, dur) = c.get(a, 5.25).unwrap();
        assert_eq!((back.w, back.h, dur), (720, 405, 12.5));
        for (x, want) in [(100, [220, 40, 10]), (600, [30, 90, 200])] {
            let p = back.get(x, 200);
            assert!((0..3).all(|i| (p[i] as i32 - want[i]).abs() < 6), "{p:?}");
        }
        c.renamed(a, b, 5.25);
        assert!(!c.has(a, 5.25) && c.get(b, 5.25).is_some());
        c.tidy(&vec![]);
        assert!(c.has(b, 5.25));
        c.tidy(&vec![(1.0, a.into())]);
        assert!(!c.has(b, 5.25) && std::fs::read_dir(&dir).unwrap().count() == 0);
        let _ = std::fs::remove_dir_all(dir);
    }
}
