// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded x86-64 to ARM64 Dynamic Binary Translation (DBT) engine for Xenora.
//!
//! Compiles decoded x86-64 basic blocks to native Apple Silicon ARM64 machine code,
//! executes them in a W^X code cache, and manages host-service dispatch and fallbacks.

use crate::arm64::{
    Arm64Assembler, Condition, SP, X0, X1, X2, X3, X4, X5, X6, X7, X8, X9, X10, X11, X12, X13, X14,
    X15, X16, X17, X19, X20, X21, X29, X30, XZR,
};
use crate::cpu::{CpuState, ExecutionResult, ExitReason, RFlags, Register};
use crate::dbt_cache::{
    CacheBenchmarkSnapshot, CacheError, CacheIdentity, CachedTranslation,
    PersistentTranslationCache,
};
use crate::jit::{JitBlock, JitBranchSite, JitError, JitMemory};
use crate::memory::{GuestMemory, MemoryPermissions};
use crate::softfloat::Fused as FusedOperation;
use crate::x86_decode::{Encoding, Insn, MemOperand, RegOperand, RmOperand, Segment, decode};
use crate::x86_exec;
use crate::x86_float::{FusedShape, fused_shape};
use crate::x86_table::{FORMS, Op, lane_binary_rule};
use std::cmp::Reverse;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

const MAX_BLOCK_INSTRUCTIONS: usize = 16;

// A native code cache is separate from guest XMem and is not a process RSS cap.
const JIT_MIB: usize = 1024 * 1024;

fn hosted_jit_capacity(ram: Option<u64>, override_mib: Option<&str>) -> usize {
    // One 256th of physical memory, bounded to 8-128 MiB by default.
    let default = ram
        .map(|bytes| (bytes / 256 / JIT_MIB as u64).clamp(8, 128) as usize)
        .unwrap_or(16);
    let mib = override_mib
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| (1..=256).contains(value))
        .unwrap_or(default);
    mib * JIT_MIB
}

#[cfg(target_os = "macos")]
fn hosted_ram_bytes() -> Option<u64> {
    let mut bytes = 0u64;
    let mut len = std::mem::size_of::<u64>();
    // SAFETY: read-only sysctl, valid output and length buffers.
    let result = unsafe {
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&mut bytes as *mut u64).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (result == 0 && len == std::mem::size_of::<u64>() && bytes != 0).then_some(bytes)
}

#[cfg(not(target_os = "macos"))]
fn hosted_ram_bytes() -> Option<u64> {
    None
}

/// Registered guest host-service handler function.
pub type HostServiceFn =
    Box<dyn Fn(&mut CpuState, &mut GuestMemory) -> Result<(), ExitReason> + Send + Sync>;

/// Diagnostic execution counters for DBT runtime profiling.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DbtMetrics {
    pub blocks_compiled: usize,
    pub cache_hits: usize,
    pub cache_misses: usize,
    /// Cached blocks discarded because the guest bytes they were translated
    /// from changed or became unreadable. Each also counts as a cache miss.
    pub blocks_invalidated: usize,
    pub native_bytes_emitted: usize,
    pub dbt_dispatches: usize,
    pub instructions_executed: usize,
    /// Instructions run by the shared Rust semantics instead of ARM64 code.
    pub interpreter_fallbacks: usize,
    pub service_calls: usize,
}

/// Execution-time counters separated from [`DbtMetrics`] because other tools
/// construct that public struct field by field.
///
/// Collection is opt-in with [`DbtEngine::set_profiling`]: diagnostic timing
/// must not tax normal guest execution. Times are accumulated with a monotonic
/// host clock around the dispatcher's own work and the native call. They
/// describe this process, not guest time, and are not comparable across hosts
/// or build configurations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DbtProfile {
    /// Time selecting a cached or newly translated block, including source
    /// verification.
    pub block_selection_ns: u128,
    /// Time translating a block: decode, lower and emit into the code cache.
    pub translation_ns: u128,
    /// Portion of translation spent decoding guest instructions.
    pub decode_ns: u128,
    /// Portion of translation spent lowering and assembling ARM64 code.
    pub codegen_ns: u128,
    /// Portion of translation spent copying and invalidating the JIT cache.
    pub jit_publish_ns: u128,
    /// Time executing translated ARM64 code, including followed links.
    pub dispatch_ns: u128,
    /// Successful block translations, matching `DbtMetrics::blocks_compiled`.
    pub translations: u64,
    /// Guest instructions decoded by those translations.
    pub translated_guest_instructions: u64,
    /// Calls from translated code into the checked guest-memory helpers.
    pub guest_memory_helper_calls: u64,
    /// Cached guest source bytes compared to detect self-modifying code.
    pub verified_cache_bytes: u64,
}

/// A point-in-time view of [`DbtProfile`] with derived code-cache ratios.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DbtProfileSnapshot {
    pub block_selection_ns: u128,
    pub translation_ns: u128,
    pub decode_ns: u128,
    pub codegen_ns: u128,
    pub jit_publish_ns: u128,
    pub dispatch_ns: u128,
    pub translations: u64,
    pub translated_guest_instructions: u64,
    pub guest_memory_helper_calls: u64,
    pub verified_cache_bytes: u64,
    /// Native bytes currently committed in the W^X code cache.
    pub code_cache_used_bytes: usize,
    /// Aligned capacity of that code cache.
    pub code_cache_capacity_bytes: usize,
    /// `code_cache_used_bytes * 1_000_000 / code_cache_capacity_bytes`, or
    /// zero when capacity is zero.
    pub code_cache_utilization_ppm: u64,
    /// `native_bytes_emitted * 1_000_000 / translated_guest_instructions`,
    /// or zero before the first translation. Blocks are counted once even
    /// when the same guest bytes are translated again after a rewrite.
    pub emitted_native_bytes_per_guest_instruction_ppm: u64,
}

/// Counters for direct block linking.
///
/// They are kept apart from [`DbtMetrics`], whose fields other tools list one
/// by one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinkMetrics {
    /// Links the dispatcher installed from a static successor of a block to
    /// the full block it selected next for that address.
    pub links_installed: usize,
    /// Block transitions made by following a link in native code, without
    /// returning to the dispatcher.
    pub links_followed: usize,
    /// Complete CMP flag writebacks avoided on verified links whose first
    /// instruction overwrites every arithmetic flag before any observation.
    pub flag_spills_elided: usize,
    /// Exits at a static successor that returned to the dispatcher instead:
    /// no link yet, a target not verified in the current epoch, too little
    /// budget left, or a chain that had to stop.
    pub link_fallbacks: usize,
    /// Times the verification epoch advanced. Each makes every link target
    /// unverified until the dispatcher selects and checks it again.
    pub epochs: usize,
    /// Link targets retired because their guest bytes changed. A retired
    /// target is never entered through a link again.
    pub targets_retired: usize,
    /// Guest code bytes the dispatcher compared to confirm its cache hits.
    /// A followed link skips this check.
    pub bytes_verified: usize,
}

/// Maximum number of blocks retained in a hot-block profile snapshot.
pub const HOT_BLOCK_PROFILE_CAPACITY: usize = 64;

/// One measured block in a hot-block profile.
///
/// The table ranks blocks by `guest_instructions`, the guest work attributed to
/// the block, and reports how many dispatcher entries produced that work. It
/// does not measure host nanoseconds: recording a timestamp on every block
/// entry would make the profiler itself a large part of short workloads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HotBlockEntry {
    /// Guest address of the block's first instruction.
    pub start_rip: u64,
    /// Dispatcher block limit, which distinguishes shortened blocks at a
    /// budget boundary from a full block at the same address.
    pub block_limit: usize,
    /// Dispatcher entries that selected this block.
    pub executions: u64,
    /// Guest instructions completed when this block was selected. A faulting
    /// block contributes only the instructions that completed before it.
    pub guest_instructions: u64,
    /// Guest code bytes the translation was made from.
    pub source_bytes: usize,
    /// Native bytes emitted for the translation.
    pub native_bytes: usize,
}

/// Bounded snapshot of the hottest translated blocks.
///
/// Blocks are ordered by guest instructions, then executions, then guest
/// address and block limit for a stable tie-break. Totals count every sampled
/// dispatch, including blocks that did not fit in the bounded table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HotBlockProfile {
    /// Whether recording was enabled when the snapshot was taken.
    pub enabled: bool,
    /// Dispatcher entries included in the totals.
    pub recorded_dispatches: u64,
    /// Guest instructions included in the totals.
    pub recorded_guest_instructions: u64,
    /// Dispatcher entries whose block was not retained after evictions.
    pub untracked_dispatches: u64,
    /// Guest instructions from entries whose block was not retained.
    pub untracked_guest_instructions: u64,
    /// Bounded-table replacements made by lower-ranked incoming blocks.
    pub evicted_blocks: u64,
    /// At most [`HOT_BLOCK_PROFILE_CAPACITY`] blocks, hottest first.
    pub blocks: Vec<HotBlockEntry>,
}

impl HotBlockEntry {
    fn key(self) -> (u64, usize) {
        (self.start_rip, self.block_limit)
    }

    fn score(self) -> (u64, u64, u64, usize) {
        (
            self.guest_instructions,
            self.executions,
            self.start_rip,
            self.block_limit,
        )
    }
}

#[derive(Clone, Debug)]
struct HotBlockProfiler {
    enabled: bool,
    slots: Vec<Option<HotBlockEntry>>,
    recorded_dispatches: u64,
    recorded_guest_instructions: u64,
    untracked_dispatches: u64,
    untracked_guest_instructions: u64,
    evicted_blocks: u64,
}

impl Default for HotBlockProfiler {
    fn default() -> Self {
        Self {
            enabled: false,
            slots: vec![None; HOT_BLOCK_PROFILE_CAPACITY],
            recorded_dispatches: 0,
            recorded_guest_instructions: 0,
            untracked_dispatches: 0,
            untracked_guest_instructions: 0,
            evicted_blocks: 0,
        }
    }
}

impl HotBlockProfiler {
    #[inline]
    fn record(
        &mut self,
        key: (u64, usize),
        executed: usize,
        source_bytes: usize,
        native_bytes: usize,
    ) {
        if !self.enabled {
            return;
        }
        let executed = executed as u64;
        self.recorded_dispatches += 1;
        self.recorded_guest_instructions += executed;

        if let Some(entry) = self
            .slots
            .iter_mut()
            .find_map(|slot| slot.as_mut().filter(|entry| entry.key() == key))
        {
            entry.executions += 1;
            entry.guest_instructions += executed;
            entry.source_bytes = source_bytes;
            entry.native_bytes = native_bytes;
            return;
        }

        let incoming = HotBlockEntry {
            start_rip: key.0,
            block_limit: key.1,
            executions: 1,
            guest_instructions: executed,
            source_bytes,
            native_bytes,
        };
        if let Some(empty) = self.slots.iter_mut().find(|slot| slot.is_none()) {
            *empty = Some(incoming);
            return;
        }

        let least = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| slot.map(|entry| (index, entry.score())))
            .min_by_key(|&(_, score)| score);
        if let Some((index, least_score)) = least
            && incoming.score() > least_score
        {
            self.slots[index] = Some(incoming);
            self.evicted_blocks += 1;
        } else {
            self.untracked_dispatches += 1;
            self.untracked_guest_instructions += executed;
        }
    }

    fn reset(&mut self) {
        self.slots.fill(None);
        self.recorded_dispatches = 0;
        self.recorded_guest_instructions = 0;
        self.untracked_dispatches = 0;
        self.untracked_guest_instructions = 0;
        self.evicted_blocks = 0;
    }

    fn snapshot(&self, enabled: bool) -> HotBlockProfile {
        let mut blocks = self.slots.iter().flatten().copied().collect::<Vec<_>>();
        blocks.sort_unstable_by_key(|entry| Reverse(entry.score()));
        HotBlockProfile {
            enabled,
            recorded_dispatches: self.recorded_dispatches,
            recorded_guest_instructions: self.recorded_guest_instructions,
            untracked_dispatches: self.untracked_dispatches,
            untracked_guest_instructions: self.untracked_guest_instructions,
            evicted_blocks: self.evicted_blocks,
            blocks,
        }
    }
}

/// The verification epoch of a retired link target. Live epochs start at 1.
const RETIRED_EPOCH: u64 = 0;

/// Where a link enters a translated full block. Read by the exit stubs of the
/// blocks linked to it.
#[repr(C)]
struct LinkTarget {
    /// The engine epoch in which the dispatcher last selected this block for
    /// `start` and found its guest bytes unchanged, or [`RETIRED_EPOCH`].
    verified_epoch: u64,
    /// Guest address of the block's first instruction.
    start: u64,
    /// Host address of the block's first instruction after the prologue.
    body: u64,
    /// Set from the actual decoded first instruction of this translation.
    /// It is only consulted after the ordinary RIP, epoch and budget guards.
    first_overwrites_flags: u64,
    native_block: Option<JitBlock>,
    body_word: usize,
}

/// One successor of a block: the guest address control reaches and the
/// target installed for it, or 0. Static successors have a fixed RIP.
#[repr(C)]
struct LinkSlot {
    target: u64,
    rip: u64,
    branch_site: Option<JitBranchSite>,
    /// Dynamic successors are trained on the actual guest RIP.
    dynamic: bool,
}

const TARGET_EPOCH_OFFSET: u32 = std::mem::offset_of!(LinkTarget, verified_epoch) as u32;
const TARGET_START_OFFSET: u32 = std::mem::offset_of!(LinkTarget, start) as u32;
const TARGET_BODY_OFFSET: u32 = std::mem::offset_of!(LinkTarget, body) as u32;
const TARGET_FLAGS_OFFSET: u32 = std::mem::offset_of!(LinkTarget, first_overwrites_flags) as u32;
const SLOT_TARGET_OFFSET: u32 = std::mem::offset_of!(LinkSlot, target) as u32;
const SLOT_RIP_OFFSET: u32 = std::mem::offset_of!(LinkSlot, rip) as u32;

/// Per-execution return-address stack. Entries name arena-owned continuation
/// slots, never executable addresses. Clearing the depth makes all entries
/// unreachable before the arena is recycled or the epoch is advanced.
const RETURN_STACK_CAPACITY: usize = 32;
#[derive(Default)]
#[repr(C)]
struct ReturnStack {
    depth: u64,
    slots: [u64; RETURN_STACK_CAPACITY],
}

const RETURN_STACK_DEPTH_OFFSET: u32 = std::mem::offset_of!(ReturnStack, depth) as u32;
const RETURN_STACK_SLOTS_OFFSET: u16 = std::mem::offset_of!(ReturnStack, slots) as u16;

/// Bounded, direct-mapped guest RIP lookup. Entries are populated only by
/// dispatcher-selected full blocks and live exclusively within one execute.
const RIP_HASH_SLOTS: usize = 64;
const RIP_HASH_MASK: u64 = (RIP_HASH_SLOTS - 1) as u64;

fn rip_hash_index(rip: u64) -> usize {
    ((rip ^ (rip >> 4)) & RIP_HASH_MASK) as usize
}

/// Counters for the optional second prediction path after a dynamic-site or
/// return-stack candidate fails. Probes may miss on key or epoch. The table
/// is only probed when another full block is within the instruction budget.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RipHashMetrics {
    pub probes: usize,
    pub followed: usize,
    pub insertions: usize,
    pub evictions: usize,
}

/// The link records of one translated full block.
struct BlockLinks {
    target: LinkTarget,
    /// A block has at most two static successors (both sides of a `Jcc`)
    /// or one dynamic successor. A CALL can reserve slot 1 for its continuation.
    slots: [LinkSlot; 2],
    native_branch_publication: bool,
    dynamic_link_prediction: bool,
    return_stack_prediction: bool,
    rip_hash_prediction: bool,
    /// A terminal CMP/Jcc whose outgoing link may avoid flag writeback.
    deferred_compare: Option<DeferredCompare>,
    branch_words: [Option<usize>; 2],
}

/// Owner of every [`BlockLinks`]. Emitted code embeds their host addresses and
/// slots point at them, so each lives at a fixed address until the engine,
/// with its code cache, is dropped. They are allocated in chunks, so
/// translating a block does not allocate.
#[derive(Default)]
struct LinkArena {
    chunks: Vec<*mut [BlockLinks]>,
    /// Records handed out from the last chunk.
    used: usize,
}

const LINK_CHUNK: usize = 64;

impl LinkArena {
    fn allocate(
        &mut self,
        start: u64,
        native_branch_publication: bool,
        dynamic_link_prediction: bool,
        return_stack_prediction: bool,
        rip_hash_prediction: bool,
    ) -> *mut BlockLinks {
        if self.chunks.is_empty() || self.used == LINK_CHUNK {
            let chunk: Box<[BlockLinks]> = (0..LINK_CHUNK)
                .map(|_| BlockLinks {
                    target: LinkTarget {
                        verified_epoch: RETIRED_EPOCH,
                        start: 0,
                        body: 0,
                        first_overwrites_flags: 0,
                        native_block: None,
                        body_word: 0,
                    },
                    slots: [
                        LinkSlot {
                            target: 0,
                            rip: 0,
                            branch_site: None,
                            dynamic: false,
                        },
                        LinkSlot {
                            target: 0,
                            rip: 0,
                            branch_site: None,
                            dynamic: false,
                        },
                    ],
                    native_branch_publication: false,
                    dynamic_link_prediction: false,
                    return_stack_prediction: false,
                    rip_hash_prediction: false,
                    deferred_compare: None,
                    branch_words: [None; 2],
                })
                .collect();
            self.chunks.push(Box::into_raw(chunk));
            self.used = 0;
        }
        let chunk = self.chunks[self.chunks.len() - 1];
        // SAFETY: `used` < LINK_CHUNK, so the record is inside the chunk,
        // and no other pointer to it has been handed out.
        unsafe {
            let links = chunk.cast::<BlockLinks>().add(self.used);
            (*links).target.start = start;
            (*links).native_branch_publication = native_branch_publication;
            (*links).dynamic_link_prediction = dynamic_link_prediction;
            (*links).return_stack_prediction = return_stack_prediction;
            (*links).rip_hash_prediction = rip_hash_prediction;
            self.used += 1;
            links
        }
    }
}

impl Drop for LinkArena {
    fn drop(&mut self) {
        for chunk in self.chunks.drain(..) {
            // SAFETY: each chunk came from `Box::into_raw` and is freed once.
            drop(unsafe { Box::from_raw(chunk) });
        }
    }
}

/// Pages are 4 KiB, the smallest x86-64 page; a store can only write
/// The guest pages that hold bytes of cached translations, as sorted,
/// disjoint and non-adjacent half-open runs of page numbers.
#[derive(Default)]
/// A translated block and the guest bytes it was translated from.
///
/// A cached block is only valid while those bytes are still executable at the
/// same address. Guest stores into code (Intel SDM Vol. 3A 11.6) and a different
/// address space at the same address both change them.
struct CachedBlock {
    code: *const u8,
    start: u64,
    source: Box<[u8]>,
    /// Link records of a full block; null for a budget-limited one.
    links: *mut BlockLinks,
    /// Native bytes emitted for this translation, for hot-block reporting.
    native_bytes: usize,
}

/// One decoded basic block and exactly the guest bytes its decoder consumed.
struct DecodedBlock {
    insns: Box<[Insn]>,
    next_rip: u64,
    source: Box<[u8]>,
}

/// Result of translating decoded instructions into ARM64 words.
///
/// The same emission path serves a cold translation and the fresh translation
/// that validates a persistent-cache entry. Validation passes no link records,
/// so it rejects any entry whose words would require host addresses.
struct EmittedWords {
    /// Word offset of the first guest instruction, for a link target body.
    body: usize,
    /// Whether every emitted word is free of host pointers and direct links.
    portable: bool,
}

/// A block the dispatcher selected: its entry point, link records and the
/// identity and translation sizes needed by optional profiling.
struct SelectedBlock {
    code: *const u8,
    links: *mut BlockLinks,
    key: (u64, usize),
    source_len: usize,
    native_bytes: usize,
}

impl CachedBlock {
    fn is_current(&self, memory: &GuestMemory) -> bool {
        self.source.iter().enumerate().all(|(offset, &byte)| {
            let address = self.start.wrapping_add(offset as u64);
            matches!(memory.fetch_instruction_byte(address), Ok(current) if current == byte)
        })
    }

    /// Validation entry point aware of the shared-memory mode. In parallel
    /// mode the comparison runs under the stripe read locks covering the
    /// block's source span, so it is atomic with respect to participating
    /// writers; in cooperative mode no locking is needed. Spans wider than
    /// the guard capacity are validated in ascending chunks, matching the
    /// element-wise ordering contract documented on the page-lock table.
    fn is_current_shared(&self, memory: &GuestMemory, shared: bool) -> bool {
        if !shared {
            return self.is_current(memory);
        }
        let table = &crate::parallel::page_locks::PARALLEL_PAGE_LOCKS;
        let len = self.source.len();
        if len == 0 {
            return true;
        }
        // The compile probe holds the structure read side (every stripe) and
        // validation itself locks the block span: either way the backing of
        // the validated pages is stable while bytes are compared.
        if !crate::parallel::page_locks::PageLockTable::span_exceeds_chunk(self.start, len) {
            let _guard = table.read_span(self.start, len);
            return self.is_current(memory);
        }
        let mut valid = true;
        let mut offset = 0usize;
        while offset < len && valid {
            let chunk = (len - offset).min(4096 * crate::parallel::page_locks::MAX_STRIPES);
            let _guard = table.read_span(self.start + offset as u64, chunk);
            valid = self.source[offset..offset + chunk]
                .iter()
                .enumerate()
                .all(|(index, &byte)| {
                    let address = self.start.wrapping_add((offset + index) as u64);
                    matches!(memory.fetch_instruction_byte(address), Ok(current) if current == byte)
                });
            offset += chunk;
        }
        valid
    }
}

/// Checked access to the one guest address space. In parallel mode a mutex
/// serializes every access; in cooperative mode the caller already owns it.
struct MemoryAccess {
    pointer: *mut GuestMemory,
    shared: bool,
}

impl MemoryAccess {
    /// Run `operation` with a short-lived mutable memory reference.
    ///
    /// # Safety
    /// The raw pointer contract is the caller's responsibility. Shared mode
    /// prevents overlapping live references through the parallel memory lock.
    unsafe fn with<R>(&mut self, operation: impl FnOnce(&mut GuestMemory) -> R) -> R {
        if self.shared {
            // Compilation probes and validation reads take only the structure
            // read side: backing liveness is guaranteed, and any torn code
            // observation is caught by the stripe-locked validation before a
            // block executes, so execution correctness never depends on the
            // probe having been atomic.
            let _guard = crate::parallel::page_locks::PARALLEL_PAGE_LOCKS.structure_read();
            // SAFETY: the structure read side excludes structural mutation for
            // the operation's duration, keeping backing storage alive.
            unsafe { operation(&mut *self.pointer) }
        } else {
            // SAFETY: cooperative execution owns the only mutable reference.
            unsafe { operation(&mut *self.pointer) }
        }
    }

    /// Service and fault dispatch may read, write or restructure anywhere in
    /// the guest address space, so in parallel mode they hold the structural
    /// write side for their whole duration. Runtime services remain
    /// serialized internally by their existing state locks.
    unsafe fn with_structural<R>(&mut self, operation: impl FnOnce(&mut GuestMemory) -> R) -> R {
        if self.shared {
            let _guard = crate::parallel::page_locks::PARALLEL_PAGE_LOCKS.structural();
            // SAFETY: the structural write side excludes every data access in
            // the shared address space for the operation's duration.
            unsafe { operation(&mut *self.pointer) }
        } else {
            // SAFETY: cooperative execution owns the only mutable reference.
            unsafe { operation(&mut *self.pointer) }
        }
    }
}

/// Dynamic Binary Translator and native execution runtime.
///
/// # Direct block linking
///
/// An experimental constructor also allows a last-target prediction for
/// native RET and indirect JMP/CALL. The checked guest stack or branch operand
/// still determines the actual RIP before consulting a data-only slot.
/// No prediction state participates in guest CPU state or crosses a run
/// without the same verification epoch checks as static links. The optional
/// return-address stack tracks checked CALL continuations in a 32-entry stack
/// owned by one execution (one guest thread). RET consumes a prediction only
/// when its checked guest stack target matches the recorded continuation.
/// Every new run, epoch change or cache recycle discards outstanding entries.
/// An optional second prediction path probes a slice-local direct-mapped RIP
/// table after a dynamic candidate misses. It holds only full blocks already
/// selected by the dispatcher, and tests the same exact target/epoch/budget
/// conditions before branching.
///
/// A full block whose last instruction has static successors (the next
/// instruction after a block that ends at the instruction quota, the target
/// of a relative `JMP` or `CALL`, both sides of a `Jcc`) ends with an exit
/// stub. The stub may jump straight to the translated block of that successor
/// instead of returning to the dispatcher. Links are words in host data
/// memory, read by the stub. By default emitted code is never rewritten.
/// The opt-in native-publication constructor reserves a NOP for each static
/// successor before the indirect jump. It can publish a direct branch
/// only at dispatcher boundaries, after all the same runtime guards.
///
/// The stub follows a link only when all of these hold:
///
/// - the target block starts at the guest address control reaches;
/// - in the current verification epoch, the dispatcher selected that block
///   for its address after its trampoline and service checks, and either
///   translated it or found its guest bytes unchanged;
/// - after this block, enough of the budget is left that the dispatcher would
///   also select a full block: [`MAX_BLOCK_INSTRUCTIONS`] for [`Self::run`],
///   one instruction for a slice;
/// - nothing in the chain recorded an exit or a fault, stored into a guest
///   page that holds bytes some cached block was translated from, or ran an
///   instruction through the shared semantics, which may write anywhere.
///
/// The epoch advances at the start of every run, since the host may change
/// guest memory or pass another address space between runs, and within a run
/// after every service call, trampoline dispatch and fault dispatch, and after
/// any block that ended a chain for one of the reasons in the last point. A
/// block translated again because its bytes changed has its link target
/// retired for good. Every other transition goes through the dispatcher, which
/// keeps its lookup and byte check.
pub struct DbtEngine {
    jit: JitMemory,
    recycle_jit_on_exhaustion: bool,
    jit_recycles: u64,
    block_cache: HashMap<u64, CachedBlock>,
    limited_block_cache: HashMap<(u64, usize), CachedBlock>,
    assembler: Arm64Assembler,
    /// Scratch for fault-patch positions while a block is emitted. Its length
    /// is always zero between translations; keeping only the capacity avoids
    /// one vector allocation per cold block.
    fault_guard_scratch: Vec<usize>,
    /// Decoded instructions that emitted helper calls point into.
    decoded_blocks: Vec<Box<[Insn]>>,
    links: LinkArena,
    /// Last mutation-epoch value observed at block selection, for the
    /// invalidation-pressure metric. Zero until the first selection.
    epoch_sample: u64,
    /// Set when host-visible dispatch state changes between runs — a service
    /// registration or an import-registry attach/detach — requiring one
    /// mutation-epoch bump so no stale link can bypass the new dispatch.
    config_dirty: bool,
    /// Caller's direct-linking preference. Optional hot-block profiling
    /// overrides it temporarily so every block reaches the dispatcher.
    linking: bool,
    native_branch_publication: bool,
    dynamic_link_prediction: bool,
    return_stack_prediction: bool,
    rip_hash_prediction: bool,
    native_branch_publications: usize,
    hot_profiler: HotBlockProfiler,
    services: HashMap<u64, HostServiceFn>,
    pub import_registry: Option<Arc<crate::imports::ImportRegistry>>,
    pub metrics: DbtMetrics,
    pub link_metrics: LinkMetrics,
    pub rip_hash_metrics: RipHashMetrics,
    pub profile: DbtProfile,
    /// Whether the timing counters are collected. Disabled by default: the
    /// counters are diagnostic and must not tax normal guest execution.
    profiling: bool,
    /// Exit status of a guest that ended its process on this engine.
    exited: Option<u32>,
    /// Optional on-disk translations. Only blocks the emitter proved portable
    /// are stored, and every restored block is verified before publication.
    persistent_cache: Option<PersistentTranslationCache>,
    cache_identity: Option<CacheIdentity>,
    /// Directory the cache was opened from, kept so parallel workers can open
    /// their own handles on the same store.
    cache_dir: Option<std::path::PathBuf>,
    last_persistent_cache_error: Option<String>,
}

impl DbtEngine {
    /// Create a new DBT engine with specified JIT cache capacity (e.g. 1MB).
    pub fn new(capacity: usize) -> Result<Self, JitError> {
        Ok(Self {
            jit: JitMemory::new(capacity)?,
            recycle_jit_on_exhaustion: false,
            jit_recycles: 0,
            block_cache: HashMap::new(),
            limited_block_cache: HashMap::new(),
            assembler: Arm64Assembler::new(),
            fault_guard_scratch: Vec::new(),
            decoded_blocks: Vec::new(),
            links: LinkArena::default(),
            epoch_sample: 0,
            config_dirty: false,
            linking: true,
            native_branch_publication: false,
            dynamic_link_prediction: false,
            return_stack_prediction: false,
            rip_hash_prediction: false,
            native_branch_publications: 0,
            hot_profiler: HotBlockProfiler::default(),
            services: HashMap::new(),
            import_registry: None,
            metrics: DbtMetrics::default(),
            link_metrics: LinkMetrics::default(),
            rip_hash_metrics: RipHashMetrics::default(),
            profile: DbtProfile::default(),
            profiling: false,
            exited: None,
            persistent_cache: None,
            cache_identity: None,
            cache_dir: None,
            last_persistent_cache_error: None,
        })
    }

    /// Hosted PE execution uses a bounded cache that can be recycled at dispatcher boundaries.
    pub(crate) fn new_hosted() -> Result<Self, JitError> {
        let override_mib = std::env::var("XENORA_JIT_CACHE_MIB").ok();
        let capacity = hosted_jit_capacity(hosted_ram_bytes(), override_mib.as_deref());
        let mut engine = Self::new(capacity)?;
        engine.set_jit_recycling(true);
        if std::env::var_os("XENORA_JIT_TRACE").is_some() {
            eprintln!(
                "[jit-cache] capacity_bytes={} recycling=enabled",
                engine.jit.capacity()
            );
        }
        Ok(engine)
    }

    /// Create an independent worker-local engine for opt-in parallel execution.
    /// Immutable translations are not shared: every worker owns its assembler,
    /// JIT arena, link arena and source verification cache. Guest-memory access
    /// is serialized at the checked memory boundary instead.
    pub(crate) fn new_parallel_worker(&self) -> Result<Self, JitError> {
        let mut engine = Self::new(self.jit.capacity())?;
        engine.recycle_jit_on_exhaustion = self.recycle_jit_on_exhaustion;
        // Direct links are verified against the address space's shared
        // mutation epoch at every transfer, so a cross-worker store to
        // executable memory or a structure mutation invalidates the chain
        // within one transfer. The indirect-target prediction paths stay
        // disabled: their extra speculation surface is unmeasured in parallel
        // mode, and plain linking already removes the dispatcher boundary.
        engine.linking = true;
        engine.native_branch_publication = false;
        engine.dynamic_link_prediction = false;
        engine.return_stack_prediction = false;
        engine.rip_hash_prediction = false;
        engine.profiling = self.profiling;
        engine.import_registry = self.import_registry.clone();
        // Multi-worker translation sharing: each worker opens its own handle
        // on the same bounded directory. The store coordinates concurrent
        // access with file locks and atomic renames, every restored block is
        // re-verified against the guest bytes and re-derived from a fresh
        // translation before publication, and a block one worker publishes
        // spares the others the translation.
        if let (Some(dir), Some(identity)) = (&self.cache_dir, &self.cache_identity)
            && let Ok(cache) = crate::dbt_cache::PersistentTranslationCache::open(
                dir,
                crate::dbt_cache::CacheLimits::default(),
            )
        {
            engine.attach_persistent_cache(cache, identity.clone());
            engine.cache_dir = Some(dir.clone());
        }
        Ok(engine)
    }

    /// Opt in to one bounded retry after native-code cache exhaustion.
    pub fn set_jit_recycling(&mut self, enabled: bool) {
        self.recycle_jit_on_exhaustion = enabled;
    }

    pub fn jit_recycles(&self) -> u64 {
        self.jit_recycles
    }

    /// No native block may be on the stack, and the dispatcher must discard
    /// its pending LinkSlot pointer before calling this method. Old native
    /// code and every host pointer embedded in it become unreachable together.
    fn recycle_jit(&mut self) {
        let used = self.jit.used();
        self.block_cache.clear();
        self.limited_block_cache.clear();
        self.assembler.clear();
        self.fault_guard_scratch.clear();
        self.links = LinkArena::default();
        self.decoded_blocks.clear();
        self.jit.clear();
        self.jit_recycles = self.jit_recycles.saturating_add(1);
        if std::env::var_os("XENORA_JIT_TRACE").is_some() {
            eprintln!(
                "[jit-cache] recycled={} previous_used_bytes={} capacity_bytes={}",
                self.jit_recycles,
                used,
                self.jit.capacity()
            );
        }
    }

    /// Experimental native branch publication for static successors.
    /// The default constructor retains the existing indirect-link path.
    pub fn new_with_native_branch_publication(capacity: usize) -> Result<Self, JitError> {
        let mut engine = Self::new(capacity)?;
        engine.native_branch_publication = true;
        Ok(engine)
    }

    /// Experimental last-target prediction for RET and indirect JMP/CALL exits.
    /// Predictions use data-only link slots; the checked architectural
    /// control transfer still executes before the native link guards.
    pub fn new_with_dynamic_link_prediction(capacity: usize) -> Result<Self, JitError> {
        let mut engine = Self::new(capacity)?;
        engine.dynamic_link_prediction = true;
        Ok(engine)
    }

    /// Experimental bounded return-address stack, with the indirect-site
    /// cache as its fallback. Every run or slice starts with an empty stack.
    pub fn new_with_return_stack_prediction(capacity: usize) -> Result<Self, JitError> {
        let mut engine = Self::new_with_dynamic_link_prediction(capacity)?;
        engine.return_stack_prediction = true;
        Ok(engine)
    }

    /// Experimental direct-mapped RIP lookup after a dynamic-site or
    /// return-stack prediction misses. Entries are local to each run/slice.
    pub fn new_with_rip_hash_prediction(capacity: usize) -> Result<Self, JitError> {
        let mut engine = Self::new_with_return_stack_prediction(capacity)?;
        engine.rip_hash_prediction = true;
        Ok(engine)
    }

    /// Count successful native branch publications (including retargets).
    pub fn native_branch_publications(&self) -> usize {
        self.native_branch_publications
    }

    /// Enable or disable direct block linking; it is enabled by default.
    /// Disabled, every block returns to the dispatcher, as before linking
    /// existed, and no link is installed or followed. While hot-block
    /// profiling is enabled, links are also disabled so each block entry can
    /// be measured; disabling profiling restores this preference.
    pub fn set_block_linking(&mut self, enabled: bool) {
        self.linking = enabled;
    }

    /// Attach a bounded persistent cache. The identity must describe the
    /// current translator revision and guest image; the engine will not use
    /// entries made under any other identity.
    pub fn attach_persistent_cache(
        &mut self,
        cache: PersistentTranslationCache,
        identity: CacheIdentity,
    ) {
        self.persistent_cache = Some(cache);
        self.cache_identity = Some(identity);
        self.last_persistent_cache_error = None;
    }

    /// Open the bounded on-disk translation cache at `dir` and attach it with
    /// the identity derived from the guest image bytes. Every concurrent or
    /// later handle on the same directory coordinates through the cache's file
    /// locks; entries written by other processes are fully verified before use.
    pub fn attach_jit_cache_dir(
        &mut self,
        dir: impl AsRef<std::path::Path>,
        guest_code: &[u8],
    ) -> Result<(), crate::dbt_cache::CacheError> {
        let cache = crate::dbt_cache::PersistentTranslationCache::open(
            dir.as_ref(),
            crate::dbt_cache::CacheLimits::default(),
        )?;
        let identity = crate::dbt_cache::default_identity(guest_code);
        self.attach_persistent_cache(cache, identity);
        self.cache_dir = Some(dir.as_ref().to_path_buf());
        Ok(())
    }

    /// Stop using a persistent cache. Already published blocks in the in-memory
    /// code cache are unaffected.
    pub fn detach_persistent_cache(&mut self) {
        self.persistent_cache = None;
        self.cache_identity = None;
        self.cache_dir = None;
    }

    /// Stable benchmark seam: process-local cache counters, or `None` when no
    /// cache is attached. The counters are not guest timing or host speed.
    pub fn persistent_cache_snapshot(&self) -> Option<CacheBenchmarkSnapshot> {
        self.persistent_cache
            .as_ref()
            .map(|cache| cache.stats().snapshot())
    }

    /// Human-readable detail of the most recent persistent-cache rejection.
    pub fn persistent_cache_error(&self) -> Option<&str> {
        self.last_persistent_cache_error.as_deref()
    }

    fn reject_persistent_cache(&mut self, error: crate::dbt_cache::CacheError) -> ExitReason {
        self.reject_persistent_cache_message(error.to_string())
    }

    fn reject_persistent_cache_message(&mut self, message: String) -> ExitReason {
        self.last_persistent_cache_error = Some(message);
        ExitReason::PersistentCacheRejected
    }

    /// Re-derive the stored ARM64 words from the entry's verified guest source.
    ///
    /// The file digest and both content digests are integrity checks, not
    /// authority: an attacker who can rewrite them must still produce words
    /// equal to a fresh translation of the bytes that are currently mapped in
    /// guest memory. Link stubs and helper-call words are rejected because a
    /// portable entry can never legitimately contain them.
    fn validate_cached_translation(
        &self,
        translation: &CachedTranslation,
        start_rip: u64,
        block_limit: usize,
    ) -> Result<(), CacheError> {
        let source = translation.source();
        let mut source_memory = GuestMemory::new();
        source_memory
            .map_region_with_data(
                start_rip,
                source.len(),
                MemoryPermissions::READ_EXECUTE,
                source,
            )
            .map_err(|_| CacheError::TranslationValidation)?;
        let decoded = decode_block(&source_memory, start_rip, block_limit)
            .map_err(|_| CacheError::TranslationValidation)?;
        if decoded.source.as_ref() != source {
            return Err(CacheError::TranslationValidation);
        }
        if block_limit == MAX_BLOCK_INSTRUCTIONS
            && static_successors(&decoded.insns, decoded.next_rip).1 > 0
        {
            return Err(CacheError::TranslationValidation);
        }
        let mut asm = Arm64Assembler::new();
        let mut fault_guards = Vec::new();
        let emitted = emit_translation_words(
            &mut asm,
            &mut fault_guards,
            &decoded.insns,
            decoded.next_rip,
            block_limit,
            None,
        );
        if !emitted.portable || asm.instructions() != translation.native() {
            return Err(CacheError::TranslationValidation);
        }
        Ok(())
    }

    /// Enable or disable bounded hot-block execution profiling.
    ///
    /// Recording is off by default and adds no work to the dispatcher until
    /// enabled. While enabled, direct links are ignored and not installed, so
    /// every translated block entry is sampled by the dispatcher. Link metrics
    /// therefore report no links followed during a profiling run. Existing
    /// translations and verification epochs are otherwise unchanged.
    pub fn set_hot_block_profiling(&mut self, enabled: bool) {
        self.hot_profiler.enabled = enabled;
    }

    /// Clear all recorded hot-block statistics without changing whether
    /// recording is enabled.
    pub fn reset_hot_block_profile(&mut self) {
        self.hot_profiler.reset();
    }

    /// Return a bounded snapshot ordered from the most guest work to the least.
    /// The snapshot retains statistics collected before recording was disabled.
    pub fn hot_block_profile(&self) -> HotBlockProfile {
        self.hot_profiler.snapshot(self.hot_profiler.enabled)
    }

    fn links_enabled(&self) -> bool {
        self.linking && !self.hot_profiler.enabled
    }

    /// Enable or disable timing collection. Counters already accumulated are
    /// retained; disabling only stops new timing samples and helper counts.
    pub fn set_profiling(&mut self, enabled: bool) {
        self.profiling = enabled;
    }

    /// Return accumulated profile counters and current code-cache ratios.
    pub fn profile(&self) -> DbtProfileSnapshot {
        let p = self.profile;
        let used = self.jit.used();
        let capacity = self.jit.capacity();
        let ratio = |numerator: u128, denominator: u64| -> u64 {
            if denominator == 0 {
                0
            } else {
                (numerator * 1_000_000 / u128::from(denominator)) as u64
            }
        };
        DbtProfileSnapshot {
            block_selection_ns: p.block_selection_ns,
            translation_ns: p.translation_ns,
            decode_ns: p.decode_ns,
            codegen_ns: p.codegen_ns,
            jit_publish_ns: p.jit_publish_ns,
            dispatch_ns: p.dispatch_ns,
            translations: p.translations,
            translated_guest_instructions: p.translated_guest_instructions,
            guest_memory_helper_calls: p.guest_memory_helper_calls,
            verified_cache_bytes: p.verified_cache_bytes,
            code_cache_used_bytes: used,
            code_cache_capacity_bytes: capacity,
            code_cache_utilization_ppm: ratio(u128::from(used as u64), capacity as u64),
            emitted_native_bytes_per_guest_instruction_ppm: ratio(
                u128::from(self.metrics.native_bytes_emitted as u64),
                p.translated_guest_instructions,
            ),
        }
    }

    /// Attach an import registry for automatic IAT trampoline dispatch.
    pub fn set_import_registry(&mut self, registry: crate::imports::ImportRegistry) {
        self.import_registry = Some(Arc::new(registry));
        self.config_dirty = true;
    }

    /// Detach the import registry so a fresh engine can continue process
    /// cleanup after the guest ended its process.
    pub(crate) fn take_import_registry(&mut self) -> Option<crate::imports::ImportRegistry> {
        self.import_registry
            .take()
            .map(|registry| match Arc::try_unwrap(registry) {
                Ok(registry) => registry,
                Err(_) => panic!("import registry still shared with a parallel worker"),
            })
    }

    /// Register a host service at a synthetic guest virtual address.
    pub fn register_service<F>(&mut self, address: u64, handler: F)
    where
        F: Fn(&mut CpuState, &mut GuestMemory) -> Result<(), ExitReason> + Send + Sync + 'static,
    {
        self.services.insert(address, Box::new(handler));
        self.config_dirty = true;
    }

    /// Execute guest code starting at CPU RIP until HLT, budget exhaustion, or fault.
    ///
    /// Once the guest has ended its process, this engine executes nothing
    /// further: every later call reports the same exit.
    pub fn run(
        &mut self,
        cpu: &mut CpuState,
        memory: &mut GuestMemory,
        max_instructions: usize,
    ) -> ExecutionResult {
        self.run_bounded(cpu, memory, max_instructions, true)
    }

    /// As [`Self::run`], but stop at the first block boundary that reaches the
    /// budget. Repeated slices reuse whole blocks instead of compiling a
    /// shortened one at every cutoff. The budget may be exceeded by less than
    /// one block.
    pub(crate) fn run_slice(
        &mut self,
        cpu: &mut CpuState,
        memory: &mut GuestMemory,
        max_instructions: usize,
    ) -> ExecutionResult {
        self.run_bounded(cpu, memory, max_instructions, false)
    }

    /// Run one bounded slice in the opt-in parallel memory discipline. The
    /// caller passes a raw shared address-space pointer; every checked access,
    /// compilation probe, service dispatch and fault transition materializes a
    /// mutable reference only while holding the conservative parallel memory
    /// lock. Native register-only code runs outside that lock. This entry point
    /// is crate-visible so the parallel scheduler cannot accidentally use it
    /// as the deterministic public API.
    pub(crate) fn run_slice_parallel(
        &mut self,
        cpu: &mut CpuState,
        memory: *mut GuestMemory,
        max_instructions: usize,
    ) -> ExecutionResult {
        if let Some(status) = self.exited {
            return ExecutionResult {
                instructions_executed: 0,
                final_state: cpu.clone(),
                exit_reason: ExitReason::ProcessExit(status),
            };
        }
        // SAFETY: the parallel scheduler owns the shared memory allocation and
        // every use in execute is mediated by its lock discipline.
        let result = unsafe { self.execute_shared(cpu, memory, max_instructions) };
        if let ExitReason::ProcessExit(status) = result.exit_reason {
            self.exited = Some(status);
        }
        result
    }

    /// Both entry points go through the process-exit latch: once the guest
    /// process has exited, no guest instruction runs again, whichever guest
    /// thread the caller tries to run.
    fn run_bounded(
        &mut self,
        cpu: &mut CpuState,
        memory: &mut GuestMemory,
        max_instructions: usize,
        exact: bool,
    ) -> ExecutionResult {
        if let Some(status) = self.exited {
            return ExecutionResult {
                instructions_executed: 0,
                final_state: cpu.clone(),
                exit_reason: ExitReason::ProcessExit(status),
            };
        }
        let result = self.execute(cpu, memory, max_instructions, exact, false);
        if let ExitReason::ProcessExit(status) = result.exit_reason {
            self.exited = Some(status);
        }
        result
    }

    fn execute(
        &mut self,
        cpu: &mut CpuState,
        memory: &mut GuestMemory,
        max_instructions: usize,
        exact: bool,
        shared_memory: bool,
    ) -> ExecutionResult {
        // SAFETY: direct callers own the exclusive memory reference for the
        // duration of this call. Shared callers use execute_shared instead.
        unsafe {
            self.execute_impl(
                cpu,
                memory as *mut GuestMemory,
                max_instructions,
                exact,
                shared_memory,
            )
        }
    }

    /// Shared-memory entry. The raw pointer must remain valid for the whole
    /// call and all accesses must follow the parallel memory lock discipline.
    unsafe fn execute_shared(
        &mut self,
        cpu: &mut CpuState,
        memory: *mut GuestMemory,
        max_instructions: usize,
    ) -> ExecutionResult {
        // SAFETY: the caller guarantees the shared-memory lifetime contract.
        unsafe { self.execute_impl(cpu, memory, max_instructions, false, true) }
    }

    /// Execute with all guest-memory uses funnelled through one access helper.
    ///
    /// # Safety
    /// `memory` must be valid for the duration of the call. When
    /// `shared_memory` is false the caller guarantees exclusive access. When it
    /// is true every mutable reference is short-lived and protected by the
    /// parallel memory lock, except inside native helpers which use the same
    /// lock themselves.
    unsafe fn execute_impl(
        &mut self,
        cpu: &mut CpuState,
        memory: *mut GuestMemory,
        max_instructions: usize,
        exact: bool,
        shared_memory: bool,
    ) -> ExecutionResult {
        let mut instructions_count = 0;
        let mut memory_access = MemoryAccess {
            pointer: memory,
            shared: shared_memory,
        };
        // Chain guards read the live epoch value of this address space; the
        // word lives as long as the address space, which outlives the call.
        let epoch_ptr: *const u64 = unsafe {
            // SAFETY: momentary field read; memory outlives this invocation.
            (&*memory).mutation_epoch.epoch_word()
        };
        // Invalidate every stamp when the caller may have changed either the
        // memory object or the dispatch configuration since the last run.
        // Stamp values are only comparable within one address space's epoch
        // timeline, and host-side registrations must intercept even a validly
        // stamped target. Parallel slices of one shared address space skip
        // this: the memory identity is fixed for the whole run and every
        // mutation self-reports through the epoch.
        if !shared_memory || self.config_dirty {
            unsafe {
                // SAFETY: as above.
                (&*memory).mutation_epoch.bump();
            }
            self.config_dirty = false;
        }
        // Epoch values are only comparable within one address space, so the
        // invalidation-pressure sample restarts at every invocation: it
        // measures mutations observed during this run, never cross-memory
        // noise.
        self.epoch_sample = 0;
        // The slot a block's exit stub could not follow, for the block the
        // dispatcher selects next.
        let mut missed_slot: *mut LinkSlot = std::ptr::null_mut();
        let mut return_stack = ReturnStack::default();
        let mut hash_targets = [0; RIP_HASH_SLOTS];

        while instructions_count < max_instructions {
            // Check if current RIP is an attached import registry trampoline
            if let Some(registry) = &self.import_registry
                && registry.is_service_trampoline(cpu.rip)
            {
                self.metrics.service_calls += 1;
                // SAFETY: memory_access carries this execute call's memory contract.
                let dispatched = unsafe {
                    memory_access.with_structural(|memory| registry.dispatch(cpu.rip, cpu, memory))
                };
                // A service may change guest memory, its mappings and the
                // trampolines themselves.
                return_stack.depth = 0;
                if self.rip_hash_prediction {
                    hash_targets.fill(0);
                }
                missed_slot = std::ptr::null_mut();
                if let Err(reason) = dispatched {
                    return ExecutionResult {
                        instructions_executed: instructions_count,
                        final_state: cpu.clone(),
                        exit_reason: reason,
                    };
                }
                instructions_count += 1;
                continue;
            }

            // Check if current RIP is a registered host service
            if let Some(service) = self.services.get(&cpu.rip) {
                self.metrics.service_calls += 1;
                // SAFETY: memory_access carries this execute call's memory contract.
                let served =
                    unsafe { memory_access.with_structural(|memory| service(cpu, memory)) };
                return_stack.depth = 0;
                if self.rip_hash_prediction {
                    hash_targets.fill(0);
                }
                missed_slot = std::ptr::null_mut();
                if let Err(reason) = served {
                    return ExecutionResult {
                        instructions_executed: instructions_count,
                        final_state: cpu.clone(),
                        exit_reason: reason,
                    };
                }
                instructions_count += 1;
                continue;
            }

            // Look up or translate block at cpu.rip
            let block_limit = if exact {
                (max_instructions - instructions_count).min(MAX_BLOCK_INSTRUCTIONS)
            } else {
                MAX_BLOCK_INSTRUCTIONS
            };
            let mut attempted_limit = block_limit;
            // SAFETY: memory_access carries this execute call's memory contract.
            let shared = memory_access.shared;
            let mut block = unsafe {
                memory_access.with(|memory| {
                    self.get_or_compile_block(cpu.rip, memory, attempted_limit, shared)
                })
            };
            // A decode failure can belong to a later instruction in the block.
            // Execute the current instruction alone so earlier effects retire
            // and an earlier data fault takes precedence over speculative fetch.
            if block_limit > 1
                && matches!(
                    block,
                    Err(ExitReason::IllegalInstruction(_)
                        | ExitReason::MemoryFault(_)
                        | ExitReason::GeneralProtection)
                )
            {
                attempted_limit = 1;
                // SAFETY: memory_access carries this execute call's memory contract.
                block = unsafe {
                    memory_access.with(|memory| {
                        self.get_or_compile_block(cpu.rip, memory, attempted_limit, shared)
                    })
                };
            }
            if self.recycle_jit_on_exhaustion
                && matches!(block, Err(ExitReason::JitCacheExhausted))
                && self.jit.used() != 0
            {
                missed_slot = std::ptr::null_mut();
                return_stack.depth = 0;
                if self.rip_hash_prediction {
                    hash_targets.fill(0);
                }
                self.recycle_jit();
                // SAFETY: memory_access carries this execute call's memory contract.
                block = unsafe {
                    memory_access.with(|memory| {
                        self.get_or_compile_block(cpu.rip, memory, attempted_limit, shared)
                    })
                };
            }

            let selected = match block {
                Ok(selected) => selected,
                Err(reason) => {
                    // A fetch or decode fault of a guest instruction may be
                    // caught by the guest's own exception handlers.
                    if std::env::var_os("XENORA_FAULT_TRACE").is_some() {
                        eprintln!(
                            "[guest-fault] phase=decode reason={reason:?} rip={:#x}",
                            cpu.rip
                        );
                    }
                    // SAFETY: memory_access carries this execute call's memory contract.
                    let dispatched = unsafe {
                        memory_access.with(|memory| {
                            crate::exceptions::dispatch_fault(reason, true, cpu, memory)
                        })
                    };
                    return_stack.depth = 0;
                    if self.rip_hash_prediction {
                        hash_targets.fill(0);
                    }
                    missed_slot = std::ptr::null_mut();
                    let exit = match dispatched {
                        Ok(()) => {
                            instructions_count += 1;
                            continue;
                        }
                        Err(stop) => stop,
                    };
                    return ExecutionResult {
                        instructions_executed: instructions_count,
                        final_state: cpu.clone(),
                        exit_reason: exit,
                    };
                }
            };
            let slot = std::mem::replace(&mut missed_slot, std::ptr::null_mut());
            self.install_link(slot, &selected, cpu.rip);
            if self.rip_hash_prediction && self.links_enabled() && !selected.links.is_null() {
                // SAFETY: the selected full block has just passed dispatcher
                // verification, and every nonzero bucket names a live arena
                // record. Buckets are cleared before the arena is recycled.
                unsafe {
                    let target = std::ptr::addr_of!((*selected.links).target) as u64;
                    let old = &mut hash_targets[rip_hash_index(cpu.rip)];
                    if *old != target {
                        if *old != 0 && (*(*old as *const LinkTarget)).start != cpu.rip {
                            self.rip_hash_metrics.evictions += 1;
                        }
                        *old = target;
                        self.rip_hash_metrics.insertions += 1;
                    }
                }
            }

            // Execute native ARM64 translated block!
            // Signature: extern "C" fn(cpu_state_ptr: *mut u64, guest_memory_ctx: *mut (GuestMemory, ExitReason)) -> u32
            // Returns: number of guest instructions executed in the block
            // that returned. Each link followed before it used up the
            // length of the block it left from `BlockContext::headroom`.
            type BlockFn = unsafe extern "C" fn(*mut u64, *mut BlockContext) -> u32;
            let block_fn: BlockFn = unsafe { std::mem::transmute(selected.code) };

            // After a block, the dispatcher would select a full block again
            // only with a whole block of budget left for `run`, and with any
            // budget left for a slice.
            let remaining = max_instructions - instructions_count;
            let headroom = match (self.links_enabled(), exact) {
                (false, _) => 0,
                (true, true) => remaining.saturating_sub(MAX_BLOCK_INSTRUCTIONS),
                (true, false) => remaining - 1,
            } as u64;
            let mut ctx = BlockContext {
                memory_ptr: memory,
                memory_shared: u64::from(shared_memory),
                faulted: 0,
                epoch: 1,
                epoch_ptr,
                headroom,
                links_followed: 0,
                missed_slot: 0,
                exit_reason: None,
                helper_instructions: 0,
                guest_memory_calls: 0,
                profile_helpers: self.profiling,
                vector_scratch: [0; 2],
                atomic_guard: None,
                atomic_executable: 0,
                return_stack: &mut return_stack,
                hash_targets: hash_targets.as_ptr(),
                hash_probes: 0,
                hash_followed: 0,
                flag_spills_elided: 0,
                // SAFETY: momentary field read; the memory object outlives
                // the table it owns, which outlives this invocation.
                fast_tlb: unsafe { (&*memory).fast_tlb.base() },
            };

            self.metrics.dbt_dispatches += 1;
            let cpu_raw_ptr = cpu as *mut CpuState as *mut u64;
            let dispatch_started = self.profiling.then(Instant::now);
            // The announcement outlives every inline fast-memory access of
            // the native call: structural mutation waits for it, so backing
            // storage the table points at can never be freed or moved while
            // translated code is inside it.
            let _execution_announcement = shared_memory.then(crate::parallel::Announcement::new);
            let insns_in_block = unsafe { block_fn(cpu_raw_ptr, &mut ctx) };
            if let Some(started) = dispatch_started {
                self.profile.dispatch_ns += started.elapsed().as_nanos();
            }
            let executed = (headroom - ctx.headroom) as usize + insns_in_block as usize;
            instructions_count += executed;
            self.metrics.instructions_executed += executed;
            self.metrics.interpreter_fallbacks += ctx.helper_instructions as usize;
            self.profile.guest_memory_helper_calls += ctx.guest_memory_calls;
            self.link_metrics.links_followed += ctx.links_followed as usize;
            self.link_metrics.flag_spills_elided += ctx.flag_spills_elided as usize;
            if self.rip_hash_prediction {
                self.rip_hash_metrics.probes += ctx.hash_probes as usize;
                self.rip_hash_metrics.followed += ctx.hash_followed as usize;
            }
            if self.hot_profiler.enabled {
                self.hot_profiler.record(
                    selected.key,
                    executed,
                    selected.source_len,
                    selected.native_bytes,
                );
            }
            if ctx.epoch == 0 || ctx.exit_reason.is_some() {
                // An exit or fault stopped the chain; fault dispatch may
                // write guest memory next, and the prediction state belongs
                // to the interrupted flow.
                return_stack.depth = 0;
                if self.rip_hash_prediction {
                    hash_targets.fill(0);
                }
            }

            if let Some(exit) = ctx.exit_reason {
                // A guest instruction's fault may be caught by the guest's
                // own exception handlers; RIP is at that instruction.
                if std::env::var_os("XENORA_FAULT_TRACE").is_some() {
                    eprintln!(
                        "[guest-fault] phase=execute reason={exit:?} rip={:#x}",
                        cpu.rip
                    );
                }
                // SAFETY: memory_access carries this execute call's memory contract.
                let dispatched_fault = unsafe {
                    memory_access.with_structural(|memory| {
                        crate::exceptions::dispatch_fault(exit, false, cpu, memory)
                    })
                };
                let exit = match dispatched_fault {
                    Ok(()) => continue,
                    Err(stop) => stop,
                };
                return ExecutionResult {
                    instructions_executed: instructions_count,
                    final_state: cpu.clone(),
                    exit_reason: exit,
                };
            }
            if ctx.missed_slot != 0 {
                self.link_metrics.link_fallbacks += 1;
                missed_slot = ctx.missed_slot as *mut LinkSlot;
            }
        }

        ExecutionResult {
            instructions_executed: instructions_count,
            final_state: cpu.clone(),
            exit_reason: ExitReason::StepLimitExceeded,
        }
    }

    /// Point `slot`, which a block's exit stub could not follow, at the block
    /// the dispatcher then selected, when that is a full block for the
    /// actual successor address. Static slots also require their fixed RIP.
    fn install_link(&mut self, slot: *mut LinkSlot, selected: &SelectedBlock, rip: u64) {
        if slot.is_null() || selected.links.is_null() || !self.links_enabled() {
            return;
        }
        // SAFETY: slots and targets are owned by `self.links` and outlive
        // this call; no translated code runs while the dispatcher holds them.
        unsafe {
            if (!(*slot).dynamic && (*slot).rip != rip) || (*selected.links).target.start != rip {
                return;
            }
            let target = std::ptr::addr_of!((*selected.links).target) as u64;
            if (*slot).target != target {
                if let Some(site) = (*slot).branch_site.as_mut() {
                    // The dispatcher exclusively owns this engine and no
                    // translated code is executing. Publish before changing
                    // the data target, so its epoch and direct branch always
                    // refer to the same translation.
                    let target_record = &(*selected.links).target;
                    let published = match target_record.native_block {
                        Some(block) => self.jit.link_branch(site, block, target_record.body_word),
                        None => Err(JitError::InvalidCodeHandle),
                    };
                    if published.is_ok() {
                        self.native_branch_publications += 1;
                    } else if self.jit.unlink_branch(site).is_err() {
                        // A failed unlink must never make a stale direct
                        // branch reachable under a newly verified target.
                        (*slot).target = 0;
                        return;
                    }
                }
                (*slot).rip = rip;
                (*slot).target = target;
                self.link_metrics.links_installed += 1;
            }
        }
    }

    fn get_or_compile_block(
        &mut self,
        rip: u64,
        memory: &GuestMemory,
        block_limit: usize,
        shared: bool,
    ) -> Result<SelectedBlock, ExitReason> {
        if !self.profiling {
            return self.select_block(rip, memory, block_limit, shared);
        }
        let started = Instant::now();
        let result = self.select_block(rip, memory, block_limit, shared);
        self.profile.block_selection_ns += started.elapsed().as_nanos();
        result
    }

    fn select_block(
        &mut self,
        rip: u64,
        memory: &GuestMemory,
        block_limit: usize,
        shared: bool,
    ) -> Result<SelectedBlock, ExitReason> {
        let key = (rip, block_limit);
        // Observed-mutation sampling: the epoch metric counts how often
        // selection finds the address space newer than the last observation.
        // Selection already pays for the validation reads, so one extra load
        // here keeps the metric effectively free.
        let live_epoch = memory.mutation_epoch.load();
        if self.epoch_sample != 0 && self.epoch_sample != live_epoch {
            self.link_metrics.epochs += 1;
        }
        self.epoch_sample = live_epoch;
        if block_limit == MAX_BLOCK_INSTRUCTIONS {
            if let Some(cached) = self.block_cache.get(&rip) {
                let epoch_before = live_epoch;
                if cached.is_current_shared(memory, shared) {
                    self.metrics.cache_hits += 1;
                    self.link_metrics.bytes_verified += cached.source.len();
                    self.profile.verified_cache_bytes += cached.source.len() as u64;
                    if !cached.links.is_null() {
                        // The stamp is chain-usable only if no mutation in any
                        // worker overlapped the validation window; otherwise
                        // the older stamp stays and the link is retried next
                        // selection. Stamps never move backwards, so a stale
                        // value can never verify against the live epoch.
                        let epoch_after = memory.mutation_epoch.load();
                        if epoch_before == epoch_after {
                            // SAFETY: owned by `self.links`; no translated code
                            // runs while the dispatcher selects a block.
                            unsafe { (*cached.links).target.verified_epoch = epoch_after };
                        }
                    }
                    return Ok(SelectedBlock {
                        code: cached.code,
                        links: cached.links,
                        key,
                        source_len: cached.source.len(),
                        native_bytes: cached.native_bytes,
                    });
                }
                // Blocks linked to the old translation fall back to the
                // dispatcher from now on. A stale block stays cached when its
                // new translation fails, so it is retired only once.
                // SAFETY: as above.
                if !cached.links.is_null()
                    && unsafe { (*cached.links).target.verified_epoch } != RETIRED_EPOCH
                {
                    unsafe { (*cached.links).target.verified_epoch = RETIRED_EPOCH };
                    self.link_metrics.targets_retired += 1;
                }
                self.metrics.blocks_invalidated += 1;
            }
            self.metrics.cache_misses += 1;
            let epoch_before = memory.mutation_epoch.load();
            let compiled = self.compile_block(rip, memory, block_limit)?;
            if !compiled.links.is_null() {
                // Same validation window as the cache-hit path: compilation
                // read the source bytes, and the stamp is chain-usable only
                // when no mutation overlapped those reads.
                let epoch_after = memory.mutation_epoch.load();
                if epoch_before == epoch_after {
                    // SAFETY: owned by `self.links`; the emitted code is not
                    // running while the dispatcher holds it.
                    unsafe { (*compiled.links).target.verified_epoch = epoch_after };
                }
            }
            let selected = SelectedBlock {
                code: compiled.code,
                links: compiled.links,
                key,
                source_len: compiled.source.len(),
                native_bytes: compiled.native_bytes,
            };
            self.block_cache.insert(rip, compiled);
            return Ok(selected);
        }

        // Keep budget-limited blocks separate so they cannot shorten a later run.
        if let Some(cached) = self.limited_block_cache.get(&key) {
            if cached.is_current_shared(memory, shared) {
                self.metrics.cache_hits += 1;
                self.link_metrics.bytes_verified += cached.source.len();
                self.profile.verified_cache_bytes += cached.source.len() as u64;
                return Ok(SelectedBlock {
                    code: cached.code,
                    links: std::ptr::null_mut(),
                    key,
                    source_len: cached.source.len(),
                    native_bytes: cached.native_bytes,
                });
            }
            self.metrics.blocks_invalidated += 1;
        }
        self.metrics.cache_misses += 1;
        let compiled = self.compile_block(rip, memory, block_limit)?;
        let selected = SelectedBlock {
            code: compiled.code,
            links: std::ptr::null_mut(),
            key,
            source_len: compiled.source.len(),
            native_bytes: compiled.native_bytes,
        };
        self.limited_block_cache.insert(key, compiled);
        Ok(selected)
    }

    fn compile_block(
        &mut self,
        start_rip: u64,
        memory: &GuestMemory,
        block_limit: usize,
    ) -> Result<CachedBlock, ExitReason> {
        if !self.profiling {
            return self.translate_block(start_rip, memory, block_limit);
        }
        let started = Instant::now();
        let result = self.translate_block(start_rip, memory, block_limit);
        self.profile.translation_ns += started.elapsed().as_nanos();
        result
    }

    fn translate_block(
        &mut self,
        start_rip: u64,
        memory: &GuestMemory,
        block_limit: usize,
    ) -> Result<CachedBlock, ExitReason> {
        let lookup = self
            .persistent_cache
            .as_ref()
            .zip(self.cache_identity.as_ref())
            .map(|(cache, identity)| cache.lookup(identity, start_rip, block_limit, memory));
        if let Some(lookup) = lookup {
            match lookup {
                Ok(Some(translation)) => {
                    // Digest checks alone are not authority to execute bytes.
                    // Re-derive the ARM64 words from the verified guest source
                    // before the code reaches the executable cache.
                    if let Err(error) =
                        self.validate_cached_translation(&translation, start_rip, block_limit)
                    {
                        if let Some(cache) = self.persistent_cache.as_ref() {
                            cache.record_validation_rejection();
                        }
                        return Err(self.reject_persistent_cache(error));
                    }
                    let source = translation.source().to_vec().into_boxed_slice();
                    let native_bytes = translation.native().len() * 4;
                    let emitted = self
                        .jit
                        .emit_block(translation.native())
                        .map_err(|_| ExitReason::JitCacheExhausted)?;
                    self.metrics.native_bytes_emitted += native_bytes;
                    self.profile.verified_cache_bytes += source.len() as u64;
                    return Ok(CachedBlock {
                        code: emitted,
                        start: start_rip,
                        source,
                        // Restored blocks never carry direct links. Their
                        // successors go through the dispatcher, which repeats
                        // the source check on every entry.
                        links: std::ptr::null_mut(),
                        native_bytes,
                    });
                }
                Ok(None) => {}
                Err(error) => return Err(self.reject_persistent_cache(error)),
            }
        }

        // Decode the whole block first: lowering needs to know whether a later
        // instruction observes the flags an earlier one produces.
        let decode_started = self.profiling.then(Instant::now);
        let decoded_block = decode_block(memory, start_rip, block_limit)?;
        if let Some(started) = decode_started {
            self.profile.decode_ns += started.elapsed().as_nanos();
        }
        let DecodedBlock {
            insns,
            next_rip: rip,
            source,
        } = decoded_block;

        let codegen_started = self.profiling.then(Instant::now);
        // Emitted code holds pointers into `insns` for helper calls, so the
        // decoded block lives as long as the engine's code cache.

        // A translation made while links are disabled needs no speculative
        // flag writeback path. Existing linked translations still handle
        // disabling links at runtime through the ordinary budget guard.
        let defer_compare_flags = self.links_enabled();
        // Reuse the emission buffer across cold block translations.
        let asm = &mut self.assembler;
        asm.clear();

        // Only full blocks link, from and to: a budget-limited block is
        // selected only when less than a full block of budget is left. Every
        // full block can be a target, whatever its own last instruction.
        let links = if block_limit == MAX_BLOCK_INSTRUCTIONS {
            self.links.allocate(
                start_rip,
                self.native_branch_publication,
                self.dynamic_link_prediction,
                self.return_stack_prediction,
                self.rip_hash_prediction,
            )
        } else {
            std::ptr::null_mut()
        };
        let link_ref = if links.is_null() {
            None
        } else {
            // SAFETY: allocated by `self.links` and not reachable elsewhere.
            let records = unsafe { &mut *links };
            records.target.first_overwrites_flags =
                u64::from(insns.first().is_some_and(overwrites_flags_on_entry));
            if defer_compare_flags {
                records.deferred_compare = plan_deferred_compare(&insns, memory, rip);
            }
            Some(records)
        };
        let emitted_words = emit_translation_words(
            asm,
            &mut self.fault_guard_scratch,
            &insns,
            rip,
            block_limit,
            link_ref,
        );
        if let Some(started) = codegen_started {
            self.profile.codegen_ns += started.elapsed().as_nanos();
        }
        let EmittedWords { body, portable } = emitted_words;

        let native_bytes = asm.instructions().len() * 4;
        let publish_started = self.profiling.then(Instant::now);
        let emitted = if self.native_branch_publication && !links.is_null() {
            // SAFETY: this freshly allocated record has no published target.
            let records = unsafe { &mut *links };
            let block = match records.branch_words {
                [Some(first), Some(second)] => {
                    let (block, [a, b]) = self
                        .jit
                        .emit_linkable_block(asm.instructions(), [first, second])
                        .map_err(|_| ExitReason::JitCacheExhausted)?;
                    records.slots[0].branch_site = Some(a);
                    records.slots[1].branch_site = Some(b);
                    block
                }
                [Some(word), None] => {
                    let (block, [site]) = self
                        .jit
                        .emit_linkable_block(asm.instructions(), [word])
                        .map_err(|_| ExitReason::JitCacheExhausted)?;
                    records.slots[0].branch_site = Some(site);
                    block
                }
                [None, None] => {
                    let (block, []) = self
                        .jit
                        .emit_linkable_block::<0>(asm.instructions(), [])
                        .map_err(|_| ExitReason::JitCacheExhausted)?;
                    block
                }
                [None, Some(_)] => return Err(ExitReason::JitCacheExhausted),
            };
            records.target.native_block = Some(block);
            records.target.body_word = body;
            self.jit
                .entry_ptr(block)
                .map_err(|_| ExitReason::JitCacheExhausted)?
        } else {
            self.jit
                .emit_block(asm.instructions())
                .map_err(|_| ExitReason::JitCacheExhausted)?
        };
        if let Some(started) = publish_started {
            self.profile.jit_publish_ns += started.elapsed().as_nanos();
        }
        self.metrics.blocks_compiled += 1;
        self.metrics.native_bytes_emitted += native_bytes;
        self.profile.translations += 1;
        self.profile.translated_guest_instructions += insns.len() as u64;
        self.decoded_blocks.push(insns);
        if !links.is_null() {
            // SAFETY: owned by `self.links`; the emitted code is not running.
            unsafe {
                (*links).target.body = emitted as u64 + body as u64 * 4;
            }
        }

        let write_error = if portable {
            self.persistent_cache
                .as_ref()
                .zip(self.cache_identity.as_ref())
                .and_then(|(cache, identity)| {
                    let translation = CachedTranslation::new(
                        start_rip,
                        block_limit,
                        source.clone(),
                        asm.instructions().to_vec().into_boxed_slice(),
                        true,
                    );
                    cache
                        .insert(identity, &translation)
                        .err()
                        .map(|error| error.to_string())
                })
        } else {
            None
        };
        if let Some(message) = write_error {
            return Err(self.reject_persistent_cache_message(message));
        }

        Ok(CachedBlock {
            code: emitted,
            start: start_rip,
            source,
            links,
            native_bytes,
        })
    }
}

/// Decode one bounded block and keep the exact bytes the decoder consumed.
///
/// The same routine serves cold translation and cache validation. The fetched
/// bytes are authoritative only for the decode that produced them, so a stored
/// source string can never be compared with words decoded from a different
/// byte sequence.
fn decode_block(
    memory: &GuestMemory,
    start_rip: u64,
    block_limit: usize,
) -> Result<DecodedBlock, ExitReason> {
    let mut decoded = Vec::with_capacity(block_limit);
    let mut fetched = Vec::with_capacity(block_limit * 8);
    let mut rip = start_rip;
    while decoded.len() < block_limit {
        let insn = decode(rip, |address| {
            let byte = memory.fetch_instruction_byte(address)?;
            fetched.push(byte);
            Ok(byte)
        })
        .map_err(ExitReason::from)?;
        if !is_translatable(&insn) {
            return Err(ExitReason::IllegalInstruction(0x05));
        }
        rip = insn.next_rip();
        decoded.push(insn);
        // Intra-block self-modifying code: when any byte of this instruction
        // is writable, an earlier memory-writing instruction in the same
        // block could mutate it — dynamically, after the whole block was
        // decoded — and x86 requires the write to be observed. The mutation
        // epoch only re-verifies translations at dispatch boundaries, so the
        // block must end before execution can reach writable code bytes.
        // Truncation is target-side, so every writing form — stores, RMWs,
        // string operations, pushes and calls alike — is covered without
        // knowing which instructions write: either no byte of the block is
        // writable and no write can mutate it, or the block ends before the
        // writable bytes. A writable first instruction forms a
        // single-instruction block, which is exact: its own writes complete
        // before the exit. Non-writable code — the common case — is
        // unaffected. The per-byte scan runs once per translation.
        if (insn.rip..insn.next_rip()).any(|address| memory.can_write(address, 1)) {
            if decoded.len() == 1 {
                break;
            }
            let tail = decoded.pop().expect("more than one instruction");
            rip = tail.rip;
            fetched.truncate(fetched.len() - usize::from(tail.len));
            break;
        }
        // The terminator check comes after the writability truncation on
        // purpose: a terminator in writable memory must not close a block
        // that earlier instructions could have rewritten mid-flight —
        // crossing from read-execute into writable bytes is exactly the
        // mixed-permission shape real images produce at page boundaries.
        if insn.op.is_terminator() {
            break;
        }
    }
    let expected_source_len = rip.wrapping_sub(start_rip) as usize;
    let source = if fetched.len() == expected_source_len {
        fetched.into_boxed_slice()
    } else {
        // Keep the contract exact if a decoder form ever consumes bytes
        // outside its reported length.
        (0..expected_source_len)
            .map(|offset| memory.fetch_instruction_byte(start_rip.wrapping_add(offset as u64)))
            .collect::<Result<Box<[u8]>, _>>()
            .map_err(ExitReason::MemoryFault)?
    };
    Ok(DecodedBlock {
        insns: decoded.into_boxed_slice(),
        next_rip: rip,
        source,
    })
}

/// Emit one ARM64 block. Link records are optional: cold translation supplies
/// them, while cache validation passes none and therefore cannot reproduce a
/// word sequence that would embed host addresses.
fn emit_translation_words(
    asm: &mut Arm64Assembler,
    fault_guards: &mut Vec<usize>,
    insns: &[Insn],
    rip: u64,
    block_limit: usize,
    links: Option<&mut BlockLinks>,
) -> EmittedWords {
    // Function Prologue:
    // Inputs: X0 = &mut CpuState.gpr[0], X1 = &mut BlockContext
    // We preserve host callee-saved registers X19, X20, X21, X29 (FP), X30 (LR)
    asm.stp_pre_64(X29, X30, SP, -48);
    asm.str_uoff_64(X19, SP, 16);
    asm.str_uoff_64(X20, SP, 24);
    asm.str_uoff_64(X21, SP, 32);

    // Keep CPU GPR pointer in callee-saved X19
    asm.mov_reg_64(X19, X0);
    // Keep BlockContext pointer in callee-saved X20
    asm.mov_reg_64(X20, X1);
    // A link enters here, in the frame and with the X19 and X20 of the
    // first block of its chain. Every block has the same prologue and
    // epilogue, so any of them can return from that frame.
    let body = asm.current_offset();

    let guards = std::mem::take(fault_guards);
    let mut emitter = Emitter {
        asm,
        fault_guards: guards,
        portable: true,
        forwarded_reg: None,
        deferred_reg: None,
        gpr_run: None,
        xmm_run: None,
    };
    debug_assert!(emitter.fault_guards.is_empty());
    let live = flags_live_after(insns);
    let deferred_compare = links.as_ref().and_then(|records| records.deferred_compare);
    for (index, insn) in insns.iter().enumerate() {
        let destination = register_alu_destination(insn);
        debug_assert!(emitter.forwarded_reg.is_none() || emitter.forwarded_reg == destination);
        if emitter.gpr_run.is_none() && emitter.xmm_run.is_none() && emitter.forwarded_reg.is_none()
        {
            emitter.gpr_run = plan_gpr_run(insns, index);
            if emitter.gpr_run.is_none() {
                emitter.xmm_run = plan_xmm_run(insns, index);
            }
        }
        // The X11 fast path remains for a single-destination GPR chain with
        // no other repeated operands. Active register mappings own all their
        // deferred writes and flush them at the end of the admitted run.
        emitter.deferred_reg = if emitter.gpr_run.is_some() || emitter.xmm_run.is_some() {
            None
        } else {
            destination
                .filter(|reg| insns.get(index + 1).and_then(register_alu_destination) == Some(*reg))
        };
        let host_condition = if insn.op == Op::Jcc {
            index.checked_sub(1).and_then(|previous| {
                native_branch_condition(&insns[previous], live[previous], insn.condition)
            })
        } else {
            None
        };
        if emitter.xmm_run.is_some() {
            emitter.lower_cached_xmm(insn);
        } else if deferred_compare.is_some() && index + 2 == insns.len() {
            // The penultimate CMP is a native, non-faulting register form.
            // Keep the inputs for the cold writeback route. SUBS still sets
            // the exact host condition consumed by the adjacent Jcc.
            debug_assert_eq!(insn.op, Op::Cmp);
            debug_assert!(
                emitter.gpr_run.is_none()
                    && emitter.xmm_run.is_none()
                    && emitter.forwarded_reg.is_none()
            );
            emitter.alu(insn, index, 0);
            emitter.asm.mov_reg_64(X15, X9);
            emitter.asm.mov_reg_64(X16, X10);
        } else if is_native(insn) {
            emitter.lower(insn, index, live[index], host_condition);
        } else {
            emitter.call_semantics(insn, index);
        }
        emitter.forwarded_reg = emitter.deferred_reg;
        if emitter
            .gpr_run
            .as_ref()
            .is_some_and(|run| index + 1 == run.end)
        {
            emitter.flush_gpr_run();
        }
        if emitter
            .xmm_run
            .as_ref()
            .is_some_and(|run| index + 1 == run.end)
        {
            emitter.flush_xmm_run();
        }
    }
    debug_assert!(
        emitter.forwarded_reg.is_none() && emitter.gpr_run.is_none() && emitter.xmm_run.is_none()
    );
    let Emitter {
        asm,
        fault_guards: mut guards,
        portable,
        ..
    } = emitter;
    let mut portable = portable;

    if !insns.last().is_some_and(|insn| insn.op.is_terminator()) {
        // End of basic block quota, update RIP.
        asm.load_imm_64(X9, rip);
        asm.str_uoff_64(X9, X19, RIP_OFFSET);
    }

    // Only full blocks link, from and to: a budget-limited block is selected
    // only when less than a full block of budget is left. A portable cache
    // entry cannot contain this stub because it embeds host slot addresses.
    if block_limit == MAX_BLOCK_INSTRUCTIONS
        && let Some(links) = links
    {
        let (successors, count) = static_successors(insns, rip);
        let last = insns.last().expect("a translated block has instructions");
        if links.return_stack_prediction && is_native(last) && last.op == Op::Call {
            portable = false;
            // The CALL has already completed its checked guest stack write.
            // Slot 0 is reserved for the callee (static or dynamic);
            // slot 1 names the continuation.
            links.slots[1].rip = last.next_rip();
            emit_return_stack_push(asm, &mut links.slots[1]);
        }
        if count > 0 || (links.dynamic_link_prediction && dynamic_successor(insns)) {
            portable = false;
            let predict_return = links.return_stack_prediction && last.op == Op::Ret;
            emit_link_exit(
                asm,
                links,
                &successors[..count],
                insns.len() as u64,
                predict_return,
            );
        }
    }

    // Return number of guest instructions executed in this block in X0
    asm.load_imm_64(X0, insns.len() as u64);

    // Epilogue: faulting paths jump here with X0 already set to the number
    // of instructions that completed before the fault.
    let epilogue = asm.current_offset();
    // A translatable x86 instruction has at most one memory operand. A
    // read-modify-write form can have read and write guards, and a guarded
    // native lowering can add one shared-semantics exit.
    debug_assert!(guards.len() <= MAX_BLOCK_INSTRUCTIONS * 3);
    for &index in &guards {
        asm.patch_b(index, epilogue as i32 - index as i32);
    }
    guards.clear();
    *fault_guards = guards;
    asm.ldr_uoff_64(X19, SP, 16);
    asm.ldr_uoff_64(X20, SP, 24);
    asm.ldr_uoff_64(X21, SP, 32);
    asm.ldp_post_64(X29, X30, SP, 48);
    asm.ret();
    EmittedWords { body, portable }
}

/// Guest addresses a block's last instruction passes control to that are
/// known when it is translated, in the order its exit stub tests them, and
/// how many there are. `next` is the address after the block.
fn static_successors(insns: &[Insn], next: u64) -> ([u64; 2], usize) {
    let Some(last) = insns.last() else {
        return ([0; 2], 0);
    };
    if !last.op.is_terminator() {
        // The block ended at the instruction quota.
        return ([next, 0], 1);
    }
    if !is_native(last) || last.encoding != Encoding::Rel {
        // RET and indirect branches have no statically known successor.
        return ([0; 2], 0);
    }
    match last.op {
        Op::Jmp | Op::Call => ([last.imm, 0], 1),
        Op::Jcc if last.imm == next => ([next, 0], 1),
        Op::Jcc => ([last.imm, next], 2),
        _ => ([0; 2], 0),
    }
}

/// These native transfers compute and commit the actual (checked) guest RIP
/// before a prediction is consulted. CALL also completes its stack write.
fn dynamic_successor(insns: &[Insn]) -> bool {
    insns.last().is_some_and(|last| {
        is_native(last)
            && (last.op == Op::Ret
                || (matches!(last.op, Op::Jmp | Op::Call) && last.encoding != Encoding::Rel))
    })
}

/// Record a CALL's continuation after its architectural effects complete.
/// On overflow discard the older predictions and start a new bounded stack.
fn emit_return_stack_push(asm: &mut Arm64Assembler, slot: &mut LinkSlot) {
    asm.ldr_uoff_64(X9, X20, BLOCK_CTX_RETURN_STACK_OFFSET);
    asm.ldr_uoff_64(X10, X9, RETURN_STACK_DEPTH_OFFSET);
    asm.load_imm_64(X11, RETURN_STACK_CAPACITY as u64);
    asm.cmp_reg_64(X10, X11);
    asm.csel_64(X10, X10, XZR, Condition::Cc);
    asm.add_imm_64(X11, X9, RETURN_STACK_SLOTS_OFFSET);
    asm.load_imm_64(X12, 3);
    asm.lslv_64(X12, X10, X12);
    asm.load_imm_64(X13, std::ptr::from_mut(slot) as u64);
    asm.str_reg_64(X13, X11, X12);
    asm.add_imm_64(X10, X10, 1);
    asm.str_uoff_64(X10, X9, RETURN_STACK_DEPTH_OFFSET);
}

/// Pop a CALL continuation only after RET has read and committed the actual
/// guest stack target. The selected slot is still subjected to the ordinary
/// target verification and budget guards before any native code is entered.
/// Returns the branch to those guards, with X11 naming the predicted slot.
fn emit_return_stack_pop(asm: &mut Arm64Assembler) -> usize {
    // X9 is the actual guest RIP, and must survive the prediction.
    asm.ldr_uoff_64(X10, X20, BLOCK_CTX_RETURN_STACK_OFFSET);
    asm.ldr_uoff_64(X11, X10, RETURN_STACK_DEPTH_OFFSET);
    let empty = asm.current_offset();
    asm.cbz_64(X11, 0);
    asm.sub_imm_64(X11, X11, 1);
    asm.str_uoff_64(X11, X10, RETURN_STACK_DEPTH_OFFSET);
    asm.add_imm_64(X12, X10, RETURN_STACK_SLOTS_OFFSET);
    asm.load_imm_64(X13, 3);
    asm.lslv_64(X11, X11, X13);
    asm.ldr_reg_64(X11, X12, X11);
    asm.ldr_uoff_64(X12, X11, SLOT_RIP_OFFSET);
    asm.cmp_reg_64(X12, X9);
    let mismatch = asm.current_offset();
    asm.b_cond(Condition::Ne, 0);
    let matched = asm.current_offset();
    asm.b(0);
    // A non-LIFO return may change the guest stack arbitrarily. Drop every
    // outstanding prediction and let the ordinary indirect-site cache try.
    let clear = asm.current_offset();
    asm.patch_b_cond(mismatch, Condition::Ne, clear as i32 - mismatch as i32);
    asm.str_uoff_64(XZR, X10, RETURN_STACK_DEPTH_OFFSET);
    let absent = asm.current_offset();
    asm.patch_cbz_64(empty, absent as i32 - empty as i32);
    matched
}

/// Write the arithmetic flags using the operands in X9/X10, result in
/// `result`, and the NZCV just produced by the corresponding host operation.
/// X12 and X13 are scratch. Shared by normal lowering and the CMP cold path.
fn emit_alu_flags(asm: &mut Arm64Assembler, op: Op, size: u8, live: u8, result: u8) {
    let logical = matches!(op, Op::And | Op::Or | Op::Xor | Op::Test);
    let wide = size == 8;
    let narrow = matches!(size, 1 | 2);
    let bits = 8 * size;
    let sign = bits - 1;
    if logical {
        if live & (ZF_BIT | SF_BIT) != 0 && !narrow {
            if wide {
                asm.tst_reg_64(result, result);
            } else {
                asm.tst_reg_32(result, result);
            }
        }
        if live & CF_BIT != 0 {
            asm.strb_uoff(XZR, X19, CF);
        }
        if live & OF_BIT != 0 {
            asm.strb_uoff(XZR, X19, OF);
        }
    } else {
        if live & CF_BIT != 0 {
            match op {
                // INC and DEC leave CF unchanged.
                Op::Inc | Op::Dec => {}
                Op::Add | Op::Adc if narrow => {
                    // The unmasked narrow sum is preserved in X17 before the
                    // architectural result is truncated. Its first bit above
                    // the operand is exactly the x86 carry.
                    asm.ubfx_bit_32(X12, X17, bits);
                    asm.strb_uoff(X12, X19, CF);
                }
                Op::Add | Op::Adc => {
                    asm.cset_32(X12, Condition::Cs);
                    asm.strb_uoff(X12, X19, CF);
                }
                _ if narrow => {
                    // X16 is the width-truncated subtrahend plus the incoming
                    // borrow. ARM C is clear exactly when X9 < X16, which is
                    // the x86 borrow out of the narrow subtraction.
                    asm.cmp_reg_64(X9, X16);
                    asm.cset_32(X12, Condition::Cc);
                    asm.strb_uoff(X12, X19, CF);
                }
                // ARM C is set when a subtraction does not borrow; x86 CF
                // is the borrow itself.
                _ => {
                    asm.cset_32(X12, Condition::Cc);
                    asm.strb_uoff(X12, X19, CF);
                }
            }
        }
        if live & OF_BIT != 0 {
            if narrow {
                if matches!(op, Op::Add | Op::Adc | Op::Inc) {
                    // Addition overflows when both inputs have the result's
                    // opposite sign at the operand sign bit.
                    asm.eor_reg_64(X12, X9, result);
                    asm.eor_reg_64(X13, X10, result);
                    asm.and_reg_64(X12, X12, X13);
                } else {
                    // Subtraction overflows when the input signs differ and
                    // the result sign differs from the minuend's sign.
                    asm.eor_reg_64(X12, X9, X10);
                    asm.eor_reg_64(X13, X9, result);
                    asm.and_reg_64(X12, X12, X13);
                }
                asm.ubfx_bit_32(X12, X12, sign);
            } else {
                asm.cset_32(X12, Condition::Vs);
            }
            asm.strb_uoff(X12, X19, OF);
        }
    }
    if live & ZF_BIT != 0 {
        if narrow {
            asm.tst_reg_64(result, result);
        }
        asm.cset_32(X12, Condition::Eq);
        asm.strb_uoff(X12, X19, ZF);
    }
    if live & SF_BIT != 0 {
        if narrow {
            asm.ubfx_bit_32(X12, result, sign);
        } else {
            asm.cset_32(X12, Condition::Mi);
        }
        asm.strb_uoff(X12, X19, SF);
    }
    if !logical && live & AF_BIT != 0 {
        // AF is the carry into bit 4: bit 4 of a ^ b ^ result.
        asm.eor_lsr_32(X12, X9, X10, 0);
        asm.eor_lsr_32(X12, X12, result, 0);
        asm.ubfx_bit_32(X12, X12, 4);
        asm.strb_uoff(X12, X19, AF);
    }
    if live & PF_BIT != 0 {
        // PF is set when the low result byte has an even number of ones.
        asm.eor_lsr_32(X12, result, result, 4);
        asm.eor_lsr_32(X12, X12, X12, 2);
        asm.eor_lsr_32(X12, X12, X12, 1);
        asm.load_imm_64(X13, 1);
        asm.bic_reg_32(X12, X13, X12);
        asm.strb_uoff(X12, X19, PF);
    }
}

/// Link checks have overwritten NZCV. Recompute it from the original CMP
/// operands and materialize all six byte flags before guest state is visible.
fn materialize_deferred_compare(asm: &mut Arm64Assembler, compare: DeferredCompare) {
    asm.mov_reg_64(X9, X15);
    asm.mov_reg_64(X10, X16);
    if compare.wide {
        asm.subs_reg_64(X11, X9, X10);
    } else {
        asm.subs_reg_32(X11, X9, X10);
    }
    emit_alu_flags(
        asm,
        Op::Cmp,
        if compare.wide { 8 } else { 4 },
        ALL_FLAGS,
        X11,
    );
}

/// Emit the exit stub of a full block with static or predicted successors.
/// It follows the link that the guest RIP names when the conditions in the
/// [`DbtEngine`] documentation hold. Otherwise it records that slot for the
/// dispatcher and falls through to the block's ordinary return of `len`.
fn emit_link_exit(
    asm: &mut Arm64Assembler,
    links: &mut BlockLinks,
    successors: &[u64],
    len: u64,
    predict_return: bool,
) {
    let deferred_compare = links.deferred_compare;
    debug_assert!(deferred_compare.is_none() || !successors.is_empty());
    let slots = &mut links.slots;
    asm.ldr_uoff_64(X9, X19, RIP_OFFSET);
    // With two successors, the first (a Jcc's target) is tested and the
    // second is taken otherwise. The start check below still requires the
    // target to begin at the guest RIP.
    let mut to_check = None;
    if successors.is_empty() {
        if predict_return {
            to_check = Some(emit_return_stack_pop(asm));
        }
        // A dynamic site has one replaceable target. Only the dispatcher can
        // update it, and the ordinary target-start check compares the actual
        // RIP before entering native code. Never publish a direct branch here.
        slots[0].dynamic = true;
        asm.load_imm_64(X11, std::ptr::from_mut(&mut slots[0]) as u64);
    }
    for (index, (&rip, slot)) in successors.iter().zip(slots.iter_mut()).enumerate() {
        slot.rip = rip;
        let address = std::ptr::from_mut(slot) as u64;
        if index + 1 < successors.len() {
            asm.load_imm_64(X10, rip);
            asm.cmp_reg_64(X9, X10);
            let mismatch = asm.current_offset();
            asm.b_cond(Condition::Ne, 0);
            asm.load_imm_64(X11, address);
            to_check = Some(asm.current_offset());
            asm.b(0);
            let next = asm.current_offset();
            asm.patch_b_cond(mismatch, Condition::Ne, next as i32 - mismatch as i32);
        } else {
            asm.load_imm_64(X11, address);
        }
    }
    // X9 = guest RIP, X11 = the slot of that successor.
    let check = asm.current_offset();
    if let Some(branch) = to_check {
        asm.patch_b(branch, check as i32 - branch as i32);
    }
    asm.ldr_uoff_64(X12, X11, SLOT_TARGET_OFFSET);
    let no_target = asm.current_offset();
    asm.cbz_64(X12, 0);
    // A target is verified only while the address space's mutation epoch is
    // still the value its source bytes were validated in: a store to
    // executable memory or a structure mutation in any worker moves it. The
    // chain-live flag is zero once an exit or fault is recorded.
    asm.ldr_uoff_64(X13, X12, TARGET_EPOCH_OFFSET);
    asm.ldr_uoff_64(X14, X20, BLOCK_CTX_EPOCH_PTR_OFFSET);
    asm.ldr_uoff_64(X14, X14, 0);
    asm.cmp_reg_64(X13, X14);
    let unverified = asm.current_offset();
    asm.b_cond(Condition::Ne, 0);
    asm.ldr_uoff_64(X14, X20, BLOCK_CTX_EPOCH_OFFSET);
    let stopped = asm.current_offset();
    asm.cbz_64(X14, 0);
    asm.ldr_uoff_64(X13, X12, TARGET_START_OFFSET);
    asm.cmp_reg_64(X13, X9);
    let elsewhere = asm.current_offset();
    asm.b_cond(Condition::Ne, 0);
    // headroom - len, refusing to wrap.
    asm.ldr_uoff_64(X13, X20, BLOCK_CTX_HEADROOM_OFFSET);
    asm.load_imm_64(X14, len);
    asm.subs_reg_64(X13, X13, X14);
    let over_budget = asm.current_offset();
    asm.b_cond(Condition::Cc, 0);
    // The normal link guards have passed. The current target can discard the
    // pending CMP flags only if its first instruction overwrites every one.
    let materialize_link = deferred_compare.map(|_| {
        asm.ldr_uoff_64(X14, X12, TARGET_FLAGS_OFFSET);
        let needs_flags = asm.current_offset();
        asm.cbz_64(X14, 0);
        asm.ldr_uoff_64(X14, X20, BLOCK_CTX_FLAG_SPILLS_ELIDED_OFFSET);
        asm.add_imm_64(X14, X14, 1);
        asm.str_uoff_64(X14, X20, BLOCK_CTX_FLAG_SPILLS_ELIDED_OFFSET);
        needs_flags
    });
    // Follow the link: charge this block, then enter the target.
    let follow = asm.current_offset();
    asm.str_uoff_64(X13, X20, BLOCK_CTX_HEADROOM_OFFSET);
    asm.ldr_uoff_64(X13, X20, BLOCK_CTX_LINKS_FOLLOWED_OFFSET);
    asm.add_imm_64(X13, X13, 1);
    asm.str_uoff_64(X13, X20, BLOCK_CTX_LINKS_FOLLOWED_OFFSET);
    // All patch sites are reached only after the shared RIP, epoch and
    // budget guards. Select the same successor as X11 above. A NOP in either
    // slot falls through (or jumps over the other slot) to the indirect path.
    if links.native_branch_publication {
        match successors {
            [_] => {
                links.branch_words[0] = Some(asm.current_offset());
                asm.nop();
            }
            [first, _] => {
                asm.load_imm_64(X10, *first);
                asm.cmp_reg_64(X9, X10);
                let second = asm.current_offset();
                asm.b_cond(Condition::Ne, 0);
                links.branch_words[0] = Some(asm.current_offset());
                asm.nop();
                let skip_second = asm.current_offset();
                asm.b(0);
                let second_word = asm.current_offset();
                asm.patch_b_cond(second, Condition::Ne, second_word as i32 - second as i32);
                links.branch_words[1] = Some(second_word);
                asm.nop();
                let fallback = asm.current_offset();
                asm.patch_b(skip_second, fallback as i32 - skip_second as i32);
            }
            _ => {}
        }
    }
    asm.ldr_uoff_64(X13, X12, TARGET_BODY_OFFSET);
    asm.br(X13);
    // A verified successor that needs the flags still follows the original
    // link after the shared writeback path. Save the three live link values
    // across recomputation; X7 distinguishes this path from dispatcher exits.
    let to_materialize = materialize_link.map(|branch| {
        let preserve = asm.current_offset();
        asm.patch_cbz_64(branch, preserve as i32 - branch as i32);
        asm.mov_reg_64(X4, X9);
        asm.mov_reg_64(X5, X12);
        asm.mov_reg_64(X6, X13);
        asm.load_imm_64(X7, 1);
        let materialize = asm.current_offset();
        asm.b(0);
        materialize
    });
    // Only dynamic exits may use the second prediction path. Keep X11 (the
    // original site or return slot) unchanged for dispatcher training if the
    // hash misses. The site budget failure needs no second lookup.
    let miss = asm.current_offset();
    if successors.is_empty() && links.rip_hash_prediction {
        emit_rip_hash_probe(asm, len, follow);
    }
    let exit = asm.current_offset();
    asm.patch_cbz_64(no_target, miss as i32 - no_target as i32);
    asm.patch_cbz_64(stopped, miss as i32 - stopped as i32);
    for branch in [unverified, elsewhere] {
        asm.patch_b_cond(branch, Condition::Ne, miss as i32 - branch as i32);
    }
    asm.patch_b_cond(over_budget, Condition::Cc, exit as i32 - over_budget as i32);
    asm.str_uoff_64(X11, X20, BLOCK_CTX_MISSED_SLOT_OFFSET);
    if let Some(compare) = deferred_compare {
        asm.mov_reg_64(X7, XZR);
        let materialize = asm.current_offset();
        let branch = to_materialize.expect("deferred static link");
        asm.patch_b(branch, materialize as i32 - branch as i32);
        materialize_deferred_compare(asm, compare);
        let return_to_dispatcher = asm.current_offset();
        asm.cbz_64(X7, 0);
        asm.mov_reg_64(X9, X4);
        asm.mov_reg_64(X12, X5);
        asm.mov_reg_64(X13, X6);
        let resume = asm.current_offset();
        asm.b(follow as i32 - resume as i32);
        let end = asm.current_offset();
        asm.patch_cbz_64(
            return_to_dispatcher,
            end as i32 - return_to_dispatcher as i32,
        );
    }
}

/// Inline second-level lookup for a checked dynamic transfer. Buckets contain
/// only arena-owned LinkTarget pointers selected in this execute invocation.
/// All key/epoch/budget failures fall through to the dispatcher; a hit jumps
/// to the ordinary guarded link-follow path with X12 and X13 populated.
fn emit_rip_hash_probe(asm: &mut Arm64Assembler, len: u64, follow: usize) {
    // A second lookup cannot help if the dispatcher would stop or select a
    // shortened block. Keep the charged headroom in a scratch register.
    asm.ldr_uoff_64(X15, X20, BLOCK_CTX_HEADROOM_OFFSET);
    asm.load_imm_64(X14, len);
    asm.subs_reg_64(X15, X15, X14);
    let over_budget = asm.current_offset();
    asm.b_cond(Condition::Cc, 0);
    asm.ldr_uoff_64(X10, X20, BLOCK_CTX_HASH_PROBES_OFFSET);
    asm.add_imm_64(X10, X10, 1);
    asm.str_uoff_64(X10, X20, BLOCK_CTX_HASH_PROBES_OFFSET);
    // Same direct-map function as rip_hash_index: ((RIP ^ (RIP >> 4)) & 63).
    asm.lsr_imm_64(X10, X9, 4);
    asm.eor_reg_64(X10, X10, X9);
    asm.load_imm_64(X13, RIP_HASH_MASK);
    asm.and_reg_64(X10, X10, X13);
    asm.ldr_uoff_64(X14, X20, BLOCK_CTX_HASH_TARGETS_OFFSET);
    asm.add_reg_shifted_64(X14, X14, X10, 3);
    asm.ldr_uoff_64(X12, X14, 0);
    let absent = asm.current_offset();
    asm.cbz_64(X12, 0);
    asm.ldr_uoff_64(X13, X12, TARGET_EPOCH_OFFSET);
    asm.ldr_uoff_64(X14, X20, BLOCK_CTX_EPOCH_PTR_OFFSET);
    asm.ldr_uoff_64(X14, X14, 0);
    asm.cmp_reg_64(X13, X14);
    let stale = asm.current_offset();
    asm.b_cond(Condition::Ne, 0);
    asm.ldr_uoff_64(X14, X20, BLOCK_CTX_EPOCH_OFFSET);
    let stopped = asm.current_offset();
    asm.cbz_64(X14, 0);
    asm.ldr_uoff_64(X13, X12, TARGET_START_OFFSET);
    asm.cmp_reg_64(X13, X9);
    let collision = asm.current_offset();
    asm.b_cond(Condition::Ne, 0);
    asm.mov_reg_64(X13, X15);
    asm.ldr_uoff_64(X10, X20, BLOCK_CTX_HASH_FOLLOWED_OFFSET);
    asm.add_imm_64(X10, X10, 1);
    asm.str_uoff_64(X10, X20, BLOCK_CTX_HASH_FOLLOWED_OFFSET);
    asm.b(follow as i32 - asm.current_offset() as i32);
    let exit = asm.current_offset();
    asm.patch_cbz_64(absent, exit as i32 - absent as i32);
    asm.patch_cbz_64(stopped, exit as i32 - stopped as i32);
    for branch in [stale, collision] {
        asm.patch_b_cond(branch, Condition::Ne, exit as i32 - branch as i32);
    }
    asm.patch_b_cond(over_budget, Condition::Cc, exit as i32 - over_budget as i32);
}

const RIP_OFFSET: u32 = std::mem::offset_of!(CpuState, rip) as u32;
const FS_BASE_OFFSET: u32 = std::mem::offset_of!(CpuState, fs_base) as u32;
const GS_BASE_OFFSET: u32 = std::mem::offset_of!(CpuState, gs_base) as u32;
const FLAGS_OFFSET: u32 = std::mem::offset_of!(CpuState, flags) as u32;
const CF: u32 = FLAGS_OFFSET + std::mem::offset_of!(RFlags, cf) as u32;
const ZF: u32 = FLAGS_OFFSET + std::mem::offset_of!(RFlags, zf) as u32;
const SF: u32 = FLAGS_OFFSET + std::mem::offset_of!(RFlags, sf) as u32;
const OF: u32 = FLAGS_OFFSET + std::mem::offset_of!(RFlags, of) as u32;
const PF: u32 = FLAGS_OFFSET + std::mem::offset_of!(RFlags, pf) as u32;
const AF: u32 = FLAGS_OFFSET + std::mem::offset_of!(RFlags, af) as u32;
// Flag mask bits, as in `Op::flags_read` and `Op::flags_written`.
const CF_BIT: u8 = 1;
const ZF_BIT: u8 = 2;
const SF_BIT: u8 = 4;
const OF_BIT: u8 = 8;
const PF_BIT: u8 = 16;
const AF_BIT: u8 = 32;
const ALL_FLAGS: u8 = 0x3F;

const NEON_EOR: u32 = 0x6e20_1c00; // EOR Vd.16B, Vn.16B, Vm.16B
const NEON_ORR: u32 = 0x4ea0_1c00; // ORR Vd.16B, Vn.16B, Vm.16B
const NEON_BSL: u32 = 0x6e60_1c00; // BSL Vd.16B, Vn.16B, Vm.16B
// SXTL and UXTL of the low lanes; the lane width in bits goes at bit 16.
const NEON_SXTL: u32 = 0x0f00_a400;
const NEON_UXTL: u32 = 0x2f00_a400;

fn xmm_offset(index: u8) -> u32 {
    std::mem::offset_of!(CpuState, xmm) as u32 + u32::from(index) * 16
}

fn ymm_high_offset(index: u8) -> u32 {
    std::mem::offset_of!(CpuState, ymm_high) as u32 + u32::from(index) * 16
}

/// Byte offset of one vector lane in the architectural register file. The
/// high 128-bit half of a YMM register is stored separately from its XMM half.
fn vector_lane_offset(index: u8, lane: u8, width: u8) -> u32 {
    let lanes_in_half = 16 / width;
    let base = if lane < lanes_in_half {
        xmm_offset(index)
    } else {
        ymm_high_offset(index)
    };
    base + u32::from(lane % lanes_in_half) * u32::from(width)
}

fn reg_offset(index: u8) -> u32 {
    u32::from(index) * 8
}

/// Whether a VEX vector form is lowered to NEON: the full-width moves, and the
/// lane-wise operations whose legacy SSE form already has an exact NEON rule.
/// A 256-bit form is two independent 128-bit halves, low from XMM and high from
/// the YMM upper half; a 128-bit form clears the destination's upper half
/// (Intel SDM Vol. 1, 14.1.3). A memory operand must be the whole vector.
fn vex_vector_native(insn: &Insn) -> bool {
    let Some(vex) = insn.vex else {
        return false;
    };
    let uniform_shift = matches!(
        insn.op,
        Op::Psllw
            | Op::Pslld
            | Op::Psllq
            | Op::Psrlw
            | Op::Psrld
            | Op::Psrlq
            | Op::Psraw
            | Op::Psrad
    ) && matches!(insn.encoding, Encoding::XmmRm | Encoding::RmImmXmm);
    let widening = neon_widening(insn.op).is_some();
    if insn.memory().is_some() {
        let operand_size = if widening {
            vex.length >> neon_widening(insn.op).expect("widening").1.len()
        } else {
            vex.length
        };
        if !scalar_lane_native_op(insn.op) && insn.rm_size != operand_size && !uniform_shift {
            return false;
        }
    }
    match (insn.op, insn.encoding) {
        (Op::Movaps | Op::Movups | Op::Movdqa | Op::Movdqu, Encoding::XmmRm | Encoding::RmXmm) => {
            vex.source.is_none()
        }
        (op, encoding)
            if (uniform_shift
                && matches!(
                    op,
                    Op::Psllw
                        | Op::Pslld
                        | Op::Psllq
                        | Op::Psrlw
                        | Op::Psrld
                        | Op::Psrlq
                        | Op::Psraw
                        | Op::Psrad
                )
                && matches!(encoding, Encoding::XmmRm | Encoding::RmImmXmm))
                || (matches!(op, Op::Pslldq | Op::Psrldq) && encoding == Encoding::RmImmXmm) =>
        {
            vex.source.is_some()
        }
        (Op::Pinsrb | Op::Pinsrw | Op::Pinsrd, Encoding::XmmGprImm) => {
            vex.length == 16 && vex.source.is_some()
        }
        (Op::Pextrb | Op::Pextrw | Op::Pextrd | Op::Extractps, Encoding::GprXmmImm) => {
            vex.length == 16 && vex.source.is_none()
        }
        (Op::Pextrw, Encoding::RegXmmImm) => vex.length == 16 && vex.source.is_none(),
        (Op::Movmskps | Op::Movmskpd | Op::Pmovmskb, Encoding::RegXmm) => true,
        (Op::Pblendvb | Op::Blendvps | Op::Blendvpd, Encoding::XmmRmImm) => vex.source.is_some(),
        (Op::Testps | Op::Testpd, Encoding::XmmRm) => true,
        (
            Op::Ptest
            | Op::Psadbw
            | Op::Pmaddwd
            | Op::Phaddw
            | Op::Phaddd
            | Op::Phaddsw
            | Op::Phsubw
            | Op::Phsubd
            | Op::Phsubsw
            | Op::Pmaddubsw
            | Op::Psignb
            | Op::Psignw
            | Op::Psignd
            | Op::Pmuludq
            | Op::Pmuldq
            | Op::Pmulhw
            | Op::Pmulhuw
            | Op::Pmulhrsw
            | Op::Packsswb
            | Op::Packuswb
            | Op::Packssdw
            | Op::Packusdw,
            Encoding::XmmRm,
        ) => vex.source.is_some() || insn.op == Op::Ptest,
        (Op::Mpsadbw, Encoding::XmmRmImm) => vex.source.is_some(),
        (Op::Phminposuw, Encoding::XmmRm) => vex.source.is_none(),
        (op, Encoding::XmmRm) if neon_abs(op).is_some() => vex.source.is_none(),
        (op, Encoding::XmmRm) if neon_widening(op).is_some() => {
            vex.source.is_none()
                && insn.rm_size == vex.length >> neon_widening(op).expect("widening").1.len()
        }
        (Op::Pshufb, Encoding::XmmRm) => vex.source.is_some(),
        (Op::Vpermd | Op::Vpermps, Encoding::XmmRm) => vex.length == 32 && vex.source.is_some(),
        (op @ (Op::Vpsllv | Op::Vpsrlv | Op::Vpsravd), Encoding::XmmRm) => {
            vex.source.is_some() && (op != Op::Vpsravd || !vex.wide)
        }
        (op, Encoding::XmmRm) => vex.source.is_some() && neon_operation(op).is_some(),
        _ => false,
    }
}

/// Whether the DBT runs an instruction at all. It dispatches guest services only
/// through registered imports, so a raw SYSCALL is refused.
pub fn is_translatable(insn: &Insn) -> bool {
    insn.op != Op::Syscall
}

/// Whether the host can execute the AArch64 CRC32C instructions used by the
/// SSE4.2 lowering. Detection is runtime state rather than a target feature so
/// translated code remains portable to ARM64 hosts without the extension.
fn crc32_native_available() -> bool {
    #[cfg(target_arch = "aarch64")]
    {
        std::arch::is_aarch64_feature_detected!("crc")
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        false
    }
}

/// Whether the host has the ARMv8.1 LSE atomics used by locked memory forms.
fn lse_native_available() -> bool {
    #[cfg(target_arch = "aarch64")]
    {
        std::arch::is_aarch64_feature_detected!("lse")
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        false
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FpKind {
    Add,
    Sub,
    Mul,
    Div,
    Sqrt,
    Min,
    Max,
    CompareMask,
    CompareFlags,
    Convert,
    FromInteger,
    AddSub,
    HAdd,
    HSub,
    Fused(FusedShape),
}

#[derive(Clone, Copy)]
struct FpForm {
    kind: FpKind,
    scalar: bool,
    double: bool,
    source_bytes: u8,
}

/// Legacy SSE/SSE2 and register-only 128-bit nonalternating FMA3 forms
/// with a guarded native IEEE floating-point path.
fn fp_form(insn: &Insn) -> Option<FpForm> {
    if insn.lock || insn.rm.is_none() {
        return None;
    }
    if let Some(vex) = insn.vex {
        if let Some(shape) = fused_shape(insn.op) {
            let bounded_packed =
                !shape.scalar && (insn.memory().is_none() || insn.rm_size == vex.length);
            let bounded_scalar = shape.scalar && vex.length == 16 && !shape.alternate;
            if vex.source.is_none() || !(bounded_packed || bounded_scalar) {
                return None;
            }
            let source_bytes = if shape.scalar {
                if vex.wide { 8 } else { 4 }
            } else {
                vex.length
            };
            return Some(FpForm {
                kind: FpKind::Fused(shape),
                scalar: shape.scalar,
                double: vex.wide,
                source_bytes,
            });
        }
        use FpKind::*;
        let scalar = matches!(
            insn.op,
            Op::Addss
                | Op::Addsd
                | Op::Subss
                | Op::Subsd
                | Op::Mulss
                | Op::Mulsd
                | Op::Divss
                | Op::Divsd
                | Op::Sqrtss
                | Op::Sqrtsd
                | Op::Minss
                | Op::Minsd
                | Op::Maxss
                | Op::Maxsd
                | Op::Cmpss
                | Op::Cmpsd
                | Op::Comiss
                | Op::Comisd
                | Op::Ucomiss
                | Op::Ucomisd
        );
        let (kind, binary) = match insn.op {
            Op::Addps | Op::Addpd | Op::Addss | Op::Addsd => (Add, true),
            Op::Subps | Op::Subpd | Op::Subss | Op::Subsd => (Sub, true),
            Op::Mulps | Op::Mulpd | Op::Mulss | Op::Mulsd => (Mul, true),
            Op::Divps | Op::Divpd | Op::Divss | Op::Divsd => (Div, true),
            Op::Sqrtps | Op::Sqrtpd | Op::Sqrtss | Op::Sqrtsd => (Sqrt, false),
            Op::Minps | Op::Minpd | Op::Minss | Op::Minsd => (Min, true),
            Op::Maxps | Op::Maxpd | Op::Maxss | Op::Maxsd => (Max, true),
            Op::Cmpps | Op::Cmppd | Op::Cmpss | Op::Cmpsd => (CompareMask, true),
            Op::Comiss | Op::Comisd | Op::Ucomiss | Op::Ucomisd => (CompareFlags, false),
            Op::Addsubps | Op::Addsubpd => (AddSub, true),
            Op::Haddps | Op::Haddpd => (HAdd, true),
            Op::Hsubps | Op::Hsubpd => (HSub, true),
            _ => return None,
        };
        let scalar_double = matches!(
            insn.op,
            Op::Addsd
                | Op::Subsd
                | Op::Mulsd
                | Op::Divsd
                | Op::Sqrtsd
                | Op::Minsd
                | Op::Maxsd
                | Op::Cmpsd
                | Op::Comisd
                | Op::Ucomisd
        );
        if scalar {
            // Ordered/unordered compares have no VEX.vvvv source and write no
            // vector state; every other scalar form is three-operand.
            if vex.length != 16
                || (vex.source.is_none() && !matches!(kind, CompareFlags))
                || (insn.memory().is_some() && insn.rm_size != if scalar_double { 8 } else { 4 })
            {
                return None;
            }
        } else if binary != vex.source.is_some()
            || (insn.memory().is_some() && insn.rm_size != vex.length)
        {
            return None;
        }
        let double = matches!(
            insn.op,
            Op::Addpd
                | Op::Addsd
                | Op::Subpd
                | Op::Subsd
                | Op::Mulpd
                | Op::Mulsd
                | Op::Divpd
                | Op::Divsd
                | Op::Sqrtpd
                | Op::Sqrtsd
                | Op::Minpd
                | Op::Minsd
                | Op::Maxpd
                | Op::Maxsd
                | Op::Cmppd
                | Op::Cmpsd
                | Op::Comisd
                | Op::Ucomisd
                | Op::Addsubpd
                | Op::Haddpd
                | Op::Hsubpd
        );
        return Some(FpForm {
            kind,
            scalar,
            double,
            source_bytes: if scalar {
                if scalar_double { 8 } else { 4 }
            } else {
                vex.length
            },
        });
    }
    use FpKind::*;
    let kind = match insn.op {
        Op::Addps | Op::Addpd | Op::Addss | Op::Addsd => Add,
        Op::Subps | Op::Subpd | Op::Subss | Op::Subsd => Sub,
        Op::Mulps | Op::Mulpd | Op::Mulss | Op::Mulsd => Mul,
        Op::Divps | Op::Divpd | Op::Divss | Op::Divsd => Div,
        Op::Sqrtps | Op::Sqrtpd | Op::Sqrtss | Op::Sqrtsd => Sqrt,
        Op::Minps | Op::Minpd | Op::Minss | Op::Minsd => Min,
        Op::Maxps | Op::Maxpd | Op::Maxss | Op::Maxsd => Max,
        Op::Cmpps | Op::Cmppd | Op::Cmpss | Op::Cmpsd => CompareMask,
        Op::Comiss | Op::Comisd | Op::Ucomiss | Op::Ucomisd => CompareFlags,
        Op::Cvtss2sd | Op::Cvtsd2ss | Op::Cvtps2pd | Op::Cvtpd2ps => Convert,
        Op::Cvtsi2ss | Op::Cvtsi2sd | Op::Cvtdq2ps | Op::Cvtdq2pd => FromInteger,
        _ => return None,
    };
    let scalar = insn.rm_size < 16 && !matches!(insn.op, Op::Cvtps2pd | Op::Cvtdq2pd);
    let double = matches!(
        insn.op,
        Op::Addpd
            | Op::Addsd
            | Op::Subpd
            | Op::Subsd
            | Op::Mulpd
            | Op::Mulsd
            | Op::Divpd
            | Op::Divsd
            | Op::Sqrtpd
            | Op::Sqrtsd
            | Op::Minpd
            | Op::Minsd
            | Op::Maxpd
            | Op::Maxsd
            | Op::Cmppd
            | Op::Cmpsd
            | Op::Comisd
            | Op::Ucomisd
            | Op::Cvtss2sd
            | Op::Cvtps2pd
            | Op::Cvtsi2sd
            | Op::Cvtdq2pd
    );
    Some(FpForm {
        kind,
        scalar,
        double,
        source_bytes: insn.rm_size,
    })
}

/// A native-eligible instruction that can still need the interpreter at run time.
/// Its fallback is counted by the same shared-semantics helper as before.
/// Whether the VEX dot-product forms can use the guarded host fast path.
/// They are xmm-width only, take an immediate lane selector and need the
/// exact 16-byte memory width.
fn dp_native(insn: &Insn) -> bool {
    let Some(vex) = insn.vex else {
        return false;
    };
    if vex.source.is_none() || insn.encoding != Encoding::XmmRmImm || insn.rm.is_none() || insn.lock
    {
        return false;
    }
    // VDPPD is xmm-only in the architecture; VDPPS also has a 256-bit form
    // that evaluates the same immediate independently in each 128-bit half.
    if insn.op == Op::Dppd && vex.length != 16 {
        return false;
    }
    if insn.op == Op::Dpps && !matches!(vex.length, 16 | 32) {
        return false;
    }
    matches!(insn.op, Op::Dpps | Op::Dppd)
        && (insn.memory().is_none() || insn.rm_size == vex.length)
}

/// Whether a VEX conversion form can use the guarded host conversion fast
/// path. Every width-changing or scalar-memory form must match its exact
/// operand width so the shared semantics and the translation fault at the
/// same point.
fn cvt_native(insn: &Insn) -> bool {
    let Some(vex) = insn.vex else {
        return false;
    };
    if insn.lock || insn.rm.is_none() {
        return false;
    }
    let packed_width = |narrow_source: bool, same: bool| {
        if vex.source.is_some() || insn.encoding != Encoding::XmmRm {
            return false;
        }
        let want = if same {
            vex.length
        } else if narrow_source {
            vex.length / 2
        } else {
            vex.length
        };
        insn.memory().is_none() || insn.rm_size == want
    };
    match insn.op {
        Op::Cvtps2pd | Op::Cvtdq2pd => packed_width(true, false),
        Op::Cvtdq2ps | Op::Cvtps2dq | Op::Cvttps2dq => packed_width(false, true),
        Op::Cvtpd2ps | Op::Cvtpd2dq | Op::Cvttpd2dq => packed_width(false, true),
        Op::Cvtss2sd | Op::Cvtsd2ss => {
            insn.encoding == Encoding::XmmRm
                && vex.length == 16
                && vex.source.is_some()
                && (insn.memory().is_none()
                    || insn.rm_size == if insn.op == Op::Cvtss2sd { 4 } else { 8 })
        }
        Op::Cvtsi2ss | Op::Cvtsi2sd => {
            insn.encoding == Encoding::XmmGpr
                && vex.length == 16
                && vex.source.is_some()
                && (insn.memory().is_none() || insn.rm_size == insn.size)
        }
        Op::Cvtss2si | Op::Cvtsd2si | Op::Cvttss2si | Op::Cvttsd2si => {
            insn.encoding == Encoding::RegXmm
                && vex.length == 16
                && (insn.memory().is_none()
                    || insn.rm_size
                        == if matches!(insn.op, Op::Cvtss2si | Op::Cvttss2si) {
                            4
                        } else {
                            8
                        })
        }
        _ => false,
    }
}

/// Whether the VEX rounding forms can use host FRINT on the guarded fast
/// path. Packed forms are unary and full width; the scalar forms merge the
/// rounded low lane with the first source and take an exact-width memory
/// scalar.
fn round_native(insn: &Insn) -> bool {
    let Some(vex) = insn.vex else {
        return false;
    };
    if insn.lock || insn.rm.is_none() || insn.encoding != Encoding::XmmRmImm {
        return false;
    }
    let scalar = matches!(insn.op, Op::Roundss | Op::Roundsd);
    let packed = matches!(insn.op, Op::Roundps | Op::Roundpd);
    if scalar {
        vex.source.is_some()
            && vex.length == 16
            && (insn.memory().is_none()
                || insn.rm_size == if insn.op == Op::Roundsd { 8 } else { 4 })
    } else if packed {
        vex.source.is_none() && (insn.memory().is_none() || insn.rm_size == vex.length)
    } else {
        false
    }
}

pub fn is_guarded_native(insn: &Insn) -> bool {
    if locked_atomic_native(insn) {
        return true;
    }
    fp_form(insn).is_some()
        || f16c_native(insn)
        || masked_move_native(insn)
        || round_native(insn)
        || cvt_native(insn)
        || dp_native(insn)
}

/// Whether the host can execute the ARMv8.2 half-precision conversion pair.
fn f16c_native_available() -> bool {
    #[cfg(target_arch = "aarch64")]
    {
        std::arch::is_aarch64_feature_detected!("fp16")
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        false
    }
}

/// The exact decoded F16C forms lowered directly. Memory stores of VCVTPS2PH
/// perform their writeability check before publishing conversion state, and
/// memory sources of VCVTPH2PS are ordinary checked reads.
fn f16c_native(insn: &Insn) -> bool {
    if insn.lock || !f16c_native_available() {
        return false;
    }
    let Some(vex) = insn.vex else {
        return false;
    };
    match (insn.op, insn.encoding) {
        (Op::Vcvtph2ps, Encoding::XmmRm) => vex.source.is_none() && insn.rm_size == vex.length / 2,
        (Op::Vcvtps2ph, Encoding::RmXmmImm) => {
            vex.source.is_none() && insn.rm_size == vex.length / 2
        }
        _ => false,
    }
}

/// Masked vector loads and stores whose inactive lanes suppress all memory
/// faults. Only decoded memory forms are eligible; the lowering checks each
/// sign bit and calls the same checked memory helper only for active lanes.
fn masked_move_native(insn: &Insn) -> bool {
    if insn.lock || !matches!(insn.rm, Some(RmOperand::Mem(_))) {
        return false;
    }
    let Some(vex) = insn.vex else {
        return false;
    };
    if vex.source.is_none() || insn.rm_size != vex.length {
        return false;
    }
    matches!(
        (insn.op, insn.encoding),
        (
            Op::Pmaskmov | Op::Maskmovps | Op::Maskmovpd,
            Encoding::XmmRm | Encoding::RmXmm
        )
    )
}

/// AVX2 gather forms with independent destination, mask and index registers.
/// Aliased forms are deliberately left to shared semantics: their partial
/// write ordering is degenerate and the interpreter already defines it. The
/// native lane loop below still preserves exact partial state across a fault.
fn gather_native(insn: &Insn) -> bool {
    if insn.lock {
        return false;
    }
    let Some(vex) = insn.vex else {
        return false;
    };
    let Some(RmOperand::Mem(operand)) = insn.rm else {
        return false;
    };
    let Some(mask) = vex.source else {
        return false;
    };
    let Some((indices, _)) = operand.index else {
        return false;
    };
    if !operand.vsib || insn.encoding != Encoding::XmmRm {
        return false;
    }
    if insn.reg.index == mask || insn.reg.index == indices || mask == indices {
        return false;
    }
    let bits = if vex.wide { 64 } else { 32 };
    let index_bits = if matches!(
        insn.op,
        Op::Gatherdd | Op::Gatherdq | Op::Gatherdps | Op::Gatherdpd
    ) {
        32
    } else {
        64
    };
    let lanes = u32::from(vex.length) * 8 / bits.max(index_bits);
    matches!(
        insn.op,
        Op::Gatherdd
            | Op::Gatherdq
            | Op::Gatherqd
            | Op::Gatherqq
            | Op::Gatherdps
            | Op::Gatherqps
            | Op::Gatherdpd
            | Op::Gatherqpd
    ) && u32::from(insn.rm_size) == bits / 8
        && lanes != 0
}

/// The crypto subset accepts only the decoded legacy and 128-bit VEX forms.
/// Arm AES and 64-bit polynomial multiplication have runtime feature checks.
fn crypto_native(insn: &Insn) -> bool {
    if insn.lock || insn.rm_size != 16 || insn.vex.is_some_and(|vex| vex.length != 16) {
        return false;
    }
    #[cfg(target_arch = "aarch64")]
    {
        match (insn.op, insn.encoding) {
            (
                Op::Aesenc | Op::Aesenclast | Op::Aesdec | Op::Aesdeclast | Op::Aesimc,
                Encoding::XmmRm,
            )
            | (Op::Aeskeygenassist, Encoding::XmmRmImm) => {
                std::arch::is_aarch64_feature_detected!("aes")
            }
            (Op::Pclmulqdq, Encoding::XmmRmImm) => {
                std::arch::is_aarch64_feature_detected!("pmull")
            }
            _ => false,
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        false
    }
}

/// Bit-only permutations, broadcasts and lane moves that have exact NEON
/// data movement implementations. VEX integer arithmetic is handled by the
/// existing lane rules; these are independent decoded instruction forms.
fn shuffle_native(insn: &Insn) -> bool {
    if insn.lock {
        return false;
    }
    match insn.op {
        Op::Vzeroupper | Op::Vzeroall => insn.vex.is_some(),
        Op::Vpermilps | Op::Vpermilpd => insn.vex.is_some() && insn.encoding == Encoding::XmmRmImm,
        Op::Vextractf128 | Op::Vextracti128 => {
            insn.vex.is_some_and(|vex| vex.length == 32)
                && insn.encoding == Encoding::RmXmmImm
                && insn.rm_size == 16
        }
        Op::Vinsertf128
        | Op::Vinserti128
        | Op::Vperm2f128
        | Op::Vperm2i128
        | Op::Vpermq
        | Op::Vpermpd => insn.vex.is_some_and(|vex| vex.length == 32),
        Op::Vbroadcastss
        | Op::Vbroadcastsd
        | Op::Vbroadcastf128
        | Op::Vbroadcasti128
        | Op::Vpbroadcastb
        | Op::Vpbroadcastw
        | Op::Vpbroadcastd
        | Op::Vpbroadcastq
        | Op::Vpblendd => insn.vex.is_some() && insn.rm.is_some(),
        Op::Movddup
        | Op::Movsldup
        | Op::Movshdup
        | Op::Pshufd
        | Op::Pshuflw
        | Op::Pshufhw
        | Op::Shufps
        | Op::Shufpd
        | Op::Pblendw
        | Op::Blendps
        | Op::Blendpd
        | Op::Insertps
        | Op::Palignr => {
            insn.rm.is_some() && matches!(insn.encoding, Encoding::XmmRm | Encoding::XmmRmImm)
        }
        _ => false,
    }
}

/// Map the bytes of a 128-bit result to lane selections in a table of one or
/// two vector registers. TBL returns zero for out-of-range indices.
fn table_indices(width: u8, select: impl Fn(u8) -> Option<u8>) -> [u8; 16] {
    std::array::from_fn(|byte| {
        let byte = byte as u8;
        select(byte / width).map_or(0xff, |lane| lane * width + byte % width)
    })
}

/// Immediate lane selections within one 128-bit half. The table is either
/// one source, or the first source followed by the second source.
fn shuffle_indices(insn: &Insn, half: u8) -> ([u8; 16], bool) {
    let imm = insn.imm as u8;
    let (width, pair) = match insn.op {
        Op::Movddup | Op::Shufpd | Op::Blendpd | Op::Vpermilpd => {
            (8, matches!(insn.op, Op::Shufpd | Op::Blendpd))
        }
        Op::Pshufhw | Op::Pshuflw | Op::Pblendw => (2, insn.op == Op::Pblendw),
        Op::Palignr => (1, true),
        Op::Shufps | Op::Blendps | Op::Vpblendd | Op::Insertps => (4, true),
        _ => (4, false),
    };
    let indices = table_indices(width, |lane| {
        Some(match insn.op {
            Op::Movddup => 0,
            Op::Movsldup => lane & !1,
            Op::Movshdup => lane | 1,
            Op::Pshufd | Op::Vpermilps => (imm >> (2 * lane)) & 3,
            Op::Pshuflw if lane < 4 => (imm >> (2 * lane)) & 3,
            Op::Pshufhw if lane >= 4 => 4 + ((imm >> (2 * (lane - 4))) & 3),
            Op::Pshuflw | Op::Pshufhw => lane,
            Op::Shufps => ((imm >> (2 * lane)) & 3) + if lane >= 2 { 4 } else { 0 },
            Op::Shufpd => ((imm >> (2 * half + lane)) & 1) + 2 * lane,
            Op::Vpermilpd => (imm >> (2 * half + lane)) & 1,
            Op::Pblendw | Op::Blendps | Op::Blendpd | Op::Vpblendd => {
                let count = 16 / width;
                let bit = if insn.op == Op::Pblendw {
                    lane
                } else {
                    half * count + lane
                };
                lane + if (imm >> bit) & 1 != 0 { count } else { 0 }
            }
            Op::Insertps => {
                if imm & (1 << lane) != 0 {
                    return None;
                }
                if lane == (imm >> 4) & 3 {
                    4 + if insn.memory().is_some() { 0 } else { imm >> 6 }
                } else {
                    lane
                }
            }
            Op::Palignr => {
                let position = u16::from(imm) + u16::from(lane);
                match position {
                    0..=15 => position as u8 + 16,
                    16..=31 => position as u8 - 16,
                    _ => return None,
                }
            }
            _ => unreachable!("not a lane-local permutation"),
        })
    });
    (indices, pair)
}

/// Locked memory forms with a direct LSE fast path. Unsupported alignments,
/// sparse backing and permission or mapping failures still use the shared
/// semantics through the runtime guard in the lowering.
fn locked_atomic_native(insn: &Insn) -> bool {
    if !lse_native_available()
        || !matches!(insn.size, 1 | 2 | 4 | 8)
        || !matches!(insn.rm, Some(RmOperand::Mem(_)))
    {
        return false;
    }
    match insn.op {
        Op::Xadd | Op::Cmpxchg => insn.lock && insn.encoding == Encoding::RmReg,
        Op::Xchg => insn.encoding == Encoding::RmReg,
        Op::Add | Op::Adc | Op::Sub | Op::Sbb | Op::Or | Op::And | Op::Xor => {
            insn.lock && matches!(insn.encoding, Encoding::RmReg | Encoding::RmImm)
        }
        Op::Inc | Op::Dec | Op::Not => insn.lock && insn.encoding == Encoding::Rm,
        Op::Bts | Op::Btr | Op::Btc => insn.lock && insn.encoding == Encoding::RmImm,
        _ => false,
    }
}

/// Whether an instruction is eligible for ARM64 lowering. Guarded forms may
/// call the shared semantics at run time, counted in
/// [`DbtMetrics::interpreter_fallbacks`].
pub fn is_native(insn: &Insn) -> bool {
    if is_guarded_native(insn)
        || crypto_native(insn)
        || shuffle_native(insn)
        || f16c_native(insn)
        || gather_native(insn)
    {
        return true;
    }
    // Locked read-modify-writes stay on the shared semantics, the one place
    // atomicity has to be provided once guest threads run concurrently. So do
    // VEX-encoded forms other than the vector forms `vex_vector_native` accepts
    // and the scalar BMI2 operations lowered below; their operation may be one
    // that is otherwise lowered.
    if !insn.lock && vex_vector_native(insn) {
        return true;
    }
    if locked_atomic_native(insn) {
        return true;
    }
    if insn.lock
        || (insn.vex.is_some()
            && !matches!(
                insn.op,
                Op::Bextr
                    | Op::Bzhi
                    | Op::Blsi
                    | Op::Blsmsk
                    | Op::Blsr
                    | Op::Andn
                    | Op::Shlx
                    | Op::Shrx
                    | Op::Sarx
                    | Op::Rorx
                    | Op::Mulx
                    | Op::Pdep
                    | Op::Pext
            ))
    {
        return false;
    }
    let wide = matches!(insn.size, 1 | 2 | 4 | 8);
    // The bit scans work on any register or memory source, and the bit test
    // needs the index in a register.
    let scanned = matches!(insn.size, 2 | 4 | 8);
    match insn.op {
        Op::Add | Op::Sub | Op::Cmp | Op::And | Op::Or | Op::Xor | Op::Test => wide,
        // Register and immediate forms only; a memory destination would have
        // to restore the guest carry again after the store helper call.
        Op::Adc | Op::Sbb => wide && insn.memory().is_none(),
        Op::Inc | Op::Dec | Op::Neg | Op::Not => wide,
        Op::Mul | Op::Imul | Op::Imul2 => wide,
        // The 64-bit form needs a 128-bit dividend and remains shared until
        // a widening divider is implemented.
        Op::Div | Op::Idiv => matches!(insn.size, 1 | 2 | 4 | 8),
        Op::Shl | Op::Shr | Op::Sar | Op::Rol | Op::Ror | Op::Rcl | Op::Rcr => wide,
        Op::Shld | Op::Shrd => matches!(insn.size, 2 | 4 | 8),
        Op::Cmov => wide,
        // Only register destinations are native. Memory destinations, even
        // without LOCK, participate in the shared-memory design rather than a
        // local register lowering.
        Op::Cmpxchg => {
            matches!(insn.size, 1 | 2 | 4 | 8) && matches!(insn.rm, Some(RmOperand::Reg(_)))
        }
        Op::Crc32 => {
            crc32_native_available()
                && insn.encoding == Encoding::RegRm
                && matches!(insn.size, 2 | 4 | 8)
                && matches!(insn.rm_size, 1 | 2 | 4 | 8)
        }
        Op::Bsf | Op::Bsr | Op::Tzcnt | Op::Lzcnt | Op::Popcnt => scanned,
        // Only the `0F A3` form has the bit index in a register. The `0F BA`
        // group form takes an immediate index and may write memory, so it
        // stays on the shared semantics.
        Op::Bt => scanned && insn.encoding == Encoding::RmReg,
        Op::Blsi | Op::Blsmsk | Op::Blsr => {
            wide && insn.vex.is_some() && insn.encoding == Encoding::VvvvRm
        }
        Op::Bextr | Op::Bzhi => {
            wide && insn.vex.is_some() && insn.encoding == Encoding::RegVvvvRm
        }
        Op::Andn => wide && insn.vex.is_some() && insn.encoding == Encoding::RegVvvvRm,
        Op::Shlx | Op::Shrx | Op::Sarx => {
            wide && insn.vex.is_some() && insn.encoding == Encoding::RegVvvvRm
        }
        Op::Rorx => wide && insn.vex.is_some() && insn.encoding == Encoding::RegRmImm,
        Op::Mulx => wide && insn.vex.is_some() && insn.encoding == Encoding::RegVvvvRm,
        Op::Pdep | Op::Pext => {
            wide && insn.vex.is_some() && insn.encoding == Encoding::RegVvvvRm
        }
        Op::Pop => insn.encoding == Encoding::OpReg,
        Op::Mov
        | Op::Movbe
        | Op::Movzx
        | Op::Movsx
        | Op::Movsxd
        | Op::Lea
        | Op::Bswap
        | Op::Setcc
        | Op::Push
        | Op::Call
        | Op::Jmp
        | Op::Jcc
        | Op::Ret
        | Op::Nop
        // PREFETCHh is an architecturally invisible hint. The DBT consumes its
        // decoded address bytes and emits nothing, just like the interpreter.
        | Op::Prefetchnta
        | Op::Prefetcht0
        | Op::Prefetcht1
        | Op::Prefetcht2
        | Op::Lfence
        | Op::Mfence
        | Op::Sfence
        | Op::Hlt => true,
        Op::Movaps
        | Op::Movups
        | Op::Movdqa
        | Op::Movdqu
        | Op::Movntdq
        | Op::Movntdqa
        | Op::Movntps
        | Op::Ptest
        | Op::Pblendvb
        | Op::Blendvps
        | Op::Blendvpd
        | Op::Movd
        | Op::Movq
        | Op::Movss
        | Op::Movsd
        | Op::Movlps
        | Op::Movhps => true,
        op if insn.encoding == Encoding::XmmRm => {
            neon_operation(op).is_some() || neon_widening(op).is_some()
        }
        Op::Psllw
        | Op::Pslld
        | Op::Psllq
        | Op::Psrlw
        | Op::Psrld
        | Op::Psrlq
        | Op::Psraw
        | Op::Psrad => insn.encoding == Encoding::RmImmXmm,
        _ => false,
    }
}

/// NEON base word for a packed operation with identical lane semantics, and
/// whether its sources are swapped (BIC is `Vn & !Vm`, PANDN is `!dst & src`).
/// Lane-wise operations use the table generated from the x86 registry; the
/// unpack forms below remain handwritten until the registry models lane
/// permutation as its own rule family.
#[rustfmt::skip]
fn neon_operation(op: Op) -> Option<(u32, bool)> {
    if let Some(rule) = lane_binary_rule(op) {
        return rule.neon;
    }
    Some(match op {
        Op::Punpcklbw => (0x4e00_3800, false), // zip1.16b
        Op::Punpcklwd => (0x4e40_3800, false), // zip1.8h
        Op::Punpckldq => (0x4e80_3800, false), // zip1.4s
        Op::Punpcklqdq => (0x4ec0_3800, false), // zip1.2d
        Op::Punpckhbw => (0x4e00_7800, false), // zip2.16b
        Op::Punpckhwd => (0x4e40_7800, false), // zip2.8h
        Op::Punpckhdq => (0x4e80_7800, false), // zip2.4s
        Op::Punpckhqdq => (0x4ec0_7800, false), // zip2.2d
        _ => return None,
    })
}

/// Whether a PMOVSX or PMOVZX extends the sign, and the lane widths to pass
/// through, each doubling by one SXTL or UXTL.
fn neon_widening(op: Op) -> Option<(bool, &'static [u32])> {
    Some(match op {
        Op::Pmovsxbw => (true, &[8]),
        Op::Pmovsxbd => (true, &[8, 16]),
        Op::Pmovsxbq => (true, &[8, 16, 32]),
        Op::Pmovsxwd => (true, &[16]),
        Op::Pmovsxwq => (true, &[16, 32]),
        Op::Pmovsxdq => (true, &[32]),
        Op::Pmovzxbw => (false, &[8]),
        Op::Pmovzxbd => (false, &[8, 16]),
        Op::Pmovzxbq => (false, &[8, 16, 32]),
        Op::Pmovzxwd => (false, &[16]),
        Op::Pmovzxwq => (false, &[16, 32]),
        Op::Pmovzxdq => (false, &[32]),
        _ => return None,
    })
}

/// Scalar lane insert/extract forms whose ModRM width is not a whole vector.
fn scalar_lane_native_op(op: Op) -> bool {
    matches!(
        op,
        Op::Pinsrb | Op::Pinsrw | Op::Pinsrd | Op::Pextrb | Op::Pextrw | Op::Pextrd | Op::Extractps
    )
}

/// NEON absolute-value opcode for byte, word or doubleword lanes.
fn neon_abs(op: Op) -> Option<u32> {
    Some(match op {
        Op::Pabsb => 0x4e20_b820,
        Op::Pabsw => 0x4e60_b820,
        Op::Pabsd => 0x4ea0_b820,
        _ => return None,
    })
}

/// The flags a condition code tests (Intel SDM Vol. 1, Appendix B, "EFLAGS
/// Condition Codes"). The low bit only negates the test. This matches the
/// loads in [`Emitter::load_condition`].
fn condition_flags(code: u8) -> u8 {
    match (code >> 1) & 7 {
        0 => OF_BIT,
        1 => CF_BIT,
        2 => ZF_BIT,
        3 => CF_BIT | ZF_BIT,
        4 => SF_BIT,
        5 => PF_BIT,
        6 => SF_BIT | OF_BIT,
        _ => ZF_BIT | SF_BIT | OF_BIT,
    }
}

/// The flags an instruction reads. A conditional instruction reads only the
/// flags of its condition; the table value is the union over all conditions.
fn flags_read(insn: &Insn) -> u8 {
    match insn.op {
        Op::Setcc | Op::Cmov | Op::Jcc => condition_flags(insn.condition),
        op => op.flags_read(),
    }
}

/// Whether the block can stop at or inside this instruction, so that every
/// flag must hold its architectural value before it runs. VEX forms run on the
/// shared semantics, which can report an illegal instruction for them.
fn may_leave_block(insn: &Insn) -> bool {
    insn.op.is_terminator()
        || insn.memory().is_some()
        || matches!(
            insn.op,
            Op::Push | Op::Pop | Op::Leave | Op::Pushfq | Op::Popfq
        )
        || insn.op.can_fault()
        || insn.vex.is_some()
}

/// For each instruction, the flags it produces that can be observed: a later
/// instruction reads them, or the block may stop before a later instruction
/// writes them. The others need not be stored. Every flag is live at an
/// ordinary block exit, fault or budget stop. The separate guarded conditional
/// link path can discard a complete CMP writeback only when the successor's
/// first instruction overwrites all of its flags before they can be observed.
fn flags_live_after(insns: &[Insn]) -> Vec<u8> {
    let mut live = ALL_FLAGS;
    let mut after = vec![ALL_FLAGS; insns.len()];
    for (index, insn) in insns.iter().enumerate().rev() {
        after[index] = live;
        live = if may_leave_block(insn) {
            ALL_FLAGS
        } else {
            (live & !insn.op.flags_written()) | flags_read(insn)
        };
    }
    after
}

/// An immediately preceding, non-faulting native ALU instruction may leave
/// NZCV in the exact state needed by a Jcc. The ordinary path materializes
/// every architectural flag. The separate deferred CMP path uses the same
/// predicate and preserves its operands for any required writeback.
/// The emitted flag stores, register writes, and immediate target loads do
/// not change NZCV. Intel SDM Vol. 1 Appendix B and Arm A64 condition codes
/// define the individual and compound predicates below.
fn native_branch_condition(previous: &Insn, live: u8, code: u8) -> Option<Condition> {
    // Narrow (8/16-bit) forms compute their x86 flags into the guest flag
    // bytes with width-exact fixups: the host NZCV left behind by their
    // zero-extended 32-bit arithmetic are not width-correct (a byte sum of
    // 0x100 is nonzero in 32 bits, yet x86 ZF is set, and host C never
    // carries out of bit 31 while x86 CF is the borrow/carry of bit 7/15).
    // Only 32/64-bit producers keep host flags in the exact x86 shape.
    if live != ALL_FLAGS
        || !matches!(previous.size, 4 | 8)
        || !is_native(previous)
        || may_leave_block(previous)
        || !matches!(
            previous.op,
            Op::Add
                | Op::Adc
                | Op::Sub
                | Op::Sbb
                | Op::Cmp
                | Op::Inc
                | Op::Dec
                | Op::And
                | Op::Or
                | Op::Xor
                | Op::Test
        )
    {
        return None;
    }
    let logical = matches!(previous.op, Op::And | Op::Or | Op::Xor | Op::Test);
    let subtract = matches!(previous.op, Op::Sub | Op::Sbb | Op::Cmp);
    let add = matches!(previous.op, Op::Add | Op::Adc);
    // ARM arithmetic C is a carry for addition and no-borrow for subtraction.
    // INC/DEC preserve x86 CF even though the host arithmetic changes C.
    // For logical ops store_flags emits TST when Z/S are live, setting C=V=0.
    use Condition::*;
    match code {
        0 => Some(Vs),
        1 => Some(Vc),
        2 if add || logical => Some(Cs),
        3 if add || logical => Some(Cc),
        2 if subtract => Some(Cc),
        3 if subtract => Some(Cs),
        4 => Some(Eq),
        5 => Some(Ne),
        6 if subtract => Some(Ls),
        7 if subtract => Some(Hi),
        6 if logical => Some(Eq),
        7 if logical => Some(Ne),
        8 => Some(Mi),
        9 => Some(Pl),
        12 => Some(Lt),
        13 => Some(Ge),
        14 => Some(Le),
        15 => Some(Gt),
        // Parity has no NZCV counterpart. CF||ZF after addition, or any
        // carry-dependent condition after INC/DEC, still needs guest flags.
        _ => None,
    }
}

/// The first instruction of a verified full block must overwrite all six
/// arithmetic flags before reading any of them or calling a helper. This
/// allowlist includes only the unconditional non-faulting native ALU forms.
fn overwrites_flags_on_entry(insn: &Insn) -> bool {
    matches!(insn.op, Op::Add | Op::Sub | Op::Cmp)
        && is_native(insn)
        && !may_leave_block(insn)
        && insn.op.flags_written() == ALL_FLAGS
        && flags_read(insn) == 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DeferredCompare {
    wide: bool,
}

/// Pick a terminal CMP/Jcc with an equivalent host predicate and at least one
/// promising static successor. This lookahead is advisory: inaccessible or
/// undecodable bytes simply disable the optimization. Only the metadata of a
/// dispatcher-verified current target can authorize omitting the writeback.
fn plan_deferred_compare(
    insns: &[Insn],
    memory: &GuestMemory,
    next: u64,
) -> Option<DeferredCompare> {
    let [.., compare, branch] = insns else {
        return None;
    };
    if compare.op != Op::Cmp
        || branch.op != Op::Jcc
        || branch.encoding != Encoding::Rel
        || !is_native(branch)
        || native_branch_condition(compare, ALL_FLAGS, branch.condition).is_none()
    {
        return None;
    }
    let (successors, count) = static_successors(insns, next);
    let promising = successors[..count].iter().any(|&rip| {
        decode(rip, |address| memory.fetch_instruction_byte(address))
            .is_ok_and(|first| overwrites_flags_on_entry(&first))
    });
    promising.then_some(DeferredCompare {
        wide: compare.size == 8,
    })
}

/// Register-only ALU forms that always write a canonical 64-bit value
/// to X11 (32-bit operations zero the upper half). Their lowering uses only
/// X9 and X10 for source loads and never calls a helper or clobbers X11
/// after computing the result. Keep this allowlist narrow: partial writes,
/// conditional writes, memory, and every other lowering are spill boundaries.
fn register_alu_destination(insn: &Insn) -> Option<RegOperand> {
    if !matches!(
        insn.op,
        Op::Add | Op::Sub | Op::And | Op::Or | Op::Xor | Op::Adc | Op::Sbb | Op::Inc | Op::Dec
    ) || !matches!(insn.size, 4 | 8)
        || !is_native(insn)
        || may_leave_block(insn)
    {
        return None;
    }
    match insn.encoding {
        Encoding::RegRm | Encoding::AccImm => Some(insn.reg),
        Encoding::RmReg | Encoding::RmImm | Encoding::Rm => match insn.rm {
            Some(RmOperand::Reg(reg)) => Some(reg),
            _ => None,
        },
        _ => None,
    }
}

/// The caller-saved registers unused by the eligible register-only ALU and
/// flag lowering. X18 is platform-reserved. The run cannot call a helper,
/// change RIP or use any of these registers as unrelated scratch.
const GPR_CACHE_HOSTS: [u8; 12] = [X15, X16, X17, X4, X5, X6, X7, X8, X0, X1, X2, X3];

struct GprRun {
    /// Fixed host assignment by full guest register index, for this run.
    hosts: [Option<u8>; 16],
    /// Values present in their host register, including read-only operands.
    resident: u16,
    /// Values that must materialize at the end of the run.
    dirty: u16,
    /// Registers read but never written in the run; load them once lazily.
    read_only: u16,
    /// Exclusive instruction index after which the mapping must be flushed.
    end: usize,
}

/// The explicit register source of an admitted ALU instruction.
fn register_alu_source(insn: &Insn) -> Option<RegOperand> {
    match insn.encoding {
        Encoding::RegRm => match insn.rm {
            Some(RmOperand::Reg(reg)) => Some(reg),
            _ => None,
        },
        Encoding::RmReg => Some(insn.reg),
        _ => None,
    }
}

/// Cache operands that occur in multiple instructions of one contiguous
/// non-faulting ALU run. Repeated destinations are selected first; remaining
/// slots go to other repeated operands. The fixed block quota bounds the
/// analysis, and operands beyond the host register capacity use normal loads
/// and stores. A single-destination chain without other repeated operands
/// retains the existing, cheaper X11 forwarding path.
fn plan_gpr_run(insns: &[Insn], start: usize) -> Option<GprRun> {
    register_alu_destination(insns.get(start)?)?;
    let mut uses = [0_u8; 16];
    let mut writes = [0_u8; 16];
    let mut destinations = 0_u16;
    let mut end = start;
    for insn in &insns[start..] {
        let Some(destination) = register_alu_destination(insn) else {
            break;
        };
        let guest = usize::from(destination.index);
        uses[guest] += 1;
        writes[guest] += 1;
        destinations |= 1 << guest;
        if let Some(source) = register_alu_source(insn)
            && source.index != destination.index
        {
            uses[usize::from(source.index)] += 1;
        }
        end += 1;
    }
    if end - start < 2 {
        return None;
    }
    if destinations.count_ones() == 1 && (0..16).all(|guest| writes[guest] != 0 || uses[guest] < 2)
    {
        return None;
    }
    let mut order: [usize; 16] = std::array::from_fn(|guest| guest);
    order.sort_unstable_by_key(|&guest| (Reverse(writes[guest] >= 2), Reverse(uses[guest]), guest));
    let mut hosts = [None; 16];
    let mut read_only = 0_u16;
    for (guest, host) in order
        .into_iter()
        .filter(|&guest| uses[guest] >= 2)
        .zip(GPR_CACHE_HOSTS)
    {
        hosts[guest] = Some(host);
        if writes[guest] == 0 {
            read_only |= 1 << guest;
        }
    }
    hosts.iter().any(Option::is_some).then_some(GprRun {
        hosts,
        resident: 0,
        dirty: 0,
        read_only,
        end,
    })
}

/// Admit only the exact legacy 128-bit register-only lane-binary rules. The
/// native operation and its two explicit XMM operands can run without any
/// helper, implicit destination, flag change or YMM upper-half write.
fn xmm_cache_destination(insn: &Insn) -> Option<u8> {
    (!insn.lock
        && insn.vex.is_none()
        && insn.encoding == Encoding::XmmRm
        && insn.rm_size == 16
        && matches!(insn.rm, Some(RmOperand::Reg(_)))
        && lane_binary_rule(insn.op).is_some_and(|rule| rule.neon.is_some())
        && is_native(insn)
        && !may_leave_block(insn))
    .then_some(insn.reg.index)
}

/// All 16 guest XMM lower halves have a dedicated caller-saved NEON register
/// V16–V31 in an admitted vector run. Values are loaded on first use, and only
/// destinations that were written need a final Q store.
struct XmmRun {
    resident: u16,
    dirty: u16,
    end: usize,
}

fn plan_xmm_run(insns: &[Insn], start: usize) -> Option<XmmRun> {
    let len = insns[start..]
        .iter()
        .take_while(|insn| xmm_cache_destination(insn).is_some())
        .count();
    (len >= 2).then_some(XmmRun {
        resident: 0,
        dirty: 0,
        end: start + len,
    })
}

fn xmm_cache_host(guest: u8) -> u8 {
    16 + guest
}

/// Emits one block. X19 holds the CPU state and X20 the block context; X21 is
/// the only guest value kept across helper calls.
struct Emitter<'a> {
    asm: &'a mut Arm64Assembler,
    fault_guards: Vec<usize>,
    /// False as soon as a host address, helper pointer or decoded-instruction
    /// pointer is emitted. Only portable blocks may enter the on-disk cache.
    portable: bool,
    /// X11 contains the preceding single-destination GPR result.
    forwarded_reg: Option<RegOperand>,
    /// Retain this instruction's GPR result for the next instruction.
    deferred_reg: Option<RegOperand>,
    gpr_run: Option<GprRun>,
    xmm_run: Option<XmmRun>,
}

impl Emitter<'_> {
    fn call_helper(&mut self, helper: u64) {
        debug_assert!(
            self.forwarded_reg.is_none()
                && self.deferred_reg.is_none()
                && self.gpr_run.is_none()
                && self.xmm_run.is_none()
        );
        self.portable = false;
        self.asm.mov_reg_64(X0, X20);
        self.asm.load_imm_64(X4, helper);
        self.asm.blr(X4);
    }

    fn guard(&mut self, insn: &Insn, completed: usize) {
        emit_fault_guard(self.asm, &mut self.fault_guards, completed, insn.rip);
    }

    /// Execute through the shared semantics.
    fn call_semantics(&mut self, insn: &Insn, completed: usize) {
        self.asm.mov_reg_64(X1, X19);
        self.asm
            .load_imm_64(X2, std::ptr::from_ref(insn) as usize as u64);
        self.call_helper(execute_helper as *const () as u64);
        self.guard(insn, completed);
    }

    fn flush_gpr_run(&mut self) {
        let run = self.gpr_run.take().expect("active GPR run");
        for (guest, host) in run.hosts.into_iter().enumerate() {
            if run.dirty & (1 << guest) != 0 {
                self.asm.str_uoff_64(
                    host.expect("dirty GPR mapping"),
                    X19,
                    reg_offset(guest as u8),
                );
            }
        }
    }

    fn flush_xmm_run(&mut self) {
        let run = self.xmm_run.take().expect("active XMM run");
        for guest in 0..16u8 {
            if run.dirty & (1 << guest) != 0 {
                self.asm
                    .str_q_uoff(xmm_cache_host(guest), X19, xmm_offset(guest));
            }
        }
    }

    fn cached_xmm_operand(&mut self, guest: u8) -> u8 {
        let run = self.xmm_run.as_mut().expect("active XMM run");
        let host = xmm_cache_host(guest);
        let bit = 1 << guest;
        if run.resident & bit == 0 {
            self.asm.ldr_q_uoff(host, X19, xmm_offset(guest));
            run.resident |= bit;
        }
        host
    }

    fn lower_cached_xmm(&mut self, insn: &Insn) {
        let destination = xmm_cache_destination(insn).expect("admitted XMM instruction");
        let Some(RmOperand::Reg(source)) = insn.rm else {
            unreachable!("register-only XMM run");
        };
        let left = self.cached_xmm_operand(destination);
        let right = self.cached_xmm_operand(source.index);
        let (base, swapped) = neon_operation(insn.op).expect("exact lane rule");
        let (n, m) = if swapped {
            (right, left)
        } else {
            (left, right)
        };
        self.asm.neon3(base, left, n, m);
        self.xmm_run.as_mut().expect("active XMM run").dirty |= 1 << destination;
    }

    /// Load a register operand into `xd`, with AH/CH/DH/BH in bits 7:0. Bits
    /// above the operand width are not cleared.
    fn load_reg(&mut self, xd: u8, reg: RegOperand) {
        if let Some(run) = &mut self.gpr_run
            && let Some(host) = run.hosts[usize::from(reg.index)]
        {
            debug_assert!(!reg.high && matches!(xd, X9 | X10));
            let bit = 1 << reg.index;
            if run.resident & bit != 0 {
                self.asm.mov_reg_64(xd, host);
                return;
            }
            if run.read_only & bit != 0 {
                self.asm.ldr_uoff_64(host, X19, reg_offset(reg.index));
                self.asm.mov_reg_64(xd, host);
                run.resident |= bit;
                return;
            }
            // A writeable slot acquires its canonical host value at its
            // first write. Before then the ordinary guest load is authoritative.
        }
        if self.forwarded_reg == Some(reg) {
            debug_assert!(matches!(xd, X9 | X10));
            self.asm.mov_reg_64(xd, X11);
        } else {
            self.asm.ldr_uoff_64(xd, X19, reg_offset(reg.index));
        }
        if reg.high {
            self.asm.lsr_imm_64(xd, xd, 8);
        }
    }

    /// Store `xs` (not X13 or X14) with x86 partial-register rules.
    fn store_reg(&mut self, reg: RegOperand, size: u8, xs: u8) {
        if let Some(run) = &mut self.gpr_run
            && let Some(host) = run.hosts[usize::from(reg.index)]
        {
            debug_assert!(!reg.high && matches!(size, 4 | 8) && xs == host);
            let bit = 1 << reg.index;
            run.resident |= bit;
            run.dirty |= bit;
            return;
        }
        if self.deferred_reg == Some(reg) {
            debug_assert!(matches!(size, 4 | 8) && xs == X11);
            return;
        }
        let offset = reg_offset(reg.index);
        match size {
            8 => self.asm.str_uoff_64(xs, X19, offset),
            4 => {
                self.asm.mov_reg_32(X13, xs);
                self.asm.str_uoff_64(X13, X19, offset);
            }
            2 => {
                self.asm.uxth_32(X13, xs);
                self.asm.ldr_uoff_64(X14, X19, offset);
                self.asm.load_imm_64(X15, !0xFFFF);
                self.asm.and_reg_64(X14, X14, X15);
                self.asm.orr_reg_64(X13, X13, X14);
                self.asm.str_uoff_64(X13, X19, offset);
            }
            _ => self.asm.strb_uoff(xs, X19, offset + u32::from(reg.high)),
        }
    }

    /// Zero-extend the low `size` bytes of `xd` to the full 64-bit register.
    ///
    /// An operation narrower than the register reads only the low bytes of its
    /// source, so the bits above them must not take part in a bit scan.
    fn zero_extend(&mut self, xd: u8, size: u8) {
        match size {
            8 => {}
            4 => self.asm.mov_reg_32(xd, xd),
            2 => self.asm.uxth_32(xd, xd),
            _ => self.asm.uxtb_32(xd, xd),
        }
    }

    /// Sign-extend the low `size` bytes of `xd` to the full 64-bit register.
    fn sign_extend(&mut self, xd: u8, size: u8) {
        match size {
            8 => {}
            4 => self.asm.sxtw_64(xd, xd),
            2 => self.asm.sxth_64(xd, xd),
            _ => self.asm.sxtb_64(xd, xd),
        }
    }

    /// Effective address into X1, clobbering X9.
    fn effective_address(&mut self, operand: &MemOperand, with_segment: bool) {
        let asm = &mut *self.asm;
        match operand.base {
            Some(base) => {
                asm.ldr_uoff_64(X1, X19, reg_offset(base));
                let disp = operand.disp;
                if (1..=4095).contains(&disp) {
                    asm.add_imm_64(X1, X1, disp as u16);
                } else if (-4095..=-1).contains(&disp) {
                    asm.sub_imm_64(X1, X1, -disp as u16);
                } else if disp != 0 {
                    asm.load_imm_64(X9, disp as u64);
                    asm.add_reg_64(X1, X1, X9);
                }
            }
            None => asm.load_imm_64(X1, operand.disp as u64),
        }
        if let Some((index, scale)) = operand.index {
            asm.ldr_uoff_64(X9, X19, reg_offset(index));
            if scale > 0 {
                asm.add_reg_shifted_64(X1, X1, X9, scale);
            } else {
                asm.add_reg_64(X1, X1, X9);
            }
        }
        // A 67H address-size override truncates the computed effective
        // address to 32 bits and zero-extends it, before any segment base is
        // added (Intel SDM Vol. 1, section 3.3.7.1 and Vol. 2A, 2.2.1.6). A
        // 32-bit register write zero-extends on ARM64.
        if operand.addr32 {
            asm.mov_reg_32(X1, X1);
        }
        if with_segment && let Some(segment) = operand.segment {
            let offset = match segment {
                Segment::Fs => FS_BASE_OFFSET,
                Segment::Gs => GS_BASE_OFFSET,
            };
            asm.ldr_uoff_64(X9, X19, offset);
            asm.add_reg_64(X1, X1, X9);
        }
    }

    /// Emit the inline fast-memory probe for the access whose guest address
    /// is in X1. On a hit the data access itself is performed here and the
    /// sequence branches to the label the caller patches with
    /// [`Arm64Assembler::patch_b`]; on any miss condition it falls through to
    /// the checked helper the caller emits next. Loads place the zero-extended
    /// value in X0; stores consume it from X2. The probe validates the full
    /// tag twice around a dependency-ordered delta load, so a concurrent fill
    /// can never yield a matching tag with a torn delta, and entries are only
    /// ever installed for whole pages inside one stable allocation with the
    /// access's permission. A hit also requires the page-end boundary and the
    /// natural alignment every acquire/release piece needs, so a hit can
    /// neither fault nor cross into an unmapped byte; under-aligned
    /// accesses — which x86 permits but host ldar/stlr can fault on when they
    /// cross a cache line — miss into the checked helper. Data accesses are load-acquire/store-release, which
    /// preserves the guest-visible ordering the checked page-lock path
    /// provides; they cost no measurable time against it. X9-X12 are
    /// clobbered; X13-X17 stay untouched because the shift/rotate lowerings
    /// keep live state there across memory accesses.
    /// Returns the branch index of the hit exit.
    fn fastmem_probe(&mut self, size: u8, store: bool) -> usize {
        self.fastmem_probe_ex(size, store, 0, FastmemAccess::Scalar)
    }

    /// The probe with a vector-width access tail. `align_bits` is the base-2
    /// logarithm of the alignment an aligned form requires (4 for 16 bytes, 5
    /// for 32); a misaligned address misses so the checked helper raises the
    /// alignment fault instead. Vector loads and stores move data in 64-bit
    /// acquire/release halves: x86 defines no intra-instruction byte ordering
    /// for a vector access, and each half keeps the instruction boundary
    /// ordered exactly like the scalar probe. 256-bit accesses mirror the
    /// helper contract through [`BlockContext::vector_scratch`].
    fn fastmem_probe_ex(
        &mut self,
        size: u8,
        store: bool,
        align_bits: u8,
        access: FastmemAccess,
    ) -> usize {
        let asm = &mut *self.asm;
        asm.lsr_imm_64(X9, X1, 12);
        asm.and_lowmask_64(X9, X9, 10); // page & 1023
        if store {
            asm.orr_bit_64(X9, X9, 10); // write entries live at index + 1024
        }
        asm.ldr_uoff_64(X10, X20, BLOCK_CTX_FAST_TLB_OFFSET);
        asm.add_reg_shifted_64(X9, X10, X9, 4); // 16 bytes per entry
        asm.ldr_uoff_64(X11, X9, 0); // tag, first read
        asm.cmp_reg_lsr_64(X11, X1, 12);
        let mut misses = Vec::new();
        use crate::arm64::Condition;
        misses.push((asm.current_offset(), Condition::Ne));
        asm.b_cond(Condition::Ne, 0);
        // The delta load's address depends on the first tag value, and the
        // revalidating load's address depends on the delta, so neither can be
        // observed before what it must follow even though all three are plain
        // relaxed loads.
        // X13-X15 stay live across memory accesses in the shift/rotate
        // lowerings (the masked count in particular), so the probe works
        // entirely in X9-X12 and the result registers. The dependency-zero
        // and its destination can share a register because the address is
        // consumed by the load before the destination is written.
        asm.eor_reg_64(X12, X11, X11);
        asm.add_imm_64(X10, X9, 8);
        asm.ldr_reg_64(X12, X10, X12); // delta, address dependent on tag1
        asm.eor_reg_64(X10, X12, X12);
        asm.ldr_reg_64(X10, X9, X10); // tag revalidation, dependent on delta
        asm.cmp_reg_64(X10, X11);
        misses.push((asm.current_offset(), Condition::Ne));
        asm.b_cond(Condition::Ne, 0);
        if size > 1 {
            // The delta is only valid inside one page: the access must end
            // before the boundary.
            asm.and_lowmask_64(X10, X1, 12); // offset inside the page
            asm.cmp_imm_64(X10, 4096 - size as u16);
            misses.push((asm.current_offset(), Condition::Hi));
            asm.b_cond(Condition::Hi, 0);
            // LDAR/STLR fault on an under-aligned address (for accesses
            // crossing a cache line even where the host otherwise tolerates
            // misalignment), while x86 imposes no alignment requirement on
            // scalar or explicitly unaligned vector accesses. The probe
            // therefore hits only when every acquire/release piece is
            // naturally aligned: scalars to their width, vectors to the
            // 8-byte pieces they move in, and aligned vector forms to their
            // architectural alignment so the checked helper raises the exact
            // alignment fault instead. The alignment inside the page is the
            // absolute alignment because the page size is a multiple of
            // every width.
            let required = if align_bits != 0 {
                align_bits
            } else if access == FastmemAccess::Scalar {
                size.trailing_zeros() as u8
            } else {
                3
            };
            asm.and_lowmask_64(X9, X10, required);
            asm.cmp_reg_64(X9, XZR);
            misses.push((asm.current_offset(), Condition::Ne));
            asm.b_cond(Condition::Ne, 0);
        }
        asm.add_reg_64(X10, X1, X12);
        match access {
            FastmemAccess::Scalar => {
                if store {
                    asm.stlr_width(X2, X10, size);
                } else {
                    asm.ldar_width(X0, X10, size);
                }
            }
            FastmemAccess::VecLoad128 => {
                asm.ldar_width(X0, X10, 8);
                asm.add_imm_64(X10, X10, 8);
                asm.ldar_width(X1, X10, 8);
            }
            FastmemAccess::VecStore128 => {
                asm.stlr_width(X2, X10, 8);
                asm.add_imm_64(X10, X10, 8);
                asm.stlr_width(X3, X10, 8);
            }
            FastmemAccess::VecLoad256 => {
                for quarter in 0..4u32 {
                    asm.ldar_width(X0, X10, 8);
                    asm.str_uoff_64(X0, X20, BLOCK_CTX_VECTOR_SCRATCH_OFFSET + quarter * 8);
                    if quarter != 3 {
                        asm.add_imm_64(X10, X10, 8);
                    }
                }
            }
            FastmemAccess::VecStore256 => {
                for quarter in 0..4u32 {
                    asm.ldr_uoff_64(X0, X20, BLOCK_CTX_VECTOR_SCRATCH_OFFSET + quarter * 8);
                    asm.stlr_width(X0, X10, 8);
                    if quarter != 3 {
                        asm.add_imm_64(X10, X10, 8);
                    }
                }
            }
        }
        let done = asm.current_offset();
        asm.b(0);
        let miss = asm.current_offset();
        for (branch, cond) in misses {
            asm.patch_b_cond(branch, cond, miss as i32 - branch as i32);
        }
        done
    }

    /// Load the ModRM operand into `xd`. A register is loaded whole; a memory
    /// operand is zero-extended.
    fn load_rm(&mut self, xd: u8, insn: &Insn, completed: usize) {
        match insn.rm {
            Some(RmOperand::Reg(reg)) => self.load_reg(xd, reg),
            Some(RmOperand::Mem(operand)) => {
                self.effective_address(&operand, true);
                let probe = std::env::var_os("XENORA_FM_DISABLE").is_none()
                    && matches!(insn.rm_size, 1 | 2 | 4 | 8);
                let done = probe.then(|| self.fastmem_probe(insn.rm_size, false));
                self.call_helper(load_helper(insn.rm_size));
                let end = self.asm.current_offset();
                if let Some(done) = done {
                    self.asm.patch_b(done, end as i32 - done as i32);
                }
                self.guard(insn, completed);
                self.asm.mov_reg_64(xd, X0);
            }
            None => {}
        }
    }

    /// Store `xs` to the ModRM operand. A memory store leaves no other effect
    /// behind if it faults, so callers commit registers and flags afterwards.
    fn store_rm(&mut self, insn: &Insn, xs: u8, completed: usize) {
        match insn.rm {
            Some(RmOperand::Reg(reg)) => self.store_reg(reg, insn.rm_size, xs),
            Some(RmOperand::Mem(operand)) => {
                self.asm.mov_reg_64(X2, xs);
                self.effective_address(&operand, true);
                let probe = std::env::var_os("XENORA_FM_DISABLE").is_none()
                    && matches!(insn.rm_size, 1 | 2 | 4 | 8);
                let done = probe.then(|| self.fastmem_probe(insn.rm_size, true));
                self.call_helper(store_helper(insn.rm_size));
                let end = self.asm.current_offset();
                if let Some(done) = done {
                    self.asm.patch_b(done, end as i32 - done as i32);
                }
                self.guard(insn, completed);
            }
            None => {}
        }
    }

    /// X11 = X9 op X10, setting host NZCV only for the arithmetic operations.
    /// ADC and SBB also read the guest CF and clobber X12 and X13. Narrow
    /// forms zero-extend their operands first; X17 preserves the unmasked sum
    /// and X16 the effective narrow subtrahend for exact width-dependent CF.
    fn compute(&mut self, op: Op, size: u8) {
        self.compute_into(op, size, X11);
    }

    fn compute_into(&mut self, op: Op, size: u8, result: u8) {
        let narrow = matches!(size, 1 | 2);
        let wide = size == 8;
        if narrow {
            self.zero_extend(X9, size);
            self.zero_extend(X10, size);
        }
        let subtract = !matches!(
            op,
            Op::Add | Op::Adc | Op::Inc | Op::And | Op::Or | Op::Xor | Op::Test
        );
        if narrow && subtract {
            if op == Op::Sbb {
                self.asm.ldrb_uoff(X12, X19, CF);
                self.asm.add_reg_64(X16, X10, X12);
            } else {
                self.asm.mov_reg_64(X16, X10);
            }
        }
        let asm = &mut *self.asm;
        if matches!(op, Op::Adc | Op::Sbb) {
            // ADCS adds the host C, so C must equal the guest CF. SBCS
            // subtracts NOT C, while x86 SBB subtracts the borrow CF, so there
            // C must be its inverse. A compare sets C when it does not borrow.
            if op == Op::Sbb && narrow {
                // X12 already holds the incoming borrow.
            } else {
                asm.ldrb_uoff(X12, X19, CF);
            }
            if op == Op::Adc {
                asm.load_imm_64(X13, 1);
                asm.cmp_reg_32(X12, X13); // C = CF >= 1
            } else {
                asm.cmp_reg_32(XZR, X12); // C = 0 >= CF
            }
        }
        match (op, wide) {
            (Op::Adc, true) => asm.adcs_reg_64(result, X9, X10),
            (Op::Adc, false) => asm.adcs_reg_32(result, X9, X10),
            (Op::Sbb, true) => asm.sbcs_reg_64(result, X9, X10),
            (Op::Sbb, false) => asm.sbcs_reg_32(result, X9, X10),
            (Op::Add | Op::Inc, true) => asm.adds_reg_64(result, X9, X10),
            (Op::Add | Op::Inc, false) => asm.adds_reg_32(result, X9, X10),
            (Op::And | Op::Test, true) => asm.ands_reg_64(result, X9, X10),
            (Op::And | Op::Test, false) => asm.ands_reg_32(result, X9, X10),
            (Op::Or, true) => asm.orr_reg_64(result, X9, X10),
            (Op::Or, false) => asm.orr_reg_32(result, X9, X10),
            (Op::Xor, _) => {
                asm.eor_reg_64(result, X9, X10);
                if !wide {
                    asm.mov_reg_32(result, result);
                }
            }
            (_, true) => asm.subs_reg_64(result, X9, X10),
            (_, false) => asm.subs_reg_32(result, X9, X10),
        }
        if narrow && !matches!(op, Op::And | Op::Or | Op::Xor | Op::Test) {
            if matches!(op, Op::Add | Op::Adc | Op::Inc) {
                asm.mov_reg_64(X17, result);
            }
            if size == 1 {
                asm.uxtb_32(result, result);
            } else {
                asm.uxth_32(result, result);
            }
        }
    }

    /// Store the guest flags of `X11 = X9 op X10` after [`Self::compute`].
    /// Store the flags in `live` that `op` writes. A flag outside `live` is
    /// overwritten later in the block before anything can observe it.
    fn store_flags(&mut self, op: Op, size: u8, live: u8) {
        self.store_flags_from(op, size, live, X11);
    }

    fn store_flags_from(&mut self, op: Op, size: u8, live: u8, result: u8) {
        emit_alu_flags(self.asm, op, size, live, result);
    }

    /// W12 = 1 if the guest condition holds, else 0. Clobbers X13 and X14.
    fn load_condition(&mut self, code: u8) {
        let asm = &mut *self.asm;
        match code >> 1 {
            0 => asm.ldrb_uoff(X12, X19, OF),
            1 => asm.ldrb_uoff(X12, X19, CF),
            2 => asm.ldrb_uoff(X12, X19, ZF),
            3 => {
                asm.ldrb_uoff(X12, X19, CF);
                asm.ldrb_uoff(X13, X19, ZF);
                asm.orr_reg_32(X12, X12, X13);
            }
            4 => asm.ldrb_uoff(X12, X19, SF),
            5 => asm.ldrb_uoff(X12, X19, PF),
            other => {
                asm.ldrb_uoff(X12, X19, SF);
                asm.ldrb_uoff(X13, X19, OF);
                asm.eor_lsr_32(X12, X12, X13, 0);
                if other == 7 {
                    asm.ldrb_uoff(X13, X19, ZF);
                    asm.orr_reg_32(X12, X12, X13);
                }
            }
        }
        if code & 1 != 0 {
            asm.load_imm_64(X13, 1);
            asm.eor_lsr_32(X12, X12, X13, 0);
        }
    }

    /// Push `X2` on the guest stack, committing RSP only after the store.
    fn push(&mut self, insn: &Insn, completed: usize) {
        self.asm
            .ldr_uoff_64(X1, X19, reg_offset(Register::Rsp as u8));
        self.call_helper(push_helper as *const () as u64);
        self.guard(insn, completed);
        self.asm
            .str_uoff_64(X0, X19, reg_offset(Register::Rsp as u8));
    }

    /// Read the guest stack top into X0.
    fn read_stack(&mut self, insn: &Insn, completed: usize) {
        self.asm
            .ldr_uoff_64(X1, X19, reg_offset(Register::Rsp as u8));
        self.call_helper(load_helper(8));
        self.guard(insn, completed);
    }

    fn release_stack(&mut self, bytes: u64) {
        let offset = reg_offset(Register::Rsp as u8);
        self.asm.ldr_uoff_64(X10, X19, offset);
        self.asm.load_imm_64(X9, bytes);
        self.asm.add_reg_64(X10, X10, X9);
        self.asm.str_uoff_64(X10, X19, offset);
    }

    /// Branch target into `xd`.
    fn load_target(&mut self, xd: u8, insn: &Insn, completed: usize) {
        if insn.encoding == Encoding::Rel {
            self.asm.load_imm_64(xd, insn.imm);
        } else {
            self.load_rm(xd, insn, completed);
        }
    }

    /// Source operand of a two-operand ALU form into X10; memory sources of
    /// `reg, r/m` forms are loaded by the caller.
    fn load_source(&mut self, insn: &Insn) {
        match insn.encoding {
            Encoding::RmReg => self.load_reg(X10, insn.reg),
            _ => {
                let imm = match insn.op {
                    Op::Inc | Op::Dec => 1,
                    _ => insn.imm,
                };
                self.asm.load_imm_64(X10, imm);
            }
        }
    }

    fn alu(&mut self, insn: &Insn, completed: usize, live: u8) {
        let flags = live & insn.op.flags_written() != 0;
        let writes = !matches!(insn.op, Op::Cmp | Op::Test);
        let result = self
            .gpr_run
            .as_ref()
            .and_then(|run| {
                let destination = register_alu_destination(insn).expect("planned ALU instruction");
                run.hosts[usize::from(destination.index)]
            })
            .unwrap_or(X11);
        match insn.encoding {
            Encoding::RegRm => {
                self.load_rm(X10, insn, completed);
                self.load_reg(X9, insn.reg);
                self.compute_into(insn.op, insn.size, result);
                if flags {
                    self.store_flags_from(insn.op, insn.size, live, result);
                }
                if writes {
                    self.store_reg(insn.reg, insn.size, result);
                }
            }
            Encoding::AccImm => {
                self.load_reg(X9, insn.reg);
                self.load_source(insn);
                self.compute_into(insn.op, insn.size, result);
                if flags {
                    self.store_flags_from(insn.op, insn.size, live, result);
                }
                if writes {
                    self.store_reg(insn.reg, insn.size, result);
                }
            }
            _ => {
                self.load_rm(X9, insn, completed);
                self.load_source(insn);
                if insn.memory().is_some() && writes {
                    // Keep the old value across the store, then recompute the
                    // flags so a faulting store leaves them unchanged.
                    self.asm.mov_reg_64(X21, X9);
                    self.compute_into(insn.op, insn.size, result);
                    self.store_rm(insn, result, completed);
                    if flags {
                        self.asm.mov_reg_64(X9, X21);
                        self.load_source(insn);
                        self.compute_into(insn.op, insn.size, result);
                        self.store_flags_from(insn.op, insn.size, live, result);
                    }
                    return;
                }
                self.compute_into(insn.op, insn.size, result);
                if flags {
                    self.store_flags_from(insn.op, insn.size, live, result);
                }
                if writes {
                    self.store_rm(insn, result, completed);
                }
            }
        }
    }

    /// Store CMPXCHG comparison flags. Four- and eight-byte comparisons use
    /// the host SUBS result directly. Byte and word comparisons need their
    /// sign and overflow bits taken at the x86 operand width rather than at
    /// bit 31 of the widened host subtraction.
    fn store_cmpxchg_flags(&mut self, size: u8, live: u8) {
        if matches!(size, 4 | 8) {
            self.store_flags(Op::Sub, size, live);
            return;
        }
        let asm = &mut *self.asm;
        if live & CF_BIT != 0 {
            asm.cset_32(X12, Condition::Cc);
            asm.strb_uoff(X12, X19, CF);
        }
        if live & ZF_BIT != 0 {
            asm.cset_32(X12, Condition::Eq);
            asm.strb_uoff(X12, X19, ZF);
        }
        let sign = 8 * size - 1;
        if live & SF_BIT != 0 {
            asm.ubfx_bit_32(X12, X11, sign);
            asm.strb_uoff(X12, X19, SF);
        }
        if live & OF_BIT != 0 {
            // Overflow of acc - destination: the input signs differ and the
            // result sign differs from the accumulator sign.
            asm.eor_reg_64(X12, X9, X10);
            asm.eor_reg_64(X13, X9, X11);
            asm.and_reg_64(X12, X12, X13);
            asm.ubfx_bit_32(X12, X12, sign);
            asm.strb_uoff(X12, X19, OF);
        }
        if live & AF_BIT != 0 {
            asm.eor_lsr_32(X12, X9, X10, 0);
            asm.eor_lsr_32(X12, X12, X11, 0);
            asm.ubfx_bit_32(X12, X12, 4);
            asm.strb_uoff(X12, X19, AF);
        }
        if live & PF_BIT != 0 {
            asm.eor_lsr_32(X12, X11, X11, 4);
            asm.eor_lsr_32(X12, X12, X12, 2);
            asm.eor_lsr_32(X12, X12, X12, 1);
            asm.load_imm_64(X13, 1);
            asm.bic_reg_32(X12, X13, X12);
            asm.strb_uoff(X12, X19, PF);
        }
    }

    /// Lower register-destination CMPXCHG. The comparison is accumulator -
    /// destination. Equality stores the source into the destination and does
    /// not write the accumulator at all; inequality stores the old destination
    /// into the accumulator. Both results are selected before either write, so
    /// aliasing cannot expose an intermediate value.
    fn cmpxchg(&mut self, insn: &Insn, completed: usize, live: u8) {
        let accumulator = RegOperand {
            index: 0,
            high: false,
        };
        self.load_rm(X10, insn, completed);
        self.zero_extend(X10, insn.size);
        self.load_reg(X9, accumulator);
        self.zero_extend(X9, insn.size);
        self.load_reg(X21, insn.reg);
        self.zero_extend(X21, insn.size);
        self.compute(Op::Sub, insn.size);
        self.asm.cset_32(X16, Condition::Eq);
        self.store_cmpxchg_flags(insn.size, live);

        // Re-read the full accumulator after flag generation. On equality the
        // exact untouched value is needed, including bits above a 32-bit
        // accumulator; on inequality the width-truncated old destination is
        // merged according to the accumulator width.
        self.load_reg(X14, accumulator);
        match insn.size {
            1 | 2 => {
                let mask = if insn.size == 1 { !0xFF } else { !0xFFFF };
                self.asm.load_imm_64(X15, mask);
                self.asm.and_reg_64(X17, X14, X15);
                self.asm.orr_reg_64(X17, X17, X10);
            }
            _ => self.asm.mov_reg_64(X17, X10),
        }
        self.asm.tst_reg_32(X16, X16);
        self.asm.csel_64(X11, X21, X10, Condition::Ne);
        self.asm.csel_64(X12, X14, X17, Condition::Ne);
        // X12 is already the complete accumulator image for both outcomes, so
        // this must be a full-width state write rather than the partial-write
        // helper: even a 32-bit CMPXCHG leaves RAX entirely unchanged when the
        // comparison succeeds.
        self.asm.str_uoff_64(X12, X19, reg_offset(0));
        // If the destination is the accumulator itself equality is certain;
        // writing the accumulator image first and the destination second
        // therefore leaves the required source value in the shared register.
        self.store_rm(insn, X11, completed);
    }

    /// Load a 16-byte memory operand into X0 (low) and X1 (high).
    fn load_wide(&mut self, insn: &Insn, operand: &MemOperand, completed: usize) {
        self.effective_address(operand, true);
        let unaligned_form = FORMS[usize::from(insn.form)].unaligned;
        let probe = std::env::var_os("XENORA_FM_DISABLE").is_none();
        let done = probe.then(|| {
            self.fastmem_probe_ex(
                16,
                false,
                if unaligned_form { 0 } else { 4 },
                FastmemAccess::VecLoad128,
            )
        });
        let helper = if unaligned_form {
            read_u128_helper as *const ()
        } else {
            read_aligned_u128_helper as *const ()
        };
        self.call_helper(helper as u64);
        let end = self.asm.current_offset();
        if let Some(done) = done {
            self.asm.patch_b(done, end as i32 - done as i32);
        }
        self.guard(insn, completed);
    }

    /// Store both halves of a guest XMM register.
    fn store_halves(&mut self, index: u8, low: u8, high: u8) {
        self.asm.str_uoff_64(low, X19, xmm_offset(index));
        self.asm.str_uoff_64(high, X19, xmm_offset(index) + 8);
    }

    /// Clear bits 255:128 of a guest YMM register.
    fn clear_upper(&mut self, index: u8) {
        self.asm.str_uoff_64(XZR, X19, ymm_high_offset(index));
        self.asm.str_uoff_64(XZR, X19, ymm_high_offset(index) + 8);
    }

    /// Call a 256-bit memory helper on the operand's effective address; the
    /// value moves through [`BlockContext::vector_scratch`].
    fn wide_memory(&mut self, insn: &Insn, operand: &MemOperand, unaligned: u64, aligned: u64) {
        self.effective_address(operand, true);
        let unaligned_form = FORMS[usize::from(insn.form)].unaligned;
        let store = unaligned == write_u256_helper as *const () as u64;
        let probe = std::env::var_os("XENORA_FM_DISABLE").is_none();
        let done = probe.then(|| {
            self.fastmem_probe_ex(
                32,
                store,
                if unaligned_form { 0 } else { 5 },
                if store {
                    FastmemAccess::VecStore256
                } else {
                    FastmemAccess::VecLoad256
                },
            )
        });
        self.call_helper(if unaligned_form { unaligned } else { aligned });
        let end = self.asm.current_offset();
        if let Some(done) = done {
            self.asm.patch_b(done, end as i32 - done as i32);
        }
    }

    /// Read the ModRM source of a VEX form into V1 (low) and, at 256 bits, V3
    /// (high). Nothing architectural is written, so a fault here is precise.
    fn load_vex_source(&mut self, insn: &Insn, wide: bool, completed: usize) {
        match insn.rm {
            Some(RmOperand::Mem(operand)) if wide => {
                self.wide_memory(
                    insn,
                    &operand,
                    read_u256_helper as *const () as u64,
                    read_aligned_u256_helper as *const () as u64,
                );
                self.guard(insn, completed);
                self.asm.ldr_q_uoff(1, X20, BLOCK_CTX_VECTOR_SCRATCH_OFFSET);
                self.asm
                    .ldr_q_uoff(3, X20, BLOCK_CTX_VECTOR_SCRATCH_OFFSET + 16);
            }
            Some(RmOperand::Mem(operand)) => {
                self.load_wide(insn, &operand, completed);
                self.asm.fmov_d_from_x(1, X0);
                self.asm.ins_d1_from_x(1, X1);
            }
            Some(RmOperand::Reg(source)) => {
                self.asm.ldr_q_uoff(1, X19, xmm_offset(source.index));
                if wide {
                    self.asm.ldr_q_uoff(3, X19, ymm_high_offset(source.index));
                }
            }
            None => {}
        }
    }

    /// Lower the VEX forms [`vex_vector_native`] accepts. All sources are read
    /// before any destination is written, so a destination that is also a
    /// source, or a faulting memory operand, behaves as in the shared semantics.
    /// One 128-bit half of an AVX2 variable shift. `data` is the VEX.vvvv
    /// operand, `count` the ModRM operand, and `out` must not alias either.
    /// NEON's signed-count shift instructions implement the in-range cases;
    /// an unsigned mask applies the x86 saturation rules outside the lane.
    fn variable_shift_half(&mut self, op: Op, lane: u32, data: u8, count: u8, out: u8) {
        let asm = &mut *self.asm;
        asm.load_imm_64(X9, u64::from(lane - 1));
        asm.dup_vector_gpr(4, X9, lane);
        // count <= lane - 1, unsigned. High bits participate for qword counts.
        asm.cmhs_vector_reg(4, 4, count, lane);
        // The bitselect mask must start in the eventual destination register.
        asm.neon3(0x4ea0_1c00, out, 4, 4); // ORR out, mask, mask
        match op {
            Op::Vpsllv => asm.ushl_vector_reg(5, data, count, lane),
            Op::Vpsrlv | Op::Vpsravd => {
                asm.neg_vector(5, count, lane);
                if op == Op::Vpsrlv {
                    asm.ushl_vector_reg(5, data, 5, lane);
                } else {
                    asm.sshl_vector_reg(5, data, 5, lane);
                }
            }
            _ => unreachable!("not a variable vector shift"),
        }
        if op == Op::Vpsravd {
            asm.sshr_vector(4, data, lane, lane - 1);
        } else {
            asm.neon3(NEON_EOR, 4, 4, 4);
        }
        // Where the in-range mask is clear use zero or the replicated sign.
        asm.neon3(NEON_BSL, out, 5, 4);
    }

    fn vex_vector(&mut self, insn: &Insn, completed: usize, live: u8) {
        let Some(vex) = insn.vex else {
            return;
        };
        let wide = vex.length == 32;
        let reg = insn.reg.index;
        if matches!(insn.op, Op::Pinsrb | Op::Pinsrw | Op::Pinsrd) {
            let first = vex.source.expect("lane-insert first source");
            let width = insn.rm_size;
            let lanes = 16 / width;
            let lane = (insn.imm as u8) & (lanes - 1);
            // Read the exact-width scalar first. A memory helper is caller-saved
            // over the low NEON registers, so the first source is loaded after it.
            self.load_rm(X9, insn, completed);
            let asm = &mut *self.asm;
            asm.ldr_q_uoff(0, X19, xmm_offset(first));
            asm.ins_vector_gpr(0, X9, width, lane);
            asm.str_q_uoff(0, X19, xmm_offset(reg));
            self.clear_upper(reg);
            return;
        }
        if insn.op == Op::Pextrw && insn.encoding == Encoding::RegXmmImm {
            // The 0F C5 form reverses the operand roles: the ModRM register is
            // the xmm source and the VEX/ModRM reg field names the zero-extended
            // dword general destination.
            let source = match insn.rm {
                Some(RmOperand::Reg(source)) => source.index,
                _ => unreachable!("register extract has a vector ModRM operand"),
            };
            let lane = (insn.imm as u8) & 7;
            let asm = &mut *self.asm;
            asm.ldr_q_uoff(1, X19, xmm_offset(source));
            asm.umov_vector_half(X9, 1, lane);
            self.store_reg(insn.reg, 4, X9);
            return;
        }
        if matches!(
            insn.op,
            Op::Pextrb | Op::Pextrw | Op::Pextrd | Op::Extractps
        ) {
            let width = insn.rm_size;
            let lanes = 16 / width;
            let lane = (insn.imm as u8) & (lanes - 1);
            let asm = &mut *self.asm;
            asm.ldr_q_uoff(1, X19, xmm_offset(reg));
            match width {
                1 => asm.umov_vector_byte(X9, 1, lane),
                2 => asm.umov_vector_half(X9, 1, lane),
                4 => asm.umov_fp_bits(X9, 1, false, lane),
                8 => asm.umov_fp_bits(X9, 1, true, lane),
                _ => unreachable!("scalar lane width"),
            }
            match insn.rm {
                Some(RmOperand::Reg(target)) => {
                    // Register destinations are zero-extended to at least dword;
                    // memory destinations retain the exact scalar width.
                    self.store_reg(target, width.max(4), X9);
                }
                Some(RmOperand::Mem(_)) => self.store_rm(insn, X9, completed),
                None => {}
            }
            return;
        }
        if matches!(insn.op, Op::Movmskps | Op::Movmskpd | Op::Pmovmskb) {
            let source = match insn.rm {
                Some(RmOperand::Reg(source)) => source.index,
                _ => unreachable!("move masks are register only"),
            };
            let lane_bits = match insn.op {
                Op::Movmskps => 32,
                Op::Movmskpd => 64,
                _ => 8,
            };
            let lanes = if wide {
                256 / lane_bits
            } else {
                128 / lane_bits
            };
            let asm = &mut *self.asm;
            asm.ldr_q_uoff(0, X19, xmm_offset(source));
            if wide {
                asm.ldr_q_uoff(2, X19, ymm_high_offset(source));
            }
            asm.mov_reg_64(X12, XZR);
            for index in 0..lanes {
                let vector = if index < 128 / lane_bits { 0 } else { 2 };
                let lane = (index % (128 / lane_bits)) as u8;
                if lane_bits == 8 {
                    asm.umov_vector_byte(X9, vector, lane);
                } else {
                    asm.umov_fp_bits(X9, vector, lane_bits == 64, lane);
                }
                asm.lsr_imm_64(X9, X9, (lane_bits - 1) as u8);
                if index != 0 {
                    asm.lsl_imm_64(X9, X9, index as u8);
                }
                asm.orr_reg_64(X12, X12, X9);
            }
            self.store_reg(insn.reg, insn.size, X12);
            return;
        }
        if matches!(insn.op, Op::Pslldq | Op::Psrldq) {
            let target = vex.source.expect("byte shift destination");
            let source = match insn.rm {
                Some(RmOperand::Reg(source)) => source.index,
                _ => unreachable!("byte vector shifts are register only"),
            };
            let count = insn.imm.min(16) as u8;
            self.asm.ldr_q_uoff(0, X19, xmm_offset(source));
            if wide {
                self.asm.ldr_q_uoff(2, X19, ymm_high_offset(source));
            }
            for &(data, out) in if wide {
                [(0, 4), (2, 5)].as_slice()
            } else {
                [(0, 4)].as_slice()
            } {
                let indices = table_indices(1, |byte| {
                    if insn.op == Op::Pslldq {
                        byte.checked_sub(count)
                    } else {
                        let source = byte + count;
                        (source < 16).then_some(source)
                    }
                });
                self.select_vector_bytes(out, data, false, indices);
            }
            self.asm.str_q_uoff(4, X19, xmm_offset(target));
            if wide {
                self.asm.str_q_uoff(5, X19, ymm_high_offset(target));
            } else {
                self.clear_upper(target);
            }
            return;
        }
        if matches!(
            insn.op,
            Op::Psllw
                | Op::Pslld
                | Op::Psllq
                | Op::Psrlw
                | Op::Psrld
                | Op::Psrlq
                | Op::Psraw
                | Op::Psrad
        ) {
            let lane = match insn.op {
                Op::Psllw | Op::Psrlw | Op::Psraw => 16,
                Op::Pslld | Op::Psrld | Op::Psrad => 32,
                _ => 64,
            };
            let shift_op = match insn.op {
                Op::Psllw | Op::Pslld | Op::Psllq => Op::Vpsllv,
                Op::Psrlw | Op::Psrld | Op::Psrlq => Op::Vpsrlv,
                _ => Op::Vpsravd,
            };
            if insn.encoding == Encoding::RmImmXmm {
                // The opcode-extension forms have no register field for the
                // destination: VEX.vvvv is the destination and the ModRM
                // operand is the data source.
                let target = vex.source.expect("immediate shift destination");
                let source = match insn.rm {
                    Some(RmOperand::Reg(source)) => source.index,
                    _ => unreachable!("immediate vector shifts are register only"),
                };
                self.asm.load_imm_64(X9, insn.imm.min(u64::from(lane)));
                self.asm.dup_vector_gpr(1, X9, lane);
                self.asm.ldr_q_uoff(0, X19, xmm_offset(source));
                if wide {
                    self.asm.ldr_q_uoff(2, X19, ymm_high_offset(source));
                }
                self.variable_shift_half(shift_op, lane, 0, 1, 6);
                if wide {
                    self.variable_shift_half(shift_op, lane, 2, 1, 7);
                }
                self.asm.str_q_uoff(6, X19, xmm_offset(target));
                if wide {
                    self.asm.str_q_uoff(7, X19, ymm_high_offset(target));
                } else {
                    self.clear_upper(target);
                }
                return;
            }

            // Uniform-count forms use the low 64 bits of an XMM count source,
            // even for a 256-bit data operand. Clamp above-width counts before
            // narrowing replication so bit 32 or higher cannot alias to zero.
            self.load_vector_source(insn, completed);
            self.asm.umov_fp_bits(X9, 1, true, 0);
            self.asm.load_imm_64(X10, u64::from(lane));
            self.asm.cmp_reg_64(X9, X10);
            self.asm.csel_64(X9, X9, X10, Condition::Cc);
            self.asm.dup_vector_gpr(1, X9, lane);
            let first = vex.source.expect("uniform shift first source");
            self.asm.ldr_q_uoff(0, X19, xmm_offset(first));
            if wide {
                self.asm.ldr_q_uoff(2, X19, ymm_high_offset(first));
            }
            self.variable_shift_half(shift_op, lane, 0, 1, 6);
            if wide {
                self.variable_shift_half(shift_op, lane, 2, 1, 7);
            }
            self.asm.str_q_uoff(6, X19, xmm_offset(reg));
            if wide {
                self.asm.str_q_uoff(7, X19, ymm_high_offset(reg));
            } else {
                self.clear_upper(reg);
            }
            return;
        }
        if matches!(insn.op, Op::Pblendvb | Op::Blendvps | Op::Blendvpd) {
            let first = vex.source.expect("variable blend first source");
            self.load_vex_source(insn, wide, completed);
            let lane = match insn.op {
                Op::Pblendvb => 8,
                Op::Blendvps => 32,
                _ => 64,
            };
            let control = (insn.imm >> 4) as u8;
            let asm = &mut *self.asm;
            asm.ldr_q_uoff(0, X19, xmm_offset(first));
            if wide {
                asm.ldr_q_uoff(2, X19, ymm_high_offset(first));
            }
            asm.ldr_q_uoff(4, X19, xmm_offset(control));
            if wide {
                asm.ldr_q_uoff(5, X19, ymm_high_offset(control));
            }
            for &(old, source, mask, out) in if wide {
                [(0, 1, 4, 6), (2, 3, 5, 7)].as_slice()
            } else {
                [(0, 1, 4, 6)].as_slice()
            } {
                // Arithmetic shift replicates the control sign bit through the
                // whole lane. BSL then chooses the second source where it is set.
                asm.sshr_vector(mask, mask, lane, lane - 1);
                asm.neon3(0x4ea0_1c00, out, mask, mask); // copy mask into BSL destination
                asm.neon3(NEON_BSL, out, source, old);
            }
            asm.str_q_uoff(6, X19, xmm_offset(reg));
            if wide {
                asm.str_q_uoff(7, X19, ymm_high_offset(reg));
            } else {
                self.clear_upper(reg);
            }
            return;
        }
        if matches!(insn.op, Op::Pmulhw | Op::Pmulhuw | Op::Pmulhrsw) {
            let first = vex.source.expect("high multiply first source");
            self.load_vex_source(insn, wide, completed);
            let asm = &mut *self.asm;
            asm.ldr_q_uoff(0, X19, xmm_offset(first));
            if wide {
                asm.ldr_q_uoff(2, X19, ymm_high_offset(first));
            }
            let (multiply, multiply2) = if insn.op == Op::Pmulhuw {
                (0x2e60_c000, 0x6e60_c000) // UMULL/UMULL2 words
            } else {
                (0x0e60_c000, 0x4e60_c000) // SMULL/SMULL2 words
            };
            for &(data, source, out) in if wide {
                [(0, 1, 6), (2, 3, 7)].as_slice()
            } else {
                [(0, 1, 6)].as_slice()
            } {
                asm.neon3(multiply, 4, data, source);
                asm.neon3(multiply2, 5, data, source);
                if insn.op == Op::Pmulhrsw {
                    // Signed products are rounded by adding 1<<14 before the
                    // arithmetic shift by fifteen, exactly the PMULHRSW rule.
                    asm.neon3(0x0f11_8c00, out, 4, 0); // RSHRN.4H #15
                    asm.neon3(0x4f11_8c00, out, 5, 0); // RSHRN2.8H #15
                } else {
                    // The high word of every 32-bit product, in original order.
                    asm.neon3(0x0f10_8400, out, 4, 0); // SHRN.4H #16
                    asm.neon3(0x4f10_8400, out, 5, 0); // SHRN2.8H #16
                }
            }
            asm.str_q_uoff(6, X19, xmm_offset(reg));
            if wide {
                asm.str_q_uoff(7, X19, ymm_high_offset(reg));
            } else {
                self.clear_upper(reg);
            }
            return;
        }
        if matches!(
            insn.op,
            Op::Packsswb | Op::Packuswb | Op::Packssdw | Op::Packusdw
        ) {
            let first = vex.source.expect("pack first source");
            self.load_vex_source(insn, wide, completed);
            let asm = &mut *self.asm;
            asm.ldr_q_uoff(0, X19, xmm_offset(first));
            if wide {
                asm.ldr_q_uoff(2, X19, ymm_high_offset(first));
            }
            let word_lanes = matches!(insn.op, Op::Packsswb | Op::Packuswb);
            let signed_result = matches!(insn.op, Op::Packsswb | Op::Packssdw);
            let (low, high) = match (word_lanes, signed_result) {
                (true, true) => (0x0e21_4800, 0x4e21_4800), // SQXTN/SQXTN2 .8B
                (true, false) => (0x2e21_2800, 0x6e21_2800), // SQXTUN/SQXTUN2 .8B
                (false, true) => (0x0e61_4800, 0x4e61_4800), // SQXTN/SQXTN2 .4H
                (false, false) => (0x2e61_2800, 0x6e61_2800), // SQXTUN/SQXTUN2 .4H
            };
            for &(a, b, out) in if wide {
                [(0, 1, 6), (2, 3, 7)].as_slice()
            } else {
                [(0, 1, 6)].as_slice()
            } {
                // Within every 128-bit lane the first source supplies the low
                // narrowed half and the second source the high narrowed half.
                asm.neon3(low, out, a, 0);
                asm.neon3(high, out, b, 0);
            }
            asm.str_q_uoff(6, X19, xmm_offset(reg));
            if wide {
                asm.str_q_uoff(7, X19, ymm_high_offset(reg));
            } else {
                self.clear_upper(reg);
            }
            return;
        }
        if matches!(insn.op, Op::Pmuludq | Op::Pmuldq) {
            let first = vex.source.expect("widening multiply first source");
            self.load_vex_source(insn, wide, completed);
            let asm = &mut *self.asm;
            asm.ldr_q_uoff(0, X19, xmm_offset(first));
            if wide {
                asm.ldr_q_uoff(2, X19, ymm_high_offset(first));
            }
            let multiply = if insn.op == Op::Pmuludq {
                0x2ea0_c000 // UMULL Vd.2D, Vn.2S, Vm.2S
            } else {
                0x0ea0_c000 // SMULL Vd.2D, Vn.2S, Vm.2S
            };
            for &(data, source, out) in if wide {
                [(0, 1, 6), (2, 3, 7)].as_slice()
            } else {
                [(0, 1, 6)].as_slice()
            } {
                // Even dword lanes of each qword are the x86 inputs. UZP1
                // with the same vector twice places them in lanes zero/one.
                asm.neon3(0x4e80_1800, 4, data, data); // UZP1 data.4S
                asm.neon3(0x4e80_1800, 5, source, source); // UZP1 source.4S
                asm.neon3(multiply, out, 4, 5);
            }
            asm.str_q_uoff(6, X19, xmm_offset(reg));
            if wide {
                asm.str_q_uoff(7, X19, ymm_high_offset(reg));
            } else {
                self.clear_upper(reg);
            }
            return;
        }
        if matches!(
            insn.op,
            Op::Phaddw | Op::Phaddd | Op::Phaddsw | Op::Phsubw | Op::Phsubd | Op::Phsubsw
        ) {
            let first = vex.source.expect("horizontal operation first source");
            self.load_vex_source(insn, wide, completed);
            let lane = if matches!(insn.op, Op::Phaddw | Op::Phaddsw | Op::Phsubw | Op::Phsubsw) {
                16
            } else {
                32
            };
            let asm = &mut *self.asm;
            asm.ldr_q_uoff(0, X19, xmm_offset(first));
            if wide {
                asm.ldr_q_uoff(2, X19, ymm_high_offset(first));
            }
            for &(data, source, out) in if wide {
                [(0, 1, 6), (2, 3, 7)].as_slice()
            } else {
                [(0, 1, 6)].as_slice()
            } {
                if matches!(insn.op, Op::Phaddsw | Op::Phsubsw) {
                    // Sign-extend the even and odd lanes to dwords, where the
                    // adjacent pair operation cannot overflow. A signed narrow
                    // then applies exactly the x86 word saturation rule.
                    let zip = 0x4e40_1800;
                    asm.neon3(zip, 4, data, source); // UZP1 even words
                    asm.neon3(zip + 0x4000, 5, data, source); // UZP2 odd words
                    let sxtl = NEON_SXTL | 16 << 16;
                    asm.neon3(sxtl, 8, 4, 0); // even low half
                    asm.neon3(sxtl | 0x4000_0000, 9, 4, 0); // even high half
                    asm.neon3(sxtl, 10, 5, 0); // odd low half
                    asm.neon3(sxtl | 0x4000_0000, 11, 5, 0); // odd high half
                    let arithmetic = if insn.op == Op::Phaddsw {
                        0x4ea0_8400 // ADD.4S
                    } else {
                        0x6ea0_8400 // SUB.4S
                    };
                    asm.neon3(arithmetic, 8, 8, 10);
                    asm.neon3(arithmetic, 9, 9, 11);
                    asm.neon3(0x0e61_4800, out, 8, 0); // SQXTN low results
                    asm.neon3(0x4e61_4800, out, 9, 0); // SQXTN2 high results
                } else if matches!(insn.op, Op::Phaddw | Op::Phaddd) {
                    // ADDP concatenates pairwise sums from the first operand,
                    // then the second, exactly the x86 horizontal-add order.
                    let base = if lane == 16 { 0x4e60_bc00 } else { 0x4ea0_bc00 };
                    asm.neon3(base, out, data, source);
                } else {
                    // There is no pairwise-subtract NEON instruction. UZP1/2
                    // arrange even and odd lanes in the same first-then-second
                    // source order, and lane subtraction wraps modulo the width.
                    let zip = if lane == 16 { 0x4e40_1800 } else { 0x4e80_1800 };
                    let sub = if lane == 16 { 0x6e60_8400 } else { 0x6ea0_8400 };
                    asm.neon3(zip, 4, data, source); // UZP1 even lanes
                    asm.neon3(zip + 0x4000, 5, data, source); // UZP2 odd lanes
                    asm.neon3(sub, out, 4, 5); // SUB even - odd
                }
            }
            asm.str_q_uoff(6, X19, xmm_offset(reg));
            if wide {
                asm.str_q_uoff(7, X19, ymm_high_offset(reg));
            } else {
                self.clear_upper(reg);
            }
            return;
        }
        if matches!(insn.op, Op::Vpermd | Op::Vpermps) {
            let indices = vex.source.expect("cross-lane permute indices");
            self.load_vex_source(insn, true, completed);
            let asm = &mut *self.asm;
            // TBL needs the 32 data bytes in two consecutive table registers.
            asm.neon3(NEON_ORR, 2, 3, 3); // copy high data half into V2
            asm.ldr_q_uoff(0, X19, xmm_offset(indices));
            asm.ldr_q_uoff(3, X19, ymm_high_offset(indices));
            asm.neon3(NEON_EOR, 4, 4, 4);
            asm.neon3(NEON_EOR, 5, 5, 5);
            for lane in 0..4 {
                for (index_vector, control) in [(0, 4), (3, 5)] {
                    asm.umov_fp_bits(X9, index_vector, false, lane);
                    // Only the low three index bits participate. Expanding the
                    // dword byte base by this repeating mask yields bytes
                    // base, base+1, base+2 and base+3 without carries.
                    asm.lsl_imm_64(X9, X9, 61);
                    asm.lsr_imm_64(X9, X9, 61);
                    asm.lsl_imm_64(X9, X9, 2);
                    asm.load_imm_64(X10, 0x0101_0101);
                    asm.mul_64(X9, X9, X10);
                    asm.load_imm_64(X10, 0x0302_0100);
                    asm.add_reg_64(X9, X9, X10);
                    asm.ins_vector_gpr(control, X9, 4, lane);
                }
            }
            asm.neon3(0x4e00_2000, 6, 1, 4); // TBL low half, {V1,V2}
            asm.neon3(0x4e00_2000, 7, 1, 5); // TBL high half, {V1,V2}
            asm.str_q_uoff(6, X19, xmm_offset(reg));
            asm.str_q_uoff(7, X19, ymm_high_offset(reg));
            return;
        }
        if insn.op == Op::Phminposuw {
            self.load_vex_source(insn, wide, completed);
            let asm = &mut *self.asm;
            asm.load_imm_64(X10, 0xffff);
            asm.mov_reg_64(X11, XZR);
            for lane in 0..8 {
                asm.umov_vector_half(X9, 1, lane);
                asm.load_imm_64(X12, u64::from(lane) << 16);
                asm.cmp_reg_64(X9, X10);
                // Strictly lower updates only, preserving the first equal minimum.
                asm.csel_64(X10, X9, X10, Condition::Cc);
                asm.csel_64(X11, X12, X11, Condition::Cc);
            }
            asm.orr_reg_64(X9, X10, X11);
            asm.fmov_d_from_x(6, X9);
            asm.str_q_uoff(6, X19, xmm_offset(reg));
            self.clear_upper(reg);
            return;
        }
        if matches!(insn.op, Op::Psignb | Op::Psignw | Op::Psignd) {
            let first = vex.source.expect("sign-operation first source");
            self.load_vex_source(insn, wide, completed);
            let lane: u32 = match insn.op {
                Op::Psignb => 8,
                Op::Psignw => 16,
                _ => 32,
            };
            let asm = &mut *self.asm;
            asm.ldr_q_uoff(0, X19, xmm_offset(first));
            if wide {
                asm.ldr_q_uoff(2, X19, ymm_high_offset(first));
            }
            for &(data, source, out) in if wide {
                [(0, 1, 6), (2, 3, 7)].as_slice()
            } else {
                [(0, 1, 6)].as_slice()
            } {
                // Positive control lanes select X, negative lanes select the
                // wrapping negation of X, and zero control lanes select neither.
                let size = (lane / 8).trailing_zeros();
                let cmgt = 0x4e20_3400 | size << 22;
                asm.neg_vector(5, data, lane);
                asm.dup_vector_gpr(12, XZR, lane);
                asm.neon3(cmgt, 4, source, 12); // positive-control mask
                asm.neon3(cmgt, 8, 12, source); // negative-control mask
                asm.neon3(0x4e20_1c00, 4, data, 4); // X where positive
                asm.neon3(0x4e20_1c00, 5, 5, 8); // -X where negative
                asm.neon3(NEON_ORR, out, 4, 5);
            }
            asm.str_q_uoff(6, X19, xmm_offset(reg));
            if wide {
                asm.str_q_uoff(7, X19, ymm_high_offset(reg));
            } else {
                self.clear_upper(reg);
            }
            return;
        }
        if insn.op == Op::Pmaddubsw {
            let first = vex
                .source
                .expect("multiply-add unsigned/signed first source");
            self.load_vex_source(insn, wide, completed);
            let asm = &mut *self.asm;
            asm.ldr_q_uoff(0, X19, xmm_offset(first));
            if wide {
                asm.ldr_q_uoff(2, X19, ymm_high_offset(first));
            }
            for &(data, source, out) in if wide {
                [(0, 1, 6), (2, 3, 7)].as_slice()
            } else {
                [(0, 1, 6)].as_slice()
            } {
                // The first operand is unsigned and the second signed. Every
                // individual byte product still fits a signed word, so word
                // multiplication is exact before adjacent pairs are lengthened
                // and summed in dwords. SQXTN then applies word saturation.
                let uxtl = NEON_UXTL | 8 << 16;
                let sxtl = NEON_SXTL | 8 << 16;
                asm.neon3(uxtl, 4, data, 0); // unsigned bytes 0..7
                asm.neon3(uxtl | 0x4000_0000, 5, data, 0); // unsigned bytes 8..15
                asm.neon3(sxtl, 8, source, 0); // signed bytes 0..7
                asm.neon3(sxtl | 0x4000_0000, 9, source, 0); // signed bytes 8..15
                asm.neon3(0x4e60_9c00, 4, 4, 8); // MULL low products
                asm.neon3(0x4e60_9c00, 5, 5, 9); // MULL high products
                asm.neon3(0x4e60_2800, 4, 4, 0); // SADDLP low pairs
                asm.neon3(0x4e60_2800, 5, 5, 0); // SADDLP high pairs
                asm.neon3(0x0e61_4800, out, 4, 0); // SQXTN low results
                asm.neon3(0x4e61_4800, out, 5, 0); // SQXTN2 high results
            }
            asm.str_q_uoff(6, X19, xmm_offset(reg));
            if wide {
                asm.str_q_uoff(7, X19, ymm_high_offset(reg));
            } else {
                self.clear_upper(reg);
            }
            return;
        }
        if insn.op == Op::Mpsadbw {
            let first = vex
                .source
                .expect("multi-sum absolute-difference first source");
            self.load_vex_source(insn, wide, completed);
            let asm = &mut *self.asm;
            asm.ldr_q_uoff(0, X19, xmm_offset(first));
            if wide {
                asm.ldr_q_uoff(2, X19, ymm_high_offset(first));
            }
            for &(half, data, source, out) in if wide {
                [(0u32, 0u8, 1u8, 6u8), (1, 2, 3, 7)].as_slice()
            } else {
                [(0u32, 0u8, 1u8, 6u8)].as_slice()
            } {
                // Each half uses its own three immediate bits at 256 bits. The
                // first operand contributes eight overlapping four-byte windows;
                // EXT forms those windows one byte-plane at a time. The second
                // operand contributes one fixed byte per plane, replicated over
                // the low eight lanes. Widening before addition cannot overflow:
                // every word sum is at most 4*255.
                let half_imm = insn.imm >> (3 * half);
                let from_a = ((half_imm >> 2 & 1) * 4) as u8;
                let from_b = ((half_imm & 3) * 4) as u8;
                let uxtl = NEON_UXTL | 8 << 16;
                for at in 0..4u8 {
                    asm.ext_vector(8, data, data, from_a + at);
                    asm.dup_vector_byte_lane(9, source, from_b + at);
                    asm.neon3(0x6e20_7400, 8, 8, 9); // UABD.16B
                    asm.neon3(uxtl, if at == 0 { 10 } else { 11 }, 8, 0);
                    if at != 0 {
                        asm.neon3(0x4e60_8400, 10, 10, 11); // ADD.8H
                    }
                }
                asm.neon3(NEON_ORR, out, 10, 10);
            }
            asm.str_q_uoff(6, X19, xmm_offset(reg));
            if wide {
                asm.str_q_uoff(7, X19, ymm_high_offset(reg));
            } else {
                self.clear_upper(reg);
            }
            return;
        }
        if insn.op == Op::Psadbw {
            let first = vex
                .source
                .expect("sum-of-absolute-differences first source");
            self.load_vex_source(insn, wide, completed);
            let asm = &mut *self.asm;
            asm.ldr_q_uoff(0, X19, xmm_offset(first));
            if wide {
                asm.ldr_q_uoff(2, X19, ymm_high_offset(first));
            }
            for &(data, source, out) in if wide {
                [(0, 1, 6), (2, 3, 7)].as_slice()
            } else {
                [(0, 1, 6)].as_slice()
            } {
                // UABD leaves unsigned byte distances. Three unsigned pairwise
                // lengthening reductions sum each group of eight bytes into the
                // low bits of the corresponding qword; 8*255 cannot overflow.
                asm.neon3(0x6e20_7400, 4, data, source); // UABD.16B
                asm.neon3(0x6e20_2800, 4, 4, 0); // UADDLP.8H
                asm.neon3(0x6e60_2800, 4, 4, 0); // UADDLP.4S
                asm.neon3(0x6ea0_2800, out, 4, 0); // UADDLP.2D
            }
            asm.str_q_uoff(6, X19, xmm_offset(reg));
            if wide {
                asm.str_q_uoff(7, X19, ymm_high_offset(reg));
            } else {
                self.clear_upper(reg);
            }
            return;
        }
        if insn.op == Op::Pmaddwd {
            let first = vex.source.expect("multiply-add first source");
            self.load_vex_source(insn, wide, completed);
            let asm = &mut *self.asm;
            asm.ldr_q_uoff(0, X19, xmm_offset(first));
            if wide {
                asm.ldr_q_uoff(2, X19, ymm_high_offset(first));
            }
            for &(data, source, out) in if wide {
                [(0, 1, 6), (2, 3, 7)].as_slice()
            } else {
                [(0, 1, 6)].as_slice()
            } {
                // Signed 16-bit products of the low and high four words.
                asm.neon3(0x0e60_c000, 4, data, source); // SMULL products 0..3
                asm.neon3(0x4e60_c000, 5, data, source); // SMULL2 products 4..7
                // Pairwise addition of the concatenated product vectors gives
                // exactly lanes (0+1, 2+3, 4+5, 6+7), wrapping mod 2^32.
                asm.neon3(0x4ea0_bc00, out, 4, 5); // ADDP.4S
            }
            asm.str_q_uoff(6, X19, xmm_offset(reg));
            if wide {
                asm.str_q_uoff(7, X19, ymm_high_offset(reg));
            } else {
                self.clear_upper(reg);
            }
            return;
        }
        if matches!(insn.op, Op::Testps | Op::Testpd) {
            self.load_vex_source(insn, wide, completed);
            let lane = if insn.op == Op::Testps { 32 } else { 64 };
            let asm = &mut *self.asm;
            asm.ldr_q_uoff(0, X19, xmm_offset(reg));
            if wide {
                asm.ldr_q_uoff(2, X19, ymm_high_offset(reg));
            }
            asm.load_imm_64(X9, 1 << (lane - 1));
            asm.dup_vector_gpr(4, X9, lane);
            // Only sign positions participate. First form the conjunctions
            // for ZF (dst & src) and CF (src & !dst), then apply the sign mask.
            asm.neon3(0x4e20_1c00, 5, 0, 1); // AND low inputs
            asm.neon3(0x4e20_1c00, 5, 5, 4); // ZF low signs
            asm.neon3(0x4e60_1c00, 6, 1, 0); // BIC low: src & !dst
            asm.neon3(0x4e20_1c00, 6, 6, 4); // CF low signs
            if wide {
                asm.neon3(0x4e20_1c00, 7, 2, 3); // AND high inputs
                asm.neon3(0x4e20_1c00, 7, 7, 4); // ZF high signs
                asm.neon3(0x4ea0_1c00, 5, 5, 7); // ZF halves
                asm.neon3(0x4e60_1c00, 7, 3, 2); // BIC high: src & !dst
                asm.neon3(0x4e20_1c00, 7, 7, 4); // CF high signs
                asm.neon3(0x4ea0_1c00, 6, 6, 7); // CF halves
            }
            for (bits, vector) in [(ZF_BIT, 5), (CF_BIT, 6)] {
                if live & bits != 0 {
                    asm.umov_fp_bits(X9, vector, true, 0);
                    asm.umov_fp_bits(X10, vector, true, 1);
                    asm.orr_reg_64(X9, X9, X10);
                    asm.tst_reg_64(X9, X9);
                    asm.cset_32(X12, Condition::Eq);
                    asm.strb_uoff(X12, X19, if bits == ZF_BIT { ZF } else { CF });
                }
            }
            for (bit, offset) in [(OF_BIT, OF), (SF_BIT, SF), (AF_BIT, AF), (PF_BIT, PF)] {
                if live & bit != 0 {
                    asm.strb_uoff(XZR, X19, offset);
                }
            }
            return;
        }
        if insn.op == Op::Ptest {
            self.load_vex_source(insn, wide, completed);
            let asm = &mut *self.asm;
            asm.ldr_q_uoff(0, X19, xmm_offset(reg));
            if wide {
                asm.ldr_q_uoff(2, X19, ymm_high_offset(reg));
            }
            // ZF tests dst & src. CF tests src & !dst; BIC is exactly the
            // latter when the source is Vn and the destination is Vm.
            asm.neon3(0x4e20_1c00, 4, 0, 1); // AND low
            asm.neon3(0x4e60_1c00, 5, 1, 0); // BIC low
            if wide {
                asm.neon3(0x4e20_1c00, 6, 2, 3); // AND high
                asm.neon3(0x4ea0_1c00, 4, 4, 6); // OR halves
                asm.neon3(0x4e60_1c00, 6, 3, 2); // BIC high
                asm.neon3(0x4ea0_1c00, 5, 5, 6); // OR halves
            }
            for (bits, vector) in [(ZF_BIT, 4), (CF_BIT, 5)] {
                if live & bits != 0 {
                    asm.umov_fp_bits(X9, vector, true, 0);
                    asm.umov_fp_bits(X10, vector, true, 1);
                    asm.orr_reg_64(X9, X9, X10);
                    asm.tst_reg_64(X9, X9);
                    asm.cset_32(X12, Condition::Eq);
                    asm.strb_uoff(X12, X19, if bits == ZF_BIT { ZF } else { CF });
                }
            }
            for (bit, offset) in [(OF_BIT, OF), (SF_BIT, SF), (AF_BIT, AF), (PF_BIT, PF)] {
                if live & bit != 0 {
                    asm.strb_uoff(XZR, X19, offset);
                }
            }
            return;
        }
        if insn.op == Op::Pshufb {
            let first = vex.source.expect("byte shuffle first source");
            self.load_vex_source(insn, wide, completed);
            let asm = &mut *self.asm;
            asm.ldr_q_uoff(0, X19, xmm_offset(first));
            if wide {
                asm.ldr_q_uoff(2, X19, ymm_high_offset(first));
            }
            // x86 uses only the low four index bits within each 128-bit lane
            // and bit seven as the zeroing control. TBL treats every index
            // above fifteen as zero, so clear the ignored bits four to six.
            asm.load_imm_64(X9, 0x8f8f_8f8f_8f8f_8f8f);
            asm.fmov_d_from_x(4, X9);
            asm.ins_d1_from_x(4, X9);
            asm.neon3(0x4e20_1c00, 5, 1, 4); // AND low control
            asm.table_lookup(6, 0, 5);
            if wide {
                asm.neon3(0x4e20_1c00, 5, 3, 4); // AND high control
                asm.table_lookup(7, 2, 5);
            }
            asm.str_q_uoff(6, X19, xmm_offset(reg));
            if wide {
                asm.str_q_uoff(7, X19, ymm_high_offset(reg));
            } else {
                self.clear_upper(reg);
            }
            return;
        }
        if let Some(base) = neon_abs(insn.op) {
            self.load_vex_source(insn, wide, completed);
            let asm = &mut *self.asm;
            asm.neon3(base, 0, 1, 0);
            if wide {
                asm.neon3(base, 2, 3, 0);
            }
            asm.str_q_uoff(0, X19, xmm_offset(reg));
            if wide {
                asm.str_q_uoff(2, X19, ymm_high_offset(reg));
            } else {
                self.clear_upper(reg);
            }
            return;
        }
        if let Some((signed, steps)) = neon_widening(insn.op) {
            // The source is always half the encoded output width. Read exactly
            // that many memory bytes; a register source is the low XMM even
            // for a YMM destination. Each 128-bit output half widens the
            // corresponding qword of that source through one or more SXTL or
            // UXTL steps.
            match insn.rm {
                Some(RmOperand::Mem(operand)) => {
                    if insn.rm_size == 16 {
                        self.load_wide(insn, &operand, completed);
                    } else {
                        self.effective_address(&operand, true);
                        self.call_helper(load_helper(insn.rm_size));
                        self.guard(insn, completed);
                        self.asm.mov_reg_64(X1, XZR);
                    }
                    self.asm.fmov_d_from_x(1, X0);
                    self.asm.ins_d1_from_x(1, X1);
                }
                Some(RmOperand::Reg(source)) => {
                    self.asm.ldr_q_uoff(1, X19, xmm_offset(source.index));
                }
                None => unreachable!("widening requires a source"),
            }
            let extend = if signed { NEON_SXTL } else { NEON_UXTL };
            let asm = &mut *self.asm;
            asm.neon3(NEON_ORR, 0, 1, 1);
            for lane in steps {
                asm.neon3(extend | lane << 16, 0, 0, 0);
            }
            if wide {
                // The high output half consumes the second half of the exact
                // source bytes. That start is not always the high qword:
                // byte-to-dword widening starts at byte four, for example.
                let source_bytes = vex.length >> steps.len();
                asm.ext_vector(2, 1, 1, source_bytes / 2);
                for lane in steps {
                    asm.neon3(extend | lane << 16, 2, 2, 0);
                }
            }
            asm.str_q_uoff(0, X19, xmm_offset(reg));
            if wide {
                asm.str_q_uoff(2, X19, ymm_high_offset(reg));
            } else {
                self.clear_upper(reg);
            }
            return;
        }
        if matches!(insn.op, Op::Vpsllv | Op::Vpsrlv | Op::Vpsravd) {
            let first = vex.source.expect("variable shift first source");
            self.load_vex_source(insn, wide, completed);
            let lane = if vex.wide { 64 } else { 32 };
            self.asm.ldr_q_uoff(0, X19, xmm_offset(first));
            if wide {
                self.asm.ldr_q_uoff(2, X19, ymm_high_offset(first));
            }
            self.variable_shift_half(insn.op, lane, 0, 1, 6);
            if wide {
                self.variable_shift_half(insn.op, lane, 2, 3, 7);
            }
            self.asm.str_q_uoff(6, X19, xmm_offset(reg));
            if wide {
                self.asm.str_q_uoff(7, X19, ymm_high_offset(reg));
            } else {
                self.clear_upper(reg);
            }
            return;
        }
        match (insn.op, insn.encoding, insn.rm) {
            // Stores: VMOVAPS/VMOVUPS/VMOVDQA/VMOVDQU with a memory destination.
            (_, Encoding::RmXmm, Some(RmOperand::Mem(operand))) => {
                if wide {
                    self.asm.ldr_q_uoff(0, X19, xmm_offset(reg));
                    self.asm.str_q_uoff(0, X20, BLOCK_CTX_VECTOR_SCRATCH_OFFSET);
                    self.asm.ldr_q_uoff(0, X19, ymm_high_offset(reg));
                    self.asm
                        .str_q_uoff(0, X20, BLOCK_CTX_VECTOR_SCRATCH_OFFSET + 16);
                    self.wide_memory(
                        insn,
                        &operand,
                        write_u256_helper as *const () as u64,
                        write_aligned_u256_helper as *const () as u64,
                    );
                    self.guard(insn, completed);
                } else {
                    self.vector_store(insn, completed);
                }
            }
            // Register-to-register store form: the ModRM register is written.
            (_, Encoding::RmXmm, Some(RmOperand::Reg(target))) => {
                self.asm.ldr_q_uoff(0, X19, xmm_offset(reg));
                if wide {
                    self.asm.ldr_q_uoff(2, X19, ymm_high_offset(reg));
                }
                self.asm.str_q_uoff(0, X19, xmm_offset(target.index));
                if wide {
                    self.asm.str_q_uoff(2, X19, ymm_high_offset(target.index));
                } else {
                    self.clear_upper(target.index);
                }
            }
            // Loads and register moves.
            (Op::Movaps | Op::Movups | Op::Movdqa | Op::Movdqu, _, _) => {
                self.load_vex_source(insn, wide, completed);
                self.asm.str_q_uoff(1, X19, xmm_offset(reg));
                if wide {
                    self.asm.str_q_uoff(3, X19, ymm_high_offset(reg));
                } else {
                    self.clear_upper(reg);
                }
            }
            // Lane-wise operations: destination = op(VEX.vvvv, ModRM source).
            (op, _, _) => {
                let (Some((base, swapped)), Some(first)) = (neon_operation(op), vex.source) else {
                    return;
                };
                self.load_vex_source(insn, wide, completed);
                let asm = &mut *self.asm;
                asm.ldr_q_uoff(0, X19, xmm_offset(first));
                if wide {
                    asm.ldr_q_uoff(2, X19, ymm_high_offset(first));
                }
                // BIC is `Vn & !Vm`; VPANDN is `!first & source`.
                let (n, m) = if swapped { (1, 0) } else { (0, 1) };
                asm.neon3(base, 0, n, m);
                if wide {
                    asm.neon3(base, 2, n + 2, m + 2);
                }
                asm.str_q_uoff(0, X19, xmm_offset(reg));
                if wide {
                    asm.str_q_uoff(2, X19, ymm_high_offset(reg));
                } else {
                    self.clear_upper(reg);
                }
            }
        }
    }

    /// Reject non-finite or subnormal *active* input lanes using integer NEON
    /// masks. Signed zero is allowed; inactive scalar lanes never participate.
    fn fp_guard_operand(&mut self, vd: u8, double: bool, bytes: u8, fallback: &mut Vec<usize>) {
        let asm = &mut *self.asm;
        let size = if double { 1 << 22 } else { 0 };
        // Exponent zero and nonzero magnitude denotes a subnormal. An all-ones
        // exponent denotes infinity or NaN. The sign bit has no role here.
        asm.neon3(0x4e20_1c00, 5, vd, 3); // AND exponent
        asm.neon3(0x4ea0_9800 | size, 6, 5, 0); // CMEQ #0
        asm.neon3(0x4ea0_8c00 | size, 7, vd, 4); // CMTST magnitude
        asm.neon3(0x4e20_1c00, 6, 6, 7);
        asm.neon3(0x6ea0_8c00 | size, 5, 5, 3); // CMEQ all-ones exponent
        asm.neon3(0x4ea0_1c00, 6, 6, 5); // ORR
        asm.umov_fp_bits(X9, 6, bytes >= 8, 0);
        if bytes == 16 {
            asm.umov_fp_bits(X10, 6, true, 1);
            asm.orr_reg_64(X9, X9, X10);
        }
        fallback.push(asm.current_offset());
        asm.cbnz_64(X9, 0);
    }

    /// Packed VEX FMA, including alternating add/sub forms, full-width memory
    /// operands and both vector lengths. Inputs occupy disjoint host vectors;
    /// the exact product-add is committed only after every exception guard has
    /// accepted both halves.
    fn floating_point_vex_fused(
        &mut self,
        insn: &Insn,
        completed: usize,
        form: FpForm,
        shape: FusedShape,
    ) {
        let wide = insn.vex.is_some_and(|vex| vex.length == 32);
        let mut fallback = Vec::new();
        let mxcsr = std::mem::offset_of!(CpuState, mxcsr) as u32;
        let asm = &mut *self.asm;
        asm.ldr_uoff_32(X9, X19, mxcsr);
        asm.lsr_imm_64(X9, X9, 6);
        asm.load_imm_64(X10, 0x1f80 >> 6);
        asm.eor_reg_64(X9, X9, X10);
        fallback.push(asm.current_offset());
        asm.cbnz_64(X9, 0);
        asm.mrs_fpcr(X9);
        fallback.push(asm.current_offset());
        asm.cbnz_64(X9, 0);

        // Host vectors: destination V0/V2, ModRM source V1/V10 and VEX.vvvv
        // source V9/V11. Results are V8/V12, leaving V3-V7 for guard scratch.
        self.load_vex_source(insn, wide, completed);
        if wide {
            self.asm.neon3(NEON_ORR, 10, 3, 3);
        }
        let second = insn
            .vex
            .and_then(|vex| vex.source)
            .expect("FMA second source");
        let destination = insn.reg.index;
        self.asm.ldr_q_uoff(0, X19, xmm_offset(destination));
        self.asm.ldr_q_uoff(9, X19, xmm_offset(second));
        if wide {
            self.asm.ldr_q_uoff(2, X19, ymm_high_offset(destination));
            self.asm.ldr_q_uoff(11, X19, ymm_high_offset(second));
        }

        let (exponent, magnitude) = if form.double {
            (0x7ff0_0000_0000_0000, 0x7fff_ffff_ffff_ffff)
        } else {
            (0x7f80_0000, 0x7fff_ffff)
        };
        self.asm.load_imm_64(X9, exponent);
        self.asm.dup_fp_bits(3, X9, form.double);
        self.asm.load_imm_64(X9, magnitude);
        self.asm.dup_fp_bits(4, X9, form.double);
        for input in if wide {
            [0, 1, 2, 9, 10, 11].as_slice()
        } else {
            [0, 1, 9].as_slice()
        } {
            self.fp_guard_operand(*input, form.double, 16, &mut fallback);
        }

        self.asm.mrs_fpsr(X12);
        self.asm.msr_fpsr(XZR);
        let size = if form.double { 1 << 22 } else { 0 };
        for &(dest, third, second, out) in if wide {
            [(0, 1, 9, 8), (2, 10, 11, 12)].as_slice()
        } else {
            [(0, 1, 9, 8)].as_slice()
        } {
            let (a, b, c) = match shape.ordering {
                132 => (dest, third, second),
                213 => (second, dest, third),
                _ => (second, third, dest),
            };
            let negate = matches!(shape.form, FusedOperation::NegAdd | FusedOperation::NegSub);
            let subtract = matches!(shape.form, FusedOperation::Sub | FusedOperation::NegSub);
            let asm = &mut *self.asm;
            if negate {
                asm.load_imm_64(X9, if form.double { 1 << 63 } else { 1 << 31 });
                asm.dup_fp_bits(3, X9, form.double);
                asm.neon3(NEON_EOR, a, a, 3);
            }
            // For alternating forms the even lanes use the opposite add/sub
            // operation. Build the exact sign-flip mask for the addend lanes.
            let even_flip = subtract != shape.alternate;
            let odd_flip = subtract;
            if even_flip || odd_flip {
                let (low, high) = if form.double {
                    (
                        if even_flip { 1 << 63 } else { 0 },
                        if odd_flip { 1 << 63 } else { 0 },
                    )
                } else {
                    let pair = (if even_flip { 1 << 31 } else { 0 })
                        | (if odd_flip { 1 << 63 } else { 0 });
                    (pair, pair)
                };
                asm.load_imm_64(X9, low);
                asm.load_imm_64(X10, high);
                asm.fmov_d_from_x(4, X9);
                asm.ins_d1_from_x(4, X10);
                asm.neon3(NEON_EOR, c, c, 4);
            }
            asm.neon3(NEON_ORR, out, c, c);
            asm.neon3(0x4e20_cc00 | size, out, a, b); // FMLA
        }

        let asm = &mut *self.asm;
        asm.mrs_fpsr(X13);
        asm.msr_fpsr(X12);
        asm.load_imm_64(X10, !0x10);
        asm.and_reg_64(X9, X13, X10);
        fallback.push(asm.current_offset());
        asm.cbnz_64(X9, 0);
        let exact = asm.current_offset();
        asm.cbz_64(X13, 0);
        asm.load_imm_64(X9, if form.double { 1 << 52 } else { 1 << 23 });
        asm.dup_fp_bits(3, X9, form.double);
        asm.load_imm_64(
            X9,
            if form.double {
                0x7fff_ffff_ffff_ffff
            } else {
                0x7fff_ffff
            },
        );
        asm.dup_fp_bits(4, X9, form.double);
        asm.mov_reg_64(X11, XZR);
        for out in if wide {
            [8, 12].as_slice()
        } else {
            [8].as_slice()
        } {
            asm.neon3(0x4e20_1c00, 5, *out, 4);
            asm.neon3(0x6ea0_3c00 | size, 6, 3, 5);
            asm.neon3(0x4ea0_8c00 | size, 7, 5, 5);
            asm.neon3(0x4e20_1c00, 6, 6, 7);
            asm.umov_fp_bits(X9, 6, true, 0);
            asm.umov_fp_bits(X10, 6, true, 1);
            asm.orr_reg_64(X9, X9, X10);
            asm.orr_reg_64(X11, X11, X9);
        }
        fallback.push(asm.current_offset());
        asm.cbnz_64(X11, 0);
        let asm = &mut *self.asm;
        asm.add_reg_64(X13, X13, X13);
        asm.ldr_uoff_32(X9, X19, mxcsr);
        asm.orr_reg_32(X9, X9, X13);
        asm.str_uoff_32(X9, X19, mxcsr);
        asm.patch_cbz_64(exact, asm.current_offset() as i32 - exact as i32);

        self.asm.str_q_uoff(8, X19, xmm_offset(destination));
        if wide {
            self.asm.str_q_uoff(12, X19, ymm_high_offset(destination));
        } else {
            self.clear_upper(destination);
        }
        let done = self.asm.current_offset();
        self.asm.b(0);
        let slow = self.asm.current_offset();
        for branch in fallback {
            self.asm.patch_cbz_64(branch, slow as i32 - branch as i32);
        }
        self.call_semantics(insn, completed);
        let end = self.asm.current_offset();
        self.asm.patch_b(done, end as i32 - done as i32);
    }

    /// Scalar VEX arithmetic. Only the low scalar lane participates in the
    /// operation or its input guards; the upper destination lanes are copied
    /// bit-for-bit from VEX.vvvv after every exception decision is resolved.
    fn floating_point_vex_scalar(&mut self, insn: &Insn, completed: usize, form: FpForm) {
        let mut fallback = Vec::new();
        let mxcsr = std::mem::offset_of!(CpuState, mxcsr) as u32;
        {
            let asm = &mut *self.asm;
            asm.ldr_uoff_32(X9, X19, mxcsr);
            asm.lsr_imm_64(X9, X9, 6);
            asm.load_imm_64(X10, 0x1f80 >> 6);
            asm.eor_reg_64(X9, X9, X10);
            fallback.push(asm.current_offset());
            asm.cbnz_64(X9, 0);
            asm.mrs_fpcr(X9);
            fallback.push(asm.current_offset());
            asm.cbnz_64(X9, 0);
        }
        self.load_vector_source(insn, completed);
        let first = insn
            .vex
            .and_then(|vex| vex.source)
            .expect("scalar first source");
        let binary = !matches!(form.kind, FpKind::Sqrt);
        {
            let asm = &mut *self.asm;
            asm.ldr_q_uoff(0, X19, xmm_offset(first));
            let (exponent, magnitude) = if form.double {
                (0x7ff0_0000_0000_0000, 0x7fff_ffff_ffff_ffff)
            } else {
                (0x7f80_0000, 0x7fff_ffff)
            };
            asm.load_imm_64(X9, exponent);
            asm.dup_fp_bits(3, X9, form.double);
            asm.load_imm_64(X9, magnitude);
            asm.dup_fp_bits(4, X9, form.double);
        }
        self.fp_guard_operand(1, form.double, form.source_bytes, &mut fallback);
        if binary {
            self.fp_guard_operand(0, form.double, form.source_bytes, &mut fallback);
        }

        let size = if form.double { 1 << 22 } else { 0 };
        let arithmetic = matches!(
            form.kind,
            FpKind::Add | FpKind::Sub | FpKind::Mul | FpKind::Div | FpKind::Sqrt
        );
        {
            let asm = &mut *self.asm;
            if arithmetic {
                asm.mrs_fpsr(X12);
                asm.msr_fpsr(XZR);
            }
            use FpKind::*;
            match form.kind {
                Min | Max => {
                    let cmp_gt = 0x7ea0_e400 | size;
                    let (n, m) = if form.kind == Min { (1, 0) } else { (0, 1) };
                    asm.neon3(cmp_gt, 8, n, m);
                    asm.neon3(NEON_BSL, 8, 0, 1);
                }
                CompareMask => {
                    let cmp_eq = 0x5e20_e400 | size;
                    let cmp_gt = 0x7ea0_e400 | size;
                    let cmp_ge = 0x7e20_e400 | size;
                    match insn.imm & 7 {
                        0 => asm.neon3(cmp_eq, 8, 0, 1),
                        1 => asm.neon3(cmp_gt, 8, 1, 0),
                        2 => asm.neon3(cmp_ge, 8, 1, 0),
                        3 => asm.neon3(NEON_EOR, 8, 8, 8),
                        4 => {
                            asm.neon3(cmp_eq, 8, 0, 1);
                            asm.neon3(0x6e20_5800, 8, 8, 0);
                        }
                        5 => asm.neon3(cmp_ge, 8, 0, 1),
                        6 => asm.neon3(cmp_gt, 8, 0, 1),
                        _ => {
                            asm.neon3(NEON_EOR, 8, 8, 8);
                            asm.neon3(0x6e20_5800, 8, 8, 0);
                        }
                    }
                }
                _ => {
                    let base = match form.kind {
                        Add => 0x1e20_2800,
                        Sub => 0x1e20_3800,
                        Mul => 0x1e20_0800,
                        Div => 0x1e20_1800,
                        Sqrt => 0x1e21_c000,
                        _ => unreachable!("scalar floating-point operation"),
                    } | size;
                    let (n, m) = if form.kind == Sqrt { (1, 0) } else { (0, 1) };
                    asm.neon3(base, 8, n, m);
                }
            }
            if arithmetic {
                asm.mrs_fpsr(X13);
                asm.msr_fpsr(X12);
                asm.load_imm_64(X10, !0x10);
                asm.and_reg_64(X9, X13, X10);
                fallback.push(asm.current_offset());
                asm.cbnz_64(X9, 0);
                // Inexact tiny/minimum-normal scalar results have different
                // tininess timing on Arm and x86. Upper zero lanes cannot
                // satisfy the nonzero-magnitude half of this reduction.
                asm.load_imm_64(X9, if form.double { 1 << 52 } else { 1 << 23 });
                asm.dup_fp_bits(3, X9, form.double);
                asm.load_imm_64(
                    X9,
                    if form.double {
                        0x7fff_ffff_ffff_ffff
                    } else {
                        0x7fff_ffff
                    },
                );
                asm.dup_fp_bits(4, X9, form.double);
                asm.neon3(0x4e20_1c00, 5, 8, 4);
                asm.neon3(0x6ea0_3c00 | size, 6, 3, 5);
                asm.neon3(0x4ea0_8c00 | size, 7, 5, 5);
                asm.neon3(0x4e20_1c00, 6, 6, 7);
                asm.umov_fp_bits(X9, 6, form.double, 0);
                fallback.push(asm.current_offset());
                asm.cbnz_64(X9, 0);
                asm.add_reg_64(X13, X13, X13);
                asm.ldr_uoff_32(X9, X19, mxcsr);
                asm.orr_reg_32(X9, X9, X13);
                asm.str_uoff_32(X9, X19, mxcsr);
            }
            // Build a mask covering only the active scalar lane, then merge
            // the computed lane with every upper lane of the first source.
            asm.load_imm_64(
                X9,
                if form.double {
                    u64::MAX
                } else {
                    u64::from(u32::MAX)
                },
            );
            asm.fmov_d_from_x(9, X9);
            asm.neon3(NEON_BSL, 9, 8, 0);
        }
        let reg = insn.reg.index;
        self.asm.str_q_uoff(9, X19, xmm_offset(reg));
        self.clear_upper(reg);
        let done = self.asm.current_offset();
        self.asm.b(0);
        let slow = self.asm.current_offset();
        for branch in fallback {
            self.asm.patch_cbz_64(branch, slow as i32 - branch as i32);
        }
        self.call_semantics(insn, completed);
        let end = self.asm.current_offset();
        self.asm.patch_b(done, end as i32 - done as i32);
    }

    /// Packed VEX floating-point arithmetic. This is separate from the legacy
    /// destructive form because the first input is VEX.vvvv and a 256-bit
    /// instruction computes two independent NEON vectors. All inputs are read
    /// and all exception/tininess guards are resolved before either half is
    /// committed, so a slow-path interpreter execution still sees exact state.
    fn floating_point_vex_packed(&mut self, insn: &Insn, completed: usize, form: FpForm) {
        let wide = insn.vex.is_some_and(|vex| vex.length == 32);
        let mut fallback = Vec::new();
        let mxcsr = std::mem::offset_of!(CpuState, mxcsr) as u32;
        let asm = &mut *self.asm;
        asm.ldr_uoff_32(X9, X19, mxcsr);
        asm.lsr_imm_64(X9, X9, 6);
        asm.load_imm_64(X10, 0x1f80 >> 6);
        asm.eor_reg_64(X9, X9, X10);
        fallback.push(asm.current_offset());
        asm.cbnz_64(X9, 0);
        asm.mrs_fpcr(X9);
        fallback.push(asm.current_offset());
        asm.cbnz_64(X9, 0);

        // V1/V10 are the ModRM source halves. Copy the high half out of the
        // guard scratch range before checking operands.
        self.load_vex_source(insn, wide, completed);
        if wide {
            self.asm.neon3(NEON_ORR, 10, 3, 3);
        }
        let binary = !matches!(form.kind, FpKind::Sqrt);
        if binary {
            let first = insn
                .vex
                .and_then(|vex| vex.source)
                .expect("packed first source");
            self.asm.ldr_q_uoff(0, X19, xmm_offset(first));
            if wide {
                self.asm.ldr_q_uoff(9, X19, ymm_high_offset(first));
            }
        }

        // Reject every NaN, infinity and subnormal input. That conservative
        // domain lets the host IEEE instructions agree exactly with x86 for
        // the fast path; all subtle MXCSR priority cases stay shared.
        let (exponent, magnitude) = if form.double {
            (0x7ff0_0000_0000_0000, 0x7fff_ffff_ffff_ffff)
        } else {
            (0x7f80_0000, 0x7fff_ffff)
        };
        self.asm.load_imm_64(X9, exponent);
        self.asm.dup_fp_bits(3, X9, form.double);
        self.asm.load_imm_64(X9, magnitude);
        self.asm.dup_fp_bits(4, X9, form.double);
        self.fp_guard_operand(1, form.double, 16, &mut fallback);
        if binary {
            self.fp_guard_operand(0, form.double, 16, &mut fallback);
        }
        if wide {
            self.fp_guard_operand(10, form.double, 16, &mut fallback);
            if binary {
                self.fp_guard_operand(9, form.double, 16, &mut fallback);
            }
        }

        let size = if form.double { 1 << 22 } else { 0 };
        let cmp_eq = 0x4e20_e400 | size;
        let cmp_gt = 0x6ea0_e400 | size;
        let cmp_ge = 0x6e20_e400 | size;
        let arithmetic = matches!(
            form.kind,
            FpKind::Add
                | FpKind::Sub
                | FpKind::Mul
                | FpKind::Div
                | FpKind::Sqrt
                | FpKind::AddSub
                | FpKind::HAdd
                | FpKind::HSub
        );
        if arithmetic {
            self.asm.mrs_fpsr(X12);
            self.asm.msr_fpsr(XZR);
        }
        use FpKind::*;
        for &(first, second, out) in if wide {
            [(0, 1, 2), (9, 10, 8)].as_slice()
        } else {
            [(0, 1, 2)].as_slice()
        } {
            let asm = &mut *self.asm;
            match form.kind {
                Min | Max => {
                    let (n, m) = if form.kind == Min {
                        (second, first)
                    } else {
                        (first, second)
                    };
                    asm.neon3(cmp_gt, 7, n, m);
                    asm.neon3(NEON_BSL, 7, first, second);
                    asm.neon3(NEON_ORR, out, 7, 7);
                }
                CompareMask => match insn.imm & 7 {
                    0 => asm.neon3(cmp_eq, out, first, second),
                    1 => asm.neon3(cmp_gt, out, second, first),
                    2 => asm.neon3(cmp_ge, out, second, first),
                    3 => asm.neon3(NEON_EOR, out, out, out),
                    4 => {
                        asm.neon3(cmp_eq, out, first, second);
                        asm.neon3(0x6e20_5800, out, out, 0);
                    }
                    5 => asm.neon3(cmp_ge, out, first, second),
                    6 => asm.neon3(cmp_gt, out, first, second),
                    _ => {
                        asm.neon3(NEON_EOR, out, out, out);
                        asm.neon3(0x6e20_5800, out, out, 0);
                    }
                },
                HAdd => {
                    // FADDP pairs adjacent lanes of Vn in the low result half
                    // and of Vm in the high half, exactly the x86 horizontal
                    // layout with the first source in Vn.
                    asm.neon3(0x6e20_d400 | size, out, first, second);
                }
                HSub | AddSub => {
                    // x - y is bit-identical to x + (-y) in IEEE arithmetic,
                    // including every signed zero. Flip only the sign bits of
                    // the lanes that subtract, then use the plain or pairwise
                    // add. HSUB flips the odd lanes of both inputs; ADDSUB the
                    // even lanes of the second input only.
                    let (low, high) = match (form.kind, form.double) {
                        (HSub, true) => (0, 1 << 63),
                        (HSub, false) => (1 << 63, 1 << 63),
                        (_, true) => (1 << 63, 0),
                        (_, false) => (0x8000_0000, 0x8000_0000),
                    };
                    asm.load_imm_64(X9, low);
                    asm.load_imm_64(X10, high);
                    asm.fmov_d_from_x(7, X9);
                    asm.ins_d1_from_x(7, X10);
                    asm.neon3(NEON_EOR, second, second, 7);
                    if form.kind == HSub {
                        asm.neon3(NEON_EOR, first, first, 7);
                        asm.neon3(0x6e20_d400 | size, out, first, second);
                    } else {
                        asm.neon3(0x4e20_d400 | size, out, first, second);
                    }
                }
                _ => {
                    let base = match form.kind {
                        Add => 0x4e20_d400,
                        Sub => 0x4ea0_d400,
                        Mul => 0x6e20_dc00,
                        Div => 0x6e20_fc00,
                        Sqrt => 0x6ea1_f800,
                        _ => unreachable!("packed floating-point operation"),
                    } | size;
                    let (n, m) = if form.kind == Sqrt {
                        (second, 0)
                    } else {
                        (first, second)
                    };
                    asm.neon3(base, out, n, m);
                }
            }
        }
        if arithmetic {
            let asm = &mut *self.asm;
            asm.mrs_fpsr(X13);
            asm.msr_fpsr(X12);
            asm.load_imm_64(X10, !0x10);
            asm.and_reg_64(X9, X13, X10);
            fallback.push(asm.current_offset());
            asm.cbnz_64(X9, 0);
            // An inexact nonzero result at the tiny/normal boundary has
            // different tininess timing on the two ISAs. Detect it in either
            // destination half and leave the whole instruction to x86 semantics.
            asm.load_imm_64(X9, if form.double { 1 << 52 } else { 1 << 23 });
            asm.dup_fp_bits(3, X9, form.double);
            asm.load_imm_64(
                X9,
                if form.double {
                    0x7fff_ffff_ffff_ffff
                } else {
                    0x7fff_ffff
                },
            );
            asm.dup_fp_bits(4, X9, form.double);
            asm.mov_reg_64(X11, XZR);
            for out in if wide {
                [2, 8].as_slice()
            } else {
                [2].as_slice()
            } {
                asm.neon3(0x4e20_1c00, 5, *out, 4); // result magnitude
                asm.neon3(0x6ea0_3c00 | size, 6, 3, 5); // min-normal >= magnitude
                asm.neon3(0x4ea0_8c00 | size, 7, 5, 5); // nonzero magnitude
                asm.neon3(0x4e20_1c00, 6, 6, 7);
                asm.umov_fp_bits(X9, 6, true, 0);
                asm.umov_fp_bits(X10, 6, true, 1);
                asm.orr_reg_64(X9, X9, X10);
                asm.orr_reg_64(X11, X11, X9);
            }
            fallback.push(asm.current_offset());
            asm.cbnz_64(X11, 0);
            asm.add_reg_64(X13, X13, X13);
            asm.ldr_uoff_32(X9, X19, mxcsr);
            asm.orr_reg_32(X9, X9, X13);
            asm.str_uoff_32(X9, X19, mxcsr);
        }

        let reg = insn.reg.index;
        self.asm.str_q_uoff(2, X19, xmm_offset(reg));
        if wide {
            self.asm.str_q_uoff(8, X19, ymm_high_offset(reg));
        } else {
            self.clear_upper(reg);
        }
        let done = self.asm.current_offset();
        self.asm.b(0);
        let slow = self.asm.current_offset();
        for branch in fallback {
            self.asm.patch_cbz_64(branch, slow as i32 - branch as i32);
        }
        self.call_semantics(insn, completed);
        let end = self.asm.current_offset();
        self.asm.patch_b(done, end as i32 - done as i32);
    }

    /// VEX dot products. The multiplications of lanes the immediate does
    /// not select must raise no exception, so the input is masked bitwise
    /// before multiplying (finite times zero is exact) and the product is
    /// masked again for the exact positive-zero term x86 uses. The tree
    /// reduction order — pairs, then their sums — is exactly the pairwise
    /// FADDP sequence.
    fn dot_product_vector(&mut self, insn: &Insn, completed: usize) {
        let mut fallback = Vec::new();
        let mxcsr = std::mem::offset_of!(CpuState, mxcsr) as u32;
        {
            let asm = &mut *self.asm;
            asm.ldr_uoff_32(X9, X19, mxcsr);
            asm.lsr_imm_64(X9, X9, 6);
            asm.load_imm_64(X10, 0x1f80 >> 6);
            asm.eor_reg_64(X9, X9, X10);
            fallback.push(asm.current_offset());
            asm.cbnz_64(X9, 0);
            asm.mrs_fpcr(X9);
            fallback.push(asm.current_offset());
            asm.cbnz_64(X9, 0);
        }
        let double = insn.op == Op::Dppd;
        let wide = insn.vex.is_some_and(|vex| vex.length == 32);
        let lanes = if double { 2u32 } else { 4u32 };
        let imm = insn.imm;
        // Load the sources before any state decision: V1/V10 are the ModRM
        // operand halves, V0/V11 the VEX first-source halves.
        self.load_vex_source(insn, wide, completed);
        if wide {
            self.asm.neon3(NEON_ORR, 10, 3, 3);
        }
        let first = insn
            .vex
            .and_then(|vex| vex.source)
            .expect("dot product first source");
        self.asm.ldr_q_uoff(0, X19, xmm_offset(first));
        if wide {
            self.asm.ldr_q_uoff(11, X19, ymm_high_offset(first));
        }
        {
            let asm = &mut *self.asm;
            let (exponent, magnitude) = if double {
                (0x7ff0_0000_0000_0000, 0x7fff_ffff_ffff_ffff)
            } else {
                (0x7f80_0000, 0x7fff_ffff)
            };
            asm.load_imm_64(X9, exponent);
            asm.dup_fp_bits(3, X9, double);
            asm.load_imm_64(X9, magnitude);
            asm.dup_fp_bits(4, X9, double);
        }
        self.fp_guard_operand(1, double, 16, &mut fallback);
        self.fp_guard_operand(0, double, 16, &mut fallback);
        if wide {
            self.fp_guard_operand(10, double, 16, &mut fallback);
            self.fp_guard_operand(11, double, 16, &mut fallback);
        }
        let size = if double { 1 << 22 } else { 0 };
        // Lane masks baked from the immediate: qword q covers lanes 2q and
        // 2q+1 for singles or lane q for doubles.
        let lane_mask = |bit_base: u64, qword: u32| -> u64 {
            if double {
                if imm >> (bit_base as u32 + qword) & 1 != 0 {
                    u64::MAX
                } else {
                    0
                }
            } else {
                let low = if imm >> (bit_base as u32 + 2 * qword) & 1 != 0 {
                    0xffff_ffffu64
                } else {
                    0
                };
                let high = if imm >> (bit_base as u32 + 2 * qword + 1) & 1 != 0 {
                    0xffff_ffffu64
                } else {
                    0
                };
                low | high << 32
            }
        };
        let emit_mask = |asm: &mut Arm64Assembler, vd: u8, bit_base: u64| {
            asm.load_imm_64(X9, lane_mask(bit_base, 0));
            asm.load_imm_64(X10, lane_mask(bit_base, 1));
            asm.fmov_d_from_x(vd, X9);
            asm.ins_d1_from_x(vd, X10);
        };
        let all_selected =
            |bit_base: u64| (0..lanes).all(|lane| imm >> (bit_base as u32 + lane) & 1 != 0);
        {
            let asm = &mut *self.asm;
            asm.mrs_fpsr(X12);
            asm.msr_fpsr(XZR);
            // Each 128-bit half evaluates the same immediate independently.
            // Products and pair sums are copied aside in V8/V13 and V9/V14
            // for the denormal boundary scan; the results land in V2/V12.
            // The multiply mask is rebuilt in every half because the result
            // mask reuses the same scratch register.
            for &(first_h, second_h, out, products, intermediates) in if wide {
                [(0u8, 1u8, 2u8, 8u8, 9u8), (11, 10, 12, 13, 14)].as_slice()
            } else {
                [(0u8, 1u8, 2u8, 8u8, 9u8)].as_slice()
            } {
                // Mask the second input before multiplying so unselected
                // lanes compute finite times zero, which is exact and cannot
                // raise; then mask the products again for x86's exact
                // positive-zero terms.
                if !all_selected(4) {
                    emit_mask(asm, 7, 4);
                    asm.neon3(0x4e20_1c00, second_h, second_h, 7);
                }
                asm.neon3(0x6e20_dc00 | size, out, first_h, second_h); // FMUL
                if !all_selected(4) {
                    asm.neon3(0x4e20_1c00, out, out, 7);
                }
                asm.neon3(NEON_ORR, products, out, out);
                if double {
                    asm.neon3(0x6e60_d400, out, out, out); // FADDP.2D lane 0
                    asm.neon3(0x4e08_0400, out, out, 0); // broadcast lane 0
                } else {
                    asm.neon3(0x6e20_d400, out, out, out); // pair sums
                    asm.neon3(NEON_ORR, intermediates, out, out);
                    asm.neon3(0x6e20_d400, out, out, out); // lane 0 total
                    asm.neon3(0x4e04_0400, out, out, 0); // broadcast lane 0
                }
                if !all_selected(0) {
                    emit_mask(asm, 7, 0);
                    asm.neon3(0x4e20_1c00, out, out, 7);
                }
            }
        }
        // Exception epilogue: non-inexact bits and inexact results at the
        // tininess boundary of either the products, the intermediate pair
        // sums or the total leave the instruction to the shared semantics.
        let asm = &mut *self.asm;
        asm.mrs_fpsr(X13);
        asm.msr_fpsr(X12);
        asm.load_imm_64(X10, !0x10);
        asm.and_reg_64(X9, X13, X10);
        fallback.push(asm.current_offset());
        asm.cbnz_64(X9, 0);
        // Denormal intermediates raise the x86 denormal-operand exception,
        // which the host cannot reproduce, so the boundary scan is
        // unconditional rather than inexact-only. Anything nonzero at or
        // below the minimum normal magnitude in the products, the pair sums
        // or the total leaves the instruction to the shared semantics.
        asm.load_imm_64(X9, if double { 1 << 52 } else { 1 << 23 });
        asm.dup_fp_bits(3, X9, double);
        asm.load_imm_64(
            X9,
            if double {
                0x7fff_ffff_ffff_ffff
            } else {
                0x7fff_ffff
            },
        );
        asm.dup_fp_bits(4, X9, double);
        asm.mov_reg_64(X11, XZR);
        for out in if double {
            [8u8, 2].as_slice()
        } else if wide {
            [8u8, 13, 9, 14, 2, 12].as_slice()
        } else {
            [8u8, 9, 2].as_slice()
        } {
            asm.neon3(0x4e20_1c00, 5, *out, 4);
            asm.neon3(0x6ea0_3c00 | size, 6, 3, 5);
            asm.neon3(0x4ea0_8c00 | size, 7, 5, 5);
            asm.neon3(0x4e20_1c00, 6, 6, 7);
            asm.umov_fp_bits(X9, 6, true, 0);
            asm.umov_fp_bits(X10, 6, true, 1);
            asm.orr_reg_64(X9, X9, X10);
            asm.orr_reg_64(X11, X11, X9);
        }
        fallback.push(asm.current_offset());
        asm.cbnz_64(X11, 0);
        let exact = asm.current_offset();
        asm.cbz_64(X13, 0);
        asm.add_reg_64(X13, X13, X13);
        asm.ldr_uoff_32(X9, X19, mxcsr);
        asm.orr_reg_32(X9, X9, X13);
        asm.str_uoff_32(X9, X19, mxcsr);
        asm.patch_cbz_64(exact, asm.current_offset() as i32 - exact as i32);
        self.asm.str_q_uoff(2, X19, xmm_offset(insn.reg.index));
        if wide {
            self.asm
                .str_q_uoff(12, X19, ymm_high_offset(insn.reg.index));
        } else {
            self.clear_upper(insn.reg.index);
        }
        let done = self.asm.current_offset();
        self.asm.b(0);
        let slow = self.asm.current_offset();
        for branch in fallback {
            self.asm.patch_cbz_64(branch, slow as i32 - branch as i32);
        }
        self.call_semantics(insn, completed);
        let end = self.asm.current_offset();
        self.asm.patch_b(done, end as i32 - done as i32);
    }

    /// VEX conversion forms on the masked round-to-nearest host domain.
    /// Widening and integer-input conversions are exact; narrowing and
    /// float-to-integer conversions track FPSR like the arithmetic epilogue.
    /// Float-to-integer forms pre-check the input range because x86 produces
    /// the integer indefinite value where the host saturates. NaN, infinity
    /// and subnormal floating-point inputs keep the shared semantics.
    fn convert_vector(&mut self, insn: &Insn, completed: usize) {
        let mut fallback = Vec::new();
        let mxcsr = std::mem::offset_of!(CpuState, mxcsr) as u32;
        {
            let asm = &mut *self.asm;
            asm.ldr_uoff_32(X9, X19, mxcsr);
            asm.lsr_imm_64(X9, X9, 6);
            asm.load_imm_64(X10, 0x1f80 >> 6);
            asm.eor_reg_64(X9, X9, X10);
            fallback.push(asm.current_offset());
            asm.cbnz_64(X9, 0);
            asm.mrs_fpcr(X9);
            fallback.push(asm.current_offset());
            asm.cbnz_64(X9, 0);
        }
        let vex = insn.vex.expect("VEX conversion form");
        let wide = vex.length == 32;
        let destination = insn.reg.index;
        let mut fpsr_tracked = false;
        // Every result is computed in scratch registers first. Nothing
        // architectural is written until the exception epilogue has accepted
        // the fast path, so a tininess or saturation fallback re-executes the
        // shared semantics with the original inputs even when the destination
        // aliases a source.
        match insn.op {
            Op::Cvtps2pd | Op::Cvtdq2pd => {
                // Widening: exact for every finite input. The integer form
                // cannot raise at all; the float form only needs the NaN and
                // conservative subnormal input guards.
                self.load_vector_source(insn, completed);
                if insn.op == Op::Cvtps2pd {
                    {
                        let asm = &mut *self.asm;
                        asm.load_imm_64(X9, 0x7f80_0000);
                        asm.dup_fp_bits(3, X9, false);
                        asm.load_imm_64(X9, 0x7fff_ffff);
                        asm.dup_fp_bits(4, X9, false);
                    }
                    self.fp_guard_operand(1, false, if wide { 16 } else { 8 }, &mut fallback);
                }
                let asm = &mut *self.asm;
                for half in 0..if wide { 2 } else { 1 } {
                    let (input, out) = if half == 0 { (1, 2) } else { (10, 12) };
                    if half != 0 {
                        // The high output converts lanes two and three of the
                        // low xmm source; move them into the low half first.
                        asm.ext_vector(input, 1, 1, 8);
                    }
                    if insn.op == Op::Cvtps2pd {
                        asm.neon3(0x0e61_7800, out, input, 0); // FCVTL.2D
                    } else {
                        asm.neon3(NEON_SXTL | 32 << 16, out, input, 0);
                        asm.neon3(0x4e61_d800, out, out, 0); // SCVTF.2D
                    }
                }
            }
            Op::Cvtdq2ps => {
                // Same-width integer input: exact conversion of every bit
                // pattern, rounded only for large magnitudes. Inexactness is
                // the only possible exception and FPSR reports it directly.
                self.load_vex_source(insn, wide, completed);
                fpsr_tracked = true;
                let asm = &mut *self.asm;
                asm.mrs_fpsr(X12);
                asm.msr_fpsr(XZR);
                asm.neon3(0x4e21_d800, 2, 1, 0); // SCVTF.4S
                if wide {
                    asm.neon3(0x4e21_d800, 12, 3, 0);
                }
            }
            Op::Cvtpd2ps => {
                // Narrowing float conversion. FCVTN writes the low result
                // half, FCVTN2 the high one of the joined xmm destination.
                self.load_vex_source(insn, wide, completed);
                if wide {
                    self.asm.neon3(NEON_ORR, 10, 3, 3);
                }
                {
                    let asm = &mut *self.asm;
                    asm.load_imm_64(X9, 0x7ff0_0000_0000_0000);
                    asm.dup_fp_bits(3, X9, true);
                    asm.load_imm_64(X9, 0x7fff_ffff_ffff_ffff);
                    asm.dup_fp_bits(4, X9, true);
                }
                self.fp_guard_operand(1, true, 16, &mut fallback);
                if wide {
                    self.fp_guard_operand(10, true, 16, &mut fallback);
                }
                fpsr_tracked = true;
                let asm = &mut *self.asm;
                asm.mrs_fpsr(X12);
                asm.msr_fpsr(XZR);
                asm.neon3(0x0e61_6800, 2, 1, 0); // FCVTN.2S
                if wide {
                    asm.neon3(0x4e61_6800, 2, 10, 0); // FCVTN2.4S
                }
            }
            Op::Cvtps2dq | Op::Cvttps2dq | Op::Cvtpd2dq | Op::Cvttpd2dq => {
                // Float to signed dword. The host saturates out-of-range
                // results where x86 writes the integer indefinite value, so
                // any lane at or beyond the conversion bound falls back. For
                // round-to-nearest double inputs the bound excludes the tie
                // that would round out of range; single inputs are sparse
                // enough near 2^31 that the power-of-two bound is exact.
                let double = matches!(insn.op, Op::Cvtpd2dq | Op::Cvttpd2dq);
                let truncating = matches!(insn.op, Op::Cvttps2dq | Op::Cvttpd2dq);
                self.load_vex_source(insn, wide, completed);
                if wide {
                    self.asm.neon3(NEON_ORR, 10, 3, 3);
                }
                {
                    let asm = &mut *self.asm;
                    let (exponent, magnitude) = if double {
                        (0x7ff0_0000_0000_0000, 0x7fff_ffff_ffff_ffff)
                    } else {
                        (0x7f80_0000, 0x7fff_ffff)
                    };
                    asm.load_imm_64(X9, exponent);
                    asm.dup_fp_bits(3, X9, double);
                    asm.load_imm_64(X9, magnitude);
                    asm.dup_fp_bits(4, X9, double);
                }
                self.fp_guard_operand(1, double, 16, &mut fallback);
                if wide {
                    self.fp_guard_operand(10, double, 16, &mut fallback);
                }
                {
                    let asm = &mut *self.asm;
                    // Conversion bound in the input format: magnitude must be
                    // strictly below it in every lane.
                    let bound = if double {
                        if truncating {
                            2147483648.0f64
                        } else {
                            2147483647.5f64
                        }
                    } else {
                        2147483648.0f32 as f64
                    };
                    if double {
                        asm.load_imm_64(X9, bound.to_bits());
                        asm.fmov_d_from_x(7, X9);
                        asm.ins_d1_from_x(7, X9);
                    } else {
                        asm.load_imm_64(X9, (bound as f32).to_bits() as u64);
                        asm.dup_fp_bits(7, X9, false);
                    }
                    for input in if wide {
                        [1u8, 10].as_slice()
                    } else {
                        [1u8].as_slice()
                    } {
                        asm.neon3(0x4e20_1c00, 5, *input, 4); // magnitude
                        asm.neon3(if double { 0x6e60_e400 } else { 0x6e20_e400 }, 5, 5, 7); // FCMGE magnitude >= bound
                        asm.umov_fp_bits(X9, 5, true, 0);
                        asm.umov_fp_bits(X10, 5, true, 1);
                        asm.orr_reg_64(X9, X9, X10);
                        fallback.push(asm.current_offset());
                        asm.cbnz_64(X9, 0);
                    }
                }
                fpsr_tracked = true;
                let asm = &mut *self.asm;
                asm.mrs_fpsr(X12);
                asm.msr_fpsr(XZR);
                let cvt = if truncating {
                    if double { 0x4ee1_b800 } else { 0x4ea1_b800 } // FCVTZS
                } else if double {
                    0x4e61_a800 // FCVTNS.2D
                } else {
                    0x4e21_a800 // FCVTNS.4S
                };
                if double {
                    // Convert each half, then narrow the in-range qword
                    // integers to dwords. Results stay in V2/V12 until the
                    // exception epilogue accepts them.
                    for &(input, out) in if wide {
                        [(1u8, 2u8), (10, 12)].as_slice()
                    } else {
                        [(1u8, 2u8)].as_slice()
                    } {
                        asm.neon3(cvt, out, input, 0);
                        asm.neon3(0x0ea1_2800, out, out, 0); // XTN.2S
                    }
                } else {
                    asm.neon3(cvt, 2, 1, 0);
                    if wide {
                        asm.neon3(cvt, 12, 10, 0);
                    }
                }
            }
            Op::Cvtss2sd | Op::Cvtsd2ss => {
                // Scalar width change merged into a bitwise copy of the first
                // source, exactly like the scalar rounding merge.
                self.load_vector_source(insn, completed);
                let source_double = insn.op == Op::Cvtsd2ss;
                {
                    let asm = &mut *self.asm;
                    let (exponent, magnitude) = if source_double {
                        (0x7ff0_0000_0000_0000, 0x7fff_ffff_ffff_ffff)
                    } else {
                        (0x7f80_0000, 0x7fff_ffff)
                    };
                    asm.load_imm_64(X9, exponent);
                    asm.dup_fp_bits(3, X9, source_double);
                    asm.load_imm_64(X9, magnitude);
                    asm.dup_fp_bits(4, X9, source_double);
                }
                self.fp_guard_operand(
                    1,
                    source_double,
                    if source_double { 8 } else { 4 },
                    &mut fallback,
                );
                fpsr_tracked = source_double;
                let first = vex.source.expect("scalar conversion first source");
                let asm = &mut *self.asm;
                if source_double {
                    asm.mrs_fpsr(X12);
                    asm.msr_fpsr(XZR);
                    asm.neon3(0x1e62_4000, 2, 1, 0); // FCVT S, D
                } else {
                    asm.neon3(0x1e22_c000, 2, 1, 0); // FCVT D, S
                }
                asm.ldr_q_uoff(0, X19, xmm_offset(first));
                // The merge covers the converted lane in the destination
                // format: 64 bits when widening to double, 32 when narrowing
                // to single.
                asm.load_imm_64(
                    X9,
                    if insn.op == Op::Cvtss2sd {
                        u64::MAX
                    } else {
                        0xffff_ffff
                    },
                );
                asm.fmov_d_from_x(4, X9);
                asm.neon3(NEON_ORR, 6, 4, 4);
                asm.neon3(NEON_BSL, 6, 2, 0);
                asm.neon3(NEON_ORR, 2, 6, 6);
            }
            Op::Cvtsi2ss | Op::Cvtsi2sd => {
                // Signed integer to the low scalar lane, merged with the
                // first source. The host converts W or X directly with the
                // same signedness as x86.
                let double = insn.op == Op::Cvtsi2sd;
                self.load_rm(X9, insn, completed);
                fpsr_tracked = true;
                let first = vex.source.expect("integer conversion first source");
                let asm = &mut *self.asm;
                asm.mrs_fpsr(X12);
                asm.msr_fpsr(XZR);
                let base = match (double, insn.size) {
                    (false, 8) => 0x9e22_0000, // SCVTF S, X
                    (false, _) => 0x1e22_0000, // SCVTF S, W
                    (true, 8) => 0x9e62_0000,  // SCVTF D, X
                    (true, _) => 0x1e62_0000,  // SCVTF D, W
                };
                asm.neon3(base, 2, 9, 0);
                asm.ldr_q_uoff(0, X19, xmm_offset(first));
                asm.load_imm_64(X9, if double { u64::MAX } else { 0xffff_ffff });
                asm.fmov_d_from_x(4, X9);
                asm.neon3(NEON_ORR, 6, 4, 4);
                asm.neon3(NEON_BSL, 6, 2, 0);
                asm.neon3(NEON_ORR, 2, 6, 6);
            }
            Op::Cvtss2si | Op::Cvtsd2si | Op::Cvttss2si | Op::Cvttsd2si => {
                // Scalar float to a general register. Same saturation caveat
                // as the packed form, with the bound scaled for a 64-bit
                // destination. The converted value waits in X14 until the
                // exception epilogue has accepted it.
                let source_double = matches!(insn.op, Op::Cvtsd2si | Op::Cvttsd2si);
                let truncating = matches!(insn.op, Op::Cvttss2si | Op::Cvttsd2si);
                self.load_vector_source(insn, completed);
                {
                    let asm = &mut *self.asm;
                    let (exponent, magnitude) = if source_double {
                        (0x7ff0_0000_0000_0000, 0x7fff_ffff_ffff_ffff)
                    } else {
                        (0x7f80_0000, 0x7fff_ffff)
                    };
                    asm.load_imm_64(X9, exponent);
                    asm.dup_fp_bits(3, X9, source_double);
                    asm.load_imm_64(X9, magnitude);
                    asm.dup_fp_bits(4, X9, source_double);
                }
                self.fp_guard_operand(
                    1,
                    source_double,
                    if source_double { 8 } else { 4 },
                    &mut fallback,
                );
                {
                    let asm = &mut *self.asm;
                    let wide_gpr = insn.size == 8;
                    let bound = if wide_gpr {
                        9223372036854775808.0f64
                    } else if truncating {
                        2147483648.0f64
                    } else {
                        2147483647.5f64
                    };
                    if source_double {
                        asm.load_imm_64(X9, bound.to_bits());
                        asm.fmov_d_from_x(7, X9);
                    } else {
                        asm.load_imm_64(X9, (bound as f32).to_bits() as u64);
                        asm.fmov_d_from_x(7, X9);
                    }
                    asm.neon3(0x4e20_1c00, 5, 1, 4); // magnitude
                    asm.neon3(
                        if source_double {
                            0x6e60_e400
                        } else {
                            0x6e20_e400
                        },
                        5,
                        5,
                        7,
                    );
                    asm.umov_fp_bits(X9, 5, source_double, 0);
                    fallback.push(asm.current_offset());
                    asm.cbnz_64(X9, 0);
                }
                fpsr_tracked = true;
                let asm = &mut *self.asm;
                asm.mrs_fpsr(X12);
                asm.msr_fpsr(XZR);
                let base = match (truncating, insn.size == 8) {
                    (true, true) => 0x9e38_0000,   // FCVTZS X
                    (true, false) => 0x1e38_0000,  // FCVTZS W
                    (false, true) => 0x9e20_0000,  // FCVTNS X
                    (false, false) => 0x1e20_0000, // FCVTNS W
                } | if source_double { 0x40_0000 } else { 0 };
                asm.neon3(base, 14, 1, 0);
            }
            _ => unreachable!("not a conversion form"),
        }
        if fpsr_tracked {
            let narrowing_float = matches!(insn.op, Op::Cvtpd2ps | Op::Cvtsd2ss);
            let asm = &mut *self.asm;
            asm.mrs_fpsr(X13);
            asm.msr_fpsr(X12);
            // ARM's IXC bit 4 shifts to x86's precision bit 5. Every other
            // exception bit disagrees with the x86 exception model on this
            // domain, so those cases return to the shared semantics.
            asm.load_imm_64(X10, !0x10);
            asm.and_reg_64(X9, X13, X10);
            fallback.push(asm.current_offset());
            asm.cbnz_64(X9, 0);
            let exact = asm.current_offset();
            asm.cbz_64(X13, 0);
            if narrowing_float {
                // Narrowing can produce a result at the subnormal boundary,
                // where x86 detects tininess before rounding and the host
                // after it. Any nonzero inexact result at or below the single
                // minimum normal magnitude leaves the instruction to x86.
                asm.load_imm_64(X9, 1 << 23);
                asm.dup_fp_bits(3, X9, false);
                asm.load_imm_64(X9, 0x7fff_ffff);
                asm.dup_fp_bits(4, X9, false);
                asm.neon3(0x4e20_1c00, 5, 2, 4); // result magnitude
                asm.neon3(0x6ea0_3c00, 6, 3, 5); // min normal >= magnitude
                asm.neon3(0x4ea0_8c00, 7, 5, 5); // nonzero magnitude
                asm.neon3(0x4e20_1c00, 6, 6, 7);
                asm.umov_fp_bits(X9, 6, true, 0);
                if insn.op == Op::Cvtpd2ps {
                    asm.umov_fp_bits(X10, 6, true, 1);
                    asm.orr_reg_64(X9, X9, X10);
                }
                fallback.push(asm.current_offset());
                asm.cbnz_64(X9, 0);
            }
            asm.add_reg_64(X13, X13, X13);
            asm.ldr_uoff_32(X9, X19, mxcsr);
            asm.orr_reg_32(X9, X9, X13);
            asm.str_uoff_32(X9, X19, mxcsr);
            asm.patch_cbz_64(exact, asm.current_offset() as i32 - exact as i32);
        }
        // The exception decision is final: commit the computed results.
        match insn.op {
            Op::Cvtps2pd | Op::Cvtdq2pd | Op::Cvtdq2ps | Op::Cvtps2dq | Op::Cvttps2dq => {
                self.asm.str_q_uoff(2, X19, xmm_offset(destination));
                if wide {
                    self.asm.str_q_uoff(12, X19, ymm_high_offset(destination));
                }
            }
            Op::Cvtpd2ps => {
                self.asm.str_q_uoff(2, X19, xmm_offset(destination));
            }
            Op::Cvtpd2dq | Op::Cvttpd2dq => {
                self.asm.umov_fp_bits(X9, 2, true, 0);
                self.asm.str_uoff_64(X9, X19, xmm_offset(destination));
                if wide {
                    self.asm.umov_fp_bits(X9, 12, true, 0);
                } else {
                    self.asm.mov_reg_64(X9, XZR);
                }
                self.asm.str_uoff_64(X9, X19, xmm_offset(destination) + 8);
            }
            Op::Cvtss2sd | Op::Cvtsd2ss | Op::Cvtsi2ss | Op::Cvtsi2sd => {
                self.asm.str_q_uoff(2, X19, xmm_offset(destination));
            }
            Op::Cvtss2si | Op::Cvtsd2si | Op::Cvttss2si | Op::Cvttsd2si => {
                self.store_reg(insn.reg, insn.size, X14);
            }
            _ => unreachable!("not a conversion form"),
        }
        if !matches!(
            insn.op,
            Op::Cvtss2si | Op::Cvtsd2si | Op::Cvttss2si | Op::Cvttsd2si
        ) && (!wide
            || matches!(
                insn.op,
                Op::Cvtpd2ps
                    | Op::Cvtpd2dq
                    | Op::Cvttpd2dq
                    | Op::Cvtss2sd
                    | Op::Cvtsd2ss
                    | Op::Cvtsi2ss
                    | Op::Cvtsi2sd
            ))
        {
            self.clear_upper(destination);
        }
        let done = self.asm.current_offset();
        self.asm.b(0);
        let slow = self.asm.current_offset();
        for branch in fallback {
            self.asm.patch_cbz_64(branch, slow as i32 - branch as i32);
        }
        self.call_semantics(insn, completed);
        let end = self.asm.current_offset();
        self.asm.patch_b(done, end as i32 - done as i32);
    }

    /// VEX ROUND forms on the masked round-to-nearest host domain. Immediate
    /// rounding modes map to their FRINT variant; an immediate that selects
    /// MXCSR is round-to-nearest here because every non-default control word
    /// falls back. NaN, infinity and subnormal inputs keep the shared
    /// semantics, as does any non-default host or guest control state. The
    /// precision status bit is set from a bitwise input/output comparison
    /// unless the immediate suppresses it.
    fn round_vector(&mut self, insn: &Insn, completed: usize) {
        let scalar = matches!(insn.op, Op::Roundss | Op::Roundsd);
        let double = matches!(insn.op, Op::Roundpd | Op::Roundsd);
        let vex = insn.vex.expect("VEX round form");
        let wide = !scalar && vex.length == 32;
        let destination = insn.reg.index;
        let mut fallback = Vec::new();
        let mxcsr = std::mem::offset_of!(CpuState, mxcsr) as u32;
        {
            let asm = &mut *self.asm;
            asm.ldr_uoff_32(X9, X19, mxcsr);
            asm.lsr_imm_64(X9, X9, 6);
            asm.load_imm_64(X10, 0x1f80 >> 6);
            asm.eor_reg_64(X9, X9, X10);
            fallback.push(asm.current_offset());
            asm.cbnz_64(X9, 0);
            asm.mrs_fpcr(X9);
            fallback.push(asm.current_offset());
            asm.cbnz_64(X9, 0);
        }
        if scalar {
            self.load_vector_source(insn, completed);
        } else {
            self.load_vex_source(insn, wide, completed);
        }
        {
            let asm = &mut *self.asm;
            if wide {
                asm.neon3(NEON_ORR, 10, 3, 3); // high input half to V10
            }
            let (exponent, magnitude) = if double {
                (0x7ff0_0000_0000_0000, 0x7fff_ffff_ffff_ffff)
            } else {
                (0x7f80_0000, 0x7fff_ffff)
            };
            asm.load_imm_64(X9, exponent);
            asm.dup_fp_bits(3, X9, double);
            asm.load_imm_64(X9, magnitude);
            asm.dup_fp_bits(4, X9, double);
        }
        let guard_bytes = if scalar {
            if double { 8 } else { 4 }
        } else {
            16
        };
        self.fp_guard_operand(1, double, guard_bytes, &mut fallback);
        if wide {
            self.fp_guard_operand(10, double, 16, &mut fallback);
        }
        {
            let asm = &mut *self.asm;
            // imm[2] clear uses imm[1:0]: nearest, floor, ceil, truncate. A set
            // bit selects MXCSR, which the fast-path guard has already pinned
            // to round-to-nearest.
            let mode = if insn.imm & 4 != 0 { 0 } else { insn.imm & 3 };
            let base = match mode {
                0 => 0x4e21_8800, // FRINTN
                1 => 0x4e21_9800, // FRINTM
                2 => 0x4ea1_8800, // FRINTP
                _ => 0x4ea1_9800, // FRINTZ
            } | if double { 1 << 22 } else { 0 };
            asm.neon3(base, 2, 1, 0);
            if wide {
                asm.neon3(base, 12, 10, 0);
            }
            // Bitwise input/output difference. The operation can only change a
            // finite guarded input by rounding it, so any unequal bit means the
            // result is inexact. Signed zero and already-integral inputs compare
            // equal because FRINT preserves both bit patterns.
            asm.mov_reg_64(X11, XZR);
            if scalar {
                asm.umov_fp_bits(X9, 1, double, 0);
                asm.umov_fp_bits(X10, 2, double, 0);
                asm.eor_reg_64(X11, X9, X10);
            } else {
                for &(input, out) in if wide {
                    [(1u8, 2u8), (10, 12)].as_slice()
                } else {
                    [(1u8, 2u8)].as_slice()
                } {
                    for lane in 0..2 {
                        asm.umov_fp_bits(X9, input, true, lane);
                        asm.umov_fp_bits(X10, out, true, lane);
                        asm.eor_reg_64(X9, X9, X10);
                        asm.orr_reg_64(X11, X11, X9);
                    }
                }
            }
            // imm[3] suppresses the precision exception when set.
            if insn.imm & 8 == 0 {
                let skip = asm.current_offset();
                asm.cbz_64(X11, 0);
                asm.load_imm_64(X9, 0x20);
                asm.ldr_uoff_32(X10, X19, mxcsr);
                asm.orr_reg_32(X9, X9, X10);
                asm.str_uoff_32(X9, X19, mxcsr);
                let after = asm.current_offset();
                asm.patch_cbz_64(skip, after as i32 - skip as i32);
            }
            if scalar {
                // The low lane is the rounded source; the rest of the xmm
                // destination is copied bit-for-bit from the first source.
                let first = vex.source.expect("scalar round first source");
                asm.ldr_q_uoff(0, X19, xmm_offset(first));
                asm.load_imm_64(X9, if double { u64::MAX } else { 0xffff_ffff });
                asm.fmov_d_from_x(4, X9);
                asm.neon3(NEON_ORR, 6, 4, 4);
                asm.neon3(NEON_BSL, 6, 2, 0);
                asm.neon3(NEON_ORR, 2, 6, 6);
            }
            asm.str_q_uoff(2, X19, xmm_offset(destination));
            if wide {
                asm.str_q_uoff(12, X19, ymm_high_offset(destination));
            }
        }
        if !wide {
            self.clear_upper(destination);
        }
        let done = self.asm.current_offset();
        self.asm.b(0);
        let slow = self.asm.current_offset();
        for branch in fallback {
            self.asm.patch_cbz_64(branch, slow as i32 - branch as i32);
        }
        self.call_semantics(insn, completed);
        let end = self.asm.current_offset();
        self.asm.patch_b(done, end as i32 - done as i32);
    }

    /// Guard FPCR/MXCSR and inputs before executing host floating point. The
    /// common masked round-to-nearest domain uses the IEEE ARM instructions.
    /// The shared semantics handles every other case, before any guest state
    /// is changed. In particular MXCSR denormal, NaN and exception priorities
    /// are kept on that path. Checked memory loads retain the normal fault guard.
    fn floating_point(&mut self, insn: &Insn, completed: usize, form: FpForm) {
        if insn.vex.is_some() && !matches!(form.kind, FpKind::Fused(_) | FpKind::CompareFlags) {
            if form.scalar {
                return self.floating_point_vex_scalar(insn, completed, form);
            }
            return self.floating_point_vex_packed(insn, completed, form);
        }
        if let FpKind::Fused(shape) = form.kind
            && !shape.scalar
        {
            return self.floating_point_vex_fused(insn, completed, form, shape);
        }
        let mut fallback = Vec::new();
        let mxcsr = std::mem::offset_of!(CpuState, mxcsr) as u32;
        let asm = &mut *self.asm;
        asm.ldr_uoff_32(X9, X19, mxcsr);
        asm.lsr_imm_64(X9, X9, 6); // Ignore only the sticky exception bits.
        asm.load_imm_64(X10, 0x1f80 >> 6);
        asm.eor_reg_64(X9, X9, X10);
        fallback.push(asm.current_offset());
        asm.cbnz_64(X9, 0);
        asm.mrs_fpcr(X9);
        fallback.push(asm.current_offset());
        asm.cbnz_64(X9, 0);

        let destination = xmm_offset(insn.reg.index);
        let integer = form.kind == FpKind::FromInteger;
        if integer && form.scalar {
            self.load_rm(X9, insn, completed);
        } else {
            self.load_vector_source(insn, completed);
        }
        // Every integer bit pattern is a valid source, and only the source
        // participates in integer-to-float conversion. FP inputs still need
        // the finite/normal/zero guard before execution.
        if !integer {
            let asm = &mut *self.asm;
            asm.ldr_q_uoff(0, X19, destination);
            let source_double = if form.kind == FpKind::Convert {
                !form.double
            } else {
                form.double
            };
            let (exponent, magnitude) = if source_double {
                (0x7ff0_0000_0000_0000, 0x7fff_ffff_ffff_ffff)
            } else {
                (0x7f80_0000, 0x7fff_ffff)
            };
            asm.load_imm_64(X9, exponent);
            asm.dup_fp_bits(3, X9, source_double);
            asm.load_imm_64(X9, magnitude);
            asm.dup_fp_bits(4, X9, source_double);
            self.fp_guard_operand(1, source_double, form.source_bytes, &mut fallback);
            if !matches!(form.kind, FpKind::Sqrt | FpKind::Convert) {
                self.fp_guard_operand(0, source_double, form.source_bytes, &mut fallback);
            }
            if matches!(form.kind, FpKind::Fused(_)) {
                // A separate caller-saved vector register holds the VEX.vvvv
                // source. All three inputs are read before changing the destination.
                let second = insn.vex.and_then(|vex| vex.source).expect("FMA source");
                self.asm.ldr_q_uoff(16, X19, xmm_offset(second));
                self.fp_guard_operand(16, source_double, form.source_bytes, &mut fallback);
            }
        }

        let asm = &mut *self.asm;
        let size = if form.double { 1 << 22 } else { 0 };
        let cmp_eq = (if form.scalar {
            0x5e20_e400
        } else {
            0x4e20_e400
        }) | size;
        let cmp_gt = (if form.scalar {
            0x7ea0_e400
        } else {
            0x6ea0_e400
        }) | size;
        let cmp_ge = (if form.scalar {
            0x7e20_e400
        } else {
            0x6e20_e400
        }) | size;
        use FpKind::*;
        match form.kind {
            CompareFlags => {
                // FCMP for finite values sets C=0 on less-than and Z=1 on
                // equality. x86 clears all other arithmetic flags here.
                asm.neon3(0x1e20_2000 | size, 0, 0, 1);
                asm.cset_32(X9, Condition::Cc);
                asm.cset_32(X10, Condition::Eq);
                asm.strb_uoff(X9, X19, CF);
                asm.strb_uoff(X10, X19, ZF);
                for offset in [PF, SF, OF, AF] {
                    asm.strb_uoff(XZR, X19, offset);
                }
            }
            Min | Max => {
                // x86 selects the second operand for ties, including opposite
                // signed zeros. A strict comparison and bit-select preserves it.
                let (n, m) = if form.kind == Min { (1, 0) } else { (0, 1) };
                asm.neon3(cmp_gt, 2, n, m);
                asm.neon3(NEON_BSL, 2, 0, 1);
            }
            CompareMask => match insn.imm & 7 {
                0 => asm.neon3(cmp_eq, 2, 0, 1),
                1 => asm.neon3(cmp_gt, 2, 1, 0),
                2 => asm.neon3(cmp_ge, 2, 1, 0),
                3 => asm.neon3(NEON_EOR, 2, 2, 2),
                4 => {
                    asm.neon3(cmp_eq, 2, 0, 1);
                    asm.neon3(0x6e20_5800, 2, 2, 0); // NOT
                }
                5 => asm.neon3(cmp_ge, 2, 0, 1),
                6 => asm.neon3(cmp_gt, 2, 0, 1),
                _ => {
                    asm.neon3(NEON_EOR, 2, 2, 2);
                    asm.neon3(0x6e20_5800, 2, 2, 0);
                }
            },
            AddSub | HAdd | HSub => unreachable!("horizontal forms are VEX-only"),
            Add | Sub | Mul | Div | Sqrt | Convert | FromInteger | Fused(_) => {
                // Preserve host cumulative FP status independently of the guest.
                // With FPCR=0 only exact and precision-only results are committed.
                asm.mrs_fpsr(X12);
                asm.msr_fpsr(XZR);
                if integer {
                    if form.scalar {
                        // SCVTF interprets Wn or Xn as signed, then rounds
                        // to the requested S/D precision according to FPCR.
                        let wide = if insn.size == 8 { 1 << 31 } else { 0 };
                        asm.neon3(0x1e22_0000 | size | wide, 2, X9, 0);
                    } else if form.double {
                        // CVTDQ2PD consumes two signed dwords. Sign-extend
                        // them before converting to double without loss.
                        asm.neon3(NEON_SXTL | 32 << 16, 2, 1, 0);
                        asm.neon3(0x4e61_d800, 2, 2, 0);
                    } else {
                        asm.neon3(0x4e21_d800, 2, 1, 0);
                    }
                } else if let Fused(shape) = form.kind {
                    // Intel SDM FMA ordering: V0 = destination, V16 = SRC2,
                    // V1 = SRC3. Select the exact product and addend.
                    let (a, b, c) = match shape.ordering {
                        132 => (0, 1, 16),
                        213 => (16, 0, 1),
                        231 => (16, 1, 0),
                        _ => unreachable!("decoded FMA ordering"),
                    };
                    let negate =
                        matches!(shape.form, FusedOperation::NegAdd | FusedOperation::NegSub);
                    let subtract =
                        matches!(shape.form, FusedOperation::Sub | FusedOperation::NegSub);
                    if negate || subtract {
                        // XOR sign bits rather than using a separately
                        // rounded arithmetic operation. The guards exclude
                        // NaNs and infinities, so signed zeros and finite
                        // values are exact under either sign change.
                        asm.load_imm_64(X9, if form.double { 1 << 63 } else { 1 << 31 });
                        asm.dup_fp_bits(3, X9, form.double);
                        if negate {
                            asm.neon3(NEON_EOR, a, a, 3);
                        }
                        if subtract {
                            asm.neon3(NEON_EOR, c, c, 3);
                        }
                    }
                    if form.scalar {
                        asm.fmadd_scalar(2, a, b, c, form.double);
                    } else {
                        asm.neon3(0x4ea0_1c00, 2, c, c); // MOV accumulator
                        asm.neon3(0x4e20_cc00 | size, 2, a, b); // FMLA
                    }
                } else if form.kind == Convert {
                    let base = match (form.scalar, form.double) {
                        (true, true) => 0x1e22_c000,   // FCVT Dd, Sn
                        (true, false) => 0x1e62_4000,  // FCVT Sd, Dn
                        (false, true) => 0x0e61_7800,  // FCVTL Vd.2D, Vn.2S
                        (false, false) => 0x0e61_6800, // FCVTN Vd.2S, Vn.2D
                    };
                    asm.neon3(base, 2, 1, 0);
                } else {
                    let base = match (form.kind, form.scalar) {
                        (Add, true) => 0x1e20_2800,
                        (Add, false) => 0x4e20_d400,
                        (Sub, true) => 0x1e20_3800,
                        (Sub, false) => 0x4ea0_d400,
                        (Mul, true) => 0x1e20_0800,
                        (Mul, false) => 0x6e20_dc00,
                        (Div, true) => 0x1e20_1800,
                        (Div, false) => 0x6e20_fc00,
                        (Sqrt, true) => 0x1e21_c000,
                        (Sqrt, false) => 0x6ea1_f800,
                        _ => unreachable!(),
                    } | size;
                    let (n, m) = if form.kind == Sqrt { (1, 0) } else { (0, 1) };
                    asm.neon3(base, 2, n, m);
                }
                asm.mrs_fpsr(X13);
                asm.msr_fpsr(X12);
                asm.load_imm_64(X10, !0x10);
                asm.and_reg_64(X9, X13, X10);
                fallback.push(asm.current_offset());
                asm.cbnz_64(X9, 0);
                // Exact results require no MXCSR store. For inexact results
                // at the tiny/normal boundary, ARM and x86 differ on when
                // tininess is detected. Send the whole instruction through
                // the x86-specific exception model when any lane is there.
                let exact = asm.current_offset();
                asm.cbz_64(X13, 0);
                // Nonzero integer conversions are at least one in
                // magnitude, so no tiny result is possible in this slice.
                if !integer {
                    asm.load_imm_64(X9, if form.double { 1 << 52 } else { 1 << 23 });
                    asm.dup_fp_bits(3, X9, form.double);
                    if form.kind == Convert {
                        // The destination has a different floating-point lane width.
                        asm.load_imm_64(
                            X9,
                            if form.double {
                                0x7fff_ffff_ffff_ffff
                            } else {
                                0x7fff_ffff
                            },
                        );
                        asm.dup_fp_bits(4, X9, form.double);
                    }
                    asm.neon3(0x4e20_1c00, 5, 2, 4); // AND result magnitude
                    asm.neon3(0x6ea0_3c00 | size, 6, 3, 5); // CMHS min normal >= magnitude
                    asm.neon3(0x4ea0_8c00 | size, 7, 5, 5); // CMTST nonzero
                    asm.neon3(0x4e20_1c00, 6, 6, 7);
                    asm.umov_fp_bits(X9, 6, !form.scalar || form.double, 0);
                    if !form.scalar {
                        asm.umov_fp_bits(X10, 6, true, 1);
                        asm.orr_reg_64(X9, X9, X10);
                    }
                    fallback.push(asm.current_offset());
                    asm.cbnz_64(X9, 0);
                }
                // ARM's IXC bit 4 corresponds to x86's precision bit 5.
                asm.add_reg_64(X13, X13, X13);
                asm.ldr_uoff_32(X9, X19, mxcsr);
                asm.orr_reg_32(X9, X9, X13);
                asm.str_uoff_32(X9, X19, mxcsr);
                asm.patch_cbz_64(exact, asm.current_offset() as i32 - exact as i32);
            }
        }
        if form.kind != CompareFlags {
            if form.scalar {
                asm.str_scalar_fp_uoff(2, X19, destination, form.double);
            } else {
                asm.str_q_uoff(2, X19, destination);
            }
        }
        if matches!(form.kind, FpKind::Fused(_)) {
            self.clear_upper(insn.reg.index);
        }
        let asm = &mut *self.asm;
        let done = asm.current_offset();
        asm.b(0);
        let slow = asm.current_offset();
        for branch in fallback {
            asm.patch_cbz_64(branch, slow as i32 - branch as i32);
        }
        self.call_semantics(insn, completed);
        let end = self.asm.current_offset();
        self.asm.patch_b(done, end as i32 - done as i32);
    }

    /// Lower F16C conversions. Widening is exact in every input mode. The
    /// narrowing fast path uses the host rounding mode requested by the
    /// immediate, restores FPCR before any fallback decision, and commits only
    /// precision-only results directly; every other exception case is left to
    /// the shared x86 exception model before state changes.
    fn f16c_vector(&mut self, insn: &Insn, completed: usize) {
        let wide = insn.vex.is_some_and(|vex| vex.length == 32);
        if insn.op == Op::Vcvtph2ps {
            self.load_vector_source(insn, completed);
            let mut fallback = Vec::new();
            let asm = &mut *self.asm;
            // Conservatively leave NaN, infinity and binary16-denormal inputs
            // to shared semantics. Finite normal values and zeros are exact in
            // every MXCSR mode and need no host floating-point state guard.
            asm.load_imm_64(X9, 0x7c00);
            asm.dup_vector_gpr(3, X9, 16);
            asm.load_imm_64(X9, 0x7fff);
            asm.dup_vector_gpr(4, X9, 16);
            asm.neon3(0x4e20_1c00, 5, 1, 3); // input exponents
            asm.neon3(0x4e60_9800, 6, 5, 0); // CMEQ.8H exponent zero
            asm.neon3(0x4e60_8c00, 7, 1, 4); // CMTST.8H magnitude nonzero
            asm.neon3(0x4e20_1c00, 6, 6, 7); // denormal lanes
            asm.neon3(0x6e60_8c00, 7, 5, 3); // CMEQ.8H all-ones exponent
            asm.neon3(0x4ea0_1c00, 6, 6, 7); // ORR exceptional input lanes
            asm.umov_fp_bits(X9, 6, true, 0);
            if wide {
                asm.umov_fp_bits(X10, 6, true, 1);
                asm.orr_reg_64(X9, X9, X10);
            }
            fallback.push(asm.current_offset());
            asm.cbnz_64(X9, 0);
            asm.neon3(0x0e21_7800, 2, 1, 0); // FCVTL low halves
            if wide {
                asm.neon3(0x4e21_7800, 8, 1, 0); // FCVTL2 high halves
            }
            let reg = insn.reg.index;
            asm.str_q_uoff(2, X19, xmm_offset(reg));
            if wide {
                asm.str_q_uoff(8, X19, ymm_high_offset(reg));
            } else {
                self.clear_upper(reg);
            }
            let done = self.asm.current_offset();
            self.asm.b(0);
            let slow = self.asm.current_offset();
            for branch in fallback {
                self.asm.patch_cbz_64(branch, slow as i32 - branch as i32);
            }
            self.call_semantics(insn, completed);
            let end = self.asm.current_offset();
            self.asm.patch_b(done, end as i32 - done as i32);
            return;
        }

        let mut fallback = Vec::new();
        let mxcsr = std::mem::offset_of!(CpuState, mxcsr) as u32;
        {
            let asm = &mut *self.asm;
            // Require every exception mask and round-to-nearest MXCSR control
            // while ignoring sticky flags, DAZ and FTZ. F16C explicitly ignores
            // DAZ/FTZ; explicit immediate rounding is encoded in FPCR below.
            asm.ldr_uoff_32(X9, X19, mxcsr);
            asm.load_imm_64(X10, 0x7f80);
            asm.and_reg_64(X9, X9, X10);
            asm.load_imm_64(X10, 0x1f80);
            asm.eor_reg_64(X9, X9, X10);
            fallback.push(asm.current_offset());
            asm.cbnz_64(X9, 0);
            asm.mrs_fpcr(X9);
            fallback.push(asm.current_offset());
            asm.cbnz_64(X9, 0);

            let source = insn.reg.index;
            asm.ldr_q_uoff(1, X19, xmm_offset(source));
            if wide {
                asm.ldr_q_uoff(10, X19, ymm_high_offset(source));
            }
            asm.load_imm_64(X9, 0x7f80_0000);
            asm.dup_fp_bits(3, X9, false);
            asm.load_imm_64(X9, 0x7fff_ffff);
            asm.dup_fp_bits(4, X9, false);
        }
        self.fp_guard_operand(1, false, 16, &mut fallback);
        if wide {
            self.fp_guard_operand(10, false, 16, &mut fallback);
        }

        {
            let asm = &mut *self.asm;
            asm.mrs_fpsr(X12);
            asm.msr_fpsr(XZR);
            // x86 modes 1/2 are down/up; Arm encodes up/down as 1/2. Bit two
            // of the x86 immediate selects MXCSR.RC, already guarded nearest.
            let rounding = if insn.imm & 4 != 0 {
                0
            } else {
                match insn.imm & 3 {
                    1 => 0x0080_0000,
                    2 => 0x0040_0000,
                    3 => 0x00c0_0000,
                    _ => 0,
                }
            };
            if rounding != 0 {
                asm.load_imm_64(X9, rounding);
                asm.msr_fpcr(X9);
            }
            asm.neon3(NEON_EOR, 2, 2, 2);
            asm.neon3(0x0e21_6800, 2, 1, 0); // FCVTN low four singles
            if wide {
                asm.neon3(0x4e21_6800, 2, 10, 0); // FCVTN2 high four singles
            }
            if rounding != 0 {
                asm.msr_fpcr(XZR);
            }
            asm.mrs_fpsr(X13);
            asm.msr_fpsr(X12);
            asm.load_imm_64(X10, !0x10);
            asm.and_reg_64(X9, X13, X10);
            fallback.push(asm.current_offset());
            asm.cbnz_64(X9, 0);
            // A nonzero inexact binary16 denormal or exactly-minimum-normal
            // result is on the tininess boundary; keep that ordering shared.
            asm.load_imm_64(X9, 0x0400);
            asm.dup_vector_gpr(3, X9, 16);
            asm.load_imm_64(X9, 0x7fff);
            asm.dup_vector_gpr(4, X9, 16);
            asm.neon3(0x4e20_1c00, 5, 2, 4);
            asm.neon3(0x6e60_3c00, 6, 3, 5); // CMHS.8H min-normal >= magnitude
            asm.neon3(0x4e60_8c00, 7, 5, 5); // CMTST.8H nonzero
            asm.neon3(0x4e20_1c00, 6, 6, 7);
            asm.umov_fp_bits(X9, 6, true, 0);
            asm.umov_fp_bits(X10, 6, true, 1);
            asm.orr_reg_64(X9, X9, X10);
            fallback.push(asm.current_offset());
            asm.cbnz_64(X9, 0);
        }
        match insn.rm {
            Some(RmOperand::Reg(target)) => {
                self.asm.str_q_uoff(2, X19, xmm_offset(target.index));
                self.clear_upper(target.index);
            }
            Some(RmOperand::Mem(operand)) => {
                // The conversion result is still only in V2. A memory write
                // fault therefore leaves MXCSR and every register untouched,
                // matching the instruction's pre-conversion writeability check.
                self.asm.umov_fp_bits(X2, 2, true, 0);
                if insn.rm_size == 16 {
                    self.asm.umov_fp_bits(X3, 2, true, 1);
                }
                // X13's accumulated exception bits cross the store helper,
                // which may clobber every caller-saved register; park them in
                // the block context scratch instead.
                self.asm
                    .str_uoff_64(X13, X20, BLOCK_CTX_VECTOR_SCRATCH_OFFSET);
                self.effective_address(&operand, true);
                if insn.rm_size == 16 {
                    self.call_helper(write_u128_helper as *const () as u64);
                } else {
                    self.call_helper(write_u64_helper as *const () as u64);
                }
                self.guard(insn, completed);
                self.asm
                    .ldr_uoff_64(X13, X20, BLOCK_CTX_VECTOR_SCRATCH_OFFSET);
            }
            None => unreachable!("F16C narrowing requires a destination"),
        }
        let asm = &mut *self.asm;
        asm.add_reg_64(X13, X13, X13);
        asm.ldr_uoff_32(X9, X19, mxcsr);
        asm.orr_reg_32(X9, X9, X13);
        asm.str_uoff_32(X9, X19, mxcsr);

        let done = self.asm.current_offset();
        self.asm.b(0);
        let slow = self.asm.current_offset();
        for branch in fallback {
            self.asm.patch_cbz_64(branch, slow as i32 - branch as i32);
        }
        self.call_semantics(insn, completed);
        let end = self.asm.current_offset();
        self.asm.patch_b(done, end as i32 - done as i32);
    }

    /// Lower the AES-NI forms and selected-qword carry-less multiplication.
    /// Read the complete checked ModRM operand before touching guest state.
    fn crypto_vector(&mut self, insn: &Insn, completed: usize) {
        self.load_vector_source(insn, completed);
        let asm = &mut *self.asm;
        let reg = insn.reg.index;
        match insn.op {
            Op::Aesimc => asm.aes_mix(0, 1, true),
            Op::Aeskeygenassist => {
                // AESE with zero key computes SubBytes and ShiftRows. Select
                // the shifted positions for SubWord(X1), RotWord(SubWord(X1)),
                // SubWord(X3) and RotWord(SubWord(X3)), then apply RCON.
                asm.neon3(0x6e20_1c00, 2, 2, 2);
                asm.aes_round(1, 2, false);
                asm.load_imm_64(X9, 0x040b_0e01_0b0e_0104);
                asm.load_imm_64(X10, 0x0c03_0609_0306_090c);
                asm.fmov_d_from_x(2, X9);
                asm.ins_d1_from_x(2, X10);
                asm.table_lookup(0, 1, 2);
                asm.load_imm_64(X9, (insn.imm & 0xff) << 32);
                asm.fmov_d_from_x(2, X9);
                asm.ins_d1_from_x(2, X9);
                asm.neon3(0x6e20_1c00, 0, 0, 2);
            }
            op => {
                let first = insn.vex.and_then(|vex| vex.source).unwrap_or(reg);
                asm.ldr_q_uoff(0, X19, xmm_offset(first));
                if op == Op::Pclmulqdq {
                    if insn.imm & 1 != 0 {
                        asm.swap_vector_qwords(0);
                    }
                    if insn.imm & 16 != 0 {
                        asm.swap_vector_qwords(1);
                    }
                    asm.polynomial_multiply_qword(0, 0, 1);
                } else {
                    // Intel applies the round key last; Arm applies it first.
                    // Use a zero key for the Arm round and XOR the real key
                    // after the optional MixColumns step.
                    let inverse = matches!(op, Op::Aesdec | Op::Aesdeclast);
                    asm.neon3(0x6e20_1c00, 2, 2, 2);
                    asm.aes_round(0, 2, inverse);
                    if matches!(op, Op::Aesenc | Op::Aesdec) {
                        asm.aes_mix(0, 0, inverse);
                    }
                    asm.neon3(0x6e20_1c00, 0, 0, 1);
                }
            }
        }
        asm.str_q_uoff(0, X19, xmm_offset(reg));
        if insn.vex.is_some() {
            self.clear_upper(reg);
        }
    }

    /// Emit a byte table lookup with a compile-time 16-byte selector vector.
    fn select_vector_bytes(&mut self, result: u8, first: u8, pair: bool, indices: [u8; 16]) {
        let asm = &mut *self.asm;
        asm.load_imm_64(X9, u64::from_le_bytes(indices[..8].try_into().unwrap()));
        asm.load_imm_64(X10, u64::from_le_bytes(indices[8..].try_into().unwrap()));
        asm.fmov_d_from_x(6, X9);
        asm.ins_d1_from_x(6, X10);
        // TBL Vd.16B, {Vn[, Vn+1]}.16B, V6.16B
        asm.neon3(
            if pair { 0x4e00_2000 } else { 0x4e00_0000 },
            result,
            first,
            6,
        );
    }

    /// Commit the selected halves after all source accesses are complete.
    fn write_shuffle(&mut self, insn: &Insn, low: u8, high: u8) {
        let index = insn.reg.index;
        self.asm.str_q_uoff(low, X19, xmm_offset(index));
        if let Some(vex) = insn.vex {
            if vex.length == 32 {
                self.asm.str_q_uoff(high, X19, ymm_high_offset(index));
            } else {
                self.clear_upper(index);
            }
        }
    }

    fn shuffle_vector(&mut self, insn: &Insn, completed: usize) {
        use Op::*;
        let wide = insn.vex.is_some_and(|vex| vex.length == 32);
        if matches!(insn.op, Vzeroupper | Vzeroall) {
            self.asm.neon3(NEON_EOR, 0, 0, 0);
            for index in 0..16 {
                self.asm.str_q_uoff(0, X19, ymm_high_offset(index));
                if insn.op == Vzeroall {
                    self.asm.str_q_uoff(0, X19, xmm_offset(index));
                }
            }
            return;
        }
        if matches!(insn.op, Vextractf128 | Vextracti128) {
            let from = if insn.imm & 1 == 0 {
                xmm_offset(insn.reg.index)
            } else {
                ymm_high_offset(insn.reg.index)
            };
            match insn.rm.expect("extract destination") {
                RmOperand::Reg(target) => {
                    self.asm.ldr_q_uoff(0, X19, from);
                    self.asm.str_q_uoff(0, X19, xmm_offset(target.index));
                    self.clear_upper(target.index);
                }
                RmOperand::Mem(operand) => {
                    self.asm.ldr_uoff_64(X2, X19, from);
                    self.asm.ldr_uoff_64(X3, X19, from + 8);
                    self.effective_address(&operand, true);
                    self.call_helper(write_u128_helper as *const () as u64);
                    self.guard(insn, completed);
                }
            }
            return;
        }
        // Full-width sources are read as one checked operand. Broadcast and
        // insert forms consume only the declared narrow operand.
        if wide && insn.rm_size == 32 {
            self.load_vex_source(insn, true, completed);
        } else {
            self.load_vector_source(insn, completed);
        }
        match insn.op {
            Vbroadcastss | Vbroadcastsd | Vpbroadcastb | Vpbroadcastw | Vpbroadcastd
            | Vpbroadcastq => {
                let width = match insn.op {
                    Vpbroadcastb => 1,
                    Vpbroadcastw => 2,
                    Vbroadcastss | Vpbroadcastd => 4,
                    _ => 8,
                };
                // DUP V4.<lanes>, V1.<lane>[0], including narrow memory sources.
                self.asm.neon3(0x4e00_0400 | width << 16, 4, 1, 0);
                self.write_shuffle(insn, 4, 4);
                return;
            }
            Vbroadcastf128 | Vbroadcasti128 => {
                self.write_shuffle(insn, 1, 1);
                return;
            }
            Vpermq | Vpermpd => {
                // TBL needs consecutive source registers. V1 and V2 hold
                // the original low and high halves of the ModRM source.
                self.asm.neon3(0x4ea0_1c00, 2, 3, 3);
                for half in 0..2 {
                    let indices = table_indices(8, |lane| {
                        Some(((insn.imm >> (2 * (half * 2 + lane))) & 3) as u8)
                    });
                    self.select_vector_bytes(4 + half, 1, true, indices);
                }
                self.write_shuffle(insn, 4, 5);
                return;
            }
            _ => {}
        }
        let first = insn
            .vex
            .and_then(|vex| vex.source)
            .unwrap_or(insn.reg.index);
        self.asm.ldr_q_uoff(0, X19, xmm_offset(first));
        if wide {
            self.asm.ldr_q_uoff(2, X19, ymm_high_offset(first));
        }
        match insn.op {
            Vinsertf128 | Vinserti128 => {
                let (low, high) = if insn.imm & 1 == 0 { (1, 2) } else { (0, 1) };
                self.write_shuffle(insn, low, high);
            }
            Vperm2f128 | Vperm2i128 => {
                self.asm.neon3(NEON_EOR, 4, 4, 4);
                let pick = |control| match control & 11 {
                    0 => 0,
                    1 => 2,
                    2 => 1,
                    3 => 3,
                    _ => 4,
                };
                self.write_shuffle(insn, pick(insn.imm), pick(insn.imm >> 4));
            }
            _ => {
                for half in 0..(if wide { 2 } else { 1 }) {
                    let (indices, pair) = shuffle_indices(insn, half);
                    self.select_vector_bytes(4 + half, half * 2 + u8::from(!pair), pair, indices);
                }
                self.write_shuffle(insn, 4, 5);
            }
        }
    }

    /// Lower the VEX masked vector memory forms lane by lane. Inactive lanes
    /// make no memory access at all, which is the x86 fault-suppression
    /// contract. Loads collect in block scratch and commit the destination
    /// only after every active lane succeeded; stores naturally retain lanes
    /// completed before a later fault, as the reference does.
    fn masked_move_vector(&mut self, insn: &Insn, completed: usize) {
        let Some(RmOperand::Mem(operand)) = insn.rm else {
            unreachable!("masked moves are memory forms")
        };
        let vex = insn.vex.expect("masked move lowering requires VEX");
        let mask = vex.source.expect("masked move requires a mask register");
        let load = insn.encoding == Encoding::XmmRm;
        let width = match insn.op {
            Op::Pmaskmov if vex.wide => 8,
            Op::Pmaskmov | Op::Maskmovps => 4,
            Op::Maskmovpd => 8,
            _ => unreachable!("not a masked vector move"),
        };
        let lanes = vex.length / width;
        let maximum_offset = u64::from((lanes - 1) * width);
        self.effective_address(&operand, true);
        self.asm.mov_reg_64(X21, X1);

        // Lane addresses use checked addition in the reference. Reject the
        // largest possible offset once, before any access, so no enabled lane
        // can wrap. This is intentionally conservative for masked-off lanes;
        // the rare wrapped form then executes exactly in shared semantics.
        let mut fallback = Vec::new();
        {
            let asm = &mut *self.asm;
            asm.load_imm_64(X9, maximum_offset);
            asm.adds_reg_64(XZR, X21, X9);
            asm.cset_32(X9, Condition::Cs);
            fallback.push(asm.current_offset());
            asm.cbnz_64(X9, 0);
        }

        if load {
            for byte in 0..32u32 {
                if byte % 8 == 0 {
                    self.asm
                        .str_uoff_64(XZR, X20, BLOCK_CTX_VECTOR_SCRATCH_OFFSET + byte);
                }
            }
        }

        for lane in 0..lanes {
            let byte_offset = u32::from(lane * width);
            let mask_offset = vector_lane_offset(mask, lane, width);
            {
                let asm = &mut *self.asm;
                if width == 4 {
                    asm.ldr_uoff_32(X9, X19, mask_offset);
                } else {
                    asm.ldr_uoff_64(X9, X19, mask_offset);
                }
                asm.lsr_imm_64(X9, X9, 8 * width - 1);
            }
            let skip = self.asm.current_offset();
            self.asm.cbz_64(X9, 0);
            {
                let asm = &mut *self.asm;
                asm.mov_reg_64(X1, X21);
                if byte_offset != 0 {
                    asm.add_imm_64(X1, X1, byte_offset as u16);
                }
            }
            if load {
                self.call_helper(load_helper(width));
                self.guard(insn, completed);
                if width == 4 {
                    self.asm
                        .str_uoff_32(X0, X20, BLOCK_CTX_VECTOR_SCRATCH_OFFSET + byte_offset);
                } else {
                    self.asm
                        .str_uoff_64(X0, X20, BLOCK_CTX_VECTOR_SCRATCH_OFFSET + byte_offset);
                }
            } else {
                let data_offset = vector_lane_offset(insn.reg.index, lane, width);
                {
                    let asm = &mut *self.asm;
                    if width == 4 {
                        asm.ldr_uoff_32(X2, X19, data_offset);
                    } else {
                        asm.ldr_uoff_64(X2, X19, data_offset);
                    }
                }
                self.call_helper(store_helper(width));
                self.guard(insn, completed);
            }
            let next = self.asm.current_offset();
            self.asm.patch_cbz_64(skip, next as i32 - skip as i32);
        }

        if load {
            let destination = insn.reg.index;
            self.asm.ldr_q_uoff(0, X20, BLOCK_CTX_VECTOR_SCRATCH_OFFSET);
            self.asm.str_q_uoff(0, X19, xmm_offset(destination));
            if vex.length == 32 {
                self.asm
                    .ldr_q_uoff(0, X20, BLOCK_CTX_VECTOR_SCRATCH_OFFSET + 16);
                self.asm.str_q_uoff(0, X19, ymm_high_offset(destination));
            } else {
                self.clear_upper(destination);
            }
        }

        let done = self.asm.current_offset();
        self.asm.b(0);
        let slow = self.asm.current_offset();
        for branch in fallback {
            self.asm.patch_cbz_64(branch, slow as i32 - branch as i32);
        }
        self.call_semantics(insn, completed);
        let end = self.asm.current_offset();
        self.asm.patch_b(done, end as i32 - done as i32);
    }

    /// Lower a non-aliased AVX2 gather as an unrolled lane loop. A lane is
    /// committed and its mask lane cleared immediately after its checked read,
    /// so a fault in a later lane leaves the same restart state as the
    /// reference. Inactive lanes are never accessed.
    fn gather_vector(&mut self, insn: &Insn, completed: usize) {
        let Some(RmOperand::Mem(operand)) = insn.rm else {
            unreachable!("gather lowering requires a VSIB memory operand")
        };
        let vex = insn.vex.expect("gather lowering requires VEX");
        let mask = vex.source.expect("gather requires a mask register");
        let (indices, scale) = operand.index.expect("gather requires VSIB indices");
        let bits = if vex.wide { 64u32 } else { 32 };
        let index_bits = if matches!(
            insn.op,
            Op::Gatherdd | Op::Gatherdq | Op::Gatherdps | Op::Gatherdpd
        ) {
            32
        } else {
            64
        };
        let width = (bits / 8) as u8;
        let index_width = (index_bits / 8) as u8;
        let lanes = (u32::from(vex.length) * 8 / bits.max(index_bits)) as u8;
        let result_length = (u32::from(lanes) * bits / 8) as u8;
        let destination = insn.reg.index;

        // Keep the scalar base in callee-saved X21 across the memory-helper
        // calls. VSIB indexing in the reference uses wrapping arithmetic and
        // no segment addition.
        match operand.base {
            Some(base) => self.asm.ldr_uoff_64(X21, X19, reg_offset(base)),
            None => self.asm.mov_reg_64(X21, XZR),
        }

        for lane in 0..lanes {
            let mask_offset = vector_lane_offset(mask, lane, width);
            {
                let asm = &mut *self.asm;
                if width == 4 {
                    asm.ldr_uoff_32(X12, X19, mask_offset);
                } else {
                    asm.ldr_uoff_64(X12, X19, mask_offset);
                }
                asm.lsr_imm_64(X12, X12, 8 * width - 1);
            }
            let skip = self.asm.current_offset();
            self.asm.cbz_64(X12, 0);

            let index_offset = vector_lane_offset(indices, lane, index_width);
            {
                let asm = &mut *self.asm;
                if index_width == 4 {
                    asm.ldr_uoff_32(X9, X19, index_offset);
                    asm.sxtw_64(X9, X9);
                } else {
                    asm.ldr_uoff_64(X9, X19, index_offset);
                }
                if scale != 0 {
                    asm.lsl_imm_64(X9, X9, scale);
                }
                asm.mov_reg_64(X1, X21);
                asm.add_reg_64(X1, X1, X9);
                if operand.disp != 0 {
                    asm.load_imm_64(X10, operand.disp as u64);
                    asm.add_reg_64(X1, X1, X10);
                }
            }
            self.call_helper(load_helper(width));
            self.guard(insn, completed);

            let destination_offset = vector_lane_offset(destination, lane, width);
            {
                let asm = &mut *self.asm;
                if width == 4 {
                    asm.str_uoff_32(X0, X19, destination_offset);
                    asm.str_uoff_32(XZR, X19, mask_offset);
                } else {
                    asm.str_uoff_64(X0, X19, destination_offset);
                    asm.str_uoff_64(XZR, X19, mask_offset);
                }
            }
            // write_ymm clears the architectural upper half whenever the
            // encoded output or mask is only 128 bits. This must already be
            // visible if a later lane faults.
            if result_length != 32 {
                self.clear_upper(destination);
            }
            if vex.length != 32 {
                self.clear_upper(mask);
            }
            let next = self.asm.current_offset();
            self.asm.patch_cbz_64(skip, next as i32 - skip as i32);
        }

        // The reference performs the final writes even when no lane was
        // enabled. Inactive destination lanes already retain their original
        // bytes through the lane-wise stores above; the mask becomes zero.
        if result_length != 32 {
            self.clear_upper(destination);
        }
        for base in [xmm_offset(mask), ymm_high_offset(mask)] {
            self.asm.str_uoff_64(XZR, X19, base);
            self.asm.str_uoff_64(XZR, X19, base + 8);
        }
    }

    fn vector(&mut self, insn: &Insn, completed: usize, live: u8) {
        if gather_native(insn) {
            return self.gather_vector(insn, completed);
        }
        if masked_move_native(insn) {
            return self.masked_move_vector(insn, completed);
        }
        if round_native(insn) {
            return self.round_vector(insn, completed);
        }
        if cvt_native(insn) {
            return self.convert_vector(insn, completed);
        }
        if dp_native(insn) {
            return self.dot_product_vector(insn, completed);
        }
        if let Some(form) = fp_form(insn) {
            return self.floating_point(insn, completed, form);
        }
        if crypto_native(insn) {
            return self.crypto_vector(insn, completed);
        }
        if f16c_native(insn) {
            return self.f16c_vector(insn, completed);
        }
        if insn.vex.is_some() {
            return self.vex_vector(insn, completed, live);
        }
        let reg = insn.reg.index;
        match (insn.op, insn.encoding) {
            (Op::Ptest, _) => self.ptest(insn, completed, live),
            (Op::Movd, Encoding::XmmGpr) => {
                self.load_rm(X9, insn, completed);
                if insn.size == 4 {
                    self.asm.mov_reg_32(X9, X9);
                }
                self.store_halves(reg, X9, XZR);
            }
            (Op::Movd, _) => {
                self.asm.ldr_uoff_64(X10, X19, xmm_offset(reg));
                self.store_rm(insn, X10, completed);
            }
            (_, Encoding::RmXmm) => self.vector_store(insn, completed),
            (
                Op::Movaps
                | Op::Movups
                | Op::Movdqa
                | Op::Movdqu
                | Op::Movntdqa
                | Op::Movq
                | Op::Movss
                | Op::Movsd
                | Op::Movlps
                | Op::Movhps,
                _,
            ) => self.vector_load(insn, completed),
            (Op::Pblendvb | Op::Blendvps | Op::Blendvpd, _) => {
                let lane = match insn.op {
                    Op::Pblendvb => 8,
                    Op::Blendvps => 32,
                    _ => 64,
                };
                self.load_vector_source(insn, completed);
                let asm = &mut *self.asm;
                asm.ldr_q_uoff(0, X19, xmm_offset(reg));
                asm.ldr_q_uoff(2, X19, xmm_offset(0));
                // The sign of each lane of XMM0 selects the source.
                asm.sshr_vector(2, 2, lane, lane - 1);
                asm.neon3(NEON_BSL, 2, 1, 0);
                asm.str_q_uoff(2, X19, xmm_offset(reg));
            }
            (op, _) if neon_widening(op).is_some() => {
                let Some((signed, steps)) = neon_widening(op) else {
                    return;
                };
                self.load_vector_source(insn, completed);
                let extend = if signed { NEON_SXTL } else { NEON_UXTL };
                for lane in steps {
                    self.asm.neon3(extend | lane << 16, 1, 1, 0);
                }
                self.asm.str_q_uoff(1, X19, xmm_offset(reg));
            }
            (op, Encoding::RmImmXmm) => {
                let Some(RmOperand::Reg(target)) = insn.rm else {
                    return;
                };
                let offset = xmm_offset(target.index);
                let lane = match op {
                    Op::Psllw | Op::Psrlw | Op::Psraw => 16,
                    Op::Pslld | Op::Psrld | Op::Psrad => 32,
                    _ => 64,
                };
                let count = insn.imm.min(u64::from(lane)) as u32;
                if count == 0 {
                    return;
                }
                let asm = &mut *self.asm;
                asm.ldr_q_uoff(0, X19, offset);
                match op {
                    Op::Psllw | Op::Pslld | Op::Psllq if count == lane => {
                        asm.neon3(NEON_EOR, 0, 0, 0);
                    }
                    Op::Psllw | Op::Pslld | Op::Psllq => asm.shl_vector(0, 0, lane, count),
                    Op::Psraw | Op::Psrad => asm.sshr_vector(0, 0, lane, count),
                    _ => asm.ushr_vector(0, 0, lane, count),
                }
                asm.str_q_uoff(0, X19, offset);
            }
            (op, _) => {
                let Some((base, swapped)) = neon_operation(op) else {
                    return;
                };
                self.load_vector_source(insn, completed);
                let asm = &mut *self.asm;
                asm.ldr_q_uoff(0, X19, xmm_offset(reg));
                let (n, m) = if swapped { (1, 0) } else { (0, 1) };
                asm.neon3(base, 0, n, m);
                asm.str_q_uoff(0, X19, xmm_offset(reg));
            }
        }
    }

    /// Lower legacy PTEST. The XMM state is already two scalar qwords, so the
    /// conjunctions are cheaper and easier to audit in GPRs than through NEON.
    /// A memory source is loaded completely before any flag is committed.
    fn ptest(&mut self, insn: &Insn, completed: usize, live: u8) {
        match insn.rm {
            Some(RmOperand::Mem(operand)) => {
                self.load_wide(insn, &operand, completed);
                self.asm.mov_reg_64(X11, X0);
                self.asm.mov_reg_64(X12, X1);
            }
            Some(RmOperand::Reg(source)) => {
                self.asm.ldr_uoff_64(X11, X19, xmm_offset(source.index));
                self.asm.ldr_uoff_64(X12, X19, xmm_offset(source.index) + 8);
            }
            None => unreachable!("PTEST always has a ModRM source"),
        }
        self.asm.ldr_uoff_64(X9, X19, xmm_offset(insn.reg.index));
        self.asm
            .ldr_uoff_64(X10, X19, xmm_offset(insn.reg.index) + 8);

        // ZF = ((dst & src) == 0), OR-reduced across both qwords.
        self.asm.and_reg_64(X13, X9, X11);
        self.asm.and_reg_64(X14, X10, X12);
        self.asm.orr_reg_64(X13, X13, X14);
        // CF = ((~dst & src) == 0), likewise across both qwords.
        self.asm.mvn_64(X15, X9);
        self.asm.and_reg_64(X15, X15, X11);
        self.asm.mvn_64(X16, X10);
        self.asm.and_reg_64(X16, X16, X12);
        self.asm.orr_reg_64(X15, X15, X16);

        if live & ZF_BIT != 0 {
            self.asm.tst_reg_64(X13, X13);
            self.asm.cset_32(X17, Condition::Eq);
            self.asm.strb_uoff(X17, X19, ZF);
        }
        if live & CF_BIT != 0 {
            self.asm.tst_reg_64(X15, X15);
            self.asm.cset_32(X17, Condition::Eq);
            self.asm.strb_uoff(X17, X19, CF);
        }
        // PTEST clears OF, SF, AF and PF (Intel SDM Vol. 2B, "PTEST").
        for (bit, offset) in [(OF_BIT, OF), (SF_BIT, SF), (AF_BIT, AF), (PF_BIT, PF)] {
            if live & bit != 0 {
                self.asm.strb_uoff(XZR, X19, offset);
            }
        }
    }

    /// The XMM or memory source in V1, with zeros above a narrow memory operand.
    fn load_vector_source(&mut self, insn: &Insn, completed: usize) {
        match insn.rm {
            Some(RmOperand::Mem(operand)) if insn.rm_size == 16 => {
                self.load_wide(insn, &operand, completed);
                self.asm.fmov_d_from_x(1, X0);
                self.asm.ins_d1_from_x(1, X1);
            }
            Some(RmOperand::Mem(_)) => {
                self.load_rm(X9, insn, completed);
                self.asm.fmov_d_from_x(1, X9);
            }
            Some(RmOperand::Reg(source)) => {
                self.asm.ldr_q_uoff(1, X19, xmm_offset(source.index));
            }
            None => {}
        }
    }

    fn vector_load(&mut self, insn: &Insn, completed: usize) {
        let reg = insn.reg.index;
        let target = xmm_offset(reg);
        match insn.rm {
            Some(RmOperand::Mem(operand)) if insn.rm_size == 16 => {
                self.load_wide(insn, &operand, completed);
                self.store_halves(reg, X0, X1);
            }
            Some(RmOperand::Mem(_)) => {
                self.load_rm(X9, insn, completed);
                match insn.op {
                    Op::Movlps => self.asm.str_uoff_64(X9, X19, target),
                    Op::Movhps => self.asm.str_uoff_64(X9, X19, target + 8),
                    _ => self.store_halves(reg, X9, XZR),
                }
            }
            Some(RmOperand::Reg(source)) => {
                let from = xmm_offset(source.index);
                let asm = &mut *self.asm;
                match insn.op {
                    Op::Movss => {
                        asm.ldr_uoff_32(X9, X19, from);
                        asm.str_uoff_32(X9, X19, target);
                    }
                    Op::Movsd => {
                        asm.ldr_uoff_64(X9, X19, from);
                        asm.str_uoff_64(X9, X19, target);
                    }
                    Op::Movq => {
                        asm.ldr_uoff_64(X9, X19, from);
                        self.store_halves(reg, X9, XZR);
                    }
                    // MOVHLPS and MOVLHPS.
                    Op::Movlps => {
                        asm.ldr_uoff_64(X9, X19, from + 8);
                        asm.str_uoff_64(X9, X19, target);
                    }
                    Op::Movhps => {
                        asm.ldr_uoff_64(X9, X19, from);
                        asm.str_uoff_64(X9, X19, target + 8);
                    }
                    _ => {
                        asm.ldr_q_uoff(0, X19, from);
                        asm.str_q_uoff(0, X19, target);
                    }
                }
            }
            None => {}
        }
    }

    fn vector_store(&mut self, insn: &Insn, completed: usize) {
        let from = xmm_offset(insn.reg.index);
        match insn.rm {
            Some(RmOperand::Mem(operand)) if insn.rm_size == 16 => {
                self.asm.ldr_uoff_64(X2, X19, from);
                self.asm.ldr_uoff_64(X3, X19, from + 8);
                self.effective_address(&operand, true);
                let unaligned_form = FORMS[usize::from(insn.form)].unaligned;
                let probe = std::env::var_os("XENORA_FM_DISABLE").is_none();
                let done = probe.then(|| {
                    self.fastmem_probe_ex(
                        16,
                        true,
                        if unaligned_form { 0 } else { 4 },
                        FastmemAccess::VecStore128,
                    )
                });
                let helper = if unaligned_form {
                    write_u128_helper as *const ()
                } else {
                    write_aligned_u128_helper as *const ()
                };
                self.call_helper(helper as u64);
                let end = self.asm.current_offset();
                if let Some(done) = done {
                    self.asm.patch_b(done, end as i32 - done as i32);
                }
                self.guard(insn, completed);
            }
            Some(RmOperand::Mem(_)) => {
                let half = if insn.op == Op::Movhps { 8 } else { 0 };
                self.asm.ldr_uoff_64(X10, X19, from + half);
                self.store_rm(insn, X10, completed);
            }
            Some(RmOperand::Reg(target)) => {
                let to = xmm_offset(target.index);
                match insn.op {
                    Op::Movss => {
                        self.asm.ldr_uoff_32(X9, X19, from);
                        self.asm.str_uoff_32(X9, X19, to);
                    }
                    Op::Movsd => {
                        self.asm.ldr_uoff_64(X9, X19, from);
                        self.asm.str_uoff_64(X9, X19, to);
                    }
                    Op::Movq => {
                        self.asm.ldr_uoff_64(X9, X19, from);
                        self.store_halves(target.index, X9, XZR);
                    }
                    _ => {
                        self.asm.ldr_q_uoff(0, X19, from);
                        self.asm.str_q_uoff(0, X19, to);
                    }
                }
            }
            None => {}
        }
    }

    /// Lower one BMI2 variable shift. Both inputs are read before the
    /// destination is written, so aliasing the destination with the value or
    /// the count cannot change the result.
    fn bmi_variable_shift(&mut self, insn: &Insn, completed: usize) {
        let count = insn
            .vex
            .and_then(|vex| vex.source)
            .expect("native BMI variable shift has a VEX count register");
        self.load_rm(X9, insn, completed);
        self.load_reg(
            X10,
            RegOperand {
                index: count,
                high: false,
            },
        );
        let wide = insn.size == 8;
        match insn.op {
            Op::Shlx => self.asm.lslv(X11, X9, X10, wide),
            Op::Shrx => self.asm.lsrv(X11, X9, X10, wide),
            _ => self.asm.asrv(X11, X9, X10, wide),
        }
        self.store_reg(insn.reg, insn.size, X11);
    }

    /// Lower PDEP or PEXT with a bounded data-dependent ARM64 bit loop. The
    /// loop consumes one lowest set mask bit per iteration and stops when the
    /// width-masked control reaches zero, so a 64-bit form executes at most 64
    /// iterations. Both inputs are read and width-masked before the one
    /// destination write, preserving checked-memory faults and aliasing.
    fn parallel_bit_transfer(&mut self, insn: &Insn, completed: usize) {
        let source = insn
            .vex
            .and_then(|vex| vex.source)
            .expect("native PDEP/PEXT has a VEX source register");
        self.load_rm(X9, insn, completed);
        self.load_reg(
            X10,
            RegOperand {
                index: source,
                high: false,
            },
        );
        if insn.size == 4 {
            self.zero_extend(X9, 4);
            self.zero_extend(X10, 4);
        }
        self.asm.mov_reg_64(X13, X9); // remaining mask
        self.asm.mov_reg_64(X11, XZR); // result
        // PEXT uses this as the next compressed bit; PDEP uses it as the
        // constant one in the low-source-bit test. Both start at one.
        self.asm.movz_64(X12, 1, 0);

        let loop_start = self.asm.current_offset();
        let exit = self.asm.current_offset();
        self.asm.cbz_64(X13, 0);
        // lowest = mask & -mask.
        self.asm.sub_reg_64(X14, XZR, X13);
        self.asm.and_reg_64(X14, X13, X14);
        if insn.op == Op::Pdep {
            // contribution = lowest & -(source & 1).
            self.asm.and_reg_64(X15, X10, X12);
            self.asm.sub_reg_64(X15, XZR, X15);
            self.asm.and_reg_64(X15, X15, X14);
            self.asm.orr_reg_64(X11, X11, X15);
            self.asm.lsr_imm_64(X10, X10, 1);
        } else {
            // contribution = outbit & -(source_bit != 0).
            self.asm.and_reg_64(X15, X10, X14);
            self.asm.cmp_reg_64(X15, XZR);
            self.asm.cset_32(X15, Condition::Ne);
            self.asm.sub_reg_64(X15, XZR, X15);
            self.asm.and_reg_64(X15, X15, X12);
            self.asm.orr_reg_64(X11, X11, X15);
            self.asm.add_reg_64(X12, X12, X12);
        }
        // mask &= mask - 1, then repeat while it is nonzero.
        self.asm.sub_imm_64(X16, X13, 1);
        self.asm.and_reg_64(X13, X13, X16);
        let back = loop_start as i32 - self.asm.current_offset() as i32;
        self.asm.b(back);
        let end = self.asm.current_offset();
        self.asm.patch_cbz_64(exit, end as i32 - exit as i32);
        self.store_reg(insn.reg, insn.size, X11);
    }

    /// Lower TZCNT or LZCNT. The source is zero-extended to its operand
    /// width first, so ARM64's 64-bit counts need only the width adjustment
    /// or zero-source clamp documented for the x86 forms.
    fn bit_count(&mut self, insn: &Insn, completed: usize, live: u8) {
        self.load_rm(X9, insn, completed);
        self.zero_extend(X9, insn.size);
        let bits = u64::from(8 * insn.size);
        if insn.op == Op::Tzcnt {
            self.asm.rbit_64(X10, X9);
            self.asm.clz_64(X10, X10);
            self.asm.load_imm_64(X11, bits);
            self.asm.cmp_reg_64(X10, X11);
            self.asm.csel_64(X11, X10, X11, Condition::Cc);
        } else {
            self.asm.clz_64(X10, X9);
            if insn.size != 8 {
                self.asm.load_imm_64(X11, 64 - bits);
                self.asm.sub_reg_64(X11, X10, X11);
            } else {
                self.asm.mov_reg_64(X11, X10);
            }
        }
        if live & CF_BIT != 0 {
            self.asm.cmp_reg_64(X9, XZR);
            self.asm.cset_32(X12, Condition::Eq);
            self.asm.strb_uoff(X12, X19, CF);
        }
        if live & ZF_BIT != 0 {
            self.asm.cmp_reg_64(X11, XZR);
            self.asm.cset_32(X12, Condition::Eq);
            self.asm.strb_uoff(X12, X19, ZF);
        }
        self.store_reg(insn.reg, insn.size, X11);
    }

    /// Lower POPCNT with a fixed straight-line SWAR reduction. The source is
    /// zero-extended before the reduction, so one 64-bit reduction covers all
    /// three x86 operand widths without a data-dependent loop or helper call.
    fn popcnt(&mut self, insn: &Insn, completed: usize) {
        self.load_rm(X9, insn, completed);
        self.zero_extend(X9, insn.size);
        self.asm.mov_reg_64(X10, X9);

        // x -= (x >> 1) & 0x5555...
        self.asm.load_imm_64(X11, 0x5555_5555_5555_5555);
        self.asm.lsr_imm_64(X12, X10, 1);
        self.asm.and_reg_64(X12, X12, X11);
        self.asm.sub_reg_64(X10, X10, X12);
        // x = (x & 0x3333...) + ((x >> 2) & 0x3333...).
        self.asm.load_imm_64(X11, 0x3333_3333_3333_3333);
        self.asm.and_reg_64(X13, X10, X11);
        self.asm.lsr_imm_64(X12, X10, 2);
        self.asm.and_reg_64(X12, X12, X11);
        self.asm.add_reg_64(X10, X13, X12);
        // x = (x + (x >> 4)) & 0x0f0f..., then horizontally add its bytes.
        self.asm.load_imm_64(X11, 0x0F0F_0F0F_0F0F_0F0F);
        self.asm.lsr_imm_64(X12, X10, 4);
        self.asm.add_reg_64(X10, X10, X12);
        self.asm.and_reg_64(X10, X10, X11);
        for shift in [8, 16, 32] {
            self.asm.lsr_imm_64(X12, X10, shift);
            self.asm.add_reg_64(X10, X10, X12);
        }
        self.asm.load_imm_64(X11, 0x7F);
        self.asm.and_reg_64(X11, X10, X11);

        // POPCNT writes ZF from a zero source and clears the other five flags
        // its table entry owns (Intel SDM Vol. 2A, POPCNT).
        self.asm.cmp_reg_64(X9, XZR);
        self.asm.cset_32(X12, Condition::Eq);
        self.asm.strb_uoff(X12, X19, ZF);
        for flag in [CF, OF, SF, PF, AF] {
            self.asm.strb_uoff(XZR, X19, flag);
        }
        self.store_reg(insn.reg, insn.size, X11);
    }

    /// Lower ANDN (`~src1 & src2`). Both inputs are read and width-masked
    /// before the single destination write, so aliasing and memory faults keep
    /// architectural behavior exact.
    fn andn(&mut self, insn: &Insn, completed: usize) {
        self.load_rm(X10, insn, completed);
        self.zero_extend(X10, insn.size);
        self.load_reg(
            X9,
            RegOperand {
                index: insn.vex.unwrap().source.unwrap(),
                high: false,
            },
        );
        self.zero_extend(X9, insn.size);
        self.asm.mvn_64(X11, X9);
        self.asm.and_reg_64(X11, X11, X10);
        if insn.size == 4 {
            self.asm.mov_reg_32(X11, X11);
            self.asm.tst_reg_32(X11, X11);
        } else {
            self.asm.tst_reg_64(X11, X11);
        }
        self.asm.strb_uoff(XZR, X19, CF);
        self.asm.strb_uoff(XZR, X19, OF);
        self.asm.cset_32(X12, Condition::Eq);
        self.asm.strb_uoff(X12, X19, ZF);
        self.asm.cset_32(X12, Condition::Mi);
        self.asm.strb_uoff(X12, X19, SF);
        self.store_reg(insn.reg, insn.size, X11);
    }

    /// Lower BLSI, BLSMSK or BLSR. Unlike the other BMI forms here, the
    /// destination is VEX.vvvv; the ModRM operand is the only source.
    fn bls(&mut self, insn: &Insn, completed: usize) {
        self.load_rm(X9, insn, completed);
        self.zero_extend(X9, insn.size);
        match insn.op {
            Op::Blsi => {
                self.asm.sub_reg_64(X10, XZR, X9);
                self.asm.and_reg_64(X11, X9, X10);
            }
            Op::Blsmsk => {
                self.asm.load_imm_64(X10, 1);
                self.asm.sub_reg_64(X10, X9, X10);
                self.asm.eor_reg_64(X11, X10, X9);
            }
            _ => {
                self.asm.load_imm_64(X10, 1);
                self.asm.sub_reg_64(X10, X9, X10);
                self.asm.and_reg_64(X11, X10, X9);
            }
        }
        if insn.size == 4 {
            self.asm.mov_reg_32(X11, X11);
            self.asm.tst_reg_32(X11, X11);
        } else {
            self.asm.tst_reg_64(X11, X11);
        }

        self.asm.strb_uoff(XZR, X19, OF);
        if insn.op == Op::Blsmsk {
            self.asm.strb_uoff(XZR, X19, ZF);
        } else {
            self.asm.cset_32(X12, Condition::Eq);
            self.asm.strb_uoff(X12, X19, ZF);
        }
        self.asm.cset_32(X12, Condition::Mi);
        self.asm.strb_uoff(X12, X19, SF);

        // CF comes from the source, not from the result: nonzero for BLSI,
        // zero for BLSMSK and BLSR (Intel SDM Vol. 2A).
        self.asm.cmp_reg_64(X9, XZR);
        self.asm.cset_32(
            X12,
            if insn.op == Op::Blsi {
                Condition::Ne
            } else {
                Condition::Eq
            },
        );
        self.asm.strb_uoff(X12, X19, CF);
        self.store_reg(
            RegOperand {
                index: insn.vex.unwrap().source.unwrap(),
                high: false,
            },
            insn.size,
            X11,
        );
    }

    /// Lower BEXTR or BZHI with fixed branchless extraction and masking.
    fn bit_extract(&mut self, insn: &Insn, completed: usize) {
        let control = insn
            .vex
            .and_then(|vex| vex.source)
            .expect("native bit extraction has a VEX control register");
        self.load_rm(X9, insn, completed);
        self.zero_extend(X9, insn.size);
        self.load_reg(
            X10,
            RegOperand {
                index: control,
                high: false,
            },
        );
        let bits = u64::from(8 * insn.size);
        self.asm.load_imm_64(X15, 0xFF);
        self.asm.and_reg_64(X13, X10, X15);
        if insn.op == Op::Bextr {
            self.asm.lsr_imm_64(X14, X10, 8);
            self.asm.and_reg_64(X14, X14, X15);
            self.asm.load_imm_64(X15, 63);
            self.asm.cmp_reg_64(X13, X15);
            self.asm.csel_64(X12, X13, X15, Condition::Cc);
            self.asm.lsrv(X11, X9, X12, true);
            self.asm.load_imm_64(X15, bits);
            self.asm.sub_reg_64(X15, X15, X13);
            self.asm.cmp_reg_64(X14, X15);
            self.asm.csel_64(X15, X14, X15, Condition::Cc);
            self.asm.load_imm_64(X12, 64);
            self.asm.sub_reg_64(X12, X12, X15);
            self.asm.load_imm_64(X15, u64::MAX);
            self.asm.lsrv(X15, X15, X12, true);
            self.asm.and_reg_64(X11, X11, X15);
            self.asm.load_imm_64(X15, bits);
            self.asm.cmp_reg_64(X13, X15);
            self.asm.cset_32(X12, Condition::Cc);
            self.asm.cmp_reg_64(X14, XZR);
            self.asm.cset_32(X15, Condition::Ne);
            self.asm.and_reg_64(X12, X12, X15);
            self.asm.cmp_reg_64(X12, XZR);
            self.asm.csel_64(X11, X11, XZR, Condition::Ne);
            if insn.size == 4 {
                self.asm.tst_reg_32(X11, X11);
            } else {
                self.asm.tst_reg_64(X11, X11);
            }
            self.asm.strb_uoff(XZR, X19, CF);
            self.asm.strb_uoff(XZR, X19, OF);
            self.asm.cset_32(X12, Condition::Eq);
            self.asm.strb_uoff(X12, X19, ZF);
        } else {
            self.asm.load_imm_64(X14, 64);
            self.asm.sub_reg_64(X14, X14, X13);
            self.asm.load_imm_64(X15, u64::MAX);
            self.asm.lsrv(X15, X15, X14, true);
            self.asm.cmp_reg_64(X13, XZR);
            self.asm.csel_64(X15, XZR, X15, Condition::Eq);
            self.asm.and_reg_64(X14, X9, X15);
            self.asm.load_imm_64(X15, bits);
            self.asm.cmp_reg_64(X13, X15);
            self.asm.csel_64(X11, X9, X14, Condition::Cs);
            self.asm.cset_32(X12, Condition::Cs);
            self.asm.strb_uoff(X12, X19, CF);
            self.asm.strb_uoff(XZR, X19, OF);
            if insn.size == 4 {
                self.asm.tst_reg_32(X11, X11);
            } else {
                self.asm.tst_reg_64(X11, X11);
            }
            self.asm.cset_32(X12, Condition::Eq);
            self.asm.strb_uoff(X12, X19, ZF);
            self.asm.cset_32(X12, Condition::Mi);
            self.asm.strb_uoff(X12, X19, SF);
        }
        self.store_reg(insn.reg, insn.size, X11);
    }

    /// Lower SSE4.2 CRC32 through the corresponding-width AArch64 CRC32C
    /// instruction. The x86 instruction consumes source bytes low-first, which
    /// is the same byte order implemented by CRC32CB/CH/CW/CX.
    fn crc32(&mut self, insn: &Insn, completed: usize) {
        self.load_rm(X10, insn, completed);
        match insn.rm_size {
            1 => self.asm.uxtb_32(X10, X10),
            2 => self.asm.uxth_32(X10, X10),
            4 => self.asm.mov_reg_32(X10, X10),
            _ => {}
        }
        self.load_reg(X9, insn.reg);
        self.asm.mov_reg_32(X9, X9);
        self.asm.crc32c(X11, X9, X10, insn.rm_size);
        self.store_reg(insn.reg, insn.size.max(4), X11);
    }

    /// Lower RORX. AArch64 uses the same operand-width count mask as x86.
    fn rorx(&mut self, insn: &Insn, completed: usize) {
        self.load_rm(X9, insn, completed);
        let bits = 8 * insn.size;
        let count = (insn.imm as u8) & (bits - 1);
        if count == 0 {
            if insn.size == 4 {
                self.asm.mov_reg_32(X11, X9);
            } else {
                self.asm.mov_reg_64(X11, X9);
            }
        } else {
            self.asm.ror_imm(X11, X9, count, insn.size == 8);
        }
        self.store_reg(insn.reg, insn.size, X11);
    }

    /// Extend both multiplication inputs exactly as the x86 signed or
    /// unsigned form reads them.
    fn extend_product_inputs(&mut self, size: u8, signed: bool) {
        if signed {
            self.sign_extend(X9, size);
            self.sign_extend(X10, size);
        } else {
            self.zero_extend(X9, size);
            self.zero_extend(X10, size);
        }
    }

    /// Lower the locked memory forms admitted by [`locked_atomic_native`].
    /// The resolver proves a naturally aligned dense target and holds the
    /// parallel write stripes for exactly the host atomic instruction. Every
    /// other shape goes through shared semantics before state changes, so
    /// unaligned and sparse operations keep the conservative atomic model.
    fn locked_atomic(&mut self, insn: &Insn, completed: usize, live: u8) {
        let Some(RmOperand::Mem(operand)) = insn.rm else {
            unreachable!("locked atomic requires a memory destination")
        };
        self.effective_address(&operand, true);
        self.asm.movz_64(X2, u16::from(insn.size), 0);
        self.call_helper(atomic_begin_helper as *const () as u64);
        self.asm.mov_reg_64(X21, X0);
        let unsupported = self.asm.current_offset();
        self.asm.cbz_64(X21, 0);

        let scratch = BLOCK_CTX_VECTOR_SCRATCH_OFFSET;
        match insn.op {
            Op::Add
            | Op::Adc
            | Op::Sub
            | Op::Sbb
            | Op::Or
            | Op::And
            | Op::Xor
            | Op::Inc
            | Op::Dec
            | Op::Not => {
                match insn.encoding {
                    Encoding::RmReg => self.load_reg(X10, insn.reg),
                    Encoding::RmImm => self.asm.load_imm_64(X10, insn.imm),
                    Encoding::Rm => self
                        .asm
                        .load_imm_64(X10, u64::from(matches!(insn.op, Op::Inc | Op::Dec))),
                    _ => unreachable!("locked ALU source encoding"),
                }
                self.zero_extend(X10, insn.size);
                match insn.op {
                    Op::Add | Op::Adc | Op::Inc => {
                        self.asm.mov_reg_64(X12, X10);
                        if insn.op == Op::Adc {
                            self.asm.ldrb_uoff(X13, X19, CF);
                            self.asm.add_reg_64(X12, X12, X13);
                            self.zero_extend(X12, insn.size);
                        }
                        self.asm.ldaddal(insn.size, X12, X11, X21);
                    }
                    Op::Sub | Op::Sbb | Op::Dec => {
                        self.asm.mov_reg_64(X12, X10);
                        if insn.op == Op::Sbb {
                            self.asm.ldrb_uoff(X13, X19, CF);
                            self.asm.add_reg_64(X12, X12, X13);
                            self.zero_extend(X12, insn.size);
                        }
                        self.asm.sub_reg_64(X12, XZR, X12);
                        self.asm.ldaddal(insn.size, X12, X11, X21);
                    }
                    Op::Or => {
                        self.asm.mov_reg_64(X12, X10);
                        self.asm.ldsetal(insn.size, X12, X11, X21);
                    }
                    Op::And => {
                        self.asm.mvn_64(X12, X10);
                        self.asm.ldclral(insn.size, X12, X11, X21);
                    }
                    Op::Not => {
                        self.asm.load_imm_64(X12, u64::MAX);
                        self.asm.ldeoral(insn.size, X12, X11, X21);
                    }
                    _ => {
                        self.asm.mov_reg_64(X12, X10);
                        self.asm.ldeoral(insn.size, X12, X11, X21);
                    }
                }
                self.asm.str_uoff_64(X11, X20, scratch);
                self.asm.str_uoff_64(X10, X20, scratch + 8);
                self.call_helper(atomic_end_helper as *const () as u64);
                self.asm.ldr_uoff_64(X9, X20, scratch);
                self.asm.ldr_uoff_64(X10, X20, scratch + 8);
                if live & insn.op.flags_written() != 0 {
                    self.compute(insn.op, insn.size);
                    self.store_flags(insn.op, insn.size, live);
                }
            }
            Op::Xadd => {
                self.load_reg(X10, insn.reg);
                self.zero_extend(X10, insn.size);
                self.asm.ldaddal(insn.size, X10, X11, X21);
                self.asm.str_uoff_64(X11, X20, scratch);
                self.asm.str_uoff_64(X10, X20, scratch + 8);
                self.call_helper(atomic_end_helper as *const () as u64);
                self.asm.ldr_uoff_64(X9, X20, scratch);
                self.asm.ldr_uoff_64(X10, X20, scratch + 8);
                self.store_reg(insn.reg, insn.size, X9);
                if live & insn.op.flags_written() != 0 {
                    self.compute(Op::Add, insn.size);
                    self.store_flags(Op::Add, insn.size, live);
                }
            }
            Op::Xchg => {
                self.load_reg(X10, insn.reg);
                self.zero_extend(X10, insn.size);
                self.asm.swpal(insn.size, X10, X11, X21);
                self.asm.str_uoff_64(X11, X20, scratch);
                self.call_helper(atomic_end_helper as *const () as u64);
                self.asm.ldr_uoff_64(X9, X20, scratch);
                self.store_reg(insn.reg, insn.size, X9);
            }
            Op::Cmpxchg => {
                let accumulator = RegOperand {
                    index: Register::Rax as u8,
                    high: false,
                };
                self.load_reg(X9, accumulator);
                self.zero_extend(X9, insn.size);
                self.load_reg(X10, insn.reg);
                self.zero_extend(X10, insn.size);
                self.asm.casal(insn.size, X9, X10, X21);
                self.asm.str_uoff_64(X9, X20, scratch);
                self.call_helper(atomic_end_helper as *const () as u64);
                self.asm.ldr_uoff_64(X10, X20, scratch);
                self.load_reg(X9, accumulator);
                self.zero_extend(X9, insn.size);
                self.compute(Op::Sub, insn.size);
                self.store_cmpxchg_flags(insn.size, live);
                // The accumulator is architecturaly written only on a
                // mismatch. In particular a matching 32-bit comparison must
                // not zero the upper half of RAX.
                self.asm.ldr_uoff_64(X10, X20, scratch);
                self.load_reg(X9, accumulator);
                self.zero_extend(X9, insn.size);
                self.asm.cmp_reg_64(X9, X10);
                let skip_write = self.asm.current_offset();
                self.asm.b_cond(Condition::Eq, 0);
                self.store_reg(accumulator, insn.size, X10);
                let after_write = self.asm.current_offset();
                self.asm.patch_b_cond(
                    skip_write,
                    Condition::Eq,
                    after_write as i32 - skip_write as i32,
                );
            }
            Op::Bts | Op::Btr | Op::Btc => {
                let bit_index = (insn.imm & u64::from(8 * insn.size - 1)) as u8;
                self.asm.load_imm_64(X10, 1_u64 << bit_index);
                match insn.op {
                    Op::Bts => self.asm.ldsetal(insn.size, X10, X11, X21),
                    Op::Btr => self.asm.ldclral(insn.size, X10, X11, X21),
                    _ => self.asm.ldeoral(insn.size, X10, X11, X21),
                }
                self.asm.str_uoff_64(X11, X20, scratch);
                self.call_helper(atomic_end_helper as *const () as u64);
                if live & insn.op.flags_written() != 0 {
                    self.asm.ldr_uoff_64(X9, X20, scratch);
                    self.extract_bit(X12, X9, bit_index);
                    self.asm.strb_uoff(X12, X19, CF);
                }
            }
            _ => unreachable!("not a locked atomic operation"),
        }

        let done = self.asm.current_offset();
        self.asm.b(0);
        let slow = self.asm.current_offset();
        self.asm
            .patch_cbz_64(unsupported, slow as i32 - unsupported as i32);
        self.call_semantics(insn, completed);
        let end = self.asm.current_offset();
        self.asm.patch_b(done, end as i32 - done as i32);
    }

    /// High half of the product in X12. X11 is the low half. For narrow
    /// products the complete product is already in X11, so the high half is a
    /// logical extraction; only 64-bit products need the widening multiply.
    fn multiply_high(&mut self, size: u8, signed: bool) {
        if size == 8 {
            if signed {
                self.asm.smulh_64(X12, X9, X10);
            } else {
                self.asm.umulh_64(X12, X9, X10);
            }
        } else {
            self.asm.lsr_imm_64(X12, X11, 8 * size);
        }
    }

    /// Emit the x86 truncation test shared by MUL, IMUL and IMUL2. X11 holds
    /// the low product; for 64-bit inputs X12 is the high half, while narrower
    /// products fit completely in X11. X15 receives 1 when the width-truncated
    /// result is not exactly representable. X13 is scratch.
    fn multiply_overflow(&mut self, size: u8, signed: bool) {
        if signed {
            if size == 8 {
                // The high half must be the sign replication of the low half.
                self.asm.tst_reg_64(X11, X11);
                self.asm.cset_32(X13, Condition::Mi);
                self.asm.sub_reg_64(X13, XZR, X13);
                self.asm.cmp_reg_64(X12, X13);
            } else {
                // A narrow signed product fits in X11. It overflows exactly
                // when it differs from the sign-extension of its truncated
                // low operand-width result.
                self.asm.mov_reg_64(X13, X11);
                self.sign_extend(X13, size);
                self.asm.cmp_reg_64(X11, X13);
            }
        } else {
            // For an unsigned product the high half must be zero. Narrow
            // products have their high half in bits `bits` and above of X11;
            // the caller has already shifted those bits into X12.
            self.asm.tst_reg_64(X12, X12);
        }
        self.asm.cset_32(X15, Condition::Ne);
    }

    /// Commit CF and OF from X15 when they are live. Every other flag is
    /// architecturally undefined after a multiply and keeps its value here,
    /// matching the shared semantics.
    fn store_multiply_flags(&mut self, live: u8) {
        if live & CF_BIT != 0 {
            self.asm.strb_uoff(X15, X19, CF);
        }
        if live & OF_BIT != 0 {
            self.asm.strb_uoff(X15, X19, OF);
        }
    }

    /// Lower legacy one-operand MUL and IMUL: accumulator times r/m into
    /// RDX:RAX (or AX for the byte form), with CF and OF equal to truncation.
    fn multiply(&mut self, insn: &Insn, completed: usize, live: u8) {
        let signed = insn.op == Op::Imul;
        // A memory multiplicand clobbers X9 while its address is formed, so
        // read it before the accumulator.
        self.load_rm(X10, insn, completed);
        self.load_reg(
            X9,
            RegOperand {
                index: Register::Rax as u8,
                high: false,
            },
        );
        self.extend_product_inputs(insn.size, signed);
        self.asm.mul_64(X11, X9, X10);
        self.multiply_high(insn.size, signed);
        self.multiply_overflow(insn.size, signed);
        self.store_multiply_flags(live);
        let rax = RegOperand {
            index: Register::Rax as u8,
            high: false,
        };
        if insn.size == 1 {
            // The byte product is written as AX: low byte in AL, high byte in
            // AH, with the upper 48 bits of RAX preserved by the word merge.
            self.store_reg(rax, 2, X11);
        } else {
            self.store_reg(rax, insn.size, X11);
            self.store_reg(
                RegOperand {
                    index: Register::Rdx as u8,
                    high: false,
                },
                insn.size,
                X12,
            );
        }
    }

    /// Lower two- and three-operand IMUL. Only the width-truncated product is
    /// written to the explicit destination; CF and OF report signed truncation.
    fn imul2(&mut self, insn: &Insn, completed: usize, live: u8) {
        match insn.encoding {
            Encoding::RegRm => {
                // Form the memory source before loading the destination into
                // X9: effective-address generation uses X9 as scratch.
                self.load_rm(X10, insn, completed);
                self.load_reg(X9, insn.reg);
            }
            Encoding::RegRmImm => {
                self.load_rm(X9, insn, completed);
                self.asm.load_imm_64(X10, insn.imm);
            }
            _ => unreachable!("IMUL2 has only register forms"),
        }
        self.extend_product_inputs(insn.size, true);
        self.asm.mul_64(X11, X9, X10);
        self.multiply_high(insn.size, true);
        self.multiply_overflow(insn.size, true);
        self.store_multiply_flags(live);
        self.store_reg(insn.reg, insn.size, X11);
    }

    /// Extract one bit into the low bit of `xd`, using a 64-bit extraction
    /// when the bit number is outside the 32-bit encoding range.
    fn extract_bit(&mut self, xd: u8, xn: u8, bit: u8) {
        if bit < 32 {
            self.asm.ubfx_bit_32(xd, xn, bit);
        } else {
            self.asm.ubfx_bit_64(xd, xn, bit);
        }
    }

    /// Count of a legacy shift in X14, after the x86 width-dependent mask.
    fn shift_count(&mut self, insn: &Insn) {
        match insn.encoding {
            Encoding::RmImm | Encoding::RmRegImm => self.asm.load_imm_64(X14, insn.imm),
            Encoding::RmOne => self.asm.load_imm_64(X14, 1),
            Encoding::RmCl | Encoding::RmRegCl => {
                self.asm
                    .ldrb_uoff(X14, X19, reg_offset(Register::Rcx as u8))
            }
            _ => unreachable!("legacy shift count encoding"),
        }
        self.asm
            .load_imm_64(X13, if insn.size == 8 { 0x3F } else { 0x1F });
        self.asm.and_reg_64(X14, X14, X13);
    }

    /// Pack one zero-or-one flag value from `value` into X16 at `position`.
    /// X13 is scratch.
    fn pack_shift_flag(&mut self, value: u8, position: u8) {
        if position == 0 {
            self.asm.orr_reg_64(X16, X16, value);
        } else {
            self.asm.lsl_imm_64(X13, value, position);
            self.asm.orr_reg_64(X16, X16, X13);
        }
    }

    /// Form the exact final CF of SHL/SHR/SAR in X15. X9 is the extended
    /// input and X14 the nonzero masked count. For the architecturally
    /// undefined narrow cases the shared semantics keep the old CF, so the
    /// same final value is selected here.
    fn shift_carry(&mut self, insn: &Insn) {
        let bits = 8 * insn.size;
        if insn.op == Op::Shl {
            // The last bit shifted out is input bit `bits - count`.
            self.asm.load_imm_64(X13, u64::from(bits));
            self.asm.sub_reg_64(X13, X13, X14);
            self.asm.lsrv(X12, X9, X13, true);
        } else {
            // Right shifts carry input bit `count - 1`.
            self.asm.load_imm_64(X13, 1);
            self.asm.sub_reg_64(X13, X14, X13);
            self.asm.lsrv(X12, X9, X13, true);
        }
        self.asm.ubfx_bit_32(X12, X12, 0);
        if insn.op != Op::Sar {
            self.asm.load_imm_64(X13, u64::from(bits));
            self.asm.cmp_reg_64(X14, X13);
            self.asm.ldrb_uoff(X13, X19, CF);
            // CS means count >= bits unsigned. SHL and SHR keep the old CF in
            // that undefined case; SAR has a defined sign-fill carry.
            self.asm.csel_64(X15, X13, X12, Condition::Cs);
        } else {
            self.asm.mov_reg_64(X15, X12);
        }
        self.asm.mov_reg_64(X16, XZR);
        self.pack_shift_flag(X15, 0);
    }

    /// Pack ZF, SF, PF and the final OF of SHL/SHR/SAR into X16 bits 1..4.
    /// X11 is the width-truncated result, X9 the extended input, X14 the
    /// count and X15 the final CF. X12, X13 and X17 are scratch.
    fn pack_shift_result_flags(&mut self, insn: &Insn) {
        let sign = 8 * insn.size - 1;
        // ZF.
        self.asm.tst_reg_64(X11, X11);
        self.asm.cset_32(X12, Condition::Eq);
        self.pack_shift_flag(X12, 1);
        // SF is the sign bit at the x86 operand width.
        self.extract_bit(X12, X11, sign);
        self.pack_shift_flag(X12, 2);
        // OF is defined only for count one. Compute its count-one value, then
        // select the old OF for every other count so the packed value can be
        // committed unconditionally after a successful memory store.
        match insn.op {
            Op::Shl => {
                self.extract_bit(X12, X11, sign);
                self.asm.eor_reg_64(X12, X12, X15);
            }
            Op::Shr => self.extract_bit(X12, X9, sign),
            _ => self.asm.mov_reg_64(X12, XZR),
        }
        self.asm.ldrb_uoff(X13, X19, OF);
        self.asm.load_imm_64(X17, 1);
        self.asm.cmp_reg_64(X14, X17);
        self.asm.csel_64(X12, X12, X13, Condition::Eq);
        self.pack_shift_flag(X12, 3);
        // PF is even parity of the low result byte.
        self.asm.eor_lsr_32(X12, X11, X11, 4);
        self.asm.eor_lsr_32(X12, X12, X12, 2);
        self.asm.eor_lsr_32(X12, X12, X12, 1);
        self.asm.load_imm_64(X13, 1);
        self.asm.bic_reg_32(X12, X13, X12);
        self.pack_shift_flag(X12, 4);
    }

    /// Commit the packed shift flags that are live. Bit positions in X16 are
    /// CF, ZF, SF, OF and PF in bits 0..4. AF is not written by x86 shifts in
    /// the shared semantics and therefore has no packed bit.
    fn store_shift_flags(&mut self, live: u8) {
        for (bit, offset, position) in [
            (CF_BIT, CF, 0),
            (ZF_BIT, ZF, 1),
            (SF_BIT, SF, 2),
            (OF_BIT, OF, 3),
            (PF_BIT, PF, 4),
        ] {
            if live & bit != 0 {
                self.asm.ubfx_bit_32(X12, X16, position);
                self.asm.strb_uoff(X12, X19, offset);
            }
        }
    }

    /// If a 16-bit double shift has a count above its operand width, replace
    /// the candidate flag in `value` with the old architectural flag. The
    /// shared semantics keeps every flag in that undefined case. X13 and X17
    /// are scratch. Wider forms cannot exceed their width after the x86 count
    /// mask, so they emit no code here.
    fn merge_double_shift_flag(&mut self, insn: &Insn, value: u8, offset: u32) {
        if insn.size != 2 {
            return;
        }
        self.asm.load_imm_64(X17, 16);
        self.asm.cmp_reg_64(X14, X17);
        self.asm.ldrb_uoff(X13, X19, offset);
        self.asm.csel_64(value, value, X13, Condition::Ls);
    }

    /// Pack the final flags of SHLD/SHRD. X11 is the width-truncated result,
    /// X15 the candidate CF, X21 the original destination and X14 the masked
    /// nonzero count. AF is never written by the shared semantics.
    fn pack_double_shift_flags(&mut self, insn: &Insn) {
        self.merge_double_shift_flag(insn, X15, CF);
        self.asm.mov_reg_64(X16, XZR);
        self.pack_shift_flag(X15, 0);

        self.asm.tst_reg_64(X11, X11);
        self.asm.cset_32(X12, Condition::Eq);
        self.merge_double_shift_flag(insn, X12, ZF);
        self.pack_shift_flag(X12, 1);

        self.extract_bit(X12, X11, 8 * insn.size - 1);
        self.merge_double_shift_flag(insn, X12, SF);
        self.pack_shift_flag(X12, 2);

        // Count-one OF is the XOR of the old and new destination signs. Other
        // counts preserve OF. A count above the width is never one, so it is
        // already handled by that selection.
        self.extract_bit(X12, X11, 8 * insn.size - 1);
        self.extract_bit(X13, X21, 8 * insn.size - 1);
        self.asm.eor_reg_64(X12, X12, X13);
        self.asm.ldrb_uoff(X13, X19, OF);
        self.asm.load_imm_64(X17, 1);
        self.asm.cmp_reg_64(X14, X17);
        self.asm.csel_64(X12, X12, X13, Condition::Eq);
        self.pack_shift_flag(X12, 3);

        // PF is even parity of the low result byte.
        self.asm.eor_lsr_32(X12, X11, X11, 4);
        self.asm.eor_lsr_32(X12, X12, X12, 2);
        self.asm.eor_lsr_32(X12, X12, X12, 1);
        self.asm.load_imm_64(X13, 1);
        self.asm.bic_reg_32(X12, X13, X12);
        self.merge_double_shift_flag(insn, X12, PF);
        self.pack_shift_flag(X12, 4);
    }

    /// Lower SHLD/SHRD. Word and dword forms build the complete double-width
    /// pair in one host qword; qword forms use the usual two-register double
    /// shift. Count zero runs shared semantics before anything is read, and
    /// flags are committed only after a memory destination store succeeds.
    fn double_shift(&mut self, insn: &Insn, completed: usize, live: u8) {
        self.shift_count(insn);
        let zero_branch = self.asm.current_offset();
        self.asm.cbz_64(X14, 0);

        self.load_rm(X9, insn, completed);
        // Same caller-saved-count reload as the rotate and shift lowerings.
        if insn.memory().is_some() {
            self.shift_count(insn);
        }
        self.zero_extend(X9, insn.size);
        self.load_reg(X10, insn.reg);
        self.zero_extend(X10, insn.size);
        self.asm.mov_reg_64(X21, X9);
        let bits = 8 * insn.size;

        if insn.size == 8 {
            if insn.op == Op::Shld {
                // High half of (dst:src) shifted left.
                self.asm.lslv(X11, X9, X14, true);
                self.asm.load_imm_64(X12, 64);
                self.asm.sub_reg_64(X12, X12, X14);
                self.asm.lsrv(X13, X10, X12, true);
                self.asm.orr_reg_64(X11, X11, X13);
                // CF is the last high-half bit shifted out.
                self.asm.load_imm_64(X12, 64);
                self.asm.sub_reg_64(X12, X12, X14);
                self.asm.lsrv(X15, X9, X12, true);
                self.asm.ubfx_bit_32(X15, X15, 0);
            } else {
                // Low half of (src:dst) shifted right.
                self.asm.lsrv(X11, X9, X14, true);
                self.asm.load_imm_64(X12, 64);
                self.asm.sub_reg_64(X12, X12, X14);
                self.asm.lslv(X13, X10, X12, true);
                self.asm.orr_reg_64(X11, X11, X13);
                // CF is the last low-half bit shifted out.
                self.asm.load_imm_64(X12, 1);
                self.asm.sub_reg_64(X12, X14, X12);
                self.asm.lsrv(X15, X9, X12, true);
                self.asm.ubfx_bit_32(X15, X15, 0);
            }
        } else if insn.op == Op::Shld {
            // Pair dst:src fits exactly in one host qword.
            self.asm.lsl_imm_64(X9, X9, bits);
            self.asm.orr_reg_64(X9, X9, X10);
            self.asm.lslv(X11, X9, X14, true);
            self.asm.lsr_imm_64(X11, X11, bits);
            self.zero_extend(X11, insn.size);
            self.asm.load_imm_64(X12, u64::from(2 * bits));
            self.asm.sub_reg_64(X12, X12, X14);
            self.asm.lsrv(X15, X9, X12, true);
            self.asm.ubfx_bit_32(X15, X15, 0);
        } else {
            // Pair src:dst fits exactly in one host qword.
            self.asm.lsl_imm_64(X10, X10, bits);
            self.asm.orr_reg_64(X9, X10, X9);
            self.asm.lsrv(X11, X9, X14, true);
            self.zero_extend(X11, insn.size);
            self.asm.load_imm_64(X12, 1);
            self.asm.sub_reg_64(X12, X14, X12);
            self.asm.lsrv(X15, X9, X12, true);
            self.asm.ubfx_bit_32(X15, X15, 0);
        }

        self.pack_double_shift_flags(insn);
        self.finish_rotate(insn, completed, live, zero_branch);
    }

    /// Rotate amount in X13 for RCL/RCR, reduced modulo the operand width
    /// plus the carry bit. RCL rotates left by that amount; RCR is converted
    /// to the equivalent left rotation. X12 and X17 are scratch.
    fn carry_rotate_amount(&mut self, insn: &Insn) {
        let width = u64::from(8 * insn.size + 1);
        if insn.size <= 2 {
            self.asm.load_imm_64(X12, width);
            self.asm.udiv_64(X17, X14, X12);
            self.asm.mul_64(X17, X17, X12);
            self.asm.sub_reg_64(X13, X14, X17);
        } else {
            // A masked count is below 32 for dword forms and below 64 for
            // qword forms, hence already below the 33- or 65-position ring.
            self.asm.mov_reg_64(X13, X14);
        }
        if insn.op == Op::Rcr {
            self.asm.load_imm_64(X12, width);
            self.asm.sub_reg_64(X13, X12, X13);
            self.asm.cmp_reg_64(X13, X12);
            self.asm.csel_64(X13, XZR, X13, Condition::Eq);
        }
    }

    /// Pack the final CF and OF of a rotate into X16 positions 0 and 3, and
    /// the unchanged ZF/SF/PF values into positions 1, 2 and 4. X11 is the
    /// width-truncated result, X14 the original masked count and X15 the
    /// final CF. X12, X13 and X17 are scratch.
    fn pack_rotate_flags(&mut self, insn: &Insn) {
        self.asm.mov_reg_64(X16, XZR);
        self.pack_shift_flag(X15, 0);
        for (offset, position) in [(ZF, 1), (SF, 2), (PF, 4)] {
            self.asm.ldrb_uoff(X12, X19, offset);
            self.pack_shift_flag(X12, position);
        }
        // Count-one OF is sign xor CF for RCL, and the XOR of the top two
        // result bits for RCR. Other counts preserve OF.
        self.extract_bit(X12, X11, 8 * insn.size - 1);
        if insn.op == Op::Rcl {
            self.asm.eor_reg_64(X12, X12, X15);
        } else {
            self.extract_bit(X13, X11, 8 * insn.size - 2);
            self.asm.eor_reg_64(X12, X12, X13);
        }
        self.asm.ldrb_uoff(X13, X19, OF);
        self.asm.load_imm_64(X17, 1);
        self.asm.cmp_reg_64(X14, X17);
        self.asm.csel_64(X12, X12, X13, Condition::Eq);
        self.pack_shift_flag(X12, 3);
    }

    /// Complete a rotate-like instruction after X16 has been packed: store
    /// the result, commit the packed flags only after any memory store has
    /// succeeded, and jump over the zero-count shared-semantics path.
    fn finish_rotate(&mut self, insn: &Insn, completed: usize, live: u8, zero_branch: usize) {
        if insn.memory().is_some() {
            self.asm
                .str_uoff_64(X16, X20, BLOCK_CTX_VECTOR_SCRATCH_OFFSET);
            self.store_rm(insn, X11, completed);
            self.asm
                .ldr_uoff_64(X16, X20, BLOCK_CTX_VECTOR_SCRATCH_OFFSET);
        } else {
            self.store_rm(insn, X11, completed);
        }
        self.store_shift_flags(live);

        let end_branch = self.asm.current_offset();
        self.asm.b(0);
        let zero = self.asm.current_offset();
        self.asm
            .patch_cbz_64(zero_branch, zero as i32 - zero_branch as i32);
        // The shared semantics performs the destination write even for a
        // masked count of zero. Besides being a no-op value-wise, that write
        // retains its permission check and the canonicalizing effect of a
        // 32-bit register write. No flags are committed on this path.
        self.load_rm(X11, insn, completed);
        self.store_rm(insn, X11, completed);
        let end = self.asm.current_offset();
        self.asm.patch_b(end_branch, end as i32 - end_branch as i32);
    }

    /// Lower register and memory RCL/RCR. Byte, word and dword rings fit in
    /// one host qword and rotate exactly. The qword ring has 65 positions,
    /// but the x86 count mask limits the rotation to 1..63, so the two
    /// shifting expressions below need only correct the shift-by-64 case.
    fn carry_rotate(&mut self, insn: &Insn, completed: usize, live: u8) {
        self.shift_count(insn);
        let zero_branch = self.asm.current_offset();
        self.asm.cbz_64(X14, 0);

        self.load_rm(X9, insn, completed);
        // Same caller-saved-count reload as the other rotate lowerings.
        if insn.memory().is_some() {
            self.shift_count(insn);
        }
        self.zero_extend(X9, insn.size);
        let bits = 8 * insn.size;
        self.carry_rotate_amount(insn);

        if insn.size == 8 {
            self.asm.ldrb_uoff(X15, X19, CF);
            if insn.op == Op::Rcl {
                // result = value << r | value >> (65-r) | cf << (r-1).
                self.asm.lslv(X10, X9, X14, true);
                self.asm.load_imm_64(X12, 65);
                self.asm.sub_reg_64(X12, X12, X14);
                self.asm.lsrv(X13, X9, X12, true);
                // ARM variable shifts use the count modulo 64. The right
                // shift is mathematically zero exactly when its count is 64.
                self.asm.load_imm_64(X17, 64);
                self.asm.cmp_reg_64(X12, X17);
                self.asm.cset_32(X17, Condition::Ne);
                self.asm.sub_reg_64(X17, XZR, X17);
                self.asm.and_reg_64(X13, X13, X17);
                self.asm.orr_reg_64(X10, X10, X13);
                self.asm.load_imm_64(X12, 1);
                self.asm.sub_reg_64(X12, X14, X12);
                self.asm.lslv(X13, X15, X12, true);
                self.asm.orr_reg_64(X10, X10, X13);
                // The bit entering CF is input bit 64-r.
                self.asm.load_imm_64(X12, 64);
                self.asm.sub_reg_64(X12, X12, X14);
                self.asm.lsrv(X15, X9, X12, true);
                self.asm.ubfx_bit_32(X15, X15, 0);
            } else {
                // result = value >> r | value << (65-r) | cf << (64-r).
                self.asm.lsrv(X10, X9, X14, true);
                self.asm.load_imm_64(X12, 65);
                self.asm.sub_reg_64(X12, X12, X14);
                self.asm.lslv(X13, X9, X12, true);
                // As above, a host shift count of 64 must contribute zero.
                self.asm.load_imm_64(X17, 64);
                self.asm.cmp_reg_64(X12, X17);
                self.asm.cset_32(X17, Condition::Ne);
                self.asm.sub_reg_64(X17, XZR, X17);
                self.asm.and_reg_64(X13, X13, X17);
                self.asm.orr_reg_64(X10, X10, X13);
                self.asm.load_imm_64(X12, 64);
                self.asm.sub_reg_64(X12, X12, X14);
                self.asm.lslv(X13, X15, X12, true);
                self.asm.orr_reg_64(X10, X10, X13);
                // The bit entering CF is input bit r-1.
                self.asm.load_imm_64(X12, 1);
                self.asm.sub_reg_64(X12, X14, X12);
                self.asm.lsrv(X15, X9, X12, true);
                self.asm.ubfx_bit_32(X15, X15, 0);
            }
            self.asm.mov_reg_64(X11, X10);
        } else {
            // Put CF above the operand and rotate the width+1 bit ring in one
            // host qword. X13 is the equivalent left rotation.
            self.asm.ldrb_uoff(X12, X19, CF);
            self.asm.lsl_imm_64(X12, X12, bits);
            self.asm.orr_reg_64(X9, X9, X12);
            self.asm.lslv(X10, X9, X13, true);
            self.asm.load_imm_64(X12, u64::from(bits + 1));
            self.asm.sub_reg_64(X12, X12, X13);
            self.asm.lsrv(X12, X9, X12, true);
            self.asm.orr_reg_64(X10, X10, X12);
            let ring_mask = (1_u64 << (bits + 1)) - 1;
            self.asm.load_imm_64(X12, ring_mask);
            self.asm.and_reg_64(X10, X10, X12);
            // An effective rotation of zero returns the original ring.
            self.asm.cmp_reg_64(X13, XZR);
            self.asm.csel_64(X10, X9, X10, Condition::Eq);
            self.extract_bit(X15, X10, bits);
            self.asm.mov_reg_64(X11, X10);
            self.zero_extend(X11, insn.size);
        }

        self.pack_rotate_flags(insn);
        self.finish_rotate(insn, completed, live, zero_branch);
    }

    /// Lower register and memory ROL/ROR. Narrow operands are first replicated
    /// through a full host qword; because 8, 16 and 32 divide 64, one 64-bit
    /// rotate then has the exact width-dependent x86 rotation in its low bits.
    /// A masked count of zero takes the shared-semantics path before any read.
    fn rotate(&mut self, insn: &Insn, completed: usize, live: u8) {
        self.shift_count(insn);
        let zero_branch = self.asm.current_offset();
        self.asm.cbz_64(X14, 0);

        self.load_rm(X9, insn, completed);
        // The count in X14 does not survive the memory access: helpers are
        // free to clobber every caller-saved register, so reload it.
        if insn.memory().is_some() {
            self.shift_count(insn);
        }
        self.zero_extend(X9, insn.size);
        let bits = 8 * insn.size;
        let lane_mask = u64::from(bits - 1);
        // X13 is the rotate-right amount: count modulo the lane width for
        // ROR, and its complement for ROL.
        self.asm.load_imm_64(X12, lane_mask);
        self.asm.and_reg_64(X13, X14, X12);
        if insn.op == Op::Rol {
            self.asm.load_imm_64(X12, u64::from(bits));
            self.asm.sub_reg_64(X13, X12, X13);
            self.asm.load_imm_64(X12, lane_mask);
            self.asm.and_reg_64(X13, X13, X12);
        }
        if insn.size != 8 {
            let replication = match insn.size {
                1 => 0x0101_0101_0101_0101,
                2 => 0x0001_0001_0001_0001,
                _ => 0x0000_0001_0000_0001,
            };
            self.asm.load_imm_64(X12, replication);
            self.asm.mul_64(X9, X9, X12);
        }
        self.asm.rorv(X11, X9, X13, true);
        self.zero_extend(X11, insn.size);

        // CF is bit 0 after ROL and the operand sign bit after ROR.
        if insn.op == Op::Rol {
            self.extract_bit(X15, X11, 0);
        } else {
            self.extract_bit(X15, X11, bits - 1);
        }
        self.asm.mov_reg_64(X16, XZR);
        self.pack_shift_flag(X15, 0);
        // Rotates do not write ZF, SF or PF. Pack their old values so the
        // common commit path can rewrite them unchanged when they are live.
        for (offset, position) in [(ZF, 1), (SF, 2), (PF, 4)] {
            self.asm.ldrb_uoff(X12, X19, offset);
            self.pack_shift_flag(X12, position);
        }
        // Count-one OF: sign xor CF for ROL; xor of the top two result bits
        // for ROR. Every other count keeps the old OF.
        if insn.op == Op::Rol {
            self.extract_bit(X12, X11, bits - 1);
            self.asm.eor_reg_64(X12, X12, X15);
        } else {
            self.extract_bit(X12, X11, bits - 1);
            self.extract_bit(X13, X11, bits - 2);
            self.asm.eor_reg_64(X12, X12, X13);
        }
        self.asm.ldrb_uoff(X13, X19, OF);
        self.asm.load_imm_64(X17, 1);
        self.asm.cmp_reg_64(X14, X17);
        self.asm.csel_64(X12, X12, X13, Condition::Eq);
        self.pack_shift_flag(X12, 3);

        if insn.memory().is_some() {
            self.asm
                .str_uoff_64(X16, X20, BLOCK_CTX_VECTOR_SCRATCH_OFFSET);
            self.store_rm(insn, X11, completed);
            self.asm
                .ldr_uoff_64(X16, X20, BLOCK_CTX_VECTOR_SCRATCH_OFFSET);
        } else {
            self.store_rm(insn, X11, completed);
        }
        self.store_shift_flags(live);

        let end_branch = self.asm.current_offset();
        self.asm.b(0);
        let zero = self.asm.current_offset();
        self.asm
            .patch_cbz_64(zero_branch, zero as i32 - zero_branch as i32);
        // The shared semantics performs the destination write even for a
        // masked count of zero. Besides being a no-op value-wise, that write
        // retains its permission check and the canonicalizing effect of a
        // 32-bit register write. No flags are committed on this path.
        self.load_rm(X11, insn, completed);
        self.store_rm(insn, X11, completed);
        let end = self.asm.current_offset();
        self.asm.patch_b(end_branch, end as i32 - end_branch as i32);
    }

    /// Lower register and memory SHL/SHR/SAR. A masked count of zero takes
    /// the shared-semantics path before anything is read or written; nonzero
    /// counts compute every final flag before a memory store and commit those
    /// flags only after the store has succeeded.
    fn shift(&mut self, insn: &Insn, completed: usize, live: u8) {
        self.shift_count(insn);
        let zero_branch = self.asm.current_offset();
        self.asm.cbz_64(X14, 0);

        self.load_rm(X9, insn, completed);
        // As in the rotate lowering, reload the caller-saved count after a
        // memory operand's helper or fast-memory access.
        if insn.memory().is_some() {
            self.shift_count(insn);
        }
        if insn.op == Op::Sar {
            self.sign_extend(X9, insn.size);
        } else {
            self.zero_extend(X9, insn.size);
        }
        self.shift_carry(insn);
        match insn.op {
            Op::Shl => self.asm.lslv(X11, X9, X14, true),
            Op::Shr => self.asm.lsrv(X11, X9, X14, true),
            _ => self.asm.asrv(X11, X9, X14, true),
        }
        self.zero_extend(X11, insn.size);
        self.pack_shift_result_flags(insn);

        if insn.memory().is_some() {
            // vector_scratch is not live in an integer instruction. Use its
            // first qword as spill space because the memory helper may clobber
            // every caller-saved flag input.
            self.asm
                .str_uoff_64(X16, X20, BLOCK_CTX_VECTOR_SCRATCH_OFFSET);
            self.store_rm(insn, X11, completed);
            self.asm
                .ldr_uoff_64(X16, X20, BLOCK_CTX_VECTOR_SCRATCH_OFFSET);
        } else {
            self.store_rm(insn, X11, completed);
        }
        self.store_shift_flags(live);

        let end_branch = self.asm.current_offset();
        self.asm.b(0);
        let zero = self.asm.current_offset();
        self.asm
            .patch_cbz_64(zero_branch, zero as i32 - zero_branch as i32);
        // The shared semantics performs the destination write even for a
        // masked count of zero. Besides being a no-op value-wise, that write
        // retains its permission check and the canonicalizing effect of a
        // 32-bit register write. No flags are committed on this path.
        self.load_rm(X11, insn, completed);
        self.store_rm(insn, X11, completed);
        let end = self.asm.current_offset();
        self.asm.patch_b(end_branch, end as i32 - end_branch as i32);
    }

    /// Emit a bounded 64-iteration unsigned 128-by-64 restoring division
    /// loop. Inputs are the high dividend in X13, low dividend in X9 and the
    /// nonzero divisor in X10, with the high dividend already known to be
    /// below the divisor. Outputs are the quotient in X11 and remainder in
    /// X13. X9, X12, X15 and X17 are clobbered; X14 and X16 are preserved.
    fn emit_div128_loop(&mut self) {
        self.asm.mov_reg_64(X11, XZR);
        self.asm.movz_64(X15, 64, 0);
        let loop_start = self.asm.current_offset();

        // Shift the 65-bit partial remainder left and inject the next low
        // dividend bit. X12 remembers the bit shifted above bit 63.
        self.asm.ubfx_bit_64(X12, X13, 63);
        self.asm.lsl_imm_64(X13, X13, 1);
        self.asm.ubfx_bit_64(X17, X9, 63);
        self.asm.orr_reg_64(X13, X13, X17);
        self.asm.lsl_imm_64(X9, X9, 1);
        self.asm.lsl_imm_64(X11, X11, 1);

        // If the shift produced bit 64, subtraction is mandatory. Otherwise
        // subtract when the low 64 bits are at least the divisor. In both
        // cases modulo-2^64 subtraction is exact because the mathematical
        // difference is below the divisor.
        let carry_branch = self.asm.current_offset();
        self.asm.cbnz_64(X12, 0);
        self.asm.cmp_reg_64(X13, X10);
        let skip_branch = self.asm.current_offset();
        self.asm.b_cond(Condition::Cc, 0);
        let subtract = self.asm.current_offset();
        self.asm
            .patch_cbz_64(carry_branch, subtract as i32 - carry_branch as i32);
        self.asm.sub_reg_64(X13, X13, X10);
        self.asm.movz_64(X17, 1, 0);
        self.asm.orr_reg_64(X11, X11, X17);
        let no_subtract = self.asm.current_offset();
        self.asm.patch_b_cond(
            skip_branch,
            Condition::Cc,
            no_subtract as i32 - skip_branch as i32,
        );

        self.asm.movz_64(X17, 1, 0);
        self.asm.subs_reg_64(X15, X15, X17);
        self.asm.b_cond(
            Condition::Ne,
            loop_start as i32 - self.asm.current_offset() as i32,
        );
    }

    /// Lower the qword forms of DIV and IDIV. Unsigned overflow is detected
    /// exactly by high-dividend >= divisor. Signed forms reduce operand
    /// magnitudes to the same unsigned 128-by-64 division, validate the
    /// sign-dependent quotient limit, then restore quotient and remainder
    /// signs. All exceptional cases re-enter shared semantics before writing
    /// guest state, preserving the exact #DE behavior of the interpreter.
    fn divide64(&mut self, insn: &Insn, completed: usize) {
        let signed = insn.op == Op::Idiv;
        let mut slow_branches = Vec::new();

        self.load_rm(X10, insn, completed);
        let zero_branch = self.asm.current_offset();
        self.asm.cbz_64(X10, 0);
        slow_branches.push(zero_branch);
        self.load_reg(
            X9,
            RegOperand {
                index: Register::Rax as u8,
                high: false,
            },
        );
        self.load_reg(
            X13,
            RegOperand {
                index: Register::Rdx as u8,
                high: false,
            },
        );

        if signed {
            // X16 is the dividend sign and X14 the quotient sign. Both live
            // across the division loop, which deliberately does not use them.
            self.extract_bit(X16, X13, 63);
            self.extract_bit(X12, X10, 63);
            self.asm.eor_reg_64(X14, X12, X16);

            // Absolute value of the 128-bit dividend. The carry into the high
            // half is one exactly when the original low half is zero.
            self.asm.cmp_reg_64(X9, XZR);
            self.asm.cset_32(X12, Condition::Eq);
            self.asm.mvn_64(X17, X13);
            self.asm.add_reg_64(X17, X17, X12);
            self.asm.sub_reg_64(X12, XZR, X9);
            self.asm.cmp_reg_64(X16, XZR);
            self.asm.csel_64(X9, X12, X9, Condition::Ne);
            self.asm.csel_64(X13, X17, X13, Condition::Ne);

            // Absolute value of the divisor, using its saved sign bit.
            self.extract_bit(X12, X10, 63);
            self.asm.sub_reg_64(X17, XZR, X12);
            self.asm.eor_reg_64(X15, X10, X17);
            self.asm.sub_reg_64(X15, X15, X17);
            self.asm.cmp_reg_64(X12, XZR);
            self.asm.csel_64(X10, X15, X10, Condition::Ne);
        }

        // If the high half is not below the divisor the quotient needs at
        // least 65 magnitude bits and cannot be representable in either mode.
        self.asm.cmp_reg_64(X13, X10);
        let overflow_branch = self.asm.current_offset();
        self.asm.b_cond(Condition::Cs, 0);
        slow_branches.push(overflow_branch);

        self.emit_div128_loop();

        if signed {
            // Positive quotients are limited to 2^63-1; negative quotients
            // may have magnitude 2^63. Compare as unsigned magnitudes.
            self.asm.load_imm_64(X12, 1_u64 << 63);
            self.asm.load_imm_64(X17, (1_u64 << 63) - 1);
            self.asm.cmp_reg_64(X14, XZR);
            self.asm.csel_64(X12, X17, X12, Condition::Eq);
            self.asm.cmp_reg_64(X11, X12);
            let signed_overflow = self.asm.current_offset();
            self.asm.b_cond(Condition::Hi, 0);
            slow_branches.push(signed_overflow);

            // Quotient sign is the XOR of the input signs; remainder sign is
            // the dividend sign. ARM/x86 division both truncate toward zero.
            self.asm.cmp_reg_64(X14, XZR);
            self.asm.sub_reg_64(X12, XZR, X11);
            self.asm.csel_64(X11, X12, X11, Condition::Ne);
            self.asm.cmp_reg_64(X16, XZR);
            self.asm.sub_reg_64(X12, XZR, X13);
            self.asm.csel_64(X13, X12, X13, Condition::Ne);
        }

        self.store_reg(
            RegOperand {
                index: Register::Rax as u8,
                high: false,
            },
            8,
            X11,
        );
        self.store_reg(
            RegOperand {
                index: Register::Rdx as u8,
                high: false,
            },
            8,
            X13,
        );

        let end_branch = self.asm.current_offset();
        self.asm.b(0);
        let slow = self.asm.current_offset();
        for at in slow_branches {
            if self.asm.instructions()[at] & 0xff00_0000 == 0x5400_0000 {
                let cond = match self.asm.instructions()[at] & 0xf {
                    0 => Condition::Eq,
                    1 => Condition::Ne,
                    2 => Condition::Cs,
                    3 => Condition::Cc,
                    4 => Condition::Mi,
                    5 => Condition::Pl,
                    6 => Condition::Vs,
                    7 => Condition::Vc,
                    8 => Condition::Hi,
                    9 => Condition::Ls,
                    10 => Condition::Ge,
                    11 => Condition::Lt,
                    12 => Condition::Gt,
                    13 => Condition::Le,
                    _ => Condition::Al,
                };
                self.asm.patch_b_cond(at, cond, slow as i32 - at as i32);
            } else {
                self.asm.patch_cbz_64(at, slow as i32 - at as i32);
            }
        }
        self.call_semantics(insn, completed);
        let end = self.asm.current_offset();
        self.asm.patch_b(end_branch, end as i32 - end_branch as i32);
    }

    /// Lower DIV and IDIV when the double-width dividend fits in one host
    /// register (the byte, word and dword forms). The quotient is validated
    /// before either destination is written; zero divisors and overflow take
    /// the shared-semantics path so their #DE exit is identical.
    fn divide(&mut self, insn: &Insn, completed: usize) {
        let signed = insn.op == Op::Idiv;
        let bits = 8 * insn.size;
        self.load_rm(X10, insn, completed);
        if signed {
            self.sign_extend(X10, insn.size);
        } else {
            self.zero_extend(X10, insn.size);
        }

        let mut slow_branches = Vec::new();
        let zero_branch = self.asm.current_offset();
        self.asm.cbz_64(X10, 0);
        slow_branches.push(zero_branch);

        // Form the double-width dividend in X9. Byte division uses AX; wider
        // forms use RDX:RAX at the operand width.
        self.load_reg(
            X9,
            RegOperand {
                index: Register::Rax as u8,
                high: false,
            },
        );
        if insn.size == 1 {
            if signed {
                self.asm.sxth_64(X9, X9);
            } else {
                self.asm.uxth_32(X9, X9);
            }
        } else {
            self.zero_extend(X9, insn.size);
            self.load_reg(
                X13,
                RegOperand {
                    index: Register::Rdx as u8,
                    high: false,
                },
            );
            self.zero_extend(X13, insn.size);
            self.asm.lsl_imm_64(X13, X13, bits);
            self.asm.orr_reg_64(X9, X9, X13);
            if signed && insn.size == 2 {
                self.asm.sxtw_64(X9, X9);
            }
        }

        if signed {
            self.asm.sdiv_64(X11, X9, X10);
        } else {
            self.asm.udiv_64(X11, X9, X10);
        }

        // Validate the architectural quotient range before committing either
        // half. Out-of-range quotients branch to the same instruction through
        // shared semantics, which raises #DE with no guest state changed.
        if signed {
            let limit = 1_u64 << (bits - 1);
            self.asm.load_imm_64(X14, limit);
            self.asm.cmp_reg_64(X11, X14);
            let at = self.asm.current_offset();
            self.asm.b_cond(Condition::Ge, 0);
            slow_branches.push(at);
            self.asm.load_imm_64(X14, limit.wrapping_neg());
            self.asm.cmp_reg_64(X11, X14);
            let at = self.asm.current_offset();
            self.asm.b_cond(Condition::Lt, 0);
            slow_branches.push(at);
        } else {
            self.asm
                .load_imm_64(X14, u64::MAX >> (64 - 8 * u32::from(insn.size)));
            self.asm.cmp_reg_64(X11, X14);
            let at = self.asm.current_offset();
            self.asm.b_cond(Condition::Hi, 0);
            slow_branches.push(at);
        }

        // Remainder = dividend - quotient * divisor. ARM division truncates
        // toward zero, matching x86 signed division.
        self.asm.mul_64(X12, X11, X10);
        self.asm.sub_reg_64(X12, X9, X12);
        if insn.size == 1 {
            self.asm.uxtb_32(X11, X11);
            self.asm.uxtb_32(X12, X12);
            self.asm.lsl_imm_64(X12, X12, 8);
            self.asm.orr_reg_64(X11, X11, X12);
            self.store_reg(
                RegOperand {
                    index: Register::Rax as u8,
                    high: false,
                },
                2,
                X11,
            );
        } else {
            self.store_reg(
                RegOperand {
                    index: Register::Rax as u8,
                    high: false,
                },
                insn.size,
                X11,
            );
            self.store_reg(
                RegOperand {
                    index: Register::Rdx as u8,
                    high: false,
                },
                insn.size,
                X12,
            );
        }

        let end_branch = self.asm.current_offset();
        self.asm.b(0);
        let slow = self.asm.current_offset();
        for at in slow_branches {
            if self.asm.instructions()[at] & 0xff00_0000 == 0x5400_0000 {
                let cond = match self.asm.instructions()[at] & 0xf {
                    8 => Condition::Hi,
                    10 => Condition::Ge,
                    _ => Condition::Lt,
                };
                self.asm.patch_b_cond(at, cond, slow as i32 - at as i32);
            } else {
                self.asm.patch_cbz_64(at, slow as i32 - at as i32);
            }
        }
        self.call_semantics(insn, completed);
        let end = self.asm.current_offset();
        self.asm.patch_b(end_branch, end as i32 - end_branch as i32);
    }

    /// Lower MULX. The r/m operand is the multiplicand and RDX is the
    /// implicit multiplier. Both are read before either destination is
    /// written. The low destination is written first so the high half wins
    /// when the two destination operands alias, matching the shared semantics.
    fn mulx(&mut self, insn: &Insn, completed: usize) {
        let low_destination = insn
            .vex
            .and_then(|vex| vex.source)
            .expect("native MULX has a VEX low destination");
        self.load_rm(X9, insn, completed);
        self.load_reg(
            X10,
            RegOperand {
                index: Register::Rdx as u8,
                high: false,
            },
        );
        if insn.size == 4 {
            self.zero_extend(X9, 4);
            self.zero_extend(X10, 4);
        }
        self.asm.mul_64(X11, X9, X10);
        if insn.size == 4 {
            self.asm.mov_reg_64(X12, X11);
            self.asm.lsr_imm_64(X12, X12, 32);
        } else {
            self.asm.umulh_64(X12, X9, X10);
        }
        self.store_reg(
            RegOperand {
                index: low_destination,
                high: false,
            },
            insn.size,
            X11,
        );
        self.store_reg(insn.reg, insn.size, X12);
    }

    /// Lower an instruction accepted by [`is_native`].
    fn lower(
        &mut self,
        insn: &Insn,
        completed: usize,
        live: u8,
        host_condition: Option<Condition>,
    ) {
        if shuffle_native(insn) {
            return self.shuffle_vector(insn, completed);
        }
        let flags = live & insn.op.flags_written() != 0;
        match insn.op {
            Op::Nop | Op::Prefetchnta | Op::Prefetcht0 | Op::Prefetcht1 | Op::Prefetcht2 => {}
            // x86 LFENCE/SFENCE differ in which access classes they order.
            // A full inner-shareable ARM64 barrier is deliberately stronger
            // than either and is the same barrier MFENCE needs. Keeping one
            // conservative lowering avoids inventing per-instruction reordering
            // rules before concurrent guest scheduling exists.
            Op::Lfence | Op::Mfence | Op::Sfence => self.asm.dmb_ish(),
            _ if insn.op.is_vector() => self.vector(insn, completed, live),
            Op::Cmpxchg if locked_atomic_native(insn) => self.locked_atomic(insn, completed, live),
            Op::Xadd | Op::Xchg | Op::Bts | Op::Btr | Op::Btc if locked_atomic_native(insn) => {
                self.locked_atomic(insn, completed, live)
            }
            Op::Add
            | Op::Adc
            | Op::Sub
            | Op::Sbb
            | Op::Or
            | Op::And
            | Op::Xor
            | Op::Inc
            | Op::Dec
            | Op::Not
                if locked_atomic_native(insn) =>
            {
                self.locked_atomic(insn, completed, live)
            }
            Op::Neg => {
                self.load_rm(X10, insn, completed);
                self.asm.mov_reg_64(X21, X10);
                self.asm.mov_reg_64(X9, XZR);
                self.compute(Op::Sub, insn.size);
                self.store_rm(insn, X11, completed);
                if flags {
                    self.asm.mov_reg_64(X10, X21);
                    self.asm.mov_reg_64(X9, XZR);
                    self.compute(Op::Sub, insn.size);
                    self.store_flags(Op::Sub, insn.size, live);
                }
            }
            Op::Not => {
                self.load_rm(X9, insn, completed);
                self.asm.mvn_64(X11, X9);
                self.store_rm(insn, X11, completed);
            }
            Op::Mul | Op::Imul => self.multiply(insn, completed, live),
            Op::Imul2 => self.imul2(insn, completed, live),
            Op::Div | Op::Idiv if insn.size == 8 => self.divide64(insn, completed),
            Op::Div | Op::Idiv => self.divide(insn, completed),
            Op::Shl | Op::Shr | Op::Sar => self.shift(insn, completed, live),
            Op::Rol | Op::Ror => self.rotate(insn, completed, live),
            Op::Rcl | Op::Rcr => self.carry_rotate(insn, completed, live),
            Op::Shld | Op::Shrd => self.double_shift(insn, completed, live),
            Op::Cmpxchg => self.cmpxchg(insn, completed, live),
            Op::Mov => match insn.encoding {
                Encoding::RmReg => {
                    self.load_reg(X10, insn.reg);
                    self.store_rm(insn, X10, completed);
                }
                Encoding::RegRm => {
                    self.load_rm(X10, insn, completed);
                    self.store_reg(insn.reg, insn.size, X10);
                }
                Encoding::OpRegImm => {
                    self.asm.load_imm_64(X10, insn.imm);
                    self.store_reg(insn.reg, insn.size, X10);
                }
                _ => {
                    self.asm.load_imm_64(X10, insn.imm);
                    self.store_rm(insn, X10, completed);
                }
            },
            Op::Movbe => {
                match insn.encoding {
                    Encoding::RmReg => self.load_reg(X9, insn.reg),
                    Encoding::RegRm => self.load_rm(X9, insn, completed),
                    _ => unreachable!("MOVBE has only memory register forms"),
                }
                match insn.size {
                    2 => self.asm.rev16_32(X10, X9),
                    4 => self.asm.rev(X10, X9, false),
                    _ => self.asm.rev(X10, X9, true),
                }
                match insn.encoding {
                    Encoding::RmReg => self.store_rm(insn, X10, completed),
                    Encoding::RegRm => self.store_reg(insn.reg, insn.size, X10),
                    _ => unreachable!("MOVBE has only memory register forms"),
                }
            }
            Op::Movzx | Op::Movsx | Op::Movsxd => {
                self.load_rm(X9, insn, completed);
                match (insn.op, insn.rm_size) {
                    (Op::Movzx, 1) => self.asm.uxtb_32(X10, X9),
                    (Op::Movzx, _) => self.asm.uxth_32(X10, X9),
                    (_, 1) => self.asm.sxtb_64(X10, X9),
                    (_, 2) => self.asm.sxth_64(X10, X9),
                    _ => self.asm.sxtw_64(X10, X9),
                }
                self.store_reg(insn.reg, insn.size, X10);
            }
            Op::Lea => {
                if let Some(operand) = insn.memory() {
                    self.effective_address(&operand, false);
                    self.store_reg(insn.reg, insn.size, X1);
                }
            }
            Op::Bswap => {
                self.load_reg(X9, insn.reg);
                self.asm.rev(X10, X9, insn.size == 8);
                self.store_reg(insn.reg, insn.size, X10);
            }
            Op::Setcc => {
                self.load_condition(insn.condition);
                self.store_rm(insn, X12, completed);
            }
            Op::Shlx | Op::Shrx | Op::Sarx => self.bmi_variable_shift(insn, completed),
            Op::Bextr | Op::Bzhi => self.bit_extract(insn, completed),
            Op::Blsi | Op::Blsmsk | Op::Blsr => self.bls(insn, completed),
            Op::Andn => self.andn(insn, completed),
            Op::Crc32 => self.crc32(insn, completed),
            Op::Rorx => self.rorx(insn, completed),
            Op::Mulx => self.mulx(insn, completed),
            Op::Pdep | Op::Pext => self.parallel_bit_transfer(insn, completed),
            Op::Tzcnt | Op::Lzcnt => self.bit_count(insn, completed, live),
            Op::Popcnt => self.popcnt(insn, completed),
            Op::Bsf | Op::Bsr => {
                // BSF and BSR write the index of the lowest or the highest set
                // bit of the source into the destination and set the zero flag
                // when the source is zero (Intel SDM Volume 2B, "BSF" and
                // "BSR"). A zero source leaves the destination undefined, so
                // the destination keeps its value, which is the same rule the
                // interpreter and the reference apply.
                self.load_rm(X9, insn, completed);
                self.zero_extend(X9, insn.size);
                match insn.op {
                    // The lowest set bit is the highest set bit of the
                    // reversed value, so its index is the leading zero count
                    // of the reversed value.
                    Op::Bsf => {
                        self.asm.rbit_64(X10, X9);
                        self.asm.clz_64(X10, X10);
                    }
                    // The highest set bit sits at 63 minus the leading zero
                    // count.
                    _ => {
                        self.asm.clz_64(X10, X9);
                        self.asm.movz_64(X13, 63, 0);
                        self.asm.sub_reg_64(X10, X13, X10);
                    }
                }
                self.load_reg(X11, insn.reg);
                self.asm.tst_reg_64(X9, X9);
                // CSEL takes the first operand when the condition holds, so
                // the index is the value that replaces the destination.
                self.asm.csel_64(X11, X10, X11, Condition::Ne);
                match insn.size {
                    // A 16-bit destination keeps the bits above it, so the
                    // register is merged rather than replaced.
                    2 => self.store_reg(insn.reg, insn.size, X11),
                    // A 32-bit or 64-bit destination is written in full. The
                    // index has no bits above the operand width, so this
                    // matches the interpreter's 32-bit write, and a zero
                    // source keeps the whole register unchanged.
                    _ => self.asm.str_uoff_64(X11, X19, reg_offset(insn.reg.index)),
                }
                if flags {
                    // The zero flag is set when the source is zero. The other
                    // flags are undefined and keep their value.
                    self.asm.cset_32(X12, Condition::Eq);
                    self.asm.strb_uoff(X12, X19, ZF);
                }
            }
            Op::Bt => {
                // BT sets the carry flag from the tested bit and leaves the
                // other flags undefined (Intel SDM Volume 2B, "BT"). The bit
                // index comes from the register operand and is masked to the
                // operand width.
                self.load_rm(X9, insn, completed);
                self.zero_extend(X9, insn.size);
                self.load_reg(X10, insn.reg);
                self.asm.load_imm_64(X13, u64::from(8 * insn.size - 1));
                self.asm.and_reg_64(X10, X10, X13);
                self.asm.load_imm_64(X11, 1);
                self.asm.lslv_64(X11, X11, X10);
                self.asm.tst_reg_64(X9, X11);
                if flags {
                    self.asm.cset_32(X12, Condition::Ne);
                    self.asm.strb_uoff(X12, X19, CF);
                }
            }
            Op::Cmov => {
                self.load_rm(X10, insn, completed);
                self.load_reg(X9, insn.reg);
                self.load_condition(insn.condition);
                self.asm.tst_reg_32(X12, X12);
                self.asm.csel_64(X11, X10, X9, Condition::Ne);
                self.store_reg(insn.reg, insn.size, X11);
            }
            Op::Push => {
                match insn.encoding {
                    Encoding::OpReg => self.load_reg(X2, insn.reg),
                    Encoding::Imm => self.asm.load_imm_64(X2, insn.imm),
                    _ => self.load_rm(X2, insn, completed),
                }
                self.push(insn, completed);
            }
            Op::Pop => {
                self.read_stack(insn, completed);
                // POP RSP keeps the popped value, so it is written last.
                self.asm.mov_reg_64(X21, X0);
                self.release_stack(8);
                self.store_reg(insn.reg, 8, X21);
            }
            Op::Call => {
                // The target is read before the return address is pushed.
                self.load_target(X21, insn, completed);
                self.asm.load_imm_64(X2, insn.next_rip());
                self.push(insn, completed);
                self.asm.str_uoff_64(X21, X19, RIP_OFFSET);
            }
            Op::Jmp => {
                self.load_target(X9, insn, completed);
                self.asm.str_uoff_64(X9, X19, RIP_OFFSET);
            }
            Op::Jcc => {
                if host_condition.is_none() {
                    self.load_condition(insn.condition);
                }
                self.asm.load_imm_64(X9, insn.next_rip());
                self.asm.load_imm_64(X10, insn.imm);
                if host_condition.is_none() {
                    self.asm.tst_reg_32(X12, X12);
                }
                self.asm
                    .csel_64(X9, X10, X9, host_condition.unwrap_or(Condition::Ne));
                self.asm.str_uoff_64(X9, X19, RIP_OFFSET);
            }
            Op::Ret => {
                self.read_stack(insn, completed);
                self.asm.str_uoff_64(X0, X19, RIP_OFFSET);
                self.release_stack(8u64.wrapping_add(insn.imm));
            }
            Op::Hlt => {
                self.asm.load_imm_64(X9, insn.next_rip());
                self.asm.str_uoff_64(X9, X19, RIP_OFFSET);
                self.asm.load_imm_64(X1, 1); // 1 = Halt
                self.call_helper(set_exit_reason_helper as *const () as u64);
            }
            _ => self.alu(insn, completed, live),
        }
    }
}

/// Emit the post-helper fault check for a translated memory access.
///
/// The helper records a fault in the block context instead of unwinding through
/// the native frame. This guard lets translated code observe that flag, restore
/// nothing (no architectural effect may have been committed yet), report the
/// number of fully executed instructions, point guest RIP at the faulting
/// instruction, and jump to the shared epilogue.
fn emit_fault_guard(
    asm: &mut Arm64Assembler,
    guards: &mut Vec<usize>,
    executed_before: usize,
    fault_rip: u64,
) {
    asm.ldr_uoff_64(X5, X20, BLOCK_CTX_FAULTED_OFFSET);
    let skip = asm.current_offset();
    asm.cbz_64(X5, 0);
    asm.load_imm_64(X6, fault_rip);
    asm.str_uoff_64(X6, X19, 16 * 8); // Guest RIP lives at byte offset 128.
    asm.load_imm_64(X0, executed_before as u64);
    guards.push(asm.current_offset());
    asm.b(0);
    let resume = asm.current_offset();
    asm.patch_cbz_64(skip, resume as i32 - skip as i32);
}

/// State shared by the dispatcher and the blocks of one native call: the
/// block it enters and every block reached from it through links.
#[repr(C)]
struct BlockContext {
    memory_ptr: *mut GuestMemory,
    /// Set to 1 by a memory helper when a guest access faults. Translated code
    /// tests this word before committing any further architectural effect.
    faulted: u64,
    /// Whether guest-memory helpers must serialize through the parallel
    /// address-space lock. Kept as a word for the C layout.
    memory_shared: u64,
    /// Chain-live flag: nonzero while links may be followed, 0 once an exit
    /// or fault is recorded. Staleness of the link targets themselves is
    /// verified against the shared mutation epoch through `epoch_ptr`.
    epoch: u64,
    /// Address of the address space's shared mutation epoch word. Every
    /// chain guard loads the live value through it, so a mutation in any
    /// worker invalidates the chain within one link transfer.
    epoch_ptr: *const u64,
    /// Instructions the running block and the blocks after it may still use
    /// beyond what the dispatcher needs left to select a full block. Following
    /// a link charges the length of the block it leaves. 0 while linking is
    /// disabled.
    headroom: u64,
    links_followed: u64,
    /// The [`LinkSlot`] the last exit stub could not follow, or 0.
    missed_slot: u64,
    exit_reason: Option<ExitReason>,
    /// Instructions executed through [`execute_helper`].
    helper_instructions: u64,
    /// Checked guest-memory helper calls made by this native call.
    guest_memory_calls: u64,
    /// Whether helper calls are counted for the profile.
    profile_helpers: bool,
    /// The 32 bytes a 256-bit VEX memory operand moves through: a load helper
    /// fills it and translated code reads it after the fault guard; translated
    /// code fills it before a store helper writes it. One helper call checks
    /// and transfers the whole operand, so a fault leaves no half written.
    vector_scratch: [u128; 2],
    /// Page locks held between the atomic-address resolver and the one LSE
    /// instruction it prepared. Never live across a guest instruction.
    atomic_guard: Option<(
        crate::parallel::Announcement,
        crate::parallel::page_locks::WriteSpan<'static>,
    )>,
    /// Nonzero when the resolved atomic target is in executable memory and
    /// its completion must advance the shared mutation epoch.
    atomic_executable: u64,
    /// Dispatcher-owned prediction stack, valid only for this execute call.
    return_stack: *mut ReturnStack,
    /// Slice-local table, only the dispatcher mutates it between native calls.
    hash_targets: *const u64,
    hash_probes: u64,
    hash_followed: u64,
    flag_spills_elided: u64,
    /// Base of the address space's inline fast-memory table; see
    /// [`crate::memory::FastTlb`]. Entries mirror the memory structure;
    /// structural mutations clear the table under the quiescent boundary.
    fast_tlb: *const u64,
}

const BLOCK_CTX_FLAG_SPILLS_ELIDED_OFFSET: u32 =
    std::mem::offset_of!(BlockContext, flag_spills_elided) as u32;
const BLOCK_CTX_HASH_TARGETS_OFFSET: u32 = std::mem::offset_of!(BlockContext, hash_targets) as u32;
const BLOCK_CTX_HASH_PROBES_OFFSET: u32 = std::mem::offset_of!(BlockContext, hash_probes) as u32;
const BLOCK_CTX_HASH_FOLLOWED_OFFSET: u32 =
    std::mem::offset_of!(BlockContext, hash_followed) as u32;
const BLOCK_CTX_RETURN_STACK_OFFSET: u32 = std::mem::offset_of!(BlockContext, return_stack) as u32;
const BLOCK_CTX_VECTOR_SCRATCH_OFFSET: u32 =
    std::mem::offset_of!(BlockContext, vector_scratch) as u32;
// LDR/STR (SIMD, unsigned offset) scale a Q register's offset by 16.
const _: () = assert!(BLOCK_CTX_VECTOR_SCRATCH_OFFSET.is_multiple_of(16));

const BLOCK_CTX_FAST_TLB_OFFSET: u32 = std::mem::offset_of!(BlockContext, fast_tlb) as u32;
const BLOCK_CTX_FAULTED_OFFSET: u32 = 8;
const _: () = assert!(std::mem::offset_of!(BlockContext, faulted) == 8);
const BLOCK_CTX_EPOCH_OFFSET: u32 = std::mem::offset_of!(BlockContext, epoch) as u32;
const BLOCK_CTX_EPOCH_PTR_OFFSET: u32 = std::mem::offset_of!(BlockContext, epoch_ptr) as u32;
const BLOCK_CTX_HEADROOM_OFFSET: u32 = std::mem::offset_of!(BlockContext, headroom) as u32;
const BLOCK_CTX_LINKS_FOLLOWED_OFFSET: u32 =
    std::mem::offset_of!(BlockContext, links_followed) as u32;
const BLOCK_CTX_MISSED_SLOT_OFFSET: u32 = std::mem::offset_of!(BlockContext, missed_slot) as u32;

fn check_guest_address(ctx: *mut BlockContext, address: u64, size: u8) -> bool {
    if x86_exec::canonical_access(address, size) {
        return true;
    }
    fault(ctx, ExitReason::GeneralProtection);
    false
}

/// Hold the page-granular read ordering for one checked guest-memory load in
/// a parallel worker: the structure read side plus the read side of every
/// stripe the span touches, in ascending order. Covers exactly one operation.
fn shared_read_guard(
    ctx: *mut BlockContext,
    addr: u64,
    size: usize,
) -> Option<(
    crate::parallel::Announcement,
    crate::parallel::page_locks::ReadSpan<'static>,
)> {
    if unsafe { (*ctx).memory_shared } == 0 {
        return None;
    }
    // The announcement keeps backing storage alive across the access through
    // the structural mutation protocol; the stripes carry data exclusion.
    // Neither touches a shared global atomic with a read-modify-write, so
    // disjoint parallel accesses scale instead of bouncing one cache line.
    Some((
        crate::parallel::Announcement::new(),
        crate::parallel::page_locks::PARALLEL_PAGE_LOCKS.read_span(addr, size.max(1)),
    ))
}

/// Write-side counterpart of [`shared_read_guard`] for stores and
/// read-modify-write operations.
fn shared_write_guard(
    ctx: *mut BlockContext,
    addr: u64,
    size: usize,
) -> Option<(
    crate::parallel::Announcement,
    crate::parallel::page_locks::WriteSpan<'static>,
)> {
    if unsafe { (*ctx).memory_shared } == 0 {
        return None;
    }
    Some((
        crate::parallel::Announcement::new(),
        crate::parallel::page_locks::PARALLEL_PAGE_LOCKS.write_span(addr, size.max(1)),
    ))
}

/// Count one checked guest-memory access made from translated code.
fn note_guest_memory_call(ctx: *mut BlockContext) {
    unsafe {
        if (*ctx).profile_helpers {
            (*ctx).guest_memory_calls += 1;
        }
    }
}

/// Resolve one naturally aligned, writable, dense-memory atomic operand.
/// Returns its host byte address, or zero when the checked/shared semantics
/// must handle the access (unaligned, sparse, unmapped, crossing regions or
/// permissionless). Zero is deliberately not a fault by itself: the fallback
/// reproduces the exact architectural error and guard-page side effect.
extern "C" fn atomic_begin_helper(ctx: *mut BlockContext, addr: u64, size: u64) -> u64 {
    unsafe {
        note_guest_memory_call(ctx);
        if !matches!(size, 1 | 2 | 4 | 8) || addr & (size - 1) != 0 {
            return 0;
        }
        if !x86_exec::canonical_access(addr, size as u8) {
            return 0;
        }
        let guard = shared_write_guard(ctx, addr, size as usize);
        let mem = &mut *(*ctx).memory_ptr;
        let Some((ptr, executable)) = mem.dense_write_ptr(addr, size as usize) else {
            return 0;
        };
        debug_assert!((*ctx).atomic_guard.is_none());
        (*ctx).atomic_guard = guard;
        (*ctx).atomic_executable = u64::from(executable);
        ptr as u64
    }
}

/// Finish the one-instruction atomic critical section prepared by
/// [`atomic_begin_helper`]. Executable writes advance the same mutation epoch
/// as ordinary checked stores before the stripe locks are released.
extern "C" fn atomic_end_helper(ctx: *mut BlockContext) {
    unsafe {
        let executable = (*ctx).atomic_executable != 0;
        (*ctx).atomic_executable = 0;
        let guard = (*ctx).atomic_guard.take();
        if executable {
            (*(*ctx).memory_ptr).mutation_epoch.bump();
        }
        drop(guard);
    }
}

extern "C" fn write_u64_helper(ctx: *mut BlockContext, addr: u64, val: u64) {
    unsafe {
        let _memory_guard = shared_write_guard(ctx, addr, 8);
        note_guest_memory_call(ctx);
        if (*ctx).exit_reason.is_some() {
            return;
        }
        if !check_guest_address(ctx, addr, 8) {
            return;
        }
        let mem = &mut *(*ctx).memory_ptr;
        mem.fastmem_fill(addr, true);
        if let Err(e) = mem.guest_write_u64(addr, val) {
            fault(ctx, ExitReason::MemoryFault(e));
        }
    }
}

extern "C" fn read_u64_helper(ctx: *mut BlockContext, addr: u64) -> u64 {
    unsafe {
        let _memory_guard = shared_read_guard(ctx, addr, 8);
        note_guest_memory_call(ctx);
        if (*ctx).exit_reason.is_some() {
            return 0;
        }
        if !check_guest_address(ctx, addr, 8) {
            return 0;
        }
        let mem = &mut *(*ctx).memory_ptr;
        mem.fastmem_fill(addr, false);
        match mem.guest_read_u64(addr) {
            Ok(v) => v,
            Err(e) => {
                fault(ctx, ExitReason::MemoryFault(e));
                0
            }
        }
    }
}

/// Host address of the store helper for an operand of `size` bytes.
fn store_helper(size: u8) -> u64 {
    let helper = match size {
        1 => write_u8_helper as *const (),
        2 => write_u16_helper as *const (),
        4 => write_u32_helper as *const (),
        _ => write_u64_helper as *const (),
    };
    helper as u64
}

/// Host address of the zero-extending load helper for `size` bytes.
fn load_helper(size: u8) -> u64 {
    let helper = match size {
        1 => read_u8_helper as *const (),
        2 => read_u16_helper as *const (),
        4 => read_u32_helper as *const (),
        _ => read_u64_helper as *const (),
    };
    helper as u64
}

fn fault(ctx: *mut BlockContext, reason: ExitReason) {
    unsafe {
        (*ctx).faulted = 1;
        record_exit(ctx, reason);
    }
}

/// Record an exit that ends the native call, so no link is followed after it.
fn record_exit(ctx: *mut BlockContext, reason: ExitReason) {
    unsafe {
        (*ctx).epoch = 0;
        (*ctx).exit_reason = Some(reason);
    }
}

/// Read 16 bytes at any alignment; returned in X0 (low) and X1 (high).
/// Vector-width inline fast-memory access kinds. Scalar is the ordinary
/// probed width in `size`; the vector kinds always move 64-bit halves.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FastmemAccess {
    Scalar,
    VecLoad128,
    VecStore128,
    VecLoad256,
    VecStore256,
}

extern "C" fn read_u128_helper(ctx: *mut BlockContext, addr: u64) -> u128 {
    let _memory_guard = shared_read_guard(ctx, addr, 16);
    note_guest_memory_call(ctx);
    if !check_guest_address(ctx, addr, 16) {
        return 0;
    }
    let memory = unsafe { &mut *(*ctx).memory_ptr };
    memory.fastmem_fill(addr, false);
    let mut bytes = [0; 16];
    if let Err(error) = memory.guest_read_bytes(addr, &mut bytes) {
        fault(ctx, ExitReason::MemoryFault(error));
    }
    u128::from_le_bytes(bytes)
}

extern "C" fn read_aligned_u128_helper(ctx: *mut BlockContext, addr: u64) -> u128 {
    if !addr.is_multiple_of(16) {
        fault(ctx, ExitReason::GeneralProtection);
        return 0;
    }
    read_u128_helper(ctx, addr)
}

/// Write 16 bytes at any alignment; `value` arrives in X2 (low) and X3 (high).
extern "C" fn write_u128_helper(ctx: *mut BlockContext, addr: u64, value: u128) {
    let _memory_guard = shared_write_guard(ctx, addr, 16);
    note_guest_memory_call(ctx);
    if !check_guest_address(ctx, addr, 16) {
        return;
    }
    let memory = unsafe { &mut *(*ctx).memory_ptr };
    memory.fastmem_fill(addr, true);
    if let Err(error) = memory.guest_write_bytes(addr, &value.to_le_bytes()) {
        fault(ctx, ExitReason::MemoryFault(error));
    }
}

extern "C" fn write_aligned_u128_helper(ctx: *mut BlockContext, addr: u64, value: u128) {
    if !addr.is_multiple_of(16) {
        fault(ctx, ExitReason::GeneralProtection);
        return;
    }
    write_u128_helper(ctx, addr, value);
}

/// Read 32 bytes at any alignment into [`BlockContext::vector_scratch`]. The
/// whole operand is checked and read by one access, as the shared semantics
/// read it, so a fault names the same first bad byte and nothing is written.
extern "C" fn read_u256_helper(ctx: *mut BlockContext, addr: u64) {
    let _memory_guard = shared_read_guard(ctx, addr, 32);
    note_guest_memory_call(ctx);
    if !check_guest_address(ctx, addr, 32) {
        return;
    }
    let memory = unsafe { &mut *(*ctx).memory_ptr };
    memory.fastmem_fill(addr, false);
    let mut bytes = [0; 32];
    if let Err(error) = memory.guest_read_bytes(addr, &mut bytes) {
        fault(ctx, ExitReason::MemoryFault(error));
        return;
    }
    let (halves, _) = bytes.as_chunks::<16>();
    unsafe { (*ctx).vector_scratch = [halves[0], halves[1]].map(u128::from_le_bytes) };
}

extern "C" fn read_aligned_u256_helper(ctx: *mut BlockContext, addr: u64) {
    if !addr.is_multiple_of(32) {
        fault(ctx, ExitReason::GeneralProtection);
        return;
    }
    read_u256_helper(ctx, addr);
}

/// Write [`BlockContext::vector_scratch`] as 32 bytes at any alignment.
extern "C" fn write_u256_helper(ctx: *mut BlockContext, addr: u64) {
    let _memory_guard = shared_write_guard(ctx, addr, 32);
    note_guest_memory_call(ctx);
    if !check_guest_address(ctx, addr, 32) {
        return;
    }
    let [low, high] = unsafe { (*ctx).vector_scratch };
    let mut bytes = [0; 32];
    bytes[..16].copy_from_slice(&low.to_le_bytes());
    bytes[16..].copy_from_slice(&high.to_le_bytes());
    let memory = unsafe { &mut *(*ctx).memory_ptr };
    memory.fastmem_fill(addr, true);
    if let Err(error) = memory.guest_write_bytes(addr, &bytes) {
        fault(ctx, ExitReason::MemoryFault(error));
    }
}

extern "C" fn write_aligned_u256_helper(ctx: *mut BlockContext, addr: u64) {
    if !addr.is_multiple_of(32) {
        fault(ctx, ExitReason::GeneralProtection);
        return;
    }
    write_u256_helper(ctx, addr);
}

/// Execute one decoded instruction through the shared semantics.
extern "C" fn execute_helper(ctx: *mut BlockContext, cpu: *mut CpuState, insn: *const Insn) {
    unsafe {
        // The interpreter executes the shared semantics against memory
        // directly, bypassing the striped helpers. Ordinary fallback
        // instructions need no data exclusion beyond what real hardware
        // provides — concurrent accesses race exactly as they would on
        // silicon — so they only announce backing stability. Locked forms
        // must be indivisible against striped accessors anywhere in the
        // address space (the operand is decoded inside the interpreter), so
        // they hold every stripe. Locked fallbacks are rare: the common
        // locked instructions lower to native atomics.
        let locked = (*insn).lock;
        // Locked forms must be indivisible against every striped accessor.
        // The structural boundary already provides exactly that exclusion
        // through the mutation flag and quiescence scan; taking every stripe
        // instead starved fatally when several workers ran locked fallbacks
        // concurrently (4096 ascending acquisitions against continuous
        // single-stripe traffic).
        let _structural = if locked && (*ctx).memory_shared != 0 {
            Some(crate::parallel::page_locks::PARALLEL_PAGE_LOCKS.structural())
        } else {
            None
        };
        let _announcement = if !locked && (*ctx).memory_shared != 0 {
            Some(crate::parallel::Announcement::new())
        } else {
            None
        };
        (*ctx).helper_instructions += 1;
        // The fallback may store anywhere, translated code included. The
        // memory model bumps the mutation epoch for executable stores itself,
        // so the chain notices within one link transfer.
        match x86_exec::execute(&mut *cpu, &mut *(*ctx).memory_ptr, &*insn) {
            Ok(None) => {}
            Ok(Some(reason)) => record_exit(ctx, reason),
            Err(reason) => fault(ctx, reason),
        }
    }
}

/// Push `value` below `sp` and return the new stack pointer.
extern "C" fn push_helper(ctx: *mut BlockContext, sp: u64, value: u64) -> u64 {
    let Some(address) = sp.checked_sub(8) else {
        fault(ctx, ExitReason::StackUnderflow);
        return sp;
    };
    write_u64_helper(ctx, address, value);
    address
}

extern "C" fn write_u16_helper(ctx: *mut BlockContext, addr: u64, val: u64) {
    unsafe {
        let _memory_guard = shared_write_guard(ctx, addr, 2);
        note_guest_memory_call(ctx);
        if (*ctx).exit_reason.is_some() {
            return;
        }
        if !check_guest_address(ctx, addr, 2) {
            return;
        }
        let mem = &mut *(*ctx).memory_ptr;
        mem.fastmem_fill(addr, true);
        if let Err(e) = mem.guest_write_u16(addr, val as u16) {
            fault(ctx, ExitReason::MemoryFault(e));
        }
    }
}

extern "C" fn write_u32_helper(ctx: *mut BlockContext, addr: u64, val: u64) {
    unsafe {
        let _memory_guard = shared_write_guard(ctx, addr, 4);
        note_guest_memory_call(ctx);
        if (*ctx).exit_reason.is_some() {
            return;
        }
        if !check_guest_address(ctx, addr, 4) {
            return;
        }
        let mem = &mut *(*ctx).memory_ptr;
        mem.fastmem_fill(addr, true);
        if let Err(e) = mem.guest_write_u32(addr, val as u32) {
            fault(ctx, ExitReason::MemoryFault(e));
        }
    }
}

extern "C" fn read_u32_helper(ctx: *mut BlockContext, addr: u64) -> u64 {
    unsafe {
        let _memory_guard = shared_read_guard(ctx, addr, 4);
        note_guest_memory_call(ctx);
        if (*ctx).exit_reason.is_some() {
            return 0;
        }
        if !check_guest_address(ctx, addr, 4) {
            return 0;
        }
        let mem = &mut *(*ctx).memory_ptr;
        mem.fastmem_fill(addr, false);
        match mem.guest_read_u32(addr) {
            Ok(v) => u64::from(v),
            Err(e) => {
                fault(ctx, ExitReason::MemoryFault(e));
                0
            }
        }
    }
}

extern "C" fn write_u8_helper(ctx: *mut BlockContext, addr: u64, val: u64) {
    unsafe {
        let _memory_guard = shared_write_guard(ctx, addr, 1);
        note_guest_memory_call(ctx);
        if (*ctx).exit_reason.is_some() {
            return;
        }
        if !check_guest_address(ctx, addr, 1) {
            return;
        }
        let mem = &mut *(*ctx).memory_ptr;
        mem.fastmem_fill(addr, true);
        if let Err(e) = mem.guest_write_u8(addr, val as u8) {
            fault(ctx, ExitReason::MemoryFault(e));
        }
    }
}

extern "C" fn read_u8_helper(ctx: *mut BlockContext, addr: u64) -> u64 {
    unsafe {
        let _memory_guard = shared_read_guard(ctx, addr, 1);
        note_guest_memory_call(ctx);
        if (*ctx).exit_reason.is_some() {
            return 0;
        }
        if !check_guest_address(ctx, addr, 1) {
            return 0;
        }
        let mem = &mut *(*ctx).memory_ptr;
        mem.fastmem_fill(addr, false);
        match mem.guest_read_u8(addr) {
            Ok(v) => v as u64,
            Err(e) => {
                fault(ctx, ExitReason::MemoryFault(e));
                0
            }
        }
    }
}

extern "C" fn read_u16_helper(ctx: *mut BlockContext, addr: u64) -> u64 {
    unsafe {
        let _memory_guard = shared_read_guard(ctx, addr, 2);
        note_guest_memory_call(ctx);
        if (*ctx).exit_reason.is_some() {
            return 0;
        }
        if !check_guest_address(ctx, addr, 2) {
            return 0;
        }
        let mem = &mut *(*ctx).memory_ptr;
        mem.fastmem_fill(addr, false);
        match mem.guest_read_u16(addr) {
            Ok(v) => v as u64,
            Err(e) => {
                fault(ctx, ExitReason::MemoryFault(e));
                0
            }
        }
    }
}

extern "C" fn set_exit_reason_helper(ctx: *mut BlockContext, code: u64) {
    unsafe {
        if code == 1 && (*ctx).exit_reason.is_none() {
            record_exit(ctx, ExitReason::Halt);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dbt_cache::{
        CacheLimits, PersistentTranslationCache, default_identity, tamper_native_with_valid_digests,
    };
    use crate::memory::{MemoryError, MemoryPermissions};

    /// Per-flag liveness (#1903), kept in its own file.
    mod flag_liveness {
        use super::*;
        include!("dbt_flag_liveness_tests.rs");
    }

    const ENTRY: u64 = 0x1000;

    fn fixture(code: &[u8]) -> (DbtEngine, CpuState, GuestMemory) {
        let mut memory = GuestMemory::new();
        memory
            .map_region_with_data(ENTRY, code.len(), MemoryPermissions::READ_EXECUTE, code)
            .unwrap();
        (
            DbtEngine::new(64 * 1024).unwrap(),
            CpuState::new(ENTRY, 0),
            memory,
        )
    }

    /// `mov eax, imm32; hlt`, with the immediate at `ENTRY + 1`.
    fn mov_eax(imm: u8) -> [u8; 6] {
        [0xB8, imm, 0x00, 0x00, 0x00, 0xF4]
    }

    fn writable_fixture(code: &[u8]) -> (DbtEngine, GuestMemory) {
        let mut memory = GuestMemory::new();
        memory
            .map_region_with_data(
                ENTRY,
                code.len(),
                MemoryPermissions::READ_WRITE_EXECUTE,
                code,
            )
            .unwrap();
        (DbtEngine::new(64 * 1024).unwrap(), memory)
    }

    /// Read-execute code, as every ordinary program image is mapped: writes
    /// to it fault rather than mutate, so blocks never truncate for
    /// intra-block self-modification and retain their full shape.
    fn rx_fixture(code: &[u8]) -> (DbtEngine, GuestMemory) {
        let mut memory = GuestMemory::new();
        memory
            .map_region_with_data(ENTRY, code.len(), MemoryPermissions::READ_EXECUTE, code)
            .unwrap();
        (DbtEngine::new(64 * 1024).unwrap(), memory)
    }

    fn rax_after_run(engine: &mut DbtEngine, memory: &mut GuestMemory, limit: usize) -> u64 {
        let mut cpu = CpuState::new(ENTRY, 0);
        let result = engine.run(&mut cpu, memory, limit);
        assert_eq!(result.exit_reason, ExitReason::Halt);
        cpu.get(Register::Rax)
    }

    #[test]
    fn profile_reports_translation_cache_and_native_activity() {
        let (mut engine, mut memory) = rx_fixture(&mov_eax(1));
        engine.set_profiling(true);
        assert_eq!(rax_after_run(&mut engine, &mut memory, 16), 1);
        assert_eq!(rax_after_run(&mut engine, &mut memory, 16), 1);
        let profile = engine.profile();
        assert_eq!(profile.translations, 1);
        assert_eq!(
            engine.metrics.blocks_compiled,
            profile.translations as usize
        );
        assert_eq!(profile.translated_guest_instructions, 2);
        assert_eq!(profile.verified_cache_bytes, mov_eax(1).len() as u64);
        assert_eq!(profile.guest_memory_helper_calls, 0);
        assert!(profile.block_selection_ns >= profile.translation_ns);
        assert!(
            profile.translation_ns
                >= profile.decode_ns + profile.codegen_ns + profile.jit_publish_ns
        );
        assert!(profile.translation_ns > 0);
        // Very short native dispatches can fall below clock resolution.
        // Accumulate additional verified executions before requiring
        // a nonzero elapsed duration.
        for _ in 0..1024 {
            if engine.profile().dispatch_ns > 0 {
                break;
            }
            assert_eq!(rax_after_run(&mut engine, &mut memory, 16), 1);
        }
        assert!(engine.profile().dispatch_ns > 0);
    }

    /// `mov eax, 1`: no helper call, memory operand or static successor. With
    /// a one-instruction block limit the emitted code is position-independent
    /// and safe to persist.
    fn portable_program() -> [u8; 5] {
        [0xB8, 1, 0, 0, 0]
    }

    fn portable_result(engine: &mut DbtEngine, memory: &mut GuestMemory) -> ExecutionResult {
        let mut cpu = CpuState::new(ENTRY, 0);
        let result = engine.run(&mut cpu, memory, 1);
        assert_eq!(result.exit_reason, ExitReason::StepLimitExceeded);
        assert_eq!(result.instructions_executed, 1);
        assert_eq!(cpu.get(Register::Rax), 1);
        result
    }

    fn cache_root(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "xenora-dbt-engine-cache-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        path
    }

    #[test]
    fn persistent_cache_restores_a_verified_block_with_equal_results() {
        let root = cache_root("warm-equivalence");
        let code = portable_program();
        let identity = default_identity(&code);
        let mut memory = GuestMemory::new();
        memory
            .map_region_with_data(ENTRY, code.len(), MemoryPermissions::READ_EXECUTE, &code)
            .unwrap();
        let mut cold = DbtEngine::new(64 * 1024).unwrap();
        cold.attach_persistent_cache(
            PersistentTranslationCache::open(&root, CacheLimits::default()).unwrap(),
            identity.clone(),
        );
        let cold_result = portable_result(&mut cold, &mut memory);
        assert_eq!(cold.persistent_cache_snapshot().unwrap().writes, 1);

        let mut warm = DbtEngine::new(64 * 1024).unwrap();
        warm.attach_persistent_cache(
            PersistentTranslationCache::open(&root, CacheLimits::default()).unwrap(),
            identity,
        );
        let warm_result = portable_result(&mut warm, &mut memory);
        assert_eq!(warm_result.exit_reason, cold_result.exit_reason);
        assert_eq!(
            warm_result.instructions_executed,
            cold_result.instructions_executed
        );
        assert_eq!(warm.persistent_cache_snapshot().unwrap().hits, 1);
        assert_eq!(warm.persistent_cache_snapshot().unwrap().writes, 0);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn parallel_workers_share_published_cache_translations() {
        // The multi-worker translation-sharing contract: a worker derived
        // from a cache-attached template opens its own verified handle on
        // the same bounded store, so translations one engine publishes are
        // hits for the others rather than duplicate compilations.
        let root = cache_root("worker-sharing");
        let code = portable_program();
        let mut memory = GuestMemory::new();
        memory
            .map_region_with_data(ENTRY, code.len(), MemoryPermissions::READ_EXECUTE, &code)
            .unwrap();
        let mut template = DbtEngine::new(64 * 1024).unwrap();
        template
            .attach_jit_cache_dir(&root, &code)
            .expect("cache directory opens");
        let cold_result = portable_result(&mut template, &mut memory);
        assert_eq!(template.persistent_cache_snapshot().unwrap().writes, 1);

        let mut worker = template.new_parallel_worker().unwrap();
        assert!(
            worker.persistent_cache_snapshot().is_some(),
            "the worker must inherit the shared cache"
        );
        let worker_result = portable_result(&mut worker, &mut memory);
        assert_eq!(worker_result.exit_reason, cold_result.exit_reason);
        assert_eq!(
            worker_result.instructions_executed,
            cold_result.instructions_executed
        );
        let snapshot = worker.persistent_cache_snapshot().unwrap();
        assert_eq!(snapshot.hits, 1, "the worker must reuse, not retranslate");
        assert_eq!(snapshot.writes, 0);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn modified_guest_code_rejects_the_cached_block() {
        let root = cache_root("modified-code");
        let code = portable_program();
        let identity = default_identity(&code);
        let mut memory = GuestMemory::new();
        memory
            .map_region_with_data(
                ENTRY,
                code.len(),
                MemoryPermissions::READ_WRITE_EXECUTE,
                &code,
            )
            .unwrap();
        let mut cold = DbtEngine::new(64 * 1024).unwrap();
        cold.attach_persistent_cache(
            PersistentTranslationCache::open(&root, CacheLimits::default()).unwrap(),
            identity.clone(),
        );
        portable_result(&mut cold, &mut memory);
        memory.write_u8(ENTRY, 0x90).unwrap();

        let mut warm = DbtEngine::new(64 * 1024).unwrap();
        warm.attach_persistent_cache(
            PersistentTranslationCache::open(&root, CacheLimits::default()).unwrap(),
            identity,
        );
        let mut cpu = CpuState::new(ENTRY, 0);
        assert_eq!(
            warm.run(&mut cpu, &mut memory, 1).exit_reason,
            ExitReason::PersistentCacheRejected
        );
        assert!(warm.persistent_cache_error().unwrap().contains("changed"));
        assert_eq!(warm.persistent_cache_snapshot().unwrap().rejections, 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn corrupt_cached_code_is_rejected_instead_of_executed() {
        let root = cache_root("corrupt-code");
        let code = portable_program();
        let identity = default_identity(&code);
        let mut memory = GuestMemory::new();
        memory
            .map_region_with_data(ENTRY, code.len(), MemoryPermissions::READ_EXECUTE, &code)
            .unwrap();
        let mut cold = DbtEngine::new(64 * 1024).unwrap();
        cold.attach_persistent_cache(
            PersistentTranslationCache::open(&root, CacheLimits::default()).unwrap(),
            identity.clone(),
        );
        portable_result(&mut cold, &mut memory);
        let entry = std::fs::read_dir(&root)
            .unwrap()
            .map(|item| item.unwrap().path())
            .find(|path| path.extension().is_some_and(|extension| extension == "bin"))
            .unwrap();
        let mut bytes = std::fs::read(&entry).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        std::fs::write(&entry, bytes).unwrap();

        let mut warm = DbtEngine::new(64 * 1024).unwrap();
        warm.attach_persistent_cache(
            PersistentTranslationCache::open(&root, CacheLimits::default()).unwrap(),
            identity,
        );
        let mut cpu = CpuState::new(ENTRY, 0);
        assert_eq!(
            warm.run(&mut cpu, &mut memory, 1).exit_reason,
            ExitReason::PersistentCacheRejected
        );
        assert!(warm.persistent_cache_error().unwrap().contains("malformed"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tampered_native_words_with_recomputed_digests_are_not_executed() {
        let root = cache_root("tampered-recomputed");
        let code = portable_program();
        let identity = default_identity(&code);
        let mut memory = GuestMemory::new();
        memory
            .map_region_with_data(ENTRY, code.len(), MemoryPermissions::READ_EXECUTE, &code)
            .unwrap();
        let mut cold = DbtEngine::new(64 * 1024).unwrap();
        cold.attach_persistent_cache(
            PersistentTranslationCache::open(&root, CacheLimits::default()).unwrap(),
            identity.clone(),
        );
        portable_result(&mut cold, &mut memory);
        let entry = std::fs::read_dir(&root)
            .unwrap()
            .map(|item| item.unwrap().path())
            .find(|path| path.extension().is_some_and(|extension| extension == "bin"))
            .unwrap();
        let mut bytes = std::fs::read(&entry).unwrap();
        tamper_native_with_valid_digests(&mut bytes);
        std::fs::write(&entry, bytes).unwrap();

        let mut warm = DbtEngine::new(64 * 1024).unwrap();
        warm.attach_persistent_cache(
            PersistentTranslationCache::open(&root, CacheLimits::default()).unwrap(),
            identity,
        );
        let mut cpu = CpuState::new(ENTRY, 0);
        let result = warm.run(&mut cpu, &mut memory, 1);
        assert_eq!(result.exit_reason, ExitReason::PersistentCacheRejected);
        assert_eq!(result.instructions_executed, 0);
        assert!(
            warm.persistent_cache_error()
                .unwrap()
                .contains("fresh translation")
        );
        let snapshot = warm.persistent_cache_snapshot().unwrap();
        assert_eq!(snapshot.hits, 0);
        assert_eq!(snapshot.rejections, 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn blocks_with_host_helpers_are_not_persisted() {
        // mov eax, [0x2000]; add eax, 1; mov [0x2000], eax; hlt. Every
        // guest-memory access calls a host helper, so the emitted words hold
        // host code pointers and cannot be written to the portable cache.
        let root = cache_root("helpers");
        let code = [
            0x8B, 0x05, 0xFA, 0x0F, 0x00, 0x00, 0x83, 0xC0, 0x01, 0x89, 0x05, 0xF1, 0x0F, 0x00,
            0x00, 0xF4,
        ];
        let identity = default_identity(&code);
        let mut memory = GuestMemory::new();
        memory
            .map_region_with_data(ENTRY, code.len(), MemoryPermissions::READ_EXECUTE, &code)
            .unwrap();
        memory
            .map_region(0x2000, 4, MemoryPermissions::READ_WRITE)
            .unwrap();
        memory.write_u32(0x2000, 0x1122_3344).unwrap();
        let mut engine = DbtEngine::new(64 * 1024).unwrap();
        engine.attach_persistent_cache(
            PersistentTranslationCache::open(&root, CacheLimits::default()).unwrap(),
            identity,
        );
        let mut cpu = CpuState::new(ENTRY, 0);
        let result = engine.run(&mut cpu, &mut memory, 16);
        assert_eq!(result.exit_reason, ExitReason::Halt);
        assert_eq!(cpu.get(Register::Rax), 0x1122_3345);
        assert_eq!(engine.persistent_cache_snapshot().unwrap().writes, 0);
        assert_eq!(engine.persistent_cache_error(), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn profile_counts_each_checked_guest_memory_helper_once() {
        // mov eax, [0x2000]; add eax, 1; mov [0x2000], eax; hlt.
        let code = [
            0x8B, 0x05, 0xFA, 0x0F, 0x00, 0x00, 0x83, 0xC0, 0x01, 0x89, 0x05, 0xF1, 0x0F, 0x00,
            0x00, 0xF4,
        ];
        let (mut engine, mut memory) = rx_fixture(&code);
        engine.set_profiling(true);
        memory
            .map_region(0x2000, 4, MemoryPermissions::READ_WRITE)
            .unwrap();
        memory.write_u32(0x2000, 0x1122_3344).unwrap();
        assert_eq!(rax_after_run(&mut engine, &mut memory, 16), 0x1122_3345);
        assert_eq!(memory.read_u32(0x2000).unwrap(), 0x1122_3345);
        assert_eq!(rax_after_run(&mut engine, &mut memory, 16), 0x1122_3346);
        let profile = engine.profile();
        assert_eq!(profile.guest_memory_helper_calls, 4);
        assert_eq!(profile.translations, 1);
        assert_eq!(profile.translated_guest_instructions, 4);
        assert_eq!(profile.verified_cache_bytes, code.len() as u64);
    }

    #[test]
    fn profile_ratios_match_the_code_cache_and_emitted_bytes() {
        let (mut engine, mut memory) = writable_fixture(&mov_eax(7));
        engine.set_profiling(true);
        assert_eq!(rax_after_run(&mut engine, &mut memory, 16), 7);
        let profile = engine.profile();
        let used = engine.jit.used();
        let capacity = engine.jit.capacity();
        assert_eq!(profile.code_cache_used_bytes, used);
        assert_eq!(profile.code_cache_capacity_bytes, capacity);
        assert_eq!(
            profile.code_cache_utilization_ppm,
            (u128::from(used as u64) * 1_000_000 / u128::from(capacity as u64)) as u64
        );
        assert_eq!(
            profile.emitted_native_bytes_per_guest_instruction_ppm,
            (u128::from(engine.metrics.native_bytes_emitted as u64) * 1_000_000 / 2) as u64
        );
    }

    #[test]
    fn timing_collection_is_opt_in() {
        let (mut engine, mut memory) = rx_fixture(&mov_eax(1));
        assert_eq!(rax_after_run(&mut engine, &mut memory, 16), 1);
        let profile = engine.profile();
        assert_eq!(profile.block_selection_ns, 0);
        assert_eq!(profile.translation_ns, 0);
        assert_eq!(profile.dispatch_ns, 0);
        assert_eq!(profile.guest_memory_helper_calls, 0);
        assert_eq!(profile.translations, 1);
    }

    #[test]
    fn unchanged_code_stays_cached() {
        let (mut engine, mut memory) = rx_fixture(&mov_eax(1));
        assert_eq!(rax_after_run(&mut engine, &mut memory, 16), 1);
        assert_eq!(rax_after_run(&mut engine, &mut memory, 16), 1);
        assert_eq!(engine.metrics.blocks_compiled, 1);
        assert_eq!(engine.metrics.cache_hits, 1);
        assert_eq!(engine.metrics.blocks_invalidated, 0);
    }

    #[test]
    fn hot_block_profiling_is_opt_in_and_resettable() {
        let (mut engine, mut memory) = rx_fixture(&mov_eax(1));
        assert_eq!(rax_after_run(&mut engine, &mut memory, 16), 1);
        let profile = engine.hot_block_profile();
        assert!(!profile.enabled);
        assert_eq!(profile.recorded_dispatches, 0);
        assert!(profile.blocks.is_empty());

        engine.set_hot_block_profiling(true);
        engine.reset_hot_block_profile();
        assert_eq!(rax_after_run(&mut engine, &mut memory, 16), 1);
        let profile = engine.hot_block_profile();
        assert!(profile.enabled);
        assert_eq!(profile.recorded_dispatches, 1);
        assert_eq!(profile.recorded_guest_instructions, 2);
        assert_eq!(profile.untracked_dispatches, 0);
        assert_eq!(profile.evicted_blocks, 0);
        assert_eq!(profile.blocks.len(), 1);
        let entry = profile.blocks[0];
        assert_eq!(entry.start_rip, ENTRY);
        assert_eq!(entry.block_limit, MAX_BLOCK_INSTRUCTIONS);
        assert_eq!(entry.executions, 1);
        assert_eq!(entry.guest_instructions, 2);
        assert_eq!(entry.source_bytes, mov_eax(1).len());
        assert!(entry.native_bytes > 0);

        engine.reset_hot_block_profile();
        let reset = engine.hot_block_profile();
        assert!(reset.enabled);
        assert_eq!(reset.recorded_dispatches, 0);
        assert!(reset.blocks.is_empty());
    }

    #[test]
    fn hot_block_profiling_counts_every_block_in_a_loop() {
        let code = counted_loop(200);
        let expected = interpreted(&code, MemoryPermissions::READ_EXECUTE, 10_000);
        let mut memory = link_memory(&code, MemoryPermissions::READ_EXECUTE);
        let mut engine = DbtEngine::new(256 * 1024).unwrap();
        engine.set_block_linking(true);
        engine.set_hot_block_profiling(true);
        let mut cpu = link_cpu();
        let result = engine.run(&mut cpu, &mut memory, 10_000);
        assert_eq!(outcome(result, &memory), expected);
        assert_eq!(engine.link_metrics.links_followed, 0);
        assert_eq!(engine.link_metrics.links_installed, 0);

        let profile = engine.hot_block_profile();
        assert_eq!(engine.metrics.dbt_dispatches, 201);
        assert_eq!(
            profile.recorded_dispatches,
            engine.metrics.dbt_dispatches as u64
        );
        assert_eq!(profile.recorded_guest_instructions, 603);
        assert_eq!(profile.untracked_dispatches, 0);
        assert_eq!(profile.evicted_blocks, 0);
        assert_eq!(profile.blocks.len(), 3);
        assert_eq!(profile.blocks[0].start_rip, ENTRY + 7);
        assert_eq!(profile.blocks[0].executions, 199);
        assert_eq!(profile.blocks[0].guest_instructions, 597);
        assert_eq!(profile.blocks[0].source_bytes, 10);
        for pair in profile.blocks.windows(2) {
            assert!(pair[0].score() >= pair[1].score());
        }
    }

    #[test]
    fn hot_block_profile_is_bounded_and_sorted() {
        let count = HOT_BLOCK_PROFILE_CAPACITY + 8;
        let mut code = Vec::new();
        for _ in 0..count {
            code.extend_from_slice(&[0xE9, 0, 0, 0, 0]);
        }
        code.push(0xF4);
        for index in 0..count {
            let next = ENTRY + ((index + 1) * 5) as u64;
            let next_ip = ENTRY + (index * 5 + 5) as u64;
            let displacement = (next as i64 - next_ip as i64) as i32;
            code[index * 5 + 1..index * 5 + 5].copy_from_slice(&displacement.to_le_bytes());
        }

        let (mut engine, mut memory) = writable_fixture(&code);
        engine.set_hot_block_profiling(true);
        let mut cpu = CpuState::new(ENTRY, 0);
        let result = engine.run(&mut cpu, &mut memory, count + 1);
        assert_eq!(result.exit_reason, ExitReason::Halt);
        assert_eq!(result.instructions_executed, count + 1);

        let profile = engine.hot_block_profile();
        assert_eq!(profile.recorded_dispatches, (count + 1) as u64);
        assert_eq!(profile.recorded_guest_instructions, (count + 1) as u64);
        assert_eq!(profile.blocks.len(), HOT_BLOCK_PROFILE_CAPACITY);
        assert_eq!(profile.evicted_blocks, 9);
        assert_eq!(profile.untracked_dispatches, 0);
        for pair in profile.blocks.windows(2) {
            assert!(pair[0].score() >= pair[1].score());
        }
    }

    #[test]
    fn hot_block_profiling_follows_retranslation_at_the_same_address() {
        let (mut engine, mut memory) = writable_fixture(&mov_eax(1));
        engine.set_hot_block_profiling(true);
        assert_eq!(rax_after_run(&mut engine, &mut memory, 16), 1);
        memory.write_bytes(ENTRY + 1, &[2]).unwrap();
        assert_eq!(rax_after_run(&mut engine, &mut memory, 16), 2);
        assert_eq!(engine.metrics.blocks_compiled, 3);
        assert_eq!(engine.metrics.blocks_invalidated, 1);

        // With the writable code page truncating every block before its
        // writable bytes, the program is a one-instruction mov block and a
        // one-instruction hlt block. Each run dispatches both once — chain
        // links cannot form because the mov block is recompiled before its
        // exit slot is ever followed twice — so four dispatches of one guest
        // instruction each are recorded, and the retranslated mov block at
        // the same address accounts for two executions of one instruction.
        let profile = engine.hot_block_profile();
        assert_eq!(profile.recorded_dispatches, 4);
        assert_eq!(profile.recorded_guest_instructions, 4);
        assert_eq!(profile.blocks.len(), 2);
        // Both blocks executed two dispatches of one instruction; the
        // score tie-break orders the higher guest address first.
        assert_eq!(profile.blocks[0].start_rip, ENTRY + 5);
        assert_eq!(profile.blocks[0].executions, 2);
        assert_eq!(profile.blocks[0].guest_instructions, 2);
        // The mov entry accumulates across its retranslation at ENTRY.
        assert_eq!(profile.blocks[1].start_rip, ENTRY);
        assert_eq!(profile.blocks[1].executions, 2);
        assert_eq!(profile.blocks[1].guest_instructions, 2);
        assert_eq!(profile.blocks[1].source_bytes, 5);
    }

    #[test]
    fn hot_block_profiling_restores_the_linking_preference() {
        let code = counted_loop(200);
        let (mut engine, mut memory) = writable_fixture(&code);
        engine.set_hot_block_profiling(true);
        let result = engine.run(&mut CpuState::new(ENTRY, 0), &mut memory, 10_000);
        assert_eq!(result.exit_reason, ExitReason::Halt);
        assert_eq!(engine.link_metrics.links_followed, 0);
        assert_eq!(engine.link_metrics.links_installed, 0);

        engine.set_hot_block_profiling(false);
        let result = engine.run(&mut CpuState::new(ENTRY, 0), &mut memory, 10_000);
        assert_eq!(result.exit_reason, ExitReason::Halt);
        assert!(
            engine.link_metrics.links_followed >= 190,
            "{:?}",
            engine.link_metrics
        );
    }

    #[test]
    fn fault_guard_scratch_capacity_is_reused_without_stale_positions() {
        // mov eax, [rip + 0]; hlt. The memory access emits a fault guard.
        let code = [0x8B, 0x05, 0, 0, 0, 0, 0xF4];
        let (mut engine, memory) = writable_fixture(&code);
        assert_eq!(engine.fault_guard_scratch.len(), 0);
        let first = engine.compile_block(ENTRY, &memory, 16).unwrap();
        let capacity = engine.fault_guard_scratch.capacity();
        assert!(capacity > 0);
        assert_eq!(engine.fault_guard_scratch.len(), 0);

        let second = engine.compile_block(ENTRY, &memory, 16).unwrap();
        assert_eq!(engine.fault_guard_scratch.capacity(), capacity);
        assert_eq!(engine.fault_guard_scratch.len(), 0);
        assert_eq!(first.start, second.start);
    }

    #[test]
    fn rewritten_code_is_translated_again() {
        let (mut engine, mut memory) = writable_fixture(&mov_eax(1));
        assert_eq!(rax_after_run(&mut engine, &mut memory, 16), 1);
        memory.write_bytes(ENTRY + 1, &[2]).unwrap();
        assert_eq!(rax_after_run(&mut engine, &mut memory, 16), 2);
        // The code page is writable, so intra-block SMC truncation splits the
        // program into a mov block and a hlt block: the first run compiles
        // both, the rewrite invalidates only the mov block, whose
        // retranslation is the third compilation.
        assert_eq!(engine.metrics.blocks_compiled, 3);
        assert_eq!(engine.metrics.blocks_invalidated, 1);
        // The new translation is cached in turn.
        assert_eq!(rax_after_run(&mut engine, &mut memory, 16), 2);
        assert_eq!(engine.metrics.blocks_compiled, 3);
    }

    #[test]
    fn rewriting_the_last_byte_of_a_block_is_detected() {
        let (mut engine, mut memory) = writable_fixture(&mov_eax(1));
        assert_eq!(rax_after_run(&mut engine, &mut memory, 16), 1);
        // HLT becomes NOP, so the block now runs off the end of the mapping.
        memory.write_bytes(ENTRY + 5, &[0x90]).unwrap();
        let mut cpu = CpuState::new(ENTRY, 0);
        let result = engine.run(&mut cpu, &mut memory, 16);
        assert!(matches!(result.exit_reason, ExitReason::MemoryFault(_)));
        assert_eq!(engine.metrics.blocks_invalidated, 1);
    }

    #[test]
    fn budget_limited_block_is_checked_against_current_bytes() {
        let (mut engine, mut memory) = writable_fixture(&mov_eax(1));
        for expected in [1, 3] {
            let mut cpu = CpuState::new(ENTRY, 0);
            let result = engine.run(&mut cpu, &mut memory, 1);
            assert_eq!(result.exit_reason, ExitReason::StepLimitExceeded);
            assert_eq!(cpu.get(Register::Rax), expected);
            memory.write_bytes(ENTRY + 1, &[3]).unwrap();
        }
        assert_eq!(engine.metrics.blocks_invalidated, 1);
    }

    #[test]
    fn another_address_space_does_not_reuse_a_block() {
        let (mut engine, mut first) = writable_fixture(&mov_eax(1));
        let (_, mut second) = writable_fixture(&mov_eax(7));
        assert_eq!(rax_after_run(&mut engine, &mut first, 16), 1);
        assert_eq!(rax_after_run(&mut engine, &mut second, 16), 7);

        let mut unmapped = GuestMemory::new();
        let mut cpu = CpuState::new(ENTRY, 0);
        let result = engine.run(&mut cpu, &mut unmapped, 16);
        assert!(matches!(result.exit_reason, ExitReason::MemoryFault(_)));
    }

    #[test]
    fn cached_block_obeys_remaining_budget() {
        let code = [
            0x48, 0x83, 0xC0, 0x80, // add rax, -128
            0x48, 0x83, 0xE8, 0xFF, // sub rax, -1
            0x48, 0x83, 0xE8, 0x02, // sub rax, 2
            0xF4, // hlt
        ];
        let (mut engine, initial, mut memory) = fixture(&code);

        let whole = engine.run(&mut initial.clone(), &mut memory, 16);
        assert_eq!(whole.instructions_executed, 4);
        assert_eq!(whole.exit_reason, ExitReason::Halt);
        assert_eq!(whole.final_state.get(Register::Rax), (-129_i64) as u64);

        for _ in 0..2 {
            let mut cpu = initial.clone();
            let limited = engine.run(&mut cpu, &mut memory, 2);
            assert_eq!(limited.instructions_executed, 2);
            assert_eq!(limited.exit_reason, ExitReason::StepLimitExceeded);
            assert_eq!(cpu.rip, ENTRY + 8);
            assert_eq!(cpu.get(Register::Rax), (-127_i64) as u64);

            let resumed = engine.run(&mut cpu, &mut memory, 2);
            assert_eq!(resumed.instructions_executed, 2);
            assert_eq!(resumed.exit_reason, ExitReason::Halt);
            assert_eq!(resumed.final_state, whole.final_state);
        }
        assert_eq!(engine.metrics.blocks_compiled, 3);
        assert_eq!(engine.metrics.cache_misses, 3);
        assert_eq!(engine.metrics.cache_hits, 2);
    }

    #[test]
    fn budget_does_not_decode_a_later_unsupported_opcode() {
        let code = [
            0x48, 0x83, 0xC0, 0x01, // add rax, 1
            0xCC, // int3 (unsupported)
        ];
        let (mut engine, mut cpu, mut memory) = fixture(&code);
        let limited = engine.run(&mut cpu, &mut memory, 1);
        assert_eq!(limited.exit_reason, ExitReason::StepLimitExceeded);
        assert_eq!(limited.instructions_executed, 1);
        assert_eq!(cpu.rip, ENTRY + 4);
        assert_eq!(cpu.get(Register::Rax), 1);
        let unsupported = engine.run(&mut cpu, &mut memory, 1);
        assert_eq!(
            unsupported.exit_reason,
            ExitReason::IllegalInstruction(0xCC)
        );
        assert_eq!(unsupported.instructions_executed, 0);
    }

    #[test]
    fn completed_store_survives_the_next_fault_or_budget_boundary() {
        for native in [false, true] {
            for (tail, fault) in [
                (&[0xcc][..], ExitReason::IllegalInstruction(0xcc)),
                (
                    &[0xb8, 1][..],
                    ExitReason::MemoryFault(MemoryError::UnmappedAddress(ENTRY + 5)),
                ),
                (
                    &[0x48, 0x8b, 0x02, 0xf4][..],
                    ExitReason::MemoryFault(MemoryError::UnmappedAddress(0x4000)),
                ),
            ] {
                for budget in [0, 1, 16] {
                    // mov [rcx], rax; then an illegal, truncated or faulting instruction.
                    let code = [&[0x48, 0x89, 0x01][..], tail].concat();
                    let (mut engine, mut cpu, mut memory) = fixture(&code);
                    memory
                        .map_region(0x3000, 8, MemoryPermissions::READ_WRITE)
                        .unwrap();
                    cpu.set(Register::Rax, 0x1234);
                    cpu.set(Register::Rcx, 0x3000);
                    cpu.set(Register::Rdx, 0x4000);
                    let mut expected = cpu.clone();
                    if budget > 0 {
                        expected.rip += 3;
                    }
                    let result = if native {
                        engine.run(&mut cpu, &mut memory, budget)
                    } else {
                        crate::cpu::Interpreter::new(cpu, &mut memory, budget).run()
                    };
                    assert_eq!(result.instructions_executed, budget.min(1));
                    assert_eq!(
                        result.exit_reason,
                        if budget <= 1 {
                            ExitReason::StepLimitExceeded
                        } else {
                            fault
                        }
                    );
                    assert_eq!(result.final_state, expected);
                    assert_eq!(
                        memory.read_u64(0x3000).unwrap(),
                        if budget == 0 { 0 } else { 0x1234 }
                    );
                }
            }
        }
    }

    #[test]
    fn hlt_preserves_first_memory_fault() {
        let code = [
            0x48, 0x8B, 0x01, // mov rax, [rcx]
            0x48, 0x8B, 0x02, // mov rax, [rdx]
            0xF4, // hlt
        ];
        let (mut engine, mut cpu, mut memory) = fixture(&code);
        cpu.set(Register::Rcx, 0x2000);
        cpu.set(Register::Rdx, 0x3000);
        let result = engine.run(&mut cpu, &mut memory, 16);
        assert_eq!(
            result.exit_reason,
            ExitReason::MemoryFault(MemoryError::UnmappedAddress(0x2000))
        );
    }

    #[test]
    fn no_base_sib_computes_displacement_without_base() {
        // mov rax, [0x2000]; hlt
        let code = [
            0x48, 0x8B, 0x04, 0x25, 0x00, 0x20, 0, 0,    // mov rax, [0x2000]
            0xF4, // hlt
        ];
        let (mut engine, mut cpu, mut memory) = fixture(&code);
        memory
            .map_region(0x2000, 16, MemoryPermissions::READ_WRITE)
            .unwrap();
        memory.write_u64(0x2000, 0x1122_3344_5566_7788).unwrap();
        let result = engine.run(&mut cpu, &mut memory, 16);
        assert_eq!(result.exit_reason, ExitReason::Halt);
        assert_eq!(cpu.get(Register::Rax), 0x1122_3344_5566_7788);
    }

    #[test]
    fn sib_store_executes_through_the_native_dbt() {
        // mov [rsp + 0x20], rbx; hlt. The SIB store form that the static
        // probe used to report as a startup blocker.
        let code = [
            0x48, 0x89, 0x5c, 0x24, 0x20, // mov [rsp + 0x20], rbx
            0xF4, // hlt
        ];
        let (mut engine, mut cpu, mut memory) = fixture(&code);
        const STACK: u64 = 0x4000;
        const STORED_ADDR: u64 = 0x4020;
        const STORED_VALUE: u64 = 0x1122_3344_5566_7788;
        cpu.set(Register::Rsp, STACK);
        cpu.set(Register::Rbx, STORED_VALUE);
        memory
            .map_region(STACK, 0x100, MemoryPermissions::READ_WRITE)
            .unwrap();
        let result = engine.run(&mut cpu, &mut memory, 16);
        assert_eq!(result.exit_reason, ExitReason::Halt);
        assert_eq!(memory.read_u64(STORED_ADDR).unwrap(), STORED_VALUE);
    }

    /// A 32-bit MOVSX destination holds a 32-bit result, so the upper half of
    /// the register must be cleared.
    ///
    /// The encodings are `movsbl eax, bl` (0F BE C3) and
    /// `movsbq rdx, bl` (48 0F BE D3), as produced by LLVM 23.1.6
    /// `llvm-mc -show-encoding`. With `bl = 0xFF` the 32-bit destination holds
    /// 0x00000000ffffffff while the 64-bit destination holds the sign
    /// extension across all 64 bits.
    ///
    /// Per Intel SDM Volume 1, "Address Calculations in 64-Bit Mode": "32-bit
    /// operands generate a 32-bit result, zero-extended to a 64-bit result in
    /// the destination general-purpose register."
    #[test]
    fn movsx_to_a_32_bit_destination_clears_the_upper_half() {
        // mov rbx, 0xffffffffffffffff (48 BB <imm64>)
        // movsbl eax, bl (0F BE C3)
        // movsbq rdx, bl (48 0F BE D3)
        let mut code = vec![0x48, 0xBB];
        code.extend_from_slice(&u64::MAX.to_le_bytes());
        code.extend_from_slice(&[0x0F, 0xBE, 0xC3]);
        code.extend_from_slice(&[0x48, 0x0F, 0xBE, 0xD3]);
        code.push(0xF4); // hlt

        let (mut engine, mut cpu, mut memory) = fixture(&code);
        cpu.set(Register::Rbx, u64::MAX);
        let result = engine.run(&mut cpu, &mut memory, 16);

        assert_eq!(result.exit_reason, ExitReason::Halt);
        assert_eq!(result.final_state.get(Register::Rax), 0x0000_0000_ffff_ffff);
        assert_eq!(result.final_state.get(Register::Rdx), 0xffff_ffff_ffff_ffff);
    }

    /// A 32-bit MOVSX destination from a 16-bit source also holds a 32-bit
    /// result.
    ///
    /// The encodings are `movswl eax, bx` (0F BF C3) and
    /// `movswq rdx, bx` (48 0F BF D3), as produced by LLVM 23.1.6
    /// `llvm-mc -show-encoding`.
    #[test]
    fn movsx_from_a_word_to_a_32_bit_destination_clears_the_upper_half() {
        // mov rbx, 0xffffffffffffffff (48 BB <imm64>)
        // movswl eax, bx (0F BF C3)
        // movswq rdx, bx (48 0F BF D3)
        let mut code = vec![0x48, 0xBB];
        code.extend_from_slice(&u64::MAX.to_le_bytes());
        code.extend_from_slice(&[0x0F, 0xBF, 0xC3]);
        code.extend_from_slice(&[0x48, 0x0F, 0xBF, 0xD3]);
        code.push(0xF4); // hlt

        let (mut engine, mut cpu, mut memory) = fixture(&code);
        cpu.set(Register::Rbx, u64::MAX);
        let result = engine.run(&mut cpu, &mut memory, 16);

        assert_eq!(result.exit_reason, ExitReason::Halt);
        assert_eq!(result.final_state.get(Register::Rax), 0x0000_0000_ffff_ffff);
        assert_eq!(result.final_state.get(Register::Rdx), 0xffff_ffff_ffff_ffff);
    }

    /// The same 32-bit destination rule applies to the memory source forms.
    ///
    /// The encodings are `movsbl eax, byte [rdi]` (0F BE 07) and
    /// `movsbq rdx, byte [rdi]` (48 0F BE 17), as produced by LLVM 23.1.6
    /// `llvm-mc -show-encoding`.
    #[test]
    fn movsx_from_memory_to_a_32_bit_destination_clears_the_upper_half() {
        // mov rdi, 0x4000 (48 BF <imm64>)
        // movsbl eax, byte [rdi] (0F BE 07)
        // movsbq rdx, byte [rdi] (48 0F BE 17)
        let mut code = vec![0x48, 0xBF];
        code.extend_from_slice(&0x4000u64.to_le_bytes());
        code.extend_from_slice(&[0x0F, 0xBE, 0x07]);
        code.extend_from_slice(&[0x48, 0x0F, 0xBE, 0x17]);
        code.push(0xF4); // hlt

        let (mut engine, mut cpu, mut memory) = fixture(&code);
        memory
            .map_region(0x4000, 0x100, MemoryPermissions::READ_WRITE)
            .unwrap();
        memory.write_u8(0x4000, 0xFF).unwrap();
        let result = engine.run(&mut cpu, &mut memory, 16);

        assert_eq!(result.exit_reason, ExitReason::Halt);
        assert_eq!(result.final_state.get(Register::Rax), 0x0000_0000_ffff_ffff);
        assert_eq!(result.final_state.get(Register::Rdx), 0xffff_ffff_ffff_ffff);
    }

    #[test]
    fn indirect_call_target_fault_leaves_guest_stack_unchanged() {
        // call qword ptr [rip + 0x1000]; hlt. The IAT slot is outside the
        // mapped code region, so the read must fault before the push.
        let code = [0xFF, 0x15, 0x00, 0x10, 0x00, 0x00, 0xF4];
        let (mut engine, mut cpu, mut memory) = fixture(&code);
        memory
            .map_region(0x3000, 0x100, MemoryPermissions::READ_WRITE)
            .unwrap();
        cpu.set(Register::Rsp, 0x3080);
        let result = engine.run(&mut cpu, &mut memory, 16);
        assert_eq!(
            result.exit_reason,
            ExitReason::MemoryFault(MemoryError::UnmappedAddress(ENTRY + 0x1006))
        );
        assert_eq!(cpu.get(Register::Rsp), 0x3080);
    }

    #[test]
    fn indirect_register_call_preserves_stack_and_target() {
        // mov rax, 0x2000; call rax; hlt. 0x2000 is unmapped in this fixture,
        // so the translated call must fault after pushing and leave RIP at the
        // trampoline rather than executing translated bytes at an unknown address.
        let code = [
            0x48, 0xB8, 0x00, 0x20, 0, 0, 0, 0, 0, 0, // mov rax, 0x2000
            0xFF, 0xD0, // call rax
            0xF4, // hlt
        ];
        let (mut engine, mut cpu, mut memory) = fixture(&code);
        memory
            .map_region(0x3000, 0x100, MemoryPermissions::READ_WRITE)
            .unwrap();
        cpu.set(Register::Rsp, 0x3080);
        let result = engine.run(&mut cpu, &mut memory, 16);
        // The call itself succeeds; the next dispatch faults on unmapped code.
        assert!(
            matches!(result.exit_reason, ExitReason::MemoryFault(_)),
            "unexpected exit: {:?}",
            result.exit_reason
        );
        assert_eq!(cpu.get(Register::Rsp), 0x3078);
        assert_eq!(memory.read_u64(0x3078).unwrap(), ENTRY + 12);
    }

    #[test]
    fn wave55_hosted_capacity_is_bounded_and_configurable() {
        assert_eq!(hosted_jit_capacity(Some(8u64 << 30), None), 32 * JIT_MIB);
        assert_eq!(hosted_jit_capacity(Some(16u64 << 30), None), 64 * JIT_MIB);
        assert_eq!(hosted_jit_capacity(Some(24u64 << 30), None), 96 * JIT_MIB);
        assert_eq!(hosted_jit_capacity(Some(64u64 << 30), None), 128 * JIT_MIB);
        assert_eq!(hosted_jit_capacity(Some(1), None), 8 * JIT_MIB);
        assert_eq!(hosted_jit_capacity(None, None), 16 * JIT_MIB);
        assert_eq!(hosted_jit_capacity(None, Some("1")), JIT_MIB);
        assert_eq!(hosted_jit_capacity(None, Some("256")), 256 * JIT_MIB);
        for invalid in ["0", "257", "garbage", "-1"] {
            assert_eq!(hosted_jit_capacity(None, Some(invalid)), 16 * JIT_MIB);
        }
    }

    #[test]
    fn wave55_recycle_discards_link_targets_and_recompiles() {
        let code = counted_loop(200);
        let (mut engine, mut cpu, mut memory) = fixture(&code);
        let first = engine.run(&mut cpu, &mut memory, 10_000);
        assert_eq!(first.exit_reason, ExitReason::Halt);
        assert_eq!(cpu.get(Register::Rax), 600);
        assert!(engine.link_metrics.links_followed > 0);
        engine.recycle_jit();
        assert!(engine.block_cache.is_empty());
        assert!(engine.limited_block_cache.is_empty());
        assert!(engine.decoded_blocks.is_empty());
        assert!(engine.links.chunks.is_empty());
        assert_eq!(engine.jit.used(), 0);
        let mut fresh = CpuState::new(ENTRY, 0);
        let second = engine.run(&mut fresh, &mut memory, 10_000);
        assert_eq!(second.exit_reason, ExitReason::Halt);
        assert_eq!(second.final_state, first.final_state);
        assert_eq!(second.instructions_executed, first.instructions_executed);
    }

    #[test]
    fn wave55_recycles_small_cache_without_losing_guest_state() {
        const BLOCKS: usize = 128;
        const ADDS: usize = 16;
        let block_len = ADDS * 4 + 5;
        let mut code = vec![0u8; BLOCKS * block_len];
        for block in 0..BLOCKS {
            let start = block * block_len;
            for add in 0..ADDS {
                let at = start + add * 4;
                code[at..at + 4].copy_from_slice(&[0x48, 0x83, 0xC0, 0x01]);
            }
            let at = start + ADDS * 4;
            if block + 1 == BLOCKS {
                code[at] = 0xF4;
            } else {
                let next = (block + 1) * block_len;
                let rel = next as i32 - (at + 5) as i32;
                code[at] = 0xE9;
                code[at + 1..at + 5].copy_from_slice(&rel.to_le_bytes());
            }
        }
        let mut memory = GuestMemory::new();
        memory
            .map_region_with_data(ENTRY, code.len(), MemoryPermissions::READ_EXECUTE, &code)
            .unwrap();
        let mut engine = DbtEngine::new(16 * 1024).unwrap();
        engine.set_jit_recycling(true);
        let mut cpu = CpuState::new(ENTRY, 0);
        let result = engine.run(&mut cpu, &mut memory, BLOCKS * ADDS * 2);
        assert_eq!(result.exit_reason, ExitReason::Halt);
        assert_eq!(cpu.get(Register::Rax), (BLOCKS * ADDS) as u64);
        assert!(engine.jit_recycles() > 0);
        assert!(engine.jit.used() <= engine.jit.capacity());
    }

    #[test]
    fn wave90_native_branch_recycling_preserves_guest_state() {
        let code = counted_loop(200);
        let (mut engine, mut cpu, mut memory) = fixture(&code);
        engine.native_branch_publication = true;
        let first = engine.run(&mut cpu, &mut memory, 10_000);
        assert_eq!(first.exit_reason, ExitReason::Halt);
        assert_eq!(cpu.get(Register::Rax), 600);
        assert!(engine.link_metrics.links_followed > 0);
        assert!(engine.native_branch_publications() > 0);
        engine.recycle_jit();
        assert!(engine.block_cache.is_empty());
        assert!(engine.limited_block_cache.is_empty());
        assert!(engine.decoded_blocks.is_empty());
        assert!(engine.links.chunks.is_empty());
        assert_eq!(engine.jit.used(), 0);
        let mut fresh = CpuState::new(ENTRY, 0);
        let second = engine.run(&mut fresh, &mut memory, 10_000);
        assert_eq!(second.exit_reason, ExitReason::Halt);
        assert_eq!(second.final_state, first.final_state);
        assert_eq!(second.instructions_executed, first.instructions_executed);
    }

    #[test]
    fn exhausted_code_cache_reports_a_distinct_exit_reason() {
        const BLOCKS: usize = 128;
        const ADDS: usize = 16;
        let block_len = ADDS * 4 + 5;
        let mut code = vec![0u8; BLOCKS * block_len];
        for block in 0..BLOCKS {
            let start = block * block_len;
            for add in 0..ADDS {
                let at = start + add * 4;
                code[at..at + 4].copy_from_slice(&[0x48, 0x83, 0xC0, 0x01]);
            }
            let at = start + ADDS * 4;
            if block + 1 == BLOCKS {
                code[at] = 0xF4;
            } else {
                let next = (block + 1) * block_len;
                let rel = next as i32 - (at + 5) as i32;
                code[at] = 0xE9;
                code[at + 1..at + 5].copy_from_slice(&rel.to_le_bytes());
            }
        }
        let mut memory = GuestMemory::new();
        memory
            .map_region_with_data(ENTRY, code.len(), MemoryPermissions::READ_EXECUTE, &code)
            .unwrap();
        let mut engine = DbtEngine::new(16 * 1024).unwrap();
        let mut cpu = CpuState::new(ENTRY, 0);
        let result = engine.run(&mut cpu, &mut memory, BLOCKS * ADDS * 2);
        assert_eq!(result.exit_reason, ExitReason::JitCacheExhausted);
        assert!(engine.metrics.blocks_compiled < BLOCKS);
    }

    #[test]
    fn translated_blocks_balance_a_48_byte_frame() {
        let code = [0x48, 0x83, 0xC0, 0x01, 0xF4]; // add rax, 1; hlt
        let (mut engine, mut cpu, mut memory) = fixture(&code);
        let result = engine.run(&mut cpu, &mut memory, 16);
        assert_eq!(result.exit_reason, ExitReason::Halt);
        let emitted = engine.assembler.instructions();
        assert_eq!(emitted[0], 0xa9bd7bfd); // stp x29, x30, [sp, #-48]!
        assert_eq!(emitted[emitted.len() - 2], 0xa8c37bfd); // ldp x29, x30, [sp], #48
        assert_eq!(*emitted.last().unwrap(), 0xd65f03c0); // ret
    }

    #[test]
    fn fences_lower_to_inner_shareable_barriers_without_fallbacks() {
        let code = [
            0x0F, 0xAE, 0xF0, // mfence
            0x0F, 0xAE, 0xE8, // lfence
            0x0F, 0xAE, 0xF8, // sfence
            0xF4, // hlt
        ];
        let (mut engine, mut cpu, mut memory) = fixture(&code);
        let before = cpu.clone();
        let result = engine.run(&mut cpu, &mut memory, 16);
        assert_eq!(result.exit_reason, ExitReason::Halt);
        assert_eq!(result.instructions_executed, 4);
        assert_eq!(engine.metrics.interpreter_fallbacks, 0);
        let mut expected = before;
        expected.rip = ENTRY + code.len() as u64;
        assert_eq!(cpu, expected);
        assert_eq!(
            engine
                .assembler
                .instructions()
                .iter()
                .filter(|word| **word == 0xd5033bbf)
                .count(),
            3,
            "each fence lowers to one DMB ISH"
        );
    }

    #[test]
    fn faulting_push_leaves_rsp_and_guest_memory_unchanged() {
        // push rax with RSP aimed at an unmapped page. x86 raises the fault
        // without decrementing RSP or writing the stack.
        let code = [0x50, 0xF4]; // push rax; hlt
        let (mut engine, mut cpu, mut memory) = fixture(&code);
        cpu.set(Register::Rax, 0x1234_5678);
        cpu.set(Register::Rsp, 0x9000);
        let result = engine.run(&mut cpu, &mut memory, 16);
        assert_eq!(
            result.exit_reason,
            ExitReason::MemoryFault(MemoryError::UnmappedAddress(0x8FF8))
        );
        assert_eq!(cpu.get(Register::Rsp), 0x9000);
        assert_eq!(cpu.rip, ENTRY);
        assert_eq!(result.instructions_executed, 0);
    }

    #[test]
    fn mid_block_fault_reports_only_completed_instructions() {
        let code = [
            0x48, 0x83, 0xC0, 0x01, // add rax, 1
            0x48, 0x8B, 0x01, // mov rax, [rcx] (unmapped)
            0x48, 0x83, 0xC0, 0x01, // add rax, 1 (must not run)
            0xF4, // hlt
        ];
        let (mut engine, mut cpu, mut memory) = fixture(&code);
        cpu.set(Register::Rcx, 0x9000);
        let result = engine.run(&mut cpu, &mut memory, 16);
        assert_eq!(
            result.exit_reason,
            ExitReason::MemoryFault(MemoryError::UnmappedAddress(0x9000))
        );
        assert_eq!(result.instructions_executed, 1);
        assert_eq!(cpu.get(Register::Rax), 1);
        assert_eq!(cpu.rip, ENTRY + 4);
    }

    #[test]
    fn rip_relative_immediate_store_uses_end_of_instruction() {
        let code = [
            0x48, 0xC7, 0x05, 0xFA, 0x0F, 0, 0, 0xEF, 0xFF, 0xFF,
            0xFF, // mov [rip+0xffa], -17
            0xF4, // hlt
        ];
        let (mut engine, mut cpu, mut memory) = fixture(&code);
        memory
            .map_region(0x2000, 16, MemoryPermissions::READ_WRITE)
            .unwrap();
        let result = engine.run(&mut cpu, &mut memory, 2);
        assert_eq!(result.exit_reason, ExitReason::Halt);
        let mut stored = [0; 16];
        memory.read_bytes(0x2000, &mut stored).unwrap();
        assert_eq!(
            stored,
            [
                0, 0, 0, 0, 0, 0xEF, 255, 255, 255, 255, 255, 255, 255, 0, 0, 0
            ]
        );
    }

    /// Run one original fixture on the native DBT and on the interpreter, and
    /// require the same architectural state and a clean halt from both.
    fn assert_both_engines(code: &[u8], setup: impl Fn(&mut CpuState)) -> CpuState {
        let (mut engine, mut native, mut native_memory) = fixture(code);
        setup(&mut native);
        let translated = engine.run(&mut native, &mut native_memory, 16);
        assert_eq!(translated.exit_reason, ExitReason::Halt);

        let (_, mut interpreted, mut memory) = fixture(code);
        setup(&mut interpreted);
        let result = crate::cpu::Interpreter::new(interpreted, &mut memory, 16).run();
        assert_eq!(result.exit_reason, ExitReason::Halt);
        assert_eq!(result.final_state, translated.final_state);
        translated.final_state
    }

    /// Run one BMI2 lowering natively and through the interpreter. Unlike the
    /// generic agreement helper, this requires that the instruction did not
    /// fall back to the shared semantics.
    fn assert_native_bmi(code: &[u8], setup: impl Fn(&mut CpuState, &mut GuestMemory)) -> CpuState {
        let (mut engine, mut native, mut native_memory) = fixture(code);
        setup(&mut native, &mut native_memory);
        let translated = engine.run(&mut native, &mut native_memory, 16);
        assert_eq!(translated.exit_reason, ExitReason::Halt);
        assert_eq!(engine.metrics.interpreter_fallbacks, 0);

        let (_, mut interpreted, mut memory) = fixture(code);
        setup(&mut interpreted, &mut memory);
        let result = crate::cpu::Interpreter::new(interpreted, &mut memory, 16).run();
        assert_eq!(result.exit_reason, ExitReason::Halt);
        assert_eq!(result.final_state, translated.final_state);
        translated.final_state
    }

    #[test]
    fn bmi2_variable_shifts_and_rotates_are_native_and_match_the_interpreter() {
        // shlx ebx, r9d, ecx: the 32-bit count masks to 33 & 31 = 1.
        let state = assert_native_bmi(&[0xC4, 0xC2, 0x71, 0xF7, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 0x1234_5678);
            cpu.set(Register::Rcx, 33);
        });
        assert_eq!(state.get(Register::Rbx), 0x2468_ACF0);

        // shrx ebx, r9d, ecx.
        let state = assert_native_bmi(&[0xC4, 0xC2, 0x73, 0xF7, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 0x1234_5678);
            cpu.set(Register::Rcx, 33);
        });
        assert_eq!(state.get(Register::Rbx), 0x091A_2B3C);

        // sarx ebx, r9d, ecx: arithmetic sign extension occurs inside the
        // 32-bit result, which then zero-extends into RBX.
        let state = assert_native_bmi(&[0xC4, 0xC2, 0x72, 0xF7, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 0x0000_0000_EDCB_A988);
            cpu.set(Register::Rcx, 33);
        });
        assert_eq!(state.get(Register::Rbx), 0xF6E5_D4C4);

        // rorx ebx, r9d, 37: the immediate count is reduced modulo 32.
        let state = assert_native_bmi(&[0xC4, 0xC3, 0x7B, 0xF0, 0xD9, 0x25, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 0x1234_5678)
        });
        assert_eq!(state.get(Register::Rbx), 0xC091_A2B3);

        // shlx rbx, r9, rcx: the 64-bit count masks to 65 & 63 = 1.
        let state = assert_native_bmi(&[0xC4, 0xC2, 0xF1, 0xF7, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 0x1234_5678_9ABC_DEF0);
            cpu.set(Register::Rcx, 65);
        });
        assert_eq!(state.get(Register::Rbx), 0x2468_ACF1_3579_BDE0);

        // shrx rbx, r9, rcx.
        let state = assert_native_bmi(&[0xC4, 0xC2, 0xF3, 0xF7, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 0x1234_5678_9ABC_DEF0);
            cpu.set(Register::Rcx, 65);
        });
        assert_eq!(state.get(Register::Rbx), 0x091A_2B3C_4D5E_6F78);

        // sarx rbx, r9, rcx: a negative 64-bit source keeps its sign through
        // the arithmetic shift.
        let state = assert_native_bmi(&[0xC4, 0xC2, 0xF2, 0xF7, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 0xEDCB_A987_6543_2110);
            cpu.set(Register::Rcx, 65);
        });
        assert_eq!(state.get(Register::Rbx), 0xF6E5_D4C3_B2A1_9088);

        // rorx rbx, r9, 69 rotates by 69 & 63 = 5.
        let state = assert_native_bmi(&[0xC4, 0xC3, 0xFB, 0xF0, 0xD9, 0x45, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 0x1234_5678_9ABC_DEF0)
        });
        assert_eq!(state.get(Register::Rbx), 0x8091_A2B3_C4D5_E6F7);
    }

    #[test]
    fn bmi2_variable_shift_aliases_destination_source_and_count() {
        // shlx edx, edx, edx. Starting at one, the count and source are both
        // one, so the result is two even though all three operands alias.
        let state = assert_native_bmi(&[0xC4, 0xE2, 0x69, 0xF7, 0xD2, 0xF4], |cpu, _| {
            cpu.set(Register::Rdx, 1);
        });
        assert_eq!(state.get(Register::Rdx), 2);
    }

    #[test]
    fn bmi2_memory_sources_use_checked_accesses_and_match_the_interpreter() {
        // shlx r10d, dword [rsi + rdi*4 + 16], r12d.
        let state = assert_native_bmi(
            &[0xC4, 0x62, 0x19, 0xF7, 0x54, 0xBE, 0x10, 0xF4],
            |cpu, memory| {
                cpu.set(Register::Rsi, 0x1FF0);
                cpu.set(Register::Rdi, 0);
                cpu.set(Register::R12, 5);
                memory
                    .map_region(0x2000, 0x100, MemoryPermissions::READ_WRITE)
                    .unwrap();
                memory.write_u32(0x2000, 0x1234_5678).unwrap();
            },
        );
        assert_eq!(state.get(Register::R10), 0x468A_CF00);

        // sarx r10, qword [rsi + rdi*4 + 16], r12.
        let state = assert_native_bmi(
            &[0xC4, 0x62, 0x9A, 0xF7, 0x54, 0xBE, 0x10, 0xF4],
            |cpu, memory| {
                cpu.set(Register::Rsi, 0x1FF0);
                cpu.set(Register::Rdi, 0);
                cpu.set(Register::R12, 13);
                memory
                    .map_region(0x2000, 0x100, MemoryPermissions::READ_WRITE)
                    .unwrap();
                memory.write_u64(0x2000, 0xEDCB_A987_6543_2110).unwrap();
            },
        );
        assert_eq!(state.get(Register::R10), 0xFFFF_6E5D_4C3B_2A19);

        // rorx r10d, dword [rsi + rdi*4 + 16], 37.
        let state = assert_native_bmi(
            &[0xC4, 0x63, 0x7B, 0xF0, 0x54, 0xBE, 0x10, 0x25, 0xF4],
            |cpu, memory| {
                cpu.set(Register::Rsi, 0x1FF0);
                cpu.set(Register::Rdi, 0);
                memory
                    .map_region(0x2000, 0x100, MemoryPermissions::READ_WRITE)
                    .unwrap();
                memory.write_u32(0x2000, 0x1234_5678).unwrap();
            },
        );
        assert_eq!(state.get(Register::R10), 0xC091_A2B3);
    }

    #[test]
    fn mulx_is_native_and_matches_the_interpreter() {
        // mulx ebx, r9d, ecx. High bits of the implicit EDX multiplier and
        // ECX multiplicand do not participate in the 32-bit product.
        let state = assert_native_bmi(&[0xC4, 0xE2, 0x33, 0xF6, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::Rdx, 0xAAAA_AAAA_FFFF_FFFF);
            cpu.set(Register::Rcx, 0x5555_5555_FFFF_FFFF);
        });
        assert_eq!(state.get(Register::R9), 1);
        assert_eq!(state.get(Register::Rbx), 0xFFFF_FFFE);

        // mulx rbx, r9, rcx: RBX receives the high half and R9 the low half.
        let state = assert_native_bmi(&[0xC4, 0xE2, 0xB3, 0xF6, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::Rdx, u64::MAX);
            cpu.set(Register::Rcx, u64::MAX);
        });
        assert_eq!(state.get(Register::R9), 1);
        assert_eq!(state.get(Register::Rbx), u64::MAX - 1);
    }

    #[test]
    fn mulx_aliased_destinations_write_low_before_high() {
        // mulx ebx, ebx, ecx. When both destinations are EBX, the low write
        // happens first and the high half remains visible.
        let state = assert_native_bmi(&[0xC4, 0xE2, 0x63, 0xF6, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::Rdx, u64::MAX);
            cpu.set(Register::Rcx, u64::MAX);
        });
        assert_eq!(state.get(Register::Rbx), 0xFFFF_FFFE);
    }

    #[test]
    fn mulx_memory_sources_are_checked_before_any_destination_write() {
        // mulx r10d, r12d, dword [rsi + rdi*4 + 16].
        let code = [0xC4, 0x62, 0x1B, 0xF6, 0x54, 0xBE, 0x10, 0xF4];
        let state = assert_native_bmi(&code, |cpu, memory| {
            cpu.set(Register::Rsi, 0x1FF0);
            cpu.set(Register::Rdi, 0);
            cpu.set(Register::Rdx, 0xAAAA_AAAA_FFFF_FFFF);
            memory
                .map_region(0x2000, 0x100, MemoryPermissions::READ_WRITE)
                .unwrap();
            memory.write_u32(0x2000, 0xFFFF_FFFF).unwrap();
        });
        assert_eq!(state.get(Register::R12), 1);
        assert_eq!(state.get(Register::R10), 0xFFFF_FFFE);

        let (mut engine, mut cpu, mut memory) = fixture(&code);
        cpu.set(Register::Rsi, 0x1FF0);
        cpu.set(Register::Rdi, 0);
        cpu.set(Register::Rdx, u64::MAX);
        cpu.set(Register::R10, 0x1111_2222_3333_4444);
        cpu.set(Register::R12, 0x5555_6666_7777_8888);
        let result = engine.run(&mut cpu, &mut memory, 16);
        assert_eq!(
            result.exit_reason,
            ExitReason::MemoryFault(MemoryError::UnmappedAddress(0x2000))
        );
        assert_eq!(engine.metrics.interpreter_fallbacks, 0);
        assert_eq!(result.final_state.get(Register::R10), 0x1111_2222_3333_4444);
        assert_eq!(result.final_state.get(Register::R12), 0x5555_6666_7777_8888);
    }

    #[test]
    fn pdep_pext_edge_masks_are_native_and_match_the_interpreter() {
        // pdep ebx, r9d, ecx: low source bits deposit into the sparse mask.
        let state = assert_native_bmi(&[0xC4, 0xE2, 0x33, 0xF5, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 0xFFFF_FFFF);
            cpu.set(Register::Rcx, 0xAAAA_AAAA);
        });
        assert_eq!(state.get(Register::Rbx), 0xAAAA_AAAA);

        // pext ebx, r9d, ecx compresses the alternating masked bits.
        let state = assert_native_bmi(&[0xC4, 0xE2, 0x32, 0xF5, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 0xFFFF_FFFF);
            cpu.set(Register::Rcx, 0xAAAA_AAAA);
        });
        assert_eq!(state.get(Register::Rbx), 0xFFFF);

        // pdep rbx, r9, rcx: the low source bit reaches the top mask bit.
        let state = assert_native_bmi(&[0xC4, 0xE2, 0xB3, 0xF5, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 1);
            cpu.set(Register::Rcx, 0x8000_0000_0000_0000);
        });
        assert_eq!(state.get(Register::Rbx), 0x8000_0000_0000_0000);

        // pext rbx, r9, rcx: the top masked source bit compresses to bit zero.
        let state = assert_native_bmi(&[0xC4, 0xE2, 0xB2, 0xF5, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 0x8000_0000_0000_0000);
            cpu.set(Register::Rcx, 0x8000_0000_0000_0000);
        });
        assert_eq!(state.get(Register::Rbx), 1);

        // A zero mask terminates either loop without touching flags or writing
        // a nonzero destination.
        for op in [0x33, 0x32] {
            let state = assert_native_bmi(&[0xC4, 0xE2, op, 0xF5, 0xD9, 0xF4], |cpu, _| {
                cpu.set(Register::R9, u64::MAX);
                cpu.set(Register::Rcx, 0);
                cpu.set(Register::Rbx, 0xFFFF_FFFF);
            });
            assert_eq!(state.get(Register::Rbx), 0);
        }
    }

    #[test]
    fn pdep_pext_alias_and_memory_mask_are_native() {
        // pdep edx, edx, edx. The all-equal source/mask reads happen before the
        // one destination write.
        let state = assert_native_bmi(&[0xC4, 0xE2, 0x6B, 0xF5, 0xD2, 0xF4], |cpu, _| {
            cpu.set(Register::Rdx, 0xF0);
        });
        assert_eq!(state.get(Register::Rdx), 0);

        // pext edx, edx, edx compresses the four set bits to 0xF.
        let state = assert_native_bmi(&[0xC4, 0xE2, 0x6A, 0xF5, 0xD2, 0xF4], |cpu, _| {
            cpu.set(Register::Rdx, 0xF0);
        });
        assert_eq!(state.get(Register::Rdx), 0xF);

        // pext r10d, r12d, dword [rsi + rdi*4 + 16]. The checked memory mask is
        // read before the destination write.
        let state = assert_native_bmi(
            &[0xC4, 0x62, 0x1A, 0xF5, 0x54, 0xBE, 0x10, 0xF4],
            |cpu, memory| {
                cpu.set(Register::Rsi, 0x1FF0);
                cpu.set(Register::Rdi, 0);
                cpu.set(Register::R12, 0xB);
                memory
                    .map_region(0x2000, 0x100, MemoryPermissions::READ_WRITE)
                    .unwrap();
                memory.write_u32(0x2000, 5).unwrap();
            },
        );
        assert_eq!(state.get(Register::R10), 1);
    }

    #[test]
    fn tzcnt_lzcnt_widths_zero_sources_and_flags_are_native() {
        // tzcnt ebx, r9d: only the low 32 bits participate; their bit 4 gives
        // count 4, so CF and ZF both clear.
        let state = assert_native_bmi(&[0xF3, 0x41, 0x0F, 0xBC, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 0xFFFF_FFFF_0000_0010);
        });
        assert_eq!(state.get(Register::Rbx), 4);
        assert!(!state.flags.cf && !state.flags.zf);

        // A zero low 32-bit source clamps the count to the operand width and
        // sets CF. Bits above the operand must not make the source nonzero.
        let state = assert_native_bmi(&[0xF3, 0x41, 0x0F, 0xBC, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 1u64 << 32);
        });
        assert_eq!(state.get(Register::Rbx), 32);
        assert!(state.flags.cf && !state.flags.zf);

        // lzcnt bx, r9w counts in exactly 16 bits and preserves the upper 48
        // destination bits, as a 16-bit register write requires.
        let state = assert_native_bmi(&[0x66, 0xF3, 0x41, 0x0F, 0xBD, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 0x1_0000_0008);
            cpu.set(Register::Rbx, 0x1122_3344_5566_AAAA);
        });
        assert_eq!(state.get(Register::Rbx), 0x1122_3344_5566_000C);
        assert!(!state.flags.cf && !state.flags.zf);

        // lzcnt rbx, r9 with the top bit set has count zero, so ZF is set and
        // CF remains clear.
        let state = assert_native_bmi(&[0xF3, 0x49, 0x0F, 0xBD, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 1u64 << 63);
        });
        assert_eq!(state.get(Register::Rbx), 0);
        assert!(!state.flags.cf && state.flags.zf);

        // A zero 64-bit source counts the whole width and sets CF.
        let state = assert_native_bmi(&[0xF3, 0x49, 0x0F, 0xBC, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 0);
        });
        assert_eq!(state.get(Register::Rbx), 64);
        assert!(state.flags.cf && !state.flags.zf);
    }

    #[test]
    fn tzcnt_memory_source_is_checked_before_any_commit() {
        // tzcnt r10, qword [rsi + rdi*4 + 16].
        let state = assert_native_bmi(
            &[0xF3, 0x4C, 0x0F, 0xBC, 0x54, 0xBE, 0x10, 0xF4],
            |cpu, memory| {
                cpu.set(Register::Rsi, 0x1FF0);
                cpu.set(Register::Rdi, 0);
                memory
                    .map_region(0x2000, 0x100, MemoryPermissions::READ_WRITE)
                    .unwrap();
                memory.write_u64(0x2000, 0x8000).unwrap();
            },
        );
        assert_eq!(state.get(Register::R10), 15);
        assert!(!state.flags.cf && !state.flags.zf);

        // The same form at an unmapped address faults before the destination
        // or flags change.
        let code = [0xF3, 0x4C, 0x0F, 0xBC, 0x54, 0xBE, 0x10, 0xF4];
        let (mut engine, mut cpu, mut memory) = fixture(&code);
        cpu.set(Register::Rsi, 0x8FF0);
        cpu.set(Register::Rdi, 0);
        cpu.set(Register::R10, 0x1122);
        cpu.flags.cf = false;
        cpu.flags.zf = false;
        let result = engine.run(&mut cpu, &mut memory, 16);
        assert!(matches!(result.exit_reason, ExitReason::MemoryFault(_)));
        assert_eq!(cpu.get(Register::R10), 0x1122);
        assert!(!cpu.flags.cf && !cpu.flags.zf);
        assert_eq!(engine.metrics.interpreter_fallbacks, 0);
    }

    #[test]
    fn popcnt_widths_dense_zero_sources_and_flags_are_native() {
        // popcnt ebx, r9d: only the low 32 dense bits count, even when the
        // architectural register has one bits above them.
        let state = assert_native_bmi(&[0xF3, 0x41, 0x0F, 0xB8, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, u64::MAX);
            cpu.flags.cf = true;
            cpu.flags.of = true;
            cpu.flags.sf = true;
            cpu.flags.pf = true;
            cpu.flags.af = true;
        });
        assert_eq!(state.get(Register::Rbx), 32);
        assert!(!state.flags.zf);
        assert!(!state.flags.cf && !state.flags.of && !state.flags.sf);
        assert!(!state.flags.pf && !state.flags.af);

        // A zero low 32-bit source counts zero, sets ZF, and clears the other
        // five flags even though the high register bits are nonzero.
        let state = assert_native_bmi(&[0xF3, 0x41, 0x0F, 0xB8, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, u64::MAX << 32);
            cpu.flags.cf = true;
            cpu.flags.zf = false;
        });
        assert_eq!(state.get(Register::Rbx), 0);
        assert!(state.flags.zf && !state.flags.cf);

        // popcnt bx, r9w counts exactly 16 bits and preserves the upper 48
        // destination bits.
        let state = assert_native_bmi(&[0x66, 0xF3, 0x41, 0x0F, 0xB8, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 0x1_0000_F00F);
            cpu.set(Register::Rbx, 0x1122_3344_5566_AAAA);
        });
        assert_eq!(state.get(Register::Rbx), 0x1122_3344_5566_0008);

        // popcnt rbx, r9 counts both the low and high set bits of a 64-bit
        // sparse source.
        let state = assert_native_bmi(&[0xF3, 0x49, 0x0F, 0xB8, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, (1u64 << 63) | 1);
        });
        assert_eq!(state.get(Register::Rbx), 2);
        assert!(!state.flags.zf);
    }

    #[test]
    fn popcnt_memory_source_is_checked_before_any_commit() {
        // popcnt r10, qword [rsi + rdi*4 + 16].
        let state = assert_native_bmi(
            &[0xF3, 0x4C, 0x0F, 0xB8, 0x54, 0xBE, 0x10, 0xF4],
            |cpu, memory| {
                cpu.set(Register::Rsi, 0x1FF0);
                cpu.set(Register::Rdi, 0);
                memory
                    .map_region(0x2000, 0x100, MemoryPermissions::READ_WRITE)
                    .unwrap();
                memory.write_u64(0x2000, 0xF0F0_F0F0_F0F0_F0F0).unwrap();
            },
        );
        assert_eq!(state.get(Register::R10), 32);

        // An unmapped source leaves the destination and every flag unchanged.
        let code = [0xF3, 0x4C, 0x0F, 0xB8, 0x54, 0xBE, 0x10, 0xF4];
        let (mut engine, mut cpu, mut memory) = fixture(&code);
        cpu.set(Register::Rsi, 0x8FF0);
        cpu.set(Register::Rdi, 0);
        cpu.set(Register::R10, 0x1122);
        cpu.flags.cf = true;
        cpu.flags.zf = false;
        let result = engine.run(&mut cpu, &mut memory, 16);
        assert!(matches!(result.exit_reason, ExitReason::MemoryFault(_)));
        assert_eq!(cpu.get(Register::R10), 0x1122);
        assert!(cpu.flags.cf && !cpu.flags.zf);
        assert_eq!(engine.metrics.interpreter_fallbacks, 0);
    }

    #[test]
    fn andn_register_memory_alias_widths_and_flags_are_native() {
        // andn ebx, r9d, ecx = ~r9d & ecx.
        let state = assert_native_bmi(&[0xC4, 0xE2, 0x30, 0xF2, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 0xFFFF_FFFF_0000_00F0);
            cpu.set(Register::Rcx, 0x0000_0000_0000_0FFF);
            cpu.flags.cf = true;
            cpu.flags.of = true;
        });
        assert_eq!(state.get(Register::Rbx), 0xF0F);
        assert!(!state.flags.cf && !state.flags.of);
        assert!(!state.flags.zf && !state.flags.sf);

        // The same-register alias still uses the original value for both
        // inputs, so the result is zero and ZF is set.
        let state = assert_native_bmi(&[0xC4, 0xE2, 0x68, 0xF2, 0xD2, 0xF4], |cpu, _| {
            cpu.set(Register::Rdx, 0x1234_5678);
        });
        assert_eq!(state.get(Register::Rdx), 0);
        assert!(state.flags.zf && !state.flags.sf);

        // andn r10, r12, qword [rsi + rdi*4 + 16].
        let state = assert_native_bmi(
            &[0xC4, 0x62, 0x98, 0xF2, 0x54, 0xBE, 0x10, 0xF4],
            |cpu, memory| {
                cpu.set(Register::R12, 0x00FF_00FF_00FF_00FF);
                cpu.set(Register::Rsi, 0x1FF0);
                cpu.set(Register::Rdi, 0);
                memory
                    .map_region(0x2000, 0x100, MemoryPermissions::READ_WRITE)
                    .unwrap();
                memory.write_u64(0x2000, 0x8000_0000_F0F0_F0F0).unwrap();
            },
        );
        assert_eq!(state.get(Register::R10), 0x8000_0000_F000_F000);
        assert!(state.flags.sf && !state.flags.zf);
    }

    #[test]
    fn bls_operations_flags_widths_alias_and_memory_are_native() {
        // blsi ebx, r9d isolates bit 3 of 0x18 and sets CF for nonzero input.
        let state = assert_native_bmi(&[0xC4, 0xC2, 0x60, 0xF3, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 0x18);
        });
        assert_eq!(state.get(Register::Rbx), 8);
        assert!(state.flags.cf && !state.flags.zf && !state.flags.sf && !state.flags.of);

        // blsmsk ebx, r9d forms (source-1)^source. Its ZF is architecturally
        // clear even though the operation is in the same group.
        let state = assert_native_bmi(&[0xC4, 0xC2, 0x60, 0xF3, 0xD1, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 8);
            cpu.flags.cf = false;
            cpu.flags.zf = true;
        });
        assert_eq!(state.get(Register::Rbx), 15);
        assert!(!state.flags.cf && !state.flags.zf && !state.flags.sf);

        // blsr ebx, r9d with a zero input produces zero, sets both CF and ZF,
        // and respects the low 32 input bits rather than high register bits.
        let state = assert_native_bmi(&[0xC4, 0xC2, 0x60, 0xF3, 0xC9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 1u64 << 32);
        });
        assert_eq!(state.get(Register::Rbx), 0);
        assert!(state.flags.cf && state.flags.zf && !state.flags.sf);

        // blsi rbx, r9 keeps the full 64-bit high bit and reports it in SF.
        let state = assert_native_bmi(&[0xC4, 0xC2, 0xE0, 0xF3, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 1u64 << 63);
        });
        assert_eq!(state.get(Register::Rbx), 1u64 << 63);
        assert!(state.flags.cf && !state.flags.zf && state.flags.sf);

        // blsr edx, edx reads its source before overwriting the same register.
        let state = assert_native_bmi(&[0xC4, 0xE2, 0x68, 0xF3, 0xCA, 0xF4], |cpu, _| {
            cpu.set(Register::Rdx, 8);
        });
        assert_eq!(state.get(Register::Rdx), 0);
        assert!(!state.flags.cf && state.flags.zf);

        // blsi r10, qword [rsi + rdi*4 + 16] uses the checked memory source.
        let state = assert_native_bmi(
            &[0xC4, 0xE2, 0xA8, 0xF3, 0x5C, 0xBE, 0x10, 0xF4],
            |cpu, memory| {
                cpu.set(Register::Rsi, 0x1FF0);
                cpu.set(Register::Rdi, 0);
                memory
                    .map_region(0x2000, 0x100, MemoryPermissions::READ_WRITE)
                    .unwrap();
                memory.write_u64(0x2000, 0x30).unwrap();
            },
        );
        assert_eq!(state.get(Register::R10), 0x10);
        assert!(state.flags.cf && !state.flags.zf);
    }

    #[test]
    fn bextr_bzhi_boundaries_flags_memory_and_alias_are_native() {
        // bextr ebx, r9d, ecx with START=4 and LENGTH=8 extracts the low
        // byte beginning at bit 4.
        let state = assert_native_bmi(&[0xC4, 0xC2, 0x70, 0xF7, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 0xABCD_EF12);
            cpu.set(Register::Rcx, 0x0804);
            cpu.flags.cf = true;
            cpu.flags.of = true;
            cpu.flags.sf = true;
        });
        assert_eq!(state.get(Register::Rbx), 0xF1);
        assert!(!state.flags.cf && !state.flags.of && !state.flags.zf);
        assert!(state.flags.sf, "BEXTR does not write SF");

        // LENGTH zero is an empty extraction: zero result and ZF, with CF/OF
        // clear regardless of the source.
        let state = assert_native_bmi(&[0xC4, 0xC2, 0x70, 0xF7, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, u64::MAX);
            cpu.set(Register::Rcx, 0x0004);
        });
        assert_eq!(state.get(Register::Rbx), 0);
        assert!(state.flags.zf && !state.flags.cf && !state.flags.of);

        // bzhi ebx, r9d, ecx with index 8 keeps exactly the low byte.
        let state = assert_native_bmi(&[0xC4, 0xC2, 0x70, 0xF5, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 0xABCD_EF12);
            cpu.set(Register::Rcx, 8);
        });
        assert_eq!(state.get(Register::Rbx), 0x12);
        assert!(!state.flags.cf && !state.flags.zf && !state.flags.sf);

        // Index zero clears every bit in range without setting CF.
        let state = assert_native_bmi(&[0xC4, 0xC2, 0x70, 0xF5, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, u64::MAX);
            cpu.set(Register::Rcx, 0);
        });
        assert_eq!(state.get(Register::Rbx), 0);
        assert!(!state.flags.cf && state.flags.zf);

        // Index 40 is outside a 32-bit operand, so the source is unchanged
        // and CF is set.
        let state = assert_native_bmi(&[0xC4, 0xC2, 0x70, 0xF5, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::R9, 0x8000_0001);
            cpu.set(Register::Rcx, 40);
        });
        assert_eq!(state.get(Register::Rbx), 0x8000_0001);
        assert!(state.flags.cf && !state.flags.zf && state.flags.sf);

        // bextr edx, edx, edx reads source and control before overwriting the
        // shared destination.
        let state = assert_native_bmi(&[0xC4, 0xE2, 0x68, 0xF7, 0xD2, 0xF4], |cpu, _| {
            cpu.set(Register::Rdx, 0x0804);
        });
        assert_eq!(state.get(Register::Rdx), 0x80);

        // bzhi r10, qword [rsi + rdi*4 + 16], r12 uses a checked memory source.
        let state = assert_native_bmi(
            &[0xC4, 0x62, 0x98, 0xF5, 0x54, 0xBE, 0x10, 0xF4],
            |cpu, memory| {
                cpu.set(Register::Rsi, 0x1FF0);
                cpu.set(Register::Rdi, 0);
                cpu.set(Register::R12, 16);
                memory
                    .map_region(0x2000, 0x100, MemoryPermissions::READ_WRITE)
                    .unwrap();
                memory.write_u64(0x2000, 0x0000_0000_0001_2345).unwrap();
            },
        );
        assert_eq!(state.get(Register::R10), 0x2345);
        assert!(!state.flags.cf && !state.flags.zf);
    }

    #[test]
    fn crc32_widths_initial_values_aliases_and_memory_are_native() {
        if !crc32_native_available() {
            return;
        }

        // crc32 ebx, r9b uses only the low source byte and the low 32 bits of
        // the initial destination CRC.
        let state = assert_native_bmi(&[0xF2, 0x41, 0x0F, 0x38, 0xF0, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::Rbx, 0xFFFF_FFFF_1234_5678);
            cpu.set(Register::R9, 0xFFFF_FFFF_FFFF_FF9A);
        });
        assert_eq!(state.get(Register::Rbx), 0x0219_ECBB);

        // crc32 ebx, r9w consumes the word low byte first.
        let state = assert_native_bmi(
            &[0x66, 0xF2, 0x41, 0x0F, 0x38, 0xF1, 0xD9, 0xF4],
            |cpu, _| {
                cpu.set(Register::Rbx, 0x89AB_CDEF);
                cpu.set(Register::R9, 0xFFFF_0000_BEAF);
            },
        );
        assert_eq!(state.get(Register::Rbx), 0x9DDF_E856);

        // crc32 ebx, r9d consumes all four bytes little-endian.
        let state = assert_native_bmi(&[0xF2, 0x41, 0x0F, 0x38, 0xF1, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::Rbx, u64::from(u32::MAX));
            cpu.set(Register::R9, 0x1234_5678);
        });
        assert_eq!(state.get(Register::Rbx), 0x4DEC_E20C);

        // crc32 rbx, r9 consumes eight bytes and zero-extends the 32-bit CRC
        // into the 64-bit destination.
        let state = assert_native_bmi(&[0xF2, 0x49, 0x0F, 0x38, 0xF1, 0xD9, 0xF4], |cpu, _| {
            cpu.set(Register::Rbx, 0xFFFF_FFFF_1234_5678);
            cpu.set(Register::R9, 0x0123_4567_89AB_CDEF);
        });
        assert_eq!(state.get(Register::Rbx), 0xA3D2_07BE);

        // crc32 edx, edx reads the initial CRC and source before overwriting
        // the shared register.
        let state = assert_native_bmi(&[0xF2, 0x0F, 0x38, 0xF1, 0xD2, 0xF4], |cpu, _| {
            cpu.set(Register::Rdx, 0x1234_5678);
        });
        assert_eq!(state.get(Register::Rdx), 0);

        // crc32 ebx, ah exercises the high-byte register path before masking.
        let state = assert_native_bmi(&[0xF2, 0x0F, 0x38, 0xF0, 0xDC, 0xF4], |cpu, _| {
            cpu.set(Register::Rbx, 0);
            cpu.set(Register::Rax, 0x7700);
        });
        assert_eq!(state.get(Register::Rbx), 0xA552_30E6);

        // crc32 r10, qword [rsi + rdi*4 + 16] uses the checked memory source.
        let state = assert_native_bmi(
            &[0xF2, 0x4C, 0x0F, 0x38, 0xF1, 0x54, 0xBE, 0x10, 0xF4],
            |cpu, memory| {
                cpu.set(Register::R10, 0);
                cpu.set(Register::Rsi, 0x1FF0);
                cpu.set(Register::Rdi, 0);
                memory
                    .map_region(0x2000, 0x100, MemoryPermissions::READ_WRITE)
                    .unwrap();
                memory.write_u64(0x2000, 0x0123_4567_89AB_CDEF).unwrap();
            },
        );
        assert_eq!(state.get(Register::R10), 0xE998_6AA9);
    }

    #[test]
    fn register_cmpxchg_widths_aliases_and_high_bytes_are_native() {
        // cmpxchg ebx, ecx: mismatch loads the old destination into EAX.
        let state = assert_native_bmi(&[0x0F, 0xB1, 0xCB, 0xF4], |cpu, _| {
            cpu.set(Register::Rax, 0x1000);
            cpu.set(Register::Rbx, 0x2000);
            cpu.set(Register::Rcx, 0xDEAD_BEEF);
        });
        assert_eq!(state.get(Register::Rax), 0x2000);
        assert_eq!(state.get(Register::Rbx), 0x2000);
        assert!(!state.flags.zf);

        // cmpxchg ebx, ecx: equality stores the source and sets ZF.
        let state = assert_native_bmi(&[0x0F, 0xB1, 0xCB, 0xF4], |cpu, _| {
            cpu.set(Register::Rax, 0x2000);
            cpu.set(Register::Rbx, 0x2000);
            cpu.set(Register::Rcx, 0xDEAD_BEEF);
        });
        assert_eq!(state.get(Register::Rax), 0x2000);
        assert_eq!(state.get(Register::Rbx), 0xDEAD_BEEF);
        assert!(state.flags.zf);

        // cmpxchg rbx, rcx: a 64-bit boundary comparison exercises SF/OF.
        let state = assert_native_bmi(&[0x48, 0x0F, 0xB1, 0xCB, 0xF4], |cpu, _| {
            cpu.set(Register::Rax, 0x8000_0000_0000_0000);
            cpu.set(Register::Rbx, 1);
            cpu.set(Register::Rcx, 0x1234_5678_9ABC_DEF0);
        });
        assert_eq!(state.get(Register::Rax), 1);
        assert_eq!(state.get(Register::Rbx), 1);
        assert!(!state.flags.sf);
        assert!(state.flags.of);

        // cmpxchg bx, cx: word sign/overflow come from bit 15, not bit 31.
        assert_native_bmi(&[0x66, 0x0F, 0xB1, 0xCB, 0xF4], |cpu, _| {
            cpu.set(Register::Rax, 0x8000);
            cpu.set(Register::Rbx, 1);
            cpu.set(Register::Rcx, 0xBEEF);
        });

        // cmpxchg ah, bl: the accumulator is AL while the destination is the
        // high byte of RAX. The comparison and partial writes must stay apart.
        let state = assert_native_bmi(&[0x0F, 0xB0, 0xDC, 0xF4], |cpu, _| {
            cpu.set(Register::Rax, 0x1122_3344_5566_7777);
            cpu.set(Register::Rbx, 0x99);
        });
        assert_eq!(state.get(Register::Rax), 0x1122_3344_5566_9977);
        assert!(state.flags.zf);

        // cmpxchg eax, edx aliases the accumulator and destination. Equality is
        // certain and the shared register must end as the source, not the old
        // accumulator value.
        let state = assert_native_bmi(&[0x0F, 0xB1, 0xD0, 0xF4], |cpu, _| {
            cpu.set(Register::Rax, 0x1234_5678);
            cpu.set(Register::Rdx, 0xCAFE_BABE);
        });
        assert_eq!(state.get(Register::Rax), 0xCAFE_BABE);
        assert!(state.flags.zf);

        // Memory destinations and locked forms deliberately remain on the
        // shared semantics until guest memory has an atomic backing design.
        let bytes = [0x0F, 0xB1, 0x08];
        let memory_insn = decode(ENTRY, |address| {
            bytes.get((address - ENTRY) as usize).copied().ok_or(())
        })
        .unwrap();
        assert!(!is_native(&memory_insn));
    }

    #[test]
    fn lea_widths_sib_and_segment_override_match_the_interpreter() {
        // lea eax, [rbx+rcx*4-0x80]
        let state = assert_both_engines(&[0x8D, 0x44, 0x8B, 0x80, 0xF4], |cpu| {
            cpu.set(Register::Rax, u64::MAX);
            cpu.set(Register::Rbx, 0x1000);
            cpu.set(Register::Rcx, 3);
        });
        assert_eq!(state.get(Register::Rax), 0xF8C);

        // lea ax, [rbx+rcx*8+0x1234]; the upper 48 bits are preserved.
        let state = assert_both_engines(&[0x66, 0x8D, 0x84, 0xCB, 0x34, 0x12, 0, 0, 0xF4], |cpu| {
            cpu.set(Register::Rax, 0x1122_3333_5555_AAAA);
            cpu.set(Register::Rbx, 0x1000);
            cpu.set(Register::Rcx, 2);
        });
        assert_eq!(state.get(Register::Rax), 0x1122_3333_5555_2244);

        // lea rax, [r13+r12*4+0x10]: REX.X and REX.B extend the SIB indexes.
        let state = assert_both_engines(&[0x4B, 0x8D, 0x44, 0xA5, 0x10, 0xF4], |cpu| {
            cpu.set(Register::R12, 0x10);
            cpu.set(Register::R13, 0x2000);
        });
        assert_eq!(state.get(Register::Rax), 0x2050);

        // lea rax, fs:[rbx-0x10]: LEA computes an effective address and so
        // ignores the segment base that a memory access would add.
        let state = assert_both_engines(&[0x64, 0x48, 0x8D, 0x43, 0xF0, 0xF4], |cpu| {
            cpu.set(Register::Rbx, 0x3000);
            cpu.fs_base = 0x4000;
        });
        assert_eq!(state.get(Register::Rax), 0x2FF0);
    }

    #[test]
    fn rip_relative_lea_uses_the_end_of_the_instruction_for_either_displacement() {
        // lea rax, [rip+0x10]: end ENTRY+7, positive displacement.
        let state = assert_both_engines(&[0x48, 0x8D, 0x05, 0x10, 0, 0, 0, 0xF4], |_| {});
        assert_eq!(state.get(Register::Rax), ENTRY + 7 + 0x10);

        // lea rax, [rip-0x10]: the sign-extended disp32 wraps below ENTRY.
        let state = assert_both_engines(&[0x48, 0x8D, 0x05, 0xF0, 0xFF, 0xFF, 0xFF, 0xF4], |_| {});
        assert_eq!(state.get(Register::Rax), ENTRY + 7 - 0x10);

        // lea eax, [rip-8]: the 32-bit result zero-extends the wrapped address.
        let state = assert_both_engines(&[0x8D, 0x05, 0xF8, 0xFF, 0xFF, 0xFF, 0xF4], |_| {});
        assert_eq!(state.get(Register::Rax), ENTRY + 6 - 8);

        // lea ax, [rip-0x200]: a 16-bit write keeps the upper 48 bits.
        let state = assert_both_engines(&[0x66, 0x8D, 0x05, 0x00, 0xFE, 0xFF, 0xFF, 0xF4], |cpu| {
            cpu.set(Register::Rax, 0x1122_3333_5555_AAAA)
        });
        assert_eq!(
            state.get(Register::Rax),
            0x1122_3333_5555_0000 | (ENTRY + 7 - 0x200)
        );
    }

    // FS/GS segment override regression tests from #280 (#72), restored after a
    // merge-conflict resolution dropped them.
    /// A segment-relative store and load through the FS base.
    ///
    /// The encodings are `mov [fs:0x8], rbx` (64 48 89 1C 25 08 00 00 00)
    /// and `mov rdx, [fs:0x8]` (64 48 8B 14 25 08 00 00 00), as produced by
    /// LLVM 23.1.6 `llvm-mc -show-encoding`. The SIB byte 0x25 selects "no
    /// index" and "no base", so the address is the FS base plus the
    /// displacement 8.
    ///
    /// Per Intel SDM Volume 3A section 3.4.4 the linear address is
    /// `(FS or GS).base + index + displacement`, so the store must land at
    /// `FS_BASE + 8`.
    #[test]
    fn fs_segment_override_adds_the_fs_base_to_the_address() {
        let code = [
            0x64, 0x48, 0x89, 0x1C, 0x25, 0x08, 0x00, 0x00, 0x00, // mov [fs:0x8], rbx
            0x64, 0x48, 0x8B, 0x14, 0x25, 0x08, 0x00, 0x00, 0x00, // mov rdx, [fs:0x8]
            0xF4, // hlt
        ];
        let (mut engine, mut cpu, mut memory) = fixture(&code);
        const FS_BASE: u64 = 0x7000;
        const GS_BASE: u64 = 0x8000;
        const STORED_VALUE: u64 = 0x1122_3344_5566_7788;
        cpu.fs_base = FS_BASE;
        cpu.gs_base = GS_BASE;
        cpu.set(Register::Rbx, STORED_VALUE);
        memory
            .map_region(FS_BASE, 0x100, MemoryPermissions::READ_WRITE)
            .unwrap();
        memory
            .map_region(GS_BASE, 0x100, MemoryPermissions::READ_WRITE)
            .unwrap();

        let result = engine.run(&mut cpu, &mut memory, 16);
        assert_eq!(result.exit_reason, ExitReason::Halt);
        // The store landed at the FS base plus the displacement, not at the
        // bare displacement and not at the GS base. The bare displacement
        // address 8 is not mapped at all, so reaching it would have faulted.
        assert_eq!(memory.read_u64(FS_BASE + 8).unwrap(), STORED_VALUE);
        assert_eq!(memory.read_u64(GS_BASE + 8).unwrap(), 0);
        // The load read back the same location.
        assert_eq!(result.final_state.get(Register::Rdx), STORED_VALUE);
    }

    /// A RIP-relative segment-relative store adds the segment base too.
    ///
    /// The encoding is `mov [fs:(%rip)], rbx` (64 48 89 1D 00 00 00 00), as
    /// produced by LLVM 23.1.6 `llvm-mc -show-encoding`. The displacement is
    /// zero, so the address is the address of the next instruction plus the
    /// FS base.
    ///
    /// The segment base is added to the effective address for every addressing
    /// form, so this must land at `FS_BASE + ENTRY + 8` and not at the bare
    /// RIP-relative address.
    #[test]
    fn rip_relative_segment_override_adds_the_segment_base() {
        let code = [
            0x64, 0x48, 0x89, 0x1D, 0x00, 0x00, 0x00, 0x00, // mov [fs:(%rip)], rbx
            0xF4, // hlt
        ];
        let (mut engine, mut cpu, mut memory) = fixture(&code);
        const FS_BASE: u64 = 0x7000;
        const STORED_VALUE: u64 = 0x1122_3344_5566_7788;
        cpu.fs_base = FS_BASE;
        cpu.set(Register::Rbx, STORED_VALUE);
        // The segment-adjusted address is FS_BASE + ENTRY + 8, so the region
        // has to reach that far.
        memory
            .map_region(FS_BASE, 0x2000, MemoryPermissions::READ_WRITE)
            .unwrap();

        let result = engine.run(&mut cpu, &mut memory, 16);
        assert_eq!(result.exit_reason, ExitReason::Halt);
        // The instruction is 8 bytes long, so the next instruction is at
        // ENTRY + 8 and the displacement of zero makes that the offset.
        assert_eq!(memory.read_u64(FS_BASE + ENTRY + 8).unwrap(), STORED_VALUE);
    }

    /// The two execution paths must agree on segment-relative addressing.
    ///
    /// The native DBT translator and the software interpreter are separate
    /// implementations of the same guest semantics, so a program that uses a
    /// segment override must produce the same result and the same memory
    /// writes under both.
    ///
    /// The encodings are `mov [fs:0x8], rbx` (64 48 89 1C 25 08 00 00 00),
    /// `mov [gs:0x10], rbx` (65 48 89 1C 25 10 00 00 00),
    /// `mov rdx, [fs:0x8]` (64 48 8B 14 25 08 00 00 00) and
    /// `mov rsi, [gs:0x10]` (65 48 8B 34 25 10 00 00 00), as produced by
    /// LLVM 23.1.6 `llvm-mc -show-encoding`.
    #[test]
    fn interpreter_and_native_dbt_agree_on_segment_relative_addressing() {
        const CODE: [u8; 37] = [
            0x64, 0x48, 0x89, 0x1C, 0x25, 0x08, 0x00, 0x00, 0x00, // mov [fs:0x8], rbx
            0x65, 0x48, 0x89, 0x1C, 0x25, 0x10, 0x00, 0x00, 0x00, // mov [gs:0x10], rbx
            0x64, 0x48, 0x8B, 0x14, 0x25, 0x08, 0x00, 0x00, 0x00, // mov rdx, [fs:0x8]
            0x65, 0x48, 0x8B, 0x34, 0x25, 0x10, 0x00, 0x00, 0x00, // mov rsi, [gs:0x10]
            0xF4, // hlt
        ];
        const FS_BASE: u64 = 0x7000;
        const GS_BASE: u64 = 0x8000;
        const STORED_VALUE: u64 = 0x1122_3344_5566_7788;

        // The native DBT path.
        let (mut engine, mut cpu, mut memory) = fixture(&CODE);
        cpu.fs_base = FS_BASE;
        cpu.gs_base = GS_BASE;
        cpu.set(Register::Rbx, STORED_VALUE);
        memory
            .map_region(FS_BASE, 0x100, MemoryPermissions::READ_WRITE)
            .unwrap();
        memory
            .map_region(GS_BASE, 0x100, MemoryPermissions::READ_WRITE)
            .unwrap();
        let native = engine.run(&mut cpu, &mut memory, 16);
        assert_eq!(native.exit_reason, ExitReason::Halt);
        let native_memory = memory;

        // The software interpreter path over the same program.
        let mut memory = GuestMemory::new();
        memory
            .map_region_with_data(ENTRY, CODE.len(), MemoryPermissions::READ_EXECUTE, &CODE)
            .unwrap();
        memory
            .map_region(FS_BASE, 0x100, MemoryPermissions::READ_WRITE)
            .unwrap();
        memory
            .map_region(GS_BASE, 0x100, MemoryPermissions::READ_WRITE)
            .unwrap();
        let mut cpu = CpuState::new(ENTRY, 0);
        cpu.fs_base = FS_BASE;
        cpu.gs_base = GS_BASE;
        cpu.set(Register::Rbx, STORED_VALUE);
        let mut interp = crate::cpu::Interpreter::new(cpu, &mut memory, 16);
        let interpreted = interp.run();

        assert_eq!(interpreted.exit_reason, native.exit_reason);
        assert_eq!(interpreted.final_state, native.final_state);
        assert_eq!(
            memory.read_u64(FS_BASE + 8).unwrap(),
            native.final_state.get(Register::Rbx)
        );
        assert_eq!(
            memory.read_u64(GS_BASE + 0x10).unwrap(),
            native.final_state.get(Register::Rbx)
        );
        // The bytes each path left in guest memory must be identical, not only the
        // two words checked above.
        for base in [FS_BASE, GS_BASE] {
            assert_eq!(
                region_bytes(&native_memory, base, 0x100),
                region_bytes(&memory, base, 0x100),
                "segment region at {base:#x}"
            );
        }
    }

    fn region_bytes(memory: &GuestMemory, base: u64, len: usize) -> Vec<u8> {
        let mut bytes = vec![0; len];
        memory.read_bytes(base, &mut bytes).unwrap();
        bytes
    }

    /// FS and GS RIP-relative loads and stores with positive and negative
    /// displacements. The effective address is the segment base plus the address of
    /// the next instruction plus the signed disp32 (AMD64 APM vol. 1, RIP-relative
    /// addressing; FS/GS overrides still apply in 64-bit mode). Each expected address
    /// below is worked out by hand from that rule.
    const RIP_CODE: [u8; 33] = [
        // 0x1000: mov fs:[rip - 0x100], rbx   -> FS + 0x1008 - 0x100 = FS + 0x0F08
        0x64, 0x48, 0x89, 0x1D, 0x00, 0xFF, 0xFF, 0xFF,
        // 0x1008: mov gs:[rip + 0x40], rbx    -> GS + 0x1010 + 0x40 = GS + 0x1050
        0x65, 0x48, 0x89, 0x1D, 0x40, 0x00, 0x00, 0x00,
        // 0x1010: mov rdx, fs:[rip - 0x28]    -> FS + 0x1018 - 0x28 = FS + 0x0FF0
        0x64, 0x48, 0x8B, 0x15, 0xD8, 0xFF, 0xFF, 0xFF,
        // 0x1018: mov rsi, gs:[rip + 0x20]    -> GS + 0x1020 + 0x20 = GS + 0x1040
        0x65, 0x48, 0x8B, 0x35, 0x20, 0x00, 0x00, 0x00, // 0x1020: hlt
        0xF4,
    ];
    const RIP_FS: u64 = 0x10_0000;
    const RIP_GS: u64 = 0x20_0000;
    const RIP_STORED: u64 = 0x0102_0304_0506_0708;
    const RIP_FS_SEED: u64 = 0xA1A2_A3A4_A5A6_A7A8;
    const RIP_GS_SEED: u64 = 0xB1B2_B3B4_B5B6_B7B8;

    fn rip_setup(cpu: &mut CpuState, memory: &mut GuestMemory) {
        cpu.fs_base = RIP_FS;
        cpu.gs_base = RIP_GS;
        cpu.set(Register::Rbx, RIP_STORED);
        for base in [RIP_FS, RIP_GS] {
            memory
                .map_region(base, 0x2000, MemoryPermissions::READ_WRITE)
                .unwrap();
        }
        memory.write_u64(RIP_FS + 0x0FF0, RIP_FS_SEED).unwrap();
        memory.write_u64(RIP_GS + 0x1040, RIP_GS_SEED).unwrap();
    }

    fn check_rip_results(state: &CpuState, memory: &GuestMemory, path: &str) {
        assert_eq!(
            memory.read_u64(RIP_FS + 0x0F08).unwrap(),
            RIP_STORED,
            "{path}: FS store, negative disp"
        );
        assert_eq!(
            memory.read_u64(RIP_GS + 0x1050).unwrap(),
            RIP_STORED,
            "{path}: GS store, positive disp"
        );
        assert_eq!(
            state.get(Register::Rdx),
            RIP_FS_SEED,
            "{path}: FS load, negative disp"
        );
        assert_eq!(
            state.get(Register::Rsi),
            RIP_GS_SEED,
            "{path}: GS load, positive disp"
        );
    }

    #[test]
    fn fs_and_gs_rip_relative_loads_and_stores_use_the_segment_base() {
        let (mut engine, mut cpu, mut memory) = fixture(&RIP_CODE);
        rip_setup(&mut cpu, &mut memory);
        let native = engine.run(&mut cpu, &mut memory, 16);
        assert_eq!(native.exit_reason, ExitReason::Halt);
        check_rip_results(&native.final_state, &memory, "native DBT");
    }

    #[test]
    fn interpreter_and_native_dbt_agree_on_rip_relative_segment_accesses() {
        let (mut engine, mut cpu, mut native_memory) = fixture(&RIP_CODE);
        rip_setup(&mut cpu, &mut native_memory);
        let native = engine.run(&mut cpu, &mut native_memory, 16);

        let (_, mut cpu, mut memory) = fixture(&RIP_CODE);
        rip_setup(&mut cpu, &mut memory);
        let interpreted = crate::cpu::Interpreter::new(cpu, &mut memory, 16).run();

        assert_eq!(interpreted.exit_reason, native.exit_reason);
        assert_eq!(interpreted.final_state, native.final_state);
        check_rip_results(&interpreted.final_state, &memory, "interpreter");
        for base in [RIP_FS, RIP_GS] {
            assert_eq!(
                region_bytes(&native_memory, base, 0x2000),
                region_bytes(&memory, base, 0x2000),
                "segment region at {base:#x}"
            );
        }
    }

    #[test]
    fn rip_relative_segment_faults_report_the_segment_adjusted_address() {
        // One instruction per case, with nothing mapped at either segment base.
        let cases: [(&[u8], u64); 4] = [
            // mov fs:[rip - 0x10], rbx   -> FS + 0x1008 - 0x10
            (
                &[0x64, 0x48, 0x89, 0x1D, 0xF0, 0xFF, 0xFF, 0xFF, 0xF4],
                RIP_FS + 0x0FF8,
            ),
            // mov gs:[rip + 0x30], rbx   -> GS + 0x1008 + 0x30
            (
                &[0x65, 0x48, 0x89, 0x1D, 0x30, 0x00, 0x00, 0x00, 0xF4],
                RIP_GS + 0x1038,
            ),
            // mov rdx, fs:[rip - 0x800]  -> FS + 0x1008 - 0x800
            (
                &[0x64, 0x48, 0x8B, 0x15, 0x00, 0xF8, 0xFF, 0xFF, 0xF4],
                RIP_FS + 0x0808,
            ),
            // mov rsi, gs:[rip + 0x8]    -> GS + 0x1008 + 0x8
            (
                &[0x65, 0x48, 0x8B, 0x35, 0x08, 0x00, 0x00, 0x00, 0xF4],
                RIP_GS + 0x1010,
            ),
        ];
        for (code, fault) in cases {
            let expected = ExitReason::MemoryFault(MemoryError::UnmappedAddress(fault));
            let (mut engine, mut cpu, mut memory) = fixture(code);
            cpu.fs_base = RIP_FS;
            cpu.gs_base = RIP_GS;
            let native = engine.run(&mut cpu, &mut memory, 16);
            assert_eq!(
                native.exit_reason, expected,
                "native DBT, fault at {fault:#x}"
            );

            let (_, mut cpu, mut memory) = fixture(code);
            cpu.fs_base = RIP_FS;
            cpu.gs_base = RIP_GS;
            let interpreted = crate::cpu::Interpreter::new(cpu, &mut memory, 16).run();
            assert_eq!(
                interpreted.exit_reason, expected,
                "interpreter, fault at {fault:#x}"
            );
        }
    }

    /// Both execution paths must agree when an instruction carries an FS and
    /// a GS override together.
    ///
    /// The Intel SDM states that "the effect of redundant prefixes (more than
    /// one prefix from a group) is undefined", and FS and GS are in the same
    /// prefix group. The architecture therefore does not define which base
    /// applies, so this test pins the local rule instead: both paths prefer
    /// GS, and they must agree with each other.
    ///
    /// The encoding is `mov [fs:0x8], rbx` preceded by a GS override
    /// (65 64 48 89 1C 25 08 00 00 00).
    #[test]
    fn redundant_fs_and_gs_overrides_are_handled_the_same_by_both_paths() {
        const CODE: [u8; 11] = [
            0x65, 0x64, 0x48, 0x89, 0x1C, 0x25, 0x08, 0x00, 0x00, 0x00, // mov [fs:0x8], rbx
            0xF4, // hlt
        ];
        const FS_BASE: u64 = 0x7000;
        const GS_BASE: u64 = 0x8000;
        const STORED_VALUE: u64 = 0x1122_3344_5566_7788;

        let (mut engine, mut cpu, mut memory) = fixture(&CODE);
        cpu.fs_base = FS_BASE;
        cpu.gs_base = GS_BASE;
        cpu.set(Register::Rbx, STORED_VALUE);
        memory
            .map_region(FS_BASE, 0x100, MemoryPermissions::READ_WRITE)
            .unwrap();
        memory
            .map_region(GS_BASE, 0x100, MemoryPermissions::READ_WRITE)
            .unwrap();
        let native = engine.run(&mut cpu, &mut memory, 16);
        assert_eq!(native.exit_reason, ExitReason::Halt);

        let mut memory = GuestMemory::new();
        memory
            .map_region_with_data(ENTRY, CODE.len(), MemoryPermissions::READ_EXECUTE, &CODE)
            .unwrap();
        memory
            .map_region(FS_BASE, 0x100, MemoryPermissions::READ_WRITE)
            .unwrap();
        memory
            .map_region(GS_BASE, 0x100, MemoryPermissions::READ_WRITE)
            .unwrap();
        let mut cpu = CpuState::new(ENTRY, 0);
        cpu.fs_base = FS_BASE;
        cpu.gs_base = GS_BASE;
        cpu.set(Register::Rbx, STORED_VALUE);
        let mut interp = crate::cpu::Interpreter::new(cpu, &mut memory, 16);
        let interpreted = interp.run();

        assert_eq!(interpreted.exit_reason, native.exit_reason);
        assert_eq!(interpreted.final_state, native.final_state);
        // The local rule prefers GS, so the store landed at the GS base.
        assert_eq!(memory.read_u64(GS_BASE + 8).unwrap(), STORED_VALUE);
        assert_eq!(memory.read_u64(FS_BASE + 8).unwrap(), 0);
    }

    /// The GS segment override adds the GS base, and distinct FS and GS bases
    /// must not be confused with each other.
    ///
    /// The encodings are `mov [gs:0x8], rbx` (65 48 89 1C 25 08 00 00 00)
    /// and `mov rdx, [gs:0x8]` (65 48 8B 14 25 08 00 00 00), as produced by
    /// LLVM 23.1.6 `llvm-mc -show-encoding`.
    #[test]
    fn gs_segment_override_adds_the_gs_base_to_the_address() {
        let code = [
            0x65, 0x48, 0x89, 0x1C, 0x25, 0x08, 0x00, 0x00, 0x00, // mov [gs:0x8], rbx
            0x65, 0x48, 0x8B, 0x14, 0x25, 0x08, 0x00, 0x00, 0x00, // mov rdx, [gs:0x8]
            0xF4, // hlt
        ];
        let (mut engine, mut cpu, mut memory) = fixture(&code);
        const FS_BASE: u64 = 0x7000;
        const GS_BASE: u64 = 0x8000;
        const STORED_VALUE: u64 = 0x1122_3344_5566_7788;
        cpu.fs_base = FS_BASE;
        cpu.gs_base = GS_BASE;
        cpu.set(Register::Rbx, STORED_VALUE);
        memory
            .map_region(FS_BASE, 0x100, MemoryPermissions::READ_WRITE)
            .unwrap();
        memory
            .map_region(GS_BASE, 0x100, MemoryPermissions::READ_WRITE)
            .unwrap();

        let result = engine.run(&mut cpu, &mut memory, 16);
        assert_eq!(result.exit_reason, ExitReason::Halt);
        assert_eq!(memory.read_u64(GS_BASE + 8).unwrap(), STORED_VALUE);
        // The FS base must be untouched.
        assert_eq!(memory.read_u64(FS_BASE + 8).unwrap(), 0);
        assert_eq!(result.final_state.get(Register::Rdx), STORED_VALUE);
    }

    /// A segment-relative access to an unmapped address must fault, and the
    /// fault must report the segment-adjusted address.
    ///
    /// The encoding is `mov [fs:0x8], rbx` (64 48 89 1C 25 08 00 00 00).
    /// The FS base points outside every mapped region, so the store faults at
    /// `FS_BASE + 8`.
    #[test]
    fn segment_relative_access_to_an_unmapped_address_faults() {
        let code = [
            0x64, 0x48, 0x89, 0x1C, 0x25, 0x08, 0x00, 0x00, 0x00, // mov [fs:0x8], rbx
            0xF4, // hlt
        ];
        let (mut engine, mut cpu, mut memory) = fixture(&code);
        const FS_BASE: u64 = 0x7000;
        cpu.fs_base = FS_BASE;
        cpu.set(Register::Rbx, 0x1122_3344_5566_7788);
        // No region is mapped at FS_BASE, so the segment-adjusted address
        // FS_BASE + 8 is unmapped.

        let result = engine.run(&mut cpu, &mut memory, 16);
        assert_eq!(
            result.exit_reason,
            ExitReason::MemoryFault(MemoryError::UnmappedAddress(FS_BASE + 8))
        );
    }

    /// Intel SDM Volume 1, section 3.4.3.1: for `SUB` and `CMP`, `CF` is the
    /// borrow out of the most significant bit. `JB` is `CF = 1`, `JAE` is
    /// `CF = 0`, `JBE` is `CF = 1 or ZF = 1` and `JA` is `CF = 0 and ZF = 0`.
    ///
    /// ARM64 reports the inverse: `SUBS` sets `C` when the subtraction does
    /// *not* borrow, and its `HI`/`LS` conditions are defined on that same
    /// inverted carry. These four x86 conditions therefore cannot be taken
    /// from an ARM64 condition code without translating the borrow first,
    /// which makes them the ones to pin at the boundaries.
    /// One unsigned condition: the low nibble pair as encoded in the `0x70`
    /// block, and the rule that decides it from CF and ZF.
    type UnsignedCondition = (u8, fn(bool, bool) -> bool);

    const UNSIGNED_CONDITIONS: [UnsignedCondition; 4] = [
        (0x72, |cf, _zf| cf),        // JB, JC, JNAE
        (0x73, |cf, _zf| !cf),       // JAE, JNB, JNC
        (0x76, |cf, zf| cf || zf),   // JBE, JNA
        (0x77, |cf, zf| !cf && !zf), // JA, JNBE
    ];

    /// Build `<op> eax, ebx` (or `rax, rbx`) followed by the short or near form
    /// of `condition`. The not-taken path writes 1 to `ECX` and halts, the
    /// taken path writes 2. A near branch targets offset 140, which a `disp8`
    /// cannot reach, so the two encodings are exercised separately.
    fn unsigned_branch_program(op: [u8; 2], condition: u8, wide: bool, near: bool) -> Vec<u8> {
        let mut code = Vec::new();
        if wide {
            code.push(0x48); // REX.W
        }
        code.extend_from_slice(&op); // cmp/sub eax, ebx
        let jcc = code.len();
        if near {
            // The near form is `0F 8x`, where x is the low nibble of the
            // short form's opcode.
            code.extend_from_slice(&[0x0F, 0x80 | (condition & 0x0F), 0, 0, 0, 0]);
        } else {
            code.extend_from_slice(&[condition, 0]);
        }
        code.extend_from_slice(&[0xB9, 1, 0, 0, 0]); // mov ecx, 1
        code.push(0xF4); // hlt
        let target = if near { 140 } else { code.len() };
        while code.len() < target {
            code.push(0x90); // nop
        }
        code.extend_from_slice(&[0xB9, 2, 0, 0, 0]); // mov ecx, 2
        code.push(0xF4); // hlt
        let next = jcc + if near { 6 } else { 2 };
        let displacement = target as i64 - next as i64;
        if near {
            code[jcc + 2..jcc + 6].copy_from_slice(&(displacement as i32).to_le_bytes());
        } else {
            code[jcc + 1] = displacement as i8 as u8;
        }
        code
    }

    /// Run one branch program and return `(ecx, cf, zf)`.
    fn run_unsigned_branch(code: &[u8], left: u64, right: u64) -> (u64, bool, bool) {
        let (mut engine, mut cpu, mut memory) = fixture(code);
        cpu.set(Register::Rax, left);
        cpu.set(Register::Rbx, right);
        let result = engine.run(&mut cpu, &mut memory, 32);
        assert_eq!(result.exit_reason, ExitReason::Halt);
        // Either the two-instruction taken path or the two-instruction
        // not-taken path runs after the compare and the branch.
        assert_eq!(result.instructions_executed, 4);
        // The compare, the branch and the halting move all run as translated
        // ARM64, not through the shared interpreter.
        assert_eq!(engine.metrics.interpreter_fallbacks, 0);
        (cpu.get(Register::Rcx), cpu.flags.cf, cpu.flags.zf)
    }

    /// The four unsigned conditions, at both ends of the 32-bit and 64-bit
    /// ranges, in the short and the near encoding. Expected flags and
    /// outcomes come from the SDM rules above, not from the lowering.
    #[test]
    fn unsigned_branch_conditions_follow_the_borrow_at_every_boundary() {
        const CMP: [u8; 2] = [0x39, 0xD8];
        let cases: &[(bool, u64, u64)] = &[
            // 32-bit: zero, one, equal operands, both ends of the range, and
            // the pair where the sign bit flips but the unsigned order holds.
            (false, 0, 0),
            (false, 0, 1),
            (false, 1, 0),
            (false, 0xFFFF_FFFF, 0xFFFF_FFFF),
            (false, 0xFFFF_FFFF, 0),
            (false, 0, 0xFFFF_FFFF),
            (false, 0x7FFF_FFFF, 0x8000_0000),
            (false, 0x8000_0000, 0x7FFF_FFFF),
            // The same boundaries at 64 bits, plus a subtraction that clears
            // the sign bit without borrowing.
            (true, 0, 0),
            (true, 0, 1),
            (true, 1, 0),
            (true, u64::MAX, u64::MAX),
            (true, u64::MAX, 0),
            (true, 0, u64::MAX),
            (true, 0x7FFF_FFFF_FFFF_FFFF, 0x8000_0000_0000_0000),
            (true, 0x8000_0000_0000_0000, 0x7FFF_FFFF_FFFF_FFFF),
            (true, 0x8000_0000_0000_0000, 1),
        ];

        for &(wide, left, right) in cases {
            let mask = if wide { u64::MAX } else { u64::from(u32::MAX) };
            let (left, right) = (left & mask, right & mask);
            // SDM: CF is the borrow out of the most significant bit, ZF is a
            // zero result. Both follow from the operands alone.
            let (cf, zf) = (left < right, left == right);
            for &(condition, holds) in &UNSIGNED_CONDITIONS {
                let taken = holds(cf, zf);
                for &near in &[false, true] {
                    let code = unsigned_branch_program(CMP, condition, wide, near);
                    let (ecx, got_cf, got_zf) = run_unsigned_branch(&code, left, right);
                    let case = format!(
                        "{condition:#04x} {:#x} {:#x} {}",
                        left,
                        right,
                        if near { "near" } else { "short" }
                    );
                    assert_eq!(got_cf, cf, "{case}: CF");
                    assert_eq!(got_zf, zf, "{case}: ZF");
                    assert_eq!(ecx, if taken { 2 } else { 1 }, "{case}: branch outcome");
                }
            }
        }
    }

    /// `SUB` is the other producer of the carry these conditions read, and the
    /// one where the ARM64 carry is inverted: `0 - 1` borrows, while
    /// `0x8000_0000_0000_0000 - 1` does not borrow even though it clears the
    /// sign bit.
    #[test]
    fn subtract_borrow_into_and_out_of_the_high_bit_feeds_the_unsigned_branches() {
        const SUB: [u8; 2] = [0x29, 0xD8];
        let cases: &[(bool, u64, u64)] = &[
            (false, 0, 1),
            (false, 0x8000_0000, 1),
            (true, 0, 1),
            (true, 0x8000_0000_0000_0000, 1),
        ];

        for &(wide, left, right) in cases {
            let mask = if wide { u64::MAX } else { u64::from(u32::MAX) };
            let (left, right) = (left & mask, right & mask);
            let (cf, zf) = (left < right, left == right);
            for &(condition, holds) in &UNSIGNED_CONDITIONS {
                let taken = holds(cf, zf);
                for &near in &[false, true] {
                    let code = unsigned_branch_program(SUB, condition, wide, near);
                    let (ecx, got_cf, got_zf) = run_unsigned_branch(&code, left, right);
                    let case = format!(
                        "{condition:#04x} {:#x} {:#x} {}",
                        left,
                        right,
                        if near { "near" } else { "short" }
                    );
                    assert_eq!(got_cf, cf, "{case}: CF");
                    assert_eq!(got_zf, zf, "{case}: ZF");
                    assert_eq!(ecx, if taken { 2 } else { 1 }, "{case}: branch outcome");
                }
            }
        }
    }

    /// The carry these conditions read is produced in one translated block and
    /// consumed in the next. A lowering that left it in the host's condition
    /// flags would pass the single-block cases above and fail here.
    #[test]
    fn unsigned_branch_reads_flags_stored_by_a_previous_block() {
        const CMP: [u8; 2] = [0x39, 0xD8];
        let cases: &[(bool, u64, u64)] = &[
            (false, 0, 0),                    // CF = 0, ZF = 1
            (false, 0, 1),                    // CF = 1, ZF = 0
            (false, 0xFFFF_FFFF, 0),          // CF = 0, ZF = 0
            (true, 0x8000_0000_0000_0000, 1), // CF = 0 although the sign bit clears
        ];

        for &(wide, left, right) in cases {
            let (cf, zf) = (left < right, left == right);
            for &(condition, holds) in &UNSIGNED_CONDITIONS {
                let taken = holds(cf, zf);
                let code = unsigned_branch_program(CMP, condition, wide, false);
                let (mut engine, mut cpu, mut memory) = fixture(&code);
                cpu.set(Register::Rax, left);
                cpu.set(Register::Rbx, right);

                // One instruction per run: the compare is translated as a
                // one-instruction block, so the branch is compiled separately
                // and can only read the flags the first block stored.
                let first = engine.run(&mut cpu, &mut memory, 1);
                assert_eq!(first.exit_reason, ExitReason::StepLimitExceeded);
                assert_eq!(cpu.rip, ENTRY + if wide { 3 } else { 2 });
                assert_eq!((cpu.flags.cf, cpu.flags.zf), (cf, zf));

                let second = engine.run(&mut cpu, &mut memory, 8);
                assert_eq!(second.exit_reason, ExitReason::Halt);
                assert_eq!(second.instructions_executed, 3);
                assert_eq!(cpu.get(Register::Rcx), if taken { 2 } else { 1 });
                assert_eq!(engine.metrics.interpreter_fallbacks, 0);
            }
        }
    }

    // Direct block linking. Every program below is written for these tests;
    // each runs on the interpreter and on fresh engines with and without links.

    const LINK_DATA: u64 = 0x8000;
    const LINK_DATA_LEN: usize = 0x40;
    const LINK_STACK_TOP: u64 = 0x3_0000;

    /// `code` at ENTRY, a small data region and a stack, all outside the code.
    fn link_memory(code: &[u8], permissions: MemoryPermissions) -> GuestMemory {
        let mut memory = GuestMemory::new();
        memory
            .map_region_with_data(ENTRY, code.len(), permissions, code)
            .unwrap();
        let data: Vec<u8> = (0..LINK_DATA_LEN as u8).collect();
        memory
            .map_region_with_data(
                LINK_DATA,
                LINK_DATA_LEN,
                MemoryPermissions::READ_WRITE,
                &data,
            )
            .unwrap();
        memory
            .map_region(
                LINK_STACK_TOP - 0x1000,
                0x1000,
                MemoryPermissions::READ_WRITE,
            )
            .unwrap();
        memory
    }

    /// One engine's run: its result, the data and stack bytes, and the link
    /// counters (all zero for the interpreter).
    #[derive(Debug, PartialEq)]
    struct Outcome {
        exit_reason: ExitReason,
        instructions_executed: usize,
        final_state: CpuState,
        data: Vec<u8>,
        stack: Vec<u8>,
    }

    fn outcome(result: ExecutionResult, memory: &GuestMemory) -> Outcome {
        Outcome {
            exit_reason: result.exit_reason,
            instructions_executed: result.instructions_executed,
            final_state: result.final_state,
            data: region_bytes(memory, LINK_DATA, LINK_DATA_LEN),
            stack: region_bytes(memory, LINK_STACK_TOP - 0x1000, 0x1000),
        }
    }

    fn link_cpu() -> CpuState {
        CpuState::new(ENTRY, LINK_STACK_TOP)
    }

    fn interpreted(code: &[u8], permissions: MemoryPermissions, budget: usize) -> Outcome {
        let mut memory = link_memory(code, permissions);
        let result = crate::cpu::Interpreter::new(link_cpu(), &mut memory, budget).run();
        outcome(result, &memory)
    }

    fn interpreted_with_cpu(
        cpu: CpuState,
        code: &[u8],
        permissions: MemoryPermissions,
        budget: usize,
    ) -> Outcome {
        let mut memory = link_memory(code, permissions);
        let result = crate::cpu::Interpreter::new(cpu, &mut memory, budget).run();
        outcome(result, &memory)
    }

    fn translated(
        code: &[u8],
        permissions: MemoryPermissions,
        budget: usize,
        linking: bool,
    ) -> (Outcome, DbtEngine) {
        translated_with_cpu(link_cpu(), code, permissions, budget, linking)
    }

    fn translated_with_cpu(
        cpu: CpuState,
        code: &[u8],
        permissions: MemoryPermissions,
        budget: usize,
        linking: bool,
    ) -> (Outcome, DbtEngine) {
        let mut memory = link_memory(code, permissions);
        let mut engine = DbtEngine::new(256 * 1024).unwrap();
        engine.set_block_linking(linking);
        let mut cpu = cpu;
        let result = engine.run(&mut cpu, &mut memory, budget);
        (outcome(result, &memory), engine)
    }

    /// Run `code` three ways, check that they agree, and return the linked
    /// engine.
    fn agree_three_ways(code: &[u8], permissions: MemoryPermissions, budget: usize) -> DbtEngine {
        let expected = interpreted(code, permissions, budget);
        let (unlinked, unlinked_engine) = translated(code, permissions, budget, false);
        let (linked, linked_engine) = translated(code, permissions, budget, true);
        assert_eq!(unlinked, expected, "unlinked DBT, budget {budget}");
        assert_eq!(linked, expected, "linked DBT, budget {budget}");
        assert_eq!(unlinked_engine.link_metrics.links_followed, 0);
        assert_eq!(unlinked_engine.link_metrics.links_installed, 0);
        linked_engine
    }

    #[test]
    fn gpr_cache_eliminates_cross_destination_loads_and_stores() {
        // A,B,A,B,A,B is a two-destination run. Each register needs exactly
        // its initial load and a final spill, not three stores per register.
        let code = [0x48, 0x83, 0xC0, 1, 0x48, 0x83, 0xC3, 2].repeat(3);
        let memory = link_memory(&code, MemoryPermissions::READ_EXECUTE);
        let block = decode_block(&memory, ENTRY, 6).unwrap();
        let plan = plan_gpr_run(&block.insns, 0).expect("pair plan");
        assert_eq!(plan.end, 6);
        let mut asm = Arm64Assembler::new();
        emit_translation_words(
            &mut asm,
            &mut Vec::new(),
            &block.insns,
            block.next_rip,
            6,
            None,
        );
        let words = asm.instructions();
        let mut expected = Arm64Assembler::new();
        for (reg, host) in [(Register::Rax, X15), (Register::Rbx, X16)] {
            let offset = reg_offset(reg as u8);
            expected.clear();
            expected.ldr_uoff_64(X9, X19, offset);
            expected.str_uoff_64(host, X19, offset);
            let [load, store] = expected.instructions() else {
                unreachable!()
            };
            assert_eq!(words.iter().filter(|word| *word == load).count(), 1);
            assert_eq!(words.iter().filter(|word| *word == store).count(), 1);
        }
        // A single-register run must retain the original X11 forwarding path.
        let code = [0x48, 0x83, 0xC0, 1].repeat(3);
        let memory = link_memory(&code, MemoryPermissions::READ_EXECUTE);
        let block = decode_block(&memory, ENTRY, 3).unwrap();
        assert!(plan_gpr_run(&block.insns, 0).is_none());
    }

    #[test]
    fn gpr_cache_preserves_aliases_zero_extension_and_carry_at_every_budget() {
        // add eax,ebx; adc rbx,rax; add rax,rbx; xor rbx,rbx;
        // adc eax,eax; sub rbx,rax; sbb rax,rbx; hlt.
        let code = [
            0x01, 0xD8, 0x48, 0x11, 0xC3, 0x48, 0x01, 0xD8, 0x48, 0x31, 0xDB, 0x11, 0xC0, 0x48,
            0x29, 0xC3, 0x48, 0x19, 0xD8, 0xF4,
        ];
        let permissions = MemoryPermissions::READ_EXECUTE;
        let mut cpu = link_cpu();
        cpu.set(Register::Rax, 0x1234_5678_FFFF_FFFF);
        cpu.set(Register::Rbx, 1);
        let states = [
            (0, 1),
            (0, 2),
            (2, 2),
            (2, 0),
            (4, 0),
            (4, u64::MAX - 3),
            (7, u64::MAX - 3),
        ];
        for budget in 1..=8 {
            let expected = interpreted_with_cpu(cpu.clone(), &code, permissions, budget);
            let (rax, rbx) = states[budget.min(7) - 1];
            for linking in [false, true] {
                let (actual, _) =
                    translated_with_cpu(cpu.clone(), &code, permissions, budget, linking);
                assert_eq!(actual, expected, "budget {budget}, linking {linking}");
                assert_eq!(actual.final_state.get(Register::Rax), rax);
                assert_eq!(actual.final_state.get(Register::Rbx), rbx);
            }
        }
    }

    #[test]
    fn gpr_cache_spills_before_shared_semantics_and_partial_writes() {
        // add rax,1; add rbx,1; add rax,rbx; add rcx,rax;
        // add rbx,rcx; add rcx,rbx; xchg rax,rbx; mov ch,0x12; hlt.
        let code = [
            0x48, 0x83, 0xC0, 1, 0x48, 0x83, 0xC3, 1, 0x48, 0x01, 0xD8, 0x48, 0x01, 0xC1, 0x48,
            0x01, 0xCB, 0x48, 0x01, 0xD9, 0x48, 0x93, 0xB5, 0x12, 0xF4,
        ];
        let permissions = MemoryPermissions::READ_EXECUTE;
        for budget in 1..=9 {
            agree_three_ways(&code, permissions, budget);
        }
        let (actual, _) = translated(&code, permissions, 20, true);
        assert_eq!(actual.final_state.get(Register::Rax), 3);
        assert_eq!(actual.final_state.get(Register::Rbx), 2);
        assert_eq!(actual.final_state.get(Register::Rcx), 0x1205);
    }

    #[test]
    fn gpr_cache_spills_before_checked_memory_fault_and_indirect_jump() {
        // add rax,1; add rbx,2; add rax,rbx; mov rcx,[rax]; hlt.
        let fault = [
            0x48, 0x83, 0xC0, 1, 0x48, 0x83, 0xC3, 2, 0x48, 0x01, 0xD8, 0x48, 0x8B, 0x08, 0xF4,
        ];
        let permissions = MemoryPermissions::READ_EXECUTE;
        agree_three_ways(&fault, permissions, 20);
        let (actual, _) = translated(&fault, permissions, 20, true);
        assert_eq!(
            actual.exit_reason,
            ExitReason::MemoryFault(MemoryError::UnmappedAddress(3))
        );
        assert_eq!(actual.instructions_executed, 3);
        assert_eq!(actual.final_state.rip, ENTRY + 11);
        assert_eq!(actual.final_state.get(Register::Rax), 3);
        assert_eq!(actual.final_state.get(Register::Rbx), 2);

        let jump = [
            0x48, 0x83, 0xC0, 1, 0x48, 0x83, 0xC3, 2, 0x48, 0x01, 0xD8, 0xFF, 0xE0, 0xF4,
        ];
        let mut cpu = link_cpu();
        cpu.set(Register::Rax, ENTRY + 10);
        for budget in 1..=5 {
            let expected = interpreted_with_cpu(cpu.clone(), &jump, permissions, budget);
            let (actual, _) = translated_with_cpu(cpu.clone(), &jump, permissions, budget, true);
            assert_eq!(actual, expected);
        }
        let (actual, _) = translated_with_cpu(cpu, &jump, permissions, 20, true);
        assert_eq!(actual.exit_reason, ExitReason::Halt);
        assert_eq!(actual.final_state.get(Register::Rax), ENTRY + 13);
    }

    #[test]
    fn gpr_cache_loads_a_repeated_read_only_source_once_without_spilling_it() {
        // add rax,rbx three times: the existing destination chain and the
        // read-only source can both remain resident.
        let code = [0x48, 0x01, 0xd8].repeat(3);
        let rx = MemoryPermissions::READ_EXECUTE;
        let memory = link_memory(&code, rx);
        let block = decode_block(&memory, ENTRY, 3).unwrap();
        let run = plan_gpr_run(&block.insns, 0).expect("repeated source");
        assert_eq!(run.hosts[Register::Rax as usize], Some(X15));
        assert_eq!(run.hosts[Register::Rbx as usize], Some(X16));
        assert_eq!(run.read_only, 1 << Register::Rbx as u8);
        let mut asm = Arm64Assembler::new();
        emit_translation_words(
            &mut asm,
            &mut Vec::new(),
            &block.insns,
            block.next_rip,
            3,
            None,
        );
        let words = asm.instructions();
        let mut expected = Arm64Assembler::new();
        expected.ldr_uoff_64(X16, X19, reg_offset(Register::Rbx as u8));
        expected.str_uoff_64(X16, X19, reg_offset(Register::Rbx as u8));
        let [load, store] = expected.instructions() else {
            unreachable!()
        };
        assert_eq!(words.iter().filter(|word| *word == load).count(), 1);
        assert_eq!(words.iter().filter(|word| *word == store).count(), 0);
        let mut code = code;
        code.push(0xf4);
        let mut cpu = link_cpu();
        cpu.set(Register::Rax, 2);
        cpu.set(Register::Rbx, 5);
        for budget in 1..=4 {
            let expected = interpreted_with_cpu(cpu.clone(), &code, rx, budget);
            let (actual, _) = translated_with_cpu(cpu.clone(), &code, rx, budget, true);
            assert_eq!(actual, expected);
            assert_eq!(
                actual.final_state.get(Register::Rax),
                2 + 5 * budget.min(3) as u64
            );
            assert_eq!(actual.final_state.get(Register::Rbx), 5);
        }
    }

    #[test]
    fn gpr_cache_handles_all_guest_registers_under_host_slot_pressure() {
        // Each guest register is a destination once and a source once. With
        // 16 hot guests and 12 host slots, four writes must still use normal
        // CpuState stores. Each instruction is ADD r64, r64 (01 /r).
        let mut code = Vec::new();
        for destination in 0..16u8 {
            let source = (destination + 1) % 16;
            let rex = 0x48 | (u8::from(source >= 8) << 2) | u8::from(destination >= 8);
            code.extend_from_slice(&[rex, 0x01, 0xc0 | ((source & 7) << 3) | (destination & 7)]);
        }
        code.push(0xf4);
        let rx = MemoryPermissions::READ_EXECUTE;
        let memory = link_memory(&code, rx);
        let block = decode_block(&memory, ENTRY, MAX_BLOCK_INSTRUCTIONS).unwrap();
        let run = plan_gpr_run(&block.insns, 0).expect("pressure run");
        assert_eq!(run.end, MAX_BLOCK_INSTRUCTIONS);
        assert_eq!(run.hosts[..12], GPR_CACHE_HOSTS.map(Some));
        assert_eq!(run.hosts[12..], [None; 4]);
        let mut asm = Arm64Assembler::new();
        emit_translation_words(
            &mut asm,
            &mut Vec::new(),
            &block.insns,
            block.next_rip,
            MAX_BLOCK_INSTRUCTIONS,
            None,
        );
        let words = asm.instructions();
        let mut expected = Arm64Assembler::new();
        for guest in 0..16u8 {
            expected.clear();
            expected.str_uoff_64(
                run.hosts[usize::from(guest)].unwrap_or(X11),
                X19,
                reg_offset(guest),
            );
            assert_eq!(
                words
                    .iter()
                    .filter(|word| *word == &expected.instructions()[0])
                    .count(),
                1,
                "guest {guest}"
            );
        }
        let mut cpu = link_cpu();
        for (guest, value) in cpu.gpr.iter_mut().enumerate() {
            *value = guest as u64 + 1;
        }
        for budget in 1..=17 {
            let expected = interpreted_with_cpu(cpu.clone(), &code, rx, budget);
            for linking in [false, true] {
                let (actual, _) = translated_with_cpu(cpu.clone(), &code, rx, budget, linking);
                assert_eq!(actual, expected, "budget {budget}, linking {linking}");
                for (guest, actual_value) in actual.final_state.gpr.iter().enumerate() {
                    let value = if guest >= budget {
                        guest as u64 + 1
                    } else if guest == 15 {
                        19
                    } else {
                        2 * guest as u64 + 3
                    };
                    assert_eq!(*actual_value, value, "guest {guest}, budget {budget}");
                }
            }
        }
    }

    #[test]
    fn gpr_cache_spills_at_block_quota_and_budget_boundary() {
        let permissions = MemoryPermissions::READ_EXECUTE;
        let mut code = [0x48, 0x83, 0xC0, 1, 0x48, 0x83, 0xC3, 2].repeat(40);
        code.push(0xF4);
        for budget in [15, 16, 17, 31, 32, 33, 79, 80, 81, 1000] {
            agree_three_ways(&code, permissions, budget);
            let (actual, _) = translated(&code, permissions, budget, true);
            let retired = budget.min(80) as u64;
            assert_eq!(actual.final_state.get(Register::Rax), retired.div_ceil(2));
            assert_eq!(actual.final_state.get(Register::Rbx), 2 * (retired / 2));
        }
    }

    #[test]
    fn register_chain_removes_intermediate_loads_and_stores() {
        // add rax, rbx; xor rax, rax; add rax, 1
        let code = [0x48, 0x01, 0xd8, 0x48, 0x31, 0xc0, 0x48, 0x83, 0xc0, 1];
        let memory = link_memory(&code, MemoryPermissions::READ_EXECUTE);
        let block = decode_block(&memory, ENTRY, 3).unwrap();
        let mut asm = Arm64Assembler::new();
        emit_translation_words(
            &mut asm,
            &mut Vec::new(),
            &block.insns,
            block.next_rip,
            3,
            None,
        );
        let mut expected = Arm64Assembler::new();
        let offset = reg_offset(Register::Rax as u8);
        expected.ldr_uoff_64(X9, X19, offset);
        expected.ldr_uoff_64(X10, X19, offset);
        expected.str_uoff_64(X11, X19, offset);
        let [load_left, load_right, store] = expected.instructions() else {
            unreachable!()
        };
        let words = asm.instructions();
        assert_eq!(words.iter().filter(|word| *word == load_left).count(), 1);
        assert_eq!(words.iter().filter(|word| *word == load_right).count(), 0);
        assert_eq!(words.iter().filter(|word| *word == store).count(), 1);
    }

    #[test]
    fn register_chain_spills_at_every_architectural_boundary() {
        let rx = MemoryPermissions::READ_EXECUTE;
        let mut cpu = link_cpu();
        cpu.set(Register::Rax, 0x1234_5678_ffff_ffff);
        cpu.set(Register::Rbx, 1);
        // add eax, ebx; adc rax, rax; inc rax; sub rax, 1;
        // mov ah, 0x12; add rax, 1; add rax, rax; xchg rax, rbx;
        // add rax, 1; add rax, 2; hlt
        let code = [
            0x01, 0xd8, 0x48, 0x13, 0xc0, 0x48, 0xff, 0xc0, 0x48, 0x83, 0xe8, 1, 0xb4, 0x12, 0x48,
            0x83, 0xc0, 1, 0x48, 0x01, 0xc0, 0x48, 0x93, 0x48, 0x83, 0xc0, 1, 0x48, 0x83, 0xc0, 2,
            0xf4,
        ];
        for budget in 1..=11 {
            let expected = interpreted_with_cpu(cpu.clone(), &code, rx, budget);
            for linking in [false, true] {
                let (actual, _) = translated_with_cpu(cpu.clone(), &code, rx, budget, linking);
                assert_eq!(actual, expected, "budget {budget}, linking {linking}");
            }
        }
        let (actual, _) = translated_with_cpu(cpu, &code, rx, 11, true);
        assert_eq!(actual.final_state.get(Register::Rax), 4);
        assert_eq!(actual.final_state.get(Register::Rbx), 0x2404);
    }

    #[test]
    fn register_chain_materializes_before_memory_fault_and_indirect_jump() {
        let rx = MemoryPermissions::READ_EXECUTE;
        // add rax, 1; add rax, 2; mov rbx, [rax]; hlt
        let fault = [
            0x48, 0x83, 0xc0, 1, 0x48, 0x83, 0xc0, 2, 0x48, 0x8b, 0x18, 0xf4,
        ];
        agree_three_ways(&fault, rx, 4);
        let (actual, _) = translated(&fault, rx, 4, true);
        assert!(matches!(actual.exit_reason, ExitReason::MemoryFault(_)));
        assert_eq!(actual.instructions_executed, 2);
        assert_eq!(actual.final_state.get(Register::Rax), 3);
        assert_eq!(actual.final_state.rip, ENTRY + 8);

        // add rax, 1; add rax, 2; jmp rax; hlt
        let jump = [0x48, 0x83, 0xc0, 1, 0x48, 0x83, 0xc0, 2, 0xff, 0xe0, 0xf4];
        let mut cpu = link_cpu();
        cpu.set(Register::Rax, ENTRY + 7);
        for budget in 1..=4 {
            let expected = interpreted_with_cpu(cpu.clone(), &jump, rx, budget);
            let (actual, _) = translated_with_cpu(cpu.clone(), &jump, rx, budget, true);
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn register_chain_spills_at_full_block_quota() {
        let rx = MemoryPermissions::READ_EXECUTE;
        // Forty consecutive increments cross two full translation quotas.
        let mut code = [0x48, 0xff, 0xc0].repeat(40);
        code.push(0xf4);
        for budget in [15, 16, 17, 31, 32, 33, 40, 41] {
            agree_three_ways(&code, rx, budget);
        }
        let (actual, _) = translated(&code, rx, 41, true);
        assert_eq!(actual.final_state.get(Register::Rax), 40);
    }

    // Legacy XMM encodings cross-checked with LLVM's x86 assembler.
    const PADDB_9_10: [u8; 5] = [0x66, 0x45, 0x0f, 0xfc, 0xca];
    const PADDB_9_9: [u8; 5] = [0x66, 0x45, 0x0f, 0xfc, 0xc9];
    const PANDN_9_11: [u8; 5] = [0x66, 0x45, 0x0f, 0xdf, 0xcb];
    const PSUBB_9_10: [u8; 5] = [0x66, 0x45, 0x0f, 0xf8, 0xca];

    #[test]
    fn xmm_chain_removes_intermediate_vector_loads_and_stores() {
        // paddb xmm9,xmm10; paddb xmm9,xmm9; pandn xmm9,xmm11;
        // psubb xmm9,xmm10. Four writes should require just one spill.
        let code = [PADDB_9_10, PADDB_9_9, PANDN_9_11, PSUBB_9_10].concat();
        let memory = link_memory(&code, MemoryPermissions::READ_EXECUTE);
        let block = decode_block(&memory, ENTRY, 4).unwrap();
        let mut asm = Arm64Assembler::new();
        emit_translation_words(
            &mut asm,
            &mut Vec::new(),
            &block.insns,
            block.next_rip,
            4,
            None,
        );
        let mut expected = Arm64Assembler::new();
        let words = asm.instructions();
        for guest in [9, 10, 11] {
            let host = xmm_cache_host(guest);
            expected.clear();
            expected.ldr_q_uoff(host, X19, xmm_offset(guest));
            expected.str_q_uoff(host, X19, xmm_offset(guest));
            let [load, store] = expected.instructions() else {
                unreachable!()
            };
            assert_eq!(words.iter().filter(|word| *word == load).count(), 1);
            assert_eq!(
                words.iter().filter(|word| *word == store).count(),
                usize::from(guest == 9)
            );
        }
        // Three initial operand loads, four NEON operations, and one dirty
        // Q spill: eight words, improving the old nine-word forwarding body.
        let mut empty = Arm64Assembler::new();
        emit_translation_words(&mut empty, &mut Vec::new(), &[], block.next_rip, 4, None);
        assert_eq!(words.len() - empty.instructions().len(), 8);
    }

    #[test]
    fn xmm_cache_handles_all_lower_halves_and_preserves_upper_ymm_state() {
        // PADDB xmm[i],xmm[(i+1)%16], one complete block. The final operand
        // aliases the already-updated XMM0; all sixteen host mappings are used.
        let mut code = Vec::new();
        for destination in 0..16u8 {
            let source = (destination + 1) % 16;
            code.push(0x66);
            if destination >= 8 || source >= 8 {
                code.push(0x40 | (u8::from(destination >= 8) << 2) | u8::from(source >= 8));
            }
            code.extend_from_slice(&[0x0f, 0xfc, 0xc0 | ((destination & 7) << 3) | (source & 7)]);
        }
        code.push(0xf4);
        let rx = MemoryPermissions::READ_EXECUTE;
        let memory = link_memory(&code, rx);
        let block = decode_block(&memory, ENTRY, MAX_BLOCK_INSTRUCTIONS).unwrap();
        assert_eq!(
            plan_xmm_run(&block.insns, 0).unwrap().end,
            MAX_BLOCK_INSTRUCTIONS
        );
        let mut asm = Arm64Assembler::new();
        emit_translation_words(
            &mut asm,
            &mut Vec::new(),
            &block.insns,
            block.next_rip,
            MAX_BLOCK_INSTRUCTIONS,
            None,
        );
        let words = asm.instructions();
        let mut expected = Arm64Assembler::new();
        for guest in 0..16u8 {
            let host = 16 + guest;
            expected.clear();
            expected.ldr_q_uoff(host, X19, xmm_offset(guest));
            expected.str_q_uoff(host, X19, xmm_offset(guest));
            let [load, store] = expected.instructions() else {
                unreachable!()
            };
            assert_eq!(
                words.iter().filter(|word| *word == load).count(),
                1,
                "guest {guest}"
            );
            assert_eq!(
                words.iter().filter(|word| *word == store).count(),
                1,
                "guest {guest}"
            );
        }
        let mut cpu = link_cpu();
        for guest in 0..16 {
            cpu.xmm[guest] = u128::from_le_bytes([guest as u8 + 1; 16]);
            cpu.ymm_high[guest] = u128::from_le_bytes([0x80 + guest as u8; 16]);
        }
        cpu.flags.cf = true;
        cpu.flags.of = true;
        for budget in 1..=17 {
            let expected = interpreted_with_cpu(cpu.clone(), &code, rx, budget);
            for linking in [false, true] {
                let (actual, _) = translated_with_cpu(cpu.clone(), &code, rx, budget, linking);
                assert_eq!(actual, expected, "budget {budget}, linking {linking}");
                assert_eq!(actual.final_state.ymm_high, cpu.ymm_high);
                assert_eq!(actual.final_state.flags, cpu.flags);
                for (guest, actual_value) in actual.final_state.xmm.iter().enumerate() {
                    let byte = if guest >= budget {
                        guest as u8 + 1
                    } else if guest == 15 {
                        19
                    } else {
                        2 * guest as u8 + 3
                    };
                    assert_eq!(*actual_value, u128::from_le_bytes([byte; 16]));
                }
            }
        }
    }

    #[test]
    fn xmm_cache_reuses_dirty_and_read_only_operands_before_a_fault_boundary() {
        // Noncommutative PANDN and PSUBB use the just-updated other guest
        // destination. XMM12 is a repeated read-only source.
        let code = [
            PADDB_9_10,
            [0x66, 0x45, 0x0f, 0xdf, 0xd1], // pandn xmm10,xmm9
            PSUBB_9_10,
            [0x66, 0x45, 0x0f, 0xfc, 0xd9], // paddb xmm11,xmm9
            [0x66, 0x45, 0x0f, 0xfc, 0xcc], // paddb xmm9,xmm12
            [0x66, 0x45, 0x0f, 0xf8, 0xd4], // psubb xmm10,xmm12
        ]
        .concat();
        let rx = MemoryPermissions::READ_EXECUTE;
        let memory = link_memory(&code, rx);
        let block = decode_block(&memory, ENTRY, 6).unwrap();
        let mut asm = Arm64Assembler::new();
        emit_translation_words(
            &mut asm,
            &mut Vec::new(),
            &block.insns,
            block.next_rip,
            6,
            None,
        );
        let words = asm.instructions();
        let mut expected = Arm64Assembler::new();
        expected.ldr_q_uoff(28, X19, xmm_offset(12));
        expected.str_q_uoff(28, X19, xmm_offset(12));
        let [load, store] = expected.instructions() else {
            unreachable!()
        };
        assert_eq!(words.iter().filter(|word| *word == load).count(), 1);
        assert_eq!(words.iter().filter(|word| *word == store).count(), 0);
        let mut code = code;
        code.extend_from_slice(&[0x66, 0x44, 0x0f, 0xfc, 0x08, 0xf4]); // paddb xmm9,[rax]; hlt
        let mut cpu = link_cpu();
        cpu.xmm[9] = u128::from_le_bytes([3; 16]);
        cpu.xmm[10] = u128::from_le_bytes([5; 16]);
        cpu.xmm[11] = u128::from_le_bytes([7; 16]);
        cpu.xmm[12] = u128::from_le_bytes([2; 16]);
        cpu.ymm_high[9] = 0x1111;
        cpu.ymm_high[10] = 0x2222;
        cpu.ymm_high[11] = 0x3333;
        cpu.set(Register::Rax, 0x9000);
        for budget in 1..=8 {
            let expected = interpreted_with_cpu(cpu.clone(), &code, rx, budget);
            let (actual, _) = translated_with_cpu(cpu.clone(), &code, rx, budget, true);
            assert_eq!(actual, expected);
            assert_eq!(actual.final_state.ymm_high, cpu.ymm_high);
            if budget >= 6 {
                assert_eq!(actual.final_state.xmm[9], u128::from_le_bytes([2; 16]));
                assert_eq!(actual.final_state.xmm[10], u128::from_le_bytes([6; 16]));
                assert_eq!(actual.final_state.xmm[11], u128::from_le_bytes([7; 16]));
                assert_eq!(actual.final_state.xmm[12], u128::from_le_bytes([2; 16]));
            }
            if budget >= 7 {
                assert_eq!(
                    actual.exit_reason,
                    ExitReason::MemoryFault(MemoryError::UnmappedAddress(0x9000))
                );
                assert_eq!(actual.instructions_executed, 6);
                assert_eq!(actual.final_state.rip, ENTRY + 30);
            }
        }
    }

    #[test]
    fn xmm_chain_preserves_aliases_partial_writes_and_helper_boundaries() {
        let rx = MemoryPermissions::READ_EXECUTE;
        let mut cpu = link_cpu();
        let a: [u8; 16] = [0, 1, 127, 128, 254, 255, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        cpu.xmm[9] = u128::from_le_bytes(a);
        cpu.xmm[10] = u128::from_le_bytes([1; 16]);
        cpu.xmm[11] = u128::MAX;
        cpu.xmm[12] = u128::from_le_bytes(std::array::from_fn(|i| 15 - i as u8));
        cpu.ymm_high[9] = 0xfeedface;
        cpu.ymm_high[13] = 0xdeadbeef;
        // Apply four exact lane operations, a PSHUFB shared-semantics helper,
        // scalar MOVSS, another chain, then a copy to a different destination.
        let mut code = [PADDB_9_10, PADDB_9_9, PANDN_9_11, PSUBB_9_10].concat();
        code.extend_from_slice(&[0x66, 0x45, 0x0f, 0x38, 0x00, 0xcc]); // pshufb xmm9,xmm12
        code.extend_from_slice(&[0xf3, 0x45, 0x0f, 0x10, 0xca]); // movss xmm9,xmm10
        code.extend_from_slice(&PADDB_9_10);
        code.extend_from_slice(&PADDB_9_9);
        code.extend_from_slice(&[0x66, 0x45, 0x0f, 0x6f, 0xe9]); // movdqa xmm13,xmm9
        code.push(0xf4);

        // Independent per-byte integer expectations: ADD wraps, ANDN
        // complements the old destination, SUB wraps, SHUFB reverses lanes.
        let after_chain = a.map(|byte| !byte.wrapping_add(1).wrapping_mul(2));
        let after_chain = after_chain.map(|byte| byte.wrapping_sub(1));
        let mut after_shuffle = after_chain;
        after_shuffle.reverse();
        let mut after_partial = after_shuffle;
        after_partial[..4].fill(1);
        let final_bytes = after_partial.map(|byte| byte.wrapping_add(1).wrapping_mul(2));
        for budget in 1..=10 {
            let expected = interpreted_with_cpu(cpu.clone(), &code, rx, budget);
            for linking in [false, true] {
                let (actual, engine) = translated_with_cpu(cpu.clone(), &code, rx, budget, linking);
                assert_eq!(actual, expected, "budget {budget}, linking {linking}");
                assert_eq!(actual.final_state.ymm_high, cpu.ymm_high);
                assert_eq!(actual.final_state.flags, cpu.flags);
                match budget {
                    4 => assert_eq!(actual.final_state.xmm[9], u128::from_le_bytes(after_chain)),
                    5 => assert_eq!(
                        actual.final_state.xmm[9],
                        u128::from_le_bytes(after_shuffle)
                    ),
                    6 => assert_eq!(
                        actual.final_state.xmm[9],
                        u128::from_le_bytes(after_partial)
                    ),
                    8..=10 => {
                        assert_eq!(actual.final_state.xmm[9], u128::from_le_bytes(final_bytes))
                    }
                    _ => {}
                }
                if budget >= 9 {
                    assert_eq!(actual.final_state.xmm[13], u128::from_le_bytes(final_bytes));
                }
                assert_eq!(
                    engine.metrics.interpreter_fallbacks,
                    usize::from(budget >= 5)
                );
            }
        }
    }

    #[test]
    fn xmm_chain_materializes_before_memory_fault_and_vex() {
        let rx = MemoryPermissions::READ_EXECUTE;
        let mut cpu = link_cpu();
        cpu.xmm[9] = u128::from_le_bytes([3; 16]);
        cpu.xmm[10] = u128::from_le_bytes([5; 16]);
        cpu.ymm_high[9] = 0x0123_4567_89ab_cdef;
        cpu.set(Register::Rax, 0x9000);
        let mut code = [PADDB_9_10, PADDB_9_9].concat();
        code.extend_from_slice(&[0x66, 0x44, 0x0f, 0xfc, 0x08]); // paddb xmm9,[rax]
        code.push(0xf4);
        let expected = interpreted_with_cpu(cpu.clone(), &code, rx, 4);
        let (actual, _) = translated_with_cpu(cpu.clone(), &code, rx, 4, true);
        assert_eq!(actual, expected);
        assert_eq!(
            actual.exit_reason,
            ExitReason::MemoryFault(MemoryError::UnmappedAddress(0x9000))
        );
        assert_eq!(actual.instructions_executed, 2);
        assert_eq!(actual.final_state.rip, ENTRY + 10);
        assert_eq!(actual.final_state.xmm[9], u128::from_le_bytes([16; 16]));
        assert_eq!(actual.final_state.ymm_high[9], cpu.ymm_high[9]);

        let mut code = [PADDB_9_10, PADDB_9_9].concat();
        code.extend_from_slice(&[0xc4, 0x41, 0x31, 0xfc, 0xca]); // vpaddb xmm9,xmm9,xmm10
        code.push(0xf4);
        let expected = interpreted_with_cpu(cpu.clone(), &code, rx, 4);
        let (actual, _) = translated_with_cpu(cpu, &code, rx, 4, true);
        assert_eq!(actual, expected);
        assert_eq!(actual.final_state.xmm[9], u128::from_le_bytes([21; 16]));
        assert_eq!(actual.final_state.ymm_high[9], 0);
    }

    #[test]
    fn xmm_chain_spills_at_full_block_quota() {
        let rx = MemoryPermissions::READ_EXECUTE;
        let mut cpu = link_cpu();
        cpu.xmm[9] = u128::from_le_bytes([250; 16]);
        cpu.xmm[10] = u128::from_le_bytes([1; 16]);
        cpu.ymm_high[9] = u128::MAX;
        let mut code = PADDB_9_10.repeat(40);
        code.push(0xf4);
        for budget in [15, 16, 17, 31, 32, 33, 40, 41] {
            let expected = interpreted_with_cpu(cpu.clone(), &code, rx, budget);
            for linking in [false, true] {
                let (actual, _) = translated_with_cpu(cpu.clone(), &code, rx, budget, linking);
                assert_eq!(actual, expected);
                let expected_byte = 250_u8.wrapping_add(budget.min(40) as u8);
                assert_eq!(
                    actual.final_state.xmm[9],
                    u128::from_le_bytes([expected_byte; 16])
                );
                assert_eq!(actual.final_state.ymm_high[9], u128::MAX);
            }
        }
    }

    /// Intel SDM Vol. 1 Appendix B's condition predicates, independently
    /// evaluated from the interpreter's materialized EFLAGS.
    fn guest_branch_taken(flags: &RFlags, code: u8) -> bool {
        match code {
            0 => flags.of,
            1 => !flags.of,
            2 => flags.cf,
            3 => !flags.cf,
            4 => flags.zf,
            5 => !flags.zf,
            6 => flags.cf || flags.zf,
            7 => !flags.cf && !flags.zf,
            8 => flags.sf,
            9 => !flags.sf,
            10 => flags.pf,
            11 => !flags.pf,
            12 => flags.sf != flags.of,
            13 => flags.sf == flags.of,
            14 => flags.zf || flags.sf != flags.of,
            15 => !flags.zf && flags.sf == flags.of,
            _ => unreachable!(),
        }
    }

    #[test]
    fn native_condition_forwarding_agrees_for_all_branches_and_widths() {
        let rx = MemoryPermissions::READ_EXECUTE;
        // Register arithmetic and logic encodings. The ModRM byte selects
        // RAX/EAX and RBX/EBX (or RAX/EAX in the aliasing cases).
        for (opcode, name) in [
            (0x01, "add"),
            (0x11, "adc"),
            (0x29, "sub"),
            (0x19, "sbb"),
            (0x39, "cmp"),
            (0x21, "and"),
            (0x09, "or"),
            (0x31, "xor"),
            (0x85, "test"),
            (0xff, "inc"),
            (0xff, "dec"),
        ] {
            for width in [32, 64] {
                let sign = 1_u64 << (width - 1);
                let mask = sign | (sign - 1);
                for (left, right, carry, alias) in [
                    (0, 0, false, false),
                    (0, 1, true, false),
                    (1, 0, false, false),
                    (sign - 1, 1, false, false),
                    (sign, 1, true, false),
                    (mask, 1, false, false),
                    (mask, mask, true, true),
                    (sign, sign, false, true),
                    (0x80, 0x1, true, false),
                ] {
                    let mut initial = link_cpu();
                    initial.set(Register::Rax, left);
                    initial.set(Register::Rbx, right);
                    initial.flags.cf = carry;
                    initial.flags.af = true;
                    for cc in 0..16_u8 {
                        let mut code = Vec::new();
                        if width == 64 {
                            code.push(0x48);
                        }
                        code.push(opcode);
                        code.push(match name {
                            "inc" => 0xc0,
                            "dec" => 0xc8,
                            _ if alias => 0xc0,
                            _ => 0xd8,
                        });
                        let producer_len = code.len() as u64;
                        // Jcc +6; mov ecx,1; hlt; mov ecx,2; hlt.
                        code.extend_from_slice(&[
                            0x70 + cc,
                            6,
                            0xb9,
                            1,
                            0,
                            0,
                            0,
                            0xf4,
                            0xb9,
                            2,
                            0,
                            0,
                            0,
                            0xf4,
                        ]);
                        let first = interpreted_with_cpu(initial.clone(), &code, rx, 1);
                        let taken = guest_branch_taken(&first.final_state.flags, cc);
                        // At a budget cut after the producer, every guest
                        // flag must already be materialized. After Jcc, RIP
                        // must select the expected branch from those flags.
                        for budget in [1, 2, 64] {
                            let expected = interpreted_with_cpu(initial.clone(), &code, rx, budget);
                            let (actual, _) =
                                translated_with_cpu(initial.clone(), &code, rx, budget, true);
                            assert_eq!(
                                actual, expected,
                                "{name} {width} cc {cc:#x} budget {budget}, {left:#x}/{right:#x}/CF {carry}"
                            );
                            assert_eq!(actual.final_state.flags, first.final_state.flags);
                            if budget == 2 {
                                let expected_rip =
                                    ENTRY + producer_len + 2 + if taken { 6 } else { 0 };
                                assert_eq!(actual.final_state.rip, expected_rip);
                            } else if budget == 64 {
                                assert_eq!(
                                    actual.final_state.get(Register::Rcx),
                                    if taken { 2 } else { 1 }
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn paired_registers_spill_without_clobbering_forwarded_branch_condition() {
        // add rax,1; add rbx,2; sub rax,rbx; jbe taken;
        // mov ecx,1; hlt; taken: mov ecx,2; hlt.
        let code = [
            0x48, 0x83, 0xc0, 1, 0x48, 0x83, 0xc3, 2, 0x48, 0x29, 0xd8, 0x76, 6, 0xb9, 1, 0, 0, 0,
            0xf4, 0xb9, 2, 0, 0, 0, 0xf4,
        ];
        let permissions = MemoryPermissions::READ_EXECUTE;
        let memory = link_memory(&code, permissions);
        let block = decode_block(&memory, ENTRY, 4).unwrap();
        assert_eq!(plan_gpr_run(&block.insns, 0).unwrap().end, 3);
        assert_eq!(
            native_branch_condition(&block.insns[2], ALL_FLAGS, 6),
            Some(Condition::Ls)
        );
        let mut asm = Arm64Assembler::new();
        emit_translation_words(
            &mut asm,
            &mut Vec::new(),
            &block.insns,
            block.next_rip,
            4,
            None,
        );
        let mut witness = Arm64Assembler::new();
        witness.str_uoff_64(X15, X19, reg_offset(Register::Rax as u8));
        witness.str_uoff_64(X16, X19, reg_offset(Register::Rbx as u8));
        let spill = witness.instructions();
        let words = asm.instructions();
        let spill_index = words.windows(spill.len()).position(|w| w == spill).unwrap();
        let mut witness = Arm64Assembler::new();
        witness.csel_64(X9, X10, X9, Condition::Ls);
        let select = words
            .iter()
            .position(|w| w == &witness.instructions()[0])
            .unwrap();
        assert!(spill_index + spill.len() <= select);

        for initial_rax in [0_u64, 1, 2, u64::MAX] {
            let mut cpu = link_cpu();
            cpu.set(Register::Rax, initial_rax);
            let left = initial_rax.wrapping_add(1);
            let taken = left <= 2;
            for budget in 1..=6 {
                let expected = interpreted_with_cpu(cpu.clone(), &code, permissions, budget);
                for linking in [false, true] {
                    let (actual, _) =
                        translated_with_cpu(cpu.clone(), &code, permissions, budget, linking);
                    assert_eq!(
                        actual, expected,
                        "initial {initial_rax:#x}, budget {budget}"
                    );
                    if budget >= 3 {
                        assert_eq!(actual.final_state.get(Register::Rax), left.wrapping_sub(2));
                        assert_eq!(actual.final_state.get(Register::Rbx), 2);
                    }
                    if budget >= 5 {
                        assert_eq!(
                            actual.final_state.get(Register::Rcx),
                            if taken { 2 } else { 1 }
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn native_condition_forwarding_uses_the_equivalent_host_predicate() {
        // CMP subtracts, so x86 BE is ARM LS (C=0 or Z=1).
        let code = [0x48, 0x39, 0xd8, 0x76, 0];
        let memory = link_memory(&code, MemoryPermissions::READ_EXECUTE);
        let block = decode_block(&memory, ENTRY, 2).unwrap();
        let mut asm = Arm64Assembler::new();
        let words = emit_translation_words(
            &mut asm,
            &mut Vec::new(),
            &block.insns,
            block.next_rip,
            2,
            None,
        );
        let mut expected = Arm64Assembler::new();
        expected.csel_64(X9, X10, X9, Condition::Ls);
        expected.str_uoff_64(X9, X19, RIP_OFFSET);
        let [csel, rip_store] = expected.instructions() else {
            unreachable!()
        };
        let code_words = asm.instructions();
        let csel_index = code_words.iter().position(|word| word == csel).unwrap();
        assert_eq!(code_words[csel_index + 1], *rip_store);
        let body_words = csel_index + 2 - words.body;

        // Compare with the same lowering when the branch cannot forward its
        // condition. The guest-flag path loads CF and ZF, ORs them and TSTs
        // the result. Keeping the architectural stores saves exactly four
        // native words (16 bytes) in this example.
        let live = flags_live_after(&block.insns);
        let mut materialized = Arm64Assembler::new();
        let mut emitter = Emitter {
            asm: &mut materialized,
            fault_guards: Vec::new(),
            portable: true,
            forwarded_reg: None,
            deferred_reg: None,
            gpr_run: None,
            xmm_run: None,
        };
        for (index, insn) in block.insns.iter().enumerate() {
            emitter.lower(insn, index, live[index], None);
        }
        assert_eq!(materialized.instructions().len() - body_words, 4);
    }

    #[test]
    fn native_condition_forwarding_stops_at_unmapped_and_nonadjacent_boundaries() {
        let rx = MemoryPermissions::READ_EXECUTE;
        let mut cpu = link_cpu();
        cpu.set(Register::Rax, 1);
        cpu.set(Register::Rbx, 2);
        // cmp rax,rbx; xchg rax,rbx (shared semantics); jb target; hlt; hlt.
        let helper = [0x48, 0x39, 0xd8, 0x48, 0x93, 0x72, 1, 0xf4, 0xf4];
        for budget in 1..=4 {
            let expected = interpreted_with_cpu(cpu.clone(), &helper, rx, budget);
            let (actual, _) = translated_with_cpu(cpu.clone(), &helper, rx, budget, true);
            assert_eq!(actual, expected);
        }
        // A previous CMP performed via the memory helper must not forward.
        cpu.set(Register::Rbx, 0x9000);
        let fault = [0x48, 0x3b, 0x03, 0x72, 1, 0xf4, 0xf4];
        let expected = interpreted_with_cpu(cpu.clone(), &fault, rx, 64);
        let (actual, _) = translated_with_cpu(cpu.clone(), &fault, rx, 64, true);
        assert_eq!(actual, expected);
        assert_eq!(actual.instructions_executed, 0);
        assert_eq!(
            actual.exit_reason,
            ExitReason::MemoryFault(MemoryError::UnmappedAddress(0x9000))
        );
        assert_eq!(actual.final_state.flags, cpu.flags);

        // The CMP is the sixteenth instruction. The branch in the next
        // block must reload guest flags even when warmed block linking is on.
        let mut code = vec![0x90; MAX_BLOCK_INSTRUCTIONS - 1];
        code.extend_from_slice(&[0x48, 0x39, 0xd8, 0x72, 1, 0xf4, 0xf4]);
        for budget in [15, 16, 17, 64] {
            let expected = interpreted_with_cpu(cpu.clone(), &code, rx, budget);
            let (actual, _) = translated_with_cpu(cpu.clone(), &code, rx, budget, true);
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn native_condition_forwarding_refuses_ineligible_producers_and_predicates() {
        // A 64-bit CMP can supply all flags except PF, and a 64-bit ADD
        // cannot supply the unsigned compound CF|ZF directly. INC preserves
        // CF. Memory, partial-width CMP and an intervening NOP are boundaries.
        for (bytes, cc) in [
            (&[0x48, 0x39, 0xd8][..], 0xa),
            (&[0x48, 0x39, 0xd8][..], 0xb),
            (&[0x48, 0x01, 0xd8][..], 6),
            (&[0x48, 0x01, 0xd8][..], 7),
            (&[0x48, 0xff, 0xc0][..], 2),
            (&[0x48, 0xff, 0xc0][..], 6),
            (&[0x38, 0xd8][..], 4),       // cmp al,bl
            (&[0x66, 0x39, 0xd8][..], 4), // cmp ax,bx
            (&[0x48, 0x3b, 0x03][..], 4), // cmp rax,[rbx]
            (&[0x90][..], 4),
        ] {
            let memory = link_memory(bytes, MemoryPermissions::READ_EXECUTE);
            let block = decode_block(&memory, ENTRY, 1).unwrap();
            assert_eq!(
                native_branch_condition(&block.insns[0], ALL_FLAGS, cc),
                None
            );
        }
        // The forwarding register run and the subsequent condition use
        // different scratch state. SUB must materialize the final EAX value
        // before the branch; the selected path observes guest ZF.
        let code = [0x01, 0xd8, 0x29, 0xc0, 0x74, 1, 0xf4, 0xf4];
        let mut cpu = link_cpu();
        cpu.set(Register::Rax, 0xffff_ffff_0000_0001);
        cpu.set(Register::Rbx, 5);
        for budget in 1..=5 {
            let expected =
                interpreted_with_cpu(cpu.clone(), &code, MemoryPermissions::READ_EXECUTE, budget);
            let (actual, _) = translated_with_cpu(
                cpu.clone(),
                &code,
                MemoryPermissions::READ_EXECUTE,
                budget,
                true,
            );
            assert_eq!(actual, expected);
            if budget >= 2 {
                assert_eq!(actual.final_state.get(Register::Rax), 0);
                assert!(actual.final_state.flags.zf);
            }
        }
    }

    #[test]
    fn narrow_producers_never_forward_host_flags_to_a_branch() {
        // add al, 1 with AL = 0xFF produces the byte sum zero: x86 ZF is set
        // and JE jumps. The zero-extended 32-bit host sum is 0x100, whose Z
        // is clear, so a forwarded host predicate would fall through. Every
        // width-discriminating narrow producer/branch pair must therefore use
        // the reloaded guest flags, which the exact agreement checks prove.
        // mov al, imm; <producer>; jcc +1; hlt; hlt.
        let cases: &[(&[u8], u8, &str)] = &[
            (&[0x04, 0x01], 4, "add al,1 / je"), // je jumps on ZF
            (&[0x2C, 0x01], 4, "sub al,1 / je"), // 0xFF - 1 != 0
            (&[0x04, 0x01], 2, "add al,1 / jb"), // carry out of bit 7
            (&[0x66, 0x05, 0xFF, 0x7F], 4, "add ax,0x7FFF / je"),
            (&[0x38, 0xD8], 2, "cmp al,bl / jb"),
        ];
        for &(producer, cc, label) in cases {
            let mut code = vec![0xB0, 0xFF]; // mov al, 0xFF
            code.extend_from_slice(producer);
            code.extend_from_slice(&[0x70 | cc, 1, 0xF4, 0xF4]);
            for budget in 1..=4 {
                let rx = MemoryPermissions::READ_EXECUTE;
                let cpu = link_cpu();
                let expected = interpreted_with_cpu(cpu.clone(), &code, rx, budget);
                let (actual, _) = translated_with_cpu(cpu.clone(), &code, rx, budget, true);
                assert_eq!(actual, expected, "{label} at budget {budget}");
            }
        }
    }

    /// `rel8` from the end of an instruction at `next` to `target`.
    fn rel8(next: u64, target: u64) -> u8 {
        let offset = target.wrapping_sub(next) as i64;
        assert!((-128..=127).contains(&offset));
        offset as i8 as u8
    }

    /// mov ecx, count; xor eax, eax; L: add rax, 3; sub rcx, 1; jnz L; hlt.
    /// 2 + 3 * count + 1 instructions.
    fn counted_loop(count: u8) -> Vec<u8> {
        let mut code = vec![0xB9, count, 0, 0, 0, 0x31, 0xC0];
        let head = ENTRY + code.len() as u64;
        code.extend_from_slice(&[0x48, 0x83, 0xC0, 0x03, 0x48, 0x83, 0xE9, 0x01, 0x75]);
        let next = ENTRY + code.len() as u64 + 1;
        code.push(rel8(next, head));
        code.push(0xF4);
        code
    }

    #[test]
    fn indirect_prediction_follows_checked_returns_and_obeys_budget() {
        // mov ecx,100; L: call F; dec ecx; jnz L; hlt; F: inc eax; ret.
        let code = [
            0xB9, 100, 0, 0, 0, 0xE8, 5, 0, 0, 0, 0xFF, 0xC9, 0x75, 0xF7, 0xF4, 0xFF, 0xC0, 0xC3,
        ];
        let permissions = MemoryPermissions::READ_EXECUTE;
        let mut engine = DbtEngine::new_with_dynamic_link_prediction(256 * 1024).unwrap();
        for budget in [1000, 1, 2, 15, 16, 17, 19, 500, 501, 502] {
            let mut memory = link_memory(&code, permissions);
            let actual = engine.run(&mut link_cpu(), &mut memory, budget);
            assert_eq!(
                outcome(actual, &memory),
                interpreted(&code, permissions, budget)
            );
        }
        let baseline = agree_three_ways(&code, permissions, 1000);
        let mut memory = link_memory(&code, permissions);
        let before = engine.link_metrics.links_followed;
        let actual = engine.run(&mut link_cpu(), &mut memory, 1000);
        assert_eq!(actual.final_state.get(Register::Rax), 100);
        assert_eq!(actual.final_state.get(Register::Rsp), LINK_STACK_TOP);
        assert_eq!(actual.instructions_executed, 502);
        assert!(engine.link_metrics.links_followed - before > baseline.link_metrics.links_followed);
        // The RET site's cache holds its last continuation and has no patch site.
        let cached = &engine.block_cache[&(ENTRY + 15)];
        let slot = unsafe { &(*cached.links).slots[0] };
        assert!(slot.dynamic);
        assert_eq!(slot.rip, ENTRY + 10);
        assert!(slot.branch_site.is_none());
    }

    #[test]
    fn indirect_prediction_does_not_override_alternating_returns() {
        // mov ecx,20; L: call F; add ebx,1; call F; add ebx,2;
        // dec ecx; jnz L; hlt; F: inc eax; ret.
        let code = [
            0xB9, 20, 0, 0, 0, 0xE8, 16, 0, 0, 0, 0x83, 0xC3, 1, 0xE8, 8, 0, 0, 0, 0x83, 0xC3, 2,
            0xFF, 0xC9, 0x75, 0xEC, 0xF4, 0xFF, 0xC0, 0xC3,
        ];
        let permissions = MemoryPermissions::READ_EXECUTE;
        let mut memory = link_memory(&code, permissions);
        let mut engine = DbtEngine::new_with_dynamic_link_prediction(256 * 1024).unwrap();
        let actual = engine.run(&mut link_cpu(), &mut memory, 1000);
        assert_eq!(actual.final_state.get(Register::Rax), 40);
        assert_eq!(actual.final_state.get(Register::Rbx), 60);
        assert_eq!(
            outcome(actual, &memory),
            interpreted(&code, permissions, 1000)
        );
        // At this return site the two callers must replace the single target.
        let slot = unsafe { &(*engine.block_cache[&(ENTRY + 26)].links).slots[0] };
        assert_eq!(slot.rip, ENTRY + 18);
    }

    #[test]
    fn indirect_prediction_follows_repeated_jumps_only_when_linking_enabled() {
        // jmp rax; RAX points at the jump itself. No static successor exists.
        let code = [0xFF, 0xE0];
        let permissions = MemoryPermissions::READ_EXECUTE;
        let mut engine = DbtEngine::new_with_dynamic_link_prediction(256 * 1024).unwrap();
        for (linking, profiling) in [(true, false), (false, false), (true, true), (true, false)] {
            engine.set_block_linking(linking);
            engine.set_hot_block_profiling(profiling);
            let mut cpu = link_cpu();
            cpu.set(Register::Rax, ENTRY);
            let expected = interpreted_with_cpu(cpu.clone(), &code, permissions, 200);
            let mut memory = link_memory(&code, permissions);
            let before = engine.link_metrics.links_followed;
            let actual = engine.run(&mut cpu, &mut memory, 200);
            assert_eq!(outcome(actual, &memory), expected);
            let followed = engine.link_metrics.links_followed - before;
            if linking && !profiling {
                assert!(followed > 100);
            } else {
                assert_eq!(followed, 0);
            }
        }
    }

    #[test]
    fn indirect_prediction_checks_alternating_jump_targets_and_mutation() {
        // JMP RAX; A: add ebx,1; mov eax,B; jmp entry;
        // B: add ebx,2; mov eax,A; jmp entry.
        let mut code = vec![0xFF, 0xE0, 0x83, 0xC3, 1, 0xB8];
        code.extend_from_slice(&((ENTRY + 12) as u32).to_le_bytes());
        code.extend_from_slice(&[0xEB, 0xF4, 0x83, 0xC3, 2, 0xB8]);
        code.extend_from_slice(&((ENTRY + 2) as u32).to_le_bytes());
        code.extend_from_slice(&[0xEB, 0xEA]);
        let permissions = MemoryPermissions::READ_WRITE_EXECUTE;
        let mut memory = link_memory(&code, permissions);
        let mut engine = DbtEngine::new_with_dynamic_link_prediction(256 * 1024).unwrap();
        for increment in [1, 7, 3] {
            code[4] = increment;
            memory.write_u8(ENTRY + 4, increment).unwrap();
            let mut cpu = link_cpu();
            cpu.set(Register::Rax, ENTRY + 2);
            let expected = interpreted_with_cpu(cpu.clone(), &code, permissions, 200);
            let actual = engine.run(&mut cpu, &mut memory, 200);
            assert_eq!(outcome(actual, &memory), expected);
            assert_eq!(cpu.get(Register::Rbx), 25 * (increment as u64 + 2));
        }
        assert!(engine.link_metrics.targets_retired >= 2);
        let slot = unsafe { &(*engine.block_cache[&ENTRY].links).slots[0] };
        assert!(slot.dynamic);
        assert!(slot.branch_site.is_none());
    }

    #[test]
    fn indirect_prediction_preserves_precise_return_faults_after_recycling() {
        // RET; HLT. First exercise a valid stack and train the return slot.
        let code = [0xC3, 0xF4];
        let permissions = MemoryPermissions::READ_EXECUTE;
        let mut memory = link_memory(&code, permissions);
        let mut engine = DbtEngine::new_with_dynamic_link_prediction(256 * 1024).unwrap();
        for recycle in [false, true] {
            if recycle {
                engine.recycle_jit();
                assert_eq!(engine.jit_recycles(), 1);
            }
            let mut cpu = link_cpu();
            cpu.set(Register::Rsp, LINK_STACK_TOP - 8);
            memory.write_u64(LINK_STACK_TOP - 8, ENTRY + 1).unwrap();
            let result = engine.run(&mut cpu, &mut memory, 32);
            assert_eq!(result.exit_reason, ExitReason::Halt);
            assert_eq!(result.instructions_executed, 2);
            assert_eq!(cpu.get(Register::Rsp), LINK_STACK_TOP);
            let slot = unsafe { &(*engine.block_cache[&ENTRY].links).slots[0] };
            assert_ne!(slot.target, 0);

            // A stack read fault must occur before the dynamic exit stub.
            let mut cpu = link_cpu();
            let result = engine.run(&mut cpu, &mut memory, 32);
            assert_eq!(
                result.exit_reason,
                ExitReason::MemoryFault(MemoryError::UnmappedAddress(LINK_STACK_TOP))
            );
            assert_eq!(result.instructions_executed, 0);
            assert_eq!(cpu.rip, ENTRY);
            assert_eq!(cpu.get(Register::Rsp), LINK_STACK_TOP);

            // A successful stack read with an invalid target commits RET and
            // faults on the next instruction fetch, even after training.
            cpu.set(Register::Rsp, LINK_STACK_TOP - 8);
            memory.write_u64(LINK_STACK_TOP - 8, 0x9000).unwrap();
            let result = engine.run(&mut cpu, &mut memory, 32);
            assert_eq!(
                result.exit_reason,
                ExitReason::MemoryFault(MemoryError::UnmappedAddress(0x9000))
            );
            assert_eq!(result.instructions_executed, 1);
            assert_eq!(cpu.rip, 0x9000);
            assert_eq!(cpu.get(Register::Rsp), LINK_STACK_TOP);
        }
    }

    #[test]
    fn indirect_call_prediction_uses_checked_target_and_separate_return_slot() {
        // mov ecx,100; L: indirect call; dec ecx; jnz L; hlt;
        // F: add eax,1; ret; G: add eax,2; ret.
        for (call, memory_operand) in [(0xD3, false), (0x13, true)] {
            let code = [
                0xB9, 100, 0, 0, 0, 0xFF, call, 0xFF, 0xC9, 0x75, 0xFA, 0xF4, 0x83, 0xC0, 1, 0xC3,
                0x83, 0xC0, 2, 0xC3,
            ];
            let permissions = MemoryPermissions::READ_EXECUTE;
            let mut engine = DbtEngine::new_with_return_stack_prediction(256 * 1024).unwrap();
            for target in [ENTRY + 12, ENTRY + 16, ENTRY + 12] {
                let mut initial = link_cpu();
                initial.set(
                    Register::Rbx,
                    if memory_operand { LINK_DATA } else { target },
                );
                for budget in [1, 2, 16, 17, 501, 502, 1000] {
                    let mut reference = link_memory(&code, permissions);
                    let mut actual = link_memory(&code, permissions);
                    if memory_operand {
                        reference.write_u64(LINK_DATA, target).unwrap();
                        actual.write_u64(LINK_DATA, target).unwrap();
                    }
                    let expected =
                        crate::cpu::Interpreter::new(initial.clone(), &mut reference, budget).run();
                    let before = engine.link_metrics.links_followed;
                    let mut cpu = initial.clone();
                    let result = engine.run(&mut cpu, &mut actual, budget);
                    if budget == 1000 {
                        assert_eq!(result.instructions_executed, 502);
                        assert_eq!(
                            result.final_state.get(Register::Rax),
                            if target == ENTRY + 12 { 100 } else { 200 }
                        );
                        assert_eq!(result.final_state.get(Register::Rsp), LINK_STACK_TOP);
                        assert!(engine.link_metrics.links_followed - before > 200);
                    }
                    assert_eq!(outcome(result, &actual), outcome(expected, &reference));
                }
                let records = unsafe { &*engine.block_cache[&(ENTRY + 5)].links };
                assert!(records.slots[0].dynamic);
                assert_eq!(records.slots[0].rip, target);
                assert_ne!(records.slots[0].target, 0);
                assert!(!records.slots[1].dynamic);
                assert_eq!(records.slots[1].rip, ENTRY + 7);
                assert_ne!(records.slots[1].target, 0);
                assert!(records.slots.iter().all(|slot| slot.branch_site.is_none()));
            }

            // The warmed CALL site still reads its target and writes the
            // architectural stack before using either prediction slot.
            let mut memory = link_memory(&code, permissions);
            if memory_operand {
                memory.write_u64(LINK_DATA, ENTRY + 12).unwrap();
            }
            let mut faulting = CpuState::new(ENTRY + 5, LINK_STACK_TOP - 0x1000);
            faulting.set(
                Register::Rbx,
                if memory_operand {
                    LINK_DATA
                } else {
                    ENTRY + 12
                },
            );
            let mut reference = link_memory(&code, permissions);
            if memory_operand {
                reference.write_u64(LINK_DATA, ENTRY + 12).unwrap();
            }
            let expected =
                crate::cpu::Interpreter::new(faulting.clone(), &mut reference, 100).run();
            let before = engine.link_metrics.links_followed;
            let result = engine.run(&mut faulting, &mut memory, 100);
            assert_eq!(
                result.exit_reason,
                ExitReason::MemoryFault(MemoryError::UnmappedAddress(LINK_STACK_TOP - 0x1008))
            );
            assert_eq!(result.instructions_executed, 0);
            assert_eq!(faulting.rip, ENTRY + 5);
            assert_eq!(faulting.get(Register::Rsp), LINK_STACK_TOP - 0x1000);
            assert_eq!(outcome(result, &memory), outcome(expected, &reference));
            assert_eq!(engine.link_metrics.links_followed, before);

            if memory_operand {
                let mut faulting = CpuState::new(ENTRY + 5, LINK_STACK_TOP);
                faulting.set(Register::Rbx, 0x9000);
                let result = engine.run(&mut faulting, &mut memory, 100);
                assert_eq!(
                    result.exit_reason,
                    ExitReason::MemoryFault(MemoryError::UnmappedAddress(0x9000))
                );
                assert_eq!(result.instructions_executed, 0);
                assert_eq!(faulting.rip, ENTRY + 5);
                assert_eq!(faulting.get(Register::Rsp), LINK_STACK_TOP);
                assert_eq!(engine.link_metrics.links_followed, before);
            }
        }
    }

    #[test]
    fn indirect_call_prediction_checks_mutable_memory_target_on_every_call() {
        // mov ecx,20; L: call [rbx]; xor qword ptr [rbx],4; dec ecx;
        // jnz L; hlt; F: add eax,1; ret; G: add eax,2; ret.
        // F and G differ in address bit 2, so the guest alternates targets.
        let code = [
            0xB9, 20, 0, 0, 0, 0xFF, 0x13, 0x48, 0x83, 0x33, 4, 0xFF, 0xC9, 0x75, 0xF6, 0xF4, 0x83,
            0xC0, 1, 0xC3, 0x83, 0xC0, 2, 0xC3,
        ];
        let permissions = MemoryPermissions::READ_EXECUTE;
        let mut reference = link_memory(&code, permissions);
        let mut memory = link_memory(&code, permissions);
        reference.write_u64(LINK_DATA, ENTRY + 16).unwrap();
        memory.write_u64(LINK_DATA, ENTRY + 16).unwrap();
        let mut initial = link_cpu();
        initial.set(Register::Rbx, LINK_DATA);
        let expected = crate::cpu::Interpreter::new(initial.clone(), &mut reference, 1000).run();
        let mut engine = DbtEngine::new_with_return_stack_prediction(256 * 1024).unwrap();
        let result = engine.run(&mut initial, &mut memory, 1000);
        assert_eq!(result.final_state.get(Register::Rax), 30);
        assert_eq!(memory.read_u64(LINK_DATA).unwrap(), ENTRY + 16);
        assert_eq!(outcome(result, &memory), outcome(expected, &reference));
        let records = unsafe { &*engine.block_cache[&(ENTRY + 5)].links };
        assert_eq!(records.slots[0].rip, ENTRY + 20);
        assert_eq!(records.slots[1].rip, ENTRY + 7);
        assert_ne!(records.slots[1].target, 0);
    }

    #[test]
    fn return_stack_prediction_tracks_two_callers_of_a_shared_ret() {
        // mov ecx,20; L: call F; add ebx,1; call F; add ebx,2;
        // dec ecx; jnz L; hlt; F: inc eax; ret.
        let code = [
            0xB9, 20, 0, 0, 0, 0xE8, 16, 0, 0, 0, 0x83, 0xC3, 1, 0xE8, 8, 0, 0, 0, 0x83, 0xC3, 2,
            0xFF, 0xC9, 0x75, 0xEC, 0xF4, 0xFF, 0xC0, 0xC3,
        ];
        let permissions = MemoryPermissions::READ_EXECUTE;
        let mut engine = DbtEngine::new_with_return_stack_prediction(256 * 1024).unwrap();
        let mut baseline = DbtEngine::new_with_dynamic_link_prediction(256 * 1024).unwrap();
        let mut memory = link_memory(&code, permissions);
        let actual = engine.run(&mut link_cpu(), &mut memory, 1000);
        assert_eq!(
            outcome(actual, &memory),
            interpreted(&code, permissions, 1000)
        );
        let mut memory = link_memory(&code, permissions);
        let reference = baseline.run(&mut link_cpu(), &mut memory, 1000);
        assert_eq!(
            outcome(reference, &memory),
            interpreted(&code, permissions, 1000)
        );
        assert!(engine.link_metrics.links_followed > baseline.link_metrics.links_followed);
        for (start, continuation) in [(ENTRY + 5, ENTRY + 10), (ENTRY + 10, ENTRY + 18)] {
            let slot = unsafe { &(*engine.block_cache[&start].links).slots[1] };
            assert_eq!(slot.rip, continuation);
            assert_ne!(slot.target, 0);
            assert!(slot.branch_site.is_none());
        }
    }

    #[test]
    fn return_stack_prediction_handles_overflow_and_exact_budgets() {
        // mov ecx,40; call F; hlt; F: dec ecx; jz done; call F;
        // done: inc eax; ret. Forty recursive frames exceed the 32 slots.
        let code = [
            0xB9, 40, 0, 0, 0, 0xE8, 1, 0, 0, 0, 0xF4, 0xFF, 0xC9, 0x74, 5, 0xE8, 0xF7, 0xFF, 0xFF,
            0xFF, 0xFF, 0xC0, 0xC3,
        ];
        let permissions = MemoryPermissions::READ_EXECUTE;
        let mut engine = DbtEngine::new_with_return_stack_prediction(256 * 1024).unwrap();
        for budget in [1, 2, 16, 39, 128, 200, 201, 202, 1000] {
            let mut memory = link_memory(&code, permissions);
            let actual = engine.run(&mut link_cpu(), &mut memory, budget);
            assert_eq!(
                outcome(actual, &memory),
                interpreted(&code, permissions, budget)
            );
        }
        let mut memory = link_memory(&code, permissions);
        let actual = engine.run(&mut link_cpu(), &mut memory, 1000);
        assert_eq!(actual.final_state.get(Register::Rax), 40);
        assert_eq!(actual.final_state.get(Register::Rsp), LINK_STACK_TOP);
        assert_eq!(actual.instructions_executed, 202);
    }

    #[test]
    fn return_stack_prediction_respects_actual_rewritten_stack_target() {
        // call F; mov eax,1; hlt; mov eax,2; hlt; F: mov qword ptr
        // [rsp], continuation; ret. The guest changes the return address.
        let code = [
            0xE8, 12, 0, 0, 0, 0xB8, 1, 0, 0, 0, 0xF4, 0xB8, 2, 0, 0, 0, 0xF4, 0x48, 0xC7, 0x04,
            0x24, 5, 0x10, 0, 0, 0xC3,
        ];
        let permissions = MemoryPermissions::READ_WRITE_EXECUTE;
        let mut memory = link_memory(&code, permissions);
        let mut engine = DbtEngine::new_with_return_stack_prediction(256 * 1024).unwrap();
        let result = engine.run(&mut link_cpu(), &mut memory, 100);
        assert_eq!(result.exit_reason, ExitReason::Halt);
        assert_eq!(result.final_state.get(Register::Rax), 1);
        let slot = unsafe { &(*engine.block_cache[&ENTRY].links).slots[1] };
        assert_eq!(slot.rip, ENTRY + 5);
        assert_ne!(slot.target, 0);

        // Rewrite the callee so its checked RET disagrees with the trained
        // continuation slot. Source verification must also retire that block.
        let mut changed = code;
        changed[21] = 11;
        memory.write_u8(ENTRY + 21, 11).unwrap();
        let result = engine.run(&mut link_cpu(), &mut memory, 100);
        assert_eq!(result.final_state.get(Register::Rax), 2);
        assert_eq!(
            outcome(result, &memory),
            interpreted(&changed, permissions, 100)
        );
        assert!(engine.link_metrics.targets_retired > 0);
        let slot = unsafe { &(*engine.block_cache[&ENTRY].links).slots[1] };
        assert_eq!(slot.rip, ENTRY + 5);
    }

    #[test]
    fn return_stack_prediction_does_not_cross_execution_slices() {
        // CALL to RET; HLT. The first guest slice executes only the CALL.
        let code = [0xE8, 1, 0, 0, 0, 0xF4, 0xC3];
        let permissions = MemoryPermissions::READ_EXECUTE;
        let mut engine = DbtEngine::new_with_return_stack_prediction(256 * 1024).unwrap();
        let mut first_memory = link_memory(&code, permissions);
        let first = engine.run_slice(&mut link_cpu(), &mut first_memory, 1);
        assert_eq!(first.instructions_executed, 1);
        assert_eq!(first.final_state.rip, ENTRY + 6);
        let slot = unsafe { &(*engine.block_cache[&ENTRY].links).slots[1] };
        assert_eq!(slot.target, 0);

        // A different guest CPU and address space starts at RET, with the
        // same stack value. It must train its own indirect-site fallback.
        let mut memory = link_memory(&code, permissions);
        let mut cpu = CpuState::new(ENTRY + 6, LINK_STACK_TOP - 8);
        memory.write_u64(LINK_STACK_TOP - 8, ENTRY + 5).unwrap();
        let second = engine.run(&mut cpu, &mut memory, 32);
        assert_eq!(second.exit_reason, ExitReason::Halt);
        assert_eq!(second.instructions_executed, 2);
        let call_slot = unsafe { &(*engine.block_cache[&ENTRY].links).slots[1] };
        let ret_slot = unsafe { &(*engine.block_cache[&(ENTRY + 6)].links).slots[0] };
        assert_eq!(call_slot.target, 0);
        assert_ne!(ret_slot.target, 0);
    }

    #[test]
    fn return_stack_prediction_discards_arena_pointers_during_recycle() {
        // A chain of 128 distinct nested calls fills the small JIT cache
        // while the architectural guest call stack is still in use.
        const FUNCTIONS: usize = 128;
        let mut code = vec![0xE8, 1, 0, 0, 0, 0xF4];
        for _ in 1..FUNCTIONS {
            code.extend_from_slice(&[0xE8, 4, 0, 0, 0, 0x83, 0xC0, 1, 0xC3]);
        }
        code.extend_from_slice(&[0x83, 0xC0, 1, 0xC3]);
        let permissions = MemoryPermissions::READ_EXECUTE;
        let mut engine = DbtEngine::new_with_return_stack_prediction(16 * 1024).unwrap();
        engine.set_jit_recycling(true);
        let mut memory = link_memory(&code, permissions);
        let actual = engine.run(&mut link_cpu(), &mut memory, 1000);
        assert_eq!(actual.final_state.get(Register::Rax), FUNCTIONS as u64);
        assert_eq!(actual.final_state.get(Register::Rsp), LINK_STACK_TOP);
        assert_eq!(
            outcome(actual, &memory),
            interpreted(&code, permissions, 1000)
        );
        assert!(engine.jit_recycles() > 0);
    }

    /// One indirect JMP site alternates two independently encoded target
    /// blocks, with the target addresses controlling the hash collision case.
    fn hash_jump_fixture(second: usize, first_increment: u8) -> Vec<u8> {
        let first = 0x20;
        let mut code = vec![0xFF, 0xE0]; // jmp rax
        for (offset, increment, next) in [(first, first_increment, second), (second, 2, first)] {
            code.resize(offset, 0x90);
            code.extend_from_slice(&[0x83, 0xC3, increment, 0xB8]); // add ebx, K; mov eax, next
            code.extend_from_slice(&((ENTRY + next as u64) as u32).to_le_bytes());
            code.push(0xE9); // jmp entry
            let relative = -((code.len() + 4) as i32);
            code.extend_from_slice(&relative.to_le_bytes());
        }
        code
    }

    #[test]
    fn rip_hash_predictions_follow_verified_noncolliding_targets_and_obey_budgets() {
        let code = hash_jump_fixture(0x30, 1);
        assert_ne!(rip_hash_index(ENTRY + 0x20), rip_hash_index(ENTRY + 0x30));
        let permissions = MemoryPermissions::READ_EXECUTE;
        let mut initial = link_cpu();
        initial.set(Register::Rax, ENTRY + 0x20);
        let mut engine = DbtEngine::new_with_rip_hash_prediction(256 * 1024).unwrap();
        for budget in [1, 2, 15, 16, 17, 18, 32, 33, 200] {
            let mut memory = link_memory(&code, permissions);
            let expected = interpreted_with_cpu(initial.clone(), &code, permissions, budget);
            let mut cpu = initial.clone();
            let result = engine.run(&mut cpu, &mut memory, budget);
            assert_eq!(outcome(result, &memory), expected);
        }
        let mut engine = DbtEngine::new_with_rip_hash_prediction(256 * 1024).unwrap();
        let mut memory = link_memory(&code, permissions);
        let mut cpu = initial.clone();
        let result = engine.run(&mut cpu, &mut memory, 200);
        assert_eq!(result.final_state.get(Register::Rbx), 75);
        let metrics = engine.rip_hash_metrics;
        assert!(metrics.followed > 10, "{metrics:?}");
        assert!(metrics.probes > metrics.followed, "{metrics:?}");
        assert_eq!(metrics.evictions, 0);
        eprintln!("noncolliding jump targets: {metrics:?}");
    }

    #[test]
    fn rip_hash_predictions_follow_alternating_checked_returns() {
        // PUSH RAX; RET is an architecturally valid transfer without a CALL
        // frame, so no return-stack candidate can account for these hits.
        let mut code = hash_jump_fixture(0x30, 1);
        code[..2].copy_from_slice(&[0x50, 0xC3]);
        let permissions = MemoryPermissions::READ_EXECUTE;
        let mut initial = link_cpu();
        initial.set(Register::Rax, ENTRY + 0x20);
        let mut memory = link_memory(&code, permissions);
        let expected = interpreted_with_cpu(initial.clone(), &code, permissions, 250);
        let mut engine = DbtEngine::new_with_rip_hash_prediction(256 * 1024).unwrap();
        let result = engine.run(&mut initial, &mut memory, 250);
        assert_eq!(result.final_state.get(Register::Rbx), 75);
        assert_eq!(result.final_state.get(Register::Rsp), LINK_STACK_TOP);
        assert_eq!(outcome(result, &memory), expected);
        assert!(engine.rip_hash_metrics.followed > 10);
        eprintln!("noncolliding return targets: {:?}", engine.rip_hash_metrics);
    }

    #[test]
    fn rip_hash_predictions_follow_alternating_checked_indirect_calls() {
        // mov ecx,20; L: call [rbx]; xor [rbx],16; dec ecx; jnz L; hlt.
        // Targets discard the architectural return slot and jump directly to
        // the continuation, so the only dynamic transfer is the checked CALL.
        let mut code = vec![
            0xB9, 20, 0, 0, 0, 0xFF, 0x13, 0x48, 0x83, 0x33, 16, 0xFF, 0xC9, 0x75, 0xF6, 0xF4,
        ];
        for (offset, increment) in [(0x20, 1), (0x30, 2)] {
            code.resize(offset, 0x90);
            code.extend_from_slice(&[0x83, 0xC0, increment, 0x48, 0x83, 0xC4, 8, 0xE9]);
            let displacement = 7 - (code.len() + 4) as i32;
            code.extend_from_slice(&displacement.to_le_bytes());
        }
        let permissions = MemoryPermissions::READ_EXECUTE;
        let mut initial = link_cpu();
        initial.set(Register::Rbx, LINK_DATA);
        let mut memory = link_memory(&code, permissions);
        let mut reference = link_memory(&code, permissions);
        memory.write_u64(LINK_DATA, ENTRY + 0x20).unwrap();
        reference.write_u64(LINK_DATA, ENTRY + 0x20).unwrap();
        let expected = crate::cpu::Interpreter::new(initial.clone(), &mut reference, 1000).run();
        let mut engine = DbtEngine::new_with_rip_hash_prediction(256 * 1024).unwrap();
        let result = engine.run(&mut initial, &mut memory, 1000);
        assert_eq!(result.final_state.get(Register::Rax), 30);
        assert_eq!(result.final_state.get(Register::Rsp), LINK_STACK_TOP);
        assert_eq!(outcome(result, &memory), outcome(expected, &reference));
        assert!(engine.rip_hash_metrics.followed > 5);
        eprintln!("noncolliding call targets: {:?}", engine.rip_hash_metrics);
    }

    #[test]
    fn rip_hash_collision_checks_full_guest_rip_and_evicts_safely() {
        let code = hash_jump_fixture(0x420, 1);
        assert_eq!(rip_hash_index(ENTRY + 0x20), rip_hash_index(ENTRY + 0x420));
        let permissions = MemoryPermissions::READ_EXECUTE;
        let mut initial = link_cpu();
        initial.set(Register::Rax, ENTRY + 0x20);
        let mut engine = DbtEngine::new_with_rip_hash_prediction(256 * 1024).unwrap();
        let mut memory = link_memory(&code, permissions);
        let mut cpu = initial.clone();
        let result = engine.run(&mut cpu, &mut memory, 200);
        assert_eq!(result.final_state.get(Register::Rbx), 75);
        assert_eq!(
            outcome(result, &memory),
            interpreted_with_cpu(initial, &code, permissions, 200)
        );
        let metrics = engine.rip_hash_metrics;
        assert!(metrics.probes > 20 && metrics.evictions > 20, "{metrics:?}");
        assert_eq!(metrics.followed, 0);
        eprintln!("colliding jump targets: {metrics:?}");
    }

    #[test]
    fn rip_hash_revalidates_changed_guest_code_and_new_address_spaces() {
        let permissions = MemoryPermissions::READ_WRITE_EXECUTE;
        let mut initial = link_cpu();
        initial.set(Register::Rax, ENTRY + 0x20);
        let mut engine = DbtEngine::new_with_rip_hash_prediction(256 * 1024).unwrap();
        let mut memory = link_memory(&hash_jump_fixture(0x30, 1), permissions);
        for (increment, fresh_space) in [(1, false), (7, false), (3, true)] {
            let code = hash_jump_fixture(0x30, increment);
            if fresh_space {
                memory = link_memory(&code, permissions);
            } else {
                memory.write_u8(ENTRY + 0x22, increment).unwrap();
            }
            let mut cpu = initial.clone();
            let result = engine.run(&mut cpu, &mut memory, 200);
            assert_eq!(
                result.final_state.get(Register::Rbx),
                25 * (increment as u64 + 2)
            );
            assert_eq!(
                outcome(result, &memory),
                interpreted_with_cpu(initial.clone(), &code, permissions, 200)
            );
        }
        assert!(engine.link_metrics.targets_retired >= 2);
        assert!(engine.rip_hash_metrics.followed > 0);
    }

    #[test]
    fn rip_hash_drops_verified_targets_after_in_slice_code_write() {
        // Two alternating targets. B rewrites A's ADD immediate before
        // jumping back, forcing a new epoch while hash records are live.
        let mut code = vec![0xFF, 0xE0]; // jmp rax
        code.resize(0x20, 0x90);
        code.extend_from_slice(&[0x83, 0xC3, 1, 0xB8]);
        code.extend_from_slice(&((ENTRY + 0x40) as u32).to_le_bytes());
        code.push(0xE9);
        code.extend_from_slice(&(-((code.len() + 4) as i32)).to_le_bytes());
        code.resize(0x40, 0x90);
        code.extend_from_slice(&[0xC6, 0x05]); // mov byte ptr [rip+disp],7
        let displacement = 0x22_i32 - (code.len() as i32 + 5);
        code.extend_from_slice(&displacement.to_le_bytes());
        code.push(7);
        code.push(0xB8);
        code.extend_from_slice(&((ENTRY + 0x20) as u32).to_le_bytes());
        code.push(0xE9);
        code.extend_from_slice(&(-((code.len() + 4) as i32)).to_le_bytes());
        let permissions = MemoryPermissions::READ_WRITE_EXECUTE;
        let mut initial = link_cpu();
        initial.set(Register::Rax, ENTRY + 0x20);
        let mut engine = DbtEngine::new_with_rip_hash_prediction(256 * 1024).unwrap();
        let mut memory = link_memory(&code, permissions);
        let mut cpu = initial.clone();
        let result = engine.run(&mut cpu, &mut memory, 200);
        assert_eq!(result.final_state.get(Register::Rbx), 1 + 24 * 7);
        assert_eq!(memory.read_u8(ENTRY + 0x22).unwrap(), 7);
        assert_eq!(
            outcome(result, &memory),
            interpreted_with_cpu(initial, &code, permissions, 200)
        );
        assert!(engine.link_metrics.targets_retired > 0);
        assert!(engine.link_metrics.epochs > 20);
    }

    #[test]
    fn rip_hash_does_not_probe_before_indirect_call_or_return_faults() {
        // CALL [RBX]; HLT; RET. Train verified targets and call/return slots.
        let code = [0xFF, 0x13, 0xF4, 0xC3];
        let permissions = MemoryPermissions::READ_EXECUTE;
        let mut memory = link_memory(&code, permissions);
        memory.write_u64(LINK_DATA, ENTRY + 3).unwrap();
        let mut engine = DbtEngine::new_with_rip_hash_prediction(256 * 1024).unwrap();
        let mut initial = link_cpu();
        initial.set(Register::Rbx, LINK_DATA);
        let mut cpu = initial.clone();
        let result = engine.run(&mut cpu, &mut memory, 100);
        assert_eq!(result.exit_reason, ExitReason::Halt);
        for (rip, rsp, rbx, fault) in [
            (ENTRY, LINK_STACK_TOP, 0x9000, 0x9000),
            (
                ENTRY,
                LINK_STACK_TOP - 0x1000,
                LINK_DATA,
                LINK_STACK_TOP - 0x1008,
            ),
            (ENTRY + 3, LINK_STACK_TOP, LINK_DATA, LINK_STACK_TOP),
        ] {
            let mut cpu = CpuState::new(rip, rsp);
            cpu.set(Register::Rbx, rbx);
            let before = engine.rip_hash_metrics;
            let result = engine.run(&mut cpu, &mut memory, 100);
            assert_eq!(
                result.exit_reason,
                ExitReason::MemoryFault(MemoryError::UnmappedAddress(fault))
            );
            assert_eq!(result.instructions_executed, 0);
            assert_eq!(cpu.rip, rip);
            assert_eq!(cpu.get(Register::Rsp), rsp);
            assert_eq!(engine.rip_hash_metrics.probes, before.probes);
            assert_eq!(engine.rip_hash_metrics.followed, before.followed);
        }
    }

    #[test]
    fn rip_hash_table_clears_before_arena_recycle_and_respects_linking_mode() {
        const FUNCTIONS: usize = 128;
        let mut code = vec![0xE8, 1, 0, 0, 0, 0xF4];
        for _ in 1..FUNCTIONS {
            code.extend_from_slice(&[0xE8, 4, 0, 0, 0, 0x83, 0xC0, 1, 0xC3]);
        }
        code.extend_from_slice(&[0x83, 0xC0, 1, 0xC3]);
        let permissions = MemoryPermissions::READ_EXECUTE;
        let mut engine = DbtEngine::new_with_rip_hash_prediction(16 * 1024).unwrap();
        engine.set_jit_recycling(true);
        let mut memory = link_memory(&code, permissions);
        let result = engine.run(&mut link_cpu(), &mut memory, 1000);
        assert_eq!(result.final_state.get(Register::Rax), FUNCTIONS as u64);
        assert_eq!(
            outcome(result, &memory),
            interpreted(&code, permissions, 1000)
        );
        assert!(engine.jit_recycles() > 0);
        assert!(engine.rip_hash_metrics.insertions > 100);
        for (linking, profiling) in [(false, false), (true, true)] {
            engine.set_block_linking(linking);
            engine.set_hot_block_profiling(profiling);
            let before = engine.rip_hash_metrics;
            let result = engine.run(&mut link_cpu(), &mut memory, 1000);
            assert_eq!(
                outcome(result, &memory),
                interpreted(&code, permissions, 1000)
            );
            assert_eq!(engine.rip_hash_metrics, before);
        }
    }

    #[test]
    fn wave89_native_branch_publication_obeys_exact_budget_and_rewrite() {
        let code = [0xEB, 0xFE]; // jmp to self
        let rwx = MemoryPermissions::READ_WRITE_EXECUTE;
        let mut engine = DbtEngine::new_with_native_branch_publication(256 * 1024).unwrap();
        let mut memory = link_memory(&code, rwx);
        for budget in [256, 17, 16, 1, 513] {
            let actual = engine.run(&mut link_cpu(), &mut memory, budget);
            assert_eq!(outcome(actual, &memory), interpreted(&code, rwx, budget));
        }
        assert!(engine.native_branch_publications() > 0);
        assert!(engine.link_metrics.links_followed > 0);
        memory.write_bytes(ENTRY, &[0xF4]).unwrap();
        let actual = engine.run(&mut link_cpu(), &mut memory, 256);
        assert_eq!(
            outcome(actual, &memory),
            interpreted(&[0xF4, 0xFE], rwx, 256)
        );
        assert!(engine.link_metrics.targets_retired > 0);
    }

    // XOR EAX,1; JNZ taken; ADD EBX,2; JMP entry;
    // taken: ADD EBX,3; JMP entry. Both successors execute repeatedly.
    const WAVE89B_CONDITIONAL: [u8; 15] = [
        0x83, 0xF0, 1, 0x75, 5, 0x83, 0xC3, 2, 0xEB, 0xF6, 0x83, 0xC3, 3, 0xEB, 0xF1,
    ];

    fn wave89b_published_words(engine: &DbtEngine) -> [u32; 2] {
        let cached = engine.block_cache.get(&ENTRY).unwrap();
        assert!(!cached.links.is_null());
        // SAFETY: engine owns this live link record; no guest is executing.
        let records = unsafe { &*cached.links };
        std::array::from_fn(|index| {
            let word = records.branch_words[index].unwrap();
            assert!(records.slots[index].branch_site.is_some());
            assert_ne!(records.slots[index].target, 0);
            assert!(word < cached.native_bytes / 4);
            // SAFETY: reserved instruction is within the live emitted block.
            let instruction = unsafe { cached.code.add(word * 4).cast::<u32>().read_unaligned() };
            assert_eq!(instruction & 0xFC00_0000, 0x1400_0000);
            instruction
        })
    }

    // Manual timing only: run in release mode on an otherwise idle ARM64 host.
    // Each sample verifies the full guest outcome outside the timed interval.
    #[test]
    #[ignore = "manual correctness-gated native branch publication benchmark"]
    #[allow(clippy::needless_range_loop)] // one sample index feeds both mode arrays
    fn wave89c_native_publication_benchmark() {
        const BUDGET: usize = 300_000;
        const SAMPLES: usize = 9;
        let permissions = MemoryPermissions::READ_EXECUTE;
        let mut counted = counted_loop(1);
        counted[1..5].copy_from_slice(&90_000u32.to_le_bytes());
        let cases: [(&str, &[u8]); 3] = [
            ("single_successor", &[0xEB, 0xFE]),
            ("alternating_successors", &WAVE89B_CONDITIONAL),
            ("counted_loop", &counted),
        ];
        for (name, code) in cases {
            let expected = interpreted(code, permissions, BUDGET);
            let mut engines = [
                DbtEngine::new(1024 * 1024).unwrap(),
                DbtEngine::new_with_native_branch_publication(1024 * 1024).unwrap(),
            ];
            let mut memories = [
                link_memory(code, permissions),
                link_memory(code, permissions),
            ];
            for mode in 0..2 {
                for _ in 0..2 {
                    let result = engines[mode].run(&mut link_cpu(), &mut memories[mode], BUDGET);
                    assert_eq!(
                        outcome(result, &memories[mode]),
                        expected,
                        "{name} warmup mode {mode}"
                    );
                }
                assert!(engines[mode].link_metrics.links_followed > 0);
            }
            assert_eq!(engines[0].native_branch_publications(), 0);
            assert!(engines[1].native_branch_publications() > 0);
            let before = [engines[0].metrics, engines[1].metrics];
            let followed_before = [
                engines[0].link_metrics.links_followed,
                engines[1].link_metrics.links_followed,
            ];
            let mut samples = [[0u128; SAMPLES]; 2];
            for sample in 0..SAMPLES {
                // Alternate order to reduce systematic warmup and thermal bias.
                for mode in [sample % 2, 1 - sample % 2] {
                    let mut cpu = link_cpu();
                    let started = Instant::now();
                    let result = engines[mode].run(&mut cpu, &mut memories[mode], BUDGET);
                    samples[mode][sample] = started.elapsed().as_nanos();
                    assert_eq!(
                        outcome(result, &memories[mode]),
                        expected,
                        "{name} sample {sample} mode {mode}"
                    );
                }
            }
            for mode in 0..2 {
                samples[mode].sort_unstable();
                let median = samples[mode][SAMPLES / 2];
                let metrics = engines[mode].metrics;
                assert_eq!(
                    metrics.blocks_compiled, before[mode].blocks_compiled,
                    "{name} mode {mode} was not warm"
                );
                println!(
                    "WAVE89C case={name} mode={} steps={} samples={} min_ns={} median_ns={} max_ns={} dispatches={} followed={} publications={}",
                    if mode == 0 { "indirect" } else { "native" },
                    expected.instructions_executed,
                    SAMPLES,
                    samples[mode][0],
                    median,
                    samples[mode][SAMPLES - 1],
                    metrics.dbt_dispatches - before[mode].dbt_dispatches,
                    engines[mode].link_metrics.links_followed - followed_before[mode],
                    engines[mode].native_branch_publications()
                );
            }
            println!(
                "WAVE89C case={name} speedup={:.4}x",
                samples[0][SAMPLES / 2] as f64 / samples[1][SAMPLES / 2].max(1) as f64
            );
        }
    }

    #[test]
    fn wave89b_conditional_native_branches_match_interpreter_at_every_budget() {
        let code = WAVE89B_CONDITIONAL;
        let permissions = MemoryPermissions::READ_EXECUTE;
        let mut engine = DbtEngine::new_with_native_branch_publication(1024 * 1024).unwrap();
        let mut memory = link_memory(&code, permissions);
        let warm = engine.run(&mut link_cpu(), &mut memory, 256);
        assert_eq!(outcome(warm, &memory), interpreted(&code, permissions, 256));
        let _ = wave89b_published_words(&engine);
        for budget in 0..=80 {
            let actual = engine.run(&mut link_cpu(), &mut memory, budget);
            assert_eq!(
                outcome(actual, &memory),
                interpreted(&code, permissions, budget),
                "budget {budget}"
            );
        }
        let before = engine.link_metrics.links_followed;
        engine.set_block_linking(false);
        let actual = engine.run(&mut link_cpu(), &mut memory, 256);
        assert_eq!(
            outcome(actual, &memory),
            interpreted(&code, permissions, 256)
        );
        assert_eq!(engine.link_metrics.links_followed, before);
    }

    #[test]
    fn wave89b_conditional_successors_retarget_independently() {
        // Intra-block SMC truncation reshaped this scenario: in writable
        // memory every block is a single instruction, so a conditional
        // multi-slot block cannot exist here — the write-invalidation path
        // below is what remains meaningful, and it is exactly what writable
        // code requires: each rewritten byte must retire the stale
        // translation and produce the correct outcome. Slot-level
        // independence itself is covered in read-execute memory by the
        // sibling wave89 tests.
        let mut code = WAVE89B_CONDITIONAL;
        let permissions = MemoryPermissions::READ_WRITE_EXECUTE;
        let mut engine = DbtEngine::new_with_native_branch_publication(1024 * 1024).unwrap();
        let mut memory = link_memory(&code, permissions);
        let actual = engine.run(&mut link_cpu(), &mut memory, 256);
        assert_eq!(
            outcome(actual, &memory),
            interpreted(&code, permissions, 256)
        );
        let retired = engine.link_metrics.targets_retired;
        for (offset, value) in [(12usize, 9u8), (7, 5)] {
            code[offset] = value;
            memory.write_bytes(ENTRY + offset as u64, &[value]).unwrap();
            let actual = engine.run(&mut link_cpu(), &mut memory, 256);
            assert_eq!(
                outcome(actual, &memory),
                interpreted(&code, permissions, 256),
                "offset {offset}"
            );
        }
        assert!(engine.link_metrics.targets_retired > retired);
    }

    #[test]
    fn wave89_native_branch_retargets_after_guest_source_changes() {
        let rwx = MemoryPermissions::READ_WRITE_EXECUTE;
        // jmp +0; add rax, K; jmp back to the entry.
        let mut code = [0xEB, 0x00, 0x48, 0x83, 0xC0, 1, 0xEB, 0xF8];
        let mut engine = DbtEngine::new_with_native_branch_publication(256 * 1024).unwrap();
        let mut memory = link_memory(&code, rwx);
        for value in [1, 5, 2] {
            code[5] = value;
            memory.write_bytes(ENTRY + 5, &[value]).unwrap();
            let before = engine.native_branch_publications();
            let actual = engine.run(&mut link_cpu(), &mut memory, 300);
            assert_eq!(outcome(actual, &memory), interpreted(&code, rwx, 300));
            assert!(engine.native_branch_publications() > before);
        }
        assert!(engine.link_metrics.targets_retired >= 2);
    }

    #[test]
    fn linked_loop_agrees_with_the_interpreter_and_the_unlinked_dbt() {
        let code = counted_loop(200);
        let engine = agree_three_ways(&code, MemoryPermissions::READ_EXECUTE, 10_000);
        let links = engine.link_metrics;
        // The loop block links to itself once the dispatcher has installed
        // that link: every later iteration but the last two, whose budget
        // or exit leaves through the dispatcher, follows it.
        assert!(links.links_followed >= 190, "{links:?}");
        assert!(links.links_installed >= 1, "{links:?}");
        assert_eq!(engine.metrics.interpreter_fallbacks, 0);
        // Followed links skip the dispatcher, so it entered native code far
        // fewer times than blocks ran.
        assert!(engine.metrics.dbt_dispatches < 20, "{:?}", engine.metrics);
    }

    #[test]
    fn pushfq_and_popfq_run_on_the_dbt_shared_semantics() {
        let mut cpu = link_cpu();
        cpu.flags = RFlags {
            cf: true,
            pf: true,
            af: false,
            zf: true,
            sf: false,
            of: true,
        };
        cpu.df = true;

        // PUSHFQ; POP RAX; HLT. Bit 1 and the six modelled status flags plus
        // DF are visible in the pushed word; unmodelled bits read as zero.
        let push_word = [0x9c, 0x58, 0xf4];
        let expected =
            interpreted_with_cpu(cpu.clone(), &push_word, MemoryPermissions::READ_EXECUTE, 8);
        assert_eq!(expected.final_state.get(Register::Rax), 0xc47);
        for linking in [false, true] {
            let (got, engine) = translated_with_cpu(
                cpu.clone(),
                &push_word,
                MemoryPermissions::READ_EXECUTE,
                8,
                linking,
            );
            assert_eq!(got, expected, "PUSHFQ with linking {linking}");
            assert_eq!(engine.metrics.interpreter_fallbacks, 1);
        }

        // PUSHFQ; POPFQ; HLT. The modelled status flags and DF round-trip, and
        // neither the stack pointer nor any other guest register changes.
        let round_trip = [0x9c, 0x9d, 0xf4];
        let expected =
            interpreted_with_cpu(cpu.clone(), &round_trip, MemoryPermissions::READ_EXECUTE, 8);
        assert_eq!(expected.final_state.flags, cpu.flags);
        assert_eq!(expected.final_state.df, cpu.df);
        assert_eq!(
            expected.final_state.get(Register::Rsp),
            cpu.get(Register::Rsp)
        );
        for linking in [false, true] {
            let (got, engine) = translated_with_cpu(
                cpu.clone(),
                &round_trip,
                MemoryPermissions::READ_EXECUTE,
                8,
                linking,
            );
            assert_eq!(got, expected, "POPFQ with linking {linking}");
            assert_eq!(engine.metrics.interpreter_fallbacks, 2);
        }
    }

    #[test]
    fn a_faulting_popfq_keeps_the_flags_of_the_previous_instruction() {
        // ADD EAX, EAX; POPFQ; HLT with RSP unmapped. POPFQ writes every
        // status flag, but it faults before writing any, so the flags ADD
        // produced must still be stored when the block stops.
        let mut cpu = link_cpu();
        cpu.set(Register::Rax, 0x8000_0000);
        cpu.set(Register::Rsp, 0x4000_0000);
        let code = [0x01, 0xc0, 0x9d, 0xf4];
        let expected = interpreted_with_cpu(cpu.clone(), &code, MemoryPermissions::READ_EXECUTE, 8);
        assert_eq!(
            expected.exit_reason,
            ExitReason::MemoryFault(MemoryError::UnmappedAddress(0x4000_0000))
        );
        assert_eq!(expected.final_state.rip, ENTRY + 2);
        assert_eq!(
            expected.final_state.get(Register::Rsp),
            cpu.get(Register::Rsp)
        );
        assert_eq!(expected.final_state.get(Register::Rax), 0);
        assert_eq!(
            expected.final_state.flags,
            RFlags {
                cf: true,
                pf: true,
                af: false,
                zf: true,
                sf: false,
                of: true,
            }
        );
        for linking in [false, true] {
            let (got, _) = translated_with_cpu(
                cpu.clone(),
                &code,
                MemoryPermissions::READ_EXECUTE,
                8,
                linking,
            );
            assert_eq!(got, expected, "POPFQ fault with linking {linking}");
        }
    }

    #[test]
    fn links_respect_every_exact_budget() {
        let code = counted_loop(30);
        let total = 2 + 3 * 30 + 1;
        for budget in 0..=total + 3 {
            let engine = agree_three_ways(&code, MemoryPermissions::READ_EXECUTE, budget);
            if budget > 48 {
                assert!(engine.link_metrics.links_followed > 0, "budget {budget}");
            }
        }
    }

    #[test]
    fn a_run_cut_by_the_budget_resumes_to_the_uncut_result() {
        let code = counted_loop(30);
        let mut memory = link_memory(&code, MemoryPermissions::READ_EXECUTE);
        let mut engine = DbtEngine::new(256 * 1024).unwrap();
        let whole = engine.run(&mut link_cpu(), &mut memory, 1_000);
        assert_eq!(whole.exit_reason, ExitReason::Halt);
        for cut in [1, 15, 16, 17, 31, 32, 33, 50, 64, 80] {
            let mut cpu = link_cpu();
            let first = engine.run(&mut cpu, &mut memory, cut);
            assert_eq!(first.exit_reason, ExitReason::StepLimitExceeded);
            assert_eq!(first.instructions_executed, cut);
            let rest = engine.run(&mut cpu, &mut memory, 1_000);
            assert_eq!(rest.exit_reason, ExitReason::Halt);
            assert_eq!(
                cut + rest.instructions_executed,
                whole.instructions_executed
            );
            assert_eq!(rest.final_state, whole.final_state);
        }
        assert!(engine.link_metrics.links_followed > 0);
    }

    #[test]
    fn linked_slices_stop_where_unlinked_slices_stop() {
        let code = counted_loop(30);
        for budget in 1..=100 {
            let mut results = [true, false].map(|linking| {
                let mut memory = link_memory(&code, MemoryPermissions::READ_EXECUTE);
                let mut engine = DbtEngine::new(256 * 1024).unwrap();
                engine.set_block_linking(linking);
                let result = engine.run_slice(&mut link_cpu(), &mut memory, budget);
                assert!(result.instructions_executed < budget + MAX_BLOCK_INSTRUCTIONS);
                (outcome(result, &memory), engine.link_metrics.links_followed)
            });
            assert_eq!(results[1].1, 0);
            // The loop block's link to itself is installed when the
            // dispatcher selects that block again, on the third pass, and
            // followed at its end, 5 + 3 + 3 instructions in.
            if budget > 11 {
                assert!(results[0].1 > 0, "budget {budget}");
            }
            results[0].1 = 0;
            assert_eq!(results[0], results[1], "budget {budget}");
        }
    }

    #[test]
    fn static_successors_cover_quota_jumps_calls_and_both_branch_sides() {
        fn successors(code: &[u8]) -> Vec<u64> {
            let fetch = |address: u64| {
                let offset = address.wrapping_sub(ENTRY) as usize;
                code.get(offset)
                    .copied()
                    .ok_or(MemoryError::UnmappedAddress(address))
            };
            let insn = decode(ENTRY, fetch).unwrap();
            let (successors, count) = static_successors(&[insn], insn.next_rip());
            successors[..count].to_vec()
        }
        let next = |len: u64| ENTRY + len;
        assert_eq!(successors(&[0x48, 0x83, 0xC0, 0x01]), [next(4)]); // add rax, 1
        assert_eq!(successors(&[0xEB, 0x10]), [next(2) + 0x10]); // jmp +16
        assert_eq!(successors(&[0x75, 0xF0]), [next(2) - 0x10, next(2)]); // jnz -16
        assert_eq!(successors(&[0x74, 0x00]), [next(2)]); // jz to the next insn
        assert_eq!(successors(&[0xE8, 0x20, 0, 0, 0]), [next(5) + 0x20]); // call +32
        assert!(successors(&[0xC3]).is_empty()); // ret
        assert!(successors(&[0xFF, 0xE0]).is_empty()); // jmp rax
        assert!(successors(&[0xFF, 0xD0]).is_empty()); // call rax
        assert!(successors(&[0xF4]).is_empty()); // hlt
    }

    #[test]
    fn quota_fallthrough_and_relative_calls_are_linked() {
        // mov ecx, 5
        // L: add rax, 1 (20 times; the loop body spans a block quota)
        //    call F; sub rcx, 1; jnz L; hlt
        // F: add rbx, 2; ret
        let mut code = vec![0xB9, 5, 0, 0, 0];
        let head = ENTRY + code.len() as u64;
        for _ in 0..20 {
            code.extend_from_slice(&[0x48, 0x83, 0xC0, 0x01]);
        }
        let call = code.len();
        code.extend_from_slice(&[0xE8, 0, 0, 0, 0, 0x48, 0x83, 0xE9, 0x01, 0x75]);
        let jnz_next = ENTRY + code.len() as u64 + 1;
        code.push(rel8(jnz_next, head));
        code.push(0xF4);
        let function = code.len() as u32;
        code[call + 1..call + 5].copy_from_slice(&(function - (call as u32 + 5)).to_le_bytes());
        code.extend_from_slice(&[0x48, 0x83, 0xC3, 0x02, 0xC3]);

        let engine = agree_three_ways(&code, MemoryPermissions::READ_EXECUTE, 10_000);
        let expected = interpreted(&code, MemoryPermissions::READ_EXECUTE, 10_000);
        assert_eq!(expected.final_state.get(Register::Rax), 100);
        assert_eq!(expected.final_state.get(Register::Rbx), 10);
        // From the third iteration on, the quota fallthrough, the call and
        // the taken branch each follow a link; RET returns through the
        // dispatcher.
        assert!(
            engine.link_metrics.links_followed >= 9,
            "{:?}",
            engine.link_metrics
        );
    }

    #[test]
    fn stack_stores_outside_translated_code_keep_links() {
        // mov ecx, 10; L: push rcx; pop rbx; add rax, rbx; sub rcx, 1; jnz L; hlt
        let mut code = vec![0xB9, 10, 0, 0, 0];
        let head = ENTRY + code.len() as u64;
        code.extend_from_slice(&[0x51, 0x5B, 0x48, 0x01, 0xD8, 0x48, 0x83, 0xE9, 0x01, 0x75]);
        let next = ENTRY + code.len() as u64 + 1;
        code.push(rel8(next, head));
        code.push(0xF4);
        let engine = agree_three_ways(&code, MemoryPermissions::READ_EXECUTE, 1_000);
        // The first pass runs in the entry block, the second installs the
        // loop block's link to itself, and passes 4 to 10 enter through it.
        assert_eq!(
            engine.link_metrics.links_followed, 7,
            "{:?}",
            engine.link_metrics
        );
    }

    /// A second code page above the stack, so the hull of all translated
    /// code spans the stack once both regions are cached.
    const UPPER_CODE: u64 = 0x4_0000;

    /// [`link_memory`] plus `upper` mapped at [`UPPER_CODE`].
    fn split_code_memory(code: &[u8], upper: &[u8], permissions: MemoryPermissions) -> GuestMemory {
        let mut memory = link_memory(code, permissions);
        memory
            .map_region_with_data(UPPER_CODE, upper.len(), permissions, upper)
            .unwrap();
        memory
    }

    /// `rel32` from the end of an instruction at `next` to `target`.
    fn rel32(next: u64, target: u64) -> [u8; 4] {
        let offset = i32::try_from(target.wrapping_sub(next) as i64).unwrap();
        offset.to_le_bytes()
    }

    /// Run `code` and `upper` on the interpreter and twice on one DBT engine,
    /// each time in fresh guest memory, and return the engine's link counters
    /// for the cold and the warm run.
    fn cold_and_warm(
        code: &[u8],
        upper: &[u8],
        permissions: MemoryPermissions,
    ) -> (Outcome, LinkMetrics, LinkMetrics) {
        let mut memory = split_code_memory(code, upper, permissions);
        let result = crate::cpu::Interpreter::new(link_cpu(), &mut memory, 10_000).run();
        let expected = outcome(result, &memory);
        let mut engine = DbtEngine::new(256 * 1024).unwrap();
        let mut runs = Vec::new();
        for run in ["cold", "warm"] {
            let before = engine.link_metrics;
            let mut memory = split_code_memory(code, upper, permissions);
            let result = engine.run(&mut link_cpu(), &mut memory, 10_000);
            assert_eq!(outcome(result, &memory), expected, "{run} DBT run");
            let after = engine.link_metrics;
            runs.push(LinkMetrics {
                links_installed: after.links_installed - before.links_installed,
                links_followed: after.links_followed - before.links_followed,
                flag_spills_elided: after.flag_spills_elided - before.flag_spills_elided,
                link_fallbacks: after.link_fallbacks - before.link_fallbacks,
                epochs: after.epochs - before.epochs,
                targets_retired: after.targets_retired - before.targets_retired,
                bytes_verified: after.bytes_verified - before.bytes_verified,
            });
        }
        (expected, runs[0], runs[1])
    }

    #[test]
    fn a_warm_engine_keeps_links_when_code_lies_on_both_sides_of_the_stack() {
        // mov ecx, 10; L: push rcx; pop rbx; add rax, rbx; sub rcx, 1; jnz L
        // jmp UPPER; UPPER: hlt. Once UPPER is cached, the hull of all
        // translated code covers the stack between the two regions (#1666).
        let mut code = vec![0xB9, 10, 0, 0, 0];
        let head = ENTRY + code.len() as u64;
        code.extend_from_slice(&[0x51, 0x5B, 0x48, 0x01, 0xD8, 0x48, 0x83, 0xE9, 0x01, 0x75]);
        let next = ENTRY + code.len() as u64 + 1;
        code.push(rel8(next, head));
        code.push(0xE9);
        let next = ENTRY + code.len() as u64 + 4;
        code.extend_from_slice(&rel32(next, UPPER_CODE));

        let (expected, cold, warm) = cold_and_warm(&code, &[0xF4], MemoryPermissions::READ_EXECUTE);
        assert_eq!(expected.final_state.get(Register::Rax), 55);
        assert_eq!(expected.exit_reason, ExitReason::Halt);
        assert!(cold.links_followed >= 7, "cold {cold:?}");
        // Stack stores do not touch a translated page, so the warm run
        // follows at least the links the cold run followed.
        assert!(
            warm.links_followed >= cold.links_followed,
            "cold {cold:?}, warm {warm:?}"
        );
        assert!(warm.epochs <= cold.epochs, "cold {cold:?}, warm {warm:?}");
    }

    #[test]
    fn a_warm_engine_retranslates_code_stored_on_a_page_above_the_stack() {
        // mov ecx, 4; mov edi, UPPER + 3; xor eax, eax
        // L: call UPPER; mov [rdi], cl; sub rcx, 1; jnz L; hlt
        // UPPER: add rax, imm8; ret
        // Each pass rewrites the immediate the next call adds.
        let mut code = vec![0xB9, 4, 0, 0, 0, 0xBF];
        code.extend_from_slice(&((UPPER_CODE + 3) as u32).to_le_bytes());
        code.extend_from_slice(&[0x31, 0xC0]);
        let head = ENTRY + code.len() as u64;
        code.push(0xE8);
        let next = ENTRY + code.len() as u64 + 4;
        code.extend_from_slice(&rel32(next, UPPER_CODE));
        code.extend_from_slice(&[0x88, 0x0F, 0x48, 0x83, 0xE9, 0x01, 0x75]);
        let next = ENTRY + code.len() as u64 + 1;
        code.push(rel8(next, head));
        code.push(0xF4);
        let upper = [0x48, 0x83, 0xC0, 0x01, 0xC3];

        let (expected, cold, warm) =
            cold_and_warm(&code, &upper, MemoryPermissions::READ_WRITE_EXECUTE);
        // 1 + 4 + 3 + 2: every call used the immediate the previous pass wrote.
        assert_eq!(expected.final_state.get(Register::Rax), 10);
        assert!(cold.targets_retired >= 2, "cold {cold:?}");
        assert!(warm.targets_retired >= 2, "warm {warm:?}");
    }

    #[test]
    fn shared_semantics_without_executable_stores_keeps_chains() {
        // mov ecx, 10; L: xchg rax, rbx; sub rcx, 1; jnz L; hlt. The XCHG
        // runs through the shared semantics, but register-only fallback
        // instructions write no memory, so no mutation epoch moves and the
        // chain survives: invalidation is precise instead of conservative.
        let mut code = vec![0xB9, 10, 0, 0, 0];
        let head = ENTRY + code.len() as u64;
        code.extend_from_slice(&[0x48, 0x93, 0x48, 0x83, 0xE9, 0x01, 0x75]);
        let next = ENTRY + code.len() as u64 + 1;
        code.push(rel8(next, head));
        code.push(0xF4);
        let engine = agree_three_ways(&code, MemoryPermissions::READ_EXECUTE, 1_000);
        assert_eq!(engine.metrics.interpreter_fallbacks, 10);
        assert!(engine.link_metrics.links_followed > 0);
    }

    #[test]
    fn store_into_a_linked_block_is_translated_again() {
        // mov ecx, 4; mov edi, IMM; xor eax, eax
        // B: add rax, imm8 (at IMM); jmp C
        // C: mov [rdi], cl; sub rcx, 1; jnz B; hlt
        // Each pass rewrites B's immediate with the counter, then branches
        // back to B, which the dispatcher verified in the current epoch.
        let b = ENTRY + 12;
        let mut code = vec![0xB9, 4, 0, 0, 0, 0xBF];
        code.extend_from_slice(&((b + 3) as u32).to_le_bytes());
        code.extend_from_slice(&[0x31, 0xC0, 0x48, 0x83, 0xC0, 0x01, 0xEB, 0x00]);
        code.extend_from_slice(&[0x88, 0x0F, 0x48, 0x83, 0xE9, 0x01, 0x75]);
        let next = ENTRY + code.len() as u64 + 1;
        code.push(rel8(next, b));
        code.push(0xF4);

        let rwx = MemoryPermissions::READ_WRITE_EXECUTE;
        let engine = agree_three_ways(&code, rwx, 1_000);
        let expected = interpreted(&code, rwx, 1_000);
        // 1 + 4 + 3 + 2: every pass used the immediate the previous one wrote.
        assert_eq!(expected.final_state.get(Register::Rax), 10);
        assert!(
            engine.link_metrics.targets_retired >= 2,
            "{:?}",
            engine.link_metrics
        );
    }

    #[test]
    fn link_into_another_address_space_is_not_followed() {
        // mov ecx, 10; xor eax, eax; jmp L; L: add rax, K; sub rcx, 1; jnz L; hlt
        let program = |k: u8| {
            let mut code = vec![0xB9, 10, 0, 0, 0, 0x31, 0xC0, 0xEB, 0x00];
            let head = ENTRY + code.len() as u64;
            code.extend_from_slice(&[0x48, 0x83, 0xC0, k, 0x48, 0x83, 0xE9, 0x01, 0x75]);
            let next = ENTRY + code.len() as u64 + 1;
            code.push(rel8(next, head));
            code.push(0xF4);
            code
        };
        let mut engine = DbtEngine::new(256 * 1024).unwrap();
        for k in [1, 5, 1] {
            let code = program(k);
            let mut memory = link_memory(&code, MemoryPermissions::READ_EXECUTE);
            let followed = engine.link_metrics.links_followed;
            let result = engine.run(&mut link_cpu(), &mut memory, 1_000);
            assert_eq!(
                outcome(result, &memory),
                interpreted(&code, MemoryPermissions::READ_EXECUTE, 1_000)
            );
            assert_eq!(memory.read_u8(ENTRY + 12).unwrap(), k);
            assert!(engine.link_metrics.links_followed > followed);
        }
        // The entry block is the same in both programs; its link to the loop
        // block was refused, and the loop block was translated again, twice.
        assert_eq!(engine.link_metrics.targets_retired, 2);
    }

    #[test]
    fn host_write_between_runs_is_seen_through_a_link() {
        // mov ecx, 50; A: add rax, 1; jmp B; B: add rbx, K; sub rcx, 1; jnz A; hlt
        let code = [
            0xB9, 50, 0, 0, 0, // mov ecx, 50
            0x48, 0x83, 0xC0, 0x01, // A: add rax, 1
            0xEB, 0x00, // jmp B
            0x48, 0x83, 0xC3, 0x02, // B: add rbx, K
            0x48, 0x83, 0xE9, 0x01, // sub rcx, 1
            0x75, 0xF0, // jnz A
            0xF4, // hlt
        ];
        let immediate = ENTRY + 14;
        let rwx = MemoryPermissions::READ_WRITE_EXECUTE;
        // 3 entry instructions, then B and 10 passes of A and B: the run
        // stops at A, whose full block links to B.
        let cut = 3 + 3 + 10 * 5;

        let mut memory = link_memory(&code, rwx);
        let first = crate::cpu::Interpreter::new(link_cpu(), &mut memory, cut).run();
        memory.write_bytes(immediate, &[7]).unwrap();
        let second = crate::cpu::Interpreter::new(first.final_state, &mut memory, 1_000).run();
        let expected = outcome(second, &memory);

        let mut memory = link_memory(&code, rwx);
        let mut engine = DbtEngine::new(256 * 1024).unwrap();
        let mut cpu = link_cpu();
        let first = engine.run(&mut cpu, &mut memory, cut);
        assert_eq!(first.exit_reason, ExitReason::StepLimitExceeded);
        assert_eq!(cpu.rip, ENTRY + 5);
        assert!(engine.link_metrics.links_followed > 0);
        // The host rewrites B while the engine is between runs.
        memory.write_bytes(immediate, &[7]).unwrap();
        let second = engine.run(&mut cpu, &mut memory, 1_000);
        assert_eq!(outcome(second, &memory), expected);
        assert_eq!(engine.link_metrics.targets_retired, 1);
    }

    #[test]
    fn parallel_workers_link_with_epoch_verification_only() {
        let mut template = DbtEngine::new(256 * 1024).unwrap();
        template.set_block_linking(true);
        template.native_branch_publication = true;
        template.dynamic_link_prediction = true;
        template.return_stack_prediction = true;
        template.rip_hash_prediction = true;
        let worker = template.new_parallel_worker().unwrap();
        // Direct links are safe across workers because every transfer
        // reverifies the target against the address space's live mutation
        // epoch. The indirect-target prediction surfaces stay off: they are
        // unmeasured speculation in parallel mode.
        assert!(worker.links_enabled());
        assert!(!worker.native_branch_publication);
        assert!(!worker.dynamic_link_prediction);
        assert!(!worker.return_stack_prediction);
        assert!(!worker.rip_hash_prediction);
    }

    #[test]
    fn service_registered_at_a_linked_target_runs() {
        // mov ecx, 3; L: add rax, 1; jmp S; S: sub rcx, 1; jnz L; hlt
        let code = [
            0xB9, 3, 0, 0, 0, // mov ecx, 3
            0x48, 0x83, 0xC0, 0x01, // L: add rax, 1
            0xEB, 0x00, // jmp S
            0x48, 0x83, 0xE9, 0x01, // S: sub rcx, 1
            0x75, 0xF4, // jnz L
            0xF4, // hlt
        ];
        let service = ENTRY + 11;
        let hlt = ENTRY + 17;
        let mut memory = link_memory(&code, MemoryPermissions::READ_EXECUTE);
        let mut engine = DbtEngine::new(256 * 1024).unwrap();
        let first = engine.run(&mut link_cpu(), &mut memory, 1_000);
        assert_eq!(first.final_state.get(Register::Rax), 3);
        assert!(engine.link_metrics.links_followed > 0);

        engine.register_service(service, move |cpu, _| {
            cpu.set(Register::Rbx, 0x5E);
            cpu.rip = hlt;
            Ok(())
        });
        let second = engine.run(&mut link_cpu(), &mut memory, 1_000);
        assert_eq!(second.exit_reason, ExitReason::Halt);
        assert_eq!(second.final_state.get(Register::Rax), 1);
        assert_eq!(second.final_state.get(Register::Rbx), 0x5E);
        assert_eq!(engine.metrics.service_calls, 1);
    }

    #[test]
    fn service_that_rewrites_code_ends_the_epoch() {
        // mov ecx, 5; B: add rbx, K; call SVC; R: sub rcx, 1; jnz B; hlt.
        // The service returns to R and increments K, the immediate of B,
        // which R's link enters next.
        const SERVICE: u64 = 0x1100;
        let mut code = vec![0xB9, 5, 0, 0, 0, 0x48, 0x83, 0xC3, 0x01, 0xE8];
        let call_next = ENTRY + code.len() as u64 + 4;
        code.extend_from_slice(&(SERVICE.wrapping_sub(call_next) as u32).to_le_bytes());
        code.extend_from_slice(&[0x48, 0x83, 0xE9, 0x01, 0x75]);
        let next = ENTRY + code.len() as u64 + 1;
        code.push(rel8(next, ENTRY + 5));
        code.push(0xF4);
        let immediate = ENTRY + 8;

        for linking in [true, false] {
            let mut memory = link_memory(&code, MemoryPermissions::READ_WRITE_EXECUTE);
            let mut engine = DbtEngine::new(256 * 1024).unwrap();
            engine.set_block_linking(linking);
            engine.register_service(SERVICE, move |cpu, memory| {
                let rsp = cpu.get(Register::Rsp);
                cpu.rip = memory.read_u64(rsp).map_err(ExitReason::MemoryFault)?;
                cpu.set(Register::Rsp, rsp + 8);
                let k = memory.read_u8(immediate).map_err(ExitReason::MemoryFault)?;
                memory
                    .write_bytes(immediate, &[k + 1])
                    .map_err(ExitReason::MemoryFault)?;
                Ok(())
            });
            let result = engine.run(&mut link_cpu(), &mut memory, 1_000);
            assert_eq!(result.exit_reason, ExitReason::Halt);
            // 1 + 2 + 3 + 4 + 5: every pass saw the immediate the service wrote.
            assert_eq!(
                result.final_state.get(Register::Rbx),
                15,
                "linking {linking}"
            );
            assert_eq!(engine.metrics.service_calls, 5);
        }
    }

    #[test]
    fn fault_inside_a_chain_reports_the_completed_instructions() {
        // mov esi, LINK_DATA; L: mov rax, [rsi]; add rsi, 8; jmp L. The ninth
        // load leaves the data region.
        let code = [
            0xBE, 0x00, 0x80, 0x00, 0x00, // mov esi, 0x8000
            0x48, 0x8B, 0x06, // L: mov rax, [rsi]
            0x48, 0x83, 0xC6, 0x08, // add rsi, 8
            0xEB, 0xF7, // jmp L
        ];
        let engine = agree_three_ways(&code, MemoryPermissions::READ_EXECUTE, 1_000);
        let expected = interpreted(&code, MemoryPermissions::READ_EXECUTE, 1_000);
        assert!(matches!(expected.exit_reason, ExitReason::MemoryFault(_)));
        assert_eq!(expected.instructions_executed, 1 + 8 * 3);
        assert_eq!(expected.final_state.rip, ENTRY + 5);
        assert!(
            engine.link_metrics.links_followed >= 6,
            "{:?}",
            engine.link_metrics
        );
    }

    #[test]
    fn retranslation_does_not_rewrite_emitted_code() {
        // Linking only writes host data: a warm run emits nothing and keeps
        // the code cache's committed size.
        let code = counted_loop(50);
        let mut memory = link_memory(&code, MemoryPermissions::READ_EXECUTE);
        let mut engine = DbtEngine::new(256 * 1024).unwrap();
        engine.run(&mut link_cpu(), &mut memory, 1_000);
        let (used, emitted) = (engine.jit.used(), engine.metrics.native_bytes_emitted);
        let followed = engine.link_metrics.links_followed;
        engine.run(&mut link_cpu(), &mut memory, 1_000);
        assert_eq!(engine.jit.used(), used);
        assert_eq!(engine.metrics.native_bytes_emitted, emitted);
        assert!(engine.link_metrics.links_followed > followed);
    }

    /// Legacy and VEX RIP-relative operands must both use the end of their own
    /// instruction. The four displacements below are derived from each
    /// instruction's byte length, not copied from the emitter:
    ///
    /// - `mov rax, [rip-0x807]` at 0x1000 ends at 0x1007 and loads 0x0800.
    /// - `mov [rip+0xffa], rbx` at 0x1007 ends at 0x100e and stores 0x2008.
    /// - `vmovaps ymm1, [rip-0x816]` at 0x100e ends at 0x1016 and loads 0x0800.
    /// - `vmovaps [rip+0x7e2], ymm0` at 0x1016 ends at 0x101e and stores 0x1800.
    ///
    /// The load region is 32-byte aligned and the legacy store region is
    /// 8-byte aligned, so a miscomputed end RIP would fault or read the wrong
    /// bytes instead of silently passing.
    #[test]
    fn rip_relative_legacy_and_vex_operands_use_instruction_end() {
        const CODE: [u8; 31] = [
            0x48, 0x8B, 0x05, 0xF9, 0xF7, 0xFF, 0xFF, // mov rax, [rip-0x807]
            0x48, 0x89, 0x1D, 0xFA, 0x0F, 0x00, 0x00, // mov [rip+0xffa], rbx
            0xC5, 0xFC, 0x28, 0x0D, 0xEA, 0xF7, 0xFF, 0xFF, // vmovaps ymm1, [rip-0x816]
            0xC5, 0xFC, 0x29, 0x05, 0xE2, 0x07, 0x00, 0x00, // vmovaps [rip+0x7e2], ymm0
            0xF4, // hlt
        ];
        const LOAD: u64 = 0x0800;
        const LEGACY_STORE: u64 = 0x2008;
        const VEX_STORE: u64 = 0x1800;
        const STORED: u64 = 0xAABB_CCDD_EEFF_0011;
        const SEED: [u64; 4] = [
            0x0807_0605_0403_0201,
            0x100F_0E0D_0C0B_0A09,
            0x1817_1615_1413_1211,
            0x201F_1E1D_1C1B_1A19,
        ];
        const STORE_WORDS: [u64; 4] = [
            0xA0A1_A2A3_A4A5_A6A7,
            0xB0B1_B2B3_B4B5_B6B7,
            0xC0C1_C2C3_C4C5_C6C7,
            0xD0D1_D2D3_D4D5_D6D7,
        ];
        let seed_vector = [
            u128::from(SEED[0]) | u128::from(SEED[1]) << 64,
            u128::from(SEED[2]) | u128::from(SEED[3]) << 64,
        ];
        let store_vector = [
            u128::from(STORE_WORDS[0]) | u128::from(STORE_WORDS[1]) << 64,
            u128::from(STORE_WORDS[2]) | u128::from(STORE_WORDS[3]) << 64,
        ];
        let store_bytes: Vec<u8> = STORE_WORDS.iter().flat_map(|w| w.to_le_bytes()).collect();

        let setup = |cpu: &mut CpuState, memory: &mut GuestMemory| {
            cpu.set(Register::Rbx, STORED);
            cpu.xmm[0] = store_vector[0];
            cpu.ymm_high[0] = store_vector[1];
            cpu.xmm[1] = u128::MAX;
            cpu.ymm_high[1] = u128::MAX;
            for base in [LOAD, VEX_STORE, LEGACY_STORE & !7] {
                memory
                    .map_region(base, 0x100, MemoryPermissions::READ_WRITE)
                    .unwrap();
            }
            for (index, word) in SEED.iter().enumerate() {
                memory.write_u64(LOAD + index as u64 * 8, *word).unwrap();
            }
        };
        let check = |state: &CpuState, memory: &GuestMemory, path: &str| {
            assert_eq!(state.get(Register::Rax), SEED[0], "{path}: legacy load");
            assert_eq!(state.get(Register::Rbx), STORED, "{path}: store source");
            assert_eq!(state.xmm[0], store_vector[0], "{path}: YMM0 low");
            assert_eq!(state.ymm_high[0], store_vector[1], "{path}: YMM0 high");
            assert_eq!(state.xmm[1], seed_vector[0], "{path}: VEX load low");
            assert_eq!(state.ymm_high[1], seed_vector[1], "{path}: VEX load high");
            assert_eq!(
                memory.read_u64(LEGACY_STORE).unwrap(),
                STORED,
                "{path}: legacy store"
            );
            assert_eq!(
                region_bytes(memory, VEX_STORE, 32),
                store_bytes,
                "{path}: VEX store"
            );
        };

        let (mut engine, mut native_cpu, mut native_memory) = fixture(&CODE);
        setup(&mut native_cpu, &mut native_memory);
        let native = engine.run(&mut native_cpu, &mut native_memory, 16);
        assert_eq!(native.exit_reason, ExitReason::Halt);
        check(&native.final_state, &native_memory, "native DBT");

        let (_, mut interpreted_cpu, mut interpreted_memory) = fixture(&CODE);
        setup(&mut interpreted_cpu, &mut interpreted_memory);
        let interpreted =
            crate::cpu::Interpreter::new(interpreted_cpu, &mut interpreted_memory, 16).run();
        assert_eq!(interpreted.exit_reason, ExitReason::Halt);
        assert_eq!(interpreted.final_state, native.final_state);
        check(&interpreted.final_state, &interpreted_memory, "interpreter");

        for base in [LOAD, VEX_STORE, LEGACY_STORE & !7] {
            assert_eq!(
                region_bytes(&native_memory, base, 0x100),
                region_bytes(&interpreted_memory, base, 0x100),
                "RIP-relative data region at {base:#x}"
            );
        }
    }
}
