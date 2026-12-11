// SPDX-License-Identifier: GPL-3.0-or-later

//! Native media decoding boundary.
//!
//! This module contains the deterministic validation core and the bounded
//! object/unsafe AVFoundation/VideoToolbox decoder boundary. No guest ABI,
//! Media Foundation ABI, network input, codec bypass or rendering integration
//! is implemented here.

#![allow(unsafe_code)]

use std::fmt;

use objc2_core_media::{CMTime, CMTimeFlags};

use crate::MEDIA_UNITS_PER_SECOND;

/// Errors reported by the bounded native media backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeMediaError {
    /// The file cannot be read or is not a regular local file.
    Input(&'static str),
    /// The media container or track shape is unsupported.
    Unsupported(&'static str),
    /// A timestamp is invalid, infinite, indefinite, negative or non-numeric.
    InvalidTimestamp,
    /// A seek target exceeds the container duration.
    SeekOutOfRange,
    /// A native media API returned an error status.
    OsStatus {
        /// Operation being performed.
        operation: &'static str,
        /// Native OSStatus code.
        status: i32,
    },
}

impl fmt::Display for NativeMediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Input(reason) => write!(f, "native media input error: {reason}"),
            Self::Unsupported(reason) => write!(f, "unsupported native media shape: {reason}"),
            Self::InvalidTimestamp => f.write_str("native media timestamp is invalid"),
            Self::SeekOutOfRange => f.write_str("native media seek is outside the stream duration"),
            Self::OsStatus { operation, status } => {
                write!(
                    f,
                    "native media operation {operation} failed with OSStatus {status}"
                )
            }
        }
    }
}

impl std::error::Error for NativeMediaError {}

/// Converts one valid numeric CoreMedia timestamp to 100-nanosecond units.
///
/// The multiplication is performed in 128 bits and the division happens before
/// narrowing. The native slice is bounded to small original fixtures for now,
/// but this conversion is exact for any timestamp whose quotient fits in u64.
pub(crate) fn cm_time_units(time: CMTime) -> Result<u64, NativeMediaError> {
    let implied =
        CMTimeFlags::PositiveInfinity | CMTimeFlags::NegativeInfinity | CMTimeFlags::Indefinite;
    if !time.flags.contains(CMTimeFlags::Valid)
        || time.flags.intersects(implied)
        || time.timescale <= 0
        || time.value < 0
    {
        return Err(NativeMediaError::InvalidTimestamp);
    }
    let units =
        time.value as u128 * u128::from(MEDIA_UNITS_PER_SECOND) / u128::from(time.timescale as u32);
    u64::try_from(units).map_err(|_| NativeMediaError::InvalidTimestamp)
}

/// Returns the four big-endian bytes of a four-character code as a u32.
pub(crate) const fn fourcc(bytes: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*bytes)
}

use std::ffi::c_void;
use std::fs;
use std::path::Path;
use std::ptr::{self, NonNull};

use objc2::rc::Retained;
use objc2_av_foundation::{
    AVAssetReader, AVAssetReaderStatus, AVAssetReaderTrackOutput, AVAssetReferenceRestrictions,
    AVAssetTrack, AVMediaTypeAudio, AVMediaTypeVideo, AVURLAsset,
    AVURLAssetPreferPreciseDurationAndTimingKey, AVURLAssetReferenceRestrictionsKey,
};
use objc2_core_foundation::{
    CFBoolean, CFDictionary, CFRetained, CFString, CFType, kCFBooleanTrue,
    kCFTypeDictionaryKeyCallBacks, kCFTypeDictionaryValueCallBacks,
};
use objc2_core_media::{CMSampleBuffer, CMVideoFormatDescriptionGetDimensions};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetIOSurface, CVPixelBufferGetPixelFormatType,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferUnlockBaseAddress,
    kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSURL};
use objc2_video_toolbox::{
    VTDecodeFrameFlags, VTDecodeInfoFlags, VTDecompressionOutputCallbackRecord,
    VTDecompressionSession, VTSession, VTSessionCopyProperty,
    kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder,
    kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder,
};

/// Create a local asset with exact timeline metadata and forbid every external
/// media reference, including a reference from one local container to another
/// host file. The policy is installed before any track or duration inspection.
fn local_asset(url: &NSURL) -> Result<Retained<AVURLAsset>, NativeMediaError> {
    let restrictions = NSNumber::new_usize(AVAssetReferenceRestrictions::ForbidAll.0);
    let precise = NSNumber::new_bool(true);
    // SAFETY: these are the public AVURLAsset NSString option keys and NSNumber
    // value types. The dictionary and its retained objects outlive the call.
    let keys = unsafe {
        [
            AVURLAssetReferenceRestrictionsKey,
            AVURLAssetPreferPreciseDurationAndTimingKey,
        ]
    };
    let options = NSDictionary::<NSString, objc2::runtime::AnyObject>::from_slices(
        &keys,
        &[&restrictions, &precise],
    );
    let asset = unsafe { AVURLAsset::URLAssetWithURL_options(url, Some(&options)) };
    if unsafe { asset.referenceRestrictions() } != AVAssetReferenceRestrictions::ForbidAll {
        return Err(NativeMediaError::Unsupported(
            "container reference restriction unavailable",
        ));
    }
    if unsafe { asset.hasProtectedContent() } {
        return Err(NativeMediaError::Unsupported("protected media"));
    }
    Ok(asset)
}

/// Maximum size of one original local media input accepted by this decoder.
pub const MAX_NATIVE_MEDIA_INPUT_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum compressed bytes in one video sample.
pub const MAX_COMPRESSED_SAMPLE_BYTES: usize = 16 * 1024 * 1024;
/// Maximum encoded width or height accepted by the bounded decoder.
pub const MAX_VIDEO_DIMENSION: i32 = 4096;
/// Maximum marker-only samples skipped before the stream is rejected.
pub const MAX_MARKER_SAMPLES: usize = 64;

struct CallbackResult {
    status: i32,
    image: Option<CFRetained<CVPixelBuffer>>,
    presentation: objc2_core_media::CMTime,
    duration: objc2_core_media::CMTime,
}

struct CallbackState {
    result: Option<CallbackResult>,
}

unsafe extern "C-unwind" fn decompression_output(
    refcon: *mut c_void,
    _source: *mut c_void,
    status: i32,
    _flags: VTDecodeInfoFlags,
    image: *mut objc2_core_video::CVImageBuffer,
    presentation: objc2_core_media::CMTime,
    duration: objc2_core_media::CMTime,
) {
    if refcon.is_null() {
        return;
    }
    // SAFETY: `refcon` is the stable boxed state whose address was supplied to
    // the session at creation. Decode is synchronous in this backend, so the
    // box outlives every callback and no concurrent callback can occur.
    let state = unsafe { &mut *(refcon.cast::<CallbackState>()) };
    let image = NonNull::new(image).map(|ptr| {
        // SAFETY: VideoToolbox passes a valid CVImageBuffer/CVPixelBuffer for
        // the duration of the callback. Retaining it extends that lifetime;
        // CVPixelBuffer is a type alias of CVImageBuffer in the bindings.
        unsafe { CFRetained::retain(ptr) }
    });
    state.result = Some(CallbackResult {
        status,
        image,
        presentation,
        duration,
    });
}

/// One hardware-decoded video frame. The pixel buffer is retained so the
/// metadata cannot outlive the native allocation it describes.
pub struct NativeVideoFrame {
    pixel: CFRetained<CVPixelBuffer>,
    presentation_units: u64,
    duration_units: u64,
}

impl NativeVideoFrame {
    /// Frame presentation timestamp in 100-nanosecond units.
    pub fn presentation_units(&self) -> u64 {
        self.presentation_units
    }

    /// Frame duration in 100-nanosecond units.
    pub fn duration_units(&self) -> u64 {
        self.duration_units
    }

    /// Decoded width in pixels.
    pub fn width(&self) -> usize {
        CVPixelBufferGetWidth(&self.pixel)
    }

    /// Decoded height in pixels.
    pub fn height(&self) -> usize {
        CVPixelBufferGetHeight(&self.pixel)
    }

    /// CoreVideo pixel format four-character code.
    pub fn pixel_format(&self) -> u32 {
        CVPixelBufferGetPixelFormatType(&self.pixel)
    }

