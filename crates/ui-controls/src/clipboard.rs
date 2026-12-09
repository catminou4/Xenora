// SPDX-License-Identifier: GPL-3.0-or-later

//! A process clipboard with text and private-format payloads.
//!
//! The clipboard follows Microsoft's
//! [Clipboard](https://learn.microsoft.com/en-us/windows/win32/dataxchg/clipboard)
//! contract: one open owner at a time, `EmptyClipboard` clears the contents,
//! and text is stored with a terminating null. `CF_UNICODETEXT` is UTF-16;
//! `CF_TEXT` is the Windows-1252 code page, whose public mapping Microsoft
//! documents in
//! [Code Page Identifiers](https://learn.microsoft.com/en-us/windows/win32/intl/code-page-identifiers).
//! A character outside that code page becomes `?` in `CF_TEXT`, as the
//! documented best-fit conversion does.
//!
//! Only memory payloads are modelled. Bitmaps, metafiles, owner-display and
//! delayed rendering need a device context or a live owner window and are
//! not part of this model.

use std::collections::BTreeMap;
use std::fmt;

/// `CF_TEXT`.
pub const CF_TEXT: u32 = 1;
/// `CF_BITMAP`; named so callers can refuse it precisely.
pub const CF_BITMAP: u32 = 2;
/// `CF_METAFILEPICT`; refused by this model.
pub const CF_METAFILEPICT: u32 = 3;
/// `CF_OEMTEXT`.
pub const CF_OEMTEXT: u32 = 7;
/// `CF_UNICODETEXT`.
pub const CF_UNICODETEXT: u32 = 13;
/// `CF_HDROP`; a shell format, refused by this model.
pub const CF_HDROP: u32 = 15;
/// `CF_LOCALE`.
pub const CF_LOCALE: u32 = 16;
/// `CF_OWNERDISPLAY`, the first format that needs a live owner.
pub const CF_OWNERDISPLAY: u32 = 0x0080;
/// First application-registered format number.
pub const CF_PRIVATEFIRST: u32 = 0x0200;
/// First format number `RegisterClipboardFormat` may return.
pub const FIRST_REGISTERED_FORMAT: u32 = 0xC000;
/// Last format number `RegisterClipboardFormat` may return.
pub const LAST_REGISTERED_FORMAT: u32 = 0xFFFF;
/// Largest payload one format may hold.
pub const MAX_CLIPBOARD_BYTES: usize = 16 * 1024 * 1024;
/// Largest number of registered format names.
pub const MAX_REGISTERED_FORMATS: usize = 16_384;

/// A clipboard failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipboardError {
    /// The clipboard is already open by another thread.
    AlreadyOpen { owner: u32 },
    /// No thread holds the clipboard open.
    NotOpen,
    /// The caller does not own the open clipboard.
    NotOwner { owner: Option<u32> },
    /// A format number of zero, or one this model refuses.
    InvalidFormat { format: u32 },
    /// A payload larger than [`MAX_CLIPBOARD_BYTES`].
    TooLarge { bytes: usize },
    /// No more registered format numbers are available.
    FormatTableFull,
    /// The name is empty or longer than 255 units.
    InvalidName,
}

impl fmt::Display for ClipboardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyOpen { owner } => write!(f, "clipboard is open by thread {owner}"),
            Self::NotOpen => write!(f, "clipboard is not open"),
            Self::NotOwner { owner } => match owner {
                Some(owner) => write!(f, "clipboard is owned by thread {owner}"),
                None => write!(f, "clipboard has no owner"),
            },
            Self::InvalidFormat { format } => write!(f, "clipboard format {format} is refused"),
            Self::TooLarge { bytes } => {
                write!(f, "clipboard payload of {bytes} bytes is too large")
            }
            Self::FormatTableFull => write!(f, "no registered clipboard format is free"),
            Self::InvalidName => write!(f, "clipboard format name is invalid"),
        }
    }
}

impl std::error::Error for ClipboardError {}

/// Stored clipboard content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipboardData {
    /// UTF-16 text without its terminating null.
    Text(Vec<u16>),
    /// Opaque bytes of a private format.
    Bytes(Vec<u8>),
}

/// A process clipboard.
#[derive(Debug)]
pub struct Clipboard {
    owner: Option<u32>,
    entries: BTreeMap<u32, ClipboardData>,
    names: BTreeMap<String, u32>,
    originals: BTreeMap<u32, String>,
    next_format: u32,
    sequence: u32,
}

impl Default for Clipboard {
    fn default() -> Self {
        Self::new()
    }
}

