// SPDX-License-Identifier: GPL-3.0-or-later

//! Pure helpers for `comdlg32.dll`: the `OPENFILENAMEW` layout, filter and
//! multi-select encoding, title and extension offsets, and the documented
//! common-dialog error values.
//!
//! The loader owns guest memory and the synthetic dialog choice. This module
//! owns the byte layout and the Win32 offset rules, so they can be checked
//! without starting a guest.

/// `sizeof(OPENFILENAMEW)` in the Microsoft x64 ABI.
pub const OPENFILENAME_SIZE_X64: usize = 152;
/// `sizeof(OPENFILENAMEA)` in the Microsoft x64 ABI. The pointer-sized fields
/// are the same; only the pointed-to text differs.
pub const OPENFILENAME_SIZE_X64_MIN: usize = 152;

pub mod ofn {
    pub const READONLY: u32 = 0x0000_0001;
    pub const OVERWRITEPROMPT: u32 = 0x0000_0002;
    pub const HIDEREADONLY: u32 = 0x0000_0004;
    pub const NOCHANGEDIR: u32 = 0x0000_0008;
    pub const SHOWHELP: u32 = 0x0000_0010;
    pub const ENABLEHOOK: u32 = 0x0000_0020;
    pub const ENABLETEMPLATE: u32 = 0x0000_0040;
    pub const NOVALIDATE: u32 = 0x0000_0100;
    pub const ALLOWMULTISELECT: u32 = 0x0000_0200;
    pub const EXTENSIONDIFFERENT: u32 = 0x0000_0400;
    pub const PATHMUSTEXIST: u32 = 0x0000_0800;
    pub const FILEMUSTEXIST: u32 = 0x0000_1000;
    pub const CREATEPROMPT: u32 = 0x0000_2000;
    pub const SHAREAWARE: u32 = 0x0000_4000;
    pub const NOREADONLYRETURN: u32 = 0x0000_8000;
    pub const NOTESTFILECREATE: u32 = 0x0001_0000;
    pub const NONETWORKBUTTON: u32 = 0x0002_0000;
    pub const NOLONGNAMES: u32 = 0x0004_0000;
    pub const EXPLORER: u32 = 0x0008_0000;
    pub const NODEREFERENCELINKS: u32 = 0x0010_0000;
    pub const LONGNAMES: u32 = 0x0020_0000;
    pub const DONTADDTORECENT: u32 = 0x0200_0000;
    pub const FORCESHOWHIDDEN: u32 = 0x1000_0000;
    pub const DEFAULTNONYMDIALOG: u32 = 0x8000_0000;
}

/// Public `CommDlgExtendedError` values from `commdlg.h`.
pub mod error {
    pub const CDERR_DIALOGFAILURE: u32 = 0xFFFF;
    pub const CDERR_STRUCTSIZE: u32 = 0x0001;
    pub const CDERR_INITIALIZATION: u32 = 0x0002;
    pub const CDERR_NOTEMPLATE: u32 = 0x0003;
    pub const CDERR_NOHINSTANCE: u32 = 0x0004;
    pub const CDERR_LOADSTRFAILURE: u32 = 0x0005;
    pub const CDERR_FINDRESFAILURE: u32 = 0x0006;
    pub const CDERR_LOADRESFAILURE: u32 = 0x0007;
    pub const CDERR_LOCKRESFAILURE: u32 = 0x0008;
    pub const CDERR_MEMALLOCFAILURE: u32 = 0x0009;
    pub const CDERR_MEMLOCKFAILURE: u32 = 0x000A;
    pub const CDERR_NOHOOK: u32 = 0x000B;
    pub const CDERR_REGISTERMSGFAIL: u32 = 0x000C;
    pub const FNERR_SUBCLASSFAILURE: u32 = 0x3001;
    pub const FNERR_INVALIDFILENAME: u32 = 0x3002;
    pub const FNERR_BUFFERTOOSMALL: u32 = 0x3003;
    pub const FRERR_BUFFERLENGTHZERO: u32 = 0x4001;
    pub const PDERR_SETUPFAILURE: u32 = 0x1001;
    pub const PDERR_PARSEFAILURE: u32 = 0x1002;
    pub const PDERR_RETDEFFAILURE: u32 = 0x1003;
}

