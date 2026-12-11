use xenora_hlsl::ast::Item;
use xenora_hlsl::parser::parse;

const SRC: &str = r#"
struct VsIn { float3 pos : POSITION; float2 uv : TEXCOORD0; };
cbuffer Constants : register(b0) { row_major float4x4 World; float4 Bias; };
Texture2D<float4> Tex : register(t0);
SamplerState Samp : register(s0);
RWStructuredBuffer<uint> OutBuf : register(u0);

[numthreads(4,1,1)]
void main(uint3 tid : SV_DispatchThreadID) {
  uint x = tid.x;
  for (uint i = 0; i < 2; i++) { x += i; }
  if (x > 3) { OutBuf[tid.x] = x; } else { discard; }
}
"#;

#[test]
fn parses_sm5_surface() {
    let module = parse(SRC, "test.hlsl").unwrap();
    assert!(module.items.iter().any(|i| matches!(i, Item::Struct(_))));
    assert!(module.items.iter().any(|i| matches!(i, Item::CBuffer(_))));
    assert!(module.items.iter().any(|i| matches!(i, Item::Resource(_))));
    assert!(
        module
            .items
            .iter()
            .any(|i| matches!(i, Item::Function(f) if f.numthreads == Some([4,1,1])))
    );
}
