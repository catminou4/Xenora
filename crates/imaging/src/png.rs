// SPDX-License-Identifier: GPL-3.0-or-later
//! PNG decoding from the public PNG specification (ISO/IEC 15948).
use crate::{Error, Image, MAX_IMAGE_BYTES, MAX_INPUT_BYTES, checked_rgba_len, zeroed};

const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const MAX_FILTERED: usize = MAX_IMAGE_BYTES * 2 + 8192 * 7;
const ADAM7: [(usize, usize, usize, usize); 7] = [
    (0, 0, 8, 8),
    (4, 0, 8, 8),
    (0, 4, 4, 8),
    (2, 0, 4, 4),
    (0, 2, 2, 4),
    (1, 0, 2, 2),
    (0, 1, 1, 2),
];

const fn crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut index = 0;
    while index < table.len() {
        let mut crc = index as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
            bit += 1;
        }
        table[index] = crc;
        index += 1;
    }
    table
}

fn crc32(bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = crc_table();
    let mut crc = u32::MAX;
    for &byte in bytes {
        crc = (crc >> 8) ^ TABLE[((crc as u8) ^ byte) as usize];
    }
    !crc
}

fn take<'a>(input: &mut &'a [u8], count: usize) -> Result<&'a [u8], Error> {
    let (head, tail) = input.split_at_checked(count).ok_or(Error::Truncated)?;
    *input = tail;
    Ok(head)
}

fn be32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes(bytes.try_into().expect("four-byte field"))
}

struct Header {
    width: u32,
    height: u32,
    depth: usize,
    color: u8,
    channels: usize,
    interlaced: bool,
}

impl Header {
    fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() != 13 {
            return Err(Error::Invalid("PNG IHDR length"));
        }
        let width = be32(&bytes[..4]);
        let height = be32(&bytes[4..8]);
        if width > 0x7fff_ffff || height > 0x7fff_ffff {
            return Err(Error::Invalid("PNG dimensions"));
        }
        checked_rgba_len(width, height)?;
        let depth = usize::from(bytes[8]);
        let color = bytes[9];
        let channels = match (color, depth) {
            (0, 1 | 2 | 4 | 8 | 16) | (3, 1 | 2 | 4 | 8) => 1,
            (2, 8 | 16) => 3,
            (4, 8 | 16) => 2,
            (6, 8 | 16) => 4,
            _ => return Err(Error::Invalid("PNG color type or depth")),
        };
        if bytes[10] != 0 || bytes[11] != 0 || bytes[12] > 1 {
            return Err(Error::Invalid(
                "PNG compression, filter or interlace method",
            ));
        }
        Ok(Self {
            width,
            height,
            depth,
            color,
            channels,
            interlaced: bytes[12] == 1,
        })
    }

    fn passes(&self) -> Vec<Pass> {
        let geometry: &[(usize, usize, usize, usize)] = if self.interlaced {
            &ADAM7
        } else {
            &[(0, 0, 1, 1)]
        };
        geometry
            .iter()
            .filter_map(|&(x, y, dx, dy)| {
                let width = (self.width as usize).saturating_sub(x).div_ceil(dx);
                let height = (self.height as usize).saturating_sub(y).div_ceil(dy);
                (width != 0 && height != 0).then_some(Pass {
                    x,
                    y,
                    dx,
                    dy,
                    width,
                    height,
                    row_bytes: (width * self.depth * self.channels).div_ceil(8),
                })
            })
            .collect()
    }
}

struct Pass {
    x: usize,
    y: usize,
    dx: usize,
    dy: usize,
    width: usize,
    height: usize,
    row_bytes: usize,
}

fn validate_transparency(
    header: &Header,
    palette: Option<&[u8]>,
    bytes: &[u8],
) -> Result<(), Error> {
    let max = (1u32 << header.depth) - 1;
    let valid = match header.color {
        0 | 2 => {
            bytes.len() == header.channels * 2
                && bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .all(|pair| u32::from(u16::from_be_bytes(*pair)) <= max)
        }
        3 => palette.is_some_and(|p| bytes.len() <= p.len() / 3),
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(Error::Invalid("PNG tRNS"))
    }
}

