// SPDX-License-Identifier: GPL-3.0-or-later

// Original Win64 program that checks the documented Win32 dialog keyboard
// manager through IsDialogMessageA/W. The expected order comes from the
// public Dialog Box Keyboard Interface rules: creation-order WS_TABSTOP
// navigation, WM_NEXTDLGCTL, WS_GROUP arrow movement, option-button
// selection, Space clicks, Alt-letter and plain-letter mnemonic labels,
// tab-order mnemonic selection, per-candidate WM_GETDLGCODE filtering
// (including DLGC_HASSETSEL on a guest class), focus notifications and
// DM_SETDEFID. The program does not read Xenora source.

typedef unsigned int u32;
typedef unsigned short u16;
typedef unsigned short atom;
typedef unsigned long long u64;
typedef long long lparam;
typedef long long lresult;
typedef void *handle;
typedef lresult(__stdcall *dialog_proc_fn)(handle, u32, u64, lparam);
typedef lresult(__stdcall *window_proc_fn)(handle, u32, u64, lparam);

struct window_class {
    u32 size, style;
    window_proc_fn proc;
    int class_extra, window_extra;
    handle instance, icon, cursor, background;
    const char *menu_name, *class_name;
    handle small_icon;
};

struct message {
    handle hwnd;
    u32 id;
    u64 wparam;
    lparam lparam;
    u32 time;
    struct { int x, y; } point;
    u32 private_value;
};

_Static_assert(sizeof(struct window_class) == 80, "Win64 WNDCLASSEXA size");
_Static_assert(sizeof(struct message) == 48, "Win64 MSG size");

#define IMPORT __declspec(dllimport)
IMPORT atom __stdcall RegisterClassExA(const struct window_class *);
IMPORT int __stdcall UnregisterClassA(const char *, handle);
IMPORT handle __stdcall CreateDialogIndirectParamA(handle, const void *, handle,
                                                   dialog_proc_fn, lparam);
IMPORT handle __stdcall CreateDialogIndirectParamW(handle, const void *, handle,
                                                   dialog_proc_fn, lparam);
IMPORT int __stdcall IsDialogMessageA(handle, const struct message *);
IMPORT int __stdcall IsDialogMessageW(handle, const struct message *);
IMPORT lresult __stdcall SendMessageA(handle, u32, u64, lparam);
IMPORT lresult __stdcall SendMessageW(handle, u32, u64, lparam);
IMPORT int __stdcall PostMessageA(handle, u32, u64, lparam);
IMPORT int __stdcall PostMessageW(handle, u32, u64, lparam);
IMPORT int __stdcall GetMessageA(struct message *, handle, u32, u32);
IMPORT int __stdcall GetMessageW(struct message *, handle, u32, u32);
IMPORT int __stdcall PeekMessageA(struct message *, handle, u32, u32, u32);
IMPORT int __stdcall EndDialog(handle, lresult);
IMPORT handle __stdcall GetDlgItem(handle, int);
IMPORT handle __stdcall GetWindow(handle, u32);
IMPORT handle __stdcall SetFocus(handle);
IMPORT handle __stdcall GetFocus(void);
IMPORT int __stdcall SetKeyboardState(const unsigned char *);
IMPORT int __stdcall IsWindow(handle);
IMPORT __declspec(noreturn) void __stdcall ExitProcess(u32);

#define CHECK(condition, code) do { if (!(condition)) ExitProcess(code); } while (0)

#define WM_SETFOCUS 0x0007u
#define WM_KILLFOCUS 0x0008u
#define WM_NEXTDLGCTL 0x0028u
#define WM_KEYDOWN 0x0100u
#define WM_CHAR 0x0102u
#define WM_SYSCHAR 0x0106u
#define WM_COMMAND 0x0111u
#define WM_GETDLGCODE 0x0087u
#define WM_INITDIALOG 0x0110u
#define BM_GETCHECK 0x00f0u
#define BM_CLICK 0x00f5u
#define EM_GETSEL 0x00b0u

#define DM_GETDEFID 0x0400u
#define DM_SETDEFID 0x0401u

#define VK_SHIFT 0x10u
#define VK_MENU 0x12u
#define VK_TAB 0x09u
#define VK_RETURN 0x0du
#define VK_ESCAPE 0x1bu
#define VK_SPACE 0x20u
#define VK_LEFT 0x25u
#define VK_UP 0x26u
#define VK_RIGHT 0x27u
#define VK_DOWN 0x28u

#define PM_REMOVE 0x0001u
#define GW_HWNDNEXT 2u
#define GW_CHILD 5u
#define DS_MODALFRAME 0x0080u
#define WS_POPUP 0x80000000u
#define WS_CAPTION 0x00c00000u
#define WS_CHILD 0x40000000u
#define WS_VISIBLE 0x10000000u
#define WS_DISABLED 0x08000000u
#define WS_BORDER 0x00800000u
#define WS_TABSTOP 0x00010000u
#define WS_GROUP 0x00020000u
#define BS_CHECKBOX 0x00000002u
#define BS_AUTOCHECKBOX 0x00000003u
#define BS_AUTO3STATE 0x00000006u
#define BS_AUTORADIOBUTTON 0x00000009u
#define BS_DEFPUSHBUTTON 0x00000001u

