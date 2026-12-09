// SPDX-License-Identifier: GPL-3.0-or-later

//! Unit tests for the window hierarchy and the dialog template engine.

use super::*;
use crate::cpu::{CpuState, Register};
use crate::import_table::ImportName;
use crate::imports::Win64Args;
use crate::memory::{GuestMemory, MemoryPermissions};
use crate::services::MockClock;
use xenora_ui_controls::dialog::{BaseUnits, parse_template};

fn setup() -> (
    ImportRegistry,
    Arc<ServicesState>,
    Arc<Mutex<WindowState>>,
    GuestMemory,
) {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let windows = Arc::new(Mutex::new(WindowState::default()));
    let queues = Arc::new(Mutex::new(MessageQueues::new()));
    let mut registry = ImportRegistry::new();
    let shared = Arc::new(Mutex::new(super::super::desktop::DesktopState::default()));
    register(&mut registry, &state, &windows, &queues, &shared);
    super::super::paint::register(&mut registry, &state, &windows, &queues);
    let mut memory = GuestMemory::new();
    memory
        .map_region(0x1000, 0x4000, MemoryPermissions::READ_WRITE)
        .unwrap();
    (registry, state, windows, memory)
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
    cpu.set(Register::Rsp, 0x1900);
    for (index, value) in extra.iter().enumerate() {
        memory
            .write_u64(0x1900 + 40 + 8 * index as u64, *value)
            .unwrap();
    }
    (descriptor.handler)(&Win64Args::new(&cpu), &mut cpu, memory).unwrap()
}

fn insert_window(windows: &Arc<Mutex<WindowState>>, state: &ServicesState, id: u32) -> u64 {
    let mut windows = windows.lock().expect("guest windows");
    let handle = windows.last_window.max(FIRST_WINDOW - 1) + 1;
    windows.last_window = handle;
    windows.windows.insert(
        handle,
        Window::new(
            WindowKind::System(SystemClass::Static),
            state.thread_id,
            0,
            id,
        ),
    );
    handle
}

#[test]
fn the_hierarchy_links_parents_children_and_dialog_items() {
    let (registry, state, windows, mut memory) = setup();
    let parent = insert_window(&windows, &state, 0);
    let child = insert_window(&windows, &state, 1001);
    {
        let mut windows = windows.lock().expect("guest windows");
        windows.windows.get_mut(&child).unwrap().parent = parent;
        windows
            .windows
            .get_mut(&parent)
            .unwrap()
            .children
            .push(child);
    }
    assert_eq!(
        call(&registry, &mut memory, "GetParent", [child, 0, 0, 0]),
        parent
    );
    assert_eq!(
        call(&registry, &mut memory, "IsChild", [parent, child, 0, 0]),
        1
    );
    assert_eq!(
        call(&registry, &mut memory, "GetDlgItem", [parent, 1001, 0, 0]),
        child
    );
    assert_eq!(
        call(&registry, &mut memory, "GetDlgCtrlID", [child, 0, 0, 0]),
        1001
    );
    assert_eq!(
        call_stack(
            &registry,
            &mut memory,
            "MoveWindow",
            [child, 5, 6, 100],
            &[50, 1]
        ),
        1
    );
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "GetWindowRect",
            [child, 0x1000, 0, 0]
        ),
        1
    );
    // GetWindowRect stores left, top, right and bottom, as the reference says.
    assert_eq!(memory.read_u32(0x1000).unwrap() as i32, 5);
    assert_eq!(memory.read_u32(0x1004).unwrap() as i32, 6);
    assert_eq!(memory.read_u32(0x1008).unwrap() as i32, 55);
    assert_eq!(memory.read_u32(0x100c).unwrap() as i32, 7);
    memory.write_bytes(0x1100, b"Caption\0").unwrap();
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "SetWindowTextA",
            [child, 0x1100, 0, 0]
        ),
        1
    );
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "GetWindowTextLengthA",
            [child, 0, 0, 0]
        ),
        7
    );
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "GetWindowTextA",
            [child, 0x1200, 32, 0]
        ),
        7
    );
    let mut copied = [0; 8];
    memory.read_bytes(0x1200, &mut copied).unwrap();
    assert_eq!(&copied, b"Caption\0");
    assert_eq!(
        call(&registry, &mut memory, "EnableWindow", [child, 0, 0, 0]),
        1,
        "the window was enabled before this call"
    );
    assert_eq!(
        call(&registry, &mut memory, "IsWindowEnabled", [child, 0, 0, 0]),
        0
    );
    assert_eq!(
        call(&registry, &mut memory, "EnableWindow", [child, 1, 0, 0]),
        0,
        "the window was disabled before this call"
    );
    assert_eq!(
        call(&registry, &mut memory, "IsWindowEnabled", [child, 0, 0, 0]),
        1
    );
    assert_eq!(
        call(&registry, &mut memory, "IsWindow", [child, 0, 0, 0]),
        1
    );
}

