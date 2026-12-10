// SPDX-License-Identifier: GPL-3.0-or-later
//! Typed guest ABI adapters. Arguments match the public Win64 declarations.
use super::{Op, invoke};
use crate::{cpu::ExitReason, runtime::ServiceContext};

trait GdiReturn {
    fn from_raw(value: u64) -> Self;
}
impl GdiReturn for u64 {
    fn from_raw(value: u64) -> Self {
        value
    }
}
impl GdiReturn for u32 {
    fn from_raw(value: u64) -> Self {
        value as u32
    }
}
impl GdiReturn for i32 {
    fn from_raw(value: u64) -> Self {
        value as i32
    }
}
impl GdiReturn for bool {
    fn from_raw(value: u64) -> Self {
        value != 0
    }
}

macro_rules! adapter {
    ($handler:ident, $op:ident, $($arg:ident:$ty:ty),* => $ret:ty) => {
        #[allow(clippy::too_many_arguments)] // Public Win64 ABI.
        pub(crate) fn $handler(context:&mut ServiceContext<'_>, $($arg:$ty),*) -> Result<$ret,ExitReason>{
            Ok(<$ret as GdiReturn>::from_raw(invoke(context,Op::$op,&[$($arg as u64),*])?))
        }
    };
}

adapter!(gdi_getstockobject, GetStockObject, index: i32 => u64);
adapter!(gdi_selectobject, SelectObject, hdc: u64, object: u64 => u64);
adapter!(gdi_deleteobject, DeleteObject, object: u64 => bool);
adapter!(gdi_getobjecttype, GetObjectType, object: u64 => u32);
adapter!(gdi_getcurrentobject, GetCurrentObject, hdc: u64, kind: u32 => u64);
adapter!(gdi_getobjectw, GetObjectW, object: u64, count: i32, output: u64 => i32);
adapter!(gdi_getobjecta, GetObjectA, object: u64, count: i32, output: u64 => i32);
adapter!(gdi_createcompatibledc, CreateCompatibleDc, hdc: u64 => u64);
adapter!(gdi_createdcw, CreateDcW, driver: u64, device: u64, port: u64, devmode: u64 => u64);
adapter!(gdi_createdca, CreateDcA, driver: u64, device: u64, port: u64, devmode: u64 => u64);
adapter!(gdi_deletedc, DeleteDc, hdc: u64 => bool);
adapter!(gdi_savedc, SaveDc, hdc: u64 => i32);
adapter!(gdi_restoredc, RestoreDc, hdc: u64, saved: i32 => bool);
adapter!(gdi_getdevicecaps, GetDeviceCaps, hdc: u64, index: i32 => i32);
adapter!(gdi_setbkmode, SetBkMode, hdc: u64, mode: i32 => i32);
adapter!(gdi_setbkcolor, SetBkColor, hdc: u64, color: u32 => u32);
adapter!(gdi_settextcolor, SetTextColor, hdc: u64, color: u32 => u32);
adapter!(gdi_setdcbrushcolor, SetDcBrushColor, hdc: u64, color: u32 => u32);
adapter!(gdi_setdcpencolor, SetDcPenColor, hdc: u64, color: u32 => u32);
adapter!(gdi_settextalign, SetTextAlign, hdc: u64, align: u32 => u32);
adapter!(gdi_setmapmode, SetMapMode, hdc: u64, mode: i32 => i32);
adapter!(gdi_setviewportorgex, SetViewportOrgEx, hdc: u64, x: i32, y: i32, previous: u64 => bool);
adapter!(gdi_setwindoworgex, SetWindowOrgEx, hdc: u64, x: i32, y: i32, previous: u64 => bool);
adapter!(gdi_setviewportextex, SetViewportExtEx, hdc: u64, x: i32, y: i32, previous: u64 => bool);
adapter!(gdi_setwindowextex, SetWindowExtEx, hdc: u64, x: i32, y: i32, previous: u64 => bool);
adapter!(gdi_createrectrgn, CreateRectRgn, left: i32, top: i32, right: i32, bottom: i32 => u64);
adapter!(gdi_createrectrgnindirect, CreateRectRgnIndirect, rect: u64 => u64);
adapter!(gdi_createellipticrgn, CreateEllipticRgn, left: i32, top: i32, right: i32, bottom: i32 => u64);
adapter!(gdi_createroundrectrgn, CreateRoundRectRgn, left: i32, top: i32, right: i32, bottom: i32, width: i32, height: i32 => u64);
adapter!(gdi_createpolygonrgn, CreatePolygonRgn, points: u64, count: i32, fill: i32 => u64);
adapter!(gdi_combinergn, CombineRgn, dest: u64, first: u64, second: u64, mode: i32 => i32);
adapter!(gdi_offsetrgn, OffsetRgn, region: u64, x: i32, y: i32 => i32);
adapter!(gdi_equalrgn, EqualRgn, first: u64, second: u64 => bool);
adapter!(gdi_ptinregion, PtInRegion, region: u64, x: i32, y: i32 => bool);
adapter!(gdi_rectinregion, RectInRegion, region: u64, rect: u64 => bool);
adapter!(gdi_getrgnbox, GetRgnBox, region: u64, rect: u64 => i32);
adapter!(gdi_getregiondata, GetRegionData, region: u64, count: u32, data: u64 => u32);
adapter!(gdi_selectcliprgn, SelectClipRgn, hdc: u64, region: u64 => i32);
adapter!(gdi_extselectcliprgn, ExtSelectClipRgn, hdc: u64, region: u64, mode: i32 => i32);
adapter!(gdi_intersectcliprect, IntersectClipRect, hdc: u64, left: i32, top: i32, right: i32, bottom: i32 => i32);
adapter!(gdi_excludecliprect, ExcludeClipRect, hdc: u64, left: i32, top: i32, right: i32, bottom: i32 => i32);
adapter!(gdi_getclipbox, GetClipBox, hdc: u64, rect: u64 => i32);
adapter!(gdi_setpolyfillmode, SetPolyFillMode, hdc: u64, mode: i32 => i32);
adapter!(gdi_beginpath, BeginPath, hdc: u64 => bool);
adapter!(gdi_endpath, EndPath, hdc: u64 => bool);
adapter!(gdi_abortpath, AbortPath, hdc: u64 => bool);
adapter!(gdi_closefigure, CloseFigure, hdc: u64 => bool);
adapter!(gdi_movetoex, MoveToEx, hdc: u64, x: i32, y: i32, previous: u64 => bool);
adapter!(gdi_lineto, LineTo, hdc: u64, x: i32, y: i32 => bool);
adapter!(gdi_polyline, Polyline, hdc: u64, points: u64, count: i32 => bool);
adapter!(gdi_polylineto, PolylineTo, hdc: u64, points: u64, count: u32 => bool);
adapter!(gdi_polybezier, PolyBezier, hdc: u64, points: u64, count: u32 => bool);
adapter!(gdi_polybezierto, PolyBezierTo, hdc: u64, points: u64, count: u32 => bool);
adapter!(gdi_fillpath, FillPath, hdc: u64 => bool);
adapter!(gdi_strokepath, StrokePath, hdc: u64 => bool);
adapter!(gdi_strokeandfillpath, StrokeAndFillPath, hdc: u64 => bool);
adapter!(gdi_pathtoregion, PathToRegion, hdc: u64 => u64);
adapter!(gdi_createbitmap, CreateBitmap, width: i32, height: i32, planes: u32, bits_per_pixel: u32, bits: u64 => u64);
adapter!(gdi_createcompatiblebitmap, CreateCompatibleBitmap, hdc: u64, width: i32, height: i32 => u64);
adapter!(gdi_createdibsection, CreateDibSection, hdc: u64, info: u64, usage: u32, bits_out: u64, section: u64, offset: u32 => u64);
adapter!(gdi_getdibits, GetDibits, hdc: u64, bitmap: u64, start: u32, lines: u32, bits: u64, info: u64, usage: u32 => i32);
adapter!(gdi_setdibits, SetDibits, hdc: u64, bitmap: u64, start: u32, lines: u32, bits: u64, info: u64, usage: u32 => i32);
adapter!(gdi_setdibitstodevice, SetDibitsToDevice, hdc: u64, x: i32, y: i32, width: u32, height: u32, source_x: i32, source_y: i32, start: u32, lines: u32, bits: u64, info: u64, usage: u32 => i32);
adapter!(gdi_stretchdibits, StretchDibits, hdc: u64, x: i32, y: i32, width: i32, height: i32, source_x: i32, source_y: i32, source_width: i32, source_height: i32, bits: u64, info: u64, usage: u32, rop: u32 => i32);
adapter!(gdi_bitblt, BitBlt, hdc: u64, x: i32, y: i32, width: i32, height: i32, source: u64, source_x: i32, source_y: i32, rop: u32 => bool);
adapter!(gdi_patblt, PatBlt, hdc: u64, x: i32, y: i32, width: i32, height: i32, rop: u32 => bool);
adapter!(gdi_stretchblt, StretchBlt, hdc: u64, x: i32, y: i32, width: i32, height: i32, source: u64, source_x: i32, source_y: i32, source_width: i32, source_height: i32, rop: u32 => bool);
adapter!(gdi_transparentblt, TransparentBlt, hdc: u64, x: i32, y: i32, width: i32, height: i32, source: u64, source_x: i32, source_y: i32, source_width: i32, source_height: i32, transparent: u32 => bool);
adapter!(gdi_alphablend, AlphaBlend, hdc: u64, x: i32, y: i32, width: i32, height: i32, source: u64, source_x: i32, source_y: i32, source_width: i32, source_height: i32, blend: u32 => bool);
adapter!(gdi_setstretchbltmode, SetStretchBltMode, hdc: u64, mode: i32 => i32);
adapter!(gdi_setpixel, SetPixel, hdc: u64, x: i32, y: i32, color: u32 => u32);
adapter!(gdi_getpixel, GetPixel, hdc: u64, x: i32, y: i32 => u32);
adapter!(gdi_rectangle, Rectangle, hdc: u64, left: i32, top: i32, right: i32, bottom: i32 => bool);
adapter!(gdi_roundrect, RoundRect, hdc: u64, left: i32, top: i32, right: i32, bottom: i32, width: i32, height: i32 => bool);
adapter!(gdi_ellipse, Ellipse, hdc: u64, left: i32, top: i32, right: i32, bottom: i32 => bool);
adapter!(gdi_polygon, Polygon, hdc: u64, points: u64, count: i32 => bool);
adapter!(gdi_polypolygon, PolyPolygon, hdc: u64, points: u64, counts: u64, polygons: i32 => bool);
adapter!(gdi_fillrgn, FillRgn, hdc: u64, region: u64, brush: u64 => bool);
adapter!(gdi_framergn, FrameRgn, hdc: u64, region: u64, brush: u64, width: i32, height: i32 => bool);
adapter!(gdi_invertrgn, InvertRgn, hdc: u64, region: u64 => bool);
adapter!(gdi_createsolidbrush, CreateSolidBrush, color: u32 => u64);
adapter!(gdi_createhatchbrush, CreateHatchBrush, hatch: i32, color: u32 => u64);
adapter!(gdi_createpatternbrush, CreatePatternBrush, bitmap: u64 => u64);
adapter!(gdi_createpen, CreatePen, style: i32, width: i32, color: u32 => u64);
adapter!(gdi_extcreatepen, ExtCreatePen, style: u32, width: u32, brush: u64, count: u32, styles: u64 => u64);
adapter!(gdi_createfontw, CreateFontW, height: i32, width: i32, escapement: i32, orientation: i32, weight: i32, italic: u32, underline: u32, strikeout: u32, charset: u32, output_precision: u32, clip_precision: u32, quality: u32, pitch_family: u32, face: u64 => u64);
adapter!(gdi_createfonta, CreateFontA, height: i32, width: i32, escapement: i32, orientation: i32, weight: i32, italic: u32, underline: u32, strikeout: u32, charset: u32, output_precision: u32, clip_precision: u32, quality: u32, pitch_family: u32, face: u64 => u64);
adapter!(gdi_createfontindirectw, CreateFontIndirectW, font: u64 => u64);
adapter!(gdi_createfontindirecta, CreateFontIndirectA, font: u64 => u64);
adapter!(gdi_textoutw, TextOutW, hdc: u64, x: i32, y: i32, text: u64, count: i32 => bool);
adapter!(gdi_textouta, TextOutA, hdc: u64, x: i32, y: i32, text: u64, count: i32 => bool);
adapter!(gdi_exttextoutw, ExtTextOutW, hdc: u64, x: i32, y: i32, options: u32, rect: u64, text: u64, count: u32, dx: u64 => bool);
adapter!(gdi_exttextouta, ExtTextOutA, hdc: u64, x: i32, y: i32, options: u32, rect: u64, text: u64, count: u32, dx: u64 => bool);
adapter!(gdi_gettextmetricsw, GetTextMetricsW, hdc: u64, metrics: u64 => bool);
adapter!(gdi_gettextmetricsa, GetTextMetricsA, hdc: u64, metrics: u64 => bool);
adapter!(gdi_gettextextentpoint32w, GetTextExtentPoint32W, hdc: u64, text: u64, count: i32, size: u64 => bool);
adapter!(gdi_gettextextentpoint32a, GetTextExtentPoint32A, hdc: u64, text: u64, count: i32, size: u64 => bool);
adapter!(gdi_getglyphoutlinew, GetGlyphOutlineW, hdc: u64, glyph: u32, format: u32, metrics: u64, bytes: u32, buffer: u64, matrix: u64 => u32);
adapter!(gdi_fillrect, FillRect, hdc: u64, rect: u64, brush: u64 => i32);
adapter!(gdi_framerect, FrameRect, hdc: u64, rect: u64, brush: u64 => i32);
adapter!(gdi_invertrect, InvertRect, hdc: u64, rect: u64 => bool);
adapter!(gdi_drawtextw, DrawTextW, hdc: u64, text: u64, count: i32, rect: u64, format: u32 => i32);
adapter!(gdi_drawtexta, DrawTextA, hdc: u64, text: u64, count: i32, rect: u64, format: u32 => i32);
