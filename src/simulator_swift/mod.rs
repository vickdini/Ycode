//! Host emulation of the iOS Swift runtime and standard library.
//!
//! ARM64 guest code links these symbols from `/usr/lib/swift`, which the simulator
//! does not load. Compiled Swift inlines much of the standard library, so values the
//! host creates or reads must follow the real Swift ABI (see [`abi`]).
//!
//! Each submodule owns one group of symbols. `install` lays out the data symbols the
//! group exports (type metadata, witness tables, protocol descriptors) and `call`
//! handles the functions. A group returns `None` from `call` for names it does not own.

// Groups are filled in incrementally; drop this once each uses the scaffold.
#![allow(dead_code)]

pub mod abi;
mod calendar;
mod numbers;
mod casts;
pub use calendar::set_guest_time;
mod codable;
mod files;
pub use files::Files;
mod collections;
mod cryptokit;
mod dispatch;
pub mod foundation;
mod hashed;
mod metadata;
mod network;
mod option_sets;
mod runtime;
mod strings;
mod varargs;

pub use runtime::is_native_object;

use std::collections::BTreeMap;

/// Guest address of the writable region holding Swift data symbols.
pub const SWIFT_DATA_BASE: u64 = 0x1f00_0000_0000;
const SWIFT_DATA_LIMIT: usize = 4 << 20;
/// Function pointers stored in Swift data (for example witness table entries) point
/// here. The executor treats these addresses as host imports and never fetches them.
pub const SWIFT_STUB_BASE: u64 = SWIFT_DATA_BASE + 0x0800_0000;
const SWIFT_STUB_STRIDE: u64 = 16;
/// Return address that resumes a host frame after a guest callback.
pub const SWIFT_CONTINUATION_RETURN: u64 = u64::MAX - 20;

/// Guest memory and runtime services the simulator provides to Swift handlers.
///
/// Groups that need more simulator state (Objective-C classes, Foundation objects)
/// add methods here with a default that reports the gap, and implement them in the
/// adapter in `simulator.rs`.
pub trait SwiftHost {
    fn read(&self, address: u64, len: usize) -> Option<Vec<u8>>;
    fn write(&mut self, address: u64, bytes: &[u8]) -> Result<(), String>;
    /// Zeroed, 16-byte aligned guest heap memory.
    fn alloc(&mut self, size: usize) -> Result<u64, String>;
    fn free(&mut self, address: u64) -> Result<(), String>;

    fn read_u64(&self, address: u64) -> Result<u64, String> {
        self.read(address, 8)
            .and_then(|bytes| bytes.first_chunk::<8>().copied())
            .map(u64::from_le_bytes)
            .ok_or_else(|| format!("Swift read outside mapped memory at {address:#x}."))
    }

    fn write_u64(&mut self, address: u64, value: u64) -> Result<(), String> {
        self.write(address, &value.to_le_bytes())
    }

    fn read_c_string(&self, address: u64) -> Result<Vec<u8>, String> {
        let mut bytes = Vec::new();
        loop {
            let chunk = self
                .read(address + bytes.len() as u64, 1)
                .ok_or_else(|| format!("Unterminated guest C string at {address:#x}."))?;
            if chunk[0] == 0 {
                return Ok(bytes);
            }
            bytes.push(chunk[0]);
            if bytes.len() > 1 << 20 {
                return Err("Guest C string exceeds the size budget.".into());
            }
        }
    }

    // Foundation objects, used by the `foundation` group to bridge Swift values.

    /// UTF-8 contents of an `NSString`.
    fn nsstring_bytes(&self, object: u64) -> Result<Vec<u8>, String> {
        Err(format!("Swift cannot read NSString {object:#x} here."))
    }

    /// A new immutable `NSString` with the given UTF-8 contents, returned +1.
    fn make_nsstring(&mut self, bytes: &[u8]) -> Result<u64, String> {
        let _ = bytes;
        Err("Swift cannot create NSString objects here.".into())
    }

    /// A new `NSNumber` holding a signed integer, returned +1.
    fn make_nsnumber_int(&mut self, value: i64) -> Result<u64, String> {
        Err(format!("Swift cannot create NSNumber {value} here."))
    }

    /// The shared `NSNumber` for a Boolean (`@YES` or `@NO`), returned +1.
    fn make_nsnumber_bool(&mut self, value: bool) -> Result<u64, String> {
        Err(format!("Swift cannot create NSNumber {value} here."))
    }

    /// A new `__SwiftValue` object boxing the value at `storage`, returned +1.
    fn make_swift_value(&mut self, metadata: u64, storage: u64) -> Result<u64, String> {
        let _ = (metadata, storage);
        Err("Swift cannot box values as objects here.".into())
    }

    /// The type metadata and storage of a `__SwiftValue` box.
    fn swift_value(&self, object: u64) -> Option<(u64, u64)> {
        let _ = object;
        None
    }

