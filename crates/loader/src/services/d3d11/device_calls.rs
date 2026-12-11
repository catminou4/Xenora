// SPDX-License-Identifier: GPL-3.0-or-later
use super::{
    D3d11, E_INVALIDARG, E_NOTIMPL, E_POINTER, Interface, Kind, S_OK, ServicesState, View, arg,
    device::{InputLayout, ShaderObject, StateDesc},
    put64,
    resources::{
        BufferDesc, Resource, ResourceDesc, Texture1dDesc, Texture2dDesc, Texture3dDesc, ViewDesc,
        ViewKind,
    },
};
use crate::{imports::Win64Args, memory::GuestMemory};
use xenora_dxbc::decode::ShaderStage;

const S_FALSE: u64 = 1;

fn prepare_output(memory: &mut GuestMemory, pointer: u64) -> Result<(), u64> {
    if pointer != 0 {
        put64(memory, pointer, 0)?;
    }
    Ok(())
}

fn publish(
    d: &mut D3d11,
    memory: &mut GuestMemory,
    parent: u64,
    interface: Interface,
    kind: Kind,
    out: u64,
) -> Result<u64, u64> {
    // The optional null output requests validation only.
    if out == 0 {
        return Ok(S_FALSE);
    }
    let object = d.create(memory, interface, kind, Some(parent))?;
    if let Err(error) = put64(memory, out, object) {
        d.release(object)?;
        return Err(error);
    }
    Ok(S_OK)
}

fn put32(memory: &mut GuestMemory, address: u64, value: u32) -> Result<(), u64> {
    if address == 0 {
        return Err(E_POINTER);
    }
    memory.write_u32(address, value).map_err(|_| E_POINTER)
}

// Public D3D11_FORMAT_SUPPORT flags for the admitted resource and shader
// operations. The synthetic device does not advertise full FL11 conformance.
fn format_support(format: u32) -> Result<u32, u64> {
    const BUFFER: u32 = 1;
    const IA_VERTEX_BUFFER: u32 = 2;
    const IA_INDEX_BUFFER: u32 = 4;
    const TEXTURE1D: u32 = 0x10;
    const TEXTURE2D: u32 = 0x20;
    const TEXTURE3D: u32 = 0x40;
    const TEXTURECUBE: u32 = 0x80;
    const SHADER_LOAD: u32 = 0x100;
    const SHADER_SAMPLE: u32 = 0x200;
    const SHADER_SAMPLE_COMPARISON: u32 = 0x400;
    const MIP: u32 = 0x1000;
    const MIP_AUTOGEN: u32 = 0x2000;
    const RENDER_TARGET: u32 = 0x4000;
    const BLENDABLE: u32 = 0x8000;
    const DEPTH_STENCIL: u32 = 0x10000;
    const CPU_LOCKABLE: u32 = 0x20000;
    const SHADER_GATHER: u32 = 0x800000;
    const ALL_TEXTURES: u32 = TEXTURE1D | TEXTURE2D | TEXTURE3D | TEXTURECUBE;
    let mut support = match format {
        28 | 39 | 41..=43 => BUFFER | ALL_TEXTURES | CPU_LOCKABLE | MIP,
        10 | 26 | 61 | 87 => ALL_TEXTURES | CPU_LOCKABLE | MIP,
        71 | 72 | 74 | 75 | 77 | 78 | 80 | 81 | 83 | 84 | 95 | 96 | 98 | 99 => {
            TEXTURE2D | TEXTURE3D | TEXTURECUBE | CPU_LOCKABLE | MIP
        }
        44 => TEXTURE2D | CPU_LOCKABLE,
        40 | 45 => TEXTURE1D | TEXTURE2D | TEXTURECUBE | DEPTH_STENCIL,
        2..=4 | 6..=8 | 16..=18 | 30..=32 | 57 => BUFFER | CPU_LOCKABLE,
        _ => return Err(E_NOTIMPL),
    };
    if super::device::vertex_format(format).is_some() {
        support |= IA_VERTEX_BUFFER;
    }
    if super::device::typed_buffer_format(format).is_some() {
        support |= BUFFER;
        // The load operation is currently admitted for typed buffer views.
        // Do not advertise a general load capability for texture formats.
        if support & ALL_TEXTURES == 0 {
            support |= SHADER_LOAD;
        }
    }
    if matches!(format, 42 | 57) {
        support |= IA_INDEX_BUFFER;
    }
    if matches!(format, 10 | 26 | 28 | 41 | 61 | 87) {
        support |= RENDER_TARGET | BLENDABLE | MIP_AUTOGEN | SHADER_GATHER;
    }
    if matches!(format, 10 | 26 | 28 | 61 | 71 | 74 | 77 | 80 | 83 | 87 | 98) {
        support |= SHADER_SAMPLE;
    }
    // R32_FLOAT comparison sampling uses one depth mip. Ordinary linear
    // 32-bit float filtering, including decoded sRGB block views, requires
    // a separate native GPU capability.
    if format == 41 {
        support |= SHADER_SAMPLE_COMPARISON;
    }
    Ok(support)
}

