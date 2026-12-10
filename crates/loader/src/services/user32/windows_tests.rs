// SPDX-License-Identifier: GPL-3.0-or-later

//! Unit tests for the window hierarchy and the dialog template engine.

use super::*;
use crate::cpu::{CpuState, Register};
use crate::import_table::ImportName;
use crate::imports::Win64Args;
use crate::memory::{GuestMemory, MemoryPermissions};
use crate::services::MockClock;
use xenora_ui_controls::dialog::{BaseUnits, parse_template};
use xenora_ui_controls::listbox::{LBS_MULTIPLESEL, WS_VSCROLL};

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
    // LB_SETCURSEL answers zero on success. Removing the selection with -1
    // succeeds but still answers LB_ERR, as the documented message does.
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0186, 1, 0, &mut memory),
        Some(0)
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
    check_json_key_pixels(
        include_str!("../../../../ui-controls/tests/fixtures/controls-scene.json"),
        surface,
    );
}

/// Start one system child through the same private creation path that
/// `CreateWindowExA` calls, with the child's stack arguments in place.
fn create_system_child(
    state: &Arc<ServicesState>,
    windows: &Arc<Mutex<WindowState>>,
    memory: &mut GuestMemory,
    class: &[u8],
    style: u32,
    parent: u64,
    rect: (i32, i32, i32, i32),
) -> u64 {
    let desktop = Desktop {
        windows: Arc::clone(windows),
        queues: Arc::new(Mutex::new(MessageQueues::new())),
        state: Arc::clone(state),
        shared: Arc::new(Mutex::new(super::super::desktop::DesktopState::default())),
    };
    // A class name pointer must be outside the atom range (1..=0xffff).
    if !memory.can_write(0x10000, class.len()) {
        memory
            .map_region(0x10000, 0x1000, MemoryPermissions::READ_WRITE)
            .unwrap();
    }
    memory.write_bytes(0x10000, class).unwrap();
    let mut cpu = CpuState::default();
    cpu.set(Register::Rcx, 0);
    cpu.set(Register::Rdx, 0x10000);
    cpu.set(Register::R8, 0);
    cpu.set(Register::R9, u64::from(style));
    cpu.set(Register::Rsp, 0x1900);
    let stack = [
        rect.0 as u64,
        rect.1 as u64,
        rect.2 as u64,
        rect.3 as u64,
        parent,
        0,
        0,
        0,
    ];
    for (index, value) in stack.iter().enumerate() {
        memory
            .write_u64(0x1900 + 40 + 8 * index as u64, *value)
            .unwrap();
    }
    let hwnd = match start_creation(&desktop, state, &Win64Args::new(&cpu), 0, memory).unwrap() {
        CallbackStart::Return(hwnd) => hwnd,
        CallbackStart::Call { .. } => panic!("a system control runs no guest entry"),
    };
    assert_ne!(hwnd, 0, "creation refused with {}", state.last_error(0));
    hwnd
}

/// One 120x64 parent with one list box created by the real path.
fn list_scene(
    style: u32,
    rect: (i32, i32, i32, i32),
) -> (Arc<Mutex<WindowState>>, GuestMemory, u64, u64) {
    let (_, state, windows, mut memory) = setup();
    let parent = insert_window(&windows, &state, 0);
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
    }
    let list = create_system_child(
        &state,
        &windows,
        &mut memory,
        b"ListBox\0",
        style,
        parent,
        rect,
    );
    (windows, memory, parent, list)
}

fn add_list_items(
    windows: &Arc<Mutex<WindowState>>,
    memory: &mut GuestMemory,
    list: u64,
    items: &[&[u8]],
) {
    for (index, item) in items.iter().enumerate() {
        memory.write_bytes(0x1000, item).unwrap();
        assert_eq!(
            dispatch_system_message(windows, list, 0x0180, 0, 0x1000, memory),
            Some(index as u64)
        );
    }
}