    /// The shared `NSNull` instance.
    fn nsnull(&mut self) -> Result<u64, String> {
        Err("Swift cannot create NSNull here.".into())
    }

    /// A new `NSArray` holding `items`, which it retains, returned +1.
    fn make_nsarray(&mut self, items: &[u64]) -> Result<u64, String> {
        let _ = items;
        Err("Swift cannot create NSArray objects here.".into())
    }

    /// The value of an `NSNumber` as `-integerValue` reports it.
    fn nsnumber_int(&self, object: u64) -> Result<i64, String> {
        Err(format!("Swift cannot read NSNumber {object:#x} here."))
    }

    /// The value an `NSNumber` holds, with its kind.
    fn nsnumber_value(&self, object: u64) -> Result<NumberValue, String> {
        self.nsnumber_int(object).map(NumberValue::Int)
    }

    /// A new `NSNumber` holding a Bool (a `CFBoolean`) or a Double, returned +1.
    fn make_nsnumber(&mut self, value: NumberValue) -> Result<u64, String> {
        match value {
            NumberValue::Int(value) => self.make_nsnumber_int(value),
            other => Err(format!("Swift cannot create NSNumber {other:?} here.")),
        }
    }

    /// The (key, value) objects of an `NSDictionary`, unretained.
    fn nsdictionary_entries(&mut self, object: u64) -> Result<Vec<(u64, u64)>, String> {
        Err(format!("Swift cannot read NSDictionary {object:#x} here."))
    }

    /// A new `NSDictionary` holding `entries`, which it retains, returned +1.
    fn make_nsdictionary(&mut self, entries: &[(u64, u64)]) -> Result<u64, String> {
        let _ = entries;
        Err("Swift cannot create NSDictionary objects here.".into())
    }

    /// The name and `userInfo` dictionary (0 when nil, unretained) of an
    /// `NSNotification`.
    fn nsnotification_parts(&self, object: u64) -> Result<(Vec<u8>, u64), String> {
        Err(format!("Swift cannot read NSNotification {object:#x} here."))
    }

    /// The string an `NSURL` was created from: a plain path for file URLs made with
    /// `fileURLWithPath:`, or the full URL text.
    fn nsurl_string(&self, object: u64) -> Result<Vec<u8>, String> {
        Err(format!("Swift cannot read NSURL {object:#x} here."))
    }

    /// A new `NSURL` with the given absolute URL text, returned +1.
    fn make_nsurl(&mut self, text: &[u8]) -> Result<u64, String> {
        let _ = text;
        Err("Swift cannot create NSURL objects here.".into())
    }

    /// The objects in an `NSArray`, unretained.
    fn nsarray_elements(&self, object: u64) -> Result<Vec<u64>, String> {
        Err(format!("Swift cannot read NSArray {object:#x} here."))
    }

    /// The bytes of an `NSData`.
    fn nsdata_bytes(&self, object: u64) -> Result<Vec<u8>, String> {
        Err(format!("Swift cannot read NSData {object:#x} here."))
    }

    /// A new `NSData` with a copy of `bytes`, returned +1.
    fn make_nsdata(&mut self, bytes: &[u8]) -> Result<u64, String> {
        let _ = bytes;
        Err("Swift cannot create NSData objects here.".into())
    }

    /// The domain and code of an `NSError`, or `None` for other objects.
    fn nserror_parts(&self, _object: u64) -> Option<(Vec<u8>, i64)> {
        None
    }

    /// The seconds since 1970 of an `NSDate`, or `None` for other objects.
    fn nsdate_unix(&self, _object: u64) -> Option<f64> {
        None
    }

    /// A new `NSDate`, returned +1.
    fn make_nsdate(&mut self, unix: f64) -> Result<u64, String> {
        let _ = unix;
        Err("Swift cannot create NSDate objects here.".into())
    }

    /// A new `NSError` with a localized description, returned +1.
    fn make_nserror(
        &mut self,
        domain: &[u8],
        code: i64,
        description: &[u8],
    ) -> Result<u64, String> {
        let _ = (domain, code, description);
        Err("Swift cannot create NSError objects here.".into())
    }

    /// Retains an Objective-C object the simulator's Foundation manages. Other
    /// objects are left alone.
    fn foundation_retain(&mut self, object: u64) -> Result<(), String> {
        let _ = object;
        Ok(())
    }

    /// Releases an Objective-C object the simulator's Foundation manages. Other
    /// objects are left alone.
    fn foundation_release(&mut self, object: u64) -> Result<(), String> {
        let _ = object;
        Ok(())
    }

    // Objective-C classes, for casts. The defaults read the class layout from guest
    // memory; the simulator overrides them for its synthetic Foundation classes.

    /// The class of an object: its isa, or a host Foundation object's synthetic class.
    fn object_class(&self, object: u64) -> Result<u64, String> {
        self.read_u64(object)
    }

    /// The superclass of a class object, or 0 for a root class.
    fn class_superclass(&self, class: u64) -> Result<u64, String> {
        self.read_u64(class + 8)
    }

