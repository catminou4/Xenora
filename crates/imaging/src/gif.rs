// SPDX-License-Identifier: GPL-3.0-or-later
//! GIF87a/89a indexed images, LSB-first LZW and logical-screen composition.
use crate::{Error, Image, MAX_IMAGE_BYTES, checked_rgba_len, zeroed};

fn take<'a>(input: &mut &'a [u8], count: usize) -> Result<&'a [u8], Error> {
    let (head, tail) = input.split_at_checked(count).ok_or(Error::Truncated)?;
    *input = tail;
    Ok(head)
}
fn word(bytes: &[u8]) -> usize {
    u16::from_le_bytes(bytes.try_into().unwrap()) as usize
}
fn palette(input: &mut &[u8], packed: u8) -> Result<Vec<[u8; 4]>, Error> {
    if packed & 128 == 0 {
        return Ok(Vec::new());
    }
    Ok(take(input, 3 * (2usize << (packed & 7)))?
        .as_chunks::<3>()
        .0
        .iter()
        .map(|p| [p[0], p[1], p[2], 255])
        .collect())
}
fn blocks(input: &mut &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    loop {
        let count = take(input, 1)?[0] as usize;
        if count == 0 {
            return Ok(out);
        }
        out.extend_from_slice(take(input, count)?);
    }
}
fn lzw(input: &[u8], minimum: u8, length: usize) -> Result<Vec<u8>, Error> {
    if !(2..=8).contains(&minimum) {
        return Err(Error::Invalid("GIF LZW minimum"));
    }
    let clear = 1usize << minimum;
    let end = clear + 1;
    let mut next = end + 1;
    let mut width = minimum as usize + 1;
    let mut prefixes = [0usize; 4096];
    let mut suffixes = [0u8; 4096];
    let mut stack = [0u8; 4096];
    let mut bit = 0;
    let mut previous = None;
    let mut started = false;
    let mut output = Vec::with_capacity(length);
    while bit + width <= input.len() * 8 {
        let mut code = 0;
        for i in 0..width {
            code |= usize::from((input[(bit + i) / 8] >> ((bit + i) % 8)) & 1) << i;
        }
        bit += width;
        if code == clear {
            started = true;
            next = end + 1;
            width = minimum as usize + 1;
            previous = None;
            continue;
        }
        if !started {
            return Err(Error::Invalid("GIF LZW missing clear"));
        }
        if code == end {
            return if output.len() == length {
                Ok(output)
            } else {
                Err(Error::Invalid("GIF LZW length"))
            };
        }
        let special = code == next;
        if code > next || (special && previous.is_none()) {
            return Err(Error::Invalid("GIF LZW code"));
        }
        let mut current = if special { previous.unwrap() } else { code };
        let mut used = 0;
        while current >= clear {
            if current <= end || current >= next || used == stack.len() {
                return Err(Error::Invalid("GIF LZW chain"));
            }
            stack[used] = suffixes[current];
            used += 1;
            current = prefixes[current];
        }
        let first = current as u8;
        if output.len() + 1 + used + usize::from(special) > length {
            return Err(Error::Invalid("GIF LZW overflow"));
        }
        output.push(first);
        output.extend(stack[..used].iter().rev());
        if special {
            output.push(first);
        }
        if let Some(old) = previous
            && next < 4096
        {
            prefixes[next] = old;
            suffixes[next] = first;
            next += 1;
            if next == 1 << width && width < 12 {
                width += 1;
            }
        }
        previous = Some(code);
    }
    Err(Error::Truncated)
}

