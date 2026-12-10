// SPDX-License-Identifier: GPL-3.0-or-later

//! Convert bounded guest-memory objects into neutral NDR graphs and stage
//! guest allocations before materializing a decoded graph.

use crate::memory::GuestMemory;
use std::collections::{BTreeMap, BTreeSet};
use xenora_rpc::ndr::{
    ArrayKind, Correlation, CorrelationBase, Error, FormatReader, Graph, PointerKind, Scalar, Type,
    Value,
};

pub(super) const BAD_STUB: u32 = 1783;
pub(super) const NO_MEMORY: u32 = 14;
const LIMIT: usize = 1 << 20;
const DEPTH: usize = 32;
const ELEMENTS: usize = 16384;

pub(super) struct GuestFormat<'a>(pub &'a GuestMemory);

impl FormatReader for GuestFormat<'_> {
    fn read(&self, address: u64, size: usize) -> Result<Vec<u8>, Error> {
        if size > LIMIT {
            return Err(Error::Limit);
        }
        let mut data = vec![0; size];
        self.0
            .read_bytes(address, &mut data)
            .map_err(|_| Error::Truncated)?;
        Ok(data)
    }
}

/// Parse a Win64 NDR20 type. The optional expression metadata is only
/// touched when the descriptor requires the extended parser, preserving
/// compatibility with the prefix of older MIDL_STUB_DESC layouts.
pub(super) fn parse_type20(
    memory: &GuestMemory,
    stub: u64,
    format: u64,
    robust: bool,
) -> Result<Type, u32> {
    use xenora_rpc::ndr::{parse_ndr20_robust, parse_ndr20_with_expression_tables};
    let reader = GuestFormat(memory);
    match parse_ndr20_robust(&reader, format, robust) {
        Ok(ty) => Ok(ty),
        Err(Error::Unsupported) => {
            let expression_info = memory.read_u64(at(stub, 144)?).map_err(|_| BAD_STUB)?;
            if expression_info == 0 {
                return Err(BAD_STUB);
            }
            let offsets = memory.read_u64(expression_info).map_err(|_| BAD_STUB)?;
            let expressions = memory
                .read_u64(at(expression_info, 8)?)
                .map_err(|_| BAD_STUB)?;
            if offsets == 0 || expressions == 0 {
                return Err(BAD_STUB);
            }
            parse_ndr20_with_expression_tables(&reader, format, robust, offsets, expressions)
                .map_err(|_| BAD_STUB)
        }
        Err(_) => Err(BAD_STUB),
    }
}

pub(super) fn native_size(ty: &Type) -> Result<usize, u32> {
    ty.native_size().map_err(|_| BAD_STUB)
}

fn at(address: u64, offset: usize) -> Result<u64, u32> {
    address.checked_add(offset as u64).ok_or(BAD_STUB)
}

fn read_scalar(memory: &GuestMemory, scalar: Scalar, address: u64) -> Result<u64, u32> {
    let size = scalar.native_size();
    if size > 8 {
        return Err(BAD_STUB);
    }
    let mut raw = [0; 8];
    memory
        .read_bytes(address, &mut raw[..size])
        .map_err(|_| BAD_STUB)?;
    Ok(u64::from_le_bytes(raw))
}

fn signed(scalar: Scalar, bits: u64) -> i64 {
    match scalar {
        Scalar::Small | Scalar::Char => bits as i8 as i64,
        Scalar::Short => bits as i16 as i64,
        Scalar::Long | Scalar::Enum16 | Scalar::Enum32 => bits as i32 as i64,
        _ => bits as i64,
    }
}

#[derive(Clone, Copy)]
struct CorrelationContext {
    current: u64,
    structure: u64,
    frame: u64,
}

fn correlation_integer(scalar: Scalar, bits: u64) -> Result<i64, Error> {
    if matches!(scalar, Scalar::Float | Scalar::Double) {
        return Err(Error::TypeMismatch);
    }
    if scalar.signed() {
        let shift = 64 - scalar.native_size() * 8;
        Ok(((bits << shift) as i64) >> shift)
    } else {
        i64::try_from(bits).map_err(|_| Error::Overflow)
    }
}

