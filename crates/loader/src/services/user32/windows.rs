// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded, process-local windows, child controls and synchronous guest
//! callbacks.
//!
//! A window belongs to its creating guest thread and to an optional parent.
//! A child of a registered guest class runs the guest procedure. A child of a
//! system class keeps the text and control state that the `WM_*` and `*M_*`
//! messages read and write. `paint.rs` renders the static, button, edit, list
//! box, combo box and scrollbar controls into an in-memory surface; there is
//! no host device context, activation or hardware input.

use super::{
    MAX_POSTED_MESSAGES, MODULE, MSG_SIZE, MessageQueues, PostedMessage, WM_CLOSE,
    discard_window_messages,
};
use crate::cpu::ExitReason;
use crate::imports::{
    CallbackStart, CallbackStep, CallbackTask, ImportRegistry, ServiceStatus, Win64Args,
};
use crate::memory::{GuestMemory, PROCESS_HEAP};
use crate::services::{
    ERROR_INVALID_PARAMETER, ERROR_NOACCESS, ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_SUPPORTED,
    ServicesState,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use xenora_ui_controls::clipboard::{ansi_from_wide, wide_from_ansi};
use xenora_ui_controls::edit::Edit;
use xenora_ui_controls::listbox::{ITEM_HEIGHT, LBS_NOINTEGRALHEIGHT, ListBox, SelectionMode};
use xenora_ui_controls::paint::Surface;
use xenora_ui_controls::scroll::ScrollBar;

pub(super) const ERROR_INVALID_WINDOW_HANDLE: u32 = 1400;
const ERROR_CANNOT_FIND_WND_CLASS: u32 = 1407;
pub(super) const ERROR_WINDOW_OF_OTHER_THREAD: u32 = 1408;
const ERROR_CLASS_ALREADY_EXISTS: u32 = 1410;
const ERROR_CLASS_DOES_NOT_EXIST: u32 = 1411;
const ERROR_CLASS_HAS_WINDOWS: u32 = 1412;
const WINDOW_CLASS_SIZE: usize = 80;
const MAX_CLASS_NAME_BYTES: u64 = 255;
const CLASS_ATOMS: std::ops::Range<u16> = 0xc000..0xc040;
const MAX_WINDOWS: usize = 128;
const FIRST_WINDOW: u64 = 0x5757_0000_0000;
const WS_OVERLAPPEDWINDOW: u32 = 0x00cf_0000;
const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_DISABLED: u32 = 0x0800_0000;
const MAX_WINDOW_TEXT_BYTES: usize = 65_536;

const GW_HWNDFIRST: u32 = 0;
const GW_HWNDLAST: u32 = 1;
const GW_HWNDNEXT: u32 = 2;
const GW_HWNDPREV: u32 = 3;
const GW_OWNER: u32 = 4;
const GW_CHILD: u32 = 5;
const GW_ENABLEDPOPUP: u32 = 6;

const WM_PAINT: u64 = 0x000f;
const WM_SETTEXT: u64 = 0x000c;
const WM_GETTEXT: u64 = 0x000d;
const WM_SETFONT: u64 = 0x0030;
const WM_GETTEXTLENGTH: u64 = 0x000e;
const WM_ENABLE: u64 = 0x000a;
const WM_CHAR: u64 = 0x0102;
const WM_NEXTDLGCTL: u64 = 0x0028;
const BM_GETCHECK: u64 = 0x00f0;
const BM_SETCHECK: u64 = 0x00f1;
pub(super) const BM_CLICK: u64 = 0x00f5;
const WM_COMMAND: u64 = 0x0111;
const WM_GETDLGCODE: u64 = 0x0087;
const DM_GETDEFID: u64 = 0x0400;
const DM_SETDEFID: u64 = 0x0401;
const DC_HASDEFID: u64 = 0x534b;
const DLGC_WANTARROWS: u64 = 0x0001;
const DLGC_HASSETSEL: u64 = 0x0008;
const DLGC_DEFPUSHBUTTON: u64 = 0x0010;
const DLGC_UNDEFPUSHBUTTON: u64 = 0x0020;
const DLGC_RADIOBUTTON: u64 = 0x0040;
const DLGC_WANTCHARS: u64 = 0x0080;
const DLGC_STATIC: u64 = 0x0100;
const DLGC_BUTTON: u64 = 0x2000;
const BS_DEFPUSHBUTTON: u32 = 0x0000_0001;
const BS_TYPEMASK: u32 = 0x0000_000f;
const BS_AUTOCHECKBOX: u32 = 0x0000_0003;
const BS_AUTO3STATE: u32 = 0x0000_0006;
const BS_AUTORADIOBUTTON: u32 = 0x0000_0009;
const WS_GROUP: u32 = 0x0002_0000;
const EM_GETSEL: u64 = 0x00b0;
const EM_SETSEL: u64 = 0x00b1;
const EM_LINESCROLL: u64 = 0x00b6;
const EM_SCROLLCARET: u64 = 0x00b7;
const EM_GETMODIFY: u64 = 0x00b8;
const EM_SETMODIFY: u64 = 0x00b9;
const EM_GETLINECOUNT: u64 = 0x00ba;
const EM_LINEINDEX: u64 = 0x00bb;
const EM_LINELENGTH: u64 = 0x00c1;
const EM_REPLACESEL: u64 = 0x00c2;
const EM_GETLINE: u64 = 0x00c4;
const EM_LIMITTEXT: u64 = 0x00c5;
const EM_CANUNDO: u64 = 0x00c6;
const EM_UNDO: u64 = 0x00c7;
const EM_LINEFROMCHAR: u64 = 0x00c9;
const EM_SETPASSWORDCHAR: u64 = 0x00cc;
const EM_EMPTYUNDOBUFFER: u64 = 0x00cd;
const EM_GETFIRSTVISIBLELINE: u64 = 0x00ce;
const EM_SETREADONLY: u64 = 0x00cf;
const EM_GETPASSWORDCHAR: u64 = 0x00d2;
const EM_GETLIMITTEXT: u64 = 0x00d5;

const WM_SETFOCUS: u64 = 0x0007;
const WM_KILLFOCUS: u64 = 0x0008;
const WM_KEYDOWN: u64 = 0x0100;
const WM_CUT: u64 = 0x0300;
const WM_COPY: u64 = 0x0301;
const WM_PASTE: u64 = 0x0302;
const WM_CLEAR: u64 = 0x0303;
const VK_BACK: u64 = 0x08;
const VK_RETURN: u64 = 0x0d;
const VK_SHIFT: u64 = 0x10;
const VK_CONTROL: u64 = 0x11;
const VK_HOME: u64 = 0x24;
const VK_END: u64 = 0x23;
const VK_LEFT: u64 = 0x25;
const VK_UP: u64 = 0x26;
const VK_RIGHT: u64 = 0x27;
const VK_DOWN: u64 = 0x28;
const VK_DELETE: u64 = 0x2e;
const LB_ADDSTRING: u64 = 0x0180;
const LB_INSERTSTRING: u64 = 0x0181;
const LB_DELETESTRING: u64 = 0x0182;
const LB_RESETCONTENT: u64 = 0x0184;
const LB_SETSEL: u64 = 0x0185;
const LB_SETCURSEL: u64 = 0x0186;
const LB_GETSEL: u64 = 0x0187;
const LB_GETCURSEL: u64 = 0x0188;
const LB_GETTEXT: u64 = 0x0189;
const LB_GETTEXTLEN: u64 = 0x018a;
const LB_GETCOUNT: u64 = 0x018b;
const LB_GETTOPINDEX: u64 = 0x018e;
const LB_FINDSTRING: u64 = 0x018f;
const LB_GETSELCOUNT: u64 = 0x0190;
const LB_GETSELITEMS: u64 = 0x0191;
const LB_SETTOPINDEX: u64 = 0x0197;
const LB_SETCARETINDEX: u64 = 0x019e;
const LB_GETCARETINDEX: u64 = 0x019f;
const LB_GETITEMHEIGHT: u64 = 0x01a1;
const LB_FINDSTRINGEXACT: u64 = 0x01a2;
const LB_ERR: u64 = u64::MAX;
const CB_ADDSTRING: u64 = 0x0143;
const CB_GETCOUNT: u64 = 0x0146;
const CB_GETCURSEL: u64 = 0x0147;
const CB_GETLBTEXT: u64 = 0x0148;
const CB_SETCURSEL: u64 = 0x014e;
const SBM_SETPOS: u64 = 0x00e0;
const SBM_GETPOS: u64 = 0x00e1;
const SBM_SETRANGE: u64 = 0x00e2;

const WM_CREATE: u64 = 0x0001;
const WM_DESTROY: u64 = 0x0002;
const WM_SHOWWINDOW: u64 = 0x0018;
const WM_NCCREATE: u64 = 0x0081;
const WM_NCDESTROY: u64 = 0x0082;

/// The six predefined control classes. Their ordinals are the template
/// `sz_Or_Ord` values 0x80 to 0x85.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SystemClass {
    Button,
    Edit,
    Static,
    ListBox,
    ScrollBar,
    ComboBox,
    /// The predefined dialog class, `#32770`, used by the dialog entry points.
    Dialog,
}

impl SystemClass {
    pub(super) fn from_ordinal(ordinal: u16) -> Option<Self> {
        match ordinal {
            0x0080 => Some(Self::Button),
            0x0081 => Some(Self::Edit),
            0x0082 => Some(Self::Static),
            0x0083 => Some(Self::ListBox),
            0x0084 => Some(Self::ScrollBar),
            0x0085 => Some(Self::ComboBox),
            _ => None,
        }
    }

