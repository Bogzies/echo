// Echo - Copyright (C) 2026 Echocapture and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Echo's sound: everything you hear plus your microphone, mixed into one steady stream for ffmpeg,
//! paced by the clock so it stays in sync with the picture. Also the preview's speakers.
use crate::{error, info, warn};
use std::collections::VecDeque;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

pub const RATE: usize = 48000;
const CHUNK: usize = 960; // 20 ms per mixer step
const CUSHION: usize = RATE * 5 / 100; // buffering, so small device hiccups never click
const FRAME: usize = 8; // bytes of one frame on its way to ffmpeg (two floats)
const LAG: f64 = 0.05; // how old sound is when it's mixed (taken back out of the clip)
const LINE: usize = 500; // mixer steps that can wait for ffmpeg (10 s)
const FADE: usize = 120; // 2.5 ms to blend over where sound starts, stops or skips

pub type Frame = [f32; 2];
type Res<T> = windows::core::Result<T>;

// -- buffer ----------------------------------------------------------------------
/// Kept short, so a device whose clock runs a little fast can't push the sound out of sync. Where sound is
/// missing or has to be skipped, the edges are blended so it never clicks.
///
/// A device's clock is never exactly the PC's. The sound is played back a hair faster or slower (0.05% at most, far
/// below what anyone can hear) so the buffer neither empties nor fills up over a long recording.
#[derive(Default)]
pub struct Ring {
    q: VecDeque<Frame>,
    quick: bool, // hearing yourself: as little delay as possible
    ready: bool,
    last: Frame,
    old: [Frame; TAPS / 2],  // the sound just before `q`
    part: f64,               // how far into the next frame we are (0 to 1)
    level: f64,              // how much is usually waiting
    aim: f64,                // how much should be
    steps: u32,              // since it started
    work: Vec<Frame>,
}

const TAPS: usize = 32;
const PHASES: usize = 512;
const SETTLE: u32 = 150; // 3 s to see how much is usually waiting

/// The value between two samples comes from the 32 around it (a windowed sinc), for 512 places between them.
fn sinc() -> &'static [[f32; TAPS]] {
    static T: std::sync::OnceLock<Vec<[f32; TAPS]>> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let i0 = |x: f64| (1..30).fold((1.0, 1.0), |(sum, t): (f64, f64), k| { let t = t * (x / 2.0 / k as f64).powi(2); (sum + t, t) }).0;
        (0..=PHASES).map(|p| {
            let mut h = [0f64; TAPS];
            for (i, v) in h.iter_mut().enumerate() {
                let x = i as f64 - (TAPS / 2 - 1) as f64 - p as f64 / PHASES as f64;
                let w = 1.0 - (x / (TAPS / 2) as f64).powi(2);
                let s = if x.abs() < 1e-9 { 1.0 } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) };
                *v = if w > 0.0 { s * i0(9.0 * w.sqrt()) / i0(9.0) } else { 0.0 };
            }
            let sum: f64 = h.iter().sum();
            h.map(|v| (v / sum) as f32)
        }).collect()
    })
}

fn ramp(i: usize) -> f32 {
    i as f32 / (FADE - 1) as f32
}

impl Ring {
    fn cushion(&self) -> usize {
        if self.quick { 960 } else { CUSHION }
    }

    pub fn push(&mut self, a: &[Frame]) {
        self.q.extend(a);
        if self.q.len() > RATE * 2 {
            let n = self.q.len() - RATE * 2; // (nobody is taking: never grow without end)
            self.q.drain(..n);
        }
    }

    pub fn take(&mut self, out: &mut [Frame]) {
        let n = out.len();
        out.fill([0.0; 2]);
        let want = n.max(self.cushion());
        if !self.ready && self.q.len() < want {
            return; // wait for a full cushion, not for a trickle
        }
        let fade_in = !self.ready;
        self.ready = true;
        if fade_in && self.q.len() > want {
            let extra = self.q.len() - want; // start from the newest sound, so it's in sync
            self.q.drain(..extra);
        }
        if fade_in {
            (self.part, self.steps, self.level) = (0.0, 0, 0.0);
        }
        let got = self.fetch(out);
        if fade_in {
            for (i, f) in out.iter_mut().take(FADE).enumerate() {
                f.iter_mut().for_each(|v| *v *= ramp(i));
            }
        }
        if got < n {
            self.ready = false; // ran dry: let the sound die away
            let from = if got > 0 { out[got - 1] } else { self.last };
            for i in 0..FADE.min(n - got) {
                let k = ramp(FADE - 1 - i);
                out[got + i] = [from[0] * k, from[1] * k];
            }
        }
        self.last = out[n - 1];
        // more than ~120 ms piled up: drop back to the cushion
        if self.q.len() > self.cushion() + RATE * 8 / 100 {
            let old: Vec<Frame> = self.q.iter().take(FADE).copied().collect();
            let extra = self.q.len() - self.cushion();
            self.q.drain(..extra);
            self.steps = 0;
            for (i, (f, o)) in self.q.iter_mut().zip(old).enumerate() {
                let k = ramp(i);
                *f = [o[0] * (1.0 - k) + f[0] * k, o[1] * (1.0 - k) + f[1] * k];
            }
        }
    }

