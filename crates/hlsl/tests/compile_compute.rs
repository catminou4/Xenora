use xenora_dxbc::container::Container;
use xenora_dxbc::interp::execute_compute_bound;
use xenora_hlsl::{Target, compile, preproc::NullIncludes};

#[test]
fn compiles_and_executes_simple_compute() {
    let source = r#"
RWStructuredBuffer<uint> Output : register(u0);
[numthreads(4,1,1)]
void main(uint3 tid : SV_DispatchThreadID) {
    uint x = tid.x;
    Output[tid.x] = x + 1;
}
"#;
    let out = compile(
        source,
        "simple.hlsl",
        "main",
        Target::Compute5,
        &[],
        &NullIncludes,
    )
    .unwrap();
    let container = Container::parse(&out.dxbc).unwrap();
    let shader = container.shader().unwrap();
    let actual = execute_compute_bound(&shader, &[0; 4], &[0; 4], &[0; 5], [1, 1, 1]).unwrap();
    assert_eq!(actual[..4], [1, 2, 3, 4]);
}

#[test]
fn reflection_and_cbuffer_compute() {
    let source = r#"
cbuffer Constants : register(b0) { uint Bias; float3 Pad; };
StructuredBuffer<uint> Input : register(t0);
RWStructuredBuffer<uint> Output : register(u0);
[numthreads(2,1,1)]
void main(uint3 tid : SV_DispatchThreadID) {
    Output[tid.x] = Input[tid.x] + Bias;
}
"#;
    let out = compile(
        source,
        "cb.hlsl",
        "main",
        Target::Compute5,
        &[],
        &NullIncludes,
    )
    .unwrap();
    let container = Container::parse(&out.dxbc).unwrap();
    let reflection = container.reflection().unwrap();
    assert_eq!(reflection.constant_buffers[0].variables[0].name, "Bias");
    assert_eq!(reflection.constant_buffers[0].variables[0].offset, 0);
    let shader = container.shader().unwrap();
    let actual =
        execute_compute_bound(&shader, &[5, 0, 0, 0], &[10, 20, 0, 0], &[0; 3], [1, 1, 1]).unwrap();
    assert_eq!(actual[..2], [15, 25]);
}

#[test]
fn for_loop_accumulates_on_cpu() {
    let source = r#"
RWStructuredBuffer<uint> Output : register(u0);
[numthreads(1,1,1)]
void main(uint3 tid : SV_DispatchThreadID) {
    uint x = 0;
    for (uint i = 0; i < 4; i++) { x += i; }
    Output[0] = x;
}
"#;
    let out = compile(
        source,
        "loop.hlsl",
        "main",
        Target::Compute5,
        &[],
        &NullIncludes,
    )
    .unwrap();
    let shader = Container::parse(&out.dxbc).unwrap().shader().unwrap();
    let actual = execute_compute_bound(&shader, &[0; 4], &[0; 4], &[0; 2], [1, 1, 1]).unwrap();
    assert_eq!(actual[0], 6);
}

