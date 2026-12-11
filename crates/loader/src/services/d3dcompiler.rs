// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded desktop shader-bytecode services. Layouts and slot order follow
//! Microsoft Learn d3dcompiler.h and the public DirectX-Headers d3d12shader.h.
use super::ServicesState;
use crate::cpu::ExitReason;
use crate::imports::{
    CallbackStart, CallbackStep, CallbackTask, ImportRegistry, ServiceStatus, Win64Args,
};
use crate::memory::{GuestMemory, PROCESS_HEAP};
use crate::runtime::ServiceContext;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use xenora_dxbc::container::{Chunk, Container};

const INTERNAL: &str = "xenora_d3dcompiler_internal.dll";
const POINTER: u32 = 0x80004003;
const INVALID: u32 = 0x80070057;
const OOM: u32 = 0x8007000e;
const NOINTERFACE: u32 = 0x80004002;
const NOTIMPL: u32 = 0x80004001;
const FAIL: u32 = 0x80004005;
const LIMIT: usize = 16 * 1024 * 1024;
const MAX_OBJECTS: usize = 128;
const FAULT: ExitReason = ExitReason::IllegalInstruction(0xfe);
const UNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const BLOB: [u8; 16] = [
    8, 0xfb, 0xa5, 0x8b, 0x95, 0x51, 0xe2, 0x40, 0xac, 0x58, 0x0d, 0x98, 0x9c, 0x3a, 1, 2,
];
const REFLECT12: [u8; 16] = [
    0x7d, 0x79, 0x58, 0x5a, 0x2c, 0xa7, 0x8d, 0x47, 0x8b, 0xa2, 0xef, 0xc6, 0xb0, 0xef, 0xe8, 0x8e,
];
const REFLECT11: [u8; 16] = [
    0xa1, 0x6c, 0x53, 0x8d, 0xca, 0x0c, 0x56, 0x49, 0xa8, 0x37, 0x78, 0x69, 0x63, 0x75, 0x55, 0x84,
];

type Outcome<T> = Result<T, ExitReason>;
pub(super) type Shared = Arc<Mutex<State>>;

#[derive(Default)]
pub(super) struct State {
    tables: [Vec<u64>; 5],
    roots: BTreeMap<u64, Root>,
    owners: BTreeMap<u64, u64>,
}
struct Root {
    refs: u32,
    iid: [u8; 16],
    kind: Kind,
}
enum Kind {
    Blob { data: u64, length: u64 },
    Reflection(Box<Reflection>),
}

fn fault(e: crate::memory::MemoryError) -> ExitReason {
    ExitReason::MemoryFault(e)
}
fn zero_output(m: &mut GuestMemory, out: u64) -> bool {
    out != 0 && m.can_write(out, 8) && m.write_u64(out, 0).is_ok()
}
fn input(m: &GuestMemory, src: u64, size: u64) -> Result<Vec<u8>, u32> {
    if src == 0 {
        return Err(POINTER);
    }
    if size == 0 || size > LIMIT as u64 {
        return Err(INVALID);
    }
    let mut bytes = vec![0; size as usize];
    m.read_bytes(src, &mut bytes).map_err(|_| POINTER)?;
    Ok(bytes)
}
fn iid(m: &GuestMemory, addr: u64) -> Result<[u8; 16], u32> {
    let mut result = [0; 16];
    if addr == 0 {
        return Err(POINTER);
    }
    m.read_bytes(addr, &mut result).map_err(|_| POINTER)?;
    Ok(result)
}
fn name(m: &GuestMemory, addr: u64) -> Option<String> {
    if addr == 0 {
        return None;
    }
    let mut bytes = Vec::new();
    for i in 0..4096 {
        let b = m.read_u8(addr.checked_add(i)?).ok()?;
        if b == 0 {
            return String::from_utf8(bytes).ok();
        }
        bytes.push(b);
    }
    None
}

