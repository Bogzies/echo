// Echo - Copyright (C) 2026 Echocapture and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Echo's own recorder: the screen and the sound into the buffer's pieces without ffmpeg. It runs as a second copy of
//! Echo (`--capture`), so a problem in a graphics driver can never take Echo itself down.
use crate::{nvenc, ts};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::SeqCst};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::{factory, Interface, GUID};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem};
use windows::Graphics::DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat};
use windows::Win32::Foundation::{HMODULE, HWND, RECT};
use windows::Win32::Graphics::{Direct3D::*, Direct3D11::*, Dxgi::Common::*, Dxgi::IDXGIDevice, Gdi::HMONITOR};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::WinRT::{Direct3D11::*, Graphics::Capture::IGraphicsCaptureItemInterop};

type Res<T> = Result<T, String>;
fn why(e: impl std::fmt::Display) -> String {
    e.to_string()
}

struct Args(Vec<String>);
impl Args {
    fn s(&self, k: &str) -> &str {
        self.0.iter().find_map(|a| a.strip_prefix(k)?.strip_prefix('=')).unwrap_or("")
    }
    fn n<T: std::str::FromStr + Default>(&self, k: &str) -> T {
        self.s(k).parse().unwrap_or_default()
    }
}

pub fn run() {
    let a = Args(std::env::args().skip(2).collect());
    if let Err(e) = record(&a) {
        eprintln!("recorder: {e}");
        std::process::exit(1);
    }
    std::process::exit(0); // (don't wait for the thread that reads the sound)
}

const PICTURES: usize = 8; // that can wait on the graphics card for the encoder
const RESULTS: usize = 1; // the encoder works on this many at once

/// Seconds since 1970, and the performance counter in 1/10,000,000 s: the same moment.
fn clocks() -> (f64, i64) {
    let (mut c, mut f) = (0, 0);
    unsafe {
        let _ = QueryPerformanceFrequency(&mut f);
        let _ = QueryPerformanceCounter(&mut c);
    }
    let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64();
    (unix, (c as i128 * 10_000_000 / f.max(1) as i128) as i64)
}

/// Which 1/fps of a second each picture of the screen belongs to. The edges between two slots shift a little away from
/// pictures that come too close to them, so they can't flip back and forth (judder).
struct Slots {
    fps: f64,
    shift: f64,
}
impl Slots {
    fn of(&mut self, t: f64) -> i64 {
        let x = t * self.fps - self.shift;
        let slot = (x + 0.5).floor();
        let off = x - slot;
        self.shift += 0.08 * ((off > 0.42) as i32 - (off < -0.42) as i32) as f64;
        if self.shift.abs() > 0.75 {
            self.shift -= self.shift.signum();
        }
        slot as i64
    }
}

struct Card {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    video: Option<Converter>,
}
/// Turns the screen's colors into a video's, and shrinks, on the graphics card's own video part. (Given the screen's
/// colors, NVIDIA's encoder loads CUDA to do it itself: 90 MB more memory.)
struct Converter {
    dev: ID3D11VideoDevice,
    ctx: ID3D11VideoContext1,
    kinds: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    out: Vec<ID3D11VideoProcessorOutputView>,
}

