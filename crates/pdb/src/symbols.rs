// SPDX-License-Identifier: GPL-3.0-or-later

//! CodeView symbol records: the public procedure, local procedure, public
//! symbol and data records of the documented format.

use crate::Error;
use crate::parse::{MAX_SYMBOLS, cstring, u16le, u32le};

/// The documented record kinds this parser resolves.
pub const S_LDATA32: u16 = 0x110c;
pub const S_GDATA32: u16 = 0x110d;
pub const S_PUB32: u16 = 0x110e;
pub const S_LPROC32: u16 = 0x110f;
pub const S_GPROC32: u16 = 0x1110;

/// The kind of one resolved symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolKind {
    /// S_PUB32: a public symbol.
    Public,
    /// S_GPROC32: a global procedure.
    GlobalProcedure,
    /// S_LPROC32: a local procedure.
    LocalProcedure,
    /// S_GDATA32: global data.
    GlobalData,
    /// S_LDATA32: local data.
    LocalData,
}

/// One resolved symbol in `(section, offset)` form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    /// The record kind.
    pub kind: SymbolKind,
    /// The symbol name.
    pub name: String,
    /// The one-based section number.
    pub section: u16,
    /// The byte offset within the section.
    pub offset: u32,
    /// The byte count of a procedure, zero for data and publics.
    pub length: u32,
}

/// Parses the concatenated records of one symbol record stream. Unknown
/// record kinds are skipped by length; malformed tails end parsing without
/// error so one damaged record cannot hide the rest.
pub(crate) fn parse_symbols(bytes: &[u8]) -> Result<Vec<Symbol>, Error> {
    let mut symbols = Vec::new();
    let mut cursor = 0usize;
    while cursor + 4 <= bytes.len() {
        let length = u16le(bytes, cursor)? as usize;
        if length < 2 || cursor + 2 + length > bytes.len() {
            break;
        }
        let kind = u16le(bytes, cursor + 2)?;
        let payload = &bytes[cursor + 4..cursor + 2 + length];
        if symbols.len() >= MAX_SYMBOLS {
            return Err(Error::Invalid("unreasonable symbol count"));
        }
        match kind {
            S_PUB32 => {
                // u32 flags, i32 offset, u16 segment, then the name.
                if payload.len() >= 9 {
                    let offset = u32le(payload, 4)?;
                    let section = u16le(payload, 8)?;
                    if let Ok((name, _)) = cstring(payload, 10) {
                        push(&mut symbols, SymbolKind::Public, name, section, offset, 0);
                    }
                }
            }
            S_GPROC32 | S_LPROC32 => {
                // parent, end, next, len, dbg_start, dbg_end (6 u32), then
                // u32 type, i32 offset, u16 segment, u8 flags, then name.
                if payload.len() >= 36 {
                    let code_len = u32le(payload, 12)?;
                    let offset = u32le(payload, 28)?;
                    let section = u16le(payload, 32)?;
                    if let Ok((name, _)) = cstring(payload, 35) {
                        let kind = if kind == S_GPROC32 {
                            SymbolKind::GlobalProcedure
                        } else {
                            SymbolKind::LocalProcedure
                        };
                        push(&mut symbols, kind, name, section, offset, code_len);
                    }
                }
            }
            S_GDATA32 | S_LDATA32 => {
                // u32 type, i32 offset, u16 segment, then the name.
                if payload.len() >= 11 {
                    let offset = u32le(payload, 4)?;
                    let section = u16le(payload, 8)?;
                    if let Ok((name, _)) = cstring(payload, 10) {
                        let kind = if kind == S_GDATA32 {
                            SymbolKind::GlobalData
                        } else {
                            SymbolKind::LocalData
                        };
                        push(&mut symbols, kind, name, section, offset, 0);
                    }
                }
            }
            _ => {}
        }
        cursor += 2 + length;
    }
    Ok(symbols)
}

fn push(
    symbols: &mut Vec<Symbol>,
    kind: SymbolKind,
    name: String,
    section: u16,
    offset: u32,
    length: u32,
) {
    if section != 0 && !name.is_empty() {
        symbols.push(Symbol {
            kind,
            name,
            section,
            offset,
            length,
        });
    }
}