pub(crate) fn decode(mut input: &[u8]) -> Result<Vec<Image>, Error> {
    take(&mut input, 6)?;
    let screen = take(&mut input, 7)?;
    let (width, height) = (word(&screen[..2]), word(&screen[2..4]));
    let len = checked_rgba_len(width as u32, height as u32)?;
    let global = palette(&mut input, screen[4])?;
    let background = global.get(screen[5] as usize).copied().unwrap_or([0; 4]);
    let mut canvas = zeroed(len)?;
    let mut frames = Vec::new();
    let mut transparent = None;
    let mut disposal = 0;
    loop {
        match take(&mut input, 1)?[0] {
            0x3b if !frames.is_empty() => return Ok(frames),
            0x21 => {
                let label = take(&mut input, 1)?[0];
                if label == 0xf9 {
                    let gce = take(&mut input, 6)?;
                    if gce[0] != 4 || gce[5] != 0 {
                        return Err(Error::Invalid("GIF graphics control"));
                    }
                    disposal = (gce[1] >> 2) & 7;
                    if disposal > 3 {
                        return Err(Error::Unsupported("GIF disposal"));
                    }
                    transparent = (gce[1] & 1 != 0).then_some(gce[4]);
                } else {
                    blocks(&mut input)?;
                    if label == 1 {
                        return Err(Error::Unsupported("GIF plain text"));
                    }
                }
            }
            0x2c => {
                if (frames.len() + 1) * len > MAX_IMAGE_BYTES || frames.len() >= 1024 {
                    return Err(Error::Limit);
                }
                let desc = take(&mut input, 9)?;
                let (x, y, w, h) = (
                    word(&desc[..2]),
                    word(&desc[2..4]),
                    word(&desc[4..6]),
                    word(&desc[6..8]),
                );
                if w == 0 || h == 0 || x + w > width || y + h > height {
                    return Err(Error::Invalid("GIF frame rectangle"));
                }
                let local = palette(&mut input, desc[8])?;
                let colors = if local.is_empty() { &global } else { &local };
                if colors.is_empty() || transparent.is_some_and(|i| i as usize >= colors.len()) {
                    return Err(Error::Invalid("GIF palette"));
                }
                let min = take(&mut input, 1)?[0];
                let encoded = blocks(&mut input)?;
                let indices = lzw(&encoded, min, w * h)?;
                let background = if transparent == Some(screen[5]) {
                    [0; 4]
                } else {
                    background
                };
                if frames.is_empty() {
                    for p in canvas.as_chunks_mut::<4>().0.iter_mut() {
                        p.copy_from_slice(&background);
                    }
                }
                let saved = (disposal == 3).then(|| canvas.clone());
                let rows: Vec<usize> = if desc[8] & 64 != 0 {
                    [(0, 8), (4, 8), (2, 4), (1, 2)]
                        .into_iter()
                        .flat_map(|(start, step)| (start..h).step_by(step))
                        .collect()
                } else {
                    (0..h).collect()
                };
                for (row, &target) in indices.chunks_exact(w).zip(&rows) {
                    for (column, &index) in row.iter().enumerate() {
                        if Some(index) == transparent {
                            continue;
                        }
                        let color = colors
                            .get(index as usize)
                            .ok_or(Error::Invalid("GIF palette index"))?;
                        let offset = ((y + target) * width + x + column) * 4;
                        canvas[offset..offset + 4].copy_from_slice(color);
                    }
                }
                frames.push(Image {
                    width: width as u32,
                    height: height as u32,
                    rgba: canvas.clone(),
                });
                if disposal == 2 {
                    for row in y..y + h {
                        for p in canvas[(row * width + x) * 4..(row * width + x + w) * 4]
                            .as_chunks_mut::<4>()
                            .0
                            .iter_mut()
                        {
                            p.copy_from_slice(&background);
                        }
                    }
                } else if let Some(saved) = saved {
                    canvas = saved;
                }
                transparent = None;
                disposal = 0;
            }
            _ => return Err(Error::Invalid("GIF block")),
        }
    }
}

