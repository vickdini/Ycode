//! `Swift.Result<Success, Failure>`: its nominal type descriptor, metadata accessor
//! and value witnesses.
//!
//! Result is a generic enum with two payload cases, `success(Success)` and
//! `failure(Failure)`, laid out as `swift_initEnumMetadataMultiPayload` lays out a
//! multi-payload enum without spare bits: the larger payload, then one tag byte
//! (0 for `success`, 1 for `failure`). The tag byte's other values are extra
//! inhabitants, stored as `!(index - 1)`. The witnesses forward to the payload's
//! own witnesses for the case the tag names.

use super::*;

pub(super) const RESULT_ACCESSOR: &str = "_$ss6ResultOMa";
const RESULT_DESCRIPTOR: &str = "_$ss6ResultOMn";

const WITNESSES: [&str; 11] = [
    "__ycode_swift_result_initializeBufferWithCopyOfBuffer",
    "__ycode_swift_result_destroy",
    "__ycode_swift_result_initializeWithCopy",
    "__ycode_swift_result_assignWithCopy",
    "__ycode_swift_result_initializeWithTake",
    "__ycode_swift_result_assignWithTake",
    "__ycode_swift_result_getEnumTagSinglePayload",
    "__ycode_swift_result_storeEnumTagSinglePayload",
    "__ycode_swift_result_getEnumTag",
    "__ycode_swift_result_destructiveProjectEnumData",
    "__ycode_swift_result_destructiveInjectEnumTag",
];

/// Metadata words after the address point: kind, descriptor, `Success`,
/// `Failure`, then the payload size at word [`PAYLOAD_SIZE_WORD`].
const SUCCESS: u64 = 16;
const FAILURE: u64 = 24;
const PAYLOAD_SIZE_WORD: u64 = 4;
const PAYLOAD_CASES: u32 = 2;
/// One tag byte holds the two cases; the other 254 values are extra inhabitants.
const EXTRA_INHABITANTS: u32 = 254;

pub(super) fn stubs() -> impl Iterator<Item = &'static str> {
    std::iter::once(RESULT_ACCESSOR).chain(WITNESSES)
}

/// Installs the descriptor once the stubs exist; `module` is the Swift module
/// context.
pub(super) fn install(casts: &mut State, data: &mut SwiftData, module: u64) {
    let descriptor = data.symbol(RESULT_DESCRIPTOR, 48);
    data.set_u32(descriptor, CONTEXT_ENUM | CONTEXT_UNIQUE | CONTEXT_GENERIC);
    data.set_relative(descriptor + 4, module);
    let name = data.c_string(b"Result");
    data.set_relative(descriptor + 8, name);
    data.set_relative(descriptor + 12, casts.stubs[RESULT_ACCESSOR]);
    // Payload cases, with the payload size's metadata word in the top byte; no
    // empty cases.
    data.set_u32(descriptor + 20, (PAYLOAD_SIZE_WORD as u32) << 24 | PAYLOAD_CASES);
    data.set_u32(descriptor + 24, 0);
    // Two key generic parameters. The `Failure: Error` requirement is left out:
    // the metadata does not need its witness table.
    let header = descriptor + VALUE_GENERIC_HEADER + 8;
    data.set_bytes(header, &[2, 0, 0, 0, 2, 0, 0, 0, 0x80, 0x80]);
    casts.result_descriptor = descriptor;
}

pub(super) fn call(casts: &mut State, call: &mut SwiftCall<'_>) -> Option<Result<Outcome, String>> {
    if call.name == RESULT_ACCESSOR {
        return Some(metadata(casts, call.host, call.x[1], call.x[2]).map(|metadata| {
            call.x[0] = metadata;
            call.x[1] = 0;
            Outcome::Return
        }));
    }
    WITNESSES.contains(&call.name).then(|| witness(casts, call))
}

