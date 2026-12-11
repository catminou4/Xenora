// SPDX-License-Identifier: GPL-3.0-or-later

//! Public Windows interface identifiers and zero-based COM vtable order.
//! Derived from Microsoft's publicly published Win32 metadata declarations:
//! https://github.com/microsoft/win32metadata/blob/main/generation/WinSDK/RecompiledIdlHeaders/um/d3d11.h
//! https://github.com/microsoft/win32metadata/blob/main/generation/WinSDK/RecompiledIdlHeaders/shared/dxgi.h
//! https://learn.microsoft.com/en-us/windows/win32/api/d3d11/
//! https://github.com/microsoft/win32metadata/blob/main/generation/WinSDK/RecompiledIdlHeaders/um/d3d11_1.h
//! https://learn.microsoft.com/en-us/windows/win32/api/dxgi/
//! These declarations describe the Windows ABI, not the Xbox graphics ABI.

const IID_IUNKNOWN: [u8; 16] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const IID_DEVICE_CHILD: [u8; 16] = [
    0xc8, 0xe5, 0x41, 0x18, 0xb0, 0x16, 0x9b, 0x48, 0xbc, 0xc8, 0x44, 0xcf, 0xb0, 0xd5, 0xde, 0xae,
];
const IID_RESOURCE: [u8; 16] = [
    0xf3, 0x63, 0x8e, 0xdc, 0x2b, 0xd1, 0x52, 0x49, 0xb4, 0x7b, 0x5e, 0x45, 0x02, 0x6a, 0x86, 0x2d,
];
const IID_VIEW: [u8; 16] = [
    0x16, 0x12, 0x9d, 0x83, 0x2e, 0xbb, 0x2b, 0x41, 0xb7, 0xf4, 0xa9, 0xdb, 0xeb, 0xe0, 0x8e, 0xd1,
];
const IID_DXGI_OBJECT: [u8; 16] = [
    0xb8, 0x2f, 0xc2, 0xae, 0xf3, 0x76, 0x39, 0x46, 0x9b, 0xe0, 0x28, 0xeb, 0x43, 0xa6, 0x7a, 0x2e,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Interface {
    Device,
    DxgiDevice,
    Context,
    CommandList,
    Query,
    Predicate,
    Buffer,
    Texture1d,
    Texture2d,
    Texture3d,
    VertexShader,
    PixelShader,
    ComputeShader,
    InputLayout,
    RenderTargetView,
    DepthStencilView,
    ShaderResourceView,
    UnorderedAccessView,
    Sampler,
    Rasterizer,
    DepthStencil,
    Blend,
}

impl Interface {
    pub(super) const ALL: &'static [Self] = &[
        Self::Device,
        Self::DxgiDevice,
        Self::Context,
        Self::CommandList,
        Self::Query,
        Self::Predicate,
        Self::Buffer,
        Self::Texture1d,
        Self::Texture2d,
        Self::Texture3d,
        Self::VertexShader,
        Self::PixelShader,
        Self::ComputeShader,
        Self::InputLayout,
        Self::RenderTargetView,
        Self::DepthStencilView,
        Self::ShaderResourceView,
        Self::UnorderedAccessView,
        Self::Sampler,
        Self::Rasterizer,
        Self::DepthStencil,
        Self::Blend,
    ];

    pub(super) const fn iid(self) -> [u8; 16] {
        match self {
            Self::Device => [
                0xdb, 0x6d, 0x6f, 0xdb, 0x77, 0xac, 0x88, 0x4e, 0x82, 0x53, 0x81, 0x9d, 0xf9, 0xbb,
                0xf1, 0x40,
            ],
            Self::DxgiDevice => [
                0xfa, 0x77, 0xec, 0x54, 0x77, 0x13, 0xe6, 0x44, 0x8c, 0x32, 0x88, 0xfd, 0x5f, 0x44,
                0xc8, 0x4c,
            ],
            Self::Query => [
                0x47, 0x07, 0xc0, 0xd6, 0xb7, 0x87, 0x5e, 0x42, 0xb8, 0x4d, 0x44, 0xd1, 0x08, 0x56,
                0x0a, 0xfd,
            ],
            Self::Predicate => [
                0xdd, 0x76, 0xb5, 0x9e, 0x77, 0x9f, 0x86, 0x4d, 0x81, 0xaa, 0x8b, 0xab, 0x5f, 0xe4,
                0x90, 0xe2,
            ],
            Self::CommandList => [
                0xd1, 0xc4, 0x4b, 0xa2, 0x9e, 0x76, 0xf7, 0x43, 0x80, 0x13, 0x98, 0xff, 0x56, 0x6c,
                0x18, 0xe2,
            ],
            Self::Context => [
                0x6c, 0xa9, 0xbf, 0xc0, 0x89, 0xe0, 0xfb, 0x44, 0x8e, 0xaf, 0x26, 0xf8, 0x79, 0x61,
                0x90, 0xda,
            ],
            Self::Buffer => [
                0x85, 0x0b, 0x57, 0x48, 0xee, 0xd1, 0xcd, 0x4f, 0xa2, 0x50, 0xeb, 0x35, 0x07, 0x22,
                0xb0, 0x37,
            ],
            Self::Texture1d => [
                0x27, 0x5c, 0xfb, 0xf8, 0xb3, 0xc6, 0x75, 0x4f, 0xa4, 0xc8, 0x43, 0x9a, 0xf2, 0xef,
                0x56, 0x4c,
            ],
            Self::Texture3d => [
                0x6e, 0x86, 0x7e, 0x03, 0x6d, 0xf5, 0x57, 0x43, 0xa8, 0xaf, 0x9d, 0xab, 0xbe, 0x6e,
                0x25, 0x0e,
            ],
            Self::Texture2d => [
                0xf2, 0xaa, 0x15, 0x6f, 0x08, 0xd2, 0x89, 0x4e, 0x9a, 0xb4, 0x48, 0x95, 0x35, 0xd3,
                0x4f, 0x9c,
            ],
            Self::VertexShader => [
                0x64, 0x1d, 0x30, 0x3b, 0x78, 0xd6, 0x89, 0x42, 0x88, 0x97, 0x22, 0xf8, 0x92, 0x8b,
                0x72, 0xf3,
            ],
            Self::PixelShader => [
                0x0d, 0xe4, 0x82, 0xea, 0xdc, 0x51, 0x33, 0x4f, 0x93, 0xd4, 0xdb, 0x7c, 0x91, 0x25,
                0xae, 0x8c,
            ],
            Self::ComputeShader => [
                0x6e, 0x19, 0x5b, 0x4f, 0xbd, 0xc2, 0x5e, 0x49, 0xbd, 0x01, 0x1f, 0xde, 0xd3, 0x8e,
                0x49, 0x69,
            ],
            Self::InputLayout => [
                0xdc, 0x9d, 0x81, 0xe4, 0xf0, 0x4c, 0x25, 0x40, 0xbd, 0x26, 0x5d, 0xe8, 0x2a, 0x3e,
                0x07, 0xb7,
            ],
            Self::RenderTargetView => [
                0x67, 0xa0, 0xdb, 0xdf, 0x8d, 0x0b, 0x65, 0x48, 0x87, 0x5b, 0xd7, 0xb4, 0x51, 0x6c,
                0xc1, 0x64,
            ],
            Self::DepthStencilView => [
                0x2a, 0xc9, 0xda, 0x9f, 0x76, 0x18, 0xc3, 0x48, 0xaf, 0xad, 0x25, 0xb9, 0x4f, 0x84,
                0xa9, 0xb6,
            ],
            Self::ShaderResourceView => [
                0xe0, 0x6f, 0xe0, 0xb0, 0x92, 0x81, 0x1a, 0x4e, 0xb1, 0xca, 0x36, 0xd7, 0x41, 0x47,
                0x10, 0xb2,
            ],
            Self::UnorderedAccessView => [
                0x09, 0xf5, 0xac, 0x28, 0x5c, 0x7f, 0xf6, 0x48, 0x86, 0x11, 0xf3, 0x16, 0x01, 0x0a,
                0x63, 0x80,
            ],
            Self::Sampler => [
                0x51, 0xea, 0x6f, 0xda, 0x4c, 0x56, 0x87, 0x44, 0x98, 0x10, 0xf0, 0xd0, 0xf9, 0xb4,
                0xe3, 0xa5,
            ],
            Self::Rasterizer => [
                0x81, 0xab, 0xb4, 0x9b, 0x1a, 0xab, 0x8f, 0x4d, 0xb5, 0x06, 0xfc, 0x04, 0x20, 0x0b,
                0x6e, 0xe7,
            ],
            Self::DepthStencil => [
                0xfb, 0x3e, 0x82, 0x03, 0x8f, 0x8d, 0x1c, 0x4e, 0x9a, 0xa2, 0xf6, 0x4b, 0xb2, 0xcb,
                0xfd, 0xf1,
            ],
            Self::Blend => [
                0xaa, 0x8f, 0xb6, 0x75, 0x7d, 0x34, 0x59, 0x41, 0x8f, 0x45, 0xa0, 0x64, 0x0f, 0x01,
                0xcd, 0x9a,
            ],
        }
    }

    /// Determine support for this interface's IID and inherited interfaces.
    /// Cross-interface QueryInterface (e.g. Device to DxgiDevice) is an
    /// object-level concern and uses the corresponding interface pointer.
    pub(super) fn supports(self, iid: &[u8; 16]) -> bool {
        if *iid == IID_IUNKNOWN || *iid == self.iid() {
            return true;
        }

        match self {
            Self::Device => {
                *iid == [
                    0x29, 0xfb, 0x4b, 0xa0, 0xef, 0x08, 0xd6, 0x43, 0xa4, 0x9c, 0xa9, 0xbd, 0xbd,
                    0xcb, 0xe6, 0x86,
                ]
            }
            Self::DxgiDevice => *iid == IID_DXGI_OBJECT,
            Self::Buffer | Self::Texture1d | Self::Texture2d | Self::Texture3d => {
                matches!(*iid, IID_DEVICE_CHILD | IID_RESOURCE)
            }
            Self::RenderTargetView
            | Self::DepthStencilView
            | Self::ShaderResourceView
            | Self::UnorderedAccessView => {
                matches!(*iid, IID_DEVICE_CHILD | IID_VIEW)
            }
            Self::Query | Self::Predicate => {
                *iid == IID_DEVICE_CHILD
                    || *iid
                        == [
                            0xcd, 0xd0, 0x35, 0x4b, 0x15, 0x1e, 0x58, 0x42, 0x9c, 0x98, 0x1b, 0x13,
                            0x33, 0xf6, 0xdd, 0x3b,
                        ]
                    || (self == Self::Predicate && *iid == Self::Query.iid())
            }
            Self::Context => {
                *iid == IID_DEVICE_CHILD
                    || *iid
                        == [
                            0xaa, 0x6f, 0x2c, 0xbb, 0xfb, 0xb5, 0x82, 0x40, 0x8e, 0x6b, 0x38, 0x8b,
                            0x8c, 0xfa, 0x90, 0xe1,
                        ]
            }
            Self::Blend => {
                *iid == IID_DEVICE_CHILD
                    || *iid
                        == [
                            0xbe, 0xfa, 0x86, 0xcc, 0x55, 0xda, 0x1d, 0x40, 0x85, 0xe7, 0xe3, 0xc9,
                            0xde, 0x28, 0x77, 0xe9,
                        ]
            }
            Self::CommandList
            | Self::VertexShader
            | Self::PixelShader
            | Self::ComputeShader
            | Self::InputLayout
            | Self::Sampler
            | Self::Rasterizer
            | Self::DepthStencil => *iid == IID_DEVICE_CHILD,
        }
    }

    pub(super) const fn methods(self) -> &'static [&'static str] {
        match self {
            Self::Buffer | Self::Texture1d | Self::Texture2d | Self::Texture3d => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "GetDevice",
                "GetPrivateData",
                "SetPrivateData",
                "SetPrivateDataInterface",
                "GetType",
                "SetEvictionPriority",
                "GetEvictionPriority",
                "GetDesc",
            ],
            Self::RenderTargetView
            | Self::DepthStencilView
            | Self::ShaderResourceView
            | Self::UnorderedAccessView => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "GetDevice",
                "GetPrivateData",
                "SetPrivateData",
                "SetPrivateDataInterface",
                "GetResource",
                "GetDesc",
            ],
            Self::Sampler | Self::Rasterizer | Self::DepthStencil | Self::Blend => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "GetDevice",
                "GetPrivateData",
                "SetPrivateData",
                "SetPrivateDataInterface",
                "GetDesc",
            ],
            Self::VertexShader | Self::PixelShader | Self::ComputeShader | Self::InputLayout => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "GetDevice",
                "GetPrivateData",
                "SetPrivateData",
                "SetPrivateDataInterface",
            ],
            Self::Query | Self::Predicate => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "GetDevice",
                "GetPrivateData",
                "SetPrivateData",
                "SetPrivateDataInterface",
                "GetDataSize",
                "GetDesc",
            ],
            Self::CommandList => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "GetDevice",
                "GetPrivateData",
                "SetPrivateData",
                "SetPrivateDataInterface",
                "GetContextFlags",
            ],
            Self::Context => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "GetDevice",
                "GetPrivateData",
                "SetPrivateData",
                "SetPrivateDataInterface",
                "VSSetConstantBuffers",
                "PSSetShaderResources",
                "PSSetShader",
                "PSSetSamplers",
                "VSSetShader",
                "DrawIndexed",
                "Draw",
                "Map",
                "Unmap",
                "PSSetConstantBuffers",
                "IASetInputLayout",
                "IASetVertexBuffers",
                "IASetIndexBuffer",
                "DrawIndexedInstanced",
                "DrawInstanced",
                "GSSetConstantBuffers",
                "GSSetShader",
                "IASetPrimitiveTopology",
                "VSSetShaderResources",
                "VSSetSamplers",
                "Begin",
                "End",
                "GetData",
                "SetPredication",
                "GSSetShaderResources",
                "GSSetSamplers",
                "OMSetRenderTargets",
                "OMSetRenderTargetsAndUnorderedAccessViews",
                "OMSetBlendState",
                "OMSetDepthStencilState",
                "SOSetTargets",
                "DrawAuto",
                "DrawIndexedInstancedIndirect",
                "DrawInstancedIndirect",
                "Dispatch",
                "DispatchIndirect",
                "RSSetState",
                "RSSetViewports",
                "RSSetScissorRects",
                "CopySubresourceRegion",
                "CopyResource",
                "UpdateSubresource",
                "CopyStructureCount",
                "ClearRenderTargetView",
                "ClearUnorderedAccessViewUint",
                "ClearUnorderedAccessViewFloat",
                "ClearDepthStencilView",
                "GenerateMips",
                "SetResourceMinLOD",
                "GetResourceMinLOD",
                "ResolveSubresource",
                "ExecuteCommandList",
                "HSSetShaderResources",
                "HSSetShader",
                "HSSetSamplers",
                "HSSetConstantBuffers",
                "DSSetShaderResources",
                "DSSetShader",
                "DSSetSamplers",
                "DSSetConstantBuffers",
                "CSSetShaderResources",
                "CSSetUnorderedAccessViews",
                "CSSetShader",
                "CSSetSamplers",
                "CSSetConstantBuffers",
                "VSGetConstantBuffers",
                "PSGetShaderResources",
                "PSGetShader",
                "PSGetSamplers",
                "VSGetShader",
                "PSGetConstantBuffers",
                "IAGetInputLayout",
                "IAGetVertexBuffers",
                "IAGetIndexBuffer",
                "GSGetConstantBuffers",
                "GSGetShader",
                "IAGetPrimitiveTopology",
                "VSGetShaderResources",
                "VSGetSamplers",
                "GetPredication",
                "GSGetShaderResources",
                "GSGetSamplers",
                "OMGetRenderTargets",
                "OMGetRenderTargetsAndUnorderedAccessViews",
                "OMGetBlendState",
                "OMGetDepthStencilState",
                "SOGetTargets",
                "RSGetState",
                "RSGetViewports",
                "RSGetScissorRects",
                "HSGetShaderResources",
                "HSGetShader",
                "HSGetSamplers",
                "HSGetConstantBuffers",
                "DSGetShaderResources",
                "DSGetShader",
                "DSGetSamplers",
                "DSGetConstantBuffers",
                "CSGetShaderResources",
                "CSGetUnorderedAccessViews",
                "CSGetShader",
                "CSGetSamplers",
                "CSGetConstantBuffers",
                "ClearState",
                "Flush",
                "GetType",
                "GetContextFlags",
                "FinishCommandList",
            ],
            Self::DxgiDevice => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "SetPrivateData",
                "SetPrivateDataInterface",
                "GetPrivateData",
                "GetParent",
                "GetAdapter",
                "CreateSurface",
                "QueryResourceResidency",
                "SetGPUThreadPriority",
                "GetGPUThreadPriority",
            ],
            Self::Device => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "CreateBuffer",
                "CreateTexture1D",
                "CreateTexture2D",
                "CreateTexture3D",
                "CreateShaderResourceView",
                "CreateUnorderedAccessView",
                "CreateRenderTargetView",
                "CreateDepthStencilView",
                "CreateInputLayout",
                "CreateVertexShader",
                "CreateGeometryShader",
                "CreateGeometryShaderWithStreamOutput",
                "CreatePixelShader",
                "CreateHullShader",
                "CreateDomainShader",
                "CreateComputeShader",
                "CreateClassLinkage",
                "CreateBlendState",
                "CreateDepthStencilState",
                "CreateRasterizerState",
                "CreateSamplerState",
                "CreateQuery",
                "CreatePredicate",
                "CreateCounter",
                "CreateDeferredContext",
                "OpenSharedResource",
                "CheckFormatSupport",
                "CheckMultisampleQualityLevels",
                "CheckCounterInfo",
                "CheckCounter",
                "CheckFeatureSupport",
                "GetPrivateData",
                "SetPrivateData",
                "SetPrivateDataInterface",
                "GetFeatureLevel",
                "GetCreationFlags",
                "GetDeviceRemovedReason",
                "GetImmediateContext",
                "SetExceptionMode",
                "GetExceptionMode",
            ],
        }
    }

    /// The 11.1 interfaces append slots to their base ABI, so the same
    /// controlling identity and extended vtable serve both interface IIDs.
    pub(super) const fn extension_methods(self) -> &'static [&'static str] {
        match self {
            Self::Device => &[
                "GetImmediateContext1",
                "CreateDeferredContext1",
                "CreateBlendState1",
                "CreateRasterizerState1",
                "CreateDeviceContextState",
                "OpenSharedResource1",
                "OpenSharedResourceByName",
            ],
            Self::Context => &[
                "CopySubresourceRegion1",
                "UpdateSubresource1",
                "DiscardResource",
                "DiscardView",
                "VSSetConstantBuffers1",
                "HSSetConstantBuffers1",
                "DSSetConstantBuffers1",
                "GSSetConstantBuffers1",
                "PSSetConstantBuffers1",
                "CSSetConstantBuffers1",
                "VSGetConstantBuffers1",
                "HSGetConstantBuffers1",
                "DSGetConstantBuffers1",
                "GSGetConstantBuffers1",
                "PSGetConstantBuffers1",
                "CSGetConstantBuffers1",
                "SwapDeviceContextState",
                "ClearView",
                "DiscardView1",
            ],
            Self::Blend => &["GetDesc1"],
            _ => &[],
        }
    }
}

