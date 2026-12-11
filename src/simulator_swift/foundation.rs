//! Bridging Swift String, Array, Dictionary, Int, Bool, Double, URL, and Data to the
//! simulator's Foundation objects.
//!
//! The Foundation overlay is a resilient library, so client code only touches `URL`
//! through its metadata and value witness table. This module picks the simplest
//! layout that works: a `URL` is one strong `NSURL` pointer (8 bytes, nil = 0 as
//! the only extra inhabitant clients see in `Optional<URL>`).
//!
//! `Data` is different: clients inline the outlined copy and destroy of
//! `Data._Representation`, a 16-byte enum whose tag is the top two bits of the second
//! word (0 inline, 1 slice, 2 large, 3 empty). The host builds values in exactly
//! that encoding so those inlined paths retain and release the right objects:
//!
//! - empty: `(0, 0xc000_0000_0000_0000)`
//! - inline (up to 14 bytes): the bytes, then the length in byte 14
//! - slice: `Range<Int32>` in the first word, `__DataStorage` | tag in the second
//!
//! The host's `__DataStorage` follows the real field order (`_bytes`, `_length`,
//! `_capacity`, `_offset`, `_deallocator`, `_needToZero`) with the bytes stored
//! after the fields.

use super::{NumberValue, Outcome, SwiftCall, SwiftData, SwiftHost, SwiftState, abi, hashed};

/// Swift metadata kinds.
const KIND_STRUCT: u64 = 0x200;
const KIND_HEAP_LOCAL_VARIABLE: u64 = 0x400;
const KIND_EXISTENTIAL: u64 = 0x303;
const KIND_OBJC_CLASS_WRAPPER: u64 = 0x305;
const KIND_OPTIONAL: u64 = 0x202;
/// Offset of `stride` in a value witness table.
const VWT_STRIDE: u64 = 72;
/// Largest value of the metadata kind word; anything above is a class isa pointer.
const LAST_ENUMERATED_KIND: u64 = 0x7ff;

/// Value witness table layout.
const VWT_SIZE: u64 = 0x40;
const VWT_BYTES: usize = 0x58;
/// Alignment mask 7, not POD, bitwise takable, inline.
const URL_VWT_FLAGS: u32 = 0x0001_0007;
/// Object pointers on arm64 use every value below 4 GiB as an extra inhabitant,
/// capped at `INT_MAX`.
const POINTER_EXTRA_INHABITANTS: u32 = 0x7fff_ffff;
const LEAST_VALID_POINTER: u64 = 1 << 32;

/// `Data._Representation` encoding.
const DATA_TAG_SHIFT: u32 = 62;
const DATA_PAYLOAD_MASK: u64 = (1 << DATA_TAG_SHIFT) - 1;
const DATA_INLINE: u64 = 0;
const DATA_SLICE: u64 = 1;
const DATA_LARGE: u64 = 2;
const DATA_EMPTY: u64 = 3;
const DATA_INLINE_CAPACITY: usize = 14;

/// `__DataStorage` field offsets.
const STORAGE_BYTES: u64 = 16;
const STORAGE_LENGTH: u64 = 24;
const STORAGE_CAPACITY: u64 = 32;
const STORAGE_OFFSET: u64 = 40;
/// `_deallocator` (nil closure) at 48 and `_needToZero` at 64 stay zero.
const STORAGE_HEADER: u64 = 80;
/// `RangeReference.range` (a `Range<Int>`) in the large representation.
const RANGE_REFERENCE_LOWER: u64 = 16;
const RANGE_REFERENCE_UPPER: u64 = 24;

const URL_METADATA_ACCESSOR: &str = "_$s10Foundation3URLVMa";
/// `Foundation.Date` is one `Double` (`_time`), so it shares Double's witnesses.
const DATE_METADATA_ACCESSOR: &str = "_$s10Foundation4DateVMa";
/// `String.Encoding` is a resilient struct around a `UInt` raw value, passed by
/// address; it shares Int's witnesses.
const ENCODING_METADATA_ACCESSOR: &str = "_$sSS10FoundationE8EncodingVMa";
const ENCODING_UTF8: &str = "_$sSS10FoundationE8EncodingV4utf8ACvgZ";
const UTF8_RAW_VALUE: u64 = 4;
const STRING_TO_DATA: &str =
    "_$sSy10FoundationE4data5using20allowLossyConversionAA4DataVSgSSAAE8EncodingV_SbtF";
const DATA_TO_STRING: &str = "_$sSS10FoundationE4data8encodingSSSgAA4DataVh_SSAAE8EncodingVtcfC";
const DATA_COUNT: &str = "_$s10Foundation4DataV5countSivg";
const DATA_METADATA_ACCESSOR: &str = "_$s10Foundation4DataVMa";
/// `Data` value witnesses. Data is `@frozen`, so clients copy it inline and use these
/// only through generic code such as `Any` boxes and `Optional<Data>`.
const DATA_WITNESSES: [&str; 8] = [
    "$ycode_foundation_Data_initializeBufferWithCopyOfBuffer",
    "$ycode_foundation_Data_destroy",
    "$ycode_foundation_Data_initializeWithCopy",
    "$ycode_foundation_Data_assignWithCopy",
    "$ycode_foundation_Data_initializeWithTake",
    "$ycode_foundation_Data_assignWithTake",
    "$ycode_foundation_Data_getEnumTagSinglePayload",
    "$ycode_foundation_Data_storeEnumTagSinglePayload",
];
/// Alignment mask 7, not POD, bitwise takable, inline.
const DATA_VWT_FLAGS: u32 = 0x0001_0007;
/// `Optional<Data>.none` and further empty cases set the top nibble of the second
/// word, which no `_Representation` case uses, as the compiler's own layout does.
const DATA_EXTRA_INHABITANT_TAG: u64 = 0xf << 60;
const DATA_EXTRA_INHABITANTS: u32 = 0x7fff_ffff;
const NSDICTIONARY_TO_DICTIONARY: &str =
    "_$sSD10FoundationE36_unconditionallyBridgeFromObjectiveCySDyxq_GSo12NSDictionaryCSgFZ";
const MAKE_NSDICTIONARY: &str = super::casts::MAKE_NSDICTIONARY;
const BOOL_TO_NSNUMBER: &str = "_$sSb10FoundationE19_bridgeToObjectiveCSo8NSNumberCyF";
const DOUBLE_TO_NSNUMBER: &str = "_$sSd10FoundationE19_bridgeToObjectiveCSo8NSNumberCyF";
const NSNUMBER_TO_BOOL: &str =
    "_$sSb10FoundationE36_unconditionallyBridgeFromObjectiveCySbSo8NSNumberCSgFZ";
const NSNUMBER_TO_DOUBLE: &str =
    "_$sSd10FoundationE36_unconditionallyBridgeFromObjectiveCySdSo8NSNumberCSgFZ";
const HEAP_OBJECT_DESTROY: &str = "$ycode_foundation_heap_object_destroy";
const URL_INITIALIZE_BUFFER_WITH_COPY: &str =
    "$ycode_foundation_URL_initializeBufferWithCopyOfBuffer";
const URL_DESTROY: &str = "$ycode_foundation_URL_destroy";
const URL_INITIALIZE_WITH_COPY: &str = "$ycode_foundation_URL_initializeWithCopy";
const URL_ASSIGN_WITH_COPY: &str = "$ycode_foundation_URL_assignWithCopy";
const URL_INITIALIZE_WITH_TAKE: &str = "$ycode_foundation_URL_initializeWithTake";
const URL_ASSIGN_WITH_TAKE: &str = "$ycode_foundation_URL_assignWithTake";
const URL_GET_ENUM_TAG: &str = "$ycode_foundation_URL_getEnumTagSinglePayload";
const URL_STORE_ENUM_TAG: &str = "$ycode_foundation_URL_storeEnumTagSinglePayload";

/// `Foundation.Notification`, which Ycode keeps as one strong `NSNotification`
/// pointer, as it keeps `URL` as an `NSURL`; the two share value witnesses.
const NOTIFICATION_METADATA_ACCESSOR: &str = "_$s10Foundation12NotificationVMa";
const NOTIFICATION_FROM_OBJC: &str =
    "_$s10Foundation12NotificationV36_unconditionallyBridgeFromObjectiveCyACSo14NSNotificationCSgFZ";
const NOTIFICATION_NAME: &str = "_$s10Foundation12NotificationV4nameSo18NSNotificationNameavg";
const NOTIFICATION_USER_INFO: &str =
    "_$s10Foundation12NotificationV8userInfoSDys11AnyHashableVypGSgvg";

#[derive(Default)]
pub struct State {
    /// `Foundation.URL` type metadata.
    url_metadata: u64,
    /// `Foundation.Notification` type metadata.
    notification_metadata: u64,
    /// `Foundation.URLRequest` type metadata.
    request_metadata: u64,
    /// `Foundation.Date` type metadata.
    date_metadata: u64,
    /// `String.Encoding` type metadata.
    encoding_metadata: u64,
    /// `Foundation.Data` type metadata.
    data_metadata: u64,
    /// The `swift_release` stub the Data witnesses call.
    release: u64,
    /// Metadata for heap objects the host allocates (`__DataStorage` and array
    /// buffers). It is a plain Swift heap object whose destroy entry frees the
    /// allocation; nothing inspects these buffers' class.
    pub(super) heap_metadata: u64,
    /// The `isEqual:` selector that `NSObject ==` sends.
    sel_is_equal: u64,
}

/// `CAFrameRateRange(minimum:maximum:preferred:)` from the QuartzCore overlay.
const FRAME_RATE_RANGE_INIT: &str =
    "_$sSo16CAFrameRateRangeV10QuartzCoreE7minimum7maximum9preferredABSf_S2fSgtcfC";

/// `AccessibilitySettings` from the Accessibility overlay (iOS 17): animated
/// images play, the text cursor blinks, as with the default settings.
const ANIMATED_IMAGES_ENABLED: &str = "_$sSo21AccessibilitySettingsV0A0E21animatedImagesEnabledSbvgZ";
const PREFERS_NON_BLINKING_CURSOR: &str =
    "_$sSo21AccessibilitySettingsV0A0E40prefersNonBlinkingTextInsertionIndicatorSbvgZ";
const ANIMATED_IMAGES_NOTIFICATION: &str =
    "_$sSo21AccessibilitySettingsV0A0E42animatedImagesEnabledDidChangeNotificationSo18NSNotificationNameavgZ";

const REQUEST_METADATA_ACCESSOR: &str = "_$s10Foundation10URLRequestVMa";
const REQUEST_INIT: &str =
    "_$s10Foundation10URLRequestV3url11cachePolicy15timeoutIntervalAcA3URLV_So017NSURLRequestCacheE0VSdtcfC";
const REQUEST_URL: &str = "_$s10Foundation10URLRequestV3urlAA3URLVSgvg";
const REQUEST_SET_URL: &str = "_$s10Foundation10URLRequestV3urlAA3URLVSgvs";
const REQUEST_METHOD: &str = "_$s10Foundation10URLRequestV10httpMethodSSSgvg";
const REQUEST_SET_METHOD: &str = "_$s10Foundation10URLRequestV10httpMethodSSSgvs";
const REQUEST_HEADERS: &str = "_$s10Foundation10URLRequestV19allHTTPHeaderFieldsSDyS2SGSgvg";
const REQUEST_SET_HEADERS: &str = "_$s10Foundation10URLRequestV19allHTTPHeaderFieldsSDyS2SGSgvs";
const REQUEST_BODY: &str = "_$s10Foundation10URLRequestV8httpBodyAA4DataVSgvg";
const REQUEST_SET_BODY: &str = "_$s10Foundation10URLRequestV8httpBodyAA4DataVSgvs";
const REQUEST_TO_OBJC: &str = "_$s10Foundation10URLRequestV19_bridgeToObjectiveCSo12NSURLRequestCyF";
const REQUEST_FROM_OBJC: &str =
    "_$s10Foundation10URLRequestV36_unconditionallyBridgeFromObjectiveCyACSo12NSURLRequestCSgFZ";
const URL_ABSOLUTE_STRING: &str = "_$s10Foundation3URLV14absoluteStringSSvg";
const URL_FILE_PATH: &str = "_$s10Foundation3URLV15fileURLWithPath11isDirectoryACSSh_SbtcfC";
const URL_DELETING_LAST: &str = "_$s10Foundation3URLV25deletingLastPathComponentACyF";
const URL_FILE_PATH_PLAIN: &str = "_$s10Foundation3URLV15fileURLWithPathACSSh_tcfC";
const URL_APPENDING: &str = "_$s10Foundation3URLV22appendingPathComponentyACSSF";
const URL_APPENDING_DIRECTORY: &str =
    "_$s10Foundation3URLV22appendingPathComponent_11isDirectoryACSS_SbtF";
