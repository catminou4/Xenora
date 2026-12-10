// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded network data representation. Wire rules follow C706 chapter 14
//! and the NDR64 differences in MS-RPCE section 2.2.5.
pub use crate::expression::Expression;
use std::collections::{BTreeMap, VecDeque};
use std::fmt;

pub const MAX_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_ELEMENTS: usize = 65_536;
pub const MAX_DEPTH: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Truncated,
    InvalidFormat,
    Unsupported,
    Limit,
    Overflow,
    TypeMismatch,
    InvalidDrep,
    InvalidReferent,
    Cycle,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Syntax {
    Ndr20,
    Ndr64,
}
impl Syntax {
    pub fn count_size(self) -> usize {
        match self {
            Self::Ndr20 => 4,
            Self::Ndr64 => 8,
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Endian {
    Little,
    Big,
}
impl Endian {
    pub fn from_drep(value: u32) -> Result<Self, Error> {
        match value {
            0x10 => Ok(Self::Little),
            0 => Ok(Self::Big),
            _ => Err(Error::InvalidDrep),
        }
    }
    pub fn drep(self) -> u8 {
        match self {
            Self::Little => 0x10,
            Self::Big => 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scalar {
    Byte,
    Char,
    Small,
    USmall,
    Short,
    UShort,
    Long,
    ULong,
    Hyper,
    Float,
    Double,
    Enum16,
    Enum32,
    ErrorStatus,
    Int3264,
    UInt3264,
    WChar,
}
impl Scalar {
    pub fn native_size(self) -> usize {
        match self {
            Self::Byte | Self::Char | Self::Small | Self::USmall => 1,
            Self::Short | Self::UShort | Self::WChar => 2,
            Self::Long
            | Self::ULong
            | Self::Float
            | Self::Enum16
            | Self::Enum32
            | Self::ErrorStatus => 4,
            Self::Hyper | Self::Double | Self::Int3264 | Self::UInt3264 => 8,
        }
    }
    pub fn wire_size(self, syntax: Syntax) -> usize {
        match (self, syntax) {
            (Self::Enum16, Syntax::Ndr20) => 2,
            (Self::Int3264 | Self::UInt3264, Syntax::Ndr20) => 4,
            _ => self.native_size(),
        }
    }
    pub fn signed(self) -> bool {
        matches!(
            self,
            Self::Small
                | Self::Short
                | Self::Long
                | Self::Hyper
                | Self::Int3264
                | Self::Enum16
                | Self::Enum32
        )
    }
    fn normalize(self, value: u64) -> u64 {
        if self.native_size() == 8 {
            value
        } else {
            value & ((1 << (self.native_size() * 8)) - 1)
        }
    }
    fn sign_extend(self, value: u64, size: usize) -> u64 {
        if self.signed() && size < 8 {
            let shift = 64 - size * 8;
            (((value << shift) as i64) >> shift) as u64
        } else {
            value
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PointerKind {
    Ref,
    Unique,
    Object,
    Full,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArrayKind {
    Fixed(u64),
    Conformant,
    Varying(u64),
    ConformantVarying,
}
impl ArrayKind {
    fn conformant(self) -> bool {
        matches!(self, Self::Conformant | Self::ConformantVarying)
    }
    fn varying(self) -> bool {
        matches!(self, Self::Varying(_) | Self::ConformantVarying)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CorrelationBase {
    Normal,
    Pointer,
    TopLevel,
    Constant,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CorrelationOp {
    Identity,
    Dereference,
    Divide2,
    Multiply2,
    Add1,
    Subtract1,
    Expression(Box<Expression>),
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Correlation {
    pub base: CorrelationBase,
    pub scalar: Scalar,
    pub operation: CorrelationOp,
    pub offset: i32,
}
impl Correlation {
    pub fn evaluate(&self, input: i64) -> Result<i64, Error> {
        let input = if self.base == CorrelationBase::Constant {
            i64::from(self.offset)
        } else {
            input
        };
        match &self.operation {
            CorrelationOp::Identity | CorrelationOp::Dereference => Ok(input),
            CorrelationOp::Divide2 => Ok(input / 2),
            CorrelationOp::Multiply2 => input.checked_mul(2).ok_or(Error::Overflow),
            CorrelationOp::Add1 => input.checked_add(1).ok_or(Error::Overflow),
            CorrelationOp::Subtract1 => input.checked_sub(1).ok_or(Error::Overflow),
            CorrelationOp::Expression(expression) => {
                expression.evaluate(|_, _, _| Err(Error::Unsupported))
            }
        }
    }

    pub fn evaluate_with(
        &self,
        mut resolve: impl FnMut(Scalar, i32, bool) -> Result<i64, Error>,
    ) -> Result<i64, Error> {
        if let CorrelationOp::Expression(expression) = &self.operation {
            return expression.evaluate(resolve);
        }
        if self.base == CorrelationBase::Constant {
            return self.evaluate(i64::from(self.offset));
        }
        let input = resolve(
            self.scalar,
            self.offset,
            self.operation == CorrelationOp::Dereference,
        )?;
        self.evaluate(input)
    }

    pub(crate) fn from_expression(base: CorrelationBase, expression: Expression) -> Self {
        match expression {
            Expression::Constant(value) if i32::try_from(value).is_ok() => Self {
                base: CorrelationBase::Constant,
                scalar: Scalar::Hyper,
                operation: CorrelationOp::Identity,
                offset: value as i32,
            },
            Expression::Variable {
                scalar,
                offset,
                dereference,
            } => Self {
                base,
                scalar,
                offset,
                operation: if dereference {
                    CorrelationOp::Dereference
                } else {
                    CorrelationOp::Identity
                },
            },
            expression => Self {
                base,
                scalar: Scalar::Hyper,
                offset: 0,
                operation: CorrelationOp::Expression(Box::new(expression)),
            },
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Field {
    pub offset: u32,
    pub ty: Type,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Type {
    Scalar(Scalar),
    Pointer {
        kind: PointerKind,
        target: Box<Type>,
    },
    Array {
        kind: ArrayKind,
        element: Box<Type>,
        conformance: Option<Correlation>,
        variance: Option<Correlation>,
    },
    String {
        wide: bool,
        conformant: bool,
        max_count: Option<u64>,
        conformance: Option<Correlation>,
    },
    Struct {
        fields: Vec<Field>,
        alignment: u8,
        size: u32,
    },
    Union {
        switch: Scalar,
        arms: Vec<(i64, Type)>,
        default: Option<Box<Type>>,
        encapsulated: bool,
        size: u32,
        arm_offset: u32,
        correlation: Option<Correlation>,
    },
    ContextHandle,
}
impl Type {
    pub fn native_alignment(&self) -> usize {
        match self {
            Self::Scalar(s) => s.native_size(),
            Self::Pointer { .. } | Self::ContextHandle => 8,
            Self::Array { element, .. } => element.native_alignment(),
            Self::String { wide, .. } => {
                if *wide {
                    2
                } else {
                    1
                }
            }
            Self::Struct { alignment, .. } => usize::from(*alignment),
            Self::Union {
                switch,
                arms,
                default,
                ..
            } => arms
                .iter()
                .map(|(_, arm)| arm.native_alignment())
                .chain(default.iter().map(|arm| arm.native_alignment()))
                .fold(switch.native_size(), usize::max),
        }
    }
    pub fn native_size(&self) -> Result<usize, Error> {
        match self {
            Self::Scalar(s) => Ok(s.native_size()),
            Self::Pointer { .. } | Self::ContextHandle => Ok(8),
            Self::Array {
                kind: ArrayKind::Fixed(n) | ArrayKind::Varying(n),
                element,
                ..
            } => count(*n)?
                .checked_mul(element.native_size()?)
                .ok_or(Error::Overflow),
            Self::String {
                wide,
                max_count: Some(n),
                ..
            } => count(*n)?
                .checked_mul(if *wide { 2 } else { 1 })
                .ok_or(Error::Overflow),
            Self::Struct { size, .. } | Self::Union { size, .. } => Ok(*size as usize),
            _ => Err(Error::Unsupported),
        }
    }
    fn wire_alignment(&self, syntax: Syntax) -> usize {
        match self {
            Self::Scalar(s) => s.wire_size(syntax),
            Self::Pointer { .. } => syntax.count_size(),
            Self::Array { element, .. } => element.wire_alignment(syntax),
            Self::String { wide, .. } => {
                if *wide {
                    2
                } else {
                    1
                }
            }
            Self::Struct {
                fields, alignment, ..
            } => {
                if syntax == Syntax::Ndr64 {
                    usize::from(*alignment)
                } else {
                    fields
                        .iter()
                        .map(|f| f.ty.structure_field_alignment(syntax))
                        .max()
                        .unwrap_or(1)
                }
            }
            Self::Union { switch, .. } => switch.wire_size(syntax),
            Self::ContextHandle => 4,
        }
    }
    // C706 14.3.1 distinguishes the alignment of a structure field
    // from the alignment when a union or array is actually transmitted.
    fn structure_field_alignment(&self, syntax: Syntax) -> usize {
        match self {
            Self::Array { kind, element, .. } => {
                let alignment = element.structure_field_alignment(syntax);
                if kind.conformant() || kind.varying() {
                    alignment.max(syntax.count_size())
                } else {
                    alignment
                }
            }
            Self::String { .. } => syntax.count_size(),
            Self::Union {
                switch,
                arms,
                default,
                ..
            } => arms
                .iter()
                .map(|(_, arm)| arm.structure_field_alignment(syntax))
                .chain(
                    default
                        .iter()
                        .map(|arm| arm.structure_field_alignment(syntax)),
                )
                .fold(switch.wire_size(syntax), usize::max),
            _ => self.wire_alignment(syntax),
        }
    }
    fn omits_reference_cells(&self, syntax: Syntax, in_structure: bool) -> bool {
        syntax == Syntax::Ndr20
            && in_structure
            && matches!(self, Self::Array { element, .. } if matches!(element.as_ref(), Self::Pointer { kind: PointerKind::Ref, .. }))
    }
    fn is_conformant(&self) -> bool {
        matches!(
            self,
            Self::Array {
                kind: ArrayKind::Conformant | ArrayKind::ConformantVarying,
                ..
            } | Self::String {
                conformant: true,
                ..
            }
        )
    }
    fn is_variable_tail(&self) -> bool {
        matches!(
            self,
            Self::Array {
                kind: ArrayKind::Conformant | ArrayKind::Varying(_) | ArrayKind::ConformantVarying,
                ..
            } | Self::String { .. }
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Value {
    Scalar(u64),
    Pointer(Option<u64>),
    Array {
        max_count: u64,
        offset: u64,
        values: Vec<Value>,
    },
    String {
        max_count: u64,
        units: Vec<u16>,
    },
    Struct(Vec<Value>),
    Union {
        discriminant: i64,
        value: Box<Value>,
    },
    ContextHandle([u8; 20]),
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Graph {
    pub root: Value,
    pub referents: BTreeMap<u64, Value>,
}

pub(crate) fn aligned(position: usize, align: usize) -> Result<usize, Error> {
    if !matches!(align, 1 | 2 | 4 | 8 | 16) {
        return Err(Error::InvalidFormat);
    }
    position
        .checked_add(align - 1)
        .map(|p| p & !(align - 1))
        .ok_or(Error::Overflow)
}
fn count(n: u64) -> Result<usize, Error> {
    usize::try_from(n)
        .ok()
        .filter(|n| *n <= MAX_ELEMENTS)
        .ok_or(Error::Limit)
}
fn array_range(max: u64, offset: u64, actual: u64) -> Result<usize, Error> {
    count(max)?;
    if offset.checked_add(actual).ok_or(Error::Overflow)? > max {
        return Err(Error::InvalidFormat);
    }
    count(actual)
}
fn union_arm<'a>(
    arms: &'a [(i64, Type)],
    default: &'a Option<Box<Type>>,
    discriminant: i64,
) -> Result<&'a Type, Error> {
    arms.iter()
        .find(|(tag, _)| *tag == discriminant)
        .map(|(_, ty)| ty)
        .or(default.as_deref())
        .ok_or(Error::InvalidFormat)
}
fn max_value(value: &Value) -> Result<u64, Error> {
    match value {
        Value::Array { max_count, .. } | Value::String { max_count, .. } => Ok(*max_count),
        _ => Err(Error::TypeMismatch),
    }
}
fn validate_string(wide: bool, units: &[u16]) -> Result<(), Error> {
    if units.last() != Some(&0)
        || units[..units.len() - 1].contains(&0)
        || (!wide && units.iter().any(|u| *u > 255))
    {
        return Err(Error::InvalidFormat);
    }
    Ok(())
}

struct Writer<'a> {
    syntax: Syntax,
    endian: Endian,
    bytes: Vec<u8>,
    graph: &'a Graph,
    queue: VecDeque<(&'a Type, &'a Value, usize)>,
    full: BTreeMap<u64, (u64, &'a Type)>,
    next_id: u64,
    next_full_id: u64,
    nodes: usize,
}
impl<'a> Writer<'a> {
    fn align(&mut self, alignment: usize) -> Result<(), Error> {
        let length = aligned(self.bytes.len(), alignment)?;
        if length > MAX_BYTES {
            return Err(Error::Limit);
        }
        self.bytes.resize(length, 0);
        Ok(())
    }
    fn append(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() > MAX_BYTES - self.bytes.len() {
            return Err(Error::Limit);
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
    fn number(&mut self, n: u64, size: usize) -> Result<(), Error> {
        self.align(size)?;
        match self.endian {
            Endian::Little => self.append(&n.to_le_bytes()[..size]),
            Endian::Big => self.append(&n.to_be_bytes()[8 - size..]),
        }
    }
    fn count(&mut self, n: u64) -> Result<(), Error> {
        self.number(n, self.syntax.count_size())
    }
    fn emit(
        &mut self,
        ty: &'a Type,
        value: &'a Value,
        depth: usize,
        hoisted: bool,
        embedded: bool,
        in_structure: bool,
    ) -> Result<(), Error> {
        self.nodes += 1;
        if depth > MAX_DEPTH || self.nodes > MAX_ELEMENTS {
            return Err(Error::Limit);
        }
        match (ty, value) {
            (Type::Scalar(s), Value::Scalar(n)) => {
                let size = s.wire_size(self.syntax);
                if *s == Scalar::Enum16 && *n > 32767 {
                    return Err(Error::InvalidFormat);
                }
                if s.native_size() < 8 && *n >> (s.native_size() * 8) != 0 {
                    return Err(Error::Overflow);
                }
                if size < s.native_size()
                    && *n != s.normalize(s.sign_extend(*n & ((1u64 << (size * 8)) - 1), size))
                {
                    return Err(Error::Overflow);
                }
                self.number(*n, size)
            }
            (Type::Pointer { kind, target }, Value::Pointer(id)) => {
                let Some(id) = id else {
                    return if *kind == PointerKind::Ref {
                        Err(Error::InvalidReferent)
                    } else {
                        self.count(0)
                    };
                };
                if *id == 0 {
                    return Err(Error::InvalidReferent);
                }
                let referent = self.graph.referents.get(id).ok_or(Error::InvalidReferent)?;
                if *kind == PointerKind::Full
                    && let Some((wire, old_type)) = self.full.get(id).copied()
                {
                    if old_type != target.as_ref() {
                        return Err(Error::TypeMismatch);
                    }
                    return self.count(wire);
                }
                // C706 14.3.11.1 assigns distinct full referents consecutive
                // identifiers from one. Unique and reference cells have their own
                // arbitrary nonzero marker convention.
                let wire = if *kind == PointerKind::Full {
                    let wire = self.next_full_id;
                    self.next_full_id = wire.checked_add(1).ok_or(Error::Overflow)?;
                    self.full.insert(*id, (wire, target));
                    wire
                } else {
                    let wire = self.next_id;
                    self.next_id = wire
                        .checked_add(self.syntax.count_size() as u64)
                        .ok_or(Error::Overflow)?;
                    wire
                };
                if *kind != PointerKind::Ref || embedded {
                    self.count(wire)?;
                }
                self.queue.push_back((target, referent, depth + 1));
                Ok(())
            }
            (Type::Struct { fields, .. }, Value::Struct(values)) => {
                if fields.len() != values.len() {
                    return Err(Error::TypeMismatch);
                }
                let tail = fields.last().is_some_and(|f| f.ty.is_conformant());
                if tail {
                    let n = max_value(values.last().ok_or(Error::TypeMismatch)?)?;
                    count(n)?;
                    self.count(n)?;
                }
                let alignment = ty.wire_alignment(self.syntax);
                let variable_tail = self.syntax == Syntax::Ndr64
                    && fields
                        .last()
                        .is_some_and(|field| field.ty.is_variable_tail());
                self.align(alignment)?;
                for (index, (field, value)) in fields.iter().zip(values).enumerate() {
                    let last = index + 1 == fields.len();
                    // MS-RPCE 2.2.5.3.4: pad the fixed portion to the
                    // structure's alignment before transmitting any variable tail.
                    if last && variable_tail {
                        self.align(alignment)?;
                    }
                    self.emit(&field.ty, value, depth + 1, tail && last, true, true)?;
                }
                if self.syntax == Syntax::Ndr64 && !variable_tail {
                    self.align(alignment)?;
                }
                Ok(())
            }
            (
                Type::Array {
                    kind,
                    element,
                    conformance,
                    variance,
                },
                Value::Array {
                    max_count,
                    offset,
                    values,
                },
            ) => {
                let omit_cells = ty.omits_reference_cells(self.syntax, in_structure);
                let actual = values.len() as u64;
                array_range(*max_count, *offset, actual)?;
                if matches!(kind, ArrayKind::Fixed(n) | ArrayKind::Varying(n) if n != max_count)
                    || (!kind.varying() && (*offset != 0 || actual != *max_count))
                {
                    return Err(Error::TypeMismatch);
                }
                if let Some(corr) = conformance
                    .as_ref()
                    .filter(|c| c.base == CorrelationBase::Constant)
                    && u64::try_from(corr.offset).ok() != Some(*max_count)
                {
                    return Err(Error::TypeMismatch);
                }
                if variance
                    .as_ref()
                    .filter(|corr| corr.base == CorrelationBase::Constant)
                    .is_some_and(|corr| u64::try_from(corr.offset).ok() != Some(actual))
                {
                    return Err(Error::TypeMismatch);
                }
                if kind.conformant() && !hoisted {
                    self.count(*max_count)?;
                }
                if kind.varying() {
                    self.count(*offset)?;
                    self.count(actual)?;
                }
                if !omit_cells {
                    self.align(element.wire_alignment(self.syntax))?;
                }
                for value in values {
                    self.emit(element, value, depth + 1, false, !omit_cells, in_structure)?;
                }
                Ok(())
            }
            (
                Type::String {
                    wide,
                    conformant,
                    max_count: bound,
                    conformance,
                },
                Value::String { max_count, units },
            ) => {
                validate_string(*wide, units)?;
                array_range(*max_count, 0, units.len() as u64)?;
                if conformance
                    .as_ref()
                    .filter(|corr| corr.base == CorrelationBase::Constant)
                    .is_some_and(|corr| u64::try_from(corr.offset).ok() != Some(*max_count))
                {
                    return Err(Error::TypeMismatch);
                }
                if bound.is_some_and(|n| n != *max_count) {
                    return Err(Error::TypeMismatch);
                }
                if *conformant && !hoisted {
                    self.count(*max_count)?;
                }
                self.count(0)?;
                self.count(units.len() as u64)?;
                for unit in units {
                    self.number(u64::from(*unit), if *wide { 2 } else { 1 })?;
                }
                Ok(())
            }
            (
                Type::Union {
                    switch,
                    arms,
                    default,
                    ..
                },
                Value::Union {
                    discriminant,
                    value,
                },
            ) => {
                self.number(*discriminant as u64, switch.wire_size(self.syntax))?;
                self.emit(
                    union_arm(arms, default, *discriminant)?,
                    value,
                    depth + 1,
                    false,
                    true,
                    in_structure,
                )
            }
            (Type::ContextHandle, Value::ContextHandle(bytes)) => {
                self.align(4)?;
                self.append(bytes)
            }
            _ => Err(Error::TypeMismatch),
        }
    }
}
struct Reader<'a, 't> {
    syntax: Syntax,
    endian: Endian,
    bytes: &'a [u8],
    position: usize,
    queue: VecDeque<(&'t Type, u64, usize)>,
    full: BTreeMap<u64, (u64, &'t Type)>,
    referents: BTreeMap<u64, Value>,
    next_id: u64,
    nodes: usize,
}
impl<'a, 't> Reader<'a, 't> {
    fn align(&mut self, alignment: usize) -> Result<(), Error> {
        self.position = aligned(self.position, alignment)?;
        if self.position > self.bytes.len() {
            return Err(Error::Truncated);
        }
        Ok(())
    }
    fn require(&mut self, n: usize) -> Result<(), Error> {
        let end = self.position.checked_add(n).ok_or(Error::Overflow)?;
        if end > MAX_BYTES {
            return Err(Error::Limit);
        }
        if end > self.bytes.len() {
            // Retain the precise required absolute position on truncation.
            self.position = end;
            return Err(Error::Truncated);
        }
        Ok(())
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        self.require(n)?;
        let start = self.position;
        self.position += n;
        Ok(&self.bytes[start..self.position])
    }
    fn number(&mut self, size: usize) -> Result<u64, Error> {
        self.align(size)?;
        let mut bytes = [0; 8];
        match self.endian {
            Endian::Little => {
                bytes[..size].copy_from_slice(self.take(size)?);
                Ok(u64::from_le_bytes(bytes))
            }
            Endian::Big => {
                bytes[8 - size..].copy_from_slice(self.take(size)?);
                Ok(u64::from_be_bytes(bytes))
            }
        }
    }
    fn count(&mut self) -> Result<u64, Error> {
        self.number(self.syntax.count_size())
    }
    fn read(
        &mut self,
        ty: &'t Type,
        depth: usize,
        hoisted: Option<u64>,
        embedded: bool,
        in_structure: bool,
    ) -> Result<Value, Error> {
        self.nodes += 1;
        if depth > MAX_DEPTH || self.nodes > MAX_ELEMENTS {
            return Err(Error::Limit);
        }
        match ty {
            Type::Scalar(s) => {
                let size = s.wire_size(self.syntax);
                let bits = self.number(size)?;
                if *s == Scalar::Enum16 && bits > 32767 {
                    return Err(Error::InvalidFormat);
                }
                Ok(Value::Scalar(s.normalize(s.sign_extend(bits, size))))
            }
            Type::Pointer { kind, target } => {
                let wire = if *kind == PointerKind::Ref && !embedded {
                    1
                } else {
                    self.count()?
                };
                if wire == 0 {
                    if *kind != PointerKind::Ref {
                        return Ok(Value::Pointer(None));
                    }
                    // C706 14.3.12.2 allows an unspecified in-place value,
                    // including zero. NDR64 requires a nonzero marker.
                    if self.syntax == Syntax::Ndr64 {
                        return Err(Error::InvalidReferent);
                    }
                }
                if *kind == PointerKind::Full
                    && let Some((id, previous)) = self.full.get(&wire)
                {
                    if *previous != target.as_ref() {
                        return Err(Error::InvalidReferent);
                    }
                    return Ok(Value::Pointer(Some(*id)));
                }
                let id = self.next_id;
                self.next_id = id.checked_add(1).ok_or(Error::Overflow)?;
                if *kind == PointerKind::Full {
                    self.full.insert(wire, (id, target));
                }
                self.queue.push_back((target, id, depth + 1));
                Ok(Value::Pointer(Some(id)))
            }
            Type::Struct { fields, .. } => {
                let tail = fields.last().is_some_and(|f| f.ty.is_conformant());
                let max = if tail {
                    let n = self.count()?;
                    count(n)?;
                    Some(n)
                } else {
                    None
                };
                let alignment = ty.wire_alignment(self.syntax);
                let variable_tail = self.syntax == Syntax::Ndr64
                    && fields
                        .last()
                        .is_some_and(|field| field.ty.is_variable_tail());
                self.align(alignment)?;
                let mut values = Vec::new();
                for (index, field) in fields.iter().enumerate() {
                    let last = index + 1 == fields.len();
                    if last && variable_tail {
                        self.align(alignment)?;
                    }
                    values.push(self.read(
                        &field.ty,
                        depth + 1,
                        if last { max } else { None },
                        true,
                        true,
                    )?);
                }
                if self.syntax == Syntax::Ndr64 && !variable_tail {
                    self.align(alignment)?;
                }
                Ok(Value::Struct(values))
            }
            Type::Array {
                kind,
                element,
                conformance,
                variance,
            } => {
                let omit_cells = ty.omits_reference_cells(self.syntax, in_structure);
                let max_count = match kind {
                    ArrayKind::Fixed(n) | ArrayKind::Varying(n) => *n,
                    _ => match hoisted {
                        Some(n) => n,
                        None => self.count()?,
                    },
                };
                if let Some(corr) = conformance
                    .as_ref()
                    .filter(|c| c.base == CorrelationBase::Constant)
                    && u64::try_from(corr.offset).ok() != Some(max_count)
                {
                    return Err(Error::InvalidFormat);
                }
                let (offset, actual) = if kind.varying() {
                    (self.count()?, self.count()?)
                } else {
                    (0, max_count)
                };
                if variance
                    .as_ref()
                    .filter(|corr| corr.base == CorrelationBase::Constant)
                    .is_some_and(|corr| u64::try_from(corr.offset).ok() != Some(actual))
                {
                    return Err(Error::InvalidFormat);
                }
                let actual = array_range(max_count, offset, actual)?;
                if !omit_cells {
                    self.align(element.wire_alignment(self.syntax))?;
                }
                if let Type::Scalar(scalar) = element.as_ref() {
                    let width = scalar.wire_size(self.syntax);
                    self.require(actual.checked_mul(width).ok_or(Error::Overflow)?)?;
                }
                let mut values = Vec::new();
                for _ in 0..actual {
                    values.push(self.read(element, depth + 1, None, !omit_cells, in_structure)?);
                }
                Ok(Value::Array {
                    max_count,
                    offset,
                    values,
                })
            }
            Type::String {
                wide,
                conformant,
                max_count: bound,
                conformance,
            } => {
                let max_count = if *conformant {
                    match hoisted {
                        Some(n) => n,
                        None => self.count()?,
                    }
                } else {
                    bound.ok_or(Error::InvalidFormat)?
                };
                let offset = self.count()?;
                let actual = self.count()?;
                if conformance
                    .as_ref()
                    .filter(|corr| corr.base == CorrelationBase::Constant)
                    .is_some_and(|corr| u64::try_from(corr.offset).ok() != Some(max_count))
                {
                    return Err(Error::InvalidFormat);
                }
                if offset != 0 || bound.is_some_and(|n| n != max_count) {
                    return Err(Error::InvalidFormat);
                }
                let actual = array_range(max_count, offset, actual)?;
                if actual != 0 {
                    let width = if *wide { 2 } else { 1 };
                    self.align(width)?;
                    self.require(actual.checked_mul(width).ok_or(Error::Overflow)?)?;
                }
                let mut units = Vec::new();
                for _ in 0..actual {
                    units.push(self.number(if *wide { 2 } else { 1 })? as u16);
                }
                validate_string(*wide, &units)?;
                Ok(Value::String { max_count, units })
            }
            Type::Union {
                switch,
                arms,
                default,
                ..
            } => {
                let size = switch.wire_size(self.syntax);
                let discriminant = switch.sign_extend(self.number(size)?, size) as i64;
                let value = self.read(
                    union_arm(arms, default, discriminant)?,
                    depth + 1,
                    None,
                    true,
                    in_structure,
                )?;
                Ok(Value::Union {
                    discriminant,
                    value: Box::new(value),
                })
            }
            Type::ContextHandle => {
                self.align(4)?;
                let mut bytes = [0; 20];
                bytes.copy_from_slice(self.take(20)?);
                Ok(Value::ContextHandle(bytes))
            }
        }
    }
}

fn check_drep(syntax: Syntax, endian: Endian) -> Result<(), Error> {
    if syntax == Syntax::Ndr64 && endian != Endian::Little {
        Err(Error::InvalidDrep)
    } else {
        Ok(())
    }
}
pub fn encode(syntax: Syntax, endian: Endian, ty: &Type, graph: &Graph) -> Result<Vec<u8>, Error> {
    check_drep(syntax, endian)?;
    let mut writer = Writer {
        syntax,
        endian,
        bytes: Vec::new(),
        graph,
        queue: VecDeque::new(),
        full: BTreeMap::new(),
        next_id: 0x20000,
        next_full_id: 1,
        nodes: 0,
    };
    writer.emit(ty, &graph.root, 0, false, false, false)?;
    while let Some((ty, value, depth)) = writer.queue.pop_front() {
        writer.emit(ty, value, depth, false, false, false)?;
    }
    Ok(writer.bytes)
}
pub fn decode(
    syntax: Syntax,
    endian: Endian,
    ty: &Type,
    bytes: &[u8],
) -> Result<(Graph, usize), Error> {
    check_drep(syntax, endian)?;
    if bytes.len() > MAX_BYTES {
        return Err(Error::Limit);
    }
    let mut reader = Reader {
        syntax,
        endian,
        bytes,
        position: 0,
        queue: VecDeque::new(),
        full: BTreeMap::new(),
        referents: BTreeMap::new(),
        next_id: 1,
        nodes: 0,
    };
    let root = reader.read(ty, 0, None, false, false)?;
    while let Some((ty, id, depth)) = reader.queue.pop_front() {
        let value = reader.read(ty, depth, None, false, false)?;
        reader.referents.insert(id, value);
    }
    Ok((
        Graph {
            root,
            referents: reader.referents,
        },
        reader.position,
    ))
}

/// Encode procedure parameters consecutively using one wire-alignment origin.
/// Each top-level parameter owns its referent graph. Full pointers may alias
/// within a parameter; aliases between independently supplied graphs are not
/// represented.
pub fn encode_parameters(
    syntax: Syntax,
    endian: Endian,
    params: &[(Type, Graph)],
) -> Result<Vec<u8>, Error> {
    check_drep(syntax, endian)?;
    if params.len() > MAX_ELEMENTS {
        return Err(Error::Limit);
    }
    let mut bytes = Vec::new();
    let mut next_id = 0x20000;
    let mut next_full_id = 1;
    let mut nodes = 0;
    for (ty, graph) in params {
        let mut writer = Writer {
            syntax,
            endian,
            bytes,
            graph,
            queue: VecDeque::new(),
            full: BTreeMap::new(),
            next_id,
            next_full_id,
            nodes,
        };
        writer.emit(ty, &graph.root, 0, false, false, false)?;
        while let Some((ty, value, depth)) = writer.queue.pop_front() {
            writer.emit(ty, value, depth, false, false, false)?;
        }
        bytes = writer.bytes;
        next_id = writer.next_id;
        next_full_id = writer.next_full_id;
        nodes = writer.nodes;
    }
    Ok(bytes)
}

/// Decode a complete parameter stream. Alignment is relative to the start
/// of the stream rather than the start of each parameter.
pub fn decode_parameters(
    syntax: Syntax,
    endian: Endian,
    types: &[Type],
    bytes: &[u8],
) -> Result<Vec<Graph>, Error> {
    let (graphs, consumed) = decode_parameters_prefix(syntax, endian, types, bytes)?;
    if consumed != bytes.len() {
        return Err(Error::InvalidFormat);
    }
    Ok(graphs)
}

/// Decode one sequence of procedure parameters at the beginning of a stream.
/// The caller determines how to handle any unconsumed bytes.
pub fn decode_parameters_prefix(
    syntax: Syntax,
    endian: Endian,
    types: &[Type],
    bytes: &[u8],
) -> Result<(Vec<Graph>, usize), Error> {
    match decode_parameters_progress(syntax, endian, types, bytes)? {
        ParameterProgress::Complete(graphs, consumed) => Ok((graphs, consumed)),
        ParameterProgress::NeedBytes(_) => Err(Error::Truncated),
    }
}

pub(crate) enum ParameterProgress {
    Complete(Vec<Graph>, usize),
    NeedBytes(usize),
}

pub(crate) fn decode_parameters_progress(
    syntax: Syntax,
    endian: Endian,
    types: &[Type],
    bytes: &[u8],
) -> Result<ParameterProgress, Error> {
    check_drep(syntax, endian)?;
    if bytes.len() > MAX_BYTES || types.len() > MAX_ELEMENTS {
        return Err(Error::Limit);
    }
    let mut position = 0;
    let mut nodes = 0;
    let mut graphs = Vec::new();
    for ty in types {
        let mut reader = Reader {
            syntax,
            endian,
            bytes,
            position,
            queue: VecDeque::new(),
            full: BTreeMap::new(),
            referents: BTreeMap::new(),
            next_id: 1,
            nodes,
        };
        let root = (|| {
            let root = reader.read(ty, 0, None, false, false)?;
            while let Some((ty, id, depth)) = reader.queue.pop_front() {
                let value = reader.read(ty, depth, None, false, false)?;
                reader.referents.insert(id, value);
            }
            Ok(root)
        })();
        let root = match root {
            Ok(root) => root,
            Err(Error::Truncated) => return Ok(ParameterProgress::NeedBytes(reader.position)),
            Err(error) => return Err(error),
        };
        position = reader.position;
        nodes = reader.nodes;
        graphs.push(Graph {
            root,
            referents: reader.referents,
        });
    }
    Ok(ParameterProgress::Complete(graphs, position))
}
pub trait FormatReader {
    fn read(&self, address: u64, size: usize) -> Result<Vec<u8>, Error>;
}
impl FormatReader for [u8] {
    fn read(&self, address: u64, size: usize) -> Result<Vec<u8>, Error> {
        let start = usize::try_from(address).map_err(|_| Error::Overflow)?;
        let end = start.checked_add(size).ok_or(Error::Overflow)?;
        self.get(start..end)
            .map(<[u8]>::to_vec)
            .ok_or(Error::Truncated)
    }
}

// Numeric format characters are ABI metadata from the public ndrtypes.h;
// descriptor layouts are documented under Microsoft Learn, RPC Type Format
// Strings. Relative offsets are measured from the offset's own address.
pub fn scalar_from_format(code: u8) -> Result<Scalar, Error> {
    Ok(match code {
        1 => Scalar::Byte,
        2 => Scalar::Char,
        3 => Scalar::Small,
        4 => Scalar::USmall,
        5 => Scalar::WChar,
        6 => Scalar::Short,
        7 => Scalar::UShort,
        8 => Scalar::Long,
        9 => Scalar::ULong,
        10 => Scalar::Float,
        11 => Scalar::Hyper,
        12 => Scalar::Double,
        13 => Scalar::Enum16,
        14 => Scalar::Enum32,
        16 => Scalar::ErrorStatus,
        0xb8 => Scalar::Int3264,
        0xb9 => Scalar::UInt3264,
        _ => return Err(Error::Unsupported),
    })
}
pub(crate) struct FormatCursor<'a, R: FormatReader + ?Sized> {
    pub reader: &'a R,
    pub address: u64,
}
impl<R: FormatReader + ?Sized> FormatCursor<'_, R> {
    pub fn take(&mut self, size: usize) -> Result<Vec<u8>, Error> {
        let bytes = self.reader.read(self.address, size)?;
        if bytes.len() != size {
            return Err(Error::Truncated);
        }
        self.address = self
            .address
            .checked_add(size as u64)
            .ok_or(Error::Overflow)?;
        Ok(bytes)
    }
    pub fn byte(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }
    pub fn u16(&mut self) -> Result<u16, Error> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }
    pub fn u32(&mut self) -> Result<u32, Error> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes(
            bytes.try_into().map_err(|_| Error::Truncated)?,
        ))
    }
    pub fn u64(&mut self) -> Result<u64, Error> {
        let bytes = self.take(8)?;
        Ok(u64::from_le_bytes(
            bytes.try_into().map_err(|_| Error::Truncated)?,
        ))
    }
    pub fn relative(&mut self) -> Result<Option<u64>, Error> {
        let address = self.address;
        let offset = self.u16()? as i16;
        if offset == 0 {
            return Ok(None);
        }
        address
            .checked_add_signed(i64::from(offset))
            .map(Some)
            .ok_or(Error::Overflow)
    }
    pub fn peek(&self) -> Result<u8, Error> {
        self.reader
            .read(self.address, 1)?
            .first()
            .copied()
            .ok_or(Error::Truncated)
    }
}
pub(crate) fn format_alignment(value: u8) -> Result<u8, Error> {
    match value {
        0 | 1 | 3 | 7 => Ok(value + 1),
        _ => Err(Error::InvalidFormat),
    }
}

// Microsoft Learn: https://learn.microsoft.com/en-us/windows/win32/rpc/pointer-layout-tfs
// The pointer map in optimized descriptors often repeats pointer descriptions
// already present in typed array elements. Preserve one typed walk and use the
// redundant map to validate native offsets, buffer offsets, and element stride.
struct PointerInstance {
    memory: i16,
    buffer: i16,
    ty: Type,
}
struct PointerRepeat {
    iterations: Option<u16>,
    increment: u16,
    array_offset: u16,
    instances: Vec<PointerInstance>,
}
#[derive(Default)]
struct PointerLayout {
    singles: Vec<PointerInstance>,
    repeats: Vec<PointerRepeat>,
}

fn direct_structure_pointers(
    instances: Vec<PointerInstance>,
    size: usize,
) -> Result<BTreeMap<usize, Type>, Error> {
    let mut pointers = BTreeMap::new();
    for instance in instances {
        // The documented offset is signed relative to the end of the flat
        // portion. Positive offsets have also been accepted by this parser.
        let offset = if instance.memory < 0 {
            size.checked_add_signed(isize::from(instance.memory))
                .ok_or(Error::InvalidFormat)?
        } else {
            instance.memory as usize
        };
        if offset.checked_add(8).ok_or(Error::Overflow)? > size
            || pointers.insert(offset, instance.ty).is_some()
        {
            return Err(Error::InvalidFormat);
        }
    }
    Ok(pointers)
}

fn pointer_at_native_offset(ty: &Type, offset: usize) -> Option<&Type> {
    match ty {
        Type::Pointer { .. } if offset == 0 => Some(ty),
        Type::Struct { fields, .. } => fields.iter().find_map(|field| {
            let relative = offset.checked_sub(field.offset as usize)?;
            pointer_at_native_offset(&field.ty, relative)
        }),
        Type::Array {
            kind: ArrayKind::Fixed(count),
            element,
            ..
        } => {
            let stride = element.native_size().ok()?;
            (stride != 0 && (offset / stride) < *count as usize)
                .then(|| pointer_at_native_offset(element, offset % stride))
                .flatten()
        }
        _ => None,
    }
}

fn collect_repeat_slots<'a>(
    ty: &'a Type,
    native_base: usize,
    wire: &mut usize,
    slots: &mut BTreeMap<usize, (usize, &'a Type)>,
    budget: &mut usize,
) -> Result<(), Error> {
    if *budget == 0 {
        return Err(Error::Limit);
    }
    *budget -= 1;
    *wire = aligned(*wire, ty.wire_alignment(Syntax::Ndr20))?;
    match ty {
        Type::Scalar(scalar) => {
            *wire = wire
                .checked_add(scalar.wire_size(Syntax::Ndr20))
                .ok_or(Error::Overflow)?;
        }
        Type::Pointer {
            kind: PointerKind::Ref,
            ..
        } => {
            // Embedded reference arrays have special no-cell layout in NDR20.
            return Err(Error::Unsupported);
        }
        Type::Pointer { .. } => {
            if slots.insert(native_base, (*wire, ty)).is_some() {
                return Err(Error::InvalidFormat);
            }
            *wire = wire.checked_add(4).ok_or(Error::Overflow)?;
        }
        Type::Struct { fields, .. } => {
            for field in fields {
                collect_repeat_slots(
                    &field.ty,
                    native_base
                        .checked_add(field.offset as usize)
                        .ok_or(Error::Overflow)?,
                    wire,
                    slots,
                    budget,
                )?;
            }
        }
        Type::Array {
            kind: ArrayKind::Fixed(n),
            element,
            ..
        } => {
            let stride = element.native_size()?;
            for index in 0..count(*n)? {
                let offset = index
                    .checked_mul(stride)
                    .and_then(|o| native_base.checked_add(o))
                    .ok_or(Error::Overflow)?;
                collect_repeat_slots(element, offset, wire, slots, budget)?;
            }
        }
        // Optimized repeat layouts describe flat element representations.
        // Complex variable-size elements must use their own descriptors.
        _ => return Err(Error::Unsupported),
    }
    Ok(())
}

fn validate_repeats(
    kind: ArrayKind,
    element: &Type,
    repeats: &[PointerRepeat],
    array_offset: u16,
) -> Result<(), Error> {
    let selected = repeats
        .iter()
        .filter(|repeat| repeat.array_offset == array_offset);
    let stride = element.native_size()?;
    let mut wire = 0;
    let mut slots = BTreeMap::new();
    let mut budget = MAX_ELEMENTS;
    collect_repeat_slots(element, 0, &mut wire, &mut slots, &mut budget)?;
    if slots.is_empty() {
        return Err(Error::InvalidFormat);
    }
    for repeat in selected {
        if usize::from(repeat.increment) != stride {
            return Err(Error::InvalidFormat);
        }
        match (repeat.iterations, kind) {
            (Some(n), ArrayKind::Fixed(count)) if u64::from(n) == count => {}
            (
                None,
                ArrayKind::Conformant | ArrayKind::Varying(_) | ArrayKind::ConformantVarying,
            ) => {}
            _ => return Err(Error::InvalidFormat),
        }
        for instance in &repeat.instances {
            let memory = usize::try_from(instance.memory).map_err(|_| Error::InvalidFormat)?;
            let buffer = usize::try_from(instance.buffer).map_err(|_| Error::InvalidFormat)?;
            let (expected_buffer, ty) = slots.remove(&memory).ok_or(Error::InvalidFormat)?;
            if expected_buffer != buffer || *ty != instance.ty {
                return Err(Error::InvalidFormat);
            }
        }
    }
    if !slots.is_empty() {
        return Err(Error::InvalidFormat);
    }
    Ok(())
}

fn validate_structure_repeats(fields: &[Field], repeats: &[PointerRepeat]) -> Result<(), Error> {
    let mut checked = std::collections::BTreeSet::new();
    for repeat in repeats {
        if !checked.insert(repeat.array_offset) {
            continue;
        }
        let field = fields
            .iter()
            .find(|field| field.offset == u32::from(repeat.array_offset))
            .ok_or(Error::InvalidFormat)?;
        let Type::Array { kind, element, .. } = &field.ty else {
            return Err(Error::Unsupported);
        };
        validate_repeats(*kind, element, repeats, repeat.array_offset)?;
    }
    Ok(())
}

struct Format20<'a, R: FormatReader + ?Sized> {
    reader: &'a R,
    robust: bool,
    expression_tables: Option<(u64, u64)>,
    stack: Vec<u64>,
    nodes: usize,
}
impl<R: FormatReader + ?Sized> Format20<'_, R> {
    fn parse(&mut self, address: u64) -> Result<Type, Error> {
        self.nodes += 1;
        if self.nodes > MAX_ELEMENTS || self.stack.len() >= MAX_DEPTH {
            return Err(Error::Limit);
        }
        if self.stack.contains(&address) {
            return Err(Error::Cycle);
        }
        self.stack.push(address);
        let result = self.parse_one(address);
        self.stack.pop();
        result
    }
    fn correlation(
        &mut self,
        cursor: &mut FormatCursor<'_, R>,
    ) -> Result<Option<Correlation>, Error> {
        let kind = cursor.byte()?;
        let op = cursor.byte()?;
        let offset = cursor.u16()?;
        if self.robust {
            cursor.u16()?;
        }
        if kind == 255 && op == 255 && offset == 65535 {
            return Ok(None);
        }
        if kind & 0xf0 == 0x40 {
            return Ok(Some(Correlation {
                base: CorrelationBase::Constant,
                scalar: Scalar::ULong,
                operation: CorrelationOp::Identity,
                offset: (i32::from(op) << 16) | i32::from(offset),
            }));
        }
        let base = match kind & 0xf0 {
            0 => CorrelationBase::Normal,
            0x10 => CorrelationBase::Pointer,
            0x20 => CorrelationBase::TopLevel,
            _ => return Err(Error::Unsupported),
        };
        if op == 0x5d {
            let (offset_table, format_table) = self.expression_tables.ok_or(Error::Unsupported)?;
            let entry = offset_table
                .checked_add(u64::from(offset) * 2)
                .ok_or(Error::Overflow)?;
            let mut table = FormatCursor {
                reader: self.reader,
                address: entry,
            };
            let address = format_table
                .checked_add(u64::from(table.u16()?))
                .ok_or(Error::Overflow)?;
            let (expression, nodes) =
                crate::expression::parse_expression(self.reader, address, Syntax::Ndr20)?;
            self.nodes += nodes;
            if self.nodes > MAX_ELEMENTS {
                return Err(Error::Limit);
            }
            return Ok(Some(Correlation::from_expression(base, expression)));
        }
        let operation = match op {
            0 => CorrelationOp::Identity,
            0x54 => CorrelationOp::Dereference,
            0x55 => CorrelationOp::Divide2,
            0x56 => CorrelationOp::Multiply2,
            0x57 => CorrelationOp::Add1,
            0x58 => CorrelationOp::Subtract1,
            _ => return Err(Error::Unsupported),
        };
        Ok(Some(Correlation {
            base,
            scalar: scalar_from_format(kind & 15)?,
            operation,
            offset: i32::from(offset as i16),
        }))
    }
    fn element(&mut self, cursor: &mut FormatCursor<'_, R>) -> Result<Type, Error> {
        let address = cursor.address;
        let code = cursor.byte()?;
        let ty = match code {
            0x4c => {
                cursor.byte()?;
                self.parse(cursor.relative()?.ok_or(Error::InvalidFormat)?)?
            }
            0x11..=0x14 => {
                cursor.take(3)?;
                self.parse(address)?
            }
            _ => Type::Scalar(scalar_from_format(code)?),
        };
        let end = cursor.byte()?;
        if end != 0x5b && (end != 0x5c || cursor.byte()? != 0x5b) {
            return Err(Error::InvalidFormat);
        }
        Ok(ty)
    }
    fn pointer_instance(
        &mut self,
        cursor: &mut FormatCursor<'_, R>,
    ) -> Result<PointerInstance, Error> {
        let memory = cursor.u16()? as i16;
        let buffer = cursor.u16()? as i16;
        let ty = self.parse(cursor.address)?;
        if !matches!(ty, Type::Pointer { .. }) {
            return Err(Error::InvalidFormat);
        }
        cursor.take(4)?;
        Ok(PointerInstance { memory, buffer, ty })
    }

    fn pointer_layout(&mut self, cursor: &mut FormatCursor<'_, R>) -> Result<PointerLayout, Error> {
        let mut layout = PointerLayout::default();
        if cursor.peek()? != 0x4b {
            return Ok(layout);
        }
        cursor.byte()?;
        if cursor.byte()? != 0x5c {
            return Err(Error::InvalidFormat);
        }
        loop {
            self.nodes += 1;
            if self.nodes > MAX_ELEMENTS {
                return Err(Error::Limit);
            }
            let code = cursor.byte()?;
            match code {
                0x5b => break,
                0x46 => {
                    if cursor.byte()? != 0x5c {
                        return Err(Error::InvalidFormat);
                    }
                    layout.singles.push(self.pointer_instance(cursor)?);
                }
                0x47 | 0x48 => {
                    let marker = cursor.byte()?;
                    let iterations = if code == 0x47 {
                        if marker != 0x5c {
                            return Err(Error::InvalidFormat);
                        }
                        Some(cursor.u16()?)
                    } else {
                        if !matches!(marker, 0x49 | 0x4a) {
                            return Err(Error::InvalidFormat);
                        }
                        None
                    };
                    let increment = cursor.u16()?;
                    let array_offset = cursor.u16()?;
                    let number = usize::from(cursor.u16()?);
                    if increment == 0 || number == 0 {
                        return Err(Error::InvalidFormat);
                    }
                    let mut instances = Vec::new();
                    for _ in 0..number {
                        instances.push(self.pointer_instance(cursor)?);
                    }
                    layout.repeats.push(PointerRepeat {
                        iterations,
                        increment,
                        array_offset,
                        instances,
                    });
                }
                _ => return Err(Error::Unsupported),
            }
        }
        Ok(layout)
    }

    fn parse_one(&mut self, address: u64) -> Result<Type, Error> {
        // Copy the reader reference to keep the cursor independent of mutable parser state.
        let mut c = FormatCursor {
            reader: self.reader,
            address,
        };
        let code = c.byte()?;
        if let Ok(s) = scalar_from_format(code) {
            return Ok(Type::Scalar(s));
        }
        match code {
            0x11..=0x14 => {
                let kind = match code {
                    0x11 => PointerKind::Ref,
                    0x12 => PointerKind::Unique,
                    0x13 => PointerKind::Object,
                    _ => PointerKind::Full,
                };
                let attributes = c.byte()?;
                let target_address = if attributes & 8 != 0 {
                    let address = c.address;
                    let code = c.byte()?;
                    if scalar_from_format(code).is_ok() && c.byte()? != 0x5c {
                        return Err(Error::InvalidFormat);
                    }
                    address
                } else {
                    c.relative()?.ok_or(Error::InvalidFormat)?
                };
                if attributes & 0x10 != 0 {
                    return Err(Error::Unsupported);
                }
                Ok(Type::Pointer {
                    kind,
                    target: Box::new(self.parse(target_address)?),
                })
            }
            0x15..=0x1a => {
                let alignment = format_alignment(c.byte()?)?;
                let size = u32::from(c.u16()?);
                let tail = if matches!(code, 0x17..=0x1a) {
                    c.relative()?
                } else {
                    None
                };
                let mut pointer = if code == 0x1a { c.relative()? } else { None };
                let layout = if matches!(code, 0x16 | 0x18 | 0x19) {
                    self.pointer_layout(&mut c)?
                } else {
                    PointerLayout::default()
                };
                let mut pointers = direct_structure_pointers(layout.singles, size as usize)?;
                let mut fields = Vec::new();
                let mut offset = 0usize;
                loop {
                    self.nodes += 1;
                    if self.nodes > MAX_ELEMENTS {
                        return Err(Error::Limit);
                    }
                    let member_address = c.address;
                    let member = c.byte()?;
                    let ty = match member {
                        0x5b => break,
                        0x5c => continue,
                        0x37..=0x39 => {
                            offset = aligned(offset, 1 << (member - 0x36))?;
                            continue;
                        }
                        0x3d..=0x43 => {
                            offset = offset
                                .checked_add(usize::from(member - 0x3c))
                                .ok_or(Error::Overflow)?;
                            continue;
                        }
                        0x4c => {
                            offset = offset
                                .checked_add(usize::from(c.byte()?))
                                .ok_or(Error::Overflow)?;
                            self.parse(c.relative()?.ok_or(Error::InvalidFormat)?)?
                        }
                        0x36 => {
                            if let Some(ptr) = pointer {
                                pointer = Some(ptr.checked_add(4).ok_or(Error::Overflow)?);
                                self.parse(ptr)?
                            } else {
                                pointers.remove(&offset).ok_or(Error::InvalidFormat)?
                            }
                        }
                        0x11..=0x14 => {
                            c.take(3)?;
                            self.parse(member_address)?
                        }
                        _ => Type::Scalar(scalar_from_format(member)?),
                    };
                    // The member layout supplies explicit native alignment directives. For
                    // scalar placeholders in FC_PSTRUCT, use the pointer layout at this offset.
                    let ty = if matches!(ty, Type::Scalar(Scalar::Long | Scalar::ULong)) {
                        pointers.remove(&offset).unwrap_or(ty)
                    } else {
                        ty
                    };
                    let size_of = ty.native_size()?;
                    let extent = offset.checked_add(size_of).ok_or(Error::Overflow)?;
                    let described: Vec<_> = pointers
                        .range(offset..extent)
                        .map(|(offset, _)| *offset)
                        .collect();
                    for pointer_offset in described {
                        let pointer = pointers
                            .remove(&pointer_offset)
                            .ok_or(Error::InvalidFormat)?;
                        if pointer_at_native_offset(&ty, pointer_offset - offset) != Some(&pointer)
                        {
                            return Err(Error::InvalidFormat);
                        }
                    }
                    fields.push(Field {
                        offset: u32::try_from(offset).map_err(|_| Error::Overflow)?,
                        ty,
                    });
                    offset = offset.checked_add(size_of).ok_or(Error::Overflow)?;
                    if offset > size as usize || fields.len() > MAX_ELEMENTS {
                        return Err(Error::InvalidFormat);
                    }
                }
                if !pointers.is_empty() || offset > size as usize {
                    return Err(Error::InvalidFormat);
                }
                if let Some(tail) = tail {
                    let ty = self.parse(tail)?;
                    if !ty.is_conformant() {
                        return Err(Error::InvalidFormat);
                    }
                    fields.push(Field { offset: size, ty });
                }
                validate_structure_repeats(&fields, &layout.repeats)?;
                Ok(Type::Struct {
                    fields,
                    alignment,
                    size,
                })
            }
            0x1b..=0x21 => {
                format_alignment(c.byte()?)?;
                let mut conformance = None;
                let mut variance = None;
                let (kind, total_size, element_size) = match code {
                    0x1b | 0x1c => {
                        let element_size = u64::from(c.u16()?);
                        conformance = self.correlation(&mut c)?;
                        if code == 0x1c {
                            variance = self.correlation(&mut c)?;
                        }
                        (
                            if code == 0x1b {
                                ArrayKind::Conformant
                            } else {
                                ArrayKind::ConformantVarying
                            },
                            None,
                            Some(element_size),
                        )
                    }
                    0x1d | 0x1e => {
                        let total = if code == 0x1d {
                            u64::from(c.u16()?)
                        } else {
                            u64::from(c.u32()?)
                        };
                        (ArrayKind::Fixed(0), Some(total), None)
                    }
                    0x1f | 0x20 => {
                        let total = if code == 0x1f {
                            u64::from(c.u16()?)
                        } else {
                            u64::from(c.u32()?)
                        };
                        let n = if code == 0x1f {
                            u64::from(c.u16()?)
                        } else {
                            u64::from(c.u32()?)
                        };
                        let element_size = u64::from(c.u16()?);
                        variance = self.correlation(&mut c)?;
                        (ArrayKind::Varying(n), Some(total), Some(element_size))
                    }
                    _ => {
                        let n = u64::from(c.u16()?);
                        conformance = self.correlation(&mut c)?;
                        variance = self.correlation(&mut c)?;
                        let kind = match (conformance.is_some(), variance.is_some()) {
                            (true, true) => ArrayKind::ConformantVarying,
                            (true, false) => ArrayKind::Conformant,
                            (false, true) => ArrayKind::Varying(n),
                            (false, false) => ArrayKind::Fixed(n),
                        };
                        (kind, None, None)
                    }
                };
                let layout = self.pointer_layout(&mut c)?;
                if !layout.singles.is_empty()
                    || layout.repeats.iter().any(|repeat| repeat.array_offset != 0)
                {
                    return Err(Error::Unsupported);
                }
                let mut element = self.element(&mut c)?;
                // A flat pointer placeholder describes one pointer slot per
                // element; larger aggregate elements carry their own type.
                if matches!(element, Type::Scalar(Scalar::Long | Scalar::ULong))
                    && layout.repeats.len() == 1
                    && layout.repeats[0].instances.len() == 1
                {
                    let pointer = &layout.repeats[0].instances[0];
                    if pointer.memory == 0 && pointer.buffer == 0 {
                        element = pointer.ty.clone();
                    }
                }
                let stride = element.native_size()? as u64;
                if stride == 0 || element_size.is_some_and(|size| size != stride) {
                    return Err(Error::InvalidFormat);
                }
                let kind = if let (ArrayKind::Fixed(0), Some(total)) = (kind, total_size) {
                    if total % stride != 0 {
                        return Err(Error::InvalidFormat);
                    }
                    ArrayKind::Fixed(total / stride)
                } else {
                    kind
                };
                if let ArrayKind::Fixed(n) | ArrayKind::Varying(n) = kind {
                    count(n)?;
                    if total_size.is_some_and(|total| n.checked_mul(stride) != Some(total)) {
                        return Err(Error::InvalidFormat);
                    }
                }
                if !layout.repeats.is_empty() {
                    validate_repeats(kind, &element, &layout.repeats, 0)?;
                }
                Ok(Type::Array {
                    kind,
                    element: Box::new(element),
                    conformance,
                    variance,
                })
            }
            0x22 | 0x25 | 0x26 | 0x29 => {
                let wide = matches!(code, 0x25 | 0x29);
                let conformant = matches!(code, 0x22 | 0x25);
                let marker = c.byte()?;
                let (max_count, conformance) = if conformant {
                    match marker {
                        0x5c => (None, None),
                        0x44 => (None, self.correlation(&mut c)?),
                        _ => return Err(Error::InvalidFormat),
                    }
                } else {
                    if marker != 0x5c {
                        return Err(Error::InvalidFormat);
                    }
                    (Some(u64::from(c.u16()?)), None)
                };
                Ok(Type::String {
                    wide,
                    conformant,
                    max_count,
                    conformance,
                })
            }
            0x2a | 0x2b => {
                let tag = c.byte()?;
                let encapsulated = code == 0x2a;
                let switch = scalar_from_format(if encapsulated { tag & 15 } else { tag })?;
                let correlation = if encapsulated {
                    None
                } else {
                    self.correlation(&mut c)?
                };
                if !encapsulated {
                    c.address = c.relative()?.ok_or(Error::InvalidFormat)?;
                }
                let memory_size = usize::from(c.u16()?);
                let selector = c.u16()?;
                let mut arms = Vec::new();
                for _ in 0..(selector & 0x0fff) {
                    self.nodes += 1;
                    if self.nodes > MAX_ELEMENTS {
                        return Err(Error::Limit);
                    }
                    let tag = c.u32()? as i32 as i64;
                    let arm = self.arm(&mut c)?.ok_or(Error::Unsupported)?;
                    if arms.iter().any(|(old, _)| *old == tag) {
                        return Err(Error::InvalidFormat);
                    }
                    arms.push((tag, arm));
                }
                let default = self.arm(&mut c)?.map(Box::new);
                let arm_offset = if encapsulated { u32::from(tag >> 4) } else { 0 };
                let size = if encapsulated {
                    aligned(
                        memory_size
                            .checked_add(arm_offset as usize)
                            .ok_or(Error::Overflow)?,
                        (arm_offset as usize).max(1),
                    )? as u32
                } else {
                    memory_size as u32
                };
                Ok(Type::Union {
                    switch,
                    arms,
                    default,
                    encapsulated,
                    size,
                    arm_offset,
                    correlation,
                })
            }
            0x30 => Ok(Type::ContextHandle),
            _ => Err(Error::Unsupported),
        }
    }
    fn arm(&mut self, cursor: &mut FormatCursor<'_, R>) -> Result<Option<Type>, Error> {
        let address = cursor.address;
        let tag = cursor.u16()?;
        match tag {
            0xffff => Ok(None),
            0 => Ok(Some(Type::Struct {
                fields: Vec::new(),
                alignment: 1,
                size: 0,
            })),
            0x8000..=0x80ff => Ok(Some(Type::Scalar(scalar_from_format(tag as u8)?))),
            _ => {
                let target = address
                    .checked_add_signed(i64::from(tag as i16))
                    .ok_or(Error::Overflow)?;
                self.parse(target).map(Some)
            }
        }
    }
}
pub fn parse_ndr20(reader: &(impl FormatReader + ?Sized), address: u64) -> Result<Type, Error> {
    parse_ndr20_robust(reader, address, false)
}
pub fn parse_ndr20_robust(
    reader: &(impl FormatReader + ?Sized),
    address: u64,
    robust: bool,
) -> Result<Type, Error> {
    Format20 {
        reader,
        robust,
        expression_tables: None,
        stack: Vec::new(),
        nodes: 0,
    }
    .parse(address)
}

/// Parse a Win64 NDR20 type descriptor with MIDL's optional expression tables.
/// The offset table consists of u16 entries indexed by FC_EXPR correlation
/// descriptors, each entry a byte offset into the expression format table.
pub fn parse_ndr20_with_expression_tables(
    reader: &(impl FormatReader + ?Sized),
    address: u64,
    robust: bool,
    offset_table: u64,
    format_table: u64,
) -> Result<Type, Error> {
    if offset_table == 0 || format_table == 0 {
        return Err(Error::InvalidFormat);
    }
    Format20 {
        reader,
        robust,
        expression_tables: Some((offset_table, format_table)),
        stack: Vec::new(),
        nodes: 0,
    }
    .parse(address)
}
