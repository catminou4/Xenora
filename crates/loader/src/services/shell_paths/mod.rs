// SPDX-License-Identifier: GPL-3.0-or-later

//! Synthetic shell path services: the `shlwapi.dll` path and string helpers,
//! the `PathCch*` functions of `kernelbase.dll`, and the `shell32.dll`
//! known-folder and command-line helper.
//!
//! Everything here works on guest memory only. The path helpers are textual
//! and never consult a host path; the existence and directory helpers answer
//! from the synthetic `C:` and `P:` drives of [`super::files`], and the
//! known-folder helpers name the same synthetic profile layout the rest of
//! the loader presents. Microsoft Learn documents each contract; the
//! compatibility decisions are stated in `docs/interfaces.md` and in the
//! runtime service catalog.

pub(super) mod lexical;
pub(super) mod pathcch;
pub(super) mod shell32;
pub(super) mod shlwapi;
pub(super) mod text;
pub(super) mod vfs;

/// `MAX_PATH`: a fully qualified path and its terminating null.
pub(super) const MAX_PATH: usize = 260;

/// `PATHCCH_MAX_CCH`: the longest string the `PathCch` functions accept.
pub(super) const PATHCCH_MAX_CCH: usize = 0x8000;

/// `S_OK`.
pub(super) const S_OK: u32 = 0;
/// `S_FALSE`.
pub(super) const S_FALSE: u32 = 1;
/// `E_INVALIDARG`.
pub(super) const E_INVALIDARG: u32 = 0x8007_0057;
/// `E_POINTER`.
pub(super) const E_POINTER: u32 = 0x8000_4003;
/// `HRESULT_FROM_WIN32(ERROR_FILENAME_EXCED_RANGE)`.
pub(super) const PATHCCH_E_FILENAME_TOO_LONG: u32 = 0x8007_00CE;

/// `PATHCCH_ALLOW_LONG_PATHS`: permit output longer than `MAX_PATH`.
pub(super) const PATHCCH_ALLOW_LONG_PATHS: u32 = 0x0000_0001;
/// `PATHCCH_DO_NOT_NORMALIZE_SEGMENTS`.
pub(super) const PATHCCH_DO_NOT_NORMALIZE_SEGMENTS: u32 = 0x0000_0008;
/// `PATHCCH_ENSURE_IS_EXTENDED_LENGTH_PATH`.
pub(super) const PATHCCH_ENSURE_IS_EXTENDED_LENGTH_PATH: u32 = 0x0000_0010;
/// `PATHCCH_ENSURE_TRAILING_SLASH`.
pub(super) const PATHCCH_ENSURE_TRAILING_SLASH: u32 = 0x0000_0020;

pub(super) const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
pub(super) const ERROR_FILE_EXISTS: u32 = 80;
pub(super) const ERROR_INVALID_PARAMETER: u32 = 87;
pub(super) const ERROR_INVALID_NAME: u32 = 123;
pub(super) const ERROR_ALREADY_EXISTS: u32 = 183;
pub(super) const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
