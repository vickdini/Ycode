//! The Swift `Dispatch` overlay: `DispatchQueue(label:)`, `main`, `global(qos:)`,
//! `async`, `asyncAfter`, `sync`, `DispatchGroup.notify` and `wait`,
//! `DispatchSemaphore.wait` and `signal`, `DispatchTime`, `DispatchTimeInterval`,
//! `DispatchQoS`, `DispatchWorkItemFlags`, `DispatchQueue.Attributes`, and
//! `DispatchQueue.AutoreleaseFrequency`; waits with `DispatchTime` and
//! `DispatchWallTime` timeouts, `DispatchQueue.label`, `concurrentPerform` (and the
//! C `dispatch_apply`), and `DispatchWorkItem`.
//!
//! - `DispatchWallTime`: `rawValue: UInt64`, a wall-clock `dispatch_time_t`.
//! - `DispatchTimeoutResult` is frozen: `success` 0 and `timedOut` 1, returned in x0.
//! - `DispatchWorkItem` is a host object: the object header, the block it runs, and
//!   a dispatch group that tracks its submissions, so `wait` waits for them.
//!
//! `Dispatch` is a resilient library, so client code passes these value types by
//! address and copies them through their value witness tables; only this module reads
//! their fields. The layouts still follow the real overlay:
//!
//! - `DispatchTime`: `rawValue: UInt64`, the `dispatch_time_t` the simulator's
//!   `dispatch_time` returns (guest nanoseconds).
//! - `DispatchWorkItemFlags` and `DispatchQueue.Attributes`: `rawValue: UInt`.
//! - `DispatchQoS`: `qosClass` (a one-byte enum) at 0, `relativePriority: Int` at 8.
//! - `DispatchTimeInterval`: the `Int` payload at 0, then the case byte at 8
//!   (`seconds` 0, `milliseconds` 1, `microseconds` 2, `nanoseconds` 3, `never` 4).
//! - `DispatchQueue.AutoreleaseFrequency`: one case byte (`inherit` 0, `workItem` 1,
//!   `never` 2).
//!
//! Queue operations call the simulator's C `dispatch_*` imports, so Swift and
//! Objective-C work items share the main queue, the global and app queues, and
//! their guest-time deadlines (see `simulator_dispatch`). A few private imports
//! (`$ycode_dispatch_*`) take what the C API has no call for: a Swift closure for
//! `sync`, a barrier with a group, and the queue attributes.
//!
//! The group also answers the `Darwin` overlay's `noErr`, which callers compare
//! `OSStatus` results with.

use super::{Outcome, SwiftCall, SwiftData, SwiftState, abi};

mod objects;
use objects::{WORK_ITEM_BLOCK, WORK_ITEM_GROUP, WORK_ITEM_SIZE};

pub(super) const KIND_STRUCT: u64 = 0x200;
pub(super) const KIND_ENUM: u64 = 0x201;

// Value witness table layout and flags.
const VWT_SIZE: u64 = 64;
const VWT_STRIDE: u64 = 72;
const VWT_FLAGS: u64 = 80;
const VWT_EXTRA_INHABITANTS: u64 = 84;
const ENUM_VWT_BYTES: usize = 112;
const VW_HAS_ENUM_WITNESSES: u32 = 0x20_0000;

// Context descriptor flags: kind, then `IsUnique` (0x40).
pub(super) const CONTEXT_MODULE: u32 = 0;
pub(super) const CONTEXT_STRUCT: u32 = 0x51;
pub(super) const CONTEXT_ENUM: u32 = 0x52;

/// `dispatch_time` deltas saturate at `Int64.max`, which libdispatch reads as forever.
const NSEC_PER_SEC: f64 = 1e9;

const TIME_ACCESSOR: &str = "_$s8Dispatch0A4TimeVMa";
const QOS_ACCESSOR: &str = "_$s8Dispatch0A3QoSVMa";
const QOS_CLASS_ACCESSOR: &str = "_$s8Dispatch0A3QoSV0B6SClassOMa";
const FLAGS_ACCESSOR: &str = "_$s8Dispatch0A13WorkItemFlagsVMa";
const INTERVAL_ACCESSOR: &str = "_$s8Dispatch0A12TimeIntervalOMa";
const ATTRIBUTES_ACCESSOR: &str = "_$sSo17OS_dispatch_queueC8DispatchE10AttributesVMa";
const AUTORELEASE_ACCESSOR: &str =
    "_$sSo17OS_dispatch_queueC8DispatchE20AutoreleaseFrequencyOMa";

const NOW: &str = "_$s8Dispatch0A4TimeV3nowACyFZ";
const PLUS_SECONDS: &str = "_$s8Dispatch1poiyAA0A4TimeVAD_SdtF";
const PLUS_INTERVAL: &str = "_$s8Dispatch1poiyAA0A4TimeVAD_AA0aB8IntervalOtF";
const MAIN: &str = "_$sSo17OS_dispatch_queueC8DispatchE4mainABvgZ";
/// `DispatchQueue(label:qos:attributes:autoreleaseFrequency:target:)`.
const QUEUE_INIT: &str = "_$sSo17OS_dispatch_queueC8DispatchE5label3qos10attributes20autoreleaseFrequency6targetABSS_AC0D3QoSVAbCE10AttributesVAbCE011AutoreleaseI0OABSgtcfC";
const GLOBAL: &str = "_$sSo17OS_dispatch_queueC8DispatchE6global3qosAbC0D3QoSV0G6SClassO_tFZ";
const ASYNC: &str = "_$sSo17OS_dispatch_queueC8DispatchE5async5group3qos5flags7executeySo0a1_b1_F0CSg_AC0D3QoSVAC0D13WorkItemFlagsVyyXBtF";
const ASYNC_AFTER: &str = "_$sSo17OS_dispatch_queueC8DispatchE10asyncAfter8deadline3qos5flags7executeyAC0D4TimeV_AC0D3QoSVAC0D13WorkItemFlagsVyyXBtF";
/// The dispatch thunk for `SetAlgebra.init<S: Sequence>(_:)`, which `[]` and array
/// literals of `DispatchWorkItemFlags` and `DispatchQueue.Attributes` reach.
/// `sync<T>(execute:)`, `sync(execute: () -> Void)`, and `sync<T>(flags:execute:)`.
const SYNC: &str = "_$sSo17OS_dispatch_queueC8DispatchE4sync7executexxyKXE_tKlF";
const SYNC_VOID: &str = "_$sSo17OS_dispatch_queueC8DispatchE4sync7executeyyyXE_tF";
const SYNC_FLAGS: &str =
    "_$sSo17OS_dispatch_queueC8DispatchE4sync5flags7executexAC0D13WorkItemFlagsV_xyKXEtKlF";
const GROUP_NOTIFY: &str = "_$sSo17OS_dispatch_groupC8DispatchE6notify3qos5flags5queue7executeyAC0D3QoSV_AC0D13WorkItemFlagsVSo0a1_b1_H0CyyXBtF";
const GROUP_WAIT: &str = "_$sSo17OS_dispatch_groupC8DispatchE4waityyF";
const SEMAPHORE_WAIT: &str = "_$sSo21OS_dispatch_semaphoreC8DispatchE4waityyF";
const SEMAPHORE_SIGNAL: &str = "_$sSo21OS_dispatch_semaphoreC8DispatchE6signalSiyF";
/// Static option getters, which return the option through x8.
const FLAGS_BARRIER: &str = "_$s8Dispatch0A13WorkItemFlagsV7barrierACvgZ";
const ATTRIBUTES_CONCURRENT: &str =
    "_$sSo17OS_dispatch_queueC8DispatchE10AttributesV10concurrentAEvgZ";
const ATTRIBUTES_INITIALLY_INACTIVE: &str =
    "_$sSo17OS_dispatch_queueC8DispatchE10AttributesV17initiallyInactiveAEvgZ";
/// Raw values of those options.
const BARRIER: u64 = 0x1;
const CONCURRENT: u64 = 0x2;
const INITIALLY_INACTIVE: u64 = 0x4;
const SET_ALGEBRA_INIT: &str = "_$ss10SetAlgebraPyxqd__ncSTRd__7ElementQyd__ACRtzlufCTj";
/// `SetAlgebra.init(arrayLiteral:)`, the default an option set's array literal
/// reaches, such as `[.weakMemory, .objectPointerPersonality]`.
const SET_ALGEBRA_ARRAY_LITERAL: &str =
    "_$ss10SetAlgebraPs7ElementQz012ArrayLiteralC0RtzrlE05arrayE0xAFd_tcfC";
const FLAGS_SET_ALGEBRA: &str = "_$s8Dispatch0A13WorkItemFlagsVs10SetAlgebraAAMc";
const ATTRIBUTES_SET_ALGEBRA: &str =
    "_$sSo17OS_dispatch_queueC8DispatchE10AttributesVs10SetAlgebraACMc";
const OPTION_SET_UNSUPPORTED_WITNESS: &str = "$ycode_dispatch_option_set_unsupported_witness";
/// Words in the `SetAlgebra` witness table; only the init requirement is supported.
const FLAGS_WITNESS_WORDS: usize = 32;

const WALL_TIME_ACCESSOR: &str = "_$s8Dispatch0A8WallTimeVMa";
const WALL_NOW: &str = "_$s8Dispatch0A8WallTimeV3nowACyFZ";
const WALL_PLUS_SECONDS: &str = "_$s8Dispatch1poiyAA0A8WallTimeVAD_SdtF";
const WALL_PLUS_INTERVAL: &str = "_$s8Dispatch1poiyAA0A8WallTimeVAD_AA0aB8IntervalOtF";
const GROUP_WAIT_TIMEOUT: &str =
    "_$sSo17OS_dispatch_groupC8DispatchE4wait7timeoutAC0D13TimeoutResultOAC0D4TimeV_tF";
