// SPDX-License-Identifier: GPL-3.0-or-later

//! Registry-level GDI tests on the guest Win64 ABI. Expected DIB scanlines,
//! region membership, ROP3 truth tables, and font measurements are derived
//! from the documented layouts and the original font fixture.

use std::sync::Arc;
use xenora_loader::cpu::CpuState;
use xenora_loader::imports::{ImportRegistry, Win64Args};
use xenora_loader::memory::{GuestMemory, MemoryPermissions};
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};

const INPUT: u64 = 0x20_0000;
const OUTPUT: u64 = 0x21_0000;
const RSP: u64 = 0x8000;
const RED: u64 = 0x0000ff;
const BLUE: u64 = 0xff0000;

struct Harness {
    registry: ImportRegistry,
    cpu: CpuState,
    memory: GuestMemory,
}

impl Harness {
    fn new() -> Self {
        let mut registry = ImportRegistry::new();
        register_standard_services(
            &mut registry,
            Arc::new(ServicesState::new(Arc::new(MockClock::new(0)))),
        );
        let mut memory = GuestMemory::new();
        memory
            .map_region(INPUT, 0x20000, MemoryPermissions::READ_WRITE)
            .unwrap();
        memory
            .map_region(0x7000, 0x2000, MemoryPermissions::READ_WRITE)
            .unwrap();
        Self {
            registry,
            cpu: CpuState::new(0x1000, RSP),
            memory,
        }
    }

    fn call(&mut self, name: &str, args: &[u64]) -> u64 {
        let mut registers = [0; 4];
        for (slot, value) in registers.iter_mut().zip(args) {
            *slot = *value;
        }
        for (index, value) in args.iter().skip(4).enumerate() {
            self.memory
                .write_u64(RSP + 0x28 + index as u64 * 8, *value)
                .unwrap();
        }
        let [rcx, rdx, r8, r9] = registers;
        let desc = self
            .registry
            .binding("gdi32.dll", name)
            .unwrap_or_else(|| panic!("{name} not registered"));
        (desc.handler)(
            &Win64Args {
                rcx,
                rdx,
                r8,
                r9,
                rsp: RSP,
            },
            &mut self.cpu,
            &mut self.memory,
        )
        .unwrap_or_else(|reason| panic!("{name}: {reason:?}"))
    }

    fn write(&mut self, address: u64, bytes: &[u8]) {
        self.memory.write_bytes(address, bytes).unwrap();
    }

    fn read(&self, address: u64, size: usize) -> Vec<u8> {
        let mut bytes = vec![0; size];
        self.memory.read_bytes(address, &mut bytes).unwrap();
        bytes
    }

    fn write_words(&mut self, address: u64, words: &[i32]) {
        self.write(
            address,
            &words
                .iter()
                .flat_map(|n| n.to_le_bytes())
                .collect::<Vec<_>>(),
        );
    }

    fn words(&self, address: u64, count: usize) -> Vec<i32> {
        self.read(address, count * 4)
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| i32::from_le_bytes(*word))
            .collect()
    }

    fn nonzero(&mut self, name: &str, args: &[u64]) -> u64 {
        let handle = self.call(name, args);
        assert_ne!(handle, 0, "{name}");
        handle
    }

    fn dc(&mut self) -> u64 {
        self.nonzero("CreateCompatibleDC", &[0])
    }

    fn bitmap(&mut self, dc: u64, width: u64, height: u64) -> (u64, u64) {
        let bitmap = self.nonzero("CreateBitmap", &[width, height, 1, 32, 0]);
        let old = self.nonzero("SelectObject", &[dc, bitmap]);
        (bitmap, old)
    }
}

fn guest_i32(value: i32) -> u64 {
    u64::from(value as u32)
}

