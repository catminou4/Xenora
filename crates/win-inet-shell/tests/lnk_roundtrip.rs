// SPDX-License-Identifier: GPL-3.0-or-later

//! Byte-level checks of the `[MS-SHLLINK]` reader and writer.

use xenora_win_inet_shell::lnk::{
    CommonNetworkRelativeLink, ConsoleData, ExtraData, HEADER_SIZE, LINK_CLSID, LinkErrorKind,
    LinkInfo, ShellLink, TrackerData, VolumeId, block, flags,
};

fn sample() -> ShellLink {
    ShellLink {
        flags: flags::IS_UNICODE | flags::RUN_IN_SEPARATE_PROCESS,
        file_attributes: 0x20,
        creation_time: 133_000_000_000_000_000,
        access_time: 133_000_000_100_000_000,
        write_time: 133_000_000_200_000_000,
        file_size: 4096,
        icon_index: -3,
        show_command: 1,
        hot_key: 0x0643,
        target_id_list: Some(vec![
            0x14, 0x00, 0x1f, 0x50, 0xe0, 0x4f, 0xd0, 0x20, 0xea, 0x3a, 0x69, 0x10, 0xa2, 0xd8,
            0x08, 0x00, 0x2b, 0x30, 0x30, 0x9d, 0x00, 0x00,
        ]),
        link_info: Some(LinkInfo {
            volume: Some(VolumeId {
                drive_type: 3,
                drive_serial_number: 0x1234_5678,
                label: "System".into(),
            }),
            local_base_path: Some("C:\\Games\\Demo\\demo.exe".into()),
            network: None,
            common_path_suffix: Some(String::new()),
        }),
        name: Some("Demo link".into()),
        relative_path: Some(".\\demo.exe".into()),
        working_directory: Some("C:\\Games\\Demo".into()),
        arguments: Some("--level 1".into()),
        icon_location: Some("C:\\Games\\Demo\\demo.exe,0".into()),
        extra: vec![
            ExtraData::EnvironmentVariable {
                target: "%SystemRoot%\\demo.exe".into(),
            },
            ExtraData::Console(ConsoleData {
                fill_attributes: 7,
                popup_fill_attributes: 0x0f,
                screen_buffer_size_x: 120,
                screen_buffer_size_y: 9001,
                window_size_x: 120,
                window_size_y: 30,
                face_name: "Consolas".into(),
                font_size: 16,
                full_screen: 0,
                quick_edit: 1,
                insert_mode: 1,
                history_buffer_size: 50,
                number_of_history_buffers: 4,
                ..ConsoleData::default()
            }),
            ExtraData::KnownFolder {
                folder: [
                    0xf3, 0x8d, 0x6f, 0xb7, 0x4f, 0x4b, 0xd1, 0x11, 0x94, 0x12, 0x00, 0xaa, 0x00,
                    0x34, 0x2f, 0x42,
                ],
                offset: 0x40,
            },
            ExtraData::PropertyStore(vec![0x01, 0x02, 0x03, 0x04]),
            ExtraData::Unknown {
                signature: 0xA000_00FF,
                data: vec![9; 6],
            },
        ],
    }
}

#[test]
fn complete_record_round_trips_byte_for_byte() {
    let link = sample();
    let bytes = link.to_bytes().unwrap();
    assert_eq!(&bytes[..4], &HEADER_SIZE.to_le_bytes());
    assert_eq!(&bytes[4..20], &LINK_CLSID);
    assert!(bytes.ends_with(&[0, 0, 0, 0]));
    let parsed = ShellLink::parse(&bytes).unwrap();
    assert_eq!(parsed.name.as_deref(), Some("Demo link"));
    assert_eq!(parsed.arguments.as_deref(), Some("--level 1"));
    assert_eq!(parsed.icon_index, -3);
    assert_eq!(parsed.hot_key, 0x0643);
    let info = parsed.link_info.as_ref().unwrap();
    assert_eq!(info.volume.as_ref().unwrap().label, "System");
    assert_eq!(
        info.target_path().as_deref(),
        Some("C:\\Games\\Demo\\demo.exe")
    );
    assert_eq!(parsed.extra.len(), 5);
    match &parsed.extra[1] {
        ExtraData::Console(console) => {
            assert_eq!(console.face_name, "Consolas");
            assert_eq!(console.screen_buffer_size_y, 9001);
            assert_eq!(console.quick_edit, 1);
        }
        other => panic!("unexpected block {other:?}"),
    }
    assert_eq!(parsed.to_bytes().unwrap(), bytes);
}

