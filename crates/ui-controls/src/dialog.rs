// SPDX-License-Identifier: GPL-3.0-or-later

//! Reader for dialog box templates and dialog-unit arithmetic.
//!
//! The layout follows Microsoft's public documentation:
//! [DLGTEMPLATEEX](https://learn.microsoft.com/en-us/windows/win32/dlgbox/dlgtemplateex),
//! [DLGITEMTEMPLATEEX](https://learn.microsoft.com/en-us/windows/win32/dlgbox/dlgitemtemplateex),
//! [DLGTEMPLATE](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-dlgtemplate),
//! [DLGITEMTEMPLATE](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-dlgitemtemplate)
//! and [MapDialogRect](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-mapdialogrect).
//!
//! An extended template starts with version 1 and signature `0xFFFF`. Any
//! other first word is a classic template. Each item starts on a `DWORD`
//! boundary. Strings are UTF-16 and are converted strictly: an unpaired
//! surrogate is refused, never replaced.

use crate::{MAX_CREATION_DATA_BYTES, MAX_DIALOG_ITEMS, MAX_TEMPLATE_STRING_UNITS};
use std::fmt;

/// `DS_SETFONT`: the template carries font fields.
pub const DS_SETFONT: u32 = 0x0040;
/// `DS_SHELLFONT` is `DS_SETFONT | DS_FIXEDSYS`; the missing bits are absent.
pub const DS_SHELLFONT: u32 = 0x0048;
/// `DS_FIXEDSYS`, the second bit of [`DS_SHELLFONT`].
pub const DS_FIXEDSYS: u32 = 0x0008;
/// `DS_MODALFRAME`, the only dialog style bit the reader names for callers.
pub const DS_MODALFRAME: u32 = 0x0080;
/// `DS_CONTROL` marks a template used as a child control.
pub const DS_CONTROL: u32 = 0x0400;

/// System-class ordinal of a push button, as a template `sz_Or_Ord` value.
pub const BUTTON_CLASS_ORDINAL: u16 = 0x0080;
/// System-class ordinal of an edit control.
pub const EDIT_CLASS_ORDINAL: u16 = 0x0081;
/// System-class ordinal of a static control.
pub const STATIC_CLASS_ORDINAL: u16 = 0x0082;
/// System-class ordinal of a list box.
pub const LISTBOX_CLASS_ORDINAL: u16 = 0x0083;
/// System-class ordinal of a scroll bar.
pub const SCROLLBAR_CLASS_ORDINAL: u16 = 0x0084;
/// System-class ordinal of a combo box.
pub const COMBOBOX_CLASS_ORDINAL: u16 = 0x0085;

/// A template parse or mapping failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TemplateError {
    /// The declared structure runs past the template bytes.
    Truncated { offset: usize, needed: usize },
    /// The template declares more items than [`MAX_DIALOG_ITEMS`].
    TooManyItems { declared: usize },
    /// A string has no terminator inside the accepted bound.
    UnterminatedString { offset: usize },
    /// A UTF-16 string holds an unpaired surrogate.
    InvalidString { offset: usize },
    /// An item's creation data is larger than [`MAX_CREATION_DATA_BYTES`].
    CreationDataTooLarge { bytes: usize },
    /// The second word of an extended template is not `0xFFFF`.
    InvalidSignature { signature: u16 },
    /// An extended template does not use version 1.
    UnsupportedVersion { version: u16 },
    /// A declared width or height is negative.
    NegativeExtent { width: i32, height: i32 },
}

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated { offset, needed } => {
                write!(f, "template needs {needed} bytes at offset {offset}")
            }
            Self::TooManyItems { declared } => {
                write!(f, "template declares {declared} items")
            }
            Self::UnterminatedString { offset } => {
                write!(f, "string at offset {offset} is not terminated")
            }
            Self::InvalidString { offset } => {
                write!(f, "string at offset {offset} holds an unpaired surrogate")
            }
            Self::CreationDataTooLarge { bytes } => {
                write!(f, "creation data of {bytes} bytes is too large")
            }
            Self::InvalidSignature { signature } => {
                write!(
                    f,
                    "extended template signature {signature:#06x} is not 0xffff"
                )
            }
            Self::UnsupportedVersion { version } => {
                write!(f, "extended template version {version} is not 1")
            }
            Self::NegativeExtent { width, height } => {
                write!(f, "negative extent {width}x{height}")
            }
        }
    }
}