    /// Whether the decoded buffer is backed by an IOSurface.
    pub fn has_io_surface(&self) -> bool {
        CVPixelBufferGetIOSurface(Some(&self.pixel)).is_some()
    }

    /// Copies the decoded pixels as tightly packed rows into `out`.
    ///
    /// The frame must carry exactly four bytes per pixel (the bounded decoder
    /// requests `kCVPixelFormatType_32BGRA` output). `out` must hold exactly
    /// `width * height * 4` bytes; partial copies are never produced: either
    /// the whole frame is copied or an error is returned.
    pub fn copy_pixels4(&self, out: &mut [u8]) -> Result<(), NativeMediaError> {
        if self.pixel_format() != kCVPixelFormatType_32BGRA {
            return Err(NativeMediaError::Unsupported(
                "pixel copy requires a four-byte pixel format",
            ));
        }
        let width = self.width();
        let height = self.height();
        let row_bytes = width
            .checked_mul(4)
            .ok_or(NativeMediaError::Unsupported("frame row size overflows"))?;
        let needed = row_bytes
            .checked_mul(height)
            .ok_or(NativeMediaError::Unsupported("frame size overflows"))?;
        if out.len() != needed {
            return Err(NativeMediaError::Unsupported(
                "pixel copy output length must be exactly width*height*4",
            ));
        }
        // SAFETY: the pixel buffer is a live retained object. The lock is
        // balanced exactly once in every path below, the base address is read
        // only while locked, and at most `stride * height` bytes are read from
        // the CoreVideo-owned plane, which is documented to be at least that
        // large for a locked buffer.
        unsafe {
            let lock_status = CVPixelBufferLockBaseAddress(
                &self.pixel,
                objc2_core_video::CVPixelBufferLockFlags::ReadOnly,
            );
            if lock_status != 0 {
                return Err(NativeMediaError::OsStatus {
                    operation: "CVPixelBufferLockBaseAddress",
                    status: lock_status,
                });
            }
            let result = (|| {
                let base = CVPixelBufferGetBaseAddress(&self.pixel);
                if base.is_null() {
                    return Err(NativeMediaError::Unsupported(
                        "pixel buffer has no base address",
                    ));
                }
                let stride = CVPixelBufferGetBytesPerRow(&self.pixel);
                if stride < row_bytes {
                    return Err(NativeMediaError::Unsupported(
                        "pixel buffer stride is smaller than one row",
                    ));
                }
                let plane = base.cast::<u8>();
                for row in 0..height {
                    let src = plane.add(row * stride);
                    let dst = out.as_mut_ptr().add(row * row_bytes);
                    ptr::copy_nonoverlapping(src, dst, row_bytes);
                }
                Ok(())
            })();
            let unlock_status = CVPixelBufferUnlockBaseAddress(
                &self.pixel,
                objc2_core_video::CVPixelBufferLockFlags::ReadOnly,
            );
            if unlock_status != 0 {
                return Err(NativeMediaError::OsStatus {
                    operation: "CVPixelBufferUnlockBaseAddress",
                    status: unlock_status,
                });
            }
            result
        }
    }
}

/// Bounded synchronous H.264 decoder using AVFoundation for local container
/// reading and VideoToolbox for hardware decode. It accepts one video track,
/// one frame per compressed sample and original local files only.
pub struct NativeVideoDecoder {
    reader: Retained<AVAssetReader>,
    output: Retained<AVAssetReaderTrackOutput>,
    session: Option<CFRetained<VTDecompressionSession>>,
    callback_state: Box<CallbackState>,
    hardware_verified: bool,
    duration_units: u64,
    width: i32,
    height: i32,
}

impl NativeVideoDecoder {
    /// Opens and validates a bounded local H.264 MOV/MP4 input.
    pub fn open(path: &Path) -> Result<Self, NativeMediaError> {
        let metadata =
            fs::metadata(path).map_err(|_| NativeMediaError::Input("cannot stat input"))?;
        if !metadata.is_file() {
            return Err(NativeMediaError::Input("input is not a regular file"));
        }
        if metadata.len() > MAX_NATIVE_MEDIA_INPUT_BYTES {
            return Err(NativeMediaError::Unsupported(
                "input exceeds the 64 MiB bound",
            ));
        }
        if !matches!(
            path.extension().and_then(|ext| ext.to_str()),
            Some("mov" | "mp4" | "m4v")
        ) {
            return Err(NativeMediaError::Unsupported(
                "only local MOV/MP4/M4V input is supported",
            ));
        }
        let text = path
            .to_str()
            .ok_or(NativeMediaError::Input("path is not valid UTF-8"))?;
        let ns_path = NSString::from_str(text);
        let url = NSURL::fileURLWithPath(&ns_path);
        // SAFETY: AVFoundation objects are used only on this thread, the URL is
        // a validated local file URL, and retained objects are stored in self.
        let asset = local_asset(&url)?;
        let tracks: Retained<NSArray<AVAssetTrack>> = unsafe { asset.tracks() };
        let video_type = unsafe { AVMediaTypeVideo }.ok_or(NativeMediaError::Unsupported(
            "AVMediaTypeVideo is unavailable",
        ))?;
        let mut video_track = None;
        for index in 0..tracks.count() {
            let track = tracks.objectAtIndex(index);
            if unsafe { track.mediaType() }.isEqualToString(video_type) {
                if video_track.is_some() {
                    return Err(NativeMediaError::Unsupported("multiple video tracks"));
                }
                video_track = Some(track);
            }
        }
        let track = video_track.ok_or(NativeMediaError::Unsupported("missing video track"))?;
        // SAFETY: the asset and track are live retained objects belonging to
        // the same local asset. Errors are converted without dereferencing them.
        let reader = unsafe { AVAssetReader::assetReaderWithAsset_error(&asset) }
            .map_err(|_| NativeMediaError::Input("AVAssetReader initialization failed"))?;
        // SAFETY: nil output settings intentionally request the stored compressed
        // samples; this backend performs explicit VideoToolbox decoding itself.
        let output = unsafe {
            AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(&track, None)
        };
        unsafe { reader.addOutput(&output) };
        if !unsafe { reader.startReading() } {
            return Err(NativeMediaError::Input("AVAssetReader failed to start"));
        }
        let duration_units = cm_time_units(unsafe { asset.duration() })?;
        Ok(Self {
            reader,
            output,
            session: None,
            callback_state: Box::new(CallbackState { result: None }),
            hardware_verified: false,
            duration_units,
            width: 0,
            height: 0,
        })
    }

    /// Container duration in 100-nanosecond units.
    pub fn duration_units(&self) -> u64 {
        self.duration_units
    }

    /// Whether the created VideoToolbox session reports hardware decoding.
    pub fn hardware_verified(&self) -> bool {
        self.hardware_verified
    }

    /// Validated encoded width, available after the first frame.
    pub fn width(&self) -> i32 {
        self.width
    }

    /// Validated encoded height, available after the first frame.
    pub fn height(&self) -> i32 {
        self.height
    }

    /// Reads, synchronously hardware-decodes and validates the next frame.
    pub fn next_frame(&mut self) -> Result<Option<NativeVideoFrame>, NativeMediaError> {
        let mut markers = 0usize;
        loop {
            // SAFETY: the output belongs to the started reader owned by self.
            let Some(sample) = (unsafe { self.output.copyNextSampleBuffer() }) else {
                return match unsafe { self.reader.status() } {
                    AVAssetReaderStatus::Completed => Ok(None),
                    AVAssetReaderStatus::Failed | AVAssetReaderStatus::Cancelled => Err(
                        NativeMediaError::Input("asset reader failed or was cancelled"),
                    ),
                    _ => Err(NativeMediaError::Input("asset reader stopped unexpectedly")),
                };
            };
            // SAFETY: sample is retained and valid for the duration of this loop.
            let samples = unsafe { sample.num_samples() };
            if samples == 0 {
                markers += 1;
                if markers > MAX_MARKER_SAMPLES {
                    return Err(NativeMediaError::Unsupported(
                        "too many marker-only samples",
                    ));
                }
                continue;
            }
            if samples != 1 {
                return Err(NativeMediaError::Unsupported("multi-frame video sample"));
            }
            return self.decode_sample(&sample).map(Some);
        }
    }

