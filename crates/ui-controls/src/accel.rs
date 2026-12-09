// SPDX-License-Identifier: GPL-3.0-or-later

//! `ACCEL` tables and the matching rule of `TranslateAccelerator`.
//!
//! The record layout is Microsoft's public
//! [`ACCEL`](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-accel)
//! structure: a one-byte flag field, a two-byte key and a two-byte command.
//! With the natural alignment of both the 32-bit and 64-bit Windows ABI the
//! record is six bytes, so an array is read as six-byte records.
//!
//! `TranslateAccelerator` turns a `WM_KEYDOWN` or `WM_SYSKEYDOWN` message
//! into `WM_COMMAND` or `WM_SYSCOMMAND` when a table entry matches, and sets
//! bit 16 of `wParam` to 1 to mark an accelerator. This module only decides
//! whether an entry matches; the loader builds the message.

use std::fmt;

/// `FVIRTKEY`: the key field is a virtual-key code, not a character.
pub const FVIRTKEY: u8 = 0x01;
/// `FNOINVERT`: no menu highlight; obsolete and carried unchanged.
pub const FNOINVERT: u8 = 0x02;
/// `FSHIFT`: SHIFT must be down.
pub const FSHIFT: u8 = 0x04;
/// `FCONTROL`: CTRL must be down.
pub const FCONTROL: u8 = 0x08;
/// `FALT`: ALT must be down.
pub const FALT: u8 = 0x10;

/// Every defined flag bit of `fVirt`.
pub const KNOWN_FLAGS: u8 = FVIRTKEY | FNOINVERT | FSHIFT | FCONTROL | FALT;

/// Size of one `ACCEL` record in an array.
pub const ACCEL_SIZE: usize = 6;

/// Smallest accepted entry count; Microsoft documents 1 to 32767.
pub const MIN_ENTRIES: usize = 1;
/// Largest accepted entry count.
pub const MAX_ENTRIES: usize = 32_767;

/// An accelerator table failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccelError {
    /// The byte length is not a whole number of six-byte records.
    TruncatedRecord { length: usize },
    /// The table has no entries, or more than 32767.
    InvalidCount { count: usize },
    /// A record uses a flag bit Microsoft does not define.
    UnknownFlags { flags: u8 },
}

impl fmt::Display for AccelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TruncatedRecord { length } => {
                write!(
                    f,
                    "accelerator bytes of length {length} are not whole records"
                )
            }
            Self::InvalidCount { count } => {
                write!(f, "accelerator count {count} is outside 1..=32767")
            }
            Self::UnknownFlags { flags } => {
                write!(f, "accelerator flags {flags:#04x} are reserved")
            }
        }
    }
}

impl std::error::Error for AccelError {}

/// One accelerator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Accelerator {
    pub flags: u8,
    pub key: u16,
    pub command: u16,
}

impl Accelerator {
    pub fn new(flags: u8, key: u16, command: u16) -> Self {
        Self {
            flags,
            key,
            command,
        }
    }

    pub fn is_virtual_key(&self) -> bool {
        self.flags & FVIRTKEY != 0
    }

    /// Whether the key stroke carries the exact documented modifiers.
    pub fn modifiers_match(&self, shift: bool, control: bool, alt: bool) -> bool {
        (self.flags & FSHIFT != 0) == shift
            && (self.flags & FCONTROL != 0) == control
            && (self.flags & FALT != 0) == alt
    }
}

/// One message to test against a table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcceleratorMessage {
    /// `WM_KEYDOWN`/`WM_SYSKEYDOWN`: a virtual-key code and the key state.
    VirtualKey {
        key: u16,
        shift: bool,
        control: bool,
        alt: bool,
    },
    /// `WM_CHAR`: an ANSI character code with no virtual-key state.
    Character { key: u16 },
}

/// An accelerator table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcceleratorTable {
    entries: Vec<Accelerator>,
}

