// Echo - Copyright (C) 2026 Echocapture and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Writes the buffer's pieces the way ffmpeg does: MPEG-TS files of a few seconds with one video and up to three sounds,
//! and a list of when each begins and ends.
use std::collections::VecDeque;
use std::fs::File;
use std::io::{Result, Write};
use std::path::PathBuf;

const PMT: u16 = 0x1000;
const FIRST: u16 = 0x100; // the video; the sounds come after it
const HEAD_START: i64 = 126_000; // ffmpeg writes every time 1.4 s later (nothing may be negative)
const HOLD: i64 = 90_000; // a stream that stops doesn't hold the others back longer than this

struct Packet {
    stream: usize,
    pts: i64, // 1/90000 s
    key: bool,
    data: Vec<u8>,
}

pub struct Pieces {
    dir: PathBuf,
    length: i64,
    sounds: usize,
    waiting: Vec<VecDeque<Packet>>,
    seen: Vec<i64>,
    file: Option<File>,
    counters: [u8; 6], // tables (2), then the streams
    n: u32,
    first: Option<i64>,
    began: i64,
    last: i64,
    buf: Vec<u8>,
}

impl Pieces {
    pub fn new(dir: PathBuf, seconds: f64, sounds: usize) -> Pieces {
        let streams = 1 + sounds;
        Pieces {
            dir, sounds, length: (seconds * 90000.0) as i64, waiting: (0..streams).map(|_| VecDeque::new()).collect(), seen: vec![i64::MIN; streams],
            file: None, counters: [0; 6], n: 0, first: None, began: 0, last: 0, buf: vec![],
        }
    }

    /// Add a picture (stream 0) or a bit of sound. Written once the other streams have come as far, so a piece holds
    /// everything that belongs in it.
    pub fn add(&mut self, stream: usize, pts: i64, key: bool, parts: &[&[u8]]) -> Result<()> {
        let data = parts.concat(); // (no reusing: every buffer would grow to the biggest picture's size)
        self.seen[stream] = pts;
        self.waiting[stream].push_back(Packet { stream, pts, key, data });
        let ready = *self.seen.iter().min().unwrap();
        let latest = *self.seen.iter().max().unwrap();
        self.write(ready.max(latest - HOLD))
    }

    fn write(&mut self, upto: i64) -> Result<()> {
        loop {
            let next = (0..self.waiting.len()).filter_map(|s| self.waiting[s].front().map(|p| (p.pts, s))).min();
            let Some((_, s)) = next.filter(|n| n.0 <= upto) else { return Ok(()) };
            let p = self.waiting[s].pop_front().unwrap();
            self.packet(&p)?;
        }
    }

    fn packet(&mut self, p: &Packet) -> Result<()> {
        if p.stream == 0 {
            let first = *self.first.get_or_insert(p.pts);
            if p.key && p.pts >= first + self.length * (self.n as i64 + 1) {
                self.close(p.pts)?;
                self.n += 1;
                self.began = p.pts;
            }
            self.last = p.pts;
        }
        self.buf.clear();
        if self.file.is_none() {
            self.file = Some(File::create(self.dir.join(format!("seg_{:06}.ts", self.n)))?);
            self.tables();
        } else if p.stream == 0 && p.key {
            self.tables();
        }
        self.pes(p);
        self.file.as_mut().unwrap().write_all(&self.buf) // straight to disk: a save reads what's there
    }

    fn close(&mut self, end: i64) -> Result<()> {
        if self.file.take().is_some() {
            let mut list = std::fs::OpenOptions::new().create(true).append(true).open(self.dir.join("pieces.csv"))?;
            list.write_all(format!("seg_{:06}.ts,{:.6},{:.6}\n", self.n, self.began as f64 / 90000.0, end as f64 / 90000.0).as_bytes())?;
        }
        Ok(())
    }

