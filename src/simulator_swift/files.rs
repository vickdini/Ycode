//! `Data(contentsOf:options:)` and `Data.write(to:options:)` for file URLs,
//! and the `CocoaError` codes that `catch` clauses match against.
//!
//! The simulator owns the guest file system, so it passes a [`Files`] to
//! [`super::SwiftState::file_call`] before the other Swift groups run. Failures
//! throw `NSError`s in `NSCocoaErrorDomain`, as Foundation does.
//!
//! `CocoaError.Code` is a resilient struct holding its `Int` raw value, so it
//! takes `Int`'s value witnesses. An `NSError` is itself a Swift `Error`, so
//! `_convertNSErrorToError` returns it, and `~=` compares its domain and code.

use super::{Outcome, SwiftCall, SwiftData, SwiftState, foundation};

const CODE_ACCESSOR: &str = "_$s10Foundation10CocoaErrorV4CodeVMa";
const CODE_CONFORMANCE: &str = "_$s10Foundation10CocoaErrorV4CodeVAA01_cD8ProtocolAAMc";
const ERROR_CODE_PROTOCOL: &str = "_$s10Foundation18_ErrorCodeProtocolMp";
const MATCHES: &str = "_$s10Foundation18_ErrorCodeProtocolPAAE2teoiySbx_s0B0_ptFZ";
pub(super) const DATA_COLLECTION: &str = "_$s10Foundation4DataVSlAAMc";
const DATA_COLLECTION_WITNESS: &str = "_ycode$s10Foundation4DataVSlAAWP.unsupported";
const CONVERT_NSERROR: &str = "_$s10Foundation22_convertNSErrorToErrorys0E0_pSo0C0CSgF";
/// `CocoaError` code getters and their raw values.
const CODES: [(&str, i64); 5] = [
    ("_$s10Foundation10CocoaErrorV14fileNoSuchFileAC4CodeVvgZ", 4),
    ("_$s10Foundation10CocoaErrorV19fileWriteFileExistsAC4CodeVvgZ", 516),
    ("_$s10Foundation10CocoaErrorV18fileReadNoSuchFileAC4CodeVvgZ", 260),
    ("_$s10Foundation10CocoaErrorV15fileReadUnknownAC4CodeVvgZ", 256),
    ("_$s10Foundation10CocoaErrorV16fileWriteUnknownAC4CodeVvgZ", 512),
];

#[derive(Default)]
pub struct State {
    code_metadata: u64,
}

pub fn install(state: &mut SwiftState, data: &mut SwiftData) {
    let foundation = data.anonymous(16);
    let name = data.c_string(b"Foundation");
    data.set_relative(foundation + 8, name);
    let cocoa_error = data.anonymous(28);
    data.set_u32(cocoa_error, 0x51);
    data.set_relative(cocoa_error + 4, foundation);
    let name = data.c_string(b"CocoaError");
    data.set_relative(cocoa_error + 8, name);

    let descriptor = data.symbol("_$s10Foundation10CocoaErrorV4CodeVMn", 28);
    data.set_u32(descriptor, 0x51);
    data.set_relative(descriptor + 4, cocoa_error);
    let name = data.c_string(b"Code");
    data.set_relative(descriptor + 8, name);
    let accessor = data.stub(CODE_ACCESSOR);
    data.set_relative(descriptor + 12, accessor);
    let int_witnesses = data
        .existing("_$sSiWV")
        .expect("the strings group installs Int before Foundation");
    let full = data.anonymous(24);
    data.set_u64(full, int_witnesses);
    data.set_u64(full + 8, 0x200);
    data.set_u64(full + 16, descriptor);
    state.files.code_metadata = full + 8;

    let error_code = super::collections::protocol(
        data,
        ERROR_CODE_PROTOCOL,
        foundation,
        b"_ErrorCodeProtocol",
        None,
        &[],
        &[],
    );
    let table = data.anonymous(8);
    super::collections::conformance(data, CODE_CONFORMANCE, error_code, descriptor, table);
    // Data: Collection, which generic code such as `isEmpty` takes; host
    // functions answer for it.
    if let (Some(collection), Some(data_descriptor)) =
        (data.existing("_$sSlMp"), data.existing("_$s10Foundation4DataVMn"))
    {
        let slots = super::collections::COLLECTION_WITNESS_SLOTS;
        let table = data.anonymous(8 * (slots as usize + 1));
        let unsupported = data.stub(DATA_COLLECTION_WITNESS);
        for slot in 1..=slots {
            data.set_u64(table + 8 * slot, unsupported);
        }
        super::collections::conformance(data, DATA_COLLECTION, collection, data_descriptor, table);
    }
    for name in [MATCHES, CONVERT_NSERROR] {
        data.stub(name);
    }
    for (name, _) in CODES {
        data.stub(name);
    }
}

