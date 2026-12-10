// SPDX-License-Identifier: GPL-3.0-or-later

use std::fmt::Write;

use xenora_decoder::{
    CompareRelation, DecodedInstruction, ExportTarget, GraphicsSampleMode, ImageDimension,
    Instruction, InterpolationPhase, PackedSelect, ScalarSource, VectorF16TernaryVop3Op,
    VectorF16Vop3Op, VectorPackedOp, VectorSource, VectorUnaryOp,
};

use super::{
    Architecture, Binary, CompileError, CompiledShader, GraphicsTextureKind, Value, VectorBinary,
    VectorLowering, VectorTernary, VectorUnary, decode_fixture, ternary_expression,
    unary_expression, vector_expression,
};

/// Entry point of the translated vertex stage.
pub const VERTEX_ENTRY_POINT: &str = "xenora_vertex";
/// Entry point of the translated pixel stage.
pub const PIXEL_ENTRY_POINT: &str = "xenora_pixel";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Vertex,
    Pixel,
}

impl Stage {
    fn name(self) -> &'static str {
        match self {
            Self::Vertex => "vertex",
            Self::Pixel => "pixel",
        }
    }
}

#[derive(Clone, Copy)]
enum Float4Input {
    Position,
    Color,
    Instance,
}

#[derive(Clone, Copy)]
enum SampleKind {
    Lod(Option<Value>),
    Derivatives([Value; 4]),
    Gather(u8),
}

/// A graphics scalar value. Scalar arithmetic remains compile-time; bounded
/// SMEM constant-buffer loads are the only runtime uniform scalar values.
#[derive(Clone, Copy)]
enum ScalarValue {
    Constant(u32),
    Runtime(Value),
}

#[derive(Clone, Copy)]
enum Op {
    VertexInput(Float4Input, u8),
    InstanceId,
    Constant(u32),
    /// One dword loaded from a logical constant buffer. The runtime validates
    /// the aligned range against the bound view before execution.
    ConstantBufferLoad {
        slot: u8,
        byte_offset: u32,
    },
    Interpolate(u8, u8),
    Binary(Binary, Value, Value),
    /// A VOP1 unary operation on the raw dword bits of one value. The result
    /// stays in a dword SSA slot and is reinterpreted with `as_type` by the
    /// operations that need a floating-point value.
    Unary(VectorUnary, Value),
    /// A VOP2 integer or bitwise operation on the raw dword bits of two
    /// values, kept in a dword SSA slot like `Unary`.
    IntegerBinary(VectorBinary, Value, Value),
    /// A default-field three-input VOP3 integer operation on raw dwords.
    IntegerTernary(VectorTernary, Value, Value, Value),
    /// A VOP2 binary16 fused multiply-add whose addend is the old
    /// destination value.
    F16Fma(Value, Value, Value),
    /// A VOP3 three-source binary16 minimum.
    F16Min3(Value, Value, Value),
    /// A VOP3 three-source binary16 maximum.
    F16Max3(Value, Value, Value),
    /// A VOP3 three-source binary16 median.
    F16Med3(Value, Value, Value),
    /// A packed 16-bit integer operation with default selection and clamp
    /// fields; the third operand is the multiply-add addend when present.
    PackedInteger {
        op: VectorPackedOp,
        first: Value,
        second: Value,
        third: Option<Value>,
        select: PackedSelect,
    },
    /// A packed integer dot product with default fields.
    PackedDot(VectorPackedOp, Value, Value, Value),
    /// A packed binary16 operation on dword values with the default
    /// OP_SEL/OP_SEL_HI pairing, no clamp and no per-half negate.
    PackedF16 {
        op: VectorPackedOp,
        first: Value,
        second: Value,
        third: Option<Value>,
        low_neg: u8,
        high_neg: u8,
        select: PackedSelect,
    },
    Sample2d {
        kind: SampleKind,
        u: Value,
        v: Value,
        texture_index: u8,
        sampler_index: u8,
    },
    DiscardUnless(CompareRelation, Value, Value),
    SampleGraphics {
        mode: GraphicsSampleMode,
        dimension: ImageDimension,
        coordinates: [Value; 3],
        comparison: Option<Value>,
        lod: Option<Value>,
        component: u8,
        texture_index: u8,
        sampler_index: u8,
    },
    ResourceInfoGraphics {
        mip: Value,
        dimension: ImageDimension,
        texture_index: u8,
        component: u8,
    },
    ResourceInfo {
        mip: Value,
        texture_index: u8,
        component: u8,
    },
    SampleChannel {
        sample: Value,
        component: u8,
    },
}

struct Export {
    offset: usize,
    values: [Value; 4],
    /// Whether a color export carries the DONE flag. Position exports always
    /// carry it and parameter exports never do in the bounded contract.
    done: bool,
}

#[derive(Default)]
struct StageIr {
    values: Vec<(Option<usize>, Op)>,
    position: Option<Export>,
    parameters: [Option<Export>; 8],
    colors: [Option<Export>; 4],
    depth: Option<Export>,
    null_export: Option<usize>,
    /// Highest required byte end of each logical constant buffer.
    constant_buffers: [Option<usize>; 4],
}

impl StageIr {
    fn push(&mut self, offset: Option<usize>, op: Op) -> Value {
        let value = Value(self.values.len());
        self.values.push((offset, op));
        value
    }

    // Every operand was checked by the lift and precedes its SSA user. Walk
    // backward from exports and interface operations without renumbering the
    // values, so the full diagnostic IR retains its original offsets and names.
    fn live_values(&self) -> Vec<bool> {
        let mut live = vec![false; self.values.len()];
        for export in self
            .position
            .iter()
            .chain(self.parameters.iter().flatten())
            .chain(self.colors.iter().flatten())
            .chain(self.depth.iter())
        {
            for value in export.values {
                live[value.0] = true;
            }
        }
        for (index, &(_, op)) in self.values.iter().enumerate().rev() {
            // Keep the existing input/interpolation and sampled-resource ABI.
            // A sample is retained even if none of its channels reaches an export.
            if matches!(
                op,
                Op::VertexInput(..)
                    | Op::InstanceId
                    | Op::Interpolate(..)
                    | Op::Sample2d { .. }
                    | Op::SampleGraphics { .. }
                    | Op::DiscardUnless(..)
                    | Op::ResourceInfoGraphics { .. }
                    | Op::ResourceInfo { .. }
            ) {
                live[index] = true;
            }
            if !live[index] {
                continue;
            }
            let mut mark = |value: Value| live[value.0] = true;
            match op {
                Op::VertexInput(..)
                | Op::InstanceId
                | Op::Constant(..)
                | Op::ConstantBufferLoad { .. }
                | Op::Interpolate(..) => {}
                Op::Unary(_, source) | Op::SampleChannel { sample: source, .. } => mark(source),
                Op::Binary(_, first, second)
                | Op::IntegerBinary(_, first, second)
                | Op::DiscardUnless(_, first, second) => {
                    mark(first);
                    mark(second);
                }
                Op::IntegerTernary(_, first, second, third)
                | Op::F16Fma(first, second, third)
                | Op::F16Min3(first, second, third)
                | Op::F16Max3(first, second, third)
                | Op::F16Med3(first, second, third)
                | Op::PackedDot(_, first, second, third) => {
                    mark(first);
                    mark(second);
                    mark(third);
                }
                Op::PackedInteger {
                    first,
                    second,
                    third,
                    ..
                }
                | Op::PackedF16 {
                    first,
                    second,
                    third,
                    ..
                } => {
                    mark(first);
                    mark(second);
                    if let Some(third) = third {
                        mark(third);
                    }
                }
                Op::Sample2d { u, v, kind, .. } => {
                    mark(u);
                    mark(v);
                    match kind {
                        SampleKind::Lod(Some(lod)) => mark(lod),
                        SampleKind::Derivatives(derivatives) => {
                            for derivative in derivatives {
                                mark(derivative);
                            }
                        }
                        _ => {}
                    }
                }
                Op::SampleGraphics {
                    coordinates,
                    dimension,
                    comparison,
                    lod,
                    ..
                } => {
                    for coordinate in &coordinates[..usize::from(dimension.coordinate_count())] {
                        mark(*coordinate);
                    }
                    if let Some(comparison) = comparison {
                        mark(comparison);
                    }
                    if let Some(lod) = lod {
                        mark(lod);
                    }
                }
                Op::ResourceInfo { mip, .. } | Op::ResourceInfoGraphics { mip, .. } => mark(mip),
            }
        }
        live
    }
}

fn used_constant_buffers(stage: &StageIr) -> [bool; 4] {
    let mut used = [false; 4];
    for (_, op) in &stage.values {
        if let Op::ConstantBufferLoad { slot, .. } = op {
            used[usize::from(*slot)] = true;
        }
    }
    used
}

