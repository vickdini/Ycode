//! C variadic arguments from Swift: `CVarArg`, `UnsafePointer<Pointee>`, `Int8`,
//! and `getVaList(_:)`.
//!
//! Flutter 3.50's Swift logger hands each line to `vsyslog` as
//! `withVaList([pointer]) { vsyslog(priority, "%s", $0) }`, compiled down to an
//! array of `any CVarArg` built on the stack and a call to `getVaList`. On
//! Darwin arm64 a `va_list` is a pointer to the arguments in consecutive
//! 8-byte slots, which is what `getVaList` returns here.
//!
//! - `UnsafePointer<Pointee>` metadata is generic struct metadata with Pointee
//!   at +16 over pointer-sized POD value witnesses.
//! - `CVarArg` has one requirement, `_cVarArgEncoding: [Int]`, and the
//!   `UnsafePointer: CVarArg` conformance's witness returns the address.
//! - `getVaList` encodes the elements whose conformance the host installed
//!   (the pointer, and `Int`-sized integers by their metadata).
//! - Foundation's Swift `NSLog(_:_:)` takes the format as a String and the
//!   arguments as `[any CVarArg]`; it prints like Objective-C's `NSLog`, with
//!   `%@` and `%s` taking String arguments and other conversions left as written.

use std::collections::HashMap;

use super::{Outcome, SwiftCall, SwiftData, SwiftHost, SwiftState, abi};

const POINTER_ACCESSOR: &str = "_$sSPMa";
const POINTER_DESCRIPTOR: &str = "_$sSPMn";
const CVARARG_PROTOCOL: &str = "_$ss7CVarArgMp";
const CVARARG_ENCODING_REQUIREMENT: &str = "_$ss7CVarArgP16_cVarArgEncodingSaySiGvgTq";
const POINTER_CONFORMANCE: &str = "_$sSPyxGs7CVarArgsMc";
const POINTER_WITNESS_TABLE: &str = "_$sSPyxGs7CVarArgsWP";
const POINTER_ENCODING: &str = "_$sSPyxGs7CVarArgs16_cVarArgEncodingSaySiGvgTW";
const GET_VA_LIST: &str = "_$ss9getVaListys03CVaC7PointerVSays7CVarArg_pGF";
const NSLOG: &str = "_$s10Foundation5NSLogyySS_s7CVarArg_pdtF";
/// Foundation's `String: CVarArg`, whose arguments only `NSLog` reads.
const STRING_CONFORMANCE: &str = "_$sSSs7CVarArg10FoundationMc";
const STRING_ENCODING: &str = "_ycode$sSSs7CVarArg10FoundationWP.unsupported";
/// `Int8` type metadata.
pub const INT8_METADATA: &str = "_$ss4Int8VN";
const INT8_DESCRIPTOR: &str = "_$ss4Int8VMn";
const INT8_ACCESSOR: &str = "_$ss4Int8VMa";

/// Generic struct, unique; non-generic struct, unique.
const GENERIC_STRUCT_FLAGS: u32 = 0x51 | 0x80;
const STRUCT_FLAGS: u32 = 0x51;
/// Protocol, unique, resilient, not class-bound.
const PROTOCOL_FLAGS: u32 = 0x0003_0043;
/// `ProtocolRequirementFlags`: instance getter.
const REQUIREMENT_INSTANCE_GETTER: u32 = 0x13;
const KIND_STRUCT: u64 = 0x200;
const VWT_SIZE: usize = 88;
/// An existential `any CVarArg`: a three-word buffer, the metadata, the table.
const EXISTENTIAL_STRIDE: u64 = 40;

#[derive(Default)]
pub struct State {
    pointer_vwt: u64,
    pointer_descriptor: u64,
    pointer_table: u64,
    /// `UnsafePointer<Pointee>` metadata by Pointee.
    pointers: HashMap<u64, u64>,
}