impl Clipboard {
    pub fn new() -> Self {
        Self {
            owner: None,
            entries: BTreeMap::new(),
            names: BTreeMap::new(),
            originals: BTreeMap::new(),
            next_format: FIRST_REGISTERED_FORMAT,
            sequence: 0,
        }
    }

    pub fn owner(&self) -> Option<u32> {
        self.owner
    }

    /// The value `GetClipboardSequenceNumber` reports.
    pub fn sequence_number(&self) -> u32 {
        self.sequence
    }

    /// `OpenClipboard`: succeed only when no thread holds it open.
    pub fn open(&mut self, thread: u32) -> Result<(), ClipboardError> {
        match self.owner {
            Some(owner) => Err(ClipboardError::AlreadyOpen { owner }),
            None => {
                self.owner = Some(thread);
                Ok(())
            }
        }
    }

    /// `CloseClipboard`: release an ownership held by `thread`.
    pub fn close(&mut self, thread: u32) -> Result<(), ClipboardError> {
        match self.owner {
            None => Err(ClipboardError::NotOpen),
            Some(owner) if owner != thread => Err(ClipboardError::NotOwner { owner: Some(owner) }),
            Some(_) => {
                self.owner = None;
                Ok(())
            }
        }
    }

    fn check_owner(&self, thread: u32) -> Result<(), ClipboardError> {
        match self.owner {
            None => Err(ClipboardError::NotOpen),
            Some(owner) if owner != thread => Err(ClipboardError::NotOwner { owner: Some(owner) }),
            Some(_) => Ok(()),
        }
    }

    /// `EmptyClipboard`: remove every format. The caller keeps ownership.
    pub fn empty(&mut self, thread: u32) -> Result<(), ClipboardError> {
        self.check_owner(thread)?;
        self.entries.clear();
        self.bump();
        Ok(())
    }

    fn bump(&mut self) {
        self.sequence = self.sequence.wrapping_add(1);
    }

    /// `SetClipboardData(CF_UNICODETEXT)`.
    pub fn set_wide_text(&mut self, thread: u32, text: &str) -> Result<(), ClipboardError> {
        self.check_owner(thread)?;
        let units: Vec<u16> = text.encode_utf16().collect();
        if units.len() * 2 > MAX_CLIPBOARD_BYTES {
            return Err(ClipboardError::TooLarge {
                bytes: units.len() * 2,
            });
        }
        self.entries
            .insert(CF_UNICODETEXT, ClipboardData::Text(units));
        self.bump();
        Ok(())
    }

    /// `SetClipboardData(CF_TEXT)`: decode Windows-1252 and store the text.
    pub fn set_ansi_text(&mut self, thread: u32, bytes: &[u8]) -> Result<(), ClipboardError> {
        self.check_owner(thread)?;
        let bytes = match bytes.iter().position(|&byte| byte == 0) {
            Some(end) => &bytes[..end],
            None => bytes,
        };
        if bytes.len() * 2 > MAX_CLIPBOARD_BYTES {
            return Err(ClipboardError::TooLarge {
                bytes: bytes.len() * 2,
            });
        }
        let units: Vec<u16> = bytes.iter().map(|&byte| wide_from_ansi(byte)).collect();
        self.entries.insert(CF_TEXT, ClipboardData::Text(units));
        self.bump();
        Ok(())
    }

    /// `SetClipboardData` for a private format number.
    ///
    /// The text formats have dedicated setters, and the formats that need a
    /// device context or a live owner are refused.
    pub fn set_bytes(
        &mut self,
        thread: u32,
        format: u32,
        bytes: Vec<u8>,
    ) -> Result<(), ClipboardError> {
        self.check_owner(thread)?;
        if format == 0
            || matches!(format, CF_TEXT | CF_OEMTEXT | CF_UNICODETEXT)
            || (CF_BITMAP..CF_LOCALE).contains(&format)
            || (CF_OWNERDISPLAY..CF_PRIVATEFIRST).contains(&format)
        {
            return Err(ClipboardError::InvalidFormat { format });
        }
        if bytes.len() > MAX_CLIPBOARD_BYTES {
            return Err(ClipboardError::TooLarge { bytes: bytes.len() });
        }
        self.entries.insert(format, ClipboardData::Bytes(bytes));
        self.bump();
        Ok(())
    }

    /// `IsClipboardFormatAvailable`.
    pub fn is_format_available(&self, format: u32) -> bool {
        if format == CF_UNICODETEXT {
            return self.entries.contains_key(&CF_UNICODETEXT)
                || self.entries.contains_key(&CF_TEXT);
        }
        if format == CF_TEXT {
            return self.entries.contains_key(&CF_TEXT)
                || self.entries.contains_key(&CF_UNICODETEXT);
        }
        self.entries.contains_key(&format)
    }