pub(super) fn read_correlation_variable(
    memory: &GuestMemory,
    base: u64,
    scalar: Scalar,
    offset: i32,
    deref: bool,
) -> Result<i64, Error> {
    let mut address = base
        .checked_add_signed(i64::from(offset))
        .ok_or(Error::Overflow)?;
    if deref {
        address = memory.read_u64(address).map_err(|_| Error::Truncated)?;
        if address == 0 {
            return Err(Error::InvalidReferent);
        }
    }
    correlation_integer(
        scalar,
        read_scalar(memory, scalar, address).map_err(|_| Error::Truncated)?,
    )
}

fn correlated(
    memory: &GuestMemory,
    corr: &Correlation,
    ctx: CorrelationContext,
) -> Result<i64, u32> {
    let base = match corr.base {
        CorrelationBase::Normal => ctx.current,
        CorrelationBase::Pointer => ctx.structure,
        CorrelationBase::TopLevel => ctx.frame,
        CorrelationBase::Constant => 0,
    };
    corr.evaluate_with(|scalar, offset, deref| {
        read_correlation_variable(memory, base, scalar, offset, deref)
    })
    .map_err(|_| BAD_STUB)
}

fn count(
    memory: &GuestMemory,
    corr: &Option<Correlation>,
    ctx: CorrelationContext,
) -> Result<usize, u32> {
    let corr = corr.as_ref().ok_or(BAD_STUB)?;
    let count = usize::try_from(correlated(memory, corr, ctx)?).map_err(|_| BAD_STUB)?;
    if count > ELEMENTS {
        return Err(BAD_STUB);
    }
    Ok(count)
}

struct Reader<'a> {
    memory: &'a GuestMemory,
    referents: BTreeMap<u64, Value>,
    full: BTreeMap<u64, u64>,
    active: BTreeSet<u64>,
    next_id: u64,
    budget: usize,
}

