# Desktop UI: dialogs, menus, controls and the desktop DLLs

This page describes the headless Win32 desktop surface: the `xenora-ui-controls`
crate that parses the binary formats, the `user32.dll` desktop services that own
windows, menus and input state, and the small `comctl32`, `uxtheme`, `dwmapi` and
`imm32` surfaces. Everything is process-local and deterministic. No window is shown and no host
input is read, but `WM_PAINT` renders a window and its children into an
in-memory RGBA surface that a test can read pixel by pixel. Messages travel
synchronously through `SendMessageA/W` or through the posted queue that
`GetMessageA/W` drains; modal dialogs run on that queue.

## `xenora-ui-controls`

The crate depends on nothing from the loader and holds the formats and pure
rules:

- **Dialog templates** (`dialog.rs`): `DLGTEMPLATE` and `DLGTEMPLATEEX` are
  told apart by `dlgVer == 1 && signature == 0xFFFF`; any other template is
  classic, including one whose style happens to be 1 (`DS_ABSALIGN`). The parser reads the
  variable `sz_Or_Ord` fields (menu, class, title), the `DS_SETFONT` /
  `DS_SHELLFONT` font block, each `DLGITEMTEMPLATE` with `DWORD` alignment and
  its `extraCount` creation data, and rejects truncated input.
  `map_dialog_rect` converts dialog units with Microsoft's exact rounding:
  `MulDiv(x, baseunitX, 4)` and `MulDiv(y, baseunitY, 8)`, half away from zero.
- **Menus** (`menu.rs`): classic `MENUITEMTEMPLATE` and `MENUEX_TEMPLATE_HEADER`
  trees, with `MF_POPUP`, `MF_END`, `MF_SEPARATOR`, `MF_GRAYED`, `MF_DISABLED`,
  `MF_CHECKED`, `MF_MENUBREAK`, `MF_MENUBARBREAK`, and command lookup by
  identifier or position. In `MENUEX_TEMPLATE_ITEM`, bit 0 of `wFlags` marks a
  popup (the classic `MF_POPUP` value is not used there) and every item starts
  on a `DWORD` boundary.
- **Accelerators** (`accel.rs`): six-byte `ACCEL` records, the documented
  `FVIRTKEY`/`FNOINVERT`/`FSHIFT`/`FCONTROL`/`FALT` flags and the matching rule,
  including character-only entries that cannot match without a keyboard layout.
- **Edit control** (`edit.rs`, `scroll.rs`): an `EditBuffer` with the caret,
  selection, surrogate and limit rules, and an `Edit` model that adds the
  `ES_*` properties, line layout, scrolling, focus, the password mask, the
  modified flag and the `EN_*` notifications. A `ScrollBar` holds the range
  arithmetic and `TrackRect` geometry.
- **Clipboard conversion** (`clipboard.rs`): the standard format identifiers,
  Windows-1252 text conversion and UTF-16 conversions.

Dialog base units: a template with `DS_SETFONT` uses
`BaseUnits::from_font(point_size, 96)`, a documented Xenora assumption that the
cell is twice as high as it is wide (9 pt gives 6x12). A template without a font
uses 6x11, the shell 8 pt cell. `BaseUnits::SYSTEM` and `SHELL_8PT` are the same
value. Windows measures the real font; this is a stated approximation, not a
measurement.

The binary parsers are checked against `scripts/audit/ui_template_oracle.py`, a
Python encoder and decoder written from the public format pages, not from this
crate. It writes the fixtures in `crates/ui-controls/tests/fixtures/` and prints
the expected JSON that the Rust tests assert. `--check` re-decodes the fixtures.

## Registration

These libraries are registered by hand in `crates/loader/src/services/`, exactly
like `user32.dll`. The typed catalog in `crates/loader/runtime/services.txt` and
its generated `runtime_table.rs` hold typed adapters only, and `user32.dll` is
not in that catalog, so the desktop DLLs need no catalog entry. The live
inventory (`docs/runtime/inventory.md`) lists every registration and was
regenerated for this change.

## `user32.dll` desktop services

`windows.rs` owns the process window table.

- Classes: `Button`, `Edit`, `Static`, `ListBox`, `ScrollBar`, `ComboBox` and
  `Dialog` are built in, with the documented ordinals 0x80 to 0x85 and
  `#32770`.
- Hierarchy: `GetParent`, `IsChild`, `GetWindow`, `GetDlgItem`, `GetDlgCtrlID`,
  `GetClientRect`, `GetWindowRect`, `MoveWindow`, `SetWindowTextA`,
  `GetWindowTextA`, `GetWindowTextLengthA`, `SetDlgItemTextA`,
  `GetDlgItemTextA`, `EnableWindow`, `IsWindowEnabled`, `IsWindow`.
- Creation: a system control keeps the title pointer that `CreateWindowExA`
  passed, so an edit starts with its initial text.
- State per control: text, id, parent, children, rectangle, style, menu,
  enabled/visible flags, check state, list-box or combo-box items and
  selection, an `Edit` model for the edit class (the legacy `text` and
  `selection` fields stay in step with it), and a `ScrollBar` with range, page
  and position.
