// SPDX-License-Identifier: GPL-3.0-or-later
//! Guest streams use the synthetic drive or shared, bounded in-memory bytes.
//! Vtable order and interface identity follow public Windows metadata.
use super::*;
use crate::memory::PROCESS_HEAP;
use crate::services::com_ext::{self, Data, Kind};
use std::sync::{Arc, Mutex};
use xenora_winrt::streams::{ByteOrder, DataReader, DataWriter, StreamError, UnicodeEncoding};
const LIMIT: usize = 16 * 1024 * 1024;
const ACCESS: i32 = 0x80070005u32 as i32;
const ILLEGAL_METHOD: i32 = 0x8000000eu32 as i32;
const BUFFER_SIG: &str = "{905a0fe0-bc53-11df-8c49-001e4fc686da}";
const STREAM_CLASS: &str = "Windows.Storage.Streams.InMemoryRandomAccessStream";
const WRITER_CLASS: &str = "Windows.Storage.Streams.DataWriter";
const READER_CLASS: &str = "Windows.Storage.Streams.DataReader";

#[derive(Clone)]
enum Backing {
    Memory(Arc<Mutex<Vec<u8>>>),
    File(String),
}
#[derive(Clone)]
struct Cursor {
    storage: Backing,
    position: usize,
    read: bool,
    write: bool,
    closed: bool,
}
#[derive(Clone)]
struct Stream(Arc<Mutex<Cursor>>);
struct Writer {
    data: DataWriter,
    stream: Option<(u64, Stream)>,
    closed: bool,
}
struct Reader {
    data: DataReader,
    stream: Option<(u64, Stream)>,
    options: u32,
    closed: bool,
    load_pending: bool,
}
fn get_stream(state: &ServicesState, p: u64) -> Result<Stream, i32> {
    payload::<Stream>(state, p).ok_or(E_INVALIDARG)
}
fn stream_bytes(s: &ServicesState, c: &Cursor) -> Result<Vec<u8>, i32> {
    if c.closed {
        return Err(RO_E_CLOSED);
    }
    match &c.storage {
        Backing::Memory(bytes) => Ok(bytes.lock().expect("stream").clone()),
        Backing::File(key) => {
            let o = s.objects.lock().expect("drive");
            super::storage::require_file(&o, key)?;
            if o.drive_file_len(key).ok_or(ACCESS)? > LIMIT as u64 {
                return Err(E_BOUNDS);
            }
            o.drive_file_bytes(key).ok_or(ACCESS)
        }
    }
}
fn write_stream(s: &ServicesState, stream: &Stream, bytes: &[u8]) -> Result<u32, i32> {
    let mut c = stream.0.lock().expect("stream");
    if c.closed {
        return Err(RO_E_CLOSED);
    }
    if !c.write {
        return Err(ACCESS);
    }
    let end = c
        .position
        .checked_add(bytes.len())
        .filter(|n| *n <= LIMIT)
        .ok_or(E_BOUNDS)?;
    match &c.storage {
        Backing::Memory(data) => {
            let mut d = data.lock().expect("stream data");
            if end > d.len() {
                d.resize(end, 0);
            }
            d[c.position..end].copy_from_slice(bytes);
        }
        Backing::File(key) => {
            let mut o = s.objects.lock().expect("drive");
            super::storage::require_file(&o, key)?;
            if o.drive_write(key, c.position as u64, bytes) != Some(true) {
                return Err(ACCESS);
            }
        }
    }
    c.position = end;
    Ok(bytes.len() as u32)
}
fn flush_cursor(s: &ServicesState, c: &Cursor) -> Result<(), i32> {
    if c.closed {
        return Err(RO_E_CLOSED);
    }
    if !c.write {
        return Err(ACCESS);
    }
    if let Backing::File(key) = &c.storage {
        let o = s.objects.lock().expect("drive");
        super::storage::require_file(&o, key)?;
        if key.starts_with("p:\\") {
            o.package_commit(key)
                .map_err(|code| (0x80070000 | code) as i32)?;
        }
    }
    Ok(())
}
fn read_stream(s: &ServicesState, stream: &Stream, count: usize) -> Result<Vec<u8>, i32> {
    let mut c = stream.0.lock().expect("stream");
    if !c.read {
        return Err(ACCESS);
    }
    let data = stream_bytes(s, &c)?;
    let start = c.position.min(data.len());
    let end = start.saturating_add(count).min(data.len());
    c.position += end - start;
    Ok(data[start..end].to_vec())
}
fn stream_object(
    s: &ServicesState,
    m: &mut GuestMemory,
    c: Cursor,
    class: &'static str,
) -> Result<u64, i32> {
    create(
        s,
        m,
        class,
        &[RANDOM, INPUT, OUTPUT, CLOSE],
        Stream(Arc::new(Mutex::new(c))),
    )
}
pub(super) fn open_file(
    s: &ServicesState,
    m: &mut GuestMemory,
    key: String,
    write: bool,
) -> Result<u64, i32> {
    let o = s.objects.lock().expect("drive");
    super::storage::require_file(&o, &key)?;
    if o.drive_file_len(&key).ok_or(ACCESS)? > LIMIT as u64 || write && o.drive_is_readonly(&key) {
        return Err(ACCESS);
    }
    drop(o);
    stream_object(
        s,
        m,
        Cursor {
            storage: Backing::File(key),
            position: 0,
            read: true,
            write,
            closed: false,
        },
        "Windows.Storage.Streams.RandomAccessStream",
    )
}
pub(super) fn create_buffer(
    s: &ServicesState,
    m: &mut GuestMemory,
    bytes: &[u8],
) -> Result<u64, i32> {
    if bytes.len() > LIMIT {
        return Err(E_BOUNDS);
    }
    let capacity = bytes.len() as u32;
    let base = m
        .map_heap_allocation(PROCESS_HEAP, bytes.len().max(1))
        .map_err(|_| E_OUTOFMEMORY)?;
    if m.write_bytes(base, bytes).is_err() {
        m.release_heap_allocation(PROCESS_HEAP, base);
        return Err(E_POINTER);
    }
    let result = com_ext::create_object(
        s,
        m,
        Kind::Buffer,
        Data::Buffer {
            base,
            length: capacity,
            capacity,
        },
    );
    match result {
        Ok(p) if p != 0 => {
            com_ext::mark_public_winrt(s, p);
            Ok(p)
        }
        _ => {
            m.release_heap_allocation(PROCESS_HEAP, base);
            Err(E_OUTOFMEMORY)
        }
    }
}
pub(super) fn buffer_bytes(
    s: &ServicesState,
    m: &GuestMemory,
    address: u64,
) -> Result<Vec<u8>, i32> {
    let Some((_, Data::Buffer { base, length, .. })) = com_ext::object_data(s, address) else {
        return Err(E_INVALIDARG);
    };
    if length as usize > LIMIT {
        return Err(E_BOUNDS);
    }
    let mut bytes = vec![0; length as usize];
    m.read_bytes(base, &mut bytes).map_err(|_| E_POINTER)?;
    Ok(bytes)
}
fn out(m: &mut GuestMemory, address: u64, r: Result<u64, i32>) -> Outcome<i32> {
    match r {
        Ok(p) => write_out(m, address, p),
        Err(e) => Ok(e),
    }
}
fn complete(
    s: &ServicesState,
    m: &mut GuestMemory,
    address: u64,
    sig: &str,
    r: Result<AsyncResult, i32>,
) -> Outcome<i32> {
    let op = async_operation(s, m, sig, r.unwrap_or_else(AsyncResult::Error));
    out(m, address, op)
}
macro_rules! hr {
    ($v:expr) => {
        match $v {
            Ok(v) => v,
            Err(e) => return Ok(e),
        }
    };
}
macro_rules! method {($name:ident,$s:ident,$a:ident,$m:ident,$b:block)=>{fn $name($s:&Arc<ServicesState>,$a:&Win64Args,_:&mut CpuState,$m:&mut GuestMemory)->Outcome<i32>$b};}
fn u32_out(m: &mut GuestMemory, p: u64, v: u32) -> Outcome<i32> {
    if p == 0 {
        return Ok(E_POINTER);
    }
    m.write_u32(p, v).map_err(fault)?;
    Ok(S_OK)
}
fn bool_out(m: &mut GuestMemory, p: u64, v: bool) -> Outcome<i32> {
    if p == 0 {
        return Ok(E_POINTER);
    }
    m.write_u8(p, u8::from(v)).map_err(fault)?;
    Ok(S_OK)
}
method!(size, s, a, m, {
    let stream = hr!(get_stream(s, a.rcx));
    let bytes = hr!(stream_bytes(s, &stream.0.lock().expect("stream")));
    write_out(m, a.rdx, bytes.len() as u64)
});
method!(position, s, a, m, {
    let stream = hr!(get_stream(s, a.rcx));
    let c = stream.0.lock().expect("stream");
    if c.closed {
        return Ok(RO_E_CLOSED);
    }
    write_out(m, a.rdx, c.position as u64)
});
method!(seek, s, a, _m, {
    if a.rdx > LIMIT as u64 {
        return Ok(E_BOUNDS);
    }
    let stream = hr!(get_stream(s, a.rcx));
    let mut c = stream.0.lock().expect("stream");
    if c.closed {
        return Ok(RO_E_CLOSED);
    }
    c.position = a.rdx as usize;
    Ok(S_OK)
});
method!(resize, s, a, _m, {
    if a.rdx > LIMIT as u64 {
        return Ok(E_BOUNDS);
    }
    let stream = hr!(get_stream(s, a.rcx));
    let c = stream.0.lock().expect("stream");
    if c.closed {
        return Ok(RO_E_CLOSED);
    }
    if !c.write {
        return Ok(ACCESS);
    }
    let size = a.rdx as usize;
    match &c.storage {
        Backing::Memory(data) => data.lock().expect("stream data").resize(size, 0),
        Backing::File(key) => {
            let mut o = s.objects.lock().expect("drive");
            hr!(super::storage::require_file(&o, key));
            let Some(old) = o.drive_file_len(key) else {
                return Ok(ACCESS);
            };
            if size as u64 >= old {
                if size as u64 > old && o.drive_write(key, (size - 1) as u64, &[0]) != Some(true) {
                    return Ok(ACCESS);
                }
            } else {
                let Some(mut data) = o.drive_file_bytes(key) else {
                    return Ok(ACCESS);
                };
                data.truncate(size);
                if !o.drive_truncate(key) || o.drive_write(key, 0, &data) != Some(true) {
                    return Ok(ACCESS);
                }
            }
        }
    }
    Ok(S_OK)
});
fn at(
    s: &ServicesState,
    m: &mut GuestMemory,
    this: u64,
    position: Option<usize>,
    kind: Option<[u8; 16]>,
) -> Result<u64, i32> {
    let stream = get_stream(s, this)?;
    let mut c = stream.0.lock().expect("stream").clone();
    if c.closed {
        return Err(RO_E_CLOSED);
    }
    if let Backing::File(key) = &c.storage {
        let o = s.objects.lock().expect("drive");
        super::storage::require_file(&o, key)?;
    }
    if let Some(p) = position {
        if p > LIMIT {
            return Err(E_BOUNDS);
        }
        c.position = p;
    }
    if kind == Some(INPUT.iid) && !c.read || kind == Some(OUTPUT.iid) && !c.write {
        return Err(ACCESS);
    }
    let p = stream_object(s, m, c, STREAM_CLASS)?;
    if let Some(id) = kind {
        let q = query(s, p, id).ok_or(E_NOINTERFACE)?;
        release(s, m, p).map_err(|_| E_INVALIDARG)?;
        Ok(q)
    } else {
        Ok(p)
    }
}
method!(input_at, s, a, m, {
    let r = at(s, m, a.rcx, Some(a.rdx as usize), Some(INPUT.iid));
    out(m, a.r8, r)
});
method!(output_at, s, a, m, {
    let r = at(s, m, a.rcx, Some(a.rdx as usize), Some(OUTPUT.iid));
    out(m, a.r8, r)
});
method!(clone_stream, s, a, m, {
    let r = at(s, m, a.rcx, None, None);
    out(m, a.rdx, r)
});
method!(can_read, s, a, m, {
    let stream = hr!(get_stream(s, a.rcx));
    let c = stream.0.lock().expect("stream");
    bool_out(m, a.rdx, c.read && !c.closed)
});
method!(can_write, s, a, m, {
    let stream = hr!(get_stream(s, a.rcx));
    let c = stream.0.lock().expect("stream");
    bool_out(m, a.rdx, c.write && !c.closed)
});
method!(close_stream, s, a, _m, {
    if let Some(stream) = payload::<Stream>(s, a.rcx) {
        let mut c = stream.0.lock().expect("stream");
        if c.closed {
            return Ok(S_OK);
        }
        if c.write {
            hr!(flush_cursor(s, &c));
        }
        c.closed = true;
        return Ok(S_OK);
    }
    let mut r = lock(s);
    if let Some(writer) = r.get_mut::<Writer>(a.rcx) {
        writer.closed = true;
        return Ok(S_OK);
    }
    if let Some(reader) = r.get_mut::<Reader>(a.rcx) {
        reader.closed = true;
        return Ok(S_OK);
    }
    Ok(E_INVALIDARG)
});
method!(read_async, s, a, m, {
    let address = a.get(4, m).map_err(fault)?;
    let stream = hr!(get_stream(s, a.rcx));
    let Some((_, Data::Buffer { capacity, .. })) = com_ext::object_data(s, a.rdx) else {
        return Ok(E_INVALIDARG);
    };
    let count = a.r8 as u32;
    if count > capacity || count as usize > LIMIT {
        return Ok(E_BOUNDS);
    }
    let r = read_stream(s, &stream, count as usize)
        .and_then(|bytes| com_ext::buffer_set_bytes(s, m, a.rdx, &bytes))
        .and_then(|()| {
            if com_ext::addref_object(s, a.rdx).unwrap_or(false) {
                Ok(AsyncResult::Object(a.rdx))
            } else {
                Err(E_INVALIDARG)
            }
        });
    let operation = async_progress(s, m, BUFFER_SIG, "u4", r.unwrap_or_else(AsyncResult::Error));
    out(m, address, operation)
});
method!(write_async, s, a, m, {
    let stream = hr!(get_stream(s, a.rcx));
    let r = buffer_bytes(s, m, a.rdx)
        .and_then(|b| write_stream(s, &stream, &b))
        .map(AsyncResult::U32);
    let operation = async_progress(s, m, "u4", "u4", r.unwrap_or_else(AsyncResult::Error));
    out(m, a.r8, operation)
});
method!(flush_async, s, a, m, {
    let stream = hr!(get_stream(s, a.rcx));
    let c = stream.0.lock().expect("stream");
    let r = flush_cursor(s, &c).map(|()| AsyncResult::Bool(true));
    complete(s, m, a.rdx, "b1", r)
});
fn writer(s: &ServicesState, m: &mut GuestMemory, stream: Option<u64>) -> Result<u64, i32> {
    let stream = stream
        .map(|p| get_stream(s, p).map(|v| (p, v)))
        .transpose()?;
    let p = create(
        s,
        m,
        WRITER_CLASS,
        &[WRITER, CLOSE],
        Writer {
            data: DataWriter::new(),
            stream: stream.clone(),
            closed: false,
        },
    )?;
    if let Some((address, _)) = stream {
        addref(s, address).ok_or(E_INVALIDARG)?;
        lock(s).own(p, vec![address]);
    }
    Ok(p)
}
fn reader(
    s: &ServicesState,
    m: &mut GuestMemory,
    stream: Option<u64>,
    bytes: Vec<u8>,
) -> Result<u64, i32> {
    let stream = stream
        .map(|p| get_stream(s, p).map(|v| (p, v)))
        .transpose()?;
    let data = DataReader::new(bytes).map_err(|_| E_BOUNDS)?;
    let p = create(
        s,
        m,
        READER_CLASS,
        &[READER, CLOSE],
        Reader {
            data,
            stream: stream.clone(),
            options: 0,
            closed: false,
            load_pending: false,
        },
    )?;
    if let Some((address, _)) = stream {
        addref(s, address).ok_or(E_INVALIDARG)?;
        lock(s).own(p, vec![address]);
    }
    Ok(p)
}
method!(new_writer, s, a, m, {
    let r = writer(s, m, Some(a.rdx));
    out(m, a.r8, r)
});
method!(new_reader, s, a, m, {
    let r = reader(s, m, Some(a.rdx), Vec::new());
    out(m, a.r8, r)
});
method!(from_buffer, s, a, m, {
    let b = hr!(buffer_bytes(s, m, a.rdx));
    let r = reader(s, m, None, b);
    out(m, a.r8, r)
});
fn writer_mut<T>(
    s: &ServicesState,
    p: u64,
    f: impl FnOnce(&mut Writer) -> Result<T, i32>,
) -> Result<T, i32> {
    let mut rt = lock(s);
    let w = rt.get_mut::<Writer>(p).ok_or(E_INVALIDARG)?;
    if w.closed {
        return Err(RO_E_CLOSED);
    }
    f(w)
}
fn reader_mut<T>(
    s: &ServicesState,
    p: u64,
    f: impl FnOnce(&mut Reader) -> Result<T, i32>,
) -> Result<T, i32> {
    let mut rt = lock(s);
    let r = rt.get_mut::<Reader>(p).ok_or(E_INVALIDARG)?;
    if r.closed {
        return Err(RO_E_CLOSED);
    }
    f(r)
}
fn stream_error(error: StreamError) -> i32 {
    match error {
        StreamError::Bounds => E_BOUNDS,
        StreamError::Encoding => E_INVALIDARG,
    }
}
fn order(v: u32) -> Result<ByteOrder, i32> {
    match v {
        0 => Ok(ByteOrder::LittleEndian),
        1 => Ok(ByteOrder::BigEndian),
        _ => Err(E_INVALIDARG),
    }
}
fn encoding(v: u32) -> Result<UnicodeEncoding, i32> {
    match v {
        0 => Ok(UnicodeEncoding::Utf8),
        1 => Ok(UnicodeEncoding::Utf16LE),
        2 => Ok(UnicodeEncoding::Utf16BE),
        _ => Err(E_INVALIDARG),
    }
}
fn encoding_value(v: UnicodeEncoding) -> u32 {
    match v {
        UnicodeEncoding::Utf8 => 0,
        UnicodeEncoding::Utf16LE => 1,
        UnicodeEncoding::Utf16BE => 2,
    }
}
fn order_value(v: ByteOrder) -> u32 {
    match v {
        ByteOrder::LittleEndian => 0,
        ByteOrder::BigEndian => 1,
    }
}
method!(get_unstored, s, a, m, {
    let len = hr!(writer_mut(s, a.rcx, |w| Ok(w.data.as_bytes().len() as u32)));
    u32_out(m, a.rdx, len)
});
method!(get_unconsumed, s, a, m, {
    let len = hr!(reader_mut(s, a.rcx, |r| Ok(r.data.remaining() as u32)));
    u32_out(m, a.rdx, len)
});
method!(writer_get_order, s, a, m, {
    let val = hr!(writer_mut(s, a.rcx, |w| Ok(order_value(w.data.byte_order))));
    u32_out(m, a.rdx, val)
});
method!(writer_put_order, s, a, _m, {
    let val = hr!(order(a.rdx as u32));
    hr!(writer_mut(s, a.rcx, |w| {
        w.data.byte_order = val;
        Ok(())
    }));
    Ok(S_OK)
});
method!(reader_get_order, s, a, m, {
    let val = hr!(reader_mut(s, a.rcx, |r| Ok(order_value(r.data.byte_order))));
    u32_out(m, a.rdx, val)
});
method!(reader_put_order, s, a, _m, {
    let val = hr!(order(a.rdx as u32));
    hr!(reader_mut(s, a.rcx, |r| {
        r.data.byte_order = val;
        Ok(())
    }));
    Ok(S_OK)
});
method!(writer_get_encoding, s, a, m, {
    let val = hr!(writer_mut(s, a.rcx, |w| Ok(encoding_value(
        w.data.encoding
    ))));
    u32_out(m, a.rdx, val)
});
method!(writer_put_encoding, s, a, _m, {
    let val = hr!(encoding(a.rdx as u32));
    hr!(writer_mut(s, a.rcx, |w| {
        w.data.encoding = val;
        Ok(())
    }));
    Ok(S_OK)
});
method!(reader_get_encoding, s, a, m, {
    let val = hr!(reader_mut(s, a.rcx, |r| Ok(encoding_value(
        r.data.encoding
    ))));
    u32_out(m, a.rdx, val)
});
method!(reader_put_encoding, s, a, _m, {
    let val = hr!(encoding(a.rdx as u32));
    hr!(reader_mut(s, a.rcx, |r| {
        r.data.encoding = val;
        Ok(())
    }));
    Ok(S_OK)
});
method!(reader_get_options, s, a, m, {
    let val = hr!(reader_mut(s, a.rcx, |r| Ok(r.options)));
    u32_out(m, a.rdx, val)
});
method!(reader_put_options, s, a, _m, {
    if a.rdx > 3 {
        return Ok(E_INVALIDARG);
    }
    hr!(reader_mut(s, a.rcx, |r| {
        r.options = a.rdx as u32;
        Ok(())
    }));
    Ok(S_OK)
});
macro_rules! scalar {
    ($w:ident,$r:ident,$ty:ty,$write:ident,$read:ident) => {
        method!($w, s, a, _m, {
            hr!(writer_mut(s, a.rcx, |w| w
                .data
                .$write(a.rdx as $ty)
                .map_err(|_| E_BOUNDS)));
            Ok(S_OK)
        });
        method!($r, s, a, m, {
            if a.rdx == 0 || m.check_write(a.rdx, std::mem::size_of::<$ty>()).is_err() {
                return Ok(E_POINTER);
            }
            let value = hr!(reader_mut(s, a.rcx, |r| r
                .data
                .$read()
                .map_err(|_| E_BOUNDS)));
            m.write_bytes(a.rdx, &value.to_le_bytes()).map_err(fault)?;
            Ok(S_OK)
        });
    };
}
scalar!(write_u8, read_u8, u8, write_u8, read_u8);
scalar!(write_i16, read_i16, i16, write_i16, read_i16);
scalar!(write_i32, read_i32, i32, write_i32, read_i32);
scalar!(write_i64, read_i64, i64, write_i64, read_i64);
scalar!(write_u16, read_u16, u16, write_u16, read_u16);
scalar!(write_u32, read_u32, u32, write_u32, read_u32);
scalar!(write_u64, read_u64, u64, write_u64, read_u64);
fn write_f32(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    c: &mut CpuState,
    _: &mut GuestMemory,
) -> Outcome<i32> {
    hr!(writer_mut(s, a.rcx, |w| w
        .data
        .write_f32(f32::from_bits(c.xmm[1] as u32))
        .map_err(|_| E_BOUNDS)));
    Ok(S_OK)
}
fn write_f64(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    c: &mut CpuState,
    _: &mut GuestMemory,
) -> Outcome<i32> {
    hr!(writer_mut(s, a.rcx, |w| w
        .data
        .write_f64(f64::from_bits(c.xmm[1] as u64))
        .map_err(|_| E_BOUNDS)));
    Ok(S_OK)
}
method!(read_f32, s, a, m, {
    if a.rdx == 0 || m.check_write(a.rdx, 4).is_err() {
        return Ok(E_POINTER);
    }
    let val = hr!(reader_mut(s, a.rcx, |r| r
        .data
        .read_f32()
        .map_err(|_| E_BOUNDS)));
    u32_out(m, a.rdx, val.to_bits())
});
method!(read_f64, s, a, m, {
    if a.rdx == 0 || m.check_write(a.rdx, 8).is_err() {
        return Ok(E_POINTER);
    }
    let val = hr!(reader_mut(s, a.rcx, |r| r
        .data
        .read_f64()
        .map_err(|_| E_BOUNDS)));
    write_out(m, a.rdx, val.to_bits())
});
method!(write_guid, s, a, m, {
    let mut value = [0; 16];
    m.read_bytes(a.rdx, &mut value).map_err(fault)?;
    hr!(writer_mut(s, a.rcx, |w| w
        .data
        .write_guid(value)
        .map_err(|_| E_BOUNDS)));
    Ok(S_OK)
});
method!(read_guid, s, a, m, {
    if a.rdx == 0 || m.check_write(a.rdx, 16).is_err() {
        return Ok(E_POINTER);
    }
    let value = hr!(reader_mut(s, a.rcx, |r| r
        .data
        .read_guid()
        .map_err(|_| E_BOUNDS)));
    m.write_bytes(a.rdx, &value).map_err(fault)?;
    Ok(S_OK)
});
method!(write_bytes, s, a, m, {
    let len = a.rdx as u32 as usize;
    if len > LIMIT {
        return Ok(E_BOUNDS);
    }
    let mut b = vec![0; len];
    m.read_bytes(a.r8, &mut b).map_err(fault)?;
    hr!(writer_mut(s, a.rcx, |w| w
        .data
        .write_bytes(&b)
        .map_err(|_| E_BOUNDS)));
    Ok(S_OK)
});
method!(read_bytes, s, a, m, {
    let len = a.rdx as u32 as usize;
    if len > LIMIT {
        return Ok(E_BOUNDS);
    }
    if len != 0 && (a.r8 == 0 || m.check_write(a.r8, len).is_err()) {
        return Ok(E_POINTER);
    }
    let b = hr!(reader_mut(s, a.rcx, |r| r
        .data
        .read_bytes(len)
        .map_err(|_| E_BOUNDS)));
    m.write_bytes(a.r8, &b).map_err(fault)?;
    Ok(S_OK)
});
method!(write_buffer, s, a, m, {
    let b = hr!(buffer_bytes(s, m, a.rdx));
    hr!(writer_mut(s, a.rcx, |w| w
        .data
        .write_bytes(&b)
        .map_err(|_| E_BOUNDS)));
    Ok(S_OK)
});
method!(write_buffer_range, s, a, m, {
    let bytes = hr!(buffer_bytes(s, m, a.rdx));
    let start = a.r8 as u32 as usize;
    let count = a.r9 as u32 as usize;
    let range = hr!(start
        .checked_add(count)
        .and_then(|end| bytes.get(start..end))
        .ok_or(E_BOUNDS));
    hr!(writer_mut(s, a.rcx, |w| w
        .data
        .write_bytes(range)
        .map_err(stream_error)));
    Ok(S_OK)
});
method!(read_buffer, s, a, m, {
    if a.r8 == 0 || m.check_write(a.r8, 8).is_err() {
        return Ok(E_POINTER);
    }
    let p = reader_mut(s, a.rcx, |r| {
        let before = r.data.position();
        let bytes = r
            .data
            .read_bytes(a.rdx as u32 as usize)
            .map_err(stream_error)?;
        let result = create_buffer(s, m, &bytes);
        if result.is_err() {
            r.data.seek(before).map_err(stream_error)?;
        }
        result
    });
    super::foundation::out_object(s, m, a.r8, p)
});
method!(write_string, s, a, m, {
    if a.r8 == 0 || m.check_write(a.r8, 4).is_err() {
        return Ok(E_POINTER);
    }
    let text = hr!(string(s, m, a.rdx));
    let len = hr!(writer_mut(s, a.rcx, |w| w
        .data
        .write_string(&text)
        .map_err(|_| E_BOUNDS)));
    u32_out(m, a.r8, len as u32)
});
method!(measure_string, s, a, m, {
    let text = hr!(string(s, m, a.rdx));
    let len = hr!(writer_mut(s, a.rcx, |w| w
        .data
        .measure_string(&text)
        .map_err(|_| E_BOUNDS)));
    u32_out(m, a.r8, len as u32)
});
method!(read_string, s, a, m, {
    if a.r8 == 0 || m.check_write(a.r8, 8).is_err() {
        return Ok(E_POINTER);
    }
    let h = reader_mut(s, a.rcx, |r| {
        let before = r.data.position();
        let text = r
            .data
            .read_string(a.rdx as u32 as usize)
            .map_err(stream_error)?;
        let result = hstring(s, m, &text);
        if result.is_err() {
            r.data.seek(before).map_err(stream_error)?;
        }
        result
    });
    out(m, a.r8, h)
});
method!(store, s, a, m, {
    let (stream, bytes) = hr!(writer_mut(s, a.rcx, |w| Ok((
        w.stream.clone(),
        w.data.as_bytes().to_vec()
    ))));
    let r = if let Some((_, stream)) = stream {
        write_stream(s, &stream, &bytes).map(AsyncResult::U32)
    } else {
        Err(E_INVALIDARG)
    };
    if r.is_ok() {
        hr!(writer_mut(s, a.rcx, |w| {
            let mut replacement = DataWriter::new();
            replacement.byte_order = w.data.byte_order;
            replacement.encoding = w.data.encoding;
            w.data = replacement;
            Ok(())
        }));
    }
    complete(s, m, a.rdx, "u4", r)
});
method!(writer_flush, s, a, m, {
    let stream = writer_mut(s, a.rcx, |w| {
        w.stream
            .clone()
            .map(|(_, stream)| stream)
            .ok_or(E_INVALIDARG)
    });
    let result = stream
        .and_then(|stream| flush_cursor(s, &stream.0.lock().expect("stream")))
        .map(|()| AsyncResult::Bool(true));
    complete(s, m, a.rdx, "b1", result)
});
// One outstanding LoadAsync per reader. Reserving a load retains its reader;
// the operation owns that reference until publication, cancellation or release.
#[derive(Clone, Copy)]
pub(super) struct PendingLoad {
    pub(super) reader: u64,
    requested: usize,
}
impl PendingLoad {
    fn reserve(s: &ServicesState, reader: u64, requested: usize) -> Result<Self, i32> {
        let mut rt = lock(s);
        let object = rt.object_mut(reader).ok_or(E_INVALIDARG)?;
        let r = object
            .payload
            .downcast_mut::<Reader>()
            .ok_or(E_INVALIDARG)?;
        if r.closed {
            return Err(RO_E_CLOSED);
        }
        if r.load_pending {
            return Err(ILLEGAL_METHOD);
        }
        if r.stream.is_none() {
            return Err(E_INVALIDARG);
        }
        if requested > LIMIT.saturating_sub(r.data.remaining()) {
            return Err(E_BOUNDS);
        }
        object.refs = object.refs.checked_add(1).ok_or(E_OUTOFMEMORY)?;
        r.load_pending = true;
        Ok(Self { reader, requested })
    }
    pub(super) fn abandon(self, rt: &mut System) {
        if let Some(r) = rt.get_mut::<Reader>(self.reader) {
            r.load_pending = false;
        }
    }
    pub(super) fn finish(self, s: &ServicesState, rt: &mut System) -> AsyncResult {
        let result = (|| -> Result<AsyncResult, i32> {
            let r = rt.get_mut::<Reader>(self.reader).ok_or(E_INVALIDARG)?;
            r.load_pending = false;
            if r.closed {
                return Err(RO_E_CLOSED);
            }
            let (_, stream) = r.stream.as_ref().ok_or(E_INVALIDARG)?;
            let mut cursor = stream.0.lock().expect("stream");
            if !cursor.read {
                return Err(ACCESS);
            }
            let bytes = stream_bytes(s, &cursor)?;
            let start = cursor.position.min(bytes.len());
            let end = start.saturating_add(self.requested).min(bytes.len());
            let loaded = end - start;
            let remaining = r.data.remaining();
            if remaining.checked_add(loaded).is_none_or(|n| n > LIMIT) {
                return Err(E_BOUNDS);
            }
            let mut data = r.data.as_bytes()[r.data.position()..].to_vec();
            data.extend_from_slice(&bytes[start..end]);
            let mut replacement = DataReader::new(data).map_err(|_| E_BOUNDS)?;
            replacement.byte_order = r.data.byte_order;
            replacement.encoding = r.data.encoding;
            // Publish both the reader bytes and stream cursor only after all
            // validation succeeded, while the reader and cursor are locked.
            r.data = replacement;
            cursor.position += loaded;
            Ok(AsyncResult::U32(loaded as u32))
        })();
        result.unwrap_or_else(AsyncResult::Error)
    }
}
method!(load, s, a, m, {
    if a.r8 == 0 {
        return Ok(E_POINTER);
    }
    m.write_u64(a.r8, 0).map_err(fault)?;
    let pending = hr!(PendingLoad::reserve(s, a.rcx, a.rdx as u32 as usize));
    let op = hr!(async_deferred(s, m, "u4", pending));
    if let Err(e) = m.write_u64(a.r8, op) {
        release(s, m, op)?;
        return Err(fault(e));
    }
    Ok(S_OK)
});
method!(writer_detach_buffer, s, a, m, {
    let b = hr!(writer_mut(s, a.rcx, |w| Ok(w.data.as_bytes().to_vec())));
    let p = hr!(create_buffer(s, m, &b));
    hr!(writer_mut(s, a.rcx, |w| {
        let mut replacement = DataWriter::new();
        replacement.byte_order = w.data.byte_order;
        replacement.encoding = w.data.encoding;
        w.data = replacement;
        Ok(())
    }));
    write_out(m, a.rdx, p)
});
method!(reader_detach_buffer, s, a, m, {
    let b = hr!(reader_mut(s, a.rcx, |r| r
        .data
        .read_bytes(r.data.remaining())
        .map_err(|_| E_BOUNDS)));
    let p = create_buffer(s, m, &b);
    out(m, a.rdx, p)
});
method!(writer_detach_stream, s, a, m, {
    let address = hr!(writer_mut(s, a.rcx, |w| w
        .stream
        .take()
        .map(|(p, _)| p)
        .ok_or(E_INVALIDARG)));
    lock(s).own(a.rcx, Vec::new());
    let p = hr!(query(s, address, OUTPUT.iid).ok_or(E_INVALIDARG));
    release(s, m, address)?;
    write_out(m, a.rdx, p)
});
method!(reader_detach_stream, s, a, m, {
    let address = hr!(reader_mut(s, a.rcx, |r| {
        if r.load_pending {
            return Err(ILLEGAL_METHOD);
        }
        r.stream.take().map(|(p, _)| p).ok_or(E_INVALIDARG)
    }));
    lock(s).own(a.rcx, Vec::new());
    let p = hr!(query(s, address, INPUT.iid).ok_or(E_INVALIDARG));
    release(s, m, address)?;
    write_out(m, a.rdx, p)
});
macro_rules! iface{($name:ident,$iid:expr,$($label:literal=>$method:ident),* $(,)?)=>{const $name:Interface=Interface{iid:$iid,methods:&[$(($label,$method)),*]};};}
iface!(CLOSE,guid(0x30d5a829,0x7fa4,0x4026,[0x83,0xbb,0xd7,0x5b,0xae,0x4e,0xa9,0x9e]),"StorageStreamClose"=>close_stream);
iface!(RANDOM,guid(0x905a0fe1,0xbc53,0x11df,[0x8c,0x49,0,0x1e,0x4f,0xc6,0x86,0xda]),"RandomStreamSize"=>size,"RandomStreamResize"=>resize,"RandomStreamGetInput"=>input_at,"RandomStreamGetOutput"=>output_at,"RandomStreamPosition"=>position,"RandomStreamSeek"=>seek,"RandomStreamClone"=>clone_stream,"RandomStreamCanRead"=>can_read,"RandomStreamCanWrite"=>can_write);
iface!(INPUT,guid(0x905a0fe2,0xbc53,0x11df,[0x8c,0x49,0,0x1e,0x4f,0xc6,0x86,0xda]),"InputStreamRead"=>read_async);
iface!(OUTPUT,guid(0x905a0fe6,0xbc53,0x11df,[0x8c,0x49,0,0x1e,0x4f,0xc6,0x86,0xda]),"OutputStreamWrite"=>write_async,"OutputStreamFlush"=>flush_async);
iface!(WRITER_FACTORY,guid(0x338c67c2,0x8b84,0x4c2b,[0x9c,0x50,0x7b,0x87,0x67,0x84,0x7a,0x1f]),"CreateDataWriter"=>new_writer);
iface!(READER_FACTORY,guid(0xd7527847,0x57da,0x4e15,[0x91,0x4c,0x06,0x80,0x66,0x99,0xa0,0x98]),"CreateDataReader"=>new_reader);
iface!(READER_STATIC,guid(0x11fcbfc8,0xf93a,0x471b,[0xb1,0x21,0xf3,0x79,0xe3,0x49,0x31,0x3c]),"DataReaderFromBuffer"=>from_buffer);
iface!(WRITER,guid(0x64b89265,0xd341,0x4922,[0xb3,0x8a,0xdd,0x4a,0xf8,0x80,0x8c,0x4e]),
"DataWriterLength"=>get_unstored,"DataWriterGetEncoding"=>writer_get_encoding,"DataWriterPutEncoding"=>writer_put_encoding,"DataWriterGetOrder"=>writer_get_order,"DataWriterPutOrder"=>writer_put_order,"DataWriterByte"=>write_u8,"DataWriterBytes"=>write_bytes,"DataWriterBuffer"=>write_buffer,"DataWriterBufferRange"=>write_buffer_range,"DataWriterBoolean"=>write_u8,"DataWriterGuid"=>write_guid,"DataWriterInt16"=>write_i16,"DataWriterInt32"=>write_i32,"DataWriterInt64"=>write_i64,"DataWriterUInt16"=>write_u16,"DataWriterUInt32"=>write_u32,"DataWriterUInt64"=>write_u64,"DataWriterSingle"=>write_f32,"DataWriterDouble"=>write_f64,"DataWriterDateTime"=>write_i64,"DataWriterTimeSpan"=>write_i64,"DataWriterString"=>write_string,"DataWriterMeasure"=>measure_string,"DataWriterStore"=>store,"DataWriterFlush"=>writer_flush,"DataWriterDetachBuffer"=>writer_detach_buffer,"DataWriterDetachStream"=>writer_detach_stream);
iface!(READER,guid(0xe2b50029,0xb4c1,0x4314,[0xa4,0xb8,0xfb,0x81,0x3a,0x2f,0x27,0x5e]),
"DataReaderLength"=>get_unconsumed,"DataReaderGetEncoding"=>reader_get_encoding,"DataReaderPutEncoding"=>reader_put_encoding,"DataReaderGetOrder"=>reader_get_order,"DataReaderPutOrder"=>reader_put_order,"DataReaderGetOptions"=>reader_get_options,"DataReaderPutOptions"=>reader_put_options,"DataReaderByte"=>read_u8,"DataReaderBytes"=>read_bytes,"DataReaderBuffer"=>read_buffer,"DataReaderBoolean"=>read_u8,"DataReaderGuid"=>read_guid,"DataReaderInt16"=>read_i16,"DataReaderInt32"=>read_i32,"DataReaderInt64"=>read_i64,"DataReaderUInt16"=>read_u16,"DataReaderUInt32"=>read_u32,"DataReaderUInt64"=>read_u64,"DataReaderSingle"=>read_f32,"DataReaderDouble"=>read_f64,"DataReaderString"=>read_string,"DataReaderDateTime"=>read_i64,"DataReaderTimeSpan"=>read_i64,"DataReaderLoad"=>load,"DataReaderDetachBuffer"=>reader_detach_buffer,"DataReaderDetachStream"=>reader_detach_stream);
const INTERFACES: &[Interface] = &[
    CLOSE,
    RANDOM,
    INPUT,
    OUTPUT,
    WRITER_FACTORY,
    READER_FACTORY,
    READER_STATIC,
    WRITER,
    READER,
];
pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    register_methods(registry, state, INTERFACES);
}
pub(super) fn factory(
    s: &ServicesState,
    m: &mut GuestMemory,
    class: &str,
) -> Option<Result<u64, i32>> {
    match class {
        WRITER_CLASS => Some(create(
            s,
            m,
            WRITER_CLASS,
            &[WRITER_FACTORY, factory_interface()],
            (),
        )),
        READER_CLASS => Some(create(
            s,
            m,
            READER_CLASS,
            &[READER_FACTORY, READER_STATIC],
            (),
        )),
        STREAM_CLASS => Some(create(s, m, STREAM_CLASS, &[factory_interface()], ())),
        _ => None,
    }
}
pub(super) fn activate(
    s: &ServicesState,
    m: &mut GuestMemory,
    class: &str,
) -> Option<Result<u64, i32>> {
    match class {
        STREAM_CLASS => Some(stream_object(
            s,
            m,
            Cursor {
                storage: Backing::Memory(Arc::new(Mutex::new(Vec::new()))),
                position: 0,
                read: true,
                write: true,
                closed: false,
            },
            STREAM_CLASS,
        )),
        WRITER_CLASS => Some(writer(s, m, None)),
        READER_CLASS => Some(Err(E_NOTIMPL)),
        _ => None,
    }
}
