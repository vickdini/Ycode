//! The Swift `Network` overlay's path monitoring: `NWPathMonitor`, `NWPath`,
//! `NWPath.Status`, and `NWInterface.InterfaceType`, as `connectivity_plus` and
//! other reachability code use them.
//!
//! The path follows Ycode's network mode (`YCODE_NETWORK`, see
//! `simulator_net`): with host networking the device is on Wi-Fi, so the path
//! is satisfied and uses the `wifi` interface, as Apple's Simulator reports on
//! a Mac; offline it is unsatisfied and uses no interface. The mode doesn't
//! change while the app runs, so a monitor reports its path once, after
//! `start(queue:)`, on that queue.
//!
//! `Network` is a resilient library, so clients hold these values by address and
//! copy them through their value witness tables; only this module reads them:
//!
//! - `NWPath`: 8 bytes, plain data: the status case at 0, a bit per interface
//!   type the path uses at 1, then `isExpensive`, `isConstrained`, and
//!   `isUltraConstrained` at 2, 3, and 4.
//! - `NWPath.Status`: one case byte (`satisfied` 0, `unsatisfied` 1,
//!   `requiresConnection` 2).
//! - `NWInterface.InterfaceType`: one case byte (`other` 0, `wifi` 1,
//!   `cellular` 2, `wiredEthernet` 3, `loopback` 4).
//! - `NWPathMonitor`: a host object: the object header, the update handler
//!   closure (function and context), the queue, and a flags word (started,
//!   cancelled).

use super::dispatch::{
    CONTEXT_ENUM, CONTEXT_MODULE, CONTEXT_STRUCT, KIND_ENUM, KIND_STRUCT, TaggedPod, descriptor,
    forward, metadata, returned, tagged_witness, tagged_witnesses,
};
use super::{Outcome, SwiftCall, SwiftData, SwiftState, abi};
use crate::simulator_net::NetworkMode;

const PATH_ACCESSOR: &str = "_$s7Network6NWPathVMa";
const STATUS_ACCESSOR: &str = "_$s7Network6NWPathV6StatusOMa";
const INTERFACE_TYPE_ACCESSOR: &str = "_$s7Network11NWInterfaceV13InterfaceTypeOMa";
const MONITOR_ACCESSOR: &str = "_$s7Network13NWPathMonitorCMa";

const STATUS_EQUALS: &str = "_$s7Network6NWPathV6StatusO2eeoiySbAE_AEtFZ";
const PATH_STATUS: &str = "_$s7Network6NWPathV6statusAC6StatusOvg";
const PATH_USES_INTERFACE_TYPE: &str =
    "_$s7Network6NWPathV17usesInterfaceTypeySbAA11NWInterfaceV0dE0OF";
const PATH_IS_EXPENSIVE: &str = "_$s7Network6NWPathV11isExpensiveSbvg";
const PATH_IS_CONSTRAINED: &str = "_$s7Network6NWPathV13isConstrainedSbvg";
const PATH_IS_ULTRA_CONSTRAINED: &str = "_$s7Network6NWPathV18isUltraConstrainedSbvg";

const MONITOR_INIT: &str = "_$s7Network13NWPathMonitorCACycfC";
const MONITOR_START: &str = "_$s7Network13NWPathMonitorC5start5queueySo012OS_dispatch_E0C_tF";
const MONITOR_CANCEL: &str = "_$s7Network13NWPathMonitorC6cancelyyF";
const MONITOR_CURRENT_PATH: &str = "_$s7Network13NWPathMonitorC11currentPathAA0B0Vvg";
const MONITOR_SET_HANDLER: &str =
    "_$s7Network13NWPathMonitorC17pathUpdateHandleryAA0B0VcSgvs";
/// The heap destroyer, and the function the queue runs to deliver the path.
const MONITOR_DESTROY: &str = "$ycode_network_monitor_destroy";
const MONITOR_DELIVER: &str = "$ycode_network_monitor_deliver";

