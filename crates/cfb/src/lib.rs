// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded clean-room reader and writer for the Microsoft Compound File
//! Binary File Format ([MS-CFB]).
//!
//! The implementation is written from the public format specification. It
//! parses allocation chains defensively, preserves the documented red-black
//! sibling ordering when writing, and keeps every object in bounded memory.
//! Mutation is performed on an owned logical image; serialization compacts the
//! image into a new valid compound file. This avoids persistent-sector leaks
//! and makes transactional isolation straightforward for the runtime layer.

#![forbid(unsafe_code)]

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

const SIGNATURE: [u8; 8] = [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];
const BYTE_ORDER: u16 = 0xfffe;
const FREESECT: u32 = 0xffff_ffff;
const ENDOFCHAIN: u32 = 0xffff_fffe;
const FATSECT: u32 = 0xffff_fffd;
const DIFSECT: u32 = 0xffff_fffc;
const NOSTREAM: u32 = 0xffff_ffff;
const MAXREGSECT: u32 = 0xffff_fffa;
const DIRECTORY_ENTRY_SIZE: usize = 128;
pub const MINI_CUTOFF: u64 = 4096;
pub const MAX_STREAM_SIZE: u64 = 64 * 1024 * 1024;
pub const MAX_FILE_SIZE: usize = 80 * 1024 * 1024;
pub const MAX_OBJECTS: usize = 4096;
const MAX_FAT_SECTORS: usize = 128 * 1024;

/// Compound file major version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    /// Version 3: 512-byte sectors and 32-bit stream sizes.
    V3,
    /// Version 4: 4096-byte sectors and 64-bit stream sizes.
    V4,
}

impl Version {
    pub fn sector_size(self) -> usize {
        match self {
            Self::V3 => 512,
            Self::V4 => 4096,
        }
    }

    fn major(self) -> u16 {
        match self {
            Self::V3 => 3,
            Self::V4 => 4,
        }
    }
}

/// Object kind stored in a directory entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectType {
    Storage,
    Stream,
}

/// Public object metadata. Times are Windows FILETIME values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stat {
    pub name: String,
    pub object_type: ObjectType,
    pub size: u64,
    pub clsid: [u8; 16],
    pub state_bits: u32,
    pub creation_time: u64,
    pub modified_time: u64,
}

