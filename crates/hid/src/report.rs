//! Parsed report layout, logical values and button state.

use crate::bitfield::{bit_mask, extract_bits, insert_bits, representable_range, sign_extend};
use crate::{Error, MAX_USAGES, Usage};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportKind {
    Input,
    Output,
    Feature,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    /// Offset into the report payload, excluding its ID byte.
    pub bit_offset: u32,
    pub bit_size: u8,
    pub count: u32,
    pub flags: u32,
    pub usages: Vec<Usage>,
    /// Preferred local designator indices, in descriptor order.
    pub designator_indices: Vec<u32>,
    /// Preferred local string indices, in descriptor order.
    pub string_indices: Vec<u32>,
    pub logical_min: i64,
    pub logical_max: i64,
    pub physical_min: i64,
    pub physical_max: i64,
    pub unit: u32,
    pub unit_exponent: i8,
    pub collection: Option<usize>,
}

impl Field {
    pub fn is_constant(&self) -> bool {
        self.flags & 1 != 0
    }

    pub fn is_variable(&self) -> bool {
        self.flags & 2 != 0
    }

    pub fn is_relative(&self) -> bool {
        self.flags & 4 != 0
    }

    pub fn has_null(&self) -> bool {
        self.flags & 64 != 0
    }

    pub fn is_button(&self) -> bool {
        !self.is_constant()
            && (!self.is_variable() || self.logical_min == 0 && self.logical_max == 1)
    }

    /// Variables use the last declared usage for remaining slots.
    pub fn usage_at(&self, index: u32) -> Option<Usage> {
        if index >= self.count {
            return None;
        }
        self.usages
            .get(index as usize)
            .or_else(|| self.usages.last())
            .copied()
    }

    /// Scale linearly into the declared physical range, then apply the unit exponent.
    pub fn scaled(&self, value: i64) -> Result<f64, Error> {
        if !(self.logical_min..=self.logical_max).contains(&value) {
            return Err(Error::ValueOutOfRange);
        }
        if self.logical_min == self.logical_max {
            return Err(Error::InvalidRange);
        }
        let fraction =
            (value - self.logical_min) as f64 / (self.logical_max - self.logical_min) as f64;
        Ok(
            (self.physical_min as f64 + fraction * (self.physical_max - self.physical_min) as f64)
                * 10f64.powi(i32::from(self.unit_exponent)),
        )
    }

    fn slot_offset(&self, index: u32) -> Result<u32, Error> {
        if index >= self.count || !(1..=32).contains(&self.bit_size) {
            return Err(Error::InvalidRange);
        }
        index
            .checked_mul(u32::from(self.bit_size))
            .and_then(|offset| self.bit_offset.checked_add(offset))
            .ok_or(Error::InvalidRange)
    }

    fn read(&self, payload: &[u8], index: u32) -> Result<i64, Error> {
        let raw = extract_bits(payload, self.slot_offset(index)?, self.bit_size)?;
        if self.logical_min < 0 {
            Ok(sign_extend(raw, self.bit_size))
        } else {
            Ok(i64::from(raw))
        }
    }

    fn write(&self, payload: &mut [u8], index: u32, value: i64) -> Result<(), Error> {
        let offset = self.slot_offset(index)?;
        let (min, max) = representable_range(self.bit_size, self.logical_min < 0);
        if !(min..=max).contains(&value) {
            return Err(Error::ValueOutOfRange);
        }
        let raw = (value as u32) & bit_mask(self.bit_size);
        insert_bits(payload, offset, self.bit_size, raw)
    }

    fn array_usage(&self, value: i64) -> Option<Usage> {
        if value < self.logical_min || value > self.logical_max {
            return None;
        }
        self.usages
            .get((value - self.logical_min) as usize)
            .copied()
            .filter(|u| u.id != 0)
    }

    fn array_value(&self, usage: Usage) -> Option<i64> {
        self.usages
            .iter()
            .position(|u| *u == usage)
            .map(|i| self.logical_min + i as i64)
            .filter(|value| *value <= self.logical_max)
    }

    fn empty_array_value(&self) -> Result<i64, Error> {
        if !(1..=32).contains(&self.bit_size) {
            return Err(Error::InvalidRange);
        }
        let (min, max) = representable_range(self.bit_size, self.logical_min < 0);
        for candidate in [0, self.logical_min - 1, self.logical_max + 1] {
            if (min..=max).contains(&candidate) && self.array_usage(candidate).is_none() {
                return Ok(candidate);
            }
        }
        self.usages
            .iter()
            .position(|usage| usage.id == 0)
            .map(|index| self.logical_min + index as i64)
            .ok_or(Error::ValueOutOfRange)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub kind: ReportKind,
    pub id: u8,
    pub bit_len: u32,
    pub fields: Vec<Field>,
}

impl Report {
    pub fn payload_len(&self) -> usize {
        self.bit_len.div_ceil(8) as usize
    }

    pub fn wire_len(&self) -> usize {
        self.payload_len() + usize::from(self.id != 0)
    }

    pub fn windows_len(&self) -> usize {
        self.payload_len() + 1
    }

    pub fn new_windows_buffer(&self) -> Vec<u8> {
        let mut bytes = vec![0; self.windows_len()];
        bytes[0] = self.id;
        bytes
    }

