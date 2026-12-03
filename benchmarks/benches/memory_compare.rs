// SPDX-License-Identifier: GPL-3.0-or-later

//! Comparative memory-path and BC-detiling benchmark.
//!
//! Run on an idle Apple Silicon machine with validation off:
//!
//! ```sh
//! MTL_DEBUG_LAYER=0 MTL_SHADER_VALIDATION=0 \
//!     cargo bench --locked -p xenora-benchmarks --bench memory_compare
//! ```
//!
//! Two suites:
//!
//! - `memory`: allocation, upload and readback of identical 64 KiB payloads
//!   through a placement `HeapArena`, raw shared `MTLBuffer` churn and
//!   `UmaSharedBuffer` zero-copy storage.
//! - `detile`: GPU `detile_tiled_bc` versus the independent CPU
//!   `linearize_cpu` reference for 512×512 RDNA 2 tiled BC1 and BC7 textures
//!   in 4 KiB and 64 KiB swizzles.
//!
//! Every payload is verified before timing; a mismatch aborts the benchmark
//! rather than reporting a number.

use std::time::Instant;

use xenora_metal::{
    BcFormat, GuestGpuAddress, HeapArena, HeapConfig, NativeBuffer, NativeCompute, SwizzleMode,
    TiledBcTextureDesc, TiledBcTextureLayout, TiledBcUpload, UmaSharedBuffer,
};

const PAYLOAD_WORDS: usize = 16 * 1024;
const PAYLOAD_BYTES: usize = PAYLOAD_WORDS * 4;
const MEMORY_SLOTS: usize = 16;
const MEMORY_ROUNDS: usize = 30;
/// Untimed rounds run before the memory samples.
const MEMORY_WARMUPS: usize = 3;
const DETILE_DIMENSION: usize = 512;
const CPU_REPETITIONS: usize = 40;
const GPU_REPETITIONS: usize = 15;

#[derive(Clone, Copy)]
struct Stats {
    min: f64,
    median: f64,
    p95: f64,
}

impl Stats {
    fn from_samples(mut samples: Vec<f64>) -> Self {
        samples.sort_by(|left, right| left.total_cmp(right));
        Self {
            min: samples[0],
            median: percentile(&samples, 0.5),
            p95: percentile(&samples, 0.95),
        }
    }
}

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    let last = sorted.len() - 1;
    let index = ((last as f64) * fraction).round() as usize;
    sorted[index.min(last)]
}

fn payload(seed: u32) -> Vec<u32> {
    (0..PAYLOAD_WORDS as u32)
        .map(|index| index.wrapping_mul(0x9e37_79b9).wrapping_add(seed))
        .collect()
}

fn main() {
    let compute = NativeCompute::new().expect("native Metal device");
    println!(
        "memory_compare device=\"{}\" macOS={} Xcode={} MTL_DEBUG_LAYER={} MTL_SHADER_VALIDATION={}",
        compute.device_name(),
        macos_version(),
        xcode_version(),
        std::env::var("MTL_DEBUG_LAYER").unwrap_or_else(|_| "unset".to_owned()),
        std::env::var("MTL_SHADER_VALIDATION").unwrap_or_else(|_| "unset".to_owned()),
    );
    memory_scenario(&compute);
    detile_scenario(&compute);
}

fn memory_scenario(compute: &NativeCompute) {
    let heap = HeapArena::new(
        compute,
        HeapConfig::native_shared(PAYLOAD_BYTES * MEMORY_SLOTS),
    )
    .expect("placement heap arena");

    let mut raw_samples = Vec::new();
    let mut heap_samples = Vec::new();
    let mut uma_samples = Vec::new();
    for round in 0..MEMORY_WARMUPS + MEMORY_ROUNDS {
        let words = payload(round as u32);

        let started = Instant::now();
        for slot in 0..MEMORY_SLOTS {
            let mut buffer =
                NativeBuffer::new(compute.device(), PAYLOAD_BYTES).expect("raw buffer");
            buffer.write_words(&words).expect("raw payload write");
            assert_eq!(
                buffer.read_words(PAYLOAD_WORDS).expect("raw readback"),
                words,
                "raw buffer round {round} slot {slot}"
            );
        }
        raw_samples.push(started.elapsed().as_secs_f64() * 1_000.0);

        let started = Instant::now();
        for slot in 0..MEMORY_SLOTS {
            let address = GuestGpuAddress(0x10_000 + (slot as u64) * (PAYLOAD_BYTES as u64));
            let mut buffer = heap
                .allocate_buffer(address, PAYLOAD_BYTES)
                .expect("heap buffer");
            buffer.write_words(&words).expect("heap payload write");
            assert_eq!(
                buffer.read_words(PAYLOAD_WORDS).expect("heap readback"),
                words,
                "heap round {round} slot {slot}"
            );
            buffer.release();
        }
        heap_samples.push(started.elapsed().as_secs_f64() * 1_000.0);

        let started = Instant::now();
        for _ in 0..MEMORY_SLOTS {
            let mut buffer = UmaSharedBuffer::allocate_aligned(compute.device(), PAYLOAD_BYTES)
                .expect("UMA buffer");
            buffer
                .as_u32_slice_mut()
                .expect("UMA word view")
                .copy_from_slice(&words);
            assert_eq!(
                buffer.as_u32_slice().expect("UMA read view"),
                words,
                "UMA round {round}"
            );
        }
        uma_samples.push(started.elapsed().as_secs_f64() * 1_000.0);
    }
    assert_eq!(heap.stats().active_allocations, 0);

    for (name, mut samples) in [
        ("raw-buffer", raw_samples),
        ("heap-arena", heap_samples),
        ("uma-zero-copy", uma_samples),
    ] {
        samples.drain(..MEMORY_WARMUPS);
        report_memory(name, Stats::from_samples(samples));
    }
}

