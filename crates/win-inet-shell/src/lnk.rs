// SPDX-License-Identifier: GPL-3.0-or-later

//! Microsoft Shell Link (`.lnk`) records from `[MS-SHLLINK]`.
//!
//! The parser and writer cover the complete `ShellLinkHeader`, the optional
//! `LinkTargetIDList`, `LinkInfo` with `VolumeID` and
//! `CommonNetworkRelativeLink`, the five Unicode `StringData` records, and the
//! documented `ExtraData` blocks this runtime creates. Unknown extra blocks are
//! preserved byte for byte. Every length and offset is bounded and checked;
//! a truncated or inconsistent record reports its byte offset.

use std::fmt;

pub const HEADER_SIZE: u32 = 0x4C;
pub const HEADER_LEN: usize = 76;
pub const LINK_CLSID: [u8; 16] = [
    0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];

pub mod flags {
    pub const HAS_LINK_TARGET_ID_LIST: u32 = 0x0000_0001;
    pub const HAS_LINK_INFO: u32 = 0x0000_0002;
    pub const HAS_NAME: u32 = 0x0000_0004;
    pub const HAS_RELATIVE_PATH: u32 = 0x0000_0008;
    pub const HAS_WORKING_DIR: u32 = 0x0000_0010;
    pub const HAS_ARGUMENTS: u32 = 0x0000_0020;
    pub const HAS_ICON_LOCATION: u32 = 0x0000_0040;
    pub const IS_UNICODE: u32 = 0x0000_0080;
    pub const FORCE_NO_LINK_INFO: u32 = 0x0000_0100;
    pub const HAS_EXP_STRING: u32 = 0x0000_0200;
    pub const RUN_IN_SEPARATE_PROCESS: u32 = 0x0000_0400;
    pub const HAS_DARWIN_ID: u32 = 0x0000_1000;
    pub const RUN_AS_USER: u32 = 0x0000_2000;
    pub const HAS_EXP_ICON: u32 = 0x0000_4000;
    pub const NO_PIDL_ALIAS: u32 = 0x0000_8000;
    pub const RUN_WITH_SHIM_LAYER: u32 = 0x0002_0000;
    pub const FORCE_NO_LINK_TRACK: u32 = 0x0004_0000;
    pub const ENABLE_TARGET_METADATA: u32 = 0x0008_0000;
    pub const DISABLE_LINK_PATH_TRACKING: u32 = 0x0010_0000;
    pub const DISABLE_KNOWN_FOLDER_TRACKING: u32 = 0x0020_0000;
    pub const DISABLE_KNOWN_FOLDER_ALIAS: u32 = 0x0040_0000;
    pub const ALLOW_LINK_TO_LINK: u32 = 0x0080_0000;
    pub const UNALIAS_ON_SAVE: u32 = 0x0100_0000;
    pub const PREFER_ENVIRONMENT_PATH: u32 = 0x0200_0000;
    pub const KEEP_LOCAL_ID_LIST_FOR_UNC_TARGET: u32 = 0x0400_0000;
}

pub mod show {
    pub const NORMAL: u32 = 1;
    pub const MAXIMIZED: u32 = 3;
    pub const MINNOACTIVE: u32 = 7;
}

pub mod drive {
    pub const UNKNOWN: u32 = 0;
    pub const NO_ROOT_DIR: u32 = 1;
    pub const REMOVABLE: u32 = 2;
    pub const FIXED: u32 = 3;
    pub const REMOTE: u32 = 4;
    pub const CDROM: u32 = 5;
    pub const RAMDISK: u32 = 6;
}

pub mod block {
    pub const ENVIRONMENT_VARIABLE: u32 = 0xA000_0001;
    pub const CONSOLE: u32 = 0xA000_0002;
    pub const TRACKER: u32 = 0xA000_0003;
    pub const CONSOLE_FE: u32 = 0xA000_0004;
    pub const SPECIAL_FOLDER: u32 = 0xA000_0005;
    pub const DARWIN: u32 = 0xA000_0006;
    pub const ICON_ENVIRONMENT: u32 = 0xA000_0007;
    pub const SHIM: u32 = 0xA000_0008;
    pub const PROPERTY_STORE: u32 = 0xA000_0009;
    pub const KNOWN_FOLDER: u32 = 0xA000_000B;
    pub const VISTA_AND_ABOVE_ID_LIST: u32 = 0xA000_000C;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkError {
    pub offset: usize,
    pub kind: LinkErrorKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkErrorKind {
    Truncated,
    BadHeaderSize,
    BadClsid,
    BadReserved,
    BadFlags,
    BadIdList,
    BadLinkInfo,
    BadVolumeId,
    BadNetworkLink,
    BadStringData,
    BadUtf16,
    BadExtraBlock,
    MissingTerminal,
    TrailingBytes,
    TooLong,
    BadTarget,
}

impl LinkError {
    fn at(offset: usize, kind: LinkErrorKind) -> Self {
        Self { offset, kind }
    }
}

impl fmt::Display for LinkError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self.kind {
            LinkErrorKind::Truncated => "record is truncated",
            LinkErrorKind::BadHeaderSize => "ShellLinkHeader size is not 0x4C",
            LinkErrorKind::BadClsid => "LinkCLSID is not the shell link class",
            LinkErrorKind::BadReserved => "reserved header field is not zero",
            LinkErrorKind::BadFlags => "LinkFlags combination is unsupported",
            LinkErrorKind::BadIdList => "LinkTargetIDList is malformed",
            LinkErrorKind::BadLinkInfo => "LinkInfo is malformed",
            LinkErrorKind::BadVolumeId => "VolumeID is malformed",
            LinkErrorKind::BadNetworkLink => "CommonNetworkRelativeLink is malformed",
            LinkErrorKind::BadStringData => "StringData is malformed",
            LinkErrorKind::BadUtf16 => "string is not valid UTF-16",
            LinkErrorKind::BadExtraBlock => "ExtraData block is malformed",
            LinkErrorKind::MissingTerminal => "ExtraData has no terminal block",
            LinkErrorKind::TrailingBytes => "bytes follow the terminal block",
            LinkErrorKind::TooLong => "a field exceeds its documented size",
            LinkErrorKind::BadTarget => "a write target is invalid",
        };
        write!(formatter, "{text} at offset {}", self.offset)
    }
}

