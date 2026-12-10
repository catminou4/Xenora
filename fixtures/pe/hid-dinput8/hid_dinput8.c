// SPDX-License-Identifier: GPL-3.0-or-later
//
// Original freestanding PE witness for the documented Win64 SetupAPI,
// HID parser and DirectInput 8 interfaces. Each assertion has its own
// process exit code. No Windows SDK binaries or proprietary inputs.

typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef signed int i32;
typedef unsigned long long u64;
typedef void *HANDLE;
typedef struct { u32 a; u16 b, c; u8 d[8]; } GUID;
typedef struct { u32 size; GUID cls; u32 flags; u64 reserved; } INFO;
typedef struct { u32 size; u16 vid, pid, version; } ATTR;
typedef struct { u32 size, path[128]; } DETAIL;
typedef struct { const GUID *guid; u32 offset, type, flags; } OBJECT_FORMAT;
typedef struct { u32 size, object_size, flags, data_size, count; const OBJECT_FORMAT *objects; } FORMAT;
typedef struct { u32 size, header, object, how; } PROPERTY_HEADER;
typedef struct { PROPERTY_HEADER header; u32 value; } PROPERTY_DWORD;
typedef struct { PROPERTY_HEADER header; i32 min, max; } PROPERTY_RANGE;
typedef struct { PROPERTY_HEADER header; u16 text[260]; } PROPERTY_STRING;
typedef struct { u32 offset, data, timestamp, sequence; u64 app; } EVENT;
typedef struct { u64 status, bytes, offset; HANDLE event; } OVERLAPPED;
typedef struct { u32 size, attack_level, attack_time, fade_level, fade_time; } ENVELOPE;
typedef struct {
    u32 size, flags, duration, sample_period, gain, trigger, repeat, axis_count;
    const u32 *axes; const i32 *direction; const ENVELOPE *envelope;
    u32 parameter_size; const void *parameters; u32 start_delay;
} EFFECT;
typedef struct { void **vtable; } COM;
typedef u32 (*ENUM_CALLBACK)(const void *, void *);

#define IMPORT __declspec(dllimport)
#define BAD_HANDLE ((HANDLE)(u64)-1)
#define CHECK(n, e) do { if (!(e)) ExitProcess(n); } while (0)
#define HID_OK 0x00110000u
#define HID_TOO_SMALL 0xc0110007u
#define HID_BAD_PREP 0xc0110001u
#define HID_BAD_LENGTH 0xc0110003u
#define DI_INVALID 0x80070057u
#define DI_NOT_ACQUIRED 0x8007000cu
#define DI_INPUT_LOST 0x8007001eu
#define DI_OVERFLOW 1u
#define E_POINTER 0x80004003u

IMPORT __declspec(noreturn) void ExitProcess(u32);
IMPORT u32 GetLastError(void);
IMPORT HANDLE GetModuleHandleW(const u16 *);
IMPORT HANDLE CreateFileW(const u16 *,u32,u32,void *,u32,u32,HANDLE);
IMPORT HANDLE CreateFileA(const char *,u32,u32,void *,u32,u32,HANDLE);
IMPORT u32 ReadFile(HANDLE,void *,u32,u32 *,void *);
IMPORT u32 WriteFile(HANDLE,const void *,u32,u32 *,void *);
IMPORT u32 DeviceIoControl(HANDLE,u32,const void *,u32,void *,u32,u32 *,void *);
IMPORT u32 CloseHandle(HANDLE);
IMPORT HANDLE CreateEventW(void *,u32,u32,const u16 *);
IMPORT u32 WaitForSingleObject(HANDLE,u32);
IMPORT u32 FixturePublish(u32);

IMPORT HANDLE SetupDiGetClassDevsW(const GUID *,const u16 *,HANDLE,u32);
IMPORT HANDLE SetupDiGetClassDevsA(const GUID *,const char *,HANDLE,u32);
IMPORT u32 SetupDiEnumDeviceInterfaces(HANDLE,const INFO *,const GUID *,u32,INFO *);
IMPORT u32 SetupDiEnumDeviceInfo(HANDLE,u32,INFO *);
IMPORT u32 SetupDiGetDeviceInterfaceDetailW(HANDLE,const INFO *,void *,u32,u32 *,INFO *);
IMPORT u32 SetupDiGetDeviceInterfaceDetailA(HANDLE,const INFO *,void *,u32,u32 *,INFO *);
IMPORT u32 SetupDiGetDeviceRegistryPropertyW(HANDLE,const INFO *,u32,u32 *,void *,u32,u32 *);
IMPORT u32 SetupDiGetDeviceRegistryPropertyA(HANDLE,const INFO *,u32,u32 *,void *,u32,u32 *);
IMPORT u32 SetupDiDestroyDeviceInfoList(HANDLE);