impl AcceleratorTable {
    /// Read an array of `ACCEL` records from guest or resource bytes.
    pub fn parse(bytes: &[u8]) -> Result<Self, AccelError> {
        if !bytes.len().is_multiple_of(ACCEL_SIZE) {
            return Err(AccelError::TruncatedRecord {
                length: bytes.len(),
            });
        }
        let count = bytes.len() / ACCEL_SIZE;
        if !(MIN_ENTRIES..=MAX_ENTRIES).contains(&count) {
            return Err(AccelError::InvalidCount { count });
        }
        let mut entries = Vec::with_capacity(count);
        for index in 0..count {
            let start = index * ACCEL_SIZE;
            let record = &bytes[start..start + ACCEL_SIZE];
            let flags = record[0];
            if flags & !KNOWN_FLAGS != 0 {
                return Err(AccelError::UnknownFlags { flags });
            }
            entries.push(Accelerator {
                flags,
                key: u16::from_le_bytes([record[2], record[3]]),
                command: u16::from_le_bytes([record[4], record[5]]),
            });
        }
        Ok(Self { entries })
    }

    /// Build a table from records the caller already validated.
    pub fn from_entries(entries: Vec<Accelerator>) -> Result<Self, AccelError> {
        if !(MIN_ENTRIES..=MAX_ENTRIES).contains(&entries.len()) {
            return Err(AccelError::InvalidCount {
                count: entries.len(),
            });
        }
        Ok(Self { entries })
    }

    pub fn entries(&self) -> &[Accelerator] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Find the first entry that matches the message.
    ///
    /// A character message reaches only an entry without `FVIRTKEY`, and a
    /// virtual-key message only an entry with it. Modifiers must match
    /// exactly: an entry without `FSHIFT` does not fire while SHIFT is down.
    pub fn find(&self, message: AcceleratorMessage) -> Option<Accelerator> {
        self.entries.iter().copied().find(|entry| match message {
            AcceleratorMessage::VirtualKey {
                key,
                shift,
                control,
                alt,
            } => {
                entry.is_virtual_key()
                    && entry.key == key
                    && entry.modifiers_match(shift, control, alt)
            }
            AcceleratorMessage::Character { key } => !entry.is_virtual_key() && entry.key == key,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(flags: u8, key: u16, command: u16) -> [u8; ACCEL_SIZE] {
        let mut bytes = [0; ACCEL_SIZE];
        bytes[0] = flags;
        bytes[2..4].copy_from_slice(&key.to_le_bytes());
        bytes[4..6].copy_from_slice(&command.to_le_bytes());
        bytes
    }

    #[test]
    fn table_reads_six_byte_records_and_matches_modifiers() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&record(FVIRTKEY | FCONTROL, 0x53, 40001)); // Ctrl+S
        bytes.extend_from_slice(&record(0, u16::from(b'A'), 40002)); // 'A'
        let table = AcceleratorTable::parse(&bytes).unwrap();
        assert_eq!(table.len(), 2);
        assert_eq!(
            table.find(AcceleratorMessage::VirtualKey {
                key: 0x53,
                shift: false,
                control: true,
                alt: false
            }),
            Some(Accelerator::new(FVIRTKEY | FCONTROL, 0x53, 40001))
        );
        // The same key with SHIFT down does not match the CTRL-only entry.
        assert_eq!(
            table.find(AcceleratorMessage::VirtualKey {
                key: 0x53,
                shift: true,
                control: true,
                alt: false
            }),
            None
        );
        // A virtual-key message does not reach a character entry.
        assert_eq!(
            table.find(AcceleratorMessage::VirtualKey {
                key: u16::from(b'A'),
                shift: false,
                control: false,
                alt: false
            }),
            None
        );
        assert_eq!(
            table
                .find(AcceleratorMessage::Character {
                    key: u16::from(b'A')
                })
                .unwrap()
                .command,
            40002
        );
    }

    #[test]
    fn malformed_tables_are_refused() {
        assert_eq!(
            AcceleratorTable::parse(&[0; 5]),
            Err(AccelError::TruncatedRecord { length: 5 })
        );
        assert_eq!(
            AcceleratorTable::parse(&[]),
            Err(AccelError::InvalidCount { count: 0 })
        );
        let table = AcceleratorTable::parse(&record(0x40, 1, 2)).unwrap_err();
        assert_eq!(table, AccelError::UnknownFlags { flags: 0x40 });
    }
}