impl std::error::Error for TemplateError {}

/// Which template dialect produced a [`DialogTemplate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogKind {
    /// `DLGTEMPLATE`; the first word is a style value.
    Classic,
    /// `DLGTEMPLATEEX`; the first words are version 1 and signature `0xFFFF`.
    Extended,
}

/// A `sz_Or_Ord` field: no resource, an ordinal, or a name.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum TemplateReference {
    #[default]
    None,
    Ordinal(u16),
    Name(String),
}

impl TemplateReference {
    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    pub fn ordinal(&self) -> Option<u16> {
        match self {
            Self::Ordinal(ordinal) => Some(*ordinal),
            _ => None,
        }
    }

    pub fn name(&self) -> Option<&str> {
        match self {
            Self::Name(name) => Some(name),
            _ => None,
        }
    }
}

/// A rectangle in dialog units, as the template stores it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct DialogRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// A rectangle in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PixelRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// The template font, present when `DS_SETFONT` or `DS_SHELLFONT` is set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogFont {
    pub point_size: u16,
    /// Always zero for a classic template, which stores no weight.
    pub weight: u16,
    /// Always false for a classic template.
    pub italic: bool,
    /// Always zero for a classic template.
    pub charset: u8,
    pub typeface: String,
}

/// One control description from a template.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogItem {
    pub style: u32,
    pub extended_style: u32,
    /// Always zero for a classic template.
    pub help_id: u32,
    pub rect: DialogRect,
    pub id: u32,
    pub class: TemplateReference,
    pub title: TemplateReference,
    /// Creation data, `extraCount` bytes long, handed to `WM_CREATE`.
    pub creation_data: Vec<u8>,
}

/// A parsed dialog box template.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogTemplate {
    pub kind: DialogKind,
    pub style: u32,
    pub extended_style: u32,
    /// Always zero for a classic template.
    pub help_id: u32,
    pub rect: DialogRect,
    pub menu: TemplateReference,
    pub class: TemplateReference,
    pub title: String,
    pub font: Option<DialogFont>,
    pub items: Vec<DialogItem>,
}

impl DialogTemplate {
    /// Whether the template declares a font.
    pub fn has_font(&self) -> bool {
        self.style & DS_SETFONT != 0
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], TemplateError> {
        let end = self
            .offset
            .checked_add(count)
            .ok_or(TemplateError::Truncated {
                offset: self.offset,
                needed: count,
            })?;
        let bytes = self
            .bytes
            .get(self.offset..end)
            .ok_or(TemplateError::Truncated {
                offset: self.offset,
                needed: count,
            })?;
        self.offset = end;
        Ok(bytes)
    }

