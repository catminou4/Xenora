// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows.Data.Json runtime classes with shared, bounded mutable values.
use super::foundation::{get_payload, out_bytes, out_object, out_text};
use super::*;
use std::sync::Mutex;
use xenora_winrt::json::{self, MAX_DEPTH, Value};

const VALUE: &str = "Windows.Data.Json.JsonValue";
const ARRAY: &str = "Windows.Data.Json.JsonArray";
const OBJECT: &str = "Windows.Data.Json.JsonObject";
const VALUE_IID: &str = "a3219ecb-f0b3-4dcd-beee-19d48cd3ed1e";
const OBJECT_IID: &str = "064e24dd-29c2-4f83-9ac1-9ee11578beb3";
const ARRAY_IID: &str = "08c1ddb6-0cbd-4a9a-b5d3-2f852dc37e81";
const SIGNATURE: &str = "{a3219ecb-f0b3-4dcd-beee-19d48cd3ed1e}";
const ITERABLE: &str = "faa585ea-6214-4217-afda-7f46de5869b3";
const PAIR_SIGNATURE: &str = "pinterface({02b51929-c1c4-4a7e-8940-0312b5c18500};string;{a3219ecb-f0b3-4dcd-beee-19d48cd3ed1e})";
const MAX_NODES: usize = 16384;
const MAX_ITEMS: usize = 4096;
const INVALID_JSON: i32 = 0x83750007u32 as i32;
const INVALID_NUMBER: i32 = 0x83750008u32 as i32;
const VALUE_NOT_FOUND: i32 = 0x83750009u32 as i32;
const JSON_TYPE: i32 = 0x8000000eu32 as i32;

