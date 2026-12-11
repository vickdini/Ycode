//! Standard library protocols, `AnyHashable`, and Swift error boxes.
//!
//! The standard library is not in the guest image, so the host lays out its
//! conformance records: every `…Mc` conformance descriptor another group installs
//! (`String`, `Int`, `Bool`, and `Double` to `CustomStringConvertible`,
//! `Equatable`, and `Hashable`, `Array` to `CustomStringConvertible`, …) joins the
//! conformance search after the images' records, so casts such as
//! `as? CustomStringConvertible` and `is any Hashable` find them. Their witness
//! tables hold host functions.
//!
//! Client code calls a resilient protocol's requirements through dispatch thunks
//! (`…Tj`) that load the witness from the table; the host thunks do the same and
//! jump to it with the caller's registers.
//!
//! `AnyHashable` is frozen as one `_box: _AnyHashableBox` existential (40 bytes), but
//! client code only copies it through its value witnesses and calls the standard
//! library for everything else, so the host stores an `any Hashable` container
//! there instead: a three-word buffer, the base's type, and its `Hashable` table.
//!
//! A Swift error boxed as `any Error` lives in a `SwiftError` box (ErrorObject.h):
//! an `NSError`-sized header, the type, the `Error` witness table, two words the
//! runtime keeps for `Hashable`, then the value. `swift_allocError` makes one, and
//! casting a value that conforms to `Error` to `any Error` boxes it the same way.

use super::*;

/// Dispatch thunks of standard library protocol requirements: the register that
/// holds the witness table, and the requirement's slot after the descriptor.
const THUNKS: [(&str, usize, u64); 5] = [
    // description: x20 self, x0 Self, x1 Self: CustomStringConvertible.
    ("_$ss23CustomStringConvertibleP11descriptionSSvgTj", 1, 1),
    // ==: x0 lhs, x1 rhs, x2 Self, x3 Self: Equatable, x20 Self.Type.
    ("_$sSQ2eeoiySbx_xtFZTj", 3, 1),
    // hashValue: x20 self, x0 Self, x1 Self: Hashable.
    ("_$sSH9hashValueSivgTj", 1, 2),
    // hash(into:): x0 inout Hasher, x1 Self, x2 Self: Hashable, x20 self.
    ("_$sSH4hash4intoys6HasherVz_tFTj", 2, 3),
    // _rawHashValue(seed:): x0 seed, x1 Self, x2 Self: Hashable, x20 self.
    ("_$sSH13_rawHashValue4seedS2i_tFTj", 2, 4),
];

pub(super) const ANY_HASHABLE_METADATA: &str = "_$ss11AnyHashableVN";
const ANY_HASHABLE_DESCRIPTOR: &str = "_$ss11AnyHashableVMn";
const ANY_HASHABLE_ACCESSOR: &str = "_$ss11AnyHashableVMa";
const ANY_HASHABLE_INIT: &str = "_$ss11AnyHashableVyABxcSHRzlufC";
/// `_convertToAnyHashable(_:)`, which `[AnyHashable: Any]` literals call: as the
/// initializer, but the value stays the caller's.
const CONVERT_TO_ANY_HASHABLE: &str = "_$ss21_convertToAnyHashableys0cD0VxSHRzlF";
const ANY_HASHABLE_EQUALS: &str = "_$ss11AnyHashableV2eeoiySbAB_ABtFZ";
const ANY_HASHABLE_HASH_VALUE: &str = "_$ss11AnyHashableV9hashValueSivg";
const ANY_HASHABLE_BASE: &str = "_$ss11AnyHashableV4baseypvg";
const ANY_HASHABLE_HASH_INTO: &str = "_$ss11AnyHashableV4hash4intoys6HasherVz_tF";
/// `AnyHashable: Equatable` and `AnyHashable: Hashable`, which `[AnyHashable: Any]`
/// literals pass to `Dictionary`.
const ANY_HASHABLE_EQUATABLE: &str = "_$ss11AnyHashableVSQsWP";
const ANY_HASHABLE_EQUATABLE_CONFORMANCE: &str = "_$ss11AnyHashableVSQsMc";
const ANY_HASHABLE_HASHABLE: &str = "_$ss11AnyHashableVSHsWP";
const ANY_HASHABLE_HASHABLE_CONFORMANCE: &str = "_$ss11AnyHashableVSHsMc";
/// `AnyHashable._rawHashValue(seed:)`, which inlined dictionary lookups call.
const ANY_HASHABLE_RAW_HASH_VALUE: &str = "_$ss11AnyHashableV13_rawHashValue4seedS2i_tF";
/// `Hashable._rawHashValue(seed:)`'s slot after the protocol descriptor.
const RAW_HASH_VALUE_SLOT: u64 = 4;
const ANY_HASHABLE_SIZE: u64 = BUFFER_BYTES + 16;

