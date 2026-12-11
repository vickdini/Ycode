//! Dynamic casts, metadata lookup by mangled name, witness tables, errors, and Any bridging.
//!
//! Layouts follow the arm64 Swift 5 ABI: `include/swift/ABI/Metadata.h` and
//! `MetadataValues.h` for metadata, descriptors, and flags, `docs/ABI/Mangling.rst` for
//! type names, and `stdlib/public/runtime` (`DynamicCast.cpp`, `MetadataLookup.cpp`,
//! `ProtocolConformance.cpp`, `ErrorObject.mm`) for runtime behavior.
//!
//! Work that needs guest code (metadata accessors, value witnesses, witness table
//! accessors, Foundation bridging) runs as a [`Seq`] of guest calls, or as a [`TypeJob`]
//! for mangled names, resumed through [`Outcome::Call`].

use std::collections::{BTreeMap, VecDeque};

use super::{NumberValue, Outcome, SwiftCall, SwiftData, SwiftHost, SwiftState, abi};

mod conformances;
mod stdlib;
mod dictionaries;
mod result;
use dictionaries::{
    DICTIONARY_LITERAL, DICTIONARY_STORAGE_DESTROY, DICTIONARY_TO_NSDICTIONARY,
    DICTIONARY_UP_CAST,
};

// MetadataKind values. Kinds above `LAST_ENUMERATED_KIND` are class isa pointers.
const KIND_STRUCT: u64 = 0x200;
const KIND_ENUM: u64 = 0x201;
const KIND_TUPLE: u64 = 0x301;
const KIND_OPTIONAL: u64 = 0x202;
const KIND_FOREIGN_CLASS: u64 = 0x203;
const KIND_EXISTENTIAL: u64 = 0x303;
const KIND_METATYPE: u64 = 0x304;
const KIND_OBJC_WRAPPER: u64 = 0x305;
const KIND_EXISTENTIAL_METATYPE: u64 = 0x306;
const KIND_HEAP_LOCAL_VARIABLE: u64 = 0x400;
const LAST_ENUMERATED_KIND: u64 = 0x7ff;

// Value witness table layout.
const VWT_DESTROY: u64 = 8;
const VWT_INIT_COPY: u64 = 16;
const VWT_ASSIGN_COPY: u64 = 24;
const VWT_INIT_TAKE: u64 = 32;
const VWT_ASSIGN_TAKE: u64 = 40;
const VWT_GET_TAG: u64 = 48;
const VWT_STORE_TAG: u64 = 56;
const VWT_SIZE: u64 = 64;
const VWT_STRIDE: u64 = 72;
const VWT_FLAGS: u64 = 80;
const VWT_EXTRA_INHABITANTS: u64 = 84;
const VWT_GET_ENUM_TAG: u64 = 88;
const VWT_BYTES: usize = 88;
const ENUM_VWT_BYTES: usize = 112;

// ValueWitnessFlags.
const VW_ALIGN_MASK: u32 = 0xff;
const VW_NON_POD: u32 = 0x1_0000;
const VW_NON_INLINE: u32 = 0x2_0000;
const VW_NON_BITWISE_TAKABLE: u32 = 0x10_0000;
const VW_HAS_ENUM_WITNESSES: u32 = 0x20_0000;

/// Extra inhabitants of a heap object pointer on arm64 Darwin, capped at `INT_MAX`.
const POINTER_EXTRA_INHABITANTS: u32 = 0x7fff_ffff;
/// Words in an existential's inline value buffer.
const BUFFER_BYTES: u64 = 24;
/// A heap box's value follows its object header.
const BOX_HEADER: u64 = abi::HEAP_OBJECT_HEADER;

// ExistentialTypeFlags.
const EXISTENTIAL_CLASS_CONSTRAINT_ANY: u32 = 0x8000_0000;
const EXISTENTIAL_HAS_SUPERCLASS: u32 = 0x4000_0000;
const EXISTENTIAL_WITNESS_TABLES: u32 = 0x00ff_ffff;
const SPECIAL_PROTOCOL_ERROR: u32 = 1;

// DynamicCastFlags.
const CAST_UNCONDITIONAL: u64 = 1;
const CAST_TAKE_ON_SUCCESS: u64 = 2;
const CAST_DESTROY_ON_FAILURE: u64 = 4;

// ContextDescriptorKind and flags.
const CONTEXT_MODULE: u32 = 0;
const CONTEXT_EXTENSION: u32 = 1;
const CONTEXT_ANONYMOUS: u32 = 2;
const CONTEXT_PROTOCOL: u32 = 3;
const CONTEXT_CLASS: u32 = 16;
const CONTEXT_STRUCT: u32 = 17;
const CONTEXT_ENUM: u32 = 18;
const CONTEXT_UNIQUE: u32 = 0x40;
const CONTEXT_GENERIC: u32 = 0x80;
/// Offset of the generic context header after a type context descriptor's fields.
const CLASS_GENERIC_HEADER: u64 = 44;
const VALUE_GENERIC_HEADER: u64 = 28;

// ProtocolRequirementFlags.
const REQUIREMENT_KIND_MASK: u32 = 0xf;
const REQUIREMENT_BASE_PROTOCOL: u32 = 0;
const REQUIREMENT_METHOD: u32 = 1;
const REQUIREMENT_GETTER: u32 = 3;
const REQUIREMENT_INSTANCE: u32 = 0x10;
/// Protocol descriptor header before the requirement signature and requirements.
const PROTOCOL_HEADER: u64 = 24;
const GENERIC_REQUIREMENT_BYTES: u64 = 12;

// ConformanceFlags.
const CONFORMANCE_RETROACTIVE: u32 = 0x40;
const CONFORMANCE_RESILIENT: u32 = 0x1_0000;
const CONFORMANCE_GENERIC_TABLE: u32 = 0x2_0000;

/// Symbolic reference to a base protocol's witness table accessor (Mangling.rst).
const SYMBOLIC_ASSOCIATED_CONFORMANCE_ACCESS: u8 = 0x07;

/// A Swift error box (`SwiftError` in ErrorObject.h): an NSError-sized header, the
/// value's metadata and Error conformance, two Hashable cache words, then the value.
pub const SWIFT_ERROR_TYPE: u64 = 40;
pub const SWIFT_ERROR_CONFORMANCE: u64 = 48;
pub const SWIFT_ERROR_HEADER: u64 = 72;

const ANY_SYMBOL: &str = "_$sypN";
const ANY_OBJECT_SYMBOL: &str = "_$syXlN";
const ERROR_PROTOCOL: &str = "_$ss5ErrorMp";
const ERROR_REQUIREMENTS: [(&str, u32, &str); 4] = [
    (
        "_$ss5ErrorP7_domainSSvgTq",
        REQUIREMENT_GETTER,
        ERROR_DOMAIN,
    ),
    ("_$ss5ErrorP5_codeSivgTq", REQUIREMENT_GETTER, ERROR_CODE),
    (
        "_$ss5ErrorP9_userInfoyXlSgvgTq",
        REQUIREMENT_GETTER,
        ERROR_USER_INFO,
    ),
    (
        "_$ss5ErrorP19_getEmbeddedNSErroryXlSgyFTq",
        REQUIREMENT_METHOD,
        ERROR_EMBEDDED,
    ),
];
const ERROR_DOMAIN: &str = "_$ss5ErrorPsE7_domainSSvg";
const ERROR_CODE: &str = "_$ss5ErrorPsE5_codeSivg";
const ERROR_USER_INFO: &str = "_$ss5ErrorPsE9_userInfoyXlSgvg";
const ERROR_EMBEDDED: &str = "_$ss5ErrorPsE19_getEmbeddedNSErroryXlSgyF";

const GET_TYPE: &str = "_swift_getTypeByMangledNameInContext";
const GET_TYPE_IN_STATE: &str = "_swift_getTypeByMangledNameInContextInMetadataState";
const GET_WITNESS_TABLE: &str = "_swift_getWitnessTable";
const GET_FOREIGN_TYPE: &str = "_swift_getForeignTypeMetadata";
const DYNAMIC_CAST: &str = "_swift_dynamicCast";
const GET_DYNAMIC_TYPE: &str = "_swift_getDynamicType";
const GET_ERROR_VALUE: &str = "_swift_getErrorValue";
const ASSERTION_FAILURE: &str =
    "_$ss17_assertionFailure__4file4line5flagss5NeverOs12StaticStringV_A2HSus6UInt32VtF";
/// `_fatalErrorMessage(_:_:file:line:flags:)`, which takes the same arguments.
const FATAL_ERROR_MESSAGE: &str =
    "_$ss18_fatalErrorMessage__4file4line5flagss5NeverOs12StaticStringV_A2HSus6UInt32VtF";
const BRIDGE_ANY_OBJECT_TO_ANY: &str = "_$ss018_bridgeAnyObjectToB0yypyXlSgF";
const FORCE_BRIDGE_FROM_OBJC: &str = "_$ss26_forceBridgeFromObjectiveCyxyXl_xmtlF";
const BRIDGE_ANYTHING_TO_OBJC: &str = "_$ss27_bridgeAnythingToObjectiveCyyXlxlF";
const OPTIONAL_ACCESSOR: &str = "_$sSqMa";
const WILL_THROW: &str = "_swift_willThrow";
const UNEXPECTED_ERROR: &str = "_swift_unexpectedError";
const NEVER_METADATA: &str = "_$ss5NeverON";
const NEVER_ERROR_TABLE: &str = "_$ss5NeverOs5ErrorsWP";
const NEVER_ERROR_CONFORMANCE: &str = "_$ss5NeverOs5ErrorsMc";
const NEVER_WITNESS: &str = "__ycode_swift_never_witness";

// Functions owned by other groups or the simulator, called through stubs.
const SWIFT_RETAIN: &str = "_swift_retain";
const SWIFT_RELEASE: &str = "_swift_release";
const UNKNOWN_RETAIN: &str = "_swift_unknownObjectRetain";
const UNKNOWN_RELEASE: &str = "_swift_unknownObjectRelease";
const ARRAY_ACCESSOR: &str = "_$sSaMa";
const RANGE_ACCESSOR: &str = "_$sSnMa";
const STRING_FROM_NSSTRING: &str =
    "_$sSS10FoundationE36_unconditionallyBridgeFromObjectiveCySSSo8NSStringCSgFZ";
const INT_FROM_NSNUMBER: &str =
    "_$sSi10FoundationE36_unconditionallyBridgeFromObjectiveCySiSo8NSNumberCSgFZ";
const ARRAY_FROM_NSARRAY: &str =
    "_$sSa10FoundationE36_unconditionallyBridgeFromObjectiveCySayxGSo7NSArrayCSgFZ";
const STRING_TO_NSSTRING: &str = "_$sSS10FoundationE19_bridgeToObjectiveCSo8NSStringCyF";
const INT_TO_NSNUMBER: &str = "_$sSi10FoundationE19_bridgeToObjectiveCSo8NSNumberCyF";
const ARRAY_TO_NSARRAY: &str = "_$sSa10FoundationE19_bridgeToObjectiveCSo7NSArrayCyF";
const BOOL_TO_NSNUMBER: &str = "_$sSb10FoundationE19_bridgeToObjectiveCSo8NSNumberCyF";
const DOUBLE_TO_NSNUMBER: &str = "_$sSd10FoundationE19_bridgeToObjectiveCSo8NSNumberCyF";
/// `Foundation.Data` bridges to `NSData`, as Security framework values do.
const DATA_METADATA: &str = "_$s10Foundation4DataVN";
const DATA_TO_NSDATA: &str = "_$s10Foundation4DataV19_bridgeToObjectiveCSo6NSDataCyF";
const DATA_FROM_NSDATA: &str =
    "_$s10Foundation4DataV36_unconditionallyBridgeFromObjectiveCyACSo6NSDataCSgFZ";
const DICTIONARY_ACCESSOR: &str = "_$sSDMa";
const SET_ACCESSOR: &str = "_$sShMa";
const DICTIONARY_FROM_NSDICTIONARY: &str =
    "_$sSD10FoundationE36_unconditionallyBridgeFromObjectiveCySDyxq_GSo12NSDictionaryCSgFZ";
/// Builds an NSDictionary from bridged keys and values: x0 keys, x1 values, x2 count.
pub const MAKE_NSDICTIONARY: &str = "$ycode_foundation_make_nsdictionary";

// Value witnesses of the existential and Optional metadata this group creates.
const ANY_WITNESSES: [&str; 8] = [
    "__ycode_swift_any_initializeBufferWithCopyOfBuffer",
    "__ycode_swift_any_destroy",
    "__ycode_swift_any_initializeWithCopy",
    "__ycode_swift_any_assignWithCopy",
    "__ycode_swift_any_initializeWithTake",
    "__ycode_swift_any_assignWithTake",
    "__ycode_swift_any_getEnumTagSinglePayload",
    "__ycode_swift_any_storeEnumTagSinglePayload",
];
const OBJECT_WITNESSES: [&str; 8] = [
    "__ycode_swift_object_initializeBufferWithCopyOfBuffer",
    "__ycode_swift_object_destroy",
    "__ycode_swift_object_initializeWithCopy",
    "__ycode_swift_object_assignWithCopy",
    "__ycode_swift_object_initializeWithTake",
    "__ycode_swift_object_assignWithTake",
    "__ycode_swift_object_getEnumTagSinglePayload",
    "__ycode_swift_object_storeEnumTagSinglePayload",
];
const TUPLE_WITNESSES: [&str; 8] = [
    "__ycode_swift_tuple_initializeBufferWithCopyOfBuffer",
    "__ycode_swift_tuple_destroy",
    "__ycode_swift_tuple_initializeWithCopy",
    "__ycode_swift_tuple_assignWithCopy",
    "__ycode_swift_tuple_initializeWithTake",
    "__ycode_swift_tuple_assignWithTake",
    "__ycode_swift_tuple_getEnumTagSinglePayload",
    "__ycode_swift_tuple_storeEnumTagSinglePayload",
];
const OPTIONAL_WITNESSES: [&str; 11] = [
    "__ycode_swift_optional_initializeBufferWithCopyOfBuffer",
    "__ycode_swift_optional_destroy",
    "__ycode_swift_optional_initializeWithCopy",
    "__ycode_swift_optional_assignWithCopy",
    "__ycode_swift_optional_initializeWithTake",
    "__ycode_swift_optional_assignWithTake",
    "__ycode_swift_optional_getEnumTagSinglePayload",
    "__ycode_swift_optional_storeEnumTagSinglePayload",
    "__ycode_swift_optional_getEnumTag",
    "__ycode_swift_optional_destructiveProjectEnumData",
    "__ycode_swift_optional_destructiveInjectEnumTag",
];

#[derive(Default)]
pub struct State {
    /// Objective-C class → its `ObjCClassWrapper` metadata. Shared with the
    /// simulator's `swift_getObjCClassMetadata` family.
    pub objc_wrappers: BTreeMap<u64, u64>,
    /// Mangled name address → resolved metadata, for lookups without generic arguments.
    types: BTreeMap<u64, u64>,
    /// Payload metadata → `Optional<Payload>` metadata.
    optionals: BTreeMap<u64, u64>,
    /// (element metadata, labels) → tuple metadata.
    tuples: BTreeMap<(Vec<u64>, Option<Vec<u8>>), u64>,
    /// Qualified name → canonical foreign type metadata.
    foreign_types: BTreeMap<String, u64>,
    /// Heap metadata of the dictionary storage the host allocates.
    dictionary_storage: u64,
    /// Array metadata produced by `_$sSaMa` for mangled names → element metadata.
    arrays: BTreeMap<u64, u64>,
    /// (conformance descriptor, type) → instantiated witness table.
    witness_tables: BTreeMap<(u64, u64), u64>,
    seqs: BTreeMap<u64, Seq>,
    type_jobs: BTreeMap<u64, TypeJob>,
    next_job: u64,
    stubs: BTreeMap<&'static str, u64>,
    /// Standard library metadata installed by other groups, refreshed per call.
    standard: BTreeMap<&'static str, u64>,
    any: u64,
    any_object: u64,
    object_vwt: u64,
    /// The `Error` protocol descriptor.
    error_protocol: u64,
    /// Objective-C protocol name → the `protocol_t` the host made for it.
    objc_protocols: BTreeMap<Vec<u8>, u64>,
    /// (protocols, superclass, class bound) → existential metadata.
    existentials: BTreeMap<(Vec<u64>, u64, bool), u64>,
    /// Witness table count → value witnesses of a class existential that holds them.
    class_existential_vwts: BTreeMap<usize, u64>,
    optional_descriptor: u64,
    result_descriptor: u64,
    /// (Success, Failure) → `Result` metadata.
    results: BTreeMap<(u64, u64), u64>,
    /// Witness table count → value witnesses of an opaque existential that holds them.
    opaque_existential_vwts: BTreeMap<usize, u64>,
    /// Conformance and protocol records of the loaded images, read on first use.
    records: Option<conformances::Records>,
    /// (type, protocol) → the conformance a lookup found.
    conformances: BTreeMap<(u64, u64), Option<conformances::Conformance>>,
    /// Isa of [`SWIFT_ERROR_HEADER`]-style boxes created for Swift errors.
    pub swift_error_class: u64,
    /// The standard library's conformance descriptors, searched after the images'.
    standard_conformances: Vec<u64>,
    /// Standard library protocols by name, for mangled names such as `s5Error_p`.
    swift_protocols: BTreeMap<&'static [u8], u64>,
    hashable_protocol: u64,
    /// `AnyHashable` metadata.
    any_hashable: u64,
}

impl State {
    /// Lets the parser name a stub another group reserved, such as a
    /// standard generic type's metadata accessor.
    pub(super) fn register_stub(&mut self, name: &'static str, address: u64) {
        self.stubs.insert(name, address);
    }

    fn stub(&self, name: &str) -> Result<u64, String> {
        self.stubs
            .get(name)
            .copied()
            .ok_or_else(|| format!("Swift casts did not reserve a stub for {name}."))
    }

    fn job_id(&mut self) -> u64 {
        self.next_job += 1;
        self.next_job
    }

    /// Returns the `ObjCClassWrapper` metadata for a plain Objective-C class, creating it
    /// once. Its value witnesses are those of an unknown-object reference.
    pub fn objc_wrapper(&mut self, host: &mut dyn SwiftHost, class: u64) -> Result<u64, String> {
        if let Some(&wrapper) = self.objc_wrappers.get(&class) {
            return Ok(wrapper);
        }
        let record = host.alloc(24)?;
        host.write_u64(record, self.object_vwt)?;
        host.write_u64(record + 8, KIND_OBJC_WRAPPER)?;
        host.write_u64(record + 16, class)?;
        self.objc_wrappers.insert(class, record + 8);
        Ok(record + 8)
    }

    /// A `ProtocolDescriptorRef` for the Objective-C protocol `name`: a `protocol_t`
    /// (isa, then the name) with the low bit set. Casts compare protocols by name,
    /// so the host makes one per name instead of finding the image's own.
    fn objc_protocol(&mut self, host: &mut dyn SwiftHost, name: &[u8]) -> Result<u64, String> {
        if let Some(&protocol) = self.objc_protocols.get(name) {
            return Ok(protocol);
        }
        let record = host.alloc(16 + name.len() + 1)?;
        host.write_u64(record + 8, record + 16)?;
        host.write(record + 16, name)?;
        self.objc_protocols.insert(name.to_vec(), record | 1);
        Ok(record | 1)
    }

    /// Objective-C class for a class metadata record, unwrapping `ObjCClassWrapper`s.
    pub fn objc_class_for_metadata(&self, metadata: u64) -> Option<u64> {
        self.objc_wrappers
            .iter()
            .find_map(|(&class, &wrapper)| (wrapper == metadata).then_some(class))
    }
}

pub fn install(state: &mut SwiftState, data: &mut SwiftData) {
    let casts = &mut state.casts;
    for name in [
        GET_TYPE,
        GET_TYPE_IN_STATE,
        GET_FOREIGN_TYPE,
        GET_WITNESS_TABLE,
        DYNAMIC_CAST,
        GET_DYNAMIC_TYPE,
        GET_ERROR_VALUE,
        ASSERTION_FAILURE,
        FATAL_ERROR_MESSAGE,
        BRIDGE_ANY_OBJECT_TO_ANY,
        FORCE_BRIDGE_FROM_OBJC,
        BRIDGE_ANYTHING_TO_OBJC,
        OPTIONAL_ACCESSOR,
        ERROR_DOMAIN,
        ERROR_CODE,
        ERROR_USER_INFO,
        ERROR_EMBEDDED,
        SWIFT_RETAIN,
        SWIFT_RELEASE,
        UNKNOWN_RETAIN,
        UNKNOWN_RELEASE,
        ARRAY_ACCESSOR,
        STRING_FROM_NSSTRING,
        INT_FROM_NSNUMBER,
        ARRAY_FROM_NSARRAY,
        STRING_TO_NSSTRING,
        INT_TO_NSNUMBER,
        ARRAY_TO_NSARRAY,
        DICTIONARY_LITERAL,
        DICTIONARY_UP_CAST,
        DICTIONARY_TO_NSDICTIONARY,
        DICTIONARY_STORAGE_DESTROY,
        BOOL_TO_NSNUMBER,
        DOUBLE_TO_NSNUMBER,
        DATA_TO_NSDATA,
        DATA_FROM_NSDATA,
        DICTIONARY_ACCESSOR,
        SET_ACCESSOR,
        DICTIONARY_FROM_NSDICTIONARY,
        MAKE_NSDICTIONARY,
        WILL_THROW,
        UNEXPECTED_ERROR,
        NEVER_WITNESS,
        conformances::ALLOC_BOX,
        RANGE_ACCESSOR,
        conformances::CONFORMS_TO_PROTOCOL[0],
    ]
    .into_iter()
    .chain(stdlib::stubs())
    .chain(result::stubs())
    .chain(ANY_WITNESSES)
    .chain(OBJECT_WITNESSES)
    .chain(OPTIONAL_WITNESSES)
    .chain(TUPLE_WITNESSES)
    {
        casts.stubs.insert(name, data.stub(name));
    }

    dictionaries::install(casts, data);

    // The Swift module context, parent of the descriptors below.
    let module = data.anonymous(12);
    data.set_u32(module, CONTEXT_MODULE | CONTEXT_UNIQUE);
    let module_name = data.c_string(b"Swift");
    data.set_relative(module + 8, module_name);

    // Any and AnyObject are full metadata symbols: the value witness table pointer
    // precedes the address point (guest code adds 8).
    let any_vwt = witness_table(
        data,
        casts,
        &ANY_WITNESSES,
        32,
        7 | VW_NON_POD | VW_NON_INLINE,
    );
    let any = data.symbol(ANY_SYMBOL, 24);
    data.set_u64(any, any_vwt);
    data.set_u64(any + 8, KIND_EXISTENTIAL);
    data.set_u32(any + 16, EXISTENTIAL_CLASS_CONSTRAINT_ANY);
    casts.any = any + 8;

    let object_vwt = witness_table(data, casts, &OBJECT_WITNESSES, 8, 7 | VW_NON_POD);
    let any_object = data.symbol(ANY_OBJECT_SYMBOL, 24);
    data.set_u64(any_object, object_vwt);
    data.set_u64(any_object + 8, KIND_EXISTENTIAL);
    casts.any_object = any_object + 8;
    casts.object_vwt = object_vwt;

    // Optional's nominal type descriptor: a generic enum with one payload case.
    let optional = data.symbol("_$sSqMn", 48);
    data.set_u32(optional, CONTEXT_ENUM | CONTEXT_UNIQUE | CONTEXT_GENERIC);
    data.set_relative(optional + 4, module);
    let optional_name = data.c_string(b"Optional");
    data.set_relative(optional + 8, optional_name);
    data.set_relative(optional + 12, casts.stubs[OPTIONAL_ACCESSOR]);
    data.set_u32(optional + 20, 1);
    data.set_u32(optional + 24, 1);
    let header = optional + VALUE_GENERIC_HEADER + 8;
    // One key generic parameter and no requirements.
    data.set_bytes(header, &[1, 0, 0, 0, 1, 0, 0, 0, 0x80]);
    casts.optional_descriptor = optional;

    // protocol Error: _domain, _code, _userInfo getters and _getEmbeddedNSError().
    let error = data.symbol(
        ERROR_PROTOCOL,
        PROTOCOL_HEADER as usize + 8 * ERROR_REQUIREMENTS.len(),
    );
    // Kind, uniqueness, then kind-specific bits: not class-bound, resilient, and the
    // Error special protocol.
    data.set_u32(
        error,
        CONTEXT_PROTOCOL | CONTEXT_UNIQUE | (1 << 16) | (1 << 17) | (1 << 18),
    );
    data.set_relative(error + 4, module);
    let error_name = data.c_string(b"Error");
    data.set_relative(error + 8, error_name);
    data.set_u32(error + 16, ERROR_REQUIREMENTS.len() as u32);
    for (index, (symbol, kind, default)) in ERROR_REQUIREMENTS.into_iter().enumerate() {
        let requirement = error + PROTOCOL_HEADER + 8 * index as u64;
        data.set_u32(requirement, kind | REQUIREMENT_INSTANCE);
        data.set_relative(requirement + 4, casts.stubs[default]);
        alias(data, symbol, requirement);
    }
    alias(data, "_$ss5ErrorTL", error + PROTOCOL_HEADER - 8);

    // The error box "class": heap metadata with the box's destroyer and value
    // witnesses before the address point. Its heap-object kind gives the boxes
    // native Swift reference counting.
    let error_class = data.anonymous(16 + 64);
    data.set_u64(error_class, casts.stubs[stdlib::ERROR_BOX_DESTROY]);
    data.set_u64(error_class + 8, object_vwt);
    data.set_u64(error_class + 16, KIND_HEAP_LOCAL_VARIABLE);
    casts.swift_error_class = error_class + 16;
    casts.error_protocol = error;

    // `()`, the empty tuple, which code names as `$sytN`: no elements, size 0,
    // stride 1. Runtime lookups of the empty tuple get the same metadata.
    let void_vwt = data.anonymous(VWT_BYTES);
    for (index, name) in TUPLE_WITNESSES.iter().enumerate() {
        data.set_u64(void_vwt + 8 * index as u64, casts.stubs[name]);
    }
    data.set_u64(void_vwt + VWT_STRIDE, 1);
    // The witness table pointer sits just before the metadata.
    let prefix = data.anonymous(16);
    let void = data.symbol("_$sytN", 24);
    assert_eq!(void, prefix + 16, "Swift metadata prefix is not adjacent.");
    data.set_u64(void - 8, void_vwt);
    data.set_u64(void, KIND_TUPLE);
    casts.tuples.insert((Vec::new(), None), void);

    install_never(casts, data, module, error);
    let swift = data.existing("_$ssMXM").unwrap_or(module);
    stdlib::install(casts, data, swift);
    result::install(casts, data, swift);
}

/// Records the standard library's conformance descriptors once every group has
/// installed its own: the `…Mc` symbols.
pub fn finish_install(state: &mut SwiftState, data: &SwiftData) {
    state.casts.standard_conformances = data
        .symbols
        .iter()
        .filter(|(name, _)| name.ends_with("Mc"))
        .map(|(_, &address)| address)
        .collect();
}

/// Names a data symbol inside another symbol, such as a protocol requirement.
fn alias(data: &mut SwiftData, name: &'static str, address: u64) {
    data.symbols.insert(name, address);
    data.sizes.insert(name, 8);
}