impl Card {
    unsafe fn new() -> Res<Card> {
        let (mut dev, mut ctx) = (None, None);
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS;
        D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx)).map_err(why)?;
        let (dev, ctx) = (dev.ok_or("no device")?, ctx.ok_or("no device")?);
        let _ = ctx.cast::<ID3D11Multithread>().map_err(why)?.SetMultithreadProtected(true);
        Ok(Card { dev, ctx, video: None })
    }

    unsafe fn texture(&self, w: u32, h: u32) -> windows::core::Result<ID3D11Texture2D> {
        let d = D3D11_TEXTURE2D_DESC {
            Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_NV12, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT, BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_VIDEO_ENCODER.0) as u32, CPUAccessFlags: 0, MiscFlags: 0,
        };
        let mut t = None;
        self.dev.CreateTexture2D(&d, None, Some(&mut t))?;
        Ok(t.unwrap())
    }

    unsafe fn converter(&mut self, from: (u32, u32), to: (u32, u32), fps: u32, pics: &[ID3D11Texture2D]) -> windows::core::Result<()> {
        let (dev, ctx): (ID3D11VideoDevice, ID3D11VideoContext1) = (self.dev.cast()?, self.ctx.cast()?);
        let rate = DXGI_RATIONAL { Numerator: fps, Denominator: 1 };
        let kinds = dev.CreateVideoProcessorEnumerator(&D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, InputFrameRate: rate, InputWidth: from.0, InputHeight: from.1,
            OutputFrameRate: rate, OutputWidth: to.0, OutputHeight: to.1, Usage: D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
        })?;
        let vp = dev.CreateVideoProcessor(&kinds, 0)?;
        ctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
        ctx.VideoProcessorSetStreamColorSpace1(&vp, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
        ctx.VideoProcessorSetOutputColorSpace1(&vp, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
        // (a screen can have an odd number of lines; a video can't)
        ctx.VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&RECT { left: 0, top: 0, right: from.0 as i32, bottom: from.1 as i32 }));
        let mut out = vec![];
        for p in pics {
            let mut v = None;
            dev.CreateVideoProcessorOutputView(p, &kinds, &D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC { ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D, ..Default::default() }, Some(&mut v))?;
            out.push(v.unwrap());
        }
        self.video = Some(Converter { dev, ctx, kinds, vp, out });
        Ok(())
    }

    /// The captured picture into one the encoder reads.
    unsafe fn convert(&self, from: &ID3D11Texture2D, i: usize) -> windows::core::Result<()> {
        let Some(v) = &self.video else { return Ok(()) };
        let mut view = None;
        v.dev.CreateVideoProcessorInputView(from, &v.kinds, &D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC { FourCC: 0, ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D, ..Default::default() }, Some(&mut view))?;
        let mut s = [D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), pInputSurface: std::mem::ManuallyDrop::new(view), ..Default::default() }];
        let r = v.ctx.VideoProcessorBlt(&v.vp, &v.out[i], 0, &s);
        std::mem::ManuallyDrop::drop(&mut s[0].pInputSurface);
        r
    }
}

unsafe fn picture_of(f: &Direct3D11CaptureFrame) -> windows::core::Result<ID3D11Texture2D> {
    f.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()
}

