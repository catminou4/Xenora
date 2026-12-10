// SPDX-License-Identifier: GPL-3.0-or-later

//! Deterministic MIME sniffing for `FindMimeFromData`.
//!
//! The order is fixed: byte signatures first, then an XML declaration, an
//! HTML start tag, a JSON document frame, and finally strict UTF-8 text. Every
//! answer is one of the documented constants in [`MIME_TYPES`]. The sniffer
//! never consults the host file system, a registry or a database.

use std::fmt;

pub const MIME_HTML: &str = "text/html";
pub const MIME_XML: &str = "text/xml";
pub const MIME_JSON: &str = "application/json";
pub const MIME_PNG: &str = "image/png";
pub const MIME_JPEG: &str = "image/jpeg";
pub const MIME_GIF: &str = "image/gif";
pub const MIME_BMP: &str = "image/bmp";
pub const MIME_WAV: &str = "audio/wav";
pub const MIME_ZIP: &str = "application/zip";
pub const MIME_PDF: &str = "application/pdf";
pub const MIME_EXE: &str = "application/x-msdownload";
pub const MIME_TEXT: &str = "text/plain";
pub const MIME_OCTET: &str = "application/octet-stream";

/// The complete answer set, in the order the sniffer checks signatures.
pub const MIME_TYPES: &[&str] = &[
    MIME_HTML, MIME_XML, MIME_JSON, MIME_PNG, MIME_JPEG, MIME_GIF, MIME_BMP, MIME_WAV, MIME_ZIP,
    MIME_PDF, MIME_EXE, MIME_TEXT, MIME_OCTET,
];

/// Public `FMFD_*` values from the Windows SDK `urlmon.h`.
pub const FMFD_DEFAULT: u32 = 0x0000_0000;
pub const FMFD_URLASFILENAME: u32 = 0x0000_0001;
pub const FMFD_ENABLEMIMESNIFFING: u32 = 0x0000_0002;
pub const FMFD_IGNOREMIMETEXTPLAIN: u32 = 0x0000_0004;
pub const FMFD_SERVERMIME: u32 = 0x0000_0008;
pub const FMFD_RESPECTTEXT: u32 = 0x0000_0010;
pub const FMFD_REDIRECT: u32 = 0x0000_0020;
pub const FMFD_SKIPINIT: u32 = 0x0000_0040;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MimeError {
    NotInAnswerSet,
    EmptyData,
    InvalidFlag,
}

impl fmt::Display for MimeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NotInAnswerSet => "the MIME type is outside the documented answer set",
            Self::EmptyData => "no data was supplied",
            Self::InvalidFlag => "unknown FindMimeFromData flag",
        })
    }
}

impl std::error::Error for MimeError {}

/// Normalise a proposed MIME type against the answer set. A type outside the
/// set is not silently accepted: `FindMimeFromData` documents that the
/// proposed value is returned only when it is one of the types the function
/// can answer.
pub fn normalize_proposed(proposed: &str) -> Option<&'static str> {
    let proposed = proposed.trim();
    let essence = proposed.split(';').next().unwrap_or_default().trim();
    MIME_TYPES
        .iter()
        .copied()
        .find(|candidate| candidate.eq_ignore_ascii_case(essence))
}

