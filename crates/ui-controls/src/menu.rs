// SPDX-License-Identifier: GPL-3.0-or-later

//! Menu templates and the bounded menu tree.
//!
//! The classic layout follows Microsoft's
//! [MENUITEMTEMPLATE](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-menuitemtemplate)
//! documentation and Raymond Chen's public description of the 32-bit
//! template: a 4-byte `MENUHEADER` of version 0 and an even extra-header
//! size, then items of `flags`, text, and for a command its 16-bit
//! identifier. The extended layout follows
//! [`MENUEX_TEMPLATE_HEADER`](https://learn.microsoft.com/en-us/windows/win32/menurc/menuex-template-header)
//! and
//! [`MENUEX_TEMPLATE_ITEM`](https://learn.microsoft.com/en-us/windows/win32/menurc/menuex-template-item).
//!
//! Nesting is recursive: an item with `MF_POPUP` owns the items that follow,
//! and the last item of every level sets `MF_END`. Both parsers enforce a
//! depth limit and an item limit before they allocate.

use crate::{MAX_MENU_DEPTH, MAX_MENU_ITEMS, MAX_TEMPLATE_STRING_UNITS};
use std::fmt;

/// `MF_BYCOMMAND`, `MF_ENABLED`, `MF_UNCHECKED` and `MF_STRING` are zero.
pub const MF_ENABLED: u32 = 0;
/// `MF_STRING`: the item shows text. Zero, so it needs no test.
pub const MF_STRING: u32 = 0;
/// `MF_BYPOSITION`: the item argument is a zero-based position.
pub const MF_BYPOSITION: u32 = 0x0400;
/// `MF_GRAYED`.
pub const MF_GRAYED: u32 = 0x0001;
/// `MF_DISABLED`.
pub const MF_DISABLED: u32 = 0x0002;
/// `MF_CHECKED`.
pub const MF_CHECKED: u32 = 0x0008;
/// `MF_POPUP`.
pub const MF_POPUP: u32 = 0x0010;
/// `MF_MENUBARBREAK`.
pub const MF_MENUBARBREAK: u32 = 0x0020;
/// `MF_MENUBREAK`.
pub const MF_MENUBREAK: u32 = 0x0040;
/// `MF_END`; called `MF_END` in the template and `MF_END` in `MENUITEMINFO`.
pub const MF_END: u32 = 0x0080;

/// `MENUEX_TEMPLATE_ITEM.wFlags` bit 0: the item is a popup. MENUEX does not
/// use the classic `MF_POPUP` value in this field.
const MEX_POPUP: u32 = 0x0001;
/// `MF_SEPARATOR`.
pub const MF_SEPARATOR: u32 = 0x0800;

/// `MFT_SEPARATOR` in an extended template.
pub const MFT_SEPARATOR: u32 = 0x0800;
/// `MFT_MENUBARBREAK`.
pub const MFT_MENUBARBREAK: u32 = 0x0020;
/// `MFT_MENUBREAK`.
pub const MFT_MENUBREAK: u32 = 0x0040;
/// `MFS_GRAYED` covers both state bits.
pub const MFS_GRAYED: u32 = 0x0003;
/// `MFS_DISABLED` is the same pair of bits.
pub const MFS_DISABLED: u32 = 0x0003;
/// `MFS_CHECKED`.
pub const MFS_CHECKED: u32 = 0x0008;

/// A menu template or menu-tree failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuError {
    Truncated {
        offset: usize,
        needed: usize,
    },
    UnterminatedString {
        offset: usize,
    },
    InvalidString {
        offset: usize,
    },
    UnsupportedVersion {
        version: u16,
    },
    InvalidHeaderSize {
        size: u16,
    },
    /// The extended template's item offset is smaller than its own header.
    InvalidOffset {
        offset: u16,
    },
    TooManyItems {
        level: usize,
    },
    TooDeep,
    /// An index does not name an item of this menu.
    NoSuchItem {
        index: usize,
    },
    /// One menu level is already at [`MAX_MENU_ITEMS`].
    Full,
}