pub(crate) fn encode(image: &Image) -> Result<Vec<u8>, Error> {
    use std::collections::BTreeMap;
    let mut exact = BTreeMap::new();
    let transparent = image.rgba.as_chunks::<4>().0.iter().any(|p| p[3] < 128);
    let available = 256 - usize::from(transparent);
    let mut colors = Vec::new();
    let mut overflow = false;
    for p in image.rgba.as_chunks::<4>().0.iter() {
        if p[3] < 128 {
            continue;
        }
        let key = [p[0], p[1], p[2]];
        if let std::collections::btree_map::Entry::Vacant(entry) = exact.entry(key) {
            if colors.len() == available {
                overflow = true;
                break;
            }
            entry.insert(colors.len() as u8);
            colors.push(key);
        }
    }
    if overflow {
        // Fixed RGB cube with at most 252 entries, independent of input size.
        colors = (0..252)
            .map(|i| {
                [
                    (i / 42 * 255 / 5) as u8,
                    (i / 6 % 7 * 255 / 6) as u8,
                    (i % 6 * 255 / 5) as u8,
                ]
            })
            .collect();
    }
    let transparent_index = colors.len() as u8;
    if transparent {
        colors.push([0; 3]);
    }
    colors.resize(256, [0; 3]);
    let mut output = b"GIF89a".to_vec();
    output.extend_from_slice(&(image.width as u16).to_le_bytes());
    output.extend_from_slice(&(image.height as u16).to_le_bytes());
    output.extend_from_slice(&[0xf7, if transparent { transparent_index } else { 0 }, 0]);
    for color in colors {
        output.extend_from_slice(&color);
    }
    if transparent {
        output.extend_from_slice(&[0x21, 0xf9, 4, 1, 0, 0, transparent_index, 0]);
    }
    output.extend_from_slice(&[0x2c, 0, 0, 0, 0]);
    output.extend_from_slice(&(image.width as u16).to_le_bytes());
    output.extend_from_slice(&(image.height as u16).to_le_bytes());
    output.extend_from_slice(&[0, 8]);
    // The encoder dictionary leads the decoder by one entry. Track the
    // decoder's code width independently so the final code and EOI use
    // exactly the width that the reader expects.
    let mut bytes = Vec::new();
    let mut pending = 0u32;
    let mut bits = 0;
    let mut width = 9;
    let mut decoder_next = 258;
    let mut first = true;
    let mut write = |code: u16| {
        pending |= u32::from(code) << bits;
        bits += width;
        while bits >= 8 {
            bytes.push(pending as u8);
            pending >>= 8;
            bits -= 8;
        }
        if code == 256 {
            width = 9;
            decoder_next = 258;
            first = true;
        } else if code != 257 {
            if first {
                first = false;
            } else if decoder_next < 4096 {
                decoder_next += 1;
                if decoder_next == 1 << width && width < 12 {
                    width += 1;
                }
            }
        }
    };
    let indices = image.rgba.as_chunks::<4>().0.iter().map(|p| {
        if p[3] < 128 {
            transparent_index
        } else if overflow {
            ((u16::from(p[0]) * 5 + 127) / 255 * 42
                + (u16::from(p[1]) * 6 + 127) / 255 * 6
                + (u16::from(p[2]) * 5 + 127) / 255) as u8
        } else {
            exact[&[p[0], p[1], p[2]]]
        }
    });
    let mut dictionary = BTreeMap::new();
    let mut next = 258u16;
    let mut prefix = None;
    write(256);
    for index in indices {
        if let Some(old) = prefix {
            if let Some(&code) = dictionary.get(&(old, index)) {
                prefix = Some(code);
                continue;
            }
            write(old);
            if next < 4096 {
                dictionary.insert((old, index), next);
                next += 1;
            } else {
                write(256);
                dictionary.clear();
                next = 258;
            }
        }
        prefix = Some(u16::from(index));
    }
    if let Some(code) = prefix {
        write(code);
    }
    write(257);
    if bits != 0 {
        bytes.push(pending as u8);
    }
    for chunk in bytes.chunks(255) {
        output.push(chunk.len() as u8);
        output.extend_from_slice(chunk);
    }
    output.extend_from_slice(&[0, 0x3b]);
    Ok(output)
}
