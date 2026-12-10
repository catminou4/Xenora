// SPDX-License-Identifier: GPL-3.0-or-later

//! IDWriteTextAnalyzer methods from the public dwrite.h declarations.
//! The analysis source and sink are guest COM objects, invoked through the
//! resumable callback dispatcher without holding the DirectWrite lock.

use super::*;
use crate::imports::{CallbackStart, CallbackStep, CallbackTask};
use crate::memory::PROCESS_HEAP;
use xenora_render2d::text::analysis::{Script, bidi_levels, script};

const INSUFFICIENT_BUFFER: u64 = 0x8007_007a;

pub(super) fn create(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut crate::cpu::CpuState,
    m: &mut GuestMemory,
) -> u64 {
    if !matches!(d.live(a.rcx).map(|o| &o.kind), Some(ObjectKind::Factory)) {
        return E_INVALIDARG;
    }
    if !write_output(m, a.rdx, 0) {
        return E_POINTER;
    }
    match d.create(m, ObjectKind::Analyzer) {
        Ok(address) if write_output(m, a.rdx, address) => S_OK,
        Ok(_) => E_POINTER,
        Err(e) => e,
    }
}

fn read_units(m: &GuestMemory, address: u64, count: usize) -> Result<Vec<u16>, u64> {
    if count > MAX_TEXT_CHARS {
        return Err(E_INVALIDARG);
    }
    let mut bytes = vec![0; count * 2];
    if (address == 0 && count > 0) || m.read_bytes(address, &mut bytes).is_err() {
        return Err(E_POINTER);
    }
    Ok(bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect())
}

fn write_units(m: &mut GuestMemory, address: u64, data: &[u16]) -> Result<(), u64> {
    let bytes: Vec<_> = data.iter().flat_map(|u| u.to_le_bytes()).collect();
    if address == 0 || m.write_bytes(address, &bytes).is_err() {
        Err(E_POINTER)
    } else {
        Ok(())
    }
}

fn decoded(units: &[u16]) -> Vec<(char, usize, usize)> {
    let mut start = 0;
    char::decode_utf16(units.iter().copied())
        .map(|r| {
            let ch = r.unwrap_or(char::REPLACEMENT_CHARACTER);
            let len = ch.len_utf16();
            let row = (ch, start, start + len);
            start += len;
            row
        })
        .collect()
}

fn analysis_script(m: &GuestMemory, address: u64) -> Result<Script, u64> {
    let mut bytes = [0; 8];
    if address == 0 || m.read_bytes(address, &mut bytes).is_err() {
        return Err(E_POINTER);
    }
    let id = u16::from_le_bytes([bytes[0], bytes[1]]);
    if u32::from_le_bytes(bytes[4..8].try_into().map_err(|_| E_POINTER)?) != 0 {
        return Err(E_NOTIMPL);
    }
    Script::from_id(id).ok_or(E_INVALIDARG)
}

fn font(d: &DWrite, address: u64) -> Result<&Font, u64> {
    let Some(ObjectKind::FontFace { face_index }) = d.live(address).map(|o| &o.kind) else {
        return Err(E_INVALIDARG);
    };
    d.fonts
        .get(*face_index)
        .map(|entry| entry.font.as_ref())
        .ok_or(E_INVALIDARG)
}
fn argv(a: &Win64Args, m: &GuestMemory, index: usize) -> Result<u64, u64> {
    a.get(index, m).map_err(|_| E_POINTER)
}