pub(super) const ALLOC_ERROR: &str = "_swift_allocError";
pub(super) const ERROR_BOX_DESTROY: &str = "__ycode_swift_error_box_destroy";
const HASHABLE_PROTOCOL: &str = "_$sSHMp";
const EQUATABLE_SLOT: u64 = 1;
const HASH_VALUE_SLOT: u64 = 2;
const HASH_INTO_SLOT: u64 = 3;

/// Swift protocols that mangled names spell by name in the `Swift` module.
const SWIFT_PROTOCOLS: [(&[u8], &str); 9] = [
    (b"Error", ERROR_PROTOCOL),
    (
        b"CustomStringConvertible",
        "_$ss23CustomStringConvertibleMp",
    ),
    (b"TextOutputStreamable", "_$ss20TextOutputStreamableMp"),
    (b"Equatable", "_$sSQMp"),
    (b"Hashable", HASHABLE_PROTOCOL),
    (b"Sequence", "_$sSTMp"),
    (b"Collection", "_$sSlMp"),
    (b"BidirectionalCollection", "_$sSKMp"),
    (b"RawRepresentable", "_$sSYMp"),
];

pub(super) fn stubs() -> impl Iterator<Item = &'static str> {
    THUNKS.into_iter().map(|(name, ..)| name).chain([
        ANY_HASHABLE_ACCESSOR,
        ANY_HASHABLE_INIT,
        CONVERT_TO_ANY_HASHABLE,
        ANY_HASHABLE_EQUALS,
        ANY_HASHABLE_HASH_VALUE,
        ANY_HASHABLE_BASE,
        ANY_HASHABLE_HASH_INTO,
        ANY_HASHABLE_RAW_HASH_VALUE,
        ALLOC_ERROR,
        ERROR_BOX_DESTROY,
    ])
}

