//! The standard library's `OptionSet` and `SetAlgebra` defaults for option
//! sets whose raw value is an integer, such as the Objective-C options the
//! Clang importer turns into option sets (`NSKeyValueObservingOptions`,
//! `NSPointerFunctionsOptions`).
//!
//! An imported option set's conformances, which the app image synthesizes,
//! name these generic defaults and the protocols' dispatch thunks. The real
//! implementations reach the raw value through `FixedWidthInteger`'s
//! witnesses; here the value is the option set's own bytes, as wide as its
//! metadata says, and the operations are the bitwise ones the defaults
//! amount to.
//!
//! Generic parameters follow the formal arguments: `Self`'s metadata, then
//! its witness tables. `self` is passed indirectly in x20 (in-out for
//! mutating members), other `Self` values indirectly, and `Self` results
//! through x8.

use super::{Outcome, SwiftCall, SwiftData, SwiftHost, SwiftState};

/// `UInt: FixedWidthInteger`, which the synthesized conformances pass to
/// the defaults as a conditional requirement. The defaults here don't use
/// its witnesses, which report the gap if anything calls them.
const UINT_FIXED_WIDTH: &str = "_$sSus17FixedWidthIntegersMc";
const FIXED_WIDTH_PROTOCOL: &str = "_$ss17FixedWidthIntegerMp";
const UNSUPPORTED_WITNESS: &str = "$ycode_option_set_unsupported_witness";
const WITNESS_WORDS: u64 = 64;

const INIT_EMPTY: &str = "_$ss9OptionSetPss17FixedWidthInteger8RawValueRpzrlExycfC";
const FORM_UNION: &str = "_$ss9OptionSetPss17FixedWidthInteger8RawValueRpzrlE9formUnionyyxF";
const FORM_INTERSECTION: &str =
    "_$ss9OptionSetPss17FixedWidthInteger8RawValueRpzrlE16formIntersectionyyxF";
const FORM_SYMMETRIC_DIFFERENCE: &str =
    "_$ss9OptionSetPss17FixedWidthInteger8RawValueRpzrlE23formSymmetricDifferenceyyxF";
const UNION: &str = "_$ss9OptionSetPsE5unionyxxF";
const INTERSECTION: &str = "_$ss9OptionSetPsE12intersectionyxxF";
const SYMMETRIC_DIFFERENCE: &str = "_$ss9OptionSetPsE19symmetricDifferenceyxxF";
const CONTAINS: &str = "_$ss9OptionSetPs7ElementQzRszrlE8containsySbxF";
const REMOVE: &str = "_$ss9OptionSetPs7ElementQzRszrlE6removeyxSgxF";
const UPDATE: &str = "_$ss9OptionSetPs7ElementQzRszrlE6update4withxSgx_tF";
const INSERT: &str =
    "_$ss9OptionSetPs7ElementQzRszrlE6insertySb8inserted_x17memberAfterInserttxF";
const IS_DISJOINT: &str = "_$ss10SetAlgebraPsE10isDisjoint4withSbx_tF";
const IS_SUPERSET: &str = "_$ss10SetAlgebraPsE10isSuperset2ofSbx_tF";
const IS_SUBSET: &str = "_$ss10SetAlgebraPsE8isSubset2ofSbx_tF";
const SUBTRACTING: &str = "_$ss10SetAlgebraPsE11subtractingyxxF";
const SUBTRACT: &str = "_$ss10SetAlgebraPsE8subtractyyxF";
const IS_EMPTY: &str = "_$ss10SetAlgebraPsE7isEmptySbvg";
/// Dispatch thunks the app's generic code calls.
const CONTAINS_THUNK: &str = "_$ss10SetAlgebraP8containsySb7ElementQzFTj";
const RAW_VALUE_INIT_THUNK: &str = "_$ss9OptionSetP8rawValuex03RawD0Qz_tcfCTj";
/// `RawRepresentable.rawValue`'s dispatch thunk, which calls the witness.
const RAW_VALUE_THUNK: &str = "_$sSY8rawValue03RawB0QzvgTj";
/// `BinaryInteger`'s `|`, `&`, and `^`, on a raw value whose integer table
/// the stubbed `FixedWidthInteger` conformance stands in for.
const OR_THUNK: &str = "_$sSz1ooiyxx_xtFZTj";
const AND_THUNK: &str = "_$sSz1aoiyxx_xtFZTj";
const XOR_THUNK: &str = "_$sSz1xoiyxx_xtFZTj";

