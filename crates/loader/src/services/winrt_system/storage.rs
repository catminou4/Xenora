// SPDX-License-Identifier: GPL-3.0-or-later
//! Storage over the bounded synthetic drive. ABI declarations checked against
//! public Windows Storage metadata (Microsoft windows-rs).
use super::*;
use crate::services::{ObjectState, files::DriveEntry};
use std::sync::Arc;

const ACCESS: i32 = 0x80070005u32 as i32;
const MISSING: i32 = 0x80070003u32 as i32;
const EXISTS: i32 = 0x800700b7u32 as i32;
const FILE_SIG: &str = "rc(Windows.Storage.StorageFile;{fa3f6186-4214-428c-a64c-14c9ac7315ea})";
const FOLDER_SIG: &str = "rc(Windows.Storage.StorageFolder;{72d1cb78-b3ef-4f75-a80b-6fd9dae2944b})";
const FILES_SIG: &str = "pinterface({bbe1fa4c-b0e3-4583-baef-1f1b2e483e56};rc(Windows.Storage.StorageFile;{fa3f6186-4214-428c-a64c-14c9ac7315ea}))";
const BUFFER_SIG: &str = "{905a0fe0-bc53-11df-8c49-001e4fc686da}";
const STREAM_SIG: &str = "{905a0fe1-bc53-11df-8c49-001e4fc686da}";
const LIMIT: usize = 16 * 1024 * 1024;

#[derive(Clone)]
struct Item {
    key: String,
    folder: bool,
}
#[derive(Clone, Copy)]
struct AppData {
    settings: u64,
}
#[derive(Clone, Copy)]
struct Container {
    values: u64,
}

// Reject traversal, alternate device/UNC roots, streams, invalid names,
// and symlinks before calling the existing drive grammar.
fn path(objects: &ObjectState, name: &str, parent: Option<&str>) -> Result<String, i32> {
    let name = name.replace('/', "\\");
    let (drive, rest) = if let Some(parent) = parent {
        if name.starts_with('\\') || name.contains(':') {
            return Err(ACCESS);
        }
        (
            if parent.starts_with("p:\\") { "p" } else { "c" },
            name.as_str(),
        )
    } else if let Some(rest) = name
        .strip_prefix("C:\\")
        .or_else(|| name.strip_prefix("c:\\"))
    {
        ("c", rest)
    } else if let Some(rest) = name
        .strip_prefix("P:\\")
        .or_else(|| name.strip_prefix("p:\\"))
    {
        ("p", rest)
    } else {
        return Err(ACCESS);
    };
    if rest.contains(':')
        || rest.split('\\').any(|part| {
            part == ".."
                || part == "."
                || part.chars().any(char::is_control)
                || part.contains(['\0', '<', '>', '"', '|', '?', '*'])
                || part.ends_with(['.', ' '])
        })
    {
        return Err(ACCESS);
    }
    if rest.len() > 4096 || parent.is_some() && rest.is_empty() {
        return Err(E_INVALIDARG);
    }
    let mut key = parent.map(str::to_owned).unwrap_or_else(|| {
        if drive == "p" {
            "p:\\".into()
        } else {
            String::new()
        }
    });
    if let Some(parent) = parent
        && entry(objects, parent)? != DriveEntry::Directory
    {
        return Err(MISSING);
    }
    if drive == "p" && objects.package.is_none() {
        return Err(MISSING);
    }
    for part in rest.split('\\').filter(|p| !p.is_empty()) {
        if !key.is_empty() && !key.ends_with('\\') {
            key.push('\\');
        }
        key.push_str(
            if drive == "p" {
                part.to_owned()
            } else {
                part.to_lowercase()
            }
            .as_str(),
        );
        let folded = part.to_lowercase();
        let device = folded.split('.').next().unwrap_or("");
        if matches!(device, "con" | "prn" | "aux" | "nul")
            || ((device.starts_with("com") || device.starts_with("lpt"))
                && device.len() == 4
                && device.as_bytes()[3].is_ascii_digit())
        {
            return Err(ACCESS);
        }
    }
    entry(objects, &key)?;
    Ok(key)
}

