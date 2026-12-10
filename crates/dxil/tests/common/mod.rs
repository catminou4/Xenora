// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(dead_code)]

use xenora_dxil::{
    dxil::Module,
    interp::{Bindings, Texture2D},
    parse_dxbc,
};

pub const COMPUTE: &[u8] = include_bytes!("../../../../fixtures/dxil/compute.dxil");
pub const VERTEX: &[u8] = include_bytes!("../../../../fixtures/dxil/vertex.dxil");
pub const PIXEL: &[u8] = include_bytes!("../../../../fixtures/dxil/pixel.dxil");
pub const STRUCTURED: &[u8] = include_bytes!("../../../../fixtures/dxil/structured.dxil");
pub const STRUCTURED_LEGACY: &[u8] =
    include_bytes!("../../../../fixtures/dxil/structured-legacy.dxil");
pub const SAMPLED_PIXEL: &[u8] = include_bytes!("../../../../fixtures/dxil/sampled-pixel.dxil");
pub const IMAGE_STORE: &[u8] = include_bytes!("../../../../fixtures/dxil/image-store.dxil");
pub const WAVE_OPS: &[u8] = include_bytes!("../../../../fixtures/dxil/wave-ops.dxil");
pub const SCALAR_OPS: &[u8] = include_bytes!("../../../../fixtures/dxil/scalar-ops.dxil");
pub const FMA: &[u8] = include_bytes!("../../../../fixtures/dxil/fma.dxil");
pub const SCALAR_CAST: &[u8] = include_bytes!("../../../../fixtures/dxil/scalar-cast.dxil");
pub const AMPLIFICATION: &[u8] = include_bytes!("../../../../fixtures/dxil/amplification.dxil");
pub const AMPLIFICATION_CULL: &[u8] =
    include_bytes!("../../../../fixtures/dxil/amplification-cull.dxil");
pub const MESH: &[u8] = include_bytes!("../../../../fixtures/dxil/mesh.dxil");
pub const MESH_PIXEL: &[u8] = include_bytes!("../../../../fixtures/dxil/mesh-pixel.dxil");
pub const MESH_PRIMITIVE_PIXEL: &[u8] =
    include_bytes!("../../../../fixtures/dxil/mesh-primitive-pixel.dxil");
pub const MESH_MULTI: &[u8] = include_bytes!("../../../../fixtures/dxil/mesh-multi.dxil");
pub const AMPLIFICATION_SELECT: &[u8] =
    include_bytes!("../../../../fixtures/dxil/amplification-select.dxil");
pub const MESH_PAYLOAD_SELECT: &[u8] =
    include_bytes!("../../../../fixtures/dxil/mesh-payload-select.dxil");
pub const BINDLESS_PIXEL: &[u8] = include_bytes!("../../../../fixtures/dxil/bindless-pixel.dxil");
pub const SM66_OPS: &[u8] = include_bytes!("../../../../fixtures/dxil/sm66-ops.dxil");
pub const RAYQUERY_COMPUTE: &[u8] =
    include_bytes!("../../../../fixtures/dxil/rayquery-compute.dxil");
pub const RAYQUERY_NONOPAQUE_COMPUTE: &[u8] =
    include_bytes!("../../../../fixtures/dxil/rayquery-nonopaque-compute.dxil");
pub const RAYQUERY_MULTIHIT_COMPUTE: &[u8] =
    include_bytes!("../../../../fixtures/dxil/rayquery-multihit-compute.dxil");
pub const INDIRECT_ARGS_COMPUTE: &[u8] =
    include_bytes!("../../../../fixtures/dxil/indirect-args-compute.dxil");
pub const INDIRECT_ARGS_SELECT_COMPUTE: &[u8] =
    include_bytes!("../../../../fixtures/dxil/indirect-args-select-compute.dxil");

pub const GROUPS: [u32; 3] = [2, 1, 1];
pub const WAVE_SIZE: u32 = 32;
pub const BIAS: u32 = 17;
pub const WORDS: u32 = GROUPS[0] * WAVE_SIZE;