#[test]
fn gdi_objects_and_dc_state() {
    let mut h = Harness::new();
    let dc = h.dc();
    let another = h.dc();
    assert_eq!(h.call("GetObjectType", &[dc]), 10); // OBJ_MEMDC
    let white = h.nonzero("GetStockObject", &[0]);
    let black = h.nonzero("GetStockObject", &[7]);
    let stock_font = h.nonzero("GetStockObject", &[13]);
    assert_eq!(h.call("GetObjectType", &[white]), 2);
    assert_eq!(h.call("GetObjectType", &[black]), 1);
    assert_eq!(h.call("GetObjectType", &[stock_font]), 6);
    assert_eq!(h.call("GetCurrentObject", &[dc, 2]), white);
    assert_eq!(h.call("GetCurrentObject", &[dc, 1]), black);
    assert_eq!(h.call("GetCurrentObject", &[dc, 6]), stock_font);
    assert_eq!(h.call("GetStockObject", &[1000]), 0);

    h.write(INPUT, b"DISPLAY\0");
    let display = h.nonzero("CreateDCA", &[INPUT, 0, 0, 0]);
    assert_eq!(h.call("GetObjectType", &[display]), 3); // OBJ_DC
    assert_eq!(h.call("GetDeviceCaps", &[display, 88]), 96); // LOGPIXELSX
    assert_eq!(h.call("DeleteDC", &[display]), 1);

    let red = h.nonzero("CreateSolidBrush", &[RED]);
    let hatch = h.nonzero("CreateHatchBrush", &[4, BLUE]); // HS_CROSS
    let pen = h.nonzero("CreatePen", &[1, 1, BLUE]); // PS_DASH
    assert_eq!(h.call("GetObjectW", &[red, 0, 0]), 16); // Win64 LOGBRUSH
    assert_eq!(h.call("GetObjectA", &[red, 16, OUTPUT]), 16);
    assert_eq!(h.words(OUTPUT, 4), [0, RED as i32, 0, 0]);
    assert_eq!(h.call("GetObjectW", &[hatch, 16, OUTPUT]), 16);
    assert_eq!(h.words(OUTPUT, 4), [2, BLUE as i32, 4, 0]);
    assert_eq!(h.call("GetObjectA", &[pen, 16, OUTPUT]), 16); // LOGPEN
    assert_eq!(h.words(OUTPUT, 4), [1, 1, 0, BLUE as i32]);
    h.write_words(INPUT, &[0, BLUE as i32, 0, 0]); // solid LOGBRUSH
    let geometric = h.nonzero("ExtCreatePen", &[0x12200, 3, INPUT, 0, 0]);
    assert_eq!(h.call("GetObjectType", &[geometric]), 11);
    assert_eq!(h.call("GetObjectW", &[geometric, 32, OUTPUT]), 32);
    assert_eq!(h.words(OUTPUT, 8), [0x12200, 3, 0, BLUE as i32, 0, 0, 0, 0]);

    // Save levels protect objects even when no longer selected live.
    assert_eq!(h.call("SelectObject", &[dc, red]), white);
    assert_eq!(h.call("SelectObject", &[dc, pen]), black);
    assert_eq!(h.call("SaveDC", &[dc]), 1);
    assert_eq!(h.call("SelectObject", &[dc, white]), red);
    assert_eq!(h.call("SelectObject", &[dc, black]), pen);
    assert_eq!(h.call("SaveDC", &[dc]), 2);
    assert_eq!(h.call("SelectObject", &[dc, hatch]), white);
    assert_eq!(h.call("RestoreDC", &[dc, guest_i32(-1)]), 1);
    assert_eq!(h.call("GetCurrentObject", &[dc, 2]), white);
    assert_eq!(h.call("DeleteObject", &[red]), 0);
    assert_eq!(h.call("DeleteObject", &[pen]), 0);
    assert_eq!(h.call("RestoreDC", &[dc, 1]), 1);
    assert_eq!(h.call("GetCurrentObject", &[dc, 2]), red);
    assert_eq!(h.call("GetCurrentObject", &[dc, 1]), pen);
    assert_eq!(h.call("RestoreDC", &[dc, 1]), 0);
    assert_eq!(h.call("DeleteObject", &[red]), 0);
    assert_eq!(h.call("SelectObject", &[dc, white]), red);
    assert_eq!(h.call("SelectObject", &[dc, black]), pen);
    assert_eq!(h.call("DeleteObject", &[red]), 1);
    assert_eq!(h.call("DeleteObject", &[pen]), 1);
    assert_eq!(h.call("GetObjectType", &[red]), 0);
    assert_eq!(h.call("DeleteObject", &[geometric]), 1);
    assert_eq!(h.call("DeleteObject", &[hatch]), 1);

    // A bitmap cannot be selected by a second DC while referenced by a saved state.
    let (bitmap, default_bitmap) = h.bitmap(dc, 64, 40);
    assert_eq!(h.call("GetObjectType", &[bitmap]), 7);
    assert_eq!(h.call("GetObjectW", &[bitmap, 32, OUTPUT]), 32);
    assert_eq!(h.words(OUTPUT, 4), [0, 64, 40, 256]);
    assert_eq!(h.call("SaveDC", &[dc]), 1);
    assert_eq!(h.call("SelectObject", &[dc, default_bitmap]), bitmap);
    assert_eq!(h.call("SelectObject", &[another, bitmap]), 0);
    assert_eq!(h.call("DeleteObject", &[bitmap]), 0);
    assert_eq!(h.call("RestoreDC", &[dc, 1]), 1);
    assert_eq!(h.call("GetCurrentObject", &[dc, 7]), bitmap);

    // Anisotropic mapping: viewport = origin + (point - origin) * scale.
    assert_eq!(h.call("SaveDC", &[dc]), 1);
    assert_eq!(h.call("SetMapMode", &[dc, 8]), 1);
    assert_eq!(h.call("SetWindowExtEx", &[dc, 2, 3, OUTPUT]), 1);
    assert_eq!(h.words(OUTPUT, 2), [1, 1]);
    assert_eq!(h.call("SetViewportExtEx", &[dc, 4, 6, OUTPUT]), 1);
    assert_eq!(h.words(OUTPUT, 2), [1, 1]);
    assert_eq!(h.call("SetWindowOrgEx", &[dc, 1, 2, OUTPUT]), 1);
    assert_eq!(h.words(OUTPUT, 2), [0, 0]);
    assert_eq!(h.call("SetViewportOrgEx", &[dc, 3, 4, OUTPUT]), 1);
    assert_eq!(h.words(OUTPUT, 2), [0, 0]);
    assert_eq!(h.call("SetPixel", &[dc, 2, 3, RED]), RED);
    assert_eq!(h.call("RestoreDC", &[dc, 1]), 1);
    assert_eq!(h.call("GetPixel", &[dc, 5, 6]), RED);

    // Original fixture units: UPEM=1000, ascent=800, descent=-200,
    // advance(A)=700, advance(space)=400. Height -20 is a 20px em.
    let family = "Xenora Synthetic Test";
    let mut font_a = [0u8; 60];
    font_a[..4].copy_from_slice(&(-20i32).to_le_bytes());
    font_a[16..20].copy_from_slice(&400i32.to_le_bytes());
    font_a[23] = 1; // DEFAULT_CHARSET
    font_a[28..28 + family.len()].copy_from_slice(family.as_bytes());
    h.write(INPUT, &font_a);
    let font = h.nonzero("CreateFontIndirectA", &[INPUT]);
    assert_eq!(h.call("GetObjectType", &[font]), 6);
    assert_eq!(h.call("GetObjectA", &[font, 60, OUTPUT]), 60);
    assert_eq!(h.read(OUTPUT, 60), font_a);
    assert_eq!(h.call("GetObjectW", &[font, 92, OUTPUT]), 92);
    let mut font_w = [0u8; 92];
    font_w[..28].copy_from_slice(&font_a[..28]);
    for (index, word) in family.encode_utf16().enumerate() {
        font_w[28 + index * 2..30 + index * 2].copy_from_slice(&word.to_le_bytes());
    }
    assert_eq!(h.read(OUTPUT, 92), font_w);
    assert_eq!(h.call("SelectObject", &[dc, font]), stock_font);
    assert_eq!(h.call("GetTextMetricsW", &[dc, OUTPUT]), 1);
    assert_eq!(h.words(OUTPUT, 5), [20, 16, 4, 0, 4]);
    assert_eq!(h.call("GetTextMetricsA", &[dc, OUTPUT]), 1);
    assert_eq!(h.words(OUTPUT, 5), [20, 16, 4, 0, 4]);
    h.write(INPUT, &[b'A', 0, b' ', 0]);
    assert_eq!(h.call("GetTextExtentPoint32W", &[dc, INPUT, 2, OUTPUT]), 1);
    assert_eq!(h.words(OUTPUT, 2), [22, 20]);
    h.write(INPUT, b"A ");
    assert_eq!(h.call("GetTextExtentPoint32A", &[dc, INPUT, 2, OUTPUT]), 1);
    assert_eq!(h.words(OUTPUT, 2), [22, 20]);

    // MAT2 identity, FIXED uses low fractional word and high integer word.
    h.write_words(INPUT, &[0x10000, 0, 0, 0x10000]);
    assert_eq!(
        h.call(
            "GetGlyphOutlineW",
            &[dc, u64::from(b'A'), 0, OUTPUT, 0, 0, INPUT]
        ),
        0
    );
    // The authored A has grid x=[100,600], y=[0,700] in font units.
    assert_eq!(h.words(OUTPUT, 4), [10, 14, 2, 14]);
    assert_eq!(h.read(OUTPUT + 16, 4), [14, 0, 0, 0]);
    let glyph_bytes = h.call(
        "GetGlyphOutlineW",
        &[dc, u64::from(b'A'), 1, OUTPUT, 0, 0, INPUT],
    );
    assert_eq!(glyph_bytes, 56); // 14 rows, each DWORD aligned
    assert_eq!(
        h.call(
            "GetGlyphOutlineW",
            &[dc, u64::from(b'A'), 1, OUTPUT, 56, OUTPUT + 0x100, INPUT]
        ),
        56
    );
    assert_eq!(h.read(OUTPUT + 0x100, 4), [0x3f, 0, 0, 0]); // .###. at 2px per cell
    assert_eq!(h.read(OUTPUT + 0x100 + 13 * 4, 4), [0xc0, 0xc0, 0, 0]); // #...#

    assert_eq!(h.call("PatBlt", &[dc, 0, 0, 64, 40, 0x00ff0062]), 1); // WHITENESS
    assert_eq!(h.call("SetBkMode", &[dc, 1]), 2); // TRANSPARENT
    h.write(INPUT, &[b'A', 0]);
    assert_eq!(h.call("TextOutW", &[dc, 2, 3, INPUT, 1]), 1);
    // Top alignment gives baseline y=19; glyph begins at x=4, y=5.
    assert_eq!(h.call("GetPixel", &[dc, 6, 5]), 0);
    assert_eq!(h.call("GetPixel", &[dc, 4, 5]), 0xffffff);
    assert_eq!(h.call("DeleteObject", &[font]), 0);
    assert_eq!(h.call("SelectObject", &[dc, stock_font]), font);
    assert_eq!(h.call("DeleteObject", &[font]), 1);

    // A directed cosmetic line includes its starting pixel and excludes its end.
    assert_eq!(h.call("PatBlt", &[dc, 0, 0, 64, 40, 0x00ff0062]), 1);
    assert_eq!(h.call("MoveToEx", &[dc, 5, 4, 0]), 1);
    assert_eq!(h.call("LineTo", &[dc, 1, 4]), 1);
    assert_eq!(h.call("GetPixel", &[dc, 5, 4]), 0);
    assert_eq!(h.call("GetPixel", &[dc, 2, 4]), 0);
    assert_eq!(h.call("GetPixel", &[dc, 1, 4]), 0xffffff);
    // Independent curve samples: at t=1/2 the cubic reaches (6,2.5).
    let black_brush = h.nonzero("GetStockObject", &[4]);
    let white_brush = h.nonzero("SelectObject", &[dc, black_brush]);
    assert_eq!(h.call("BeginPath", &[dc]), 1);
    assert_eq!(h.call("MoveToEx", &[dc, 0, 10, 0]), 1);
    h.write_words(INPUT, &[0, 0, 12, 0, 12, 10]);
    assert_eq!(h.call("PolyBezierTo", &[dc, INPUT, 3]), 1);
    assert_eq!(h.call("EndPath", &[dc]), 1);
    assert_eq!(h.call("FillPath", &[dc]), 1);
    assert_eq!(h.call("GetPixel", &[dc, 6, 5]), 0);
    assert_eq!(h.call("GetPixel", &[dc, 6, 1]), 0xffffff);
    assert_eq!(h.call("SelectObject", &[dc, white_brush]), black_brush);
    assert_eq!(h.call("PatBlt", &[dc, 0, 0, 64, 40, 0x00ff0062]), 1);
    // StrokeAndFillPath closes an open figure before drawing its outline.
    assert_eq!(h.call("BeginPath", &[dc]), 1);
    assert_eq!(h.call("MoveToEx", &[dc, 5, 8, 0]), 1);
    assert_eq!(h.call("LineTo", &[dc, 10, 8]), 1);
    assert_eq!(h.call("LineTo", &[dc, 10, 13]), 1);
    assert_eq!(h.call("EndPath", &[dc]), 1);
    assert_eq!(h.call("StrokeAndFillPath", &[dc]), 1);
    assert_eq!(h.call("GetPixel", &[dc, 7, 10]), 0);

    // Once deselected from the first DC, a second DC may own the bitmap.
    assert_eq!(h.call("SelectObject", &[dc, default_bitmap]), bitmap);
    assert_eq!(h.call("SelectObject", &[another, bitmap]), default_bitmap);
    assert_eq!(h.call("DeleteDC", &[another]), 1);
    assert_eq!(h.call("DeleteObject", &[bitmap]), 1);
    assert_eq!(h.call("DeleteDC", &[dc]), 1);
    assert_eq!(h.call("GetObjectType", &[dc]), 0);
}