#define DLGC_WANTARROWS 0x0001u
#define DLGC_WANTTAB 0x0002u
#define DLGC_WANTALLKEYS 0x0004u
#define DLGC_HASSETSEL 0x0008u

#define IDOK 1
#define IDCANCEL 2
#define ID_STATIC 100
#define ID_EDIT 101
#define ID_RED 10
#define ID_GREEN 11
#define ID_BLUE 12
#define ID_CHECK 13
#define ID_APPLY 14
#define ID_FILTER1 15
#define ID_FILTER2 16
#define ID_FILTER3 19
#define ID_FILTER4 23
#define ID_FILTER5 24
#define ID_FILTER6 25
#define ID_FILTER7 26
#define ID_FILTER8 27
#define ID_FILTER9 28
#define ID_TRISTATE 20
#define ID_MANUAL 21
#define ID_DISABLED 17
#define ID_HIDDEN 18

static unsigned char template[2048];
static u32 template_length;
static u32 template_item_count;

static handle dialog;
static handle control_edit;
static handle control_ok;
static handle control_cancel;
static handle control_red;
static handle control_green;
static handle control_blue;
static handle control_check;
static handle control_apply;
static handle control_disabled;
static handle control_hidden;
static handle control_tri;
static handle control_manual;
static handle filter1;
static handle filter2;
static handle filter3;
static handle filter4;
static handle filter5;
static handle filter6;
static handle filter7;
static handle filter8;
static handle filter9;
static int wide_mode;

static struct message message;
static u64 command_wparam[64];
static handle command_control[64];
static u64 command_state[64];
static int command_count;

struct focus_event {
    u32 message;
    handle hwnd;
    u64 wparam;
};

static struct focus_event focus_events[64];
static int focus_event_count;

static void put16(u32 value)
{
    template[template_length++] = (unsigned char)(value & 0xffu);
    template[template_length++] = (unsigned char)((value >> 8) & 0xffu);
}

static void put32(u32 value)
{
    for (int byte = 0; byte < 4; ++byte)
        template[template_length++] = (unsigned char)((value >> (byte * 8)) & 0xffu);
}

static void put_text(const char *text)
{
    while (*text)
        put16((unsigned char)*text++);
    put16(0);
}

static void align_dword(void)
{
    while ((template_length & 3u) != 0)
        template[template_length++] = 0;
}

static void item_begin(u32 style, u16 x, u16 y, u16 cx, u16 cy, u16 id)
{
    ++template_item_count;
    put32(style);
    put32(0);
    put16(x);
    put16(y);
    put16(cx);
    put16(cy);
    put16(id);
}

static void item_system(u16 ordinal, const char *text)
{
    put16(0xffff);
    put16(ordinal);
    put_text(text);
    put16(0);
    align_dword();
}

static void item_guest(const char *class_name, const char *text)
{
    put_text(class_name);
    put_text(text);
    put16(0);
    align_dword();
}