    fn decode_sample(
        &mut self,
        sample: &CMSampleBuffer,
    ) -> Result<NativeVideoFrame, NativeMediaError> {
        // SAFETY: sample is a valid retained object supplied by AVAssetReader.
        if !unsafe { sample.data_is_ready() } || unsafe { sample.data_buffer() }.is_none() {
            return Err(NativeMediaError::Unsupported(
                "compressed sample data is not ready",
            ));
        }
        if unsafe { sample.total_sample_size() } > MAX_COMPRESSED_SAMPLE_BYTES {
            return Err(NativeMediaError::Unsupported(
                "compressed sample exceeds bound",
            ));
        }
        // VideoToolbox callbacks report the edited output timeline.
        let expected_pts = cm_time_units(unsafe { sample.output_presentation_time_stamp() })?;
        let expected_duration = cm_time_units(unsafe { sample.output_duration() })?;
        let format = unsafe { sample.format_description() }.ok_or(
            NativeMediaError::Unsupported("missing video format description"),
        )?;
        // SAFETY: format is a valid CMFormatDescription from the sample.
        if unsafe { format.media_sub_type() } != fourcc(b"avc1") {
            return Err(NativeMediaError::Unsupported(
                "only H.264/avc1 video is supported",
            ));
        }
        let dimensions = unsafe { CMVideoFormatDescriptionGetDimensions(&format) };
        if dimensions.width <= 0
            || dimensions.height <= 0
            || dimensions.width > MAX_VIDEO_DIMENSION
            || dimensions.height > MAX_VIDEO_DIMENSION
        {
            return Err(NativeMediaError::Unsupported(
                "video dimensions outside bounds",
            ));
        }
        if self.session.is_none() {
            let (session, hardware) = create_hardware_session(&format, &mut self.callback_state)?;
            self.session = Some(session);
            self.hardware_verified = hardware;
            self.width = dimensions.width;
            self.height = dimensions.height;
        }
        let session = self.session.as_ref().expect("session initialized");
        self.callback_state.result = None;
        let mut info = VTDecodeInfoFlags(0);
        // SAFETY: both async and temporal flags are clear, so VideoToolbox must
        // invoke the output callback before returning. The sample and session
        // are valid, and `info` is valid writable memory.
        let status = unsafe {
            session.decode_frame_with_options(
                sample,
                VTDecodeFrameFlags(0),
                None,
                ptr::null_mut(),
                &mut info,
            )
        };
        if status != 0 {
            return Err(NativeMediaError::OsStatus {
                operation: "VTDecompressionSessionDecodeFrameWithOptions",
                status,
            });
        }
        let result = self
            .callback_state
            .result
            .take()
            .ok_or(NativeMediaError::Unsupported(
                "synchronous decode produced no callback",
            ))?;
        if result.status != 0 {
            return Err(NativeMediaError::OsStatus {
                operation: "VideoToolbox output callback",
                status: result.status,
            });
        }
        let pixel = result
            .image
            .ok_or(NativeMediaError::Unsupported("decode produced no image"))?;
        let presentation_units = cm_time_units(result.presentation)?;
        let duration_units = cm_time_units(result.duration)?;
        if presentation_units != expected_pts || duration_units != expected_duration {
            return Err(NativeMediaError::InvalidTimestamp);
        }
        let frame = NativeVideoFrame {
            pixel,
            presentation_units,
            duration_units,
        };
        if frame.width() != dimensions.width as usize
            || frame.height() != dimensions.height as usize
        {
            return Err(NativeMediaError::Unsupported(
                "decoded dimensions do not match format",
            ));
        }
        if !frame.has_io_surface() {
            return Err(NativeMediaError::Unsupported(
                "decoded frame is not IOSurface-backed",
            ));
        }
        Ok(frame)
    }
}

// The public AVFoundation audio output-settings keys are not bound by
// objc2-av-foundation 0.3; they are stable public CFString constants.
unsafe extern "C" {
    static AVFormatIDKey: &'static CFString;
    static AVSampleRateKey: &'static CFString;
    static AVNumberOfChannelsKey: &'static CFString;
    static AVLinearPCMBitDepthKey: &'static CFString;
    static AVLinearPCMIsFloatKey: &'static CFString;
    static AVLinearPCMIsBigEndianKey: &'static CFString;
    static AVLinearPCMIsNonInterleaved: &'static CFString;
}

/// Maximum channel count for decoded mono/stereo audio output.
pub const MAX_AUDIO_CHANNELS: u32 = 2;
/// Maximum bytes in one decoded audio chunk: four seconds of 384 kHz
/// stereo signed 16-bit PCM.
pub const MAX_AUDIO_CHUNK_BYTES: usize = 4 * 384_000 * 2 * 2;
const MAX_PRESENTATION_INDEX_FRAMES: usize = 1_000_000;
const MAX_PENDING_VIDEO_FRAMES: usize = 32;
const MAX_PENDING_VIDEO_BYTES: usize = 256 * 1024 * 1024;

/// Exact time-grid origin for a decoded PCM chunk. Keeping the source
/// rational time avoids losing one 100ns unit when seeking within a chunk.
#[derive(Clone, Copy)]
pub struct NativeAudioTiming {
    value: u64,
    timescale: u32,
    rate: u32,
    skipped: usize,
}

impl NativeAudioTiming {
    /// Presentation time of a frame offset on the chunk's exact sample grid.
    pub fn time_at_frame(self, offset: usize) -> Option<u64> {
        let frame = self.skipped.checked_add(offset)? as u128;
        let scale = u128::from(self.timescale);
        let rate = u128::from(self.rate);
        let numerator = (u128::from(self.value) * rate + frame * scale)
            .checked_mul(u128::from(MEDIA_UNITS_PER_SECOND))?;
        u64::try_from(numerator / (scale * rate)).ok()
    }

    /// Index of the first frame at or after a position in 100ns units.
    pub fn frame_at_or_after(self, target: u64) -> usize {
        let units = u128::from(MEDIA_UNITS_PER_SECOND);
        let scale = u128::from(self.timescale);
        let delta = (u128::from(target) * scale).saturating_sub(u128::from(self.value) * units);
        let frame = (delta * u128::from(self.rate)).div_ceil(scale * units);
        usize::try_from(frame)
            .unwrap_or(usize::MAX)
            .saturating_sub(self.skipped)
    }
}

/// One decoded audio chunk: interleaved signed 16-bit PCM at the track's
/// native rate and channel count, with exact presentation metadata.
pub struct NativeAudioChunk {
    /// Tightly packed interleaved signed 16-bit little-endian PCM frames.
    pub pcm: Vec<u8>,
    /// Chunk presentation timestamp in 100-nanosecond units.
    pub presentation_units: u64,
    /// Chunk duration in 100-nanosecond units.
    pub duration_units: u64,
    /// Samples per second.
    pub sample_rate: u32,
    /// Interleaved channel count.
    pub channels: u32,
    timing: NativeAudioTiming,
}

impl NativeAudioChunk {
    /// Exact rational source timing for subsequent sample-aligned seek.
    pub fn timing(&self) -> NativeAudioTiming {
        self.timing
    }
}

fn cf_number_i32(
    value: i32,
) -> Result<CFRetained<objc2_core_foundation::CFNumber>, NativeMediaError> {
    use objc2_core_foundation::{CFNumber, CFNumberType};
    // SAFETY: `value` is valid readable memory for the duration of the call,
    // and CFNumberCreate copies it. The result follows the Create rule.
    unsafe {
        CFNumber::new(
            None,
            CFNumberType::SInt32Type,
            (&value as *const i32).cast(),
        )
        .ok_or(NativeMediaError::Unsupported("cannot create CFNumber"))
    }
}

/// Builds one immutable CFDictionary from parallel key/value object arrays.
fn cf_dictionary_of(
    pairs: &[(impl AsRef<CFString>, &objc2_core_foundation::CFType)],
) -> Result<CFRetained<CFDictionary>, NativeMediaError> {
    // SAFETY: keys and values are live CF objects retained by the created
    // dictionary through the standard callbacks; the raw arrays are valid for
    // the duration of the call.
    unsafe {
        let mut keys: Vec<*const c_void> = pairs
            .iter()
            .map(|(key, _)| (key.as_ref() as *const CFString).cast::<c_void>())
            .collect();
        let mut values: Vec<*const c_void> = pairs
            .iter()
            .map(|(_, value)| (*value as *const objc2_core_foundation::CFType).cast::<c_void>())
            .collect();
        CFDictionary::new(
            None,
            keys.as_mut_ptr(),
            values.as_mut_ptr(),
            pairs.len() as isize,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        )
        .ok_or(NativeMediaError::Unsupported(
            "cannot create settings dictionary",
        ))
    }
}

