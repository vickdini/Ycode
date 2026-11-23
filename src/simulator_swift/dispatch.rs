//! The Swift `Dispatch` overlay: `DispatchQueue(label:)`, `DispatchQueue.main`, and
//! `async(group:qos:flags:execute:)` with their option-set and enum parameters.
//!
//! The overlay is a resilient library, so clients reach `DispatchQoS`,
//! `DispatchQueue.Attributes`, `DispatchWorkItemFlags`, and
//! `DispatchQueue.AutoreleaseFrequency` only through their metadata and value witness
//! tables. The host gives each the real size: `DispatchQoS` is a QoS class byte and an
//! `Int` priority (16 bytes), the two option sets are one `UInt` raw value, and
//! `AutoreleaseFrequency` is a one-byte, three-case enum. All of them are POD.
//!
//! Queues are the simulator's C dispatch queues: the overlay entry points forward to
//! the simulator's `dispatch_queue_create`, `dispatch_get_global_queue` (which
//! returns the main queue, where the simulator runs all dispatched work), and
//! `dispatch_async`.
//!
//! The group also answers the `Darwin` overlay's `noErr`, which the same callers
//! compare `OSStatus` results with.

use super::{Outcome, SwiftCall, SwiftData, SwiftState};

const KIND_STRUCT: u64 = 0x200;
const KIND_ENUM: u64 = 0x201;
/// Context descriptor flags: unique struct (0x51) or enum (0x52).
const CONTEXT_STRUCT_UNIQUE: u32 = 0x51;
const CONTEXT_ENUM_UNIQUE: u32 = 0x52;
/// `ValueWitnessFlags`: alignment mask in the low byte, then `HasEnumWitnesses`.
const VW_HAS_ENUM_WITNESSES: u32 = 0x20_0000;
const VWT_BYTES: usize = 88;
const ENUM_VWT_BYTES: usize = 112;

const QOS_ACCESSOR: &str = "_$s8Dispatch0A3QoSVMa";
const QOS_UNSPECIFIED: &str = "_$s8Dispatch0A3QoSV11unspecifiedACvgZ";
const ATTRIBUTES_ACCESSOR: &str = "_$sSo17OS_dispatch_queueC8DispatchE10AttributesVMa";
const WORK_ITEM_FLAGS_ACCESSOR: &str = "_$s8Dispatch0A13WorkItemFlagsVMa";
const AUTORELEASE_ACCESSOR: &str = "_$sSo17OS_dispatch_queueC8DispatchE20AutoreleaseFrequencyOMa";
const QUEUE_INIT: &str = "_$sSo17OS_dispatch_queueC8DispatchE5label3qos10attributes20autoreleaseFrequency6targetABSS_AC0D3QoSVAbCE10AttributesVAbCE011AutoreleaseI0OABSgtcfC";
const QUEUE_MAIN: &str = "_$sSo17OS_dispatch_queueC8DispatchE4mainABvgZ";
const QUEUE_ASYNC: &str = "_$sSo17OS_dispatch_queueC8DispatchE5async5group3qos5flags7executeySo0a1_b1_F0CSg_AC0D3QoSVAC0D13WorkItemFlagsVyyXBtF";
/// `SetAlgebra.init<S: Sequence>(_:)` dispatch thunk, which the option sets' `[]`
/// default arguments call.
const SET_ALGEBRA_INIT_SEQUENCE: &str = "_$ss10SetAlgebraPyxqd__ncSTRd__7ElementQyd__ACRtzlufCTj";

/// `Darwin.noErr`, an `Int32` 0.
const DARWIN_NO_ERR: &str = "_$s6Darwin5noErrs5Int32Vvg";

// Simulator C entry points the overlay forwards to.
const C_QUEUE_CREATE: &str = "_dispatch_queue_create";
const C_GLOBAL_QUEUE: &str = "_dispatch_get_global_queue";
const C_ASYNC: &str = "_dispatch_async";

