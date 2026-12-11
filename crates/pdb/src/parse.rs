// SPDX-License-Identifier: GPL-3.0-or-later

//! The structured views over the PDB, DBI and module streams.

use crate::Error;
use crate::msf::Msf;
use crate::symbols::{self, Symbol};
use std::collections::BTreeMap;

/// The most symbols one module may declare.
pub const MAX_SYMBOLS: usize = 1_000_000;
/// The most line entries one module may declare.
pub const MAX_LINES: usize = 4_000_000;

pub(crate) fn u16le(bytes: &[u8], at: usize) -> Result<u16, Error> {
    bytes
        .get(at..at + 2)
        .map(|slice| u16::from_le_bytes(slice.try_into().expect("two bytes")))
        .ok_or(Error::Truncated)
}

pub(crate) fn u32le(bytes: &[u8], at: usize) -> Result<u32, Error> {
    bytes
        .get(at..at + 4)
        .map(|slice| u32::from_le_bytes(slice.try_into().expect("four bytes")))
        .ok_or(Error::Truncated)
}

pub(crate) fn cstring(bytes: &[u8], at: usize) -> Result<(String, usize), Error> {
    let rest = bytes.get(at..).ok_or(Error::Truncated)?;
    let end = rest
        .iter()
        .position(|byte| *byte == 0)
        .ok_or(Error::Truncated)?;
    let text = std::str::from_utf8(&rest[..end]).map_err(|_| Error::Invalid("invalid utf-8"))?;
    Ok((text.to_owned(), end + 1))
}

/// One contiguous section's contribution to the image, in image RVAs. The
/// section numbers are the one-based indexes of the public PE format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectionRange {
    /// The one-based section number.
    pub section: u16,
    /// The first image RVA of the section.
    pub rva_start: u32,
    /// The end image RVA of the section, exclusive.
    pub rva_end: u32,
}

/// One source file's line table of one module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileLines {
    /// The source file name, resolved through the names table.
    pub file: String,
    /// The entries sorted by offset within the section.
    pub entries: Vec<LineEntry>,
}

/// One machine-code extent produced by one source line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineEntry {
    /// The one-based section number.
    pub section: u16,
    /// The byte offset within the section.
    pub offset: u32,
    /// The byte count the line covers.
    pub length: u32,
    /// The one-based source line number.
    pub line: u32,
    /// The one-based source column, when the table carries columns.
    pub column: Option<u32>,
}

/// One object module of the DBI stream with everything resolved.
#[derive(Clone, Debug, Default)]
pub struct DbiModule {
    /// The module name, typically the object file.
    pub name: String,
    /// The object file path of the module.
    pub object: String,
    /// The public and private symbols of the module, sorted by address.
    pub symbols: Vec<Symbol>,
    /// The per-file line tables of the module.
    pub files: Vec<FileLines>,
}

/// A parsed PDB file with its streams resolved.
pub struct Pdb {
    guid: [u8; 16],
    age: u32,
    signature: u32,
    /// The one-based section table of the image, from the section header
    /// stream when present.
    sections: Vec<SectionRange>,
    modules: Vec<DbiModule>,
}

impl Pdb {
    /// Parses one whole file. The input is copied stream by stream, so the
    /// caller may drop it afterwards.
    pub fn parse(file: &[u8]) -> Result<Pdb, Error> {
        let msf = Msf::parse(file)?;
        if msf.stream_count() < 4 {
            return Err(Error::Invalid("the fixed streams are missing"));
        }
        let pdb_stream = msf
            .stream(file, 1)?
            .ok_or(Error::Invalid("the PDB stream is absent"))?;
        let dbi_stream = msf
            .stream(file, 3)?
            .ok_or(Error::Invalid("the DBI stream is absent"))?;

        // The PDB stream: version, signature, age, guid, then the named
        // stream map whose string table names the checksum entries.
        if pdb_stream.len() < 28 {
            return Err(Error::Truncated);
        }
        let signature = u32le(&pdb_stream, 4)?;
        let age = u32le(&pdb_stream, 8)?;
        let guid: [u8; 16] = pdb_stream[12..28].try_into().expect("in range");
        let names = parse_names(&pdb_stream[28..])?;

        parse_dbi(&dbi_stream, &msf, file, &names, guid, age, signature)
    }

    /// The RSDS-compatible GUID of the file.
    pub fn guid(&self) -> [u8; 16] {
        self.guid
    }