/// Returns the unique `Result<success, failure>` metadata.
fn metadata(
    casts: &mut State,
    host: &mut dyn SwiftHost,
    success: u64,
    failure: u64,
) -> Result<u64, String> {
    if let Some(&metadata) = casts.results.get(&(success, failure)) {
        return Ok(metadata);
    }
    let payloads = [Witnesses::of(host, success)?, Witnesses::of(host, failure)?];
    let payload_size = payloads.iter().map(|w| w.size).max().unwrap_or(0);
    let size = payload_size + 1;
    let align_mask = payloads.iter().map(Witnesses::align_mask).max().unwrap_or(0);
    let stride = ((size + align_mask) & !align_mask).max(1);
    let mut flags = payloads
        .iter()
        .fold(0, |flags, w| flags | (w.flags & (VW_NON_POD | VW_NON_BITWISE_TAKABLE)));
    flags |= align_mask as u32 | VW_HAS_ENUM_WITNESSES;
    if size > BUFFER_BYTES || align_mask > 7 || flags & VW_NON_BITWISE_TAKABLE != 0 {
        flags |= VW_NON_INLINE;
    }
    let table = host.alloc(ENUM_VWT_BYTES + 48)?;
    for (index, name) in WITNESSES.iter().enumerate() {
        let offset = if index < 8 {
            8 * index as u64
        } else {
            VWT_GET_ENUM_TAG + 8 * (index as u64 - 8)
        };
        host.write_u64(table + offset, casts.stub(name)?)?;
    }
    host.write_u64(table + VWT_SIZE, size)?;
    host.write_u64(table + VWT_STRIDE, stride)?;
    host.write(table + VWT_FLAGS, &flags.to_le_bytes())?;
    host.write(table + VWT_EXTRA_INHABITANTS, &EXTRA_INHABITANTS.to_le_bytes())?;
    let full = table + ENUM_VWT_BYTES as u64;
    let metadata = full + 8;
    host.write_u64(full, table)?;
    host.write_u64(metadata, KIND_ENUM)?;
    host.write_u64(metadata + 8, casts.result_descriptor)?;
    host.write_u64(metadata + SUCCESS, success)?;
    host.write_u64(metadata + FAILURE, failure)?;
    host.write_u64(metadata + 8 * PAYLOAD_SIZE_WORD, payload_size)?;
    casts.results.insert((success, failure), metadata);
    Ok(metadata)
}

/// The tag byte's address and the payload metadata of the case `value` holds.
fn case(host: &dyn SwiftHost, value: u64, metadata: u64) -> Result<(u8, u64), String> {
    let payload_size = host.read_u64(metadata + 8 * PAYLOAD_SIZE_WORD)?;
    let tag = read_u8(host, value + payload_size)?;
    let payload = match tag {
        0 => host.read_u64(metadata + SUCCESS)?,
        1 => host.read_u64(metadata + FAILURE)?,
        _ => return Err(format!("Swift Result at {value:#x} holds no case (tag {tag}).")),
    };
    Ok((tag, payload))
}