    /// The formats `EnumClipboardFormats` enumerates, in numeric order.
    ///
    /// The two text formats are reported when either of them is stored,
    /// because each can be synthesized from the other.
    pub fn formats(&self) -> Vec<u32> {
        let mut formats: Vec<u32> = self.entries.keys().copied().collect();
        if self.is_format_available(CF_TEXT) && !formats.contains(&CF_TEXT) {
            formats.push(CF_TEXT);
        }
        if self.is_format_available(CF_UNICODETEXT) && !formats.contains(&CF_UNICODETEXT) {
            formats.push(CF_UNICODETEXT);
        }
        formats.sort_unstable();
        formats
    }

    /// The wide text, from either text format.
    pub fn wide_text(&self) -> Option<String> {
        let units = match self
            .entries
            .get(&CF_UNICODETEXT)
            .or_else(|| self.entries.get(&CF_TEXT))
        {
            Some(ClipboardData::Text(units)) => units,
            _ => return None,
        };
        String::from_utf16(units).ok()
    }

    /// The ANSI text, converted from whichever text format is stored.
    ///
    /// Returns the bytes without the terminating null; the loader appends it
    /// when it copies the handle into guest memory.
    pub fn ansi_text(&self) -> Option<Vec<u8>> {
        let units = match self
            .entries
            .get(&CF_UNICODETEXT)
            .or_else(|| self.entries.get(&CF_TEXT))
        {
            Some(ClipboardData::Text(units)) => units,
            _ => return None,
        };
        let mut bytes = Vec::with_capacity(units.len());
        for decoded in char::decode_utf16(units.iter().copied()) {
            let character = decoded.unwrap_or(char::REPLACEMENT_CHARACTER);
            bytes.push(ansi_from_wide(character));
        }
        Some(bytes)
    }

    /// The payload of one format, as `GetClipboardData` would expose it.
    ///
    /// Text payloads include the terminating null their format requires.
    pub fn payload(&self, format: u32) -> Option<Vec<u8>> {
        match (format, self.entries.get(&format)) {
            (CF_UNICODETEXT, Some(ClipboardData::Text(units))) => {
                let mut bytes = Vec::with_capacity((units.len() + 1) * 2);
                for unit in units {
                    bytes.extend_from_slice(&unit.to_le_bytes());
                }
                bytes.extend_from_slice(&[0, 0]);
                Some(bytes)
            }
            (CF_TEXT, Some(ClipboardData::Text(units))) => {
                let mut bytes: Vec<u8> = Vec::with_capacity(units.len() + 1);
                for decoded in char::decode_utf16(units.iter().copied()) {
                    let character = decoded.unwrap_or(char::REPLACEMENT_CHARACTER);
                    bytes.push(ansi_from_wide(character));
                }
                bytes.push(0);
                Some(bytes)
            }
            (_, Some(ClipboardData::Bytes(bytes))) => Some(bytes.clone()),
            (CF_TEXT | CF_UNICODETEXT, None) if self.is_format_available(format) => {
                // The other text format is stored; convert through the
                // synthesizing getters.
                if format == CF_TEXT {
                    let mut bytes = self.ansi_text()?;
                    bytes.push(0);
                    Some(bytes)
                } else {
                    let text = self.wide_text()?;
                    let mut bytes = Vec::with_capacity(text.len() * 2 + 2);
                    for unit in text.encode_utf16() {
                        bytes.extend_from_slice(&unit.to_le_bytes());
                    }
                    bytes.extend_from_slice(&[0, 0]);
                    Some(bytes)
                }
            }
            _ => None,
        }
    }

    /// `RegisterClipboardFormat`: look up or assign a format number.
    ///
    /// Names compare without case, as Windows compares them.
    pub fn register_format(&mut self, name: &str) -> Result<u32, ClipboardError> {
        if name.is_empty() || name.encode_utf16().count() > 255 {
            return Err(ClipboardError::InvalidName);
        }
        let key = name.to_ascii_lowercase();
        if let Some(&format) = self.names.get(&key) {
            return Ok(format);
        }
        if self.names.len() >= MAX_REGISTERED_FORMATS || self.next_format > LAST_REGISTERED_FORMAT {
            return Err(ClipboardError::FormatTableFull);
        }
        let format = self.next_format;
        self.next_format += 1;
        self.names.insert(key, format);
        self.originals.insert(format, name.to_owned());
        Ok(format)
    }