pub const POSITIONS: [[f32; 4]; 3] = [
    [-1.0, -1.0, 0.0, 1.0],
    [3.0, -1.0, 0.0, 1.0],
    [-1.0, 3.0, 0.0, 1.0],
];
pub const COLOR: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
pub const EXTENT: [usize; 2] = [8, 8];
pub const CLEAR: [u8; 4] = [19, 37, 73, 255];

pub fn module(bytes: &[u8]) -> Module {
    parse_dxbc(bytes).expect("original synthetic DXIL module")
}

pub fn input_words() -> Vec<u32> {
    // A legacy BufferLoad produces four words even when only the first
    // is extracted. The final lane still needs its three trailing words.
    (0..WORDS + 3).map(|i| 5 * i + 3).collect()
}

pub fn compute_bindings() -> Bindings {
    Bindings {
        cbv: vec![vec![BIAS, 0, 0, 0]],
        srv: vec![input_words()],
        uav: vec![vec![0; WORDS as usize]],
        ..Default::default()
    }
}

pub fn graphics_bindings() -> Bindings {
    Bindings {
        cbv: vec![COLOR.map(f32::to_bits).to_vec()],
        srv: Vec::new(),
        uav: Vec::new(),
        ..Default::default()
    }
}

pub fn expected_words() -> Vec<u32> {
    // All 32 lanes write their lane index to TGSM, and the mirrored load
    // permutes 0..31. Therefore the wave sum is (31*32)/2, lane zero
    // returns 31, and the loop adds one twice. The two groups are independent.
    (0..WORDS)
        .map(|i| 5 * i + 3 + BIAS + (31 * 32 / 2) + 31 + 2)
        .collect()
}

pub fn expected_pixels() -> Vec<u8> {
    // Clip-space triangle covers every 8-by-8 pixel center. Discard x>4
    // leaves columns 4..7 at the clear color. The interpolated constant
    // (0,1,0,1) dotted with (0,1,0) yields red=1, hence opaque yellow.
    let mut pixels = Vec::new();
    for _y in 0..EXTENT[1] {
        for x in 0..EXTENT[0] {
            pixels.extend(if x < 4 { [255, 255, 0, 255] } else { CLEAR });
        }
    }
    pixels
}

pub const STRUCTURED_SENTINEL: u32 = 0xdead_beef;

pub fn structured_input() -> Vec<u32> {
    (0..WORDS)
        .flat_map(|id| [42, id + 1, 3 * id + 7, 99])
        .collect()
}

pub fn structured_bindings() -> Bindings {
    Bindings {
        srv: vec![structured_input()],
        uav: vec![vec![STRUCTURED_SENTINEL; WORDS as usize * 4]],
        ..Default::default()
    }
}

pub fn expected_structured_words() -> Vec<u32> {
    // Each 16-byte element has four words. The masked read starts at byte 4
    // and returns (id+1,3*id+7). The write stores their sum and the first word
    // at the same offset. Bytes at offsets 0 and 12 retain their sentinel.
    (0..WORDS)
        .flat_map(|id| [STRUCTURED_SENTINEL, 4 * id + 8, id + 1, STRUCTURED_SENTINEL])
        .collect()
}

pub fn sample_texture() -> Texture2D {
    Texture2D {
        width: 2,
        height: 2,
        rgba8: vec![
            0, 0, 0, 255, 255, 255, 0, 255, 255, 0, 255, 255, 0, 0, 0, 255,
        ],
    }
}

pub fn expected_sampled_pixels() -> Vec<u8> {
    // Implicit sample covers the four source texels in quadrants. The
    // explicit LOD sample supplies green from (1,0); integer texture load
    // supplies blue from (0,1). Both are 255. Red is 255 only in opposite
    // top-right and bottom-left quadrants; alpha is always opaque.
    let mut pixels = Vec::new();
    for y in 0..EXTENT[1] {
        for x in 0..EXTENT[0] {
            let red = if (x < 4) != (y < 4) { 255 } else { 0 };
            pixels.extend([red, 255, 255, 255]);
        }
    }
    pixels
}

pub fn store_texture() -> Texture2D {
    Texture2D {
        width: 8,
        height: 8,
        rgba8: CLEAR.repeat(64),
    }
}

pub fn image_store_bindings() -> Bindings {
    Bindings {
        texture: Some(store_texture()),
        ..Default::default()
    }
}

