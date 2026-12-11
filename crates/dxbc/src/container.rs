// SPDX-License-Identifier: GPL-3.0-or-later
//! Little-endian DXBC chunks and bounded reflection tables.
use crate::{DxbcError, decode::Shader};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chunk<'a> {
    pub fourcc: [u8; 4],
    pub data: &'a [u8],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container<'a> {
    pub chunks: Vec<Chunk<'a>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reflection {
    pub constant_buffers: Vec<ConstantBuffer>,
    pub resource_bindings: Vec<ResourceBinding>,
    pub creator: String,
    pub flags: u32,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstantBuffer {
    pub name: String,
    pub kind: u32,
    pub size: u32,
    pub flags: u32,
    pub variables: Vec<Variable>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub offset: u32,
    pub size: u32,
    pub flags: u32,
    pub ty: ShaderType,
    pub default_value: Vec<u8>,
    pub start_texture: u32,
    pub texture_size: u32,
    pub start_sampler: u32,
    pub sampler_size: u32,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShaderType {
    pub class: u16,
    pub kind: u16,
    pub rows: u16,
    pub columns: u16,
    pub elements: u16,
    pub members: Vec<TypeMember>,
    pub name: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeMember {
    pub name: String,
    pub offset: u32,
    pub ty: ShaderType,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceBinding {
    pub name: String,
    pub kind: u32,
    pub return_type: u32,
    pub dimension: u32,
    pub samples: u32,
    pub bind_point: u32,
    pub bind_count: u32,
    pub flags: u32,
    pub space: u32,
    pub id: u32,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureParameter {
    pub name: String,
    pub semantic_index: u32,
    pub system_value: u32,
    pub component_type: u32,
    pub register: u32,
    pub mask: u8,
    pub read_write_mask: u8,
    pub stream: u32,
    pub min_precision: u32,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statistics {
    pub words: Vec<u32>,
}
impl Statistics {
    pub fn instruction_count(&self) -> u32 {
        self.words.first().copied().unwrap_or(0)
    }
    pub fn temp_register_count(&self) -> u32 {
        self.words.get(1).copied().unwrap_or(0)
    }
}

fn error(offset: usize, message: &str) -> DxbcError {
    DxbcError::new(offset / 4, message)
}
fn read<const N: usize>(b: &[u8], o: usize) -> Result<[u8; N], DxbcError> {
    let end = o
        .checked_add(N)
        .ok_or_else(|| error(o, "offset overflow"))?;
    b.get(o..end)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| error(o, "truncated field"))
}
fn word(b: &[u8], o: usize) -> Result<u32, DxbcError> {
    Ok(u32::from_le_bytes(read(b, o)?))
}
fn half(b: &[u8], o: usize) -> Result<u16, DxbcError> {
    Ok(u16::from_le_bytes(read(b, o)?))
}
fn table(
    b: &[u8],
    o: usize,
    count: usize,
    stride: usize,
) -> Result<std::ops::Range<usize>, DxbcError> {
    let end = count
        .checked_mul(stride)
        .and_then(|n| o.checked_add(n))
        .filter(|&end| end <= b.len())
        .ok_or_else(|| error(o, "table exceeds chunk"))?;
    Ok(o..end)
}
fn spend(budget: &mut usize, amount: usize, offset: usize) -> Result<(), DxbcError> {
    *budget = budget
        .checked_sub(amount)
        .ok_or_else(|| error(offset, "reflection allocation limit"))?;
    Ok(())
}

fn string(b: &[u8], o: usize, budget: &mut usize) -> Result<String, DxbcError> {
    let tail = b
        .get(o..)
        .ok_or_else(|| error(o, "string offset exceeds chunk"))?;
    let end = tail
        .iter()
        .take(*budget)
        .position(|&c| c == 0)
        .ok_or_else(|| error(o, "unterminated string or allocation limit"))?;
    spend(budget, end + 1, o)?;
    String::from_utf8(tail[..end].to_vec()).map_err(|_| error(o, "invalid string encoding"))
}

// Each of these parts defines one logical property per container. Signature
// versions and the two tokenized program tags are mutually exclusive.
fn singleton_bit(tag: [u8; 4]) -> u16 {
    match &tag {
        b"RDEF" => 1 << 0,
        b"ISGN" | b"ISG1" => 1 << 1,
        b"OSGN" | b"OSG1" | b"OSG5" => 1 << 2,
        b"PCSG" | b"PSG1" => 1 << 3,
        b"SHDR" | b"SHEX" => 1 << 4,
        b"STAT" => 1 << 5,
        b"RTS0" => 1 << 6,
        b"SFI0" => 1 << 7,
        b"SDBG" => 1 << 8,
        b"SPDB" => 1 << 9,
        _ => 0,
    }
}

fn check_singleton(seen: &mut u16, tag: [u8; 4], offset: usize) -> Result<(), DxbcError> {
    let bit = singleton_bit(tag);
    if *seen & bit != 0 {
        return Err(error(offset, "duplicate singleton chunk"));
    }
    *seen |= bit;
    Ok(())
}

impl<'a> Container<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, DxbcError> {
        Self::parse_with_checksum(bytes, true)
    }
    pub fn parse_with_checksum(bytes: &'a [u8], verify_checksum: bool) -> Result<Self, DxbcError> {
        if read::<4>(bytes, 0)? != *b"DXBC" {
            return Err(error(0, "invalid DXBC magic"));
        }
        if word(bytes, 20)? != 1 {
            return Err(error(20, "unsupported container version"));
        }
        if word(bytes, 24)? as usize != bytes.len() {
            return Err(error(24, "incorrect total size"));
        }
        let count = word(bytes, 28)? as usize;
        let offsets = table(bytes, 32, count, 4)?;
        if verify_checksum && checksum(&bytes[20..]) != read::<16>(bytes, 4)? {
            return Err(error(4, "checksum mismatch"));
        }
        let mut ranges = Vec::with_capacity(count);
        let mut chunks = Vec::with_capacity(count);
        let mut seen = 0;
        for entry in offsets.clone().step_by(4) {
            let o = word(bytes, entry)? as usize;
            if o < offsets.end {
                return Err(error(entry, "chunk overlaps header"));
            }
            let fourcc = read(bytes, o)?;
            check_singleton(&mut seen, fourcc, o)?;
            let size = word(bytes, o + 4)? as usize;
            let end = table(bytes, o + 8, size, 1)?.end;
            ranges.push(o..end);
            chunks.push(Chunk {
                fourcc,
                data: &bytes[o + 8..end],
            });
        }
        ranges.sort_unstable_by_key(|r| r.start);
        if ranges.windows(2).any(|pair| pair[0].end > pair[1].start) {
            return Err(error(32, "overlapping chunks"));
        }
        Ok(Self { chunks })
    }

    pub fn chunk(&self, fourcc: [u8; 4]) -> Option<&'a [u8]> {
        self.chunks
            .iter()
            .find(|c| c.fourcc == fourcc)
            .map(|c| c.data)
    }

    pub fn build(chunks: &[Chunk<'_>]) -> Result<Vec<u8>, DxbcError> {
        let header = chunks
            .len()
            .checked_mul(4)
            .and_then(|n| n.checked_add(32))
            .ok_or_else(|| error(28, "too many chunks"))?;
        let size = chunks
            .iter()
            .try_fold(header, |n, c| n.checked_add(8)?.checked_add(c.data.len()))
            .filter(|&n| u32::try_from(n).is_ok())
            .ok_or_else(|| error(24, "container too large"))?;
        let mut bytes = vec![0; header];
        bytes[..4].copy_from_slice(b"DXBC");
        bytes[20..24].copy_from_slice(&1u32.to_le_bytes());
        bytes[24..28].copy_from_slice(&(size as u32).to_le_bytes());
        bytes[28..32].copy_from_slice(&(chunks.len() as u32).to_le_bytes());
        let mut seen = 0;
        for (i, c) in chunks.iter().enumerate() {
            check_singleton(&mut seen, c.fourcc, bytes.len())?;
            let o = bytes.len() as u32;
            bytes[32 + 4 * i..36 + 4 * i].copy_from_slice(&o.to_le_bytes());
            bytes.extend_from_slice(&c.fourcc);
            bytes.extend_from_slice(&(c.data.len() as u32).to_le_bytes());
            bytes.extend_from_slice(c.data);
        }
        let digest = checksum(&bytes[20..]);
        bytes[4..20].copy_from_slice(&digest);
        Ok(bytes)
    }

    pub fn shader(&self) -> Result<Shader, DxbcError> {
        let bytes = self
            .chunk(*b"SHEX")
            .or_else(|| self.chunk(*b"SHDR"))
            .ok_or_else(|| error(0, "missing shader chunk"))?;
        Shader::decode(bytes)
    }

    pub fn reflection(&self) -> Result<Reflection, DxbcError> {
        let bytes = self
            .chunk(*b"RDEF")
            .ok_or_else(|| error(0, "missing RDEF chunk"))?;
        Reflection::parse(bytes)
    }

    fn signature(&self, choices: &[[u8; 4]]) -> Result<Vec<SignatureParameter>, DxbcError> {
        for &tag in choices {
            if let Some(b) = self.chunk(tag) {
                return signature(b, tag);
            }
        }
        Ok(Vec::new())
    }

    pub fn input_signature(&self) -> Result<Vec<SignatureParameter>, DxbcError> {
        self.signature(&[*b"ISG1", *b"ISGN"])
    }

    pub fn output_signature(&self) -> Result<Vec<SignatureParameter>, DxbcError> {
        self.signature(&[*b"OSG1", *b"OSG5", *b"OSGN"])
    }

    pub fn patch_signature(&self) -> Result<Vec<SignatureParameter>, DxbcError> {
        self.signature(&[*b"PSG1", *b"PCSG"])
    }

    pub fn statistics(&self) -> Result<Statistics, DxbcError> {
        let b = self.chunk(*b"STAT").unwrap_or_default();
        if !b.len().is_multiple_of(4) {
            return Err(error(b.len(), "invalid STAT word length"));
        }
        Ok(Statistics {
            words: b
                .as_chunks::<4>()
                .0
                .iter()
                .map(|w| u32::from_le_bytes(*w))
                .collect(),
        })
    }
}

impl Reflection {
    pub fn parse(b: &[u8]) -> Result<Self, DxbcError> {
        let cb_count = word(b, 0)? as usize;
        let cb_offset = word(b, 4)? as usize;
        let resource_count = word(b, 8)? as usize;
        let resource_offset = word(b, 12)? as usize;
        let target = word(b, 16)?;
        // The low half of the RDEF target is major:minor packed as bytes.
        let major = (target >> 8) & 255;
        let minor = target & 255;
        if !matches!(major, 4 | 5) || minor > 1 {
            return Err(error(16, "unknown reflection version"));
        }
        let flags = word(b, 20)?;
        let mut budget = b.len().saturating_mul(8);
        let creator = string(b, word(b, 24)? as usize, &mut budget)?;
        let sm5 = major == 5;
        let sm51 = sm5 && minor == 1;
        let resource_stride = if sm51 { 40 } else { 32 };
        let variable_stride = if sm5 { 40 } else { 24 };

        let mut resource_bindings = Vec::new();
        for o in
            table(b, resource_offset, resource_count, resource_stride)?.step_by(resource_stride)
        {
            spend(&mut budget, std::mem::size_of::<ResourceBinding>(), o)?;
            resource_bindings.push(ResourceBinding {
                name: string(b, word(b, o)? as usize, &mut budget)?,
                kind: word(b, o + 4)?,
                return_type: word(b, o + 8)?,
                dimension: word(b, o + 12)?,
                samples: word(b, o + 16)?,
                bind_point: word(b, o + 20)?,
                bind_count: word(b, o + 24)?,
                flags: word(b, o + 28)?,
                space: if sm51 { word(b, o + 32)? } else { 0 },
                id: if sm51 {
                    word(b, o + 36)?
                } else {
                    word(b, o + 20)?
                },
            });
        }
        let mut constant_buffers = Vec::new();
        for o in table(b, cb_offset, cb_count, 24)?.step_by(24) {
            spend(&mut budget, std::mem::size_of::<ConstantBuffer>(), o)?;
            let name = string(b, word(b, o)? as usize, &mut budget)?;
            let count = word(b, o + 4)? as usize;
            let start = word(b, o + 8)? as usize;
            let size = word(b, o + 12)?;
            let mut variables = Vec::new();
            for v in table(b, start, count, variable_stride)?.step_by(variable_stride) {
                spend(&mut budget, std::mem::size_of::<Variable>(), v)?;
                let offset = word(b, v + 4)?;
                let length = word(b, v + 8)?;
                if offset.checked_add(length).is_none_or(|end| end > size) {
                    return Err(error(v + 4, "variable exceeds buffer"));
                }
                let default_offset = word(b, v + 20)? as usize;
                let default_value = if default_offset != 0 {
                    let range = table(b, default_offset, length as usize, 1)?;
                    spend(&mut budget, length as usize, default_offset)?;
                    b[range].to_vec()
                } else {
                    Vec::new()
                };
                variables.push(Variable {
                    name: string(b, word(b, v)? as usize, &mut budget)?,
                    offset,
                    size: length,
                    flags: word(b, v + 12)?,
                    ty: shader_type(b, word(b, v + 16)? as usize, sm5, 0, &mut budget)?,
                    default_value,
                    start_texture: if sm5 { word(b, v + 24)? } else { u32::MAX },
                    texture_size: if sm5 { word(b, v + 28)? } else { 0 },
                    start_sampler: if sm5 { word(b, v + 32)? } else { u32::MAX },
                    sampler_size: if sm5 { word(b, v + 36)? } else { 0 },
                });
            }
            constant_buffers.push(ConstantBuffer {
                name,
                kind: word(b, o + 20)?,
                size,
                flags: word(b, o + 16)?,
                variables,
            });
        }
        Ok(Self {
            constant_buffers,
            resource_bindings,
            creator,
            flags,
        })
    }
}

fn shader_type(
    b: &[u8],
    o: usize,
    sm5: bool,
    depth: usize,
    budget: &mut usize,
) -> Result<ShaderType, DxbcError> {
    if depth == 16 {
        return Err(error(o, "type nesting exceeds limit"));
    }
    spend(budget, std::mem::size_of::<ShaderType>(), o)?;
    let count = half(b, o + 10)? as usize;
    let start = word(b, o + 12)? as usize;
    let mut members = Vec::new();
    for m in table(b, start, count, 12)?.step_by(12) {
        spend(budget, std::mem::size_of::<TypeMember>(), m)?;
        members.push(TypeMember {
            name: string(b, word(b, m)? as usize, budget)?,
            ty: shader_type(b, word(b, m + 4)? as usize, sm5, depth + 1, budget)?,
            offset: word(b, m + 8)?,
        });
    }
    let name = if sm5 {
        let n = word(b, o + 32)? as usize;
        if n == 0 {
            String::new()
        } else {
            string(b, n, budget)?
        }
    } else {
        String::new()
    };
    Ok(ShaderType {
        class: half(b, o)?,
        kind: half(b, o + 2)?,
        rows: half(b, o + 4)?,
        columns: half(b, o + 6)?,
        elements: half(b, o + 8)?,
        members,
        name,
    })
}

fn signature(b: &[u8], tag: [u8; 4]) -> Result<Vec<SignatureParameter>, DxbcError> {
    let count = word(b, 0)? as usize;
    let start = word(b, 4)? as usize;
    let stream = matches!(&tag, b"ISG1" | b"OSG1" | b"OSG5" | b"PSG1");
    let precision = matches!(&tag, b"ISG1" | b"OSG1" | b"PSG1");
    let stride = 24 + 4 * usize::from(stream) + 4 * usize::from(precision);
    if start < 8 {
        return Err(error(4, "signature table overlaps header"));
    }
    let mut budget = b.len().saturating_mul(8);
    let mut result = Vec::new();
    for o in table(b, start, count, stride)?.step_by(stride) {
        let p = o + 4 * usize::from(stream);
        let masks = word(b, p + 20)?;
        if masks & 0xf0f0 != 0 {
            return Err(error(p + 20, "signature component mask outside xyzw"));
        }
        spend(&mut budget, std::mem::size_of::<SignatureParameter>(), o)?;
        let name_offset = word(b, p)? as usize;
        result.push(SignatureParameter {
            name: if precision && name_offset == 0 {
                String::new()
            } else {
                string(b, name_offset, &mut budget)?
            },
            semantic_index: word(b, p + 4)?,
            system_value: word(b, p + 8)?,
            component_type: word(b, p + 12)?,
            register: word(b, p + 16)?,
            mask: masks as u8,
            read_write_mask: (masks >> 8) as u8,
            stream: if stream { word(b, o)? } else { 0 },
            min_precision: if precision { word(b, p + 24)? } else { 0 },
        });
    }
    Ok(result)
}

/// DXBC retail digest on the bytes immediately following the magic and digest.
/// Uses RFC 1321 compression with the public DXBC length-word layout.
/// md-5 0.10 does not expose its raw compression state, so its standard
/// finalizer cannot express DXBC's padding.
pub fn checksum(bytes: &[u8]) -> [u8; 16] {
    let mut state = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476];
    let (blocks, tail) = bytes.as_chunks::<64>();
    for block in blocks {
        compress(&mut state, block);
    }
    let mut final_block = [0u8; 64];
    if tail.len() >= 56 {
        final_block[..tail.len()].copy_from_slice(tail);
        final_block[tail.len()] = 0x80;
        compress(&mut state, &final_block);
        final_block.fill(0);
    } else {
        final_block[4..4 + tail.len()].copy_from_slice(tail);
        final_block[4 + tail.len()] = 0x80;
    }
    let n = bytes.len() as u32;
    final_block[..4].copy_from_slice(&n.wrapping_mul(8).to_le_bytes());
    final_block[60..].copy_from_slice(&(n.wrapping_mul(2) | 1).to_le_bytes());
    compress(&mut state, &final_block);
    let mut digest = [0; 16];
    for (dst, w) in digest.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        dst.copy_from_slice(&w.to_le_bytes());
    }
    digest
}

fn compress(state: &mut [u32; 4], block: &[u8]) {
    // RFC 1321: the integer parts of 2^32 * abs(sin(i+1)).
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    const SHIFTS: [[u32; 4]; 4] = [
        [7, 12, 17, 22],
        [5, 9, 14, 20],
        [4, 11, 16, 23],
        [6, 10, 15, 21],
    ];
    let mut words = [0u32; 16];
    for (word, src) in words.iter_mut().zip(block.as_chunks::<4>().0.iter()) {
        *word = u32::from_le_bytes(*src);
    }
    let [mut a, mut b, mut c, mut d] = *state;
    for i in 0..64 {
        let round = i / 16;
        let (f, g) = match round {
            0 => ((b & c) | (!b & d), i),
            1 => ((b & d) | (c & !d), (5 * i + 1) % 16),
            2 => (b ^ c ^ d, (3 * i + 5) % 16),
            _ => (c ^ (b | !d), (7 * i) % 16),
        };
        let next = b.wrapping_add(
            a.wrapping_add(f)
                .wrapping_add(K[i])
                .wrapping_add(words[g])
                .rotate_left(SHIFTS[round][i % 4]),
        );
        (a, b, c, d) = (d, next, b, c);
    }
    for (s, v) in state.iter_mut().zip([a, b, c, d]) {
        *s = s.wrapping_add(v);
    }
}

#[cfg(test)]
mod tests {
    use super::compress;
    use md5::{Digest, Md5};

    #[test]
    fn compression_matches_standard_md5() {
        // Exercise the compression independently of DXBC's nonstandard final
        // length words. RustCrypto's ordinary MD5 is the external oracle.
        for length in [0, 1, 55, 56, 63, 64, 65, 119, 120, 128, 255, 1024] {
            let input: Vec<u8> = (0..length).map(|i| (i * 37 + 11) as u8).collect();
            let mut padded = input.clone();
            padded.push(0x80);
            while padded.len() % 64 != 56 {
                padded.push(0);
            }
            padded.extend_from_slice(&((length as u64) * 8).to_le_bytes());
            let mut state = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476];
            for block in padded.as_chunks::<64>().0 {
                compress(&mut state, block);
            }
            let got: Vec<u8> = state.into_iter().flat_map(u32::to_le_bytes).collect();
            assert_eq!(
                got.as_slice(),
                &Md5::digest(&input)[..],
                "input length {length}"
            );
        }
    }
}