#[test]
fn list_box_standard_messages_answer_through_the_dispatcher() {
    let (_, state, windows, mut memory) = setup();
    let parent = insert_window(&windows, &state, 0);
    let list = create_system_child(
        &state,
        &windows,
        &mut memory,
        b"ListBox\0",
        WS_CHILD | WS_VISIBLE | WS_VSCROLL | LBS_MULTIPLESEL,
        parent,
        (4, 4, 92, 52),
    );
    assert!(list >= FIRST_WINDOW);
    let items: Vec<Vec<u8>> = (0..10)
        .map(|index| format!("ITEM{index}\0").into())
        .collect();
    let borrowed: Vec<&[u8]> = items.iter().map(Vec::as_slice).collect();
    add_list_items(&windows, &mut memory, list, &borrowed);
    assert_eq!(
        dispatch_system_message(&windows, list, 0x018b, 0, 0, &mut memory),
        Some(10)
    );

    // LB_INSERTSTRING inserts before an index and appends for -1.
    memory.write_bytes(0x1100, b"NEW\0").unwrap();
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0181, 2, 0x1100, &mut memory),
        Some(2)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x018b, 0, 0, &mut memory),
        Some(11)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x018a, 2, 0, &mut memory),
        Some(3)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0189, 2, 0x1200, &mut memory),
        Some(3)
    );
    let mut text = [0; 4];
    memory.read_bytes(0x1200, &mut text).unwrap();
    assert_eq!(&text, b"NEW\0");
    assert_eq!(
        dispatch_system_message(&windows, list, 0x018a, 99, 0, &mut memory),
        Some(u64::MAX)
    );

    // LB_FINDSTRING matches a prefix and wraps; the exact form matches the
    // whole string. Both compare case-insensitively.
    memory.write_bytes(0x1110, b"item9\0").unwrap();
    assert_eq!(
        dispatch_system_message(&windows, list, 0x018f, u64::MAX, 0x1110, &mut memory),
        Some(10)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x01a2, u64::MAX, 0x1110, &mut memory),
        Some(10)
    );
    memory.write_bytes(0x1110, b"item\0").unwrap();
    assert_eq!(
        dispatch_system_message(&windows, list, 0x01a2, u64::MAX, 0x1110, &mut memory),
        Some(u64::MAX)
    );

    // LB_DELETESTRING answers the remaining count, or LB_ERR.
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0182, 2, 0, &mut memory),
        Some(10)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0182, 99, 0, &mut memory),
        Some(u64::MAX)
    );

    // LB_SETTOPINDEX accepts a valid index, clamps it to the last page, and
    // refuses an index outside the items.
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0197, 3, 0, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x018e, 0, 0, &mut memory),
        Some(3)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0197, 9, 0, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x018e, 0, 0, &mut memory),
        Some(4)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0197, 10, 0, &mut memory),
        Some(u64::MAX)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x018e, 0, 0, &mut memory),
        Some(4)
    );

    // LB_SETSEL and LB_GETSELITEMS follow the multiple-selection rules.
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0190, 0, 0, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0185, 1, 1, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0185, 1, 3, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0190, 0, 0, &mut memory),
        Some(2)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0191, 4, 0x1300, &mut memory),
        Some(2)
    );
    assert_eq!(memory.read_u32(0x1300).unwrap(), 1);
    assert_eq!(memory.read_u32(0x1304).unwrap(), 3);
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0187, 1, 0, &mut memory),
        Some(1)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0187, 0, 0, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0187, 10, 0, &mut memory),
        Some(u64::MAX)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0185, 1, u64::MAX, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0190, 0, 0, &mut memory),
        Some(10)
    );

    // The caret is independent of the selection in a multiple list.
    assert_eq!(
        dispatch_system_message(&windows, list, 0x019e, 5, 0, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x019f, 0, 0, &mut memory),
        Some(5)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x019e, 99, 0, &mut memory),
        Some(u64::MAX)
    );
    // In a multiple box LB_GETCURSEL answers the focus item.
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0188, 0, 0, &mut memory),
        Some(5)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0186, 1, 0, &mut memory),
        Some(u64::MAX)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x01a1, 0, 0, &mut memory),
        Some(8)
    );

    // An empty box keeps every query inside its documented sentinel.
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0184, 0, 0, &mut memory),
        Some(0)
    );
    for (message, wparam, lparam) in [(0x018b, 0, 0), (0x0190, 0, 0), (0x018e, 0, 0)] {
        assert_eq!(
            dispatch_system_message(&windows, list, message, wparam, lparam, &mut memory),
            Some(0)
        );
    }
    for (message, wparam, lparam) in [
        (0x0189, 0, 0x1200),
        (0x018a, 0, 0),
        (0x0182, 0, 0),
        (0x018f, u64::MAX, 0x1110),
        (0x0185, 1, 0),
        (0x019e, 0, 0),
        (0x0197, 0, 0),
    ] {
        assert_eq!(
            dispatch_system_message(&windows, list, message, wparam, lparam, &mut memory),
            Some(u64::MAX),
            "message {message:#x}"
        );
    }
    // LB_* messages do not answer for another class.
    assert_eq!(
        dispatch_system_message(&windows, parent, 0x018b, 0, 0, &mut memory),
        None
    );
}

