// SPDX-License-Identifier: GPL-3.0-or-later
//! Deterministic scalar and threadgroup execution for the supported DXIL profile.
use crate::Error;
use crate::dxil::{Constant, Module, Op, Resource, Stage, Type, ValueKind};
use std::collections::BTreeMap;

const MAX_STEPS: usize = 1_048_576;
const MAX_TRANSITIONS: usize = 4096;
const MAX_LANE_VALUES: usize = 1_048_576;
const MAX_PIXELS: usize = 1_048_576;
const MAX_GROUPS: usize = 65_536;

#[derive(Clone, Debug, Default)]
pub struct Bindings {
    pub cbv: Vec<Vec<u32>>,
    pub srv: Vec<Vec<u32>>,
    pub uav: Vec<Vec<u32>>,
    /// A single, tightly packed RGBA8Unorm 2D image. The selected
    /// sampler profile is normalized coordinates, nearest and clamp.
    pub texture: Option<Texture2D>,
}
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
#[derive(Clone, Debug)]
enum RuntimeValue {
    Undef,
    Scalar(u64),
    Aggregate(Vec<RuntimeValue>),
    Handle { class: u32, binding: usize },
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
    fn handle(&self) -> Result<(u32, usize), Error> {
        match self {
            Self::Handle { class, binding } => Ok((*class, *binding)),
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
fn shared_memory(module: &Module) -> Result<Shared, Error> {
    let mut memory = vec![None; module.values.len()];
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
            let count = match module.types[pointee] {
                Type::Array { element, count } if module.types[element] == Type::Int(32) => {
                    count as usize
                }
                Type::Int(32) => 1,
                _ => return Err(Error::Unsupported("groupshared type")),
            };
            total = total
                .checked_add(count)
                .ok_or(Error::Limit("shared memory"))?;
            if total > 8192 {
                return Err(Error::Limit("shared memory"));
            }
            memory[id] = Some(vec![SharedWord::new(); count]);
        }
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

fn resource_words<'a>(bindings: &'a Bindings, handle: &RuntimeValue) -> Result<&'a [u32], Error> {
    let (class, binding) = handle.handle()?;
    let list = match class {
        0 => &bindings.srv,
        1 => &bindings.uav,
        2 => &bindings.cbv,
        _ => return Err(fault("resource handle class")),
    };
    list.get(binding)
        .map(Vec::as_slice)
        .ok_or(fault("missing resource binding"))
}
fn resource_for<'a>(module: &'a Module, handle: &RuntimeValue) -> Result<&'a Resource, Error> {
    let (class, binding) = handle.handle()?;
    module
        .resources
        .iter()
        .find(|r| r.class == class && r.binding as usize == binding)
        .ok_or(fault("resource metadata binding"))
}
fn buffer_offset(
    resource: &Resource,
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

// Collective calls are handled by the group scheduler, rather than from a
// single lane. All other calls execute against the current lane's values.
fn call(
    module: &Module,
    lane: &mut Lane,
    bindings: &mut Bindings,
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
            Some(RuntimeValue::Handle {
                class,
                binding: (resource.binding + index) as usize,
            })
        }
        59 => {
            if value(0)?.handle()?.0 != 2 {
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
            if resource.class != 0 || resource.shape != 2 || value(1)?.handle()? != (3, 0) {
                return Err(fault("sample resource handle"));
            }
            let texture = bindings
                .texture
                .as_ref()
                .ok_or(fault("missing sampled texture"))?;
            texture.validate()?;
            Some(texture_components(texture.sample(f(2)?, f(3)?)?))
        }
        66 => {
            let resource = resource_for(module, value(0)?)?;
            if resource.class != 0 || resource.shape != 2 {
                return Err(fault("texture load handle"));
            }
            let texture = bindings
                .texture
                .as_ref()
                .ok_or(fault("missing texture load binding"))?;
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
            let texture = bindings
                .texture
                .as_mut()
                .ok_or(fault("missing texture store binding"))?;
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
                        writes.access(1, resource.binding as usize, start + i, lane, false)?;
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
            let binding = resource.binding as usize;
            let mask = w(7)?;
            let start = buffer_offset(resource, w(1)?, value(2)?, mask)?;
            let words = bindings
                .uav
                .get_mut(binding)
                .ok_or(fault("missing writable buffer"))?;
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
            match (&module.types[*pointee], indices.as_slice()) {
                (Type::Array { .. }, [outer, index]) => {
                    if lane.value(*outer)?.word()? != 0 {
                        return Err(fault("groupshared outer GEP index"));
                    }
                    offset = offset
                        .checked_add(lane.value(*index)?.word()? as usize)
                        .ok_or(fault("groupshared offset overflow"))?;
                }
                (Type::Int(32), [index]) => {
                    offset = offset
                        .checked_add(lane.value(*index)?.word()? as usize)
                        .ok_or(fault("groupshared offset overflow"))?;
                }
                _ => return Err(fault("groupshared GEP profile")),
            }
            Some(RuntimeValue::Pointer {
                global,
                word: offset,
            })
        }
        Op::Load { pointer } => Some(word(
            shared_word(memory, lane.value(*pointer)?)?.read(lane.index)?,
        )),
        Op::Store { pointer, value } => {
            shared_word(memory, lane.value(*pointer)?)?
                .write(lane.index, lane.value(*value)?.word()?)?;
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
            opcode: opcode @ (80 | 113 | 114 | 117 | 118 | 119 | 120),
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
        _ => return Err(fault("unimplemented collective")),
    }
    let result = instruction.result.ok_or(fault("collective result"))?;
    for (lane, value) in lanes.iter_mut().zip(outputs) {
        lane.values[result] = value;
        lane.ip += 1;
    }
    Ok(())
}

fn execute_group(
    module: &Module,
    lanes: &mut [Lane],
    bindings: &mut Bindings,
    memory: &mut Shared,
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
            step(module, lane, bindings, memory, wave_size, writes)?;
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
                let mut memory = shared_memory(module)?;
                let mut lanes = (0..count)
                    .map(|i| Lane::new(module, &initial, i, [x, y, z], &[]))
                    .collect::<Vec<_>>();
                execute_group(
                    module,
                    &mut lanes,
                    &mut staging,
                    &mut memory,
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
    let mut memory = shared_memory(module)?;
    let mut writes = WriteTracker::default();
    execute_group(
        module,
        std::slice::from_mut(&mut lane),
        bindings,
        &mut memory,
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
    let [width, height] = size;
    let pixels = width
        .checked_mul(height)
        .ok_or(Error::Limit("raster size"))?;
    if pixels == 0 || pixels > MAX_PIXELS {
        return Err(Error::Limit("raster size"));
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
            sources.push(Some(source.id as usize));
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
    let clip = [
        vertices[0][pos_id],
        vertices[1][pos_id],
        vertices[2][pos_id],
    ];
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
    let mut image = clear.repeat(pixels);
    if area == 0.0 {
        return Ok(image);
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
            for (input, source) in inputs.iter_mut().zip(&sources) {
                *input = if let Some(source) = source {
                    std::array::from_fn(|c| {
                        let mut v = 0.0;
                        for i in 0..3 {
                            v += bary[i] * vertices[i][*source][c] as f64 / clip[i][3] as f64;
                        }
                        (v / denominator) as f32
                    })
                } else {
                    let mut depth = 0.0;
                    for i in 0..3 {
                        depth += bary[i] * clip[i][2] as f64 / clip[i][3] as f64;
                    }
                    [p[0] as f32, p[1] as f32, depth as f32, denominator as f32]
                };
            }
            if let Some(color) = run_stage(pixel, &mut staging, &inputs, &mut budget)? {
                let offset = (y * width + x) * 4;
                for component in 0..4 {
                    image[offset + component] = unorm8(color[output_id][component])?;
                }
            }
        }
    }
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