- Item messages: a list box answers `LB_ADDSTRING`, `LB_INSERTSTRING`,
  `LB_DELETESTRING`, `LB_RESETCONTENT`, `LB_GETCOUNT`, `LB_GETTEXT`,
  `LB_GETTEXTLEN`, `LB_FINDSTRING`, `LB_FINDSTRINGEXACT`, `LB_GETTOPINDEX`,
  `LB_SETTOPINDEX`, `LB_GETSELCOUNT`, `LB_GETSELITEMS`, `LB_GETSEL`,
  `LB_SETSEL`, `LB_GETCURSEL`, `LB_SETCURSEL`, `LB_SETCARETINDEX`,
  `LB_GETCARETINDEX` and `LB_GETITEMHEIGHT`; a combo box answers
  `CB_ADDSTRING`, `CB_GETCOUNT`, `CB_GETLBTEXT`, `CB_GETCURSEL` and
  `CB_SETCURSEL`. Each message is refused by the other class, an item or
  selection change repaints the parent, and both keep insertion order.
  `LB_ERR` (-1) and `LB_ERRSPACE` (-2) mark failure and a full box (10,000
  items); `LB_SETCURSEL` answers zero on success but `LB_ERR` when it clears
  the selection with -1. A single-selection box refuses `LB_SETSEL`,
  `LB_GETSELCOUNT` and `LB_GETSELITEMS`; a multiple-selection box refuses
  `LB_SETCURSEL`. `LBS_MULTIPLESEL` and `LBS_EXTENDEDSEL` select a set
  (extended selection has no anchor or range extension);
  `LBS_NOINTEGRALHEIGHT` counts a partial last row, and `LBS_DISABLENOSCROLL`
  keeps a disabled bar when the items fit. Rows are eight pixels; sorting,
  owner drawing, item data, tab stops, columns, horizontal scrolling and
  variable item heights are not modelled. `CBS_SORT`, the drop-down list and
  the editable field are not modelled either.
- Edit messages: an edit control answers `WM_SETTEXT`, `WM_SETFOCUS`,
  `WM_KILLFOCUS`, `WM_CHAR`, `WM_KEYDOWN`, `EM_SETSEL`, `EM_GETSEL`,
  `EM_REPLACESEL`, `EM_LIMITTEXT` (the same value as `EM_SETLIMITTEXT`),
  `EM_GETLIMITTEXT`, `EM_GETMODIFY`, `EM_SETMODIFY`, `EM_GETLINECOUNT`,
  `EM_LINEINDEX`, `EM_LINELENGTH`, `EM_LINEFROMCHAR`,
  `EM_GETFIRSTVISIBLELINE`, `EM_LINESCROLL`, `EM_SCROLLCARET`, `EM_GETLINE`,
  `EM_SETPASSWORDCHAR`, `EM_GETPASSWORDCHAR` and `EM_SETREADONLY`. A start of
  -1 in `EM_SETSEL` deselects and keeps the caret; an end of -1 means the end
  of the text. `EM_LIMITTEXT(0)` sets the documented maximum, and
  `WM_SETTEXT` replaces text without applying that limit. A `WM_SETTEXT` line
  break is stored as one newline. `ES_PASSWORD` starts with the documented
  asterisk mask, a zero `EM_SETPASSWORDCHAR` removes the mask and the style,
  and a password control refuses copy and cut. `EM_CANUNDO`, `EM_UNDO` and
  `EM_EMPTYUNDOBUFFER` answer zero because there is no undo stack. A text
  change queues `EN_UPDATE` and `EN_CHANGE`, a limit that cuts the text adds
  `EN_MAXTEXT`, and a focus change (through `WM_SETFOCUS`, `WM_KILLFOCUS` or
  the `SetFocus` and `SetActiveWindow` services) queues `EN_SETFOCUS` or
  `EN_KILLFOCUS`; the parent receives each code as a posted `WM_COMMAND` with
  the control identifier in the low word and the handle in `lParam`.
  `WM_KEYDOWN` with the thread's Ctrl state down on A, C, X or V, the matching
  `WM_CHAR` control code, or `WM_COPY`, `WM_CUT`, `WM_PASTE` and `WM_CLEAR`
  select all, copy, cut, paste or clear through the desktop clipboard. Shift
  with an arrow, Home or End extends the selection from its anchor.
  `ES_MULTILINE` with `ES_WANTRETURN` keeps Enter as a newline; the arrow,
  Home, End, Backspace and Delete keys move or edit through the model. A
  `SetWindowTextA`, `SetDlgItemTextA` or `CreateWindowExA` title also reaches
  the model, and the creation title records no `EN_*` notice.

## Messages

`message.rs` owns the synchronous and posted transport.

- `SendMessageA/W` calls the target immediately and returns its result. A
  dialog procedure receives `WM_INITDIALOG`, `WM_COMMAND` and every other
  message; a guest window calls its window procedure; a system control answers
  through the host control model, with `DefWindowProc`-style zero for a message
  the model does not own. `WM_SETFONT` is accepted and marks the control dirty.
  The template is always Unicode, so the A and W forms share one handler.
- `PostMessageA/W`, `PostThreadMessageA/W` and `PeekMessageA/W` fill the
  owner thread's queue. `GetMessageA/W` removes one matching message and writes
  the 48-byte `MSG`; it answers zero for `WM_QUIT`. This runtime has no host
  input and cannot block a guest thread, so an empty queue answers `-1` with
  `ERROR_NO_MORE_ITEMS` (259) instead of waiting.
- `PostQuitMessage` posts `WM_QUIT` to the calling thread. A guest message loop
  answers it with zero from `GetMessage`; a modal dialog stops and returns
  `-1`. `DispatchMessageA` uses the same dispatcher as `SendMessage`, so a
  posted `WM_COMMAND` reaches a modeless or modal dialog procedure.
- `SendMessage` refuses a window owned by another guest thread with
  `ERROR_WINDOW_OF_OTHER_THREAD`; blocking cross-thread sends are not modelled.

## Painting