#[test]
fn a_single_selection_list_box_uses_the_cursor_and_refuses_multiple_messages() {
    let (_, state, windows, mut memory) = setup();
    let parent = insert_window(&windows, &state, 0);
    let list = create_system_child(
        &state,
        &windows,
        &mut memory,
        b"ListBox\0",
        WS_CHILD | WS_VISIBLE,
        parent,
        (4, 4, 60, 52),
    );
    add_list_items(
        &windows,
        &mut memory,
        list,
        &[b"ONE\0", b"TWO\0", b"THREE\0"],
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0186, 1, 0, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0188, 0, 0, &mut memory),
        Some(1)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0187, 2, 0, &mut memory),
        Some(0)
    );
    // LB_SETSEL, LB_GETSELCOUNT and LB_GETSELITEMS are multiple-only.
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0185, 1, 0, &mut memory),
        Some(u64::MAX)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0190, 0, 0, &mut memory),
        Some(u64::MAX)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0191, 1, 0x1300, &mut memory),
        Some(u64::MAX)
    );
    // LB_SETCARETINDEX is refused when the single selection owns the focus...
    assert_eq!(
        dispatch_system_message(&windows, list, 0x019e, 0, 0, &mut memory),
        Some(u64::MAX)
    );
    // ...and accepted when no item is selected. It also scrolls.
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0186, u64::MAX, 0, &mut memory),
        Some(u64::MAX)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0188, 0, 0, &mut memory),
        Some(u64::MAX)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x019e, 2, 0, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x019f, 0, 0, &mut memory),
        Some(2)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0197, 3, 0, &mut memory),
        Some(u64::MAX)
    );
}

#[test]
fn a_scrolled_list_box_paints_the_independent_oracle_scene() {
    let (windows, mut memory, parent, list) =
        list_scene(WS_CHILD | WS_VISIBLE | WS_VSCROLL, (4, 4, 92, 52));
    let items: Vec<Vec<u8>> = (0..10)
        .map(|index| format!("ITEM{index}\0").into())
        .collect();
    let borrowed: Vec<&[u8]> = items.iter().map(Vec::as_slice).collect();
    add_list_items(&windows, &mut memory, list, &borrowed);
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0197, 3, 0, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0186, 5, 0, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, parent, WM_PAINT, 0, 0, &mut memory),
        Some(0)
    );
    let table = windows.lock().expect("guest windows");
    let surface = table.windows[&parent].paint.as_ref().unwrap();
    assert_eq!(
        surface.pixels(),
        include_bytes!("../../../../ui-controls/tests/fixtures/list-scroll-scene.rgba")
    );
    check_json_key_pixels(
        include_str!("../../../../ui-controls/tests/fixtures/list-scroll-scene.json"),
        surface,
    );
}

#[test]
fn a_multiple_selection_list_box_paints_the_independent_oracle_scene() {
    let (windows, mut memory, parent, list) =
        list_scene(WS_CHILD | WS_VISIBLE | LBS_MULTIPLESEL, (4, 4, 80, 52));
    add_list_items(
        &windows,
        &mut memory,
        list,
        &[b"ALPHA\0", b"BRAVO\0", b"CHARLIE\0", b"DELTA\0", b"ECHO\0"],
    );
    for index in [1u64, 3] {
        assert_eq!(
            dispatch_system_message(&windows, list, 0x0185, 1, index, &mut memory),
            Some(0)
        );
    }
    assert_eq!(
        dispatch_system_message(&windows, list, 0x0190, 0, 0, &mut memory),
        Some(2)
    );
    assert_eq!(
        dispatch_system_message(&windows, parent, WM_PAINT, 0, 0, &mut memory),
        Some(0)
    );
    let table = windows.lock().expect("guest windows");
    let surface = table.windows[&parent].paint.as_ref().unwrap();
    assert_eq!(
        surface.pixels(),
        include_bytes!("../../../../ui-controls/tests/fixtures/list-multi-scene.rgba")
    );
    check_json_key_pixels(
        include_str!("../../../../ui-controls/tests/fixtures/list-multi-scene.json"),
        surface,
    );
}

/// Read the numbers of the first JSON array at or after `start`.
fn json_numbers(text: &str, start: usize, count: usize) -> (Vec<i64>, usize) {
    let bytes = text.as_bytes();
    let mut cursor = start;
    while cursor < bytes.len() && bytes[cursor] != b'[' {
        cursor += 1;
    }
    cursor += 1;
    let mut values = Vec::with_capacity(count);
    while values.len() < count {
        while cursor < bytes.len() && !bytes[cursor].is_ascii_digit() && bytes[cursor] != b'-' {
            cursor += 1;
        }
        assert!(cursor < bytes.len(), "a JSON array ended early");
        let begin = cursor;
        if bytes[cursor] == b'-' {
            cursor += 1;
        }
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            cursor += 1;
        }
        values.push(text[begin..cursor].parse().expect("a JSON number"));
    }
    (values, cursor)
}

/// Check every ``key_pixels`` entry of the oracle JSON against a surface, so
/// the artifact is not only checked by its own generator.
fn check_json_key_pixels(json: &str, surface: &xenora_ui_controls::paint::Surface) {
    let start = json.find("\"key_pixels\"").expect("key_pixels");
    let tail = &json[start..];
    let end = tail.find("\"rect\"").expect("key_pixels end");
    let section = &tail[..end];
    let mut cursor = 0;
    let mut checked = 0;
    while let Some(offset) = section[cursor..].find("\"color\"") {
        let color_at = cursor + offset + "\"color\"".len();
        let (color, after_color) = json_numbers(section, color_at, 4);
        let point_at = after_color
            + section[after_color..]
                .find("\"point\"")
                .expect("key pixel point")
            + "\"point\"".len();
        let (point, after_point) = json_numbers(section, point_at, 2);
        let rgba = [
            color[0] as u8,
            color[1] as u8,
            color[2] as u8,
            color[3] as u8,
        ];
        assert_eq!(
            surface.pixel(point[0] as i32, point[1] as i32),
            Some(rgba),
            "JSON key pixel ({}, {})",
            point[0],
            point[1]
        );
        cursor = after_point;
        checked += 1;
    }
    assert!(checked >= 4, "the JSON lists key pixels");
}