impl fmt::Display for MenuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated { offset, needed } => {
                write!(f, "menu template needs {needed} bytes at offset {offset}")
            }
            Self::UnterminatedString { offset } => {
                write!(f, "menu string at offset {offset} is not terminated")
            }
            Self::InvalidString { offset } => {
                write!(
                    f,
                    "menu string at offset {offset} holds an unpaired surrogate"
                )
            }
            Self::UnsupportedVersion { version } => {
                write!(f, "menu template version {version} is not supported")
            }
            Self::InvalidHeaderSize { size } => {
                write!(f, "menu template header size {size} is not even")
            }
            Self::InvalidOffset { offset } => {
                write!(f, "menu template item offset {offset} is too small")
            }
            Self::TooManyItems { level } => {
                write!(
                    f,
                    "menu level {level} holds more than {MAX_MENU_ITEMS} items"
                )
            }
            Self::TooDeep => write!(f, "menu nesting exceeds {MAX_MENU_DEPTH} levels"),
            Self::NoSuchItem { index } => write!(f, "menu item {index} does not exist"),
            Self::Full => write!(f, "menu level is full"),
        }
    }
}

impl std::error::Error for MenuError {}

/// How an item breaks the column it appears in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MenuBreak {
    #[default]
    None,
    /// `MF_MENUBREAK`: start a new column.
    Column,
    /// `MF_MENUBARBREAK`: start a new column with a separator line.
    BarColumn,
}

/// What an item does when it is chosen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuItemKind {
    /// A command with its identifier.
    Command(u32),
    /// A non-command item drawn as a separator line.
    Separator,
    /// A submenu.
    Popup(Menu),
}

/// One item of a menu level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItem {
    pub kind: MenuItemKind,
    pub text: String,
    pub enabled: bool,
    pub checked: bool,
    pub break_kind: MenuBreak,
}

impl MenuItem {
    pub fn command(id: u32, text: impl Into<String>) -> Self {
        Self {
            kind: MenuItemKind::Command(id),
            text: text.into(),
            enabled: true,
            checked: false,
            break_kind: MenuBreak::None,
        }
    }

    pub fn separator() -> Self {
        Self {
            kind: MenuItemKind::Separator,
            text: String::new(),
            enabled: true,
            checked: false,
            break_kind: MenuBreak::None,
        }
    }

    pub fn popup(text: impl Into<String>, menu: Menu) -> Self {
        Self {
            kind: MenuItemKind::Popup(menu),
            text: text.into(),
            enabled: true,
            checked: false,
            break_kind: MenuBreak::None,
        }
    }

    pub fn command_id(&self) -> Option<u32> {
        match self.kind {
            MenuItemKind::Command(id) => Some(id),
            _ => None,
        }
    }
}

/// One menu level.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Menu {
    items: Vec<MenuItem>,
}

impl Menu {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn items(&self) -> &[MenuItem] {
        &self.items
    }

    pub fn item(&self, index: usize) -> Option<&MenuItem> {
        self.items.get(index)
    }

    pub fn item_mut(&mut self, index: usize) -> Option<&mut MenuItem> {
        self.items.get_mut(index)
    }

    /// Append one item at the end of this level.
    pub fn try_append(&mut self, item: MenuItem) -> Result<usize, MenuError> {
        if self.items.len() >= MAX_MENU_ITEMS {
            return Err(MenuError::Full);
        }
        self.items.push(item);
        Ok(self.items.len() - 1)
    }

    /// Insert one item at `index`, or at the end when `index` is past it.
    pub fn try_insert(&mut self, index: usize, item: MenuItem) -> Result<usize, MenuError> {
        if self.items.len() >= MAX_MENU_ITEMS {
            return Err(MenuError::Full);
        }
        let index = index.min(self.items.len());
        self.items.insert(index, item);
        Ok(index)
    }

    /// Remove and return one item.
    pub fn remove(&mut self, index: usize) -> Result<MenuItem, MenuError> {
        if index >= self.items.len() {
            return Err(MenuError::NoSuchItem { index });
        }
        Ok(self.items.remove(index))
    }