#[test]
fn a_dialog_template_creates_pixel_sized_children() {
    let (_, state, windows, _) = setup();
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../ui-controls/tests/fixtures/dialog-ex.bin"
    ))
    .unwrap();
    let template = parse_template(&bytes).unwrap();
    // Hand-computed from Microsoft's dialog-unit formula: 9 pt at 96 dpi is
    // 12 pixels high and half that wide.
    let base = BaseUnits::from_font(9, 96).unwrap();
    let hwnd = create_dialog(&windows, state.thread_id, 0, &template, base)
        .unwrap()
        .hwnd;
    let windows = windows.lock().expect("guest windows");
    let dialog = &windows.windows[&hwnd];
    assert_eq!(
        (
            dialog.rect.x,
            dialog.rect.y,
            dialog.rect.width,
            dialog.rect.height
        ),
        (0, 0, 360, 180)
    );
    assert_eq!(dialog.text, b"Fixture");
    assert!(!dialog.visible, "the fixture style has no WS_VISIBLE");
    assert_eq!(dialog.children.len(), 2);
    let ok = &windows.windows[&dialog.children[0]];
    assert_eq!(ok.id, 1001);
    assert_eq!(ok.text, b"OK");
    assert_eq!(
        (ok.rect.x, ok.rect.y, ok.rect.width, ok.rect.height),
        (15, 15, 90, 21)
    );
    let edit = &windows.windows[&dialog.children[1]];
    assert_eq!(edit.id, 1002);
    assert_eq!(
        edit.creation_data,
        vec![1, 2, 3],
        "the fixture's extraCount bytes stay with the child"
    );
    assert_eq!(
        (edit.rect.x, edit.rect.y, edit.rect.width, edit.rect.height),
        (15, 45, 150, 18)
    );
    assert!(matches!(edit.kind, WindowKind::System(SystemClass::Edit)));
}

fn write_scroll_info(
    memory: &mut GuestMemory,
    address: u64,
    mask: u32,
    range: (i32, i32),
    page: u32,
    position: i32,
) {
    let mut bytes = [0; 28];
    bytes[0..4].copy_from_slice(&28u32.to_le_bytes());
    bytes[4..8].copy_from_slice(&mask.to_le_bytes());
    bytes[8..12].copy_from_slice(&range.0.to_le_bytes());
    bytes[12..16].copy_from_slice(&range.1.to_le_bytes());
    bytes[16..20].copy_from_slice(&page.to_le_bytes());
    bytes[20..24].copy_from_slice(&position.to_le_bytes());
    memory.write_bytes(address, &bytes).unwrap();
}