/// Drain the `WM_COMMAND` notification codes queued for one thread.
fn take_command_codes(queues: &Arc<Mutex<MessageQueues>>, thread: u32) -> Vec<u32> {
    let mut queues = queues.lock().expect("guest message queues");
    let Some(queue) = queues.get_mut(&thread) else {
        return Vec::new();
    };
    queue
        .drain(..)
        .map(|message| (message.wparam >> 16) as u32)
        .collect()
}

#[test]
fn edit_control_messages_update_the_model_and_legacy_fields() {
    let (_, state, windows, mut memory) = setup();
    let parent = insert_window(&windows, &state, 1001);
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
    }
    let edit = create_system_child(
        &state,
        &windows,
        &mut memory,
        b"Edit\0",
        WS_CHILD | WS_VISIBLE | 0x0080, // ES_AUTOHSCROLL
        parent,
        (4, 4, 92, 20),
    );
    memory.write_bytes(0x1100, b"HELLO\0").unwrap();
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x000c, 0, 0x1100, &mut memory),
        Some(1)
    );
    // WM_SETTEXT moves the caret to the end.
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00b0, 0, 0, &mut memory),
        Some(5 | (5 << 16))
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00b1, 1, 3, &mut memory),
        Some(1)
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00b0, 0, 0, &mut memory),
        Some(1 | (3 << 16))
    );
    // Typing replaces the selection.
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x0102, u64::from(b'X'), 0, &mut memory),
        Some(0)
    );
    let mut text = [0; 8];
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x000d, 8, 0x1110, &mut memory),
        Some(4)
    );
    memory.read_bytes(0x1110, &mut text).unwrap();
    assert_eq!(&text[..5], b"HXLO\0");
    // The keyboard edits through the same buffer.
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x0100, 0x08, 0, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x0100, 0x24, 0, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x0100, 0x2e, 0, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00b0, 0, 0, &mut memory),
        Some(0)
    );
    // Line and modification answers.
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00ba, 0, 0, &mut memory),
        Some(1)
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00bb, 0, 0, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00c1, 1, 0, &mut memory),
        Some(2)
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00b8, 0, 0, &mut memory),
        Some(1)
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00b9, 0, 0, &mut memory),
        Some(0)
    );
    // There is no undo stack.
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00c6, 0, 0, &mut memory),
        Some(0)
    );
    // Limits, password mask and read-only state.
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00c5, 4, 0, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00d5, 0, 0, &mut memory),
        Some(4)
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00cc, 0x2a, 0, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00d2, 0, 0, &mut memory),
        Some(0x2a)
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00cf, 1, 0, &mut memory),
        Some(1)
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x0007, 0, 0, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x0008, 0, 0, &mut memory),
        Some(0)
    );
    let table = windows.lock().expect("guest windows");
    let window = &table.windows[&edit];
    assert!(window.edit.as_ref().unwrap().read_only());
    assert_eq!(window.text, b"LO");
    assert_eq!(window.selection, (0, 0));
    // The focus changes and text edits queued EN_* codes for the parent.
    assert!(window.pending_notifications.contains(&0x0100)); // EN_SETFOCUS
    assert!(window.pending_notifications.contains(&0x0200)); // EN_KILLFOCUS
    assert!(window.pending_notifications.contains(&0x0300)); // EN_CHANGE
}

#[test]
fn multiline_edit_lines_scroll_and_paint() {
    let (_, state, windows, mut memory) = setup();
    let parent = insert_window(&windows, &state, 1001);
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
    }
    let edit = create_system_child(
        &state,
        &windows,
        &mut memory,
        b"Edit\0",
        WS_CHILD | WS_VISIBLE | 0x0004 | 0x1000, // ES_MULTILINE | ES_WANTRETURN
        parent,
        (4, 4, 100, 40),
    );
    memory.write_bytes(0x1100, b"ONE\nTWO\0").unwrap();
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x000c, 0, 0x1100, &mut memory),
        Some(1)
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00ba, 0, 0, &mut memory),
        Some(2)
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00bb, 1, 0, &mut memory),
        Some(4)
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00c1, 0, 0, &mut memory),
        Some(3)
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00c9, 5, 0, &mut memory),
        Some(1)
    );
    // ES_WANTRETURN keeps Enter as a newline.
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x0100, 0x0d, 0, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00ba, 0, 0, &mut memory),
        Some(3)
    );
    // EM_LINESCROLL takes the horizontal cells first and the lines second.
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00b6, 0, 1, &mut memory),
        Some(1)
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00ce, 0, 0, &mut memory),
        Some(1)
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00b7, 0, 0, &mut memory),
        Some(0)
    );
    assert_eq!(
        dispatch_system_message(&windows, parent, 0x000f, 0, 0, &mut memory),
        Some(0)
    );
    let table = windows.lock().expect("guest windows");
    assert!(table.windows[&parent].paint.is_some());
    assert_eq!(table.windows[&edit].edit.as_ref().unwrap().line_count(), 3);
}