/// Codec and sample representation declared by the admitted audio track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeAudioFormat {
    /// MPEG-4 Advanced Audio Coding.
    Aac,
    /// Linear pulse-code modulation.
    Pcm {
        /// Number of significant bits in one source sample.
        bits_per_sample: u32,
        /// Whether the source samples are floating-point.
        float: bool,
    },
}

/// Bounded multi-track MOV/MP4 decoder: one H.264 video track decoded to
/// verified BGRA pixels and one AAC/PCM audio track decoded to interleaved
/// signed 16-bit PCM at the track rate, with exact timestamps and bounded
/// re-decoding seek. One input file, one video track, at most one audio
/// track, original local media only.
pub struct NativeAvDecoder {
    asset: Retained<AVURLAsset>,
    video_track: Retained<AVAssetTrack>,
    audio_track: Option<Retained<AVAssetTrack>>,
    reader: Retained<AVAssetReader>,
    video_output: Retained<AVAssetReaderTrackOutput>,
    audio_output: Option<Retained<AVAssetReaderTrackOutput>>,
    session: Option<CFRetained<VTDecompressionSession>>,
    callback_state: Box<CallbackState>,
    hardware_verified: bool,
    duration_units: u64,
    width: i32,
    height: i32,
    audio_rate: u32,
    audio_channels: u32,
    audio_format: Option<NativeAudioFormat>,
    video_frame_rate: Option<(u32, u32)>,
    video_drop_before: u64,
    audio_drop_before: u64,
    presentation_index: Vec<u64>,
    next_presentation: usize,
    pending_video: Vec<NativeVideoFrame>,
    audio_end_units: Option<u64>,
}

impl NativeAvDecoder {
    /// Opens and validates a bounded local MOV/MP4 input with one video track
    /// and optionally one audio track.
    pub fn open(path: &Path) -> Result<Self, NativeMediaError> {
        let metadata =
            fs::metadata(path).map_err(|_| NativeMediaError::Input("cannot stat input"))?;
        if !metadata.is_file() {
            return Err(NativeMediaError::Input("input is not a regular file"));
        }
        if metadata.len() > MAX_NATIVE_MEDIA_INPUT_BYTES {
            return Err(NativeMediaError::Unsupported(
                "input exceeds the 64 MiB bound",
            ));
        }
        if !matches!(
            path.extension().and_then(|ext| ext.to_str()),
            Some("mov" | "mp4" | "m4v")
        ) {
            return Err(NativeMediaError::Unsupported(
                "only local MOV/MP4/M4V input is supported",
            ));
        }
        let text = path
            .to_str()
            .ok_or(NativeMediaError::Input("path is not valid UTF-8"))?;
        let ns_path = NSString::from_str(text);
        let url = NSURL::fileURLWithPath(&ns_path);
        // SAFETY: same invariants as NativeVideoDecoder::open.
        let asset = local_asset(&url)?;
        let tracks: Retained<NSArray<AVAssetTrack>> = unsafe { asset.tracks() };
        let video_type = unsafe { AVMediaTypeVideo }.ok_or(NativeMediaError::Unsupported(
            "AVMediaTypeVideo is unavailable",
        ))?;
        let audio_type = unsafe { AVMediaTypeAudio }.ok_or(NativeMediaError::Unsupported(
            "AVMediaTypeAudio is unavailable",
        ))?;
        let mut video_track = None;
        let mut audio_track = None;
        for index in 0..tracks.count() {
            let track = tracks.objectAtIndex(index);
            if unsafe { track.mediaType() }.isEqualToString(video_type) {
                if video_track.is_some() {
                    return Err(NativeMediaError::Unsupported("multiple video tracks"));
                }
                video_track = Some(track);
            } else if unsafe { track.mediaType() }.isEqualToString(audio_type) {
                if audio_track.is_some() {
                    return Err(NativeMediaError::Unsupported("multiple audio tracks"));
                }
                audio_track = Some(track);
            }
        }
        let video_track =
            video_track.ok_or(NativeMediaError::Unsupported("missing video track"))?;
        let duration_units = cm_time_units(unsafe { asset.duration() })?;
        if duration_units == 0 || duration_units > crate::MAX_MEDIA_DURATION_UNITS {
            return Err(NativeMediaError::Unsupported(
                "media duration outside bounds",
            ));
        }
        let (presentation_index, video_frame_rate) =
            video_presentation_index(&asset, &video_track, duration_units)?;
        let (reader, video_output, audio_output, audio_rate, audio_channels, audio_format) =
            Self::build_reader(&asset, &video_track, audio_track.as_deref())?;
        Ok(Self {
            asset,
            video_track,
            audio_track,
            reader,
            video_output,
            audio_output,
            session: None,
            callback_state: Box::new(CallbackState { result: None }),
            hardware_verified: false,
            duration_units,
            width: 0,
            height: 0,
            audio_rate,
            audio_channels,
            audio_format,
            video_frame_rate,
            video_drop_before: 0,
            audio_drop_before: 0,
            presentation_index,
            next_presentation: 0,
            pending_video: Vec::new(),
            audio_end_units: None,
        })
    }

    /// Container duration in 100-nanosecond units.
    pub fn duration_units(&self) -> u64 {
        self.duration_units
    }

    /// Whether the VideoToolbox session reports hardware decoding, available
    /// after the first decoded frame.
    pub fn hardware_verified(&self) -> bool {
        self.hardware_verified
    }

    /// Validated encoded width, available after the first frame.
    pub fn width(&self) -> i32 {
        self.width
    }

    /// Validated encoded height, available after the first frame.
    pub fn height(&self) -> i32 {
        self.height
    }

    /// Decoded audio sample rate in Hz, or zero when the input has no audio.
    pub fn audio_rate(&self) -> u32 {
        self.audio_rate
    }

    /// Decoded audio channel count, or zero when the input has no audio.
    pub fn audio_channels(&self) -> u32 {
        self.audio_channels
    }

    /// Whether the input carries an audio track.
    pub fn has_audio(&self) -> bool {
        self.audio_track.is_some()
    }

    /// Native audio codec and sample representation from the track description.
    pub fn audio_format(&self) -> Option<NativeAudioFormat> {
        self.audio_format
    }

    /// Constant encoded frame rate as an exact numerator and denominator.
    /// Variable-rate tracks have no single exact frame rate.
    pub fn video_frame_rate(&self) -> Option<(u32, u32)> {
        self.video_frame_rate
    }

    fn build_reader(
        asset: &AVURLAsset,
        video_track: &AVAssetTrack,
        audio_track: Option<&AVAssetTrack>,
    ) -> Result<ReaderParts, NativeMediaError> {
        // SAFETY: the tracks and asset are retained by the caller, and the
        // outputs are created for the asset before its reader starts.
        let reader = unsafe { AVAssetReader::assetReaderWithAsset_error(asset) }
            .map_err(|_| NativeMediaError::Input("AVAssetReader initialization failed"))?;
        let video_output = unsafe {
            AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(
                video_track,
                None,
            )
        };
        add_reader_output(&reader, &video_output)?;
        let mut audio_output = None;
        let mut audio_rate = 0;
        let mut audio_channels = 0;
        let mut audio_format = None;
        if let Some(audio_track) = audio_track {
            let (rate, channels, format) = audio_track_format(audio_track)?;
            let settings = pcm_output_settings(rate, channels)?;
            // SAFETY: CFDictionary and NSDictionary are toll-free bridged.
            let output = unsafe {
                let bridged = &*(CFRetained::as_ptr(&settings).as_ptr()
                    as *const objc2_foundation::NSDictionary<
                        objc2_foundation::NSString,
                        objc2::runtime::AnyObject,
                    >);
                AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(
                    audio_track,
                    Some(bridged),
                )
            };
            add_reader_output(&reader, &output)?;
            audio_output = Some(output);
            audio_rate = rate;
            audio_channels = channels;
            audio_format = Some(format);
        }
        if !unsafe { reader.startReading() } {
            return Err(NativeMediaError::Input("AVAssetReader failed to start"));
        }
        Ok((
            reader,
            video_output,
            audio_output,
            audio_rate,
            audio_channels,
            audio_format,
        ))
    }