static void build_template(void)
{
    template_length = 0;
    template_item_count = 0;
    put32(WS_POPUP | WS_CAPTION | DS_MODALFRAME);
    put32(0);
    put16(0); // cdit, patched after the items are built
    put16(0);
    put16(0);
    put16(140);
    put16(140);
    put16(0);
    put16(0);
    put_text("Manager");
    align_dword();

    item_begin(WS_CHILD | WS_VISIBLE, 5, 5, 40, 10, ID_STATIC);
    item_system(0x0082, "&Name");
    item_begin(WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_BORDER, 50, 5, 80, 12, ID_EDIT);
    item_system(0x0081, "&Select");
    item_begin(WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON, 5, 20, 40, 14, IDOK);
    item_system(0x0080, "&OK");
    item_begin(WS_CHILD | WS_VISIBLE | WS_TABSTOP, 50, 20, 40, 14, IDCANCEL);
    item_system(0x0080, "Cancel");
    item_begin(WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_GROUP | BS_AUTORADIOBUTTON,
               5, 38, 40, 10, ID_RED);
    item_system(0x0080, "&Red");
    item_begin(WS_CHILD | WS_VISIBLE | BS_AUTORADIOBUTTON, 50, 38, 40, 10, ID_GREEN);
    item_system(0x0080, "&Green");
    item_begin(WS_CHILD | WS_VISIBLE | BS_AUTORADIOBUTTON, 95, 38, 40, 10, ID_BLUE);
    item_system(0x0080, "&Blue");
    item_begin(WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_GROUP | BS_AUTOCHECKBOX,
               5, 52, 60, 10, ID_CHECK);
    item_system(0x0080, "Check &me");
    item_begin(WS_CHILD | WS_VISIBLE | WS_TABSTOP, 70, 52, 40, 14, ID_APPLY);
    item_system(0x0080, "&Apply");
    item_begin(WS_CHILD | WS_VISIBLE | WS_TABSTOP, 5, 100, 40, 10, ID_FILTER4);
    item_guest("XFilter", "&Unique");
    item_begin(WS_CHILD | WS_VISIBLE | WS_TABSTOP, 50, 100, 40, 10, ID_FILTER5);
    item_guest("XFilter", "&Plain");
    item_begin(WS_CHILD | WS_VISIBLE, 5, 112, 40, 10, ID_FILTER6);
    item_guest("XFilter", "&Zed");
    item_begin(WS_CHILD | WS_VISIBLE | WS_TABSTOP, 50, 112, 40, 10, ID_FILTER7);
    item_guest("XFilter", "&Zed");
    item_begin(WS_CHILD | WS_VISIBLE | WS_TABSTOP, 95, 112, 40, 10, ID_FILTER8);
    item_guest("XFilter", "&View");
    item_begin(WS_CHILD | WS_VISIBLE, 95, 100, 40, 10, ID_FILTER9);
    item_guest("XFilter", "&View");
    item_begin(WS_CHILD | WS_VISIBLE | WS_TABSTOP, 5, 70, 30, 14, ID_FILTER1);
    item_guest("XFilter", "One");
    item_begin(WS_CHILD | WS_VISIBLE | WS_TABSTOP, 40, 70, 30, 14, ID_FILTER2);
    item_guest("XFilter", "Two");
    item_begin(WS_CHILD | WS_VISIBLE, 110, 70, 25, 14, ID_FILTER3);
    item_guest("XFilter", "Three");
    item_begin(WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_DISABLED, 75, 70, 50, 14, ID_DISABLED);
    item_system(0x0080, "&Disabled");
    item_begin(WS_CHILD | WS_TABSTOP, 5, 90, 40, 14, ID_HIDDEN);
    item_system(0x0080, "&Hidden");
    item_begin(WS_CHILD | WS_VISIBLE | BS_AUTO3STATE, 50, 90, 40, 10, ID_TRISTATE);
    item_system(0x0080, "Tri");
    item_begin(WS_CHILD | WS_VISIBLE | BS_CHECKBOX, 95, 90, 40, 10, ID_MANUAL);
    item_system(0x0080, "Manual");
    CHECK(template_item_count == 22, 8);
    template[8] = (unsigned char)(template_item_count & 0xffu);
    template[9] = (unsigned char)((template_item_count >> 8) & 0xffu);
    CHECK(template_length <= sizeof(template), 7);
}

static lresult send_message(handle control, u32 id, u64 wparam, lparam parameter)
{
    return wide_mode ? SendMessageW(control, id, wparam, parameter)
                     : SendMessageA(control, id, wparam, parameter);
}

static lresult __stdcall filter_procedure(handle hwnd, u32 id, u64 wparam,
                                          lparam parameter)
{
    (void)parameter;
    if (id == WM_GETDLGCODE && hwnd == filter3)
        return DLGC_WANTALLKEYS;
    if (id == WM_GETDLGCODE && hwnd == filter4)
        return DLGC_HASSETSEL;
    if (id == WM_GETDLGCODE) {
        // The first filter keeps Tab and the arrows. The second lets the
        // dialog manager handle them.
        if (hwnd == filter1)
            return DLGC_WANTTAB | DLGC_WANTARROWS;
        return 0;
    }
    if (id == WM_SETFOCUS || id == WM_KILLFOCUS) {
        if (focus_event_count < 64) {
            focus_events[focus_event_count].message = id;
            focus_events[focus_event_count].hwnd = hwnd;
            focus_events[focus_event_count].wparam = wparam;
            ++focus_event_count;
        }
        return 0;
    }
    if (id == 0x0081u) // WM_NCCREATE
        return 1;
    return 0;
}

static lresult __stdcall dialog_procedure(handle hwnd, u32 id, u64 wparam,
                                          lparam parameter)
{
    (void)hwnd;
    if (id == WM_INITDIALOG)
        return 1;
    if (id == WM_COMMAND) {
        if (command_count < 64) {
            command_wparam[command_count] = wparam;
            command_control[command_count] = (handle)parameter;
            command_state[command_count] = parameter
                ? (u64)send_message((handle)parameter, BM_GETCHECK, 0, 0)
                : 0;
            ++command_count;
        }
        return 1;
    }
    // Zero lets DefDlgProc answer DM_GETDEFID and DM_SETDEFID.
    return 0;
}

static void reset_records(void)
{
    command_count = 0;
    focus_event_count = 0;
}

