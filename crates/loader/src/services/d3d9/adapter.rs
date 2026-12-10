// SPDX-License-Identifier: GPL-3.0-or-later
//! One synthetic desktop adapter with a bounded windowed, single-sample profile.
//! Public definitions: https://learn.microsoft.com/en-us/windows/win32/api/d3d9caps/ns-d3d9caps-d3dcaps9
//! https://learn.microsoft.com/en-us/windows/win32/direct3d9/d3dpresent-parameters

use super::resources::*;
use super::*;

const MODES: [[u32; 2]; 5] = [
    [640, 480],
    [800, 600],
    [1024, 768],
    [1280, 720],
    [1920, 1080],
];
const HAL: u32 = 1;

fn display_format(format: u32) -> bool {
    matches!(format, A8R8G8B8 | X8R8G8B8)
}
fn adapter(adapter: u64) -> Hr<()> {
    if adapter == 0 {
        Ok(())
    } else {
        Err(D3DERR_INVALIDCALL)
    }
}
fn hal(device_type: u64) -> Hr<()> {
    if device_type == u64::from(HAL) {
        Ok(())
    } else {
        Err(D3DERR_NOTAVAILABLE)
    }
}
fn mode(width: u32, height: u32, format: u32) -> [u8; 16] {
    let mut result = [0; 16];
    for (dst, value) in result
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip([width, height, 60, format])
    {
        *dst = value.to_le_bytes();
    }
    result
}
fn mode_ex(memory: &mut GuestMemory, out: u64, width: u32, height: u32, format: u32) -> Hr<u64> {
    if read32(memory, out)? != 24 {
        return Err(D3DERR_INVALIDCALL);
    }
    let mut result = [0; 24];
    result[..4].copy_from_slice(&24u32.to_le_bytes());
    result[4..20].copy_from_slice(&mode(width, height, format));
    result[20..].copy_from_slice(&1u32.to_le_bytes()); // D3DSCANLINEORDERING_PROGRESSIVE
    put(memory, out, &result)?;
    Ok(S_OK)
}
fn mode_filter(memory: &GuestMemory, address: u64) -> Hr<Option<u32>> {
    let data = bytes(memory, address, 12)?;
    let words = data.as_chunks::<4>().0;
    if u32::from_le_bytes(words[0]) != 12 {
        return Err(D3DERR_INVALIDCALL);
    }
    let format = u32::from_le_bytes(words[1]);
    let scan = u32::from_le_bytes(words[2]);
    Ok((display_format(format) && matches!(scan, 0 | 1)).then_some(format))
}

pub(super) fn caps(memory: &mut GuestMemory, out: u64) -> Hr<u64> {
    // D3DCAPS9 contains only DWORD-sized fields, including its two shader capability substructures.
    let mut fields = [0u32; 76];
    fields[0] = HAL;
    fields[5] = 0x8000_0001; // ONE and IMMEDIATE presentation intervals
    fields[8] = 0x70 | 0x100 | 0x800 | 0x4000 | 0x20000 | 0x40000; // cull, masks, blend and independent MRT formats
    fields[9] = 0x10 | 0x0100_0000 | 0x0200_0000 | 0x0400_0000; // z, scissor and bias
    fields[10] = 0xff; // depth comparisons
    fields[11] = 0x27ff; // omit obsolete BOTH* factors
    fields[12] = 0x23ff; // omit source-alpha-saturate from destination factors
    fields[13] = 0xff; // alpha comparisons
    fields[15] = 0x0001_4804; // alpha, cubemaps, mipmaps, mipmapped cubes
    fields[16] = 0x0303_0300; // point/linear minification, magnification, mip
    fields[17] = fields[16];
    fields[19] = 0x07; // wrap, mirror, clamp
    fields[22] = MAX_DIM;
    fields[23] = MAX_DIM;
    fields[25] = MAX_DIM;
    fields[26] = MAX_DIM;
    fields[27] = 1;
    fields[28] = 1.0f32.to_bits();
    fields[34] = 0x1ff; // stencil operations and two-sided state
    fields[35] = 4; // four FVF texture coordinate sets
    // D3DTEXOPCAPS bit positions are the one-based texture operation identifiers minus one.
    fields[36] =
        (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3) | (1 << 4) | (1 << 6) | (1 << 9) | (1 << 23);
    fields[37] = 4;
    fields[38] = 4;
    fields[39] = 0x4 | 0x8 | 0x10; // vertex fog and directional/point lights
    fields[40] = 8;
    fields[44] = 1.0f32.to_bits();
    fields[45] = 5461;
    fields[46] = 16383;
    fields[47] = 8;
    fields[48] = 2048;
    fields[49] = 0xfffe_0300;
    fields[50] = 256;
    fields[51] = 0xffff_0300;
    fields[53] = 1 | 16; // stream offsets and stretch from texture surfaces
    fields[58] = 1;
    fields[59] = (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3);
    fields[60] = 4;
    fields[61] = 0x0300_0300; // point and linear stretch filters
    fields[63] = 24; // bounded dynamic flow nesting
    fields[64] = 32; // vertex shader temporary registers
    fields[65] = 4;
    fields[67] = 24;
    fields[68] = 32; // pixel shader temporary registers
    fields[69] = 4;
    fields[70] = 512;
    fields[71] = 0x0300 | 0x0300_0000 | 0x0003_0000;
    fields[72] = 65536;
    fields[73] = 65536;
    fields[74] = 4096;
    fields[75] = 4096;
    let raw: Vec<u8> = fields.into_iter().flat_map(u32::to_le_bytes).collect();
    put(memory, out, &raw)?;
    Ok(S_OK)
}

