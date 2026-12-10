// SPDX-License-Identifier: GPL-3.0-or-later

//! Binding-aware, allocation-free cache keys and descriptor dirty tracking.
//!
//! Pipeline caches must distinguish shader identity, compile specialization,
//! validation mode and the active binding layout, while ignoring the values of
//! individual descriptor slots. This module provides:
//!
//! - a streaming 64-bit FNV-1a hash with a published SplitMix64 finalizer;
//! - [`ShaderIdentity`], which hashes a source string and entry name together
//!   with their lengths;
//! - [`BindingLayout`], an exact bitmask of active buffer, texture and sampler
//!   slots;
//! - [`Specialization`], the compile-option and validation flags that change a
//!   pipeline;
//! - [`PipelineKey`], the combination used by the compute and render caches;
//! - [`BindingTable`], a bounded descriptor table with per-slot dirty bits and
//!   a layout generation that changes only when the active slot set changes.
//!
//! The hash constants are published FNV-1a and SplitMix64 constants; the
//! implementation is original and reads no external emulator source. Keys
//! store exact lengths and layouts, and caches additionally compare exact
//! source text, so a hash collision cannot return a wrong pipeline.

use crate::compute::MetalError;

/// Maximum binding slot index supported by [`BindingLayout`] and [`BindingTable`].
pub const MAX_BINDING_SLOTS: usize = 64;

/// Published FNV-1a 64-bit offset basis.
const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
/// Published FNV-1a 64-bit prime.
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Streaming FNV-1a hash with a SplitMix64-style finalizer.
#[derive(Clone, Copy, Debug)]
pub struct FastHasher {
    state: u64,
}

impl Default for FastHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl FastHasher {
    /// Start a new hash.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: FNV_OFFSET_BASIS,
        }
    }

    /// Hash one byte.
    pub fn write_u8(&mut self, value: u8) {
        self.state = (self.state ^ u64::from(value)).wrapping_mul(FNV_PRIME);
    }

    /// Hash a byte slice.
    pub fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u8(byte);
        }
    }

    /// Hash a little-endian 32-bit word.
    pub fn write_u32(&mut self, value: u32) {
        self.write(&value.to_le_bytes());
    }

    /// Hash a little-endian 64-bit word.
    pub fn write_u64(&mut self, value: u64) {
        self.write(&value.to_le_bytes());
    }

    /// Hash a `usize` as a little-endian 64-bit word.
    pub fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }

    /// Finish with the published SplitMix64 finalizer so every input bit
    /// influences the low bits.
    #[must_use]
    pub fn finish(self) -> u64 {
        let mut mixed = self.state;
        mixed ^= mixed >> 30;
        mixed = mixed.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed ^= mixed >> 27;
        mixed = mixed.wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }
}

/// Hash a byte slice in one call.
#[must_use]
pub fn fast_hash(bytes: &[u8]) -> u64 {
    let mut hasher = FastHasher::new();
    hasher.write(bytes);
    hasher.finish()
}

/// Identity of one shader source and entry point.
///
/// Lengths are stored alongside the hashes so that caches can reject a
/// length mismatch before consulting retained text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShaderIdentity {
    pub source_hash: u64,
    pub source_len: u64,
    pub entry_hash: u64,
    pub entry_len: u64,
}

impl ShaderIdentity {
    /// Hash a source string and entry name without allocating.
    #[must_use]
    pub fn new(source: &str, entry: &str) -> Self {
        let mut hasher = FastHasher::new();
        hasher.write(source.as_bytes());
        hasher.write_u8(0);
        hasher.write(entry.as_bytes());
        let combined = hasher.finish();

        let mut entry_hasher = FastHasher::new();
        entry_hasher.write(entry.as_bytes());
        Self {
            source_hash: fast_hash(source.as_bytes()) ^ combined.rotate_left(17),
            source_len: source.len() as u64,
            entry_hash: entry_hasher.finish(),
            entry_len: entry.len() as u64,
        }
    }

    /// Combine a vertex and fragment identity for a render pipeline.
    #[must_use]
    pub fn pair(vertex: Self, fragment: Self) -> u64 {
        Self::chain(&[vertex, fragment])
    }