#[test]
fn edit_notifications_and_clipboard_shortcuts_use_the_desktop() {
    let (_, state, windows, mut memory) = setup();
    let parent = insert_window(&windows, &state, 1001);
    let queues = Arc::new(Mutex::new(MessageQueues::new()));
    let shared = Arc::new(Mutex::new(super::super::desktop::DesktopState::default()));
    let desktop = Desktop {
        windows: Arc::clone(&windows),
        queues: Arc::clone(&queues),
        state: Arc::clone(&state),
        shared: Arc::clone(&shared),
    };
    let edit = create_system_child(
        &state,
        &windows,
        &mut memory,
        b"Edit\0",
        WS_CHILD | WS_VISIBLE,
        parent,
        (4, 4, 92, 20),
    );
    assert!(matches!(
        dispatch_to_window(&desktop, &state, 0, edit, 0x0007, 0, 0, &mut memory).unwrap(),
        CallbackStart::Return(0)
    ));
    memory.write_bytes(0x1100, b"HELLO\0").unwrap();
    assert!(matches!(
        dispatch_to_window(&desktop, &state, 0, edit, 0x000c, 0, 0x1100, &mut memory).unwrap(),
        CallbackStart::Return(1)
    ));
    assert_eq!(
        take_command_codes(&queues, state.thread_id),
        vec![0x0100, 0x0400, 0x0300]
    );
    // The control reads the guest key state for the Ctrl shortcuts.
    {
        let mut shared = shared.lock().expect("desktop state");
        let mut keys = [0u8; 256];
        keys[0x11] = 0x80;
        shared.set_key_state(state.thread_id, keys);
    }
    for key in [0x41u64, 0x43] {
        assert!(matches!(
            dispatch_to_window(&desktop, &state, 0, edit, 0x0100, key, 0, &mut memory).unwrap(),
            CallbackStart::Return(0)
        ));
    }
    assert!(take_command_codes(&queues, state.thread_id).is_empty());
    assert_eq!(
        shared
            .lock()
            .expect("desktop state")
            .clipboard
            .wide_text()
            .as_deref(),
        Some("HELLO")
    );
    // The End key clears the selection; a WM_CHAR Ctrl+V then pastes.
    assert!(matches!(
        dispatch_to_window(&desktop, &state, 0, edit, 0x0100, 0x23, 0, &mut memory).unwrap(),
        CallbackStart::Return(0)
    ));
    assert!(matches!(
        dispatch_to_window(&desktop, &state, 0, edit, 0x0102, 0x16, 0, &mut memory).unwrap(),
        CallbackStart::Return(0)
    ));
    assert_eq!(
        take_command_codes(&queues, state.thread_id),
        vec![0x0400, 0x0300]
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x000d, 16, 0x1110, &mut memory),
        Some(10)
    );
    let mut text = [0; 16];
    memory.read_bytes(0x1110, &mut text).unwrap();
    assert_eq!(&text[..11], b"HELLOHELLO\0");
}

/// Start one titled system child through the same private creation path.
fn create_system_child_titled(
    state: &Arc<ServicesState>,
    windows: &Arc<Mutex<WindowState>>,
    memory: &mut GuestMemory,
    class: &[u8],
    style: u32,
    parent: u64,
    rect: (i32, i32, i32, i32),
    title: u64,
) -> u64 {
    let desktop = Desktop {
        windows: Arc::clone(windows),
        queues: Arc::new(Mutex::new(MessageQueues::new())),
        state: Arc::clone(state),
        shared: Arc::new(Mutex::new(super::super::desktop::DesktopState::default())),
    };
    if !memory.can_write(0x10000, class.len()) {
        memory
            .map_region(0x10000, 0x1000, MemoryPermissions::READ_WRITE)
            .unwrap();
    }
    memory.write_bytes(0x10000, class).unwrap();
    let mut cpu = CpuState::default();
    cpu.set(Register::Rcx, 0);
    cpu.set(Register::Rdx, 0x10000);
    cpu.set(Register::R8, title);
    cpu.set(Register::R9, u64::from(style));
    cpu.set(Register::Rsp, 0x1900);
    let stack = [
        rect.0 as u64,
        rect.1 as u64,
        rect.2 as u64,
        rect.3 as u64,
        parent,
        0,
        0,
        0,
    ];
    for (index, value) in stack.iter().enumerate() {
        memory
            .write_u64(0x1900 + 40 + 8 * index as u64, *value)
            .unwrap();
    }
    let hwnd = match start_creation(&desktop, state, &Win64Args::new(&cpu), 0, memory).unwrap() {
        CallbackStart::Return(hwnd) => hwnd,
        CallbackStart::Call { .. } => panic!("a system control runs no guest entry"),
    };
    assert_ne!(hwnd, 0, "creation refused with {}", state.last_error(0));
    hwnd
}