/// The fixed part of `OPENFILENAMEW`, decoded from the 152-byte record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenFileNameRecord {
    pub struct_size: u32,
    pub hwnd_owner: u64,
    pub instance: u64,
    pub filter: u64,
    pub custom_filter: u64,
    pub max_custom_filter: u32,
    pub filter_index: u32,
    pub file: u64,
    pub max_file: u32,
    pub file_title: u64,
    pub max_file_title: u32,
    pub initial_dir: u64,
    pub title: u64,
    pub flags: u32,
    pub file_offset: u16,
    pub file_extension: u16,
    pub default_extension: u64,
    pub custom_data: u64,
    pub hook: u64,
    pub template_name: u64,
    pub reserved: u64,
    pub reserved_dword: u32,
    pub flags_ex: u32,
}

impl OpenFileNameRecord {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, u32> {
        if bytes.len() != OPENFILENAME_SIZE_X64 {
            return Err(error::CDERR_STRUCTSIZE);
        }
        let dword =
            |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"));
        let qword =
            |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().expect("eight bytes"));
        Ok(Self {
            struct_size: dword(0),
            hwnd_owner: qword(8),
            instance: qword(16),
            filter: qword(24),
            custom_filter: qword(32),
            max_custom_filter: dword(40),
            filter_index: dword(44),
            file: qword(48),
            max_file: dword(56),
            file_title: qword(64),
            max_file_title: dword(72),
            initial_dir: qword(80),
            title: qword(88),
            flags: dword(96),
            file_offset: u16::from_le_bytes(bytes[100..102].try_into().expect("two bytes")),
            file_extension: u16::from_le_bytes(bytes[102..104].try_into().expect("two bytes")),
            default_extension: qword(104),
            custom_data: qword(112),
            hook: qword(120),
            template_name: qword(128),
            reserved: qword(136),
            reserved_dword: dword(144),
            flags_ex: dword(148),
        })
    }

    /// Validate the documented in/out fields before a dialog runs.
    pub fn validate(&self) -> Result<(), u32> {
        if self.struct_size as usize != OPENFILENAME_SIZE_X64 {
            return Err(error::CDERR_STRUCTSIZE);
        }
        if self.file == 0 || self.max_file == 0 {
            return Err(error::FNERR_BUFFERTOOSMALL);
        }
        if self.flags & ofn::ENABLEHOOK != 0 && self.hook == 0 {
            return Err(error::CDERR_NOHOOK);
        }
        if self.flags & ofn::ENABLETEMPLATE != 0 && self.template_name == 0 {
            return Err(error::CDERR_NOTEMPLATE);
        }
        Ok(())
    }

    pub fn multi_select(&self) -> bool {
        self.flags & ofn::ALLOWMULTISELECT != 0
    }
}

/// One `description\0pattern\0` pair from `lpstrFilter`, without the final
/// empty pair. Both components keep their bytes as decoded text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterPair {
    pub description: String,
    pub pattern: String,
}

/// Decode a double-null-terminated filter string. A single trailing null is
/// tolerated, but a missing pair terminator is an error.
pub fn parse_filter(units: &[u16]) -> Result<Vec<FilterPair>, u32> {
    let mut strings: Vec<String> = Vec::new();
    let mut start = 0;
    loop {
        let Some(end) = units[start..].iter().position(|unit| *unit == 0) else {
            return Err(error::CDERR_LOADSTRFAILURE);
        };
        let text = String::from_utf16(&units[start..start + end])
            .map_err(|_| error::CDERR_LOADSTRFAILURE)?;
        start += end + 1;
        if text.is_empty() {
            break;
        }
        strings.push(text);
        if start > units.len() {
            return Err(error::CDERR_LOADSTRFAILURE);
        }
    }
    if !strings.len().is_multiple_of(2) {
        return Err(error::CDERR_LOADSTRFAILURE);
    }
    Ok(strings
        .chunks(2)
        .map(|pair| FilterPair {
            description: pair[0].clone(),
            pattern: pair[1].clone(),
        })
        .collect())
}