    /// Combine stage identities in exact order for a multi-stage pipeline.
    #[must_use]
    pub fn chain(stages: &[Self]) -> u64 {
        let mut hasher = FastHasher::new();
        for stage in stages {
            hasher.write_u64(stage.source_hash);
            hasher.write_u64(stage.source_len);
            hasher.write_u64(stage.entry_hash);
            hasher.write_u64(stage.entry_len);
        }
        hasher.finish()
    }
}

/// Active binding slots of one pipeline. Slot values are deliberately absent:
/// changing a bound resource must not change a pipeline key.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BindingLayout {
    buffers: u64,
    textures: u64,
    samplers: u64,
}

impl BindingLayout {
    /// No active bindings.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            buffers: 0,
            textures: 0,
            samplers: 0,
        }
    }

    /// Add a buffer slot.
    ///
    /// # Errors
    ///
    /// Returns an error when `slot` is at or above [`MAX_BINDING_SLOTS`].
    pub fn with_buffer(mut self, slot: usize) -> Result<Self, MetalError> {
        self.add(slot, 1)?;
        Ok(self)
    }

    /// Add a texture slot.
    ///
    /// # Errors
    ///
    /// Returns an error when `slot` is at or above [`MAX_BINDING_SLOTS`].
    pub fn with_texture(mut self, slot: usize) -> Result<Self, MetalError> {
        self.add(slot, 2)?;
        Ok(self)
    }

    /// Add a sampler slot.
    ///
    /// # Errors
    ///
    /// Returns an error when `slot` is at or above [`MAX_BINDING_SLOTS`].
    pub fn with_sampler(mut self, slot: usize) -> Result<Self, MetalError> {
        self.add(slot, 4)?;
        Ok(self)
    }

    fn add(&mut self, slot: usize, kind: u8) -> Result<(), MetalError> {
        if slot >= MAX_BINDING_SLOTS {
            return Err(MetalError::new(
                "binding layout",
                format!("slot {slot} is outside 0..{MAX_BINDING_SLOTS}"),
            ));
        }
        let bit = 1_u64 << slot;
        match kind {
            1 => self.buffers |= bit,
            2 => self.textures |= bit,
            4 => self.samplers |= bit,
            _ => unreachable!("private binding kind"),
        }
        Ok(())
    }

    /// Bitmask of active buffer slots.
    #[must_use]
    pub const fn buffers(&self) -> u64 {
        self.buffers
    }

    /// Bitmask of active texture slots.
    #[must_use]
    pub const fn textures(&self) -> u64 {
        self.textures
    }

    /// Bitmask of active sampler slots.
    #[must_use]
    pub const fn samplers(&self) -> u64 {
        self.samplers
    }

    /// Whether no slot is active.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.buffers == 0 && self.textures == 0 && self.samplers == 0
    }

    /// Hash the layout into a streaming hasher.
    pub fn hash_into(&self, hasher: &mut FastHasher) {
        hasher.write_u64(self.buffers);
        hasher.write_u64(self.textures);
        hasher.write_u64(self.samplers);
    }

    /// Layout of the word-fixture compute ABI: buffers zero and one.
    #[must_use]
    pub fn compute_words() -> Self {
        Self::empty()
            .with_buffer(0)
            .and_then(|layout| layout.with_buffer(1))
            .expect("fixed slots are in range")
    }
}

/// Compile specialization that changes the produced pipeline.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Specialization {
    /// `MTL_SHADER_VALIDATION=1` was active when the pipeline was built.
    pub shader_validation: bool,
    /// Explicit safe math mode (always true for this backend).
    pub math_safe: bool,
    /// Precise floating-point functions (always true for this backend).
    pub precise_functions: bool,
    /// Metal language version, or zero for the default.
    pub language_version: u32,
    /// Hash of preprocessor macro definitions, or zero when none are used.
    pub macro_hash: u64,
}

impl Specialization {
    /// The backend's current fixed compile options.
    #[must_use]
    pub fn current(shader_validation: bool) -> Self {
        Self {
            shader_validation,
            math_safe: true,
            precise_functions: true,
            language_version: 0,
            macro_hash: 0,
        }
    }