/// Compiles a linked synthetic gfx1030 pipeline with one through four
/// contiguous RGBA8 color attachments.
///
/// Vertex VGPRs 0–3 receive one clip-space position from buffer 0 and VGPRs 4–7
/// receive one float4 of attributes from buffer 1. VGPRs 8–11 receive one float4
/// of optional instance attributes from buffer 6, indexed by the absolute
/// instance ID, which VGPR 12 receives as a raw u32. Pixel VGPRs 0 and 1 remain
/// reserved for barycentric coordinates. Interpolation pairs for PARAM0–7
/// lower to Metal center-perspective interpolation.
///
/// Fragment sampling binds up to four paired texture and sampler slots. Image
/// resource queries receive the dimensions and mip count of the bound view.
/// FP32 multiplication and vertex addition use separate operations and
/// require the backend's safe and precise Metal math modes.
pub fn compile_graphics(
    architecture: Architecture,
    vertex: &[u8],
    pixel: &[u8],
) -> Result<CompiledShader, CompileError> {
    let compile_stage = |stage: Stage, bytes: &[u8]| {
        let result = decode_fixture(architecture, bytes).and_then(|decoded| {
            let lifted = lift(stage, &decoded, bytes.len())?;
            Ok((decoded, lifted))
        });
        result.map_err(|error| CompileError::GraphicsStage {
            stage: stage.name(),
            error: Box::new(error),
        })
    };
    let (vertex_decoded, vertex) = compile_stage(Stage::Vertex, vertex)?;
    let (pixel_decoded, pixel) = compile_stage(Stage::Pixel, pixel)?;
    let position = vertex.position.as_ref().ok_or(CompileError::GraphicsLink {
        reason: "vertex stage requires a POS0 export",
    })?;
    let color_mask = pixel
        .colors
        .iter()
        .enumerate()
        .fold(0u8, |mask, (index, export)| {
            mask | u8::from(export.is_some()) << index
        });
    if color_mask & 1 == 0 && pixel.depth.is_none() && pixel.null_export.is_none() {
        return Err(CompileError::GraphicsLink {
            reason: "pixel stage requires an MRT0 export",
        });
    }
    if color_mask & (color_mask + 1) != 0 {
        return Err(CompileError::GraphicsLink {
            reason: "pixel MRT exports must be contiguous from MRT0",
        });
    }
    let color_count = usize::from(color_mask.count_ones() as u8);
    let final_export_offset = pixel.colors[..color_count]
        .iter()
        .flatten()
        .chain(&pixel.depth)
        .map(|export| export.offset)
        .chain(pixel.null_export)
        .max()
        .expect("pixel export");
    for export in pixel.colors[..color_count]
        .iter()
        .flatten()
        .chain(&pixel.depth)
    {
        if export.done != (export.offset == final_export_offset) {
            return Err(CompileError::GraphicsLink {
                reason: "pixel DONE must be set only on the final MRT or MRTZ export",
            });
        }
    }
    let exported_parameters = vertex
        .parameters
        .iter()
        .enumerate()
        .fold(0u16, |mask, (index, export)| {
            mask | u16::from(export.is_some()) << index
        });
    let interpolated_attributes = pixel.values.iter().fold(0u16, |mask, (_, op)| match op {
        Op::Interpolate(attribute, _) => mask | (1 << attribute),
        _ => mask,
    });
    if exported_parameters != interpolated_attributes {
        return Err(CompileError::GraphicsLink {
            reason: "vertex PARAM0-7 exports and pixel attr0-7 interpolation must cover the same slots",
        });
    }
    let interpolates = interpolated_attributes != 0;

    let fragment_bindings = sample_bindings(&pixel)?;
    let vertex_bindings = sample_bindings(&vertex)?;
    let graphics_texture_mask = fragment_bindings.texture_mask();
    let graphics_sampler_mask = fragment_bindings.sampler_mask();
    let graphics_uses_lod_bias = fragment_bindings.uses_lod_bias();
    let graphics_vertex_texture_mask = vertex_bindings.texture_mask();
    let graphics_vertex_sampler_mask = vertex_bindings.sampler_mask();
    let graphics_vertex_uses_lod_bias = vertex_bindings.uses_lod_bias();

    let mut graphics_uses_instance_attributes = false;
    let mut uses_instance_id = false;
    for (_, op) in &vertex.values {
        graphics_uses_instance_attributes |=
            matches!(op, Op::VertexInput(Float4Input::Instance, _));
        uses_instance_id |= matches!(op, Op::InstanceId);
    }

    let mut disassembly = String::new();
    for (name, instructions) in [("vertex", vertex_decoded), ("pixel", pixel_decoded)] {
        let _ = writeln!(disassembly, "{name}:");
        for instruction in instructions {
            let _ = writeln!(disassembly, "{instruction}");
        }
    }

    let mut ir = String::from("vertex:\n");
    let mut msl = String::from("#include <metal_stdlib>\nusing namespace metal;\n\n");
    if graphics_sampler_mask != 0 || graphics_vertex_sampler_mask != 0 {
        msl.push_str("static inline bool xenora_graphics_finite(float value) {\n    return (as_type<uint>(value) & 0x7f800000u) != 0x7f800000u;\n}\n\n");
    }
    let packed_f16 = uses_packed_f16(&vertex) || uses_packed_f16(&pixel);
    let integer_to_half = uses_integer_to_half(&vertex) || uses_integer_to_half(&pixel);
    let half_fract = uses_half_fract(&vertex) || uses_half_fract(&pixel);
    let half_binary = uses_half_binary(&vertex) || uses_half_binary(&pixel);
    if packed_f16 || integer_to_half || half_fract || half_binary {
        msl.push_str(super::F16_CLASSIFY_HELPERS);
        msl.push('\n');
    }
    if packed_f16 || half_binary {
        msl.push_str(super::F16_ARITHMETIC_HELPERS);
        msl.push('\n');
    }
    if uses_half_ldexp(&vertex) || uses_half_ldexp(&pixel) {
        msl.push_str(super::F16_LDEXP_HELPERS);
        msl.push('\n');
    }
    if uses_half_med3(&vertex) || uses_half_med3(&pixel) {
        msl.push_str(super::F16_MED3_HELPERS);
        msl.push('\n');
    }
    if packed_f16 {
        msl.push_str(super::F16_PACKED_HELPERS);
        msl.push('\n');
    }
    if integer_to_half {
        msl.push_str(super::F16_INTEGER_HELPERS);
        msl.push('\n');
    }
    if uses_half_conversion(&vertex) || uses_half_conversion(&pixel) {
        msl.push_str(super::F16_CONVERSION_HELPERS);
        msl.push('\n');
    }
    if uses_half_rounding(&vertex) || uses_half_rounding(&pixel) {
        msl.push_str(super::F16_ROUNDING_HELPERS);
        msl.push('\n');
    }
    if half_fract {
        msl.push_str(super::F16_FRACT_HELPERS);
        msl.push('\n');
    }
    if uses_f32_fract(&vertex) || uses_f32_fract(&pixel) {
        msl.push_str(super::F32_FRACT_HELPERS);
        msl.push('\n');
    }
    if uses_float_int(&vertex) || uses_float_int(&pixel) {
        msl.push_str(super::FLOAT_INT_HELPERS);
        msl.push('\n');
    }
    if uses_dots(&vertex) || uses_dots(&pixel) {
        msl.push_str(super::DOT_HELPERS);
        msl.push('\n');
    }
    msl.push_str("struct VertexOutput {\n    float4 position [[position]];\n");
    for (index, export) in vertex.parameters.iter().enumerate() {
        if export.is_some() {
            let _ = writeln!(
                msl,
                "    float4 parameter{index} [[user(locn{index}), center_perspective]];"
            );
        }
    }
    let _ = write!(
        msl,
        "}};\n\nvertex VertexOutput {VERTEX_ENTRY_POINT}(\n    uint vertex_id [[vertex_id]],\n    device const float4* positions [[buffer(0)]],\n    device const float4* colors [[buffer(1)]]"
    );
    if graphics_uses_instance_attributes || uses_instance_id {
        msl.push_str(",\n    uint instance_id [[instance_id]]");
    }
    if graphics_uses_instance_attributes {
        msl.push_str(",\n    device const float4* instances [[buffer(6)]]");
    }
    for (slot, used) in used_constant_buffers(&vertex).iter().enumerate() {
        if *used {
            let _ = write!(
                msl,
                ",\n    constant uint* xenora_cbv{slot} [[buffer({})]]",
                slot + 2
            );
        }
    }
    let vertex_params = binding_parameters(&vertex_bindings, 7, 8);
    for param in vertex_params {
        let _ = write!(msl, ",\n    {param}");
    }
    msl.push_str(") {\n");
    emit_values(&vertex, &mut ir, &mut msl);
    msl.push_str("    VertexOutput output;\n");
    emit_export(position, "pos0", "output.position", &mut ir, &mut msl);
    for (index, parameter) in vertex.parameters.iter().enumerate() {
        if let Some(parameter) = parameter {
            let target = format!("param{index}");
            let field = format!("output.parameter{index}");
            emit_export(parameter, &target, &field, &mut ir, &mut msl);
        }
    }
    let has_pixel_output = color_count != 0 || pixel.depth.is_some();
    msl.push_str("    return output;\n}\n\n");
    if has_pixel_output {
        msl.push_str("struct PixelOutput {\n");
    }
    for index in 0..color_count {
        let _ = writeln!(msl, "    float4 color{index} [[color({index})]];");
    }
    if pixel.depth.is_some() {
        msl.push_str("    float depth [[depth(any)]];\n");
    }
    if has_pixel_output {
        msl.push_str("};\n\n");
    }
    let mut params = Vec::new();
    if interpolates {
        params.push("VertexOutput input [[stage_in]]".to_string());
    }
    params.extend(binding_parameters(&fragment_bindings, 4, 5));
    for (slot, used) in used_constant_buffers(&pixel).iter().enumerate() {
        if *used {
            params.push(format!(
                "constant uint* xenora_cbv{slot} [[buffer({slot})]]"
            ));
        }
    }
    let param_str = params.join(",\n    ");
    let param_decl = if params.is_empty() {
        String::new()
    } else if params.len() == 1 {
        param_str
    } else {
        format!("\n    {param_str}")
    };
    let output_type = if has_pixel_output {
        "PixelOutput"
    } else {
        "void"
    };
    let _ = writeln!(
        msl,
        "fragment {output_type} {PIXEL_ENTRY_POINT}({param_decl}) {{"
    );
    ir.push_str("pixel:\n");
    emit_values(&pixel, &mut ir, &mut msl);
    if has_pixel_output {
        msl.push_str("    PixelOutput output;\n");
    }
    for (index, color) in pixel.colors.iter().enumerate() {
        if let Some(color) = color {
            let target = format!("mrt{index}");
            let field = format!("output.color{index}");
            emit_export(color, &target, &field, &mut ir, &mut msl);
        }
    }
    if let Some(depth) = &pixel.depth {
        let [depth_value, _, _, _] = depth.values;
        let _ = writeln!(ir, "{:04x}: export.f32 mrtz, {depth_value}", depth.offset);
        let _ = writeln!(msl, "    output.depth = {depth_value};");
    }
    if has_pixel_output {
        msl.push_str("    return output;\n");
    }
    msl.push_str("}\n");
    let graphics_vertex_constant_buffer_bytes = vertex.constant_buffers.map(|end| end.unwrap_or(0));
    let graphics_fragment_constant_buffer_bytes =
        pixel.constant_buffers.map(|end| end.unwrap_or(0));
    let graphics_constant_buffer_bytes = std::array::from_fn(|slot| {
        graphics_vertex_constant_buffer_bytes[slot]
            .max(graphics_fragment_constant_buffer_bytes[slot])
    });
    Ok(CompiledShader {
        disassembly,
        ir,
        msl,
        compute_output: None,
        graphics_constant_buffer_bytes,
        graphics_vertex_constant_buffer_bytes,
        graphics_fragment_constant_buffer_bytes,
        graphics_color_count: color_count,
        graphics_writes_depth: pixel.depth.is_some(),
        graphics_uses_texture: graphics_texture_mask != 0,
        graphics_texture_mask,
        graphics_sampler_mask,
        graphics_texture_kinds: fragment_bindings.texture_kinds,
        graphics_vertex_texture_kinds: vertex_bindings.texture_kinds,
        graphics_vertex_texture_mask,
        graphics_vertex_sampler_mask,
        graphics_comparison_sampler_mask: fragment_bindings.comparison_sampler_mask,
        graphics_vertex_comparison_sampler_mask: vertex_bindings.comparison_sampler_mask,
        graphics_implicit_comparison_texture_mask: fragment_bindings
            .implicit_comparison_texture_mask,
        graphics_vertex_uses_lod_bias,
        graphics_uses_instance_attributes,
        graphics_uses_lod_bias,
    })
}

#[derive(Default)]
struct SampleBindings {
    texture_kinds: [Option<GraphicsTextureKind>; 4],
    sample_sampler_mask: u8,
    gather_sampler_mask: u8,
    comparison_sampler_mask: u8,
    explicit_comparison_sampler_mask: u8,
    implicit_comparison_texture_mask: u8,
}
impl SampleBindings {
    fn texture_mask(&self) -> u8 {
        self.texture_kinds
            .iter()
            .enumerate()
            .fold(0, |mask, (slot, kind)| {
                mask | (u8::from(kind.is_some()) << slot)
            })
    }
    fn uses_lod_bias(&self) -> bool {
        (self.sample_sampler_mask | self.explicit_comparison_sampler_mask) != 0
    }
    fn sampler_mask(&self) -> u8 {
        self.sample_sampler_mask | self.gather_sampler_mask | self.comparison_sampler_mask
    }
}
fn graphics_texture_kind(dim: ImageDimension, comparison: bool) -> GraphicsTextureKind {
    use GraphicsTextureKind::*;
    match (dim, comparison) {
        (ImageDimension::D2, false) => Color2d,
        (ImageDimension::D2Array, false) => Color2dArray,
        (ImageDimension::Cube, false) => ColorCube,
        (ImageDimension::D2, true) => Depth2d,
        (ImageDimension::D2Array, true) => Depth2dArray,
        (ImageDimension::Cube, true) => DepthCube,
    }
}
fn sample_bindings(stage: &StageIr) -> Result<SampleBindings, CompileError> {
    let mut bindings = SampleBindings::default();
    for &(offset, op) in &stage.values {
        let (slot, kind) = match op {
            Op::Sample2d {
                texture_index,
                sampler_index,
                kind,
                ..
            } => {
                let mask = 1 << sampler_index;
                if matches!(kind, SampleKind::Gather(_)) {
                    bindings.gather_sampler_mask |= mask;
                } else {
                    bindings.sample_sampler_mask |= mask;
                }
                (texture_index, GraphicsTextureKind::Color2d)
            }
            Op::SampleGraphics {
                texture_index,
                sampler_index,
                dimension,
                mode,
                ..
            } => {
                let mask = 1 << sampler_index;
                if mode.comparison() {
                    bindings.comparison_sampler_mask |= mask;
                    if mode == GraphicsSampleMode::Compare {
                        bindings.implicit_comparison_texture_mask |= 1 << texture_index;
                    } else {
                        bindings.explicit_comparison_sampler_mask |= mask;
                    }
                } else if mode == GraphicsSampleMode::Gather {
                    bindings.gather_sampler_mask |= mask;
                } else {
                    bindings.sample_sampler_mask |= mask;
                }
                (
                    texture_index,
                    graphics_texture_kind(dimension, mode.comparison()),
                )
            }
            Op::ResourceInfo { texture_index, .. } => (texture_index, GraphicsTextureKind::Color2d),
            Op::ResourceInfoGraphics {
                texture_index,
                dimension,
                ..
            } => (texture_index, graphics_texture_kind(dimension, false)),
            _ => continue,
        };
        let binding = &mut bindings.texture_kinds[usize::from(slot)];
        if binding.is_some_and(|existing| existing != kind)
            || (bindings.comparison_sampler_mask
                & (bindings.sample_sampler_mask | bindings.gather_sampler_mask))
                != 0
        {
            return Err(CompileError::Verify {
                offset: offset.unwrap_or(0),
                reason: "incompatible texture dimension or comparison sampler uses on one binding",
            });
        }
        *binding = Some(kind);
    }
    Ok(bindings)
}
fn binding_parameters(bindings: &SampleBindings, bias_buffer: u8, fault_buffer: u8) -> Vec<String> {
    let mut params = Vec::new();
    use GraphicsTextureKind::*;
    for (slot, kind) in bindings.texture_kinds.iter().enumerate() {
        if let Some(kind) = kind {
            let texture = match kind {
                Color2d => "texture2d<float, access::sample>",
                Color2dArray => "texture2d_array<float, access::sample>",
                ColorCube => "texturecube<float, access::sample>",
                Depth2d => "depth2d<float>",
                Depth2dArray => "depth2d_array<float>",
                DepthCube => "depthcube<float>",
            };
            params.push(format!("{texture} tex{slot} [[texture({slot})]]"));
        }
        if (bindings.sample_sampler_mask | bindings.comparison_sampler_mask) & (1 << slot) != 0 {
            params.push(format!("sampler samp{slot} [[sampler({slot})]]"));
        }
        if bindings.gather_sampler_mask & (1 << slot) != 0 {
            params.push(format!(
                "sampler xenora_gather_sampler{slot} [[sampler({})]]",
                slot + 4
            ));
        }
    }
    if bindings.uses_lod_bias() {
        params.push(format!(
            "constant float* xenora_lod_bias [[buffer({bias_buffer})]]"
        ));
    }
    if bindings.sampler_mask() != 0 {
        params.push(format!(
            "device atomic_uint* xenora_sampling_fault [[buffer({fault_buffer})]]"
        ));
    }
    params
}

