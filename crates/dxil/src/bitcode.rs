// SPDX-License-Identifier: GPL-3.0-or-later
//! Structural decoding of raw LLVM bitcode (LLVM 3.7 bitstream).
//! Record IDs and operands remain in their encoded namespaces. Typed LLVM IR
//! reconstruction and DXIL semantic checks are performed separately.

use crate::{Error, bitstream::Bitstream};
use std::{collections::BTreeMap, rc::Rc};

const BITCODE_MAGIC: &[u8; 4] = b"BC\xc0\xde";
const MAX_INPUT: usize = 16 * 1024 * 1024;
const MAX_DEPTH: usize = 64;
const MAX_RECORD_FIELDS: usize = 1 << 20;
const MAX_ABBREV_FIELDS: usize = 1024;
// A literal abbreviation can expand a tiny encoded record into many operands.
// Account for decoded items globally, including inherited abbreviations.
const MAX_DECODED_ITEMS: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub id: u64,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Block(Block),
    Record(Record),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub code: u64,
    pub operands: Vec<u64>,
    pub blob: Option<Vec<u8>>,
}

/// Version fields from the DXIL part of a DXBC container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProgramHeader {
    pub shader_kind: u16,
    pub shader_major: u8,
    pub shader_minor: u8,
    pub dxil_major: u8,
    pub dxil_minor: u8,
}

/// Decode the public DXIL program envelope and return its exact bitcode slice.
/// See the DXIL container format in Microsoft's DXIL.rst specification.
pub fn program_bitcode(bytes: &[u8]) -> Result<(ProgramHeader, &[u8]), Error> {
    if bytes.len() < 24 || &bytes[8..12] != b"DXIL" {
        return Err(Error::InvalidBitcode("DXIL program header"));
    }
    let word = |offset: usize| {
        u32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ])
    };
    let program = word(0);
    let version = word(12);
    let size = usize::try_from(word(4))
        .ok()
        .and_then(|words| words.checked_mul(4))
        .ok_or(Error::InvalidBitcode("DXIL program size"))?;
    let offset = usize::try_from(word(16))
        .ok()
        .and_then(|offset| offset.checked_add(8))
        .ok_or(Error::InvalidBitcode("DXIL bitcode offset"))?;
    let length = word(20) as usize;
    let end = offset
        .checked_add(length)
        .ok_or(Error::InvalidBitcode("DXIL bitcode size"))?;

    if size != bytes.len() || offset < 24 || end > size || length < 4 {
        return Err(Error::InvalidBitcode("DXIL program bounds"));
    }
    if program & 0xff00 != 0 || version & 0xffff_0000 != 0 {
        return Err(Error::InvalidBitcode("DXIL reserved version bits"));
    }
    let payload = &bytes[offset..end];
    if !payload.starts_with(BITCODE_MAGIC) {
        return Err(Error::InvalidBitcode("LLVM bitcode magic"));
    }

    Ok((
        ProgramHeader {
            shader_kind: (program >> 16) as u16,
            shader_major: ((program >> 4) & 15) as u8,
            shader_minor: (program & 15) as u8,
            dxil_major: (version >> 8) as u8,
            dxil_minor: version as u8,
        },
        payload,
    ))
}

#[derive(Clone, Copy)]
enum Encoding {
    Literal(u64),
    Fixed(u8),
    Vbr(u8),
    Array,
    Char6,
    Blob,
}

type Abbreviation = Rc<[Encoding]>;

struct Decoder<'a> {
    bits: Bitstream<'a>,
    inherited: BTreeMap<u64, Vec<Abbreviation>>,
    remaining_items: usize,
}

/// Decode all blocks, including BLOCKINFO records, with exact boundaries.
/// Abbreviation definitions are used for decoding and need not be retained in
/// the output. The parser accepts unknown application-specific record IDs.
pub fn parse_bitcode(bytes: &[u8]) -> Result<Vec<Block>, Error> {
    if !bytes.starts_with(BITCODE_MAGIC) || !bytes.len().is_multiple_of(4) {
        return Err(Error::InvalidBitcode("LLVM bitcode magic or alignment"));
    }
    if bytes.len() > MAX_INPUT {
        return Err(Error::Limit("LLVM bitcode size"));
    }

    let mut decoder = Decoder {
        bits: Bitstream::new(&bytes[4..])?,
        inherited: BTreeMap::new(),
        remaining_items: MAX_DECODED_ITEMS.min(bytes.len().saturating_mul(32)),
    };
    let mut blocks = Vec::new();
    while decoder.bits.remaining() != 0 {
        if decoder.bits.fixed(2)? != 1 {
            return Err(Error::InvalidBitcode("expected top-level block"));
        }
        blocks.push(decoder.subblock(1)?);
    }
    if blocks.is_empty() {
        return Err(Error::InvalidBitcode("missing bitcode blocks"));
    }
    Ok(blocks)
}