    /// Reads, synchronously hardware-decodes and validates the next video
    /// frame as in [`NativeVideoDecoder::next_frame`].
    pub fn next_frame(&mut self) -> Result<Option<NativeVideoFrame>, NativeMediaError> {
        let mut markers = 0usize;
        loop {
            let Some(&expected) = self.presentation_index.get(self.next_presentation) else {
                if !self.pending_video.is_empty() {
                    return Err(NativeMediaError::InvalidTimestamp);
                }
                return Ok(None);
            };
            if let Some(index) = self
                .pending_video
                .iter()
                .position(|f| f.presentation_units == expected)
            {
                let frame = self.pending_video.remove(index);
                self.next_presentation += 1;
                if expected < self.video_drop_before {
                    continue;
                }
                return Ok(Some(frame));
            }
            // SAFETY: the output belongs to the started reader owned by self.
            let Some(sample) = (unsafe { self.video_output.copyNextSampleBuffer() }) else {
                return Err(NativeMediaError::Input(
                    "video ended before presentation index",
                ));
            };
            let samples = unsafe { sample.num_samples() };
            if samples == 0 {
                markers += 1;
                if markers > MAX_MARKER_SAMPLES {
                    return Err(NativeMediaError::Unsupported(
                        "too many marker-only samples",
                    ));
                }
                continue;
            }
            if samples != 1 {
                return Err(NativeMediaError::Unsupported("multi-frame video sample"));
            }
            let frame = self.decode_video_sample(&sample)?;
            if frame.presentation_units == expected {
                self.next_presentation += 1;
                if expected < self.video_drop_before {
                    continue;
                }
                return Ok(Some(frame));
            }
            if frame.presentation_units < expected {
                return Err(NativeMediaError::InvalidTimestamp);
            }
            let bytes = |frame: &NativeVideoFrame| frame.width() * frame.height() * 4;
            if self.pending_video.len() >= MAX_PENDING_VIDEO_FRAMES
                || self.pending_video.iter().map(bytes).sum::<usize>() + bytes(&frame)
                    > MAX_PENDING_VIDEO_BYTES
            {
                return Err(NativeMediaError::Unsupported(
                    "video presentation reorder bound exceeded",
                ));
            }
            self.pending_video.push(frame);
        }
    }

    fn decode_video_sample(
        &mut self,
        sample: &CMSampleBuffer,
    ) -> Result<NativeVideoFrame, NativeMediaError> {
        // SAFETY: sample is a valid retained object supplied by AVAssetReader.
        if !unsafe { sample.data_is_ready() } || unsafe { sample.data_buffer() }.is_none() {
            return Err(NativeMediaError::Unsupported(
                "compressed sample data is not ready",
            ));
        }
        if unsafe { sample.total_sample_size() } > MAX_COMPRESSED_SAMPLE_BYTES {
            return Err(NativeMediaError::Unsupported(
                "compressed sample exceeds bound",
            ));
        }
        // VideoToolbox callbacks report the edited output timeline.
        let expected_pts = cm_time_units(unsafe { sample.output_presentation_time_stamp() })?;
        let expected_duration = cm_time_units(unsafe { sample.output_duration() })?;
        let format = unsafe { sample.format_description() }.ok_or(
            NativeMediaError::Unsupported("missing video format description"),
        )?;
        // SAFETY: format is a valid CMFormatDescription from the sample.
        if unsafe { format.media_sub_type() } != fourcc(b"avc1") {
            return Err(NativeMediaError::Unsupported(
                "only H.264/avc1 video is supported",
            ));
        }
        let dimensions = unsafe { CMVideoFormatDescriptionGetDimensions(&format) };
        if dimensions.width <= 0
            || dimensions.height <= 0
            || dimensions.width > MAX_VIDEO_DIMENSION
            || dimensions.height > MAX_VIDEO_DIMENSION
        {
            return Err(NativeMediaError::Unsupported(
                "video dimensions outside bounds",
            ));
        }
        if self.session.is_some()
            && (self.width != dimensions.width || self.height != dimensions.height)
        {
            return Err(NativeMediaError::Unsupported(
                "video dimensions change within a track",
            ));
        }
        if self.session.is_none() {
            let (session, hardware) =
                create_bgra_hardware_session(&format, &mut self.callback_state)?;
            self.session = Some(session);
            self.hardware_verified = hardware;
            self.width = dimensions.width;
            self.height = dimensions.height;
        }
        let session = self.session.as_ref().expect("session initialized");
        self.callback_state.result = None;
        let mut info = VTDecodeInfoFlags(0);
        // SAFETY: same synchronous decode invariants as the video-only decoder.
        let status = unsafe {
            session.decode_frame_with_options(
                sample,
                VTDecodeFrameFlags(0),
                None,
                ptr::null_mut(),
                &mut info,
            )
        };
        if status != 0 {
            return Err(NativeMediaError::OsStatus {
                operation: "VTDecompressionSessionDecodeFrameWithOptions",
                status,
            });
        }
        let result = self
            .callback_state
            .result
            .take()
            .ok_or(NativeMediaError::Unsupported(
                "synchronous decode produced no callback",
            ))?;
        if result.status != 0 {
            return Err(NativeMediaError::OsStatus {
                operation: "VideoToolbox output callback",
                status: result.status,
            });
        }
        let pixel = result
            .image
            .ok_or(NativeMediaError::Unsupported("decode produced no image"))?;
        let presentation_units = cm_time_units(result.presentation)?;
        let duration_units = cm_time_units(result.duration)?;
        if presentation_units != expected_pts || duration_units != expected_duration {
            return Err(NativeMediaError::InvalidTimestamp);
        }
        let frame = NativeVideoFrame {
            pixel,
            presentation_units,
            duration_units,
        };
        if frame.width() != dimensions.width as usize
            || frame.height() != dimensions.height as usize
        {
            return Err(NativeMediaError::Unsupported(
                "decoded dimensions do not match format",
            ));
        }
        if frame.pixel_format() != kCVPixelFormatType_32BGRA {
            return Err(NativeMediaError::Unsupported(
                "decoded frame is not 32-bit BGRA",
            ));
        }
        Ok(frame)
    }