#[test]
fn create_window_ex_a_keeps_the_title_and_set_focus_reaches_the_model() {
    let (registry, state, windows, mut memory) = setup();
    let parent = insert_window(&windows, &state, 1001);
    memory.write_bytes(0x1200, b"SEED\0").unwrap();
    let edit = create_system_child_titled(
        &state,
        &windows,
        &mut memory,
        b"Edit\0",
        WS_CHILD | WS_VISIBLE,
        parent,
        (4, 4, 92, 20),
        0x1200,
    );
    {
        let table = windows.lock().expect("guest windows");
        let window = &table.windows[&edit];
        assert_eq!(window.text, b"SEED");
        assert_eq!(window.edit.as_ref().unwrap().text(), "SEED");
        assert_eq!(window.selection, (4, 4));
    }
    // SetWindowTextA edits the model instead of the legacy fields alone.
    memory.write_bytes(0x1100, b"HELLO\0").unwrap();
    assert_eq!(
        call(
            &registry,
            &mut memory,
            "SetWindowTextA",
            [edit, 0x1100, 0, 0]
        ),
        1
    );
    {
        let table = windows.lock().expect("guest windows");
        let window = &table.windows[&edit];
        assert_eq!(window.text, b"HELLO");
        assert_eq!(window.edit.as_ref().unwrap().text(), "HELLO");
        assert_eq!(window.selection, (5, 5));
    }
    // The SetFocus path moves the edit model and queues its focus notices.
    let queues = Arc::new(Mutex::new(MessageQueues::new()));
    let shared = Arc::new(Mutex::new(super::super::desktop::DesktopState::default()));
    let desktop = Desktop {
        windows: Arc::clone(&windows),
        queues: Arc::clone(&queues),
        state: Arc::clone(&state),
        shared,
    };
    desktop.sync_edit_focus(&mut memory, state.thread_id, 0, edit);
    assert!(
        windows.lock().expect("guest windows").windows[&edit]
            .edit
            .as_ref()
            .unwrap()
            .focused()
    );
    assert_eq!(take_command_codes(&queues, state.thread_id), vec![0x0100]);
    desktop.sync_edit_focus(&mut memory, state.thread_id, edit, 0);
    assert!(
        !windows.lock().expect("guest windows").windows[&edit]
            .edit
            .as_ref()
            .unwrap()
            .focused()
    );
    assert_eq!(take_command_codes(&queues, state.thread_id), vec![0x0200]);
}

#[test]
fn edit_clipboard_messages_and_shift_navigation_use_the_model() {
    let (_, state, windows, mut memory) = setup();
    let parent = insert_window(&windows, &state, 1001);
    let queues = Arc::new(Mutex::new(MessageQueues::new()));
    let shared = Arc::new(Mutex::new(super::super::desktop::DesktopState::default()));
    let desktop = Desktop {
        windows: Arc::clone(&windows),
        queues: Arc::clone(&queues),
        state: Arc::clone(&state),
        shared: Arc::clone(&shared),
    };
    let edit = create_system_child(
        &state,
        &windows,
        &mut memory,
        b"Edit\0",
        WS_CHILD | WS_VISIBLE,
        parent,
        (4, 4, 92, 20),
    );
    memory.write_bytes(0x1100, b"HELLO\0").unwrap();
    assert!(matches!(
        dispatch_to_window(&desktop, &state, 0, edit, 0x000c, 0, 0x1100, &mut memory).unwrap(),
        CallbackStart::Return(1)
    ));
    // WM_COPY copies the selection, WM_CLEAR deletes it and WM_PASTE restores.
    assert!(matches!(
        dispatch_to_window(
            &desktop,
            &state,
            0,
            edit,
            0x00b1,
            0,
            -1i64 as u64,
            &mut memory
        )
        .unwrap(),
        CallbackStart::Return(1)
    ));
    assert!(matches!(
        dispatch_to_window(&desktop, &state, 0, edit, 0x0301, 0, 0, &mut memory).unwrap(),
        CallbackStart::Return(0)
    ));
    assert_eq!(
        shared
            .lock()
            .expect("desktop state")
            .clipboard
            .wide_text()
            .as_deref(),
        Some("HELLO")
    );
    assert!(matches!(
        dispatch_to_window(&desktop, &state, 0, edit, 0x0303, 0, 0, &mut memory).unwrap(),
        CallbackStart::Return(0)
    ));
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00b0, 0, 0, &mut memory),
        Some(0)
    );
    assert!(matches!(
        dispatch_to_window(&desktop, &state, 0, edit, 0x0302, 0, 0, &mut memory).unwrap(),
        CallbackStart::Return(0)
    ));
    let mut text = [0; 8];
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x000d, 8, 0x1110, &mut memory),
        Some(5)
    );
    memory.read_bytes(0x1110, &mut text).unwrap();
    assert_eq!(&text[..6], b"HELLO\0");
    // Shift with Left extends the selection from the caret.
    {
        let mut shared = shared.lock().expect("desktop state");
        let mut keys = [0u8; 256];
        keys[0x10] = 0x80;
        shared.set_key_state(state.thread_id, keys);
    }
    assert!(matches!(
        dispatch_to_window(&desktop, &state, 0, edit, 0x0100, 0x25, 0, &mut memory).unwrap(),
        CallbackStart::Return(0)
    ));
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x00b0, 0, 0, &mut memory),
        Some(4 | (5 << 16))
    );
}

