//! `String(describing:)` and `DefaultStringInterpolation.appendInterpolation<T>(_:)`.
//!
//! Like the standard library's `_print_unlocked`, a value prints as itself when it
//! is a String, through `-description` when it is an Objective-C object, and through
//! its `CustomStringConvertible` conformance otherwise. Conformances come from the
//! images' records or the host's standard library records, through
//! `swift_conformsToProtocol`. Standard scalars print directly, as their
//! `description` would. A pure Swift class without a conformance prints its
//! qualified name; other values would need reflection, which the simulator lacks.
//! A Swift error box describes the value inside it.

use super::*;

pub(super) const DESCRIBING: &str = "_$sSS10describingSSx_tclufC";
const CUSTOM_STRING_CONVERTIBLE: &str = "_$ss23CustomStringConvertibleMp";
const CONFORMS_TO_PROTOCOL: &str = "_swift_conformsToProtocol";

/// What happens to the text: `[mode, x20, owned value, its metadata]`. Appending
/// writes to the String at the saved x20; returning puts it in x0/x1 after
/// destroying the value `String(describing:)` consumed.
const APPEND: u64 = 0;
const RETURN: u64 = 1;
const VWT_NON_POD: u32 = 0x1_0000;

/// `appendInterpolation<T>(_:)`: x0 the value, x1 T, x20 the interpolation.
pub(super) fn append_any(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
) -> Result<Outcome, String> {
    let [value, metadata] = [call.x[0], call.x[1]];
    start(state, call, value, metadata, [APPEND, call.x[20], 0, 0])
}

/// `String(describing:)`: x0 the value it consumes, x1 its type.
pub(super) fn describing(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
) -> Result<Outcome, String> {
    let [value, metadata] = [call.x[0], call.x[1]];
    start(
        state,
        call,
        value,
        metadata,
        [RETURN, call.x[20], value, metadata],
    )
}

/// The Error existential case of [`describe`]: the box's value is described by
/// [`start`] before `describe` runs, so one reaching here is unsupported.
pub(super) fn describe_error(
    _: &State,
    _: &dyn SwiftHost,
    _: u64,
    _: usize,
) -> Result<Described, String> {
    Err(unsupported_description(b"Swift.Error"))
}

/// The value inside a Swift error box held by an `any Error` (or an Any holding
/// one), or the value itself.
fn unwrap_error(
    state: &SwiftState,
    host: &dyn SwiftHost,
    mut value: u64,
    mut metadata: u64,
) -> Result<(u64, u64), String> {
    use super::super::casts::{SWIFT_ERROR_HEADER, SWIFT_ERROR_TYPE};
    for _ in 0..8 {
        if host.read_u64(metadata)? != KIND_EXISTENTIAL {
            break;
        }
        let flags = read_u32(host, metadata + 8)?;
        if flags & 0x8000_0000 != 0 && (flags >> 24) & 0x3f != 1 {
            // An opaque existential: look through it for an error inside.
            let dynamic = host.read_u64(value + 24)?;
            let value_flags = read_u32(host, host.read_u64(dynamic - 8)? + VWT_FLAGS_OFFSET)?;
            value = if value_flags & VWT_NON_INLINE != 0 {
                let align_mask = u64::from(value_flags & 0xff);
                host.read_u64(value)? + ((abi::HEAP_OBJECT_HEADER + align_mask) & !align_mask)
            } else {
                value
            };
            metadata = dynamic;
            continue;
        }
        if (flags >> 24) & 0x3f != 1 {
            break;
        }
        let object = host.read_u64(value)?;
        if object == 0 || host.read_u64(object)? != state.casts.swift_error_class {
            break;
        }
        let inner = host.read_u64(object + SWIFT_ERROR_TYPE)?;
        let align_mask =
            u64::from(read_u32(host, host.read_u64(inner - 8)? + VWT_FLAGS_OFFSET)? & 0xff);
        value = object + ((SWIFT_ERROR_HEADER + align_mask) & !align_mask);
        metadata = inner;
    }
    Ok((value, metadata))
}

fn start(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    value: u64,
    metadata: u64,
    mode: [u64; 4],
) -> Result<Outcome, String> {
    let (value, metadata) = unwrap_error(state, &*call.host, value, metadata)?;
    match describe(&state.strings, call.host, value, metadata, 0)? {
        Described::Text(text) => deliver(state, call, &text, &mode),
        Described::Object(object) => Ok(Outcome::Call {
            target: state.strings.msg_send,
            args: vec![object, state.strings.sel_description],
            context: None,
            resume: object_described,
            data: mode.to_vec(),
        }),
        Described::Conforming {
            value,
            metadata,
            fallback,
        } => {
            let protocol = state
                .data_symbol(CUSTOM_STRING_CONVERTIBLE)
                .ok_or("CustomStringConvertible is not installed.")?;
            let conforms = state
                .stub_address(CONFORMS_TO_PROTOCOL)
                .ok_or("swift_conformsToProtocol has no stub.")?;
            let fallback = match fallback {
                Some(text) => abi::make_string(call.host, &text)?,
                None => [0, 0],
            };
            let mut data = mode.to_vec();
            data.extend([value, metadata, fallback[0], fallback[1]]);
            Ok(Outcome::Call {
                target: conforms,
                args: vec![metadata, protocol],
                context: None,
                resume: conformance_found,
                data,
            })
        }
    }
}