    fn hash_into(&self, hasher: &mut FastHasher) {
        hasher.write_u8(u8::from(self.shader_validation));
        hasher.write_u8(u8::from(self.math_safe));
        hasher.write_u8(u8::from(self.precise_functions));
        hasher.write_u32(self.language_version);
        hasher.write_u64(self.macro_hash);
    }
}

/// Attachment description of a render pipeline.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AttachmentKey {
    /// Pixel format identifiers of active color attachments, in slot order.
    pub color_formats: [u16; 4],
    /// Number of used color slots.
    pub color_count: u8,
    /// Depth attachment format, or zero when absent.
    pub depth_format: u16,
    /// Sample count.
    pub sample_count: u8,
    /// Zero for the default attachment state; otherwise an exact encoding of
    /// the write mask and blend equation.
    pub blend: u64,
}

impl AttachmentKey {
    fn hash_into(&self, hasher: &mut FastHasher) {
        for format in self.color_formats {
            hasher.write_u32(u32::from(format));
        }
        hasher.write_u8(self.color_count);
        hasher.write_u32(u32::from(self.depth_format));
        hasher.write_u8(self.sample_count);
        hasher.write_u64(self.blend);
    }
}

/// Full identity of a cached pipeline.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PipelineKey {
    /// Hash of the shader identity (for render pipelines, vertex and fragment).
    pub shader_hash: u64,
    /// Exact source/entry lengths of the shader identity inputs.
    pub shader_len: u64,
    /// Compile specialization and validation mode.
    pub specialization: Specialization,
    /// Active binding layout.
    pub bindings: BindingLayout,
    /// Render attachment description; default for compute pipelines.
    pub attachments: AttachmentKey,
    /// Additional pipeline-state bits supplied by stage-specific constructors.
    /// Mesh pipelines use this for threadgroup products and payload words.
    pub auxiliary: u64,
    /// Cached combined hash, recomputed by [`Self::hash`].
    hash: u64,
}

impl PipelineKey {
    /// Build a compute-pipeline key.
    #[must_use]
    pub fn compute(
        identity: ShaderIdentity,
        specialization: Specialization,
        bindings: BindingLayout,
    ) -> Self {
        Self::new(
            identity.source_hash ^ identity.entry_hash.rotate_left(29),
            identity.source_len ^ identity.entry_len,
            specialization,
            bindings,
            AttachmentKey::default(),
            0,
        )
    }

    /// Build a render-pipeline key from vertex and fragment identities.
    #[must_use]
    pub fn render(
        vertex: (ShaderIdentity, BindingLayout),
        fragment: (ShaderIdentity, BindingLayout),
        specialization: Specialization,
        attachments: AttachmentKey,
    ) -> Self {
        let mut bindings = vertex.1;
        bindings = BindingLayout {
            buffers: bindings.buffers() | fragment.1.buffers(),
            textures: bindings.textures() | fragment.1.textures(),
            samplers: bindings.samplers() | fragment.1.samplers(),
        };
        Self::new(
            ShaderIdentity::pair(vertex.0, fragment.0),
            vertex.0.source_len
                ^ vertex.0.entry_len
                ^ fragment.0.source_len.rotate_left(11)
                ^ fragment.0.entry_len.rotate_left(23),
            specialization,
            bindings,
            attachments,
            0,
        )
    }

    /// Build a mesh-pipeline key from object, mesh and fragment identities.
    #[must_use]
    pub fn mesh(
        object: (ShaderIdentity, BindingLayout),
        mesh: (ShaderIdentity, BindingLayout),
        fragment: (ShaderIdentity, BindingLayout),
        specialization: Specialization,
        attachments: AttachmentKey,
        auxiliary: u64,
    ) -> Self {
        let bindings = BindingLayout {
            buffers: object.1.buffers() | mesh.1.buffers() | fragment.1.buffers(),
            textures: object.1.textures() | mesh.1.textures() | fragment.1.textures(),
            samplers: object.1.samplers() | mesh.1.samplers() | fragment.1.samplers(),
        };
        Self::new(
            ShaderIdentity::chain(&[object.0, mesh.0, fragment.0]),
            object.0.source_len
                ^ object.0.entry_len
                ^ mesh.0.entry_len.rotate_left(11)
                ^ fragment.0.entry_len.rotate_left(23),
            specialization,
            bindings,
            attachments,
            auxiliary,
        )
    }

