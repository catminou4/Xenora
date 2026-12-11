// SPDX-License-Identifier: GPL-3.0-or-later
//! TIFF 6.0 chunky 8-bit strips and tiles with bounded IFD traversal.
use crate::{Error, Image, MAX_IMAGE_BYTES, checked_rgba_len, zeroed};
use std::collections::{BTreeMap, BTreeSet};
struct Reader<'a> {
    bytes: &'a [u8],
    little: bool,
}
impl Reader<'_> {
    fn range(&self, offset: usize, size: usize) -> Result<&[u8], Error> {
        self.bytes
            .get(offset..offset.checked_add(size).ok_or(Error::Limit)?)
            .ok_or(Error::Truncated)
    }
    fn word(&self, offset: usize) -> Result<usize, Error> {
        let bytes = self.range(offset, 2)?.try_into().unwrap();
        Ok(if self.little {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        } as usize)
    }
    fn long(&self, offset: usize) -> Result<usize, Error> {
        let bytes = self.range(offset, 4)?.try_into().unwrap();
        Ok(if self.little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        } as usize)
    }
    fn values(&self, entry: usize) -> Result<Vec<usize>, Error> {
        let ty = self.word(entry + 2)?;
        let size = match ty {
            1 => 1,
            3 => 2,
            4 => 4,
            _ => return Err(Error::Unsupported("TIFF field type")),
        };
        let count = self.long(entry + 4)?;
        if count > 65536 {
            return Err(Error::Limit);
        }
        let offset = if count * size <= 4 {
            entry + 8
        } else {
            self.long(entry + 8)?
        };
        self.range(offset, count * size)?;
        (0..count)
            .map(|i| match size {
                1 => Ok(self.bytes[offset + i] as usize),
                2 => self.word(offset + i * 2),
                _ => self.long(offset + i * 4),
            })
            .collect()
    }
}
fn packbits(input: &[u8], len: usize) -> Result<Vec<u8>, Error> {
    let mut output = Vec::with_capacity(len);
    let mut i = 0;
    while i < input.len() {
        let code = input[i] as i8;
        i += 1;
        if code == -128 {
            continue;
        }
        let count = if code >= 0 {
            code as usize + 1
        } else {
            (1 - i16::from(code)) as usize
        };
        if output.len() + count > len {
            return Err(Error::Invalid("TIFF PackBits overflow"));
        }
        if code >= 0 {
            output.extend_from_slice(input.get(i..i + count).ok_or(Error::Truncated)?);
            i += count;
        } else {
            let byte = *input.get(i).ok_or(Error::Truncated)?;
            i += 1;
            output.resize(output.len() + count, byte);
        }
    }
    if output.len() != len {
        return Err(Error::Truncated);
    }
    Ok(output)
}
pub(crate) fn decode(input: &[u8]) -> Result<Vec<Image>, Error> {
    let reader = Reader {
        bytes: input,
        little: input.starts_with(b"II"),
    };
    if reader.word(2)? != 42 {
        return Err(Error::Invalid("TIFF magic"));
    }
    let mut ifd = reader.long(4)?;
    let mut seen = BTreeSet::new();
    let mut frames = Vec::new();
    let mut total = 0;
    while ifd != 0 {
        if !seen.insert(ifd) {
            return Err(Error::Invalid("TIFF IFD cycle"));
        }
        if seen.len() > 1024 {
            return Err(Error::Limit);
        }
        let count = reader.word(ifd)?;
        if count > 4096 {
            return Err(Error::Limit);
        }
        reader.range(ifd + 2, count * 12 + 4)?;
        let mut tags = BTreeMap::new();
        for i in 0..count {
            let entry = ifd + 2 + i * 12;
            let tag = reader.word(entry)?;
            if matches!(
                tag,
                256 | 257
                    | 258
                    | 259
                    | 262
                    | 273
                    | 274
                    | 277
                    | 278
                    | 279
                    | 284
                    | 317
                    | 322
                    | 323
                    | 324
                    | 325
                    | 338
            ) && tags.insert(tag, reader.values(entry)?).is_some()
            {
                return Err(Error::Invalid("TIFF duplicate tag"));
            }
        }
        ifd = reader.long(ifd + 2 + count * 12)?;
        let value = |tag, default| -> Result<usize, Error> {
            match tags.get(&tag) {
                Some(v) if v.len() == 1 => Ok(v[0]),
                Some(_) => Err(Error::Invalid("TIFF scalar")),
                None => Ok(default),
            }
        };
        let (w, h) = (value(256, 0)?, value(257, 0)?);
        let len = checked_rgba_len(w as u32, h as u32)?;
        total += len;
        if total > MAX_IMAGE_BYTES {
            return Err(Error::Limit);
        }
        let channels = value(277, 1)?;
        let photo = value(262, 1)?;
        if !matches!((photo, channels), (0 | 1, 1) | (2, 3 | 4))
            || value(284, 1)? != 1
            || value(274, 1)? != 1
        {
            return Err(Error::Unsupported("TIFF pixel layout"));
        }
        if tags
            .get(&258)
            .is_none_or(|v| v.len() != channels || v.iter().any(|&b| b != 8))
        {
            return Err(Error::Unsupported("TIFF sample depth"));
        }
        let associated = if channels == 4 {
            match value(338, 0)? {
                1 => true,
                2 => false,
                _ => return Err(Error::Unsupported("TIFF alpha type")),
            }
        } else {
            false
        };
        let tiled = tags.contains_key(&324);
        let (tw, th, offsets, counts) = if tiled {
            (
                value(322, 0)?,
                value(323, 0)?,
                tags.get(&324),
                tags.get(&325),
            )
        } else {
            (w, value(278, h)?, tags.get(&273), tags.get(&279))
        };
        if tw == 0 || th == 0 || tw > 8192 || (tiled && th > 8192) {
            return Err(Error::Limit);
        }
        let th = if tiled { th } else { th.min(h) };
        let nx = w.div_ceil(tw);
        let ny = h.div_ceil(th);
        let offsets = offsets.ok_or(Error::Invalid("TIFF offsets"))?;
        let counts = counts.ok_or(Error::Invalid("TIFF byte counts"))?;
        if offsets.len() != nx * ny || counts.len() != offsets.len() {
            return Err(Error::Invalid("TIFF segment counts"));
        }
        let mut rgba = zeroed(len)?;
        let compression = value(259, 1)?;
        let predictor = value(317, 1)?;
        if predictor != 1 && (predictor != 2 || !matches!(compression, 8 | 32946)) {
            return Err(Error::Unsupported("TIFF predictor"));
        }
        let mut decoded_total = 0usize;
        for (i, (&offset, &count)) in offsets.iter().zip(counts).enumerate() {
            let (x, y) = (i % nx * tw, i / nx * th);
            let rows = if tiled { th } else { th.min(h - y) };
            let expected = tw
                .checked_mul(rows)
                .and_then(|v| v.checked_mul(channels))
                .ok_or(Error::Limit)?;
            decoded_total = decoded_total.checked_add(expected).ok_or(Error::Limit)?;
            if decoded_total > MAX_IMAGE_BYTES * 2 {
                return Err(Error::Limit);
            }
            let encoded = reader.range(offset, count)?;
            let mut bytes = match compression {
                1 if count == expected => encoded.to_vec(),
                1 => return Err(Error::Invalid("TIFF segment length")),
                32773 => packbits(encoded, expected)?,
                8 | 32946 => xenora_streaming::decode_zlib_exact(encoded, expected)
                    .map_err(|_| Error::Invalid("TIFF Deflate"))?,
                _ => return Err(Error::Unsupported("TIFF compression")),
            };
            if predictor == 2 {
                for row in bytes.chunks_exact_mut(tw * channels) {
                    for index in channels..row.len() {
                        row[index] = row[index].wrapping_add(row[index - channels]);
                    }
                }
            }
            for row in 0..rows.min(h - y) {
                for col in 0..tw.min(w - x) {
                    let p = &bytes[(row * tw + col) * channels..(row * tw + col + 1) * channels];
                    let gray = if photo == 0 { 255 - p[0] } else { p[0] };
                    let pixel = if channels == 1 {
                        [gray, gray, gray, 255]
                    } else if channels == 3 {
                        [p[0], p[1], p[2], 255]
                    } else if associated {
                        [
                            crate::unpremultiply(p[0], p[3]),
                            crate::unpremultiply(p[1], p[3]),
                            crate::unpremultiply(p[2], p[3]),
                            p[3],
                        ]
                    } else {
                        [p[0], p[1], p[2], p[3]]
                    };
                    let index = ((y + row) * w + x + col) * 4;
                    rgba[index..index + 4].copy_from_slice(&pixel);
                }
            }
        }
        frames.push(Image {
            width: w as u32,
            height: h as u32,
            rgba,
        });
    }
    if frames.is_empty() {
        return Err(Error::Invalid("TIFF empty IFD"));
    }
    Ok(frames)
}