    pub(super) fn from_name(name: &[u8]) -> Option<Self> {
        let upper: Vec<u8> = name.iter().map(u8::to_ascii_uppercase).collect();
        match upper.as_slice() {
            b"BUTTON" => Some(Self::Button),
            b"EDIT" => Some(Self::Edit),
            b"STATIC" => Some(Self::Static),
            b"LISTBOX" => Some(Self::ListBox),
            b"SCROLLBAR" => Some(Self::ScrollBar),
            b"COMBOBOX" => Some(Self::ComboBox),
            b"#32770" => Some(Self::Dialog),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WindowKind {
    Guest(u16),
    System(SystemClass),
}

/// A window rectangle in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(super) struct WindowRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

pub(super) struct Window {
    pub kind: WindowKind,
    pub owner: u32,
    pub parent: u64,
    pub children: Vec<u64>,
    pub id: u32,
    pub rect: WindowRect,
    pub style: u32,
    pub ex_style: u32,
    pub text: Vec<u8>,
    pub menu: u64,
    /// The template `extraCount` bytes of a dialog child. The built-in host
    /// controls keep them but do not interpret them.
    pub creation_data: Vec<u8>,
    /// The dialog procedure, for a dialog created from a template. Zero for
    /// every other window, which answers through its class or system model.
    pub dialog_proc: u64,
    /// The identifier `DM_GETDEFID` answers and `DM_SETDEFID` changes. Zero
    /// means the dialog has no default push button. A focused push button
    /// replaces it until focus moves to a non-pushbutton.
    pub default_id: u64,
    /// The default restored when focus leaves a focused push button.
    pub restore_default_id: u64,
    pub enabled: bool,
    pub visible: bool,
    pub showing: bool,
    pub destroying: bool,
    pub check: u32,
    /// List-box or combo-box items and selection state.
    pub list: ListBox,
    /// `EM_SETSEL` state: anchor first, then caret.
    pub selection: (u32, u32),
    /// The full edit model for a system edit control. Legacy callers may
    /// still write `text` and `selection`; `prepare_edit` rebuilds the model
    /// when those fields change directly.
    pub edit: Option<Edit>,
    /// `EN_*` codes recorded by the model and queued to the parent.
    pub pending_notifications: Vec<u32>,
    /// The vertical scrollbar of a `SCROLLBAR` control.
    pub scroll: ScrollBar,
    /// The last client surface this window painted, kept for tests and for a
    /// later `GetDC` read. `None` before the first paint.
    pub paint: Option<Surface>,
    /// Set by `InvalidateRect` and by a state change that needs a repaint.
    pub dirty: bool,
}

impl Window {
    pub(super) fn new(kind: WindowKind, owner: u32, parent: u64, id: u32) -> Self {
        Self {
            kind,
            owner,
            parent,
            children: Vec::new(),
            id,
            rect: WindowRect::default(),
            style: 0,
            ex_style: 0,
            text: Vec::new(),
            menu: 0,
            creation_data: Vec::new(),
            dialog_proc: 0,
            default_id: 0,
            restore_default_id: 0,
            enabled: true,
            visible: false,
            showing: false,
            destroying: false,
            check: 0,
            list: ListBox::new(SelectionMode::Single),
            selection: (0, 0),
            edit: None,
            pending_notifications: Vec::new(),
            scroll: ScrollBar::new(),
            paint: None,
            dirty: false,
        }
    }

    pub(super) fn guest_entry(&self, state: &WindowState) -> Option<u64> {
        match self.kind {
            WindowKind::Guest(atom) => state.classes.get(&atom).map(|class| class.entry),
            WindowKind::System(_) => None,
        }
    }

    fn edit_units(&self) -> Vec<u16> {
        self.text.iter().map(|&byte| wide_from_ansi(byte)).collect()
    }

    fn edit_string(&self) -> String {
        String::from_utf16_lossy(&self.edit_units())
    }

    /// Rebuild the edit model when a caller writes the legacy text or
    /// selection fields directly. A model that already agrees keeps its
    /// focus, caret and scroll state.
    fn rebuild_edit_if_stale(&self) -> Edit {
        let units = self.edit_units();
        let selection = (
            self.selection.0.min(units.len() as u32),
            self.selection.1.min(units.len() as u32),
        );
        let ordered = if selection.0 <= selection.1 {
            (selection.0 as usize, selection.1 as usize)
        } else {
            (selection.1 as usize, selection.0 as usize)
        };
        if let Some(edit) = &self.edit
            && edit.units() == units.as_slice()
            && edit.selection() == ordered
        {
            return edit.clone();
        }
        let mut edit = Edit::new(self.style);
        edit.set_text(&self.edit_string());
        edit.set_selection(selection.0 as i32, selection.1 as i32);
        edit.clear_notifications();
        edit
    }

    /// Build the model a paint pass uses. The paint loop itself contains no
    /// edit state rules.
    pub(super) fn edit_for_render(&self) -> Option<Edit> {
        matches!(self.kind, WindowKind::System(SystemClass::Edit))
            .then(|| self.rebuild_edit_if_stale())
    }

    /// Prepare the mutable model at the start of an edit message.
    fn prepare_edit(&mut self) {
        if matches!(self.kind, WindowKind::System(SystemClass::Edit)) {
            let edit = self.rebuild_edit_if_stale();
            self.edit = Some(edit);
        }
    }

    /// Move the `EN_*` notices the model recorded into the pending list that
    /// `deliver_edit_notifications` posts to the parent.
    fn flush_edit_notifications(&mut self) {
        if let Some(edit) = &mut self.edit {
            self.pending_notifications.extend(
                edit.take_notifications()
                    .into_iter()
                    .map(|notice| notice.code()),
            );
        }
    }

    /// Apply one edit-control message to the model. Returns the message result
    /// and whether the control must repaint, or `None` for a message that is
    /// not part of the edit contract.
    fn handle_edit_message(
        &mut self,
        message: u64,
        wparam: u64,
        lparam: u64,
        memory: &mut GuestMemory,
    ) -> Option<(u64, bool)> {
        let editable = self.enabled;
        let edit = self.edit.as_mut()?;
        match message {
            WM_SETTEXT => {
                let text = match read_ansi_text(memory, lparam, MAX_WINDOW_TEXT_BYTES) {
                    Ok(text) => text,
                    Err(_) => return Some((0, false)),
                };
                edit.set_text(&ansi_string(&text));
                Some((1, true))
            }
            WM_SETFOCUS => {
                edit.set_focus(true);
                Some((0, true))
            }
            WM_KILLFOCUS => {
                edit.set_focus(false);
                Some((0, true))
            }
            WM_CHAR => {
                if !editable {
                    return Some((0, false));
                }
                let unit = wide_from_ansi(wparam as u8);
                let character = char::from_u32(u32::from(unit)).unwrap_or('\u{fffd}');
                let changed = edit.insert_char(character) > 0;
                Some((0, changed))
            }
            WM_KEYDOWN => {
                if !editable {
                    return Some((0, false));
                }
                let changed = match wparam {
                    VK_BACK => edit.backspace(),
                    VK_DELETE => edit.delete(),
                    VK_LEFT => edit.move_left(false),
                    VK_RIGHT => edit.move_right(false),
                    VK_UP => edit.move_up(false),
                    VK_DOWN => edit.move_down(false),
                    VK_HOME => edit.move_home(false),
                    VK_END => edit.move_end(false),
                    VK_RETURN if edit.style().multiline && edit.style().want_return => {
                        edit.insert_char('\n') > 0
                    }
                    _ => false,
                };
                Some((0, changed))
            }
            EM_SETSEL => {
                let start = wparam as i32;
                let end = lparam as i32;
                if start == -1 {
                    // Documented: a start of -1 deselects and keeps the caret.
                    let caret = edit.caret() as i32;
                    edit.set_selection(caret, caret);
                } else {
                    edit.set_selection(start, end);
                }
                Some((1, true))
            }
            EM_GETSEL => {
                let (start, end) = edit.selection();
                Some((start as u64 | ((end as u64) << 16), false))
            }
            EM_REPLACESEL => {
                let text = match read_ansi_text(memory, lparam, MAX_WINDOW_TEXT_BYTES) {
                    Ok(text) => text,
                    Err(_) => return Some((0, false)),
                };
                let accepted = edit.replace_str(&ansi_string(&text));
                Some((1, accepted > 0))
            }
            EM_LIMITTEXT => {
                edit.set_limit(wparam as usize);
                Some((0, false))
            }
            EM_GETLIMITTEXT => Some((edit.limit() as u64, false)),
            EM_GETMODIFY => Some((u64::from(edit.modified()), false)),
            EM_SETMODIFY => {
                edit.set_modified(wparam != 0);
                Some((0, false))
            }
            EM_GETLINECOUNT => Some((edit.line_count() as u64, false)),
            EM_LINEINDEX => {
                let line = wparam as i32;
                let line = if line < 0 {
                    edit.line_of_caret()
                } else {
                    line as usize
                };
                if line >= edit.line_count() {
                    Some((u64::MAX, false))
                } else {
                    Some((edit.line_start(line) as u64, false))
                }
            }
            EM_LINELENGTH => {
                let raw = wparam as i32;
                if raw > edit.len() as i32 {
                    return Some((0, false));
                }
                let index = if raw < 0 { edit.caret() } else { raw as usize };
                Some((edit.line_length(edit.line_of(index)) as u64, false))
            }
            EM_LINEFROMCHAR => {
                let raw = wparam as i32;
                let index = if raw < 0 {
                    edit.caret()
                } else {
                    (raw as usize).min(edit.len())
                };
                Some((edit.line_of(index) as u64, false))
            }
            EM_GETFIRSTVISIBLELINE => Some((edit.top_line() as u64, false)),
            EM_LINESCROLL => {
                // Documented order: the horizontal cell count in wParam, the
                // line count in lParam.
                edit.scroll_lines(wparam as i32, lparam as i32);
                Some((1, true))
            }
            EM_SCROLLCARET => {
                let inner_width = self.rect.width.saturating_sub(6).max(0);
                let inner_height = self.rect.height.saturating_sub(4).max(0);
                edit.ensure_caret_visible(inner_height, inner_width);
                Some((0, true))
            }
            EM_GETLINE => {
                let line = wparam as usize;
                if line >= edit.line_count() {
                    return Some((0, false));
                }
                let text = edit.units()[edit.line_start(line)..edit.line_end(line)].to_vec();
                let mut header = [0u8; 2];
                if memory.read_bytes(lparam, &mut header).is_err() {
                    return Some((0, false));
                }
                let capacity = usize::from(u16::from_le_bytes(header));
                if capacity == 0 {
                    return Some((0, false));
                }
                let copied = text.len().min(capacity);
                let mut bytes = Vec::with_capacity(copied * 2 + 2);
                for unit in &text[..copied] {
                    bytes.extend_from_slice(&unit.to_le_bytes());
                }
                if copied < capacity {
                    bytes.extend_from_slice(&0u16.to_le_bytes());
                }
                if memory.write_bytes(lparam, &bytes).is_err() {
                    return Some((0, false));
                }
                Some((copied as u64, false))
            }
            EM_SETPASSWORDCHAR => {
                // Microsoft documents that a multiline edit does not support
                // the password style or its messages.
                if edit.style().multiline {
                    return Some((0, false));
                }
                let password = if wparam == 0 {
                    None
                } else {
                    char::from_u32(u32::from(wide_from_ansi(wparam as u8)))
                };
                edit.set_password_char(password);
                Some((0, true))
            }
            EM_GETPASSWORDCHAR => {
                if edit.style().multiline {
                    return Some((0, false));
                }
                Some((
                    edit.password_char()
                        .map_or(0, |character| u64::from(u32::from(character))),
                    false,
                ))
            }
            EM_SETREADONLY => {
                edit.set_read_only(wparam != 0);
                Some((1, false))
            }
            EM_CANUNDO | EM_UNDO | EM_EMPTYUNDOBUFFER => Some((0, false)),
            _ => None,
        }
    }

    /// Copy model text and selection back to the legacy fields other services
    /// and older callers read.
    fn sync_edit_legacy(&mut self) {
        let Some(edit) = &self.edit else {
            return;
        };
        self.text = edit
            .units()
            .iter()
            .map(|&unit| ansi_from_wide(char::from_u32(u32::from(unit)).unwrap_or('?')))
            .collect();
        self.selection = (
            edit.anchor().min(u32::MAX as usize) as u32,
            edit.caret().min(u32::MAX as usize) as u32,
        );
    }

    /// Whole rows a list box can show, from its inner height and style.
    pub(super) fn list_visible_count(&self) -> usize {
        ListBox::visible_count(
            (self.rect.height - 2).max(0),
            self.style & LBS_NOINTEGRALHEIGHT != 0,
        )
    }
}

pub(super) struct WindowClass {
    name: Vec<u8>,
    instance: u64,
    entry: u64,
}

#[derive(Default)]
pub(super) struct WindowState {
    pub classes: BTreeMap<u16, WindowClass>,
    pub windows: BTreeMap<u64, Window>,
    pub last_window: u64,
    // An abandoned callback task can retire its guest allocation on the
    // next creation, when guest memory is available again.
    pub retired_scratch: Vec<u64>,
    // Device-context handles handed out by `BeginPaint` and `GetDC`.
    pub dcs: BTreeMap<u64, u64>,
    pub next_dc: u64,
}

impl WindowState {
    pub(super) fn owner_of(&self, hwnd: u64) -> Option<u32> {
        self.windows.get(&hwnd).map(|window| window.owner)
    }

    fn class_atom(&self, selector: ClassSelector, instance: u64) -> Option<u16> {
        match selector {
            ClassSelector::Atom(atom) => self
                .classes
                .get(&atom)
                .filter(|class| class.instance == instance)
                .map(|_| atom),
            ClassSelector::Name(name) => self.classes.iter().find_map(|(&atom, class)| {
                (class.instance == instance && class.name.eq_ignore_ascii_case(&name))
                    .then_some(atom)
            }),
        }
    }

    fn resolve_class(&self, selector: &ClassSelector, instance: u64) -> Option<WindowKind> {
        let system = match selector {
            ClassSelector::Atom(atom) => SystemClass::from_ordinal(*atom),
            ClassSelector::Name(name) => SystemClass::from_name(name),
        };
        if let Some(system) = system {
            return Some(WindowKind::System(system));
        }
        self.class_atom(selector.clone(), instance)
            .map(WindowKind::Guest)
    }

    pub(super) fn owned_window(&mut self, hwnd: u64, owner: u32) -> Result<&mut Window, u32> {
        let window = self
            .windows
            .get_mut(&hwnd)
            .ok_or(ERROR_INVALID_WINDOW_HANDLE)?;
        if window.owner != owner {
            return Err(ERROR_WINDOW_OF_OTHER_THREAD);
        }
        Ok(window)
    }

    /// Find a child window of `parent` whose control identifier is `id`.
    pub(super) fn dialog_item(&self, parent: u64, id: u32) -> Option<u64> {
        self.windows.get(&parent).and_then(|window| {
            window
                .children
                .iter()
                .copied()
                .find(|child| self.windows.get(child).is_some_and(|item| item.id == id))
        })
    }

    /// Absolute screen origin, summing the relative origins of the parents.
    pub(super) fn absolute_origin(&self, hwnd: u64) -> (i32, i32) {
        let mut origin = (0i32, 0i32);
        let mut cursor = hwnd;
        let mut guard = 0;
        while let Some(window) = self.windows.get(&cursor) {
            origin.0 = origin.0.saturating_add(window.rect.x);
            origin.1 = origin.1.saturating_add(window.rect.y);
            if window.parent == 0 || guard >= 64 {
                break;
            }
            cursor = window.parent;
            guard += 1;
        }
        origin
    }

    fn guest_class_by_name(&self, name: &[u8]) -> Option<u16> {
        self.classes
            .iter()
            .find_map(|(&atom, class)| class.name.eq_ignore_ascii_case(name).then_some(atom))
    }

    /// Remove `hwnd` and every descendant, returning the removed handles.
    fn remove_subtree(&mut self, hwnd: u64) -> Vec<u64> {
        let mut removed = Vec::new();
        let mut pending = vec![hwnd];
        while let Some(handle) = pending.pop() {
            let Some(window) = self.windows.remove(&handle) else {
                continue;
            };
            pending.extend(window.children.iter().copied());
            if let Some(parent) = self.windows.get_mut(&window.parent) {
                parent.children.retain(|child| *child != handle);
            }
            removed.push(handle);
        }
        removed
    }
}

#[derive(Clone)]
enum ClassSelector {
    Atom(u16),
    Name(Vec<u8>),
}

fn class_name(memory: &GuestMemory, address: u64) -> Result<Vec<u8>, u32> {
    if address == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut name = Vec::new();
    for offset in 0..=MAX_CLASS_NAME_BYTES {
        let byte = memory
            .read_u8(address.checked_add(offset).ok_or(ERROR_NOACCESS)?)
            .map_err(|_| ERROR_NOACCESS)?;
        match byte {
            0 if !name.is_empty() => return Ok(name),
            1..=127 => name.push(byte),
            _ => return Err(ERROR_INVALID_PARAMETER),
        }
    }
    Err(ERROR_INVALID_PARAMETER)
}

fn class_selector(memory: &GuestMemory, address: u64) -> Result<ClassSelector, u32> {
    if (1..=u64::from(u16::MAX)).contains(&address) {
        return Ok(ClassSelector::Atom(address as u16));
    }
    class_name(memory, address).map(ClassSelector::Name)
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

/// Decode Windows-1252 bytes as one character per byte, as the ANSI text
/// messages do.
fn ansi_string(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&byte| char::from_u32(u32::from(wide_from_ansi(byte))).unwrap_or('\u{fffd}'))
        .collect()
}

pub(super) fn refuse(state: &ServicesState, teb: u64, error: u32) -> CallbackStart {
    state.set_last_error(teb, error);
    CallbackStart::Return(0)
}

#[cfg(test)]
#[path = "windows_tests.rs"]
mod tests;

/// One guest-class child created from a dialog template. The dialog entry
/// point materialises its `CREATESTRUCT` and creation data before any child
/// procedure runs.
pub(super) struct DialogChildSeed {
    pub hwnd: u64,
    pub entry: u64,
    pub style: u32,
    pub ex_style: u32,
    pub rect: WindowRect,
    pub text: Vec<u8>,
    pub class_name: Vec<u8>,
    pub creation_data: Vec<u8>,
}

/// The dialog handle and the guest-class children that need a creation
/// callback. Built-in controls are complete as soon as they are inserted.
pub(super) struct DialogCreation {
    pub hwnd: u64,
    pub children: Vec<DialogChildSeed>,
}

/// Create a modeless dialog and its controls from a parsed template.
///
/// The caller owns the `WM_INITDIALOG` delivery. Control classes are the
/// template ordinals 0x80 to 0x85, a registered guest class name, or the
/// static class for an empty class field. A title stored as a resource
/// ordinal cannot be read because Xenora has no resource loader in this path,
/// so such a control starts with empty text.
pub(super) fn create_dialog(
    windows: &Arc<Mutex<WindowState>>,
    owner: u32,
    parent: u64,
    template: &xenora_ui_controls::dialog::DialogTemplate,
    base: xenora_ui_controls::dialog::BaseUnits,
) -> Result<DialogCreation, u32> {
    use xenora_ui_controls::clipboard::ansi_from_wide;
    use xenora_ui_controls::dialog::{DialogRect, TemplateReference, map_dialog_rect};

    let mut windows = windows.lock().expect("guest windows");
    if windows
        .windows
        .len()
        .saturating_add(template.items.len() + 1)
        > MAX_WINDOWS
    {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    let next_handle = |windows: &mut WindowState| -> Result<u64, u32> {
        let handle = windows
            .last_window
            .max(FIRST_WINDOW - 1)
            .checked_add(1)
            .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        windows.last_window = handle;
        Ok(handle)
    };
    let dialog_rect = map_dialog_rect(
        DialogRect {
            x: template.rect.x,
            y: template.rect.y,
            width: template.rect.width,
            height: template.rect.height,
        },
        base,
    )
    .ok_or(ERROR_INVALID_PARAMETER)?;
    let hwnd = next_handle(&mut windows)?;
    let mut dialog = Window::new(WindowKind::System(SystemClass::Dialog), owner, parent, 0);
    dialog.rect = WindowRect {
        x: dialog_rect.x,
        y: dialog_rect.y,
        width: dialog_rect.width,
        height: dialog_rect.height,
    };
    dialog.style = template.style;
    dialog.ex_style = template.extended_style;
    dialog.text = template.title.chars().map(ansi_from_wide).collect();
    dialog.visible = template.style & WS_VISIBLE != 0;
    windows.windows.insert(hwnd, dialog);
    if parent != 0
        && let Some(parent_window) = windows.windows.get_mut(&parent)
    {
        parent_window.children.push(hwnd);
    }
    let mut guest_children = Vec::new();
    let created = (|| -> Result<(), u32> {
        for item in &template.items {
            let mut guest_class_name = Vec::new();
            let kind = match &item.class {
                TemplateReference::Ordinal(ordinal) => SystemClass::from_ordinal(*ordinal)
                    .map(WindowKind::System)
                    .ok_or(ERROR_CANNOT_FIND_WND_CLASS)?,
                TemplateReference::Name(name) => {
                    let bytes = name.as_bytes();
                    match SystemClass::from_name(bytes) {
                        Some(class) => WindowKind::System(class),
                        None => {
                            guest_class_name = bytes.to_vec();
                            WindowKind::Guest(
                                windows
                                    .guest_class_by_name(bytes)
                                    .ok_or(ERROR_CANNOT_FIND_WND_CLASS)?,
                            )
                        }
                    }
                }
                TemplateReference::None => WindowKind::System(SystemClass::Static),
            };
            let rect = map_dialog_rect(
                DialogRect {
                    x: item.rect.x,
                    y: item.rect.y,
                    width: item.rect.width,
                    height: item.rect.height,
                },
                base,
            )
            .ok_or(ERROR_INVALID_PARAMETER)?;
            let child = next_handle(&mut windows)?;
            let mut control = Window::new(kind, owner, hwnd, item.id);
            control.rect = WindowRect {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
            };
            control.style = item.style;
            control.ex_style = item.extended_style;
            if matches!(kind, WindowKind::System(SystemClass::Edit)) {
                control.edit = Some(Edit::new(item.style));
            }
            control.creation_data = item.creation_data.clone();
            control.text = match &item.title {
                TemplateReference::Name(name) => name.chars().map(ansi_from_wide).collect(),
                _ => Vec::new(),
            };
            control.enabled = item.style & WS_DISABLED == 0;
            control.visible = item.style & WS_VISIBLE != 0;
            control.check = 0;
            let child_text = control.text.clone();
            let child_rect = control.rect;
            windows.windows.insert(child, control);
            if let Some(dialog_window) = windows.windows.get_mut(&hwnd) {
                dialog_window.children.push(child);
            }
            if matches!(kind, WindowKind::Guest(_))
                && let Some(entry) = windows.windows[&child].guest_entry(&windows)
            {
                guest_children.push(DialogChildSeed {
                    hwnd: child,
                    entry,
                    style: item.style,
                    ex_style: item.extended_style,
                    rect: child_rect,
                    text: child_text,
                    class_name: guest_class_name,
                    creation_data: item.creation_data.clone(),
                });
            }
        }
        Ok(())
    })();
    if let Err(error) = created {
        windows.remove_subtree(hwnd);
        return Err(error);
    }
    // The first enabled, visible default push button is the initial default.
    // `DM_SETDEFID` can change it, including to an identifier with no control.
    let default_id = windows
        .windows
        .get(&hwnd)
        .and_then(|dialog| {
            dialog.children.iter().copied().find_map(|child| {
                windows.windows.get(&child).and_then(|window| {
                    (window.enabled && window.visible && window.style & 0x000f == BS_DEFPUSHBUTTON)
                        .then_some(u64::from(window.id))
                })
            })
        })
        .unwrap_or(0);
    if let Some(dialog) = windows.windows.get_mut(&hwnd) {
        dialog.default_id = default_id;
        dialog.restore_default_id = default_id;
    }
    Ok(DialogCreation {
        hwnd,
        children: guest_children,
    })
}

/// Read a NUL-terminated ANSI string from guest memory.
pub(super) fn read_ansi_text(
    memory: &GuestMemory,
    address: u64,
    limit: usize,
) -> Result<Vec<u8>, u32> {
    if address == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut text = Vec::new();
    while text.len() < limit {
        let byte = memory
            .read_u8(
                address
                    .checked_add(text.len() as u64)
                    .ok_or(ERROR_NOACCESS)?,
            )
            .map_err(|_| ERROR_NOACCESS)?;
        if byte == 0 {
            return Ok(text);
        }
        text.push(byte);
    }
    Err(ERROR_INVALID_PARAMETER)
}

/// Write one ANSI string with its terminating null, never past `capacity`
/// bytes. Returns the number of characters copied without the null.
pub(super) fn write_ansi_text(
    memory: &mut GuestMemory,
    address: u64,
    capacity: u32,
    text: &[u8],
) -> Result<u32, u32> {
    if capacity == 0 {
        return Ok(0);
    }
    if address == 0 {
        return Err(ERROR_NOACCESS);
    }
    let capacity = capacity as usize;
    let copied = text.len().min(capacity - 1);
    let mut bytes = text[..copied].to_vec();
    bytes.push(0);
    memory
        .write_bytes(address, &bytes)
        .map_err(|_| ERROR_NOACCESS)?;
    Ok(copied as u32)
}

fn register_class(
    windows: &Arc<Mutex<WindowState>>,
    state: &ServicesState,
    teb: u64,
    memory: &GuestMemory,
    address: u64,
) -> Result<u64, ExitReason> {
    let mut bytes = [0; WINDOW_CLASS_SIZE];
    if address == 0 || memory.read_bytes(address, &mut bytes).is_err() {
        return state.fail(teb, ERROR_NOACCESS, 0);
    }
    let entry = read_u64(&bytes, 8);
    if read_u32(&bytes, 0) as usize != WINDOW_CLASS_SIZE
        || entry == 0
        || memory.fetch_instruction_byte(entry).is_err()
    {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    // The headless model has no extra window/class storage, icons, brush,
    // system cursor or menu. Redraw style bits require an actual surface.
    if read_u32(&bytes, 4) != 0
        || read_u64(&bytes, 16) != 0
        || [32, 40, 48, 56, 72]
            .into_iter()
            .any(|offset| read_u64(&bytes, offset) != 0)
    {
        return state.fail(teb, ERROR_NOT_SUPPORTED, 0);
    }
    let name = match class_name(memory, read_u64(&bytes, 64)) {
        Ok(name) => name,
        Err(error) => return state.fail(teb, error, 0),
    };
    // The predefined control classes always exist and cannot be replaced.
    if SystemClass::from_name(&name).is_some() {
        return state.fail(teb, ERROR_CLASS_ALREADY_EXISTS, 0);
    }
    let instance = read_u64(&bytes, 24);
    let mut windows = windows.lock().expect("guest windows");
    if windows
        .classes
        .values()
        .any(|class| class.instance == instance && class.name.eq_ignore_ascii_case(&name))
    {
        return state.fail(teb, ERROR_CLASS_ALREADY_EXISTS, 0);
    }
    let Some(atom) = CLASS_ATOMS
        .clone()
        .find(|atom| !windows.classes.contains_key(atom))
    else {
        return state.fail(teb, ERROR_NOT_ENOUGH_MEMORY, 0);
    };
    windows.classes.insert(
        atom,
        WindowClass {
            name,
            instance,
            entry,
        },
    );
    Ok(u64::from(atom))
}

#[derive(Clone)]
pub(super) struct Desktop {
    pub windows: Arc<Mutex<WindowState>>,
    pub queues: Arc<Mutex<MessageQueues>>,
    pub state: Arc<ServicesState>,
    pub shared: Arc<Mutex<super::desktop::DesktopState>>,
}

impl Desktop {
    /// Move the edit model's focus with the thread focus map. A system edit
    /// records the matching `EN_SETFOCUS` or `EN_KILLFOCUS`, and its parent
    /// receives the posted `WM_COMMAND`.
    pub(super) fn sync_edit_focus(&self, thread: u32, previous: u64, target: u64) {
        if previous == target {
            return;
        }
        for (hwnd, focused) in [(previous, false), (target, true)] {
            if hwnd == 0 {
                continue;
            }
            let changed = {
                let mut windows = self.windows.lock().expect("guest windows");
                let Some(window) = windows.windows.get_mut(&hwnd) else {
                    continue;
                };
                if window.owner != thread
                    || !matches!(window.kind, WindowKind::System(SystemClass::Edit))
                {
                    continue;
                }
                window.prepare_edit();
                let changed = window
                    .edit
                    .as_ref()
                    .is_some_and(|edit| edit.focused() != focused);
                if let Some(edit) = &mut window.edit {
                    edit.set_focus(focused);
                }
                window.flush_edit_notifications();
                window.sync_edit_legacy();
                changed
            };
            if changed {
                let _ =
                    super::paint::render(&mut self.windows.lock().expect("guest windows"), hwnd);
            }
            deliver_edit_notifications(self, hwnd);
        }
    }

    /// Replace the text of one window and keep an edit model, its parent and
    /// its notifications in step. Returns `false` for an unknown handle.
    pub(super) fn set_window_text(&self, hwnd: u64, text: Vec<u8>) -> bool {
        let (parent, is_edit) = {
            let mut windows = self.windows.lock().expect("guest windows");
            let Some(window) = windows.windows.get_mut(&hwnd) else {
                return false;
            };
            window.text = text;
            let is_edit = matches!(window.kind, WindowKind::System(SystemClass::Edit));
            if is_edit {
                if let Some(edit) = &mut window.edit {
                    edit.set_text(&ansi_string(&window.text));
                }
                window.flush_edit_notifications();
                window.sync_edit_legacy();
            } else {
                window.selection = (window.text.len() as u32, window.text.len() as u32);
            }
            (window.parent, is_edit)
        };
        if is_edit {
            let _ = super::paint::render(
                &mut self.windows.lock().expect("guest windows"),
                if parent != 0 { parent } else { hwnd },
            );
            deliver_edit_notifications(self, hwnd);
        }
        true
    }

    pub(super) fn reap_exited_windows(&self, state: &ServicesState, memory: &mut GuestMemory) {
        let mut windows = self.windows.lock().expect("guest windows");
        for scratch in windows.retired_scratch.drain(..) {
            memory.release_heap_allocation(PROCESS_HEAP, scratch);
        }
        let mut retired = Vec::new();
        {
            let threads = state.threads.lock().expect("guest thread table");
            let scheduled = state.hooks.is_attached();
            let stale: Vec<u64> = windows
                .windows
                .iter()
                .filter(|(_, window)| {
                    let live = if scheduled {
                        threads.threads.contains_key(&window.owner)
                    } else {
                        window.owner == state.thread_id
                    };
                    !live
                })
                .map(|(&hwnd, _)| hwnd)
                .collect();
            for hwnd in stale {
                if windows.windows.contains_key(&hwnd) {
                    retired.extend(windows.remove_subtree(hwnd));
                }
            }
        }
        if !retired.is_empty() {
            let mut queues = self.queues.lock().expect("guest message queues");
            for hwnd in retired {
                discard_window_messages(&mut queues, hwnd);
            }
        }
    }

    /// Keep guest allocations for release on the next creation, when memory
    /// is available again. A callback task may drop without a memory handle.
    pub(super) fn retire_allocations(&self, allocations: impl IntoIterator<Item = u64>) {
        self.windows
            .lock()
            .expect("guest windows")
            .retired_scratch
            .extend(allocations);
    }

    pub(super) fn remove_window(&self, hwnd: u64, retired_scratch: Option<u64>) {
        let mut windows = self.windows.lock().expect("guest windows");
        if let Some(scratch) = retired_scratch {
            windows.retired_scratch.push(scratch);
        }
        let removed = windows.remove_subtree(hwnd);
        let mut queues = self.queues.lock().expect("guest message queues");
        for handle in removed {
            discard_window_messages(&mut queues, handle);
        }
    }
}

struct WindowCallback {
    desktop: Desktop,
    hwnd: u64,
    entry: u64,
}

impl WindowCallback {
    fn next(&self, message: u64, wparam: u64, lparam: u64) -> CallbackStep {
        CallbackStep::Call {
            entry: self.entry,
            args: [self.hwnd, message, wparam, lparam],
        }
    }
}

#[derive(Clone, Copy)]
enum CreatePhase {
    Nonclient,
    Client,
    RejectedDestroy,
    RejectedNonclient,
}

struct CreateTask {
    window: WindowCallback,
    scratch: Option<u64>,
    phase: CreatePhase,
    committed: bool,
}

impl Drop for CreateTask {
    fn drop(&mut self) {
        if !self.committed {
            self.window
                .desktop
                .remove_window(self.window.hwnd, self.scratch);
        }
    }
}

impl CallbackTask for CreateTask {
    fn resume(
        &mut self,
        result: u64,
        _: u64,
        memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        let mut windows = self.window.desktop.windows.lock().expect("guest windows");
        let window = windows.windows.get_mut(&self.window.hwnd);
        if window.is_some() && matches!(self.phase, CreatePhase::Nonclient) && result != 0 {
            self.phase = CreatePhase::Client;
            return Ok(self
                .window
                .next(WM_CREATE, 0, self.scratch.expect("creation scratch")));
        }
        if let Some(scratch) = self.scratch.take() {
            memory.release_heap_allocation(PROCESS_HEAP, scratch);
        }
        let Some(window) = window else {
            return Ok(CallbackStep::Return(0));
        };
        match self.phase {
            CreatePhase::Nonclient => {
                window.destroying = true;
                self.phase = CreatePhase::RejectedNonclient;
                Ok(self.window.next(WM_NCDESTROY, 0, 0))
            }
            CreatePhase::Client if result == u64::MAX => {
                window.destroying = true;
                self.phase = CreatePhase::RejectedDestroy;
                Ok(self.window.next(WM_DESTROY, 0, 0))
            }
            CreatePhase::Client => {
                self.committed = true;
                Ok(CallbackStep::Return(self.window.hwnd))
            }
            CreatePhase::RejectedDestroy => {
                self.phase = CreatePhase::RejectedNonclient;
                Ok(self.window.next(WM_NCDESTROY, 0, 0))
            }
            CreatePhase::RejectedNonclient => Ok(CallbackStep::Return(0)),
        }
    }
}

fn start_creation(
    desktop: &Desktop,
    state: &ServicesState,
    args: &Win64Args,
    teb: u64,
    memory: &mut GuestMemory,
) -> Result<CallbackStart, ExitReason> {
    let mut stack = [0; 8];
    for (index, slot) in stack.iter_mut().enumerate() {
        *slot = args
            .get(index + 4, memory)
            .map_err(ExitReason::MemoryFault)?;
    }
    let [x, y, width, height, parent, menu, instance, params] = stack;
    let style = args.r9 as u32;
    let exstyle = args.rcx as u32;
    if exstyle != 0 {
        return Ok(refuse(state, teb, ERROR_NOT_SUPPORTED));
    }
    if parent == 0 {
        // A top-level window keeps the original bounded shape.
        if style & !WS_OVERLAPPEDWINDOW != 0 || menu != 0 {
            return Ok(refuse(state, teb, ERROR_NOT_SUPPORTED));
        }
    } else if style & WS_CHILD == 0 {
        return Ok(refuse(state, teb, ERROR_INVALID_PARAMETER));
    }
    let selector = match class_selector(memory, args.rdx) {
        Ok(selector) => selector,
        Err(error) => return Ok(refuse(state, teb, error)),
    };
    let owner = state.thread_id_of(teb);
    desktop.reap_exited_windows(state, memory);
    let mut windows = desktop.windows.lock().expect("guest windows");
    if parent != 0 {
        match windows.windows.get(&parent) {
            Some(window) if window.owner == owner && !window.destroying => {}
            Some(_) => return Ok(refuse(state, teb, ERROR_INVALID_WINDOW_HANDLE)),
            None => return Ok(refuse(state, teb, ERROR_INVALID_WINDOW_HANDLE)),
        }
    }
    let Some(kind) = windows.resolve_class(&selector, instance) else {
        return Ok(refuse(state, teb, ERROR_CANNOT_FIND_WND_CLASS));
    };
    if windows.windows.len() >= MAX_WINDOWS {
        return Ok(refuse(state, teb, ERROR_NOT_ENOUGH_MEMORY));
    }
    let Some(hwnd) = windows.last_window.max(FIRST_WINDOW - 1).checked_add(1) else {
        return Ok(refuse(state, teb, ERROR_NOT_ENOUGH_MEMORY));
    };
    let mut window = Window::new(kind, owner, parent, menu as u32);
    window.rect = WindowRect {
        x: x as i32,
        y: y as i32,
        width: width as i32,
        height: height as i32,
    };
    window.style = style;
    window.ex_style = exstyle;
    if matches!(kind, WindowKind::System(SystemClass::Edit)) {
        window.edit = Some(Edit::new(style));
    }
    // A system control starts with the title the caller passed to
    // CreateWindowExA; the creation callback never receives it otherwise.
    if args.r8 != 0
        && let Ok(text) = read_ansi_text(memory, args.r8, MAX_WINDOW_TEXT_BYTES)
    {
        window.text = text;
        if let Some(edit) = &mut window.edit {
            edit.set_text(&ansi_string(&window.text));
            // The control does not exist for a parent yet, so this creation
            // text records no EN_* notice.
            edit.clear_notifications();
        }
        window.selection = (window.text.len() as u32, window.text.len() as u32);
    }
    window.visible = style & WS_VISIBLE != 0;
    window.enabled = style & WS_DISABLED == 0;
    windows.windows.insert(hwnd, window);
    if parent != 0
        && let Some(parent_window) = windows.windows.get_mut(&parent)
    {
        parent_window.children.push(hwnd);
    }
    windows.last_window = hwnd;
    let entry = windows.windows[&hwnd].guest_entry(&windows);
    let mut bytes = [0; 80];
    for (offset, value) in [
        (0, params),
        (8, instance),
        (16, menu),
        (24, parent),
        (56, args.r8),
        (64, args.rdx),
    ] {
        bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }
    for (offset, value) in [
        (32, height as u32),
        (36, width as u32),
        (40, y as u32),
        (44, x as u32),
        (48, style),
        (72, exstyle),
    ] {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    let Some(entry) = entry else {
        // A system control runs no guest procedure: its messages are
        // handled by the host control model.
        return Ok(CallbackStart::Return(hwnd));
    };
    let scratch = match memory.map_heap_allocation(PROCESS_HEAP, bytes.len()) {
        Ok(scratch) => scratch,
        Err(_) => {
            windows.windows.remove(&hwnd);
            return Ok(refuse(state, teb, ERROR_NOT_ENOUGH_MEMORY));
        }
    };
    if let Err(error) = memory.write_bytes(scratch, &bytes) {
        memory.release_heap_allocation(PROCESS_HEAP, scratch);
        windows.windows.remove(&hwnd);
        return Err(ExitReason::MemoryFault(error));
    }
    drop(windows);
    let task = CreateTask {
        window: WindowCallback {
            desktop: desktop.clone(),
            hwnd,
            entry,
        },
        scratch: Some(scratch),
        phase: CreatePhase::Nonclient,
        committed: false,
    };
    Ok(CallbackStart::Call {
        task: Box::new(task),
        entry,
        args: [hwnd, WM_NCCREATE, 0, scratch],
    })
}

struct DestroyTask {
    window: WindowCallback,
    after_destroy: bool,
    result: u64,
}

impl Drop for DestroyTask {
    fn drop(&mut self) {
        self.window.desktop.remove_window(self.window.hwnd, None);
    }
}

impl CallbackTask for DestroyTask {
    fn resume(&mut self, _: u64, _: u64, _: &mut GuestMemory) -> Result<CallbackStep, ExitReason> {
        if self.after_destroy {
            return Ok(CallbackStep::Return(self.result));
        }
        self.after_destroy = true;
        Ok(self.window.next(WM_NCDESTROY, 0, 0))
    }
}

fn start_destruction(
    desktop: &Desktop,
    state: &ServicesState,
    teb: u64,
    hwnd: u64,
    result: u64,
) -> CallbackStart {
    let owner = state.thread_id_of(teb);
    let mut windows = desktop.windows.lock().expect("guest windows");
    let (entry, destroying) = match windows.windows.get(&hwnd) {
        Some(window) if window.owner == owner => (window.guest_entry(&windows), window.destroying),
        Some(_) => return refuse(state, teb, ERROR_WINDOW_OF_OTHER_THREAD),
        None => return refuse(state, teb, ERROR_INVALID_WINDOW_HANDLE),
    };
    if destroying {
        return refuse(state, teb, ERROR_INVALID_WINDOW_HANDLE);
    }
    if let Some(window) = windows.windows.get_mut(&hwnd) {
        window.destroying = true;
        window.visible = false;
    }
    let Some(entry) = entry else {
        windows.remove_subtree(hwnd);
        return CallbackStart::Return(result);
    };
    let task = DestroyTask {
        window: WindowCallback {
            desktop: desktop.clone(),
            hwnd,
            entry,
        },
        after_destroy: false,
        result,
    };
    CallbackStart::Call {
        task: Box::new(task),
        entry,
        args: [hwnd, WM_DESTROY, 0, 0],
    }
}

/// Calls a dialog or guest window procedure and gives an unhandled message
/// the same host fallback as `DefWindowProc`.
struct MessageTask {
    desktop: Desktop,
    hwnd: u64,
    message: u64,
    wparam: u64,
    lparam: u64,
    /// The dialog-navigation task started by an unhandled `WM_NEXTDLGCTL`.
    inner: Option<Box<dyn CallbackTask>>,
}

impl CallbackTask for MessageTask {
    fn resume(
        &mut self,
        mut result: u64,
        teb: u64,
        memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        if let Some(mut inner) = self.inner.take() {
            match inner.resume(result, teb, memory)? {
                CallbackStep::Call { entry, args } => {
                    self.inner = Some(inner);
                    return Ok(CallbackStep::Call { entry, args });
                }
                CallbackStep::Return(value) => {
                    if self.message == WM_NEXTDLGCTL {
                        return Ok(CallbackStep::Return(value));
                    }
                    result = value;
                }
            }
        }
        if result == 0 && self.message == WM_NEXTDLGCTL {
            if let Some(next) = super::dialogs::begin_next_dialog_control(
                &self.desktop,
                self.hwnd,
                teb,
                self.wparam,
                self.lparam,
                memory,
            )? {
                match next.step {
                    CallbackStep::Call { entry, args } => {
                        self.inner = Some(next.task);
                        return Ok(CallbackStep::Call { entry, args });
                    }
                    CallbackStep::Return(value) => return Ok(CallbackStep::Return(value)),
                }
            }
            return Ok(CallbackStep::Return(0));
        }
        if result == 0 {
            if let Some(system) = dispatch_system_message(
                &self.desktop.windows,
                self.hwnd,
                self.message,
                self.wparam,
                self.lparam,
                memory,
            ) {
                deliver_edit_notifications(&self.desktop, self.hwnd);
                return Ok(CallbackStep::Return(system));
            }
            if self.message == WM_NCCREATE {
                return Ok(CallbackStep::Return(1));
            }
        }
        Ok(CallbackStep::Return(result))
    }
}

/// Deliver one message to its owner thread's dialog procedure, guest window
/// procedure or host system model. Both `SendMessage` and `DispatchMessage`
/// use this path so a posted command reaches a dialog procedure.
#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_to_window(
    desktop: &Desktop,
    state: &ServicesState,
    teb: u64,
    hwnd: u64,
    message: u64,
    wparam: u64,
    lparam: u64,
    memory: &mut GuestMemory,
) -> Result<CallbackStart, ExitReason> {
    let owner = state.thread_id_of(teb);
    let target = {
        let windows = desktop.windows.lock().expect("guest windows");
        windows.windows.get(&hwnd).map(|window| {
            (
                window.owner,
                window.dialog_proc,
                window.kind,
                window.guest_entry(&windows),
            )
        })
    };
    let Some((window_owner, dialog_proc, kind, entry)) = target else {
        return Ok(refuse(state, teb, ERROR_INVALID_WINDOW_HANDLE));
    };
    if window_owner != owner {
        return Ok(refuse(state, teb, ERROR_WINDOW_OF_OTHER_THREAD));
    }
    // A direct `BM_CLICK` changes the automatic state here and then delivers
    // the parent `BN_CLICKED` command through the normal dispatch path, so a
    // guest dialog procedure sees it before `SendMessage` returns.
    if matches!(kind, WindowKind::System(SystemClass::Button)) && message == BM_CLICK {
        let clicked = {
            let mut windows = desktop.windows.lock().expect("guest windows");
            click_system_button(&mut windows, hwnd)
        };
        let Some((id, parent)) = clicked else {
            return Ok(CallbackStart::Return(0));
        };
        return dispatch_to_window(desktop, state, teb, parent, WM_COMMAND, id, hwnd, memory);
    }
    // The edit control answers the documented selection and clipboard
    // shortcuts itself. A runtime with no host keyboard reads the control
    // state the guest stores; a `WM_CHAR` control code covers a guest that
    // sends the translated character instead.
    if matches!(kind, WindowKind::System(SystemClass::Edit)) {
        let (control_down, shift_down) = {
            let shared = desktop.shared.lock().expect("desktop state");
            (
                shared.key_state(window_owner, VK_CONTROL as u32) & 0x80 != 0,
                shared.key_state(window_owner, VK_SHIFT as u32) & 0x80 != 0,
            )
        };
        // One action code per shortcut: 1 select all, 2 copy, 3 cut,
        // 4 paste and 5 clear. The clipboard messages and the translated
        // WM_CHAR control codes cover a guest that sends no key state.
        let action = match message {
            WM_KEYDOWN if control_down => match wparam {
                0x41 => 1,
                0x43 => 2,
                0x58 => 3,
                0x56 => 4,
                _ => 0,
            },
            WM_CHAR => match wparam {
                0x01 => 1,
                0x03 => 2,
                0x18 => 3,
                0x16 => 4,
                _ => 0,
            },
            WM_COPY => 2,
            WM_CUT => 3,
            WM_PASTE => 4,
            WM_CLEAR => 5,
            _ => 0,
        };
        if action != 0 {
            edit_apply_action(desktop, window_owner, hwnd, action);
            deliver_edit_notifications(desktop, hwnd);
            return Ok(CallbackStart::Return(0));
        }
        // Shift with a navigation key extends the selection from its anchor.
        if message == WM_KEYDOWN
            && shift_down
            && matches!(
                wparam,
                VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_HOME | VK_END
            )
        {
            edit_extend_selection(desktop, hwnd, wparam);
            deliver_edit_notifications(desktop, hwnd);
            return Ok(CallbackStart::Return(0));
        }
    }
    let procedure = if dialog_proc != 0 {
        Some(dialog_proc)
    } else if matches!(kind, WindowKind::Guest(_)) {
        entry
    } else {
        None
    };
    if let Some(entry) = procedure {
        return Ok(CallbackStart::Call {
            task: Box::new(MessageTask {
                desktop: desktop.clone(),
                hwnd,
                message,
                wparam,
                lparam,
                inner: None,
            }),
            entry,
            args: [hwnd, message, wparam, lparam],
        });
    }
    if let Some(result) =
        dispatch_system_message(&desktop.windows, hwnd, message, wparam, lparam, memory)
    {
        deliver_edit_notifications(desktop, hwnd);
        return Ok(CallbackStart::Return(result));
    }
    Ok(CallbackStart::Return(u64::from(message == WM_NCCREATE)))
}

struct ShowTask {
    windows: Arc<Mutex<WindowState>>,
    hwnd: u64,
    previous: bool,
    show: bool,
}

impl Drop for ShowTask {
    fn drop(&mut self) {
        let mut windows = self.windows.lock().expect("guest windows");
        if let Some(window) = windows.windows.get_mut(&self.hwnd) {
            window.showing = false;
        }
    }
}

impl CallbackTask for ShowTask {
    fn resume(&mut self, _: u64, _: u64, _: &mut GuestMemory) -> Result<CallbackStep, ExitReason> {
        let mut windows = self.windows.lock().expect("guest windows");
        if let Some(window) = windows.windows.get_mut(&self.hwnd)
            && !window.destroying
        {
            window.visible = self.show;
        }
        Ok(CallbackStep::Return(u64::from(self.previous)))
    }
}

fn is_auto_radiobutton(window: &Window) -> bool {
    matches!(window.kind, WindowKind::System(SystemClass::Button))
        && window.style & BS_TYPEMASK == BS_AUTORADIOBUTTON
}

/// The `WS_GROUP`-delimited group that contains `index`. The first control of
/// a group carries `WS_GROUP`; the group ends before the next such control.
pub(super) fn group_bounds(
    windows: &WindowState,
    children: &[u64],
    index: usize,
) -> (usize, usize) {
    let mut start = 0;
    for position in (0..=index).rev() {
        if windows
            .windows
            .get(&children[position])
            .is_some_and(|window| window.style & WS_GROUP != 0)
        {
            start = position;
            break;
        }
    }
    let mut end = children.len();
    for (position, child) in children.iter().enumerate().skip(index + 1) {
        if windows
            .windows
            .get(child)
            .is_some_and(|window| window.style & WS_GROUP != 0)
        {
            end = position;
            break;
        }
    }
    (start, end)
}

/// Apply the documented automatic state change of a system button and return
/// the identifier and parent for its `BN_CLICKED` notification. A disabled,
/// invisible or parentless button does nothing.
pub(super) fn click_system_button(windows: &mut WindowState, control: u64) -> Option<(u64, u64)> {
    let (kind, style, id, parent, enabled, visible) = {
        let window = windows.windows.get(&control)?;
        (
            window.kind,
            window.style,
            window.id,
            window.parent,
            window.enabled,
            window.visible,
        )
    };
    if kind != WindowKind::System(SystemClass::Button) || !enabled || !visible || parent == 0 {
        return None;
    }
    match style & BS_TYPEMASK {
        BS_AUTOCHECKBOX => {
            if let Some(window) = windows.windows.get_mut(&control) {
                window.check = u32::from(window.check == 0);
            }
        }
        BS_AUTO3STATE => {
            if let Some(window) = windows.windows.get_mut(&control) {
                window.check = (window.check + 1) % 3;
            }
        }
        BS_AUTORADIOBUTTON => {
            let children = windows.windows.get(&parent)?.children.clone();
            let index = children.iter().position(|child| *child == control)?;
            let (start, end) = group_bounds(windows, &children, index);
            for child in &children[start..end] {
                if *child != control
                    && windows.windows.get(child).is_some_and(is_auto_radiobutton)
                    && let Some(window) = windows.windows.get_mut(child)
                {
                    window.check = 0;
                }
            }
            if let Some(window) = windows.windows.get_mut(&control) {
                window.check = 1;
            }
        }
        _ => {}
    }
    Some((u64::from(id), parent))
}

/// The documented default `WM_GETDLGCODE` answer of a predefined control.
///
/// A button asks for no navigation key, so the dialog manager owns Tab, the
/// arrows, Space and Enter. An edit keeps characters and `EM_SETSEL`; a list
/// box, combo box and scroll bar keep the arrow keys. A control that needs a
/// different answer must be a guest class and answer itself.
pub(super) fn system_dialog_code(window: &Window) -> u64 {
    match window.kind {
        WindowKind::System(SystemClass::Button) => {
            let mut code = DLGC_BUTTON;
            match window.style & 0x000f {
                0 => code |= DLGC_UNDEFPUSHBUTTON,
                1 => code |= DLGC_DEFPUSHBUTTON,
                4 | 9 => code |= DLGC_RADIOBUTTON,
                _ => {}
            }
            code
        }
        WindowKind::System(SystemClass::Edit) => DLGC_WANTCHARS | DLGC_HASSETSEL,
        WindowKind::System(SystemClass::Static) => DLGC_STATIC,
        WindowKind::System(SystemClass::ListBox | SystemClass::ComboBox) => {
            DLGC_WANTARROWS | DLGC_WANTCHARS
        }
        WindowKind::System(SystemClass::ScrollBar) => DLGC_WANTARROWS,
        WindowKind::System(SystemClass::Dialog) | WindowKind::Guest(_) => 0,
    }
}

/// Handle the documented control and window messages a system control owns.
///
/// Returns `None` when the message is not part of the model, so the caller
/// can answer zero without pretending to implement it.
pub(super) fn dispatch_system_message(
    windows: &Arc<Mutex<WindowState>>,
    hwnd: u64,
    message: u64,
    wparam: u64,
    lparam: u64,
    memory: &mut GuestMemory,
) -> Option<u64> {
    let mut windows = windows.lock().expect("guest windows");
    if message == WM_PAINT {
        // Painting replaces the mutable borrow of the window, so it runs
        // before the control message match.
        super::paint::render(&mut windows, hwnd);
        return Some(0);
    }
    let window = windows.windows.get_mut(&hwnd)?;
    let mut repaint = false;
    let is_edit = matches!(window.kind, WindowKind::System(SystemClass::Edit));
    if is_edit {
        // The edit model owns the message contract; the generic control match
        // below stays for the other classes.
        window.prepare_edit();
        if let Some((result, paint)) = window.handle_edit_message(message, wparam, lparam, memory) {
            window.flush_edit_notifications();
            window.sync_edit_legacy();
            let parent = window.parent;
            if paint {
                super::paint::render(&mut windows, if parent != 0 { parent } else { hwnd });
            }
            return Some(result);
        }
    }
    let is_list_box = matches!(window.kind, WindowKind::System(SystemClass::ListBox));
    let is_combo_box = matches!(window.kind, WindowKind::System(SystemClass::ComboBox));
    if is_list_box {
        // The selection rule is fixed by the creation styles. Re-read them so
        // a list box always answers its current mode without extra state.
        window
            .list
            .set_mode(SelectionMode::from_style(window.style));
    }
    let result = match message {
        WM_SETTEXT => {
            let text = read_ansi_text(memory, lparam, MAX_WINDOW_TEXT_BYTES).ok()?;
            window.text = text;
            window.selection = (window.text.len() as u32, window.text.len() as u32);
            Some(1)
        }
        WM_GETTEXT => {
            let capacity = wparam as u32;
            let text = window.text.clone();
            let copied = write_ansi_text(memory, lparam, capacity, &text).ok()?;
            Some(u64::from(copied))
        }
        WM_GETTEXTLENGTH => Some(window.text.len() as u64),
        WM_GETDLGCODE => Some(system_dialog_code(window)),
        DM_GETDEFID if window.kind == WindowKind::System(SystemClass::Dialog) => {
            Some(if window.default_id == 0 {
                0
            } else {
                (DC_HASDEFID << 16) | (window.default_id & 0xffff)
            })
        }
        DM_SETDEFID if window.kind == WindowKind::System(SystemClass::Dialog) => {
            let id = wparam & 0xffff;
            window.default_id = id;
            window.restore_default_id = id;
            Some(1)
        }
        WM_SETFONT => {
            window.dirty = true;
            Some(1)
        }
        WM_ENABLE => {
            window.enabled = wparam != 0;
            Some(0)
        }
        WM_CHAR => {
            if window.text.len() >= MAX_WINDOW_TEXT_BYTES {
                return Some(0);
            }
            let character = wparam as u8;
            if character == 0 {
                return Some(0);
            }
            let (start, end) = ordered_selection(window.selection);
            let (start, end) = (
                (start as usize).min(window.text.len()),
                (end as usize).min(window.text.len()),
            );
            window.text.splice(start..end, [character]);
            let caret = (start + 1) as u32;
            window.selection = (caret, caret);
            Some(0)
        }
        BM_SETCHECK => {
            if wparam > 2 {
                return None;
            }
            window.check = wparam as u32;
            Some(1)
        }
        BM_GETCHECK => Some(u64::from(window.check)),
        EM_SETSEL => {
            let length = window.text.len() as i64;
            let resolve = |value: u64| {
                let value = value as i32 as i64;
                if value < 0 { length } else { value.min(length) }
            };
            window.selection = (resolve(wparam) as u32, resolve(lparam) as u32);
            Some(1)
        }
        EM_GETSEL => {
            let (start, end) = ordered_selection(window.selection);
            Some(u64::from(start) | (u64::from(end) << 16))
        }
        // A list box answers LB_* only; a combo box answers CB_*. The same
        // ListBox state backs both, so an item message sent to the other class
        // must not change it. Both controls repaint their parent when an item
        // or the current selection changes.
        LB_ADDSTRING if is_list_box => {
            let text = match read_ansi_text(memory, lparam, MAX_WINDOW_TEXT_BYTES) {
                Ok(text) => text,
                Err(_) => return Some(LB_ERR),
            };
            let index = window.list.add(text);
            repaint = index >= 0;
            Some(list_answer(index))
        }
        LB_INSERTSTRING if is_list_box => {
            let text = match read_ansi_text(memory, lparam, MAX_WINDOW_TEXT_BYTES) {
                Ok(text) => text,
                Err(_) => return Some(LB_ERR),
            };
            let index = window.list.insert(wparam as i32, text);
            repaint = index >= 0;
            Some(list_answer(index))
        }
        LB_DELETESTRING if is_list_box => {
            let remaining = window.list.delete(wparam as i32);
            repaint = remaining >= 0;
            Some(list_answer(remaining))
        }
        LB_RESETCONTENT if is_list_box => {
            window.list.reset();
            repaint = true;
            Some(0)
        }
        CB_ADDSTRING if is_combo_box => {
            let text = match read_ansi_text(memory, lparam, MAX_WINDOW_TEXT_BYTES) {
                Ok(text) => text,
                Err(_) => return Some(LB_ERR),
            };
            // CBS_SORT is not modelled, so items keep insertion order.
            let index = window.list.add(text);
            repaint = index >= 0;
            Some(list_answer(index))
        }
        LB_GETCOUNT if is_list_box => Some(window.list.len() as u64),
        CB_GETCOUNT if is_combo_box => Some(window.list.len() as u64),
        LB_GETTEXT if is_list_box => match window.list.item(wparam as usize) {
            Some(item) => {
                let item = item.to_vec();
                match write_ansi_text(memory, lparam, u32::MAX, &item) {
                    Ok(copied) => Some(u64::from(copied)),
                    Err(_) => Some(LB_ERR),
                }
            }
            None => Some(LB_ERR),
        },
        CB_GETLBTEXT if is_combo_box => match window.list.item(wparam as usize) {
            Some(item) => {
                let item = item.to_vec();
                match write_ansi_text(memory, lparam, u32::MAX, &item) {
                    Ok(copied) => Some(u64::from(copied)),
                    Err(_) => Some(LB_ERR),
                }
            }
            None => Some(LB_ERR),
        },
        LB_GETTEXTLEN if is_list_box => match window.list.item(wparam as usize) {
            Some(item) => Some(item.len() as u64),
            None => Some(LB_ERR),
        },
        LB_FINDSTRING | LB_FINDSTRINGEXACT if is_list_box => {
            let needle = match read_ansi_text(memory, lparam, MAX_WINDOW_TEXT_BYTES) {
                Ok(text) => text,
                Err(_) => return Some(LB_ERR),
            };
            Some(list_answer(window.list.find(
                wparam as i32,
                &needle,
                message == LB_FINDSTRINGEXACT,
            )))
        }
        LB_GETTOPINDEX if is_list_box => Some(window.list.top() as u64),
        LB_SETTOPINDEX if is_list_box => {
            let visible = window.list_visible_count();
            let result = window.list.set_top(wparam as i32, visible);
            repaint = result >= 0;
            Some(list_answer(result))
        }
        LB_GETSELCOUNT if is_list_box => {
            if window.list.mode() == SelectionMode::Multiple {
                Some(window.list.selected_count() as u64)
            } else {
                Some(LB_ERR)
            }
        }
        LB_GETSELITEMS if is_list_box => {
            if window.list.mode() != SelectionMode::Multiple {
                return Some(LB_ERR);
            }
            let indices = window.list.selected_indices(wparam as usize);
            if indices.is_empty() {
                return Some(0);
            }
            let Some(bytes) = indices.len().checked_mul(4) else {
                return Some(LB_ERR);
            };
            if lparam == 0 || !memory.can_write(lparam, bytes) {
                return Some(LB_ERR);
            }
            for (slot, index) in indices.iter().enumerate() {
                if memory
                    .write_u32(lparam + (slot as u64) * 4, *index as u32)
                    .is_err()
                {
                    return Some(LB_ERR);
                }
            }
            Some(indices.len() as u64)
        }
        LB_GETSEL if is_list_box => {
            let index = wparam as usize;
            if index >= window.list.len() {
                Some(LB_ERR)
            } else {
                Some(u64::from(window.list.is_selected(index)))
            }
        }
        LB_SETSEL if is_list_box => {
            if window.list.mode() != SelectionMode::Multiple {
                return Some(LB_ERR);
            }
            let index = lparam as i32;
            let result = window.list.set_selected(index, wparam != 0);
            if result >= 0 {
                if index >= 0 {
                    let visible = window.list_visible_count();
                    window.list.scroll_into_view(index, visible);
                }
                repaint = true;
            }
            Some(list_answer(result))
        }
        LB_SETCURSEL if is_list_box => {
            if window.list.mode() != SelectionMode::Single {
                return Some(LB_ERR);
            }
            let index = wparam as i32;
            let result = window.list.set_cursor(index);
            if index >= 0 {
                let visible = window.list_visible_count();
                window.list.scroll_into_view(index, visible);
            }
            repaint = result >= 0 || index == -1;
            Some(list_answer(result))
        }
        LB_GETCURSEL if is_list_box => {
            if window.list.mode() == SelectionMode::Single {
                Some(list_answer(window.list.cursor()))
            } else {
                // Documented: in a multiple-selection box this is the focus
                // item, and zero when no item has the focus.
                Some(window.list.caret().max(0) as u64)
            }
        }
        CB_GETCURSEL if is_combo_box => Some(list_answer(window.list.cursor())),
        CB_SETCURSEL if is_combo_box => {
            let index = wparam as i32;
            let previous = window.list.cursor();
            let result = window.list.set_cursor(index);
            if index == -1 {
                return Some(LB_ERR);
            }
            if result < 0 {
                return Some(LB_ERR);
            }
            repaint = true;
            Some(list_answer(previous))
        }
        LB_SETCARETINDEX if is_list_box => {
            let index = wparam as i32;
            if index < 0 || index as usize >= window.list.len() {
                return Some(LB_ERR);
            }
            if window.list.mode() == SelectionMode::Single && window.list.cursor() >= 0 {
                return Some(LB_ERR);
            }
            let result = window.list.set_caret(index);
            if result >= 0 {
                let visible = window.list_visible_count();
                window.list.scroll_into_view(index, visible);
                repaint = true;
            }
            Some(list_answer(result))
        }
        LB_GETCARETINDEX if is_list_box => Some(window.list.caret().max(0) as u64),
        LB_GETITEMHEIGHT if is_list_box => Some(ITEM_HEIGHT as u64),
        SBM_SETPOS => {
            let position = wparam as i32;
            let previous = window.scroll.position();
            window.scroll.set_position(position);
            // The control repaints at once when lParam is TRUE.
            repaint = lparam != 0;
            // The control answers the previous position only when it moved.
            Some(if window.scroll.position() == previous {
                0
            } else {
                previous as i64 as u64
            })
        }
        SBM_GETPOS => Some(window.scroll.position() as i64 as u64),
        SBM_SETRANGE => {
            // The documented control message takes the minimum in wParam and
            // the maximum in lParam, and keeps the current page.
            let minimum = wparam as i32;
            let maximum = lparam as i32;
            let previous = window.scroll.position();
            if !window
                .scroll
                .set_range(minimum, maximum, window.scroll.page())
            {
                return Some(0);
            }
            // The control answers the previous position only when it moved.
            Some(if window.scroll.position() == previous {
                0
            } else {
                previous as i64 as u64
            })
        }
        _ => None,
    };
    let parent = window.parent;
    if repaint {
        super::paint::render(&mut windows, if parent != 0 { parent } else { hwnd });
    }
    result
}

fn list_answer(value: i32) -> u64 {
    value as i64 as u64
}

/// Post the `EN_*` notices an edit control recorded to its parent's queue as
/// `WM_COMMAND` messages, in order. A child with no parent keeps no queue.
fn deliver_edit_notifications(desktop: &Desktop, hwnd: u64) {
    let (codes, parent, owner, id) = {
        let mut windows = desktop.windows.lock().expect("guest windows");
        let Some(window) = windows.windows.get_mut(&hwnd) else {
            return;
        };
        (
            std::mem::take(&mut window.pending_notifications),
            window.parent,
            window.owner,
            window.id,
        )
    };
    if parent == 0 || codes.is_empty() {
        return;
    }
    let mut queues = desktop.queues.lock().expect("guest message queues");
    let queue = queues.entry(owner).or_default();
    for code in codes {
        if queue.len() >= MAX_POSTED_MESSAGES {
            break;
        }
        queue.push_back(PostedMessage {
            hwnd: parent,
            message: WM_COMMAND as u32,
            wparam: (u64::from(code) << 16) | u64::from(id),
            lparam: hwnd,
            time: 0,
        });
    }
}

/// Apply one selection or clipboard action to an edit control: 1 selects all,
/// 2 copies, 3 cuts, 4 pastes and 5 clears the selection. Returns whether the
/// window is an edit control.
fn edit_apply_action(desktop: &Desktop, owner: u32, hwnd: u64, action: u32) -> bool {
    let mut windows = desktop.windows.lock().expect("guest windows");
    let Some(window) = windows.windows.get_mut(&hwnd) else {
        return false;
    };
    if !matches!(window.kind, WindowKind::System(SystemClass::Edit)) {
        return false;
    }
    window.prepare_edit();
    {
        let mut shared = desktop.shared.lock().expect("desktop state");
        let Some(edit) = window.edit.as_mut() else {
            return false;
        };
        match action {
            1 => edit.select_all(),
            2 => {
                let _ = edit.copy_to_clipboard(&mut shared.clipboard, owner);
            }
            3 => {
                let _ = edit.cut_to_clipboard(&mut shared.clipboard, owner);
            }
            4 => {
                edit.paste_from_clipboard(&shared.clipboard);
            }
            _ => {
                edit.delete();
            }
        }
    }
    window.flush_edit_notifications();
    window.sync_edit_legacy();
    let _ = super::paint::render(&mut windows, hwnd);
    true
}

/// Extend the selection of an edit control with a navigation key.
fn edit_extend_selection(desktop: &Desktop, hwnd: u64, key: u64) -> bool {
    let mut windows = desktop.windows.lock().expect("guest windows");
    let Some(window) = windows.windows.get_mut(&hwnd) else {
        return false;
    };
    if !matches!(window.kind, WindowKind::System(SystemClass::Edit)) {
        return false;
    }
    window.prepare_edit();
    let changed = {
        let Some(edit) = window.edit.as_mut() else {
            return false;
        };
        match key {
            VK_LEFT => edit.move_left(true),
            VK_RIGHT => edit.move_right(true),
            VK_UP => edit.move_up(true),
            VK_DOWN => edit.move_down(true),
            VK_HOME => edit.move_home(true),
            VK_END => edit.move_end(true),
            _ => false,
        }
    };
    window.sync_edit_legacy();
    if changed {
        let _ = super::paint::render(&mut windows, hwnd);
    }
    changed
}

fn ordered_selection(selection: (u32, u32)) -> (u32, u32) {
    if selection.0 <= selection.1 {
        selection
    } else {
        (selection.1, selection.0)
    }
}

pub(super) fn register(
    registry: &mut ImportRegistry,
    state: &Arc<ServicesState>,
    windows: &Arc<Mutex<WindowState>>,
    queues: &Arc<Mutex<MessageQueues>>,
    shared: &Arc<Mutex<super::desktop::DesktopState>>,
) {
    let desktop = Desktop {
        windows: Arc::clone(windows),
        queues: Arc::clone(queues),
        state: Arc::clone(state),
        shared: Arc::clone(shared),
    };

    let class_windows = Arc::clone(windows);
    let class_state = Arc::clone(state);
    registry.register_with_status(
        MODULE,
        "RegisterClassExA",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            register_class(&class_windows, &class_state, cpu.gs_base, memory, args.rcx)
        },
    );

    let unregister = desktop.clone();
    let unregister_state = Arc::clone(state);
    registry.register_with_status(
        MODULE,
        "UnregisterClassA",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            let selector = match class_selector(memory, args.rcx) {
                Ok(selector) => selector,
                Err(error) => return unregister_state.fail(teb, error, 0),
            };
            unregister.reap_exited_windows(&unregister_state, memory);
            let mut windows = unregister.windows.lock().expect("guest windows");
            let Some(atom) = windows.class_atom(selector, args.rdx) else {
                return unregister_state.fail(teb, ERROR_CLASS_DOES_NOT_EXIST, 0);
            };
            if windows
                .windows
                .values()
                .any(|window| window.kind == WindowKind::Guest(atom))
            {
                return unregister_state.fail(teb, ERROR_CLASS_HAS_WINDOWS, 0);
            }
            windows.classes.remove(&atom);
            Ok(1)
        },
    );

    let create = desktop.clone();
    let create_state = Arc::clone(state);
    registry.register_callback_task(
        MODULE,
        "CreateWindowExA",
        ServiceStatus::Partial,
        move |args, teb, memory, _| start_creation(&create, &create_state, args, teb, memory),
    );

    let destroy = desktop.clone();
    let destroy_state = Arc::clone(state);
    registry.register_callback_task(
        MODULE,
        "DestroyWindow",
        ServiceStatus::Partial,
        move |args, teb, _, _| {
            Ok(start_destruction(
                &destroy,
                &destroy_state,
                teb,
                args.rcx,
                1,
            ))
        },
    );

    let default_state = Arc::clone(state);
    let default_windows = Arc::clone(windows);
    let default_desktop = desktop.clone();
    registry.register_callback_task(
        MODULE,
        "DefWindowProcA",
        ServiceStatus::Partial,
        move |args, teb, memory, _| {
            let message = args.rdx;
            if message == u64::from(WM_CLOSE) {
                return Ok(start_destruction(
                    &default_desktop,
                    &default_state,
                    teb,
                    args.rcx,
                    0,
                ));
            }
            if let Some(result) = dispatch_system_message(
                &default_windows,
                args.rcx,
                message,
                args.r8,
                args.r9,
                memory,
            ) {
                deliver_edit_notifications(&default_desktop, args.rcx);
                return Ok(CallbackStart::Return(result));
            }
            let valid = default_windows
                .lock()
                .expect("guest windows")
                .windows
                .contains_key(&args.rcx);
            Ok(CallbackStart::Return(u64::from(
                valid && message == WM_NCCREATE,
            )))
        },
    );

    let show_windows = Arc::clone(windows);
    let show_state = Arc::clone(state);
    registry.register_callback_task(
        MODULE,
        "ShowWindow",
        ServiceStatus::Partial,
        move |args, teb, _, _| {
            let command = args.rdx as u32;
            let show = match command {
                0 => false,            // SW_HIDE
                1 | 4 | 5 | 8 => true, // SW_SHOWNORMAL, SW_SHOWNOACTIVATE, SW_SHOW, SW_SHOWNA
                _ => return Ok(refuse(&show_state, teb, ERROR_NOT_SUPPORTED)),
            };
            let owner = show_state.thread_id_of(teb);
            let snapshot = {
                let windows = show_windows.lock().expect("guest windows");
                match windows.windows.get(&args.rcx) {
                    Some(window) if window.owner == owner => Ok((
                        window.guest_entry(&windows),
                        window.visible,
                        window.showing,
                        window.destroying,
                    )),
                    Some(_) => Err(ERROR_WINDOW_OF_OTHER_THREAD),
                    None => Err(ERROR_INVALID_WINDOW_HANDLE),
                }
            };
            let (entry, previous, showing, destroying) = match snapshot {
                Ok(values) => values,
                Err(error) => return Ok(refuse(&show_state, teb, error)),
            };
            if destroying {
                return Ok(refuse(&show_state, teb, ERROR_INVALID_WINDOW_HANDLE));
            }
            if show == previous {
                return Ok(CallbackStart::Return(u64::from(previous)));
            }
            if showing {
                return Ok(refuse(&show_state, teb, ERROR_NOT_SUPPORTED));
            }
            let Some(entry) = entry else {
                let mut windows = show_windows.lock().expect("guest windows");
                if let Some(window) = windows.windows.get_mut(&args.rcx) {
                    window.visible = show;
                }
                return Ok(CallbackStart::Return(u64::from(previous)));
            };
            if command == 1 {
                let mut windows = show_windows.lock().expect("guest windows");
                if let Some(window) = windows.windows.get_mut(&args.rcx) {
                    window.visible = show;
                }
                return Ok(CallbackStart::Return(u64::from(previous)));
            }
            {
                let mut windows = show_windows.lock().expect("guest windows");
                if let Some(window) = windows.windows.get_mut(&args.rcx) {
                    window.showing = true;
                }
            }
            Ok(CallbackStart::Call {
                task: Box::new(ShowTask {
                    windows: Arc::clone(&show_windows),
                    hwnd: args.rcx,
                    previous,
                    show,
                }),
                entry,
                args: [args.rcx, WM_SHOWWINDOW, u64::from(show), 0],
            })
        },
    );

    let visibility_state = Arc::clone(state);
    let visibility_desktop = desktop.clone();
    registry.register_with_status(
        MODULE,
        "IsWindowVisible",
        ServiceStatus::Partial,
        move |args, _, memory| {
            visibility_desktop.reap_exited_windows(&visibility_state, memory);
            let windows = visibility_desktop.windows.lock().expect("guest windows");
            Ok(u64::from(
                windows
                    .windows
                    .get(&args.rcx)
                    .is_some_and(|window| window.visible),
            ))
        },
    );
    // The supported show commands cannot minimize windows.
    registry.register_with_status(MODULE, "IsIconic", ServiceStatus::Partial, |_, _, _| Ok(0));

    let dispatch_desktop = desktop.clone();
    let dispatch_state = Arc::clone(state);
    registry.register_callback_task(
        MODULE,
        "DispatchMessageA",
        ServiceStatus::Partial,
        move |args, teb, memory, _| {
            let mut message = [0; MSG_SIZE];
            if args.rcx == 0 || memory.read_bytes(args.rcx, &mut message).is_err() {
                return Ok(refuse(&dispatch_state, teb, ERROR_NOACCESS));
            }
            let hwnd = read_u64(&message, 0);
            if hwnd == 0 {
                return Ok(CallbackStart::Return(0));
            }
            let id = u64::from(read_u32(&message, 8));
            let lparam = read_u64(&message, 24);
            if id == 0x0113 && lparam != 0 {
                return Ok(refuse(&dispatch_state, teb, ERROR_NOT_SUPPORTED));
            }
            dispatch_to_window(
                &dispatch_desktop,
                &dispatch_state,
                teb,
                hwnd,
                id,
                read_u64(&message, 16),
                lparam,
                memory,
            )
        },
    );

    register_hierarchy_queries(registry, state, windows, desktop);
}

fn register_hierarchy_queries(
    registry: &mut ImportRegistry,
    state: &Arc<ServicesState>,
    windows: &Arc<Mutex<WindowState>>,
    desktop: Desktop,
) {
    let query = Arc::clone(windows);
    let query_state = Arc::clone(state);
    let query_desktop = desktop.clone();
    registry.register_with_status(
        MODULE,
        "IsWindow",
        ServiceStatus::Partial,
        move |args, _, memory| {
            query_desktop.reap_exited_windows(&query_state, memory);
            let windows = query.lock().expect("guest windows");
            Ok(u64::from(windows.windows.contains_key(&args.rcx)))
        },
    );

    let child_windows = Arc::clone(windows);
    let child_state = Arc::clone(state);
    let child_desktop = desktop.clone();
    registry.register_with_status(
        MODULE,
        "IsChild",
        ServiceStatus::Partial,
        move |args, _, memory| {
            child_desktop.reap_exited_windows(&child_state, memory);
            let windows = child_windows.lock().expect("guest windows");
            let mut cursor = args.rdx;
            for _ in 0..64 {
                let Some(window) = windows.windows.get(&cursor) else {
                    return Ok(0);
                };
                if window.parent == args.rcx {
                    return Ok(1);
                }
                if window.parent == 0 {
                    break;
                }
                cursor = window.parent;
            }
            Ok(0)
        },
    );

    let parent_windows = Arc::clone(windows);
    let parent_state = Arc::clone(state);
    let parent_desktop = desktop.clone();
    registry.register_with_status(
        MODULE,
        "GetParent",
        ServiceStatus::Partial,
        move |args, _, memory| {
            parent_desktop.reap_exited_windows(&parent_state, memory);
            let windows = parent_windows.lock().expect("guest windows");
            Ok(windows
                .windows
                .get(&args.rcx)
                .map(|window| window.parent)
                .unwrap_or(0))
        },
    );

    let rect_windows = Arc::clone(windows);
    let rect_state = Arc::clone(state);
    for symbol in ["GetClientRect", "GetWindowRect"] {
        let rect_windows = Arc::clone(&rect_windows);
        let rect_state = Arc::clone(&rect_state);
        registry.register_with_status(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |args, cpu, memory| {
                let teb = cpu.gs_base;
                let rect = args.rdx;
                let geometry = {
                    let windows = rect_windows.lock().expect("guest windows");
                    windows.windows.get(&args.rcx).map(|window| {
                        if symbol == "GetClientRect" {
                            (0, 0, window.rect.width, window.rect.height)
                        } else {
                            let (x, y) = windows.absolute_origin(args.rcx);
                            (x, y, window.rect.width, window.rect.height)
                        }
                    })
                };
                let Some((x, y, width, height)) = geometry else {
                    return rect_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
                };
                if rect == 0 || !memory.can_write(rect, 16) {
                    return rect_state.fail(teb, ERROR_NOACCESS, 0);
                }
                let mut bytes = [0; 16];
                for (slot, value) in [x, y, x.saturating_add(width), y.saturating_add(height)]
                    .into_iter()
                    .enumerate()
                {
                    bytes[slot * 4..slot * 4 + 4].copy_from_slice(&value.to_le_bytes());
                }
                let _ = memory.write_bytes(rect, &bytes);
                Ok(1)
            },
        );
    }

    let move_windows = Arc::clone(windows);
    let move_state = Arc::clone(state);
    registry.register_with_status(
        MODULE,
        "MoveWindow",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let width = args.get(4, memory).map_err(ExitReason::MemoryFault)?;
            let height = args.get(5, memory).map_err(ExitReason::MemoryFault)?;
            let owner = move_state.thread_id_of(cpu.gs_base);
            let mut windows = move_windows.lock().expect("guest windows");
            let window = match windows.owned_window(args.rcx, owner) {
                Ok(window) => window,
                Err(error) => return move_state.fail(cpu.gs_base, error, 0),
            };
            window.rect = WindowRect {
                x: args.rdx as i32,
                y: args.r8 as i32,
                width: width as i32,
                height: height as i32,
            };
            Ok(1)
        },
    );

    let window_windows = Arc::clone(windows);
    let window_state = Arc::clone(state);
    let window_desktop = desktop.clone();
    registry.register_with_status(
        MODULE,
        "GetWindow",
        ServiceStatus::Partial,
        move |args, _, memory| {
            window_desktop.reap_exited_windows(&window_state, memory);
            let windows = window_windows.lock().expect("guest windows");
            let Some(window) = windows.windows.get(&args.rcx) else {
                return Ok(0);
            };
            let command = args.rdx as u32;
            if command == GW_CHILD {
                return Ok(window.children.first().copied().unwrap_or(0));
            }
            if command == GW_OWNER {
                return Ok(0);
            }
            if command == GW_ENABLEDPOPUP {
                return Ok(0);
            }
            let siblings: Vec<u64> = if window.parent == 0 {
                windows.windows.keys().copied().collect()
            } else {
                windows
                    .windows
                    .get(&window.parent)
                    .map(|parent| parent.children.clone())
                    .unwrap_or_default()
            };
            let Some(index) = siblings.iter().position(|handle| *handle == args.rcx) else {
                return Ok(0);
            };
            let next = match command {
                GW_HWNDFIRST => siblings.first().copied(),
                GW_HWNDLAST => siblings.last().copied(),
                GW_HWNDNEXT => siblings.get(index + 1).copied(),
                GW_HWNDPREV => index
                    .checked_sub(1)
                    .and_then(|index| siblings.get(index).copied()),
                _ => return Ok(0),
            };
            Ok(next.unwrap_or(0))
        },
    );

    for (symbol, enabled) in [("EnableWindow", true), ("IsWindowEnabled", false)] {
        let enabled_windows = Arc::clone(windows);
        let enabled_state = Arc::clone(state);
        let enabled_desktop = desktop.clone();
        registry.register_with_status(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |args, _cpu, memory| {
                enabled_desktop.reap_exited_windows(&enabled_state, memory);
                let mut windows = enabled_windows.lock().expect("guest windows");
                let Some(window) = windows.windows.get_mut(&args.rcx) else {
                    return Ok(0);
                };
                if !enabled {
                    return Ok(u64::from(window.enabled));
                }
                let previous = window.enabled;
                window.enabled = args.rdx != 0;
                Ok(u64::from(previous))
            },
        );
    }

    let text_desktop = desktop.clone();
    let text_state = Arc::clone(state);
    registry.register_with_status(
        MODULE,
        "SetWindowTextA",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            let text = match read_ansi_text(memory, args.rdx, MAX_WINDOW_TEXT_BYTES) {
                Ok(text) => text,
                Err(error) => return text_state.fail(teb, error, 0),
            };
            if !text_desktop.set_window_text(args.rcx, text) {
                return text_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
            }
            Ok(1)
        },
    );

    let get_windows = Arc::clone(windows);
    let get_state = Arc::clone(state);
    for symbol in ["GetWindowTextA", "GetWindowTextLengthA"] {
        let get_windows = Arc::clone(&get_windows);
        let get_state = Arc::clone(&get_state);
        registry.register_with_status(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |args, cpu, memory| {
                let teb = cpu.gs_base;
                let text = {
                    get_windows
                        .lock()
                        .expect("guest windows")
                        .windows
                        .get(&args.rcx)
                        .map(|window| window.text.clone())
                };
                let Some(text) = text else {
                    return get_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
                };
                if symbol == "GetWindowTextLengthA" {
                    return Ok(text.len() as u64);
                }
                match write_ansi_text(memory, args.rdx, args.r8 as u32, &text) {
                    Ok(copied) => Ok(u64::from(copied)),
                    Err(error) => get_state.fail(teb, error, 0),
                }
            },
        );
    }

    let item_windows = Arc::clone(windows);
    let item_state = Arc::clone(state);
    let item_desktop = desktop.clone();
    registry.register_with_status(
        MODULE,
        "GetDlgItem",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            item_desktop.reap_exited_windows(&item_state, memory);
            let windows = item_windows.lock().expect("guest windows");
            if !windows.windows.contains_key(&args.rcx) {
                return item_state.fail(cpu.gs_base, ERROR_INVALID_WINDOW_HANDLE, 0);
            }
            Ok(windows.dialog_item(args.rcx, args.rdx as u32).unwrap_or(0))
        },
    );