/// Imports the overlay calls.
const SWIFT_RETAIN: &str = "_swift_retain";
const SWIFT_RELEASE: &str = "_swift_release";
const DISPATCH_ASYNC_F: &str = "_dispatch_async_f";

/// `NWPath.Status` cases in declaration order.
const STATUS_CASES: [&str; 3] = [
    "_$s7Network6NWPathV6StatusO9satisfiedyA2EmFWC",
    "_$s7Network6NWPathV6StatusO11unsatisfiedyA2EmFWC",
    "_$s7Network6NWPathV6StatusO18requiresConnectionyA2EmFWC",
];
const SATISFIED: u8 = 0;
const UNSATISFIED: u8 = 1;
/// `NWInterface.InterfaceType` cases in declaration order.
const INTERFACE_TYPE_CASES: [&str; 5] = [
    "_$s7Network11NWInterfaceV13InterfaceTypeO5otheryA2EmFWC",
    "_$s7Network11NWInterfaceV13InterfaceTypeO4wifiyA2EmFWC",
    "_$s7Network11NWInterfaceV13InterfaceTypeO8cellularyA2EmFWC",
    "_$s7Network11NWInterfaceV13InterfaceTypeO13wiredEthernetyA2EmFWC",
    "_$s7Network11NWInterfaceV13InterfaceTypeO8loopbackyA2EmFWC",
];
const WIFI: u8 = 1;

const STATUS: TaggedPod = TaggedPod {
    size: 1,
    tag_offset: 0,
    valid: 3,
    payload_cases: 0,
};
const INTERFACE_TYPE: TaggedPod = TaggedPod {
    size: 1,
    tag_offset: 0,
    valid: 5,
    payload_cases: 0,
};

macro_rules! witnesses {
    ($prefix:literal) => {
        [
            concat!($prefix, "initializeBufferWithCopyOfBuffer"),
            concat!($prefix, "destroy"),
            concat!($prefix, "initializeWithCopy"),
            concat!($prefix, "assignWithCopy"),
            concat!($prefix, "initializeWithTake"),
            concat!($prefix, "assignWithTake"),
            concat!($prefix, "getEnumTagSinglePayload"),
            concat!($prefix, "storeEnumTagSinglePayload"),
            concat!($prefix, "getEnumTag"),
            concat!($prefix, "destructiveProjectEnumData"),
            concat!($prefix, "destructiveInjectEnumTag"),
        ]
    };
}
const STATUS_WITNESSES: [&str; 11] = witnesses!("$ycode_network_Status_");
const INTERFACE_TYPE_WITNESSES: [&str; 11] = witnesses!("$ycode_network_InterfaceType_");

/// Monitor fields after the object header.
const MONITOR_HANDLER: u64 = 16;
const MONITOR_CONTEXT: u64 = 24;
const MONITOR_QUEUE: u64 = 32;
const MONITOR_FLAGS: u64 = 40;
const MONITOR_SIZE: u64 = 48;
const CANCELLED: u64 = 2;
const STARTED: u64 = 1;

/// Addresses of the data this group installs.
#[derive(Default)]
pub struct State {
    path_metadata: u64,
    status_metadata: u64,
    interface_type_metadata: u64,
    monitor_metadata: u64,
    /// Stub addresses of the imports and handlers the overlay calls.
    stubs: std::collections::BTreeMap<&'static str, u64>,
}

impl State {
    fn stub(&self, name: &str) -> u64 {
        self.stubs[name]
    }
}

/// The path a device in `mode` has.
fn path_bytes(mode: NetworkMode) -> [u8; 8] {
    let mut path = [0; 8];
    match mode {
        NetworkMode::Online => {
            path[0] = SATISFIED;
            path[1] = 1 << WIFI;
        }
        NetworkMode::Offline => path[0] = UNSATISFIED,
    }
    path
}

