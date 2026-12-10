// SPDX-License-Identifier: GPL-3.0-or-later

//! PDB discovery and resolution for the DbgHelp services: the CodeView
//! `RSDS` entry of a mapped module authenticates the database, which the
//! synthetic drives then resolve through the module directory and the
//! documented search path. Parsing is cached per module base.

use super::super::files;
use super::{DebugModule, ServicesState};
use crate::memory::GuestMemory;
use std::sync::Arc;
use xenora_pdb::Pdb;

/// One parsed and authenticated database.
pub(super) struct PdbSymbols {
    pub pdb: Pdb,
    /// The guest path the database was loaded from.
    pub loaded_name: String,
}

/// The CodeView identity of one mapped module, from its `RSDS` entry.
pub(super) struct Rsds {
    pub guid: [u8; 16],
    pub age: u32,
    pub pdb_path: String,
}

/// Reads the debug directory of one mapped image and extracts the first
/// CodeView `RSDS` entry. Absence of a directory is no error; corruption of
/// a present one keeps the module export-only.
pub(super) fn rsds_of(memory: &GuestMemory, base: u64, size: u32) -> Option<Rsds> {
    let pe = u64::from(memory.read_u32(base + 0x3c).ok()?);
    let optional = base.checked_add(pe)?.checked_add(24)?;
    // PE32+ data directories start at byte 96 of the optional header; the
    // debug directory is index six. Bounds follow the mapped image size.
    let directory_at = optional.checked_add(96 + 6 * 8)?;
    if directory_at.checked_add(8)? > base.checked_add(u64::from(size))? {
        return None;
    }
    let rva = memory.read_u32(directory_at).ok()?;
    let bytes = memory.read_u32(directory_at + 4).ok()? as u64;
    if rva == 0 || bytes < 28 {
        return None;
    }
    let first = base.checked_add(u64::from(rva))?;
    if first.checked_add(bytes)? > base.checked_add(u64::from(size))? {
        return None;
    }
    for entry in 0..bytes / 28 {
        let at = first.checked_add(entry * 28)?;
        if memory.read_u32(at + 12).ok()? != 2 {
            continue;
        }
        let data_rva = memory.read_u32(at + 20).ok()?;
        let data_size = memory.read_u32(at + 16).ok()?;
        if data_size < 24 {
            continue;
        }
        let data = base.checked_add(u64::from(data_rva))?;
        if memory.read_u32(data).ok()? != u32::from_le_bytes(*b"RSDS") {
            continue;
        }
        let mut guid = [0u8; 16];
        memory.read_bytes(data + 4, &mut guid).ok()?;
        let age = memory.read_u32(data + 20).ok()?;
        let mut name = Vec::new();
        for index in 0..260u64 {
            let byte = memory.read_u8(data + 24 + index).ok()?;
            if byte == 0 {
                break;
            }
            name.push(byte);
        }
        let pdb_path = String::from_utf8(name).ok()?;
        return Some(Rsds {
            guid,
            age,
            pdb_path,
        });
    }
    None
}

/// Normalizes one guest path the way the file services do: lowercase with
/// backslashes, drive prefixes reduced to the drive-relative form.
fn normalize(path: &str) -> String {
    let path = path.replace('/', "\\").to_lowercase();
    match path.strip_prefix("c:\\") {
        Some(rest) => format!("\\{rest}"),
        None => path,
    }
}

/// Reads one guest file through the synthetic drives, resolving exactly as
/// opening it would.
fn read_drive_file(state: &ServicesState, path: &str) -> Option<Vec<u8>> {
    let normalized = normalize(path);
    let key = files::resolve_bare_path(state, &normalized)?;
    if key.is_empty() {
        return None;
    }
    state
        .objects
        .lock()
        .expect("guest object state")
        .drive_file_bytes(&key)
}

/// The filename component of one path, after either separator kind.
fn filename(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// Loads and authenticates the database of one module. The documented
/// search order applies: the module's own directory first, then each
/// search path entry in order; every candidate names the pdb by the
/// filename the `RSDS` entry carries.
pub(super) fn load_pdb(
    state: &ServicesState,
    module: &DebugModule,
    rsds: &Rsds,
    search_path: &str,
) -> Option<Arc<PdbSymbols>> {
    let name = filename(&rsds.pdb_path);
    if name.is_empty() {
        return None;
    }
    let mut candidates = Vec::new();
    // The module directory: the image path without its filename.
    if let Some(directory) = module
        .image_name
        .rfind(['\\', '/'])
        .map(|at| &module.image_name[..at])
    {
        candidates.push(format!("{directory}\\{name}"));
    }
    // The path the compiler embedded, as a guest path.
    candidates.push(rsds.pdb_path.clone());
    // Every entry of the search path, split on semicolons.
    for entry in search_path.split(';').filter(|entry| !entry.is_empty()) {
        let entry = entry.trim_end_matches(['\\', '/']);
        candidates.push(format!("{entry}\\{name}"));
    }
    for candidate in candidates {
        let Some(bytes) = read_drive_file(state, &candidate) else {
            continue;
        };
        let Ok(pdb) = Pdb::parse(&bytes) else {
            continue;
        };
        // The database authenticates by its exact guid and age pair; a
        // foreign or stale database never resolves.
        if pdb.guid() != rsds.guid || pdb.age() != rsds.age {
            continue;
        }
        return Some(Arc::new(PdbSymbols {
            pdb,
            loaded_name: normalize(&candidate),
        }));
    }
    None
}

/// Resolves the cached database of one module, discovering and parsing it
/// on first use. A negative result is cached too: a module without a
/// matching database does not probe the drives again on every query.
pub(super) fn pdb_of(
    state: &ServicesState,
    memory: &GuestMemory,
    module: &DebugModule,
    search_path: &str,
) -> Option<Arc<PdbSymbols>> {
    let key = (module.base, search_path.to_owned());
    if let Some(cached) = state
        .dbghelp
        .lock()
        .expect("debug help state")
        .pdb_cache
        .get(&key)
    {
        return cached.clone();
    }
    let resolved = rsds_of(memory, module.base, module.size)
        .and_then(|rsds| load_pdb(state, module, &rsds, search_path));
    state
        .dbghelp
        .lock()
        .expect("debug help state")
        .pdb_cache
        .insert(key, resolved.clone());
    resolved
}