pub(crate) fn decode(mut input: &[u8]) -> Result<Image, Error> {
    if take(&mut input, SIGNATURE.len())? != SIGNATURE {
        return Err(Error::Invalid("PNG signature"));
    }
    if input.len() > MAX_INPUT_BYTES {
        return Err(Error::Limit);
    }
    let mut header = None;
    let mut palette = None;
    let mut transparency = None;
    let mut compressed = Vec::new();
    let mut seen_idat = false;
    let mut ended_idat = false;
    loop {
        let length = be32(take(&mut input, 4)?) as usize;
        if length > 0x7fff_ffff {
            return Err(Error::Invalid("PNG chunk length"));
        }
        let chunk = take(&mut input, length + 4)?;
        let (kind, bytes) = chunk.split_at(4);
        let expected_crc = be32(take(&mut input, 4)?);
        if crc32(chunk) != expected_crc {
            return Err(Error::Invalid("PNG chunk CRC"));
        }
        if !kind.iter().all(u8::is_ascii_alphabetic) || !kind[2].is_ascii_uppercase() {
            return Err(Error::Invalid("PNG chunk type"));
        }
        if header.is_none() && kind != b"IHDR" {
            return Err(Error::Invalid("PNG missing initial IHDR"));
        }
        if seen_idat && kind != b"IDAT" {
            ended_idat = true;
        }
        match kind {
            b"IHDR" if header.is_none() => header = Some(Header::parse(bytes)?),
            b"PLTE" if palette.is_none() && transparency.is_none() && !seen_idat => {
                let h = header.as_ref().expect("IHDR checked");
                let count = bytes.len() / 3;
                if !bytes.len().is_multiple_of(3)
                    || !(1..=256).contains(&count)
                    || matches!(h.color, 0 | 4)
                    || (h.color == 3 && count > 1 << h.depth)
                {
                    return Err(Error::Invalid("PNG PLTE"));
                }
                palette = Some(bytes);
            }
            b"tRNS" if transparency.is_none() && !seen_idat => {
                validate_transparency(header.as_ref().expect("IHDR checked"), palette, bytes)?;
                transparency = Some(bytes);
            }
            b"IDAT" if !ended_idat => {
                if header.as_ref().expect("IHDR checked").color == 3 && palette.is_none() {
                    return Err(Error::Invalid("PNG missing PLTE"));
                }
                seen_idat = true;
                compressed
                    .try_reserve(bytes.len())
                    .map_err(|_| Error::Limit)?;
                compressed.extend_from_slice(bytes);
            }
            b"IEND" if seen_idat && bytes.is_empty() && input.is_empty() => break,
            b"IHDR" | b"PLTE" | b"tRNS" | b"IDAT" | b"IEND" => {
                return Err(Error::Invalid("PNG chunk order or length"));
            }
            _ if kind[0].is_ascii_uppercase() => {
                return Err(Error::Unsupported("PNG critical chunk"));
            }
            _ => {}
        }
    }
    let header = header.ok_or(Error::Invalid("PNG missing IHDR"))?;
    let passes = header.passes();
    let filtered_len = passes
        .iter()
        .try_fold(0usize, |total, pass| {
            total.checked_add((pass.row_bytes + 1).checked_mul(pass.height)?)
        })
        .filter(|&len| len <= MAX_FILTERED)
        .ok_or(Error::Limit)?;
    let mut filtered = xenora_streaming::decode_zlib_exact(&compressed, filtered_len)
        .map_err(|_| Error::Invalid("PNG zlib data"))?;
    drop(compressed);
    let mut rgba = zeroed(checked_rgba_len(header.width, header.height)?)?;
    let bpp = (header.depth * header.channels).div_ceil(8);
    let mut offset = 0;
    for pass in passes {
        let row_size = pass.row_bytes + 1;
        for y in 0..pass.height {
            let (earlier, rest) = filtered.split_at_mut(offset);
            let (filter, row) = rest[..row_size].split_first_mut().expect("filter byte");
            let previous = (y != 0).then(|| &earlier[offset - pass.row_bytes..offset]);
            unfilter(*filter, row, previous, bpp)?;
            for x in 0..pass.width {
                let pixel = pixel(&header, row, x, palette, transparency)?;
                let column = pass.x + x * pass.dx;
                let line = pass.y + y * pass.dy;
                let destination = (line * header.width as usize + column) * 4;
                rgba[destination..destination + 4].copy_from_slice(&pixel);
            }
            offset += row_size;
        }
    }
    Ok(Image {
        width: header.width,
        height: header.height,
        rgba,
    })
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (a, b, c) = (i32::from(a), i32::from(b), i32::from(c));
    let p = a + b - c;
    let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

fn unfilter(filter: u8, row: &mut [u8], previous: Option<&[u8]>, bpp: usize) -> Result<(), Error> {
    if filter > 4 {
        return Err(Error::Invalid("PNG row filter"));
    }
    for i in 0..row.len() {
        let a = if i >= bpp { row[i - bpp] } else { 0 };
        let b = previous.map_or(0, |p| p[i]);
        let c = if i >= bpp {
            previous.map_or(0, |p| p[i - bpp])
        } else {
            0
        };
        let predictor = match filter {
            0 => 0,
            1 => a,
            2 => b,
            3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
            _ => paeth(a, b, c),
        };
        row[i] = row[i].wrapping_add(predictor);
    }
    Ok(())
}

fn sample(row: &[u8], index: usize, depth: usize) -> u16 {
    match depth {
        16 => u16::from_be_bytes([row[index * 2], row[index * 2 + 1]]),
        8 => u16::from(row[index]),
        _ => {
            let bit = index * depth;
            u16::from((row[bit / 8] >> (8 - depth - bit % 8)) & ((1u8 << depth) - 1))
        }
    }
}

fn pixel(
    header: &Header,
    row: &[u8],
    x: usize,
    palette: Option<&[u8]>,
    transparency: Option<&[u8]>,
) -> Result<[u8; 4], Error> {
    let mut samples = [0u16; 4];
    for (channel, value) in samples.iter_mut().take(header.channels).enumerate() {
        *value = sample(row, x * header.channels + channel, header.depth);
    }
    let max = (1u32 << header.depth) - 1;
    let scale = |value: u16| ((u32::from(value) * 255 + max / 2) / max) as u8;
    let transparent = transparency.is_some_and(|key| {
        key.as_chunks::<2>()
            .0
            .iter()
            .zip(samples.iter())
            .all(|(pair, &value)| u16::from_be_bytes(*pair) == value)
    });
    let opaque = if transparent { 0 } else { 255 };
    let gray = scale(samples[0]);
    Ok(match header.color {
        0 => [gray, gray, gray, opaque],
        2 => [gray, scale(samples[1]), scale(samples[2]), opaque],
        3 => {
            let index = usize::from(samples[0]);
            let color = palette
                .and_then(|p| p.get(index * 3..index * 3 + 3))
                .ok_or(Error::Invalid("PNG palette index"))?;
            [
                color[0],
                color[1],
                color[2],
                transparency
                    .and_then(|p| p.get(index))
                    .copied()
                    .unwrap_or(255),
            ]
        }
        4 => [gray, gray, gray, scale(samples[1])],
        6 => [
            gray,
            scale(samples[1]),
            scale(samples[2]),
            scale(samples[3]),
        ],
        _ => return Err(Error::Invalid("PNG color type")),
    })
}

pub(crate) fn encode(image: &Image) -> Result<Vec<u8>, Error> {
    let stride = image.width as usize * 4;
    let mut filtered = Vec::with_capacity(image.rgba.len() + image.height as usize);
    let mut sub = vec![0; stride];
    let mut paeth_row = vec![0; stride];
    for (y, row) in image.rgba.chunks_exact(stride).enumerate() {
        for (x, &p) in row.iter().enumerate() {
            let a = if x >= 4 { row[x - 4] } else { 0 };
            let b = if y > 0 {
                image.rgba[(y - 1) * stride + x]
            } else {
                0
            };
            let c = if y > 0 && x >= 4 {
                image.rgba[(y - 1) * stride + x - 4]
            } else {
                0
            };
            sub[x] = p.wrapping_sub(a);
            paeth_row[x] = p.wrapping_sub(paeth(a, b, c));
        }
        let score = |data: &[u8]| {
            data.iter()
                .map(|&b| u64::from((b as i8).unsigned_abs()))
                .sum::<u64>()
        };
        let (kind, data) = [(0, row), (1, sub.as_slice()), (4, paeth_row.as_slice())]
            .into_iter()
            .min_by_key(|(_, row)| score(row))
            .unwrap();
        filtered.push(kind);
        filtered.extend_from_slice(data);
    }
    // RFC 1950 zlib wrapper with RFC 1951 stored blocks.
    let mut compressed = vec![0x78, 0x01];
    let blocks = filtered.len().div_ceil(65535);
    for (i, block) in filtered.chunks(65535).enumerate() {
        compressed.push(u8::from(i + 1 == blocks));
        let len = block.len() as u16;
        compressed.extend_from_slice(&len.to_le_bytes());
        compressed.extend_from_slice(&(!len).to_le_bytes());
        compressed.extend_from_slice(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for value in filtered {
        a = (a + u32::from(value)) % 65521;
        b = (b + a) % 65521;
    }
    compressed.extend_from_slice(&((b << 16) | a).to_be_bytes());
    fn chunk(output: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
        output.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = output.len();
        output.extend_from_slice(name);
        output.extend_from_slice(data);
        output.extend_from_slice(&crc32(&output[start..]).to_be_bytes());
    }
    let mut output = SIGNATURE.to_vec();
    let mut header = image.width.to_be_bytes().to_vec();
    header.extend_from_slice(&image.height.to_be_bytes());
    header.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut output, b"IHDR", &header);
    for data in compressed.chunks(1 << 20) {
        chunk(&mut output, b"IDAT", data);
    }
    chunk(&mut output, b"IEND", &[]);
    Ok(output)
}