/// Lays out `AnyHashable` and records the standard protocols by name. Runs after
/// the groups that install those protocols.
pub(super) fn install(casts: &mut State, data: &mut SwiftData, module: u64) {
    for (name, symbol) in SWIFT_PROTOCOLS {
        if let Some(protocol) = data.existing(symbol) {
            casts.swift_protocols.insert(name, protocol);
        }
    }
    casts.hashable_protocol = data.existing(HASHABLE_PROTOCOL).unwrap_or(0);

    let descriptor = data.symbol(ANY_HASHABLE_DESCRIPTOR, 28);
    data.set_u32(descriptor, CONTEXT_STRUCT | CONTEXT_UNIQUE);
    data.set_relative(descriptor + 4, module);
    let name = data.c_string(b"AnyHashable");
    data.set_relative(descriptor + 8, name);
    data.set_relative(descriptor + 12, casts.stubs[ANY_HASHABLE_ACCESSOR]);
    data.set_u32(descriptor + 20, 1);
    data.set_u32(descriptor + 24, 2);
    // The value witnesses of an `any Hashable` container, which share Any's.
    let vwt = data.anonymous(VWT_BYTES);
    for (index, name) in ANY_WITNESSES.iter().enumerate() {
        data.set_u64(vwt + 8 * index as u64, casts.stubs[name]);
    }
    data.set_u64(vwt + VWT_SIZE, ANY_HASHABLE_SIZE);
    data.set_u64(vwt + VWT_STRIDE, ANY_HASHABLE_SIZE);
    data.set_u32(vwt + VWT_FLAGS, 7 | VW_NON_POD | VW_NON_INLINE);
    data.set_u32(vwt + VWT_EXTRA_INHABITANTS, POINTER_EXTRA_INHABITANTS);
    let prefix = data.anonymous(16);
    let metadata = data.symbol(ANY_HASHABLE_METADATA, 24);
    assert_eq!(
        metadata,
        prefix + 16,
        "AnyHashable metadata prefix is not adjacent."
    );
    data.set_u64(metadata - 8, vwt);
    data.set_u64(metadata, KIND_STRUCT);
    data.set_u64(metadata + 8, descriptor);
    casts.any_hashable = metadata;

    // Its Equatable and Hashable witness tables: each starts with its
    // conformance descriptor, then the requirements in protocol order.
    let mut conformance = |table: &'static str, symbol: &'static str, protocol: &str, witnesses: &[u64]| {
        let table = data.symbol(table, 8 * (witnesses.len() + 1));
        let conformance = data.symbol(symbol, 16);
        if let Some(protocol) = data.existing(protocol) {
            data.set_relative(conformance, protocol);
        }
        data.set_relative(conformance + 4, descriptor);
        data.set_relative(conformance + 8, table);
        data.set_u64(table, conformance);
        for (index, &witness) in witnesses.iter().enumerate() {
            data.set_u64(table + 8 * (index as u64 + 1), witness);
        }
        table
    };
    let equatable = conformance(
        ANY_HASHABLE_EQUATABLE,
        ANY_HASHABLE_EQUATABLE_CONFORMANCE,
        "_$sSQMp",
        &[casts.stubs[ANY_HASHABLE_EQUALS]],
    );
    conformance(
        ANY_HASHABLE_HASHABLE,
        ANY_HASHABLE_HASHABLE_CONFORMANCE,
        HASHABLE_PROTOCOL,
        &[
            equatable,
            casts.stubs[ANY_HASHABLE_HASH_VALUE],
            casts.stubs[ANY_HASHABLE_HASH_INTO],
            casts.stubs[ANY_HASHABLE_RAW_HASH_VALUE],
        ],
    );
}

/// A Swift protocol of the standard library, by name.
pub(super) fn swift_protocol(casts: &State, name: &[u8]) -> Option<u64> {
    casts.swift_protocols.get(name).copied()
}

pub(super) fn call(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
) -> Option<Result<Outcome, String>> {
    if let Some(&(_, register, slot)) = THUNKS.iter().find(|(name, ..)| *name == call.name) {
        return Some(jump_to_witness(call, register, slot));
    }
    Some(match call.name {
        ALLOC_ERROR => alloc_error(state, call),
        ERROR_BOX_DESTROY => destroy_error_box(call),
        ANY_HASHABLE_ACCESSOR => {
            [call.x[0], call.x[1]] = [state.casts.any_hashable, 0];
            Ok(Outcome::Return)
        }
        ANY_HASHABLE_INIT => any_hashable_init(&mut state.casts, call, true),
        CONVERT_TO_ANY_HASHABLE => any_hashable_init(&mut state.casts, call, false),
        ANY_HASHABLE_EQUALS => any_hashable_equals(call),
        ANY_HASHABLE_HASH_VALUE => (|| {
            let (value, metadata, table) = open_any_hashable(call.host, call.x[20])?;
            Ok(Outcome::Call {
                target: call.host.read_u64(table + 8 * HASH_VALUE_SLOT)?,
                args: vec![metadata, table],
                context: Some(value),
                resume: restore_x20,
                data: vec![call.x[20]],
            })
        })(),
        // x0 the seed, x20 self: the base's own `_rawHashValue(seed:)`, so a
        // key hashes as the dictionaries the host builds place it.
        ANY_HASHABLE_RAW_HASH_VALUE => (|| {
            let (value, metadata, table) = open_any_hashable(call.host, call.x[20])?;
            Ok(Outcome::Call {
                target: call.host.read_u64(table + 8 * RAW_HASH_VALUE_SLOT)?,
                args: vec![call.x[0], metadata, table],
                context: Some(value),
                resume: restore_x20,
                data: vec![call.x[20]],
            })
        })(),
        // x0 the inout Hasher, x20 self: the base's own `hash(into:)`.
        ANY_HASHABLE_HASH_INTO => (|| {
            let (value, metadata, table) = open_any_hashable(call.host, call.x[20])?;
            Ok(Outcome::Call {
                target: call.host.read_u64(table + 8 * HASH_INTO_SLOT)?,
                args: vec![call.x[0], metadata, table],
                context: Some(value),
                resume: restore_x20,
                data: vec![call.x[20]],
            })
        })(),
        // The base as `Any`, copied into x8 through Any's initializeWithCopy.
        ANY_HASHABLE_BASE => (|| {
            let casts = &mut state.casts;
            let copy = casts.stub(ANY_WITNESSES[2])?;
            let steps = vec![Step::call(copy, vec![call.x[8], call.x[20], casts.any])];
            run(casts, call, steps, Finish::Value(call.x[8]))
        })(),
        _ => return None,
    })
}