    /// The age of the file.
    pub fn age(&self) -> u32 {
        self.age
    }

    /// The signature of the file.
    pub fn signature(&self) -> u32 {
        self.signature
    }

    /// The one-based section table of the image.
    pub fn sections(&self) -> &[SectionRange] {
        &self.sections
    }

    /// The object modules with symbols and lines.
    pub fn modules(&self) -> &[DbiModule] {
        &self.modules
    }

    /// Converts one `(section, offset)` pair into an image RVA through the
    /// section table. Section zero is invalid in the public format.
    pub fn rva_of(&self, section: u16, offset: u32) -> Option<u32> {
        let range = self
            .sections
            .iter()
            .find(|range| range.section == section)?;
        let rva = range.rva_start.checked_add(offset)?;
        (rva < range.rva_end).then_some(rva)
    }

    /// Resolves the innermost source position of one image RVA, scanning
    /// every module's line tables.
    pub fn lookup_line(&self, rva: u32) -> Option<(&str, u32, Option<u32>)> {
        let mut best: Option<(&str, u32, Option<u32>, u32)> = None;
        for module in &self.modules {
            for file in &module.files {
                for entry in &file.entries {
                    let start = self.rva_of(entry.section, entry.offset)?;
                    let end = start.checked_add(entry.length)?;
                    if rva < start || rva >= end {
                        continue;
                    }
                    let span = entry.length;
                    if best.is_none_or(|(.., previous)| span < previous) {
                        best = Some((file.file.as_str(), entry.line, entry.column, span));
                    }
                }
            }
        }
        best.map(|(file, line, column, _)| (file, line, column))
    }
}

/// The named-stream table of the PDB stream: a length-prefixed string buffer
/// then the hash header with its present/deleted bitsets and the entries.
/// Only the string buffer matters for the checksum file names, so the hash
/// structure is validated but not indexed.
fn parse_names(bytes: &[u8]) -> Result<Vec<u8>, Error> {
    let buffer_bytes = u32le(bytes, 0)? as usize;
    if buffer_bytes > bytes.len().saturating_sub(4) {
        return Err(Error::Truncated);
    }
    let buffer = bytes[4..4 + buffer_bytes].to_vec();
    let mut cursor = 4 + buffer_bytes;
    // Hash header: entry count, capacity, then the present and deleted bit
    // vectors measured in 32-bit words, then the entries themselves.
    let entries = u32le(bytes, cursor)? as usize;
    cursor += 4;
    let capacity = u32le(bytes, cursor)? as usize;
    cursor += 4;
    if entries > capacity || entries > 65_536 {
        return Err(Error::Invalid("unreasonable named-stream table"));
    }
    let present_words = u32le(bytes, cursor)? as usize;
    cursor += 4 + present_words * 4;
    let deleted_words = u32le(bytes, cursor)?;
    cursor += 4 + deleted_words as usize * 4;
    if bytes.len() < cursor + entries * 8 {
        return Err(Error::Truncated);
    }
    Ok(buffer)
}

/// Resolves one string-table offset into a name.
pub(crate) fn names_lookup(buffer: &[u8], offset: u32) -> Result<String, Error> {
    let (name, _) = cstring(buffer, offset as usize)?;
    Ok(name)
}

