// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding PE32+ witness. Layouts follow Microsoft Learn's
// STARTUPINFOW, PROCESS_INFORMATION and JOBOBJECT_* declarations.
typedef unsigned int u32;
typedef unsigned short u16;
typedef unsigned long long u64;
typedef void *handle;
#define IMPORT __declspec(dllimport)
#define CHECK(c) do { if (!(c)) ExitProcess(__LINE__); } while (0)
#define INVALID ((handle)-1)
#define INFINITE 0xffffffffu
#define BOTH 0x100002u
#define FILE_MAP_WRITE 2u
#define BROKEN_PIPE 109u
#define PIPE_ACCESS_DUPLEX 3u
#define PIPE_TYPE_MESSAGE 4u
#define PIPE_READMODE_MESSAGE 2u
#define ACTIVE_LIMIT 8u
#define KILL_ON_CLOSE 0x2000u
#define PROCESS_MEMORY 0x100u
#define JOB_MEMORY 0x200u
#define MIB (1024ull*1024ull)

typedef struct {
    u32 cb;
    void *reserved, *desktop, *title;
    u32 x,y,xsize,ysize,xcount,ycount,fill,flags;
    u16 show, reserved_count;
    void *reserved_ptr;
    handle input, output, error;
} Startup;
typedef struct { handle process, thread; u32 pid, tid; } Process;
typedef struct { u32 size; void *descriptor; int inherit; } SecurityAttributes;
typedef struct { u64 times[4]; u32 faults, total, active, terminated; } Accounting;
typedef struct {
    u64 process_time, job_time;
    u32 flags;
    u64 minimum, maximum;
    u32 active;
    u64 affinity;
    u32 priority, scheduling;
} BasicLimit;
typedef struct {
    BasicLimit basic;
    u64 io[6], process_memory, job_memory, peak_process, peak_job;
} Extended;
_Static_assert(sizeof(Startup)==104 && sizeof(Process)==24, "Win64 process ABI");
_Static_assert(sizeof(SecurityAttributes)==24, "Win64 security attributes ABI");
_Static_assert(sizeof(Accounting)==48 && sizeof(BasicLimit)==64 && sizeof(Extended)==144, "Win64 job ABI");
IMPORT __declspec(noreturn) void ExitProcess(u32);
IMPORT u32 GetLastError(void);
IMPORT const u16 *GetCommandLineW(void);
IMPORT u32 GetCurrentProcessId(void);
IMPORT handle GetCurrentProcess(void);
IMPORT void *VirtualAlloc(void *,u64,u32,u32);
IMPORT int VirtualFree(void *,u64,u32);
IMPORT handle GetStdHandle(u32);
IMPORT int CloseHandle(handle);
IMPORT int CreateProcessW(const u16 *,u16 *,void *,void *,int,u32,void *,const u16 *,Startup *,Process *);
IMPORT int GetExitCodeProcess(handle,u32 *);
IMPORT int TerminateProcess(handle,u32);
IMPORT handle CreateFileMappingW(handle,void *,u32,u32,u32,const u16 *);
IMPORT handle OpenFileMappingW(u32,int,const u16 *);
IMPORT void *MapViewOfFile(handle,u32,u32,u32,u64);
IMPORT int UnmapViewOfFile(void *);
IMPORT handle CreateEventW(void *,int,int,const u16 *);
IMPORT handle OpenEventW(u32,int,const u16 *);
IMPORT int SetEvent(handle);
IMPORT handle CreateMutexW(void *,int,const u16 *);
IMPORT handle OpenMutexW(u32,int,const u16 *);
IMPORT int ReleaseMutex(handle);
IMPORT handle CreateSemaphoreW(void *,int,int,const u16 *);
IMPORT handle OpenSemaphoreW(u32,int,const u16 *);
IMPORT int ReleaseSemaphore(handle,int,int *);
IMPORT u32 WaitForSingleObject(handle,u32);
IMPORT int CreatePipe(handle *,handle *,void *,u32);
IMPORT handle CreateNamedPipeW(const u16 *,u32,u32,u32,u32,u32,u32,void *);
IMPORT int ConnectNamedPipe(handle,void *);
IMPORT int DisconnectNamedPipe(handle);
IMPORT int WaitNamedPipeW(const u16 *,u32);
IMPORT int SetNamedPipeHandleState(handle,u32 *,u32 *,u32 *);
IMPORT int PeekNamedPipe(handle,void *,u32,u32 *,u32 *,u32 *);
IMPORT handle CreateFileW(const u16 *,u32,u32,void *,u32,u32,handle);
IMPORT int ReadFile(handle,void *,u32,u32 *,void *);
IMPORT int WriteFile(handle,const void *,u32,u32 *,void *);
IMPORT handle CreateJobObjectW(void *,const u16 *);
IMPORT handle OpenJobObjectW(u32,int,const u16 *);
IMPORT int AssignProcessToJobObject(handle,handle);
IMPORT int IsProcessInJob(handle,handle,int *);
IMPORT int SetInformationJobObject(handle,u32,void *,u32);
IMPORT int QueryInformationJobObject(handle,u32,void *,u32,u32 *);
IMPORT int TerminateJobObject(handle,u32);
IMPORT int _open_osfhandle(long long,int);
IMPORT int _write(int,const void *,u32);
IMPORT int _read(int,void *,u32);
IMPORT int _pipe(int *,u32,int);
IMPORT int _dup(int);
IMPORT int _dup2(int,int);
IMPORT long long _spawnve(int,const char *,const char *const *,const char *const *);
IMPORT long long _cwait(int *,long long,int);
IMPORT int _close(int);
IMPORT int *_errno(void);
IMPORT void *_fdopen(int,const char *);
IMPORT u64 fwrite(const void *,u64,u64,void *);
IMPORT int fclose(void *);
static const u16 mapping[] = L"Local\\XenoraShared";
static const u16 ready[] = L"Local\\XenoraReady";
static const u16 mutex_name[] = L"Local\\XenoraMutex";
static const u16 sem_name[] = L"Local\\XenoraSemaphore";
static const u16 pipe_name[] = L"\\\\.\\pipe\\XenoraCtrl";
static const u16 job_name[] = L"Local\\XenoraJob";
static const u16 missing[] = L"Local\\XenoraMissing";
static const u16 hold_name[] = L"Local\\XenoraHold";
static u16 child_command[] = L"multiprocess-ipc.exe c";
static u16 hold_command[] = L"multiprocess-ipc.exe h";
static u16 writer_command[] = L"multiprocess-ipc.exe w";
static unsigned char large[65536];
static SecurityAttributes inheritable={sizeof(SecurityAttributes),0,1};
void *memset(void *dest,int value,u64 count) {
    unsigned char *bytes=dest;
    while (count--) *bytes++=(unsigned char)value;
    return dest;
}
static void write_byte(handle h, char byte) {
    u32 count=0;
    CHECK(WriteFile(h,&byte,1,&count,0) && count==1);
}
static char read_byte(handle h) {
    char byte=0;
    u32 count=0;
    CHECK(ReadFile(h,&byte,1,&count,0) && count==1);
    return byte;
}
static Process spawn(u16 *command,handle input,handle output) {
    Startup startup={0};
    Process child={0};
    startup.cb=sizeof(startup);
    if (input) {
        startup.flags=0x100;
        startup.input=input;
        startup.output=output;
        startup.error=output;
    }
    CHECK(CreateProcessW(0,command,0,0,1,0,0,0,&startup,&child));
    CHECK(child.pid!=GetCurrentProcessId());
    CHECK(CloseHandle(child.thread));
    return child;
}
static void wait_exit(Process child,u32 expected) {
    u32 code=259;
    CHECK(WaitForSingleObject(child.process,INFINITE)==0);
    CHECK(GetExitCodeProcess(child.process,&code));
    if (code!=expected) ExitProcess(code ? code : __LINE__);
    CHECK(CloseHandle(child.process));
}
static Process spawn_reader(handle *writer) {
    handle reader, output_reader, output_writer;
    CHECK(CreatePipe(&reader,writer,&inheritable,128));
    CHECK(CreatePipe(&output_reader,&output_writer,&inheritable,128));
    Process child=spawn(hold_command,reader,output_writer);
    CHECK(CloseHandle(reader) && CloseHandle(output_writer) && CloseHandle(output_reader));
    write_byte(*writer,'a');
    return child;
}
static void expect_broken(handle writer) {
    u32 count=1;
    CHECK(!WriteFile(writer,"b",1,&count,0) && GetLastError()==BROKEN_PIPE && count==0);
    int fd=_open_osfhandle((long long)writer,0x8000);
    CHECK(fd>=0);
    CHECK(_write(fd,"c",1)==-1 && *_errno()==32);
    int duplicate=_dup(fd);
    CHECK(duplicate>=0 && duplicate!=fd);
    void *stream=_fdopen(duplicate,"wb");
    CHECK(stream);
    *_errno()=0;
    CHECK(fwrite("d",1,1,stream)==0 && *_errno()==32);
    CHECK(fclose(stream)==0);
    CHECK(_close(fd)==0);
}
static void account(handle job,u32 total,u32 active,u32 terminated) {
    Accounting info={0};
    u32 size=0;
    CHECK(QueryInformationJobObject(job,1,&info,sizeof(info),&size));
    CHECK(size==sizeof(info));
    CHECK(info.total==total && info.active==active && info.terminated==terminated);
    if (total>active) CHECK(info.times[0]>0);
}
static void child_ipc(void) {
    handle section=OpenFileMappingW(FILE_MAP_WRITE,0,mapping);
    handle event=OpenEventW(BOTH,0,ready);
    handle mutex=OpenMutexW(0x100001,0,mutex_name);
    handle sem=OpenSemaphoreW(BOTH,0,sem_name);
    CHECK(section && event && mutex && sem);
    volatile u32 *view=MapViewOfFile(section,FILE_MAP_WRITE,0,0,4096);
    CHECK(view);
    CHECK(read_byte(GetStdHandle((u32)-10))=='i');
    CHECK(WaitNamedPipeW(pipe_name,INFINITE));
    handle pipe=CreateFileW(pipe_name,0xc0000000,0,0,3,0,0);
    CHECK(pipe!=INVALID);
    u32 mode=PIPE_READMODE_MESSAGE;
    CHECK(SetNamedPipeHandleState(pipe,&mode,0,0));
    CHECK(WaitForSingleObject(mutex,INFINITE)==0);
    CHECK(view[0]==0x12345678);
    handle parent_event=(handle)(u64)view[1];
    CHECK(parent_event!=event);
    CHECK(WaitForSingleObject(parent_event,0)==INFINITE && GetLastError()==6);
    CHECK(!CloseHandle(parent_event) && GetLastError()==6);
    view[0]=0xabcdef01;
    CHECK(ReleaseMutex(mutex));
    CHECK(ReleaseSemaphore(sem,1,0));
    CHECK(SetEvent(event));
    CHECK(read_byte(pipe)=='p');
    write_byte(pipe,'c');
    write_byte(GetStdHandle((u32)-11),'o');
    CHECK(UnmapViewOfFile((void *)view));
    CHECK(CloseHandle(section) && CloseHandle(event) && CloseHandle(mutex) && CloseHandle(sem));
    CHECK(CloseHandle(pipe));
    ExitProcess(42);
}
static void child_hold(void) {
    handle event=OpenEventW(BOTH,0,hold_name);
    CHECK(event);
    CHECK(WaitForSingleObject(event,INFINITE)==0);
    CHECK(CloseHandle(event));
    ExitProcess(99);
}
static void child_writer(void) {
    handle event=OpenEventW(BOTH,0,hold_name);
    CHECK(event);
    handle output=GetStdHandle((u32)-11);
    u32 count=0;
    // Fill Xenora's documented bounded 16 MiB anonymous-pipe storage.
    for (unsigned i=0;i<256;++i) {
        CHECK(WriteFile(output,large,sizeof(large),&count,0) && count==sizeof(large));
    }
    CHECK(SetEvent(event));
    // Never drain this pipe in the parent. Once it closes the reader,
    // the blocked writer and any subsequent CRT writer must fail.
    CHECK(!WriteFile(output,large,sizeof(large),&count,0));
    CHECK(GetLastError()==BROKEN_PIPE);
    int fd=_open_osfhandle((long long)output,0x8000);
    CHECK(fd>=0);
    CHECK(_write(fd,"x",1)==-1 && *_errno()==32);
    CHECK(_close(fd)==0);
    CHECK(CloseHandle(event));
    ExitProcess(43);
}
// Both children inherit the original descriptors 10 and 11. Each closes
// the unwanted ends and uses its redirected standard descriptor. The
// parent restores its own descriptors before collecting either child.
static void crt_producer(void) {
    CHECK(_close(10)==0 && _close(11)==0);
    CHECK(_write(1,"s",1)==1);
    // Even if the consumer is delayed, the pipe must become full after a
    // bounded number of writes. Exit only when the last read reference goes.
    for (unsigned i=0;i<257;++i) {
        int written=_write(1,large,sizeof(large));
        if (written==-1) {
            CHECK(*_errno()==32);
            CHECK(_close(1)==0);
            ExitProcess(44);
        }
        CHECK(written==sizeof(large));
    }
    CHECK(0);
}
static void crt_consumer(void) {
    CHECK(_close(11)==0 && _close(10)==0);
    char byte=0;
    CHECK(_read(0,&byte,1)==1 && byte=='s');
    CHECK(_close(0)==0);
    ExitProcess(45);
}
static void crt_pipeline(void) {
    int saved_input=_dup(0), saved_output=_dup(1);
    CHECK(saved_input>=3 && saved_input<10 && saved_output>=3 && saved_output<10);
    int ends[2]={0};
    CHECK(_pipe(ends,4096,0x8000)==0);
    CHECK(ends[0]>=3 && ends[0]<10 && ends[1]>=3 && ends[1]<10);
    // Xenora retains its legacy synthetic _dup2 return value (the target fd).
    CHECK(_dup2(ends[0],10)==10 && _dup2(ends[1],11)==11);
    CHECK(_close(ends[0])==0 && _close(ends[1])==0);
    const char *producer_args[]={"multiprocess-ipc.exe","p",0};
    const char *consumer_args[]={"multiprocess-ipc.exe","r",0};
    CHECK(_dup2(11,1)==1);
    long long producer=_spawnve(1,producer_args[0],producer_args,0);
    CHECK(producer!=-1);
    CHECK(_dup2(saved_output,1)==1);
    CHECK(_dup2(10,0)==0);
    long long consumer=_spawnve(1,consumer_args[0],consumer_args,0);
    CHECK(consumer!=-1 && consumer!=producer);
    CHECK(_dup2(saved_input,0)==0);
    CHECK(_close(saved_input)==0 && _close(saved_output)==0);
    CHECK(_close(10)==0 && _close(11)==0);
    int status=0;
    CHECK(_cwait(&status,producer,0)==producer);
    if (status!=44) ExitProcess(status ? (u32)status : __LINE__);
    CHECK(_cwait(&status,consumer,0)==consumer);
    if (status!=45) ExitProcess(status ? (u32)status : __LINE__);
    CHECK(_cwait(&status,producer,0)==-1 && *_errno()==22);
    const char *closed_args[]={"multiprocess-ipc.exe","z",0};
    long long closed=_spawnve(1,closed_args[0],closed_args,0);
    CHECK(closed!=-1 && CloseHandle((handle)closed));
    CHECK(_cwait(&status,closed,0)==-1 && *_errno()==22);
}
static void memory_limits(void) {
    handle job=CreateJobObjectW(0,0);
    CHECK(job);
    Extended limits={0}, initial={0}, observed={0};
    limits.basic.flags=PROCESS_MEMORY|JOB_MEMORY;
    limits.process_memory=32*MIB;
    limits.job_memory=32*MIB;
    CHECK(SetInformationJobObject(job,9,&limits,sizeof(limits)));
    CHECK(AssignProcessToJobObject(job,GetCurrentProcess()));
    int member=0;
    CHECK(IsProcessInJob(GetCurrentProcess(),job,&member) && member);
    CHECK(QueryInformationJobObject(job,9,&initial,sizeof(initial),0));
    CHECK(initial.basic.flags==limits.basic.flags && initial.process_memory==32*MIB && initial.job_memory==32*MIB);
    CHECK(initial.peak_process>0 && initial.peak_job==initial.peak_process);
    CHECK(!VirtualAlloc(0,64*MIB,0x3000,4) && GetLastError()==8);
    CHECK(!VirtualAlloc(0,40*MIB,0x3000,4) && GetLastError()==8);
    // The amount fits once, but two simultaneous commits exceed the job.
    void *allocation=VirtualAlloc(0,20*MIB,0x3000,4);
    CHECK(allocation);
    ((volatile char *)allocation)[0]='a';
    ((volatile char *)allocation)[20*MIB-1]='b';
    CHECK(!VirtualAlloc(0,20*MIB,0x3000,4) && GetLastError()==8);
    CHECK(QueryInformationJobObject(job,9,&observed,sizeof(observed),0));
    CHECK(observed.peak_process==initial.peak_process+20*MIB);
    CHECK(observed.peak_job==observed.peak_process);
    limits.process_memory=4096;
    limits.job_memory=4096;
    CHECK(!SetInformationJobObject(job,9,&limits,sizeof(limits)) && GetLastError()==1816);
    CHECK(QueryInformationJobObject(job,9,&observed,sizeof(observed),0));
    CHECK(observed.process_memory==32*MIB && observed.job_memory==32*MIB);
    CHECK(VirtualFree(allocation,0,0x8000));
    allocation=VirtualAlloc(0,20*MIB,0x3000,4);
    CHECK(allocation);
    CHECK(VirtualFree(allocation,0,0x8000));
    CHECK(QueryInformationJobObject(job,9,&observed,sizeof(observed),0));
    CHECK(observed.peak_process==initial.peak_process+20*MIB && observed.peak_job==observed.peak_process);
    CHECK(CloseHandle(job));
}
void entry(void) {
    const u16 *end=GetCommandLineW();
    while (*end) ++end;
    if (end[-1]=='c') child_ipc();
    if (end[-1]=='h') child_hold();
    if (end[-1]=='w') child_writer();
    if (end[-1]=='p') crt_producer();
    if (end[-1]=='r') crt_consumer();
    if (end[-1]=='z') ExitProcess(46);

    CHECK(!OpenEventW(BOTH,0,missing) && GetLastError()==2);
    CHECK(!OpenFileMappingW(FILE_MAP_WRITE,0,missing) && GetLastError()==2);
    handle section=CreateFileMappingW(INVALID,0,4,0,4096,mapping);
    handle event=CreateEventW(0,1,0,ready);
    handle mutex=CreateMutexW(0,1,mutex_name);
    handle sem=CreateSemaphoreW(0,0,1,sem_name);
    CHECK(section && event && mutex && sem);
    handle duplicate=CreateEventW(0,0,1,ready);
    CHECK(duplicate && GetLastError()==183);
    CHECK(CloseHandle(duplicate));
    CHECK(WaitForSingleObject(event,0)==258);
    volatile u32 *view=MapViewOfFile(section,FILE_MAP_WRITE,0,0,4096);
    CHECK(view);
    view[0]=0x12345678;
    CHECK((u64)event<=0xffffffffu);
    view[1]=(u32)(u64)event;
    handle pipe=CreateNamedPipeW(pipe_name,PIPE_ACCESS_DUPLEX,
        PIPE_TYPE_MESSAGE|PIPE_READMODE_MESSAGE,1,128,128,0,0);
    CHECK(pipe!=INVALID);
    CHECK(CreateNamedPipeW(pipe_name,PIPE_ACCESS_DUPLEX,PIPE_TYPE_MESSAGE,1,128,128,0,0)==INVALID && GetLastError()==231);
    handle job=CreateJobObjectW(0,job_name);
    CHECK(job);
    handle job_alias=OpenJobObjectW(0x1f001f,0,job_name);
    CHECK(job_alias);
    BasicLimit basic={0}, queried_basic={0};
    basic.flags=ACTIVE_LIMIT;
    basic.active=1;
    u32 basic_size=0;
    CHECK(SetInformationJobObject(job,2,&basic,sizeof(basic)));
    CHECK(QueryInformationJobObject(job,2,&queried_basic,sizeof(queried_basic),&basic_size));
    CHECK(basic_size==64 && queried_basic.flags==ACTIVE_LIMIT && queried_basic.active==1);
    Extended limits={0};
    limits.basic.flags=ACTIVE_LIMIT|KILL_ON_CLOSE;
    limits.basic.active=1;
    CHECK(SetInformationJobObject(job,9,&limits,sizeof(limits)));
    CHECK(!QueryInformationJobObject(job,1,0,sizeof(Accounting),0) && GetLastError()==998);
    CHECK(!AssignProcessToJobObject(job,event) && GetLastError()==6);
    handle ir,iw,orr,ow;
    CHECK(CreatePipe(&ir,&iw,&inheritable,128) && CreatePipe(&orr,&ow,&inheritable,128));
    Process child=spawn(child_command,ir,ow);
    CHECK(AssignProcessToJobObject(job,child.process));
    int member=0;
    CHECK(IsProcessInJob(child.process,job,&member) && member);
    account(job,1,1,0);
    CHECK(CloseHandle(ir) && CloseHandle(ow));
    write_byte(iw,'i');
    CHECK(CloseHandle(iw));
    CHECK(ReleaseMutex(mutex));
    CHECK(ConnectNamedPipe(pipe,0) || GetLastError()==535);
    CHECK(WaitForSingleObject(event,INFINITE)==0);
    CHECK(WaitForSingleObject(sem,0)==0);
    CHECK(WaitForSingleObject(mutex,0)==0);
    CHECK(view[0]==0xabcdef01);
    CHECK(ReleaseMutex(mutex));
    write_byte(pipe,'p');
    CHECK(read_byte(pipe)=='c');
    CHECK(read_byte(orr)=='o');
    wait_exit(child,42);
    char byte;
    u32 count=1;
    CHECK(!ReadFile(orr,&byte,1,&count,0) && GetLastError()==BROKEN_PIPE && count==0);
    CHECK(CloseHandle(orr));
    account(job,1,0,0);
    CHECK(DisconnectNamedPipe(pipe));
    CHECK(CloseHandle(pipe));
    CHECK(UnmapViewOfFile((void *)view));
    CHECK(CloseHandle(section) && CloseHandle(event) && CloseHandle(mutex) && CloseHandle(sem));
    CHECK(!CloseHandle(event) && GetLastError()==6);

    handle hold=CreateEventW(0,1,0,hold_name);
    CHECK(hold);
    handle writer_end;
    Process first=spawn_reader(&writer_end);
    CHECK(AssignProcessToJobObject(job,first.process));
    Process extra=spawn(hold_command,0,0);
    CHECK(!AssignProcessToJobObject(job,extra.process) && GetLastError()==5);
    CHECK(WaitForSingleObject(extra.process,INFINITE)==0);
    CHECK(CloseHandle(extra.process));
    account(job,3,1,1);
    CHECK(TerminateJobObject(job,77));
    wait_exit(first,77);
    expect_broken(writer_end);
    account(job,3,0,1);
    Process direct=spawn_reader(&writer_end);
    CHECK(TerminateProcess(direct.process,78));
    wait_exit(direct,78);
    expect_broken(writer_end);
    Process last=spawn_reader(&writer_end);
    CHECK(AssignProcessToJobObject(job,last.process));
    CHECK(CloseHandle(job));
    CHECK(WaitForSingleObject(last.process,0)==258);
    CHECK(CloseHandle(job_alias));
    wait_exit(last,1067);
    expect_broken(writer_end);

    CHECK(CreatePipe(&ir,&iw,&inheritable,128) && CreatePipe(&orr,&ow,&inheritable,128));
    Process writer=spawn(writer_command,ir,ow);
    CHECK(CloseHandle(ir) && CloseHandle(iw) && CloseHandle(ow));
    CHECK(WaitForSingleObject(hold,INFINITE)==0);
    u32 available=0;
    CHECK(PeekNamedPipe(orr,0,0,0,&available,0) && available==16*1024*1024);
    for (volatile unsigned delay=0;delay<256;++delay) {}
    CHECK(CloseHandle(orr));
    wait_exit(writer,43);
    CHECK(CloseHandle(hold));
    crt_pipeline();
    memory_limits();
    ExitProcess(0);
}
