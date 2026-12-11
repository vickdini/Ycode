//! `Codable` and Foundation's `JSONEncoder` and `JSONDecoder`.
//!
//! The standard library's coding protocols and containers are resilient, so
//! client code reaches them only through imported functions, metadata
//! accessors, and protocol descriptors. The host implements them over a JSON
//! tree it keeps in [`State`]:
//!
//! - An `Encoder` or `Decoder` the host hands to a guest `encode(to:)` or
//!   `init(from:)` is an opaque existential (`any Encoder`) whose inline buffer
//!   holds the index of a tree node. Its type is host struct metadata with
//!   `Int`'s value witnesses, so guest copies of the existential stay trivial.
//! - `KeyedEncodingContainer<Key>` and `KeyedDecodingContainer<Key>` are one
//!   word: the index of a host container record, which keeps the node and the
//!   key type with its `CodingKey` witness table from `container(keyedBy:)`.
//!   Their metadata keeps only `Key` as a key argument, so mangled names
//!   resolve them without a conformance lookup.
//! - `Array`, `Dictionary`, `Optional`, and `Date` conform to `Encodable` and
//!   `Decodable` here. Encoding or decoding one of them, or `String`, `Int`,
//!   `Bool`, or `Double`, happens in the host; other types run their own
//!   `encode(to:)` or `init(from:)`. Their conformance descriptors have generic
//!   witness tables whose conditional requirements `swift_getWitnessTable`
//!   stores before the table, as the runtime does.
//! - Work that has to call guest code (a key's `stringValue`, a value's
//!   `encode(to:)`, an Optional payload's enum tag witnesses) runs as a job: a
//!   stack of tasks that suspends at each guest call and resumes after it.
//!
//! Output follows Foundation's `JSONEncoder`: keys in encoding order unless
//! `.sortedKeys`, `/` escaped unless `.withoutEscapingSlashes`, `.prettyPrinted`
//! with two-space indents and ` : `, dates as seconds since 2001 by default.
//! Errors are thrown as the `NSError`s Swift's coding errors bridge to
//! (`NSCocoaErrorDomain` 4864, 4865, and 4866), not as `DecodingError` values.

use std::collections::BTreeMap;

use super::{Outcome, SwiftCall, SwiftData, SwiftHost, SwiftState, abi};

const KIND_STRUCT: u64 = 0x200;
const KIND_ENUM: u64 = 0x201;
const VWT_GET_TAG: u64 = 48;
const VWT_STORE_TAG: u64 = 56;
const VWT_SIZE: u64 = 64;
const VWT_STRIDE: u64 = 72;
const VWT_FLAGS: u64 = 80;

const ENCODER_CONTAINER: &str =
    "_$ss7EncoderP9container7keyedBys22KeyedEncodingContainerVyqd__Gqd__m_ts9CodingKeyRd__lFTj";
const DECODER_CONTAINER: &str =
    "_$ss7DecoderP9container7keyedBys22KeyedDecodingContainerVyqd__Gqd__m_tKs9CodingKeyRd__lFTj";
const ENCODE_STRING: &str = "_$ss22KeyedEncodingContainerV6encode_6forKeyySS_xtKF";
const ENCODE_INT: &str = "_$ss22KeyedEncodingContainerV6encode_6forKeyySi_xtKF";
const ENCODE_BOOL: &str = "_$ss22KeyedEncodingContainerV6encode_6forKeyySb_xtKF";
const ENCODE_DOUBLE: &str = "_$ss22KeyedEncodingContainerV6encode_6forKeyySd_xtKF";
const ENCODE_GENERIC: &str = "_$ss22KeyedEncodingContainerV6encode_6forKeyyqd___xtKSERd__lF";
const DECODE_STRING: &str = "_$ss22KeyedDecodingContainerV6decode_6forKeyS2Sm_xtKF";
const DECODE_INT: &str = "_$ss22KeyedDecodingContainerV6decode_6forKeyS2im_xtKF";
const DECODE_BOOL: &str = "_$ss22KeyedDecodingContainerV6decode_6forKeyS2bm_xtKF";
const DECODE_DOUBLE: &str = "_$ss22KeyedDecodingContainerV6decode_6forKeyS2dm_xtKF";
const DECODE_GENERIC: &str = "_$ss22KeyedDecodingContainerV6decode_6forKeyqd__qd__m_xtKSeRd__lF";
const KEYED_ENCODING_ACCESSOR: &str = "_$ss22KeyedEncodingContainerVMa";
const KEYED_DECODING_ACCESSOR: &str = "_$ss22KeyedDecodingContainerVMa";
const RAW_ENCODE: &str = "_$sSYsSERzSi8RawValueSYRtzrlE6encode2toys7Encoder_p_tKF";
const RAW_DECODE: &str = "_$sSYsSeRzSi8RawValueSYRtzrlE4fromxs7Decoder_p_tKcfC";
const KEY_DESCRIPTION: &str = "_$ss9CodingKeyPsE11descriptionSSvg";
const KEY_DEBUG_DESCRIPTION: &str = "_$ss9CodingKeyPsE16debugDescriptionSSvg";

const JSON_ENCODER_ACCESSOR: &str = "_$s10Foundation11JSONEncoderCMa";
const JSON_DECODER_ACCESSOR: &str = "_$s10Foundation11JSONDecoderCMa";
const JSON_ENCODER_INIT: &str = "_$s10Foundation11JSONEncoderCACycfC";
const JSON_DECODER_INIT: &str = "_$s10Foundation11JSONDecoderCACycfC";
const JSON_ENCODE: &str = "_$s10Foundation11JSONEncoderC6encodeyAA4DataVxKSERzlFTj";
const JSON_DECODE: &str = "_$s10Foundation11JSONDecoderC6decode_4fromxxm_AA4DataVtKSeRzlFTj";
const OUTPUT_FORMATTING_SET: &str =
    "_$s10Foundation11JSONEncoderC16outputFormattingAC06OutputD0VvsTj";
const OUTPUT_FORMATTING_GET: &str =
    "_$s10Foundation11JSONEncoderC16outputFormattingAC06OutputD0VvgTj";
const PRETTY_PRINTED: &str = "_$s10Foundation11JSONEncoderC16OutputFormattingV13prettyPrintedAEvgZ";
const SORTED_KEYS: &str = "_$s10Foundation11JSONEncoderC16OutputFormattingV10sortedKeysAEvgZ";
const WITHOUT_ESCAPING_SLASHES: &str =
    "_$s10Foundation11JSONEncoderC16OutputFormattingV23withoutEscapingSlashesAEvgZ";
const OUTPUT_FORMATTING_ACCESSOR: &str = "_$s10Foundation11JSONEncoderC16OutputFormattingVMa";
const DATE_ENCODING_SET: &str =
    "_$s10Foundation11JSONEncoderC20dateEncodingStrategyAC04DatedE0OvsTj";
const DATE_DECODING_SET: &str =
    "_$s10Foundation11JSONDecoderC20dateDecodingStrategyAC04DatedE0OvsTj";
const DATE_ENCODING_ACCESSOR: &str = "_$s10Foundation11JSONEncoderC20DateEncodingStrategyOMa";
const DATE_DECODING_ACCESSOR: &str = "_$s10Foundation11JSONDecoderC20DateDecodingStrategyOMa";
const OPTIONAL_HASHABLE_WITNESS: &str = "_ycode$sxSgSHsSHRzlWP.unsupported";
const CODER_DEINIT: &str = "_ycode$s10Foundation11JSONEncoderCfD";

/// Witnesses of the host's `Encodable` and `Decodable` conformances, by type.
const ENCODE_WITNESS: &str = "_ycode$sSE6encode2to.host";
const DECODE_WITNESS: &str = "_ycode$sSe4from.host";

/// Date strategy enum values: the payload word, then the case. The payload
/// cases come first, as the compiler numbers them.
const STRATEGY_FORMATTED: u32 = 0;
const STRATEGY_CUSTOM: u32 = 1;
const STRATEGY_DEFERRED: u32 = 2;
const STRATEGY_SECONDS: u32 = 3;
const STRATEGY_MILLISECONDS: u32 = 4;
const STRATEGY_ISO8601: u32 = 5;
const STRATEGY_WITNESSES: [&str; 11] = [
    "_ycode$s10Foundation11JSONEncoderC20DateEncodingStrategyOWV.initializeBufferWithCopyOfBuffer",
    "_ycode$s10Foundation11JSONEncoderC20DateEncodingStrategyOWV.destroy",
    "_ycode$s10Foundation11JSONEncoderC20DateEncodingStrategyOWV.initializeWithCopy",
    "_ycode$s10Foundation11JSONEncoderC20DateEncodingStrategyOWV.assignWithCopy",
    "_ycode$s10Foundation11JSONEncoderC20DateEncodingStrategyOWV.initializeWithTake",
    "_ycode$s10Foundation11JSONEncoderC20DateEncodingStrategyOWV.assignWithTake",
    "_ycode$s10Foundation11JSONEncoderC20DateEncodingStrategyOWV.getEnumTagSinglePayload",
    "_ycode$s10Foundation11JSONEncoderC20DateEncodingStrategyOWV.storeEnumTagSinglePayload",
    "_ycode$s10Foundation11JSONEncoderC20DateEncodingStrategyOWV.getEnumTag",
    "_ycode$s10Foundation11JSONEncoderC20DateEncodingStrategyOWV.destructiveProjectEnumData",
    "_ycode$s10Foundation11JSONEncoderC20DateEncodingStrategyOWV.destructiveInjectEnumTag",
];

/// Offsets in a `JSONEncoder` or `JSONDecoder` object: output formatting, then
/// the date strategy (payload, case).
const CODER_FORMATTING: u64 = 16;
const CODER_DATE_PAYLOAD: u64 = 24;
const CODER_DATE_CASE: u64 = 32;
const CODER_SIZE: u64 = 40;

const FORMAT_PRETTY: u64 = 1;
const FORMAT_SORTED: u64 = 2;
const FORMAT_UNESCAPED_SLASHES: u64 = 8;

/// Seconds from 1970 to Foundation's reference date, 2001-01-01.
const REFERENCE_DATE_SINCE_1970: f64 = 978_307_200.0;

