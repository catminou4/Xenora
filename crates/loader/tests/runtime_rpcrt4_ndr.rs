// SPDX-License-Identifier: GPL-3.0-or-later

mod support;
use support::{Guest, SCRATCH};

const IMPORTS: &[(&str, &str)] = &[
    ("rpcrt4.dll", "UuidCreateSequential"),
    ("rpcrt4.dll", "UuidFromStringW"),
    ("rpcrt4.dll", "UuidToStringA"),
    ("rpcrt4.dll", "UuidEqual"),
    ("rpcrt4.dll", "UuidHash"),
    ("rpcrt4.dll", "RpcStringFreeA"),
    ("rpcrt4.dll", "RpcStringBindingComposeA"),
    ("rpcrt4.dll", "RpcStringBindingParseA"),
    ("rpcrt4.dll", "RpcStringBindingParseW"),
    ("rpcrt4.dll", "RpcBindingFromStringBindingA"),
    ("rpcrt4.dll", "RpcBindingToStringBindingA"),
    ("rpcrt4.dll", "RpcBindingSetObject"),
    ("rpcrt4.dll", "RpcBindingInqObject"),
    ("rpcrt4.dll", "RpcEpRegisterA"),
    ("rpcrt4.dll", "RpcServerRegisterIf"),
    ("rpcrt4.dll", "RpcServerRegisterIfEx"),
    ("rpcrt4.dll", "RpcServerRegisterIf3"),
    ("rpcrt4.dll", "RpcServerUnregisterIfEx"),
    ("rpcrt4.dll", "RpcServerUseProtseqEpA"),
    ("rpcrt4.dll", "NDRCContextBinding"),
    ("rpcrt4.dll", "NDRCContextMarshall"),
    ("rpcrt4.dll", "NDRCContextUnmarshall"),
    ("rpcrt4.dll", "RpcSsDestroyClientContext"),
    ("rpcrt4.dll", "I_RpcMapWin32Status"),
    ("rpcrt4.dll", "RpcExceptionFilter"),
    ("rpcrt4.dll", "UuidCreate"),
    ("rpcrt4.dll", "UuidFromStringA"),
    ("rpcrt4.dll", "UuidToStringW"),
    ("rpcrt4.dll", "UuidCompare"),
    ("rpcrt4.dll", "UuidIsNil"),
    ("rpcrt4.dll", "UuidCreateNil"),
    ("rpcrt4.dll", "RpcStringFreeW"),
    ("rpcrt4.dll", "RpcStringBindingComposeW"),
    ("rpcrt4.dll", "RpcBindingFromStringBindingW"),
    ("rpcrt4.dll", "RpcBindingToStringBindingW"),
    ("rpcrt4.dll", "RpcBindingCopy"),
    ("rpcrt4.dll", "RpcBindingFree"),
    ("rpcrt4.dll", "RpcBindingReset"),
    ("rpcrt4.dll", "RpcServerRegisterIf2"),
    ("rpcrt4.dll", "RpcServerUnregisterIf"),
    ("rpcrt4.dll", "RpcServerUseProtseqEpW"),
    ("rpcrt4.dll", "RpcServerInqBindings"),
    ("rpcrt4.dll", "RpcBindingVectorFree"),
    ("rpcrt4.dll", "RpcEpRegisterW"),
    ("rpcrt4.dll", "RpcEpResolveBinding"),
    ("rpcrt4.dll", "RpcEpUnregister"),
    ("rpcrt4.dll", "RpcServerListen"),
    ("rpcrt4.dll", "RpcMgmtStopServerListening"),
    ("rpcrt4.dll", "RpcMgmtWaitServerListen"),
];

fn wide(g: &mut Guest, address: u64, text: &str) {
    for (i, u) in text.encode_utf16().chain([0]).enumerate() {
        g.memory.write_u16(address + 2 * i as u64, u).unwrap();
    }
}
fn read_wide(g: &Guest, address: u64) -> String {
    let units = (0..1024)
        .map(|i| g.memory.read_u16(address + i * 2).unwrap())
        .take_while(|unit| *unit != 0)
        .collect::<Vec<_>>();
    String::from_utf16(&units).unwrap()
}

