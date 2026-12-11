// SPDX-License-Identifier: GPL-3.0-or-later
use xenora_dxbc::{container::Container, decode::Shader, interp::Texture};

pub const CS: &[u8] = include_bytes!("../../../../fixtures/dxbc/compute.dxbc");
pub const VS: &[u8] = include_bytes!("../../../../fixtures/dxbc/vertex.dxbc");
pub const PS: &[u8] = include_bytes!("../../../../fixtures/dxbc/pixel.dxbc");
pub const INPUT: [u32; 8] = [3, 2, 5, 3, 9, 1, 7, 4];
// Independent arithmetic: adjusted lanes [8,9,10,10] sum to 37;
// [14,8,12,11] sum to 45. Add each lane's group sum.
pub const EXPECTED_WORDS: [u32; 8] = [45, 46, 47, 47, 59, 53, 57, 56];
pub const CLEAR: [u8; 4] = [17, 33, 65, 255];
pub const EXTENT: [usize; 2] = [8, 8];
pub const POSITIONS: [[f32; 4]; 3] = [
    [-1.0, 1.0, 0.5, 1.0],
    [-1.0, -3.0, 0.5, 1.0],
    [3.0, 1.0, 0.5, 1.0],
];
pub const CONSTANTS: [[f32; 4]; 3] = [[0.5, -0.5, 0.0, 0.0], [0.5, 0.5, 0.0, 0.0], [0.0; 4]];
pub const PERSPECTIVE_POSITIONS: [[f32; 4]; 3] = [
    [-1.0, 1.0, 0.5, 1.0],
    [-2.0, -6.0, 1.0, 2.0],
    [9.0, 3.0, 1.5, 3.0],
];
pub const PERSPECTIVE_CONSTANTS: [[f32; 4]; 3] =
    [[0.25, -0.25, 0.0, 0.0], [0.375, 0.625, 0.0, 0.0], [0.0; 4]];

pub fn shader(bytes: &[u8]) -> Shader {
    Container::parse(bytes).unwrap().shader().unwrap()
}

pub fn texture() -> Texture {
    Texture {
        width: 2,
        height: 2,
        rgba8: vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ],
    }
}

pub fn expected_pixels(perspective: bool) -> Vec<u8> {
    let mut pixels = Vec::new();
    for y in 0..EXTENT[1] {
        for x in 0..EXTENT[0] {
            let cx = (x as f64 + 0.5) / EXTENT[0] as f64 * 2.0 - 1.0;
            let cy = 1.0 - (y as f64 + 0.5) / EXTENT[1] as f64 * 2.0;
            let (u, v) = if perspective {
                // The NDC triangle has legs of length four, and homogeneous
                // W values 1, 2, 3. Compute the projected varying analytically
                // from its barycentric reciprocal-W denominator.
                let b = (1.0 - cy) / 4.0;
                let c = (cx + 1.0) / 4.0;
                let denominator = 1.0 - b - c + b / 2.0 + c / 3.0;
                (
                    0.375 + 0.25 * cx / denominator,
                    0.625 - 0.25 * cy / denominator,
                )
            } else {
                ((cx + 1.0) / 2.0, (1.0 - cy) / 2.0)
            };
            let color = if u < 0.5 {
                CLEAR
            } else if v < 0.5 {
                [0, 255, 0, 255]
            } else {
                [255, 255, 255, 255]
            };
            pixels.extend(color);
        }
    }
    pixels
}
