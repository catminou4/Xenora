// SPDX-License-Identifier: GPL-3.0-or-later
//! Pure BC block decoding. These existing original Xenora algorithms have
//! no dependency on the texture layout, GPU, shader or reference runtime.
//! The texture crate re-exports the same public decoding functions.

#![forbid(unsafe_code)]

mod bc;
mod bc7;

pub use bc::{
    decode_bc2, decode_bc3, decode_bc4_snorm, decode_bc4_unorm, decode_bc5_snorm, decode_bc5_unorm,
};
pub use bc7::{BC7_SUPPORTED_MODES, bc7_mode, decode_bc7};

/// Expands a BC1 block to 16 row-major RGBA8 texels using integer interpolation.
///
/// See Microsoft's Direct3D 10 documentation for the BC1 palette and indices.
pub fn decode_bc1(block: [u8; 8]) -> [[u8; 4]; 16] {
    let [a, b, c, d, i, j, k, l] = block;
    let first = u16::from_le_bytes([a, b]);
    let second = u16::from_le_bytes([c, d]);
    let mut palette = [rgb565(first), rgb565(second), [0; 4], [0; 4]];
    let opaque = first > second;
    for channel in 0..3 {
        let a = u16::from(palette[0][channel]);
        let b = u16::from(palette[1][channel]);
        if opaque {
            palette[2][channel] = ((2 * a + b) / 3) as u8;
            palette[3][channel] = ((a + 2 * b) / 3) as u8;
        } else {
            palette[2][channel] = ((a + b) / 2) as u8;
        }
    }
    palette[2][3] = 255;
    if opaque {
        palette[3][3] = 255;
    }
    let indices = u32::from_le_bytes([i, j, k, l]);
    std::array::from_fn(|texel| palette[((indices >> (2 * texel)) & 3) as usize])
}

fn rgb565(color: u16) -> [u8; 4] {
    let r = ((color >> 11) & 31) as u8;
    let g = ((color >> 5) & 63) as u8;
    let b = (color & 31) as u8;
    [
        (r << 3) | (r >> 2),
        (g << 2) | (g >> 4),
        (b << 3) | (b >> 2),
        255,
    ]
}