impl Reader<'_> {
    fn value(
        &mut self,
        ty: &Type,
        address: u64,
        ctx: CorrelationContext,
        depth: usize,
    ) -> Result<Value, u32> {
        if depth > DEPTH || self.budget == 0 {
            return Err(BAD_STUB);
        }
        self.budget -= 1;
        let depth = depth + 1;
        let ctx = CorrelationContext {
            current: address,
            ..ctx
        };
        Ok(match ty {
            Type::Scalar(scalar) => Value::Scalar(read_scalar(self.memory, *scalar, address)?),
            Type::Pointer { kind, target } => {
                let ptr = self.memory.read_u64(address).map_err(|_| BAD_STUB)?;
                if ptr == 0 {
                    if matches!(kind, PointerKind::Ref) {
                        return Err(BAD_STUB);
                    }
                    Value::Pointer(None)
                } else if self.active.contains(&ptr) {
                    return Err(BAD_STUB);
                } else if let Some(&id) = self
                    .full
                    .get(&ptr)
                    .filter(|_| matches!(kind, PointerKind::Full))
                {
                    Value::Pointer(Some(id))
                } else {
                    self.next_id = self.next_id.checked_add(1).ok_or(BAD_STUB)?;
                    let id = self.next_id;
                    self.active.insert(ptr);
                    if matches!(kind, PointerKind::Full) {
                        self.full.insert(ptr, id);
                    }
                    let value = self.value(target, ptr, ctx, depth)?;
                    self.active.remove(&ptr);
                    self.referents.insert(id, value);
                    Value::Pointer(Some(id))
                }
            }
            Type::Array {
                kind,
                element,
                conformance,
                variance,
            } => {
                let max = match kind {
                    ArrayKind::Fixed(n) | ArrayKind::Varying(n) => {
                        usize::try_from(*n).map_err(|_| BAD_STUB)?
                    }
                    _ => count(self.memory, conformance, ctx)?,
                };
                let actual = match kind {
                    ArrayKind::Varying(_) | ArrayKind::ConformantVarying => {
                        count(self.memory, variance, ctx)?
                    }
                    _ => max,
                };
                let stride = native_size(element)?;
                if actual > max
                    || max > ELEMENTS
                    || stride.checked_mul(max).ok_or(BAD_STUB)? > LIMIT
                {
                    return Err(BAD_STUB);
                }
                let mut values = Vec::with_capacity(actual);
                for index in 0..actual {
                    values.push(self.value(element, at(address, index * stride)?, ctx, depth)?);
                }
                Value::Array {
                    max_count: max as u64,
                    offset: 0,
                    values,
                }
            }
            Type::String {
                wide,
                max_count,
                conformance,
                ..
            } => {
                let max = if let Some(max) = max_count {
                    usize::try_from(*max).map_err(|_| BAD_STUB)?
                } else if conformance.is_some() {
                    count(self.memory, conformance, ctx)?
                } else {
                    ELEMENTS
                };
                if max > ELEMENTS {
                    return Err(BAD_STUB);
                }
                let mut units = Vec::new();
                for index in 0..max {
                    let unit = if *wide {
                        self.memory
                            .read_u16(at(address, index * 2)?)
                            .map_err(|_| BAD_STUB)?
                    } else {
                        u16::from(
                            self.memory
                                .read_u8(at(address, index)?)
                                .map_err(|_| BAD_STUB)?,
                        )
                    };
                    units.push(unit);
                    if unit == 0 {
                        break;
                    }
                }
                if units.last() != Some(&0) {
                    return Err(BAD_STUB);
                }
                let max = if max_count.is_some() || conformance.is_some() {
                    max as u64
                } else {
                    units.len() as u64
                };
                Value::String {
                    max_count: max,
                    units,
                }
            }
            Type::Struct { fields, .. } => {
                let mut values = Vec::with_capacity(fields.len());
                for field in fields {
                    values.push(self.value(
                        &field.ty,
                        at(address, field.offset as usize)?,
                        CorrelationContext {
                            structure: address,
                            ..ctx
                        },
                        depth,
                    )?);
                }
                Value::Struct(values)
            }
            Type::Union {
                switch,
                arms,
                default,
                encapsulated,
                arm_offset,
                correlation,
                ..
            } => {
                let discriminant = if *encapsulated {
                    signed(*switch, read_scalar(self.memory, *switch, address)?)
                } else {
                    correlated(self.memory, correlation.as_ref().ok_or(BAD_STUB)?, ctx)?
                };
                let arm = arms
                    .iter()
                    .find(|(tag, _)| *tag == discriminant)
                    .map(|(_, ty)| ty)
                    .or(default.as_deref())
                    .ok_or(BAD_STUB)?;
                Value::Union {
                    discriminant,
                    value: Box::new(self.value(
                        arm,
                        at(address, *arm_offset as usize)?,
                        ctx,
                        depth,
                    )?),
                }
            }
            Type::ContextHandle => return Err(BAD_STUB),
        })
    }
}

pub(super) fn read_graph(memory: &GuestMemory, ty: &Type, address: u64) -> Result<Graph, u32> {
    read_graph_with_frame(memory, ty, address, address)
}

pub(super) fn read_graph_with_frame(
    memory: &GuestMemory,
    ty: &Type,
    address: u64,
    frame: u64,
) -> Result<Graph, u32> {
    let mut reader = Reader {
        memory,
        referents: BTreeMap::new(),
        full: BTreeMap::new(),
        active: BTreeSet::new(),
        next_id: 0,
        budget: ELEMENTS,
    };
    let root = reader.value(
        ty,
        address,
        CorrelationContext {
            current: address,
            structure: address,
            frame,
        },
        0,
    )?;
    Ok(Graph {
        root,
        referents: reader.referents,
    })
}

#[derive(Clone, Copy)]
enum Address {
    Root(u64),
    Referent(u64, usize),
}

impl Address {
    fn offset(self, offset: usize) -> Result<Self, u32> {
        match self {
            Self::Root(addr) => Ok(Self::Root(at(addr, offset)?)),
            Self::Referent(id, base) => Ok(Self::Referent(
                id,
                base.checked_add(offset).ok_or(BAD_STUB)?,
            )),
        }
    }
}

enum Write {
    Bytes(Address, Vec<u8>),
    Pointer(Address, Option<u64>),
}

pub(super) struct DecodePlan {
    pending: Vec<(u64, usize)>,
    referent_ids: BTreeSet<u64>,
    addresses: BTreeMap<u64, u64>,
    writes: Vec<Write>,
    budget: usize,
    allocation_bytes: usize,
    ranges: BTreeMap<u64, usize>,
}