macro_rules! pod_witnesses {
    ($size:literal) => {
        [
            concat!(
                "$ycode_dispatch_pod",
                $size,
                "_initializeBufferWithCopyOfBuffer"
            ),
            concat!("$ycode_dispatch_pod", $size, "_destroy"),
            concat!("$ycode_dispatch_pod", $size, "_initializeWithCopy"),
            concat!("$ycode_dispatch_pod", $size, "_assignWithCopy"),
            concat!("$ycode_dispatch_pod", $size, "_initializeWithTake"),
            concat!("$ycode_dispatch_pod", $size, "_assignWithTake"),
            concat!("$ycode_dispatch_pod", $size, "_getEnumTagSinglePayload"),
            concat!("$ycode_dispatch_pod", $size, "_storeEnumTagSinglePayload"),
            concat!("$ycode_dispatch_pod", $size, "_getEnumTag"),
            concat!("$ycode_dispatch_pod", $size, "_destructiveProjectEnumData"),
            concat!("$ycode_dispatch_pod", $size, "_destructiveInjectEnumTag"),
        ]
    };
}

/// Value witnesses of the POD types, in table order, then the three enum witnesses.
const POD_WITNESSES: [[&str; 11]; 3] = [
    pod_witnesses!("1"),
    pod_witnesses!("8"),
    pod_witnesses!("16"),
];

const POD_SIZES: [u64; 3] = [1, 8, 16];
/// `AutoreleaseFrequency` cases: `inherit`, `workItem`, `never`.
const AUTORELEASE_CASES: u32 = 3;

#[derive(Default)]
pub struct State {
    /// Stubs of the simulator's C dispatch imports.
    queue_create: u64,
    global_queue: u64,
    async_: u64,
    qos: u64,
    attributes: u64,
    work_item_flags: u64,
    autorelease: u64,
}

pub fn install(state: &mut SwiftState, data: &mut SwiftData) {
    let module = data.anonymous(12);
    let module_name = data.c_string(b"Dispatch");
    data.set_relative(module + 8, module_name);

    let qos_descriptor = data.anonymous(28);
    let qos = value_metadata(data, qos_descriptor, KIND_STRUCT, 16, 0, None);
    descriptor(
        data,
        qos_descriptor,
        module,
        b"DispatchQoS",
        QOS_ACCESSOR,
        false,
    );

    let attributes_descriptor =
        data.symbol("_$sSo17OS_dispatch_queueC8DispatchE10AttributesVMn", 28);
    let attributes = value_metadata(data, attributes_descriptor, KIND_STRUCT, 8, 0, None);
    descriptor(
        data,
        attributes_descriptor,
        module,
        b"Attributes",
        ATTRIBUTES_ACCESSOR,
        false,
    );
    conformance(
        data,
        "_$sSo17OS_dispatch_queueC8DispatchE10AttributesVs10SetAlgebraACMc",
        attributes_descriptor,
    );

    let flags_descriptor = data.symbol("_$s8Dispatch0A13WorkItemFlagsVMn", 28);
    let work_item_flags = value_metadata(data, flags_descriptor, KIND_STRUCT, 8, 0, None);
    descriptor(
        data,
        flags_descriptor,
        module,
        b"DispatchWorkItemFlags",
        WORK_ITEM_FLAGS_ACCESSOR,
        false,
    );
    conformance(
        data,
        "_$s8Dispatch0A13WorkItemFlagsVs10SetAlgebraAAMc",
        flags_descriptor,
    );

    let autorelease_descriptor = data.anonymous(28);
    let autorelease = value_metadata(
        data,
        autorelease_descriptor,
        KIND_ENUM,
        1,
        256 - AUTORELEASE_CASES,
        Some(()),
    );
    descriptor(
        data,
        autorelease_descriptor,
        module,
        b"AutoreleaseFrequency",
        AUTORELEASE_ACCESSOR,
        true,
    );
    // Resilient enum case tags: `inherit` is case 0.
    let inherit = data.symbol(
        "_$sSo17OS_dispatch_queueC8DispatchE20AutoreleaseFrequencyO7inherityA2EmFWC",
        4,
    );
    data.set_u32(inherit, 0);

    state.dispatch = State {
        queue_create: data.stub(C_QUEUE_CREATE),
        global_queue: data.stub(C_GLOBAL_QUEUE),
        async_: data.stub(C_ASYNC),
        qos,
        attributes,
        work_item_flags,
        autorelease,
    };
}

