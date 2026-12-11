// SPDX-License-Identifier: GPL-3.0-or-later

//! Original compiled Win64 Media Foundation guest. Expected pictures and
//! frequencies come from the arithmetic in the fixture generator.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use xenora_loader::graphics::GraphicsBackendId;
use xenora_loader::graphics::dxgi::DxgiPresentedFrame;
use xenora_loader::services::{
    MockClock, PackageDriveConfig, ServicesState, register_standard_services,
};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};
use xenora_loader::{ExitReason, ImportRegistry};

#[derive(Clone, Copy)]
enum Engine {
    Interpreter,
    Dbt,
}

const PLAYBACK: &[u8] = include_bytes!("../../../fixtures/pe/media-foundation/playback.exe");
const RELEASED: &[u8] = include_bytes!("../../../fixtures/pe/media-foundation/released.exe");
const SHUTDOWN: &[u8] = include_bytes!("../../../fixtures/pe/media-foundation/shutdown.exe");
const PACKAGE: &[u8] = include_bytes!("../../../fixtures/pe/media-foundation/package.exe");
const MEDIA: &[u8] = include_bytes!("../../../fixtures/media/echo-h264-aac.mp4");

fn state() -> Arc<ServicesState> {
    Arc::new(ServicesState::new(Arc::new(MockClock::new(0))))
}

fn execute(guest: &[u8], state: Arc<ServicesState>, engine: Engine) -> ExitReason {
    let mut registry = ImportRegistry::new();
    register_standard_services(&mut registry, Arc::clone(&state));
    let layout = StartupLayout {
        image_base: 0x1_4000_0000,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    };
    let result = match engine {
        Engine::Interpreter => run_synthetic_startup_interpreted_scheduled(
            guest,
            layout,
            registry,
            state,
            20_000_000,
            128,
            |_| {},
        ),
        Engine::Dbt => {
            run_synthetic_startup_scheduled(guest, layout, registry, state, 20_000_000, 128, |_| {})
        }
    }
    .expect("start original Media Foundation guest");
    if matches!(engine, Engine::Dbt) {
        assert!(result.dbt_metrics.dbt_dispatches > 0);
    }
    result.execution.exit_reason
}

fn check_pixels(frames: &[DxgiPresentedFrame], backend: GraphicsBackendId) {
    assert_eq!(frames.len(), 6);
    for (index, frame) in frames.iter().enumerate() {
        assert_eq!(frame.sequence, index as u64 + 1);
        assert_eq!(frame.swapchain, frames[0].swapchain);
        assert_eq!((frame.width, frame.height, frame.format), (32, 32, 28));
        assert_eq!(frame.backend, backend);
        assert_eq!(frame.pixels.len(), 32 * 32 * 4);
        let left = [
            96 + index as u8 * 8,
            160 - index as u8 * 8,
            64 + index as u8 * 16,
        ];
        let right = left.map(|channel| 255 - channel);
        // Centers of the constant regions avoid the H.264 chroma boundary.
        // Native decoder evidence documents a 16-channel quantization bound.
        for (column, expected) in [(8, left), (24, right)] {
            let offset = (16 * 32 + column) * 4;
            let actual = &frame.pixels[offset..offset + 4];
            for (color, desired) in actual.iter().zip(expected) {
                assert!(
                    color.abs_diff(desired) <= 16,
                    "frame {index} at column {column}: {actual:?} vs {expected:?}"
                );
            }
            assert_eq!(actual[3], 255);
        }
    }
}

fn check_audio(samples: &[f32]) {
    // AAC priming can shift the phase. The center of the rendered PCM
    // therefore uses phase-independent sinusoidal amplitude.
    let frames = samples.len() / 2;
    assert!(
        (9_300..=10_560).contains(&frames),
        "rendered {frames} frames"
    );
    let amplitude = |channel: usize, frequency: f64| {
        let mut cosine = 0.0;
        let mut sine = 0.0;
        let count = frames / 2;
        for n in 0..count {
            let value = f64::from(samples[2 * (frames / 4 + n) + channel]);
            let phase = std::f64::consts::TAU * frequency * n as f64 / 48_000.0;
            cosine += value * phase.cos();
            sine += value * phase.sin();
        }
        2.0 * cosine.hypot(sine) / count as f64
    };
    let left = amplitude(0, 480.0);
    let right = amplitude(1, 960.0);
    // Input samples have amplitude 8000 / 32768 in both channels.
    assert!((0.15..=0.33).contains(&left), "left amplitude {left}");
    assert!((0.15..=0.33).contains(&right), "right amplitude {right}");
    assert!(left > 5.0 * amplitude(0, 960.0));
    assert!(right > 5.0 * amplitude(1, 480.0));
}