pub fn expected_image_store() -> Vec<u8> {
    // Lanes 0..31 have x=lane%8 and y=lane/8. Every texel of the first
    // four rows is written once with opaque cyan, and the others stay clear.
    [[0, 255, 255, 255].repeat(32), CLEAR.repeat(32)].concat()
}

pub fn wave_ops_bindings() -> Bindings {
    Bindings {
        uav: vec![vec![0; WORDS as usize * 4]],
        ..Default::default()
    }
}

pub fn expected_wave_ops() -> Vec<u32> {
    // Two 32-lane waves share one group. Only lane zero of each wave is first.
    // All lanes satisfy
    // lane<32 and exactly one satisfies lane==31. All(lane==31) and
    // Any(lane==32) are false. The packed predicate word has count in byte 1,
    // All in byte 2 and Any in byte 3.
    // AND(32..63)=32; OR(32..63)=63; XOR(first)=1. Product(first+1)=2;
    // min(32..63)=32, max(32..63)=63. The swap loop changes (3,7) to (7,3).
    (0..WORDS)
        .flat_map(|id| {
            [
                u32::from(id.is_multiple_of(WAVE_SIZE)) | (32 << 8) | (1 << 16) | (1 << 24),
                32 | (63 << 8) | (1 << 16),
                2 | (32 << 8) | (63 << 16),
                73,
            ]
        })
        .collect()
}

pub fn cast_bindings(value: f32, numerator: i32, denominator: i32) -> Bindings {
    Bindings {
        srv: vec![
            [value.to_bits(), numerator as u32, denominator as u32, 0].repeat(WAVE_SIZE as usize),
        ],
        uav: vec![vec![STRUCTURED_SENTINEL; WAVE_SIZE as usize * 4]],
        ..Default::default()
    }
}

pub fn expected_legacy_structured_words() -> Vec<u32> {
    // All four input words participate: 42 + (id+1) + (3id+7) + 99.
    // Legacy Store writes the sum and last input at byte offsets 0 and 4;
    // the final two words retain their original sentinel.
    (0..WORDS)
        .flat_map(|id| [4 * id + 149, 99, STRUCTURED_SENTINEL, STRUCTURED_SENTINEL])
        .collect()
}