const COCOA_ERROR_DOMAIN: &[u8] = b"NSCocoaErrorDomain";
const CODER_READ_CORRUPT: i64 = 4864;
const CODER_VALUE_NOT_FOUND: i64 = 4865;
const CODER_INVALID_VALUE: i64 = 4866;

#[derive(Clone, Debug, PartialEq)]
enum Json {
    Pending,
    Null,
    Bool(bool),
    Int(i64),
    Double(f64),
    String(Vec<u8>),
    Array(Vec<usize>),
    Object(Vec<(Vec<u8>, usize)>),
}

#[derive(Clone, Copy, Debug)]
struct Container {
    node: usize,
    key_type: u64,
    key_table: u64,
}

/// Settings of the `JSONEncoder` or `JSONDecoder` a job works for.
#[derive(Clone, Copy, Debug, Default)]
struct Options {
    formatting: u64,
    date_case: u32,
}

#[derive(Default)]
pub struct State {
    nodes: Vec<Json>,
    containers: Vec<Container>,
    jobs: BTreeMap<u64, Job>,
    next_job: u64,
    keyed_metadata: BTreeMap<(bool, u64), u64>,
    layout: Layout,
}

#[derive(Clone, Copy, Default)]
struct Layout {
    encoder_type: u64,
    encoder_table: u64,
    decoder_type: u64,
    decoder_table: u64,
    keyed_encoding_descriptor: u64,
    keyed_decoding_descriptor: u64,
    word_witnesses: u64,
    array_encodable: u64,
    array_decodable: u64,
    dictionary_encodable: u64,
    dictionary_decodable: u64,
    optional_encodable: u64,
    optional_decodable: u64,
    date_encodable: u64,
    date_decodable: u64,
    json_encoder: u64,
    json_decoder: u64,
    output_formatting: u64,
    date_encoding_strategy: u64,
    date_decoding_strategy: u64,
}

/// What a finished guest call's results mean.
#[derive(Clone, Debug)]
enum After {
    Nothing,
    /// The payload's enum tag of an Optional being encoded.
    OptionalTag {
        value: u64,
        payload: u64,
        table: u64,
        node: usize,
    },
    /// `rawValue` was written to the buffer: encode it as an Int.
    RawValue {
        buffer: u64,
        node: usize,
    },
    /// `init?(rawValue:)` wrote an `Optional<Self>` to `temp`.
    RawInit {
        temp: u64,
        out: u64,
        metadata: u64,
        raw: u64,
    },
    /// The enum tag of the `Optional<Self>` in `temp`.
    RawInitTag {
        temp: u64,
        out: u64,
        size: u64,
    },
    /// A key's `stringValue` is in x0 and x1.
    Key(KeyUse),
}

#[derive(Clone, Debug)]
enum KeyUse {
    Encode { container: usize, value: Field },
    Decode { container: usize, kind: Wanted },
}

#[derive(Clone, Debug)]
enum Field {
    Json(Json),
    Value {
        value: u64,
        metadata: u64,
        table: u64,
    },
}

#[derive(Clone, Copy, Debug)]
enum Wanted {
    String,
    Int,
    Bool,
    Double,
    Value { out: u64, metadata: u64, table: u64 },
}

#[derive(Clone, Debug)]
enum Task {
    Encode {
        value: u64,
        metadata: u64,
        table: u64,
        node: usize,
    },
    Decode {
        out: u64,
        metadata: u64,
        table: u64,
        node: usize,
    },
    Guest {
        target: u64,
        args: Vec<u64>,
        x8: u64,
        x20: u64,
        after: After,
    },
    /// Builds a Dictionary from the decoded keys and values in `temp`.
    Dictionary {
        temp: u64,
        count: u64,
        key: u64,
        value: u64,
        out: u64,
    },
    Free(u64),
}

#[derive(Clone, Copy, Debug)]
enum Finish {
    /// Return nothing.
    Nothing,
    /// Serialize the node and return the Data.
    Encoded { root: usize },
    /// Return the result words.
    Words,
}

struct Job {
    tasks: Vec<Task>,
    finish: Finish,
    options: Options,
    saved_self: u64,
    result: [u64; 2],
    /// Nodes and containers to drop when the outermost job ends.
    marks: Option<(usize, usize)>,
}

pub fn install(state: &mut SwiftState, data: &mut SwiftData) {
    use super::collections::{protocol, requirement, swift_module};
    const REQ_BASE_PROTOCOL: u32 = 0x00;
    const REQ_INIT: u32 = 0x02;
    const REQ_INSTANCE_GETTER: u32 = 0x13;
    const REQ_INSTANCE_METHOD: u32 = 0x11;

    let module = swift_module(data);
    let describable = data
        .existing("_$ss23CustomStringConvertibleMp")
        .expect("the strings group installs CustomStringConvertible first");
    let debug_describable = protocol(
        data,
        "_$ss28CustomDebugStringConvertibleMp",
        module,
        b"CustomDebugStringConvertible",
        None,
        &[],
        &[(REQ_INSTANCE_GETTER, 0)],
    );
    data.alias(
        "_$ss28CustomDebugStringConvertibleP16debugDescriptionSSvgTq",
        requirement(debug_describable, 0, 0),
    );
    let encodable = protocol(
        data,
        "_$sSEMp",
        module,
        b"Encodable",
        None,
        &[],
        &[(REQ_INSTANCE_METHOD, 0)],
    );
    data.alias(
        "_$sSE6encode2toys7Encoder_p_tKFTq",
        requirement(encodable, 0, 0),
    );
    let decodable = protocol(
        data,
        "_$sSeMp",
        module,
        b"Decodable",
        None,
        &[],
        &[(REQ_INIT, 0)],
    );
    data.alias(
        "_$sSe4fromxs7Decoder_p_tKcfCTq",
        requirement(decodable, 0, 0),
    );
    let coding_key = protocol(
        data,
        "_$ss9CodingKeyMp",
        module,
        b"CodingKey",
        None,
        &[describable, debug_describable],
        &[
            (REQ_BASE_PROTOCOL, 0),
            (REQ_BASE_PROTOCOL, 0),
            (REQ_INSTANCE_GETTER, 0),
            (REQ_INIT, 0),
            (REQ_INSTANCE_GETTER, 0),
            (REQ_INIT, 0),
        ],
    );
    for (index, symbol) in [
        "_$ss9CodingKeyPs23CustomStringConvertibleTb",
        "_$ss9CodingKeyPs28CustomDebugStringConvertibleTb",
        "_$ss9CodingKeyP11stringValueSSvgTq",
        "_$ss9CodingKeyP11stringValuexSgSS_tcfCTq",
        "_$ss9CodingKeyP8intValueSiSgvgTq",
        "_$ss9CodingKeyP8intValuexSgSi_tcfCTq",
    ]
    .into_iter()
    .enumerate()
    {
        data.alias(symbol, requirement(coding_key, 2, index));
    }
    for name in [KEY_DESCRIPTION, KEY_DEBUG_DESCRIPTION] {
        data.stub(name);
    }

    let int_witnesses = data
        .existing("_$sSiWV")
        .expect("the strings group installs Int first");
    let layout = &mut state.codable.layout;
    layout.word_witnesses = int_witnesses;

    // The host's Encoder and Decoder types and their (empty) witness tables.
    for (name, decoding) in [
        (&b"__JSONEncoder"[..], false),
        (&b"__JSONDecoder"[..], true),
    ] {
        let descriptor = value_descriptor(data, module, name, None);
        let full = data.anonymous(24);
        data.set_u64(full, int_witnesses);
        data.set_u64(full + 8, KIND_STRUCT);
        data.set_u64(full + 16, descriptor);
        let table = data.anonymous(48);
        if decoding {
            layout.decoder_type = full + 8;
            layout.decoder_table = table;
        } else {
            layout.encoder_type = full + 8;
            layout.encoder_table = table;
        }
    }

    // KeyedEncodingContainer<Key> and KeyedDecodingContainer<Key>.
    for (symbol, name, accessor, decoding) in [
        (
            "_$ss22KeyedEncodingContainerVMn",
            &b"KeyedEncodingContainer"[..],
            KEYED_ENCODING_ACCESSOR,
            false,
        ),
        (
            "_$ss22KeyedDecodingContainerVMn",
            &b"KeyedDecodingContainer"[..],
            KEYED_DECODING_ACCESSOR,
            true,
        ),
    ] {
        let descriptor = generic_descriptor(data, symbol, module, name, accessor, 1);
        if decoding {
            layout.keyed_decoding_descriptor = descriptor;
        } else {
            layout.keyed_encoding_descriptor = descriptor;
        }
    }

    // Foundation's JSONEncoder and JSONDecoder classes, their output
    // formatting, and their date strategies.
    let foundation = data.anonymous(16);
    let foundation_name = data.c_string(b"Foundation");
    data.set_relative(foundation + 8, foundation_name);
    let deinit = data.stub(CODER_DEINIT);
    for (symbol, name, accessor, decoding) in [
        (
            "_$s10Foundation11JSONEncoderCMn",
            &b"JSONEncoder"[..],
            JSON_ENCODER_ACCESSOR,
            false,
        ),
        (
            "_$s10Foundation11JSONDecoderCMn",
            &b"JSONDecoder"[..],
            JSON_DECODER_ACCESSOR,
            true,
        ),
    ] {
        let descriptor = data.symbol(symbol, 44);
        data.set_u32(descriptor, 0x50); // class, unique
        data.set_relative(descriptor + 4, foundation);
        let name = data.c_string(name);
        data.set_relative(descriptor + 8, name);
        let accessor = data.stub(accessor);
        data.set_relative(descriptor + 12, accessor);
        let class = class_metadata(data, deinit, descriptor);
        if decoding {
            layout.json_decoder = class;
        } else {
            layout.json_encoder = class;
        }
    }
    let formatting = value_descriptor(
        data,
        foundation,
        b"OutputFormatting",
        Some(OUTPUT_FORMATTING_ACCESSOR),
    );
    let formatting_full = data.anonymous(24);
    data.set_u64(formatting_full, int_witnesses);
    data.set_u64(formatting_full + 8, KIND_STRUCT);
    data.set_u64(formatting_full + 16, formatting);
    layout.output_formatting = formatting_full + 8;
    for name in [PRETTY_PRINTED, SORTED_KEYS, WITHOUT_ESCAPING_SLASHES] {
        data.stub(name);
    }

    let strategy_witnesses = data.anonymous(0x70);
    for (index, name) in STRATEGY_WITNESSES.iter().enumerate() {
        let stub = data.stub(name);
        // The enum witnesses follow the size, stride, flags, and extra
        // inhabitant count.
        let offset = if index < 8 { 8 * index } else { 88 + 8 * (index - 8) };
        data.set_u64(strategy_witnesses + offset as u64, stub);
    }
    data.set_u64(strategy_witnesses + VWT_SIZE, 16);
    data.set_u64(strategy_witnesses + VWT_STRIDE, 16);
    // Alignment 8, not POD (the formatter and closure are references).
    data.set_u32(strategy_witnesses + VWT_FLAGS, 7 | 0x1_0000);
    for (symbol, name, accessor, case_symbol, decoding) in [
        (
            "_$s10Foundation11JSONEncoderC20DateEncodingStrategyOMn",
            &b"DateEncodingStrategy"[..],
            DATE_ENCODING_ACCESSOR,
            "_$s10Foundation11JSONEncoderC20DateEncodingStrategyO9formattedyAESo15NSDateFormatterCcAEmFWC",
            false,
        ),
        (
            "_$s10Foundation11JSONDecoderC20DateDecodingStrategyOMn",
            &b"DateDecodingStrategy"[..],
            DATE_DECODING_ACCESSOR,
            "_$s10Foundation11JSONDecoderC20DateDecodingStrategyO9formattedyAESo15NSDateFormatterCcAEmFWC",
            true,
        ),
    ] {
        let descriptor = data.symbol(symbol, 28);
        data.set_u32(descriptor, 0x52); // enum, unique
        data.set_relative(descriptor + 4, foundation);
        let name = data.c_string(name);
        data.set_relative(descriptor + 8, name);
        let accessor = data.stub(accessor);
        data.set_relative(descriptor + 12, accessor);
        let full = data.anonymous(24);
        data.set_u64(full, strategy_witnesses);
        data.set_u64(full + 8, KIND_ENUM);
        data.set_u64(full + 16, descriptor);
        let case = data.symbol(case_symbol, 4);
        data.set_u32(case, STRATEGY_FORMATTED);
        if decoding {
            layout.date_decoding_strategy = full + 8;
        } else {
            layout.date_encoding_strategy = full + 8;
        }
    }

    // The host's Encodable and Decodable conformances.
    let encode = data.stub(ENCODE_WITNESS);
    let decode = data.stub(DECODE_WITNESS);
    let array = data
        .existing("_$sSaMn")
        .expect("collections installs Array first");
    let dictionary = data
        .existing("_$sSDMn")
        .expect("hashed installs Dictionary first");
    let optional = data
        .existing("_$sSqMn")
        .expect("casts installs Optional first");
    let date = data
        .existing("_$s10Foundation4DateVMn")
        .expect("foundation installs Date first");
    let x = data.c_string(b"x");
    let q = data.c_string(b"q_");
    let mut conformance = |symbol, protocol, descriptor, conditions: &[u64], witness| {
        generic_conformance(data, symbol, protocol, descriptor, conditions, witness)
    };
    layout.array_encodable = conformance("_$sSayxGSEsSERzlMc", encodable, array, &[x], encode);
    layout.array_decodable = conformance("_$sSayxGSesSeRzlMc", decodable, array, &[x], decode);
    layout.dictionary_encodable = conformance(
        "_$sSDyxq_GSEsSERzSER_rlMc",
        encodable,
        dictionary,
        &[x, q],
        encode,
    );
    layout.dictionary_decodable = conformance(
        "_$sSDyxq_GSesSeRzSeR_rlMc",
        decodable,
        dictionary,
        &[x, q],
        decode,
    );
    layout.optional_encodable = conformance("_$sxSgSEsSERzlMc", encodable, optional, &[x], encode);
    layout.optional_decodable = conformance("_$sxSgSesSeRzlMc", decodable, optional, &[x], decode);
    layout.date_encodable =
        conformance("_$s10Foundation4DateVSEAAMc", encodable, date, &[], encode);
    layout.date_decodable =
        conformance("_$s10Foundation4DateVSeAAMc", decodable, date, &[], decode);
    // Optional: Hashable, for dictionary keys, which the host's Dictionary
    // functions hash themselves.
    if let Some(hashable) = data.existing("_$sSHMp") {
        let unsupported = data.stub(OPTIONAL_HASHABLE_WITNESS);
        conditional_conformance(
            data,
            "_$sxSgSHsSHRzlMc",
            hashable,
            optional,
            &[x],
            &[unsupported; 4],
        );
    }
    // The conformances above take the protocol descriptors by address, so
    // `encodable` and `decodable` stay reachable from them.
    let _ = (encodable, decodable);
}