const GROUP_WAIT_WALL: &str =
    "_$sSo17OS_dispatch_groupC8DispatchE4wait11wallTimeoutAC0dG6ResultOAC0D8WallTimeV_tF";
const SEMAPHORE_WAIT_TIMEOUT: &str =
    "_$sSo21OS_dispatch_semaphoreC8DispatchE4wait7timeoutAC0D13TimeoutResultOAC0D4TimeV_tF";
const SEMAPHORE_WAIT_WALL: &str =
    "_$sSo21OS_dispatch_semaphoreC8DispatchE4wait11wallTimeoutAC0dG6ResultOAC0D8WallTimeV_tF";
const QUEUE_LABEL: &str = "_$sSo17OS_dispatch_queueC8DispatchE5labelSSvg";
const CONCURRENT_PERFORM: &str =
    "_$sSo17OS_dispatch_queueC8DispatchE17concurrentPerform10iterations7executeySi_ySiXEtFZ";
const DISPATCH_APPLY: &str = "_dispatch_apply";
const DISPATCH_APPLY_F: &str = "_dispatch_apply_f";
const WORK_ITEM_ACCESSOR: &str = "_$s8Dispatch0A8WorkItemCMa";
/// `DispatchWorkItem(flags:block:)` and `(qos:flags:block:)`.
const WORK_ITEM_INIT: &str = "_$s8Dispatch0A8WorkItemC5flags5blockAcA0abC5FlagsV_yyXBtcfC";
const WORK_ITEM_INIT_QOS: &str =
    "_$s8Dispatch0A8WorkItemC3qos5flags5blockAcA0A3QoSV_AA0abC5FlagsVyyXBtcfC";
/// Dispatch thunks of `perform()`, `wait()`, and `wait(timeout:)`.
const WORK_ITEM_PERFORM: &str = "_$s8Dispatch0A8WorkItemC7performyyFTj";
const WORK_ITEM_WAIT: &str = "_$s8Dispatch0A8WorkItemC4waityyFTj";
const WORK_ITEM_WAIT_TIMEOUT: &str =
    "_$s8Dispatch0A8WorkItemC4wait7timeoutAA0A13TimeoutResultOAA0A4TimeV_tFTj";
const QUEUE_ASYNC_WORK_ITEM: &str =
    "_$sSo17OS_dispatch_queueC8DispatchE5async7executeyAC0D8WorkItemC_tF";
/// The work item class's heap destroyer.
const WORK_ITEM_DESTROY: &str = "$ycode_dispatch_work_item_destroy";
const FLAGS_ENFORCE_QOS: &str = "_$s8Dispatch0A13WorkItemFlagsV10enforceQoSACvgZ";
const ENFORCE_QOS: u64 = 0x20;
const TIMEOUT_RESULT_EQUALS: &str = "_$s8Dispatch0A13TimeoutResultO2eeoiySbAC_ACtFZ";
/// Private imports: `dispatch_apply` across workers (iterations, queue, function,
/// base, convention) and `dispatch_async` with an item QoS (queue, block, group,
/// barrier, QoS with the enforce flag in bit 32).
const DISPATCH_APPLY_ALL: &str = "$ycode_dispatch_apply";
const DISPATCH_ASYNC_QOS: &str = "$ycode_dispatch_async_qos";

/// `Darwin.noErr`, an `Int32` 0.
const DARWIN_NO_ERR: &str = "_$s6Darwin5noErrs5Int32Vvg";

/// C functions the overlay forwards to; the simulator handles these imports.
const DISPATCH_TIME: &str = "_dispatch_time";
const DISPATCH_ASYNC: &str = "_dispatch_async";
const DISPATCH_GROUP_ASYNC: &str = "_dispatch_group_async";
const DISPATCH_BARRIER_ASYNC: &str = "_dispatch_barrier_async";
const DISPATCH_GROUP_NOTIFY: &str = "_dispatch_group_notify";
const DISPATCH_GROUP_WAIT: &str = "_dispatch_group_wait";
const DISPATCH_SEMAPHORE_WAIT: &str = "_dispatch_semaphore_wait";
const DISPATCH_SEMAPHORE_SIGNAL: &str = "_dispatch_semaphore_signal";
const DISPATCH_AFTER: &str = "_dispatch_after";
const DISPATCH_GLOBAL_QUEUE: &str = "_dispatch_get_global_queue";
const DISPATCH_WALLTIME: &str = "_dispatch_walltime";
const DISPATCH_GROUP_CREATE: &str = "_dispatch_group_create";
const BLOCK_RELEASE: &str = "__Block_release";
/// The simulator's private imports: a queue from the overlay's attributes raw
/// value and `qos_class_t`; `dispatch_group_async` of a barrier block; and
/// `dispatch_sync` of a Swift closure (queue, function, context, indirect result).
const DISPATCH_QUEUE_CREATE: &str = "$ycode_dispatch_queue_create";
const DISPATCH_GROUP_BARRIER_ASYNC: &str = "$ycode_dispatch_group_barrier_async";
const DISPATCH_SYNC_SWIFT: &str = "$ycode_dispatch_sync_swift";
const DISPATCH_BARRIER_SYNC_SWIFT: &str = "$ycode_dispatch_barrier_sync_swift";
/// `DISPATCH_TIME_FOREVER`.
const FOREVER: u64 = u64::MAX;
/// Not a libdispatch export: the simulator's name for `&_dispatch_main_q`.
const DISPATCH_MAIN_QUEUE: &str = "_dispatch_get_main_queue";
const SWIFT_RELEASE: &str = "_swift_release";

/// `DispatchQoS.QoSClass` cases in declaration order, with their `qos_class_t`.
const QOS_CLASSES: [(&str, &str, u64); 6] = [
    (
        "_$s8Dispatch0A3QoSV0B6SClassO10backgroundyA2EmFWC",
        "_$s8Dispatch0A3QoSV10backgroundACvgZ",
        0x09,
    ),
    (
        "_$s8Dispatch0A3QoSV0B6SClassO7utilityyA2EmFWC",
        "_$s8Dispatch0A3QoSV7utilityACvgZ",
        0x11,
    ),
    (
        "_$s8Dispatch0A3QoSV0B6SClassO7defaultyA2EmFWC",
        "_$s8Dispatch0A3QoSV7defaultACvgZ",
        0x15,
    ),
    (
        "_$s8Dispatch0A3QoSV0B6SClassO13userInitiatedyA2EmFWC",
        "_$s8Dispatch0A3QoSV13userInitiatedACvgZ",
        0x19,
    ),
    (
        "_$s8Dispatch0A3QoSV0B6SClassO15userInteractiveyA2EmFWC",
        "_$s8Dispatch0A3QoSV15userInteractiveACvgZ",
        0x21,
    ),
    (
        "_$s8Dispatch0A3QoSV0B6SClassO11unspecifiedyA2EmFWC",
        "_$s8Dispatch0A3QoSV11unspecifiedACvgZ",
        0x00,
    ),
];

/// `DispatchTimeInterval` cases in declaration order: the four payload cases with
/// their nanoseconds per unit, then `never`.
const INTERVAL_CASES: [(&str, i64); 5] = [
    (
        "_$s8Dispatch0A12TimeIntervalO7secondsyACSicACmFWC",
        1_000_000_000,
    ),
    (
        "_$s8Dispatch0A12TimeIntervalO12millisecondsyACSicACmFWC",
        1_000_000,
    ),
    (
        "_$s8Dispatch0A12TimeIntervalO12microsecondsyACSicACmFWC",
        1_000,
    ),
    ("_$s8Dispatch0A12TimeIntervalO11nanosecondsyACSicACmFWC", 1),
    ("_$s8Dispatch0A12TimeIntervalO5neveryA2CmFWC", 0),
];

/// `DispatchQueue.AutoreleaseFrequency` case tags in declaration order.
const AUTORELEASE_CASES: [&str; 3] = [
    "_$sSo17OS_dispatch_queueC8DispatchE20AutoreleaseFrequencyO7inherityA2EmFWC",
    "_$sSo17OS_dispatch_queueC8DispatchE20AutoreleaseFrequencyO8workItemyA2EmFWC",
    "_$sSo17OS_dispatch_queueC8DispatchE20AutoreleaseFrequencyO5neveryA2EmFWC",
];

/// A POD value whose extra inhabitants are the invalid values of one tag byte, as
/// for a no-payload enum or a struct that starts with one.
#[derive(Clone, Copy)]
pub(super) struct TaggedPod {
    pub(super) size: u64,
    /// Offset of the byte whose values from `valid` up are extra inhabitants.
    pub(super) tag_offset: u64,
    pub(super) valid: u8,
    /// Enum cases with a payload; empty cases share the next tag value and store
    /// their index in the payload.
    pub(super) payload_cases: u8,
}

impl TaggedPod {
    fn extra_inhabitants(self) -> u32 {
        256 - u32::from(self.valid)
    }
}

const QOS_CLASS: TaggedPod = TaggedPod {
    size: 1,
    tag_offset: 0,
    valid: 6,
    payload_cases: 0,
};
const QOS: TaggedPod = TaggedPod {
    size: 16,
    tag_offset: 0,
    valid: 6,
    payload_cases: 0,
};
const INTERVAL: TaggedPod = TaggedPod {
    size: 9,
    tag_offset: 8,
    valid: 5,
    payload_cases: 4,
};
const AUTORELEASE: TaggedPod = TaggedPod {
    size: 1,
    tag_offset: 0,
    valid: 3,
    payload_cases: 0,
};

/// Value witnesses for each [`TaggedPod`] type: the eight base entries, then
/// `getEnumTag`, `destructiveProjectEnumData`, and `destructiveInjectEnumTag`.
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
const QOS_CLASS_WITNESSES: [&str; 11] = witnesses!("$ycode_dispatch_QoSClass_");
const QOS_WITNESSES: [&str; 11] = witnesses!("$ycode_dispatch_QoS_");
const INTERVAL_WITNESSES: [&str; 11] = witnesses!("$ycode_dispatch_TimeInterval_");
const AUTORELEASE_WITNESSES: [&str; 11] = witnesses!("$ycode_dispatch_AutoreleaseFrequency_");

