// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded Metal batch execution for independent storage requests.
//!
//! The host packs already validated request sources into zero-copy shared
//! memory, dispatches the archive codec kernel with one invocation per request,
//! and exposes successful byte ranges in one shared output allocation. Metal
//! commands are synchronous at this boundary: once dispatched they cannot be
//! recalled, but a shared cancellation token can logically cancel the batch
//! before its completion is published.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

use xenora_metal::{MetalError, NativeCompute, UmaSharedBuffer};

use crate::asset_file::AssetReadError;
use crate::dstorage::{Compression, RequestSource, StorageFailure, StorageRequest};
use crate::gpu_decode::ARCHIVE_CODEC_KERNEL;

/// Maximum requests in one Metal batch dispatch.
pub const MAX_GPU_BATCH_REQUESTS: usize = 64;
/// Maximum aggregate encoded payload bytes in one batch, excluding descriptors.
pub const MAX_GPU_BATCH_ENCODED_BYTES: usize = 16 * 1024 * 1024;
/// Maximum aggregate decoded payload bytes in one batch.
pub const MAX_GPU_BATCH_DECODED_BYTES: usize = 16 * 1024 * 1024;

const DESCRIPTOR_WORDS: usize = 5;
const WORD_BYTES: usize = std::mem::size_of::<u32>();

/// Shared logical cancellation for one batch. Cancellation is sticky.
pub struct GpuBatchCancellation {
    cancelled: AtomicBool,
}

impl Default for GpuBatchCancellation {
    fn default() -> Self {
        Self::new()
    }
}

impl GpuBatchCancellation {
    /// Creates an unset cancellation token.
    pub fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
        }
    }

    /// Requests logical cancellation. Already executing GPU work is allowed to
    /// finish; its output is discarded instead of being published.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// Returns whether cancellation was requested.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// Byte range of one successful request inside a batch output buffer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GpuOutputRange {
    /// Byte offset in the shared output buffer.
    pub offset: usize,
    /// Exact decoded byte length.
    pub len: usize,
}

/// Per-request outcome in a completed GPU batch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GpuBatchRequestResult {
    /// Cancellation tag copied from the request for diagnostics.
    pub tag: u64,
    /// Optional bounded diagnostic request name.
    pub name: Option<String>,
    /// Successful output range or the request decode failure.
    pub result: Result<GpuOutputRange, StorageFailure>,
}

/// Result of one caller-driven priority-selected GPU batch.
pub enum StorageGpuBatchCompletion {
    /// The batch completed and its shared output buffer is owned by the caller.
    Completed {
        /// Queue selected by the storage priority scheduler.
        queue: crate::dstorage::StorageQueueId,
        /// Shared output allocation containing successful request ranges.
        output: UmaSharedBuffer,
        /// Per-request outcomes in the queue's FIFO order.
        results: Vec<GpuBatchRequestResult>,
    },
    /// Logical cancellation suppressed publication of the batch. GPU work, if
    /// already dispatched, ran to completion before this result was produced.
    Cancelled {
        /// Queue selected by the storage priority scheduler.
        queue: crate::dstorage::StorageQueueId,
        /// Number of requests removed without failure.
        requests: usize,
    },
}

/// Batch preparation or execution failure. The source queue is left unchanged
/// when one of these errors is returned.
#[derive(Debug)]
pub enum GpuBatchError {
    /// A request cannot execute through the bounded Metal codec kernel.
    InvalidRequest(&'static str),
    /// The batch has no executable requests.
    NoRequests,
    /// A batch aggregate exceeds a memory or count budget.
    BatchLimit(&'static str),
    /// A source byte range could not be read.
    Read {
        /// Zero-based index in the selected batch.
        index: usize,
        /// Source read error.
        error: AssetReadError,
    },
    /// A bounded input or output allocation failed.
    Allocation,
    /// Native Metal setup, dispatch or completion failed.
    Metal(MetalError),
    /// Metal completed but produced neither success nor a codec failure.
    InvalidStatus {
        /// Zero-based index in the selected batch.
        index: usize,
        /// Unknown status word.
        status: u32,
    },
}

impl fmt::Display for GpuBatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest(reason) => write!(f, "invalid GPU storage request: {reason}"),
            Self::NoRequests => f.write_str("no GPU-compatible storage request is ready"),
            Self::BatchLimit(reason) => write!(f, "GPU storage batch limit: {reason}"),
            Self::Read { index, error } => {
                write!(f, "storage request {index} source read: {error}")
            }
            Self::Allocation => f.write_str("could not allocate bounded GPU batch memory"),
            Self::Metal(error) => error.fmt(f),
            Self::InvalidStatus { index, status } => {
                write!(
                    f,
                    "unexpected GPU batch status {status} for request {index}"
                )
            }
        }
    }
}

