// SPDX-License-Identifier: GPL-3.0-or-later
//! Deterministic scalar and threadgroup execution for the supported DXIL profile.
use crate::Error;
use crate::dxil::{Constant, Module, Op, Stage, Type, ValueKind};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

const MAX_STEPS: usize = 1_048_576;
const MAX_TRANSITIONS: usize = 4096;
const MAX_LANE_VALUES: usize = 1_048_576;
const MAX_PIXELS: usize = 1_048_576;
const MAX_GROUPS: usize = 65_536;

/// One ray supplied to the bounded inline ray-query execution backend.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayQueryRay {
    pub origin: [f32; 3],
    pub direction: [f32; 3],
    pub t_min: f32,
    pub t_max: f32,
    pub mask: u32,
    pub flags: u32,
}

/// Closest opaque triangle hit returned by a ray-query execution backend.
/// `instance_id` is the instance position, matching the committed instance
/// index exposed by the bounded profile. User instance IDs are not yet admitted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayQueryHit {
    pub distance: f32,
    pub primitive_id: u32,
    pub instance_id: u32,
    pub barycentric: [f32; 2],
}

/// One triangle intersection in deterministic front-to-back order. `opaque`
/// is the effective geometry opacity before ray flags that force opacity one
/// way or the other.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayQueryCandidate {
    pub hit: RayQueryHit,
    pub opaque: bool,
}

/// Backend used by the CPU interpreter to resolve acceleration-structure
/// intersection. Implementations are supplied by tests or integrating crates;
/// xenora-dxil deliberately does not depend on a particular scene backend.
pub trait RayQueryBackend: fmt::Debug + Send + Sync {
    fn trace_closest(
        &self,
        binding: usize,
        ray: &RayQueryRay,
    ) -> Result<Option<RayQueryHit>, String>;

    /// Return triangle intersections in front-to-back order for bounded
    /// non-opaque candidate traversal. The default preserves the original
    /// opaque-only integration contract by treating the closest hit as opaque.
    fn trace_candidates(
        &self,
        binding: usize,
        ray: &RayQueryRay,
    ) -> Result<Vec<RayQueryCandidate>, String> {
        Ok(self
            .trace_closest(binding, ray)?
            .into_iter()
            .map(|hit| RayQueryCandidate { hit, opaque: true })
            .collect())
    }
}

#[derive(Clone, Debug, Default)]
struct RayQueryState {
    valid: bool,
    aborted: bool,
    ray: Option<RayQueryRay>,
    hit: Option<RayQueryHit>,
    pending: Option<RayQueryHit>,
    candidates: Vec<RayQueryCandidate>,
    next_candidate: usize,
}

fn advance_ray_query(state: &mut RayQueryState) -> bool {
    if state.aborted {
        return false;
    }
    let ray = state.ray.map(|ray| ray.flags).unwrap_or(0);
    while let Some(candidate) = state.candidates.get(state.next_candidate).copied() {
        state.next_candidate += 1;
        if state
            .hit
            .is_some_and(|hit| candidate.hit.distance > hit.distance)
        {
            // A committed hit becomes the current far bound; farther candidates
            // are outside the remaining ray extent.
            state.next_candidate = state.candidates.len();
            return false;
        }
        let forced_opaque = ray & 1 != 0;
        let forced_nonopaque = ray & 2 != 0;
        if (candidate.opaque || forced_opaque) && !forced_nonopaque {
            state.hit = Some(candidate.hit);
        } else {
            state.pending = Some(candidate.hit);
            return true;
        }
    }
    false
}

#[derive(Clone, Debug, Default)]
pub struct Bindings {
    pub cbv: Vec<Vec<u32>>,
    pub srv: Vec<Vec<u32>>,
    pub uav: Vec<Vec<u32>>,
    /// SM 6.6 resource descriptor heap entries. Entries are indexed with
    /// CreateHandleFromHeap and typed by AnnotateHandle.
    pub resource_heap: Vec<HeapResource>,
    /// SM 6.6 sampler descriptor heap entries. The bounded sampler profile is
    /// normalized coordinates, nearest filtering and clamp addressing.
    pub sampler_heap: Vec<SamplerDescriptor>,
    /// Acceleration-structure backend for the bounded opaque RayQuery profile.
    /// Static binding zero is the only admitted acceleration-structure binding.
    pub raytracing: Option<Arc<dyn RayQueryBackend>>,
    /// A single, tightly packed RGBA8Unorm 2D image. The selected
    /// sampler profile is normalized coordinates, nearest and clamp.
    pub texture: Option<Texture2D>,
}

