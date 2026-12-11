# USER32 windows, messages and timers

Headless PE applications can create process-local windows, post messages to
another live thread in the same guest process, and run a blocking message
loop driven by the deterministic guest clock. The model provides headless
[software painting and update regions](gdi32.md). Native window surfaces,
activation, hardware input, z-order and menus are unsupported.
The model is synthetic but follows the public Win64 signatures, structure
layouts and error codes. It has not been compared with Windows or Xbox
execution.

## Posted thread messages

A thread establishes its queue with `PeekMessageA` or `PeekMessageW`,
including an empty peek. After that call, `PostThreadMessageA` and
`PostThreadMessageW` can enqueue a message for its guest thread ID without
waiting for delivery. Posting fails when there is no queue for the ID or when
the receiver has terminated. Each queue holds up to 10,000 posted messages.

The 48-byte Win64 `MSG` contains a window handle or zero for a thread
message, the message ID, the full pointer-sized `wParam` and `lParam`, and
the guest clock's milliseconds at posting. The cursor coordinates and
private field are zero. A null selector admits both kinds of messages.
`HWND(-1)` selects only thread messages. An exact HWND selects messages
for that window on the calling thread. Two zero filter bounds accept any
message, and `WM_QUIT` bypasses the numeric bounds. A peek takes
the oldest matching record, while `PM_REMOVE` consumes it after a successful
copy. `PM_NOREMOVE` leaves it available. Empty peeks leave the output buffer
intact, and an invalid destination leaves a queued message intact. Either
removal mode can also use `PM_NOYIELD`. `PM_QS_POSTMESSAGE` selects posted
messages and can be combined with the other documented category masks.
Selections that exclude posted messages return an empty result because
the synthetic queue only has posted messages, quit flags and timers. The
first valid peek still establishes the thread's queue.

## Unicode and ANSI windows

`RegisterClassExA` accepts a Win64 `WNDCLASSEXA`; `RegisterClassExW` accepts
`WNDCLASSEXW`, whose 80-byte layout differs only in the encoding of its
string pointers. In both forms the class needs a non-null executable guest
window procedure, an instance and a bounded NUL-terminated class name. The
wide form validates every UTF-16 string strictly and refuses unpaired
surrogates instead of inventing a replacement character. Class names compare
case-insensitively for ASCII and exactly for every other code unit. An
existing name and instance pair fails with `ERROR_CLASS_ALREADY_EXISTS`.

Optional display resources, class styles and class extra storage are
unsupported. `cbWndExtra` is accepted from zero through 256 bytes and is
zeroed for every window. Each guest can hold up to 64 classes and 128 live
windows. `UnregisterClassA` and `UnregisterClassW` require all windows of
the class to have been retired; a live window reports
`ERROR_CLASS_HAS_WINDOWS`, and an unknown class reports
`ERROR_CLASS_DOES_NOT_EXIST`.

`CreateWindowExA` and `CreateWindowExW` create a hidden top-level window with
an overlapped style, no extended style, no parent and no menu. A registered
name, a UTF-16 name or a class atom identifies the class; an atom is the
pointer-sized integer value of the atom, never a pointer. The window name may
be null in the wide form and is otherwise validated as UTF-16. A defaulted
x coordinate selects the screen origin, and a defaulted width selects a
1280x720 window; other negative sizes fail with `ERROR_INVALID_PARAMETER`.

The window procedure receives `WM_NCCREATE` and `WM_CREATE` with a valid
Win64 `CREATESTRUCTA` or `CREATESTRUCTW` in `lParam`. The same 80-byte layout
carries the caller's `lpCreateParams`, instance, parent, menu, creation
coordinates, style, title and class pointers, so a conventional C++ wrapper
can publish `this` with `SetWindowLongPtrW(hwnd, GWLP_USERDATA,
cs->lpCreateParams)` during creation. Rejecting `WM_NCCREATE` or `WM_CREATE`
retires the provisional handle.

`ShowWindow` supports hide, show normal, show, show without activation and
show with the existing placement without activation. It returns the
previous visibility. Visibility changes invoke `WM_SHOWWINDOW` before
the new state is visible, with the documented exception for show normal.
`PostMessageA` and `PostMessageW` queue `WM_CLOSE` and application-defined
messages for a synthetic window. `DispatchMessageA` and `DispatchMessageW`
synchronously invoke its owning thread's current guest procedure and
preserve the full x64 `LRESULT`.

`SendMessageA` and `SendMessageW` invoke a window procedure on the calling
thread and return its `LRESULT` directly. A blocking cross-thread call has no
honest cooperative implementation here, so it fails with
`ERROR_NOT_SUPPORTED` and returns zero instead of corrupting the caller's
stack. Returning a `LRESULT` through a cooperative block is still
unsupported.

`DestroyWindow` delivers `WM_DESTROY` and `WM_NCDESTROY`, destroys the
window's timers and removes its queued messages. The default procedure
accepts `WM_NCCREATE` and destroys the window on `WM_CLOSE`. Destruction
retires the handle. Windows left by an exited owner are retired when the next
window is created or checked for visibility, or when a class is unregistered.

## Window private data

`SetWindowLongPtrA/W` and `GetWindowLongPtrA/W` read `GWLP_USERDATA`,
`GWLP_WNDPROC`, `GWL_STYLE`, `GWL_EXSTYLE` and `GWLP_HINSTANCE`; setting
supports all but `GWLP_HINSTANCE`, which stays owned by the class. The
32-bit forms support the two styles and the class extra buffer but refuse
to truncate pointer-valued indices. A non-negative index addresses the class's
`cbWndExtra` bytes: the pointer-sized form requires an eight-byte-aligned
offset with eight bytes available, and the 32-bit form requires four. An
unaligned or out-of-range offset fails with `ERROR_INVALID_PARAMETER`.

