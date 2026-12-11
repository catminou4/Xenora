// SPDX-License-Identifier: GPL-3.0-or-later
// Original guest. Slot numbers follow the public Windows WinRT ABI. IIDs are
// the public interface identifiers, including parameterized collection IIDs.
// No Windows SDK implementation or imports besides the declared ABI are used.
using U32 = unsigned int;
using U64 = unsigned long long;
using Hr = int;
using Bool = unsigned char;
using HString = void*;
struct Guid { U32 a; unsigned short b,c; unsigned char d[8]; };
struct Object { void** v; };
extern "C" __declspec(dllimport) Hr RoInitialize(U32);
extern "C" __declspec(dllimport) void RoUninitialize();
extern "C" __declspec(dllimport) Hr RoGetActivationFactory(HString,const Guid*,Object**);
extern "C" __declspec(dllimport) Hr RoActivateInstance(HString,Object**);
extern "C" __declspec(dllimport) Hr WindowsCreateString(const char16_t*,U32,HString*);
extern "C" __declspec(dllimport) Hr WindowsDeleteString(HString);
extern "C" __declspec(dllimport) const char16_t* WindowsGetStringRawBuffer(HString,U32*);
extern "C" __declspec(dllimport) void CoTaskMemFree(void*);
extern "C" __declspec(dllimport) void ExitProcess(U32);
extern "C" __declspec(dllimport) void InjectGamepad(U32);
extern "C" int _fltused = 0;

template<class... T> static Hr call(Object* obj, U32 slot, T... args) {
    return reinterpret_cast<Hr(*)(Object*,T...)>(obj->v[slot])(obj,args...);
}
static void check(bool ok,U32 code) { if (!ok) ExitProcess(code); }
static void good(Hr hr,U32 code) { check(hr == 0,code); }
static HString str(const char16_t* text) {
    U32 size=0; while (text[size]) ++size;
    HString value=nullptr; good(WindowsCreateString(text,size,&value),1); return value;
}
static bool equals(HString value,const char16_t* text) {
    U32 n=0; const auto* contents=WindowsGetStringRawBuffer(value,&n);
    for (U32 i=0;i<n;++i) if (!text[i] || text[i]!=contents[i]) return false;
    return !text[n];
}
static Object* factory(const char16_t* name,const Guid& iid,U32 code) {
    Object* result=nullptr; good(RoGetActivationFactory(str(name),&iid,&result),code); check(result,code); return result;
}
static Object* activate(const char16_t* name,U32 code) {
    Object* result=nullptr; good(RoActivateInstance(str(name),&result),code); check(result,code); return result;
}
static Object* qi(Object* object,const Guid& iid,U32 code) {
    Object* result=nullptr; good(call(object,0,&iid,&result),code); check(result,code); return result;
}
static Object* result(Object* operation,U32 code) {
    Object* value=nullptr; good(call(operation,8,&value),code); check(value,code); return value;
}