impl DecodePlan {
    pub(super) fn new(ty: &Type, graph: &Graph, address: u64) -> Result<Self, u32> {
        let mut plan = Self {
            pending: Vec::new(),
            referent_ids: BTreeSet::new(),
            addresses: BTreeMap::new(),
            writes: Vec::new(),
            budget: ELEMENTS,
            allocation_bytes: 0,
            ranges: BTreeMap::new(),
        };
        let mut budget = ELEMENTS;
        validate_correlations(graph, ty, &graph.root, None, 0, &mut budget, None)?;
        plan.value(ty, &graph.root, graph, Address::Root(address), 0)?;
        let extent = extent(ty, &graph.root)?;
        if extent > LIMIT {
            return Err(BAD_STUB);
        }
        plan.ranges.insert(address, extent);
        plan.pending.reverse();
        Ok(plan)
    }

    pub(super) fn next_allocation(&self) -> Option<usize> {
        self.pending.last().map(|(_, size)| *size)
    }

    pub(super) fn assign(&mut self, address: u64) -> Result<(), u32> {
        if address == 0 {
            return Err(NO_MEMORY);
        }
        let (id, size) = *self.pending.last().ok_or(BAD_STUB)?;
        let end = at(address, size)?;
        if self
            .ranges
            .range(..=address)
            .next_back()
            .is_some_and(|(&start, &length)| address < start.saturating_add(length as u64))
            || self
                .ranges
                .range(address..)
                .next()
                .is_some_and(|(&start, _)| start < end)
        {
            return Err(BAD_STUB);
        }
        self.pending.pop();
        self.ranges.insert(address, size);
        self.addresses.insert(id, address);
        Ok(())
    }

    fn address(&self, address: Address) -> Result<u64, u32> {
        match address {
            Address::Root(address) => Ok(address),
            Address::Referent(id, offset) => at(*self.addresses.get(&id).ok_or(BAD_STUB)?, offset),
        }
    }

    fn valid_ranges(&self, memory: &GuestMemory) -> Result<Vec<(u64, u64)>, u32> {
        if self.next_allocation().is_some() {
            return Err(BAD_STUB);
        }
        let mut ranges = Vec::with_capacity(self.writes.len());
        for write in &self.writes {
            let (address, size) = match write {
                Write::Bytes(address, data) => (self.address(*address)?, data.len()),
                Write::Pointer(address, id) => {
                    if id.is_some_and(|id| !self.addresses.contains_key(&id)) {
                        return Err(BAD_STUB);
                    }
                    (self.address(*address)?, 8)
                }
            };
            if !memory.can_write(address, size) {
                return Err(BAD_STUB);
            }
            ranges.push((address, at(address, size)?));
        }
        Ok(ranges)
    }

    pub(super) fn validate(&self, memory: &GuestMemory) -> Result<(), u32> {
        validate_ranges(self.valid_ranges(memory)?)
    }

    pub(super) fn write(&self, memory: &mut GuestMemory) -> Result<(), u32> {
        self.validate(memory)?;
        for write in &self.writes {
            match write {
                Write::Bytes(address, data) => memory
                    .write_bytes(self.address(*address)?, data)
                    .map_err(|_| BAD_STUB)?,
                Write::Pointer(address, id) => {
                    let pointer = id
                        .map(|id| self.addresses.get(&id).copied().ok_or(BAD_STUB))
                        .transpose()?
                        .unwrap_or(0);
                    memory
                        .write_u64(self.address(*address)?, pointer)
                        .map_err(|_| BAD_STUB)?;
                }
            }
        }
        Ok(())
    }

