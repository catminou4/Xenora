// SPDX-License-Identifier: GPL-3.0-or-later
//! Token layouts follow Microsoft's public d3d12TokenizedProgramFormat.hpp.
use crate::DxbcError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShaderStage {
    Pixel,
    Vertex,
    Geometry,
    Hull,
    Domain,
    Compute,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shader {
    pub stage: ShaderStage,
    pub major: u8,
    pub minor: u8,
    pub instructions: Vec<Instruction>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instruction {
    pub offset: usize,
    pub opcode: u16,
    pub controls: u32,
    pub operands: Vec<Operand>,
    pub data: Vec<u32>,
    pub extensions: Vec<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComponentSelection {
    None,
    Scalar,
    Mask(u8),
    Swizzle([u8; 4]),
    Select(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperandModifier {
    None,
    Neg,
    Abs,
    AbsNeg,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operand {
    pub kind: u8,
    pub components: ComponentSelection,
    pub modifier: OperandModifier,
    pub indices: Vec<OperandIndex>,
    pub immediate: Vec<u32>,
    pub extensions: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperandIndex {
    pub immediate: Option<u64>,
    pub relative: Option<Box<Operand>>,
}

struct Cursor<'a> {
    words: &'a [u32],
    pos: usize,
    base: usize,
}

impl Cursor<'_> {
    fn take(&mut self) -> Result<u32, DxbcError> {
        let value = *self
            .words
            .get(self.pos)
            .ok_or_else(|| self.error("truncated token"))?;
        self.pos += 1;
        Ok(value)
    }

    fn error(&self, message: &str) -> DxbcError {
        DxbcError::new(self.base + self.pos, message)
    }

    fn extensions(&mut self, mut token: u32) -> Result<Vec<u32>, DxbcError> {
        let mut result = Vec::new();
        while token >> 31 != 0 {
            if result.len() == 16 {
                return Err(self.error("too many extended tokens"));
            }
            token = self.take()?;
            result.push(token);
        }
        Ok(result)
    }

    fn operand(&mut self, depth: usize) -> Result<Operand, DxbcError> {
        if depth >= 16 {
            return Err(self.error("relative operand nesting exceeds limit"));
        }
        let token = self.take()?;
        let kind = ((token >> 12) & 255) as u8;
        if kind > 42 {
            return Err(self.error("unknown operand type"));
        }
        let (components, count) = match token & 3 {
            0 => (ComponentSelection::None, 0),
            1 => (ComponentSelection::Scalar, 1),
            2 => (
                match (token >> 2) & 3 {
                    0 => ComponentSelection::Mask(((token >> 4) & 15) as u8),
                    1 => ComponentSelection::Swizzle(std::array::from_fn(|i| {
                        ((token >> (4 + 2 * i)) & 3) as u8
                    })),
                    2 => ComponentSelection::Select(((token >> 4) & 3) as u8),
                    _ => return Err(self.error("reserved component selection")),
                },
                4,
            ),
            _ => return Err(self.error("unsupported variable component count")),
        };
        let extensions = self.extensions(token)?;
        let mut modifier = OperandModifier::None;
        for &ext in &extensions {
            match ext & 63 {
                0 => {}
                1 => {
                    modifier = match (ext >> 6) & 255 {
                        0 => OperandModifier::None,
                        1 => OperandModifier::Neg,
                        2 => OperandModifier::Abs,
                        3 => OperandModifier::AbsNeg,
                        _ => return Err(self.error("unknown operand modifier")),
                    };
                }
                _ => return Err(self.error("unknown operand extension")),
            }
        }
        let mut indices = Vec::new();
        for i in 0..((token >> 20) & 3) {
            let representation = (token >> (22 + 3 * i)) & 7;
            let immediate = match representation {
                0 | 3 => Some(u64::from(self.take()?)),
                1 | 4 => Some((u64::from(self.take()?) << 32) | u64::from(self.take()?)),
                2 => None,
                _ => return Err(self.error("reserved index representation")),
            };
            let relative = if representation >= 2 {
                Some(Box::new(self.operand(depth + 1)?))
            } else {
                None
            };
            indices.push(OperandIndex {
                immediate,
                relative,
            });
        }
        let mut immediate = Vec::new();
        if matches!(kind, 4 | 5) {
            if !indices.is_empty() || count == 0 {
                return Err(self.error("invalid immediate operand"));
            }
            for _ in 0..count * if kind == 5 { 2 } else { 1 } {
                immediate.push(self.take()?);
            }
        }
        Ok(Operand {
            kind,
            components,
            modifier,
            indices,
            immediate,
            extensions,
        })
    }
}

/// Standard operand count and trailing literal count, with a separate special
/// path for custom-data and function-table declarations.
fn layout(op: u16, sm51: bool) -> Option<(usize, usize)> {
    let space = usize::from(sm51);
    Some(match op {
        2
        | 7
        | 9
        | 10
        | 18..=23
        | 48
        | 58
        | 62
        | 92
        | 93
        | 106
        | 113..=116
        | 147..=151
        | 190
        | 207
        | 208 => (0, 0),
        3 | 4 | 6 | 8 | 13 | 31 | 44 | 63 | 76 | 117..=119 | 143 => (1, 0),
        11
        | 12
        | 25..=28
        | 40
        | 43
        | 47
        | 54
        | 59
        | 64..=68
        | 75
        | 86
        | 111
        | 121..=125
        | 129..=131
        | 134..=137
        | 141
        | 178
        | 179
        | 199
        | 201
        | 202
        | 205
        | 212
        | 214..=217
        | 234 => (2, 0),
        0
        | 1
        | 14..=17
        | 24
        | 29
        | 30
        | 32..=34
        | 36
        | 37
        | 39
        | 41
        | 42
        | 45
        | 49
        | 51
        | 52
        | 56
        | 57
        | 60
        | 61
        | 79
        | 80
        | 83..=85
        | 87
        | 110
        | 163..=166
        | 169..=171
        | 173..=177
        | 191..=198
        | 203
        | 204
        | 210 => (3, 0),
        5 => (2, 0),
        35
        | 38
        | 46
        | 50
        | 55
        | 69
        | 78
        | 81
        | 82
        | 108
        | 109
        | 132
        | 133
        | 138
        | 139
        | 167
        | 168
        | 172
        | 180..=184
        | 186..=189
        | 200
        | 211
        | 213 => (4, 0),
        70..=72 | 74 | 126 | 127 | 140 | 142 | 185 => (5, 0),
        73 | 128 => (6, 0),
        77 => (3, 0),
        88 | 156 => (1, 1 + space),
        89 => (1, 2 * space),
        90 | 157 | 161 => (1, space),
        91 | 96 | 97 | 99 | 100 | 102 | 103 | 159 => (1, 1),
        94 | 104 | 144 | 152..=154 | 206 => (0, 1),
        95 | 98 | 101 => (1, 0),
        105 | 155 => (0, 3),
        158 | 162 => (1, 1 + space),
        160 => (1, 2),
        223 | 225 | 226 => (4, 0),
        219 | 224 | 227 => (5, 0),
        220 | 221 | 228 | 229 | 230 => (6, 0),
        222 | 231 | 233 => (7, 0),
        232 => (8, 0),
        _ => return None,
    })
}

impl Shader {
    pub fn decode(bytes: &[u8]) -> Result<Self, DxbcError> {
        if bytes.len() < 8 || !bytes.len().is_multiple_of(4) {
            return Err(DxbcError::new(
                bytes.len() / 4,
                "invalid shader token length",
            ));
        }
        let words: Vec<u32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| u32::from_le_bytes(*b))
            .collect();
        let version = words[0];
        let stage = match version >> 16 {
            0 => ShaderStage::Pixel,
            1 => ShaderStage::Vertex,
            2 => ShaderStage::Geometry,
            3 => ShaderStage::Hull,
            4 => ShaderStage::Domain,
            5 => ShaderStage::Compute,
            _ => return Err(DxbcError::new(0, "unknown shader stage")),
        };
        let major = ((version >> 4) & 15) as u8;
        let minor = (version & 15) as u8;
        if !matches!((major, minor), (4 | 5, 0 | 1)) || version & 0xff00 != 0 {
            return Err(DxbcError::new(0, "unsupported shader model"));
        }
        if major == 4 && matches!(stage, ShaderStage::Hull | ShaderStage::Domain) {
            return Err(DxbcError::new(0, "shader stage requires Shader Model 5"));
        }
        if words[1] as usize != words.len() {
            return Err(DxbcError::new(1, "shader length does not match chunk"));
        }
        let mut instructions = Vec::new();
        let mut offset = 2;
        while offset < words.len() {
            let token = words[offset];
            let opcode = (token & 2047) as u16;
            if opcode == 106 && token & 0x00f0_0000 != 0 {
                return Err(DxbcError::new(offset, "reserved global declaration flags"));
            }
            let extended_length = matches!(opcode, 120 | 144..=146 | 155) && token >> 31 != 0;
            let length = if opcode == 53 || extended_length {
                *words.get(offset + 1).ok_or_else(|| {
                    DxbcError::new(offset + 1, "missing extended instruction length")
                })? as usize
            } else {
                ((token >> 24) & 127) as usize
            };
            let end = offset
                .checked_add(length)
                .filter(|&end| end <= words.len() && end > offset)
                .ok_or_else(|| DxbcError::new(offset, "invalid instruction length"))?;
            let mut cursor = Cursor {
                words: &words[offset + 1..end],
                pos: 0,
                base: offset + 1,
            };
            let mut operands = Vec::new();
            let mut data = Vec::new();
            let extensions;
            if opcode == 53 {
                cursor.take()?;
                extensions = Vec::new();
                data.extend_from_slice(&cursor.words[cursor.pos..]);
                if (token >> 11) == 3 && !data.len().is_multiple_of(4) {
                    return Err(cursor.error("invalid immediate constant-buffer length"));
                }
            } else {
                extensions = if extended_length {
                    cursor.take()?;
                    Vec::new()
                } else {
                    cursor.extensions(token)?
                };
                for (i, ext) in extensions.iter().enumerate() {
                    if ext & 63 > 3 {
                        return Err(DxbcError::new(offset + 1 + i, "unknown opcode extension"));
                    }
                }
                if opcode == 120 {
                    data.push(cursor.take()?);
                    operands.push(cursor.operand(0)?);
                } else if matches!(opcode, 145 | 146) {
                    data.push(cursor.take()?);
                    data.push(cursor.take()?);
                    let count = if opcode == 145 {
                        data[1] as usize
                    } else {
                        data.push(cursor.take()?);
                        (data[2] & 65535) as usize
                    };
                    if count != cursor.words.len() - cursor.pos {
                        return Err(cursor.error("invalid function-table length"));
                    }
                    data.extend_from_slice(&cursor.words[cursor.pos..]);
                    cursor.pos = cursor.words.len();
                } else {
                    let (operand_count, literal_count) = layout(opcode, major == 5 && minor == 1)
                        .ok_or_else(|| {
                        DxbcError::new(offset, "unsupported or reserved opcode")
                    })?;
                    for _ in 0..operand_count {
                        operands.push(cursor.operand(0)?);
                    }
                    for _ in 0..literal_count {
                        data.push(cursor.take()?);
                    }
                }
                if cursor.pos != cursor.words.len() {
                    return Err(cursor.error("instruction length disagrees with operands"));
                }
            }
            instructions.push(Instruction {
                offset,
                opcode,
                controls: if opcode == 53 {
                    token & !2047
                } else {
                    token & 0x00ff_f800
                },
                operands,
                data,
                extensions,
            });
            offset = end;
        }
        Ok(Self {
            stage,
            major,
            minor,
            instructions,
        })
    }

    pub fn thread_group_size(&self) -> Option<[u32; 3]> {
        self.instructions
            .iter()
            .find(|i| i.opcode == 155)
            .and_then(|i| i.data.as_slice().try_into().ok())
    }
}