    pub fn set_enabled(&mut self, index: usize, enabled: bool) -> Result<(), MenuError> {
        let item = self
            .items
            .get_mut(index)
            .ok_or(MenuError::NoSuchItem { index })?;
        item.enabled = enabled;
        Ok(())
    }

    pub fn set_checked(&mut self, index: usize, checked: bool) -> Result<(), MenuError> {
        let item = self
            .items
            .get_mut(index)
            .ok_or(MenuError::NoSuchItem { index })?;
        item.checked = checked;
        Ok(())
    }

    /// Find the first command item with `id` at this level.
    pub fn find_command(&self, id: u32) -> Option<(usize, &MenuItem)> {
        self.items
            .iter()
            .enumerate()
            .find(|(_, item)| item.command_id() == Some(id))
    }

    /// Find a command recursively, as a menu bar lookup would.
    pub fn find_command_deep(&self, id: u32) -> Option<&MenuItem> {
        for item in &self.items {
            if item.command_id() == Some(id) {
                return Some(item);
            }
            if let MenuItemKind::Popup(child) = &item.kind
                && let Some(found) = child.find_command_deep(id)
            {
                return Some(found);
            }
        }
        None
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

    fn take(&mut self, count: usize) -> Result<&'a [u8], MenuError> {
        let end = self.offset.checked_add(count).ok_or(MenuError::Truncated {
            offset: self.offset,
            needed: count,
        })?;
        let bytes = self
            .bytes
            .get(self.offset..end)
            .ok_or(MenuError::Truncated {
                offset: self.offset,
                needed: count,
            })?;
        self.offset = end;
        Ok(bytes)
    }

    fn u16(&mut self) -> Result<u16, MenuError> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Result<u32, MenuError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    /// Skip the zero padding up to the next `DWORD`, as MENUEX items require.
    fn align_dword(&mut self) -> Result<(), MenuError> {
        let padded = self.offset.next_multiple_of(4);
        self.take(padded - self.offset)?;
        Ok(())
    }

    fn utf16_string(&mut self) -> Result<String, MenuError> {
        let start = self.offset;
        let mut units = Vec::new();
        loop {
            if units.len() >= MAX_TEMPLATE_STRING_UNITS {
                return Err(MenuError::UnterminatedString { offset: start });
            }
            let unit = self
                .u16()
                .map_err(|_| MenuError::UnterminatedString { offset: start })?;
            if unit == 0 {
                break;
            }
            units.push(unit);
        }
        let mut text = String::new();
        for decoded in char::decode_utf16(units) {
            match decoded {
                Ok(character) => text.push(character),
                Err(_) => return Err(MenuError::InvalidString { offset: start }),
            }
        }
        Ok(text)
    }
}

fn item_from_classic(flags: u16, text: String, command: Option<u32>) -> MenuItem {
    let flags = u32::from(flags);
    let checked = flags & MF_CHECKED != 0;
    let enabled = flags & (MF_GRAYED | MF_DISABLED) == 0;
    let break_kind = if flags & MF_MENUBARBREAK != 0 {
        MenuBreak::BarColumn
    } else if flags & MF_MENUBREAK != 0 {
        MenuBreak::Column
    } else {
        MenuBreak::None
    };
    let kind = if flags & MF_SEPARATOR != 0 {
        MenuItemKind::Separator
    } else {
        MenuItemKind::Command(command.unwrap_or(0))
    };
    MenuItem {
        kind,
        text,
        enabled,
        checked,
        break_kind,
    }
}