fn witness(casts: &mut State, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let x = *call.x;
    let host = &mut *call.host;
    let name = call.name.trim_start_matches("__ycode_swift_result_");
    let metadata = match name {
        "destroy" | "getEnumTag" | "destructiveProjectEnumData" => x[1],
        "destructiveInjectEnumTag" | "getEnumTagSinglePayload" => x[2],
        "storeEnumTagSinglePayload" => x[3],
        _ => x[2],
    };
    let payload_size = host.read_u64(metadata + 8 * PAYLOAD_SIZE_WORD)?;
    let size = payload_size + 1;
    match name {
        "getEnumTag" => {
            call.x[0] = u64::from(case(host, x[0], metadata)?.0);
            Ok(Outcome::Return)
        }
        "destructiveProjectEnumData" => Ok(Outcome::Return),
        "destructiveInjectEnumTag" => {
            host.write(x[0] + payload_size, &[x[1] as u8])?;
            Ok(Outcome::Return)
        }
        "getEnumTagSinglePayload" => {
            let empty_cases = x[1] & 0xffff_ffff;
            if empty_cases > u64::from(EXTRA_INHABITANTS) {
                return Err("Swift enums wrapping Result beyond its extra inhabitants are unsupported.".into());
            }
            let index = u64::from(!read_u8(host, x[0] + payload_size)?);
            call.x[0] = if empty_cases == 0 || index >= u64::from(EXTRA_INHABITANTS) {
                0
            } else {
                index + 1
            };
            Ok(Outcome::Return)
        }
        "storeEnumTagSinglePayload" => {
            let (which, empty_cases) = (x[1] & 0xffff_ffff, x[2] & 0xffff_ffff);
            if empty_cases > u64::from(EXTRA_INHABITANTS) {
                return Err("Swift enums wrapping Result beyond its extra inhabitants are unsupported.".into());
            }
            if which != 0 {
                host.write(x[0] + payload_size, &[!((which - 1) as u8)])?;
            }
            Ok(Outcome::Return)
        }
        "destroy" => {
            let (_, payload) = case(host, x[0], metadata)?;
            let destroy = Witnesses::of(host, payload)?.function(host, VWT_DESTROY)?;
            run(casts, call, vec![Step::call(destroy, vec![x[0], payload])], Finish::Value(0))
        }
        "initializeBufferWithCopyOfBuffer" => {
            let [dest, src] = [x[0], x[1]];
            let witnesses = Witnesses::of(host, metadata)?;
            if witnesses.inline() {
                return initialize(casts, call, dest, src, metadata, false, false);
            }
            let boxed = host.read_u64(src)?;
            host.write_u64(dest, boxed)?;
            let retain = casts.stub(SWIFT_RETAIN)?;
            let value = boxed + witnesses.box_offset();
            run(casts, call, vec![Step::call(retain, vec![boxed])], Finish::Value(value))
        }
        "initializeWithCopy" => initialize(casts, call, x[0], x[1], metadata, false, false),
        "initializeWithTake" => {
            if Witnesses::of(host, metadata)?.bitwise_takable() {
                copy(host, x[0], x[1], size)?;
                call.x[0] = x[0];
                return Ok(Outcome::Return);
            }
            initialize(casts, call, x[0], x[1], metadata, true, false)
        }
        "assignWithCopy" | "assignWithTake" => {
            if x[0] == x[1] {
                call.x[0] = x[0];
                return Ok(Outcome::Return);
            }
            initialize(casts, call, x[0], x[1], metadata, name.ends_with("Take"), true)
        }
        _ => unreachable!(),
    }
}

/// Copies or moves `src`'s case into `dest`, destroying `dest`'s case first when
/// assigning.
fn initialize(
    casts: &mut State,
    call: &mut SwiftCall<'_>,
    dest: u64,
    src: u64,
    metadata: u64,
    take: bool,
    assign: bool,
) -> Result<Outcome, String> {
    let host = &mut *call.host;
    let payload_size = host.read_u64(metadata + 8 * PAYLOAD_SIZE_WORD)?;
    let mut steps = Vec::new();
    if assign {
        let (_, old) = case(host, dest, metadata)?;
        let destroy = Witnesses::of(host, old)?.function(host, VWT_DESTROY)?;
        steps.push(Step::call(destroy, vec![dest, old]));
    }
    let (tag, payload) = case(host, src, metadata)?;
    let offset = if take { VWT_INIT_TAKE } else { VWT_INIT_COPY };
    let function = Witnesses::of(host, payload)?.function(host, offset)?;
    steps.push(Step::Write {
        address: dest + payload_size,
        byte: tag,
    });
    steps.push(Step::call(function, vec![dest, src, payload]));
    run(casts, call, steps, Finish::Value(dest))
}