/// Two explicit 3-pixel scanlines (red/blue/red and blue/red/blue).
/// Positive red and blue COLORREFs have no shared nonzero channel.
fn dib_rows(bits: u16) -> (Vec<u8>, Vec<u8>) {
    match bits {
        1 => (vec![0xa0, 0, 0, 0], vec![0x40, 0, 0, 0]),
        4 => (vec![0x10, 0x10, 0, 0], vec![0x01, 0, 0, 0]),
        8 => (vec![1, 0, 1, 0], vec![0, 1, 0, 0]),
        16 => (
            vec![0, 0x7c, 0x1f, 0, 0, 0x7c, 0, 0],
            vec![0x1f, 0, 0, 0x7c, 0x1f, 0, 0, 0],
        ),
        24 => (
            vec![0, 0, 0xff, 0xff, 0, 0, 0, 0, 0xff, 0, 0, 0],
            vec![0xff, 0, 0, 0, 0, 0xff, 0xff, 0, 0, 0, 0, 0],
        ),
        32 => (
            vec![0, 0, 0xff, 0, 0xff, 0, 0, 0, 0, 0, 0xff, 0],
            vec![0xff, 0, 0, 0, 0, 0, 0xff, 0, 0xff, 0, 0, 0],
        ),
        _ => unreachable!(),
    }
}

