// SPDX-License-Identifier: GPL-3.0-or-later
//! Win64 NDR64 descriptor reader. Descriptor layout corresponds to the public
//! ndr64types.h ABI; all references are guest addresses supplied by FormatReader.
use std::collections::BTreeMap;

use crate::ndr::{
    ArrayKind, Correlation, CorrelationBase, Error, Field, FormatCursor, FormatReader, MAX_DEPTH,
    MAX_ELEMENTS, PointerKind, Scalar, Type, aligned, format_alignment,
};

pub fn scalar_from_format(code: u8) -> Result<Scalar, Error> {
    Ok(match code {
        1 => Scalar::USmall,
        2 => Scalar::Small,
        3 => Scalar::UShort,
        4 => Scalar::Short,
        5 => Scalar::Long,
        6 => Scalar::ULong,
        7 => Scalar::Hyper,
        8 => Scalar::UInt3264,
        0xb => Scalar::Float,
        0xc => Scalar::Double,
        0x10 => Scalar::Char,
        0x11 => Scalar::WChar,
        0x13 => Scalar::ErrorStatus,
        _ => return Err(Error::Unsupported),
    })
}

struct Parser<'a, R: FormatReader + ?Sized> {
    reader: &'a R,
    stack: Vec<u64>,
    nodes: usize,
}
impl<R: FormatReader + ?Sized> Parser<'_, R> {
    fn parse(&mut self, address: u64, in_structure: bool) -> Result<Type, Error> {
        self.nodes += 1;
        if address == 0 {
            return Err(Error::InvalidFormat);
        }
        if self.nodes > MAX_ELEMENTS || self.stack.len() >= MAX_DEPTH {
            return Err(Error::Limit);
        }
        if self.stack.contains(&address) {
            return Err(Error::Cycle);
        }
        self.stack.push(address);
        let result = self.parse_one(address, in_structure);
        self.stack.pop();
        result
    }
    fn correlation(
        &mut self,
        address: u64,
        in_structure: bool,
    ) -> Result<Option<Correlation>, Error> {
        if address == 0 {
            return Ok(None);
        }
        let mut c = FormatCursor {
            reader: self.reader,
            address,
        };
        let flags = c.u32()?;
        if flags & !1 != 0 {
            return Err(Error::Unsupported);
        }
        let base = if in_structure {
            CorrelationBase::Pointer
        } else {
            CorrelationBase::TopLevel
        };
        let (expression, nodes) =
            crate::expression::parse_expression(self.reader, c.address, crate::ndr::Syntax::Ndr64)?;
        self.nodes += nodes;
        if self.nodes > MAX_ELEMENTS {
            return Err(Error::Limit);
        }
        Ok(Some(Correlation::from_expression(base, expression)))
    }
    fn parse_one(&mut self, address: u64, in_structure: bool) -> Result<Type, Error> {
        let mut c = FormatCursor {
            reader: self.reader,
            address,
        };
        let code = c.byte()?;
        if let Ok(s) = scalar_from_format(code) {
            return Ok(Type::Scalar(s));
        }
        match code {
            0x20..=0x23 => {
                let kind = match code {
                    0x20 => PointerKind::Ref,
                    0x21 => PointerKind::Unique,
                    0x22 => PointerKind::Object,
                    _ => PointerKind::Full,
                };
                let attributes = c.byte()?;
                if attributes & 0x10 != 0 {
                    return Err(Error::Unsupported);
                }
                c.take(6)?;
                Ok(Type::Pointer {
                    kind,
                    target: Box::new(self.parse(c.u64()?, in_structure)?),
                })
            }
            0x30..=0x37 => {
                let alignment = format_alignment(c.byte()?)?;
                let flags = c.byte()?;
                c.byte()?;
                let size = c.u32()?;
                if size as usize > MAX_ELEMENTS {
                    return Err(Error::Limit);
                }
                let bogus = code >= 0x34;
                let mut pointer_layout = 0;
                let tail = if bogus {
                    let original_members = c.u64()?;
                    c.u64()?;
                    pointer_layout = c.u64()?;
                    let tail = if code >= 0x36 { c.u64()? } else { 0 };
                    if original_members != 0 && flags & 16 != 0 {
                        return Err(Error::Unsupported);
                    }
                    tail
                } else if code >= 0x32 {
                    c.u64()?
                } else {
                    0
                };
                let mut fields = Vec::new();
                if bogus {
                    let mut offset = 0usize;
                    loop {
                        self.nodes += 1;
                        if self.nodes > MAX_ELEMENTS {
                            return Err(Error::Limit);
                        }
                        let member = c.byte()?;
                        let ty = match member {
                            0x93 => break,
                            0x90 => {
                                c.byte()?;
                                offset = offset
                                    .checked_add(usize::from(c.u16()?))
                                    .ok_or(Error::Overflow)?;
                                c.u32()?;
                                continue;
                            }
                            0x92 => {
                                offset =
                                    aligned(offset, usize::from(format_alignment(c.byte()?)?))?;
                                c.take(6)?;
                                continue;
                            }
                            0x91 => {
                                c.take(7)?;
                                self.parse(c.u64()?, true)?
                            }
                            0x14 => {
                                if pointer_layout == 0 {
                                    return Err(Error::InvalidFormat);
                                }
                                c.take(7)?;
                                let ty = self.parse(pointer_layout, true)?;
                                pointer_layout =
                                    pointer_layout.checked_add(16).ok_or(Error::Overflow)?;
                                ty
                            }
                            _ => {
                                c.take(7)?;
                                Type::Scalar(scalar_from_format(member)?)
                            }
                        };
                        let extent = ty.native_size()?;
                        fields.push(Field {
                            offset: u32::try_from(offset).map_err(|_| Error::Overflow)?,
                            ty,
                        });
                        offset = offset.checked_add(extent).ok_or(Error::Overflow)?;
                        if offset > size as usize || fields.len() > MAX_ELEMENTS {
                            return Err(Error::InvalidFormat);
                        }
                    }
                } else {
                    // A flat structure has identical memory and little-endian wire
                    // layouts. Expand its directly described pointer slots, leaving
                    // all other bytes in place. Repeat layouts need a separate array
                    // description and are rejected here.
                    let pointer_structure = matches!(code, 0x31 | 0x33);
                    if pointer_structure != (flags & 1 != 0) {
                        return Err(Error::InvalidFormat);
                    }
                    let mut pointers = BTreeMap::new();
                    if pointer_structure {
                        loop {
                            self.nodes += 1;
                            if self.nodes > MAX_ELEMENTS {
                                return Err(Error::Limit);
                            }
                            match c.byte()? {
                                0x93 => break,
                                0x80 => c.take(7)?,
                                _ => return Err(Error::Unsupported),
                            };
                            let offset = c.u32()?;
                            c.u32()?;
                            if !offset.is_multiple_of(8)
                                || offset.checked_add(8).ok_or(Error::Overflow)? > size
                            {
                                return Err(Error::InvalidFormat);
                            }
                            let ty = self.parse(c.address, true)?;
                            if !matches!(ty, Type::Pointer { .. })
                                || pointers.insert(offset, ty).is_some()
                            {
                                return Err(Error::InvalidFormat);
                            }
                            c.take(16)?;
                        }
                    }
                    self.nodes = self
                        .nodes
                        .checked_add(size as usize)
                        .ok_or(Error::Overflow)?;
                    if self.nodes > MAX_ELEMENTS {
                        return Err(Error::Limit);
                    }
                    let mut offset = 0;
                    while offset < size {
                        if let Some(ty) = pointers.remove(&offset) {
                            fields.push(Field { offset, ty });
                            offset += 8;
                        } else {
                            fields.push(Field {
                                offset,
                                ty: Type::Scalar(Scalar::Byte),
                            });
                            offset += 1;
                        }
                    }
                    if !pointers.is_empty() {
                        return Err(Error::InvalidFormat);
                    }
                }
                if tail != 0 {
                    fields.push(Field {
                        offset: size,
                        ty: self.parse(tail, true)?,
                    });
                }
                Ok(Type::Struct {
                    fields,
                    alignment,
                    size,
                })
            }
            0x40..=0x43 => {
                format_alignment(c.byte()?)?;
                let flags = c.byte()?;
                c.byte()?;
                if flags & 0x0d != 0 {
                    return Err(Error::Unsupported);
                }
                let total_or_stride = u64::from(c.u32()?);
                let (total, stride, conformance, variance) = match code {
                    0x40 => (Some(total_or_stride), None, None, None),
                    0x41 => (
                        None,
                        Some(total_or_stride),
                        self.correlation(c.u64()?, in_structure)?,
                        None,
                    ),
                    0x42 => {
                        let stride = u64::from(c.u32()?);
                        c.u32()?;
                        (
                            Some(total_or_stride),
                            Some(stride),
                            None,
                            self.correlation(c.u64()?, in_structure)?,
                        )
                    }
                    _ => (
                        None,
                        Some(total_or_stride),
                        self.correlation(c.u64()?, in_structure)?,
                        self.correlation(c.u64()?, in_structure)?,
                    ),
                };
                let element_size = u64::from(c.u32()?);
                c.u32()?;
                let element = self.parse(c.u64()?, in_structure)?;
                if element_size == 0
                    || element.native_size()? as u64 != element_size
                    || stride.is_some_and(|n| n != element_size)
                {
                    return Err(Error::InvalidFormat);
                }
                let n = if let Some(total) = total {
                    if total % element_size != 0 || total / element_size > MAX_ELEMENTS as u64 {
                        return Err(Error::Limit);
                    }
                    total / element_size
                } else {
                    0
                };
                let kind = match code {
                    0x40 => ArrayKind::Fixed(n),
                    0x41 => ArrayKind::Conformant,
                    0x42 => ArrayKind::Varying(n),
                    _ => ArrayKind::ConformantVarying,
                };
                Ok(Type::Array {
                    kind,
                    element: Box::new(element),
                    conformance,
                    variance,
                })
            }
            0x44 | 0x45 => {
                format_alignment(c.byte()?)?;
                let flags = c.byte()?;
                let dimensions = c.byte()?;
                if flags & 0x0d != 0 || dimensions != 1 {
                    return Err(Error::Unsupported);
                }
                let n = u64::from(c.u32()?);
                if n > MAX_ELEMENTS as u64 {
                    return Err(Error::Limit);
                }
                let element = self.parse(c.u64()?, in_structure)?;
                element.native_size()?;
                Ok(Type::Array {
                    kind: ArrayKind::Fixed(n),
                    element: Box::new(element),
                    conformance: None,
                    variance: None,
                })
            }
            0x50 | 0x51 => {
                let alignment = format_alignment(c.byte()?)?;
                c.byte()?;
                let switch = scalar_from_format(c.byte()?)?;
                let encapsulated = code == 0x50;
                let (arm_offset, size, correlation) = if encapsulated {
                    let offset = c.u32()?;
                    let size = c.u32()?;
                    c.u32()?;
                    (
                        offset,
                        u32::try_from(aligned(
                            offset.checked_add(size).ok_or(Error::Overflow)? as usize,
                            usize::from(alignment),
                        )?)
                        .map_err(|_| Error::Overflow)?,
                        None,
                    )
                } else {
                    let size = c.u32()?;
                    let correlation = self.correlation(c.u64()?, in_structure)?;
                    c.take(8)?;
                    (0, size, correlation)
                };
                c.byte()?;
                format_alignment(c.byte()?)?;
                c.u16()?;
                let count = c.u32()? as usize;
                if count > MAX_ELEMENTS {
                    return Err(Error::Limit);
                }
                // Selector ends on a naturally aligned arm boundary.
                let mut arms = Vec::new();
                self.nodes = self.nodes.checked_add(count).ok_or(Error::Overflow)?;
                if self.nodes > MAX_ELEMENTS {
                    return Err(Error::Limit);
                }
                let mut tags = std::collections::BTreeSet::new();
                for _ in 0..count {
                    let discriminant = c.u64()? as i64;
                    if !tags.insert(discriminant) {
                        return Err(Error::InvalidFormat);
                    }
                    let ty = c.u64()?;
                    c.take(8)?;
                    let ty = if ty == 0 {
                        empty_arm()
                    } else {
                        self.parse(ty, in_structure)?
                    };
                    arms.push((discriminant, ty));
                }
                let default = match c.u32()? {
                    u32::MAX => None,
                    0 => Some(Box::new(empty_arm())),
                    _ => return Err(Error::Unsupported),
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
            0x60 | 0x61 | 0x63 | 0x64 => {
                let flags = c.byte()?;
                let wide = matches!(code, 0x61 | 0x64);
                let conformant = matches!(code, 0x63 | 0x64);
                let unit = c.u16()?;
                if unit != if wide { 2 } else { 1 } {
                    return Err(Error::InvalidFormat);
                }
                let (max_count, conformance) = if conformant {
                    let corr = if flags & 1 != 0 {
                        c.u32()?;
                        self.correlation(c.u64()?, in_structure)?
                    } else {
                        None
                    };
                    (None, corr)
                } else {
                    let size = c.u32()?;
                    if size % u32::from(unit) != 0 {
                        return Err(Error::InvalidFormat);
                    }
                    (Some(u64::from(size / u32::from(unit))), None)
                };
                Ok(Type::String {
                    wide,
                    conformant,
                    max_count,
                    conformance,
                })
            }
            0x70 => Ok(Type::ContextHandle),
            _ => Err(Error::Unsupported),
        }
    }
}
fn empty_arm() -> Type {
    Type::Struct {
        fields: Vec::new(),
        alignment: 1,
        size: 0,
    }
}
pub fn parse_ndr64(reader: &(impl FormatReader + ?Sized), address: u64) -> Result<Type, Error> {
    Parser {
        reader,
        stack: Vec::new(),
        nodes: 0,
    }
    .parse(address, false)
}