pub fn install(state: &mut SwiftState, data: &mut SwiftData) {
    let module = data.anonymous(12);
    data.set_u32(module, CONTEXT_MODULE);
    let name = data.c_string(b"Network");
    data.set_relative(module + 8, name);

    // NWPath is eight bytes of plain data, so Int's value witnesses fit it.
    let int_vwt = data.symbol("_$sSiWV", 88);
    let path = descriptor(data, "_$s7Network6NWPathVMn", CONTEXT_STRUCT, module, b"NWPath", PATH_ACCESSOR);
    state.network.path_metadata = metadata(data, int_vwt, KIND_STRUCT, path);
    let status = descriptor(
        data,
        "_$s7Network6NWPathV6StatusOMn",
        CONTEXT_ENUM,
        path,
        b"Status",
        STATUS_ACCESSOR,
    );
    data.set_u32(status + 24, STATUS_CASES.len() as u32);
    let status_vwt = tagged_witnesses(data, &STATUS_WITNESSES, STATUS, 0, true);
    state.network.status_metadata = metadata(data, status_vwt, KIND_ENUM, status);

    let interface = data.symbol("_$s7Network11NWInterfaceVMn", 28);
    let interface_name = data.c_string(b"NWInterface");
    data.set_u32(interface, CONTEXT_STRUCT);
    data.set_relative(interface + 4, module);
    data.set_relative(interface + 8, interface_name);
    let interface_type = descriptor(
        data,
        "_$s7Network11NWInterfaceV13InterfaceTypeOMn",
        CONTEXT_ENUM,
        interface,
        b"InterfaceType",
        INTERFACE_TYPE_ACCESSOR,
    );
    data.set_u32(interface_type + 24, INTERFACE_TYPE_CASES.len() as u32);
    let interface_type_vwt = tagged_witnesses(data, &INTERFACE_TYPE_WITNESSES, INTERFACE_TYPE, 0, true);
    state.network.interface_type_metadata =
        metadata(data, interface_type_vwt, KIND_ENUM, interface_type);

    // Resilient enum case tags, which clients load before injecting a case.
    for cases in [&STATUS_CASES[..], &INTERFACE_TYPE_CASES[..]] {
        for (index, symbol) in cases.iter().enumerate() {
            let tag = data.symbol(symbol, 4);
            data.set_u32(tag, index as u32);
        }
    }

    state.network.monitor_metadata = monitor_class(data, module);

    for name in [
        PATH_ACCESSOR,
        STATUS_ACCESSOR,
        INTERFACE_TYPE_ACCESSOR,
        MONITOR_ACCESSOR,
        STATUS_EQUALS,
        PATH_STATUS,
        PATH_USES_INTERFACE_TYPE,
        PATH_IS_EXPENSIVE,
        PATH_IS_CONSTRAINED,
        PATH_IS_ULTRA_CONSTRAINED,
        MONITOR_INIT,
        MONITOR_START,
        MONITOR_CANCEL,
        MONITOR_CURRENT_PATH,
        MONITOR_SET_HANDLER,
        MONITOR_DELIVER,
        MONITOR_DESTROY,
        SWIFT_RETAIN,
        SWIFT_RELEASE,
        DISPATCH_ASYNC_F,
    ] {
        let stub = data.stub(name);
        state.network.stubs.insert(name, stub);
    }
}

/// Class metadata for `NWPathMonitor` objects, with the monitor destroyer as
/// the heap destroyer, and its class descriptor.
fn monitor_class(data: &mut SwiftData, module: u64) -> u64 {
    // Kind class (16), unique.
    const CONTEXT_CLASS: u32 = 0x50;
    let descriptor = data.symbol("_$s7Network13NWPathMonitorCMn", 44);
    let name = data.c_string(b"NWPathMonitor");
    let accessor = data.stub(MONITOR_ACCESSOR);
    data.set_u32(descriptor, CONTEXT_CLASS);
    data.set_relative(descriptor + 4, module);
    data.set_relative(descriptor + 8, name);
    data.set_relative(descriptor + 12, accessor);

    let block = data.anonymous(16 + 80);
    let metadata = block + 16;
    let destroy = data.stub(MONITOR_DESTROY);
    data.set_u64(block, destroy);
    if let Some(vwt) = data.existing("_$sBoWV") {
        data.set_u64(block + 8, vwt);
    }
    // The Swift class bit in the rodata word, then the instance layout.
    data.set_u64(metadata + 32, 2);
    data.set_u32(metadata + 48, MONITOR_SIZE as u32);
    data.set_bytes(metadata + 52, &15_u16.to_le_bytes());
    data.set_u32(metadata + 56, 96);
    data.set_u32(metadata + 60, 16);
    metadata
}