    fn new(
        shader_hash: u64,
        shader_len: u64,
        specialization: Specialization,
        bindings: BindingLayout,
        attachments: AttachmentKey,
        auxiliary: u64,
    ) -> Self {
        let mut hasher = FastHasher::new();
        hasher.write_u64(shader_hash);
        hasher.write_u64(shader_len);
        specialization.hash_into(&mut hasher);
        bindings.hash_into(&mut hasher);
        attachments.hash_into(&mut hasher);
        hasher.write_u64(auxiliary);
        Self {
            shader_hash,
            shader_len,
            specialization,
            bindings,
            attachments,
            auxiliary,
            hash: hasher.finish(),
        }
    }

    /// Fast combined hash of every key component.
    #[must_use]
    pub const fn hash(&self) -> u64 {
        self.hash
    }
}

/// One descriptor slot value. Values are opaque resource IDs chosen by the
/// caller; the table never dereferences them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct SlotValue {
    kind: u8,
    value: u64,
}

/// Bounded descriptor table with dirty-slot tracking.
///
/// Changing a slot's value marks only that slot dirty. Changing the active slot
/// set (adding, removing or changing a slot kind) increments the layout
/// generation, which is what pipeline and snapshot keys observe.
#[derive(Clone, Debug)]
pub struct BindingTable {
    slots: [Option<SlotValue>; MAX_BINDING_SLOTS],
    dirty: u64,
    layout: BindingLayout,
    layout_generation: u64,
}

impl Default for BindingTable {
    fn default() -> Self {
        Self::new()
    }
}

impl BindingTable {
    /// An empty table.
    #[must_use]
    pub fn new() -> Self {
        Self {
            slots: [None; MAX_BINDING_SLOTS],
            dirty: 0,
            layout: BindingLayout::empty(),
            layout_generation: 0,
        }
    }

    fn kind_bit(kind: BindingKind) -> u8 {
        match kind {
            BindingKind::Buffer => 1,
            BindingKind::Texture => 2,
            BindingKind::Sampler => 4,
        }
    }

    /// Bind a value to a slot. Returns `true` when the stored value changed.
    ///
    /// # Errors
    ///
    /// Returns an error for a slot at or above [`MAX_BINDING_SLOTS`].
    pub fn bind(&mut self, slot: usize, kind: BindingKind, value: u64) -> Result<bool, MetalError> {
        if slot >= MAX_BINDING_SLOTS {
            return Err(MetalError::new(
                "binding table",
                format!("slot {slot} is outside 0..{MAX_BINDING_SLOTS}"),
            ));
        }
        let previous = self.slots[slot];
        let next = SlotValue {
            kind: Self::kind_bit(kind),
            value,
        };
        if previous == Some(next) {
            return Ok(false);
        }
        let layout_changed = previous.is_none_or(|held| held.kind != next.kind);
        self.slots[slot] = Some(next);
        self.dirty |= 1_u64 << slot;
        if layout_changed {
            self.layout = match kind {
                BindingKind::Buffer => self.layout.with_buffer(slot)?,
                BindingKind::Texture => self.layout.with_texture(slot)?,
                BindingKind::Sampler => self.layout.with_sampler(slot)?,
            };
            if previous.is_some() {
                // A kind change leaves both bits set; clear the old kind first.
                self.rebuild_layout();
            }
            self.layout_generation = self.layout_generation.saturating_add(1);
        }
        Ok(true)
    }