    fn u8(&mut self) -> Result<u8, TemplateError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, TemplateError> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn i16(&mut self) -> Result<i16, TemplateError> {
        let bytes = self.take(2)?;
        Ok(i16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Result<u32, TemplateError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    /// Skip the zero to three padding bytes that align the next item.
    /// Templates are written with this padding, so it is part of the format.
    fn align_dword(&mut self) -> Result<(), TemplateError> {
        let padding = (4 - (self.offset % 4)) % 4;
        if padding != 0 {
            self.take(padding)?;
        }
        Ok(())
    }

    fn utf16_string(&mut self) -> Result<String, TemplateError> {
        self.utf16_string_with_first(None)
    }

    fn utf16_string_with_first(&mut self, first: Option<u16>) -> Result<String, TemplateError> {
        let start = self.offset;
        let mut units = Vec::new();
        if let Some(unit) = first {
            units.push(unit);
        }
        loop {
            if units.len() >= MAX_TEMPLATE_STRING_UNITS {
                return Err(TemplateError::UnterminatedString { offset: start });
            }
            let unit = self
                .u16()
                .map_err(|_| TemplateError::UnterminatedString { offset: start })?;
            if unit == 0 {
                break;
            }
            units.push(unit);
        }
        let mut text = String::new();
        for decoded in char::decode_utf16(units.iter().copied()) {
            match decoded {
                Ok(character) => text.push(character),
                Err(_) => return Err(TemplateError::InvalidString { offset: start }),
            }
        }
        Ok(text)
    }

    fn sz_or_ord(&mut self) -> Result<TemplateReference, TemplateError> {
        match self.u16()? {
            0 => Ok(TemplateReference::None),
            0xffff => Ok(TemplateReference::Ordinal(self.u16()?)),
            first => Ok(TemplateReference::Name(
                self.utf16_string_with_first(Some(first))?,
            )),
        }
    }
}

fn extent(width: i32, height: i32) -> Result<(), TemplateError> {
    if width < 0 || height < 0 {
        return Err(TemplateError::NegativeExtent { width, height });
    }
    Ok(())
}

fn parse_items(
    reader: &mut Reader<'_>,
    declared: usize,
    extended: bool,
) -> Result<Vec<DialogItem>, TemplateError> {
    if declared > MAX_DIALOG_ITEMS {
        return Err(TemplateError::TooManyItems { declared });
    }
    let mut items = Vec::with_capacity(declared);
    for _ in 0..declared {
        // Microsoft requires every item to start on a DWORD boundary. The
        // writer supplies the padding and the reader consumes it.
        reader.align_dword()?;
        let (help_id, extended_style, style) = if extended {
            (reader.u32()?, reader.u32()?, reader.u32()?)
        } else {
            let style = reader.u32()?;
            let extended_style = reader.u32()?;
            (0, extended_style, style)
        };
        let x = i32::from(reader.i16()?);
        let y = i32::from(reader.i16()?);
        let width = i32::from(reader.i16()?);
        let height = i32::from(reader.i16()?);
        extent(width, height)?;
        let id = if extended {
            reader.u32()?
        } else {
            u32::from(reader.u16()?)
        };
        let class = reader.sz_or_ord()?;
        let title = reader.sz_or_ord()?;
        let extra_count = usize::from(reader.u16()?);
        if extra_count > MAX_CREATION_DATA_BYTES {
            return Err(TemplateError::CreationDataTooLarge { bytes: extra_count });
        }
        let creation_data = reader.take(extra_count)?.to_vec();
        items.push(DialogItem {
            style,
            extended_style,
            help_id,
            rect: DialogRect {
                x,
                y,
                width,
                height,
            },
            id,
            class,
            title,
            creation_data,
        });
    }
    Ok(items)
}

/// Parse one template, classic or extended.
///
/// Trailing bytes after the last item are allowed because a resource section
/// may pad them; every declared structure must still fit and be aligned.
pub fn parse_template(bytes: &[u8]) -> Result<DialogTemplate, TemplateError> {
    if bytes.len() < 2 {
        return Err(TemplateError::Truncated {
            offset: 0,
            needed: 2,
        });
    }
    let first = u16::from_le_bytes([bytes[0], bytes[1]]);
    // Microsoft's rule: a template is extended only when `dlgVer` is 1 *and*
    // `signature` is 0xFFFF. A classic template can have style 1 (DS_ABSALIGN),
    // so the low word alone does not decide.
    let extended =
        first == 1 && bytes.len() >= 4 && u16::from_le_bytes([bytes[2], bytes[3]]) == 0xffff;
    let mut reader = Reader::new(bytes);
    if extended {
        let _version = reader.u16()?;
        let _signature = reader.u16()?;
        let help_id = reader.u32()?;
        let extended_style = reader.u32()?;
        let style = reader.u32()?;
        let declared = usize::from(reader.u16()?);
        let x = i32::from(reader.i16()?);
        let y = i32::from(reader.i16()?);
        let width = i32::from(reader.i16()?);
        let height = i32::from(reader.i16()?);
        extent(width, height)?;
        let menu = reader.sz_or_ord()?;
        let class = reader.sz_or_ord()?;
        let title = reader.utf16_string()?;
        let font = if style & DS_SETFONT != 0 {
            Some(DialogFont {
                point_size: reader.u16()?,
                weight: reader.u16()?,
                italic: reader.u8()? != 0,
                charset: reader.u8()?,
                typeface: reader.utf16_string()?,
            })
        } else {
            None
        };
        let items = parse_items(&mut reader, declared, true)?;
        Ok(DialogTemplate {
            kind: DialogKind::Extended,
            style,
            extended_style,
            help_id,
            rect: DialogRect {
                x,
                y,
                width,
                height,
            },
            menu,
            class,
            title,
            font,
            items,
        })
    } else {
        let style = reader.u32()?;
        let extended_style = reader.u32()?;
        let declared = usize::from(reader.u16()?);
        let x = i32::from(reader.i16()?);
        let y = i32::from(reader.i16()?);
        let width = i32::from(reader.i16()?);
        let height = i32::from(reader.i16()?);
        extent(width, height)?;
        let menu = reader.sz_or_ord()?;
        let class = reader.sz_or_ord()?;
        let title = reader.utf16_string()?;
        let font = if style & DS_SETFONT != 0 {
            Some(DialogFont {
                point_size: reader.u16()?,
                weight: 0,
                italic: false,
                charset: 0,
                typeface: reader.utf16_string()?,
            })
        } else {
            None
        };
        let items = parse_items(&mut reader, declared, false)?;
        Ok(DialogTemplate {
            kind: DialogKind::Classic,
            style,
            extended_style,
            help_id: 0,
            rect: DialogRect {
                x,
                y,
                width,
                height,
            },
            menu,
            class,
            title,
            font,
            items,
        })
    }
}

/// The average character cell used to convert dialog units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BaseUnits {
    /// Average character width in pixels; four dialog units are one cell.
    pub x: i32,
    /// Character height in pixels; eight dialog units are one cell.
    pub y: i32,
}

impl BaseUnits {
    /// The 8-point shell font at 96 dots per inch.
    ///
    /// Xenora has no font engine. These are its fixed metrics for the synthetic
    /// shell font: an 11-pixel cell whose average width is half its height.
    /// They are a documented project policy, not a measured Windows value.
    pub const SHELL_8PT: Self = Self { x: 6, y: 11 };