#[derive(Clone)]
struct Node(Arc<Mutex<NodeKind>>);
#[derive(Clone)]
enum NodeKind {
    Null,
    Bool(bool),
    Number(f64),
    Text(String),
    Array(Vec<Node>),
    Object(BTreeMap<String, Node>),
}
impl NodeKind {
    fn tag(&self) -> u32 {
        match self {
            Self::Null => 0,
            Self::Bool(_) => 1,
            Self::Number(_) => 2,
            Self::Text(_) => 3,
            Self::Array(_) => 4,
            Self::Object(_) => 5,
        }
    }
}
impl Node {
    fn new(kind: NodeKind) -> Self {
        Self(Arc::new(Mutex::new(kind)))
    }
    fn kind(&self) -> NodeKind {
        self.0.lock().expect("JSON value").clone()
    }
    fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    fn from_value(value: Value, remaining: &mut usize) -> Result<Self, i32> {
        *remaining = remaining.checked_sub(1).ok_or(E_BOUNDS)?;
        let kind = match value {
            Value::Null => NodeKind::Null,
            Value::Bool(v) => NodeKind::Bool(v),
            Value::Number(v) => NodeKind::Number(v),
            Value::String(v) => NodeKind::Text(v),
            Value::Array(values) => {
                if values.len() > MAX_ITEMS {
                    return Err(E_BOUNDS);
                }
                NodeKind::Array(
                    values
                        .into_iter()
                        .map(|v| Self::from_value(v, remaining))
                        .collect::<Result<_, _>>()?,
                )
            }
            Value::Object(values) => {
                if values.len() > MAX_ITEMS {
                    return Err(E_BOUNDS);
                }
                NodeKind::Object(
                    values
                        .into_iter()
                        .map(|(k, v)| Ok((k, Self::from_value(v, remaining)?)))
                        .collect::<Result<_, i32>>()?,
                )
            }
        };
        Ok(Self::new(kind))
    }
    fn snapshot(&self) -> Result<Value, i32> {
        let mut remaining = MAX_NODES;
        self.to_value(0, &mut remaining)
    }
    fn to_value(&self, depth: usize, remaining: &mut usize) -> Result<Value, i32> {
        if depth > MAX_DEPTH {
            return Err(E_BOUNDS);
        }
        *remaining = remaining.checked_sub(1).ok_or(E_BOUNDS)?;
        Ok(match self.kind() {
            NodeKind::Null => Value::Null,
            NodeKind::Bool(v) => Value::Bool(v),
            NodeKind::Number(v) => Value::Number(v),
            NodeKind::Text(v) => Value::String(v),
            NodeKind::Array(values) => Value::Array(
                values
                    .iter()
                    .map(|v| v.to_value(depth + 1, remaining))
                    .collect::<Result<_, _>>()?,
            ),
            NodeKind::Object(values) => Value::Object(
                values
                    .into_iter()
                    .map(|(k, v)| Ok((k, v.to_value(depth + 1, remaining)?)))
                    .collect::<Result<_, i32>>()?,
            ),
        })
    }
    fn contains(&self, target: &Node) -> Result<bool, i32> {
        let mut pending = vec![self.clone()];
        let mut remaining = MAX_NODES;
        while let Some(node) = pending.pop() {
            remaining = remaining.checked_sub(1).ok_or(E_BOUNDS)?;
            if node.same(target) {
                return Ok(true);
            }
            match node.kind() {
                NodeKind::Array(v) => pending.extend(v),
                NodeKind::Object(v) => pending.extend(v.into_values()),
                _ => {}
            }
        }
        Ok(false)
    }
    fn check_child(&self, child: &Node) -> Result<(), i32> {
        if child.contains(self)? {
            Err(E_INVALIDARG)
        } else {
            Ok(())
        }
    }
    fn replace(&self, state: &ServicesState, kind: NodeKind) -> Result<(), i32> {
        let prior = std::mem::replace(&mut *self.0.lock().expect("JSON value"), kind);
        // All live roots must retain bounded depth, including containers sharing this value.
        let roots: Vec<_> = lock(state)
            .objects
            .values()
            .filter_map(|obj| obj.payload.downcast_ref::<Node>().cloned())
            .collect();
        let checked = roots.iter().try_for_each(|root| {
            let value = root.snapshot()?;
            value.stringify().map_err(|_| E_BOUNDS)?;
            Ok::<(), i32>(())
        });
        if checked.is_err() {
            *self.0.lock().expect("JSON value") = prior;
        }
        checked
    }
}
fn node(s: &ServicesState, p: u64) -> Result<Node, i32> {
    get_payload(s, p)
}
fn wrap(s: &ServicesState, m: &mut GuestMemory, value: Node, requested: &str) -> Result<u64, i32> {
    // Reuse a surviving wrapper for the same mutable node to preserve IUnknown identity.
    let existing = {
        let sys = lock(s);
        sys.objects.values().find_map(|obj| {
            obj.payload
                .downcast_ref::<Node>()
                .filter(|other| other.same(&value))
                .map(|_| obj.primary)
        })
    };
    if let Some(p) = existing {
        return query(s, p, iid(requested)).ok_or(E_NOINTERFACE);
    }
    let (class, interfaces) = match value.kind() {
        NodeKind::Array(_) => (
            ARRAY,
            vec![
                array_interface(),
                value_interface(),
                vector_interface(),
                array_iterable(),
            ],
        ),
        NodeKind::Object(_) => (
            OBJECT,
            vec![
                object_interface(),
                value_interface(),
                map_interface(),
                object_iterable(),
            ],
        ),
        _ => (VALUE, vec![value_interface()]),
    };
    let pointer = create(s, m, class, &interfaces, value)?;
    let result = query(s, pointer, iid(requested)).ok_or(E_NOINTERFACE);
    let _ = release(s, m, pointer);
    result
}
fn json_type(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    match node(s, a.rcx) {
        Ok(v) => out_bytes(m, a.rdx, &v.kind().tag().to_le_bytes()),
        Err(e) => Ok(e),
    }
}
fn stringify(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let result = node(s, a.rcx)
        .and_then(|v| v.snapshot())
        .and_then(|v| v.stringify().map_err(|_| E_BOUNDS));
    match result {
        Ok(v) => out_text(s, m, a.rdx, &v),
        Err(e) => Ok(e),
    }
}
fn scalar_output(
    s: &ServicesState,
    m: &mut GuestMemory,
    output: u64,
    value: Node,
    tag: u32,
) -> Outcome<i32> {
    match (tag, value.kind()) {
        (1, NodeKind::Bool(v)) => out_bytes(m, output, &[u8::from(v)]),
        (2, NodeKind::Number(v)) => out_bytes(m, output, &v.to_le_bytes()),
        (3, NodeKind::Text(v)) => out_text(s, m, output, &v),
        (4, NodeKind::Array(_)) => {
            let r = wrap(s, m, value, ARRAY_IID);
            out_object(s, m, output, r)
        }
        (5, NodeKind::Object(_)) => {
            let r = wrap(s, m, value, OBJECT_IID);
            out_object(s, m, output, r)
        }
        (0, _) => {
            let r = wrap(s, m, value, VALUE_IID);
            out_object(s, m, output, r)
        }
        _ => Ok(JSON_TYPE),
    }
}
macro_rules! getters {
    ($name:ident,$tag:literal) => {
        fn $name(
            s: &Arc<ServicesState>,
            a: &Win64Args,
            _: &mut CpuState,
            m: &mut GuestMemory,
        ) -> Outcome<i32> {
            match node(s, a.rcx) {
                Ok(v) => scalar_output(s, m, a.rdx, v, $tag),
                Err(e) => Ok(e),
            }
        }
    };
}
getters!(get_bool, 1);
getters!(get_number, 2);
getters!(get_string, 3);
getters!(get_array, 4);
getters!(get_object, 5);