const MEMBERS: [&str; 24] = [
    RAW_VALUE_THUNK,
    OR_THUNK,
    AND_THUNK,
    XOR_THUNK,
    INIT_EMPTY,
    FORM_UNION,
    FORM_INTERSECTION,
    FORM_SYMMETRIC_DIFFERENCE,
    UNION,
    INTERSECTION,
    SYMMETRIC_DIFFERENCE,
    CONTAINS,
    REMOVE,
    UPDATE,
    INSERT,
    IS_DISJOINT,
    IS_SUPERSET,
    IS_SUBSET,
    SUBTRACTING,
    SUBTRACT,
    IS_EMPTY,
    CONTAINS_THUNK,
    RAW_VALUE_INIT_THUNK,
    UNSUPPORTED_WITNESS,
];

#[derive(Default)]
pub struct State;

pub fn install(_state: &mut SwiftState, data: &mut SwiftData) {
    let module = data
        .existing(super::strings::SWIFT_MODULE)
        .expect("the strings group installs the Swift module first");
    let protocol = data.symbol(FIXED_WIDTH_PROTOCOL, 24);
    let name = data.c_string(b"FixedWidthInteger");
    // A protocol context descriptor with no requirements Ycode dispatches.
    data.set_u32(protocol, 0x0003_0043);
    data.set_relative(protocol + 4, module);
    data.set_relative(protocol + 8, name);
    let table = data.anonymous(8 * WITNESS_WORDS as usize);
    let conformance = data.symbol(UINT_FIXED_WIDTH, 16);
    data.set_relative(conformance, protocol);
    if let Some(uint) = data.existing("_$sSuMn") {
        data.set_relative(conformance + 4, uint);
    }
    data.set_relative(conformance + 8, table);
    data.set_u64(table, conformance);
    let unsupported = data.stub(UNSUPPORTED_WITNESS);
    for index in 1..WITNESS_WORDS {
        data.set_u64(table + 8 * index, unsupported);
    }
}

/// The byte size of `Self`, from its value witness table; option sets of
/// 1-, 2-, 4-, and 8-byte raw values.
fn width(host: &dyn SwiftHost, metadata: u64) -> Result<usize, String> {
    let table = host.read_u64(metadata.wrapping_sub(8))?;
    let size = host.read_u64(table + 64)? as usize;
    if matches!(size, 1 | 2 | 4 | 8) {
        Ok(size)
    } else {
        Err(format!("Option set operations need an integer raw value, not {size} bytes."))
    }
}

fn read(host: &dyn SwiftHost, address: u64, size: usize) -> Result<u64, String> {
    let bytes = host
        .read(address, size)
        .ok_or_else(|| format!("Option set value outside mapped memory at {address:#x}."))?;
    let mut word = [0_u8; 8];
    word[..size].copy_from_slice(&bytes);
    Ok(u64::from_le_bytes(word))
}

fn write(host: &mut dyn SwiftHost, address: u64, size: usize, value: u64) -> Result<(), String> {
    host.write(address, &value.to_le_bytes()[..size])
}

/// Writes an `Optional<Self>`: the value, then the tag byte (integers have
/// no spare bits), 0 for `some`.
fn write_optional(
    host: &mut dyn SwiftHost,
    address: u64,
    size: usize,
    value: Option<u64>,
) -> Result<(), String> {
    write(host, address, size, value.unwrap_or(0))?;
    host.write(address + size as u64, &[u8::from(value.is_none())])
}

