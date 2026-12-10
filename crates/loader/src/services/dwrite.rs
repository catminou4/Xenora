// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded synthetic Windows DirectWrite object model over the clean-room
//! `xenora-render2d` OpenType parser and layout engine. Interface
//! identifiers, vtable order and structure layouts follow the public
//! Microsoft Learn documentation of `dwrite.h`.
//!
//! Scope: fonts enter the session either registered host-side (the system
//! font collection) or read strictly inside the synthetic VFS through
//! `CreateFontFileReference`-equivalent memory loading. Typography and GDI interop are unsupported. The text analyzer supports bounded script,
//! bidirectional analysis and OpenType substitution and placement. Session
//! fonts are searched in registration order for missing glyphs.

use super::ServicesState;
use super::files::{self, GuestFileError};
use crate::cpu::ExitReason;
use crate::imports::{ImportRegistry, ServiceStatus, Win64Args};
use crate::memory::GuestMemory;
use std::collections::BTreeMap;
use std::sync::Arc;
use xenora_render2d::text::{ParagraphAlignment, TextAlignment, TextLayout};
use xenora_render2d::ttf::Font;
mod analyzer;

const INTERNAL: &str = "xenora_dwrite_internal.dll";
const MAX_OBJECTS: usize = 1024;
const MAX_TEXT_CHARS: usize = 16384;
const MAX_FAMILY_NAME: usize = 260;

const S_OK: u64 = 0;
const E_NOTIMPL: u64 = 0x8000_4001;
const E_NOINTERFACE: u64 = 0x8000_4002;
const E_POINTER: u64 = 0x8000_4003;
const E_INVALIDARG: u64 = 0x8007_0057;
const E_OUTOFMEMORY: u64 = 0x8007_000e;
const E_FAIL: u64 = 0x8000_4005;
const DWRITE_E_FILEFORMAT: u64 = 0x8898_5000;
const DWRITE_E_FILENOTFOUND: u64 = 0x8898_5003;

const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> [u8; 16] {
    let a = a.to_le_bytes();
    let b = b.to_le_bytes();
    let c = c.to_le_bytes();
    [
        a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6],
        d[7],
    ]
}

