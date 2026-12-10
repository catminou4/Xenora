// SPDX-License-Identifier: GPL-3.0-or-later
// Pin two suspended threads to logical processors 2 and 3, then verify the
// processor identity observed by each thread after the parallel scheduler
// resumes it. Exit codes deliberately distinguish API, affinity and
// observed-processor failures.

typedef unsigned long long UINT64;
typedef unsigned int UINT32;
typedef unsigned short UINT16;
typedef unsigned char UINT8;
typedef int BOOL;
typedef void *HANDLE;
typedef unsigned long DWORD;
typedef unsigned long long ULONG_PTR;

#define CREATE_SUSPENDED 4u
#define INFINITE 0xffffffffu
#define WAIT_OBJECT_0 0u

typedef struct _PROCESSOR_NUMBER {
    UINT16 Group;
    UINT8 Number;
    UINT8 Reserved;
} PROCESSOR_NUMBER;

__declspec(dllimport) HANDLE __stdcall CreateThread(void *, UINT64, UINT32 (__stdcall *)(void *), void *, UINT32, UINT32 *);
__declspec(dllimport) UINT32 __stdcall ResumeThread(HANDLE);
__declspec(dllimport) ULONG_PTR __stdcall SetThreadAffinityMask(HANDLE, ULONG_PTR);
__declspec(dllimport) UINT32 __stdcall GetCurrentProcessorNumber(void);
__declspec(dllimport) void __stdcall GetCurrentProcessorNumberEx(PROCESSOR_NUMBER *);
__declspec(dllimport) BOOL __stdcall GetThreadGroupAffinity(HANDLE, void *);
__declspec(dllimport) UINT32 __stdcall WaitForSingleObject(HANDLE, UINT32);
__declspec(dllimport) BOOL __stdcall GetExitCodeThread(HANDLE, UINT32 *);
__declspec(dllimport) BOOL __stdcall CloseHandle(HANDLE);
__declspec(dllimport) void __stdcall ExitProcess(UINT32);

typedef struct _WORKER {
    UINT32 expected;
    UINT32 tag;
} WORKER;

static WORKER first = {2, 0};
static WORKER second = {3, 1};

static UINT32 __stdcall worker(void *opaque) {
    WORKER *work = (WORKER *)opaque;
    PROCESSOR_NUMBER number = {0xffff, 0xff, 0xff};
    UINT32 current = GetCurrentProcessorNumber();
    GetCurrentProcessorNumberEx(&number);
    if (current != work->expected) {
        return 0x40u + work->tag * 4u;
    }
    if (number.Group != 0 || number.Number != work->expected || number.Reserved != 0) {
        return 0x41u + work->tag * 4u;
    }
    return 0;
}

void __stdcall entry(void) {
    HANDLE threads[2];
    UINT32 ids[2];
    WORKER *inputs[2] = {&first, &second};
    ULONG_PTR masks[2] = {4, 8};

    for (UINT32 index = 0; index < 2; index++) {
        threads[index] = CreateThread(0, 0, worker, inputs[index], CREATE_SUSPENDED, &ids[index]);
        if (!threads[index]) {
            ExitProcess(0x10u + index);
        }
        if (SetThreadAffinityMask(threads[index], masks[index]) == 0) {
            ExitProcess(0x20u + index);
        }
        if (ResumeThread(threads[index]) != 1) {
            ExitProcess(0x30u + index);
        }
    }
    for (UINT32 index = 0; index < 2; index++) {
        if (WaitForSingleObject(threads[index], INFINITE) != WAIT_OBJECT_0) {
            ExitProcess(0x50u + index);
        }
        UINT32 code = 0xffffffffu;
        if (!GetExitCodeThread(threads[index], &code)) {
            ExitProcess(0x60u + index);
        }
        if (code != 0) {
            ExitProcess(code);
        }
        CloseHandle(threads[index]);
    }
    ExitProcess(0);
}