    fn value(
        &mut self,
        ty: &Type,
        value: &Value,
        graph: &Graph,
        address: Address,
        depth: usize,
    ) -> Result<(), u32> {
        if depth > DEPTH || self.budget == 0 {
            return Err(BAD_STUB);
        }
        self.budget -= 1;
        let depth = depth + 1;
        match (ty, value) {
            (Type::Scalar(scalar), Value::Scalar(bits)) => self.writes.push(Write::Bytes(
                address,
                bits.to_le_bytes()[..scalar.native_size()].to_vec(),
            )),
            (Type::Pointer { target, .. }, Value::Pointer(id)) => {
                self.writes.push(Write::Pointer(address, *id));
                if let Some(id) = id {
                    if !self.referent_ids.insert(*id) {
                        return Ok(());
                    }
                    let pointee = graph.referents.get(id).ok_or(BAD_STUB)?;
                    let size = extent(target, pointee)?;
                    let size = size.max(1);
                    self.allocation_bytes =
                        self.allocation_bytes.checked_add(size).ok_or(BAD_STUB)?;
                    if self.allocation_bytes > LIMIT {
                        return Err(BAD_STUB);
                    }
                    self.pending.push((*id, size));
                    self.value(target, pointee, graph, Address::Referent(*id, 0), depth)?;
                }
            }
            (Type::Array { element, .. }, Value::Array { offset, values, .. }) => {
                let stride = native_size(element)?;
                let offset = usize::try_from(*offset).map_err(|_| BAD_STUB)?;
                for (index, value) in values.iter().enumerate() {
                    let off = index
                        .checked_add(offset)
                        .and_then(|n| n.checked_mul(stride))
                        .ok_or(BAD_STUB)?;
                    self.value(element, value, graph, address.offset(off)?, depth)?;
                }
            }
            (Type::String { wide, .. }, Value::String { units, .. }) => {
                let mut data = Vec::new();
                for unit in units {
                    if *wide {
                        data.extend_from_slice(&unit.to_le_bytes());
                    } else {
                        data.push(u8::try_from(*unit).map_err(|_| BAD_STUB)?);
                    }
                }
                self.writes.push(Write::Bytes(address, data));
            }
            (Type::Struct { fields, .. }, Value::Struct(values))
                if fields.len() == values.len() =>
            {
                for (field, value) in fields.iter().zip(values) {
                    self.value(
                        &field.ty,
                        value,
                        graph,
                        address.offset(field.offset as usize)?,
                        depth,
                    )?;
                }
            }
            (
                Type::Union {
                    switch,
                    arms,
                    default,
                    encapsulated,
                    arm_offset,
                    ..
                },
                Value::Union {
                    discriminant,
                    value,
                },
            ) => {
                if *encapsulated {
                    self.writes.push(Write::Bytes(
                        address,
                        discriminant.to_le_bytes()[..switch.native_size()].to_vec(),
                    ));
                }
                let arm = arms
                    .iter()
                    .find(|(tag, _)| tag == discriminant)
                    .map(|(_, ty)| ty)
                    .or(default.as_deref())
                    .ok_or(BAD_STUB)?;
                self.value(
                    arm,
                    value,
                    graph,
                    address.offset(*arm_offset as usize)?,
                    depth,
                )?;
            }

            _ => return Err(BAD_STUB),
        }
        Ok(())
    }
}

fn validate_ranges(mut ranges: Vec<(u64, u64)>) -> Result<(), u32> {
    ranges.sort_unstable();
    if ranges.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err(BAD_STUB);
    }
    Ok(())
}

pub(super) fn validate_plans(plans: &[DecodePlan], memory: &GuestMemory) -> Result<(), u32> {
    let mut ranges = Vec::new();
    for plan in plans {
        ranges.extend(plan.valid_ranges(memory)?);
    }
    validate_ranges(ranges)
}

pub(super) fn extent(ty: &Type, value: &Value) -> Result<usize, u32> {
    match (ty, value) {
        (Type::Array { element, .. }, Value::Array { max_count, .. }) => native_size(element)?
            .checked_mul(usize::try_from(*max_count).map_err(|_| BAD_STUB)?)
            .ok_or(BAD_STUB),
        (Type::String { wide, .. }, Value::String { max_count, .. }) => usize::try_from(*max_count)
            .map_err(|_| BAD_STUB)?
            .checked_mul(if *wide { 2 } else { 1 })
            .ok_or(BAD_STUB),
        (Type::Struct { fields, size, .. }, Value::Struct(values))
            if fields.len() == values.len() =>
        {
            let mut end = *size as usize;
            for (field, value) in fields.iter().zip(values) {
                end = end.max(
                    (field.offset as usize)
                        .checked_add(extent(&field.ty, value)?)
                        .ok_or(BAD_STUB)?,
                );
            }
            Ok(end)
        }
        _ => native_size(ty),
    }
}

