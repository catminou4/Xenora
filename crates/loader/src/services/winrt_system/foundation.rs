// SPDX-License-Identifier: GPL-3.0-or-later
//! Public Windows.Foundation object contracts and URI/form adapters.
use super::*;
use crate::runtime::ServiceContext;
use xenora_winrt::uri::{Uri, decode_form};

const PROPERTY: &str = "Windows.Foundation.PropertyValue";
const PROPERTY_SET: &str = "Windows.Foundation.Collections.PropertySet";
const URI: &str = "Windows.Foundation.Uri";
const DECODER: &str = "Windows.Foundation.WwwFormUrlDecoder";
const ENTRY: &str = "Windows.Foundation.WwwFormUrlDecoderEntry";
const PROPERTY_IID: &str = "4bd682dd-7554-40e9-9a9b-82654ede7e62";
const PROPERTY_STATICS_IID: &str = "629bdbc8-d932-4ff4-96b9-8d96c5c1e858";
const URI_IID: &str = "9e365e57-48b2-4160-956f-c7385120bbfc";
const URI_FACTORY_IID: &str = "44a9796f-723e-4fdf-a218-033e75b0c084";
const DECODER_IID: &str = "d45a0451-f225-4542-9296-0e1df5d254df";
const DECODER_FACTORY_IID: &str = "5b8c6b3d-24ae-41b5-a1bf-f0c3d544845b";
const ENTRY_IID: &str = "125e7431-f678-4e8e-b670-20a9b06c512d";
const ENTRY_SIGNATURE: &str = "{125e7431-f678-4e8e-b670-20a9b06c512d}";
const TYPE_MISMATCH: i32 = 0x80028ca0u32 as i32;
const MAX_ARRAY: usize = 16384;

pub(super) fn out_bytes(memory: &mut GuestMemory, address: u64, bytes: &[u8]) -> Outcome<i32> {
    if address == 0 || memory.check_write(address, bytes.len()).is_err() {
        return Ok(E_POINTER);
    }
    memory.write_bytes(address, bytes).map_err(fault)?;
    Ok(S_OK)
}
pub(super) fn out_object(
    state: &ServicesState,
    memory: &mut GuestMemory,
    address: u64,
    result: Result<u64, i32>,
) -> Outcome<i32> {
    if address == 0 || memory.check_write(address, 8).is_err() {
        if let Ok(pointer) = result {
            release(state, memory, pointer)?;
        }
        return Ok(E_POINTER);
    }
    memory.write_u64(address, 0).map_err(fault)?;
    match result {
        Ok(pointer) => write_out(memory, address, pointer),
        Err(error) => Ok(error),
    }
}
pub(super) fn out_text(
    state: &ServicesState,
    memory: &mut GuestMemory,
    address: u64,
    text: &str,
) -> Outcome<i32> {
    if address == 0 || memory.check_write(address, 8).is_err() {
        return Ok(E_POINTER);
    }
    memory.write_u64(address, 0).map_err(fault)?;
    match hstring(state, memory, text) {
        Ok(value) => write_out(memory, address, value),
        Err(error) => Ok(error),
    }
}
pub(super) fn get_payload<T: Clone + Any>(state: &ServicesState, this: u64) -> Result<T, i32> {
    lock(state).get::<T>(this).cloned().ok_or(E_INVALIDARG)
}
fn read_mem(memory: &GuestMemory, address: u64, size: usize) -> Result<Vec<u8>, i32> {
    if size == 0 {
        return Ok(Vec::new());
    }
    if address == 0 {
        return Err(E_POINTER);
    }
    let mut bytes = vec![0; size];
    memory
        .read_bytes(address, &mut bytes)
        .map_err(|_| E_POINTER)?;
    Ok(bytes)
}