fn verify(
    state: Arc<ServicesState>,
    engine: Engine,
    backend: GraphicsBackendId,
) -> (Vec<DxgiPresentedFrame>, Vec<f32>) {
    let reason = execute(PLAYBACK, Arc::clone(&state), engine);
    assert_eq!(
        reason,
        ExitReason::ProcessExit(0),
        "see guest entry.c line checks"
    );
    assert_eq!(state.exit_status(), Some(0));
    assert!(!state.has_started_wasapi());
    assert_eq!(state.file_contents("C:\\echo.mp4").as_deref(), Some(MEDIA));
    let frames = {
        let graphics = state.graphics.lock().unwrap();
        assert_eq!(graphics.dxgi_total_presented_frames(), 6);
        graphics
            .dxgi_presented_frames()
            .iter()
            .cloned()
            .collect::<Vec<_>>()
    };
    check_pixels(&frames, backend);
    let audio = state.take_guest_audio_samples();
    check_audio(&audio);
    (frames, audio)
}

#[test]
fn original_media_guest_on_both_cpu_engines() {
    let (dbt_frames, dbt_audio) =
        verify(state(), Engine::Dbt, GraphicsBackendId::SoftwareReference);
    let (interpreted_frames, interpreted_audio) = verify(
        state(),
        Engine::Interpreter,
        GraphicsBackendId::SoftwareReference,
    );
    for (left, right) in dbt_frames.iter().zip(interpreted_frames) {
        assert_eq!(left.pixels, right.pixels);
    }
    assert_eq!(dbt_audio, interpreted_audio);
}

#[test]
fn invalid_lifetime_operations_are_rejected() {
    for engine in [Engine::Interpreter, Engine::Dbt] {
        assert_eq!(
            execute(RELEASED, state(), engine),
            ExitReason::IllegalInstruction(0xfe)
        );
        assert_eq!(
            execute(SHUTDOWN, state(), engine),
            ExitReason::ProcessExit(0)
        );
    }
}

struct PackageDirectory(PathBuf);

impl PackageDirectory {
    fn new() -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("mf-package-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("package")).unwrap();
        fs::write(root.join("package/echo.mp4"), MEDIA).unwrap();
        fs::write(
            root.join("package/invalid.mp4"),
            b"invalid original test bytes",
        )
        .unwrap();
        // Even valid media immediately outside the mount must be inaccessible.
        fs::write(root.join("outside.mp4"), MEDIA).unwrap();
        Self(root)
    }
}

impl Drop for PackageDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn original_media_is_admitted_only_inside_the_package_drive() {
    let directory = PackageDirectory::new();
    let package = directory.0.join("package");
    for engine in [Engine::Interpreter, Engine::Dbt] {
        let state = state();
        state
            .mount_package_drive(&PackageDriveConfig {
                package_root: package.clone(),
                overlay_root: None,
            })
            .unwrap();
        assert_eq!(
            execute(PACKAGE, Arc::clone(&state), engine),
            ExitReason::ProcessExit(0),
            "see package checks in guest entry.c"
        );
        assert_eq!(state.exit_status(), Some(0));
        assert_eq!(
            state.graphics.lock().unwrap().dxgi_total_presented_frames(),
            0
        );
        assert_eq!(fs::read(package.join("echo.mp4")).unwrap(), MEDIA);
        assert_eq!(
            fs::read(package.join("invalid.mp4")).unwrap(),
            b"invalid original test bytes"
        );
        assert_eq!(fs::read(directory.0.join("outside.mp4")).unwrap(), MEDIA);
    }
}