impl std::error::Error for GpuBatchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { error, .. } => Some(error),
            Self::Metal(error) => Some(error),
            _ => None,
        }
    }
}

pub(crate) struct PreparedGpuRequest {
    pub compression: Compression,
    pub encoded: Vec<u8>,
    pub decoded_len: usize,
}

/// Validate the additional kernel and aggregate-input constraints of the GPU
/// path. This is deliberately narrower than the CPU host model.
pub(crate) fn validate_gpu_request(request: &StorageRequest) -> Result<(), GpuBatchError> {
    if request.compression == Compression::Lz4Frame {
        return Err(GpuBatchError::InvalidRequest(
            "LZ4 frames are not implemented by the Metal block codec",
        ));
    }
    if request.compression == Compression::GDeflate {
        return Err(GpuBatchError::InvalidRequest(
            "GDeflate tiled streams are not implemented by the Metal codec set",
        ));
    }
    if request.compression == Compression::Zstd {
        return Err(GpuBatchError::InvalidRequest(
            "Zstandard frames are not implemented by the Metal codec set",
        ));
    }
    if request.source_len == 0 || request.uncompressed_size == 0 {
        return Err(GpuBatchError::InvalidRequest(
            "zero-length requests are not valid GPU codec work",
        ));
    }
    if request.source_len > crate::gpu_decode::MAX_GPU_ENCODED_CHUNK {
        return Err(GpuBatchError::InvalidRequest(
            "encoded request exceeds the Metal chunk bound",
        ));
    }
    if request.uncompressed_size > crate::gpu_decode::MAX_GPU_DECODED_CHUNK {
        return Err(GpuBatchError::InvalidRequest(
            "decoded request exceeds the Metal chunk bound",
        ));
    }
    if request.compression == Compression::None && request.source_len != request.uncompressed_size {
        return Err(GpuBatchError::InvalidRequest(
            "uncompressed GPU source and destination sizes differ",
        ));
    }
    Ok(())
}

fn copy_source_bytes(bytes: &[u8]) -> Result<Vec<u8>, GpuBatchError> {
    let mut copied = Vec::new();
    copied
        .try_reserve_exact(bytes.len())
        .map_err(|_| GpuBatchError::Allocation)?;
    copied.extend_from_slice(bytes);
    Ok(copied)
}

pub(crate) fn prepare_gpu_request(
    index: usize,
    request: &StorageRequest,
) -> Result<PreparedGpuRequest, GpuBatchError> {
    validate_gpu_request(request)?;
    let encoded = match &request.source {
        RequestSource::File { file, offset } => file
            .read_range(*offset, request.source_len)
            .map_err(|error| GpuBatchError::Read { index, error })?,
        RequestSource::Memory { bytes, offset } => {
            let slice =
                bytes
                    .get(*offset..*offset + request.source_len)
                    .ok_or(GpuBatchError::Read {
                        index,
                        error: AssetReadError::Range,
                    })?;
            copy_source_bytes(slice)?
        }
    };
    Ok(PreparedGpuRequest {
        compression: request.compression,
        encoded,
        decoded_len: request.uncompressed_size,
    })
}

pub(crate) struct PreparedGpuBatch {
    pub output: UmaSharedBuffer,
    pub outcomes: Vec<Result<GpuOutputRange, StorageFailure>>,
}