/// A non-generic struct descriptor in `parent`.
fn value_descriptor(
    data: &mut SwiftData,
    parent: u64,
    name: &[u8],
    accessor: Option<&'static str>,
) -> u64 {
    let descriptor = data.anonymous(28);
    data.set_u32(descriptor, 0x51);
    data.set_relative(descriptor + 4, parent);
    let name = data.c_string(name);
    data.set_relative(descriptor + 8, name);
    if let Some(accessor) = accessor {
        let accessor = data.stub(accessor);
        data.set_relative(descriptor + 12, accessor);
    }
    descriptor
}

/// A generic struct descriptor with `params` key type parameters and no fields.
fn generic_descriptor(
    data: &mut SwiftData,
    symbol: &'static str,
    module: u64,
    name: &[u8],
    accessor: &'static str,
    params: u16,
) -> u64 {
    // Struct, unique, generic.
    const GENERIC_STRUCT_FLAGS: u32 = 0x51 | 0x80;
    let descriptor = data.symbol(symbol, 48);
    data.set_u32(descriptor, GENERIC_STRUCT_FLAGS);
    data.set_relative(descriptor + 4, module);
    let name = data.c_string(name);
    data.set_relative(descriptor + 8, name);
    let accessor = data.stub(accessor);
    data.set_relative(descriptor + 12, accessor);
    let cache = data.anonymous(16 * 8);
    data.set_relative(descriptor + 28, cache);
    data.set_bytes(descriptor + 36, &params.to_le_bytes());
    data.set_bytes(descriptor + 38, &0_u16.to_le_bytes());
    data.set_bytes(descriptor + 40, &params.to_le_bytes());
    for index in 0..u64::from(params) {
        data.set_bytes(descriptor + 44 + index, &[0x80]);
    }
    descriptor
}

/// Swift class metadata for a host object with `deinit` as its destroyer.
fn class_metadata(data: &mut SwiftData, deinit: u64, descriptor: u64) -> u64 {
    let block = data.anonymous(16 + 80);
    let metadata = block + 16;
    data.set_u64(block, deinit);
    if let Some(witnesses) = data.existing("_$sBoWV") {
        data.set_u64(block + 8, witnesses);
    }
    data.set_u64(metadata, metadata);
    data.set_u64(metadata + 32, 2);
    data.set_u32(metadata + 40, 2);
    data.set_u32(metadata + 48, CODER_SIZE as u32);
    data.set_bytes(metadata + 52, &7_u16.to_le_bytes());
    data.set_u32(metadata + 56, 96);
    data.set_u32(metadata + 60, 16);
    data.set_u64(metadata + 64, descriptor);
    metadata
}

/// A conformance descriptor with a one-witness generic table. Each condition
/// is a generic parameter's mangled name that must conform to `protocol` too;
/// `swift_getWitnessTable` stores their tables before the instantiated table.
fn generic_conformance(
    data: &mut SwiftData,
    symbol: &'static str,
    protocol: u64,
    descriptor: u64,
    conditions: &[u64],
    witness: u64,
) -> u64 {
    conditional_conformance(data, symbol, protocol, descriptor, conditions, &[witness])
}

/// A conditional conformance whose generic witness table pattern holds
/// `witnesses` after the descriptor.
pub(super) fn conditional_conformance(
    data: &mut SwiftData,
    symbol: &'static str,
    protocol: u64,
    descriptor: u64,
    conditions: &[u64],
    witnesses: &[u64],
) -> u64 {
    const GENERIC_TABLE: u32 = 0x2_0000;
    const PROTOCOL_KEY: u32 = 0x80;
    let size = 16 + 12 * conditions.len() + 12;
    let address = data.symbol(symbol, size);
    let table = data.anonymous(8 * (1 + witnesses.len()));
    data.set_u64(table, address);
    for (index, &witness) in witnesses.iter().enumerate() {
        data.set_u64(table + 8 * (1 + index as u64), witness);
    }
    data.set_relative(address, protocol);
    data.set_relative(address + 4, descriptor);
    data.set_relative(address + 8, table);
    data.set_u32(
        address + 12,
        GENERIC_TABLE | ((conditions.len() as u32) << 8),
    );
    for (index, &name) in conditions.iter().enumerate() {
        let entry = address + 16 + 12 * index as u64;
        data.set_u32(entry, PROTOCOL_KEY);
        data.set_relative(entry + 4, name);
        data.set_relative(entry + 8, protocol);
    }
    let header = address + 16 + 12 * conditions.len() as u64;
    // Two words, private data for the conditional tables, no instantiator.
    data.set_bytes(header, &2_u16.to_le_bytes());
    data.set_bytes(header + 2, &((conditions.len() as u16) << 1).to_le_bytes());
    address
}

