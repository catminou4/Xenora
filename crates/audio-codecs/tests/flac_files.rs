// SPDX-License-Identifier: GPL-3.0-or-later

//! Decoder checks against FLAC files that this repository did not produce.
//!
//! These tests are local-only: they need real encoder output that must not be
//! committed here. Set `XENORA_FLAC_FILES` to a colon-separated list of
//! `.flac` files or of directories that hold them:
//!
//! ```sh
//! XENORA_FLAC_FILES=/path/to/soundtrack cargo test -p xenora-audio-codecs \
//!     --release --test flac_files -- --nocapture
//! ```
//!
//! Every file is checked against the MD5 signature that its encoder wrote into
//! STREAMINFO. That signature is the RFC 9639 self-check and needs no other
//! tool, because the MD5 here is written from RFC 1321. When a `.wav` file with
//! the same name sits next to a `.flac` file, the decoded PCM is also compared
//! with that source, bit for bit. When `/usr/bin/afconvert` is present, the
//! decoded PCM is also compared with Apple's own FLAC decoder.

use std::path::{Path, PathBuf};

use xenora_audio_codecs::flac::FlacDecoder;

// ---------------------------------------------------------------- RFC 1321 ----

/// MD5, written from RFC 1321 (1992). Test code only.
struct Md5 {
    state: [u32; 4],
    block: [u8; 64],
    buffered: usize,
    length: u64,
}

/// `floor(2^32 * abs(sin(i + 1)))` for i in 0..64, from RFC 1321 section 3.4.
const K: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];

/// Shift amounts for the four rounds, from RFC 1321 section 3.4.
const S: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9,
    14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15,
    21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

impl Md5 {
    fn new() -> Self {
        Self {
            state: [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476],
            block: [0; 64],
            buffered: 0,
            length: 0,
        }
    }