IMPORT void HidD_GetHidGuid(GUID *);
IMPORT u8 HidD_GetAttributes(HANDLE,ATTR *);
IMPORT u8 HidD_GetProductString(HANDLE,void *,u32);
IMPORT u8 HidD_GetManufacturerString(HANDLE,void *,u32);
IMPORT u8 HidD_GetSerialNumberString(HANDLE,void *,u32);
IMPORT u8 HidD_GetPreparsedData(HANDLE,void **);
IMPORT u8 HidD_FreePreparsedData(void *);
IMPORT u8 HidD_GetInputReport(HANDLE,void *,u32);
IMPORT u8 HidD_SetOutputReport(HANDLE,const void *,u32);
IMPORT u8 HidD_GetFeature(HANDLE,void *,u32);
IMPORT u8 HidD_SetFeature(HANDLE,const void *,u32);
IMPORT u8 HidD_GetNumInputBuffers(HANDLE,u32 *);
IMPORT u8 HidD_SetNumInputBuffers(HANDLE,u32);
IMPORT u32 HidP_GetCaps(const void *,void *);
IMPORT u32 HidP_GetButtonCaps(u32,void *,u16 *,const void *);
IMPORT u32 HidP_GetValueCaps(u32,void *,u16 *,const void *);
IMPORT u32 HidP_MaxUsageListLength(u32,u16,const void *);
IMPORT u32 HidP_GetUsages(u32,u16,u16,u16 *,u32 *,const void *,const void *,u32);
IMPORT u32 HidP_GetUsagesEx(u32,u16,void *,u32 *,const void *,const void *,u32);
IMPORT u32 HidP_GetUsageValue(u32,u16,u16,u16,u32 *,const void *,const void *,u32);
IMPORT u32 HidP_GetScaledUsageValue(u32,u16,u16,u16,i32 *,const void *,const void *,u32);
IMPORT u32 HidP_SetUsages(u32,u16,u16,const u16 *,u32 *,const void *,void *,u32);
IMPORT u32 HidP_SetUsageValue(u32,u16,u16,u16,u32,const void *,void *,u32);

IMPORT u32 DirectInput8Create(HANDLE,u32,const GUID *,COM **,void *);

static const GUID hid_class = {0x4d1e55b2,0xf16f,0x11cf,{0x88,0xcb,0,0x11,0x11,0,0,0x30}};
static const GUID input_w = {0xbf798031,0x483a,0x4da2,{0xaa,0x99,0x5d,0x64,0xed,0x36,0x97,0}};
static const GUID input_a = {0xbf798030,0x483a,0x4da2,{0xaa,0x99,0x5d,0x64,0xed,0x36,0x97,0}};
static const GUID mouse = {0x6f1d2b60,0xd5a0,0x11cf,{0xbf,0xc7,0x44,0x45,0x53,0x54,0,0}};
static const GUID keyboard = {0x6f1d2b61,0xd5a0,0x11cf,{0xbf,0xc7,0x44,0x45,0x53,0x54,0,0}};
static const GUID force = {0x13541c20,0x8e33,0x11d0,{0x9a,0xd0,0,0xa0,0xc9,0xa0,0x6e,0x35}};
#define CONTROL(id) {id,0xc9f3,0x11cf,{0xbf,0xc7,0x44,0x45,0x53,0x54,0,0}}
static const GUID x_axis = CONTROL(0xa36d02e0);
static const GUID y_axis = CONTROL(0xa36d02e1);
static const GUID z_axis = CONTROL(0xa36d02e2);
static const GUID rx_axis = CONTROL(0xa36d02f4);
static const GUID ry_axis = CONTROL(0xa36d02f5);
static const GUID rz_axis = CONTROL(0xa36d02e3);
static const GUID button = CONTROL(0xa36d02f0);
static const GUID pov = CONTROL(0xa36d02f2);
static const GUID key = {0x55728220,0xd33c,0x11cf,{0xbf,0xc7,0x44,0x45,0x53,0x54,0,0}};
static const GUID slider = CONTROL(0xa36d02e4);