fn record(a: &Args) -> Res<()> {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let (w, h, fps) = (a.n::<u32>("w"), a.n::<u32>("h"), a.n::<u32>("fps"));
    let test = !a.s("test").is_empty(); // only see if it works: five pictures, nothing written
    let channels: usize = a.n("sound");
    let mut card = unsafe { Card::new()? };
    let s = nvenc::Settings { w, h, fps, quality: a.n("quality"), max_bits: a.n::<u32>("max") * 1_000_000 };
    let enc = Arc::new(unsafe { nvenc::Encoder::new(card.dev.as_raw(), &s)? });
    let mut pics = vec![];
    let (give, free) = mpsc::channel();
    for i in 0..PICTURES {
        let t = unsafe { card.texture(w, h).map_err(why)? };
        let _ = give.send((i, unsafe { enc.input(t.as_raw(), w, h)? }));
        pics.push(t);
    }

    let dir = if test { std::env::temp_dir() } else { a.s("dir").into() };
    let out = Arc::new(Mutex::new(ts::Pieces::new(dir, crate::recorder::SEG, channels / 2)));
    let failed = Arc::new(Mutex::new(None::<String>));
    let done = Arc::new(AtomicI64::new(0));

    // through the encoder, in order
    let (send, sent) = mpsc::channel::<(usize, nvenc::Input, i64)>();
    let mut spare = (0..RESULTS).map(|_| unsafe { enc.output() }).collect::<Res<Vec<_>>>()?;
    let results = {
        let (enc, out, failed, done) = (enc.clone(), out.clone(), failed.clone(), done.clone());
        std::thread::spawn(move || {
            let mut working = std::collections::VecDeque::new();
            let mut last_key = i64::MIN / 2;
            loop {
                // give it work while it can take more
                if !spare.is_empty() {
                    let next = if working.is_empty() { sent.recv().ok() } else { sent.try_recv().ok() };
                    if let Some((i, pic, n)) = next {
                        let mut to = spare.pop().unwrap();
                        // a key frame each second, also when pictures were left out
                        let key = n >= last_key + fps as i64;
                        if key {
                            last_key = n;
                        }
                        if let Err(e) = unsafe { enc.send(&pic, &mut to, w, h, n as u64, key) } {
                            failed.lock().unwrap().get_or_insert(e);
                            return;
                        }
                        working.push_back((i, pic, n, to));
                        continue;
                    }
                }
                let Some((i, pic, n, mut from)) = working.pop_front() else { return };
                let pts = n * 90000 / fps as i64;
                let r = unsafe {
                    enc.receive(&mut from, |d, key| {
                        let mark: &[u8] = &[0, 0, 0, 1, 9, 0xf0]; // "a new picture": players expect it in this kind of file
                        if test { Ok(()) } else { out.lock().unwrap().add(0, pts, key, &[mark, d]) }
                    })
                };
                if let Err(e) = r.and_then(|r| r.map_err(why)) {
                    failed.lock().unwrap().get_or_insert(e);
                    return;
                }
                done.fetch_add(1, SeqCst);
                spare.push(from);
                let _ = give.send((i, pic));
            }
        })
    };

    let ended = Arc::new(AtomicBool::new(false));
    if channels > 0 && !test {
        let (out, failed, ended) = (out.clone(), failed.clone(), ended.clone());
        std::thread::spawn(move || {
            if let Err(e) = sound(channels, &out) {
                failed.lock().unwrap().get_or_insert(e);
            }
            ended.store(true, SeqCst);
        });
    }

    // the screen
    let (item, size) = unsafe {
        let make = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(why)?;
        let item: GraphicsCaptureItem = match a.n::<isize>("window") {
            0 => make.CreateForMonitor(HMONITOR(a.n::<isize>("screen") as _)),
            hwnd => make.CreateForWindow(HWND(hwnd as _)), // (tests)
        }
        .map_err(why)?;
        let size = item.Size().map_err(why)?;
        (item, size)
    };
    let from = (size.Width as u32, size.Height as u32);
    unsafe { card.converter(from, (w, h), fps, &pics).map_err(why)? };
    let rt: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&card.dev.cast::<IDXGIDevice>().map_err(why)?) }.and_then(|d| d.cast()).map_err(why)?;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&rt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 4, size).map_err(why)?;
    let ses = pool.CreateCaptureSession(&item).map_err(why)?;
    let _ = ses.SetIsBorderRequired(false);
    let _ = ses.SetMinUpdateInterval(TimeSpan { duration: 10_000 }); // every picture the screen shows, not only 60 a second
    let (tell, told) = mpsc::channel::<()>();
    let closed = Arc::new(AtomicBool::new(false));
    let t2 = tell.clone();
    pool.FrameArrived(&TypedEventHandler::new(move |_, _| { let _ = t2.send(()); Ok(()) })).map_err(why)?;
    let c2 = closed.clone();
    let _ = item.Closed(&TypedEventHandler::new(move |_, _| { c2.store(true, SeqCst); Ok(()) }));
    ses.StartCapture().map_err(why)?;

    let there = || unsafe {
        use windows_sys::Win32::{Graphics::Gdi::{GetMonitorInfoW, MONITORINFO}, UI::WindowsAndMessaging::IsWindow};
        let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..std::mem::zeroed() };
        match a.n::<isize>("window") {
            0 => GetMonitorInfoW(a.n::<isize>("screen") as _, &mut i) != 0,
            hwnd => IsWindow(hwnd as _) != 0,
        }
    };
    let (unix, ticks) = clocks();
    let epoch: f64 = if test { unix } else { a.n("epoch") };
    let mut slots = Slots { fps: fps as f64, shift: 0.0 };
    let mut held: Option<(Direct3D11CaptureFrame, i64)> = None; // the newest picture, and the slot it's for
    let mut next = i64::MIN; // the first slot nothing was encoded for yet
    let (mut fresh, mut reported) = (0u64, Instant::now());
    let (mut busy, mut left_out) = (0u64, 0);
    let now = || unix - epoch + (clocks().1 - ticks) as f64 / 1e7; // (not by Windows' clock: that can be set to another time while recording)
    // Encode the held picture for every slot before `until`. If something else keeps the encoder so busy that all
    // pictures still wait for it, this one is left out: waiting would miss the newer ones, and fall further and further behind.
    let mut last_free = Instant::now();
    let mut emit = |f: &Direct3D11CaptureFrame, next: &mut i64, until: i64| -> Res<()> {
        let tex = unsafe { picture_of(f).map_err(why)? };
        if until - *next > 10 * fps as i64 {
            return Err("the PC was asleep".into()); // (start again, don't make up hours of the same picture)
        }
        while *next < until {
            let (i, pic) = match free.try_recv() {
                Ok(s) => s,
                Err(_) => {
                    busy += 1;
                    match free.recv_timeout(Duration::from_millis(8)) {
                        Ok(s) => s,
                        Err(_) if last_free.elapsed() > Duration::from_secs(5) => return Err("the encoder stopped answering".into()),
                        Err(_) => {
                            left_out += until - *next;
                            *next = until;
                            return Ok(());
                        }
                    }
                }
            };
            last_free = Instant::now();
            unsafe {
                card.convert(&tex, i).map_err(why)?;
            }
            send.send((i, pic, *next)).map_err(|_| "the encoder stopped")?;
            *next += 1;
        }
        Ok(())
    };
    let r = loop {
        if failed.lock().unwrap().is_some() || ended.load(SeqCst) && channels > 0 {
            break Ok(());
        }
        if closed.load(SeqCst) {
            break Err("the screen is gone".to_string());
        }
        if test && done.load(SeqCst) >= 5 {
            return Ok(());
        }
        let _ = told.recv_timeout(Duration::from_millis(50));
        let mut r = Ok(());
        for _ in 0..8 {
            let Ok(f) = pool.TryGetNextFrame() else { break };
            let t = f.SystemRelativeTime().map(|t| t.duration).unwrap_or(ticks);
            let slot = slots.of(unix - epoch + (t - ticks) as f64 / 1e7);
            if f.ContentSize().is_ok_and(|s| s != size) {
                r = Err("the screen's size changed".to_string());
                break;
            }
            fresh += 1;
            if next == i64::MIN {
                next = slot;
            }
            // the one before it is shown until this one's turn
            if let Some((old, _)) = &held {
                r = emit(old, &mut next, slot);
            }
            held = Some((f, slot));
            if r.is_err() {
                break;
            }
        }
        // nothing new on the screen for a while: go on with the same picture
        if let (Ok(()), Some((f, _))) = (&r, &held) {
            r = emit(f, &mut next, ((now() - 0.15) * fps as f64) as i64);
        }
        if let Err(e) = r {
            break Err(e);
        }
        if reported.elapsed() >= Duration::from_millis(250) {
            reported = Instant::now();
            // (Windows doesn't always tell that an unplugged screen is gone)
            if !there() {
                break Err("the screen is gone".into());
            }
            let mut o = std::io::stdout().lock();
            let _ = writeln!(o, "frame={fresh}").and_then(|_| o.flush());
        }
    };
    let _ = ses.Close();
    drop(emit);
    drop(send);
    let _ = results.join();
    let _ = out.lock().unwrap().finish(90000 / fps as i64);
    if let Some(e) = failed.lock().unwrap().take() {
        return Err(e);
    }
    eprintln!("recorder: {fresh} pictures from the screen, waited {busy} times for the encoder, left out {left_out}");
    r
}