/// Drain queued `WM_COMMAND` records as (code, control id, lParam, window).
fn take_command_records(
    queues: &Arc<Mutex<MessageQueues>>,
    thread: u32,
) -> Vec<(u32, u64, u64, u64)> {
    let mut queues = queues.lock().expect("guest message queues");
    let Some(queue) = queues.get_mut(&thread) else {
        return Vec::new();
    };
    queue
        .drain(..)
        .map(|message| {
            (
                (message.wparam >> 16) as u32,
                message.wparam & 0xffff,
                message.lparam,
                message.hwnd,
            )
        })
        .collect()
}

fn edit_is_focused(windows: &Arc<Mutex<WindowState>>, hwnd: u64) -> bool {
    windows.lock().expect("guest windows").windows[&hwnd]
        .edit
        .as_ref()
        .expect("edit model")
        .focused()
}

#[test]
fn edit_focus_transitions_post_kill_then_set_in_order() {
    let (_, state, windows, mut memory) = setup();
    let parent = insert_window(&windows, &state, 1001);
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
    }
    let queues = Arc::new(Mutex::new(MessageQueues::new()));
    let shared = Arc::new(Mutex::new(super::super::desktop::DesktopState::default()));
    let desktop = Desktop {
        windows: Arc::clone(&windows),
        queues: Arc::clone(&queues),
        state: Arc::clone(&state),
        shared,
    };
    let first = create_system_child(
        &state,
        &windows,
        &mut memory,
        b"Edit\0",
        WS_CHILD | WS_VISIBLE,
        parent,
        (4, 4, 40, 20),
    );
    let second = create_system_child(
        &state,
        &windows,
        &mut memory,
        b"Edit\0",
        WS_CHILD | WS_VISIBLE,
        parent,
        (50, 4, 40, 20),
    );
    {
        let mut table = windows.lock().expect("guest windows");
        table.windows.get_mut(&first).unwrap().id = 101;
        table.windows.get_mut(&second).unwrap().id = 102;
    }
    desktop.sync_edit_focus(&mut memory, state.thread_id, 0, first);
    assert!(edit_is_focused(&windows, first));
    assert_eq!(
        take_command_records(&queues, state.thread_id),
        vec![(0x0100, 101, first, parent)]
    );
    desktop.sync_edit_focus(&mut memory, state.thread_id, first, second);
    assert!(!edit_is_focused(&windows, first));
    assert!(edit_is_focused(&windows, second));
    // The old control reports first, then the new one.
    assert_eq!(
        take_command_records(&queues, state.thread_id),
        vec![(0x0200, 101, first, parent), (0x0100, 102, second, parent)]
    );
}