/// `swift_conformsToProtocol` returned the `CustomStringConvertible` table or null.
fn conformance_found(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let (mode, rest) = data.split_at(4);
    let [value, metadata, low, high] = rest[..] else {
        return Err("Corrupt String(describing:) continuation.".into());
    };
    let table = call.x[0];
    if table == 0 {
        if high == 0 && low == 0 {
            let name = type_name(&*call.host, metadata, true).unwrap_or_default();
            return Err(unsupported_description(&name));
        }
        let text = abi::read_string(&*call.host, [low, high])?;
        return deliver(state, call, &text, mode);
    }
    // Witness convention: self indirectly in x20, then Self and the table.
    Ok(Outcome::Call {
        target: call.host.read_u64(table + 8)?,
        args: vec![metadata, table],
        context: Some(value),
        resume: description_returned,
        data: mode.to_vec(),
    })
}

fn description_returned(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let text = abi::read_string(&*call.host, [call.x[0], call.x[1]])?;
    deliver(state, call, &text, data)
}

/// `-description` returned an NSString; ask it for its UTF-8 bytes.
fn object_described(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    if call.x[0] == 0 {
        return Err("Objective-C -description returned nil in String(describing:).".into());
    }
    Ok(Outcome::Call {
        target: state.strings.msg_send,
        args: vec![call.x[0], state.strings.sel_utf8_string],
        context: None,
        resume: object_utf8,
        data: data.to_vec(),
    })
}

fn object_utf8(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let text = match call.x[0] {
        0 => return Err("Objective-C -UTF8String returned NULL in String(describing:).".into()),
        address => call.host.read_c_string(address)?,
    };
    deliver(state, call, &text, data)
}

/// Appends or returns the text, restoring the caller's x20.
fn deliver(
    _: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    text: &[u8],
    mode: &[u64],
) -> Result<Outcome, String> {
    let [kind, saved, value, metadata] = mode[..4] else {
        return Err("Corrupt String(describing:) continuation.".into());
    };
    call.x[20] = saved;
    if kind == APPEND {
        append_bytes(call.host, saved, text)?;
        return Ok(Outcome::Return);
    }
    let string = abi::make_string(call.host, text)?;
    [call.x[0], call.x[1]] = string;
    let vwt = call.host.read_u64(metadata - 8)?;
    if read_u32(&*call.host, vwt + VWT_FLAGS_OFFSET)? & VWT_NON_POD == 0 {
        return Ok(Outcome::Return);
    }
    // String(describing:) consumed the value.
    Ok(Outcome::Call {
        target: call.host.read_u64(vwt + 8)?,
        args: vec![value, metadata],
        context: None,
        resume: |_, call, data| {
            [call.x[0], call.x[1], call.x[20]] = [data[0], data[1], data[2]];
            Ok(Outcome::Return)
        },
        data: vec![string[0], string[1], saved],
    })
}

#[cfg(test)]
mod tests {
    use super::super::super::test_support::*;
    use super::*;

    #[test]
    fn describing_uses_custom_string_convertible_conformances() {
        let (mut state, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        let int = state.data_symbol(INT_METADATA).unwrap();
        let boolean = state.data_symbol(BOOL_METADATA).unwrap();
        let double = state.data_symbol(DOUBLE_METADATA).unwrap();
        let value = host.alloc(16).unwrap();
        for (metadata, bytes, expected) in [
            (int, 42_i64.to_le_bytes().to_vec(), "42"),
            (boolean, vec![1], "true"),
            (double, 2.5_f64.to_le_bytes().to_vec(), "2.5"),
        ] {
            host.write(value, &bytes).unwrap();
            let mut x = [0; 32];
            [x[0], x[1], x[20]] = [value, metadata, 0x77];
            run_guest(&mut state, &mut host, DESCRIBING, &mut x, &mut |_, _, _| {}).unwrap();
            assert_eq!(
                abi::read_string(&host, [x[0], x[1]]).unwrap(),
                expected.as_bytes()
            );
            assert_eq!(x[20], 0x77, "x20 is preserved");
        }

        // Bool's CustomStringConvertible witness, as interpolation calls it.
        let table = state
            .data_symbol("_$sSbs23CustomStringConvertiblesWP")
            .unwrap();
        let target = host.alloc(16).unwrap();
        let [low, high] = abi::make_string(&mut host, b"ready=").unwrap();
        host.write_u64(target, low).unwrap();
        host.write_u64(target + 8, high).unwrap();
        host.write(value, &[1]).unwrap();
        let mut x = [0; 32];
        [x[0], x[1], x[2], x[20]] = [value, boolean, table, target];
        run_guest(
            &mut state,
            &mut host,
            APPEND_DESCRIBABLE,
            &mut x,
            &mut |_, _, _| {},
        )
        .unwrap();
        assert_eq!(load_string(&host, target).unwrap(), b"ready=true");

        // [Int] has the host's CustomStringConvertible conformance.
        let array =
            super::super::super::collections::array_metadata(&mut state, &mut host, int).unwrap();
        let storage = super::super::super::collections::native_storage_metadata(&state);
        let mut elements = 1_i64.to_le_bytes().to_vec();
        elements.extend_from_slice(&2_i64.to_le_bytes());
        let buffer = abi::alloc_array(&mut host, storage, 8, 2, &elements).unwrap();
        host.write_u64(value, buffer).unwrap();
        let mut x = [0; 32];
        [x[0], x[1]] = [value, array];
        run_guest(&mut state, &mut host, DESCRIBING, &mut x, &mut |_, _, _| {}).unwrap();
        assert_eq!(abi::read_string(&host, [x[0], x[1]]).unwrap(), b"[1, 2]");
    }
}