pub fn call(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Option<Result<Outcome, String>> {
    if let Some(index) = STRATEGY_WITNESSES
        .iter()
        .position(|name| *name == call.name)
    {
        return Some(strategy_witness(call, index));
    }
    Some(match call.name {
        ENCODER_CONTAINER => container(state, call, false),
        DECODER_CONTAINER => container(state, call, true),
        KEYED_ENCODING_ACCESSOR => keyed_metadata(state, call, false),
        KEYED_DECODING_ACCESSOR => keyed_metadata(state, call, true),
        // (string, key, Self)
        ENCODE_STRING => (|| {
            let text = abi::read_string(call.host, [call.x[0], call.x[1]])?;
            keyed_encode(state, call, call.x[2], Field::Json(Json::String(text)))
        })(),
        // (value, key, Self)
        ENCODE_INT => keyed_encode(
            state,
            call,
            call.x[1],
            Field::Json(Json::Int(call.x[0] as i64)),
        ),
        ENCODE_BOOL => keyed_encode(
            state,
            call,
            call.x[1],
            Field::Json(Json::Bool(call.x[0] & 1 != 0)),
        ),
        ENCODE_DOUBLE => {
            let value = f64::from_le_bytes(call.v[0][..8].try_into().unwrap());
            keyed_encode(state, call, call.x[0], Field::Json(Json::Double(value)))
        }
        // (value, key, Self, T, T: Encodable)
        ENCODE_GENERIC => {
            let field = Field::Value {
                value: call.x[0],
                metadata: call.x[3],
                table: call.x[4],
            };
            keyed_encode(state, call, call.x[1], field)
        }
        // (key, Self)
        DECODE_STRING => keyed_decode(state, call, call.x[0], Wanted::String),
        DECODE_INT => keyed_decode(state, call, call.x[0], Wanted::Int),
        DECODE_BOOL => keyed_decode(state, call, call.x[0], Wanted::Bool),
        DECODE_DOUBLE => keyed_decode(state, call, call.x[0], Wanted::Double),
        // x8 out, (T.Type, key, Self, T, T: Decodable)
        DECODE_GENERIC => {
            let wanted = Wanted::Value {
                out: call.x[8],
                metadata: call.x[3],
                table: call.x[4],
            };
            keyed_decode(state, call, call.x[1], wanted)
        }
        RAW_ENCODE => raw_encode(state, call),
        RAW_DECODE => raw_decode(state, call),
        ENCODE_WITNESS => witness_encode(state, call),
        DECODE_WITNESS => witness_decode(state, call),
        KEY_DESCRIPTION | KEY_DEBUG_DESCRIPTION => Err(format!(
            "{} is not supported: Ycode doesn't describe coding keys yet.",
            call.name
        )),
        JSON_ENCODER_ACCESSOR => metadata_reply(call, state.codable.layout.json_encoder),
        JSON_DECODER_ACCESSOR => metadata_reply(call, state.codable.layout.json_decoder),
        OUTPUT_FORMATTING_ACCESSOR => metadata_reply(call, state.codable.layout.output_formatting),
        DATE_ENCODING_ACCESSOR => metadata_reply(call, state.codable.layout.date_encoding_strategy),
        DATE_DECODING_ACCESSOR => metadata_reply(call, state.codable.layout.date_decoding_strategy),
        JSON_ENCODER_INIT | JSON_DECODER_INIT => (|| {
            let class = if call.name == JSON_ENCODER_INIT {
                state.codable.layout.json_encoder
            } else {
                state.codable.layout.json_decoder
            };
            let object = abi::alloc_object(call.host, class, CODER_SIZE)?;
            call.host.write_u64(object + CODER_FORMATTING, 0)?;
            call.host.write_u64(object + CODER_DATE_PAYLOAD, 0)?;
            call.host
                .write_u64(object + CODER_DATE_CASE, u64::from(STRATEGY_DEFERRED))?;
            call.x[0] = object;
            Ok(Outcome::Return)
        })(),
        CODER_DEINIT => super::runtime::dealloc_host_object(state, call.host, call.x[20])
            .map(|()| Outcome::Return),
        PRETTY_PRINTED | SORTED_KEYS | WITHOUT_ESCAPING_SLASHES => {
            let value = match call.name {
                PRETTY_PRINTED => FORMAT_PRETTY,
                SORTED_KEYS => FORMAT_SORTED,
                _ => FORMAT_UNESCAPED_SLASHES,
            };
            call.host
                .write_u64(call.x[8], value)
                .map(|()| Outcome::Return)
        }
        // x0 the new value by address, x20 self.
        OUTPUT_FORMATTING_SET => (|| {
            let value = call.host.read_u64(call.x[0])?;
            call.host.write_u64(call.x[20] + CODER_FORMATTING, value)?;
            Ok(Outcome::Return)
        })(),
        OUTPUT_FORMATTING_GET => (|| {
            let value = call.host.read_u64(call.x[20] + CODER_FORMATTING)?;
            call.host.write_u64(call.x[8], value)?;
            Ok(Outcome::Return)
        })(),
        // x0 the owned strategy by address, x20 self.
        DATE_ENCODING_SET | DATE_DECODING_SET => (|| {
            let payload = call.host.read_u64(call.x[0])?;
            let case = call.host.read_u64(call.x[0] + 8)? & 0xffff_ffff;
            call.host
                .write_u64(call.x[20] + CODER_DATE_PAYLOAD, payload)?;
            call.host.write_u64(call.x[20] + CODER_DATE_CASE, case)?;
            Ok(Outcome::Return)
        })(),
        JSON_ENCODE => json_encode(state, call),
        JSON_DECODE => json_decode(state, call),
        _ => return None,
    })
}

fn metadata_reply(call: &mut SwiftCall<'_>, metadata: u64) -> Result<Outcome, String> {
    [call.x[0], call.x[1]] = [metadata, 0];
    Ok(Outcome::Return)
}

/// Value witnesses of the date strategies: 16 bytes, the payload word (a
/// retained object for `.formatted` and `.custom`) and the case.
fn strategy_witness(call: &mut SwiftCall<'_>, index: usize) -> Result<Outcome, String> {
    let host = &mut *call.host;
    let [a, b, c] = [call.x[0], call.x[1], call.x[2]];
    match index {
        // initializeBufferWithCopyOfBuffer, initializeWithCopy, assignWithCopy,
        // initializeWithTake, assignWithTake: (dest, src)
        0 | 2..=5 => {
            let words = [host.read_u64(b)?, host.read_u64(b + 8)?];
            host.write_u64(a, words[0])?;
            host.write_u64(a + 8, words[1])?;
            call.x[0] = a;
        }
        // destroy, destructiveProjectEnumData
        1 | 9 => {}
        // getEnumTagSinglePayload(value, emptyCases): no extra inhabitants, so
        // an Optional's nil lives in the byte after the 16-byte value.
        6 => {
            let tag = host.read(a + 16, 1).ok_or("Unmapped date strategy.")?[0];
            call.x[0] = u64::from(tag);
        }
        // storeEnumTagSinglePayload(value, whichCase, emptyCases)
        7 => {
            host.write(a + 16, &[b as u8])?;
        }
        // getEnumTag
        8 => call.x[0] = host.read_u64(a + 8)? & 0xffff_ffff,
        // destructiveInjectEnumTag(value, tag)
        10 => {
            let _ = c;
            host.write(a + 8, &(b as u32).to_le_bytes())?;
        }
        _ => unreachable!(),
    }
    Ok(Outcome::Return)
}

/// `type metadata accessor for Keyed{En,De}codingContainer(request, Key,
/// Key: CodingKey)`. The metadata is one word of `Int` layout with `Key` as
/// its generic argument.
fn keyed_metadata(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    decoding: bool,
) -> Result<Outcome, String> {
    let key = call.x[1];
    let codable = &mut state.codable;
    let metadata = match codable.keyed_metadata.get(&(decoding, key)) {
        Some(&metadata) => metadata,
        None => {
            let block = call.host.alloc(32)?;
            let descriptor = if decoding {
                codable.layout.keyed_decoding_descriptor
            } else {
                codable.layout.keyed_encoding_descriptor
            };
            call.host.write_u64(block, codable.layout.word_witnesses)?;
            call.host.write_u64(block + 8, KIND_STRUCT)?;
            call.host.write_u64(block + 16, descriptor)?;
            call.host.write_u64(block + 24, key)?;
            codable.keyed_metadata.insert((decoding, key), block + 8);
            block + 8
        }
    };
    metadata_reply(call, metadata)
}

/// The tree node of the host Encoder or Decoder existential at `existential`.
fn coder_node(
    state: &SwiftState,
    host: &dyn SwiftHost,
    existential: u64,
    decoding: bool,
) -> Result<usize, String> {
    let expected = if decoding {
        state.codable.layout.decoder_type
    } else {
        state.codable.layout.encoder_type
    };
    if host.read_u64(existential + 24)? != expected {
        return Err(format!(
            "Only Foundation's JSON{} is supported as a {}.",
            if decoding { "Decoder" } else { "Encoder" },
            if decoding { "Decoder" } else { "Encoder" },
        ));
    }
    node_index(state, host.read_u64(existential)?)
}

fn node_index(state: &SwiftState, value: u64) -> Result<usize, String> {
    usize::try_from(value)
        .ok()
        .filter(|index| *index < state.codable.nodes.len())
        .ok_or_else(|| "A coder outlived the JSONEncoder or JSONDecoder call that made it.".into())
}

/// A new opaque existential holding the host coder for `node`.
fn make_coder(
    state: &SwiftState,
    host: &mut dyn SwiftHost,
    node: usize,
    decoding: bool,
) -> Result<u64, String> {
    let existential = host.alloc(40)?;
    let layout = &state.codable.layout;
    let (metadata, table) = if decoding {
        (layout.decoder_type, layout.decoder_table)
    } else {
        (layout.encoder_type, layout.encoder_table)
    };
    host.write_u64(existential, node as u64)?;
    host.write_u64(existential + 24, metadata)?;
    host.write_u64(existential + 32, table)?;
    Ok(existential)
}

/// `Encoder.container(keyedBy:)` and `Decoder.container(keyedBy:)`: x8 the
/// result, x0 `Key.Type`, x1 Key, x2 `Key: CodingKey`, x3 Self, x4 its
/// witness table, x20 self.
fn container(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    decoding: bool,
) -> Result<Outcome, String> {
    let [key_type, key_table, self_type] = [call.x[1], call.x[2], call.x[3]];
    let layout = state.codable.layout;
    let expected = if decoding {
        layout.decoder_type
    } else {
        layout.encoder_type
    };
    if self_type != expected {
        return Err("container(keyedBy:) is only supported on Foundation's JSON coders.".into());
    }
    let node = node_index(state, call.host.read_u64(call.x[20])?)?;
    let codable = &mut state.codable;
    match &codable.nodes[node] {
        Json::Object(_) => {}
        Json::Pending if !decoding => codable.nodes[node] = Json::Object(Vec::new()),
        other => {
            if decoding {
                let error = coding_error(
                    call.host,
                    CODER_READ_CORRUPT,
                    &format!(
                        "Expected to decode Dictionary<String, Any> but found {} instead.",
                        describe(other)
                    ),
                )?;
                call.x[21] = error;
                return Ok(Outcome::Return);
            }
            return Err("Encoding a value with two kinds of container is not supported.".into());
        }
    }
    codable.containers.push(Container {
        node,
        key_type,
        key_table,
    });
    call.host
        .write_u64(call.x[8], (codable.containers.len() - 1) as u64)?;
    if decoding {
        // Decoder.container(keyedBy:) throws; the encoder's doesn't, and x21 is
        // its caller's then.
        call.x[21] = 0;
    }
    Ok(Outcome::Return)
}

fn describe(json: &Json) -> &'static str {
    match json {
        Json::Pending | Json::Null => "a null value",
        Json::Bool(_) => "bool",
        Json::Int(_) | Json::Double(_) => "number",
        Json::String(_) => "a string",
        Json::Array(_) => "an array",
        Json::Object(_) => "a dictionary",
    }
}

