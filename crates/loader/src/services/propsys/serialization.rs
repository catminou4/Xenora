// SPDX-License-Identifier: GPL-3.0-or-later

//! The `[MS-PROPSTORE]` serialized property storage codec.
//!
//! Sources: `[MS-PROPSTORE]` sections 2.1 (Serialized Property Store), 2.2
//! (Serialized Property Storage), 2.3.1 (string name) and 2.3.2 (integer
//! name), and `[MS-OLEPS]` sections 2.5 (CodePageString), 2.7
//! (UnicodeString), 2.9 (BLOB), 2.14 (vectors) and 2.15
//! (TypedPropertyValue), all read from Microsoft Learn.
//!
//! The buffer `IPersistSerializedPropStorage::GetPropertyStorage` returns is
//! opaque by Learn's account, so Xenora's buffer is its own: a sequence of
//! Serialized Property Storage structures ended by a zero Storage Size. The
//! decoder also accepts the section 2.1 form that begins with a Store Size.
//! The decoder is strict. Anything truncated, oversized, duplicated or
//! inconsistent fails with a typed error and never panics; padding must be
//! zero and every size field must match the bytes it describes.

use super::value::{
    PropValue, VT_BLOB, VT_BOOL, VT_BSTR, VT_CLSID, VT_CY, VT_DATE, VT_EMPTY, VT_ERROR,
    VT_FILETIME, VT_I1, VT_I2, VT_I4, VT_I8, VT_INT, VT_LPSTR, VT_LPWSTR, VT_NULL, VT_R4, VT_R8,
    VT_UI1, VT_UI2, VT_UI4, VT_UI8, VT_UINT, VT_VECTOR, vector_element_supported,
};

/// The `Version` field of every Serialized Property Storage: `"1SPS"`.
pub(crate) const VERSION: u32 = 0x5350_5331;
/// The Format ID whose storages hold string-named properties.
pub(crate) const NAMED_FORMAT_ID: [u8; 16] = [
    0x05, 0xD5, 0xCD, 0xD5, 0x9C, 0x2E, 0x1B, 0x10, 0x93, 0x97, 0x08, 0x00, 0x2B, 0x2C, 0xF9, 0xAE,
];

/// The largest serialized buffer the codec reads or writes.
pub(crate) const MAX_BYTES: usize = 16 * 1024 * 1024;
/// The most properties (keyed plus named) one buffer may carry.
pub(crate) const MAX_PROPERTIES: usize = 4096;
/// The most elements one vector may carry.
pub(crate) const MAX_VECTOR_ELEMENTS: usize = 1 << 20;

/// Storage Size, Version, Format ID and the terminal Value Size.
const MIN_STORAGE: usize = 4 + 4 + 16 + 4;
/// Value Size, Id and Reserved: the bytes before the TypedPropertyValue of
/// an integer-named property.
const INTEGER_VALUE_HEADER: usize = 4 + 4 + 1;
/// Value Size, Name Size and Reserved.
const NAMED_VALUE_HEADER: usize = 4 + 4 + 1;
/// Type and Padding: the smallest TypedPropertyValue.
const TYPED_HEADER: usize = 4;

/// A `PROPERTYKEY`: a Format ID and a property identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PropertyKey {
    pub fmtid: [u8; 16],
    pub pid: u32,
}

/// The properties of one store, in insertion order.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Contents {
    pub keyed: Vec<(PropertyKey, PropValue)>,
    pub named: Vec<(Vec<u16>, PropValue)>,
}