`crates/ui-controls/src/paint.rs` is a self-contained raster surface: no
graphics crate, no GDI device context and no macOS window. `user32/paint.rs`
renders one window into an RGBA8 buffer of its client size and keeps it as
`Window::paint`, so a test reads the pixels instead of losing them.

The guest-visible path is `BeginPaint` or `GetDC`, which run `render` before
they answer; `GetDC` paints even when nothing is dirty. The `WM_PAINT` branch
of `dispatch_system_message` runs the same `render`; the paint tests call that
  dispatcher directly. `EndPaint` releases the context that `BeginPaint` put in
the `PAINTSTRUCT`; `ReleaseDC` releases a context from `GetDC`. `InvalidateRect`
sets the dirty flag and `UpdateWindow` repaints when it is set. `SetScrollInfo`,
`GetScrollInfo`, `SetScrollPos`, `GetScrollPos`, `ShowScrollBar` and the
`SBM_*` messages move the real `ScrollBar`; the redraw argument of
`SetScrollInfo` and `SetScrollPos` repaints the parent surface that shows a
scrollbar control. `ShowScrollBar` with `SB_CTL` hides or shows the control and
repaints the parent, so the retained surface never keeps the removed pixels.

Background: the dialog class fills 240, every other window fills white (255);
a test paints a dialog parent and asserts the 240 corner pixel.
Control colours are fixed process-local constants: text black, button face 240,
shadow 160, dark shadow 105, disabled text 109, scroll track 227, highlight
RGB(0, 120, 215) and highlight text white. They follow the documented
system-colour relationships; they are not a measurement of a Windows theme.

Client rendering per class:

- **Static**: text at (1, 1) of its rectangle, with no background of its own.
- **Button**: face fill, one-pixel shadow border; a checked button adds one
  dark inner line on the top and left; text is centred with
  `(width - text_width) / 2` and `(height - 5) / 2`. Only the checked state is
  reachable from a guest message; a test sends `BM_SETCHECK` and asserts the
  sunken top and left edge appear and disappear.
- **Edit**: white fill, one-pixel shadow border, text at (3, 3) on
  eight-pixel lines and four-pixel cells. `ES_LEFT`, `ES_CENTER` and
  `ES_RIGHT` align each line in the inner width; a multiline control starts at
  its stored top line and a single-line control shows line zero. A focused
  control fills selected cells with the highlight colour and draws white
  glyphs; a blur hides that fill unless `ES_NOHIDESEL` is set. A focused,
  enabled control draws a one-pixel caret at the caret cell, even while a
  selection exists. A password control draws one mask per stored unit (the
  `EM_SETPASSWORDCHAR` glyph when the chart has it, otherwise a star); a
  disabled control uses `COLOR_GRAYTEXT` and draws no selection or caret. The
  model clamps `EM_SETSEL` offsets and orders the pair, so a wrong selection
  shows wrong pixels. Seven independent scenes cover caret, focused selection,
  blur, `ES_NOHIDESEL`, scroll, password and multiline (23 paint fixtures in
  total).
- **ListBox**: white fill, one-pixel shadow border and one eight-pixel row per
  visible item, from the clamped top index, with the band starting one pixel
  inside the border. Every selected row gets a seven-pixel highlight band with
  white glyphs; band and text stop before the bottom and right borders and
  before the sixteen-pixel scrollbar when one is shown, and a partial row that
  cannot hold a glyph shows only its band under `LBS_NOINTEGRALHEIGHT`. A
  disabled box draws no band and uses `COLOR_GRAYTEXT`. With `WS_VSCROLL`, a
  vertical bar appears when the items overflow, or disabled with
  `LBS_DISABLENOSCROLL`; it reuses the scrollbar chrome and its thumb answers
  range 0..count-1, page = visible rows and position = top index.
- **ComboBox**: face fill, one-pixel shadow border, a sixteen-pixel arrow field
  at the right with a shadow divider and a 3x3 dark mark, and the selected
  item's text vertically centred in the inner height at `x + 3`. Text is
  clipped before the arrow field and is not drawn when the inner height is less
  than five pixels; a narrow arrow field shrinks the mark so it stays inside
  the border. The drop-down list never opens and the editable field of the
  drop-down style is not modelled.
- **ScrollBar**: track fill, one-pixel shadow border, two 16-pixel arrow boxes
  with a 3x3 mark, and the thumb from `ScrollBar::thumb_rect`: page over span
  for the length, then the position over `max - page + 1` for the offset. The
  thumb travels between the two arrow boxes and never overlaps them. A disabled
  bar draws no thumb; a `WM_ENABLE` test asserts the thumb border is replaced
  by track pixels while the border and an arrow stay.

Font: a 3x5 bitmap, one bit per pixel, 4-pixel advance and 5-pixel height.
`A`-`Z`, `0`-`9`, space, `.`, `!`, `?`, `-`, `:` and `&` have glyphs; lowercase
folds to uppercase; any other byte draws nothing and its cell stays blank.
The letters used by the paint fixtures:

```
H   E   L   O   K   I   T   M
#.#   ###   #..   .#.   #.#   ###   ###   #.#
#.#   #..   #..   #.#   #.#   .#.   .#.   ###
###   ##.   #..   #.#   ##.   .#.   .#.   ###
#.#   #..   #..   #.#   #.#   .#.   .#.   #.#
#.#   ###   ###   .#.   #.#   ###   .#.   #.#
```

There is no anti-aliasing, no ClearType and no font resource. `WM_SETFONT`
is accepted and marks the control dirty, but it does not change the 3x5
bitmap font, and no host font is measured.

Not painted: title bar, frame, menu bar, a clip region (a child is clipped by
the surface bounds only), dialog children other than the six classes above,
and any window that never receives `WM_PAINT` or `BeginPaint`. `crates/render2d` does not exist at this revision, so `paint.rs`
is the only raster path.