#[test]
fn edit_selection_follows_focus_and_es_nohidesel_keeps_it() {
    let (_, state, windows, mut memory) = setup();
    let parent = insert_window(&windows, &state, 1001);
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
    }
    let queues = Arc::new(Mutex::new(MessageQueues::new()));
    let shared = Arc::new(Mutex::new(super::super::desktop::DesktopState::default()));
    let desktop = Desktop {
        windows: Arc::clone(&windows),
        queues: Arc::clone(&queues),
        state: Arc::clone(&state),
        shared,
    };
    let edit = create_system_child(
        &state,
        &windows,
        &mut memory,
        b"Edit\0",
        WS_CHILD | WS_VISIBLE,
        parent,
        (4, 4, 92, 20),
    );
    memory.write_bytes(0x1100, b"HELLO\0").unwrap();
    assert!(matches!(
        dispatch_to_window(&desktop, &state, 0, edit, 0x000c, 0, 0x1100, &mut memory).unwrap(),
        CallbackStart::Return(1)
    ));
    assert!(matches!(
        dispatch_to_window(&desktop, &state, 0, edit, 0x00b1, 1, 4, &mut memory).unwrap(),
        CallbackStart::Return(1)
    ));
    // Focus shows the band and the caret at the active end.
    desktop.sync_edit_focus(&mut memory, state.thread_id, 0, edit);
    assert_eq!(
        dispatch_system_message(&windows, parent, 0x000f, 0, 0, &mut memory),
        Some(0)
    );
    {
        let table = windows.lock().expect("guest windows");
        let surface = table.windows[&parent].paint.as_ref().unwrap();
        assert_eq!(surface.pixel(14, 7), Some([0, 120, 215, 255]));
        assert_eq!(surface.pixel(23, 7), Some([0, 0, 0, 255]));
        assert_eq!(surface.pixel(11, 8), Some([255, 255, 255, 255]));
    }
    // Focus loss hides the band and the caret.
    desktop.sync_edit_focus(&mut memory, state.thread_id, edit, 0);
    assert_eq!(
        dispatch_system_message(&windows, parent, 0x000f, 0, 0, &mut memory),
        Some(0)
    );
    {
        let table = windows.lock().expect("guest windows");
        let surface = table.windows[&parent].paint.as_ref().unwrap();
        assert_eq!(surface.pixel(14, 7), Some([255, 255, 255, 255]));
        assert_eq!(surface.pixel(23, 7), Some([255, 255, 255, 255]));
        assert_eq!(surface.pixel(11, 8), Some([0, 0, 0, 255]));
    }
    // ES_NOHIDESEL keeps the band without a focus and without a caret.
    let kept = create_system_child(
        &state,
        &windows,
        &mut memory,
        b"Edit\0",
        WS_CHILD | WS_VISIBLE | 0x0100,
        parent,
        (4, 30, 92, 20),
    );
    memory.write_bytes(0x1200, b"HELLO\0").unwrap();
    assert!(matches!(
        dispatch_to_window(&desktop, &state, 0, kept, 0x000c, 0, 0x1200, &mut memory).unwrap(),
        CallbackStart::Return(1)
    ));
    assert!(matches!(
        dispatch_to_window(&desktop, &state, 0, kept, 0x00b1, 1, 4, &mut memory).unwrap(),
        CallbackStart::Return(1)
    ));
    assert_eq!(
        dispatch_system_message(&windows, parent, 0x000f, 0, 0, &mut memory),
        Some(0)
    );
    {
        let table = windows.lock().expect("guest windows");
        let surface = table.windows[&parent].paint.as_ref().unwrap();
        assert_eq!(surface.pixel(14, 33), Some([0, 120, 215, 255]));
        assert_eq!(surface.pixel(23, 33), Some([255, 255, 255, 255]));
    }
}

#[test]
fn def_window_proc_drains_edit_notifications_in_the_same_call() {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let windows = Arc::new(Mutex::new(WindowState::default()));
    let queues = Arc::new(Mutex::new(MessageQueues::new()));
    let shared = Arc::new(Mutex::new(super::super::desktop::DesktopState::default()));
    let mut registry = ImportRegistry::new();
    register(&mut registry, &state, &windows, &queues, &shared);
    let mut memory = GuestMemory::new();
    memory
        .map_region(0x1000, 0x4000, MemoryPermissions::READ_WRITE)
        .unwrap();
    let parent = insert_window(&windows, &state, 1001);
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
    }
    let edit = create_system_child(
        &state,
        &windows,
        &mut memory,
        b"Edit\0",
        WS_CHILD | WS_VISIBLE,
        parent,
        (4, 4, 92, 20),
    );
    memory.write_bytes(0x1100, b"A\0").unwrap();
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x000c, 0, 0x1100, &mut memory),
        Some(1)
    );
    // The direct dispatcher leaves notices pending by design; start clean so
    // the next records prove DefWindowProcA drained its own dispatch.
    windows
        .lock()
        .expect("guest windows")
        .windows
        .get_mut(&edit)
        .unwrap()
        .pending_notifications
        .clear();
    let mut cpu = CpuState::default();
    cpu.set(Register::Rcx, edit);
    cpu.set(Register::Rdx, 0x0102);
    cpu.set(Register::R8, u64::from(b'B'));
    cpu.set(Register::R9, 0);
    let started = registry
        .start_callback_task(
            MODULE,
            &ImportName::Name("DefWindowProcA".into()),
            &Win64Args::new(&cpu),
            0,
            &mut memory,
            0,
        )
        .unwrap();
    assert!(matches!(started, CallbackStart::Return(0)));
    // The WM_CHAR happened inside DefWindowProcA, and its notices are already
    // in the parent queue when the call returns.
    assert_eq!(
        take_command_codes(&queues, state.thread_id),
        vec![0x0400, 0x0300]
    );
    assert_eq!(
        dispatch_system_message(&windows, edit, 0x000d, 8, 0x1110, &mut memory),
        Some(2)
    );
    let mut text = [0; 8];
    memory.read_bytes(0x1110, &mut text).unwrap();
    assert_eq!(&text[..3], b"AB\0");
}