fn glyphs(d: &DWrite, a: &Win64Args, m: &mut GuestMemory) -> Result<(), u64> {
    let len = a.r8 as u32 as usize;
    let face = font(d, a.r9)?;
    let script = analysis_script(m, argv(a, m, 6)?)?;
    if argv(a, m, 4)? != 0 || argv(a, m, 8)? != 0 || argv(a, m, 11)? != 0 {
        return Err(E_NOTIMPL);
    }
    let max = argv(a, m, 12)? as u32 as usize;
    let units = read_units(m, a.rdx, len)?;
    let mut glyphs: Vec<_> = decoded(&units)
        .into_iter()
        .map(|(ch, start, end)| (face.glyph_index(ch as u32), start, end))
        .collect();
    face.substitute(script.tag(), &mut glyphs);
    if glyphs.len() > max {
        return Err(INSUFFICIENT_BUFFER);
    }
    let mut cluster_map = vec![0u16; len];
    let mut text_props = vec![0u16; len];
    let mut glyph_props = vec![0u16; glyphs.len()];
    for (i, (glyph, start, end)) in glyphs.iter().enumerate() {
        cluster_map[*start..*end].fill(i as u16);
        // DWRITE_SHAPING_TEXT_PROPERTIES::isShapedAlone.
        text_props[*start] = u16::from(end - start == 1);
        // DWRITE_SHAPING_GLYPH_PROPERTIES::isClusterStart (bit 4).
        // A blank glyph has justification 4, otherwise character 2.
        glyph_props[i] = 0x10
            | if *glyph != 0 && *glyph == face.glyph_index(32) {
                4
            } else {
                2
            };
    }
    let indices: Vec<_> = glyphs.iter().map(|g| g.0).collect();
    write_units(m, argv(a, m, 13)?, &cluster_map)?;
    write_units(m, argv(a, m, 14)?, &text_props)?;
    write_units(m, argv(a, m, 15)?, &indices)?;
    write_units(m, argv(a, m, 16)?, &glyph_props)?;
    let actual = argv(a, m, 17)?;
    if actual == 0
        || m.write_bytes(actual, &(indices.len() as u32).to_le_bytes())
            .is_err()
    {
        return Err(E_POINTER);
    }
    Ok(())
}
fn get_glyphs(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut crate::cpu::CpuState,
    m: &mut GuestMemory,
) -> u64 {
    if !matches!(d.live(a.rcx).map(|o| &o.kind), Some(ObjectKind::Analyzer)) {
        return E_INVALIDARG;
    }
    glyphs(d, a, m).map_or_else(|e| e, |()| S_OK)
}

fn placements(d: &DWrite, a: &Win64Args, m: &mut GuestMemory) -> Result<(), u64> {
    let len = argv(a, m, 4)? as u32 as usize;
    let glyph_count = argv(a, m, 7)? as u32 as usize;
    let face = font(d, argv(a, m, 8)?)?;
    let em = f32::from_bits(argv(a, m, 9)? as u32);
    if !em.is_finite() || em <= 0.0 || em > 512.0 {
        return Err(E_INVALIDARG);
    }
    let script = analysis_script(m, argv(a, m, 12)?)?;
    if argv(a, m, 10)? != 0 || argv(a, m, 16)? != 0 {
        return Err(E_NOTIMPL);
    }
    let _text = read_units(m, a.rdx, len)?;
    let clusters = read_units(m, a.r8, len)?;
    let _text_props = read_units(m, a.r9, len)?;
    let ids = read_units(m, argv(a, m, 5)?, glyph_count)?;
    let _glyph_props = read_units(m, argv(a, m, 6)?, glyph_count)?;
    if clusters.iter().any(|&i| i as usize >= glyph_count)
        || ids.iter().any(|&i| i >= face.glyph_count())
    {
        return Err(E_INVALIDARG);
    }
    let adjustments = face.position(script.tag(), &ids);
    let scale = em / f32::from(face.metrics().units_per_em);
    let rtl = argv(a, m, 11)? != 0;
    let mut advances = Vec::with_capacity(glyph_count * 4);
    let mut offsets = Vec::with_capacity(glyph_count * 8);
    for (id, a) in ids.into_iter().zip(adjustments) {
        advances.extend_from_slice(
            &((f32::from(face.glyph_metrics(id).advance_width) + a.advance as f32) * scale)
                .to_le_bytes(),
        );
        let sign = if rtl { -1.0 } else { 1.0 };
        offsets.extend_from_slice(&(a.x as f32 * scale * sign).to_le_bytes());
        offsets.extend_from_slice(&(a.y as f32 * scale).to_le_bytes());
    }
    for (index, bytes) in [(17, advances), (18, offsets)] {
        let address = argv(a, m, index)?;
        if address == 0 || m.write_bytes(address, &bytes).is_err() {
            return Err(E_POINTER);
        }
    }
    Ok(())
}
fn get_placements(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut crate::cpu::CpuState,
    m: &mut GuestMemory,
) -> u64 {
    if !matches!(d.live(a.rcx).map(|o| &o.kind), Some(ObjectKind::Analyzer)) {
        return E_INVALIDARG;
    }
    placements(d, a, m).map_or_else(|e| e, |()| S_OK)
}