// Each row is [a, b, c, expected] as IEEE binary64 bit patterns. Finite
// expectations were derived independently by converting input values to
// exact rational numbers, multiplying and adding those fractions, then
// rounding the final fraction once to binary64 (nearest, ties to even).
// Signed zero and infinity invalid operations follow the IEEE rules.
// Xenora canonicalizes NaNs to the positive quiet NaN 0x7ff8000000000000.
const FMA_CASES: [[u64; 4]; 32] = [
    // 2*3+4.
    [
        0x4000_0000_0000_0000,
        0x4008_0000_0000_0000,
        0x4010_0000_0000_0000,
        0x4024_0000_0000_0000,
    ],
    // (1+2^-52)*(1-2^-52)-1 = -2^-104.
    [
        0x3ff0_0000_0000_0001,
        0x3fef_ffff_ffff_fffe,
        0xbff0_0000_0000_0000,
        0xb970_0000_0000_0000,
    ],
    // Negated cancellation gives +2^-104.
    [
        0xbff0_0000_0000_0001,
        0x3fef_ffff_ffff_fffe,
        0x3ff0_0000_0000_0000,
        0x3970_0000_0000_0000,
    ],
    // Product overflow avoided by cancellation.
    [
        0x7fef_ffff_ffff_ffff,
        0x4000_0000_0000_0000,
        0xffef_ffff_ffff_ffff,
        0x7fef_ffff_ffff_ffff,
    ],
    // Negative product overflow avoided by cancellation.
    [
        0xffef_ffff_ffff_ffff,
        0x4000_0000_0000_0000,
        0x7fef_ffff_ffff_ffff,
        0xffef_ffff_ffff_ffff,
    ],
    // Overflow to +infinity.
    [
        0x7fef_ffff_ffff_ffff,
        0x4000_0000_0000_0000,
        0x0000_0000_0000_0000,
        0x7ff0_0000_0000_0000,
    ],
    // Overflow to -infinity.
    [
        0xffef_ffff_ffff_ffff,
        0x4000_0000_0000_0000,
        0x0000_0000_0000_0000,
        0xfff0_0000_0000_0000,
    ],
    // Halfway at 1, even low bit.
    [
        0x3ff0_0000_0000_0000,
        0x3ff0_0000_0000_0000,
        0x3ca0_0000_0000_0000,
        0x3ff0_0000_0000_0000,
    ],
    // Halfway above a value with odd low bit.
    [
        0x3ff0_0000_0000_0001,
        0x3ff0_0000_0000_0000,
        0x3ca0_0000_0000_0000,
        0x3ff0_0000_0000_0002,
    ],
    // Sticky bit above halfway.
    [
        0x3ca0_0000_0000_0001,
        0x3ff0_0000_0000_0000,
        0x3ff0_0000_0000_0000,
        0x3ff0_0000_0000_0001,
    ],
    // Sticky bit below halfway.
    [
        0x3c9f_ffff_ffff_ffff,
        0x3ff0_0000_0000_0000,
        0x3ff0_0000_0000_0000,
        0x3ff0_0000_0000_0000,
    ],
    // Subnormal input preserved.
    [
        0x0000_0000_0000_0001,
        0x3ff0_0000_0000_0000,
        0x0000_0000_0000_0001,
        0x0000_0000_0000_0002,
    ],
    // Smallest positive subnormal tie rounds to +0.
    [
        0x0000_0000_0000_0001,
        0x3fe0_0000_0000_0000,
        0x0000_0000_0000_0000,
        0x0000_0000_0000_0000,
    ],
    // Smallest negative subnormal tie rounds to -0.
    [
        0x8000_0000_0000_0001,
        0x3fe0_0000_0000_0000,
        0x0000_0000_0000_0000,
        0x8000_0000_0000_0000,
    ],
    // Subnormal tie with odd lower result rounds up.
    [
        0x0000_0000_0000_0003,
        0x3fe0_0000_0000_0000,
        0x0000_0000_0000_0000,
        0x0000_0000_0000_0002,
    ],
    // Normal to subnormal.
    [
        0x0010_0000_0000_0000,
        0x3ff0_0000_0000_0000,
        0x8000_0000_0000_0001,
        0x000f_ffff_ffff_ffff,
    ],
    // Subnormal to normal.
    [
        0x000f_ffff_ffff_ffff,
        0x3ff0_0000_0000_0000,
        0x0000_0000_0000_0001,
        0x0010_0000_0000_0000,
    ],
    // Negative zero product plus negative zero.
    [
        0x8000_0000_0000_0000,
        0x3ff0_0000_0000_0000,
        0x8000_0000_0000_0000,
        0x8000_0000_0000_0000,
    ],
    // Negative zero product plus positive zero.
    [
        0x8000_0000_0000_0000,
        0x3ff0_0000_0000_0000,
        0x0000_0000_0000_0000,
        0x0000_0000_0000_0000,
    ],
    // Exact cancellation gives +0.
    [
        0x3ff0_0000_0000_0000,
        0x3ff0_0000_0000_0000,
        0xbff0_0000_0000_0000,
        0x0000_0000_0000_0000,
    ],
    // Negative times negative gives positive zero.
    [
        0x8000_0000_0000_0000,
        0xbff0_0000_0000_0000,
        0x8000_0000_0000_0000,
        0x0000_0000_0000_0000,
    ],
    // Positive infinity product.
    [
        0x7ff0_0000_0000_0000,
        0x3ff0_0000_0000_0000,
        0x0000_0000_0000_0000,
        0x7ff0_0000_0000_0000,
    ],
    // Negative infinity product.
    [
        0x7ff0_0000_0000_0000,
        0xbff0_0000_0000_0000,
        0x0000_0000_0000_0000,
        0xfff0_0000_0000_0000,
    ],
    // Infinite addend dominates finite product.
    [
        0x3ff0_0000_0000_0000,
        0x4000_0000_0000_0000,
        0xfff0_0000_0000_0000,
        0xfff0_0000_0000_0000,
    ],
    // Opposite infinities yield canonical NaN.
    [
        0x7ff0_0000_0000_0000,
        0x3ff0_0000_0000_0000,
        0xfff0_0000_0000_0000,
        0x7ff8_0000_0000_0000,
    ],
    // Infinity times zero yields canonical NaN.
    [
        0x0000_0000_0000_0000,
        0x7ff0_0000_0000_0000,
        0x3ff0_0000_0000_0000,
        0x7ff8_0000_0000_0000,
    ],
    // NaN in a.
    [
        0x7ff8_0000_0001_2345,
        0x3ff0_0000_0000_0000,
        0x4000_0000_0000_0000,
        0x7ff8_0000_0000_0000,
    ],
    // NaN in b.
    [
        0x3ff0_0000_0000_0000,
        0xfff8_0000_0000_0abc,
        0x4000_0000_0000_0000,
        0x7ff8_0000_0000_0000,
    ],
    // Signaling NaN in c.
    [
        0x3ff0_0000_0000_0000,
        0x4000_0000_0000_0000,
        0x7ff0_0000_0000_0001,
        0x7ff8_0000_0000_0000,
    ],
    // Extreme exponent gap, rounded to large addend.
    [
        0x0000_0000_0000_0001,
        0x3ff0_0000_0000_0000,
        0x7fef_ffff_ffff_ffff,
        0x7fef_ffff_ffff_ffff,
    ],
    // Extreme exponent gap, rounded to large product.
    [
        0x7fef_ffff_ffff_ffff,
        0x3ff0_0000_0000_0000,
        0x8000_0000_0000_0001,
        0x7fef_ffff_ffff_ffff,
    ],
    // Tiny intermediate retained by fusion.
    [
        0x0000_0000_0000_0001,
        0x3fe0_0000_0000_0000,
        0x0000_0000_0000_0001,
        0x0000_0000_0000_0002,
    ],
];