// -- sound -----------------------------------------------------------------------------

/// Windows' AAC encoder, for two channels.
struct Aac {
    t: IMFTransform,
    pcm: IMFSample,
    pcm_buf: IMFMediaBuffer,
    out: IMFSample,
    out_buf: IMFMediaBuffer,
    fed: i64,
    made: i64,
}
const RATE: u32 = 48000;
const BLOCK: usize = 1024; // samples in one AAC packet

impl Aac {
    unsafe fn new() -> windows::core::Result<Aac> {
        const AAC: GUID = GUID::from_u128(0x93af0c51_2275_45d2_a35b_f2ba21caed00);
        let t: IMFTransform = CoCreateInstance(&AAC, None, CLSCTX_INPROC_SERVER)?;
        let kind = |sub: &GUID, bytes: u32, block: u32| -> windows::core::Result<IMFMediaType> {
            let k = MFCreateMediaType()?;
            k.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            k.SetGUID(&MF_MT_SUBTYPE, sub)?;
            for (key, v) in [(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE), (&MF_MT_AUDIO_NUM_CHANNELS, 2), (&MF_MT_AUDIO_BITS_PER_SAMPLE, 16), (&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes), (&MF_MT_AUDIO_BLOCK_ALIGNMENT, block)] {
                k.SetUINT32(key, v)?;
            }
            Ok(k)
        };
        // 320 kb/s where Windows can, else its older limit
        let ok = [40000, 24000].iter().any(|b| kind(&MFAudioFormat_AAC, *b, 1).and_then(|k| t.SetOutputType(0, &k, 0)).is_ok());
        if !ok {
            return Err(windows::core::Error::from_hresult(MF_E_INVALIDMEDIATYPE));
        }
        t.SetInputType(0, &kind(&MFAudioFormat_PCM, RATE * 4, 4)?, 0)?;
        t.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
        let make = |n: u32| -> windows::core::Result<(IMFSample, IMFMediaBuffer)> {
            let (s, b) = (MFCreateSample()?, MFCreateMemoryBuffer(n)?);
            s.AddBuffer(&b)?;
            Ok((s, b))
        };
        let ((pcm, pcm_buf), (out, out_buf)) = (make(BLOCK as u32 * 4)?, make(8192)?);
        Ok(Aac { t, pcm, pcm_buf, out, out_buf, fed: 0, made: 0 })
    }

