// SPDX-License-Identifier: GPL-3.0-or-later

use xenora_dxbc::container::Container;
use xenora_dxbc::interp::{
    AddressMode, AlphaBlend, BlendState, CullMode, Filter, RasterInputs, RasterState, SamplerState,
    Texture, render_bound,
};
use xenora_hlsl::{Target, compile, preproc::IncludeResolver};

struct MemoryIncludes;

impl IncludeResolver for MemoryIncludes {
    fn resolve(
        &self,
        name: &str,
        _parent: &str,
        _system: bool,
    ) -> Result<Option<(String, String)>, String> {
        Ok((name == "memory.hlsli")
            .then(|| (name.to_owned(), "#define HLSL_HEADER 3\n".to_owned())))
    }
}

#[test]
fn compiled_row_major_raster_executes_on_cpu_reference() {
    let vertex = r#"#include "memory.hlsli"
cbuffer Transform : register(b0) { row_major float4x4 World; float4 Tint; };
struct VsIn { float3 pos : POSITION; float2 uv : TEXCOORD0; };
struct VsOut { float4 pos : SV_Position; float2 uv : TEXCOORD0; };
VsOut main(VsIn input) {
    VsOut output;
    output.pos = mul(float4(input.pos, 1.0), World);
    output.uv = input.uv + HLSL_HEADER;
    return output;
}
"#;
    let pixel = r#"Texture2D<float4> Tex : register(t0);
SamplerState Samp : register(s0);
struct PsIn { float2 uv : TEXCOORD0; };
float4 main(PsIn input) : SV_Target {
    float4 texel = Tex.Sample(Samp, input.uv);
    float light = saturate(dot(texel.xyz, float3(0.5, 0.25, 0.25)));
    return float4(texel.rgb * light, texel.a);
}
"#;
    let macros = [("HLSL_MAGIC".to_owned(), "4".to_owned())];
    let vertex = compile(
        vertex,
        "memory.hlsl",
        "main",
        Target::Vertex5,
        &macros,
        &MemoryIncludes,
    )
    .unwrap_or_else(|error| panic!("vertex: {}", error.text()));
    let pixel = compile(
        pixel,
        "memory.hlsl",
        "main",
        Target::Pixel5,
        &macros,
        &MemoryIncludes,
    )
    .unwrap_or_else(|error| panic!("pixel: {}", error.text()));
    let vertex_container = Container::parse(&vertex.dxbc).unwrap();
    let pixel_container = Container::parse(&pixel.dxbc).unwrap();
    assert_eq!(
        vertex_container.output_signature().unwrap()[0].name,
        "SV_Position"
    );
    let vertex_shader = vertex_container.shader().unwrap();
    let pixel_shader = pixel_container.shader().unwrap();
    xenora_dxbc::msl::graphics_msl_bound(&vertex_shader, &pixel_shader).unwrap();

    let positions = [[-1f32, 1., 0.5, 1.], [-1., -3., 0.5, 1.], [3., 1., 0.5, 1.]];
    let uvs = [[0f32, 0., 0., 1.], [0., 2., 0., 1.], [2., 0., 0., 1.]];
    // row-major identity matrix followed by one unused Tint vector
    let constants = [
        0x3f80_0000,
        0,
        0,
        0,
        0,
        0x3f80_0000,
        0,
        0,
        0,
        0,
        0x3f80_0000,
        0,
        0,
        0,
        0,
        0x3f80_0000,
        0,
        0,
        0,
        0,
    ];
    let texture = Texture {
        width: 2,
        height: 2,
        rgba8: vec![255; 16],
    };
    let color = vec![0; 8 * 8 * 4];
    let inputs = RasterInputs {
        vertices: &positions,
        auxiliary: &uvs,
        vertex_cbv: &constants,
        extent: [8, 8],
        color: &color,
        depth: None,
        texture: Some(&texture),
    };
    let state = RasterState {
        viewport: [0., 0., 8., 8., 0., 1.],
        scissor: None,
        cull: CullMode::None,
        front_counter_clockwise: false,
        depth_compare: None,
        depth_write: false,
        blend: BlendState {
            enabled: false,
            write_mask: 15,
            alpha: AlphaBlend::OneZero,
        },
        sampler: SamplerState {
            filter: Filter::Point,
            address_u: AddressMode::Clamp,
            address_v: AddressMode::Clamp,
        },
    };
    let result = render_bound(&vertex_shader, &pixel_shader, &inputs, &state).unwrap();
    assert_eq!(result.color, vec![255; 8 * 8 * 4]);
}

#[test]
fn malformed_or_truncated_sources_fail_without_panicking() {
    let source = r#"
#define VALUE 3
Texture2D<float4> Tex : register(t0);
struct In { float3 pos : POSITION; float2 uv : TEXCOORD0; };
float4 main(In input) : SV_Target {
    for (uint i = 0; i < VALUE; i++) { if (input.pos.x > 1) discard; }
    return float4(1, 0, 0, 1);
}
"#;
    for end in 0..=source.len() {
        let _ = compile(
            &source[..end],
            "truncated.hlsl",
            "main",
            Target::Pixel5,
            &[],
            &MemoryIncludes,
        );
    }
    for bad in [
        "#include \"missing.hlsli\"\nfloat4 main() : SV_Target { return 1; }",
        "#define X X\nfloat4 main() : SV_Target { return X; }",
        "float4 main() : SV_Target { return float4(1,1,1,1);",
        "float4 main() : SV_Target { input.xx = float2(1,1); return 1; }",
    ] {
        assert!(
            compile(
                bad,
                "bad.hlsl",
                "main",
                Target::Pixel5,
                &[],
                &MemoryIncludes
            )
            .is_err(),
            "malformed input unexpectedly compiled: {bad}"
        );
    }
}