    /// The metrics of the system font that a template without `DS_SETFONT`
    /// uses in Xenora. It is [`Self::SHELL_8PT`].
    pub const SYSTEM: Self = Self::SHELL_8PT;

    pub fn new(x: i32, y: i32) -> Self {
        Self {
            x: x.max(1),
            y: y.max(1),
        }
    }

    /// Derive the cell from a point size at a given display resolution with
    /// Xenora's documented half-width assumption. Returns `None` when the
    /// resolution is zero or the result does not fit.
    pub fn from_font(point_size: u16, dots_per_inch: u32) -> Option<Self> {
        let height = mul_div(
            i32::from(point_size),
            i32::try_from(dots_per_inch).ok()?,
            72,
        )?;
        let height = height.max(1);
        let width = (height + 1) / 2;
        Some(Self::new(width, height))
    }
}

/// `MulDiv`: `number * numerator / denominator`, rounded to the nearest
/// integer with a half rounded away from zero.
///
/// Returns `None` for a zero denominator or a result outside `i32`.
pub fn mul_div(number: i32, numerator: i32, denominator: i32) -> Option<i32> {
    if denominator == 0 {
        return None;
    }
    let product = i64::from(number) * i64::from(numerator);
    let divisor = i64::from(denominator);
    let half = divisor / 2;
    let rounded = if product >= 0 {
        (product + half) / divisor
    } else {
        -((-product + half) / divisor)
    };
    i32::try_from(rounded).ok()
}

/// `MapDialogRect`: scale a dialog-unit rectangle to pixels.
///
/// Four horizontal units make one average character cell and eight vertical
/// units make one character height, so the factors are `base.x / 4` and
/// `base.y / 8`.
pub fn map_dialog_rect(rect: DialogRect, base: BaseUnits) -> Option<PixelRect> {
    Some(PixelRect {
        x: mul_div(rect.x, base.x, 4)?,
        y: mul_div(rect.y, base.y, 8)?,
        width: mul_div(rect.width, base.x, 4)?,
        height: mul_div(rect.height, base.y, 8)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extended_header(style: u32, count: u16, width: i16, height: i16) -> Vec<u8> {
        let mut bytes = Vec::new();
        for value in [1u16, 0xffff] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&0x1234_u32.to_le_bytes()); // help id
        bytes.extend_from_slice(&0_u32.to_le_bytes()); // ex style
        bytes.extend_from_slice(&style.to_le_bytes());
        bytes.extend_from_slice(&count.to_le_bytes());
        for value in [0i16, 0, width, height] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn extended_template_reads_font_and_items() {
        let mut bytes = extended_header(DS_SETFONT | DS_MODALFRAME, 1, 180, 90);
        bytes.extend_from_slice(&0u16.to_le_bytes()); // no menu
        bytes.extend_from_slice(&0u16.to_le_bytes()); // dialog class
        for unit in "Caption".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&9u16.to_le_bytes()); // point size
        bytes.extend_from_slice(&400u16.to_le_bytes());
        bytes.push(1);
        bytes.push(1);
        for unit in "MS Shell Dlg".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
        while !bytes.len().is_multiple_of(4) {
            bytes.push(0);
        }
        // DLGITEMTEMPLATEEX
        bytes.extend_from_slice(&0u32.to_le_bytes()); // help id
        bytes.extend_from_slice(&0u32.to_le_bytes()); // ex style
        bytes.extend_from_slice(&0x5001_0000_u32.to_le_bytes()); // WS_CHILD|WS_VISIBLE|BS_DEFPUSHBUTTON
        for value in [10i16, 60, 50, 14] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&1001u32.to_le_bytes());
        bytes.extend_from_slice(&0xffffu16.to_le_bytes()); // class ordinal
        bytes.extend_from_slice(&BUTTON_CLASS_ORDINAL.to_le_bytes());
        for unit in "OK".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes()); // extraCount
        bytes.extend_from_slice(&[0xaa, 0xbb]);

        let template = parse_template(&bytes).unwrap();
        assert_eq!(template.kind, DialogKind::Extended);
        assert_eq!(template.help_id, 0x1234);
        assert_eq!(template.title, "Caption");
        assert_eq!(
            template.rect,
            DialogRect {
                x: 0,
                y: 0,
                width: 180,
                height: 90
            }
        );
        let font = template.font.unwrap();
        assert_eq!(font.point_size, 9);
        assert_eq!(font.weight, 400);
        assert!(font.italic);
        assert_eq!(font.charset, 1);
        assert_eq!(font.typeface, "MS Shell Dlg");
        assert_eq!(template.items.len(), 1);
        let item = &template.items[0];
        assert_eq!(item.id, 1001);
        assert_eq!(item.class, TemplateReference::Ordinal(BUTTON_CLASS_ORDINAL));
        assert_eq!(item.title, TemplateReference::Name("OK".into()));
        assert_eq!(item.creation_data, vec![0xaa, 0xbb]);
        assert_eq!(item.rect.width, 50);
    }