    /// 1024 samples in, any finished packets out (with the time of their first sample, in samples).
    unsafe fn feed(&mut self, x: &[[i16; 2]; BLOCK], mut f: impl FnMut(i64, &[u8]) -> Res<()>) -> Res<()> {
        let mut p = std::ptr::null_mut();
        self.pcm_buf.Lock(&mut p, None, None).map_err(why)?;
        std::ptr::copy_nonoverlapping(x.as_ptr().cast::<u8>(), p, BLOCK * 4);
        self.pcm_buf.Unlock().map_err(why)?;
        self.pcm_buf.SetCurrentLength(BLOCK as u32 * 4).map_err(why)?;
        self.pcm.SetSampleTime(self.fed * 10_000_000 / RATE as i64).map_err(why)?;
        self.pcm.SetSampleDuration(BLOCK as i64 * 10_000_000 / RATE as i64).map_err(why)?;
        self.fed += BLOCK as i64;
        self.t.ProcessInput(0, &self.pcm, 0).map_err(why)?;
        loop {
            self.out_buf.SetCurrentLength(0).map_err(why)?;
            let mut o = [MFT_OUTPUT_DATA_BUFFER { pSample: std::mem::ManuallyDrop::new(Some(self.out.clone())), ..Default::default() }];
            let mut status = 0;
            let r = self.t.ProcessOutput(0, &mut o, &mut status);
            std::mem::ManuallyDrop::drop(&mut o[0].pSample);
            std::mem::ManuallyDrop::drop(&mut o[0].pEvents);
            match r {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                Err(e) => return Err(why(e)),
            }
            let (mut p, mut n) = (std::ptr::null_mut(), 0);
            self.out_buf.Lock(&mut p, None, Some(&mut n)).map_err(why)?;
            let r = if n > 0 { f(self.made, std::slice::from_raw_parts(p, n as usize)) } else { Ok(()) };
            self.out_buf.Unlock().map_err(why)?;
            r?;
            self.made += BLOCK as i64;
        }
    }
}

/// Reads the sound Echo sends (32-bit floats, all channels) and writes each pair of channels as its own stream.
fn sound(channels: usize, out: &Mutex<ts::Pieces>) -> Res<()> {
    let _on_time = crate::audio::audio_priority();
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE).map_err(why)? };
    let mut encs = (0..channels / 2).map(|_| unsafe { Aac::new() }).collect::<Result<Vec<_>, _>>().map_err(why)?;
    let mut raw = vec![0u8; BLOCK * channels * 4];
    let mut x = [[0i16; 2]; BLOCK];
    let mut pipe = std::io::stdin().lock();
    while pipe.read_exact(&mut raw).is_ok() {
        for (k, e) in encs.iter_mut().enumerate() {
            for (i, s) in x.iter_mut().enumerate() {
                *s = [0, 1].map(|c| {
                    let at = (i * channels + 2 * k + c) * 4;
                    (f32::from_le_bytes(raw[at..at + 4].try_into().unwrap()) * 32767.0).round().clamp(-32768.0, 32767.0) as i16
                });
            }
            unsafe {
                e.feed(&x, |at, d| {
                    // each packet says what it is (ADTS): AAC-LC, 48 kHz, two channels, and its length
                    let n = d.len() + 7;
                    let head = [0xff, 0xf1, 0x4c, 0x80 | (n >> 11) as u8, (n >> 3) as u8, (n << 5) as u8 | 0x1f, 0xfc];
                    out.lock().unwrap().add(k + 1, at * 90000 / RATE as i64, true, &[&head, d]).map_err(why)
                })?;
            }
        }
    }
    Ok(())
}