    /// The next frames, at a speed that keeps the buffer level. Returns how many there were.
    fn fetch(&mut self, out: &mut [Frame]) -> usize {
        let n = out.len();
        let waiting = self.q.len() as f64;
        self.steps = self.steps.saturating_add(1);
        if self.steps <= SETTLE {
            self.level += (waiting - self.level) / self.steps as f64;
            self.aim = self.level.max((self.cushion() - 480) as f64); // (sound comes in lumps: never aim for less)
        } else {
            self.level += (waiting - self.level) * 0.004;
        }
        // (less than 2.5 ms off is nothing to correct: that sound is passed on untouched)
        let off = self.level - self.aim;
        let speed = if off.abs() < 120.0 && self.part == 0.0 { 1.0 } else { 1.0 + (off / RATE as f64 * 0.05).clamp(-0.0005, 0.0005) };
        let end = self.part + n as f64 * speed;
        let used = end as usize;
        if speed == 1.0 && self.part == 0.0 || self.q.len() < used + TAPS / 2 + 1 {
            let got = n.min(self.q.len());
            for (o, f) in out.iter_mut().zip(self.q.drain(..got)) {
                *o = f;
            }
            self.remember(&out[..got]);
            return got;
        }
        let mut work = std::mem::take(&mut self.work);
        work.clear();
        work.extend_from_slice(&self.old);
        work.extend(self.q.range(..used + TAPS / 2 + 1));
        let table = sinc();
        for (i, o) in out.iter_mut().enumerate() {
            let at = self.part + i as f64 * speed;
            let (whole, p) = (at as usize, at.fract() * PHASES as f64);
            let (h, k) = (p as usize, p.fract() as f32);
            let (h0, h1) = (&table[h], &table[h + 1]);
            // (four frames side by side: the compiler turns this into a few wide sums)
            let mut sum = [[0f32; 4]; 2];
            for ((f, a), b) in work[whole + 1..whole + 1 + TAPS].chunks_exact(4).zip(h0.chunks_exact(4)).zip(h1.chunks_exact(4)) {
                for j in 0..4 {
                    let c = a[j] + (b[j] - a[j]) * k;
                    sum[0][j] += f[j][0] * c;
                    sum[1][j] += f[j][1] * c;
                }
            }
            *o = sum.map(|s| s.iter().sum());
        }
        self.part = end - used as f64;
        let used_now: Vec<Frame> = self.q.drain(..used).collect();
        self.remember(&used_now);
        self.work = work;
        n
    }

    fn remember(&mut self, a: &[Frame]) {
        let k = a.len().min(self.old.len());
        self.old.rotate_left(k);
        let at = self.old.len() - k;
        self.old[at..].copy_from_slice(&a[a.len() - k..]);
    }
}

/// Game, friends and microphone together can be louder than a clip can hold. Instead of cutting the tops off,
/// the volume dips for that moment and comes back. Sound that fits is passed through untouched.
pub struct Limiter {
    gain: f32,
}

impl Limiter {
    const STEP: usize = 120;
    pub fn new() -> Limiter {
        Limiter { gain: 1.0 }
    }
    pub fn run(&mut self, x: &mut [Frame]) {
        let top = |s: &[Frame]| s.iter().fold(0f32, |m, f| m.max(f[0].abs()).max(f[1].abs()));
        if self.gain == 1.0 && top(x) <= 1.0 {
            return;
        }
        let need: Vec<f32> = x.chunks(Self::STEP).map(|s| (0.99 / top(s).max(1e-9)).min(1.0)).collect();
        let mut g = vec![self.gain.min(need[0])];
        for i in 0..need.len() {
            let soon = need[i].min(*need.get(i + 1).unwrap_or(&1.0));
            let l = g[i];
            g.push(soon.min(l + (1.0 - l) * 0.01 + 0.0005)); // down at once, gently back up
        }
        for (i, f) in x.iter_mut().enumerate() {
            let (s, k) = (i / Self::STEP, (i % Self::STEP) as f32 / Self::STEP as f32);
            let mut c = g[s] + (g[s + 1] - g[s]) * k;
            if i < 24 && g[0] < self.gain {
                c = (self.gain + (g[0] - self.gain) * i as f32 / 23.0).min(1.0); // dip over 0.5 ms
            }
            f.iter_mut().for_each(|v| *v = (*v * c).clamp(-1.0, 1.0));
        }
        self.gain = g[g.len() - 1].min(1.0);
    }
}

// -- devices ------------------------------------------------------------------------
struct Com;
impl Com {
    fn join() -> Com {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        Com
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Device {
    pub id: String,
    pub name: String,
}

fn devices() -> Res<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn describe(d: &IMMDevice) -> Res<Device> {
    unsafe {
        let p = d.GetId()?;
        let id = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as _));
        let store = d.OpenPropertyStore(STGM_READ)?;
        let v = store.GetValue(&windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName)?;
        Ok(Device { id, name: v.to_string() })
    }
}

fn default_device(flow: EDataFlow) -> Res<(IMMDevice, Device)> {
    unsafe {
        let d = devices()?.GetDefaultAudioEndpoint(flow, eConsole)?;
        let i = describe(&d)?;
        Ok((d, i))
    }
}

fn mics() -> Res<Vec<(IMMDevice, Device)>> {
    unsafe {
        let all = devices()?.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        Ok((0..all.GetCount()?).filter_map(|i| all.Item(i).ok()).filter_map(|d| describe(&d).ok().map(|i| (d, i))).collect())
    }
}