fn returned(_: &mut SwiftState, _: &mut SwiftCall<'_>, _: &[u64]) -> Result<Outcome, String> {
    Ok(Outcome::Return)
}

/// Returns the witness's results with the caller's x20, which the witness call
/// replaced with its `self`.
fn restore_x20(
    _: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    call.x[20] = data[0];
    Ok(Outcome::Return)
}

/// A dispatch thunk: calls the witness in `slot` of the table in `register` with
/// the caller's arguments, and returns its results unchanged.
fn jump_to_witness(
    call: &mut SwiftCall<'_>,
    register: usize,
    slot: u64,
) -> Result<Outcome, String> {
    let table = call.x[register];
    if table == 0 {
        return Err(format!("{} received a null witness table.", call.name));
    }
    Ok(Outcome::Call {
        target: call.host.read_u64(table + 8 * slot)?,
        args: call.x[..8].to_vec(),
        context: Some(call.x[20]),
        resume: returned,
        data: Vec::new(),
    })
}

/// The base of an `AnyHashable` container: its value's address, type, and table.
pub(super) fn open_any_hashable(
    host: &dyn SwiftHost,
    container: u64,
) -> Result<(u64, u64, u64), String> {
    let metadata = host.read_u64(container + BUFFER_BYTES)?;
    let table = host.read_u64(container + BUFFER_BYTES + 8)?;
    if metadata == 0 || table == 0 {
        return Err(format!("AnyHashable at {container:#x} holds no value."));
    }
    let witnesses = Witnesses::of(host, metadata)?;
    let value = if witnesses.inline() {
        container
    } else {
        host.read_u64(container)? + witnesses.box_offset()
    };
    Ok((value, metadata, table))
}

/// Stores a value that conforms to `Hashable` in the `AnyHashable` at `dest`.
pub(super) fn store_any_hashable(
    casts: &mut State,
    host: &mut dyn SwiftHost,
    dest: u64,
    src: u64,
    metadata: u64,
    take: bool,
    steps: &mut Vec<Step>,
) -> Result<bool, String> {
    if metadata == casts.any_hashable {
        transfer(host, dest, src, metadata, take, steps)?;
        return Ok(true);
    }
    let Some(conformance) =
        conformances::find_conformance(casts, host, metadata, casts.hashable_protocol)?
    else {
        return Ok(false);
    };
    conformances::store_opaque_value(casts, host, dest, src, metadata, take, steps)?;
    conformances::store_witness_table(casts, host, &conformance, dest + BUFFER_BYTES + 8, steps)?;
    Ok(true)
}

/// `AnyHashable.init<H: Hashable>(_:)` (`take`) and `_convertToAnyHashable(_:)`: x0
/// the value, taken or copied, x1 H, x2 H: Hashable,
/// x8 the result. An `AnyHashable` argument is not wrapped again.
fn any_hashable_init(casts: &mut State, call: &mut SwiftCall<'_>, take: bool) -> Result<Outcome, String> {
    let [value, metadata, table, dest] = [call.x[0], call.x[1], call.x[2], call.x[8]];
    let mut steps = Vec::new();
    if metadata == casts.any_hashable {
        transfer(call.host, dest, value, metadata, take, &mut steps)?;
    } else {
        conformances::store_opaque_value(
            casts, call.host, dest, value, metadata, take, &mut steps,
        )?;
        call.host.write_u64(dest + BUFFER_BYTES + 8, table)?;
    }
    run(casts, call, steps, Finish::Value(dest))
}