/// Addresses of the data this group installs.
#[derive(Default)]
pub struct State {
    time_metadata: u64,
    qos_metadata: u64,
    qos_class_metadata: u64,
    flags_metadata: u64,
    interval_metadata: u64,
    attributes_metadata: u64,
    autorelease_metadata: u64,
    wall_time_metadata: u64,
    work_item_metadata: u64,
    /// Labels of the queues the overlay created.
    labels: std::collections::BTreeMap<u64, Vec<u8>>,
    /// The `DispatchWorkItemFlags: SetAlgebra` witness table.
    flags_set_algebra: u64,
    /// The `DispatchQueue.Attributes: SetAlgebra` witness table.
    attributes_set_algebra: u64,
    /// Stub addresses of the imports the overlay forwards to.
    imports: std::collections::BTreeMap<&'static str, u64>,
    /// Work item → the (queue, copied block) notifications waiting for it to run.
    notifications: std::collections::BTreeMap<u64, Vec<(u64, u64)>>,
    timer_flags_metadata: u64,
    /// The `DispatchSource.TimerFlags: SetAlgebra` witness table.
    timer_flags_set_algebra: u64,
}

pub fn install(state: &mut SwiftState, data: &mut SwiftData) {
    let module = data.anonymous(12);
    data.set_u32(module, CONTEXT_MODULE);
    let module_name = data.c_string(b"Dispatch");
    data.set_relative(module + 8, module_name);

    // DispatchTime, DispatchWorkItemFlags, and DispatchQueue.Attributes are single
    // 64-bit integers, so Int's value witnesses fit them.
    let int_vwt = data.symbol("_$sSiWV", 88);
    let time = descriptor(
        data,
        "_$s8Dispatch0A4TimeVMn",
        CONTEXT_STRUCT,
        module,
        b"DispatchTime",
        TIME_ACCESSOR,
    );
    state.dispatch.time_metadata = metadata(data, int_vwt, KIND_STRUCT, time);
    let wall_time = descriptor(
        data,
        "_$s8Dispatch0A8WallTimeVMn",
        CONTEXT_STRUCT,
        module,
        b"DispatchWallTime",
        WALL_TIME_ACCESSOR,
    );
    state.dispatch.wall_time_metadata = metadata(data, int_vwt, KIND_STRUCT, wall_time);
    state.dispatch.work_item_metadata = work_item_class(data);
    let flags = descriptor(
        data,
        "_$s8Dispatch0A13WorkItemFlagsVMn",
        CONTEXT_STRUCT,
        module,
        b"DispatchWorkItemFlags",
        FLAGS_ACCESSOR,
    );
    state.dispatch.flags_metadata = metadata(data, int_vwt, KIND_STRUCT, flags);
    // The queue's nested types; the simulator parents them on the module rather than
    // on the extension of the imported `OS_dispatch_queue` class.
    let attributes = descriptor(
        data,
        "_$sSo17OS_dispatch_queueC8DispatchE10AttributesVMn",
        CONTEXT_STRUCT,
        module,
        b"Attributes",
        ATTRIBUTES_ACCESSOR,
    );
    state.dispatch.attributes_metadata = metadata(data, int_vwt, KIND_STRUCT, attributes);
    let autorelease = descriptor(
        data,
        "_$sSo17OS_dispatch_queueC8DispatchE20AutoreleaseFrequencyOMn",
        CONTEXT_ENUM,
        module,
        b"AutoreleaseFrequency",
        AUTORELEASE_ACCESSOR,
    );
    // No payload cases, three empty cases.
    data.set_u32(autorelease + 24, 3);
    let autorelease_vwt = tagged_witnesses(data, &AUTORELEASE_WITNESSES, AUTORELEASE, 0, true);
    state.dispatch.autorelease_metadata = metadata(data, autorelease_vwt, KIND_ENUM, autorelease);

    let qos = descriptor(
        data,
        "_$s8Dispatch0A3QoSVMn",
        CONTEXT_STRUCT,
        module,
        b"DispatchQoS",
        QOS_ACCESSOR,
    );
    let qos_vwt = tagged_witnesses(data, &QOS_WITNESSES, QOS, 7, false);
    state.dispatch.qos_metadata = metadata(data, qos_vwt, KIND_STRUCT, qos);
    let qos_class = descriptor(
        data,
        "_$s8Dispatch0A3QoSV0B6SClassOMn",
        CONTEXT_ENUM,
        qos,
        b"QoSClass",
        QOS_CLASS_ACCESSOR,
    );
    // No payload cases, six empty cases.
    data.set_u32(qos_class + 24, 6);
    let qos_class_vwt = tagged_witnesses(data, &QOS_CLASS_WITNESSES, QOS_CLASS, 0, true);
    state.dispatch.qos_class_metadata = metadata(data, qos_class_vwt, KIND_ENUM, qos_class);

    let interval = descriptor(
        data,
        "_$s8Dispatch0A12TimeIntervalOMn",
        CONTEXT_ENUM,
        module,
        b"DispatchTimeInterval",
        INTERVAL_ACCESSOR,
    );
    // Four payload cases with the payload size at offset 0, and one empty case.
    data.set_u32(interval + 20, 4);
    data.set_u32(interval + 24, 1);
    let interval_vwt = tagged_witnesses(data, &INTERVAL_WITNESSES, INTERVAL, 7, true);
    state.dispatch.interval_metadata = metadata(data, interval_vwt, KIND_ENUM, interval);

    // Resilient enum case tags, which clients load before injecting a case.
    for (index, (symbol, ..)) in QOS_CLASSES.iter().enumerate() {
        let tag = data.symbol(symbol, 4);
        data.set_u32(tag, index as u32);
    }
    for (index, (symbol, _)) in INTERVAL_CASES.iter().enumerate() {
        let tag = data.symbol(symbol, 4);
        data.set_u32(tag, index as u32);
    }
    for (index, symbol) in AUTORELEASE_CASES.iter().enumerate() {
        let tag = data.symbol(symbol, 4);
        data.set_u32(tag, index as u32);
    }

    let timer_flags = descriptor(
        data,
        "_$sSo18OS_dispatch_sourceC8DispatchE10TimerFlagsVMn",
        CONTEXT_STRUCT,
        module,
        b"TimerFlags",
        objects::TIMER_FLAGS_ACCESSOR,
    );
    state.dispatch.timer_flags_metadata = metadata(data, int_vwt, KIND_STRUCT, timer_flags);
    state.dispatch.timer_flags_set_algebra =
        set_algebra_conformance(data, objects::TIMER_FLAGS_SET_ALGEBRA, timer_flags);
    state.dispatch.flags_set_algebra = set_algebra_conformance(data, FLAGS_SET_ALGEBRA, flags);
    state.dispatch.attributes_set_algebra =
        set_algebra_conformance(data, ATTRIBUTES_SET_ALGEBRA, attributes);

    for name in [
        DISPATCH_TIME,
        DISPATCH_ASYNC,
        DISPATCH_GROUP_ASYNC,
        DISPATCH_BARRIER_ASYNC,
        DISPATCH_GROUP_BARRIER_ASYNC,
        DISPATCH_GROUP_NOTIFY,
        DISPATCH_GROUP_WAIT,
        DISPATCH_SEMAPHORE_WAIT,
        DISPATCH_SEMAPHORE_SIGNAL,
        DISPATCH_SYNC_SWIFT,
        DISPATCH_BARRIER_SYNC_SWIFT,
        DISPATCH_AFTER,
        DISPATCH_GLOBAL_QUEUE,
        DISPATCH_MAIN_QUEUE,
        DISPATCH_QUEUE_CREATE,
        SWIFT_RELEASE,
        DISPATCH_WALLTIME,
        DISPATCH_GROUP_CREATE,
        BLOCK_RELEASE,
        DISPATCH_APPLY_ALL,
        DISPATCH_ASYNC_QOS,
        objects::WORK_ITEM_RUN,
    ]
    .into_iter()
    .chain(objects::IMPORTS)
    {
        let stub = data.stub(name);
        state.dispatch.imports.insert(name, stub);
    }
    for name in objects::HANDLERS {
        data.stub(name);
    }
    for name in [
        TIME_ACCESSOR,
        QOS_ACCESSOR,
        QOS_CLASS_ACCESSOR,
        FLAGS_ACCESSOR,
        INTERVAL_ACCESSOR,
        ATTRIBUTES_ACCESSOR,
        AUTORELEASE_ACCESSOR,
        NOW,
        PLUS_SECONDS,
        PLUS_INTERVAL,
        MAIN,
        QUEUE_INIT,
        GLOBAL,
        ASYNC,
        ASYNC_AFTER,
        SYNC,
        SYNC_VOID,
        SYNC_FLAGS,
        GROUP_NOTIFY,
        GROUP_WAIT,
        SEMAPHORE_WAIT,
        SEMAPHORE_SIGNAL,
        FLAGS_BARRIER,
        ATTRIBUTES_CONCURRENT,
        ATTRIBUTES_INITIALLY_INACTIVE,
        SET_ALGEBRA_INIT,
        DARWIN_NO_ERR,
        WALL_TIME_ACCESSOR,
        WALL_NOW,
        WALL_PLUS_SECONDS,
        WALL_PLUS_INTERVAL,
        GROUP_WAIT_TIMEOUT,
        GROUP_WAIT_WALL,
        SEMAPHORE_WAIT_TIMEOUT,
        SEMAPHORE_WAIT_WALL,
        QUEUE_LABEL,
        CONCURRENT_PERFORM,
        WORK_ITEM_ACCESSOR,
        WORK_ITEM_INIT,
        WORK_ITEM_INIT_QOS,
        WORK_ITEM_PERFORM,
        WORK_ITEM_WAIT,
        WORK_ITEM_WAIT_TIMEOUT,
        QUEUE_ASYNC_WORK_ITEM,
        FLAGS_ENFORCE_QOS,
        TIMEOUT_RESULT_EQUALS,
    ] {
        data.stub(name);
    }
    for (_, getter, _) in QOS_CLASSES {
        data.stub(getter);
    }
}