    /// Remove a slot. Returns `true` when a value was present.
    ///
    /// # Errors
    ///
    /// Returns an error for a slot at or above [`MAX_BINDING_SLOTS`].
    pub fn unbind(&mut self, slot: usize) -> Result<bool, MetalError> {
        if slot >= MAX_BINDING_SLOTS {
            return Err(MetalError::new(
                "binding table",
                format!("slot {slot} is outside 0..{MAX_BINDING_SLOTS}"),
            ));
        }
        if self.slots[slot].take().is_some() {
            self.dirty |= 1_u64 << slot;
            self.rebuild_layout();
            self.layout_generation = self.layout_generation.saturating_add(1);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Stored value of a slot.
    #[must_use]
    pub fn value(&self, slot: usize) -> Option<u64> {
        self.slots
            .get(slot)
            .and_then(|entry| entry.map(|held| held.value))
    }

    /// Current active binding layout.
    #[must_use]
    pub fn layout(&self) -> BindingLayout {
        self.layout
    }

    /// Increases only when the active slot set or a slot kind changes.
    #[must_use]
    pub fn layout_generation(&self) -> u64 {
        self.layout_generation
    }

    /// Slots whose value changed since the last [`Self::take_dirty`].
    #[must_use]
    pub fn dirty_mask(&self) -> u64 {
        self.dirty
    }

    /// Read and clear the dirty mask.
    pub fn take_dirty(&mut self) -> u64 {
        std::mem::take(&mut self.dirty)
    }

    fn rebuild_layout(&mut self) {
        let mut layout = BindingLayout::empty();
        for (slot, held) in self.slots.iter().enumerate() {
            let Some(held) = held else { continue };
            layout = match held.kind {
                1 => layout.with_buffer(slot),
                2 => layout.with_texture(slot),
                _ => layout.with_sampler(slot),
            }
            .expect("slots are bounded by construction");
        }
        self.layout = layout;
    }
}

/// Kind of one descriptor slot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BindingKind {
    /// Constant or storage buffer.
    Buffer,
    /// Texture.
    Texture,
    /// Sampler state.
    Sampler,
}

#[cfg(test)]
mod tests {
    use super::{
        AttachmentKey, BindingKind, BindingLayout, BindingTable, FastHasher, MAX_BINDING_SLOTS,
        PipelineKey, ShaderIdentity, Specialization, fast_hash,
    };

    fn identity(source: &str, entry: &str) -> ShaderIdentity {
        ShaderIdentity::new(source, entry)
    }

    fn compute_key(
        source: &str,
        entry: &str,
        validation: bool,
        layout: BindingLayout,
    ) -> PipelineKey {
        PipelineKey::compute(
            identity(source, entry),
            Specialization::current(validation),
            layout,
        )
    }

    #[test]
    fn hash_is_stable_and_input_sensitive() {
        assert_eq!(fast_hash(b"xenora"), fast_hash(b"xenora"));
        assert_ne!(fast_hash(b"xenora"), fast_hash(b"xenora "));
        let mut hasher = FastHasher::new();
        hasher.write_u32(1);
        hasher.write_u32(2);
        let mut other = FastHasher::new();
        other.write_u32(2);
        other.write_u32(1);
        assert_ne!(hasher.finish(), other.finish());
    }

    #[test]
    fn identity_separates_source_and_entry_boundaries() {
        // Concatenating the strings differently must not collide by construction.
        let joined = identity("kernel void ab", "c");
        let split = identity("kernel void a", "bc");
        assert_ne!(joined.source_hash, split.source_hash);
        assert_ne!(joined.entry_hash, split.entry_hash);
    }

    #[test]
    fn identical_shaders_produce_equal_keys() {
        let layout = BindingLayout::compute_words();
        assert_eq!(
            compute_key("source", "fixture", false, layout),
            compute_key("source", "fixture", false, layout)
        );
    }

    #[test]
    fn validation_flag_changes_the_key() {
        let layout = BindingLayout::compute_words();
        assert_ne!(
            compute_key("source", "fixture", false, layout),
            compute_key("source", "fixture", true, layout)
        );
    }

    #[test]
    fn active_binding_layout_changes_the_key() {
        let two = BindingLayout::compute_words();
        let three = two.with_buffer(2).expect("slot two");
        assert_ne!(
            compute_key("source", "fixture", false, two),
            compute_key("source", "fixture", false, three)
        );
    }