/// Choose the pattern for `nFilterIndex`, which is one-based. An index past
/// the end selects the last pair, as the common dialog does.
pub fn selected_pattern(pairs: &[FilterPair], index: u32) -> Option<&str> {
    if pairs.is_empty() {
        return None;
    }
    let position = (index.max(1) as usize - 1).min(pairs.len() - 1);
    Some(&pairs[position].pattern)
}

/// Split a Windows path into the directory prefix and the final component.
/// Both separators are recognised. The prefix includes the trailing separator.
pub fn split_path(path: &str) -> (&str, &str) {
    match path.rfind(['\\', '/']) {
        Some(at) => (&path[..=at], &path[at + 1..]),
        None => ("", path),
    }
}

/// The offset of the first character after the extension dot in the final
/// component, or `None` when the component has no extension. A leading dot
/// is not an extension. This is the documented `nFileExtension` value: for
/// `c:\dir\file.ext` it is the offset of `e`.
pub fn extension_offset(path: &str) -> Option<usize> {
    let (directory, name) = split_path(path);
    let dot = name.rfind('.')?;
    if dot == 0 {
        return None;
    }
    Some(directory.len() + dot + 1)
}

/// `GetFileTitle`'s documented answer: the final component without its
/// extension. Returns the required size in UTF-16 units, terminator included.
pub fn file_title(path: &str) -> (String, usize) {
    let (_, name) = split_path(path);
    let title = match name.rfind('.') {
        Some(dot) if dot != 0 => &name[..dot],
        _ => name,
    };
    (title.to_string(), title.encode_utf16().count() + 1)
}

/// Encode `OFN_ALLOWMULTISELECT` results. A single selection is one plain
/// null-terminated path. Several selections are the directory, a null, each
/// file name, a null, and a final null. `nFileOffset` points at the first
/// file name and `nFileExtension` at its extension; both count from the start
/// of the caller's buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultiSelect {
    pub text: Vec<u16>,
    pub file_offset: u16,
    pub file_extension: u16,
}

pub fn encode_selection(paths: &[String]) -> Result<MultiSelect, u32> {
    if paths.is_empty() {
        return Err(error::FNERR_INVALIDFILENAME);
    }
    let mut text: Vec<u16> = Vec::new();
    let (file_offset, file_extension) = if paths.len() == 1 {
        let path = &paths[0];
        let (directory, _) = split_path(path);
        let extension = extension_offset(path).unwrap_or(0);
        text.extend(path.encode_utf16());
        text.push(0);
        (directory.len() as u16, extension as u16)
    } else {
        let (directory, _) = split_path(&paths[0]);
        let directory = if directory.is_empty() {
            ".\\"
        } else {
            directory
        };
        text.extend(directory.encode_utf16());
        text.push(0);
        let first_offset = text.len();
        let first_extension = extension_offset(&paths[0]).map_or(0, |at| {
            let (dir, _) = split_path(&paths[0]);
            first_offset + at - dir.len()
        });
        for path in paths {
            let (dir, name) = split_path(path);
            if !dir.eq_ignore_ascii_case(directory) {
                return Err(error::FNERR_INVALIDFILENAME);
            }
            text.extend(name.encode_utf16());
            text.push(0);
        }
        text.push(0);
        (first_offset as u16, first_extension as u16)
    };
    Ok(MultiSelect {
        text,
        file_offset,
        file_extension,
    })
}