// A correlated field describes a property of the decoded object, rather
// than granting permission for the wire count to define that object.
#[derive(Clone, Copy)]
struct GraphScope<'a> {
    fields: &'a [xenora_rpc::ndr::Field],
    values: &'a [Value],
    offset: i64,
}

fn graph_scalar_at(
    graph: &Graph,
    ty: &Type,
    value: &Value,
    offset: usize,
    scalar: Scalar,
    deref: bool,
    depth: usize,
) -> Result<i64, Error> {
    if depth > DEPTH {
        return Err(Error::Limit);
    }
    let depth = depth + 1;
    match (ty, value) {
        (Type::Struct { fields, .. }, Value::Struct(values)) if fields.len() == values.len() => {
            graph_member_scalar(graph, fields, values, offset, scalar, deref, depth)
        }
        (Type::Pointer { target, .. }, Value::Pointer(Some(id))) if offset == 0 && deref => {
            let target_value = graph.referents.get(id).ok_or(Error::InvalidReferent)?;
            graph_scalar_at(graph, target, target_value, 0, scalar, false, depth)
        }
        (Type::Scalar(native_scalar), Value::Scalar(bits))
            if offset == 0 && !deref && native_scalar.native_size() == scalar.native_size() =>
        {
            correlation_integer(scalar, *bits)
        }
        (
            Type::Array { element, .. },
            Value::Array {
                offset: first,
                values,
                ..
            },
        ) => {
            let stride = element.native_size()?;
            if stride == 0 {
                return Err(Error::InvalidFormat);
            }
            let index = offset / stride;
            let first = usize::try_from(*first).map_err(|_| Error::Overflow)?;
            let value = values
                .get(index.checked_sub(first).ok_or(Error::InvalidFormat)?)
                .ok_or(Error::InvalidFormat)?;
            graph_scalar_at(graph, element, value, offset % stride, scalar, deref, depth)
        }
        (
            Type::Union {
                switch,
                arms,
                default,
                encapsulated,
                arm_offset,
                ..
            },
            Value::Union {
                discriminant,
                value,
            },
        ) => {
            if *encapsulated
                && offset == 0
                && !deref
                && switch.native_size() == scalar.native_size()
            {
                return correlation_integer(scalar, *discriminant as u64);
            }
            let arm = arms
                .iter()
                .find(|(tag, _)| tag == discriminant)
                .map(|(_, ty)| ty)
                .or(default.as_deref())
                .ok_or(Error::InvalidFormat)?;
            let relative = offset
                .checked_sub(*arm_offset as usize)
                .ok_or(Error::InvalidFormat)?;
            graph_scalar_at(graph, arm, value, relative, scalar, deref, depth)
        }
        _ => Err(Error::TypeMismatch),
    }
}

fn graph_member_scalar(
    graph: &Graph,
    fields: &[xenora_rpc::ndr::Field],
    values: &[Value],
    offset: usize,
    scalar: Scalar,
    deref: bool,
    depth: usize,
) -> Result<i64, Error> {
    for (field, value) in fields.iter().zip(values) {
        let Some(relative) = offset.checked_sub(field.offset as usize) else {
            continue;
        };
        if relative < extent(&field.ty, value).map_err(|_| Error::TypeMismatch)? {
            return graph_scalar_at(graph, &field.ty, value, relative, scalar, deref, depth);
        }
    }
    Err(Error::InvalidFormat)
}

type FrameResolver<'a> = Option<&'a dyn Fn(Scalar, i32, bool) -> Result<i64, Error>>;

pub(super) fn graph_correlation_variable(
    ty: &Type,
    graph: &Graph,
    offset: usize,
    scalar: Scalar,
    deref: bool,
) -> Result<i64, Error> {
    graph_scalar_at(graph, ty, &graph.root, offset, scalar, deref, 0)
}

pub(super) fn validate_with_top_level(
    ty: &Type,
    graph: &Graph,
    resolve: &dyn Fn(Scalar, i32, bool) -> Result<i64, Error>,
) -> Result<(), u32> {
    let mut budget = ELEMENTS;
    validate_correlations(graph, ty, &graph.root, None, 0, &mut budget, Some(resolve))
}