pub fn install(state: &mut SwiftState, data: &mut SwiftData) {
    let module = data.existing("_$ssMXM").unwrap_or_else(|| {
        let module = data.anonymous(12);
        let name = data.c_string(b"Swift");
        data.set_relative(module + 8, name);
        module
    });
    let pod = super::collections::POD_WITNESSES;
    let vwt = |data: &mut SwiftData, size: u64, align_mask: u32| {
        let vwt = data.anonymous(VWT_SIZE);
        for (index, name) in pod.into_iter().enumerate() {
            let stub = data.stub(name);
            data.set_u64(vwt + 8 * index as u64, stub);
        }
        data.set_u64(vwt + 64, size);
        data.set_u64(vwt + 72, size);
        data.set_u32(vwt + 80, align_mask);
        vwt
    };

    // Int8: a one-byte POD struct.
    let int8_vwt = vwt(data, 1, 0);
    let int8_descriptor = data.symbol(INT8_DESCRIPTOR, 28);
    data.set_u32(int8_descriptor, STRUCT_FLAGS);
    data.set_relative(int8_descriptor + 4, module);
    let name = data.c_string(b"Int8");
    data.set_relative(int8_descriptor + 8, name);
    let accessor = data.stub(INT8_ACCESSOR);
    data.set_relative(int8_descriptor + 12, accessor);
    data.set_u32(int8_descriptor + 20, 1);
    data.set_u32(int8_descriptor + 24, 2);
    let prefix = data.anonymous(16);
    let int8 = data.symbol(INT8_METADATA, 24);
    debug_assert_eq!(int8, prefix + 16);
    data.set_u64(int8 - 8, int8_vwt);
    data.set_u64(int8, KIND_STRUCT);
    data.set_u64(int8 + 8, int8_descriptor);

    // UnsafePointer<Pointee>: a generic struct with one key parameter.
    let pointer_vwt = vwt(data, 8, 7);
    let descriptor = data.symbol(POINTER_DESCRIPTOR, 48);
    data.set_u32(descriptor, GENERIC_STRUCT_FLAGS);
    data.set_relative(descriptor + 4, module);
    let name = data.c_string(b"UnsafePointer");
    data.set_relative(descriptor + 8, name);
    let accessor = data.stub(POINTER_ACCESSOR);
    data.set_relative(descriptor + 12, accessor);
    state.casts.register_stub(POINTER_ACCESSOR, accessor);
    data.set_u32(descriptor + 20, 1);
    data.set_u32(descriptor + 24, 3);
    let cache = data.anonymous(16 * 8);
    data.set_relative(descriptor + 28, cache);
    data.set_u32(descriptor + 36, 1);
    data.set_u32(descriptor + 40, 1);
    data.set_bytes(descriptor + 44, &[0x80]);

    // protocol CVarArg { var _cVarArgEncoding: [Int] { get } }
    let protocol = data.symbol(CVARARG_PROTOCOL, 32);
    data.set_u32(protocol, PROTOCOL_FLAGS);
    data.set_relative(protocol + 4, module);
    let name = data.c_string(b"CVarArg");
    data.set_relative(protocol + 8, name);
    data.set_u32(protocol + 16, 1);
    data.set_u32(protocol + 24, REQUIREMENT_INSTANCE_GETTER);
    data.alias(CVARARG_ENCODING_REQUIREMENT, protocol + 24);

    // UnsafePointer: CVarArg, with a complete witness table.
    let table = data.symbol(POINTER_WITNESS_TABLE, 16);
    let conformance = data.symbol(POINTER_CONFORMANCE, 16);
    data.set_relative(conformance, protocol);
    data.set_relative(conformance + 4, descriptor);
    data.set_relative(conformance + 8, table);
    data.set_u64(table, conformance);
    let encoding = data.stub(POINTER_ENCODING);
    data.set_u64(table + 8, encoding);
    data.stub(GET_VA_LIST);

    if let Some(string_descriptor) = data.existing("_$sSSMn") {
        let table = data.anonymous(16);
        let conformance = data.symbol(STRING_CONFORMANCE, 16);
        data.set_relative(conformance, protocol);
        data.set_relative(conformance + 4, string_descriptor);
        data.set_relative(conformance + 8, table);
        data.set_u64(table, conformance);
        let encoding = data.stub(STRING_ENCODING);
        data.set_u64(table + 8, encoding);
    }

    state.varargs = State {
        pointer_vwt,
        pointer_descriptor: descriptor,
        pointer_table: table,
        pointers: HashMap::new(),
    };
}

