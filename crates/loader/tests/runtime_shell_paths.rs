// SPDX-License-Identifier: GPL-3.0-or-later

//! Synthetic guest calls for the shell path surface.
//!
//! The expectations follow the public Microsoft Learn contracts for
//! `shlwapi.dll`, `kernelbase.dll` (`PathCch`) and `shell32.dll`; the folder
//! table is the public `KNOWNFOLDERID` set. Every path lives in the synthetic
//! `C:` drive, so the tests cannot touch a host directory.

mod support;

use support::{Guest, SCRATCH};

const SHLWAPI: &str = "shlwapi.dll";
const KERNEL32: &str = "kernel32.dll";
const SHELL32: &str = "shell32.dll";
const COMBASE: &str = "combase.dll";

/// String inputs.
const A: u64 = SCRATCH;
const B: u64 = SCRATCH + 0x100;
/// A small out pointer slot.
const C: u64 = SCRATCH + 0x200;
/// A wide output buffer: 512 UTF-16 units.
const OUT: u64 = SCRATCH + 0x400;
/// A long input for the `PathCch` limit cases.
const LONG: u64 = SCRATCH + 0x800;

const E_INVALIDARG: u32 = 0x8007_0057;
const E_POINTER: u32 = 0x8000_4003;
const PATHCCH_E_FILENAME_TOO_LONG: u32 = 0x8007_00CE;
const S_FALSE: i32 = 1;

/// `STIF_SUPPORT_HEX`.
const STIF_SUPPORT_HEX: u32 = 1;
/// `PATHCCH_ALLOW_LONG_PATHS`.
const PATHCCH_ALLOW_LONG_PATHS: u32 = 1;
/// `PATHCCH_DO_NOT_NORMALIZE_SEGMENTS`.
const PATHCCH_DO_NOT_NORMALIZE_SEGMENTS: u32 = 8;
/// `PATHCCH_ENSURE_IS_EXTENDED_LENGTH_PATH`.
const PATHCCH_ENSURE_IS_EXTENDED_LENGTH_PATH: u32 = 0x10;
/// `PATHCCH_ENSURE_TRAILING_SLASH`.
const PATHCCH_ENSURE_TRAILING_SLASH: u32 = 0x20;
/// `KF_FLAG_CREATE`.
const KF_FLAG_CREATE: u32 = 0x0000_8000;
/// `KF_FLAG_INIT`.
const KF_FLAG_INIT: u32 = 0x0000_0400;
/// `CSIDL_FLAG_CREATE`.
const CSIDL_FLAG_CREATE: u32 = 0x0000_8000;

fn write_wide(guest: &mut Guest, at: u64, text: &str) {
    for (index, unit) in text.encode_utf16().enumerate() {
        guest.memory.write_u16(at + 2 * index as u64, unit).unwrap();
    }
    guest
        .memory
        .write_u16(at + 2 * text.encode_utf16().count() as u64, 0)
        .unwrap();
}