fn parse_common(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    m: &mut GuestMemory,
    tag: Option<u32>,
    try_parse: bool,
) -> Outcome<i32> {
    if m.check_write(a.r8, 8).is_err()
        || a.r8 == 0
        || try_parse && (a.r9 == 0 || m.check_write(a.r9, 1).is_err())
    {
        return Ok(E_POINTER);
    }
    m.write_u64(a.r8, 0).map_err(fault)?;
    if try_parse {
        m.write_u8(a.r9, 0).map_err(fault)?;
    }
    let result = string(s, m, a.rdx)
        .and_then(|text| json::parse(text.as_bytes()).map_err(|_| INVALID_JSON))
        .and_then(|v| Node::from_value(v, &mut { MAX_NODES }));
    let value = match result {
        Ok(v) if tag.is_none_or(|tag| v.kind().tag() == tag) => v,
        Ok(_) => return Ok(if try_parse { S_OK } else { INVALID_JSON }),
        Err(INVALID_JSON | E_INVALIDARG) => return Ok(if try_parse { S_OK } else { INVALID_JSON }),
        Err(e) => return Ok(e),
    };
    let requested = match tag {
        Some(4) => ARRAY_IID,
        Some(5) => OBJECT_IID,
        _ => VALUE_IID,
    };
    let result = wrap(s, m, value, requested);
    let hr = out_object(s, m, a.r8, result)?;
    if try_parse && hr == S_OK {
        m.write_u8(a.r9, 1).map_err(fault)?;
    }
    Ok(hr)
}
macro_rules! parsers {
    ($parse:ident,$try_parse:ident,$tag:expr) => {
        fn $parse(
            s: &Arc<ServicesState>,
            a: &Win64Args,
            _: &mut CpuState,
            m: &mut GuestMemory,
        ) -> Outcome<i32> {
            parse_common(s, a, m, $tag, false)
        }
        fn $try_parse(
            s: &Arc<ServicesState>,
            a: &Win64Args,
            _: &mut CpuState,
            m: &mut GuestMemory,
        ) -> Outcome<i32> {
            parse_common(s, a, m, $tag, true)
        }
    };
}
parsers!(parse_value, try_value, None);
parsers!(parse_array, try_array, Some(4));
parsers!(parse_object, try_object, Some(5));
fn create_boolean(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let value = match a.rdx as u8 {
        0 => false,
        1 => true,
        _ => return Ok(E_INVALIDARG),
    };
    let result = wrap(s, m, Node::new(NodeKind::Bool(value)), VALUE_IID);
    out_object(s, m, a.r8, result)
}
fn create_number(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    c: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let v = f64::from_bits(c.xmm[1] as u64);
    let result = if v.is_finite() {
        wrap(s, m, Node::new(NodeKind::Number(v)), VALUE_IID)
    } else {
        Err(INVALID_NUMBER)
    };
    out_object(s, m, a.r8, result)
}
fn create_string(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let result =
        string(s, m, a.rdx).and_then(|v| wrap(s, m, Node::new(NodeKind::Text(v)), VALUE_IID));
    out_object(s, m, a.r8, result)
}
fn create_null(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let result = wrap(s, m, Node::new(NodeKind::Null), VALUE_IID);
    out_object(s, m, a.rdx, result)
}