/// Execute a prepared batch on Metal. Per-request malformed compressed data is
/// a request outcome; unknown status words or native execution failure are
/// batch errors and expose no output.
pub(crate) fn decode_prepared_on_gpu(
    compute: &NativeCompute,
    requests: &[PreparedGpuRequest],
) -> Result<PreparedGpuBatch, GpuBatchError> {
    if requests.is_empty() {
        return Err(GpuBatchError::NoRequests);
    }
    if requests.len() > MAX_GPU_BATCH_REQUESTS {
        return Err(GpuBatchError::BatchLimit("too many requests"));
    }
    let mut encoded_bytes = 0usize;
    let mut decoded_bytes = 0usize;
    for request in requests {
        encoded_bytes = encoded_bytes
            .checked_add(request.encoded.len())
            .ok_or(GpuBatchError::BatchLimit("encoded byte total overflow"))?;
        decoded_bytes = decoded_bytes
            .checked_add(request.decoded_len)
            .ok_or(GpuBatchError::BatchLimit("decoded byte total overflow"))?;
    }
    if encoded_bytes > MAX_GPU_BATCH_ENCODED_BYTES {
        return Err(GpuBatchError::BatchLimit("encoded payload exceeds 16 MiB"));
    }
    if decoded_bytes > MAX_GPU_BATCH_DECODED_BYTES {
        return Err(GpuBatchError::BatchLimit("decoded payload exceeds 16 MiB"));
    }

    let count = requests.len();
    let descriptor_bytes = count * DESCRIPTOR_WORDS * WORD_BYTES;
    let input_logical_bytes = (descriptor_bytes + encoded_bytes).next_multiple_of(WORD_BYTES);
    let output_words = count
        + requests
            .iter()
            .map(|request| request.decoded_len.div_ceil(WORD_BYTES))
            .sum::<usize>();
    let mut packed_input = compute
        .allocate_uma_buffer(input_logical_bytes)
        .map_err(GpuBatchError::Metal)?;
    let mut packed_output = compute
        .allocate_uma_buffer(output_words * WORD_BYTES)
        .map_err(GpuBatchError::Metal)?;

    let mut input_offset = descriptor_bytes;
    let mut output_base_words = count;
    let mut output_ranges = Vec::with_capacity(count);
    {
        let input_bytes = packed_input.as_bytes_mut();
        for (index, request) in requests.iter().enumerate() {
            let codec = match request.compression {
                Compression::None => 0,
                Compression::Zlib => 1,
                Compression::Deflate => 2,
                Compression::Lz4Block => 3,
                Compression::Lz4Frame | Compression::GDeflate | Compression::Zstd => {
                    unreachable!("validated before batching")
                }
            };
            let descriptor = [
                codec,
                input_offset as u32,
                request.encoded.len() as u32,
                output_base_words as u32,
                request.decoded_len as u32,
            ];
            let descriptor_offset = index * DESCRIPTOR_WORDS * WORD_BYTES;
            for (word, value) in descriptor.into_iter().enumerate() {
                let offset = descriptor_offset + word * WORD_BYTES;
                input_bytes[offset..offset + WORD_BYTES].copy_from_slice(&value.to_le_bytes());
            }
            input_bytes[input_offset..input_offset + request.encoded.len()]
                .copy_from_slice(&request.encoded);
            input_offset += request.encoded.len();
            output_ranges.push(GpuOutputRange {
                offset: output_base_words * WORD_BYTES,
                len: request.decoded_len,
            });
            output_base_words += request.decoded_len.div_ceil(WORD_BYTES);
        }
    }

    compute
        .dispatch_uma_words(
            ARCHIVE_CODEC_KERNEL,
            "decode_archive_chunks",
            &packed_input,
            &mut packed_output,
            count,
        )
        .map_err(GpuBatchError::Metal)?;

    let statuses = {
        let words = packed_output.as_u32_slice().map_err(GpuBatchError::Metal)?;
        words[..count].to_vec()
    };
    let mut outcomes = Vec::with_capacity(count);
    for (index, (&status, &range)) in statuses.iter().zip(&output_ranges).enumerate() {
        let outcome = match status {
            1 => Ok(range),
            2 => Err(match requests[index].compression {
                Compression::None => StorageFailure::SizeMismatch,
                Compression::Zlib | Compression::Deflate => StorageFailure::ZlibOrDeflate,
                Compression::Lz4Block => StorageFailure::Lz4Block,
                Compression::Lz4Frame | Compression::GDeflate | Compression::Zstd => {
                    unreachable!("validated before batching")
                }
            }),
            _ => {
                return Err(GpuBatchError::InvalidStatus { index, status });
            }
        };
        outcomes.push(outcome);
    }

    // Failed requests own disjoint ranges. Clear those ranges before exposing
    // the shared allocation so no caller can mistake partial codec output for
    // a successful payload.
    for (outcome, range) in outcomes.iter().zip(&output_ranges) {
        if outcome.is_err() {
            packed_output.as_bytes_mut()[range.offset..range.offset + range.len].fill(0);
        }
    }

    Ok(PreparedGpuBatch {
        output: packed_output,
        outcomes,
    })
}