/// Class metadata for `DispatchWorkItem` objects: a Swift class with the work
/// item destroyer as its heap destroyer.
fn work_item_class(data: &mut SwiftData) -> u64 {
    let block = data.anonymous(16 + 80);
    let metadata = block + 16;
    let destroy = data.stub(WORK_ITEM_DESTROY);
    data.set_u64(block, destroy);
    if let Some(vwt) = data.existing("_$sBoWV") {
        data.set_u64(block + 8, vwt);
    }
    // The Swift class bit in the rodata word, then the instance layout.
    data.set_u64(metadata + 32, 2);
    data.set_u32(metadata + 48, WORK_ITEM_SIZE as u32);
    data.set_bytes(metadata + 52, &15_u16.to_le_bytes());
    data.set_u32(metadata + 56, 96);
    data.set_u32(metadata + 60, 16);
    metadata
}

/// An option set's `SetAlgebra` conformance: a non-generic conformance whose witness
/// table holds the descriptor and then stubs that report the unsupported
/// requirement. The init dispatch thunk recognizes the table instead. Returns the
/// table.
fn set_algebra_conformance(data: &mut SwiftData, symbol: &'static str, descriptor: u64) -> u64 {
    let table = data.anonymous(8 * FLAGS_WITNESS_WORDS);
    let conformance = data.symbol(symbol, 16);
    data.set_relative(conformance + 4, descriptor);
    data.set_relative(conformance + 8, table);
    data.set_u64(table, conformance);
    let unsupported = data.stub(OPTION_SET_UNSUPPORTED_WITNESS);
    for index in 1..FLAGS_WITNESS_WORDS as u64 {
        data.set_u64(table + 8 * index, unsupported);
    }
    table
}

/// A struct or enum descriptor: flags, parent, name, access function, fields, then
/// two kind-specific words the caller fills in.
pub(super) fn descriptor(
    data: &mut SwiftData,
    symbol: &'static str,
    flags: u32,
    parent: u64,
    name: &[u8],
    accessor: &'static str,
) -> u64 {
    let descriptor = data.symbol(symbol, 28);
    let name = data.c_string(name);
    let accessor = data.stub(accessor);
    data.set_u32(descriptor, flags);
    data.set_relative(descriptor + 4, parent);
    data.set_relative(descriptor + 8, name);
    data.set_relative(descriptor + 12, accessor);
    descriptor
}

/// Full metadata (value witness table, kind, descriptor); returns the address point.
pub(super) fn metadata(data: &mut SwiftData, vwt: u64, kind: u64, descriptor: u64) -> u64 {
    let full = data.anonymous(24);
    data.set_u64(full, vwt);
    data.set_u64(full + 8, kind);
    data.set_u64(full + 16, descriptor);
    full + 8
}