fn witness_table(
    data: &mut SwiftData,
    casts: &State,
    functions: &[&'static str; 8],
    size: u64,
    flags: u32,
) -> u64 {
    let table = data.anonymous(VWT_BYTES);
    for (index, name) in functions.iter().enumerate() {
        data.set_u64(table + 8 * index as u64, casts.stubs[name]);
    }
    data.set_u64(table + VWT_SIZE, size);
    data.set_u64(table + VWT_STRIDE, size);
    data.set_u32(table + VWT_FLAGS, flags);
    data.set_u32(table + VWT_EXTRA_INHABITANTS, POINTER_EXTRA_INHABITANTS);
    table
}

const STANDARD_TYPES: [&str; 9] = [
    "_$ss4Int8VN",
    "_$ss5Int64VN",
    "_$sSSN",
    "_$sSiN",
    "_$sSuN",
    "_$sSbN",
    "_$sSdN",
    "_$sSfN",
    DATA_METADATA,
];

pub fn call(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Option<Result<Outcome, String>> {
    if matches!(
        call.name,
        GET_TYPE
            | GET_TYPE_IN_STATE
            | DYNAMIC_CAST
            | BRIDGE_ANYTHING_TO_OBJC
            | ARRAY_TO_NSARRAY
            | DICTIONARY_UP_CAST
            | DICTIONARY_TO_NSDICTIONARY
    ) {
        for symbol in STANDARD_TYPES {
            if let Some(address) = state.data_symbol(symbol) {
                state.casts.standard.insert(symbol, address);
            }
        }
    }
    if let Some(result) = stdlib::call(state, call) {
        return Some(result);
    }
    let casts = &mut state.casts;
    if let Some(result) = result::call(casts, call) {
        return Some(result);
    }
    Some(match call.name {
        GET_TYPE => {
            let [name, length, _context, arguments] = [call.x[0], call.x[1], call.x[2], call.x[3]];
            get_type(casts, call, 0, name, length, arguments)
        }
        GET_TYPE_IN_STATE => {
            let [request, name, length] = [call.x[0], call.x[1], call.x[2]];
            let arguments = call.x[4];
            get_type(casts, call, request, name, length, arguments)
        }
        GET_WITNESS_TABLE => get_witness_table(casts, call),
        name if conformances::CONFORMS_TO_PROTOCOL.contains(&name) => {
            conformances::conforms_to_protocol(casts, call)
        }
        conformances::GET_EXISTENTIAL_METADATA => conformances::get_existential_metadata(casts, call),
        GET_FOREIGN_TYPE => get_foreign_type(casts, call),
        DYNAMIC_CAST => dynamic_cast(casts, call),
        // (object, count, protocols): the object when its class adopts every
        // protocol, which match by name; every object is an NSObject.
        "_swift_dynamicCastObjCProtocolConditional" | "_swift_dynamicCastObjCProtocolUnconditional" => (|| {
            let [object, count, protocols] = [call.x[0], call.x[1], call.x[2]];
            if object == 0 {
                return Ok(Outcome::Return);
            }
            let class = call.host.object_class(object)?;
            for index in 0..count.min(64) {
                let protocol = call.host.read_u64(protocols + 8 * index)?;
                let name = call.host.read_c_string(call.host.read_u64(protocol + 8)?)?;
                if name != b"NSObject" && !class_conforms_to_objc_protocol(&*call.host, class, &name)? {
                    if call.name.ends_with("Unconditional") {
                        return Err(format!(
                            "Could not cast object {object:#x} to protocol {}.",
                            String::from_utf8_lossy(&name)
                        ));
                    }
                    call.x[0] = 0;
                    break;
                }
            }
            Ok(Outcome::Return)
        })(),
        // A Swift class's metadata is its Objective-C class object.
        "_swift_dynamicCastObjCClass"
        | "_swift_dynamicCastObjCClassUnconditional"
        | "_swift_dynamicCastClass"
        | "_swift_dynamicCastClassUnconditional" => cast_objc_class(call),
        GET_DYNAMIC_TYPE => get_dynamic_type(casts, call),
        // (request, elements..., labels, proposed witnesses) for two and three
        // elements; the general form takes (request, flags with the count in the
        // low 16 bits, element array, labels, proposed witnesses).
        "_swift_getTupleTypeMetadata2"
        | "_swift_getTupleTypeMetadata3"
        | "_swift_getTupleTypeMetadata" => (|| {
            let (elements, labels) = match call.name {
                "_swift_getTupleTypeMetadata2" => (vec![call.x[1], call.x[2]], call.x[3]),
                "_swift_getTupleTypeMetadata3" => {
                    (vec![call.x[1], call.x[2], call.x[3]], call.x[4])
                }
                _ => {
                    let count = call.x[1] & 0xffff;
                    let elements = (0..count)
                        .map(|index| call.host.read_u64(call.x[2] + 8 * index))
                        .collect::<Result<Vec<_>, _>>()?;
                    (elements, call.x[3])
                }
            };
            let labels = if labels == 0 {
                None
            } else {
                Some(call.host.read_c_string(labels)?)
            };
            call.x[0] = tuple_metadata(casts, call.host, &elements, labels.as_deref())?;
            call.x[1] = 0;
            Ok(Outcome::Return)
        })(),
        GET_ERROR_VALUE => get_error_value(casts, call),
        ASSERTION_FAILURE | FATAL_ERROR_MESSAGE => Err(assertion_failure(call)),
        BRIDGE_ANY_OBJECT_TO_ANY => bridge_any_object_to_any(casts, call),
        FORCE_BRIDGE_FROM_OBJC => force_bridge_from_objc(casts, call),
        BRIDGE_ANYTHING_TO_OBJC => bridge_anything(casts, call),
        ARRAY_TO_NSARRAY => bridge_array(casts, call),
        DICTIONARY_LITERAL => dictionaries::literal(casts, call),
        DICTIONARY_UP_CAST => dictionaries::up_cast(casts, call),
        DICTIONARY_TO_NSDICTIONARY => dictionaries::to_nsdictionary(casts, call),
        DICTIONARY_STORAGE_DESTROY => call.host.free(call.x[0]).map(|()| Outcome::Return),
        OPTIONAL_ACCESSOR => optional_metadata(casts, call.host, call.x[1]).map(|metadata| {
            call.x[0] = metadata;
            call.x[1] = 0;
            Outcome::Return
        }),
        ERROR_DOMAIN => type_name(casts, &*call.host, call.x[0], true).and_then(|name| {
            [call.x[0], call.x[1]] = abi::make_string(call.host, name.as_bytes())?;
            Ok(Outcome::Return)
        }),
        ERROR_CODE => error_code(casts, call),
        ERROR_USER_INFO | ERROR_EMBEDDED => {
            call.x[0] = 0;
            Ok(Outcome::Return)
        }
        WILL_THROW | NEVER_WITNESS => Ok(Outcome::Return),
        UNEXPECTED_ERROR => Err(unexpected_error(casts, call)),
        name if TUPLE_WITNESSES.contains(&name) => tuple_witness(casts, call),
        name if ANY_WITNESSES.contains(&name) => any_witness(casts, call),
        name if OBJECT_WITNESSES.contains(&name) => object_witness(casts, call),
        name if OPTIONAL_WITNESSES.contains(&name) => optional_witness(casts, call),
        _ => return None,
    })
}

// Guest memory helpers.

fn read_u32(host: &dyn SwiftHost, address: u64) -> Result<u32, String> {
    host.read(address, 4)
        .and_then(|bytes| bytes.first_chunk::<4>().copied())
        .map(u32::from_le_bytes)
        .ok_or_else(|| format!("Swift read outside mapped memory at {address:#x}."))
}

fn read_u16(host: &dyn SwiftHost, address: u64) -> Result<u16, String> {
    host.read(address, 2)
        .and_then(|bytes| bytes.first_chunk::<2>().copied())
        .map(u16::from_le_bytes)
        .ok_or_else(|| format!("Swift read outside mapped memory at {address:#x}."))
}

fn read_u8(host: &dyn SwiftHost, address: u64) -> Result<u8, String> {
    host.read(address, 1)
        .map(|bytes| bytes[0])
        .ok_or_else(|| format!("Swift read outside mapped memory at {address:#x}."))
}

/// Target of a 32-bit relative pointer, or 0 when the offset is 0 (null).
fn relative(host: &dyn SwiftHost, address: u64) -> Result<u64, String> {
    let offset = read_u32(host, address)? as i32;
    Ok(if offset == 0 {
        0
    } else {
        address.wrapping_add_signed(offset.into())
    })
}

/// A relative indirectable pointer: with the low bit set it addresses a pointer slot.
fn indirectable(host: &dyn SwiftHost, address: u64) -> Result<u64, String> {
    let target = relative(host, address)?;
    if target & 1 == 0 {
        return Ok(target);
    }
    host.read_u64(target & !1)
}

fn copy(host: &mut dyn SwiftHost, dest: u64, src: u64, len: u64) -> Result<(), String> {
    if dest == src || len == 0 {
        return Ok(());
    }
    let bytes = host
        .read(src, len as usize)
        .ok_or_else(|| format!("Swift value outside mapped memory at {src:#x}."))?;
    host.write(dest, &bytes)
}

// Metadata inspection.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Class,
    Struct,
    Enum,
    Optional,
    ForeignClass,
    Existential,
    Metatype,
    ObjcWrapper,
    ExistentialMetatype,
    Other(u64),
}

impl Kind {
    fn is_class(self) -> bool {
        matches!(self, Kind::Class | Kind::ObjcWrapper | Kind::ForeignClass)
    }
}

fn kind(host: &dyn SwiftHost, metadata: u64) -> Result<Kind, String> {
    if metadata == 0 {
        return Err("Swift runtime received null type metadata.".into());
    }
    Ok(match host.read_u64(metadata)? {
        KIND_STRUCT => Kind::Struct,
        KIND_ENUM => Kind::Enum,
        KIND_OPTIONAL => Kind::Optional,
        KIND_FOREIGN_CLASS => Kind::ForeignClass,
        KIND_EXISTENTIAL => Kind::Existential,
        KIND_METATYPE => Kind::Metatype,
        KIND_OBJC_WRAPPER => Kind::ObjcWrapper,
        KIND_EXISTENTIAL_METATYPE => Kind::ExistentialMetatype,
        0 => Kind::Class,
        kind if kind > LAST_ENUMERATED_KIND => Kind::Class,
        kind => Kind::Other(kind),
    })
}

#[derive(Clone, Copy)]
struct Witnesses {
    table: u64,
    size: u64,
    flags: u32,
    extra_inhabitants: u32,
}

impl Witnesses {
    fn of(host: &dyn SwiftHost, metadata: u64) -> Result<Self, String> {
        let table = host.read_u64(metadata.wrapping_sub(8))?;
        if table == 0 {
            return Err(format!(
                "Swift metadata at {metadata:#x} has no value witness table."
            ));
        }
        Ok(Self {
            table,
            size: host.read_u64(table + VWT_SIZE)?,
            flags: read_u32(host, table + VWT_FLAGS)?,
            extra_inhabitants: read_u32(host, table + VWT_EXTRA_INHABITANTS)?,
        })
    }

    fn function(&self, host: &dyn SwiftHost, offset: u64) -> Result<u64, String> {
        host.read_u64(self.table + offset)
    }

    fn align_mask(&self) -> u64 {
        u64::from(self.flags & VW_ALIGN_MASK)
    }

    fn inline(&self) -> bool {
        self.flags & VW_NON_INLINE == 0
    }

    fn bitwise_takable(&self) -> bool {
        self.flags & VW_NON_BITWISE_TAKABLE == 0
    }

    /// Offset of a value inside its existential heap box.
    fn box_offset(&self) -> u64 {
        (BOX_HEADER + self.align_mask()) & !self.align_mask()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Existential {
    /// Inline buffer, metadata, then witness tables.
    Opaque { witness_tables: u32 },
    /// One object reference followed by witness tables.
    Class,
    /// One reference to an error box or NSError.
    Error,
}

struct ExistentialInfo {
    representation: Existential,
    protocols: u32,
    superclass: bool,
}

fn existential(host: &dyn SwiftHost, metadata: u64) -> Result<ExistentialInfo, String> {
    let flags = read_u32(host, metadata + 8)?;
    let protocols = read_u32(host, metadata + 12)?;
    let representation = if (flags >> 24) & 0x3f == SPECIAL_PROTOCOL_ERROR {
        Existential::Error
    } else if flags & EXISTENTIAL_CLASS_CONSTRAINT_ANY != 0 {
        Existential::Opaque {
            witness_tables: flags & EXISTENTIAL_WITNESS_TABLES,
        }
    } else {
        Existential::Class
    };
    Ok(ExistentialInfo {
        representation,
        protocols,
        superclass: flags & EXISTENTIAL_HAS_SUPERCLASS != 0,
    })
}

/// The value inside an existential container and its dynamic type. `boxed` values live
/// in a shared heap box and cannot be taken.
struct Opened {
    value: u64,
    metadata: u64,
    boxed: bool,
}

fn open_existential(
    casts: &mut State,
    host: &mut dyn SwiftHost,
    container: u64,
    metadata: u64,
) -> Result<Opened, String> {
    match existential(host, metadata)?.representation {
        Existential::Opaque { .. } => {
            let inner = host.read_u64(container + BUFFER_BYTES)?;
            if inner == 0 {
                return Err(format!(
                    "Swift existential at {container:#x} holds no value."
                ));
            }
            let witnesses = Witnesses::of(host, inner)?;
            if witnesses.inline() {
                Ok(Opened {
                    value: container,
                    metadata: inner,
                    boxed: false,
                })
            } else {
                let boxed = host.read_u64(container)?;
                Ok(Opened {
                    value: boxed + witnesses.box_offset(),
                    metadata: inner,
                    boxed: true,
                })
            }
        }
        Existential::Class => {
            let object = host.read_u64(container)?;
            Ok(Opened {
                value: container,
                metadata: object_type(casts, host, object)?,
                boxed: false,
            })
        }
        Existential::Error => {
            let object = host.read_u64(container)?;
            if object != 0 && host.object_class(object)? == casts.swift_error_class {
                let inner = host.read_u64(object + SWIFT_ERROR_TYPE)?;
                let witnesses = Witnesses::of(host, inner)?;
                let offset =
                    (SWIFT_ERROR_HEADER + witnesses.align_mask()) & !witnesses.align_mask();
                Ok(Opened {
                    value: object + offset,
                    metadata: inner,
                    boxed: true,
                })
            } else {
                Ok(Opened {
                    value: container,
                    metadata: object_type(casts, host, object)?,
                    boxed: false,
                })
            }
        }
    }
}

/// Whether an object matches a class-bound composition: it is an instance of the
/// superclass, if any, and conforms to each protocol. Returns the conformances to
/// the composition's Swift protocols, whose witness tables follow the reference.
fn conforms_to_composition(
    casts: &mut State,
    host: &mut dyn SwiftHost,
    object: u64,
    target: u64,
    info: &ExistentialInfo,
) -> Result<Option<Vec<conformances::Conformance>>, String> {
    let class = host.object_class(object)?;
    if info.superclass {
        let superclass = host.read_u64(target + 16)?;
        if !is_subclass(host, class, metadata_class(host, superclass)?)? {
            return Ok(None);
        }
    }
    let protocols = conformances::existential_protocols(host, target, info)?;
    for &protocol in &protocols {
        if protocol & 1 == 0 {
            continue;
        }
        let name = host.read_c_string(host.read_u64((protocol & !1) + 8)?)?;
        if !class_conforms_to_objc_protocol(host, class, &name)? {
            return Ok(None);
        }
    }
    let metadata = object_type(casts, host, object)?;
    conformances::swift_conformances(casts, host, metadata, &protocols)
}

/// Whether a class-bound composition names a protocol that no Foundation class
/// adopts, so no bridged value can match it.
fn composition_has_app_protocol(
    host: &dyn SwiftHost,
    target: u64,
    info: &ExistentialInfo,
) -> Result<bool, String> {
    const FOUNDATION: [&[u8]; 5] = [
        b"NSObject",
        b"NSCopying",
        b"NSMutableCopying",
        b"NSCoding",
        b"NSSecureCoding",
    ];
    let protocols = target + 16 + 8 * u64::from(info.superclass);
    for index in 0..u64::from(info.protocols) {
        let protocol = host.read_u64(protocols + 8 * index)?;
        if protocol & 1 == 0 {
            return Ok(true);
        }
        let name = host.read_c_string(host.read_u64((protocol & !1) + 8)?)?;
        if !FOUNDATION.contains(&name.as_slice()) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether `class` or a superclass adopts the Objective-C protocol `name`, directly
/// or through a protocol that inherits it. Protocols match by name.
fn class_conforms_to_objc_protocol(
    host: &dyn SwiftHost,
    mut class: u64,
    name: &[u8],
) -> Result<bool, String> {
    for _ in 0..1024 {
        if class == 0 {
            return Ok(false);
        }
        let mut pending = host.class_protocols(class)?;
        let mut seen = 0;
        while let Some(protocol) = pending.pop() {
            seen += 1;
            if seen > 4096 {
                return Err("Objective-C protocol inheritance does not end.".into());
            }
            if host.read_c_string(host.read_u64(protocol + 8)?)? == name {
                return Ok(true);
            }
            pending.extend(objc_protocol_list(host, host.read_u64(protocol + 16)?)?);
        }
        class = host.class_superclass(class)?;
    }
    Err(format!(
        "Objective-C superclass chain at {class:#x} does not end."
    ))
}

/// The `protocol_t` pointers of a `protocol_list_t` (a count, then the pointers).
fn objc_protocol_list(host: &dyn SwiftHost, list: u64) -> Result<Vec<u64>, String> {
    if list == 0 {
        return Ok(Vec::new());
    }
    let count = host.read_u64(list)?;
    if count > 1024 {
        return Err(format!(
            "Objective-C protocol list at {list:#x} is too long."
        ));
    }
    (0..count)
        .map(|index| host.read_u64(list + 8 + 8 * index))
        .collect()
}

/// Dynamic type metadata of a class instance: Swift classes are their own metadata,
/// Objective-C classes get a wrapper.
fn object_type(casts: &mut State, host: &mut dyn SwiftHost, object: u64) -> Result<u64, String> {
    if object == 0 {
        return Err("Swift runtime received a null object reference.".into());
    }
    let class = host.object_class(object)?;
    if host.class_is_swift(class)? {
        Ok(class)
    } else {
        casts.objc_wrapper(host, class)
    }
}

/// The class object a class-like metadata record describes.
fn metadata_class(host: &dyn SwiftHost, metadata: u64) -> Result<u64, String> {
    match kind(host, metadata)? {
        Kind::Class => Ok(metadata),
        Kind::ObjcWrapper => host.read_u64(metadata + 8),
        Kind::ForeignClass => Err(format!(
            "Swift foreign class metadata at {metadata:#x} is unsupported."
        )),
        other => Err(format!(
            "Swift metadata at {metadata:#x} of kind {other:?} is not a class."
        )),
    }
}

/// `swift_dynamicCastObjCClass(object, class)`: the object when it is an instance
/// of `class` or a subclass, otherwise nil. The unconditional form stops the app
/// instead of returning nil. A nil object casts to nil.
fn cast_objc_class(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [object, target] = [call.x[0], call.x[1]];
    if object != 0 && !is_subclass(&*call.host, call.host.object_class(object)?, target)? {
        if call.name.ends_with("Unconditional") {
            return Err(format!(
                "Could not cast object {object:#x} to Objective-C class {target:#x}."
            ));
        }
        call.x[0] = 0;
    }
    Ok(Outcome::Return)
}

fn is_subclass(host: &dyn SwiftHost, mut class: u64, target: u64) -> Result<bool, String> {
    for _ in 0..1024 {
        if class == 0 {
            return Ok(false);
        }
        if class == target {
            return Ok(true);
        }
        class = host.class_superclass(class)?;
    }
    Err(format!(
        "Objective-C superclass chain at {class:#x} does not end."
    ))
}

/// Whether `class` or a superclass has the Objective-C name `name`.
fn inherits_named(host: &dyn SwiftHost, mut class: u64, name: &[u8]) -> Result<bool, String> {
    for _ in 0..1024 {
        if class == 0 {
            return Ok(false);
        }
        if host.class_name(class)? == name {
            return Ok(true);
        }
        class = host.class_superclass(class)?;
    }
    Err(format!(
        "Objective-C superclass chain at {class:#x} does not end."
    ))
}

/// Nominal type descriptor of struct, enum, Optional, and Swift class metadata.
fn descriptor(host: &dyn SwiftHost, metadata: u64) -> Result<Option<u64>, String> {
    Ok(match kind(host, metadata)? {
        Kind::Struct | Kind::Enum | Kind::Optional => Some(host.read_u64(metadata + 8)?),
        Kind::Class if host.class_is_swift(metadata)? => {
            Some(host.read_u64(metadata + 64)?).filter(|descriptor| *descriptor != 0)
        }
        _ => None,
    })
}

fn context_name(host: &dyn SwiftHost, descriptor: u64) -> Result<String, String> {
    let name = relative(host, descriptor + 8)?;
    Ok(String::from_utf8_lossy(&host.read_c_string(name)?).into_owned())
}

/// Whether metadata is `Swift.<name>`, judged by its nominal type descriptor.
/// Whether `metadata` is the type `name` of module `module`.
fn is_module_type(host: &dyn SwiftHost, metadata: u64, module: &str, name: &str) -> Result<bool, String> {
    let Some(descriptor) = descriptor(host, metadata)? else {
        return Ok(false);
    };
    if context_name(host, descriptor)? != name {
        return Ok(false);
    }
    let parent = indirectable(host, descriptor + 4)?;
    Ok(parent != 0
        && read_u32(host, parent)? & 0x1f == CONTEXT_MODULE
        && context_name(host, parent)? == module)
}

fn is_swift_type(host: &dyn SwiftHost, metadata: u64, name: &str) -> Result<bool, String> {
    let Some(descriptor) = descriptor(host, metadata)? else {
        return Ok(false);
    };
    if context_name(host, descriptor)? != name {
        return Ok(false);
    }
    let parent = indirectable(host, descriptor + 4)?;
    Ok(parent != 0
        && read_u32(host, parent)? & 0x1f == CONTEXT_MODULE
        && context_name(host, parent)? == "Swift")
}

/// Offset of a type context descriptor's generic header.
fn generic_header(host: &dyn SwiftHost, descriptor: u64) -> Result<Option<u64>, String> {
    let flags = read_u32(host, descriptor)?;
    if flags & CONTEXT_GENERIC == 0 {
        return Ok(None);
    }
    let offset = match flags & 0x1f {
        CONTEXT_CLASS => CLASS_GENERIC_HEADER,
        CONTEXT_STRUCT | CONTEXT_ENUM => VALUE_GENERIC_HEADER,
        kind => {
            return Err(format!(
                "Swift context descriptor kind {kind} at {descriptor:#x} has no generic header."
            ));
        }
    };
    // Skip the instantiation cache and default pattern.
    Ok(Some(descriptor + offset + 8))
}

/// Qualified (`Module.Type`) or bare type name, as `_typeName` prints it.
pub fn type_name(
    casts: &State,
    host: &dyn SwiftHost,
    metadata: u64,
    qualified: bool,
) -> Result<String, String> {
    if metadata == casts.any {
        return Ok("Any".into());
    }
    if metadata == casts.any_object {
        return Ok(if qualified {
            "Swift.AnyObject".into()
        } else {
            "AnyObject".into()
        });
    }
    let kind = kind(host, metadata)?;
    match kind {
        Kind::ObjcWrapper => {
            let class = host.read_u64(metadata + 8)?;
            return Ok(String::from_utf8_lossy(&host.class_name(class)?).into_owned());
        }
        Kind::Class if descriptor(host, metadata)?.is_none() => {
            return Ok(String::from_utf8_lossy(&host.class_name(metadata)?).into_owned());
        }
        Kind::Metatype => {
            let instance = host.read_u64(metadata + 8)?;
            return Ok(format!(
                "{}.Type",
                type_name(casts, host, instance, qualified)?
            ));
        }
        Kind::Existential => {
            let info = existential(host, metadata)?;
            let mut names = Vec::new();
            let mut protocols = metadata + 16;
            if info.superclass {
                let superclass = host.read_u64(protocols)?;
                names.push(type_name(casts, host, superclass, qualified)?);
                protocols += 8;
            }
            for index in 0..u64::from(info.protocols) {
                let protocol = host.read_u64(protocols + 8 * index)?;
                names.push(if protocol & 1 != 0 {
                    // An Objective-C protocol_t: isa, then the name.
                    let name = host.read_c_string(host.read_u64((protocol & !1) + 8)?)?;
                    String::from_utf8_lossy(&name).into_owned()
                } else {
                    context_path(host, protocol, qualified)?
                });
            }
            if names.is_empty() {
                names.push(
                    if qualified {
                        "Swift.AnyObject"
                    } else {
                        "AnyObject"
                    }
                    .into(),
                );
            }
            return Ok(names.join(" & "));
        }
        _ => {}
    }
    let Some(descriptor) = descriptor(host, metadata)? else {
        return Err(format!(
            "Swift type names for metadata of kind {kind:?} at {metadata:#x} are unsupported."
        ));
    };
    let mut name = context_path(host, descriptor, qualified)?;
    if matches!(kind, Kind::Struct | Kind::Enum | Kind::Optional)
        && let Some(header) = generic_header(host, descriptor)?
    {
        let params = read_u16(host, header)?;
        let arguments = (0..u64::from(params))
            .map(|index| {
                let argument = host.read_u64(metadata + 16 + 8 * index)?;
                type_name(casts, host, argument, qualified)
            })
            .collect::<Result<Vec<_>, _>>()?;
        name = format!("{name}<{}>", arguments.join(", "));
    }
    Ok(name)
}

fn context_path(host: &dyn SwiftHost, descriptor: u64, qualified: bool) -> Result<String, String> {
    let mut parts = vec![context_name(host, descriptor)?];
    let mut context = indirectable(host, descriptor + 4)?;
    while qualified && context != 0 && parts.len() < 64 {
        match read_u32(host, context)? & 0x1f {
            CONTEXT_ANONYMOUS => parts.push(format!("(unknown context at ${context:x})")),
            CONTEXT_EXTENSION => {
                return Err("Swift type names inside extensions are unsupported.".into());
            }
            _ => parts.push(context_name(host, context)?),
        }
        context = indirectable(host, context + 4)?;
    }
    parts.reverse();
    Ok(parts.join("."))
}

fn describe(casts: &State, host: &dyn SwiftHost, metadata: u64) -> String {
    type_name(casts, host, metadata, true).unwrap_or_else(|_| format!("<metadata {metadata:#x}>"))
}

// Sequences of guest calls.

pub(super) enum Step {
    /// Calls a guest function, then stores `store` result registers at `into`.
    Call {
        target: u64,
        args: Vec<u64>,
        into: u64,
        store: usize,
    },
    Copy {
        dest: u64,
        src: u64,
        len: u64,
    },
    Write {
        address: u64,
        byte: u8,
    },
    /// Moves or copies a value into the box whose address a previous call stored at
    /// `slot`, at `offset` in the box.
    IntoBox {
        slot: u64,
        offset: u64,
        src: u64,
        metadata: u64,
        take: bool,
    },
}

impl Step {
    pub(super) fn call(target: u64, args: Vec<u64>) -> Self {
        Step::Call {
            target,
            args,
            into: 0,
            store: 0,
        }
    }
}

pub(super) enum Finish {
    /// Returns `x0 = value`.
    Value(u64),
    /// Leaves the last call's result registers in place.
    Result,
    /// Returns the last call's 32-bit result zero-extended.
    U32Result,
    /// Caches and returns an instantiated witness table.
    WitnessTable { key: (u64, u64), table: u64 },
    /// Returns `x0` = the word at `slot`, then frees the slot.
    Load(u64),
    /// Returns `x0` and `x1`.
    Pair(u64, u64),
    /// Returns a new NSArray of the `count` objects stored at `slots`.
    NsArray { slots: u64, count: u64 },
    /// Returns a new NSDictionary of `count` keys stored at `slots`, followed by
    /// their values.
    NsDictionary { slots: u64, count: u64 },
}

pub struct Seq {
    steps: VecDeque<Step>,
    finish: Finish,
    pending: (u64, usize),
}

pub(super) fn run(
    casts: &mut State,
    call: &mut SwiftCall<'_>,
    steps: Vec<Step>,
    finish: Finish,
) -> Result<Outcome, String> {
    continue_seq(
        casts,
        call,
        Seq {
            steps: steps.into(),
            finish,
            pending: (0, 0),
        },
    )
}

fn continue_seq(
    casts: &mut State,
    call: &mut SwiftCall<'_>,
    mut seq: Seq,
) -> Result<Outcome, String> {
    while let Some(step) = seq.steps.pop_front() {
        match step {
            Step::Copy { dest, src, len } => copy(call.host, dest, src, len)?,
            Step::Write { address, byte } => call.host.write(address, &[byte])?,
            Step::IntoBox {
                slot,
                offset,
                src,
                metadata,
                take,
            } => {
                let boxed = call.host.read_u64(slot)?;
                let mut inner = Vec::new();
                transfer(call.host, boxed + offset, src, metadata, take, &mut inner)?;
                for step in inner.into_iter().rev() {
                    seq.steps.push_front(step);
                }
            }
            Step::Call {
                target,
                args,
                into,
                store,
            } => {
                seq.pending = (into, store);
                let id = casts.job_id();
                casts.seqs.insert(id, seq);
                return Ok(Outcome::Call {
                    target,
                    args,
                    context: None,
                    resume: resume_seq,
                    data: vec![id],
                });
            }
        }
    }
    match seq.finish {
        Finish::Value(value) => call.x[0] = value,
        Finish::Result => {}
        Finish::U32Result => call.x[0] &= 0xffff_ffff,
        Finish::WitnessTable { key, table } => {
            casts.witness_tables.insert(key, table);
            call.x[0] = table;
        }
        Finish::Load(slot) => {
            call.x[0] = call.host.read_u64(slot)?;
            call.host.free(slot)?;
        }
        Finish::Pair(first, second) => [call.x[0], call.x[1]] = [first, second],
        Finish::NsArray { slots, count } => {
            let items = (0..count)
                .map(|index| call.host.read_u64(slots + index * 8))
                .collect::<Result<Vec<_>, _>>()?;
            call.x[0] = call.host.make_nsarray(&items)?;
            call.host.free(slots)?;
        }
        Finish::NsDictionary { slots, count } => {
            let words = (0..2 * count)
                .map(|index| call.host.read_u64(slots + index * 8))
                .collect::<Result<Vec<_>, _>>()?;
            let (keys, values) = words.split_at(count as usize);
            let pairs: Vec<(u64, u64)> = keys.iter().copied().zip(values.iter().copied()).collect();
            call.x[0] = call.host.make_nsdictionary(&pairs)?;
            call.host.free(slots)?;
        }
    }
    Ok(Outcome::Return)
}

fn resume_seq(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let casts = &mut state.casts;
    let seq = casts
        .seqs
        .remove(&data[0])
        .ok_or("Missing Swift cast continuation.")?;
    let (into, store) = seq.pending;
    for index in 0..store {
        call.host
            .write_u64(into + 8 * index as u64, call.x[index])?;
    }
    continue_seq(casts, call, seq)
}

// Mangled type names.

#[derive(Clone, Debug)]
enum Node {
    Metadata(u64),
    /// A nominal type's metadata accessor and how many generic arguments it takes.
    Nominal {
        accessor: u64,
        params: usize,
        arguments: Vec<Node>,
    },
    Optional(Box<Node>),
    /// A tuple with optional element labels.
    Tuple {
        elements: Vec<Node>,
        labels: Option<Vec<u8>>,
    },
    /// The start of a bound generic argument list (`y`).
    Arguments,
    /// The `_` after the first element of a list: a tuple's elements, or the end of
    /// one nesting level's generic arguments.
    List,
    /// A tuple element label, before the element's type, or a module or protocol
    /// name in a protocol list.
    Label(Vec<u8>),
    /// A protocol in a protocol list: a Swift protocol descriptor, or an
    /// Objective-C `protocol_t` with the low bit set (`ProtocolDescriptorRef`).
    Protocol(u64),
    /// A protocol composition (`p`, `Xl`, or `Xc`).
    Existential {
        protocols: Vec<u64>,
        superclass: Option<Box<Node>>,
        class_bound: bool,
    },
}

enum Op {
    Push(u64),
    Access {
        accessor: u64,
        arguments: usize,
    },
    Optional,
    Tuple {
        count: usize,
        labels: Option<Vec<u8>>,
    },
    /// Pops the superclass when `superclass` is set.
    Existential {
        protocols: Vec<u64>,
        superclass: bool,
        class_bound: bool,
    },
}

pub struct TypeJob {
    ops: Vec<Op>,
    next: usize,
    stack: Vec<u64>,
    request: u64,
    cache: Option<u64>,
}

fn get_type(
    casts: &mut State,
    call: &mut SwiftCall<'_>,
    request: u64,
    name: u64,
    length: u64,
    arguments: u64,
) -> Result<Outcome, String> {
    if arguments == 0
        && let Some(&metadata) = casts.types.get(&name)
    {
        call.x[0] = metadata;
        return Ok(Outcome::Return);
    }
    let node = parse_type(casts, call.host, name, length, arguments)?;
    let mut ops = Vec::new();
    compile(node, &mut ops)?;
    run_type_job(
        casts,
        call,
        TypeJob {
            ops,
            next: 0,
            stack: Vec::new(),
            request,
            cache: (arguments == 0).then_some(name),
        },
    )
}

/// `swift_getAssociatedTypeWitness` for a conformance the collections group
/// doesn't know: the witness table's entry for the associated type is either
/// its metadata or, until resolved, a mangled name (marked by the low bit) in
/// the context of the non-generic conforming type, which resolves as
/// `swift_getTypeByMangledNameInContext` does and is then cached in the
/// table.
pub(super) fn associated_type(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
) -> Result<Outcome, String> {
    let [request, table, base, associated] = [call.x[0], call.x[1], call.x[3], call.x[4]];
    if associated <= base || (associated - base) % 8 != 0 || associated - base > 8 * 256 {
        return Err(format!(
            "Associated type descriptor {associated:#x} isn't a requirement after {base:#x}."
        ));
    }
    let slot = table + (associated - base);
    let witness = call.host.read_u64(slot)?;
    if witness & 1 == 0 && witness != 0 {
        [call.x[0], call.x[1]] = [witness, 0];
        return Ok(Outcome::Return);
    }
    let mut name = witness & !1;
    if name == 0 {
        return Err(format!("Witness table {table:#x} has no associated type at {slot:#x}."));
    }
    // A leading 0xFF marks a name in the protocol's context.
    if read_u8(call.host, name)? == 0xff {
        name += 1;
    }
    // Symbolic references carry four bytes after their marker.
    let mut length = 0;
    loop {
        let byte = read_u8(call.host, name + length)?;
        match byte {
            0 => break,
            1..=0x17 => length += 5,
            0x18..=0x1f => length += 9,
            _ => length += 1,
        }
        if length > 4096 {
            return Err("Associated type name is too long.".into());
        }
    }
    let outcome = get_type(&mut state.casts, call, request, name, length, 0)?;
    if matches!(outcome, Outcome::Return) && call.x[0] != 0 {
        call.host.write_u64(slot, call.x[0])?;
        call.x[1] = 0;
    }
    Ok(outcome)
}

/// `swift_getForeignTypeMetadata(request, candidate)`: metadata the compiler emits
/// for imported C types in each client image, uniqued by the type's name. The first
/// candidate seen for a name becomes the canonical metadata, which the runtime
/// returns as complete.
fn get_foreign_type(casts: &mut State, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let candidate = call.x[1];
    let name = match descriptor(call.host, candidate)? {
        Some(descriptor) => context_path(call.host, descriptor, true)?,
        None => format!("{candidate:#x}"),
    };
    let metadata = *casts.foreign_types.entry(name).or_insert(candidate);
    [call.x[0], call.x[1]] = [metadata, 0];
    Ok(Outcome::Return)
}

fn compile(node: Node, ops: &mut Vec<Op>) -> Result<(), String> {
    match node {
        Node::Metadata(metadata) => ops.push(Op::Push(metadata)),
        Node::Optional(payload) => {
            compile(*payload, ops)?;
            ops.push(Op::Optional);
        }
        Node::Nominal {
            accessor,
            params,
            arguments,
        } => {
            if arguments.len() != params {
                return Err(format!(
                    "Swift generic type takes {params} arguments but the mangled name binds {}.",
                    arguments.len()
                ));
            }
            if params > 3 {
                return Err(
                    "Swift metadata accessors with more than three arguments are unsupported."
                        .into(),
                );
            }
            for argument in arguments {
                compile(argument, ops)?;
            }
            ops.push(Op::Access {
                accessor,
                arguments: params,
            });
        }
        Node::Tuple { elements, labels } => {
            let count = elements.len();
            for element in elements {
                compile(element, ops)?;
            }
            ops.push(Op::Tuple { count, labels });
        }
        Node::Arguments => {
            return Err("Unterminated generic arguments in Swift mangled name.".into());
        }
        Node::List | Node::Label(_) => {
            return Err("Unterminated list in Swift mangled name.".into());
        }
        Node::Protocol(_) => {
            return Err("A Swift mangled name uses a protocol as a type.".into());
        }
        Node::Existential {
            protocols,
            superclass,
            class_bound,
        } => {
            let has_superclass = superclass.is_some();
            if let Some(superclass) = superclass {
                compile(*superclass, ops)?;
            }
            ops.push(Op::Existential {
                protocols,
                superclass: has_superclass,
                class_bound,
            });
        }
    }
    Ok(())
}

fn run_type_job(
    casts: &mut State,
    call: &mut SwiftCall<'_>,
    mut job: TypeJob,
) -> Result<Outcome, String> {
    while let Some(op) = job.ops.get(job.next) {
        job.next += 1;
        match *op {
            Op::Push(metadata) => job.stack.push(metadata),
            Op::Optional => {
                let payload = job.stack.pop().ok_or("Swift type stack underflow.")?;
                job.stack
                    .push(optional_metadata(casts, call.host, payload)?);
            }
            Op::Tuple { count, ref labels } => {
                let start = job
                    .stack
                    .len()
                    .checked_sub(count)
                    .ok_or("Swift type stack underflow.")?;
                let elements: Vec<u64> = job.stack.drain(start..).collect();
                let labels = labels.clone();
                let tuple = tuple_metadata(casts, call.host, &elements, labels.as_deref())?;
                job.stack.push(tuple);
            }
            Op::Existential {
                ref protocols,
                superclass,
                class_bound,
            } => {
                let superclass = if superclass {
                    Some(job.stack.pop().ok_or("Swift type stack underflow.")?)
                } else {
                    None
                };
                let protocols = protocols.clone();
                let metadata =
                    existential_metadata(casts, call.host, &protocols, superclass, class_bound)?;
                job.stack.push(metadata);
            }
            Op::Access {
                accessor,
                arguments,
            } => {
                let start = job
                    .stack
                    .len()
                    .checked_sub(arguments)
                    .ok_or("Swift type stack underflow.")?;
                let mut args = vec![job.request];
                args.extend(job.stack.drain(start..));
                let id = casts.job_id();
                casts.type_jobs.insert(id, job);
                return Ok(Outcome::Call {
                    target: accessor,
                    args,
                    context: None,
                    resume: resume_type_job,
                    data: vec![id, accessor],
                });
            }
        }
    }
    let metadata = job.stack.pop().ok_or("Swift type stack underflow.")?;
    if let Some(name) = job.cache {
        casts.types.insert(name, metadata);
    }
    call.x[0] = metadata;
    Ok(Outcome::Return)
}

fn resume_type_job(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let casts = &mut state.casts;
    let mut job = casts
        .type_jobs
        .remove(&data[0])
        .ok_or("Missing Swift metadata continuation.")?;
    let metadata = call.x[0];
    if metadata == 0 {
        return Err(format!(
            "Swift metadata accessor at {:#x} returned null.",
            data[1]
        ));
    }
    if data[1] == casts.stub(ARRAY_ACCESSOR)? {
        // Remember Array metadata so casts recognize it even without a descriptor.
        // Its element type is the first generic argument, after the descriptor.
        let element = call.host.read_u64(metadata + 16)?;
        casts.arrays.insert(metadata, element);
    }
    job.stack.push(metadata);
    run_type_job(casts, call, job)
}

struct Parser {
    start: u64,
    bytes: Vec<u8>,
    position: usize,
}

impl Parser {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.position).copied()
    }

    fn next(&mut self) -> Result<u8, String> {
        let byte = self.peek().ok_or_else(|| self.error("ends early"))?;
        self.position += 1;
        Ok(byte)
    }

    fn error(&self, problem: &str) -> String {
        format!(
            "Swift mangled type name \"{}\" {problem} at offset {}.",
            self.bytes.escape_ascii(),
            self.position
        )
    }

    fn number(&mut self) -> Result<usize, String> {
        let start = self.position;
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.position += 1;
        }
        std::str::from_utf8(&self.bytes[start..self.position])
            .ok()
            .and_then(|digits| digits.parse().ok())
            .ok_or_else(|| self.error("expects a number"))
    }

    /// Parses an INDEX: `_` is 0 and `n_` is n + 1.
    fn index(&mut self) -> Result<usize, String> {
        if self.peek() == Some(b'_') {
            self.position += 1;
            return Ok(0);
        }
        let index = self.number()? + 1;
        if self.next()? != b'_' {
            return Err(self.error("has a malformed generic parameter index"));
        }
        Ok(index)
    }

    fn identifier(&mut self) -> Result<Vec<u8>, String> {
        let length = self.number()?;
        let name = self
            .bytes
            .get(self.position..self.position + length)
            .ok_or_else(|| self.error("has a truncated identifier"))?
            .to_vec();
        self.position += length;
        Ok(name)
    }

    /// Resolves a symbolic reference: kind 1 points at a context descriptor and kind 2
    /// at a pointer slot (for example a bound import) holding one.
    fn symbolic(&mut self, host: &dyn SwiftHost, kind: u8) -> Result<u64, String> {
        let at = self.start + self.position as u64;
        let offset = self
            .bytes
            .get(self.position..self.position + 4)
            .ok_or_else(|| self.error("has a truncated symbolic reference"))?;
        let offset = i32::from_le_bytes(offset.try_into().unwrap());
        self.position += 4;
        let target = at.wrapping_add_signed(offset.into());
        match kind {
            1 => Ok(target),
            2 => {
                let descriptor = host.read_u64(target)?;
                if descriptor == 0 {
                    return Err(self.error(&format!("references an unbound context descriptor slot {target:#x}")));
                }
                Ok(descriptor)
            }
            _ => Err(self.error(&format!(
                "has unsupported symbolic reference kind {kind:#x}"
            ))),
        }
    }
}

/// Reads a mangled name, including the 4-byte payloads of symbolic references.
fn read_mangled(host: &dyn SwiftHost, start: u64, length: u64) -> Result<Vec<u8>, String> {
    let length = usize::try_from(length)
        .ok()
        .filter(|length| *length <= 4096)
        .ok_or("Swift mangled type name exceeds the size budget.")?;
    host.read(start, length)
        .ok_or_else(|| format!("Swift mangled type name outside mapped memory at {start:#x}."))
}

/// Parses the subset of the type mangling grammar that compiled code passes to
/// `swift_getTypeByMangledNameInContext`. Mangled types are postfix, so the parser
/// keeps a stack of operands.
fn parse_type(
    casts: &mut State,
    host: &mut dyn SwiftHost,
    start: u64,
    length: u64,
    arguments: u64,
) -> Result<Node, String> {
    let mut parser = Parser {
        start,
        bytes: read_mangled(host, start, length)?,
        position: 0,
    };
    let mut stack: Vec<Node> = Vec::new();
    while parser.peek().is_some() {
        let byte = parser.next()?;
        let node = match byte {
            1 | 2 => {
                let descriptor = parser.symbolic(host, byte)?;
                if read_u32(host, descriptor)? & 0x1f == CONTEXT_PROTOCOL {
                    Node::Protocol(descriptor)
                } else {
                    nominal(host, descriptor)?
                }
            }
            // `S` NATURAL KIND repeats a known type, as in `SDyS2SG` for
            // `[String: String]`.
            b'S' => {
                let repeat = if parser.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                    parser.number()?
                } else {
                    1
                };
                if !(1..=16).contains(&repeat) {
                    return Err(parser.error("repeats a standard type too often"));
                }
                let node = match parser.next()? {
                b'S' => standard(casts, &parser, "_$sSSN")?,
                b'i' => standard(casts, &parser, "_$sSiN")?,
                b'u' => standard(casts, &parser, "_$sSuN")?,
                b'b' => standard(casts, &parser, "_$sSbN")?,
                b'd' => standard(casts, &parser, "_$sSdN")?,
                b'f' => standard(casts, &parser, "_$sSfN")?,
                b'a' => Node::Nominal {
                    accessor: casts.stub(ARRAY_ACCESSOR)?,
                    params: 1,
                    arguments: Vec::new(),
                },
                b'P' => Node::Nominal {
                    accessor: casts.stub("_$sSPMa")?,
                    params: 1,
                    arguments: Vec::new(),
                },
                b'q' => Node::Nominal {
                    accessor: casts.stub(OPTIONAL_ACCESSOR)?,
                    params: 1,
                    arguments: Vec::new(),
                },
                // Dictionary's accessor takes Key and Value and finds Key: Hashable.
                b'D' => Node::Nominal {
                    accessor: casts.stub(DICTIONARY_ACCESSOR)?,
                    params: 2,
                    arguments: Vec::new(),
                },
                b'h' => Node::Nominal {
                    accessor: casts.stub(SET_ACCESSOR)?,
                    params: 1,
                    arguments: Vec::new(),
                },
                // Range's accessor finds Bound: Comparable itself.
                b'n' => Node::Nominal {
                    accessor: casts.stub(RANGE_ACCESSOR)?,
                    params: 1,
                    arguments: Vec::new(),
                },
                // Standard protocols, as in `SH_p` for `any Hashable`.
                protocol @ (b'H' | b'Q' | b'T' | b'l' | b'K' | b'Y') => {
                    let name: &[u8] = match protocol {
                        b'H' => b"Hashable",
                        b'Q' => b"Equatable",
                        b'T' => b"Sequence",
                        b'l' => b"Collection",
                        b'K' => b"BidirectionalCollection",
                        _ => b"RawRepresentable",
                    };
                    let descriptor = stdlib::swift_protocol(casts, name).ok_or_else(|| {
                        parser.error(&format!(
                            "names the standard protocol {}, which is not installed",
                            name.escape_ascii()
                        ))
                    })?;
                    Node::Protocol(descriptor)
                }
                b'g' => {
                    let payload = stack
                        .pop()
                        .filter(|node| !matches!(node, Node::Arguments))
                        .ok_or_else(|| parser.error("has Sg without a type"))?;
                    Node::Optional(Box::new(payload))
                }
                b'o' => {
                    let name = parser.identifier()?;
                    // In a protocol list, an imported protocol has no suffix.
                    if parser.peek() != Some(b'C') {
                        if repeat != 1 {
                            return Err(parser.error("repeats an Objective-C protocol"));
                        }
                        Node::Protocol(casts.objc_protocol(host, &name)?)
                    } else {
                        parser.position += 1;
                        let class = host.class_named(&name).ok_or_else(|| {
                            parser.error(&format!(
                                "names the unknown Objective-C class {}",
                                name.escape_ascii()
                            ))
                        })?;
                        Node::Metadata(if host.class_is_swift(class)? {
                            class
                        } else {
                            casts.objc_wrapper(host, class)?
                        })
                    }
                }
                other => {
                    return Err(parser.error(&format!(
                        "uses unsupported standard type S{}",
                        other as char
                    )));
                }
                };
                for _ in 1..repeat {
                    stack.push(node.clone());
                }
                node
            }
            b'y' if parser.peek() == Some(b'p') => {
                parser.position += 1;
                Node::Metadata(casts.any)
            }
            b'y' if parser.bytes[parser.position..].starts_with(b"Xl") => {
                parser.position += 2;
                Node::Metadata(casts.any_object)
            }
            b'y' if parser.peek() == Some(b't') => {
                parser.position += 1;
                Node::Tuple {
                    elements: Vec::new(),
                    labels: None,
                }
            }
            b'y' => Node::Arguments,
            b'_' => {
                // The first protocol of a protocol list precedes the `_`.
                if let [.., Node::Label(_), Node::Label(_)] = stack.as_slice() {
                    let protocol = named_protocol(casts, host, &parser, &mut stack)?;
                    stack.push(protocol);
                }
                Node::List
            }
            // `s` is the Swift module, as in `s5Error_p`.
            b's' if parser.peek().is_some_and(|byte| byte.is_ascii_digit()) => {
                Node::Label(b"Swift".to_vec())
            }
            b'p' => Node::Existential {
                protocols: protocol_list(casts, host, &parser, &mut stack)?,
                superclass: None,
                class_bound: false,
            },
            b'X' if parser.peek() == Some(b'l') => {
                parser.position += 1;
                Node::Existential {
                    protocols: protocol_list(casts, host, &parser, &mut stack)?,
                    superclass: None,
                    class_bound: true,
                }
            }
            b'X' if parser.peek() == Some(b'c') => {
                parser.position += 1;
                let superclass = stack
                    .pop()
                    .filter(|node| {
                        matches!(node, Node::Metadata(_) | Node::Nominal { .. })
                    })
                    .ok_or_else(|| parser.error("has Xc without a superclass"))?;
                Node::Existential {
                    protocols: protocol_list(casts, host, &parser, &mut stack)?,
                    superclass: Some(Box::new(superclass)),
                    class_bound: true,
                }
            }
            b'0'..=b'9' => {
                parser.position -= 1;
                Node::Label(parser.identifier()?)
            }
            // A standard library struct by name, as in `s4Int8V`.
            b'V' if matches!(stack.as_slice(), [.., Node::Label(module), Node::Label(_)] if module == b"Swift") => {
                let Some(Node::Label(name)) = stack.pop() else {
                    unreachable!()
                };
                stack.pop();
                let symbol = match name.as_slice() {
                    b"Int8" => "_$ss4Int8VN",
                    b"Int64" => "_$ss5Int64VN",
                    b"Int" => "_$sSiN",
                    b"UInt" => "_$sSuN",
                    b"Bool" => "_$sSbN",
                    b"Double" => "_$sSdN",
                    b"Float" => "_$sSfN",
                    b"String" => "_$sSSN",
                    _ => {
                        return Err(parser.error(&format!(
                            "names the unsupported standard type Swift.{}",
                            name.escape_ascii()
                        )));
                    }
                };
                standard(casts, &parser, symbol)?
            }
            b't' => tuple(&parser, &mut stack)?,
            b'G' => {
                let marker = stack
                    .iter()
                    .rposition(|node| matches!(node, Node::Arguments))
                    .ok_or_else(|| parser.error("closes generic arguments it never opened"))?;
                // `_` separates the argument lists of nested generic contexts.
                let bound: Vec<Node> = stack
                    .drain(marker + 1..)
                    .filter(|node| !matches!(node, Node::List))
                    .collect();
                if bound.iter().any(|node| matches!(node, Node::Label(_))) {
                    return Err(parser.error("labels a generic argument"));
                }
                stack.pop();
                match stack.pop() {
                    Some(Node::Nominal {
                        accessor,
                        params,
                        arguments,
                    }) if arguments.is_empty() => {
                        if accessor == casts.stub(OPTIONAL_ACCESSOR)? && bound.len() == 1 {
                            Node::Optional(Box::new(bound.into_iter().next().unwrap()))
                        } else {
                            Node::Nominal {
                                accessor,
                                params,
                                arguments: bound,
                            }
                        }
                    }
                    _ => return Err(parser.error("binds generic arguments to a non-generic type")),
                }
            }
            b'x' => generic_argument(host, &parser, arguments, 0)?,
            b'q' if parser.peek() == Some(b'd') => {
                return Err(parser.error("uses an unsupported nested generic parameter"));
            }
            // `qz` is parameter 0 (usually spelled `x`); `q` INDEX is INDEX + 1.
            b'q' if parser.peek() == Some(b'z') => {
                parser.position += 1;
                generic_argument(host, &parser, arguments, 0)?
            }
            b'q' => {
                let index = parser.index()? + 1;
                generic_argument(host, &parser, arguments, index)?
            }
            other => {
                return Err(parser.error(&format!(
                    "uses unsupported operator '{}'",
                    (other as char).escape_debug()
                )));
            }
        };
        stack.push(node);
    }
    match (stack.pop(), stack.is_empty()) {
        (Some(node), true) if !matches!(node, Node::Arguments | Node::List | Node::Label(_)) => {
            Ok(node)
        }
        _ => Err(parser.error("does not describe exactly one type")),
    }
}

/// Pops a protocol named by a module and a name label, as in `1t7Handler`.
fn named_protocol(
    casts: &mut State,
    host: &mut dyn SwiftHost,
    parser: &Parser,
    stack: &mut Vec<Node>,
) -> Result<Node, String> {
    let (Some(Node::Label(name)), Some(Node::Label(module))) = (stack.pop(), stack.pop()) else {
        return Err(parser.error("has a malformed protocol name"));
    };
    if module == b"Swift" {
        if let Some(protocol) = stdlib::swift_protocol(casts, &name) {
            return Ok(Node::Protocol(protocol));
        }
        return Err(parser.error(&format!(
            "names the unsupported standard protocol {}",
            name.escape_ascii()
        )));
    }
    if let Some(protocol) = conformances::protocol_named(casts, host, &module, &name)? {
        return Ok(Node::Protocol(protocol));
    }
    // A protocol the images do not declare as a Swift protocol is `@objc`; its
    // Objective-C name is `_TtP<module><name>_`.
    let mut objc = b"_TtP".to_vec();
    for part in [&module, &name] {
        objc.extend_from_slice(part.len().to_string().as_bytes());
        objc.extend_from_slice(part);
    }
    objc.push(b'_');
    Ok(Node::Protocol(casts.objc_protocol(host, &objc)?))
}

/// Pops a protocol list ending at a composition operator: the first protocol, the
/// `_` after it, and the others; or `y` for an empty list.
fn protocol_list(
    casts: &mut State,
    host: &mut dyn SwiftHost,
    parser: &Parser,
    stack: &mut Vec<Node>,
) -> Result<Vec<u64>, String> {
    let mut protocols = Vec::new();
    loop {
        match stack.last() {
            Some(Node::Protocol(_)) => {
                let Some(Node::Protocol(protocol)) = stack.pop() else {
                    unreachable!()
                };
                protocols.push(protocol);
            }
            Some(Node::Label(_)) => {
                let Node::Protocol(protocol) = named_protocol(casts, host, parser, stack)? else {
                    unreachable!()
                };
                protocols.push(protocol);
            }
            Some(Node::List) => {
                stack.pop();
                let Some(Node::Protocol(first)) = stack.pop() else {
                    return Err(parser.error("has a protocol list without a first protocol"));
                };
                protocols.push(first);
                break;
            }
            Some(Node::Arguments) if protocols.is_empty() => {
                stack.pop();
                break;
            }
            _ => return Err(parser.error("has a malformed protocol list")),
        }
    }
    if protocols.len() > 16 {
        return Err(parser.error("composes too many protocols"));
    }
    protocols.reverse();
    Ok(protocols)
}

/// Closes a tuple at `t`: the element before the innermost `_` (since the last open
/// generic argument list) and every element after it, each optionally labeled.
fn tuple(parser: &Parser, stack: &mut Vec<Node>) -> Result<Node, String> {
    let start = stack
        .iter()
        .rposition(|node| matches!(node, Node::Arguments))
        .map_or(0, |marker| marker + 1);
    let list = stack[start..]
        .iter()
        .rposition(|node| matches!(node, Node::List))
        .map(|offset| start + offset)
        .ok_or_else(|| parser.error("closes a tuple without an element list"))?;
    // The first element, and its label if it has one.
    let mut first = list
        .checked_sub(1)
        .filter(|&index| index >= start)
        .ok_or_else(|| parser.error("has a tuple without a first element"))?;
    if first > start && matches!(stack[first - 1], Node::Label(_)) {
        first -= 1;
    }
    let items: Vec<Node> = stack
        .drain(first..)
        .filter(|node| !matches!(node, Node::List))
        .collect();
    let mut elements = Vec::new();
    let mut labels = Vec::new();
    let mut labeled = false;
    let mut pending = None;
    for item in items {
        match item {
            Node::Label(label) if pending.is_none() => pending = Some(label),
            Node::Label(_) | Node::Arguments | Node::List => {
                return Err(parser.error("has a malformed tuple element"));
            }
            node => {
                if let Some(label) = pending.take() {
                    labeled = true;
                    labels.extend_from_slice(&label);
                }
                labels.push(b' ');
                elements.push(node);
            }
        }
    }
    if pending.is_some() {
        return Err(parser.error("has a tuple label without a type"));
    }
    Ok(Node::Tuple {
        elements,
        labels: labeled.then_some(labels),
    })
}

fn standard(casts: &State, parser: &Parser, symbol: &'static str) -> Result<Node, String> {
    casts
        .standard_type(symbol)
        .map(Node::Metadata)
        .ok_or_else(|| parser.error(&format!("needs {symbol}, which is not installed")))
}

fn generic_argument(
    host: &dyn SwiftHost,
    parser: &Parser,
    arguments: u64,
    index: usize,
) -> Result<Node, String> {
    if arguments == 0 {
        return Err(parser.error("uses a generic parameter without generic arguments"));
    }
    Ok(Node::Metadata(host.read_u64(arguments + 8 * index as u64)?))
}

fn nominal(host: &dyn SwiftHost, descriptor: u64) -> Result<Node, String> {
    let flags = read_u32(host, descriptor)?;
    if !matches!(flags & 0x1f, CONTEXT_CLASS | CONTEXT_STRUCT | CONTEXT_ENUM) {
        return Err(format!(
            "Swift symbolic reference to context descriptor kind {} at {descriptor:#x} is not a nominal type.",
            flags & 0x1f
        ));
    }
    let accessor = relative(host, descriptor + 12)?;
    if accessor == 0 {
        return Err(format!(
            "Swift type descriptor at {descriptor:#x} has no metadata accessor."
        ));
    }
    let params = match generic_header(host, descriptor)? {
        None => 0,
        Some(header) => {
            let params = read_u16(host, header)?;
            let keys = read_u16(host, header + 4)?;
            if params != keys {
                return Err(format!(
                    "Swift generic type {} has generic requirements, which are unsupported.",
                    context_name(host, descriptor)?
                ));
            }
            usize::from(params)
        }
    };
    Ok(Node::Nominal {
        accessor,
        params,
        arguments: Vec::new(),
    })
}

/// Returns the unique existential metadata for a protocol composition, creating it
/// as `swift_getExistentialTypeMetadata` does: flags, the protocol count, the
/// superclass when there is one, then the protocols. The composition is class-bound
/// when it says so, has a superclass, or includes an Objective-C or class-bound
/// Swift protocol. Each Swift protocol adds a witness table to the container.
fn existential_metadata(
    casts: &mut State,
    host: &mut dyn SwiftHost,
    protocols: &[u64],
    superclass: Option<u64>,
    class_bound: bool,
) -> Result<u64, String> {
    if superclass.is_none() && protocols.is_empty() {
        return Ok(if class_bound { casts.any_object } else { casts.any });
    }
    let key = (protocols.to_vec(), superclass.unwrap_or(0), class_bound);
    if let Some(&metadata) = casts.existentials.get(&key) {
        return Ok(metadata);
    }
    if let Some(superclass) = superclass {
        metadata_class(host, superclass)?;
    }
    let mut class_bound = class_bound || superclass.is_some();
    let mut witness_tables = 0;
    for &protocol in protocols {
        if protocol & 1 != 0 {
            class_bound = true;
            continue;
        }
        witness_tables += 1;
        // ProtocolContextDescriptorFlags: bit 0 of the kind-specific flags is set
        // for `Any` and clear for a class constraint.
        if read_u32(host, protocol)? & (1 << 16) == 0 {
            class_bound = true;
        }
    }
    let error = protocols == [casts.error_protocol] && superclass.is_none() && !class_bound;
    let mut flags = witness_tables as u32;
    if error {
        flags |= SPECIAL_PROTOCOL_ERROR << 24;
    }
    if !class_bound {
        flags |= EXISTENTIAL_CLASS_CONSTRAINT_ANY;
    }
    if superclass.is_some() {
        flags |= EXISTENTIAL_HAS_SUPERCLASS;
    }
    let vwt = if error || (class_bound && witness_tables == 0) {
        // One reference: an object, or an error box.
        casts.object_vwt
    } else if class_bound {
        class_existential_vwt(casts, host, witness_tables)?
    } else {
        conformances::opaque_existential_vwt(casts, host, witness_tables)?
    };
    let words = 3 + u64::from(superclass.is_some()) + protocols.len() as u64;
    let full = host.alloc(8 * words as usize)?;
    host.write_u64(full, vwt)?;
    host.write_u64(full + 8, KIND_EXISTENTIAL)?;
    host.write(full + 16, &flags.to_le_bytes())?;
    host.write(full + 20, &(protocols.len() as u32).to_le_bytes())?;
    let mut cursor = full + 24;
    if let Some(superclass) = superclass {
        host.write_u64(cursor, superclass)?;
        cursor += 8;
    }
    for &protocol in protocols {
        host.write_u64(cursor, protocol)?;
        cursor += 8;
    }
    casts.existentials.insert(key, full + 8);
    Ok(full + 8)
}

/// Value witnesses of a class existential with `witness_tables` tables after the
/// reference. The object witnesses copy the tables along with the reference.
fn class_existential_vwt(
    casts: &mut State,
    host: &mut dyn SwiftHost,
    witness_tables: usize,
) -> Result<u64, String> {
    if let Some(&table) = casts.class_existential_vwts.get(&witness_tables) {
        return Ok(table);
    }
    if witness_tables > 16 {
        return Err(
            "Swift class existentials with more than 16 witness tables are unsupported.".into(),
        );
    }
    let table = host.alloc(VWT_BYTES)?;
    for (index, name) in OBJECT_WITNESSES.iter().enumerate() {
        host.write_u64(table + 8 * index as u64, casts.stub(name)?)?;
    }
    let size = 8 * (1 + witness_tables as u64);
    host.write_u64(table + VWT_SIZE, size)?;
    host.write_u64(table + VWT_STRIDE, size)?;
    host.write(table + VWT_FLAGS, &(7 | VW_NON_POD).to_le_bytes())?;
    host.write(
        table + VWT_EXTRA_INHABITANTS,
        &POINTER_EXTRA_INHABITANTS.to_le_bytes(),
    )?;
    casts.class_existential_vwts.insert(witness_tables, table);
    Ok(table)
}

/// Returns the unique `Optional<payload>` metadata, creating it with an enum value
/// witness table whose functions are this group's stubs.
fn optional_metadata(
    casts: &mut State,
    host: &mut dyn SwiftHost,
    payload: u64,
) -> Result<u64, String> {
    if let Some(&metadata) = casts.optionals.get(&payload) {
        return Ok(metadata);
    }
    let witnesses = Witnesses::of(host, payload)?;
    // A payload's extra inhabitants encode `none`; otherwise a tag byte follows it.
    let (size, extra_inhabitants) = if witnesses.extra_inhabitants > 0 {
        (witnesses.size, witnesses.extra_inhabitants - 1)
    } else {
        (witnesses.size + 1, 0)
    };
    let align_mask = witnesses.align_mask();
    let stride = ((size + align_mask) & !align_mask).max(1);
    let mut flags = witnesses.flags & (VW_ALIGN_MASK | VW_NON_POD | VW_NON_BITWISE_TAKABLE);
    flags |= VW_HAS_ENUM_WITNESSES;
    if size > BUFFER_BYTES || align_mask > 7 || !witnesses.bitwise_takable() {
        flags |= VW_NON_INLINE;
    }
    let table = host.alloc(ENUM_VWT_BYTES + 32)?;
    for (index, name) in OPTIONAL_WITNESSES.iter().enumerate() {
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
    host.write(
        table + VWT_EXTRA_INHABITANTS,
        &extra_inhabitants.to_le_bytes(),
    )?;
    let full = table + ENUM_VWT_BYTES as u64;
    host.write_u64(full, table)?;
    host.write_u64(full + 8, KIND_OPTIONAL)?;
    host.write_u64(full + 16, casts.optional_descriptor)?;
    host.write_u64(full + 24, payload)?;
    casts.optionals.insert(payload, full + 8);
    Ok(full + 8)
}

// Witness tables.

fn get_witness_table(casts: &mut State, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [conformance, metadata, arguments] = [call.x[0], call.x[1], call.x[2]];
    let host = &mut *call.host;
    let flags = read_u32(host, conformance + 12)?;
    let pattern = relative(host, conformance + 8)?;
    if flags & CONFORMANCE_GENERIC_TABLE == 0 {
        call.x[0] = pattern;
        return Ok(Outcome::Return);
    }
    let key = (conformance, metadata);
    if let Some(&table) = casts.witness_tables.get(&key) {
        call.x[0] = table;
        return Ok(Outcome::Return);
    }

    // Trailing objects: retroactive context, conditional requirements, resilient
    // witnesses, then the generic witness table.
    let mut cursor = conformance + 16;
    if flags & CONFORMANCE_RETROACTIVE != 0 {
        cursor += 4;
    }
    let conditional = u64::from((flags >> 8) & 0xff);
    cursor += GENERIC_REQUIREMENT_BYTES * conditional;
    let mut resilient = None;
    if flags & CONFORMANCE_RESILIENT != 0 {
        let count = u64::from(read_u32(host, cursor)?);
        resilient = Some((cursor + 4, count));
        cursor += 4 + 8 * count;
    }
    let pattern_words = u64::from(read_u16(host, cursor)?);
    let private = read_u16(host, cursor + 2)?;
    let instantiator = relative(host, cursor + 4)?;
    let private_words = u64::from(private >> 1).max(conditional);

    let protocol = indirectable(host, conformance)?;
    if protocol == 0 || read_u32(host, protocol)? & 0x1f != CONTEXT_PROTOCOL {
        return Err(format!(
            "Swift conformance at {conformance:#x} does not reference a protocol."
        ));
    }
    let signature = u64::from(read_u32(host, protocol + 12)?);
    let count = u64::from(read_u32(host, protocol + 16)?);
    let requirements = protocol + PROTOCOL_HEADER + GENERIC_REQUIREMENT_BYTES * signature;
    let words = (1 + count).max(pattern_words);

    let block = host.alloc(8 * (private_words + words) as usize)?;
    let table = block + 8 * private_words;
    if pattern != 0 {
        copy(host, table, pattern, 8 * pattern_words)?;
    }
    host.write_u64(table, conformance)?;
    for index in 0..conditional {
        let argument = host.read_u64(arguments + 8 * index)?;
        host.write_u64(table - 8 * (index + 1), argument)?;
    }
    if let Some((witnesses, witness_count)) = resilient {
        for index in 0..witness_count {
            let entry = witnesses + 8 * index;
            let requirement = indirectable(host, entry)?;
            if requirement == 0 {
                continue;
            }
            let slot = requirement.wrapping_sub(requirements);
            if requirement < requirements || slot >= 8 * count || slot % 8 != 0 {
                return Err(format!(
                    "Swift conformance at {conformance:#x} has a witness for a requirement outside its protocol."
                ));
            }
            let implementation = relative(host, entry + 4)?;
            host.write_u64(table + 8 + slot, implementation)?;
        }
    }
    let mut steps = Vec::new();
    for index in 0..count {
        let requirement = requirements + 8 * index;
        let slot = table + 8 * (index + 1);
        if host.read_u64(slot)? == 0 {
            let default = relative(host, requirement + 4)?;
            host.write_u64(slot, default)?;
        }
        let witness = host.read_u64(slot)?;
        if read_u32(host, requirement)? & REQUIREMENT_KIND_MASK == REQUIREMENT_BASE_PROTOCOL
            && witness & 1 != 0
        {
            // A base protocol witness is a mangled reference to its table accessor,
            // realized eagerly because callers load base tables directly.
            let mut name = witness & !1;
            if read_u8(host, name)? == 0xff {
                name += 1;
            }
            if read_u8(host, name)? != SYMBOLIC_ASSOCIATED_CONFORMANCE_ACCESS {
                return Err(format!(
                    "Swift base protocol witness at {name:#x} is not an accessor reference."
                ));
            }
            let accessor = relative(host, name + 1)?;
            steps.push(Step::Call {
                target: accessor,
                args: vec![metadata, metadata, table],
                into: slot,
                store: 1,
            });
        }
    }
    if instantiator != 0 {
        steps.push(Step::call(instantiator, vec![table, metadata, arguments]));
    }
    run(casts, call, steps, Finish::WitnessTable { key, table })
}

// Dynamic casts.

fn dynamic_cast(casts: &mut State, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [dest, src, source, target, flags] =
        [call.x[0], call.x[1], call.x[2], call.x[3], call.x[4]];
    let take = flags & CAST_TAKE_ON_SUCCESS != 0;
    let mut steps = Vec::new();
    if super::trace_swift() {
        eprintln!(
            "[swift] cast {} -> {} src words {:x?}",
            describe(casts, call.host, source),
            describe(casts, call.host, target),
            (0..5).map(|i| call.host.read_u64(src + 8 * i).unwrap_or(0)).collect::<Vec<_>>()
        );
    }
    if cast(
        casts, call.host, dest, src, source, target, take, &mut steps,
    )? {
        return run(casts, call, steps, Finish::Value(1));
    }
    if flags & CAST_UNCONDITIONAL != 0 {
        let source = actual_type(casts, call.host, src, source).unwrap_or(source);
        return Err(format!(
            "Could not cast value of type '{}' ({source:#x}) to '{}' ({target:#x}).",
            describe(casts, call.host, source),
            describe(casts, call.host, target)
        ));
    }
    let mut steps = Vec::new();
    if flags & CAST_DESTROY_ON_FAILURE != 0 {
        let destroy = Witnesses::of(call.host, source)?.function(call.host, VWT_DESTROY)?;
        steps.push(Step::call(destroy, vec![src, source]));
    }
    run(casts, call, steps, Finish::Value(0))
}

/// The innermost dynamic type of a value, for diagnostics.
fn actual_type(
    casts: &mut State,
    host: &mut dyn SwiftHost,
    value: u64,
    metadata: u64,
) -> Result<u64, String> {
    if kind(host, metadata)? == Kind::Existential {
        let opened = open_existential(casts, host, value, metadata)?;
        return actual_type(casts, host, opened.value, opened.metadata);
    }
    Ok(metadata)
}

/// Moves (`take`) or copies a value of type `metadata`.
fn transfer(
    host: &dyn SwiftHost,
    dest: u64,
    src: u64,
    metadata: u64,
    take: bool,
    steps: &mut Vec<Step>,
) -> Result<(), String> {
    let witnesses = Witnesses::of(host, metadata)?;
    if take && witnesses.bitwise_takable() {
        steps.push(Step::Copy {
            dest,
            src,
            len: witnesses.size,
        });
    } else {
        let offset = if take { VWT_INIT_TAKE } else { VWT_INIT_COPY };
        steps.push(Step::call(
            witnesses.function(host, offset)?,
            vec![dest, src, metadata],
        ));
    }
    Ok(())
}

/// Plans a cast of the value at `src` from `source` to `target` into `dest`. Returns
/// whether it succeeds; `steps` run only on success.
#[allow(clippy::too_many_arguments)]
fn cast(
    casts: &mut State,
    host: &mut dyn SwiftHost,
    dest: u64,
    src: u64,
    source: u64,
    target: u64,
    take: bool,
    steps: &mut Vec<Step>,
) -> Result<bool, String> {
    if source == target {
        transfer(host, dest, src, source, take, steps)?;
        return Ok(true);
    }
    let source_kind = kind(host, source)?;
    let target_kind = kind(host, target)?;

    // A __SwiftValue box casts as the value it holds.
    if source_kind.is_class()
        && let Some((metadata, storage)) = host.swift_value(host.read_u64(src)?)
    {
        return cast(casts, host, dest, storage, metadata, target, false, steps);
    }

    if source_kind == Kind::Existential {
        let opened = open_existential(casts, host, src, source)?;
        if !opened.boxed {
            return cast(
                casts,
                host,
                dest,
                opened.value,
                opened.metadata,
                target,
                take,
                steps,
            );
        }
        // A boxed value is copied out; taking then releases the container.
        let mut inner = Vec::new();
        if !cast(
            casts,
            host,
            dest,
            opened.value,
            opened.metadata,
            target,
            false,
            &mut inner,
        )? {
            return Ok(false);
        }
        steps.extend(inner);
        if take {
            let destroy = Witnesses::of(host, source)?.function(host, VWT_DESTROY)?;
            steps.push(Step::call(destroy, vec![src, source]));
        }
        return Ok(true);
    }

    if target_kind == Kind::Optional {
        let payload = host.read_u64(target + 16)?;
        if source_kind == Kind::Optional {
            let source_payload = host.read_u64(source + 16)?;
            if optional_is_nil(host, src, source_payload)? {
                store_nil(host, dest, payload)?;
                return Ok(true);
            }
            return cast(casts, host, dest, src, source_payload, target, take, steps);
        }
        if !cast(casts, host, dest, src, source, payload, take, steps)? {
            return Ok(false);
        }
        let witnesses = Witnesses::of(host, payload)?;
        if witnesses.extra_inhabitants == 0 {
            // The tag byte follows the payload; write it after the payload moves.
            steps.push(Step::Write {
                address: dest + witnesses.size,
                byte: 0,
            });
        }
        return Ok(true);
    }

    if source_kind == Kind::Optional {
        let payload = host.read_u64(source + 16)?;
        if optional_is_nil(host, src, payload)? {
            return Ok(false);
        }
        return cast(casts, host, dest, src, payload, target, take, steps);
    }

    // AnyHashable casts as its base, and Hashable values wrap into one.
    if casts.any_hashable != 0 && source == casts.any_hashable {
        let (value, metadata, _) = stdlib::open_any_hashable(host, src)?;
        let mut inner = Vec::new();
        if !cast(casts, host, dest, value, metadata, target, false, &mut inner)? {
            return Ok(false);
        }
        steps.extend(inner);
        if take {
            let destroy = Witnesses::of(host, source)?.function(host, VWT_DESTROY)?;
            steps.push(Step::call(destroy, vec![src, source]));
        }
        return Ok(true);
    }
    if casts.any_hashable != 0 && target == casts.any_hashable {
        return stdlib::store_any_hashable(casts, host, dest, src, source, take, steps);
    }

    if target_kind == Kind::Existential {
        let info = existential(host, target)?;
        if let Existential::Opaque { .. } = info.representation
            && info.protocols != 0
        {
            // A value conforms when its type conforms to every protocol; the
            // container holds the value, its type, and a witness table for each.
            let protocols = conformances::existential_protocols(host, target, &info)?;
            let Some(found) = conformances::swift_conformances(casts, host, source, &protocols)?
            else {
                return Ok(false);
            };
            conformances::store_opaque_value(casts, host, dest, src, source, take, steps)?;
            for (index, conformance) in found.iter().enumerate() {
                let slot = dest + BUFFER_BYTES + 8 * (1 + index as u64);
                conformances::store_witness_table(casts, host, conformance, slot, steps)?;
            }
            return Ok(true);
        }
        if info.representation == Existential::Error {
            // An NSError is its own error box; other values that conform to Error
            // go into a new Swift error box.
            if source_kind.is_class() {
                let object = host.read_u64(src)?;
                if object != 0 && inherits_named(host, host.object_class(object)?, b"NSError")? {
                    move_reference(casts, host, dest, src, take, steps)?;
                    return Ok(true);
                }
            }
            let protocol = casts.error_protocol;
            let Some(conformance) = conformances::find_conformance(casts, host, source, protocol)?
            else {
                return Ok(false);
            };
            stdlib::box_error(casts, host, dest, src, source, &conformance, take, steps)?;
            return Ok(true);
        }
        if info.protocols != 0 || info.superclass {
            if info.representation != (Existential::Class) {
                return Err(format!(
                    "Casting to the protocol existential '{}' is unsupported.",
                    describe(casts, host, target)
                ));
            }
            if !source_kind.is_class() {
                // A bridged value becomes a Foundation object, which adopts only
                // Foundation protocols; a composition with any other protocol fails.
                if bridgeable_value(casts, host, source)?
                    && !composition_has_app_protocol(host, target, &info)?
                {
                    return Err(format!(
                        "Bridging a value of type '{}' to '{}' in a cast is unsupported.",
                        describe(casts, host, source),
                        describe(casts, host, target)
                    ));
                }
                return Ok(false);
            }
            let object = host.read_u64(src)?;
            if object == 0 {
                return Ok(false);
            }
            let Some(found) = conforms_to_composition(casts, host, object, target, &info)? else {
                return Ok(false);
            };
            move_reference(casts, host, dest, src, take, steps)?;
            for (index, conformance) in found.iter().enumerate() {
                let slot = dest + 8 * (1 + index as u64);
                conformances::store_witness_table(casts, host, conformance, slot, steps)?;
            }
            return Ok(true);
        }
        return match info.representation {
            Existential::Opaque { .. } => {
                conformances::store_opaque_value(casts, host, dest, src, source, take, steps)?;
                Ok(true)
            }
            Existential::Class if source_kind.is_class() => {
                move_reference(casts, host, dest, src, take, steps)?;
                Ok(true)
            }
            Existential::Class => {
                if bridgeable_value(casts, host, source)? {
                    return Err(format!(
                        "Bridging a value of type '{}' to AnyObject in a cast is unsupported.",
                        describe(casts, host, source)
                    ));
                }
                Ok(false)
            }
            Existential::Error => unreachable!("Error existentials are cast above."),
        };
    }

    if target_kind.is_class() {
        if !source_kind.is_class() {
            // A bridged value can only match its Foundation class or an ancestor.
            let target_name = host.class_name(metadata_class(host, target)?)?;
            if bridged_class_names(casts, host, source)?
                .is_some_and(|names| names.contains(&target_name.as_slice()))
            {
                return Err(format!(
                    "Bridging a value of type '{}' to the class '{}' is unsupported.",
                    describe(casts, host, source),
                    describe(casts, host, target)
                ));
            }
            return Ok(false);
        }
        let object = host.read_u64(src)?;
        if object == 0 {
            return Ok(false);
        }
        let class = host.object_class(object)?;
        if !is_subclass(host, class, metadata_class(host, target)?)? {
            return Ok(false);
        }
        move_reference(casts, host, dest, src, take, steps)?;
        return Ok(true);
    }

    if source_kind.is_class() {
        return bridge_from_object(casts, host, dest, src, target, take, steps);
    }
    Ok(false)
}

fn move_reference(
    casts: &State,
    host: &mut dyn SwiftHost,
    dest: u64,
    src: u64,
    take: bool,
    steps: &mut Vec<Step>,
) -> Result<(), String> {
    let object = host.read_u64(src)?;
    steps.push(Step::Copy { dest, src, len: 8 });
    if !take {
        steps.push(Step::call(casts.stub(UNKNOWN_RETAIN)?, vec![object]));
    }
    Ok(())
}

/// Whether a value type bridges to an Objective-C class through Foundation.
/// The Foundation class a bridgeable value becomes, followed by its ancestors.
fn bridged_class_names(
    casts: &State,
    host: &dyn SwiftHost,
    metadata: u64,
) -> Result<Option<&'static [&'static [u8]]>, String> {
    Ok(if Some(metadata) == casts.standard_type("_$sSSN") {
        Some(&[b"NSString", b"NSObject"])
    } else if is_number(casts, metadata) {
        Some(&[b"NSNumber", b"NSValue", b"NSObject"])
    } else if Some(metadata) == casts.standard_type(DATA_METADATA) {
        Some(&[b"NSData", b"NSObject"])
    } else if is_array(casts, host, metadata)? {
        Some(&[b"NSArray", b"NSObject"])
    } else if is_swift_type(host, metadata, "Dictionary")? {
        Some(&[b"NSDictionary", b"NSObject"])
    } else {
        None
    })
}

fn bridgeable_value(casts: &State, host: &dyn SwiftHost, metadata: u64) -> Result<bool, String> {
    Ok(bridged_class_names(casts, host, metadata)?.is_some())
}

/// Int, Bool, and Double, which bridge to NSNumber.
fn is_number(casts: &State, metadata: u64) -> bool {
    ["_$sSiN", "_$sSbN", "_$sSdN"]
        .into_iter()
        .any(|symbol| casts.standard_type(symbol) == Some(metadata))
}

/// Converts an NSNumber's value to Bool or Double when it is exactly representable, as
/// `Bool(exactly:)` and `Double(exactly:)` do for conditional casts.
fn exact_number(value: NumberValue, to_bool: bool) -> Option<Vec<u8>> {
    let double = match value {
        NumberValue::Bool(value) => f64::from(u8::from(value)),
        NumberValue::Int(value) => {
            let double = value as f64;
            // The round trip fails for integers a Double cannot hold exactly.
            if double as i64 != value || double == 9_223_372_036_854_775_808.0 {
                return None;
            }
            double
        }
        NumberValue::Double(value) => value,
    };
    if to_bool {
        match double {
            0.0 => Some(vec![0]),
            1.0 => Some(vec![1]),
            _ => None,
        }
    } else {
        Some(double.to_le_bytes().to_vec())
    }
}

fn is_array(casts: &State, host: &dyn SwiftHost, metadata: u64) -> Result<bool, String> {
    Ok(casts.arrays.contains_key(&metadata) || is_swift_type(host, metadata, "Array")?)
}

/// Bridges an Objective-C object to String, Int, or Array through Foundation's
/// `_unconditionallyBridgeFromObjectiveC`, after checking the object's class.
#[allow(clippy::too_many_arguments)]
fn bridge_from_object(
    casts: &mut State,
    host: &mut dyn SwiftHost,
    dest: u64,
    src: u64,
    target: u64,
    take: bool,
    steps: &mut Vec<Step>,
) -> Result<bool, String> {
    let object = host.read_u64(src)?;
    if object == 0 {
        return Ok(false);
    }
    let class = host.object_class(object)?;
    let to_bool = Some(target) == casts.standard_type("_$sSbN");
    // An NSURLRequest becomes a URLRequest holding a copy of it.
    if is_module_type(host, target, "Foundation", "URLRequest").unwrap_or(false)
        && (inherits_named(host, class, b"NSURLRequest")?
            || inherits_named(host, class, b"NSMutableURLRequest")?)
    {
        let fields = host.url_request(object)?;
        let copy = host.make_url_request(&fields)?;
        host.write_u64(dest, copy)?;
        if take {
            steps.push(Step::call(casts.stub(UNKNOWN_RELEASE)?, vec![object]));
        }
        return Ok(true);
    }
    // A URL is one NSURL reference (see foundation.rs), so an NSURL becomes
    // a URL holding it.
    if is_module_type(host, target, "Foundation", "URL").unwrap_or(false)
        && host.nsurl_string(object).is_ok()
    {
        move_reference(casts, host, dest, src, take, steps)?;
        return Ok(true);
    }
    // Fixed-width integers take an NSNumber whose value they hold exactly.
    for (symbol, bytes, signed) in [("_$ss5Int64VN", 8, true), ("_$ss4Int8VN", 1, true), ("_$sSuN", 8, false)] {
        if Some(target) == casts.standard_type(symbol) && inherits_named(host, class, b"NSNumber")? {
            let value = match host.nsnumber_value(object)? {
                NumberValue::Int(value) => Some(value),
                NumberValue::Bool(value) => Some(i64::from(value)),
                NumberValue::Double(value) => (value.fract() == 0.0 && value.abs() < 9.2e18).then_some(value as i64),
            };
            let fits = value.is_some_and(|value| {
                if bytes == 8 {
                    signed || value >= 0
                } else {
                    i8::try_from(value).is_ok()
                }
            });
            let (Some(value), true) = (value, fits) else {
                return Ok(false);
            };
            host.write(dest, &value.to_le_bytes()[..bytes])?;
            if take {
                steps.push(Step::call(casts.stub(UNKNOWN_RELEASE)?, vec![object]));
            }
            return Ok(true);
        }
    }
    if (to_bool || Some(target) == casts.standard_type("_$sSdN"))
        && inherits_named(host, class, b"NSNumber")?
    {
        let Some(bytes) = exact_number(host.nsnumber_value(object)?, to_bool) else {
            return Ok(false);
        };
        host.write(dest, &bytes)?;
        if take {
            steps.push(Step::call(casts.stub(UNKNOWN_RELEASE)?, vec![object]));
        }
        return Ok(true);
    }
    let (class_name, function, args, words) = if Some(target) == casts.standard_type("_$sSSN") {
        ("NSString", STRING_FROM_NSSTRING, vec![object], 2)
    } else if Some(target) == casts.standard_type("_$sSiN") {
        ("NSNumber", INT_FROM_NSNUMBER, vec![object], 1)
    } else if Some(target) == casts.standard_type(DATA_METADATA) {
        ("NSData", DATA_FROM_NSDATA, vec![object], 2)
    } else if is_array(casts, host, target)? {
        let element = host.read_u64(target + 16)?;
        ("NSArray", ARRAY_FROM_NSARRAY, vec![object, element], 1)
    } else if is_swift_type(host, target, "Dictionary")? {
        let key = host.read_u64(target + 16)?;
        let value = host.read_u64(target + 24)?;
        (
            "NSDictionary",
            DICTIONARY_FROM_NSDICTIONARY,
            vec![object, key, value, 0],
            1,
        )
    } else {
        if Some(target) == casts.standard_type("_$sSfN")
            && inherits_named(host, class, b"NSNumber")?
        {
            return Err(format!(
                "Bridging NSNumber to '{}' is unsupported.",
                describe(casts, host, target)
            ));
        }
        return Ok(false);
    };
    if !inherits_named(host, class, class_name.as_bytes())? {
        return Ok(false);
    }
    steps.push(Step::Call {
        target: casts.stub(function)?,
        args,
        into: dest,
        store: words,
    });
    if take {
        steps.push(Step::call(casts.stub(UNKNOWN_RELEASE)?, vec![object]));
    }
    Ok(true)
}

/// Whether an `Optional<payload>` value at `value` is `none`, for payloads whose
/// representation the host knows.
fn optional_is_nil(host: &dyn SwiftHost, value: u64, payload: u64) -> Result<bool, String> {
    if is_foundation_data(host, payload)? {
        return Ok(host.read_u64(value + 8)? & DATA_NONE_TAG == DATA_NONE_TAG);
    }
    // `Optional<String>.none` is two zero words; no String has a zero object.
    if kind(host, payload)? == Kind::Struct && is_swift_type(host, payload, "String")? {
        return Ok(host.read_u64(value + 8)? == 0);
    }
    let witnesses = Witnesses::of(host, payload)?;
    if witnesses.extra_inhabitants == 0 {
        return Ok(read_u8(host, value + witnesses.size)? != 0);
    }
    Ok(host.read_u64(value + nil_word(host, payload)?)? == 0)
}

/// Offset of the word whose zero value (extra inhabitant 0) encodes `none`.
fn nil_word(host: &dyn SwiftHost, payload: u64) -> Result<u64, String> {
    let payload_kind = kind(host, payload)?;
    match payload_kind {
        kind if kind.is_class() => Ok(0),
        Kind::Existential => Ok(match existential(host, payload)?.representation {
            Existential::Opaque { .. } => BUFFER_BYTES,
            Existential::Class | Existential::Error => 0,
        }),
        _ => Err(format!(
            "Swift casts of Optional with a payload of kind {payload_kind:?} at {payload:#x} are unsupported."
        )),
    }
}

/// `Optional<Data>.none` sets the top nibble of `Data`'s second word, which no
/// `Data._Representation` case uses.
const DATA_NONE_TAG: u64 = 0xf << 60;

/// Whether `metadata` is `Foundation.Data`.
fn is_foundation_data(host: &dyn SwiftHost, metadata: u64) -> Result<bool, String> {
    if kind(host, metadata)? != Kind::Struct {
        return Ok(false);
    }
    let Some(descriptor) = descriptor(host, metadata)?.filter(|&descriptor| descriptor != 0)
    else {
        return Ok(false);
    };
    if context_name(host, descriptor)? != "Data" {
        return Ok(false);
    }
    let parent = indirectable(host, descriptor + 4)?;
    Ok(parent != 0
        && read_u32(host, parent)? & 0x1f == CONTEXT_MODULE
        && context_name(host, parent)? == "Foundation")
}

fn store_nil(host: &mut dyn SwiftHost, dest: u64, payload: u64) -> Result<(), String> {
    if is_foundation_data(host, payload)? {
        host.write_u64(dest, 0)?;
        return host.write_u64(dest + 8, DATA_NONE_TAG);
    }
    let witnesses = Witnesses::of(host, payload)?;
    if witnesses.extra_inhabitants == 0 {
        host.write(dest, &vec![0; witnesses.size as usize])?;
        return host.write(dest + witnesses.size, &[1]);
    }
    let word = nil_word(host, payload)?;
    host.write(dest, &vec![0; witnesses.size as usize])?;
    host.write_u64(dest + word, 0)
}

impl State {
    fn standard_type(&self, symbol: &str) -> Option<u64> {
        self.standard.get(symbol).copied()
    }
}

// Dynamic types and errors.

fn get_dynamic_type(casts: &mut State, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [value, metadata] = [call.x[0], call.x[1]];
    call.x[0] = dynamic_type(casts, call.host, value, metadata)?;
    Ok(Outcome::Return)
}

fn dynamic_type(
    casts: &mut State,
    host: &mut dyn SwiftHost,
    value: u64,
    metadata: u64,
) -> Result<u64, String> {
    match kind(host, metadata)? {
        kind if kind.is_class() => {
            let object = host.read_u64(value)?;
            object_type(casts, host, object)
        }
        Kind::Existential => {
            let opened = open_existential(casts, host, value, metadata)?;
            dynamic_type(casts, host, opened.value, opened.metadata)
        }
        Kind::ExistentialMetatype => {
            Err("swift_getDynamicType of an existential metatype is unsupported.".into())
        }
        _ => Ok(metadata),
    }
}

fn get_error_value(casts: &mut State, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [error, _scratch, out] = [call.x[0], call.x[1], call.x[2]];
    let host = &mut *call.host;
    if error == 0 {
        return Err("swift_getErrorValue received a null error.".into());
    }
    let class = host.object_class(error)?;
    if class != casts.swift_error_class {
        return Err(format!(
            "swift_getErrorValue of an Objective-C error ({}) is unsupported.",
            String::from_utf8_lossy(&host.class_name(class).unwrap_or_default())
        ));
    }
    let metadata = host.read_u64(error + SWIFT_ERROR_TYPE)?;
    let conformance = host.read_u64(error + SWIFT_ERROR_CONFORMANCE)?;
    let align_mask = Witnesses::of(host, metadata)?.align_mask();
    let value = error + ((SWIFT_ERROR_HEADER + align_mask) & !align_mask);
    host.write_u64(out, value)?;
    host.write_u64(out + 8, metadata)?;
    host.write_u64(out + 16, conformance)?;
    Ok(Outcome::Return)
}

fn error_code(casts: &mut State, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [value, metadata] = [call.x[20], call.x[0]];
    if kind(call.host, metadata)? != Kind::Enum {
        call.x[0] = 1;
        return Ok(Outcome::Return);
    }
    let get_tag = Witnesses::of(call.host, metadata)?.function(call.host, VWT_GET_ENUM_TAG)?;
    run(
        casts,
        call,
        vec![Step::call(get_tag, vec![value, metadata])],
        Finish::U32Result,
    )
}

fn static_string(
    host: &dyn SwiftHost,
    start: u64,
    count: u64,
    flags: u8,
) -> Result<String, String> {
    if flags & 1 != 0 {
        // A single Unicode scalar stored in place of the pointer.
        return char::from_u32(start as u32)
            .map(String::from)
            .ok_or_else(|| "Invalid Unicode scalar in a Swift StaticString.".into());
    }
    let count = usize::try_from(count)
        .ok()
        .filter(|count| *count <= 1 << 20)
        .ok_or("Swift StaticString exceeds the size budget.")?;
    if count == 0 {
        return Ok(String::new());
    }
    let bytes = host
        .read(start, count)
        .ok_or_else(|| format!("Swift StaticString outside mapped memory at {start:#x}."))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// `_assertionFailure(_:_:file:line:flags:)`: three StaticStrings (pointer, count,
/// flags byte) fill x0–x7 and the file's flags byte, line, and flags go on the stack.
fn assertion_failure(call: &mut SwiftCall<'_>) -> String {
    let host = &*call.host;
    let decode = || -> Result<String, String> {
        let prefix = static_string(host, call.x[0], call.x[1], call.x[2] as u8)?;
        let message = static_string(host, call.x[3], call.x[4], call.x[5] as u8)?;
        let file = static_string(host, call.x[6], call.x[7], read_u8(host, call.sp)?)?;
        let line = host.read_u64(call.sp + 8)?;
        let separator = if message.is_empty() { "" } else { ": " };
        Ok(format!(
            "{prefix}{separator}{message}: file {file}, line {line}"
        ))
    };
    decode().unwrap_or_else(|error| format!("Swift assertion failure (undecodable: {error})"))
}

// Bridging.

/// `_forceBridgeFromObjectiveC(_:_:)`: x0 the object (borrowed), x1 the target
/// metatype, x2 the target type, x8 the result. Casts the object as `AnyObject` to
/// the target, as `as!` does. The `AnyObject` source cell stays allocated, since the
/// cast's steps may read it after this returns.
fn force_bridge_from_objc(casts: &mut State, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [object, target, dest] = [call.x[0], call.x[2], call.x[8]];
    let source = casts.any_object;
    let cell = call.host.alloc(8)?;
    call.host.write_u64(cell, object)?;
    let mut steps = Vec::new();
    if !cast(casts, call.host, dest, cell, source, target, false, &mut steps)? {
        let actual = object_type(casts, call.host, object).unwrap_or(source);
        return Err(format!(
            "Could not cast value of type '{}' ({actual:#x}) to '{}' ({target:#x}).",
            describe(casts, call.host, actual),
            describe(casts, call.host, target)
        ));
    }
    run(casts, call, steps, Finish::Value(0))
}

fn bridge_any_object_to_any(
    casts: &mut State,
    call: &mut SwiftCall<'_>,
) -> Result<Outcome, String> {
    let [object, result] = [call.x[0], call.x[8]];
    let host = &mut *call.host;
    host.write(result, &[0; 32])?;
    if object == 0 {
        // `nil as Any` holds an `Optional<AnyObject>.none`.
        let metadata = optional_metadata(casts, host, casts.any_object)?;
        host.write_u64(result + BUFFER_BYTES, metadata)?;
        return Ok(Outcome::Return);
    }
    let metadata = object_type(casts, host, object)?;
    host.write_u64(result, object)?;
    host.write_u64(result + BUFFER_BYTES, metadata)?;
    // The argument is borrowed; the Any owns a new reference.
    run(
        casts,
        call,
        vec![Step::call(casts.stub(UNKNOWN_RETAIN)?, vec![object])],
        Finish::Value(object),
    )
}

fn bridge_anything(casts: &mut State, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [value, metadata] = [call.x[0], call.x[1]];
    let mut steps = Vec::new();
    if super::trace_swift() {
        eprintln!(
            "[swift] bridge {} words {:x?}",
            describe(casts, call.host, metadata),
            (0..5).map(|i| call.host.read_u64(value + 8 * i).unwrap_or(0)).collect::<Vec<_>>()
        );
    }
    match bridge_value(casts, call.host, value, metadata, 0, &mut steps)? {
        Some(object) => run(casts, call, steps, Finish::Value(object)),
        None => run(casts, call, steps, Finish::Result),
    }
}

/// Plans bridging one Swift value to an Objective-C object, as
/// `_bridgeAnythingToObjectiveC` does. Returns the object when it is known now;
/// otherwise the last step is a Foundation call whose result is stored at `into`
/// (or left in x0 when `into` is 0).
fn bridge_value(
    casts: &mut State,
    host: &mut dyn SwiftHost,
    mut value: u64,
    mut metadata: u64,
    into: u64,
    steps: &mut Vec<Step>,
) -> Result<Option<u64>, String> {
    for _ in 0..64 {
        // An `AnyHashable`, such as an `[AnyHashable: Any]` key, bridges its base.
        if metadata == casts.any_hashable && metadata != 0 {
            let (base, base_type, _) = stdlib::open_any_hashable(host, value)?;
            [value, metadata] = [base, base_type];
            continue;
        }
        let value_kind = kind(host, metadata)?;
        if value_kind.is_class() {
            let object = host.read_u64(value)?;
            steps.push(Step::call(casts.stub(UNKNOWN_RETAIN)?, vec![object]));
            return Ok(Some(object));
        }
        match value_kind {
            Kind::Existential => {
                let opened = open_existential(casts, host, value, metadata)?;
                [value, metadata] = [opened.value, opened.metadata];
                continue;
            }
            Kind::Optional => {
                let payload = host.read_u64(metadata + 16)?;
                if optional_is_nil(host, value, payload)? {
                    // nil crosses into Objective-C as NSNull.
                    return host.nsnull().map(Some);
                }
                metadata = payload;
                continue;
            }
            _ => {}
        }
        // `AnyHashable` bridges as its base value.
        if metadata == casts.any_hashable && metadata != 0 {
            let (base, base_type, _) = stdlib::open_any_hashable(host, value)?;
            [value, metadata] = [base, base_type];
            continue;
        }
        let (function, args) = if Some(metadata) == casts.standard_type("_$sSSN") {
            (
                STRING_TO_NSSTRING,
                vec![host.read_u64(value)?, host.read_u64(value + 8)?],
            )
        } else if Some(metadata) == casts.standard_type("_$sSiN") {
            (INT_TO_NSNUMBER, vec![host.read_u64(value)?])
        } else if Some(metadata) == casts.standard_type(DATA_METADATA) {
            (
                DATA_TO_NSDATA,
                vec![host.read_u64(value)?, host.read_u64(value + 8)?],
            )
        } else if Some(metadata) == casts.standard_type("_$ss5Int64VN")
            || Some(metadata) == casts.standard_type("_$sSuN")
        {
            // Int64 and UInt bridge to NSNumber as Int does.
            let number = host.read_u64(value)? as i64;
            return host.make_nsnumber(NumberValue::Int(number)).map(Some);
        } else if Some(metadata) == casts.standard_type("_$sSbN") {
            let flag = read_u8(host, value)? & 1 != 0;
            return host.make_nsnumber(NumberValue::Bool(flag)).map(Some);
        } else if Some(metadata) == casts.standard_type("_$sSdN") {
            let number = f64::from_bits(host.read_u64(value)?);
            return host.make_nsnumber(NumberValue::Double(number)).map(Some);
        } else if is_swift_type(host, metadata, "Dictionary")? {
            return bridge_dictionary(casts, host, value, metadata, into, steps);
        } else if is_array(casts, host, metadata)? {
            (
                ARRAY_TO_NSARRAY,
                vec![host.read_u64(value)?, host.read_u64(metadata + 16)?],
            )
        } else if is_object_newtype(host, metadata)?
            || is_module_type(host, metadata, "Foundation", "URL")?
        {
            // `_SwiftNewtypeWrapper._bridgeToObjectiveC()` returns the raw value,
            // and a URL its NSURL.
            let object = host.read_u64(value)?;
            steps.push(Step::call(casts.stub(UNKNOWN_RETAIN)?, vec![object]));
            return Ok(Some(object));
        } else {
            // Values without a Foundation counterpart travel in a __SwiftValue box.
            if super::trace_swift() {
                eprintln!("[swift] box {} in __SwiftValue", describe(casts, host, metadata));
            }
            let witnesses = Witnesses::of(host, metadata)?;
            let size = usize::try_from(witnesses.size.max(1))
                .map_err(|_| "Swift value is too large to box.")?;
            let storage = host.alloc(size)?;
            let object = host.make_swift_value(metadata, storage)?;
            let copy = witnesses.function(host, VWT_INIT_COPY)?;
            steps.push(Step::call(copy, vec![storage, value, metadata]));
            return Ok(Some(object));
        };
        steps.push(Step::Call {
            target: casts.stub(function)?,
            args,
            into,
            store: usize::from(into != 0),
        });
        return Ok(None);
    }
    Err("Swift value nests too many existentials to bridge.".into())
}

/// Whether `metadata` is a `swift_newtype` wrapper the Clang importer made for an
/// Objective-C object typedef, such as `UIApplication.OpenExternalURLOptionsKey`
/// around `NSString`: an imported (`__C`) struct holding one reference.
pub(super) fn is_object_newtype(host: &dyn SwiftHost, metadata: u64) -> Result<bool, String> {
    if kind(host, metadata)? != Kind::Struct {
        return Ok(false);
    }
    let witnesses = Witnesses::of(host, metadata)?;
    if witnesses.size != 8 || witnesses.flags & VW_NON_POD == 0 {
        return Ok(false);
    }
    let descriptor = host.read_u64(metadata + 8)?;
    let module = indirectable(host, descriptor + 4)?;
    Ok(module != 0
        && read_u32(host, module)? & 0x1f == CONTEXT_MODULE
        && context_name(host, module)? == "__C")
    }

/// Plans bridging a `Dictionary` to an NSDictionary: each key and value is bridged into
/// a slot, then the Foundation group builds the dictionary from the slots.
fn bridge_dictionary(
    casts: &mut State,
    host: &mut dyn SwiftHost,
    value: u64,
    metadata: u64,
    into: u64,
    steps: &mut Vec<Step>,
) -> Result<Option<u64>, String> {
    let key_type = host.read_u64(metadata + 16)?;
    let value_type = host.read_u64(metadata + 24)?;
    let entries = super::hashed::entries(host, host.read_u64(value)?, key_type, value_type)?;
    let count = entries.len() as u64;
    let keys = host.alloc((8 * entries.len()).max(8))?;
    let values = host.alloc((8 * entries.len()).max(8))?;
    for (index, (key, item)) in entries.into_iter().enumerate() {
        for (slots, address, element) in [(keys, key, key_type), (values, item, value_type)] {
            let slot = slots + 8 * index as u64;
            if let Some(object) = bridge_value(casts, host, address, element, slot, steps)? {
                host.write_u64(slot, object)?;
            }
        }
    }
    steps.push(Step::Call {
        target: casts.stub(MAKE_NSDICTIONARY)?,
        args: vec![keys, values, count],
        into,
        store: usize::from(into != 0),
    });
    Ok(None)
}

/// `Array._bridgeToObjectiveC()`: bridges each element, then builds an NSArray.
fn bridge_array(casts: &mut State, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [buffer, element] = [call.x[0], call.x[1]];
    let host = &mut *call.host;
    let count = host.read_u64(buffer + 16)?;
    if count > 1 << 20 {
        return Err("Swift array is too large to bridge.".into());
    }
    let stride = host.read_u64(Witnesses::of(host, element)?.table + 72)?;
    let slots = host.alloc((count as usize * 8).max(8))?;
    let mut steps = Vec::new();
    for index in 0..count {
        let value = buffer + 32 + index * stride;
        let slot = slots + index * 8;
        if let Some(object) = bridge_value(casts, host, value, element, slot, &mut steps)? {
            host.write_u64(slot, object)?;
        }
    }
    run(casts, call, steps, Finish::NsArray { slots, count })
}

// Value witnesses for Any (a 32-byte opaque existential) and for opaque
// existentials of Swift protocols, whose witness tables follow and copy as is.

/// Size of an opaque existential: 32 bytes for `Any`, plus 8 per witness table.
fn opaque_existential_size(host: &dyn SwiftHost, metadata: u64) -> Result<u64, String> {
    if metadata == 0 {
        return Ok(BUFFER_BYTES + 8);
    }
    Ok(Witnesses::of(host, metadata)?.size.max(BUFFER_BYTES + 8))
}

fn any_witness(casts: &mut State, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let name = call.name;
    let x = *call.x;
    let host = &mut *call.host;
    match name {
        "__ycode_swift_any_destroy" => {
            let value = x[0];
            let inner = host.read_u64(value + BUFFER_BYTES)?;
            let witnesses = Witnesses::of(host, inner)?;
            let step = if witnesses.inline() {
                Step::call(witnesses.function(host, VWT_DESTROY)?, vec![value, inner])
            } else {
                Step::call(casts.stub(SWIFT_RELEASE)?, vec![host.read_u64(value)?])
            };
            run(casts, call, vec![step], Finish::Value(0))
        }
        "__ycode_swift_any_initializeWithCopy" => {
            let [dest, src, metadata] = [x[0], x[1], x[2]];
            let size = opaque_existential_size(host, metadata)?;
            copy(host, dest + BUFFER_BYTES, src + BUFFER_BYTES, size - BUFFER_BYTES)?;
            let inner = host.read_u64(src + BUFFER_BYTES)?;
            let witnesses = Witnesses::of(host, inner)?;
            let step = if witnesses.inline() {
                Step::call(
                    witnesses.function(host, VWT_INIT_COPY)?,
                    vec![dest, src, inner],
                )
            } else {
                let boxed = host.read_u64(src)?;
                host.write_u64(dest, boxed)?;
                Step::call(casts.stub(SWIFT_RETAIN)?, vec![boxed])
            };
            run(casts, call, vec![step], Finish::Value(dest))
        }
        "__ycode_swift_any_initializeBufferWithCopyOfBuffer" => {
            // Any does not fit a buffer, so buffers hold a shared box.
            let [dest, src] = [x[0], x[1]];
            let boxed = host.read_u64(src)?;
            host.write_u64(dest, boxed)?;
            let retain = casts.stub(SWIFT_RETAIN)?;
            run(
                casts,
                call,
                vec![Step::call(retain, vec![boxed])],
                Finish::Value(boxed + BOX_HEADER),
            )
        }
        "__ycode_swift_any_assignWithCopy" => {
            let [dest, src, metadata] = [x[0], x[1], x[2]];
            if dest == src {
                call.x[0] = dest;
                return Ok(Outcome::Return);
            }
            let steps = vec![
                Step::call(casts.stub(ANY_WITNESSES[1])?, vec![dest, metadata]),
                Step::call(casts.stub(ANY_WITNESSES[2])?, vec![dest, src, metadata]),
            ];
            run(casts, call, steps, Finish::Value(dest))
        }
        "__ycode_swift_any_initializeWithTake" => {
            let size = opaque_existential_size(host, x[2])?;
            copy(host, x[0], x[1], size)?;
            call.x[0] = x[0];
            Ok(Outcome::Return)
        }
        "__ycode_swift_any_assignWithTake" => {
            let [dest, src, metadata] = [x[0], x[1], x[2]];
            let len = opaque_existential_size(host, metadata)?;
            let steps = vec![
                Step::call(casts.stub(ANY_WITNESSES[1])?, vec![dest, metadata]),
                Step::Copy { dest, src, len },
            ];
            run(casts, call, steps, Finish::Value(dest))
        }
        "__ycode_swift_any_getEnumTagSinglePayload" => {
            call.x[0] = pointer_tag(host, x[0] + BUFFER_BYTES, x[1])?;
            Ok(Outcome::Return)
        }
        "__ycode_swift_any_storeEnumTagSinglePayload" => {
            store_pointer_tag(host, x[0] + BUFFER_BYTES, x[1], x[2])?;
            Ok(Outcome::Return)
        }
        _ => unreachable!(),
    }
}

/// `getEnumTagSinglePayload` for a pointer's extra inhabitants: values below the
/// inhabitant count are invalid pointers that encode empty cases.
fn pointer_tag(host: &dyn SwiftHost, word: u64, empty_cases: u64) -> Result<u64, String> {
    let empty_cases = empty_cases & 0xffff_ffff;
    if empty_cases > u64::from(POINTER_EXTRA_INHABITANTS) {
        return Err(
            "Swift enums with more empty cases than pointer extra inhabitants are unsupported."
                .into(),
        );
    }
    let value = host.read_u64(word)?;
    Ok(if value < empty_cases { value + 1 } else { 0 })
}

fn store_pointer_tag(
    host: &mut dyn SwiftHost,
    word: u64,
    tag: u64,
    empty_cases: u64,
) -> Result<(), String> {
    let [tag, empty_cases] = [tag & 0xffff_ffff, empty_cases & 0xffff_ffff];
    if empty_cases > u64::from(POINTER_EXTRA_INHABITANTS) {
        return Err(
            "Swift enums with more empty cases than pointer extra inhabitants are unsupported."
                .into(),
        );
    }
    if tag == 0 {
        return Ok(());
    }
    host.write_u64(word, tag - 1)
}

// Value witnesses for AnyObject and Objective-C class wrappers (one reference).

fn object_witness(casts: &mut State, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let name = call.name;
    let x = *call.x;
    let host = &mut *call.host;
    let retain = casts.stub(UNKNOWN_RETAIN)?;
    let release = casts.stub(UNKNOWN_RELEASE)?;
    // A class existential's witness tables follow the reference and copy as is.
    let tables = match name {
        "__ycode_swift_object_destroy"
        | "__ycode_swift_object_getEnumTagSinglePayload"
        | "__ycode_swift_object_storeEnumTagSinglePayload" => 0,
        _ if x[2] == 0 => 0,
        _ => Witnesses::of(host, x[2]).map_or(0, |witnesses| witnesses.size.saturating_sub(8)),
    };
    if tables > 0 {
        copy(host, x[0] + 8, x[1] + 8, tables)?;
    }
    match name {
        "__ycode_swift_object_destroy" => {
            let object = host.read_u64(x[0])?;
            run(
                casts,
                call,
                vec![Step::call(release, vec![object])],
                Finish::Value(0),
            )
        }
        "__ycode_swift_object_initializeWithCopy"
        | "__ycode_swift_object_initializeBufferWithCopyOfBuffer" => {
            let object = host.read_u64(x[1])?;
            host.write_u64(x[0], object)?;
            run(
                casts,
                call,
                vec![Step::call(retain, vec![object])],
                Finish::Value(x[0]),
            )
        }
        "__ycode_swift_object_assignWithCopy" => {
            let [old, new] = [host.read_u64(x[0])?, host.read_u64(x[1])?];
            host.write_u64(x[0], new)?;
            let steps = vec![
                Step::call(retain, vec![new]),
                Step::call(release, vec![old]),
            ];
            run(casts, call, steps, Finish::Value(x[0]))
        }
        "__ycode_swift_object_initializeWithTake" => {
            copy(host, x[0], x[1], 8)?;
            call.x[0] = x[0];
            Ok(Outcome::Return)
        }
        "__ycode_swift_object_assignWithTake" => {
            let old = host.read_u64(x[0])?;
            copy(host, x[0], x[1], 8)?;
            run(
                casts,
                call,
                vec![Step::call(release, vec![old])],
                Finish::Value(x[0]),
            )
        }
        "__ycode_swift_object_getEnumTagSinglePayload" => {
            call.x[0] = pointer_tag(host, x[0], x[1])?;
            Ok(Outcome::Return)
        }
        "__ycode_swift_object_storeEnumTagSinglePayload" => {
            store_pointer_tag(host, x[0], x[1], x[2])?;
            Ok(Outcome::Return)
        }
        _ => unreachable!(),
    }
}

// Value witnesses for Optional<Payload>.

const OPTIONAL_DESTROY: u64 = 0;
const OPTIONAL_INIT_COPY: u64 = 1;
const OPTIONAL_INIT_TAKE: u64 = 2;
const OPTIONAL_GET_ENUM_TAG: u64 = 3;
const OPTIONAL_INJECT_NONE: u64 = 4;

fn optional_witness(casts: &mut State, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let name = call.name;
    let x = *call.x;
    let host = &mut *call.host;
    // `self` is the last argument.
    let (operation, a, b, metadata) = match name {
        "__ycode_swift_optional_destroy" => (OPTIONAL_DESTROY, x[0], 0, x[1]),
        "__ycode_swift_optional_initializeWithCopy" => (OPTIONAL_INIT_COPY, x[0], x[1], x[2]),
        "__ycode_swift_optional_initializeWithTake" => (OPTIONAL_INIT_TAKE, x[0], x[1], x[2]),
        "__ycode_swift_optional_getEnumTag" => (OPTIONAL_GET_ENUM_TAG, x[0], 0, x[1]),
        "__ycode_swift_optional_initializeBufferWithCopyOfBuffer" => {
            let [dest, src, metadata] = [x[0], x[1], x[2]];
            let witnesses = Witnesses::of(host, metadata)?;
            if witnesses.inline() {
                (OPTIONAL_INIT_COPY, dest, src, metadata)
            } else {
                let boxed = host.read_u64(src)?;
                host.write_u64(dest, boxed)?;
                let retain = casts.stub(SWIFT_RETAIN)?;
                let value = boxed + witnesses.box_offset();
                return run(
                    casts,
                    call,
                    vec![Step::call(retain, vec![boxed])],
                    Finish::Value(value),
                );
            }
        }
        "__ycode_swift_optional_assignWithCopy" | "__ycode_swift_optional_assignWithTake" => {
            let [dest, src, metadata] = [x[0], x[1], x[2]];
            if dest == src {
                call.x[0] = dest;
                return Ok(Outcome::Return);
            }
            let initialize = if name.ends_with("Copy") {
                OPTIONAL_WITNESSES[2]
            } else {
                OPTIONAL_WITNESSES[4]
            };
            let steps = vec![
                Step::call(casts.stub(OPTIONAL_WITNESSES[1])?, vec![dest, metadata]),
                Step::call(casts.stub(initialize)?, vec![dest, src, metadata]),
            ];
            return run(casts, call, steps, Finish::Value(dest));
        }
        "__ycode_swift_optional_getEnumTagSinglePayload"
        | "__ycode_swift_optional_storeEnumTagSinglePayload" => {
            let store = name.contains("store");
            let metadata = if store { x[3] } else { x[2] };
            let payload = host.read_u64(metadata + 16)?;
            let witnesses = Witnesses::of(host, payload)?;
            let empty_cases = (if store { x[2] } else { x[1] }) & 0xffff_ffff;
            let own = u64::from(witnesses.extra_inhabitants.saturating_sub(1));
            if empty_cases > own {
                return Err(
                    "Swift enums wrapping Optional beyond its extra inhabitants are unsupported."
                        .into(),
                );
            }
            if empty_cases == 0 {
                call.x[0] = 0;
                return Ok(Outcome::Return);
            }
            // Optional's own empty cases are the payload's inhabitants after `none`.
            if store {
                let tag = x[1] & 0xffff_ffff;
                if tag == 0 {
                    return Ok(Outcome::Return);
                }
                let function = witnesses.function(host, VWT_STORE_TAG)?;
                let step = Step::call(function, vec![x[0], tag + 1, empty_cases + 1, payload]);
                return run(casts, call, vec![step], Finish::Value(0));
            }
            let function = witnesses.function(host, VWT_GET_TAG)?;
            return Ok(Outcome::Call {
                target: function,
                args: vec![x[0], empty_cases + 1, payload],
                context: None,
                resume: resume_optional_extra_tag,
                data: Vec::new(),
            });
        }
        "__ycode_swift_optional_destructiveProjectEnumData" => return Ok(Outcome::Return),
        "__ycode_swift_optional_destructiveInjectEnumTag" => {
            let [value, tag, metadata] = [x[0], x[1] & 0xffff_ffff, x[2]];
            let payload = host.read_u64(metadata + 16)?;
            let witnesses = Witnesses::of(host, payload)?;
            if witnesses.extra_inhabitants == 0 {
                if tag != 0 {
                    host.write(value, &vec![0; witnesses.size as usize])?;
                }
                host.write(value + witnesses.size, &[u8::from(tag != 0)])?;
                return Ok(Outcome::Return);
            }
            if tag == 0 {
                return Ok(Outcome::Return);
            }
            (OPTIONAL_INJECT_NONE, value, 0, metadata)
        }
        _ => unreachable!(),
    };
    let payload = host.read_u64(metadata + 16)?;
    let witnesses = Witnesses::of(host, payload)?;
    if operation == OPTIONAL_INIT_TAKE && witnesses.bitwise_takable() {
        let size = Witnesses::of(host, metadata)?.size;
        copy(host, a, b, size)?;
        call.x[0] = a;
        return Ok(Outcome::Return);
    }
    if operation == OPTIONAL_INJECT_NONE {
        let function = witnesses.function(host, VWT_STORE_TAG)?;
        return run(
            casts,
            call,
            vec![Step::call(function, vec![a, 1, 1, payload])],
            Finish::Value(0),
        );
    }
    let tagged = if operation == OPTIONAL_DESTROY || operation == OPTIONAL_GET_ENUM_TAG {
        a
    } else {
        b
    };
    let data = vec![operation, a, b, metadata];
    if witnesses.extra_inhabitants == 0 {
        let none = read_u8(host, tagged + witnesses.size)? != 0;
        return optional_continue(casts, call, &data, none);
    }
    Ok(Outcome::Call {
        target: witnesses.function(host, VWT_GET_TAG)?,
        args: vec![tagged, 1, payload],
        context: None,
        resume: resume_optional_tag,
        data,
    })
}

fn resume_optional_extra_tag(
    _: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    _: &[u64],
) -> Result<Outcome, String> {
    let tag = call.x[0] & 0xffff_ffff;
    // Payload tag 1 is `none`, a valid Optional; later tags are Optional's empty cases.
    call.x[0] = tag.saturating_sub(1);
    Ok(Outcome::Return)
}

fn resume_optional_tag(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let none = call.x[0] & 0xffff_ffff != 0;
    optional_continue(&mut state.casts, call, data, none)
}

fn optional_continue(
    casts: &mut State,
    call: &mut SwiftCall<'_>,
    data: &[u64],
    none: bool,
) -> Result<Outcome, String> {
    let [operation, a, b, metadata] = [data[0], data[1], data[2], data[3]];
    let host = &mut *call.host;
    let payload = host.read_u64(metadata + 16)?;
    let witnesses = Witnesses::of(host, payload)?;
    match operation {
        OPTIONAL_GET_ENUM_TAG => {
            call.x[0] = u64::from(none);
            Ok(Outcome::Return)
        }
        OPTIONAL_DESTROY if none => Ok(Outcome::Return),
        OPTIONAL_DESTROY => {
            let destroy = witnesses.function(host, VWT_DESTROY)?;
            run(
                casts,
                call,
                vec![Step::call(destroy, vec![a, payload])],
                Finish::Value(0),
            )
        }
        _ if none => {
            let size = Witnesses::of(host, metadata)?.size;
            copy(host, a, b, size)?;
            call.x[0] = a;
            Ok(Outcome::Return)
        }
        _ => {
            if witnesses.extra_inhabitants == 0 {
                host.write(a + witnesses.size, &[0])?;
            }
            let offset = if operation == OPTIONAL_INIT_COPY {
                VWT_INIT_COPY
            } else {
                VWT_INIT_TAKE
            };
            let function = witnesses.function(host, offset)?;
            run(
                casts,
                call,
                vec![Step::call(function, vec![a, b, payload])],
                Finish::Value(a),
            )
        }
    }
}

// Tuples.

/// Tuple metadata (TargetTupleTypeMetadata): kind, element count, labels, then each
/// element's metadata and offset. Created once per element list and labels.
pub fn tuple_metadata(
    casts: &mut State,
    host: &mut dyn SwiftHost,
    elements: &[u64],
    labels: Option<&[u8]>,
) -> Result<u64, String> {
    let key = (elements.to_vec(), labels.map(<[u8]>::to_vec));
    if let Some(&metadata) = casts.tuples.get(&key) {
        return Ok(metadata);
    }
    if elements.len() > 64 {
        return Err("Swift tuples with more than 64 elements are unsupported.".into());
    }
    let mut offset = 0;
    let mut align_mask = 0;
    let mut flags = 0;
    let mut extra_inhabitants = 0;
    let mut offsets = Vec::with_capacity(elements.len());
    for &element in elements {
        let witnesses = Witnesses::of(host, element)?;
        let mask = witnesses.align_mask();
        offset = (offset + mask) & !mask;
        offsets.push(offset);
        offset += witnesses.size;
        align_mask = align_mask.max(mask);
        flags |= witnesses.flags & (VW_NON_POD | VW_NON_BITWISE_TAKABLE);
        // The element with the most extra inhabitants provides the tuple's.
        extra_inhabitants = extra_inhabitants.max(witnesses.extra_inhabitants);
    }
    let size = offset;
    let stride = ((size + align_mask) & !align_mask).max(1);
    flags |= align_mask as u32;
    if size > BUFFER_BYTES || align_mask > 7 || flags & VW_NON_BITWISE_TAKABLE != 0 {
        flags |= VW_NON_INLINE;
    }
    let table = host.alloc(VWT_BYTES)?;
    for (index, name) in TUPLE_WITNESSES.iter().enumerate() {
        host.write_u64(table + 8 * index as u64, casts.stub(name)?)?;
    }
    host.write_u64(table + VWT_SIZE, size)?;
    host.write_u64(table + VWT_STRIDE, stride)?;
    host.write(table + VWT_FLAGS, &flags.to_le_bytes())?;
    host.write(
        table + VWT_EXTRA_INHABITANTS,
        &extra_inhabitants.to_le_bytes(),
    )?;
    let label_text = match labels {
        Some(labels) => {
            let address = host.alloc(labels.len() + 1)?;
            host.write(address, labels)?;
            address
        }
        None => 0,
    };
    let block = host.alloc(32 + 16 * elements.len())?;
    let metadata = block + 8;
    host.write_u64(block, table)?;
    host.write_u64(metadata, KIND_TUPLE)?;
    host.write_u64(metadata + 8, elements.len() as u64)?;
    host.write_u64(metadata + 16, label_text)?;
    for (index, (&element, &offset)) in elements.iter().zip(&offsets).enumerate() {
        let entry = metadata + 24 + 16 * index as u64;
        host.write_u64(entry, element)?;
        host.write_u64(entry + 8, offset)?;
    }
    casts.tuples.insert(key, metadata);
    Ok(metadata)
}

/// The (metadata, offset) of each element of tuple metadata.
fn tuple_elements(host: &dyn SwiftHost, metadata: u64) -> Result<Vec<(u64, u64)>, String> {
    let count = host.read_u64(metadata + 8)?;
    if count > 64 {
        return Err(format!("Swift tuple metadata at {metadata:#x} is corrupt."));
    }
    (0..count)
        .map(|index| {
            let entry = metadata + 24 + 16 * index;
            Ok((host.read_u64(entry)?, host.read_u64(entry + 8)?))
        })
        .collect()
}

/// Value witnesses of tuples: each element's witness at its offset. Enum tags use the
/// element with the most extra inhabitants, or a tag byte after the tuple.
fn tuple_witness(casts: &mut State, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let name = call.name;
    let x = *call.x;
    let host = &mut *call.host;
    let index = TUPLE_WITNESSES
        .iter()
        .position(|witness| *witness == name)
        .ok_or("Unknown tuple value witness.")?;
    // The tuple's own metadata is the last argument.
    let metadata = match index {
        1 => x[1],
        7 => x[3],
        _ => x[2],
    };
    let elements = tuple_elements(host, metadata)?;
    let witnesses = Witnesses::of(host, metadata)?;
    match index {
        0 if !witnesses.inline() => {
            Err("Copying a tuple that does not fit an existential buffer is unsupported.".into())
        }
        // initializeBufferWithCopyOfBuffer, destroy, and the copy and take witnesses.
        0..=5 => {
            let (dest, src) = (x[0], x[1]);
            let offset = match index {
                0 | 2 => VWT_INIT_COPY,
                1 => VWT_DESTROY,
                3 => VWT_ASSIGN_COPY,
                4 => VWT_INIT_TAKE,
                _ => VWT_ASSIGN_TAKE,
            };
            let mut steps = Vec::new();
            for (element, at) in elements {
                let function = Witnesses::of(host, element)?.function(host, offset)?;
                let args = if index == 1 {
                    vec![dest + at, element]
                } else {
                    vec![dest + at, src + at, element]
                };
                steps.push(Step::call(function, args));
            }
            run(casts, call, steps, Finish::Value(dest))
        }
        // getEnumTagSinglePayload(value, emptyCases) and
        // storeEnumTagSinglePayload(value, whichCase, emptyCases).
        _ => {
            let empty_cases = if index == 6 { x[1] } else { x[2] } & 0xffff_ffff;
            let mut provider = None;
            for &(element, at) in &elements {
                let element_witnesses = Witnesses::of(host, element)?;
                // The first element with the most extra inhabitants wins.
                if element_witnesses.extra_inhabitants
                    > provider.map_or(0, |(w, _, _): (Witnesses, u64, u64)| w.extra_inhabitants)
                {
                    provider = Some((element_witnesses, element, at));
                }
            }
            let Some((element, element_metadata, at)) = provider
                .filter(|(element, ..)| empty_cases <= u64::from(element.extra_inhabitants))
            else {
                // One tag byte after the payload: 0 for the payload, then the case.
                if empty_cases > 255 {
                    return Err(
                        "Tuples with more than 255 empty enum cases are unsupported.".into(),
                    );
                }
                if index == 6 {
                    call.x[0] = u64::from(read_u8(host, x[0] + witnesses.size)?);
                } else {
                    host.write(x[0] + witnesses.size, &[x[1] as u8])?;
                }
                return Ok(Outcome::Return);
            };
            let (offset, args) = if index == 6 {
                (VWT_GET_TAG, vec![x[0] + at, x[1], element_metadata])
            } else {
                (VWT_STORE_TAG, vec![x[0] + at, x[1], x[2], element_metadata])
            };
            let function = element.function(host, offset)?;
            let finish = if index == 6 {
                Finish::U32Result
            } else {
                Finish::Value(0)
            };
            run(casts, call, vec![Step::call(function, args)], finish)
        }
    }
}

// Never.

/// `Never`: an enum without cases, so no value ever exists. Generic code still needs
/// its metadata and its `Error` conformance, for example as the error type of a
/// closure that cannot throw.
fn install_never(casts: &State, data: &mut SwiftData, module: u64, error: u64) {
    let descriptor = data.anonymous(28);
    data.set_u32(descriptor, CONTEXT_ENUM | CONTEXT_UNIQUE);
    data.set_relative(descriptor + 4, module);
    let name = data.c_string(b"Never");
    data.set_relative(descriptor + 8, name);

    let table = data.anonymous(VWT_BYTES);
    for index in 0..8 {
        data.set_u64(table + 8 * index, casts.stubs[NEVER_WITNESS]);
    }
    data.set_u64(table + VWT_STRIDE, 1);
    // Full metadata: the value witness table pointer precedes the address point.
    let full = data.anonymous(24);
    data.set_u64(full, table);
    data.set_u64(full + 8, KIND_ENUM);
    data.set_u64(full + 16, descriptor);
    alias(data, NEVER_METADATA, full + 8);

    // Error conformance: the protocol's default implementations witness every
    // requirement.
    let conformance = data.symbol(NEVER_ERROR_CONFORMANCE, 16);
    let witnesses = data.symbol(NEVER_ERROR_TABLE, 8 * (1 + ERROR_REQUIREMENTS.len()));
    data.set_relative(conformance, error);
    data.set_relative(conformance + 4, descriptor);
    data.set_relative(conformance + 8, witnesses);
    data.set_u64(witnesses, conformance);
    for (index, (_, _, default)) in ERROR_REQUIREMENTS.into_iter().enumerate() {
        data.set_u64(witnesses + 8 * (index as u64 + 1), casts.stubs[default]);
    }
}

/// `swift_unexpectedError(error, file, fileLength, fileIsASCII, line)`: a `try!`
/// that received an error.
fn unexpected_error(casts: &State, call: &SwiftCall<'_>) -> String {
    let host = &*call.host;
    let error = call.x[0];
    // The fourth argument says whether the file name is ASCII; it is UTF-8 either way.
    let file = static_string(host, call.x[1], call.x[2], 0).unwrap_or_default();
    let line = call.x[4];
    let described = (|| -> Result<String, String> {
        if error == 0 || host.object_class(error)? != casts.swift_error_class {
            return Ok("an Objective-C error".into());
        }
        type_name(casts, host, host.read_u64(error + SWIFT_ERROR_TYPE)?, true)
    })()
    .unwrap_or_else(|_| "an error".into());
    format!(
        "Fatal error: 'try!' expression unexpectedly raised {described}: file {file}, line {line}"
    )
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::super::{SWIFT_CONTINUATION_RETURN, SwiftHost};
    use super::*;

    const DONE: u64 = 0x1234;
    const STACK: u64 = 0x5000_0000;
    /// Fake guest function addresses for value witnesses and accessors.
    const GUEST_CODE: u64 = 0x6000_0000;

    type Respond<'a> = &'a mut dyn FnMut(u64, &mut [u64; 32], &mut TestHost);

    fn ignore(target: u64, _: &mut [u64; 32], _: &mut TestHost) {
        let _ = target;
    }

    struct Guest {
        state: SwiftState,
        host: TestHost,
        /// Guest functions the handlers called, in order: (target, x0..x3).
        calls: Vec<(u64, [u64; 4])>,
        /// Other groups' entry points these tests answer with `respond` instead of
        /// the real handlers, which have their own tests.
        faked: Vec<u64>,
    }

    fn guest() -> Guest {
        let (state, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        // A stack page for arguments passed in memory.
        host.map(STACK, &[0; 256]);
        let mut guest = Guest {
            state,
            host,
            calls: Vec::new(),
            faked: Vec::new(),
        };
        guest.faked = [
            ARRAY_ACCESSOR,
            STRING_FROM_NSSTRING,
            INT_FROM_NSNUMBER,
            ARRAY_FROM_NSARRAY,
            STRING_TO_NSSTRING,
            INT_TO_NSNUMBER,
            ARRAY_TO_NSARRAY,
        ]
        .into_iter()
        .map(|name| guest.stub(name))
        .collect();
        guest
    }

    impl Guest {
        fn stub(&self, name: &str) -> u64 {
            self.state.casts.stub(name).unwrap()
        }

        fn data(&self, name: &str) -> u64 {
            self.state.data_symbol(name).unwrap()
        }

        /// Runs an import to completion. Host stubs dispatch to their handlers; other
        /// targets are guest functions emulated by `respond`.
        fn run(
            &mut self,
            name: &str,
            mut x: [u64; 32],
            respond: Respond<'_>,
        ) -> Result<[u64; 32], String> {
            x[30] = DONE;
            let mut v = [[0; 16]; 32];
            let mut pc = self
                .state
                .call(&mut SwiftCall {
                    name,
                    x: &mut x,
                    v: &mut v,
                    sp: STACK,
                    tid: 0,
                    host: &mut self.host,
                })
                .unwrap_or_else(|| Err(format!("No Swift handler for {name}.")))?;
            for _ in 0..1000 {
                if pc == DONE {
                    return Ok(x);
                }
                if pc == SWIFT_CONTINUATION_RETURN {
                    pc = self.state.resume(&mut SwiftCall {
                        name: "",
                        x: &mut x,
                        v: &mut v,
                        sp: STACK,
                        tid: 0,
                        host: &mut self.host,
                    })?;
                    continue;
                }
                self.calls.push((pc, [x[0], x[1], x[2], x[3]]));
                if !self.faked.contains(&pc)
                    && let Some(&stub) = self.state.stubs.get(&pc)
                    && let Some(next) = self.state.call(&mut SwiftCall {
                        name: stub,
                        x: &mut x,
                        v: &mut v,
                        sp: STACK,
                        tid: 0,
                        host: &mut self.host,
                    })
                {
                    pc = next?;
                    continue;
                }
                respond(pc, &mut x, &mut self.host);
                pc = x[30];
            }
            Err("Test guest did not finish.".into())
        }

        /// Runs the host value witness stored at `offset` in `metadata`'s table.
        fn witness_call(
            &mut self,
            metadata: u64,
            offset: u64,
            args: &[u64],
        ) -> Result<[u64; 32], String> {
            let name = self.state.stubs[&self.witness(metadata, offset)];
            self.run(name, regs(args), &mut ignore)
        }

        /// Registers x0–x3 at each call of `target`; only the callee's arguments are
        /// meaningful.
        fn called_with(&self, target: u64) -> Vec<[u64; 4]> {
            self.calls
                .iter()
                .filter(|(pc, _)| *pc == target)
                .map(|(_, args)| *args)
                .collect()
        }

        /// The first argument of each call of `target`.
        fn called(&self, target: u64) -> Vec<u64> {
            self.called_with(target)
                .iter()
                .map(|args| args[0])
                .collect()
        }

        fn alloc(&mut self, bytes: &[u8]) -> u64 {
            let address = self.host.alloc(bytes.len()).unwrap();
            self.host.write(address, bytes).unwrap();
            address
        }

        fn words(&mut self, words: &[u64]) -> u64 {
            let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
            self.alloc(&bytes)
        }

        fn read_words(&self, address: u64, count: u64) -> Vec<u64> {
            (0..count)
                .map(|index| self.host.read_u64(address + 8 * index).unwrap())
                .collect()
        }

        fn u32(&mut self, address: u64, value: u32) {
            self.host.write(address, &value.to_le_bytes()).unwrap();
        }

        fn u64(&mut self, address: u64, value: u64) {
            self.host.write_u64(address, value).unwrap();
        }

        fn relative(&mut self, at: u64, target: u64) {
            self.u32(at, target.wrapping_sub(at) as u32);
        }

        fn c_string(&mut self, text: &str) -> u64 {
            let mut bytes = text.as_bytes().to_vec();
            bytes.push(0);
            self.alloc(&bytes)
        }

        /// A value witness table whose functions are distinct fake guest addresses.
        fn vwt(&mut self, size: u64, flags: u32, extra_inhabitants: u32) -> u64 {
            let table = self.host.alloc(ENUM_VWT_BYTES).unwrap();
            for index in 0..14 {
                self.u64(table + 8 * index, GUEST_CODE + table + 8 * index);
            }
            self.u64(table + VWT_SIZE, size);
            self.u64(table + VWT_STRIDE, size);
            self.u32(table + VWT_FLAGS, flags);
            self.u32(table + VWT_EXTRA_INHABITANTS, extra_inhabitants);
            table
        }

        fn witness(&self, metadata: u64, offset: u64) -> u64 {
            let table = self.host.read_u64(metadata - 8).unwrap();
            self.host.read_u64(table + offset).unwrap()
        }

        fn context(&mut self, kind: u32, parent: u64, name: &str, accessor: u64) -> u64 {
            let descriptor = self.host.alloc(64).unwrap();
            self.u32(descriptor, kind | CONTEXT_UNIQUE);
            if parent != 0 {
                self.relative(descriptor + 4, parent);
            }
            let name = self.c_string(name);
            self.relative(descriptor + 8, name);
            if accessor != 0 {
                self.relative(descriptor + 12, accessor);
            }
            descriptor
        }

        fn value_type(&mut self, kind: u64, vwt: u64, descriptor: u64) -> u64 {
            self.words(&[vwt, kind, descriptor, 0]) + 8
        }

        /// An Objective-C class (or Swift class metadata when `swift`), preceded by a
        /// value witness table pointer.
        fn class(&mut self, name: &str, superclass: u64, swift: bool) -> u64 {
            let full = self.host.alloc(96).unwrap();
            let class = full + 8;
            let read_only = self.host.alloc(32).unwrap();
            let name = self.c_string(name);
            self.u64(read_only + 24, name);
            let vwt = self.vwt(8, 7 | VW_NON_POD, POINTER_EXTRA_INHABITANTS);
            self.u64(full, vwt);
            self.u64(class, 0x1_0000_0000 + class);
            self.u64(class + 8, superclass);
            self.u64(class + 32, read_only | if swift { 2 } else { 0 });
            class
        }

        fn object(&mut self, class: u64) -> u64 {
            self.words(&[class, 3])
        }

        fn wrapper(&mut self, class: u64) -> u64 {
            self.state
                .casts
                .objc_wrapper(&mut self.host, class)
                .unwrap()
        }

        fn optional(&mut self, payload: u64) -> u64 {
            optional_metadata(&mut self.state.casts, &mut self.host, payload).unwrap()
        }

        /// An `Any` holding the 8-byte value `word` of type `metadata`.
        fn any(&mut self, word: u64, metadata: u64) -> u64 {
            self.words(&[word, 0, 0, metadata])
        }

        fn install_standard(
            &mut self,
            symbol: &'static str,
            size: u64,
            extra_inhabitants: u32,
        ) -> u64 {
            let vwt = self.vwt(size, 7, extra_inhabitants);
            let metadata = self.value_type(KIND_STRUCT, vwt, 0);
            self.state.symbols.insert(symbol, metadata);
            metadata
        }
    }

    fn regs(args: &[u64]) -> [u64; 32] {
        let mut x = [0; 32];
        x[..args.len()].copy_from_slice(args);
        x
    }

    #[test]
    fn mangled_names_resolve_symbolic_references_and_standard_types() {
        let mut guest = guest();
        let string = guest.install_standard("_$sSSN", 16, 0x7fff_ffff);
        let module = guest.context(CONTEXT_MODULE, 0, "Fixture", 0);
        let accessor = GUEST_CODE + 0x10;
        let descriptor = guest.context(CONTEXT_STRUCT, module, "Thing", accessor);
        let vwt = guest.vwt(8, 7, 0);
        let thing = guest.value_type(KIND_STRUCT, vwt, descriptor);
        // \x01 refers to the descriptor directly; \x02 through a bound import slot.
        let slot = guest.words(&[descriptor]);
        let name = guest.alloc(b"\x01....Sg");
        guest.relative(name + 1, descriptor);
        let indirect = guest.alloc(b"\x02....");
        guest.relative(indirect + 1, slot);
        let array = guest.alloc(b"SaySSG");
        let any = guest.alloc(b"ypSg");
        let elements = guest.alloc(b"SayypSgG");

        let array_accessor = guest.stub(ARRAY_ACCESSOR);
        let array_type = guest.host.alloc(24).unwrap();
        let mut respond = |target, x: &mut [u64; 32], host: &mut TestHost| {
            if target == accessor {
                assert_eq!(x[0], 0, "complete metadata request");
                x[0] = thing;
            } else if target == array_accessor {
                // Array<Element> metadata keeps its argument after the descriptor.
                host.write_u64(array_type + 16, x[1]).unwrap();
                x[0] = array_type;
            } else {
                panic!("unexpected guest call {target:#x}");
            }
            x[1] = 0;
        };

        let optional = guest
            .run(GET_TYPE, regs(&[name, 7, 0, 0]), &mut respond)
            .unwrap()[0];
        assert_eq!(guest.host.read_u64(optional).unwrap(), KIND_OPTIONAL);
        assert_eq!(guest.host.read_u64(optional + 16).unwrap(), thing);
        // No extra inhabitants: a tag byte follows the payload.
        let table = guest.host.read_u64(optional - 8).unwrap();
        assert_eq!(guest.read_words(table + VWT_SIZE, 2), [9, 16]);
        // Cached per name: no second accessor call.
        let calls = guest.calls.len();
        let again = guest
            .run(GET_TYPE, regs(&[name, 7, 0, 0]), &mut respond)
            .unwrap();
        assert_eq!((again[0], guest.calls.len()), (optional, calls));

        let x = guest
            .run(GET_TYPE, regs(&[indirect, 5, 0, 0]), &mut respond)
            .unwrap();
        assert_eq!(x[0], thing);

        let x = guest
            .run(GET_TYPE, regs(&[array, 6, 0, 0]), &mut respond)
            .unwrap();
        assert_eq!(x[0], array_type);
        assert_eq!(guest.host.read_u64(array_type + 16).unwrap(), string);
        assert_eq!(guest.state.casts.arrays[&array_type], string);

        let any_optional = guest
            .run(GET_TYPE, regs(&[any, 4, 0, 0]), &mut respond)
            .unwrap()[0];
        let any_metadata = guest.data(ANY_SYMBOL) + 8;
        assert_eq!(
            guest.host.read_u64(any_optional + 16).unwrap(),
            any_metadata
        );
        let table = guest.host.read_u64(any_optional - 8).unwrap();
        assert_eq!(guest.host.read_u64(table + VWT_SIZE).unwrap(), 32);
        assert_eq!(
            read_u32(&guest.host, table + VWT_EXTRA_INHABITANTS).unwrap(),
            0x7fff_fffe
        );

        // The metadata-state variant passes its request to accessors.
        let mut abstract_request = |target, x: &mut [u64; 32], host: &mut TestHost| {
            assert_eq!((target, x[0]), (array_accessor, 0xff));
            host.write_u64(array_type + 16, x[1]).unwrap();
            x[0] = array_type;
        };
        let x = guest
            .run(
                GET_TYPE_IN_STATE,
                regs(&[0xff, elements, 8, 0, 0]),
                &mut abstract_request,
            )
            .unwrap();
        assert_eq!(x[0], array_type);
        assert_eq!(guest.host.read_u64(array_type + 16).unwrap(), any_optional);

        // Generic parameters come from the generic argument array.
        let param = guest.alloc(b"q_Sg");
        let arguments = guest.words(&[0, thing]);
        let x = guest
            .run(GET_TYPE, regs(&[param, 4, 0, arguments]), &mut respond)
            .unwrap();
        assert_eq!(x[0], optional);

        let bad = guest.alloc(b"Sz");
        let error = guest
            .run(GET_TYPE, regs(&[bad, 2, 0, 0]), &mut respond)
            .unwrap_err();
        assert!(error.contains("unsupported standard type Sz"), "{error}");
        let objc = guest.alloc(b"So8NSStringC");
        let error = guest
            .run(GET_TYPE, regs(&[objc, 12, 0, 0]), &mut respond)
            .unwrap_err();
        assert!(
            error.contains("unknown Objective-C class NSString"),
            "{error}"
        );
    }

    /// A protocol with a base protocol and a method, and a resilient conformance whose
    /// base witness is a mangled reference to an accessor.
    #[test]
    fn witness_tables_instantiate_resilient_conformances() {
        let mut guest = guest();
        let protocol = guest.host.alloc(64).unwrap();
        guest.u32(protocol, CONTEXT_PROTOCOL);
        guest.u32(protocol + 16, 2);
        let requirements = protocol + PROTOCOL_HEADER;
        guest.u32(requirements, REQUIREMENT_BASE_PROTOCOL);
        guest.u32(requirements + 8, REQUIREMENT_METHOD | REQUIREMENT_INSTANCE);
        let slots = guest.words(&[protocol, requirements, requirements + 8]);

        let base_accessor = GUEST_CODE + 0x40;
        let method = GUEST_CODE + 0x80;
        let mangled = guest.alloc(b"\xff\x07....");
        guest.relative(mangled + 2, base_accessor);

        let conformance = guest.host.alloc(64).unwrap();
        guest.relative(conformance, slots + 1);
        guest.u32(
            conformance + 12,
            CONFORMANCE_RESILIENT | CONFORMANCE_GENERIC_TABLE,
        );
        guest.u32(conformance + 16, 2);
        guest.relative(conformance + 20, slots + 8 + 1);
        guest.relative(conformance + 24, mangled + 1);
        guest.relative(conformance + 28, slots + 16 + 1);
        guest.relative(conformance + 32, method);
        // Generic witness table: no pattern words, requires instantiation.
        guest.u32(conformance + 36, 1 << 16);

        let metadata = 0x4000;
        let base_table = 0x7777;
        let mut respond = |target, x: &mut [u64; 32], _: &mut TestHost| {
            assert_eq!(target, base_accessor);
            assert_eq!(&x[..2], &[metadata, metadata]);
            x[0] = base_table;
        };
        let table = guest
            .run(
                GET_WITNESS_TABLE,
                regs(&[conformance, metadata, 0]),
                &mut respond,
            )
            .unwrap()[0];
        assert_eq!(
            guest.read_words(table, 3),
            [conformance, base_table, method]
        );
        assert_eq!(guest.called_with(base_accessor)[0][2], table);
        let x = guest
            .run(
                GET_WITNESS_TABLE,
                regs(&[conformance, metadata, 0]),
                &mut respond,
            )
            .unwrap();
        assert_eq!((x[0], guest.called(base_accessor).len()), (table, 1));

        // Without a generic witness table the pattern is the table.
        let plain = guest.host.alloc(16).unwrap();
        guest.relative(plain + 8, 0x9999);
        let x = guest
            .run(GET_WITNESS_TABLE, regs(&[plain, metadata, 0]), &mut ignore)
            .unwrap();
        assert_eq!(x[0], 0x9999);
    }

    #[test]
    fn error_conformances_use_the_error_protocol_requirements() {
        let mut guest = guest();
        let error = guest.data(ERROR_PROTOCOL);
        assert_eq!(read_u32(&guest.host, error + 16).unwrap(), 4);
        let mut slot_values = vec![error];
        for (index, (name, _, default)) in ERROR_REQUIREMENTS.into_iter().enumerate() {
            let requirement = guest.data(name);
            assert_eq!(requirement, error + PROTOCOL_HEADER + 8 * index as u64);
            // Defaults point at the protocol extension implementations.
            let implementation = relative(&guest.host, requirement + 4).unwrap();
            assert_eq!(implementation, guest.stub(default));
            slot_values.push(requirement);
        }
        let slots = guest.words(&slot_values);
        // Witnesses only for _code and _domain, in reverse order; the rest default.
        let conformance = guest.host.alloc(64).unwrap();
        guest.relative(conformance, slots + 1);
        guest.u32(
            conformance + 12,
            CONFORMANCE_RESILIENT | CONFORMANCE_GENERIC_TABLE,
        );
        guest.u32(conformance + 16, 2);
        guest.relative(conformance + 20, slots + 16 + 1);
        guest.relative(conformance + 24, GUEST_CODE + 2);
        guest.relative(conformance + 28, slots + 8 + 1);
        guest.relative(conformance + 32, GUEST_CODE + 1);
        guest.u32(conformance + 36, 1 << 16);
        let table = guest
            .run(
                GET_WITNESS_TABLE,
                regs(&[conformance, 0x4000, 0]),
                &mut ignore,
            )
            .unwrap()[0];
        assert_eq!(
            guest.read_words(table, 5),
            [
                conformance,
                GUEST_CODE + 1,
                GUEST_CODE + 2,
                guest.stub(ERROR_USER_INFO),
                guest.stub(ERROR_EMBEDDED)
            ]
        );
    }

    #[test]
    fn casts_follow_objective_c_and_swift_class_hierarchies() {
        let mut guest = guest();
        let root = guest.class("NSObject", 0, false);
        let base = guest.class("FlutterError", root, false);
        let derived = guest.class("_TtC7Fixture11PigeonError", base, true);
        let other = guest.class("NSNull", root, false);
        let object = guest.object(derived);
        let base_metadata = guest.wrapper(base);
        let other_metadata = guest.wrapper(other);
        let any = guest.data(ANY_SYMBOL) + 8;
        let dest = guest.host.alloc(32).unwrap();
        let release = guest.stub(UNKNOWN_RELEASE);
        let retain = guest.stub(UNKNOWN_RETAIN);

        // Any → superclass (ObjC wrapper) and → the Swift class itself, taking the value.
        for target in [base_metadata, derived] {
            let src = guest.any(object, derived);
            let x = guest
                .run(
                    DYNAMIC_CAST,
                    regs(&[dest, src, any, target, 6]),
                    &mut ignore,
                )
                .unwrap();
            assert_eq!((x[0], guest.host.read_u64(dest).unwrap()), (1, object));
        }
        assert!(guest.called(retain).is_empty());

        // A copying cast retains.
        let src = guest.any(object, derived);
        let x = guest
            .run(
                DYNAMIC_CAST,
                regs(&[dest, src, any, base_metadata, 0]),
                &mut ignore,
            )
            .unwrap();
        assert_eq!(x[0], 1);
        assert_eq!(guest.called(retain), [object]);

        // An unrelated class fails; DestroyOnFailure destroys the Any, which destroys
        // its inline value with the class's value witnesses.
        let class_destroy = guest.witness(derived, VWT_DESTROY);
        let x = guest
            .run(
                DYNAMIC_CAST,
                regs(&[dest, src, any, other_metadata, 6]),
                &mut ignore,
            )
            .unwrap();
        assert_eq!(x[0], 0);
        let destroyed = guest.called_with(class_destroy);
        assert_eq!(
            (destroyed.len(), &destroyed[0][..2]),
            (1, &[src, derived][..])
        );

        // Unconditional failure names both types.
        let error = guest
            .run(
                DYNAMIC_CAST,
                regs(&[dest, src, any, other_metadata, 7]),
                &mut ignore,
            )
            .unwrap_err();
        assert!(
            error.contains("'_TtC7Fixture11PigeonError'") && error.contains("to 'NSNull'"),
            "{error}"
        );

        // An ObjC object in an Any (from _bridgeAnyObjectToAny) casts to its class and
        // into Optional; nil casts only to Optional.
        let plain = guest.object(other);
        let bridged = guest.host.alloc(32).unwrap();
        let mut x = regs(&[plain]);
        x[8] = bridged;
        guest.run(BRIDGE_ANY_OBJECT_TO_ANY, x, &mut ignore).unwrap();
        assert_eq!(guest.read_words(bridged, 4), [plain, 0, 0, other_metadata]);
        assert_eq!(guest.called(retain).last(), Some(&plain));
        let optional = guest.optional(other_metadata);
        let x = guest
            .run(
                DYNAMIC_CAST,
                regs(&[dest, bridged, any, optional, 6]),
                &mut ignore,
            )
            .unwrap();
        assert_eq!((x[0], guest.host.read_u64(dest).unwrap()), (1, plain));

        let mut x = regs(&[0]);
        x[8] = bridged;
        guest.run(BRIDGE_ANY_OBJECT_TO_ANY, x, &mut ignore).unwrap();
        let nil_type = guest.host.read_u64(bridged + 24).unwrap();
        assert_eq!(nil_type, guest.optional(guest.data(ANY_OBJECT_SYMBOL) + 8));
        let x = guest
            .run(
                DYNAMIC_CAST,
                regs(&[dest, bridged, any, other_metadata, 2]),
                &mut ignore,
            )
            .unwrap();
        assert_eq!(x[0], 0);
        guest.u64(dest, 0xdead);
        let x = guest
            .run(
                DYNAMIC_CAST,
                regs(&[dest, bridged, any, optional, 2]),
                &mut ignore,
            )
            .unwrap();
        assert_eq!((x[0], guest.host.read_u64(dest).unwrap()), (1, 0));
        assert!(guest.called(release).is_empty());
    }

    #[test]
    fn casts_unwrap_values_and_bridge_foundation_objects() {
        let mut guest = guest();
        let int = guest.install_standard("_$sSiN", 8, 0);
        let string = guest.install_standard("_$sSSN", 16, 0x7fff_ffff);
        let root = guest.class("NSObject", 0, false);
        let ns_string = guest.class("NSString", root, false);
        let mutable = guest.class("NSMutableString", ns_string, false);
        let number = guest.class("NSNumber", root, false);
        let any = guest.data(ANY_SYMBOL) + 8;
        let dest = guest.host.alloc(32).unwrap();

        // Identical value types move their bytes.
        let src = guest.any(42, int);
        let x = guest
            .run(DYNAMIC_CAST, regs(&[dest, src, any, int, 6]), &mut ignore)
            .unwrap();
        assert_eq!((x[0], guest.host.read_u64(dest).unwrap()), (1, 42));
        // Int into Int? sets the trailing tag byte to `some`.
        let optional_int = guest.optional(int);
        guest.host.write(dest + 8, &[1]).unwrap();
        let x = guest
            .run(
                DYNAMIC_CAST,
                regs(&[dest, src, any, optional_int, 6]),
                &mut ignore,
            )
            .unwrap();
        assert_eq!(x[0], 1);
        assert_eq!(
            guest.host.read(dest, 9).unwrap(),
            [42, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        // A value type does not cast to an unrelated one.
        let x = guest
            .run(
                DYNAMIC_CAST,
                regs(&[dest, src, any, string, 0]),
                &mut ignore,
            )
            .unwrap();
        assert_eq!(x[0], 0);

        // An NSMutableString object bridges to String through Foundation, then the
        // taken object is released.
        let text = guest.object(mutable);
        let wrapper = guest.wrapper(mutable);
        let src = guest.any(text, wrapper);
        let bridge = guest.stub(STRING_FROM_NSSTRING);
        let mut respond = |target, x: &mut [u64; 32], _: &mut TestHost| {
            if target == bridge {
                assert_eq!(x[0], text);
                [x[0], x[1]] = [0x11, 0x22];
            }
        };
        let x = guest
            .run(
                DYNAMIC_CAST,
                regs(&[dest, src, any, string, 6]),
                &mut respond,
            )
            .unwrap();
        assert_eq!(x[0], 1);
        assert_eq!(guest.read_words(dest, 2), [0x11, 0x22]);
        assert_eq!(guest.called(guest.stub(UNKNOWN_RELEASE)), [text]);
        // It does not bridge to Int.
        let x = guest
            .run(DYNAMIC_CAST, regs(&[dest, src, any, int, 0]), &mut ignore)
            .unwrap();
        assert_eq!(x[0], 0);

        // NSNumber in an Any? → Int?.
        let value = guest.object(number);
        let wrapper = guest.wrapper(number);
        let optional_any = guest.optional(any);
        let src = guest.any(value, wrapper);
        let bridge = guest.stub(INT_FROM_NSNUMBER);
        let mut respond = |target, x: &mut [u64; 32], _: &mut TestHost| {
            if target == bridge {
                x[0] = 7;
            }
        };
        let x = guest
            .run(
                DYNAMIC_CAST,
                regs(&[dest, src, optional_any, optional_int, 6]),
                &mut respond,
            )
            .unwrap();
        assert_eq!(x[0], 1);
        assert_eq!(
            guest.host.read(dest, 9).unwrap(),
            [7, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        // nil Any? → Int? is nil; → Int fails.
        let nil = guest.host.alloc(32).unwrap();
        let x = guest
            .run(
                DYNAMIC_CAST,
                regs(&[dest, nil, optional_any, optional_int, 6]),
                &mut ignore,
            )
            .unwrap();
        assert_eq!(x[0], 1);
        assert_eq!(
            guest.host.read(dest, 9).unwrap(),
            [0, 0, 0, 0, 0, 0, 0, 0, 1]
        );
        let x = guest
            .run(
                DYNAMIC_CAST,
                regs(&[dest, nil, optional_any, int, 6]),
                &mut ignore,
            )
            .unwrap();
        assert_eq!(x[0], 0);

        // Value → class bridging is reported rather than failing silently.
        let src = guest.any(1, int);
        let ns_number = guest.wrapper(number);
        let error = guest
            .run(
                DYNAMIC_CAST,
                regs(&[dest, src, any, ns_number, 6]),
                &mut ignore,
            )
            .unwrap_err();
        assert!(error.contains("Bridging a value of type"), "{error}");
    }

    #[test]
    fn dynamic_types_and_error_values() {
        let mut guest = guest();
        let root = guest.class("NSObject", 0, false);
        let swift = guest.class("_TtC7Fixture5Thing", root, true);
        let object = guest.object(swift);
        let plain = guest.object(root);
        let any = guest.data(ANY_SYMBOL) + 8;

        let src = guest.any(object, swift);
        let x = guest
            .run(GET_DYNAMIC_TYPE, regs(&[src, any, 1]), &mut ignore)
            .unwrap();
        assert_eq!(x[0], swift);
        let slot = guest.words(&[plain]);
        let x = guest
            .run(GET_DYNAMIC_TYPE, regs(&[slot, swift, 1]), &mut ignore)
            .unwrap();
        assert_eq!(x[0], guest.state.casts.objc_wrappers[&root]);
        let int = guest.install_standard("_$sSiN", 8, 0);
        let x = guest
            .run(GET_DYNAMIC_TYPE, regs(&[slot, int, 1]), &mut ignore)
            .unwrap();
        assert_eq!(x[0], int);

        let error = guest.host.alloc(SWIFT_ERROR_HEADER as usize + 8).unwrap();
        guest.u64(error, guest.state.casts.swift_error_class);
        guest.u64(error + SWIFT_ERROR_TYPE, int);
        guest.u64(error + SWIFT_ERROR_CONFORMANCE, 0xc0de);
        let out = guest.host.alloc(24).unwrap();
        guest
            .run(GET_ERROR_VALUE, regs(&[error, 0, out]), &mut ignore)
            .unwrap();
        assert_eq!(
            guest.read_words(out, 3),
            [error + SWIFT_ERROR_HEADER, int, 0xc0de]
        );
        let error = guest
            .run(GET_ERROR_VALUE, regs(&[plain, 0, out]), &mut ignore)
            .unwrap_err();
        assert!(error.contains("Objective-C error (NSObject)"), "{error}");
    }

    #[test]
    fn error_protocol_defaults() {
        let mut guest = guest();
        let module = guest.context(CONTEXT_MODULE, 0, "path_provider_foundation", 0);
        let descriptor = guest.context(CONTEXT_STRUCT, module, "PigeonError", 0);
        let vwt = guest.vwt(8, 7, 0);
        let value_type = guest.value_type(KIND_STRUCT, vwt, descriptor);
        let enum_descriptor = guest.context(CONTEXT_ENUM, module, "Failure", 0);
        let enum_type = guest.value_type(KIND_ENUM, vwt, enum_descriptor);
        let value = guest.words(&[0]);

        let x = guest
            .run(ERROR_DOMAIN, regs(&[value_type, 0]), &mut ignore)
            .unwrap();
        let domain = abi::read_string(&guest.host, [x[0], x[1]]).unwrap();
        assert_eq!(domain, b"path_provider_foundation.PigeonError");

        let mut x = regs(&[value_type, 0]);
        x[20] = value;
        assert_eq!(guest.run(ERROR_CODE, x, &mut ignore).unwrap()[0], 1);
        // Enums report their case index through getEnumTag.
        let get_tag = guest.witness(enum_type, VWT_GET_ENUM_TAG);
        let mut x = regs(&[enum_type, 0]);
        x[20] = value;
        let mut respond = |target, x: &mut [u64; 32], _: &mut TestHost| {
            assert_eq!((target, x[0], x[1]), (get_tag, value, enum_type));
            x[0] = 0xffff_ffff_0000_0003;
        };
        assert_eq!(guest.run(ERROR_CODE, x, &mut respond).unwrap()[0], 3);

        for name in [ERROR_USER_INFO, ERROR_EMBEDDED] {
            let x = guest.run(name, regs(&[0x55, 0, 0]), &mut ignore).unwrap();
            assert_eq!(x[0], 0);
        }
    }

    #[test]
    fn assertion_failures_decode_static_strings() {
        let mut guest = guest();
        let prefix = guest.alloc(b"Fatal error");
        let message = guest.alloc(b"Unexpectedly found nil");
        let file = guest.alloc(b"path_provider_foundation/messages.g.swift");
        guest.host.write(STACK, &[2]).unwrap();
        guest.u64(STACK + 8, 140);
        let x = regs(&[prefix, 11, 2, message, 22, 2, file, 41]);
        let error = guest.run(ASSERTION_FAILURE, x, &mut ignore).unwrap_err();
        assert_eq!(
            error,
            "Fatal error: Unexpectedly found nil: file path_provider_foundation/messages.g.swift, line 140"
        );
        // An empty message, and a file given as a single Unicode scalar.
        guest.host.write(STACK, &[3]).unwrap();
        let x = regs(&[prefix, 11, 2, 0, 0, 2, '✓' as u64, 0]);
        let error = guest.run(ASSERTION_FAILURE, x, &mut ignore).unwrap_err();
        assert_eq!(error, "Fatal error: file ✓, line 140");
    }

    #[test]
    fn bridging_values_to_objective_c() {
        let mut guest = guest();
        let string = guest.install_standard("_$sSSN", 16, 0x7fff_ffff);
        let int = guest.install_standard("_$sSiN", 8, 0);
        let root = guest.class("NSObject", 0, false);
        let object = guest.object(root);
        let wrapper = guest.wrapper(root);
        let any = guest.data(ANY_SYMBOL) + 8;
        let retain = guest.stub(UNKNOWN_RETAIN);

        // Class instances pass through retained, including inside Any.
        let src = guest.any(object, wrapper);
        let x = guest
            .run(BRIDGE_ANYTHING_TO_OBJC, regs(&[src, any]), &mut ignore)
            .unwrap();
        assert_eq!(x[0], object);
        assert_eq!(guest.called(retain), [object]);

        // String and Int go through Foundation's _bridgeToObjectiveC.
        let value = guest.words(&[0x11, 0x22]);
        let bridge = guest.stub(STRING_TO_NSSTRING);
        let mut respond = |target, x: &mut [u64; 32], _: &mut TestHost| {
            assert_eq!((target, x[0], x[1]), (bridge, 0x11, 0x22));
            x[0] = 0xabc;
        };
        let x = guest
            .run(
                BRIDGE_ANYTHING_TO_OBJC,
                regs(&[value, string]),
                &mut respond,
            )
            .unwrap();
        assert_eq!(x[0], 0xabc);
        let bridge = guest.stub(INT_TO_NSNUMBER);
        let mut respond = |target, x: &mut [u64; 32], _: &mut TestHost| {
            assert_eq!((target, x[0]), (bridge, 0x11));
            x[0] = 0xdef;
        };
        let x = guest
            .run(BRIDGE_ANYTHING_TO_OBJC, regs(&[value, int]), &mut respond)
            .unwrap();
        assert_eq!(x[0], 0xdef);

        let vwt = guest.vwt(1, 0, 0);
        let module = guest.context(CONTEXT_MODULE, 0, "Fixture", 0);
        let descriptor = guest.context(CONTEXT_ENUM, module, "DirectoryType", 0);
        let enum_type = guest.value_type(KIND_ENUM, vwt, descriptor);
        // Values without a Foundation class are boxed with a copy of the value.
        let boxed = guest
            .run(
                BRIDGE_ANYTHING_TO_OBJC,
                regs(&[value, enum_type]),
                &mut ignore,
            )
            .unwrap()[0];
        let (metadata, storage) = guest.host.swift_value(boxed).unwrap();
        assert_eq!(metadata, enum_type);
        let copy = guest.witness(enum_type, VWT_INIT_COPY);
        assert_eq!(guest.called_with(copy)[0][..3], [storage, value, enum_type]);
    }

    #[test]
    fn any_and_optional_value_witnesses() {
        let mut guest = guest();
        let any = guest.data(ANY_SYMBOL) + 8;
        assert_eq!(guest.host.read_u64(any).unwrap(), KIND_EXISTENTIAL);
        assert_eq!(
            read_u32(&guest.host, any + 8).unwrap(),
            EXISTENTIAL_CLASS_CONSTRAINT_ANY
        );
        let root = guest.class("NSObject", 0, false);
        let object = guest.object(root);
        let wrapper = guest.wrapper(root);
        let release = guest.stub(UNKNOWN_RELEASE);
        let retain = guest.stub(UNKNOWN_RETAIN);

        // Any's witnesses delegate to the contained type (here an ObjC wrapper, whose
        // witnesses are unknown-object reference counting).
        let src = guest.any(object, wrapper);
        let dest = guest.host.alloc(32).unwrap();
        let x = guest
            .witness_call(any, VWT_INIT_COPY, &[dest, src, any])
            .unwrap();
        assert_eq!(x[0], dest);
        assert_eq!(guest.read_words(dest, 4), guest.read_words(src, 4));
        assert_eq!(guest.called(retain), [object]);
        guest.witness_call(any, VWT_DESTROY, &[dest, any]).unwrap();
        assert_eq!(guest.called(release), [object]);
        // Pointer extra inhabitants: a null metadata word is tag 1 (`none`).
        let empty = guest.host.alloc(32).unwrap();
        let tag = guest
            .witness_call(any, VWT_GET_TAG, &[empty, 1, any])
            .unwrap();
        assert_eq!(tag[0], 1);
        let tag = guest
            .witness_call(any, VWT_GET_TAG, &[src, 1, any])
            .unwrap();
        assert_eq!(tag[0], 0);

        // Optional<NSObject>: destroying `some` releases; destroying `none` does nothing.
        let optional = guest.optional(wrapper);
        let slot = guest.words(&[object]);
        guest
            .witness_call(optional, VWT_DESTROY, &[slot, optional])
            .unwrap();
        assert_eq!(guest.called(release).len(), 2);
        let nil = guest.words(&[0]);
        guest
            .witness_call(optional, VWT_DESTROY, &[nil, optional])
            .unwrap();
        assert_eq!(guest.called(release).len(), 2);
        let tag = guest
            .witness_call(optional, VWT_GET_ENUM_TAG, &[nil, optional])
            .unwrap();
        assert_eq!(tag[0], 1);
        let tag = guest
            .witness_call(optional, VWT_GET_ENUM_TAG, &[slot, optional])
            .unwrap();
        assert_eq!(tag[0], 0);
        // Optional<Optional<NSObject>> uses the next extra inhabitant.
        let one = guest.words(&[1]);
        let tag = guest
            .witness_call(optional, VWT_GET_TAG, &[one, 1, optional])
            .unwrap();
        assert_eq!(tag[0], 1);
        let tag = guest
            .witness_call(optional, VWT_GET_TAG, &[nil, 1, optional])
            .unwrap();
        assert_eq!(tag[0], 0);
        // Copying `some` copies and retains the payload.
        let copy = guest.host.alloc(8).unwrap();
        let x = guest
            .witness_call(optional, VWT_INIT_COPY, &[copy, slot, optional])
            .unwrap();
        assert_eq!((x[0], guest.host.read_u64(copy).unwrap()), (copy, object));
        assert_eq!(guest.called(retain).len(), 2);
        // The Optional accessor returns the same unique metadata.
        let x = guest
            .run(OPTIONAL_ACCESSOR, regs(&[0, wrapper]), &mut ignore)
            .unwrap();
        assert_eq!(x[0], optional);
    }

    #[test]
    fn result_value_witnesses_follow_the_tagged_case() {
        let mut guest = guest();
        let root = guest.class("NSObject", 0, false);
        let object = guest.object(root);
        let wrapper = guest.wrapper(root);
        let retain = guest.stub(UNKNOWN_RETAIN);
        let release = guest.stub(UNKNOWN_RELEASE);
        let int_vwt = guest.vwt(8, 7, 0);
        let module = guest.context(CONTEXT_MODULE, 0, "Swift", 0);
        let int_descriptor = guest.context(CONTEXT_STRUCT, module, "Int", 0);
        let int = guest.value_type(KIND_STRUCT, int_vwt, int_descriptor);

        // Result<Int, NSObject>: an 8-byte payload area and one tag byte.
        let result = guest.run(result::RESULT_ACCESSOR, regs(&[0, int, wrapper]), &mut ignore).unwrap()[0];
        let again = guest.run(result::RESULT_ACCESSOR, regs(&[0, int, wrapper]), &mut ignore).unwrap()[0];
        assert_eq!(result, again);
        let witnesses = Witnesses::of(&guest.host, result).unwrap();
        assert_eq!(witnesses.size, 9);
        assert_eq!(guest.host.read_u64(witnesses.table + VWT_STRIDE).unwrap(), 16);
        assert_ne!(witnesses.flags & VW_NON_POD, 0);
        assert_eq!(witnesses.extra_inhabitants, 254);

        // failure(object): copying retains, destroying releases.
        let failure = guest.host.alloc(16).unwrap();
        guest.host.write_u64(failure, object).unwrap();
        guest
            .witness_call(result, VWT_GET_ENUM_TAG + 16, &[failure, 1, result])
            .unwrap();
        let tag = guest
            .witness_call(result, VWT_GET_ENUM_TAG, &[failure, result])
            .unwrap();
        assert_eq!(tag[0], 1);
        let copy = guest.host.alloc(16).unwrap();
        let x = guest
            .witness_call(result, VWT_INIT_COPY, &[copy, failure, result])
            .unwrap();
        assert_eq!(x[0], copy);
        assert_eq!(guest.read_words(copy, 2), guest.read_words(failure, 2));
        assert_eq!(guest.called(retain), [object]);
        guest.witness_call(result, VWT_DESTROY, &[copy, result]).unwrap();
        assert_eq!(guest.called(release), [object]);

        // success(42) has tag 0 and copies bitwise.
        let success = guest.words(&[42, 0]);
        let tag = guest
            .witness_call(result, VWT_GET_ENUM_TAG, &[success, result])
            .unwrap();
        assert_eq!(tag[0], 0);
        guest.witness_call(result, VWT_INIT_COPY, &[copy, success, result]).unwrap();
        // Int's (fake) copy witness gets the payload.
        let int_copy = guest.witness(int, VWT_INIT_COPY);
        assert_eq!(guest.called(int_copy), [copy]);
        assert_eq!(read_u8(&guest.host, copy + 8).unwrap(), 0);

        // Optional<Result>: `none` is the first extra inhabitant in the tag byte.
        let tag = guest
            .witness_call(result, VWT_GET_TAG, &[success, 1, result])
            .unwrap();
        assert_eq!(tag[0], 0);
        guest
            .witness_call(result, VWT_STORE_TAG, &[copy, 1, 1, result])
            .unwrap();
        assert_eq!(read_u8(&guest.host, copy + 8).unwrap(), 0xff);
        let tag = guest
            .witness_call(result, VWT_GET_TAG, &[copy, 1, result])
            .unwrap();
        assert_eq!(tag[0], 1);
    }

    /// A `swift_newtype` struct imported from Objective-C (`__C.<name>`) around one
    /// object reference. Its value witnesses are fake guest functions.
    fn object_newtype(guest: &mut Guest, name: &str, accessor: u64) -> u64 {
        let module = guest.context(CONTEXT_MODULE, 0, "__C", 0);
        let descriptor = guest.context(CONTEXT_STRUCT, module, name, accessor);
        let vwt = guest.vwt(8, 7 | VW_NON_POD, POINTER_EXTRA_INHABITANTS);
        guest.value_type(KIND_STRUCT, vwt, descriptor)
    }

    /// Answers fake value witness calls of `metadata`: copies move 8 bytes.
    fn copy_words(
        guest: &Guest,
        metadata: u64,
    ) -> impl FnMut(u64, &mut [u64; 32], &mut TestHost) + use<> {
        let copies = [
            guest.witness(metadata, VWT_INIT_COPY),
            guest.witness(metadata, VWT_INIT_TAKE),
        ];
        move |target, x: &mut [u64; 32], host: &mut TestHost| {
            if copies.contains(&target) {
                let word = host.read_u64(x[1]).unwrap();
                host.write_u64(x[0], word).unwrap();
            }
        }
    }

    #[test]
    fn foreign_metadata_is_uniqued_by_name() {
        let mut guest = guest();
        let first = object_newtype(&mut guest, "UIApplicationOpenExternalURLOptionsKey", 0);
        let second = object_newtype(&mut guest, "UIApplicationOpenExternalURLOptionsKey", 0);
        let other = object_newtype(&mut guest, "NSAttributedStringKey", 0);
        for (candidate, expected) in [(first, first), (second, first), (other, other)] {
            let x = guest
                .run(GET_FOREIGN_TYPE, regs(&[0, candidate]), &mut ignore)
                .unwrap();
            assert_eq!([x[0], x[1]], [expected, 0]);
        }
    }

    #[test]
    fn mangled_tuples_get_tuple_metadata_and_witnesses() {
        let mut guest = guest();
        let accessor = GUEST_CODE + 0x20;
        let key = object_newtype(&mut guest, "Key", accessor);
        let descriptor = guest.host.read_u64(key + 8).unwrap();
        let bool_type = guest.data("_$sSbN");
        let name = guest.alloc(b"\x01...._Sbt");
        guest.relative(name + 1, descriptor);
        let mut respond = |target, x: &mut [u64; 32], _: &mut TestHost| {
            assert_eq!(target, accessor);
            [x[0], x[1]] = [key, 0];
        };
        let tuple = guest
            .run(GET_TYPE, regs(&[name, 9, 0, 0]), &mut respond)
            .unwrap()[0];
        assert_eq!(guest.read_words(tuple, 3), [KIND_TUPLE, 2, 0]);
        assert_eq!(guest.read_words(tuple + 24, 4), [key, 0, bool_type, 8]);
        let table = guest.host.read_u64(tuple - 8).unwrap();
        assert_eq!(guest.read_words(table + VWT_SIZE, 2), [9, 16]);
        let flags = read_u32(&guest.host, table + VWT_FLAGS).unwrap();
        assert_eq!(
            flags & (VW_ALIGN_MASK | VW_NON_POD | VW_NON_INLINE),
            7 | VW_NON_POD
        );
        assert_eq!(
            read_u32(&guest.host, table + VWT_EXTRA_INHABITANTS).unwrap(),
            POINTER_EXTRA_INHABITANTS
        );
        // The same elements give the same metadata.
        assert_eq!(
            tuple_metadata(&mut guest.state.casts, &mut guest.host, &[key, bool_type], None).unwrap(),
            tuple
        );

        // Copies apply each element's witness at its offset.
        let src = guest.words(&[0x7000, 1]);
        let dest = guest.words(&[0, 0]);
        let mut respond = copy_words(&guest, key);
        let copy_witness = guest.state.stubs[&guest.witness(tuple, VWT_INIT_COPY)];
        let x = guest
            .run(copy_witness, regs(&[dest, src, tuple]), &mut respond)
            .unwrap();
        assert_eq!(x[0], dest);
        assert_eq!(guest.read_words(dest, 2), [0x7000, 1]);
        assert_eq!(
            guest.called_with(guest.witness(key, VWT_INIT_COPY))[0][..3],
            [dest, src, key]
        );
        // destroy reaches the key's destroy witness.
        guest
            .witness_call(tuple, VWT_DESTROY, &[dest, tuple])
            .unwrap();
        assert_eq!(guest.called(guest.witness(key, VWT_DESTROY)), [dest]);
        // Enum tags use the element with the most extra inhabitants: the key.
        let get_tag = guest.witness(key, VWT_GET_TAG);
        let mut respond = |target, x: &mut [u64; 32], _: &mut TestHost| {
            assert_eq!((target, x[0], x[1], x[2]), (get_tag, dest, 1, key));
            x[0] = 0xffff_ffff_0000_0001;
        };
        let tag_witness = guest.state.stubs[&guest.witness(tuple, VWT_GET_TAG)];
        let x = guest
            .run(tag_witness, regs(&[dest, 1, tuple]), &mut respond)
            .unwrap();
        assert_eq!(x[0], 1);

        // `()` is the empty tuple.
        let void = guest.alloc(b"yt");
        let empty = guest
            .run(GET_TYPE, regs(&[void, 2, 0, 0]), &mut ignore)
            .unwrap()[0];
        // It is the installed `$sytN`, whose layout `installs_the_empty_tuple` checks.
        assert_eq!(Some(empty), guest.state.data_symbol("_$sytN"));
    }

    #[test]
    fn dictionaries_build_up_cast_and_bridge_to_nsdictionary() {
        let mut guest = guest();
        let key = object_newtype(&mut guest, "UIApplicationOpenExternalURLOptionsKey", 0);
        let bool_type = guest.data("_$sSbN");
        let any = guest.data(ANY_SYMBOL) + 8;
        let first = guest.host.object(FakeObject::String(b"first".to_vec()));
        let second = guest.host.object(FakeObject::String(b"second".to_vec()));
        // [(first, true), (second, false)] as (Key, Bool) tuples with stride 16.
        let elements: Vec<u8> = [first, 1, second, 0]
            .iter()
            .flat_map(|word: &u64| word.to_le_bytes())
            .collect();
        let array = abi::alloc_array(&mut guest.host, 0, 16, 2, &elements).unwrap();
        let storage = guest
            .run(
                DICTIONARY_LITERAL,
                regs(&[array, key, bool_type, 0]),
                &mut ignore,
            )
            .unwrap()[0];
        let header = guest.read_words(storage + 16, 6);
        assert_eq!(header[..2], [2, 3], "count and capacity");
        assert_eq!(guest.host.read(storage + 32, 2).unwrap(), [2, 0], "scale");
        assert_eq!(guest.host.read_u64(storage + 64).unwrap(), 0b11, "bitmap");
        let [keys, values] = [header[4], header[5]];
        assert_eq!(guest.read_words(keys, 2), [first, second]);
        assert_eq!(guest.host.read(values, 2).unwrap(), [1, 0]);

        // Up-casting to [Key: Any] copies keys and boxes the Bool values.
        let mut respond = copy_words(&guest, key);
        let upcast = guest
            .run(
                DICTIONARY_UP_CAST,
                regs(&[storage, key, bool_type, key, any, 0, 0]),
                &mut respond,
            )
            .unwrap()[0];
        assert_ne!(upcast, storage);
        let [keys, values] = [
            guest.host.read_u64(upcast + 48).unwrap(),
            guest.host.read_u64(upcast + 56).unwrap(),
        ];
        assert_eq!(guest.read_words(keys, 2), [first, second]);
        assert_eq!(guest.read_words(values, 4), [1, 0, 0, bool_type]);
        assert_eq!(guest.read_words(values + 32, 4), [0, 0, 0, bool_type]);
        assert_eq!(guest.called(guest.witness(key, VWT_INIT_COPY)).len(), 2);

        // Bridging: newtype keys become their objects, Bools become NSNumbers.
        let x = guest
            .run(
                DICTIONARY_TO_NSDICTIONARY,
                regs(&[upcast, key, any]),
                &mut ignore,
            )
            .unwrap();
        let Some((FakeObject::Dictionary(pairs), _)) = guest.host.objc.get(&x[0]).cloned() else {
            panic!("expected an NSDictionary");
        };
        assert_eq!(
            pairs.iter().map(|pair| pair.0).collect::<Vec<_>>(),
            [first, second]
        );
        let numbers: Vec<_> = pairs
            .iter()
            .map(|pair| guest.host.objc[&pair.1].0.clone())
            .collect();
        assert_eq!(numbers, [FakeObject::Bool(true), FakeObject::Bool(false)]);
    }

    #[test]
    fn nsnumbers_cast_to_bool_and_bools_bridge_to_nsnumbers() {
        let mut guest = guest();
        let bool_type = guest.data("_$sSbN");
        let any = guest.data(ANY_SYMBOL) + 8;
        let root = guest.class("NSObject", 0, false);
        let number = guest.class("NSNumber", root, false);
        let wrapper = guest.wrapper(number);
        let object = guest.host.object(FakeObject::Bool(true));
        // The fake object's isa makes it an NSNumber for the class check.
        guest.host.map(object, &number.to_le_bytes());
        let src = guest.any(object, wrapper);
        let dest = guest.alloc(&[0xaa; 2]);
        let x = guest
            .run(
                DYNAMIC_CAST,
                regs(&[dest, src, any, bool_type, 6]),
                &mut ignore,
            )
            .unwrap();
        assert_eq!(x[0], 1);
        assert_eq!(guest.host.read(dest, 2).unwrap(), [1, 0xaa]);

        let value = guest.alloc(&[1]);
        let x = guest
            .run(
                BRIDGE_ANYTHING_TO_OBJC,
                regs(&[value, bool_type]),
                &mut ignore,
            )
            .unwrap();
        assert_eq!(guest.host.objc[&x[0]].0, FakeObject::Bool(true));
    }

    #[test]
    fn object_newtypes_bridge_as_their_raw_value() {
        let mut guest = guest();
        let key = object_newtype(&mut guest, "UIApplicationOpenExternalURLOptionsKey", 0);
        let object = guest.host.object(FakeObject::String(b"raw".to_vec()));
        let value = guest.words(&[object]);
        let x = guest
            .run(BRIDGE_ANYTHING_TO_OBJC, regs(&[value, key]), &mut ignore)
            .unwrap();
        assert_eq!(x[0], object);
        assert_eq!(guest.called(guest.stub(UNKNOWN_RETAIN)), [object]);
        // A Swift struct of the same shape outside `__C` is boxed instead.
        let module = guest.context(CONTEXT_MODULE, 0, "Fixture", 0);
        let descriptor = guest.context(CONTEXT_STRUCT, module, "Wrapper", 0);
        let vwt = guest.vwt(8, 7 | VW_NON_POD, POINTER_EXTRA_INHABITANTS);
        let wrapper = guest.value_type(KIND_STRUCT, vwt, descriptor);
        let x = guest
            .run(
                BRIDGE_ANYTHING_TO_OBJC,
                regs(&[value, wrapper]),
                &mut ignore,
            )
            .unwrap();
        assert!(guest.host.swift_value(x[0]).is_some());
    }

    /// Resolves a mangled type name through `swift_getTypeByMangledNameInContext`.
    fn resolve(guest: &mut Guest, name: &[u8]) -> u64 {
        let address = guest.alloc(name);
        guest
            .run(
                GET_TYPE,
                regs(&[address, name.len() as u64, 0, 0]),
                &mut ignore,
            )
            .unwrap()[0]
    }

    /// An Objective-C `protocol_t` named `name` that inherits `inherited`.
    fn objc_protocol_record(guest: &mut Guest, name: &str, inherited: &[u64]) -> u64 {
        let name = guest.c_string(name);
        let list = if inherited.is_empty() {
            0
        } else {
            let mut words = vec![inherited.len() as u64];
            words.extend_from_slice(inherited);
            guest.words(&words)
        };
        guest.words(&[0, name, list])
    }

    /// Gives a test class a `class_ro_t` that adopts `protocols`.
    fn adopt(guest: &mut Guest, class: u64, protocols: &[u64]) {
        let old = guest.host.read_u64(class + 32).unwrap() & !7;
        let name = guest.host.read_u64(old + 24).unwrap();
        let mut words = vec![protocols.len() as u64];
        words.extend_from_slice(protocols);
        let list = guest.words(&words);
        let read_only = guest.words(&[0, 0, 0, name, 0, list, 0]);
        guest.u64(class + 32, read_only);
    }

    #[test]
    fn protocol_compositions_resolve_and_cast() {
        let mut guest = guest();
        guest.faked.clear();
        let root = guest.class("NSObject", 0, false);
        guest.host.named_classes.insert(b"NSObject".to_vec(), root);
        let root_metadata = guest.wrapper(root);

        // `NSObject & FlutterStreamHandler`: a class-bound existential with a
        // superclass, an Objective-C protocol, and no witness tables.
        let composition = resolve(&mut guest, b"So20FlutterStreamHandler_So8NSObjectCXc");
        assert_eq!(guest.host.read_u64(composition).unwrap(), KIND_EXISTENTIAL);
        assert_eq!(
            read_u32(&guest.host, composition + 8).unwrap(),
            EXISTENTIAL_HAS_SUPERCLASS
        );
        assert_eq!(read_u32(&guest.host, composition + 12).unwrap(), 1);
        assert_eq!(guest.host.read_u64(composition + 16).unwrap(), root_metadata);
        let protocol = guest.host.read_u64(composition + 24).unwrap();
        assert_eq!(protocol & 1, 1, "an Objective-C protocol reference");
        assert_eq!(
            guest.host.read_u64(composition - 8).unwrap(),
            guest.state.casts.object_vwt
        );
        assert_eq!(
            type_name(&guest.state.casts, &guest.host, composition, true).unwrap(),
            "NSObject & FlutterStreamHandler"
        );
        assert_eq!(
            resolve(&mut guest, b"So20FlutterStreamHandler_So8NSObjectCXc"),
            composition
        );
        let string = guest.data("_$sSSN");
        let dictionary = resolve(&mut guest, b"SDySSSo20FlutterStreamHandler_So8NSObjectCXcG");
        assert_eq!(guest.read_words(dictionary + 16, 2), [string, composition]);

        // `AnyObject & Handler` for an `@objc` protocol declared in Swift, and two
        // Objective-C protocols with `p`, which are class-bound too.
        let objc = resolve(&mut guest, b"1t7Handler_Xl");
        assert_eq!(read_u32(&guest.host, objc + 8).unwrap(), 0);
        assert_eq!(
            type_name(&guest.state.casts, &guest.host, objc, true).unwrap(),
            "_TtP1t7Handler_"
        );
        let pair = resolve(&mut guest, b"So9NSCopying_So8NSCodingp");
        assert_eq!(read_u32(&guest.host, pair + 8).unwrap(), 0);
        assert_eq!(read_u32(&guest.host, pair + 12).unwrap(), 2);
        // `Error` keeps its special representation.
        let error = resolve(&mut guest, b"s5Error_p");
        assert_eq!(
            read_u32(&guest.host, error + 8).unwrap(),
            EXISTENTIAL_CLASS_CONSTRAINT_ANY | (SPECIAL_PROTOCOL_ERROR << 24) | 1
        );

        // A class-constrained Swift protocol, by symbolic reference, adds a witness
        // table to a class existential; one that is not class-constrained makes an
        // opaque existential with the table after the type.
        for (flags, suffix) in [(0, &b"_Xl"[..]), (1 << 16, b"_p")] {
            let module = guest.context(CONTEXT_MODULE, 0, "Fixture", 0);
            let descriptor = guest.context(CONTEXT_PROTOCOL | flags, module, "Delegate", 0);
            let mut name = vec![1, 0, 0, 0, 0];
            name.extend_from_slice(suffix);
            let address = guest.alloc(&name);
            guest.relative(address + 1, descriptor);
            let result = guest.run(
                GET_TYPE,
                regs(&[address, name.len() as u64, 0, 0]),
                &mut ignore,
            );
            if flags == 0 {
                let metadata = result.unwrap()[0];
                assert_eq!(read_u32(&guest.host, metadata + 8).unwrap(), 1);
                assert_eq!(guest.host.read_u64(metadata + 16).unwrap(), descriptor);
                assert_eq!(
                    type_name(&guest.state.casts, &guest.host, metadata, true).unwrap(),
                    "Fixture.Delegate"
                );
                // Copies move the witness table along with the retained reference.
                let vwt = guest.host.read_u64(metadata - 8).unwrap();
                assert_eq!(guest.host.read_u64(vwt + VWT_SIZE).unwrap(), 16);
                let src = guest.words(&[0x5000, 0x7777]);
                let dest = guest.words(&[0, 0]);
                guest
                    .witness_call(metadata, VWT_INIT_COPY, &[dest, src, metadata])
                    .unwrap();
                assert_eq!(guest.read_words(dest, 2), [0x5000, 0x7777]);
                assert_eq!(guest.called(guest.stub(UNKNOWN_RETAIN)), [0x5000]);
            } else {
                let metadata = result.unwrap()[0];
                assert_eq!(
                    read_u32(&guest.host, metadata + 8).unwrap(),
                    EXISTENTIAL_CLASS_CONSTRAINT_ANY | 1
                );
                let vwt = guest.host.read_u64(metadata - 8).unwrap();
                assert_eq!(guest.host.read_u64(vwt + VWT_SIZE).unwrap(), 40);
            }
        }

        // Casts check the superclass and each protocol, including inherited ones.
        let handler = objc_protocol_record(&mut guest, "FlutterStreamHandler", &[]);
        let derived = objc_protocol_record(&mut guest, "TickHandler", &[handler]);
        let conforming = guest.class("_TtC7Fixture10TickStream", root, true);
        adopt(&mut guest, conforming, &[derived]);
        let unrelated = guest.class("NSNull", 0, false);
        adopt(&mut guest, unrelated, &[handler]);
        let any = guest.data(ANY_SYMBOL) + 8;
        let dest = guest.host.alloc(8).unwrap();
        for (class, expected) in [(conforming, 1), (root, 0), (unrelated, 0)] {
            let object = guest.object(class);
            let metadata = if class == conforming {
                class
            } else {
                guest.wrapper(class)
            };
            let src = guest.any(object, metadata);
            guest.u64(dest, 0);
            let x = guest
                .run(
                    DYNAMIC_CAST,
                    regs(&[dest, src, any, composition, 6]),
                    &mut ignore,
                )
                .unwrap();
            assert_eq!(x[0], expected, "class {class:#x}");
            if expected == 1 {
                assert_eq!(guest.host.read_u64(dest).unwrap(), object);
            }
        }
        // A value that bridges to a Foundation object cannot adopt the protocol.
        let int = guest.data("_$sSiN");
        let src = guest.any(5, int);
        let x = guest
            .run(
                DYNAMIC_CAST,
                regs(&[dest, src, any, composition, 0]),
                &mut ignore,
            )
            .unwrap();
        assert_eq!(x[0], 0);
    }

    /// A conformance record of `protocol` for the type `reference` (a descriptor, or
    /// an Objective-C class name with `kind` 2), with the witness table `pattern`.
    fn conformance_record(
        guest: &mut Guest,
        protocol: u64,
        kind: u32,
        reference: u64,
        pattern: u64,
        flags: u32,
    ) -> u64 {
        let record = guest.host.alloc(32).unwrap();
        guest.relative(record, protocol);
        guest.relative(record + 4, reference);
        guest.relative(record + 8, pattern);
        guest.u32(record + 12, flags | (kind << 3));
        record
    }

    /// Lists records in an image section of relative pointers.
    fn section(guest: &mut Guest, name: &[u8], records: &[u64]) {
        let start = guest.host.alloc(4 * records.len()).unwrap();
        for (index, &record) in records.iter().enumerate() {
            guest.relative(start + 4 * index as u64, record);
        }
        guest
            .host
            .sections
            .insert(name.to_vec(), vec![(start, 4 * records.len() as u64)]);
    }

    #[test]
    fn conditional_standard_library_and_error_conformances() {
        let mut guest = guest();
        guest.faked.clear();
        let module = guest.context(CONTEXT_MODULE, 0, "Fixture", 0);
        let greeter = guest.context(CONTEXT_PROTOCOL | (1 << 16), module, "Greeter", 0);
        guest.u32(greeter + 16, 1);
        guest.u32(greeter + PROTOCOL_HEADER, REQUIREMENT_METHOD | REQUIREMENT_INSTANCE);
        let small_descriptor = guest.context(CONTEXT_STRUCT, module, "Small", 0);
        let small_vwt = guest.vwt(8, 7, 0);
        let small = guest.value_type(KIND_STRUCT, small_vwt, small_descriptor);
        let plain_descriptor = guest.context(CONTEXT_STRUCT, module, "Plain", 0);
        let plain_vwt = guest.vwt(8, 7, 0);
        let plain = guest.value_type(KIND_STRUCT, plain_vwt, plain_descriptor);
        let greet = GUEST_CODE + 0x100;
        let small_table = guest.words(&[0, greet]);
        let small_record = conformance_record(&mut guest, greeter, 0, small_descriptor, small_table, 0);
        let error_table = guest.words(&[0, 0, 0, 0, 0]);
        let error_protocol = guest.state.casts.error_protocol;
        // The Error protocol is in another image: an indirect reference (low bit).
        let error_slot = guest.words(&[error_protocol]);
        let error_record =
            conformance_record(&mut guest, error_slot, 0, small_descriptor, error_table, 0);
        let raw = read_u32(&guest.host, error_record).unwrap();
        guest.u32(error_record, raw | 1);
        // `extension Array: Greeter where Element: Greeter`: one conditional
        // requirement that passes a witness table, then a two-word pattern.
        // Array's descriptor is in another image, so through a pointer slot.
        let array_descriptor = guest.data("_$sSaMn");
        let array_slot = guest.words(&[array_descriptor]);
        let array_pattern = guest.words(&[0, greet + 8]);
        let record = guest.host.alloc(48).unwrap();
        guest.relative(record, greeter);
        guest.relative(record + 4, array_slot);
        guest.relative(record + 8, array_pattern);
        guest.u32(record + 12, CONFORMANCE_GENERIC_TABLE | (1 << 8) | (1 << 3));
        guest.u32(record + 16, 0x80);
        let parameter = guest.c_string("x");
        guest.relative(record + 20, parameter);
        guest.relative(record + 24, greeter);
        guest.u32(record + 28, 2);
        section(
            &mut guest,
            b"__swift5_proto",
            &[small_record, error_record, record],
        );
        section(&mut guest, b"__swift5_protos", &[greeter]);

        let small_array =
            super::super::collections::array_metadata(&mut guest.state, &mut guest.host, small)
                .unwrap();
        let plain_array =
            super::super::collections::array_metadata(&mut guest.state, &mut guest.host, plain)
                .unwrap();
        let x = guest
            .run(conformances::CONFORMS_TO_PROTOCOL[0], regs(&[small_array, greeter]), &mut ignore)
            .unwrap();
        let table = x[0];
        assert_ne!(table, 0, "[Small] conforms to Greeter");
        assert_eq!(guest.read_words(table, 2), [record, greet + 8]);
        // The conditional requirement's table sits before the instantiated table.
        assert_eq!(guest.host.read_u64(table - 8).unwrap(), small_table);
        let x = guest
            .run(conformances::CONFORMS_TO_PROTOCOL[0], regs(&[plain_array, greeter]), &mut ignore)
            .unwrap();
        assert_eq!(x[0], 0, "[Plain] does not meet the condition");

        // The standard library's conformances: Int is Hashable and
        // CustomStringConvertible, a struct of the app is neither.
        let int = guest.data("_$sSiN");
        let hashable = guest.data("_$sSHMp");
        let describable = guest.data("_$ss23CustomStringConvertibleMp");
        for (metadata, protocol, expected) in [
            (int, hashable, guest.data("_$sSiSHsWP")),
            (int, describable, guest.data("_$sSis23CustomStringConvertiblesWP")),
            (plain, hashable, 0),
        ] {
            let x = guest
                .run(conformances::CONFORMS_TO_PROTOCOL[0], regs(&[metadata, protocol]), &mut ignore)
                .unwrap();
            assert_eq!(x[0], expected);
        }
        // `as? AnyHashable` stores the value, its type, and its Hashable table.
        let any = guest.data(ANY_SYMBOL) + 8;
        let any_hashable = guest.data(stdlib::ANY_HASHABLE_METADATA);
        let src = guest.any(42, int);
        let dest = guest.words(&[0; 5]);
        let x = guest
            .run(DYNAMIC_CAST, regs(&[dest, src, any, any_hashable, 0]), &mut ignore)
            .unwrap();
        assert_eq!(x[0], 1);
        assert_eq!(
            guest.read_words(dest, 5),
            [42, 0, 0, int, guest.data("_$sSiSHsWP")]
        );
        // The dispatch thunk of `description` calls the witness in the table.
        let value = guest.words(&[42]);
        let mut registers = regs(&[int, guest.data("_$sSis23CustomStringConvertiblesWP")]);
        registers[20] = value;
        let x = guest
            .run("_$ss23CustomStringConvertibleP11descriptionSSvgTj", registers, &mut ignore)
            .unwrap();
        assert_eq!(abi::read_string(&guest.host, [x[0], x[1]]).unwrap(), b"42");

        // A value that conforms to Error casts to `any Error` in a new error box.
        let error = existential_metadata(
            &mut guest.state.casts,
            &mut guest.host,
            &[error_protocol],
            None,
            false,
        )
        .unwrap();
        // Taking the value moves its bits; a copy would call its witness.
        let src = guest.any(7, small);
        let dest = guest.words(&[0]);
        let x = guest
            .run(DYNAMIC_CAST, regs(&[dest, src, any, error, CAST_TAKE_ON_SUCCESS]), &mut ignore)
            .unwrap();
        assert_eq!(x[0], 1);
        let boxed = guest.host.read_u64(dest).unwrap();
        assert_ne!(boxed, 0, "the error box");
        assert_eq!(
            guest.host.read_u64(boxed).unwrap(),
            guest.state.casts.swift_error_class
        );
        assert_eq!(guest.read_words(boxed + SWIFT_ERROR_TYPE, 2), [small, error_table]);
        assert_eq!(guest.host.read_u64(boxed + SWIFT_ERROR_HEADER).unwrap(), 7);
        // Casting the box back out finds the value.
        let back = guest.words(&[0]);
        let x = guest
            .run(DYNAMIC_CAST, regs(&[back, dest, error, small, 0]), &mut ignore)
            .unwrap();
        assert_eq!(x[0], 1);
        let copies = guest.called_with(guest.witness(small, VWT_INIT_COPY));
        assert_eq!(copies[0][..3], [back, boxed + SWIFT_ERROR_HEADER, small]);
        // swift_allocError makes the same box and returns the value's address.
        let x = guest
            .run(stdlib::ALLOC_ERROR, regs(&[small, error_table, 0, 0]), &mut ignore)
            .unwrap();
        assert_eq!(x[1], x[0] + SWIFT_ERROR_HEADER);

        // A class-bound composition of three Swift protocols holds three tables.
        let protocols: Vec<u64> = (0..3)
            .map(|index| guest.context(CONTEXT_PROTOCOL, module, &format!("P{index}"), 0))
            .collect();
        let three =
            existential_metadata(&mut guest.state.casts, &mut guest.host, &protocols, None, true)
                .unwrap();
        let vwt = guest.host.read_u64(three - 8).unwrap();
        assert_eq!(guest.host.read_u64(vwt + VWT_SIZE).unwrap(), 32);
    }

    #[test]
    fn swift_protocol_conformances_cast_into_existentials() {
        let mut guest = guest();
        guest.faked.clear();
        let module = guest.context(CONTEXT_MODULE, 0, "Fixture", 0);
        // `protocol Greeter { func greet() -> String }`: not class-constrained.
        let greeter = guest.context(CONTEXT_PROTOCOL | (1 << 16), module, "Greeter", 0);
        guest.u32(greeter + 16, 1);
        guest.u32(greeter + PROTOCOL_HEADER, REQUIREMENT_METHOD | REQUIREMENT_INSTANCE);
        let other = guest.context(CONTEXT_PROTOCOL | (1 << 16), module, "Other", 0);

        let small_descriptor = guest.context(CONTEXT_STRUCT, module, "Small", 0);
        let small_vwt = guest.vwt(8, 7, 0);
        let small = guest.value_type(KIND_STRUCT, small_vwt, small_descriptor);
        // 40 bytes: too large for the inline buffer.
        let large_descriptor = guest.context(CONTEXT_STRUCT, module, "Large", 0);
        let large_vwt = guest.vwt(40, 7 | VW_NON_INLINE, 0);
        let large = guest.value_type(KIND_STRUCT, large_vwt, large_descriptor);
        let plain_descriptor = guest.context(CONTEXT_STRUCT, module, "Plain", 0);
        let plain_vwt = guest.vwt(8, 7, 0);
        let plain = guest.value_type(KIND_STRUCT, plain_vwt, plain_descriptor);
        // A Swift class, its subclass, and an Objective-C class conforming by name.
        let base_descriptor = guest.context(CONTEXT_CLASS, module, "Base", 0);
        let base = guest.class("_TtC7Fixture4Base", 0, true);
        guest.u64(base + 64, base_descriptor);
        let derived = guest.class("_TtC7Fixture7Derived", base, true);
        let objc = guest.class("ObjCGreeter", 0, false);
        let objc_metadata = guest.wrapper(objc);

        let greet = GUEST_CODE + 0x100;
        let small_table = guest.words(&[0, greet]);
        let base_table = guest.words(&[0, greet + 8]);
        let objc_table = guest.words(&[0, greet + 16]);
        let large_pattern = guest.words(&[0, greet + 24]);
        let small_record = conformance_record(&mut guest, greeter, 0, small_descriptor, small_table, 0);
        // Large's table is generic: swift_getWitnessTable instantiates it from the
        // pattern (two words, no private data, no instantiator).
        let large_record = conformance_record(
            &mut guest,
            greeter,
            0,
            large_descriptor,
            large_pattern,
            CONFORMANCE_GENERIC_TABLE,
        );
        guest.u32(large_record + 16, 2);
        // Base's descriptor through a pointer slot (an indirect reference).
        let slot = guest.words(&[base_descriptor]);
        let base_record = conformance_record(&mut guest, greeter, 1, slot, base_table, 0);
        let objc_name = guest.c_string("ObjCGreeter");
        let objc_record = conformance_record(&mut guest, greeter, 2, objc_name, objc_table, 0);
        let plain_record = conformance_record(&mut guest, other, 0, plain_descriptor, small_table, 0);
        section(
            &mut guest,
            b"__swift5_proto",
            &[small_record, large_record, base_record, objc_record, plain_record],
        );
        section(&mut guest, b"__swift5_protos", &[greeter, other]);

        // swift_conformsToProtocol finds each conformance, inherited ones too.
        for (metadata, expected) in [
            (small, small_table),
            (derived, base_table),
            (base, base_table),
            (objc_metadata, objc_table),
            (plain, 0),
        ] {
            let x = guest
                .run(conformances::CONFORMS_TO_PROTOCOL[0], regs(&[metadata, greeter]), &mut ignore)
                .unwrap();
            assert_eq!(x[0], expected, "metadata {metadata:#x}");
        }
        let x = guest
            .run(conformances::CONFORMS_TO_PROTOCOL[0], regs(&[large, greeter]), &mut ignore)
            .unwrap();
        let large_table = x[0];
        assert_eq!(guest.read_words(large_table, 2), [large_record, greet + 24]);
        assert_eq!(
            guest.state.casts.conformances.get(&(plain, greeter)),
            Some(&None),
            "misses are cached"
        );

        // `Greeter` by symbolic reference and by name: an opaque existential with one
        // witness table, which Any's value witnesses copy as 40 bytes.
        let mut name = vec![1, 0, 0, 0, 0];
        name.extend_from_slice(b"_p");
        let address = guest.alloc(&name);
        guest.relative(address + 1, greeter);
        let existential = guest
            .run(GET_TYPE, regs(&[address, name.len() as u64, 0, 0]), &mut ignore)
            .unwrap()[0];
        assert_eq!(
            read_u32(&guest.host, existential + 8).unwrap(),
            EXISTENTIAL_CLASS_CONSTRAINT_ANY | 1
        );
        assert_eq!(resolve(&mut guest, b"7Fixture7Greeter_p"), existential);
        let list = guest.words(&[greeter]);
        let x = guest
            .run(
                conformances::GET_EXISTENTIAL_METADATA,
                regs(&[1, 0, 1, list]),
                &mut ignore,
            )
            .unwrap();
        assert_eq!(x[0], existential);
        let vwt = guest.host.read_u64(existential - 8).unwrap();
        assert_eq!(guest.host.read_u64(vwt + VWT_SIZE).unwrap(), 40);

        // Any holding a Small casts to Greeter with Small's witness table.
        let any = guest.data(ANY_SYMBOL) + 8;
        let dest = guest.words(&[0; 5]);
        let src = guest.any(0x42, small);
        let x = guest
            .run(DYNAMIC_CAST, regs(&[dest, src, any, existential, 6]), &mut ignore)
            .unwrap();
        assert_eq!(x[0], 1);
        assert_eq!(guest.read_words(dest, 5), [0x42, 0, 0, small, small_table]);
        let copy = guest.words(&[0; 5]);
        guest
            .witness_call(existential, VWT_INIT_COPY, &[copy, dest, existential])
            .unwrap();
        assert_eq!(guest.read_words(copy + 24, 2), [small, small_table]);
        let copies: Vec<_> = guest
            .called_with(guest.witness(small, VWT_INIT_COPY))
            .iter()
            .map(|args| args[..3].to_vec())
            .collect();
        assert_eq!(copies, [[copy, dest, small]], "the value copies through its own witnesses");

        // A Large value boxes: swift_allocBox, then a copy into the box, with the
        // instantiated generic witness table after the type.
        let value = guest.words(&[1, 2, 3, 4, 5]);
        let dest = guest.words(&[0; 5]);
        let x = guest
            .run(DYNAMIC_CAST, regs(&[dest, value, large, existential, 0]), &mut ignore)
            .unwrap();
        assert_eq!(x[0], 1);
        let boxed = guest.host.read_u64(dest).unwrap();
        assert_ne!(boxed, 0);
        assert_eq!(guest.read_words(dest + 24, 2), [large, large_table]);
        let copies: Vec<_> = guest
            .called_with(guest.witness(large, VWT_INIT_COPY))
            .iter()
            .map(|args| args[..3].to_vec())
            .collect();
        assert_eq!(copies, [[boxed + 16, value, large]]);
        // The boxed value opens at its box offset.
        let opened = open_existential(&mut guest.state.casts, &mut guest.host, dest, existential)
            .unwrap();
        assert_eq!((opened.value, opened.metadata, opened.boxed), (boxed + 16, large, true));

        // A type without the conformance fails, and so does Any holding a string.
        let src = guest.any(0x42, plain);
        let x = guest
            .run(DYNAMIC_CAST, regs(&[dest, src, any, existential, 0]), &mut ignore)
            .unwrap();
        assert_eq!(x[0], 0);

        // `AnyObject & Greeter` holds the reference and then the witness table; an
        // instance of a subclass casts with its superclass's conformance.
        let mut name = vec![1, 0, 0, 0, 0];
        name.extend_from_slice(b"_Xl");
        let address = guest.alloc(&name);
        guest.relative(address + 1, greeter);
        let class_bound = guest
            .run(GET_TYPE, regs(&[address, name.len() as u64, 0, 0]), &mut ignore)
            .unwrap()[0];
        assert_eq!(read_u32(&guest.host, class_bound + 8).unwrap(), 1);
        for (class, table) in [(derived, base_table), (objc, objc_table)] {
            let object = guest.object(class);
            let metadata = if class == objc { objc_metadata } else { class };
            let src = guest.any(object, metadata);
            let dest = guest.words(&[0; 2]);
            let x = guest
                .run(DYNAMIC_CAST, regs(&[dest, src, any, class_bound, 0]), &mut ignore)
                .unwrap();
            assert_eq!(x[0], 1, "class {class:#x}");
            assert_eq!(guest.read_words(dest, 2), [object, table]);
        }
        // A value type is never class-bound.
        let src = guest.any(0x42, small);
        let x = guest
            .run(DYNAMIC_CAST, regs(&[dest, src, any, class_bound, 0]), &mut ignore)
            .unwrap();
        assert_eq!(x[0], 0);
    }

    #[test]
    fn tuple_names_resolve_to_tuple_metadata() {
        let mut guest = guest();
        guest.faked.clear();
        let string = guest.data("_$sSSN");
        let any = guest.data(ANY_SYMBOL) + 8;
        let tuple = resolve(&mut guest, b"SS_ypt");
        assert_eq!(guest.read_words(tuple, 3), [KIND_TUPLE, 2, 0]);
        assert_eq!(guest.read_words(tuple + 24, 4), [string, 0, any, 16]);
        let vwt = guest.host.read_u64(tuple - 8).unwrap();
        assert_eq!(guest.read_words(vwt + VWT_SIZE, 2), [48, 48]);
        let flags = read_u32(&guest.host, vwt + VWT_FLAGS).unwrap();
        assert_eq!(flags, 7 | VW_NON_POD | VW_NON_INLINE);
        assert_eq!(
            read_u32(&guest.host, vwt + VWT_EXTRA_INHABITANTS).unwrap(),
            POINTER_EXTRA_INHABITANTS
        );
        // Tuples are unique per element list and labels.
        assert_eq!(resolve(&mut guest, b"SS_ypt"), tuple);
        let labeled = resolve(&mut guest, b"3keySS_5valueypt");
        assert_ne!(labeled, tuple);
        let labels = guest.host.read_u64(labeled + 16).unwrap();
        assert_eq!(guest.host.read_c_string(labels).unwrap(), b"key value ");
        assert_eq!(
            type_name(&guest.state.casts, &guest.host, string, true).unwrap(),
            "Swift.String"
        );

        // A tuple inside generic arguments, and `_` between nested argument lists.
        let array = resolve(&mut guest, b"SaySS_yptG");
        assert_eq!(guest.host.read_u64(array + 16).unwrap(), tuple);
        let dictionary = resolve(&mut guest, b"SDySSyp_G");
        assert_eq!(guest.read_words(dictionary + 16, 2), [string, any]);
        assert_eq!(
            type_name(&guest.state.casts, &guest.host, dictionary, true).unwrap(),
            "Swift.Dictionary<Swift.String, Any>"
        );
        let set = resolve(&mut guest, b"ShySSG");
        assert_eq!(guest.host.read_u64(set + 16).unwrap(), string);
        let empty = resolve(&mut guest, b"yt");
        assert_eq!(guest.read_words(empty, 2), [KIND_TUPLE, 0]);
    }

    #[test]
    fn repeated_standard_types_and_data_bridge() {
        let mut guest = guest();
        guest.faked.clear();
        let string = guest.data("_$sSSN");
        // `S2S` is String twice, so this is `[String: String]`.
        let dictionary = resolve(&mut guest, b"SDyS2SG");
        assert_eq!(guest.read_words(dictionary + 16, 2), [string, string]);
        let zero_repeats = guest.alloc(b"S0S");
        assert!(
            guest
                .run(GET_TYPE, regs(&[zero_repeats, 3, 0, 0]), &mut ignore)
                .is_err()
        );

        // Data becomes NSData, and Optional<Data>.none becomes NSNull.
        let data = guest.data(DATA_METADATA);
        let inline: Vec<u8> = [u64::from_le_bytes(*b"keychain"), 8 << 48]
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect();
        let value = guest.alloc(&inline);
        let x = guest
            .run(BRIDGE_ANYTHING_TO_OBJC, regs(&[value, data]), &mut ignore)
            .unwrap();
        assert_eq!(
            guest.host.nsdata_bytes(x[0]).unwrap(),
            b"keychain".to_vec()
        );
        assert!(is_foundation_data(&guest.host, data).unwrap());
        assert!(!is_foundation_data(&guest.host, string).unwrap());
        let none: Vec<u8> = [0_u64, DATA_NONE_TAG]
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect();
        let none = guest.alloc(&none);
        assert!(optional_is_nil(&guest.host, none, data).unwrap());
        assert!(!optional_is_nil(&guest.host, value, data).unwrap());
        let slot = guest.alloc(&[0xaa; 16]);
        store_nil(&mut guest.host, slot, data).unwrap();
        assert_eq!(guest.read_words(slot, 2), [0, DATA_NONE_TAG]);
    }

    #[test]
    fn tuple_witnesses_forward_to_each_element() {
        let mut guest = guest();
        let small_vwt = guest.vwt(1, 0, 254);
        let small = guest.value_type(KIND_STRUCT, small_vwt, 0);
        let large_vwt = guest.vwt(16, 7 | VW_NON_POD, POINTER_EXTRA_INHABITANTS);
        let large = guest.value_type(KIND_STRUCT, large_vwt, 0);
        let tuple = tuple_metadata(
            &mut guest.state.casts,
            &mut guest.host,
            &[small, large],
            None,
        )
        .unwrap();
        // The second element is aligned to 8 bytes.
        assert_eq!(guest.read_words(tuple + 24, 4), [small, 0, large, 8]);
        let vwt = guest.host.read_u64(tuple - 8).unwrap();
        assert_eq!(guest.read_words(vwt + VWT_SIZE, 2), [24, 24]);

        let [dest, src] = [guest.words(&[0; 3]), guest.words(&[0; 3])];
        let x = guest
            .witness_call(tuple, VWT_INIT_COPY, &[dest, src, tuple])
            .unwrap();
        assert_eq!(x[0], dest);
        let first = guest.called_with(guest.witness(small, VWT_INIT_COPY));
        assert_eq!(first[0][..3], [dest, src, small]);
        let second = guest.called_with(guest.witness(large, VWT_INIT_COPY));
        assert_eq!(second[0][..3], [dest + 8, src + 8, large]);
        guest
            .witness_call(tuple, VWT_DESTROY, &[dest, tuple])
            .unwrap();
        let destroyed = guest.called_with(guest.witness(large, VWT_DESTROY));
        assert_eq!(destroyed[0][..2], [dest + 8, large]);

        // Enum tags come from the element with the most extra inhabitants.
        let get_tag = guest.witness(large, VWT_GET_TAG);
        let name = guest.state.stubs[&guest.witness(tuple, VWT_GET_TAG)];
        let mut respond = |target: u64, x: &mut [u64; 32], _: &mut TestHost| {
            if target == get_tag {
                x[0] = 0xffff_ffff_0000_0003;
            }
        };
        let x = guest
            .run(name, regs(&[dest, 1, tuple]), &mut respond)
            .unwrap();
        assert_eq!(x[0], 3);
        assert_eq!(guest.called_with(get_tag)[0][..3], [dest + 8, 1, large]);

        // Without extra inhabitants, a tag byte follows the payload.
        let plain_vwt = guest.vwt(8, 7, 0);
        let plain = guest.value_type(KIND_STRUCT, plain_vwt, 0);
        let pair = tuple_metadata(
            &mut guest.state.casts,
            &mut guest.host,
            &[plain, plain],
            None,
        )
        .unwrap();
        let value = guest.words(&[5, 6, 0]);
        guest
            .witness_call(pair, VWT_STORE_TAG, &[value, 1, 1, pair])
            .unwrap();
        assert_eq!(guest.read_words(value, 3), [5, 6, 1]);
        let x = guest
            .witness_call(pair, VWT_GET_TAG, &[value, 1, pair])
            .unwrap();
        assert_eq!(x[0], 1);
    }

    #[test]
    fn never_has_metadata_and_an_error_conformance() {
        let mut guest = guest();
        let never = guest.data(NEVER_METADATA);
        assert_eq!(guest.host.read_u64(never).unwrap(), KIND_ENUM);
        let vwt = guest.host.read_u64(never - 8).unwrap();
        assert_eq!(guest.read_words(vwt + VWT_SIZE, 2), [0, 1]);
        assert_eq!(
            type_name(&guest.state.casts, &guest.host, never, true).unwrap(),
            "Swift.Never"
        );
        let table = guest.data(NEVER_ERROR_TABLE);
        assert_eq!(
            guest.host.read_u64(table).unwrap(),
            guest.data(NEVER_ERROR_CONFORMANCE)
        );
        assert_eq!(
            guest.host.read_u64(table + 8).unwrap(),
            guest.stub(ERROR_DOMAIN)
        );

        guest.run(WILL_THROW, regs(&[0x10]), &mut ignore).unwrap();
        let file = guest.alloc(b"Plugin.swift");
        let error = guest
            .run(UNEXPECTED_ERROR, regs(&[0, file, 12, 1, 7]), &mut ignore)
            .unwrap_err();
        assert!(error.contains("'try!'"), "{error}");
        assert!(error.contains("Plugin.swift, line 7"), "{error}");
    }

    #[test]
    fn nsnumbers_cast_to_bool_and_double_only_when_exact() {
        let mut guest = guest();
        let boolean = guest.data("_$sSbN");
        let double = guest.data("_$sSdN");
        let root = guest.class("NSObject", 0, false);
        let number = guest.class("NSNumber", root, false);
        let wrapper = guest.wrapper(number);
        let any = guest.data(ANY_SYMBOL) + 8;
        let dest = guest.words(&[0]);
        for (value, as_bool, as_double) in [
            (FakeObject::Bool(true), Some(1), Some(1.0)),
            (FakeObject::Number(0), Some(0), Some(0.0)),
            (FakeObject::Number(42), None, Some(42.0)),
            (FakeObject::Double(2.5), None, Some(2.5)),
            (FakeObject::Number(i64::MAX), None, None),
        ] {
            let object = guest.host.object(value.clone());
            // The object's isa, which casts read to find its class.
            guest.host.map(object, &number.to_le_bytes());
            let src = guest.any(object, wrapper);
            let x = guest
                .run(
                    DYNAMIC_CAST,
                    regs(&[dest, src, any, boolean, 0]),
                    &mut ignore,
                )
                .unwrap();
            assert_eq!(x[0], u64::from(as_bool.is_some()), "{value:?} as Bool");
            if let Some(expected) = as_bool {
                assert_eq!(guest.host.read(dest, 1).unwrap(), [expected]);
            }
            let x = guest
                .run(
                    DYNAMIC_CAST,
                    regs(&[dest, src, any, double, 0]),
                    &mut ignore,
                )
                .unwrap();
            assert_eq!(x[0], u64::from(as_double.is_some()), "{value:?} as Double");
            if let Some(expected) = as_double {
                let bits = guest.host.read_u64(dest).unwrap();
                assert_eq!(f64::from_bits(bits), expected);
            }
        }
    }

    #[test]
    fn bools_doubles_and_dictionaries_bridge_to_foundation_objects() {
        let mut guest = guest();
        let boolean = guest.data("_$sSbN");
        let double = guest.data("_$sSdN");
        let string = guest.data("_$sSSN");
        let int = guest.data("_$sSiN");

        let flag = guest.alloc(&[1]);
        let x = guest
            .run(BRIDGE_ANYTHING_TO_OBJC, regs(&[flag, boolean]), &mut ignore)
            .unwrap();
        assert_eq!(guest.host.objc[&x[0]].0, FakeObject::Bool(true));
        let ratio = guest.words(&[2.5_f64.to_bits()]);
        let x = guest
            .run(BRIDGE_ANYTHING_TO_OBJC, regs(&[ratio, double]), &mut ignore)
            .unwrap();
        assert_eq!(guest.host.objc[&x[0]].0, FakeObject::Double(2.5));

        // [String: Int] bridges each key and value, then builds the dictionary.
        let mut entries = Vec::new();
        for (key, value) in [("a", 1_i64), ("b", 2)] {
            let words = abi::make_string(&mut guest.host, key.as_bytes()).unwrap();
            let key: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
            entries.push((key, value.to_le_bytes().to_vec()));
        }
        let storage =
            super::super::hashed::build(&guest.state, &mut guest.host, string, int, &entries)
                .unwrap();
        let metadata =
            super::super::hashed::metadata(&mut guest.state, &mut guest.host, string, int, false)
                .unwrap();
        let value = guest.words(&[storage]);
        let [to_string, to_number] = [guest.stub(STRING_TO_NSSTRING), guest.stub(INT_TO_NSNUMBER)];
        let mut respond = |target: u64, x: &mut [u64; 32], host: &mut TestHost| {
            x[0] = if target == to_string {
                let text = abi::read_string(host, [x[0], x[1]]).unwrap();
                host.object(FakeObject::String(text))
            } else {
                assert_eq!(target, to_number);
                host.object(FakeObject::Number(x[0] as i64))
            };
        };
        let x = guest
            .run(
                BRIDGE_ANYTHING_TO_OBJC,
                regs(&[value, metadata]),
                &mut respond,
            )
            .unwrap();
        let FakeObject::Dictionary(pairs) = guest.host.objc[&x[0]].0.clone() else {
            panic!("Expected an NSDictionary.");
        };
        let mut pairs: Vec<_> = pairs
            .into_iter()
            .map(|(key, value)| {
                (
                    guest.host.objc[&key].0.clone(),
                    guest.host.objc[&value].0.clone(),
                )
            })
            .collect();
        pairs.sort_by_key(|(key, _)| format!("{key:?}"));
        assert_eq!(
            pairs,
            [
                (FakeObject::String(b"a".to_vec()), FakeObject::Number(1)),
                (FakeObject::String(b"b".to_vec()), FakeObject::Number(2)),
            ]
        );
    }

    #[test]
    fn nsdictionaries_cast_to_swift_dictionaries() {
        let mut guest = guest();
        guest.faked.clear();
        let string = guest.data("_$sSSN");
        let any = guest.data(ANY_SYMBOL) + 8;
        let root = guest.class("NSObject", 0, false);
        let number = guest.class("NSNumber", root, false);
        let dictionary = guest.class("NSDictionary", root, false);
        let key = guest
            .host
            .object(FakeObject::String(b"flutter.count".to_vec()));
        let value = guest.host.object(FakeObject::Number(3));
        guest.host.map(value, &number.to_le_bytes());
        let object = guest
            .host
            .object(FakeObject::Dictionary(vec![(key, value)]));
        guest.host.map(object, &dictionary.to_le_bytes());
        let wrapper = guest.wrapper(dictionary);
        let src = guest.any(object, wrapper);
        let target =
            super::super::hashed::metadata(&mut guest.state, &mut guest.host, string, any, false)
                .unwrap();
        let dest = guest.words(&[0]);
        let x = guest
            .run(
                DYNAMIC_CAST,
                regs(&[dest, src, any, target, 0]),
                &mut ignore,
            )
            .unwrap();
        assert_eq!(x[0], 1);
        let storage = guest.host.read_u64(dest).unwrap();
        let entries = super::super::hashed::entries(&guest.host, storage, string, any).unwrap();
        assert_eq!(entries.len(), 1);
        let (key, item) = entries[0];
        let words = guest.read_words(key, 2);
        assert_eq!(
            abi::read_string(&guest.host, [words[0], words[1]]).unwrap(),
            b"flutter.count"
        );
        // The value is an Any holding the NSNumber with its class wrapper.
        let number_wrapper = guest.wrapper(number);
        assert_eq!(guest.read_words(item, 4), [value, 0, 0, number_wrapper]);
    }

    #[test]
    fn nsdictionaries_bridge_to_dictionaries_keyed_by_object_newtypes() {
        // The stock app delegate's launch options: [UIApplication.LaunchOptionsKey: Any],
        // whose key is an imported struct around an NSString.
        let mut guest = guest();
        guest.faked.clear();
        let any = guest.data(ANY_SYMBOL) + 8;
        let launch_key = object_newtype(&mut guest, "UIApplicationLaunchOptionsKey", 0);
        let key = guest
            .host
            .object(FakeObject::String(b"UIApplicationLaunchOptionsURLKey".to_vec()));
        let root = guest.class("NSObject", 0, false);
        let url = guest.host.object(FakeObject::Url(b"ycode://open".to_vec()));
        guest.host.map(url, &root.to_le_bytes());
        let object = guest.host.object(FakeObject::Dictionary(vec![(key, url)]));
        let x = guest
            .run(
                DICTIONARY_FROM_NSDICTIONARY,
                regs(&[object, launch_key, any]),
                &mut ignore,
            )
            .unwrap();
        let entries =
            super::super::hashed::entries(&guest.host, x[0], launch_key, any).unwrap();
        assert_eq!(entries.len(), 1);
        let (stored_key, item) = entries[0];
        // The key is the NSString itself, retained, and the value an Any of the URL.
        assert_eq!(guest.host.read_u64(stored_key).unwrap(), key);
        assert_eq!(guest.host.objc[&key].1, 2);
        assert_eq!(guest.host.read_u64(item).unwrap(), url);
    }

    #[test]
    fn casts_objects_to_objective_c_classes() {
        const REGION: u64 = 0x4000_0000;
        let [class, superclass, unrelated, object] =
            [REGION, REGION + 0x40, REGION + 0x80, REGION + 0x100];
        let map = |_: &mut SwiftState, host: &mut TestHost| {
            host.map(REGION, &[0; 0x200]);
            host.write_u64(class + 8, superclass).unwrap();
            host.write_u64(object, class).unwrap();
        };
        let cast = "_swift_dynamicCastObjCClass";
        for (target, expected) in [(class, object), (superclass, object), (unrelated, 0)] {
            let (result, x, ..) = super::super::test_support::run(cast, &[object, target], map);
            result.unwrap();
            assert_eq!(x[0], expected);
        }
        let (result, x, ..) = super::super::test_support::run(cast, &[0, unrelated], map);
        result.unwrap();
        assert_eq!(x[0], 0);
        let unconditional = "_swift_dynamicCastObjCClassUnconditional";
        let (result, x, ..) = super::super::test_support::run(unconditional, &[object, superclass], map);
        result.unwrap();
        assert_eq!(x[0], object);
        let (result, ..) = super::super::test_support::run(unconditional, &[object, unrelated], map);
        assert!(result.unwrap_err().contains("Could not cast"));
    }
}