/// Is there a controller whose vibration is played as sound? (A DualSense on a cable is a speaker with four channels:
/// the back two are its vibration, which would be a loud buzz in a recording.) Not when you listen in surround:
/// then the back channels are real sound too.
fn vibrates() -> bool {
    let pad = |d: &Device| d.name.contains("DualSense") || d.name.contains("Wireless Controller");
    let look = || -> Res<bool> {
        unsafe {
            let all = devices()?.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
            if !(0..all.GetCount()?).filter_map(|i| describe(&all.Item(i).ok()?).ok()).any(|d| pad(&d)) {
                return Ok(false);
            }
            let (dev, me) = default_device(eRender)?;
            if pad(&me) {
                return Ok(true);
            }
            let f = dev.Activate::<IAudioClient>(CLSCTX_ALL, None)?.GetMixFormat()?;
            let n = (*f).nChannels;
            CoTaskMemFree(Some(f as _));
            Ok(n <= 2)
        }
    };
    look().unwrap_or(false)
}

/// Names of all microphones, for Settings.
pub fn microphone_names() -> Vec<String> {
    let _c = Com::join();
    match mics() {
        Ok(m) => m.into_iter().map(|m| m.1.name).collect(),
        Err(e) => {
            error!("could not list microphones: {e}");
            vec![]
        }
    }
}

fn format(bits: u16, tag: u16) -> WAVEFORMATEX {
    let align = 2 * bits / 8;
    WAVEFORMATEX { wFormatTag: tag, nChannels: 2, nSamplesPerSec: RATE as u32, nAvgBytesPerSec: RATE as u32 * align as u32, nBlockAlign: align, wBitsPerSample: bits, cbSize: 0 }
}

/// The same in floats with a back left and back right too.
fn four() -> WAVEFORMATEXTENSIBLE {
    let f = WAVEFORMATEX { wFormatTag: 0xFFFE, nChannels: 4, nSamplesPerSec: RATE as u32, nAvgBytesPerSec: RATE as u32 * 16, nBlockAlign: 16, wBitsPerSample: 32, cbSize: 22 };
    let float = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
    WAVEFORMATEXTENSIBLE { Format: f, Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 32 }, dwChannelMask: 0x33, SubFormat: float }
}

/// An open 48 kHz capture stream (Windows converts from whatever the device uses), read as stereo.
struct Capture {
    /// How loud the back channels are mixed in. None: the stream has only two channels.
    back: Option<f32>,
    client: IAudioClient,
    cap: IAudioCaptureClient,
    event: windows::Win32::Foundation::HANDLE,
}

impl Capture {
    fn start(client: IAudioClient, extra: u32, back: Option<f32>) -> Res<Capture> {
        unsafe {
            let (two, four) = (format(32, 3), four());
            let f: *const WAVEFORMATEX = if back.is_some() { (&raw const four).cast() } else { &two };
            let flags = extra | AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, f, None)?;
            let event = windows::Win32::System::Threading::CreateEventW(None, false, false, None)?;
            client.SetEventHandle(event)?;
            let cap = client.GetService()?;
            let c = Capture { back, client, cap, event };
            c.client.Start()?;
            Ok(c)
        }
    }

    fn of_device(d: &IMMDevice, extra: u32) -> Res<Capture> {
        Capture::start(unsafe { d.Activate(CLSCTX_ALL, None)? }, extra, None)
    }

    /// Everything available right now, added to `out`.
    fn read(&self, out: &mut Vec<Frame>) -> Res<()> {
        unsafe {
            while self.cap.GetNextPacketSize()? > 0 {
                let (mut data, mut n, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
                self.cap.GetBuffer(&mut data, &mut n, &mut flags, None, None)?;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    out.resize(out.len() + n as usize, [0.0; 2]);
                } else {
                    // (a broken driver can send "not a number", which would spoil everything after it)
                    let ok = |v: f32| if v.is_finite() { v } else { 0.0 };
                    if let Some(k) = self.back {
                        let s = std::slice::from_raw_parts(data as *const [f32; 4], n as usize);
                        out.extend(s.iter().map(|f| [ok(f[0]) + ok(f[2]) * k, ok(f[1]) + ok(f[3]) * k]));
                    } else {
                        let s = std::slice::from_raw_parts(data as *const Frame, n as usize);
                        out.extend(s.iter().map(|f| f.map(ok)));
                    }
                }
                self.cap.ReleaseBuffer(n)?;
            }
        }
        Ok(())
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
            let _ = windows::Win32::Foundation::CloseHandle(self.event);
        }
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Done(Arc<(Mutex<bool>, Condvar)>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Done_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> Res<()> {
        *self.0 .0.lock().unwrap() = true;
        self.0 .1.notify_all();
        Ok(())
    }
}

/// Everything you hear, from every speaker and headset, except what one app (Echo itself) plays.
fn everything_except(pid: u32, back: Option<f32>) -> Res<Capture> {
    // (a PROPVARIANT holding a block of bytes, laid out by hand: Windows only reads it)
    #[repr(C)]
    struct Blob {
        vt: u16,
        pad: [u16; 3],
        size: u32,
        data: *const AUDIOCLIENT_ACTIVATION_PARAMS,
    }
    unsafe {
        let mut p = AUDIOCLIENT_ACTIVATION_PARAMS { ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, ..Default::default() };
        p.Anonymous.ProcessLoopbackParams = AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS { TargetProcessId: pid, ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE };
        let blob = Blob { vt: 65, pad: [0; 3], size: size_of_val(&p) as u32, data: &p };
        let wait = Arc::new((Mutex::new(false), Condvar::new()));
        let h: IActivateAudioInterfaceCompletionHandler = Done(wait.clone()).into();
        let op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some((&blob as *const Blob).cast()), &h)?;
        let done = wait.1.wait_timeout_while(wait.0.lock().unwrap(), Duration::from_secs(5), |d| !*d).unwrap();
        if done.1.timed_out() {
            return Err(Error::new(HRESULT(0x800705B4u32 as i32), "Windows did not finish opening the audio stream"));
        }
        let (mut hr, mut unk) = (HRESULT(0), None);
        op.GetActivateResult(&mut hr, &mut unk)?;
        hr.ok()?;
        let client: IAudioClient = unk.ok_or_else(Error::empty)?.cast()?;
        Capture::start(client, AUDCLNT_STREAMFLAGS_LOOPBACK, back)
    }
}

