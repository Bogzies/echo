// Echo - Copyright (C) 2026 Echocapture and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! NVIDIA's video encoder, used directly (nvEncodeAPI64.dll comes with the driver). Only what the recorder needs.
use std::ffi::c_void;
use windows::core::{s, w, GUID};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

const API: u32 = 13 | 1 << 24;
const fn ver(n: u32) -> u32 {
    API | n << 16 | 7 << 28
}
const TOP: u32 = 1 << 31;
const H264: GUID = GUID::from_u128(0x6bc82762_4e63_4ca4_aa85_1e50f321f6bf);
const HIGH: GUID = GUID::from_u128(0xe7cbc309_4f7a_4b89_af2a_d537c92be310);
const P4: GUID = GUID::from_u128(0x90a7b826_df06_4862_b9d2_cd6d73a08681);
const NV12: u32 = 1;
const HIGH_QUALITY: u32 = 1;
const NULL: *mut c_void = std::ptr::null_mut();

#[repr(C)]
#[derive(Clone, Copy)]
struct Rate {
    version: u32,
    mode: u32,
    const_qp: [u32; 3],
    average: u32,
    max: u32,
    buffer: u32,
    buffer_start: u32,
    flags: u32,
    qps: [u32; 9],
    layers: [u32; 3],
    quality: u8,
    quality_part: u8,
    lookahead: u16,
    misc: u32,
    qp_map: u32,
    multipass: u32,
    rest: [u32; 6],
}
#[repr(C)]
#[derive(Clone, Copy)]
struct ConfigH264 {
    flags: u32,
    level: u32,
    idr_period: u32,
    a: [u32; 5],
    b: [u32; 5],
    intra: [u32; 2],
    refs: u32,
    slice_mode: u32,
    slice_data: u32,
    vui: [u32; 28],
    c: [u32; 10],
    r1: [u32; 264],
    r2: [*mut c_void; 64],
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Config {
    version: u32,
    profile: GUID,
    gop: u32,
    interval_p: i32,
    a: [u32; 3],
    rate: Rate,
    h264: ConfigH264,
    r1: [u32; 278],
    r2: [*mut c_void; 64],
}
#[repr(C)]
struct Preset {
    version: u32,
    r0: u32,
    config: Config,
    r1: [u32; 256],
    r2: [*mut c_void; 64],
}
#[repr(C)]
struct Init {
    version: u32,
    codec: GUID,
    preset: GUID,
    size: [u32; 2],
    aspect: [u32; 2],
    fps: [u32; 2],
    async_: u32,
    ptd: u32,
    flags: u32,
    private: [u32; 2],
    private_data: *mut c_void,
    config: *mut Config,
    max_size: [u32; 2],
    hints: [u32; 8],
    tuning: u32,
    format: u32,
    more: [u32; 2],
    r1: [u32; 284],
    r2: [*mut c_void; 64],
}
#[repr(C)]
struct Picture {
    version: u32,
    size: [u32; 3],
    flags: u32,
    index: u32,
    time: u64,
    duration: u64,
    input: *mut c_void,
    output: *mut c_void,
    event: *mut c_void,
    format: u32,
    structure: u32,
    kind: u32,
    codec: [u64; 192],
    rest: [u64; 217],
}
#[repr(C)]
struct Lock {
    version: u32,
    flags: u32,
    output: *mut c_void,
    slices: *mut u32,
    index: u32,
    status: u32,
    n_slices: u32,
    size: u32,
    time: u64,
    duration: u64,
    data: *mut u8,
    kind: u32,
    structure: u32,
    a: [u32; 12],
    stats: *mut c_void,
    b: [u32; 220],
    r2: [*mut c_void; 63],
    c: [u32; 8],
}
#[repr(C)]
struct Map {
    version: u32,
    sub: u32,
    input: *mut c_void,
    registered: *mut c_void,
    mapped: *mut c_void,
    format: u32,
    r1: [u32; 251],
    r2: [*mut c_void; 63],
}
#[repr(C)]
struct Register {
    version: u32,
    kind: u32,
    width: u32,
    height: u32,
    pitch: u32,
    sub: u32,
    resource: *mut c_void,
    registered: *mut c_void,
    format: u32,
    usage: u32,
    fence: *mut c_void,
    r1: [u32; 248],
    r2: [*mut c_void; 61],
}
#[repr(C)]
struct Bits {
    version: u32,
    a: [u32; 3],
    buffer: *mut c_void,
    ptr: *mut c_void,
    r1: [u32; 58],
    r2: [*mut c_void; 64],
}
#[repr(C)]
struct Open {
    version: u32,
    kind: u32,
    device: *mut c_void,
    reserved: *mut c_void,
    api: u32,
    r1: [u32; 253],
    r2: [*mut c_void; 64],
}
#[repr(C)]
struct List {
    version: u32,
    reserved: u32,
    f: [*mut c_void; 43],
    r2: [*mut c_void; 275],
}
const _: () = {
    assert!(size_of::<Rate>() == 128 && size_of::<ConfigH264>() == 1792 && size_of::<Config>() == 3584 && size_of::<Init>() == 1800);
    assert!(size_of::<Picture>() == 3352 && size_of::<Preset>() == 8 + 3584 + 1024 + 512 && size_of::<List>() == 8 + 318 * 8);
    assert!(size_of::<Lock>() == 1544 && size_of::<Map>() == 1544 && size_of::<Register>() == 1536 && size_of::<Bits>() == 776 && size_of::<Open>() == 1552);
};

type Ptr = *mut c_void;
type F1 = unsafe extern "system" fn(Ptr) -> i32;
type F2 = unsafe extern "system" fn(Ptr, Ptr) -> i32;

pub struct Encoder {
    f: Box<List>,
    enc: Ptr,
}
unsafe impl Send for Encoder {} // SAFETY: NVIDIA allows sending pictures and reading results on two threads
unsafe impl Sync for Encoder {}

/// A picture the encoder reads from the graphics card's memory.
pub struct Input(Ptr);
/// Where a result goes. (The driver keeps about 1.5 bytes of memory for every pixel of each one: have few.)
pub struct Output {
    bits: Ptr,
    mapped: Ptr,
}
unsafe impl Send for Input {} // SAFETY: only handles; one thread uses each at a time
unsafe impl Send for Output {}

pub struct Settings {
    pub w: u32,
    pub h: u32,
    pub fps: u32,
    pub quality: u8,
    pub max_bits: u32,
}

impl Encoder {
    /// `device`: the ID3D11Device. The same settings Echo gives ffmpeg (preset p4, VBR, constant quality, no B-frames).
    pub unsafe fn new(device: Ptr, s: &Settings) -> Result<Encoder, String> {
        let dll = LoadLibraryW(w!("nvEncodeAPI64.dll")).map_err(|_| "no NVIDIA encoder on this PC")?;
        let create = GetProcAddress(dll, s!("NvEncodeAPICreateInstance")).ok_or("the driver's encoder can't be opened")?;
        // SAFETY (here and below): every struct is plain data for which all zeros is valid
        let mut f: Box<List> = Box::new(std::mem::zeroed());
        f.version = ver(2);
        let r = std::mem::transmute::<unsafe extern "system" fn() -> isize, F1>(create)((&mut *f as *mut List).cast());
        if r != 0 {
            return Err(format!("the driver is too old for this encoder ({r})"));
        }
        let mut o: Open = std::mem::zeroed();
        (o.version, o.device, o.api) = (ver(1), device, API);
        let mut enc = NULL;
        let r = std::mem::transmute::<Ptr, F2>(f.f[29])((&mut o as *mut Open).cast(), (&mut enc as *mut Ptr).cast());
        let me = Encoder { f, enc };
        me.ok(r, "open")?;
        let mut p: Box<Preset> = Box::new(std::mem::zeroed());
        p.version = ver(5) | TOP;
        p.config.version = ver(9) | TOP;
        type Get = unsafe extern "system" fn(Ptr, GUID, GUID, u32, *mut Preset) -> i32;
        me.ok(std::mem::transmute::<Ptr, Get>(me.f.f[39])(me.enc, H264, P4, HIGH_QUALITY, &mut *p), "preset")?;
        let c = &mut p.config;
        c.version = ver(9) | TOP;
        (c.profile, c.gop, c.interval_p) = (HIGH, s.fps, 1);
        c.rate.version = ver(1);
        (c.rate.mode, c.rate.average, c.rate.max, c.rate.buffer, c.rate.buffer_start) = (1, 0, s.max_bits, s.max_bits.saturating_mul(2), 0);
        (c.rate.quality, c.rate.quality_part, c.rate.multipass, c.rate.lookahead) = (s.quality, 0, 0, 0);
        c.rate.flags &= !(1 << 3 | 1 << 5 | 1 << 8); // no adaptive quantisation, no looking ahead: like ffmpeg's defaults
        let h = &mut c.h264;
        h.flags = h.flags & !(1 << 7) | 1 << 12; // each key frame can start a file
        (h.idr_period, h.slice_mode, h.slice_data) = (s.fps, 3, 1);
        // what the colors mean: limited range, HD colors (bt709), a normal screen's curve
        h.vui[2..9].copy_from_slice(&[1, 5, 0, 1, 1, 13, 1]);
        let mut i: Box<Init> = Box::new(std::mem::zeroed());
        i.version = ver(7) | TOP;
        (i.codec, i.preset, i.size, i.aspect, i.max_size) = (H264, P4, [s.w, s.h], aspect(s.w, s.h), [s.w, s.h]);
        (i.fps, i.ptd, i.config, i.tuning) = ([s.fps, 1], 1, c, HIGH_QUALITY);
        me.ok(std::mem::transmute::<Ptr, F2>(me.f.f[11])(me.enc, (&mut *i as *mut Init).cast()), "start")?;
        Ok(me)
    }