/// Whether the graphics stages accept a VOP1 unary form. The half and
/// binary32/integer conversions, the bit operations and the binary32 rounding
/// forms are accepted; other unary forms are left to the compute path.
fn graphics_unary(op: VectorUnaryOp) -> bool {
    matches!(
        op,
        VectorUnaryOp::NotB32
            | VectorUnaryOp::BfrevB32
            | VectorUnaryOp::FfbhU32
            | VectorUnaryOp::FfblB32
            | VectorUnaryOp::FfbhI32
            | VectorUnaryOp::TruncF32
            | VectorUnaryOp::CeilF32
            | VectorUnaryOp::RndneF32
            | VectorUnaryOp::FloorF32
            | VectorUnaryOp::CvtF32I32
            | VectorUnaryOp::CvtF32U32
            | VectorUnaryOp::CvtF32Ubyte0
            | VectorUnaryOp::CvtF32Ubyte1
            | VectorUnaryOp::CvtF32Ubyte2
            | VectorUnaryOp::CvtF32Ubyte3
            | VectorUnaryOp::ConvertF16ToF32
            | VectorUnaryOp::ConvertF32ToF16
            | VectorUnaryOp::ConvertU16ToF16
            | VectorUnaryOp::ConvertI16ToF16
            | VectorUnaryOp::ConvertF16ToU16
            | VectorUnaryOp::ConvertF16ToI16
            | VectorUnaryOp::ConvertF32ToU32
            | VectorUnaryOp::ConvertF32ToI32
            | VectorUnaryOp::ConvertRpiF32ToI32
            | VectorUnaryOp::ConvertFlrF32ToI32
            | VectorUnaryOp::ConvertI4ToF32
            | VectorUnaryOp::TruncateF16
            | VectorUnaryOp::FloorF16
            | VectorUnaryOp::CeilingF16
            | VectorUnaryOp::RoundNearestEvenF16
            | VectorUnaryOp::SatPackU8I16
            | VectorUnaryOp::FractF16
            | VectorUnaryOp::FrexpMantF16
            | VectorUnaryOp::FrexpExpI16F16
            | VectorUnaryOp::FractF32
            | VectorUnaryOp::FrexpMantF32
            | VectorUnaryOp::FrexpExpI32F32
    )
}

/// Whether any emitted value needs the packed binary16 helper blocks.
fn uses_packed_f16(stage: &StageIr) -> bool {
    stage
        .values
        .iter()
        .any(|(_, op)| matches!(op, Op::PackedF16 { .. }))
}

/// Whether any emitted value widens or narrows binary16.
fn uses_half_conversion(stage: &StageIr) -> bool {
    stage.values.iter().any(|(_, op)| {
        matches!(
            op,
            Op::Unary(
                VectorUnary::ConvertF16ToF32
                    | VectorUnary::ConvertF32ToF16
                    | VectorUnary::ConvertF16ToU16
                    | VectorUnary::ConvertF16ToI16,
                _
            )
        )
    })
}

/// Whether any emitted value converts a 16-bit integer to binary16.
fn uses_integer_to_half(stage: &StageIr) -> bool {
    stage.values.iter().any(|(_, op)| {
        matches!(
            op,
            Op::Unary(
                VectorUnary::ConvertU16ToF16 | VectorUnary::ConvertI16ToF16,
                _
            )
        )
    })
}

/// Whether any emitted value needs the integer dot-product helper block.
fn uses_dots(stage: &StageIr) -> bool {
    stage
        .values
        .iter()
        .any(|(_, op)| matches!(op, Op::PackedDot(..)))
}

/// Whether any emitted value needs the binary16 median helper.
fn uses_half_med3(stage: &StageIr) -> bool {
    stage
        .values
        .iter()
        .any(|(_, op)| matches!(op, Op::F16Med3(..)))
}

/// Whether any emitted value needs the binary16 power-of-two scaling helper.
fn uses_half_ldexp(stage: &StageIr) -> bool {
    stage.values.iter().any(|(_, op)| {
        matches!(
            op,
            Op::Binary(Binary::Vector(operation), _, _) if operation.is_ldexp_f16()
        )
    })
}

/// Whether any emitted value needs the binary16 arithmetic helpers.
fn uses_half_binary(stage: &StageIr) -> bool {
    stage.values.iter().any(|(_, op)| match op {
        Op::Binary(Binary::Vector(operation), _, _) => operation.is_f16(),
        Op::F16Fma(..) | Op::F16Min3(..) | Op::F16Max3(..) | Op::F16Med3(..) => true,
        _ => false,
    })
}

/// Whether any emitted value needs the binary16 integral-rounding helpers.
fn uses_half_rounding(stage: &StageIr) -> bool {
    stage.values.iter().any(|(_, op)| {
        matches!(
            op,
            Op::Unary(
                VectorUnary::TruncateF16
                    | VectorUnary::FloorF16
                    | VectorUnary::CeilingF16
                    | VectorUnary::RoundNearestEvenF16,
                _
            )
        )
    })
}

/// Whether any emitted value needs the binary16 fract/frexp helper block.
fn uses_half_fract(stage: &StageIr) -> bool {
    stage.values.iter().any(|(_, op)| {
        matches!(
            op,
            Op::Unary(
                VectorUnary::FractF16 | VectorUnary::FrexpMantF16 | VectorUnary::FrexpExpI16F16,
                _
            )
        )
    })
}

/// Whether any emitted value needs the binary32 fract/frexp helper block.
fn uses_f32_fract(stage: &StageIr) -> bool {
    stage.values.iter().any(|(_, op)| {
        matches!(
            op,
            Op::Unary(
                VectorUnary::FractF32 | VectorUnary::FrexpMantF32 | VectorUnary::FrexpExpI32F32,
                _
            )
        )
    })
}

/// Whether any emitted value needs the binary32/integer conversion helpers.
fn uses_float_int(stage: &StageIr) -> bool {
    stage.values.iter().any(|(_, op)| {
        matches!(
            op,
            Op::Unary(
                VectorUnary::ConvertF32ToU32
                    | VectorUnary::ConvertF32ToI32
                    | VectorUnary::ConvertRpiF32ToI32
                    | VectorUnary::ConvertFlrF32ToI32
                    | VectorUnary::ConvertI4ToF32,
                _
            )
        )
    })
}

// s0-s7 and s8-s11 are reserved for the synthetic texture/sampler ABI.
const GRAPHICS_SGPRS: usize = 106;

fn scalar_index(register: u8) -> Result<usize, &'static str> {
    if (12..=105).contains(&register) {
        Ok(usize::from(register))
    } else {
        Err("graphics scalar registers s0-s11 and special registers are reserved")
    }
}

fn read_graphics_scalar(
    scalars: &[Option<ScalarValue>; GRAPHICS_SGPRS],
    source: ScalarSource,
) -> Result<u32, &'static str> {
    match source {
        ScalarSource::Immediate(bits) => Ok(bits),
        ScalarSource::Register(register) => match scalars[scalar_index(register)?] {
            Some(ScalarValue::Constant(bits)) => Ok(bits),
            Some(ScalarValue::Runtime(_)) => {
                Err("graphics scalar arithmetic on a runtime constant-buffer value is unsupported")
            }
            None => Err("graphics scalar source is uninitialized"),
        },
    }
}

fn read_graphics_scalar_runtime(
    scalars: &[Option<ScalarValue>; GRAPHICS_SGPRS],
    register: u8,
) -> Result<Option<Value>, &'static str> {
    match scalars[scalar_index(register)?] {
        Some(ScalarValue::Runtime(value)) => Ok(Some(value)),
        Some(ScalarValue::Constant(_)) | None => Ok(None),
    }
}

fn cbv_descriptor_slot(resource: u8) -> Option<u8> {
    match resource {
        28 => Some(0),
        32 => Some(1),
        36 => Some(2),
        40 => Some(3),
        _ => None,
    }
}

fn overlaps_cbv_descriptors(dst: u8, dwords: u8) -> bool {
    let first = u32::from(dst);
    let end = first + u32::from(dwords);
    (28..44).any(|descriptor| first <= descriptor && descriptor < end)
}

fn graphics_scalar_pair_indices(register: u8) -> Result<(usize, usize), &'static str> {
    if !register.is_multiple_of(2) {
        return Err("graphics wide scalar source must be an even SGPR pair");
    }
    Ok((scalar_index(register)?, scalar_index(register + 1)?))
}

fn read_graphics_scalar_pair(
    scalars: &[Option<ScalarValue>; GRAPHICS_SGPRS],
    register: u8,
) -> Result<u64, &'static str> {
    let (low, high) = graphics_scalar_pair_indices(register)?;
    let scalar = |value| match value {
        Some(ScalarValue::Constant(bits)) => Ok(bits),
        Some(ScalarValue::Runtime(_)) => {
            Err("graphics scalar arithmetic on a runtime constant-buffer value is unsupported")
        }
        None => Err("graphics scalar source is uninitialized"),
    };
    let low = scalar(scalars[low])?;
    let high = scalar(scalars[high])?;
    Ok(u64::from(low) | (u64::from(high) << 32))
}

// A branch may skip or revisit scalar instructions whose operand shapes are
// valid for this stage. Initialization is checked along the executed path.
// In particular, scalar instructions that touch EXEC and any vector operation
// are outside these regions, even if the corresponding edge is never taken.
fn verify_scalar_branch_region(instruction: Instruction) -> Result<(), &'static str> {
    let source = |source| match source {
        ScalarSource::Register(register) => scalar_index(register).map(|_| ()),
        ScalarSource::Immediate(_) => Ok(()),
    };
    let pair = |source| match source {
        ScalarSource::Register(register) => graphics_scalar_pair_indices(register).map(|_| ()),
        ScalarSource::Immediate(_) => Err("graphics wide scalar comparison requires SGPR pairs"),
    };
    match instruction {
        Instruction::ScalarUnary { op, dst, src } if !op.writes_exec() => {
            scalar_index(dst)?;
            source(src)?;
        }
        Instruction::ScalarAlu {
            dst, src0, src1, ..
        } => {
            scalar_index(dst)?;
            source(src0)?;
            source(src1)?;
        }
        Instruction::ScalarCompare { op, src0, src1 } => {
            if op.width() == 64 {
                pair(src0)?;
                pair(src1)?;
            } else {
                source(src0)?;
                source(src1)?;
            }
        }
        Instruction::ScalarBitTest { op, src0, src1 } => {
            if op.width() == 64 {
                graphics_scalar_pair_indices(src0)?;
            } else {
                scalar_index(src0)?;
            }
            scalar_index(src1)?;
        }
        Instruction::ScalarImmediateCompare { src, .. } => {
            scalar_index(src)?;
        }
        Instruction::ScalarImmediate { dst, .. } => {
            scalar_index(dst)?;
        }
        Instruction::Branch { .. } | Instruction::BranchSccZero { .. } => {}
        _ => return Err("graphics branch crosses an unsupported non-scalar instruction"),
    }
    Ok(())
}