/// An `NSError` in the Cocoa domain, as Swift's coding errors bridge.
fn coding_error(host: &mut dyn SwiftHost, code: i64, description: &str) -> Result<u64, String> {
    host.make_nserror(COCOA_ERROR_DOMAIN, code, description.as_bytes())
}

fn container_record(
    state: &SwiftState,
    host: &dyn SwiftHost,
    address: u64,
) -> Result<(usize, Container), String> {
    let index = usize::try_from(host.read_u64(address)?).unwrap_or(usize::MAX);
    let container =
        *state.codable.containers.get(index).ok_or(
            "A keyed container outlived the JSONEncoder or JSONDecoder call that made it.",
        )?;
    Ok((index, container))
}

/// Calls the key's `stringValue` getter, then stores or reads the field.
fn key_task(
    container: Container,
    key: u64,
    then: KeyUse,
    host: &dyn SwiftHost,
) -> Result<Task, String> {
    // CodingKey's table: conformance, two base tables, then stringValue.
    let getter = host.read_u64(container.key_table + 8 * 3)?;
    Ok(Task::Guest {
        target: getter,
        args: vec![container.key_type, container.key_table],
        x8: 0,
        x20: key,
        after: After::Key(then),
    })
}

/// `KeyedEncodingContainer.encode(_:forKey:)`, x20 the container.
fn keyed_encode(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    key: u64,
    value: Field,
) -> Result<Outcome, String> {
    let (index, container) = container_record(state, call.host, call.x[20])?;
    let task = key_task(
        container,
        key,
        KeyUse::Encode {
            container: index,
            value,
        },
        call.host,
    )?;
    start(state, call, vec![task], Finish::Nothing, Options::default())
}

/// `KeyedDecodingContainer.decode(_:forKey:)`, x20 the container.
fn keyed_decode(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    key: u64,
    kind: Wanted,
) -> Result<Outcome, String> {
    let (index, container) = container_record(state, call.host, call.x[20])?;
    let task = key_task(
        container,
        key,
        KeyUse::Decode {
            container: index,
            kind,
        },
        call.host,
    )?;
    let finish = match kind {
        Wanted::Value { .. } => Finish::Nothing,
        _ => Finish::Words,
    };
    start(state, call, vec![task], finish, Options::default())
}

/// `RawRepresentable<RawValue == Int>.encode(to:)`: x0 the encoder, x1 Self,
/// x2 `Self: Encodable`, x3 `Self: RawRepresentable`, x20 self.
fn raw_encode(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let node = coder_node(state, call.host, call.x[0], false)?;
    let buffer = call.host.alloc(8)?;
    let getter = call.host.read_u64(call.x[3] + 8 * 3)?;
    let task = Task::Guest {
        target: getter,
        args: vec![call.x[1], call.x[3]],
        x8: buffer,
        x20: call.x[20],
        after: After::RawValue { buffer, node },
    };
    start(state, call, vec![task], Finish::Nothing, Options::default())
}

/// `RawRepresentable<RawValue == Int>.init(from:)`: x8 the result, x0 the
/// decoder, x1 Self, x2 `Self: Decodable`, x3 `Self: RawRepresentable`.
fn raw_decode(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let node = coder_node(state, call.host, call.x[0], true)?;
    let Json::Int(raw) = state.codable.nodes[node] else {
        let found = describe(&state.codable.nodes[node]);
        call.x[21] = coding_error(
            call.host,
            CODER_READ_CORRUPT,
            &format!("Expected to decode Int but found {found} instead."),
        )?;
        return Ok(Outcome::Return);
    };
    let (metadata, table, out) = (call.x[1], call.x[3], call.x[8]);
    let size = call
        .host
        .read_u64(call.host.read_u64(metadata - 8)? + VWT_SIZE)?;
    let temp = call.host.alloc(size as usize + 8)?;
    let raw_buffer = call.host.alloc(8)?;
    call.host.write_u64(raw_buffer, raw as u64)?;
    let init = call.host.read_u64(table + 8 * 2)?;
    let task = Task::Guest {
        target: init,
        args: vec![raw_buffer, metadata, table],
        x8: temp,
        x20: metadata,
        after: After::RawInit {
            temp,
            out,
            metadata,
            raw: raw_buffer,
        },
    };
    start(state, call, vec![task], Finish::Nothing, Options::default())
}

/// A host conformance's `encode(to:)`: x0 the encoder, x1 Self, x2 the
/// table, x20 self.
fn witness_encode(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let node = coder_node(state, call.host, call.x[0], false)?;
    let task = Task::Encode {
        value: call.x[20],
        metadata: call.x[1],
        table: call.x[2],
        node,
    };
    start(state, call, vec![task], Finish::Nothing, Options::default())
}

/// A host conformance's `init(from:)`: x8 the result, x0 the decoder, x1
/// Self, x2 the table.
fn witness_decode(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let node = coder_node(state, call.host, call.x[0], true)?;
    let task = Task::Decode {
        out: call.x[8],
        metadata: call.x[1],
        table: call.x[2],
        node,
    };
    start(state, call, vec![task], Finish::Nothing, Options::default())
}

fn coder_options(host: &dyn SwiftHost, object: u64) -> Result<Options, String> {
    Ok(Options {
        formatting: host.read_u64(object + CODER_FORMATTING)?,
        date_case: host.read_u64(object + CODER_DATE_CASE)? as u32,
    })
}

/// `JSONEncoder.encode(_:)`: x0 the value by address, x1 T, x2 `T:
/// Encodable`, x20 the encoder. Returns the Data in x0 and x1.
fn json_encode(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let options = coder_options(call.host, call.x[20])?;
    let marks = (state.codable.nodes.len(), state.codable.containers.len());
    state.codable.nodes.push(Json::Pending);
    let root = state.codable.nodes.len() - 1;
    let task = Task::Encode {
        value: call.x[0],
        metadata: call.x[1],
        table: call.x[2],
        node: root,
    };
    start_marked(
        state,
        call,
        vec![task],
        Finish::Encoded { root },
        options,
        Some(marks),
    )
}

/// `JSONDecoder.decode(_:from:)`: x8 the result, x0 `T.Type`, x1 and x2 the
/// Data, x3 T, x4 `T: Decodable`, x20 the decoder.
fn json_decode(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let options = coder_options(call.host, call.x[20])?;
    let bytes = super::foundation::data_bytes(call.host, [call.x[1], call.x[2]])?;
    let marks = (state.codable.nodes.len(), state.codable.containers.len());
    let root = match serde_json::from_slice::<serde_json::Value>(&bytes) {
        Ok(value) => add_value(&mut state.codable.nodes, value),
        Err(error) => {
            call.x[21] = coding_error(
                call.host,
                CODER_READ_CORRUPT,
                &format!("The given data was not valid JSON. {error}"),
            )?;
            return Ok(Outcome::Return);
        }
    };
    let task = Task::Decode {
        out: call.x[8],
        metadata: call.x[3],
        table: call.x[4],
        node: root,
    };
    start_marked(
        state,
        call,
        vec![task],
        Finish::Nothing,
        options,
        Some(marks),
    )
}

fn add_value(nodes: &mut Vec<Json>, value: serde_json::Value) -> usize {
    let json = match value {
        serde_json::Value::Null => Json::Null,
        serde_json::Value::Bool(value) => Json::Bool(value),
        serde_json::Value::Number(number) => match number.as_i64() {
            Some(value) => Json::Int(value),
            None => Json::Double(number.as_f64().unwrap_or(f64::NAN)),
        },
        serde_json::Value::String(text) => Json::String(text.into_bytes()),
        serde_json::Value::Array(items) => Json::Array(
            items
                .into_iter()
                .map(|item| add_value(nodes, item))
                .collect(),
        ),
        serde_json::Value::Object(map) => Json::Object(
            map.into_iter()
                .map(|(key, item)| (key.into_bytes(), add_value(nodes, item)))
                .collect(),
        ),
    };
    nodes.push(json);
    nodes.len() - 1
}

fn start(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    tasks: Vec<Task>,
    finish: Finish,
    options: Options,
) -> Result<Outcome, String> {
    start_marked(state, call, tasks, finish, options, None)
}

fn start_marked(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    tasks: Vec<Task>,
    finish: Finish,
    mut options: Options,
    marks: Option<(usize, usize)>,
) -> Result<Outcome, String> {
    if marks.is_none()
        && let Some(outer) = state.codable.jobs.values().find(|job| job.marks.is_some())
    {
        // Nested coding inherits the outermost JSON coder's settings.
        options = outer.options;
    }
    let job = Job {
        tasks,
        finish,
        options,
        saved_self: call.x[20],
        result: [0; 2],
        marks,
    };
    state.codable.next_job += 1;
    let id = state.codable.next_job;
    state.codable.jobs.insert(id, job);
    run(state, call, id)
}

