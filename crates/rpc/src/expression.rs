// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded correlation expressions. Numeric token and operator metadata comes
//! from the public RpcView file RpcDecompiler/internalRpcDecompTypeDefs.h,
//! commit 9f60360b5daf9e9b446e45d12a52daa57eeed9d3 (GPL-3.0).
//! Its operator enumeration is attributed to public Windows 8 PDB metadata.
//! This original implementation has no Windows runtime comparison.
use crate::ndr::{Error, FormatCursor, FormatReader, Scalar, Syntax};

const EXPRESSION_DEPTH: usize = 32;
const EXPRESSION_NODES: usize = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Unary {
    Plus,
    Negate,
    Not,
    Complement,
    Cast(Scalar),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Binary {
    Add,
    Subtract,
    Multiply,
    Divide,
    Modulo,
    LeftShift,
    RightShift,
    Less,
    LessEqual,
    GreaterEqual,
    Greater,
    Equal,
    NotEqual,
    And,
    Or,
    Xor,
    LogicalAnd,
    LogicalOr,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Expression {
    Constant(i64),
    Variable {
        scalar: Scalar,
        offset: i32,
        dereference: bool,
    },
    Unary {
        operator: Unary,
        operand: Box<Expression>,
    },
    Binary {
        operator: Binary,
        left: Box<Expression>,
        right: Box<Expression>,
    },
}

fn integral(scalar: Scalar) -> Result<Scalar, Error> {
    if matches!(scalar, Scalar::Float | Scalar::Double) {
        Err(Error::Unsupported)
    } else {
        Ok(scalar)
    }
}

fn cast(value: i64, scalar: Scalar) -> Result<i64, Error> {
    integral(scalar)?;
    let bits = scalar.native_size() * 8;
    if scalar.signed() {
        if bits == 64 || (-(1i64 << (bits - 1))..(1i64 << (bits - 1))).contains(&value) {
            Ok(value)
        } else {
            Err(Error::Overflow)
        }
    } else if value >= 0 && (bits == 64 || (value as u64) < (1u64 << bits)) {
        Ok(value)
    } else {
        Err(Error::Overflow)
    }
}

impl Expression {
    pub fn evaluate(
        &self,
        mut resolve: impl FnMut(Scalar, i32, bool) -> Result<i64, Error>,
    ) -> Result<i64, Error> {
        let mut budget = EXPRESSION_NODES;
        self.evaluate_inner(&mut resolve, 0, &mut budget)
    }

    fn evaluate_inner(
        &self,
        resolve: &mut impl FnMut(Scalar, i32, bool) -> Result<i64, Error>,
        depth: usize,
        budget: &mut usize,
    ) -> Result<i64, Error> {
        if depth >= EXPRESSION_DEPTH || *budget == 0 {
            return Err(Error::Limit);
        }
        *budget -= 1;
        match self {
            Self::Constant(value) => Ok(*value),
            Self::Variable {
                scalar,
                offset,
                dereference,
            } => resolve(integral(*scalar)?, *offset, *dereference),
            Self::Unary { operator, operand } => {
                let value = operand.evaluate_inner(resolve, depth + 1, budget)?;
                match operator {
                    Unary::Plus => Ok(value),
                    Unary::Negate => value.checked_neg().ok_or(Error::Overflow),
                    Unary::Not => Ok(i64::from(value == 0)),
                    Unary::Complement => Ok(!value),
                    Unary::Cast(scalar) => cast(value, *scalar),
                }
            }
            Self::Binary {
                operator,
                left,
                right,
            } => {
                let lhs = left.evaluate_inner(resolve, depth + 1, budget)?;
                // A skipped RHS must never perform a memory read.
                match operator {
                    Binary::LogicalAnd if lhs == 0 => return Ok(0),
                    Binary::LogicalOr if lhs != 0 => return Ok(1),
                    _ => {}
                }
                let rhs = right.evaluate_inner(resolve, depth + 1, budget)?;
                match operator {
                    Binary::Add => lhs.checked_add(rhs).ok_or(Error::Overflow),
                    Binary::Subtract => lhs.checked_sub(rhs).ok_or(Error::Overflow),
                    Binary::Multiply => lhs.checked_mul(rhs).ok_or(Error::Overflow),
                    Binary::Divide => lhs.checked_div(rhs).ok_or(Error::InvalidFormat),
                    Binary::Modulo => lhs.checked_rem(rhs).ok_or(Error::InvalidFormat),
                    Binary::LeftShift => {
                        let shift = u32::try_from(rhs)
                            .ok()
                            .filter(|n| *n < 64)
                            .ok_or(Error::InvalidFormat)?;
                        i64::try_from(i128::from(lhs) << shift).map_err(|_| Error::Overflow)
                    }
                    Binary::RightShift => lhs
                        .checked_shr(u32::try_from(rhs).map_err(|_| Error::InvalidFormat)?)
                        .ok_or(Error::InvalidFormat),
                    Binary::Less => Ok(i64::from(lhs < rhs)),
                    Binary::LessEqual => Ok(i64::from(lhs <= rhs)),
                    Binary::GreaterEqual => Ok(i64::from(lhs >= rhs)),
                    Binary::Greater => Ok(i64::from(lhs > rhs)),
                    Binary::Equal => Ok(i64::from(lhs == rhs)),
                    Binary::NotEqual => Ok(i64::from(lhs != rhs)),
                    Binary::And => Ok(lhs & rhs),
                    Binary::Or => Ok(lhs | rhs),
                    Binary::Xor => Ok(lhs ^ rhs),
                    Binary::LogicalAnd | Binary::LogicalOr => Ok(i64::from(rhs != 0)),
                }
            }
        }
    }
}

fn read_scalar_type(code: u8, syntax: Syntax) -> Result<Scalar, Error> {
    let scalar = match syntax {
        Syntax::Ndr20 => crate::ndr::scalar_from_format(code),
        Syntax::Ndr64 => crate::ndr64::scalar_from_format(code),
    }?;
    integral(scalar)
}

fn binary_operator(code: u8) -> Result<Binary, Error> {
    Ok(match code {
        0x0e => Binary::Add,
        0x0f => Binary::Subtract,
        0x10 => Binary::Multiply,
        0x11 => Binary::Divide,
        0x12 => Binary::Modulo,
        0x13 => Binary::LeftShift,
        0x14 => Binary::RightShift,
        0x15 => Binary::Less,
        0x16 => Binary::LessEqual,
        0x17 => Binary::GreaterEqual,
        0x18 => Binary::Greater,
        0x19 => Binary::Equal,
        0x1a => Binary::NotEqual,
        0x1b => Binary::And,
        0x1c => Binary::Or,
        0x1d => Binary::Xor,
        0x1e => Binary::LogicalAnd,
        0x1f => Binary::LogicalOr,
        _ => return Err(Error::Unsupported),
    })
}

fn parse_node(
    cursor: &mut FormatCursor<'_, impl FormatReader + ?Sized>,
    syntax: Syntax,
    depth: usize,
    budget: &mut usize,
) -> Result<Expression, Error> {
    if depth >= EXPRESSION_DEPTH || *budget == 0 {
        return Err(Error::Limit);
    }
    *budget -= 1;
    let child_depth = depth + 1;
    let token = cursor.byte()?;
    let tag = cursor.byte()?;
    match token {
        1 => {
            if tag != 0 || cursor.u16()? != 0 {
                return Err(Error::InvalidFormat);
            }
            Ok(Expression::Constant(i64::from(cursor.u32()?)))
        }
        2 => {
            if tag != 0 || cursor.u16()? != 0 {
                return Err(Error::InvalidFormat);
            }
            cursor.u32()?;
            Ok(Expression::Constant(cursor.u64()? as i64))
        }
        3 => {
            let scalar = read_scalar_type(tag, syntax)?;
            let offset = match syntax {
                Syntax::Ndr20 => i32::from(cursor.u16()? as i16),
                Syntax::Ndr64 => {
                    if cursor.u16()? != 0 {
                        return Err(Error::InvalidFormat);
                    }
                    cursor.u32()? as i32
                }
            };
            Ok(Expression::Variable {
                scalar,
                offset,
                dereference: false,
            })
        }
        4 => {
            let cast_type = cursor.byte()?;
            if cursor.byte()? != 0 {
                return Err(Error::InvalidFormat);
            }
            if tag == 5 {
                let result_type = read_scalar_type(cast_type, syntax)?;
                let operand = parse_node(cursor, syntax, child_depth, budget)?;
                let Expression::Variable {
                    scalar,
                    offset,
                    dereference: false,
                } = operand
                else {
                    return Err(Error::Unsupported);
                };
                // An indirection can only read a declared scalar through a
                // pointer-sized variable. Address arithmetic is not accepted.
                if scalar.native_size() != 8 {
                    return Err(Error::InvalidFormat);
                }
                return Ok(Expression::Variable {
                    scalar: result_type,
                    offset,
                    dereference: true,
                });
            }
            if tag <= 6 {
                let operator = match tag {
                    1 => Unary::Plus,
                    2 => Unary::Negate,
                    3 => Unary::Not,
                    4 => Unary::Complement,
                    6 => Unary::Cast(read_scalar_type(cast_type, syntax)?),
                    _ => return Err(Error::Unsupported),
                };
                if cast_type != 0 && tag != 6 {
                    read_scalar_type(cast_type, syntax)?;
                }
                let operand = parse_node(cursor, syntax, child_depth, budget)?;
                return Ok(Expression::Unary {
                    operator,
                    operand: Box::new(operand),
                });
            }
            let operator = binary_operator(tag)?;
            if cast_type != 0 {
                read_scalar_type(cast_type, syntax)?;
            }
            let left = parse_node(cursor, syntax, child_depth, budget)?;
            let right = parse_node(cursor, syntax, child_depth, budget)?;
            Ok(Expression::Binary {
                operator,
                left: Box::new(left),
                right: Box::new(right),
            })
        }
        _ => Err(Error::Unsupported),
    }
}

pub(crate) fn parse_expression(
    reader: &(impl FormatReader + ?Sized),
    address: u64,
    syntax: Syntax,
) -> Result<(Expression, usize), Error> {
    let mut cursor = FormatCursor { reader, address };
    let mut budget = EXPRESSION_NODES;
    let expression = parse_node(&mut cursor, syntax, 0, &mut budget)?;
    Ok((expression, EXPRESSION_NODES - budget))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn constant(value: u32) -> Vec<u8> {
        let mut bytes = vec![1, 0, 0, 0];
        bytes.extend_from_slice(&value.to_le_bytes());
        bytes
    }

    #[test]
    fn operator_numbers_have_independent_known_answers() {
        // Original inputs and expectations from integer arithmetic, using
        // only the numeric operator identifiers in the PDB-derived metadata
        // cited at the top of this file.
        let cases = [
            (0x0e, 7, 3, 10),
            (0x0f, 7, 3, 4),
            (0x10, 7, 3, 21),
            (0x11, 7, 3, 2),
            (0x12, 7, 3, 1),
            (0x13, 7, 3, 56),
            (0x14, 7, 3, 0),
            (0x15, 7, 3, 0),
            (0x16, 7, 7, 1),
            (0x17, 7, 7, 1),
            (0x18, 7, 3, 1),
            (0x19, 7, 7, 1),
            (0x1a, 7, 3, 1),
            (0x1b, 6, 3, 2),
            (0x1c, 4, 3, 7),
            (0x1d, 6, 3, 5),
            (0x1e, 7, 3, 1),
            (0x1f, 0, 3, 1),
        ];
        for (opcode, left, right, expected) in cases {
            let mut bytes = vec![4, opcode, 0, 0];
            bytes.extend_from_slice(&constant(left));
            bytes.extend_from_slice(&constant(right));
            for syntax in [Syntax::Ndr20, Syntax::Ndr64] {
                let (expression, nodes) = parse_expression(bytes.as_slice(), 0, syntax).unwrap();
                assert_eq!(nodes, 3);
                assert_eq!(
                    expression.evaluate(|_, _, _| Err(Error::InvalidReferent)),
                    Ok(expected)
                );
                for prefix in 0..bytes.len() {
                    assert!(parse_expression(&bytes[..prefix], 0, syntax).is_err());
                }
            }
        }
        for (opcode, expected) in [(1, 7), (2, -7), (3, 0), (4, -8), (6, 7)] {
            let mut bytes = vec![4, opcode, if opcode == 6 { 9 } else { 0 }, 0];
            bytes.extend_from_slice(&constant(7));
            let expression = parse_expression(bytes.as_slice(), 0, Syntax::Ndr20)
                .unwrap()
                .0;
            assert_eq!(
                expression.evaluate(|_, _, _| Err(Error::InvalidReferent)),
                Ok(expected)
            );
        }
    }

    #[test]
    fn signed_const64_has_its_own_negative_value() {
        // SDK EXPR_CONST64 layout: 4-byte token header, native alignment
        // gap, then a signed 64-bit constant. Verify negative i64 semantics.
        let mut format = vec![2, 0, 0, 0, 0, 0, 0, 0];
        format.extend_from_slice(&(-0x123456789i64).to_le_bytes());
        for syntax in [Syntax::Ndr20, Syntax::Ndr64] {
            let (expression, nodes) = parse_expression(format.as_slice(), 0, syntax).unwrap();
            assert_eq!(nodes, 1);
            assert_eq!(
                expression.evaluate(|_, _, _| Err(Error::InvalidReferent)),
                Ok(-0x123456789)
            );
            for prefix in 0..format.len() {
                assert!(parse_expression(&format[..prefix], 0, syntax).is_err());
            }
        }
        // SDK declares a NOOP record but doesn't establish how Size is
        // interpreted in a serialized stream. Until independently established
        // the parser rejects it instead of skipping unverified bytes.
        assert_eq!(
            parse_expression(&[5, 4, 0, 0][..], 0, Syntax::Ndr64),
            Err(Error::Unsupported)
        );
    }

    #[test]
    fn checked_failures_short_circuit_and_limits() {
        // Logical short circuit prevents even resolving the RHS variable.
        for (operator, lhs, expected) in [(0x1e, 0, 0), (0x1f, 1, 1)] {
            let mut bytes = vec![4, operator, 0, 0];
            bytes.extend_from_slice(&constant(lhs));
            bytes.extend_from_slice(&[3, 9, 0, 0]);
            let expression = parse_expression(bytes.as_slice(), 0, Syntax::Ndr20)
                .unwrap()
                .0;
            assert_eq!(
                expression.evaluate(|_, _, _| panic!("short-circuited operand evaluated")),
                Ok(expected)
            );
        }
        let binary = |operator, left, right| Expression::Binary {
            operator,
            left: Box::new(Expression::Constant(left)),
            right: Box::new(Expression::Constant(right)),
        };
        for expression in [
            binary(Binary::Add, i64::MAX, 1),
            binary(Binary::Multiply, i64::MAX, 2),
            binary(Binary::Divide, 1, 0),
            binary(Binary::Modulo, 1, 0),
            binary(Binary::LeftShift, 1, 63),
            binary(Binary::RightShift, 1, 64),
        ] {
            assert!(
                expression
                    .evaluate(|_, _, _| Err(Error::InvalidReferent))
                    .is_err()
            );
        }
        let mut deep = Vec::new();
        for _ in 0..EXPRESSION_DEPTH {
            deep.extend_from_slice(&[4, 1, 0, 0]);
        }
        deep.extend_from_slice(&constant(0));
        assert_eq!(
            parse_expression(deep.as_slice(), 0, Syntax::Ndr20),
            Err(Error::Limit)
        );
        // A balanced expression can exceed the node budget without hitting
        // the depth limit.
        let mut wide = constant(1);
        for _ in 0..8 {
            let mut parent = vec![4, 0x0e, 0, 0];
            parent.extend_from_slice(&wide);
            parent.extend_from_slice(&wide);
            wide = parent;
        }
        assert_eq!(
            parse_expression(wide.as_slice(), 0, Syntax::Ndr20),
            Err(Error::Limit)
        );
        let mut unsupported = vec![4, 7, 0, 0]; // unary address-taking
        unsupported.extend_from_slice(&constant(0));
        assert_eq!(
            parse_expression(unsupported.as_slice(), 0, Syntax::Ndr20),
            Err(Error::Unsupported)
        );
    }
}