fn graphics_branch_targets(
    decoded: &[DecodedInstruction],
) -> Result<Vec<Option<usize>>, CompileError> {
    let export_start = decoded
        .iter()
        .position(|value| {
            matches!(
                value.instruction,
                Instruction::Export { .. } | Instruction::ExportNull
            )
        })
        .unwrap_or(decoded.len());
    let mut targets = vec![None; decoded.len()];
    for (index, instruction) in decoded.iter().enumerate() {
        let Some(target) = instruction.branch_target() else {
            continue;
        };
        let error = |reason| CompileError::Verify {
            offset: instruction.offset,
            reason,
        };
        if !matches!(
            instruction.instruction,
            Instruction::Branch { .. } | Instruction::BranchSccZero { .. }
        ) {
            return Err(error("graphics EXEC and VCC branches are unsupported"));
        }
        let target_index = decoded
            .binary_search_by_key(&target, |value| value.offset)
            .map_err(|_| error("graphics branch target is not an instruction boundary"))?;
        if index >= export_start || target_index > export_start {
            return Err(error("graphics branch must stay before the export suffix"));
        }
        if matches!(
            decoded[target_index].instruction,
            Instruction::Interpolate {
                phase: InterpolationPhase::Second,
                ..
            }
        ) {
            return Err(error(
                "graphics branch targets the second interpolation phase",
            ));
        }
        // Forward edges skip [index+1, target), while backward edges revisit
        // [target, index). The forward target can be the first export or a
        // normally supported vector operation. Back edges are scalar-only.
        let crossed = if target_index > index {
            &decoded[index + 1..target_index]
        } else {
            &decoded[target_index..index]
        };
        for value in crossed {
            verify_scalar_branch_region(value.instruction).map_err(|reason| {
                CompileError::Verify {
                    offset: value.offset,
                    reason,
                }
            })?;
        }
        targets[index] = Some(target_index);
    }
    Ok(targets)
}

fn graphics_texture_slot(base: u8) -> Option<u8> {
    [0, 12, 24, 36]
        .iter()
        .position(|&candidate| candidate == base)
        .map(|slot| slot as u8)
}

fn graphics_sampler_slot(base: u8) -> Option<u8> {
    [8, 20, 32, 44]
        .iter()
        .position(|&candidate| candidate == base)
        .map(|slot| slot as u8)
}