static void set_shift(int down)
{
    unsigned char keys[256];
    for (int index = 0; index < 256; ++index)
        keys[index] = 0;
    if (down)
        keys[VK_SHIFT] = 0x80;
    CHECK(SetKeyboardState(keys) == 1, 3);
}

static void set_alt(int down)
{
    unsigned char keys[256];
    for (int index = 0; index < 256; ++index)
        keys[index] = 0;
    if (down)
        keys[VK_MENU] = 0x80;
    CHECK(SetKeyboardState(keys) == 1, 6);
}

static void post_key(u32 id, u64 wparam, int expected, u32 code)
{
    CHECK(wide_mode ? PostMessageW(dialog, id, wparam, 0)
                    : PostMessageA(dialog, id, wparam, 0),
          code);
    CHECK((wide_mode ? GetMessageW(&message, 0, 0, 0)
                     : GetMessageA(&message, 0, 0, 0)) == 1,
          code + 1);
    CHECK(message.hwnd == dialog && message.id == id, code + 2);
    CHECK((wide_mode ? IsDialogMessageW(dialog, &message)
                     : IsDialogMessageA(dialog, &message)) == expected,
          code + 3);
}

static void tab_key(int shift, int expected, u32 code)
{
    set_shift(shift);
    post_key(WM_KEYDOWN, VK_TAB, expected, code);
    set_shift(0);
}

static void key(int virtual_key, int expected, u32 code)
{
    post_key(WM_KEYDOWN, (u64)virtual_key, expected, code);
}

static void mnemonic(char character, int expected, u32 code)
{
    post_key(WM_SYSCHAR, (u64)(unsigned char)character, expected, code);
}

static void char_mnemonic(char character, int expected, u32 code)
{
    set_alt(1);
    post_key(WM_CHAR, (u64)(unsigned char)character, expected, code);
    set_alt(0);
}

static void next_control(u64 wparam, u64 parameter)
{
    (void)send_message(dialog, WM_NEXTDLGCTL, wparam, (lparam)parameter);
}

static void check_focus(handle expected, u32 code)
{
    CHECK(GetFocus() == expected, code);
}

static int child_index(handle target)
{
    handle child = GetWindow(dialog, GW_CHILD);
    int index = 0;
    while (child) {
        if (child == target)
            return index;
        child = GetWindow(child, GW_HWNDNEXT);
        ++index;
    }
    return -1;
}

static void expect_event(int index, u32 id, handle hwnd, handle wparam, u32 code)
{
    CHECK(index < focus_event_count, code);
    CHECK(focus_events[index].message == id, code + 1);
    CHECK(focus_events[index].hwnd == hwnd, code + 2);
    CHECK(focus_events[index].wparam == (u64)wparam, code + 3);
}

static u64 check_state(handle control)
{
    return (u64)send_message(control, BM_GETCHECK, 0, 0);
}

static void expect_command(int index, u64 id, handle control, u32 code)
{
    CHECK(index < command_count, code);
    // BN_CLICKED is zero, so the whole wParam is the control identifier.
    CHECK(command_wparam[index] == id, code + 1);
    CHECK(command_control[index] == control, code + 2);
}

