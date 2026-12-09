// SPDX-License-Identifier: GPL-3.0-or-later

//! `comctl32.dll`: the common-control initialization and image-list surface.
//!
//! Microsoft documents [`InitCommonControlsEx`](https://learn.microsoft.com/en-us/windows/win32/api/commctrl/nf-commctrl-initcommoncontrolsex),
//! [`ImageList_Create`](https://learn.microsoft.com/en-us/windows/win32/api/commctrl/nf-commctrl-imagelist_create)
//! and the image-list messages in the common-control reference.
//!
//! Xenora implements the bounded container side only: `InitCommonControlsEx`
//! accepts `ICC_STANDARD_CLASSES` and refuses class groups whose classes do not
//! exist here, and an image list keeps its dimensions and image count. It
//! cannot hold pictures, because there is no device context or bitmap object in
//! this runtime, so `ImageList_Add` refuses.

use crate::cpu::ExitReason;
use crate::imports::{ImportRegistry, ServiceStatus};
use crate::services::{
    ERROR_INVALID_PARAMETER, ERROR_NOACCESS, ERROR_NOT_SUPPORTED, ServicesState,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const MODULE: &str = "comctl32.dll";
/// Every documented `ICC_*` class bit.
const ICC_KNOWN: u32 = 0x0000_ffff;
/// `ICC_STANDARD_CLASSES`: the only class group this runtime registers.
const ICC_STANDARD_CLASSES: u32 = 0x0000_4000;
const ILC_KNOWN: u32 = 0x0000_08ff;
const MAX_IMAGE_COUNT: u32 = 65_535;
const MAX_IMAGE_DIMENSION: u32 = 4096;
const INIT_COMMON_CONTROLS_SIZE: u32 = 8;

struct ImageList {
    width: u32,
    height: u32,
    count: u32,
}

struct CommonControls {
    images: BTreeMap<u64, ImageList>,
    next_image_list: u64,
}

impl Default for CommonControls {
    fn default() -> Self {
        Self {
            images: BTreeMap::new(),
            next_image_list: 1,
        }
    }
}

impl CommonControls {
    fn insert(&mut self, list: ImageList) -> Option<u64> {
        // A zero handle is how the API reports failure, so counting starts at one.
        let handle = self.next_image_list;
        self.next_image_list = handle.checked_add(1)?;
        self.images.insert(handle, list);
        Some(handle)
    }
}

pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    let shared = Arc::new(Mutex::new(CommonControls::default()));

    let init_state = Arc::clone(state);
    registry.register_with_status(
        MODULE,
        "InitCommonControlsEx",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            if args.rcx == 0 {
                return init_state.fail(teb, ERROR_NOACCESS, 0);
            }
            let size = memory.read_u32(args.rcx).map_err(ExitReason::MemoryFault)?;
            let classes = memory
                .read_u32(args.rcx + 4)
                .map_err(ExitReason::MemoryFault)?;
            if size != INIT_COMMON_CONTROLS_SIZE || classes & !ICC_KNOWN != 0 {
                return init_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
            }
            // Only the standard system classes exist. A list view, tree view
            // or toolbar bit would promise a class that `CreateWindowExA`
            // cannot find, so it is refused instead of accepted.
            if classes & !ICC_STANDARD_CLASSES != 0 {
                return init_state.fail(teb, ERROR_NOT_SUPPORTED, 0);
            }
            Ok(1)
        },
    );

    let create_state = Arc::clone(state);
    let create_shared = Arc::clone(&shared);
    registry.register_with_status(
        MODULE,
        "ImageList_Create",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            let width = args.rcx as u32;
            let height = args.rdx as u32;
            let flags = args.r8 as u32;
            let initial = args.r9 as u32;
            // The fifth argument is the growth size; this model does not
            // grow, but it must still be readable so a bad stack faults here.
            let _grow = args.get(4, memory).map_err(ExitReason::MemoryFault)?;
            if !(1..=MAX_IMAGE_DIMENSION).contains(&width)
                || !(1..=MAX_IMAGE_DIMENSION).contains(&height)
                || flags & !ILC_KNOWN != 0
                || initial > MAX_IMAGE_COUNT
            {
                return create_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
            }
            let list = ImageList {
                width,
                height,
                count: initial,
            };
            match create_shared.lock().expect("common controls").insert(list) {
                Some(handle) => Ok(handle),
                None => create_state.fail(teb, ERROR_NOT_SUPPORTED, 0),
            }
        },
    );

    let destroy_state = Arc::clone(state);
    let destroy_shared = Arc::clone(&shared);
    registry.register_with_status(
        MODULE,
        "ImageList_Destroy",
        ServiceStatus::Partial,
        move |args, cpu, _| {
            let removed = destroy_shared
                .lock()
                .expect("common controls")
                .images
                .remove(&args.rcx)
                .is_some();
            if removed {
                Ok(1)
            } else {
                destroy_state.fail(cpu.gs_base, ERROR_INVALID_PARAMETER, 0)
            }
        },
    );

    let count_shared = Arc::clone(&shared);
    registry.register_with_status(
        MODULE,
        "ImageList_GetImageCount",
        ServiceStatus::Partial,
        move |args, _, _| {
            let shared = count_shared.lock().expect("common controls");
            Ok(u64::from(
                shared.images.get(&args.rcx).map_or(0, |list| list.count),
            ))
        },
    );

    let set_count_state = Arc::clone(state);
    let set_count_shared = Arc::clone(&shared);
    registry.register_with_status(
        MODULE,
        "ImageList_SetImageCount",
        ServiceStatus::Partial,
        move |args, cpu, _| {
            let count = args.rdx as u32;
            if count > MAX_IMAGE_COUNT {
                return set_count_state.fail(cpu.gs_base, ERROR_INVALID_PARAMETER, 0);
            }
            let mut shared = set_count_shared.lock().expect("common controls");
            match shared.images.get_mut(&args.rcx) {
                Some(list) => {
                    list.count = count;
                    Ok(1)
                }
                None => set_count_state.fail(cpu.gs_base, ERROR_INVALID_PARAMETER, 0),
            }
        },
    );

    let size_state = Arc::clone(state);
    let size_shared = Arc::clone(&shared);
    registry.register_with_status(
        MODULE,
        "ImageList_GetIconSize",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            if args.rdx == 0 || args.r8 == 0 || !memory.can_write(args.rdx, 4) {
                return size_state.fail(teb, ERROR_NOACCESS, 0);
            }
            let dimensions = {
                let shared = size_shared.lock().expect("common controls");
                shared
                    .images
                    .get(&args.rcx)
                    .map(|list| (list.width, list.height))
            };
            let Some((width, height)) = dimensions else {
                return size_state.fail(teb, ERROR_INVALID_PARAMETER, 0);
            };
            memory
                .write_u32(args.rdx, width)
                .map_err(ExitReason::MemoryFault)?;
            memory
                .write_u32(args.r8, height)
                .map_err(ExitReason::MemoryFault)?;
            Ok(1)
        },
    );

    let add_state = Arc::clone(state);
    registry.register_with_status(
        MODULE,
        "ImageList_Add",
        ServiceStatus::Partial,
        move |_, cpu, _| {
            add_state.set_last_error(cpu.gs_base, ERROR_NOT_SUPPORTED);
            Ok(u64::MAX)
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::{CpuState, Register};
    use crate::import_table::ImportName;
    use crate::imports::Win64Args;
    use crate::memory::{GuestMemory, MemoryPermissions};
    use crate::services::MockClock;

    fn setup() -> (ImportRegistry, Arc<ServicesState>, GuestMemory) {
        let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
        let mut registry = ImportRegistry::new();
        register(&mut registry, &state);
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x1000, 0x2000, MemoryPermissions::READ_WRITE)
            .unwrap();
        // The fifth argument lives at rsp + 40.
        memory.write_u64(0x1800 + 40, 0).unwrap();
        (registry, state, memory)
    }

    fn call(
        registry: &ImportRegistry,
        memory: &mut GuestMemory,
        symbol: &str,
        args: [u64; 4],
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
        (descriptor.handler)(&Win64Args::new(&cpu), &mut cpu, memory).unwrap()
    }

    #[test]
    fn init_common_controls_checks_its_structure_and_mask() {
        let (registry, state, mut memory) = setup();
        memory.write_u32(0x1000, 8).unwrap();
        memory.write_u32(0x1004, 0x0000_4000).unwrap();
        assert_eq!(
            call(
                &registry,
                &mut memory,
                "InitCommonControlsEx",
                [0x1000, 0, 0, 0]
            ),
            1,
            "the standard classes exist"
        );
        // A list view class does not exist here, so its bit is refused.
        memory.write_u32(0x1004, 0x0000_00ff).unwrap();
        assert_eq!(
            call(
                &registry,
                &mut memory,
                "InitCommonControlsEx",
                [0x1000, 0, 0, 0]
            ),
            0
        );
        assert_eq!(state.last_error(0), ERROR_NOT_SUPPORTED);
        memory.write_u32(0x1000, 12).unwrap();
        memory.write_u32(0x1004, 0x0000_4000).unwrap();
        assert_eq!(
            call(
                &registry,
                &mut memory,
                "InitCommonControlsEx",
                [0x1000, 0, 0, 0]
            ),
            0
        );
        assert_eq!(state.last_error(0), ERROR_INVALID_PARAMETER);
        memory.write_u32(0x1000, 8).unwrap();
        memory.write_u32(0x1004, 0x8000_0000).unwrap();
        assert_eq!(
            call(
                &registry,
                &mut memory,
                "InitCommonControlsEx",
                [0x1000, 0, 0, 0]
            ),
            0
        );
    }

    #[test]
    fn an_image_list_counts_images_and_reports_its_size() {
        let (registry, state, mut memory) = setup();
        let list = call(
            &registry,
            &mut memory,
            "ImageList_Create",
            [16, 16, 0x20, 3],
        );
        assert_ne!(list, 0);
        assert_eq!(
            call(
                &registry,
                &mut memory,
                "ImageList_GetImageCount",
                [list, 0, 0, 0]
            ),
            3
        );
        assert_eq!(
            call(
                &registry,
                &mut memory,
                "ImageList_SetImageCount",
                [list, 5, 0, 0]
            ),
            1
        );
        assert_eq!(
            call(
                &registry,
                &mut memory,
                "ImageList_GetImageCount",
                [list, 0, 0, 0]
            ),
            5
        );
        assert_eq!(
            call(
                &registry,
                &mut memory,
                "ImageList_GetIconSize",
                [list, 0x1100, 0x1104, 0]
            ),
            1
        );
        assert_eq!(memory.read_u32(0x1100).unwrap(), 16);
        assert_eq!(memory.read_u32(0x1104).unwrap(), 16);
        assert_eq!(
            call(&registry, &mut memory, "ImageList_Add", [list, 0, 0, 0]),
            u64::MAX
        );
        assert_eq!(state.last_error(0), ERROR_NOT_SUPPORTED);
        assert_eq!(
            call(&registry, &mut memory, "ImageList_Destroy", [list, 0, 0, 0]),
            1
        );
        assert_eq!(
            call(
                &registry,
                &mut memory,
                "ImageList_GetImageCount",
                [list, 0, 0, 0]
            ),
            0
        );
    }

    #[test]
    fn a_zero_size_or_unknown_flag_is_refused() {
        let (registry, state, mut memory) = setup();
        assert_eq!(
            call(&registry, &mut memory, "ImageList_Create", [0, 16, 0, 0]),
            0
        );
        assert_eq!(state.last_error(0), ERROR_INVALID_PARAMETER);
        assert_eq!(
            call(
                &registry,
                &mut memory,
                "ImageList_Create",
                [16, 16, 0x1_0000, 0]
            ),
            0
        );
    }
}