/// Sniff `data`. `proposed` participates only when the bytes are inconclusive,
/// and `FMFD_RESPECTTEXT` keeps a proposed text type instead of `text/plain`.
pub fn find_mime_from_data(
    data: &[u8],
    proposed: Option<&str>,
    flags: u32,
) -> Result<String, MimeError> {
    if flags
        & !(FMFD_URLASFILENAME
            | FMFD_ENABLEMIMESNIFFING
            | FMFD_IGNOREMIMETEXTPLAIN
            | FMFD_SERVERMIME
            | FMFD_RESPECTTEXT
            | FMFD_REDIRECT
            | FMFD_SKIPINIT)
        != 0
    {
        return Err(MimeError::InvalidFlag);
    }
    let proposed = proposed.and_then(normalize_proposed);
    if data.is_empty() {
        return Ok(proposed.unwrap_or(MIME_TEXT).to_string());
    }
    if let Some(kind) = signature(data) {
        return Ok(kind.to_string());
    }
    let ignore_plain = flags & FMFD_IGNOREMIMETEXTPLAIN != 0;
    let respect_text = flags & FMFD_RESPECTTEXT != 0;
    let text = text_form(data);
    if let Some(kind) = text {
        if kind == MIME_TEXT && ignore_plain {
            return Ok(proposed
                .filter(|proposed| proposed.starts_with("text/"))
                .unwrap_or(MIME_OCTET)
                .to_string());
        }
        if kind == MIME_TEXT && respect_text && proposed.is_some_and(|p| p.starts_with("text/")) {
            return Ok(proposed.expect("checked").to_string());
        }
        return Ok(kind.to_string());
    }
    Ok(proposed.unwrap_or(MIME_OCTET).to_string())
}

fn starts_with(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.starts_with(needle)
}

fn signature(data: &[u8]) -> Option<&'static str> {
    if starts_with(data, b"\x89PNG\r\n\x1a\n") {
        return Some(MIME_PNG);
    }
    if starts_with(data, b"\xff\xd8\xff") {
        return Some(MIME_JPEG);
    }
    if starts_with(data, b"GIF87a") || starts_with(data, b"GIF89a") {
        return Some(MIME_GIF);
    }
    if starts_with(data, b"BM") && data.len() >= 14 {
        return Some(MIME_BMP);
    }
    if data.len() >= 12 && starts_with(data, b"RIFF") && &data[8..12] == b"WAVE" {
        return Some(MIME_WAV);
    }
    if starts_with(data, b"PK\x03\x04")
        || starts_with(data, b"PK\x05\x06")
        || starts_with(data, b"PK\x07\x08")
    {
        return Some(MIME_ZIP);
    }
    if starts_with(data, b"%PDF-") {
        return Some(MIME_PDF);
    }
    if starts_with(data, b"MZ") {
        return Some(MIME_EXE);
    }
    None
}

fn trim_leading_space(data: &[u8]) -> &[u8] {
    let mut start = 0;
    while start < data.len() && data[start].is_ascii_whitespace() {
        start += 1;
    }
    &data[start..]
}

fn ascii_lower(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().map(u8::to_ascii_lowercase).collect()
}

fn text_form(data: &[u8]) -> Option<&'static str> {
    // A UTF-8 BOM is text when the rest decodes.
    let body = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    let trimmed = trim_leading_space(body);
    let lower = ascii_lower(trimmed);
    if lower.starts_with(b"<?xml") {
        return Some(MIME_XML);
    }
    for tag in [
        b"<!doctype html".as_slice(),
        b"<html".as_slice(),
        b"<head".as_slice(),
        b"<body".as_slice(),
        b"<title".as_slice(),
        b"<script".as_slice(),
        b"<iframe".as_slice(),
    ] {
        if lower.starts_with(tag) {
            return Some(MIME_HTML);
        }
    }
    if looks_like_json(body) {
        return Some(MIME_JSON);
    }
    if is_text(body) {
        return Some(MIME_TEXT);
    }
    None
}

