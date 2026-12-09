// SPDX-License-Identifier: GPL-3.0-or-later

// Original Win64 program that builds a two-button dialog template and checks
// the documented IsDialogMessageA/W keyboard subset: Tab moves focus to the
// next WS_TABSTOP control, Enter commands the default push button, and Escape
// commands IDCANCEL. Both buttons are built-in controls, so no guest class is
// registered.

typedef unsigned int u32;
typedef unsigned short u16;
typedef unsigned long long u64;
typedef long long lparam;
typedef long long lresult;
typedef void *handle;
typedef lresult(__stdcall *dialog_proc_fn)(handle, u32, u64, lparam);

struct message {
    handle hwnd;
    u32 id;
    u64 wparam;
    lparam lparam;
    u32 time;
    struct { int x, y; } point;
    u32 private_value;
};

_Static_assert(sizeof(struct message) == 48, "Win64 MSG size");

#define IMPORT __declspec(dllimport)
IMPORT handle __stdcall CreateDialogIndirectParamA(handle, const void *, handle,
                                                   dialog_proc_fn, lparam);
IMPORT handle __stdcall CreateDialogIndirectParamW(handle, const void *, handle,
                                                   dialog_proc_fn, lparam);
IMPORT int __stdcall IsDialogMessageA(handle, const struct message *);
IMPORT int __stdcall IsDialogMessageW(handle, const struct message *);
IMPORT lresult __stdcall EndDialog(handle, lresult);
IMPORT handle __stdcall GetDlgItem(handle, int);
IMPORT handle __stdcall SetFocus(handle);
IMPORT handle __stdcall GetFocus(void);
IMPORT int __stdcall PostMessageA(handle, u32, u64, lparam);
IMPORT int __stdcall PostMessageW(handle, u32, u64, lparam);
IMPORT int __stdcall GetMessageA(struct message *, handle, u32, u32);
IMPORT int __stdcall GetMessageW(struct message *, handle, u32, u32);
IMPORT int __stdcall PeekMessageA(struct message *, handle, u32, u32, u32);
IMPORT int __stdcall IsWindow(handle);
IMPORT __declspec(noreturn) void __stdcall ExitProcess(u32);

#define CHECK(condition, code) do { if (!(condition)) ExitProcess(code); } while (0)

#define WM_INITDIALOG 0x0110u
#define WM_KEYDOWN 0x0100u
#define WM_KEYUP 0x0101u
#define WM_COMMAND 0x0111u
#define VK_TAB 0x09u
#define VK_RETURN 0x0du
#define VK_ESCAPE 0x1bu
#define PM_REMOVE 0x0001u

#define DS_MODALFRAME 0x0080u
#define WS_POPUP 0x80000000u
#define WS_CAPTION 0x00c00000u
#define WS_CHILD 0x40000000u
#define WS_VISIBLE 0x10000000u
#define WS_TABSTOP 0x00010000u
#define BS_DEFPUSHBUTTON 0x00000001u

#define IDOK 1
#define IDCANCEL 2

static unsigned char template[256];
static u32 template_length;
static int ok_seen;
static int cancel_seen;
static u64 last_command;
static handle last_control;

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

static void put_button(u32 id, u32 style, const char *text)
{
    put32(style);
    put32(0);
    put16(10);
    put16(10 + (id == IDCANCEL ? 20 : 0));
    put16(50);
    put16(14);
    put16(id);
    put16(0xffff);
    put16(0x0080); // predefined Button class
    put_text(text);
    put16(0); // no creation data
    align_dword();
}

static void build_template(void)
{
    template_length = 0;
    put32(WS_POPUP | WS_CAPTION | DS_MODALFRAME);
    put32(0);
    put16(2);
    put16(0);
    put16(0);
    put16(100);
    put16(60);
    put16(0); // no menu
    put16(0); // dialog class
    put_text("Keyboard");
    put_button(IDOK, WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON, "OK");
    put_button(IDCANCEL, WS_CHILD | WS_VISIBLE | WS_TABSTOP, "Cancel");
}