#[allow(clippy::too_many_arguments)]
fn parse_dbi(
    dbi: &[u8],
    msf: &Msf,
    file: &[u8],
    names: &[u8],
    guid: [u8; 16],
    age: u32,
    signature: u32,
) -> Result<Pdb, Error> {
    if dbi.len() < 64 {
        return Err(Error::Truncated);
    }
    let version_signature = u32le(dbi, 0)? as i32;
    if version_signature != -1 {
        return Err(Error::Invalid("unknown DBI version signature"));
    }
    let mod_info_size = u32le(dbi, 24)? as usize;
    let section_contribution_size = u32le(dbi, 28)? as usize;
    let section_map_size = u32le(dbi, 32)? as usize;
    let source_info_size = u32le(dbi, 36)? as usize;
    let type_server_size = u32le(dbi, 40)? as usize;
    let optional_dbg_size = u32le(dbi, 48)? as usize;
    let ec_size = u32le(dbi, 52)? as usize;
    let total = 64usize
        .checked_add(mod_info_size)
        .and_then(|v| v.checked_add(section_contribution_size))
        .and_then(|v| v.checked_add(section_map_size))
        .and_then(|v| v.checked_add(source_info_size))
        .and_then(|v| v.checked_add(type_server_size))
        .and_then(|v| v.checked_add(optional_dbg_size))
        .and_then(|v| v.checked_add(ec_size))
        .ok_or(Error::Invalid("unreasonable DBI size"))?;
    if total > dbi.len() {
        return Err(Error::Truncated);
    }
    let mod_info = &dbi[64..64 + mod_info_size];
    let optional_dbg_at = 64
        + mod_info_size
        + section_contribution_size
        + section_map_size
        + source_info_size
        + type_server_size;
    let optional_dbg = &dbi[optional_dbg_at..optional_dbg_at + optional_dbg_size];

    // The section header stream converts section numbers into RVAs.
    let mut sections = Vec::new();
    if optional_dbg.len() >= 12 {
        let section_stream = u16le(optional_dbg, 10)?;
        if section_stream != u16::MAX
            && let Some(stream) = msf.stream(file, u32::from(section_stream))?
        {
            for chunk in stream.as_chunks::<40>().0 {
                let number = sections.len() as u16 + 1;
                let virtual_size = u32::from_le_bytes(chunk[8..12].try_into().expect("in range"));
                let rva = u32::from_le_bytes(chunk[12..16].try_into().expect("in range"));
                let raw_size = u32::from_le_bytes(chunk[16..20].try_into().expect("in range"));
                let span = virtual_size.max(raw_size);
                sections.push(SectionRange {
                    section: number,
                    rva_start: rva,
                    rva_end: rva.saturating_add(span),
                });
            }
        }
    }

    // The module list: fixed part of 64 bytes then two cstrings 4-aligned.
    let mut modules = Vec::new();
    let mut cursor = 0usize;
    while cursor + 64 <= mod_info.len() && modules.len() < 65_536 {
        let entry = &mod_info[cursor..];
        let sym_stream = u16le(entry, 34)?;
        let sym_bytes = u32le(entry, 36)? as usize;
        let c11_bytes = u32le(entry, 40)? as usize;
        let c13_bytes = u32le(entry, 44)? as usize;
        let (name, used) = cstring(mod_info, cursor + 64)?;
        let after_name = cursor + 64 + used;
        let (object, object_used) = cstring(mod_info, after_name)?;
        let end_unaligned = after_name + object_used;
        let entry_len = end_unaligned.next_multiple_of(4) - cursor;
        if entry_len == 0 {
            return Err(Error::Invalid("module entry cycle"));
        }
        modules.push((name, object, sym_stream, sym_bytes, c11_bytes, c13_bytes));
        cursor += entry_len;
    }

    let mut resolved = Vec::with_capacity(modules.len());
    for (name, object, sym_stream, sym_bytes, c11_bytes, c13_bytes) in modules {
        let mut module = DbiModule {
            name,
            object,
            symbols: Vec::new(),
            files: Vec::new(),
        };
        if sym_stream != u16::MAX
            && let Some(stream) = msf.stream(file, u32::from(sym_stream))?
        {
            parse_module_stream(&stream, sym_bytes, c11_bytes, c13_bytes, names, &mut module)?;
        }
        module
            .symbols
            .sort_by_key(|symbol| (symbol.section, symbol.offset));
        resolved.push(module);
    }

    Ok(Pdb {
        guid,
        age,
        signature,
        sections,
        modules: resolved,
    })
}

/// One module stream: a four byte signature, the symbol records, then the
/// C13 subsection blocks carrying the line tables.
fn parse_module_stream(
    stream: &[u8],
    sym_bytes: usize,
    _c11_bytes: usize,
    c13_bytes: usize,
    names: &[u8],
    module: &mut DbiModule,
) -> Result<(), Error> {
    if stream.len() < 4 || u32le(stream, 0)? != 4 {
        return Err(Error::Invalid("module stream is not C13 signed"));
    }
    let sym_end = 4usize.checked_add(sym_bytes).ok_or(Error::Truncated)?;
    if sym_end > stream.len() {
        return Err(Error::Truncated);
    }
    module.symbols = symbols::parse_symbols(&stream[4..sym_end])?;
    let c13_end = sym_end.checked_add(c13_bytes).ok_or(Error::Truncated)?;
    if c13_end > stream.len() {
        return Err(Error::Truncated);
    }
    parse_c13(&stream[sym_end..c13_end], names, module)
}

