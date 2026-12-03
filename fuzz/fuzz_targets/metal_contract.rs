// SPDX-License-Identifier: GPL-3.0-or-later
#![no_main]

//! Fuzz the pure CPU-side validation contracts of the native Metal backend.
//!
//! The target builds bounded `GraphicsPass` descriptors and MSL source/entry
//! pairs from arbitrary bytes and runs `GraphicsPass::validate_contract` and
//! `validate_msl_source`. Neither function creates a Metal object, so no GPU
//! handle can be exhausted. A panic, arithmetic overflow or missing rejection
//! is a finding; accepting a descriptor is fine as long as the same descriptor
//! would also be accepted by the render path, which uses the same validator.

use libfuzzer_sys::fuzz_target;
use xenora_metal::{
    ConstantBufferBinding, DepthCompare, DepthState, GraphicsColorFormat, GraphicsColorTarget,
    GraphicsPass, GraphicsPassDraw, validate_msl_source,
};

fn f32_at(data: &[u8], index: usize) -> f32 {
    let mut words = [0_u8; 4];
    for (slot, byte) in words.iter_mut().enumerate() {
        *byte = data
            .get(index.wrapping_mul(4).wrapping_add(slot))
            .copied()
            .unwrap_or(0);
    }
    f32::from_le_bytes(words)
}

fn byte_at(control: &[u8], index: usize) -> u8 {
    control.get(index).copied().unwrap_or(0)
}

fn depth_compare_at(value: u8) -> DepthCompare {
    match value % 8 {
        0 => DepthCompare::Never,
        1 => DepthCompare::Less,
        2 => DepthCompare::Equal,
        3 => DepthCompare::LessEqual,
        4 => DepthCompare::Greater,
        5 => DepthCompare::NotEqual,
        6 => DepthCompare::GreaterEqual,
        _ => DepthCompare::Always,
    }
}

fuzz_target!(|data: &[u8]| {
    if data.len() < 24 {
        return;
    }
    // Split the input into source text and descriptor control bytes.
    let split = data.len() / 2;
    let text = &data[..split];
    let control = &data[split..];
    let source = String::from_utf8_lossy(text).into_owned();
    let entry_vertex = String::from_utf8_lossy(&text[..text.len() / 4]).into_owned();
    let entry_fragment = String::from_utf8_lossy(&text[text.len() / 4..]).into_owned();
    let entries = [entry_vertex.as_str(), entry_fragment.as_str()];

    // Source validation covers empty, oversized and valid combinations.
    let _ = validate_msl_source(&source, &entries);

    let width = usize::from(byte_at(control, 0)) * 17 + usize::from(byte_at(control, 1) % 2) * 4097;
    let height =
        usize::from(byte_at(control, 2)) * 17 + usize::from(byte_at(control, 3) % 2) * 4097;

    let target_count = usize::from(byte_at(control, 4) % 7);
    let targets: Vec<GraphicsColorTarget> = (0..target_count)
        .map(|index| GraphicsColorTarget {
            format: if byte_at(control, 5 + index).is_multiple_of(2) {
                GraphicsColorFormat::Rgba8Unorm
            } else {
                GraphicsColorFormat::Rgba16Float
            },
            clear: [
                f32_at(control, 12),
                f32_at(control, 13),
                f32_at(control, 14),
                f32_at(control, 15),
            ],
        })
        .collect();

    let draw_count = usize::from(byte_at(control, 6) % 20);
    let draws: Vec<GraphicsPassDraw> = (0..draw_count)
        .map(|index| GraphicsPassDraw {
            positions: [
                [
                    f32_at(control, 20 + index),
                    f32_at(control, 21 + index),
                    f32_at(control, 22 + index),
                    f32_at(control, 23 + index),
                ],
                [
                    f32_at(control, 24 + index),
                    f32_at(control, 25 + index),
                    f32_at(control, 26 + index),
                    f32_at(control, 27 + index),
                ],
                [
                    f32_at(control, 28 + index),
                    f32_at(control, 29 + index),
                    f32_at(control, 30 + index),
                    f32_at(control, 31 + index),
                ],
            ],
            depth: if byte_at(control, 7 + index).is_multiple_of(2) {
                DepthState::DISABLED
            } else {
                DepthState {
                    compare: depth_compare_at(byte_at(control, 8 + index)),
                    write: byte_at(control, 9 + index) % 2 == 1,
                }
            },
        })
        .collect();

    let clear_depth = (byte_at(control, 10).is_multiple_of(2)).then(|| f32_at(control, 16));

    let binding_count = usize::from(byte_at(control, 11) % 7);
    let binding_bytes: Vec<&[u8]> = (0..binding_count)
        .map(|index| {
            let start = usize::from(byte_at(control, 32 + index)) % 32;
            let length = usize::from(byte_at(control, 40 + index)) % 64;
            &text[start.min(text.len())..(start + length).min(text.len())]
        })
        .collect();
    let vertex_constants: Vec<ConstantBufferBinding<'_>> = binding_bytes
        .iter()
        .enumerate()
        .map(|(index, bytes)| ConstantBufferBinding {
            slot: usize::from(byte_at(control, 48 + index)) % 8,
            bytes,
        })
        .collect();
    let fragment_constants: Vec<ConstantBufferBinding<'_>> = binding_bytes
        .iter()
        .enumerate()
        .map(|(index, bytes)| ConstantBufferBinding {
            slot: usize::from(byte_at(control, 56 + index)) % 8,
            bytes,
        })
        .collect();

    let pass = GraphicsPass {
        source: &source,
        entries,
        width,
        height,
        color_targets: &targets,
        clear_depth,
        draws: &draws,
        vertex_constants: &vertex_constants,
        fragment_constants: &fragment_constants,
    };
    // Pure contract validation; no Metal device or queue is touched.
    let _ = pass.validate_contract();
});