#[test]
fn a_real_wm_paint_renders_the_oracle_scene() {
    let (registry, state, windows, mut memory) = setup();
    let parent = insert_window(&windows, &state, 0);
    {
        let mut table = windows.lock().expect("guest windows");
        let window = table.windows.get_mut(&parent).unwrap();
        window.rect = WindowRect {
            x: 0,
            y: 0,
            width: 160,
            height: 96,
        };
        window.visible = true;
    }
    let scene = [
        (SystemClass::Static, (8, 8, 60, 9)),
        (SystemClass::Button, (8, 24, 48, 20)),
        (SystemClass::Edit, (8, 52, 120, 20)),
        (SystemClass::ScrollBar, (136, 8, 16, 80)),
    ];
    let mut controls = Vec::new();
    for (index, (class, (x, y, width, height))) in scene.iter().enumerate() {
        let handle = insert_window(&windows, &state, 100 + index as u32);
        let mut table = windows.lock().expect("guest windows");
        let child = table.windows.get_mut(&handle).unwrap();
        child.kind = WindowKind::System(*class);
        child.rect = WindowRect {
            x: *x,
            y: *y,
            width: *width,
            height: *height,
        };
        child.visible = true;
        child.parent = parent;
        table
            .windows
            .get_mut(&parent)
            .unwrap()
            .children
            .push(handle);
        controls.push(handle);
    }
    {
        let mut table = windows.lock().expect("guest windows");
        table.windows.get_mut(&controls[0]).unwrap().text = b"HELLO".to_vec();
        let button = table.windows.get_mut(&controls[1]).unwrap();
        button.text = b"OK".to_vec();
        button.check = 1;
        let edit = table.windows.get_mut(&controls[2]).unwrap();
        edit.text = b"Item".to_vec();
        edit.selection = (0, 2);
        let bar = table.windows.get_mut(&controls[3]).unwrap();
        assert!(bar.scroll.set_range(0, 100, 10));
        bar.scroll.set_position(50);
    }

    assert_eq!(
        dispatch_system_message(&windows, parent, 0x000f, 0, 0, &mut memory),
        Some(0)
    );

    let table = windows.lock().expect("guest windows");
    let surface = table.windows[&parent]
        .paint
        .as_ref()
        .expect("painted surface");
    assert_eq!(table.windows[&parent].dirty, false);
    assert_eq!(surface.pixel(0, 0), Some([255, 255, 255, 255]));
    assert_eq!(surface.pixel(9, 9), Some([0, 0, 0, 255]));
    assert_eq!(surface.pixel(12, 9), Some([255, 255, 255, 255]));
    assert_eq!(surface.pixel(8, 24), Some([160, 160, 160, 255]));
    assert_eq!(surface.pixel(9, 25), Some([105, 105, 105, 255]));
    assert_eq!(surface.pixel(20, 30), Some([240, 240, 240, 255]));
    assert_eq!(surface.pixel(28, 32), Some([0, 0, 0, 255]));
    assert_eq!(surface.pixel(8, 52), Some([160, 160, 160, 255]));
    assert_eq!(surface.pixel(11, 55), Some([255, 255, 255, 255]));
    assert_eq!(surface.pixel(11, 56), Some([0, 120, 215, 255]));
    assert_eq!(surface.pixel(19, 55), Some([0, 0, 0, 255]));
    assert_eq!(surface.pixel(136, 8), Some([160, 160, 160, 255]));
    assert_eq!(surface.pixel(144, 17), Some([105, 105, 105, 255]));
    assert_eq!(surface.pixel(140, 30), Some([227, 227, 227, 255]));
    assert_eq!(surface.pixel(137, 45), Some([105, 105, 105, 255]));
    assert_eq!(surface.pixel(140, 49), Some([240, 240, 240, 255]));
    assert_eq!(
        surface.pixels(),
        include_bytes!("../../../../ui-controls/tests/fixtures/paint-scene.rgba")
    );
    drop(table);

    let paint = call(&registry, &mut memory, "BeginPaint", [parent, 0x1000, 0, 0]);
    assert_ne!(paint, 0);
    let mut structure = [0; 72];
    memory.read_bytes(0x1000, &mut structure).unwrap();
    assert_eq!(
        u64::from_le_bytes(structure[0..8].try_into().unwrap()),
        paint
    );
    assert_eq!(u32::from_le_bytes(structure[8..12].try_into().unwrap()), 1);
    // rcPaint holds left, top, right and bottom at offsets 16, 20, 24, 28.
    assert_eq!(i32::from_le_bytes(structure[16..20].try_into().unwrap()), 0);
    assert_eq!(i32::from_le_bytes(structure[20..24].try_into().unwrap()), 0);
    assert_eq!(
        i32::from_le_bytes(structure[24..28].try_into().unwrap()),
        160
    );
    assert_eq!(
        i32::from_le_bytes(structure[28..32].try_into().unwrap()),
        96
    );
    assert_eq!(
        call(&registry, &mut memory, "EndPaint", [parent, 0x1000, 0, 0]),
        1
    );
    // EndPaint released the context that BeginPaint handed out.
    assert_eq!(
        call(&registry, &mut memory, "ReleaseDC", [parent, paint, 0, 0]),
        0
    );
    let dc = call(&registry, &mut memory, "GetDC", [parent, 0, 0, 0]);
    assert_ne!(dc, 0);
    assert_eq!(
        call(&registry, &mut memory, "ReleaseDC", [parent, dc, 0, 0]),
        1
    );
    assert_eq!(
        call(&registry, &mut memory, "ReleaseDC", [parent, dc, 0, 0]),
        0
    );

    write_scroll_info(&mut memory, 0x1100, 0x17, (0, 100), 10, 80);
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "SetScrollInfo",
            [controls[3], 0x1100, 2, 1]
        ),
        80
    );
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "GetScrollInfo",
            [controls[3], 2, 0x1100, 0]
        ),
        1
    );
    let mut info = [0; 28];
    memory.read_bytes(0x1100, &mut info).unwrap();
    assert_eq!(i32::from_le_bytes(info[8..12].try_into().unwrap()), 0);
    assert_eq!(i32::from_le_bytes(info[12..16].try_into().unwrap()), 100);
    assert_eq!(u32::from_le_bytes(info[16..20].try_into().unwrap()), 10);
    assert_eq!(i32::from_le_bytes(info[20..24].try_into().unwrap()), 80);
    {
        let table = windows.lock().expect("guest windows");
        let surface = table.windows[&parent].paint.as_ref().unwrap();
        assert_eq!(surface.pixel(137, 58), Some([105, 105, 105, 255]));
        assert_eq!(surface.pixel(140, 61), Some([240, 240, 240, 255]));
        assert_eq!(surface.pixel(137, 45), Some([227, 227, 227, 255]));
    }

    assert_eq!(
        call(
            &registry,
            &mut memory,
            "SetScrollPos",
            [controls[3], 2, 10, 1]
        ),
        80
    );
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "GetScrollPos",
            [controls[3], 2, 0, 0]
        ),
        10
    );
    {
        let table = windows.lock().expect("guest windows");
        let surface = table.windows[&parent].paint.as_ref().unwrap();
        assert_eq!(surface.pixel(137, 29), Some([105, 105, 105, 255]));
        assert_eq!(surface.pixel(137, 58), Some([227, 227, 227, 255]));
    }

    assert_eq!(
        call(
            &registry,
            &mut memory,
            "SetScrollPos",
            [controls[3], 2, 0, 1]
        ),
        10
    );
    {
        let table = windows.lock().expect("guest windows");
        let surface = table.windows[&parent].paint.as_ref().unwrap();
        // At the top the thumb starts below the top arrow box (ends at 24).
        assert_eq!(surface.pixel(137, 25), Some([105, 105, 105, 255]));
        assert_eq!(surface.pixel(137, 24), Some([240, 240, 240, 255]));
    }
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "SetScrollPos",
            [controls[3], 2, 91, 1]
        ),
        0
    );
    {
        let table = windows.lock().expect("guest windows");
        let surface = table.windows[&parent].paint.as_ref().unwrap();
        // At the bottom the thumb ends at row 70, above the bottom arrow.
        assert_eq!(surface.pixel(137, 63), Some([105, 105, 105, 255]));
        assert_eq!(surface.pixel(137, 70), Some([105, 105, 105, 255]));
        assert_eq!(surface.pixel(137, 71), Some([240, 240, 240, 255]));
    }
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "InvalidateRect",
            [parent, 0x1000, 1, 0]
        ),
        1
    );
    assert!(windows.lock().unwrap().windows[&parent].dirty);
    assert_eq!(
        call(&registry, &mut memory, "UpdateWindow", [parent, 0, 0, 0]),
        1
    );
    assert_eq!(windows.lock().unwrap().windows[&parent].dirty, false);
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "ShowScrollBar",
            [controls[3], 2, 0, 0]
        ),
        1
    );
    {
        let table = windows.lock().expect("guest windows");
        assert_eq!(table.windows[&controls[3]].visible, false);
        // Hiding the control repaints the parent, so its pixels are gone.
        let surface = table.windows[&parent].paint.as_ref().unwrap();
        assert_eq!(surface.pixel(136, 8), Some([255, 255, 255, 255]));
        assert_eq!(surface.pixel(137, 63), Some([255, 255, 255, 255]));
        assert_eq!(surface.pixel(140, 30), Some([255, 255, 255, 255]));
    }
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "ShowScrollBar",
            [controls[3], 2, 1, 0]
        ),
        1
    );
    {
        let table = windows.lock().expect("guest windows");
        assert_eq!(table.windows[&controls[3]].visible, true);
        // Showing it again restores the border and the thumb at position 91.
        let surface = table.windows[&parent].paint.as_ref().unwrap();
        assert_eq!(surface.pixel(136, 8), Some([160, 160, 160, 255]));
        assert_eq!(surface.pixel(137, 63), Some([105, 105, 105, 255]));
        assert_eq!(surface.pixel(140, 30), Some([227, 227, 227, 255]));
    }
}