fn graph_correlation(
    graph: &Graph,
    corr: &Correlation,
    scope: Option<GraphScope<'_>>,
    frame: FrameResolver<'_>,
) -> Result<Option<i64>, u32> {
    // An invocation's external argument frame is owned by its caller.
    // The type serialization profile has no top-level correlation frame.
    if matches!(corr.base, CorrelationBase::TopLevel) {
        return if let Some(resolve) = frame {
            corr.evaluate_with(resolve).map(Some).map_err(|_| BAD_STUB)
        } else {
            Ok(None)
        };
    }
    corr.evaluate_with(|scalar, offset, deref| {
        let scope = scope.ok_or(Error::InvalidFormat)?;
        let base = if matches!(corr.base, CorrelationBase::Normal) {
            scope.offset
        } else {
            0
        };
        let relative = usize::try_from(base.checked_add(i64::from(offset)).ok_or(Error::Overflow)?)
            .map_err(|_| Error::InvalidFormat)?;
        graph_member_scalar(
            graph,
            scope.fields,
            scope.values,
            relative,
            scalar,
            deref,
            0,
        )
    })
    .map(Some)
    .map_err(|_| BAD_STUB)
}

fn check_correlation(
    graph: &Graph,
    corr: &Option<Correlation>,
    scope: Option<GraphScope<'_>>,
    actual: i64,
    frame: FrameResolver<'_>,
) -> Result<(), u32> {
    if let Some(corr) = corr
        && graph_correlation(graph, corr, scope, frame)?.is_some_and(|expected| expected != actual)
    {
        return Err(BAD_STUB);
    }
    Ok(())
}

fn validate_correlations(
    graph: &Graph,
    ty: &Type,
    value: &Value,
    scope: Option<GraphScope<'_>>,
    depth: usize,
    budget: &mut usize,
    frame: FrameResolver<'_>,
) -> Result<(), u32> {
    if depth > DEPTH || *budget == 0 {
        return Err(BAD_STUB);
    }
    *budget -= 1;
    let depth = depth + 1;
    match (ty, value) {
        (Type::Pointer { target, .. }, Value::Pointer(Some(id))) => {
            validate_correlations(
                graph,
                target,
                graph.referents.get(id).ok_or(BAD_STUB)?,
                scope,
                depth,
                budget,
                frame,
            )?;
        }
        (Type::Struct { fields, .. }, Value::Struct(values)) if fields.len() == values.len() => {
            for (field, value) in fields.iter().zip(values) {
                validate_correlations(
                    graph,
                    &field.ty,
                    value,
                    Some(GraphScope {
                        fields,
                        values,
                        offset: i64::from(field.offset),
                    }),
                    depth,
                    budget,
                    frame,
                )?;
            }
        }
        (
            Type::Array {
                element,
                conformance,
                variance,
                ..
            },
            Value::Array {
                max_count, values, ..
            },
        ) => {
            check_correlation(
                graph,
                conformance,
                scope,
                i64::try_from(*max_count).map_err(|_| BAD_STUB)?,
                frame,
            )?;
            check_correlation(graph, variance, scope, values.len() as i64, frame)?;
            for value in values {
                validate_correlations(graph, element, value, scope, depth, budget, frame)?;
            }
        }
        (Type::String { conformance, .. }, Value::String { max_count, .. }) => {
            check_correlation(
                graph,
                conformance,
                scope,
                i64::try_from(*max_count).map_err(|_| BAD_STUB)?,
                frame,
            )?;
        }
        (
            Type::Union {
                arms,
                default,
                correlation,
                ..
            },
            Value::Union {
                discriminant,
                value,
            },
        ) => {
            check_correlation(graph, correlation, scope, *discriminant, frame)?;
            let arm = arms
                .iter()
                .find(|(tag, _)| tag == discriminant)
                .map(|(_, ty)| ty)
                .or(default.as_deref())
                .ok_or(BAD_STUB)?;
            validate_correlations(graph, arm, value, scope, depth, budget, frame)?;
        }
        _ => {}
    }
    Ok(())
}