pub fn call(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Option<Result<Outcome, String>> {
    if let Some(&(_, code)) = CODES.iter().find(|(name, _)| *name == call.name) {
        // x8 the Code.
        return Some(call.host.write_u64(call.x[8], code as u64).map(|()| Outcome::Return));
    }
    Some(match call.name {
        CODE_ACCESSOR => {
            [call.x[0], call.x[1]] = [state.files.code_metadata, 0];
            Ok(Outcome::Return)
        }
        // x0 the NSError (borrowed); returns it +1 as an Error.
        CONVERT_NSERROR => (|| {
            if call.x[0] != 0 {
                call.host.foundation_retain(call.x[0])?;
            }
            Ok(Outcome::Return)
        })(),
        // x0 the code by address, x1 the error, x2 Self, x3 the witness table.
        MATCHES => (|| {
            let code = call.host.read_u64(call.x[0])? as i64;
            let matched = call
                .host
                .nserror_parts(call.x[1])
                .is_some_and(|(domain, error_code)| domain == COCOA_ERROR_DOMAIN && error_code == code);
            call.x[0] = u64::from(matched);
            Ok(Outcome::Return)
        })(),
        _ => return None,
    })
}

const DATA_CONTENTS_OF: &str =
    "_$s10Foundation4DataV10contentsOf7optionsAcA3URLVh_So20NSDataReadingOptionsVtKcfC";
const DATA_WRITE: &str =
    "_$s10Foundation4DataV5write2to7optionsyAA3URLV_So20NSDataWritingOptionsVtKF";

const COCOA_ERROR_DOMAIN: &[u8] = b"NSCocoaErrorDomain";
const ENOENT: i32 = 2;
/// `CocoaError.fileNoSuchFile`, `fileReadNoSuchFile`, `fileReadUnknown`, and
/// `fileWriteUnknown`.
const FILE_NO_SUCH_FILE: i64 = 4;
const FILE_READ_NO_SUCH_FILE: i64 = 260;
const FILE_READ_UNKNOWN: i64 = 256;
const FILE_WRITE_UNKNOWN: i64 = 512;

/// The guest file system, by guest path.
pub trait Files {
    fn read(&mut self, path: &str) -> Result<Vec<u8>, i32>;
    fn write(&mut self, path: &str, bytes: &[u8]) -> Result<(), i32>;
}

/// Whether `name` is one of the calls [`file_call`] handles.
pub fn is_file_call(name: &str) -> bool {
    matches!(name, DATA_CONTENTS_OF | DATA_WRITE)
}

/// Runs a file call. Data(contentsOf:options:): x0 the URL by address, x1
/// the options; returns the Data in x0 and x1. write(to:options:): x0 the URL
/// by address, x1 the options, x2 and x3 the Data. Errors go to x21.
pub fn file_call(
    state: &SwiftState,
    call: &mut SwiftCall<'_>,
    files: &mut dyn Files,
) -> Result<(), String> {
    let url = call.host.read_u64(call.x[0])?;
    let text = call.host.nsurl_string(url)?;
    let path = String::from_utf8_lossy(&foundation::file_path(&text)).into_owned();
    let failure = if call.name == DATA_CONTENTS_OF {
        match files.read(&path) {
            Ok(bytes) => {
                [call.x[0], call.x[1]] =
                    foundation::make_data(call.host, state.foundation.heap_metadata, &bytes)?;
                None
            }
            Err(ENOENT) => Some((FILE_READ_NO_SUCH_FILE, "The file doesn’t exist.")),
            Err(_) => Some((FILE_READ_UNKNOWN, "The file couldn’t be opened.")),
        }
    } else {
        let bytes = foundation::data_bytes(call.host, [call.x[2], call.x[3]])?;
        match files.write(&path, &bytes) {
            Ok(()) => None,
            Err(ENOENT) => Some((FILE_NO_SUCH_FILE, "The folder doesn’t exist.")),
            Err(_) => Some((FILE_WRITE_UNKNOWN, "The file couldn’t be saved.")),
        }
    };
    if let Some((code, description)) = failure {
        let path_note = format!("{description} ({path})");
        call.x[21] = call
            .host
            .make_nserror(COCOA_ERROR_DOMAIN, code, path_note.as_bytes())?;
    }
    Ok(())
}