fn resume(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let id = data[0];
    let error = call.x[21];
    if error != 0 {
        return end(state, call, id, Some(error));
    }
    let after = state
        .codable
        .jobs
        .get_mut(&id)
        .and_then(|job| job.tasks.pop())
        .ok_or("Missing Codable continuation.")?;
    let Task::Guest { after, .. } = after else {
        return Err("Codable continuation lost its guest call.".into());
    };
    if let Some(error) = handle_after(state, call, id, after)? {
        return end(state, call, id, Some(error));
    }
    run(state, call, id)
}

/// Runs tasks until one calls the guest or none are left.
fn run(state: &mut SwiftState, call: &mut SwiftCall<'_>, id: u64) -> Result<Outcome, String> {
    loop {
        let job = state
            .codable
            .jobs
            .get_mut(&id)
            .ok_or("Missing Codable job.")?;
        let Some(task) = job.tasks.pop() else {
            return end(state, call, id, None);
        };
        let error = match task {
            Task::Guest {
                target,
                ref args,
                x8,
                x20,
                ..
            } => {
                let args = args.clone();
                // Keep the call on the stack until it returns.
                job.tasks.push(task);
                call.x[8] = x8;
                call.x[21] = 0;
                return Ok(Outcome::Call {
                    target,
                    args,
                    context: Some(x20),
                    resume,
                    data: vec![id],
                });
            }
            Task::Encode {
                value,
                metadata,
                table,
                node,
            } => encode_value(state, call.host, id, value, metadata, table, node)?,
            Task::Decode {
                out,
                metadata,
                table,
                node,
            } => decode_value(state, call.host, id, out, metadata, table, node)?,
            Task::Dictionary {
                temp,
                count,
                key,
                value,
                out,
            } => {
                build_dictionary(state, call.host, temp, count, key, value, out)?;
                None
            }
            Task::Free(address) => {
                call.host.free(address)?;
                None
            }
        };
        if let Some(error) = error {
            return end(state, call, id, Some(error));
        }
    }
}

/// Finishes a job: returns its result or throws `error`.
fn end(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    id: u64,
    error: Option<u64>,
) -> Result<Outcome, String> {
    let job = state
        .codable
        .jobs
        .remove(&id)
        .ok_or("Missing Codable job.")?;
    call.x[20] = job.saved_self;
    call.x[21] = 0;
    let mut error = error;
    if error.is_none() {
        match job.finish {
            Finish::Nothing => {}
            Finish::Words => [call.x[0], call.x[1]] = job.result,
            Finish::Encoded { root } => {
                let mut out = Vec::new();
                match write_json(
                    &state.codable.nodes,
                    root,
                    job.options.formatting,
                    0,
                    &mut out,
                ) {
                    Ok(()) => {
                        let heap = state.foundation.heap_metadata;
                        [call.x[0], call.x[1]] =
                            super::foundation::make_data(call.host, heap, &out)?;
                    }
                    Err(message) => {
                        error = Some(coding_error(call.host, CODER_INVALID_VALUE, &message)?);
                    }
                }
            }
        }
    }
    if let Some((nodes, containers)) = job.marks
        && !state
            .codable
            .jobs
            .values()
            .any(|other| other.marks.is_some())
    {
        state.codable.nodes.truncate(nodes);
        state.codable.containers.truncate(containers);
    }
    if let Some(error) = error {
        call.x[21] = error;
    }
    Ok(Outcome::Return)
}

fn push(state: &mut SwiftState, id: u64, task: Task) -> Result<(), String> {
    state
        .codable
        .jobs
        .get_mut(&id)
        .ok_or("Missing Codable job.")?
        .tasks
        .push(task);
    Ok(())
}

fn new_node(state: &mut SwiftState) -> usize {
    state.codable.nodes.push(Json::Pending);
    state.codable.nodes.len() - 1
}

fn is_type(state: &SwiftState, metadata: u64, symbol: &str) -> bool {
    state.data_symbol(symbol) == Some(metadata)
}

/// Handles a guest call's results. Returns an error to throw.
fn handle_after(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    id: u64,
    after: After,
) -> Result<Option<u64>, String> {
    let host = &mut *call.host;
    match after {
        After::Nothing => {}
        After::OptionalTag {
            value,
            payload,
            table,
            node,
        } => {
            if call.x[0] & 0xffff_ffff != 0 {
                state.codable.nodes[node] = Json::Null;
            } else {
                push(
                    state,
                    id,
                    Task::Encode {
                        value,
                        metadata: payload,
                        table,
                        node,
                    },
                )?;
            }
        }
        After::RawValue { buffer, node } => {
            let raw = host.read_u64(buffer)? as i64;
            host.free(buffer)?;
            state.codable.nodes[node] = Json::Int(raw);
        }
        After::RawInit {
            temp,
            out,
            metadata,
            raw,
        } => {
            host.free(raw)?;
            let witnesses = host.read_u64(metadata - 8)?;
            let size = host.read_u64(witnesses + VWT_SIZE)?;
            push(
                state,
                id,
                Task::Guest {
                    target: host.read_u64(witnesses + VWT_GET_TAG)?,
                    args: vec![temp, 1, metadata],
                    x8: 0,
                    x20: 0,
                    after: After::RawInitTag { temp, out, size },
                },
            )?;
        }
        After::RawInitTag { temp, out, size } => {
            if call.x[0] & 0xffff_ffff != 0 {
                host.free(temp)?;
                return coding_error(
                    host,
                    CODER_READ_CORRUPT,
                    "Cannot initialize the value from an invalid raw value.",
                )
                .map(Some);
            }
            let bytes = host
                .read(temp, size as usize)
                .ok_or("Unmapped raw value result.")?;
            host.write(out, &bytes)?;
            host.free(temp)?;
        }
        After::Key(KeyUse::Encode { container, value }) => {
            let name = abi::read_string(host, [call.x[0], call.x[1]])?;
            let container = state.codable.containers[container];
            let child = new_node(state);
            if let Json::Object(fields) = &mut state.codable.nodes[container.node] {
                // Encoding a key again replaces its value, as Foundation does.
                match fields.iter_mut().find(|(key, _)| *key == name) {
                    Some(field) => field.1 = child,
                    None => fields.push((name, child)),
                }
            }
            match value {
                Field::Json(json) => state.codable.nodes[child] = json,
                Field::Value {
                    value,
                    metadata,
                    table,
                } => {
                    push(
                        state,
                        id,
                        Task::Encode {
                            value,
                            metadata,
                            table,
                            node: child,
                        },
                    )?;
                }
            }
        }
        After::Key(KeyUse::Decode { container, kind }) => {
            let name = abi::read_string(host, [call.x[0], call.x[1]])?;
            let container = state.codable.containers[container];
            let found = match &state.codable.nodes[container.node] {
                Json::Object(fields) => fields
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|field| field.1),
                _ => None,
            };
            let Some(node) = found else {
                let text = String::from_utf8_lossy(&name);
                return coding_error(
                    host,
                    CODER_VALUE_NOT_FOUND,
                    &format!("No value associated with key \"{text}\"."),
                )
                .map(Some);
            };
            let strings = |symbol| state.data_symbol(symbol).unwrap_or(0);
            match kind {
                Wanted::Value {
                    out,
                    metadata,
                    table,
                } => {
                    push(
                        state,
                        id,
                        Task::Decode {
                            out,
                            metadata,
                            table,
                            node,
                        },
                    )?;
                }
                Wanted::String | Wanted::Int | Wanted::Bool | Wanted::Double => {
                    let metadata = match kind {
                        Wanted::String => strings(super::strings::STRING_METADATA),
                        Wanted::Int => strings(super::strings::INT_METADATA),
                        Wanted::Bool => strings(super::strings::BOOL_METADATA),
                        _ => strings(super::strings::DOUBLE_METADATA),
                    };
                    let scratch = host.alloc(16)?;
                    let error = decode_value(state, host, id, scratch, metadata, 0, node)?;
                    if let Some(error) = error {
                        host.free(scratch)?;
                        return Ok(Some(error));
                    }
                    let words = [host.read_u64(scratch)?, host.read_u64(scratch + 8)?];
                    host.free(scratch)?;
                    let job = state
                        .codable
                        .jobs
                        .get_mut(&id)
                        .ok_or("Missing Codable job.")?;
                    job.result = words;
                    if matches!(kind, Wanted::Double) {
                        call.v[0][..8].copy_from_slice(&words[0].to_le_bytes());
                    }
                }
            }
        }
    }
    Ok(None)
}

