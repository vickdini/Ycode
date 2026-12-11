//! Generic conversions from the standard library's fixed-width integers:
//! `Double.init<Source: BinaryInteger>(_:)`, with `BinaryInteger` conformances
//! for the integer types.
//!
//! The conversion runs in the host, which recognizes the source type by its
//! metadata, so the conformances only need to exist for
//! `swift_getWitnessTable`: their witness tables hold an unsupported stub.

use super::{Outcome, SwiftCall, SwiftData, SwiftState, collections};

const BINARY_INTEGER: &str = "_$sSzMp";
const DOUBLE_FROM_INTEGER: &str = "_$sSdySdxcSzRzlufC";
const WITNESS: &str = "_ycode$sSzWP.unsupported";

/// (metadata, conformance, nominal type descriptor, byte width, signed).
const INTEGERS: [(&str, &str, &str, u64, bool); 4] = [
    ("_$sSiN", "_$sSiSzsMc", "_$sSiMn", 8, true),
    ("_$sSuN", "_$sSuSzsMc", "_$sSuMn", 8, false),
    ("_$ss5Int64VN", "_$ss5Int64VSzsMc", "_$ss5Int64VMn", 8, true),
    ("_$ss5Int32VN", "_$ss5Int32VSzsMc", "_$ss5Int32VMn", 4, true),
];
/// `BinaryInteger` requirements the table reserves room for.
const WITNESS_SLOTS: u64 = 40;

pub fn install(_state: &mut SwiftState, data: &mut SwiftData) {
    let module = collections::swift_module(data);
    let protocol = match data.existing(BINARY_INTEGER) {
        Some(protocol) => protocol,
        None => collections::protocol(data, BINARY_INTEGER, module, b"BinaryInteger", None, &[], &[]),
    };
    let unsupported = data.stub(WITNESS);
    for (_, conformance, descriptor, _, _) in INTEGERS {
        let Some(descriptor) = data.existing(descriptor) else {
            continue;
        };
        if data.existing(conformance).is_some() {
            continue;
        }
        let table = data.anonymous(8 * (WITNESS_SLOTS as usize + 1));
        for slot in 1..=WITNESS_SLOTS {
            data.set_u64(table + 8 * slot, unsupported);
        }
        collections::conformance(data, conformance, protocol, descriptor, table);
    }
}

pub fn call(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Option<Result<Outcome, String>> {
    match call.name {
        DOUBLE_FROM_INTEGER => Some(double_from_integer(state, call)),
        WITNESS => Some(Err(
            "Swift BinaryInteger witnesses of the standard integers are only available through host functions."
                .into(),
        )),
        _ => None,
    }
}

/// `Double.init<Source: BinaryInteger>(_:)`: x0 the value's address, x1 its type.
/// Returns d0.
fn double_from_integer(state: &SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [value, metadata] = [call.x[0], call.x[1]];
    let Some(&(_, _, _, width, signed)) = INTEGERS
        .iter()
        .find(|(symbol, ..)| state.data_symbol(symbol) == Some(metadata))
    else {
        return Err(format!(
            "Double(_:) from a BinaryInteger supports only Int, UInt, Int64 and Int32 (got metadata {metadata:#x})."
        ));
    };
    let bytes = call
        .host
        .read(value, width as usize)
        .ok_or_else(|| format!("Swift integer outside mapped memory at {value:#x}."))?;
    let mut word = [0; 8];
    word[..width as usize].copy_from_slice(&bytes[..width as usize]);
    let raw = u64::from_le_bytes(word);
    let number = match (width, signed) {
        (4, true) => f64::from(raw as u32 as i32),
        (_, true) => raw as i64 as f64,
        _ => raw as f64,
    };
    call.v[0] = [0; 16];
    call.v[0][..8].copy_from_slice(&number.to_le_bytes());
    Ok(Outcome::Return)
}