    /// Whether a class object is Swift class metadata (Swift bits in its data word).
    fn class_is_swift(&self, class: u64) -> Result<bool, String> {
        Ok(self.read_u64(class + 32)? & 3 != 0)
    }

    /// The Objective-C name of a class object, from its `class_ro_t`.
    fn class_name(&self, class: u64) -> Result<Vec<u8>, String> {
        let read_only = self.read_u64(class + 32)? & 0x0000_7fff_ffff_fff8;
        self.read_c_string(self.read_u64(read_only + 24)?)
    }

    /// The `protocol_t` pointers a class adopts in its `class_ro_t`.
    fn class_protocols(&self, class: u64) -> Result<Vec<u64>, String> {
        let read_only = self.read_u64(class + 32)? & 0x0000_7fff_ffff_fff8;
        // A protocol_list_t: a count, then the pointers.
        let list = self.read_u64(read_only + 40)?;
        if list == 0 {
            return Ok(Vec::new());
        }
        let count = self.read_u64(list)?.min(1024);
        (0..count)
            .map(|index| self.read_u64(list + 8 + 8 * index))
            .collect()
    }

    /// The class object with an Objective-C name, if the simulator knows one.
    /// The URL, method, headers, body, and timeout of an `NSURLRequest`.
    fn url_request(&self, object: u64) -> Result<foundation::RequestFields, String> {
        Err(format!("{object:#x} is not an NSURLRequest the simulator knows."))
    }

    /// A new `NSURLRequest`, at +1.
    fn make_url_request(&mut self, _fields: &foundation::RequestFields) -> Result<u64, String> {
        Err("URL requests are unavailable here.".into())
    }

    /// The instance size of an app Objective-C class, after the runtime slid
    /// its instance variables; `None` for classes Ycode models itself.
    fn objc_instance_size(&self, _class: u64) -> Option<u64> {
        None
    }

    fn class_named(&self, _name: &[u8]) -> Option<u64> {
        None
    }

    /// The (address, size) of each loaded image's `__TEXT` section named `name`,
    /// such as `__swift5_proto` (protocol conformance records) or `__swift5_protos`
    /// (protocol records).
    fn swift_sections(&self, name: &[u8]) -> Vec<(u64, u64)> {
        let _ = name;
        Vec::new()
    }
}

/// The value of an `NSNumber`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NumberValue {
    Bool(bool),
    Int(i64),
    Double(f64),
}

/// One Swift import invocation. Handlers read arguments from and write results to
/// the guest registers following the Swift calling convention: arguments and direct
/// results in x0–x7 and v0–v7, `self` or context in x20, thrown errors in x21, and
/// the indirect result address in x8.
pub struct SwiftCall<'a> {
    pub name: &'a str,
    pub x: &'a mut [u64; 32],
    pub v: &'a mut [[u8; 16]; 32],
    pub sp: u64,
    pub tid: usize,
    pub host: &'a mut dyn SwiftHost,
}

/// What the executor does after a handler finishes.
pub enum Outcome {
    /// Return to the caller's link register with the registers as left.
    Return,
    /// Call a guest function with `args` in x0.., `context` in x20, then run `resume`
    /// with the guest's results in the registers. `data` carries host state across.
    Call {
        target: u64,
        args: Vec<u64>,
        context: Option<u64>,
        resume: Resume,
        data: Vec<u64>,
    },
}

