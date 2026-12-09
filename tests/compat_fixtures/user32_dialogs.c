// SPDX-License-Identifier: GPL-3.0-or-later

// Original Win64 program using the public winuser.h template and message
// layouts. It builds a classic DLGTEMPLATE at run time, shows it with both
// modal entry points, and checks the synchronous and posted message paths.

typedef unsigned int u32;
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

struct rect {
    int left;
    int top;
    int right;
    int bottom;
};

_Static_assert(sizeof(struct message) == 48, "Win64 MSG size");
_Static_assert(sizeof(struct rect) == 16, "Win32 RECT size");

#define IMPORT __declspec(dllimport)
IMPORT lresult __stdcall DialogBoxIndirectParamA(handle, const void *, handle,
                                                 dialog_proc_fn, lparam);
IMPORT lresult __stdcall DialogBoxIndirectParamW(handle, const void *, handle,
                                                 dialog_proc_fn, lparam);
IMPORT handle __stdcall CreateDialogIndirectParamA(handle, const void *, handle,
                                                   dialog_proc_fn, lparam);
IMPORT lresult __stdcall DispatchMessageA(const struct message *);
IMPORT lresult __stdcall SendMessageA(handle, u32, u64, lparam);
IMPORT lresult __stdcall SendMessageW(handle, u32, u64, lparam);
IMPORT int __stdcall PostMessageA(handle, u32, u64, lparam);
IMPORT int __stdcall PostMessageW(handle, u32, u64, lparam);
IMPORT int __stdcall PostThreadMessageA(u32, u32, u64, lparam);
IMPORT int __stdcall GetMessageA(struct message *, handle, u32, u32);
IMPORT int __stdcall PeekMessageA(struct message *, handle, u32, u32, u32);
IMPORT void __stdcall PostQuitMessage(int);
IMPORT int __stdcall EndDialog(handle, lresult);
IMPORT handle __stdcall GetDlgItem(handle, int);
IMPORT int __stdcall GetWindowRect(handle, struct rect *);
IMPORT int __stdcall GetWindowTextA(handle, char *, int);
IMPORT int __stdcall IsWindow(handle);
IMPORT u32 __stdcall GetCurrentThreadId(void);
IMPORT __declspec(noreturn) void __stdcall ExitProcess(u32);

#define CHECK(condition, code) do { if (!(condition)) ExitProcess(code); } while (0)

#define WM_SETFONT 0x0030u
#define WM_COMMAND 0x0111u
#define WM_QUIT 0x0012u
#define PM_REMOVE 0x0001u

#define DS_MODALFRAME 0x0080u
#define DS_SETFONT 0x0040u
#define WS_POPUP 0x80000000u
#define WS_CAPTION 0x00c00000u
#define WS_CHILD 0x40000000u
#define WS_VISIBLE 0x10000000u
#define BS_DEFPUSHBUTTON 0x00000001u

#define CONTROL_ID 1001
#define SENT_COMMAND 100
#define POSTED_COMMAND 200
#define MODELESS_COMMAND 300

static unsigned char template[512];
static u32 template_length;
static int phase;
static int modeless;
static int sent_seen;
static int font_seen;
static int modeless_seen;
static handle last_dialog;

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

static void build_template(void)
{
    // DLGTEMPLATE: style, extended style, one item, 100x50 dialog units.
    put32(WS_POPUP | WS_CAPTION | DS_MODALFRAME | DS_SETFONT);
    put32(0);
    put16(1);
    put16(0);
    put16(0);
    put16(100);
    put16(50);
    put16(0); // no menu
    put16(0); // dialog class
    put_text("Fixture");
    // DS_SETFONT block: 9 point, regular weight, not italic, charset 1.
    put16(9);
    put16(400);
    template[template_length++] = 0;
    template[template_length++] = 1;
    put_text("MS Shell Dlg");
    align_dword();
    // DLGITEMTEMPLATE: one default push button at 10,10,60,14.
    put32(WS_CHILD | WS_VISIBLE | BS_DEFPUSHBUTTON);
    put32(0);
    put16(10);
    put16(10);
    put16(60);
    put16(14);
    put16(CONTROL_ID);
    put16(0xffff);
    put16(0x0080); // ordinal of the built-in Button class
    put_text("OK");
    put16(0); // no creation data
    align_dword();
}

