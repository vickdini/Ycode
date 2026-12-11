//! String literals, counting, appending, interpolation, prefixes, and String, Int, Bool, and
//! Double metadata and conformances.
//!
//! Strings the host produces are small or immortal (see [`abi::make_string`]), so
//! copying one never needs a retain and the String value witnesses copy bits.

use super::abi::{self, Hasher};
use super::{Outcome, SwiftCall, SwiftData, SwiftHost, SwiftState};
use crate::simulator_strings::display_class_name;
use unicode_segmentation::UnicodeSegmentation;

mod describing;

/// `String` type metadata. Other groups reference it through [`SwiftData::existing`].
pub const STRING_METADATA: &str = "_$sSSN";
/// `Int` type metadata.
pub const INT_METADATA: &str = "_$sSiN";
/// `Bool` type metadata.
pub const BOOL_METADATA: &str = "_$sSbN";
/// `Double` type metadata.
pub const DOUBLE_METADATA: &str = "_$sSdN";
/// `Int64` type metadata, which shares `Int`'s layout and value witnesses on arm64.
pub const INT64_METADATA: &str = "_$ss5Int64VN";
/// The `Swift` module context descriptor, the parent of standard library types.
pub const SWIFT_MODULE: &str = "_$ssMXM";

const LITERAL: &str = "_$sSS21_builtinStringLiteral17utf8CodeUnitCount7isASCIISSBp_BwBi1_tcfC";
const COUNT: &str = "_$sSS5countSivg";
const APPEND: &str = "_$sSS6appendyySSF";
const FROM_INTERPOLATION: &str = "_$sSS19stringInterpolationSSs013DefaultStringB0V_tcfC";
const INTERPOLATION_INIT: &str =
    "_$ss26DefaultStringInterpolationV15literalCapacity18interpolationCountABSi_SitcfC";
const APPEND_LITERAL: &str = "_$ss26DefaultStringInterpolationV13appendLiteralyySSF";
const APPEND_ANY: &str = "_$ss26DefaultStringInterpolationV06appendC0yyxlF";
const APPEND_DESCRIBABLE: &str =
    "_$ss26DefaultStringInterpolationV06appendC0yyxs06CustomB11ConvertibleRzlF";
const APPEND_STREAMABLE: &str = "_$ss26DefaultStringInterpolationV06appendC0yyxs06CustomB11ConvertibleRzs20TextOutputStreamableRzlF";
const TYPE_NAME: &str = "_$ss9_typeName_9qualifiedSSypXp_SbtF";
const HAS_PREFIX: &str = "_$sSS9hasPrefixySbSSF";
/// `Sequence.starts(with:) where Element: Equatable`, which Swift 6.2 clients call for
/// `String.starts(with:)`, with the witness tables it passes for String.
const STARTS_WITH: &str = "_$sSTsSQ7ElementRpzrlE6starts4withSbqd___tSTRd__AAQyd__ABRSlF";
const STRING_SEQUENCE_WITNESS: &str = "_$sSSSTsWP";
const CHARACTER_EQUATABLE_WITNESS: &str = "_$sSJSQsWP";
/// Fills the slots of those tables: the host never calls through them.
const UNSUPPORTED_WITNESS: &str = "_ycode$sSSSTsWP.unsupported";
// `static String.== (String, String) -> Bool`, `+`, `isEmpty`, and `Bool(_: String)`,
// which flutter_secure_storage uses on its method channel arguments.
const EQUALS: &str = "_$sSS2eeoiySbSS_SStFZ";
const CONCATENATE: &str = "_$sSS1poiyS2S_SStFZ";
/// `static func += (lhs: inout String, rhs: String)`.
const APPEND_ASSIGN: &str = "_$sSS2peoiyySSz_SStFZ";
const IS_EMPTY: &str = "_$sSS7isEmptySbvg";
const BOOL_FROM_STRING: &str = "_$sSbySbSgSScfC";

// Host functions reachable only through pointers in the data below.
const STRING_ACCESSOR: &str = "_$sSSMa";
const INT_ACCESSOR: &str = "_$sSiMa";
const INT64_ACCESSOR: &str = "_$ss5Int64VMa";
const UINT_ACCESSOR: &str = "_$sSuMa";
pub const UINT_METADATA: &str = "_$sSuN";
const STRING_DESCRIPTION: &str = "_$sSSs23CustomStringConvertiblesSsADP11descriptionSSvgTW";
const STRING_WRITE: &str = "_$sSSs20TextOutputStreamablesSsADP5write2toyqd__z_ts0aB6StreamRd__lFTW";
const INT_DESCRIPTION: &str = "_$sSis23CustomStringConvertiblesSsADP11descriptionSSvgTW";
const INT_HASH_VALUE: &str = "_$sSiSHsSH9hashValueSivgTW";
const INT_HASH_INTO: &str = "_$sSiSHsSH4hash4intoys6HasherVz_tFTW";
const INT_RAW_HASH: &str = "_$sSiSHsSH13_rawHashValue4seedS2i_tFTW";
const INT_EQUALS: &str = "_$sSiSQsSQ2eeoiySbx_xtFZTW";
const STRING_HASH_VALUE: &str = "_$sSSSHsSH9hashValueSivgTW";
const STRING_HASH_INTO: &str = "_$sSSSHsSH4hash4intoys6HasherVz_tFTW";
/// `String.hash(into:)` called directly: the hasher in x0, the String in x1 and x2.
const STRING_HASH_INTO_DIRECT: &str = "_$sSS4hash4intoys6HasherVz_tF";
/// `_stringCompareWithSmolCheck(_:_:expecting:)`: the two Strings in x0–x3 and
/// the `_StringComparisonResult` asked about (0 equal, 1 less) in x4.
const COMPARE_WITH_SMOL_CHECK: &str =
    "_$ss27_stringCompareWithSmolCheck__9expectingSbs11_StringGutsV_ADs01_G16ComparisonResultOtF";
/// `String.withCString(_:)` and `_StringGuts._slowWithCString(_:)`: the body
/// closure in x0 and x1, the String in x2 and x3, Result metadata in x4, an
/// indirect Result at x8 and errors in x21 left to the body.
const WITH_CSTRING: &str = "_$sSS11withCStringyxxSPys4Int8VGKXEKlF";
/// `String.utf8CString`: the String in x0 and x1, returning a
/// `ContiguousArray<CChar>` buffer with the bytes and a terminating NUL.
const UTF8_CSTRING: &str = "_$sSS11utf8CStrings15ContiguousArrayVys4Int8VGvg";
const SLOW_WITH_CSTRING: &str = "_$ss11_StringGutsV16_slowWithCStringyxxSPys4Int8VGKXEKlF";
/// `Hasher(_seed:)`, returning the 72-byte Hasher indirectly through x8.
const HASHER_SEED_INIT: &str = "_$ss6HasherV5_seedABSi_tcfC";
/// `Hasher._combine(_: UInt)`, mutating the Hasher at x20.
const HASHER_COMBINE_UINT: &str = "_$ss6HasherV8_combineyySuF";
/// `Hasher._finalize()`, consuming the Hasher at x20.
const HASHER_FINALIZE: &str = "_$ss6HasherV9_finalizeSiyF";
const STRING_RAW_HASH: &str = "_$sSSSHsSH13_rawHashValue4seedS2i_tFTW";
const STRING_EQUALS: &str = "_$sSSSQsSQ2eeoiySbx_xtFZTW";
const BOOL_ACCESSOR: &str = "_$sSbMa";
/// Bool and Double conformances to CustomStringConvertible, Equatable, and Hashable.
const BOOL_DESCRIPTION: &str = "_$sSbs23CustomStringConvertiblesSsACP11descriptionSSvgTW";
const BOOL_EQUALS: &str = "_$sSbSQsSQ2eeoiySbx_xtFZTW";
const BOOL_HASH_VALUE: &str = "_$sSbSHsSH9hashValueSivgTW";
const BOOL_HASH_INTO: &str = "_$sSbSHsSH4hash4intoys6HasherVz_tFTW";
const BOOL_RAW_HASH: &str = "_$sSbSHsSH13_rawHashValue4seedS2i_tFTW";
const DOUBLE_DESCRIPTION: &str = "_$sSds23CustomStringConvertiblesSsACP11descriptionSSvgTW";
const DOUBLE_EQUALS: &str = "_$sSdSQsSQ2eeoiySbx_xtFZTW";
const DOUBLE_HASH_VALUE: &str = "_$sSdSHsSH9hashValueSivgTW";
const DOUBLE_HASH_INTO: &str = "_$sSdSHsSH4hash4intoys6HasherVz_tFTW";
const DOUBLE_RAW_HASH: &str = "_$sSdSHsSH13_rawHashValue4seedS2i_tFTW";
const DOUBLE_ACCESSOR: &str = "_$sSdMa";
const OBJC_MSG_SEND: &str = "_objc_msgSend";

/// Value witness function names, in table order.
const STRING_WITNESSES: [&str; 8] = [
    "_$sSSWV.initializeBufferWithCopyOfBuffer",
    "_$sSSWV.destroy",
    "_$sSSWV.initializeWithCopy",
    "_$sSSWV.assignWithCopy",
    "_$sSSWV.initializeWithTake",
    "_$sSSWV.assignWithTake",
    "_$sSSWV.getEnumTagSinglePayload",
    "_$sSSWV.storeEnumTagSinglePayload",
];
const INT_WITNESSES: [&str; 8] = [
    "_$sSiWV.initializeBufferWithCopyOfBuffer",
    "_$sSiWV.destroy",
    "_$sSiWV.initializeWithCopy",
    "_$sSiWV.assignWithCopy",
    "_$sSiWV.initializeWithTake",
    "_$sSiWV.assignWithTake",
    "_$sSiWV.getEnumTagSinglePayload",
    "_$sSiWV.storeEnumTagSinglePayload",
];

const BOOL_WITNESSES: [&str; 8] = [
    "_$sSbWV.initializeBufferWithCopyOfBuffer",
    "_$sSbWV.destroy",
    "_$sSbWV.initializeWithCopy",
    "_$sSbWV.assignWithCopy",
    "_$sSbWV.initializeWithTake",
    "_$sSbWV.assignWithTake",
    "_$sSbWV.getEnumTagSinglePayload",
    "_$sSbWV.storeEnumTagSinglePayload",
];
const DOUBLE_WITNESSES: [&str; 8] = [
    "_$sSdWV.initializeBufferWithCopyOfBuffer",
    "_$sSdWV.destroy",
    "_$sSdWV.initializeWithCopy",
    "_$sSdWV.assignWithCopy",
    "_$sSdWV.initializeWithTake",
    "_$sSdWV.assignWithTake",
    "_$sSdWV.getEnumTagSinglePayload",
    "_$sSdWV.storeEnumTagSinglePayload",
];

/// `MetadataKind` values (include/swift/ABI/MetadataKind.def).
const KIND_STRUCT: u64 = 0x200;
const KIND_ENUM: u64 = 0x201;
const KIND_OPTIONAL: u64 = 0x202;
const KIND_EXISTENTIAL: u64 = 0x303;
const KIND_METATYPE: u64 = 0x304;
const KIND_OBJC_CLASS_WRAPPER: u64 = 0x305;
const KIND_EXISTENTIAL_METATYPE: u64 = 0x306;
/// Kinds above this are class isa pointers.
const KIND_LAST_NON_CLASS: u64 = 0x7ff;

/// Value witness table: eight functions, size, stride, flags, extra inhabitants.
const VWT_SIZE: usize = 88;
const VWT_FLAGS_OFFSET: u64 = 80;
/// `ValueWitnessFlags`: alignment mask 7; String is additionally not POD.
const STRING_VWT_FLAGS: u32 = 0x0001_0007;
const INT_VWT_FLAGS: u32 = 0x0000_0007;
/// Bool is one POD byte; the values 2 through 255 are its 254 extra inhabitants.
const BOOL_VWT_FLAGS: u32 = 0;
const BOOL_EXTRA_INHABITANTS: u32 = 254;
const VWT_NON_INLINE: u32 = 0x0002_0000;
/// String's extra inhabitants are the `_object` words below 2^31 with a zero count.
const STRING_EXTRA_INHABITANTS: u32 = 0x7fff_ffff;