    fn ok(&self, r: i32, what: &str) -> Result<(), String> {
        if r == 0 { Ok(()) } else { Err(format!("NVIDIA encoder, {what}: error {r}")) }
    }

    /// Make a texture (NV12) usable as input.
    pub unsafe fn input(&self, texture: Ptr, w: u32, h: u32) -> Result<Input, String> {
        let mut r: Register = std::mem::zeroed();
        (r.version, r.width, r.height, r.resource, r.format) = (ver(5), w, h, texture, NV12);
        self.ok(std::mem::transmute::<Ptr, F2>(self.f.f[30])(self.enc, (&mut r as *mut Register).cast()), "register")?;
        Ok(Input(r.registered))
    }

    pub unsafe fn output(&self) -> Result<Output, String> {
        let mut b: Bits = std::mem::zeroed();
        b.version = ver(1);
        self.ok(std::mem::transmute::<Ptr, F2>(self.f.f[14])(self.enc, (&mut b as *mut Bits).cast()), "buffer")?;
        Ok(Output { bits: b.buffer, mapped: NULL })
    }

    pub unsafe fn send(&self, pic: &Input, s: &mut Output, w: u32, h: u32, n: u64, key: bool) -> Result<(), String> {
        let mut m: Map = std::mem::zeroed();
        (m.version, m.registered) = (ver(4), pic.0);
        self.ok(std::mem::transmute::<Ptr, F2>(self.f.f[25])(self.enc, (&mut m as *mut Map).cast()), "map")?;
        s.mapped = m.mapped;
        let mut p: Picture = std::mem::zeroed();
        p.flags = if key { 2 } else { 0 };
        (p.version, p.size, p.index, p.time, p.duration) = (ver(7) | TOP, [w, h, 0], n as u32, n, 1);
        (p.input, p.output, p.format, p.structure) = (m.mapped, s.bits, m.format, 1);
        self.ok(std::mem::transmute::<Ptr, F2>(self.f.f[16])(self.enc, (&mut p as *mut Picture).cast()), "encode")
    }

    /// Wait for this picture's result. `f` gets the data and whether it's a key frame.
    pub unsafe fn receive<T>(&self, s: &mut Output, f: impl FnOnce(&[u8], bool) -> T) -> Result<T, String> {
        let mut l: Lock = std::mem::zeroed();
        (l.version, l.output) = (ver(2) | TOP, s.bits);
        self.ok(std::mem::transmute::<Ptr, F2>(self.f.f[17])(self.enc, (&mut l as *mut Lock).cast()), "result")?;
        let out = f(std::slice::from_raw_parts(l.data, l.size as usize), l.kind == 3);
        self.ok(std::mem::transmute::<Ptr, F2>(self.f.f[18])(self.enc, s.bits), "unlock")?;
        self.ok(std::mem::transmute::<Ptr, F2>(self.f.f[26])(self.enc, s.mapped), "unmap")?;
        s.mapped = NULL;
        Ok(out)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        if !self.enc.is_null() {
            unsafe { std::mem::transmute::<Ptr, F1>(self.f.f[27])(self.enc) };
        }
    }
}

fn aspect(w: u32, h: u32) -> [u32; 2] {
    let (mut a, mut b) = (w, h);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    [w / a, h / a]
}