    pub fn wire_to_windows(&self, wire: &[u8]) -> Result<Vec<u8>, Error> {
        if wire.len() != self.wire_len() || (self.id != 0 && wire.first() != Some(&self.id)) {
            return Err(Error::InvalidBuffer);
        }
        let mut result = self.new_windows_buffer();
        if self.id == 0 {
            result[1..].copy_from_slice(wire);
        } else {
            result.copy_from_slice(wire);
        }
        Ok(result)
    }

    pub fn windows_to_wire<'a>(&self, bytes: &'a [u8]) -> Result<&'a [u8], Error> {
        self.validate(bytes)?;
        Ok(if self.id == 0 { &bytes[1..] } else { bytes })
    }

    fn validate(&self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() != self.windows_len() || bytes.first() != Some(&self.id) {
            return Err(Error::InvalidBuffer);
        }
        Ok(())
    }

    fn variable(&self, usage: Usage) -> Result<(&Field, u32), Error> {
        for field in self
            .fields
            .iter()
            .filter(|f| !f.is_constant() && f.is_variable())
        {
            for slot in 0..field.count {
                if field.usage_at(slot) == Some(usage) {
                    return Ok((field, slot));
                }
            }
        }
        Err(Error::UsageNotFound)
    }

    pub fn get_value(&self, bytes: &[u8], usage: Usage) -> Result<i64, Error> {
        self.validate(bytes)?;
        let (field, slot) = self.variable(usage)?;
        field.read(&bytes[1..], slot)
    }

    pub fn set_value(&self, bytes: &mut [u8], usage: Usage, value: i64) -> Result<(), Error> {
        self.validate(bytes)?;
        let (field, slot) = self.variable(usage)?;
        if !(field.logical_min..=field.logical_max).contains(&value) && !field.has_null() {
            return Err(Error::ValueOutOfRange);
        }
        field.write(&mut bytes[1..], slot, value)
    }

    pub fn button_fields(&self) -> impl Iterator<Item = &Field> {
        self.fields.iter().filter(|field| field.is_button())
    }

    pub fn value_fields(&self) -> impl Iterator<Item = &Field> {
        self.fields
            .iter()
            .filter(|field| !field.is_constant() && !field.is_button())
    }

    pub fn get_scaled_value(&self, bytes: &[u8], usage: Usage) -> Result<f64, Error> {
        let (field, _) = self.variable(usage)?;
        field.scaled(self.get_value(bytes, usage)?)
    }

    pub fn pressed_usages(&self, bytes: &[u8], page: u16) -> Result<Vec<Usage>, Error> {
        self.validate(bytes)?;
        let mut pressed = Vec::new();
        for field in self.fields.iter().filter(|f| f.is_button()) {
            for slot in 0..field.count {
                let value = field.read(&bytes[1..], slot)?;
                let usage = if field.is_variable() {
                    match value {
                        0 => None,
                        1 => field.usage_at(slot),
                        _ if field.has_null() => None,
                        _ => return Err(Error::ValueOutOfRange),
                    }
                } else {
                    field.array_usage(value)
                };
                if let Some(usage) = usage.filter(|u| u.page == page)
                    && !pressed.contains(&usage)
                {
                    pressed.push(usage);
                }
            }
        }
        Ok(pressed)
    }

    /// Replace the selected page's active buttons, preserving other pages and data.
    /// Failure leaves the caller's original buffer untouched.
    pub fn set_pressed_usages(
        &self,
        bytes: &mut [u8],
        page: u16,
        usages: &[Usage],
    ) -> Result<(), Error> {
        self.validate(bytes)?;
        if usages.len() > MAX_USAGES {
            return Err(Error::Limit);
        }
        let mut requested = std::collections::BTreeSet::new();
        for usage in usages {
            if usage.page != page || usage.id == 0 {
                return Err(Error::UsageNotFound);
            }
            requested.insert(*usage);
        }
        let mut result = bytes.to_vec();
        let mut found = std::collections::BTreeSet::new();
        for field in self.fields.iter().filter(|f| f.is_button()) {
            if field.is_variable() {
                for slot in 0..field.count {
                    if let Some(usage) = field.usage_at(slot).filter(|u| u.page == page) {
                        let selected = requested.contains(&usage);
                        field.write(&mut result[1..], slot, i64::from(selected))?;
                        if selected {
                            found.insert(usage);
                        }
                    }
                }
            } else if field.usages.iter().any(|u| u.page == page) {
                let mut values = Vec::new();
                for slot in 0..field.count {
                    let value = field.read(&result[1..], slot)?;
                    if field
                        .array_usage(value)
                        .is_some_and(|usage| usage.page != page)
                    {
                        values.push(value);
                    }
                }
                for usage in &requested {
                    if let Some(value) = field.array_value(*usage) {
                        values.push(value);
                        found.insert(*usage);
                    }
                }
                if values.len() > field.count as usize {
                    return Err(Error::ArrayFull);
                }
                if values.len() < field.count as usize {
                    values.resize(field.count as usize, field.empty_array_value()?);
                }
                for (slot, value) in values.into_iter().enumerate() {
                    field.write(&mut result[1..], slot as u32, value)?;
                }
            }
        }
        if found != requested {
            return Err(Error::UsageNotFound);
        }
        bytes.copy_from_slice(&result);
        Ok(())
    }
}
