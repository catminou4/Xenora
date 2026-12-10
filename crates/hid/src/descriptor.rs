//! HID descriptor item parsing and bounded Global/Local state.

use crate::bitfield::{representable_range, sign_extend};
use crate::{Error, Field, MAX_DESCRIPTOR_BYTES, MAX_REPORT_BITS, MAX_USAGES, Report, ReportKind};

const MAX_DEPTH: usize = 32;
const MAX_FIELDS: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Usage {
    pub page: u16,
    pub id: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collection {
    pub kind: u8,
    pub usage: Option<Usage>,
    pub parent: Option<usize>,
    /// Preferred local designator indices, in descriptor order.
    pub designator_indices: Vec<u32>,
    /// Preferred local string indices, in descriptor order.
    pub string_indices: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Descriptor {
    pub reports: Vec<Report>,
    pub collections: Vec<Collection>,
}

#[derive(Clone, Default)]
struct Global {
    page: u16,
    logical_min_set: bool,
    logical_max_set: bool,
    logical_min: i64,
    logical_max: i64,
    physical_min: Option<i64>,
    physical_max: Option<i64>,
    unit: u32,
    unit_exponent: i8,
    size: u8,
    count: u32,
    id: u8,
}

#[derive(Default)]
struct LocalIndices {
    indices: Vec<u32>,
    min: Option<u32>,
}

impl LocalIndices {
    fn item(&mut self, kind: u8, value: u32, skip: bool) -> Result<(), Error> {
        match kind {
            0 => {
                if !skip {
                    if self.indices.len() == MAX_USAGES {
                        return Err(Error::Limit);
                    }
                    self.indices.push(value);
                }
            }
            1 => {
                if self.min.replace(value).is_some() {
                    return Err(Error::InvalidRange);
                }
            }
            2 => {
                let min = self.min.take().ok_or(Error::InvalidRange)?;
                if min > value {
                    return Err(Error::InvalidRange);
                }
                let len = u64::from(value) - u64::from(min) + 1;
                if !skip {
                    if len > (MAX_USAGES - self.indices.len()) as u64 {
                        return Err(Error::Limit);
                    }
                    self.indices.extend(min..=value);
                }
            }
            _ => return Err(Error::InvalidItem),
        }
        Ok(())
    }
}

#[derive(Default)]
struct Local {
    designators: LocalIndices,
    strings: LocalIndices,
    usages: Vec<Usage>,
    min: Option<(Usage, bool)>,
    delimiter: bool,
    skip_alternative: bool,
    alternatives: usize,
}

impl Local {
    fn append(&mut self, usage: Usage) -> Result<(), Error> {
        if self.usages.len() == MAX_USAGES {
            return Err(Error::Limit);
        }
        self.usages.push(usage);
        Ok(())
    }

    fn usage_range(&mut self, max: Usage, extended: bool) -> Result<(), Error> {
        let (min, min_extended) = self.min.take().ok_or(Error::InvalidRange)?;
        if min_extended != extended || min.page != max.page || min.id > max.id {
            return Err(Error::InvalidRange);
        }
        if self.skip_alternative {
            return Ok(());
        }
        if usize::from(max.id - min.id) + 1 > MAX_USAGES - self.usages.len() {
            return Err(Error::Limit);
        }
        for id in min.id..=max.id {
            self.append(Usage { page: min.page, id })?;
        }
        Ok(())
    }

    fn pending_range(&self) -> bool {
        self.min.is_some() || self.designators.min.is_some() || self.strings.min.is_some()
    }

    fn index_count(&self) -> usize {
        self.usages.len() + self.designators.indices.len() + self.strings.indices.len()
    }

    fn finish(&self) -> Result<(), Error> {
        if self.pending_range() || self.delimiter {
            Err(Error::Unbalanced)
        } else {
            Ok(())
        }
    }
}

fn unsigned(data: &[u8]) -> u32 {
    let mut bytes = [0; 4];
    bytes[..data.len()].copy_from_slice(data);
    u32::from_le_bytes(bytes)
}

fn signed(data: &[u8]) -> i64 {
    if data.is_empty() {
        0
    } else {
        sign_extend(unsigned(data), (data.len() * 8) as u8)
    }
}

fn usage(data: &[u8], page: u16) -> Usage {
    let value = unsigned(data);
    Usage {
        page: if data.len() == 4 {
            (value >> 16) as u16
        } else {
            page
        },
        id: value as u16,
    }
}

impl Descriptor {
    pub fn report(&self, kind: ReportKind, id: u8) -> Option<&Report> {
        self.reports
            .iter()
            .find(|report| report.kind == kind && report.id == id)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > MAX_DESCRIPTOR_BYTES {
            return Err(Error::Limit);
        }
        let mut cursor = 0usize;
        let mut global = Global::default();
        let mut local = Local::default();
        let mut globals = Vec::new();
        let mut active_collections = Vec::new();
        let mut result = Self {
            reports: Vec::new(),
            collections: Vec::new(),
        };
        let mut field_count = 0;
        let mut local_count = 0;
        while cursor < bytes.len() {
            let prefix = bytes[cursor];
            cursor += 1;
            if prefix == 0xfe {
                let header = bytes.get(cursor..cursor + 2).ok_or(Error::Truncated)?;
                cursor += 2 + usize::from(header[0]);
                if cursor > bytes.len() {
                    return Err(Error::Truncated);
                }
                // No standard long-item interpretations are defined in HID 1.11.
                continue;
            }
            let size = match prefix & 3 {
                3 => 4,
                n => usize::from(n),
            };
            let data = bytes.get(cursor..cursor + size).ok_or(Error::Truncated)?;
            cursor += size;
            let value = unsigned(data);
            let tag = prefix >> 4;
            match (prefix >> 2) & 3 {
                0 => {
                    local.finish()?;
                    local_count += local.index_count();
                    if local_count > MAX_USAGES * 4 {
                        return Err(Error::Limit);
                    }
                    match tag {
                        8 | 9 | 11 => {
                            if active_collections.is_empty()
                                || global.size == 0
                                || global.count == 0
                            {
                                return Err(Error::InvalidItem);
                            }
                            field_count += 1;
                            if field_count > MAX_FIELDS {
                                return Err(Error::Limit);
                            }
                            // Input bit 7 and bits 9..31 on every report Main item are reserved.
                            if value & !0x1ff != 0 || (tag == 8 && value & 0x80 != 0) {
                                return Err(Error::InvalidItem);
                            }
                            if local.alternatives != 0 && value & 2 == 0 {
                                return Err(Error::InvalidItem);
                            }
                            if value & 0x100 != 0 {
                                return Err(Error::Unsupported);
                            }
                            if value & 1 == 0
                                && (!global.logical_min_set
                                    || !global.logical_max_set
                                    || local.usages.is_empty())
                            {
                                return Err(Error::InvalidItem);
                            }
                            let (physical_min, physical_max) =
                                match (global.physical_min, global.physical_max) {
                                    (Some(min), Some(max)) if min != 0 || max != 0 => (min, max),
                                    _ => (global.logical_min, global.logical_max),
                                };
                            let (min, max) =
                                representable_range(global.size, global.logical_min < 0);
                            if value & 1 == 0
                                && (global.logical_min > global.logical_max
                                    || global.logical_min < min
                                    || global.logical_max > max
                                    || physical_min > physical_max)
                            {
                                return Err(Error::InvalidRange);
                            }
                            let kind = match tag {
                                8 => ReportKind::Input,
                                9 => ReportKind::Output,
                                _ => ReportKind::Feature,
                            };
                            if result
                                .reports
                                .iter()
                                .any(|report| (report.id == 0) != (global.id == 0))
                            {
                                return Err(Error::MixedReportIds);
                            }
                            let index = match result
                                .reports
                                .iter()
                                .position(|r| r.kind == kind && r.id == global.id)
                            {
                                Some(index) => index,
                                None => {
                                    result.reports.push(Report {
                                        kind,
                                        id: global.id,
                                        bit_len: 0,
                                        fields: Vec::new(),
                                    });
                                    result.reports.len() - 1
                                }
                            };
                            let report = &mut result.reports[index];
                            let bits = u32::from(global.size)
                                .checked_mul(global.count)
                                .ok_or(Error::Limit)?;
                            let end = report
                                .bit_len
                                .checked_add(bits)
                                .filter(|n| *n <= MAX_REPORT_BITS)
                                .ok_or(Error::Limit)?;
                            report.fields.push(Field {
                                bit_offset: report.bit_len,
                                bit_size: global.size,
                                count: global.count,
                                flags: value,
                                usages: std::mem::take(&mut local.usages),
                                designator_indices: std::mem::take(&mut local.designators.indices),
                                string_indices: std::mem::take(&mut local.strings.indices),
                                logical_min: global.logical_min,
                                logical_max: global.logical_max,
                                physical_min,
                                physical_max,
                                unit: global.unit,
                                unit_exponent: global.unit_exponent,
                                collection: active_collections.last().copied(),
                            });
                            report.bit_len = end;
                        }
                        10 => {
                            if size != 1
                                || active_collections.len() == MAX_DEPTH
                                || result.collections.len() == MAX_FIELDS
                            {
                                return Err(Error::Limit);
                            }
                            if (active_collections.is_empty() && value != 1)
                                || local.usages.is_empty()
                                || (7..=0x7f).contains(&value)
                                || (value == 1 && local.alternatives != 0)
                            {
                                return Err(Error::InvalidItem);
                            }
                            if value >= 0x80 {
                                // Vendor-defined collection semantics need an explicit profile.
                                return Err(Error::Unsupported);
                            }
                            let index = result.collections.len();
                            result.collections.push(Collection {
                                kind: value as u8,
                                usage: local.usages.first().copied(),
                                parent: active_collections.last().copied(),
                                designator_indices: std::mem::take(&mut local.designators.indices),
                                string_indices: std::mem::take(&mut local.strings.indices),
                            });
                            active_collections.push(index);
                        }
                        12 => {
                            if size != 0 || active_collections.pop().is_none() {
                                return Err(Error::Unbalanced);
                            }
                        }
                        _ => return Err(Error::Unsupported),
                    }
                    local = Local::default();
                }
                1 => match tag {
                    0 => global.page = u16::try_from(value).map_err(|_| Error::InvalidRange)?,
                    1 => {
                        global.logical_min = signed(data);
                        global.logical_min_set = true;
                    }
                    2 => {
                        global.logical_max_set = true;
                        global.logical_max = if global.logical_min < 0 {
                            signed(data)
                        } else {
                            i64::from(value)
                        }
                    }
                    3 => global.physical_min = Some(signed(data)),
                    4 => {
                        global.physical_max =
                            Some(if global.physical_min.is_some_and(|min| min < 0) {
                                signed(data)
                            } else {
                                i64::from(value)
                            })
                    }
                    5 => global.unit_exponent = sign_extend(value & 15, 4) as i8,
                    6 => global.unit = value,
                    7 => {
                        global.size = u8::try_from(value).map_err(|_| Error::Limit)?;
                        if global.size > 32 {
                            return Err(Error::Limit);
                        }
                    }
                    8 => {
                        if result.reports.iter().any(|report| report.id == 0) {
                            return Err(Error::MixedReportIds);
                        }
                        global.id = u8::try_from(value).map_err(|_| Error::InvalidRange)?;
                        if global.id == 0 {
                            return Err(Error::InvalidRange);
                        }
                    }
                    9 => global.count = value,
                    10 => {
                        if size != 0 || globals.len() == MAX_DEPTH {
                            return Err(Error::Limit);
                        }
                        globals.push(global.clone());
                    }
                    11 => {
                        if size != 0 {
                            return Err(Error::InvalidItem);
                        }
                        global = globals.pop().ok_or(Error::Unbalanced)?;
                    }
                    _ => return Err(Error::Unsupported),
                },
                2 => match tag {
                    0 if !local.skip_alternative => local.append(usage(data, global.page))?,
                    1 => {
                        if local
                            .min
                            .replace((usage(data, global.page), size == 4))
                            .is_some()
                        {
                            return Err(Error::InvalidRange);
                        }
                    }
                    2 => local.usage_range(usage(data, global.page), size == 4)?,
                    0 => {}
                    3..=5 => local
                        .designators
                        .item(tag - 3, value, local.skip_alternative)?,
                    7..=9 => local.strings.item(tag - 7, value, local.skip_alternative)?,
                    10 => match value {
                        1 if !local.delimiter && !local.pending_range() => {
                            local.delimiter = true;
                            local.alternatives += 1;
                            local.skip_alternative = local.alternatives > 1;
                        }
                        0 if local.delimiter && !local.pending_range() => {
                            local.delimiter = false;
                            local.skip_alternative = false;
                        }
                        _ => return Err(Error::Unbalanced),
                    },
                    _ => return Err(Error::Unsupported),
                },
                _ => return Err(Error::Unsupported),
            }
        }
        local.finish()?;
        if !active_collections.is_empty() || !globals.is_empty() {
            return Err(Error::Unbalanced);
        }
        if result.reports.is_empty() {
            return Err(Error::InvalidItem);
        }
        Ok(result)
    }
}