pub fn call(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Option<Result<Outcome, String>> {
    Some(match call.name {
        INT8_ACCESSOR => {
            call.x[0] = state.data_symbol(INT8_METADATA).unwrap_or(0);
            call.x[1] = 0;
            Ok(Outcome::Return)
        }
        // (request, Pointee)
        POINTER_ACCESSOR => pointer_metadata(state, call.host, call.x[1]).map(|metadata| {
            [call.x[0], call.x[1]] = [metadata, 0];
            Outcome::Return
        }),
        // `self` by address in x20.
        POINTER_ENCODING => (|| {
            let address = call.host.read_u64(call.x[20])?;
            let storage = super::collections::native_storage_metadata(state);
            call.x[0] = abi::alloc_array(call.host, storage, 8, 1, &address.to_le_bytes())?;
            Ok(Outcome::Return)
        })(),
        GET_VA_LIST => get_va_list(state, call),
        NSLOG => ns_log(state, call),
        STRING_ENCODING => Err("A String's C variadic encoding is only available to NSLog.".into()),
        _ => return None,
    })
}

/// `NSLog(_ format: String, _ args: CVarArg...)`: x0 and x1 the format, x2
/// the arguments. Prints when the app's console output is on, as the
/// Objective-C `NSLog` does.
fn ns_log(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    if !crate::simulator_console::enabled() {
        return Ok(Outcome::Return);
    }
    let format = abi::read_string(call.host, [call.x[0], call.x[1]])?;
    let string = state.data_symbol(super::strings::STRING_METADATA);
    let mut strings = Vec::new();
    let buffer = call.x[2];
    if buffer >= 0x1000 {
        let count = call.host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET)?.min(64);
        for index in 0..count {
            let element = buffer + abi::ARRAY_ELEMENTS_OFFSET + index * EXISTENTIAL_STRIDE;
            let metadata = call.host.read_u64(element + 24)?;
            strings.push(if Some(metadata) == string {
                Some(abi::read_string(call.host, [call.host.read_u64(element)?, call.host.read_u64(element + 8)?])?)
            } else {
                None
            });
        }
    }
    crate::simulator_console::line(&String::from_utf8_lossy(&substitute(&format, &strings)));
    Ok(Outcome::Return)
}

/// Replaces `%@` and `%s` with the String arguments in order, and `%%` with `%`.
fn substitute(format: &[u8], strings: &[Option<Vec<u8>>]) -> Vec<u8> {
    let mut out = Vec::with_capacity(format.len());
    let mut next = strings.iter();
    let mut index = 0;
    while index < format.len() {
        match (format[index], format.get(index + 1)) {
            (b'%', Some(b'%')) => {
                out.push(b'%');
                index += 2;
            }
            (b'%', Some(&kind @ (b'@' | b's'))) => {
                match next.next() {
                    Some(Some(text)) => out.extend_from_slice(text),
                    _ => out.extend_from_slice(&[b'%', kind]),
                }
                index += 2;
            }
            (byte, _) => {
                out.push(byte);
                index += 1;
            }
        }
    }
    out
}

/// `UnsafePointer<Pointee>` metadata, unique per Pointee.
pub fn pointer_metadata(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    pointee: u64,
) -> Result<u64, String> {
    if let Some(&metadata) = state.varargs.pointers.get(&pointee) {
        return Ok(metadata);
    }
    let block = host.alloc(40)?;
    let metadata = block + 8;
    host.write_u64(block, state.varargs.pointer_vwt)?;
    host.write_u64(metadata, KIND_STRUCT)?;
    host.write_u64(metadata + 8, state.varargs.pointer_descriptor)?;
    host.write_u64(metadata + 16, pointee)?;
    // Field offset vector: `_rawValue` at offset 0.
    host.write(metadata + 24, &0_u32.to_le_bytes())?;
    state.varargs.pointers.insert(pointee, metadata);
    Ok(metadata)
}

/// `getVaList(_: [CVarArg]) -> CVaListPointer`: x0 the array buffer. Each
/// argument takes one 8-byte slot of the returned list, which lives as long as
/// the app.
fn get_va_list(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let buffer = call.x[0];
    let host = &mut *call.host;
    let count = host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET)?;
    if count > 64 {
        return Err(format!("getVaList received {count} arguments."));
    }
    let int_types: Vec<u64> = ["_$sSiN", "_$sSuN", super::strings::INT64_METADATA]
        .into_iter()
        .filter_map(|symbol| state.data_symbol(symbol))
        .collect();
    let mut slots = Vec::with_capacity(8 * count as usize);
    for index in 0..count {
        let element = buffer + abi::ARRAY_ELEMENTS_OFFSET + index * EXISTENTIAL_STRIDE;
        let metadata = host.read_u64(element + 24)?;
        let table = host.read_u64(element + 32)?;
        let word = if table == state.varargs.pointer_table || int_types.contains(&metadata) {
            // Inline in the existential buffer.
            host.read_u64(element)?
        } else {
            return Err(format!(
                "getVaList received an argument of unsupported type metadata {metadata:#x}."
            ));
        };
        slots.extend_from_slice(&word.to_le_bytes());
    }
    let list = host.alloc(slots.len().max(8))?;
    host.write(list, &slots)?;
    call.x[0] = list;
    Ok(Outcome::Return)
}

#[cfg(test)]
mod tests {
    use super::substitute;

    #[test]
    fn ns_log_substitutes_string_arguments() {
        let strings = [Some(b"stack".to_vec()), None];
        assert_eq!(substitute(b"%@ at 100%% %d %@", &strings), b"stack at 100% %d %@");
        assert_eq!(substitute(b"plain", &[]), b"plain");
    }
}