pub struct OnTime(Option<windows::Win32::Foundation::HANDLE>);
impl Drop for OnTime {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            // SAFETY: from AvSetMmThreadCharacteristicsW, on this same thread, given back once.
            let _ = unsafe { windows::Win32::System::Threading::AvRevertMmThreadCharacteristics(h) };
        }
    }
}

/// Let Windows run this thread on time even while a game uses the whole processor, for as long as this is kept.
#[must_use]
pub fn audio_priority() -> OnTime {
    use windows::Win32::System::Threading::*;
    unsafe {
        let mut task = 0;
        let h = AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task).ok();
        if h.is_none() {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        }
        OnTime(h)
    }
}

// -- sources -----------------------------------------------------------------------
type Shared = Arc<Mutex<Ring>>;

/// Runs one source on its own thread, starting it again a moment after anything goes wrong.
fn source(name: &'static str, stop: Arc<AtomicBool>, mut run: impl FnMut(&AtomicBool) -> Res<()> + Send + 'static) {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let _c = Com::join();
            let _on_time = audio_priority();
            let mut said = String::new();
            while !stop.load(SeqCst) {
                match run(&stop) {
                    Err(e) if e.to_string() != said => {
                        said = e.to_string(); // (said once, not every second while a device is away)
                        warn!("{name} sound failed, trying again: {said}");
                    }
                    Err(_) => {}
                    Ok(()) => said.clear(),
                }
                for _ in 0..20 {
                    if stop.load(SeqCst) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        })
        .ok();
}

fn hear_everything(ring: Shared, stop: Arc<AtomicBool>) {
    let mut fails = 0;
    source("game", stop, move |stop| {
        let mut buf = vec![];
        if fails < 2 {
            let mut pad = vibrates();
            let open = |pad: bool| everything_except(std::process::id(), pad.then_some(0.0));
            let mut cap = match open(pad) {
                Ok(c) => c,
                Err(e) => {
                    fails += 1;
                    if fails == 2 {
                        warn!("per-app capture unavailable ({e}); recording the default speakers instead");
                    }
                    return Err(e);
                }
            };
            fails = 0;
            let mut checked = Instant::now();
            while !stop.load(SeqCst) {
                if checked.elapsed().as_secs() >= 2 {
                    checked = Instant::now();
                    if vibrates() != pad {
                        pad = !pad;
                        info!("a controller that vibrates by sound {}", if pad { "is here: leaving its vibration out" } else { "is gone" });
                        cap = open(pad)?;
                    }
                }
                std::thread::sleep(Duration::from_millis(20)); // Windows hands over 10 ms at a time: take two
                buf.clear();
                cap.read(&mut buf)?;
                ring.lock().unwrap().push(&buf);
            }
            return Ok(());
        }
        let (dev, me) = default_device(eRender)?;
        let cap = Capture::of_device(&dev, AUDCLNT_STREAMFLAGS_LOOPBACK)?;
        let mut checked = Instant::now();
        while !stop.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(15));
            buf.clear();
            cap.read(&mut buf)?;
            ring.lock().unwrap().push(&buf);
            if checked.elapsed().as_secs() >= 2 {
                checked = Instant::now();
                if default_device(eRender)?.1.id != me.id {
                    info!("default speaker changed");
                    return Ok(());
                }
            }
        }
        Ok(())
    });
}

/// The chosen microphone, or Windows' default if it isn't there (then also: true).
fn pick_mic(name: &str) -> Res<(IMMDevice, Device, bool)> {
    if !name.is_empty() {
        if let Some((d, i)) = mics()?.into_iter().find(|m| m.1.name == name) {
            return Ok((d, i, false));
        }
        info!("microphone {name:?} not found; using the Windows default");
    }
    let (d, i) = default_device(eCapture)?;
    Ok((d, i, !name.is_empty()))
}

fn hear_mic(ring: Shared, stop: Arc<AtomicBool>, name: String) {
    source("mic", stop, move |stop| {
        let (dev, me, standin) = pick_mic(&name)?;
        let cap = Capture::of_device(&dev, 0)?;
        let (mut buf, mut checked) = (vec![], Instant::now());
        while !stop.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(15));
            buf.clear();
            cap.read(&mut buf)?;
            ring.lock().unwrap().push(&buf);
            if checked.elapsed().as_secs() >= 2 {
                checked = Instant::now();
                if (name.is_empty() || standin) && default_device(eCapture)?.1.id != me.id {
                    info!("default microphone changed");
                    return Ok(());
                }
                if standin && mics()?.iter().any(|m| m.1.name == name) {
                    info!("microphone {name:?} is back");
                    return Ok(());
                }
            }
        }
        Ok(())
    });
}