pub type Resume = fn(&mut SwiftState, &mut SwiftCall<'_>, &[u64]) -> Result<Outcome, String>;

struct Frame {
    tid: usize,
    return_pc: u64,
    name: String,
    resume: Resume,
    data: Vec<u64>,
}

/// Swift data symbols laid out at [`SWIFT_DATA_BASE`].
#[derive(Default)]
pub struct SwiftData {
    bytes: Vec<u8>,
    symbols: BTreeMap<&'static str, u64>,
    sizes: BTreeMap<&'static str, usize>,
    stubs: BTreeMap<u64, &'static str>,
    stub_addresses: BTreeMap<&'static str, u64>,
}

impl SwiftData {
    /// Returns the address of a data symbol, reserving `size` zeroed bytes the first
    /// time. The owning group must reserve its symbols at full size in `install`;
    /// other groups may then reference them with any size up to that.
    ///
    /// # Panics
    ///
    /// When a symbol was first reserved smaller than `size`, which means a group
    /// referenced it before its owner installed it.
    pub fn symbol(&mut self, name: &'static str, size: usize) -> u64 {
        if let Some(&address) = self.symbols.get(name) {
            let reserved = self.sizes[name];
            assert!(
                size <= reserved,
                "Swift data symbol {name} was reserved with {reserved} bytes before its owner asked for {size}."
            );
            return address;
        }
        let address = self.anonymous(size);
        self.symbols.insert(name, address);
        self.sizes.insert(name, size.max(8));
        address
    }

    /// Defines `name` at an address inside data already reserved, such as a method
    /// descriptor inside its protocol descriptor's requirement list.
    ///
    /// # Panics
    ///
    /// When `name` is already defined.
    pub fn alias(&mut self, name: &'static str, address: u64) {
        assert!(
            self.symbols.insert(name, address).is_none(),
            "Swift data symbol {name} is defined twice."
        );
        self.sizes.insert(name, 8);
    }

    /// Address of a symbol another group already installed.
    pub fn existing(&self, name: &str) -> Option<u64> {
        self.symbols.get(name).copied()
    }

    /// Reserves anonymous data, such as a value witness table no symbol names.
    pub fn anonymous(&mut self, size: usize) -> u64 {
        let offset = self.bytes.len().next_multiple_of(16);
        self.bytes.resize(offset + size.max(8), 0);
        SWIFT_DATA_BASE + offset as u64
    }

    /// Returns a callable address that dispatches to the handler for `name`.
    pub fn stub(&mut self, name: &'static str) -> u64 {
        if let Some(&address) = self.stub_addresses.get(name) {
            return address;
        }
        let address = SWIFT_STUB_BASE + self.stubs.len() as u64 * SWIFT_STUB_STRIDE;
        self.stubs.insert(address, name);
        self.stub_addresses.insert(name, address);
        address
    }

    pub fn set_u64(&mut self, address: u64, value: u64) {
        self.set_bytes(address, &value.to_le_bytes());
    }

    pub fn set_u32(&mut self, address: u64, value: u32) {
        self.set_bytes(address, &value.to_le_bytes());
    }

    /// Writes a 32-bit relative pointer at `address` that resolves to `target`.
    pub fn set_relative(&mut self, address: u64, target: u64) {
        self.set_u32(address, target.wrapping_sub(address) as u32);
    }

    pub fn set_bytes(&mut self, address: u64, bytes: &[u8]) {
        let offset = (address - SWIFT_DATA_BASE) as usize;
        self.bytes[offset..offset + bytes.len()].copy_from_slice(bytes);
    }

    /// Stores a NUL-terminated string in the data region and returns its address.
    pub fn c_string(&mut self, text: &[u8]) -> u64 {
        let address = self.anonymous(text.len() + 1);
        self.set_bytes(address, text);
        address
    }
}

/// Whether `YCODE_TRACE_SWIFT` asks to name each handler that fails, for
/// diagnosing runtime gaps.
pub(crate) fn trace_swift() -> bool {
    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TRACE.get_or_init(|| std::env::var_os("YCODE_TRACE_SWIFT").is_some())
}

/// Per-execution Swift runtime state. Each group keeps its own state struct.
#[derive(Default)]
pub struct SwiftState {
    symbols: BTreeMap<&'static str, u64>,
    stubs: BTreeMap<u64, &'static str>,
    frames: Vec<Frame>,
    pub runtime: runtime::State,
    pub strings: strings::State,
    pub collections: collections::State,
    pub hashed: hashed::State,
    pub casts: casts::State,
    pub foundation: foundation::State,
    pub metadata: metadata::State,
    pub dispatch: dispatch::State,
    pub cryptokit: cryptokit::State,
    pub network: network::State,
    pub varargs: varargs::State,
    pub codable: codable::State,
    pub calendar: calendar::State,
    pub files: files::State,
}

impl SwiftState {
    /// Builds the Swift data region. The caller maps the returned bytes writable at
    /// [`SWIFT_DATA_BASE`] and registers [`SwiftState::stubs`] as imports.
    pub fn install() -> Result<(Self, Vec<u8>), String> {
        let mut data = SwiftData::default();
        let mut state = Self::default();
        runtime::install(&mut state, &mut data);
        strings::install(&mut state, &mut data);
        collections::install(&mut state, &mut data);
        hashed::install(&mut state, &mut data);
        casts::install(&mut state, &mut data);
        foundation::install(&mut state, &mut data);
        metadata::install(&mut state, &mut data);
        dispatch::install(&mut state, &mut data);
        cryptokit::install(&mut state, &mut data);
        network::install(&mut state, &mut data);
        varargs::install(&mut state, &mut data);
        option_sets::install(&mut state, &mut data);
        codable::install(&mut state, &mut data);
        calendar::install(&mut state, &mut data);
        files::install(&mut state, &mut data);
        numbers::install(&mut state, &mut data);
        casts::finish_install(&mut state, &data);
        if data.bytes.len() > SWIFT_DATA_LIMIT {
            return Err("Swift data symbols exceed the simulator budget.".into());
        }
        state.symbols = data.symbols;
        state.stubs = data.stubs;
        Ok((state, data.bytes))
    }

    /// Address of a Swift data symbol for a guest pointer import.
    pub fn data_symbol(&self, name: &str) -> Option<u64> {
        self.symbols.get(name).copied()
    }

    /// The callable address of a handler a group reserved a stub for.
    pub fn stub_address(&self, name: &str) -> Option<u64> {
        self.stubs
            .iter()
            .find_map(|(&address, &stub)| (stub == name).then_some(address))
    }

    /// Host function addresses to register as imports, with their handler names.
    pub fn stubs(&self) -> impl Iterator<Item = (u64, &'static str)> + '_ {
        self.stubs.iter().map(|(&address, &name)| (address, name))
    }

    /// Runs `Data`'s file reads and writes with the simulator's file system, or
    /// returns `None` for other calls.
    pub fn file_call(
        &mut self,
        call: &mut SwiftCall<'_>,
        files: &mut dyn Files,
    ) -> Option<Result<u64, String>> {
        if !files::is_file_call(call.name) {
            return None;
        }
        let return_pc = call.x[30];
        Some(files::file_call(self, call, files).map(|()| return_pc))
    }

    /// Runs the handler for `call.name`, or returns `None` when no group owns it.
    /// On success the executor continues at the returned pc with the registers set.
    pub fn call(&mut self, call: &mut SwiftCall<'_>) -> Option<Result<u64, String>> {
        // No group claims the C library's names, which make up most import
        // calls; skip the groups' name lookups for them.
        if is_c_library(call.name) {
            return None;
        }
        let outcome = runtime::call(self, call)
            .or_else(|| strings::call(self, call))
            .or_else(|| collections::call(self, call))
            .or_else(|| hashed::call(self, call))
            .or_else(|| casts::call(self, call))
            .or_else(|| foundation::call(self, call))
            .or_else(|| metadata::call(self, call))
            .or_else(|| dispatch::call(self, call))
            .or_else(|| cryptokit::call(self, call))
            .or_else(|| network::call(self, call))
            .or_else(|| varargs::call(self, call))
            .or_else(|| option_sets::call(self, call))
            .or_else(|| codable::call(self, call))
            .or_else(|| calendar::call(self, call))
            .or_else(|| files::call(self, call))
            .or_else(|| numbers::call(self, call))?;
        if let Err(error) = &outcome
            && trace_swift()
        {
            eprintln!("[swift] {} failed: {error}", call.name);
        }
        let return_pc = call.x[30];
        Some(outcome.and_then(|outcome| self.finish(call, outcome, return_pc)))
    }

    /// Drops the host frames of a thread that exited.
    pub fn forget_thread(&mut self, tid: usize) {
        self.frames.retain(|frame| frame.tid != tid);
    }

    /// Continues the innermost host frame after a guest callback returns to
    /// [`SWIFT_CONTINUATION_RETURN`].
    pub fn resume(&mut self, call: &mut SwiftCall<'_>) -> Result<u64, String> {
        let index = self
            .frames
            .iter()
            .rposition(|frame| frame.tid == call.tid)
            .ok_or("Unexpected Swift continuation return.")?;
        let frame = self.frames.remove(index);
        let name = frame.name;
        let resumed = SwiftCall {
            name: &name,
            x: call.x,
            v: call.v,
            sp: call.sp,
            tid: call.tid,
            host: call.host,
        };
        let mut resumed = resumed;
        let outcome = (frame.resume)(self, &mut resumed, &frame.data);
        if let Err(error) = &outcome
            && trace_swift()
        {
            eprintln!("[swift] {name} continuation failed: {error}");
        }
        self.finish(&mut resumed, outcome?, frame.return_pc)
    }

    fn finish(
        &mut self,
        call: &mut SwiftCall<'_>,
        outcome: Outcome,
        return_pc: u64,
    ) -> Result<u64, String> {
        match outcome {
            Outcome::Return => {
                call.x[30] = return_pc;
                Ok(return_pc)
            }
            Outcome::Call {
                target,
                args,
                context,
                resume,
                data,
            } => {
                if target == 0 {
                    return Err(format!("Swift handler {} called a null function.", call.name));
                }
                if args.len() > 8 {
                    return Err("Swift host callbacks take at most eight arguments.".into());
                }
                if self.frames.len() >= 256 {
                    return Err("Swift host callbacks nest too deeply.".into());
                }
                call.x[..args.len()].copy_from_slice(&args);
                if let Some(context) = context {
                    call.x[20] = context;
                }
                call.x[30] = SWIFT_CONTINUATION_RETURN;
                self.frames.push(Frame {
                    tid: call.tid,
                    return_pc,
                    name: call.name.to_owned(),
                    resume,
                    data,
                });
                Ok(target)
            }
        }
    }
}

#[cfg(test)]
pub mod test_support {
    //! A flat guest memory for unit tests of individual handlers.

    use super::*;

    pub const TEST_HEAP_BASE: u64 = 0x7000_0000;

    pub struct TestHost {
        pub regions: Vec<(u64, Vec<u8>)>,
        pub heap_used: usize,
        /// Addresses passed to `free`, in order.
        pub freed: Vec<u64>,
        /// Fake Foundation objects by address, with their reference counts.
        pub objc: BTreeMap<u64, (FakeObject, i64)>,
        /// Objective-C classes that `class_named` finds.
        pub named_classes: BTreeMap<Vec<u8>, u64>,
        /// Image sections that `swift_sections` reports, by name.
        pub sections: BTreeMap<Vec<u8>, Vec<(u64, u64)>>,
    }

    pub const TEST_OBJC_BASE: u64 = 0x6000_0000;

    #[derive(Clone, Debug, PartialEq)]
    pub enum FakeObject {
        String(Vec<u8>),
        Number(i64),
        Bool(bool),
        Double(f64),
        Url(Vec<u8>),
        Array(Vec<u64>),
        Dictionary(Vec<(u64, u64)>),
        Data(Vec<u8>),
        /// An `NSNotification`: its name and `userInfo` dictionary (or 0).
        Notification(Vec<u8>, u64),
        SwiftValue { metadata: u64, storage: u64 },
        Null,
    }

    impl TestHost {
        /// Maps the Swift data region and an empty heap.
        pub fn new(data: Vec<u8>) -> Self {
            Self {
                regions: vec![(SWIFT_DATA_BASE, data), (TEST_HEAP_BASE, vec![0; 1 << 20])],
                heap_used: 0,
                freed: Vec::new(),
                objc: BTreeMap::new(),
                named_classes: BTreeMap::new(),
                sections: BTreeMap::new(),
            }
        }

        /// Adds a fake Foundation object with a reference count of one.
        pub fn object(&mut self, object: FakeObject) -> u64 {
            let address = TEST_OBJC_BASE + 16 * (self.objc.len() as u64 + 1);
            self.objc.insert(address, (object, 1));
            address
        }

        fn fake(&self, address: u64) -> Result<&FakeObject, String> {
            self.objc
                .get(&address)
                .map(|(object, _)| object)
                .ok_or_else(|| format!("No fake Foundation object at {address:#x}."))
        }

        /// Maps extra guest bytes, for example a string literal, and returns them.
        pub fn map(&mut self, address: u64, bytes: &[u8]) -> u64 {
            self.regions.push((address, bytes.to_vec()));
            address
        }
    }

    impl SwiftHost for TestHost {
        fn read(&self, address: u64, len: usize) -> Option<Vec<u8>> {
            self.regions.iter().find_map(|(base, bytes)| {
                let offset = usize::try_from(address.checked_sub(*base)?).ok()?;
                bytes
                    .get(offset..offset.checked_add(len)?)
                    .map(<[u8]>::to_vec)
            })
        }

        fn write(&mut self, address: u64, data: &[u8]) -> Result<(), String> {
            self.regions
                .iter_mut()
                .find_map(|(base, bytes)| {
                    let offset = usize::try_from(address.checked_sub(*base)?).ok()?;
                    bytes.get_mut(offset..offset.checked_add(data.len())?)
                })
                .ok_or_else(|| format!("Test write outside memory at {address:#x}."))?
                .copy_from_slice(data);
            Ok(())
        }

        fn alloc(&mut self, size: usize) -> Result<u64, String> {
            let address = TEST_HEAP_BASE + self.heap_used as u64;
            self.heap_used += size.max(1).next_multiple_of(16);
            if self.heap_used > 1 << 20 {
                return Err("Test heap exhausted.".into());
            }
            Ok(address)
        }

        fn free(&mut self, address: u64) -> Result<(), String> {
            self.freed.push(address);
            Ok(())
        }

        fn nsstring_bytes(&self, object: u64) -> Result<Vec<u8>, String> {
            match self.fake(object)? {
                FakeObject::String(bytes) => Ok(bytes.clone()),
                other => Err(format!("{other:?} is not an NSString.")),
            }
        }

        fn make_nsstring(&mut self, bytes: &[u8]) -> Result<u64, String> {
            Ok(self.object(FakeObject::String(bytes.to_vec())))
        }

        fn make_nsnumber_int(&mut self, value: i64) -> Result<u64, String> {
            Ok(self.object(FakeObject::Number(value)))
        }

        fn make_nsnumber_bool(&mut self, value: bool) -> Result<u64, String> {
            Ok(self.object(FakeObject::Number(value.into())))
        }

        fn make_swift_value(&mut self, metadata: u64, storage: u64) -> Result<u64, String> {
            Ok(self.object(FakeObject::SwiftValue { metadata, storage }))
        }

        fn nsnull(&mut self) -> Result<u64, String> {
            Ok(self.object(FakeObject::Null))
        }

        fn make_nsarray(&mut self, items: &[u64]) -> Result<u64, String> {
            Ok(self.object(FakeObject::Array(items.to_vec())))
        }

        fn swift_value(&self, object: u64) -> Option<(u64, u64)> {
            match self.objc.get(&object)? {
                (FakeObject::SwiftValue { metadata, storage }, _) => Some((*metadata, *storage)),
                _ => None,
            }
        }

        fn nsnumber_int(&self, object: u64) -> Result<i64, String> {
            match self.objc.get(&object) {
                Some((FakeObject::Number(value), _)) => Ok(*value),
                _ => Err(format!("No fake NSNumber at {object:#x}.")),
            }
        }

        fn nsnumber_value(&self, object: u64) -> Result<NumberValue, String> {
            match self.fake(object)? {
                FakeObject::Number(value) => Ok(NumberValue::Int(*value)),
                FakeObject::Bool(value) => Ok(NumberValue::Bool(*value)),
                FakeObject::Double(value) => Ok(NumberValue::Double(*value)),
                other => Err(format!("{other:?} is not an NSNumber.")),
            }
        }

        fn make_nsnumber(&mut self, value: NumberValue) -> Result<u64, String> {
            Ok(self.object(match value {
                NumberValue::Int(value) => FakeObject::Number(value),
                NumberValue::Bool(value) => FakeObject::Bool(value),
                NumberValue::Double(value) => FakeObject::Double(value),
            }))
        }

        fn nsdictionary_entries(&mut self, object: u64) -> Result<Vec<(u64, u64)>, String> {
            match self.fake(object)? {
                FakeObject::Dictionary(entries) => Ok(entries.clone()),
                other => Err(format!("{other:?} is not an NSDictionary.")),
            }
        }

        fn make_nsdictionary(&mut self, entries: &[(u64, u64)]) -> Result<u64, String> {
            for &(key, value) in entries {
                self.foundation_retain(key)?;
                self.foundation_retain(value)?;
            }
            Ok(self.object(FakeObject::Dictionary(entries.to_vec())))
        }

        fn nsnotification_parts(&self, object: u64) -> Result<(Vec<u8>, u64), String> {
            match self.fake(object)? {
                FakeObject::Notification(name, user_info) => Ok((name.clone(), *user_info)),
                other => Err(format!("{other:?} is not an NSNotification.")),
            }
        }

        fn nsurl_string(&self, object: u64) -> Result<Vec<u8>, String> {
            match self.fake(object)? {
                FakeObject::Url(bytes) => Ok(bytes.clone()),
                other => Err(format!("{other:?} is not an NSURL.")),
            }
        }


        fn make_nsurl(&mut self, text: &[u8]) -> Result<u64, String> {
            Ok(self.object(FakeObject::Url(text.to_vec())))
        }

        fn class_named(&self, name: &[u8]) -> Option<u64> {
            self.named_classes.get(name).copied()
        }

        fn swift_sections(&self, name: &[u8]) -> Vec<(u64, u64)> {
            self.sections.get(name).cloned().unwrap_or_default()
        }

        fn nsarray_elements(&self, object: u64) -> Result<Vec<u64>, String> {
            match self.fake(object)? {
                FakeObject::Array(items) => Ok(items.clone()),
                other => Err(format!("{other:?} is not an NSArray.")),
            }
        }

        fn nsdata_bytes(&self, object: u64) -> Result<Vec<u8>, String> {
            match self.fake(object)? {
                FakeObject::Data(bytes) => Ok(bytes.clone()),
                other => Err(format!("{other:?} is not an NSData.")),
            }
        }

        fn make_nsdata(&mut self, bytes: &[u8]) -> Result<u64, String> {
            Ok(self.object(FakeObject::Data(bytes.to_vec())))
        }

        fn foundation_retain(&mut self, object: u64) -> Result<(), String> {
            if let Some((_, count)) = self.objc.get_mut(&object) {
                *count += 1;
            }
            Ok(())
        }

        fn foundation_release(&mut self, object: u64) -> Result<(), String> {
            if let Some((_, count)) = self.objc.get_mut(&object) {
                *count -= 1;
            }
            Ok(())
        }
    }

    /// Installs the Swift runtime and runs one import with the given registers.
    pub fn run(
        name: &str,
        args: &[u64],
        setup: impl FnOnce(&mut SwiftState, &mut TestHost),
    ) -> (Result<u64, String>, [u64; 32], SwiftState, TestHost) {
        let (mut state, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        setup(&mut state, &mut host);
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
            host: &mut host,
        };
        let result = state
            .call(&mut call)
            .unwrap_or_else(|| Err(format!("No Swift handler for {name}.")));
        (result, x, state, host)
    }

    /// Return address that ends [`run_guest`].
    pub const GUEST_DONE: u64 = 0x1234;

    /// Runs an import to completion as the executor does: host stubs dispatch to their
    /// handlers and continuations resume. Any other target is a guest function, which
    /// `respond` emulates by setting the result registers before the return to x30.
    pub fn run_guest(
        state: &mut SwiftState,
        host: &mut TestHost,
        name: &str,
        x: &mut [u64; 32],
        respond: &mut dyn FnMut(u64, &mut [u64; 32], &mut TestHost),
    ) -> Result<(), String> {
        x[30] = GUEST_DONE;
        let mut v = [[0; 16]; 32];
        let mut pc = state
            .call(&mut SwiftCall {
                name,
                x,
                v: &mut v,
                sp: 0,
                tid: 0,
                host,
            })
            .unwrap_or_else(|| Err(format!("No Swift handler for {name}.")))?;
        for _ in 0..100_000 {
            if pc == GUEST_DONE {
                return Ok(());
            }
            let mut call = SwiftCall {
                name: "",
                x,
                v: &mut v,
                sp: 0,
                tid: 0,
                host,
            };
            if pc == SWIFT_CONTINUATION_RETURN {
                pc = state.resume(&mut call)?;
            } else if let Some(&stub) = state.stubs.get(&pc) {
                call.name = stub;
                pc = state
                    .call(&mut call)
                    .unwrap_or_else(|| Err(format!("No Swift handler for {stub}.")))?;
            } else {
                respond(pc, x, host);
                pc = x[30];
            }
        }
        Err("The Swift handler did not return.".into())
    }
}

/// C library functions that no Swift handler group claims, by name.
fn is_c_library(name: &str) -> bool {
    name.starts_with("_pthread_")
        || matches!(
            name,
            "_free"
                | "_malloc"
                | "_calloc"
                | "_realloc"
                | "_memmove"
                | "_memcpy"
                | "_memset"
                | "_memcmp"
                | "_bzero"
                | "_strlen"
                | "_strcmp"
                | "_clock_gettime_nsec_np"
        )
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;

    #[test]
    fn data_symbols_are_stable_and_stubs_are_distinct() {
        let mut data = SwiftData::default();
        let first = data.symbol("_$sSSN", 32);
        assert_eq!(data.symbol("_$sSSN", 16), first);
        assert_eq!(first, SWIFT_DATA_BASE);
        let a = data.stub("_a");
        assert_ne!(a, data.stub("_b"));
        assert_eq!(a, data.stub("_a"));
        let slot = data.symbol("_slot", 8);
        data.set_relative(slot, first);
        let start = (slot - SWIFT_DATA_BASE) as usize;
        let offset = i32::from_le_bytes(data.bytes[start..start + 4].try_into().unwrap());
        assert_eq!(slot.wrapping_add_signed(offset.into()), first);
    }

    #[test]
    fn installs_the_empty_tuple() {
        let (state, data) = SwiftState::install().unwrap();
        let host = TestHost::new(data);
        let void = state.data_symbol("_$sytN").unwrap();
        // Tuple kind, no elements, no labels; size 0 and stride 1.
        assert_eq!(host.read_u64(void).unwrap(), 0x301);
        assert_eq!(host.read_u64(void + 8).unwrap(), 0);
        let table = host.read_u64(void - 8).unwrap();
        assert_eq!(host.read_u64(table + 64).unwrap(), 0);
        assert_eq!(host.read_u64(table + 72).unwrap(), 1);
    }

    #[test]
    fn unknown_names_are_left_to_the_simulator() {
        let (state, data) = SwiftState::install().unwrap();
        let mut state = state;
        let mut host = TestHost::new(data);
        let mut x = [0; 32];
        let mut v = [[0; 16]; 32];
        let mut call = SwiftCall {
            name: "_malloc",
            x: &mut x,
            v: &mut v,
            sp: 0,
            tid: 0,
            host: &mut host,
        };
        assert!(state.call(&mut call).is_none());
    }

    /// The names `SwiftState::call` skips are ones no group claims.
    #[test]
    fn skipped_c_library_names_are_unclaimed() {
        let (state, data) = SwiftState::install().unwrap();
        let mut state = state;
        let mut host = TestHost::new(data);
        for name in [
            "_pthread_mutex_lock",
            "_pthread_mutex_unlock",
            "_pthread_mutex_trylock",
            "_pthread_self",
            "_pthread_cond_broadcast",
            "_pthread_getspecific",
            "_free",
            "_malloc",
            "_calloc",
            "_realloc",
            "_memmove",
            "_memcpy",
            "_memset",
            "_memcmp",
            "_bzero",
            "_strlen",
            "_strcmp",
            "_clock_gettime_nsec_np",
        ] {
            assert!(is_c_library(name), "{name}");
            let mut x = [0; 32];
            let mut v = [[0; 16]; 32];
            let mut call = SwiftCall {
                name,
                x: &mut x,
                v: &mut v,
                sp: 0,
                tid: 0,
                host: &mut host,
            };
            let claimed = runtime::call(&mut state, &mut call).is_some()
                || strings::call(&mut state, &mut call).is_some()
                || collections::call(&mut state, &mut call).is_some()
                || hashed::call(&mut state, &mut call).is_some()
                || casts::call(&mut state, &mut call).is_some()
                || foundation::call(&mut state, &mut call).is_some()
                || metadata::call(&mut state, &mut call).is_some()
                || dispatch::call(&mut state, &mut call).is_some()
                || cryptokit::call(&mut state, &mut call).is_some()
                || network::call(&mut state, &mut call).is_some();
            assert!(!claimed, "{name}");
        }
    }
}