fn check_feature(
    memory: &mut GuestMemory,
    feature: u32,
    address: u64,
    size: u32,
) -> Result<u64, u64> {
    // Microsoft groups ConstantBufferOffsetting with ClearView, CopyWithOverlap,
    // partial updates and dynamic constant-buffer NO_OVERWRITE. The group
    // is incomplete in this profile, so the optional capabilities stay off.
    if feature == 5 {
        if size != 56 {
            return Err(E_INVALIDARG);
        }
        if address == 0 {
            return Err(E_POINTER);
        }
        memory
            .write_bytes(address, &[0; 56])
            .map_err(|_| E_POINTER)?;
        return Ok(S_OK);
    }
    let words = match feature {
        // DriverConcurrentCreates / DriverCommandLists.
        0 if size == 8 => [0, 0],
        // DoublePrecisionFloatShaderOps / ComputeShaders_Plus_RawAndStructuredBuffers_Via_Shader_4_x.
        // The latter is a feature-level 10.x shader profile; this implementation requires SM 5.0.
        1 | 4 if size == 4 => [0, 0],
        // D3D11_FEATURE_DATA_FORMAT_SUPPORT; the first word is the caller's input format.
        2 if size == 8 => {
            if address == 0 {
                return Err(E_POINTER);
            }
            let format = memory.read_u32(address).map_err(|_| E_POINTER)?;
            [format, format_support(format)?]
        }
        // No optional D3D11_FORMAT_SUPPORT2 bits are advertised.
        3 if size == 8 => {
            if address == 0 {
                return Err(E_POINTER);
            }
            let format = memory.read_u32(address).map_err(|_| E_POINTER)?;
            format_support(format)?;
            [format, 0]
        }
        0..=4 => return Err(E_INVALIDARG),
        _ => return Err(E_NOTIMPL),
    };
    if address == 0 {
        return Err(E_POINTER);
    }
    let mut bytes = [0; 8];
    for (index, word) in words.into_iter().enumerate() {
        bytes[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    memory
        .write_bytes(address, &bytes[..size as usize])
        .map_err(|_| E_POINTER)?;
    Ok(S_OK)
}

pub(super) fn call(
    d: &mut D3d11,
    _state: &ServicesState,
    interface: Interface,
    method: &str,
    address: u64,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Result<u64, u64> {
    if interface == Interface::DxgiDevice {
        let Some(Kind::Device(device)) = d.live_mut(address).map(|o| &mut o.kind) else {
            return Err(E_INVALIDARG);
        };
        return match method {
            "SetGPUThreadPriority" => {
                let priority = args.rdx as i32;
                if !(-7..=7).contains(&priority) {
                    return Err(E_INVALIDARG);
                }
                // Synthetic property only; this does not change the host
                // Metal command queue's scheduling priority.
                device.gpu_thread_priority = priority;
                Ok(S_OK)
            }
            "GetGPUThreadPriority" => {
                put32(memory, args.rdx, device.gpu_thread_priority as u32)?;
                Ok(S_OK)
            }
            _ => Err(E_NOTIMPL),
        };
    }
    match method {
        "CreateBuffer" | "CreateTexture1D" | "CreateTexture2D" | "CreateTexture3D" => {
            let out = args.r9;
            prepare_output(memory, out)?;
            let (interface, desc) = match method {
                "CreateBuffer" => (
                    Interface::Buffer,
                    ResourceDesc::Buffer(BufferDesc::read(memory, args.rdx)?),
                ),
                "CreateTexture1D" => (
                    Interface::Texture1d,
                    ResourceDesc::Texture1d(Texture1dDesc::read(memory, args.rdx)?),
                ),
                "CreateTexture2D" => (
                    Interface::Texture2d,
                    ResourceDesc::Texture2d(Texture2dDesc::read(memory, args.rdx)?),
                ),
                _ => (
                    Interface::Texture3d,
                    ResourceDesc::Texture3d(Texture3dDesc::read(memory, args.rdx)?),
                ),
            };
            let resource = Resource::create(desc, args.r8, memory)?;
            publish(d, memory, address, interface, Kind::Resource(resource), out)
        }
        "CreateShaderResourceView"
        | "CreateUnorderedAccessView"
        | "CreateRenderTargetView"
        | "CreateDepthStencilView" => {
            let out = args.r9;
            prepare_output(memory, out)?;
            let resource_address = args.rdx;
            if d.live(resource_address)
                .is_none_or(|object| object.device != Some(address))
            {
                return Err(E_INVALIDARG);
            }
            let resource = d.resource(resource_address)?;
            let (interface, kind) = match method {
                "CreateShaderResourceView" => (Interface::ShaderResourceView, ViewKind::Srv),
                "CreateUnorderedAccessView" => (Interface::UnorderedAccessView, ViewKind::Uav),
                "CreateRenderTargetView" => (Interface::RenderTargetView, ViewKind::Rtv),
                "CreateDepthStencilView" => (Interface::DepthStencilView, ViewKind::Dsv),
                _ => unreachable!(),
            };
            let desc = ViewDesc::read(resource, kind, memory, args.r8)?;
            publish(
                d,
                memory,
                address,
                interface,
                Kind::View(View {
                    resource: resource_address,
                    desc,
                    counter: None,
                }),
                out,
            )
        }
        "CreateVertexShader" | "CreatePixelShader" | "CreateComputeShader" => {
            let out = arg(args, memory, 4)?;
            prepare_output(memory, out)?;
            let (interface, stage) = match method {
                "CreateVertexShader" => (Interface::VertexShader, ShaderStage::Vertex),
                "CreatePixelShader" => (Interface::PixelShader, ShaderStage::Pixel),
                "CreateComputeShader" => (Interface::ComputeShader, ShaderStage::Compute),
                _ => unreachable!(),
            };
            let shader = ShaderObject::read(args.rdx, args.r8, args.r9, stage, memory)?;
            publish(d, memory, address, interface, Kind::Shader(shader), out)
        }
        "CreateInputLayout" => {
            let length = arg(args, memory, 4)?;
            let out = arg(args, memory, 5)?;
            prepare_output(memory, out)?;
            let layout = InputLayout::read(memory, args.rdx, args.r8 as u32, args.r9, length)?;
            publish(
                d,
                memory,
                address,
                Interface::InputLayout,
                Kind::InputLayout(layout),
                out,
            )
        }
        "CreateSamplerState"
        | "CreateRasterizerState"
        | "CreateDepthStencilState"
        | "CreateBlendState"
        | "CreateBlendState1" => {
            let out = args.r8;
            prepare_output(memory, out)?;
            let interface = match method {
                "CreateSamplerState" => Interface::Sampler,
                "CreateRasterizerState" => Interface::Rasterizer,
                "CreateDepthStencilState" => Interface::DepthStencil,
                "CreateBlendState" | "CreateBlendState1" => Interface::Blend,
                _ => unreachable!(),
            };
            let state = if method == "CreateBlendState1" {
                StateDesc::read_blend1(memory, args.rdx)?
            } else {
                StateDesc::read(memory, interface, args.rdx)?
            };
            publish(d, memory, address, interface, Kind::State(state), out)
        }
        "CreateQuery" | "CreatePredicate" => {
            let out = args.r8;
            prepare_output(memory, out)?;
            let predicate = method == "CreatePredicate";
            let query = super::queries::Query::read(memory, args.rdx, predicate)?;
            let interface = if predicate {
                Interface::Predicate
            } else {
                Interface::Query
            };
            publish(d, memory, address, interface, Kind::Query(query), out)
        }
        "CreateDeferredContext" | "CreateDeferredContext1" => {
            let out = args.r8;
            prepare_output(memory, out)?;
            if args.rdx as u32 != 0 {
                return Err(E_INVALIDARG);
            }
            let Some(Kind::Device(device)) = d.live(address).map(|o| &o.kind) else {
                return Err(E_INVALIDARG);
            };
            if device.flags & 1 != 0 {
                return Err(0x887a_0001);
            }
            if out == 0 {
                return Ok(S_FALSE);
            }
            let context = d.create(
                memory,
                Interface::Context,
                Kind::Context(Box::default()),
                Some(address),
            )?;
            d.deferred.insert(context, Vec::new());
            if let Err(error) = put64(memory, out, context) {
                d.release(context)?;
                return Err(error);
            }
            Ok(S_OK)
        }
        "GetImmediateContext" | "GetImmediateContext1" => {
            put64(memory, args.rdx, 0)?;
            let context = d.immediate(memory, address)?;
            if let Err(error) = put64(memory, args.rdx, context) {
                d.release(context)?;
                return Err(error);
            }
            Ok(S_OK)
        }
        "GetFeatureLevel" | "GetCreationFlags" => {
            let Some(Kind::Device(device)) = d.live(address).map(|o| &o.kind) else {
                return Err(E_INVALIDARG);
            };
            Ok(if method == "GetFeatureLevel" {
                device.feature_level
            } else {
                device.flags
            }
            .into())
        }
        "GetDeviceRemovedReason" | "GetExceptionMode" => Ok(S_OK),
        "SetExceptionMode" if args.rdx as u32 == 0 => Ok(S_OK),
        "CheckFeatureSupport" => check_feature(memory, args.rdx as u32, args.r8, args.r9 as u32),
        "CheckFormatSupport" => {
            put32(memory, args.r8, 0)?;
            let support = format_support(args.rdx as u32)?;
            put32(memory, args.r8, support)?;
            Ok(S_OK)
        }
        "CheckMultisampleQualityLevels" => {
            put32(memory, args.r9, 0)?;
            let samples = args.r8 as u32;
            if !(1..=32).contains(&samples) {
                return Err(E_INVALIDARG);
            }
            let support = format_support(args.rdx as u32)?;
            put32(
                memory,
                args.r9,
                u32::from(samples == 1 && support & 0x20 != 0),
            )?;
            Ok(S_OK)
        }
        _ => Err(E_NOTIMPL),
    }
}

pub(super) fn write_view_desc(
    interface: Interface,
    desc: ViewDesc,
    memory: &mut GuestMemory,
    pointer: u64,
) -> Result<(), u64> {
    // Descriptor sizes include the largest union member. Encode the
    // selected dimension's active union fields and zero padding.
    let mut words = [0u32; 6];
    words[0] = desc.format;
    words[1] = desc.dimension;
    let is_buffer = matches!(desc.dimension, 1 | 11) && interface != Interface::DepthStencilView;
    let size = match interface {
        Interface::ShaderResourceView => {
            words[2] = desc.first_element;
            words[3] = desc.num_elements;
            if is_buffer {
                words[4] = desc.flags;
            } else if matches!(desc.dimension, 3 | 5 | 10) {
                words[4] = desc.first_slice;
                words[5] = if desc.dimension == 10 {
                    desc.slice_count / 6
                } else {
                    desc.slice_count
                };
            }
            24
        }
        Interface::UnorderedAccessView | Interface::RenderTargetView => {
            words[2] = desc.first_element;
            if is_buffer {
                words[3] = desc.num_elements;
                if interface == Interface::UnorderedAccessView {
                    words[4] = desc.flags;
                }
            } else if matches!(desc.dimension, 3 | 5 | 8) {
                words[3] = desc.first_slice;
                words[4] = desc.slice_count;
            }
            20
        }
        Interface::DepthStencilView => {
            words[2] = desc.flags;
            words[3] = desc.first_element;
            if matches!(desc.dimension, 2 | 4) {
                words[4] = desc.first_slice;
                words[5] = desc.slice_count;
            }
            24
        }
        _ => return Err(E_INVALIDARG),
    };
    if pointer == 0 {
        return Err(E_POINTER);
    }
    let mut bytes = [0u8; 24];
    for (index, word) in words.into_iter().enumerate() {
        bytes[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    memory
        .write_bytes(pointer, &bytes[..size])
        .map_err(|_| E_POINTER)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_support_reports_admitted_operations() {
        // Independent Win32 flag values for RGBA8, D32, R32_FLOAT and BC1.
        assert_eq!(format_support(28).unwrap() & 0x0000_f202, 0x0000_f202);
        assert_eq!(format_support(40).unwrap() & 0x0001_0000, 0x0001_0000);
        assert_eq!(format_support(41).unwrap() & 0x0000_4400, 0x0000_4400);
        assert_eq!(format_support(71).unwrap() & 0x0000_1200, 0x0000_1200);
        assert_eq!(format_support(17).unwrap() & 0x101, 0x101); // R32G32_UINT typed buffer load.
        assert_eq!(format_support(28).unwrap() & 0x100, 0); // Texture loads remain unsupported.
        assert_eq!(format_support(72).unwrap() & 0x200, 0); // Native float32 filtering is capability-dependent.
        assert_eq!(format_support(28).unwrap() & 0x0044_0000, 0); // no MSAA or resolve.
    }
}