#[cfg(feature = "gpu-tests")]
#[test]
fn original_media_guest_presents_native_metal_frames() {
    use xenora_loader::graphics::dxgi::DxgiPresentRequest;
    use xenora_loader::graphics::{GraphicsError, TextureFormat};
    use xenora_metal::sampler::MetalSampler;
    use xenora_metal::texture_pipeline::{MetalRgba8Texture, Rgba8MipLevel, Rgba8TextureDesc};
    use xenora_metal::{NativeCompute, presentation::MetalGuestPresenter};
    use xenora_shader::{Architecture, PIXEL_ENTRY_POINT, VERTEX_ENTRY_POINT, compile_graphics};

    // Public GFX1030 instructions interpolate parameter 0's xy, then sample
    // that guest-bound texture at LOD 0 and export the sampled color. These
    // are the existing original shader bytes from guest_textured_path.rs.
    let pixel_stage = [
        0x00, 0x00, 0x08, 0xc8, 0x01, 0x00, 0x09, 0xc8, 0x00, 0x01, 0x0c, 0xc8, 0x01, 0x01, 0x0d,
        0xc8, 0x08, 0x0f, 0x9c, 0xf0, 0x02, 0x04, 0x40, 0x00, 0x0f, 0x18, 0x00, 0xf8, 0x04, 0x05,
        0x06, 0x07, 0x00, 0x00, 0x81, 0xbf,
    ];
    let msl = compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../fixtures/rdna2/x9-varying-vs.bin"),
        &pixel_stage,
    )
    .expect("compile translated sampling shader")
    .msl;
    let (reference_frames, reference_audio) =
        verify(state(), Engine::Dbt, GraphicsBackendId::SoftwareReference);
    let state = state();
    let gpu = Arc::new(NativeCompute::new().expect("native Metal device"));
    let presenter = MetalGuestPresenter::new(Arc::clone(&gpu)).expect("native guest presenter");
    eprintln!("Media Foundation witness on {}", gpu.device_name());
    {
        let mut graphics = state.graphics.lock().unwrap();
        graphics.set_metal_textured_backend(move |draw| {
            assert_eq!(draw.texture.format, TextureFormat::Rgba8Unorm);
            let error =
                |error: xenora_metal::MetalError| GraphicsError::BackendError(error.to_string());
            let width = draw.texture.width as usize;
            let height = draw.texture.height as usize;
            let sampler =
                MetalSampler::new(gpu.device(), xenora_texture::SamplerDesc::nearest_clamp())
                    .map_err(error)?;
            let desc = Rgba8TextureDesc::new(width, height, 1).map_err(error)?;
            let level = Rgba8MipLevel::new_packed(0, width, height, draw.texture.bytes);
            let texture = MetalRgba8Texture::upload(gpu.device(), desc, &[level]).map_err(error)?;
            gpu.render_rgba8_sampled(
                &msl,
                [VERTEX_ENTRY_POINT, PIXEL_ENTRY_POINT],
                &draw.positions,
                &draw.texcoords,
                [draw.viewport.0, draw.viewport.1],
                draw.clear_color,
                Some((&texture, &sampler)),
            )
            .map_err(error)
        });
        graphics.set_dxgi_present_backend(move |request| {
            match request {
                DxgiPresentRequest::Present(frame) => presenter
                    .present(frame.swapchain, frame.width, frame.height, &frame.pixels)
                    .map(Some),
                DxgiPresentRequest::Release(chain) => presenter.release(chain).map(|()| None),
            }
            .map_err(|error| GraphicsError::BackendError(error.to_string()))
        });
    }
    let (native_frames, native_audio) = verify(state, Engine::Dbt, GraphicsBackendId::MetalNative);
    assert_eq!(native_frames.len(), reference_frames.len());
    assert_eq!(native_audio.len(), reference_audio.len());
    let mut different_bytes = 0;
    let mut max_pixel_difference = 0;
    for (native, reference) in native_frames.iter().zip(&reference_frames) {
        assert_eq!(native.pixels.len(), reference.pixels.len());
        for (actual, expected) in native.pixels.iter().zip(&reference.pixels) {
            different_bytes += usize::from(actual != expected);
            max_pixel_difference = max_pixel_difference.max(actual.abs_diff(*expected));
        }
    }
    let mut different_audio_samples = 0;
    let mut max_audio_difference = 0.0_f32;
    for (actual, expected) in native_audio.iter().zip(&reference_audio) {
        different_audio_samples += usize::from(actual.to_bits() != expected.to_bits());
        max_audio_difference = max_audio_difference.max((actual - expected).abs());
    }
    eprintln!(
        "Native Metal vs DBT software: {different_bytes} different pixel bytes, max delta          {max_pixel_difference}; {different_audio_samples} different PCM samples, max delta          {max_audio_difference}"
    );
    assert_eq!(different_bytes, 0);
    assert_eq!(different_audio_samples, 0);
}