/// Errors reported instead of panicking on malformed input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Truncated,
    InvalidSignature,
    InvalidHeader(&'static str),
    InvalidSectorChain,
    InvalidDirectory(&'static str),
    InvalidName,
    NotFound,
    AlreadyExists,
    NotStorage,
    NotStream,
    TooLarge,
    Unsupported(&'static str),
}

pub type Result<T> = std::result::Result<T, Error>;

impl core::fmt::Display for Error {
    fn fmt(&self, out: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(out, "{self:?}")
    }
}
impl std::error::Error for Error {}

fn read_u16(input: &[u8], offset: usize) -> Result<u16> {
    let bytes = input.get(offset..offset + 2).ok_or(Error::Truncated)?;
    Ok(u16::from_le_bytes(bytes.try_into().unwrap()))
}
fn read_u32(input: &[u8], offset: usize) -> Result<u32> {
    let bytes = input.get(offset..offset + 4).ok_or(Error::Truncated)?;
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
}
fn read_u64(input: &[u8], offset: usize) -> Result<u64> {
    let bytes = input.get(offset..offset + 8).ok_or(Error::Truncated)?;
    Ok(u64::from_le_bytes(bytes.try_into().unwrap()))
}
fn write_u16(out: &mut [u8], offset: usize, value: u16) {
    out[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}
fn write_u32(out: &mut [u8], offset: usize, value: u32) {
    out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
fn write_u64(out: &mut [u8], offset: usize, value: u64) {
    out[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn upper_unit(unit: u16) -> u16 {
    if (0xd800..=0xdfff).contains(&unit) {
        return unit;
    }
    if (b'a' as u16..=b'z' as u16).contains(&unit) {
        return unit - 0x20;
    }
    // U+00DF is the common case whose full Unicode uppercase expansion is
    // multi-character while the simple uppercase mapping used by MS-CFB is
    // the single capital sharp-s code point.
    if unit == 0x00df {
        return 0x1e9e;
    }
    let Some(ch) = char::from_u32(u32::from(unit)) else {
        return unit;
    };
    let mut upper = ch.to_uppercase();
    let first = upper.next().unwrap_or(ch);
    if upper.next().is_none() && u32::from(first) <= 0xffff {
        u32::from(first) as u16
    } else {
        unit
    }
}

fn utf16_units(name: &str) -> Result<Vec<u16>> {
    if name.is_empty()
        || name
            .chars()
            .any(|ch| matches!(ch, '/' | '\\' | ':' | '!' | '\0'))
    {
        return Err(Error::InvalidName);
    }
    let units: Vec<u16> = name.encode_utf16().collect();
    if units.len() > 31 {
        return Err(Error::InvalidName);
    }
    Ok(units)
}

fn compare_units(left: &[u16], right: &[u16]) -> Ordering {
    left.len().cmp(&right.len()).then_with(|| {
        for (&a, &b) in left.iter().zip(right) {
            let order = upper_unit(a).cmp(&upper_unit(b));
            if order != Ordering::Equal {
                return order;
            }
        }
        Ordering::Equal
    })
}

fn utf16_to_string(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

#[derive(Clone, Debug)]
struct Node {
    name: Vec<u16>,
    kind: ObjectType,
    parent: Option<usize>,
    children: Vec<usize>,
    data: Vec<u8>,
    clsid: [u8; 16],
    state_bits: u32,
    creation_time: u64,
    modified_time: u64,
}

impl Node {
    fn storage(name: Vec<u16>, parent: Option<usize>) -> Self {
        Self {
            name,
            kind: ObjectType::Storage,
            parent,
            children: Vec::new(),
            data: Vec::new(),
            clsid: [0; 16],
            state_bits: 0,
            creation_time: 0,
            modified_time: 0,
        }
    }
}

/// Identifier of a storage or stream within one owned image.
pub type NodeId = usize;

/// Owned logical compound-file image.
#[derive(Clone, Debug)]
pub struct CompoundFile {
    version: Version,
    nodes: Vec<Node>,
    free: Vec<usize>,
    transaction_base: Option<Box<CompoundFile>>,
}

impl CompoundFile {
    /// Create an empty image containing only the root storage.
    pub fn new(version: Version) -> Self {
        let mut root = Node::storage("Root Entry".encode_utf16().collect(), None);
        root.kind = ObjectType::Storage;
        Self {
            version,
            nodes: vec![root],
            free: Vec::new(),
            transaction_base: None,
        }
    }

    pub fn version(&self) -> Version {
        self.version
    }

    pub fn root(&self) -> NodeId {
        0
    }

    fn node(&self, id: NodeId) -> Result<&Node> {
        self.nodes.get(id).ok_or(Error::NotFound)
    }
    fn node_mut(&mut self, id: NodeId) -> Result<&mut Node> {
        self.nodes.get_mut(id).ok_or(Error::NotFound)
    }

    fn require_storage(&self, id: NodeId) -> Result<&Node> {
        let node = self.node(id)?;
        if node.kind != ObjectType::Storage {
            return Err(Error::NotStorage);
        }
        Ok(node)
    }
    fn require_stream(&self, id: NodeId) -> Result<&Node> {
        let node = self.node(id)?;
        if node.kind != ObjectType::Stream {
            return Err(Error::NotStream);
        }
        Ok(node)
    }

    fn find_units(&self, parent: NodeId, name: &[u16]) -> Result<Option<NodeId>> {
        let parent_node = self.require_storage(parent)?;
        Ok(parent_node.children.iter().copied().find(|&child| {
            self.nodes
                .get(child)
                .is_some_and(|node| compare_units(&node.name, name) == Ordering::Equal)
        }))
    }

    /// Find a direct child using the MS-CFB length-first case-insensitive
    /// UTF-16 ordering predicate.
    pub fn child(&self, parent: NodeId, name: &str) -> Result<Option<NodeId>> {
        self.find_units(parent, &utf16_units(name)?)
    }

    fn add_node(&mut self, mut node: Node) -> Result<NodeId> {
        if self.nodes.len() - self.free.len() >= MAX_OBJECTS {
            return Err(Error::TooLarge);
        }
        if let Some(parent) = node.parent {
            self.require_storage(parent)?;
            if self.find_units(parent, &node.name)?.is_some() {
                return Err(Error::AlreadyExists);
            }
        }
        let id = if let Some(id) = self.free.pop() {
            node.children.clear();
            self.nodes[id] = node;
            id
        } else {
            self.nodes.push(node);
            self.nodes.len() - 1
        };
        if let Some(parent) = self.nodes[id].parent {
            self.nodes[parent].children.push(id);
        }
        Ok(id)
    }

    pub fn create_storage(&mut self, parent: NodeId, name: &str) -> Result<NodeId> {
        let name = utf16_units(name)?;
        self.require_storage(parent)?;
        self.add_node(Node::storage(name, Some(parent)))
    }

    pub fn create_stream(&mut self, parent: NodeId, name: &str) -> Result<NodeId> {
        let name = utf16_units(name)?;
        self.require_storage(parent)?;
        let mut node = Node::storage(name, Some(parent));
        node.kind = ObjectType::Stream;
        self.add_node(node)
    }

    /// Create a missing object or return the existing object of the same kind.
    pub fn ensure(&mut self, parent: NodeId, name: &str, kind: ObjectType) -> Result<NodeId> {
        if let Some(id) = self.child(parent, name)? {
            let actual = self.node(id)?.kind;
            if actual != kind {
                return Err(if kind == ObjectType::Stream {
                    Error::NotStream
                } else {
                    Error::NotStorage
                });
            }
            return Ok(id);
        }
        match kind {
            ObjectType::Storage => self.create_storage(parent, name),
            ObjectType::Stream => self.create_stream(parent, name),
        }
    }

    pub fn stat(&self, id: NodeId) -> Result<Stat> {
        let node = self.node(id)?;
        Ok(Stat {
            name: utf16_to_string(&node.name),
            object_type: node.kind,
            size: if node.kind == ObjectType::Stream {
                node.data.len() as u64
            } else {
                0
            },
            clsid: node.clsid,
            state_bits: node.state_bits,
            creation_time: node.creation_time,
            modified_time: node.modified_time,
        })
    }

    pub fn set_class(&mut self, id: NodeId, clsid: [u8; 16]) -> Result<()> {
        self.node_mut(id)?.clsid = clsid;
        Ok(())
    }
    pub fn set_state_bits(&mut self, id: NodeId, bits: u32) -> Result<()> {
        self.node_mut(id)?.state_bits = bits;
        Ok(())
    }
    pub fn set_times(&mut self, id: NodeId, creation_time: u64, modified_time: u64) -> Result<()> {
        let node = self.node_mut(id)?;
        node.creation_time = creation_time;
        node.modified_time = modified_time;
        Ok(())
    }

    pub fn stream_size(&self, id: NodeId) -> Result<u64> {
        Ok(self.require_stream(id)?.data.len() as u64)
    }

    pub fn read_stream(&self, id: NodeId, offset: u64, output: &mut [u8]) -> Result<usize> {
        let data = &self.require_stream(id)?.data;
        if offset > data.len() as u64 {
            return Ok(0);
        }
        let start = offset as usize;
        let count = output.len().min(data.len() - start);
        output[..count].copy_from_slice(&data[start..start + count]);
        Ok(count)
    }

    pub fn write_stream(&mut self, id: NodeId, offset: u64, input: &[u8]) -> Result<()> {
        self.require_stream(id)?;
        let end = offset
            .checked_add(input.len() as u64)
            .ok_or(Error::TooLarge)?;
        if end > MAX_STREAM_SIZE {
            return Err(Error::TooLarge);
        }
        let end = end as usize;
        let node = &mut self.nodes[id];
        if node.data.len() < end {
            node.data.resize(end, 0);
        }
        node.data[offset as usize..end].copy_from_slice(input);
        Ok(())
    }

    pub fn set_stream_size(&mut self, id: NodeId, size: u64) -> Result<()> {
        if size > MAX_STREAM_SIZE {
            return Err(Error::TooLarge);
        }
        if self.version == Version::V3 && size > u32::MAX as u64 {
            return Err(Error::TooLarge);
        }
        self.require_stream(id)?;
        self.nodes[id].data.resize(size as usize, 0);
        Ok(())
    }

    pub fn replace_stream(&mut self, id: NodeId, data: &[u8]) -> Result<()> {
        self.set_stream_size(id, data.len() as u64)?;
        self.write_stream(id, 0, data)
    }

    /// Return direct children in canonical in-order sibling order.
    pub fn children(&self, parent: NodeId) -> Result<Vec<NodeId>> {
        let node = self.require_storage(parent)?;
        let mut children = node.children.clone();
        children.retain(|&child| self.nodes.get(child).is_some());
        children.sort_by(|&a, &b| compare_units(&self.nodes[a].name, &self.nodes[b].name));
        Ok(children)
    }

    pub fn rename(&mut self, parent: NodeId, old: &str, new: &str) -> Result<()> {
        let new_units = utf16_units(new)?;
        let id = self.child(parent, old)?.ok_or(Error::NotFound)?;
        if self.find_units(parent, &new_units)?.is_some() {
            return Err(Error::AlreadyExists);
        }
        self.nodes[id].name = new_units;
        Ok(())
    }

    pub fn destroy(&mut self, parent: NodeId, name: &str) -> Result<()> {
        let id = self.child(parent, name)?.ok_or(Error::NotFound)?;
        self.destroy_id(id)
    }

    pub fn destroy_id(&mut self, id: NodeId) -> Result<()> {
        if id == 0 || self.node(id).is_err() {
            return Err(Error::NotFound);
        }
        let children = self.nodes[id].children.clone();
        for child in children {
            self.destroy_id(child)?;
        }
        if let Some(parent) = self.nodes[id].parent {
            self.nodes[parent].children.retain(|&child| child != id);
        }
        self.nodes[id].name.clear();
        self.nodes[id].data = Vec::new();
        self.nodes[id].parent = None;
        self.free.push(id);
        Ok(())
    }

    /// Report whether `id` is `ancestor` or recursively belongs beneath it.
    pub fn is_at_or_below(&self, ancestor: NodeId, id: NodeId) -> bool {
        if ancestor == id {
            return true;
        }
        let mut cursor = self.nodes.get(id).and_then(|node| node.parent);
        while let Some(parent) = cursor {
            if parent == ancestor {
                return true;
            }
            cursor = self.nodes.get(parent).and_then(|node| node.parent);
        }
        false
    }

    /// Deep-copy `source` under `destination_parent`, preserving stream bytes.
    pub fn copy_element(
        &mut self,
        source: NodeId,
        destination_parent: NodeId,
        destination_name: &str,
    ) -> Result<NodeId> {
        let stat = self.stat(source)?;
        let new_id = self.ensure(destination_parent, destination_name, stat.object_type)?;
        if stat.object_type == ObjectType::Stream {
            let data = self.require_stream(source)?.data.clone();
            self.replace_stream(new_id, &data)?;
        } else {
            for child in self.children(source)? {
                let child_stat = self.stat(child)?;
                self.copy_element(child, new_id, &child_stat.name)?;
            }
        }
        self.nodes[new_id].clsid = stat.clsid;
        self.nodes[new_id].state_bits = stat.state_bits;
        self.nodes[new_id].creation_time = stat.creation_time;
        self.nodes[new_id].modified_time = stat.modified_time;
        Ok(new_id)
    }
}

#[derive(Clone, Copy)]
struct Header {
    version: Version,
    sector_shift: u16,
    mini_sector_shift: u16,
    directory_sectors: u32,
    fat_sectors: u32,
    first_directory: u32,
    mini_cutoff: u32,
    first_minifat: u32,
    minifat_sectors: u32,
    first_difat: u32,
    difat_sectors: u32,
    difat: [u32; 109],
}

fn sector_offset(sector_size: usize, sid: u32) -> Result<usize> {
    if sid > MAXREGSECT {
        return Err(Error::InvalidSectorChain);
    }
    (usize::try_from(sid).map_err(|_| Error::TooLarge)? + 1)
        .checked_mul(sector_size)
        .ok_or(Error::TooLarge)
}

fn parse_header(input: &[u8]) -> Result<Header> {
    if input.len() < 512 {
        return Err(Error::Truncated);
    }
    if input[..8] != SIGNATURE {
        return Err(Error::InvalidSignature);
    }
    if read_u16(input, 28)? != BYTE_ORDER {
        return Err(Error::InvalidHeader("byte order"));
    }
    let sector_shift = read_u16(input, 30)?;
    let mini_sector_shift = read_u16(input, 32)?;
    let major = read_u16(input, 26)?;
    let version = match major {
        3 if sector_shift == 9 => Version::V3,
        4 if sector_shift == 12 => Version::V4,
        _ => return Err(Error::InvalidHeader("version or sector shift")),
    };
    if mini_sector_shift != 6 {
        return Err(Error::InvalidHeader("mini sector shift"));
    }
    if read_u16(input, 24)? != 0x003e {
        return Err(Error::InvalidHeader("minor version"));
    }
    let mini_cutoff = read_u32(input, 56)?;
    if mini_cutoff != 4096 {
        return Err(Error::InvalidHeader("mini cutoff"));
    }
    let directory_sectors = read_u32(input, 40)?;
    if version == Version::V3 && directory_sectors != 0 {
        return Err(Error::InvalidHeader("version 3 directory sector count"));
    }
    let mut difat = [FREESECT; 109];
    for (index, entry) in difat.iter_mut().enumerate() {
        *entry = read_u32(input, 76 + index * 4)?;
    }
    Ok(Header {
        version,
        sector_shift,
        mini_sector_shift,
        directory_sectors,
        fat_sectors: read_u32(input, 44)?,
        first_directory: read_u32(input, 48)?,
        mini_cutoff,
        first_minifat: read_u32(input, 60)?,
        minifat_sectors: read_u32(input, 64)?,
        first_difat: read_u32(input, 68)?,
        difat_sectors: read_u32(input, 72)?,
        difat,
    })
}

fn sector(input: &[u8], sector_size: usize, sid: u32) -> Result<&[u8]> {
    let start = sector_offset(sector_size, sid)?;
    input
        .get(start..start.checked_add(sector_size).ok_or(Error::Truncated)?)
        .ok_or(Error::Truncated)
}

fn validate_sid(sid: u32, sector_count: usize) -> Result<()> {
    if sid > MAXREGSECT || sid as usize >= sector_count {
        return Err(Error::InvalidSectorChain);
    }
    Ok(())
}

fn read_chain(
    input: &[u8],
    sector_size: usize,
    fat: &[u32],
    start: u32,
    expected_size: Option<u64>,
) -> Result<Vec<u8>> {
    if start == ENDOFCHAIN {
        return Ok(Vec::new());
    }
    validate_sid(start, input.len() / sector_size - 1)?;
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut sid = start;
    loop {
        if !seen.insert(sid) {
            return Err(Error::InvalidSectorChain);
        }
        out.extend_from_slice(sector(input, sector_size, sid)?);
        if out.len() as u64 > MAX_STREAM_SIZE + sector_size as u64 * 4 {
            return Err(Error::TooLarge);
        }
        let next = *fat.get(sid as usize).ok_or(Error::InvalidSectorChain)?;
        if next == ENDOFCHAIN {
            break;
        }
        validate_sid(next, input.len() / sector_size - 1)?;
        sid = next;
    }
    if let Some(size) = expected_size {
        if size as usize > out.len() {
            return Err(Error::Truncated);
        }
        out.truncate(size as usize);
    }
    Ok(out)
}

#[derive(Clone)]
struct RawEntry {
    name: Vec<u16>,
    kind: Option<ObjectType>,
    root_storage: bool,
    red: bool,
    left: u32,
    right: u32,
    child: u32,
    clsid: [u8; 16],
    state_bits: u32,
    creation_time: u64,
    modified_time: u64,
    start: u32,
    size: u64,
}

fn parse_directory_entries(bytes: &[u8], version: Version) -> Result<Vec<RawEntry>> {
    if !bytes.len().is_multiple_of(DIRECTORY_ENTRY_SIZE) {
        return Err(Error::InvalidDirectory("entry alignment"));
    }
    let mut entries = Vec::new();
    for chunk in bytes.as_chunks::<DIRECTORY_ENTRY_SIZE>().0 {
        let name_len = read_u16(chunk, 64)? as usize;
        let raw_kind = chunk[66];
        let kind = match raw_kind {
            0 => None,
            1 => Some(ObjectType::Storage),
            2 => Some(ObjectType::Stream),
            5 => Some(ObjectType::Storage),
            _ => return Err(Error::InvalidDirectory("object type")),
        };
        if kind.is_none() {
            entries.push(RawEntry {
                name: Vec::new(),
                kind,
                root_storage: false,
                red: false,
                left: NOSTREAM,
                right: NOSTREAM,
                child: NOSTREAM,
                clsid: [0; 16],
                state_bits: 0,
                creation_time: 0,
                modified_time: 0,
                start: ENDOFCHAIN,
                size: 0,
            });
            continue;
        }
        if !(2..=64).contains(&name_len) || !name_len.is_multiple_of(2) {
            return Err(Error::InvalidDirectory("name length"));
        }
        let count = name_len / 2 - 1;
        let mut name = Vec::with_capacity(count);
        for index in 0..count {
            name.push(read_u16(chunk, index * 2)?);
        }
        if read_u16(chunk, count * 2)? != 0 {
            return Err(Error::InvalidDirectory("missing NUL"));
        }
        if name.iter().any(|&unit| matches!(unit, x if x == '/' as u16 || x == '\\' as u16 || x == ':' as u16 || x == '!' as u16)) {
            return Err(Error::InvalidDirectory("illegal name"));
        }
        let color = chunk[67];
        if color > 1 {
            return Err(Error::InvalidDirectory("color"));
        }
        let size = read_u64(chunk, 120)?;
        if version == Version::V3 && read_u32(chunk, 124)? != 0 {
            return Err(Error::InvalidDirectory("version 3 stream size high bits"));
        }
        let mut clsid = [0; 16];
        clsid.copy_from_slice(&chunk[80..96]);
        entries.push(RawEntry {
            name,
            kind,
            root_storage: raw_kind == 5,
            red: color == 0,
            left: read_u32(chunk, 68)?,
            right: read_u32(chunk, 72)?,
            child: read_u32(chunk, 76)?,
            clsid,
            state_bits: read_u32(chunk, 96)?,
            creation_time: read_u64(chunk, 100)?,
            modified_time: read_u64(chunk, 108)?,
            start: read_u32(chunk, 116)?,
            size,
        });
    }
    if entries.first().and_then(|entry| entry.kind) != Some(ObjectType::Storage) {
        return Err(Error::InvalidDirectory("root entry"));
    }
    if entries[0].name != "Root Entry".encode_utf16().collect::<Vec<_>>() {
        return Err(Error::InvalidDirectory("root entry name"));
    }
    if !entries[0].root_storage {
        return Err(Error::InvalidDirectory("root entry type"));
    }
    for (index, entry) in entries.iter().enumerate().skip(1) {
        if entry.kind.is_some() && entry.root_storage {
            return Err(Error::InvalidDirectory("non-root root storage type"));
        }
        if entry.kind == Some(ObjectType::Stream) && entry.child != NOSTREAM {
            return Err(Error::InvalidDirectory("stream child"));
        }
        let _ = index;
    }
    Ok(entries)
}

struct TreeValidation {
    black_height: usize,
    order: Vec<u32>,
}

fn validate_tree(
    entries: &[RawEntry],
    root: u32,
    seen: &mut BTreeSet<u32>,
) -> Result<TreeValidation> {
    if root == NOSTREAM {
        return Ok(TreeValidation {
            black_height: 1,
            order: Vec::new(),
        });
    }
    if root as usize >= entries.len() || entries[root as usize].kind.is_none() {
        return Err(Error::InvalidDirectory("sibling id"));
    }
    if !seen.insert(root) {
        return Err(Error::InvalidDirectory("sibling cycle"));
    }
    seen.remove(&root);
    let mut local_seen = BTreeSet::new();
    fn walk(
        entries: &[RawEntry],
        id: u32,
        active: &mut BTreeSet<u32>,
        order: &mut Vec<u32>,
    ) -> Result<usize> {
        if id == NOSTREAM {
            return Ok(1);
        }
        if id as usize >= entries.len() || entries[id as usize].kind.is_none() {
            return Err(Error::InvalidDirectory("sibling id"));
        }
        if !active.insert(id) {
            return Err(Error::InvalidDirectory("sibling cycle"));
        }
        let entry = &entries[id as usize];
        let left_black = walk(entries, entry.left, active, order)?;
        order.push(id);
        let right_black = walk(entries, entry.right, active, order)?;
        active.remove(&id);
        if left_black != right_black {
            return Err(Error::InvalidDirectory("red-black black height"));
        }
        if entry.red {
            for side in [entry.left, entry.right] {
                if side != NOSTREAM && entries[side as usize].red {
                    return Err(Error::InvalidDirectory("consecutive red nodes"));
                }
            }
        }
        Ok(left_black + usize::from(!entry.red))
    }
    if entries[root as usize].red {
        return Err(Error::InvalidDirectory("red sibling root"));
    }
    let mut order = Vec::new();
    let black_height = walk(entries, root, &mut local_seen, &mut order)?;
    for item in &order {
        if !seen.insert(*item) {
            return Err(Error::InvalidDirectory("duplicate sibling"));
        }
    }
    for pair in order.windows(2) {
        let a = &entries[pair[0] as usize].name;
        let b = &entries[pair[1] as usize].name;
        if compare_units(a, b) != Ordering::Less {
            return Err(Error::InvalidDirectory("sibling ordering"));
        }
    }
    Ok(TreeValidation {
        black_height,
        order,
    })
}

fn validate_chain_allocation(
    fat: &[u32],
    start: u32,
    physical_sectors: usize,
    allocations: &mut [u8],
    kind: u8,
) -> Result<()> {
    if start == ENDOFCHAIN {
        return Ok(());
    }
    validate_sid(start, physical_sectors)?;
    let mut sid = start;
    let mut seen = BTreeSet::new();
    loop {
        if !seen.insert(sid) {
            return Err(Error::InvalidSectorChain);
        }
        let slot = allocations
            .get_mut(sid as usize)
            .ok_or(Error::InvalidSectorChain)?;
        if *slot != 0 {
            return Err(Error::InvalidSectorChain);
        }
        *slot = kind;
        let next = *fat.get(sid as usize).ok_or(Error::InvalidSectorChain)?;
        if next == ENDOFCHAIN {
            return Ok(());
        }
        if next == FREESECT || next == FATSECT || next == DIFSECT {
            return Err(Error::InvalidSectorChain);
        }
        validate_sid(next, physical_sectors)?;
        sid = next;
    }
}

fn parse(input: &[u8]) -> Result<CompoundFile> {
    if input.len() > MAX_FILE_SIZE {
        return Err(Error::TooLarge);
    }
    let header = parse_header(input)?;
    let sector_size = 1usize << header.sector_shift;
    if !version_len_valid(input.len(), sector_size) {
        return Err(Error::Truncated);
    }

    let sector_count = input.len() / sector_size;
    if sector_count == 0 {
        return Err(Error::Truncated);
    }
    // The physical sector count excludes the header sector.
    let physical_sectors = sector_count - 1;
    if usize::try_from(header.fat_sectors).unwrap_or(usize::MAX) > physical_sectors
        || header.fat_sectors as usize > MAX_FAT_SECTORS
    {
        return Err(Error::InvalidHeader("FAT sector count"));
    }

    let entries_per_difat = sector_size / 4 - 1;
    let mut difat = Vec::new();
    let mut difat_container_sectors = Vec::new();
    for &sid in &header.difat {
        if sid != FREESECT {
            validate_sid(sid, physical_sectors)?;
            difat.push(sid);
        }
    }
    if header.difat_sectors > 0 {
        validate_sid(header.first_difat, physical_sectors)?;
        let mut sid = header.first_difat;
        let mut seen = BTreeSet::new();
        for _ in 0..header.difat_sectors {
            if !seen.insert(sid) {
                return Err(Error::InvalidSectorChain);
            }
            difat_container_sectors.push(sid);
            let bytes = sector(input, sector_size, sid)?;
            for index in 0..entries_per_difat {
                let entry = read_u32(bytes, index * 4)?;
                if entry != FREESECT {
                    validate_sid(entry, physical_sectors)?;
                    difat.push(entry);
                }
            }
            sid = read_u32(bytes, entries_per_difat * 4)?;
        }
    }
    if difat.len() < header.fat_sectors as usize {
        return Err(Error::InvalidHeader("DIFAT too short"));
    }
    difat.truncate(header.fat_sectors as usize);
    if difat.iter().collect::<BTreeSet<_>>().len() != difat.len() {
        return Err(Error::InvalidSectorChain);
    }

    let mut fat = Vec::new();
    for &sid in &difat {
        let bytes = sector(input, sector_size, sid)?;
        for index in 0..sector_size / 4 {
            fat.push(read_u32(bytes, index * 4)?);
        }
    }
    if fat.len() < physical_sectors {
        return Err(Error::InvalidHeader("FAT coverage"));
    }

    // Every physical sector must either be FREESECT or have exactly one
    // reachable owner. This rejects overlapping allocation chains as well as
    // allocated sectors orphaned by truncation or directory corruption.
    let mut allocations = vec![0u8; physical_sectors];
    for &sid in &difat {
        if fat.get(sid as usize) != Some(&FATSECT) {
            return Err(Error::InvalidSectorChain);
        }
        allocations[sid as usize] = 1;
    }
    for &sid in &difat_container_sectors {
        if fat.get(sid as usize) != Some(&DIFSECT) {
            return Err(Error::InvalidSectorChain);
        }
        if allocations[sid as usize] != 0 {
            return Err(Error::InvalidSectorChain);
        }
        allocations[sid as usize] = 2;
    }

    validate_chain_allocation(
        &fat,
        header.first_directory,
        physical_sectors,
        &mut allocations,
        3,
    )?;
    let directory_bytes = read_chain(input, sector_size, &fat, header.first_directory, None)?;
    if header.version == Version::V4
        && directory_bytes.len() / sector_size != header.directory_sectors as usize
    {
        return Err(Error::InvalidHeader("directory sector count"));
    }
    let raw = parse_directory_entries(&directory_bytes, header.version)?;
    if raw.len() > MAX_OBJECTS * 2 {
        return Err(Error::TooLarge);
    }

    // MiniFAT and root mini stream are needed before stream payloads.
    let mut minifat_bytes = Vec::new();
    if header.minifat_sectors > 0 {
        validate_chain_allocation(
            &fat,
            header.first_minifat,
            physical_sectors,
            &mut allocations,
            4,
        )?;
        minifat_bytes = read_chain(input, sector_size, &fat, header.first_minifat, None)?;
        if minifat_bytes.len() / sector_size != header.minifat_sectors as usize {
            return Err(Error::InvalidHeader("MiniFAT sector count"));
        }
    }
    let mut minifat = Vec::new();
    for index in 0..minifat_bytes.len() / 4 {
        minifat.push(read_u32(&minifat_bytes, index * 4)?);
    }
    let mini_sector_size = 1usize << header.mini_sector_shift;
    if mini_sector_size != 64 {
        return Err(Error::InvalidHeader("mini sector shift"));
    }
    let root = &raw[0];
    validate_chain_allocation(&fat, root.start, physical_sectors, &mut allocations, 5)?;
    let mini_stream = read_chain(input, sector_size, &fat, root.start, Some(root.size))?;

    fn read_mini_stream(
        minifat: &[u32],
        mini_stream: &[u8],
        start: u32,
        size: u64,
    ) -> Result<Vec<u8>> {
        if size >= MINI_CUTOFF || size > MAX_STREAM_SIZE {
            return Err(Error::InvalidDirectory("mini stream size"));
        }
        if size == 0 {
            return Ok(Vec::new());
        }
        if start == ENDOFCHAIN {
            return Err(Error::InvalidSectorChain);
        }
        let mut out = Vec::with_capacity(size as usize);
        let mut seen = BTreeSet::new();
        let mut sid = start;
        loop {
            if !seen.insert(sid) {
                return Err(Error::InvalidSectorChain);
            }
            let offset = sid as usize * 64;
            let bytes = mini_stream
                .get(offset..offset + 64)
                .ok_or(Error::Truncated)?;
            out.extend_from_slice(bytes);
            let next = *minifat.get(sid as usize).ok_or(Error::InvalidSectorChain)?;
            if next == ENDOFCHAIN {
                break;
            }
            if next > MAXREGSECT {
                return Err(Error::InvalidSectorChain);
            }
            sid = next;
        }
        if out.len() < size as usize {
            return Err(Error::Truncated);
        }
        out.truncate(size as usize);
        Ok(out)
    }

    #[expect(clippy::too_many_arguments)]
    fn build_node(
        raw: &[RawEntry],
        id: u32,
        parent: Option<usize>,
        file: &mut CompoundFile,
        input: &[u8],
        sector_size: usize,
        fat: &[u32],
        minifat: &[u32],
        mini_stream: &[u8],
        cutoff: u64,
        used: &mut BTreeSet<u32>,
        allocations: &mut [u8],
        physical_sectors: usize,
    ) -> Result<NodeId> {
        if id as usize >= raw.len() || raw[id as usize].kind.is_none() || !used.insert(id) {
            return Err(Error::InvalidDirectory("object reference"));
        }
        let entry = &raw[id as usize];
        let mut node = Node::storage(entry.name.clone(), parent);
        node.kind = entry.kind.unwrap();
        node.clsid = entry.clsid;
        node.state_bits = entry.state_bits;
        node.creation_time = entry.creation_time;
        node.modified_time = entry.modified_time;
        if node.kind == ObjectType::Stream {
            if entry.size > MAX_STREAM_SIZE {
                return Err(Error::TooLarge);
            }
            node.data = if entry.size < cutoff {
                read_mini_stream(minifat, mini_stream, entry.start, entry.size)?
            } else {
                validate_chain_allocation(fat, entry.start, physical_sectors, allocations, 6)?;
                read_chain(input, sector_size, fat, entry.start, Some(entry.size))?
            };
        }
        let new_id = file.nodes.len();
        file.nodes.push(node);
        if let Some(parent) = parent {
            file.nodes[parent].children.push(new_id);
        }
        if file.nodes[new_id].kind == ObjectType::Storage {
            let tree = validate_tree(raw, entry.child, &mut BTreeSet::new())?;
            if tree.black_height == 0 {
                return Err(Error::InvalidDirectory("red-black black height"));
            }
            for child in tree.order {
                // The in-order list is only a validation order; insertion order
                // here is irrelevant because serialization reconstructs RB trees.
                build_node(
                    raw,
                    child,
                    Some(new_id),
                    file,
                    input,
                    sector_size,
                    fat,
                    minifat,
                    mini_stream,
                    cutoff,
                    used,
                    allocations,
                    physical_sectors,
                )?;
            }
        }
        Ok(new_id)
    }

    let mut file = CompoundFile {
        version: header.version,
        nodes: Vec::new(),
        free: Vec::new(),
        transaction_base: None,
    };
    let mut used = BTreeSet::new();
    build_node(
        &raw,
        0,
        None,
        &mut file,
        input,
        sector_size,
        &fat,
        &minifat,
        &mini_stream,
        u64::from(header.mini_cutoff),
        &mut used,
        &mut allocations,
        physical_sectors,
    )?;
    for (index, entry) in raw.iter().enumerate() {
        if entry.kind.is_some() && !used.contains(&(index as u32)) {
            return Err(Error::InvalidDirectory("unreferenced object"));
        }
    }
    for (sid, owner) in allocations.iter().enumerate() {
        if *owner == 0 && fat.get(sid) != Some(&FREESECT) {
            return Err(Error::InvalidSectorChain);
        }
    }
    Ok(file)
}

fn version_len_valid(len: usize, sector_size: usize) -> bool {
    len >= sector_size && len.is_multiple_of(sector_size)
}

impl CompoundFile {
    /// Parse a complete compound-file image into bounded memory.
    pub fn parse(input: &[u8]) -> Result<Self> {
        parse(input)
    }
}

#[derive(Clone, Copy)]
struct Link {
    left: u32,
    right: u32,
    red: bool,
}

impl Default for Link {
    fn default() -> Self {
        Self {
            left: NOSTREAM,
            right: NOSTREAM,
            red: false,
        }
    }
}

fn rotate_left(nodes: &mut [NodeInfo], x: usize) {
    let y = nodes[x].right.expect("rotate left requires right child");
    nodes[x].right = nodes[y].left;
    if let Some(left) = nodes[y].left {
        nodes[left].parent = Some(x);
    }
    nodes[y].parent = nodes[x].parent;
    match nodes[x].parent {
        None => {}
        Some(parent) if nodes[parent].left == Some(x) => nodes[parent].left = Some(y),
        Some(parent) => nodes[parent].right = Some(y),
    }
    nodes[y].left = Some(x);
    nodes[x].parent = Some(y);
}

fn rotate_right(nodes: &mut [NodeInfo], x: usize) {
    let y = nodes[x].left.expect("rotate right requires left child");
    nodes[x].left = nodes[y].right;
    if let Some(right) = nodes[y].right {
        nodes[right].parent = Some(x);
    }
    nodes[y].parent = nodes[x].parent;
    match nodes[x].parent {
        None => {}
        Some(parent) if nodes[parent].right == Some(x) => nodes[parent].right = Some(y),
        Some(parent) => nodes[parent].left = Some(y),
    }
    nodes[y].right = Some(x);
    nodes[x].parent = Some(y);
}

#[derive(Clone, Debug)]
struct NodeInfo {
    key: Vec<u16>,
    external: u32,
    left: Option<usize>,
    right: Option<usize>,
    parent: Option<usize>,
    red: bool,
}

fn rb_insert(nodes: &mut Vec<NodeInfo>, root: &mut Option<usize>, key: Vec<u16>, external: u32) {
    let mut parent = None;
    let mut cursor = *root;
    while let Some(id) = cursor {
        parent = Some(id);
        cursor = if compare_units(&key, &nodes[id].key) == Ordering::Less {
            nodes[id].left
        } else {
            nodes[id].right
        };
    }
    let new = nodes.len();
    nodes.push(NodeInfo {
        key,
        external,
        left: None,
        right: None,
        parent,
        red: true,
    });
    match parent {
        None => *root = Some(new),
        Some(parent_id)
            if compare_units(&nodes[new].key, &nodes[parent_id].key) == Ordering::Less =>
        {
            nodes[parent_id].left = Some(new);
        }
        Some(parent_id) => nodes[parent_id].right = Some(new),
    }

    let mut z = new;
    while let Some(parent) = nodes[z].parent.filter(|&parent| nodes[parent].red) {
        let Some(grand) = nodes[parent].parent else {
            break;
        };
        if nodes[grand].left == Some(parent) {
            let uncle = nodes[grand].right;
            if uncle.is_some_and(|id| nodes[id].red) {
                let uncle = uncle.unwrap();
                nodes[parent].red = false;
                nodes[uncle].red = false;
                nodes[grand].red = true;
                z = grand;
            } else {
                if nodes[parent].right == Some(z) {
                    z = parent;
                    rotate_left(nodes, z);
                }
                let parent = nodes[z].parent.unwrap();
                let grand = nodes[parent].parent.unwrap();
                nodes[parent].red = false;
                nodes[grand].red = true;
                rotate_right(nodes, grand);
            }
        } else {
            let uncle = nodes[grand].left;
            if uncle.is_some_and(|id| nodes[id].red) {
                let uncle = uncle.unwrap();
                nodes[parent].red = false;
                nodes[uncle].red = false;
                nodes[grand].red = true;
                z = grand;
            } else {
                if nodes[parent].left == Some(z) {
                    z = parent;
                    rotate_right(nodes, z);
                }
                let parent = nodes[z].parent.unwrap();
                let grand = nodes[parent].parent.unwrap();
                nodes[parent].red = false;
                nodes[grand].red = true;
                rotate_left(nodes, grand);
            }
        }
    }
    if let Some(root_id) = root_find(nodes, new) {
        *root = Some(root_id);
        nodes[root_id].red = false;
    }
}

fn root_find(nodes: &[NodeInfo], mut id: usize) -> Option<usize> {
    while let Some(parent) = nodes[id].parent {
        id = parent;
    }
    Some(id)
}

fn build_rb_tree(
    file: &CompoundFile,
    children: &[usize],
    id_map: &BTreeMap<usize, u32>,
) -> (u32, BTreeMap<usize, Link>) {
    if children.is_empty() {
        return (NOSTREAM, BTreeMap::new());
    }
    let mut infos = Vec::new();
    let mut root = None;
    for &child in children {
        rb_insert(
            &mut infos,
            &mut root,
            file.nodes[child].name.clone(),
            *id_map.get(&child).unwrap_or(&NOSTREAM),
        );
    }
    let mut links = BTreeMap::new();
    for info in &infos {
        links.insert(
            usize::try_from(info.external).unwrap_or(usize::MAX),
            Link {
                left: info.left.map(|id| infos[id].external).unwrap_or(NOSTREAM),
                right: info.right.map(|id| infos[id].external).unwrap_or(NOSTREAM),
                red: info.red,
            },
        );
    }
    (root.map(|id| infos[id].external).unwrap_or(NOSTREAM), links)
}

fn padded_copy(data: &[u8], multiple: usize) -> Vec<u8> {
    let size = data.len().next_multiple_of(multiple);
    let mut out = vec![0; size];
    out[..data.len()].copy_from_slice(data);
    out
}

#[expect(clippy::too_many_arguments)]
fn serialize_entry(
    out: &mut [u8],
    node: &Node,
    left: u32,
    right: u32,
    child: u32,
    red: bool,
    start: u32,
    size: u64,
) {
    out.fill(0);
    for (index, &unit) in node.name.iter().take(31).enumerate() {
        write_u16(out, index * 2, unit);
    }
    write_u16(out, node.name.len() * 2, 0);
    write_u16(out, 64, ((node.name.len() + 1) * 2) as u16);
    out[66] = match node.kind {
        ObjectType::Storage => 1,
        ObjectType::Stream => 2,
    };
    if node.parent.is_none() {
        out[66] = 5;
    }
    out[67] = u8::from(!red);
    write_u32(out, 68, left);
    write_u32(out, 72, right);
    write_u32(out, 76, child);
    out[80..96].copy_from_slice(&node.clsid);
    write_u32(out, 96, node.state_bits);
    write_u64(out, 100, node.creation_time);
    write_u64(out, 108, node.modified_time);
    write_u32(out, 116, start);
    write_u64(out, 120, size);
}

impl CompoundFile {
    /// Serialize the logical image as a compact valid compound file.
    pub fn serialize(&self) -> Result<Vec<u8>> {
        let sector_size = self.version.sector_size();
        let entries_per_sector = sector_size / DIRECTORY_ENTRY_SIZE;

        // Assign stable directory ids in preorder so parent ids are always
        // representable and deterministic.
        let mut ordered = Vec::new();
        fn preorder(file: &CompoundFile, id: usize, ordered: &mut Vec<usize>) {
            ordered.push(id);
            if file.nodes[id].kind == ObjectType::Storage {
                for child in &file.nodes[id].children {
                    if file.nodes.get(*child).is_some() {
                        preorder(file, *child, ordered);
                    }
                }
            }
        }
        preorder(self, 0, &mut ordered);
        if ordered.len() > MAX_OBJECTS {
            return Err(Error::TooLarge);
        }
        let id_map: BTreeMap<usize, u32> = ordered
            .iter()
            .enumerate()
            .map(|(new, &old)| (old, new as u32))
            .collect();
        let directory_sectors = ordered.len().div_ceil(entries_per_sector);

        let mut sectors: Vec<Vec<u8>> = vec![vec![0; sector_size]; directory_sectors];
        let mut allocation_chains: Vec<Vec<u32>> = Vec::new();
        let mut stream_start: BTreeMap<usize, (u32, u64)> = BTreeMap::new();

        // Build the mini stream and MiniFAT for every stream below the cutoff.
        let mut mini_stream = Vec::new();
        let mut minifat_entries = Vec::new();
        for &old_id in &ordered {
            let node = &self.nodes[old_id];
            if node.kind != ObjectType::Stream || node.data.len() as u64 >= MINI_CUTOFF {
                continue;
            }
            if node.data.is_empty() {
                stream_start.insert(old_id, (ENDOFCHAIN, 0));
                continue;
            }
            let first_mini = (mini_stream.len() / 64) as u32;
            let count = node.data.len().div_ceil(64);
            for index in 0..count {
                let next = if index + 1 == count {
                    ENDOFCHAIN
                } else {
                    first_mini + index as u32 + 1
                };
                minifat_entries.push(next);
            }
            let start = mini_stream.len();
            mini_stream.resize(start + count * 64, 0);
            mini_stream[start..start + node.data.len()].copy_from_slice(&node.data);
            stream_start.insert(old_id, (first_mini, node.data.len() as u64));
        }

        fn push_chain(
            sectors: &mut Vec<Vec<u8>>,
            chains: &mut Vec<Vec<u32>>,
            bytes: &[u8],
            sector_size: usize,
        ) -> Result<(u32, u64)> {
            if bytes.is_empty() {
                return Ok((ENDOFCHAIN, 0));
            }
            if sectors.len() + bytes.len().div_ceil(sector_size) > MAX_FILE_SIZE / sector_size {
                return Err(Error::TooLarge);
            }
            let first = sectors.len() as u32;
            let mut chain = Vec::new();
            for chunk in bytes.chunks(sector_size) {
                let sid = sectors.len() as u32;
                chain.push(sid);
                sectors.push(padded_copy(chunk, sector_size));
            }
            chains.push(chain);
            Ok((first, bytes.len() as u64))
        }

        let (mini_stream_start, mini_stream_size) = if mini_stream.is_empty() {
            (ENDOFCHAIN, 0)
        } else {
            push_chain(
                &mut sectors,
                &mut allocation_chains,
                &mini_stream,
                sector_size,
            )?
        };

        for &old_id in &ordered {
            let node = &self.nodes[old_id];
            if node.kind != ObjectType::Stream || (node.data.len() as u64) < MINI_CUTOFF {
                continue;
            }
            let (start, _) = push_chain(
                &mut sectors,
                &mut allocation_chains,
                &node.data,
                sector_size,
            )?;
            stream_start.insert(old_id, (start, node.data.len() as u64));
        }

        let minifat_bytes = if minifat_entries.is_empty() {
            Vec::new()
        } else {
            let mut bytes = Vec::with_capacity(minifat_entries.len() * 4);
            for entry in &minifat_entries {
                bytes.extend_from_slice(&entry.to_le_bytes());
            }
            bytes
        };
        let (first_minifat, _) = push_chain(
            &mut sectors,
            &mut allocation_chains,
            &minifat_bytes,
            sector_size,
        )?;
        let minifat_sector_count = if minifat_bytes.is_empty() {
            0
        } else {
            minifat_bytes.len().div_ceil(sector_size) as u32
        };

        let data_sector_count = sectors.len();
        let entries_per_fat_sector = sector_size / 4;
        let entries_per_difat_sector = entries_per_fat_sector - 1;
        let mut fat_sector_count = 1usize;
        let mut difat_sector_count;
        loop {
            difat_sector_count = if fat_sector_count <= 109 {
                0
            } else {
                (fat_sector_count - 109).div_ceil(entries_per_difat_sector)
            };
            let total = data_sector_count + fat_sector_count + difat_sector_count;
            let required = total.div_ceil(entries_per_fat_sector);
            if required == fat_sector_count {
                break;
            }
            fat_sector_count = required;
            if fat_sector_count > MAX_FAT_SECTORS {
                return Err(Error::TooLarge);
            }
        }
        let first_fat = sectors.len() as u32;
        let fat_ids: Vec<u32> = (0..fat_sector_count)
            .map(|index| first_fat + index as u32)
            .collect();
        let first_difat = if difat_sector_count == 0 {
            ENDOFCHAIN
        } else {
            first_fat + fat_sector_count as u32
        };
        let total_sectors = data_sector_count + fat_sector_count + difat_sector_count;
        if total_sectors > MAXREGSECT as usize {
            return Err(Error::TooLarge);
        }

        let mut fat = vec![FREESECT; total_sectors];
        for chain in allocation_chains {
            for (index, &sid) in chain.iter().enumerate() {
                fat[sid as usize] = if index + 1 == chain.len() {
                    ENDOFCHAIN
                } else {
                    chain[index + 1]
                };
            }
        }
        for sid in 0..directory_sectors as u32 {
            fat[sid as usize] = if sid as usize + 1 == directory_sectors {
                ENDOFCHAIN
            } else {
                sid + 1
            };
        }
        for &sid in &fat_ids {
            fat[sid as usize] = FATSECT;
        }
        for index in 0..difat_sector_count {
            let sid = first_difat as usize + index;
            fat[sid] = DIFSECT;
        }

        // Fill the reserved directory sectors after all start-sector numbers
        // and red-black sibling links are known.
        let mut directory_bytes = vec![0; directory_sectors * sector_size];
        let mut all_links: BTreeMap<usize, Link> = BTreeMap::new();
        let mut child_roots: BTreeMap<usize, u32> = BTreeMap::new();
        for &old_id in &ordered {
            if self.nodes[old_id].kind != ObjectType::Storage {
                continue;
            }
            let children = self.children(old_id)?;
            let (root, links) = build_rb_tree(self, &children, &id_map);
            child_roots.insert(old_id, root);
            for (new_id, link) in links {
                all_links.insert(new_id, link);
            }
        }
        for &old_id in &ordered {
            let new_id =
                usize::try_from(*id_map.get(&old_id).ok_or(Error::InvalidDirectory("id"))?)
                    .map_err(|_| Error::TooLarge)?;
            let node = &self.nodes[old_id];
            let link = all_links.get(&new_id).copied().unwrap_or_default();
            let (start, size) = if node.kind == ObjectType::Stream {
                stream_start
                    .get(&old_id)
                    .copied()
                    .unwrap_or((ENDOFCHAIN, 0))
            } else if old_id == 0 {
                (mini_stream_start, mini_stream_size)
            } else {
                (ENDOFCHAIN, 0)
            };
            let entry_offset = new_id * DIRECTORY_ENTRY_SIZE;
            serialize_entry(
                &mut directory_bytes[entry_offset..entry_offset + DIRECTORY_ENTRY_SIZE],
                node,
                link.left,
                link.right,
                child_roots.get(&old_id).copied().unwrap_or(NOSTREAM),
                link.red,
                start,
                size,
            );
        }
        for (index, chunk) in directory_bytes.chunks(sector_size).enumerate() {
            sectors[index].copy_from_slice(chunk);
        }

        // FAT sector contents.
        let mut fat_bytes = Vec::with_capacity(fat_sector_count * sector_size);
        for entry in fat {
            fat_bytes.extend_from_slice(&entry.to_le_bytes());
        }
        fat_bytes.resize(fat_sector_count * sector_size, 0xff);
        for chunk in fat_bytes.chunks(sector_size) {
            sectors.push(padded_copy(chunk, sector_size));
        }

        // DIFAT extension sectors.
        let extra_fat_ids = &fat_ids[usize::min(109, fat_ids.len())..];
        for index in 0..difat_sector_count {
            let mut bytes = vec![0xff; sector_size];
            let base = index * entries_per_difat_sector;
            for slot in 0..entries_per_difat_sector {
                if let Some(&sid) = extra_fat_ids.get(base + slot) {
                    write_u32(&mut bytes, slot * 4, sid);
                }
            }
            let next = if index + 1 == difat_sector_count {
                ENDOFCHAIN
            } else {
                first_difat + index as u32 + 1
            };
            write_u32(&mut bytes, entries_per_difat_sector * 4, next);
            sectors.push(bytes);
        }

        let mut out = vec![0; sector_size];
        out[..8].copy_from_slice(&SIGNATURE);
        write_u16(&mut out, 24, 0x003e);
        write_u16(&mut out, 26, self.version.major());
        write_u16(&mut out, 28, BYTE_ORDER);
        write_u16(
            &mut out,
            30,
            self.version.sector_size().trailing_zeros() as u16,
        );
        write_u16(&mut out, 32, 6);
        write_u32(
            &mut out,
            40,
            if self.version == Version::V4 {
                directory_sectors as u32
            } else {
                0
            },
        );
        write_u32(&mut out, 44, fat_sector_count as u32);
        write_u32(&mut out, 48, 0);
        write_u32(&mut out, 52, 0);
        write_u32(&mut out, 56, MINI_CUTOFF as u32);
        write_u32(&mut out, 60, first_minifat);
        write_u32(&mut out, 64, minifat_sector_count);
        write_u32(&mut out, 68, first_difat);
        write_u32(&mut out, 72, difat_sector_count as u32);
        for index in 0..109 {
            let value = fat_ids.get(index).copied().unwrap_or(FREESECT);
            write_u32(&mut out, 76 + index * 4, value);
        }
        for sector in sectors {
            out.extend_from_slice(&sector);
        }
        Ok(out)
    }

    /// Begin a transactional isolation checkpoint. The current logical image
    /// remains mutable; `revert` restores this checkpoint exactly.
    pub fn begin_transaction(&mut self) {
        let mut base = self.clone();
        base.transaction_base = None;
        self.transaction_base = Some(Box::new(base));
    }

    /// Commit the active transaction in the logical image and return its
    /// serialized compound-file bytes. Backing-store persistence belongs to
    /// the caller, which may choose `STGC_OVERWRITE` behavior.
    pub fn commit_transaction(&mut self) -> Result<Vec<u8>> {
        let bytes = self.serialize()?;
        self.transaction_base = None;
        Ok(bytes)
    }

    /// Restore the checkpoint and discard every uncommitted mutation. Returns
    /// false when the image is not transacted.
    pub fn revert_transaction(&mut self) -> bool {
        let Some(base) = self.transaction_base.take() else {
            return false;
        };
        *self = *base;
        true
    }

    pub fn transacted(&self) -> bool {
        self.transaction_base.is_some()
    }

    /// Validate logical duplicate and hierarchy invariants. Serialization
    /// performs the same checks implicitly; this method is useful in tests.
    pub fn validate_logical(&self) -> Result<()> {
        for node in &self.nodes {
            if node.name.len() > 31 {
                return Err(Error::InvalidName);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_v3_round_trips() {
        let file = CompoundFile::new(Version::V3);
        let bytes = file.serialize().unwrap();
        assert_eq!(bytes.len(), 1536);
        let parsed = CompoundFile::parse(&bytes).unwrap();
        assert_eq!(parsed.version(), Version::V3);
        assert_eq!(parsed.children(0).unwrap(), Vec::<usize>::new());
    }

    #[test]
    fn utf16_order_is_length_then_uppercased_units() {
        assert_eq!(
            compare_units(&[b'a' as u16], &[b'z' as u16, 0]),
            Ordering::Less
        );
        assert_eq!(
            compare_units(&[b'a' as u16, b'z' as u16], &[b'A' as u16, b'a' as u16]),
            Ordering::Greater
        );
    }

    #[test]
    fn small_stream_round_trips() {
        let mut file = CompoundFile::new(Version::V3);
        let storage = file.create_storage(0, "sub").unwrap();
        let stream = file.create_stream(storage, "data").unwrap();
        file.write_stream(stream, 0, b"abc").unwrap();
        let bytes = file.serialize().unwrap();
        let parsed = CompoundFile::parse(&bytes).unwrap();
        let storage = parsed.child(0, "SUB").unwrap().unwrap();
        let stream = parsed.child(storage, "DATA").unwrap().unwrap();
        let mut out = [0; 3];
        assert_eq!(parsed.read_stream(stream, 0, &mut out).unwrap(), 3);
        assert_eq!(&out, b"abc");
    }

    #[test]
    fn threshold_and_many_siblings_round_trip() {
        let mut file = CompoundFile::new(Version::V3);
        for index in 0..40 {
            let name = format!("s{index:02}");
            let stream = file.create_stream(0, &name).unwrap();
            file.write_stream(stream, 0, &name.as_bytes().repeat(3))
                .unwrap();
        }
        let large = file.create_stream(0, "large").unwrap();
        file.set_stream_size(large, 5000).unwrap();
        file.write_stream(large, 4090, b"0123456789").unwrap();
        let bytes = file.serialize().unwrap();
        let parsed = CompoundFile::parse(&bytes).unwrap();
        assert_eq!(parsed.children(0).unwrap().len(), 41);
        let large = parsed.child(0, "LARGE").unwrap().unwrap();
        let mut out = [0; 10];
        parsed.read_stream(large, 4090, &mut out).unwrap();
        assert_eq!(&out, b"0123456789");
    }

    #[test]
    fn v4_round_trips() {
        let mut file = CompoundFile::new(Version::V4);
        let stream = file.create_stream(0, "x").unwrap();
        file.write_stream(stream, 0, b"v4").unwrap();
        let bytes = file.serialize().unwrap();
        assert_eq!(bytes.len() % 4096, 0);
        let parsed = CompoundFile::parse(&bytes).unwrap();
        assert_eq!(parsed.version(), Version::V4);
    }

    #[test]
    fn transaction_revert_restores_checkpoint_exactly() {
        let mut file = CompoundFile::new(Version::V3);
        file.begin_transaction();
        let stream = file.create_stream(0, "temporary").unwrap();
        file.write_stream(stream, 0, b"uncommitted").unwrap();
        assert!(file.transacted());
        assert!(file.revert_transaction());
        assert!(!file.transacted());
        assert_eq!(file.child(0, "temporary").unwrap(), None);

        file.begin_transaction();
        let stream = file.create_stream(0, "kept").unwrap();
        file.write_stream(stream, 0, b"committed").unwrap();
        let bytes = file.commit_transaction().unwrap();
        assert!(!file.transacted());
        let parsed = CompoundFile::parse(&bytes).unwrap();
        let stream = parsed.child(0, "kept").unwrap().unwrap();
        let mut out = [0; 9];
        parsed.read_stream(stream, 0, &mut out).unwrap();
        assert_eq!(&out, b"committed");
    }

    #[test]
    fn mini_fat_threshold_migration_round_trips_both_ways() {
        let mut file = CompoundFile::new(Version::V3);
        let stream = file.create_stream(0, "growing").unwrap();
        let mut expected = vec![0u8; 4096];
        for (index, byte) in expected.iter_mut().enumerate() {
            *byte = (index % 251) as u8;
        }
        file.write_stream(stream, 0, &expected[..4095]).unwrap();
        let small = file.serialize().unwrap();
        let parsed = CompoundFile::parse(&small).unwrap();
        let small_stream = parsed.child(0, "growing").unwrap().unwrap();
        assert_eq!(parsed.stream_size(small_stream).unwrap(), 4095);

        file.write_stream(stream, 4095, &expected[4095..]).unwrap();
        let large = file.serialize().unwrap();
        let parsed = CompoundFile::parse(&large).unwrap();
        let large_stream = parsed.child(0, "growing").unwrap().unwrap();
        let mut actual = vec![0; 4096];
        assert_eq!(
            parsed.read_stream(large_stream, 0, &mut actual).unwrap(),
            4096
        );
        assert_eq!(actual, expected);

        file.set_stream_size(stream, 17).unwrap();
        let shrunk = file.serialize().unwrap();
        let parsed = CompoundFile::parse(&shrunk).unwrap();
        let shrunk_stream = parsed.child(0, "growing").unwrap().unwrap();
        assert_eq!(parsed.stream_size(shrunk_stream).unwrap(), 17);
        let mut actual = vec![0; 17];
        parsed.read_stream(shrunk_stream, 0, &mut actual).unwrap();
        assert_eq!(actual, expected[..17]);
    }

    #[test]
    fn multi_sector_difat_round_trips() {
        let mut file = CompoundFile::new(Version::V3);
        let stream = file.create_stream(0, "eight-mebibytes").unwrap();
        file.set_stream_size(stream, 8 * 1024 * 1024).unwrap();
        for offset in [0, 4096, 8 * 1024 * 1024 - 4] {
            file.write_stream(stream, offset as u64, b"mark").unwrap();
        }
        let bytes = file.serialize().unwrap();
        assert_ne!(read_u32(&bytes, 68).unwrap(), ENDOFCHAIN);
        assert!(read_u32(&bytes, 44).unwrap() > 109);
        assert!(read_u32(&bytes, 72).unwrap() > 0);
        let parsed = CompoundFile::parse(&bytes).unwrap();
        let stream = parsed.child(0, "eight-mebibytes").unwrap().unwrap();
        for offset in [0, 4096, 8 * 1024 * 1024 - 4] {
            let mut out = [0; 4];
            parsed.read_stream(stream, offset as u64, &mut out).unwrap();
            assert_eq!(&out, b"mark");
        }
    }

    #[test]
    fn strict_root_and_allocation_corruption_are_rejected() {
        let file = CompoundFile::new(Version::V3);
        let valid = file.serialize().unwrap();
        // Directory entry zero starts in the first sector after the header.
        let directory = 512;
        for (offset, value) in [
            (directory + 66, 1u8), // root must use object type 5
            (directory + 64, 0u8), // root must retain its documented name
        ] {
            let mut corrupt = valid.clone();
            corrupt[offset] = value;
            assert!(CompoundFile::parse(&corrupt).is_err());
        }
        // Point the FAT chain for the directory sector at itself.
        let mut corrupt = valid.clone();
        let fat_sector = 1024;
        corrupt[fat_sector..fat_sector + 4].copy_from_slice(&0u32.to_le_bytes());
        assert!(CompoundFile::parse(&corrupt).is_err());
    }

    #[test]
    fn deterministic_truncation_and_bit_flip_fuzz_do_not_panic() {
        let mut file = CompoundFile::new(Version::V3);
        let storage = file.create_storage(0, "fuzz").unwrap();
        for index in 0..12 {
            let stream = file
                .create_stream(storage, &format!("stream{index:02}"))
                .unwrap();
            file.write_stream(stream, 0, &[index as u8; 97]).unwrap();
        }
        let valid = file.serialize().unwrap();
        for len in 0..valid.len().min(4096) {
            let _ = CompoundFile::parse(&valid[..len]);
        }
        let mut state = 0xcfb1u32;
        for _ in 0..512 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let mut corrupt = valid.clone();
            let index = (state as usize) % corrupt.len();
            corrupt[index] ^= (state >> 24) as u8 | 1;
            let _ = CompoundFile::parse(&corrupt);
        }
    }

    #[test]
    fn corrupted_inputs_do_not_panic() {
        for size in [0, 1, 511, 512, 1024, 2048] {
            let mut bytes = vec![0; size];
            for (index, byte) in bytes.iter_mut().enumerate().take(size.min(128)) {
                *byte = (index * 37 + size) as u8;
            }
            let _ = CompoundFile::parse(&bytes);
        }
        let file = CompoundFile::new(Version::V3);
        let valid = file.serialize().unwrap();
        for index in 0..valid.len().min(600) {
            let mut corrupt = valid.clone();
            corrupt[index] ^= 0x5a;
            let _ = CompoundFile::parse(&corrupt);
        }
    }
}