fn read_wide(guest: &Guest, at: u64) -> String {
    let mut units = Vec::new();
    for index in 0..512u64 {
        let unit = guest.u16_at(at + 2 * index);
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    String::from_utf16(&units).unwrap()
}

fn write_ansi(guest: &mut Guest, at: u64, text: &str) {
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(0);
    guest.memory.write_bytes(at, &bytes).unwrap();
}

fn read_ansi(guest: &Guest, at: u64) -> String {
    let mut bytes = Vec::new();
    for index in 0..512u64 {
        let byte = guest.memory.read_u8(at + index).unwrap();
        if byte == 0 {
            break;
        }
        bytes.push(byte);
    }
    String::from_utf8(bytes).unwrap()
}

fn write_pointer(guest: &mut Guest, at: u64, value: u64) {
    guest.memory.write_bytes(at, &value.to_le_bytes()).unwrap();
}

fn read_pointer(guest: &Guest, at: u64) -> u64 {
    let mut bytes = [0u8; 8];
    guest.memory.read_bytes(at, &mut bytes).unwrap();
    u64::from_le_bytes(bytes)
}

fn write_guid(guest: &mut Guest, at: u64, guid: [u8; 16]) {
    guest.memory.write_bytes(at, &guid).unwrap();
}

const COMBINE_IMPORTS: &[(&str, &str)] = &[
    (SHLWAPI, "PathCombineW"),
    (SHLWAPI, "PathCombineA"),
    (SHLWAPI, "PathAppendW"),
    (SHLWAPI, "PathCanonicalizeW"),
    (SHLWAPI, "PathCanonicalizeA"),
    (KERNEL32, "GetLastError"),
];

#[test]
fn path_combine_append_and_canonicalize_follow_documented_examples() {
    let mut guest = Guest::new(COMBINE_IMPORTS, &[]);
    // An ordinary join puts one separator between the two parts.
    write_wide(&mut guest, A, "c:\\games");
    write_wide(&mut guest, B, "save.dat");
    assert_eq!(guest.call("PathCombineW", &[OUT, A, B]), OUT);
    assert_eq!(read_wide(&guest, OUT), "c:\\games\\save.dat");
    // A fully qualified second part replaces the base.
    write_wide(&mut guest, B, "d:\\other.dat");
    assert_eq!(guest.call("PathCombineW", &[OUT, A, B]), OUT);
    assert_eq!(read_wide(&guest, OUT), "d:\\other.dat");
    // A null directory leaves the name alone.
    write_wide(&mut guest, B, "relative\\name");
    assert_eq!(guest.call("PathCombineW", &[OUT, 0, B]), OUT);
    assert_eq!(read_wide(&guest, OUT), "relative\\name");
    // A leading separator keeps only the base's root.
    write_wide(&mut guest, B, "\\rooted.dat");
    assert_eq!(guest.call("PathCombineW", &[OUT, A, B]), OUT);
    assert_eq!(read_wide(&guest, OUT), "c:\\rooted.dat");
    // Two null inputs are the documented ERROR_INVALID_PARAMETER failure.
    assert_eq!(guest.call("PathCombineW", &[OUT, 0, 0]), 0);
    assert_eq!(guest.call("GetLastError", &[]), 87);
    // A file name that cannot fit in MAX_PATH is the documented
    // ERROR_FILENAME_EXCED_RANGE failure.
    write_wide(&mut guest, A, "c:\\");
    for index in 0..299u64 {
        guest
            .memory
            .write_u16(B + index * 2, u16::from(b'a'))
            .unwrap();
    }
    guest.memory.write_u16(B + 299 * 2, 0).unwrap();
    assert_eq!(guest.call("PathCombineW", &[OUT, A, B]), 0);
    assert_eq!(guest.call("GetLastError", &[]), 206);
    // Append grows the in/out path.
    write_wide(&mut guest, A, "c:\\games");
    write_wide(&mut guest, B, "save.dat");
    assert_eq!(guest.call("PathAppendW", &[A, B]), 1);
    assert_eq!(read_wide(&guest, A), "c:\\games\\save.dat");
    // The leading `.` and `..` elements of the in/out path are stripped.
    write_wide(&mut guest, A, "..\\..\\games");
    write_wide(&mut guest, B, "slot1.sav");
    assert_eq!(guest.call("PathAppendW", &[A, B]), 1);
    assert_eq!(read_wide(&guest, A), "games\\slot1.sav");
    // Canonicalize removes the `.` and `..` elements inside the root.
    write_wide(&mut guest, A, "c:\\a\\.\\b\\..\\c.txt");
    assert_eq!(guest.call("PathCanonicalizeW", &[OUT, A]), 1);
    assert_eq!(read_wide(&guest, OUT), "c:\\a\\c.txt");
    // `..` above a root stops at the root.
    write_wide(&mut guest, A, "c:\\..\\..\\x");
    assert_eq!(guest.call("PathCanonicalizeW", &[OUT, A]), 1);
    assert_eq!(read_wide(&guest, OUT), "c:\\x");
    // The narrow form follows the same rules.
    write_ansi(&mut guest, A, "c:\\a\\..\\b");
    assert_eq!(guest.call("PathCanonicalizeA", &[OUT, A]), 1);
    assert_eq!(read_ansi(&guest, OUT), "c:\\b");
}

const TRIM_IMPORTS: &[(&str, &str)] = &[
    (SHLWAPI, "PathAddBackslashW"),
    (SHLWAPI, "PathRemoveBackslashW"),
    (SHLWAPI, "PathRemoveFileSpecW"),
    (SHLWAPI, "PathStripPathW"),
    (SHLWAPI, "PathRemoveExtensionW"),
    (SHLWAPI, "PathFindFileNameW"),
    (SHLWAPI, "PathFindExtensionW"),
    (SHLWAPI, "PathRenameExtensionW"),
    (SHLWAPI, "PathIsRelativeW"),
    (SHLWAPI, "PathIsRootW"),
];

#[test]
fn path_trim_helpers_match_documented_examples() {
    let mut guest = Guest::new(TRIM_IMPORTS, &[]);
    // AddBackslash appends one separator and answers the terminating null.
    write_wide(&mut guest, A, "c:\\games");
    assert_eq!(guest.call("PathAddBackslashW", &[A]), A + 2 * 9);
    assert_eq!(read_wide(&guest, A), "c:\\games\\");
    // RemoveBackslash removes it again.
    write_wide(&mut guest, A, "c:\\games\\");
    assert_eq!(guest.call("PathRemoveBackslashW", &[A]), A + 2 * 8);
    assert_eq!(read_wide(&guest, A), "c:\\games");
    // A whole-volume root keeps its separator.
    write_wide(&mut guest, A, "c:\\");
    guest.call("PathRemoveBackslashW", &[A]);
    assert_eq!(read_wide(&guest, A), "c:\\");
    // RemoveFileSpec strips the file name and its separator.
    write_wide(&mut guest, A, "c:\\games\\save.dat");
    assert_eq!(guest.call("PathRemoveFileSpecW", &[A]), 1);
    assert_eq!(read_wide(&guest, A), "c:\\games");
    // A root is left alone and answers FALSE.
    write_wide(&mut guest, A, "c:\\");
    assert_eq!(guest.call("PathRemoveFileSpecW", &[A]), 0);
    assert_eq!(read_wide(&guest, A), "c:\\");
    // StripPath keeps the file name only.
    write_wide(&mut guest, A, "c:\\games\\save.dat");
    guest.call("PathStripPathW", &[A]);
    assert_eq!(read_wide(&guest, A), "save.dat");
    // RemoveExtension removes the last dot and everything after it.
    write_wide(&mut guest, A, "save.dat");
    guest.call("PathRemoveExtensionW", &[A]);
    assert_eq!(read_wide(&guest, A), "save");
    // FindFileName answers a pointer inside the path.
    write_wide(&mut guest, A, "c:\\games\\save.dat");
    assert_eq!(guest.call("PathFindFileNameW", &[A]), A + 2 * 9);
    // FindExtension answers the dot, or the terminating null without one.
    write_wide(&mut guest, A, "save.dat");
    assert_eq!(guest.call("PathFindExtensionW", &[A]), A + 2 * 4);
    write_wide(&mut guest, A, "noext");
    assert_eq!(guest.call("PathFindExtensionW", &[A]), A + 2 * 5);
    // RenameExtension replaces the extension.
    write_wide(&mut guest, A, "save.dat");
    write_wide(&mut guest, B, ".sav");
    assert_eq!(guest.call("PathRenameExtensionW", &[A, B]), 1);
    assert_eq!(read_wide(&guest, A), "save.sav");
    write_wide(&mut guest, A, "save");
    assert_eq!(guest.call("PathRenameExtensionW", &[A, B]), 1);
    assert_eq!(read_wide(&guest, A), "save.sav");
    // IsRelative follows the drive and leading-separator rule.
    write_wide(&mut guest, A, "c:\\x");
    assert_eq!(guest.call("PathIsRelativeW", &[A]), 0);
    write_wide(&mut guest, A, "x\\y");
    assert_eq!(guest.call("PathIsRelativeW", &[A]), 1);
    write_wide(&mut guest, A, "\\x");
    assert_eq!(guest.call("PathIsRelativeW", &[A]), 0);
    // IsRoot accepts the legacy roots.
    write_wide(&mut guest, A, "c:\\");
    assert_eq!(guest.call("PathIsRootW", &[A]), 1);
    write_wide(&mut guest, A, "c:");
    assert_eq!(guest.call("PathIsRootW", &[A]), 1);
    write_wide(&mut guest, A, "c:\\x");
    assert_eq!(guest.call("PathIsRootW", &[A]), 0);
}

const EXISTS_IMPORTS: &[(&str, &str)] = &[
    (SHLWAPI, "PathFileExistsW"),
    (SHLWAPI, "PathFileExistsA"),
    (SHLWAPI, "PathIsDirectoryW"),
    (SHELL32, "SHCreateDirectoryExW"),
    (KERNEL32, "CreateFileW"),
    (KERNEL32, "CloseHandle"),
    (KERNEL32, "GetLastError"),
];

#[test]
fn path_existence_answers_from_the_synthetic_drives() {
    let mut guest = Guest::new(EXISTS_IMPORTS, &[]);
    write_wide(&mut guest, A, "c:\\shelltest\\level");
    assert_eq!(guest.call("SHCreateDirectoryExW", &[0, A, 0]), 0);
    assert_eq!(guest.call("PathFileExistsW", &[A]), 1);
    assert_eq!(guest.call("PathIsDirectoryW", &[A]), 1);
    // A missing name reports ERROR_FILE_NOT_FOUND.
    write_wide(&mut guest, A, "c:\\shelltest\\missing");
    assert_eq!(guest.call("PathFileExistsW", &[A]), 0);
    assert_eq!(guest.call("GetLastError", &[]), 2);
    // An existing file is not a directory.
    write_wide(&mut guest, A, "c:\\shelltest\\level\\file.txt");
    let handle = guest.call("CreateFileW", &[A, 0x4000_0000, 0, 0, 1, 0, 0]);
    assert_ne!(handle, 0);
    guest.call("CloseHandle", &[handle]);
    assert_eq!(guest.call("PathFileExistsW", &[A]), 1);
    assert_eq!(guest.call("PathIsDirectoryW", &[A]), 0);
    // The narrow form answers the same state.
    write_wide(&mut guest, A, "c:\\shelltest\\level");
    write_ansi(&mut guest, B, "c:\\shelltest\\level");
    assert_eq!(guest.call("PathFileExistsW", &[A]), 1);
    assert_eq!(guest.call("PathFileExistsA", &[B]), 1);
    // A null path is an invalid name, not a missing file.
    assert_eq!(guest.call("PathFileExistsW", &[0]), 0);
    assert_eq!(guest.call("GetLastError", &[]), 123);
}

const STR_IMPORTS: &[(&str, &str)] = &[
    (SHLWAPI, "StrCmpICW"),
    (SHLWAPI, "StrCmpNICW"),
    (SHLWAPI, "StrStrW"),
    (SHLWAPI, "StrStrIW"),
    (SHLWAPI, "StrChrW"),
    (SHLWAPI, "StrChrIW"),
    (SHLWAPI, "StrPBrkW"),
    (SHLWAPI, "StrToIntW"),
    (SHLWAPI, "StrToIntExW"),
    (SHLWAPI, "StrToInt64ExW"),
];

#[test]
fn str_helpers_compare_search_and_parse() {
    let mut guest = Guest::new(STR_IMPORTS, &[]);
    write_wide(&mut guest, A, "AbC");
    write_wide(&mut guest, B, "aBc");
    assert_eq!(guest.call("StrCmpICW", &[A, B]), 0);
    write_wide(&mut guest, B, "abd");
    assert!((guest.call("StrCmpICW", &[A, B]) as u32 as i32) < 0);
    write_wide(&mut guest, A, "abcdef");
    write_wide(&mut guest, B, "ABCxyz");
    assert_eq!(guest.call("StrCmpNICW", &[A, B, 3]), 0);
    write_wide(&mut guest, A, "hello world");
    write_wide(&mut guest, B, "world");
    assert_eq!(guest.call("StrStrW", &[A, B]), A + 2 * 6);
    write_wide(&mut guest, A, "Hello World");
    write_wide(&mut guest, B, "WORLD");
    assert_eq!(guest.call("StrStrIW", &[A, B]), A + 2 * 6);
    write_wide(&mut guest, A, "abcabc");
    assert_eq!(guest.call("StrChrW", &[A, b'b' as u64]), A + 2);
    write_wide(&mut guest, A, "ABC");
    assert_eq!(guest.call("StrChrIW", &[A, b'b' as u64]), A + 2);
    write_wide(&mut guest, A, "hello");
    write_wide(&mut guest, B, "xyzl");
    assert_eq!(guest.call("StrPBrkW", &[A, B]), A + 2 * 2);
    write_wide(&mut guest, A, "  -42xyz");
    assert_eq!(guest.call("StrToIntW", &[A]), (-42i32) as u32 as u64);
    write_wide(&mut guest, A, "0x1F");
    assert_eq!(
        guest.call("StrToIntExW", &[A, STIF_SUPPORT_HEX as u64, C]),
        1
    );
    assert_eq!(guest.u32_at(C), 31);
    write_wide(&mut guest, A, "4294967296");
    assert_eq!(guest.call("StrToInt64ExW", &[A, 0, C]), 1);
    assert_eq!(read_pointer(&guest, C), 4_294_967_296);
}

const PATHCCH_IMPORTS: &[(&str, &str)] = &[
    (KERNEL32, "PathCchCombine"),
    (KERNEL32, "PathCchCombineEx"),
    (KERNEL32, "PathCchAppend"),
    (KERNEL32, "PathCchCanonicalizeEx"),
    (KERNEL32, "PathCchRemoveFileSpec"),
    (KERNEL32, "PathCchAddBackslash"),
    (KERNEL32, "PathCchAddBackslashEx"),
    (KERNEL32, "PathCchRemoveBackslash"),
    (KERNEL32, "PathCchFindExtension"),
    (KERNEL32, "PathCchRenameExtension"),
    (KERNEL32, "PathCchSkipRoot"),
    (KERNEL32, "PathCchIsRoot"),
];

#[test]
fn pathcch_buffer_contracts_and_roots() {
    let mut guest = Guest::new(PATHCCH_IMPORTS, &[]);
    write_wide(&mut guest, A, "c:\\games");
    write_wide(&mut guest, B, "x.txt");
    assert_eq!(guest.call("PathCchCombine", &[OUT, 260, A, B]), 0);
    assert_eq!(read_wide(&guest, OUT), "c:\\games\\x.txt");
    // A buffer that cannot hold the answer is E_INVALIDARG.
    assert_eq!(
        guest.call("PathCchCombine", &[OUT, 4, A, B]) as u32,
        E_INVALIDARG
    );
    // Append grows the in/out path.
    write_wide(&mut guest, A, "c:\\games");
    assert_eq!(guest.call("PathCchAppend", &[A, 260, B]), 0);
    assert_eq!(read_wide(&guest, A), "c:\\games\\x.txt");
    // Canonicalize removes the dot elements and honours the flags.
    write_wide(&mut guest, A, "c:\\a\\.\\b\\..\\c.txt");
    assert_eq!(
        guest.call(
            "PathCchCanonicalizeEx",
            &[OUT, 260, A, PATHCCH_ENSURE_IS_EXTENDED_LENGTH_PATH as u64]
        ),
        0
    );
    assert_eq!(read_wide(&guest, OUT), "\\\\?\\c:\\a\\c.txt");
    assert_eq!(
        guest.call(
            "PathCchCanonicalizeEx",
            &[OUT, 260, A, PATHCCH_ENSURE_TRAILING_SLASH as u64]
        ),
        0
    );
    assert_eq!(read_wide(&guest, OUT), "c:\\a\\c.txt\\");
    // RemoveFileSpec answers S_FALSE on a root.
    write_wide(&mut guest, A, "c:\\games\\save.dat");
    assert_eq!(guest.call("PathCchRemoveFileSpec", &[A, 260]), 0);
    assert_eq!(read_wide(&guest, A), "c:\\games");
    write_wide(&mut guest, A, "c:\\");
    assert_eq!(
        guest.call("PathCchRemoveFileSpec", &[A, 260]),
        S_FALSE as u64
    );
    // AddBackslashEx reports the terminating null and the remaining count.
    write_wide(&mut guest, A, "c:\\a");
    assert_eq!(guest.call("PathCchAddBackslashEx", &[A, 260, C, C + 8]), 0);
    assert_eq!(read_wide(&guest, A), "c:\\a\\");
    assert_eq!(read_pointer(&guest, C), A + 2 * 5);
    assert_eq!(read_pointer(&guest, C + 8), 260 - 5);
    write_wide(&mut guest, A, "c:\\a");
    assert_eq!(guest.call("PathCchAddBackslash", &[A, 260]), 0);
    assert_eq!(guest.call("PathCchAddBackslash", &[A, 260]), S_FALSE as u64);
    // RemoveBackslash keeps a whole-volume root.
    write_wide(&mut guest, A, "c:\\games\\");
    assert_eq!(guest.call("PathCchRemoveBackslash", &[A, 260]), 0);
    assert_eq!(read_wide(&guest, A), "c:\\games");
    write_wide(&mut guest, A, "c:\\");
    assert_eq!(
        guest.call("PathCchRemoveBackslash", &[A, 260]),
        S_FALSE as u64
    );
    // FindExtension answers the dot or the terminating null.
    write_wide(&mut guest, A, "game.dat");
    assert_eq!(guest.call("PathCchFindExtension", &[A, 260, C]), 0);
    assert_eq!(read_pointer(&guest, C), A + 2 * 4);
    write_wide(&mut guest, A, "noext");
    assert_eq!(guest.call("PathCchFindExtension", &[A, 260, C]), 0);
    assert_eq!(read_pointer(&guest, C), A + 2 * 5);
    // RenameExtension replaces the extension in place.
    write_wide(&mut guest, A, "game.dat");
    write_wide(&mut guest, B, ".sav");
    assert_eq!(guest.call("PathCchRenameExtension", &[A, 260, B]), 0);
    assert_eq!(read_wide(&guest, A), "game.sav");
    // SkipRoot answers the first character after the root.
    write_wide(&mut guest, A, "c:\\a\\b");
    assert_eq!(guest.call("PathCchSkipRoot", &[A, C]), 0);
    assert_eq!(read_pointer(&guest, C), A + 2 * 3);
    // IsRoot follows the extended root table.
    write_wide(&mut guest, A, "c:\\");
    assert_eq!(guest.call("PathCchIsRoot", &[A]), 1);
    write_wide(&mut guest, A, "c:\\a");
    assert_eq!(guest.call("PathCchIsRoot", &[A]), 0);
    write_wide(&mut guest, A, "\\\\server\\share");
    assert_eq!(guest.call("PathCchIsRoot", &[A]), 1);
    write_wide(&mut guest, A, "\\");
    assert_eq!(guest.call("PathCchIsRoot", &[A]), 1);
}

#[test]
fn pathcch_long_path_flag_controls_the_limit() {
    let mut guest = Guest::new(PATHCCH_IMPORTS, &[]);
    let long_name = "a".repeat(300);
    write_wide(&mut guest, A, "c:\\");
    write_wide(&mut guest, LONG, &long_name);
    // Without the flag the documented MAX_PATH limit refuses the answer.
    assert_eq!(
        guest.call("PathCchCombineEx", &[OUT, 1024, A, LONG, 0]) as u32,
        PATHCCH_E_FILENAME_TOO_LONG
    );
    // PATHCCH_ALLOW_LONG_PATHS raises the limit to PATHCCH_MAX_CCH.
    assert_eq!(
        guest.call(
            "PathCchCombineEx",
            &[OUT, 1024, A, LONG, PATHCCH_ALLOW_LONG_PATHS as u64]
        ),
        0
    );
    assert_eq!(read_wide(&guest, OUT), format!("c:\\{long_name}"));
    // The capacity check still applies after the length check.
    assert_eq!(
        guest.call(
            "PathCchCombineEx",
            &[OUT, 4, A, LONG, PATHCCH_ALLOW_LONG_PATHS as u64]
        ) as u32,
        E_INVALIDARG
    );
    // The normalization flag keeps trailing dots and spaces.
    write_wide(&mut guest, A, "c:\\a\\b. ");
    assert_eq!(
        guest.call(
            "PathCchCanonicalizeEx",
            &[OUT, 260, A, PATHCCH_DO_NOT_NORMALIZE_SEGMENTS as u64]
        ),
        0
    );
    assert_eq!(read_wide(&guest, OUT), "c:\\a\\b. ");
    assert_eq!(guest.call("PathCchCanonicalizeEx", &[OUT, 260, A, 0]), 0);
    assert_eq!(read_wide(&guest, OUT), "c:\\a\\b");
}

const KNOWN_FOLDER_IMPORTS: &[(&str, &str)] = &[
    (SHELL32, "SHGetKnownFolderPath"),
    (SHLWAPI, "PathFileExistsW"),
    (SHLWAPI, "PathIsDirectoryW"),
    (COMBASE, "CoTaskMemFree"),
];

/// FOLDERID_SavedGames = {4C5C32FF-BB9D-43B0-B5B4-2D72E54EAAA4}.
const FOLDERID_SAVED_GAMES: [u8; 16] = [
    0xFF, 0x32, 0x5C, 0x4C, 0x9D, 0xBB, 0xB0, 0x43, 0xB5, 0xB4, 0x2D, 0x72, 0xE5, 0x4E, 0xAA, 0xA4,
];

/// FOLDERID_Profile = {5E6C858F-0E22-4760-9AFE-EA3317B67173}.
const FOLDERID_PROFILE: [u8; 16] = [
    0x8F, 0x85, 0x6C, 0x5E, 0x22, 0x0E, 0x60, 0x47, 0x9A, 0xFE, 0xEA, 0x33, 0x17, 0xB6, 0x71, 0x73,
];

#[test]
fn known_folders_are_allocated_and_created_in_the_synthetic_profile() {
    let mut guest = Guest::new(KNOWN_FOLDER_IMPORTS, &[]);
    write_guid(&mut guest, LONG, FOLDERID_SAVED_GAMES);
    write_pointer(&mut guest, C, 0);
    assert_eq!(
        guest.call("SHGetKnownFolderPath", &[LONG, KF_FLAG_CREATE as u64, 0, C]),
        0
    );
    let path = read_pointer(&guest, C);
    assert_ne!(path, 0);
    assert_eq!(read_wide(&guest, path), "C:\\Users\\Player\\Saved Games");
    // KF_FLAG_CREATE creates the folder tree in the synthetic profile.
    assert_eq!(guest.call("PathFileExistsW", &[path]), 1);
    assert_eq!(guest.call("PathIsDirectoryW", &[path]), 1);
    guest.call("CoTaskMemFree", &[path]);
    // A second folder answers its own path.
    write_guid(&mut guest, LONG, FOLDERID_PROFILE);
    assert_eq!(guest.call("SHGetKnownFolderPath", &[LONG, 0, 0, C]), 0);
    let profile = read_pointer(&guest, C);
    assert_eq!(read_wide(&guest, profile), "C:\\Users\\Player");
    guest.call("CoTaskMemFree", &[profile]);
    // An unknown KNOWNFOLDERID is E_INVALIDARG and clears the output slot.
    write_guid(&mut guest, LONG, [0x11; 16]);
    write_pointer(&mut guest, C, 0xdead_beef);
    assert_eq!(
        guest.call("SHGetKnownFolderPath", &[LONG, 0, 0, C]) as u32,
        E_INVALIDARG
    );
    assert_eq!(read_pointer(&guest, C), 0);
    // A null output pointer is E_POINTER.
    assert_eq!(
        guest.call("SHGetKnownFolderPath", &[LONG, 0, 0, 0]) as u32,
        E_POINTER
    );
    // An impersonation token other than the caller's is refused.
    assert_eq!(
        guest.call("SHGetKnownFolderPath", &[LONG, 0, 5, C]) as u32,
        E_INVALIDARG
    );
    // KF_FLAG_INIT also creates the folder.
    write_guid(&mut guest, LONG, FOLDERID_SAVED_GAMES);
    assert_eq!(
        guest.call("SHGetKnownFolderPath", &[LONG, KF_FLAG_INIT as u64, 0, C]),
        0
    );
    let again = read_pointer(&guest, C);
    assert_eq!(guest.call("PathIsDirectoryW", &[again]), 1);
    guest.call("CoTaskMemFree", &[again]);
}

const CSIDL_IMPORTS: &[(&str, &str)] = &[
    (SHELL32, "SHGetFolderPathW"),
    (SHELL32, "SHGetFolderPathA"),
    (SHLWAPI, "PathIsDirectoryW"),
];

#[test]
fn sh_get_folder_path_maps_documented_csidls() {
    let mut guest = Guest::new(CSIDL_IMPORTS, &[]);
    // CSIDL_APPDATA is the roaming profile folder.
    assert_eq!(guest.call("SHGetFolderPathW", &[0, 0x1A, 0, 0, OUT]), 0);
    assert_eq!(
        read_wide(&guest, OUT),
        "C:\\Users\\Player\\AppData\\Roaming"
    );
    // CSIDL_FLAG_CREATE creates it in the synthetic drive.
    assert_eq!(
        guest.call(
            "SHGetFolderPathW",
            &[0, (CSIDL_FLAG_CREATE as u64) | 0x1A, 0, 0, OUT]
        ),
        0
    );
    assert_eq!(guest.call("PathIsDirectoryW", &[OUT]), 1);
    // CSIDL_WINDOWS answers the synthetic Windows directory in bytes.
    assert_eq!(guest.call("SHGetFolderPathA", &[0, 0x24, 0, 0, OUT]), 0);
    assert_eq!(read_ansi(&guest, OUT), "C:\\Windows");
    // An unknown CSIDL is E_INVALIDARG.
    assert_eq!(
        guest.call("SHGetFolderPathW", &[0, 0x7777, 0, 0, OUT]) as u32,
        E_INVALIDARG
    );
    // A null buffer is refused.
    assert_eq!(
        guest.call("SHGetFolderPathW", &[0, 0x1A, 0, 0, 0]) as u32,
        E_INVALIDARG
    );
    // An impersonation token other than the caller's is refused.
    assert_eq!(
        guest.call("SHGetFolderPathW", &[0, 0x1A, 5, 0, OUT]) as u32,
        E_INVALIDARG
    );
    // CSIDL_PROFILE is the synthetic player profile.
    assert_eq!(guest.call("SHGetFolderPathW", &[0, 0x28, 0, 0, OUT]), 0);
    assert_eq!(read_wide(&guest, OUT), "C:\\Users\\Player");
}

const MKDIR_IMPORTS: &[(&str, &str)] = &[
    (SHELL32, "SHCreateDirectoryExW"),
    (SHELL32, "SHCreateDirectoryExA"),
    (SHLWAPI, "PathIsDirectoryW"),
    (KERNEL32, "CreateFileW"),
    (KERNEL32, "CloseHandle"),
];

#[test]
fn sh_create_directory_ex_creates_the_tree_and_reports_collisions() {
    let mut guest = Guest::new(MKDIR_IMPORTS, &[]);
    write_wide(&mut guest, A, "c:\\xenora\\tree\\leaf");
    assert_eq!(guest.call("SHCreateDirectoryExW", &[0, A, 0]), 0);
    assert_eq!(guest.call("PathIsDirectoryW", &[A]), 1);
    // A second call reports the documented ERROR_ALREADY_EXISTS.
    assert_eq!(guest.call("SHCreateDirectoryExW", &[0, A, 0]), 183);
    // A file at the name reports ERROR_FILE_EXISTS.
    write_wide(&mut guest, A, "c:\\xenora\\tree\\leaf\\file.txt");
    let handle = guest.call("CreateFileW", &[A, 0x4000_0000, 0, 0, 1, 0, 0]);
    assert_ne!(handle, 0);
    guest.call("CloseHandle", &[handle]);
    assert_eq!(guest.call("SHCreateDirectoryExW", &[0, A, 0]), 80);
    // A missing path is ERROR_BAD_PATHNAME.
    assert_eq!(guest.call("SHCreateDirectoryExW", &[0, 0, 0]), 161);
    // The narrow form creates the same tree.
    write_ansi(&mut guest, A, "c:\\xenora\\ansi");
    assert_eq!(guest.call("SHCreateDirectoryExA", &[0, A, 0]), 0);
    write_wide(&mut guest, A, "c:\\xenora\\ansi");
    assert_eq!(guest.call("PathIsDirectoryW", &[A]), 1);
}

const ARGV_IMPORTS: &[(&str, &str)] = &[(SHELL32, "CommandLineToArgvW"), (KERNEL32, "LocalFree")];

fn narrow(guest: &Guest, block: u64, count: usize) -> Vec<String> {
    let mut arguments = Vec::new();
    for index in 0..count {
        arguments.push(read_wide(
            guest,
            read_pointer(guest, block + 8 * index as u64),
        ));
    }
    arguments
}

#[test]
fn command_line_to_argv_w_follows_the_backslash_rules() {
    let mut guest = Guest::new(ARGV_IMPORTS, &[]);
    // The quoted argv[0] rule keeps a program path with spaces together.
    write_wide(
        &mut guest,
        A,
        r#""C:\Program Files\game.exe" -level=2 "a b" c\d"#,
    );
    let block = guest.call("CommandLineToArgvW", &[A, C]);
    assert_ne!(block, 0);
    assert_eq!(guest.u32_at(C), 4);
    assert_eq!(
        narrow(&guest, block, 4),
        vec![
            "C:\\Program Files\\game.exe".to_string(),
            "-level=2".to_string(),
            "a b".to_string(),
            "c\\d".to_string(),
        ]
    );
    assert_eq!(guest.call("LocalFree", &[block]), 0);
    // An escaped quote is literal and does not end the quoted argument.
    write_wide(&mut guest, A, r#"a "b\"c""#);
    let block = guest.call("CommandLineToArgvW", &[A, C]);
    assert_eq!(guest.u32_at(C), 2);
    assert_eq!(narrow(&guest, block, 2), vec!["a", "b\"c"]);
    assert_eq!(guest.call("LocalFree", &[block]), 0);
    // Two backslashes before a quote become one and toggle the quoting.
    write_wide(&mut guest, A, r#"a "b\\"c"#);
    let block = guest.call("CommandLineToArgvW", &[A, C]);
    assert_eq!(guest.u32_at(C), 2);
    assert_eq!(narrow(&guest, block, 2), vec!["a", "b\\c"]);
    assert_eq!(guest.call("LocalFree", &[block]), 0);
    // Backslashes away from a quote are literal.
    write_wide(&mut guest, A, r#"a b\c"#);
    let block = guest.call("CommandLineToArgvW", &[A, C]);
    assert_eq!(narrow(&guest, block, 2), vec!["a", "b\\c"]);
    assert_eq!(guest.call("LocalFree", &[block]), 0);
}

#[test]
fn command_line_to_argv_w_rejects_null_arguments() {
    let mut guest = Guest::new(
        &[(SHELL32, "CommandLineToArgvW"), (KERNEL32, "GetLastError")],
        &[],
    );
    write_wide(&mut guest, A, "x");
    assert_eq!(guest.call("CommandLineToArgvW", &[0, C]), 0);
    assert_eq!(guest.call("GetLastError", &[]), 87);
    assert_eq!(guest.call("CommandLineToArgvW", &[A, 0]), 0);
    assert_eq!(guest.call("GetLastError", &[]), 87);
}

const NARROW_FIND_IMPORTS: &[(&str, &str)] = &[
    (SHLWAPI, "PathFindFileNameA"),
    (SHLWAPI, "PathFindExtensionA"),
    (SHLWAPI, "PathRemoveFileSpecA"),
    (SHLWAPI, "PathStripPathA"),
    (SHLWAPI, "PathIsRelativeA"),
    (SHLWAPI, "PathIsRootA"),
];

#[test]
fn path_find_and_query_helpers_match_documented_examples() {
    let mut guest = Guest::new(NARROW_FIND_IMPORTS, &[]);
    // The narrow find helpers answer byte addresses inside the path.
    write_ansi(&mut guest, A, "c:\\games\\save.dat");
    assert_eq!(guest.call("PathFindFileNameA", &[A]), A + 9);
    assert_eq!(guest.call("PathFindExtensionA", &[A]), A + 13);
    // The narrow trim helpers update the same bytes in place.
    guest.call("PathStripPathA", &[A]);
    assert_eq!(read_ansi(&guest, A), "save.dat");
    // Removing the file spec of a bare name leaves an empty path.
    guest.call("PathRemoveFileSpecA", &[A]);
    assert_eq!(read_ansi(&guest, A), "");
    // The query helpers follow the narrow forms.
    write_ansi(&mut guest, A, "c:\\x");
    assert_eq!(guest.call("PathIsRelativeA", &[A]), 0);
    write_ansi(&mut guest, A, "x");
    assert_eq!(guest.call("PathIsRelativeA", &[A]), 1);
    write_ansi(&mut guest, A, "c:\\");
    assert_eq!(guest.call("PathIsRootA", &[A]), 1);
    write_ansi(&mut guest, A, "c:\\x");
    assert_eq!(guest.call("PathIsRootA", &[A]), 0);
    write_ansi(&mut guest, A, "c:\\games\\save.dat");
    guest.call("PathRemoveFileSpecA", &[A]);
    assert_eq!(read_ansi(&guest, A), "c:\\games");
}