#[derive(Clone)]
enum Property {
    Scalar {
        kind: u32,
        bytes: Vec<u8>,
    },
    String(Vec<u16>),
    Array {
        kind: u32,
        count: u32,
        bytes: Vec<u8>,
    },
    Strings(Vec<Vec<u16>>),
}
impl Property {
    fn kind(&self) -> u32 {
        match self {
            Self::Scalar { kind, .. } | Self::Array { kind, .. } => *kind,
            Self::String(_) => 12,
            Self::Strings(_) => 1036,
        }
    }
}
fn property(state: &ServicesState, memory: &mut GuestMemory, value: Property) -> Result<u64, i32> {
    create(state, memory, PROPERTY, &[property_interface()], value)
}
fn create_property_scalar(
    state: &Arc<ServicesState>,
    a: &Win64Args,
    cpu: &CpuState,
    m: &mut GuestMemory,
    kind: u32,
    size: usize,
) -> Outcome<i32> {
    let output = if kind == 0 { a.rdx } else { a.r8 };
    let result = match kind {
        8 => Ok((cpu.xmm[1] as u32).to_le_bytes().to_vec()),
        9 => Ok((cpu.xmm[1] as u64).to_le_bytes().to_vec()),
        16 | 19 => read_mem(m, a.rdx, 16),
        _ => Ok(a.rdx.to_le_bytes()[..size].to_vec()),
    }
    .and_then(|bytes| {
        if kind == 11 && bytes[0] > 1 {
            return Err(E_INVALIDARG);
        }
        property(state, m, Property::Scalar { kind, bytes })
    });
    out_object(state, m, output, result)
}
fn create_property_array(
    state: &Arc<ServicesState>,
    a: &Win64Args,
    m: &mut GuestMemory,
    kind: u32,
    width: usize,
) -> Outcome<i32> {
    let count = a.rdx as u32;
    let result = if count as usize > MAX_ARRAY {
        Err(E_BOUNDS)
    } else {
        read_mem(m, a.r8, count as usize * width).and_then(|bytes| {
            if kind == 11 && bytes.iter().any(|&x| x > 1) {
                return Err(E_INVALIDARG);
            }
            property(
                state,
                m,
                Property::Array {
                    kind: 1024 + kind,
                    count,
                    bytes,
                },
            )
        })
    };
    out_object(state, m, a.r9, result)
}
macro_rules! scalar_methods {
    ($create:ident, $get:ident, $create_array:ident, $get_array:ident, $kind:literal, $width:literal) => {
        fn $create(
            s: &Arc<ServicesState>,
            a: &Win64Args,
            c: &mut CpuState,
            m: &mut GuestMemory,
        ) -> Outcome<i32> {
            create_property_scalar(s, a, c, m, $kind, $width)
        }
        fn $get(
            s: &Arc<ServicesState>,
            a: &Win64Args,
            _: &mut CpuState,
            m: &mut GuestMemory,
        ) -> Outcome<i32> {
            match get_payload::<Property>(s, a.rcx) {
                Ok(Property::Scalar { kind, bytes }) if kind == $kind => {
                    out_bytes(m, a.rdx, &bytes)
                }
                Ok(_) => Ok(TYPE_MISMATCH),
                Err(error) => Ok(error),
            }
        }
        fn $create_array(
            s: &Arc<ServicesState>,
            a: &Win64Args,
            _: &mut CpuState,
            m: &mut GuestMemory,
        ) -> Outcome<i32> {
            create_property_array(s, a, m, $kind, $width)
        }
        fn $get_array(
            s: &Arc<ServicesState>,
            a: &Win64Args,
            _: &mut CpuState,
            m: &mut GuestMemory,
        ) -> Outcome<i32> {
            match get_payload::<Property>(s, a.rcx) {
                Ok(Property::Array { kind, count, bytes }) if kind == 1024 + $kind => {
                    out_array(s, m, a, count, &bytes)
                }
                Ok(_) => Ok(TYPE_MISMATCH),
                Err(error) => Ok(error),
            }
        }
    };
}
scalar_methods!(create_u8, get_u8, make_u8s, get_u8s, 1, 1);
scalar_methods!(create_i16, get_i16, make_i16s, get_i16s, 2, 2);
scalar_methods!(create_u16, get_u16, make_u16s, get_u16s, 3, 2);
scalar_methods!(create_i32, get_i32, make_i32s, get_i32s, 4, 4);
scalar_methods!(create_u32, get_u32, make_u32s, get_u32s, 5, 4);
scalar_methods!(create_i64, get_i64, make_i64s, get_i64s, 6, 8);
scalar_methods!(create_u64, get_u64, make_u64s, get_u64s, 7, 8);
scalar_methods!(create_f32, get_f32, make_f32s, get_f32s, 8, 4);
scalar_methods!(create_f64, get_f64, make_f64s, get_f64s, 9, 8);
scalar_methods!(create_char, get_char, make_chars, get_chars, 10, 2);
scalar_methods!(create_bool, get_bool, make_bools, get_bools, 11, 1);
scalar_methods!(create_guid, get_guid, make_guids, get_guids, 16, 16);
scalar_methods!(create_date, get_date, make_dates, get_dates, 14, 8);
scalar_methods!(create_span, get_span, make_spans, get_spans, 15, 8);
scalar_methods!(create_point, get_point, make_points, get_points, 17, 8);
scalar_methods!(create_size, get_size, make_sizes, get_sizes, 18, 8);
scalar_methods!(create_rect, get_rect, make_rects, get_rects, 19, 16);