/// `AnyHashable ==`: x0 and x1 the operands. Bases of different types are unequal;
/// otherwise their type's `==` decides.
fn any_hashable_equals(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let (lhs, lhs_type, table) = open_any_hashable(call.host, call.x[0])?;
    let (rhs, rhs_type, _) = open_any_hashable(call.host, call.x[1])?;
    if lhs_type != rhs_type {
        call.x[0] = 0;
        return Ok(Outcome::Return);
    }
    let equatable = call.host.read_u64(table + 8 * EQUATABLE_SLOT)?;
    if equatable == 0 || equatable & 1 != 0 {
        return Err("AnyHashable needs a realized Equatable witness table.".into());
    }
    Ok(Outcome::Call {
        target: call.host.read_u64(equatable + 8)?,
        args: vec![lhs, rhs, lhs_type, equatable],
        context: Some(lhs_type),
        resume: restore_x20,
        data: vec![call.x[20]],
    })
}

/// Allocates a Swift error box for a value of `metadata` with the `Error` table
/// `table`, and returns it with the address of its value. The box comes from the
/// host heap; its destroyer frees it there.
fn error_box(
    casts: &State,
    host: &mut dyn SwiftHost,
    metadata: u64,
    table: u64,
) -> Result<(u64, u64), String> {
    let witnesses = Witnesses::of(host, metadata)?;
    if witnesses.align_mask() > 15 {
        return Err("Swift errors aligned beyond 16 bytes are unsupported.".into());
    }
    let offset = (SWIFT_ERROR_HEADER + witnesses.align_mask()) & !witnesses.align_mask();
    let object = abi::alloc_object(host, casts.swift_error_class, offset + witnesses.size)?;
    host.write_u64(object + SWIFT_ERROR_TYPE, metadata)?;
    host.write_u64(object + SWIFT_ERROR_CONFORMANCE, table)?;
    host.write_u64(object + SWIFT_ERROR_CONFORMANCE + 8, 0)?;
    host.write_u64(object + SWIFT_ERROR_CONFORMANCE + 16, 0)?;
    Ok((object, object + offset))
}

/// `swift_allocError(type, errorConformance, value, isTake)`: returns the box in x0
/// and the address of its value in x1, copying or taking `value` when it is set.
fn alloc_error(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [metadata, table, value, take] = [call.x[0], call.x[1], call.x[2], call.x[3]];
    let (object, payload) = error_box(&state.casts, call.host, metadata, table)?;
    let mut steps = Vec::new();
    if value != 0 {
        transfer(
            call.host,
            payload,
            value,
            metadata,
            take & 1 != 0,
            &mut steps,
        )?;
    }
    run(&mut state.casts, call, steps, Finish::Pair(object, payload))
}

/// Boxes the value at `src`, whose type conforms to `Error`, as the `any Error` at
/// `dest`.
#[allow(clippy::too_many_arguments)]
pub(super) fn box_error(
    casts: &State,
    host: &mut dyn SwiftHost,
    dest: u64,
    src: u64,
    metadata: u64,
    conformance: &conformances::Conformance,
    take: bool,
    steps: &mut Vec<Step>,
) -> Result<(), String> {
    let (object, payload) = error_box(casts, host, metadata, 0)?;
    conformances::store_witness_table(
        casts,
        host,
        conformance,
        object + SWIFT_ERROR_CONFORMANCE,
        steps,
    )?;
    transfer(host, payload, src, metadata, take, steps)?;
    host.write_u64(dest, object)
}

/// The error box class's heap destroyer, with the box in x20: destroys the value,
/// then frees the box.
fn destroy_error_box(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let object = call.x[20];
    let metadata = call.host.read_u64(object + SWIFT_ERROR_TYPE)?;
    let witnesses = Witnesses::of(call.host, metadata)?;
    let offset = (SWIFT_ERROR_HEADER + witnesses.align_mask()) & !witnesses.align_mask();
    Ok(Outcome::Call {
        target: witnesses.function(call.host, VWT_DESTROY)?,
        args: vec![object + offset, metadata],
        context: None,
        resume: |state, call, data| {
            super::super::runtime::dealloc_host_object(state, call.host, data[0])?;
            Ok(Outcome::Return)
        },
        data: vec![object],
    })
}