`desktop.rs` owns the shared input state and the clipboard:

- Focus, active window, capture and caret are per thread; a window of another
  thread is refused with `ERROR_WINDOW_OF_OTHER_THREAD`. A caret belongs to the
  thread, so `CreateCaret` accepts a window of any thread.
- Cursor position, cursor visibility count and `LoadCursorA` for `IDC_ARROW`;
  no host pointer is read. Each thread owns a 256-byte key state:
  `GetKeyboardState`, `SetKeyboardState`, `GetKeyState` and
  `GetAsyncKeyState` read and write it, so a guest can press Shift before it
  posts a Tab. No host key ever enters it, and the low toggle bit is not
  modelled.
- Clipboard: `OpenClipboard`, `CloseClipboard`, `EmptyClipboard`,
  `SetClipboardData`, `GetClipboardData`, `IsClipboardFormatAvailable`,
  `EnumClipboardFormats`, `RegisterClipboardFormatA`,
  `GetClipboardFormatNameA` and `GetClipboardSequenceNumber`. An `HGLOBAL` is a
  process-heap address. `SetClipboardData` copies the block and frees the
  caller's allocation, as the ownership transfer documents; `GetClipboardData`
  returns a fresh heap block that the caller frees.

`menus.rs` owns menu trees and accelerator tables: `CreateMenu`,
`CreatePopupMenu`, `AppendMenuA`, `InsertMenuA`, `DeleteMenu`,
`GetMenuItemCount`, `GetMenuItemID`, `GetSubMenu`, `GetMenuStringA`,
`EnableMenuItem`, `CheckMenuItem`, `DestroyMenu`, `SetMenu`, `GetMenu`,
`LoadMenuIndirectA`, `TrackPopupMenu`, `CreateAcceleratorTableA`,
`DestroyAcceleratorTable` and `TranslateAcceleratorA`.
`CheckMenuItem` returns the previous check state (`MF_CHECKED` or zero);
`EnableMenuItem` returns `MF_GRAYED` or `MF_ENABLED`. `GetSubMenu` answers the
handle the caller appended as a popup, so a guest can keep editing that
submenu. `TranslateAcceleratorA` matches only an entry with no modifiers,
because no key is down before a posted message, and then calls the window
procedure with `WM_COMMAND` and bit 16 of `wParam` set; it does not post.

`dialogs.rs` owns dialog templates and message boxes:

- `GetDialogBaseUnits` answers the 6x11 system cell.
- `MapDialogRect` converts the rectangle of a dialog created from a template.
- `CreateDialogIndirectParamA` and `CreateDialogIndirectParamW` parse the
  template, create the dialog and its controls, deliver `WM_INITDIALOG` to the
  guest procedure and return the dialog handle. The template is always Unicode,
  so both names share one implementation. `EndDialog` ends a modeless dialog.
- `DialogBoxIndirectParamA/W` parse the same templates, create every child at
  its `MapDialogRect` geometry, deliver `WM_INITDIALOG`, then run a cooperative
  modal loop. The loop removes posted messages for the dialog, calls the dialog
  procedure for each one, and stops when the procedure calls `EndDialog`; the
  dialog and its children are removed and the `EndDialog` result is returned.
  The A and W forms share one implementation. With no host input, a dialog that
  posts no message and does not end during `WM_INITDIALOG` returns `-1` with
  `ERROR_NO_MORE_ITEMS`.
- `MessageBoxA/W` is documented as a headless policy: it validates the text and
  caption pointers and the button and icon bits, then returns the identifier of
  the box's default button (the first button, or the one named by
  `MB_DEFBUTTON2/3/4`). It shows nothing. The identifiers follow the public
  `MB_*` values: `IDOK` 1, `IDCANCEL` 2, `IDABORT` 3, `IDRETRY` 4, `IDIGNORE` 5,
  `IDYES` 6, `IDNO` 7, `IDTRYAGAIN` 10, `IDCONTINUE` 11.
- `IsDialogMessageA/W` implement the documented dialog keyboard interface
  for `WM_KEYDOWN`, `WM_CHAR` and `WM_SYSCHAR`. A message must target the
  dialog or one of its direct children. A handled key answers `TRUE`; every
  other message, including `WM_KEYUP`, answers `FALSE`, so the caller must not
  dispatch it.
- Tab and Shift+Tab walk the enabled, visible `WS_TABSTOP` controls in
  creation order and wrap. Shift+Tab with the focus outside the control chain
  starts at the last stop; plain Tab starts at the first. Ctrl has no separate
  dialog manager meaning, so Ctrl+Tab behaves as Tab. Shift comes from the
  calling thread's key state, not from the message.
- Before it handles a key, the manager sends the focused control
  `WM_GETDLGCODE` with the key and the `MSG` pointer. A control answer with
  `DLGC_WANTALLKEYS`, or with the bit for that key (`DLGC_WANTTAB`,
  `DLGC_WANTARROWS`, `DLGC_WANTCHARS`), keeps the key and the manager answers
  `FALSE`. `WM_CHAR` also refuses a focused control that returns
  `DLGC_HASSETSEL`, so an edit box keeps a plain character. `VK_RETURN`,
  `VK_ESCAPE` and `WM_SYSCHAR` only honour `DLGC_WANTALLKEYS`. The predefined
  classes answer as documented: a button
  returns `DLGC_BUTTON` plus `DLGC_DEFPUSHBUTTON`,
  `DLGC_UNDEFPUSHBUTTON` or `DLGC_RADIOBUTTON`; an edit returns
  `DLGC_WANTCHARS | DLGC_HASSETSEL`; a static returns `DLGC_STATIC`; a list
  box or combo box returns `DLGC_WANTARROWS | DLGC_WANTCHARS`; a scrollbar
  returns `DLGC_WANTARROWS`.