fn lift(
    stage: Stage,
    decoded: &[DecodedInstruction],
    length: usize,
) -> Result<StageIr, CompileError> {
    let mut ir = StageIr::default();
    let mut registers = [None; 256];
    let mut scalars: [Option<ScalarValue>; GRAPHICS_SGPRS] = [None; GRAPHICS_SGPRS];
    let mut pending_scalar_loads: [Option<ScalarValue>; GRAPHICS_SGPRS] = [None; GRAPHICS_SGPRS];
    let mut scc = None;
    if stage == Stage::Vertex {
        let (positions, remaining) = registers.split_at_mut(4);
        for (slots, input) in [
            (positions, Float4Input::Position),
            (&mut remaining[..4], Float4Input::Color),
        ] {
            for (component, register) in slots.iter_mut().enumerate() {
                *register = Some(ir.push(None, Op::VertexInput(input, component as u8)));
            }
        }
    }

    let branch_targets = graphics_branch_targets(decoded)?;
    let mut pc = 0;
    let mut fuel = 65_536usize;
    let mut exporting = false;
    let mut sampled_since_wait = false;
    while pc < decoded.len() {
        let index = pc;
        let DecodedInstruction {
            instruction,
            offset,
            ..
        } = decoded[index];
        let error = |reason| CompileError::Verify { offset, reason };
        fuel = fuel.checked_sub(1).ok_or_else(|| {
            error("graphics compile-time loop does not terminate within the lifting budget")
        })?;
        pc += 1;
        // Optional instance inputs are materialized at first read so a vertex
        // program that overwrites those VGPRs preserves its existing SSA IDs.
        macro_rules! read {
            ($register:expr) => {{
                let register: u8 = $register;
                let slot = usize::from(register);
                if registers[slot].is_none() && stage == Stage::Vertex {
                    let input = match register {
                        8..=11 => Some(Op::VertexInput(Float4Input::Instance, register - 8)),
                        12 => Some(Op::InstanceId),
                        _ => None,
                    };
                    if let Some(input) = input {
                        registers[slot] = Some(ir.push(None, input));
                    }
                }
                registers[slot].ok_or_else(|| error("source VGPR is uninitialized or reserved"))
            }};
        }
        // Evaluate read operands before borrowing the IR for its new operation.
        macro_rules! push {
            ($offset:expr, $operation:expr $(,)?) => {{
                let operation = $operation;
                ir.push($offset, operation)
            }};
        }
        let read_scalar = |source| read_graphics_scalar(&scalars, source).map_err(error);
        let read_scc =
            || scc.ok_or_else(|| error("graphics scalar operation reads uninitialized SCC"));
        let reject_pending_write = |slot: usize| {
            if pending_scalar_loads[slot].is_some() {
                Err(error(
                    "scalar write overwrites an incomplete SMEM constant-buffer load",
                ))
            } else {
                Ok(())
            }
        };
        match instruction {
            Instruction::Branch { .. } | Instruction::BranchSccZero { .. } if !exporting => {
                let taken = matches!(instruction, Instruction::Branch { .. }) || !read_scc()?;
                if taken {
                    pc = branch_targets[index].expect("verified graphics branch target");
                }
            }
            Instruction::ScalarUnary { op, dst, src } if !exporting && !op.writes_exec() => {
                let dst = scalar_index(dst).map_err(error)?;
                reject_pending_write(dst)?;
                // The guard excludes every operation with implicit EXEC semantics.
                let (value, _, flag) = op.evaluate(read_scalar(src)?, u32::MAX);
                scalars[dst] = Some(ScalarValue::Constant(value));
                if let Some(flag) = flag {
                    scc = Some(flag);
                }
            }
            Instruction::ScalarAlu {
                op,
                dst,
                src0,
                src1,
            } if !exporting => {
                let dst = scalar_index(dst).map_err(error)?;
                reject_pending_write(dst)?;
                let (first, second) = (read_scalar(src0)?, read_scalar(src1)?);
                let scc_in = if op.reads_scc() { read_scc()? } else { false };
                let (value, flag) = op.evaluate(first, second, scc_in);
                scalars[dst] = Some(ScalarValue::Constant(value));
                if let Some(flag) = flag {
                    scc = Some(flag);
                }
            }
            Instruction::ScalarCompare { op, src0, src1 } if !exporting => {
                let result = if op.width() == 64 {
                    let (ScalarSource::Register(first), ScalarSource::Register(second)) =
                        (src0, src1)
                    else {
                        return Err(error("graphics wide scalar comparison requires SGPR pairs"));
                    };
                    let left = read_graphics_scalar_pair(&scalars, first).map_err(error)?;
                    let right = read_graphics_scalar_pair(&scalars, second).map_err(error)?;
                    op.test_bits(left, right)
                } else {
                    op.test(read_scalar(src0)?, read_scalar(src1)?)
                };
                scc = Some(result);
            }
            Instruction::ScalarBitTest { op, src0, src1 } if !exporting => {
                let value = if op.width() == 64 {
                    read_graphics_scalar_pair(&scalars, src0).map_err(error)?
                } else {
                    u64::from(read_scalar(ScalarSource::Register(src0))?)
                };
                let index = read_scalar(ScalarSource::Register(src1))?;
                scc = Some(op.test_bits(value, index));
            }
            Instruction::ScalarImmediateCompare { op, src, simm16 } if !exporting => {
                scc = Some(op.test(read_scalar(ScalarSource::Register(src))?, simm16));
            }
            Instruction::ScalarImmediate { op, dst, simm16 } if !exporting => {
                let slot = scalar_index(dst).map_err(error)?;
                reject_pending_write(slot)?;
                let scc_in = if op.reads_scc() { read_scc()? } else { false };
                let old = if op.reads_dst() {
                    read_scalar(ScalarSource::Register(dst))?
                } else {
                    0
                };
                let (value, flag) = op.evaluate(old, simm16, scc_in);
                if let Some(value) = value {
                    scalars[slot] = Some(ScalarValue::Constant(value));
                }
                if let Some(flag) = flag {
                    scc = Some(flag);
                }
            }
            Instruction::VectorUnaryVop3 { op, dst, src }
                if !exporting && graphics_unary(op.base()) =>
            {
                if stage == Stage::Pixel && dst < 2 {
                    return Err(error("pixel VGPRs 0 and 1 are reserved for interpolation"));
                }
                registers[usize::from(dst)] = Some(push!(
                    Some(offset),
                    Op::Unary(op.base().lowering(), read!(src)?)
                ));
            }
            Instruction::VectorAluVop3 {
                op,
                dst,
                src0,
                src1,
            } if !exporting
                && matches!(op.base().lowering(), VectorLowering::Binary(operation) if !operation.is_float()
                    && !operation.is_f16()
                    && !operation.is_pkrtz()
                    && !operation.is_pack_f16()) =>
            {
                if stage == Stage::Pixel && dst < 2 {
                    return Err(error("pixel VGPRs 0 and 1 are reserved for interpolation"));
                }
                let op = op.base();
                let VectorLowering::Binary(operation) = op.lowering() else {
                    unreachable!("the guard selected an integer binary lowering");
                };
                let (left, right) = if op.swaps_sources() {
                    (read!(src1)?, read!(src0)?)
                } else {
                    (read!(src0)?, read!(src1)?)
                };
                registers[usize::from(dst)] = Some(push!(
                    Some(offset),
                    Op::IntegerBinary(operation, left, right)
                ));
            }
            Instruction::VectorBinaryVop3 {
                op,
                dst,
                src0,
                src1,
            } if !exporting => {
                if stage == Stage::Pixel && dst < 2 {
                    return Err(error("pixel VGPRs 0 and 1 are reserved for interpolation"));
                }
                let VectorLowering::Binary(operation) = op.lowering() else {
                    return Err(error("VOP3 with a lane condition is unsupported"));
                };
                registers[usize::from(dst)] = Some(push!(
                    Some(offset),
                    Op::IntegerBinary(operation, read!(src0)?, read!(src1)?),
                ));
            }
            Instruction::VectorIntegerTernaryVop3 {
                op,
                dst,
                src0,
                src1,
                src2,
            } if !exporting => {
                if stage == Stage::Pixel && dst < 2 {
                    return Err(error("pixel VGPRs 0 and 1 are reserved for interpolation"));
                }
                let (first, second, third) = (read!(src0)?, read!(src1)?, read!(src2)?);
                registers[usize::from(dst)] = Some(push!(
                    Some(offset),
                    Op::IntegerTernary(op.lowering(), first, second, third),
                ));
            }
            Instruction::VectorUnary {
                op,
                dst,
                src: VectorSource::Register(src),
            } if !exporting && graphics_unary(op) => {
                if stage == Stage::Pixel && dst < 2 {
                    return Err(error("pixel VGPRs 0 and 1 are reserved for interpolation"));
                }
                registers[usize::from(dst)] =
                    Some(push!(Some(offset), Op::Unary(op.lowering(), read!(src)?)));
            }
            Instruction::VectorPackF16Vop3 {
                op: _,
                dst,
                src0: VectorSource::Register(src0),
                src1: VectorSource::Register(src1),
            } if !exporting => {
                if stage == Stage::Pixel && dst < 2 {
                    return Err(error("pixel VGPRs 0 and 1 are reserved for interpolation"));
                }
                let value = push!(
                    Some(offset),
                    Op::Binary(
                        Binary::Vector(VectorBinary::PackB32F16),
                        read!(src0)?,
                        read!(src1)?,
                    ),
                );
                registers[usize::from(dst)] = Some(value);
            }
            Instruction::VectorLdexpF16Vop3 {
                op: _,
                dst,
                src0: VectorSource::Register(src0),
                src1: VectorSource::Register(src1),
            } if !exporting => {
                if stage == Stage::Pixel && dst < 2 {
                    return Err(error("pixel VGPRs 0 and 1 are reserved for interpolation"));
                }
                let value = push!(
                    Some(offset),
                    Op::Binary(
                        Binary::Vector(VectorBinary::LdexpF16),
                        read!(src0)?,
                        read!(src1)?,
                    ),
                );
                registers[usize::from(dst)] = Some(value);
            }
            Instruction::VectorF16TernaryVop3 {
                op,
                dst,
                src0: VectorSource::Register(src0),
                src1: VectorSource::Register(src1),
                src2: VectorSource::Register(src2),
            } if !exporting
                && matches!(
                    op,
                    VectorF16TernaryVop3Op::FmaF16
                        | VectorF16TernaryVop3Op::Min3F16
                        | VectorF16TernaryVop3Op::Max3F16
                        | VectorF16TernaryVop3Op::Med3F16
                ) =>
            {
                if stage == Stage::Pixel && dst < 2 {
                    return Err(error("pixel VGPRs 0 and 1 are reserved for interpolation"));
                }
                let node = match op {
                    VectorF16TernaryVop3Op::Min3F16 => Op::F16Min3,
                    VectorF16TernaryVop3Op::Max3F16 => Op::F16Max3,
                    VectorF16TernaryVop3Op::Med3F16 => Op::F16Med3,
                    _ => Op::F16Fma,
                };
                let value = push!(Some(offset), node(read!(src0)?, read!(src1)?, read!(src2)?));
                registers[usize::from(dst)] = Some(value);
            }
            Instruction::VectorF16AluVop3 {
                op,
                dst,
                src0: VectorSource::Register(src0),
                src1: VectorSource::Register(src1),
            } if !exporting => {
                if stage == Stage::Pixel && dst < 2 {
                    return Err(error("pixel VGPRs 0 and 1 are reserved for interpolation"));
                }
                let first = read!(src0)?;
                let second = read!(src1)?;
                let value = if op == VectorF16Vop3Op::FmacF16 {
                    let accumulator = read!(dst)?;
                    push!(Some(offset), Op::F16Fma(first, second, accumulator))
                } else {
                    let VectorLowering::Binary(binary) = op.base().lowering() else {
                        return Err(error(
                            "VOP3 binary16 form with a lane condition is unsupported",
                        ));
                    };
                    push!(
                        Some(offset),
                        Op::Binary(Binary::Vector(binary), first, second),
                    )
                };
                registers[usize::from(dst)] = Some(value);
            }
            Instruction::VectorPackedFloatVop3 {
                op:
                    op @ (VectorPackedOp::AddF16
                    | VectorPackedOp::MulF16
                    | VectorPackedOp::MinF16
                    | VectorPackedOp::MaxF16),
                dst,
                src0,
                src1,
                low_neg,
                high_neg,
                select,
            } if !exporting => {
                if stage == Stage::Pixel && dst < 2 {
                    return Err(error("pixel VGPRs 0 and 1 are reserved for interpolation"));
                }
                let value = push!(
                    Some(offset),
                    Op::PackedF16 {
                        op,
                        first: read!(src0)?,
                        second: read!(src1)?,
                        third: None,
                        low_neg,
                        high_neg,
                        select,
                    },
                );
                registers[usize::from(dst)] = Some(value);
            }
            Instruction::VectorPackedFloatTernaryVop3 {
                op: VectorPackedOp::FmaF16,
                dst,
                src0,
                src1,
                src2,
                low_neg,
                high_neg,
                select,
            } if !exporting => {
                if stage == Stage::Pixel && dst < 2 {
                    return Err(error("pixel VGPRs 0 and 1 are reserved for interpolation"));
                }
                let value = push!(
                    Some(offset),
                    Op::PackedF16 {
                        op: VectorPackedOp::FmaF16,
                        first: read!(src0)?,
                        second: read!(src1)?,
                        third: Some(read!(src2)?),
                        low_neg,
                        high_neg,
                        select,
                    },
                );
                registers[usize::from(dst)] = Some(value);
            }
            Instruction::VectorPackedVop3 {
                op,
                dst,
                src0,
                src1,
                select,
            } if !exporting => {
                if stage == Stage::Pixel && dst < 2 {
                    return Err(error("pixel VGPRs 0 and 1 are reserved for interpolation"));
                }
                let value = push!(
                    Some(offset),
                    Op::PackedInteger {
                        op,
                        first: read!(src0)?,
                        second: read!(src1)?,
                        third: None,
                        select,
                    },
                );
                registers[usize::from(dst)] = Some(value);
            }
            Instruction::VectorPackedMadVop3 {
                op,
                dst,
                src0,
                src1,
                src2,
                select,
            } if !exporting => {
                if stage == Stage::Pixel && dst < 2 {
                    return Err(error("pixel VGPRs 0 and 1 are reserved for interpolation"));
                }
                let value = push!(
                    Some(offset),
                    Op::PackedInteger {
                        op,
                        first: read!(src0)?,
                        second: read!(src1)?,
                        third: Some(read!(src2)?),
                        select,
                    },
                );
                registers[usize::from(dst)] = Some(value);
            }
            Instruction::VectorPackedDotVop3 {
                op,
                dst,
                src0,
                src1,
                src2,
            } if !exporting => {
                if stage == Stage::Pixel && dst < 2 {
                    return Err(error("pixel VGPRs 0 and 1 are reserved for interpolation"));
                }
                let value = push!(
                    Some(offset),
                    Op::PackedDot(op, read!(src0)?, read!(src1)?, read!(src2)?),
                );
                registers[usize::from(dst)] = Some(value);
            }
            Instruction::MoveB32 { dst, src } if !exporting => {
                if stage == Stage::Pixel && dst < 2 {
                    return Err(error("pixel VGPRs 0 and 1 are reserved for interpolation"));
                }
                let value = match src {
                    VectorSource::Register(register) => read!(register)?,
                    VectorSource::Immediate(bits) if f32::from_bits(bits).is_finite() => {
                        push!(Some(offset), Op::Constant(bits))
                    }
                    VectorSource::Immediate(_) => {
                        return Err(error("graphics move requires finite FP32 bits"));
                    }
                    VectorSource::Scalar(register) => {
                        if let Some(value) =
                            read_graphics_scalar_runtime(&scalars, register).map_err(error)?
                        {
                            value
                        } else {
                            let bits = read_scalar(ScalarSource::Register(register))?;
                            push!(Some(offset), Op::Constant(bits))
                        }
                    }
                    VectorSource::Dpp(_) => {
                        return Err(error("DPP-modified source is unsupported in MSL"));
                    }
                };
                registers[usize::from(dst)] = Some(value);
            }
            Instruction::VectorAlu {
                op,
                dst,
                src0,
                src1,
            } if !exporting
                && matches!(src0, VectorSource::Register(_) | VectorSource::Scalar(_))
                && matches!(op.lowering(), VectorLowering::Binary(operation) if operation.is_float()) =>
            {
                let VectorLowering::Binary(operation) = op.lowering() else {
                    unreachable!("the guard selected a binary lowering");
                };
                if stage == Stage::Pixel {
                    if dst < 2 {
                        return Err(error("pixel VGPRs 0 and 1 are reserved for interpolation"));
                    }
                    if operation != VectorBinary::MulF32 {
                        return Err(error(
                            "graphics binary32 arithmetic other than multiplication is supported in the vertex stage only",
                        ));
                    }
                }
                let first = match src0 {
                    VectorSource::Register(register) => read!(register)?,
                    VectorSource::Scalar(register) => {
                        if let Some(value) =
                            read_graphics_scalar_runtime(&scalars, register).map_err(error)?
                        {
                            value
                        } else {
                            let bits = read_scalar(ScalarSource::Register(register))?;
                            push!(Some(offset), Op::Constant(bits))
                        }
                    }
                    _ => unreachable!("the guard selected a VGPR or known SGPR source"),
                };
                let (left, right) = if op.swaps_sources() {
                    (read!(src1)?, first)
                } else {
                    (first, read!(src1)?)
                };
                let value = push!(
                    Some(offset),
                    Op::Binary(Binary::Vector(operation), left, right),
                );
                registers[usize::from(dst)] = Some(value);
            }
            Instruction::VectorAlu {
                op,
                dst,
                src0: VectorSource::Register(src0),
                src1,
            } if !exporting
                && matches!(op.lowering(), VectorLowering::Binary(operation) if operation.is_f16()) =>
            {
                if stage == Stage::Pixel && dst < 2 {
                    return Err(error("pixel VGPRs 0 and 1 are reserved for interpolation"));
                }
                let VectorLowering::Binary(operation) = op.lowering() else {
                    unreachable!("the guard selected a binary lowering");
                };
                let (left, right) = if op.swaps_sources() {
                    (read!(src1)?, read!(src0)?)
                } else {
                    (read!(src0)?, read!(src1)?)
                };
                let value = if operation.is_accumulator() {
                    let accumulator = read!(dst)?;
                    push!(Some(offset), Op::F16Fma(left, right, accumulator))
                } else {
                    push!(
                        Some(offset),
                        Op::Binary(Binary::Vector(operation), left, right),
                    )
                };
                registers[usize::from(dst)] = Some(value);
            }
            Instruction::VectorAlu {
                op,
                dst,
                src0,
                src1,
            } if !exporting
                && matches!(src0, VectorSource::Register(_) | VectorSource::Scalar(_))
                && matches!(op.lowering(), VectorLowering::Binary(operation) if !operation.is_float()
                    && !operation.is_f16()
                    && !operation.is_pkrtz()
                    && !operation.is_pack_f16()) =>
            {
                if stage == Stage::Pixel && dst < 2 {
                    return Err(error("pixel VGPRs 0 and 1 are reserved for interpolation"));
                }
                let VectorLowering::Binary(operation) = op.lowering() else {
                    unreachable!("the guard selected a binary lowering");
                };
                let first = match src0 {
                    VectorSource::Register(register) => read!(register)?,
                    VectorSource::Scalar(register) => {
                        if let Some(value) =
                            read_graphics_scalar_runtime(&scalars, register).map_err(error)?
                        {
                            value
                        } else {
                            let bits = read_scalar(ScalarSource::Register(register))?;
                            push!(Some(offset), Op::Constant(bits))
                        }
                    }
                    _ => unreachable!("the guard selected a VGPR or known SGPR source"),
                };
                let second = read!(src1)?;
                let (left, right) = if op.swaps_sources() {
                    (second, first)
                } else {
                    (first, second)
                };
                let value = push!(Some(offset), Op::IntegerBinary(operation, left, right));
                registers[usize::from(dst)] = Some(value);
            }
            Instruction::ScalarBufferLoad {
                dst,
                resource,
                offset: immediate,
                soffset,
                dwords,
            }
            | Instruction::ScalarMemoryLoad {
                dst,
                resource,
                offset: immediate,
                soffset,
                dwords,
            } if !exporting => {
                let slot = cbv_descriptor_slot(resource).ok_or_else(|| {
                    error("SMEM resource descriptor is outside the graphics CBV ABI s[28:43]")
                })?;
                if overlaps_cbv_descriptors(dst, dwords) {
                    return Err(error(
                        "SMEM constant-buffer load overwrites a graphics CBV descriptor",
                    ));
                }
                let extra = match soffset {
                    Some(register) => read_scalar(ScalarSource::Register(register))?,
                    None => 0,
                };
                let byte_offset = u64::from(immediate)
                    .checked_add(u64::from(extra))
                    .ok_or_else(|| error("SMEM constant-buffer offset overflows"))?;
                if byte_offset > u32::MAX as u64 || !byte_offset.is_multiple_of(4) {
                    return Err(error(
                        "SMEM constant-buffer offset is not a nonnegative aligned dword offset",
                    ));
                }
                let byte_end = byte_offset
                    .checked_add(u64::from(dwords) * 4)
                    .ok_or_else(|| error("SMEM constant-buffer range overflows"))?;
                if byte_end > 4096 {
                    return Err(error(
                        "SMEM constant-buffer range exceeds the bounded 4096-byte ABI",
                    ));
                }
                let required = usize::try_from(byte_end)
                    .map_err(|_| error("SMEM constant-buffer range exceeds host usize"))?;
                let slot_index = usize::from(slot);
                ir.constant_buffers[slot_index] =
                    Some(ir.constant_buffers[slot_index].map_or(required, |old| old.max(required)));
                for component in 0..dwords {
                    if pending_scalar_loads[usize::from(dst + component)].is_some() {
                        return Err(error(
                            "SMEM constant-buffer load overwrites an incomplete scalar load",
                        ));
                    }
                    let value = push!(
                        Some(offset),
                        Op::ConstantBufferLoad {
                            slot,
                            byte_offset: byte_offset as u32 + u32::from(component) * 4,
                        },
                    );
                    pending_scalar_loads[usize::from(dst + component)] =
                        Some(ScalarValue::Runtime(value));
                }
            }
            Instruction::WaitScalarLoad if !exporting => {
                for slot in 0..GRAPHICS_SGPRS {
                    if let Some(value) = pending_scalar_loads[slot].take() {
                        scalars[slot] = Some(value);
                    }
                }
            }
            Instruction::WaitLoad if !exporting && sampled_since_wait => {
                // MSL samples synchronously. Accept the explicit RDNA vector
                // memory wait after a sample without adding an IR operation.
                sampled_since_wait = false;
            }
            Instruction::Interpolate {
                phase: InterpolationPhase::First,
                dst,
                coordinate: 0,
                attribute: attribute @ 0..=7,
                component,
            } if stage == Stage::Pixel && dst >= 2 && !exporting => {
                // Accept only an adjacent, matching pair. The intermediate
                // interpolation result is never observable independently.
                let expected = Instruction::Interpolate {
                    phase: InterpolationPhase::Second,
                    dst,
                    coordinate: 1,
                    attribute,
                    component,
                };
                let second = decoded
                    .get(pc)
                    .ok_or_else(|| error("missing matching second interpolation phase"))?;
                pc += 1;
                if second.instruction != expected {
                    return Err(CompileError::Verify {
                        offset: second.offset,
                        reason: "expected matching second interpolation phase",
                    });
                }
                registers[usize::from(dst)] =
                    Some(push!(Some(offset), Op::Interpolate(attribute, component)));
            }
            Instruction::ImageSampleLz {
                dst,
                coord,
                resource,
                sampler,
                dmask,
            }
            | Instruction::ImageSampleL {
                dst,
                coord,
                resource,
                sampler,
                dmask,
            }
            | Instruction::ImageSampleD {
                dst,
                coord,
                resource,
                sampler,
                dmask,
            }
            | Instruction::ImageGather4 {
                dst,
                coord,
                resource,
                sampler,
                dmask,
            } if !exporting
                && (stage == Stage::Vertex
                    && matches!(
                        instruction,
                        Instruction::ImageSampleLz { .. } | Instruction::ImageSampleL { .. }
                    )
                    || stage == Stage::Pixel && dst >= 2) =>
            {
                let texture_index = graphics_texture_slot(resource).ok_or_else(|| {
                    error("sampling outside synthetic four-slot resource or sampler binding ABI")
                })?;
                let sampler_index = graphics_sampler_slot(sampler).ok_or_else(|| {
                    error("sampling outside synthetic four-slot resource or sampler binding ABI")
                })?;
                if texture_index != sampler_index {
                    return Err(error(
                        "image sampling requires matching texture and sampler slots",
                    ));
                }
                let gather = matches!(instruction, Instruction::ImageGather4 { .. });
                if !(1..=15).contains(&dmask) || (gather && !dmask.is_power_of_two()) {
                    return Err(error("image sample requires a valid RGBA mask"));
                }
                let address_count = match instruction {
                    Instruction::ImageSampleD { .. } => 6,
                    Instruction::ImageSampleL { .. } => 3,
                    _ => 2,
                };
                coord.checked_add(address_count - 1).ok_or_else(|| {
                    error(match address_count {
                        2 => "image sample coordinate pair exceeds v255",
                        3 => "image sample coordinate triple exceeds v255",
                        _ => "image sample coordinate tuple exceeds v255",
                    })
                })?;
                let result_count = if gather { 4 } else { dmask.count_ones() as u8 };
                let dst_end = dst
                    .checked_add(result_count - 1)
                    .ok_or_else(|| error("image sample result span exceeds v255"))?;
                let (u, v, kind) = match instruction {
                    Instruction::ImageSampleD { .. } => (
                        read!(coord + 4)?,
                        read!(coord + 5)?,
                        SampleKind::Derivatives([
                            read!(coord)?,
                            read!(coord + 1)?,
                            read!(coord + 2)?,
                            read!(coord + 3)?,
                        ]),
                    ),
                    Instruction::ImageSampleL { .. } => (
                        read!(coord)?,
                        read!(coord + 1)?,
                        SampleKind::Lod(Some(read!(coord + 2)?)),
                    ),
                    Instruction::ImageGather4 { .. } => (
                        read!(coord)?,
                        read!(coord + 1)?,
                        SampleKind::Gather(dmask.trailing_zeros() as u8),
                    ),
                    _ => (read!(coord)?, read!(coord + 1)?, SampleKind::Lod(None)),
                };
                sampled_since_wait = true;
                let sample = push!(
                    Some(offset),
                    Op::Sample2d {
                        kind,
                        u,
                        v,
                        texture_index,
                        sampler_index
                    }
                );
                let channels = (0..4).filter(|c| gather || dmask & (1 << c) != 0);
                for (register, component) in registers[usize::from(dst)..=usize::from(dst_end)]
                    .iter_mut()
                    .zip(channels)
                {
                    *register = Some(push!(Some(offset), Op::SampleChannel { sample, component }));
                }
            }
            Instruction::ImageSampleGraphics {
                dst,
                coord,
                resource,
                sampler,
                dmask,
                dimension,
                mode,
            } if !exporting
                && (stage == Stage::Pixel && dst >= 2
                    || stage == Stage::Vertex
                        && matches!(mode, GraphicsSampleMode::Lz | GraphicsSampleMode::L)) =>
            {
                let texture_index = graphics_texture_slot(resource)
                    .ok_or_else(|| error("sampling outside synthetic texture binding ABI"))?;
                let sampler_index = graphics_sampler_slot(sampler)
                    .ok_or_else(|| error("sampling outside synthetic sampler binding ABI"))?;
                if texture_index != sampler_index {
                    return Err(error(
                        "image sampling requires matching texture and sampler slots",
                    ));
                }
                let gather = mode == GraphicsSampleMode::Gather;
                let count = dimension.coordinate_count()
                    + u8::from(mode.comparison())
                    + u8::from(mode.explicit_lod());
                if coord.checked_add(count - 1).is_none()
                    || !(1..=15).contains(&dmask)
                    || (gather && !dmask.is_power_of_two())
                    || mode.comparison() && dmask != 1
                {
                    return Err(error("invalid image sample tuple or mask"));
                }
                let result_count = if gather { 4 } else { dmask.count_ones() as u8 };
                let dst_end = dst
                    .checked_add(result_count - 1)
                    .ok_or_else(|| error("image sample result span exceeds v255"))?;
                let comparison = if mode.comparison() {
                    Some(read!(coord)?)
                } else {
                    None
                };
                let base = coord + u8::from(mode.comparison());
                let u = read!(base)?;
                let v = read!(base + 1)?;
                let w = if dimension == ImageDimension::D2 {
                    u
                } else {
                    read!(base + 2)?
                };
                let lod = if mode.explicit_lod() {
                    Some(read!(base + dimension.coordinate_count())?)
                } else {
                    None
                };
                let sample = push!(
                    Some(offset),
                    Op::SampleGraphics {
                        mode,
                        dimension,
                        coordinates: [u, v, w],
                        comparison,
                        lod,
                        component: dmask.trailing_zeros() as u8,
                        texture_index,
                        sampler_index
                    }
                );
                sampled_since_wait = true;
                let channels = (0..4).filter(|c| gather || dmask & (1 << c) != 0);
                for (register, component) in registers[usize::from(dst)..=usize::from(dst_end)]
                    .iter_mut()
                    .zip(channels)
                {
                    *register = Some(push!(Some(offset), Op::SampleChannel { sample, component }));
                }
            }
            Instruction::ImageGetResInfoGraphics {
                dst,
                coord,
                resource,
                dmask,
                dimension,
            } if stage == Stage::Pixel && dst >= 2 && !exporting => {
                let texture_index = graphics_texture_slot(resource).ok_or_else(|| {
                    error("resource information outside synthetic resource binding ABI")
                })?;
                if dmask != 0xf {
                    return Err(error("resource-information queries require dmask:0xf"));
                }
                let dst_end = dst
                    .checked_add(3)
                    .ok_or_else(|| error("resource-information result span exceeds v255"))?;
                let mip = read!(coord)?;
                sampled_since_wait = true;
                for (component, register) in registers[usize::from(dst)..=usize::from(dst_end)]
                    .iter_mut()
                    .enumerate()
                {
                    *register = Some(push!(
                        Some(offset),
                        Op::ResourceInfoGraphics {
                            mip,
                            dimension,
                            texture_index,
                            component: component as u8
                        }
                    ));
                }
            }
            Instruction::GraphicsCompareX {
                relation,
                src0,
                src1,
            } if stage == Stage::Pixel && !exporting => {
                let left = read!(src0)?;
                let right = read!(src1)?;
                push!(Some(offset), Op::DiscardUnless(relation, left, right));
            }
            Instruction::ExportNull if stage == Stage::Pixel && ir.null_export.is_none() => {
                ir.null_export = Some(offset);
                exporting = true;
            }
            Instruction::ImageGetResInfo {
                dst,
                coord,
                resource,
                dmask,
            } if stage == Stage::Pixel && dst >= 2 && !exporting => {
                let texture_index = graphics_texture_slot(resource).ok_or_else(|| {
                    error("resource information outside synthetic resource binding ABI")
                })?;
                if dmask != 0xf {
                    return Err(error("resource-information queries require dmask:0xf"));
                }
                let dst_end = dst
                    .checked_add(3)
                    .ok_or_else(|| error("resource-information result span exceeds v255"))?;
                let mip = read!(coord)?;
                sampled_since_wait = true;
                for (component, register) in registers[usize::from(dst)..=usize::from(dst_end)]
                    .iter_mut()
                    .enumerate()
                {
                    *register = Some(push!(
                        Some(offset),
                        Op::ResourceInfo {
                            mip,
                            texture_index,
                            component: component as u8
                        }
                    ));
                }
            }
            Instruction::Export {
                target,
                sources: [a, b, c, d],
            } => {
                if ir.null_export.is_some() {
                    return Err(error("export follows null DONE export"));
                }
                let values = [read!(a)?, read!(b)?, read!(c)?, read!(d)?];
                let slot = match (stage, target) {
                    (Stage::Vertex, ExportTarget::Position0) => &mut ir.position,
                    (Stage::Vertex, ExportTarget::Parameter(index)) => {
                        &mut ir.parameters[usize::from(index)]
                    }
                    (Stage::Pixel, ExportTarget::RenderTarget { index, .. }) => {
                        &mut ir.colors[usize::from(index)]
                    }
                    (Stage::Pixel, ExportTarget::Depth { .. }) => &mut ir.depth,
                    _ => return Err(error("export target is invalid for this stage")),
                };
                if slot.is_some() {
                    return Err(error("export target is written more than once"));
                }
                *slot = Some(Export {
                    offset,
                    values,
                    done: matches!(
                        target,
                        ExportTarget::Position0
                            | ExportTarget::RenderTarget { done: true, .. }
                            | ExportTarget::Depth { done: true }
                    ),
                });
                exporting = true;
            }
            Instruction::EndProgram => {
                if pending_scalar_loads.iter().any(Option::is_some) {
                    return Err(error(
                        "SMEM constant-buffer load is not completed by s_waitcnt lgkmcnt(0)",
                    ));
                }
                if let Some(next) = decoded.get(pc) {
                    return Err(CompileError::Verify {
                        offset: next.offset,
                        reason: "instruction follows program termination",
                    });
                }
                return Ok(ir);
            }
            _ => {
                return Err(error(
                    "instruction is unsupported at this point in the graphics stage",
                ));
            }
        }
    }
    Err(CompileError::Verify {
        offset: length,
        reason: "missing program termination",
    })
}