/// Encodes a value into `node`: host types directly, others through their
/// `encode(to:)`.
fn encode_value(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    id: u64,
    value: u64,
    metadata: u64,
    table: u64,
    node: usize,
) -> Result<Option<u64>, String> {
    use super::strings::{BOOL_METADATA, DOUBLE_METADATA, INT_METADATA, STRING_METADATA};
    let json = if is_type(state, metadata, STRING_METADATA) {
        Json::String(abi::read_string(
            host,
            [host.read_u64(value)?, host.read_u64(value + 8)?],
        )?)
    } else if is_type(state, metadata, INT_METADATA) {
        Json::Int(host.read_u64(value)? as i64)
    } else if is_type(state, metadata, BOOL_METADATA) {
        Json::Bool(host.read(value, 1).ok_or("Unmapped Bool.")?[0] & 1 != 0)
    } else if is_type(state, metadata, DOUBLE_METADATA) {
        Json::Double(f64::from_bits(host.read_u64(value)?))
    } else {
        let layout = state.codable.layout;
        let conformance = if table == 0 { 0 } else { host.read_u64(table)? };
        if conformance == layout.date_encodable {
            let date = f64::from_bits(host.read_u64(value)?);
            match encode_date(state, date) {
                Ok(json) => json,
                Err(message) => return coding_error(host, CODER_INVALID_VALUE, &message).map(Some),
            }
        } else if conformance == layout.array_encodable {
            let element = host.read_u64(metadata + 16)?;
            let element_table = host.read_u64(table - 8)?;
            let items =
                super::collections::array_items(state, host, metadata, host.read_u64(value)?)?;
            let children: Vec<usize> = items.iter().map(|_| new_node(state)).collect();
            for (&item, &child) in items.iter().zip(&children).rev() {
                push(
                    state,
                    id,
                    Task::Encode {
                        value: item,
                        metadata: element,
                        table: element_table,
                        node: child,
                    },
                )?;
            }
            Json::Array(children)
        } else if conformance == layout.optional_encodable {
            let payload = host.read_u64(metadata + 16)?;
            let payload_table = host.read_u64(table - 8)?;
            let witnesses = host.read_u64(payload - 8)?;
            push(
                state,
                id,
                Task::Guest {
                    target: host.read_u64(witnesses + VWT_GET_TAG)?,
                    args: vec![value, 1, payload],
                    x8: 0,
                    x20: 0,
                    after: After::OptionalTag {
                        value,
                        payload,
                        table: payload_table,
                        node,
                    },
                },
            )?;
            return Ok(None);
        } else if conformance == layout.dictionary_encodable {
            let key = host.read_u64(metadata + 16)?;
            let item = host.read_u64(metadata + 24)?;
            let key_table = host.read_u64(table - 8)?;
            let item_table = host.read_u64(table - 16)?;
            let entries = super::hashed::entries(host, host.read_u64(value)?, key, item)?;
            if is_type(state, key, STRING_METADATA) || is_type(state, key, INT_METADATA) {
                // String and Int keys make a JSON object, as `_DictionaryCodingKey`.
                let mut fields = Vec::with_capacity(entries.len());
                for &(key_address, value_address) in &entries {
                    let name = if is_type(state, key, STRING_METADATA) {
                        abi::read_string(
                            host,
                            [host.read_u64(key_address)?, host.read_u64(key_address + 8)?],
                        )?
                    } else {
                        (host.read_u64(key_address)? as i64)
                            .to_string()
                            .into_bytes()
                    };
                    let child = new_node(state);
                    push(
                        state,
                        id,
                        Task::Encode {
                            value: value_address,
                            metadata: item,
                            table: item_table,
                            node: child,
                        },
                    )?;
                    fields.push((name, child));
                }
                Json::Object(fields)
            } else {
                // Other keys alternate with their values in an array.
                let mut children = Vec::with_capacity(entries.len() * 2);
                for &(key_address, value_address) in &entries {
                    let key_node = new_node(state);
                    let value_node = new_node(state);
                    push(
                        state,
                        id,
                        Task::Encode {
                            value: value_address,
                            metadata: item,
                            table: item_table,
                            node: value_node,
                        },
                    )?;
                    push(
                        state,
                        id,
                        Task::Encode {
                            value: key_address,
                            metadata: key,
                            table: key_table,
                            node: key_node,
                        },
                    )?;
                    children.extend([key_node, value_node]);
                }
                Json::Array(children)
            }
        } else if table == 0 {
            return Err(format!(
                "Encoding a value of type {metadata:#x} needs its Encodable conformance."
            ));
        } else {
            // A type with its own encode(to:).
            let encoder = make_coder(state, host, node, false)?;
            push(state, id, Task::Free(encoder))?;
            push(
                state,
                id,
                Task::Guest {
                    target: host.read_u64(table + 8)?,
                    args: vec![encoder, metadata, table],
                    x8: 0,
                    x20: value,
                    after: After::Nothing,
                },
            )?;
            return Ok(None);
        }
    };
    state.codable.nodes[node] = json;
    Ok(None)
}

fn job_options(state: &SwiftState) -> Options {
    state
        .codable
        .jobs
        .values()
        .find(|job| job.marks.is_some())
        .map(|job| job.options)
        .unwrap_or_default()
}

fn encode_date(state: &SwiftState, date: f64) -> Result<Json, String> {
    let options = job_options(state);
    Ok(match options.date_case {
        STRATEGY_SECONDS => Json::Double(date + REFERENCE_DATE_SINCE_1970),
        STRATEGY_MILLISECONDS => Json::Double((date + REFERENCE_DATE_SINCE_1970) * 1000.0),
        STRATEGY_ISO8601 => Json::String(iso8601(date + REFERENCE_DATE_SINCE_1970).into_bytes()),
        STRATEGY_FORMATTED | STRATEGY_CUSTOM => {
            return Err(
                "Ycode's JSONEncoder doesn't support .formatted or .custom date strategies yet."
                    .into(),
            );
        }
        _ => Json::Double(date),
    })
}

/// `ISO8601DateFormatter`'s default format, in UTC.
fn iso8601(unix: f64) -> String {
    let seconds = unix.floor() as i64;
    let days = seconds.div_euclid(86_400);
    let time = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        time / 3600,
        time % 3600 / 60,
        time % 60
    )
}

/// Days since 1970-01-01 to a proleptic Gregorian date (Howard Hinnant's
/// algorithm).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn parse_iso8601(text: &[u8]) -> Option<f64> {
    let text = std::str::from_utf8(text).ok()?;
    let (date, time) = text.split_once('T')?;
    let mut parts = date.split('-').map(|part| part.parse::<i64>().ok());
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    let (time, offset) = if let Some(time) = time.strip_suffix('Z') {
        (time, 0)
    } else {
        let split = time.rfind(['+', '-'])?;
        let (time, zone) = time.split_at(split);
        let sign = if zone.starts_with('-') { -1 } else { 1 };
        let zone = zone[1..].replace(':', "");
        let hours: i64 = zone.get(..2)?.parse().ok()?;
        let minutes: i64 = zone.get(2..4).unwrap_or("00").parse().ok()?;
        (time, sign * (hours * 3600 + minutes * 60))
    };
    let mut clock = time.split(':').map(|part| part.parse::<i64>().ok());
    let (hour, minute, second) = (clock.next()??, clock.next()??, clock.next()??);
    Some(
        (days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset)
            as f64,
    )
}

/// Decodes `node` into `out`: host types directly, others through their
/// `init(from:)`.
fn decode_value(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    id: u64,
    out: u64,
    metadata: u64,
    table: u64,
    node: usize,
) -> Result<Option<u64>, String> {
    use super::strings::{BOOL_METADATA, DOUBLE_METADATA, INT_METADATA, STRING_METADATA};
    let json = state.codable.nodes[node].clone();
    let mismatch = |host: &mut dyn SwiftHost, wanted: &str| {
        let found = describe(&json);
        let code = if matches!(json, Json::Null) {
            CODER_VALUE_NOT_FOUND
        } else {
            CODER_READ_CORRUPT
        };
        coding_error(
            host,
            code,
            &format!("Expected to decode {wanted} but found {found} instead."),
        )
        .map(Some)
    };
    if is_type(state, metadata, STRING_METADATA) {
        let Json::String(text) = &json else {
            return mismatch(host, "String");
        };
        let words = abi::make_string(host, text)?;
        host.write_u64(out, words[0])?;
        host.write_u64(out + 8, words[1])?;
        return Ok(None);
    }
    if is_type(state, metadata, INT_METADATA) {
        let value = match json {
            Json::Int(value) => value,
            Json::Double(value) if value.fract() == 0.0 && value.abs() < 9.2e18 => value as i64,
            _ => return mismatch(host, "Int"),
        };
        host.write_u64(out, value as u64)?;
        return Ok(None);
    }
    if is_type(state, metadata, BOOL_METADATA) {
        let Json::Bool(value) = json else {
            return mismatch(host, "Bool");
        };
        host.write(out, &[u8::from(value)])?;
        return Ok(None);
    }
    let number = match json {
        Json::Int(value) => Some(value as f64),
        Json::Double(value) => Some(value),
        _ => None,
    };
    if is_type(state, metadata, DOUBLE_METADATA) {
        let Some(value) = number else {
            return mismatch(host, "Double");
        };
        host.write_u64(out, value.to_bits())?;
        return Ok(None);
    }
    let layout = state.codable.layout;
    let conformance = if table == 0 { 0 } else { host.read_u64(table)? };
    if conformance == layout.date_decodable {
        let options = job_options(state);
        let date = match (options.date_case, &json, number) {
            (STRATEGY_SECONDS, _, Some(value)) => value - REFERENCE_DATE_SINCE_1970,
            (STRATEGY_MILLISECONDS, _, Some(value)) => value / 1000.0 - REFERENCE_DATE_SINCE_1970,
            (STRATEGY_ISO8601, Json::String(text), _) => match parse_iso8601(text) {
                Some(unix) => unix - REFERENCE_DATE_SINCE_1970,
                None => {
                    return coding_error(
                        host,
                        CODER_READ_CORRUPT,
                        "Expected date string to be ISO8601-formatted.",
                    )
                    .map(Some);
                }
            },
            (STRATEGY_FORMATTED | STRATEGY_CUSTOM, _, _) => {
                return Err("Ycode's JSONDecoder doesn't support .formatted or .custom date strategies yet.".into());
            }
            (STRATEGY_ISO8601, _, _) => return mismatch(host, "String"),
            (_, _, Some(value)) => value,
            _ => return mismatch(host, "Double"),
        };
        host.write_u64(out, date.to_bits())?;
        return Ok(None);
    }
    if conformance == layout.array_decodable {
        let Json::Array(children) = json else {
            return mismatch(host, "Array<Any>");
        };
        let element = host.read_u64(metadata + 16)?;
        let element_table = host.read_u64(table - 8)?;
        let buffer = if children.is_empty() {
            state
                .data_symbol("__swiftEmptyArrayStorage")
                .ok_or("The empty array storage is missing.")?
        } else {
            let witnesses = host.read_u64(element - 8)?;
            let stride = host.read_u64(witnesses + VWT_STRIDE)?.max(1);
            let align = (host.read_u64(witnesses + VWT_FLAGS)? & 0xff) + 1;
            if align > 16 {
                return Err("Decoding arrays of over-aligned elements is not supported.".into());
            }
            let count = children.len() as u64;
            let storage = super::collections::native_storage_metadata(state);
            let zeros = vec![0; (stride * count) as usize];
            let buffer = abi::alloc_array(host, storage, stride, count, &zeros)?;
            for (index, &child) in children.iter().enumerate().rev() {
                let slot = buffer + abi::ARRAY_ELEMENTS_OFFSET + stride * index as u64;
                push(
                    state,
                    id,
                    Task::Decode {
                        out: slot,
                        metadata: element,
                        table: element_table,
                        node: child,
                    },
                )?;
            }
            buffer
        };
        host.write_u64(out, buffer)?;
        return Ok(None);
    }
    if conformance == layout.optional_decodable {
        let payload = host.read_u64(metadata + 16)?;
        let payload_table = host.read_u64(table - 8)?;
        let witnesses = host.read_u64(payload - 8)?;
        let store = host.read_u64(witnesses + VWT_STORE_TAG)?;
        let is_nil = matches!(json, Json::Null);
        push(
            state,
            id,
            Task::Guest {
                target: store,
                args: vec![out, u64::from(is_nil), 1, payload],
                x8: 0,
                x20: 0,
                after: After::Nothing,
            },
        )?;
        if !is_nil {
            push(
                state,
                id,
                Task::Decode {
                    out,
                    metadata: payload,
                    table: payload_table,
                    node,
                },
            )?;
        }
        return Ok(None);
    }
    if conformance == layout.dictionary_decodable {
        let key = host.read_u64(metadata + 16)?;
        let item = host.read_u64(metadata + 24)?;
        let key_table = host.read_u64(table - 8)?;
        let item_table = host.read_u64(table - 16)?;
        let key_size = host.read_u64(host.read_u64(key - 8)? + VWT_STRIDE)?.max(1);
        let item_size = host.read_u64(host.read_u64(item - 8)? + VWT_STRIDE)?.max(1);
        let string_keys = is_type(state, key, STRING_METADATA);
        let int_keys = is_type(state, key, INT_METADATA);
        let pairs: Vec<(Result<Vec<u8>, usize>, usize)> = match (&json, string_keys || int_keys) {
            (Json::Object(fields), true) => fields
                .iter()
                .map(|(name, child)| (Ok(name.clone()), *child))
                .collect(),
            (Json::Array(children), false) if children.len() % 2 == 0 => children
                .chunks(2)
                .map(|pair| (Err(pair[0]), pair[1]))
                .collect(),
            (Json::Array(_), false) => {
                return coding_error(
                    host,
                    CODER_READ_CORRUPT,
                    "Expected collection of key-value pairs; encountered odd-length array instead.",
                )
                .map(Some);
            }
            _ => {
                let wanted = if string_keys || int_keys {
                    "Dictionary<String, Any>"
                } else {
                    "Array<Any>"
                };
                return mismatch(host, wanted);
            }
        };
        let count = pairs.len() as u64;
        let temp = host.alloc(((key_size + item_size) * count).max(1) as usize)?;
        push(
            state,
            id,
            Task::Dictionary {
                temp,
                count,
                key,
                value: item,
                out,
            },
        )?;
        for (index, (name, child)) in pairs.into_iter().enumerate().rev() {
            let key_slot = temp + (key_size + item_size) * index as u64;
            let item_slot = key_slot + key_size;
            push(
                state,
                id,
                Task::Decode {
                    out: item_slot,
                    metadata: item,
                    table: item_table,
                    node: child,
                },
            )?;
            match name {
                Ok(name) if string_keys => {
                    let words = abi::make_string(host, &name)?;
                    host.write_u64(key_slot, words[0])?;
                    host.write_u64(key_slot + 8, words[1])?;
                }
                Ok(name) => {
                    let Some(value) = std::str::from_utf8(&name)
                        .ok()
                        .and_then(|text| text.parse::<i64>().ok())
                    else {
                        return coding_error(
                            host,
                            CODER_READ_CORRUPT,
                            "Expected Int key but found a string that isn't one.",
                        )
                        .map(Some);
                    };
                    host.write_u64(key_slot, value as u64)?;
                }
                Err(key_node) => {
                    push(
                        state,
                        id,
                        Task::Decode {
                            out: key_slot,
                            metadata: key,
                            table: key_table,
                            node: key_node,
                        },
                    )?;
                }
            }
        }
        return Ok(None);
    }
    if table == 0 {
        return Err(format!(
            "Decoding a value of type {metadata:#x} needs its Decodable conformance."
        ));
    }
    let decoder = make_coder(state, host, node, true)?;
    push(state, id, Task::Free(decoder))?;
    push(
        state,
        id,
        Task::Guest {
            target: host.read_u64(table + 8)?,
            args: vec![decoder, metadata, table],
            x8: out,
            x20: metadata,
            after: After::Nothing,
        },
    )?;
    Ok(None)
}