fn wide_name(m: &GuestMemory, addr: u64) -> Option<String> {
    if addr == 0 {
        return None;
    }
    let mut units = Vec::new();
    for i in 0..2048u64 {
        let unit = m.read_u16(addr.checked_add(i.checked_mul(2)?)?).ok()?;
        if unit == 0 {
            return String::from_utf16(&units).ok();
        }
        units.push(unit);
    }
    None
}
fn put32(bytes: &mut [u8], at: usize, v: u32) {
    bytes[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(bytes: &mut [u8], at: usize, v: u64) {
    bytes[at..at + 8].copy_from_slice(&v.to_le_bytes());
}
fn allocate_blob(s: &mut State, m: &mut GuestMemory, bytes: &[u8], out: u64) -> u32 {
    if s.roots.len() >= MAX_OBJECTS || bytes.len() > LIMIT {
        return OOM;
    }
    let len = 48 + bytes.len().max(1);
    let Ok(obj) = m.map_heap_allocation(PROCESS_HEAP, len) else {
        return OOM;
    };
    let data = obj + 48;
    let mut header = [0; 48];
    put64(&mut header, 0, obj + 8);
    for (i, &entry) in s.tables[0].iter().enumerate() {
        put64(&mut header, 8 + i * 8, entry);
    }
    if m.write_bytes(obj, &header).is_err()
        || m.write_bytes(data, bytes).is_err()
        || m.write_u64(out, obj).is_err()
    {
        m.release_heap_allocation(PROCESS_HEAP, obj);
        return POINTER;
    }
    s.roots.insert(
        obj,
        Root {
            refs: 1,
            iid: BLOB,
            kind: Kind::Blob {
                data,
                length: bytes.len() as u64,
            },
        },
    );
    0
}
fn output_blob(ctx: &mut ServiceContext<'_>, out: u64, bytes: &[u8]) -> Outcome<u32> {
    Ok(allocate_blob(
        &mut ctx.state.d3dcompiler.lock().expect("d3dcompiler state"),
        ctx.memory,
        bytes,
        out,
    ))
}
pub(crate) fn d3d_create_blob(ctx: &mut ServiceContext<'_>, size: u64, out: u64) -> Outcome<u32> {
    if !zero_output(ctx.memory, out) {
        return Ok(POINTER);
    }
    if size > LIMIT as u64 {
        return Ok(OOM);
    }
    output_blob(ctx, out, &vec![0; size as usize])
}
pub(crate) fn d3d_disassemble(
    ctx: &mut ServiceContext<'_>,
    src: u64,
    size: u64,
    flags: u32,
    comments: u64,
    out: u64,
) -> Outcome<u32> {
    if !zero_output(ctx.memory, out) {
        return Ok(POINTER);
    }
    if flags != 0 {
        return Ok(NOTIMPL);
    }
    let bytes = match input(ctx.memory, src, size) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let Ok(shader) = Container::parse(&bytes).and_then(|c| c.shader()) else {
        return Ok(INVALID);
    };
    let mut text = String::new();
    if comments != 0 {
        let Some(comment) = name(ctx.memory, comments) else {
            return Ok(POINTER);
        };
        for line in comment.lines() {
            text.push_str("// ");
            text.push_str(line);
            text.push('\n');
        }
    }
    text.push_str(&xenora_dxbc::disasm::disassemble(&shader));
    text.push('\0');
    output_blob(ctx, out, text.as_bytes())
}
pub(crate) fn d3d_get_blob_part(
    ctx: &mut ServiceContext<'_>,
    src: u64,
    size: u64,
    part: u32,
    flags: u32,
    out: u64,
) -> Outcome<u32> {
    if !zero_output(ctx.memory, out) {
        return Ok(POINTER);
    }
    if flags != 0 {
        return Ok(INVALID);
    }
    let bytes = match input(ctx.memory, src, size) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let Ok(c) = Container::parse(&bytes) else {
        return Ok(INVALID);
    };
    let input_tags = [*b"ISGN", *b"ISG1"];
    let output_tags = [*b"OSGN", *b"OSG1", *b"OSG5"];
    let patch_tags = [*b"PCSG", *b"PSG1"];
    let selected: Vec<Chunk<'_>> = c
        .chunks
        .iter()
        .filter(|chunk| match part {
            0 => input_tags.contains(&chunk.fourcc),
            1 => output_tags.contains(&chunk.fourcc),
            2 => input_tags.contains(&chunk.fourcc) || output_tags.contains(&chunk.fourcc),
            3 => patch_tags.contains(&chunk.fourcc),
            4 => {
                input_tags.contains(&chunk.fourcc)
                    || output_tags.contains(&chunk.fourcc)
                    || patch_tags.contains(&chunk.fourcc)
            }
            5 => matches!(&chunk.fourcc, b"SDBG" | b"SPDB"),
            9 => chunk.fourcc == *b"SPDB",
            10 => chunk.fourcc == *b"PRIV",
            11 => chunk.fourcc == *b"RTS0",
            12 => chunk.fourcc == *b"ILDN",
            _ => false,
        })
        .copied()
        .collect();
    if selected.is_empty() {
        return Ok(INVALID);
    }
    if part <= 4 || part == 11 {
        let Ok(result) = Container::build(&selected) else {
            return Ok(INVALID);
        };
        output_blob(ctx, out, &result)
    } else {
        output_blob(ctx, out, selected[0].data)
    }
}
pub(crate) fn d3d_strip_shader(
    ctx: &mut ServiceContext<'_>,
    src: u64,
    size: u64,
    flags: u32,
    out: u64,
) -> Outcome<u32> {
    if !zero_output(ctx.memory, out) {
        return Ok(POINTER);
    }
    if flags & !31 != 0 {
        return Ok(INVALID);
    }
    let bytes = match input(ctx.memory, src, size) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let Ok(c) = Container::parse(&bytes) else {
        return Ok(INVALID);
    };
    // Microsoft documents the test-blob flag but not the FourCCs emitted
    // by special compiler builds. A container consisting solely of known
    // ordinary parts contains no such blobs. For opaque parts we cannot
    // classify, fail rather than discarding or preserving them silently.
    if flags & 4 != 0
        && c.chunks.iter().any(|chunk| {
            !matches!(
                &chunk.fourcc,
                b"RDEF"
                    | b"ISGN"
                    | b"ISG1"
                    | b"OSGN"
                    | b"OSG5"
                    | b"OSG1"
                    | b"PCSG"
                    | b"PSG1"
                    | b"SHDR"
                    | b"SHEX"
                    | b"STAT"
                    | b"RTS0"
                    | b"SFI0"
                    | b"IFCE"
                    | b"SDBG"
                    | b"SPDB"
                    | b"ILDB"
                    | b"ILDN"
                    | b"PRIV"
            )
        })
    {
        return Ok(NOTIMPL);
    }
    let selected: Vec<Chunk<'_>> = c
        .chunks
        .iter()
        .filter(|chunk| {
            let tag = &chunk.fourcc;
            !(flags & 1 != 0 && matches!(tag, b"RDEF" | b"STAT")
                || flags & 2 != 0 && matches!(tag, b"SDBG" | b"SPDB" | b"ILDB" | b"ILDN")
                || flags & 8 != 0 && tag == b"PRIV"
                || flags & 16 != 0 && tag == b"RTS0")
        })
        .copied()
        .collect();
    let Ok(result) = Container::build(&selected) else {
        return Ok(INVALID);
    };
    output_blob(ctx, out, &result)
}

fn normalize_vfs_path(text: &str) -> Option<String> {
    let mut path = text.replace('/', "\\").to_ascii_lowercase();
    if let Some(rest) = path.strip_prefix("c:\\") {
        path = rest.to_owned();
    }
    path = path.trim_start_matches('\\').to_owned();
    if path.is_empty()
        || path.len() > 240
        || path.split('\\').any(|part| {
            part.is_empty()
                || part == "."
                || part == ".."
                || part.ends_with([' ', '.'])
                || part
                    .chars()
                    .any(|c| c.is_control() || "\\/:*?\"<>|".contains(c))
        })
    {
        None
    } else {
        Some(path)
    }
}

fn read_vfs_file(state: &ServicesState, path: &str) -> Option<Vec<u8>> {
    let key = normalize_vfs_path(path)?;
    state
        .objects
        .lock()
        .expect("guest object state")
        .drive_file_bytes(&key)
}

struct VfsIncludes<'a> {
    state: &'a ServicesState,
}

impl xenora_hlsl::preproc::IncludeResolver for VfsIncludes<'_> {
    fn resolve(
        &self,
        name: &str,
        including: &str,
        system: bool,
    ) -> Result<Option<(String, String)>, String> {
        let include = name.replace('/', "\\");
        let mut candidates = Vec::new();
        let rooted =
            include.starts_with('\\') || include.len() > 2 && include.as_bytes()[1] == b':';
        if !system && !rooted {
            let parent = normalize_vfs_path(including)
                .and_then(|path| path.rsplit_once('\\').map(|(parent, _)| parent.to_owned()))
                .unwrap_or_default();
            if !parent.is_empty() {
                candidates.push(format!("{parent}\\{include}"));
            }
        }
        candidates.push(include);
        for candidate in candidates {
            let Some(key) = normalize_vfs_path(&candidate) else {
                continue;
            };
            if let Some(bytes) = read_vfs_file(self.state, &key) {
                return Ok(Some((
                    format!("c:\\{key}"),
                    String::from_utf8_lossy(&bytes).into_owned(),
                )));
            }
        }
        Ok(None)
    }
}

enum ServiceIncludes<'a> {
    Null,
    Vfs(VfsIncludes<'a>),
}

impl xenora_hlsl::preproc::IncludeResolver for ServiceIncludes<'_> {
    fn resolve(
        &self,
        name: &str,
        including: &str,
        system: bool,
    ) -> Result<Option<(String, String)>, String> {
        match self {
            Self::Null => xenora_hlsl::preproc::NullIncludes.resolve(name, including, system),
            Self::Vfs(vfs) => vfs.resolve(name, including, system),
        }
    }
}

fn compilation_error(
    ctx: &mut ServiceContext<'_>,
    errors: u64,
    error: &xenora_hlsl::CompileError,
) -> Outcome<u32> {
    if errors != 0 {
        let mut message = error.text().into_bytes();
        message.push(0);
        let result = output_blob(ctx, errors, &message)?;
        if result != 0 {
            return Ok(result);
        }
    }
    Ok(match error {
        xenora_hlsl::CompileError::UnsupportedTarget(_) => NOTIMPL,
        xenora_hlsl::CompileError::Diagnostics(_) => FAIL,
    })
}