fn emit_values(stage: &StageIr, ir: &mut String, msl: &mut String) {
    let live = stage.live_values();
    if stage
        .values
        .iter()
        .any(|(_, op)| matches!(op, Op::Binary(..)))
    {
        msl.push_str("    #pragma clang fp contract(off)\n    #pragma clang fp reassociate(off)\n");
    }

    for (index, &(offset, op)) in stage.values.iter().enumerate() {
        let value = Value(index);
        let mut sampling_guard = None;
        let (operation, expression) = match op {
            Op::VertexInput(input, component) => {
                let buffer = match input {
                    Float4Input::Position => "positions",
                    Float4Input::Color => "colors",
                    Float4Input::Instance => "instances",
                };
                let index = match input {
                    Float4Input::Instance => "instance_id",
                    _ => "vertex_id",
                };
                (
                    format!("load.vertex.f32 {buffer}[{component}]"),
                    format!("{buffer}[{index}][{component}]"),
                )
            }
            Op::InstanceId => (
                "load.instance_id.u32".to_string(),
                "as_type<float>(instance_id)".to_string(),
            ),
            Op::Constant(bits) => (
                format!("const.f32 0x{bits:08x}"),
                format!("as_type<float>(0x{bits:08x}u)"),
            ),
            Op::ConstantBufferLoad { slot, byte_offset } => (
                format!("load.cbv{slot}.u32 byte 0x{byte_offset:x}"),
                format!("as_type<float>(xenora_cbv{slot}[{}])", byte_offset / 4),
            ),
            Op::Unary(operator, source) => (
                format!("unary.{operator:?} {source}"),
                format!(
                    "as_type<float>({})",
                    unary_expression(operator, &format!("as_type<uint>({source})"))
                ),
            ),
            Op::F16Min3(first, second, third) => (
                format!("min3.f16 {first}, {second}, {third}"),
                format!(
                    "as_type<float>(xenora_f16_min(xenora_f16_min(as_type<uint>({first}), as_type<uint>({second})), as_type<uint>({third})))"
                ),
            ),
            Op::F16Med3(first, second, third) => (
                format!("med3.f16 {first}, {second}, {third}"),
                format!(
                    "as_type<float>(xenora_f16_med3(as_type<uint>({first}), as_type<uint>({second}), as_type<uint>({third})))"
                ),
            ),
            Op::F16Max3(first, second, third) => (
                format!("max3.f16 {first}, {second}, {third}"),
                format!(
                    "as_type<float>(xenora_f16_max(xenora_f16_max(as_type<uint>({first}), as_type<uint>({second})), as_type<uint>({third})))"
                ),
            ),
            Op::F16Fma(first, second, third) => (
                format!("fmac.f16 {first}, {second}, {third}"),
                format!(
                    "as_type<float>(xenora_f16_fma(as_type<uint>({first}), as_type<uint>({second}), as_type<uint>({third})))"
                ),
            ),
            Op::IntegerBinary(operator, left, right) => (
                format!("binary.{operator:?} {left}, {right}"),
                format!(
                    "as_type<float>({})",
                    vector_expression(
                        operator,
                        &format!("as_type<uint>({left})"),
                        &format!("as_type<uint>({right})")
                    )
                ),
            ),
            Op::IntegerTernary(operator, first, second, third) => (
                format!("ternary.{operator:?} {first}, {second}, {third}"),
                format!(
                    "as_type<float>({})",
                    ternary_expression(
                        operator,
                        &format!("as_type<uint>({first})"),
                        &format!("as_type<uint>({second})"),
                        &format!("as_type<uint>({third})"),
                    )
                ),
            ),
            Op::PackedInteger {
                op,
                first,
                second,
                third,
                select,
            } => {
                let bits = |value: Value| format!("as_type<uint>({value})");
                let expression = match third {
                    Some(third) => super::packed_mad_expression(
                        op.lowering(),
                        &bits(first),
                        &bits(second),
                        &bits(third),
                        select,
                    ),
                    None => {
                        super::packed_expression(op.lowering(), &bits(first), &bits(second), select)
                    }
                };
                let operation = match third {
                    Some(third) => format!("packed.{op:?} {first}, {second}, {third}"),
                    None => format!("packed.{op:?} {first}, {second}"),
                };
                (operation, format!("as_type<float>({expression})"))
            }
            Op::PackedDot(op, first, second, third) => (
                format!("dot.{op:?} {first}, {second}, {third}"),
                format!(
                    "as_type<float>(xenora_{}(as_type<uint>({first}), as_type<uint>({second}), as_type<uint>({third})))",
                    super::dot_helper_name(op.lowering())
                ),
            ),
            Op::PackedF16 {
                op,
                first,
                second,
                third,
                low_neg,
                high_neg,
                select,
            } => {
                let name = match op {
                    VectorPackedOp::AddF16 => "add",
                    VectorPackedOp::MulF16 => "mul",
                    VectorPackedOp::MinF16 => "min",
                    VectorPackedOp::MaxF16 => "max",
                    VectorPackedOp::FmaF16 => "fma",
                    _ => unreachable!("graphics lift accepts only the binary16 packed forms"),
                };
                let mnemonic = format!("packed.{name}.f16");
                let expression = match third {
                    Some(third) => format!(
                        "as_type<float>(xenora_pk_f16_fma(as_type<uint>({first}), as_type<uint>({second}), as_type<uint>({third}), {}u, {}u, {}u, {}u, {}u))",
                        low_neg,
                        high_neg,
                        select.low,
                        select.high,
                        if select.clamp { 1 } else { 0 }
                    ),
                    None => format!(
                        "as_type<float>(xenora_pk_f16_{name}(as_type<uint>({first}), as_type<uint>({second}), {}u, {}u, {}u, {}u, {}u))",
                        low_neg,
                        high_neg,
                        select.low,
                        select.high,
                        if select.clamp { 1 } else { 0 }
                    ),
                };
                let operation = match third {
                    Some(third) => format!("{mnemonic} {first}, {second}, {third}"),
                    None => format!("{mnemonic} {first}, {second}"),
                };
                (operation, expression)
            }
            Op::Binary(operator, left, right) => {
                let (mnemonic, symbol) = operator.operator();
                if let Binary::Vector(operation) = operator
                    && (operation.is_f16() || operation.is_pack_f16())
                {
                    (
                        format!("{mnemonic} {left}, {right}"),
                        format!(
                            "as_type<float>({})",
                            vector_expression(
                                operation,
                                &format!("as_type<uint>({left})"),
                                &format!("as_type<uint>({right})")
                            )
                        ),
                    )
                } else {
                    (
                        format!("{mnemonic} {left}, {right}"),
                        format!("{left} {symbol} {right}"),
                    )
                }
            }
            Op::Interpolate(attribute, component) => (
                format!("interpolate.center_perspective.f32 attr{attribute}[{component}]"),
                format!("input.parameter{attribute}[{component}]"),
            ),
            Op::Sample2d {
                u,
                v,
                kind,
                texture_index,
                sampler_index,
            } => {
                let operands = format!("tex{texture_index}, samp{sampler_index}, ({u}, {v})");
                let tex = format!("tex{texture_index}");
                let samp = format!("samp{sampler_index}");
                let bias = format!("xenora_lod_bias[{sampler_index}]");
                let mut checks = vec![
                    format!("xenora_graphics_finite({u})"),
                    format!("xenora_graphics_finite({v})"),
                ];
                let (description, level) = match kind {
                    SampleKind::Lod(Some(value)) => {
                        checks.push(format!("xenora_graphics_finite({value})"));
                        (
                            format!("sample_l.2d.f32 {operands}, {value}"),
                            value.to_string(),
                        )
                    }
                    SampleKind::Lod(None) => {
                        (format!("sample_lz.2d.f32 {operands}"), String::from("0.0f"))
                    }
                    SampleKind::Derivatives([dudx, dvdx, dudy, dvdy]) => {
                        for derivative in [dudx, dvdx, dudy, dvdy] {
                            checks.push(format!("xenora_graphics_finite({derivative})"));
                        }
                        let footprint = format!(
                            "max(max(abs({dudx}) * float({tex}.get_width()), abs({dvdx}) * float({tex}.get_height())), max(abs({dudy}) * float({tex}.get_width()), abs({dvdy}) * float({tex}.get_height())))"
                        );
                        checks.push(format!("xenora_graphics_finite({footprint})"));
                        (
                            format!("sample_d.2d.f32 {operands}, ({dudx}, {dvdx}, {dudy}, {dvdy})"),
                            format!("log2(max(1.17549435e-38f, {footprint}))"),
                        )
                    }
                    SampleKind::Gather(component) => (
                        format!("gather4.2d.f32 {operands}[{component}]"),
                        String::new(),
                    ),
                };
                let expression = if let SampleKind::Gather(component) = kind {
                    let component = ["x", "y", "z", "w"][usize::from(component)];
                    format!(
                        "{tex}.gather(xenora_gather_sampler{sampler_index}, float2({u}, {v}), int2(0), component::{component})"
                    )
                } else {
                    let level = format!("{level} + {bias}");
                    checks.push(format!("xenora_graphics_finite({level})"));
                    format!("{tex}.sample({samp}, float2({u}, {v}), level({level}))")
                };
                sampling_guard = Some(checks.join(" && "));
                (description, expression)
            }
            Op::DiscardUnless(relation, left, right) => {
                let comparison = super::float_compare_expression(
                    relation,
                    &format!("as_type<uint>({left})"),
                    &format!("as_type<uint>({right})"),
                );
                (
                    format!("discard.unless.{relation:?} {left}, {right}"),
                    comparison,
                )
            }
            Op::SampleGraphics {
                mode,
                dimension,
                coordinates: [u, v, w],
                comparison,
                lod,
                component,
                texture_index,
                sampler_index,
            } => {
                let tex = format!("tex{texture_index}");
                let samp = format!("samp{sampler_index}");
                let mut checks = vec![
                    format!("xenora_graphics_finite({u})"),
                    format!("xenora_graphics_finite({v})"),
                ];
                let address = match dimension {
                    ImageDimension::D2 => format!("float2({u}, {v})"),
                    ImageDimension::D2Array => {
                        checks.push(format!("xenora_graphics_finite({w}) && {w} >= 0.0f && {w} == floor({w}) && {w} < float({tex}.get_array_size())"));
                        format!("float2({u}, {v}), uint({w})")
                    }
                    ImageDimension::Cube => {
                        checks.push(format!("xenora_graphics_finite({w}) && any(float3({u}, {v}, {w}) != float3(0.0f))"));
                        format!("float3({u}, {v}, {w})")
                    }
                };
                let expression = if let Some(compare) = comparison {
                    checks.push(format!("xenora_graphics_finite({compare})"));
                    let level = if mode == GraphicsSampleMode::Compare {
                        String::new()
                    } else {
                        let base_level =
                            lod.map_or_else(|| "0.0f".to_string(), |value| value.to_string());
                        let level = format!("{base_level} + xenora_lod_bias[{sampler_index}]");
                        checks.push(format!("xenora_graphics_finite({level})"));
                        format!(", level({level})")
                    };
                    format!("float4({tex}.sample_compare({samp}, {address}, {compare}{level}))")
                } else if mode == GraphicsSampleMode::Gather {
                    let component = ["x", "y", "z", "w"][usize::from(component)];
                    let offset = if dimension == ImageDimension::Cube {
                        ""
                    } else {
                        ", int2(0)"
                    };
                    format!(
                        "{tex}.gather(xenora_gather_sampler{sampler_index}, {address}{offset}, component::{component})"
                    )
                } else {
                    let level = lod.map_or_else(|| "0.0f".to_string(), |value| value.to_string());
                    let level = format!("{level} + xenora_lod_bias[{sampler_index}]");
                    checks.push(format!("xenora_graphics_finite({level})"));
                    format!("{tex}.sample({samp}, {address}, level({level}))")
                };
                sampling_guard = Some(checks.join(" && "));
                (
                    format!(
                        "{}.{}.f32 {tex}, {samp}, ({u}, {v}, {w})",
                        mode.mnemonic(),
                        dimension.name()
                    ),
                    expression,
                )
            }
            Op::ResourceInfoGraphics {
                mip,
                dimension,
                texture_index,
                component,
            } => {
                let tex = format!("tex{texture_index}");
                let mip = format!("as_type<uint>({mip})");
                let value = match component {
                    0 => format!("{tex}.get_width({mip})"),
                    1 => format!("{tex}.get_height({mip})"),
                    2 if dimension == ImageDimension::D2Array => format!("{tex}.get_array_size()"),
                    2 => "1u".to_string(),
                    3 => format!("{tex}.get_num_mip_levels()"),
                    _ => unreachable!("resource-information component"),
                };
                (
                    format!(
                        "image_get_resinfo.{}.u32 {tex}[{component}], {mip}",
                        dimension.name()
                    ),
                    format!("as_type<float>(({mip} < {tex}.get_num_mip_levels()) ? {value} : 0u)"),
                )
            }
            Op::ResourceInfo {
                mip,
                texture_index,
                component,
            } => {
                let tex = format!("tex{texture_index}");
                let mip = format!("as_type<uint>({mip})");
                let value = match component {
                    0 => format!("{tex}.get_width({mip})"),
                    1 => format!("{tex}.get_height({mip})"),
                    2 => "1u".to_string(),
                    3 => format!("{tex}.get_num_mip_levels()"),
                    _ => unreachable!("resource-information component"),
                };
                (
                    format!("image_get_resinfo.2d.u32 {tex}[{component}], {mip}"),
                    format!("as_type<float>(({mip} < {tex}.get_num_mip_levels()) ? {value} : 0u)"),
                )
            }
            Op::SampleChannel { sample, component } => (
                format!("extract.f32 {sample}[{component}]"),
                format!("{sample}[{component}]"),
            ),
        };
        if let Some(offset) = offset {
            let _ = write!(ir, "{offset:04x}: ");
        }
        let _ = writeln!(ir, "{value} = {operation}");
        let ty = if matches!(op, Op::Sample2d { .. } | Op::SampleGraphics { .. }) {
            "float4"
        } else {
            "float"
        };
        if matches!(op, Op::DiscardUnless(..)) {
            let _ = writeln!(msl, "    if (!({expression})) {{ discard_fragment(); }}");
        } else if live[index] {
            if let Some(guard) = sampling_guard {
                let _ = writeln!(
                    msl,
                    "    float4 {value} = float4(0.0f);\n    if ({guard}) {{\n        {value} = {expression};\n    }} else {{\n        atomic_store_explicit(xenora_sampling_fault, 1u, memory_order_relaxed);\n    }}"
                );
            } else {
                let _ = writeln!(msl, "    {ty} {value} = {expression};");
            }
        }
    }
}