pub(super) fn tagged_witnesses(
    data: &mut SwiftData,
    names: &[&'static str; 11],
    layout: TaggedPod,
    align_mask: u32,
    is_enum: bool,
) -> u64 {
    let table = data.anonymous(ENUM_VWT_BYTES);
    let count = if is_enum { 11 } else { 8 };
    for (index, name) in names.iter().take(count).enumerate() {
        let slot = if index < 8 {
            8 * index as u64
        } else {
            88 + 8 * (index as u64 - 8)
        };
        let stub = data.stub(name);
        data.set_u64(table + slot, stub);
    }
    data.set_u64(table + VWT_SIZE, layout.size);
    data.set_u64(
        table + VWT_STRIDE,
        layout.size.next_multiple_of(u64::from(align_mask) + 1),
    );
    let enum_flag = if is_enum { VW_HAS_ENUM_WITNESSES } else { 0 };
    data.set_u32(table + VWT_FLAGS, align_mask | enum_flag);
    data.set_u32(table + VWT_EXTRA_INHABITANTS, layout.extra_inhabitants());
    table
}

pub fn call(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Option<Result<Outcome, String>> {
    if let Some(result) = objects::call(state, call) {
        return Some(result);
    }
    let dispatch = &state.dispatch;
    let accessor = match call.name {
        TIME_ACCESSOR => Some(dispatch.time_metadata),
        QOS_ACCESSOR => Some(dispatch.qos_metadata),
        QOS_CLASS_ACCESSOR => Some(dispatch.qos_class_metadata),
        FLAGS_ACCESSOR => Some(dispatch.flags_metadata),
        INTERVAL_ACCESSOR => Some(dispatch.interval_metadata),
        ATTRIBUTES_ACCESSOR => Some(dispatch.attributes_metadata),
        AUTORELEASE_ACCESSOR => Some(dispatch.autorelease_metadata),
        WALL_TIME_ACCESSOR => Some(dispatch.wall_time_metadata),
        WORK_ITEM_ACCESSOR => Some(dispatch.work_item_metadata),
        _ => None,
    };
    if let Some(metadata) = accessor {
        [call.x[0], call.x[1]] = [metadata, 0];
        return Some(Ok(Outcome::Return));
    }
    if let Some(index) = QOS_CLASSES
        .iter()
        .position(|(_, getter, _)| *getter == call.name)
    {
        return Some(store_qos(call, index as u8));
    }
    for (names, layout) in [
        (&QOS_CLASS_WITNESSES, QOS_CLASS),
        (&QOS_WITNESSES, QOS),
        (&INTERVAL_WITNESSES, INTERVAL),
        (&AUTORELEASE_WITNESSES, AUTORELEASE),
    ] {
        if let Some(index) = names.iter().position(|name| *name == call.name) {
            return Some(tagged_witness(call, index, layout));
        }
    }
    let stub = |name| dispatch.imports[name];
    Some(match call.name {
        // DispatchTime.now(): dispatch_time(DISPATCH_TIME_NOW, 0) into x8.
        NOW => Ok(forward(
            stub(DISPATCH_TIME),
            vec![0, 0],
            store_x8,
            call.x[8],
        )),
        // DispatchWallTime.now(): dispatch_walltime(NULL, 0) into x8. Adding to a
        // wall time goes through dispatch_time, which keeps it wall-clock.
        WALL_NOW => Ok(forward(
            stub(DISPATCH_WALLTIME),
            vec![0, 0],
            store_x8,
            call.x[8],
        )),
        PLUS_SECONDS | WALL_PLUS_SECONDS => (|| {
            let time = call.host.read_u64(call.x[0])?;
            let seconds = f64::from_le_bytes(call.v[0][..8].try_into().unwrap());
            let delta = clamp_nanoseconds(seconds * NSEC_PER_SEC);
            Ok(forward(
                stub(DISPATCH_TIME),
                vec![time, delta as u64],
                store_x8,
                call.x[8],
            ))
        })(),
        PLUS_INTERVAL | WALL_PLUS_INTERVAL => (|| {
            let time = call.host.read_u64(call.x[0])?;
            let delta = interval_nanoseconds(call.host, call.x[1])?;
            Ok(forward(
                stub(DISPATCH_TIME),
                vec![time, delta as u64],
                store_x8,
                call.x[8],
            ))
        })(),
        // Static members of the imported class take the metatype in x20.
        MAIN => Ok(forward(stub(DISPATCH_MAIN_QUEUE), Vec::new(), returned, 0)),
        // The label in x0/x1, then qos, attributes, and autoreleaseFrequency by
        // address, and the target queue. The queue keeps its label, attributes,
        // and QoS; the autorelease frequency and target are not modeled.
        QUEUE_INIT => (|| {
            let class = qos_class(call.host, call.x[2])?;
            let qos = QOS_CLASSES[usize::from(class)].2;
            let attributes = call.host.read_u64(call.x[3])?;
            // The simulator copies the label from a C string, freed on return.
            let label = super::abi::read_string(&*call.host, [call.x[0], call.x[1]])?;
            let text = call.host.alloc(label.len() + 1)?;
            call.host.write(text, &label)?;
            call.host.write(text + label.len() as u64, &[0])?;
            Ok(forward(
                stub(DISPATCH_QUEUE_CREATE),
                vec![attributes, qos, text, call.x[5]],
                record_label,
                text,
            ))
        })(),
        QUEUE_LABEL => (|| {
            let label = dispatch.labels.get(&call.x[20]).cloned().unwrap_or_default();
            [call.x[0], call.x[1]] = abi::make_string(call.host, &label)?;
            Ok(Outcome::Return)
        })(),
        // The timeout by address and the group or semaphore in x20; returns a
        // DispatchTimeoutResult.
        GROUP_WAIT_TIMEOUT | GROUP_WAIT_WALL => (|| {
            let timeout = call.host.read_u64(call.x[0])?;
            Ok(forward(
                stub(DISPATCH_GROUP_WAIT),
                vec![call.x[20], timeout],
                timeout_result,
                0,
            ))
        })(),
        SEMAPHORE_WAIT_TIMEOUT | SEMAPHORE_WAIT_WALL => (|| {
            let timeout = call.host.read_u64(call.x[0])?;
            Ok(forward(
                stub(DISPATCH_SEMAPHORE_WAIT),
                vec![call.x[20], timeout],
                timeout_result,
                0,
            ))
        })(),
        // The iterations, the closure and its context, and the metatype in x20.
        // The iterations run side by side on dispatch workers while the caller
        // waits.
        CONCURRENT_PERFORM => Ok(forward(
            stub(DISPATCH_APPLY_ALL),
            vec![call.x[0], 0, call.x[1], call.x[2], 0],
            returned,
            0,
        )),
        // (iterations, queue, block): the block's invoke with the block and index.
        DISPATCH_APPLY => (|| {
            let invoke = call.host.read_u64(call.x[2] + 16)?;
            Ok(forward(
                stub(DISPATCH_APPLY_ALL),
                vec![call.x[0], call.x[1], invoke, call.x[2], 1],
                returned,
                0,
            ))
        })(),
        // (iterations, queue, context, function): the function with the context
        // and index.
        DISPATCH_APPLY_F => Ok(forward(
            stub(DISPATCH_APPLY_ALL),
            vec![call.x[0], call.x[1], call.x[3], call.x[2], 1],
            returned,
            0,
        )),
        // The flags (and QoS) by address, the block (owned), and the metatype in
        // x20. The item's group comes from dispatch_group_create.
        WORK_ITEM_INIT | WORK_ITEM_INIT_QOS => {
            let block = if call.name == WORK_ITEM_INIT { call.x[1] } else { call.x[2] };
            Ok(forward(
                stub(DISPATCH_GROUP_CREATE),
                Vec::new(),
                make_work_item,
                block,
            ))
        }
        // The item in x20: runs its block on the calling thread.
        WORK_ITEM_PERFORM => {
            let item = call.x[20];
            objects::perform(state, call, item, false)
        }
        WORK_ITEM_WAIT => (|| {
            objects::mark_waited(call, call.x[20])?;
            let group = call.host.read_u64(call.x[20] + WORK_ITEM_GROUP)?;
            Ok(forward(
                stub(DISPATCH_GROUP_WAIT),
                vec![group, FOREVER],
                returned,
                0,
            ))
        })(),
        WORK_ITEM_WAIT_TIMEOUT => (|| {
            objects::mark_waited(call, call.x[20])?;
            let group = call.host.read_u64(call.x[20] + WORK_ITEM_GROUP)?;
            let timeout = call.host.read_u64(call.x[0])?;
            Ok(forward(
                stub(DISPATCH_GROUP_WAIT),
                vec![group, timeout],
                timeout_result,
                0,
            ))
        })(),
        // The item in x0 and the queue in x20: the queue runs the item, which it
        // keeps alive, as part of the item's group.
        QUEUE_ASYNC_WORK_ITEM => (|| {
            let [item, queue] = [call.x[0], call.x[20]];
            let group = call.host.read_u64(item + WORK_ITEM_GROUP)?;
            Ok(Outcome::Call {
                target: stub("_swift_retain"),
                args: vec![item],
                context: None,
                resume: |state, _, data| {
                    let imports = &state.dispatch.imports;
                    Ok(forward(
                        imports["_dispatch_group_async_f"],
                        vec![data[0], data[1], data[2], imports[objects::WORK_ITEM_RUN]],
                        returned,
                        0,
                    ))
                },
                data: vec![group, queue, item],
            })
        })(),
        // The heap destroyer, with the item in x20: releases the block, then
        // frees the item.
        WORK_ITEM_DESTROY => (|| {
            let item = call.x[20];
            let block = call.host.read_u64(item + WORK_ITEM_BLOCK)?;
            Ok(forward(stub(BLOCK_RELEASE), vec![block], free_work_item, item))
        })(),
        GLOBAL => (|| {
            let class = qos_class(call.host, call.x[0])?;
            let qos = QOS_CLASSES[usize::from(class)].2;
            Ok(forward(
                stub(DISPATCH_GLOBAL_QUEUE),
                vec![qos, 0],
                returned,
                0,
            ))
        })(),
        // The group, QoS and flags by address, the block, and the queue in x20. A
        // QoS other than `.unspecified` is the item's own, which applies when the
        // queue has none or, with `.enforceQoS`, when it is higher. Of the other
        // flags only `.barrier` changes how the item runs. The block argument is
        // borrowed; the C functions copy it.
        ASYNC => (|| {
            let [group, block, queue] = [call.x[0], call.x[3], call.x[20]];
            let flags = call.host.read_u64(call.x[2])?;
            let barrier = flags & BARRIER != 0;
            let qos = QOS_CLASSES[usize::from(qos_class(call.host, call.x[1])?)].2;
            if qos != 0 {
                let enforce = u64::from(flags & ENFORCE_QOS != 0) << 32;
                return Ok(forward(
                    stub(DISPATCH_ASYNC_QOS),
                    vec![queue, block, group, u64::from(barrier), qos | enforce],
                    returned,
                    0,
                ));
            }
            Ok(match (group, barrier) {
                (0, false) => forward(stub(DISPATCH_ASYNC), vec![queue, block], returned, 0),
                (0, true) => forward(
                    stub(DISPATCH_BARRIER_ASYNC),
                    vec![queue, block],
                    returned,
                    0,
                ),
                (_, false) => forward(
                    stub(DISPATCH_GROUP_ASYNC),
                    vec![group, queue, block],
                    returned,
                    0,
                ),
                (_, true) => forward(
                    stub(DISPATCH_GROUP_BARRIER_ASYNC),
                    vec![group, queue, block],
                    returned,
                    0,
                ),
            })
        })(),
        // The closure and its context, the generic result type, and the queue in
        // x20; the closure writes its result through x8 and throws through x21,
        // which pass through unchanged.
        SYNC | SYNC_VOID => Ok(forward(
            stub(DISPATCH_SYNC_SWIFT),
            vec![call.x[20], call.x[0], call.x[1], sync_result(call)],
            returned,
            0,
        )),
        SYNC_FLAGS => (|| {
            let barrier = call.host.read_u64(call.x[0])? & BARRIER != 0;
            let import = if barrier {
                DISPATCH_BARRIER_SYNC_SWIFT
            } else {
                DISPATCH_SYNC_SWIFT
            };
            Ok(forward(
                stub(import),
                vec![call.x[20], call.x[1], call.x[2], call.x[8]],
                returned,
                0,
            ))
        })(),
        // QoS and flags by address, the queue, the block, and the group in x20.
        GROUP_NOTIFY => Ok(forward(
            stub(DISPATCH_GROUP_NOTIFY),
            vec![call.x[20], call.x[2], call.x[3]],
            returned,
            0,
        )),
        GROUP_WAIT => Ok(forward(
            stub(DISPATCH_GROUP_WAIT),
            vec![call.x[20], FOREVER],
            returned,
            0,
        )),
        SEMAPHORE_WAIT => Ok(forward(
            stub(DISPATCH_SEMAPHORE_WAIT),
            vec![call.x[20], FOREVER],
            returned,
            0,
        )),
        SEMAPHORE_SIGNAL => Ok(forward(
            stub(DISPATCH_SEMAPHORE_SIGNAL),
            vec![call.x[20]],
            returned,
            0,
        )),
        FLAGS_BARRIER => store_option(call, BARRIER),
        FLAGS_ENFORCE_QOS => store_option(call, ENFORCE_QOS),
        // DispatchTimeoutResult is a frozen enum passed as its case byte.
        TIMEOUT_RESULT_EQUALS => {
            call.x[0] = u64::from(call.x[0] & 0xff == call.x[1] & 0xff);
            Ok(Outcome::Return)
        }
        ATTRIBUTES_CONCURRENT => store_option(call, CONCURRENT),
        ATTRIBUTES_INITIALLY_INACTIVE => store_option(call, INITIALLY_INACTIVE),
        ASYNC_AFTER => (|| {
            let deadline = call.host.read_u64(call.x[0])?;
            let [block, queue] = [call.x[3], call.x[20]];
            Ok(forward(
                stub(DISPATCH_AFTER),
                vec![deadline, queue, block],
                returned,
                0,
            ))
        })(),
        SET_ALGEBRA_INIT => option_set_from_sequence(state, call),
        SET_ALGEBRA_ARRAY_LITERAL => option_set_from_array_literal(state, call),
        OPTION_SET_UNSUPPORTED_WITNESS => Err(
            "Dispatch option sets support only SetAlgebra.init(_:) in the simulator.".into(),
        ),
        DARWIN_NO_ERR => {
            call.x[0] = 0;
            Ok(Outcome::Return)
        }
        _ => return None,
    })
}

/// Calls a guest import, then runs `resume` with `slot` in its data.
pub(super) fn forward(target: u64, args: Vec<u64>, resume: super::Resume, slot: u64) -> Outcome {
    Outcome::Call {
        target,
        args,
        context: None,
        resume,
        data: vec![slot],
    }
}

/// Stores the import's result as an indirect `DispatchTime` result.
fn store_x8(_: &mut SwiftState, call: &mut SwiftCall<'_>, data: &[u64]) -> Result<Outcome, String> {
    call.host.write_u64(data[0], call.x[0])?;
    Ok(Outcome::Return)
}

/// The indirect result of `sync`: the generic form's x8, none for `() -> Void`.
fn sync_result(call: &SwiftCall<'_>) -> u64 {
    if call.name == SYNC { call.x[8] } else { 0 }
}

/// A static option getter: the raw value, through x8.
fn store_option(call: &mut SwiftCall<'_>, raw: u64) -> Result<Outcome, String> {
    call.host.write_u64(call.x[8], raw)?;
    Ok(Outcome::Return)
}

/// Records the label of the queue the simulator created, and frees its C string.
fn record_label(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let label = call.host.read_c_string(data[0])?;
    call.host.free(data[0])?;
    state.dispatch.labels.insert(call.x[0], label);
    Ok(Outcome::Return)
}

/// A `DispatchTimeoutResult` from a wait's `dispatch_*_wait` result.
fn timeout_result(
    _: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    _: &[u64],
) -> Result<Outcome, String> {
    call.x[0] = u64::from(call.x[0] != 0);
    Ok(Outcome::Return)
}

/// Calls iteration `next` of a `concurrentPerform` or `dispatch_apply` loop, or
/// returns once all ran. `apply` is (function, context, next, iterations, saved
/// x20, C convention): Swift closures take the index with the context in x20, C
/// functions and block invokes take the context and then the index.
fn apply_next(call: &mut SwiftCall<'_>, apply: [u64; 6]) -> Result<Outcome, String> {
    let [function, context, next, iterations, saved_self, c_convention] = apply;
    if next >= iterations {
        call.x[20] = saved_self;
        return Ok(Outcome::Return);
    }
    let (args, x20) = if c_convention != 0 {
        (vec![context, next], None)
    } else {
        (vec![next], Some(context))
    };
    Ok(Outcome::Call {
        target: function,
        args,
        context: x20,
        resume: |_, call, data| {
            let mut apply: [u64; 6] = data.try_into().map_err(|_| "Bad dispatch_apply state.")?;
            apply[2] += 1;
            apply_next(call, apply)
        },
        data: vec![function, context, next, iterations, saved_self, c_convention],
    })
}

/// Allocates a work item holding the block in `data` and the new group in x0.
fn make_work_item(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let group = call.x[0];
    let item = abi::alloc_object(call.host, state.dispatch.work_item_metadata, WORK_ITEM_SIZE)?;
    call.host.write_u64(item + WORK_ITEM_BLOCK, data[0])?;
    call.host.write_u64(item + WORK_ITEM_GROUP, group)?;
    call.x[0] = item;
    Ok(Outcome::Return)
}

fn free_work_item(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    // Notifications of an item that never ran are dropped.
    state.dispatch.notifications.remove(&data[0]);
    super::runtime::dealloc_host_object(state, call.host, data[0])?;
    Ok(Outcome::Return)
}

/// Returns the import's result in x0.
pub(super) fn returned(_: &mut SwiftState, _: &mut SwiftCall<'_>, _: &[u64]) -> Result<Outcome, String> {
    Ok(Outcome::Return)
}

/// Converts a nanosecond count to the `Int64` delta `dispatch_time` takes, clamping
/// as the overlay does (NaN and overflow become `Int64.max`).
fn clamp_nanoseconds(nanoseconds: f64) -> i64 {
    if nanoseconds.is_nan() || nanoseconds >= i64::MAX as f64 {
        i64::MAX
    } else if nanoseconds <= i64::MIN as f64 {
        i64::MIN
    } else {
        nanoseconds as i64
    }
}

/// `DispatchTimeInterval.rawValue`: nanoseconds, saturating, with `never` as
/// `Int64.max`.
fn interval_nanoseconds(host: &dyn super::SwiftHost, value: u64) -> Result<i64, String> {
    let payload = host.read_u64(value)? as i64;
    let case = host
        .read(value + INTERVAL.tag_offset, 1)
        .ok_or("DispatchTimeInterval outside mapped memory.")?[0];
    if case >= INTERVAL.payload_cases {
        return Ok(i64::MAX);
    }
    let unit = INTERVAL_CASES[usize::from(case)].1;
    Ok(payload
        .checked_mul(unit)
        .unwrap_or(if payload > 0 { i64::MAX } else { i64::MIN }))
}

fn qos_class(host: &dyn super::SwiftHost, value: u64) -> Result<u8, String> {
    let class = host
        .read(value, 1)
        .ok_or("DispatchQoS.QoSClass outside mapped memory.")?[0];
    if class >= QOS_CLASS.valid {
        return Err(format!("Invalid DispatchQoS.QoSClass {class}."));
    }
    Ok(class)
}

/// A static `DispatchQoS` getter: the class with relative priority 0, into x8.
fn store_qos(call: &mut SwiftCall<'_>, class: u8) -> Result<Outcome, String> {
    let mut bytes = [0; 16];
    bytes[0] = class;
    call.host.write(call.x[8], &bytes)?;
    Ok(Outcome::Return)
}

/// `SetAlgebra.init<S: Sequence>(_:)` for `DispatchWorkItemFlags` and
/// `DispatchQueue.Attributes`, from the array that `[]` and option array literals
/// build: the union of the elements' raw values.
fn option_set_from_sequence(
    state: &SwiftState,
    call: &mut SwiftCall<'_>,
) -> Result<Outcome, String> {
    // x0: the sequence (owned, indirect), x1: its metadata, x2: its Sequence
    // conformance, x3: Self, x4: Self's SetAlgebra witness table, x8: the result.
    // Dispatch's options are 8-byte values; other option sets say their
    // width in their value witnesses.
    let dispatch = &state.dispatch;
    let size = if [
        dispatch.flags_set_algebra,
        dispatch.attributes_set_algebra,
        dispatch.timer_flags_set_algebra,
    ]
    .contains(&call.x[4])
    {
        8
    } else {
        let vwt = call.host.read_u64(call.x[3].wrapping_sub(8))?;
        call.host.read_u64(vwt + 64)? as usize
    };
    if !matches!(size, 1 | 2 | 4 | 8) {
        return Err(format!(
            "SetAlgebra.init(_:) supports option sets of integer raw values, not {size}-byte values."
        ));
    }
    let buffer = call.host.read_u64(call.x[0])?;
    let elements = abi::read_array(call.host, buffer, size as u64)?;
    let raw = elements.chunks_exact(size).fold(0_u64, |raw, element| {
        let mut bytes = [0_u8; 8];
        bytes[..size].copy_from_slice(element);
        raw | u64::from_le_bytes(bytes)
    });
    call.host.write(call.x[8], &raw.to_le_bytes()[..size])?;
    Ok(forward(
        state.dispatch.imports[SWIFT_RELEASE],
        vec![buffer],
        returned,
        0,
    ))
}

/// `SetAlgebra.init(arrayLiteral:)` for an option set: the union of the
/// elements' raw values. x0: the array (owned), x1: Self, x2: Self's
/// `SetAlgebra` witness table, x8: the result.
fn option_set_from_array_literal(
    state: &SwiftState,
    call: &mut SwiftCall<'_>,
) -> Result<Outcome, String> {
    let buffer = call.x[0];
    // The value witness table's size field.
    let vwt = call.host.read_u64(call.x[1].wrapping_sub(8))?;
    let size = call.host.read_u64(vwt + 64)? as usize;
    if !matches!(size, 1 | 2 | 4 | 8) {
        return Err(format!(
            "SetAlgebra.init(arrayLiteral:) supports option sets of integer raw values, not {size}-byte values."
        ));
    }
    let elements = abi::read_array(call.host, buffer, size as u64)?;
    let raw = elements.chunks_exact(size).fold(0_u64, |raw, element| {
        let mut bytes = [0_u8; 8];
        bytes[..size].copy_from_slice(element);
        raw | u64::from_le_bytes(bytes)
    });
    call.host.write(call.x[8], &raw.to_le_bytes()[..size])?;
    Ok(forward(
        state.dispatch.imports[SWIFT_RELEASE],
        vec![buffer],
        returned,
        0,
    ))
}

pub(super) fn tagged_witness(
    call: &mut SwiftCall<'_>,
    index: usize,
    layout: TaggedPod,
) -> Result<Outcome, String> {
    let tag_address = |value: u64| value + layout.tag_offset;
    let read_tag = |call: &SwiftCall<'_>, value: u64| {
        call.host
            .read(tag_address(value), 1)
            .map(|bytes| bytes[0])
            .ok_or_else(|| format!("Dispatch value outside mapped memory at {value:#x}."))
    };
    match index {
        // destroy, destructiveProjectEnumData
        1 | 9 => {}
        // (dest, src, metadata) -> dest; every layout fits in a value buffer.
        0 | 2..=5 => {
            let bytes = call
                .host
                .read(call.x[1], layout.size as usize)
                .ok_or("Dispatch value outside mapped memory.")?;
            call.host.write(call.x[0], &bytes)?;
        }
        // (value, emptyCases, metadata) -> 0 for the payload, else 1 + the case.
        6 => {
            let empty_cases = call.x[1] as u32;
            if empty_cases > layout.extra_inhabitants() {
                return Err(
                    "Swift enum has more empty cases than a Dispatch value can encode.".into(),
                );
            }
            let tag = read_tag(call, call.x[0])?;
            call.x[0] = if empty_cases == 0 || tag < layout.valid {
                0
            } else {
                u64::from(tag - layout.valid) + 1
            };
        }
        // (value, whichCase, emptyCases, metadata)
        7 => {
            let (case, empty_cases) = (call.x[1] as u32, call.x[2] as u32);
            if empty_cases > layout.extra_inhabitants() {
                return Err(
                    "Swift enum has more empty cases than a Dispatch value can encode.".into(),
                );
            }
            if case != 0 {
                let byte = u32::from(layout.valid) + case - 1;
                call.host.write(tag_address(call.x[0]), &[byte as u8])?;
            }
        }
        // (value, metadata) -> case index; payload cases come first.
        8 => {
            let tag = read_tag(call, call.x[0])?;
            let payload_cases = layout.payload_cases;
            call.x[0] = if payload_cases > 0 && tag >= payload_cases {
                u64::from(payload_cases) + call.host.read_u64(call.x[0])?
            } else {
                u64::from(tag)
            };
        }
        // destructiveInjectEnumTag(value, case, metadata)
        _ => {
            let case = call.x[1];
            let payload_cases = u64::from(layout.payload_cases);
            if payload_cases > 0 && case >= payload_cases {
                call.host.write_u64(call.x[0], case - payload_cases)?;
                call.host
                    .write(tag_address(call.x[0]), &[layout.payload_cases])?;
            } else {
                call.host.write(tag_address(call.x[0]), &[case as u8])?;
            }
        }
    }
    Ok(Outcome::Return)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{TEST_HEAP_BASE, TestHost};
    use super::super::{SWIFT_CONTINUATION_RETURN, SwiftHost};
    use super::*;

    const RESULT: u64 = TEST_HEAP_BASE + 0x800;
    const VALUE: u64 = TEST_HEAP_BASE + 0x900;
    const DONE: u64 = 0x1234;

    fn setup() -> (SwiftState, TestHost) {
        let (state, data) = SwiftState::install().unwrap();
        (state, TestHost::new(data))
    }

    fn regs(args: &[u64]) -> [u64; 32] {
        let mut x = [0; 32];
        x[..args.len()].copy_from_slice(args);
        x
    }

    /// Runs one import with `d0` set; returns the next pc.
    fn call(
        state: &mut SwiftState,
        host: &mut TestHost,
        name: &str,
        x: &mut [u64; 32],
        d0: f64,
    ) -> Result<u64, String> {
        x[30] = DONE;
        let mut v = [[0; 16]; 32];
        v[0][..8].copy_from_slice(&d0.to_le_bytes());
        state
            .call(&mut SwiftCall {
                name,
                x,
                v: &mut v,
                sp: 0,
                tid: 0,
                host,
            })
            .unwrap_or_else(|| Err(format!("No Swift handler for {name}.")))
    }

    /// Finishes a forwarded import as if the guest function returned `result`.
    fn finish(state: &mut SwiftState, host: &mut TestHost, x: &mut [u64; 32], result: u64) -> u64 {
        x[0] = result;
        let mut v = [[0; 16]; 32];
        state
            .resume(&mut SwiftCall {
                name: "",
                x,
                v: &mut v,
                sp: 0,
                tid: 0,
                host,
            })
            .unwrap()
    }

    #[test]
    fn metadata_accessors_describe_resilient_layouts() {
        let (mut state, mut host) = setup();
        for (name, size, stride, kind) in [
            (TIME_ACCESSOR, 8, 8, KIND_STRUCT),
            (FLAGS_ACCESSOR, 8, 8, KIND_STRUCT),
            (QOS_ACCESSOR, 16, 16, KIND_STRUCT),
            (QOS_CLASS_ACCESSOR, 1, 1, KIND_ENUM),
            (INTERVAL_ACCESSOR, 9, 16, KIND_ENUM),
            (ATTRIBUTES_ACCESSOR, 8, 8, KIND_STRUCT),
            (AUTORELEASE_ACCESSOR, 1, 1, KIND_ENUM),
        ] {
            let mut x = regs(&[]);
            assert_eq!(
                call(&mut state, &mut host, name, &mut x, 0.0).unwrap(),
                DONE
            );
            let metadata = x[0];
            assert_eq!(x[1], 0, "{name} reports complete metadata");
            assert_eq!(host.read_u64(metadata).unwrap(), kind);
            let vwt = host.read_u64(metadata - 8).unwrap();
            assert_eq!(host.read_u64(vwt + VWT_SIZE).unwrap(), size, "{name}");
            assert_eq!(host.read_u64(vwt + VWT_STRIDE).unwrap(), stride, "{name}");
        }
        // Clients load resilient case tags from data symbols.
        for (symbol, tag) in [
            (
                "_$s8Dispatch0A12TimeIntervalO12millisecondsyACSicACmFWC",
                1_u32,
            ),
            ("_$s8Dispatch0A12TimeIntervalO5neveryA2CmFWC", 4),
            ("_$s8Dispatch0A3QoSV0B6SClassO11unspecifiedyA2EmFWC", 5),
            (AUTORELEASE_CASES[0], 0),
            (AUTORELEASE_CASES[2], 2),
        ] {
            let address = state.data_symbol(symbol).unwrap();
            assert_eq!(host.read(address, 4).unwrap(), tag.to_le_bytes());
        }
    }

    #[test]
    fn times_forward_to_dispatch_time() {
        let (mut state, mut host) = setup();
        let dispatch_time = state.dispatch.imports[DISPATCH_TIME];

        // now() is dispatch_time(DISPATCH_TIME_NOW, 0), stored through x8.
        let mut x = regs(&[]);
        x[8] = RESULT;
        let pc = call(&mut state, &mut host, NOW, &mut x, 0.0).unwrap();
        assert_eq!((pc, x[0], x[1]), (dispatch_time, 0, 0));
        assert_eq!(x[30], SWIFT_CONTINUATION_RETURN);
        assert_eq!(finish(&mut state, &mut host, &mut x, 5_000), DONE);
        assert_eq!(host.read_u64(RESULT).unwrap(), 5_000);

        // now() + 0.3 adds 300 ms.
        host.write_u64(VALUE, 5_000).unwrap();
        let mut x = regs(&[VALUE]);
        x[8] = RESULT;
        let pc = call(&mut state, &mut host, PLUS_SECONDS, &mut x, 0.3).unwrap();
        assert_eq!((pc, x[0], x[1]), (dispatch_time, 5_000, 300_000_000));
        finish(&mut state, &mut host, &mut x, 300_005_000);
        assert_eq!(host.read_u64(RESULT).unwrap(), 300_005_000);

        // now() + .milliseconds(100), built as the client does: the payload, then
        // destructiveInjectEnumTag with the case tag.
        let interval = state.dispatch.interval_metadata;
        host.write_u64(VALUE + 16, 100).unwrap();
        let mut x = regs(&[VALUE + 16, 1, interval]);
        call(&mut state, &mut host, INTERVAL_WITNESSES[10], &mut x, 0.0).unwrap();
        let mut x = regs(&[VALUE, VALUE + 16]);
        x[8] = RESULT;
        call(&mut state, &mut host, PLUS_INTERVAL, &mut x, 0.0).unwrap();
        assert_eq!((x[0], x[1]), (5_000, 100_000_000));
        finish(&mut state, &mut host, &mut x, 100_005_000);
        assert_eq!(host.read_u64(RESULT).unwrap(), 100_005_000);
    }

    #[test]
    fn intervals_and_seconds_saturate() {
        let mut host = TestHost::new(Vec::new());
        for (payload, case, expected) in [
            (2, 0, 2_000_000_000),
            (7, 2, 7_000),
            (9, 3, 9),
            (i64::MAX / 2, 0, i64::MAX),
            (-(i64::MAX / 2), 1, i64::MIN),
            (0, 4, i64::MAX),
        ] {
            host.write_u64(VALUE, payload as u64).unwrap();
            host.write(VALUE + 8, &[case]).unwrap();
            assert_eq!(interval_nanoseconds(&host, VALUE).unwrap(), expected);
        }
        assert_eq!(clamp_nanoseconds(1.5e9), 1_500_000_000);
        assert_eq!(clamp_nanoseconds(f64::NAN), i64::MAX);
        assert_eq!(clamp_nanoseconds(1e30), i64::MAX);
        assert_eq!(clamp_nanoseconds(-1e30), i64::MIN);
    }

    #[test]
    fn queues_forward_to_the_c_functions() {
        let (mut state, mut host) = setup();
        let imports = state.dispatch.imports.clone();
        const QUEUE: u64 = 0x5000;
        const BLOCK: u64 = 0x6000;

        // The metatype in x20 is ignored.
        let mut x = regs(&[]);
        x[20] = 0x77;
        let pc = call(&mut state, &mut host, MAIN, &mut x, 0.0).unwrap();
        assert_eq!(pc, imports[DISPATCH_MAIN_QUEUE]);
        assert_eq!(finish(&mut state, &mut host, &mut x, QUEUE), DONE);
        assert_eq!(x[0], QUEUE);

        // global(qos: .userInitiated) passes the class by address.
        host.write(VALUE, &[3]).unwrap();
        let mut x = regs(&[VALUE]);
        let pc = call(&mut state, &mut host, GLOBAL, &mut x, 0.0).unwrap();
        assert_eq!((pc, x[0], x[1]), (imports[DISPATCH_GLOBAL_QUEUE], 0x19, 0));
        finish(&mut state, &mut host, &mut x, QUEUE);

        // async with no flags, then with `.barrier`, each with and without a group,
        // all at QoS `.unspecified` (case 5).
        const FLAGS: u64 = VALUE + 0x40;
        host.write(VALUE, &[5]).unwrap();
        for (group, flags, import) in [
            (0, 0, DISPATCH_ASYNC),
            (0, BARRIER, DISPATCH_BARRIER_ASYNC),
            (0x88, 0, DISPATCH_GROUP_ASYNC),
            (0x88, BARRIER, DISPATCH_GROUP_BARRIER_ASYNC),
        ] {
            host.write_u64(FLAGS, flags).unwrap();
            let mut x = regs(&[group, VALUE, FLAGS, BLOCK]);
            x[20] = QUEUE;
            let pc = call(&mut state, &mut host, ASYNC, &mut x, 0.0).unwrap();
            assert_eq!(pc, imports[import], "{import}");
            if group == 0 {
                assert_eq!(&x[..2], &[QUEUE, BLOCK]);
            } else {
                assert_eq!(&x[..3], &[group, QUEUE, BLOCK]);
            }
            finish(&mut state, &mut host, &mut x, 0);
        }

        // An item QoS goes to the private import, with `.enforceQoS` in bit 32.
        host.write(VALUE, &[4]).unwrap();
        host.write_u64(FLAGS, ENFORCE_QOS | BARRIER).unwrap();
        let mut x = regs(&[0, VALUE, FLAGS, BLOCK]);
        x[20] = QUEUE;
        let pc = call(&mut state, &mut host, ASYNC, &mut x, 0.0).unwrap();
        assert_eq!(pc, imports[DISPATCH_ASYNC_QOS]);
        assert_eq!(&x[..5], &[QUEUE, BLOCK, 0, 1, 0x21 | 1 << 32]);
        finish(&mut state, &mut host, &mut x, 0);
        host.write(VALUE, &[3]).unwrap();

        host.write_u64(RESULT, 42_000).unwrap();
        let mut x = regs(&[RESULT, VALUE, VALUE, BLOCK]);
        x[20] = QUEUE;
        let pc = call(&mut state, &mut host, ASYNC_AFTER, &mut x, 0.0).unwrap();
        assert_eq!(pc, imports[DISPATCH_AFTER]);
        assert_eq!(&x[..3], &[42_000, QUEUE, BLOCK]);
        finish(&mut state, &mut host, &mut x, 0);

        // DispatchQueue(label:qos: .userInitiated, attributes: .concurrent) creates a
        // queue with its attributes and QoS class.
        const ATTRIBUTES: u64 = VALUE + 0x50;
        let mut x = regs(&[]);
        x[8] = ATTRIBUTES;
        call(&mut state, &mut host, ATTRIBUTES_CONCURRENT, &mut x, 0.0).unwrap();
        assert_eq!(host.read_u64(ATTRIBUTES).unwrap(), CONCURRENT);
        let [label, label_bits] = abi::make_string(&mut host, b"ycode.store").unwrap();
        let mut x = regs(&[label, label_bits, VALUE, ATTRIBUTES, VALUE, 0]);
        let pc = call(&mut state, &mut host, QUEUE_INIT, &mut x, 0.0).unwrap();
        assert_eq!(
            (pc, x[0], x[1]),
            (imports[DISPATCH_QUEUE_CREATE], CONCURRENT, 0x19)
        );
        // The label reaches the simulator as a C string.
        assert_eq!(host.read_c_string(x[2]).unwrap(), b"ycode.store");
        assert_eq!(finish(&mut state, &mut host, &mut x, QUEUE), DONE);
        assert_eq!(x[0], QUEUE);
        let mut x = regs(&[]);
        x[20] = QUEUE;
        assert_eq!(call(&mut state, &mut host, QUEUE_LABEL, &mut x, 0.0).unwrap(), DONE);
        assert_eq!(abi::read_string(&host, [x[0], x[1]]).unwrap(), b"ycode.store");

        // sync<T> passes the closure, its context, and the result address.
        const CLOSURE: u64 = 0x7000;
        let mut x = regs(&[CLOSURE, 0x77, 0x99]);
        x[8] = RESULT;
        x[20] = QUEUE;
        let pc = call(&mut state, &mut host, SYNC, &mut x, 0.0).unwrap();
        assert_eq!(pc, imports[DISPATCH_SYNC_SWIFT]);
        assert_eq!(&x[..4], &[QUEUE, CLOSURE, 0x77, RESULT]);
        finish(&mut state, &mut host, &mut x, 0);
        let mut x = regs(&[CLOSURE, 0x77]);
        x[8] = RESULT;
        x[20] = QUEUE;
        call(&mut state, &mut host, SYNC_VOID, &mut x, 0.0).unwrap();
        assert_eq!(&x[..4], &[QUEUE, CLOSURE, 0x77, 0]);
        finish(&mut state, &mut host, &mut x, 0);
        host.write_u64(VALUE + 0x40, BARRIER).unwrap();
        let mut x = regs(&[VALUE + 0x40, CLOSURE, 0x77]);
        x[8] = RESULT;
        x[20] = QUEUE;
        let pc = call(&mut state, &mut host, SYNC_FLAGS, &mut x, 0.0).unwrap();
        assert_eq!(pc, imports[DISPATCH_BARRIER_SYNC_SWIFT]);
        finish(&mut state, &mut host, &mut x, 0);

        // Groups and semaphores take `self` in x20.
        for (name, import, args) in [
            (GROUP_WAIT, DISPATCH_GROUP_WAIT, vec![0x55, FOREVER]),
            (SEMAPHORE_WAIT, DISPATCH_SEMAPHORE_WAIT, vec![0x55, FOREVER]),
            (SEMAPHORE_SIGNAL, DISPATCH_SEMAPHORE_SIGNAL, vec![0x55]),
            (GROUP_NOTIFY, DISPATCH_GROUP_NOTIFY, vec![0x55, QUEUE, BLOCK]),
        ] {
            let mut x = regs(&[VALUE, VALUE, QUEUE, BLOCK]);
            x[20] = 0x55;
            let pc = call(&mut state, &mut host, name, &mut x, 0.0).unwrap();
            assert_eq!(pc, imports[import], "{name}");
            assert_eq!(&x[..args.len()], args.as_slice(), "{name}");
            finish(&mut state, &mut host, &mut x, 0);
        }

        let mut x = regs(&[7]);
        assert_eq!(
            call(&mut state, &mut host, DARWIN_NO_ERR, &mut x, 0.0).unwrap(),
            DONE
        );
        assert_eq!(x[0], 0);
    }

    #[test]
    fn autorelease_frequency_stores_its_case_byte() {
        let (mut state, mut host) = setup();
        let metadata = state.dispatch.autorelease_metadata;
        let mut x = regs(&[VALUE, 2, metadata]);
        call(&mut state, &mut host, AUTORELEASE_WITNESSES[10], &mut x, 0.0).unwrap();
        assert_eq!(host.read(VALUE, 1).unwrap(), [2]);
        let mut x = regs(&[VALUE, metadata]);
        call(&mut state, &mut host, AUTORELEASE_WITNESSES[8], &mut x, 0.0).unwrap();
        assert_eq!(x[0], 2);
        // Optional<AutoreleaseFrequency>.none is the first invalid case byte.
        let mut x = regs(&[VALUE, 1, 1]);
        call(&mut state, &mut host, AUTORELEASE_WITNESSES[7], &mut x, 0.0).unwrap();
        assert_eq!(host.read(VALUE, 1).unwrap(), [3]);
        let mut x = regs(&[VALUE, 1]);
        call(&mut state, &mut host, AUTORELEASE_WITNESSES[6], &mut x, 0.0).unwrap();
        assert_eq!(x[0], 1);
    }

    #[test]
    fn qos_getters_and_tagged_witnesses() {
        let (mut state, mut host) = setup();
        let mut x = regs(&[]);
        x[8] = RESULT;
        call(&mut state, &mut host, QOS_CLASSES[5].1, &mut x, 0.0).unwrap();
        let mut unspecified = [0; 16];
        unspecified[0] = 5;
        assert_eq!(host.read(RESULT, 16).unwrap(), unspecified);

        // Copy, then Optional<DispatchQoS>.none in the first extra inhabitant.
        let mut x = regs(&[VALUE, RESULT]);
        call(&mut state, &mut host, QOS_WITNESSES[2], &mut x, 0.0).unwrap();
        assert_eq!(host.read(VALUE, 16).unwrap(), unspecified);
        let mut x = regs(&[VALUE, 1]);
        call(&mut state, &mut host, QOS_WITNESSES[6], &mut x, 0.0).unwrap();
        assert_eq!(x[0], 0, "a valid QoS is the payload case");
        let mut x = regs(&[VALUE, 1, 1]);
        call(&mut state, &mut host, QOS_WITNESSES[7], &mut x, 0.0).unwrap();
        assert_eq!(host.read(VALUE, 1).unwrap(), [6]);
        let mut x = regs(&[VALUE, 1]);
        call(&mut state, &mut host, QOS_WITNESSES[6], &mut x, 0.0).unwrap();
        assert_eq!(x[0], 1);

        // DispatchTimeInterval.never takes the tag after the payload cases.
        let mut x = regs(&[VALUE, 4]);
        call(&mut state, &mut host, INTERVAL_WITNESSES[10], &mut x, 0.0).unwrap();
        assert_eq!(host.read_u64(VALUE).unwrap(), 0);
        assert_eq!(host.read(VALUE + 8, 1).unwrap(), [4]);
        let mut x = regs(&[VALUE]);
        call(&mut state, &mut host, INTERVAL_WITNESSES[8], &mut x, 0.0).unwrap();
        assert_eq!(x[0], 4);
        host.write_u64(VALUE, 30).unwrap();
        host.write(VALUE + 8, &[2]).unwrap();
        let mut x = regs(&[VALUE]);
        call(&mut state, &mut host, INTERVAL_WITNESSES[8], &mut x, 0.0).unwrap();
        assert_eq!(x[0], 2, "microseconds");
    }

    #[test]
    fn work_item_flags_build_from_arrays() {
        let (mut state, mut host) = setup();
        // The conformance's pattern is the table swift_getWitnessTable returns.
        let conformance = state.data_symbol(FLAGS_SET_ALGEBRA).unwrap();
        let offset = i32::from_le_bytes(host.read(conformance + 8, 4).unwrap().try_into().unwrap());
        let table = (conformance + 8).wrapping_add_signed(offset.into());
        assert_eq!(table, state.dispatch.flags_set_algebra);
        assert_eq!(host.read_u64(table).unwrap(), conformance);

        let elements: Vec<u8> = [0x2_u64, 0x10]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let buffer = abi::alloc_array(&mut host, 0x1000, 8, 2, &elements).unwrap();
        host.write_u64(VALUE, buffer).unwrap();
        let mut x = regs(&[VALUE, 0, 0, 0, table]);
        x[8] = RESULT;
        let pc = call(&mut state, &mut host, SET_ALGEBRA_INIT, &mut x, 0.0).unwrap();
        assert_eq!(host.read_u64(RESULT).unwrap(), 0x12);
        // The owned array is released.
        assert_eq!((pc, x[0]), (state.dispatch.imports[SWIFT_RELEASE], buffer));

        // DispatchQueue.Attributes builds the same way from its own table.
        let attributes = state.dispatch.attributes_set_algebra;
        let conformance = state.data_symbol(ATTRIBUTES_SET_ALGEBRA).unwrap();
        assert_eq!(host.read_u64(attributes).unwrap(), conformance);
        let elements: Vec<u8> = [0x1_u64, 0x2]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let buffer = abi::alloc_array(&mut host, 0x1000, 8, 2, &elements).unwrap();
        host.write_u64(VALUE, buffer).unwrap();
        let mut x = regs(&[VALUE, 0, 0, 0, attributes]);
        x[8] = RESULT;
        call(&mut state, &mut host, SET_ALGEBRA_INIT, &mut x, 0.0).unwrap();
        assert_eq!(host.read_u64(RESULT).unwrap(), 0x3);

        let mut x = regs(&[VALUE, 0, 0, 0, 0x999]);
        x[8] = RESULT;
        assert!(call(&mut state, &mut host, SET_ALGEBRA_INIT, &mut x, 0.0).is_err());
    }
}