/// How loud the microphone is in clips (1: just as Windows sends it). Used live, so turning it up or down never
/// starts the capture again.
static MIC_GAIN: AtomicU32 = AtomicU32::new(1f32.to_bits());
pub fn set_mic_gain(v: f32) {
    MIC_GAIN.store(v.clamp(0.0, 4.0).to_bits(), SeqCst);
}
pub fn mic_gain() -> f32 {
    f32::from_bits(MIC_GAIN.load(SeqCst))
}

/// Turn the sound up or down, moving gently from the last volume to the new one.
fn amplify(a: &mut [Frame], from: f32, to: f32) {
    let n = a.len() as f32;
    for (i, f) in a.iter_mut().enumerate() {
        let g = from + (to - from) * (i + 1) as f32 / n;
        f.iter_mut().for_each(|v| *v *= g);
    }
}

/// Live level of a microphone for the meter in Settings, and "Test your mic": hearing yourself (nothing is kept).
pub struct Meter {
    pub name: String,
    level: Arc<AtomicU32>,
    hear: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

/// Your own voice on its way back to your ears, as soon as possible.
struct Monitor {
    out: Speaker,
    ring: Ring,
    limit: Limiter,
    gain: f32,
}

impl Monitor {
    fn open() -> Res<Monitor> {
        Ok(Monitor { out: Speaker::open()?, ring: Ring { quick: true, ..Default::default() }, limit: Limiter::new(), gain: 0.0 })
    }
    fn pass(&mut self, got: &[Frame], gain: f32) -> Res<()> {
        self.ring.push(got);
        while self.out.waiting()? < 960 {
            let mut a = [[0f32; 2]; 480];
            self.ring.take(&mut a);
            amplify(&mut a, self.gain, gain);
            self.gain = gain;
            self.limit.run(&mut a);
            self.out.play(&a)?;
        }
        Ok(())
    }
}

impl Meter {
    pub fn new(name: &str, hear: bool) -> Meter {
        let m = Meter { name: name.into(), level: Default::default(), hear: Arc::new(hear.into()), stop: Default::default() };
        let (name, level, hear, stop) = (m.name.clone(), m.level.clone(), m.hear.clone(), m.stop.clone());
        std::thread::spawn(move || {
            let _c = Com::join();
            let _on_time = audio_priority();
            let run = || -> Res<()> {
                let cap = Capture::of_device(&pick_mic(&name)?.0, 0)?;
                let (mut buf, mut power, mut heard) = (vec![], 0f32, Instant::now());
                let mut mon: Option<Monitor> = None;
                while !stop.load(SeqCst) {
                    unsafe { windows::Win32::System::Threading::WaitForSingleObject(cap.event, 20) };
                    buf.clear();
                    cap.read(&mut buf)?;
                    if !buf.is_empty() {
                        let now = buf.iter().map(|f| f[0] * f[0] + f[1] * f[1]).sum::<f32>() / (buf.len() * 2) as f32;
                        power += (now - power) * (buf.len() as f32 / 1200.0).min(1.0); // (over about 25 ms)
                        heard = Instant::now();
                    } else if heard.elapsed().as_millis() > 150 {
                        power = 0.0;
                    }
                    level.store(power.sqrt().to_bits(), SeqCst);
                    let want = hear.load(SeqCst);
                    if want && mon.is_none() {
                        match Monitor::open() {
                            Ok(m) => mon = Some(m),
                            Err(e) => {
                                warn!("can't play the mic test: {e}");
                                hear.store(false, SeqCst);
                            }
                        }
                    }
                    if let Some(m) = &mut mon {
                        if let Err(e) = m.pass(&buf, if want { mic_gain() } else { 0.0 }) {
                            warn!("mic test stopped: {e}"); // (headphones unplugged, say)
                            hear.store(false, SeqCst);
                            mon = None;
                        } else if !want && m.gain == 0.0 {
                            std::thread::sleep(Duration::from_millis(30)); // it has faded out: let that be heard
                            mon = None;
                        }
                    }
                }
                Ok(())
            };
            if let Err(e) = run() {
                error!("mic meter failed: {e}");
                hear.store(false, SeqCst);
                level.store((-1f32).to_bits(), SeqCst);
            }
        });
        m
    }
    /// How loud it is right now (0 to 1, before the volume setting); below 0: the mic can't be opened.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(SeqCst))
    }
    pub fn hear(&self, on: bool) {
        self.hear.store(on, SeqCst);
    }
    pub fn hearing(&self) -> bool {
        self.hear.load(SeqCst)
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        self.stop.store(true, SeqCst);
    }
}

// -- the mixer ------------------------------------------------------------------------
pub struct Mix {
    pub game: bool,
    pub mic: Option<String>,
    /// both: the mix, then each on its own (six channels instead of two)
    pub split: bool,
    /// the moment the sound counts from; None: when ffmpeg first reads
    pub start: Option<Instant>,
}

/// Feed ffmpeg until `gone()` says so or it stops reading.
pub fn mix(mut out: impl Write + Send + 'static, m: Mix, gone: impl Fn() -> bool) {
    // This write returns once ffmpeg reads sound; the sources open after that, so their start-up can't shift it.
    let frame = if m.split { 3 * FRAME } else { FRAME };
    if out.write_all(&vec![0; 1024 * frame]).is_err() {
        return;
    }
    let stop = Arc::new(AtomicBool::new(false));
    let (game, mic) = (Shared::default(), Shared::default());
    if m.game {
        hear_everything(game.clone(), stop.clone());
    }
    if let Some(name) = &m.mic {
        hear_mic(mic.clone(), stop.clone(), name.clone());
    }
    mix_from(&game, &mic, out, &m, gone);
    stop.store(true, SeqCst);
}

