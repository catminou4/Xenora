// SPDX-License-Identifier: GPL-3.0-or-later

//! Unit tests for the menu and accelerator services.

use super::*;
use crate::cpu::{CpuState, Register};
use crate::import_table::ImportName;
use crate::imports::Win64Args;
use crate::memory::{GuestMemory, MemoryPermissions};
use crate::services::MockClock;
use xenora_ui_controls::menu::MF_STRING;

fn setup() -> (ImportRegistry, GuestMemory) {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let windows = Arc::new(Mutex::new(WindowState::default()));
    let queues = Arc::new(Mutex::new(MessageQueues::new()));
    let mut registry = ImportRegistry::new();
    let shared = Arc::new(Mutex::new(super::super::desktop::DesktopState::default()));
    register(&mut registry, &state, &windows, &queues, &shared);
    let mut memory = GuestMemory::new();
    memory
        .map_region(0x1000, 0x2000, MemoryPermissions::READ_WRITE)
        .unwrap();
    (registry, memory)
}

fn call(registry: &ImportRegistry, memory: &mut GuestMemory, symbol: &str, args: [u64; 4]) -> u64 {
    let descriptor = registry
        .resolve(MODULE, &ImportName::Name(symbol.into()))
        .unwrap();
    let mut cpu = CpuState::default();
    cpu.set(Register::Rcx, args[0]);
    cpu.set(Register::Rdx, args[1]);
    cpu.set(Register::R8, args[2]);
    cpu.set(Register::R9, args[3]);
    (descriptor.handler)(&Win64Args::new(&cpu), &mut cpu, memory).unwrap()
}

#[test]
fn a_menu_tree_keeps_ids_and_check_states() {
    let (registry, mut memory) = setup();
    memory.write_bytes(0x1000, b"&File\0").unwrap();
    memory.write_bytes(0x1020, b"New\0").unwrap();
    let bar = call(&registry, &mut memory, "CreateMenu", [0, 0, 0, 0]);
    assert_ne!(bar, 0);
    let file = call(&registry, &mut memory, "CreatePopupMenu", [0, 0, 0, 0]);
    assert_ne!(file, 0);
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "AppendMenuA",
            [bar, u64::from(MF_POPUP | MF_STRING), file, 0x1000]
        ),
        1
    );
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "AppendMenuA",
            [file, u64::from(MF_STRING), 100, 0x1020]
        ),
        1
    );
    assert_eq!(
        call(&registry, &mut memory, "GetMenuItemCount", [bar, 0, 0, 0]),
        1
    );
    assert_eq!(
        call(&registry, &mut memory, "GetMenuItemCount", [file, 0, 0, 0]),
        1
    );
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "CheckMenuItem",
            [file, 0, u64::from(MF_BYPOSITION | MF_CHECKED), 0]
        ),
        0,
        "an unchecked item reported MF_UNCHECKED"
    );
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "CheckMenuItem",
            [file, 0, u64::from(MF_BYPOSITION | MF_CHECKED), 0]
        ),
        u64::from(MF_CHECKED)
    );
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "EnableMenuItem",
            [file, 0, u64::from(MF_BYPOSITION | MF_GRAYED), 0]
        ),
        0,
        "an enabled item reported MF_ENABLED"
    );
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "EnableMenuItem",
            [file, 0, u64::from(MF_BYPOSITION | MF_GRAYED), 0]
        ),
        u64::from(MF_GRAYED)
    );
    assert_eq!(
        call(&registry, &mut memory, "DestroyMenu", [bar, 0, 0, 0]),
        1
    );
}

fn call_stack(
    registry: &ImportRegistry,
    memory: &mut GuestMemory,
    symbol: &str,
    args: [u64; 4],
    extra: &[u64],
) -> u64 {
    let descriptor = registry
        .resolve(MODULE, &ImportName::Name(symbol.into()))
        .unwrap();
    let mut cpu = CpuState::default();
    cpu.set(Register::Rcx, args[0]);
    cpu.set(Register::Rdx, args[1]);
    cpu.set(Register::R8, args[2]);
    cpu.set(Register::R9, args[3]);
    cpu.set(Register::Rsp, 0x1800);
    for (index, value) in extra.iter().enumerate() {
        memory
            .write_u64(0x1800 + 40 + 8 * index as u64, *value)
            .unwrap();
    }
    (descriptor.handler)(&Win64Args::new(&cpu), &mut cpu, memory).unwrap()
}