/// Why a buffer was refused.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DecodeError {
    /// A field ran past the end of the buffer or of its enclosing structure.
    Truncated,
    /// A size, version, padding, reserved or consistency rule failed.
    Malformed(&'static str),
    /// Valid per the specification but a type Xenora does not model.
    Unsupported(&'static str),
    /// A documented Xenora limit was exceeded.
    TooLarge,
}

/// Why a store could not be serialized.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum EncodeError {
    TooLarge,
    /// A property the format cannot carry (a keyed property in the reserved
    /// string-name Format ID, or an empty or non-unique name).
    Invalid(&'static str),
}

fn pad4(length: usize) -> usize {
    (4 - length % 4) % 4
}

// ---------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------

fn push_pad(out: &mut Vec<u8>, length: usize) {
    out.resize(out.len() + pad4(length), 0);
}

fn encode_scalar(value: &PropValue, out: &mut Vec<u8>) {
    match value {
        PropValue::I1(v) => out.extend_from_slice(&[*v as u8, 0, 0, 0]),
        PropValue::Ui1(v) => out.extend_from_slice(&[*v, 0, 0, 0]),
        PropValue::I2(v) => {
            out.extend_from_slice(&v.to_le_bytes());
            out.extend_from_slice(&[0, 0]);
        }
        PropValue::Ui2(v) => {
            out.extend_from_slice(&v.to_le_bytes());
            out.extend_from_slice(&[0, 0]);
        }
        PropValue::Bool(v) => {
            out.extend_from_slice(&v.to_le_bytes());
            out.extend_from_slice(&[0, 0]);
        }
        PropValue::I4(v) | PropValue::Int(v) | PropValue::Error(v) => {
            out.extend_from_slice(&v.to_le_bytes());
        }
        PropValue::Ui4(v) | PropValue::Uint(v) => out.extend_from_slice(&v.to_le_bytes()),
        PropValue::R4(v) => out.extend_from_slice(&v.to_le_bytes()),
        PropValue::I8(v) | PropValue::Cy(v) => out.extend_from_slice(&v.to_le_bytes()),
        PropValue::Ui8(v) | PropValue::Filetime(v) => out.extend_from_slice(&v.to_le_bytes()),
        PropValue::R8(v) | PropValue::Date(v) => out.extend_from_slice(&v.to_le_bytes()),
        PropValue::Clsid(v) => out.extend_from_slice(v),
        PropValue::Lpstr(bytes) => {
            // CodePageString: Size counts the terminator, then zero padding.
            out.extend_from_slice(&(bytes.len() as u32 + 1).to_le_bytes());
            out.extend_from_slice(bytes);
            out.push(0);
            push_pad(out, bytes.len() + 1);
        }
        PropValue::Bstr(units) => {
            // The UTF-16 form of a CodePageString (CP_WINUNICODE): the size is
            // in bytes and even.
            let bytes = (units.len() + 1) * 2;
            out.extend_from_slice(&(bytes as u32).to_le_bytes());
            for unit in units {
                out.extend_from_slice(&unit.to_le_bytes());
            }
            out.extend_from_slice(&[0, 0]);
            push_pad(out, bytes);
        }
        PropValue::Lpwstr(units) => {
            // UnicodeString: Length counts characters including the terminator.
            out.extend_from_slice(&(units.len() as u32 + 1).to_le_bytes());
            for unit in units {
                out.extend_from_slice(&unit.to_le_bytes());
            }
            out.extend_from_slice(&[0, 0]);
            push_pad(out, (units.len() + 1) * 2);
        }
        PropValue::Blob(bytes) => {
            out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            out.extend_from_slice(bytes);
            push_pad(out, bytes.len());
        }
        // Empty and Null carry no bytes; a vector is encoded by its caller.
        PropValue::Empty | PropValue::Null | PropValue::Vector { .. } => {}
    }
}

fn encode_typed(value: &PropValue, out: &mut Vec<u8>) {
    out.extend_from_slice(&value.vt().to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    if let PropValue::Vector { items, .. } = value {
        out.extend_from_slice(&(items.len() as u32).to_le_bytes());
        let start = out.len();
        for item in items {
            match item {
                // Fixed small elements are packed, not padded one by one.
                PropValue::I1(v) => out.push(*v as u8),
                PropValue::Ui1(v) => out.push(*v),
                PropValue::I2(v) | PropValue::Bool(v) => out.extend_from_slice(&v.to_le_bytes()),
                PropValue::Ui2(v) => out.extend_from_slice(&v.to_le_bytes()),
                other => encode_scalar(other, out),
            }
        }
        push_pad(out, out.len() - start);
    } else {
        encode_scalar(value, out);
    }
}

/// Serialize `contents` as a sequence of Serialized Property Storage
/// structures ended by a zero Storage Size.
pub(crate) fn encode(contents: &Contents) -> Result<Vec<u8>, EncodeError> {
    if contents.keyed.len() + contents.named.len() > MAX_PROPERTIES {
        return Err(EncodeError::TooLarge);
    }
    let mut out = Vec::new();
    let mut formats: Vec<[u8; 16]> = Vec::new();
    for (key, _) in &contents.keyed {
        if key.fmtid == NAMED_FORMAT_ID {
            return Err(EncodeError::Invalid(
                "a keyed property cannot use the string-name Format ID",
            ));
        }
        if !formats.contains(&key.fmtid) {
            formats.push(key.fmtid);
        }
    }
    for fmtid in &formats {
        let mut storage = Vec::new();
        storage.extend_from_slice(&0u32.to_le_bytes());
        storage.extend_from_slice(&VERSION.to_le_bytes());
        storage.extend_from_slice(fmtid);
        let mut pids: Vec<u32> = Vec::new();
        for (key, value) in contents.keyed.iter().filter(|(key, _)| key.fmtid == *fmtid) {
            if pids.contains(&key.pid) {
                return Err(EncodeError::Invalid("duplicate property identifier"));
            }
            pids.push(key.pid);
            let mut typed = Vec::new();
            encode_typed(value, &mut typed);
            let size = INTEGER_VALUE_HEADER + typed.len();
            storage.extend_from_slice(&(size as u32).to_le_bytes());
            storage.extend_from_slice(&key.pid.to_le_bytes());
            storage.push(0);
            storage.extend_from_slice(&typed);
        }
        storage.extend_from_slice(&0u32.to_le_bytes());
        let size = storage.len() as u32;
        storage[0..4].copy_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&storage);
        if out.len() > MAX_BYTES {
            return Err(EncodeError::TooLarge);
        }
    }
    if !contents.named.is_empty() {
        let mut storage = Vec::new();
        storage.extend_from_slice(&0u32.to_le_bytes());
        storage.extend_from_slice(&VERSION.to_le_bytes());
        storage.extend_from_slice(&NAMED_FORMAT_ID);
        let mut seen: Vec<&[u16]> = Vec::new();
        for (name, value) in &contents.named {
            if name.is_empty() || name.contains(&0) {
                return Err(EncodeError::Invalid(
                    "a property name is empty or holds a NUL",
                ));
            }
            if seen.contains(&name.as_slice()) {
                return Err(EncodeError::Invalid("duplicate property name"));
            }
            seen.push(name);
            let mut typed = Vec::new();
            encode_typed(value, &mut typed);
            let name_bytes = (name.len() + 1) * 2;
            let size = NAMED_VALUE_HEADER + name_bytes + typed.len();
            storage.extend_from_slice(&(size as u32).to_le_bytes());
            storage.extend_from_slice(&(name_bytes as u32).to_le_bytes());
            storage.push(0);
            for unit in name {
                storage.extend_from_slice(&unit.to_le_bytes());
            }
            storage.extend_from_slice(&[0, 0]);
            storage.extend_from_slice(&typed);
        }
        storage.extend_from_slice(&0u32.to_le_bytes());
        let size = storage.len() as u32;
        storage[0..4].copy_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&storage);
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    if out.len() > MAX_BYTES {
        return Err(EncodeError::TooLarge);
    }
    Ok(out)
}

/// The section 2.1 form: a Store Size (the bytes after it) followed by the
/// storages and their terminator.
pub(crate) fn encode_store(contents: &Contents) -> Result<Vec<u8>, EncodeError> {
    let body = encode(contents)?;
    let mut out = Vec::with_capacity(body.len() + 4);
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

// ---------------------------------------------------------------------------
// Decoding
// ---------------------------------------------------------------------------

struct Reader<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, position: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len() - self.position
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], DecodeError> {
        if count > self.remaining() {
            return Err(DecodeError::Truncated);
        }
        let slice = &self.data[self.position..self.position + count];
        self.position += count;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, DecodeError> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Result<u32, DecodeError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn u64(&mut self) -> Result<u64, DecodeError> {
        let bytes = self.take(8)?;
        let mut raw = [0u8; 8];
        raw.copy_from_slice(bytes);
        Ok(u64::from_le_bytes(raw))
    }

    fn zero_padding(&mut self, length: usize) -> Result<(), DecodeError> {
        if self.take(pad4(length))?.iter().any(|byte| *byte != 0) {
            return Err(DecodeError::Malformed("nonzero padding"));
        }
        Ok(())
    }
}

fn decode_variant_bool(raw: u16) -> Result<i16, DecodeError> {
    match raw {
        0 => Ok(0),
        0xFFFF => Ok(-1),
        _ => Err(DecodeError::Malformed(
            "VARIANT_BOOL is neither 0 nor 0xFFFF",
        )),
    }
}

fn decode_code_page_string(reader: &mut Reader<'_>) -> Result<Vec<u8>, DecodeError> {
    let size = reader.u32()? as usize;
    if size == 0 {
        return Ok(Vec::new());
    }
    let bytes = reader.take(size)?;
    reader.zero_padding(size)?;
    let (last, text) = bytes.split_last().ok_or(DecodeError::Truncated)?;
    if *last != 0 || text.contains(&0) {
        return Err(DecodeError::Malformed(
            "a CodePageString is not terminated exactly once",
        ));
    }
    Ok(text.to_vec())
}

fn decode_utf16_code_page_string(reader: &mut Reader<'_>) -> Result<Vec<u16>, DecodeError> {
    let size = reader.u32()? as usize;
    if size == 0 {
        return Ok(Vec::new());
    }
    if !size.is_multiple_of(2) {
        return Err(DecodeError::Malformed(
            "a UTF-16 CodePageString has an odd size",
        ));
    }
    let bytes = reader.take(size)?;
    reader.zero_padding(size)?;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    let (last, text) = units.split_last().ok_or(DecodeError::Truncated)?;
    if *last != 0 || text.contains(&0) {
        return Err(DecodeError::Malformed(
            "a CodePageString is not terminated exactly once",
        ));
    }
    Ok(text.to_vec())
}

fn decode_unicode_string(reader: &mut Reader<'_>) -> Result<Vec<u16>, DecodeError> {
    let length = reader.u32()? as usize;
    if length == 0 {
        return Ok(Vec::new());
    }
    let byte_length = length.checked_mul(2).ok_or(DecodeError::TooLarge)?;
    let bytes = reader.take(byte_length)?;
    reader.zero_padding(byte_length)?;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    let (last, text) = units.split_last().ok_or(DecodeError::Truncated)?;
    if *last != 0 || text.contains(&0) {
        return Err(DecodeError::Malformed(
            "a UnicodeString is not terminated exactly once",
        ));
    }
    Ok(text.to_vec())
}

fn decode_scalar(vt: u16, reader: &mut Reader<'_>) -> Result<PropValue, DecodeError> {
    Ok(match vt {
        VT_I1 => {
            let value = PropValue::I1(reader.u8()? as i8);
            reader.zero_padding(1)?;
            value
        }
        VT_UI1 => {
            let value = PropValue::Ui1(reader.u8()?);
            reader.zero_padding(1)?;
            value
        }
        VT_I2 => {
            let value = PropValue::I2(reader.u16()? as i16);
            reader.zero_padding(2)?;
            value
        }
        VT_UI2 => {
            let value = PropValue::Ui2(reader.u16()?);
            reader.zero_padding(2)?;
            value
        }
        VT_BOOL => {
            let value = PropValue::Bool(decode_variant_bool(reader.u16()?)?);
            reader.zero_padding(2)?;
            value
        }
        VT_I4 => PropValue::I4(reader.u32()? as i32),
        VT_INT => PropValue::Int(reader.u32()? as i32),
        VT_ERROR => PropValue::Error(reader.u32()? as i32),
        VT_UI4 => PropValue::Ui4(reader.u32()?),
        VT_UINT => PropValue::Uint(reader.u32()?),
        VT_R4 => PropValue::R4(f32::from_bits(reader.u32()?)),
        VT_I8 => PropValue::I8(reader.u64()? as i64),
        VT_CY => PropValue::Cy(reader.u64()? as i64),
        VT_UI8 => PropValue::Ui8(reader.u64()?),
        VT_FILETIME => PropValue::Filetime(reader.u64()?),
        VT_R8 => PropValue::R8(f64::from_bits(reader.u64()?)),
        VT_DATE => PropValue::Date(f64::from_bits(reader.u64()?)),
        VT_CLSID => {
            let mut guid = [0u8; 16];
            guid.copy_from_slice(reader.take(16)?);
            PropValue::Clsid(guid)
        }
        VT_LPSTR => PropValue::Lpstr(decode_code_page_string(reader)?),
        VT_BSTR => PropValue::Bstr(decode_utf16_code_page_string(reader)?),
        VT_LPWSTR => PropValue::Lpwstr(decode_unicode_string(reader)?),
        VT_BLOB => {
            let size = reader.u32()? as usize;
            let bytes = reader.take(size)?.to_vec();
            reader.zero_padding(size)?;
            PropValue::Blob(bytes)
        }
        _ => {
            return Err(DecodeError::Unsupported(
                "a property type Xenora does not model",
            ));
        }
    })
}

/// The fixed packed size of a vector element, or `None` for a variable one.
fn packed_element_size(vt: u16) -> Option<usize> {
    match vt {
        VT_I1 | VT_UI1 => Some(1),
        VT_I2 | VT_UI2 | VT_BOOL => Some(2),
        VT_I4 | VT_UI4 | VT_R4 | VT_ERROR => Some(4),
        VT_I8 | VT_UI8 | VT_R8 | VT_CY | VT_DATE | VT_FILETIME => Some(8),
        VT_CLSID => Some(16),
        _ => None,
    }
}

fn decode_vector(element: u16, reader: &mut Reader<'_>) -> Result<PropValue, DecodeError> {
    if !vector_element_supported(element) {
        return Err(DecodeError::Unsupported(
            "a vector element type Xenora does not model",
        ));
    }
    let count = reader.u32()? as usize;
    if count > MAX_VECTOR_ELEMENTS {
        return Err(DecodeError::TooLarge);
    }
    let mut items = Vec::new();
    if let Some(size) = packed_element_size(element) {
        let total = count.checked_mul(size).ok_or(DecodeError::TooLarge)?;
        if total > reader.remaining() {
            return Err(DecodeError::Truncated);
        }
        items.reserve(count);
        for _ in 0..count {
            items.push(match element {
                VT_I1 => PropValue::I1(reader.u8()? as i8),
                VT_UI1 => PropValue::Ui1(reader.u8()?),
                VT_I2 => PropValue::I2(reader.u16()? as i16),
                VT_UI2 => PropValue::Ui2(reader.u16()?),
                VT_BOOL => PropValue::Bool(decode_variant_bool(reader.u16()?)?),
                other => decode_scalar(other, reader)?,
            });
        }
        reader.zero_padding(total)?;
    } else {
        // Every string element is at least its four-byte length.
        if count > reader.remaining() / 4 {
            return Err(DecodeError::Truncated);
        }
        items.reserve(count);
        for _ in 0..count {
            items.push(decode_scalar(element, reader)?);
        }
    }
    Ok(PropValue::Vector { element, items })
}

fn decode_typed(reader: &mut Reader<'_>) -> Result<PropValue, DecodeError> {
    if reader.remaining() < TYPED_HEADER {
        return Err(DecodeError::Truncated);
    }
    let vt = reader.u16()?;
    if reader.u16()? != 0 {
        return Err(DecodeError::Malformed("nonzero TypedPropertyValue padding"));
    }
    match vt {
        VT_EMPTY => Ok(PropValue::Empty),
        VT_NULL => Ok(PropValue::Null),
        _ if vt & VT_VECTOR != 0 => decode_vector(vt & !VT_VECTOR, reader),
        _ => decode_scalar(vt, reader),
    }
}

/// Decode the bytes of one TypedPropertyValue that must fill `bytes`.
fn decode_typed_exact(bytes: &[u8]) -> Result<PropValue, DecodeError> {
    let mut reader = Reader::new(bytes);
    let value = decode_typed(&mut reader)?;
    if reader.remaining() != 0 {
        return Err(DecodeError::Malformed(
            "a property value has trailing bytes",
        ));
    }
    Ok(value)
}

fn decode_storage(
    body: &[u8],
    contents: &mut Contents,
    formats: &mut Vec<[u8; 16]>,
) -> Result<(), DecodeError> {
    let mut reader = Reader::new(body);
    if reader.u32()? != VERSION {
        return Err(DecodeError::Malformed("the storage Version is not 1SPS"));
    }
    let mut fmtid = [0u8; 16];
    fmtid.copy_from_slice(reader.take(16)?);
    if formats.contains(&fmtid) {
        return Err(DecodeError::Malformed("a Format ID appears twice"));
    }
    formats.push(fmtid);
    let named = fmtid == NAMED_FORMAT_ID;
    let mut pids: Vec<u32> = Vec::new();
    loop {
        let value_size = reader.u32()? as usize;
        if value_size == 0 {
            break;
        }
        if contents.keyed.len() + contents.named.len() >= MAX_PROPERTIES {
            return Err(DecodeError::TooLarge);
        }
        // The Value Size counts the field itself.
        let rest = value_size.checked_sub(4).ok_or(DecodeError::Malformed(
            "a Value Size is smaller than its field",
        ))?;
        let mut value = Reader::new(reader.take(rest)?);
        if named {
            let name_size = value.u32()? as usize;
            if value.u8()? != 0 {
                return Err(DecodeError::Malformed("a Reserved byte is not zero"));
            }
            if name_size < 2 || !name_size.is_multiple_of(2) {
                return Err(DecodeError::Malformed(
                    "a Name Size is not an even count of bytes",
                ));
            }
            let name_bytes = value.take(name_size)?;
            let units: Vec<u16> = name_bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair))
                .collect();
            let (last, name) = units.split_last().ok_or(DecodeError::Truncated)?;
            if *last != 0 || name.contains(&0) || name.is_empty() {
                return Err(DecodeError::Malformed(
                    "a property name is not terminated exactly once",
                ));
            }
            if contents.named.iter().any(|(existing, _)| existing == name) {
                return Err(DecodeError::Malformed("a property name appears twice"));
            }
            let typed = decode_typed_exact(&value.data[value.position..])?;
            contents.named.push((name.to_vec(), typed));
        } else {
            let pid = value.u32()?;
            if value.u8()? != 0 {
                return Err(DecodeError::Malformed("a Reserved byte is not zero"));
            }
            if pids.contains(&pid) {
                return Err(DecodeError::Malformed(
                    "a property identifier appears twice",
                ));
            }
            pids.push(pid);
            let typed = decode_typed_exact(&value.data[value.position..])?;
            contents.keyed.push((PropertyKey { fmtid, pid }, typed));
        }
    }
    if reader.remaining() != 0 {
        return Err(DecodeError::Malformed(
            "a storage has bytes after its terminal value",
        ));
    }
    Ok(())
}

