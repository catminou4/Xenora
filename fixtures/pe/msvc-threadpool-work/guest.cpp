// SPDX-License-Identifier: GPL-3.0-or-later

// Original compiled witness for the Microsoft STL threadpool work exports:
// the same object accepts Win32 and STL submissions, callbacks receive the
// documented instance/context/work arguments, a callback may resubmit its
// object, cancellation discards only queued work, bulk overflow leaves the
// queue unchanged and close releases both import surfaces.

using u32 = unsigned int;
using u64 = unsigned long long;
using size_t = decltype(sizeof(0));
using uintptr_t = unsigned long long;

extern "C" {
__declspec(dllimport) __declspec(noreturn) void ExitProcess(u32);
__declspec(dllimport) void* CreateThreadpoolWork(void(__stdcall*)(void*, void*, void*), void*, void*);
__declspec(dllimport) void SubmitThreadpoolWork(void*);
__declspec(dllimport) void WaitForThreadpoolWorkCallbacks(void*, int);
__declspec(dllimport) void CloseThreadpoolWork(void*);

__declspec(dllimport) void* __std_create_threadpool_work(void(__stdcall*)(void*, void*, void*), void*, void*) noexcept;
__declspec(dllimport) void __std_submit_threadpool_work(void*) noexcept;
__declspec(dllimport) void __std_bulk_submit_threadpool_work(void*, size_t) noexcept;
__declspec(dllimport) void __std_wait_for_threadpool_work_callbacks(void*, int) noexcept;
__declspec(dllimport) void __std_close_threadpool_work(void*) noexcept;
}

static void* stl_work;
static void* win_work;
static volatile u32 stl_calls;
static volatile u32 win_calls;
static volatile u32 bad_stl_args;
static volatile u32 bad_win_args;
static volatile u32 resubmit_armed;

static void* const STL_CONTEXT = (void*)(uintptr_t)0x51ca000;
static void* const WIN_CONTEXT = (void*)(uintptr_t)0x51cb000;

static void __stdcall stl_callback(void* instance, void* context, void* work) {
    (void)instance;
    stl_calls = stl_calls + 1;
    if (context != STL_CONTEXT || work != stl_work) bad_stl_args = bad_stl_args + 1;
    if (resubmit_armed != 0) {
        resubmit_armed = 0;
        __std_submit_threadpool_work(stl_work);
    }
}

static void __stdcall win_callback(void* instance, void* context, void* work) {
    (void)instance;
    win_calls = win_calls + 1;
    if (context != WIN_CONTEXT || work != win_work) bad_win_args = bad_win_args + 1;
}

extern "C" void entry() {
    stl_work = __std_create_threadpool_work(&stl_callback, STL_CONTEXT, nullptr);
    win_work = CreateThreadpoolWork(&win_callback, WIN_CONTEXT, nullptr);
    if (stl_work == nullptr || win_work == nullptr || stl_work == win_work) ExitProcess(2);

    // One Win32 submission and two STL bulk submissions target the object
    // created through the STL export. The first callback resubmits it once,
    // so draining without cancellation invokes four callbacks in total.
    resubmit_armed = 1;
    SubmitThreadpoolWork(stl_work);
    __std_bulk_submit_threadpool_work(stl_work, 2);
    __std_wait_for_threadpool_work_callbacks(stl_work, 0);
    if (stl_calls != 4 || bad_stl_args != 0 || resubmit_armed != 0) ExitProcess(3);

    // Overflow of a bulk count is checked before any queue mutation. The two
    // valid submissions remain exactly two callbacks; no partial huge bulk
    // allocation or unbounded drain may occur.
    const u32 before_overflow = stl_calls;
    __std_bulk_submit_threadpool_work(stl_work, 2);
    __std_bulk_submit_threadpool_work(stl_work, (size_t)~0ull);
    __std_wait_for_threadpool_work_callbacks(stl_work, 0);
    if (stl_calls != before_overflow + 2 || bad_stl_args != 0) ExitProcess(4);

    // Cancellation discards queued work for this object. Because no callback
    // is running in this synthetic scheduler, both submissions disappear.
    SubmitThreadpoolWork(stl_work);
    __std_submit_threadpool_work(stl_work);
    WaitForThreadpoolWorkCallbacks(stl_work, 1);
    if (stl_calls != before_overflow + 2) ExitProcess(5);

    // The inverse direction shares the same object state too: an object made
    // by Win32 accepts an STL submission and is drained by the STL wait.
    __std_submit_threadpool_work(win_work);
    __std_wait_for_threadpool_work_callbacks(win_work, 0);
    if (win_calls != 1 || bad_win_args != 0) ExitProcess(6);

    CloseThreadpoolWork(stl_work);
    __std_close_threadpool_work(win_work);
    ExitProcess(0);
}