fn dib_info(bits: u16, top_down: bool) -> Vec<u8> {
    let mut info = vec![0; 40];
    info[..4].copy_from_slice(&40u32.to_le_bytes());
    info[4..8].copy_from_slice(&3i32.to_le_bytes());
    let height = if top_down { -2i32 } else { 2 };
    info[8..12].copy_from_slice(&height.to_le_bytes());
    info[12..14].copy_from_slice(&1u16.to_le_bytes());
    info[14..16].copy_from_slice(&bits.to_le_bytes());
    if bits <= 8 {
        info[32..36].copy_from_slice(&2u32.to_le_bytes());
        // RGBQUAD is blue, green, red, reserved.
        info.extend([0xff, 0, 0, 0, 0, 0, 0xff, 0]);
    }
    info
}

/// The high ROP3 byte is a truth table indexed by P, S, D bits.
fn rop3(code: u32, pattern: u32, src: u32, dst: u32) -> u64 {
    let table = (code >> 16) & 0xff;
    let mut value = 0;
    for bit in 0..24 {
        let index = (((pattern >> bit) & 1) << 2) | (((src >> bit) & 1) << 1) | ((dst >> bit) & 1);
        value |= ((table >> index) & 1) << bit;
    }
    u64::from(value)
}

#[test]
fn gdi_regions_and_dibs() {
    let mut h = Harness::new();
    let a = h.nonzero("CreateRectRgn", &[0, 0, 4, 3]);
    let b = h.nonzero("CreateRectRgn", &[2, 1, 6, 4]);
    let result = h.nonzero("CreateRectRgn", &[0, 0, 0, 0]);
    for mode in [1, 2, 3, 4, 5] {
        assert_ne!(h.call("CombineRgn", &[result, a, b, mode]), 0);
        for y in -1..=5 {
            for x in -1..=7 {
                let in_a = (0..4).contains(&x) && (0..3).contains(&y);
                let in_b = (2..6).contains(&x) && (1..4).contains(&y);
                let expected = match mode {
                    1 => in_a && in_b,
                    2 => in_a || in_b,
                    3 => in_a ^ in_b,
                    4 => in_a && !in_b,
                    5 => in_a,
                    _ => unreachable!(),
                };
                assert_eq!(
                    h.call("PtInRegion", &[result, guest_i32(x), guest_i32(y)]),
                    u64::from(expected),
                    "mode {mode}, ({x},{y})"
                );
            }
        }
    }
    assert_eq!(h.call("EqualRgn", &[result, a]), 1);
    assert_eq!(h.call("CombineRgn", &[result, a, b, 2]), 3); // COMPLEXREGION
    assert_eq!(h.call("GetRgnBox", &[result, OUTPUT]), 3);
    assert_eq!(h.words(OUTPUT, 4), [0, 0, 6, 4]);
    // The union decomposes into three nonoverlapping horizontal bands.
    assert_eq!(h.call("GetRegionData", &[result, 0, 0]), 80);
    assert_eq!(h.call("GetRegionData", &[result, 80, OUTPUT]), 80);
    assert_eq!(
        h.words(OUTPUT, 20),
        [32, 1, 3, 48, 0, 0, 6, 4, 0, 0, 4, 1, 0, 1, 6, 3, 2, 3, 6, 4,]
    );
    h.write_words(INPUT, &[6, 0, 8, 4]);
    assert_eq!(h.call("RectInRegion", &[result, INPUT]), 0);
    h.write_words(INPUT, &[5, 2, 8, 4]);
    assert_eq!(h.call("RectInRegion", &[result, INPUT]), 1);
    assert_eq!(h.call("OffsetRgn", &[result, guest_i32(-2), 3]), 3);
    assert_eq!(h.call("GetRgnBox", &[result, OUTPUT]), 3);
    assert_eq!(h.words(OUTPUT, 4), [-2, 3, 4, 7]);

    let dc = h.dc();
    assert_eq!(h.call("SelectObject", &[0, a]), u64::MAX);
    // Invalid descriptors clear the caller's bits pointer before failing.
    h.write_words(INPUT, &[1, 0, 0, 0]);
    h.write_words(OUTPUT, &[123, 456]);
    assert_eq!(h.call("CreateDIBSection", &[dc, INPUT, 0, OUTPUT, 0, 0]), 0);
    assert_eq!(h.memory.read_u64(OUTPUT).unwrap(), 0);
    let mono = h.nonzero("CreateBitmap", &[2, 2, 1, 1, 0]);
    let default = h.nonzero("SelectObject", &[dc, mono]);
    assert_eq!(h.call("SetPixel", &[dc, 0, 0, RED]), 0);
    assert_eq!(h.call("GetPixel", &[dc, 0, 0]), 0);
    assert_eq!(h.call("SetPixel", &[dc, 0, 0, 0xffffff]), 0xffffff);
    let colordc = h.dc();
    let (color_bitmap, color_default) = h.bitmap(colordc, 2, 2);
    assert_eq!(h.call("SetTextColor", &[colordc, RED]), 0);
    assert_eq!(h.call("SetBkColor", &[colordc, BLUE]), 0xffffff);
    assert_eq!(
        h.call("BitBlt", &[colordc, 0, 0, 2, 2, dc, 0, 0, 0x00cc0020]),
        1
    );
    assert_eq!(h.call("GetPixel", &[colordc, 0, 0]), BLUE);
    assert_eq!(h.call("GetPixel", &[colordc, 1, 0]), RED);
    assert_eq!(
        h.call("BitBlt", &[dc, 0, 0, 2, 2, colordc, 0, 0, 0x00cc0020]),
        1
    );
    assert_eq!(h.call("GetPixel", &[dc, 0, 0]), 0xffffff);
    assert_eq!(h.call("GetPixel", &[dc, 1, 0]), 0);
    let pattern = h.nonzero("CreatePatternBrush", &[mono]);
    let previous = h.nonzero("SelectObject", &[colordc, pattern]);
    assert_eq!(h.call("PatBlt", &[colordc, 0, 0, 2, 2, 0x00f00021]), 1);
    assert_eq!(h.call("GetPixel", &[colordc, 0, 0]), BLUE);
    assert_eq!(h.call("GetPixel", &[colordc, 1, 0]), RED);
    assert_eq!(h.call("SelectObject", &[colordc, previous]), pattern);
    assert_eq!(h.call("DeleteObject", &[pattern]), 1);
    assert_eq!(
        h.call("SelectObject", &[colordc, color_default]),
        color_bitmap
    );
    assert_eq!(h.call("DeleteObject", &[color_bitmap]), 1);
    assert_eq!(h.call("DeleteDC", &[colordc]), 1);
    assert_eq!(h.call("SelectObject", &[dc, default]), mono);
    assert_eq!(h.call("DeleteObject", &[mono]), 1);
    // A DIB section shares its bytes with guest memory, with DWORD scanline
    // padding and orientation determined independently by biHeight.
    for (bits, top_down) in [
        (1, false),
        (4, true),
        (8, false),
        (16, true),
        (24, false),
        (32, true),
    ] {
        let info = dib_info(bits, top_down);
        h.write(INPUT, &info);
        let bitmap = h.nonzero("CreateDIBSection", &[dc, INPUT, 0, OUTPUT, 0, 0]);
        let mapped = h.memory.read_u64(OUTPUT).unwrap();
        assert_ne!(mapped, 0);
        let (top, bottom) = dib_rows(bits);
        let stride = top.len();
        let packed = if top_down {
            [top, bottom].concat()
        } else {
            [bottom, top].concat()
        };
        h.write(mapped, &packed);
        assert_eq!(h.call("GetObjectW", &[bitmap, 104, OUTPUT]), 104);
        assert_eq!(h.words(OUTPUT, 4), [0, 3, 2, stride as i32]);
        assert_eq!(h.memory.read_u16(OUTPUT + 18).unwrap(), bits);
        assert_eq!(h.memory.read_u64(OUTPUT + 24).unwrap(), mapped);
        assert_eq!(
            h.words(OUTPUT + 32, 3),
            [40, 3, if top_down { -2 } else { 2 }]
        );
        let old = h.nonzero("SelectObject", &[dc, bitmap]);
        for y in 0..2 {
            for x in 0..3 {
                let expected = if (x + y) % 2 == 0 { RED } else { BLUE };
                assert_eq!(
                    h.call("GetPixel", &[dc, x, y]),
                    expected,
                    "{bits}bpp ({x},{y})"
                );
            }
        }
        if bits == 1 {
            let last = mapped + if top_down { 0 } else { stride as u64 };
            h.write(last + 1, &[0x7b, 0x8c, 0x9d]);
            assert_eq!(h.call("SetPixel", &[dc, 0, 0, 0x000001fe]), RED);
            assert_eq!(h.call("GetPixel", &[dc, 0, 0]), RED);
            assert_eq!(h.read(last + 1, 3), [0x7b, 0x8c, 0x9d]);
            h.write(last + 1, &[0, 0, 0]);
        }
        // GetDIBits requires a bitmap deselected from the device context.
        assert_eq!(
            h.call("GetDIBits", &[dc, bitmap, 0, 2, OUTPUT + 0x100, INPUT, 0]),
            0
        );
        assert_eq!(h.call("SelectObject", &[dc, old]), bitmap);
        h.write(INPUT, &info);
        assert_eq!(
            h.call("GetDIBits", &[dc, bitmap, 0, 2, OUTPUT + 0x100, INPUT, 0]),
            2
        );
        assert_eq!(h.read(OUTPUT + 0x100, packed.len()), packed, "{bits}bpp");
        assert_eq!(h.call("DeleteObject", &[bitmap]), 1);
        assert!(h.memory.read_u8(mapped).is_err());
    }

    // The RLE8 absolute-mode records are in bottom-up scan order.
    let mut rle_info = dib_info(8, false);
    let rle = [0, 3, 0, 1, 0, 0, 0, 0, 0, 3, 1, 0, 1, 0, 0, 0, 0, 1];
    rle_info[16..20].copy_from_slice(&1u32.to_le_bytes());
    rle_info[20..24].copy_from_slice(&(rle.len() as u32).to_le_bytes());
    h.write(INPUT, &rle_info);
    h.write(OUTPUT + 0x100, &rle);
    let bitmap = h.nonzero("CreateBitmap", &[3, 2, 1, 32, 0]);
    assert_eq!(
        h.call("SetDIBits", &[dc, bitmap, 0, 2, OUTPUT + 0x100, INPUT, 0]),
        2
    );
    let original = h.nonzero("SelectObject", &[dc, bitmap]);
    for y in 0..2 {
        for x in 0..3 {
            assert_eq!(
                h.call("GetPixel", &[dc, x, y]),
                if (x + y) % 2 == 0 { RED } else { BLUE }
            );
        }
    }
    assert_eq!(h.call("PatBlt", &[dc, 0, 0, 3, 2, 0x00000042]), 1);
    assert_eq!(
        h.call(
            "SetDIBitsToDevice",
            &[dc, 0, 0, 3, 2, 0, 0, 0, 2, OUTPUT + 0x100, INPUT, 0]
        ),
        2
    );
    for y in 0..2 {
        for x in 0..3 {
            assert_eq!(
                h.call("GetPixel", &[dc, x, y]),
                if (x + y) % 2 == 0 { RED } else { BLUE }
            );
        }
    }
    assert_eq!(h.call("SelectObject", &[dc, original]), bitmap);
    assert_eq!(h.call("DeleteObject", &[bitmap]), 1);

    // ROP3 oracle is directly the independent documented Boolean table.
    let source_dc = h.dc();
    let (source, source_old) = h.bitmap(source_dc, 2, 2);
    let (dest, dest_old) = h.bitmap(dc, 2, 2);
    let pattern = 0x0012_3456u32;
    let src = 0x005a_aa0fu32;
    let dst = 0x00c3_3cf0u32;
    let brush = h.nonzero("CreateSolidBrush", &[u64::from(pattern)]);
    let previous = h.nonzero("SelectObject", &[dc, brush]);
    assert_eq!(
        h.call("SetPixel", &[source_dc, 0, 0, u64::from(src)]),
        u64::from(src)
    );
    for code in [
        0x00000042, 0x00ff0062, 0x00cc0020, 0x00ee0086, 0x008800c6, 0x00660046, 0x00440328,
        0x00330008, 0x001100a6, 0x00c000ca, 0x00bb0226, 0x00f00021, 0x005a0049, 0x00fb0a09,
        0x00550009,
    ] {
        assert_eq!(
            h.call("SetPixel", &[dc, 0, 0, u64::from(dst)]),
            u64::from(dst)
        );
        assert_eq!(
            h.call(
                "BitBlt",
                &[dc, 0, 0, 1, 1, source_dc, 0, 0, u64::from(code)]
            ),
            1,
            "ROP {code:#x}"
        );
        assert_eq!(
            h.call("GetPixel", &[dc, 0, 0]),
            rop3(code, pattern, src, dst),
            "ROP {code:#x}"
        );
    }
    assert_eq!(h.call("SelectObject", &[dc, previous]), brush);
    assert_eq!(h.call("DeleteObject", &[brush]), 1);
    assert_eq!(h.call("SelectObject", &[dc, dest_old]), dest);
    assert_eq!(h.call("SelectObject", &[source_dc, source_old]), source);
    for object in [a, b, result, source, dest] {
        assert_eq!(h.call("DeleteObject", &[object]), 1);
    }
    assert_eq!(h.call("DeleteDC", &[dc]), 1);
    assert_eq!(h.call("DeleteDC", &[source_dc]), 1);
}