pub fn call(_state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Option<Result<Outcome, String>> {
    if !MEMBERS.contains(&call.name) {
        return None;
    }
    if call.name == RAW_VALUE_THUNK {
        // (Self, RawRepresentable table), self in x20, result through x8:
        // the getter is the table's third requirement, after the RawValue
        // associated type and init(rawValue:).
        return Some((|| {
            let witness = call.host.read_u64(call.x[1] + 8 * 3)?;
            let mut args = [0_u64; 8];
            args.copy_from_slice(&call.x[..8]);
            Ok(Outcome::Call {
                target: witness,
                args: args.to_vec(),
                context: Some(call.x[20]),
                resume: returned,
                data: Vec::new(),
            })
        })());
    }
    Some(run(call).map(|()| Outcome::Return))
}

fn returned(_: &mut SwiftState, _: &mut SwiftCall<'_>, _: &[u64]) -> Result<Outcome, String> {
    Ok(Outcome::Return)
}

fn run(call: &mut SwiftCall<'_>) -> Result<(), String> {
    let x = *call.x;
    let host = &mut *call.host;
    match call.name {
        UNSUPPORTED_WITNESS => Err(
            "The simulator's option sets don't support this FixedWidthInteger requirement.".into(),
        ),
        OR_THUNK | AND_THUNK | XOR_THUNK => {
            // (lhs and rhs indirect in x0 and x1, Self, BinaryInteger) → x8.
            let size = width(host, x[2])?;
            let (lhs, rhs) = (read(host, x[0], size)?, read(host, x[1], size)?);
            let result = match call.name {
                OR_THUNK => lhs | rhs,
                AND_THUNK => lhs & rhs,
                _ => lhs ^ rhs,
            };
            write(host, x[8], size, result)
        }
        INIT_EMPTY => {
            // (Self, OptionSet, FixedWidthInteger) → x8.
            let size = width(host, x[0])?;
            write(host, x[8], size, 0)
        }
        RAW_VALUE_INIT_THUNK => {
            // (raw value indirect in x0, Self, OptionSet) → x8.
            let size = width(host, x[1])?;
            let raw = read(host, x[0], size)?;
            write(host, x[8], size, raw)
        }
        FORM_UNION | FORM_INTERSECTION | FORM_SYMMETRIC_DIFFERENCE | SUBTRACT => {
            // (other indirect in x0, Self, …), self in-out in x20.
            let size = width(host, x[1])?;
            let (this, other) = (read(host, x[20], size)?, read(host, x[0], size)?);
            let result = match call.name {
                FORM_UNION => this | other,
                FORM_INTERSECTION => this & other,
                FORM_SYMMETRIC_DIFFERENCE => this ^ other,
                _ => this & !other,
            };
            write(host, x[20], size, result)
        }
        UNION | INTERSECTION | SYMMETRIC_DIFFERENCE | SUBTRACTING => {
            // (other indirect in x0, Self, …), self in x20 → x8.
            let size = width(host, x[1])?;
            let (this, other) = (read(host, x[20], size)?, read(host, x[0], size)?);
            let result = match call.name {
                UNION => this | other,
                INTERSECTION => this & other,
                SYMMETRIC_DIFFERENCE => this ^ other,
                _ => this & !other,
            };
            write(host, x[8], size, result)
        }
        CONTAINS | CONTAINS_THUNK | IS_DISJOINT | IS_SUPERSET | IS_SUBSET => {
            // (member or other indirect in x0, Self, …), self in x20 → w0.
            let size = width(host, x[1])?;
            let (this, other) = (read(host, x[20], size)?, read(host, x[0], size)?);
            call.x[0] = u64::from(match call.name {
                IS_DISJOINT => this & other == 0,
                IS_SUBSET => this & other == this,
                _ => this & other == other,
            });
            Ok(())
        }
        IS_EMPTY => {
            // (Self, SetAlgebra), self in x20.
            let size = width(host, x[0])?;
            call.x[0] = u64::from(read(host, x[20], size)? == 0);
            Ok(())
        }
        REMOVE | UPDATE => {
            // (member indirect in x0, Self, OptionSet), self in-out in x20 →
            // Optional<Self> in x8.
            let size = width(host, x[1])?;
            let (this, member) = (read(host, x[20], size)?, read(host, x[0], size)?);
            let common = this & member;
            if call.name == REMOVE {
                write(host, x[20], size, this & !member)?;
            } else {
                write(host, x[20], size, this | member)?;
            }
            write_optional(host, x[8], size, (common != 0).then_some(common))
        }
        INSERT => {
            // (member indirect in x0, Self, OptionSet), self in-out in x20:
            // `inserted` in w0 and `memberAfterInsert` through x8.
            let size = width(host, x[1])?;
            let (this, member) = (read(host, x[20], size)?, read(host, x[0], size)?);
            let inserted = this & member != member;
            write(host, x[20], size, this | member)?;
            write(host, x[8], size, if inserted { member } else { this & member })?;
            call.x[0] = u64::from(inserted);
            Ok(())
        }
        _ => Err(format!("Unhandled option set function {}.", call.name)),
    }
}