pub(super) fn parse_present(
    state: &ServicesState,
    memory: &GuestMemory,
    focus: u64,
    params_ptr: u64,
    _ex: bool,
) -> Hr<PresentParams> {
    let data = bytes(memory, params_ptr, 64)?;
    let read = |p: usize| u32::from_le_bytes(data[p..p + 4].try_into().unwrap());
    let mut width = read(0);
    let mut height = read(4);
    let mut format = read(8);
    let count = read(12);
    let multisample = read(16);
    let quality = read(20);
    let effect = read(24);
    let mut hwnd = u64::from_le_bytes(data[32..40].try_into().unwrap());
    let windowed = read(40);
    let auto = read(44);
    let depth = read(48);
    let flags = read(52);
    let refresh = read(56);
    let interval = read(60);
    if hwnd == 0 {
        hwnd = focus;
    }
    let extent = super::super::user32::dxgi_client_extent(state, hwnd).ok_or(D3DERR_INVALIDCALL)?;
    if focus != 0 && super::super::user32::dxgi_client_extent(state, focus).is_none() {
        return Err(D3DERR_INVALIDCALL);
    }
    if windowed == 0
        || count > 1
        || multisample != 0
        || quality != 0
        || !matches!(effect, 1..=3)
        || flags & !1 != 0
        || refresh != 0
        || !matches!(interval, 0 | 1 | 0x8000_0000)
    {
        return Err(D3DERR_INVALIDCALL);
    }
    // FLIP and COPY are bounded to one windowed swap target. Ex retains the same synthetic swap model.
    if width == 0 {
        width = extent[0];
    }
    if height == 0 {
        height = extent[1];
    }
    if format == 0 {
        format = X8R8G8B8;
    }
    if width == 0
        || height == 0
        || width > MAX_DIM
        || height > MAX_DIM
        || u64::from(width) * u64::from(height) > 4_194_304
        || !display_format(format)
        || auto != 0 && depth_format(depth).is_none()
    {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(PresentParams {
        width,
        height,
        format,
        hwnd,
        auto_depth: (auto != 0).then_some(depth),
        lockable_backbuffer: flags & 1 != 0,
    })
}

impl D3d9 {
    pub(super) fn adapter_method(
        &mut self,
        state: &ServicesState,
        id: u64,
        method: &str,
        args: &Win64Args,
        memory: &mut GuestMemory,
    ) -> Hr<u64> {
        // All methods other than GetAdapterCount and RegisterSoftwareDevice receive Adapter as their first argument.
        match method {
            "GetAdapterCount" => return Ok(1),
            "RegisterSoftwareDevice" => return Err(E_NOTIMPL),
            "GetAdapterModeCount" if args.rdx != 0 => return Ok(0),
            "GetAdapterModeCountEx" if args.rdx != 0 => return Ok(0),
            "GetAdapterMonitor" if args.rdx != 0 => return Ok(0),
            _ => adapter(args.rdx)?,
        }
        match method {
            "GetAdapterIdentifier" => {
                if args.r8 & !2 != 0 {
                    return Err(D3DERR_INVALIDCALL);
                }
                // D3DADAPTER_IDENTIFIER9 Win64: three fixed byte strings, version, four IDs,
                // GUID, WHQL level and final alignment padding.
                let mut data = [0u8; 1104];
                let driver = b"xenora-d3d9";
                data[..driver.len()].copy_from_slice(driver);
                let description = b"Xenora synthetic Direct3D 9 adapter";
                data[512..512 + description.len()].copy_from_slice(description);
                let name = b"\\\\.\\DISPLAY1";
                data[1024..1024 + name.len()].copy_from_slice(name);
                put(memory, args.r9, &data)?;
                Ok(S_OK)
            }
            "GetAdapterModeCount" => Ok(if display_format(args.r8 as u32) {
                MODES.len() as u64
            } else {
                0
            }),
            "EnumAdapterModes" => {
                let format = args.r8 as u32;
                let [w, h] = *MODES
                    .get(args.r9 as usize)
                    .filter(|_| display_format(format))
                    .ok_or(D3DERR_INVALIDCALL)?;
                let out = arg(args, memory, 4)?;
                put(memory, out, &mode(w, h, format))?;
                Ok(S_OK)
            }
            "GetAdapterDisplayMode" => {
                put(memory, args.r8, &mode(1920, 1080, X8R8G8B8))?;
                Ok(S_OK)
            }
            "GetAdapterModeCountEx" => Ok(if mode_filter(memory, args.r8)?.is_some() {
                MODES.len() as u64
            } else {
                0
            }),
            "EnumAdapterModesEx" => {
                let format = mode_filter(memory, args.r8)?.ok_or(D3DERR_INVALIDCALL)?;
                let [w, h] = *MODES.get(args.r9 as usize).ok_or(D3DERR_INVALIDCALL)?;
                let out = arg(args, memory, 4)?;
                mode_ex(memory, out, w, h, format)
            }
            "GetAdapterDisplayModeEx" => {
                if args.r9 != 0 && !memory.can_write(args.r9, 4) {
                    return Err(E_POINTER);
                }
                mode_ex(memory, args.r8, 1920, 1080, X8R8G8B8)?;
                if args.r9 != 0 {
                    dword(memory, args.r9, 1)?;
                } // D3DDISPLAYROTATION_IDENTITY
                Ok(S_OK)
            }
            "GetAdapterMonitor" => Ok(0x4d4f_4e49_0000_0001),
            "GetAdapterLUID" => ptr(memory, args.r8, 0x0000_0000_d3d9_0001).map(|()| S_OK),
            "GetDeviceCaps" => {
                hal(args.r8)?;
                caps(memory, args.r9)
            }
            "CheckDeviceType" => {
                hal(args.r8)?;
                let back = arg(args, memory, 4)? as u32;
                let windowed = arg(args, memory, 5)? != 0;
                if display_format(args.r9 as u32) && (display_format(back) || windowed && back == 0)
                {
                    Ok(S_OK)
                } else {
                    Err(D3DERR_NOTAVAILABLE)
                }
            }
            "CheckDepthStencilMatch" => {
                hal(args.r8)?;
                let rt = arg(args, memory, 4)? as u32;
                let depth = arg(args, memory, 5)? as u32;
                if display_format(args.r9 as u32)
                    && color_format(rt).is_some()
                    && depth_format(depth).is_some()
                {
                    Ok(S_OK)
                } else {
                    Err(D3DERR_NOTAVAILABLE)
                }
            }
            "CheckDeviceFormatConversion" => {
                hal(args.r8)?;
                if color_format(args.r9 as u32).is_some()
                    && color_format(arg(args, memory, 4)? as u32).is_some()
                {
                    Ok(S_OK)
                } else {
                    Err(D3DERR_NOTAVAILABLE)
                }
            }
            "CheckDeviceMultiSampleType" => {
                hal(args.r8)?;
                let format = args.r9 as u32;
                let samples = arg(args, memory, 5)?;
                let out = arg(args, memory, 6)?;
                if samples != 0 || color_format(format).is_none() && depth_format(format).is_none()
                {
                    return Err(D3DERR_NOTAVAILABLE);
                }
                if out != 0 {
                    dword(memory, out, 1)?;
                }
                Ok(S_OK)
            }
            "CheckDeviceFormat" => {
                hal(args.r8)?;
                if !display_format(args.r9 as u32) {
                    return Err(D3DERR_NOTAVAILABLE);
                }
                let usage = arg(args, memory, 4)? as u32;
                let resource = arg(args, memory, 5)? as u32;
                let format = arg(args, memory, 6)? as u32;
                let supported = match resource {
                    1 => match usage {
                        0 | RENDERTARGET => color_format(format).is_some(),
                        DEPTHSTENCIL => depth_format(format).is_some(),
                        _ => false,
                    },
                    3 | 5 => match usage {
                        0 | DYNAMIC | 0x1000_0000 => texture_format(format),
                        RENDERTARGET => color_format(format).is_some(),
                        _ => false,
                    },
                    7 => usage & !(WRITEONLY | DYNAMIC) == 0 && matches!(format, INDEX16 | INDEX32),
                    _ => false,
                };
                if supported {
                    Ok(S_OK)
                } else {
                    Err(D3DERR_NOTAVAILABLE)
                }
            }
            "CreateDevice" | "CreateDeviceEx" => {
                hal(args.r8)?;
                let ex = method == "CreateDeviceEx";
                let behavior = arg(args, memory, 4)? as u32;
                let params = arg(args, memory, 5)?;
                if ex && arg(args, memory, 6)? != 0 {
                    return Err(D3DERR_INVALIDCALL);
                }
                let out = arg(args, memory, if ex { 7 } else { 6 })?;
                self.create_device(
                    state,
                    memory,
                    CreateDeviceRequest {
                        adapter: id,
                        ex,
                        focus: args.r9,
                        behavior,
                        params,
                        out,
                    },
                )
            }
            _ => Err(E_NOTIMPL),
        }
    }
}