const IID_UNKNOWN: [u8; 16] = guid(0, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_FACTORY: [u8; 16] = guid(
    0xb859ee5a,
    0xd838,
    0x4b5b,
    [0xa2, 0xe8, 0x1a, 0xdc, 0x7d, 0x93, 0xdb, 0x48],
);
const IID_FONT_COLLECTION: [u8; 16] = guid(
    0xa84cee02,
    0x3eea,
    0x4eee,
    [0xa8, 0x27, 0x87, 0xc1, 0xa0, 0x2a, 0x0f, 0xcc],
);
const IID_FONT_FAMILY: [u8; 16] = guid(
    0xda20d8ef,
    0x812a,
    0x4c43,
    [0x98, 0x02, 0x62, 0xec, 0x4a, 0xbd, 0x7a, 0xdd],
);
const IID_FONT: [u8; 16] = guid(
    0xacd16696,
    0x8c14,
    0x4f5d,
    [0x87, 0x7e, 0xfe, 0x3f, 0xc1, 0xd3, 0x27, 0x37],
);
const IID_FONT_FACE: [u8; 16] = guid(
    0x5f49804d,
    0x7024,
    0x4d43,
    [0xbf, 0xa9, 0xd2, 0x59, 0x84, 0xf5, 0x38, 0x49],
);
const IID_TEXT_FORMAT: [u8; 16] = guid(
    0x9c906818,
    0x31d7,
    0x4fd3,
    [0xa1, 0x51, 0x7c, 0x5e, 0x22, 0x5d, 0xb5, 0x5a],
);
const IID_ANALYZER: [u8; 16] = guid(
    0xb7e6163e,
    0x7f46,
    0x43b4,
    [0x84, 0xb3, 0xe4, 0xe6, 0x24, 0x9c, 0x36, 0x5d],
);
const IID_TEXT_LAYOUT: [u8; 16] = guid(
    0x53737037,
    0x6d14,
    0x410b,
    [0x9b, 0xfe, 0x0b, 0x18, 0x2b, 0xb7, 0x09, 0x61],
);

/// One font face known to the session, one per registered file.
pub struct SessionFont {
    pub font: Arc<Font>,
    pub family: String,
}

struct FormatData {
    family: String,
    size: f32,
    text_alignment: u32,
    paragraph_alignment: u32,
    word_wrapping: u32,
    reading_direction: u32,
    face_index: usize,
}

enum ObjectKind {
    Factory,
    Analyzer,
    FontCollection,
    FontFamily {
        family_index: usize,
    },
    Font {
        family_index: usize,
    },
    FontFace {
        face_index: usize,
    },
    TextFormat(FormatData),
    TextLayout {
        text: Vec<u16>,
        format: FormatData,
        max_width: f32,
        max_height: f32,
    },
}

struct Object {
    kind: ObjectKind,
    refs: u32,
}

#[derive(Default)]
struct Vtables {
    factory: Vec<u64>,
    analyzer: Vec<u64>,
    collection: Vec<u64>,
    family: Vec<u64>,
    font: Vec<u64>,
    face: Vec<u64>,
    format: Vec<u64>,
    layout: Vec<u64>,
}

#[derive(Default)]
pub struct DWrite {
    objects: BTreeMap<u64, Object>,
    vtables: Vtables,
    fonts: Vec<SessionFont>,
    heap: Option<u64>,
}

/// Host-side registration of a session font exposed through the system
/// font collection. Invalid data is rejected with an error string rather
/// than entering the collection.
pub fn register_session_font(state: &Arc<ServicesState>, bytes: &[u8]) -> Result<(), String> {
    let font = Font::parse(bytes).map_err(|e| format!("session font rejected: {e}"))?;
    let family = font.family_name().to_string();
    let mut d = state.dwrite.lock().expect("DirectWrite state");
    if d.fonts.len() >= 64 {
        return Err("session font bound reached".into());
    }
    d.fonts.push(SessionFont {
        font: Arc::new(font),
        family,
    });
    Ok(())
}

impl DWrite {
    fn create(&mut self, memory: &mut GuestMemory, kind: ObjectKind) -> Result<u64, u64> {
        if self.objects.len() >= MAX_OBJECTS {
            return Err(E_OUTOFMEMORY);
        }
        let vtable = self.vtable_for(&kind).clone();
        if vtable.is_empty() {
            return Err(E_NOTIMPL);
        }
        let heap = match self.heap {
            Some(heap) if memory.has_heap(heap) => heap,
            Some(_) => return Err(E_OUTOFMEMORY),
            None => {
                let heap = memory.create_private_heap(0).ok_or(E_OUTOFMEMORY)?;
                self.heap = Some(heap);
                heap
            }
        };
        let size = 8 + vtable.len() * 8;
        let address = memory
            .map_heap_allocation(heap, size)
            .map_err(|_| E_OUTOFMEMORY)?;
        if self.objects.contains_key(&address) {
            return Err(E_OUTOFMEMORY);
        }
        let mut bytes = Vec::with_capacity(size);
        bytes.extend_from_slice(&(address + 8).to_le_bytes());
        for entry in &vtable {
            bytes.extend_from_slice(&entry.to_le_bytes());
        }
        memory
            .write_bytes(address, &bytes)
            .map_err(|_| E_OUTOFMEMORY)?;
        self.objects.insert(address, Object { kind, refs: 1 });
        Ok(address)
    }

    fn live(&self, address: u64) -> Option<&Object> {
        self.objects.get(&address)
    }

    fn live_mut(&mut self, address: u64) -> Option<&mut Object> {
        self.objects.get_mut(&address)
    }

    fn vtable_for(&self, kind: &ObjectKind) -> &Vec<u64> {
        match kind {
            ObjectKind::Factory => &self.vtables.factory,
            ObjectKind::Analyzer => &self.vtables.analyzer,
            ObjectKind::FontCollection => &self.vtables.collection,
            ObjectKind::FontFamily { .. } => &self.vtables.family,
            ObjectKind::Font { .. } => &self.vtables.font,
            ObjectKind::FontFace { .. } => &self.vtables.face,
            ObjectKind::TextFormat(_) => &self.vtables.format,
            ObjectKind::TextLayout { .. } => &self.vtables.layout,
        }
    }
}

fn read_guid(memory: &GuestMemory, address: u64) -> Option<[u8; 16]> {
    let mut bytes = [0u8; 16];
    if address == 0 || memory.read_bytes(address, &mut bytes).is_err() {
        return None;
    }
    Some(bytes)
}

fn write_output(memory: &mut GuestMemory, address: u64, value: u64) -> bool {
    address != 0 && memory.write_bytes(address, &value.to_le_bytes()).is_ok()
}

type Method = fn(
    &mut DWrite,
    &Arc<ServicesState>,
    &Win64Args,
    &mut crate::cpu::CpuState,
    &mut GuestMemory,
) -> u64;

fn expose(
    registry: &mut ImportRegistry,
    name: &str,
    state: &Arc<ServicesState>,
    method: Method,
) -> u64 {
    let shared = Arc::clone(state);
    registry.register_with_status(
        INTERNAL,
        name,
        ServiceStatus::Partial,
        move |args: &Win64Args, cpu: &mut crate::cpu::CpuState, memory: &mut GuestMemory| {
            let mut d = shared.dwrite.lock().expect("DirectWrite state");
            Ok::<u64, ExitReason>(method(&mut d, &shared, args, cpu, memory))
        },
    );
    let index = registry
        .service_index(INTERNAL, name)
        .expect("registered DirectWrite method");
    registry.dynamic_trampolines().expose(index)
}

fn unsupported(
    _: &mut DWrite,
    _: &Arc<ServicesState>,
    _: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    E_NOTIMPL
}

fn query_interface(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let Some(iid) = read_guid(memory, args.rdx) else {
        return E_POINTER;
    };
    if !write_output(memory, args.r8, 0) {
        return E_POINTER;
    }
    let Some(object) = d.live(args.rcx) else {
        return E_POINTER;
    };
    let supported = match &object.kind {
        ObjectKind::Factory => matches!(iid, IID_UNKNOWN | IID_FACTORY),
        ObjectKind::Analyzer => matches!(iid, IID_UNKNOWN | IID_ANALYZER),
        ObjectKind::FontCollection => matches!(iid, IID_UNKNOWN | IID_FONT_COLLECTION),
        ObjectKind::FontFamily { .. } => matches!(iid, IID_UNKNOWN | IID_FONT_FAMILY),
        ObjectKind::Font { .. } => matches!(iid, IID_UNKNOWN | IID_FONT),
        ObjectKind::FontFace { .. } => matches!(iid, IID_UNKNOWN | IID_FONT_FACE),
        ObjectKind::TextFormat(_) => matches!(iid, IID_UNKNOWN | IID_TEXT_FORMAT),
        ObjectKind::TextLayout { .. } => {
            matches!(iid, IID_UNKNOWN | IID_TEXT_LAYOUT | IID_TEXT_FORMAT)
        }
    };
    if !supported {
        return E_NOINTERFACE;
    }
    if let Some(object) = d.live_mut(args.rcx) {
        object.refs = object.refs.saturating_add(1);
    }
    if !write_output(memory, args.r8, args.rcx) {
        return E_POINTER;
    }
    S_OK
}

fn add_ref(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    match d.live_mut(args.rcx) {
        Some(object) => {
            object.refs = object.refs.saturating_add(1);
            u64::from(object.refs)
        }
        None => 0,
    }
}

fn release(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let Some(object) = d.live_mut(args.rcx) else {
        return 0;
    };
    object.refs = object.refs.saturating_sub(1);
    let refs = object.refs;
    if refs == 0 {
        d.objects.remove(&args.rcx);
        // Zero the object vtable pointer so use-after-release is visible.
        let _ = memory.write_bytes(args.rcx, &0u64.to_le_bytes());
    }
    u64::from(refs)
}

fn read_utf16(memory: &GuestMemory, address: u64, max_chars: usize) -> Option<Vec<u16>> {
    if address == 0 {
        return None;
    }
    let mut out = Vec::new();
    for i in 0..max_chars {
        let mut bytes = [0u8; 2];
        if memory
            .read_bytes(address + i as u64 * 2, &mut bytes)
            .is_err()
        {
            return None;
        }
        let unit = u16::from_le_bytes(bytes);
        if unit == 0 {
            return Some(out);
        }
        out.push(unit);
    }
    None
}

fn utf16_string(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

fn stack_arg(args: &Win64Args, memory: &GuestMemory, index: u64) -> Option<u64> {
    args.get(index as usize, memory).ok()
}

// ---------------------------------------------------------------- factory

fn create_factory_export(d: &mut DWrite, args: &Win64Args, memory: &mut GuestMemory) -> u64 {
    let factory_type = args.rcx as u32;
    if factory_type > 1 {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(memory, args.rdx) else {
        return E_POINTER;
    };
    if !write_output(memory, args.r8, 0) {
        return E_POINTER;
    }
    if iid != IID_FACTORY && iid != IID_UNKNOWN {
        return E_NOINTERFACE;
    }
    match d.create(memory, ObjectKind::Factory) {
        Ok(address) => {
            if write_output(memory, args.r8, address) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(error) => error,
    }
}

fn get_system_font_collection(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    if !matches!(d.live(args.rcx).map(|o| &o.kind), Some(ObjectKind::Factory)) {
        return E_INVALIDARG;
    }
    // args.rdx = out collection, args.r8 = checkForUpdates (unused)
    if !write_output(memory, args.rdx, 0) {
        return E_POINTER;
    }
    match d.create(memory, ObjectKind::FontCollection) {
        Ok(address) => {
            if write_output(memory, args.rdx, address) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(error) => error,
    }
}

fn create_font_file_reference(
    d: &mut DWrite,
    state: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    if !matches!(d.live(args.rcx).map(|o| &o.kind), Some(ObjectKind::Factory)) {
        return E_INVALIDARG;
    }
    if !write_output(memory, args.r9, 0) {
        return E_POINTER;
    }
    // Read strictly inside the synthetic VFS; path traversal and non-VFS
    // schemes are refused by the shared guest path grammar itself.
    let (_key, bytes) = match files::read_guest_file(state, memory, args.rdx) {
        Ok(pair) => pair,
        Err(GuestFileError::NotFound) => return DWRITE_E_FILENOTFOUND,
        Err(GuestFileError::InvalidPath) => return E_INVALIDARG,
        Err(GuestFileError::Memory(_)) => return E_POINTER,
    };
    if bytes.len() > 16 << 20 {
        return DWRITE_E_FILEFORMAT;
    }
    let font = match Font::parse(&bytes) {
        Ok(font) => font,
        Err(_) => return DWRITE_E_FILEFORMAT,
    };
    if d.fonts.len() >= 64 {
        return E_OUTOFMEMORY;
    }
    let family = font.family_name().to_string();
    d.fonts.push(SessionFont {
        font: Arc::new(font),
        family,
    });
    // The file reference object is modeled as a font face on the freshly
    // loaded face index, which is the only use the public flow makes of
    // it before CreateFontFace.
    let face_index = d.fonts.len() - 1;
    match d.create(memory, ObjectKind::FontFace { face_index }) {
        Ok(address) => {
            if write_output(memory, args.r9, address) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(error) => error,
    }
}

fn create_font_face(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    if !matches!(d.live(args.rcx).map(|o| &o.kind), Some(ObjectKind::Factory)) {
        return E_INVALIDARG;
    }
    // (factory, faceType, numberOfFiles, fontFiles[], faceIndex, fontFaceSimulationFlags, out)
    let file_count = args.r8 as usize;
    let face_index_arg = stack_arg(args, memory, 5).unwrap_or(0) as u32;
    if file_count == 0 || face_index_arg != 0 {
        return E_INVALIDARG;
    }
    let Some(output) = stack_arg(args, memory, 6) else {
        return E_POINTER;
    };
    if !write_output(memory, output, 0) {
        return E_POINTER;
    }
    let files_ptr = args.r9;
    let mut bytes = [0u8; 8];
    if files_ptr == 0 || memory.read_bytes(files_ptr, &mut bytes).is_err() {
        return E_POINTER;
    }
    let first_file = u64::from_le_bytes(bytes);
    let face_index = match d.live(first_file).map(|o| &o.kind) {
        Some(ObjectKind::FontFace { face_index }) => *face_index,
        _ => return E_INVALIDARG,
    };
    match d.create(memory, ObjectKind::FontFace { face_index }) {
        Ok(address) => {
            if write_output(memory, output, address) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(error) => error,
    }
}

fn create_text_format(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    if !matches!(d.live(args.rcx).map(|o| &o.kind), Some(ObjectKind::Factory)) {
        return E_INVALIDARG;
    }
    let Some(family) = read_utf16(memory, args.rdx, MAX_FAMILY_NAME).map(|u| utf16_string(&u))
    else {
        return E_POINTER;
    };
    let size = f32::from_bits(stack_arg(args, memory, 6).unwrap_or(0) as u32);
    if !(size > 0.0 && size.is_finite() && size <= 512.0) {
        return E_INVALIDARG;
    }
    let Some(output) = stack_arg(args, memory, 8) else {
        return E_POINTER;
    };
    if !write_output(memory, output, 0) {
        return E_POINTER;
    }
    // Resolve the family against the session fonts.
    let face_index = d
        .fonts
        .iter()
        .position(|entry| entry.family.eq_ignore_ascii_case(&family))
        .unwrap_or(0);
    if d.fonts.is_empty() {
        return E_FAIL;
    }
    let format = FormatData {
        family,
        size,
        text_alignment: 0,
        paragraph_alignment: 0,
        word_wrapping: 0,
        reading_direction: 0,
        face_index,
    };
    match d.create(memory, ObjectKind::TextFormat(format)) {
        Ok(address) => {
            if write_output(memory, output, address) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(error) => error,
    }
}

fn create_text_layout(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    if !matches!(d.live(args.rcx).map(|o| &o.kind), Some(ObjectKind::Factory)) {
        return E_INVALIDARG;
    }
    let length = args.r8 as usize;
    if length == 0 || length > MAX_TEXT_CHARS {
        return E_INVALIDARG;
    }
    let Some(text) = (|| {
        let mut units = Vec::with_capacity(length);
        for i in 0..length {
            let mut bytes = [0u8; 2];
            if memory
                .read_bytes(args.rdx + i as u64 * 2, &mut bytes)
                .is_err()
            {
                return None;
            }
            units.push(u16::from_le_bytes(bytes));
        }
        Some(units)
    })() else {
        return E_POINTER;
    };
    let format = match d.live(args.r9).map(|o| &o.kind) {
        Some(ObjectKind::TextFormat(format)) => FormatData {
            family: format.family.clone(),
            size: format.size,
            text_alignment: format.text_alignment,
            paragraph_alignment: format.paragraph_alignment,
            word_wrapping: format.word_wrapping,
            reading_direction: format.reading_direction,
            face_index: format.face_index,
        },
        Some(ObjectKind::TextLayout { format, .. }) => FormatData {
            family: format.family.clone(),
            size: format.size,
            text_alignment: format.text_alignment,
            paragraph_alignment: format.paragraph_alignment,
            word_wrapping: format.word_wrapping,
            reading_direction: format.reading_direction,
            face_index: format.face_index,
        },
        _ => return E_INVALIDARG,
    };
    let max_width = f32::from_bits(stack_arg(args, memory, 4).unwrap_or(0) as u32);
    let max_height = f32::from_bits(stack_arg(args, memory, 5).unwrap_or(0) as u32);
    let Some(output) = stack_arg(args, memory, 6) else {
        return E_POINTER;
    };
    if !write_output(memory, output, 0) {
        return E_POINTER;
    }
    if !(max_width > 0.0 && max_height > 0.0 && max_width.is_finite() && max_height.is_finite()) {
        return E_INVALIDARG;
    }
    match d.create(
        memory,
        ObjectKind::TextLayout {
            text,
            format,
            max_width,
            max_height,
        },
    ) {
        Ok(address) => {
            if write_output(memory, output, address) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(error) => error,
    }
}

// ------------------------------------------------------------- collection

fn family_count(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    if !matches!(
        d.live(args.rcx).map(|o| &o.kind),
        Some(ObjectKind::FontCollection)
    ) {
        return 0;
    }
    // One family per distinct session family name.
    let mut families: Vec<&str> = Vec::new();
    for entry in &d.fonts {
        if !families.contains(&entry.family.as_str()) {
            families.push(entry.family.as_str());
        }
    }
    families.len() as u64
}

fn get_font_family(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    // Works both on the collection (GetFontFamily) and on a family for
    // the IDWriteFontList GetFont navigation.
    let index = args.rdx as usize;
    if !write_output(memory, args.r8, 0) {
        return E_POINTER;
    }
    let mut families: Vec<String> = Vec::new();
    for entry in &d.fonts {
        if !families.contains(&entry.family) {
            families.push(entry.family.clone());
        }
    }
    if index >= families.len() {
        return E_INVALIDARG;
    }
    match d.create(
        memory,
        ObjectKind::FontFamily {
            family_index: index,
        },
    ) {
        Ok(address) => {
            if write_output(memory, args.r8, address) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(error) => error,
    }
}

fn find_family_name(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    if !matches!(
        d.live(args.rcx).map(|o| &o.kind),
        Some(ObjectKind::FontCollection)
    ) {
        return E_INVALIDARG;
    }
    let Some(name) = read_utf16(memory, args.rdx, MAX_FAMILY_NAME).map(|u| utf16_string(&u)) else {
        return E_POINTER;
    };
    let mut families: Vec<&str> = Vec::new();
    for entry in &d.fonts {
        if !families.contains(&entry.family.as_str()) {
            families.push(entry.family.as_str());
        }
    }
    let position = families.iter().position(|f| f.eq_ignore_ascii_case(&name));
    let mut index_bytes = [0u8; 4];
    if memory.read_bytes(args.r8, &mut index_bytes).is_err() {
        return E_POINTER;
    }
    let mut found = 0u32;
    let index = match position {
        Some(i) => {
            found = 1;
            i as u32
        }
        None => u32::MAX,
    };
    if memory.write_bytes(args.r8, &index.to_le_bytes()).is_err() {
        return E_POINTER;
    }
    let Some(found_out) = stack_arg(args, memory, 4) else {
        return E_POINTER;
    };
    if memory.write_bytes(found_out, &found.to_le_bytes()).is_err() {
        return E_POINTER;
    }
    S_OK
}

// ------------------------------------------------------------------- font

fn create_font_face_method(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    // IDWriteFont::CreateFontFace(out) — the font objects are single-face
    // in this object model, so the face index is the family index.
    let family_index = match d.live(args.rcx).map(|o| &o.kind) {
        Some(ObjectKind::Font { family_index }) => *family_index,
        Some(ObjectKind::FontFamily { family_index }) => *family_index,
        _ => return E_INVALIDARG,
    };
    if !write_output(memory, args.rdx, 0) {
        return E_POINTER;
    }
    match d.create(
        memory,
        ObjectKind::FontFace {
            face_index: family_index,
        },
    ) {
        Ok(address) => {
            if write_output(memory, args.rdx, address) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(error) => error,
    }
}

fn get_font(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let family_index = match d.live(args.rcx).map(|o| &o.kind) {
        Some(ObjectKind::FontFamily { family_index }) => *family_index,
        _ => return E_INVALIDARG,
    };
    if args.rdx != 0 {
        return E_INVALIDARG; // single font per family in this object model
    }
    if !write_output(memory, args.r8, 0) {
        return E_POINTER;
    }
    match d.create(memory, ObjectKind::Font { family_index }) {
        Ok(address) => {
            if write_output(memory, args.r8, address) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(error) => error,
    }
}

fn get_font_count(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    match d.live(args.rcx).map(|o| &o.kind) {
        Some(ObjectKind::FontFamily { .. }) => 1, // one face per family
        _ => 0,
    }
}

// --------------------------------------------------------------- font face

fn write_font_metrics(memory: &mut GuestMemory, address: u64, font: &Font) -> bool {
    let m = font.metrics();
    let mut bytes = [0u8; 20];
    let mut put = |at: usize, v: u16| bytes[at..at + 2].copy_from_slice(&v.to_le_bytes());
    put(0, m.units_per_em);
    put(2, m.ascent.max(0) as u16);
    put(4, (-m.descent.min(0)) as u16);
    put(6, m.line_gap as u16);
    put(8, (m.ascent.max(0) as u16) * 7 / 10); // capHeight estimate
    put(10, (m.ascent.max(0) as u16) / 2); // xHeight estimate
    put(12, (-(m.ascent as i32) / 10) as i16 as u16);
    put(14, m.units_per_em / 20);
    put(16, (-(m.ascent as i32) / 2) as i16 as u16);
    put(18, m.units_per_em / 20);
    address != 0 && memory.write_bytes(address, &bytes).is_ok()
}

fn face_metrics(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    // GetMetrics(out) — void in the public ABI.
    let face_index = match d.live(args.rcx).map(|o| &o.kind) {
        Some(ObjectKind::FontFace { face_index }) => *face_index,
        _ => return 0,
    };
    let Some(entry) = d.fonts.get(face_index) else {
        return 0;
    };
    write_font_metrics(memory, args.rdx, &entry.font);
    0
}

fn face_glyph_count(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    match d.live(args.rcx).map(|o| &o.kind) {
        Some(ObjectKind::FontFace { face_index }) => d
            .fonts
            .get(*face_index)
            .map(|e| u64::from(e.font.glyph_count()))
            .unwrap_or(0),
        _ => 0,
    }
}

fn face_glyph_indices(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let face_index = match d.live(args.rcx).map(|o| &o.kind) {
        Some(ObjectKind::FontFace { face_index }) => *face_index,
        _ => return E_INVALIDARG,
    };
    // (face, codepoints, count, outIndices)
    let count = args.r8 as usize;
    if count == 0 || count > 4096 {
        return E_INVALIDARG;
    }
    let Some(entry) = d.fonts.get(face_index) else {
        return E_INVALIDARG;
    };
    for i in 0..count {
        let mut cp_bytes = [0u8; 4];
        if memory
            .read_bytes(args.rdx + i as u64 * 4, &mut cp_bytes)
            .is_err()
        {
            return E_POINTER;
        }
        let cp = u32::from_le_bytes(cp_bytes);
        let glyph = entry.font.glyph_index(cp);
        if memory
            .write_bytes(args.r9 + i as u64 * 2, &glyph.to_le_bytes())
            .is_err()
        {
            return E_POINTER;
        }
    }
    S_OK
}

fn face_design_glyph_metrics(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    // (face, glyphIndices, count, outMetrics, isSideways)
    let face_index = match d.live(args.rcx).map(|o| &o.kind) {
        Some(ObjectKind::FontFace { face_index }) => *face_index,
        _ => return E_INVALIDARG,
    };
    let count = args.r8 as usize;
    if count == 0 || count > 4096 {
        return E_INVALIDARG;
    }
    let Some(entry) = d.fonts.get(face_index) else {
        return E_INVALIDARG;
    };
    for i in 0..count {
        let mut id_bytes = [0u8; 2];
        if memory
            .read_bytes(args.rdx + i as u64 * 2, &mut id_bytes)
            .is_err()
        {
            return E_POINTER;
        }
        let glyph = u16::from_le_bytes(id_bytes);
        let gm = entry.font.glyph_metrics(glyph);
        // DWRITE_GLYPH_METRICS: lsb i32, advanceWidth u32, rsb i32,
        // tsb i32, advanceHeight u32, bsb i32, verticalOriginY i32.
        let mut out = [0u8; 28];
        out[0..4].copy_from_slice(&(gm.left_side_bearing as i32).to_le_bytes());
        out[4..8].copy_from_slice(&(gm.advance_width as u32).to_le_bytes());
        out[8..12].copy_from_slice(&0i32.to_le_bytes());
        out[12..16].copy_from_slice(&0i32.to_le_bytes());
        out[16..20].copy_from_slice(&(entry.font.metrics().ascent.max(0) as u32).to_le_bytes());
        out[20..24].copy_from_slice(&0i32.to_le_bytes());
        out[24..28].copy_from_slice(&0i32.to_le_bytes());
        if memory.write_bytes(args.r9 + i as u64 * 28, &out).is_err() {
            return E_POINTER;
        }
    }
    S_OK
}

fn face_get_type(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    match d.live(args.rcx).map(|o| &o.kind) {
        Some(ObjectKind::FontFace { .. }) => 1, // DWRITE_FONT_FACE_TYPE_TRUETYPE
        _ => 0,
    }
}

// ------------------------------------------------------------ text format

fn format_field_u32(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
    select: fn(&FormatData) -> u32,
) -> u64 {
    match d.live(args.rcx).map(|o| &o.kind) {
        Some(ObjectKind::TextFormat(format)) => select(format) as u64,
        Some(ObjectKind::TextLayout { format, .. }) => select(format) as u64,
        _ => 0,
    }
}

fn format_text_alignment(
    d: &mut DWrite,
    s: &Arc<ServicesState>,
    a: &Win64Args,
    c: &mut crate::cpu::CpuState,
    m: &mut GuestMemory,
) -> u64 {
    format_field_u32(d, s, a, c, m, |f| f.text_alignment)
}

fn format_paragraph_alignment(
    d: &mut DWrite,
    s: &Arc<ServicesState>,
    a: &Win64Args,
    c: &mut crate::cpu::CpuState,
    m: &mut GuestMemory,
) -> u64 {
    format_field_u32(d, s, a, c, m, |f| f.paragraph_alignment)
}

fn format_word_wrapping(
    d: &mut DWrite,
    s: &Arc<ServicesState>,
    a: &Win64Args,
    c: &mut crate::cpu::CpuState,
    m: &mut GuestMemory,
) -> u64 {
    format_field_u32(d, s, a, c, m, |f| f.word_wrapping)
}

fn format_reading_direction(
    d: &mut DWrite,
    s: &Arc<ServicesState>,
    a: &Win64Args,
    c: &mut crate::cpu::CpuState,
    m: &mut GuestMemory,
) -> u64 {
    format_field_u32(d, s, a, c, m, |f| f.reading_direction)
}

fn set_reading_direction(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    let value = args.rdx as u32;
    if value > 1 {
        return E_INVALIDARG;
    }
    match d.live_mut(args.rcx).map(|o| &mut o.kind) {
        Some(ObjectKind::TextFormat(format) | ObjectKind::TextLayout { format, .. }) => {
            format.reading_direction = value;
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

fn format_font_size_bits(
    d: &mut DWrite,
    s: &Arc<ServicesState>,
    a: &Win64Args,
    c: &mut crate::cpu::CpuState,
    m: &mut GuestMemory,
) -> u64 {
    format_field_u32(d, s, a, c, m, |f| f.size.to_bits())
}

fn set_text_alignment(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    let value = args.rdx as u32;
    if value > 2 {
        return E_INVALIDARG; // justified is out of scope
    }
    match d.live_mut(args.rcx).map(|o| &mut o.kind) {
        Some(ObjectKind::TextFormat(format)) => {
            format.text_alignment = value;
            S_OK
        }
        Some(ObjectKind::TextLayout { format, .. }) => {
            format.text_alignment = value;
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

fn set_paragraph_alignment(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    let value = args.rdx as u32;
    if value > 2 {
        return E_INVALIDARG;
    }
    match d.live_mut(args.rcx).map(|o| &mut o.kind) {
        Some(ObjectKind::TextFormat(format)) => {
            format.paragraph_alignment = value;
            S_OK
        }
        Some(ObjectKind::TextLayout { format, .. }) => {
            format.paragraph_alignment = value;
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

fn set_word_wrapping(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    let value = args.rdx as u32;
    if value > 1 {
        return E_INVALIDARG; // only wrap / no-wrap in scope
    }
    match d.live_mut(args.rcx).map(|o| &mut o.kind) {
        Some(ObjectKind::TextFormat(format)) => {
            format.word_wrapping = value;
            S_OK
        }
        Some(ObjectKind::TextLayout { format, .. }) => {
            format.word_wrapping = value;
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

// ------------------------------------------------------------ text layout

/// Build the engine layout for a layout object. Returns None for foreign
/// objects or missing fonts; everything is computed on demand, keeping
/// the object state minimal and deterministic.
fn engine_layout<'a>(
    fonts: &'a [SessionFont],
    text: &[u16],
    format: &FormatData,
    max_width: f32,
    max_height: f32,
) -> Option<TextLayout<'a>> {
    let string = utf16_string(text);
    if string.len() > MAX_TEXT_CHARS {
        return None;
    }
    let mut layout = TextLayout::new(
        &fonts.get(format.face_index)?.font,
        &string,
        f64::from(format.size),
    );
    layout.fallback_fonts = fonts
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != format.face_index)
        .map(|(_, entry)| entry.font.as_ref())
        .collect();
    layout.max_width = f64::from(max_width);
    layout.max_height = f64::from(max_height);
    layout.word_wrapping = format.word_wrapping == 0;
    layout.rtl = format.reading_direction == 1;
    layout.h_align = match format.text_alignment {
        1 => TextAlignment::Trailing,
        2 => TextAlignment::Center,
        _ => TextAlignment::Leading,
    };
    layout.v_align = match format.paragraph_alignment {
        1 => ParagraphAlignment::Far,
        2 => ParagraphAlignment::Center,
        _ => ParagraphAlignment::Near,
    };
    Some(layout)
}

fn layout_metrics_method(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let (text, format, max_width, max_height) = match d.live(args.rcx).map(|o| &o.kind) {
        Some(ObjectKind::TextLayout {
            text,
            format,
            max_width,
            max_height,
        }) => (
            text.clone(),
            FormatData {
                family: format.family.clone(),
                size: format.size,
                text_alignment: format.text_alignment,
                paragraph_alignment: format.paragraph_alignment,
                word_wrapping: format.word_wrapping,
                reading_direction: format.reading_direction,
                face_index: format.face_index,
            },
            *max_width,
            *max_height,
        ),
        _ => return E_INVALIDARG,
    };
    let Some(engine) = engine_layout(&d.fonts, &text, &format, max_width, max_height) else {
        return E_FAIL;
    };
    let m = engine.metrics();
    let mut out = [0u8; 36];
    let put =
        |at: usize, v: f32, out: &mut [u8; 36]| out[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put(0, 0.0, &mut out); // left
    put(4, m.top as f32, &mut out);
    put(8, m.width as f32, &mut out);
    put(12, m.width as f32, &mut out); // including trailing whitespace (same in scope)
    put(16, m.height as f32, &mut out);
    put(20, max_width, &mut out);
    put(24, max_height, &mut out);
    let depth = xenora_render2d::text::analysis::bidi_levels(&engine.text, engine.rtl)
        .into_iter()
        .max()
        .map_or(1, |level| u32::from(level) + 1);
    out[28..32].copy_from_slice(&depth.to_le_bytes()); // maxBidiReorderingDepth
    out[32..36].copy_from_slice(&m.line_count.to_le_bytes());
    if memory.write_bytes(args.rdx, &out).is_err() {
        return E_POINTER;
    }
    S_OK
}

fn layout_hit_test_point(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let (text, format, max_width, max_height) = match d.live(args.rcx).map(|o| &o.kind) {
        Some(ObjectKind::TextLayout {
            text,
            format,
            max_width,
            max_height,
        }) => (
            text.clone(),
            FormatData {
                family: format.family.clone(),
                size: format.size,
                text_alignment: format.text_alignment,
                paragraph_alignment: format.paragraph_alignment,
                word_wrapping: format.word_wrapping,
                reading_direction: format.reading_direction,
                face_index: format.face_index,
            },
            *max_width,
            *max_height,
        ),
        _ => return E_INVALIDARG,
    };
    let x = f32::from_bits(args.rdx as u32);
    let y = f32::from_bits(args.r8 as u32);
    let metrics_out = args.r9;
    let trailing_out = stack_arg(args, memory, 4).unwrap_or(0);
    let inside_out = stack_arg(args, memory, 5).unwrap_or(0);
    if metrics_out == 0 {
        return E_POINTER;
    }
    let Some(engine) = engine_layout(&d.fonts, &text, &format, max_width, max_height) else {
        return E_FAIL;
    };
    let hit = engine.hit_test_point(f64::from(x), f64::from(y));
    let (cx, cy) = engine.hit_test_text_position(hit.text_position, hit.is_trailing);
    // DWRITE_HIT_TEST_METRICS: position, length, left, top, width,
    // height, bidiLevel, isText, isTrimmed.
    let mut out = [0u8; 36];
    out[0..4].copy_from_slice(&hit.text_position.to_le_bytes());
    out[4..8].copy_from_slice(&1u32.to_le_bytes());
    out[8..12].copy_from_slice(&(cx as f32).to_le_bytes());
    out[12..16].copy_from_slice(&(cy as f32).to_le_bytes());
    let mut width_bytes = [0u8; 4];
    width_bytes.copy_from_slice(&0f32.to_le_bytes());
    out[16..20].copy_from_slice(&width_bytes);
    out[20..24].copy_from_slice(&(engine.line_height() as f32).to_le_bytes());
    out[24..28].copy_from_slice(&0u32.to_le_bytes());
    out[28..32].copy_from_slice(&1u32.to_le_bytes()); // isText
    out[32..36].copy_from_slice(&0u32.to_le_bytes());
    if memory.write_bytes(metrics_out, &out).is_err() {
        return E_POINTER;
    }
    if trailing_out != 0 {
        let trailing = u32::from(hit.is_trailing);
        if memory
            .write_bytes(trailing_out, &trailing.to_le_bytes())
            .is_err()
        {
            return E_POINTER;
        }
    }
    if inside_out != 0 {
        let inside = u32::from(hit.inside);
        if memory
            .write_bytes(inside_out, &inside.to_le_bytes())
            .is_err()
        {
            return E_POINTER;
        }
    }
    S_OK
}

fn layout_hit_test_text_position(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let (text, format, max_width, max_height) = match d.live(args.rcx).map(|o| &o.kind) {
        Some(ObjectKind::TextLayout {
            text,
            format,
            max_width,
            max_height,
        }) => (
            text.clone(),
            FormatData {
                family: format.family.clone(),
                size: format.size,
                text_alignment: format.text_alignment,
                paragraph_alignment: format.paragraph_alignment,
                word_wrapping: format.word_wrapping,
                reading_direction: format.reading_direction,
                face_index: format.face_index,
            },
            *max_width,
            *max_height,
        ),
        _ => return E_INVALIDARG,
    };
    let position = args.rdx as u32;
    let trailing = args.r8 as u32 != 0;
    let x_out = args.r9;
    let y_out = stack_arg(args, memory, 4).unwrap_or(0);
    let metrics_out = stack_arg(args, memory, 5).unwrap_or(0);
    if x_out == 0 || y_out == 0 {
        return E_POINTER;
    }
    let Some(engine) = engine_layout(&d.fonts, &text, &format, max_width, max_height) else {
        return E_FAIL;
    };
    let (x, y) = engine.hit_test_text_position(position, trailing);
    if memory
        .write_bytes(x_out, &(x as f32).to_le_bytes())
        .is_err()
    {
        return E_POINTER;
    }
    if memory
        .write_bytes(y_out, &(y as f32).to_le_bytes())
        .is_err()
    {
        return E_POINTER;
    }
    if metrics_out != 0 {
        let mut out = [0u8; 36];
        out[0..4].copy_from_slice(&position.to_le_bytes());
        out[4..8].copy_from_slice(&1u32.to_le_bytes());
        out[8..12].copy_from_slice(&(x as f32).to_le_bytes());
        out[12..16].copy_from_slice(&(y as f32).to_le_bytes());
        out[20..24].copy_from_slice(&(engine.line_height() as f32).to_le_bytes());
        out[28..32].copy_from_slice(&1u32.to_le_bytes());
        if memory.write_bytes(metrics_out, &out).is_err() {
            return E_POINTER;
        }
    }
    S_OK
}

fn layout_line_metrics(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let (text, format, max_width, max_height) = match d.live(args.rcx).map(|o| &o.kind) {
        Some(ObjectKind::TextLayout {
            text,
            format,
            max_width,
            max_height,
        }) => (
            text.clone(),
            FormatData {
                family: format.family.clone(),
                size: format.size,
                text_alignment: format.text_alignment,
                paragraph_alignment: format.paragraph_alignment,
                word_wrapping: format.word_wrapping,
                reading_direction: format.reading_direction,
                face_index: format.face_index,
            },
            *max_width,
            *max_height,
        ),
        _ => return E_INVALIDARG,
    };
    let out_ptr = args.rdx;
    let max_count = args.r8 as usize;
    let actual_out = args.r9;
    if actual_out == 0 {
        return E_POINTER;
    }
    let Some(engine) = engine_layout(&d.fonts, &text, &format, max_width, max_height) else {
        return E_FAIL;
    };
    let m = engine.metrics();
    let line_count = m.line_count as usize;
    let written = line_count.min(max_count);
    if out_ptr != 0 {
        let line_height = engine.line_height() as f32;
        let per_line = text.len() as u32 / line_count.max(1) as u32;
        for line in 0..written {
            let mut bytes = [0u8; 24];
            bytes[0..4].copy_from_slice(&per_line.to_le_bytes());
            bytes[4..8].copy_from_slice(&0u32.to_le_bytes());
            bytes[8..12].copy_from_slice(&0u32.to_le_bytes());
            bytes[12..16].copy_from_slice(&line_height.to_le_bytes());
            let baseline = engine.line_height() * 0.8;
            bytes[16..20].copy_from_slice(&(baseline as f32).to_le_bytes());
            bytes[20..24].copy_from_slice(&0u32.to_le_bytes());
            if memory
                .write_bytes(out_ptr + line as u64 * 24, &bytes)
                .is_err()
            {
                return E_POINTER;
            }
        }
    }
    if memory
        .write_bytes(actual_out, &(line_count as u32).to_le_bytes())
        .is_err()
    {
        return E_POINTER;
    }
    ok_val()
}

fn ok_val() -> u64 {
    S_OK
}

fn layout_max_width(
    d: &mut DWrite,
    s: &Arc<ServicesState>,
    a: &Win64Args,
    c: &mut crate::cpu::CpuState,
    m: &mut GuestMemory,
) -> u64 {
    layout_extent(d, s, a, c, m, true)
}

fn layout_max_height(
    d: &mut DWrite,
    s: &Arc<ServicesState>,
    a: &Win64Args,
    c: &mut crate::cpu::CpuState,
    m: &mut GuestMemory,
) -> u64 {
    layout_extent(d, s, a, c, m, false)
}

fn layout_extent(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
    width: bool,
) -> u64 {
    match d.live(args.rcx).map(|o| &o.kind) {
        Some(ObjectKind::TextLayout {
            max_width,
            max_height,
            ..
        }) => u64::from(if width {
            max_width.to_bits()
        } else {
            max_height.to_bits()
        }),
        _ => 0,
    }
}

fn set_max_width(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    let value = f32::from_bits(args.rdx as u32);
    if !(value > 0.0 && value.is_finite()) {
        return E_INVALIDARG;
    }
    match d.live_mut(args.rcx).map(|o| &mut o.kind) {
        Some(ObjectKind::TextLayout { max_width, .. }) => {
            *max_width = value;
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

fn set_max_height(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    let value = f32::from_bits(args.rdx as u32);
    if !(value > 0.0 && value.is_finite()) {
        return E_INVALIDARG;
    }
    match d.live_mut(args.rcx).map(|o| &mut o.kind) {
        Some(ObjectKind::TextLayout { max_height, .. }) => {
            *max_height = value;
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

fn format_family_name(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let family = match d.live(args.rcx).map(|o| &o.kind) {
        Some(ObjectKind::TextFormat(format)) => format.family.clone(),
        Some(ObjectKind::TextLayout { format, .. }) => format.family.clone(),
        _ => return E_INVALIDARG,
    };
    let capacity = args.r8 as usize;
    if capacity == 0 {
        return E_POINTER;
    }
    let wide: Vec<u16> = family.encode_utf16().collect();
    if wide.len() + 1 > capacity {
        return E_INVALIDARG;
    }
    for (i, unit) in wide.iter().enumerate() {
        if memory
            .write_bytes(args.rdx + i as u64 * 2, &unit.to_le_bytes())
            .is_err()
        {
            return E_POINTER;
        }
    }
    if memory
        .write_bytes(args.rdx + wide.len() as u64 * 2, &0u16.to_le_bytes())
        .is_err()
    {
        return E_POINTER;
    }
    S_OK
}

fn format_family_name_length(
    d: &mut DWrite,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    match d.live(args.rcx).map(|o| &o.kind) {
        Some(ObjectKind::TextFormat(format)) => format.family.encode_utf16().count() as u64,
        Some(ObjectKind::TextLayout { format, .. }) => format.family.encode_utf16().count() as u64,
        _ => 0,
    }
}

fn format_weight(
    d: &mut DWrite,
    s: &Arc<ServicesState>,
    a: &Win64Args,
    c: &mut crate::cpu::CpuState,
    m: &mut GuestMemory,
) -> u64 {
    let _ = (d, s, a, c, m);
    400 // DWRITE_FONT_WEIGHT_NORMAL
}

fn format_style(
    d: &mut DWrite,
    s: &Arc<ServicesState>,
    a: &Win64Args,
    c: &mut crate::cpu::CpuState,
    m: &mut GuestMemory,
) -> u64 {
    let _ = (d, s, a, c, m);
    0 // DWRITE_FONT_STYLE_NORMAL
}

fn format_stretch(
    d: &mut DWrite,
    s: &Arc<ServicesState>,
    a: &Win64Args,
    c: &mut crate::cpu::CpuState,
    m: &mut GuestMemory,
) -> u64 {
    let _ = (d, s, a, c, m);
    5 // DWRITE_FONT_STRETCH_NORMAL
}

fn zero_u32(
    _: &mut DWrite,
    _: &Arc<ServicesState>,
    _: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    0
}

// ------------------------------------------------------------ registration

pub fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    let common = [
        expose(registry, "DWrite_QueryInterface", state, query_interface),
        expose(registry, "DWrite_AddRef", state, add_ref),
        expose(registry, "DWrite_Release", state, release),
    ];
    // IDWriteFactory: IUnknown + 21 methods in public order.
    let mut factory = common.to_vec();
    for (name, method) in [
        (
            "Factory_GetSystemFontCollection",
            get_system_font_collection as Method,
        ),
        ("Factory_CreateCustomFontCollection", unsupported),
        ("Factory_RegisterFontCollectionLoader", unsupported),
        ("Factory_UnregisterFontCollectionLoader", unsupported),
        (
            "Factory_CreateFontFileReference",
            create_font_file_reference,
        ),
        ("Factory_CreateCustomFontFileReference", unsupported),
        ("Factory_CreateFontFace", create_font_face),
        ("Factory_CreateRenderingParams", unsupported),
        ("Factory_CreateMonitorRenderingParams", unsupported),
        ("Factory_CreateCustomRenderingParams", unsupported),
        ("Factory_RegisterFontFileLoader", unsupported),
        ("Factory_UnregisterFontFileLoader", unsupported),
        ("Factory_CreateTextFormat", create_text_format),
        ("Factory_CreateTypography", unsupported),
        ("Factory_GetGdiInterop", unsupported),
        ("Factory_CreateTextLayout", create_text_layout),
        ("Factory_CreateGdiCompatibleTextLayout", unsupported),
        ("Factory_CreateEllipsisTrimmingSign", unsupported),
        ("Factory_CreateTextAnalyzer", analyzer::create),
        ("Factory_CreateNumberSubstitution", unsupported),
        ("Factory_CreateGlyphRunAnalysis", unsupported),
    ] {
        factory.push(expose(registry, name, state, method));
    }
    // IDWriteFontCollection.
    let mut collection = common.to_vec();
    for (name, method) in [
        ("Collection_GetFontFamilyCount", family_count as Method),
        ("Collection_GetFontFamily", get_font_family),
        ("Collection_FindFamilyName", find_family_name),
        ("Collection_GetFontFromFontFace", unsupported),
    ] {
        collection.push(expose(registry, name, state, method));
    }
    // IDWriteFontFamily (FontList base + family methods).
    let mut family = common.to_vec();
    for (name, method) in [
        ("Family_GetFontCollection", unsupported as Method),
        ("Family_GetFontCount", get_font_count),
        ("Family_GetFont", get_font),
        ("Family_GetFamilyNames", unsupported),
        ("Family_GetFirstMatchingFont", get_font),
        ("Family_GetMatchingFonts", unsupported),
    ] {
        family.push(expose(registry, name, state, method));
    }
    // IDWriteFont.
    let mut font = common.to_vec();
    for (name, method) in [
        ("Font_GetFontFamily", unsupported as Method),
        ("Font_GetWeight", format_weight),
        ("Font_GetStretch", format_stretch),
        ("Font_GetStyle", format_style),
        ("Font_IsSymbolFont", zero_u32),
        ("Font_GetFaceNames", unsupported),
        ("Font_GetInformationalStrings", unsupported),
        ("Font_GetSimulations", zero_u32),
        ("Font_GetMetrics", face_metrics),
        ("Font_HasCharacter", unsupported),
        ("Font_CreateFontFace", create_font_face_method),
    ] {
        font.push(expose(registry, name, state, method));
    }
    // IDWriteFontFace in the public vtable order.
    let mut face = common.to_vec();
    for (name, method) in [
        ("Face_GetType", face_get_type as Method),
        ("Face_GetFiles", unsupported),
        ("Face_GetIndex", zero_u32),
        ("Face_GetSimulations", zero_u32),
        ("Face_IsSymbolFont", zero_u32),
        ("Face_GetMetrics", face_metrics),
        ("Face_GetGlyphCount", face_glyph_count),
        ("Face_GetDesignGlyphMetrics", face_design_glyph_metrics),
        ("Face_GetGlyphIndices", face_glyph_indices),
        ("Face_TryGetFontTable", unsupported),
        ("Face_ReleaseFontTable", unsupported),
        ("Face_GetGlyphRunOutline", unsupported),
        ("Face_GetRecommendedRenderingMode", unsupported),
        ("Face_GetGdiCompatibleMetrics", unsupported),
        ("Face_GetGdiCompatibleGlyphMetrics", unsupported),
    ] {
        face.push(expose(registry, name, state, method));
    }
    // IDWriteTextFormat: 8 setters, 8 getters, then font/locale info.
    let mut format = common.to_vec();
    for (name, method) in [
        ("Format_SetTextAlignment", set_text_alignment as Method),
        ("Format_SetParagraphAlignment", set_paragraph_alignment),
        ("Format_SetWordWrapping", set_word_wrapping),
        ("Format_SetReadingDirection", set_reading_direction),
        ("Format_SetFlowDirection", unsupported),
        ("Format_SetIncrementalTabStop", unsupported),
        ("Format_SetTrimming", unsupported),
        ("Format_SetLineSpacing", unsupported),
        ("Format_GetTextAlignment", format_text_alignment),
        ("Format_GetParagraphAlignment", format_paragraph_alignment),
        ("Format_GetWordWrapping", format_word_wrapping),
        ("Format_GetReadingDirection", format_reading_direction),
        ("Format_GetFlowDirection", zero_u32),
        ("Format_GetIncrementalTabStop", unsupported),
        ("Format_GetTrimming", unsupported),
        ("Format_GetLineSpacing", unsupported),
        ("Format_GetFontCollection", unsupported),
        ("Format_GetFontFamilyNameLength", format_family_name_length),
        ("Format_GetFontFamilyName", format_family_name),
        ("Format_GetFontWeight", format_weight),
        ("Format_GetFontStyle", format_style),
        ("Format_GetFontStretch", format_stretch),
        ("Format_GetFontSize", format_font_size_bits),
        ("Format_GetLocaleNameLength", zero_u32),
        ("Format_GetLocaleName", unsupported),
    ] {
        format.push(expose(registry, name, state, method));
    }
    // IDWriteTextLayout: the format vtable then the layout extension.
    let mut layout = format.clone();
    for (name, method) in [
        ("Layout_SetMaxWidth", set_max_width as Method), // slot 20
        ("Layout_SetMaxHeight", set_max_height),         // 21
        ("Layout_SetFontCollection", unsupported),       // 22
        ("Layout_SetFontFamilyName", unsupported),       // 23
        ("Layout_SetFontWeight", unsupported),           // 24
        ("Layout_SetFontStyle", unsupported),            // 25
        ("Layout_SetFontStretch", unsupported),          // 26
        ("Layout_SetFontSize", unsupported),             // 27
        ("Layout_SetUnderline", unsupported),            // 28
        ("Layout_SetStrikethrough", unsupported),        // 29
        ("Layout_SetDrawingEffect", unsupported),        // 30
        ("Layout_SetInlineObject", unsupported),         // 31
        ("Layout_SetTypography", unsupported),           // 32
        ("Layout_SetLocaleName", unsupported),           // 33
        ("Layout_GetMaxWidth", layout_max_width),        // 34
        ("Layout_GetMaxHeight", layout_max_height),      // 35
        ("Layout_GetFontCollection", unsupported),       // 36
        ("Layout_GetFontFamilyNameLength", zero_u32),    // 37
        ("Layout_GetFontFamilyName", unsupported),       // 38
        ("Layout_GetFontWeight", format_weight),         // 39
        ("Layout_GetFontStyle", format_style),           // 40
        ("Layout_GetFontStretch", format_stretch),       // 41
        ("Layout_GetFontSize", format_font_size_bits),   // 42
        ("Layout_GetUnderline", unsupported),            // 43
        ("Layout_GetStrikethrough", unsupported),        // 44
        ("Layout_GetDrawingEffect", unsupported),        // 45
        ("Layout_GetInlineObject", unsupported),         // 46
        ("Layout_GetTypography", unsupported),           // 47
        ("Layout_GetLocaleNameLength", zero_u32),        // 48
        ("Layout_GetLocaleName", unsupported),           // 49
        ("Layout_Draw", unsupported),                    // 50
        ("Layout_GetLineMetrics", layout_line_metrics),  // 51
        ("Layout_GetMetrics", layout_metrics_method),    // 52
        ("Layout_GetOverhangMetrics", unsupported),      // 53
        ("Layout_GetClusterMetrics", unsupported),       // 54
        ("Layout_DetermineMinWidth", unsupported),       // 55
        ("Layout_HitTestPoint", layout_hit_test_point),  // 56
        ("Layout_HitTestTextPosition", layout_hit_test_text_position), // 57
        ("Layout_HitTestTextRange", unsupported),        // 58
    ] {
        layout.push(expose(registry, name, state, method));
    }
    let analyzer = analyzer::register(registry, state, &common);
    state.dwrite.lock().expect("DirectWrite state").vtables = Vtables {
        analyzer,
        factory,
        collection,
        family,
        font,
        face,
        format,
        layout,
    };
}

// ------------------------------------------------- cross-service bridge

/// Owned snapshot of everything Direct2D needs to rasterize one guest
/// text layout. Immutable shared font faces keep drawing independent of
/// the DirectWrite service lock.
pub struct GuestTextDraw {
    pub font: Arc<Font>,
    pub fallback_fonts: Vec<Arc<Font>>,
    pub text: Vec<u16>,
    pub size: f32,
    pub text_alignment: u32,
    pub paragraph_alignment: u32,
    pub word_wrapping: u32,
    pub reading_direction: u32,
    pub max_width: f32,
    pub max_height: f32,
}

impl DWrite {
    /// Resolve a live guest `IDWriteTextLayout` into an owned draw
    /// snapshot, or `None` for foreign/released objects.
    pub fn guest_text_draw(&self, address: u64) -> Option<GuestTextDraw> {
        let object = self.objects.get(&address)?;
        let ObjectKind::TextLayout {
            text,
            format,
            max_width,
            max_height,
        } = &object.kind
        else {
            return None;
        };
        let entry = self.fonts.get(format.face_index)?;
        Some(GuestTextDraw {
            font: Arc::clone(&entry.font),
            fallback_fonts: self
                .fonts
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != format.face_index)
                .map(|(_, entry)| Arc::clone(&entry.font))
                .collect(),
            text: text.clone(),
            size: format.size,
            text_alignment: format.text_alignment,
            paragraph_alignment: format.paragraph_alignment,
            word_wrapping: format.word_wrapping,
            reading_direction: format.reading_direction,
            max_width: *max_width,
            max_height: *max_height,
        })
    }
}

/// Typed services.txt adapter: forward the public factory export into the
/// registered COM object model.
pub(crate) fn dwrite_create_factory_typed(
    context: &mut crate::runtime::ServiceContext<'_>,
    factory_type: u32,
    iid: u64,
    factory: u64,
) -> Result<i32, ExitReason> {
    let args = crate::imports::Win64Args {
        rcx: u64::from(factory_type),
        rdx: iid,
        r8: factory,
        r9: 0,
        rsp: 0,
    };
    let mut d = context.state.dwrite.lock().expect("DirectWrite state");
    Ok(create_factory_export(&mut d, &args, context.memory) as i32)
}