/// Context descriptor flags: kind in the low five bits, `IsUnique` 0x40, `IsGeneric` 0x80.
const CONTEXT_MODULE: u32 = 0;
const CONTEXT_EXTENSION: u32 = 1;
const CONTEXT_ANONYMOUS: u32 = 2;
const CONTEXT_STRUCT_UNIQUE: u32 = 0x51;
/// Protocol, unique, resilient, not class-bound.
const CONTEXT_PROTOCOL_FLAGS: u32 = 0x0003_0043;
const CONTEXT_GENERIC: u32 = 0x80;
/// `ProtocolRequirementFlags`: instance method 0x11, instance getter 0x13.
const REQUIREMENT_INSTANCE_METHOD: u32 = 0x11;
const REQUIREMENT_INSTANCE_GETTER: u32 = 0x13;

/// Swift class metadata keeps its nominal type descriptor here on arm64.
const CLASS_DESCRIPTION_OFFSET: u64 = 64;
const OBJC_CLASS_DATA_OFFSET: u64 = 32;
const OBJC_CLASS_DATA_MASK: u64 = 0x0000_7fff_ffff_fff8;
const OBJC_CLASS_IS_SWIFT: u64 = 3;
const OBJC_CLASS_RW_REALIZED: u32 = 1 << 31;

/// The `_object` word of Swift's empty string.
const EMPTY_STRING: [u64; 2] = [0, 0xe000_0000_0000_0000];

/// Addresses of the data this group installs.
#[derive(Default)]
pub struct State {
    string_metadata: u64,
    int_metadata: u64,
    int64_metadata: u64,
    uint_metadata: u64,
    bool_metadata: u64,
    double_metadata: u64,
    string_description: u64,
    pub(super) msg_send: u64,
    sel_description: u64,
    sel_utf8_string: u64,
}

pub fn install(state: &mut SwiftState, data: &mut SwiftData) {
    // Reserve the symbols other groups reference first, at full size.
    let string_metadata = metadata_slot(data, STRING_METADATA);
    let int_metadata = metadata_slot(data, INT_METADATA);
    let bool_metadata = metadata_slot(data, BOOL_METADATA);
    let double_metadata = metadata_slot(data, DOUBLE_METADATA);
    let int64_metadata = metadata_slot(data, INT64_METADATA);
    let uint_metadata = metadata_slot(data, UINT_METADATA);
    let module = data.symbol(SWIFT_MODULE, 12);
    let swift = data.c_string(b"Swift");
    data.set_u32(module, CONTEXT_MODULE);
    data.set_relative(module + 8, swift);

    let string_vwt = value_witnesses(
        data,
        "_$sSSWV",
        &STRING_WITNESSES,
        16,
        STRING_VWT_FLAGS,
        STRING_EXTRA_INHABITANTS,
    );
    let string_descriptor = struct_descriptor(data, "_$sSSMn", module, b"String", STRING_ACCESSOR);
    struct_metadata(data, string_metadata, string_vwt, string_descriptor);
    let int_vwt = value_witnesses(data, "_$sSiWV", &INT_WITNESSES, 8, INT_VWT_FLAGS, 0);
    let int_descriptor = struct_descriptor(data, "_$sSiMn", module, b"Int", INT_ACCESSOR);
    struct_metadata(data, int_metadata, int_vwt, int_descriptor);
    let int64_descriptor =
        struct_descriptor(data, "_$ss5Int64VMn", module, b"Int64", INT64_ACCESSOR);
    struct_metadata(data, int64_metadata, int_vwt, int64_descriptor);
    // UInt has Int's layout and value witnesses.
    let uint_descriptor = struct_descriptor(data, "_$sSuMn", module, b"UInt", UINT_ACCESSOR);
    struct_metadata(data, uint_metadata, int_vwt, uint_descriptor);
    let bool_vwt = value_witnesses(
        data,
        "_$sSbWV",
        &BOOL_WITNESSES,
        1,
        BOOL_VWT_FLAGS,
        BOOL_EXTRA_INHABITANTS,
    );
    let bool_descriptor = struct_descriptor(data, "_$sSbMn", module, b"Bool", BOOL_ACCESSOR);
    struct_metadata(data, bool_metadata, bool_vwt, bool_descriptor);
    let double_vwt = value_witnesses(data, "_$sSdWV", &DOUBLE_WITNESSES, 8, INT_VWT_FLAGS, 0);
    let double_descriptor = struct_descriptor(data, "_$sSdMn", module, b"Double", DOUBLE_ACCESSOR);
    struct_metadata(data, double_metadata, double_vwt, double_descriptor);

    let describable = protocol_descriptor(
        data,
        "_$ss23CustomStringConvertibleMp",
        module,
        b"CustomStringConvertible",
        REQUIREMENT_INSTANCE_GETTER,
    );
    let streamable = protocol_descriptor(
        data,
        "_$ss20TextOutputStreamableMp",
        module,
        b"TextOutputStreamable",
        REQUIREMENT_INSTANCE_METHOD,
    );
    // Method descriptors, which resilient conformances in the images name.
    data.alias("_$ss23CustomStringConvertibleP11descriptionSSvgTq", describable + 24);
    data.alias(
        "_$ss20TextOutputStreamableP5write2toyqd__z_ts0aB6StreamRd__lFTq",
        streamable + 24,
    );
    let string_description = data.stub(STRING_DESCRIPTION);
    witness_table(
        data,
        "_$sSSs23CustomStringConvertiblesWP",
        "_$sSSs23CustomStringConvertiblesMc",
        Some(describable),
        string_descriptor,
        &[string_description],
    );
    let string_write = data.stub(STRING_WRITE);
    witness_table(
        data,
        "_$sSSs20TextOutputStreamablesWP",
        "_$sSSs20TextOutputStreamablesMc",
        Some(streamable),
        string_descriptor,
        &[string_write],
    );
    let int_description = data.stub(INT_DESCRIPTION);
    witness_table(
        data,
        "_$sSis23CustomStringConvertiblesWP",
        "_$sSis23CustomStringConvertiblesMc",
        Some(describable),
        int_descriptor,
        &[int_description],
    );
    // Equatable and Hashable descriptors belong to another group; the conformance
    // descriptors leave their protocol null rather than reserve those symbols early.
    let equals = data.stub(INT_EQUALS);
    let equatable = witness_table(
        data,
        "_$sSiSQsWP",
        "_$sSiSQsMc",
        data.existing("_$sSQMp"),
        int_descriptor,
        &[equals],
    );
    let hashable = [
        equatable,
        data.stub(INT_HASH_VALUE),
        data.stub(INT_HASH_INTO),
        data.stub(INT_RAW_HASH),
    ];
    witness_table(
        data,
        "_$sSiSHsWP",
        "_$sSiSHsMc",
        data.existing("_$sSHMp"),
        int_descriptor,
        &hashable,
    );
    // (witness table, conformance) symbols for CustomStringConvertible, Equatable,
    // and Hashable.
    for (descriptor, symbols, [description, equals, hash_value, hash_into, raw_hash]) in [
        (
            bool_descriptor,
            [
                ("_$sSbs23CustomStringConvertiblesWP", "_$sSbs23CustomStringConvertiblesMc"),
                ("_$sSbSQsWP", "_$sSbSQsMc"),
                ("_$sSbSHsWP", "_$sSbSHsMc"),
            ],
            [
                BOOL_DESCRIPTION,
                BOOL_EQUALS,
                BOOL_HASH_VALUE,
                BOOL_HASH_INTO,
                BOOL_RAW_HASH,
            ],
        ),
        (
            double_descriptor,
            [
                ("_$sSds23CustomStringConvertiblesWP", "_$sSds23CustomStringConvertiblesMc"),
                ("_$sSdSQsWP", "_$sSdSQsMc"),
                ("_$sSdSHsWP", "_$sSdSHsMc"),
            ],
            [
                DOUBLE_DESCRIPTION,
                DOUBLE_EQUALS,
                DOUBLE_HASH_VALUE,
                DOUBLE_HASH_INTO,
                DOUBLE_RAW_HASH,
            ],
        ),
    ] {
        let [describing, equating, hashing] = symbols;
        let description = data.stub(description);
        witness_table(
            data,
            describing.0,
            describing.1,
            Some(describable),
            descriptor,
            &[description],
        );
        let equals = data.stub(equals);
        let equatable = witness_table(
            data,
            equating.0,
            equating.1,
            data.existing("_$sSQMp"),
            descriptor,
            &[equals],
        );
        let hashable = [
            equatable,
            data.stub(hash_value),
            data.stub(hash_into),
            data.stub(raw_hash),
        ];
        witness_table(
            data,
            hashing.0,
            hashing.1,
            data.existing("_$sSHMp"),
            descriptor,
            &hashable,
        );
    }
    let string_equals = data.stub(STRING_EQUALS);
    let string_equatable = witness_table(
        data,
        "_$sSSSQsWP",
        "_$sSSSQsMc",
        data.existing("_$sSQMp"),
        string_descriptor,
        &[string_equals],
    );
    let string_hashable = [
        string_equatable,
        data.stub(STRING_HASH_VALUE),
        data.stub(STRING_HASH_INTO),
        data.stub(STRING_RAW_HASH),
    ];
    witness_table(
        data,
        "_$sSSSHsWP",
        "_$sSSSHsMc",
        data.existing("_$sSHMp"),
        string_descriptor,
        &string_hashable,
    );

    state.strings = State {
        string_metadata,
        int_metadata,
        int64_metadata,
        uint_metadata,
        bool_metadata,
        double_metadata,
        string_description,
        msg_send: data.stub(OBJC_MSG_SEND),
        sel_description: data.c_string(b"description"),
        sel_utf8_string: data.c_string(b"UTF8String"),
    };

    // `starts(with:)` compares Strings itself, so these tables only identify the types.
    let unsupported = data.stub(UNSUPPORTED_WITNESS);
    for (symbol, slots) in [
        (
            STRING_SEQUENCE_WITNESS,
            super::collections::SEQUENCE_WITNESS_SLOTS,
        ),
        (CHARACTER_EQUATABLE_WITNESS, 1),
    ] {
        let table = data.symbol(symbol, 8 * (slots as usize + 1));
        for slot in 1..=slots {
            data.set_u64(table + 8 * slot, unsupported);
        }
    }
}

/// Reserves struct metadata (kind, descriptor, one-entry field offset vector) with
/// room for the value witness table pointer at -8.
fn metadata_slot(data: &mut SwiftData, name: &'static str) -> u64 {
    let prefix = data.anonymous(16);
    let metadata = data.symbol(name, 24);
    assert_eq!(
        metadata,
        prefix + 16,
        "Swift metadata prefix is not adjacent."
    );
    metadata
}

fn struct_metadata(data: &mut SwiftData, metadata: u64, vwt: u64, descriptor: u64) {
    data.set_u64(metadata - 8, vwt);
    data.set_u64(metadata, KIND_STRUCT);
    data.set_u64(metadata + 8, descriptor);
    // The single stored field (`_guts` or `_value`) is at offset 0.
    data.set_u32(metadata + 16, 0);
}