static u8 caps[64], button_caps[72 * 16], value_caps[72 * 16];
static u16 product[128], usages[32];
static u32 extended[32];
static u8 report[64], output[5] = {2, 0xff, 0x7f, 0, 0}, feature[2] = {3, 128};
static u8 collection[32];
static PROPERTY_STRING friendly = {{536,16,0,0},{'P','a','d','2',0}};
static DETAIL detail, narrow_detail;
static INFO interface_data, device;
static GUID actual_class, gamepad, found_guid, old_guid;
static u8 dev_info[1100], object_info[600], keyboard_state[256], joystick[272], mouse_state[20];
static OBJECT_FORMAT joystick_objects[164], keyboard_objects[256];
static EVENT events[16], peeked[16];

static int same(const void *a,const void *b,u32 n) {
    const u8 *x=a,*y=b;
    for (u32 i=0;i<n;i++) if (x[i]!=y[i]) return 0;
    return 1;
}
static void copy(void *a,const void *b,u32 n) {
    u8 *x=a; const u8 *y=b;
    for (u32 i=0;i<n;i++) x[i]=y[i];
}
static u16 at16(const void *p,u32 n) {
    const u8 *b=p; return (u16)((u16)b[n] | (u16)b[n+1]<<8);
}
static u32 at32(const void *p,u32 n) {
    const u8 *b=p; return (u32)b[n] | (u32)b[n+1]<<8 | (u32)b[n+2]<<16 | (u32)b[n+3]<<24;
}
static void put32(void *p,u32 n,u32 v) {
    u8 *b=p; for (u32 i=0;i<4;i++) b[n+i]=(u8)(v>>(i*8));
}
static u32 wide_len(const u16 *s) {
    u32 len=0; while (len<255 && s[len]) len++; return len;
}
static u32 narrow_len(const char *s) {
    u32 len=0; while (len<255 && s[len]) len++; return len;
}