impl Decoder<'_> {
    fn charge(&mut self, count: usize) -> Result<(), Error> {
        self.remaining_items = self
            .remaining_items
            .checked_sub(count)
            .ok_or(Error::Limit("decoded bitcode items"))?;
        Ok(())
    }

    fn count(&mut self, width: u8, limit: usize) -> Result<usize, Error> {
        let count =
            usize::try_from(self.bits.vbr(width)?).map_err(|_| Error::Limit("bitcode count"))?;
        if count > limit {
            return Err(Error::Limit("bitcode count"));
        }
        self.charge(count)?;
        Ok(count)
    }

    fn subblock(&mut self, depth: usize) -> Result<Block, Error> {
        if depth > MAX_DEPTH {
            return Err(Error::Limit("bitcode nesting"));
        }
        self.charge(1)?;
        let id = self.bits.vbr(8)?;
        let width = self.bits.vbr(4)?;
        if !(2..=32).contains(&width) {
            return Err(Error::InvalidBitcode("abbreviation ID width"));
        }
        self.bits.align32()?;
        let words = self.bits.fixed(32)? as usize;
        if words == 0 || words > self.bits.remaining() / 32 {
            return Err(Error::InvalidBitcode("block length"));
        }
        let end = self.bits.position() + words * 32;
        let parent_limit = self.bits.set_limit(end);
        let items = self.block_items(id, width as u8, depth)?;
        self.bits.set_limit(parent_limit);
        Ok(Block { id, items })
    }

    fn block_items(&mut self, id: u64, width: u8, depth: usize) -> Result<Vec<Item>, Error> {
        let inherited = self.inherited.get(&id).map_or(&[][..], Vec::as_slice);
        let inherited_count = inherited.len();
        self.charge(inherited_count)?;
        let mut abbreviations = self.inherited.get(&id).cloned().unwrap_or_default();
        let max_abbreviations = (1u64 << width) - 4;
        if abbreviations.len() as u64 > max_abbreviations {
            return Err(Error::InvalidBitcode(
                "inherited abbreviation IDs exceed width",
            ));
        }
        let mut selected_block = None;
        let mut items = Vec::new();
        loop {
            match self.bits.fixed(width)? {
                0 => {
                    self.bits.align32()?;
                    if self.bits.remaining() != 0 {
                        return Err(Error::InvalidBitcode("early END_BLOCK"));
                    }
                    return Ok(items);
                }
                1 => {
                    if id == 0 {
                        return Err(Error::InvalidBitcode("subblock inside BLOCKINFO"));
                    }
                    items.push(Item::Block(self.subblock(depth + 1)?));
                }
                2 => {
                    let abbreviation = self.abbreviation()?;
                    if id == 0 {
                        let target =
                            selected_block.ok_or(Error::InvalidBitcode("missing SETBID"))?;
                        self.inherited.entry(target).or_default().push(abbreviation);
                    } else {
                        if abbreviations.len() as u64 >= max_abbreviations {
                            return Err(Error::InvalidBitcode("abbreviation IDs exceed width"));
                        }
                        abbreviations.push(abbreviation);
                    }
                }
                code => {
                    self.charge(1)?;
                    let record = if code == 3 {
                        self.unabbreviated_record()?
                    } else {
                        let index = (code - 4) as usize;
                        let abbreviation = abbreviations
                            .get(index)
                            .ok_or(Error::InvalidBitcode("unknown abbreviation ID"))?;
                        self.abbreviated_record(abbreviation)?
                    };
                    if id == 0 {
                        selected_block = blockinfo_record(selected_block, &record)?;
                    }
                    items.push(Item::Record(record));
                }
            }
        }
    }

    fn abbreviation(&mut self) -> Result<Abbreviation, Error> {
        let count = self.count(5, MAX_ABBREV_FIELDS)?;
        if count == 0 || count > self.bits.remaining() {
            return Err(Error::InvalidBitcode("abbreviation field count"));
        }
        let mut fields = Vec::with_capacity(count);
        for _ in 0..count {
            let field = if self.bits.fixed(1)? == 1 {
                Encoding::Literal(self.bits.vbr(8)?)
            } else {
                match self.bits.fixed(3)? {
                    1 => {
                        let width = self.bits.vbr(5)?;
                        if width > 64 {
                            return Err(Error::InvalidBitcode("fixed abbreviation width"));
                        }
                        Encoding::Fixed(width as u8)
                    }
                    2 => {
                        let width = self.bits.vbr(5)?;
                        if !(2..=64).contains(&width) {
                            return Err(Error::InvalidBitcode("VBR abbreviation width"));
                        }
                        Encoding::Vbr(width as u8)
                    }
                    3 => Encoding::Array,
                    4 => Encoding::Char6,
                    5 => Encoding::Blob,
                    _ => return Err(Error::InvalidBitcode("abbreviation field encoding")),
                }
            };
            fields.push(field);
        }
        if !matches!(
            fields[0],
            Encoding::Literal(_) | Encoding::Fixed(_) | Encoding::Vbr(_)
        ) {
            return Err(Error::InvalidBitcode("abbreviation record code encoding"));
        }
        for (index, field) in fields.iter().enumerate() {
            match field {
                Encoding::Array if index + 2 == count => {
                    if !matches!(
                        fields[index + 1],
                        Encoding::Fixed(_) | Encoding::Vbr(_) | Encoding::Char6
                    ) {
                        return Err(Error::InvalidBitcode("array element encoding"));
                    }
                }
                Encoding::Array => return Err(Error::InvalidBitcode("array field position")),
                Encoding::Blob if index + 1 != count => {
                    return Err(Error::InvalidBitcode("blob field position"));
                }
                _ => {}
            }
        }
        Ok(fields.into())
    }

    fn scalar(&mut self, field: Encoding) -> Result<u64, Error> {
        match field {
            Encoding::Literal(value) => Ok(value),
            Encoding::Fixed(width) => self.bits.fixed(width),
            Encoding::Vbr(width) => self.bits.vbr(width),
            Encoding::Char6 => self.bits.char6(),
            Encoding::Array | Encoding::Blob => Err(Error::InvalidBitcode("expected scalar")),
        }
    }

    fn unabbreviated_record(&mut self) -> Result<Record, Error> {
        let code = self.bits.vbr(6)?;
        let count = self.count(6, MAX_RECORD_FIELDS)?;
        if count > self.bits.remaining() / 6 {
            return Err(Error::InvalidBitcode("truncated record"));
        }
        let mut operands = Vec::with_capacity(count);
        for _ in 0..count {
            operands.push(self.bits.vbr(6)?);
        }
        Ok(Record {
            code,
            operands,
            blob: None,
        })
    }

    fn abbreviated_record(&mut self, fields: &[Encoding]) -> Result<Record, Error> {
        self.charge(fields.len())?;
        let code = self.scalar(fields[0])?;
        let mut operands = Vec::new();
        let mut blob = None;
        let mut index = 1;
        while index < fields.len() {
            match fields[index] {
                Encoding::Array => {
                    let count = self.count(6, MAX_RECORD_FIELDS)?;
                    let element = fields[index + 1];
                    let minimum_bits = match element {
                        Encoding::Fixed(width) | Encoding::Vbr(width) => usize::from(width),
                        Encoding::Char6 => 6,
                        _ => return Err(Error::InvalidBitcode("array element encoding")),
                    };
                    if count.saturating_mul(minimum_bits) > self.bits.remaining() {
                        return Err(Error::InvalidBitcode("truncated array"));
                    }
                    operands.reserve(count);
                    for _ in 0..count {
                        operands.push(self.scalar(element)?);
                    }
                    index += 1;
                }
                Encoding::Blob => {
                    let count = self.count(6, MAX_RECORD_FIELDS)?;
                    blob = Some(self.bits.blob(count)?.to_vec());
                }
                scalar => operands.push(self.scalar(scalar)?),
            }
            index += 1;
        }
        Ok(Record {
            code,
            operands,
            blob,
        })
    }
}

