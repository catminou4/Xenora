// SPDX-License-Identifier: GPL-3.0-or-later

//! Pure, bounded support for Xenora's WinINet, Urlmon and shell services.
//!
//! This crate owns the data rules that do not need guest memory:
//!
//! - RFC 3986 URL parsing, canonicalisation and reference resolution;
//! - RFC 6265 `Set-Cookie` parsing and a bounded cookie jar;
//! - a typed URL-cache index and a deterministic MIME sniffer;
//! - Microsoft Shell Link (`[MS-SHLLINK]`) records;
//! - `comdlg32` record layouts, filters and multi-select encoding.
//!
//! It reads no host environment, opens no socket and starts no process. The
//! loader maps its results into guest memory. All input sizes are bounded and
//! every malformed record carries a byte offset.

#![forbid(unsafe_code)]

pub mod cache;
pub mod cookie;
pub mod dialog;
pub mod lnk;
pub mod mime;
pub mod url;

pub use cache::{CacheEntry, UrlCacheStore};
pub use cookie::{Cookie, CookieJar, SameSite, SetCookie};
pub use dialog::{OPENFILENAME_SIZE_X64, OpenFileNameRecord};
pub use lnk::{ExtraData, LinkError, ShellLink};
pub use mime::{MIME_TYPES, find_mime_from_data};
pub use url::{Url, UrlError, canonicalize_url, parse, resolve};