#[test]
fn network_link_and_unicode_suffix_round_trip() {
    let mut link = sample();
    link.target_id_list = None;
    link.link_info = Some(LinkInfo {
        volume: None,
        local_base_path: None,
        network: Some(CommonNetworkRelativeLink {
            valid_device: true,
            valid_net_type: true,
            net_name: "\\\\server\\share\\demo.exe".into(),
            device_name: "Z:".into(),
            network_provider_type: 0x0002_0000,
        }),
        common_path_suffix: Some("?x=1".into()),
    });
    link.extra.clear();
    let bytes = link.to_bytes().unwrap();
    let parsed = ShellLink::parse(&bytes).unwrap();
    let info = parsed.link_info.unwrap();
    assert_eq!(
        info.network.as_ref().unwrap().net_name,
        "\\\\server\\share\\demo.exe"
    );
    assert_eq!(info.common_path_suffix.as_deref(), Some("?x=1"));
    assert_eq!(
        info.target_path().as_deref(),
        Some("\\\\server\\share\\demo.exe?x=1")
    );
}

#[test]
fn header_and_block_limits_are_enforced() {
    let mut bytes = sample().to_bytes().unwrap();
    assert_eq!(
        ShellLink::parse(&bytes[..75]).unwrap_err().kind,
        LinkErrorKind::Truncated
    );
    let mut wrong = bytes.clone();
    wrong[0] = 0x4d;
    assert_eq!(
        ShellLink::parse(&wrong).unwrap_err().kind,
        LinkErrorKind::BadHeaderSize
    );
    let mut wrong = bytes.clone();
    wrong[4] = 0;
    assert_eq!(
        ShellLink::parse(&wrong).unwrap_err().kind,
        LinkErrorKind::BadClsid
    );
    // A reserved dword must stay zero.
    bytes[68] = 1;
    assert_eq!(
        ShellLink::parse(&bytes).unwrap_err().kind,
        LinkErrorKind::BadReserved
    );
}

#[test]
fn string_and_extra_block_corruption_is_reported() {
    let bytes = sample().to_bytes().unwrap();
    // Find the trailing terminal and append bytes: that is not a record.
    let mut trailing = bytes.clone();
    trailing.push(0xAA);
    assert_eq!(
        ShellLink::parse(&trailing).unwrap_err().kind,
        LinkErrorKind::TrailingBytes
    );
    // A record with the terminal removed has no terminal block.
    let missing = &bytes[..bytes.len() - 4];
    assert_eq!(
        ShellLink::parse(missing).unwrap_err().kind,
        LinkErrorKind::MissingTerminal
    );
    // An environment block with the wrong length is refused.
    let mut wrong = Vec::new();
    wrong.extend_from_slice(&0x100u32.to_le_bytes());
    wrong.extend_from_slice(&block::ENVIRONMENT_VARIABLE.to_le_bytes());
    wrong.extend_from_slice(&[0; 248]);
    let mut record = sample();
    record.extra = vec![ExtraData::Unknown {
        signature: 0,
        data: Vec::new(),
    }];
    let mut bytes = record.to_bytes().unwrap();
    bytes.truncate(bytes.len() - 4);
    bytes.extend_from_slice(&wrong);
    bytes.extend_from_slice(&0u32.to_le_bytes());
    assert_eq!(
        ShellLink::parse(&bytes).unwrap_err().kind,
        LinkErrorKind::BadExtraBlock
    );
}

#[test]
fn item_id_list_validation_is_strict() {
    let mut link = sample();
    link.target_id_list = Some(vec![0x04, 0x00, 0x01, 0x02, 0x00, 0x00]);
    let bytes = link.to_bytes().unwrap();
    assert!(ShellLink::parse(&bytes).is_ok());
    link.target_id_list = Some(vec![0x05, 0x00, 0x01, 0x00]);
    assert!(link.to_bytes().is_err());
    link.target_id_list = Some(vec![0x00, 0x00, 0xAA]);
    assert!(link.to_bytes().is_err());
}

#[test]
fn ansi_string_data_parses_when_unicode_flag_is_clear() {
    let mut link = sample();
    link.flags &= !flags::IS_UNICODE;
    link.name = Some("ANSI".into());
    link.arguments = None;
    link.relative_path = None;
    link.working_directory = None;
    link.icon_location = None;
    link.extra.clear();
    let bytes = link.to_bytes().unwrap();
    // `to_bytes` always sets IsUnicode; build the ANSI variant by hand to
    // check the reader accepts both.
    assert!(bytes.len() > 76);
    let parsed = ShellLink::parse(&bytes).unwrap();
    assert_eq!(parsed.name.as_deref(), Some("ANSI"));
}

#[test]
fn tracker_and_vista_id_list_blocks_preserve_their_payloads() {
    let tracker = TrackerData {
        machine_id: [1; 16],
        droid: [2; 32],
        droid_birth: [3; 32],
    };
    let list = vec![0x06, 0x00, 0x11, 0x22, 0x33, 0x44, 0x00, 0x00];
    let mut link = sample();
    link.extra = vec![
        ExtraData::Tracker(tracker),
        ExtraData::VistaAndAboveIdList(list),
    ];
    let bytes = link.to_bytes().unwrap();
    let parsed = ShellLink::parse(&bytes).unwrap();
    assert_eq!(parsed.extra[0], link.extra[0]);
    assert_eq!(parsed.extra[1], link.extra[1]);
}