fn double_words(bits: u64) -> [u32; 2] {
    [bits as u32, (bits >> 32) as u32]
}

fn double_input_bindings(inputs: impl IntoIterator<Item = [u64; 3]>) -> Bindings {
    let input: Vec<u32> = inputs
        .into_iter()
        .flat_map(|[a, b, c]| {
            let mut words = [0; 8];
            words[0..2].copy_from_slice(&double_words(a));
            words[2..4].copy_from_slice(&double_words(b));
            words[4..6].copy_from_slice(&double_words(c));
            words
        })
        .collect();
    let output = vec![STRUCTURED_SENTINEL; input.len() / 4];
    Bindings {
        srv: vec![input],
        uav: vec![output],
        ..Default::default()
    }
}

pub fn fma_bindings() -> Bindings {
    double_input_bindings(FMA_CASES.map(|[a, b, c, _]| [a, b, c]))
}

pub const FMA_STRESS_GROUPS: u32 = 32;

pub fn fma_stress_bindings() -> Bindings {
    const SIGN: u64 = 1 << 63;
    const FRACTION: u64 = (1 << 52) - 1;
    let mut state = 0x6a09_e667_f3bc_c909u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let inputs = (0..FMA_STRESS_GROUPS * WAVE_SIZE).map(|index| {
        let (a, b, c) = (next(), next(), next());
        match index % 4 {
            // Uniform bit patterns, including both signs and all exponents.
            0 => [a, b, c],
            // Subnormal operands, with a product that can underflow.
            1 => [a & (SIGN | FRACTION), b, c & (SIGN | FRACTION)],
            // Oppositely signed product and addend with nearby exponents.
            2 => {
                let ea = 600 + (a >> 52 & 0x7ff) % 800;
                let eb = 600 + (b >> 52 & 0x7ff) % 800;
                let ec = ea + eb - 1023;
                let va = (a & (SIGN | FRACTION)) | (ea << 52);
                let vb = (b & (SIGN | FRACTION)) | (eb << 52);
                let vc = ((a ^ b ^ SIGN) & SIGN) | (c & FRACTION) | (ec << 52);
                [va, vb, vc]
            }
            // Remove the rounded product, exposing the exact fused residual.
            _ => {
                let va = (a & (SIGN | FRACTION)) | (1023 << 52);
                let vb = (b & (SIGN | FRACTION)) | (1023 << 52);
                let product = f64::from_bits(va) * f64::from_bits(vb);
                [va, vb, (-product).to_bits()]
            }
        }
    });
    double_input_bindings(inputs)
}

