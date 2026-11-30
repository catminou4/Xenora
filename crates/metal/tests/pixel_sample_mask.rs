// SPDX-License-Identifier: GPL-3.0-or-later
use xenora_metal::{
    MetalRgba8Texture, MetalRgba8TextureDesc, MetalSampler, NativeCompute, Rgba8MipLevel,
};
use xenora_shader::{Architecture, PIXEL_ENTRY_POINT, VERTEX_ENTRY_POINT, compile_graphics};
use xenora_texture::SamplerDesc;

const VS: &[u8] = include_bytes!("../../../fixtures/rdna2/x9-varying-vs.bin");

// Same program as pixel-sample-mask.s, changing only DMASK. v2 and v3
// are both coordinates and result registers; unused destinations stay live.
fn pixel_shader(mask: u8) -> Vec<u8> {
    [
        0xc8080000u32,
        0xc8090001,
        0xc80c0100,
        0xc80d0101,
        0x7e080280,
        0x7e0a02f2,
        0xf09c0008 | u32::from(mask) << 8,
        0x00400202,
        0xf800180f,
        0x05040302,
        0xbf810000,
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect()
}

// The triangle samples the right-hand texel at (1,1). Before the sample,
// its output registers contain [1.0, 1.0, 0.0, 1.0].
const PIXELS: [[u8; 4]; 15] = [
    [17, 255, 0, 255],
    [53, 255, 0, 255],
    [17, 53, 0, 255],
    [91, 255, 0, 255],
    [17, 91, 0, 255],
    [53, 91, 0, 255],
    [17, 53, 91, 255],
    [137, 255, 0, 255],
    [17, 137, 0, 255],
    [53, 137, 0, 255],
    [17, 53, 137, 255],
    [91, 137, 0, 255],
    [17, 91, 137, 255],
    [53, 91, 137, 255],
    [17, 53, 91, 137],
];

#[test]
fn each_mask_emits_one_texture_sample() {
    for mask in 1..=15 {
        let code = compile_graphics(Architecture::Gfx1030, VS, &pixel_shader(mask))
            .unwrap_or_else(|e| panic!("DMASK {mask:#x}: {e:?}"));
        assert_eq!(code.msl.matches(".sample(").count(), 1, "DMASK {mask:#x}");
    }
}

fn readback(masks: impl Iterator<Item = u8>) {
    assert_eq!(std::env::var("MTL_DEBUG_LAYER").as_deref(), Ok("1"));
    assert_eq!(std::env::var("MTL_SHADER_VALIDATION").as_deref(), Ok("1"));
    let gpu = NativeCompute::new().unwrap();
    let texels = [211, 213, 219, 223, 17, 53, 91, 137];
    let texture = MetalRgba8Texture::upload(
        gpu.device(),
        MetalRgba8TextureDesc::new(2, 1, 1).unwrap(),
        &[Rgba8MipLevel::new_packed(0, 2, 1, &texels)],
    )
    .unwrap();
    let sampler = MetalSampler::new(gpu.device(), SamplerDesc::nearest_clamp()).unwrap();
    let positions = [[-1., -1., 0., 1.], [3., -1., 0., 1.], [-1., 3., 0., 1.]];
    for mask in masks {
        let shader = compile_graphics(Architecture::Gfx1030, VS, &pixel_shader(mask)).unwrap();
        let frame = gpu
            .render_rgba8_sampled(
                &shader.msl,
                [VERTEX_ENTRY_POINT, PIXEL_ENTRY_POINT],
                &positions,
                &[[1., 1., 0., 1.]; 3],
                [1, 1],
                [0; 4],
                Some((&texture, &sampler)),
            )
            .unwrap();
        assert_eq!(frame, PIXELS[usize::from(mask - 1)], "DMASK {mask:#x}");
    }
}

#[test]
#[ignore = "requires a native Metal device with validation"]
fn all_masks_preserve_and_pack_pixel_channels() {
    readback(1..=15);
}

#[test]
#[ignore = "requires a native Metal device with validation"]
fn full_mask_overlap_control() {
    readback(std::iter::once(15));
}
