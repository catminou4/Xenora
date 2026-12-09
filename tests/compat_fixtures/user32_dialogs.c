// SPDX-License-Identifier: GPL-3.0-or-later

// Original Win64 program using the public winuser.h template and message
// layouts. It builds a classic DLGTEMPLATE at run time, shows it with both
// modal entry points and a modeless entry point, and checks the synchronous
// and posted message paths. A guest-class child checks the CREATESTRUCT and
// creation data handed to WM_NCCREATE and WM_CREATE.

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

struct create_struct {
    void *params;
    handle instance, menu, parent;
    int height, width, y, x;
    u32 style;
    const char *title, *class_name;
    u32 exstyle;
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

struct rect {
    int left;
    int top;
    int right;
    int bottom;
};

struct creation_data {
    u32 magic;
    u16 first;
    u16 second;
    u32 tail;
};

_Static_assert(sizeof(struct window_class) == 80, "Win64 WNDCLASSEXA size");
_Static_assert(sizeof(struct create_struct) == 80, "Win64 CREATESTRUCTA size");
_Static_assert(sizeof(struct message) == 48, "Win64 MSG size");
_Static_assert(sizeof(struct rect) == 16, "Win32 RECT size");
_Static_assert(sizeof(struct creation_data) == 12, "creation data size");

#define IMPORT __declspec(dllimport)
IMPORT atom __stdcall RegisterClassExA(const struct window_class *);
IMPORT int __stdcall UnregisterClassA(const char *, handle);
IMPORT lresult __stdcall DialogBoxIndirectParamA(handle, const void *, handle,
                                                 dialog_proc_fn, lparam);
IMPORT lresult __stdcall DialogBoxIndirectParamW(handle, const void *, handle,
                                                 dialog_proc_fn, lparam);
IMPORT handle __stdcall CreateDialogIndirectParamA(handle, const void *, handle,
                                                   dialog_proc_fn, lparam);
IMPORT handle __stdcall CreateDialogIndirectParamW(handle, const void *, handle,
                                                   dialog_proc_fn, lparam);
IMPORT lresult __stdcall DispatchMessageA(const struct message *);
IMPORT lresult __stdcall SendMessageA(handle, u32, u64, lparam);
IMPORT lresult __stdcall SendMessageW(handle, u32, u64, lparam);
IMPORT int __stdcall PostMessageA(handle, u32, u64, lparam);
IMPORT int __stdcall PostMessageW(handle, u32, u64, lparam);
IMPORT int __stdcall PostThreadMessageA(u32, u32, u64, lparam);
IMPORT int __stdcall PostThreadMessageW(u32, u32, u64, lparam);
IMPORT int __stdcall GetMessageA(struct message *, handle, u32, u32);
IMPORT int __stdcall GetMessageW(struct message *, handle, u32, u32);
IMPORT int __stdcall PeekMessageA(struct message *, handle, u32, u32, u32);
IMPORT int __stdcall PeekMessageW(struct message *, handle, u32, u32, u32);
IMPORT void __stdcall PostQuitMessage(int);
IMPORT int __stdcall EndDialog(handle, lresult);
IMPORT handle __stdcall GetDlgItem(handle, int);
IMPORT int __stdcall GetWindowRect(handle, struct rect *);
IMPORT int __stdcall GetWindowTextA(handle, char *, int);
IMPORT int __stdcall IsWindow(handle);
IMPORT u32 __stdcall GetCurrentThreadId(void);
IMPORT __declspec(noreturn) void __stdcall ExitProcess(u32);

#define CHECK(condition, code) do { if (!(condition)) ExitProcess(code); } while (0)

#define WM_CREATE 0x0001u
#define WM_SETFONT 0x0030u
#define WM_NCCREATE 0x0081u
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
#define CHILD_ID 1002
#define SENT_COMMAND 100
#define POSTED_COMMAND 200
#define MODELESS_COMMAND 300
#define CHILD_MESSAGE 0x8001u
#define CREATION_MAGIC 0x58444c47u
#define CREATION_FIRST 0x1234u
#define CREATION_SECOND 0xabcdu
#define CREATION_TAIL 0x55aa55aau

static const char child_class_name[] = "XenoraDialogChild";
static unsigned char template[512];
static u32 template_length;
static int phase;
static int modeless;
static int simple;
static int reject_child;
static int sent_seen;
static int font_seen;
static int modeless_seen;
static int child_nc_seen;
static int child_create_seen;
static int child_message_seen;
static int child_message_count;
static handle child_parent;
static u64 child_instance;
static u32 child_style;
static u32 child_magic;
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

static void reset_phase(void)
{
    modeless = 0;
    simple = 0;
    reject_child = 0;
    sent_seen = 0;
    font_seen = 0;
    modeless_seen = 0;
    child_nc_seen = 0;
    child_create_seen = 0;
    child_message_seen = 0;
    child_message_count = 0;
    child_parent = 0;
    child_instance = ~0ull;
    child_style = 0;
    child_magic = 0;
    last_dialog = 0;
}

static void put_dialog_header(u32 item_count)
{
    put32(WS_POPUP | WS_CAPTION | DS_MODALFRAME | DS_SETFONT);
    put32(0);
    put16(item_count);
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
}

static void put_button(void)
{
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

static void put_guest_child(void)
{
    put32(WS_CHILD | WS_VISIBLE);
    put32(0);
    put16(10);
    put16(30);
    put16(80);
    put16(14);
    put16(CHILD_ID);
    put_text(child_class_name);
    put_text("Child");
    put16(12); // extraCount bytes of creation data
    put32(CREATION_MAGIC);
    put16(CREATION_FIRST);
    put16(CREATION_SECOND);
    put32(CREATION_TAIL);
    align_dword();
}

static void build_template(void)
{
    template_length = 0;
    put_dialog_header(2);
    put_button();
    put_guest_child();
}

static void build_button_only_template(void)
{
    template_length = 0;
    put_dialog_header(1);
    put_button();
}

static void build_invalid_template(void)
{
    build_template();
    // Add a third item whose class ordinal 0x0086 is not a system class.
    template[8] = 3;
    template[9] = 0;
    align_dword();
    put32(WS_CHILD | WS_VISIBLE);
    put32(0);
    put16(10);
    put16(50);
    put16(50);
    put16(14);
    put16(1003);
    put16(0xffff);
    put16(0x0086);
    put_text("Bad");
    put16(0);
    align_dword();
}

static lresult __stdcall child_procedure(handle window, u32 message, u64 wparam,
                                         lparam lparam)
{
    (void)window;
    if (message == WM_NCCREATE || message == WM_CREATE) {
        const struct create_struct *create = (const struct create_struct *)lparam;
        CHECK(create != 0 && wparam == 0, 70);
        CHECK(create->parent != 0, 71);
        CHECK(create->instance == 0, 72);
        CHECK(create->style == (WS_CHILD | WS_VISIBLE), 73);
        CHECK(create->exstyle == 0, 74);
        CHECK(create->x == 15 && create->y == 45 && create->width == 120 &&
                  create->height == 21,
              75);
        const struct creation_data *data =
            (const struct creation_data *)create->params;
        CHECK(data != 0, 76);
        CHECK(data->magic == CREATION_MAGIC && data->first == CREATION_FIRST &&
                  data->second == CREATION_SECOND && data->tail == CREATION_TAIL,
              77);
        if (phase == 1) {
            CHECK(create->title != 0 && create->title[0] == 'C' &&
                      create->title[1] == 'h',
                  78);
            CHECK(create->class_name != 0 && create->class_name[0] == 'X' &&
                      create->class_name[1] == 'e',
                  79);
        } else {
            const unsigned short *title = (const unsigned short *)create->title;
            const unsigned short *name =
                (const unsigned short *)create->class_name;
            CHECK(title != 0 && title[0] == 'C' && title[1] == 'h', 80);
            CHECK(name != 0 && name[0] == 'X' && name[1] == 'e', 81);
        }
        child_parent = create->parent;
        child_instance = (u64)create->instance;
        child_style = create->style;
        child_magic = data->magic;
        if (message == WM_NCCREATE) {
            child_nc_seen = phase;
            if (reject_child)
                return 0;
        } else {
            child_create_seen = phase;
            CHECK(child_nc_seen == phase, 82);
        }
        return 1;
    }
    if (message == CHILD_MESSAGE) {
        CHECK(wparam == 0x11223344u && (u64)lparam == 0x55667788u, 83);
        ++child_message_count;
        child_message_seen = phase;
        return 0x778899aau;
    }
    return 0;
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
        if (simple) {
            CHECK(EndDialog(hwnd, 44), 97);
            return 0;
        }
        CHECK(child_nc_seen == phase && child_create_seen == phase, 25);
        CHECK(child_parent == hwnd, 26);
        CHECK(child_instance == 0 && child_style == (WS_CHILD | WS_VISIBLE) &&
                  child_magic == CREATION_MAGIC,
              27);
        handle guest = GetDlgItem(hwnd, CHILD_ID);
        CHECK(guest != 0, 28);
        CHECK(SendMessageA(guest, CHILD_MESSAGE, 0x11223344u,
                           (lparam)0x55667788u) == 0x778899aau,
              29);
        CHECK(child_message_seen == phase, 35);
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
            modeless_seen = phase;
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
    CHECK(!IsWindow((handle)((u64)last_dialog + 1)) &&
              !IsWindow((handle)((u64)last_dialog + 2)),
          33);
    CHECK(GetDlgItem(last_dialog, CONTROL_ID) == 0, 31);
    CHECK(GetDlgItem(last_dialog, CHILD_ID) == 0, 32);
    struct message message;
    CHECK(!PeekMessageA(&message, 0, 0, 0, PM_REMOVE), 34);
}

void entry(void)
{
    struct window_class window_class = {0};
    window_class.size = sizeof(window_class);
    window_class.proc = child_procedure;
    window_class.class_name = child_class_name;
    CHECK(RegisterClassExA(&window_class) != 0, 2);

    build_template();
    struct message message;

    phase = 1;
    reset_phase();
    CHECK(DialogBoxIndirectParamA(0, template, 0, dialog_procedure, 0) == 42, 40);
    check_teardown();

    phase = 2;
    reset_phase();
    CHECK(DialogBoxIndirectParamW(0, template, 0, dialog_procedure, 0) == 43, 41);
    check_teardown();

    phase = 1;
    reset_phase();
    modeless = 1;
    handle dialog = CreateDialogIndirectParamA(0, template, 0, dialog_procedure, 0);
    CHECK(dialog != 0, 50);
    CHECK(child_nc_seen == 1 && child_create_seen == 1, 59);
    CHECK(child_parent == dialog && child_instance == 0 &&
              child_style == (WS_CHILD | WS_VISIBLE) &&
              child_magic == CREATION_MAGIC,
          60);
    handle guest = GetDlgItem(dialog, CHILD_ID);
    CHECK(guest != 0, 62);
    CHECK(SendMessageA(guest, CHILD_MESSAGE, 0x11223344u,
                       (lparam)0x55667788u) == 0x778899aau,
          105);
    CHECK(child_message_count == 1 && child_message_seen == 1, 106);
    CHECK(PostMessageA(guest, CHILD_MESSAGE, 0x11223344u, (lparam)0x55667788u), 63);
    CHECK(PeekMessageA(&message, guest, CHILD_MESSAGE, CHILD_MESSAGE, 0) == 1, 107);
    CHECK(message.hwnd == guest && message.id == CHILD_MESSAGE &&
              message.wparam == 0x11223344u &&
              (u64)message.lparam == 0x55667788u,
          108);
    CHECK(GetMessageA(&message, 0, 0, 0) == 1, 64);
    CHECK(message.hwnd == guest && message.id == CHILD_MESSAGE, 65);
    CHECK(DispatchMessageA(&message) == 0x778899aau, 66);
    CHECK(child_message_seen == 1, 67);
    CHECK(child_message_count == 2, 109);
    CHECK(PostMessageA(dialog, WM_COMMAND, MODELESS_COMMAND, 0), 51);
    CHECK(GetMessageA(&message, 0, 0, 0) == 1, 52);
    CHECK(message.hwnd == dialog && message.id == WM_COMMAND &&
              message.wparam == MODELESS_COMMAND,
          53);
    CHECK(DispatchMessageA(&message) == 1, 54);
    CHECK(modeless_seen == 1, 55);
    CHECK(!IsWindow(dialog), 56);
    CHECK(GetDlgItem(dialog, CONTROL_ID) == 0, 57);
    CHECK(!IsWindow((handle)((u64)dialog + 1)) &&
              !IsWindow((handle)((u64)dialog + 2)),
          58);
    CHECK(!PeekMessageA(&message, 0, 0, 0, PM_REMOVE), 61);
    modeless = 0;
    reset_phase();

    // The W modeless path must deliver the same creation data, with UTF-16
    // class and title strings, and must reach the child through both the
    // synchronous and the posted dispatcher.
    phase = 2;
    reset_phase();
    modeless = 1;
    handle wide_dialog =
        CreateDialogIndirectParamW(0, template, 0, dialog_procedure, 0);
    CHECK(wide_dialog != 0, 110);
    CHECK(child_nc_seen == 2 && child_create_seen == 2, 111);
    CHECK(child_parent == wide_dialog && child_instance == 0 &&
              child_style == (WS_CHILD | WS_VISIBLE) &&
              child_magic == CREATION_MAGIC,
          112);
    handle wide_guest = GetDlgItem(wide_dialog, CHILD_ID);
    CHECK(wide_guest != 0, 113);
    CHECK(SendMessageW(wide_guest, CHILD_MESSAGE, 0x11223344u,
                       (lparam)0x55667788u) == 0x778899aau,
          114);
    CHECK(child_message_count == 1 && child_message_seen == 2, 115);
    CHECK(PostMessageW(wide_guest, CHILD_MESSAGE, 0x11223344u,
                       (lparam)0x55667788u),
          116);
    CHECK(PeekMessageW(&message, wide_guest, CHILD_MESSAGE, CHILD_MESSAGE, 0) == 1,
          117);
    CHECK(message.hwnd == wide_guest && message.id == CHILD_MESSAGE &&
              message.wparam == 0x11223344u &&
              (u64)message.lparam == 0x55667788u,
          118);
    CHECK(GetMessageW(&message, 0, 0, 0) == 1, 119);
    CHECK(message.hwnd == wide_guest && message.id == CHILD_MESSAGE, 120);
    CHECK(DispatchMessageA(&message) == 0x778899aau, 121);
    CHECK(child_message_seen == 2 && child_message_count == 2, 122);
    CHECK(PostMessageW(wide_dialog, WM_COMMAND, MODELESS_COMMAND, 0), 123);
    CHECK(GetMessageW(&message, 0, 0, 0) == 1, 124);
    CHECK(message.hwnd == wide_dialog && message.id == WM_COMMAND &&
              message.wparam == MODELESS_COMMAND,
          125);
    CHECK(DispatchMessageA(&message) == 1, 126);
    CHECK(modeless_seen == 2, 127);
    CHECK(!IsWindow(wide_dialog), 128);
    CHECK(GetDlgItem(wide_dialog, CONTROL_ID) == 0, 129);
    CHECK(!IsWindow((handle)((u64)wide_dialog + 1)) &&
              !IsWindow((handle)((u64)wide_dialog + 2)),
          130);
    CHECK(!PeekMessageW(&message, 0, 0, 0, PM_REMOVE), 131);
    modeless = 0;
    reset_phase();

    // The rollback checks create an ANSI child, so leave the W phase.
    phase = 1;
    build_invalid_template();
    CHECK(CreateDialogIndirectParamA(0, template, 0, dialog_procedure, 0) == 0, 83);
    CHECK(DialogBoxIndirectParamA(0, template, 0, dialog_procedure, 0) == (lresult)-1,
          84);
    CHECK(!PeekMessageA(&message, 0, 0, 0, PM_REMOVE), 85);
    for (u64 candidate = (u64)dialog; candidate <= (u64)dialog + 8; ++candidate)
        CHECK(!IsWindow((handle)candidate), 86);
    // A child that refuses WM_NCCREATE also rolls back the whole subtree.
    reject_child = 1;
    build_template();
    CHECK(CreateDialogIndirectParamA(0, template, 0, dialog_procedure, 0) == 0, 101);
    CHECK(DialogBoxIndirectParamA(0, template, 0, dialog_procedure, 0) == (lresult)-1,
          102);
    CHECK(!PeekMessageA(&message, 0, 0, 0, PM_REMOVE), 103);
    for (u64 candidate = (u64)dialog; candidate <= (u64)dialog + 20; ++candidate)
        CHECK(!IsWindow((handle)candidate), 104);
    reject_child = 0;

    CHECK(UnregisterClassA(child_class_name, 0) == 1, 87);
    reset_phase();

    // A template with no guest-class child skips the creation callbacks and
    // still reaches WM_INITDIALOG.
    simple = 1;
    build_button_only_template();
    CHECK(DialogBoxIndirectParamA(0, template, 0, dialog_procedure, 0) == 44, 98);
    simple = 0;
    CHECK(!IsWindow(last_dialog), 99);
    CHECK(!PeekMessageA(&message, 0, 0, 0, PM_REMOVE), 100);

    CHECK(PostThreadMessageW(GetCurrentThreadId(), 0x0408, 0x1111, 0x2222), 88);
    CHECK(PeekMessageW(&message, 0, 0x0408, 0x0408, 0) == 1, 89);
    CHECK(message.hwnd == 0 && message.id == 0x0408 && message.wparam == 0x1111 &&
              (u64)message.lparam == 0x2222,
          90);
    CHECK(PeekMessageW(&message, 0, 0, 0, PM_REMOVE) == 1, 91);
    CHECK(PostThreadMessageW(GetCurrentThreadId(), 0x0409, 0x3333, 0x4444), 92);
    CHECK(GetMessageW(&message, 0, 0, 0) == 1, 93);
    CHECK(message.id == 0x0409 && message.wparam == 0x3333 &&
              (u64)message.lparam == 0x4444,
          94);
    CHECK(!PeekMessageW(&message, 0, 0, 0, PM_REMOVE), 95);

    CHECK(PostThreadMessageA(GetCurrentThreadId(), 0x0407, 0x1234, 0x5678), 96);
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
