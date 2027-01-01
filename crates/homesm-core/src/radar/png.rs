//! Reading the pixels of a radar picture (docs/maps.md, "For rules"): a PNG
//! read row by row as it unpacks, with `miniz_oxide`'s streaming inflater,
//! so only two rows and the inflater's state are held, never the picture.
//! Eight bits a channel (grey, RGB, palette of 1 to 8 bits, grey with alpha,
//! RGBA), not interlaced: what weather services' map servers send.

use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

/// The widest and highest picture read.
const MAX_SIDE: u32 = 4096;
const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// A PNG's header and where its data is, in the bytes it was read from.
#[derive(Debug)]
pub struct Png<'a> {
    pub width: u32,
    pub height: u32,
    depth: u8,
    color: u8,
    palette: &'a [u8],
    trns: &'a [u8],
    data: Vec<&'a [u8]>,
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

/// Reads a PNG's chunks: its header, palette, transparency and data.
pub fn read(png: &[u8]) -> Result<Png<'_>, String> {
    if png.len() < 8 || png[..8] != SIGNATURE {
        return Err("not a PNG".into());
    }
    let mut p = 8;
    let mut head: Option<&[u8]> = None;
    let (mut palette, mut trns): (&[u8], &[u8]) = (&[], &[]);
    let mut data = Vec::new();
    while p + 12 <= png.len() {
        let len = be32(&png[p..]) as usize;
        let kind = &png[p + 4..p + 8];
        let body = png.get(p + 8..p + 8 + len).ok_or("the PNG ends inside a chunk")?;
        match kind {
            b"IHDR" => head = Some(body),
            b"PLTE" => palette = body,
            b"tRNS" => trns = body,
            b"IDAT" => data.push(body),
            b"IEND" => break,
            _ => {}
        }
        p += 12 + len;
    }
    let h = head.filter(|h| h.len() == 13).ok_or("the PNG has no header")?;
    let (width, height, depth, color) = (be32(h), be32(&h[4..]), h[8], h[9]);
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return Err(format!("a PNG of {width} × {height} is not read"));
    }
    if h[12] != 0 {
        return Err("an interlaced PNG is not read".into());
    }
    let ok = match color {
        0 | 2 | 4 | 6 => depth == 8,
        3 => matches!(depth, 1 | 2 | 4 | 8) && !palette.is_empty(),
        _ => false,
    };
    if !ok {
        return Err(format!(
            "a PNG of colour type {color} at {depth} bits is not read"
        ));
    }
    if data.is_empty() {
        return Err("the PNG has no data".into());
    }
    Ok(Png {
        width,
        height,
        depth,
        color,
        palette,
        trns,
        data,
    })
}

fn channels(color: u8) -> usize {
    match color {
        2 => 3,
        4 => 2,
        6 => 4,
        _ => 1,
    }
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (ia, ib, ic) = (i16::from(a), i16::from(b), i16::from(c));
    let p = ia + ib - ic;
    let (pa, pb, pc) = ((p - ia).abs(), (p - ib).abs(), (p - ic).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// Undoes a row's filter (`row[0]` is its type) against the row above.
fn unfilter(row: &mut [u8], above: &[u8], bpp: usize) -> Result<(), String> {
    let kind = row[0];
    let (_, cur) = row.split_at_mut(1);
    for i in 0..cur.len() {
        let a = if i >= bpp { cur[i - bpp] } else { 0 };
        let b = above[i];
        let c = if i >= bpp { above[i - bpp] } else { 0 };
        cur[i] = cur[i].wrapping_add(match kind {
            0 => 0,
            1 => a,
            2 => b,
            3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
            4 => paeth(a, b, c),
            k => return Err(format!("a PNG row with filter {k}")),
        });
    }
    Ok(())
}

impl Png<'_> {
    fn bytes_per_row(&self) -> usize {
        (self.width as usize * channels(self.color) * self.depth as usize).div_ceil(8)
    }

    /// One unfiltered row as RGBA.
    fn rgba(&self, row: &[u8], out: &mut [[u8; 4]]) {
        let alpha = |i: usize| self.trns.get(i).copied().unwrap_or(255);
        for (x, px) in out.iter_mut().enumerate() {
            *px = match self.color {
                0 => [row[x], row[x], row[x], 255],
                2 => {
                    let (r, g, b) = (row[3 * x], row[3 * x + 1], row[3 * x + 2]);
                    let clear =
                        self.trns.len() == 6 && [r, g, b] == [self.trns[1], self.trns[3], self.trns[5]];
                    [r, g, b, if clear { 0 } else { 255 }]
                }
                3 => {
                    let d = self.depth as usize;
                    let bit = x * d;
                    let i = ((row[bit / 8] >> (8 - d - bit % 8)) & ((1u16 << d) - 1) as u8) as usize;
                    match self.palette.get(3 * i..3 * i + 3) {
                        Some(c) => [c[0], c[1], c[2], alpha(i)],
                        None => [0, 0, 0, 0],
                    }
                }
                4 => [row[2 * x], row[2 * x], row[2 * x], row[2 * x + 1]],
                _ => [row[4 * x], row[4 * x + 1], row[4 * x + 2], row[4 * x + 3]],
            };
        }
    }

    /// Gives each row from the top as RGBA, up to (not including) `upto`,
    /// as it unpacks: two rows are held, never the picture.
    pub fn rows(&self, upto: u32, mut each: impl FnMut(u32, &[[u8; 4]])) -> Result<(), String> {
        let upto = upto.min(self.height);
        let n = self.bytes_per_row();
        let bpp = (channels(self.color) * self.depth as usize).div_ceil(8);
        let mut above = vec![0u8; n];
        let mut row = vec![0u8; n + 1];
        let mut px = vec![[0u8; 4]; self.width as usize];
        let mut filled = 0usize;
        let mut y = 0u32;
        let mut st = InflateState::new_boxed(DataFormat::Zlib);
        let mut chunks = self.data.iter();
        let mut input: &[u8] = chunks.next().copied().unwrap_or_default();
        let mut ended = false;
        while y < upto {
            let flush = if input.is_empty() && chunks.len() == 0 {
                MZFlush::Finish
            } else {
                MZFlush::None
            };
            let r = inflate(&mut st, input, &mut row[filled..], flush);
            input = &input[r.bytes_consumed..];
            filled += r.bytes_written;
            if filled == row.len() {
                unfilter(&mut row, &above, bpp)?;
                self.rgba(&row[1..], &mut px);
                each(y, &px);
                above.copy_from_slice(&row[1..]);
                filled = 0;
                y += 1;
                continue;
            }
            match r.status {
                Ok(MZStatus::StreamEnd) => ended = true,
                Ok(_) => {}
                Err(MZError::Buf) => {}
                Err(e) => return Err(format!("the PNG's data cannot be unpacked: {e:?}")),
            }
            if r.bytes_consumed == 0 && r.bytes_written == 0 {
                match chunks.next() {
                    Some(c) => input = c,
                    None if ended || flush == MZFlush::Finish => break,
                    None => {}
                }
            }
        }
        if y < upto {
            return Err(format!("the PNG ends after {y} of {} rows", self.height));
        }
        Ok(())
    }
}