static constexpr Guid unknown={0,0,0,{0xc0,0,0,0,0,0,0,0x46}};
static constexpr Guid inspectable={0xaf86e2e0,0xb12d,0x4c6a,{0x9c,0x5a,0xd7,0xaa,0x65,0x10,0x1e,0x90}};
static constexpr Guid weak_source={0x00000038,0,0,{0xc0,0,0,0,0,0,0,0x46}};
static constexpr Guid property_statics={0x629bdbc8,0xd932,0x4ff4,{0x96,0xb9,0x8d,0x96,0xc5,0xc1,0xe8,0x58}};
static constexpr Guid property_value={0x4bd682dd,0x7554,0x40e9,{0x9a,0x9b,0x82,0x65,0x4e,0xde,0x7e,0x62}};
static constexpr Guid uri_factory={0x44a9796f,0x723e,0x4fdf,{0xa2,0x18,0x03,0x3e,0x75,0xb0,0xc0,0x84}};
static constexpr Guid app_statics={0x5612147b,0xe843,0x45e3,{0x94,0xd8,0x06,0x16,0x9e,0x3c,0x8e,0x17}};
static constexpr Guid json_value_statics={0x5f6b544a,0x2f53,0x48e1,{0x91,0xa3,0xf7,0x8b,0x50,0xa6,0x34,0x5c}};
static constexpr Guid json_value={0xa3219ecb,0xf0b3,0x4dcd,{0xbe,0xee,0x19,0xd4,0x8c,0xd3,0xed,0x1e}};
static constexpr Guid json_object_statics={0x2289f159,0x54de,0x45d8,{0xab,0xcc,0x22,0x60,0x3f,0xa0,0x66,0xa0}};
static constexpr Guid json_vector={0xd44662bc,0xdce3,0x59a8,{0x92,0x72,0x4b,0x21,0x0f,0x33,0x90,0x8b}};
static constexpr Guid file_io={0x887411eb,0x7f54,0x4732,{0xa5,0xf0,0x5e,0x43,0xe3,0xb8,0xc2,0xf5}};
static constexpr Guid writer_factory={0x338c67c2,0x8b84,0x4c2b,{0x9c,0x50,0x7b,0x87,0x67,0x84,0x7a,0x1f}};
static constexpr Guid output_stream={0x905a0fe6,0xbc53,0x11df,{0x8c,0x49,0x00,0x1e,0x4f,0xc6,0x86,0xda}};
static constexpr Guid buffer_access={0x905a0fef,0xbc53,0x11df,{0x8c,0x49,0x00,0x1e,0x4f,0xc6,0x86,0xda}};
static constexpr Guid decoder_view={0xb1f00d3b,0x1f06,0x5117,{0x93,0xea,0x2a,0x0d,0x79,0x11,0x67,0x01}};
static constexpr Guid reader_factory={0xd7527847,0x57da,0x4e15,{0x91,0x4c,0x06,0x80,0x66,0x99,0xa0,0x98}};
static constexpr Guid input_stream={0x905a0fe2,0xbc53,0x11df,{0x8c,0x49,0x00,0x1e,0x4f,0xc6,0x86,0xda}};
static constexpr Guid reader_statics={0x11fcbfc8,0xf93a,0x471b,{0xb1,0x21,0xf3,0x79,0xe3,0x49,0x31,0x3c}};
static constexpr Guid gamepad_interface={0xbc7bb43c,0x0a69,0x3903,{0x9e,0x9d,0xa5,0x0f,0x86,0xa4,0x5d,0xe5}};
static constexpr Guid gamepad_statics={0x8bbce529,0xd49c,0x39e9,{0x95,0x60,0xe4,0x7d,0xde,0x96,0xb7,0xc8}};
static constexpr Guid async_info={0x00000036,0,0,{0xc0,0,0,0,0,0,0,0x46}};
static constexpr Guid inspectable_map={0x1b0d3570,0x0877,0x5ec2,{0x8a,0x2c,0x3b,0x95,0x39,0x50,0x6a,0xca}};
static constexpr Guid inspectable_view={0xbb78502a,0xf79d,0x54fa,{0x92,0xc9,0x90,0xc5,0x03,0x9f,0xdf,0x7e}};
static constexpr Guid inspectable_iterable={0xfe2f3d47,0x5d47,0x5499,{0x83,0x74,0x43,0x0c,0x7c,0xda,0x02,0x04}};
static constexpr Guid inspectable_pair={0x09335560,0x6c6b,0x5a26,{0x93,0x48,0x97,0xb7,0x81,0x13,0x2b,0x20}};
static constexpr Guid storage_item={0x4207a996,0xca2f,0x42f7,{0xbd,0xe8,0x8b,0x10,0x45,0x7a,0x7f,0x30}};
static constexpr Guid observable_map={0x236aac9d,0xfb12,0x5c4d,{0xa4,0x1c,0x9e,0x44,0x5f,0xb4,0xd7,0xec}};