#[test]
fn a_painted_edit_uses_the_buffer_selection_rules() {
    let (_, state, windows, mut memory) = setup();
    let parent = insert_window(&windows, &state, 0);
    let edit = insert_window(&windows, &state, 1001);
    {
        let mut table = windows.lock().expect("guest windows");
        let window = table.windows.get_mut(&parent).unwrap();
        window.rect = WindowRect {
            x: 0,
            y: 0,
            width: 40,
            height: 20,
        };
        window.visible = true;
        let child = table.windows.get_mut(&edit).unwrap();
        child.kind = WindowKind::System(SystemClass::Edit);
        child.rect = WindowRect {
            x: 0,
            y: 0,
            width: 40,
            height: 20,
        };
        child.visible = true;
        child.parent = parent;
        child.text = b"Item".to_vec();
        // Reversed and past the end: the buffer must clamp both ends to four
        // characters and order them, so cells 1..4 are selected.
        child.selection = (9, 1);
        table.windows.get_mut(&parent).unwrap().children.push(edit);
    }
    assert_eq!(
        dispatch_system_message(&windows, parent, 0x000f, 0, 0, &mut memory),
        Some(0)
    );
    let table = windows.lock().expect("guest windows");
    let surface = table.windows[&parent].paint.as_ref().unwrap();
    // Cell 0 is unselected: the I's left column is black.
    assert_eq!(surface.pixel(3, 3), Some([0, 0, 0, 255]));
    // Cell 1 is selected, so its T draws in white and its gap stays highlighted.
    assert_eq!(surface.pixel(7, 3), Some([255, 255, 255, 255]));
    assert_eq!(surface.pixel(10, 3), Some([0, 120, 215, 255]));
    // Cell 3 is selected too, because the caret clamped to the text length.
    assert_eq!(surface.pixel(15, 3), Some([255, 255, 255, 255]));
}