#[test]
fn uuid_fields_and_string_ownership() {
    let mut g = Guest::new(IMPORTS, &[]);
    let out = SCRATCH + 0x80;
    let status = SCRATCH + 0x90;
    let text_ptr = SCRATCH + 0x98;
    g.memory
        .write_bytes(SCRATCH, b"8A885D04-1CEB-11C9-9FE8-08002B104860\0")
        .unwrap();
    assert_eq!(g.call("UuidFromStringA", &[SCRATCH, out]), 0);
    let mut bytes = [0; 16];
    g.memory.read_bytes(out, &mut bytes).unwrap();
    assert_eq!(
        bytes,
        [
            4, 93, 136, 138, 235, 28, 201, 17, 159, 232, 8, 0, 43, 16, 72, 96
        ]
    );
    assert_eq!(g.call("UuidIsNil", &[out, status]), 0);
    assert_eq!(g.call("UuidCompare", &[out, out, status]), 0);
    assert_eq!(g.call("UuidToStringW", &[out, text_ptr]), 0);
    assert_eq!(
        read_wide(&g, g.u64_at(text_ptr)),
        "8a885d04-1ceb-11c9-9fe8-08002b104860"
    );
    assert_eq!(g.call("RpcStringFreeW", &[text_ptr]), 0);
    assert_eq!(g.u64_at(text_ptr), 0);
    assert_eq!(g.call("UuidCreateNil", &[out]), 0);
    assert_eq!(g.call("UuidIsNil", &[out, status]), 1);
    g.memory.write_bytes(SCRATCH, b"bad\0").unwrap();
    assert_eq!(g.call("UuidFromStringA", &[SCRATCH, out]), 1705);
    assert_eq!(g.call("UuidCreate", &[out]), 0);
    assert_eq!(g.memory.read_u8(out + 7).unwrap() & 0xf0, 0x40);
    assert_eq!(g.memory.read_u8(out + 8).unwrap() & 0xc0, 0x80);
}