/// Identify methods whose public ABI has no return value. An HRESULT cannot
/// communicate an unsupported operation through one of these entry points.
pub(super) fn is_void(interface: Interface, method: &str) -> bool {
    match interface {
        Interface::Device => matches!(
            method,
            "CheckCounterInfo" | "GetImmediateContext" | "GetImmediateContext1"
        ),
        Interface::DxgiDevice => false,
        Interface::CommandList => method == "GetDevice",
        Interface::Query | Interface::Predicate => matches!(method, "GetDevice" | "GetDesc"),
        Interface::Context => {
            // Of the context's 115 slots, the following are the only ones
            // with non-void return types. GetResourceMinLOD returns FLOAT.
            (interface.methods().contains(&method)
                || interface.extension_methods().contains(&method))
                && !matches!(
                    method,
                    "QueryInterface"
                        | "AddRef"
                        | "Release"
                        | "GetPrivateData"
                        | "SetPrivateData"
                        | "SetPrivateDataInterface"
                        | "Map"
                        | "GetData"
                        | "GetResourceMinLOD"
                        | "GetType"
                        | "GetContextFlags"
                        | "FinishCommandList"
                )
        }
        Interface::Buffer | Interface::Texture1d | Interface::Texture2d | Interface::Texture3d => {
            matches!(
                method,
                "GetDevice" | "GetType" | "SetEvictionPriority" | "GetDesc"
            )
        }
        Interface::RenderTargetView
        | Interface::DepthStencilView
        | Interface::ShaderResourceView
        | Interface::UnorderedAccessView => {
            matches!(method, "GetDevice" | "GetResource" | "GetDesc")
        }
        Interface::Blend => matches!(method, "GetDevice" | "GetDesc" | "GetDesc1"),
        Interface::Sampler | Interface::Rasterizer | Interface::DepthStencil => {
            matches!(method, "GetDevice" | "GetDesc")
        }
        Interface::VertexShader
        | Interface::PixelShader
        | Interface::ComputeShader
        | Interface::InputLayout => method == "GetDevice",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Public declarations in d3d11.h and dxgi.h, independently read from
    // Microsoft's Win32 metadata C COM vtable definitions and interface IDs.
    #[test]
    fn public_vtable_slots() {
        let device = Interface::Device.methods();
        let context = Interface::Context.methods();
        let dxgi = Interface::DxgiDevice.methods();
        assert_eq!((device.len(), context.len(), dxgi.len()), (43, 115, 12));
        for (slot, method) in [
            (3, "CreateBuffer"),
            (5, "CreateTexture2D"),
            (7, "CreateShaderResourceView"),
            (8, "CreateUnorderedAccessView"),
            (9, "CreateRenderTargetView"),
            (10, "CreateDepthStencilView"),
            (11, "CreateInputLayout"),
            (12, "CreateVertexShader"),
            (15, "CreatePixelShader"),
            (18, "CreateComputeShader"),
            (20, "CreateBlendState"),
            (21, "CreateDepthStencilState"),
            (22, "CreateRasterizerState"),
            (23, "CreateSamplerState"),
            (29, "CheckFormatSupport"),
            (33, "CheckFeatureSupport"),
            (37, "GetFeatureLevel"),
            (40, "GetImmediateContext"),
            (42, "GetExceptionMode"),
        ] {
            assert_eq!(device[slot], method);
        }
        for (slot, method) in [
            (3, "GetDevice"),
            (7, "VSSetConstantBuffers"),
            (8, "PSSetShaderResources"),
            (9, "PSSetShader"),
            (10, "PSSetSamplers"),
            (11, "VSSetShader"),
            (12, "DrawIndexed"),
            (13, "Draw"),
            (14, "Map"),
            (15, "Unmap"),
            (16, "PSSetConstantBuffers"),
            (17, "IASetInputLayout"),
            (18, "IASetVertexBuffers"),
            (19, "IASetIndexBuffer"),
            (24, "IASetPrimitiveTopology"),
            (33, "OMSetRenderTargets"),
            (35, "OMSetBlendState"),
            (36, "OMSetDepthStencilState"),
            (41, "Dispatch"),
            (43, "RSSetState"),
            (44, "RSSetViewports"),
            (47, "CopyResource"),
            (48, "UpdateSubresource"),
            (50, "ClearRenderTargetView"),
            (56, "GetResourceMinLOD"),
            (67, "CSSetShaderResources"),
            (68, "CSSetUnorderedAccessViews"),
            (69, "CSSetShader"),
            (70, "CSSetSamplers"),
            (71, "CSSetConstantBuffers"),
            (72, "VSGetConstantBuffers"),
            (78, "IAGetInputLayout"),
            (89, "OMGetRenderTargets"),
            (109, "CSGetConstantBuffers"),
            (110, "ClearState"),
            (111, "Flush"),
            (112, "GetType"),
            (114, "FinishCommandList"),
        ] {
            assert_eq!(context[slot], method);
        }
        assert_eq!(
            &dxgi[3..8],
            &[
                "SetPrivateData",
                "SetPrivateDataInterface",
                "GetPrivateData",
                "GetParent",
                "GetAdapter"
            ]
        );
        for i in [
            Interface::Buffer,
            Interface::Texture1d,
            Interface::Texture2d,
            Interface::Texture3d,
        ] {
            assert_eq!(
                &i.methods()[7..],
                &[
                    "GetType",
                    "SetEvictionPriority",
                    "GetEvictionPriority",
                    "GetDesc"
                ]
            );
        }
        for i in [
            Interface::RenderTargetView,
            Interface::ShaderResourceView,
            Interface::DepthStencilView,
            Interface::UnorderedAccessView,
        ] {
            assert_eq!(&i.methods()[7..], &["GetResource", "GetDesc"]);
        }
    }

    #[test]
    fn public_interface_iids_and_inheritance() {
        // Literal LE byte layouts for db6f6ddb-ac77-4e88-8253-819df9bbf140,
        // c0bfa96c-e089-44fb-8eaf-26f8796190da and 6f15aaf2-d208-4e89-9ab4-489535d34f9c.
        assert_eq!(
            Interface::Device.iid(),
            [
                0xdb, 0x6d, 0x6f, 0xdb, 0x77, 0xac, 0x88, 0x4e, 0x82, 0x53, 0x81, 0x9d, 0xf9, 0xbb,
                0xf1, 0x40
            ]
        );
        assert_eq!(
            Interface::Context.iid(),
            [
                0x6c, 0xa9, 0xbf, 0xc0, 0x89, 0xe0, 0xfb, 0x44, 0x8e, 0xaf, 0x26, 0xf8, 0x79, 0x61,
                0x90, 0xda
            ]
        );
        assert_eq!(
            Interface::Texture2d.iid(),
            [
                0xf2, 0xaa, 0x15, 0x6f, 0x08, 0xd2, 0x89, 0x4e, 0x9a, 0xb4, 0x48, 0x95, 0x35, 0xd3,
                0x4f, 0x9c
            ]
        );
        assert_eq!(
            Interface::DxgiDevice.iid(),
            [
                0xfa, 0x77, 0xec, 0x54, 0x77, 0x13, 0xe6, 0x44, 0x8c, 0x32, 0x88, 0xfd, 0x5f, 0x44,
                0xc8, 0x4c
            ]
        );
        let resource = [
            0xf3, 0x63, 0x8e, 0xdc, 0x2b, 0xd1, 0x52, 0x49, 0xb4, 0x7b, 0x5e, 0x45, 0x02, 0x6a,
            0x86, 0x2d,
        ];
        let child = [
            0xc8, 0xe5, 0x41, 0x18, 0xb0, 0x16, 0x9b, 0x48, 0xbc, 0xc8, 0x44, 0xcf, 0xb0, 0xd5,
            0xde, 0xae,
        ];
        assert!(Interface::Buffer.supports(&resource));
        assert!(Interface::Texture2d.supports(&resource));
        assert!(!Interface::RenderTargetView.supports(&resource));
        assert!(Interface::RenderTargetView.supports(&child));
        assert!(Interface::Context.supports(&child));
        assert!(!Interface::Device.supports(&child));
    }

    #[test]
    fn public_return_type_distinctions() {
        assert!(is_void(Interface::Device, "GetImmediateContext"));
        assert!(is_void(Interface::Device, "CheckCounterInfo"));
        assert!(!is_void(Interface::Device, "GetDeviceRemovedReason"));
        assert!(is_void(Interface::Context, "Draw"));
        assert!(is_void(Interface::Context, "DrawIndexed"));
        assert!(is_void(Interface::Context, "Dispatch"));
        assert!(is_void(Interface::Context, "ClearRenderTargetView"));
        assert!(is_void(Interface::Context, "Unmap"));
        assert!(is_void(Interface::Context, "GetPredication"));
        assert!(!is_void(Interface::Context, "Map"));
        assert!(!is_void(Interface::Context, "GetData"));
        assert!(!is_void(Interface::Context, "GetResourceMinLOD"));
        assert!(!is_void(Interface::Context, "GetType"));
        assert!(is_void(Interface::Texture2d, "GetType"));
        assert!(is_void(Interface::Buffer, "GetDesc"));
        assert!(!is_void(Interface::Buffer, "GetEvictionPriority"));
        assert!(is_void(Interface::ShaderResourceView, "GetResource"));
        assert!(!is_void(Interface::DxgiDevice, "GetAdapter"));
    }
}