#[test]
fn graphics_shaders_decode_and_reflect_container() {
    let vs_src = "float4 main(float3 pos : POSITION) : SV_Position { return float4(pos, 1.0); }";
    let ps_src =
        "float4 main(float4 pos : SV_Position) : SV_Target { return float4(1.0, 0.0, 0.0, 1.0); }";
    let vs = compile(
        vs_src,
        "v.hlsl",
        "main",
        Target::Vertex5,
        &[],
        &NullIncludes,
    )
    .unwrap();
    let ps = compile(ps_src, "p.hlsl", "main", Target::Pixel5, &[], &NullIncludes).unwrap();
    let vs = Container::parse(&vs.dxbc).unwrap().shader().unwrap();
    let ps = Container::parse(&ps.dxbc).unwrap().shader().unwrap();
    let result = xenora_dxbc::msl::graphics_msl(&vs, &ps);
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn realistic_raster_surface_compiles_and_reflects() {
    let vs_src = r#"
cbuffer Transform : register(b0) { row_major float4x4 World; float4 Tint; };
struct VsIn { float3 pos : POSITION; float2 uv : TEXCOORD0; };
struct VsOut { float4 pos : SV_Position; float2 uv : TEXCOORD0; };
VsOut main(VsIn input) {
    VsOut output;
    output.pos = mul(float4(input.pos, 1.0), World);
    output.uv = input.uv;
    return output;
}
"#;
    let ps_src = r#"
Texture2D<float4> Tex : register(t0);
SamplerState Samp : register(s0);
struct PsIn { float2 uv : TEXCOORD0; };
float4 main(PsIn input) : SV_Target {
    float4 texel = Tex.Sample(Samp, input.uv);
    float light = saturate(dot(texel.xyz, float3(0.5, 0.25, 0.25)));
    return float4(texel.rgb * light, texel.a);
}
"#;
    let vs = compile(
        vs_src,
        "vs.hlsl",
        "main",
        Target::Vertex5,
        &[],
        &NullIncludes,
    )
    .unwrap_or_else(|e| panic!("vs: {}", e.text()));
    let ps = compile(
        ps_src,
        "ps.hlsl",
        "main",
        Target::Pixel5,
        &[],
        &NullIncludes,
    )
    .unwrap_or_else(|e| panic!("ps: {}", e.text()));
    let vc = Container::parse(&vs.dxbc).unwrap();
    let pc = Container::parse(&ps.dxbc).unwrap();
    assert_eq!(vc.input_signature().unwrap().len(), 2);
    assert_eq!(vc.output_signature().unwrap().len(), 2);
    assert_eq!(pc.input_signature().unwrap()[0].name, "TEXCOORD");
    let reflection = vc.reflection().unwrap();
    assert_eq!(reflection.constant_buffers[0].variables[0].size, 64);
    assert_eq!(reflection.constant_buffers[0].variables[1].offset, 64);
    let vs_shader = vc.shader().unwrap();
    let ps_shader = pc.shader().unwrap();
    xenora_dxbc::msl::graphics_msl_bound(&vs_shader, &ps_shader)
        .unwrap_or_else(|e| panic!("msl: {e:?}"));
}

#[test]
fn cbuffer_arrays_use_one_vector_row_per_element() {
    let source = r#"
cbuffer Constants : register(b0) {
    float Leading;
    float Values[2];
    float4 After;
    float4 Wide[2];
};
RWStructuredBuffer<uint> Output : register(u0);
[numthreads(1,1,1)]
void main(uint3 tid : SV_DispatchThreadID) {
    Output[0] = (uint)Values[1];
}
"#;
    let out = compile(
        source,
        "arrays.hlsl",
        "main",
        Target::Compute5,
        &[],
        &NullIncludes,
    )
    .unwrap_or_else(|error| panic!("compile: {}", error.text()));
    let reflection = Container::parse(&out.dxbc).unwrap().reflection().unwrap();
    let variables = &reflection.constant_buffers[0].variables;
    assert_eq!(reflection.constant_buffers[0].size, 96);
    assert_eq!(
        variables
            .iter()
            .map(|v| (v.name.as_str(), v.offset, v.size))
            .collect::<Vec<_>>(),
        [
            ("Leading", 0, 4),
            ("Values", 16, 32),
            ("After", 48, 16),
            ("Wide", 64, 32),
        ]
    );
    assert_eq!(variables[1].ty.elements, 2);
    assert_eq!(variables[3].ty.elements, 2);

    let shader = Container::parse(&out.dxbc).unwrap().shader().unwrap();
    let mut constants = [0; 24];
    constants[8] = 11f32.to_bits();
    let actual = execute_compute_bound(&shader, &constants, &[0; 4], &[0; 2], [1, 1, 1]).unwrap();
    assert_eq!(actual[0], 11);
}