fn parse_classic_level(reader: &mut Reader<'_>, depth: usize) -> Result<Menu, MenuError> {
    if depth >= MAX_MENU_DEPTH {
        return Err(MenuError::TooDeep);
    }
    let mut menu = Menu::new();
    loop {
        if menu.len() >= MAX_MENU_ITEMS {
            return Err(MenuError::TooManyItems { level: depth });
        }
        let flags = u32::from(reader.u16()?);
        let item = if flags & MF_POPUP != 0 {
            let text = reader.utf16_string()?;
            let child = parse_classic_level(reader, depth + 1)?;
            let mut item = MenuItem::popup(text, child);
            item.enabled = flags & (MF_GRAYED | MF_DISABLED) == 0;
            item.checked = flags & MF_CHECKED != 0;
            item.break_kind = if flags & MF_MENUBARBREAK != 0 {
                MenuBreak::BarColumn
            } else if flags & MF_MENUBREAK != 0 {
                MenuBreak::Column
            } else {
                MenuBreak::None
            };
            item
        } else {
            // A command stores its identifier before its text, as
            // MENUITEMTEMPLATE documents.
            let id = u32::from(reader.u16()?);
            let text = reader.utf16_string()?;
            item_from_classic(flags as u16, text, Some(id))
        };
        menu.try_append(item)?;
        if flags & MF_END != 0 {
            return Ok(menu);
        }
    }
}

/// Parse a classic `MENUTEMPLATE` resource.
pub fn parse_template(bytes: &[u8]) -> Result<Menu, MenuError> {
    let mut reader = Reader::new(bytes);
    let version = reader.u16()?;
    if version != 0 {
        return Err(MenuError::UnsupportedVersion { version });
    }
    let header = reader.u16()?;
    if header % 2 != 0 {
        return Err(MenuError::InvalidHeaderSize { size: header });
    }
    reader.take(usize::from(header))?;
    parse_classic_level(&mut reader, 0)
}

fn parse_ex_level(reader: &mut Reader<'_>, depth: usize) -> Result<Menu, MenuError> {
    if depth >= MAX_MENU_DEPTH {
        return Err(MenuError::TooDeep);
    }
    let mut menu = Menu::new();
    loop {
        if menu.len() >= MAX_MENU_ITEMS {
            return Err(MenuError::TooManyItems { level: depth });
        }
        let item_type = reader.u32()?;
        let state = reader.u32()?;
        let id = reader.u32()?;
        // In MENUEX, `wFlags` bit 0 marks a popup; the classic `MF_POPUP`
        // value 0x10 is not used in this structure.
        let flags = u32::from(reader.u16()?);
        let text = reader.utf16_string()?;
        // Microsoft requires every MENUEX item to start on a DWORD boundary.
        reader.align_dword()?;
        let mut item = if flags & MEX_POPUP != 0 {
            let child = parse_ex_level(reader, depth + 1)?;
            MenuItem::popup(text, child)
        } else if item_type & MFT_SEPARATOR != 0 {
            MenuItem::separator()
        } else {
            MenuItem::command(id, text)
        };
        item.enabled = state & MFS_GRAYED == 0;
        item.checked = state & MFS_CHECKED != 0;
        item.break_kind = if item_type & MFT_MENUBARBREAK != 0 {
            MenuBreak::BarColumn
        } else if item_type & MFT_MENUBREAK != 0 {
            MenuBreak::Column
        } else {
            MenuBreak::None
        };
        menu.try_append(item)?;
        if flags & MF_END != 0 {
            return Ok(menu);
        }
    }
}

/// Parse a `MENUEX` resource template.
///
/// The header is 8 bytes: version 1, an offset and the menu help identifier.
/// Microsoft documents the offset relative to the first four header bytes, so
/// the first item starts at `4 + offset`; the usual value 4 therefore starts
/// the items right after the help identifier.
pub fn parse_ex_template(bytes: &[u8]) -> Result<Menu, MenuError> {
    let mut reader = Reader::new(bytes);
    let version = reader.u16()?;
    if version != 1 {
        return Err(MenuError::UnsupportedVersion { version });
    }
    let offset = reader.u16()?;
    if offset < 4 {
        return Err(MenuError::InvalidOffset { offset });
    }
    let _help_id = reader.u32()?;
    let start = 4usize
        .checked_add(usize::from(offset))
        .ok_or(MenuError::Truncated {
            offset: 0,
            needed: usize::from(offset),
        })?;
    if start < reader.offset {
        return Err(MenuError::Truncated {
            offset: 0,
            needed: start,
        });
    }
    reader.take(start - reader.offset)?;
    parse_ex_level(&mut reader, 0)
}