    let id_windows = Arc::clone(windows);
    let id_desktop = desktop.clone();
    let id_state = Arc::clone(state);
    registry.register_with_status(
        MODULE,
        "GetDlgCtrlID",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            id_desktop.reap_exited_windows(&id_state, memory);
            let windows = id_windows.lock().expect("guest windows");
            match windows.windows.get(&args.rcx) {
                Some(window) => Ok(u64::from(window.id)),
                None => id_state.fail(cpu.gs_base, ERROR_INVALID_WINDOW_HANDLE, 0),
            }
        },
    );

    let set_item_windows = Arc::clone(windows);
    let set_item_desktop = desktop.clone();
    let set_item_state = Arc::clone(state);
    registry.register_with_status(
        MODULE,
        "SetDlgItemTextA",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            let text = match read_ansi_text(memory, args.r8, MAX_WINDOW_TEXT_BYTES) {
                Ok(text) => text,
                Err(error) => return set_item_state.fail(teb, error, 0),
            };
            let target = set_item_windows
                .lock()
                .expect("guest windows")
                .dialog_item(args.rcx, args.rdx as u32);
            let Some(target) = target else {
                return set_item_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
            };
            if !set_item_desktop.set_window_text(target, text) {
                return set_item_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
            }
            Ok(1)
        },
    );

    let get_item_windows = Arc::clone(windows);
    let get_item_state = Arc::clone(state);
    registry.register_with_status(
        MODULE,
        "GetDlgItemTextA",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            let target = get_item_windows
                .lock()
                .expect("guest windows")
                .dialog_item(args.rcx, args.rdx as u32);
            let Some(target) = target else {
                return get_item_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
            };
            let text = {
                get_item_windows
                    .lock()
                    .expect("guest windows")
                    .windows
                    .get(&target)
                    .map(|window| window.text.clone())
                    .unwrap_or_default()
            };
            match write_ansi_text(memory, args.r8, args.r9 as u32, &text) {
                Ok(copied) => Ok(u64::from(copied)),
                Err(error) => get_item_state.fail(teb, error, 0),
            }
        },
    );
}