    /// Decodes the next audio chunk into interleaved signed 16-bit PCM at the
    /// track rate. Returns `None` at end of stream or when the input carries
    /// no audio track.
    pub fn next_audio(&mut self) -> Result<Option<NativeAudioChunk>, NativeMediaError> {
        let Some(output) = self.audio_output.clone() else {
            return Ok(None);
        };
        let mut markers = 0usize;
        loop {
            // SAFETY: the output belongs to the started reader owned by self.
            let Some(sample) = (unsafe { output.copyNextSampleBuffer() }) else {
                return match unsafe { self.reader.status() } {
                    AVAssetReaderStatus::Failed | AVAssetReaderStatus::Cancelled => Err(
                        NativeMediaError::Input("asset reader failed or was cancelled"),
                    ),
                    _ => Ok(None),
                };
            };
            let frames = usize::try_from(unsafe { sample.num_samples() })
                .map_err(|_| NativeMediaError::Unsupported("negative audio sample count"))?;
            if frames == 0 {
                markers += 1;
                if markers > MAX_MARKER_SAMPLES {
                    return Err(NativeMediaError::Unsupported(
                        "too many marker-only audio samples",
                    ));
                }
                continue;
            }
            if !unsafe { sample.data_is_ready() } {
                return Err(NativeMediaError::Unsupported(
                    "audio sample data is not ready",
                ));
            }
            let presentation = unsafe { sample.output_presentation_time_stamp() };
            let presentation_units = cm_time_units(presentation)?;
            let duration_units = cm_time_units(unsafe { sample.output_duration() })?;
            let format = unsafe { sample.format_description() }.ok_or(
                NativeMediaError::Unsupported("audio sample has no format description"),
            )?;
            validate_pcm_format(&format, self.audio_rate, self.audio_channels)?;
            let frame_bytes = self.audio_channels as usize * 2;
            let total = frames
                .checked_mul(frame_bytes)
                .ok_or(NativeMediaError::Unsupported("audio sample size overflows"))?;
            let expected_duration =
                frames as u128 * u128::from(MEDIA_UNITS_PER_SECOND) / u128::from(self.audio_rate);
            if duration_units.abs_diff(
                u64::try_from(expected_duration).map_err(|_| NativeMediaError::InvalidTimestamp)?,
            ) > 1
            {
                return Err(NativeMediaError::InvalidTimestamp);
            }
            if total > MAX_AUDIO_CHUNK_BYTES || total != unsafe { sample.total_sample_size() } {
                return Err(NativeMediaError::Unsupported(
                    "invalid bounded audio sample size",
                ));
            }
            let block = unsafe { sample.data_buffer() }.ok_or(NativeMediaError::Unsupported(
                "audio sample has no block buffer",
            ))?;
            if unsafe { block.data_length() } != total {
                return Err(NativeMediaError::Unsupported(
                    "audio block length does not match sample size",
                ));
            }
            if self
                .audio_end_units
                .is_some_and(|end| presentation_units.saturating_add(1) < end)
            {
                return Err(NativeMediaError::InvalidTimestamp);
            }
            let end = presentation_units
                .checked_add(duration_units)
                .ok_or(NativeMediaError::InvalidTimestamp)?;
            if end > self.duration_units.saturating_add(1) {
                return Err(NativeMediaError::InvalidTimestamp);
            }
            self.audio_end_units = Some(end);
            let (skip, presentation_units) = audio_seek_offset(
                presentation,
                frames,
                self.audio_rate,
                self.audio_drop_before,
            )?;
            if skip >= frames {
                continue;
            }
            let bytes = (frames - skip) * frame_bytes;
            let mut pcm = vec![0; bytes];
            // SAFETY: the destination points to `bytes` writable bytes and
            // the checked range lies within the sample's block buffer. This
            // API copies correctly across non-contiguous memory blocks.
            let status = unsafe {
                block.copy_data_bytes(
                    skip * frame_bytes,
                    bytes,
                    NonNull::new(pcm.as_mut_ptr().cast()).expect("nonempty audio copy"),
                )
            };
            if status != 0 {
                return Err(NativeMediaError::OsStatus {
                    operation: "CMBlockBufferCopyDataBytes",
                    status,
                });
            }
            let duration_units = u64::try_from(
                (frames - skip) as u128 * u128::from(MEDIA_UNITS_PER_SECOND)
                    / u128::from(self.audio_rate),
            )
            .map_err(|_| NativeMediaError::InvalidTimestamp)?;
            return Ok(Some(NativeAudioChunk {
                pcm,
                presentation_units,
                duration_units,
                sample_rate: self.audio_rate,
                channels: self.audio_channels,
                timing: NativeAudioTiming {
                    value: presentation.value as u64,
                    timescale: presentation.timescale as u32,
                    rate: self.audio_rate,
                    skipped: skip,
                },
            }));
        }
    }

    /// Bounded seek: repositions both tracks so the next decoded sample or
    /// frame is the first one at or after `target_units` (100-nanosecond
    /// units), trimming a straddling PCM chunk to its first eligible frame. The reader pipeline is rebuilt and decoding restarts from the
    /// beginning of the stream, dropping earlier output; this is exact and
    /// corruption-free but linear in the target position, which the bounded
    /// input size keeps small. A target beyond the container duration or one
    /// that overflows is refused explicitly.
    pub fn seek(&mut self, target_units: u64) -> Result<(), NativeMediaError> {
        if target_units > self.duration_units {
            return Err(NativeMediaError::SeekOutOfRange);
        }
        let (reader, video_output, audio_output, audio_rate, audio_channels, audio_format) =
            Self::build_reader(&self.asset, &self.video_track, self.audio_track.as_deref())?;
        // The replacement pipeline is fully initialized before changing the
        // current reader or decompression state.
        // A fresh decompression session is created lazily at the next frame;
        // reference-frame state never survives a rebuild.
        if let Some(session) = self.session.take() {
            // SAFETY: the session was created by this object and is invalidated
            // exactly once before its ownership is released.
            unsafe { session.invalidate() };
        }
        let old = std::mem::replace(&mut self.reader, reader);
        unsafe { old.cancelReading() };
        self.video_output = video_output;
        self.audio_output = audio_output;
        self.audio_rate = audio_rate;
        self.audio_channels = audio_channels;
        self.audio_format = audio_format;
        self.next_presentation = 0;
        self.pending_video.clear();
        self.audio_end_units = None;
        self.video_drop_before = target_units;
        self.audio_drop_before = target_units;
        Ok(())
    }
}

impl Drop for NativeAvDecoder {
    fn drop(&mut self) {
        if let Some(session) = self.session.take() {
            // SAFETY: the session was created by this object and is invalidated
            // exactly once before its CFRetained ownership is released.
            unsafe { session.invalidate() };
        }
        // SAFETY: the reader is a live object owned by this decoder.
        unsafe { self.reader.cancelReading() };
    }
}

type ReaderParts = (
    Retained<AVAssetReader>,
    Retained<AVAssetReaderTrackOutput>,
    Option<Retained<AVAssetReaderTrackOutput>>,
    u32,
    u32,
    Option<NativeAudioFormat>,
);

fn add_reader_output(
    reader: &AVAssetReader,
    output: &AVAssetReaderTrackOutput,
) -> Result<(), NativeMediaError> {
    // SAFETY: both objects belong to the same retained asset, and the reader
    // has not started. Confirm AVFoundation accepts the output first.
    if !unsafe { reader.canAddOutput(output) } {
        return Err(NativeMediaError::Unsupported(
            "asset reader cannot add track output",
        ));
    }
    unsafe { reader.addOutput(output) };
    Ok(())
}

type VideoPresentationIndex = (Vec<u64>, Option<(u32, u32)>);

/// Compressed AVAssetReader output is in decode order. Index the presentation
/// timestamps first; this permits synchronous VideoToolbox decoding and a
/// strictly bounded queue of frames awaiting their true presentation order.
fn video_presentation_index(
    asset: &AVURLAsset,
    track: &AVAssetTrack,
    stream_duration: u64,
) -> Result<VideoPresentationIndex, NativeMediaError> {
    // SAFETY: the retained asset owns the retained track. All operations
    // finish before the reader and its output are released.
    let reader = unsafe { AVAssetReader::assetReaderWithAsset_error(asset) }
        .map_err(|_| NativeMediaError::Input("AVAssetReader initialization failed"))?;
    let output = unsafe {
        AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(track, None)
    };
    add_reader_output(&reader, &output)?;
    if !unsafe { reader.startReading() } {
        return Err(NativeMediaError::Input("AVAssetReader failed to start"));
    }
    let mut index = Vec::new();
    let mut frame_rate = None;
    let mut variable_rate = false;
    let mut markers = 0usize;
    while let Some(sample) = unsafe { output.copyNextSampleBuffer() } {
        match unsafe { sample.num_samples() } {
            0 => {
                markers += 1;
                if markers > MAX_MARKER_SAMPLES {
                    return Err(NativeMediaError::Unsupported(
                        "too many marker-only samples",
                    ));
                }
            }
            1 => {
                if index.len() >= MAX_PRESENTATION_INDEX_FRAMES {
                    return Err(NativeMediaError::Unsupported(
                        "video presentation index bound exceeded",
                    ));
                }
                let duration = unsafe { sample.output_duration() };
                let rate = exact_frame_rate(duration)?;
                if index.is_empty() {
                    frame_rate = rate;
                } else if frame_rate != rate {
                    variable_rate = true;
                }
                let pts = cm_time_units(unsafe { sample.output_presentation_time_stamp() })?;
                let duration_units = cm_time_units(duration)?;
                if duration_units == 0
                    || duration_units > crate::MAX_FRAME_DURATION_UNITS
                    || pts
                        .checked_add(duration_units)
                        .is_none_or(|end| end > stream_duration.saturating_add(1))
                {
                    return Err(NativeMediaError::InvalidTimestamp);
                }
                index.push(pts);
            }
            _ => return Err(NativeMediaError::Unsupported("multi-frame video sample")),
        }
    }
    if unsafe { reader.status() } != AVAssetReaderStatus::Completed {
        return Err(NativeMediaError::Input(
            "video presentation index read failed",
        ));
    }
    index.sort_unstable();
    if index.is_empty() || index.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(NativeMediaError::InvalidTimestamp);
    }
    Ok((index, if variable_rate { None } else { frame_rate }))
}