#[derive(Clone, Debug)]
pub enum HeapResource {
    Buffer { data: Vec<u32>, writable: bool },
    Texture(Texture2D),
    CBuffer(Vec<u32>),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SamplerDescriptor;
#[derive(Clone, Debug)]
pub struct Texture2D {
    pub width: u32,
    pub height: u32,
    pub rgba8: Vec<u8>,
}
impl Texture2D {
    fn validate(&self) -> Result<(), Error> {
        let pixels = (self.width as usize)
            .checked_mul(self.height as usize)
            .ok_or(Error::Limit("texture size"))?;
        if pixels == 0 || pixels > MAX_PIXELS || pixels.checked_mul(4) != Some(self.rgba8.len()) {
            return Err(fault("texture extent or RGBA8 byte count"));
        }
        Ok(())
    }
    fn offset(&self, x: i64, y: i64) -> Option<usize> {
        if x < 0 || y < 0 || x >= i64::from(self.width) || y >= i64::from(self.height) {
            return None;
        }
        Some((y as usize * self.width as usize + x as usize) * 4)
    }
    fn read(&self, x: i64, y: i64) -> [u8; 4] {
        self.offset(x, y).map_or([0; 4], |offset| {
            std::array::from_fn(|i| self.rgba8[offset + i])
        })
    }
    fn sample(&self, x: f32, y: f32) -> Result<[u8; 4], Error> {
        if !x.is_finite() || !y.is_finite() {
            return Err(fault("nonfinite texture coordinate"));
        }
        let x = (x.clamp(0.0, 1.0) * self.width as f32).floor() as i64;
        let y = (y.clamp(0.0, 1.0) * self.height as f32).floor() as i64;
        Ok(self.read(
            x.min(i64::from(self.width) - 1),
            y.min(i64::from(self.height) - 1),
        ))
    }
}
type LaneIdentity = ([u32; 3], usize);

#[derive(Default)]
struct Access {
    writer: Option<LaneIdentity>,
    reader: Option<LaneIdentity>,
    multiple_readers: bool,
}
#[derive(Default)]
struct WriteTracker {
    words: BTreeMap<(u32, usize, usize), Access>,
}
impl WriteTracker {
    fn access(
        &mut self,
        class: u32,
        binding: usize,
        offset: usize,
        lane: &Lane,
        write: bool,
    ) -> Result<(), Error> {
        let id = (lane.group, lane.index);
        let access = self.words.entry((class, binding, offset)).or_default();
        if access.writer.is_some_and(|previous| previous != id) {
            return Err(fault("unsynchronized UAV access across dispatch lanes"));
        }
        if write {
            if access.reader.is_some_and(|reader| reader != id) || access.multiple_readers {
                return Err(fault("unsynchronized UAV write across dispatch lanes"));
            }
            access.writer = Some(id);
        } else {
            if access.reader.is_some_and(|reader| reader != id) {
                access.multiple_readers = true;
            }
            access.reader = Some(id);
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RuntimeHandle {
    class: u32,
    binding: usize,
    heap: bool,
    shape: u32,
    stride: Option<u32>,
    component_type: Option<u32>,
}

#[derive(Clone, Debug)]
enum RuntimeValue {
    Undef,
    Scalar(u64),
    Aggregate(Vec<RuntimeValue>),
    Handle(RuntimeHandle),
    Pointer { global: usize, word: usize },
}
impl RuntimeValue {
    fn scalar(&self) -> Result<u64, Error> {
        match self {
            Self::Scalar(n) => Ok(*n),
            _ => Err(fault("expected defined scalar")),
        }
    }
    fn word(&self) -> Result<u32, Error> {
        Ok(self.scalar()? as u32)
    }
    fn float(&self) -> Result<f32, Error> {
        Ok(f32::from_bits(self.word()?))
    }
    fn boolean(&self) -> Result<bool, Error> {
        match self.scalar()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(fault("expected i1")),
        }
    }
    fn pointer(&self) -> Result<(usize, usize), Error> {
        match self {
            Self::Pointer { global, word } => Ok((*global, *word)),
            _ => Err(fault("expected shared pointer")),
        }
    }
    fn handle(&self) -> Result<RuntimeHandle, Error> {
        match self {
            Self::Handle(handle) => Ok(*handle),
            _ => Err(fault("expected resource handle")),
        }
    }
}
fn fault(reason: &'static str) -> Error {
    Error::Execution(reason)
}
fn word(n: u32) -> RuntimeValue {
    RuntimeValue::Scalar(n as u64)
}
fn float(n: f32) -> RuntimeValue {
    word(n.to_bits())
}
fn boolean(n: bool) -> RuntimeValue {
    word(n as u32)
}
fn checked_product(a: [u32; 3]) -> Result<usize, Error> {
    a.into_iter().try_fold(1usize, |p, n| {
        p.checked_mul(n as usize)
            .ok_or(Error::Limit("dispatch dimensions"))
    })
}
fn integer_width(ty: &Type) -> Result<u32, Error> {
    match ty {
        Type::Int(w) => Ok(*w),
        _ => Err(fault("expected integer type")),
    }
}
fn mask(w: u32) -> u64 {
    if w >= 64 { u64::MAX } else { (1u64 << w) - 1 }
}
fn signed(v: u64, w: u32) -> i64 {
    ((v << (64 - w)) as i64) >> (64 - w)
}
fn bin(opcode: u64, ty: &Type, a: &RuntimeValue, b: &RuntimeValue) -> Result<RuntimeValue, Error> {
    if *ty == Type::Float {
        let (a, b) = (a.float()?, b.float()?);
        return Ok(float(match opcode {
            0 => a + b,
            1 => a - b,
            2 => a * b,
            4 => a / b,
            6 => a % b,
            _ => return Err(fault("floating binary opcode")),
        }));
    }
    let w = integer_width(ty)?;
    let a = a.scalar()? & mask(w);
    let b = b.scalar()? & mask(w);
    let n = match opcode {
        0 => a.wrapping_add(b),
        1 => a.wrapping_sub(b),
        2 => a.wrapping_mul(b),
        3 => a.checked_div(b).ok_or(fault("integer divide by zero"))?,
        4 => {
            let (a, b) = (signed(a, w), signed(b, w));
            let min = if w == 64 {
                i64::MIN
            } else {
                -(1i64 << (w - 1))
            };
            if a == min && b == -1 {
                return Err(fault("signed division overflow"));
            }
            a.checked_div(b).ok_or(fault("signed division by zero"))? as u64
        }
        5 => a.checked_rem(b).ok_or(fault("integer remainder by zero"))?,
        6 => {
            let (a, b) = (signed(a, w), signed(b, w));
            let min = if w == 64 {
                i64::MIN
            } else {
                -(1i64 << (w - 1))
            };
            if a == min && b == -1 {
                return Err(fault("signed remainder overflow"));
            }
            a.checked_rem(b).ok_or(fault("signed remainder by zero"))? as u64
        }
        7..=9 => {
            if b >= w as u64 {
                return Err(fault("shift count out of range"));
            }
            match opcode {
                7 => a << b,
                8 => a >> b,
                _ => (signed(a, w) >> b) as u64,
            }
        }
        10 => a & b,
        11 => a | b,
        12 => a ^ b,
        _ => return Err(fault("integer binary opcode")),
    };
    Ok(RuntimeValue::Scalar(n & mask(w)))
}
fn cmp(
    predicate: u64,
    ty: &Type,
    a: &RuntimeValue,
    b: &RuntimeValue,
) -> Result<RuntimeValue, Error> {
    let result = if *ty == Type::Float {
        let (a, b) = (a.float()?, b.float()?);
        let ordered = !a.is_nan() && !b.is_nan();
        match predicate {
            0 => false,
            1 => ordered && a == b,
            2 => ordered && a > b,
            3 => ordered && a >= b,
            4 => ordered && a < b,
            5 => ordered && a <= b,
            6 => ordered && a != b,
            7 => ordered,
            8 => !ordered,
            9 => !ordered || a == b,
            10 => !ordered || a > b,
            11 => !ordered || a >= b,
            12 => !ordered || a < b,
            13 => !ordered || a <= b,
            14 => !ordered || a != b,
            15 => true,
            _ => return Err(fault("floating comparison predicate")),
        }
    } else {
        let w = integer_width(ty)?;
        let (a, b) = (a.scalar()? & mask(w), b.scalar()? & mask(w));
        let (sa, sb) = (signed(a, w), signed(b, w));
        match predicate {
            32 => a == b,
            33 => a != b,
            34 => a > b,
            35 => a >= b,
            36 => a < b,
            37 => a <= b,
            38 => sa > sb,
            39 => sa >= sb,
            40 => sa < sb,
            41 => sa <= sb,
            _ => return Err(fault("integer comparison predicate")),
        }
    };
    Ok(boolean(result))
}
fn cast(opcode: u64, src: &Type, dst: &Type, value: &RuntimeValue) -> Result<RuntimeValue, Error> {
    let bits = value.scalar()?;
    let result = match opcode {
        0 | 1 => bits & mask(integer_width(dst)?),
        2 => signed(bits, integer_width(src)?) as u64 & mask(integer_width(dst)?),
        3 | 4 => {
            let f = value.float()? as f64;
            let width = integer_width(dst)?;
            let (min, max) = if opcode == 3 {
                (0.0, 2f64.powi(width as i32))
            } else {
                (-2f64.powi(width as i32 - 1), 2f64.powi(width as i32 - 1))
            };
            if !f.is_finite() || f.trunc() < min || f.trunc() >= max {
                return Err(fault("float to integer out of range"));
            }
            if opcode == 3 {
                f as u64
            } else {
                (f as i64) as u64 & mask(width)
            }
        }
        5 => (bits as f32).to_bits() as u64,
        6 => (signed(bits, integer_width(src)?) as f32).to_bits() as u64,
        11 => bits,
        _ => return Err(fault("unsupported cast")),
    };
    Ok(RuntimeValue::Scalar(result))
}

fn initial_values(module: &Module) -> Result<Vec<RuntimeValue>, Error> {
    let mut values = vec![RuntimeValue::Undef; module.values.len()];
    for (i, value) in module.values.iter().enumerate() {
        values[i] = match &value.kind {
            ValueKind::Constant(Constant::Bits(n)) => RuntimeValue::Scalar(*n),
            ValueKind::Constant(Constant::Null) => RuntimeValue::Scalar(0),
            ValueKind::Constant(Constant::Data(_) | Constant::Cast { .. }) => {
                return Err(Error::Unsupported("constant execution"));
            }
            ValueKind::Constant(Constant::Aggregate(ids)) => {
                let mut fields = Vec::new();
                for &id in ids {
                    if id >= i {
                        return Err(Error::Unsupported("forward aggregate operand"));
                    }
                    fields.push(values[id].clone());
                }
                RuntimeValue::Aggregate(fields)
            }
            ValueKind::Global => RuntimeValue::Pointer { global: i, word: 0 },
            _ => RuntimeValue::Undef,
        };
    }
    Ok(values)
}
#[derive(Clone)]
struct Lane {
    values: Vec<RuntimeValue>,
    block: usize,
    ip: usize,
    done: bool,
    transitions: usize,
    discarded: bool,
    local: [u32; 3],
    group: [u32; 3],
    index: usize,
    inputs: Vec<[f32; 4]>,
    outputs: Vec<[f32; 4]>,
    ray_queries: Vec<RayQueryState>,
}
impl Lane {
    fn new(
        module: &Module,
        initial: &[RuntimeValue],
        index: usize,
        group: [u32; 3],
        inputs: &[[f32; 4]],
    ) -> Self {
        let x = module.threads[0] as usize;
        let y = module.threads[1] as usize;
        Self {
            values: initial.to_vec(),
            block: 0,
            ip: 0,
            done: false,
            transitions: 0,
            discarded: false,
            local: [
                (index % x) as u32,
                (index / x % y) as u32,
                (index / x / y) as u32,
            ],
            group,
            index,
            inputs: inputs.to_vec(),
            outputs: vec![[f32::NAN; 4]; module.outputs.len()],
            ray_queries: Vec::new(),
        }
    }
    fn value(&self, id: usize) -> Result<&RuntimeValue, Error> {
        self.values.get(id).ok_or(fault("value ID"))
    }
    fn transition(&mut self, module: &Module, target: usize) -> Result<(), Error> {
        self.transitions += 1;
        // The MSL state machine admits at most 4096 executed blocks,
        // including the entry and final return block.
        if self.transitions >= MAX_TRANSITIONS {
            return Err(Error::Limit("block transitions"));
        }
        // LLVM phi assignments are simultaneous. Capture every source before
        // writing any destination, even when two loop phis exchange values.
        let mut updates = Vec::new();
        let block = module.blocks.get(target).ok_or(fault("branch target"))?;
        let mut ip = 0;
        for instruction in &block.instructions {
            let Op::Phi(edges) = &instruction.op else {
                break;
            };
            let value = edges
                .iter()
                .find(|(_, pred)| *pred == self.block)
                .ok_or(fault("missing phi incoming edge"))?
                .0;
            updates.push((
                instruction.result.ok_or(fault("phi destination"))?,
                self.value(value)?.clone(),
            ));
            ip += 1;
        }
        for (dst, src) in updates {
            self.values[dst] = src;
        }
        self.block = target;
        self.ip = ip;
        Ok(())
    }
}
#[derive(Clone, Debug, Default)]
struct MeshGroupState {
    counts: Option<(u32, u32)>,
    vertices: BTreeMap<(u32, u32, u32, u32), u32>,
    primitives: BTreeMap<(u32, u32, u32, u32), u32>,
    indices: BTreeMap<u32, [u32; 3]>,
    dispatch: Option<(u32, u32, u32, Vec<u32>)>,
}

impl MeshGroupState {
    fn counts(&self) -> Result<(u32, u32), Error> {
        self.counts
            .ok_or(fault("mesh output counts not initialized"))
    }
    fn set_counts(&mut self, vertices: u32, primitives: u32) -> Result<(), Error> {
        let counts = (vertices, primitives);
        if self.counts.is_some_and(|old| old != counts) {
            return Err(fault("nonuniform mesh output counts"));
        }
        self.counts = Some(counts);
        Ok(())
    }
    fn check_mesh_index(&self, module: &Module, vertex: bool, index: u32) -> Result<(), Error> {
        let mesh = module.mesh.as_ref().ok_or(fault("mesh state missing"))?;
        let (vertices, primitives) = self.counts()?;
        let (count, maximum) = if vertex {
            (vertices, mesh.max_vertices)
        } else {
            (primitives, mesh.max_primitives)
        };
        if index >= count || count > maximum {
            return Err(fault("mesh output index or count"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct SharedWord {
    value: Option<u32>,
    owner: Option<usize>,
    reader: Option<usize>,
    multiple_readers: bool,
}
impl SharedWord {
    fn new() -> Self {
        Self {
            value: None,
            owner: None,
            reader: None,
            multiple_readers: false,
        }
    }
    fn write(&mut self, lane: usize, value: u32) -> Result<(), Error> {
        if self.owner.is_some_and(|owner| owner != lane)
            || self.reader.is_some_and(|r| r != lane)
            || self.multiple_readers
        {
            return Err(fault("unsynchronized threadgroup write"));
        }
        self.owner = Some(lane);
        self.value = Some(value);
        Ok(())
    }
    fn read(&mut self, lane: usize) -> Result<u32, Error> {
        if self.owner.is_some_and(|writer| writer != lane) {
            return Err(fault("unsynchronized threadgroup read"));
        }
        if self.reader.is_some_and(|r| r != lane) {
            self.multiple_readers = true;
        }
        self.reader = Some(lane);
        self.value.ok_or(fault("uninitialized threadgroup read"))
    }
    fn synchronize(&mut self) {
        self.owner = None;
        self.reader = None;
        self.multiple_readers = false;
    }
}
type Shared = Vec<Option<Vec<SharedWord>>>;
fn type_words(module: &Module, ty: usize, depth: usize) -> Result<usize, Error> {
    if depth > 32 {
        return Err(Error::Limit("groupshared type depth"));
    }
    match module.types.get(ty).ok_or(fault("groupshared type"))? {
        Type::Int(32) | Type::Float => Ok(1),
        Type::Array { element, count } => type_words(module, *element, depth + 1)?
            .checked_mul(*count as usize)
            .ok_or(Error::Limit("groupshared type size")),
        Type::Struct(fields) => fields.iter().try_fold(0usize, |total, &field| {
            total
                .checked_add(type_words(module, field, depth + 1)?)
                .ok_or(Error::Limit("groupshared type size"))
        }),
        _ => Err(Error::Unsupported("groupshared type")),
    }
}

fn shared_memory(module: &Module, payload: Option<&[u32]>) -> Result<Shared, Error> {
    let mut memory = vec![None; module.values.len() + 1];
    let mut total = 0usize;
    for (id, value) in module.values.iter().enumerate() {
        if value.kind != ValueKind::Global {
            continue;
        }
        if let Type::Pointer {
            pointee,
            address_space: 3,
        } = module.types[value.ty]
        {
            let count = type_words(module, pointee, 0)?;
            total = total
                .checked_add(count)
                .ok_or(Error::Limit("shared memory"))?;
            if total > 8192 {
                return Err(Error::Limit("shared memory"));
            }
            memory[id] = Some(vec![SharedWord::new(); count]);
        }
    }
    if let Some(words) = payload {
        total = total
            .checked_add(words.len())
            .ok_or(Error::Limit("shared memory"))?;
        if total > 8192 || words.len() > 4096 {
            return Err(Error::Limit("shared memory"));
        }
        memory[module.values.len()] = Some(
            words
                .iter()
                .map(|&value| SharedWord {
                    value: Some(value),
                    owner: None,
                    reader: None,
                    multiple_readers: false,
                })
                .collect(),
        );
    }
    Ok(memory)
}
fn shared_word<'a>(
    memory: &'a mut Shared,
    pointer: &RuntimeValue,
) -> Result<&'a mut SharedWord, Error> {
    let (id, offset) = pointer.pointer()?;
    memory
        .get_mut(id)
        .and_then(Option::as_mut)
        .and_then(|array| array.get_mut(offset))
        .ok_or(fault("groupshared access out of bounds"))
}

fn field_offset(
    module: &Module,
    lane: &Lane,
    mut object_type: usize,
    indices: &[usize],
) -> Result<usize, Error> {
    if indices.is_empty() || lane.value(indices[0])?.word()? != 0 {
        return Err(fault("groupshared outer GEP index"));
    }
    let mut offset = 0usize;
    for &index_id in &indices[1..] {
        let index = lane.value(index_id)?.word()? as usize;
        let (stride, next, extra) = match module.types.get(object_type).ok_or(fault("GEP type"))? {
            Type::Struct(fields) => {
                let field = *fields.get(index).ok_or(fault("structure GEP field"))?;
                let mut prefix = 0usize;
                for &prior in &fields[..index] {
                    prefix = prefix
                        .checked_add(type_words(module, prior, 0)?)
                        .ok_or(fault("groupshared offset overflow"))?;
                }
                (0usize, field, prefix)
            }
            Type::Array { element, count } => {
                if index >= *count as usize {
                    return Err(fault("array GEP index"));
                }
                (type_words(module, *element, 0)?, *element, 0)
            }
            Type::Int(32) | Type::Float => (1usize, object_type, 0),
            _ => return Err(Error::Unsupported("GEP aggregate shape")),
        };
        offset = offset
            .checked_add(
                index
                    .checked_mul(stride)
                    .and_then(|n| n.checked_add(extra))
                    .ok_or(fault("groupshared offset overflow"))?,
            )
            .ok_or(fault("groupshared offset overflow"))?;
        object_type = next;
    }
    Ok(offset)
}

fn resource_words<'a>(bindings: &'a Bindings, handle: &RuntimeValue) -> Result<&'a [u32], Error> {
    let handle = handle.handle()?;
    if handle.heap {
        return match bindings.resource_heap.get(handle.binding) {
            Some(HeapResource::Buffer { data, .. } | HeapResource::CBuffer(data)) => Ok(data),
            _ => Err(fault("missing heap buffer descriptor")),
        };
    }
    let list = match handle.class {
        0 => &bindings.srv,
        1 => &bindings.uav,
        2 => &bindings.cbv,
        _ => return Err(fault("resource handle class")),
    };
    list.get(handle.binding)
        .map(Vec::as_slice)
        .ok_or(fault("missing resource binding"))
}

fn resource_words_mut(
    bindings: &mut Bindings,
    handle: RuntimeHandle,
) -> Result<&mut Vec<u32>, Error> {
    if handle.heap {
        return match bindings.resource_heap.get_mut(handle.binding) {
            Some(HeapResource::Buffer {
                data,
                writable: true,
            }) => Ok(data),
            _ => Err(fault("missing writable heap buffer descriptor")),
        };
    }
    if handle.class != 1 {
        return Err(fault("resource handle class"));
    }
    bindings
        .uav
        .get_mut(handle.binding)
        .ok_or(fault("missing writable buffer"))
}

fn texture_for(bindings: &Bindings, handle: RuntimeHandle) -> Result<&Texture2D, Error> {
    if handle.heap {
        match bindings.resource_heap.get(handle.binding) {
            Some(HeapResource::Texture(texture)) => Ok(texture),
            _ => Err(fault("missing heap texture descriptor")),
        }
    } else {
        bindings
            .texture
            .as_ref()
            .ok_or(fault("missing texture binding"))
    }
}

fn texture_for_mut(
    bindings: &mut Bindings,
    handle: RuntimeHandle,
) -> Result<&mut Texture2D, Error> {
    if handle.heap {
        match bindings.resource_heap.get_mut(handle.binding) {
            Some(HeapResource::Texture(texture)) => Ok(texture),
            _ => Err(fault("missing writable heap texture descriptor")),
        }
    } else {
        bindings
            .texture
            .as_mut()
            .ok_or(fault("missing texture store binding"))
    }
}

fn resource_for(module: &Module, handle: &RuntimeValue) -> Result<RuntimeHandle, Error> {
    let handle = handle.handle()?;
    if handle.heap {
        if handle.shape == u32::MAX {
            return Err(fault("unannotated heap resource handle"));
        }
        return Ok(handle);
    }
    module
        .resources
        .iter()
        .find(|r| r.class == handle.class && r.binding as usize == handle.binding)
        .map(|resource| RuntimeHandle {
            class: resource.class,
            binding: resource.binding as usize,
            heap: false,
            shape: resource.shape,
            stride: resource.stride,
            component_type: resource.component_type,
        })
        .ok_or(fault("resource metadata binding"))
}

fn buffer_offset(
    resource: RuntimeHandle,
    index: u32,
    element_offset: &RuntimeValue,
    component_mask: u32,
) -> Result<usize, Error> {
    let byte = match resource.shape {
        11 => u64::from(index),
        12 => {
            let stride = resource.stride.ok_or(fault("structured stride"))?;
            let offset = element_offset.word()?;
            let width = (32 - component_mask.leading_zeros()) * 4;
            if offset % 4 != 0 || offset.checked_add(width).is_none_or(|end| end > stride) {
                return Err(fault("structured component range"));
            }
            u64::from(index) * u64::from(stride) + u64::from(offset)
        }
        _ => return Err(fault("buffer resource shape")),
    };
    if byte % 4 != 0 {
        return Err(fault("unaligned buffer coordinate"));
    }
    usize::try_from(byte / 4).map_err(|_| fault("buffer coordinate overflow"))
}

fn texture_components(bytes: [u8; 4]) -> RuntimeValue {
    let mut values = bytes
        .into_iter()
        .map(|v| float(f32::from(v) / 255.0))
        .collect::<Vec<_>>();
    values.push(RuntimeValue::Undef); // resource status is outside this profile
    RuntimeValue::Aggregate(values)
}

fn aggregate_load(words: &[u32], offset: usize, count: usize) -> Result<RuntimeValue, Error> {
    let end = offset
        .checked_add(count)
        .ok_or(fault("resource offset overflow"))?;
    let data = words
        .get(offset..end)
        .ok_or(fault("resource read out of bounds"))?;
    Ok(RuntimeValue::Aggregate(
        data.iter().copied().map(word).collect(),
    ))
}

fn unary(opcode: u32, a: f32) -> Result<f32, Error> {
    Ok(match opcode {
        6 => a.abs(),
        7 => {
            if a.is_nan() {
                0.0
            } else {
                a.clamp(0.0, 1.0)
            }
        }
        12 => a.cos(),
        13 => a.sin(),
        14 => a.tan(),
        15 => a.acos(),
        16 => a.asin(),
        17 => a.atan(),
        18 => a.cosh(),
        19 => a.sinh(),
        20 => a.tanh(),
        21 => a.exp2(),
        22 => {
            let fraction = a - a.floor();
            // DXIL Frc is in [0, 1). Subtraction can round a negative
            // fraction near zero to exactly one in binary32.
            if fraction >= 1.0 {
                f32::from_bits(0x3f7f_ffff)
            } else {
                fraction
            }
        }
        23 => a.log2(),
        24 => a.sqrt(),
        25 => a.sqrt().recip(),
        26 => a.round_ties_even(),
        27 => a.floor(),
        28 => a.ceil(),
        29 => a.trunc(),
        _ => return Err(Error::Unsupported("DXIL unary opcode")),
    })
}

fn annotated_properties(
    value: &RuntimeValue,
    sampler_heap: bool,
) -> Result<(u32, u32, Option<u32>, Option<u32>), Error> {
    let RuntimeValue::Aggregate(fields) = value else {
        return Err(fault("resource properties constant"));
    };
    if fields.len() != 2 {
        return Err(fault("resource properties word count"));
    }
    let raw0 = fields[0].word()?;
    let raw1 = fields[1].word()?;
    let kind = raw0 & 0xff;
    let is_uav = raw0 & (1 << 12) != 0;
    let component = raw1 & 0xff;
    let props = match kind {
        2 => (u32::from(is_uav), 2, None, Some(component)),
        11 => (u32::from(is_uav), 11, None, None),
        12 => (u32::from(is_uav), 12, Some(raw1), None),
        13 if !is_uav => (2, raw1, None, None),
        14 if !is_uav => (3, 0, None, None),
        _ => return Err(Error::Unsupported("annotated heap resource kind")),
    };
    if (props.0 == 3) != sampler_heap {
        return Err(fault("annotateHandle heap class"));
    }
    Ok(props)
}

// Collective calls are handled by the group scheduler, rather than from a
// single lane. All other calls execute against the current lane's values.
#[allow(clippy::too_many_arguments)]
fn call(
    module: &Module,
    lane: &mut Lane,
    bindings: &mut Bindings,
    memory: &Shared,
    mesh: &mut MeshGroupState,
    opcode: u32,
    args: &[usize],
    result: Option<usize>,
    writes: &mut WriteTracker,
) -> Result<Option<RuntimeValue>, Error> {
    let value = |n: usize| -> Result<&RuntimeValue, Error> {
        lane.value(*args.get(n).ok_or(fault("call argument"))?)
    };
    let w = |n| value(n)?.word();
    let f = |n| value(n)?.float();
    let d = |n| Ok::<_, Error>(f64::from_bits(value(n)?.scalar()?));
    let output = match opcode {
        4 => {
            let id = w(0)? as usize;
            let row = w(1)?;
            let col = w(2)? as usize;
            if row != 0 {
                return Err(fault("input row out of profile"));
            }
            let input = lane
                .inputs
                .get(id)
                .and_then(|row| row.get(col))
                .ok_or(fault("input signature index"))?;
            Some(float(*input))
        }
        5 => {
            let id = w(0)? as usize;
            let row = w(1)?;
            let col = w(2)? as usize;
            let data = f(3)?;
            if row != 0 {
                return Err(fault("output row out of profile"));
            }
            *lane
                .outputs
                .get_mut(id)
                .and_then(|row| row.get_mut(col))
                .ok_or(fault("output signature index"))? = data;
            None
        }
        6 | 7 | 12..=29 => Some(float(unary(opcode, f(0)?)?)),
        8 => Some(boolean(f(0)?.is_nan())),
        9 => Some(boolean(f(0)?.is_infinite())),
        10 => Some(boolean(f(0)?.is_finite())),
        11 => Some(boolean(f(0)?.is_normal())),
        30 => Some(word(w(0)?.reverse_bits())),
        31 => Some(word(w(0)?.count_ones())),
        32 => {
            let v = w(0)?;
            Some(word(if v == 0 { u32::MAX } else { v.trailing_zeros() }))
        }
        33 => {
            let v = w(0)?;
            Some(word(if v == 0 { u32::MAX } else { v.leading_zeros() }))
        }
        34 => {
            let mut v = w(0)?;
            if (v as i32) < 0 {
                v = !v;
            }
            Some(word(if v == 0 { u32::MAX } else { v.leading_zeros() }))
        }
        35 => Some(float(f(0)?.max(f(1)?))),
        36 => Some(float(f(0)?.min(f(1)?))),
        37 => Some(word((w(0)? as i32).max(w(1)? as i32) as u32)),
        38 => Some(word((w(0)? as i32).min(w(1)? as i32) as u32)),
        39 => Some(word(w(0)?.max(w(1)?))),
        40 => Some(word(w(0)?.min(w(1)?))),
        46 => Some(float(f(0)? * f(1)? + f(2)?)),
        47 => {
            let result = d(0)?.mul_add(d(1)?, d(2)?);
            // The NaN payload is unspecified. Use one quiet NaN across backends.
            let bits = if result.is_nan() {
                0x7ff8_0000_0000_0000
            } else {
                result.to_bits()
            };
            Some(RuntimeValue::Scalar(bits))
        }
        48 | 49 => Some(word(w(0)?.wrapping_mul(w(1)?).wrapping_add(w(2)?))),
        54..=56 => {
            let n = (opcode - 52) as usize;
            let mut sum = 0.0;
            for i in 0..n {
                sum += f(i)? * f(i + n)?;
            }
            Some(float(sum))
        }
        57 => {
            let class = w(0)?;
            let id = w(1)?;
            let index = w(2)?;
            let resource = module
                .resources
                .iter()
                .find(|r| r.class == class && r.id == id)
                .ok_or(fault("unknown resource range"))?;
            if index >= resource.count {
                return Err(fault("resource range index"));
            }
            Some(RuntimeValue::Handle(RuntimeHandle {
                class,
                binding: (resource.binding + index) as usize,
                heap: false,
                shape: resource.shape,
                stride: resource.stride,
                component_type: resource.component_type,
            }))
        }
        78 => {
            let handle_value = value(0)?;
            let resource = resource_for(module, handle_value)?;
            if resource.class != 1 || !matches!(resource.shape, 11 | 12) {
                return Err(fault("atomic buffer handle"));
            }
            let operation = w(1)?;
            if operation > 8 {
                return Err(fault("atomic operation"));
            }
            let width = match module.value_type(args[5])? {
                Type::Int(32) => 32,
                Type::Int(64) => 64,
                _ => return Err(fault("atomic integer width")),
            };
            let component_mask = if width == 64 { 3 } else { 1 };
            let start = buffer_offset(resource, w(2)?, value(3)?, component_mask)?;
            let words = (width / 32) as usize;
            let new_value = value(5)?.scalar()?;
            let buffer = resource_words_mut(bindings, resource)?;
            let mut old = 0u64;
            for i in 0..words {
                old |= u64::from(
                    *buffer
                        .get(start + i)
                        .ok_or(fault("atomic read out of bounds"))?,
                ) << (32 * i);
            }
            let result = match operation {
                0 => old.wrapping_add(new_value),
                1 => old & new_value,
                2 => old | new_value,
                3 => old ^ new_value,
                4 => (old as i64).min(new_value as i64) as u64,
                5 => (old as i64).max(new_value as i64) as u64,
                6 => old.min(new_value),
                7 => old.max(new_value),
                8 => new_value,
                _ => unreachable!(),
            };
            for i in 0..words {
                let at = start + i;
                let target = buffer
                    .get_mut(at)
                    .ok_or(fault("atomic write out of bounds"))?;
                *target = (result >> (32 * i)) as u32;
            }
            Some(RuntimeValue::Scalar(old & mask(width)))
        }
        163 | 164 => {
            let signed_bytes = opcode == 163;
            let mut sum = w(2)? as i32;
            for byte in 0..4 {
                let a = ((w(0)? >> (8 * byte)) & 0xff) as i32;
                let b = ((w(1)? >> (8 * byte)) & 0xff) as i32;
                let (a, b) = if signed_bytes {
                    ((a as i8) as i32, (b as i8) as i32)
                } else {
                    (a, b)
                };
                sum = sum.wrapping_add(a.wrapping_mul(b));
            }
            Some(word(sum as u32))
        }
        216 => {
            let mut handle = value(0)?.handle()?;
            if !handle.heap {
                return Err(fault("annotateHandle input"));
            }
            let (class, shape, stride, component_type) =
                annotated_properties(value(1)?, handle.class == 3)?;
            handle.class = class;
            handle.shape = shape;
            handle.stride = stride;
            handle.component_type = component_type;
            Some(RuntimeValue::Handle(handle))
        }
        218 => {
            let sampler = value(1)?.word()? != 0;
            let binding = w(0)? as usize;
            let available = if sampler {
                binding < bindings.sampler_heap.len()
            } else {
                binding < bindings.resource_heap.len()
            };
            if !available {
                return Err(fault("descriptor heap index"));
            }
            Some(RuntimeValue::Handle(RuntimeHandle {
                class: if sampler { 3 } else { 0 },
                binding,
                heap: true,
                shape: u32::MAX,
                stride: None,
                component_type: None,
            }))
        }
        59 => {
            if value(0)?.handle()?.class != 2 {
                return Err(fault("cbuffer handle class"));
            }
            let row = w(1)?;
            let resource = resource_for(module, value(0)?)?;
            if row >= resource.shape / 16 {
                return Err(fault("constant buffer declared range"));
            }
            let offset = (row as usize)
                .checked_mul(4)
                .ok_or(fault("cbuffer offset"))?;
            Some(aggregate_load(
                resource_words(bindings, value(0)?)?,
                offset,
                4,
            )?)
        }
        60 | 62 => {
            let resource = resource_for(module, value(0)?)?;
            let sampler = value(1)?.handle()?;
            let sampler_ok = sampler.class == 3
                && if sampler.heap {
                    sampler.binding < bindings.sampler_heap.len()
                } else {
                    sampler.binding == 0
                };
            if resource.class != 0 || resource.shape != 2 || !sampler_ok {
                return Err(fault("sample resource handle"));
            }
            let texture = texture_for(bindings, resource)?;
            texture.validate()?;
            Some(texture_components(texture.sample(f(2)?, f(3)?)?))
        }
        66 => {
            let resource = resource_for(module, value(0)?)?;
            if resource.class != 0 || resource.shape != 2 {
                return Err(fault("texture load handle"));
            }
            let texture = texture_for(bindings, resource)?;
            texture.validate()?;
            let x = i64::from(w(2)? as i32);
            let y = i64::from(w(3)? as i32);
            Some(texture_components(texture.read(x, y)))
        }
        67 => {
            let resource = resource_for(module, value(0)?)?;
            if resource.class != 1 || resource.shape != 2 {
                return Err(fault("texture store handle"));
            }
            let texture = texture_for_mut(bindings, resource)?;
            texture.validate()?;
            let x = i64::from(w(1)? as i32);
            let y = i64::from(w(2)? as i32);
            let offset = texture
                .offset(x, y)
                .ok_or(fault("texture store out of bounds"))?;
            let rgba = [
                unorm8(f(4)?)?,
                unorm8(f(5)?)?,
                unorm8(f(6)?)?,
                unorm8(f(7)?)?,
            ];
            writes.access(4, 0, offset, lane, true)?;
            texture.rgba8[offset..offset + 4].copy_from_slice(&rgba);
            None
        }
        68 | 139 => {
            let handle = value(0)?;
            let resource = resource_for(module, handle)?;
            if resource.class > 1 {
                return Err(fault("buffer load handle class"));
            }
            let mask = if opcode == 139 { w(3)? } else { 15 };
            let start = buffer_offset(resource, w(1)?, value(2)?, mask)?;
            let words = resource_words(bindings, handle)?;
            let mut fields = vec![RuntimeValue::Undef; 5];
            for (i, field) in fields[..4].iter_mut().enumerate() {
                if mask & (1 << i) != 0 {
                    if resource.class == 1 {
                        writes.access(1, resource.binding, start + i, lane, false)?;
                    }
                    *field = word(
                        *words
                            .get(start + i)
                            .ok_or(fault("buffer read out of bounds"))?,
                    );
                }
            }
            Some(RuntimeValue::Aggregate(fields))
        }
        69 | 140 => {
            let handle = value(0)?;
            let resource = resource_for(module, handle)?;
            if resource.class != 1 {
                return Err(fault("buffer store handle class"));
            }
            let binding = resource.binding;
            let mask = w(7)?;
            let start = buffer_offset(resource, w(1)?, value(2)?, mask)?;
            let words = resource_words_mut(bindings, resource)?;
            for i in 0..4 {
                if mask & (1 << i) != 0 {
                    let at = start + i;
                    let target = words
                        .get_mut(at)
                        .ok_or(fault("buffer write out of bounds"))?;
                    writes.access(1, binding, at, lane, true)?;
                    *target = w(3 + i)?;
                }
            }
            None
        }
        168 => {
            mesh.set_counts(w(0)?, w(1)?)?;
            None
        }
        169 => {
            let primitive = w(0)?;
            mesh.check_mesh_index(module, false, primitive)?;
            let indices = [w(1)?, w(2)?, w(3)?];
            let (vertices, _) = mesh.counts()?;
            if indices.iter().any(|&index| index >= vertices) {
                return Err(fault("mesh vertex index out of range"));
            }
            if mesh.indices.insert(primitive, indices).is_some() {
                return Err(fault("duplicate mesh primitive indices"));
            }
            None
        }
        170 => Some(RuntimeValue::Pointer {
            global: module.values.len(),
            word: 0,
        }),
        171 | 172 => {
            let vertex_output = opcode == 171;
            let signature = w(0)?;
            let row = w(1)?;
            let column = w(2)?;
            let data = value(3)?.word()?;
            let index = w(4)?;
            mesh.check_mesh_index(module, vertex_output, index)?;
            let key = (signature, row, column, index);
            let table = if vertex_output {
                &mut mesh.vertices
            } else {
                &mut mesh.primitives
            };
            if table.insert(key, data).is_some() {
                return Err(fault("duplicate mesh output component"));
            }
            None
        }
        173 => {
            let dimensions = (w(0)?, w(1)?, w(2)?);
            let amplification = module
                .amplification
                .as_ref()
                .ok_or(fault("amplification state missing"))?;
            let bytes = amplification.payload_bytes as usize;
            let count = bytes.div_ceil(4);
            let (global, start) = value(3)?.pointer()?;
            let end = start
                .checked_add(count)
                .ok_or(fault("payload read overflow"))?;
            let payload = memory
                .get(global)
                .and_then(Option::as_ref)
                .and_then(|words| words.get(start..end))
                .ok_or(fault("payload read out of bounds"))?
                .iter()
                .map(|word| word.value.ok_or(fault("uninitialized payload word")))
                .collect::<Result<Vec<_>, _>>()?;
            let launch = (dimensions.0, dimensions.1, dimensions.2, payload);
            if mesh.dispatch.as_ref().is_some_and(|old| *old != launch) {
                return Err(fault("nonuniform dispatchMesh"));
            }
            mesh.dispatch = Some(launch);
            None
        }
        178 => {
            if lane.ray_queries.len() >= 4 {
                return Err(Error::Limit("ray query count"));
            }
            let index = lane.ray_queries.len() as u32;
            lane.ray_queries.push(RayQueryState::default());
            Some(word(index))
        }
        179 => {
            let query_index = w(0)? as usize;
            let acceleration = resource_for(module, value(1)?)?;
            if acceleration.class != 0 || acceleration.shape != 16 || acceleration.heap {
                return Err(fault("acceleration structure handle"));
            }
            let flags = w(2)?;
            if flags & !0x231 != 0 || flags & 0x30 == 0x30 || (flags & 1 != 0 && flags & 2 != 0) {
                return Err(fault("ray flags outside bounded profile"));
            }
            let ray = RayQueryRay {
                origin: [f(4)?, f(5)?, f(6)?],
                direction: [f(8)?, f(9)?, f(10)?],
                t_min: f(7)?,
                t_max: f(11)?,
                mask: w(3)?,
                flags,
            };
            if !ray
                .origin
                .iter()
                .chain(&ray.direction)
                .all(|component| component.is_finite())
                || ray.direction == [0.0; 3]
                || !ray.t_min.is_finite()
                || ray.t_min < 0.0
                || ray.t_max.is_nan()
                || ray.t_max < ray.t_min
            {
                return Err(fault("invalid ray query ray"));
            }
            let backend = bindings
                .raytracing
                .as_ref()
                .ok_or(fault("missing ray tracing backend"))?;
            let forced_opaque = ray.flags & 1 != 0;
            let (hit, candidates) = if forced_opaque {
                (
                    backend
                        .trace_closest(acceleration.binding, &ray)
                        .map_err(|_| fault("ray tracing backend"))?,
                    Vec::new(),
                )
            } else {
                (
                    None,
                    backend
                        .trace_candidates(acceleration.binding, &ray)
                        .map_err(|_| fault("ray tracing backend"))?,
                )
            };
            if candidates.len() > 4096 {
                return Err(Error::Limit("ray query candidates"));
            }
            let state = lane
                .ray_queries
                .get_mut(query_index)
                .ok_or(fault("ray query handle"))?;
            *state = RayQueryState {
                valid: true,
                aborted: false,
                ray: Some(ray),
                hit,
                pending: None,
                candidates,
                next_candidate: 0,
            };
            None
        }
        180 => {
            let query_index = w(0)? as usize;
            let state = lane
                .ray_queries
                .get(query_index)
                .ok_or(fault("ray query handle"))?;
            if !state.valid {
                return Err(fault("uninitialized ray query"));
            }
            let state = lane
                .ray_queries
                .get_mut(query_index)
                .ok_or(fault("ray query handle"))?;
            Some(boolean(advance_ray_query(state)))
        }
        181 => {
            let query_index = w(0)? as usize;
            let state = lane
                .ray_queries
                .get_mut(query_index)
                .ok_or(fault("ray query handle"))?;
            if !state.valid {
                return Err(fault("uninitialized ray query"));
            }
            state.aborted = true;
            None
        }
        182 => {
            let query_index = w(0)? as usize;
            let state = lane
                .ray_queries
                .get_mut(query_index)
                .ok_or(fault("ray query handle"))?;
            if !state.valid {
                return Err(fault("uninitialized ray query"));
            }
            if let Some(pending) = state.pending {
                state.hit = Some(pending);
            }
            None
        }
        185 => {
            let query_index = w(0)? as usize;
            let state = lane
                .ray_queries
                .get(query_index)
                .ok_or(fault("ray query handle"))?;
            if !state.valid || state.pending.is_none() {
                return Err(fault("ray query triangle candidate"));
            }
            Some(word(0))
        }
        184 | 195 | 200 | 207 | 210 => {
            let query_index = w(0)? as usize;
            let state = lane
                .ray_queries
                .get(query_index)
                .ok_or(fault("ray query handle"))?;
            if !state.valid {
                return Err(fault("uninitialized ray query"));
            }
            match opcode {
                184 => Some(word(u32::from(state.hit.is_some()))),
                195 => Some(word(state.ray.ok_or(fault("ray query ray"))?.flags)),
                200 => Some(float(state.hit.map_or(0.0, |hit| hit.distance))),
                207 => Some(word(state.hit.map_or(0, |hit| hit.instance_id))),
                210 => Some(word(state.hit.map_or(0, |hit| hit.primitive_id))),
                _ => unreachable!(),
            }
        }
        194 => {
            let query_index = w(0)? as usize;
            let component = w(1)? as usize;
            if component >= 2 {
                return Err(fault("ray query barycentric component"));
            }
            let state = lane
                .ray_queries
                .get(query_index)
                .ok_or(fault("ray query handle"))?;
            if !state.valid {
                return Err(fault("uninitialized ray query"));
            }
            Some(float(
                state.hit.map_or(0.0, |hit| hit.barycentric[component]),
            ))
        }
        196 | 197 => {
            let query_index = w(0)? as usize;
            let component = w(1)? as usize;
            if component >= 3 {
                return Err(fault("ray query world component"));
            }
            let state = lane
                .ray_queries
                .get(query_index)
                .ok_or(fault("ray query handle"))?;
            let ray = state.ray.ok_or(fault("uninitialized ray query"))?;
            Some(float(if opcode == 196 {
                ray.origin[component]
            } else {
                ray.direction[component]
            }))
        }
        198 => {
            let query_index = w(0)? as usize;
            let state = lane
                .ray_queries
                .get(query_index)
                .ok_or(fault("ray query handle"))?;
            Some(float(
                state.ray.ok_or(fault("uninitialized ray query"))?.t_min,
            ))
        }
        82 => {
            if value(0)?.boolean()? {
                lane.discarded = true;
                lane.done = true;
            }
            None
        }
        93..=95 => {
            let dim = w(0)? as usize;
            if dim > 2 {
                return Err(fault("thread ID dimension"));
            }
            let id = match opcode {
                93 => lane.group[dim]
                    .checked_mul(module.threads[dim])
                    .and_then(|n| n.checked_add(lane.local[dim]))
                    .ok_or(fault("thread identifier overflow"))?,
                94 => lane.group[dim],
                _ => lane.local[dim],
            };
            Some(word(id))
        }
        96 => Some(word(lane.index as u32)),
        101 => Some(RuntimeValue::Scalar(
            u64::from(w(0)?) | (u64::from(w(1)?) << 32),
        )),
        102 => {
            let bits = value(0)?.scalar()?;
            Some(RuntimeValue::Aggregate(vec![
                word(bits as u32),
                word((bits >> 32) as u32),
            ]))
        }
        _ => return Err(Error::Unsupported("DXIL call interpreter")),
    };
    if result.is_some() != output.is_some() {
        return Err(fault("DXIL call result"));
    }
    Ok(output)
}

fn step(
    module: &Module,
    lane: &mut Lane,
    bindings: &mut Bindings,
    memory: &mut Shared,
    mesh: &mut MeshGroupState,
    wave_size: usize,
    writes: &mut WriteTracker,
) -> Result<(), Error> {
    let instruction = &module.blocks[lane.block].instructions[lane.ip];
    let ty = |id: usize| module.value_type(id);
    let result = match &instruction.op {
        Op::Bin { opcode, lhs, rhs } => Some(bin(
            *opcode,
            ty(*lhs)?,
            lane.value(*lhs)?,
            lane.value(*rhs)?,
        )?),
        Op::Cast { opcode, value } => Some(cast(
            *opcode,
            ty(*value)?,
            ty(instruction.result.ok_or(fault("cast result"))?)?,
            lane.value(*value)?,
        )?),
        Op::Compare {
            predicate,
            lhs,
            rhs,
        } => Some(cmp(
            *predicate,
            ty(*lhs)?,
            lane.value(*lhs)?,
            lane.value(*rhs)?,
        )?),
        Op::Select { condition, yes, no } => Some(
            lane.value(if lane.value(*condition)?.boolean()? {
                *yes
            } else {
                *no
            })?
            .clone(),
        ),
        Op::ExtractElement { vector, index } => {
            let RuntimeValue::Aggregate(fields) = lane.value(*vector)? else {
                return Err(fault("extractelement source"));
            };
            let index = lane.value(*index)?.word()? as usize;
            Some(
                fields
                    .get(index)
                    .ok_or(fault("extractelement index"))?
                    .clone(),
            )
        }
        Op::Extract { aggregate, indices } => {
            let mut value = lane.value(*aggregate)?;
            for &index in indices {
                let RuntimeValue::Aggregate(fields) = value else {
                    return Err(fault("extractvalue source"));
                };
                value = fields.get(index).ok_or(fault("extractvalue index"))?;
            }
            Some(value.clone())
        }
        Op::Gep { pointer, indices } => {
            let (global, mut offset) = lane.value(*pointer)?.pointer()?;
            // The execution profile admits only a pointer to an array,
            // indexed with a zero outer index, or a scalar pointer.
            let Type::Pointer { pointee, .. } = ty(*pointer)? else {
                return Err(fault("GEP pointer type"));
            };
            offset = offset
                .checked_add(field_offset(module, lane, *pointee, indices)?)
                .ok_or(fault("groupshared offset overflow"))?;
            Some(RuntimeValue::Pointer {
                global,
                word: offset,
            })
        }
        Op::Load { pointer } => Some(word(
            shared_word(memory, lane.value(*pointer)?)?.read(lane.index)?,
        )),
        Op::Store { pointer, value } => {
            let pointer = lane.value(*pointer)?;
            if pointer.pointer()?.0 == module.values.len() {
                return Err(fault("mesh payload is read-only"));
            }
            shared_word(memory, pointer)?.write(lane.index, lane.value(*value)?.word()?)?;
            None
        }
        Op::Call { opcode, args } => match opcode {
            110 => Some(boolean(lane.index.is_multiple_of(wave_size))),
            111 => Some(word((lane.index % wave_size) as u32)),
            112 => Some(word(wave_size as u32)),
            _ => call(
                module,
                lane,
                bindings,
                memory,
                mesh,
                *opcode,
                args,
                instruction.result,
                writes,
            )?,
        },
        Op::Branch(target) => {
            lane.transition(module, *target)?;
            return Ok(());
        }
        Op::CondBranch { condition, yes, no } => {
            let target = if lane.value(*condition)?.boolean()? {
                *yes
            } else {
                *no
            };
            lane.transition(module, target)?;
            return Ok(());
        }
        Op::Switch {
            value,
            default,
            cases,
        } => {
            let scalar = lane.value(*value)?.scalar()?;
            let mut target = *default;
            for (test, block) in cases {
                if lane.value(*test)?.scalar()? == scalar {
                    target = *block;
                    break;
                }
            }
            lane.transition(module, target)?;
            return Ok(());
        }
        Op::Return => {
            lane.done = true;
            None
        }
        Op::Unreachable => return Err(fault("entered unreachable block")),
        Op::Phi(_) => return Err(fault("phi without incoming edge")),
    };
    match (instruction.result, result) {
        (Some(id), Some(value)) => lane.values[id] = value,
        (None, None) => {}
        _ => return Err(fault("instruction result mismatched")),
    }
    lane.ip += 1;
    Ok(())
}
fn collective(module: &Module, lane: &Lane) -> Option<u32> {
    if lane.done {
        return None;
    }
    match module.blocks[lane.block].instructions[lane.ip].op {
        Op::Call {
            opcode: opcode @ (80 | 113 | 114 | 117 | 118 | 119 | 120 | 165 | 166),
            ..
        } => Some(opcode),
        _ => None,
    }
}
fn same_pc(lanes: &[Lane]) -> bool {
    lanes.first().is_some_and(|first| {
        lanes
            .iter()
            .all(|lane| !lane.done && lane.block == first.block && lane.ip == first.ip)
    })
}
fn wave_call(module: &Module, lanes: &mut [Lane]) -> Result<(), Error> {
    let first = lanes.first().ok_or(fault("empty wave"))?;
    let instruction = &module.blocks[first.block].instructions[first.ip];
    let Op::Call { opcode, args } = &instruction.op else {
        return Err(fault("expected wave call"));
    };
    fn argument<'a>(
        lane: &'a Lane,
        args: &[usize],
        index: usize,
    ) -> Result<&'a RuntimeValue, Error> {
        lane.value(*args.get(index).ok_or(fault("wave argument"))?)
    }
    let mut outputs = Vec::with_capacity(lanes.len());
    match opcode {
        113 | 114 => {
            let mut reduced = *opcode == 114;
            for lane in lanes.iter() {
                let test = argument(lane, args, 0)?.boolean()?;
                if *opcode == 113 {
                    reduced |= test;
                } else {
                    reduced &= test;
                }
            }
            outputs.resize(lanes.len(), boolean(reduced));
        }
        117 => {
            for lane in lanes.iter() {
                let index = argument(lane, args, 1)?.word()? as usize;
                let source = lanes.get(index).ok_or(fault("wave read lane index"))?;
                outputs.push(argument(source, args, 0)?.clone());
            }
        }
        118 => {
            outputs.resize(lanes.len(), argument(first, args, 0)?.clone());
        }
        119 | 120 => {
            let selector = argument(first, args, 1)?.word()?;
            let unsigned = if *opcode == 119 {
                argument(first, args, 2)?.word()? != 0
            } else {
                false
            };
            let ty = module.value_type(args[0])?;
            let mut aggregate = argument(first, args, 0)?.clone();
            for lane in &lanes[1..] {
                let other = argument(lane, args, 0)?;
                if argument(lane, args, 1)?.word()? != selector
                    || (*opcode == 119 && (argument(lane, args, 2)?.word()? != 0) != unsigned)
                {
                    return Err(fault("nonuniform wave operation"));
                }
                aggregate = if *opcode == 120 {
                    let code = match selector {
                        0 => 10,
                        1 => 11,
                        2 => 12,
                        _ => return Err(fault("wave bit operation selector")),
                    };
                    bin(code, ty, &aggregate, other)?
                } else {
                    match selector {
                        0 => bin(0, ty, &aggregate, other)?,
                        1 => bin(2, ty, &aggregate, other)?,
                        2 | 3 => {
                            if *ty == Type::Float {
                                let (a, b) = (aggregate.float()?, other.float()?);
                                float(if selector == 2 { a.min(b) } else { a.max(b) })
                            } else {
                                let (a, b) = (aggregate.scalar()?, other.scalar()?);
                                let w = integer_width(ty)?;
                                let less = if unsigned {
                                    a < b
                                } else {
                                    signed(a, w) < signed(b, w)
                                };
                                if less == (selector == 2) {
                                    aggregate
                                } else {
                                    other.clone()
                                }
                            }
                        }
                        _ => return Err(fault("wave reduction selector")),
                    }
                };
            }
            outputs.resize(lanes.len(), aggregate);
        }
        165 => {
            for lane in lanes.iter() {
                let value = argument(lane, args, 0)?.word()?;
                let mut mask = 0u32;
                for (index, other) in lanes.iter().enumerate() {
                    if argument(other, args, 0)?.word()? == value {
                        mask |= 1 << index;
                    }
                }
                outputs.push(RuntimeValue::Aggregate(vec![
                    word(mask),
                    word(0),
                    word(0),
                    word(0),
                ]));
            }
        }
        166 => {
            let mut masks = Vec::with_capacity(lanes.len());
            for lane in lanes.iter() {
                masks.push(argument(lane, args, 1)?.word()?);
            }
            for (lane_index, lane) in lanes.iter().enumerate() {
                let group = masks[lane_index];
                if group & (1 << lane_index) == 0 {
                    return Err(fault("wave multi-prefix mask membership"));
                }
                for (other, &mask) in masks.iter().enumerate() {
                    if group & (1 << other) != 0 && mask != group {
                        return Err(fault("intersecting wave multi-prefix groups"));
                    }
                }
                let operation = argument(lane, args, 5)?.word()?;
                let mut aggregate = match operation {
                    0 => 0,
                    1 => u32::MAX,
                    2 | 3 => 0,
                    4 => 1,
                    _ => return Err(fault("wave multi-prefix operation")),
                };
                for prior in 0..lane_index {
                    if masks[prior] != group {
                        continue;
                    }
                    let value = argument(&lanes[prior], args, 0)?.word()?;
                    aggregate = match operation {
                        0 => aggregate.wrapping_add(value),
                        1 => aggregate & value,
                        2 => aggregate | value,
                        3 => aggregate ^ value,
                        4 => aggregate.wrapping_mul(value),
                        _ => unreachable!(),
                    };
                }
                outputs.push(word(aggregate));
            }
        }
        _ => return Err(fault("unimplemented collective")),
    }
    let result = instruction.result.ok_or(fault("collective result"))?;
    for (lane, value) in lanes.iter_mut().zip(outputs) {
        lane.values[result] = value;
        lane.ip += 1;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn execute_group(
    module: &Module,
    lanes: &mut [Lane],
    bindings: &mut Bindings,
    memory: &mut Shared,
    mesh: &mut MeshGroupState,
    wave_size: usize,
    budget: &mut usize,
    writes: &mut WriteTracker,
) -> Result<(), Error> {
    while lanes.iter().any(|lane| !lane.done) {
        let mut progress = false;
        for lane in lanes.iter_mut() {
            if lane.done || collective(module, lane).is_some() {
                continue;
            }
            *budget = budget
                .checked_sub(1)
                .ok_or(Error::Limit("execution steps"))?;
            step(module, lane, bindings, memory, mesh, wave_size, writes)?;
            progress = true;
        }
        if same_pc(lanes) && collective(module, &lanes[0]) == Some(80) {
            *budget = budget
                .checked_sub(lanes.len())
                .ok_or(Error::Limit("execution steps"))?;
            for shared in memory.iter_mut().flatten().flatten() {
                shared.synchronize();
            }
            for lane in lanes.iter_mut() {
                lane.ip += 1;
            }
            progress = true;
        }
        for wave in lanes.chunks_mut(wave_size) {
            if same_pc(wave) && collective(module, &wave[0]).is_some_and(|op| op != 80) {
                *budget = budget
                    .checked_sub(wave.len())
                    .ok_or(Error::Limit("execution steps"))?;
                wave_call(module, wave)?;
                progress = true;
            }
        }
        if !progress {
            return Err(fault("divergent barrier or wave collective"));
        }
    }
    Ok(())
}

pub fn dispatch(
    module: &Module,
    bindings: &mut Bindings,
    groups: [u32; 3],
    wave_size: u32,
) -> Result<(), Error> {
    crate::validate::validate(module)?;
    if module.stage != Stage::Compute {
        return Err(fault("dispatch requires compute shader"));
    }
    let count = checked_product(module.threads)?;
    let wave_size = wave_size as usize;
    let uses_waves = module.blocks.iter().flat_map(|b| &b.instructions).any(|i| {
        matches!(
            i.op,
            Op::Call {
                opcode: 110..=120,
                ..
            }
        )
    });
    if wave_size != 32 || (uses_waves && !count.is_multiple_of(wave_size)) {
        return Err(Error::Unsupported("wave width or partial wave"));
    }
    let group_count = checked_product(groups)?;
    if group_count == 0
        || group_count > MAX_GROUPS
        || count
            .checked_mul(module.values.len())
            .is_none_or(|n| n > MAX_LANE_VALUES)
    {
        return Err(Error::Limit("dispatch state"));
    }
    let initial = initial_values(module)?;
    let mut staging = bindings.clone();
    let mut budget = MAX_STEPS;
    let mut writes = WriteTracker::default();
    if let Some(texture) = &bindings.texture {
        texture.validate()?;
    }
    for z in 0..groups[2] {
        for y in 0..groups[1] {
            for x in 0..groups[0] {
                let mut memory = shared_memory(module, None)?;
                let mut lanes = (0..count)
                    .map(|i| Lane::new(module, &initial, i, [x, y, z], &[]))
                    .collect::<Vec<_>>();
                let mut mesh = MeshGroupState::default();
                execute_group(
                    module,
                    &mut lanes,
                    &mut staging,
                    &mut memory,
                    &mut mesh,
                    wave_size,
                    &mut budget,
                    &mut writes,
                )?;
            }
        }
    }
    *bindings = staging;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeshDispatch {
    pub groups: [u32; 3],
    pub payload: Vec<u32>,
    pub source_group: [u32; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub struct Meshlet {
    pub vertices: Vec<Vec<[u32; 4]>>,
    pub primitives: Vec<Vec<[u32; 4]>>,
    pub indices: Vec<[u32; 3]>,
    pub culled: Vec<bool>,
    pub group: [u32; 3],
}

fn threadgroup_wave_count(module: &Module, wave_size: u32) -> Result<(usize, usize), Error> {
    let count = checked_product(module.threads)?;
    let wave_size = wave_size as usize;
    let uses_waves = module.blocks.iter().flat_map(|b| &b.instructions).any(|i| {
        matches!(
            i.op,
            Op::Call {
                opcode: 110..=120 | 165 | 166,
                ..
            }
        )
    });
    if wave_size != 32 || (uses_waves && !count.is_multiple_of(wave_size)) {
        return Err(Error::Unsupported("wave width or partial wave"));
    }
    Ok((count, wave_size))
}

fn execute_threadgroup(
    module: &Module,
    bindings: &mut Bindings,
    group: [u32; 3],
    payload: Option<&[u32]>,
    wave_size: u32,
    budget: &mut usize,
    writes: &mut WriteTracker,
) -> Result<MeshGroupState, Error> {
    let (count, wave_size) = threadgroup_wave_count(module, wave_size)?;
    if count
        .checked_mul(module.values.len())
        .is_none_or(|n| n > MAX_LANE_VALUES)
    {
        return Err(Error::Limit("dispatch state"));
    }
    let initial = initial_values(module)?;
    let mut memory = shared_memory(module, payload)?;
    let mut lanes = (0..count)
        .map(|i| Lane::new(module, &initial, i, group, &[]))
        .collect::<Vec<_>>();
    let mut mesh = MeshGroupState::default();
    execute_group(
        module,
        &mut lanes,
        bindings,
        &mut memory,
        &mut mesh,
        wave_size,
        budget,
        writes,
    )?;
    Ok(mesh)
}

/// Execute the amplification stage for an initial threadgroup grid and return
/// every mesh launch in deterministic group order.
pub fn run_amplification(
    module: &Module,
    bindings: &mut Bindings,
    groups: [u32; 3],
    wave_size: u32,
) -> Result<Vec<MeshDispatch>, Error> {
    crate::validate::validate(module)?;
    if module.stage != Stage::Amplification {
        return Err(fault("amplification shader required"));
    }
    if checked_product(groups)? == 0 || checked_product(groups)? > MAX_GROUPS {
        return Err(Error::Limit("amplification grid"));
    }
    if let Some(texture) = &bindings.texture {
        texture.validate()?;
    }
    let mut staging = bindings.clone();
    let mut budget = MAX_STEPS;
    let mut writes = WriteTracker::default();
    let mut launches = Vec::new();
    for z in 0..groups[2] {
        for y in 0..groups[1] {
            for x in 0..groups[0] {
                let source = [x, y, z];
                let state = execute_threadgroup(
                    module,
                    &mut staging,
                    source,
                    None,
                    wave_size,
                    &mut budget,
                    &mut writes,
                )?;
                let (gx, gy, gz, payload) = state.dispatch.ok_or(fault("missing dispatchMesh"))?;
                let mesh_group_count = checked_product([gx, gy, gz])?;
                if mesh_group_count > MAX_GROUPS {
                    return Err(Error::Limit("mesh grid"));
                }
                if mesh_group_count == 0 {
                    continue;
                }
                launches.push(MeshDispatch {
                    groups: [gx, gy, gz],
                    payload,
                    source_group: source,
                });
            }
        }
    }
    *bindings = staging;
    Ok(launches)
}

fn materialize_meshlet(
    module: &Module,
    state: MeshGroupState,
    group: [u32; 3],
) -> Result<Meshlet, Error> {
    let (vertex_count, primitive_count) = state.counts()?;
    let mesh = module.mesh.as_ref().ok_or(fault("mesh state missing"))?;
    if vertex_count > mesh.max_vertices || primitive_count > mesh.max_primitives {
        return Err(fault("mesh output count limit"));
    }
    let mut vertices = Vec::new();
    for vertex in 0..vertex_count {
        let mut rows = Vec::new();
        for signature in &module.outputs {
            let mut components = [0u32; 4];
            for column in 0..signature.columns {
                components[column as usize] = *state
                    .vertices
                    .get(&(signature.id, 0, column, vertex))
                    .ok_or(fault("unwritten mesh vertex output"))?;
            }
            rows.push(components);
        }
        vertices.push(rows);
    }
    let mut primitives = Vec::new();
    let mut culled = Vec::new();
    for primitive in 0..primitive_count {
        let mut rows = Vec::new();
        let mut cull = false;
        for signature in &module.primitive_outputs {
            let mut components = [0u32; 4];
            for column in 0..signature.columns {
                components[column as usize] = *state
                    .primitives
                    .get(&(signature.id, 0, column, primitive))
                    .ok_or(fault("unwritten mesh primitive output"))?;
            }
            if signature.semantic_kind == 27 {
                cull = components.iter().any(|&word| word != 0);
            }
            rows.push(components);
        }
        primitives.push(rows);
        culled.push(cull);
    }
    let mut indices = Vec::new();
    for primitive in 0..primitive_count {
        indices.push(
            *state
                .indices
                .get(&primitive)
                .ok_or(fault("unwritten mesh primitive indices"))?,
        );
    }
    Ok(Meshlet {
        vertices,
        primitives,
        indices,
        culled,
        group,
    })
}

/// Execute one mesh-shader threadgroup with an immutable payload copy.
pub fn run_mesh_group(
    module: &Module,
    bindings: &mut Bindings,
    group: [u32; 3],
    payload: &[u32],
    wave_size: u32,
) -> Result<Meshlet, Error> {
    crate::validate::validate(module)?;
    if module.stage != Stage::Mesh {
        return Err(fault("mesh shader required"));
    }
    let expected = module
        .mesh
        .as_ref()
        .ok_or(fault("mesh state missing"))?
        .payload_bytes as usize;
    if payload.len() != expected.div_ceil(4) {
        return Err(fault("mesh payload byte count"));
    }
    if let Some(texture) = &bindings.texture {
        texture.validate()?;
    }
    let mut budget = MAX_STEPS;
    let mut writes = WriteTracker::default();
    let state = execute_threadgroup(
        module,
        bindings,
        group,
        Some(payload),
        wave_size,
        &mut budget,
        &mut writes,
    )?;
    materialize_meshlet(module, state, group)
}

/// Execute amplification groups followed by every launched mesh grid. The
/// payload type byte counts in the two modules must agree exactly.
pub fn run_mesh_pipeline(
    amplification: &Module,
    mesh: &Module,
    bindings: &mut Bindings,
    groups: [u32; 3],
    wave_size: u32,
) -> Result<Vec<Meshlet>, Error> {
    crate::validate::validate(amplification)?;
    crate::validate::validate(mesh)?;
    if amplification.stage != Stage::Amplification || mesh.stage != Stage::Mesh {
        return Err(fault("mesh pipeline stages"));
    }
    let amplification_payload = amplification
        .amplification
        .as_ref()
        .ok_or(fault("amplification state missing"))?
        .payload_bytes;
    let mesh_payload = mesh
        .mesh
        .as_ref()
        .ok_or(fault("mesh state missing"))?
        .payload_bytes;
    if amplification_payload != mesh_payload {
        return Err(fault("mesh payload type mismatch"));
    }
    if let Some(texture) = &bindings.texture {
        texture.validate()?;
    }
    let mut staging = bindings.clone();
    let mut budget = MAX_STEPS;
    let mut writes = WriteTracker::default();
    let mut meshlets = Vec::new();
    if checked_product(groups)? == 0 || checked_product(groups)? > MAX_GROUPS {
        return Err(Error::Limit("amplification grid"));
    }
    for z in 0..groups[2] {
        for y in 0..groups[1] {
            for x in 0..groups[0] {
                let state = execute_threadgroup(
                    amplification,
                    &mut staging,
                    [x, y, z],
                    None,
                    wave_size,
                    &mut budget,
                    &mut writes,
                )?;
                let (gx, gy, gz, payload) = state.dispatch.ok_or(fault("missing dispatchMesh"))?;
                let mesh_group_count = checked_product([gx, gy, gz])?;
                if mesh_group_count > MAX_GROUPS {
                    return Err(Error::Limit("mesh grid"));
                }
                if mesh_group_count == 0 {
                    continue;
                }
                for mz in 0..gz {
                    for my in 0..gy {
                        for mx in 0..gx {
                            let mesh_group = [mx, my, mz];
                            let state = execute_threadgroup(
                                mesh,
                                &mut staging,
                                mesh_group,
                                Some(&payload),
                                wave_size,
                                &mut budget,
                                &mut writes,
                            )?;
                            meshlets.push(materialize_meshlet(mesh, state, mesh_group)?);
                        }
                    }
                }
            }
        }
    }
    *bindings = staging;
    Ok(meshlets)
}

fn run_stage(
    module: &Module,
    bindings: &mut Bindings,
    inputs: &[[f32; 4]],
    budget: &mut usize,
) -> Result<Option<Vec<[f32; 4]>>, Error> {
    if inputs.len() != module.inputs.len() {
        return Err(fault("input signature count"));
    }
    let initial = initial_values(module)?;
    let mut lane = Lane::new(module, &initial, 0, [0, 0, 0], inputs);
    let mut memory = shared_memory(module, None)?;
    let mut writes = WriteTracker::default();
    let mut mesh = MeshGroupState::default();
    execute_group(
        module,
        std::slice::from_mut(&mut lane),
        bindings,
        &mut memory,
        &mut mesh,
        1,
        budget,
        &mut writes,
    )?;
    if !lane.discarded {
        for sig in &module.outputs {
            require_finite(&lane.outputs[sig.id as usize][..sig.columns as usize])?;
        }
    }
    Ok((!lane.discarded).then_some(lane.outputs))
}
pub fn run_vertex(
    module: &Module,
    bindings: &mut Bindings,
    inputs: &[[f32; 4]],
) -> Result<Vec<[f32; 4]>, Error> {
    crate::validate::validate(module)?;
    if module.stage != Stage::Vertex {
        return Err(fault("vertex shader required"));
    }
    let mut budget = MAX_STEPS;
    run_stage(module, bindings, inputs, &mut budget)?.ok_or(fault("vertex discarded"))
}
pub fn run_pixel(
    module: &Module,
    bindings: &mut Bindings,
    inputs: &[[f32; 4]],
) -> Result<Option<Vec<[f32; 4]>>, Error> {
    crate::validate::validate(module)?;
    if module.stage != Stage::Pixel {
        return Err(fault("pixel shader required"));
    }
    let mut budget = MAX_STEPS;
    run_stage(module, bindings, inputs, &mut budget)
}

fn edge(a: [f64; 2], b: [f64; 2], p: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
}
fn require_finite(values: &[f32]) -> Result<(), Error> {
    if values.iter().any(|value| !value.is_finite()) {
        return Err(fault("unwritten or nonfinite output component"));
    }
    Ok(())
}
fn unorm8(value: f32) -> Result<u8, Error> {
    require_finite(std::slice::from_ref(&value))?;
    Ok((value.clamp(0.0, 1.0) * 255.0).round_ties_even() as u8)
}
#[derive(Clone)]
struct RasterTriangle {
    clip: [[f32; 4]; 3],
    vertex_outputs: [Vec<[f32; 4]>; 3],
    primitive_outputs: Vec<[u32; 4]>,
}

#[derive(Clone, Copy)]
enum RasterSource {
    Vertex(usize),
    Primitive(usize),
}

#[allow(clippy::too_many_arguments)]
fn rasterize_prepared(
    pixel: &Module,
    staging: &mut Bindings,
    triangles: &[RasterTriangle],
    sources: &[Option<RasterSource>],
    output_id: usize,
    size: [usize; 2],
    clear: [u8; 4],
    initial: Option<&[u8]>,
    budget: &mut usize,
) -> Result<Vec<u8>, Error> {
    let [width, height] = size;
    let pixels = width
        .checked_mul(height)
        .ok_or(Error::Limit("raster size"))?;
    if pixels == 0 || pixels > MAX_PIXELS {
        return Err(Error::Limit("raster size"));
    }
    let mut image = if let Some(initial) = initial {
        if initial.len() != pixels * 4 {
            return Err(fault("initial raster byte count"));
        }
        initial.to_vec()
    } else {
        clear.repeat(pixels)
    };
    let mut depth_buffer = vec![f32::INFINITY; pixels];
    for triangle in triangles {
        let clip = triangle.clip;
        for p in clip {
            if p.iter().any(|v| !v.is_finite()) || p[3] <= 0.0 || p[2] < 0.0 || p[2] > p[3] {
                return Err(Error::Unsupported("raster clipping profile"));
            }
        }
        let screen = clip.map(|p| {
            [
                (p[0] as f64 / p[3] as f64 + 1.0) * width as f64 / 2.0,
                (1.0 - p[1] as f64 / p[3] as f64) * height as f64 / 2.0,
            ]
        });
        let area = edge(screen[0], screen[1], screen[2]);
        if area == 0.0 {
            continue;
        }
        let mut inputs = vec![[0.0; 4]; pixel.inputs.len()];
        for y in 0..height {
            for x in 0..width {
                let p = [x as f64 + 0.5, y as f64 + 0.5];
                let edges = [
                    edge(screen[1], screen[2], p),
                    edge(screen[2], screen[0], p),
                    edge(screen[0], screen[1], p),
                ];
                let inside = edges.iter().enumerate().all(|(i, &e)| {
                    if e * area > 0.0 {
                        return true;
                    }
                    if e != 0.0 {
                        return false;
                    }
                    let mut a = screen[(i + 1) % 3];
                    let mut b = screen[(i + 2) % 3];
                    if area < 0.0 {
                        std::mem::swap(&mut a, &mut b);
                    }
                    // Top-left fill rule in a viewport with Y increasing down.
                    b[1] < a[1] || (b[1] == a[1] && b[0] > a[0])
                });
                if !inside {
                    continue;
                }
                let bary = edges.map(|e| e / area);
                let mut denominator = 0.0;
                for i in 0..3 {
                    denominator += bary[i] / clip[i][3] as f64;
                }
                let mut depth = 0.0;
                for i in 0..3 {
                    depth += bary[i] * clip[i][2] as f64 / clip[i][3] as f64;
                }
                let depth = (depth / denominator) as f32;
                for (input, source) in inputs.iter_mut().zip(sources) {
                    *input = match source {
                        Some(RasterSource::Vertex(source)) => std::array::from_fn(|c| {
                            let mut v = 0.0;
                            for i in 0..3 {
                                v += bary[i] * triangle.vertex_outputs[i][*source][c] as f64
                                    / clip[i][3] as f64;
                            }
                            (v / denominator) as f32
                        }),
                        Some(RasterSource::Primitive(source)) => std::array::from_fn(|c| {
                            f32::from_bits(triangle.primitive_outputs[*source][c])
                        }),
                        None => [p[0] as f32, p[1] as f32, depth, denominator as f32],
                    };
                }
                let pixel_index = y * width + x;
                if depth >= depth_buffer[pixel_index] {
                    continue;
                }
                if let Some(color) = run_stage(pixel, staging, &inputs, budget)? {
                    let offset = pixel_index * 4;
                    let mut rgba = [0u8; 4];
                    for component in 0..4 {
                        rgba[component] = unorm8(color[output_id][component])?;
                    }
                    image[offset..offset + 4].copy_from_slice(&rgba);
                    depth_buffer[pixel_index] = depth;
                }
            }
        }
    }
    Ok(image)
}

/// Render the supported single triangle profile. Clip-space w must be
/// positive and depth lie in [0,w]. Perspective-correct interpolation is
/// applied at pixel centers using Metal/D3D's upper-left viewport convention.
pub fn render_triangle(
    vertex: &Module,
    pixel: &Module,
    bindings: &mut Bindings,
    positions: &[[f32; 4]; 3],
    size: [usize; 2],
    clear: [u8; 4],
) -> Result<Vec<u8>, Error> {
    crate::validate::validate(vertex)?;
    crate::validate::validate(pixel)?;
    if vertex.stage != Stage::Vertex || pixel.stage != Stage::Pixel {
        return Err(fault("raster shader stages"));
    }
    if vertex.inputs.len() != 1 || pixel.outputs.len() != 1 {
        return Err(Error::Unsupported("raster signature profile"));
    }
    let pos_id = vertex
        .outputs
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case("SV_Position"))
        .ok_or(fault("missing vertex position"))?
        .id as usize;
    let output_id = pixel
        .outputs
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case("SV_Target"))
        .ok_or(fault("missing pixel target"))?
        .id as usize;
    let mut sources = Vec::new();
    for signature in &pixel.inputs {
        if signature.name.eq_ignore_ascii_case("SV_Position") {
            sources.push(None);
        } else {
            let source = vertex
                .outputs
                .iter()
                .find(|s| {
                    s.name.eq_ignore_ascii_case(&signature.name)
                        && s.columns == signature.columns
                        && s.rows == signature.rows
                })
                .ok_or(fault("raster signature mismatch"))?;
            sources.push(Some(RasterSource::Vertex(source.id as usize)));
        }
    }
    let mut staging = bindings.clone();
    let mut budget = MAX_STEPS;
    let mut vertices = Vec::new();
    for position in positions {
        vertices.push(
            run_stage(
                vertex,
                &mut staging,
                std::slice::from_ref(position),
                &mut budget,
            )?
            .ok_or(fault("vertex discarded"))?,
        );
    }
    let triangle = RasterTriangle {
        clip: [
            vertices[0][pos_id],
            vertices[1][pos_id],
            vertices[2][pos_id],
        ],
        vertex_outputs: [
            vertices[0].clone(),
            vertices[1].clone(),
            vertices[2].clone(),
        ],
        primitive_outputs: Vec::new(),
    };
    let image = rasterize_prepared(
        pixel,
        &mut staging,
        &[triangle],
        &sources,
        output_id,
        size,
        clear,
        None,
        &mut budget,
    )?;
    *bindings = staging;
    Ok(image)
}

/// Rasterize all non-culled triangle primitives produced by mesh shader
/// threadgroups. Vertex attributes are perspective-correct; matching mesh
/// primitive attributes are flat. Depth uses the conventional less-than test.
pub fn render_meshlets(
    mesh: &Module,
    pixel: &Module,
    bindings: &mut Bindings,
    meshlets: &[Meshlet],
    size: [usize; 2],
    clear: [u8; 4],
) -> Result<Vec<u8>, Error> {
    render_meshlets_impl(mesh, pixel, bindings, meshlets, size, clear, None)
}

/// Rasterize meshlets over an existing tightly packed RGBA8 image. Pixels not
/// covered by newly emitted primitives retain their previous values, while
/// the bounded mesh depth ordering remains the renderer's documented model.
#[allow(clippy::too_many_arguments)]
pub fn render_meshlets_over(
    mesh: &Module,
    pixel: &Module,
    bindings: &mut Bindings,
    meshlets: &[Meshlet],
    size: [usize; 2],
    target: &mut [u8],
) -> Result<(), Error> {
    let image = render_meshlets_impl(mesh, pixel, bindings, meshlets, size, [0; 4], Some(target))?;
    target.copy_from_slice(&image);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn render_meshlets_impl(
    mesh: &Module,
    pixel: &Module,
    bindings: &mut Bindings,
    meshlets: &[Meshlet],
    size: [usize; 2],
    clear: [u8; 4],
    initial: Option<&[u8]>,
) -> Result<Vec<u8>, Error> {
    crate::validate::validate(mesh)?;
    crate::validate::validate(pixel)?;
    if mesh.stage != Stage::Mesh || pixel.stage != Stage::Pixel {
        return Err(fault("mesh raster shader stages"));
    }
    if pixel.outputs.len() != 1 {
        return Err(Error::Unsupported("raster signature profile"));
    }
    if mesh
        .mesh
        .as_ref()
        .is_some_and(|state| state.topology != crate::dxil::MeshOutputTopology::Triangle)
    {
        return Err(Error::Unsupported("mesh raster topology"));
    }
    let pos_id = mesh
        .outputs
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case("SV_Position"))
        .ok_or(fault("missing mesh position"))?
        .id as usize;
    let output_id = pixel
        .outputs
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case("SV_Target"))
        .ok_or(fault("missing pixel target"))?
        .id as usize;
    let mut sources = Vec::new();
    for signature in &pixel.inputs {
        if signature.name.eq_ignore_ascii_case("SV_Position") {
            sources.push(None);
            continue;
        }
        if let Some(source) = mesh.outputs.iter().find(|s| {
            s.name.eq_ignore_ascii_case(&signature.name)
                && s.columns == signature.columns
                && s.rows == signature.rows
        }) {
            sources.push(Some(RasterSource::Vertex(source.id as usize)));
        } else if let Some(source) = mesh.primitive_outputs.iter().find(|s| {
            s.name.eq_ignore_ascii_case(&signature.name)
                && s.columns == signature.columns
                && s.rows == signature.rows
        }) {
            sources.push(Some(RasterSource::Primitive(source.id as usize)));
        } else {
            return Err(fault("raster signature mismatch"));
        }
    }
    let mut triangles = Vec::new();
    for meshlet in meshlets {
        for (primitive, indices) in meshlet.indices.iter().enumerate() {
            if meshlet.culled.get(primitive).copied().unwrap_or(false) {
                continue;
            }
            let mut vertices = [Vec::new(), Vec::new(), Vec::new()];
            let mut clip = [[0.0; 4]; 3];
            for corner in 0..3 {
                let vertex = indices[corner] as usize;
                let row = meshlet
                    .vertices
                    .get(vertex)
                    .ok_or(fault("mesh vertex index"))?;
                vertices[corner] = row
                    .iter()
                    .map(|components| components.map(f32::from_bits))
                    .collect();
                clip[corner] = vertices[corner][pos_id];
            }
            triangles.push(RasterTriangle {
                clip,
                vertex_outputs: vertices,
                primitive_outputs: meshlet
                    .primitives
                    .get(primitive)
                    .cloned()
                    .unwrap_or_default(),
            });
        }
    }
    let mut staging = bindings.clone();
    let mut budget = MAX_STEPS;
    let image = rasterize_prepared(
        pixel,
        &mut staging,
        &triangles,
        &sources,
        output_id,
        size,
        clear,
        initial,
        &mut budget,
    )?;
    *bindings = staging;
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_division_checks_the_operand_width() {
        assert!(bin(4, &Type::Int(32), &word(i32::MIN as u32), &word(u32::MAX)).is_err());
        assert!(bin(6, &Type::Int(8), &word(128), &word(255)).is_err());
        assert_eq!(
            bin(4, &Type::Int(32), &word((-8i32) as u32), &word(2))
                .unwrap()
                .word()
                .unwrap(),
            (-4i32) as u32
        );
    }
    #[test]
    fn nonfinite_outputs_fail_closed() {
        for nonfinite in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(require_finite(&[0.0, 1.0, nonfinite, 1.0]).is_err());
            assert!(unorm8(nonfinite).is_err());
        }
        assert!(require_finite(&[-1.0, 0.0, 1.0, 2.0]).is_ok());
        assert_eq!(unorm8(-1.0).unwrap(), 0);
        assert_eq!(unorm8(2.0).unwrap(), 255);
    }
    #[test]
    fn shared_memory_detects_cross_lane_hazards() {
        let mut memory = SharedWord::new();
        memory.write(0, 17).unwrap();
        assert!(memory.read(1).is_err());
        memory.synchronize();
        assert_eq!(memory.read(1).unwrap(), 17);
        assert!(memory.write(0, 23).is_err());
        memory.synchronize();
        memory.write(0, 23).unwrap();
        assert_eq!(memory.read(0).unwrap(), 23);
    }
}