fn mix_from(game: &Mutex<Ring>, mic: &Mutex<Ring>, mut out: impl Write + Send + 'static, m: &Mix, gone: impl Fn() -> bool) {
    let frame = if m.split { 3 * FRAME } else { FRAME };
    // ffmpeg doesn't read while its sound is ahead of its picture. The sound waits in line here, so the devices are
    // still emptied on time: when the mixer waited itself, their short buffers ran over and both sounds had holes.
    let (line, waiting) = std::sync::mpsc::sync_channel::<Vec<u8>>(LINE);
    std::thread::spawn(move || {
        for raw in waiting {
            if out.write_all(&raw).is_err() {
                return;
            }
        }
    });
    let _on_time = audio_priority();
    let mut gain = mic_gain();
    let t0 = m.start.unwrap_or_else(Instant::now);
    let mut made = if m.start.is_some() { 1024 } else { 0 };
    let (mut limit, mut a, mut b) = (Limiter::new(), [[0f32; 2]; CHUNK], [[0f32; 2]; CHUNK]);
    let (mut alone, mut limits) = ([[0f32; 2]; CHUNK], [Limiter::new(), Limiter::new()]);
    let behind = CUSHION as f64 / RATE as f64 + LAG;
    'run: while !gone() {
        let due = ((t0.elapsed().as_secs_f64() - behind) * RATE as f64).max(0.0) as usize;
        while made + CHUNK <= due {
            a.fill([0.0; 2]);
            if m.game {
                game.lock().unwrap().take(&mut a);
            }
            if m.mic.is_some() {
                mic.lock().unwrap().take(&mut b);
                let g = mic_gain();
                amplify(&mut b, gain, g);
                gain = g;
                alone = a; // (the PC's sound, before your voice is mixed in)
                for (x, y) in a.iter_mut().zip(&b) {
                    x[0] += y[0];
                    x[1] += y[1];
                }
            }
            limit.run(&mut a);
            let mut raw = Vec::with_capacity(CHUNK * frame);
            if m.split {
                limits[0].run(&mut alone);
                limits[1].run(&mut b);
                for ((x, y), z) in a.iter().zip(&alone).zip(&b) {
                    for v in [x, y, z].into_iter().flatten() {
                        raw.extend_from_slice(&v.to_le_bytes());
                    }
                }
            } else {
                for v in a.iter().flatten() {
                    raw.extend_from_slice(&v.to_le_bytes());
                }
            }
            if line.send(raw).is_err() {
                break 'run;
            }
            made += CHUNK;
        }
        let next = behind + (made + CHUNK) as f64 / RATE as f64 - t0.elapsed().as_secs_f64();
        std::thread::sleep(Duration::from_secs_f64(next.clamp(0.002, 0.02)));
    }
}

// -- speakers for the preview ---------------------------------------------------------
pub struct Speaker {
    client: IAudioClient,
    render: IAudioRenderClient,
    size: u32,
    _com: Com,
}