    pub fn finish(&mut self, frame: i64) -> Result<()> {
        self.write(i64::MAX)?;
        self.close(self.last + frame)
    }

    fn tables(&mut self) {
        let mut pmt = vec![0x02, 0xb0, 0, 0, 1, 0xc1, 0, 0, 0xe0 | (FIRST >> 8) as u8, FIRST as u8, 0xf0, 0];
        for i in 0..=self.sounds as u16 {
            pmt.extend([if i == 0 { 0x1b } else { 0x0f }, 0xe0 | ((FIRST + i) >> 8) as u8, (FIRST + i) as u8, 0xf0, 0]);
        }
        let pat = vec![0x00, 0xb0, 0, 0, 1, 0xc1, 0, 0, 0, 1, 0xe0 | (PMT >> 8) as u8, PMT as u8];
        for (i, (id, mut t)) in [(0, pat), (PMT, pmt)].into_iter().enumerate() {
            t[2] = (t.len() - 3 + 4) as u8;
            let c = crc(&t);
            t.extend(c.to_be_bytes());
            let at = self.buf.len();
            self.buf.extend([0x47, 0x40 | (id >> 8) as u8, id as u8, 0x10 | self.counters[i], 0]);
            self.buf.extend(&t);
            self.buf.resize(at + 188, 0xff);
            self.counters[i] = (self.counters[i] + 1) & 15;
        }
    }

    fn pes(&mut self, p: &Packet) {
        let t = (p.pts + HEAD_START) as u64;
        let len = p.data.len() + 8;
        let size = if p.stream == 0 || len > 0xffff { 0 } else { len as u16 };
        let id = if p.stream == 0 { 0xe0 } else { 0xc0 + p.stream as u8 - 1 };
        let head = [
            0, 0, 1, id, (size >> 8) as u8, size as u8, 0x84, 0x80, 5,
            0x21 | (t >> 29) as u8 & 14, (t >> 22) as u8, (t >> 14) as u8 | 1, (t >> 7) as u8, (t << 1) as u8 | 1,
        ];
        let pid = FIRST + p.stream as u16;
        let mut left = head.iter().chain(&p.data);
        let mut todo = head.len() + p.data.len();
        let mut start = true;
        while todo > 0 {
            let c = &mut self.counters[2 + p.stream];
            self.buf.extend([0x47, (start as u8) << 6 | (pid >> 8) as u8, pid as u8]);
            // the first packet of a picture also carries the clock, and says if a file can start here
            let clock = start && p.stream == 0;
            let extra = if clock { 8 } else { 0 };
            let n = todo.min(184 - extra);
            let pad = 184 - n;
            self.buf.push(if pad > 0 { 0x30 } else { 0x10 } | *c);
            *c = (*c + 1) & 15;
            if pad > 0 {
                self.buf.push(pad as u8 - 1);
                if pad > 1 {
                    self.buf.push(if clock { 0x10 | (p.key as u8) << 6 } else { 0 });
                    let mut used = 2;
                    if clock {
                        let c = (t - 63_000).max(0); // 0.7 s before it's shown, like ffmpeg
                        self.buf.extend([(c >> 25) as u8, (c >> 17) as u8, (c >> 9) as u8, (c >> 1) as u8, (c << 7) as u8 | 0x7e, 0]);
                        used = 8;
                    }
                    self.buf.resize(self.buf.len() + pad - used, 0xff);
                }
            }
            if start {
                self.buf.extend(left.by_ref().take(n));
            } else {
                let at = p.data.len() - todo;
                self.buf.extend_from_slice(&p.data[at..at + n]);
            }
            todo -= n;
            start = false;
        }
    }
}

fn crc(d: &[u8]) -> u32 {
    d.iter().fold(!0, |c, b| (0..8).fold(c ^ (*b as u32) << 24, |c, _| if c >> 31 == 1 { c << 1 ^ 0x04c1_1db7 } else { c << 1 }))
}