- The direction keys move the focus inside the `WS_GROUP`-delimited group that
  holds the focused control, skipping static, disabled and invisible
  controls. The system moves `WS_TABSTOP` to the control reached, as MSDN
  describes, so Tab later returns to it. When the focused control is an
  option button (`BS_RADIOBUTTON` or `BS_AUTORADIOBUTTON`), the arrows move
  only between the option buttons of that group and wrap inside it; the new
  button is clicked. The click follows the `BM_CLICK` rules: an
  `BS_AUTORADIOBUTTON` is checked and the other automatic option buttons of
  the group are cleared, an `BS_AUTOCHECKBOX` or `BS_AUTO3STATE` changes its
  check state, and a disabled or invisible control does nothing.
- `VK_SPACE` clicks the focused button, checkbox or option button with the
  same rules and sends the parent `WM_COMMAND` with the control identifier and
  `BN_CLICKED` (zero) in the high word and the control handle in `lParam`.
  A guest-class control receives `BM_CLICK` instead and is responsible for
  its own notification. A guest `SendMessage` with `BM_CLICK` to a system
  button performs the same automatic check and option-button changes and
  sends the parent `BN_CLICKED`; a disabled or invisible button does nothing.
- A `WM_SYSCHAR` mnemonic search, or an Alt-held `WM_CHAR` search, builds
  candidates from enabled, visible tab stops in tab order, starting at the
  first stop and wrapping, then appends controls outside that walk in creation
  order. It reads the first unescaped `&` (`&&` is a literal ampersand),
  ignores `SS_NOPREFIX` statics, and compares case-insensitively. A `WM_CHAR`
  without Alt is ignored. For `WM_CHAR`, the focused control must not return
  `DLGC_WANTCHARS`, `DLGC_WANTALLKEYS` or `DLGC_HASSETSEL`; for `WM_SYSCHAR`
  only `DLGC_WANTALLKEYS` blocks. Each candidate is asked for its own
  `WM_GETDLGCODE`; a `DLGC_HASSETSEL` answer refuses that candidate whatever
  its class. The first accepted candidate is the target, so duplicate
  mnemonics resolve by tab order. A refusal or no match leaves focus and the
  anchor unchanged. A static label moves the focus to the first tab stop after
  it; any other control moves the focus to itself. The default push button then
  sends its `BN_CLICKED` command; another button with a unique mnemonic gets
  `BM_CLICK`; a duplicate mnemonic only moves the focus.
- `VK_RETURN` commands the dialog's default identifier. The dialog starts
  with the first enabled, visible `BS_DEFPUSHBUTTON` identifier.
  `DM_GETDEFID` answers `MAKELONG(id, DC_HASDEFID)` or zero, and
  `DM_SETDEFID` sets any identifier, including one with no control, or clears
  the default with zero. With no default identifier, Enter commands `IDOK`.
  `VK_ESCAPE` always commands `IDCANCEL` with a null `lParam`.
- Every focus move made by the manager sets the thread focus and then sends
  `WM_KILLFOCUS` to the losing child (its `wParam` is the gaining handle) and
  `WM_SETFOCUS` to the gaining child (its `wParam` is the losing handle). The
  direct `SetFocus` service still only records the focus.
- Sending `WM_NEXTDLGCTL` to a dialog whose procedure returns zero runs the
  `DefDlgProc` fallback. A TRUE low word in `lParam` focuses `wParam`, which
  must be a direct child. A FALSE low word moves to the next tab stop when
  `wParam` is zero and to the previous one for any other value, wrapping in
  both directions. An invalid handle, a handle outside the dialog or a missing
  tab stop changes neither focus nor the anchor. The move sends the same
  `WM_KILLFOCUS`/`WM_SETFOCUS` pair; an edit target then receives
  `EM_SETSEL(0, -1)`. A focused push button becomes the current default
  identifier; moving to a non-pushbutton restores the identifier remembered
  from the template or the latest `DM_SETDEFID`. The border is not repainted.

## Desktop DLLs

- **`comctl32.dll`**: `InitCommonControlsEx` checks the structure size (8) and
  the class mask (bits 0 to 15), accepts `ICC_STANDARD_CLASSES` (0x4000) and
  refuses every other class group with `ERROR_NOT_SUPPORTED`, because no list
  view, tree view, toolbar or other common control class exists.
  `ImageList_Create`, `ImageList_Destroy`,
  `ImageList_GetImageCount`, `ImageList_SetImageCount` and
  `ImageList_GetIconSize` keep width, height and a bounded image count.
  `ImageList_Add` returns `-1` with `ERROR_NOT_SUPPORTED`, because there is no
  bitmap object to add.
- **`uxtheme.dll`**: visual styles are inactive. `IsThemeActive`, `IsAppThemed`
  and `IsCompositionActive` are zero; `OpenThemeData` and `GetWindowTheme` are
  zero; `CloseThemeData` and `SetWindowTheme` return `S_OK`; drawing,
  `GetThemeColor` and `EnableThemeDialogTexture` return `E_NOTIMPL`;
  `GetThemeSysColor` returns `CLR_INVALID`.
- **`dwmapi.dll`**: desktop composition is off. `DwmIsCompositionEnabled` writes
  `FALSE` and returns `S_OK`; `DwmSetWindowAttribute`, `DwmGetWindowAttribute`
  and `DwmExtendFrameIntoClientArea` return `DWM_E_COMPOSITIONDISABLED`
  (`0x80263001`); `DwmEnableComposition` and `DwmFlush` return `S_OK` without
  changing the answer; the present parameters and colorization calls return
  `E_NOTIMPL`.