/// DEBUG_S_LINES and DEBUG_S_FILECHKSMS of the public documentation.
const DEBUG_S_LINES: u32 = 0xf2;
const DEBUG_S_FILECHKSMS: u32 = 0xf4;

fn parse_c13(bytes: &[u8], names: &[u8], module: &mut DbiModule) -> Result<(), Error> {
    // First pass: the checksum entries, since the line blocks reference
    // them by byte offset into the checksum subsection payload.
    let mut checksum_names: BTreeMap<u32, String> = BTreeMap::new();
    let mut cursor = 0usize;
    while cursor + 8 <= bytes.len() {
        let kind = u32le(bytes, cursor)?;
        let length = u32le(bytes, cursor + 4)? as usize;
        if length > bytes.len() || cursor + 8 + length > bytes.len() {
            return Err(Error::Truncated);
        }
        if kind == DEBUG_S_FILECHKSMS {
            let payload = &bytes[cursor + 8..cursor + 8 + length];
            let mut at = 0usize;
            while at + 8 <= payload.len() {
                let name_offset = u32le(payload, at)?;
                let checksum_size = payload[at + 4] as usize;
                let entry_len = (8 + checksum_size).next_multiple_of(4);
                if at + entry_len > payload.len() {
                    break;
                }
                if let Ok(name) = names_lookup(names, name_offset) {
                    checksum_names.insert(at as u32, name);
                }
                at += entry_len;
            }
        }
        cursor += (8 + length).next_multiple_of(4);
    }

    // Second pass: the line tables.
    cursor = 0;
    while cursor + 8 <= bytes.len() {
        let kind = u32le(bytes, cursor)?;
        let length = u32le(bytes, cursor + 4)? as usize;
        if cursor + 8 + length > bytes.len() {
            return Err(Error::Truncated);
        }
        if kind == DEBUG_S_LINES {
            parse_lines(
                &bytes[cursor + 8..cursor + 8 + length],
                &checksum_names,
                module,
            )?;
        }
        cursor += (8 + length).next_multiple_of(4);
    }
    Ok(())
}

fn parse_lines(
    payload: &[u8],
    checksum_names: &BTreeMap<u32, String>,
    module: &mut DbiModule,
) -> Result<(), Error> {
    if payload.len() < 12 {
        return Err(Error::Truncated);
    }
    let section_base_offset = u32le(payload, 0)?;
    let section = u16le(payload, 4)?;
    let flags = u16le(payload, 6)?;
    let has_columns = flags & 1 != 0;
    let mut cursor = 12usize;
    let mut totals: usize = 0;
    while cursor + 12 <= payload.len() {
        let checksum_offset = u32le(payload, cursor)?;
        let line_count = u32le(payload, cursor + 4)? as usize;
        let block_size = u32le(payload, cursor + 8)? as usize;
        if block_size < 12 || cursor + block_size > payload.len() {
            return Err(Error::Truncated);
        }
        totals = totals.saturating_add(line_count);
        if totals > MAX_LINES {
            return Err(Error::Invalid("unreasonable line count"));
        }
        let file = checksum_names
            .get(&checksum_offset)
            .cloned()
            .unwrap_or_default();
        let entry_size = if has_columns { 12 } else { 8 };
        let mut lines = Vec::with_capacity(line_count);
        let mut at = cursor + 12;
        for index in 0..line_count {
            if at + entry_size > cursor + block_size || index >= line_count {
                break;
            }
            let offset = u32le(payload, at)?;
            let packed = u32le(payload, at + 4)?;
            let line = packed & 0x00ff_ffff;
            let column = if has_columns {
                Some(u32::from(u16le(payload, at + 8)?))
            } else {
                None
            };
            let end_offset = if index + 1 < line_count {
                u32le(payload, at + entry_size)?
            } else {
                // The last line of a file block runs to the end of the code
                // contribution; the entry offsets are relative to the block
                // base of the subsection header.
                u32le(payload, 8)?
            };
            lines.push(LineEntry {
                section,
                offset: section_base_offset + offset,
                length: end_offset.saturating_sub(offset),
                line,
                column,
            });
            at += entry_size;
        }
        if !lines.is_empty() {
            module.files.push(FileLines {
                file,
                entries: lines,
            });
        }
        cursor += block_size;
    }
    Ok(())
}