#[test]
fn sbm_range_and_position_repaint_the_scrollbar() {
    let (_, state, windows, mut memory) = setup();
    let parent = insert_window(&windows, &state, 0);
    let bar = insert_window(&windows, &state, 1001);
    {
        let mut table = windows.lock().expect("guest windows");
        let window = table.windows.get_mut(&parent).unwrap();
        window.rect = WindowRect {
            x: 0,
            y: 0,
            width: 160,
            height: 96,
        };
        window.visible = true;
        let child = table.windows.get_mut(&bar).unwrap();
        child.kind = WindowKind::System(SystemClass::ScrollBar);
        child.rect = WindowRect {
            x: 136,
            y: 8,
            width: 16,
            height: 80,
        };
        child.visible = true;
        child.parent = parent;
        assert!(child.scroll.set_range(0, 100, 10));
        table.windows.get_mut(&parent).unwrap().children.push(bar);
    }
    assert_eq!(
        dispatch_system_message(&windows, parent, 0x000f, 0, 0, &mut memory),
        Some(0)
    );
    {
        let table = windows.lock().expect("guest windows");
        let surface = table.windows[&parent].paint.as_ref().unwrap();
        assert_eq!(surface.pixel(137, 25), Some([105, 105, 105, 255]));
    }
    // SBM_SETRANGE takes the minimum in wParam and the maximum in lParam.
    assert_eq!(
        dispatch_system_message(&windows, bar, 0x00e2, 0, 100, &mut memory),
        Some(0)
    );
    assert_eq!(windows.lock().unwrap().windows[&bar].scroll.page(), 10);
    // SBM_SETPOS moves the thumb and repaints at once when lParam is TRUE.
    assert_eq!(
        dispatch_system_message(&windows, bar, 0x00e0, 91, 1, &mut memory),
        Some(0)
    );
    let table = windows.lock().expect("guest windows");
    let surface = table.windows[&parent].paint.as_ref().unwrap();
    assert_eq!(surface.pixel(137, 63), Some([105, 105, 105, 255]));
    assert_eq!(surface.pixel(137, 70), Some([105, 105, 105, 255]));
    assert_eq!(surface.pixel(137, 71), Some([240, 240, 240, 255]));
    drop(table);
    // Moving back answers the previous position, 91.
    assert_eq!(
        dispatch_system_message(&windows, bar, 0x00e0, 10, 0, &mut memory),
        Some(91)
    );
}