#[allow(clippy::too_many_arguments)]
fn compile_text(
    ctx: &mut ServiceContext<'_>,
    source: &str,
    source_name: &str,
    defines: u64,
    include: u64,
    entry: u64,
    target: u64,
    code: u64,
    errors: u64,
) -> Outcome<u32> {
    if code == errors && code != 0 {
        return Ok(INVALID);
    }
    if !zero_output(ctx.memory, code) || errors != 0 && !zero_output(ctx.memory, errors) {
        return Ok(POINTER);
    }
    if include > 1 {
        return Ok(NOTIMPL);
    }
    let entry = name(ctx.memory, entry).unwrap_or_else(|| "main".to_owned());
    let Some(target_text) = name(ctx.memory, target) else {
        return Ok(POINTER);
    };
    let macros = match shader_macros(ctx.memory, defines) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let Some(target) = xenora_hlsl::Target::parse(&target_text) else {
        return compilation_error(
            ctx,
            errors,
            &xenora_hlsl::CompileError::UnsupportedTarget(target_text),
        );
    };
    let resolver = if include == 1 {
        ServiceIncludes::Vfs(VfsIncludes { state: ctx.state })
    } else {
        ServiceIncludes::Null
    };
    match xenora_hlsl::compile(source, source_name, &entry, target, &macros, &resolver) {
        Ok(compiled) => output_blob(ctx, code, &compiled.dxbc),
        Err(error) => compilation_error(ctx, errors, &error),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CompileOperation {
    Compile,
    Preprocess,
    CompileFile,
}

struct AsyncCompileRequest {
    operation: CompileOperation,
    source: String,
    source_name: String,
    macros: Vec<(String, String)>,
    include: u64,
    entry_text: String,
    target_text: Option<String>,
    code: u64,
    errors: u64,
}

struct CompileResult {
    status: u32,
    code: Option<Vec<u8>>,
    errors: Option<Vec<u8>>,
}

struct GuestInclude {
    text: String,
    data: u64,
}

#[derive(Clone)]
struct NeededInclude {
    key: String,
    name: String,
    system: bool,
    parent_data: u64,
}

struct TrackingIncludes<'a> {
    cache: &'a BTreeMap<String, GuestInclude>,
    failed: &'a BTreeSet<String>,
    pending: &'a RefCell<Vec<NeededInclude>>,
}

fn include_key(name: &str) -> String {
    name.replace('/', "\\").to_ascii_lowercase()
}

impl xenora_hlsl::preproc::IncludeResolver for TrackingIncludes<'_> {
    fn resolve(
        &self,
        name: &str,
        including: &str,
        system: bool,
    ) -> Result<Option<(String, String)>, String> {
        let key = include_key(name);
        if let Some(include) = self.cache.get(&key) {
            return Ok(Some((name.to_owned(), include.text.clone())));
        }
        if self.failed.contains(&key) {
            return Ok(None);
        }
        let parent_data = self
            .cache
            .get(&include_key(including))
            .map(|include| include.data)
            .unwrap_or(0);
        let mut pending = self.pending.borrow_mut();
        if pending.len() < 32 && !pending.iter().any(|item| item.key == key) {
            pending.push(NeededInclude {
                key,
                name: name.to_owned(),
                system,
                parent_data,
            });
        }
        // An empty translation unit lets preprocessing continue far enough to
        // discover nested literal includes. This is never accepted as final:
        // the task always reloads and re-runs after the guest supplies data.
        Ok(Some((name.to_owned(), String::new())))
    }
}

fn error_blob(text: String) -> Vec<u8> {
    let mut bytes = text.into_bytes();
    bytes.push(0);
    bytes
}

fn compile_result(
    result: Result<xenora_hlsl::CompileOutput, xenora_hlsl::CompileError>,
) -> CompileResult {
    match result {
        Ok(compiled) => CompileResult {
            status: 0,
            code: Some(compiled.dxbc),
            errors: None,
        },
        Err(error) => CompileResult {
            status: match error {
                xenora_hlsl::CompileError::UnsupportedTarget(_) => NOTIMPL,
                xenora_hlsl::CompileError::Diagnostics(_) => FAIL,
            },
            code: None,
            errors: Some(error_blob(error.text())),
        },
    }
}

fn preprocess_result(result: Result<String, Vec<xenora_hlsl::Diagnostic>>) -> CompileResult {
    match result {
        Ok(text) => CompileResult {
            status: 0,
            code: Some(text.into_bytes()),
            errors: None,
        },
        Err(diags) => CompileResult {
            status: FAIL,
            code: None,
            errors: Some(error_blob(
                diags
                    .iter()
                    .map(xenora_hlsl::Diagnostic::render)
                    .collect::<Vec<_>>()
                    .join("\n"),
            )),
        },
    }
}

enum CompileAttempt {
    Need(NeededInclude),
    Done(CompileResult),
}

struct OpenState {
    needed: NeededInclude,
    name_allocation: u64,
    data: u64,
    text: Option<String>,
}

struct IncludeCompileTask {
    state: Arc<ServicesState>,
    request: AsyncCompileRequest,
    open_entry: u64,
    close_entry: u64,
    scratch: u64,
    cache: BTreeMap<String, GuestInclude>,
    failed: BTreeSet<String>,
    open: Option<OpenState>,
    opened: Vec<u64>,
    final_result: Option<CompileResult>,
    rounds: usize,
}

impl IncludeCompileTask {
    fn evaluate(&mut self) -> CompileAttempt {
        if self.rounds >= 32 {
            return CompileAttempt::Done(CompileResult {
                status: FAIL,
                code: None,
                errors: Some(error_blob(
                    "include callback resolution limit exceeded".to_owned(),
                )),
            });
        }
        self.rounds += 1;
        let pending = RefCell::new(Vec::new());
        let resolver = TrackingIncludes {
            cache: &self.cache,
            failed: &self.failed,
            pending: &pending,
        };
        let result = if self.request.operation == CompileOperation::Preprocess {
            let macros = self.request.macros.clone();
            preprocess_result(xenora_hlsl::preprocess_only(
                &self.request.source,
                &self.request.source_name,
                &macros,
                &resolver,
            ))
        } else {
            let macros = self.request.macros.clone();
            let Some(target_text) = self.request.target_text.clone() else {
                return CompileAttempt::Done(CompileResult {
                    status: POINTER,
                    code: None,
                    errors: None,
                });
            };
            let Some(target) = xenora_hlsl::Target::parse(&target_text) else {
                return CompileAttempt::Done(compile_result(Err(
                    xenora_hlsl::CompileError::UnsupportedTarget(target_text),
                )));
            };
            compile_result(xenora_hlsl::compile(
                &self.request.source,
                &self.request.source_name,
                &self.request.entry_text,
                target,
                &macros,
                &resolver,
            ))
        };
        let missing = pending.borrow().first().cloned();
        if let Some(needed) = missing
            && !self.cache.contains_key(&needed.key)
            && !self.failed.contains(&needed.key)
        {
            return CompileAttempt::Need(needed);
        }
        CompileAttempt::Done(result)
    }

    fn begin_open(
        &mut self,
        memory: &mut GuestMemory,
        needed: NeededInclude,
    ) -> Result<CallbackStep, ExitReason> {
        let mut bytes = needed.name.clone().into_bytes();
        bytes.push(0);
        let name_allocation = memory
            .map_heap_allocation(PROCESS_HEAP, bytes.len())
            .map_err(fault)?;
        memory.write_bytes(name_allocation, &bytes).map_err(fault)?;
        // TASK_SCRATCH aliases the Win64 stack slots for arguments five and
        // six. Pass the addresses of those same slots as ppData/pBytes; the
        // callee can then write both output words in place.
        memory
            .write_u64(self.scratch, self.scratch)
            .map_err(fault)?;
        memory
            .write_u64(self.scratch + 8, self.scratch + 8)
            .map_err(fault)?;
        self.open = Some(OpenState {
            needed: needed.clone(),
            name_allocation,
            data: 0,
            text: None,
        });
        Ok(CallbackStep::Call {
            entry: self.open_entry,
            args: [
                self.request.include,
                u64::from(needed.system),
                name_allocation,
                needed.parent_data,
            ],
        })
    }

    fn finish(
        &mut self,
        memory: &mut GuestMemory,
        result: CompileResult,
    ) -> Result<u64, ExitReason> {
        if let Some(bytes) = result.code {
            let status = allocate_blob(
                &mut self.state.d3dcompiler.lock().expect("d3dcompiler state"),
                memory,
                &bytes,
                self.request.code,
            );
            if status != 0 {
                return Ok(u64::from(status));
            }
        }
        if let Some(bytes) = result.errors
            && self.request.errors != 0
        {
            let status = allocate_blob(
                &mut self.state.d3dcompiler.lock().expect("d3dcompiler state"),
                memory,
                &bytes,
                self.request.errors,
            );
            if status != 0 {
                return Ok(u64::from(status));
            }
        }
        Ok(u64::from(result.status))
    }