pub(super) fn entry(objects: &ObjectState, key: &str) -> Result<DriveEntry, i32> {
    objects
        .drive_winrt_entry(key)
        .map_err(|code| (0x80070000 | code) as i32)
}
pub(super) fn require_file(objects: &ObjectState, key: &str) -> Result<(), i32> {
    if entry(objects, key)? == DriveEntry::File {
        Ok(())
    } else {
        Err(MISSING)
    }
}

fn item(state: &ServicesState, address: u64) -> Result<Item, i32> {
    lock(state)
        .get::<Item>(address)
        .cloned()
        .ok_or(E_INVALIDARG)
}
fn create_item(
    state: &ServicesState,
    memory: &mut GuestMemory,
    key: String,
    folder: bool,
) -> Result<u64, i32> {
    let interfaces = if folder {
        &[FOLDER, ITEM][..]
    } else {
        &[FILE, ITEM][..]
    };
    create(
        state,
        memory,
        if folder {
            "Windows.Storage.StorageFolder"
        } else {
            "Windows.Storage.StorageFile"
        },
        interfaces,
        Item { key, folder },
    )
}
fn complete(
    state: &ServicesState,
    memory: &mut GuestMemory,
    out: u64,
    sig: &str,
    result: Result<AsyncResult, i32>,
) -> Result<i32, ExitReason> {
    let op = async_operation(
        state,
        memory,
        sig,
        result.unwrap_or_else(AsyncResult::Error),
    );
    out_result(memory, out, op)
}
fn action(
    state: &ServicesState,
    memory: &mut GuestMemory,
    out: u64,
    result: Result<(), i32>,
) -> Result<i32, ExitReason> {
    let op = async_action(state, memory, result);
    out_result(memory, out, op)
}
fn out_result(
    memory: &mut GuestMemory,
    out: u64,
    result: Result<u64, i32>,
) -> Result<i32, ExitReason> {
    match result {
        Ok(v) => write_out(memory, out, v),
        Err(e) => Ok(e),
    }
}
fn text_out(
    state: &ServicesState,
    memory: &mut GuestMemory,
    out: u64,
    text: &str,
) -> Result<i32, ExitReason> {
    let result = hstring(state, memory, text);
    out_result(memory, out, result)
}
macro_rules! method { ($name:ident,$s:ident,$a:ident,$m:ident,$body:block) => { fn $name($s:&Arc<ServicesState>,$a:&Win64Args,_cpu:&mut CpuState,$m:&mut GuestMemory)->Result<i32,ExitReason>$body }; }
macro_rules! hr {
    ($value:expr) => {
        match $value {
            Ok(v) => v,
            Err(e) => return Ok(e),
        }
    };
}
fn unsupported(
    _: &Arc<ServicesState>,
    _: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> Result<i32, ExitReason> {
    Ok(0x80004001u32 as i32)
}

method!(get_name, s, a, m, {
    let i = hr!(item(s, a.rcx));
    text_out(s, m, a.rdx, i.key.rsplit('\\').next().unwrap_or(""))
});
method!(get_path, s, a, m, {
    let i = hr!(item(s, a.rcx));
    let path = if i.key.starts_with("p:\\") {
        format!("P:\\{}", &i.key[3..])
    } else {
        format!("C:\\{}", i.key)
    };
    text_out(s, m, a.rdx, &path)
});
method!(file_type, s, a, m, {
    let i = hr!(item(s, a.rcx));
    let name = i.key.rsplit('\\').next().unwrap_or("");
    let ext = name.rfind('.').map_or("", |index| &name[index..]);
    text_out(s, m, a.rdx, ext)
});
method!(delete_item, s, a, m, {
    let i = hr!(item(s, a.rcx));
    let ok = {
        let mut o = s.objects.lock().expect("drive");
        match entry(&o, &i.key) {
            Ok(DriveEntry::Directory) if i.folder => o.drive_rmdir(&i.key).is_ok(),
            Ok(DriveEntry::File) if !i.folder => o.drive_remove(&i.key),
            _ => false,
        }
    };
    action(s, m, a.rdx, if ok { Ok(()) } else { Err(ACCESS) })
});
method!(delete_option, s, a, m, {
    let i = hr!(item(s, a.rcx));
    let ok = {
        let mut o = s.objects.lock().expect("drive");
        match entry(&o, &i.key) {
            Ok(DriveEntry::Directory) if i.folder => o.drive_rmdir(&i.key).is_ok(),
            Ok(DriveEntry::File) if !i.folder => o.drive_remove(&i.key),
            _ => false,
        }
    };
    action(s, m, a.r8, if ok { Ok(()) } else { Err(ACCESS) })
});
fn resolve_item(
    s: &ServicesState,
    m: &mut GuestMemory,
    name: u64,
    parent: Option<&str>,
    folder: bool,
    collision: Option<u32>,
) -> Result<u64, i32> {
    let name = string(s, m, name)?;
    let mut o = s.objects.lock().expect("drive");
    let key = path(&o, &name, parent)?;
    let expected = if folder {
        DriveEntry::Directory
    } else {
        DriveEntry::File
    };
    let mut key = key;
    if let Some(option) = collision {
        if option > 3 {
            return Err(E_INVALIDARG);
        }
        if option == 0 && entry(&o, &key)? == expected {
            let base = key.clone();
            for n in 2..=1024 {
                let candidate = format!("{base} ({n})");
                if matches!(entry(&o, &candidate)?, DriveEntry::Missing { parent: true }) {
                    key = candidate;
                    break;
                }
            }
        }
        match entry(&o, &key)? {
            DriveEntry::Missing { parent: true } => {
                if !(if folder {
                    o.drive_create_dir(&key)
                } else {
                    o.drive_create(&key)
                }) {
                    return Err(ACCESS);
                }
            }
            v if v == expected && option == 3 => {}
            v if v == expected && option == 1 && folder => {
                o.drive_winrt_replace_folder(&key)
                    .map_err(|code| (0x80070000 | code) as i32)?;
            }
            v if v == expected && option == 1 && !folder => {
                if !o.drive_truncate(&key) {
                    return Err(ACCESS);
                }
            }
            _ => return Err(EXISTS),
        }
    } else if entry(&o, &key)? != expected {
        return Err(MISSING);
    }
    drop(o);
    create_item(s, m, key, folder)
}
fn folder_operation(
    s: &ServicesState,
    a: &Win64Args,
    m: &mut GuestMemory,
    folder: bool,
    collision: Option<u32>,
    out: u64,
    absolute: bool,
) -> Result<i32, ExitReason> {
    let root = if absolute {
        None
    } else {
        Some(hr!(item(s, a.rcx)).key)
    };
    let r = resolve_item(s, m, a.rdx, root.as_deref(), folder, collision).map(AsyncResult::Object);
    complete(s, m, out, if folder { FOLDER_SIG } else { FILE_SIG }, r)
}
method!(new_file, s, a, m, {
    folder_operation(s, a, m, false, Some(2), a.r8, false)
});
method!(new_file_opt, s, a, m, {
    folder_operation(s, a, m, false, Some(a.r8 as u32), a.r9, false)
});
method!(new_folder, s, a, m, {
    folder_operation(s, a, m, true, Some(2), a.r8, false)
});
method!(new_folder_opt, s, a, m, {
    folder_operation(s, a, m, true, Some(a.r8 as u32), a.r9, false)
});
method!(get_file, s, a, m, {
    folder_operation(s, a, m, false, None, a.r8, false)
});
method!(get_folder, s, a, m, {
    folder_operation(s, a, m, true, None, a.r8, false)
});
method!(file_from_path, s, a, m, {
    folder_operation(s, a, m, false, None, a.r8, true)
});
method!(folder_from_path, s, a, m, {
    folder_operation(s, a, m, true, None, a.r8, true)
});
method!(files, s, a, m, {
    let i = hr!(item(s, a.rcx));
    let keys = {
        let o = s.objects.lock().expect("drive");
        if entry(&o, &i.key) != Ok(DriveEntry::Directory) {
            Err(5)
        } else {
            o.drive_child_files(&i.key)
        }
    };
    let keys = match keys {
        Ok(keys) => keys,
        Err(code) => return complete(s, m, a.rdx, FILES_SIG, Err((0x80070000 | code) as i32)),
    };
    let mut values = Vec::with_capacity(keys.len());
    for key in keys {
        match create_item(s, m, key, false) {
            Ok(value) => values.push(value),
            Err(error) => {
                for value in values {
                    release(s, m, value)?;
                }
                return complete(s, m, a.rdx, FILES_SIG, Err(error));
            }
        }
    }
    let result = vector_view(s, m, FILE_SIG, values).map(AsyncResult::Object);
    complete(s, m, a.rdx, FILES_SIG, result)
});
method!(open_file, s, a, m, {
    let i = hr!(item(s, a.rcx));
    let mode = a.rdx as u32;
    let result = if mode > 1 {
        Err(E_INVALIDARG)
    } else {
        super::streams::open_file(s, m, i.key, mode == 1).map(AsyncResult::Object)
    };
    complete(s, m, a.r8, STREAM_SIG, result)
});
fn read_file(s: &ServicesState, address: u64) -> Result<Vec<u8>, i32> {
    let i = item(s, address)?;
    let o = s.objects.lock().expect("drive");
    require_file(&o, &i.key)?;
    if o.drive_file_len(&i.key).ok_or(MISSING)? > LIMIT as u64 {
        return Err(E_BOUNDS);
    }
    o.drive_file_bytes(&i.key).ok_or(MISSING)
}
fn write_file(s: &ServicesState, address: u64, bytes: &[u8]) -> Result<(), i32> {
    if bytes.len() > LIMIT {
        return Err(E_BOUNDS);
    }
    let i = item(s, address)?;
    let mut o = s.objects.lock().expect("drive");
    require_file(&o, &i.key)?;
    if o.drive_is_readonly(&i.key) {
        return Err(ACCESS);
    }
    if o.drive_write(&i.key, 0, bytes) != Some(true) {
        return Err(ACCESS);
    }
    if o.drive_file_len(&i.key) == Some(bytes.len() as u64) {
        return commit(&o, &i.key);
    }
    if !(o.drive_truncate(&i.key) && o.drive_write(&i.key, 0, bytes) == Some(true)) {
        return Err(ACCESS);
    }
    commit(&o, &i.key)
}
fn commit(o: &ObjectState, key: &str) -> Result<(), i32> {
    if key.starts_with("p:\\") {
        o.package_commit(key)
            .map_err(|code| (0x80070000 | code) as i32)?;
    }
    Ok(())
}
// The no-encoding overload detects all three supported Unicode BOMs,
// otherwise defaults to UTF-8. The explicit overload interprets the supplied
// encoding and consumes a matching BOM if present.
fn decode_text(bytes: &[u8], requested: Option<u32>) -> Result<String, i32> {
    let detected = if bytes.starts_with(&[0xef, 0xbb, 0xbf]) {
        Some((0, 3))
    } else if bytes.starts_with(&[0xff, 0xfe]) {
        Some((1, 2))
    } else if bytes.starts_with(&[0xfe, 0xff]) {
        Some((2, 2))
    } else {
        None
    };
    let encoding = requested.or(detected.map(|(kind, _)| kind)).unwrap_or(0);
    let offset = detected
        .filter(|(kind, _)| *kind == encoding)
        .map_or(0, |(_, size)| size);
    let content = &bytes[offset..];
    match encoding {
        0 => std::str::from_utf8(content)
            .map(str::to_owned)
            .map_err(|_| E_INVALIDARG),
        1 | 2 => {
            let (words, tail) = content.as_chunks::<2>();
            if !tail.is_empty() {
                return Err(E_INVALIDARG);
            }
            let units = words
                .iter()
                .map(|word| {
                    if encoding == 1 {
                        u16::from_le_bytes(*word)
                    } else {
                        u16::from_be_bytes(*word)
                    }
                })
                .collect::<Vec<_>>();
            String::from_utf16(&units).map_err(|_| E_INVALIDARG)
        }
        _ => Err(E_INVALIDARG),
    }
}
fn encode_text(text: &str, encoding: u32) -> Result<Vec<u8>, i32> {
    match encoding {
        0 => Ok(text.as_bytes().to_vec()),
        1 | 2 => {
            let capacity = text
                .encode_utf16()
                .count()
                .checked_mul(2)
                .and_then(|n| n.checked_add(2))
                .filter(|n| *n <= LIMIT)
                .ok_or(E_BOUNDS)?;
            let mut bytes = Vec::with_capacity(capacity);
            bytes.extend_from_slice(if encoding == 1 {
                &[0xff, 0xfe]
            } else {
                &[0xfe, 0xff]
            });
            for word in text.encode_utf16() {
                bytes.extend_from_slice(&if encoding == 1 {
                    word.to_le_bytes()
                } else {
                    word.to_be_bytes()
                });
            }
            Ok(bytes)
        }
        _ => Err(E_INVALIDARG),
    }
}
method!(read_text, s, a, m, {
    let r = read_file(s, a.rdx)
        .and_then(|bytes| decode_text(&bytes, None))
        .map(AsyncResult::String);
    complete(s, m, a.r8, "string", r)
});
method!(read_text_encoding, s, a, m, {
    let r = read_file(s, a.rdx)
        .and_then(|bytes| decode_text(&bytes, Some(a.r8 as u32)))
        .map(AsyncResult::String);
    complete(s, m, a.r9, "string", r)
});
method!(write_text, s, a, m, {
    let r = string(s, m, a.r8).and_then(|text| write_file(s, a.rdx, text.as_bytes()));
    action(s, m, a.r9, r)
});
method!(write_text_encoding, s, a, m, {
    let out = a.get(4, m).map_err(fault)?;
    let r = string(s, m, a.r8)
        .and_then(|text| encode_text(&text, a.r9 as u32))
        .and_then(|bytes| write_file(s, a.rdx, &bytes));
    action(s, m, out, r)
});
method!(read_buffer, s, a, m, {
    let r = read_file(s, a.rdx)
        .and_then(|bytes| super::streams::create_buffer(s, m, &bytes))
        .map(AsyncResult::Object);
    complete(s, m, a.r8, BUFFER_SIG, r)
});
method!(write_buffer, s, a, m, {
    let r = super::streams::buffer_bytes(s, m, a.r8).and_then(|bytes| write_file(s, a.rdx, &bytes));
    action(s, m, a.r9, r)
});
method!(write_bytes, s, a, m, {
    let count = a.r8 as u32 as usize;
    if count > LIMIT {
        return Ok(E_BOUNDS);
    }
    let out = a.get(4, m).map_err(fault)?;
    let mut bytes = vec![0; count];
    m.read_bytes(a.r9, &mut bytes).map_err(fault)?;
    action(s, m, out, write_file(s, a.rdx, &bytes))
});
method!(current, s, a, m, {
    if a.rdx == 0 {
        return Ok(E_POINTER);
    }
    let cached = lock(s).app_data;
    if let Some(p) = cached {
        addref(s, p)
            .ok_or(E_INVALIDARG)
            .map_or_else(Ok, |_| write_out(m, a.rdx, p))
    } else {
        let settings = hr!(property_set(s, m));
        let p = match create(
            s,
            m,
            "Windows.Storage.ApplicationData",
            &[APP],
            AppData { settings },
        ) {
            Ok(p) => p,
            Err(e) => {
                release(s, m, settings)?;
                return Ok(e);
            }
        };
        lock(s).own(p, vec![settings]);
        let mut rt = lock(s);
        if let Some(existing) = rt.app_data {
            drop(rt);
            release(s, m, p)?;
            if addref(s, existing).is_none() {
                return Ok(E_INVALIDARG);
            }
            write_out(m, a.rdx, existing)
        } else {
            rt.app_data = Some(p);
            drop(rt);
            if addref(s, p).is_none() {
                return Ok(E_OUTOFMEMORY);
            }
            write_out(m, a.rdx, p)
        }
    }
});
method!(local_settings, s, a, m, {
    let data = hr!(lock(s).get::<AppData>(a.rcx).copied().ok_or(E_INVALIDARG));
    let result = create(
        s,
        m,
        "Windows.Storage.ApplicationDataContainer",
        &[CONTAINER],
        Container {
            values: data.settings,
        },
    );
    if let Ok(p) = result {
        addref(s, data.settings);
        lock(s).own(p, vec![data.settings]);
    }
    out_result(m, a.rdx, result)
});
method!(container_values, s, a, m, {
    let data = hr!(lock(s).get::<Container>(a.rcx).copied().ok_or(E_INVALIDARG));
    let result =
        query(s, data.values, iid("8a43ed9f-f4e6-4421-acf9-1dab2986820c")).ok_or(E_INVALIDARG);
    out_result(m, a.rdx, result)
});
fn app_folder(
    s: &ServicesState,
    m: &mut GuestMemory,
    out: u64,
    name: &str,
) -> Result<i32, ExitReason> {
    let key = format!("appdata\\{name}");
    {
        let mut o = s.objects.lock().expect("drive");
        for dir in ["appdata", key.as_str()] {
            if hr!(entry(&o, dir)) != DriveEntry::Directory && !o.drive_create_dir(dir) {
                return Ok(ACCESS);
            }
        }
    }
    let result = create_item(s, m, key, true);
    out_result(m, out, result)
}
method!(local, s, a, m, { app_folder(s, m, a.rdx, "local") });
method!(roaming, s, a, m, { app_folder(s, m, a.rdx, "roaming") });
method!(temporary, s, a, m, { app_folder(s, m, a.rdx, "temp") });

// Slot arrays use published interface order, including explicit unsupported slots.
macro_rules! iface {($name:ident,$iid:expr,$($label:literal => $method:ident),* $(,)?)=>{const $name:Interface=Interface{iid:$iid,methods:&[$(($label,$method)),*]};};}
iface!(ITEM,guid(0x4207a996,0xca2f,0x42f7,[0xbd,0xe8,0x8b,0x10,0x45,0x7a,0x7f,0x30]),
    "StorageItemRenameDefault"=>unsupported,"StorageItemRename"=>unsupported,"StorageItemDeleteDefault"=>delete_item,"StorageItemDelete"=>delete_option,"StorageItemBasicProperties"=>unsupported,"StorageItemName"=>get_name,"StorageItemPath"=>get_path,"StorageItemAttributes"=>unsupported,"StorageItemDateCreated"=>unsupported,"StorageItemIsOfType"=>unsupported);
iface!(FILE,guid(0xfa3f6186,0x4214,0x428c,[0xa6,0x4c,0x14,0xc9,0xac,0x73,0x15,0xea]),
    "StorageFileType"=>file_type,"StorageFileContentType"=>unsupported,"StorageFileOpen"=>open_file,"StorageFileOpenTransacted"=>unsupported,"StorageFileCopyDefault"=>unsupported,"StorageFileCopyName"=>unsupported,"StorageFileCopy"=>unsupported,"StorageFileCopyReplace"=>unsupported,"StorageFileMoveDefault"=>unsupported,"StorageFileMoveName"=>unsupported,"StorageFileMove"=>unsupported,"StorageFileMoveReplace"=>unsupported);
iface!(FOLDER,guid(0x72d1cb78,0xb3ef,0x4f75,[0xa8,0x0b,0x6f,0xd9,0xda,0xe2,0x94,0x4b]),
    "StorageFolderCreateFileDefault"=>new_file,"StorageFolderCreateFile"=>new_file_opt,"StorageFolderCreateFolderDefault"=>new_folder,"StorageFolderCreateFolder"=>new_folder_opt,"StorageFolderGetFile"=>get_file,"StorageFolderGetFolder"=>get_folder,"StorageFolderGetItem"=>unsupported,"StorageFolderGetFiles"=>files,"StorageFolderGetFolders"=>unsupported,"StorageFolderGetItems"=>unsupported);
iface!(FILE_STATIC,guid(0x5984c710,0xdaf2,0x43c8,[0x8b,0xb4,0xa4,0xd3,0xea,0xcf,0xd0,0x3f]),"StorageFileFromPath"=>file_from_path,"StorageFileFromUri"=>unsupported,"StorageFileStreamed"=>unsupported,"StorageFileReplaceStreamed"=>unsupported,"StorageFileStreamedUri"=>unsupported,"StorageFileReplaceStreamedUri"=>unsupported);
iface!(FOLDER_STATIC,guid(0x08f327ff,0x85d5,0x48b9,[0xae,0xe9,0x28,0x51,0x1e,0x33,0x9f,0x9f]),"StorageFolderFromPath"=>folder_from_path);
iface!(FILE_IO,guid(0x887411eb,0x7f54,0x4732,[0xa5,0xf0,0x5e,0x43,0xe3,0xb8,0xc2,0xf5]),
    "FileIOReadText"=>read_text,"FileIOReadTextEncoding"=>read_text_encoding,"FileIOWriteText"=>write_text,"FileIOWriteTextEncoding"=>write_text_encoding,"FileIOAppendText"=>unsupported,"FileIOAppendTextEncoding"=>unsupported,"FileIOReadLines"=>unsupported,"FileIOReadLinesEncoding"=>unsupported,"FileIOWriteLines"=>unsupported,"FileIOWriteLinesEncoding"=>unsupported,"FileIOAppendLines"=>unsupported,"FileIOAppendLinesEncoding"=>unsupported,"FileIOReadBuffer"=>read_buffer,"FileIOWriteBuffer"=>write_buffer,"FileIOWriteBytes"=>write_bytes);
iface!(APP_STATIC,guid(0x5612147b,0xe843,0x45e3,[0x94,0xd8,0x06,0x16,0x9e,0x3c,0x8e,0x17]),"ApplicationDataCurrent"=>current);
iface!(APP,guid(0xc3da6fb7,0xb744,0x4b45,[0xb0,0xb8,0x22,0x3a,0x09,0x38,0xd0,0xdc]),
    "ApplicationDataVersion"=>unsupported,"ApplicationDataSetVersion"=>unsupported,"ApplicationDataClearAll"=>unsupported,"ApplicationDataClear"=>unsupported,"ApplicationDataLocalSettings"=>local_settings,"ApplicationDataRoamingSettings"=>unsupported,"ApplicationDataLocalFolder"=>local,"ApplicationDataRoamingFolder"=>roaming,"ApplicationDataTemporaryFolder"=>temporary,"ApplicationDataAddChanged"=>unsupported,"ApplicationDataRemoveChanged"=>unsupported,"ApplicationDataSignalChanged"=>unsupported,"ApplicationDataQuota"=>unsupported);
iface!(CONTAINER,guid(0xc5aefd1e,0xf467,0x40ba,[0x85,0x66,0xab,0x64,0x0a,0x44,0x1e,0x1d]),"ApplicationDataContainerName"=>unsupported,"ApplicationDataContainerLocality"=>unsupported,"ApplicationDataContainerValues"=>container_values,"ApplicationDataContainerChildren"=>unsupported,"ApplicationDataContainerCreate"=>unsupported,"ApplicationDataContainerDelete"=>unsupported);
const INTERFACES: &[Interface] = &[
    ITEM,
    FILE,
    FOLDER,
    FILE_STATIC,
    FOLDER_STATIC,
    FILE_IO,
    APP_STATIC,
    APP,
    CONTAINER,
];
pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    register_methods(registry, state, INTERFACES);
}
pub(super) fn factory(
    state: &ServicesState,
    memory: &mut GuestMemory,
    class: &str,
) -> Option<Result<u64, i32>> {
    let (name, iface) = match class {
        "Windows.Storage.ApplicationData" => ("Windows.Storage.ApplicationData", APP_STATIC),
        "Windows.Storage.StorageFolder" => ("Windows.Storage.StorageFolder", FOLDER_STATIC),
        "Windows.Storage.StorageFile" => ("Windows.Storage.StorageFile", FILE_STATIC),
        "Windows.Storage.FileIO" => ("Windows.Storage.FileIO", FILE_IO),
        _ => return None,
    };
    Some(create(state, memory, name, &[iface], ()))
}
pub(super) fn activate(
    _state: &ServicesState,
    _memory: &mut GuestMemory,
    class: &str,
) -> Option<Result<u64, i32>> {
    match class {
        "Windows.Storage.ApplicationData"
        | "Windows.Storage.StorageFolder"
        | "Windows.Storage.StorageFile"
        | "Windows.Storage.FileIO" => Some(Err(0x80004001u32 as i32)),
        _ => None,
    }
}