#[test]
fn a_disabled_scrollbar_paints_no_thumb() {
    let (_, state, windows, mut memory) = setup();
    let parent = insert_window(&windows, &state, 0);
    let bar = insert_window(&windows, &state, 1001);
    {
        let mut table = windows.lock().expect("guest windows");
        let window = table.windows.get_mut(&parent).unwrap();
        window.rect = WindowRect {
            x: 0,
            y: 0,
            width: 160,
            height: 96,
        };
        window.visible = true;
        let child = table.windows.get_mut(&bar).unwrap();
        child.kind = WindowKind::System(SystemClass::ScrollBar);
        child.rect = WindowRect {
            x: 136,
            y: 8,
            width: 16,
            height: 80,
        };
        child.visible = true;
        child.parent = parent;
        assert!(child.scroll.set_range(0, 100, 10));
        table.windows.get_mut(&parent).unwrap().children.push(bar);
    }
    assert_eq!(
        dispatch_system_message(&windows, parent, 0x000f, 0, 0, &mut memory),
        Some(0)
    );
    {
        let table = windows.lock().expect("guest windows");
        let surface = table.windows[&parent].paint.as_ref().unwrap();
        assert_eq!(surface.pixel(137, 25), Some([105, 105, 105, 255]));
    }
    // WM_ENABLE(FALSE) reaches the control through the guest message path.
    assert_eq!(
        dispatch_system_message(&windows, bar, 0x000a, 0, 0, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, parent, 0x000f, 0, 0, &mut memory),
        Some(0)
    );
    {
        let table = windows.lock().expect("guest windows");
        assert_eq!(table.windows[&bar].enabled, false);
        let surface = table.windows[&parent].paint.as_ref().unwrap();
        // The thumb border is gone; the track takes its place.
        assert_eq!(surface.pixel(137, 25), Some([227, 227, 227, 255]));
        // The track border and an arrow box remain.
        assert_eq!(surface.pixel(136, 8), Some([160, 160, 160, 255]));
        assert_eq!(surface.pixel(140, 12), Some([240, 240, 240, 255]));
    }
    assert_eq!(
        dispatch_system_message(&windows, bar, 0x000a, 1, 0, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, parent, 0x000f, 0, 0, &mut memory),
        Some(0)
    );
    let table = windows.lock().expect("guest windows");
    let surface = table.windows[&parent].paint.as_ref().unwrap();
    assert_eq!(surface.pixel(137, 25), Some([105, 105, 105, 255]));
}

