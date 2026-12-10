// SPDX-License-Identifier: GPL-3.0-or-later

use xenora_win_inet_shell::lnk::{
    CommonNetworkRelativeLink, ExtraData, LinkInfo, ShellLink, VolumeId, flags,
};

fn main() {
    let link = ShellLink {
        flags: flags::IS_UNICODE,
        creation_time: 1,
        access_time: 2,
        write_time: 3,
        file_size: 4096,
        icon_index: -3,
        show_command: 1,
        hot_key: 0x0643,
        target_id_list: None,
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
        extra: vec![ExtraData::EnvironmentVariable {
            target: "%SystemRoot%\\demo.exe".into(),
        }],
        ..ShellLink::default()
    };
    let bytes = link.to_bytes().unwrap();
    println!("len {}", bytes.len());
    for (index, chunk) in bytes.chunks(16).enumerate() {
        print!("{:04x}: ", index * 16);
        for byte in chunk {
            print!("{byte:02x} ");
        }
        println!();
    }
    match ShellLink::parse(&bytes) {
        Ok(parsed) => println!("ok: {parsed:?}"),
        Err(error) => println!("error: {error:?}"),
    }
    let net = ShellLink {
        link_info: Some(LinkInfo {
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
        }),
        name: None,
        relative_path: None,
        working_directory: None,
        arguments: None,
        icon_location: None,
        extra: Vec::new(),
        ..ShellLink::default()
    };
    let bytes = net.to_bytes().unwrap();
    println!("net len {}", bytes.len());
    match ShellLink::parse(&bytes) {
        Ok(parsed) => println!("net ok: {parsed:?}"),
        Err(error) => println!("net error: {error:?}"),
    }
}
