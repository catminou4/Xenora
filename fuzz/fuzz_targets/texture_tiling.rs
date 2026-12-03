// SPDX-License-Identifier: GPL-3.0-or-later
#![no_main]

//! Fuzz RDNA 2 tiling metadata, BC block layouts and tiled/linear conversion.
//!
//! Every derived dimension is clamped to a small bounded range and every
//! allocation is capped before it happens, so a malformed descriptor or payload
//! can never request an unbounded reservation. A conversion round trip must
//! reproduce the exact input bytes; a panic, overflow or mismatch is a finding.

use libfuzzer_sys::fuzz_target;
use xenora_texture::{
    BcAlphaFormat, BcChannelFormat, BcFormat, ElementLayout, SwizzleMode, TiledBcTextureDesc,
    TiledBcTextureLayout, TiledBcUpload, TiledSurfaceDesc, TiledSurfaceLayout,
};

const MAX_PAYLOAD_BYTES: usize = 4 * 1024 * 1024;

fn format_at(value: u8) -> BcFormat {
    match value % 7 {
        0 => BcFormat::Bc1,
        1 => BcFormat::BcAlpha(BcAlphaFormat::Bc2),
        2 => BcFormat::BcAlpha(BcAlphaFormat::Bc3),
        3 => BcFormat::BcChannel(BcChannelFormat::Bc4Unorm),
        4 => BcFormat::BcChannel(BcChannelFormat::Bc5Snorm),
        5 => BcFormat::Bc6hUfloat,
        _ => BcFormat::Bc7,
    }
}

fn swizzle_at(value: u8) -> SwizzleMode {
    match value % 5 {
        0 => SwizzleMode::Linear,
        1 => SwizzleMode::Micro256BS,
        2 => SwizzleMode::Block4KBS,
        3 => SwizzleMode::Block64KBS,
        _ => SwizzleMode::Block64KBZ,
    }
}

fn fill_pattern(bytes: &[u8], seed: u8, length: usize) -> Vec<u8> {
    let mut pattern = vec![0_u8; length];
    if bytes.is_empty() {
        pattern.fill(seed);
        return pattern;
    }
    for (index, byte) in pattern.iter_mut().enumerate() {
        *byte = bytes[index % bytes.len()]
            .wrapping_mul(31)
            .wrapping_add(seed)
            .wrapping_add(index as u8);
    }
    pattern
}

fuzz_target!(|data: &[u8]| {
    if data.len() < 16 {
        return;
    }
    let width = 4 * (1 + usize::from(data[0]) % 64);
    let height = 4 * (1 + usize::from(data[1]) % 64);
    let mips = 1 + u32::from(data[2] % 5);
    let layers = 1 + usize::from(data[3] % 3);
    let format = format_at(data[4]);
    let swizzle = swizzle_at(data[5]);
    let pipe_bank_xor = u32::from(data[6]) * u32::from(data[7] & 1);

    let blocks_x = width.div_ceil(4);
    let blocks_y = height.div_ceil(4);
    let Ok(element) = ElementLayout::from_bc_format(format) else {
        return;
    };
    if let Ok(surface) = TiledSurfaceLayout::new(TiledSurfaceDesc {
        width: blocks_x,
        height: blocks_y,
        element,
        swizzle,
        pipe_bank_xor,
    }) {
        let linear_len = blocks_x
            .saturating_mul(blocks_y)
            .saturating_mul(format.block_bytes());
        if linear_len > 0 && linear_len <= MAX_PAYLOAD_BYTES {
            let linear = fill_pattern(data, 7, linear_len);
            if let Ok(tiled) = surface.tile_from_linear(&linear)
                && let Ok(detiled) = surface.detile_to_linear(&tiled)
            {
                assert_eq!(detiled, linear, "tile/detile round trip changed bytes");
            }
        }
        // In-bounds and out-of-bounds probes must both return without panicking.
        for probe in 0..=blocks_x + 1 {
            let _ = surface.element_offset(probe, 0);
            let _ = surface.element_offset(0, probe);
        }
    }

    let desc = TiledBcTextureDesc {
        width,
        height,
        mips,
        layers,
        format,
        swizzle,
        pipe_bank_xor,
    };
    let Ok(layout) = TiledBcTextureLayout::new(desc) else {
        return;
    };
    if layout.byte_len() > MAX_PAYLOAD_BYTES {
        return;
    }
    let payload = fill_pattern(data, 11, layout.byte_len());
    let Ok(upload) = TiledBcUpload::new(&layout, &payload) else {
        return;
    };
    for layer in 0..layers {
        for mip in 0..mips {
            let _ = layout.footprint(layer, mip);
            let _ = upload.subresource(layer, mip);
            if let Ok(linear) = upload.linearize_cpu(layer, mip) {
                let footprint = layout
                    .footprint(layer, mip)
                    .expect("linearize_cpu succeeded for this footprint");
                let tiled = footprint
                    .surface
                    .tile_from_linear(&linear)
                    .expect("linear length matches the surface");
                // Arbitrary upload bytes may occupy tile padding, so compare a
                // canonical tile/detile round trip rather than the raw span.
                let round_trip = footprint
                    .surface
                    .detile_to_linear(&tiled)
                    .expect("canonical tiling detiles");
                assert_eq!(
                    round_trip, linear,
                    "canonical tile/detile round trip changed bytes"
                );
            }
        }
        // Out-of-range subresource requests must fail rather than panic.
        let _ = layout.footprint(layer, mips);
    }
    let _ = layout.footprint(layers, 0);
});