#[test]
fn bm_setcheck_repaints_a_checked_button_on_a_dialog_face() {
    let (_, state, windows, mut memory) = setup();
    let parent = insert_window(&windows, &state, 0);
    let button = insert_window(&windows, &state, 1001);
    {
        let mut table = windows.lock().expect("guest windows");
        let window = table.windows.get_mut(&parent).unwrap();
        window.kind = WindowKind::System(SystemClass::Dialog);
        window.rect = WindowRect {
            x: 0,
            y: 0,
            width: 64,
            height: 24,
        };
        window.visible = true;
        let child = table.windows.get_mut(&button).unwrap();
        child.kind = WindowKind::System(SystemClass::Button);
        child.rect = WindowRect {
            x: 8,
            y: 8,
            width: 32,
            height: 16,
        };
        child.visible = true;
        child.parent = parent;
        table
            .windows
            .get_mut(&parent)
            .unwrap()
            .children
            .push(button);
    }
    assert_eq!(
        dispatch_system_message(&windows, parent, 0x000f, 0, 0, &mut memory),
        Some(0)
    );
    {
        let table = windows.lock().expect("guest windows");
        let surface = table.windows[&parent].paint.as_ref().unwrap();
        // The dialog client uses the face colour, not the window white.
        assert_eq!(surface.pixel(0, 0), Some([240, 240, 240, 255]));
        assert_eq!(surface.pixel(9, 9), Some([240, 240, 240, 255]));
    }
    // BM_SETCHECK through the guest dispatcher, then a guest WM_PAINT.
    assert_eq!(
        dispatch_system_message(&windows, button, 0x00f1, 1, 0, &mut memory),
        Some(1)
    );
    assert_eq!(
        dispatch_system_message(&windows, button, 0x00f0, 0, 0, &mut memory),
        Some(1)
    );
    assert_eq!(
        dispatch_system_message(&windows, parent, 0x000f, 0, 0, &mut memory),
        Some(0)
    );
    {
        let table = windows.lock().expect("guest windows");
        let surface = table.windows[&parent].paint.as_ref().unwrap();
        // Checked draws the sunken top and left edge in dark shadow.
        assert_eq!(surface.pixel(9, 9), Some([105, 105, 105, 255]));
        assert_eq!(surface.pixel(30, 9), Some([105, 105, 105, 255]));
        assert_eq!(surface.pixel(9, 20), Some([105, 105, 105, 255]));
    }
    assert_eq!(
        dispatch_system_message(&windows, button, 0x00f1, 0, 0, &mut memory),
        Some(1)
    );
    assert_eq!(
        dispatch_system_message(&windows, parent, 0x000f, 0, 0, &mut memory),
        Some(0)
    );
    let table = windows.lock().expect("guest windows");
    let surface = table.windows[&parent].paint.as_ref().unwrap();
    assert_eq!(surface.pixel(9, 9), Some([240, 240, 240, 255]));
}