fn blockinfo_record(selected: Option<u64>, record: &Record) -> Result<Option<u64>, Error> {
    if record.blob.is_some() {
        return Err(Error::InvalidBitcode("BLOCKINFO blob"));
    }
    match (record.code, record.operands.as_slice()) {
        (1, [id]) => Ok(Some(*id)),
        (2, name) | (3, [_, name @ ..])
            if selected.is_some() && name.iter().all(|&byte| byte < 256) =>
        {
            Ok(selected)
        }
        _ => Err(Error::InvalidBitcode("BLOCKINFO record")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Bits {
        bytes: Vec<u8>,
        length: usize,
    }

    impl Bits {
        fn fixed(&mut self, width: usize, value: u64) {
            for bit in 0..width {
                if self.length.is_multiple_of(8) {
                    self.bytes.push(0);
                }
                if (value >> bit) & 1 != 0 {
                    *self.bytes.last_mut().unwrap() |= 1 << (self.length % 8);
                }
                self.length += 1;
            }
        }

        fn vbr(&mut self, width: usize, mut value: u64) {
            let flag = 1 << (width - 1);
            while value >= flag {
                self.fixed(width, (value & (flag - 1)) | flag);
                value >>= width - 1;
            }
            self.fixed(width, value);
        }

        fn align(&mut self) {
            self.fixed((32 - self.length % 32) % 32, 0);
        }

        fn block(&mut self, parent_width: usize, id: u64, width: usize, body: Bits) {
            assert_eq!(body.length % 32, 0);
            self.fixed(parent_width, 1);
            self.vbr(8, id);
            self.vbr(4, width as u64);
            self.align();
            self.fixed(32, (body.length / 32) as u64);
            self.bytes.extend(body.bytes);
            self.length += body.length;
        }

        fn end(&mut self, width: usize) {
            self.fixed(width, 0);
            self.align();
        }

        fn unabbrev(&mut self, width: usize, code: u64, operands: &[u64]) {
            self.fixed(width, 3);
            self.vbr(6, code);
            self.vbr(6, operands.len() as u64);
            for &operand in operands {
                self.vbr(6, operand);
            }
        }

        fn abbrev(&mut self, width: usize, fields: &[Encoding]) {
            self.fixed(width, 2);
            self.vbr(5, fields.len() as u64);
            for &field in fields {
                if let Encoding::Literal(value) = field {
                    self.fixed(1, 1);
                    self.vbr(8, value);
                } else {
                    self.fixed(1, 0);
                    match field {
                        Encoding::Fixed(width) => {
                            self.fixed(3, 1);
                            self.vbr(5, width.into());
                        }
                        Encoding::Vbr(width) => {
                            self.fixed(3, 2);
                            self.vbr(5, width.into());
                        }
                        Encoding::Array => self.fixed(3, 3),
                        Encoding::Char6 => self.fixed(3, 4),
                        Encoding::Blob => self.fixed(3, 5),
                        Encoding::Literal(_) => unreachable!(),
                    }
                }
            }
        }

        fn file(self) -> Vec<u8> {
            let mut bytes = BITCODE_MAGIC.to_vec();
            bytes.extend(self.bytes);
            bytes
        }
    }

    fn fixture() -> Vec<u8> {
        use Encoding::*;
        let mut info = Bits::default();
        info.unabbrev(2, 1, &[8]);
        info.unabbrev(2, 2, &[b'M'.into()]);
        info.unabbrev(2, 3, &[17, b'R'.into()]);
        info.abbrev(2, &[Literal(17), Fixed(5), Vbr(4), Array, Char6]);
        info.unabbrev(2, 1, &[10]);
        info.abbrev(2, &[Literal(9), Blob]);
        info.end(2);

        let mut nested = Bits::default();
        nested.fixed(3, 4);
        nested.vbr(6, 3);
        nested.align();
        nested.fixed(8, 0x11);
        nested.fixed(8, 0xab);
        nested.fixed(8, 0xff);
        nested.align();
        nested.end(3);

        let mut module = Bits::default();
        module.block(3, 0, 2, info);
        // BLOCKINFO applies when a block is entered, not retroactively.
        module.block(3, 10, 3, nested);
        module.end(3);

        let mut second = Bits::default();
        second.fixed(3, 4);
        second.fixed(5, 29);
        second.vbr(4, 99);
        second.vbr(6, 4);
        for character in [0, 26, 52, 63] {
            second.fixed(6, character);
        }
        second.abbrev(3, &[Fixed(4), Vbr(8)]);
        second.fixed(3, 5);
        second.fixed(4, 6);
        second.vbr(8, 888);
        second.unabbrev(3, 42, &[7, u64::MAX]);
        second.end(3);

        let mut file = Bits::default();
        file.block(2, 8, 3, module);
        file.block(2, 8, 3, second);
        file.file()
    }

    #[test]
    fn decodes_hierarchy_inherited_and_local_abbreviations() {
        let bytes = fixture();
        let blocks = parse_bitcode(&bytes).unwrap();
        assert_eq!(blocks.len(), 2);
        let first = &blocks[0];
        assert_eq!(first.id, 8);
        let Item::Block(info) = &first.items[0] else {
            panic!("expected BLOCKINFO")
        };
        assert_eq!(info.id, 0);
        assert_eq!(info.items.len(), 4);
        assert_eq!(
            first.items[1],
            Item::Block(Block {
                id: 10,
                items: vec![Item::Record(Record {
                    code: 9,
                    operands: vec![],
                    blob: Some(vec![0x11, 0xab, 0xff])
                })],
            })
        );
        assert_eq!(
            blocks[1],
            Block {
                id: 8,
                items: vec![
                    Item::Record(Record {
                        code: 17,
                        operands: vec![29, 99, 97, 65, 48, 95],
                        blob: None
                    }),
                    Item::Record(Record {
                        code: 6,
                        operands: vec![888],
                        blob: None
                    }),
                    Item::Record(Record {
                        code: 42,
                        operands: vec![7, u64::MAX],
                        blob: None
                    }),
                ],
            }
        );
    }

    #[test]
    fn all_truncations_and_single_bit_corruptions_are_bounded() {
        let bytes = fixture();
        for end in 0..bytes.len() {
            // A complete first top-level block is itself valid, so truncation
            // precisely after that block can succeed.
            let result = parse_bitcode(&bytes[..end]);
            if let Ok(blocks) = result {
                assert_eq!(blocks.len(), 1);
            }
        }
        for i in 0..bytes.len() {
            for bit in 0..8 {
                let mut corrupted = bytes.clone();
                corrupted[i] ^= 1 << bit;
                // The modified bytes can still encode a valid record, but may
                // never cause panic, out-of-bounds indexing or unbounded work.
                let _ = parse_bitcode(&corrupted);
            }
        }
    }

    #[test]
    fn rejects_unbound_abbreviation_and_invalid_abbreviation_shape() {
        let mut body = Bits::default();
        body.fixed(3, 4);
        body.end(3);
        let mut file = Bits::default();
        file.block(2, 8, 3, body);
        assert!(parse_bitcode(&file.file()).is_err());

        for fields in [
            vec![Encoding::Array, Encoding::Char6],
            vec![Encoding::Literal(1), Encoding::Blob, Encoding::Fixed(4)],
            vec![Encoding::Literal(1), Encoding::Array, Encoding::Literal(2)],
            vec![Encoding::Literal(1), Encoding::Vbr(1)],
        ] {
            let mut body = Bits::default();
            body.abbrev(3, &fields);
            body.end(3);
            let mut file = Bits::default();
            file.block(2, 8, 3, body);
            assert!(parse_bitcode(&file.file()).is_err());
        }
    }

    #[test]
    fn rejects_blockinfo_without_setbid_and_bad_block_length() {
        let mut body = Bits::default();
        body.abbrev(2, &[Encoding::Literal(11)]);
        body.end(2);
        let mut file = Bits::default();
        file.block(2, 0, 2, body);
        assert!(parse_bitcode(&file.file()).is_err());

        let mut body = Bits::default();
        body.end(3);
        body.align();
        body.fixed(32, 0); // extra word past the END_BLOCK
        let mut file = Bits::default();
        file.block(2, 8, 3, body);
        assert!(parse_bitcode(&file.file()).is_err());
    }

    #[test]
    fn validates_program_envelope_offsets_and_lengths() {
        let bitcode = fixture();
        let mut bytes = Vec::new();
        for value in [
            0x0005_0063,
            ((28 + bitcode.len()) / 4) as u32,
            u32::from_le_bytes(*b"DXIL"),
            0x0000_0103,
            20, // offset relative to the DXIL magic at byte 8
            bitcode.len() as u32,
            0, // optional gap before bitcode
        ] {
            bytes.extend(value.to_le_bytes());
        }
        bytes.extend(&bitcode);
        let (header, payload) = program_bitcode(&bytes).unwrap();
        assert_eq!(
            header,
            ProgramHeader {
                shader_kind: 5,
                shader_major: 6,
                shader_minor: 3,
                dxil_major: 1,
                dxil_minor: 3,
            }
        );
        assert_eq!(payload, bitcode);

        for end in 0..bytes.len() {
            assert!(program_bitcode(&bytes[..end]).is_err());
        }
        for offset in [4, 16, 20] {
            let mut damaged = bytes.clone();
            damaged[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
            assert!(program_bitcode(&damaged).is_err());
        }
    }
}