/// Lays out value metadata (`vwt`, kind, descriptor, field offset) with a POD value
/// witness table of `size` bytes, returning the metadata address.
fn value_metadata(
    data: &mut SwiftData,
    descriptor: u64,
    kind: u64,
    size: u64,
    extra_inhabitants: u32,
    is_enum: Option<()>,
) -> u64 {
    let witnesses = &POD_WITNESSES[POD_SIZES.iter().position(|&s| s == size).unwrap()];
    let bytes = if is_enum.is_some() {
        ENUM_VWT_BYTES
    } else {
        VWT_BYTES
    };
    let table = data.anonymous(bytes);
    for (index, name) in witnesses.iter().enumerate() {
        let offset = if index < 8 {
            8 * index as u64
        } else {
            VWT_BYTES as u64 + 8 * (index as u64 - 8)
        };
        if offset < bytes as u64 {
            let stub = data.stub(name);
            data.set_u64(table + offset, stub);
        }
    }
    let align_mask = size.min(8) - 1;
    let mut flags = align_mask as u32;
    if is_enum.is_some() {
        flags |= VW_HAS_ENUM_WITNESSES;
    }
    data.set_u64(table + 64, size);
    data.set_u64(table + 72, size);
    data.set_u32(table + 80, flags);
    data.set_u32(table + 84, extra_inhabitants);
    let full = data.anonymous(32);
    data.set_u64(full, table);
    data.set_u64(full + 8, kind);
    data.set_u64(full + 16, descriptor);
    full + 8
}

/// `TargetStructDescriptor` or `TargetEnumDescriptor`, non-generic.
fn descriptor(
    data: &mut SwiftData,
    descriptor: u64,
    module: u64,
    name: &[u8],
    accessor: &'static str,
    is_enum: bool,
) {
    let name = data.c_string(name);
    let accessor = data.stub(accessor);
    data.set_u32(
        descriptor,
        if is_enum {
            CONTEXT_ENUM_UNIQUE
        } else {
            CONTEXT_STRUCT_UNIQUE
        },
    );
    data.set_relative(descriptor + 4, module);
    data.set_relative(descriptor + 8, name);
    data.set_relative(descriptor + 12, accessor);
    if is_enum {
        // Payload cases and payload size offset, then empty cases.
        data.set_u32(descriptor + 24, AUTORELEASE_CASES);
    } else {
        // One stored field at field offset vector word 2.
        data.set_u32(descriptor + 20, 1);
        data.set_u32(descriptor + 24, 2);
    }
}

/// A non-generic conformance whose witness table holds only the descriptor pointer.
/// The host implements the generic entry points clients call with it.
fn conformance(data: &mut SwiftData, symbol: &'static str, type_descriptor: u64) {
    let table = data.anonymous(8);
    let conformance = data.symbol(symbol, 16);
    data.set_relative(conformance + 4, type_descriptor);
    data.set_relative(conformance + 8, table);
    data.set_u64(table, conformance);
}