static lresult __stdcall dialog_procedure(handle hwnd, u32 message, u64 wparam,
                                          lparam parameter)
{
    (void)parameter;
    switch (message) {
    case 0x0110: { // WM_INITDIALOG
        last_dialog = hwnd;
        if (modeless)
            return 0;
        handle child = GetDlgItem(hwnd, CONTROL_ID);
        CHECK(child != 0, 10);
        struct rect bounds;
        CHECK(GetWindowRect(child, &bounds), 11);
        // 10,10,60,14 dialog units at 6x12 pixels per 4x8 units.
        CHECK(bounds.left == 15 && bounds.top == 15 && bounds.right == 105 &&
                  bounds.bottom == 36,
              12);
        char text[8];
        CHECK(GetWindowTextA(child, text, 8) == 2, 13);
        CHECK(text[0] == 'O' && text[1] == 'K' && text[2] == 0, 14);
        CHECK(SendMessageA(child, 0x000c, 0, (lparam) "Hi") == 1, 15); // WM_SETTEXT
        CHECK(GetWindowTextA(child, text, 8) == 2 && text[0] == 'H' && text[1] == 'i',
              16);
        CHECK(SendMessageA(child, WM_SETFONT, 0, 0) == 1, 17);
        CHECK(SendMessageA(child, 0x000e, 0, 0) == 2, 18); // WM_GETTEXTLENGTH

        lresult sent = phase == 1 ? SendMessageA(hwnd, WM_COMMAND, SENT_COMMAND, 0)
                                  : SendMessageW(hwnd, WM_COMMAND, SENT_COMMAND, 0);
        CHECK(sent == 1, 19);
        int posted = phase == 1 ? PostMessageA(hwnd, WM_SETFONT, 0, 0)
                                : PostMessageW(hwnd, WM_SETFONT, 0, 0);
        CHECK(posted, 20);
        posted = phase == 1 ? PostMessageA(hwnd, WM_COMMAND, POSTED_COMMAND, 0)
                            : PostMessageW(hwnd, WM_COMMAND, POSTED_COMMAND, 0);
        CHECK(posted, 21);
        return 0;
    }
    case WM_SETFONT:
        font_seen = 1;
        return 1;
    case WM_COMMAND:
        if (modeless && wparam == MODELESS_COMMAND) {
            modeless_seen = 1;
            CHECK(EndDialog(hwnd, 0), 24);
            return 1;
        }
        if (wparam == SENT_COMMAND) {
            sent_seen = 1;
            return 1;
        }
        if (wparam == POSTED_COMMAND) {
            CHECK(sent_seen && font_seen, 22);
            CHECK(EndDialog(hwnd, phase == 1 ? 42 : 43), 23);
            return 1;
        }
        break;
    }
    return 0;
}

static void check_teardown(void)
{
    CHECK(!IsWindow(last_dialog), 30);
    CHECK(GetDlgItem(last_dialog, CONTROL_ID) == 0, 31);
    struct message message;
    CHECK(!PeekMessageA(&message, 0, 0, 0, PM_REMOVE), 32);
}

void entry(void)
{
    build_template();
    struct message message;

    phase = 1;
    sent_seen = 0;
    font_seen = 0;
    CHECK(DialogBoxIndirectParamA(0, template, 0, dialog_procedure, 0) == 42, 40);
    check_teardown();

    phase = 2;
    sent_seen = 0;
    font_seen = 0;
    CHECK(DialogBoxIndirectParamW(0, template, 0, dialog_procedure, 0) == 43, 41);
    check_teardown();

    modeless = 1;
    handle dialog = CreateDialogIndirectParamA(0, template, 0, dialog_procedure, 0);
    CHECK(dialog != 0, 50);
    CHECK(PostMessageA(dialog, WM_COMMAND, MODELESS_COMMAND, 0), 51);
    CHECK(GetMessageA(&message, 0, 0, 0) == 1, 52);
    CHECK(message.hwnd == dialog && message.id == WM_COMMAND &&
              message.wparam == MODELESS_COMMAND,
          53);
    CHECK(DispatchMessageA(&message) == 1, 54);
    CHECK(modeless_seen == 1, 55);
    CHECK(!IsWindow(dialog), 56);
    CHECK(GetDlgItem(dialog, CONTROL_ID) == 0, 57);
    CHECK(!PeekMessageA(&message, 0, 0, 0, PM_REMOVE), 58);
    modeless = 0;

    CHECK(PostThreadMessageA(GetCurrentThreadId(), 0x0407, 0x1234, 0x5678), 42);
    CHECK(GetMessageA(&message, 0, 0, 0) == 1, 43);
    CHECK(message.hwnd == 0 && message.id == 0x0407 && message.wparam == 0x1234 &&
              (u64)message.lparam == 0x5678,
          44);

    PostQuitMessage(9);
    CHECK(GetMessageA(&message, 0, 0, 0) == 0, 45);
    CHECK(message.id == WM_QUIT && message.wparam == 9, 46);
    CHECK(!PeekMessageA(&message, 0, 0, 0, PM_REMOVE), 47);

    ExitProcess(0);
}