/// Copy a selection into a caller buffer with the documented multi-select
/// contract. A too-small buffer answers `FNERR_BUFFERTOOSMALL` without a
/// partial write.
pub fn store_selection(selection: &MultiSelect, capacity_units: u32) -> Result<&[u16], u32> {
    if u32::try_from(selection.text.len()).map_or(true, |needed| needed > capacity_units) {
        return Err(error::FNERR_BUFFERTOOSMALL);
    }
    Ok(&selection.text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    #[test]
    fn decodes_the_documented_152_byte_layout() {
        let mut bytes = [0u8; OPENFILENAME_SIZE_X64];
        bytes[0..4].copy_from_slice(&152u32.to_le_bytes());
        bytes[8..16].copy_from_slice(&0x1234u64.to_le_bytes());
        bytes[96..100].copy_from_slice(&ofn::EXPLORER.to_le_bytes());
        let record = OpenFileNameRecord::from_bytes(&bytes).unwrap();
        assert_eq!(record.struct_size, 152);
        assert_eq!(record.hwnd_owner, 0x1234);
        assert_eq!(record.flags, ofn::EXPLORER);
        assert_eq!(record.validate(), Err(error::FNERR_BUFFERTOOSMALL));
        bytes[48..56].copy_from_slice(&0x1000u64.to_le_bytes());
        bytes[56..60].copy_from_slice(&260u32.to_le_bytes());
        let record = OpenFileNameRecord::from_bytes(&bytes).unwrap();
        assert_eq!(record.validate(), Ok(()));
        assert_eq!(
            OpenFileNameRecord::from_bytes(&bytes[..151]),
            Err(error::CDERR_STRUCTSIZE)
        );
    }

    #[test]
    fn filter_pairs_and_selection_are_multi_null() {
        let units: Vec<u16> = ["Text", "*.txt", "All", "*.*", "", ""]
            .iter()
            .flat_map(|text| wide(text))
            .collect();
        let pairs = parse_filter(&units).unwrap();
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs[0].pattern, "*.txt");
        assert_eq!(selected_pattern(&pairs, 0), Some("*.txt"));
        assert_eq!(selected_pattern(&pairs, 2), Some("*.*"));
        assert_eq!(selected_pattern(&pairs, 9), Some("*.*"));
        assert!(parse_filter(&wide("Text")).is_err());
    }

    #[test]
    fn title_and_extension_offsets_ignore_directories() {
        assert_eq!(split_path("C:\\dir\\file.txt"), ("C:\\dir\\", "file.txt"));
        assert_eq!(split_path("file.txt"), ("", "file.txt"));
        assert_eq!(extension_offset("C:\\dir\\file.txt"), Some(12));
        assert_eq!(extension_offset("C:\\dir.with.dot\\file"), None);
        assert_eq!(extension_offset("C:\\dir\\.hidden"), None);
        assert_eq!(file_title("C:\\dir.with.dot\\file.txt"), ("file".into(), 5));
    }

    #[test]
    fn multi_select_encoding_places_offsets_and_terminators() {
        let selection =
            encode_selection(&["C:\\dir\\a.txt".into(), "C:\\dir\\b.txt".into()]).unwrap();
        let text: String = selection.text[..selection.text.len() - 2]
            .iter()
            .map(|unit| {
                if *unit == 0 {
                    '\n'
                } else {
                    char::from(*unit as u8)
                }
            })
            .collect();
        assert_eq!(text, "C:\\dir\\\na.txt\nb.txt");
        assert_eq!(selection.file_offset, 8);
        assert_eq!(selection.file_extension, 10);
        let single = encode_selection(&["C:\\dir\\a.txt".into()]).unwrap();
        assert_eq!(single.file_offset, 7);
        assert_eq!(single.file_extension, 9);
        assert_eq!(
            store_selection(&single, (single.text.len() - 1) as u32),
            Err(error::FNERR_BUFFERTOOSMALL)
        );
        assert!(store_selection(&single, single.text.len() as u32).is_ok());
        assert!(encode_selection(&[]).is_err());
        assert!(encode_selection(&["C:\\a\\x".into(), "D:\\a\\y".into()]).is_err());
    }
}