struct Delegate { void** v; U32 refs; U32 count; U32 adds; U32 releases; };
static Hr delegate_qi(Delegate* self,const Guid*,Delegate** out) { *out=self; ++self->refs; return 0; }
static U32 delegate_add(Delegate* self) { ++self->adds; return ++self->refs; }
static U32 delegate_release(Delegate* self) { ++self->releases; return --self->refs; }
static Hr complete(Delegate* self,Object* operation,U32 status) {
    check(status==1,101);
    check(result(operation,102)!=nullptr,102);
    ++self->count; return 0;
}
static Hr changed(Delegate* self,Object* sender,Object* args) {
    check(self->refs >= 2,131);
    U32 change=0;
    good(call(args,6,&change),103);
    const U32 changes[]={1,3,2,1,0};
    check(self->count<5 && change==changes[self->count],104);
    HString key=nullptr; good(call(args,7,&key),339);
    check(equals(key,change==0?u"":u"answer"),340); good(WindowsDeleteString(key),341);
    U32 count=0;
    Object* map=qi(sender,inspectable_map,105);
    good(call(map,7,&count),105);
    check(count==((change==1 || change==3)?1u:0u),105);
    call(map,2);
    ++self->count; return 0;
}
struct Reading { U64 timestamp; U32 buttons; U32 padding; double lt,rt,lx,ly,rx,ry; };
static_assert(sizeof(Reading)==64);
static Hr added(Delegate* self,Object*,Object* gamepad) {
    check(self->refs>=2,157);
    Reading reading;
    good(call(gamepad,8,&reading),106);
    check(reading.buttons==0x405 && reading.padding==0 && reading.lt==1.0 && reading.rt==128.0/255.0 && reading.lx==-1.0 && reading.ly==1.0 && reading.rx==16384.0/32767.0 && reading.ry==-0.5,107);
    ++self->count; return 0;
}
static Object* expected_removal=nullptr;
static Hr removed(Delegate* self,Object*,Object* gamepad) {
    check(self->refs>=2 && gamepad,158);
    Object* pad=qi(gamepad,gamepad_interface,159);
    Object* identity=qi(pad,unknown,160);
    check(identity==expected_removal,161);
    call(identity,2); call(pad,2);
    ++self->count; return 0;
}
#define DELEGATE(NAME,INVOKE) \
    void* NAME##_vtable[]={reinterpret_cast<void*>(delegate_qi),reinterpret_cast<void*>(delegate_add),reinterpret_cast<void*>(delegate_release),reinterpret_cast<void*>(INVOKE)}; \
    Delegate NAME={NAME##_vtable,1,0,0,0}

static bool same_guid(const Guid& x,const Guid& y) {
    if (x.a!=y.a || x.b!=y.b || x.c!=y.c) return false;
    for (U32 i=0;i<8;++i) if (x.d[i]!=y.d[i]) return false;
    return true;
}

// A real guest object, with all six IInspectable entries and no Xenora handle.
struct ExternalInspectable {
    Object object;
    U32 refs, adds, releases;
};
static U32 external_add(ExternalInspectable* self) {
    ++self->adds;
    return ++self->refs;
}
static U32 external_release(ExternalInspectable* self) {
    check(self->refs>0,234);
    ++self->releases;
    return --self->refs;
}
static Hr external_qi(ExternalInspectable* self,const Guid* iid,Object** out) {
    *out=nullptr;
    if (!same_guid(*iid,unknown) && !same_guid(*iid,inspectable)) return static_cast<Hr>(0x80004002u);
    *out=&self->object;
    external_add(self);
    return 0;
}
static Hr external_iids(ExternalInspectable*,U32* size,Guid** iids) {
    *size=0; *iids=nullptr; return 0;
}
static Hr external_class(ExternalInspectable*,HString* name) {
    *name=str(u"Xenora.Witness.Inspectable"); return 0;
}
static Hr external_trust(ExternalInspectable*,int* level) {
    *level=0; return 0;
}
static void external_property_map() {
    void* table[]={
        reinterpret_cast<void*>(external_qi),
        reinterpret_cast<void*>(external_add),
        reinterpret_cast<void*>(external_release),
        reinterpret_cast<void*>(external_iids),
        reinterpret_cast<void*>(external_class),
        reinterpret_cast<void*>(external_trust)
    };
    ExternalInspectable value={{table},1,0,0};
    Object* set=activate(u"Windows.Foundation.Collections.PropertySet",235);
    Object* map=qi(set,inspectable_map,236);
    HString name=str(u"external");
    Bool replaced=1;
    good(call(map,10,name,&value.object,&replaced),237);
    check(!replaced && value.refs>=2,238);
    Object* found=nullptr;
    good(call(map,6,name,&found),239);
    check(found==&value.object,240);
    HString class_name=nullptr;
    good(call(found,4,&class_name),241);
    check(equals(class_name,u"Xenora.Witness.Inspectable"),242);
    good(WindowsDeleteString(class_name),243);
    call(found,2);

    Object* raw_view=nullptr; good(call(map,9,&raw_view),244);
    Object* view=qi(raw_view,inspectable_view,245);
    U32 count=0; good(call(view,7,&count),246); check(count==1,247);
    found=nullptr; good(call(view,6,name,&found),248);
    check(found==&value.object,249); call(found,2);
    Object* iterable=qi(view,inspectable_iterable,250);
    Object* iterator=nullptr; good(call(iterable,6,&iterator),251);
    Bool has=0; good(call(iterator,7,&has),252); check(has,253);
    Object* raw_pair=nullptr; good(call(iterator,6,&raw_pair),254);
    Object* pair=qi(raw_pair,inspectable_pair,255);
    HString key=nullptr; good(call(pair,6,&key),256); check(equals(key,u"external"),257);
    good(WindowsDeleteString(key),258);
    found=nullptr; good(call(pair,7,&found),259);
    check(found==&value.object,260); call(found,2);
    good(call(iterator,8,&has),261); check(!has,262);
    call(pair,2); call(raw_pair,2); call(iterator,2); call(iterable,2);
    call(view,2); call(raw_view,2);
    good(call(map,11,name),263);
    found=nullptr; check(call(map,6,name,&found)<0 && !found,264);
    call(map,2); call(set,2); good(WindowsDeleteString(name),265);
    check(value.refs==1 && value.adds==value.releases && value.adds>=1,266);
    check(call(&value.object,2)==0,267);
}

static void replacement_and_encoding(Object* local,Object* io) {
    Object* item=qi(local,storage_item,268);
    HString path=nullptr; good(call(item,12,&path),269);
    U32 length=0; const auto* raw=WindowsGetStringRawBuffer(path,&length);
    check(raw && length>=3 && (raw[0]==u'C'||raw[0]==u'c') && raw[1]==u':' && raw[2]==u'\\',270);
    good(WindowsDeleteString(path),271); call(item,2);

    HString folder_name=str(u"replace-target");
    HString old_name=str(u"old.txt");
    Object* op=nullptr; good(call(local,9,folder_name,2,&op),272);
    Object* folder=result(op,273); call(op,2);
    good(call(folder,7,old_name,2,&op),274);
    Object* old=result(op,275); call(op,2); call(old,2);
    good(call(folder,13,&op),276);
    Object* files=result(op,277); call(op,2);
    U32 count=0; good(call(files,7,&count),278); check(count==1,279); call(files,2);
    call(folder,2);
    good(call(local,9,folder_name,1,&op),280);
    Object* replacement=result(op,281); call(op,2);
    good(call(replacement,13,&op),282);
    files=result(op,283); call(op,2);
    good(call(files,7,&count),284); check(count==0,285); call(files,2);
    Object* missing=nullptr;
    op=nullptr; Hr hr=call(replacement,10,old_name,&op);
    if (hr==0) {
        check(op && call(op,8,&missing)<0 && !missing,286);
        call(op,2);
    } else check(hr<0,286);
    good(WindowsDeleteString(old_name),287); good(WindowsDeleteString(folder_name),288);

    HString filename=str(u"utf16.txt");
    good(call(replacement,7,filename,1,&op),289);
    Object* utf_file=result(op,290); call(op,2);
    good(WindowsDeleteString(filename),291); call(replacement,2);
    const char16_t* expected=u"A\U0001f642\u03a9";
    HString text=str(expected);
    const unsigned char le[]={0xff,0xfe,0x41,0,0x3d,0xd8,0x42,0xde,0xa9,0x03};
    const unsigned char be[]={0xfe,0xff,0,0x41,0xd8,0x3d,0xde,0x42,0x03,0xa9};
    // UnicodeEncoding: UTF16LE=1, UTF16BE=2. Check explicit and automatic reads.
    for (U32 encoding=1;encoding<=2;++encoding) {
        good(call(io,9,utf_file,text,encoding,&op),292); good(call(op,8),293); call(op,2);
        good(call(io,18,utf_file,&op),294);
        Object* buffer=result(op,295); call(op,2);
        U32 bytes_count=0; good(call(buffer,7,&bytes_count),296);
        check(bytes_count==sizeof(le),297);
        Object* access=qi(buffer,buffer_access,298);
        unsigned char* bytes=nullptr; good(call(access,3,&bytes),299); check(bytes!=nullptr,300);
        const unsigned char* expected_bytes=encoding==1?le:be;
        for (U32 i=0;i<bytes_count;++i) check(bytes[i]==expected_bytes[i],301);
        call(access,2); call(buffer,2);
        HString decoded=nullptr; good(call(io,7,utf_file,encoding,&op),302);
        good(call(op,8,&decoded),303); check(equals(decoded,expected),304);
        good(WindowsDeleteString(decoded),305); call(op,2);
        good(call(io,6,utf_file,&op),306);
        good(call(op,8,&decoded),307); check(equals(decoded,expected),308);
        good(WindowsDeleteString(decoded),309); call(op,2);
    }
    good(WindowsDeleteString(text),310); call(utf_file,2);
}

extern "C" void entry() {
    good(RoInitialize(1),2);
    external_property_map();
    Object* props=factory(u"Windows.Foundation.PropertyValue",property_statics,3);
    Object* boxed=nullptr;
    good(call(props,10,42,&boxed),4);
    Object* number=qi(boxed,property_value,5);
    U32 type=0; int integer=0;
    good(call(number,6,&type),6); check(type==4,7);
    good(call(number,11,&integer),8); check(integer==42,9);
    HString class_name=nullptr; U32 iid_count=0; Guid* ids=nullptr;
    good(call(number,4,&class_name),10);
    check(equals(class_name,u"Windows.Foundation.PropertyValue"),11);
    good(call(number,3,&iid_count,&ids),12); check(iid_count>0 && ids,13);
    CoTaskMemFree(ids);
    Object* source=qi(number,weak_source,14); Object* weak=nullptr;
    good(call(source,3,&weak),15);
    Object* resolved=nullptr;
    good(call(weak,3,&inspectable,&resolved),16); check(resolved!=nullptr,17);
    call(resolved,2); call(source,2); call(number,2); check(call(boxed,2)==0,18);
    resolved=reinterpret_cast<Object*>(1);
    good(call(weak,3,&inspectable,&resolved),19); check(!resolved,20); call(weak,2);

    Object* scalar=nullptr;
    good(call(props,15,-12.625,&scalar),162);
    Object* scalar_value=qi(scalar,property_value,163);
    good(call(scalar_value,6,&type),164); check(type==9,165);
    Bool numeric_scalar=0; good(call(scalar_value,7,&numeric_scalar),166); check(numeric_scalar,167);
    double floating=0; good(call(scalar_value,16,&floating),168); check(floating==-12.625,169);
    call(scalar_value,2); call(scalar,2);

    int integers[]={-2147483647,0,42};
    Object* arraybox=nullptr; good(call(props,29,3u,integers,&arraybox),170);
    integers[0]=999;
    Object* arrayproperty=qi(arraybox,property_value,171);
    good(call(arrayproperty,6,&type),172); check(type==1028,173);
    U32 count=0; int* integer_result=nullptr;
    good(call(arrayproperty,29,&count,&integer_result),174);
    check(count==3 && integer_result && integer_result[0]==-2147483647
        && integer_result[1]==0 && integer_result[2]==42,175);
    CoTaskMemFree(integer_result); call(arrayproperty,2); call(arraybox,2);

    HString strings[]={str(u"alpha"),str(u"βeta"),str(u"")};
    good(call(props,37,3u,strings,&arraybox),176);
    for (HString x:strings) good(WindowsDeleteString(x),177);
    arrayproperty=qi(arraybox,property_value,178);
    good(call(arrayproperty,6,&type),179); check(type==1036,180);
    HString* string_result=nullptr; count=0;
    good(call(arrayproperty,37,&count,&string_result),181);
    check(count==3 && string_result && equals(string_result[0],u"alpha")
        && equals(string_result[1],u"βeta") && equals(string_result[2],u""),182);
    for (U32 i=0;i<count;++i) good(WindowsDeleteString(string_result[i]),183);
    CoTaskMemFree(string_result); call(arrayproperty,2); call(arraybox,2);

    good(call(props,10,42,&boxed),21);
    Object* set=activate(u"Windows.Foundation.Collections.PropertySet",22);
    Object* map=qi(set,inspectable_map,23);
    Object* observable=qi(set,observable_map,24);
    DELEGATE(notification,changed);
    U64 token=0; good(call(observable,6,&notification,&token),25);
    check(notification.refs==2 && notification.adds>=1,132);
    Bool replaced=1;
    good(call(map,10,str(u"answer"),boxed,&replaced),26);
    check(!replaced && notification.count==1,27);
    check(notification.refs==2 && notification.adds==notification.releases+1,133);
    Object* stored=nullptr; good(call(map,6,str(u"answer"),&stored),29);
    number=qi(stored,property_value,30);
    good(call(number,11,&integer),31); check(integer==42,32);
    good(call(map,10,str(u"answer"),boxed,&replaced),342);
    check(replaced && notification.count==2,343);
    good(call(map,11,str(u"answer")),344); check(notification.count==3,345);
    good(call(map,10,str(u"answer"),boxed,&replaced),346); check(!replaced && notification.count==4,347);
    good(call(map,12),348); check(notification.count==5,349);
    good(call(observable,7,token),28);
    check(notification.refs==1 && notification.adds==notification.releases,134);
    // Caller-owned result remains valid after the collection releases its reference.
    good(call(number,11,&integer),350); check(integer==42,351);
    call(number,2); call(stored,2);

    Object* uf=factory(u"Windows.Foundation.Uri",uri_factory,33);
    Object* uri=nullptr; good(call(uf,6,str(u"https://example.org/a/../b?q=hello+world"),&uri),34);
    HString host=nullptr, decoded=nullptr; int port=0;
    good(call(uri,11,&host),35); check(equals(host,u"example.org"),36);
    good(call(uri,19,&port),37); check(port==443,38);
    Object* query=nullptr; good(call(uri,15,&query),39);
    good(call(query,6,str(u"q"),&decoded),40); check(equals(decoded,u"hello world"),41);
    Object* queryview=qi(query,decoder_view,135);
    U32 pairs=0; good(call(queryview,7,&pairs),136); check(pairs==1,137);
    Object* pair=nullptr; good(call(queryview,6,0u,&pair),138);
    HString key=nullptr; good(call(pair,6,&key),139); check(equals(key,u"q"),140);
    good(call(pair,7,&decoded),141); check(equals(decoded,u"hello world"),142);

    Object* appfactory=factory(u"Windows.Storage.ApplicationData",app_statics,42);
    Object* app=nullptr; good(call(appfactory,6,&app),43);
    // Separate Current and LocalSettings acquisitions must address the same settings.
    Object* settings=nullptr; good(call(app,10,&settings),184);
    Object* settings_values=nullptr; good(call(settings,8,&settings_values),185);
    Object* first_map=qi(settings_values,inspectable_map,186);
    HString k=str(u"persisted-answer");
    good(call(first_map,10,k,boxed,&replaced),187); check(!replaced,188);
    call(first_map,2); call(settings_values,2); call(settings,2); call(app,2);
    app=nullptr; good(call(appfactory,6,&app),189);
    good(call(app,10,&settings),190);
    good(call(settings,8,&settings_values),191);
    Object* second_map=qi(settings_values,inspectable_map,192);
    stored=nullptr; good(call(second_map,6,k,&stored),193);
    number=qi(stored,property_value,194);
    good(call(number,11,&integer),195); check(integer==42,196);
    call(number,2); call(stored,2); call(second_map,2);
    call(settings_values,2); call(settings,2); good(WindowsDeleteString(k),197);

    Object* folder=nullptr; good(call(app,12,&folder),44);
    Object* operation=nullptr; good(call(folder,9,str(u"config"),2,&operation),45);
    Object* config=result(operation,46); call(config,2);
    good(call(folder,7,str(u"config\\profile.json"),1,&operation),47);
    Object* info=qi(operation,async_info,48);
    U32 status=0; good(call(info,7,&status),49); check(status==1,50);
    DELEGATE(completion,complete);
    good(call(operation,6,&completion),51); check(completion.count==1,52);
    Object* file=result(operation,53);
    good(call(info,10),352);
    check(completion.refs==1 && completion.adds==completion.releases,353);
    check(static_cast<U32>(call(info,7,&status))==0x80000013,354);
    call(info,2); call(operation,2);
    operation=nullptr;
    Hr traversal=call(folder,7,str(u"..\\outside.json"),1,&operation);
    if (traversal==0) {
        Object* denied=nullptr;
        check(operation && call(operation,8,&denied)<0 && !denied,54);
    } else check(traversal<0,54);

    Object* object=activate(u"Windows.Data.Json.JsonObject",55);
    Object* array=activate(u"Windows.Data.Json.JsonArray",56);
    Object* values=factory(u"Windows.Data.Json.JsonValue",json_value_statics,57);
    Object* boolean=nullptr; good(call(values,8,static_cast<Bool>(1),&boolean),58);
    Object* numeric=nullptr; good(call(values,9,42.0,&numeric),59);
    Object* vector=qi(array,json_vector,60); good(call(vector,13,numeric),61);
    Object* arrayval=qi(array,json_value,62);
    good(call(object,7,str(u"numbers"),arrayval),63);
    good(call(object,7,str(u"ready"),boolean),64);
    Object* objectval=qi(object,json_value,65);
    HString serialized=nullptr; good(call(objectval,7,&serialized),66);

    Object* stream=activate(u"Windows.Storage.Streams.InMemoryRandomAccessStream",67);
    Object* output=qi(stream,output_stream,68);
    Object* wf=factory(u"Windows.Storage.Streams.DataWriter",writer_factory,69);
    Object* writer=nullptr; good(call(wf,6,output,&writer),70);
    good(call(writer,10,1),71); good(call(writer,18,0x01020304),72);
    Object* buffer=nullptr; good(call(writer,31,&buffer),73);
    unsigned char* bytes=nullptr; Object* access=qi(buffer,buffer_access,74);
    good(call(access,3,&bytes),75); check(bytes[0]==1 && bytes[3]==4,76);
    Object* rf=factory(u"Windows.Storage.Streams.DataReader",reader_statics,77);
    Object* reader=nullptr; good(call(rf,6,buffer,&reader),78);
    good(call(reader,10,1),79);
    integer=0; good(call(reader,19,&integer),80); check(integer==0x01020304,81);
    check(static_cast<U32>(call(reader,19,&integer))==0x8000000b,82);
    good(call(writer,10,0),83); good(call(writer,18,0x01020304),84);
    good(call(writer,31,&buffer),85);
    access=qi(buffer,buffer_access,86); good(call(access,3,&bytes),87);
    check(bytes[0]==4 && bytes[3]==1,88);
    U32 written=0; good(call(writer,27,serialized,&written),89); check(written>0,90);
    good(call(writer,29,&operation),91);
    U32 stored_bytes=0; good(call(operation,8,&stored_bytes),143); check(stored_bytes==written,144);
    U64 stream_size=0; good(call(stream,6,&stream_size),145); check(stream_size==written,146);
    good(call(stream,11,0ull),147);
    Object* input=qi(stream,input_stream,148);
    Object* readerfactory=factory(u"Windows.Storage.Streams.DataReader",reader_factory,149);
    good(call(readerfactory,6,input,&reader),150);
    good(call(reader,29,written,&operation),151);
    U32 loaded=0; good(call(operation,8,&loaded),152); check(loaded==written,153);
    U32 remaining=0; good(call(reader,6,&remaining),154); check(remaining==written,155);
    good(call(reader,30,&buffer),156);
    good(call(stream,11,0ull),198);
    Object* canceled_reader=nullptr;
    good(call(readerfactory,6,input,&canceled_reader),199);
    Object* pending=nullptr; good(call(canceled_reader,29,written,&pending),200);
    Object* pending_info=qi(pending,async_info,201);
    status=99; good(call(pending_info,7,&status),202); check(status==0,203);
    good(call(pending_info,9),204);
    status=99; good(call(pending_info,7,&status),205); check(status==2,206);
    Hr async_error=0; good(call(pending_info,8,&async_error),207);
    check(static_cast<U32>(async_error)==0x80004004,208);
    U32 canceled_count=0; check(static_cast<U32>(call(pending,8,&canceled_count))==0x80004004,209);
    remaining=99; good(call(canceled_reader,6,&remaining),210); check(remaining==0,211);
    U64 stream_position=99; good(call(stream,10,&stream_position),212); check(stream_position==0,213);
    call(pending_info,2); call(pending,2);
    // A status-only caller observes Started once and then drives completion.
    good(call(canceled_reader,29,4u,&pending),321);
    pending_info=qi(pending,async_info,322);
    good(call(pending_info,7,&status),323); check(status==0,324);
    good(call(pending_info,7,&status),325); check(status==1,326);
    good(call(pending,8,&canceled_count),327); check(canceled_count==4,328);
    good(call(canceled_reader,6,&remaining),329); check(remaining==4,330);
    good(call(stream,10,&stream_position),331); check(stream_position==4,332);
    call(pending_info,2); call(pending,2); call(canceled_reader,2);
    Object* io=factory(u"Windows.Storage.FileIO",file_io,92);
    good(call(io,19,file,buffer,&operation),93); good(call(operation,8),94);
    good(call(io,6,file,&operation),95);
    HString reloaded=nullptr; good(call(operation,8,&reloaded),96);
    check(equals(reloaded,WindowsGetStringRawBuffer(serialized,&written)),97);
    Object* parser=factory(u"Windows.Data.Json.JsonObject",json_object_statics,98);
    Object* parsed=nullptr; good(call(parser,6,reloaded,&parsed),99);
    Bool ready=0; good(call(parsed,12,str(u"ready"),&ready),110); check(ready,111);
    Object* parsed_array=nullptr; good(call(parsed,9,str(u"numbers"),&parsed_array),112);
    double parsed_number=0; good(call(parsed_array,9,0u,&parsed_number),113);
    check(parsed_number==42.0,114);
    Bool valid=1; good(call(parser,7,str(u"{broken"),&parsed,&valid),115); check(!valid,116);
    check(call(parser,6,str(u"{broken"),&parsed)<0,117);
    replacement_and_encoding(folder,io);

    const Guid public_buffer_factory={0x71af914d,0xc10f,0x484b,{0xbc,0x50,0x14,0xbc,0x62,0x3b,0x3a,0x27}};
    const Guid public_buffer={0x905a0fe0,0xbc53,0x11df,{0x8c,0x49,0,0x1e,0x4f,0xc6,0x86,0xda}};
    const Guid af_iid={0x35,0,0,{0xc0,0,0,0,0,0,0,0x46}};
    Object* legacy_activation=factory(u"Windows.Storage.Streams.Buffer",af_iid,333);
    // The legacy factory IID is the SDK's real IBuffer IID, retained only on the legacy activation profile.
    Object* legacy_factory=qi(legacy_activation,public_buffer,334);
    Object* sdk_view=qi(legacy_activation,public_buffer_factory,335);
    check(sdk_view!=legacy_factory,336);
    Object* legacy_again=qi(legacy_activation,public_buffer,337); check(legacy_again==legacy_factory,338);
    call(legacy_again,2); call(sdk_view,2); call(legacy_factory,2); call(legacy_activation,2);
    Object* bf=factory(u"Windows.Storage.Streams.Buffer",public_buffer_factory,310);
    Object* pb=nullptr; good(call(bf,6,8u,&pb),311);
    Object* actual=qi(pb,public_buffer,312);
    U32 public_count=0; Guid* public_ids=nullptr;
    good(call(actual,3,&public_count,&public_ids),319);
    check(public_count==1 && public_ids && same_guid(public_ids[0],public_buffer),320);
    CoTaskMemFree(public_ids);
    U32 cap=0; good(call(actual,6,&cap),313); check(cap==8,314);
    Object* ba=qi(actual,buffer_access,315);
    unsigned char* bb=nullptr; good(call(ba,3,&bb),316); check(bb!=nullptr,317);
    bb[0]=0x57; good(call(actual,8,1u),318);
    Object* bw_source=qi(actual,weak_source,355);
    Object* bw=nullptr; good(call(bw_source,3,&bw),356);
    Object* live_buffer=nullptr; good(call(bw,3,&public_buffer,&live_buffer),357);
    check(live_buffer==actual,358); call(live_buffer,2);
    call(bw_source,2); call(ba,2); call(actual,2); check(call(pb,2)==0,359);
    live_buffer=reinterpret_cast<Object*>(1); good(call(bw,3,&public_buffer,&live_buffer),360);
    check(!live_buffer,361); call(bw,2); call(bf,2);

    Object* games=factory(u"Windows.Gaming.Input.Gamepad",gamepad_statics,118);
    DELEGATE(hotplug,added); good(call(games,6,&hotplug,&token),119);
    U64 removed_token=0;
    DELEGATE(disconnect,removed); good(call(games,8,&disconnect,&removed_token),214);
    check(hotplug.refs==2 && disconnect.refs==2,215);
    Object* gamepads=nullptr; good(call(games,10,&gamepads),120);
    U32 size=99; good(call(gamepads,7,&size),121); check(size==0 && hotplug.count==0 && disconnect.count==0,122);
    InjectGamepad(1);
    good(call(games,10,&gamepads),123);
    good(call(gamepads,7,&size),124); check(size==1 && hotplug.count==1 && disconnect.count==0,125);
    Object* gamepad=nullptr; good(call(gamepads,6,0u,&gamepad),126);
    Reading reading; good(call(gamepad,8,&reading),127); check(reading.buttons==0x405 && reading.lt==1.0 && reading.rt==128.0/255.0 && reading.lx==-1.0 && reading.ly==1.0 && reading.rx==16384.0/32767.0 && reading.ry==-0.5,128);
    expected_removal=qi(gamepad,unknown,216);
    // Repeated polling and reapplying the same host snapshot are not arrivals.
    InjectGamepad(1);
    good(call(games,10,&gamepads),217);
    good(call(gamepads,7,&size),218);
    check(size==1 && hotplug.count==1 && disconnect.count==0,219);
    InjectGamepad(0);
    good(call(games,10,&gamepads),220);
    good(call(gamepads,7,&size),221);
    check(size==0 && hotplug.count==1 && disconnect.count==1,222);
    InjectGamepad(0);
    good(call(games,10,&gamepads),223);
    good(call(gamepads,7,&size),224);
    check(size==0 && hotplug.count==1 && disconnect.count==1,225);
    call(expected_removal,2);
    good(call(games,7,token),129);
    good(call(games,9,removed_token),226);
    check(hotplug.refs==1 && hotplug.adds==hotplug.releases
        && disconnect.refs==1 && disconnect.adds==disconnect.releases,227);
    InjectGamepad(1);
    good(call(games,10,&gamepads),228);
    good(call(gamepads,7,&size),229); check(size==1,230);
    InjectGamepad(0);
    good(call(games,10,&gamepads),231);
    good(call(gamepads,7,&size),232);
    check(size==0 && hotplug.count==1 && disconnect.count==1,233);
    Object* missing=nullptr;
    check(static_cast<U32>(RoActivateInstance(str(u"Xenora.Unknown.WinRT"),&missing))==0x80040154,130);
    RoUninitialize(); ExitProcess(0);
}