fn looks_like_json(data: &[u8]) -> bool {
    let text = trim_leading_space(data);
    let Some(&first) = text.first() else {
        return false;
    };
    if first != b'{' && first != b'[' {
        return false;
    }
    let mut end = text.len();
    while end > 0 && text[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    if end == 0 {
        return false;
    }
    let last = text[end - 1];
    if (first == b'{' && last != b'}') || (first == b'[' && last != b']') {
        return false;
    }
    std::str::from_utf8(text).is_ok()
}

fn is_text(data: &[u8]) -> bool {
    if data.contains(&0) {
        return false;
    }
    let Ok(text) = std::str::from_utf8(data) else {
        return false;
    };
    if text.is_empty() {
        return false;
    }
    let mut printable = 0usize;
    for ch in text.chars() {
        if ch.is_control() && !matches!(ch, '\t' | '\n' | '\r' | '\u{0c}') {
            return false;
        }
        printable += 1;
    }
    printable > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_win_over_proposed_types() {
        assert_eq!(
            find_mime_from_data(b"\x89PNG\r\n\x1a\nrest", Some(MIME_HTML), 0).unwrap(),
            MIME_PNG
        );
        assert_eq!(
            find_mime_from_data(b"%PDF-1.7", None, FMFD_ENABLEMIMESNIFFING).unwrap(),
            MIME_PDF
        );
        assert_eq!(find_mime_from_data(b"MZ\x90\0", None, 0).unwrap(), MIME_EXE);
        assert_eq!(
            find_mime_from_data(b"RIFF\0\0\0\0WAVEfmt ", None, 0).unwrap(),
            MIME_WAV
        );
        assert_eq!(
            find_mime_from_data(b"GIF89a\x01\0", None, 0).unwrap(),
            MIME_GIF
        );
        assert_eq!(
            find_mime_from_data(b"\xff\xd8\xff\xe0", None, 0).unwrap(),
            MIME_JPEG
        );
        assert_eq!(
            find_mime_from_data(b"PK\x03\x04\x14\0", None, 0).unwrap(),
            MIME_ZIP
        );
        assert_eq!(
            find_mime_from_data(b"BM\0\0\0\0\0\0\0\0\0\0\0\0", None, 0).unwrap(),
            MIME_BMP
        );
    }

    #[test]
    fn text_forms_are_ordered() {
        assert_eq!(
            find_mime_from_data(b"  <!DOCTYPE html><p>x", None, 0).unwrap(),
            MIME_HTML
        );
        assert_eq!(
            find_mime_from_data(b"<?xml version=\"1.0\"?>", None, 0).unwrap(),
            MIME_XML
        );
        assert_eq!(
            find_mime_from_data(b" {\"a\":1} \n", None, 0).unwrap(),
            MIME_JSON
        );
        assert_eq!(
            find_mime_from_data(b"[1, 2, 3]", None, 0).unwrap(),
            MIME_JSON
        );
        assert_eq!(
            find_mime_from_data(b"plain words\n", None, 0).unwrap(),
            MIME_TEXT
        );
        assert_eq!(
            find_mime_from_data(b"{\"unterminated\":", None, 0).unwrap(),
            MIME_TEXT
        );
    }

    #[test]
    fn binary_without_a_signature_is_octet_stream() {
        assert_eq!(
            find_mime_from_data(b"\x01\x02\x03\xff", None, 0).unwrap(),
            MIME_OCTET
        );
        assert_eq!(
            find_mime_from_data(b"\x01\x02\x03\xff", Some(MIME_HTML), 0).unwrap(),
            MIME_HTML
        );
        assert_eq!(
            find_mime_from_data(b"", Some("nope/nope"), 0).unwrap(),
            MIME_TEXT
        );
    }

    #[test]
    fn text_plain_flags_are_honoured() {
        assert_eq!(
            find_mime_from_data(b"plain", Some(MIME_HTML), FMFD_IGNOREMIMETEXTPLAIN).unwrap(),
            MIME_HTML
        );
        assert_eq!(
            find_mime_from_data(b"plain", None, FMFD_IGNOREMIMETEXTPLAIN).unwrap(),
            MIME_OCTET
        );
        assert_eq!(
            find_mime_from_data(b"plain", Some(MIME_XML), FMFD_RESPECTTEXT).unwrap(),
            MIME_XML
        );
        assert_eq!(
            find_mime_from_data(b"x", None, 0x8000_0000),
            Err(MimeError::InvalidFlag)
        );
    }
}