#[test]
fn endpoint_registry_and_binding_lifecycle() {
    let mut g = Guest::new(IMPORTS, &[]);
    assert_eq!(g.call("RpcMgmtWaitServerListen", &[]), 1715);
    assert_eq!(g.call("RpcServerListen", &[1, 10, 1]), 1714);
    assert_eq!(g.call("RpcServerListen", &[1, 0, 1]), 1742);
    let protocol = SCRATCH;
    let endpoint = SCRATCH + 0x40;
    let interface = SCRATCH + 0x100;
    let handle = SCRATCH + 0x180;
    let text = SCRATCH + 0x188;
    let vector = SCRATCH + 0x190;
    let copy = SCRATCH + 0x198;
    // RPC_SERVER_INTERFACE starts with its size and syntax identifier.
    g.memory.write_u32(interface, 96).unwrap();
    g.memory.write_bytes(interface + 4, &[1; 16]).unwrap();
    g.memory.write_u16(interface + 20, 1).unwrap();
    g.memory.write_u16(interface + 22, 0).unwrap();
    wide(&mut g, protocol, "ncalrpc");
    wide(&mut g, endpoint, "synthetic-witness");
    assert_eq!(
        g.call("RpcStringBindingComposeW", &[0, protocol, 0, 0, 0, text]),
        0
    );
    let string_binding = g.u64_at(text);
    assert_eq!(read_wide(&g, string_binding), "ncalrpc:");
    assert_eq!(
        g.call("RpcBindingFromStringBindingW", &[string_binding, handle]),
        0
    );
    assert_eq!(g.call("RpcStringFreeW", &[text]), 0);
    let binding = g.u64_at(handle);
    assert_eq!(g.call("RpcEpResolveBinding", &[binding, interface]), 1753);
    assert_eq!(
        g.call("RpcServerUseProtseqEpW", &[protocol, 10, endpoint, 0]),
        0
    );
    assert_eq!(
        g.call("RpcServerRegisterIf2", &[interface, 0, 0, 0, 10, 4096, 0]),
        0
    );
    assert_eq!(g.call("RpcServerInqBindings", &[vector]), 0);
    let binding_vector = g.u64_at(vector);
    assert_eq!(
        g.call("RpcEpRegisterW", &[interface, binding_vector, 0, 0]),
        0
    );
    assert_eq!(g.call("RpcServerListen", &[1, 10, 1]), 0);
    assert_eq!(g.call("RpcEpResolveBinding", &[binding, interface]), 0);
    assert_eq!(g.call("RpcBindingToStringBindingW", &[binding, text]), 0);
    assert_eq!(read_wide(&g, g.u64_at(text)), "ncalrpc:[synthetic-witness]");
    assert_eq!(g.call("RpcStringFreeW", &[text]), 0);
    assert_eq!(g.call("RpcBindingCopy", &[binding, copy]), 0);
    let copied = g.u64_at(copy);
    assert_ne!(copied, binding);
    assert_eq!(g.call("RpcBindingReset", &[binding]), 0);
    assert_eq!(
        g.call("RpcEpUnregister", &[interface, binding_vector, 0]),
        0
    );
    assert_eq!(g.call("RpcEpResolveBinding", &[binding, interface]), 1753);
    assert_eq!(g.call("RpcEpResolveBinding", &[copied, interface]), 0);
    assert_eq!(g.call("RpcBindingVectorFree", &[vector]), 0);
    assert_eq!(g.u64_at(vector), 0);
    assert_eq!(g.call("RpcBindingFree", &[handle]), 0);
    assert_eq!(g.call("RpcEpResolveBinding", &[binding, interface]), 1702);
    assert_eq!(g.call("RpcMgmtStopServerListening", &[copied]), 0);
    assert_eq!(g.call("RpcBindingFree", &[copy]), 0);
    assert_eq!(g.call("RpcMgmtWaitServerListen", &[]), 0);
    assert_eq!(g.call("RpcMgmtWaitServerListen", &[]), 1715);
    assert_eq!(g.call("RpcServerUnregisterIf", &[interface, 0, 0]), 0);
}

fn read_ascii(g: &Guest, address: u64) -> String {
    let bytes = (0..512)
        .map(|i| g.memory.read_u8(address + i).unwrap())
        .take_while(|byte| *byte != 0)
        .collect::<Vec<_>>();
    String::from_utf8(bytes).unwrap()
}

#[test]
fn uuid_and_string_variants() {
    let mut g = Guest::new(IMPORTS, &[]);
    let first = SCRATCH + 0x100;
    let second = first + 16;
    let text = SCRATCH + 0x140;
    let status = SCRATCH + 0x148;
    wide(&mut g, SCRATCH, "01234567-89ab-cdef-0123-456789abcdef");
    assert_eq!(g.call("UuidFromStringW", &[SCRATCH, first]), 0);
    assert_eq!(g.call("UuidToStringA", &[first, text]), 0);
    assert_eq!(
        read_ascii(&g, g.u64_at(text)),
        "01234567-89ab-cdef-0123-456789abcdef"
    );
    assert_eq!(g.call("RpcStringFreeA", &[text]), 0);
    assert_eq!(g.call("UuidEqual", &[first, first, status]), 1);
    let hash = g.call("UuidHash", &[first, status]);
    assert_eq!(g.call("UuidHash", &[first, status]), hash);
    assert_eq!(g.u32_at(status), 0);
    wide(&mut g, SCRATCH, "not-a-uuid");
    assert_eq!(g.call("UuidFromStringW", &[SCRATCH, second]), 1705);
    assert_eq!(g.call("UuidCreateSequential", &[first]), 1824);
    assert_eq!(g.call("UuidCreateSequential", &[second]), 1824);
    assert_eq!(g.call("UuidEqual", &[first, second, status]), 0);
}