    #[test]
    fn an_odd_title_is_padded_to_the_next_item() {
        let mut bytes = extended_header(DS_MODALFRAME, 1, 100, 50);
        bytes.extend_from_slice(&[0, 0, 0, 0]); // menu
        bytes.extend_from_slice(&[0, 0, 0, 0]); // class
        for unit in "Odd".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
        while !bytes.len().is_multiple_of(4) {
            bytes.push(0);
        }
        bytes.extend_from_slice(&[0; 24]); // DLGITEMTEMPLATEEX through its id
        bytes.extend_from_slice(&[0, 0, 0, 0]); // empty class and title
        bytes.extend_from_slice(&[0, 0]); // extraCount
        let template = parse_template(&bytes).unwrap();
        assert_eq!(template.items.len(), 1);
        assert!(template.items[0].creation_data.is_empty());
    }

    #[test]
    fn truncated_template_is_refused() {
        let bytes = extended_header(DS_MODALFRAME, 1, 100, 50);
        assert!(matches!(
            parse_template(&bytes),
            Err(TemplateError::Truncated { .. })
        ));
        // `[1, 0, 0, 0]` is a classic template with style 1 (`DS_ABSALIGN`),
        // not an extended one: only version 1 plus signature 0xFFFF is
        // extended. It ends after its style word.
        assert_eq!(
            parse_template(&[1, 0, 0, 0]),
            Err(TemplateError::Truncated {
                offset: 4,
                needed: 4
            })
        );
        let mut classic = Vec::new();
        classic.extend_from_slice(&1u32.to_le_bytes()); // style: DS_ABSALIGN
        classic.extend_from_slice(&0u32.to_le_bytes()); // extended style
        classic.extend_from_slice(&0u16.to_le_bytes()); // no items
        for value in [0i16, 0, 10, 10] {
            classic.extend_from_slice(&value.to_le_bytes());
        }
        classic.extend_from_slice(&[0, 0, 0, 0, 0, 0]); // no menu, class or title
        assert!(matches!(
            parse_template(&classic),
            Ok(template) if template.style == 1 && template.items.is_empty()
        ));
        assert_eq!(
            parse_template(&[0]),
            Err(TemplateError::Truncated {
                offset: 0,
                needed: 2
            })
        );
    }