    #[test]
    fn attachment_layout_changes_a_render_key() {
        let vertex = (
            identity("vs", "vmain"),
            BindingLayout::empty().with_buffer(0).expect("slot"),
        );
        let fragment = (identity("fs", "fmain"), BindingLayout::empty());
        let base = PipelineKey::render(
            vertex,
            fragment,
            Specialization::current(false),
            AttachmentKey {
                color_formats: [80, 0, 0, 0],
                color_count: 1,
                depth_format: 0,
                sample_count: 1,
                blend: 0,
            },
        );
        let changed = PipelineKey::render(
            vertex,
            fragment,
            Specialization::current(false),
            AttachmentKey {
                color_formats: [115, 0, 0, 0],
                color_count: 1,
                depth_format: 0,
                sample_count: 1,
                blend: 0,
            },
        );
        assert_ne!(base, changed);
    }

    #[test]
    fn mutating_an_unrelated_slot_does_not_change_the_layout_generation() {
        let mut table = BindingTable::new();
        table.bind(0, BindingKind::Buffer, 10).expect("slot zero");
        table.bind(1, BindingKind::Buffer, 20).expect("slot one");
        let generation = table.layout_generation();
        assert_eq!(table.take_dirty(), 0b11);

        // Replacing the value in slot one dirties only slot one *and* is an
        // unrelated mutation from slot zero's perspective.
        assert!(table.bind(1, BindingKind::Buffer, 99).expect("rebind"));
        assert_eq!(table.layout_generation(), generation);
        assert_eq!(table.dirty_mask(), 0b10);
        assert_eq!(table.value(0), Some(10));
        assert_eq!(table.value(1), Some(99));
    }

    #[test]
    fn binding_the_same_value_is_not_a_change() {
        let mut table = BindingTable::new();
        table.bind(3, BindingKind::Texture, 7).expect("slot three");
        table.take_dirty();
        assert!(!table.bind(3, BindingKind::Texture, 7).expect("same value"));
        assert_eq!(table.dirty_mask(), 0);
    }

    #[test]
    fn adding_a_slot_changes_layout_and_pipeline_key() {
        let mut table = BindingTable::new();
        table.bind(0, BindingKind::Buffer, 1).expect("slot zero");
        table.take_dirty();
        let before = compute_key("source", "fixture", false, table.layout());
        let generation = table.layout_generation();
        table.bind(2, BindingKind::Texture, 2).expect("slot two");
        let after = compute_key("source", "fixture", false, table.layout());
        assert_ne!(before, after);
        assert!(table.layout_generation() > generation);
        assert_eq!(table.dirty_mask(), 1 << 2);
    }

    #[test]
    fn changing_a_slot_kind_rebuilds_the_layout() {
        let mut table = BindingTable::new();
        table.bind(0, BindingKind::Buffer, 1).expect("buffer");
        assert_eq!(table.layout().buffers(), 1);
        table.bind(0, BindingKind::Texture, 1).expect("texture");
        assert_eq!(table.layout().buffers(), 0);
        assert_eq!(table.layout().textures(), 1);
    }

    #[test]
    fn unbound_slots_do_not_affect_the_layout() {
        let mut table = BindingTable::new();
        table.bind(1, BindingKind::Sampler, 5).expect("sampler");
        table.take_dirty();
        assert!(!table.unbind(2).expect("unbind an empty slot"));
        assert!(table.unbind(1).expect("unbind the sampler"));
        assert!(table.layout().is_empty());
        assert_eq!(table.dirty_mask(), 1 << 1);
    }

    #[test]
    fn out_of_range_slots_are_rejected() {
        assert_eq!(
            BindingLayout::empty()
                .with_buffer(MAX_BINDING_SLOTS)
                .expect_err("out of range")
                .operation,
            "binding layout"
        );
        let mut table = BindingTable::new();
        assert_eq!(
            table
                .bind(MAX_BINDING_SLOTS, BindingKind::Buffer, 1)
                .expect_err("out of range")
                .operation,
            "binding table"
        );
    }
}