fn value_witnesses(
    data: &mut SwiftData,
    name: &'static str,
    functions: &[&'static str; 8],
    size: u64,
    flags: u32,
    extra_inhabitants: u32,
) -> u64 {
    let table = data.symbol(name, VWT_SIZE);
    for (index, function) in functions.iter().enumerate() {
        let stub = data.stub(function);
        data.set_u64(table + 8 * index as u64, stub);
    }
    data.set_u64(table + 64, size);
    data.set_u64(table + 72, size);
    data.set_u32(table + VWT_FLAGS_OFFSET, flags);
    data.set_u32(table + 84, extra_inhabitants);
    table
}

/// `TargetStructDescriptor`: flags, parent, name, access function, fields, field
/// count, field offset vector offset (in words from the metadata address).
fn struct_descriptor(
    data: &mut SwiftData,
    symbol: &'static str,
    module: u64,
    name: &[u8],
    accessor: &'static str,
) -> u64 {
    let descriptor = data.symbol(symbol, 28);
    let name = data.c_string(name);
    let accessor = data.stub(accessor);
    data.set_u32(descriptor, CONTEXT_STRUCT_UNIQUE);
    data.set_relative(descriptor + 4, module);
    data.set_relative(descriptor + 8, name);
    data.set_relative(descriptor + 12, accessor);
    data.set_u32(descriptor + 20, 1);
    data.set_u32(descriptor + 24, 2);
    descriptor
}

/// `TargetProtocolDescriptor` with one requirement and no signature requirements.
fn protocol_descriptor(
    data: &mut SwiftData,
    symbol: &'static str,
    module: u64,
    name: &[u8],
    requirement: u32,
) -> u64 {
    let descriptor = data.symbol(symbol, 32);
    let name = data.c_string(name);
    data.set_u32(descriptor, CONTEXT_PROTOCOL_FLAGS);
    data.set_relative(descriptor + 4, module);
    data.set_relative(descriptor + 8, name);
    data.set_u32(descriptor + 16, 1);
    data.set_u32(descriptor + 24, requirement);
    descriptor
}

/// Lays out a conformance descriptor and its witness table: the conformance
/// descriptor pointer, then the requirement witnesses in protocol order.
fn witness_table(
    data: &mut SwiftData,
    symbol: &'static str,
    conformance_symbol: &'static str,
    protocol: Option<u64>,
    type_descriptor: u64,
    witnesses: &[u64],
) -> u64 {
    let table = data.symbol(symbol, 8 * (witnesses.len() + 1));
    let conformance = data.symbol(conformance_symbol, 16);
    if let Some(protocol) = protocol {
        data.set_relative(conformance, protocol);
    }
    // Type reference kind 0 (direct type descriptor) in the flags.
    data.set_relative(conformance + 4, type_descriptor);
    data.set_relative(conformance + 8, table);
    data.set_u64(table, conformance);
    for (index, &witness) in witnesses.iter().enumerate() {
        data.set_u64(table + 8 * (index as u64 + 1), witness);
    }
    table
}

pub fn call(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Option<Result<Outcome, String>> {
    let strings = &state.strings;
    Some(match call.name {
        // String(_builtinStringLiteral:utf8CodeUnitCount:isASCII:)
        LITERAL => string_literal(call),
        COUNT => count(call),
        // Both take the String to append in x0/x1 and the inout receiver in x20.
        APPEND | APPEND_LITERAL => {
            let other = [call.x[0], call.x[1]];
            abi::read_string(call.host, other)
                .and_then(|bytes| append_bytes(call.host, call.x[20], &bytes))
                .map(|()| Outcome::Return)
        }
        // The inout target's address in x0, then the borrowed String.
        APPEND_ASSIGN => {
            let other = [call.x[1], call.x[2]];
            abi::read_string(call.host, other)
                .and_then(|bytes| append_bytes(call.host, call.x[0], &bytes))
                .map(|()| Outcome::Return)
        }
        // DefaultStringInterpolation is a struct around one String.
        FROM_INTERPOLATION => Ok(Outcome::Return),
        INTERPOLATION_INIT => {
            [call.x[0], call.x[1]] = EMPTY_STRING;
            Ok(Outcome::Return)
        }
        APPEND_ANY => describing::append_any(state, call),
        describing::DESCRIBING => describing::describing(state, call),
        // The value and its metadata in x0/x1, then the CustomStringConvertible table.
        APPEND_DESCRIBABLE | APPEND_STREAMABLE => append_describable(strings, call),
        TYPE_NAME => type_name_call(call),
        STRING_ACCESSOR | INT_ACCESSOR | INT64_ACCESSOR | UINT_ACCESSOR | BOOL_ACCESSOR
        | DOUBLE_ACCESSOR => {
            call.x[0] = match call.name {
                STRING_ACCESSOR => strings.string_metadata,
                INT_ACCESSOR => strings.int_metadata,
                INT64_ACCESSOR => strings.int64_metadata,
                UINT_ACCESSOR => strings.uint_metadata,
                BOOL_ACCESSOR => strings.bool_metadata,
                _ => strings.double_metadata,
            };
            call.x[1] = 0;
            Ok(Outcome::Return)
        }
        STRING_DESCRIPTION => load_words(call.host, call.x[20]).map(|value| {
            [call.x[0], call.x[1]] = value;
            Outcome::Return
        }),
        STRING_WRITE => string_write(strings, call),
        // `self` by address in x20, as for every witness.
        INT_DESCRIPTION => (|| {
            let value = call.host.read_u64(call.x[20])? as i64;
            [call.x[0], call.x[1]] = abi::make_string(call.host, value.to_string().as_bytes())?;
            Ok(Outcome::Return)
        })(),
        INT_HASH_VALUE | INT_RAW_HASH => call.host.read_u64(call.x[20]).map(|value| {
            let seed = if call.name == INT_RAW_HASH {
                call.x[0] as i64
            } else {
                0
            };
            call.x[0] = Hasher::hash_u64(seed, value) as u64;
            Outcome::Return
        }),
        INT_HASH_INTO => int_hash_into(call),
        HAS_PREFIX => has_prefix(call),
        STARTS_WITH => starts_with(strings, call),
        UNSUPPORTED_WITNESS => {
            Err("String's Sequence and Character's Equatable witnesses are unsupported.".into())
        }
        EQUALS | CONCATENATE | IS_EMPTY | BOOL_FROM_STRING => string_operator(call),
        // Witnesses take `self` by address in x20.
        STRING_HASH_VALUE | STRING_RAW_HASH => load_string(call.host, call.x[20]).map(|bytes| {
            let seed = if call.name == STRING_RAW_HASH {
                call.x[0] as i64
            } else {
                0
            };
            call.x[0] = string_hash(seed, &bytes) as u64;
            Outcome::Return
        }),
        STRING_HASH_INTO => string_hash_into(call),
        STRING_HASH_INTO_DIRECT => (|| {
            let bytes = abi::read_string(call.host, [call.x[1], call.x[2]])?;
            let mut hasher = Hasher::load(call.host, call.x[0])?;
            combine_string(&mut hasher, &bytes);
            hasher.store(call.host, call.x[0])?;
            Ok(Outcome::Return)
        })(),
        COMPARE_WITH_SMOL_CHECK => (|| {
            let left = abi::read_string(call.host, [call.x[0], call.x[1]])?;
            let right = abi::read_string(call.host, [call.x[2], call.x[3]])?;
            // Byte order is code point order; canonical equivalence is not modeled.
            call.x[0] = u64::from(if call.x[4] & 0xff == 0 {
                left == right
            } else {
                left < right
            });
            Ok(Outcome::Return)
        })(),
        UTF8_CSTRING => (|| {
            let mut bytes = abi::read_string(call.host, [call.x[0], call.x[1]])?;
            bytes.push(0);
            let storage = super::collections::native_storage_metadata(state);
            call.x[0] = abi::alloc_array(call.host, storage, 1, bytes.len() as u64, &bytes)?;
            Ok(Outcome::Return)
        })(),
        WITH_CSTRING | SLOW_WITH_CSTRING => (|| {
            let mut bytes = abi::read_string(call.host, [call.x[2], call.x[3]])?;
            bytes.push(0);
            let text = call.host.alloc(bytes.len())?;
            call.host.write(text, &bytes)?;
            Ok(Outcome::Call {
                target: call.x[0],
                args: vec![text],
                context: Some(call.x[1]),
                resume: free_c_string,
                data: vec![text, call.x[20]],
            })
        })(),
        HASHER_SEED_INIT => Hasher::seeded(call.x[0] as i64)
            .store(call.host, call.x[8])
            .map(|()| Outcome::Return),
        HASHER_COMBINE_UINT => (|| {
            let mut hasher = Hasher::load(call.host, call.x[20])?;
            hasher.combine_u64(call.x[0]);
            hasher.store(call.host, call.x[20])?;
            Ok(Outcome::Return)
        })(),
        HASHER_FINALIZE => Hasher::load(call.host, call.x[20]).map(|hasher| {
            call.x[0] = hasher.finalize() as u64;
            Outcome::Return
        }),
        STRING_EQUALS => (|| {
            let equal = load_string(call.host, call.x[0])? == load_string(call.host, call.x[1])?;
            call.x[0] = u64::from(equal);
            Ok(Outcome::Return)
        })(),
        INT_EQUALS => (|| {
            let equal = call.host.read_u64(call.x[0])? == call.host.read_u64(call.x[1])?;
            call.x[0] = u64::from(equal);
            Ok(Outcome::Return)
        })(),
        // `self` by address in x20; `==` takes both operands by address.
        BOOL_DESCRIPTION | DOUBLE_DESCRIPTION => (|| {
            let name: &[u8] = if call.name == BOOL_DESCRIPTION { b"Bool" } else { b"Double" };
            let text = describe_scalar(call.host, call.x[20], name)?.unwrap_or_default();
            [call.x[0], call.x[1]] = abi::make_string(call.host, text.as_bytes())?;
            Ok(Outcome::Return)
        })(),
        BOOL_EQUALS => (|| {
            let [lhs, rhs] = [bool_at(call.host, call.x[0])?, bool_at(call.host, call.x[1])?];
            call.x[0] = u64::from(lhs == rhs);
            Ok(Outcome::Return)
        })(),
        DOUBLE_EQUALS => (|| {
            let lhs = f64::from_bits(call.host.read_u64(call.x[0])?);
            let rhs = f64::from_bits(call.host.read_u64(call.x[1])?);
            call.x[0] = u64::from(lhs == rhs);
            Ok(Outcome::Return)
        })(),
        BOOL_HASH_VALUE | BOOL_RAW_HASH | DOUBLE_HASH_VALUE | DOUBLE_RAW_HASH => (|| {
            let seed = if matches!(call.name, BOOL_RAW_HASH | DOUBLE_RAW_HASH) {
                call.x[0] as i64
            } else {
                0
            };
            let mut hasher = Hasher::seeded(seed);
            combine_scalar(call.host, call.name, call.x[20], &mut hasher)?;
            call.x[0] = hasher.finalize() as u64;
            Ok(Outcome::Return)
        })(),
        BOOL_HASH_INTO | DOUBLE_HASH_INTO => (|| {
            let mut hasher = Hasher::load(call.host, call.x[0])?;
            combine_scalar(call.host, call.name, call.x[20], &mut hasher)?;
            hasher.store(call.host, call.x[0])?;
            Ok(Outcome::Return)
        })(),
        name => {
            if let Some(index) = STRING_WITNESSES.iter().position(|w| *w == name) {
                value_witness(call, index, 16)
            } else if let Some(index) = BOOL_WITNESSES.iter().position(|w| *w == name) {
                value_witness(call, index, 1)
            } else {
                let index = INT_WITNESSES
                    .iter()
                    .chain(&DOUBLE_WITNESSES)
                    .position(|w| *w == name)?;
                value_witness(call, index % 8, 8)
            }
        }
    })
}

fn string_literal(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [address, count] = [call.x[0], call.x[1]];
    let count = usize::try_from(count)
        .ok()
        .filter(|count| *count <= 1 << 24)
        .ok_or("Swift string literal exceeds the size budget.")?;
    let bytes = call
        .host
        .read(address, count)
        .ok_or_else(|| format!("Swift string literal outside mapped memory at {address:#x}."))?;
    [call.x[0], call.x[1]] = abi::literal_string(&bytes, address);
    Ok(Outcome::Return)
}

/// `String.count`: the number of extended grapheme clusters.
fn count(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let bytes = abi::read_string(call.host, [call.x[0], call.x[1]])?;
    call.x[0] = String::from_utf8_lossy(&bytes).graphemes(true).count() as u64;
    Ok(Outcome::Return)
}

fn load_words(host: &dyn SwiftHost, address: u64) -> Result<[u64; 2], String> {
    Ok([host.read_u64(address)?, host.read_u64(address + 8)?])
}

/// Reads the String stored at `address`.
fn load_string(host: &dyn SwiftHost, address: u64) -> Result<Vec<u8>, String> {
    abi::read_string(host, load_words(host, address)?)
}

/// Appends UTF-8 bytes to the String stored at `target`.
fn append_bytes(host: &mut dyn SwiftHost, target: u64, extra: &[u8]) -> Result<(), String> {
    if extra.is_empty() {
        return Ok(());
    }
    let mut bytes = load_string(host, target)?;
    bytes.extend_from_slice(extra);
    let [low, high] = abi::make_string(host, &bytes)?;
    host.write_u64(target, low)?;
    host.write_u64(target + 8, high)
}

/// Continuation for a guest witness that returned a String to append to `data[0]`.
fn append_returned_string(
    _: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let bytes = abi::read_string(call.host, [call.x[0], call.x[1]])?;
    append_bytes(call.host, data[0], &bytes)?;
    call.x[20] = data[0];
    Ok(Outcome::Return)
}

/// `appendInterpolation<T: CustomStringConvertible>(_:)` and the overload that also
/// requires `TextOutputStreamable`; both append `value.description`.
fn append_describable(strings: &State, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [value, metadata, table] = [call.x[0], call.x[1], call.x[2]];
    let target = call.x[20];
    let description = call.host.read_u64(table + 8)?;
    if description == strings.string_description || metadata == strings.string_metadata {
        let bytes = load_string(call.host, value)?;
        append_bytes(call.host, target, &bytes)?;
        return Ok(Outcome::Return);
    }
    // Witness convention: self indirectly in x20, then Self metadata and the table.
    Ok(Outcome::Call {
        target: description,
        args: vec![metadata, table],
        context: Some(value),
        resume: append_returned_string,
        data: vec![target],
    })
}

/// `-description` returned an NSString; ask it for its UTF-8 bytes.
fn objc_description_returned(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let description = call.x[0];
    if description == 0 {
        return Err("Objective-C -description returned nil during string interpolation.".into());
    }
    Ok(Outcome::Call {
        target: state.strings.msg_send,
        args: vec![description, state.strings.sel_utf8_string],
        context: None,
        resume: objc_utf8_returned,
        data: data.to_vec(),
    })
}

fn objc_utf8_returned(
    _: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let bytes = match call.x[0] {
        0 => return Err("Objective-C -UTF8String returned NULL during interpolation.".into()),
        address => call.host.read_c_string(address)?,
    };
    append_bytes(call.host, data[0], &bytes)?;
    call.x[20] = data[0];
    Ok(Outcome::Return)
}

/// `String.write(to:)` for the TextOutputStreamable witness table.
fn string_write(strings: &State, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [target, target_metadata, stream_table] = [call.x[0], call.x[1], call.x[2]];
    let receiver = call.x[20];
    let value = load_words(call.host, receiver)?;
    if target_metadata == strings.string_metadata {
        let bytes = abi::read_string(call.host, value)?;
        append_bytes(call.host, target, &bytes)?;
        return Ok(Outcome::Return);
    }
    // TextOutputStream requirements: _lock, _unlock, write(_:), _writeASCII(_:).
    let write = call.host.read_u64(stream_table + 24)?;
    Ok(Outcome::Call {
        target: write,
        args: vec![value[0], value[1], target_metadata, stream_table],
        context: Some(target),
        resume: restore_receiver,
        data: vec![receiver],
    })
}

fn restore_receiver(
    _: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    call.x[20] = data[0];
    Ok(Outcome::Return)
}

/// `Int.hash(into:)`: the inout Hasher in x0, self indirectly in x20.
/// `String.hasPrefix(_:)`: x0/x1 the prefix, x2/x3 the receiver. Compares UTF-8
/// bytes, which matches Swift for strings in the same normalization form.
fn has_prefix(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let prefix = abi::read_string(call.host, [call.x[0], call.x[1]])?;
    let text = abi::read_string(call.host, [call.x[2], call.x[3]])?;
    call.x[0] = u64::from(text.starts_with(&prefix));
    Ok(Outcome::Return)
}

/// `Sequence.starts(with:)` where both sequences are Strings: x20 the receiver and x0
/// the prefix by address, x1 and x2 their types, then the witness tables. Compares
/// UTF-8 bytes, as `hasPrefix` does.
fn starts_with(strings: &State, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    if call.x[1] != strings.string_metadata || call.x[2] != strings.string_metadata {
        return Err("Sequence.starts(with:) is supported only for Strings.".into());
    }
    let text = load_string(call.host, call.x[20])?;
    let prefix = load_string(call.host, call.x[0])?;
    call.x[0] = u64::from(text.starts_with(&prefix));
    Ok(Outcome::Return)
}

/// `==` and `+` take the operands in x0/x1 and x2/x3 (`==` compares UTF-8 contents
/// without Unicode normalization, like the Equatable witness); `isEmpty` and `Bool(_:)` take
/// one String in x0/x1. `Bool(_:)` accepts exactly "true" and "false" and returns
/// `Bool?`, whose `nil` is Bool's first extra inhabitant (2).
fn string_operator(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let left = abi::read_string(call.host, [call.x[0], call.x[1]])?;
    match call.name {
        IS_EMPTY => call.x[0] = u64::from(left.is_empty()),
        BOOL_FROM_STRING => {
            call.x[0] = match &left[..] {
                b"true" => 1,
                b"false" => 0,
                _ => 2,
            }
        }
        _ => {
            let right = abi::read_string(call.host, [call.x[2], call.x[3]])?;
            if call.name == EQUALS {
                call.x[0] = u64::from(left == right);
            } else {
                [call.x[0], call.x[1]] = abi::make_string(call.host, &[left, right].concat())?;
            }
        }
    }
    Ok(Outcome::Return)
}

/// Feeds a String to a Hasher as `String.hash(into:)` does for NFC UTF-8: the bytes,
/// then a 0xFF terminator.
pub fn combine_string(hasher: &mut Hasher, bytes: &[u8]) {
    hasher.combine_bytes(bytes);
    hasher.combine_bytes(&[0xff]);
}

/// `String._rawHashValue(seed:)`; `hashValue` uses seed 0.
pub fn string_hash(seed: i64, bytes: &[u8]) -> i64 {
    let mut hasher = Hasher::seeded(seed);
    combine_string(&mut hasher, bytes);
    hasher.finalize()
}

/// `String.hash(into:)` witness: x0 the inout Hasher, x20 the String's address.
/// After a `withCString` body: frees the C string and restores the caller's x20.
fn free_c_string(_: &mut SwiftState, call: &mut SwiftCall<'_>, data: &[u64]) -> Result<Outcome, String> {
    call.host.free(data[0])?;
    call.x[20] = data[1];
    Ok(Outcome::Return)
}

fn string_hash_into(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let bytes = load_string(call.host, call.x[20])?;
    let mut hasher = Hasher::load(call.host, call.x[0])?;
    combine_string(&mut hasher, &bytes);
    hasher.store(call.host, call.x[0])?;
    Ok(Outcome::Return)
}

fn bool_at(host: &dyn SwiftHost, address: u64) -> Result<bool, String> {
    let byte = host
        .read(address, 1)
        .ok_or_else(|| format!("Swift Bool outside mapped memory at {address:#x}."))?;
    Ok(byte[0] & 1 != 0)
}

/// What `Bool.hash(into:)` and `Double.hash(into:)` feed the hasher: one byte, or
/// the bit pattern with both zeros equal.
fn combine_scalar(
    host: &dyn SwiftHost,
    witness: &str,
    value: u64,
    hasher: &mut Hasher,
) -> Result<(), String> {
    if matches!(witness, BOOL_HASH_VALUE | BOOL_RAW_HASH | BOOL_HASH_INTO) {
        hasher.combine_bytes(&[u8::from(bool_at(host, value)?)]);
    } else {
        let double = f64::from_bits(host.read_u64(value)?);
        hasher.combine_u64(if double == 0.0 { 0 } else { double.to_bits() });
    }
    Ok(())
}

fn int_hash_into(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let value = call.host.read_u64(call.x[20])?;
    let mut hasher = Hasher::load(call.host, call.x[0])?;
    hasher.combine_u64(value);
    hasher.store(call.host, call.x[0])?;
    Ok(Outcome::Return)
}

/// Value witnesses of a bitwise-copyable value of `size` bytes. Host strings never
/// own a reference (see the module docs), so copies and destruction touch no counts.
fn value_witness(call: &mut SwiftCall<'_>, index: usize, size: usize) -> Result<Outcome, String> {
    let read = |host: &dyn SwiftHost, address: u64, len: usize| {
        host.read(address, len)
            .ok_or_else(|| format!("Swift value outside mapped memory at {address:#x}."))
    };
    match index {
        // destroy(value, metadata)
        1 => {}
        // initializeBufferWithCopyOfBuffer, initializeWith/assignWith Copy/Take:
        // (dest, src, metadata) -> dest. Both types fit inline in a buffer.
        0 | 2..=5 => {
            let bytes = read(call.host, call.x[1], size)?;
            call.host.write(call.x[0], &bytes)?;
        }
        // getEnumTagSinglePayload(value, emptyCases, metadata) -> tag
        6 => {
            let (value, empty_cases) = (call.x[0], call.x[1] as u32);
            call.x[0] = if empty_cases == 0 {
                0
            } else if size == 16 {
                let object = call.host.read_u64(value + 8)?;
                if object < u64::from(empty_cases.min(STRING_EXTRA_INHABITANTS)) {
                    object + 1
                } else {
                    0
                }
            } else if size == 1 {
                if empty_cases > BOOL_EXTRA_INHABITANTS {
                    return Err("Swift enum has more empty cases than Bool can encode.".into());
                }
                let byte = u64::from(read(call.host, value, 1)?[0]);
                if byte >= 2 && byte - 2 < u64::from(empty_cases) {
                    byte - 1
                } else {
                    0
                }
            } else if read(call.host, value + 8, 1)?[0] == 0 {
                0
            } else {
                u64::from(u32::from_le_bytes(
                    read(call.host, value, 4)?.try_into().unwrap(),
                )) + 1
            };
        }
        // storeEnumTagSinglePayload(value, whichCase, emptyCases, metadata)
        _ => {
            let (value, case, empty_cases) = (call.x[0], call.x[1] as u32, call.x[2] as u32);
            if size == 16 {
                if case > STRING_EXTRA_INHABITANTS {
                    return Err("Swift enum has more empty cases than String can encode.".into());
                }
                if case != 0 {
                    call.host.write_u64(value, 0)?;
                    call.host.write_u64(value + 8, u64::from(case - 1))?;
                }
            } else if size == 1 {
                if empty_cases > BOOL_EXTRA_INHABITANTS {
                    return Err("Swift enum has more empty cases than Bool can encode.".into());
                }
                if case != 0 {
                    call.host.write(value, &[(case + 1) as u8])?;
                }
            } else if empty_cases != 0 {
                // Int has no extra inhabitants: one tag byte follows the payload, and
                // the payload holds the empty case index.
                if case != 0 {
                    call.host.write_u64(value, u64::from(case - 1))?;
                }
                call.host.write(value + 8, &[u8::from(case != 0)])?;
            }
        }
    }
    Ok(Outcome::Return)
}

// MARK: - Type names and String(describing:)

fn read_u32(host: &dyn SwiftHost, address: u64) -> Result<u32, String> {
    host.read(address, 4)
        .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
        .ok_or_else(|| format!("Swift metadata read outside mapped memory at {address:#x}."))
}

/// Resolves a 32-bit relative pointer; zero means null.
fn relative(host: &dyn SwiftHost, address: u64) -> Result<Option<u64>, String> {
    let offset = read_u32(host, address)? as i32;
    Ok((offset != 0).then(|| address.wrapping_add_signed(offset.into())))
}

/// Resolves a relative indirectable pointer: odd offsets point at a pointer.
fn relative_indirect(host: &dyn SwiftHost, address: u64) -> Result<Option<u64>, String> {
    let offset = read_u32(host, address)? as i32;
    if offset & 1 == 0 {
        return relative(host, address);
    }
    let slot = address.wrapping_add_signed((offset & !1).into());
    Ok(Some(host.read_u64(slot)?).filter(|pointer| *pointer != 0))
}

/// Names of a context descriptor and its parents, outermost (the module) first.
/// Extensions and anonymous contexts contribute no component.
fn context_path(host: &dyn SwiftHost, descriptor: u64) -> Result<Vec<Vec<u8>>, String> {
    let mut path = Vec::new();
    let mut current = Some(descriptor);
    while let Some(context) = current {
        if path.len() > 32 {
            return Err("Swift context descriptor chain is too deep.".into());
        }
        let flags = read_u32(host, context)?;
        if !matches!(flags & 0x1f, CONTEXT_EXTENSION | CONTEXT_ANONYMOUS) {
            let name = relative(host, context + 8)?
                .ok_or_else(|| format!("Swift context descriptor {context:#x} has no name."))?;
            path.push(host.read_c_string(name)?);
        }
        if context == descriptor && flags & CONTEXT_GENERIC != 0 {
            return Err(format!(
                "Generic Swift type {} is not supported here.",
                String::from_utf8_lossy(path.last().map_or(&b"?"[..], |name| name))
            ));
        }
        current = relative_indirect(host, context + 4)?;
    }
    path.reverse();
    Ok(path)
}

fn join_path(path: &[Vec<u8>], qualified: bool) -> Vec<u8> {
    if qualified {
        path.join(&b'.')
    } else {
        path.last().cloned().unwrap_or_default()
    }
}

/// `_typeName(_:qualified:)`: the metatype in x0, `qualified` in x1.
fn type_name_call(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let name = type_name(call.host, call.x[0], call.x[1] & 1 != 0)?;
    [call.x[0], call.x[1]] = abi::make_string(call.host, &name)?;
    Ok(Outcome::Return)
}

fn type_name(host: &dyn SwiftHost, metadata: u64, qualified: bool) -> Result<Vec<u8>, String> {
    type_name_at_depth(host, metadata, qualified, 0)
}

fn type_name_at_depth(
    host: &dyn SwiftHost,
    metadata: u64,
    qualified: bool,
    depth: usize,
) -> Result<Vec<u8>, String> {
    if depth > 16 {
        return Err("Swift type name nests too deeply.".into());
    }
    let nested = |inner: u64| type_name_at_depth(host, inner, qualified, depth + 1);
    match host.read_u64(metadata)? {
        KIND_STRUCT | KIND_ENUM => {
            let path = context_path(host, host.read_u64(metadata + 8)?)?;
            Ok(join_path(&path, qualified))
        }
        KIND_OPTIONAL => {
            let wrapped = nested(host.read_u64(metadata + 16)?)?;
            let prefix: &[u8] = if qualified {
                b"Swift.Optional<"
            } else {
                b"Optional<"
            };
            Ok([prefix, &wrapped, b">"].concat())
        }
        KIND_OBJC_CLASS_WRAPPER => objc_class_name(host, host.read_u64(metadata + 8)?),
        KIND_METATYPE | KIND_EXISTENTIAL_METATYPE => {
            Ok([nested(host.read_u64(metadata + 8)?)?.as_slice(), b".Type"].concat())
        }
        KIND_EXISTENTIAL => existential_name(host, metadata, qualified),
        kind if kind > KIND_LAST_NON_CLASS => class_name(host, metadata, qualified),
        kind => Err(format!(
            "Swift type names for metadata kind {kind:#x} at {metadata:#x} are not supported."
        )),
    }
}

fn is_swift_class(host: &dyn SwiftHost, class: u64) -> Result<bool, String> {
    let bits = host
        .read_u64(class + OBJC_CLASS_DATA_OFFSET)
        .map_err(|_| format!("Objective-C class at {class:#x} is not readable from Swift."))?;
    Ok(bits & OBJC_CLASS_IS_SWIFT != 0)
}

fn class_name(host: &dyn SwiftHost, class: u64, qualified: bool) -> Result<Vec<u8>, String> {
    if is_swift_class(host, class)? {
        let descriptor = host.read_u64(class + CLASS_DESCRIPTION_OFFSET)?;
        if descriptor != 0 {
            return Ok(join_path(&context_path(host, descriptor)?, qualified));
        }
    }
    objc_class_name(host, class)
}

/// The Objective-C runtime name of a class, demangled for Swift classes.
fn objc_class_name(host: &dyn SwiftHost, class: u64) -> Result<Vec<u8>, String> {
    let mut data = host.read_u64(class + OBJC_CLASS_DATA_OFFSET)? & OBJC_CLASS_DATA_MASK;
    if read_u32(host, data)? & OBJC_CLASS_RW_REALIZED != 0 {
        data = host.read_u64(data + 8)?;
    }
    let name = host.read_u64(data + 24)?;
    Ok(display_class_name(&host.read_c_string(name)?))
}

/// `ExistentialTypeMetadata`: flags, protocol count, optional superclass, protocols.
fn existential_name(
    host: &dyn SwiftHost,
    metadata: u64,
    qualified: bool,
) -> Result<Vec<u8>, String> {
    let flags = read_u32(host, metadata + 8)?;
    let count = read_u32(host, metadata + 12)?;
    let swift = |name: &[u8]| -> Vec<u8> {
        if qualified {
            [b"Swift.", name].concat()
        } else {
            name.to_vec()
        }
    };
    if (flags >> 24) & 0x3f == 1 {
        return Ok(swift(b"Error"));
    }
    if count == 0 {
        let class_bound = flags & 0x8000_0000 == 0;
        return Ok(if class_bound {
            swift(b"AnyObject")
        } else {
            b"Any".to_vec()
        });
    }
    if count > 16 {
        return Err("Swift existential has too many protocols.".into());
    }
    let mut protocols = metadata + 16;
    if flags & 0x4000_0000 != 0 {
        protocols += 8;
    }
    let mut names = Vec::new();
    for index in 0..u64::from(count) {
        let protocol = host.read_u64(protocols + 8 * index)?;
        names.push(if protocol & 1 != 0 {
            // An Objective-C protocol_t: isa, then the name.
            host.read_c_string(host.read_u64((protocol & !1) + 8)?)?
        } else {
            join_path(&context_path(host, protocol)?, qualified)
        });
    }
    Ok(names.join(&b" & "[..]))
}

enum Described {
    Text(Vec<u8>),
    /// An Objective-C object whose `-description` provides the text.
    Object(u64),
    /// A Swift value whose `CustomStringConvertible` conformance, if it has one,
    /// provides the text; otherwise `fallback`, or the reflection the simulator
    /// lacks when there is none.
    Conforming {
        value: u64,
        metadata: u64,
        fallback: Option<Vec<u8>>,
    },
}

/// `String(describing:)` for the value at `value` of type `metadata`.
fn describe(
    strings: &State,
    host: &dyn SwiftHost,
    value: u64,
    metadata: u64,
    depth: usize,
) -> Result<Described, String> {
    if depth > 8 {
        return Err("Swift existential nests too deeply.".into());
    }
    if metadata == strings.string_metadata {
        return load_string(host, value).map(Described::Text);
    }
    let kind = host.read_u64(metadata)?;
    match kind {
        KIND_STRUCT => {
            // Generic structs such as Array have no plain path; they describe
            // themselves through their conformance.
            let path = context_path(host, host.read_u64(metadata + 8)?).unwrap_or_default();
            if let [module, name] = path.as_slice()
                && module == b"Swift"
                && let Some(text) = describe_scalar(host, value, name)?
            {
                return Ok(Described::Text(text.into_bytes()));
            }
            Ok(Described::Conforming {
                value,
                metadata,
                fallback: None,
            })
        }
        KIND_ENUM => Ok(Described::Conforming {
            value,
            metadata,
            fallback: None,
        }),
        // `Optional<String>`, as `Optional.description` prints it: `nil` (the
        // String's object word holds extra inhabitant 0) or `Optional("…")`.
        KIND_OPTIONAL if host.read_u64(metadata + 16)? == strings.string_metadata => {
            if host.read_u64(value + 8)? == 0 {
                return Ok(Described::Text(b"nil".to_vec()));
            }
            let text = load_string(host, value)?;
            let mut out = b"Optional(".to_vec();
            super::collections::debug_quote(&String::from_utf8_lossy(&text), &mut out);
            out.push(b')');
            Ok(Described::Text(out))
        }
        KIND_OBJC_CLASS_WRAPPER => describe_object(host, value),
        kind if kind > KIND_LAST_NON_CLASS => describe_object(host, value),
        KIND_METATYPE | KIND_EXISTENTIAL_METATYPE => {
            type_name(host, host.read_u64(value)?, false).map(Described::Text)
        }
        KIND_EXISTENTIAL => {
            let flags = read_u32(host, metadata + 8)?;
            if (flags >> 24) & 0x3f == 1 {
                return describing::describe_error(strings, host, value, depth);
            }
            if flags & 0x8000_0000 == 0 {
                // Class-bound: the object reference comes first.
                return describe_object(host, value);
            }
            // Opaque existential container: three-word buffer, then the metadata.
            let dynamic = host.read_u64(value + 24)?;
            let value_flags = read_u32(host, host.read_u64(dynamic - 8)? + VWT_FLAGS_OFFSET)?;
            let inner = if value_flags & VWT_NON_INLINE != 0 {
                let align_mask = u64::from(value_flags & 0xff);
                let header = (abi::HEAP_OBJECT_HEADER + align_mask) & !align_mask;
                host.read_u64(value)? + header
            } else {
                value
            };
            describe(strings, host, inner, dynamic, depth + 1)
        }
        _ => Err(unsupported_description(
            &type_name(host, metadata, true).unwrap_or_else(|_| format!("kind {kind:#x}").into()),
        )),
    }
}

fn unsupported_description(type_name: &[u8]) -> String {
    format!(
        "String(describing:) of {} needs Swift reflection, which the simulator does not emulate.",
        String::from_utf8_lossy(type_name)
    )
}

/// Formats standard library scalars the way their `description` does.
fn describe_scalar(
    host: &dyn SwiftHost,
    value: u64,
    name: &[u8],
) -> Result<Option<String>, String> {
    let width = match name {
        b"Bool" | b"Int8" | b"UInt8" => 1,
        b"Int16" | b"UInt16" => 2,
        b"Int32" | b"UInt32" | b"Float" => 4,
        b"Int" | b"Int64" | b"UInt" | b"UInt64" | b"Double" => 8,
        _ => return Ok(None),
    };
    let bytes = host
        .read(value, width)
        .ok_or_else(|| format!("Swift value outside mapped memory at {value:#x}."))?;
    let mut raw = [0_u8; 8];
    raw[..width].copy_from_slice(&bytes);
    let bits = u64::from_le_bytes(raw);
    Ok(Some(match name {
        b"Bool" => (if bits & 1 != 0 { "true" } else { "false" }).to_owned(),
        b"Int8" => (bits as i8).to_string(),
        b"Int16" => (bits as i16).to_string(),
        b"Int32" => (bits as i32).to_string(),
        b"Int" | b"Int64" => (bits as i64).to_string(),
        b"Float" => float_description(format!("{:?}", f32::from_bits(bits as u32))),
        b"Double" => float_description(format!("{:?}", f64::from_bits(bits))),
        _ => bits.to_string(),
    }))
}

/// Adapts Rust's shortest float formatting to Swift's (`1e+16`, `nan`).
fn float_description(text: String) -> String {
    if text == "NaN" {
        return "nan".into();
    }
    match text.split_once('e') {
        Some((mantissa, exponent)) if !exponent.starts_with('-') => {
            format!("{mantissa}e+{exponent}")
        }
        _ => text,
    }
}

/// Describes the class instance referenced at `value`: pure Swift classes use
/// their `CustomStringConvertible` conformance or print their qualified name, and
/// anything with Objective-C ancestry uses `-description`.
fn describe_object(host: &dyn SwiftHost, value: u64) -> Result<Described, String> {
    let object = host.read_u64(value)?;
    if object == 0 {
        return Err("String(describing:) received a null object reference.".into());
    }
    let Ok(class) = host.read_u64(object) else {
        // Host-side Foundation objects have no guest memory.
        return Ok(Described::Object(object));
    };
    let mut current = class;
    for _ in 0..64 {
        match is_swift_class(host, current) {
            Ok(true) => match host.read_u64(current + 8)? {
                0 => return pure_swift_object(host, value, class),
                superclass => current = superclass,
            },
            Ok(false) => {
                let root = objc_class_name(host, current)?;
                if root == b"Swift._SwiftObject" || root == b"SwiftObject" {
                    return pure_swift_object(host, value, class);
                }
                return Ok(Described::Object(object));
            }
            Err(_) => return Ok(Described::Object(object)),
        }
    }
    Err("Swift class hierarchy is too deep.".into())
}

fn pure_swift_object(host: &dyn SwiftHost, value: u64, class: u64) -> Result<Described, String> {
    Ok(Described::Conforming {
        value,
        metadata: class,
        fallback: Some(class_name(host, class, true)?),
    })
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::super::{SWIFT_DATA_BASE, SWIFT_STUB_BASE};
    use super::*;

    const GUEST: u64 = 0x9000_0000;
    const SELF: u64 = 0x9100_0000;

    fn string_in(host: &mut TestHost, text: &[u8]) -> [u64; 2] {
        abi::make_string(host, text).unwrap()
    }

    /// Maps a 16-byte String slot holding `text` at `address`.
    fn slot(host: &mut TestHost, address: u64, text: &[u8]) {
        let [low, high] = string_in(host, text);
        let bytes: Vec<u8> = [low, high].iter().flat_map(|w| w.to_le_bytes()).collect();
        host.map(address, &bytes);
    }

    fn symbol(state: &SwiftState, name: &str) -> u64 {
        state.data_symbol(name).unwrap()
    }

    /// Runs `name` with `self_text` in a String slot at x20.
    fn run_on_slot(
        name: &str,
        args: &[u64],
        self_text: &[u8],
        setup: impl FnOnce(&mut SwiftState, &mut TestHost),
    ) -> (Result<u64, String>, [u64; 32], SwiftState, TestHost) {
        let mut registers = args.to_vec();
        registers.resize(21, 0);
        registers[20] = SELF;
        run(name, &registers, |state, host| {
            slot(host, SELF, self_text);
            setup(state, host);
        })
    }

    fn resume_with(
        state: &mut SwiftState,
        host: &mut TestHost,
        x: &mut [u64; 32],
    ) -> Result<u64, String> {
        let mut v = [[0; 16]; 32];
        state.resume(&mut SwiftCall {
            name: "resume",
            x,
            v: &mut v,
            sp: 0,
            tid: 0,
            host,
        })
    }

    #[test]
    fn literals_become_small_or_immortal_strings() {
        for text in [
            &b"dev.flutter"[..],
            b"dev.flutter.pigeon.PathProviderApi.getDirectoryPath",
        ] {
            let (result, x, _, host) = run(LITERAL, &[GUEST, text.len() as u64, 1], |_, host| {
                host.map(GUEST, text);
            });
            assert_eq!(result.unwrap(), 0x1234);
            assert_eq!(abi::read_string(&host, [x[0], x[1]]).unwrap(), text);
            if text.len() > 15 {
                // Long literals keep pointing at the guest's constant bytes.
                assert_eq!(x[1] & ((1 << 60) - 1), GUEST - 32);
            }
        }
    }

    #[test]
    fn count_returns_grapheme_clusters() {
        for (text, expected) in [
            ("", 0),
            ("Documents", 9),
            ("/var/mobile/Containers/Data/Application", 39),
            ("cafe\u{301}", 4),
            ("🇫🇷🇯🇵 flags", 8),
            ("👩‍👩‍👧 family", 8),
        ] {
            let value = abi::literal_string(text.as_bytes(), GUEST);
            let (result, x, ..) = run(COUNT, &value, |_, host| {
                host.map(GUEST, text.as_bytes());
            });
            result.unwrap();
            assert_eq!(x[0], expected, "{text}");
        }
    }

    #[test]
    fn append_grows_across_the_small_boundary() {
        for (start, extra) in [
            (&b"abc"[..], &b"def"[..]),
            (b"0123456789", b"abcdefghij"),
            (b"/private/var/mobile/Library", b"/Caches"),
            ("caf".as_bytes(), "é au lait".as_bytes()),
            (b"unchanged", b""),
        ] {
            let other = abi::literal_string(extra, GUEST);
            let (result, _, _, host) = run_on_slot(APPEND, &other, start, |_, host| {
                host.map(GUEST, extra);
            });
            result.unwrap();
            let words = load_words(&host, SELF).unwrap();
            let expected = [start, extra].concat();
            assert_eq!(abi::read_string(&host, words).unwrap(), expected);
            let small = words[1] & (1 << 61) != 0;
            assert_eq!(small, expected.len() <= 15);
            if small {
                let ascii = words[1] >> 60 == 0xe;
                assert_eq!(ascii, expected.is_ascii());
            }
        }
    }

    #[test]
    fn interpolation_builds_a_string_end_to_end() {
        // var s = DefaultStringInterpolation(literalCapacity: 9, interpolationCount: 3)
        let (_, x, ..) = run(INTERPOLATION_INIT, &[9, 3], |_, _| {});
        assert_eq!([x[0], x[1]], EMPTY_STRING);

        let (result, _, mut state, mut host) =
            run_on_slot(APPEND_LITERAL, &EMPTY_STRING, b"", |_, _| {});
        result.unwrap();
        let call = |state: &mut SwiftState,
                    host: &mut TestHost,
                    name: &str,
                    args: &[u64]|
         -> (Result<u64, String>, [u64; 32]) {
            let mut x = [0; 32];
            x[..args.len()].copy_from_slice(args);
            x[20] = SELF;
            x[30] = 0x1234;
            let mut v = [[0; 16]; 32];
            let result = state
                .call(&mut SwiftCall {
                    name,
                    x: &mut x,
                    v: &mut v,
                    sp: 0,
                    tid: 0,
                    host,
                })
                .unwrap();
            (result, x)
        };
        // s.appendLiteral("dir: ")
        let literal = string_in(&mut host, b"dir: ");
        call(&mut state, &mut host, APPEND_LITERAL, &literal)
            .0
            .unwrap();
        // s.appendInterpolation(path) with path: String (CustomStringConvertible)
        slot(&mut host, GUEST, b"/Library/Application Support");
        let string_metadata = symbol(&state, STRING_METADATA);
        let describable = symbol(&state, "_$sSSs23CustomStringConvertiblesWP");
        let (result, _) = call(
            &mut state,
            &mut host,
            APPEND_STREAMABLE,
            &[GUEST, string_metadata, describable, 0],
        );
        assert_eq!(result.unwrap(), 0x1234);
        // s.appendInterpolation(count) through the unconstrained overload
        host.map(GUEST + 0x100, &(-42_i64).to_le_bytes());
        let int_metadata = symbol(&state, INT_METADATA);
        call(
            &mut state,
            &mut host,
            APPEND_ANY,
            &[GUEST + 0x100, int_metadata],
        )
        .0
        .unwrap();
        // s.appendInterpolation(value) whose description is a guest witness
        let guest_witness = 0xa000_0000;
        host.map(GUEST + 0x200, &[0; 16]);
        let table: Vec<u8> = [0_u64, guest_witness]
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect();
        host.map(GUEST + 0x300, &table);
        let (result, mut x) = call(
            &mut state,
            &mut host,
            APPEND_DESCRIBABLE,
            &[GUEST + 0x200, 0xb000_0000, GUEST + 0x300],
        );
        assert_eq!(result.unwrap(), guest_witness);
        assert_eq!(
            [x[0], x[1], x[20], x[30]],
            [
                0xb000_0000,
                GUEST + 0x300,
                GUEST + 0x200,
                super::super::SWIFT_CONTINUATION_RETURN
            ]
        );
        // The guest returns "!" and the host frame resumes.
        [x[0], x[1]] = string_in(&mut host, "✓".as_bytes());
        x[20] = 0;
        assert_eq!(resume_with(&mut state, &mut host, &mut x).unwrap(), 0x1234);
        assert_eq!(x[20], SELF);
        // String(stringInterpolation: s)
        let built = load_words(&host, SELF).unwrap();
        let (result, x) = call(&mut state, &mut host, FROM_INTERPOLATION, &built);
        result.unwrap();
        assert_eq!(
            String::from_utf8(abi::read_string(&host, [x[0], x[1]]).unwrap()).unwrap(),
            "dir: /Library/Application Support-42✓"
        );
    }

    #[test]
    fn objective_c_objects_interpolate_through_description() {
        // A plain Objective-C class (no Swift bits) behind a wrapper metadata.
        let (result, x, mut state, mut host) =
            run_on_slot(APPEND_ANY, &[GUEST, GUEST + 0x100], b"<", |_, host| {
                host.map(GUEST, &0x9200_0000_u64.to_le_bytes()); // the object pointer
                let wrapper: Vec<u8> = [KIND_OBJC_CLASS_WRAPPER, 0x9300_0000]
                    .iter()
                    .flat_map(|w| w.to_le_bytes())
                    .collect();
                host.map(GUEST + 0x100, &wrapper);
            });
        let msg_send = state.strings.msg_send;
        assert_eq!(result.unwrap(), msg_send);
        assert_eq!(x[0], 0x9200_0000);
        assert_eq!(host.read_c_string(x[1]).unwrap(), b"description");
        let mut x = x;
        x[0] = 0x9400_0000; // the NSString
        assert_eq!(
            resume_with(&mut state, &mut host, &mut x).unwrap(),
            msg_send
        );
        assert_eq!(host.read_c_string(x[1]).unwrap(), b"UTF8String");
        host.map(0x9500_0000, b"NSObject>\0");
        x[0] = 0x9500_0000;
        assert_eq!(resume_with(&mut state, &mut host, &mut x).unwrap(), 0x1234);
        assert_eq!(load_string(&host, SELF).unwrap(), b"<NSObject>");
    }

    #[test]
    fn unsupported_values_report_a_clear_error() {
        let (result, ..) = run_on_slot(APPEND_ANY, &[GUEST, GUEST + 0x100], b"", |_, host| {
            host.map(GUEST, &[0; 16]);
            host.map(GUEST + 0x100, &0x301_u64.to_le_bytes()); // a tuple
        });
        assert!(result.unwrap_err().contains("needs Swift reflection"));
    }

    #[test]
    fn metadata_and_witness_tables_match_the_swift_abi() {
        let (state, data) = SwiftState::install().unwrap();
        let host = TestHost::new(data);
        let string = symbol(&state, STRING_METADATA);
        let int = symbol(&state, INT_METADATA);
        let boolean = symbol(&state, BOOL_METADATA);
        for (metadata, name, size, flags, extra) in [
            (
                string,
                &b"String"[..],
                16,
                STRING_VWT_FLAGS,
                STRING_EXTRA_INHABITANTS,
            ),
            (int, b"Int", 8, INT_VWT_FLAGS, 0),
            (boolean, b"Bool", 1, BOOL_VWT_FLAGS, BOOL_EXTRA_INHABITANTS),
        ] {
            assert_eq!(host.read_u64(metadata).unwrap(), KIND_STRUCT);
            let vwt = host.read_u64(metadata - 8).unwrap();
            for index in 0..8 {
                let function = host.read_u64(vwt + 8 * index).unwrap();
                assert!(function >= SWIFT_STUB_BASE, "witness {index}");
            }
            assert_eq!(host.read_u64(vwt + 64).unwrap(), size);
            assert_eq!(host.read_u64(vwt + 72).unwrap(), size);
            assert_eq!(read_u32(&host, vwt + 80).unwrap(), flags);
            assert_eq!(read_u32(&host, vwt + 84).unwrap(), extra);
            let descriptor = host.read_u64(metadata + 8).unwrap();
            assert_eq!(read_u32(&host, descriptor).unwrap(), 0x51);
            assert_eq!(read_u32(&host, descriptor + 20).unwrap(), 1);
            assert_eq!(read_u32(&host, descriptor + 24).unwrap(), 2);
            assert_eq!(
                context_path(&host, descriptor).unwrap(),
                [b"Swift".to_vec(), name.to_vec()]
            );
            assert_eq!(
                type_name(&host, metadata, true).unwrap(),
                [b"Swift.", name].concat()
            );
            assert_eq!(type_name(&host, metadata, false).unwrap(), name);
        }
        let stubs: std::collections::BTreeMap<_, _> = state.stubs().collect();
        let entries = |table: &str| -> Vec<u64> {
            let table = symbol(&state, table);
            (0..5)
                .map(|i| host.read_u64(table + 8 * i).unwrap())
                .collect()
        };
        // Each table starts with its conformance descriptor, which points back at it.
        for (table, conformance, descriptor) in [
            (
                "_$sSSs23CustomStringConvertiblesWP",
                "_$sSSs23CustomStringConvertiblesMc",
                "_$sSSMn",
            ),
            (
                "_$sSSs20TextOutputStreamablesWP",
                "_$sSSs20TextOutputStreamablesMc",
                "_$sSSMn",
            ),
            ("_$sSiSQsWP", "_$sSiSQsMc", "_$sSiMn"),
            ("_$sSiSHsWP", "_$sSiSHsMc", "_$sSiMn"),
        ] {
            let conformance = symbol(&state, conformance);
            assert_eq!(entries(table)[0], conformance);
            assert_eq!(
                relative(&host, conformance + 4).unwrap(),
                Some(symbol(&state, descriptor))
            );
            assert_eq!(
                relative(&host, conformance + 8).unwrap(),
                Some(symbol(&state, table))
            );
        }
        let describable = symbol(&state, "_$sSSs23CustomStringConvertiblesMc");
        assert_eq!(
            relative(&host, describable).unwrap(),
            Some(symbol(&state, "_$ss23CustomStringConvertibleMp"))
        );
        assert_eq!(
            stubs[&entries("_$sSSs23CustomStringConvertiblesWP")[1]],
            STRING_DESCRIPTION
        );
        assert_eq!(
            stubs[&entries("_$sSSs20TextOutputStreamablesWP")[1]],
            STRING_WRITE
        );
        assert_eq!(stubs[&entries("_$sSiSQsWP")[1]], INT_EQUALS);
        let hashable = entries("_$sSiSHsWP");
        assert_eq!(hashable[1], symbol(&state, "_$sSiSQsWP"));
        assert_eq!(
            [
                stubs[&hashable[2]],
                stubs[&hashable[3]],
                stubs[&hashable[4]]
            ],
            [INT_HASH_VALUE, INT_HASH_INTO, INT_RAW_HASH]
        );
        assert!(string > SWIFT_DATA_BASE);
    }

    #[test]
    fn metadata_accessors_return_complete_metadata() {
        let (_, x, state, _) = run(STRING_ACCESSOR, &[0], |_, _| {});
        assert_eq!([x[0], x[1]], [symbol(&state, STRING_METADATA), 0]);
        let (_, x, state, _) = run(INT_ACCESSOR, &[0], |_, _| {});
        assert_eq!(x[0], symbol(&state, INT_METADATA));
        let (_, x, state, _) = run(BOOL_ACCESSOR, &[0], |_, _| {});
        assert_eq!([x[0], x[1]], [symbol(&state, BOOL_METADATA), 0]);
    }

    #[test]
    fn string_witnesses_describe_and_write() {
        let long = b"/Users/ycode/Library/Developer/CoreSimulator";
        let (result, x, _, host) = run_on_slot(STRING_DESCRIPTION, &[], long, |_, _| {});
        result.unwrap();
        assert_eq!([x[0], x[1]], load_words(&host, SELF).unwrap());
        assert_eq!(abi::read_string(&host, [x[0], x[1]]).unwrap(), long);

        // Writing into a String stream appends directly.
        let (state, _) = SwiftState::install().unwrap();
        let string_metadata = symbol(&state, STRING_METADATA);
        let (result, _, _, host) = run_on_slot(
            STRING_WRITE,
            &[GUEST, string_metadata, 0],
            b"tail",
            |_, host| {
                slot(host, GUEST, b"head-");
            },
        );
        result.unwrap();
        assert_eq!(load_string(&host, GUEST).unwrap(), b"head-tail");

        // A guest stream: write(_:) is the fourth table entry, the stream in x20.
        let (result, mut x, mut state, mut host) = run_on_slot(
            STRING_WRITE,
            &[GUEST, 0xb000_0000, GUEST + 0x100],
            b"tail",
            |_, host| {
                slot(host, GUEST, b"");
                let table: Vec<u8> = [0_u64, 1, 2, 0xa000_0000]
                    .iter()
                    .flat_map(|w| w.to_le_bytes())
                    .collect();
                host.map(GUEST + 0x100, &table);
            },
        );
        assert_eq!(result.unwrap(), 0xa000_0000);
        assert_eq!(abi::read_string(&host, [x[0], x[1]]).unwrap(), b"tail");
        assert_eq!([x[2], x[3], x[20]], [0xb000_0000, GUEST + 0x100, GUEST]);
        assert_eq!(resume_with(&mut state, &mut host, &mut x).unwrap(), 0x1234);
        assert_eq!(x[20], SELF);
    }

    #[test]
    fn int_hashable_and_equatable_witnesses_agree() {
        let value = 0x1234_5678_u64;
        let with_self = |name: &str, args: &[u64]| {
            let mut registers = args.to_vec();
            registers.resize(21, 0);
            registers[20] = GUEST;
            run(name, &registers, |_, host| {
                host.map(GUEST, &value.to_le_bytes());
                host.map(GUEST + 0x100, &[0; abi::HASHER_SIZE]);
                Hasher::default().store(host, GUEST + 0x100).unwrap();
            })
        };
        let (_, x, ..) = with_self(INT_HASH_VALUE, &[]);
        let hash_value = x[0] as i64;
        assert_eq!(hash_value, Hasher::hash_u64(0, value));
        let (_, x, ..) = with_self(INT_RAW_HASH, &[7]);
        assert_eq!(x[0] as i64, Hasher::hash_u64(7, value));
        assert_ne!(x[0] as i64, hash_value);
        let (result, _, _, host) = with_self(INT_HASH_INTO, &[GUEST + 0x100]);
        result.unwrap();
        // hash(into:) on a fresh Hasher then finalize gives hashValue.
        assert_eq!(
            Hasher::load(&host, GUEST + 0x100).unwrap().finalize(),
            hash_value
        );

        for (lhs, rhs, equal) in [(5_u64, 5_u64, 1), (5, 6, 0)] {
            let (_, x, ..) = run(INT_EQUALS, &[GUEST, GUEST + 8], |_, host| {
                let bytes: Vec<u8> = [lhs, rhs].iter().flat_map(|w| w.to_le_bytes()).collect();
                host.map(GUEST, &bytes);
            });
            assert_eq!(x[0], equal);
        }
    }

    #[test]
    fn value_witnesses_copy_and_encode_optional_tags() {
        let witness = |name: &str, args: &[u64], memory: &[u8]| {
            let (result, x, _, host) = run(name, args, |_, host| {
                host.map(GUEST, memory);
            });
            result.unwrap();
            (x[0], host.read(GUEST, memory.len()).unwrap())
        };
        let mut memory = vec![0_u8; 48];
        memory[16..32].copy_from_slice(&[7; 16]);
        let (dest, bytes) = witness(STRING_WITNESSES[2], &[GUEST, GUEST + 16], &memory);
        assert_eq!(dest, GUEST);
        assert_eq!(&bytes[..16], &[7; 16]);
        let (_, bytes) = witness(INT_WITNESSES[4], &[GUEST, GUEST + 16], &memory);
        assert_eq!(&bytes[..16], &[[7; 8], [0; 8]].concat());

        // String?? .none: the _object word holds extra inhabitant 1.
        let (_, bytes) = witness(STRING_WITNESSES[7], &[GUEST, 2, 2], &memory);
        assert_eq!(&bytes[..16], &[[0; 8], 1_u64.to_le_bytes()].concat());
        let mut none = vec![0_u8; 16];
        none[8] = 1;
        assert_eq!(witness(STRING_WITNESSES[6], &[GUEST, 2], &none).0, 2);
        assert_eq!(witness(STRING_WITNESSES[6], &[GUEST, 2], &[0; 16]).0, 1);
        let mut payload = vec![0_u8; 16];
        payload[..8].copy_from_slice(&EMPTY_STRING[0].to_le_bytes());
        payload[8..].copy_from_slice(&EMPTY_STRING[1].to_le_bytes());
        assert_eq!(witness(STRING_WITNESSES[6], &[GUEST, 1], &payload).0, 0);

        // Int? .none: an extra tag byte of 1 after the payload.
        let (_, bytes) = witness(INT_WITNESSES[7], &[GUEST, 1, 1], &[0xff; 9]);
        assert_eq!(bytes, [[0; 8].as_slice(), &[1]].concat());
        assert_eq!(witness(INT_WITNESSES[6], &[GUEST, 1], &bytes).0, 1);
        let (_, bytes) = witness(
            INT_WITNESSES[7],
            &[GUEST, 0, 1],
            &[5, 0, 0, 0, 0, 0, 0, 0, 1],
        );
        assert_eq!(bytes, [5, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(witness(INT_WITNESSES[6], &[GUEST, 1], &bytes).0, 0);

        // Bool copies one byte; its extra inhabitants are the bytes 2 through 255.
        let (_, bytes) = witness(BOOL_WITNESSES[2], &[GUEST, GUEST + 1], &[0xaa, 1, 0xbb]);
        assert_eq!(bytes, [1, 1, 0xbb]);
        // Bool?? .none of the outer Optional is inhabitant 1, the byte 3.
        let (_, bytes) = witness(BOOL_WITNESSES[7], &[GUEST, 2, 2], &[0]);
        assert_eq!(bytes, [3]);
        assert_eq!(witness(BOOL_WITNESSES[6], &[GUEST, 2], &[3]).0, 2);
        assert_eq!(witness(BOOL_WITNESSES[6], &[GUEST, 2], &[2]).0, 1);
        assert_eq!(witness(BOOL_WITNESSES[6], &[GUEST, 2], &[1]).0, 0);
        assert_eq!(witness(BOOL_WITNESSES[6], &[GUEST, 0], &[2]).0, 0);
        // Storing the payload case leaves the value alone.
        let (_, bytes) = witness(BOOL_WITNESSES[7], &[GUEST, 0, 1], &[1]);
        assert_eq!(bytes, [1]);
        let (result, ..) = run(BOOL_WITNESSES[6], &[GUEST, 255], |_, host| {
            host.map(GUEST, &[0]);
        });
        assert!(result.is_err());
    }


    /// Builds a context descriptor chain `Module.Outer.Inner` in mapped memory.
    fn map_nominal(host: &mut TestHost, base: u64, kind_flags: u32) -> u64 {
        let mut bytes = vec![0_u8; 0x100];
        let mut put_u32 = |offset: usize, value: u32| {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        };
        // Module at +0, Outer struct at +0x20, Inner at +0x40, names from +0x80.
        put_u32(0, 0);
        put_u32(8, (0x80 - 8) as u32);
        put_u32(0x20, 0x51);
        put_u32(0x24, (0_i32 - 0x24) as u32);
        put_u32(0x28, (0x88 - 0x28) as u32);
        put_u32(0x40, kind_flags);
        put_u32(0x44, (0x20_i32 - 0x44) as u32);
        put_u32(0x48, (0x90 - 0x48) as u32);
        bytes[0x80..0x86].copy_from_slice(b"Probe\0");
        bytes[0x88..0x8e].copy_from_slice(b"Outer\0");
        bytes[0x90..0x96].copy_from_slice(b"Inner\0");
        host.map(base, &bytes);
        base + 0x40
    }

    fn type_name_of(
        metadata: u64,
        qualified: bool,
        setup: impl FnOnce(&mut TestHost),
    ) -> Result<String, String> {
        let (result, x, _, host) = run(TYPE_NAME, &[metadata, u64::from(qualified)], |_, host| {
            setup(host)
        });
        result?;
        Ok(String::from_utf8(abi::read_string(&host, [x[0], x[1]]).unwrap()).unwrap())
    }

    #[test]
    fn type_names_cover_structs_classes_and_wrappers() {
        let (state, _) = SwiftState::install().unwrap();
        let string = symbol(&state, STRING_METADATA);
        assert_eq!(type_name_of(string, true, |_| {}).unwrap(), "Swift.String");
        assert_eq!(type_name_of(string, false, |_| {}).unwrap(), "String");

        // A nested guest struct.
        let metadata = GUEST + 0x1000;
        let nested = |host: &mut TestHost| {
            let descriptor = map_nominal(host, GUEST, 0x51);
            let words: Vec<u8> = [KIND_STRUCT, descriptor]
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect();
            host.map(metadata, &words);
        };
        assert_eq!(
            type_name_of(metadata, true, nested).unwrap(),
            "Probe.Outer.Inner"
        );
        assert_eq!(type_name_of(metadata, false, nested).unwrap(), "Inner");
        let generic = |host: &mut TestHost| {
            let descriptor = map_nominal(host, GUEST, 0xd1);
            let words: Vec<u8> = [KIND_STRUCT, descriptor]
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect();
            host.map(metadata, &words);
        };
        assert!(
            type_name_of(metadata, true, generic)
                .unwrap_err()
                .contains("Generic")
        );

        // A Swift class: Swift bits in the data word and the descriptor at +64.
        let swift_class = |host: &mut TestHost| {
            let descriptor = map_nominal(host, GUEST, 0x50);
            let mut class = vec![0_u8; 80];
            class[..8].copy_from_slice(&0x9999_0000_u64.to_le_bytes()); // metaclass isa
            class[32..40].copy_from_slice(&2_u64.to_le_bytes());
            class[64..72].copy_from_slice(&descriptor.to_le_bytes());
            host.map(metadata, &class);
        };
        assert_eq!(
            type_name_of(metadata, true, swift_class).unwrap(),
            "Probe.Outer.Inner"
        );

        // A plain Objective-C class behind a 0x305 wrapper.
        let wrapper = |host: &mut TestHost| {
            map_objc_class(host, GUEST, b"NSURL\0");
            let words: Vec<u8> = [KIND_OBJC_CLASS_WRAPPER, GUEST]
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect();
            host.map(metadata, &words);
        };
        assert_eq!(type_name_of(metadata, true, wrapper).unwrap(), "NSURL");

        // Optional<String> and String.Type.
        let optional = |host: &mut TestHost| {
            let words: Vec<u8> = [KIND_OPTIONAL, 0, string]
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect();
            host.map(metadata, &words);
        };
        assert_eq!(
            type_name_of(metadata, true, optional).unwrap(),
            "Swift.Optional<Swift.String>"
        );
        let metatype = |host: &mut TestHost| {
            let words: Vec<u8> = [KIND_METATYPE, string]
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect();
            host.map(metadata, &words);
        };
        assert_eq!(
            type_name_of(metadata, false, metatype).unwrap(),
            "String.Type"
        );
        // Any
        let any = |host: &mut TestHost| {
            let words: Vec<u8> = [KIND_EXISTENTIAL, 0x8000_0000]
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect();
            host.map(metadata, &words);
        };
        assert_eq!(type_name_of(metadata, true, any).unwrap(), "Any");
    }

    /// Maps an unrealized Objective-C class with its class_ro_t and name.
    fn map_objc_class(host: &mut TestHost, class: u64, name: &[u8]) {
        let mut bytes = vec![0_u8; 0x100];
        bytes[32..40].copy_from_slice(&(class + 0x40).to_le_bytes());
        bytes[0x40 + 24..0x40 + 32].copy_from_slice(&(class + 0x80).to_le_bytes());
        bytes[0x80..0x80 + name.len()].copy_from_slice(name);
        host.map(class, &bytes);
    }

    #[test]
    fn interpolating_any_existentials_and_swift_objects() {
        // "\(value)" where value: Any holds an Int inline.
        let (state, _) = SwiftState::install().unwrap();
        let int = symbol(&state, INT_METADATA);
        let (result, _, _, host) =
            run_on_slot(APPEND_ANY, &[GUEST, GUEST + 0x100], b"n=", |_, host| {
                let container: Vec<u8> = [7_u64, 0, 0, int]
                    .iter()
                    .flat_map(|w| w.to_le_bytes())
                    .collect();
                host.map(GUEST, &container);
                let any: Vec<u8> = [KIND_EXISTENTIAL, 0x8000_0000]
                    .iter()
                    .flat_map(|w| w.to_le_bytes())
                    .collect();
                host.map(GUEST + 0x100, &any);
            });
        result.unwrap();
        assert_eq!(load_string(&host, SELF).unwrap(), b"n=7");

        // A pure Swift class instance without a CustomStringConvertible conformance
        // prints its qualified name, after the conformance lookup finds none.
        let (mut state, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        slot(&mut host, SELF, b"");
        let descriptor = map_nominal(&mut host, GUEST, 0x50);
        let mut class = vec![0_u8; 80];
        class[..8].copy_from_slice(&0x9999_0000_u64.to_le_bytes()); // metaclass isa
        class[32..40].copy_from_slice(&2_u64.to_le_bytes());
        class[64..72].copy_from_slice(&descriptor.to_le_bytes());
        host.map(GUEST + 0x1000, &class);
        host.map(GUEST + 0x2000, &(GUEST + 0x1000).to_le_bytes()); // object isa
        host.map(GUEST + 0x800, &(GUEST + 0x2000).to_le_bytes()); // the reference
        let mut x = [0; 32];
        [x[0], x[1], x[20]] = [GUEST + 0x800, GUEST + 0x1000, SELF];
        run_guest(&mut state, &mut host, APPEND_ANY, &mut x, &mut |_, _, _| {}).unwrap();
        assert_eq!(load_string(&host, SELF).unwrap(), b"Probe.Outer.Inner");

        // Bool and Double from guest-provided Swift metadata names.
        assert_eq!(float_description(format!("{:?}", 1e16_f64)), "1e+16");
        assert_eq!(float_description(format!("{:?}", 1.0_f64)), "1.0");
        assert_eq!(float_description(format!("{:?}", 0.1_f32)), "0.1");
    }

    #[test]
    fn bool_and_double_have_metadata_and_value_witnesses() {
        let (state, data) = SwiftState::install().unwrap();
        let host = TestHost::new(data);
        for (symbol, accessor, size, flags, extra) in [
            (BOOL_METADATA, BOOL_ACCESSOR, 1, BOOL_VWT_FLAGS, 254),
            (DOUBLE_METADATA, DOUBLE_ACCESSOR, 8, INT_VWT_FLAGS, 0),
        ] {
            let metadata = symbol_in(&state, symbol);
            assert_eq!(host.read_u64(metadata).unwrap(), KIND_STRUCT);
            let vwt = host.read_u64(metadata - 8).unwrap();
            assert_eq!(host.read_u64(vwt + 64).unwrap(), size);
            assert_eq!(read_u32(&host, vwt + 80).unwrap(), flags);
            assert_eq!(read_u32(&host, vwt + 84).unwrap(), extra);
            let (result, x, ..) = run(accessor, &[0], |_, _| {});
            result.unwrap();
            assert_eq!(x[0], metadata);
        }

        // Bool? .none is 2; Bool?? .none is 3.
        let memory = [1_u8];
        let (result, _, _, host) = run(BOOL_WITNESSES[7], &[GUEST, 2, 2], |_, host| {
            host.map(GUEST, &memory);
        });
        result.unwrap();
        assert_eq!(host.read(GUEST, 1).unwrap(), [3]);
        for (byte, tag) in [(0_u8, 0), (1, 0), (2, 1), (3, 2), (4, 0)] {
            let (result, x, ..) = run(BOOL_WITNESSES[6], &[GUEST, 2], |_, host| {
                host.map(GUEST, &[byte]);
            });
            result.unwrap();
            assert_eq!(x[0], tag, "Bool byte {byte}");
        }
        // Doubles copy their bits.
        let bits = 2.5_f64.to_bits().to_le_bytes();
        let (result, _, _, host) = run(DOUBLE_WITNESSES[2], &[GUEST, GUEST + 8], |_, host| {
            host.map(GUEST, &[0; 8]);
            host.map(GUEST + 8, &bits);
        });
        result.unwrap();
        assert_eq!(host.read(GUEST, 8).unwrap(), bits);
    }

    fn symbol_in(state: &SwiftState, name: &str) -> u64 {
        state.data_symbol(name).unwrap()
    }

    #[test]
    fn string_hashable_witnesses_agree_with_each_other() {
        let text = b"flutter.counter";
        let (result, x, ..) = run_on_slot(STRING_HASH_VALUE, &[], text, |_, _| {});
        result.unwrap();
        assert_eq!(x[0] as i64, string_hash(0, text));
        let (result, x, ..) = run_on_slot(STRING_RAW_HASH, &[7], text, |_, _| {});
        result.unwrap();
        assert_eq!(x[0] as i64, string_hash(7, text));
        assert_ne!(string_hash(7, text), string_hash(7, b"flutter.counte"));

        // hash(into:) feeds the same bytes as _rawHashValue(seed:).
        let (result, _, _, host) = run_on_slot(STRING_HASH_INTO, &[GUEST], text, |_, host| {
            host.map(GUEST, &[0; abi::HASHER_SIZE]);
            Hasher::seeded(7).store(host, GUEST).unwrap();
        });
        result.unwrap();
        let hasher = Hasher::load(&host, GUEST).unwrap();
        assert_eq!(hasher.finalize(), string_hash(7, text));

        for (other, equal) in [(&b"flutter.counter"[..], 1), (b"flutter.count", 0)] {
            let (result, x, ..) = run(STRING_EQUALS, &[SELF, GUEST], |_, host| {
                slot(host, SELF, text);
                slot(host, GUEST, other);
            });
            result.unwrap();
            assert_eq!(x[0], equal);
        }
        let (state, _) = SwiftState::install().unwrap();
        let table = symbol_in(&state, "_$sSSSHsWP");
        assert_eq!(symbol_in(&state, "_$sSSSQsWP") % 8, 0);
        assert_ne!(table, 0);
    }

    #[test]
    fn has_prefix_compares_utf8_bytes() {
        for (prefix, text, expected) in [
            (&b"flutter."[..], &b"flutter.name"[..], 1),
            (b"flutter.", b"other.name", 0),
            (b"", b"anything", 1),
            (b"a long prefix that is not small", b"a long prefix", 0),
            (b"caf\xc3\xa9", b"caf\xc3\xa9 au lait", 1),
        ] {
            let mut scratch = TestHost::new(Vec::new());
            let prefix_words = string_in(&mut scratch, prefix);
            let text_words = string_in(&mut scratch, text);
            let args = [
                prefix_words[0],
                prefix_words[1],
                text_words[0],
                text_words[1],
            ];
            let (result, x, ..) = run(HAS_PREFIX, &args, |_, host| {
                // The test heap is deterministic, so long strings land at the same
                // addresses in the host under test.
                assert_eq!(string_in(host, prefix), prefix_words);
                assert_eq!(string_in(host, text), text_words);
            });
            result.unwrap();
            assert_eq!(x[0], expected);
        }
    }

    #[test]
    fn static_equals_compares_two_register_strings() {
        for (lhs, rhs, expected) in [
            (&b"tick"[..], &b"tick"[..], 1),
            (b"tick", b"tock", 0),
            (b"", b"", 1),
            (
                b"a long string that is not small",
                b"a long string that is not small",
                1,
            ),
            (
                b"a long string that is not small",
                b"a long string that is not smalL",
                0,
            ),
        ] {
            let mut scratch = TestHost::new(Vec::new());
            let lhs_words = string_in(&mut scratch, lhs);
            let rhs_words = string_in(&mut scratch, rhs);
            let args = [lhs_words[0], lhs_words[1], rhs_words[0], rhs_words[1]];
            let (result, x, ..) = run(EQUALS, &args, |_, host| {
                assert_eq!(string_in(host, lhs), lhs_words);
                assert_eq!(string_in(host, rhs), rhs_words);
            });
            result.unwrap();
            assert_eq!(x[0], expected);
        }
    }

    #[test]
    fn int_description_formats_decimal() {
        let (state, data) = SwiftState::install().unwrap();
        let host = TestHost::new(data);
        // The conformance's witness table holds the description getter.
        let table = symbol(&state, "_$sSis23CustomStringConvertiblesWP");
        let getter = host.read_u64(table + 8).unwrap();
        assert_eq!(state.stubs.get(&getter), Some(&INT_DESCRIPTION));
        for (value, text) in [
            (42_i64, &b"42"[..]),
            (-7, b"-7"),
            (i64::MIN, b"-9223372036854775808"),
        ] {
            let (result, x, _, host) = run(
                INT_DESCRIPTION,
                &[0; 20].iter().copied().chain([SELF]).collect::<Vec<_>>(),
                |_, host| {
                    host.map(SELF, &value.to_le_bytes());
                },
            );
            result.unwrap();
            assert_eq!(abi::read_string(&host, [x[0], x[1]]).unwrap(), text);
        }
    }

    #[test]
    fn string_operators_compare_concatenate_and_parse_bools() {
        let short = small_string_words(b"fss.");
        let long = small_string_words(b"wrapped");
        let (result, x, _, host) = run(CONCATENATE, &[short[0], short[1], long[0], long[1]], |_, _| {});
        result.unwrap();
        assert_eq!(abi::read_string(&host, [x[0], x[1]]).unwrap(), b"fss.wrapped");
        // `+=` appends to the String at the inout address.
        const TARGET: u64 = 0x5800_0000;
        let bytes: Vec<u8> = short.iter().flat_map(|word| word.to_le_bytes()).collect();
        let (result, _, _, host) = run(APPEND_ASSIGN, &[TARGET, long[0], long[1]], |_, host| {
            host.map(TARGET, &bytes);
        });
        result.unwrap();
        assert_eq!(load_string(&host, TARGET).unwrap(), b"fss.wrapped");
        for (left, right, equal) in [(&b"read"[..], &b"read"[..], 1), (b"read", b"write", 0)] {
            let (a, b) = (small_string_words(left), small_string_words(right));
            let (result, x, ..) = run(EQUALS, &[a[0], a[1], b[0], b[1]], |_, _| {});
            result.unwrap();
            assert_eq!(x[0], equal);
        }
        for (text, expected) in [(&b"true"[..], 1), (b"false", 0), (b"yes", 2), (b"", 2)] {
            let words = small_string_words(text);
            let (result, x, ..) = run(BOOL_FROM_STRING, &words, |_, _| {});
            result.unwrap();
            assert_eq!(x[0], expected);
            let (result, x, ..) = run(IS_EMPTY, &words, |_, _| {});
            result.unwrap();
            assert_eq!(x[0], u64::from(text.is_empty()));
        }
    }

    fn small_string_words(text: &[u8]) -> [u64; 2] {
        abi::literal_string(text, 0)
    }
}