#[test]
fn a_built_menu_can_be_read_and_navigated() {
    let (registry, mut memory) = setup();
    memory.write_bytes(0x1000, b"&File\0").unwrap();
    memory.write_bytes(0x1020, b"New\0").unwrap();
    let bar = call(&registry, &mut memory, "CreateMenu", [0, 0, 0, 0]);
    let file = call(&registry, &mut memory, "CreatePopupMenu", [0, 0, 0, 0]);
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "AppendMenuA",
            [bar, u64::from(MF_POPUP | MF_STRING), file, 0x1000]
        ),
        1
    );
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "AppendMenuA",
            [file, u64::from(MF_STRING), 100, 0x1020]
        ),
        1
    );
    assert_eq!(
        call(&registry, &mut memory, "GetSubMenu", [bar, 0, 0, 0]),
        file,
        "a submenu answers the handle the caller appended"
    );
    assert_eq!(
        call(&registry, &mut memory, "GetMenuItemID", [bar, 0, 0, 0]),
        u64::MAX,
        "a popup has no command identifier"
    );
    assert_eq!(
        call(&registry, &mut memory, "GetMenuItemID", [file, 0, 0, 0]),
        100
    );
    let copied = call_stack(
        &registry,
        &mut memory,
        "GetMenuStringA",
        [bar, 0, 0x1100, 32],
        &[u64::from(MF_BYPOSITION)],
    );
    assert_eq!(copied, 5, "the popup kept its label");
    let mut text = [0; 8];
    memory.read_bytes(0x1100, &mut text).unwrap();
    assert_eq!(&text[..6], b"&File\0");
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "DeleteMenu",
            [file, 0, u64::from(MF_BYPOSITION), 0]
        ),
        1
    );
    assert_eq!(
        call(&registry, &mut memory, "GetMenuItemCount", [file, 0, 0, 0]),
        0
    );
    // Insert one command at the end: position 0 by flag, id 200, text.
    memory.write_bytes(0x1030, b"Other\0").unwrap();
    assert_eq!(
        call_stack(
            &registry,
            &mut memory,
            "InsertMenuA",
            [file, 0, u64::from(MF_BYPOSITION | MF_STRING), 200],
            &[0x1030]
        ),
        1
    );
    assert_eq!(
        call(&registry, &mut memory, "GetMenuItemID", [file, 0, 0, 0]),
        200
    );
    // A non-zero command identifier is found by command, not only position.
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "CheckMenuItem",
            [file, 200, u64::from(MF_CHECKED), 0]
        ),
        0
    );
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "CheckMenuItem",
            [file, 200, u64::from(MF_CHECKED), 0]
        ),
        u64::from(MF_CHECKED)
    );
    assert_eq!(
        call(&registry, &mut memory, "DeleteMenu", [file, 200, 0, 0]),
        1
    );
}

#[test]
fn a_classic_template_becomes_a_menu() {
    let (registry, mut memory) = setup();
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../ui-controls/tests/fixtures/menu-classic.bin"
    );
    let bytes = std::fs::read(path).unwrap();
    assert!(bytes.len() < 0x2000);
    memory.write_bytes(0x1000, &bytes).unwrap();
    let menu = call(
        &registry,
        &mut memory,
        "LoadMenuIndirectA",
        [0x1000, 0, 0, 0],
    );
    assert_ne!(menu, 0);
    assert_eq!(
        call(&registry, &mut memory, "GetMenuItemCount", [menu, 0, 0, 0]),
        2,
        "File and Help are the two top-level items"
    );
}

#[test]
fn an_accelerator_table_is_built_from_six_byte_records() {
    let (registry, mut memory) = setup();
    // One entry: fVirt FVIRTKEY, virtual key F7 (0x76), command 40001.
    memory
        .write_bytes(0x1000, &[0x01, 0x00, 0x76, 0x00, 0x41, 0x9c])
        .unwrap();
    let table = call(
        &registry,
        &mut memory,
        "CreateAcceleratorTableA",
        [0x1000, 1, 0, 0],
    );
    assert_ne!(table, 0);
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "DestroyAcceleratorTable",
            [table, 0, 0, 0]
        ),
        1
    );
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "DestroyAcceleratorTable",
            [table, 0, 0, 0]
        ),
        0
    );
}
