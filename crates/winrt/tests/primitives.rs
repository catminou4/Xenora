use std::fmt::Write;
use std::io::Write as _;
use std::process::{Command, Stdio};
use xenora_winrt::{
    json::{Value, parse},
    streams::{ByteOrder, DataReader, DataWriter, MAX_STREAM_BYTES, StreamError, UnicodeEncoding},
    uri::{Uri, decode_form},
};

fn hex(text: &str) -> String {
    let mut result = String::new();
    for byte in text.bytes() {
        write!(result, "{byte:02x}").unwrap();
    }
    result
}

#[test]
fn python_json_and_urllib_oracle() {
    let mut records = String::new();
    for source in [
        "null",
        "true",
        "false",
        "-0",
        "42.125e-2",
        "[null,false,1,\"héllo\"]",
        r#"{"z":1,"a":["\uD83D\uDE80","\u0000","\"\\\/\b\f\n\r\t"],"z":2}"#,
    ] {
        let value = parse(source.as_bytes()).unwrap();
        let output = value.stringify().unwrap();
        assert_eq!(parse(output.as_bytes()).unwrap(), value);
        writeln!(records, "json\t{}\t{}", hex(source), hex(&output)).unwrap();
    }
    let base = "http://a/b/c/d;p?q";
    let uri = Uri::parse(base).unwrap();
    for reference in [
        "g",
        "./g",
        "g/",
        "/g",
        "//g",
        "?y",
        "g?y",
        "#s",
        "g#s",
        "g?y#s",
        ";x",
        "g;x",
        "g;x?y#s",
        "",
        ".",
        "..",
        "../g",
        "../..",
        "../../g",
        "../../../g",
        "/./g",
        "/../g",
    ] {
        let output = uri.combine(reference).unwrap().absolute_uri;
        writeln!(
            records,
            "join\t{}\t{}\t{}",
            hex(base),
            hex(reference),
            hex(&output)
        )
        .unwrap();
    }
    for source in [
        "a=1&a=2&empty=&bare",
        "a+b=%2B%26&emoji=%F0%9F%9A%80",
        "&&&x=y&&",
    ] {
        write!(records, "form\t{}", hex(source)).unwrap();
        for (key, value) in decode_form(source).unwrap() {
            write!(records, "\t{}\t{}", hex(&key), hex(&value)).unwrap();
        }
        records.push('\n');
    }
    let mut child = Command::new("python3")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/oracle.py"))
        .stdin(Stdio::piped())
        .spawn()
        .expect("Python 3 standard library oracle");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(records.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
}

#[test]
fn strict_json_and_depth() {
    for source in [
        b"[1,]".as_slice(),
        b"{\"a\":1,}",
        b"00",
        b"+1",
        b"1.",
        b"1e+",
        b"NaN",
        b"Infinity",
        b"1e400",
        b"//comment\n1",
        b"\"\x00\"",
        b"\"\xff\"",
        br#""\uDC00""#,
        br#""\uD800\u0041""#,
        b"true false",
    ] {
        assert!(parse(source).is_err(), "{source:?}");
    }
    assert!(parse(format!("{}0{}", "[".repeat(128), "]".repeat(128)).as_bytes()).is_ok());
    assert!(parse(format!("{}0{}", "[".repeat(129), "]".repeat(129)).as_bytes()).is_err());
    assert!(Value::Number(f64::NAN).stringify().is_err());
    assert_eq!(
        parse(br#"{"z":1,"a":2}"#).unwrap().stringify().unwrap(),
        r#"{"a":2,"z":1}"#
    );
}

#[test]
fn uri_components_and_rejections() {
    let uri = Uri::parse("HTTPS://a:b@EXAMPLE.COM:444/a/%2e%2E/b/%7e?x=%2b#abc").unwrap();
    assert_eq!(uri.scheme, "https");
    assert_eq!(uri.username, "a");
    assert_eq!(uri.password, "b");
    assert_eq!(uri.host, "example.com");
    assert_eq!(uri.port, Some(444));
    assert_eq!(uri.path, "/b/~");
    assert_eq!(uri.query, "x=%2B");
    assert_eq!(uri.fragment, "abc");
    assert_eq!(
        uri.absolute_uri,
        "https://a:b@example.com:444/b/~?x=%2B#abc"
    );
    assert_eq!(Uri::parse("http://[::1]").unwrap().port, Some(80));
    assert_eq!(Uri::parse("https://example.com").unwrap().port, Some(443));
    assert_eq!(
        uri.combine("?").unwrap().absolute_uri,
        "https://a:b@example.com:444/b/~?"
    );
    for source in [
        "relative",
        "https://",
        "http://a:65536",
        "http://a:x",
        "http://a/%f",
        "http://a/%gg",
        "http://[invalid]/",
        "http://a/white space",
        "http://a/#a#b",
    ] {
        assert!(Uri::parse(source).is_err(), "{source}");
    }
    assert!(decode_form("a=%ff").is_err());
    assert!(decode_form("a=%").is_err());
}

#[test]
fn binary_stream_order_units_and_atomic_failure() {
    let guid = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
    let mut writer = DataWriter::new();
    writer.write_u16(0x1234).unwrap();
    writer.byte_order = ByteOrder::BigEndian;
    writer.write_i32(-2).unwrap();
    writer.write_guid(guid).unwrap();
    writer.write_f32(1.5).unwrap();
    writer.write_f64(-2.5).unwrap();
    writer.write_datetime(-10).unwrap();
    writer.encoding = UnicodeEncoding::Utf16BE;
    assert_eq!(writer.write_string("a🚀").unwrap(), 3);
    assert_eq!(
        &writer.as_bytes()[..10],
        &[0x34, 0x12, 0xff, 0xff, 0xff, 0xfe, 3, 2, 1, 0]
    );
    assert_eq!(
        &writer.as_bytes()[writer.position() - 6..],
        &[0, 0x61, 0xd8, 0x3d, 0xde, 0x80]
    );
    let mut reader = DataReader::new(writer.into_bytes()).unwrap();
    assert_eq!(reader.read_u16().unwrap(), 0x1234);
    reader.byte_order = ByteOrder::BigEndian;
    assert_eq!(reader.read_i32().unwrap(), -2);
    assert_eq!(reader.read_guid().unwrap(), guid);
    assert_eq!(reader.read_f32().unwrap(), 1.5);
    assert_eq!(reader.read_f64().unwrap(), -2.5);
    assert_eq!(reader.read_datetime().unwrap(), -10);
    reader.encoding = UnicodeEncoding::Utf16BE;
    assert_eq!(reader.read_string(2), Err(StreamError::Encoding));
    assert_eq!(reader.remaining(), 6);
    assert_eq!(reader.read_string(3).unwrap(), "a🚀");
    assert_eq!(reader.remaining(), 0);
    assert_eq!(reader.read_u8(), Err(StreamError::Bounds));
    assert_eq!(reader.read_bytes(usize::MAX), Err(StreamError::Bounds));
    let mut writer = DataWriter::new();
    writer.write_bytes(&vec![0; MAX_STREAM_BYTES]).unwrap();
    assert_eq!(writer.write_u8(1), Err(StreamError::Bounds));
    assert_eq!(writer.position(), MAX_STREAM_BYTES);
}

#[test]
fn deterministic_malformed_payloads() {
    let mut state = 0x9e3779b97f4a7c15u64;
    for length in 0..512 {
        for _ in 0..16 {
            let mut bytes = Vec::with_capacity(length);
            for _ in 0..length {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                bytes.push(state as u8);
            }
            if let Ok(value) = parse(&bytes) {
                assert_eq!(parse(value.stringify().unwrap().as_bytes()).unwrap(), value);
            }
            let text = String::from_utf8_lossy(&bytes);
            let _ = Uri::parse(&text);
            let _ = decode_form(&text);
            let _ = Uri::parse("https://example.org/a/b")
                .unwrap()
                .combine(&text);
        }
    }
}