fn word_at(bytes: &[u8], offset: usize) -> Option<u32> {
    let raw = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

/// Decode a serialized property buffer: storages ended by a zero Storage
/// Size, optionally preceded by the section 2.1 Store Size.
pub(crate) fn decode(bytes: &[u8]) -> Result<Contents, DecodeError> {
    if bytes.len() > MAX_BYTES {
        return Err(DecodeError::TooLarge);
    }
    let first = word_at(bytes, 0).ok_or(DecodeError::Truncated)?;
    // A storage buffer has the Version after its first word; the store form
    // has one more word first. A lone terminator, or a Store Size of four
    // over a lone terminator, are the two empty forms.
    let body = if first == 0 || word_at(bytes, 4) == Some(VERSION) {
        bytes
    } else if word_at(bytes, 8) == Some(VERSION)
        || (bytes.len() == 8 && word_at(bytes, 4) == Some(0))
    {
        if first as usize != bytes.len() - 4 {
            return Err(DecodeError::Malformed(
                "the Store Size does not match the buffer",
            ));
        }
        &bytes[4..]
    } else {
        return Err(DecodeError::Malformed(
            "the buffer does not begin with a storage",
        ));
    };
    let mut reader = Reader::new(body);
    let mut contents = Contents::default();
    let mut formats = Vec::new();
    loop {
        let size = reader.u32()? as usize;
        if size == 0 {
            break;
        }
        if size < MIN_STORAGE {
            return Err(DecodeError::Malformed(
                "a Storage Size is smaller than an empty storage",
            ));
        }
        let storage = reader.take(size - 4)?;
        decode_storage(storage, &mut contents, &mut formats)?;
    }
    if reader.remaining() != 0 {
        return Err(DecodeError::Malformed("bytes follow the terminal storage"));
    }
    Ok(contents)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FMTID: [u8; 16] = [
        0xE0, 0x85, 0x9F, 0xF2, 0xF9, 0x4F, 0x68, 0x10, 0xAB, 0x91, 0x08, 0x00, 0x2B, 0x27, 0xB3,
        0xD9,
    ];

    fn key(pid: u32) -> PropertyKey {
        PropertyKey { fmtid: FMTID, pid }
    }

    #[test]
    fn one_integer_property_matches_the_hand_derived_layout() {
        // Storage Size 45 = 4 + 4 + 16 + (4+4+1 + 4+4) + 4; one I4 value 7.
        let contents = Contents {
            keyed: vec![(key(2), PropValue::I4(7))],
            named: Vec::new(),
        };
        let mut expected = Vec::new();
        expected.extend_from_slice(&45u32.to_le_bytes()); // Storage Size
        expected.extend_from_slice(b"1SPS");
        expected.extend_from_slice(&FMTID);
        expected.extend_from_slice(&17u32.to_le_bytes()); // Value Size: 9 + 4 + 4
        expected.extend_from_slice(&2u32.to_le_bytes()); // Id
        expected.push(0); // Reserved
        expected.extend_from_slice(&[3, 0, 0, 0]); // VT_I4, Padding
        expected.extend_from_slice(&7i32.to_le_bytes());
        expected.extend_from_slice(&0u32.to_le_bytes()); // terminal Value Size
        expected.extend_from_slice(&0u32.to_le_bytes()); // terminal Storage Size
        assert_eq!(encode(&contents).unwrap(), expected);
        assert_eq!(decode(&expected).unwrap(), contents);
    }

    #[test]
    fn the_store_form_with_a_leading_size_decodes_to_the_same_contents() {
        let contents = Contents {
            keyed: vec![(key(2), PropValue::Lpwstr("héllo".encode_utf16().collect()))],
            named: vec![("Name".encode_utf16().collect(), PropValue::Ui4(9))],
        };
        let store = encode_store(&contents).unwrap();
        assert_eq!(decode(&store).unwrap(), contents);
        assert_eq!(decode(&encode(&contents).unwrap()).unwrap(), contents);
        assert_eq!(
            decode(&encode_store(&Contents::default()).unwrap()).unwrap(),
            Contents::default()
        );
        assert_eq!(encode(&Contents::default()).unwrap(), vec![0, 0, 0, 0]);
    }

    #[test]
    fn every_modelled_type_round_trips() {
        let values = vec![
            PropValue::Empty,
            PropValue::Null,
            PropValue::I1(-5),
            PropValue::Ui1(250),
            PropValue::I2(-300),
            PropValue::Ui2(65_000),
            PropValue::I4(i32::MIN),
            PropValue::Ui4(u32::MAX),
            PropValue::I8(i64::MIN),
            PropValue::Ui8(u64::MAX),
            PropValue::Int(-9),
            PropValue::Uint(9),
            PropValue::R4(1.5),
            PropValue::R8(-2.25),
            PropValue::Cy(123_456),
            PropValue::Date(39_112.5),
            PropValue::Bool(-1),
            PropValue::Bool(0),
            PropValue::Error(0x8000_4005u32 as i32),
            PropValue::Filetime(128_146_320_000_000_000),
            PropValue::Clsid([7; 16]),
            PropValue::Lpstr(b"ansi".to_vec()),
            PropValue::Lpstr(Vec::new()),
            PropValue::Lpwstr("wide".encode_utf16().collect()),
            PropValue::Lpwstr(Vec::new()),
            PropValue::Bstr("bstr".encode_utf16().collect()),
            PropValue::Blob(vec![1, 2, 3, 4, 5]),
            PropValue::Blob(Vec::new()),
            PropValue::Vector {
                element: VT_I1,
                items: vec![PropValue::I1(1), PropValue::I1(-2), PropValue::I1(3)],
            },
            PropValue::Vector {
                element: VT_BOOL,
                items: vec![PropValue::Bool(-1), PropValue::Bool(0), PropValue::Bool(-1)],
            },
            PropValue::Vector {
                element: VT_I4,
                items: vec![PropValue::I4(3), PropValue::I4(1), PropValue::I4(4)],
            },
            PropValue::Vector {
                element: VT_I4,
                items: Vec::new(),
            },
            PropValue::Vector {
                element: VT_CLSID,
                items: vec![PropValue::Clsid([1; 16]), PropValue::Clsid([2; 16])],
            },
            PropValue::Vector {
                element: VT_LPWSTR,
                items: vec![
                    PropValue::Lpwstr("a".encode_utf16().collect()),
                    PropValue::Lpwstr("bc".encode_utf16().collect()),
                ],
            },
            PropValue::Vector {
                element: VT_LPSTR,
                items: vec![
                    PropValue::Lpstr(b"x".to_vec()),
                    PropValue::Lpstr(b"yz".to_vec()),
                ],
            },
            PropValue::Vector {
                element: VT_BSTR,
                items: vec![PropValue::Bstr("q".encode_utf16().collect())],
            },
        ];
        let contents = Contents {
            keyed: values
                .iter()
                .cloned()
                .enumerate()
                .map(|(index, value)| (key(index as u32 + 1), value))
                .collect(),
            named: values
                .iter()
                .cloned()
                .enumerate()
                .map(|(index, value)| (format!("n{index}").encode_utf16().collect(), value))
                .collect(),
        };
        let bytes = encode(&contents).unwrap();
        assert_eq!(decode(&bytes).unwrap(), contents);
    }

    #[test]
    fn padding_follows_the_oleps_rules() {
        let encode_one = |value: PropValue| {
            let mut out = Vec::new();
            encode_typed(&value, &mut out);
            out
        };
        // Type, padding, size, bytes and zero padding to four.
        assert_eq!(
            encode_one(PropValue::Blob(vec![9])),
            [65, 0, 0, 0, 1, 0, 0, 0, 9, 0, 0, 0]
        );
        // A one-character UnicodeString: Length 2, two units, no extra padding.
        assert_eq!(
            encode_one(PropValue::Lpwstr(vec![0x41])),
            [31, 0, 0, 0, 2, 0, 0, 0, 0x41, 0, 0, 0]
        );
        // A two-character string needs two bytes of padding after the units.
        assert_eq!(
            encode_one(PropValue::Lpwstr(vec![0x41, 0x42])),
            [31, 0, 0, 0, 3, 0, 0, 0, 0x41, 0, 0x42, 0, 0, 0, 0, 0]
        );
        // A two-byte integer is followed by two bytes of zero.
        assert_eq!(
            encode_one(PropValue::I2(-1)),
            [2, 0, 0, 0, 0xFF, 0xFF, 0, 0]
        );
        // Three packed bytes in a vector gain one byte of padding.
        assert_eq!(
            encode_one(PropValue::Vector {
                element: VT_UI1,
                items: vec![PropValue::Ui1(1), PropValue::Ui1(2), PropValue::Ui1(3)]
            }),
            [0x11, 0x10, 0, 0, 3, 0, 0, 0, 1, 2, 3, 0]
        );
    }

    #[test]
    fn every_truncation_of_a_valid_buffer_is_refused() {
        let contents = Contents {
            keyed: vec![
                (key(1), PropValue::Lpwstr("alpha".encode_utf16().collect())),
                (
                    key(2),
                    PropValue::Vector {
                        element: VT_I4,
                        items: vec![PropValue::I4(1), PropValue::I4(2)],
                    },
                ),
                (key(3), PropValue::Blob(vec![1, 2, 3])),
            ],
            named: vec![("n".encode_utf16().collect(), PropValue::Bool(-1))],
        };
        let bytes = encode(&contents).unwrap();
        for length in 0..bytes.len() {
            assert!(
                decode(&bytes[..length]).is_err(),
                "prefix of {length} bytes decoded"
            );
        }
        let mut extended = bytes.clone();
        extended.push(0);
        assert!(decode(&extended).is_err(), "a trailing byte decoded");
    }

    #[test]
    fn single_byte_corruption_never_panics_or_decodes_to_different_contents_silently() {
        let contents = Contents {
            keyed: vec![
                (key(1), PropValue::Lpwstr("alpha".encode_utf16().collect())),
                (
                    key(2),
                    PropValue::Vector {
                        element: VT_LPWSTR,
                        items: vec![
                            PropValue::Lpwstr(vec![0x61]),
                            PropValue::Lpwstr(vec![0x62, 0x63]),
                        ],
                    },
                ),
            ],
            named: Vec::new(),
        };
        let bytes = encode(&contents).unwrap();
        for index in 0..bytes.len() {
            for mask in [0x01u8, 0x80, 0xFF] {
                let mut damaged = bytes.clone();
                damaged[index] ^= mask;
                // Any outcome but a panic is acceptable for arbitrary damage;
                // the buffer that decodes must re-encode to the same bytes.
                if let Ok(decoded) = decode(&damaged) {
                    assert_eq!(
                        encode(&decoded).unwrap_or_default(),
                        damaged,
                        "byte {index} mask {mask:#x}"
                    );
                }
            }
        }
    }

    #[test]
    fn structural_violations_are_refused() {
        let good = encode(&Contents {
            keyed: vec![(key(1), PropValue::I4(1))],
            named: Vec::new(),
        })
        .unwrap();
        let patch = |offset: usize, bytes: &[u8]| {
            let mut copy = good.clone();
            copy[offset..offset + bytes.len()].copy_from_slice(bytes);
            copy
        };
        assert!(decode(&good).is_ok());
        assert!(decode(&patch(4, b"1SPT")).is_err(), "bad Version");
        assert!(
            decode(&patch(0, &3u32.to_le_bytes())).is_err(),
            "tiny Storage Size"
        );
        assert!(
            decode(&patch(0, &u32::MAX.to_le_bytes())).is_err(),
            "huge Storage Size"
        );
        assert!(
            decode(&patch(24, &3u32.to_le_bytes())).is_err(),
            "tiny Value Size"
        );
        assert!(
            decode(&patch(24, &u32::MAX.to_le_bytes())).is_err(),
            "huge Value Size"
        );
        assert!(decode(&patch(32, &[1])).is_err(), "nonzero Reserved");
        assert!(
            decode(&patch(35, &[1])).is_err(),
            "nonzero TypedPropertyValue padding"
        );
        assert!(
            decode(&patch(33, &[0xFF, 0x0F])).is_err(),
            "unmodelled type"
        );
    }

    #[test]
    fn duplicates_and_reserved_names_are_refused() {
        let twice = Contents {
            keyed: vec![(key(1), PropValue::I4(1)), (key(1), PropValue::I4(2))],
            named: Vec::new(),
        };
        assert_eq!(
            encode(&twice),
            Err(EncodeError::Invalid("duplicate property identifier"))
        );
        let reserved = Contents {
            keyed: vec![(
                PropertyKey {
                    fmtid: NAMED_FORMAT_ID,
                    pid: 1,
                },
                PropValue::I4(1),
            )],
            named: Vec::new(),
        };
        assert!(matches!(encode(&reserved), Err(EncodeError::Invalid(_))));
        let empty_name = Contents {
            keyed: Vec::new(),
            named: vec![(Vec::new(), PropValue::Null)],
        };
        assert!(matches!(encode(&empty_name), Err(EncodeError::Invalid(_))));
        // Two storages with one Format ID are refused on decode.
        let one = encode(&Contents {
            keyed: vec![(key(1), PropValue::I4(1))],
            named: Vec::new(),
        })
        .unwrap();
        let mut doubled = one[..one.len() - 4].to_vec();
        doubled.extend_from_slice(&one);
        assert!(decode(&doubled).is_err());
    }

    #[test]
    fn vector_counts_cannot_force_large_allocations() {
        let mut bytes = encode(&Contents {
            keyed: vec![(
                key(1),
                PropValue::Vector {
                    element: VT_I4,
                    items: vec![PropValue::I4(1)],
                },
            )],
            named: Vec::new(),
        })
        .unwrap();
        // The vector count sits after the type word at offset 24 + 9 + 4.
        bytes[37..41].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode(&bytes).is_err());
        bytes[37..41].copy_from_slice(&0x10_0000u32.to_le_bytes());
        assert!(decode(&bytes).is_err());
    }
}
