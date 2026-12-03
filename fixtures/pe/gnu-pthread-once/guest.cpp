// SPDX-License-Identifier: GPL-3.0-or-later

// Hosted MinGW-w64 witness for winpthreads one-time initialization. A worker
// initializer waits for an explicit release. A second thread enters the same
// operation and may return only after the initializer publishes 42. Repeat
// calls reuse the completed control without running the callback again.

#include <atomic>
#include <cstdio>
#include <mutex>
#include <pthread.h>
#include <windows.h>

#if DIRECT_PTHREAD
static pthread_once_t once_control = PTHREAD_ONCE_INIT;
static int call_once(void (*routine)()) { return pthread_once(&once_control, routine); }
#else
static std::once_flag once_control;
static int call_once(void (*routine)()) {
    std::call_once(once_control, routine);
    return 0;
}
#endif

static HANDLE release_event;
static std::atomic<unsigned> released{0};
static std::atomic<unsigned> published{0};
static std::atomic<unsigned> runs{0};
static std::atomic<unsigned> worker_entered{0};
static std::atomic<unsigned> contender_before_release{0};
static std::atomic<unsigned> contender_zero_observations{0};

static void initialize() {
    runs.store(runs.load() + 1);
    worker_entered.store(1);
    if (WaitForSingleObject(release_event, INFINITE) != WAIT_OBJECT_0)
        ExitProcess(20);
    published.store(42);
}

static DWORD WINAPI initializer_thread(void*) {
    if (call_once(&initialize) != 0)
        return 21;
    return 0;
}

static DWORD WINAPI releaser_thread(void*) {
    Sleep(30);
    released.store(1);
    return SetEvent(release_event) ? 0u : 22u;
}

int main() {
    release_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    if (release_event == nullptr)
        return 30;
    HANDLE initializer = CreateThread(nullptr, 0, initializer_thread, nullptr, 0, nullptr);
    HANDLE releaser = CreateThread(nullptr, 0, releaser_thread, nullptr, 0, nullptr);
    if (initializer == nullptr || releaser == nullptr)
        return 31;

    while (worker_entered.load() == 0)
        Sleep(1);
    if (call_once(&initialize) != 0)
        return 51;
    if (released.load() == 0)
        contender_before_release.store(1);
    if (published.load() == 0)
        contender_zero_observations.store(1);

    if (call_once(&initialize) != 0)
        return 52;
    DWORD initializer_status = 99;
    DWORD releaser_status = 99;
    if (WaitForSingleObject(initializer, 100) != WAIT_OBJECT_0 ||
        WaitForSingleObject(releaser, 100) != WAIT_OBJECT_0 ||
        !GetExitCodeThread(initializer, &initializer_status) ||
        !GetExitCodeThread(releaser, &releaser_status) ||
        initializer_status != 0 || releaser_status != 0)
        return 53;
    CloseHandle(initializer);
    CloseHandle(releaser);
    CloseHandle(release_event);

    std::printf("before-release=%u, runs=%u, contender=%u, published=%u\n",
                contender_before_release.load(), runs.load(),
                contender_zero_observations.load(), published.load());
    if (contender_before_release.load() != 0 || contender_zero_observations.load() != 0 ||
        runs.load() != 1 || published.load() != 42)
        return 51;
    return 0;
}