fn exact_frame_rate(duration: CMTime) -> Result<Option<(u32, u32)>, NativeMediaError> {
    cm_time_units(duration)?;
    if duration.value == 0 {
        return Ok(None);
    }
    let numerator = duration.timescale as u64;
    let denominator = duration.value as u64;
    let (mut a, mut b) = (numerator, denominator);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    Ok(u32::try_from(numerator / a)
        .ok()
        .zip(u32::try_from(denominator / a).ok()))
}

/// Find the first PCM frame whose exact rational time is at or after the
/// requested timestamp, then convert that frame's absolute PTS to 100 ns.
fn audio_seek_offset(
    presentation: CMTime,
    frames: usize,
    rate: u32,
    target: u64,
) -> Result<(usize, u64), NativeMediaError> {
    let start = cm_time_units(presentation)?;
    if rate == 0 {
        return Err(NativeMediaError::InvalidTimestamp);
    }
    let timing = NativeAudioTiming {
        value: presentation.value as u64,
        timescale: presentation.timescale as u32,
        rate,
        skipped: 0,
    };
    let offset = timing.frame_at_or_after(target).min(frames);
    if offset >= frames {
        return Ok((frames, start));
    }
    Ok((
        offset,
        timing
            .time_at_frame(offset)
            .ok_or(NativeMediaError::InvalidTimestamp)?,
    ))
}

fn validate_pcm_format(
    format: &objc2_core_media::CMAudioFormatDescription,
    rate: u32,
    channels: u32,
) -> Result<(), NativeMediaError> {
    use objc2_core_audio_types::{
        kAudioFormatFlagIsBigEndian, kAudioFormatFlagIsFloat, kAudioFormatFlagIsNonInterleaved,
        kAudioFormatFlagIsSignedInteger, kAudioFormatLinearPCM,
    };
    // SAFETY: the format description is owned by the retained audio sample.
    let basic = unsafe {
        objc2_core_media::CMAudioFormatDescriptionGetStreamBasicDescription(format).as_ref()
    }
    .ok_or(NativeMediaError::Unsupported(
        "missing audio format details",
    ))?;
    if basic.mFormatID != kAudioFormatLinearPCM
        || basic.mSampleRate != f64::from(rate)
        || basic.mChannelsPerFrame != channels
        || basic.mBitsPerChannel != 16
        || basic.mBytesPerFrame != channels * 2
        || basic.mFramesPerPacket != 1
        || basic.mBytesPerPacket != channels * 2
        || basic.mFormatFlags & kAudioFormatFlagIsSignedInteger == 0
        || basic.mFormatFlags
            & (kAudioFormatFlagIsBigEndian
                | kAudioFormatFlagIsFloat
                | kAudioFormatFlagIsNonInterleaved)
            != 0
    {
        return Err(NativeMediaError::Unsupported(
            "audio output is not interleaved signed 16-bit PCM",
        ));
    }
    Ok(())
}

/// Reads the native rate and channel count of an audio track from its first
/// format description.
fn audio_track_format(
    track: &AVAssetTrack,
) -> Result<(u32, u32, NativeAudioFormat), NativeMediaError> {
    // SAFETY: the track is a live object; format descriptions are valid
    // CoreMedia objects owned by the track.
    let descriptions = unsafe { track.formatDescriptions() };
    if descriptions.count() == 0 {
        return Err(NativeMediaError::Unsupported(
            "audio track has no format description",
        ));
    }
    let mut rate = 0u32;
    let mut channels = 0u32;
    let mut format = None;
    for index in 0..descriptions.count() {
        let object = descriptions.objectAtIndex(index);
        // SAFETY: CMFormatDescription is a toll-free-bridged CFType, so the
        // array element's object representation is identical; the reference
        // is used only within this loop iteration while the array lives.
        let description = unsafe {
            &*((&*object) as *const objc2::runtime::AnyObject
                as *const objc2_core_media::CMAudioFormatDescription)
        };
        // SAFETY: the description is a valid audio format description.
        let basic = unsafe {
            objc2_core_media::CMAudioFormatDescriptionGetStreamBasicDescription(description)
        };
        if basic.is_null() {
            continue;
        }
        // SAFETY: the returned pointer is valid for the description lifetime.
        let basic = unsafe { &*basic };
        use objc2_core_audio_types::{
            kAudioFormatFlagIsFloat, kAudioFormatLinearPCM, kAudioFormatMPEG4AAC,
            kAudioFormatMPEG4AAC_HE, kAudioFormatMPEG4AAC_HE_V2,
        };
        let candidate_format = if basic.mFormatID == kAudioFormatLinearPCM {
            NativeAudioFormat::Pcm {
                bits_per_sample: basic.mBitsPerChannel,
                float: basic.mFormatFlags & kAudioFormatFlagIsFloat != 0,
            }
        } else if [
            kAudioFormatMPEG4AAC,
            kAudioFormatMPEG4AAC_HE,
            kAudioFormatMPEG4AAC_HE_V2,
        ]
        .contains(&basic.mFormatID)
        {
            NativeAudioFormat::Aac
        } else {
            return Err(NativeMediaError::Unsupported(
                "only AAC or PCM audio is supported",
            ));
        };
        let candidate_rate = basic.mSampleRate as u32;
        if basic.mSampleRate != f64::from(candidate_rate) {
            return Err(NativeMediaError::Unsupported(
                "audio sample rate is not integral",
            ));
        }
        let candidate_channels = basic.mChannelsPerFrame;
        if candidate_rate == 0 || candidate_channels == 0 {
            continue;
        }
        if rate != 0
            && (rate != candidate_rate
                || channels != candidate_channels
                || format != Some(candidate_format))
        {
            return Err(NativeMediaError::Unsupported(
                "audio format changes within a track",
            ));
        }
        rate = candidate_rate;
        channels = candidate_channels;
        format = Some(candidate_format);
    }
    if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&rate)
        || !(1..=MAX_AUDIO_CHANNELS).contains(&channels)
    {
        return Err(NativeMediaError::Unsupported(
            "audio track rate or channels outside bounds",
        ));
    }
    let format = format.ok_or(NativeMediaError::Unsupported("missing audio format"))?;
    Ok((rate, channels, format))
}

use crate::{MAX_SAMPLE_RATE, MIN_SAMPLE_RATE};