static void hid_witness(void) {
    HidD_GetHidGuid(&actual_class);
    CHECK(1,same(&actual_class,&hid_class,16));
    HANDLE set=SetupDiGetClassDevsW(&hid_class,0,0,0x12);
    CHECK(2,set!=BAD_HANDLE);
    interface_data.size=32;
    device.size=32;
    HANDLE h=BAD_HANDLE;
    u32 found=0, required=0, idx=0, typ=0;
    for (;idx<16;idx++) {
        if (!SetupDiEnumDeviceInterfaces(set,0,&hid_class,idx,&interface_data)) break;
        CHECK(3,same(&interface_data.cls,&hid_class,16));
        CHECK(4,!SetupDiGetDeviceInterfaceDetailW(set,&interface_data,0,0,&required,0));
        CHECK(5,GetLastError()==122 && required>8 && required<=sizeof(detail));
        detail.size=8;
        CHECK(6,SetupDiGetDeviceInterfaceDetailW(set,&interface_data,&detail,required,&required,&device));
        const u16 *path=(const u16 *)detail.path;
        CHECK(7,required==4+2*(wide_len(path)+1));
        h=CreateFileW(path,0xc0000000u,3,0,3,0,0);
        CHECK(8,h!=BAD_HANDLE);
        ATTR a={12,0,0,0};
        CHECK(9,HidD_GetAttributes(h,&a));
        if (a.vid==0x045e && a.pid==0x0b12) {
            CHECK(10,a.version==0x100);
            found=1; break;
        }
        CHECK(11,CloseHandle(h));
    }
    CHECK(12,found && h!=BAD_HANDLE);
    CHECK(13,SetupDiEnumDeviceInfo(set,idx,&device));
    CHECK(14,!SetupDiGetDeviceRegistryPropertyW(set,&device,0,&typ,0,0,&required));
    CHECK(15,GetLastError()==122 && typ==1 && required>2);
    CHECK(16,SetupDiGetDeviceRegistryPropertyW(set,&device,0,&typ,product,sizeof(product),&required));
    CHECK(17,product[0]!=0);
    CHECK(18,SetupDiGetDeviceRegistryPropertyA(set,&device,1,&typ,report,sizeof(report),&required) && typ==7);
    CHECK(19,HidD_GetProductString(h,product,sizeof(product)) && product[0]=='X');
    CHECK(20,HidD_GetManufacturerString(h,product,sizeof(product)) && product[0]!=0);
    CHECK(21,HidD_GetSerialNumberString(h,product,sizeof(product)) && product[0]!=0);
    CHECK(22,SetupDiDestroyDeviceInfoList(set));
    CHECK(23,!SetupDiDestroyDeviceInfoList(set));

    HANDLE aset=SetupDiGetClassDevsA(&hid_class,0,0,0x12);
    CHECK(24,aset!=BAD_HANDLE);
    CHECK(25,SetupDiEnumDeviceInterfaces(aset,0,&hid_class,idx,&interface_data));
    CHECK(26,!SetupDiGetDeviceInterfaceDetailA(aset,&interface_data,0,0,&required,0) && GetLastError()==122);
    narrow_detail.size=8;
    CHECK(27,SetupDiGetDeviceInterfaceDetailA(aset,&interface_data,&narrow_detail,required,&required,0));
    CHECK(28,required==4+narrow_len((char *)narrow_detail.path)+1);
    HANDLE ah=CreateFileA((char *)narrow_detail.path,0x80000000u,3,0,3,0,0);
    CHECK(29,ah!=BAD_HANDLE && CloseHandle(ah));
    CHECK(30,CreateFileA((char *)narrow_detail.path,0x80000000u,0,0,3,0,0)==BAD_HANDLE && GetLastError()==32);
    CHECK(31,SetupDiDestroyDeviceInfoList(aset));

    void *prep=0;
    CHECK(32,HidD_GetPreparsedData(h,&prep) && prep!=0);
    CHECK(33,HidP_GetCaps(prep,caps)==HID_OK);
    CHECK(34,at16(caps,0)==5 && at16(caps,2)==1);
    CHECK(35,at16(caps,4)==14 && at16(caps,6)==5 && at16(caps,8)==2);
    CHECK(36,at16(caps,46)==1 && at16(caps,48)==7 && at16(caps,50)==23);
    u16 cap_count=16;
    CHECK(37,HidP_GetButtonCaps(0,button_caps,&cap_count,prep)==HID_OK && cap_count==1 && at16(button_caps,0)==9);
    cap_count=16;
    CHECK(38,HidP_GetValueCaps(0,value_caps,&cap_count,prep)==HID_OK && cap_count==7);
    CHECK(39,HidP_MaxUsageListLength(0,9,prep)==16);
    CHECK(40,HidP_GetCaps((void *)0x1234,caps)==HID_BAD_PREP);
    u32 transferred=0;
    CHECK(41,ReadFile(h,report,14,&transferred,0) && transferred==14 && report[0]==1);
    CHECK(42,at16(report,1)==32767 && at16(report,3)==0x8000 && at16(report,5)==100);
    CHECK(43,report[9]==255 && report[10]==128 && (report[11]&15)==0);
    u32 count=0;
    CHECK(44,HidP_GetUsages(0,9,0,usages,&count,prep,report,14)==HID_TOO_SMALL);
    count=32;
    CHECK(45,HidP_GetUsages(0,9,0,usages,&count,prep,report,14)==HID_OK && count==1 && usages[0]==1);
    count=32;
    CHECK(46,HidP_GetUsagesEx(0,0,extended,&count,prep,report,14)==HID_OK && count==1 && extended[0]==0x00090001u);
    i32 scaled=0; u32 raw=0;
    CHECK(47,HidP_GetScaledUsageValue(0,1,0,0x31,&scaled,prep,report,14)==HID_OK && scaled==-32768);
    CHECK(48,HidP_GetUsageValue(0,1,0,0x30,&raw,prep,report,14)==HID_OK && raw==32767);
    CHECK(49,HidP_GetUsageValue(0,1,0,0x30,&raw,prep,report,13)==HID_BAD_LENGTH);
    CHECK(50,HidP_SetUsageValue(0,1,0,0x30,42,prep,report,14)==HID_OK && at16(report,1)==42);
    count=1; usages[0]=2;
    CHECK(51,HidP_SetUsages(0,9,0,usages,&count,prep,report,14)==HID_OK);
    count=32;
    CHECK(52,HidP_GetUsages(0,9,0,usages,&count,prep,report,14)==HID_OK && count==2);
    report[0]=1;
    CHECK(53,HidD_GetInputReport(h,report,14) && at16(report,1)==32767);
    CHECK(54,HidD_GetNumInputBuffers(h,&count) && count>=2);
    CHECK(55,HidD_SetNumInputBuffers(h,16) && HidD_GetNumInputBuffers(h,&count) && count==16);
    CHECK(56,DeviceIoControl(h,0x000b01a8u,0,0,collection,sizeof(collection),&transferred,0));
    CHECK(57,transferred==12 && at16(collection,6)==0x045e && at16(collection,8)==0x0b12);
    CHECK(58,WriteFile(h,output,sizeof(output),&transferred,0) && transferred==5);
    CHECK(59,HidD_SetOutputReport(h,output,sizeof(output)) && FixturePublish(8)==0);
    CHECK(60,HidD_SetFeature(h,feature,2)); feature[1]=0;
    CHECK(61,HidD_GetFeature(h,feature,2) && feature[1]==128);
    feature[1]=64;
    CHECK(62,DeviceIoControl(h,0x000b0191u,feature,2,0,0,&transferred,0));
    feature[1]=0;
    CHECK(63,DeviceIoControl(h,0x000b0192u,0,0,feature,2,&transferred,0) && transferred==2 && feature[1]==64);
    CHECK(64,HidD_FreePreparsedData(prep));
    CHECK(65,HidP_GetCaps(prep,caps)==HID_BAD_PREP);
    CHECK(66,!HidD_FreePreparsedData(prep));
    CHECK(139,DeviceIoControl(h,0x000b0193u,0,0,collection,sizeof(collection),&transferred,0) && transferred==8);
    CHECK(140,HidP_GetCaps(collection,caps)==HID_OK);
    CHECK(141,!HidD_FreePreparsedData(collection));
    CHECK(142,!HidD_GetAttributes(h,0));
    CHECK(143,!ReadFile(h,report,14,0,0) && GetLastError()==998);
    HANDLE oh=CreateFileA((char *)narrow_detail.path,0x80000000u,3,0,3,0x40000000u,0);
    CHECK(145,oh!=BAD_HANDLE);
    HANDLE done=CreateEventW(0,1,0,0);
    CHECK(146,done!=0);
    OVERLAPPED ov={0,0,0,done};
    CHECK(147,ReadFile(oh,report,14,0,&ov) && ov.status==0 && ov.bytes==14);
    CHECK(148,WaitForSingleObject(done,0)==0);
    CHECK(149,!ReadFile(oh,report,14,0,&ov) && GetLastError()==232);
    CHECK(150,!WriteFile(oh,output,5,0,&ov) && GetLastError()==5);
    CHECK(151,CloseHandle(oh) && CloseHandle(done));
    CHECK(67,CloseHandle(h));
    ATTR a={12,0,0,0};
    CHECK(68,!HidD_GetAttributes(h,&a));
    CHECK(69,!ReadFile(h,report,14,&transferred,0) && GetLastError()==6);
}