#[test]
fn a_list_box_and_combo_box_paint_the_controls_oracle_scene() {
    let (_, state, windows, mut memory) = setup();
    let parent = insert_window(&windows, &state, 0);
    let list = insert_window(&windows, &state, 1001);
    let combo = insert_window(&windows, &state, 1002);
    {
        let mut table = windows.lock().expect("guest windows");
        let window = table.windows.get_mut(&parent).unwrap();
        window.rect = WindowRect {
            x: 0,
            y: 0,
            width: 120,
            height: 64,
        };
        window.visible = true;
        {
            let child = table.windows.get_mut(&list).unwrap();
            child.kind = WindowKind::System(SystemClass::ListBox);
            child.rect = WindowRect {
                x: 4,
                y: 4,
                width: 60,
                height: 52,
            };
            child.visible = true;
            child.parent = parent;
        }
        {
            let child = table.windows.get_mut(&combo).unwrap();
            child.kind = WindowKind::System(SystemClass::ComboBox);
            child.rect = WindowRect {
                x: 72,
                y: 4,
                width: 44,
                height: 16,
            };
            child.visible = true;
            child.parent = parent;
        }
        let window = table.windows.get_mut(&parent).unwrap();
        window.children.push(list);
        window.children.push(combo);
    }
    // Each control is populated and selected through the same dispatcher
    // that `SendMessageA` reaches, so the painted state is reachable from a
    // guest message and not only from a test.
    memory.write_bytes(0x1000, b"ONE\0").unwrap();
    memory.write_bytes(0x1010, b"TWO\0").unwrap();
    memory.write_bytes(0x1020, b"THREE\0").unwrap();
    for (index, address) in [0x1000u64, 0x1010, 0x1020].into_iter().enumerate() {
        assert_eq!(
            dispatch_system_message(&windows, list, 0x0180, 0, address, &mut memory),
            Some(index as u64)
        );
    }
    // LB_SETCURSEL answers the previous index, -1 when none was selected.
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0186, 1, 0, &mut memory),
        Some(u64::MAX)
    );
    assert_eq!(
        dispatch_system_message(&windows, combo, 0x0143, 0, 0x1000, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, combo, 0x0143, 0, 0x1010, &mut memory),
        Some(1)
    );
    assert_eq!(
        dispatch_system_message(&windows, combo, 0x014e, 1, 0, &mut memory),
        Some(u64::MAX)
    );
    assert_eq!(
        dispatch_system_message(&windows, combo, 0x0147, 0, 0, &mut memory),
        Some(1)
    );
    // The item messages are class-gated: LB_ADDSTRING on the combo box does
    // nothing and CB_GETCOUNT on the list box is not handled.
    assert_eq!(
        dispatch_system_message(&windows, combo, 0x0180, 0, 0x1000, &mut memory),
        None
    );
    assert_eq!(
        dispatch_system_message(&windows, combo, 0x0146, 0, 0, &mut memory),
        Some(2)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0146, 0, 0, &mut memory),
        None
    );
    assert_eq!(
        dispatch_system_message(&windows, combo, 0x0148, 1, 0x1100, &mut memory),
        Some(3)
    );
    let mut selected = [0; 4];
    memory.read_bytes(0x1100, &mut selected).unwrap();
    assert_eq!(&selected[..3], b"TWO");
    assert_eq!(
        dispatch_system_message(&windows, parent, 0x000f, 0, 0, &mut memory),
        Some(0)
    );
    let table = windows.lock().expect("guest windows");
    let surface = table.windows[&parent].paint.as_ref().unwrap();
    assert_eq!(surface.pixel(4, 4), Some([160, 160, 160, 255]));
    assert_eq!(surface.pixel(5, 13), Some([0, 120, 215, 255]));
    assert_eq!(surface.pixel(6, 14), Some([255, 255, 255, 255]));
    assert_eq!(surface.pixel(6, 22), Some([0, 0, 0, 255]));
    assert_eq!(surface.pixel(72, 4), Some([160, 160, 160, 255]));
    assert_eq!(surface.pixel(75, 9), Some([0, 0, 0, 255]));
    assert_eq!(surface.pixel(99, 5), Some([160, 160, 160, 255]));
    assert_eq!(surface.pixel(106, 11), Some([105, 105, 105, 255]));
    assert_eq!(
        surface.pixels(),
        include_bytes!("../../../../ui-controls/tests/fixtures/controls-scene.rgba")
    );
}