const REQUEST_FUNCTIONS: [&str; 18] = [
    REQUEST_INIT,
    REQUEST_URL,
    REQUEST_SET_URL,
    REQUEST_METHOD,
    REQUEST_SET_METHOD,
    REQUEST_HEADERS,
    REQUEST_SET_HEADERS,
    REQUEST_BODY,
    REQUEST_SET_BODY,
    REQUEST_TO_OBJC,
    REQUEST_FROM_OBJC,
    URL_ABSOLUTE_STRING,
    URL_FILE_PATH,
    URL_FILE_PATH_PLAIN,
    URL_DELETING_LAST,
    URL_APPENDING,
    URL_APPENDING_DIRECTORY,
    REQUEST_METADATA_ACCESSOR,
];

/// `StringProtocol.replacingOccurrences(of:with:options:range:)` from the
/// Foundation overlay.
const REPLACING_OCCURRENCES: &str = "_$sSy10FoundationE20replacingOccurrences2of4with7options5rangeSSqd___qd_0_So22NSStringCompareOptionsVSnySS5IndexVGSgtSyRd__SyRd_0_r0_lF";

/// `static NSObject.== (NSObject, NSObject) -> Bool` from the ObjectiveC overlay.
const NSOBJECT_EQUALS: &str = "_$sSo8NSObjectC10ObjectiveCE2eeoiySbAB_ABtFZ";

pub fn install(state: &mut SwiftState, data: &mut SwiftData) {
    let module = data.anonymous(12);
    let module_name = data.c_string(b"Foundation");
    data.set_relative(module + 8, module_name);

    // TargetStructDescriptor: flags, parent, name, access function, fields,
    // number of fields, field offset vector offset.
    let descriptor = data.symbol("_$s10Foundation3URLVMn", 28);
    data.set_u32(descriptor, 0x51);
    data.set_relative(descriptor + 4, module);
    let name = data.c_string(b"URL");
    data.set_relative(descriptor + 8, name);
    let accessor = data.stub(URL_METADATA_ACCESSOR);
    data.set_relative(descriptor + 12, accessor);

    let vwt = data.anonymous(VWT_BYTES);
    for (index, name) in [
        URL_INITIALIZE_BUFFER_WITH_COPY,
        URL_DESTROY,
        URL_INITIALIZE_WITH_COPY,
        URL_ASSIGN_WITH_COPY,
        URL_INITIALIZE_WITH_TAKE,
        URL_ASSIGN_WITH_TAKE,
        URL_GET_ENUM_TAG,
        URL_STORE_ENUM_TAG,
    ]
    .into_iter()
    .enumerate()
    {
        let stub = data.stub(name);
        data.set_u64(vwt + 8 * index as u64, stub);
    }
    data.set_u64(vwt + VWT_SIZE, 8);
    data.set_u64(vwt + VWT_SIZE + 8, 8);
    data.set_u32(vwt + VWT_SIZE + 16, URL_VWT_FLAGS);
    data.set_u32(vwt + VWT_SIZE + 20, POINTER_EXTRA_INHABITANTS);

    let full = data.symbol("_$s10Foundation3URLVMf", 24);
    data.set_u64(full, vwt);
    data.set_u64(full + 8, KIND_STRUCT);
    data.set_u64(full + 16, descriptor);
    state.foundation.url_metadata = full + 8;

    // `URLRequest`, which Ycode keeps as a single `NSURLRequest` pointer as it
    // keeps `URL` as an `NSURL`, so the two share value witnesses. A setter
    // replaces the request object, so copies keep value semantics.
    let request_descriptor = data.symbol("_$s10Foundation10URLRequestVMn", 28);
    data.set_u32(request_descriptor, 0x51);
    data.set_relative(request_descriptor + 4, module);
    let request_name = data.c_string(b"URLRequest");
    data.set_relative(request_descriptor + 8, request_name);
    let request_accessor = data.stub(REQUEST_METADATA_ACCESSOR);
    data.set_relative(request_descriptor + 12, request_accessor);
    let request_full = data.symbol("_$s10Foundation10URLRequestVMf", 24);
    data.set_u64(request_full, vwt);
    data.set_u64(request_full + 8, KIND_STRUCT);
    data.set_u64(request_full + 16, request_descriptor);
    state.foundation.request_metadata = request_full + 8;

    let notification_descriptor = data.symbol("_$s10Foundation12NotificationVMn", 28);
    data.set_u32(notification_descriptor, 0x51);
    data.set_relative(notification_descriptor + 4, module);
    let notification_name = data.c_string(b"Notification");
    data.set_relative(notification_descriptor + 8, notification_name);
    let notification_accessor = data.stub(NOTIFICATION_METADATA_ACCESSOR);
    data.set_relative(notification_descriptor + 12, notification_accessor);
    let notification_full = data.symbol("_$s10Foundation12NotificationVMf", 24);
    data.set_u64(notification_full, vwt);
    data.set_u64(notification_full + 8, KIND_STRUCT);
    data.set_u64(notification_full + 16, notification_descriptor);
    state.foundation.notification_metadata = notification_full + 8;

    let date_descriptor = data.symbol("_$s10Foundation4DateVMn", 28);
    data.set_u32(date_descriptor, 0x51);
    data.set_relative(date_descriptor + 4, module);
    let date_name = data.c_string(b"Date");
    data.set_relative(date_descriptor + 8, date_name);
    let date_accessor = data.stub(DATE_METADATA_ACCESSOR);
    data.set_relative(date_descriptor + 12, date_accessor);
    data.set_u32(date_descriptor + 20, 1);
    data.set_u32(date_descriptor + 24, 2);
    let date = data.symbol("_$s10Foundation4DateVMf", 32);
    let double_witnesses = data
        .existing("_$sSdWV")
        .expect("the strings group installs Double before Foundation");
    data.set_u64(date, double_witnesses);
    data.set_u64(date + 8, KIND_STRUCT);
    data.set_u64(date + 16, date_descriptor);
    state.foundation.date_metadata = date + 8;

    let encoding_descriptor = data.anonymous(28);
    data.set_u32(encoding_descriptor, 0x51);
    data.set_relative(encoding_descriptor + 4, module);
    let encoding_name = data.c_string(b"Encoding");
    data.set_relative(encoding_descriptor + 8, encoding_name);
    let encoding_accessor = data.stub(ENCODING_METADATA_ACCESSOR);
    data.set_relative(encoding_descriptor + 12, encoding_accessor);
    data.set_u32(encoding_descriptor + 20, 1);
    data.set_u32(encoding_descriptor + 24, 2);
    let encoding = data.anonymous(32);
    let int_witnesses = data
        .existing("_$sSiWV")
        .expect("the strings group installs Int before Foundation");
    data.set_u64(encoding, int_witnesses);
    data.set_u64(encoding + 8, KIND_STRUCT);
    data.set_u64(encoding + 16, encoding_descriptor);
    state.foundation.encoding_metadata = encoding + 8;

    let data_descriptor = data.symbol("_$s10Foundation4DataVMn", 28);
    data.set_u32(data_descriptor, 0x51);
    data.set_relative(data_descriptor + 4, module);
    let data_name = data.c_string(b"Data");
    data.set_relative(data_descriptor + 8, data_name);
    let data_accessor = data.stub(DATA_METADATA_ACCESSOR);
    data.set_relative(data_descriptor + 12, data_accessor);
    data.set_u32(data_descriptor + 20, 1);
    data.set_u32(data_descriptor + 24, 2);
    let data_vwt = data.anonymous(VWT_BYTES);
    for (index, name) in DATA_WITNESSES.iter().enumerate() {
        let stub = data.stub(name);
        data.set_u64(data_vwt + 8 * index as u64, stub);
    }
    data.set_u64(data_vwt + VWT_SIZE, 16);
    data.set_u64(data_vwt + VWT_SIZE + 8, 16);
    data.set_u32(data_vwt + VWT_SIZE + 16, DATA_VWT_FLAGS);
    data.set_u32(data_vwt + VWT_SIZE + 20, DATA_EXTRA_INHABITANTS);
    let data_full = data.anonymous(32);
    data.set_u64(data_full, data_vwt);
    data.set_u64(data_full + 8, KIND_STRUCT);
    data.set_u64(data_full + 16, data_descriptor);
    data.alias("_$s10Foundation4DataVN", data_full + 8);
    state.foundation.data_metadata = data_full + 8;
    state.foundation.release = data.stub("_swift_release");

    // `String: StringProtocol`, which `data(using:)` callers pass along. The host
    // implements that method for String itself, so the table has no witnesses.
    let string_protocol = data.symbol("_$sSSSysMc", 16);
    let string_protocol_table = data.anonymous(8);
    if let Some(string_descriptor) = data.existing("_$sSSMn") {
        data.set_relative(string_protocol + 4, string_descriptor);
    }
    data.set_relative(string_protocol + 8, string_protocol_table);
    data.set_u64(string_protocol_table, string_protocol);

    // Heap metadata header: destroy, value witnesses, then the kind.
    let heap = data.anonymous(24);
    let destroy = data.stub(HEAP_OBJECT_DESTROY);
    data.set_u64(heap, destroy);
    data.set_u64(heap + 16, KIND_HEAP_LOCAL_VARIABLE);
    state.foundation.heap_metadata = heap + 16;
    state.foundation.sel_is_equal = data.c_string(b"isEqual:");
}

/// Returns the low byte of an Objective-C `BOOL` result as a Swift `Bool`.
fn returned_bool(_: &mut SwiftState, call: &mut SwiftCall<'_>, _: &[u64]) -> Result<Outcome, String> {
    call.x[0] = u64::from(call.x[0] & 0xff != 0);
    Ok(Outcome::Return)
}