typedef u32 (*M0)(COM *);
typedef u32 (*M1)(COM *,u64);
typedef u32 (*M2)(COM *,u64,u64);
typedef u32 (*M3)(COM *,u64,u64,u64);
typedef u32 (*M4)(COM *,u64,u64,u64,u64);
#define V0(o,s) (((M0)(o)->vtable[s])(o))
#define V1(o,s,a) (((M1)(o)->vtable[s])(o,(u64)(a)))
#define V2(o,s,a,b) (((M2)(o)->vtable[s])(o,(u64)(a),(u64)(b)))
#define V3(o,s,a,b,c) (((M3)(o)->vtable[s])(o,(u64)(a),(u64)(b),(u64)(c)))
#define V4(o,s,a,b,c,d) (((M4)(o)->vtable[s])(o,(u64)(a),(u64)(b),(u64)(c),(u64)(d)))

static u32 visits, axes, buttons, povs;
static u32 stop_device(const void *record,void *ctx) {
    if (ctx!=(void *)0x1234 || at32(record,0)!=1100) return 0;
    visits++; return 0;
}
static u32 enum_device(const void *record,void *ctx) {
    if (ctx!=(void *)0x4321 || at32(record,0)!=1100) return 0;
    visits++;
    if ((at32(record,36)&0xff)==0x15) copy(&gamepad,(const u8 *)record+4,16);
    return 1;
}
static u32 enum_device_a(const void *record,void *ctx) {
    if (ctx!=(void *)0x4321 || at32(record,0)!=580) return 0;
    visits++; return 1;
}
static u32 enum_object(const void *record,void *ctx) {
    if (ctx!=(void *)0x5678 || at32(record,0)!=576) return 0;
    u32 type=at32(record,24);
    if(type&3) axes++;
    if(type&12) buttons++;
    if(type&16) povs++;
    return 1;
}
static void set_mapping(OBJECT_FORMAT *f,const GUID *g,u32 offset,u32 type) {
    f->guid=g; f->offset=offset; f->type=type; f->flags=0;
}
static void dinput_witness(void) {
    COM *input=0,*pad=0,*keys=0,*effect=0,*a=0;
    HANDLE module=GetModuleHandleW(0);
    CHECK(80,module!=0);
    CHECK(81,DirectInput8Create(module,0x800,&input_w,0,0)==E_POINTER);
    CHECK(82,DirectInput8Create(module,0x800,&input_w,&input,0)==0 && input);
    visits=0;
    CHECK(83,V4(input,4,0,stop_device,0x1234,1)==0 && visits==1);
    visits=0;
    CHECK(84,V4(input,4,0,enum_device,0x4321,1)==0 && visits==3 && gamepad.a!=0);
    CHECK(85,V1(input,5,&gamepad)==0);
    CHECK(86,V3(input,3,&gamepad,&pad,0)==0 && pad);
    put32(dev_info,0,44);
    CHECK(87,V1(pad,3,dev_info)==0 && at32(dev_info,12)==6 && at32(dev_info,16)==16 && at32(dev_info,20)==1);
    CHECK(88,at32(dev_info,4)&0x100);
    put32(dev_info,0,1100);
    CHECK(89,V1(pad,15,dev_info)==0 && same(dev_info+4,&gamepad,16));
    CHECK(152,V3(input,8,&hid_class,dev_info+40,&found_guid)==0 && same(&found_guid,&gamepad,16));
    CHECK(173,V3(input,8,&hid_class,detail.path,&found_guid)==0 && same(&found_guid,&gamepad,16));
    CHECK(167,V2(pad,6,13,&friendly)==0);
    friendly.text[0]=0;
    CHECK(168,V2(pad,5,13,&friendly)==0 && friendly.text[0]=='P' && friendly.text[3]=='2');
    CHECK(169,V3(input,8,&hid_class,friendly.text,&found_guid)==0 && same(&found_guid,&gamepad,16));
    friendly.text[0]='N'; friendly.text[1]='e'; friendly.text[2]='w'; friendly.text[3]=0;
    CHECK(170,V2(pad,6,14,&friendly)==0);
    friendly.text[0]=0;
    CHECK(171,V2(pad,5,14,&friendly)==0 && friendly.text[0]=='N');
    put32(dev_info,0,1100);
    CHECK(172,V1(pad,15,dev_info)==0 && at16(dev_info,40)=='P' && at16(dev_info,560)=='N');
    CHECK(90,V3(pad,4,enum_object,0x5678,0)==0 && axes==6 && buttons==16 && povs==1);

    OBJECT_FORMAT compact[4];
    set_mapping(&compact[0],&x_axis,0,2);
    set_mapping(&compact[1],&z_axis,4,2|(2<<8));
    set_mapping(&compact[2],&pov,8,16);
    set_mapping(&compact[3],&button,12,4);
    FORMAT f={32,24,1,16,4,compact};
    CHECK(91,V2(pad,9,16,joystick)==DI_NOT_ACQUIRED);
    compact[3].offset=16;
    CHECK(92,V1(pad,11,&f)==DI_INVALID);
    compact[3].offset=2;
    CHECK(93,V1(pad,11,&f)==DI_INVALID);
    compact[3].offset=12;
    compact[0].offset=1;
    CHECK(144,V1(pad,11,&f)==DI_INVALID);
    compact[0].offset=0;
    CHECK(94,V1(pad,11,&f)==0);
    PROPERTY_RANGE range={{24,16,0,0},-1000,1000};
    PROPERTY_DWORD dead={{20,16,0,0},1000};
    PROPERTY_DWORD buffer={{20,16,0,0},16};
    CHECK(95,V2(pad,6,4,&range)==0);
    CHECK(96,V2(pad,6,5,&dead)==0);
    CHECK(97,V2(pad,6,1,&buffer)==0);
    buffer.value=0;
    CHECK(153,V2(pad,5,1,&buffer)==0 && buffer.value==16);
    PROPERTY_DWORD vidpid={{20,16,0,0},0};
    CHECK(154,V2(pad,5,24,&vidpid)==0 && vidpid.value==0x0b12045eu);
    CHECK(98,V2(pad,13,0,9)==0); // DISCL_EXCLUSIVE | DISCL_BACKGROUND
    CHECK(99,V0(pad,7)==0);
    CHECK(100,V0(pad,25)==0 && V2(pad,9,16,joystick)==0);
    CHECK(101,(i32)at32(joystick,0)==1000 && (i32)at32(joystick,4)==0 && at32(joystick,8)==0 && joystick[12]==0x80);
    CHECK(102,V0(pad,8)==0);

    // Standard DIJOYSTATE2 positions, including missing optional objects.
    const GUID *axis_guids[6]={&x_axis,&y_axis,&z_axis,&rx_axis,&ry_axis,&rz_axis};
    for(u32 i=0;i<6;i++) {
        set_mapping(&joystick_objects[i],axis_guids[i],4*i,2|(i<<8));
        joystick_objects[i].flags=0x100;
    }
    for(u32 i=0;i<2;i++) set_mapping(&joystick_objects[6+i],&slider,24+4*i,0x80000002u|(i<<8));
    for(u32 i=0;i<4;i++) set_mapping(&joystick_objects[8+i],&pov,32+4*i,0x80000010u|(i<<8));
    for(u32 i=0;i<128;i++) set_mapping(&joystick_objects[12+i],&button,48+i,0x80000004u|(i<<8));
    // DIJOYSTATE2 includes four velocity/acceleration/force banks of axis
    // values after the primary controls. This witness marks the unsupported
    // optional extra objects explicitly in the authored data format.
    for(u32 bank=0;bank<3;bank++) {
        for(u32 i=0;i<6;i++) {
            set_mapping(&joystick_objects[140+8*bank+i],axis_guids[i],
                176+32*bank+4*i,0x80000002u|(i<<8));
            joystick_objects[140+8*bank+i].flags=0x200+0x100*bank;
        }
        for(u32 i=0;i<2;i++) {
            set_mapping(&joystick_objects[146+8*bank+i],&slider,
                200+32*bank+4*i,0x80000002u|(i<<8));
            joystick_objects[146+8*bank+i].flags=0x200+0x100*bank;
        }
    }
    f.data_size=272; f.count=164; f.objects=joystick_objects;
    CHECK(103,V1(pad,11,&f)==0);
    put32(object_info,0,576);
    CHECK(138,V3(pad,14,object_info,0,1)==0 && same(object_info+4,&x_axis,16));
    CHECK(104,V0(pad,7)==0 && V2(pad,9,272,joystick)==0);
    CHECK(105,(i32)at32(joystick,0)==1000 && (i32)at32(joystick,8)==0 && at32(joystick,32)==0 && joystick[48]==0x80);

    CHECK(106,FixturePublish(1)==0 && V0(pad,25)==0);
    u32 n=16;
    CHECK(107,V4(pad,10,24,peeked,&n,1)==0 && n==2);
    CHECK(108,peeked[0].offset==48 && peeked[0].data==0 && peeked[1].offset==49 && peeked[1].data==0x80);
    u32 m=16;
    CHECK(109,V4(pad,10,24,events,&m,0)==0 && m==n && same(events,peeked,m*24));
    m=16; CHECK(110,V4(pad,10,24,events,&m,0)==0 && m==0);
    CHECK(111,FixturePublish(2)==0 && V0(pad,25)==0);
    n=0; CHECK(112,V4(pad,10,24,0,&n,1)==DI_OVERFLOW && n==16);
    n=16; CHECK(137,V4(pad,10,24,peeked,&n,1)==DI_OVERFLOW && n==16);
    n=16; CHECK(113,V4(pad,10,24,events,&n,0)==DI_OVERFLOW && n==16 && same(events,peeked,n*24));
    for(u32 i=1;i<n;i++) CHECK(114,events[i].timestamp>=events[i-1].timestamp && events[i].sequence>=events[i-1].sequence);
    n=16; CHECK(115,V4(pad,10,24,events,&n,0)==0 && n==0);

    u32 axis=0; i32 dir=10000; i32 magnitude=5000;
    ENVELOPE env={20,0,10000,0,10000};
    EFFECT ef={80,0x12,100000,0,10000,0xffffffffu,0,1,&axis,&dir,&env,4,&magnitude,0};
    CHECK(116,V4(pad,18,&force,&ef,&effect,0)==0 && effect);
    CHECK(117,V2(effect,6,&ef,0x100)==0);
    CHECK(118,V2(effect,7,1,0)==0);
    CHECK(119,FixturePublish(5)==0);
    u32 status=0;
    CHECK(120,V1(effect,9,&status)==0 && status==1 && FixturePublish(6)==0);
    CHECK(121,V0(effect,8)==0);
    CHECK(122,V1(effect,9,&status)==0 && status==0 && FixturePublish(7)==0);
    CHECK(123,V0(effect,2)==0);

    CHECK(124,FixturePublish(3)==0);
    CHECK(125,V0(pad,25)==DI_INPUT_LOST && V2(pad,9,272,joystick)==DI_INPUT_LOST);
    // The original instance ID must stop reporting as attached.
    CHECK(126,V1(input,5,&gamepad)==1 && V0(pad,7)!=0);
    copy(&old_guid,&gamepad,16);
    CHECK(127,V0(pad,2)==0);

    CHECK(128,V3(input,3,&keyboard,&keys,0)==0 && keys);
    for(u32 i=0;i<256;i++) set_mapping(&keyboard_objects[i],&key,i,4|(i<<8));
    FORMAT kf={32,24,1,256,256,keyboard_objects};
    CHECK(129,V1(keys,11,&kf)==0);
    CHECK(130,V2(keys,13,0,10)==0);
    CHECK(131,V0(keys,7)==0 && V2(keys,9,256,keyboard_state)==0 && keyboard_state[0x1e]==0x80);
    CHECK(132,V0(keys,8)==0 && V0(keys,2)==0);
    COM *mice=0;
    CHECK(155,V3(input,3,&mouse,&mice,0)==0 && mice);
    OBJECT_FORMAT mf[11];
    set_mapping(&mf[0],&x_axis,0,1);
    set_mapping(&mf[1],&y_axis,4,1|(1<<8));
    set_mapping(&mf[2],&z_axis,8,1|(2<<8));
    for(u32 i=0;i<8;i++) set_mapping(&mf[3+i],&button,12+i,0x80000004u|(i<<8));
    FORMAT mouse_format={32,24,2,20,11,mf};
    CHECK(156,V1(mice,11,&mouse_format)==0 && V2(mice,13,0,10)==0 && V0(mice,7)==0);
    CHECK(157,FixturePublish(9)==0 && V2(mice,9,20,mouse_state)==0);
    CHECK(158,(i32)at32(mouse_state,0)==8 && (i32)at32(mouse_state,4)==-3 && at32(mouse_state,8)==2);
    CHECK(159,mouse_state[12]==0x80 && mouse_state[13]==0 && mouse_state[14]==0x80);
    CHECK(160,V0(mice,8)==0 && V0(mice,2)==0);
    CHECK(161,FixturePublish(4)==0);
    visits=0;
    CHECK(162,V4(input,4,0,enum_device,0x4321,1)==0 && visits==3 && !same(&old_guid,&gamepad,16));
    CHECK(163,V1(input,5,&gamepad)==0 && V1(input,5,&old_guid)==1);
    CHECK(164,V3(input,3,&gamepad,&pad,0)==0 && pad);
    CHECK(165,V1(pad,11,&f)==0 && V2(pad,13,0,9)==0 && V0(pad,7)==0);
    CHECK(166,V0(pad,8)==0 && V0(pad,2)==0);
    CHECK(133,V0(input,2)==0);
    CHECK(134,DirectInput8Create(module,0x800,&input_a,&a,0)==0 && a);
    visits=0;
    CHECK(135,V4(a,4,0,enum_device_a,0x4321,1)==0 && visits==3);
    CHECK(136,V0(a,2)==0);
}

void entry(void) {
    hid_witness();
    dinput_witness();
    ExitProcess(0);
}