#[test]
fn binding_and_server_variants() {
    let mut g = Guest::new(IMPORTS, &[]);
    let protocol = SCRATCH + 0x20;
    let ep = SCRATCH + 0x40;
    let str_out = SCRATCH + 0x100;
    let proto_out = str_out + 8;
    let ep_out = str_out + 16;
    let handle_out = str_out + 24;
    let object = str_out + 32;
    let observed = object + 16;
    let interface = SCRATCH + 0x200;
    let vectors = SCRATCH + 0x280;
    g.memory.write_bytes(protocol, b"ncalrpc\0").unwrap();
    g.memory.write_bytes(ep, b"rpc-variant\0").unwrap();
    assert_eq!(
        g.call(
            "RpcStringBindingComposeA",
            &[0, protocol, 0, ep, 0, str_out]
        ),
        0
    );
    let raw = g.u64_at(str_out);
    assert_eq!(read_ascii(&g, raw), "ncalrpc:[rpc-variant]");
    assert_eq!(
        g.call("RpcStringBindingParseA", &[raw, 0, proto_out, 0, ep_out, 0]),
        0
    );
    assert_eq!(read_ascii(&g, g.u64_at(proto_out)), "ncalrpc");
    assert_eq!(read_ascii(&g, g.u64_at(ep_out)), "rpc-variant");
    for slot in [proto_out, ep_out] {
        assert_eq!(g.call("RpcStringFreeA", &[slot]), 0);
    }
    assert_eq!(
        g.call("RpcBindingFromStringBindingA", &[raw, handle_out]),
        0
    );
    assert_eq!(g.call("RpcStringFreeA", &[str_out]), 0);
    let binding = g.u64_at(handle_out);
    g.memory.write_bytes(object, &[9; 16]).unwrap();
    assert_eq!(g.call("RpcBindingSetObject", &[binding, object]), 0);
    assert_eq!(g.call("RpcBindingInqObject", &[binding, observed]), 0);
    let mut bytes = [0; 16];
    g.memory.read_bytes(observed, &mut bytes).unwrap();
    assert_eq!(bytes, [9; 16]);
    assert_eq!(g.call("RpcBindingSetObject", &[binding, 0]), 0);
    assert_eq!(g.call("RpcBindingToStringBindingA", &[binding, str_out]), 0);
    assert_eq!(read_ascii(&g, g.u64_at(str_out)), "ncalrpc:[rpc-variant]");
    assert_eq!(g.call("RpcStringFreeA", &[str_out]), 0);
    wide(&mut g, SCRATCH + 0x300, "ncalrpc:[rpc-variant]");
    assert_eq!(
        g.call(
            "RpcStringBindingParseW",
            &[SCRATCH + 0x300, 0, proto_out, 0, ep_out, 0]
        ),
        0
    );
    assert_eq!(read_wide(&g, g.u64_at(ep_out)), "rpc-variant");
    for slot in [proto_out, ep_out] {
        assert_eq!(g.call("RpcStringFreeW", &[slot]), 0);
    }
    g.memory.write_u32(interface, 96).unwrap();
    g.memory.write_bytes(interface + 4, &[7; 16]).unwrap();
    g.memory.write_u16(interface + 20, 1).unwrap();
    assert_eq!(g.call("RpcServerUseProtseqEpA", &[protocol, 10, ep, 0]), 0);
    assert_eq!(g.call("RpcServerRegisterIf", &[interface, 0, 0]), 0);
    assert_eq!(g.call("RpcServerUnregisterIfEx", &[interface, 0, 0]), 0);
    assert_eq!(
        g.call("RpcServerRegisterIfEx", &[interface, 0, 0, 0, 10, 0]),
        0
    );
    assert_eq!(g.call("RpcServerUnregisterIf", &[interface, 0, 0]), 0);
    assert_eq!(
        g.call(
            "RpcServerRegisterIf3",
            &[interface, 0, 0, 0, 10, 4096, 0, 0]
        ),
        0
    );
    assert_eq!(g.call("RpcServerInqBindings", &[vectors]), 0);
    let vector = g.u64_at(vectors);
    assert_eq!(g.call("RpcEpRegisterA", &[interface, vector, 0, 0]), 0);
    assert_eq!(g.call("RpcEpResolveBinding", &[binding, interface]), 0);
    assert_eq!(g.call("RpcEpUnregister", &[interface, vector, 0]), 0);
    assert_eq!(g.call("RpcBindingVectorFree", &[vectors]), 0);
    assert_eq!(g.call("RpcServerUnregisterIfEx", &[interface, 0, 0]), 0);
    assert_eq!(g.call("RpcBindingFree", &[handle_out]), 0);
}