fn method(m: &GuestMemory, object: u64, slot: u64) -> Option<u64> {
    let table = m.read_u64(object).ok()?;
    let entry = m.read_u64(table.checked_add(slot * 8)?).ok()?;
    (entry != 0).then_some(entry)
}

enum Stage {
    Read,
    Direction,
    Sink,
}
struct AnalysisTask {
    source: u64,
    sink: u64,
    start: u32,
    length: usize,
    scratch: u64,
    source_text: u64,
    source_direction: u64,
    sink_method: u64,
    bidi: bool,
    stage: Stage,
    text: Vec<u16>,
    runs: Vec<(u32, u32, u16)>,
    next: usize,
    explicit_level: u64,
    stack: [u64; 1],
}

impl AnalysisTask {
    fn finish(&mut self, m: &mut GuestMemory, status: u64) -> CallbackStep {
        self.abandon(m);
        CallbackStep::Return(status)
    }
    fn text_call(&self) -> CallbackStep {
        CallbackStep::Call {
            entry: self.source_text,
            args: [
                self.source,
                u64::from(self.start) + self.text.len() as u64,
                self.scratch,
                self.scratch + 8,
            ],
        }
    }
    fn prepare_runs(&mut self, rtl: bool) {
        let rows = decoded(&self.text);
        let chars: Vec<_> = rows.iter().map(|r| r.0).collect();
        let values: Vec<_> = if self.bidi {
            bidi_levels(&chars, rtl)
                .into_iter()
                .map(u16::from)
                .collect()
        } else {
            chars.into_iter().map(|ch| script(ch) as u16).collect()
        };
        self.explicit_level = u64::from(rtl);
        for ((_, start, end), value) in rows.into_iter().zip(values) {
            let offset = self.start + start as u32;
            let n = (end - start) as u32;
            if let Some(last) = self.runs.last_mut()
                && last.2 == value
            {
                last.1 += n;
                continue;
            }
            self.runs.push((offset, n, value));
        }
        self.stage = Stage::Sink;
    }
    fn emit(&mut self, m: &mut GuestMemory) -> CallbackStep {
        let Some(&(start, len, value)) = self.runs.get(self.next) else {
            return self.finish(m, S_OK);
        };
        self.next += 1;
        let arg4 = if self.bidi {
            self.stack[0] = u64::from(value);
            self.explicit_level
        } else {
            let mut data = [0; 8];
            data[..2].copy_from_slice(&value.to_le_bytes());
            if m.write_bytes(self.scratch, &data).is_err() {
                return self.finish(m, E_POINTER);
            }
            self.scratch
        };
        CallbackStep::Call {
            entry: self.sink_method,
            args: [self.sink, u64::from(start), u64::from(len), arg4],
        }
    }
}
impl CallbackTask for AnalysisTask {
    fn stack_arguments(&self) -> &[u64] {
        if self.bidi && matches!(self.stage, Stage::Sink) {
            &self.stack
        } else {
            &[]
        }
    }
    fn abandon(&mut self, m: &mut GuestMemory) {
        if self.scratch != 0 {
            m.release_heap_allocation(PROCESS_HEAP, self.scratch);
            self.scratch = 0;
        }
    }
    fn resume(
        &mut self,
        result: u64,
        _: u64,
        m: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        if !matches!(self.stage, Stage::Direction) && result as u32 & 0x8000_0000 != 0 {
            return Ok(self.finish(m, result));
        }
        let next = match self.stage {
            Stage::Read => {
                let Some((ptr, count)) = m
                    .read_u64(self.scratch)
                    .ok()
                    .zip(m.read_u32(self.scratch + 8).ok())
                else {
                    return Ok(self.finish(m, E_POINTER));
                };
                let count = (count as usize).min(self.length - self.text.len());
                if ptr == 0 || count == 0 {
                    return Ok(self.finish(m, E_INVALIDARG));
                }
                let units = match read_units(m, ptr, count) {
                    Ok(u) => u,
                    Err(e) => return Ok(self.finish(m, e)),
                };
                self.text.extend(units);
                if self.text.len() < self.length {
                    if m.write_bytes(self.scratch, &[0; 16]).is_err() {
                        return Ok(self.finish(m, E_POINTER));
                    }
                    self.text_call()
                } else if self.bidi {
                    self.stage = Stage::Direction;
                    CallbackStep::Call {
                        entry: self.source_direction,
                        args: [self.source, 0, 0, 0],
                    }
                } else {
                    self.prepare_runs(false);
                    self.emit(m)
                }
            }
            Stage::Direction => {
                if result as u32 > 1 {
                    return Ok(self.finish(m, E_INVALIDARG));
                }
                self.prepare_runs(result as u32 == 1);
                self.emit(m)
            }
            Stage::Sink => self.emit(m),
        };
        Ok(next)
    }
}
fn analyze(
    state: &Arc<ServicesState>,
    a: &Win64Args,
    m: &mut GuestMemory,
    bidi: bool,
) -> Result<CallbackStart, ExitReason> {
    if !matches!(
        state
            .dwrite
            .lock()
            .expect("DirectWrite state")
            .live(a.rcx)
            .map(|o| &o.kind),
        Some(ObjectKind::Analyzer)
    ) {
        return Ok(CallbackStart::Return(E_INVALIDARG));
    }
    let start = a.r8 as u32;
    let length = a.r9 as u32;
    if length as usize > MAX_TEXT_CHARS || start.checked_add(length).is_none() {
        return Ok(CallbackStart::Return(E_INVALIDARG));
    }
    if length == 0 {
        return Ok(CallbackStart::Return(S_OK));
    }
    let Ok(sink) = argv(a, m, 4) else {
        return Ok(CallbackStart::Return(E_POINTER));
    };
    let Some(getter) = method(m, a.rdx, 3) else {
        return Ok(CallbackStart::Return(E_POINTER));
    };
    let Some(setter) = method(m, sink, if bidi { 5 } else { 3 }) else {
        return Ok(CallbackStart::Return(E_POINTER));
    };
    let direction = if bidi {
        let Some(entry) = method(m, a.rdx, 5) else {
            return Ok(CallbackStart::Return(E_POINTER));
        };
        entry
    } else {
        0
    };
    let Ok(scratch) = m.map_heap_allocation(PROCESS_HEAP, 16) else {
        return Ok(CallbackStart::Return(E_OUTOFMEMORY));
    };
    if m.write_bytes(scratch, &[0; 16]).is_err() {
        m.release_heap_allocation(PROCESS_HEAP, scratch);
        return Ok(CallbackStart::Return(E_POINTER));
    }
    let task = AnalysisTask {
        source: a.rdx,
        sink,
        start,
        length: length as usize,
        scratch,
        source_text: getter,
        source_direction: direction,
        sink_method: setter,
        bidi,
        stage: Stage::Read,
        text: Vec::new(),
        runs: Vec::new(),
        next: 0,
        explicit_level: 0,
        stack: [0],
    };
    let args = [a.rdx, u64::from(start), scratch, scratch + 8];
    Ok(CallbackStart::Call {
        task: Box::new(task),
        entry: getter,
        args,
    })
}

pub(super) fn register(
    registry: &mut ImportRegistry,
    state: &Arc<ServicesState>,
    common: &[u64],
) -> Vec<u64> {
    let mut table = common.to_vec();
    for (name, bidi) in [
        ("Analyzer_AnalyzeScript", false),
        ("Analyzer_AnalyzeBidi", true),
    ] {
        let state = Arc::clone(state);
        registry.register_callback_task(
            INTERNAL,
            name,
            ServiceStatus::Partial,
            move |a, _, m, _| analyze(&state, a, m, bidi),
        );
        let index = registry
            .service_index(INTERNAL, name)
            .expect("registered analyzer");
        table.push(registry.dynamic_trampolines().expose(index));
    }
    for (name, method) in [
        ("Analyzer_AnalyzeNumberSubstitution", unsupported as Method),
        ("Analyzer_AnalyzeLineBreakpoints", unsupported),
        ("Analyzer_GetGlyphs", get_glyphs),
        ("Analyzer_GetGlyphPlacements", get_placements),
        ("Analyzer_GetGdiCompatibleGlyphPlacements", unsupported),
    ] {
        table.push(expose(registry, name, state, method));
    }
    table
}