fn emit_export(export: &Export, target: &str, field: &str, ir: &mut String, msl: &mut String) {
    let [a, b, c, d] = export.values;
    let offset = export.offset;
    let _ = writeln!(
        ir,
        "{offset:04x}: export.f32x4 {target}, {a}, {b}, {c}, {d}"
    );
    let _ = writeln!(msl, "    {field} = float4({a}, {b}, {c}, {d});");
}

#[cfg(test)]
mod tests {
    use super::*;
    use xenora_decoder::VectorAluOp;

    const SAMPLE_OFFSET: usize = 8;

    fn pixel_sample(dst: u8, coord: u8, resource: u8) -> Result<StageIr, CompileError> {
        let init = |offset, dst, value: f32| DecodedInstruction {
            offset,
            byte_len: 4,
            instruction: Instruction::MoveB32 {
                dst,
                src: VectorSource::Immediate(value.to_bits()),
            },
        };
        let instructions = [
            init(0, 254, 0.25),
            init(4, 255, 0.75),
            DecodedInstruction {
                offset: SAMPLE_OFFSET,
                byte_len: 8,
                instruction: Instruction::ImageSampleLz {
                    dst,
                    coord,
                    resource,
                    sampler: 8,
                    dmask: 0xf,
                },
            },
            DecodedInstruction {
                offset: 16,
                byte_len: 8,
                instruction: Instruction::Export {
                    target: ExportTarget::RenderTarget {
                        index: 0,
                        done: true,
                    },
                    sources: [252, 253, 254, 255],
                },
            },
            DecodedInstruction {
                offset: 24,
                byte_len: 4,
                instruction: Instruction::EndProgram,
            },
        ];
        lift(Stage::Pixel, &instructions, 28)
    }