- **`imm32.dll`**: no input method is installed. `ImmGetContext` is `NULL`,
  `ImmGetOpenStatus` and `ImmGetConversionStatus` are zero,
  `ImmGetCompositionStringA/W` return `IMM_ERROR_NODATA` (`-1`), and the
  registration and configuration calls report failure. `ImmDestroyContext`
  answers `FALSE`.

## Limits

- Painting is a headless raster path, not GDI: no device context can draw, no
  brush or pen or font object exists, there is no clip region, and only Static,
  Button, Edit, ListBox, ComboBox and ScrollBar paint. Chrome is a simplified
  one-pixel border, not the native control drawing, and the 3x5 bitmap font
  covers only the characters listed above. The combo box never opens. List
  boxes have fixed eight-pixel rows: no sorting, owner drawing, item data, tab
  stops, columns, horizontal scrolling or variable item heights, and
  `LBS_EXTENDEDSEL` degrades to multiple selection without a shift anchor.
- No host input: the pointer never moves, no key is down and the clipboard is
  process-local. A posted message is the only way to continue a modal dialog or
  to feed `IsDialogMessage`.
- `IsDialogMessage` reads `WM_KEYDOWN`, `WM_CHAR` and `WM_SYSCHAR`. It does
  not translate a virtual key or synthesise `WM_CHAR`; the guest must post the
  character and set `VK_MENU` through `SetKeyboardState` for a plain-letter
  mnemonic.
- `WM_NEXTDLGCTL` moves the focus, anchor and current default identifier,
  but does not repaint a default-button border. `DLGC_HASSETSEL` is consulted
  on the focused control and on every mnemonic candidate through its own
  `WM_GETDLGCODE`, including a guest class. A disabled default button is still
  commanded by Enter.
- `DM_SETDEFID` changes the identifier but does not repaint a default-button
  border; Windows itself documents that the old border can remain. A mouse
  double-click, default-button animation and IME interaction are absent
  because there is no host input or IME.
- No resource lookup for menu or title ordinals: such a control starts with
  empty text.
- No themed drawing, no compositor and no IME.
- `CreateDialogIndirectParamA/W` create a modeless dialog;
  `DialogBoxIndirectParamA/W` create a modal one and drive it with posted
  messages. A guest-class child receives `WM_NCCREATE` and `WM_CREATE` with a
  `CREATESTRUCTA` whose `lpCreateParams` points at the template item's
  `extraCount` bytes; the parent, `hInstance`, style, extended style and
  rectangle come from the dialog and the item. An invalid item or a child that
  refuses `WM_NCCREATE` removes the whole dialog subtree. `MessageBoxA/W`
  accepts a terminated caption or text string only and still returns the
  default button without showing a box.
- The window table has no Z-order, so `GetWindow(GW_HWNDFIRST/GW_HWNDNEXT)`
  walks creation order, not stacking order.
- `CreateWindowExA` refuses a non-zero extended style and per-class extra
  bytes (icon, cursor, background), because the non-client frame is not painted.
- There is no `*W` menu or accelerator form; `CreateDialogIndirectParamW`
  shares the A form's template path. Only one scroll state exists per window;
  the `SB_*` bar argument is checked but all bars share that state.
  `ShowScrollBar` with `SB_CTL` hides the control itself.
- Dialog base units from a font use the half-width assumption above.

## Evidence

- `cargo test -p xenora-ui-controls`: 42 tests (26 unit, 11 paint and 5 template
  fixture tests).
- `cargo clippy -p xenora-ui-controls --all-targets -- -D warnings`: clean.
- `python3 scripts/audit/ui_paint_oracle.py --check`: passes against nine
  fixtures: `paint-scene.rgba` and `.json`, `controls-scene.rgba` and `.json`,
  `list-scroll-scene.rgba` and `.json`, `list-multi-scene.rgba` and `.json`,
  and `font-chart.txt`. The second scene is a 120x64 white window with a list
  box and a combo box. The third is a scrolled list box: `WS_VSCROLL`, ten
  items, top index 3, item 5 selected and six visible rows. The fourth is a
  multiple-selection list box with items 1 and 3 selected and no scrollbar.
