// SPDX-License-Identifier: GPL-3.0-or-later

//! Clean-room models of the Win32 desktop user-interface building blocks.
//!
//! This crate is pure: it never loads a PE image, owns no guest memory and
//! depends on no other workspace crate. The guest runtime in `xenora-loader`
//! calls it for the binary formats and arithmetic it shares with Windows:
//!
//! - [`dialog`] reads `DLGTEMPLATE` and `DLGTEMPLATEEX` templates and converts
//!   dialog units to pixels with the documented `MulDiv` rounding.
//! - [`menu`] reads classic and extended menu templates and holds a menu tree.
//! - [`accel`] reads `ACCEL` tables and matches an accelerator message.
//! - [`edit`] is an edit control: `ES_*` properties, a bounded UTF-16 buffer,
//!   caret, selection, line layout, scrolling, focus, mask and `EN_*` notices.
//! - [`listbox`] is list-box state: items, single or multiple selection and
//!   the top index.
//! - [`scroll`] is a vertical or horizontal scrollbar with track geometry.
//! - [`paint`] is a deterministic RGBA surface with a 3x5 bitmap font and the
//!   chrome of the static, button, edit, list box, combo box and scrollbar
//!   controls.
//! - [`clipboard`] is a process clipboard with Unicode and ANSI text formats.
//!
//! Every parser validates lengths and alignment before it reads and refuses
//! input it cannot represent. The formats follow the public Microsoft
//! documentation cited on each item. They have not been compared with a
//! running Windows system, and no Xbox hardware was used.

pub mod accel;
pub mod clipboard;
pub mod dialog;
pub mod edit;
pub mod listbox;
pub mod menu;
pub mod paint;
pub mod scroll;

/// Largest number of controls one dialog template may declare.
pub const MAX_DIALOG_ITEMS: usize = 1024;

/// Largest number of 16-bit units in one template string, including the
/// terminator.
pub const MAX_TEMPLATE_STRING_UNITS: usize = 4096;

/// Largest creation-data block one dialog item may carry.
pub const MAX_CREATION_DATA_BYTES: usize = 65_535;

/// Largest number of items any one menu level may hold.
pub const MAX_MENU_ITEMS: usize = 4096;

/// Deepest menu nesting the parsers accept.
pub const MAX_MENU_DEPTH: usize = 16;
