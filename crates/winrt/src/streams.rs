//! Bounded WinRT-style binary streams. Failed reads preserve the cursor.
pub const MAX_STREAM_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ByteOrder {
    #[default]
    LittleEndian,
    BigEndian,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnicodeEncoding {
    #[default]
    Utf8,
    Utf16LE,
    Utf16BE,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamError {
    Bounds,
    Encoding,
}

#[derive(Clone, Debug, Default)]
pub struct DataReader {
    bytes: Vec<u8>,
    position: usize,
    pub byte_order: ByteOrder,
    pub encoding: UnicodeEncoding,
}

#[derive(Clone, Debug, Default)]
pub struct DataWriter {
    bytes: Vec<u8>,
    pub byte_order: ByteOrder,
    pub encoding: UnicodeEncoding,
}

macro_rules! numeric_methods {
    ($($read:ident, $write:ident, $ty:ty);* $(;)?) => {
        impl DataReader {
            $(pub fn $read(&mut self) -> Result<$ty, StreamError> {
                let bytes = self.read_array()?;
                Ok(match self.byte_order {
                    ByteOrder::LittleEndian => <$ty>::from_le_bytes(bytes),
                    ByteOrder::BigEndian => <$ty>::from_be_bytes(bytes),
                })
            })*
        }
        impl DataWriter {
            $(pub fn $write(&mut self, value: $ty) -> Result<(), StreamError> {
                self.write_bytes(&match self.byte_order {
                    ByteOrder::LittleEndian => value.to_le_bytes(),
                    ByteOrder::BigEndian => value.to_be_bytes(),
                })
            })*
        }
    };
}

numeric_methods!(
    read_u8, write_u8, u8;
    read_i16, write_i16, i16;
    read_i32, write_i32, i32;
    read_i64, write_i64, i64;
    read_u16, write_u16, u16;
    read_u32, write_u32, u32;
    read_u64, write_u64, u64;
    read_f32, write_f32, f32;
    read_f64, write_f64, f64;
);

impl DataReader {
    pub fn new(bytes: Vec<u8>) -> Result<Self, StreamError> {
        if bytes.len() > MAX_STREAM_BYTES {
            return Err(StreamError::Bounds);
        }
        Ok(Self {
            bytes,
            ..Self::default()
        })
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
    pub fn position(&self) -> usize {
        self.position
    }
    pub fn remaining(&self) -> usize {
        self.bytes.len() - self.position
    }
    pub fn seek(&mut self, position: usize) -> Result<(), StreamError> {
        if position > self.bytes.len() {
            return Err(StreamError::Bounds);
        }
        self.position = position;
        Ok(())
    }

    fn slice(&self, size: usize) -> Result<&[u8], StreamError> {
        let end = self.position.checked_add(size).ok_or(StreamError::Bounds)?;
        self.bytes
            .get(self.position..end)
            .ok_or(StreamError::Bounds)
    }
    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], StreamError> {
        let bytes = self.slice(N)?.try_into().map_err(|_| StreamError::Bounds)?;
        self.position += N;
        Ok(bytes)
    }
    pub fn read_bytes(&mut self, size: usize) -> Result<Vec<u8>, StreamError> {
        let bytes = self.slice(size)?.to_vec();
        self.position += size;
        Ok(bytes)
    }
    pub fn read_datetime(&mut self) -> Result<i64, StreamError> {
        self.read_i64()
    }
    /// GUID in ABI byte layout (first three fields stored little-endian).
    pub fn read_guid(&mut self) -> Result<[u8; 16], StreamError> {
        let mut bytes = self.read_array()?;
        if self.byte_order == ByteOrder::BigEndian {
            swap_guid_fields(&mut bytes);
        }
        Ok(bytes)
    }
    pub fn read_string(&mut self, units: usize) -> Result<String, StreamError> {
        let size = match self.encoding {
            UnicodeEncoding::Utf8 => units,
            _ => units.checked_mul(2).ok_or(StreamError::Bounds)?,
        };
        let bytes = self.slice(size)?;
        let result = match self.encoding {
            UnicodeEncoding::Utf8 => std::str::from_utf8(bytes)
                .map(str::to_owned)
                .map_err(|_| StreamError::Encoding)?,
            encoding => {
                let words = bytes.as_chunks::<2>().0.iter().map(|pair| match encoding {
                    UnicodeEncoding::Utf16LE => u16::from_le_bytes([pair[0], pair[1]]),
                    _ => u16::from_be_bytes([pair[0], pair[1]]),
                });
                char::decode_utf16(words)
                    .collect::<Result<String, _>>()
                    .map_err(|_| StreamError::Encoding)?
            }
        };
        self.position += size;
        Ok(result)
    }
}

impl DataWriter {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
    pub fn position(&self) -> usize {
        self.bytes.len()
    }
    fn reserve(&self, size: usize) -> Result<(), StreamError> {
        if size > MAX_STREAM_BYTES - self.bytes.len() {
            return Err(StreamError::Bounds);
        }
        Ok(())
    }
    pub fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), StreamError> {
        self.reserve(bytes.len())?;
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
    pub fn write_datetime(&mut self, value: i64) -> Result<(), StreamError> {
        self.write_i64(value)
    }
    pub fn write_guid(&mut self, mut bytes: [u8; 16]) -> Result<(), StreamError> {
        if self.byte_order == ByteOrder::BigEndian {
            swap_guid_fields(&mut bytes);
        }
        self.write_bytes(&bytes)
    }
    /// Number of encoded units: UTF-8 bytes or UTF-16 code units.
    pub fn measure_string(&self, value: &str) -> Result<usize, StreamError> {
        let units = match self.encoding {
            UnicodeEncoding::Utf8 => value.len(),
            _ => value.encode_utf16().count(),
        };
        let size = if self.encoding == UnicodeEncoding::Utf8 {
            Some(units)
        } else {
            units.checked_mul(2)
        };
        if size.is_none_or(|s| s > MAX_STREAM_BYTES) {
            return Err(StreamError::Bounds);
        }
        Ok(units)
    }
    pub fn write_string(&mut self, value: &str) -> Result<usize, StreamError> {
        let units = self.measure_string(value)?;
        match self.encoding {
            UnicodeEncoding::Utf8 => self.write_bytes(value.as_bytes())?,
            encoding => {
                self.reserve(units * 2)?;
                for unit in value.encode_utf16() {
                    let bytes = match encoding {
                        UnicodeEncoding::Utf16LE => unit.to_le_bytes(),
                        _ => unit.to_be_bytes(),
                    };
                    self.bytes.extend_from_slice(&bytes);
                }
            }
        }
        Ok(units)
    }
}

fn swap_guid_fields(bytes: &mut [u8; 16]) {
    bytes[..4].reverse();
    bytes[4..6].reverse();
    bytes[6..8].reverse();
}