    fn continue_compile(&mut self, memory: &mut GuestMemory) -> Result<CallbackStep, ExitReason> {
        if self.final_result.is_some() {
            if let Some(data) = self.opened.pop() {
                return Ok(CallbackStep::Call {
                    entry: self.close_entry,
                    args: [self.request.include, data, 0, 0],
                });
            }
            let result = self.final_result.take().expect("checked above");
            let status = self.finish(memory, result)?;
            return Ok(CallbackStep::Return(status));
        }
        match self.evaluate() {
            CompileAttempt::Need(needed) => self.begin_open(memory, needed),
            CompileAttempt::Done(result) => {
                self.final_result = Some(result);
                self.continue_compile(memory)
            }
        }
    }
}

impl CallbackTask for IncludeCompileTask {
    fn resume(
        &mut self,
        result: u64,
        _teb: u64,
        memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        let Some(mut open) = self.open.take() else {
            // A close callback's result is void by contract. Closing is a
            // lifecycle operation, not part of the compile result.
            return self.continue_compile(memory);
        };

        memory.release_heap_allocation(PROCESS_HEAP, open.name_allocation);
        if (result as u32 as i32) < 0 {
            self.failed.insert(open.needed.key.clone());
            return self.continue_compile(memory);
        }
        let data = memory.read_u64(self.scratch).map_err(fault)?;
        let bytes_len = memory.read_u64(self.scratch + 8).map_err(fault)?;
        open.data = data;
        // Open succeeded, so Close is owed even when the output pointer or
        // length is unusable. Keep the object alive until compilation ends:
        // nested Open calls may legally receive it as parent data.
        self.opened.push(data);
        if data == 0 && bytes_len != 0 || bytes_len > LIMIT as u64 {
            self.failed.insert(open.needed.key.clone());
        } else {
            let mut bytes = vec![0; bytes_len as usize];
            if memory.read_bytes(data, &mut bytes).is_ok() {
                open.text = Some(String::from_utf8_lossy(&bytes).into_owned());
                self.cache.insert(
                    open.needed.key.clone(),
                    GuestInclude {
                        text: open.text.take().expect("assigned above"),
                        data,
                    },
                );
            } else {
                self.failed.insert(open.needed.key.clone());
            }
        }
        self.continue_compile(memory)
    }
}

#[allow(clippy::too_many_arguments)]
fn read_async_request(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    operation: CompileOperation,
    file_or_src: u64,
    size: u64,
    source_name: u64,
    defines: u64,
    include: u64,
    entry: u64,
    target: u64,
    code: u64,
    errors: u64,
) -> Result<Result<AsyncCompileRequest, u32>, ExitReason> {
    if code == errors && code != 0 {
        return Ok(Err(INVALID));
    }
    if !zero_output(memory, code) || errors != 0 && !zero_output(memory, errors) {
        return Ok(Err(POINTER));
    }
    let (source, source_name_text) = if operation == CompileOperation::CompileFile {
        let Some(file_name) = wide_name(memory, file_or_src) else {
            return Ok(Err(POINTER));
        };
        let Some(bytes) = read_vfs_file(state, &file_name) else {
            return Ok(Err(INVALID));
        };
        (String::from_utf8_lossy(&bytes).into_owned(), file_name)
    } else {
        let bytes = match input(memory, file_or_src, size) {
            Ok(v) => v,
            Err(e) => return Ok(Err(e)),
        };
        (
            String::from_utf8_lossy(&bytes).into_owned(),
            name(memory, source_name).unwrap_or_else(|| "<memory>".to_owned()),
        )
    };
    let macros = match shader_macros(memory, defines) {
        Ok(v) => v,
        Err(e) => return Ok(Err(e)),
    };
    Ok(Ok(AsyncCompileRequest {
        operation,
        source,
        source_name: source_name_text,
        macros,
        include,
        entry_text: name(memory, entry).unwrap_or_else(|| "main".to_owned()),
        target_text: name(memory, target),
        code,
        errors,
    }))
}

fn start_compile_task(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    scratch: u64,
    request: AsyncCompileRequest,
) -> Result<CallbackStart, ExitReason> {
    let vtable = match memory.read_u64(request.include) {
        Ok(v) => v,
        Err(e) => return Err(fault(e)),
    };
    let open_entry = match memory.read_u64(vtable.checked_add(24).ok_or(FAULT)?) {
        Ok(v) => v,
        Err(e) => return Err(fault(e)),
    };
    let close_entry = match memory.read_u64(vtable.checked_add(32).ok_or(FAULT)?) {
        Ok(v) => v,
        Err(e) => return Err(fault(e)),
    };
    let mut task = IncludeCompileTask {
        state: Arc::clone(state),
        request,
        open_entry,
        close_entry,
        scratch,
        cache: BTreeMap::new(),
        failed: BTreeSet::new(),
        open: None,
        opened: Vec::new(),
        final_result: None,
        rounds: 0,
    };
    match task.continue_compile(memory)? {
        CallbackStep::Call { entry, args } => Ok(CallbackStart::Call {
            task: Box::new(task),
            entry,
            args,
        }),
        CallbackStep::Return(value) => Ok(CallbackStart::Return(value)),
    }
}

fn shader_macros(m: &GuestMemory, addr: u64) -> Result<Vec<(String, String)>, u32> {
    if addr == 0 {
        return Ok(Vec::new());
    }
    let mut result = Vec::new();
    for index in 0..128u64 {
        let entry = addr.checked_add(index * 16).ok_or(POINTER)?;
        let name_ptr = m.read_u64(entry).map_err(|_| POINTER)?;
        let definition_ptr = m.read_u64(entry + 8).map_err(|_| POINTER)?;
        if name_ptr == 0 {
            return Ok(result);
        }
        let Some(macro_name) = name(m, name_ptr) else {
            return Err(POINTER);
        };
        let definition = if definition_ptr == 0 {
            "1".to_owned()
        } else {
            name(m, definition_ptr).ok_or(POINTER)?
        };
        result.push((macro_name, definition));
    }
    Err(INVALID)
}

#[allow(clippy::too_many_arguments)]
fn compile_source(
    ctx: &mut ServiceContext<'_>,
    src: u64,
    size: u64,
    source_name: u64,
    defines: u64,
    include: u64,
    entry: u64,
    target: u64,
    code: u64,
    errors: u64,
) -> Outcome<u32> {
    let bytes = match input(ctx.memory, src, size) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let source = String::from_utf8_lossy(&bytes).into_owned();
    let source_name = name(ctx.memory, source_name).unwrap_or_else(|| "<memory>".to_owned());
    compile_text(
        ctx,
        &source,
        &source_name,
        defines,
        include,
        entry,
        target,
        code,
        errors,
    )
}