/// One round allocates, writes, verifies and releases [`MEMORY_SLOTS`]
/// payloads; throughput counts each payload once.
fn report_memory(name: &str, stats: Stats) {
    let bytes = (MEMORY_SLOTS * PAYLOAD_BYTES) as f64;
    println!(
        "memory_compare suite=memory path={name} warmups={MEMORY_WARMUPS} samples={MEMORY_ROUNDS} \
         allocations_per_round={MEMORY_SLOTS} payload_bytes={PAYLOAD_BYTES} \
         round_ms min={:.4} median={:.4} p95={:.4} \
         throughput_mib_per_second={:.1}",
        stats.min,
        stats.median,
        stats.p95,
        bytes / (stats.median / 1_000.0) / (1024.0 * 1024.0),
    );
}

fn detile_scenario(compute: &NativeCompute) {
    for format in [BcFormat::Bc1, BcFormat::Bc7] {
        for swizzle in [SwizzleMode::Block4KBS, SwizzleMode::Block64KBS] {
            let desc = TiledBcTextureDesc {
                width: DETILE_DIMENSION,
                height: DETILE_DIMENSION,
                mips: 1,
                layers: 1,
                format,
                swizzle,
                pipe_bank_xor: 0,
            };
            let layout = TiledBcTextureLayout::new(desc).expect("tiled layout");
            let footprint = layout.footprint(0, 0).expect("base footprint");
            let linear_len = footprint
                .blocks_x
                .checked_mul(footprint.block_rows)
                .and_then(|blocks| blocks.checked_mul(format.block_bytes()))
                .expect("linear length");
            let linear: Vec<u8> = (0..linear_len)
                .map(|index| (index as u8).wrapping_mul(17).wrapping_add(3))
                .collect();
            let tiled = footprint
                .surface
                .tile_from_linear(&linear)
                .expect("tile payload");
            assert_eq!(tiled.len(), footprint.tiled_bytes);
            let upload = TiledBcUpload::new(&layout, &tiled).expect("upload");
            let cpu_reference = upload.linearize_cpu(0, 0).expect("CPU detile");
            assert_eq!(cpu_reference, linear);

            let (gpu_bytes, report) = compute.detile_tiled_bc(&upload).expect("GPU detile");
            assert_eq!(
                gpu_bytes, cpu_reference,
                "GPU and CPU detile disagree for {format:?} {swizzle:?}"
            );
            assert_eq!(report.blocks, footprint.blocks_x * footprint.block_rows);

            let mut cpu_samples = Vec::with_capacity(CPU_REPETITIONS);
            for _ in 0..CPU_REPETITIONS {
                let started = Instant::now();
                let detiled = upload.linearize_cpu(0, 0).expect("CPU detile");
                cpu_samples.push(started.elapsed().as_secs_f64() * 1_000.0);
                assert_eq!(detiled, cpu_reference);
            }
            let mut gpu_samples = Vec::with_capacity(GPU_REPETITIONS);
            for _ in 0..GPU_REPETITIONS {
                let started = Instant::now();
                let (detiled, _) = compute.detile_tiled_bc(&upload).expect("GPU detile");
                gpu_samples.push(started.elapsed().as_secs_f64() * 1_000.0);
                assert_eq!(detiled, cpu_reference);
            }
            let linear_mib = linear_len as f64 / (1024.0 * 1024.0);
            let cpu = Stats::from_samples(cpu_samples);
            let gpu = Stats::from_samples(gpu_samples);
            println!(
                "memory_compare suite=detile format={format:?} swizzle={swizzle:?} \
                 warmups=1 cpu_samples={CPU_REPETITIONS} gpu_samples={GPU_REPETITIONS} \
                 blocks={} tiled_bytes={} linear_bytes={} \
                 cpu_ms min={:.4} median={:.4} p95={:.4} cpu_mib_per_second={:.1} \
                 gpu_ms min={:.4} median={:.4} p95={:.4} gpu_mib_per_second={:.1}",
                report.blocks,
                report.tiled_bytes,
                report.linear_bytes,
                cpu.min,
                cpu.median,
                cpu.p95,
                linear_mib / (cpu.median / 1_000.0),
                gpu.min,
                gpu.median,
                gpu.p95,
                linear_mib / (gpu.median / 1_000.0),
            );
        }
    }
}

fn xcode_version() -> String {
    std::process::Command::new("xcodebuild")
        .arg("-version")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .next()
                .and_then(|line| line.strip_prefix("Xcode "))
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "unknown".to_owned())
}

fn macos_version() -> String {
    std::process::Command::new("sw_vers")
        .arg("-productVersion")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_else(|| "unknown".to_owned())
}