pub fn call(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Option<Result<Outcome, String>> {
    if let Some(index) = DATA_WITNESSES.iter().position(|name| *name == call.name) {
        return Some(data_witness(state, call, index));
    }
    match call.name {
        REPLACING_OCCURRENCES => return Some(replacing_occurrences(state, call)),
        ANIMATED_IMAGES_ENABLED | PREFERS_NON_BLINKING_CURSOR => {
            call.x[0] = u64::from(call.name == ANIMATED_IMAGES_ENABLED);
            return Some(Ok(Outcome::Return));
        }
        ANIMATED_IMAGES_NOTIFICATION => {
            return Some(
                call.host
                    .make_nsstring(b"AXAnimatedImagesEnabledDidChangeNotification")
                    .map(|name| {
                        call.x[0] = name;
                        Outcome::Return
                    }),
            );
        }
        _ => {}
    }
    if call.name == FRAME_RATE_RANGE_INIT {
        // minimum and maximum in s0 and s1; the `Float?` preferred rate in x0,
        // its payload in the low word and the nil tag in bit 32. A nil rate
        // leaves the preference to the system, as CAFrameRateRangeDefault's 0.
        let preferred = if call.x[0] & (1 << 32) == 0 {
            f32::from_bits(call.x[0] as u32)
        } else {
            0.0
        };
        call.v[2] = [0; 16];
        call.v[2][..4].copy_from_slice(&preferred.to_le_bytes());
        return Some(Ok(Outcome::Return));
    }
    if call.name == NSOBJECT_EQUALS {
        // x0 and x1 the operands: identical objects are equal, otherwise the left
        // one answers `isEqual:`.
        if call.x[0] == call.x[1] {
            call.x[0] = 1;
            return Some(Ok(Outcome::Return));
        }
        return Some(Ok(Outcome::Call {
            target: state.strings.msg_send,
            args: vec![call.x[0], state.foundation.sel_is_equal, call.x[1]],
            context: None,
            resume: returned_bool,
            data: Vec::new(),
        }));
    }
    let result = match call.name {
        "_$sSS10FoundationE19_bridgeToObjectiveCSo8NSStringCyF" => string_to_nsstring(call),
        "_$sSS10FoundationE36_unconditionallyBridgeFromObjectiveCySSSo8NSStringCSgFZ" => {
            nsstring_to_string(call)
        }
        "_$sSa10FoundationE36_unconditionallyBridgeFromObjectiveCySayxGSo7NSArrayCSgFZ" => {
            nsarray_to_array(state, call)
        }
        "_$sSi10FoundationE19_bridgeToObjectiveCSo8NSNumberCyF"
        | "_$ss5Int64V10FoundationE19_bridgeToObjectiveCSo8NSNumberCyF" => int_to_nsnumber(call),
        // Not imported by plugins directly; casts reach it when unwrapping NSNumber.
        "_$sSi10FoundationE36_unconditionallyBridgeFromObjectiveCySiSo8NSNumberCSgFZ" => {
            nsnumber_to_int(call)
        }
        "_$s10Foundation3URLV36_unconditionallyBridgeFromObjectiveCyACSo5NSURLCSgFZ" => {
            nsurl_to_url(call)
        }
        "_$s10Foundation3URLV4pathSSvg" => url_path(call),
        "_$s10Foundation3URLV6stringACSgSSh_tcfC" => url_from_string(call),
        "_$s10Foundation3URLV19_bridgeToObjectiveCSo5NSURLCyF" => url_to_nsurl(call),
        URL_METADATA_ACCESSOR => {
            [call.x[0], call.x[1]] = [state.foundation.url_metadata, 0];
            Ok(())
        }
        // `_convertErrorToNSError(_:)`: an NSError that reached Swift as an
        // `Error` (Objective-C errors are their own existential) comes back
        // as itself, at +1.
        "_$s10Foundation22_convertErrorToNSErrorySo0E0Cs0C0_pF" => {
            let error = call.x[0];
            call.host.foundation_retain(error)
        }
        REQUEST_METADATA_ACCESSOR => {
            [call.x[0], call.x[1]] = [state.foundation.request_metadata, 0];
            Ok(())
        }
        NOTIFICATION_METADATA_ACCESSOR => {
            [call.x[0], call.x[1]] = [state.foundation.notification_metadata, 0];
            Ok(())
        }
        // Writes the `Notification` to x8, keeping its own reference, as URL's does.
        NOTIFICATION_FROM_OBJC => nsurl_to_url(call),
        // Self indirect in x20; the name `NSString` at +1.
        NOTIFICATION_NAME => (|| {
            let notification = call.host.read_u64(call.x[20])?;
            let (name, _) = call.host.nsnotification_parts(notification)?;
            call.x[0] = call.host.make_nsstring(&name)?;
            Ok(())
        })(),
        NOTIFICATION_USER_INFO => notification_user_info(state, call),
        name if REQUEST_FUNCTIONS.contains(&name) => request_function(state, call),
        DATE_METADATA_ACCESSOR => {
            [call.x[0], call.x[1]] = [state.foundation.date_metadata, 0];
            Ok(())
        }
        ENCODING_METADATA_ACCESSOR => {
            [call.x[0], call.x[1]] = [state.foundation.encoding_metadata, 0];
            Ok(())
        }
        DATA_METADATA_ACCESSOR => {
            [call.x[0], call.x[1]] = [state.foundation.data_metadata, 0];
            Ok(())
        }
        ENCODING_UTF8 => call.host.write_u64(call.x[8], UTF8_RAW_VALUE),
        STRING_TO_DATA => string_to_data(state, call),
        DATA_TO_STRING => data_to_string(call),
        DATA_COUNT => data_bytes(call.host, [call.x[0], call.x[1]]).map(|bytes| {
            call.x[0] = bytes.len() as u64;
        }),
        NSDICTIONARY_TO_DICTIONARY => nsdictionary_to_dictionary(state, call),
        MAKE_NSDICTIONARY => make_nsdictionary(call),
        BOOL_TO_NSNUMBER => {
            let value = NumberValue::Bool(call.x[0] & 1 != 0);
            call.host
                .make_nsnumber(value)
                .map(|object| call.x[0] = object)
        }
        DOUBLE_TO_NSNUMBER => {
            let bits = u64::from_le_bytes(call.v[0][..8].try_into().unwrap());
            let value = NumberValue::Double(f64::from_bits(bits));
            call.host
                .make_nsnumber(value)
                .map(|object| call.x[0] = object)
        }
        NSNUMBER_TO_BOOL | NSNUMBER_TO_DOUBLE => nsnumber_to_value(call),
        "_$s10Foundation4DataV19_bridgeToObjectiveCSo6NSDataCyF" => data_to_nsdata(call),
        "_$s10Foundation4DataV36_unconditionallyBridgeFromObjectiveCyACSo6NSDataCSgFZ" => {
            nsdata_to_data(state, call)
        }
        HEAP_OBJECT_DESTROY => call.host.free(call.x[0]),
        name if name.starts_with("$ycode_foundation_URL_") => url_witness(call),
        _ => return None,
    };
    Some(result.map(|()| Outcome::Return))
}

fn string_to_nsstring(call: &mut SwiftCall<'_>) -> Result<(), String> {
    let bytes = abi::read_string(call.host, [call.x[0], call.x[1]])?;
    call.x[0] = call.host.make_nsstring(&bytes)?;
    Ok(())
}

fn nsstring_to_string(call: &mut SwiftCall<'_>) -> Result<(), String> {
    let bytes = match call.x[0] {
        0 => Vec::new(),
        object => call.host.nsstring_bytes(object)?,
    };
    [call.x[0], call.x[1]] = abi::make_string(call.host, &bytes)?;
    Ok(())
}

/// `Array<Element>._unconditionallyBridgeFromObjectiveC(_:)` with the `NSArray?` in
/// x0 and the `Element` metadata in x1. `String` elements are bridged from
/// `NSString`; class and `AnyObject` elements are retained object pointers.
fn nsarray_to_array(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<(), String> {
    let [array, element] = [call.x[0], call.x[1]];
    let items = match array {
        0 => Vec::new(),
        array => call.host.nsarray_elements(array)?,
    };
    if items.is_empty()
        && let Some(empty) = state.data_symbol("__swiftEmptyArrayStorage")
    {
        call.x[0] = empty;
        return Ok(());
    }
    let (stride, bytes) = if is_swift_string(state, call.host, element)? {
        let mut bytes = Vec::with_capacity(items.len() * 16);
        for item in &items {
            let text = call.host.nsstring_bytes(*item)?;
            for word in abi::make_string(call.host, &text)? {
                bytes.extend_from_slice(&word.to_le_bytes());
            }
        }
        (16, bytes)
    } else if element == state.foundation.url_metadata
        || is_single_object_reference(call.host, element)?
    {
        // `URL` is one `NSURL` reference here, so `[URL]` bridges as `[NSURL]`.
        for item in &items {
            call.host.foundation_retain(*item)?;
        }
        (
            8,
            items.iter().flat_map(|item| item.to_le_bytes()).collect(),
        )
    } else if holds_any(state, call.host, element)? {
        // `[Any]` and `[Any?]` hold each object in an Any existential, as
        // `_bridgeAnyObjectToAny` does; casts later bridge or unbox it.
        let table = call.host.read_u64(element - 8)?;
        let stride = call.host.read_u64(table + VWT_STRIDE)?;
        let mut bytes = Vec::with_capacity(items.len() * stride as usize);
        for &item in &items {
            let start = bytes.len();
            bytes.extend_from_slice(&any_holding(state, call.host, item)?);
            // Optional<Any> uses the metadata word's extra inhabitants, so any
            // trailing bytes stay zero.
            bytes.resize(start + stride as usize, 0);
        }
        (stride, bytes)
    } else if let Some((key, value)) = hashed::dictionary_types(state, call.host, element)? {
        // `[[CFString: Any]]`, as `SecItemCopyMatching` returns for several items.
        let mut bytes = Vec::with_capacity(items.len() * 8);
        for &item in &items {
            let storage = dictionary_from_nsdictionary(state, call.host, item, key, value)?;
            bytes.extend_from_slice(&storage.to_le_bytes());
        }
        (8, bytes)
    } else if let Some(bytes) = boxed_values(call.host, &items, element)? {
        // Swift values the array holds boxed, such as the enum cases a
        // Pigeon codec reads into a list.
        let table = call.host.read_u64(element - 8)?;
        (call.host.read_u64(table + VWT_STRIDE)?, bytes)
    } else {
        return Err(format!(
            "Bridging NSArray to a Swift array of element type {element:#x} is not supported."
        ));
    };
    call.x[0] = abi::alloc_array(
        call.host,
        state.foundation.heap_metadata,
        stride,
        items.len() as u64,
        &bytes,
    )?;
    Ok(())
}

/// An `Any` holding a new reference to `object`, as `_bridgeAnyObjectToAny` builds it:
/// the object in the buffer and its class (or Objective-C wrapper) metadata.
fn any_holding(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    object: u64,
) -> Result<Vec<u8>, String> {
    host.foundation_retain(object)?;
    let class = host.object_class(object)?;
    let metadata = if host.class_is_swift(class)? {
        class
    } else {
        state.casts.objc_wrapper(host, class)?
    };
    Ok([object, 0, 0, metadata]
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect())
}

/// `Dictionary._unconditionallyBridgeFromObjectiveC(_:)`: x0 the `NSDictionary?`, x1
/// Key, x2 Value. Keys must be `String`; values may be `Any`, `AnyObject` or a class,
/// or `String`.
fn nsdictionary_to_dictionary(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
) -> Result<(), String> {
    let [object, key, value] = [call.x[0], call.x[1], call.x[2]];
    call.x[0] = dictionary_from_nsdictionary(state, call.host, object, key, value)?;
    Ok(())
}

/// `Notification.userInfo` with self indirect in x20: the dictionary as a new
/// `[AnyHashable: Any]`, or nil (0).
fn notification_user_info(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<(), String> {
    let notification = call.host.read_u64(call.x[20])?;
    let (_, user_info) = call.host.nsnotification_parts(notification)?;
    call.x[0] = if user_info == 0 {
        0
    } else {
        let key = state
            .data_symbol("_$ss11AnyHashableVN")
            .ok_or("AnyHashable metadata is missing.")?;
        let value = state
            .data_symbol("_$sypN")
            .map(|full| full + 8)
            .ok_or("Any metadata is missing.")?;
        dictionary_from_nsdictionary(state, call.host, user_info, key, value)?
    };
    Ok(())
}

/// Builds native `Dictionary<Key, Value>` storage from an NSDictionary. Keys are
/// Strings, `AnyHashable`s holding Strings, or, for `[CFString: Any]`, `[UIApplication.LaunchOptionsKey: Any]`, and
/// similar, the key objects themselves.
fn dictionary_from_nsdictionary(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    object: u64,
    key: u64,
    value: u64,
) -> Result<u64, String> {
    let pairs = match object {
        0 => Vec::new(),
        object => host.nsdictionary_entries(object)?,
    };
    let string_keys = is_swift_string(state, host, key)?;
    // An `AnyHashable` key holds the String inline, then String's metadata and
    // `Hashable` table (see casts/stdlib.rs).
    let hashable_string = if state.data_symbol("_$ss11AnyHashableVN") == Some(key) {
        Some([
            state.data_symbol("_$sSSN").ok_or("String metadata is missing.")?,
            state.data_symbol("_$sSSSHsWP").ok_or("String: Hashable is missing.")?,
        ])
    } else {
        None
    };
    if !string_keys && hashable_string.is_none() && !hashed::is_object_key(host, key) {
        return Err(format!(
            "Bridging NSDictionary to a Swift dictionary with key type {key:#x} is not supported."
        ));
    }
    let mut entries = Vec::with_capacity(pairs.len());
    for (key_object, value_object) in pairs {
        let key_bytes: Vec<u8> = if string_keys {
            let text = host.nsstring_bytes(key_object)?;
            abi::make_string(host, &text)?
                .iter()
                .flat_map(|word| word.to_le_bytes())
                .collect()
        } else if let Some([metadata, table]) = hashable_string {
            let text = host.nsstring_bytes(key_object)?;
            let [low, high] = abi::make_string(host, &text)?;
            [low, high, 0, metadata, table]
                .iter()
                .flat_map(|word| word.to_le_bytes())
                .collect()
        } else {
            host.foundation_retain(key_object)?;
            key_object.to_le_bytes().to_vec()
        };
        let value_bytes = if holds_any(state, host, value)? {
            any_holding(state, host, value_object)?
        } else if is_single_object_reference(host, value)? {
            host.foundation_retain(value_object)?;
            value_object.to_le_bytes().to_vec()
        } else if is_swift_string(state, host, value)? {
            let text = host.nsstring_bytes(value_object)?;
            abi::make_string(host, &text)?
                .iter()
                .flat_map(|word| word.to_le_bytes())
                .collect()
        } else {
            return Err(format!(
                "Bridging NSDictionary to a Swift dictionary with value type {value:#x} is not supported."
            ));
        };
        entries.push((key_bytes, value_bytes));
    }
    hashed::build(state, host, key, value, &entries)
}

/// Builds an NSDictionary for a bridged Swift dictionary: x0 and x1 hold `count` key
/// and value objects (+1 each), which the host frees after the dictionary retains them.
fn make_nsdictionary(call: &mut SwiftCall<'_>) -> Result<(), String> {
    let [keys, values, count] = [call.x[0], call.x[1], call.x[2]];
    let mut entries = Vec::with_capacity(count as usize);
    for index in 0..count {
        entries.push((
            call.host.read_u64(keys + 8 * index)?,
            call.host.read_u64(values + 8 * index)?,
        ));
    }
    call.x[0] = call.host.make_nsdictionary(&entries)?;
    for &(key, value) in &entries {
        call.host.foundation_release(key)?;
        call.host.foundation_release(value)?;
    }
    call.host.free(keys)?;
    call.host.free(values)?;
    Ok(())
}

/// `Bool._unconditionallyBridgeFromObjectiveC(_:)` (result in w0) and Double's (in d0).
fn nsnumber_to_value(call: &mut SwiftCall<'_>) -> Result<(), String> {
    let object = call.x[0];
    if object == 0 {
        return Err("Swift cannot bridge a nil NSNumber.".into());
    }
    let value = call.host.nsnumber_value(object)?;
    if call.name == NSNUMBER_TO_BOOL {
        call.x[0] = u64::from(match value {
            NumberValue::Bool(value) => value,
            NumberValue::Int(value) => value != 0,
            NumberValue::Double(value) => value != 0.0,
        });
    } else {
        let value = match value {
            NumberValue::Bool(value) => f64::from(u8::from(value)),
            NumberValue::Int(value) => value as f64,
            NumberValue::Double(value) => value,
        };
        call.v[0] = [0; 16];
        call.v[0][..8].copy_from_slice(&value.to_bits().to_le_bytes());
    }
    Ok(())
}

/// Whether `metadata` is `Any` or `Optional<Any>`.
fn holds_any(state: &SwiftState, host: &dyn SwiftHost, metadata: u64) -> Result<bool, String> {
    // `$sypN` is full metadata: the value witness table pointer precedes it.
    let Some(any) = state.data_symbol("_$sypN").map(|full| full + 8) else {
        return Ok(false);
    };
    Ok(metadata == any
        || (host.read_u64(metadata)? == KIND_OPTIONAL && host.read_u64(metadata + 16)? == any))
}

/// Whether `metadata` is `Swift.String`: the strings group's `$sSSN`, or any struct
/// metadata whose descriptor names `String` in module `Swift`.
/// `replacingOccurrences(of:with:options:range:)` on Strings: x0 and x1 the
/// target and replacement, x2 the options, x3 to x5 the optional range, x20
/// self, x6 and x7 the Self and target types; the replacement's type is on
/// the stack. Ycode replaces literally over the whole string, as with no
/// options and no range.
fn replacing_occurrences(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let host = &mut *call.host;
    let replacement_type = host.read_u64(call.sp)?;
    for metadata in [call.x[6], call.x[7], replacement_type] {
        if !is_swift_string(state, host, metadata)? {
            return Err("replacingOccurrences(of:with:) is only supported on Strings.".into());
        }
    }
    if call.x[2] != 0 || call.x[5] & 1 == 0 {
        return Err("replacingOccurrences(of:with:) with options or a range is not supported.".into());
    }
    let text = abi::read_string(host, [host.read_u64(call.x[20])?, host.read_u64(call.x[20] + 8)?])?;
    let target = abi::read_string(host, [host.read_u64(call.x[0])?, host.read_u64(call.x[0] + 8)?])?;
    let replacement = abi::read_string(host, [host.read_u64(call.x[1])?, host.read_u64(call.x[1] + 8)?])?;
    let result = if target.is_empty() {
        text
    } else {
        let mut out = Vec::with_capacity(text.len());
        let mut rest = &text[..];
        while let Some(index) = rest.windows(target.len()).position(|window| window == target) {
            out.extend_from_slice(&rest[..index]);
            out.extend_from_slice(&replacement);
            rest = &rest[index + target.len()..];
        }
        out.extend_from_slice(rest);
        out
    };
    [call.x[0], call.x[1]] = abi::make_string(host, &result)?;
    Ok(Outcome::Return)
}

fn is_swift_string(
    state: &SwiftState,
    host: &dyn SwiftHost,
    metadata: u64,
) -> Result<bool, String> {
    if state.data_symbol("_$sSSN") == Some(metadata) {
        return Ok(true);
    }
    if host.read_u64(metadata)? != KIND_STRUCT {
        return Ok(false);
    }
    let descriptor = host.read_u64(metadata + 8)?;
    let name = relative_target(host, descriptor + 8)?;
    if host.read_c_string(name)? != b"String" {
        return Ok(false);
    }
    let module = relative_target(host, descriptor + 4)?;
    let module_name = relative_target(host, module + 8)?;
    Ok(host.read_c_string(module_name)? == b"Swift")
}

/// Whether values of `metadata` are a single object pointer: a class, an
/// Objective-C class wrapper, or a class-bound existential without witness tables
/// such as `AnyObject`.
fn is_single_object_reference(host: &dyn SwiftHost, metadata: u64) -> Result<bool, String> {
    Ok(match host.read_u64(metadata)? {
        0 | KIND_OBJC_CLASS_WRAPPER => true,
        KIND_EXISTENTIAL => {
            let flags = u32::from_le_bytes(
                host.read(metadata + 8, 4)
                    .and_then(|bytes| bytes.try_into().ok())
                    .ok_or("Existential metadata outside mapped memory.")?,
            );
            // The class constraint bit is clear for class-bound existentials.
            flags & 0x8000_0000 == 0 && flags & 0x00ff_ffff == 0
        }
        kind => kind > LAST_ENUMERATED_KIND,
    })
}

/// Resolves a 32-bit relative pointer, following indirect references (low bit set).
fn relative_target(host: &dyn SwiftHost, field: u64) -> Result<u64, String> {
    let offset = host
        .read(field, 4)
        .and_then(|bytes| bytes.try_into().ok())
        .map(i32::from_le_bytes)
        .ok_or_else(|| format!("Relative pointer outside mapped memory at {field:#x}."))?;
    if offset == 0 {
        return Err(format!("Null relative pointer at {field:#x}."));
    }
    let target = field.wrapping_add_signed(i64::from(offset & !1));
    if offset & 1 == 0 {
        Ok(target)
    } else {
        host.read_u64(target)
    }
}

fn nsnumber_to_int(call: &mut SwiftCall<'_>) -> Result<(), String> {
    let object = call.x[0];
    if object == 0 {
        return Err("Swift cannot bridge a nil NSNumber to Int.".into());
    }
    call.x[0] = call.host.nsnumber_int(object)? as u64;
    Ok(())
}

fn int_to_nsnumber(call: &mut SwiftCall<'_>) -> Result<(), String> {
    call.x[0] = call.host.make_nsnumber_int(call.x[0] as i64)?;
    Ok(())
}

/// `URL._unconditionallyBridgeFromObjectiveC(_:)` writes the `URL` to x8. The URL
/// keeps its own strong reference to the borrowed `NSURL`.
fn nsurl_to_url(call: &mut SwiftCall<'_>) -> Result<(), String> {
    let url = call.x[0];
    if url == 0 {
        return Err("Bridging a nil NSURL to URL.".into());
    }
    call.host.foundation_retain(url)?;
    call.host.write_u64(call.x[8], url)
}

/// `URL.path` with the `URL` passed indirectly in x20.
fn url_path(call: &mut SwiftCall<'_>) -> Result<(), String> {
    let url = call.host.read_u64(call.x[20])?;
    let text = call.host.nsurl_string(url)?;
    let path = file_path(&text);
    [call.x[0], call.x[1]] = abi::make_string(call.host, &path)?;
    Ok(())
}

/// `URL(string:)` with the borrowed `String` in x0 and x1, writing the
/// `Optional<URL>` to x8.
fn url_from_string(call: &mut SwiftCall<'_>) -> Result<(), String> {
    let text = abi::read_string(call.host, [call.x[0], call.x[1]])?;
    let url = match parse_url_string(&text) {
        Some(text) => call.host.make_nsurl(&text)?,
        None => 0,
    };
    call.host.write_u64(call.x[8], url)
}

/// The text `URL(string:)` keeps for `text`, or `None` when it returns nil. Like
/// Foundation since iOS 17, it percent-encodes characters that may not appear in
/// a URL instead of rejecting them. An empty string, a malformed percent escape,
/// or text starting with a colon is not a URL.
fn parse_url_string(text: &[u8]) -> Option<Vec<u8>> {
    if text.is_empty() || text[0] == b':' {
        return None;
    }
    let mut out = Vec::with_capacity(text.len());
    for (index, &byte) in text.iter().enumerate() {
        if byte == b'%' && !text.get(index + 1..index + 3)?.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        if byte.is_ascii_alphanumeric() || b"-._~:/?#[]@!$&'()*+,;=%".contains(&byte) {
            out.push(byte);
        } else {
            out.extend_from_slice(format!("%{byte:02X}").as_bytes());
        }
    }
    Some(out)
}

/// `URL._bridgeToObjectiveC()` with the `URL` passed indirectly in x20. Returns
/// the `NSURL` at +1.
fn url_to_nsurl(call: &mut SwiftCall<'_>) -> Result<(), String> {
    let url = call.host.read_u64(call.x[20])?;
    call.host.foundation_retain(url)?;
    call.x[0] = url;
    Ok(())
}

/// The elements of an `NSArray` of boxed Swift values of the trivially
/// copyable type `element`, laid out at its stride; `None` when the items
/// aren't such boxes.
fn boxed_values(host: &dyn SwiftHost, items: &[u64], element: u64) -> Result<Option<Vec<u8>>, String> {
    // ValueWitnessFlags::IsNonPOD.
    const NON_POD: u32 = 0x0001_0000;
    let Ok(table) = host.read_u64(element.wrapping_sub(8)) else {
        return Ok(None);
    };
    let size = host.read_u64(table + VWT_SIZE)?;
    let stride = host.read_u64(table + VWT_STRIDE)?;
    let flags = host
        .read(table + VWT_SIZE + 16, 4)
        .and_then(|bytes| bytes.first_chunk::<4>().copied())
        .map(u32::from_le_bytes)
        .ok_or("Unmapped value witness flags.")?;
    if flags & NON_POD != 0 || stride > 64 || items.is_empty() {
        return Ok(None);
    }
    let mut bytes = Vec::with_capacity(items.len() * stride as usize);
    for &item in items {
        let Some((metadata, storage)) = host.swift_value(item) else {
            return Ok(None);
        };
        if metadata != element {
            return Ok(None);
        }
        let start = bytes.len();
        bytes.extend_from_slice(&host.read(storage, size as usize).ok_or("Unmapped boxed Swift value.")?);
        bytes.resize(start + stride as usize, 0);
    }
    Ok(Some(bytes))
}

/// `URLRequest` and the `URL` members web views use. Self, when a member has
/// one, is passed indirectly in x20; resilient results go through x8.
fn request_function(state: &SwiftState, call: &mut SwiftCall<'_>) -> Result<(), String> {
    let host = &mut *call.host;
    let string_metadata = state
        .data_symbol(super::strings::STRING_METADATA)
        .ok_or("String metadata is missing.")?;
    // Replaces the request in `*x20` with a copy that `change` updated.
    let replace = |host: &mut dyn SwiftHost, change: &dyn Fn(&mut RequestFields)| -> Result<(), String> {
        let old = host.read_u64(call.x[20])?;
        let mut fields = host.url_request(old)?;
        change(&mut fields);
        let new = host.make_url_request(&fields)?;
        host.write_u64(call.x[20], new)?;
        host.foundation_release(old)
    };
    match call.name {
        REQUEST_INIT => {
            // (url: owned URL indirect in x0, cachePolicy x1, timeout d0).
            let url = host.read_u64(call.x[0])?;
            let timeout = f64::from_le_bytes(call.v[0][..8].try_into().unwrap());
            let fields = RequestFields {
                url: host.nsurl_string(url)?,
                method: b"GET".to_vec(),
                headers: Vec::new(),
                body: None,
                timeout,
            };
            let request = host.make_url_request(&fields)?;
            host.foundation_release(url)?;
            host.write_u64(call.x[8], request)
        }
        REQUEST_URL => {
            let fields = host.url_request(host.read_u64(call.x[20])?)?;
            let url = if fields.url.is_empty() { 0 } else { host.make_nsurl(&fields.url)? };
            host.write_u64(call.x[8], url)
        }
        REQUEST_SET_URL => {
            // An owned `URL?` indirect in x0.
            let url = host.read_u64(call.x[0])?;
            let text = if url == 0 { Vec::new() } else { host.nsurl_string(url)? };
            replace(host, &|fields| fields.url = text.clone())?;
            if url != 0 {
                host.foundation_release(url)?;
            }
            Ok(())
        }
        REQUEST_METHOD => {
            let fields = host.url_request(host.read_u64(call.x[20])?)?;
            [call.x[0], call.x[1]] = abi::make_string(host, &fields.method)?;
            Ok(())
        }
        REQUEST_SET_METHOD => {
            let method = if [call.x[0], call.x[1]] == [0, 0] {
                b"GET".to_vec()
            } else {
                abi::read_string(host, [call.x[0], call.x[1]])?
            };
            replace(host, &|fields| fields.method = method.clone())
        }
        REQUEST_HEADERS => {
            let fields = host.url_request(host.read_u64(call.x[20])?)?;
            if fields.headers.is_empty() {
                call.x[0] = 0;
                return Ok(());
            }
            let mut entries = Vec::new();
            for (name, value) in &fields.headers {
                let words = |words: [u64; 2]| words.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>();
                let name = abi::make_string(host, name)?;
                let value = abi::make_string(host, value)?;
                entries.push((words(name), words(value)));
            }
            call.x[0] = super::hashed::build(state, host, string_metadata, string_metadata, &entries)?;
            Ok(())
        }
        REQUEST_SET_HEADERS => {
            let storage = call.x[0];
            let mut headers = Vec::new();
            if storage != 0 {
                for (key, value) in super::hashed::entries(host, storage, string_metadata, string_metadata)? {
                    let read = |host: &dyn SwiftHost, address: u64| -> Result<Vec<u8>, String> {
                        abi::read_string(host, [host.read_u64(address)?, host.read_u64(address + 8)?])
                    };
                    headers.push((read(host, key)?, read(host, value)?));
                }
            }
            replace(host, &|fields| fields.headers = headers.clone())
        }
        REQUEST_BODY => {
            let fields = host.url_request(host.read_u64(call.x[20])?)?;
            [call.x[0], call.x[1]] = match fields.body {
                Some(body) => make_data(host, state.foundation.heap_metadata, &body)?,
                None => [0, 0xf << 60],
            };
            Ok(())
        }
        REQUEST_SET_BODY => {
            let body = if call.x[1] >> 60 == 0xf {
                None
            } else {
                Some(data_bytes(host, [call.x[0], call.x[1]])?)
            };
            replace(host, &|fields| fields.body = body.clone())
        }
        REQUEST_TO_OBJC => {
            let request = host.read_u64(call.x[20])?;
            host.foundation_retain(request)?;
            call.x[0] = request;
            Ok(())
        }
        REQUEST_FROM_OBJC => {
            let request = call.x[0];
            if request == 0 {
                return Err("Bridging a nil NSURLRequest to URLRequest.".into());
            }
            // A copy, so that the app's later changes to a mutable request
            // don't show through.
            let fields = host.url_request(request)?;
            let copy = host.make_url_request(&fields)?;
            host.write_u64(call.x[8], copy)
        }
        URL_ABSOLUTE_STRING => {
            let url = host.read_u64(call.x[20])?;
            let text = host.nsurl_string(url)?;
            [call.x[0], call.x[1]] = abi::make_string(host, &text)?;
            Ok(())
        }
        URL_FILE_PATH | URL_FILE_PATH_PLAIN => {
            let mut path = abi::read_string(host, [call.x[0], call.x[1]])?;
            // `URL(fileURLWithPath:)` marks a path ending in a slash as a
            // directory; it would also check the file system, where Ycode's
            // callers so far name files.
            let directory = call.name == URL_FILE_PATH && call.x[2] & 1 != 0;
            if directory && !path.ends_with(b"/") {
                path.push(b'/');
            }
            let mut text = b"file://".to_vec();
            for &byte in &path {
                if byte.is_ascii_alphanumeric() || b"-._~/!$&'()*+,;=:@".contains(&byte) {
                    text.push(byte);
                } else {
                    text.extend_from_slice(format!("%{byte:02X}").as_bytes());
                }
            }
            let url = host.make_nsurl(&text)?;
            host.write_u64(call.x[8], url)
        }
        URL_APPENDING | URL_APPENDING_DIRECTORY => {
            let url = host.read_u64(call.x[20])?;
            let mut text = host.nsurl_string(url)?;
            let component = abi::read_string(host, [call.x[0], call.x[1]])?;
            if !text.ends_with(b"/") {
                text.push(b'/');
            }
            let component = component.strip_prefix(b"/").unwrap_or(&component);
            for &byte in component {
                if byte.is_ascii_alphanumeric() || b"-._~/!$&'()*+,;=:@".contains(&byte) {
                    text.push(byte);
                } else {
                    text.extend_from_slice(format!("%{byte:02X}").as_bytes());
                }
            }
            if call.name == URL_APPENDING_DIRECTORY && call.x[2] & 1 != 0 && !text.ends_with(b"/") {
                text.push(b'/');
            }
            let url = host.make_nsurl(&text)?;
            host.write_u64(call.x[8], url)
        }
        URL_DELETING_LAST => {
            let url = host.read_u64(call.x[20])?;
            let mut text = host.nsurl_string(url)?;
            while text.len() > 1 && text.ends_with(b"/") {
                text.pop();
            }
            if let Some(slash) = text.iter().rposition(|&byte| byte == b'/') {
                text.truncate(slash + 1);
            }
            let url = host.make_nsurl(&text)?;
            host.write_u64(call.x[8], url)
        }
        _ => Err(format!("Unhandled URLRequest function {}.", call.name)),
    }
}

/// The parts of an `NSURLRequest` Swift's `URLRequest` exposes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RequestFields {
    pub url: Vec<u8>,
    pub method: Vec<u8>,
    pub headers: Vec<(Vec<u8>, Vec<u8>)>,
    pub body: Option<Vec<u8>>,
    pub timeout: f64,
}

/// The decoded path of a URL string, as `URL.path` returns it. Text without a
/// scheme is a plain file system path from `fileURLWithPath:` and is not decoded.
pub(super) fn file_path(text: &[u8]) -> Vec<u8> {
    let mut path = match text.windows(3).position(|window| window == b"://") {
        Some(index) => {
            let rest = &text[index + 3..];
            let rest = &rest[rest.iter().position(|&b| b == b'/').unwrap_or(rest.len())..];
            let end = rest
                .iter()
                .position(|&b| b == b'?' || b == b'#')
                .unwrap_or(rest.len());
            percent_decode(&rest[..end])
        }
        None => text.to_vec(),
    };
    while path.len() > 1 && path.ends_with(b"/") {
        path.pop();
    }
    path
}

fn percent_decode(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut index = 0;
    while index < text.len() {
        let hex = |offset: usize| {
            text.get(index + offset)
                .and_then(|&b| (b as char).to_digit(16))
        };
        if text[index] == b'%'
            && let (Some(high), Some(low)) = (hex(1), hex(2))
        {
            out.push((high * 16 + low) as u8);
            index += 3;
        } else {
            out.push(text[index]);
            index += 1;
        }
    }
    out
}

/// Value witnesses of `URL`, a single strong `NSURL` pointer.
fn url_witness(call: &mut SwiftCall<'_>) -> Result<(), String> {
    // Arguments: destination or value, then source or case count, then metadata.
    let [a, b] = [call.x[0], call.x[1]];
    let host = &mut *call.host;
    match call.name {
        URL_INITIALIZE_BUFFER_WITH_COPY | URL_INITIALIZE_WITH_COPY => {
            let url = host.read_u64(b)?;
            host.foundation_retain(url)?;
            host.write_u64(a, url)?;
        }
        URL_DESTROY => {
            let url = host.read_u64(a)?;
            host.foundation_release(url)?;
        }
        URL_ASSIGN_WITH_COPY => {
            let url = host.read_u64(b)?;
            host.foundation_retain(url)?;
            let old = host.read_u64(a)?;
            host.write_u64(a, url)?;
            host.foundation_release(old)?;
        }
        URL_INITIALIZE_WITH_TAKE => {
            let url = host.read_u64(b)?;
            host.write_u64(a, url)?;
        }
        URL_ASSIGN_WITH_TAKE => {
            let url = host.read_u64(b)?;
            let old = host.read_u64(a)?;
            host.write_u64(a, url)?;
            host.foundation_release(old)?;
        }
        URL_GET_ENUM_TAG => {
            let empty_cases = b & 0xffff_ffff;
            let value = host.read_u64(a)?;
            call.x[0] = if value < LEAST_VALID_POINTER
                && value < empty_cases.min(u64::from(POINTER_EXTRA_INHABITANTS))
            {
                value + 1
            } else {
                0
            };
            return Ok(());
        }
        URL_STORE_ENUM_TAG => {
            let case = b & 0xffff_ffff;
            if case != 0 {
                if case > u64::from(POINTER_EXTRA_INHABITANTS) {
                    return Err("Optional URL has more empty cases than extra inhabitants.".into());
                }
                host.write_u64(a, case - 1)?;
            }
            return Ok(());
        }
        name => return Err(format!("Unknown URL value witness {name}.")),
    }
    // Copy and take witnesses return the destination.
    call.x[0] = a;
    Ok(())
}

/// `Data._bridgeToObjectiveC()` with the representation in x0 and x1.
fn data_to_nsdata(call: &mut SwiftCall<'_>) -> Result<(), String> {
    let bytes = data_bytes(call.host, [call.x[0], call.x[1]])?;
    call.x[0] = call.host.make_nsdata(&bytes)?;
    Ok(())
}

fn nsdata_to_data(state: &SwiftState, call: &mut SwiftCall<'_>) -> Result<(), String> {
    let bytes = match call.x[0] {
        0 => Vec::new(),
        object => call.host.nsdata_bytes(object)?,
    };
    [call.x[0], call.x[1]] = make_data(call.host, state.foundation.heap_metadata, &bytes)?;
    Ok(())
}

/// The heap objects a `Data` value holds strong references to: the storage of a
/// slice, and the range reference and storage of a large representation.
fn data_references([low, high]: [u64; 2]) -> Vec<u64> {
    if high & DATA_EXTRA_INHABITANT_TAG == DATA_EXTRA_INHABITANT_TAG {
        return Vec::new();
    }
    match high >> DATA_TAG_SHIFT {
        DATA_SLICE => vec![high & DATA_PAYLOAD_MASK],
        DATA_LARGE => vec![low, high & DATA_PAYLOAD_MASK],
        _ => Vec::new(),
    }
}

/// `Data`'s value witnesses, in table order. Copies retain the referenced objects
/// and destroys and assignments release them through `swift_release`, so the last
/// release frees host-made storage as usual.
fn data_witness(state: &mut SwiftState, call: &mut SwiftCall<'_>, index: usize) -> Result<Outcome, String> {
    let [a, b] = [call.x[0], call.x[1]];
    let host = &mut *call.host;
    let load = |host: &dyn SwiftHost, address: u64| -> Result<[u64; 2], String> {
        Ok([host.read_u64(address)?, host.read_u64(address + 8)?])
    };
    let store = |host: &mut dyn SwiftHost, address: u64, [low, high]: [u64; 2]| {
        host.write_u64(address, low)?;
        host.write_u64(address + 8, high)
    };
    let mut releases = Vec::new();
    match index {
        // initializeBufferWithCopyOfBuffer, initializeWithCopy, assignWithCopy
        0 | 2 | 3 => {
            let value = load(host, b)?;
            for object in data_references(value) {
                super::runtime::retain(host, object)?;
            }
            if index == 3 {
                releases = data_references(load(host, a)?);
            }
            store(host, a, value)?;
        }
        1 => releases = data_references(load(host, a)?),
        // initializeWithTake, assignWithTake
        4 | 5 => {
            if index == 5 {
                releases = data_references(load(host, a)?);
            }
            let value = load(host, b)?;
            store(host, a, value)?;
        }
        // getEnumTagSinglePayload(value, emptyCases, metadata)
        6 => {
            let [low, high] = load(host, a)?;
            call.x[0] = if high == DATA_EXTRA_INHABITANT_TAG && low < (b & 0xffff_ffff) {
                low + 1
            } else {
                0
            };
            return Ok(Outcome::Return);
        }
        // storeEnumTagSinglePayload(value, whichCase, emptyCases, metadata)
        _ => {
            let case = b & 0xffff_ffff;
            if case != 0 {
                store(host, a, [case - 1, DATA_EXTRA_INHABITANT_TAG])?;
            }
            return Ok(Outcome::Return);
        }
    }
    let steps = releases
        .into_iter()
        .map(|object| super::casts::Step::call(state.foundation.release, vec![object]))
        .collect();
    super::casts::run(&mut state.casts, call, steps, super::casts::Finish::Value(a))
}

fn check_utf8(host: &dyn SwiftHost, encoding: u64) -> Result<(), String> {
    match host.read_u64(encoding)? {
        UTF8_RAW_VALUE => Ok(()),
        other => Err(format!("String.Encoding with raw value {other} is unsupported.")),
    }
}

/// `StringProtocol.data(using:allowLossyConversion:)` for `String`: x0 the encoding's
/// address, x2 the `Self` metadata, and x20 the string's address. Returns
/// `Optional<Data>`; UTF-8 always succeeds.
fn string_to_data(state: &SwiftState, call: &mut SwiftCall<'_>) -> Result<(), String> {
    if state.data_symbol(super::strings::STRING_METADATA) != Some(call.x[2]) {
        return Err("data(using:) is supported on String only.".into());
    }
    check_utf8(call.host, call.x[0])?;
    let value = [call.host.read_u64(call.x[20])?, call.host.read_u64(call.x[20] + 8)?];
    let bytes = abi::read_string(call.host, value)?;
    [call.x[0], call.x[1]] = make_data(call.host, state.foundation.heap_metadata, &bytes)?;
    Ok(())
}

/// `String(data:encoding:)`: the borrowed `Data` in x0 and x1 and the encoding's
/// address in x2. Returns `Optional<String>`, which is `nil` (two zero words) for
/// bytes that are not valid UTF-8.
fn data_to_string(call: &mut SwiftCall<'_>) -> Result<(), String> {
    check_utf8(call.host, call.x[2])?;
    let bytes = data_bytes(call.host, [call.x[0], call.x[1]])?;
    [call.x[0], call.x[1]] = if std::str::from_utf8(&bytes).is_ok() {
        abi::make_string(call.host, &bytes)?
    } else {
        [0, 0]
    };
    Ok(())
}

/// Builds a `Data` value in its `_Representation` encoding.
pub(super) fn make_data(
    host: &mut dyn SwiftHost,
    heap_metadata: u64,
    bytes: &[u8],
) -> Result<[u64; 2], String> {
    if bytes.is_empty() {
        return Ok([0, DATA_EMPTY << DATA_TAG_SHIFT]);
    }
    if bytes.len() <= DATA_INLINE_CAPACITY {
        let mut raw = [0_u8; 16];
        raw[..bytes.len()].copy_from_slice(bytes);
        raw[DATA_INLINE_CAPACITY] = bytes.len() as u8;
        return Ok([
            u64::from_le_bytes(raw[..8].try_into().unwrap()),
            u64::from_le_bytes(raw[8..].try_into().unwrap()),
        ]);
    }
    let length = i32::try_from(bytes.len()).map_err(|_| "Data exceeds the Int32 slice range.")?;
    let length = length as u64;
    let storage = abi::alloc_object(host, heap_metadata, STORAGE_HEADER + length)?;
    host.write_u64(storage + STORAGE_BYTES, storage + STORAGE_HEADER)?;
    host.write_u64(storage + STORAGE_LENGTH, length)?;
    host.write_u64(storage + STORAGE_CAPACITY, length)?;
    host.write_u64(storage + STORAGE_OFFSET, 0)?;
    host.write(storage + STORAGE_HEADER, bytes)?;
    Ok([length << 32, storage | (DATA_SLICE << DATA_TAG_SHIFT)])
}

/// Reads the bytes of a `Data` value in any `_Representation` case.
pub(super) fn data_bytes(host: &dyn SwiftHost, [low, high]: [u64; 2]) -> Result<Vec<u8>, String> {
    let (lower, upper, storage) = match high >> DATA_TAG_SHIFT {
        DATA_EMPTY => return Ok(Vec::new()),
        DATA_INLINE => {
            let mut raw = [0_u8; 16];
            raw[..8].copy_from_slice(&low.to_le_bytes());
            raw[8..].copy_from_slice(&high.to_le_bytes());
            let length = usize::from(raw[DATA_INLINE_CAPACITY]);
            return raw[..DATA_INLINE_CAPACITY]
                .get(..length)
                .map(<[u8]>::to_vec)
                .ok_or_else(|| "Invalid inline Data length.".into());
        }
        DATA_SLICE => (
            i64::from(low as u32 as i32),
            i64::from((low >> 32) as u32 as i32),
            high & DATA_PAYLOAD_MASK,
        ),
        DATA_LARGE => (
            host.read_u64(low + RANGE_REFERENCE_LOWER)? as i64,
            host.read_u64(low + RANGE_REFERENCE_UPPER)? as i64,
            high & DATA_PAYLOAD_MASK,
        ),
        _ => unreachable!(),
    };
    let length = usize::try_from(upper - lower)
        .ok()
        .filter(|length| *length <= 1 << 28)
        .ok_or("Invalid Data slice range.")?;
    let base = host.read_u64(storage + STORAGE_BYTES)?;
    let offset = host.read_u64(storage + STORAGE_OFFSET)? as i64;
    let address = base.wrapping_add_signed(lower - offset);
    host.read(address, length)
        .ok_or_else(|| format!("Data bytes outside mapped memory at {address:#x}."))
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;

    const STRING_TO_NSSTRING: &str = "_$sSS10FoundationE19_bridgeToObjectiveCSo8NSStringCyF";
    const NSSTRING_TO_STRING: &str =
        "_$sSS10FoundationE36_unconditionallyBridgeFromObjectiveCySSSo8NSStringCSgFZ";
    const NSARRAY_TO_ARRAY: &str =
        "_$sSa10FoundationE36_unconditionallyBridgeFromObjectiveCySayxGSo7NSArrayCSgFZ";
    const INT_TO_NSNUMBER: &str = "_$sSi10FoundationE19_bridgeToObjectiveCSo8NSNumberCyF";
    const NSURL_TO_URL: &str =
        "_$s10Foundation3URLV36_unconditionallyBridgeFromObjectiveCyACSo5NSURLCSgFZ";
    const URL_PATH: &str = "_$s10Foundation3URLV4pathSSvg";
    const DATA_TO_NSDATA: &str = "_$s10Foundation4DataV19_bridgeToObjectiveCSo6NSDataCyF";
    const NSDATA_TO_DATA: &str =
        "_$s10Foundation4DataV36_unconditionallyBridgeFromObjectiveCyACSo6NSDataCSgFZ";

    /// Scratch memory for test values passed by address.
    const SCRATCH: u64 = 0x5000_0000;

    fn string_value(host: &mut TestHost, text: &[u8]) -> [u64; 2] {
        abi::make_string(host, text).unwrap()
    }

    #[test]
    fn strings_bridge_both_ways() {
        for text in [
            &b"Documents"[..],
            b"/home/ycode/Library/Application Support",
        ] {
            // The test heap is deterministic, so the value built in a scratch host
            // matches the one the setup writes into the real one.
            let value = string_value(&mut TestHost::new(Vec::new()), text);
            let (result, x, _, host) = run(STRING_TO_NSSTRING, &value, |_, host| {
                assert_eq!(string_value(host, text), value);
            });
            assert_eq!(result.unwrap(), 0x1234);
            assert_eq!(host.objc[&x[0]].0, FakeObject::String(text.to_vec()));
        }

        let (result, x, _, host) = run(NSSTRING_TO_STRING, &[TEST_OBJC_BASE + 16], |_, host| {
            host.object(FakeObject::String(b"/home/ycode/Documents".to_vec()));
        });
        assert_eq!(result.unwrap(), 0x1234);
        assert_eq!(
            abi::read_string(&host, [x[0], x[1]]).unwrap(),
            b"/home/ycode/Documents"
        );

        let (result, x, _, _) = run(NSSTRING_TO_STRING, &[0], |_, _| {});
        assert_eq!(result.unwrap(), 0x1234);
        assert_eq!([x[0], x[1]], [0, 0xe000_0000_0000_0000]);
    }

    #[test]
    fn ints_become_nsnumbers() {
        let (result, x, _, host) = run(INT_TO_NSNUMBER, &[(-5_i64) as u64], |_, _| {});
        assert_eq!(result.unwrap(), 0x1234);
        assert_eq!(host.objc[&x[0]].0, FakeObject::Number(-5));

        const NSNUMBER_TO_INT: &str =
            "_$sSi10FoundationE36_unconditionallyBridgeFromObjectiveCySiSo8NSNumberCSgFZ";
        let (result, x, _, _) = run(NSNUMBER_TO_INT, &[x[0]], |_, h| *h = host);
        assert_eq!(result.unwrap(), 0x1234);
        assert_eq!(x[0] as i64, -5);
        let (result, _, _, _) = run(NSNUMBER_TO_INT, &[0], |_, _| {});
        assert!(result.unwrap_err().contains("nil NSNumber"));
    }

    /// Lays out struct metadata named `module.name` in scratch memory.
    fn struct_metadata(host: &mut TestHost, module: &str, name: &str) -> u64 {
        let mut bytes = vec![0_u8; 0x100];
        // Metadata at 0: kind, descriptor (0x20). Descriptor: flags, parent (0x40),
        // name (0x60). Module at 0x40 with its name at 0x80.
        bytes[..8].copy_from_slice(&KIND_STRUCT.to_le_bytes());
        bytes[8..16].copy_from_slice(&(SCRATCH + 0x20).to_le_bytes());
        bytes[0x24..0x28].copy_from_slice(&(0x40_i32 - 0x24).to_le_bytes());
        bytes[0x28..0x2c].copy_from_slice(&(0x60_i32 - 0x28).to_le_bytes());
        bytes[0x48..0x4c].copy_from_slice(&(0x80_i32 - 0x48).to_le_bytes());
        bytes[0x60..0x60 + name.len()].copy_from_slice(name.as_bytes());
        bytes[0x80..0x80 + module.len()].copy_from_slice(module.as_bytes());
        host.map(SCRATCH, &bytes)
    }

    #[test]
    fn arrays_of_strings_bridge_from_nsarray() {
        let (result, x, state, host) = run(
            NSARRAY_TO_ARRAY,
            &[TEST_OBJC_BASE + 48, SCRATCH],
            |_, host| {
                host.object(FakeObject::String(b"/home/ycode/Documents".to_vec()));
                host.object(FakeObject::String(b"tmp".to_vec()));
                host.object(FakeObject::Array(vec![
                    TEST_OBJC_BASE + 16,
                    TEST_OBJC_BASE + 32,
                ]));
                struct_metadata(host, "Swift", "String");
            },
        );
        assert_eq!(result.unwrap(), 0x1234);
        let buffer = x[0];
        assert_eq!(
            host.read_u64(buffer).unwrap(),
            state.foundation.heap_metadata
        );
        let bytes = abi::read_array(&host, buffer, 16).unwrap();
        let words: Vec<u64> = bytes
            .chunks(8)
            .map(|chunk| u64::from_le_bytes(chunk.try_into().unwrap()))
            .collect();
        assert_eq!(
            abi::read_string(&host, [words[0], words[1]]).unwrap(),
            b"/home/ycode/Documents"
        );
        assert_eq!(
            abi::read_string(&host, [words[2], words[3]]).unwrap(),
            b"tmp"
        );
    }

    #[test]
    fn arrays_of_objects_retain_their_elements() {
        let (result, x, _, host) = run(
            NSARRAY_TO_ARRAY,
            &[TEST_OBJC_BASE + 32, SCRATCH],
            |_, host| {
                host.object(FakeObject::Number(3));
                host.object(FakeObject::Array(vec![TEST_OBJC_BASE + 16]));
                // AnyObject: a class-bound existential with no witness tables.
                let mut metadata = KIND_EXISTENTIAL.to_le_bytes().to_vec();
                metadata.extend_from_slice(&0_u64.to_le_bytes());
                host.map(SCRATCH, &metadata);
            },
        );
        assert_eq!(result.unwrap(), 0x1234);
        assert_eq!(
            abi::read_array(&host, x[0], 8).unwrap(),
            (TEST_OBJC_BASE + 16).to_le_bytes()
        );
        assert_eq!(host.objc[&(TEST_OBJC_BASE + 16)].1, 2);
    }

    #[test]
    fn nil_arrays_are_empty_and_other_elements_are_rejected() {
        let (result, x, _, host) = run(NSARRAY_TO_ARRAY, &[0, SCRATCH], |_, host| {
            struct_metadata(host, "Swift", "String");
        });
        assert_eq!(result.unwrap(), 0x1234);
        assert!(abi::read_array(&host, x[0], 16).unwrap().is_empty());

        let (result, ..) = run(
            NSARRAY_TO_ARRAY,
            &[TEST_OBJC_BASE + 32, SCRATCH],
            |_, host| {
                host.object(FakeObject::Number(3));
                host.object(FakeObject::Array(vec![TEST_OBJC_BASE + 16]));
                struct_metadata(host, "Swift", "Int");
            },
        );
        assert!(result.unwrap_err().contains("not supported"));
    }

    #[test]
    fn urls_bridge_and_report_decoded_paths() {
        let url = TEST_OBJC_BASE + 16;
        let (result, _, _, host) = run(
            NSURL_TO_URL,
            &[url, 0, 0, 0, 0, 0, 0, 0, SCRATCH],
            |_, host| {
                host.object(FakeObject::Url(b"/home/ycode/Documents".to_vec()));
                host.map(SCRATCH, &[0xff; 8]);
            },
        );
        assert_eq!(result.unwrap(), 0x1234);
        assert_eq!(host.read_u64(SCRATCH).unwrap(), url);
        assert_eq!(host.objc[&url].1, 2);

        for (text, path) in [
            (&b"/home/ycode/Documents"[..], &b"/home/ycode/Documents"[..]),
            (
                b"file:///home/ycode/Shared%20Group/",
                b"/home/ycode/Shared Group",
            ),
            (b"https://example.com/a%2Fb?q=1#f", b"/a/b"),
            (b"/", b"/"),
        ] {
            let mut x = [0_u64; 21];
            x[20] = SCRATCH;
            let (result, x, _, host) = run(URL_PATH, &x, |_, host| {
                host.object(FakeObject::Url(text.to_vec()));
                host.map(SCRATCH, &url.to_le_bytes());
            });
            assert_eq!(result.unwrap(), 0x1234);
            assert_eq!(abi::read_string(&host, [x[0], x[1]]).unwrap(), path);
        }

        let (result, ..) = run(NSURL_TO_URL, &[0], |_, _| {});
        assert!(result.is_err());
    }

    #[test]
    fn urls_from_strings_and_back_to_nsurl() {
        const URL_FROM_STRING: &str = "_$s10Foundation3URLV6stringACSgSSh_tcfC";
        const URL_TO_NSURL: &str = "_$s10Foundation3URLV19_bridgeToObjectiveCSo5NSURLCyF";
        for (text, expected) in [
            (&b"https://example.com/ycode"[..], Some(&b"https://example.com/ycode"[..])),
            (b"tel:+15555550123", Some(b"tel:+15555550123")),
            (b"https://example.com/a b?q=\xc3\xa9", Some(b"https://example.com/a%20b?q=%C3%A9")),
            (b"https://example.com/%41", Some(b"https://example.com/%41")),
            (b"", None),
            (b":no-scheme", None),
            (b"https://example.com/%4", None),
        ] {
            let value = string_value(&mut TestHost::new(Vec::new()), text);
            let (result, _, _, host) = run(
                URL_FROM_STRING,
                &[value[0], value[1], 0, 0, 0, 0, 0, 0, SCRATCH],
                |_, host| {
                    assert_eq!(string_value(host, text), value);
                    host.map(SCRATCH, &[0xff; 8]);
                },
            );
            assert_eq!(result.unwrap(), 0x1234);
            let url = host.read_u64(SCRATCH).unwrap();
            match expected {
                Some(expected) => {
                    assert_eq!(host.objc[&url].0, FakeObject::Url(expected.to_vec()));
                }
                None => assert_eq!(url, 0, "{}", text.escape_ascii()),
            }
        }

        // `_bridgeToObjectiveC` returns the NSURL at +1.
        let mut x = [0_u64; 21];
        x[20] = SCRATCH;
        let url = TEST_OBJC_BASE + 16;
        let (result, x, _, host) = run(URL_TO_NSURL, &x, |_, host| {
            host.object(FakeObject::Url(b"https://example.com".to_vec()));
            host.map(SCRATCH, &url.to_le_bytes());
        });
        assert_eq!(result.unwrap(), 0x1234);
        assert_eq!((x[0], host.objc[&url].1), (url, 2));
    }

    #[test]
    fn url_metadata_has_a_descriptor_and_value_witnesses() {
        let (result, x, state, host) = run(URL_METADATA_ACCESSOR, &[0], |_, _| {});
        assert_eq!(result.unwrap(), 0x1234);
        let metadata = x[0];
        assert_eq!(x[1], 0);
        assert_eq!(metadata, state.foundation.url_metadata);
        assert_eq!(host.read_u64(metadata).unwrap(), KIND_STRUCT);
        let descriptor = host.read_u64(metadata + 8).unwrap();
        assert_eq!(
            Some(descriptor),
            state.data_symbol("_$s10Foundation3URLVMn")
        );
        assert_eq!(host.read(descriptor, 4).unwrap(), 0x51_u32.to_le_bytes());
        let name = relative_target(&host, descriptor + 8).unwrap();
        assert_eq!(host.read_c_string(name).unwrap(), b"URL");
        let module = relative_target(&host, descriptor + 4).unwrap();
        let module_name = relative_target(&host, module + 8).unwrap();
        assert_eq!(host.read_c_string(module_name).unwrap(), b"Foundation");
        let accessor = relative_target(&host, descriptor + 12).unwrap();
        assert_eq!(
            state.stubs().find(|(a, _)| *a == accessor).unwrap().1,
            URL_METADATA_ACCESSOR
        );
        let vwt = host.read_u64(metadata - 8).unwrap();
        assert_eq!(host.read_u64(vwt + VWT_SIZE).unwrap(), 8);
        assert_eq!(host.read_u64(vwt + VWT_SIZE + 8).unwrap(), 8);
    }

    /// Runs the URL value witness at `index` in the table.
    fn witness(index: u64, args: &[u64], url: &mut TestHost) -> (Result<u64, String>, [u64; 32]) {
        let (state, data) = SwiftState::install().unwrap();
        let vwt = {
            let full = state.data_symbol("_$s10Foundation3URLVMf").unwrap();
            let offset = (full - super::super::SWIFT_DATA_BASE) as usize;
            u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap())
        };
        let offset = (vwt + 8 * index - super::super::SWIFT_DATA_BASE) as usize;
        let stub = u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap());
        let name = state.stubs().find(|(a, _)| *a == stub).unwrap().1;
        let mut state = state;
        let mut x = [0; 32];
        x[..args.len()].copy_from_slice(args);
        x[30] = 0x1234;
        let mut v = [[0; 16]; 32];
        let mut call = SwiftCall {
            name,
            x: &mut x,
            v: &mut v,
            sp: 0,
            tid: 0,
            host: url,
        };
        let result = state.call(&mut call).unwrap();
        (result, x)
    }

    #[test]
    fn url_value_witnesses_manage_the_nsurl_reference() {
        let (_, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        let first = host.object(FakeObject::Url(b"/a".to_vec()));
        let second = host.object(FakeObject::Url(b"/b".to_vec()));
        host.map(SCRATCH, &[0; 16]);
        let [dest, src] = [SCRATCH, SCRATCH + 8];
        host.write_u64(src, first).unwrap();

        // initializeWithCopy
        let (result, x) = witness(2, &[dest, src, 0], &mut host);
        assert_eq!(result.unwrap(), 0x1234);
        assert_eq!(x[0], dest);
        assert_eq!(host.read_u64(dest).unwrap(), first);
        assert_eq!(host.objc[&first].1, 2);

        // assignWithCopy replaces and releases the old URL.
        host.write_u64(src, second).unwrap();
        witness(3, &[dest, src, 0], &mut host).0.unwrap();
        assert_eq!(host.read_u64(dest).unwrap(), second);
        assert_eq!((host.objc[&first].1, host.objc[&second].1), (1, 2));

        // assignWithTake moves without retaining.
        host.write_u64(src, first).unwrap();
        witness(5, &[dest, src, 0], &mut host).0.unwrap();
        assert_eq!((host.objc[&first].1, host.objc[&second].1), (1, 1));

        // initializeWithTake and initializeBufferWithCopyOfBuffer.
        witness(4, &[dest, src, 0], &mut host).0.unwrap();
        assert_eq!(host.objc[&first].1, 1);
        witness(0, &[dest, src, 0], &mut host).0.unwrap();
        assert_eq!(host.objc[&first].1, 2);

        // destroy
        witness(1, &[dest, 0], &mut host).0.unwrap();
        assert_eq!(host.objc[&first].1, 1);

        // Optional<URL>: nil is the zero pointer.
        witness(7, &[dest, 1, 1, 0], &mut host).0.unwrap();
        assert_eq!(host.read_u64(dest).unwrap(), 0);
        assert_eq!(witness(6, &[dest, 1, 0], &mut host).1[0], 1);
        witness(7, &[dest, 0, 1, 0], &mut host).0.unwrap();
        assert_eq!(host.read_u64(dest).unwrap(), 0);
        host.write_u64(dest, first).unwrap();
        assert_eq!(witness(6, &[dest, 1, 0], &mut host).1[0], 0);
    }

    #[test]
    fn data_round_trips_through_every_size_class() {
        for bytes in [
            &b""[..],
            b"\x01\x02\x03",
            b"exactly 14 by",
            b"a message longer than fourteen bytes",
        ] {
            let (result, x, _, host) = run(NSDATA_TO_DATA, &[TEST_OBJC_BASE + 16], |_, host| {
                host.object(FakeObject::Data(bytes.to_vec()));
            });
            assert_eq!(result.unwrap(), 0x1234);
            let tag = x[1] >> DATA_TAG_SHIFT;
            match bytes.len() {
                0 => assert_eq!([x[0], x[1]], [0, 0xc000_0000_0000_0000]),
                1..=14 => assert_eq!(tag, DATA_INLINE),
                _ => assert_eq!(tag, DATA_SLICE),
            }
            assert_eq!(data_bytes(&host, [x[0], x[1]]).unwrap(), bytes);

            let value = [x[0], x[1]];
            let mut host = host;
            let (state, _) = SwiftState::install().unwrap();
            let mut state = state;
            let mut regs = [0; 32];
            regs[..2].copy_from_slice(&value);
            regs[30] = 0x1234;
            let mut v = [[0; 16]; 32];
            let mut call = SwiftCall {
                name: DATA_TO_NSDATA,
                x: &mut regs,
                v: &mut v,
                sp: 0,
                tid: 0,
                host: &mut host,
            };
            assert_eq!(state.call(&mut call).unwrap().unwrap(), 0x1234);
            assert_eq!(host.objc[&regs[0]].0, FakeObject::Data(bytes.to_vec()));
        }

        let (result, x, _, _) = run(NSDATA_TO_DATA, &[0], |_, _| {});
        assert_eq!(result.unwrap(), 0x1234);
        assert_eq!(x[1] >> DATA_TAG_SHIFT, DATA_EMPTY);
    }

    #[test]
    fn data_reads_large_slices_with_offsets() {
        let mut host = TestHost::new(vec![0; 64]);
        let payload = b"0123456789abcdefghij";
        let storage = abi::alloc_object(&mut host, 0, STORAGE_HEADER + 20).unwrap();
        host.write(storage + STORAGE_HEADER, payload).unwrap();
        host.write_u64(storage + STORAGE_BYTES, storage + STORAGE_HEADER)
            .unwrap();
        host.write_u64(storage + STORAGE_OFFSET, 100).unwrap();
        let range = abi::alloc_object(&mut host, 0, 32).unwrap();
        host.write_u64(range + RANGE_REFERENCE_LOWER, 105).unwrap();
        host.write_u64(range + RANGE_REFERENCE_UPPER, 110).unwrap();
        let value = [range, storage | (DATA_LARGE << DATA_TAG_SHIFT)];
        assert_eq!(data_bytes(&host, value).unwrap(), b"56789");
        let slice = [102 | (104 << 32), storage | (DATA_SLICE << DATA_TAG_SHIFT)];
        assert_eq!(data_bytes(&host, slice).unwrap(), b"23");
    }

    #[test]
    fn host_heap_objects_are_freed_by_their_destroy_witness() {
        let (result, ..) = run(HEAP_OBJECT_DESTROY, &[TEST_HEAP_BASE], |_, _| {});
        assert_eq!(result.unwrap(), 0x1234);
    }

    /// Runs a Foundation import with x registers and d0.
    fn run_with_double(
        name: &str,
        args: &[u64],
        d0: f64,
        host: &mut TestHost,
    ) -> ([u64; 32], [[u8; 16]; 32]) {
        let (mut state, _) = SwiftState::install().unwrap();
        let mut x = [0; 32];
        x[..args.len()].copy_from_slice(args);
        x[30] = 0x1234;
        let mut v = [[0; 16]; 32];
        v[0][..8].copy_from_slice(&d0.to_bits().to_le_bytes());
        let mut call = SwiftCall {
            name,
            x: &mut x,
            v: &mut v,
            sp: 0,
            tid: 0,
            host,
        };
        assert_eq!(state.call(&mut call).unwrap().unwrap(), 0x1234);
        (x, v)
    }

    #[test]
    fn bools_and_doubles_bridge_through_nsnumber() {
        let (_, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        let (x, _) = run_with_double(BOOL_TO_NSNUMBER, &[0xff01], 0.0, &mut host);
        assert_eq!(host.objc[&x[0]].0, FakeObject::Bool(true));
        let (x, _) = run_with_double(DOUBLE_TO_NSNUMBER, &[], 2.5, &mut host);
        let number = x[0];
        assert_eq!(host.objc[&number].0, FakeObject::Double(2.5));

        let (x, v) = run_with_double(NSNUMBER_TO_DOUBLE, &[number], 0.0, &mut host);
        assert_eq!(f64::from_le_bytes(v[0][..8].try_into().unwrap()), 2.5);
        let _ = x;
        let flag = host.object(FakeObject::Number(0));
        let (x, _) = run_with_double(NSNUMBER_TO_BOOL, &[flag], 0.0, &mut host);
        assert_eq!(x[0], 0);
        let (x, _) = run_with_double(NSNUMBER_TO_BOOL, &[number], 0.0, &mut host);
        assert_eq!(x[0], 1);
    }

    #[test]
    fn nsdictionaries_bridge_to_string_keyed_dictionaries() {
        // Data symbols have the same addresses in every installation.
        let (installed, _) = SwiftState::install().unwrap();
        let string = installed.data_symbol("_$sSSN").unwrap();
        let int = installed.data_symbol("_$sSiN").unwrap();
        // [String: String]: keys and values both bridge from NSString.
        let (result, x, _, host) = run(
            NSDICTIONARY_TO_DICTIONARY,
            &[TEST_OBJC_BASE + 48, string, string, 0],
            |_, host| {
                host.object(FakeObject::String(b"flutter.name".to_vec()));
                host.object(FakeObject::String(b"Ycode".to_vec()));
                host.object(FakeObject::Dictionary(vec![(
                    TEST_OBJC_BASE + 16,
                    TEST_OBJC_BASE + 32,
                )]));
            },
        );
        assert_eq!(result.unwrap(), 0x1234);
        let entries = hashed::entries(&host, x[0], string, string).unwrap();
        assert_eq!(entries.len(), 1);
        let (key, value) = entries[0];
        let read = |address: u64| {
            let words = [
                host.read_u64(address).unwrap(),
                host.read_u64(address + 8).unwrap(),
            ];
            abi::read_string(&host, words).unwrap()
        };
        assert_eq!(read(key), b"flutter.name");
        assert_eq!(read(value), b"Ycode");

        // nil is the empty dictionary.
        let (result, x, state, _) = run(
            NSDICTIONARY_TO_DICTIONARY,
            &[0, string, string, 0],
            |_, _| {},
        );
        assert_eq!(result.unwrap(), 0x1234);
        assert_eq!(
            Some(x[0]),
            state.data_symbol("__swiftEmptyDictionarySingleton")
        );

        // Other key types are reported.
        let (result, ..) = run(NSDICTIONARY_TO_DICTIONARY, &[0, int, string, 0], |_, _| {});
        assert!(result.unwrap_err().contains("key type"));
    }

    #[test]
    fn notifications_bridge_with_anyhashable_keyed_user_info() {
        let (mut state, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        let key = host.object(FakeObject::String(b"UIKeyboardIsLocalUserInfoKey".to_vec()));
        let value = host.object(FakeObject::String(b"yes".to_vec()));
        let info = host.object(FakeObject::Dictionary(vec![(key, value)]));
        let object = host.object(FakeObject::Notification(b"UIKeyboardWillShowNotification".to_vec(), info));

        // Notification._unconditionallyBridgeFromObjectiveC keeps a reference.
        let notification = host.alloc(8).unwrap();
        let mut x = [0; 32];
        [x[0], x[8]] = [object, notification];
        call_in(&mut state, &mut host, NOTIFICATION_FROM_OBJC, &mut x);
        assert_eq!(host.read_u64(notification).unwrap(), object);
        assert_eq!(host.objc[&object].1, 2);

        let mut x = [0; 32];
        x[20] = notification;
        call_in(&mut state, &mut host, NOTIFICATION_NAME, &mut x);
        assert_eq!(host.nsstring_bytes(x[0]).unwrap(), b"UIKeyboardWillShowNotification");

        // [AnyHashable: String]: each key holds a String with String's Hashable
        // table, and probes as its String does.
        let any_hashable = state.data_symbol("_$ss11AnyHashableVN").unwrap();
        let string = state.data_symbol("_$sSSN").unwrap();
        let mut x = [0; 32];
        [x[0], x[1], x[2]] = [info, any_hashable, string];
        call_in(&mut state, &mut host, NSDICTIONARY_TO_DICTIONARY, &mut x);
        let entries = hashed::entries(&host, x[0], any_hashable, string).unwrap();
        assert_eq!(entries.len(), 1);
        let (key, _) = entries[0];
        let words: Vec<u64> = (0..5).map(|index| host.read_u64(key + 8 * index).unwrap()).collect();
        assert_eq!(abi::read_string(&host, [words[0], words[1]]).unwrap(), b"UIKeyboardIsLocalUserInfoKey");
        assert_eq!(words[3], string);
        assert_eq!(Some(words[4]), state.data_symbol("_$sSSSHsWP"));

        // A notification without userInfo has a nil dictionary.
        let bare = host.object(FakeObject::Notification(b"N".to_vec(), 0));
        host.write_u64(notification, bare).unwrap();
        let mut x = [0; 32];
        x[20] = notification;
        x[0] = 1;
        call_in(&mut state, &mut host, NOTIFICATION_USER_INFO, &mut x);
        assert_eq!(x[0], 0);
    }

    #[test]
    fn bridged_dictionaries_retain_their_entries_and_free_the_slots() {
        let (result, x, _, host) = run(
            MAKE_NSDICTIONARY,
            &[TEST_HEAP_BASE, TEST_HEAP_BASE + 16, 2],
            |_, host| {
                let key = host.object(FakeObject::String(b"a".to_vec()));
                let other = host.object(FakeObject::String(b"b".to_vec()));
                let value = host.object(FakeObject::Number(1));
                for (index, word) in [key, other, value, value].into_iter().enumerate() {
                    host.write_u64(TEST_HEAP_BASE + 8 * index as u64, word)
                        .unwrap();
                }
                host.heap_used = 32;
            },
        );
        assert_eq!(result.unwrap(), 0x1234);
        let value = TEST_OBJC_BASE + 48;
        assert_eq!(
            host.objc[&x[0]].0,
            FakeObject::Dictionary(vec![
                (TEST_OBJC_BASE + 16, value),
                (TEST_OBJC_BASE + 32, value)
            ])
        );
        // The dictionary's references replace the +1 slot references.
        assert_eq!(host.objc[&value].1, 1);
        assert_eq!(host.objc[&(TEST_OBJC_BASE + 16)].1, 1);
    }

    fn call_in(state: &mut SwiftState, host: &mut TestHost, name: &str, x: &mut [u64; 32]) {
        run_guest(state, host, name, x, &mut |target, _, _| {
            panic!("unexpected guest call to {target:#x}")
        })
        .unwrap();
    }

    #[test]
    fn strings_convert_to_and_from_utf8_data() {
        let (mut state, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        let encoding = host.alloc(8).unwrap();
        let mut x = [0; 32];
        x[8] = encoding;
        call_in(&mut state, &mut host, ENCODING_UTF8, &mut x);
        assert_eq!(host.read_u64(encoding).unwrap(), UTF8_RAW_VALUE);

        let text = "a value longer than fourteen bytes, café";
        let string = abi::make_string(&mut host, text.as_bytes()).unwrap();
        let receiver = host.alloc(16).unwrap();
        host.write_u64(receiver, string[0]).unwrap();
        host.write_u64(receiver + 8, string[1]).unwrap();
        let mut x = [0; 32];
        x[0] = encoding;
        x[2] = state.data_symbol("_$sSSN").unwrap();
        x[20] = receiver;
        call_in(&mut state, &mut host, STRING_TO_DATA, &mut x);
        let value = [x[0], x[1]];
        assert_eq!(data_bytes(&host, value).unwrap(), text.as_bytes());

        let mut x = [0; 32];
        [x[0], x[1], x[2]] = [value[0], value[1], encoding];
        call_in(&mut state, &mut host, DATA_TO_STRING, &mut x);
        assert_eq!(abi::read_string(&host, [x[0], x[1]]).unwrap(), text.as_bytes());
        // Invalid UTF-8 is nil.
        let invalid = make_data(&mut host, state.foundation.heap_metadata, b"\xff\xfe").unwrap();
        let mut x = [0; 32];
        [x[0], x[1], x[2]] = [invalid[0], invalid[1], encoding];
        call_in(&mut state, &mut host, DATA_TO_STRING, &mut x);
        assert_eq!([x[0], x[1]], [0, 0]);
        let mut x = [0; 32];
        [x[0], x[1]] = value;
        call_in(&mut state, &mut host, DATA_COUNT, &mut x);
        assert_eq!(x[0], text.len() as u64);
        // Other encodings are reported.
        host.write_u64(encoding, 1).unwrap();
        let (result, ..) = run(DATA_TO_STRING, &[invalid[0], invalid[1], encoding], |_, _| {});
        assert!(result.is_err());
    }

    #[test]
    fn data_value_witnesses_retain_release_and_encode_nil() {
        let (mut state, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        let mut x = [0; 32];
        call_in(&mut state, &mut host, DATA_METADATA_ACCESSOR, &mut x);
        let metadata = x[0];
        assert_eq!(Some(metadata), state.data_symbol("_$s10Foundation4DataVN"));
        let table = host.read_u64(metadata - 8).unwrap();
        assert_eq!(host.read_u64(table + VWT_SIZE).unwrap(), 16);

        let value = make_data(&mut host, state.foundation.heap_metadata, &[7; 32]).unwrap();
        let storage = value[1] & DATA_PAYLOAD_MASK;
        let refcount = host.read_u64(storage + 8).unwrap();
        let (src, dest) = (host.alloc(16).unwrap(), host.alloc(16).unwrap());
        host.write_u64(src, value[0]).unwrap();
        host.write_u64(src + 8, value[1]).unwrap();
        // initializeWithCopy retains the storage.
        let mut x = [0; 32];
        [x[0], x[1], x[2]] = [dest, src, metadata];
        call_in(&mut state, &mut host, DATA_WITNESSES[2], &mut x);
        assert_eq!(x[0], dest);
        assert_eq!(host.read_u64(dest + 8).unwrap(), value[1]);
        assert!(host.read_u64(storage + 8).unwrap() > refcount);
        // destroy releases it through swift_release.
        let mut x = [0; 32];
        [x[0], x[1]] = [dest, metadata];
        call_in(&mut state, &mut host, DATA_WITNESSES[1], &mut x);
        assert_eq!(host.read_u64(storage + 8).unwrap(), refcount);

        // Optional<Data>.none uses the top nibble of the second word.
        let mut x = [0; 32];
        [x[0], x[1], x[2]] = [dest, 1, 1];
        call_in(&mut state, &mut host, DATA_WITNESSES[7], &mut x);
        assert_eq!(host.read_u64(dest + 8).unwrap(), 0xf << 60);
        let mut x = [0; 32];
        [x[0], x[1]] = [dest, 1];
        call_in(&mut state, &mut host, DATA_WITNESSES[6], &mut x);
        assert_eq!(x[0], 1);
        let mut x = [0; 32];
        [x[0], x[1]] = [src, 1];
        call_in(&mut state, &mut host, DATA_WITNESSES[6], &mut x);
        assert_eq!(x[0], 0);
        assert!(data_references([0, 0xf << 60]).is_empty());
    }

    #[test]
    fn nsarrays_of_object_keyed_dictionaries_bridge_to_native_dictionaries() {
        let (mut state, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        // `[CFString: String]`: a foreign class key, as Security queries use.
        let int_witnesses = state.data_symbol("_$sSiWV").unwrap();
        let key_type = host.alloc(24).unwrap();
        host.write_u64(key_type, int_witnesses).unwrap();
        host.write_u64(key_type + 8, 0x203).unwrap();
        let key_type = key_type + 8;
        let any = state.data_symbol("_$sSSN").unwrap();
        let element = hashed::metadata(&mut state, &mut host, key_type, any, false).unwrap();
        let key = host.object(FakeObject::String(b"acct".to_vec()));
        let value = host.object(FakeObject::String(b"token".to_vec()));
        let item = host.object(FakeObject::Dictionary(vec![(key, value)]));
        let array = host.object(FakeObject::Array(vec![item, item]));
        let mut x = [0; 32];
        [x[0], x[1]] = [array, element];
        call_in(&mut state, &mut host, NSARRAY_TO_ARRAY, &mut x);
        let buffer = x[0];
        assert_eq!(host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET).unwrap(), 2);
        let storage = host.read_u64(buffer + abi::ARRAY_ELEMENTS_OFFSET).unwrap();
        let entries = hashed::entries(&host, storage, key_type, any).unwrap();
        assert_eq!(entries.len(), 1);
        // The key object itself is the key.
        assert_eq!(host.read_u64(entries[0].0).unwrap(), key);
    }
}