fn read_byte(call: &SwiftCall<'_>, address: u64) -> Result<u8, String> {
    call.host
        .read(address, 1)
        .map(|bytes| bytes[0])
        .ok_or_else(|| format!("Network value outside mapped memory at {address:#x}."))
}

fn return_bool(call: &mut SwiftCall<'_>, value: bool) -> Result<Outcome, String> {
    call.x[0] = u64::from(value);
    Ok(Outcome::Return)
}

pub fn call(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Option<Result<Outcome, String>> {
    let network = &state.network;
    let accessor = match call.name {
        PATH_ACCESSOR => Some(network.path_metadata),
        STATUS_ACCESSOR => Some(network.status_metadata),
        INTERFACE_TYPE_ACCESSOR => Some(network.interface_type_metadata),
        MONITOR_ACCESSOR => Some(network.monitor_metadata),
        _ => None,
    };
    if let Some(metadata) = accessor {
        [call.x[0], call.x[1]] = [metadata, 0];
        return Some(Ok(Outcome::Return));
    }
    for (names, layout) in [
        (&STATUS_WITNESSES, STATUS),
        (&INTERFACE_TYPE_WITNESSES, INTERFACE_TYPE),
    ] {
        if let Some(index) = names.iter().position(|name| *name == call.name) {
            return Some(tagged_witness(call, index, layout));
        }
    }
    let monitor_metadata = network.monitor_metadata;
    let [retain, release, deliver, async_f] =
        [SWIFT_RETAIN, SWIFT_RELEASE, MONITOR_DELIVER, DISPATCH_ASYNC_F].map(|name| network.stub(name));
    Some(match call.name {
        // Both statuses by address, then the metatype.
        STATUS_EQUALS => (|| {
            let equal = read_byte(call, call.x[0])? == read_byte(call, call.x[1])?;
            return_bool(call, equal)
        })(),
        // The path in x20 by address; the status into x8.
        PATH_STATUS => (|| {
            let status = read_byte(call, call.x[20])?;
            call.host.write(call.x[8], &[status])?;
            Ok(Outcome::Return)
        })(),
        // The interface type by address, and the path in x20.
        PATH_USES_INTERFACE_TYPE => (|| {
            let kind = read_byte(call, call.x[0])?;
            if kind >= INTERFACE_TYPE.valid {
                return Err(format!("Invalid NWInterface.InterfaceType {kind}."));
            }
            let interfaces = read_byte(call, call.x[20] + 1)?;
            return_bool(call, interfaces & (1 << kind) != 0)
        })(),
        PATH_IS_EXPENSIVE | PATH_IS_CONSTRAINED | PATH_IS_ULTRA_CONSTRAINED => (|| {
            let offset = match call.name {
                PATH_IS_EXPENSIVE => 2,
                PATH_IS_CONSTRAINED => 3,
                _ => 4,
            };
            let flag = read_byte(call, call.x[20] + offset)?;
            return_bool(call, flag != 0)
        })(),
        // The metatype in x20.
        MONITOR_INIT => (|| {
            call.x[0] = abi::alloc_object(call.host, monitor_metadata, MONITOR_SIZE)?;
            Ok(Outcome::Return)
        })(),
        // The monitor in x20; the path into x8.
        MONITOR_CURRENT_PATH => (|| {
            call.host
                .write(call.x[8], &path_bytes(NetworkMode::from_env()))?;
            Ok(Outcome::Return)
        })(),
        // The closure (function, context; owned) and the monitor in x20. A nil
        // closure has a null function.
        MONITOR_SET_HANDLER => (|| {
            let monitor = call.x[20];
            let old_context = call.host.read_u64(monitor + MONITOR_CONTEXT)?;
            let old_handler = call.host.read_u64(monitor + MONITOR_HANDLER)?;
            call.host.write_u64(monitor + MONITOR_HANDLER, call.x[0])?;
            call.host
                .write_u64(monitor + MONITOR_CONTEXT, if call.x[0] == 0 { 0 } else { call.x[1] })?;
            if old_handler == 0 || old_context == 0 {
                return Ok(Outcome::Return);
            }
            Ok(forward(release, vec![old_context], returned, 0))
        })(),
        // The queue (borrowed) and the monitor in x20. The first start delivers
        // the path on the queue; the queue keeps the monitor alive until then.
        MONITOR_START => (|| {
            let [queue, monitor] = [call.x[0], call.x[20]];
            let flags = call.host.read_u64(monitor + MONITOR_FLAGS)?;
            if flags & (STARTED | CANCELLED) != 0 {
                return Ok(Outcome::Return);
            }
            call.host.write_u64(monitor + MONITOR_FLAGS, flags | STARTED)?;
            call.host.write_u64(monitor + MONITOR_QUEUE, queue)?;
            Ok(Outcome::Call {
                target: retain,
                args: vec![monitor],
                context: None,
                resume: |_, _, data| Ok(forward(data[2], vec![data[0], data[1], data[3]], returned, 0)),
                data: vec![queue, monitor, async_f, deliver],
            })
        })(),
        MONITOR_CANCEL => (|| {
            let monitor = call.x[20];
            let flags = call.host.read_u64(monitor + MONITOR_FLAGS)?;
            call.host.write_u64(monitor + MONITOR_FLAGS, flags | CANCELLED)?;
            Ok(Outcome::Return)
        })(),
        // On the monitor's queue, with the monitor in x0: calls the handler with
        // the path by address and its context in x20, unless the monitor was
        // cancelled, then drops the queue's reference.
        MONITOR_DELIVER => (|| {
            let monitor = call.x[0];
            let flags = call.host.read_u64(monitor + MONITOR_FLAGS)?;
            let handler = call.host.read_u64(monitor + MONITOR_HANDLER)?;
            let context = call.host.read_u64(monitor + MONITOR_CONTEXT)?;
            if flags & CANCELLED != 0 || handler == 0 {
                return Ok(forward(release, vec![monitor], returned, 0));
            }
            let path = call.host.alloc(16)?;
            call.host.write(path, &path_bytes(NetworkMode::from_env()))?;
            Ok(Outcome::Call {
                target: handler,
                args: vec![path],
                context: Some(context),
                resume: |_, call, data| {
                    call.host.free(data[0])?;
                    Ok(forward(data[2], vec![data[1]], returned, 0))
                },
                data: vec![path, monitor, release],
            })
        })(),
        // The heap destroyer, with the monitor in x20: releases the handler's
        // context, then frees the monitor.
        MONITOR_DESTROY => (|| {
            let monitor = call.x[20];
            let handler = call.host.read_u64(monitor + MONITOR_HANDLER)?;
            let context = call.host.read_u64(monitor + MONITOR_CONTEXT)?;
            if handler == 0 || context == 0 {
                super::runtime::dealloc_host_object(state, call.host, monitor)?;
                return Ok(Outcome::Return);
            }
            Ok(forward(release, vec![context], free_monitor, monitor))
        })(),
        _ => return None,
    })
}

fn free_monitor(state: &mut SwiftState, call: &mut SwiftCall<'_>, data: &[u64]) -> Result<Outcome, String> {
    super::runtime::dealloc_host_object(state, call.host, data[0])?;
    Ok(Outcome::Return)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_follow_the_network_mode() {
        let online = path_bytes(NetworkMode::Online);
        assert_eq!(online[0], SATISFIED);
        assert_eq!(online[1], 1 << WIFI);
        assert_eq!(&online[2..5], &[0, 0, 0]);
        let offline = path_bytes(NetworkMode::Offline);
        assert_eq!(offline[0], UNSATISFIED);
        assert_eq!(offline[1], 0);
    }
}