#[allow(clippy::too_many_arguments)]
fn preprocess_sync(
    ctx: &mut ServiceContext<'_>,
    src: u64,
    size: u64,
    source_name: u64,
    defines: u64,
    include: u64,
    code: u64,
    errors: u64,
) -> Outcome<u32> {
    if code == errors && code != 0 {
        return Ok(INVALID);
    }
    if !zero_output(ctx.memory, code) || errors != 0 && !zero_output(ctx.memory, errors) {
        return Ok(POINTER);
    }
    if include > 1 {
        return Ok(NOTIMPL);
    }
    let bytes = match input(ctx.memory, src, size) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let source = String::from_utf8_lossy(&bytes).into_owned();
    let source_name = name(ctx.memory, source_name).unwrap_or_else(|| "<memory>".to_owned());
    let macros = match shader_macros(ctx.memory, defines) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let resolver = if include == 1 {
        ServiceIncludes::Vfs(VfsIncludes { state: ctx.state })
    } else {
        ServiceIncludes::Null
    };
    match xenora_hlsl::preprocess_only(&source, &source_name, &macros, &resolver) {
        Ok(text) => output_blob(ctx, code, text.as_bytes()),
        Err(diags) => {
            if errors != 0 {
                let mut message = diags
                    .iter()
                    .map(xenora_hlsl::Diagnostic::render)
                    .collect::<Vec<_>>()
                    .join("\n")
                    .into_bytes();
                message.push(0);
                let result = output_blob(ctx, errors, &message)?;
                if result != 0 {
                    return Ok(result);
                }
            }
            Ok(FAIL)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn compile_file_sync(
    ctx: &mut ServiceContext<'_>,
    file_name: u64,
    defines: u64,
    include: u64,
    entry: u64,
    target: u64,
    _flags1: u32,
    _flags2: u32,
    code: u64,
    errors: u64,
) -> Outcome<u32> {
    let Some(file_name) = wide_name(ctx.memory, file_name) else {
        return Ok(POINTER);
    };
    let Some(bytes) = read_vfs_file(ctx.state, &file_name) else {
        return Ok(INVALID);
    };
    let source = String::from_utf8_lossy(&bytes).into_owned();
    compile_text(
        ctx, &source, &file_name, defines, include, entry, target, code, errors,
    )
}

#[allow(clippy::too_many_arguments)]
fn compile_memory_sync(
    ctx: &mut ServiceContext<'_>,
    src: u64,
    size: u64,
    source_name: u64,
    defines: u64,
    include: u64,
    entry: u64,
    target: u64,
    _flags1: u32,
    _flags2: u32,
    code: u64,
    errors: u64,
) -> Outcome<u32> {
    compile_source(
        ctx,
        src,
        size,
        source_name,
        defines,
        include,
        entry,
        target,
        code,
        errors,
    )
}

#[allow(clippy::too_many_arguments)]
fn async_or_sync_compile(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    scratch: u64,
    operation: CompileOperation,
    file_or_src: u64,
    size: u64,
    source_name: u64,
    defines: u64,
    include: u64,
    entry: u64,
    target: u64,
    code: u64,
    errors: u64,
) -> Result<CallbackStart, ExitReason> {
    if include <= 1 {
        let mut context = ServiceContext { state, memory, teb };
        let status = match operation {
            CompileOperation::Compile => compile_memory_sync(
                &mut context,
                file_or_src,
                size,
                source_name,
                defines,
                include,
                entry,
                target,
                0,
                0,
                code,
                errors,
            )?,
            CompileOperation::Preprocess => preprocess_sync(
                &mut context,
                file_or_src,
                size,
                source_name,
                defines,
                include,
                code,
                errors,
            )?,
            CompileOperation::CompileFile => compile_file_sync(
                &mut context,
                file_or_src,
                defines,
                include,
                entry,
                target,
                0,
                0,
                code,
                errors,
            )?,
        };
        return Ok(CallbackStart::Return(u64::from(status)));
    }
    let request = read_async_request(
        state,
        memory,
        operation,
        file_or_src,
        size,
        source_name,
        defines,
        include,
        entry,
        target,
        code,
        errors,
    )?;
    match request {
        Err(status) => Ok(CallbackStart::Return(u64::from(status))),
        Ok(request) => start_compile_task(state, memory, scratch, request),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn d3d_compile(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    scratch: u64,
    src: u64,
    size: u64,
    source_name: u64,
    defines: u64,
    include: u64,
    entry: u64,
    target: u64,
    _flags1: u32,
    _flags2: u32,
    code: u64,
    errors: u64,
) -> Result<CallbackStart, ExitReason> {
    async_or_sync_compile(
        state,
        memory,
        teb,
        scratch,
        CompileOperation::Compile,
        src,
        size,
        source_name,
        defines,
        include,
        entry,
        target,
        code,
        errors,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn d3d_compile2(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    scratch: u64,
    src: u64,
    size: u64,
    source_name: u64,
    defines: u64,
    include: u64,
    entry: u64,
    target: u64,
    _flags1: u32,
    _flags2: u32,
    _secondary_flags: u32,
    _secondary: u64,
    _secondary_size: u64,
    code: u64,
    errors: u64,
) -> Result<CallbackStart, ExitReason> {
    async_or_sync_compile(
        state,
        memory,
        teb,
        scratch,
        CompileOperation::Compile,
        src,
        size,
        source_name,
        defines,
        include,
        entry,
        target,
        code,
        errors,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn d3d_preprocess(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    scratch: u64,
    src: u64,
    size: u64,
    source_name: u64,
    defines: u64,
    include: u64,
    code: u64,
    errors: u64,
) -> Result<CallbackStart, ExitReason> {
    async_or_sync_compile(
        state,
        memory,
        teb,
        scratch,
        CompileOperation::Preprocess,
        src,
        size,
        source_name,
        defines,
        include,
        0,
        0,
        code,
        errors,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn d3d_compile_from_file(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    scratch: u64,
    file_name: u64,
    defines: u64,
    include: u64,
    entry: u64,
    target: u64,
    _flags1: u32,
    _flags2: u32,
    code: u64,
    errors: u64,
) -> Result<CallbackStart, ExitReason> {
    async_or_sync_compile(
        state,
        memory,
        teb,
        scratch,
        CompileOperation::CompileFile,
        file_name,
        0,
        0,
        defines,
        include,
        entry,
        target,
        code,
        errors,
    )
}

// Each reflector owns one guest allocation containing its vtables, subobjects,
// and strings. Child offsets are stable and have no independent reference count.
struct Arena {
    bytes: Vec<u8>,
    vtable_pointers: Vec<usize>,
}
impl Arena {
    fn append(&mut self, bytes: &[u8]) -> usize {
        let offset = self.bytes.len();
        self.bytes.extend_from_slice(bytes);
        offset
    }
    fn object(&mut self, entries: &[u64]) -> usize {
        let offset = self.bytes.len().next_multiple_of(8);
        self.bytes.resize(offset + 8, 0);
        self.vtable_pointers.push(offset);
        for entry in entries {
            self.append(&entry.to_le_bytes());
        }
        offset
    }
    fn string(&mut self, text: &str) -> usize {
        let offset = self.append(text.as_bytes());
        self.append(&[0]);
        offset
    }
    fn allocate(mut self, m: &mut GuestMemory) -> Option<u64> {
        if self.bytes.len() > LIMIT {
            return None;
        }
        let base = m.map_heap_allocation(PROCESS_HEAP, self.bytes.len()).ok()?;
        for off in self.vtable_pointers {
            put64(&mut self.bytes, off, base + off as u64 + 8);
        }
        if m.write_bytes(base, &self.bytes).is_err() {
            m.release_heap_allocation(PROCESS_HEAP, base);
            return None;
        }
        Some(base)
    }
}
struct Descriptor {
    bytes: Vec<u8>,
    pointer_fields: Vec<usize>,
}
impl Descriptor {
    fn new(size: usize) -> Self {
        Self {
            bytes: vec![0; size],
            pointer_fields: Vec::new(),
        }
    }
    fn word(&mut self, at: usize, v: u32) {
        put32(&mut self.bytes, at, v);
    }
    fn increment(&mut self, at: usize) {
        let value = u32::from_le_bytes(self.bytes[at..at + 4].try_into().expect("descriptor word"));
        self.word(at, value + 1);
    }
    fn pointer(&mut self, at: usize, offset: usize) {
        put64(&mut self.bytes, at, offset as u64);
        self.pointer_fields.push(at);
    }
    fn write(&self, m: &mut GuestMemory, base: u64, out: u64) -> u64 {
        let mut bytes = self.bytes.clone();
        for &at in &self.pointer_fields {
            let offset =
                u64::from_le_bytes(bytes[at..at + 8].try_into().expect("descriptor pointer"));
            put64(&mut bytes, at, base + offset);
        }
        if out == 0 || !m.can_write(out, bytes.len()) || m.write_bytes(out, &bytes).is_err() {
            u64::from(POINTER)
        } else {
            0
        }
    }
}
struct Named {
    name: String,
    offset: usize,
}
struct NamedDesc {
    name: String,
    desc: Descriptor,
}
enum Child {
    Buffer {
        desc: Option<Descriptor>,
        variables: Vec<Named>,
    },
    Variable {
        desc: Option<Descriptor>,
        ty: usize,
        buffer: usize,
    },
    Type {
        desc: Option<Descriptor>,
        members: Vec<Named>,
        member_names: Vec<usize>,
    },
}
struct Reflection {
    desc: Descriptor,
    buffers: Vec<Named>,
    variables: Vec<Named>,
    resources: Vec<NamedDesc>,
    signatures: [Vec<Descriptor>; 3],
    children: BTreeMap<usize, Child>,
    invalid: [usize; 3],
    thread_group: [u32; 3],
    requirements: u64,
    counters: [u32; 4],
    feature_level: u32,
    gs_primitive: u32,
    sample_frequency: bool,
}
fn by_index(items: &[Named], index: u64, fallback: usize) -> usize {
    items
        .get(index as u32 as usize)
        .map_or(fallback, |item| item.offset)
}
fn by_name(items: &[Named], m: &GuestMemory, addr: u64, fallback: usize) -> usize {
    let Some(n) = name(m, addr) else {
        return fallback;
    };
    items
        .iter()
        .find(|item| item.name == n)
        .map_or(fallback, |item| item.offset)
}
fn build_type(
    arena: &mut Arena,
    tables: &[Vec<u64>; 5],
    children: &mut BTreeMap<usize, Child>,
    ty: &xenora_dxbc::container::ShaderType,
    member_offset: u32,
) -> usize {
    let offset = arena.object(&tables[4]);
    let mut desc = Descriptor::new(40);
    for (i, v) in [
        u32::from(ty.class),
        u32::from(ty.kind),
        u32::from(ty.rows),
        u32::from(ty.columns),
        u32::from(ty.elements),
        ty.members.len() as u32,
        member_offset,
    ]
    .into_iter()
    .enumerate()
    {
        desc.word(i * 4, v);
    }
    if !ty.name.is_empty() {
        desc.pointer(32, arena.string(&ty.name));
    }
    let mut members = Vec::new();
    let mut member_names = Vec::new();
    for member in &ty.members {
        let offset = build_type(arena, tables, children, &member.ty, member.offset);
        members.push(Named {
            name: member.name.clone(),
            offset,
        });
        member_names.push(arena.string(&member.name));
    }
    children.insert(
        offset,
        Child::Type {
            desc: Some(desc),
            members,
            member_names,
        },
    );
    offset
}
fn build_reflection(
    c: &Container<'_>,
    tables: &[Vec<u64>; 5],
    is12: bool,
) -> Option<(Arena, Reflection)> {
    let shader = c.shader().ok()?;
    let reflection = c.reflection().ok()?;
    let input = c.input_signature().ok()?;
    let output = c.output_signature().ok()?;
    let patch = c.patch_signature().ok()?;
    let stats = c.statistics().ok()?;
    let mut arena = Arena {
        bytes: Vec::new(),
        vtable_pointers: Vec::new(),
    };
    arena.object(&tables[1]);
    let invalid = [
        arena.object(&tables[2]),
        arena.object(&tables[3]),
        arena.object(&tables[4]),
    ];
    let mut children = BTreeMap::new();
    children.insert(
        invalid[0],
        Child::Buffer {
            desc: None,
            variables: Vec::new(),
        },
    );
    children.insert(
        invalid[1],
        Child::Variable {
            desc: None,
            ty: invalid[2],
            buffer: invalid[0],
        },
    );
    children.insert(
        invalid[2],
        Child::Type {
            desc: None,
            members: Vec::new(),
            member_names: Vec::new(),
        },
    );
    let mut desc = Descriptor::new(160);
    let program = c.chunk(*b"SHEX").or_else(|| c.chunk(*b"SHDR"))?;
    let version = u32::from_le_bytes(program.get(..4)?.try_into().ok()?);
    desc.word(0, version);
    desc.pointer(8, arena.string(&reflection.creator));
    for (i, v) in [
        reflection.flags,
        reflection.constant_buffers.len() as u32,
        reflection.resource_bindings.len() as u32,
        input.len() as u32,
        output.len() as u32,
        stats
            .words
            .first()
            .copied()
            .unwrap_or(shader.instructions.len() as u32),
        stats.words.get(1).copied().unwrap_or_else(|| {
            shader
                .instructions
                .iter()
                .find(|i| i.opcode == 104)
                .and_then(|i| i.data.first())
                .copied()
                .unwrap_or(0)
        }),
    ]
    .into_iter()
    .enumerate()
    {
        desc.word(16 + i * 4, v);
    }
    let mut buffers = Vec::new();
    let mut variables = Vec::new();
    for cb in &reflection.constant_buffers {
        let offset = arena.object(&tables[2]);
        let mut cb_desc = Descriptor::new(24);
        cb_desc.pointer(0, arena.string(&cb.name));
        for (i, v) in [cb.kind, cb.variables.len() as u32, cb.size, cb.flags]
            .into_iter()
            .enumerate()
        {
            cb_desc.word(8 + i * 4, v);
        }
        let mut cb_variables = Vec::new();
        for var in &cb.variables {
            let var_offset = arena.object(&tables[3]);
            let ty = build_type(&mut arena, tables, &mut children, &var.ty, 0);
            let mut var_desc = Descriptor::new(48);
            var_desc.pointer(0, arena.string(&var.name));
            for (i, v) in [var.offset, var.size, var.flags].into_iter().enumerate() {
                var_desc.word(8 + i * 4, v);
            }
            if !var.default_value.is_empty() {
                var_desc.pointer(24, arena.append(&var.default_value));
            }
            for (i, v) in [
                var.start_texture,
                var.texture_size,
                var.start_sampler,
                var.sampler_size,
            ]
            .into_iter()
            .enumerate()
            {
                var_desc.word(32 + i * 4, v);
            }
            children.insert(
                var_offset,
                Child::Variable {
                    desc: Some(var_desc),
                    ty,
                    buffer: offset,
                },
            );
            cb_variables.push(Named {
                name: var.name.clone(),
                offset: var_offset,
            });
            variables.push(Named {
                name: var.name.clone(),
                offset: var_offset,
            });
        }
        children.insert(
            offset,
            Child::Buffer {
                desc: Some(cb_desc),
                variables: cb_variables,
            },
        );
        buffers.push(Named {
            name: cb.name.clone(),
            offset,
        });
    }
    let resources = reflection
        .resource_bindings
        .iter()
        .map(|resource| {
            let mut desc = Descriptor::new(if is12 { 48 } else { 40 });
            desc.pointer(0, arena.string(&resource.name));
            for (i, v) in [
                resource.kind,
                resource.bind_point,
                resource.bind_count,
                resource.flags,
                resource.return_type,
                resource.dimension,
                resource.samples,
            ]
            .into_iter()
            .enumerate()
            {
                desc.word(8 + 4 * i, v);
            }
            if is12 {
                desc.word(36, resource.space);
                desc.word(40, resource.id);
            }
            NamedDesc {
                name: resource.name.clone(),
                desc,
            }
        })
        .collect();
    desc.word(124, patch.len() as u32);
    let mut sample_frequency = input.iter().any(|p| p.system_value == 10);
    let mut signatures = [Vec::new(), Vec::new(), Vec::new()];
    for (i, parameters) in [input, output, patch].into_iter().enumerate() {
        for p in parameters {
            let mut desc = Descriptor::new(40);
            desc.pointer(0, arena.string(&p.name));
            for (j, v) in [
                p.semantic_index,
                p.register,
                p.system_value,
                p.component_type,
            ]
            .into_iter()
            .enumerate()
            {
                desc.word(8 + 4 * j, v);
            }
            desc.bytes[24] = p.mask;
            desc.bytes[25] = p.read_write_mask;
            desc.word(28, p.stream);
            desc.word(32, p.min_precision);
            signatures[i].push(desc);
        }
    }
    // In the container feature mask bit 1 denotes raw/structured-buffer support;
    // the reflection flag at bit 1 instead denotes forced early depth/stencil.
    let mut requirements = match c.chunk(*b"SFI0") {
        Some(bytes) => u64::from_le_bytes(bytes.try_into().ok()?) & !2,
        None => 0,
    };
    let mut counters = [0; 4];
    let mut gs_primitive = 0;
    for inst in &shader.instructions {
        // Counts absent from the verified legacy STAT prefix are classified
        // directly from the documented token opcodes. These counts describe
        // the stored program and have not been compared with Windows FXC.
        let count_offset = match inst.opcode {
            105 => 44,                       // indexable temporary arrays
            95..=103 => 52,                  // input/output declarations
            69 | 72 | 109 | 127 => 56,       // normal texture sampling
            45 | 46 | 163 | 165 | 167 => 60, // loads
            70 | 71 | 126 | 128 => 64,       // comparisons
            74 => 68,                        // bias
            73 => 72,                        // gradient
            0 | 14..=17 | 24..=26 | 29 | 47 | 49..=52 | 56 | 57 | 64..=68 | 75 | 77 | 129 => 76,
            30 | 32..=42 => 80,
            78..=85 | 132 | 133 => 84,
            2 | 4 | 7 | 18 | 21..=23 | 48 | 62 => 88,
            3 | 5 | 8 | 31 | 63 | 76 => 92,
            9 | 118 => 104,
            19 | 117 => 108,
            190 => 148,
            169..=189 => 152,
            164 | 166 | 168 => 156,
            _ => 0,
        };
        if count_offset != 0 {
            desc.increment(count_offset);
        }
        match inst.opcode {
            20 | 119 => {
                desc.increment(104);
                desc.increment(108);
            }
            53 if inst.controls >> 11 == 3 => desc.word(48, (inst.data.len() / 4) as u32),
            92 => desc.word(112, (inst.controls >> 11) & 63),
            93 => {
                gs_primitive = (inst.controls >> 11) & 63;
                desc.word(120, gs_primitive);
            }
            94 => desc.word(116, inst.data[0]),
            98..=100 => sample_frequency |= matches!((inst.controls >> 11) & 15, 6 | 7),
            106 => {
                for (token_bit, flag_bit) in [(12, 0), (13, 1), (16, 4), (17, 5), (18, 6)] {
                    if inst.controls & (1 << token_bit) != 0 {
                        requirements |= 1 << flag_bit;
                    }
                }
            }
            147 | 148 => desc.word(132, (inst.controls >> 11) & 63),
            149 => desc.word(144, (inst.controls >> 11) & 7),
            150 => desc.word(140, (inst.controls >> 11) & 7),
            151 => desc.word(136, (inst.controls >> 11) & 7),
            206 => desc.word(128, inst.data[0]),
            _ => {}
        }
        let index = match inst.opcode {
            54 => 0,
            55 => 1,
            27 | 28 | 43 | 86 | 130 | 131 | 201 | 202 | 214..=217 => 2,
            1 | 41 | 42 | 59 | 60 | 85 | 87 | 134..=141 => 3,
            _ => continue,
        };
        counters[index] += 1;
    }
    let thread_group = shader.thread_group_size().unwrap_or([0; 3]);
    thread_group
        .into_iter()
        .try_fold(1u32, |total, size| total.checked_mul(size))?;
    let feature_level = match version & 0xff {
        0x40 => 0xa000,
        0x41 => 0xa100,
        _ => 0xb000,
    };
    Some((
        arena,
        Reflection {
            desc,
            buffers,
            variables,
            resources,
            signatures,
            children,
            invalid,
            thread_group,
            requirements,
            counters,
            feature_level,
            gs_primitive,
            sample_frequency,
        },
    ))
}

pub(crate) fn d3d_reflect(
    ctx: &mut ServiceContext<'_>,
    src: u64,
    size: u64,
    interface: u64,
    out: u64,
) -> Outcome<u32> {
    if !zero_output(ctx.memory, out) {
        return Ok(POINTER);
    }
    let iid = match iid(ctx.memory, interface) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    if iid != REFLECT11 && iid != REFLECT12 {
        return Ok(NOINTERFACE);
    }
    let bytes = match input(ctx.memory, src, size) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let Ok(container) = Container::parse(&bytes) else {
        return Ok(INVALID);
    };
    let mut state = ctx.state.d3dcompiler.lock().expect("d3dcompiler state");
    if state.roots.len() >= MAX_OBJECTS {
        return Ok(OOM);
    }
    let Some((arena, reflection)) = build_reflection(&container, &state.tables, iid == REFLECT12)
    else {
        return Ok(INVALID);
    };
    let Some(base) = arena.allocate(ctx.memory) else {
        return Ok(OOM);
    };
    if ctx.memory.write_u64(out, base).is_err() {
        ctx.memory.release_heap_allocation(PROCESS_HEAP, base);
        return Ok(POINTER);
    }
    for &offset in reflection.children.keys() {
        state.owners.insert(base + offset as u64, base);
    }
    state.roots.insert(
        base,
        Root {
            refs: 1,
            iid,
            kind: Kind::Reflection(Box::new(reflection)),
        },
    );
    Ok(0)
}

fn root_method(
    s: &mut State,
    m: &mut GuestMemory,
    a: &Win64Args,
    table: usize,
    slot: usize,
) -> Outcome<u64> {
    let Some(root) = s.roots.get_mut(&a.rcx) else {
        return Ok(
            if slot == 0 || table == 1 && matches!(slot, 3 | 6..=9 | 11 | 19) {
                u64::from(INVALID)
            } else {
                0
            },
        );
    };
    if (table == 0) != (root.iid == BLOB) {
        return Ok(u64::from(INVALID));
    }
    match slot {
        0 => {
            if !zero_output(m, a.r8) {
                return Ok(u64::from(POINTER));
            }
            let interface = match iid(m, a.rdx) {
                Ok(v) => v,
                Err(e) => return Ok(u64::from(e)),
            };
            if interface != UNKNOWN && interface != root.iid {
                return Ok(u64::from(NOINTERFACE));
            }
            let Some(refs) = root.refs.checked_add(1) else {
                return Ok(u64::from(OOM));
            };
            m.write_u64(a.r8, a.rcx).map_err(fault)?;
            root.refs = refs;
            Ok(0)
        }
        1 => {
            root.refs = root.refs.checked_add(1).ok_or(FAULT)?;
            Ok(u64::from(root.refs))
        }
        2 => {
            root.refs -= 1;
            let refs = root.refs;
            if refs == 0 {
                let root = s.roots.remove(&a.rcx).ok_or(FAULT)?;
                if let Kind::Reflection(reflection) = root.kind {
                    for offset in reflection.children.keys() {
                        s.owners.remove(&(a.rcx + *offset as u64));
                    }
                }
                if !m.release_heap_allocation(PROCESS_HEAP, a.rcx) {
                    return Err(FAULT);
                }
            }
            Ok(u64::from(refs))
        }
        _ => match &root.kind {
            Kind::Blob { data, length } => Ok(if slot == 3 { *data } else { *length }),
            Kind::Reflection(reflection) => reflection_method(reflection, m, a, slot),
        },
    }
}
fn reflection_method(
    r: &Reflection,
    m: &mut GuestMemory,
    a: &Win64Args,
    slot: usize,
) -> Outcome<u64> {
    let invalid = u64::from(INVALID);
    if matches!(slot, 6..=9 | 11) && a.r8 == 0 {
        return Ok(u64::from(POINTER));
    }
    let base = a.rcx;
    let child = |offset: usize| base + offset as u64;
    Ok(match slot {
        3 => r.desc.write(m, base, a.rdx),
        4 => child(by_index(&r.buffers, a.rdx, r.invalid[0])),
        5 => child(by_name(&r.buffers, m, a.rdx, r.invalid[0])),
        6 => r
            .resources
            .get(a.rdx as u32 as usize)
            .map_or(invalid, |x| x.desc.write(m, base, a.r8)),
        7..=9 => r.signatures[slot - 7]
            .get(a.rdx as u32 as usize)
            .map_or(invalid, |x| x.write(m, base, a.r8)),
        10 => child(by_name(&r.variables, m, a.rdx, r.invalid[1])),
        11 => {
            let Some(n) = name(m, a.rdx) else {
                return Ok(u64::from(if a.rdx == 0 { POINTER } else { INVALID }));
            };
            r.resources
                .iter()
                .find(|x| x.name == n)
                .map_or(invalid, |x| x.desc.write(m, base, a.r8))
        }
        12..=15 => u64::from(r.counters[slot - 12]),
        16 => u64::from(r.gs_primitive),
        17 => u64::from(r.sample_frequency),
        18 => 0,
        19 => {
            if a.rdx == 0 || !m.can_write(a.rdx, 4) || m.write_u32(a.rdx, r.feature_level).is_err()
            {
                u64::from(POINTER)
            } else {
                0
            }
        }
        20 => {
            for ptr in [a.rdx, a.r8, a.r9] {
                if ptr != 0 {
                    m.check_write(ptr, 4).map_err(fault)?;
                }
            }
            for (ptr, value) in [a.rdx, a.r8, a.r9].into_iter().zip(r.thread_group) {
                if ptr != 0 {
                    m.write_u32(ptr, value).map_err(fault)?;
                }
            }
            r.thread_group.into_iter().map(u64::from).product()
        }
        21 => r.requirements,
        _ => return Err(FAULT),
    })
}
fn child_method(
    s: &State,
    m: &mut GuestMemory,
    a: &Win64Args,
    table: usize,
    slot: usize,
) -> Outcome<u64> {
    let invalid = u64::from(INVALID);
    let Some(&base) = s.owners.get(&a.rcx) else {
        return Ok(if slot == 0 { invalid } else { 0 });
    };
    let Some(Root {
        kind: Kind::Reflection(r),
        ..
    }) = s.roots.get(&base)
    else {
        return Err(FAULT);
    };
    let child = |offset: usize| base + offset as u64;
    let descriptor = |d: &Option<Descriptor>, m: &mut GuestMemory| {
        if a.rdx == 0 {
            return u64::from(POINTER);
        }
        d.as_ref().map_or(invalid, |d| d.write(m, base, a.rdx))
    };
    Ok(match r.children.get(&((a.rcx - base) as usize)) {
        Some(Child::Buffer { desc, variables }) if table == 2 => match slot {
            0 => descriptor(desc, m),
            1 => child(by_index(variables, a.rdx, r.invalid[1])),
            2 => child(by_name(variables, m, a.rdx, r.invalid[1])),
            _ => return Err(FAULT),
        },
        Some(Child::Variable { desc, ty, buffer }) if table == 3 => match slot {
            0 => descriptor(desc, m),
            1 => child(*ty),
            2 => child(*buffer),
            3 => u64::from(u32::MAX),
            _ => return Err(FAULT),
        },
        Some(Child::Type {
            desc,
            members,
            member_names,
        }) if table == 4 => match slot {
            0 => descriptor(desc, m),
            1 => child(by_index(members, a.rdx, r.invalid[2])),
            2 => child(by_name(members, m, a.rdx, r.invalid[2])),
            3 => member_names
                .get(a.rdx as u32 as usize)
                .map_or(0, |&o| child(o)),
            4 | 9 | 10 => u64::from(NOTIMPL),
            5 | 6 | 8 => child(r.invalid[2]),
            7 => 0,
            _ => return Err(FAULT),
        },
        _ => invalid,
    })
}
pub(super) fn register(registry: &mut ImportRegistry, service: &Arc<ServicesState>) {
    let names: [&[&str]; 5] = [
        &[
            "BlobQueryInterface",
            "BlobAddRef",
            "BlobRelease",
            "BlobGetBufferPointer",
            "BlobGetBufferSize",
        ],
        &[
            "ReflectionQueryInterface",
            "ReflectionAddRef",
            "ReflectionRelease",
            "ReflectionGetDesc",
            "ReflectionGetConstantBufferByIndex",
            "ReflectionGetConstantBufferByName",
            "ReflectionGetResourceBindingDesc",
            "ReflectionGetInputParameterDesc",
            "ReflectionGetOutputParameterDesc",
            "ReflectionGetPatchConstantParameterDesc",
            "ReflectionGetVariableByName",
            "ReflectionGetResourceBindingDescByName",
            "ReflectionGetMovInstructionCount",
            "ReflectionGetMovcInstructionCount",
            "ReflectionGetConversionInstructionCount",
            "ReflectionGetBitwiseInstructionCount",
            "ReflectionGetGSInputPrimitive",
            "ReflectionIsSampleFrequencyShader",
            "ReflectionGetNumInterfaceSlots",
            "ReflectionGetMinFeatureLevel",
            "ReflectionGetThreadGroupSize",
            "ReflectionGetRequiresFlags",
        ],
        &[
            "BufferGetDesc",
            "BufferGetVariableByIndex",
            "BufferGetVariableByName",
        ],
        &[
            "VariableGetDesc",
            "VariableGetType",
            "VariableGetBuffer",
            "VariableGetInterfaceSlot",
        ],
        &[
            "TypeGetDesc",
            "TypeGetMemberTypeByIndex",
            "TypeGetMemberTypeByName",
            "TypeGetMemberTypeName",
            "TypeIsEqual",
            "TypeGetSubType",
            "TypeGetBaseClass",
            "TypeGetNumInterfaces",
            "TypeGetInterfaceByIndex",
            "TypeIsOfType",
            "TypeImplementsInterface",
        ],
    ];
    for (table, methods) in names.iter().enumerate() {
        let mut entries = Vec::new();
        for (slot, name) in methods.iter().enumerate() {
            let state = Arc::clone(&service.d3dcompiler);
            registry.register_with_status(
                INTERNAL,
                name,
                ServiceStatus::Partial,
                move |a, _, m| {
                    let mut s = state.lock().expect("d3dcompiler state");
                    if table < 2 {
                        root_method(&mut s, m, a, table, slot)
                    } else {
                        child_method(&s, m, a, table, slot)
                    }
                },
            );
            entries.push(
                registry.dynamic_trampolines().expose(
                    registry
                        .service_index(INTERNAL, name)
                        .expect("reflection slot"),
                ),
            );
        }
        service
            .d3dcompiler
            .lock()
            .expect("d3dcompiler state")
            .tables[table] = entries;
    }
}