- `python3 scripts/audit/ui_template_oracle.py --check`: passes.
- `cargo build -p xenora-loader`: clean, no warnings.
- `cargo test -p xenora-loader --lib`: 655 passed, 0 failed, 7 ignored. The new
  `a_real_wm_paint_renders_the_oracle_scene` test sends `WM_PAINT` to a 160x96
  window, checks literal pixels for the static glyph, the checked button, the
  edit selection and the scrollbar thumb, compares all 61,440 bytes with the
  fixture in the tree, then moves the thumb through `SetScrollInfo` and
  `SetScrollPos`, including both endpoints (row 25 at the top, row 63 at the
  bottom, so it never enters an arrow box). A second test,
  `a_painted_edit_uses_the_buffer_selection_rules`, paints a reversed,
  out-of-range `EM_SETSEL` state and checks that the cells selected by the
  clamped `EditBuffer` selection are the highlighted ones. A third test drives
  `SBM_SETRANGE` (minimum in `wParam`, maximum in `lParam`) and `SBM_SETPOS`
  with a redraw, and checks the thumb at both ends. A fourth sends
  `WM_ENABLE(FALSE)` and `WM_ENABLE(TRUE)` to the bar and asserts literal
  pixels: the thumb border becomes track colour and the border and arrow stay,
  then the thumb returns. A fifth sends `BM_SETCHECK` and asserts the checked
  sunken edge and that the dialog parent paints face colour 240. The
  `xenora-ui-controls` paint suite also compares all 43 documented glyphs with
  the Python oracle's font chart, so the font claim does not rest on the eight
  letters of the scene. A sixth test builds a 120x64 window with a list box at
  (4, 4, 60, 52) and a combo box at (72, 4, 44, 16). It fills both and selects
  index 1 through the control dispatcher, proves that `LB_ADDSTRING` is not
  handled by the combo box and that `CB_GETCOUNT` is not handled by the list
  box, reads `CB_GETLBTEXT`, sends `WM_PAINT`, asserts the list border, the
  selection band,
  the white selected glyph, an unselected row, the combo border and text, its
  arrow divider and its mark, then compares all 30,720 surface bytes with
  `controls-scene.rgba`. Four more tests create list boxes through the private
  `start_creation` body behind `CreateWindowExA`, populate, scroll and select
  them through `dispatch_system_message`; one checks the documented sentinel
  and mode rules, and the scrolled and multiple-selection scenes send
  `WM_PAINT`, compare the whole 30,720-byte surfaces with
  `list-scroll-scene.rgba` and `list-multi-scene.rgba`, and re-read every
  `key_pixels` entry of the two JSON artifacts to assert those pixels against
  the rendered surface.
- The tests ran locally on Apple Silicon with the sibling
  `xenora-shader` dev-dependency temporarily disabled because that crate does
  not build at this revision and is outside this change; the manifest was
  restored afterwards. The loader test target does not compile while that crate
  is broken.
- `cargo test -p xenora-loader --test user32_dialogs`: 1 passed. The original
  compiled guest builds a classic `DLGTEMPLATE` in memory and calls
  `DialogBoxIndirectParamA` and then `DialogBoxIndirectParamW`. Inside
  `WM_INITDIALOG` it checks the button at the `MapDialogRect` geometry
  `(15,15)-(105,36)`, its `OK` text, synchronous `WM_SETTEXT`,
  `WM_SETFONT`, `WM_GETTEXTLENGTH` and `WM_COMMAND` through `SendMessageA/W`,
  then posts `WM_SETFONT` and `WM_COMMAND` and requires the modal loop to
  deliver both before `EndDialog` returns 42 and 43. It runs at scheduler
  quanta 1, 64 and 1024. It also checks that the
  dialog and child are gone, that the queue is empty, that a thread message is
  retrieved by `GetMessageA`, and that `PostQuitMessage` makes `GetMessageA`
  return zero. Modeless dialogs created by `CreateDialogIndirectParamA` and
  `CreateDialogIndirectParamW` also receive a posted `WM_COMMAND` through
  `DispatchMessageA`. The A modeless phase peeks and retrieves with
  `PeekMessageA` and `GetMessageA`; the W modeless phase uses `PeekMessageW`
  and `GetMessageW`.
  A guest-class child in the template has 12 bytes of `extraCount` data. Its
  procedure checks the `CREATESTRUCTA` parent, `hInstance`, style, extended
  style and `(15,45)-(135,66)` rectangle during `WM_NCCREATE` and `WM_CREATE`,
  and reads the sentinel values `0x58444c47`, `0x1234`, `0xabcd` and
  `0x55aa55aa` through `lpCreateParams`. The A modal and A modeless phases
  also check the ANSI class and title strings; the W modal and W modeless
  phases check the UTF-16 strings. Each phase resets the child and message
  globals before it starts. A custom child message reaches the same procedure
  through `SendMessageA/W` and again through a posted message that
  `GetMessageA/W` retrieves and `DispatchMessageA` delivers, in both modeless
  phases. Both a template that adds the unknown ordinal `0x0086` and a child
  that returns zero from `WM_NCCREATE` cause both entry points to fail, leave
  no candidate window handle, keep the queue empty and let `UnregisterClassA`
  succeed. A button-only dialog proves that a template with no guest child
  still reaches `WM_INITDIALOG`. Removing the transport, the creation
  callbacks or the posted-message drain makes the guest exit with a non-zero
  code.
- `cargo test -p xenora-loader --test user32_dialog_keyboard`: 1 passed. The
  original compiled guest builds a 100x60 dialog template in memory with an
  `OK` button (`WS_TABSTOP | BS_DEFPUSHBUTTON`, identifier 1) and a `Cancel`
  button (`WS_TABSTOP`, identifier 2), then runs the same checks through both
  `CreateDialogIndirectParamA` and `CreateDialogIndirectParamW`. It sets the
  focus to `OK`, posts `WM_KEYDOWN`/`VK_TAB`, retrieves the message with
  `GetMessageA/W`, and requires `IsDialogMessageA/W` to answer 1 and move the
  focus to `Cancel`. It then posts `VK_RETURN` and requires `WM_COMMAND` with
  `IDOK` and the `OK` child as `lParam`, and `VK_ESCAPE` and requires
  `WM_COMMAND` with `IDCANCEL` and a null `lParam`. A posted `WM_KEYUP` answers
  0 and leaves the queue empty. `EndDialog` then removes the dialog and its
  controls. It runs at scheduler quanta 1, 64 and 1024.