Changing `GWLP_WNDPROC` requires a non-null executable guest address,
otherwise `ERROR_INVALID_PARAMETER`. The returned value is the previous
value, including the previous style or procedure; failure returns zero and
sets `LastError`. As Microsoft documents, a successful `SetWindowLongPtr`
does not clear an earlier last error.

## Geometry, metrics and monitor

A window stores its window rectangle in synthetic screen coordinates and
derives its client rectangle from the style at 96 DPI:

- a 4-pixel sizing frame per side for `WS_THICKFRAME`,
- a 1-pixel frame for `WS_BORDER`/`WS_DLGFRAME`,
- a 20-pixel caption for `WS_CAPTION`.

`GetWindowRect` and `GetClientRect` report those rectangles.
`AdjustWindowRect` and `AdjustWindowRectEx` apply the same transformation;
a non-null menu flag is refused because no menu is modeled, and no extended
style changes the synthetic frame. `MoveWindow` and `SetWindowPos` update
the stored rectangle and deliver `WM_MOVE` and `WM_SIZE` for the aspects
that actually changed, with the client size packed into `lParam`.
`SetWindowPos` supports `SWP_NOSIZE`, `SWP_NOMOVE`, `SWP_NOZORDER`,
`SWP_NOREDRAW`, `SWP_NOACTIVATE` and `SWP_NOSENDCHANGING`; show/hide flags
belong to `ShowWindow` and are refused. There is no z-order, so only
`HWND_TOP`/`HWND_BOTTOM` are accepted and have no effect.

The synthetic primary monitor is 1920x1080 at (0,0), its work area equals
the monitor, and `GetSystemMetrics` reports `SM_CXSCREEN`, `SM_CYSCREEN`,
`SM_CXVIRTUALSCREEN`, `SM_CYVIRTUALSCREEN`, the virtual origin, the caption
and the frame metrics. Other indices answer zero. `GetDpiForWindow` is
always 96. `MonitorFromWindow` answers the synthetic primary monitor for a
live window and honors `MONITOR_DEFAULTTONULL`; `GetMonitorInfoA/W` fills the
40-byte `MONITORINFO` with `MONITORINFOF_PRIMARY`.

## Message retrieval, quit and timers

`PostQuitMessage(nExitCode)` records a quit flag on the calling thread.
`GetMessageA` and `GetMessageW` return `0` with `msg.message == WM_QUIT`,
`msg.wParam == nExitCode` and a null window once no other matching record is
queued; they return `1` for an ordinary record, and `(BOOL)-1` with
`ERROR_NOACCESS` or `ERROR_INVALID_WINDOW_HANDLE` for an invalid argument.
Queued records are drained before the quit flag is reported. `PeekMessageA/W`
also reports the quit flag, and `PM_REMOVE` clears it.

`SetTimer` and `KillTimer` use the deterministic guest clock. A period below
the documented 10-millisecond minimum is raised to it. A window timer
requires the calling thread to own the window; a thread timer with a null
window receives a fresh identifier. `GetMessageA/W` and `PeekMessageA/W`
synthesize one `WM_TIMER` record per due timer, so a timer never runs on a
host thread and messages coalesce. `lParam` carries the `TIMERPROC`.
`DispatchMessageA/W` invokes that procedure with the window, `WM_TIMER`,
the timer id and the record's tick count, after validating that the address
is executable. Destroying a window destroys its timers.

With no message ready, `GetMessageA/W` parks the calling thread in the
cooperative scheduler. The wait carries the next timer expiry so an idle
machine advances the guest clock instead of deadlocking. Without an attached
scheduler there is no way to block honestly, and the call fails with
`ERROR_NOT_SUPPORTED` rather than spinning.

## Witness

The original PE fixture
`fixtures/pe/user32-unicode-state/user32-unicode-state.exe` is built from
`entry.c` by its `build.sh` with the native ARM64 Clang/LLD toolchain. It
checks the C++ `this`-during-create pattern, class atoms, `cbWndExtra`,
subclassing and its refusal of a data pointer, geometry and monitor queries,
same-thread and cross-thread `SendMessageW`, a blocking `GetMessageW` loop
with a window timer and a `TIMERPROC` timer, `PostQuitMessage`, and the
documented negative cases. `crates/loader/tests/user32_unicode_and_state.rs`
runs it through both the ARM64 DBT and the x86-64 interpreter. This is local
Apple Silicon verification of synthetic behavior; Windows comparison and
independent acceptance remain pending.

The original ANSI fixture
`fixtures/pe/user32-window-loop/user32-window-loop.exe` keeps covering the
RTCore API-set bindings and the ANSI lifecycle.

See Microsoft's
[WNDCLASSEXW](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-wndclassexw),
[CREATESTRUCTW](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-createstructw),
[CreateWindowExW](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-createwindowexw),
[GetMessageW](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getmessagew),
[SendMessageW](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendmessagew),
[SetTimer](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-settimer),
[SetWindowLongPtrW](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwindowlongptrw),
[GetClientRect](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getclientrect),
[GetSystemMetrics](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getsystemmetrics),
[MonitorFromWindow](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-monitorfromwindow),
[PostThreadMessage](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-postthreadmessagew),
[PeekMessage](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-peekmessagew)
and [MSG](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-msg)
contracts. The RTCore API-set bindings are listed in Microsoft's
[SDK API metadata](https://github.com/MicrosoftDocs/sdk-api/tree/656e9656bfaef34dd29cd7ee9e1146aec17e924c/sdk-api-src/content/winuser).