    fn compress(state: &mut [u32; 4], block: &[u8; 64]) {
        let mut words = [0u32; 16];
        for (index, word) in words.iter_mut().enumerate() {
            *word = u32::from_le_bytes([
                block[index * 4],
                block[index * 4 + 1],
                block[index * 4 + 2],
                block[index * 4 + 3],
            ]);
        }
        let [mut a, mut b, mut c, mut d] = *state;
        for round in 0..64 {
            let (f, g) = match round / 16 {
                0 => ((b & c) | (!b & d), round),
                1 => ((d & b) | (!d & c), (5 * round + 1) % 16),
                2 => (b ^ c ^ d, (3 * round + 5) % 16),
                _ => (c ^ (b | !d), (7 * round) % 16),
            };
            let sum = a
                .wrapping_add(f)
                .wrapping_add(K[round])
                .wrapping_add(words[g]);
            let rotated = sum.rotate_left(S[round]);
            let next = b.wrapping_add(rotated);
            a = d;
            d = c;
            c = b;
            b = next;
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
    }

    fn update(&mut self, mut data: &[u8]) {
        self.length += data.len() as u64;
        if self.buffered > 0 {
            let want = 64 - self.buffered;
            let take = want.min(data.len());
            self.block[self.buffered..self.buffered + take].copy_from_slice(&data[..take]);
            self.buffered += take;
            data = &data[take..];
            if self.buffered == 64 {
                let block = self.block;
                Self::compress(&mut self.state, &block);
                self.buffered = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            Self::compress(&mut self.state, &block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.block[..data.len()].copy_from_slice(data);
            self.buffered = data.len();
        }
    }

    fn finish(mut self) -> [u8; 16] {
        let bit_length = self.length.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buffered != 56 {
            self.update(&[0]);
        }
        // The pad above stopped at 56 bytes; the length fills the rest.
        self.block[56..].copy_from_slice(&bit_length.to_le_bytes());
        self.buffered = 0;
        let block = self.block;
        Self::compress(&mut self.state, &block);
        let mut out = [0u8; 16];
        for (index, word) in self.state.iter().enumerate() {
            out[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        out
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The STREAMINFO signature of interleaved samples: little-endian, signed,
/// already sign-extended in the low `ceil(bits / 8)` bytes of each sample.
fn pcm_md5(samples: &[i32], bits: u32) -> [u8; 16] {
    let width = bits.div_ceil(8) as usize;
    let mut hasher = Md5::new();
    let mut buffer = Vec::with_capacity(1 << 16);
    for sample in samples {
        let raw = sample.to_le_bytes();
        buffer.extend_from_slice(&raw[..width.min(4)]);
        if buffer.len() >= 1 << 16 {
            hasher.update(&buffer);
            buffer.clear();
        }
    }
    hasher.update(&buffer);
    hasher.finish()
}

#[test]
fn md5_matches_the_rfc_1321_vectors() {
    for (input, expected) in [
        ("", "d41d8cd98f00b204e9800998ecf8427e"),
        ("a", "0cc175b9c0f1b6a831c399e269772661"),
        ("abc", "900150983cd24fb0d6963f7d28e17f72"),
        ("message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
        (
            "abcdefghijklmnopqrstuvwxyz",
            "c3fcd3d76192e4007dfb496cca67e13b",
        ),
        (
            "12345678901234567890123456789012345678901234567890123456789012345678901234567890",
            "57edf4a22be3c955ac49da2e2107b67a",
        ),
    ] {
        let mut hasher = Md5::new();
        hasher.update(input.as_bytes());
        assert_eq!(hex(&hasher.finish()), expected, "MD5 of {input:?}");
    }
    // The padding crosses one block boundary at 55, 56 and 64 bytes.
    for length in [55usize, 56, 63, 64, 65, 200] {
        let data = vec![b'x'; length];
        let mut hasher = Md5::new();
        for byte in &data {
            hasher.update(std::slice::from_ref(byte));
        }
        let split = hex(&hasher.finish());
        let mut whole = Md5::new();
        whole.update(&data);
        assert_eq!(hex(&whole.finish()), split, "MD5 of {length} bytes");
    }
}

// ------------------------------------------------------------- the decoder ----

struct Decoded {
    pcm: Vec<i32>,
    bits: u32,
    channels: u8,
    rate: u32,
    total: u64,
    md5: [u8; 16],
    blocks: Vec<u32>,
}

fn decode(stream: &[u8], chunk: usize) -> Decoded {
    let mut decoder = FlacDecoder::new();
    let mut pcm: Vec<i32> = Vec::new();
    let mut blocks = Vec::new();
    for part in stream.chunks(chunk) {
        decoder.push(part);
        loop {
            let block = match decoder.decode_next() {
                Ok(Some(info)) => Some(info.block_size),
                Ok(None) => None,
                Err(error) => panic!("decode failed: {error}"),
            };
            match block {
                Some(block) => {
                    blocks.push(block);
                    pcm.extend_from_slice(decoder.samples());
                }
                None => break,
            }
        }
    }
    decoder.finish().expect("the stream must end on a frame");
    let info = *decoder.stream_info().expect("streaminfo");
    Decoded {
        pcm,
        bits: u32::from(info.bits_per_sample),
        channels: info.channels,
        rate: info.sample_rate,
        total: info.total_samples,
        md5: info.md5,
        blocks,
    }
}

fn collect_files() -> Vec<PathBuf> {
    let value = match std::env::var("XENORA_FLAC_FILES") {
        Ok(value) if !value.is_empty() => value,
        _ => {
            eprintln!(
                "skipped: set XENORA_FLAC_FILES to real .flac files or directories to \
                 check the decoder against encoder output"
            );
            return Vec::new();
        }
    };
    let mut files = Vec::new();
    for entry in value.split(':') {
        let path = PathBuf::from(entry);
        if path.is_dir() {
            let mut found: Vec<PathBuf> = std::fs::read_dir(&path)
                .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
                .map(|entry| entry.expect("directory entry").path())
                .filter(|path| path.extension().is_some_and(|kind| kind == "flac"))
                .collect();
            found.sort();
            files.extend(found);
        } else {
            files.push(path);
        }
    }
    files
}

struct Wave {
    samples: Vec<i32>,
    channels: u16,
    rate: u32,
    bits: u16,
}

/// Read an integer PCM WAVE file into interleaved `i32`. A plain 8-bit WAVE
/// file stores unsigned bytes, as the WAVE format requires.
fn read_wave(path: &Path) -> Wave {
    let raw = std::fs::read(path).expect("the reference WAVE file");
    assert_eq!(&raw[..4], b"RIFF");
    assert_eq!(&raw[8..12], b"WAVE");
    let mut at = 12;
    let mut tag = 1u16;
    let mut channels = 0u16;
    let mut rate = 0u32;
    let mut bits = 0u16;
    let mut data: Option<&[u8]> = None;
    while at + 8 <= raw.len() {
        let id = &raw[at..at + 4];
        let size =
            u32::from_le_bytes([raw[at + 4], raw[at + 5], raw[at + 6], raw[at + 7]]) as usize;
        let body = &raw[at + 8..at + 8 + size];
        if id == b"fmt " {
            tag = u16::from_le_bytes([body[0], body[1]]);
            channels = u16::from_le_bytes([body[2], body[3]]);
            rate = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
            bits = u16::from_le_bytes([body[14], body[15]]);
        } else if id == b"data" {
            data = Some(body);
        }
        at += 8 + size + (size & 1);
    }
    let data = data.expect("a data chunk");
    let width = usize::from(bits) / 8;
    let samples = data
        .chunks_exact(width)
        .map(|sample| match width {
            1 if tag == 1 => i32::from(sample[0]) - 128,
            1 => i32::from(sample[0] as i8),
            2 => i32::from(i16::from_le_bytes([sample[0], sample[1]])),
            3 => (i32::from_le_bytes([sample[0], sample[1], sample[2], 0]) << 8) >> 8,
            _ => i32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]),
        })
        .collect();
    Wave {
        samples,
        channels,
        rate,
        bits,
    }
}

/// Decode the same stream with Apple's FLAC decoder, through a WAVE file.
fn apple_decode(path: &Path, bits: u32) -> Option<Wave> {
    let tool = Path::new("/usr/bin/afconvert");
    if !tool.exists() {
        return None;
    }
    let out = std::env::temp_dir().join(format!(
        "xenora-flac-reference-{}-{bits}.wav",
        std::process::id()
    ));
    let status = std::process::Command::new(tool)
        .arg("-f")
        .arg("WAVE")
        .arg("-d")
        .arg(format!("LEI{bits}"))
        .arg(path)
        .arg(&out)
        .status()
        .expect("afconvert must start");
    if !status.success() {
        eprintln!("afconvert refused {}", path.display());
        return None;
    }
    let wave = read_wave(&out);
    let _ = std::fs::remove_file(&out);
    Some(wave)
}

#[test]
fn real_flac_files_match_their_streaminfo_md5() {
    let files = collect_files();
    if files.is_empty() {
        return;
    }
    let mut checked = 0;
    for (index, path) in files.iter().enumerate() {
        let stream = std::fs::read(path).expect("the FLAC file");
        let decoded = decode(&stream, 1 << 16);
        assert!(decoded.rate > 0);
        assert!((1..=8).contains(&decoded.channels), "{}", path.display());
        let block_sum: u64 = decoded.blocks.iter().map(|block| u64::from(*block)).sum();
        assert_eq!(block_sum, decoded.total, "{}", path.display());
        assert_eq!(
            decoded.pcm.len(),
            decoded.total as usize * usize::from(decoded.channels),
            "{}",
            path.display()
        );
        let signature = pcm_md5(&decoded.pcm, decoded.bits);
        assert_eq!(
            hex(&signature),
            hex(&decoded.md5),
            "the decoded PCM of {} does not match its STREAMINFO MD5",
            path.display()
        );
        let source_path = path.with_extension("wav");
        if source_path.exists() {
            let source = read_wave(&source_path);
            assert_eq!(
                source.channels,
                u16::from(decoded.channels),
                "{}",
                path.display()
            );
            assert_eq!(u32::from(source.bits), decoded.bits, "{}", path.display());
            assert_eq!(source.rate, decoded.rate, "{}", path.display());
            assert_eq!(
                decoded.pcm,
                source.samples,
                "the decoded PCM of {} differs from its source WAVE file",
                path.display()
            );
        }
        match apple_decode(path, decoded.bits) {
            Some(reference) => {
                assert_eq!(reference.channels, u16::from(decoded.channels));
                assert_eq!(reference.rate, decoded.rate);
                assert_eq!(
                    decoded.pcm,
                    reference.samples,
                    "the decoded PCM of {} differs from Apple's decoder",
                    path.display()
                );
            }
            None => eprintln!("  Apple's decoder did not decode {}", path.display()),
        }
        if index == 0 {
            let again = decode(&stream, stream.len().max(1));
            assert_eq!(
                again.pcm,
                decoded.pcm,
                "single push differs for {}",
                path.display()
            );
        }
        eprintln!(
            "{}: {} samples, {} Hz, {} bit, {} frames, MD5 {} matches",
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            decoded.total,
            decoded.rate,
            decoded.bits,
            decoded.blocks.len(),
            hex(&decoded.md5)
        );
        checked += 1;
    }
    assert!(checked > 0, "no file was checked");
}
