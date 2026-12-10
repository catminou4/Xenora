// SPDX-License-Identifier: GPL-3.0-or-later

//! Correctness-gated comparison of bounded indexed, mesh and indirect render paths.
//!
//! These are fixed synthetic witnesses, not representative game workloads. Every
//! timed call renders and synchronously reads back a tiny 8 by 8 target, so the
//! numbers primarily expose submission/readback overhead on this host. They are
//! useful as a local regression baseline, not as GPU throughput evidence.

use std::time::Instant;

use xenora_dxil::interp::{Bindings, render_meshlets, render_triangle, run_mesh_pipeline};
use xenora_dxil::msl::{compile_mesh_pipeline, compile_raster};
use xenora_dxil::parse_dxbc;
use xenora_metal::NativeCompute;

const EXTENT: [usize; 2] = [8, 8];
const CLEAR: [u8; 4] = [19, 37, 73, 255];
const POSITIONS: [[f32; 4]; 3] = [
    [-1.0, -1.0, 0.0, 1.0],
    [3.0, -1.0, 0.0, 1.0],
    [-1.0, 3.0, 0.0, 1.0],
];
const COLOR: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
const WARMUPS: usize = 5;
const SAMPLES: usize = 30;

#[derive(Clone, Copy)]
struct Stats {
    min: f64,
    median: f64,
    p95: f64,
}

impl Stats {
    fn from_samples(mut samples: Vec<f64>) -> Self {
        samples.sort_by(f64::total_cmp);
        Self {
            min: samples[0],
            median: percentile(&samples, 0.5),
            p95: percentile(&samples, 0.95),
        }
    }
}

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    let last = sorted.len() - 1;
    sorted[((last as f64) * fraction).round() as usize]
}

fn report(device: &str, name: &str, samples: Vec<f64>) {
    let stats = Stats::from_samples(samples);
    println!(
        "mesh_paths device=\"{}\" case={name} warmups={WARMUPS} samples={SAMPLES} extent=8x8 host_sync_ms min={:.4} median={:.4} p95={:.4}",
        device, stats.min, stats.median, stats.p95,
    );
}

fn main() {
    let device = NativeCompute::new().expect("native Metal device");
    println!(
        "mesh_paths device=\"{}\" protocol=synchronous-submit-readback workload=bounded-synthetic-note-cases-not-identical",
        device.device_name()
    );
    raster_cases(&device);
    mesh_case(&device);
}

fn raster_cases(device: &NativeCompute) {
    let vertex = parse_dxbc(include_bytes!("../../fixtures/dxil/vertex.dxil")).unwrap();
    let pixel = parse_dxbc(include_bytes!("../../fixtures/dxil/pixel.dxil")).unwrap();
    let mut bindings = Bindings {
        cbv: vec![COLOR.map(f32::to_bits).to_vec()],
        ..Default::default()
    };
    let expected =
        render_triangle(&vertex, &pixel, &mut bindings, &POSITIONS, EXTENT, CLEAR).unwrap();
    let source = compile_raster(&vertex, &pixel).unwrap();
    let entries = ["dxil_vertex", "dxil_fragment"];

    for (name, indirect) in [
        ("indexed-direct", false),
        ("classic-indirect-one-command", true),
    ] {
        let mut samples = Vec::with_capacity(SAMPLES);
        for round in 0..WARMUPS + SAMPLES {
            let started = Instant::now();
            let image = if indirect {
                device.render_rgba8_indirect(
                    &source,
                    entries,
                    &POSITIONS,
                    &[COLOR; 3],
                    EXTENT,
                    CLEAR,
                )
            } else {
                device.render_rgba8_indexed(
                    &source,
                    entries,
                    &POSITIONS,
                    &[COLOR; 3],
                    EXTENT,
                    CLEAR,
                )
            }
            .unwrap_or_else(|error| panic!("{name} failed: {error}\n{source}"));
            let elapsed = started.elapsed().as_secs_f64() * 1_000.0;
            assert_eq!(
                image, expected,
                "{name} round {round} disagreed with CPU reference"
            );
            if round >= WARMUPS {
                samples.push(elapsed);
            }
        }
        report(&device.device_name(), name, samples);
    }
}

fn mesh_case(device: &NativeCompute) {
    let amplification =
        parse_dxbc(include_bytes!("../../fixtures/dxil/amplification.dxil")).unwrap();
    let mesh = parse_dxbc(include_bytes!("../../fixtures/dxil/mesh.dxil")).unwrap();
    let pixel = parse_dxbc(include_bytes!("../../fixtures/dxil/mesh-pixel.dxil")).unwrap();
    let mut bindings = Bindings::default();
    let meshlets = run_mesh_pipeline(&amplification, &mesh, &mut bindings, [1, 1, 1], 32).unwrap();
    let expected = render_meshlets(&mesh, &pixel, &mut bindings, &meshlets, EXTENT, CLEAR).unwrap();
    let source = compile_mesh_pipeline(&amplification, &mesh, &pixel).unwrap();

    let mut samples = Vec::with_capacity(SAMPLES);
    for round in 0..WARMUPS + SAMPLES {
        let started = Instant::now();
        let image = device
            .render_mesh_rgba8(xenora_metal::MeshDraw {
                source: &source,
                entries: ["dxil_object", "dxil_mesh", "dxil_mesh_fragment"],
                object_threadgroups: [1, 1, 1],
                object_threads: amplification.threads,
                mesh_threads: mesh.threads,
                payload_bytes: mesh.mesh.as_ref().unwrap().payload_bytes as usize,
                extent: EXTENT,
                clear: CLEAR,
                initial: None,
                indirect: false,
            })
            .unwrap_or_else(|error| panic!("mesh-direct failed: {error}\n{source}"));
        let elapsed = started.elapsed().as_secs_f64() * 1_000.0;
        assert_eq!(
            image, expected,
            "mesh-direct round {round} disagreed with CPU reference"
        );
        if round >= WARMUPS {
            samples.push(elapsed);
        }
    }
    report(&device.device_name(), "mesh-direct", samples);
}