- `cargo test -p xenora-loader --test user32_dialog_manager`: 1 passed. The
  original compiled guest builds a 22-item dialog with a static mnemonic, an
  edit carrying the `&Select` text, two push buttons, three automatic option
  buttons in one `WS_GROUP` group, an automatic checkbox in a second group, an
  automatic three-state button, a manual check box, a mnemonic button, nine
  guest-class controls, and disabled and invisible controls. The guest patches
  the classic template's `cdit` field to 22 and checks that count before it
  creates the dialog. Six of the guest controls exercise mnemonic selection: a
  tab-stop `&Unique` that returns `DLGC_HASSETSEL`, a tab-stop `&Plain` that
  returns zero, a non-tabstop `&Zed` before a tab-stop `&Zed`, and a tab-stop
  `&View` before a non-tabstop `&View`. `GetWindow(GW_CHILD/GW_HWNDNEXT)`
  checks that the non-tabstop `&Zed` and `&View` controls have the lower child
  indices, and direct `WM_GETDLGCODE` calls check the two flag values. For both
  `CreateDialogIndirectParamA` and `CreateDialogIndirectParamW` it checks:
  plain Tab from outside focuses the first tab stop; Shift+Tab from outside
  wraps to the last tab stop; Tab wraps from the last to the first; the
  creation-order walk skips the disabled and invisible controls; the first
  guest filter keeps Tab and Right with `DLGC_WANTTAB | DLGC_WANTARROWS` and
  answers `FALSE`; the third filter keeps Enter, Escape and the `&Apply`
  character with `DLGC_WANTALLKEYS`; Shift+Tab from the second filter moves
  back and records `WM_KILLFOCUS`/`WM_SETFOCUS` with the documented `wParam`;
  the arrows move and click the option buttons in both directions and wrap
  inside the group; `WS_TABSTOP` follows the reached option button; Space
  toggles the checkbox and clicks the option button; Space on the edit is
  refused by `DLGC_WANTCHARS`; direct `BM_CLICK` through both
  `SendMessageA` and `SendMessageW` clicks the push button, toggles the
  checkbox, cycles the three-state button through 1 and 2 back to 0, checks
  the option button, and notifies for a manual check box without changing its
  state, while disabled or invisible buttons do not notify; the parent
  `WM_COMMAND` reads the already changed check state;   the `&Apply` mnemonic
  focuses and clicks the button; the `&OK` default mnemonic focuses and
  commands the default button;
  the `&Name` static mnemonic focuses the edit; `&Disabled` and `&Hidden` do
  not match; `WM_NEXTDLGCTL` with an explicit handle and a TRUE `lParam`
  focuses that child and records both focus notifications, and a following Tab
  proves the anchor moved; `lParam` FALSE moves next for zero and previous for
  nonzero, wrapping; invalid handles and the dialog handle leave focus and the
  anchor unchanged; Alt-held `WM_CHAR` `a` focuses and clicks `&Apply`, the
  edit keeps the same character through `DLGC_WANTCHARS`, `WM_CHAR` without
  Alt is ignored, and the `&Select` edit is refused as a mnemonic target
  through `DLGC_HASSETSEL`; the guest-class `&Unique` control is refused by
  both plain-letter and Alt-letter forms with focus and the tab anchor
  unchanged, while `&Plain` is selected; `&Zed` and `&View` select the tab-stop
  control even when the other duplicate has the lower child index, in both
  plain-letter and Alt-letter forms; focusing the edit through `WM_NEXTDLGCTL` selects
  all seven of its characters; focusing Cancel makes `DM_GETDEFID` answer
  `0x534B0002` and Enter command Cancel, then focusing a non-button restores
  `0x534B0001`; `DM_SETDEFID` switches Enter
  to Cancel and to an identifier with no control; a cleared default makes
  Enter command `IDOK`; and Escape commands `IDCANCEL`. It runs at scheduler
  quanta 1, 64 and 1024 and checks clean teardown.
- `cargo clippy -p xenora-loader --lib -- -D warnings`: the campaign parent
  `ade55144b` fails at `crates/loader/src/dbt.rs:1072` with
  `needless_borrow`, and the campaign commit reports the same single lint.
  The file is unchanged by this campaign, so strict loader clippy is not
  clean on either commit. The changed files pass clippy.
- The repo-wide `cargo fmt --all -- --check` still fails only in inherited
  files this work does not touch: `crates/cli/src/runner.rs`,
  `crates/loader/src/dbt.rs`, `crates/loader/src/exceptions/faults.rs`,
  `crates/loader/src/module_store.rs`, `crates/loader/src/scheduler.rs`,
  `crates/loader/src/services/gdk_queue.rs`,
  `crates/loader/src/services/modules.rs`,
  `crates/loader/src/services/xasync.rs` and
  `crates/loader/tests/guest_c_seh.rs`. The changed files pass
  `rustfmt --check`.
- The focus messages are observable only on guest-class children, because a
  predefined control does not call a guest procedure. The fixture uses nine
  guest-class controls to assert both directions, the `DLGC_WANTALLKEYS` veto,
  the guest-class `DLGC_HASSETSEL` refusal, the plain guest selection and the
  duplicate tab-order cases; the focus handles of the system controls are
  checked directly.
- `python3 scripts/audit/runtime_inventory.py` regenerated
  `docs/runtime/inventory.md` and `inventory.json` in a clean worktree of this
  commit, and `--check` passes there. Compared with the base commit the
  snapshot adds `SetKeyboardState` as a manual partial `user32.dll`
  registration: 1681 canonical services, 617 manual registrations and 1357
  partial services, each one more. The example builds no guest target and
  does not touch the broken `xenora-shader` dev-dependency, so no manifest
  workaround was needed.
- The Rust renderer and the Python oracle were written separately from the same
  documented colour rules and font chart. Both implementations and the font
  chart come from this change, so this is an independent second implementation,
  not an external reference renderer. No Windows execution comparison was made,
  and the simplified chrome was not compared with native control drawing.