fn build_dictionary(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    temp: u64,
    count: u64,
    key: u64,
    value: u64,
    out: u64,
) -> Result<(), String> {
    let key_size = host.read_u64(host.read_u64(key - 8)? + VWT_STRIDE)?.max(1);
    let key_bytes = host.read_u64(host.read_u64(key - 8)? + VWT_SIZE)?;
    let value_size = host
        .read_u64(host.read_u64(value - 8)? + VWT_STRIDE)?
        .max(1);
    let value_bytes = host.read_u64(host.read_u64(value - 8)? + VWT_SIZE)?;
    let mut entries = Vec::with_capacity(count as usize);
    for index in 0..count {
        let key_slot = temp + (key_size + value_size) * index;
        entries.push((
            host.read(key_slot, key_bytes as usize)
                .ok_or("Unmapped dictionary key.")?,
            host.read(key_slot + key_size, value_bytes as usize)
                .ok_or("Unmapped dictionary value.")?,
        ));
    }
    host.free(temp)?;
    let storage = super::hashed::build(state, host, key, value, &entries)?;
    host.write_u64(out, storage)
}

/// Serializes `node` as Foundation's JSONEncoder does.
fn write_json(
    nodes: &[Json],
    node: usize,
    formatting: u64,
    depth: usize,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    let pretty = formatting & FORMAT_PRETTY != 0;
    let indent = |out: &mut Vec<u8>, depth: usize| {
        if pretty {
            out.push(b'\n');
            out.extend(std::iter::repeat_n(b' ', depth * 2));
        }
    };
    match &nodes[node] {
        // A value that encoded nothing, as Foundation, encodes an empty object.
        Json::Pending => out.extend_from_slice(b"{}"),
        Json::Null => out.extend_from_slice(b"null"),
        Json::Bool(value) => out.extend_from_slice(if *value { b"true" } else { b"false" }),
        Json::Int(value) => out.extend_from_slice(value.to_string().as_bytes()),
        Json::Double(value) => {
            if !value.is_finite() {
                return Err(format!("Unable to encode Double.{value} directly in JSON."));
            }
            out.extend_from_slice(format_double(*value).as_bytes());
        }
        Json::String(text) => write_string(text, formatting & FORMAT_UNESCAPED_SLASHES == 0, out),
        Json::Array(children) => {
            out.push(b'[');
            for (index, &child) in children.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                indent(out, depth + 1);
                write_json(nodes, child, formatting, depth + 1, out)?;
            }
            if !children.is_empty() {
                indent(out, depth);
            }
            out.push(b']');
        }
        Json::Object(fields) => {
            let mut fields: Vec<&(Vec<u8>, usize)> = fields.iter().collect();
            if formatting & FORMAT_SORTED != 0 {
                fields.sort_by(|a, b| a.0.cmp(&b.0));
            }
            out.push(b'{');
            for (index, (name, child)) in fields.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                indent(out, depth + 1);
                write_string(name, formatting & FORMAT_UNESCAPED_SLASHES == 0, out);
                out.extend_from_slice(if pretty { b" : " } else { b":" });
                write_json(nodes, *child, formatting, depth + 1, out)?;
            }
            if !fields.is_empty() {
                indent(out, depth);
            }
            out.push(b'}');
        }
    }
    Ok(())
}

/// The shortest text that reads back as `value`, without a fraction for
/// whole numbers, as `JSONEncoder` writes them.
fn format_double(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e16 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

fn write_string(text: &[u8], escape_slashes: bool, out: &mut Vec<u8>) {
    out.push(b'"');
    for &byte in text {
        match byte {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'/' if escape_slashes => out.extend_from_slice(b"\\/"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\t' => out.extend_from_slice(b"\\t"),
            0x08 => out.extend_from_slice(b"\\b"),
            0x0c => out.extend_from_slice(b"\\f"),
            byte if byte < 0x20 => out.extend_from_slice(format!("\\u{byte:04x}").as_bytes()),
            byte => out.push(byte),
        }
    }
    out.push(b'"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_json_as_foundation() {
        let nodes = vec![
            Json::Object(vec![(b"b/c".to_vec(), 1), (b"a".to_vec(), 2)]),
            Json::Array(vec![3, 4]),
            Json::Double(1.5),
            Json::Int(1),
            Json::Double(7e8),
        ];
        let mut out = Vec::new();
        write_json(&nodes, 0, 0, 0, &mut out).unwrap();
        assert_eq!(out, br#"{"b\/c":[1,700000000],"a":1.5}"#);
        out.clear();
        write_json(
            &nodes,
            0,
            FORMAT_SORTED | FORMAT_PRETTY | FORMAT_UNESCAPED_SLASHES,
            0,
            &mut out,
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "{\n  \"a\" : 1.5,\n  \"b/c\" : [\n    1,\n    700000000\n  ]\n}"
        );
    }

    #[test]
    fn iso8601_round_trips() {
        assert_eq!(iso8601(0.0), "1970-01-01T00:00:00Z");
        assert_eq!(iso8601(978_307_200.0), "2001-01-01T00:00:00Z");
        assert_eq!(
            parse_iso8601(b"2024-02-29T12:34:56Z"),
            Some(1_709_210_096.0)
        );
        assert_eq!(
            parse_iso8601(b"2024-02-29T14:34:56+02:00"),
            Some(1_709_210_096.0)
        );
    }

    #[test]
    fn parses_json_into_nodes() {
        let mut nodes = Vec::new();
        let root = add_value(
            &mut nodes,
            serde_json::from_str(r#"{"a":[1,2.5,"x",null,true]}"#).unwrap(),
        );
        let Json::Object(fields) = &nodes[root] else {
            panic!()
        };
        let Json::Array(items) = &nodes[fields[0].1] else {
            panic!()
        };
        let values: Vec<&Json> = items.iter().map(|&index| &nodes[index]).collect();
        assert_eq!(
            values,
            [
                &Json::Int(1),
                &Json::Double(2.5),
                &Json::String(b"x".to_vec()),
                &Json::Null,
                &Json::Bool(true)
            ]
        );
    }
}