static void run_phase(int wide)
{
    wide_mode = wide;
    reset_records();
    dialog = wide ? CreateDialogIndirectParamW(0, template, 0, dialog_procedure, 0)
                  : CreateDialogIndirectParamA(0, template, 0, dialog_procedure, 0);
    CHECK(dialog != 0, 100);
    control_edit = GetDlgItem(dialog, ID_EDIT);
    control_ok = GetDlgItem(dialog, IDOK);
    control_cancel = GetDlgItem(dialog, IDCANCEL);
    control_red = GetDlgItem(dialog, ID_RED);
    control_green = GetDlgItem(dialog, ID_GREEN);
    control_blue = GetDlgItem(dialog, ID_BLUE);
    control_check = GetDlgItem(dialog, ID_CHECK);
    control_apply = GetDlgItem(dialog, ID_APPLY);
    control_disabled = GetDlgItem(dialog, ID_DISABLED);
    control_hidden = GetDlgItem(dialog, ID_HIDDEN);
    control_tri = GetDlgItem(dialog, ID_TRISTATE);
    control_manual = GetDlgItem(dialog, ID_MANUAL);
    filter1 = GetDlgItem(dialog, ID_FILTER1);
    filter2 = GetDlgItem(dialog, ID_FILTER2);
    filter3 = GetDlgItem(dialog, ID_FILTER3);
    filter4 = GetDlgItem(dialog, ID_FILTER4);
    filter5 = GetDlgItem(dialog, ID_FILTER5);
    filter6 = GetDlgItem(dialog, ID_FILTER6);
    filter7 = GetDlgItem(dialog, ID_FILTER7);
    filter8 = GetDlgItem(dialog, ID_FILTER8);
    filter9 = GetDlgItem(dialog, ID_FILTER9);
    CHECK(control_edit != 0 && control_ok != 0 && control_cancel != 0 &&
              control_red != 0 && control_green != 0 && control_blue != 0 &&
              control_check != 0 && control_apply != 0 &&
              filter1 != 0 && filter2 != 0,
          101);
    CHECK(control_disabled != 0, 501);
    CHECK(control_hidden != 0, 502);
    CHECK(filter3 != 0, 503);
    CHECK(control_tri != 0, 504);
    CHECK(control_manual != 0, 505);
    CHECK(filter4 != 0 && filter5 != 0 && filter6 != 0 && filter7 != 0 &&
              filter8 != 0 && filter9 != 0,
          506);
    CHECK(((u64)send_message(filter4, WM_GETDLGCODE, 0, 0) & DLGC_HASSETSEL) != 0, 507);
    CHECK(((u64)send_message(filter5, WM_GETDLGCODE, 0, 0) & DLGC_HASSETSEL) == 0, 508);
    CHECK(child_index(filter6) >= 0 && child_index(filter7) > child_index(filter6), 509);
    CHECK(child_index(filter8) >= 0 && child_index(filter9) > child_index(filter8), 510);

    // Plain Tab with the focus outside starts at the first tab stop.
    SetFocus(0);
    set_shift(0);
    reset_records();
    tab_key(0, 1, 260);
    check_focus(control_edit, 261);
    CHECK(focus_event_count == 0, 262);

    // Shift+Tab with the focus outside the dialog wraps to the last tab stop.
    SetFocus(0);
    set_shift(0);
    reset_records();
    tab_key(1, 1, 110);
    check_focus(filter2, 111);
    expect_event(0, WM_SETFOCUS, filter2, 0, 112);
    CHECK(focus_event_count == 1, 113);

    // Plain Tab from the last stop wraps to the first stop.
    reset_records();
    tab_key(0, 1, 114);
    check_focus(control_edit, 115);
    expect_event(0, WM_KILLFOCUS, filter2, control_edit, 116);
    CHECK(focus_event_count == 1, 117);

    // Creation-order tab stops skip disabled and invisible controls.
    tab_key(0, 1, 120);
    check_focus(control_ok, 121);
    tab_key(0, 1, 122);
    check_focus(control_cancel, 123);
    tab_key(0, 1, 124);
    check_focus(control_red, 125);
    tab_key(0, 1, 126);
    check_focus(control_check, 127);
    tab_key(0, 1, 128);
    check_focus(control_apply, 129);
    reset_records();
    tab_key(0, 1, 130);
    check_focus(filter4, 131);
    expect_event(0, WM_SETFOCUS, filter4, control_apply, 132);

    // The first filter keeps Tab and the arrows through WM_GETDLGCODE.
    SetFocus(filter1);
    reset_records();
    tab_key(0, 0, 133);
    check_focus(filter1, 134);
    CHECK(focus_event_count == 0, 135);
    key(VK_RIGHT, 0, 136);
    check_focus(filter1, 137);
    CHECK(focus_event_count == 0, 138);

    // Shift+Tab from the second filter moves back and reports both sides.
    SetFocus(filter2);
    reset_records();
    tab_key(1, 1, 140);
    check_focus(filter1, 141);
    expect_event(0, WM_KILLFOCUS, filter2, filter1, 142);
    expect_event(1, WM_SETFOCUS, filter1, filter2, 145);
    CHECK(focus_event_count == 2, 148);

    // Shift+Tab is a Tab for WM_GETDLGCODE, so the first filter keeps it too.
    reset_records();
    tab_key(1, 0, 150);
    check_focus(filter1, 151);
    CHECK(focus_event_count == 0, 152);

    // A WANTALLKEYS filter keeps Enter, Escape and the mnemonic character.
    SetFocus(filter3);
    reset_records();
    key(VK_RETURN, 0, 274);
    check_focus(filter3, 275);
    CHECK(command_count == 0, 276);
    key(VK_ESCAPE, 0, 277);
    check_focus(filter3, 278);
    CHECK(command_count == 0, 279);
    mnemonic('a', 0, 280);
    check_focus(filter3, 281);
    CHECK(command_count == 0, 282);
    CHECK(focus_event_count == 0, 283);

    // Shift+Tab from the first stop wraps to the last stop.
    SetFocus(control_edit);
    reset_records();
    tab_key(1, 1, 154);
    check_focus(filter2, 155);
    expect_event(0, WM_SETFOCUS, filter2, control_edit, 156);

    // WM_NEXTDLGCTL with a TRUE lParam focuses the named direct child and
    // reports both sides of the focus change. That child is the new anchor.
    SetFocus(filter1);
    reset_records();
    next_control((u64)filter2, 1);
    check_focus(filter2, 340);
    expect_event(0, WM_KILLFOCUS, filter1, filter2, 341);
    expect_event(1, WM_SETFOCUS, filter2, filter1, 342);
    CHECK(focus_event_count == 2, 343);
    CHECK(command_count == 0, 344);

    // A following Tab starts at the control focused by WM_NEXTDLGCTL.
    reset_records();
    tab_key(0, 1, 345);
    check_focus(control_edit, 346);
    expect_event(0, WM_KILLFOCUS, filter2, control_edit, 347);
    CHECK(focus_event_count == 1, 348);

    // lParam FALSE: zero is next, non-zero is previous, both with wrap.
    reset_records();
    next_control(1, 0);
    check_focus(filter2, 349);
    expect_event(0, WM_SETFOCUS, filter2, control_edit, 350);
    reset_records();
    next_control(0, 0);
    check_focus(control_edit, 351);
    expect_event(0, WM_KILLFOCUS, filter2, control_edit, 352);
    reset_records();
    next_control(1, 0);
    check_focus(filter2, 353);
    expect_event(0, WM_SETFOCUS, filter2, control_edit, 354);

    // Invalid handles and handles outside the dialog change neither focus
    // nor the anchor.
    reset_records();
    next_control(0xdead, 1);
    check_focus(filter2, 355);
    next_control((u64)dialog, 1);
    check_focus(filter2, 356);
    CHECK(focus_event_count == 0, 357);
    CHECK(command_count == 0, 358);
    reset_records();
    tab_key(0, 1, 359);
    check_focus(control_edit, 360);
    expect_event(0, WM_KILLFOCUS, filter2, control_edit, 361);

    // WM_NEXTDLGCTL selects the text of an edit target.
    SetFocus(control_ok);
    reset_records();
    next_control((u64)control_edit, 1);
    check_focus(control_edit, 380);
    CHECK((u64)send_message(control_edit, EM_GETSEL, 0, 0) == 0x00070000u, 381);
    CHECK(focus_event_count == 0, 382);

    // A focused push button becomes the default; moving to a non-button
    // restores the default remembered from the template.
    SetFocus(control_edit);
    reset_records();
    next_control((u64)control_cancel, 1);
    check_focus(control_cancel, 383);
    CHECK((u64)send_message(dialog, DM_GETDEFID, 0, 0) == 0x534b0002u, 384);
    key(VK_RETURN, 1, 385);
    expect_command(0, IDCANCEL, control_cancel, 386);
    reset_records();
    next_control((u64)filter2, 1);
    check_focus(filter2, 387);
    CHECK((u64)send_message(dialog, DM_GETDEFID, 0, 0) == 0x534b0001u, 388);
    expect_event(0, WM_SETFOCUS, filter2, control_cancel, 389);
    CHECK(focus_event_count == 1, 390);

    // Option buttons: the arrows move and select within their WS_GROUP.
    SetFocus(control_red);
    reset_records();
    key(VK_RIGHT, 1, 160);
    check_focus(control_green, 161);
    expect_command(0, ID_GREEN, control_green, 162);
    CHECK(command_count == 1, 165);
    CHECK(check_state(control_green) == 1, 166);
    CHECK(check_state(control_red) == 0, 167);

    reset_records();
    key(VK_RIGHT, 1, 168);
    check_focus(control_blue, 169);
    expect_command(0, ID_BLUE, control_blue, 170);
    CHECK(check_state(control_blue) == 1, 173);
    CHECK(check_state(control_green) == 0, 174);

    // The next control after Blue carries WS_GROUP, so the search wraps.
    reset_records();
    key(VK_RIGHT, 1, 175);
    check_focus(control_red, 176);
    expect_command(0, ID_RED, control_red, 177);
    CHECK(check_state(control_red) == 1, 180);

    reset_records();
    key(VK_LEFT, 1, 181);
    check_focus(control_blue, 182);
    expect_command(0, ID_BLUE, control_blue, 183);

    // UP and DOWN follow the same previous/next rule.
    reset_records();
    key(VK_UP, 1, 400);
    check_focus(control_green, 401);
    expect_command(0, ID_GREEN, control_green, 402);
    reset_records();
    key(VK_DOWN, 1, 405);
    check_focus(control_blue, 406);
    expect_command(0, ID_BLUE, control_blue, 407);

    // A non-option control moves inside its group without a command.
    SetFocus(control_check);
    reset_records();
    key(VK_DOWN, 1, 410);
    check_focus(control_apply, 411);
    CHECK(command_count == 0, 412);
    key(VK_UP, 1, 413);
    check_focus(control_check, 414);
    CHECK(command_count == 0, 415);

    // The system moved WS_TABSTOP to the last control reached in the group.
    SetFocus(control_cancel);
    tab_key(0, 1, 186);
    check_focus(control_blue, 187);
    tab_key(0, 1, 188);
    check_focus(control_check, 189);

    // Space clicks the focused button, checkbox or option button.
    SetFocus(control_red);
    reset_records();
    key(VK_SPACE, 1, 190);
    check_focus(control_red, 191);
    expect_command(0, ID_RED, control_red, 192);
    CHECK(check_state(control_red) == 1, 195);

    SetFocus(control_check);
    reset_records();
    key(VK_SPACE, 1, 196);
    expect_command(0, ID_CHECK, control_check, 197);
    CHECK(check_state(control_check) == 1, 200);
    reset_records();
    key(VK_SPACE, 1, 201);
    expect_command(0, ID_CHECK, control_check, 202);
    CHECK(check_state(control_check) == 0, 205);

    // An edit control keeps characters, so Space is not a dialog click.
    SetFocus(control_edit);
    reset_records();
    key(VK_SPACE, 0, 206);
    check_focus(control_edit, 207);
    CHECK(command_count == 0, 208);

    // A mnemonic focuses and clicks a non-default button.
    SetFocus(control_edit);
    reset_records();
    mnemonic('a', 1, 210);
    check_focus(control_apply, 211);
    expect_command(0, ID_APPLY, control_apply, 212);
    CHECK(command_count == 1, 215);

    // A static mnemonic focuses the first tab stop after the label.
    SetFocus(control_ok);
    reset_records();
    mnemonic('n', 1, 216);
    check_focus(control_edit, 217);
    CHECK(command_count == 0, 218);

    // The default button's mnemonic focuses it and commands it directly.
    SetFocus(control_edit);
    reset_records();
    mnemonic('o', 1, 268);
    check_focus(control_ok, 269);
    expect_command(0, IDOK, control_ok, 270);
    CHECK(command_count == 1, 273);

    // A plain WM_CHAR with Alt held down is a mnemonic too.
    SetFocus(control_ok);
    reset_records();
    char_mnemonic('a', 1, 430);
    check_focus(control_apply, 431);
    expect_command(0, ID_APPLY, control_apply, 432);
    CHECK(command_count == 1, 433);

    // An edit box keeps a plain character through DLGC_WANTCHARS.
    SetFocus(control_edit);
    reset_records();
    char_mnemonic('a', 0, 434);
    check_focus(control_edit, 435);
    CHECK(command_count == 0, 436);
    CHECK(focus_event_count == 0, 437);

    // Without Alt the same character is not a mnemonic.
    SetFocus(control_ok);
    reset_records();
    post_key(WM_CHAR, (u64)'a', 0, 438);
    check_focus(control_ok, 439);
    CHECK(command_count == 0, 440);

    // A control that owns its selection is refused as a mnemonic target.
    SetFocus(control_ok);
    reset_records();
    char_mnemonic('s', 0, 441);
    check_focus(control_ok, 442);
    CHECK(command_count == 0, 443);
    CHECK(focus_event_count == 0, 444);

    // A guest class that answers DLGC_HASSETSEL is refused by both mnemonic
    // forms, and the refusal leaves focus and the tab-order anchor alone.
    SetFocus(control_ok);
    reset_records();
    char_mnemonic('u', 0, 450);
    check_focus(control_ok, 451);
    CHECK(command_count == 0, 452);
    CHECK(focus_event_count == 0, 453);
    mnemonic('u', 0, 454);
    check_focus(control_ok, 455);
    CHECK(command_count == 0, 456);
    CHECK(focus_event_count == 0, 457);
    reset_records();
    tab_key(0, 1, 476);
    check_focus(control_cancel, 477);
    CHECK(focus_event_count == 0, 478);

    // The same guest class without the flag is selectable.
    SetFocus(control_ok);
    reset_records();
    char_mnemonic('p', 1, 458);
    check_focus(filter5, 459);
    CHECK(command_count == 0, 460);
    reset_records();
    mnemonic('p', 1, 461);
    check_focus(filter5, 462);
    CHECK(command_count == 0, 463);

    // A duplicate mnemonic picks the first control in tab order, not the
    // earlier child: filter6 is a non-tabstop with the lower child index.
    SetFocus(control_ok);
    reset_records();
    char_mnemonic('z', 1, 464);
    check_focus(filter7, 465);
    CHECK(command_count == 0, 466);
    SetFocus(control_ok);
    reset_records();
    mnemonic('z', 1, 467);
    check_focus(filter7, 468);
    CHECK(command_count == 0, 469);

    // The reverse control case: the tabstop also has the lower child index.
    SetFocus(control_ok);
    reset_records();
    char_mnemonic('v', 1, 470);
    check_focus(filter8, 471);
    CHECK(command_count == 0, 472);
    SetFocus(control_ok);
    reset_records();
    mnemonic('v', 1, 473);
    check_focus(filter8, 474);
    CHECK(command_count == 0, 475);

    // A direct BM_CLICK follows the same automatic button rules and notifies.
    SetFocus(control_edit);
    reset_records();
    send_message(control_ok, BM_CLICK, 0, 0);
    expect_command(0, IDOK, control_ok, 285);
    CHECK(command_count == 1, 288);
    CHECK(command_state[0] == 0, 322);
    check_focus(control_edit, 323);

    reset_records();
    CHECK(check_state(control_check) == 0, 290);
    send_message(control_check, BM_CLICK, 0, 0);
    expect_command(0, ID_CHECK, control_check, 291);
    CHECK(command_count == 1, 294);
    CHECK(check_state(control_check) == 1, 295);
    CHECK(command_state[0] == 1, 324);
    reset_records();
    send_message(control_check, BM_CLICK, 0, 0);
    CHECK(command_count == 1, 296);
    CHECK(check_state(control_check) == 0, 297);
    CHECK(command_state[0] == 0, 325);

    reset_records();
    send_message(control_red, BM_CLICK, 0, 0);
    expect_command(0, ID_RED, control_red, 298);
    CHECK(check_state(control_red) == 1, 301);
    CHECK(check_state(control_green) == 0, 302);
    CHECK(check_state(control_blue) == 0, 303);
    CHECK(command_state[0] == 1, 326);

    // The automatic three-state cycle and a manual check box.
    reset_records();
    CHECK(check_state(control_tri) == 0, 327);
    send_message(control_tri, BM_CLICK, 0, 0);
    expect_command(0, ID_TRISTATE, control_tri, 328);
    CHECK(check_state(control_tri) == 1, 329);
    CHECK(command_state[0] == 1, 330);
    reset_records();
    send_message(control_tri, BM_CLICK, 0, 0);
    CHECK(check_state(control_tri) == 2, 331);
    CHECK(command_state[0] == 2, 332);
    reset_records();
    send_message(control_tri, BM_CLICK, 0, 0);
    CHECK(check_state(control_tri) == 0, 333);
    CHECK(command_state[0] == 0, 334);

    reset_records();
    CHECK(check_state(control_manual) == 0, 335);
    send_message(control_manual, BM_CLICK, 0, 0);
    expect_command(0, ID_MANUAL, control_manual, 336);
    CHECK(check_state(control_manual) == 0, 337);
    CHECK(command_state[0] == 0, 338);

    // Disabled and invisible buttons do not answer a click.
    reset_records();
    send_message(control_disabled, BM_CLICK, 0, 0);
    send_message(control_hidden, BM_CLICK, 0, 0);
    CHECK(command_count == 0, 304);

    // Disabled and invisible labels do not match.
    SetFocus(control_ok);
    reset_records();
    mnemonic('d', 0, 220);
    check_focus(control_ok, 221);
    CHECK(command_count == 0, 222);
    mnemonic('h', 0, 223);
    check_focus(control_ok, 224);
    CHECK(command_count == 0, 225);
    reset_records();
    tab_key(0, 1, 226);
    check_focus(control_cancel, 227);

    // The template default push button is DM_GETDEFID, and DM_SETDEFID
    // changes the identifier ENTER commands.
    CHECK((u64)SendMessageA(dialog, DM_GETDEFID, 0, 0) == 0x534b0001u, 230);
    CHECK((u64)SendMessageA(dialog, DM_SETDEFID, IDCANCEL, 0) == 1, 231);
    CHECK((u64)SendMessageA(dialog, DM_GETDEFID, 0, 0) == 0x534b0002u, 232);
    SetFocus(control_edit);
    reset_records();
    key(VK_RETURN, 1, 233);
    expect_command(0, IDCANCEL, control_cancel, 234);
    CHECK(command_count == 1, 237);

    CHECK((u64)SendMessageA(dialog, DM_SETDEFID, 999, 0) == 1, 238);
    reset_records();
    key(VK_RETURN, 1, 239);
    expect_command(0, 999, 0, 240);
    CHECK(command_count == 1, 243);

    CHECK((u64)SendMessageA(dialog, DM_SETDEFID, 0, 0) == 1, 244);
    CHECK((u64)SendMessageA(dialog, DM_GETDEFID, 0, 0) == 0, 245);
    reset_records();
    key(VK_RETURN, 1, 246);
    expect_command(0, IDOK, control_ok, 247);

    // Escape always commands IDCANCEL with no control handle.
    reset_records();
    key(VK_ESCAPE, 1, 250);
    expect_command(0, IDCANCEL, 0, 251);
    CHECK(command_count == 1, 254);

    CHECK(EndDialog(dialog, 0) == 1, 255);
    CHECK(!IsWindow(dialog), 256);
    CHECK(GetDlgItem(dialog, IDOK) == 0, 257);
    CHECK(!PeekMessageA(&message, 0, 0, 0, PM_REMOVE), 258);
    SetFocus(0);
    reset_records();
}

void entry(void)
{
    struct window_class window_class = {0};
    window_class.size = sizeof(window_class);
    window_class.proc = filter_procedure;
    window_class.class_name = "XFilter";
    CHECK(RegisterClassExA(&window_class) != 0, 2);

    build_template();
    run_phase(0);
    run_phase(1);

    CHECK(UnregisterClassA("XFilter", 0) == 1, 4);
    ExitProcess(0);
}
