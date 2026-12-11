// SPDX-License-Identifier: GPL-3.0-or-later

use std::process::Command;
use xenora_cfb::{CompoundFile, Version};

fn sha256(bytes: &[u8]) -> String {
    // Small deterministic SHA-256 implementation for the test oracle boundary;
    // using Python's independent implementation is the point of the comparison.
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h = [
        0x6a09e667u32,
        0xbb67ae85,
        0x3c6ef372,
        0xa54ff53a,
        0x510e527f,
        0x9b05688c,
        0x1f83d9ab,
        0x5be0cd19,
    ];
    let bitlen = bytes.len() as u64 * 8;
    let mut msg = bytes.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bitlen.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

#[test]
fn python_oracle_independently_reads_nested_threshold_file() {
    let mut file = CompoundFile::new(Version::V3);
    let storage = file.create_storage(0, "nested").unwrap();
    let small_data = b"small-stream-data";
    let small = file.create_stream(storage, "small").unwrap();
    file.write_stream(small, 0, small_data).unwrap();
    let large_data: Vec<u8> = (0..5000u32).map(|x| (x % 251) as u8).collect();
    let large = file.create_stream(storage, "large").unwrap();
    file.write_stream(large, 0, &large_data).unwrap();
    for index in 0..40 {
        let stream = file.create_stream(0, &format!("s{index:02}")).unwrap();
        file.write_stream(stream, 0, &[index]).unwrap();
    }
    let bytes = file.serialize().unwrap();
    let path = std::env::temp_dir().join(format!("xenora-cfb-oracle-{}", std::process::id()));
    std::fs::write(&path, &bytes).unwrap();
    let output = Command::new("python3")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/oracle/cfb_oracle.py"))
        .arg(&path)
        .output()
        .expect("run python oracle");
    let _ = std::fs::remove_file(&path);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("\"version\":3"));
    assert!(text.contains("\"path\":\"nested/small\""));
    assert!(text.contains(&sha256(small_data)));
    assert!(text.contains("\"path\":\"nested/large\""));
    assert!(text.contains(&sha256(&large_data)));
    assert!(text.contains("\"path\":\"s00\""));
    assert!(text.contains("\"path\":\"s39\""));
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn oracle_shape(version: Version) -> (CompoundFile, String, Vec<(String, Vec<u8>)>) {
    let mut file = CompoundFile::new(version);
    let storage = file.create_storage(0, "nested").unwrap();
    let small_data = b"small-stream-data".to_vec();
    let small = file.create_stream(storage, "small").unwrap();
    file.write_stream(small, 0, &small_data).unwrap();
    let large_data: Vec<u8> = (0..5000u32).map(|x| (x % 251) as u8).collect();
    let large = file.create_stream(storage, "large").unwrap();
    file.write_stream(large, 0, &large_data).unwrap();
    let mut root_streams = Vec::new();
    let mut expectations = vec![
        ("nested/small".to_string(), small_data.clone()),
        ("nested/large".to_string(), large_data.clone()),
    ];
    for index in 0..40u8 {
        let name = format!("s{index:02}");
        let stream = file.create_stream(0, &name).unwrap();
        file.write_stream(stream, 0, &[index]).unwrap();
        root_streams.push((name.clone(), index));
        expectations.push((name, vec![index]));
    }
    let children = root_streams
        .iter()
        .map(|(name, value)| {
            format!("{{\"name\":\"{name}\",\"type\":\"stream\",\"data_hex\":\"{value:02x}\"}}")
        })
        .collect::<Vec<_>>()
        .join(",");
    let spec_major = match version {
        Version::V3 => 3,
        Version::V4 => 4,
    };
    let spec = format!(
        "{{\"version\":{},\"children\":[{{\"name\":\"nested\",\"type\":\"storage\",\"children\":[{{\"name\":\"small\",\"type\":\"stream\",\"data_hex\":\"{}\"}},{{\"name\":\"large\",\"type\":\"stream\",\"data_hex\":\"{}\"}}]}},{}]}}",
        spec_major,
        hex(&small_data),
        hex(&large_data),
        children
    );
    (file, spec, expectations)
}

#[test]
fn python_oracle_writes_byte_identical_v3_and_v4_images_that_rust_reads() {
    for version in [Version::V3, Version::V4] {
        let major = match version {
            Version::V3 => 3,
            Version::V4 => 4,
        };
        let (file, spec, expectations) = oracle_shape(version);
        let rust_bytes = file.serialize().unwrap();
        let unique = format!("xenora-cfb-write-oracle-{}-{}", std::process::id(), major);
        let spec_path = std::env::temp_dir().join(format!("{unique}.json"));
        let image_path = std::env::temp_dir().join(format!("{unique}.cfb"));
        std::fs::write(&spec_path, spec).unwrap();
        let output = Command::new("python3")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/oracle/cfb_oracle.py"))
            .arg("write")
            .arg(&spec_path)
            .arg(&image_path)
            .output()
            .expect("run python writing oracle");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let python_bytes = std::fs::read(&image_path).unwrap();
        let _ = std::fs::remove_file(&spec_path);
        let _ = std::fs::remove_file(&image_path);
        if python_bytes != rust_bytes {
            let first = python_bytes
                .iter()
                .zip(rust_bytes.iter())
                .position(|(a, b)| a != b)
                .unwrap_or_else(|| python_bytes.len().min(rust_bytes.len()));
            panic!(
                "independent Python serializer disagrees byte-for-byte for v{}: first diff at {first:#x}, python {:02x?}, rust {:02x?}, lengths {} vs {}",
                major,
                python_bytes.get(first.saturating_sub(8)..(first + 16).min(python_bytes.len())),
                rust_bytes.get(first.saturating_sub(8)..(first + 16).min(rust_bytes.len())),
                python_bytes.len(),
                rust_bytes.len()
            );
        }

        let parsed = CompoundFile::parse(&python_bytes).unwrap();
        for (path, data) in expectations {
            let mut node = 0;
            for part in path.split('/') {
                node = parsed.child(node, part).unwrap().unwrap();
            }
            let mut actual = vec![0; data.len()];
            assert_eq!(
                parsed.read_stream(node, 0, &mut actual).unwrap(),
                data.len()
            );
            assert_eq!(actual, data);
        }
    }
}