impl Speaker {
    pub fn open() -> Res<Speaker> {
        let com = Com::join();
        unsafe {
            let client: IAudioClient = default_device(eRender)?.0.Activate(CLSCTX_ALL, None)?;
            let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 400_000, 0, &format(32, 3), None)?;
            let (render, size) = (client.GetService()?, client.GetBufferSize()?);
            client.Start()?;
            Ok(Speaker { client, render, size, _com: com })
        }
    }

    pub fn waiting(&self) -> Res<u32> {
        unsafe { self.client.GetCurrentPadding() }
    }

    pub fn play(&self, mut a: &[Frame]) -> Res<()> {
        while !a.is_empty() {
            // (about 30 ms ahead at most, so pausing and the volume are felt at once)
            let free = self.size.min(1440).saturating_sub(self.waiting()?);
            let n = (free as usize).min(a.len());
            if n == 0 {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            unsafe {
                let p = self.render.GetBuffer(n as u32)?;
                std::ptr::copy_nonoverlapping(a.as_ptr(), p as *mut Frame, n);
                self.render.ReleaseBuffer(n as u32, 0)?;
            }
            a = &a[n..];
        }
        Ok(())
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sound device whose clock runs `ppm` fast or slow plays a tone for `mins` minutes, handed over in 10 ms bits
    /// and collected every `poll` ms, while the mixer takes 20 ms steps by the PC's clock. Returns (jumps in the
    /// tone, signal-to-noise in dB, delay change in ms).
    fn drift(ppm: f64, mins: f64, poll: f64) -> (usize, f64, f64) {
        let hz = 997.0;
        let step = 2.0 * std::f64::consts::PI * hz / RATE as f64;
        let mut r = Ring::default();
        let (mut sent, mut out) = (0usize, [[0f32; 2]; CHUNK]);
        let (mut jumps, mut noise, mut power) = (0, 0f64, 0f64);
        let (mut next_poll, mut lows, mut highs) = (0.0, f64::MAX, f64::MIN);
        for c in 0..(mins * 60.0 * RATE as f64) as usize / CHUNK {
            let t = (c * CHUNK) as f64 / RATE as f64;
            while next_poll <= t {
                let ready = ((next_poll * RATE as f64 * (1.0 + ppm / 1e6)) as usize) / 480 * 480;
                let a: Vec<Frame> = (sent..ready).map(|i| [(0.5 * (i as f64 * step).sin()) as f32; 2]).collect();
                sent = ready;
                r.push(&a);
                next_poll += poll / 1000.0;
            }
            r.take(&mut out);
            if t < 5.0 {
                continue;
            }
            // the best fitting sine of this step, its pitch a hair off if need be; what's left over is noise
            let row = |i: usize| {
                let (a, b) = (i as f64 * step).sin_cos();
                let x = i as f64 / CHUNK as f64 - 0.5;
                [a, b, a * x, b * x, a * x * x, b * x * x]
            };
            let mut m = [[0f64; 7]; 6];
            for (i, f) in out.iter().enumerate() {
                let r = row(i);
                for j in 0..6 {
                    (0..6).for_each(|k| m[j][k] += r[j] * r[k]);
                    m[j][6] += r[j] * f[0] as f64;
                }
            }
            for j in 0..6 {
                let d = m[j][j];
                m[j].iter_mut().for_each(|v| *v /= d);
                for k in (0..6).filter(|k| *k != j) {
                    let (t, from) = (m[k][j], m[j]);
                    m[k].iter_mut().zip(from).for_each(|(v, f)| *v -= t * f);
                }
            }
            let e: f64 = out.iter().enumerate().map(|(i, f)| (f[0] as f64 - row(i).iter().zip(&m).map(|(r, m)| r * m[6]).sum::<f64>()).powi(2)).sum::<f64>() / CHUNK as f64;
            if e > 1e-7 {
                jumps += 1;
            }
            noise += e;
            power += 0.125;
            let wait = r.q.len() as f64 / 48.0;
            lows = f64::min(lows, wait);
            highs = f64::max(highs, wait);
        }
        (jumps, 10.0 * (power / noise.max(1e-30)).log10(), highs - lows)
    }

    #[test]
    #[ignore]
    fn what_the_speed_change_costs() {
        let (mut r, mut out, bit) = (Ring::default(), [[0f32; 2]; CHUNK], [[0.1f32; 2]; CHUNK]);
        r.push(&[[0.1; 2]; CUSHION]);
        r.part = 0.3;
        let t = Instant::now();
        for _ in 0..50 * 60 {
            r.push(&bit);
            r.take(&mut out);
            r.part = r.part.max(0.1);
        }
        println!("COST {:.3}% of one core", t.elapsed().as_secs_f64() / 60.0 * 100.0);
    }

    /// How far this PC's sound devices are from its own clock (takes 3 minutes, real devices).
    #[test]
    #[ignore]
    fn real_clocks() {
        let _c = Com::join();
        let run = |what: &str, cap: Capture| {
            let (mut n, mut buf, t0) = (0usize, vec![], Instant::now());
            let mut pts: Vec<(f64, f64)> = vec![];
            while t0.elapsed().as_secs() < 170 {
                std::thread::sleep(Duration::from_millis(5));
                buf.clear();
                cap.read(&mut buf).unwrap();
                if !buf.is_empty() {
                    n += buf.len();
                    pts.push((t0.elapsed().as_secs_f64(), n as f64));
                }
            }
            pts.drain(..pts.len() / 20);
            let c = pts.len() as f64;
            let (mx, my) = (pts.iter().map(|p| p.0).sum::<f64>() / c, pts.iter().map(|p| p.1).sum::<f64>() / c);
            let k = pts.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum::<f64>() / pts.iter().map(|p| (p.0 - mx).powi(2)).sum::<f64>();
            println!("REAL {what}: {:+.0} ppm ({} pieces)", (k / 48000.0 - 1.0) * 1e6, pts.len());
        };
        std::thread::scope(|s| {
            s.spawn(|| { let _c = Com::join(); run("everything you hear", everything_except(std::process::id(), None).unwrap()) });
            for (i, (_, d)) in mics().unwrap().into_iter().enumerate() {
                s.spawn(move || { let _c = Com::join(); run(&d.name, Capture::of_device(&mics().unwrap()[i].0, 0).unwrap()) });
            }
        });
    }

    #[test]
    #[ignore]
    fn looking_for_a_controller() {
        let _c = Com::join();
        let t = Instant::now();
        let v = (0..50).map(|_| vibrates()).last();
        println!("vibrates {v:?}, {:.2} ms a look", t.elapsed().as_secs_f64() * 20.0);
    }

    /// 6 s of everything you hear, taken in three ways at once, for tests_py/channels.py.
    #[test]
    #[ignore]
    fn channels() {
        let dir = std::env::var("OUT").unwrap();
        std::thread::scope(|s| {
            for (name, back) in [("two", None), ("front", Some(0.0)), ("all", Some(1.0))] {
                let dir = &dir;
                s.spawn(move || {
                    let _c = Com::join();
                    let (cap, mut buf, t0) = (everything_except(std::process::id(), back).unwrap(), vec![], Instant::now());
                    while t0.elapsed().as_secs() < 6 {
                        std::thread::sleep(Duration::from_millis(10));
                        cap.read(&mut buf).unwrap();
                    }
                    let raw: Vec<u8> = buf.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
                    std::fs::write(format!("{dir}/{name}.raw"), raw).unwrap();
                });
            }
        });
    }

    /// Hearing yourself through every real mic for a minute, silently: how often does it run dry, how late is it?
    #[test]
    #[ignore]
    fn mic_test_runs_dry() {
        std::thread::scope(|s| {
            for i in 0..microphone_names().len() {
                s.spawn(move || {
                    let _c = Com::join();
                    let _on_time = audio_priority();
                    let (d, me) = mics().unwrap().swap_remove(i);
                    let (cap, mut m, mut buf) = (Capture::of_device(&d, 0).unwrap(), Monitor::open().unwrap(), vec![]);
                    let (t0, mut dry, mut was, mut late, mut n) = (Instant::now(), 0, false, 0.0, 0);
                    while t0.elapsed().as_secs() < 60 {
                        unsafe { windows::Win32::System::Threading::WaitForSingleObject(cap.event, 20) };
                        buf.clear();
                        cap.read(&mut buf).unwrap();
                        m.pass(&buf, 0.0).unwrap();
                        dry += (was && !m.ring.ready) as i32;
                        was = m.ring.ready;
                        late += (m.ring.q.len() as f64 + m.out.waiting().unwrap() as f64) / 48.0;
                        n += 1;
                    }
                    println!("DRY {}: {dry} times in a minute, {:.0} ms waiting", me.name, late / n as f64);
                });
            }
        });
    }

    #[test]
    fn sound_stays_whole_when_the_device_clock_is_off() {
        let mut bad = 0; // (Windows wakes a sleeping thread a little late, never on the dot)
        for ppm in [0.0, 20.0, -20.0, 100.0, -100.0, 300.0, -300.0] {
            for poll in [15.0, 15.6, 20.3, 20.9] {
                let (jumps, snr, swing) = drift(ppm, 30.0, poll);
                println!("clock {ppm:+} ppm, collected every {poll} ms: {jumps} jumps in half an hour, {snr:.0} dB, buffer moved {swing:.0} ms");
                bad += (jumps > 0 || snr < 80.0) as i32;
            }
        }
        assert_eq!(bad, 0);
    }
}

#[cfg(test)]
mod late_picture {
    use super::*;
    /// The real mixer and the real ffmpeg, with a tone as both sounds and a picture that comes `L` ms late.
    #[test]
    #[ignore]
    fn sound_stays_whole() {
        let ff = std::env::var("FF").unwrap();
        for late in [0.0, 0.15, 0.3, 0.6, 1.5] {
            let d = std::env::temp_dir().join(format!("echo-late-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            let ep = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
            let begin = Instant::now() - Duration::from_millis(160);
            let g = format!("testsrc=s=320x180:r=60:d=17,realtime,setpts=(RTCTIME/1000000-{ep:.3}-{late})/TB,fps=60,format=yuv420p[v]");
            let mut p = std::process::Command::new(&ff).current_dir(&d).args(["-v", "error", "-copyts", "-filter_complex", &g, "-thread_queue_size", "4096", "-f", "f32le", "-ar", "48000", "-ac", "6", "-i", "pipe:0",
                "-filter_complex", "[0:a]aresample=async=1000,asplit=3[s0][s1][s2];[s0]pan=stereo|c0=c0|c1=c1[a0];[s1]pan=stereo|c0=c2|c1=c3[a1];[s2]pan=stereo|c0=c4|c1=c5[a2]",
                "-map", "[v]", "-map", "[a0]", "-map", "[a1]", "-map", "[a2]", "-c:a", "aac", "-b:a", "320k", "-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency", "-g", "60", "-f", "mpegts", "o.ts"])
                .stdin(std::process::Stdio::piped()).spawn().unwrap();
            let (game, mic) = (Shared::default(), Shared::default());
            let end = Instant::now() + Duration::from_secs(14);
            for (r, hz) in [(game.clone(), 440.0f64), (mic.clone(), 300.0)] {
                std::thread::spawn(move || {
                    let _on = audio_priority();
                    let (t0, mut n) = (Instant::now(), 0usize);
                    while Instant::now() < end + Duration::from_secs(1) {
                        std::thread::sleep(Duration::from_millis(18));
                        let due = (t0.elapsed().as_secs_f64() * 100.0) as usize * 480;
                        let a: Vec<Frame> = (n..due).map(|i| [0.3 * (i as f64 * hz * std::f64::consts::TAU / 48000.0).sin() as f32; 2]).collect();
                        n = due;
                        r.lock().unwrap().push(&a);
                    }
                });
            }
            let mut pipe = p.stdin.take().unwrap();
            pipe.write_all(&vec![0; 1024 * 3 * FRAME]).unwrap();
            mix_from(&game, &mic, pipe, &Mix { game: true, mic: Some(String::new()), split: true, start: Some(begin) }, || Instant::now() > end);
            std::thread::sleep(Duration::from_secs(3));
            let _ = p.kill();
            let _ = p.wait();
            for (i, what) in [(1, "PC sound"), (2, "voice")] {
                let o = std::process::Command::new(&ff).current_dir(&d).args(["-v", "quiet", "-ss", "3", "-t", "9", "-i", "o.ts", "-map", &format!("0:a:{i}"), "-ac", "1", "-f", "f32le", "-"]).output().unwrap().stdout;
                let x: Vec<f32> = o.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap()).abs()).collect();
                let q: Vec<bool> = x.chunks(240).map(|c| c.iter().fold(0f32, |m, v| m.max(*v)) < 0.2).collect();
                let holes = q.windows(2).filter(|w| !w[0] && w[1]).count();
                println!("picture {:4.0} ms late, {what}: {:.1} s checked, {holes} holes, {} ms missing", late * 1000.0, x.len() as f64 / 48000.0, q.iter().filter(|q| **q).count() * 5);
            }
            let _ = std::fs::remove_dir_all(&d);
        }
    }
}