pub fn expected_fma_words() -> Vec<u32> {
    FMA_CASES
        .iter()
        .flat_map(|case| double_words(case[3]))
        .collect()
}

// Each row is [input, reversed, population count, low bit, high bit,
// signed high bit, input*3+7 modulo 2^32]. The bit expectations are
// obtained by examining the 32-digit binary representation from either
// end. The signed high bit scans ones for nonnegative input and zeros
// for negative input.
const SCALAR_INTEGER_CASES: [[u32; 7]; 8] = [
    [0, 0, 0, u32::MAX, u32::MAX, u32::MAX, 7],
    [u32::MAX, u32::MAX, 32, 0, 0, u32::MAX, 4],
    [0xffff_fffe, 0x7fff_ffff, 31, 1, 0, 31, 1],
    [0x8000_0000, 1, 1, 31, 0, 1, 0x8000_0007],
    [0x7fff_ffff, 0xffff_fffe, 31, 0, 1, 1, 0x8000_0004],
    [1, 0x8000_0000, 1, 0, 31, 31, 10],
    [0x00f0_0000, 0x0000_0f00, 4, 20, 8, 8, 0x02d0_0007],
    [0x1234_5678, 0x1e6a_2c48, 13, 3, 3, 3, 0x369d_036f],
];
// Input float bits, then expected output bits. Saturate must map NaN to
// zero. Frc must remain in [0,1), even when the exact fraction 1-2^-25
// rounds to 1 in binary32, so that lane yields the predecessor of 1.
const SATURATE_CASES: [(u32, u32); 8] = [
    (0x7fc1_2345, 0),           // positive NaN
    (0xffc1_2345, 0),           // negative NaN
    (0xc000_0000, 0),           // -2
    (0x4000_0000, 0x3f80_0000), // 2
    (0x3e80_0000, 0x3e80_0000), // 1/4
    (0, 0),
    (0x7f80_0000, 0x3f80_0000), // positive infinity
    (0xff80_0000, 0),           // negative infinity
];
const FRC_CASES: [(u32, u32); 8] = [
    (0xb300_0000, 0x3f7f_ffff), // -2^-25
    (0xbe80_0000, 0x3f40_0000), // -1/4 -> 3/4
    (0x3e80_0000, 0x3e80_0000), // 1/4
    (0x3fc0_0000, 0x3f00_0000), // 3/2 -> 1/2
    (0xbfc0_0000, 0x3f00_0000), // -3/2 -> 1/2
    (0x3f80_0000, 0),           // 1
    (0, 0),
    (0xc030_0000, 0x3e80_0000), // -11/4 -> 1/4
];

pub fn scalar_ops_bindings() -> Bindings {
    let input = (0..WAVE_SIZE)
        .flat_map(|lane| {
            let index = lane as usize % SCALAR_INTEGER_CASES.len();
            [
                SCALAR_INTEGER_CASES[index][0],
                SATURATE_CASES[index].0,
                FRC_CASES[index].0,
                ((lane + 1) as f32).to_bits(),
            ]
        })
        .collect();
    Bindings {
        srv: vec![input],
        uav: vec![vec![STRUCTURED_SENTINEL; WAVE_SIZE as usize * 12]],
        ..Default::default()
    }
}

pub fn expected_scalar_ops_words() -> Vec<u32> {
    (0..WAVE_SIZE)
        .flat_map(|lane| {
            let index = lane as usize % SCALAR_INTEGER_CASES.len();
            let [_, reverse, count, low, high, signed_high, mad] = SCALAR_INTEGER_CASES[index];
            // For f=lane+1, all operands and sums are small exact integers:
            // FMad=2f+3, Dot2=2f+12, Dot4=5f+12+21+32=5f+65.
            let f = lane + 1;
            [
                reverse,
                count,
                low,
                high,
                signed_high,
                SATURATE_CASES[index].1,
                FRC_CASES[index].1,
                ((2 * f + 3) as f32).to_bits(),
                mad,
                mad,
                ((2 * f + 12) as f32).to_bits(),
                ((5 * f + 65) as f32).to_bits(),
            ]
        })
        .collect()
}