    /// `GetClipboardFormatName`: the original spelling of a registered format.
    pub fn format_name(&self, format: u32) -> Option<&str> {
        self.originals.get(&format).map(String::as_str)
    }

    /// The registered format number for `name`, if it exists.
    pub fn registered_format(&self, name: &str) -> Option<u32> {
        self.names.get(&name.to_ascii_lowercase()).copied()
    }
}

/// Map one Windows-1252 byte to UTF-16.
///
/// Bytes 0x80 through 0x9F differ from Latin-1; the rest follow it. The five
/// undefined slots keep their control-character identity, which is what a
/// byte-to-wide conversion reports for them.
pub fn wide_from_ansi(byte: u8) -> u16 {
    const HIGH: [u16; 32] = [
        0x20AC, 0x0081, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160,
        0x2039, 0x0152, 0x008D, 0x017D, 0x008F, 0x0090, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022,
        0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x009D, 0x017E, 0x0178,
    ];
    match byte {
        0x80..=0x9F => HIGH[usize::from(byte - 0x80)],
        other => u16::from(other),
    }
}

/// Map one character to Windows-1252, or `?` when it has no representation.
pub fn ansi_from_wide(character: char) -> u8 {
    let code = u32::from(character);
    if let Ok(byte) = u8::try_from(code)
        && !(0x80..=0x9f).contains(&byte)
    {
        return byte;
    }
    for byte in 0x80u8..=0x9F {
        if u32::from(wide_from_ansi(byte)) == code {
            return byte;
        }
    }
    b'?'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ownership_is_exclusive() {
        let mut clipboard = Clipboard::new();
        assert_eq!(clipboard.close(1), Err(ClipboardError::NotOpen));
        clipboard.open(1).unwrap();
        assert_eq!(
            clipboard.open(2),
            Err(ClipboardError::AlreadyOpen { owner: 1 })
        );
        assert_eq!(
            clipboard.empty(2),
            Err(ClipboardError::NotOwner { owner: Some(1) })
        );
        clipboard.empty(1).unwrap();
        clipboard.close(1).unwrap();
        assert_eq!(clipboard.owner(), None);
    }

    #[test]
    fn wide_text_is_available_as_ansi_text_and_vice_versa() {
        let mut clipboard = Clipboard::new();
        clipboard.open(7).unwrap();
        clipboard.set_wide_text(7, "Caf\u{e9} \u{20ac}").unwrap();
        assert!(clipboard.is_format_available(CF_UNICODETEXT));
        assert!(clipboard.is_format_available(CF_TEXT));
        assert_eq!(clipboard.formats(), vec![CF_TEXT, CF_UNICODETEXT]);
        assert_eq!(clipboard.ansi_text().unwrap(), b"Caf\xe9 \x80");
        let payload = clipboard.payload(CF_UNICODETEXT).unwrap();
        assert_eq!(&payload[payload.len() - 2..], &[0, 0]);

        let mut other = Clipboard::new();
        other.open(1).unwrap();
        other.set_ansi_text(1, b"Z\x8a\x9f\0ignored").unwrap();
        assert_eq!(other.wide_text().unwrap(), "Z\u{0160}\u{0178}");
        assert_eq!(other.formats(), vec![CF_TEXT, CF_UNICODETEXT]);
        // Unmappable characters become the documented best-fit question mark.
        assert_eq!(ansi_from_wide('\u{4e00}'), b'?');
        assert_eq!(wide_from_ansi(0x80), 0x20AC);
    }

    #[test]
    fn private_formats_round_trip_and_names_are_case_insensitive() {
        let mut clipboard = Clipboard::new();
        clipboard.open(3).unwrap();
        let format = clipboard.register_format("Xenora.Sample").unwrap();
        assert_eq!(format, FIRST_REGISTERED_FORMAT);
        assert_eq!(clipboard.register_format("xenora.sample").unwrap(), format);
        assert_eq!(clipboard.format_name(format), Some("Xenora.Sample"));
        clipboard.set_bytes(3, format, vec![1, 2, 3]).unwrap();
        assert_eq!(clipboard.payload(format), Some(vec![1, 2, 3]));
        assert_eq!(
            clipboard.set_bytes(3, CF_BITMAP, vec![0]),
            Err(ClipboardError::InvalidFormat { format: CF_BITMAP })
        );
        let before = clipboard.sequence_number();
        clipboard.empty(3).unwrap();
        assert!(clipboard.formats().is_empty());
        assert_eq!(clipboard.sequence_number(), before + 1);
        assert_eq!(
            clipboard.register_format(""),
            Err(ClipboardError::InvalidName)
        );
    }
}
