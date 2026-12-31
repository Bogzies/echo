// Echo - Copyright (C) 2026 Echocapture and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Pictures that Windows itself moves, stretches and fades: it gets each picture once, and after that only where it
//! goes. (Stretching a big picture here and handing it over at every step cost far more.)
use crate::win::{Layer, Win};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::DirectComposition::*;
use windows_core::{IUnknown, Result};
use windows_numerics::Matrix3x2;

/// One picture on the stage.
pub struct Sheet {
    look: IDCompositionVisual,
    fade: IDCompositionEffectGroup,
    pic: Win,
    size: (usize, usize),
}

impl Sheet {
    pub fn size(&self) -> (usize, usize) {
        self.size
    }

    /// Other pixels (solid BGRA), as many as before.
    pub fn fill(&self, f: impl FnOnce(&mut [u8])) {
        self.pic.pixels(self.size.0 as i32, self.size.1 as i32, f);
        self.pic.show();
    }

    /// How big it's shown, and how solid.
    pub fn show(&self, (w, h): (f32, f32), alpha: f32) -> Result<()> {
        let m = Matrix3x2 { m11: w / self.size.0 as f32, m12: 0.0, m21: 0.0, m22: h / self.size.1 as f32, m31: 0.0, m32: 0.0 };
        // SAFETY: plain calls on objects of this thread.
        unsafe {
            self.look.SetTransform2(&m)?;
            self.fade.SetOpacity2(alpha)
        }
    }
}

/// A part of the stage with rounded corners; nothing outside it is seen.
struct Hole {
    look: IDCompositionVisual,
    clip: IDCompositionRectangleClip,
}

impl Hole {
    fn new(dev: &IDCompositionDevice) -> Result<Hole> {
        // SAFETY: plain calls on objects of this thread.
        unsafe {
            let h = Hole { look: dev.CreateVisual()?, clip: dev.CreateRectangleClip()? };
            h.look.SetClip(&h.clip)?;
            h.look.SetBorderMode(DCOMPOSITION_BORDER_MODE_SOFT)?;
            Ok(h)
        }
    }

    fn place(&self, (x, y, w, h): (f32, f32, f32, f32), r: f32) -> Result<()> {
        let c = &self.clip;
        // SAFETY: plain calls on objects of this thread.
        unsafe {
            (self.look.SetOffsetX2(x)?, self.look.SetOffsetY2(y)?);
            (c.SetLeft2(0.0)?, c.SetTop2(0.0)?, c.SetRight2(w)?, c.SetBottom2(h)?);
            (c.SetTopLeftRadiusX2(r)?, c.SetTopLeftRadiusY2(r)?, c.SetTopRightRadiusX2(r)?, c.SetTopRightRadiusY2(r)?);
            (c.SetBottomLeftRadiusX2(r)?, c.SetBottomLeftRadiusY2(r)?, c.SetBottomRightRadiusX2(r)?, c.SetBottomRightRadiusY2(r)?);
        }
        Ok(())
    }
}

/// A frame with pictures in it, one over the other.
pub struct Stage {
    dev: IDCompositionDevice,
    _target: IDCompositionTarget,
    outer: Hole,
    inner: Hole,
    edge: Sheet,
}

impl Stage {
    /// In a window without pixels (`Layer::empty`), with a frame of this colour (BGRA).
    pub fn new(win: &Win, edge: [u8; 4]) -> Result<Stage> {
        // SAFETY: plain calls; the window outlives the stage (`Fly` drops the stage first).
        unsafe {
            let dev: IDCompositionDevice = DCompositionCreateDevice(None::<&windows::Win32::Graphics::Dxgi::IDXGIDevice>)?;
            let target = dev.CreateTargetForHwnd(HWND(win.hwnd as _), true)?;
            let (outer, inner) = (Hole::new(&dev)?, Hole::new(&dev)?);
            target.SetRoot(&outer.look)?;
            let edge = Stage::make(&dev, &outer, None, 8, 8, |p| p.chunks_exact_mut(4).for_each(|p| p.copy_from_slice(&edge)))?;
            outer.look.AddVisual(&inner.look, true, &edge.look)?;
            Ok(Stage { dev, _target: target, outer, inner, edge })
        }
    }

    fn make(dev: &IDCompositionDevice, on: &Hole, by: Option<(bool, &Sheet)>, w: usize, h: usize, f: impl FnOnce(&mut [u8])) -> Result<Sheet> {
        let pic = Layer::hidden();
        // SAFETY: plain calls on objects of this thread.
        unsafe {
            let (look, fade) = (dev.CreateVisual()?, dev.CreateEffectGroup()?);
            let s = Sheet { look, fade, pic, size: (w, h) };
            s.fill(f);
            let kept: IUnknown = dev.CreateSurfaceFromHwnd(HWND(s.pic.hwnd as _))?;
            s.look.SetContent(&kept)?;
            s.look.SetEffect(&s.fade)?;
            s.look.SetBitmapInterpolationMode(DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR)?;
            on.look.AddVisual(&s.look, by.is_none_or(|b| b.0), by.map(|b| &b.1.look))?;
            Ok(s)
        }
    }

    /// A new picture (solid BGRA), right over (`true`) or under another one.
    pub fn add(&self, by: Option<(bool, &Sheet)>, w: usize, h: usize, f: impl FnOnce(&mut [u8])) -> Result<Sheet> {
        Stage::make(&self.dev, &self.inner, by, w, h, f)
    }

    pub fn remove(&self, s: &Sheet) {
        // SAFETY: a plain call.
        let _ = unsafe { self.inner.look.RemoveVisual(&s.look) };
    }

    /// The frame, its corners, how wide it is, and the corners of what's inside.
    pub fn place(&self, (x, y, w, h): (f32, f32, f32, f32), r: f32, pad: f32, r_in: f32) -> Result<()> {
        self.outer.place((x, y, w, h), r)?;
        self.inner.place((pad, pad, w - 2.0 * pad, h - 2.0 * pad), r_in)?;
        self.edge.show((w, h), 1.0)
    }

    /// Everything since the last time appears at once.
    pub fn commit(&self) -> Result<()> {
        // SAFETY: a plain call.
        unsafe { self.dev.Commit() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shows a picture for a few seconds (to look at, or to take a picture of).
    #[test]
    #[ignore]
    fn on_show() {
        crate::win::register_class();
        let win = Layer::empty();
        win.cover((200, 200, 900, 700));
        let s = Stage::new(&win, [0, 0, 255, 255]).unwrap();
        let a = s.add(None, 400, 300, |p| p.chunks_exact_mut(4).enumerate().for_each(|(i, p)| { let (x, y) = (i % 400, i / 400); p.copy_from_slice(&if (x / 20 + y / 20) % 2 == 0 { [255, 255, 255, 255] } else { [(x / 2) as u8, y as u8 / 2, 0, 255] }) })).unwrap();
        let t = std::time::Instant::now();
        let mut n = 0;
        while t.elapsed().as_secs() < 4 {
            n += 1;
            let k = (t.elapsed().as_secs_f32() * 2.0).sin() * 0.5 + 0.5;
            let (w, h) = (300.0 + 500.0 * k, 225.0 + 375.0 * k);
            if n == 200 {
                a.fill(|p| p.chunks_exact_mut(4).for_each(|p| p[1] = 200));
            }
            s.place((20.5, 20.5, w + 40.0, h + 40.0), 30.0, 20.0, 18.0).unwrap();
            a.show((w, h), 1.0).unwrap();
            s.commit().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
        println!("{n} steps");
    }
}