pub fn call(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Option<Result<Outcome, String>> {
    let dispatch = &state.dispatch;
    let metadata = match call.name {
        QOS_ACCESSOR => Some(dispatch.qos),
        ATTRIBUTES_ACCESSOR => Some(dispatch.attributes),
        WORK_ITEM_FLAGS_ACCESSOR => Some(dispatch.work_item_flags),
        AUTORELEASE_ACCESSOR => Some(dispatch.autorelease),
        _ => None,
    };
    if let Some(metadata) = metadata {
        [call.x[0], call.x[1]] = [metadata, 0];
        return Some(Ok(Outcome::Return));
    }
    Some(match call.name {
        // Indirect result: `.unspecified` is QoS class 0 with priority 0.
        QOS_UNSPECIFIED => call
            .host
            .write(call.x[8], &[0; 16])
            .map(|()| Outcome::Return),
        DARWIN_NO_ERR => {
            call.x[0] = 0;
            Ok(Outcome::Return)
        }
        SET_ALGEBRA_INIT_SEQUENCE => option_set_from_array(dispatch, call),
        // label in x0/x1, then qos, attributes, autoreleaseFrequency (by address) and
        // target. Every queue runs its work on the simulator's main queue.
        QUEUE_INIT => Ok(forward(dispatch.queue_create, vec![0, 0])),
        QUEUE_MAIN => Ok(forward(dispatch.global_queue, vec![0, 0])),
        // self (the queue) in x20; group, qos, flags, and the block in x0–x3.
        QUEUE_ASYNC => {
            if call.x[0] != 0 {
                return Some(Err(
                    "DispatchQueue.async(group:) with a dispatch group is unsupported.".into(),
                ));
            }
            Ok(forward(dispatch.async_, vec![call.x[20], call.x[3]]))
        }
        name if name.starts_with("$ycode_dispatch_pod") => pod_witness(call),
        _ => return None,
    })
}

/// Calls a simulator C import and returns its x0 to the caller.
fn forward(target: u64, args: Vec<u64>) -> Outcome {
    Outcome::Call {
        target,
        args,
        context: None,
        resume: |_, _, _| Ok(Outcome::Return),
        data: Vec::new(),
    }
}

/// `SetAlgebra.init(_ sequence:)` for the Dispatch option sets: ORs the raw values
/// of an `Array` of elements. x0 is the array's address, x3 the `Self` metadata, and
/// x8 the indirect result.
fn option_set_from_array(dispatch: &State, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let metadata = call.x[3];
    if metadata != dispatch.attributes && metadata != dispatch.work_item_flags {
        return Err(format!(
            "SetAlgebra.init(_:) for type metadata {metadata:#x} is unsupported."
        ));
    }
    let buffer = call.host.read_u64(call.x[0])?;
    let elements = super::abi::read_array(call.host, buffer, 8)?;
    let raw = elements
        .as_chunks::<8>()
        .0
        .iter()
        .fold(0, |raw, element| raw | u64::from_le_bytes(*element));
    call.host.write_u64(call.x[8], raw)?;
    Ok(Outcome::Return)
}

/// Value witnesses of the POD types: copies move bytes and destroy does nothing.
/// The enum witnesses keep `AutoreleaseFrequency`'s case index in its one byte, and
/// single-payload enums use byte values past the last case as extra inhabitants.
fn pod_witness(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let (row, index) = POD_WITNESSES
        .iter()
        .enumerate()
        .find_map(|(row, names)| Some((row, names.iter().position(|&n| n == call.name)?)))
        .ok_or_else(|| format!("Unknown Dispatch value witness {}.", call.name))?;
    let size = POD_SIZES[row] as usize;
    match index {
        1 => {}
        0 | 2..=5 => {
            let bytes = call
                .host
                .read(call.x[1], size)
                .ok_or("Dispatch value outside mapped memory.")?;
            call.host.write(call.x[0], &bytes)?;
        }
        // getEnumTagSinglePayload(value, emptyCases, metadata)
        6 => {
            call.x[0] = if size == 1 && call.x[1] != 0 {
                let byte = call.host.read(call.x[0], 1).ok_or("Unmapped enum.")?[0];
                let cases = u64::from(AUTORELEASE_CASES);
                if u64::from(byte) >= cases {
                    u64::from(byte) - cases + 1
                } else {
                    0
                }
            } else if call.x[1] != 0 {
                let tag = call
                    .host
                    .read(call.x[0] + size as u64, 1)
                    .ok_or("Unmapped enum.")?[0];
                if tag == 0 {
                    0
                } else {
                    call.host.read_u64(call.x[0])? + 1
                }
            } else {
                0
            };
        }
        // storeEnumTagSinglePayload(value, whichCase, emptyCases, metadata)
        7 => {
            let (value, case) = (call.x[0], call.x[1]);
            if size == 1 {
                if case != 0 {
                    let byte = u64::from(AUTORELEASE_CASES) + case - 1;
                    call.host.write(
                        value,
                        &[u8::try_from(byte)
                            .map_err(|_| "Too many empty cases for a Dispatch enum.".to_owned())?],
                    )?;
                }
            } else if call.x[2] != 0 {
                if case != 0 {
                    call.host.write_u64(value, case - 1)?;
                }
                call.host
                    .write(value + size as u64, &[u8::from(case != 0)])?;
            }
        }
        // getEnumTag(value, metadata)
        8 => call.x[0] = u64::from(call.host.read(call.x[0], 1).ok_or("Unmapped enum.")?[0]),
        // destructiveProjectEnumData: no payload cases.
        9 => {}
        // destructiveInjectEnumTag(value, tag, metadata)
        _ => call.host.write(call.x[0], &[call.x[1] as u8])?,
    }
    Ok(Outcome::Return)
}

#[cfg(test)]
mod tests {
    use super::super::SwiftHost;
    use super::super::test_support::*;
    use super::*;

    fn metadata_of(name: &str) -> (u64, SwiftState, TestHost) {
        let (result, x, state, host) = run(name, &[], |_, _| {});
        result.unwrap();
        (x[0], state, host)
    }

    #[test]
    fn dispatch_types_have_resilient_layouts() {
        for (name, size) in [
            (QOS_ACCESSOR, 16),
            (ATTRIBUTES_ACCESSOR, 8),
            (WORK_ITEM_FLAGS_ACCESSOR, 8),
            (AUTORELEASE_ACCESSOR, 1),
        ] {
            let (metadata, _, host) = metadata_of(name);
            let table = host.read_u64(metadata - 8).unwrap();
            assert_eq!(host.read_u64(table + 64).unwrap(), size, "{name}");
        }
        let (metadata, _, host) = metadata_of(AUTORELEASE_ACCESSOR);
        assert_eq!(host.read_u64(metadata).unwrap(), KIND_ENUM);
        let table = host.read_u64(metadata - 8).unwrap();
        assert_ne!(host.read_u64(table + 0x68).unwrap(), 0);
    }

    #[test]
    fn option_sets_combine_array_elements_and_enums_store_tags() {
        let (mut state, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        let elements: Vec<u8> = [2_u64, 8].iter().flat_map(|v| v.to_le_bytes()).collect();
        let buffer = super::super::abi::alloc_array(&mut host, 0x1000, 8, 2, &elements).unwrap();
        let array = host.alloc(8).unwrap();
        host.write_u64(array, buffer).unwrap();
        let result = host.alloc(8).unwrap();
        let mut x = [0; 32];
        x[0] = array;
        x[3] = state.dispatch.work_item_flags;
        x[8] = result;
        run_guest(
            &mut state,
            &mut host,
            SET_ALGEBRA_INIT_SEQUENCE,
            &mut x,
            &mut |_, _, _| {},
        )
        .unwrap();
        assert_eq!(host.read_u64(result).unwrap(), 10);

        let value = host.alloc(1).unwrap();
        let mut x = [0; 32];
        x[0] = value;
        x[1] = 2;
        run_guest(
            &mut state,
            &mut host,
            POD_WITNESSES[0][10],
            &mut x,
            &mut |_, _, _| {},
        )
        .unwrap();
        let mut x = [0; 32];
        x[0] = value;
        run_guest(
            &mut state,
            &mut host,
            POD_WITNESSES[0][8],
            &mut x,
            &mut |_, _, _| {},
        )
        .unwrap();
        assert_eq!(x[0], 2);
    }

    #[test]
    fn queue_entry_points_forward_to_the_c_dispatch_imports() {
        let mut args = [0; 21];
        args[3] = 0xb10c;
        args[20] = 0xabc0;
        let (result, x, state, _) = run(QUEUE_ASYNC, &args, |_, _| {});
        assert_eq!(result.unwrap(), state.dispatch.async_);
        assert_eq!([x[0], x[1]], [0xabc0, 0xb10c]);
        let (result, _, state, _) = run(QUEUE_MAIN, &[], |_, _| {});
        assert_eq!(result.unwrap(), state.dispatch.global_queue);
        let (result, _, _, _) = run(QUEUE_ASYNC, &[0x9999], |_, _| {});
        assert!(result.is_err());
    }
}