#[test]
fn context_wire_identity_and_exception_status() {
    let mut g = Guest::new(IMPORTS, &[]);
    let slot = SCRATCH + 0x100;
    let context = slot + 8;
    let wire = slot + 16;
    let decoded = slot + 40;
    g.memory
        .write_bytes(SCRATCH, b"ncalrpc:[rpc-variant]\0")
        .unwrap();
    assert_eq!(g.call("RpcBindingFromStringBindingA", &[SCRATCH, slot]), 0);
    let binding = g.u64_at(slot);
    let expected: [u8; 20] = [
        0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 0x88, 10, 11, 12, 13, 14, 15, 16,
    ];
    g.memory.write_bytes(wire, &expected).unwrap();
    g.call("NDRCContextUnmarshall", &[context, binding, wire, 0x10]);
    let identity = g.u64_at(context);
    assert_ne!(identity, 0);
    assert_eq!(g.call("NDRCContextBinding", &[identity]), binding);
    g.call("NDRCContextMarshall", &[identity, decoded]);
    let mut actual = [0; 20];
    g.memory.read_bytes(decoded, &mut actual).unwrap();
    assert_eq!(actual, expected);
    g.call("RpcSsDestroyClientContext", &[context]);
    assert_eq!(g.u64_at(context), 0);
    assert_eq!(g.call("RpcBindingFree", &[slot]), 0);
    assert_eq!(g.call("I_RpcMapWin32Status", &[1722]) as u32, 0xc0020017);
    assert_eq!(g.call("RpcExceptionFilter", &[1722]), 1);
    assert_eq!(g.call("RpcExceptionFilter", &[0xc0000005]), 0);
}