/// Builds the uncompressed signed-16-bit little-endian interleaved LPCM
/// output settings for one audio track.
fn pcm_output_settings(
    rate: u32,
    channels: u32,
) -> Result<CFRetained<CFDictionary>, NativeMediaError> {
    use objc2_core_audio_types::kAudioFormatLinearPCM;
    let format = cf_number_i32(kAudioFormatLinearPCM as i32)?;
    let rate = cf_number_i32(rate as i32)?;
    let channels = cf_number_i32(channels as i32)?;
    let depth = cf_number_i32(16)?;
    let zero = cf_number_i32(0)?;
    // SAFETY: the keys are stable public constants and the values live CF
    // objects; the transmute of CFNumber to CFType is valid because CFNumber
    // is a CFType subclass with identical representation.
    unsafe {
        let pairs: [(&'static CFString, &objc2_core_foundation::CFType); 7] = [
            (
                AVFormatIDKey,
                &*(&*format as *const _ as *const objc2_core_foundation::CFType),
            ),
            (
                AVSampleRateKey,
                &*(&*rate as *const _ as *const objc2_core_foundation::CFType),
            ),
            (
                AVNumberOfChannelsKey,
                &*(&*channels as *const _ as *const objc2_core_foundation::CFType),
            ),
            (
                AVLinearPCMBitDepthKey,
                &*(&*depth as *const _ as *const objc2_core_foundation::CFType),
            ),
            (
                AVLinearPCMIsFloatKey,
                &*(&*zero as *const _ as *const objc2_core_foundation::CFType),
            ),
            (
                AVLinearPCMIsBigEndianKey,
                &*(&*zero as *const _ as *const objc2_core_foundation::CFType),
            ),
            (
                AVLinearPCMIsNonInterleaved,
                &*(&*zero as *const _ as *const objc2_core_foundation::CFType),
            ),
        ];
        cf_dictionary_of(&pairs)
    }
}

fn create_bgra_hardware_session(
    format: &objc2_core_media::CMVideoFormatDescription,
    state: &mut CallbackState,
) -> Result<SessionParts, NativeMediaError> {
    let specification = hardware_decoder_specification()?;
    let pixel_format = cf_number_i32(kCVPixelFormatType_32BGRA as i32)?;
    // SAFETY: CFNumber-to-CFType casts are representation-identical CFType
    // subclass references; the keys are stable public CoreVideo constants.
    let destination = unsafe {
        let pairs: [(&CFString, &objc2_core_foundation::CFType); 1] = [(
            kCVPixelBufferPixelFormatTypeKey,
            &*(&*pixel_format as *const _ as *const objc2_core_foundation::CFType),
        )];
        cf_dictionary_of(&pairs)?
    };
    let callback = VTDecompressionOutputCallbackRecord {
        decompressionOutputCallback: Some(decompression_output),
        decompressionOutputRefCon: (state as *mut CallbackState).cast(),
    };
    let mut raw_session = ptr::null_mut();
    // SAFETY: same invariants as create_hardware_session, with an additional
    // valid destination-attributes dictionary.
    let status = unsafe {
        VTDecompressionSession::create(
            None,
            format,
            Some(&specification),
            Some(&destination),
            &callback,
            NonNull::from(&mut raw_session),
        )
    };
    if status != 0 {
        return Err(NativeMediaError::OsStatus {
            operation: "VTDecompressionSessionCreate",
            status,
        });
    }
    let session = NonNull::new(raw_session)
        .map(|ptr| unsafe { CFRetained::from_raw(ptr) })
        .ok_or(NativeMediaError::Unsupported(
            "VideoToolbox returned no session",
        ))?;
    let hardware = verify_hardware_decoder(&session)?;
    if !hardware {
        return Err(NativeMediaError::Unsupported(
            "VideoToolbox did not select a hardware decoder",
        ));
    }
    Ok((session, hardware))
}

impl Drop for NativeVideoDecoder {
    fn drop(&mut self) {
        if let Some(session) = self.session.take() {
            // SAFETY: the session was created by this object and is invalidated
            // exactly once before its CFRetained ownership is released.
            unsafe { session.invalidate() };
        }
        // SAFETY: the reader is a live object owned by this decoder.
        unsafe { self.reader.cancelReading() };
    }
}

type SessionParts = (CFRetained<VTDecompressionSession>, bool);

fn create_hardware_session(
    format: &objc2_core_media::CMVideoFormatDescription,
    state: &mut CallbackState,
) -> Result<SessionParts, NativeMediaError> {
    let specification = hardware_decoder_specification()?;
    let callback = VTDecompressionOutputCallbackRecord {
        decompressionOutputCallback: Some(decompression_output),
        decompressionOutputRefCon: (state as *mut CallbackState).cast(),
    };
    let mut raw_session = ptr::null_mut();
    // SAFETY: all pointers are valid for the duration of the call. The output
    // callback record references a static function and stable boxed state. On
    // success, the returned session follows the Create rule and is wrapped in
    // CFRetained exactly once.
    let status = unsafe {
        VTDecompressionSession::create(
            None,
            format,
            Some(&specification),
            None,
            &callback,
            NonNull::from(&mut raw_session),
        )
    };
    if status != 0 {
        return Err(NativeMediaError::OsStatus {
            operation: "VTDecompressionSessionCreate",
            status,
        });
    }
    let session = NonNull::new(raw_session)
        .map(|ptr| unsafe { CFRetained::from_raw(ptr) })
        .ok_or(NativeMediaError::Unsupported(
            "VideoToolbox returned no session",
        ))?;
    let hardware = verify_hardware_decoder(&session)?;
    if !hardware {
        return Err(NativeMediaError::Unsupported(
            "VideoToolbox did not select a hardware decoder",
        ));
    }
    Ok((session, hardware))
}

fn hardware_decoder_specification() -> Result<CFRetained<CFDictionary>, NativeMediaError> {
    // SAFETY: these immutable CoreFoundation constants are valid for the life
    // of the process. Raw arrays live for the CFDictionaryCreate call, which
    // retains both key and value through the standard callbacks.
    unsafe {
        let key = kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder;
        let value = kCFBooleanTrue.ok_or(NativeMediaError::Unsupported(
            "kCFBooleanTrue is unavailable",
        ))?;
        let mut keys = [(key as *const CFString).cast::<c_void>()];
        let mut values = [(value as *const CFBoolean).cast::<c_void>()];
        CFDictionary::new(
            None,
            keys.as_mut_ptr(),
            values.as_mut_ptr(),
            1,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        )
        .ok_or(NativeMediaError::Unsupported(
            "cannot create hardware decoder specification",
        ))
    }
}

fn verify_hardware_decoder(
    session: &CFRetained<VTDecompressionSession>,
) -> Result<bool, NativeMediaError> {
    // SAFETY: VTSession is an opaque CFType view of the same valid session
    // object. No ownership is transferred by this reference cast.
    let session_cf = unsafe { &*(CFRetained::as_ptr(session).as_ptr() as *const VTSession) };
    let mut raw_value: *mut CFType = ptr::null_mut();
    // SAFETY: `raw_value` is valid writable memory and receives a copy-rule
    // CF object on success. The property key is a static VideoToolbox constant.
    let status = unsafe {
        VTSessionCopyProperty(
            session_cf,
            kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder,
            None,
            (&mut raw_value as *mut *mut CFType).cast::<c_void>(),
        )
    };
    if status != 0 {
        return Err(NativeMediaError::OsStatus {
            operation: "VTSessionCopyProperty",
            status,
        });
    }
    let value = NonNull::new(raw_value)
        .map(|ptr| unsafe { CFRetained::from_raw(ptr) })
        .ok_or(NativeMediaError::Unsupported(
            "hardware decoder property is missing",
        ))?;
    let boolean = value.downcast::<CFBoolean>().map_err(|_| {
        NativeMediaError::Unsupported("hardware decoder property is not a CFBoolean")
    })?;
    Ok(boolean.value())
}
#[cfg(test)]
mod tests {
    use super::*;

    fn time(value: i64, timescale: i32) -> CMTime {
        CMTime {
            value,
            timescale,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        }
    }

    #[test]
    fn core_media_time_converts_to_exact_hundred_nanosecond_units() {
        assert_eq!(cm_time_units(time(1, 30)).unwrap(), 333_333);
        assert_eq!(cm_time_units(time(1, 48_000)).unwrap(), 208);
        assert_eq!(cm_time_units(time(0, 600)).unwrap(), 0);
    }

    #[test]
    fn invalid_core_media_time_is_rejected() {
        let mut invalid = time(1, 30);
        invalid.flags = CMTimeFlags(0);
        assert_eq!(
            cm_time_units(invalid),
            Err(NativeMediaError::InvalidTimestamp)
        );
        let mut indefinite = time(1, 30);
        indefinite.flags |= CMTimeFlags::Indefinite;
        assert_eq!(
            cm_time_units(indefinite),
            Err(NativeMediaError::InvalidTimestamp)
        );
        assert_eq!(
            cm_time_units(time(-1, 30)),
            Err(NativeMediaError::InvalidTimestamp)
        );
        assert_eq!(
            cm_time_units(time(1, 0)),
            Err(NativeMediaError::InvalidTimestamp)
        );
    }

    #[test]
    fn audio_seek_rounds_to_first_eligible_pcm_frame() {
        // 48 kHz frame timestamps are 208 + 1/3 100 ns units apart.
        assert_eq!(
            audio_seek_offset(time(0, 48_000), 1024, 48_000, 208).unwrap(),
            (1, 208)
        );
        assert_eq!(
            audio_seek_offset(time(0, 48_000), 1024, 48_000, 209).unwrap(),
            (2, 416)
        );
        assert_eq!(
            audio_seek_offset(time(1024, 48_000), 1024, 48_000, 300_000).unwrap(),
            (416, 300_000)
        );
        assert_eq!(
            audio_seek_offset(time(0, 48_000), 1024, 48_000, 1_000_000).unwrap(),
            (1024, 0)
        );
    }

    #[test]
    fn fourcc_uses_big_endian_media_order() {
        assert_eq!(fourcc(b"avc1"), 0x6176_6331);
    }
}
