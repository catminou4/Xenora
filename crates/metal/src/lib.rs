//! Bounded execution of trusted Metal compute kernels and render stages.

#[cfg(not(all(target_arch = "aarch64", target_os = "macos")))]
compile_error!("Xenora's Metal backend requires ARM64 macOS");

pub mod d3d9;
pub mod dxbc;

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
mod compute;

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub mod presentation;

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub mod sampler;

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub mod frame;

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub mod raytracing;

pub mod texture_detile;

pub mod texture_pipeline;

pub mod cache_key;

pub use cache_key::{
    AttachmentKey, BindingKind, BindingLayout, BindingTable, FastHasher, MAX_BINDING_SLOTS,
    PipelineKey, ShaderIdentity, Specialization, fast_hash,
};

pub use compute::{
    BlendDraw, BlendFactor, BlendOperation, BlendPass, BlendState, ColorWriteMask,
    ConstantBufferBinding, DepthCompare, DepthDraw, DepthFill, DepthOutput, DepthPass, DepthState,
    DxbcCullMode, GraphicsColorFormat, GraphicsColorTarget, GraphicsPass, GraphicsPassDraw,
    GraphicsPassOutput, GuestBuffer, GuestBufferView, IndexBuffer, IndexedDraw, IndexedPass,
    MAX_TRANSLATED_CONSTANT_BUFFER_BYTES, MAX_TRANSLATED_SCENE_HEIGHT, MAX_TRANSLATED_SCENE_WIDTH,
    MetalBufferStream, MetalComputeBufferLayout, MetalError, MetalRenderFence, MetalResourceStage,
    MetalSamplerBinding, MetalTextureBinding, NativeCompute, PhoenixV366DepthDraw,
    PipelineCacheStats, PreparedBlendAttachment, PreparedComputeBindings, PreparedDepthFormat,
    PreparedPipelineDesc, PreparedRenderPipeline, PreparedRenderTargetFormat, RunProfile,
    Submission, SubmissionGate, TranslatedColorAttachment, TranslatedConstantBuffer,
    TranslatedDepth, TranslatedDepthAttachment, TranslatedIndexedOutput, TranslatedIndexedPass,
    TranslatedIndexedPassOutput, TranslatedIndexedScene, TranslatedLoad, TranslatedSampledTexture,
    TranslatedStencilAttachment, TranslatedStencilFace, TranslatedStencilOperation,
    TranslatedSurfaceBindings, TranslatedSurfaceCache, TranslatedSurfaceCacheStats,
    validate_msl_source,
};

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub use presentation::{
    DEFAULT_PRESENT_HEIGHT, DEFAULT_PRESENT_WIDTH, HIGH_QUALITY_PRESENT_HEIGHT,
    HIGH_QUALITY_PRESENT_WIDTH, MAX_PRESENT_DIMENSION, MAX_PRESENT_FRAMES_IN_FLIGHT,
    MetalPresenter, PresentFrame, PresentationPostProcessor, PresentationPreset,
    PresentationResolution, PresentationStageDesc, PresentationStats, PresentedFrame,
    UpscaleFilter, fit_aspect_rect, is_16_by_9, retina_drawable_extent,
};

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub use sampler::MetalSampler;

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
mod device_memory;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub use device_memory::MetalDeviceMemory;

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub use frame::{BindingStats, MetalFrameBackend};

pub use texture_detile::{
    MAX_DETILE_BLOCKS, MAX_DETILE_BYTES, MAX_DETILE_DIMENSION, MAX_DETILE_SUBRESOURCES,
    MetalBcDetileReport, MetalBcTexture,
};

pub use xenora_texture::{
    BcFormat, SwizzleMode, TiledBcTextureDesc, TiledBcTextureLayout, TiledBcUpload,
};

pub use texture_pipeline::{
    BindingSlot, BoundSampledTexture, MetalRgba8Texture, Rgba8MipLevel,
    Rgba8TextureDesc as MetalRgba8TextureDesc,
};

pub mod timeline;

pub use timeline::{
    MAX_TIMELINE_DEPENDENCIES, MAX_TIMELINE_IN_FLIGHT, MetalTimeline, MetalTimelineCompletion,
    MetalTimelineDependency, MetalTimelineQueue, MetalTimelineSubmission, MetalTimelineTicket,
};

pub mod uma;

pub use uma::{
    APPLE_VM_PAGE_SIZE, MAX_UMA_BUFFER_BYTES, NativeBuffer, UmaRunTiming, UmaSharedBuffer,
};

pub mod archive;

pub mod resources;

pub use archive::{BinaryArchiveStats, MAX_ARCHIVE_BYTES, PipelineBinaryArchive};

pub use resources::{
    GuestGpuAddress, HeapAllocationKind, HeapArena, HeapArenaStats, HeapBuffer, HeapConfig,
    HeapKind, HeapResourceId, HeapStorageKind, HeapTexture, MAX_HEAP_ALLOCATIONS, MAX_HEAP_BYTES,
    MemoryContract,
};