/// Parse either dialect: version 1 selects the extended layout.
pub fn parse_any(bytes: &[u8]) -> Result<Menu, MenuError> {
    if bytes.len() < 2 {
        return Err(MenuError::Truncated {
            offset: 0,
            needed: 2,
        });
    }
    if u16::from_le_bytes([bytes[0], bytes[1]]) == 1 {
        parse_ex_template(bytes)
    } else {
        parse_template(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_str(bytes: &mut Vec<u8>, text: &str) {
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
    }

    #[test]
    fn classic_menu_reads_nested_popup_and_states() {
        let mut bytes = vec![0, 0, 0, 0]; // MENUHEADER: version 0, no extra bytes
        // File popup, last top-level item.
        bytes.extend_from_slice(&((MF_POPUP | MF_END) as u16).to_le_bytes());
        push_str(&mut bytes, "&File");
        // New command, followed by an Exit command that ends the popup.
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&100u16.to_le_bytes());
        push_str(&mut bytes, "&New");
        bytes.extend_from_slice(&((MF_GRAYED | MF_CHECKED | MF_END) as u16).to_le_bytes());
        bytes.extend_from_slice(&101u16.to_le_bytes());
        push_str(&mut bytes, "E&xit");

        let menu = parse_template(&bytes).unwrap();
        assert_eq!(menu.len(), 1);
        let popup = menu.item(0).unwrap();
        assert_eq!(popup.text, "&File");
        let MenuItemKind::Popup(child) = &popup.kind else {
            panic!("popup expected");
        };
        assert_eq!(child.len(), 2);
        assert_eq!(child.item(0).unwrap().command_id(), Some(100));
        assert!(child.item(0).unwrap().enabled);
        let exit = child.item(1).unwrap();
        assert_eq!(exit.command_id(), Some(101));
        assert!(!exit.enabled);
        assert!(exit.checked);
        assert_eq!(child.find_command(101).unwrap().1.text, "E&xit");
    }

    #[test]
    fn extended_menu_reads_type_and_state_flags() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&4u16.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        // A checked command that ends the menu.
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&MFS_CHECKED.to_le_bytes());
        bytes.extend_from_slice(&7u32.to_le_bytes());
        bytes.extend_from_slice(&(MF_END as u16).to_le_bytes());
        push_str(&mut bytes, "Grid");

        let menu = parse_any(&bytes).unwrap();
        let item = menu.item(0).unwrap();
        assert_eq!(item.command_id(), Some(7));
        assert!(item.checked);
        assert!(item.enabled);
        assert_eq!(item.text, "Grid");
    }

    #[test]
    fn menu_edits_are_bounded_and_checked() {
        let mut menu = Menu::new();
        menu.try_append(MenuItem::command(1, "One")).unwrap();
        menu.try_append(MenuItem::separator()).unwrap();
        assert_eq!(menu.len(), 2);
        assert_eq!(menu.remove(0).unwrap().command_id(), Some(1));
        assert_eq!(menu.len(), 1);
        assert_eq!(menu.remove(5), Err(MenuError::NoSuchItem { index: 5 }));
        menu.set_checked(0, true).unwrap();
        assert!(menu.item(0).unwrap().checked);
        assert_eq!(
            menu.clone().set_enabled(9, false),
            Err(MenuError::NoSuchItem { index: 9 })
        );
    }

    #[test]
    fn truncated_and_misversioned_templates_are_refused() {
        assert_eq!(
            parse_any(&[0, 0, 0, 0, 0x10, 0, b'A']),
            Err(MenuError::UnterminatedString { offset: 6 })
        );
        assert_eq!(
            parse_any(&[2, 0, 0, 0]),
            Err(MenuError::UnsupportedVersion { version: 2 })
        );
    }
}