static void reset_records(void)
{
    ok_seen = 0;
    cancel_seen = 0;
    last_command = 0;
    last_control = 0;
}

static lresult __stdcall dialog_procedure(handle hwnd, u32 message, u64 wparam,
                                          lparam parameter)
{
    (void)parameter;
    if (message == WM_INITDIALOG)
        return 1;
    if (message == WM_COMMAND) {
        last_command = wparam;
        last_control = (handle)parameter;
        if ((wparam & 0xffffu) == IDOK)
            ok_seen = 1;
        if ((wparam & 0xffffu) == IDCANCEL)
            cancel_seen = 1;
        return 1;
    }
    (void)hwnd;
    return 0;
}

static void check_phase(int wide)
{
    reset_records();
    handle dialog = wide
                        ? CreateDialogIndirectParamW(0, template, 0, dialog_procedure, 0)
                        : CreateDialogIndirectParamA(0, template, 0, dialog_procedure, 0);
    CHECK(dialog != 0, 2);
    handle ok = GetDlgItem(dialog, IDOK);
    handle cancel = GetDlgItem(dialog, IDCANCEL);
    CHECK(ok != 0 && cancel != 0, 3);
    SetFocus(ok);
    CHECK(GetFocus() == ok, 4);

    struct message message;
    CHECK(wide ? PostMessageW(dialog, WM_KEYDOWN, VK_TAB, 0)
               : PostMessageA(dialog, WM_KEYDOWN, VK_TAB, 0),
          6);
    CHECK((wide ? GetMessageW(&message, 0, 0, 0) : GetMessageA(&message, 0, 0, 0)) == 1, 7);
    CHECK(message.hwnd == dialog && message.id == WM_KEYDOWN, 8);
    CHECK((wide ? IsDialogMessageW(dialog, &message) : IsDialogMessageA(dialog, &message)) == 1,
          9);
    CHECK(GetFocus() == cancel, 10);

    CHECK(wide ? PostMessageW(dialog, WM_KEYDOWN, VK_RETURN, 0)
               : PostMessageA(dialog, WM_KEYDOWN, VK_RETURN, 0),
          11);
    CHECK((wide ? GetMessageW(&message, 0, 0, 0) : GetMessageA(&message, 0, 0, 0)) == 1, 12);
    CHECK((wide ? IsDialogMessageW(dialog, &message) : IsDialogMessageA(dialog, &message)) == 1,
          13);
    CHECK(ok_seen == 1 && last_command == IDOK, 14);
    CHECK(last_control == ok, 15);

    CHECK(wide ? PostMessageW(dialog, WM_KEYDOWN, VK_ESCAPE, 0)
               : PostMessageA(dialog, WM_KEYDOWN, VK_ESCAPE, 0),
          16);
    CHECK((wide ? GetMessageW(&message, 0, 0, 0) : GetMessageA(&message, 0, 0, 0)) == 1, 17);
    CHECK((wide ? IsDialogMessageW(dialog, &message) : IsDialogMessageA(dialog, &message)) == 1,
          18);
    CHECK(cancel_seen == 1 && last_command == IDCANCEL, 19);
    CHECK(last_control == 0, 20);

    CHECK(wide ? PostMessageW(dialog, WM_KEYUP, VK_TAB, 0)
               : PostMessageA(dialog, WM_KEYUP, VK_TAB, 0),
          21);
    CHECK((wide ? GetMessageW(&message, 0, 0, 0) : GetMessageA(&message, 0, 0, 0)) == 1, 22);
    CHECK((wide ? IsDialogMessageW(dialog, &message) : IsDialogMessageA(dialog, &message)) == 0,
          23);
    CHECK(!PeekMessageA(&message, 0, 0, 0, PM_REMOVE), 24);
    CHECK(EndDialog(dialog, 0) == 1, 25);
    CHECK(!IsWindow(dialog), 26);
    CHECK(GetDlgItem(dialog, IDOK) == 0, 27);
    SetFocus(0);
}

void entry(void)
{
    build_template();
    check_phase(0);
    check_phase(1);
    ExitProcess(0);
}
