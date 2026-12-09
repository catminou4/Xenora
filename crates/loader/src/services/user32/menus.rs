// SPDX-License-Identifier: GPL-3.0-or-later

//! Process menus and accelerator tables.
//!
//! Menus are in-memory trees, as `CreateMenu` and `AppendMenuA` build them.
//! `LoadMenuIndirectA` reads the classic or extended menu template through the
//! clean-room parser. `TranslateAcceleratorA` matches only a virtual-key
//! entry: Xenora has no keyboard layout, so it cannot turn a key stroke into
//! an ANSI character and character-only accelerators are never translated.

use super::windows::{Desktop, ERROR_INVALID_WINDOW_HANDLE, WindowState, write_ansi_text};
use super::{MODULE, MessageQueues};
use crate::cpu::ExitReason;
use crate::imports::{
    CallbackStart, CallbackStep, CallbackTask, ImportRegistry, ServiceStatus,
};
use crate::memory::GuestMemory;
use crate::services::{
    ERROR_INVALID_PARAMETER, ERROR_NOACCESS, ERROR_NOT_SUPPORTED, ServicesState,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use xenora_ui_controls::accel::{
    AcceleratorMessage, AcceleratorTable, MAX_ENTRIES, MIN_ENTRIES,
};
use xenora_ui_controls::clipboard::ansi_from_wide;
use xenora_ui_controls::menu::{
    MF_BYPOSITION, MF_CHECKED, MF_DISABLED, MF_ENABLED, MF_GRAYED, MF_POPUP, MF_SEPARATOR,
    Menu, MenuItem, parse_any,
};

const ERROR_MENU_ITEM_NOT_FOUND: u32 = 1456;
const WM_COMMAND: u64 = 0x0111;
const WM_KEYDOWN: u32 = 0x0100;
const WM_SYSKEYDOWN: u32 = 0x0104;
const FIRST_MENU: u64 = 0x4d45_0000_0000;
const FIRST_ACCELERATOR: u64 = 0x4143_0000_0000;
const MAX_MENUS: u64 = 4096;
const MAX_TEMPLATE_BYTES: usize = 65_536;

struct MenuState {
    menus: BTreeMap<u64, Menu>,
    accelerators: BTreeMap<u64, AcceleratorTable>,
    // A parent stores a copy of a popup's tree; the guest keeps the handle it
    // passed, so the mapping lets `GetSubMenu` answer that same handle.
    popup_handles: BTreeMap<(u64, usize), u64>,
    next_menu: u64,
    next_accelerator: u64,
}

impl Default for MenuState {
    fn default() -> Self {
        Self {
            menus: BTreeMap::new(),
            accelerators: BTreeMap::new(),
            popup_handles: BTreeMap::new(),
            next_menu: FIRST_MENU,
            next_accelerator: FIRST_ACCELERATOR,
        }
    }
}

impl MenuState {
    fn insert_menu(&mut self, menu: Menu) -> Option<u64> {
        if self.menus.len() as u64 >= MAX_MENUS {
            return None;
        }
        let handle = self.next_menu;
        self.next_menu = self.next_menu.checked_add(1)?;
        self.menus.insert(handle, menu);
        Some(handle)
    }
}

fn read_guest_template(memory: &GuestMemory, address: u64) -> Result<Vec<u8>, u32> {
    if address == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut bytes = Vec::new();
    for offset in 0..MAX_TEMPLATE_BYTES as u64 {
        match memory.read_u8(address.checked_add(offset).ok_or(ERROR_NOACCESS)?) {
            Ok(byte) => bytes.push(byte),
            Err(_) => break,
        }
    }
    if bytes.is_empty() {
        return Err(ERROR_NOACCESS);
    }
    Ok(bytes)
}

/// Keep the popup-handle map in step with an insert or a delete at `at`.
fn shift_popup_handles(
    handles: &mut BTreeMap<(u64, usize), u64>,
    menu: u64,
    at: usize,
    insert: bool,
) {
    let entries: Vec<((u64, usize), u64)> = handles
        .iter()
        .filter(|((owner, _), _)| *owner == menu)
        .map(|(key, value)| (*key, *value))
        .collect();
    for ((owner, index), handle) in entries {
        handles.remove(&(owner, index));
        let moved = if insert {
            if index >= at {
                Some(index + 1)
            } else {
                Some(index)
            }
        } else if index == at {
            None
        } else if index > at {
            Some(index - 1)
        } else {
            Some(index)
        };
        if let Some(index) = moved {
            handles.insert((owner, index), handle);
        }
    }
}

fn item_index(menu: &Menu, flags: u32, item: u64) -> Option<usize> {
    if flags & MF_BYPOSITION != 0 {
        usize::try_from(item).ok().filter(|index| *index < menu.len())
    } else {
        menu.find_command(item as u32).map(|(index, _)| index)
    }
}

fn previous_state(item: &MenuItem) -> u64 {
    if item.enabled {
        u64::from(MF_ENABLED)
    } else {
        u64::from(MF_GRAYED)
    }
}

struct ReturnOne;

impl CallbackTask for ReturnOne {
    fn resume(
        &mut self,
        _: u64,
        _: u64,
        _: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        Ok(CallbackStep::Return(1))
    }
}

pub(super) fn register(
    registry: &mut ImportRegistry,
    state: &Arc<ServicesState>,
    windows: &Arc<Mutex<WindowState>>,
    queues: &Arc<Mutex<MessageQueues>>,
) {
    let desktop = Desktop {
        windows: Arc::clone(windows),
        queues: Arc::clone(queues),
    };
    let shared = Arc::new(Mutex::new(MenuState::default()));

    // A popup menu and a menu bar share this tree; only their placement in a
    // window differs, and no window draws either here.
    for symbol in ["CreateMenu", "CreatePopupMenu"] {
        let menu_state = Arc::clone(state);
        let menu_shared = Arc::clone(&shared);
        registry.register_with_status(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |_, cpu, _| {
                match menu_shared
                    .lock()
                    .expect("menu state")
                    .insert_menu(Menu::new())
                {
                    Some(handle) => Ok(handle),
                    None => menu_state.fail(cpu.gs_base, ERROR_NOT_SUPPORTED, 0),
                }
            },
        );
    }

    let append_state = Arc::clone(state);
    let append_shared = Arc::clone(&shared);
    registry.register_with_status(
        MODULE,
        "AppendMenuA",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            let flags = args.rdx as u32;
            let item = args.r8;
            let text = args.r9;
            let mut shared = append_shared.lock().expect("menu state");
            // Resolve a popup child before the mutable borrow of the parent.
            let popup_child = if flags & MF_POPUP != 0 {
                match shared.menus.get(&item).cloned() {
                    Some(child) => Some(child),
                    None => return append_state.fail(teb, ERROR_INVALID_PARAMETER, 0),
                }
            } else {
                None
            };
            let name = match super::windows::read_ansi_text(memory, text, 4096) {
                Ok(name) => String::from_utf8_lossy(&name).into_owned(),
                Err(error) => return append_state.fail(teb, error, 0),
            };
            let Some(menu) = shared.menus.get_mut(&args.rcx) else {
                return append_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
            };
            let is_popup = popup_child.is_some();
            let entry = if flags & MF_SEPARATOR != 0 {
                MenuItem::separator()
            } else if let Some(child) = popup_child {
                MenuItem::popup(name, child)
            } else {
                MenuItem::command(item as u32, name)
            };
            let mut entry = entry;
            entry.enabled = flags & (MF_GRAYED | MF_DISABLED) == 0;
            entry.checked = flags & MF_CHECKED != 0;
            let Ok(index) = menu.try_append(entry) else {
                return append_state.fail(teb, ERROR_NOT_SUPPORTED, 0);
            };
            if is_popup {
                // `GetSubMenu` answers the handle the caller passed, because a
                // guest mutates a submenu through it, not through the copy.
                shared.popup_handles.insert((args.rcx, index), item);
            }
            Ok(1)
        },
    );

    let count_state = Arc::clone(state);
    let count_shared = Arc::clone(&shared);
    registry.register_with_status(
        MODULE,
        "GetMenuItemCount",
        ServiceStatus::Partial,
        move |args, cpu, _| match count_shared.lock().expect("menu state").menus.get(&args.rcx) {
            Some(menu) => Ok(menu.len() as u64),
            None => count_state.fail(cpu.gs_base, ERROR_INVALID_PARAMETER, u64::MAX),
        },
    );

    let sub_state = Arc::clone(state);
    let sub_shared = Arc::clone(&shared);
    registry.register_with_status(
        MODULE,
        "GetSubMenu",
        ServiceStatus::Partial,
        move |args, cpu, _| {
            let shared = sub_shared.lock().expect("menu state");
            let Some(menu) = shared.menus.get(&args.rcx) else {
                return sub_state.fail(cpu.gs_base, ERROR_INVALID_PARAMETER, 0);
            };
            let index = args.rdx as usize;
            if index >= menu.len() {
                return Ok(0);
            }
            Ok(shared
                .popup_handles
                .get(&(args.rcx, index))
                .copied()
                .unwrap_or(0))
        },
    );

    let id_state = Arc::clone(state);
    let id_shared = Arc::clone(&shared);
    registry.register_with_status(
        MODULE,
        "GetMenuItemID",
        ServiceStatus::Partial,
        move |args, cpu, _| {
            let shared = id_shared.lock().expect("menu state");
            let Some(menu) = shared.menus.get(&args.rcx) else {
                return id_state.fail(cpu.gs_base, ERROR_INVALID_PARAMETER, u64::MAX);
            };
            Ok(menu
                .item(args.rdx as usize)
                .and_then(|item| item.command_id())
                .map_or(u64::MAX, u64::from))
        },
    );

    let string_state = Arc::clone(state);
    let string_shared = Arc::clone(&shared);
    registry.register_with_status(
        MODULE,
        "GetMenuStringA",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            let capacity = args.r9 as u32;
            let flags = args.get(4, memory).map_err(ExitReason::MemoryFault)? as u32;
            let text = {
                let shared = string_shared.lock().expect("menu state");
                shared.menus.get(&args.rcx).and_then(|menu| {
                    item_index(menu, flags, args.rdx).map(|index| {
                        menu.item(index).expect("menu index").text.clone()
                    })
                })
            };
            let Some(text) = text else {
                return Ok(0);
            };
            let bytes: Vec<u8> = text.chars().map(ansi_from_wide).collect();
            match write_ansi_text(memory, args.r8, capacity, &bytes) {
                Ok(copied) => Ok(u64::from(copied)),
                Err(error) => string_state.fail(teb, error, 0),
            }
        },
    );

    let delete_state = Arc::clone(state);
    let delete_shared = Arc::clone(&shared);
    registry.register_with_status(
        MODULE,
        "DeleteMenu",
        ServiceStatus::Partial,
        move |args, cpu, _| {
            let teb = cpu.gs_base;
            // DeleteMenu(hMenu, uPosition, uFlags).
            let item = args.rdx;
            let flags = args.r8 as u32;
            let mut shared = delete_shared.lock().expect("menu state");
            let menu_handle = args.rcx;
            let Some(menu) = shared.menus.get_mut(&menu_handle) else {
                return delete_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
            };
            let Some(index) = item_index(menu, flags, item) else {
                return delete_state.fail(teb, ERROR_MENU_ITEM_NOT_FOUND, 0);
            };
            if menu.remove(index).is_err() {
                return delete_state.fail(teb, ERROR_MENU_ITEM_NOT_FOUND, 0);
            }
            shift_popup_handles(&mut shared.popup_handles, menu_handle, index, false);
            Ok(1)
        },
    );

    let insert_state = Arc::clone(state);
    let insert_shared = Arc::clone(&shared);
    registry.register_with_status(
        MODULE,
        "InsertMenuA",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            // InsertMenuA(hMenu, uPosition, uFlags, uIDNewItem, lpNewItem).
            let position_argument = args.rdx;
            let flags = args.r8 as u32;
            let item = args.r9;
            let text = args.get(4, memory).map_err(ExitReason::MemoryFault)?;
            let name = match super::windows::read_ansi_text(memory, text, 4096) {
                Ok(name) => String::from_utf8_lossy(&name).into_owned(),
                Err(error) => return insert_state.fail(teb, error, 0),
            };
            let mut shared = insert_shared.lock().expect("menu state");
            let popup_child = if flags & MF_POPUP != 0 {
                match shared.menus.get(&item).cloned() {
                    Some(child) => Some(child),
                    None => return insert_state.fail(teb, ERROR_INVALID_PARAMETER, 0),
                }
            } else {
                None
            };
            let menu_handle = args.rcx;
            let Some(menu) = shared.menus.get_mut(&menu_handle) else {
                return insert_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
            };
            let position = if flags & MF_BYPOSITION != 0 {
                usize::try_from(position_argument)
                    .unwrap_or(usize::MAX)
                    .min(menu.len())
            } else {
                menu.find_command(position_argument as u32)
                    .map_or(menu.len(), |(index, _)| index)
            };
            let is_popup = popup_child.is_some();
            let entry = if flags & MF_SEPARATOR != 0 {
                MenuItem::separator()
            } else if let Some(child) = popup_child {
                MenuItem::popup(name, child)
            } else {
                MenuItem::command(item as u32, name)
            };
            let mut entry = entry;
            entry.enabled = flags & (MF_GRAYED | MF_DISABLED) == 0;
            entry.checked = flags & MF_CHECKED != 0;
            if menu.try_insert(position, entry).is_err() {
                return insert_state.fail(teb, ERROR_NOT_SUPPORTED, 0);
            }
            shift_popup_handles(&mut shared.popup_handles, menu_handle, position, true);
            if is_popup {
                shared.popup_handles.insert((menu_handle, position), item);
            }
            Ok(1)
        },
    );

    for (symbol, check) in [("EnableMenuItem", false), ("CheckMenuItem", true)] {
        let edit_state = Arc::clone(state);
        let edit_shared = Arc::clone(&shared);
        registry.register_with_status(
            MODULE,
            symbol,
            ServiceStatus::Partial,
            move |args, cpu, _| {
                let teb = cpu.gs_base;
                // CheckMenuItem/EnableMenuItem(hMenu, uIDItem, uFlags).
                let item = args.rdx;
                let flags = args.r8 as u32;
                let mut shared = edit_shared.lock().expect("menu state");
                let Some(menu) = shared.menus.get_mut(&args.rcx) else {
                    return edit_state.fail(teb, ERROR_INVALID_PARAMETER, u64::MAX);
                };
                let Some(index) = item_index(menu, flags, item) else {
                    return edit_state.fail(teb, ERROR_MENU_ITEM_NOT_FOUND, u64::MAX);
                };
                let item = menu.item(index).expect("menu index");
                if check {
                    let checked = flags & MF_CHECKED != 0;
                    let previous = u64::from(MF_ENABLED | if item.checked { MF_CHECKED } else { 0 });
                    menu.set_checked(index, checked)
                        .expect("checked menu item");
                    Ok(previous)
                } else {
                    let previous = previous_state(item);
                    let enabled = flags & (MF_GRAYED | MF_DISABLED) == 0;
                    menu.set_enabled(index, enabled)
                        .expect("enabled menu item");
                    Ok(previous)
                }
            },
        );
    }

    let destroy_state = Arc::clone(state);
    let destroy_shared = Arc::clone(&shared);
    let destroy_windows = Arc::clone(windows);
    registry.register_with_status(
        MODULE,
        "DestroyMenu",
        ServiceStatus::Partial,
        move |args, cpu, _| {
            let removed = destroy_shared
                .lock()
                .expect("menu state")
                .menus
                .remove(&args.rcx)
                .is_some();
            if removed {
                let mut windows = destroy_windows.lock().expect("guest windows");
                for window in windows.windows.values_mut() {
                    if window.menu == args.rcx {
                        window.menu = 0;
                    }
                }
                Ok(1)
            } else {
                destroy_state.fail(cpu.gs_base, ERROR_INVALID_PARAMETER, 0)
            }
        },
    );

    let set_menu_windows = Arc::clone(windows);
    let set_menu_state = Arc::clone(state);
    let set_menu_shared = Arc::clone(&shared);
    registry.register_with_status(
        MODULE,
        "SetMenu",
        ServiceStatus::Partial,
        move |args, cpu, _| {
            let teb = cpu.gs_base;
            if args.rdx != 0
                && !set_menu_shared
                    .lock()
                    .expect("menu state")
                    .menus
                    .contains_key(&args.rdx)
            {
                return set_menu_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
            }
            let mut windows = set_menu_windows.lock().expect("guest windows");
            let Some(window) = windows.windows.get_mut(&args.rcx) else {
                return set_menu_state.fail(teb, ERROR_INVALID_WINDOW_HANDLE, 0);
            };
            window.menu = args.rdx;
            Ok(1)
        },
    );

    let get_menu_windows = Arc::clone(windows);
    registry.register_with_status(
        MODULE,
        "GetMenu",
        ServiceStatus::Partial,
        move |args, _, _| {
            let windows = get_menu_windows.lock().expect("guest windows");
            Ok(windows.windows.get(&args.rcx).map(|w| w.menu).unwrap_or(0))
        },
    );

    let load_state = Arc::clone(state);
    let load_shared = Arc::clone(&shared);
    registry.register_with_status(
        MODULE,
        "LoadMenuIndirectA",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            let bytes = match read_guest_template(memory, args.rcx) {
                Ok(bytes) => bytes,
                Err(error) => return load_state.fail(teb, error, 0),
            };
            let menu = match parse_any(&bytes) {
                Ok(menu) => menu,
                Err(_) => return load_state.fail(teb, ERROR_INVALID_PARAMETER, 0),
            };
            match load_shared.lock().expect("menu state").insert_menu(menu) {
                Some(handle) => Ok(handle),
                None => load_state.fail(teb, ERROR_NOT_SUPPORTED, 0),
            }
        },
    );

    registry.register_with_status(
        MODULE,
        "TrackPopupMenu",
        ServiceStatus::Partial,
        // No pointer chooses an item, so the menu closes without one.
        |_, _, _| Ok(0),
    );

    let load_accel_state = Arc::clone(state);
    let load_accel_shared = Arc::clone(&shared);
    registry.register_with_status(
        MODULE,
        "CreateAcceleratorTableA",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            let count = args.rdx as i32;
            if !(MIN_ENTRIES as i32..=MAX_ENTRIES as i32).contains(&count) || args.rcx == 0 {
                return load_accel_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
            }
            let length = count as u64 * 6;
            let mut bytes = vec![0; length as usize];
            if memory.read_bytes(args.rcx, &mut bytes).is_err() {
                return load_accel_state.fail(teb, ERROR_NOACCESS, 0);
            }
            let table = match AcceleratorTable::parse(&bytes) {
                Ok(table) => table,
                Err(_) => return load_accel_state.fail(teb, ERROR_INVALID_PARAMETER, 0),
            };
            let mut shared = load_accel_shared.lock().expect("menu state");
            let handle = shared.next_accelerator;
            let Some(next) = handle.checked_add(1) else {
                return load_accel_state.fail(teb, ERROR_NOT_SUPPORTED, 0);
            };
            shared.next_accelerator = next;
            shared.accelerators.insert(handle, table);
            Ok(handle)
        },
    );

    let destroy_accel_shared = Arc::clone(&shared);
    registry.register_with_status(
        MODULE,
        "DestroyAcceleratorTable",
        ServiceStatus::Partial,
        move |args, _, _| {
            let removed = destroy_accel_shared
                .lock()
                .expect("menu state")
                .accelerators
                .remove(&args.rcx)
                .is_some();
            Ok(u64::from(removed))
        },
    );

    let translate_state = Arc::clone(state);
    let translate_shared = Arc::clone(&shared);
    let translate_desktop = desktop.clone();
    registry.register_callback_task(
        MODULE,
        "TranslateAcceleratorA",
        ServiceStatus::Partial,
        move |args, teb, memory, _| {
            let mut message = [0; 48];
            if args.rdx == 0 || memory.read_bytes(args.rdx, &mut message).is_err() {
                return Ok(CallbackStart::Return(0));
            }
            let id = u32::from_le_bytes(message[8..12].try_into().unwrap());
            if id != WM_KEYDOWN && id != WM_SYSKEYDOWN {
                return Ok(CallbackStart::Return(0));
            }
            let key = u64::from_le_bytes(message[16..24].try_into().unwrap()) as u16;
            let table = {
                let shared = translate_shared.lock().expect("menu state");
                shared.accelerators.get(&args.r8).cloned()
            };
            let Some(table) = table else {
                translate_state.set_last_error(teb, ERROR_INVALID_PARAMETER);
                return Ok(CallbackStart::Return(0));
            };
            // No key is down before the message, so only an entry without a
            // modifier matches; a character-only entry cannot be translated
            // without a keyboard layout.
            let Some(entry) = table.find(AcceleratorMessage::VirtualKey {
                key,
                shift: false,
                control: false,
                alt: false,
            }) else {
                return Ok(CallbackStart::Return(0));
            };
            let hwnd = args.rcx;
            let owner = translate_desktop
                .windows
                .lock()
                .expect("guest windows")
                .owner_of(hwnd);
            let Some(owner) = owner else {
                translate_state.set_last_error(teb, ERROR_INVALID_WINDOW_HANDLE);
                return Ok(CallbackStart::Return(0));
            };
            if owner != translate_state.thread_id_of(teb) {
                translate_state.set_last_error(teb, super::windows::ERROR_WINDOW_OF_OTHER_THREAD);
                return Ok(CallbackStart::Return(0));
            }
            let entry_point = {
                let windows = translate_desktop.windows.lock().expect("guest windows");
                windows
                    .windows
                    .get(&hwnd)
                    .and_then(|window| window.guest_entry(&windows))
            };
            let Some(entry_point) = entry_point else {
                return Ok(CallbackStart::Return(0));
            };
            // Only an unmodified entry can match here, so the command is
            // always WM_COMMAND; no ALT state exists to produce WM_SYSCOMMAND.
            Ok(CallbackStart::Call {
                task: Box::new(ReturnOne),
                entry: entry_point,
                args: [
                    hwnd,
                    WM_COMMAND,
                    u64::from(entry.command) | (1 << 16),
                    0,
                ],
            })
        },
    );
}

#[cfg(test)]
#[path = "menus_tests.rs"]
mod tests;