fn array(s: &ServicesState, p: u64) -> Result<(Node, Vec<Node>), i32> {
    let root = node(s, p)?;
    if let NodeKind::Array(v) = root.kind() {
        Ok((root, v))
    } else {
        Err(JSON_TYPE)
    }
}
fn object(s: &ServicesState, p: u64) -> Result<(Node, BTreeMap<String, Node>), i32> {
    let root = node(s, p)?;
    if let NodeKind::Object(v) = root.kind() {
        Ok((root, v))
    } else {
        Err(JSON_TYPE)
    }
}
fn array_get(s: &Arc<ServicesState>, a: &Win64Args, m: &mut GuestMemory, tag: u32) -> Outcome<i32> {
    let result =
        array(s, a.rcx).and_then(|(_, v)| v.get(a.rdx as u32 as usize).cloned().ok_or(E_BOUNDS));
    match result {
        Ok(v) => scalar_output(s, m, a.r8, v, tag),
        Err(e) => Ok(e),
    }
}
fn named_get(s: &Arc<ServicesState>, a: &Win64Args, m: &mut GuestMemory, tag: u32) -> Outcome<i32> {
    let result = object(s, a.rcx).and_then(|(_, v)| {
        let name = string(s, m, a.rdx)?;
        v.get(&name).cloned().ok_or(VALUE_NOT_FOUND)
    });
    match result {
        Ok(v) => scalar_output(s, m, a.r8, v, tag),
        Err(e) => Ok(e),
    }
}
macro_rules! keyed_getters {
    ($array:ident,$named:ident,$tag:literal) => {
        fn $array(
            s: &Arc<ServicesState>,
            a: &Win64Args,
            _: &mut CpuState,
            m: &mut GuestMemory,
        ) -> Outcome<i32> {
            array_get(s, a, m, $tag)
        }
        fn $named(
            s: &Arc<ServicesState>,
            a: &Win64Args,
            _: &mut CpuState,
            m: &mut GuestMemory,
        ) -> Outcome<i32> {
            named_get(s, a, m, $tag)
        }
    };
}
keyed_getters!(at_value, named_value, 0);
keyed_getters!(at_bool, named_bool, 1);
keyed_getters!(at_number, named_number, 2);
keyed_getters!(at_string, named_string, 3);
keyed_getters!(at_array, named_array, 4);
keyed_getters!(at_object, named_object, 5);
fn set_named(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    Ok((|| {
        let (root, mut values) = object(s, a.rcx)?;
        let name = string(s, m, a.rdx)?;
        let child = node(s, a.r8)?;
        root.check_child(&child)?;
        if !values.contains_key(&name) && values.len() >= MAX_ITEMS {
            return Err(E_BOUNDS);
        }
        values.insert(name, child);
        root.replace(s, NodeKind::Object(values))
    })()
    .map_or_else(|e| e, |()| S_OK))
}
fn vector_size(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    match array(s, a.rcx) {
        Ok((_, v)) => out_bytes(m, a.rdx, &(v.len() as u32).to_le_bytes()),
        Err(e) => Ok(e),
    }
}
fn vector_index(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let (_, values) = match array(s, a.rcx) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let candidate = node(s, a.rdx);
    let pos = candidate
        .ok()
        .and_then(|child| values.iter().position(|v| v.same(&child)));
    if m.check_write(a.r8, 4).is_err() || m.check_write(a.r9, 1).is_err() {
        return Ok(E_POINTER);
    }
    m.write_u32(a.r8, pos.unwrap_or(0) as u32).map_err(fault)?;
    out_bytes(m, a.r9, &[u8::from(pos.is_some())])
}
enum VectorEdit {
    Set,
    Insert,
    Remove,
    Append,
    RemoveEnd,
    Clear,
    Replace,
}
fn vector_edit(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    m: &mut GuestMemory,
    operation: VectorEdit,
) -> Outcome<i32> {
    Ok((|| {
        let (root, mut values) = array(s, a.rcx)?;
        let index = a.rdx as u32 as usize;
        match operation {
            VectorEdit::Set => {
                let child = node(s, a.r8)?;
                root.check_child(&child)?;
                *values.get_mut(index).ok_or(E_BOUNDS)? = child;
            }
            VectorEdit::Insert => {
                if index > values.len() || values.len() >= MAX_ITEMS {
                    return Err(E_BOUNDS);
                }
                let child = node(s, a.r8)?;
                root.check_child(&child)?;
                values.insert(index, child);
            }
            VectorEdit::Remove => {
                if index >= values.len() {
                    return Err(E_BOUNDS);
                }
                values.remove(index);
            }
            VectorEdit::Append => {
                if values.len() >= MAX_ITEMS {
                    return Err(E_BOUNDS);
                }
                let child = node(s, a.rdx)?;
                root.check_child(&child)?;
                values.push(child);
            }
            VectorEdit::RemoveEnd => {
                values.pop().ok_or(E_BOUNDS)?;
            }
            VectorEdit::Clear => values.clear(),
            VectorEdit::Replace => {
                if index > MAX_ITEMS {
                    return Err(E_BOUNDS);
                }
                let mut next = Vec::with_capacity(index);
                for i in 0..index {
                    let addr = a.r8.checked_add(i as u64 * 8).ok_or(E_POINTER)?;
                    let child = node(s, m.read_u64(addr).map_err(|_| E_POINTER)?)?;
                    root.check_child(&child)?;
                    next.push(child);
                }
                values = next;
            }
        }
        root.replace(s, NodeKind::Array(values))
    })()
    .map_or_else(|e| e, |()| S_OK))
}
macro_rules! edit_vector {
    ($name:ident,$variant:ident) => {
        fn $name(
            s: &Arc<ServicesState>,
            a: &Win64Args,
            _: &mut CpuState,
            m: &mut GuestMemory,
        ) -> Outcome<i32> {
            vector_edit(s, a, m, VectorEdit::$variant)
        }
    };
}
edit_vector!(vector_set, Set);
edit_vector!(vector_insert, Insert);
edit_vector!(vector_remove, Remove);
edit_vector!(vector_append, Append);
edit_vector!(vector_remove_end, RemoveEnd);
edit_vector!(vector_clear, Clear);
edit_vector!(vector_replace, Replace);
fn wrap_nodes(
    s: &ServicesState,
    m: &mut GuestMemory,
    values: impl IntoIterator<Item = Node>,
) -> Result<Vec<u64>, i32> {
    let mut pointers = Vec::new();
    for child in values {
        match wrap(s, m, child, VALUE_IID) {
            Ok(p) => pointers.push(p),
            Err(e) => {
                for p in pointers {
                    let _ = release(s, m, p);
                }
                return Err(e);
            }
        }
    }
    Ok(pointers)
}
fn vector_many(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let actual = a.get(4, m).map_err(fault)?;
    let (_, values) = match array(s, a.rcx) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let Some(slice) = values.get(a.rdx as u32 as usize..) else {
        return Ok(E_BOUNDS);
    };
    let count = slice.len().min(a.r8 as u32 as usize);
    if m.check_write(actual, 4).is_err() || count != 0 && m.check_write(a.r9, count * 8).is_err() {
        return Ok(E_POINTER);
    }
    let pointers = match wrap_nodes(s, m, slice[..count].iter().cloned()) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    for (i, p) in pointers.into_iter().enumerate() {
        m.write_u64(a.r9 + i as u64 * 8, p).map_err(fault)?;
    }
    out_bytes(m, actual, &(count as u32).to_le_bytes())
}
fn vector_snapshot(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    m: &mut GuestMemory,
    first: bool,
) -> Outcome<i32> {
    let result = array(s, a.rcx)
        .and_then(|(_, v)| wrap_nodes(s, m, v))
        .and_then(|p| {
            if first {
                iterator(s, m, SIGNATURE, p)
            } else {
                vector_view(s, m, SIGNATURE, p)
            }
        });
    out_object(s, m, a.rdx, result)
}
fn vector_get_view(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    vector_snapshot(s, a, m, false)
}
fn vector_first(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    vector_snapshot(s, a, m, true)
}
fn map_lookup(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let hr = named_get(s, a, m, 0)?;
    Ok(if hr == VALUE_NOT_FOUND { E_BOUNDS } else { hr })
}
fn map_size(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    match object(s, a.rcx) {
        Ok((_, v)) => out_bytes(m, a.rdx, &(v.len() as u32).to_le_bytes()),
        Err(e) => Ok(e),
    }
}
fn map_has(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    let result = object(s, a.rcx).and_then(|(_, v)| Ok(v.contains_key(&string(s, m, a.rdx)?)));
    match result {
        Ok(v) => out_bytes(m, a.r8, &[u8::from(v)]),
        Err(e) => Ok(e),
    }
}
fn map_insert(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    c: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    if m.check_write(a.r9, 1).is_err() {
        return Ok(E_POINTER);
    }
    let replaced =
        match object(s, a.rcx).and_then(|(_, v)| Ok(v.contains_key(&string(s, m, a.rdx)?))) {
            Ok(v) => v,
            Err(e) => return Ok(e),
        };
    let hr = set_named(s, a, c, m)?;
    if hr != S_OK {
        return Ok(hr);
    }
    out_bytes(m, a.r9, &[u8::from(replaced)])
}
fn map_remove(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    Ok((|| {
        let (root, mut v) = object(s, a.rcx)?;
        v.remove(&string(s, m, a.rdx)?).ok_or(E_BOUNDS)?;
        root.replace(s, NodeKind::Object(v))
    })()
    .map_or_else(|e| e, |()| S_OK))
}
fn map_clear(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> Outcome<i32> {
    Ok(object(s, a.rcx)
        .and_then(|(root, _)| root.replace(s, NodeKind::Object(BTreeMap::new())))
        .map_or_else(|e| e, |()| S_OK))
}
fn map_snapshot(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    m: &mut GuestMemory,
    first: bool,
) -> Outcome<i32> {
    let result = object(s, a.rcx).and_then(|(_, v)| {
        let (keys, values): (Vec<_>, Vec<_>) = v.into_iter().unzip();
        let pointers = wrap_nodes(s, m, values)?;
        let entries = keys.into_iter().zip(pointers).collect();
        if first {
            map_iterator(s, m, SIGNATURE, entries)
        } else {
            map_view(s, m, SIGNATURE, entries)
        }
    });
    out_object(s, m, a.rdx, result)
}
fn map_get_view(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    map_snapshot(s, a, m, false)
}
fn map_first(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    map_snapshot(s, a, m, true)
}

fn value_interface() -> Interface {
    Interface {
        iid: iid(VALUE_IID),
        methods: &[
            ("JsonType", json_type),
            ("JsonStringify", stringify),
            ("JsonGetString", get_string),
            ("JsonGetNumber", get_number),
            ("JsonGetBoolean", get_bool),
            ("JsonGetArray", get_array),
            ("JsonGetObject", get_object),
        ],
    }
}
fn object_interface() -> Interface {
    Interface {
        iid: iid(OBJECT_IID),
        methods: &[
            ("JsonNamedValue", named_value),
            ("JsonSetNamedValue", set_named),
            ("JsonNamedObject", named_object),
            ("JsonNamedArray", named_array),
            ("JsonNamedString", named_string),
            ("JsonNamedNumber", named_number),
            ("JsonNamedBoolean", named_bool),
        ],
    }
}
fn array_interface() -> Interface {
    Interface {
        iid: iid(ARRAY_IID),
        methods: &[
            ("JsonObjectAt", at_object),
            ("JsonArrayAt", at_array),
            ("JsonStringAt", at_string),
            ("JsonNumberAt", at_number),
            ("JsonBooleanAt", at_bool),
        ],
    }
}
fn value_statics() -> Interface {
    Interface {
        iid: iid("5f6b544a-2f53-48e1-91a3-f78b50a6345c"),
        methods: &[
            ("JsonParseValue", parse_value),
            ("JsonTryValue", try_value),
            ("JsonCreateBool", create_boolean),
            ("JsonCreateNumber", create_number),
            ("JsonCreateString", create_string),
        ],
    }
}
fn value_statics2() -> Interface {
    Interface {
        iid: iid("1d9ecbe4-3fe8-4335-8392-93d8e36865f0"),
        methods: &[("JsonCreateNull", create_null)],
    }
}
fn array_statics() -> Interface {
    Interface {
        iid: iid("db1434a9-e164-499f-93e2-8a8f49bb90ba"),
        methods: &[("JsonParseArray", parse_array), ("JsonTryArray", try_array)],
    }
}
fn object_statics() -> Interface {
    Interface {
        iid: iid("2289f159-54de-45d8-abcc-22603fa066a0"),
        methods: &[
            ("JsonParseObject", parse_object),
            ("JsonTryObject", try_object),
        ],
    }
}
fn vector_interface() -> Interface {
    Interface {
        iid: parameterized_iid("913337e9-11a1-4345-a3a2-4e7f956e222d", &[SIGNATURE]),
        methods: &[
            ("JsonVectorAt", at_value),
            ("JsonVectorSize", vector_size),
            ("JsonVectorView", vector_get_view),
            ("JsonVectorIndex", vector_index),
            ("JsonVectorSet", vector_set),
            ("JsonVectorInsert", vector_insert),
            ("JsonVectorRemove", vector_remove),
            ("JsonVectorAppend", vector_append),
            ("JsonVectorRemoveEnd", vector_remove_end),
            ("JsonVectorClear", vector_clear),
            ("JsonVectorMany", vector_many),
            ("JsonVectorReplace", vector_replace),
        ],
    }
}
fn map_interface() -> Interface {
    Interface {
        iid: parameterized_iid(
            "3c2925fe-8519-45c1-aa79-197b6718c1c1",
            &["string", SIGNATURE],
        ),
        methods: &[
            ("JsonMapLookup", map_lookup),
            ("JsonMapSize", map_size),
            ("JsonMapHas", map_has),
            ("JsonMapView", map_get_view),
            ("JsonMapInsert", map_insert),
            ("JsonMapRemove", map_remove),
            ("JsonMapClear", map_clear),
        ],
    }
}
fn array_iterable() -> Interface {
    Interface {
        iid: parameterized_iid(ITERABLE, &[SIGNATURE]),
        methods: &[("JsonVectorFirst", vector_first)],
    }
}
fn object_iterable() -> Interface {
    Interface {
        iid: parameterized_iid(ITERABLE, &[PAIR_SIGNATURE]),
        methods: &[("JsonMapFirst", map_first)],
    }
}
pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    register_methods(
        registry,
        state,
        &[
            value_interface(),
            array_interface(),
            object_interface(),
            value_statics(),
            value_statics2(),
            array_statics(),
            object_statics(),
            vector_interface(),
            map_interface(),
            array_iterable(),
            object_iterable(),
        ],
    );
}
pub(super) fn factory(
    s: &ServicesState,
    m: &mut GuestMemory,
    name: &str,
) -> Option<Result<u64, i32>> {
    let (class, interfaces) = match name {
        VALUE => (
            VALUE,
            vec![value_statics(), value_statics2(), factory_interface()],
        ),
        ARRAY => (ARRAY, vec![array_statics(), factory_interface()]),
        OBJECT => (OBJECT, vec![object_statics(), factory_interface()]),
        _ => return None,
    };
    Some(create(s, m, class, &interfaces, ()))
}
pub(super) fn activate(
    s: &ServicesState,
    m: &mut GuestMemory,
    name: &str,
) -> Option<Result<u64, i32>> {
    match name {
        ARRAY => Some(wrap(
            s,
            m,
            Node::new(NodeKind::Array(Vec::new())),
            ARRAY_IID,
        )),
        OBJECT => Some(wrap(
            s,
            m,
            Node::new(NodeKind::Object(BTreeMap::new())),
            OBJECT_IID,
        )),
        VALUE => Some(Err(E_NOTIMPL)),
        _ => None,
    }
}