impl std::error::Error for LinkError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeId {
    pub drive_type: u32,
    pub drive_serial_number: u32,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommonNetworkRelativeLink {
    pub valid_device: bool,
    pub valid_net_type: bool,
    pub net_name: String,
    pub device_name: String,
    pub network_provider_type: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkInfo {
    pub volume: Option<VolumeId>,
    pub local_base_path: Option<String>,
    pub network: Option<CommonNetworkRelativeLink>,
    pub common_path_suffix: Option<String>,
}

impl LinkInfo {
    /// The target path LinkInfo describes: the local path or the network
    /// name, then the common suffix.
    pub fn target_path(&self) -> Option<String> {
        let mut target = match (&self.local_base_path, &self.network) {
            (Some(local), _) => local.clone(),
            (None, Some(network)) => network.net_name.clone(),
            (None, None) => return self.common_path_suffix.clone(),
        };
        if let Some(suffix) = &self.common_path_suffix {
            target.push_str(suffix);
        }
        Some(target)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtraData {
    EnvironmentVariable {
        target: String,
    },
    Console(ConsoleData),
    Tracker(TrackerData),
    KnownFolder {
        folder: [u8; 16],
        offset: u32,
    },
    PropertyStore(Vec<u8>),
    SpecialFolder {
        folder: u32,
        offset: u32,
    },
    Shim {
        layer_name: String,
    },
    Darwn {
        application_id: String,
    },
    IconEnvironment {
        target: String,
    },
    VistaAndAboveIdList(Vec<u8>),
    /// A block this crate does not interpret, preserved with its signature.
    Unknown {
        signature: u32,
        data: Vec<u8>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConsoleData {
    pub fill_attributes: u16,
    pub popup_fill_attributes: u16,
    pub screen_buffer_size_x: i16,
    pub screen_buffer_size_y: i16,
    pub window_size_x: i16,
    pub window_size_y: i16,
    pub window_origin_x: i16,
    pub window_origin_y: i16,
    pub font_size: u32,
    pub font_family: u32,
    pub font_weight: u32,
    pub face_name: String,
    pub cursor_size: u32,
    pub full_screen: u32,
    pub quick_edit: u32,
    pub insert_mode: u32,
    pub auto_position: u32,
    pub history_buffer_size: u32,
    pub number_of_history_buffers: u32,
    pub history_no_dup: u32,
    pub color_table: [u32; 16],
}

impl ConsoleData {
    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&block::CONSOLE.to_le_bytes());
        out.extend_from_slice(&self.fill_attributes.to_le_bytes());
        out.extend_from_slice(&self.popup_fill_attributes.to_le_bytes());
        for value in [
            self.screen_buffer_size_x,
            self.screen_buffer_size_y,
            self.window_size_x,
            self.window_size_y,
            self.window_origin_x,
            self.window_origin_y,
        ] {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&self.font_size.to_le_bytes());
        out.extend_from_slice(&self.font_family.to_le_bytes());
        out.extend_from_slice(&self.font_weight.to_le_bytes());
        let mut face = [0u8; 64];
        for (target, source) in face.iter_mut().zip(self.face_name.bytes().take(63)) {
            *target = source;
        }
        out.extend_from_slice(&face);
        for value in [
            self.cursor_size,
            self.full_screen,
            self.quick_edit,
            self.insert_mode,
            self.auto_position,
            self.history_buffer_size,
            self.number_of_history_buffers,
            self.history_no_dup,
        ] {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for value in self.color_table {
            out.extend_from_slice(&value.to_le_bytes());
        }
    }

    fn parse(reader: &mut Reader<'_>) -> Result<Self, LinkError> {
        let start = reader.at;
        let fill_attributes = reader.u16()?;
        let popup_fill_attributes = reader.u16()?;
        let mut sizes = [0i16; 6];
        for value in &mut sizes {
            *value = reader.i16()?;
        }
        let _unused1 = reader.u32()?;
        let _unused2 = reader.u32()?;
        let font_size = reader.u32()?;
        let font_family = reader.u32()?;
        let font_weight = reader.u32()?;
        let face = reader.bytes(64)?;
        let cursor_size = reader.u32()?;
        let full_screen = reader.u32()?;
        let quick_edit = reader.u32()?;
        let insert_mode = reader.u32()?;
        let auto_position = reader.u32()?;
        let history_buffer_size = reader.u32()?;
        let number_of_history_buffers = reader.u32()?;
        let history_no_dup = reader.u32()?;
        let mut color_table = [0u32; 16];
        for value in &mut color_table {
            *value = reader.u32()?;
        }
        if reader.at - start != 0xC4 {
            return Err(LinkError::at(start, LinkErrorKind::BadExtraBlock));
        }
        Ok(Self {
            fill_attributes,
            popup_fill_attributes,
            screen_buffer_size_x: sizes[0],
            screen_buffer_size_y: sizes[1],
            window_size_x: sizes[2],
            window_size_y: sizes[3],
            window_origin_x: sizes[4],
            window_origin_y: sizes[5],
            font_size,
            font_family,
            font_weight,
            face_name: ansi(face),
            cursor_size,
            full_screen,
            quick_edit,
            insert_mode,
            auto_position,
            history_buffer_size,
            number_of_history_buffers,
            history_no_dup,
            color_table,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackerData {
    pub machine_id: [u8; 16],
    pub droid: [u8; 32],
    pub droid_birth: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellLink {
    pub flags: u32,
    pub file_attributes: u32,
    pub creation_time: u64,
    pub access_time: u64,
    pub write_time: u64,
    pub file_size: u32,
    pub icon_index: i32,
    pub show_command: u32,
    pub hot_key: u16,
    /// Raw `LinkTargetIDList` bytes, terminal null item included.
    pub target_id_list: Option<Vec<u8>>,
    pub link_info: Option<LinkInfo>,
    pub name: Option<String>,
    pub relative_path: Option<String>,
    pub working_directory: Option<String>,
    pub arguments: Option<String>,
    pub icon_location: Option<String>,
    pub extra: Vec<ExtraData>,
}

impl Default for ShellLink {
    fn default() -> Self {
        Self {
            flags: flags::IS_UNICODE,
            file_attributes: 0x20,
            creation_time: 0,
            access_time: 0,
            write_time: 0,
            file_size: 0,
            icon_index: 0,
            show_command: show::NORMAL,
            hot_key: 0,
            target_id_list: None,
            link_info: None,
            name: None,
            relative_path: None,
            working_directory: None,
            arguments: None,
            icon_location: None,
            extra: Vec::new(),
        }
    }
}

impl ShellLink {
    pub fn target_path(&self) -> Option<String> {
        self.link_info
            .as_ref()
            .and_then(LinkInfo::target_path)
            .or_else(|| self.relative_path.clone())
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, LinkError> {
        let mut reader = Reader::new(bytes);
        if bytes.len() < HEADER_LEN {
            return Err(LinkError::at(0, LinkErrorKind::Truncated));
        }
        if reader.u32()? != HEADER_SIZE {
            return Err(LinkError::at(0, LinkErrorKind::BadHeaderSize));
        }
        if reader.bytes(16)? != LINK_CLSID {
            return Err(LinkError::at(4, LinkErrorKind::BadClsid));
        }
        let flags = reader.u32()?;
        let file_attributes = reader.u32()?;
        let creation_time = reader.u64()?;
        let access_time = reader.u64()?;
        let write_time = reader.u64()?;
        let file_size = reader.u32()?;
        let icon_index = reader.i32()?;
        let show_command = reader.u32()?;
        let hot_key = reader.u16()?;
        if reader.u16()? != 0 {
            return Err(LinkError::at(62, LinkErrorKind::BadReserved));
        }
        if reader.u32()? != 0 {
            return Err(LinkError::at(64, LinkErrorKind::BadReserved));
        }
        if reader.u32()? != 0 {
            return Err(LinkError::at(68, LinkErrorKind::BadReserved));
        }
        // Unknown flag bits are preserved, not refused: [MS-SHLLINK] defines
        // them as a bit set and a reader must not require a newer version.
        if !matches!(show_command, 0 | 1 | 3 | 7) {
            return Err(LinkError::at(60, LinkErrorKind::BadFlags));
        }

        let target_id_list = if flags & flags::HAS_LINK_TARGET_ID_LIST != 0 {
            let size = reader.u16()? as usize;
            let list = reader.bytes(size)?.to_vec();
            validate_item_id_list(&list, reader.at - size)?;
            Some(list)
        } else {
            None
        };
        let link_info =
            if flags & flags::HAS_LINK_INFO != 0 && flags & flags::FORCE_NO_LINK_INFO == 0 {
                let start = reader.at;
                let size = reader.u32()? as usize;
                if size < 0x1C {
                    return Err(LinkError::at(start, LinkErrorKind::BadLinkInfo));
                }
                reader.at = start;
                let record = reader.bytes(size)?.to_vec();
                Some(parse_link_info(&record, start)?)
            } else {
                None
            };
        let unicode = flags & flags::IS_UNICODE != 0;
        let name = read_optional_string(&mut reader, flags, flags::HAS_NAME, unicode)?;
        let relative_path =
            read_optional_string(&mut reader, flags, flags::HAS_RELATIVE_PATH, unicode)?;
        let working_directory =
            read_optional_string(&mut reader, flags, flags::HAS_WORKING_DIR, unicode)?;
        let arguments = read_optional_string(&mut reader, flags, flags::HAS_ARGUMENTS, unicode)?;
        let icon_location =
            read_optional_string(&mut reader, flags, flags::HAS_ICON_LOCATION, unicode)?;

        let mut extra = Vec::new();
        let mut terminal = false;
        while reader.remaining() > 0 {
            let start = reader.at;
            let size = reader.u32()? as usize;
            if size == 0 {
                terminal = true;
                break;
            }
            if size < 8 {
                return Err(LinkError::at(start, LinkErrorKind::BadExtraBlock));
            }
            let signature = reader.u32()?;
            let body = reader.bytes(size - 8)?;
            extra.push(parse_extra(signature, body, start)?);
        }
        if !terminal {
            return Err(LinkError::at(reader.at, LinkErrorKind::MissingTerminal));
        }
        if reader.remaining() != 0 {
            return Err(LinkError::at(reader.at, LinkErrorKind::TrailingBytes));
        }
        Ok(Self {
            flags,
            file_attributes,
            creation_time,
            access_time,
            write_time,
            file_size,
            icon_index,
            show_command,
            hot_key,
            target_id_list,
            link_info,
            name,
            relative_path,
            working_directory,
            arguments,
            icon_location,
            extra,
        })
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, LinkError> {
        let mut link = self.clone();
        link.flags |= flags::IS_UNICODE;
        link.flags &= !(flags::HAS_LINK_TARGET_ID_LIST
            | flags::HAS_LINK_INFO
            | flags::HAS_NAME
            | flags::HAS_RELATIVE_PATH
            | flags::HAS_WORKING_DIR
            | flags::HAS_ARGUMENTS
            | flags::HAS_ICON_LOCATION);
        if link.target_id_list.is_some() {
            link.flags |= flags::HAS_LINK_TARGET_ID_LIST;
        }
        if link.link_info.is_some() {
            link.flags |= flags::HAS_LINK_INFO;
        }
        for (present, bit) in [
            (link.name.is_some(), flags::HAS_NAME),
            (link.relative_path.is_some(), flags::HAS_RELATIVE_PATH),
            (link.working_directory.is_some(), flags::HAS_WORKING_DIR),
            (link.arguments.is_some(), flags::HAS_ARGUMENTS),
            (link.icon_location.is_some(), flags::HAS_ICON_LOCATION),
        ] {
            if present {
                link.flags |= bit;
            }
        }
        if !matches!(link.show_command, 0 | 1 | 3 | 7) {
            return Err(LinkError::at(60, LinkErrorKind::BadFlags));
        }

        let mut out = Vec::new();
        out.extend_from_slice(&HEADER_SIZE.to_le_bytes());
        out.extend_from_slice(&LINK_CLSID);
        out.extend_from_slice(&link.flags.to_le_bytes());
        out.extend_from_slice(&link.file_attributes.to_le_bytes());
        out.extend_from_slice(&link.creation_time.to_le_bytes());
        out.extend_from_slice(&link.access_time.to_le_bytes());
        out.extend_from_slice(&link.write_time.to_le_bytes());
        out.extend_from_slice(&link.file_size.to_le_bytes());
        out.extend_from_slice(&link.icon_index.to_le_bytes());
        out.extend_from_slice(&link.show_command.to_le_bytes());
        out.extend_from_slice(&link.hot_key.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());

        if let Some(list) = &link.target_id_list {
            validate_item_id_list(list, 0)?;
            let size = u16::try_from(list.len())
                .map_err(|_| LinkError::at(out.len(), LinkErrorKind::TooLong))?;
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(list);
        }
        if let Some(info) = &link.link_info {
            write_link_info(info, &mut out)?;
        }
        write_optional_string(link.name.as_deref(), &mut out)?;
        write_optional_string(link.relative_path.as_deref(), &mut out)?;
        write_optional_string(link.working_directory.as_deref(), &mut out)?;
        write_optional_string(link.arguments.as_deref(), &mut out)?;
        write_optional_string(link.icon_location.as_deref(), &mut out)?;
        for block in &link.extra {
            write_extra(block, &mut out)?;
        }
        out.extend_from_slice(&0u32.to_le_bytes());
        Ok(out)
    }
}

fn read_optional_string(
    reader: &mut Reader<'_>,
    flags: u32,
    bit: u32,
    unicode: bool,
) -> Result<Option<String>, LinkError> {
    if flags & bit == 0 {
        return Ok(None);
    }
    let start = reader.at;
    let count = reader.u16()? as usize;
    if count == 0 {
        return Err(LinkError::at(start, LinkErrorKind::BadStringData));
    }
    if unicode {
        let bytes = reader.bytes(count * 2)?;
        if bytes[bytes.len() - 2..] != [0, 0] {
            return Err(LinkError::at(start, LinkErrorKind::BadStringData));
        }
        let units: Vec<u16> = bytes[..bytes.len() - 2]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        String::from_utf16(&units)
            .map(Some)
            .map_err(|_| LinkError::at(start, LinkErrorKind::BadUtf16))
    } else {
        let bytes = reader.bytes(count)?;
        if bytes[bytes.len() - 1] != 0 {
            return Err(LinkError::at(start, LinkErrorKind::BadStringData));
        }
        Ok(Some(ansi(&bytes[..bytes.len() - 1])))
    }
}

fn write_optional_string(text: Option<&str>, out: &mut Vec<u8>) -> Result<(), LinkError> {
    let Some(text) = text else {
        return Ok(());
    };
    let count = text.encode_utf16().count() + 1;
    let count =
        u16::try_from(count).map_err(|_| LinkError::at(out.len(), LinkErrorKind::TooLong))?;
    out.extend_from_slice(&count.to_le_bytes());
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
    Ok(())
}

fn validate_item_id_list(list: &[u8], base: usize) -> Result<(), LinkError> {
    if list.len() < 2 {
        return Err(LinkError::at(base, LinkErrorKind::BadIdList));
    }
    let mut at = 0;
    loop {
        if at + 2 > list.len() {
            return Err(LinkError::at(base + at, LinkErrorKind::BadIdList));
        }
        let size = u16::from_le_bytes([list[at], list[at + 1]]) as usize;
        if size == 0 {
            return if at + 2 == list.len() {
                Ok(())
            } else {
                Err(LinkError::at(base + at, LinkErrorKind::BadIdList))
            };
        }
        if size < 2 || at + size > list.len() {
            return Err(LinkError::at(base + at, LinkErrorKind::BadIdList));
        }
        at += size;
    }
}

fn write_link_info(info: &LinkInfo, out: &mut Vec<u8>) -> Result<(), LinkError> {
    // The LinkInfo record starts with its size. All offsets in the header are
    // relative to the record start, so they are computed after the body is
    // complete.
    let mut record = vec![0u8; 0x24];
    let header_size = 0x24u32;
    let mut link_flags = 0u32;
    if info.volume.is_some() || info.local_base_path.is_some() {
        link_flags |= 1;
    }
    if info.network.is_some() {
        link_flags |= 2;
    }
    record[4..8].copy_from_slice(&header_size.to_le_bytes());
    record[8..12].copy_from_slice(&link_flags.to_le_bytes());

    if let Some(volume) = &info.volume {
        let offset = u32::try_from(record.len())
            .map_err(|_| LinkError::at(out.len(), LinkErrorKind::TooLong))?;
        record[12..16].copy_from_slice(&offset.to_le_bytes());
        let label = ansi_bytes(&volume.label);
        let mut volume_id = Vec::with_capacity(0x10 + label.len() + 1);
        volume_id.extend_from_slice(&0u32.to_le_bytes());
        volume_id.extend_from_slice(&volume.drive_type.to_le_bytes());
        volume_id.extend_from_slice(&volume.drive_serial_number.to_le_bytes());
        volume_id.extend_from_slice(&0x10u32.to_le_bytes());
        volume_id.extend_from_slice(&label);
        volume_id.push(0);
        let size = u32::try_from(volume_id.len())
            .map_err(|_| LinkError::at(out.len(), LinkErrorKind::TooLong))?;
        volume_id[0..4].copy_from_slice(&size.to_le_bytes());
        record.extend_from_slice(&volume_id);
    }
    if let Some(path) = &info.local_base_path {
        let offset = u32::try_from(record.len())
            .map_err(|_| LinkError::at(out.len(), LinkErrorKind::TooLong))?;
        record[16..20].copy_from_slice(&offset.to_le_bytes());
        record.extend_from_slice(&ansi_bytes(path));
        record.push(0);
        let unicode_offset = u32::try_from(record.len())
            .map_err(|_| LinkError::at(out.len(), LinkErrorKind::TooLong))?;
        record[28..32].copy_from_slice(&unicode_offset.to_le_bytes());
        for unit in path.encode_utf16() {
            record.extend_from_slice(&unit.to_le_bytes());
        }
        record.extend_from_slice(&0u16.to_le_bytes());
    }
    if let Some(network) = &info.network {
        let offset = u32::try_from(record.len())
            .map_err(|_| LinkError::at(out.len(), LinkErrorKind::TooLong))?;
        record[20..24].copy_from_slice(&offset.to_le_bytes());
        let net = ansi_bytes(&network.net_name);
        let device = ansi_bytes(&network.device_name);
        let mut link = vec![0u8; 0x1C];
        let mut flags = u32::from(network.valid_device);
        if network.valid_net_type {
            flags |= 2;
        }
        link[4..8].copy_from_slice(&flags.to_le_bytes());
        link[8..12].copy_from_slice(&0x1Cu32.to_le_bytes());
        let device_offset = if network.valid_device {
            0x1C + net.len() as u32 + 1
        } else {
            0
        };
        link[12..16].copy_from_slice(&device_offset.to_le_bytes());
        link[16..20].copy_from_slice(&network.network_provider_type.to_le_bytes());
        let mut ansi_end = 0x1C;
        link.extend_from_slice(&net);
        link.push(0);
        ansi_end += net.len() as u32 + 1;
        if network.valid_device {
            link.extend_from_slice(&device);
            link.push(0);
            ansi_end += device.len() as u32 + 1;
        }
        link[20..24].copy_from_slice(&ansi_end.to_le_bytes());
        for unit in network.net_name.encode_utf16() {
            link.extend_from_slice(&unit.to_le_bytes());
        }
        link.extend_from_slice(&0u16.to_le_bytes());
        let device_unicode = if network.valid_device {
            let at = ansi_end + net.len() as u32 * 2 + 2;
            for unit in network.device_name.encode_utf16() {
                link.extend_from_slice(&unit.to_le_bytes());
            }
            link.extend_from_slice(&0u16.to_le_bytes());
            at
        } else {
            0
        };
        link[24..28].copy_from_slice(&device_unicode.to_le_bytes());
        let size = u32::try_from(link.len())
            .map_err(|_| LinkError::at(out.len(), LinkErrorKind::TooLong))?;
        link[0..4].copy_from_slice(&size.to_le_bytes());
        record.extend_from_slice(&link);
    }
    let suffix = info.common_path_suffix.clone().unwrap_or_default();
    let offset = u32::try_from(record.len())
        .map_err(|_| LinkError::at(out.len(), LinkErrorKind::TooLong))?;
    record[24..28].copy_from_slice(&offset.to_le_bytes());
    record.extend_from_slice(&ansi_bytes(&suffix));
    record.push(0);
    let unicode_offset = u32::try_from(record.len())
        .map_err(|_| LinkError::at(out.len(), LinkErrorKind::TooLong))?;
    record[32..36].copy_from_slice(&unicode_offset.to_le_bytes());
    for unit in suffix.encode_utf16() {
        record.extend_from_slice(&unit.to_le_bytes());
    }
    record.extend_from_slice(&0u16.to_le_bytes());

    let total = u32::try_from(record.len())
        .map_err(|_| LinkError::at(out.len(), LinkErrorKind::TooLong))?;
    record[0..4].copy_from_slice(&total.to_le_bytes());
    out.extend_from_slice(&record);
    Ok(())
}

fn parse_link_info(record: &[u8], base: usize) -> Result<LinkInfo, LinkError> {
    if record.len() < 0x1C {
        return Err(LinkError::at(base, LinkErrorKind::BadLinkInfo));
    }
    let dword = |at: usize| -> Result<u32, LinkError> {
        record
            .get(at..at + 4)
            .map(|bytes| u32::from_le_bytes(bytes.try_into().expect("four bytes")))
            .ok_or(LinkError::at(base + at, LinkErrorKind::BadLinkInfo))
    };
    let size = dword(0)? as usize;
    if size != record.len() {
        return Err(LinkError::at(base, LinkErrorKind::BadLinkInfo));
    }
    let header_size = dword(4)? as usize;
    if header_size < 0x1C || header_size > record.len() {
        return Err(LinkError::at(base, LinkErrorKind::BadLinkInfo));
    }
    let link_flags = dword(8)?;
    if link_flags & !0x3 != 0 {
        return Err(LinkError::at(base + 8, LinkErrorKind::BadLinkInfo));
    }
    let volume_offset = dword(12)? as usize;
    let local_offset = dword(16)? as usize;
    let network_offset = dword(20)? as usize;
    let suffix_offset = dword(24)? as usize;
    let local_unicode = if header_size >= 0x24 && link_flags & 1 != 0 {
        Some(dword(28)? as usize)
    } else {
        None
    };
    let suffix_unicode = if header_size >= 0x24 {
        Some(dword(32)? as usize)
    } else {
        None
    };
    let string_at = |offset: usize| -> Result<String, LinkError> {
        if offset == 0 {
            return Err(LinkError::at(base, LinkErrorKind::BadLinkInfo));
        }
        ansi_terminated(record, offset)
            .map_err(|_| LinkError::at(base + offset, LinkErrorKind::BadLinkInfo))
    };
    let wide_at = |offset: usize| -> Result<String, LinkError> {
        wide_terminated(record, offset)
            .map_err(|_| LinkError::at(base + offset, LinkErrorKind::BadStringData))
    };

    let volume = if volume_offset != 0 {
        Some(parse_volume_id(record, volume_offset, base)?)
    } else {
        None
    };
    let local_base_path = if link_flags & 1 != 0 && local_offset != 0 {
        let unicode = match local_unicode {
            Some(offset) if offset != 0 => Some(wide_at(offset)?),
            _ => None,
        };
        Some(unicode.unwrap_or(string_at(local_offset)?))
    } else {
        None
    };
    let network = if link_flags & 2 != 0 && network_offset != 0 {
        Some(parse_network_link(record, network_offset, base)?)
    } else {
        None
    };
    let common_path_suffix = if suffix_offset != 0 {
        let unicode = match suffix_unicode {
            Some(offset) if offset != 0 => Some(wide_at(offset)?),
            _ => None,
        };
        Some(unicode.unwrap_or(string_at(suffix_offset)?))
    } else {
        None
    };
    Ok(LinkInfo {
        volume,
        local_base_path,
        network,
        common_path_suffix,
    })
}

fn parse_volume_id(body: &[u8], offset: usize, base: usize) -> Result<VolumeId, LinkError> {
    let slice = body
        .get(offset..)
        .ok_or(LinkError::at(base + offset, LinkErrorKind::BadVolumeId))?;
    if slice.len() < 0x10 {
        return Err(LinkError::at(base + offset, LinkErrorKind::BadVolumeId));
    }
    let dword = |at: usize| u32::from_le_bytes(slice[at..at + 4].try_into().expect("four bytes"));
    let size = dword(0) as usize;
    if size < 0x10 || size > slice.len() {
        return Err(LinkError::at(base + offset, LinkErrorKind::BadVolumeId));
    }
    let drive_type = dword(4);
    let drive_serial_number = dword(8);
    let label_offset = dword(12) as usize;
    let label = if label_offset == 0 || label_offset >= size {
        String::new()
    } else if label_offset == 0x14 && size >= 0x18 {
        let unicode_offset =
            u32::from_le_bytes(slice[16..20].try_into().expect("four bytes")) as usize;
        wide_terminated(&slice[..size], unicode_offset)
            .map_err(|_| LinkError::at(base + offset + 16, LinkErrorKind::BadVolumeId))?
    } else {
        ansi_terminated(&slice[..size], label_offset)
            .map_err(|_| LinkError::at(base + offset + label_offset, LinkErrorKind::BadVolumeId))?
    };
    Ok(VolumeId {
        drive_type,
        drive_serial_number,
        label,
    })
}

fn parse_network_link(
    body: &[u8],
    offset: usize,
    base: usize,
) -> Result<CommonNetworkRelativeLink, LinkError> {
    let slice = body
        .get(offset..)
        .ok_or(LinkError::at(base + offset, LinkErrorKind::BadNetworkLink))?;
    if slice.len() < 0x0C {
        return Err(LinkError::at(base + offset, LinkErrorKind::BadNetworkLink));
    }
    let dword = |at: usize| u32::from_le_bytes(slice[at..at + 4].try_into().expect("four bytes"));
    let size = dword(0) as usize;
    if size < 0x0C || size > slice.len() {
        return Err(LinkError::at(base + offset, LinkErrorKind::BadNetworkLink));
    }
    let link_flags = dword(4);
    if link_flags & !0x3 != 0 {
        return Err(LinkError::at(
            base + offset + 4,
            LinkErrorKind::BadNetworkLink,
        ));
    }
    let net_offset = dword(8) as usize;
    let device_offset = dword(12) as usize;
    let provider_offset = 16;
    if slice.len() < 0x14 {
        return Err(LinkError::at(base + offset, LinkErrorKind::BadNetworkLink));
    }
    let network_provider_type = dword(provider_offset);
    let unicode_offsets = if size >= 0x1C {
        Some((dword(20) as usize, dword(24) as usize))
    } else {
        None
    };
    let slice = &slice[..size];
    let net_name = match unicode_offsets {
        Some((net, _)) if net != 0 => wide_terminated(slice, net)
            .map_err(|_| LinkError::at(base + offset + net, LinkErrorKind::BadNetworkLink))?,
        _ => ansi_terminated(slice, net_offset).map_err(|_| {
            LinkError::at(base + offset + net_offset, LinkErrorKind::BadNetworkLink)
        })?,
    };
    let device_name = if link_flags & 1 != 0 {
        match unicode_offsets {
            Some((_, device)) if device != 0 => wide_terminated(slice, device).map_err(|_| {
                LinkError::at(base + offset + device, LinkErrorKind::BadNetworkLink)
            })?,
            _ => ansi_terminated(slice, device_offset).map_err(|_| {
                LinkError::at(base + offset + device_offset, LinkErrorKind::BadNetworkLink)
            })?,
        }
    } else {
        String::new()
    };
    Ok(CommonNetworkRelativeLink {
        valid_device: link_flags & 1 != 0,
        valid_net_type: link_flags & 2 != 0,
        net_name,
        device_name,
        network_provider_type,
    })
}

fn parse_extra(signature: u32, body: &[u8], base: usize) -> Result<ExtraData, LinkError> {
    let total = body.len() + 8;
    let exact = |expected: usize| -> Result<(), LinkError> {
        if total == expected {
            Ok(())
        } else {
            Err(LinkError::at(base, LinkErrorKind::BadExtraBlock))
        }
    };
    match signature {
        block::ENVIRONMENT_VARIABLE => {
            exact(0x314)?;
            Ok(ExtraData::EnvironmentVariable {
                target: block_string(body, 0)?,
            })
        }
        block::ICON_ENVIRONMENT => {
            exact(0x314)?;
            Ok(ExtraData::IconEnvironment {
                target: block_string(body, 0)?,
            })
        }
        block::DARWIN => {
            exact(0x314)?;
            Ok(ExtraData::Darwn {
                application_id: block_string(body, 0)?,
            })
        }
        block::CONSOLE => {
            exact(0xCC)?;
            let mut reader = Reader::new(body);
            Ok(ExtraData::Console(ConsoleData::parse(&mut reader)?))
        }
        block::TRACKER => {
            exact(0x60)?;
            if body.len() < 0x58 {
                return Err(LinkError::at(base, LinkErrorKind::BadExtraBlock));
            }
            let mut machine_id = [0u8; 16];
            machine_id.copy_from_slice(&body[8..24]);
            let mut droid = [0u8; 32];
            droid.copy_from_slice(&body[24..56]);
            let mut droid_birth = [0u8; 32];
            droid_birth.copy_from_slice(&body[56..88]);
            Ok(ExtraData::Tracker(TrackerData {
                machine_id,
                droid,
                droid_birth,
            }))
        }
        block::KNOWN_FOLDER => {
            exact(0x1C)?;
            let mut folder = [0u8; 16];
            folder.copy_from_slice(&body[..16]);
            let offset = u32::from_le_bytes(body[16..20].try_into().expect("four bytes"));
            Ok(ExtraData::KnownFolder { folder, offset })
        }
        block::SPECIAL_FOLDER => {
            exact(0x10)?;
            let folder = u32::from_le_bytes(body[..4].try_into().expect("four bytes"));
            let offset = u32::from_le_bytes(body[4..8].try_into().expect("four bytes"));
            Ok(ExtraData::SpecialFolder { folder, offset })
        }
        block::SHIM => {
            if total < 0x0C {
                return Err(LinkError::at(base, LinkErrorKind::BadExtraBlock));
            }
            let units = u32::from_le_bytes(body[..4].try_into().expect("four bytes")) as usize;
            let bytes = body
                .get(4..4 + units * 2)
                .ok_or(LinkError::at(base, LinkErrorKind::BadExtraBlock))?;
            let layer_name =
                decode_utf16(bytes).map_err(|_| LinkError::at(base, LinkErrorKind::BadUtf16))?;
            Ok(ExtraData::Shim { layer_name })
        }
        block::PROPERTY_STORE => Ok(ExtraData::PropertyStore(body.to_vec())),
        block::VISTA_AND_ABOVE_ID_LIST => {
            validate_item_id_list(body, base + 8)?;
            Ok(ExtraData::VistaAndAboveIdList(body.to_vec()))
        }
        other => Ok(ExtraData::Unknown {
            signature: other,
            data: body.to_vec(),
        }),
    }
}

fn write_extra(block: &ExtraData, out: &mut Vec<u8>) -> Result<(), LinkError> {
    let start = out.len();
    out.extend_from_slice(&0u32.to_le_bytes());
    match block {
        ExtraData::EnvironmentVariable { target } => {
            out.extend_from_slice(&block::ENVIRONMENT_VARIABLE.to_le_bytes());
            write_block_string(target, out);
        }
        ExtraData::IconEnvironment { target } => {
            out.extend_from_slice(&block::ICON_ENVIRONMENT.to_le_bytes());
            write_block_string(target, out);
        }
        ExtraData::Darwn { application_id } => {
            out.extend_from_slice(&block::DARWIN.to_le_bytes());
            write_block_string(application_id, out);
        }
        ExtraData::Console(data) => data.write(out),
        ExtraData::Tracker(data) => {
            out.extend_from_slice(&block::TRACKER.to_le_bytes());
            out.extend_from_slice(&0x58u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&data.machine_id);
            out.extend_from_slice(&data.droid);
            out.extend_from_slice(&data.droid_birth);
        }
        ExtraData::KnownFolder { folder, offset } => {
            out.extend_from_slice(&block::KNOWN_FOLDER.to_le_bytes());
            out.extend_from_slice(folder);
            out.extend_from_slice(&offset.to_le_bytes());
        }
        ExtraData::SpecialFolder { folder, offset } => {
            out.extend_from_slice(&block::SPECIAL_FOLDER.to_le_bytes());
            out.extend_from_slice(&folder.to_le_bytes());
            out.extend_from_slice(&offset.to_le_bytes());
        }
        ExtraData::Shim { layer_name } => {
            let units: Vec<u16> = layer_name.encode_utf16().collect();
            out.extend_from_slice(&block::SHIM.to_le_bytes());
            out.extend_from_slice(&(units.len() as u32).to_le_bytes());
            for unit in units {
                out.extend_from_slice(&unit.to_le_bytes());
            }
        }
        ExtraData::PropertyStore(data) => {
            out.extend_from_slice(&block::PROPERTY_STORE.to_le_bytes());
            out.extend_from_slice(data);
        }
        ExtraData::VistaAndAboveIdList(list) => {
            validate_item_id_list(list, 0)?;
            out.extend_from_slice(&block::VISTA_AND_ABOVE_ID_LIST.to_le_bytes());
            out.extend_from_slice(list);
        }
        ExtraData::Unknown { signature, data } => {
            out.extend_from_slice(&signature.to_le_bytes());
            out.extend_from_slice(data);
        }
    }
    let size = u32::try_from(out.len() - start)
        .map_err(|_| LinkError::at(start, LinkErrorKind::TooLong))?;
    out[start..start + 4].copy_from_slice(&size.to_le_bytes());
    Ok(())
}

fn write_block_string(text: &str, out: &mut Vec<u8>) {
    let mut ansi = [0u8; 260];
    for (target, source) in ansi.iter_mut().zip(text.bytes().take(259)) {
        *target = source;
    }
    out.extend_from_slice(&ansi);
    let mut wide = [0u8; 520];
    for (index, unit) in text.encode_utf16().take(259).enumerate() {
        wide[index * 2..index * 2 + 2].copy_from_slice(&unit.to_le_bytes());
    }
    out.extend_from_slice(&wide);
}

fn block_string(body: &[u8], offset: usize) -> Result<String, LinkError> {
    let ansi = ansi_terminated(&body[offset..offset + 260], 0).unwrap_or_default();
    let wide = wide_terminated(&body[offset + 260..offset + 780], 0).unwrap_or_default();
    Ok(if wide.is_empty() { ansi } else { wide })
}

fn ansi_bytes(text: &str) -> Vec<u8> {
    text.bytes()
        .map(|byte| if byte.is_ascii() { byte } else { b'?' })
        .collect()
}

fn ansi(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn ansi_terminated(bytes: &[u8], offset: usize) -> Result<String, ()> {
    let tail = bytes.get(offset..).ok_or(())?;
    let end = tail.iter().position(|byte| *byte == 0).ok_or(())?;
    Ok(ansi(&tail[..end]))
}

fn wide_terminated(bytes: &[u8], offset: usize) -> Result<String, ()> {
    let tail = bytes.get(offset..).ok_or(())?;
    let mut end = None;
    let mut index = 0;
    while index + 1 < tail.len() {
        if tail[index] == 0 && tail[index + 1] == 0 {
            end = Some(index);
            break;
        }
        index += 2;
    }
    decode_utf16(&tail[..end.ok_or(())?]).map_err(|_| ())
}

fn decode_utf16(bytes: &[u8]) -> Result<String, ()> {
    if !bytes.len().is_multiple_of(2) {
        return Err(());
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    String::from_utf16(&units).map_err(|_| ())
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.at)
    }

    fn bytes(&mut self, len: usize) -> Result<&'a [u8], LinkError> {
        let end = self
            .at
            .checked_add(len)
            .ok_or(LinkError::at(self.at, LinkErrorKind::Truncated))?;
        let slice = self
            .bytes
            .get(self.at..end)
            .ok_or(LinkError::at(self.at, LinkErrorKind::Truncated))?;
        self.at = end;
        Ok(slice)
    }

    fn u16(&mut self) -> Result<u16, LinkError> {
        Ok(u16::from_le_bytes(
            self.bytes(2)?.try_into().expect("two bytes"),
        ))
    }

    fn i16(&mut self) -> Result<i16, LinkError> {
        Ok(i16::from_le_bytes(
            self.bytes(2)?.try_into().expect("two bytes"),
        ))
    }

    fn u32(&mut self) -> Result<u32, LinkError> {
        Ok(u32::from_le_bytes(
            self.bytes(4)?.try_into().expect("four bytes"),
        ))
    }

    fn i32(&mut self) -> Result<i32, LinkError> {
        Ok(i32::from_le_bytes(
            self.bytes(4)?.try_into().expect("four bytes"),
        ))
    }

    fn u64(&mut self) -> Result<u64, LinkError> {
        Ok(u64::from_le_bytes(
            self.bytes(8)?.try_into().expect("eight bytes"),
        ))
    }
}