fn create_empty(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    c: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    create_property_scalar(s, a, c, m, 0, 0)
}
fn create_string(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let result =
        winrt::units_of(s, m, a.rdx).and_then(|units| property(s, m, Property::String(units)));
    out_object(s, m, a.r8, result)
}
fn create_strings(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let count = a.rdx as u32 as usize;
    let result = (|| {
        if count > MAX_ARRAY {
            return Err(E_BOUNDS);
        }
        let bytes = read_mem(m, a.r8, count * 8)?;
        let mut values = Vec::with_capacity(count);
        let mut total = 0usize;
        for &raw in bytes.as_chunks::<8>().0 {
            let units = winrt::units_of(s, m, u64::from_le_bytes(raw))?;
            total = total.checked_add(units.len()).ok_or(E_BOUNDS)?;
            if total > 1024 * 1024 {
                return Err(E_BOUNDS);
            }
            values.push(units);
        }
        property(s, m, Property::Strings(values))
    })();
    out_object(s, m, a.r9, result)
}
fn get_type(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    match get_payload::<Property>(s, a.rcx) {
        Ok(value) => out_bytes(m, a.rdx, &value.kind().to_le_bytes()),
        Err(error) => Ok(error),
    }
}
fn is_numeric(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    match get_payload::<Property>(s, a.rcx) {
        Ok(value) => out_bytes(m, a.rdx, &[u8::from((1..=9).contains(&value.kind()))]),
        Err(error) => Ok(error),
    }
}
fn get_string(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    if a.rdx == 0 || m.check_write(a.rdx, 8).is_err() {
        return Ok(E_POINTER);
    }
    m.write_u64(a.rdx, 0).map_err(fault)?;
    match get_payload::<Property>(s, a.rcx) {
        Ok(Property::String(units)) => match winrt::create_owned_hstring(s, m, &units) {
            Some(h) => write_out(m, a.rdx, h),
            None => Ok(E_OUTOFMEMORY),
        },
        Ok(_) => Ok(TYPE_MISMATCH),
        Err(error) => Ok(error),
    }
}
fn array_out_check(m: &mut GuestMemory, a: &Win64Args) -> Outcome<bool> {
    if a.rdx == 0
        || a.r8 == 0
        || m.check_write(a.rdx, 4).is_err()
        || m.check_write(a.r8, 8).is_err()
    {
        return Ok(false);
    }
    m.write_u32(a.rdx, 0).map_err(fault)?;
    m.write_u64(a.r8, 0).map_err(fault)?;
    Ok(true)
}
fn out_array(
    s: &ServicesState,
    m: &mut GuestMemory,
    a: &Win64Args,
    count: u32,
    bytes: &[u8],
) -> Outcome<i32> {
    if !array_out_check(m, a)? {
        return Ok(E_POINTER);
    }
    if count == 0 {
        return Ok(S_OK);
    }
    let Some(heap) = com::task_heap(s, m) else {
        return Ok(E_OUTOFMEMORY);
    };
    let Ok(address) = m.map_heap_allocation(heap, bytes.len()) else {
        return Ok(E_OUTOFMEMORY);
    };
    if m.write_bytes(address, bytes).is_err() {
        m.release_heap_allocation(heap, address);
        return Ok(E_OUTOFMEMORY);
    }
    m.write_u32(a.rdx, count).map_err(fault)?;
    write_out(m, a.r8, address)
}
fn get_strings(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    cpu: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    if !array_out_check(m, a)? {
        return Ok(E_POINTER);
    }
    let values = match get_payload::<Property>(s, a.rcx) {
        Ok(Property::Strings(values)) => values,
        Ok(_) => return Ok(TYPE_MISMATCH),
        Err(error) => return Ok(error),
    };
    if values.is_empty() {
        return Ok(S_OK);
    }
    let Some(heap) = com::task_heap(s, m) else {
        return Ok(E_OUTOFMEMORY);
    };
    let Ok(address) = m.map_heap_allocation(heap, values.len() * 8) else {
        return Ok(E_OUTOFMEMORY);
    };
    let mut handles = Vec::with_capacity(values.len());
    for units in &values {
        match winrt::create_owned_hstring(s, m, units) {
            Some(h) => handles.push(h),
            None => {
                for handle in handles {
                    winrt::windows_delete_string(
                        &mut ServiceContext {
                            state: s,
                            teb: cpu.gs_base,
                            memory: m,
                        },
                        handle,
                    )?;
                }
                m.release_heap_allocation(heap, address);
                return Ok(E_OUTOFMEMORY);
            }
        }
    }
    for (index, handle) in handles.iter().enumerate() {
        m.write_u64(address + index as u64 * 8, *handle)
            .map_err(fault)?;
    }
    m.write_u32(a.rdx, handles.len() as u32).map_err(fault)?;
    write_out(m, a.r8, address)
}
fn unsupported(
    _: &Arc<ServicesState>,
    _: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> Outcome<i32> {
    Ok(E_NOTIMPL)
}

fn property_interface() -> Interface {
    Interface {
        iid: iid(PROPERTY_IID),
        methods: &[
            ("PropertyGetType", get_type),
            ("PropertyIsNumeric", is_numeric),
            ("PropertyGetUInt8", get_u8),
            ("PropertyGetInt16", get_i16),
            ("PropertyGetUInt16", get_u16),
            ("PropertyGetInt32", get_i32),
            ("PropertyGetUInt32", get_u32),
            ("PropertyGetInt64", get_i64),
            ("PropertyGetUInt64", get_u64),
            ("PropertyGetSingle", get_f32),
            ("PropertyGetDouble", get_f64),
            ("PropertyGetChar16", get_char),
            ("PropertyGetBoolean", get_bool),
            ("PropertyGetString", get_string),
            ("PropertyGetGuid", get_guid),
            ("PropertyGetDateTime", get_date),
            ("PropertyGetTimeSpan", get_span),
            ("PropertyGetPoint", get_point),
            ("PropertyGetSize", get_size),
            ("PropertyGetRect", get_rect),
            ("PropertyGetUInt8Array", get_u8s),
            ("PropertyGetInt16Array", get_i16s),
            ("PropertyGetUInt16Array", get_u16s),
            ("PropertyGetInt32Array", get_i32s),
            ("PropertyGetUInt32Array", get_u32s),
            ("PropertyGetInt64Array", get_i64s),
            ("PropertyGetUInt64Array", get_u64s),
            ("PropertyGetSingleArray", get_f32s),
            ("PropertyGetDoubleArray", get_f64s),
            ("PropertyGetChar16Array", get_chars),
            ("PropertyGetBooleanArray", get_bools),
            ("PropertyGetStringArray", get_strings),
            ("PropertyGetInspectableArray", unsupported),
            ("PropertyGetGuidArray", get_guids),
            ("PropertyGetDateTimeArray", get_dates),
            ("PropertyGetTimeSpanArray", get_spans),
            ("PropertyGetPointArray", get_points),
            ("PropertyGetSizeArray", get_sizes),
            ("PropertyGetRectArray", get_rects),
        ],
    }
}

fn property_statics() -> Interface {
    Interface {
        iid: iid(PROPERTY_STATICS_IID),
        methods: &[
            ("PropertyCreateEmpty", create_empty),
            ("PropertyCreateUInt8", create_u8),
            ("PropertyCreateInt16", create_i16),
            ("PropertyCreateUInt16", create_u16),
            ("PropertyCreateInt32", create_i32),
            ("PropertyCreateUInt32", create_u32),
            ("PropertyCreateInt64", create_i64),
            ("PropertyCreateUInt64", create_u64),
            ("PropertyCreateSingle", create_f32),
            ("PropertyCreateDouble", create_f64),
            ("PropertyCreateChar16", create_char),
            ("PropertyCreateBoolean", create_bool),
            ("PropertyCreateString", create_string),
            ("PropertyCreateInspectable", unsupported),
            ("PropertyCreateGuid", create_guid),
            ("PropertyCreateDateTime", create_date),
            ("PropertyCreateTimeSpan", create_span),
            ("PropertyCreatePoint", create_point),
            ("PropertyCreateSize", create_size),
            ("PropertyCreateRect", create_rect),
            ("PropertyCreateUInt8Array", make_u8s),
            ("PropertyCreateInt16Array", make_i16s),
            ("PropertyCreateUInt16Array", make_u16s),
            ("PropertyCreateInt32Array", make_i32s),
            ("PropertyCreateUInt32Array", make_u32s),
            ("PropertyCreateInt64Array", make_i64s),
            ("PropertyCreateUInt64Array", make_u64s),
            ("PropertyCreateSingleArray", make_f32s),
            ("PropertyCreateDoubleArray", make_f64s),
            ("PropertyCreateChar16Array", make_chars),
            ("PropertyCreateBooleanArray", make_bools),
            ("PropertyCreateStringArray", create_strings),
            ("PropertyCreateInspectableArray", unsupported),
            ("PropertyCreateGuidArray", make_guids),
            ("PropertyCreateDateTimeArray", make_dates),
            ("PropertyCreateTimeSpanArray", make_spans),
            ("PropertyCreatePointArray", make_points),
            ("PropertyCreateSizeArray", make_sizes),
            ("PropertyCreateRectArray", make_rects),
        ],
    }
}

#[derive(Clone)]
struct UriValue {
    parsed: Uri,
    raw: String,
}
#[derive(Clone)]
struct DecoderValue {
    entries: Vec<(String, String, u64)>,
}
#[derive(Clone)]
struct EntryValue {
    name: String,
    value: String,
}
fn create_uri(s: &ServicesState, m: &mut GuestMemory, raw: String) -> Result<u64, i32> {
    let parsed = Uri::parse(&raw).map_err(|_| E_INVALIDARG)?;
    create(s, m, URI, &[uri_interface()], UriValue { parsed, raw })
}
fn uri_from_relative(
    s: &ServicesState,
    m: &mut GuestMemory,
    base: &Uri,
    relative: &str,
) -> Result<u64, i32> {
    let parsed = base.combine(relative).map_err(|_| E_INVALIDARG)?;
    let raw = parsed.absolute_uri.clone();
    create(s, m, URI, &[uri_interface()], UriValue { parsed, raw })
}
fn uri_create(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let result = string(s, m, a.rdx).and_then(|raw| create_uri(s, m, raw));
    out_object(s, m, a.r8, result)
}
fn uri_relative(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let result = (|| {
        let base = Uri::parse(&string(s, m, a.rdx)?).map_err(|_| E_INVALIDARG)?;
        let relative = string(s, m, a.r8)?;
        uri_from_relative(s, m, &base, &relative)
    })();
    out_object(s, m, a.r9, result)
}
fn uri_combine(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let result = (|| {
        let uri = get_payload::<UriValue>(s, a.rcx)?;
        let relative = string(s, m, a.rdx)?;
        uri_from_relative(s, m, &uri.parsed, &relative)
    })();
    out_object(s, m, a.r8, result)
}
fn uri_equals(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let left = match get_payload::<UriValue>(s, a.rcx) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let right = get_payload::<UriValue>(s, a.rdx);
    out_bytes(
        m,
        a.r8,
        &[u8::from(right.is_ok_and(|r| {
            r.parsed.absolute_uri == left.parsed.absolute_uri
        }))],
    )
}
macro_rules! uri_string {
    ($name:ident, $body:expr) => {
        fn $name(
            s: &Arc<ServicesState>,
            a: &Win64Args,
            _: &mut CpuState,
            m: &mut GuestMemory,
        ) -> Outcome<i32> {
            let value = match get_payload::<UriValue>(s, a.rcx) {
                Ok(v) => v,
                Err(e) => return Ok(e),
            };
            let result: String = ($body)(&value);
            out_text(s, m, a.rdx, &result)
        }
    };
}
uri_string!(uri_absolute, |v: &UriValue| v.parsed.absolute_uri.clone());
uri_string!(uri_display, |v: &UriValue| v.parsed.absolute_uri.clone());
uri_string!(uri_domain, |v: &UriValue| v.parsed.host.clone());
uri_string!(uri_extension, |v: &UriValue| v
    .parsed
    .path
    .rsplit('/')
    .next()
    .and_then(|name| name.rfind('.').map(|i| name[i..].to_owned()))
    .unwrap_or_default());
uri_string!(uri_host, |v: &UriValue| v.parsed.host.clone());
uri_string!(uri_password, |v: &UriValue| v.parsed.password.clone());
uri_string!(uri_path, |v: &UriValue| v.parsed.path.clone());
uri_string!(uri_scheme, |v: &UriValue| v.parsed.scheme.clone());
uri_string!(uri_username, |v: &UriValue| v.parsed.username.clone());
uri_string!(uri_raw, |v: &UriValue| v.raw.clone());
uri_string!(
    uri_fragment,
    |v: &UriValue| if v.parsed.absolute_uri.contains('#') {
        format!("#{}", v.parsed.fragment)
    } else {
        String::new()
    }
);
uri_string!(uri_query, |v: &UriValue| if v
    .parsed
    .absolute_uri
    .split('#')
    .next()
    .unwrap_or("")
    .contains('?')
{
    format!("?{}", v.parsed.query)
} else {
    String::new()
});
fn uri_port(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let v = match get_payload::<UriValue>(s, a.rcx) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    out_bytes(m, a.rdx, &v.parsed.port.map_or(-1, i32::from).to_le_bytes())
}
fn uri_query_parsed(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let result =
        get_payload::<UriValue>(s, a.rcx).and_then(|v| create_decoder(s, m, &v.parsed.query));
    out_object(s, m, a.rdx, result)
}
fn uri_interface() -> Interface {
    Interface {
        iid: iid(URI_IID),
        methods: &[
            ("UriAbsolute", uri_absolute),
            ("UriDisplay", uri_display),
            ("UriDomain", uri_domain),
            ("UriExtension", uri_extension),
            ("UriFragment", uri_fragment),
            ("UriHost", uri_host),
            ("UriPassword", uri_password),
            ("UriPath", uri_path),
            ("UriQuery", uri_query),
            ("UriQueryParsed", uri_query_parsed),
            ("UriRaw", uri_raw),
            ("UriScheme", uri_scheme),
            ("UriUsername", uri_username),
            ("UriPort", uri_port),
            ("UriSuspicious", unsupported),
            ("UriEquals", uri_equals),
            ("UriCombine", uri_combine),
        ],
    }
}
fn uri_factory() -> Interface {
    Interface {
        iid: iid(URI_FACTORY_IID),
        methods: &[
            ("UriCreate", uri_create),
            ("UriCreateRelative", uri_relative),
        ],
    }
}
fn entry_interface() -> Interface {
    Interface {
        iid: iid(ENTRY_IID),
        methods: &[
            ("FormEntryName", entry_name),
            ("FormEntryValue", entry_value),
        ],
    }
}
fn entry_name(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    match get_payload::<EntryValue>(s, a.rcx) {
        Ok(v) => out_text(s, m, a.rdx, &v.name),
        Err(e) => Ok(e),
    }
}
fn entry_value(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    match get_payload::<EntryValue>(s, a.rcx) {
        Ok(v) => out_text(s, m, a.rdx, &v.value),
        Err(e) => Ok(e),
    }
}
fn create_decoder(s: &ServicesState, m: &mut GuestMemory, text: &str) -> Result<u64, i32> {
    let pairs = decode_form(text).map_err(|_| E_INVALIDARG)?;
    if pairs.len() > 1024 {
        return Err(E_BOUNDS);
    }
    let mut entries = Vec::with_capacity(pairs.len());
    for (name, value) in pairs {
        let result = create(
            s,
            m,
            ENTRY,
            &[entry_interface()],
            EntryValue {
                name: name.clone(),
                value: value.clone(),
            },
        );
        match result {
            Ok(pointer) => entries.push((name, value, pointer)),
            Err(error) => {
                for (_, _, p) in entries {
                    let _ = release(s, m, p);
                }
                return Err(error);
            }
        }
    }
    let pointers = entries.iter().map(|e| e.2).collect::<Vec<_>>();
    match create(
        s,
        m,
        DECODER,
        &decoder_interfaces(),
        DecoderValue { entries },
    ) {
        Ok(pointer) => {
            lock(s).own(pointer, pointers);
            Ok(pointer)
        }
        Err(error) => {
            for p in pointers {
                let _ = release(s, m, p);
            }
            Err(error)
        }
    }
}
fn decoder_create(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let result = string(s, m, a.rdx).and_then(|text| create_decoder(s, m, &text));
    out_object(s, m, a.r8, result)
}
fn decoder_lookup(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let data = match get_payload::<DecoderValue>(s, a.rcx) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let name = match string(s, m, a.rdx) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    match data.entries.iter().find(|entry| entry.0 == name) {
        Some(entry) => out_text(s, m, a.r8, &entry.1),
        None => Ok(E_BOUNDS),
    }
}
fn decoder_at(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let result = get_payload::<DecoderValue>(s, a.rcx).and_then(|v| {
        let pointer = v.entries.get(a.rdx as u32 as usize).ok_or(E_BOUNDS)?.2;
        addref(s, pointer).ok_or(E_INVALIDARG)?;
        Ok(pointer)
    });
    out_object(s, m, a.r8, result)
}
fn decoder_size(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    match get_payload::<DecoderValue>(s, a.rcx) {
        Ok(v) => out_bytes(m, a.rdx, &(v.entries.len() as u32).to_le_bytes()),
        Err(e) => Ok(e),
    }
}
fn decoder_index(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let data = match get_payload::<DecoderValue>(s, a.rcx) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let pos = data.entries.iter().position(|e| e.2 == a.rdx);
    if m.check_write(a.r8, 4).is_err() || m.check_write(a.r9, 1).is_err() {
        return Ok(E_POINTER);
    }
    m.write_u32(a.r8, pos.unwrap_or(0) as u32).map_err(fault)?;
    out_bytes(m, a.r9, &[u8::from(pos.is_some())])
}
fn decoder_many(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let actual = a.get(4, m).map_err(fault)?;
    let data = match get_payload::<DecoderValue>(s, a.rcx) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let Some(slice) = data.entries.get(a.rdx as u32 as usize..) else {
        return Ok(E_BOUNDS);
    };
    let count = slice.len().min(a.r8 as u32 as usize);
    if m.check_write(actual, 4).is_err() || (count != 0 && m.check_write(a.r9, count * 8).is_err())
    {
        return Ok(E_POINTER);
    }
    for (n, entry) in slice[..count].iter().enumerate() {
        if addref(s, entry.2).is_none() {
            return Ok(E_INVALIDARG);
        }
        m.write_u64(a.r9 + n as u64 * 8, entry.2).map_err(fault)?;
    }
    out_bytes(m, actual, &(count as u32).to_le_bytes())
}
fn decoder_first(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let data = match get_payload::<DecoderValue>(s, a.rcx) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let values = data.entries.into_iter().map(|e| e.2).collect::<Vec<_>>();
    for &p in &values {
        if addref(s, p).is_none() {
            return Ok(E_INVALIDARG);
        }
    }
    let result = iterator(s, m, ENTRY_SIGNATURE, values);
    out_object(s, m, a.rdx, result)
}
fn decoder_interfaces() -> [Interface; 3] {
    [
        Interface {
            iid: iid(DECODER_IID),
            methods: &[("FormLookup", decoder_lookup)],
        },
        Interface {
            iid: parameterized_iid("bbe1fa4c-b0e3-4583-baef-1f1b2e483e56", &[ENTRY_SIGNATURE]),
            methods: &[
                ("FormAt", decoder_at),
                ("FormSize", decoder_size),
                ("FormIndex", decoder_index),
                ("FormMany", decoder_many),
            ],
        },
        Interface {
            iid: parameterized_iid("faa585ea-6214-4217-afda-7f46de5869b3", &[ENTRY_SIGNATURE]),
            methods: &[("FormFirst", decoder_first)],
        },
    ]
}
fn decoder_factory() -> Interface {
    Interface {
        iid: iid(DECODER_FACTORY_IID),
        methods: &[("FormCreate", decoder_create)],
    }
}

pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    register_methods(
        registry,
        state,
        &[
            property_interface(),
            property_statics(),
            uri_interface(),
            uri_factory(),
            entry_interface(),
            decoder_factory(),
        ],
    );
    register_methods(registry, state, &decoder_interfaces());
}
pub(super) fn factory(
    state: &ServicesState,
    memory: &mut GuestMemory,
    name: &str,
) -> Option<Result<u64, i32>> {
    let (class, interfaces) = match name {
        PROPERTY => (PROPERTY, vec![property_statics(), factory_interface()]),
        URI => (URI, vec![uri_factory(), factory_interface()]),
        DECODER => (DECODER, vec![decoder_factory(), factory_interface()]),
        PROPERTY_SET => (PROPERTY_SET, vec![factory_interface()]),
        _ => return None,
    };
    Some(create(state, memory, class, &interfaces, ()))
}
pub(super) fn activate(
    state: &ServicesState,
    memory: &mut GuestMemory,
    name: &str,
) -> Option<Result<u64, i32>> {
    match name {
        PROPERTY_SET => Some(property_set(state, memory)),
        PROPERTY | URI | DECODER => Some(Err(E_NOTIMPL)),
        _ => None,
    }
}