    #[test]
    fn map_dialog_rect_matches_the_documented_quarters_and_eighths() {
        let base = BaseUnits::new(8, 16);
        assert_eq!(
            map_dialog_rect(
                DialogRect {
                    x: 4,
                    y: 8,
                    width: 50,
                    height: 14,
                },
                base
            ),
            Some(PixelRect {
                x: 8,
                y: 16,
                width: 100,
                height: 28,
            })
        );
        // 3 * 6 / 4 rounds to 5 because the half rounds away from zero.
        assert_eq!(mul_div(3, 6, 4), Some(5));
        assert_eq!(mul_div(-3, 6, 4), Some(-5));
        assert_eq!(mul_div(1, 1, 0), None);
        assert_eq!(BaseUnits::from_font(8, 96), Some(BaseUnits { x: 6, y: 11 }));
    }

    #[test]
    fn classic_template_has_no_weight_or_italic() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(0x00c8_0000_u32 | DS_SETFONT).to_le_bytes()); // WS_POPUP|WS_CAPTION|DS_SETFONT
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        for value in [1i16, 2, 180, 90] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        for unit in "Old".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&8u16.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes()); // empty classic typeface
        while !bytes.len().is_multiple_of(4) {
            bytes.push(0);
        }
        // DLGITEMTEMPLATE
        bytes.extend_from_slice(&0x5001_0000_u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        for value in [0i16, 0, 10, 10] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&7u16.to_le_bytes());
        bytes.extend_from_slice(&0xffffu16.to_le_bytes());
        bytes.extend_from_slice(&STATIC_CLASS_ORDINAL.to_le_bytes());
        bytes.extend_from_slice(&[0, 0, 0, 0]); // empty title
        bytes.extend_from_slice(&0u16.to_le_bytes());

        let template = parse_template(&bytes).unwrap();
        assert_eq!(template.kind, DialogKind::Classic);
        assert_eq!(template.title, "Old");
        assert_eq!(template.font.as_ref().unwrap().point_size, 8);
        assert_eq!(template.font.as_ref().unwrap().weight, 0);
        assert_eq!(template.items.len(), 1);
        assert_eq!(template.items[0].id, 7);
        assert_eq!(template.items[0].class, TemplateReference::Ordinal(0x82));
    }
}