    fn instruction(offset: usize, instruction: Instruction) -> DecodedInstruction {
        DecodedInstruction {
            offset,
            byte_len: 4,
            instruction,
        }
    }

    fn half_pixel_program(select: PackedSelect, low_neg: u8) -> Vec<DecodedInstruction> {
        vec![
            instruction(
                0,
                Instruction::MoveB32 {
                    dst: 8,
                    src: VectorSource::Immediate(0x3c00_3c00),
                },
            ),
            instruction(
                4,
                Instruction::VectorUnary {
                    op: VectorUnaryOp::ConvertF16ToF32,
                    dst: 9,
                    src: VectorSource::Register(8),
                },
            ),
            instruction(
                8,
                Instruction::VectorPackedFloatVop3 {
                    op: VectorPackedOp::AddF16,
                    dst: 10,
                    src0: 9,
                    src1: 9,
                    low_neg,
                    high_neg: 0,
                    select,
                },
            ),
            instruction(
                12,
                Instruction::Export {
                    target: ExportTarget::RenderTarget {
                        index: 0,
                        done: true,
                    },
                    sources: [10, 10, 10, 10],
                },
            ),
            instruction(16, Instruction::EndProgram),
        ]
    }

    #[test]
    fn accepts_half_conversions_and_packed_arithmetic() {
        let ir = lift(
            Stage::Pixel,
            &half_pixel_program(PackedSelect::DEFAULT, 0),
            20,
        )
        .unwrap();
        assert!(matches!(
            ir.values[1].1,
            Op::Unary(VectorUnary::ConvertF16ToF32, Value(0))
        ));
        assert!(matches!(
            ir.values[2].1,
            Op::PackedF16 {
                op: VectorPackedOp::AddF16,
                first: Value(1),
                second: Value(1),
                third: None,
                ..
            }
        ));
    }

    #[test]
    fn accepts_non_default_half_fields() {
        for (select, low_neg) in [
            (
                PackedSelect {
                    low: 1,
                    ..PackedSelect::DEFAULT
                },
                0,
            ),
            (
                PackedSelect {
                    high: 0b011,
                    ..PackedSelect::DEFAULT
                },
                0,
            ),
            (
                PackedSelect {
                    clamp: true,
                    ..PackedSelect::DEFAULT
                },
                0,
            ),
            (PackedSelect::DEFAULT, 1),
        ] {
            let ir = lift(Stage::Pixel, &half_pixel_program(select, low_neg), 20)
                .expect("non-default packed fields are accepted");
            assert!(matches!(
                ir.values[2].1,
                Op::PackedF16 {
                    select: actual,
                    low_neg: actual_neg,
                    ..
                } if actual == select && actual_neg == low_neg
            ));
        }
    }

    #[test]
    fn accepts_bitwise_unary_and_integer_binary_operations() {
        let instructions = vec![
            instruction(
                0,
                Instruction::MoveB32 {
                    dst: 8,
                    src: VectorSource::Immediate(0x3f00_0000),
                },
            ),
            instruction(
                4,
                Instruction::VectorUnary {
                    op: VectorUnaryOp::NotB32,
                    dst: 9,
                    src: VectorSource::Register(8),
                },
            ),
            instruction(
                8,
                Instruction::VectorAlu {
                    op: VectorAluOp::XorB32,
                    dst: 10,
                    src0: VectorSource::Register(9),
                    src1: 9,
                },
            ),
            instruction(
                12,
                Instruction::VectorUnary {
                    op: VectorUnaryOp::ConvertF32ToI32,
                    dst: 11,
                    src: VectorSource::Register(10),
                },
            ),
            instruction(
                16,
                Instruction::Export {
                    target: ExportTarget::RenderTarget {
                        index: 0,
                        done: true,
                    },
                    sources: [11, 11, 11, 11],
                },
            ),
            instruction(20, Instruction::EndProgram),
        ];
        let ir = lift(Stage::Pixel, &instructions, 24).expect("lift integer math");
        assert!(matches!(
            ir.values[1].1,
            Op::Unary(VectorUnary::Not, Value(0))
        ));
        assert!(matches!(
            ir.values[2].1,
            Op::IntegerBinary(VectorBinary::Xor, Value(1), Value(1))
        ));
        assert!(matches!(
            ir.values[3].1,
            Op::Unary(VectorUnary::ConvertF32ToI32, Value(2))
        ));
    }

    fn packed_program(select: PackedSelect) -> Vec<DecodedInstruction> {
        vec![
            instruction(
                0,
                Instruction::MoveB32 {
                    dst: 8,
                    src: VectorSource::Immediate(0x3800_3800),
                },
            ),
            instruction(
                4,
                Instruction::MoveB32 {
                    dst: 9,
                    src: VectorSource::Immediate(0x0400_0400),
                },
            ),
            instruction(
                8,
                Instruction::VectorPackedVop3 {
                    op: VectorPackedOp::AddI16,
                    dst: 10,
                    src0: 8,
                    src1: 9,
                    select,
                },
            ),
            instruction(
                12,
                Instruction::VectorPackedDotVop3 {
                    op: VectorPackedOp::Dot2I16,
                    dst: 11,
                    src0: 10,
                    src1: 10,
                    src2: 10,
                },
            ),
            instruction(
                16,
                Instruction::Export {
                    target: ExportTarget::RenderTarget {
                        index: 0,
                        done: true,
                    },
                    sources: [11, 11, 11, 11],
                },
            ),
            instruction(20, Instruction::EndProgram),
        ]
    }

    #[test]
    fn accepts_packed_integer_and_dot_operations() {
        let ir = lift(Stage::Pixel, &packed_program(PackedSelect::DEFAULT), 24).unwrap();
        assert!(matches!(
            ir.values[2].1,
            Op::PackedInteger {
                op: VectorPackedOp::AddI16,
                first: Value(0),
                second: Value(1),
                third: None,
                ..
            }
        ));
        assert!(matches!(
            ir.values[3].1,
            Op::PackedDot(VectorPackedOp::Dot2I16, Value(2), Value(2), Value(2))
        ));
        let selected = PackedSelect {
            low: 1,
            ..PackedSelect::DEFAULT
        };
        let ir = lift(Stage::Pixel, &packed_program(selected), 24)
            .expect("non-default packed integer selection is accepted");
        assert!(matches!(
            ir.values[2].1,
            Op::PackedInteger { select, .. } if select == selected
        ));
    }

    #[test]
    fn helper_blocks_follow_the_emitted_operations() {
        let ir = lift(
            Stage::Pixel,
            &half_pixel_program(PackedSelect::DEFAULT, 0),
            20,
        )
        .unwrap();
        assert!(uses_packed_f16(&ir));
        assert!(uses_half_conversion(&ir));
        assert!(!uses_integer_to_half(&ir));
        assert!(!uses_float_int(&ir));
        assert!(!uses_dots(&ir));
    }

    #[test]
    fn accepts_rounding_fract_and_frexp_forms() {
        let instructions = vec![
            instruction(
                0,
                Instruction::MoveB32 {
                    dst: 8,
                    src: VectorSource::Immediate(0x3e99_999a),
                },
            ),
            instruction(
                4,
                Instruction::VectorUnary {
                    op: VectorUnaryOp::ConvertF16ToF32,
                    dst: 9,
                    src: VectorSource::Register(8),
                },
            ),
            instruction(
                8,
                Instruction::VectorUnary {
                    op: VectorUnaryOp::RoundNearestEvenF16,
                    dst: 10,
                    src: VectorSource::Register(9),
                },
            ),
            instruction(
                12,
                Instruction::VectorUnary {
                    op: VectorUnaryOp::FractF32,
                    dst: 11,
                    src: VectorSource::Register(8),
                },
            ),
            instruction(
                16,
                Instruction::VectorUnary {
                    op: VectorUnaryOp::FrexpMantF32,
                    dst: 12,
                    src: VectorSource::Register(8),
                },
            ),
            instruction(20, Instruction::EndProgram),
        ];
        let ir = lift(Stage::Pixel, &instructions, 24).expect("lift rounding/fract/frexp");
        assert!(uses_half_rounding(&ir));
        assert!(uses_half_conversion(&ir));
        assert!(uses_f32_fract(&ir));
        assert!(!uses_half_fract(&ir));
        assert!(!uses_packed_f16(&ir));
    }

    #[test]
    fn samples_with_upper_register_spans() {
        let ir = pixel_sample(252, 254, 0).unwrap();
        assert_eq!(
            ir.colors[0].as_ref().unwrap().values.map(|value| value.0),
            [3, 4, 5, 6]
        );
        assert!(matches!(
            ir.values[2],
            (
                Some(SAMPLE_OFFSET),
                Op::Sample2d {
                    kind: SampleKind::Lod(None),
                    u: Value(0),
                    v: Value(1),
                    texture_index: 0,
                    sampler_index: 0
                }
            )
        ));
        for (component, (offset, op)) in (0..4).zip(&ir.values[3..]) {
            assert_eq!(*offset, Some(SAMPLE_OFFSET));
            assert!(matches!(
                op,
                Op::SampleChannel { sample: Value(2), component: actual }
                    if *actual == component
            ));
        }
    }

    #[test]
    fn rejects_invalid_sample_spans_before_reading_operands() {
        for (dst, coord, resource, expected) in [
            (252, 255, 0, "image sample coordinate pair exceeds v255"),
            (253, 254, 0, "image sample result span exceeds v255"),
            (255, 2, 0, "image sample result span exceeds v255"),
            (252, 2, 0, "source VGPR is uninitialized or reserved"),
            (
                253,
                255,
                4,
                "sampling outside synthetic four-slot resource or sampler binding ABI",
            ),
        ] {
            assert!(
                matches!(
                    pixel_sample(dst, coord, resource),
                    Err(CompileError::Verify { offset: SAMPLE_OFFSET, reason })
                        if reason == expected
                ),
                "expected a failure at the sample instruction for v{dst}, v{coord}, s{resource}"
            );
        }
    }
}