// Both public listening paths use the real guest scheduler. The worker retries
// a stop request until the main thread has started listening. For a large
// quantum it then runs while the main thread is blocked in the listen import.
#[test]
fn rpc_listen_scheduler_stop_and_retry() {
    use std::sync::Arc;
    use support::{BASE, STACK_TOP, THREAD_A, build_image, import_slot, routine};
    use xenora_loader::cpu::{CpuState, Register};
    use xenora_loader::dbt::DbtEngine;
    use xenora_loader::imports::ImportRegistry;
    use xenora_loader::pe::ParsedPe;
    use xenora_loader::scheduler::{Outcome, Scheduler};
    use xenora_loader::services::register_standard_services;

    const THREAD_IMPORTS: &[(&str, &str)] = &[
        ("kernel32.dll", "CreateThread"),
        ("rpcrt4.dll", "RpcServerListen"),
        ("rpcrt4.dll", "RpcMgmtStopServerListening"),
        ("rpcrt4.dll", "RpcMgmtWaitServerListen"),
        ("rpcrt4.dll", "RpcServerUseProtseqEpW"),
    ];
    fn call(code: &mut Vec<u8>, index: usize) {
        // mov rax, IAT slot; call [rax]
        code.extend([0x48, 0xb8]);
        code.extend(import_slot(THREAD_IMPORTS, index).to_le_bytes());
        code.extend([0xff, 0x10]);
    }
    fn routines(blocking: bool) -> Vec<Vec<u8>> {
        let mut spawn = vec![
            0x48, 0x83, 0xec, 0x30, // sub rsp, 48
            0x31, 0xc9, // xor ecx, ecx
            0x31, 0xd2, // xor edx, edx
            0x49, 0xb8, // mov r8, start address
        ];
        spawn.extend(routine(1).to_le_bytes());
        spawn.extend([
            0x45, 0x31, 0xc9, // xor r9d, r9d
            0x48, 0x89, 0x54, 0x24, 0x20, // mov [rsp+32], rdx
            0x48, 0x89, 0x54, 0x24, 0x28, // mov [rsp+40], rdx
        ]);
        call(&mut spawn, 0);
        spawn.push(0xe9); // jmp to listen routine
        let displacement = (routine(2) - routine(0) - spawn.len() as u64 - 4) as i32;
        spawn.extend(displacement.to_le_bytes());

        let mut worker = vec![
            0x48, 0x83, 0xec, 0x28, // sub rsp, 40
            0x31, 0xc9, // xor ecx, ecx
        ];
        call(&mut worker, 2);
        worker.extend([0x85, 0xc0, 0x75]); // test eax, eax; jnz loop
        let displacement = 4isize - (worker.len() as isize + 1);
        worker.push(displacement as i8 as u8);
        worker.extend([0x48, 0x83, 0xc4, 0x28, 0xc3]); // add rsp, 40; ret

        let mut listen = vec![
            0xb9,
            1,
            0,
            0,
            0, // mov ecx, 1
            0xba,
            10,
            0,
            0,
            0, // mov edx, 10
            0x41,
            0xb8,
            u8::from(!blocking),
            0,
            0,
            0, // mov r8d, DontWait
        ];
        call(&mut listen, 1);
        if !blocking {
            listen.extend([0x85, 0xc0, 0x75, 12]); // preserve listen error
            call(&mut listen, 3);
        }
        listen.push(0xf4); // hlt, result in rax
        vec![spawn, worker, listen]
    }

    for blocking in [true, false] {
        for quantum in [1, 64] {
            for interpreter in [true, false] {
                let routines = routines(blocking);
                let mut guest = Guest::new(THREAD_IMPORTS, &routines);
                wide(&mut guest, SCRATCH, "ncalrpc");
                wide(&mut guest, SCRATCH + 64, "listener-test");
                assert_eq!(
                    guest.call("RpcServerUseProtseqEpW", &[SCRATCH, 10, SCRATCH + 64, 0]),
                    0
                );
                let (bytes, _) = build_image(THREAD_IMPORTS, &routines);
                let pe = ParsedPe::parse(&bytes).unwrap();
                let mut registry = ImportRegistry::new();
                register_standard_services(&mut registry, Arc::clone(&guest.state));
                registry
                    .bind_imports(&pe, &bytes, BASE, &mut guest.memory)
                    .unwrap();
                let mut cpu = CpuState::new(routine(0), STACK_TOP);
                cpu.gs_base = THREAD_A;
                let scheduler = Scheduler::new(Arc::clone(&guest.state), quantum);
                let report = if interpreter {
                    scheduler.run_interpreter(&registry, &mut guest.memory, &cpu, 100_000)
                } else {
                    let mut engine = DbtEngine::new(256 * 1024).unwrap();
                    engine.set_import_registry(registry);
                    scheduler.run(&mut engine, &mut guest.memory, &cpu, 100_000)
                }
                .unwrap();
                assert_eq!(
                    report.outcome,
                    Outcome::Halted,
                    "{blocking}/{quantum}/{interpreter}"
                );
                assert_eq!(report.peak_threads, 2);
                assert_eq!(report.main.get(Register::Rax), 0);
                assert_eq!(guest.call("RpcMgmtWaitServerListen", &[]), 1715);
            }
        }
    }
}
