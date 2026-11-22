use crate::{simulator_exports, simulator_rebase, simulator_strings};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
    process::ExitCode,
};

const CPU_TYPE_ARM64: u32 = 0x0100_000c;
const PLATFORM_IOS_SIMULATOR: u32 = 7;
const LC_SYMTAB: u32 = 2;
const LC_DYSYMTAB: u32 = 0xb;
const S_SYMBOL_STUBS: u32 = 8;
const S_NON_LAZY_SYMBOL_POINTERS: u32 = 6;
const S_LAZY_SYMBOL_POINTERS: u32 = 7;
const LC_SEGMENT_64: u32 = 0x19;
const LC_BUILD_VERSION: u32 = 0x32;
const LC_DYLD_INFO: u32 = 0x22;
const LC_DYLD_INFO_ONLY: u32 = 0x8000_0022;
const LC_DYLD_EXPORTS_TRIE: u32 = 0x8000_0033;
const LC_RPATH: u32 = 0x8000_001c;
const MH_EXECUTE: u32 = 2;
const MH_DYLIB: u32 = 6;
const LC_MAIN: u32 = 0x8000_0028;
const MAX_STEPS: u64 = 100_000;
const STACK_SIZE: usize = 64 * 1024;
const STACK_TOP: u64 = 0x7000_0000_0000;
const STACK_GUARD_ADDRESS: u64 = STACK_TOP + 0x1000;
const LOG_HANDLE_BASE: u64 = STACK_GUARD_ADDRESS + 8;
const MAX_LOG_HANDLES: usize = 64;
const GUEST_ARGV: u64 = LOG_HANDLE_BASE + MAX_LOG_HANDLES as u64 * 8;
const GUEST_ARGV_SIZE: usize = 1024;
const GUEST_HOME: u64 = GUEST_ARGV + GUEST_ARGV_SIZE as u64;
const GUEST_HOME_PATH: &[u8] = b"/home/ycode\0";
const STRING_BASE: u64 = GUEST_HOME + 64;
const STRING_SLOT_BYTES: u64 = 8192;
const MAX_GUEST_STRINGS: usize = 64;
const GUEST_OBJECT_BASE: u64 = STRING_BASE + STRING_SLOT_BYTES * MAX_GUEST_STRINGS as u64;
const MAX_GUEST_OBJECT_BYTES: usize = 64 * 1024;
const GUEST_MAIN_THREAD: u64 = GUEST_OBJECT_BASE + MAX_GUEST_OBJECT_BYTES as u64;
const RESERVED_END: u64 = GUEST_MAIN_THREAD + 8;
const DELEGATE_INIT_RETURN: u64 = u64::MAX - 1;
const STACK_GUARD_VALUE: u64 = 0x2e64_09d1_3bfa_a900;
const STACK_BASE: u64 = STACK_TOP - STACK_SIZE as u64;
const MAX_DATA_BYTES: usize = 128 * 1024 * 1024;
const HOST_RETURN: u64 = u64::MAX;

struct DataSegment<'a> {
    address: u64,
    bytes: &'a [u8],
    size: usize,
    writable: bool,
    command: &'a [u8],
}

struct Executable<'a> {
    text: &'a [u8],
    text_base: u64,
    entry: u64,
    imports: BTreeMap<u64, &'a str>,
    data: Vec<DataSegment<'a>>,
    pointer_imports: BTreeMap<u64, &'a str>,
    exports: &'a [u8],
    rebases: Vec<u64>,
    rpaths: Vec<&'a str>,
    dependencies: Vec<&'a str>,
    binding_ordinals: BTreeMap<u64, usize>,
}

pub fn run(path: &Path) -> Result<ExitCode, String> {
    let executable = bundle_executable(path)?;
    let image = fs::read(&executable)
        .map_err(|error| format!("Could not read {}: {error}", executable.display()))?;
    let loaded = load_executable(&image)?;
    let value = execute_with_path(&loaded, [1, GUEST_ARGV], call_import, Some(&executable))?;
    println!("Simulator entry point returned {value}");
    Ok(ExitCode::SUCCESS)
}

fn bundle_executable(path: &Path) -> Result<PathBuf, String> {
    if !path.is_dir() {
        return Ok(path.to_path_buf());
    }
    let root =
        fs::canonicalize(path).map_err(|error| format!("Could not resolve app bundle: {error}"))?;
    let plist = plist::Value::from_file(root.join("Info.plist"))
        .map_err(|error| format!("Could not read app bundle Info.plist: {error}"))?;
    let name = plist
        .as_dictionary()
        .and_then(|fields| fields.get("CFBundleExecutable"))
        .and_then(plist::Value::as_string)
        .ok_or("App bundle Info.plist is missing CFBundleExecutable.")?;
    let mut components = Path::new(name).components();
    if !matches!(components.next(), Some(Component::Normal(_))) || components.next().is_some() {
        return Err("App bundle CFBundleExecutable must be a filename.".into());
    }
    let binary = fs::canonicalize(root.join(name))
        .map_err(|error| format!("Could not resolve app bundle executable {name}: {error}"))?;
    if !binary.starts_with(&root) {
        return Err("App executable resolves outside its bundle.".into());
    }
    Ok(binary)
}

fn resolve_guest_library(
    executable: &Path,
    rpaths: &[&str],
    requested: &str,
) -> Result<PathBuf, String> {
    let path = fs::canonicalize(executable)
        .map_err(|error| format!("Could not resolve guest executable: {error}"))?;
    let root = path
        .parent()
        .ok_or("Guest executable has no parent directory.")?;
    let relative = |path: &str| -> Option<PathBuf> {
        let path = Path::new(path);
        path.components()
            .all(|part| matches!(part, Component::Normal(_)))
            .then(|| path.to_path_buf())
    };
    let local = |path: &str| -> Option<PathBuf> {
        if matches!(path, "@executable_path" | "@loader_path") {
            return Some(root.to_path_buf());
        }
        let suffix = path
            .strip_prefix("@executable_path/")
            .or_else(|| path.strip_prefix("@loader_path/"))?;
        Some(root.join(relative(suffix)?))
    };
    let candidates: Vec<_> = if let Some(suffix) = requested.strip_prefix("@rpath/") {
        let suffix = relative(suffix).ok_or("Invalid relative guest library path.")?;
        rpaths
            .iter()
            .filter_map(|search| local(search))
            .map(|base| base.join(&suffix))
            .collect()
    } else {
        local(requested).into_iter().collect()
    };
    for candidate in candidates {
        if let Ok(candidate) = fs::canonicalize(candidate)
            && candidate.starts_with(root)
            && candidate.is_file()
        {
            return Ok(candidate);
        }
    }
    Err(format!(
        "Guest library not found inside the executable directory: {requested}."
    ))
}

fn arm64_slice(image: &[u8]) -> Result<&[u8], String> {
    let magic = u32_at(image, 0)?.swap_bytes();
    let width = match magic {
        0xcafe_babe => 20,
        0xcafe_babf => 32,
        _ => return Ok(image),
    };
    let entries = table(image, 8, u32_at(image, 4)?.swap_bytes(), width)?;
    for entry in entries.chunks(width) {
        if u32_at(entry, 0)?.swap_bytes() != CPU_TYPE_ARM64 {
            continue;
        }
        let (offset, size) = if width == 20 {
            (
                u64::from(u32_at(entry, 8)?.swap_bytes()),
                u64::from(u32_at(entry, 12)?.swap_bytes()),
            )
        } else {
            (
                u64_at(entry, 8)?.swap_bytes(),
                u64_at(entry, 16)?.swap_bytes(),
            )
        };
        let offset =
            usize::try_from(offset).map_err(|_| "Universal Mach-O slice offset is too large.")?;
        let size =
            usize::try_from(size).map_err(|_| "Universal Mach-O slice size is too large.")?;
        if offset < 8 + entries.len() {
            return Err("Universal Mach-O slice overlaps its architecture table.".into());
        }
        let slice = range(image, offset, size)?;
        // A universal entry may advertise ARM64 while containing a different architecture.
        if u32_at(slice, 0)? != 0xfeed_facf || u32_at(slice, 4)? != CPU_TYPE_ARM64 {
            return Err("Universal Mach-O ARM64 entry does not contain an ARM64 image.".into());
        }
        return Ok(slice);
    }
    Err("Universal Mach-O has no ARM64 slice.".into())
}

fn load_executable(image: &[u8]) -> Result<Executable<'_>, String> {
    load_image(image, MH_EXECUTE)
}

fn load_image(image: &[u8], file_type: u32) -> Result<Executable<'_>, String> {
    let image = arm64_slice(image)?;
    if u32_at(image, 0)? != 0xfeed_facf
        || u32_at(image, 4)? != CPU_TYPE_ARM64
        || u32_at(image, 12)? != file_type
    {
        return Err(format!("Expected ARM64 Mach-O file type {file_type}."));
    }

    let command_count = u32_at(image, 16)?;
    let command_bytes = u32_at(image, 20)? as usize;
    let commands = range(image, 32, command_bytes)?;
    let mut offset = 0;
    let mut ios_simulator = false;
    let mut entry = None;
    let mut text = None;
    let mut data = Vec::new();
    let mut symbols = None;
    let mut dynamic_symbols = None;
    let mut segments = Vec::new();
    let mut rebase_stream = &image[..0];
    let mut bind_stream = &image[..0];
    let mut legacy_exports = &image[..0];
    let mut exports = None;
    let mut rpaths = Vec::new();
    let mut dependencies = Vec::new();

    for _ in 0..command_count {
        let header = range(commands, offset, 8)?;
        let size = u32_at(header, 4)? as usize;
        if size < 8 || !size.is_multiple_of(8) {
            return Err("Invalid Mach-O load command size.".into());
        }
        let command = range(commands, offset, size)?;
        offset += size;
        let kind = u32_at(header, 0)?;
        if kind == LC_SEGMENT_64 {
            segments.push((u64_at(command, 24)?, u64_at(command, 32)?));
        }
        match kind {
            LC_BUILD_VERSION => ios_simulator = u32_at(command, 8)? == PLATFORM_IOS_SIMULATOR,
            LC_SYMTAB => symbols = Some(command),
            LC_DYSYMTAB => dynamic_symbols = Some(command),
            LC_DYLD_INFO | LC_DYLD_INFO_ONLY => {
                rebase_stream = range(
                    image,
                    u32_at(command, 8)? as usize,
                    u32_at(command, 12)? as usize,
                )?;
                bind_stream = range(
                    image,
                    u32_at(command, 16)? as usize,
                    u32_at(command, 20)? as usize,
                )?;
                legacy_exports = range(
                    image,
                    u32_at(command, 40)? as usize,
                    u32_at(command, 44)? as usize,
                )?;
            }
            LC_DYLD_EXPORTS_TRIE => {
                exports = Some(range(
                    image,
                    u32_at(command, 8)? as usize,
                    u32_at(command, 12)? as usize,
                )?);
            }
            // LC_LOAD_DYLIB, LC_LOAD_WEAK_DYLIB, LC_REEXPORT_DYLIB,
            // LC_LAZY_LOAD_DYLIB, and LC_LOAD_UPWARD_DYLIB carry ordinals.
            0x0c | 0x8000_0018 | 0x8000_001f | 0x20 | 0x8000_0023 => {
                let offset = u32_at(command, 8)? as usize;
                let name = command
                    .get(offset..)
                    .filter(|_| offset >= 24)
                    .and_then(|bytes| bytes.split_inclusive(|byte| *byte == 0).next())
                    .and_then(|bytes| bytes.strip_suffix(&[0]))
                    .ok_or("Invalid Mach-O dependency name.")?;
                dependencies.push(
                    std::str::from_utf8(name).map_err(|_| "Non-UTF-8 Mach-O dependency name.")?,
                );
            }
            LC_RPATH => {
                let offset = u32_at(command, 8)? as usize;
                let path = command
                    .get(offset..)
                    .filter(|_| offset >= 12)
                    .and_then(|bytes| bytes.split_inclusive(|byte| *byte == 0).next())
                    .and_then(|path| path.strip_suffix(&[0]))
                    .ok_or("Invalid Mach-O runtime search path.")?;
                rpaths.push(
                    std::str::from_utf8(path)
                        .map_err(|_| "Non-UTF-8 Mach-O runtime search path.")?,
                );
            }
            LC_MAIN => entry = Some(usize_at(command, 8)?),
            LC_SEGMENT_64 if range(command, 8, 16)? == b"__TEXT\0\0\0\0\0\0\0\0\0\0" => {
                let file_offset = usize_at(command, 40)?;
                let file_size = usize_at(command, 48)?;
                if u32_at(command, 60)? & 4 == 0 {
                    return Err("Mach-O __TEXT segment lacks execute permission.".into());
                }
                let address = u64_at(command, 24)?;
                text = Some((
                    file_offset,
                    address,
                    range(image, file_offset, file_size)?,
                    command,
                ));
            }
            LC_SEGMENT_64 => {
                let permissions = u32_at(command, 60)?;
                let size = usize_at(command, 32)?;
                if permissions & 1 == 0 || size == 0 {
                    continue;
                }
                let offset = usize_at(command, 40)?;
                let file_size = usize_at(command, 48)?;
                if file_size > size {
                    return Err("Mach-O segment file data exceeds its virtual size.".into());
                }
                let bytes = range(image, offset, file_size)?;
                data.push(DataSegment {
                    address: u64_at(command, 24)?,
                    bytes,
                    size,
                    writable: permissions & 2 != 0,
                    command,
                });
            }
            _ => {}
        }
    }
    if offset != command_bytes || !ios_simulator {
        return Err("Expected a valid Mach-O load table for the iOS simulator platform.".into());
    }
    let (text_offset, text_base, text, text_command) =
        text.ok_or("Missing Mach-O __TEXT segment.")?;
    let entry = if file_type == MH_EXECUTE {
        let entry = entry
            .and_then(|entry| entry.checked_sub(text_offset))
            .filter(|offset| *offset % 4 == 0)
            .ok_or("Missing or invalid Mach-O entry point.")?;
        range(text, entry, 4)?;
        entry
    } else {
        0
    };
    let text_end = text_base
        .checked_add(text.len() as u64)
        .ok_or("Mach-O __TEXT address overflow.")?;
    if text_base < RESERVED_END && text_end > STACK_BASE {
        return Err("Mach-O __TEXT overlaps the guest stack.".into());
    }
    data.sort_unstable_by_key(|segment| segment.address);
    let mut previous_end = 0;
    let mut remaining = MAX_DATA_BYTES;
    for segment in &data {
        let end = segment
            .address
            .checked_add(segment.size as u64)
            .ok_or("Mach-O segment address overflow.")?;
        if segment.address < previous_end
            || (segment.address < text_end && end > text_base)
            || (segment.address < RESERVED_END && end > STACK_BASE)
        {
            return Err("Overlapping Mach-O guest memory mappings.".into());
        }
        previous_end = end;
        remaining = remaining
            .checked_sub(segment.size)
            .ok_or("Mach-O data mappings exceed the simulator memory budget.")?;
    }
    let mut pointer_imports = BTreeMap::new();
    for segment in &data {
        for (slot, name) in load_imports(
            image,
            segment.command,
            symbols,
            dynamic_symbols,
            segment.address,
            segment.size,
            false,
        )? {
            pointer_imports.insert(slot, name);
        }
    }
    let mut binding_ordinals = BTreeMap::new();
    for (slot, name, ordinal) in simulator_rebase::bindings(bind_stream, &segments)? {
        if ordinal > 0 {
            let index =
                usize::try_from(ordinal - 1).map_err(|_| "Invalid Mach-O dependency ordinal.")?;
            if index >= dependencies.len() {
                return Err(format!(
                    "Mach-O binding {name} refers to a missing dependency ordinal {ordinal}."
                ));
            }
            binding_ordinals.insert(slot, index);
        }
        if let Some(old) = pointer_imports.insert(slot, name)
            && old != name
        {
            return Err(format!("Conflicting Mach-O pointer bindings at {slot:#x}."));
        }
    }
    Ok(Executable {
        text,
        pointer_imports,
        exports: exports.unwrap_or(legacy_exports),
        rebases: simulator_rebase::locations(rebase_stream, &segments)?,
        rpaths,
        dependencies,
        binding_ordinals,
        text_base,
        entry: text_base + entry as u64,
        data,
        imports: load_imports(
            image,
            text_command,
            symbols,
            dynamic_symbols,
            text_base,
            text.len(),
            true,
        )?,
    })
}

fn load_imports<'a>(
    image: &'a [u8],
    segment_command: &[u8],
    symbols: Option<&[u8]>,
    dynamic_symbols: Option<&[u8]>,
    base: u64,
    size: usize,
    executable: bool,
) -> Result<BTreeMap<u64, &'a str>, String> {
    let mut imports = BTreeMap::new();
    let sections = table(segment_command, 72, u32_at(segment_command, 64)?, 80)?;
    for section in sections.as_chunks::<80>().0 {
        let width = match u32_at(section, 64)? & 0xff {
            S_SYMBOL_STUBS if executable => u32_at(section, 72)? as usize,
            S_NON_LAZY_SYMBOL_POINTERS | S_LAZY_SYMBOL_POINTERS if !executable => 8,
            _ => continue,
        };
        let address = u64_at(section, 32)?;
        let length = usize_at(section, 40)?;
        if width == 0
            || !width.is_multiple_of(4)
            || !length.is_multiple_of(width)
            || !address.is_multiple_of(4)
            || guest_offset(address, base, size, length).is_none()
        {
            return Err("Invalid Mach-O indirect symbol section.".into());
        }

        let symtab = symbols.ok_or("Missing Mach-O symbol table for imports.")?;
        let dysymtab =
            dynamic_symbols.ok_or("Missing Mach-O indirect symbol table for imports.")?;
        let entries = table(image, u32_at(symtab, 8)? as usize, u32_at(symtab, 12)?, 16)?;
        let strings = range(
            image,
            u32_at(symtab, 16)? as usize,
            u32_at(symtab, 20)? as usize,
        )?;
        let indirect = table(
            image,
            u32_at(dysymtab, 56)? as usize,
            u32_at(dysymtab, 60)?,
            4,
        )?;
        let start = (u32_at(section, 68)? as usize)
            .checked_mul(4)
            .ok_or("Mach-O indirect symbol offset overflow.")?;
        let stubs = range(indirect, start, length / width * 4)?;

        for (slot, symbol_index) in stubs.as_chunks::<4>().0.iter().enumerate() {
            let index = u32::from_le_bytes(*symbol_index);
            // Local and absolute indirect entries have no external symbol.
            if index & 0xc000_0000 != 0 {
                continue;
            }
            let symbol = table(
                entries,
                (index as usize)
                    .checked_mul(16)
                    .ok_or("Mach-O symbol index overflow.")?,
                1,
                16,
            )?;
            if symbol[4] & 0xef != 1 {
                continue;
            }
            let name_start = u32_at(symbol, 0)? as usize;
            let bytes = strings
                .get(name_start..)
                .ok_or("Invalid Mach-O symbol string offset.")?;
            let end = bytes
                .iter()
                .position(|byte| *byte == 0)
                .ok_or("Unterminated Mach-O symbol name.")?;
            let name =
                std::str::from_utf8(&bytes[..end]).map_err(|_| "Non-UTF-8 Mach-O symbol name.")?;
            let stub = address + (slot * width) as u64;
            if imports.insert(stub, name).is_some() {
                return Err("Overlapping Mach-O import slots.".into());
            }
        }
    }
    Ok(imports)
}

fn table(bytes: &[u8], offset: usize, count: u32, width: usize) -> Result<&[u8], String> {
    let length = (count as usize)
        .checked_mul(width)
        .ok_or("Mach-O table size overflow.")?;
    range(bytes, offset, length)
}

fn is_callable_pointer(name: &str) -> bool {
    matches!(name, "_abs" | "_objc_retain" | "_objc_release")
}

fn call_import(name: &str, argument: u64) -> Result<u64, String> {
    match name {
        // C abs uses only the low 32 bits of the argument and result registers.
        "_abs" => Ok(u64::from((argument as i32).wrapping_abs() as u32)),
        _ => Err(format!("Unsupported iOS import {name}.")),
    }
}

#[cfg(test)]
fn execute(image: Executable<'_>) -> Result<u64, String> {
    execute_entry(&image, [0, 0], call_import)
}

pub fn run_preview_event(image: &[u8], count: u64, tapped: bool) -> Result<u64, String> {
    let mut presented = None;
    execute_entry(
        &load_executable(image)?,
        [count, u64::from(tapped)],
        |name, value| {
            if name == "_ycode_present_counter" {
                presented = Some(value);
                Ok(0)
            } else {
                call_import(name, value)
            }
        },
    )?;
    presented.ok_or_else(|| "Guest did not present a counter.".into())
}

#[derive(Default)]
struct Flags {
    negative: bool,
    zero: bool,
    carry: bool,
    overflow: bool,
}

impl Flags {
    fn arithmetic(&mut self, left: u64, right: u64, subtract: bool, wide: bool) -> u64 {
        let mask = if wide { u64::MAX } else { u64::from(u32::MAX) };
        let sign = (mask >> 1) + 1;
        let left = left & mask;
        let right = right & mask;
        let result = if subtract {
            left.wrapping_sub(right)
        } else {
            left.wrapping_add(right)
        } & mask;
        self.negative = result & sign != 0;
        self.zero = result == 0;
        self.carry = if subtract {
            left >= right
        } else {
            left > mask - right
        };
        self.overflow = if subtract {
            (left ^ right) & (left ^ result) & sign != 0
        } else {
            !(left ^ right) & (left ^ result) & sign != 0
        };
        result
    }

    fn matches(&self, condition: u32) -> bool {
        let satisfied = match condition >> 1 {
            0 => self.zero,
            1 => self.carry,
            2 => self.negative,
            3 => self.overflow,
            4 => self.carry && !self.zero,
            5 => self.negative == self.overflow,
            6 => !self.zero && self.negative == self.overflow,
            _ => return true,
        };
        satisfied != (condition & 1 != 0)
    }
}

fn execute_entry(
    image: &Executable<'_>,
    arguments: [u64; 2],
    host_call: impl FnMut(&str, u64) -> Result<u64, String>,
) -> Result<u64, String> {
    execute_with_path(image, arguments, host_call, None)
}

struct MappedData {
    address: u64,
    writable: bool,
    bytes: Vec<u8>,
}

impl MappedData {
    fn new(segment: &DataSegment<'_>, address: u64) -> Self {
        let mut bytes = vec![0; segment.size];
        bytes[..segment.bytes.len()].copy_from_slice(segment.bytes);
        Self {
            address,
            writable: segment.writable,
            bytes,
        }
    }
}

fn apply_library_rebases(
    locations: &[u64],
    original_base: u64,
    mapped_base: u64,
    data: &mut [MappedData],
) -> Result<(), String> {
    for &slot in locations {
        let mapped_slot = slot
            .checked_sub(original_base)
            .and_then(|offset| mapped_base.checked_add(offset))
            .ok_or("Mach-O rebase location is outside its image.")?;
        let pointer = data
            .iter_mut()
            .find_map(|segment| {
                let offset = guest_offset(mapped_slot, segment.address, segment.bytes.len(), 8)?;
                Some(&mut segment.bytes[offset..offset + 8])
            })
            .ok_or("Mach-O rebase location is outside mapped data.")?;
        let target = u64_at(pointer, 0)?;
        let relocated = target
            .checked_sub(original_base)
            .and_then(|offset| mapped_base.checked_add(offset))
            .ok_or("Mach-O rebase target address overflow.")?;
        pointer.copy_from_slice(&relocated.to_le_bytes());
    }
    Ok(())
}

struct Library {
    path: PathBuf,
    base: u64,
    exports: Vec<u8>,
}

fn readable_regions<'a>(
    text: &'a [(u64, Cow<'_, [u8]>)],
    stack: &'a [u8],
    data: &'a [MappedData],
) -> impl Iterator<Item = (u64, &'a [u8])> {
    text.iter()
        .map(|(base, bytes)| (*base, bytes.as_ref()))
        .chain([(STACK_BASE, stack)])
        .chain(
            data.iter()
                .map(|segment| (segment.address, segment.bytes.as_slice())),
        )
}

struct GuestClass {
    name: Vec<u8>,
    name_address: u64,
    read_only: u64,
}

fn register_image_classes(
    image: &Executable<'_>,
    base: u64,
    text: &[(u64, Cow<'_, [u8]>)],
    data: &[MappedData],
    classes: &mut BTreeMap<u64, GuestClass>,
) -> Result<(), String> {
    let relocate = |address: u64| {
        address
            .checked_sub(image.text_base)
            .and_then(|offset| base.checked_add(offset))
            .ok_or("Invalid Objective-C section address.")
    };
    let read_pointer = |address| {
        guest_bytes_at(address, readable_regions(text, &[], data))
            .and_then(|bytes| bytes.first_chunk::<8>())
            .map(|word| u64::from_le_bytes(*word))
            .ok_or_else(|| format!("Invalid Objective-C pointer at guest address {address:#x}."))
    };
    for segment in &image.data {
        let sections = table(segment.command, 72, u32_at(segment.command, 64)?, 80)?;
        for section in sections.as_chunks::<80>().0 {
            let name = &section[..16];
            if name != b"__objc_classlist" {
                continue;
            }
            let start = u64_at(section, 32)?;
            let size = usize_at(section, 40)?;
            if !size.is_multiple_of(8)
                || guest_offset(start, segment.address, segment.size, size).is_none()
                || size / 8 > 65_536
            {
                return Err("Invalid Objective-C class list size or location.".into());
            }
            let start = relocate(start)?;
            for offset in (0..size).step_by(8) {
                let class = read_pointer(start + offset as u64)?;
                // class_data_bits_t uses its low three bits for ABI flags.
                let read_only = read_pointer(
                    class
                        .checked_add(32)
                        .ok_or("Objective-C class address overflow.")?,
                )? & !7;
                let name_address = read_pointer(
                    read_only
                        .checked_add(24)
                        .ok_or("Objective-C class data overflow.")?,
                )?;
                let name =
                    read_guest_string(name_address, readable_regions(text, &[], data))?.to_vec();
                if name.is_empty() {
                    return Err("Objective-C class name is empty.".into());
                }
                classes.insert(
                    class,
                    GuestClass {
                        name,
                        name_address,
                        read_only,
                    },
                );
            }
        }
    }
    Ok(())
}

fn guest_class_method<'a>(
    class: &GuestClass,
    selector: &[u8],
    memory: impl Fn(u64) -> Option<&'a [u8]>,
) -> Result<Option<(u64, u64)>, String> {
    let record = memory(class.read_only).ok_or("Unmapped Objective-C class record.")?;
    let methods = u64_at(record, 32)?;
    if methods == 0 {
        return Ok(None);
    }
    let list = memory(methods).ok_or("Unmapped Objective-C method list.")?;
    let flags = u32_at(list, 0)?;
    let relative = flags & 0x8000_0000 != 0;
    let direct = flags & 0x4000_0000 != 0;
    let stride = (flags & 0x0000_fffc) as usize;
    let count = u32_at(list, 4)?;
    if stride < if relative { 12 } else { 24 } || count > 65_536 {
        return Err("Invalid Objective-C method list layout.".into());
    }
    for (index, entry) in table(list, 8, count, stride)?.chunks(stride).enumerate() {
        let address = methods
            .checked_add(8 + (index * stride) as u64)
            .ok_or("Objective-C method address overflow.")?;
        let relative_field = |offset: usize| -> Result<u64, String> {
            address
                .checked_add(offset as u64)
                .and_then(|field| {
                    field.checked_add_signed(i64::from(u32_at(entry, offset).ok()? as i32))
                })
                .ok_or_else(|| "Invalid relative Objective-C method field.".into())
        };
        let (name, code) = if relative {
            let reference = relative_field(0)?;
            let name = if direct {
                reference
            } else {
                u64_at(
                    memory(reference).ok_or("Unmapped Objective-C selector reference.")?,
                    0,
                )?
            };
            (name, relative_field(8)?)
        } else {
            (u64_at(entry, 0)?, u64_at(entry, 16)?)
        };
        let bytes = memory(name).ok_or("Unmapped Objective-C selector string.")?;
        if bytes.get(..selector.len()) == Some(selector) && bytes.get(selector.len()) == Some(&0) {
            return Ok(Some((name, code)));
        }
    }
    Ok(None)
}

fn bound_export(
    slot: u64,
    symbol: &str,
    bindings: &BTreeMap<u64, PathBuf>,
    libraries: &[Library],
) -> Result<Option<u64>, String> {
    let Some(library) = bindings
        .get(&slot)
        .and_then(|path| libraries.iter().find(|library| &library.path == path))
    else {
        return Ok(None);
    };
    Ok(
        simulator_exports::lookup(&library.exports, symbol.as_bytes())?
            .and_then(|offset| library.base.checked_add(offset)),
    )
}

#[derive(Default)]
struct GuestObjects {
    allocated: usize,
    live: BTreeMap<u64, (u64, usize)>,
}

impl GuestObjects {
    fn allocate<'a>(
        &mut self,
        class: u64,
        classes: &BTreeMap<u64, GuestClass>,
        memory: impl Fn(u64) -> Option<&'a [u8]>,
        parent: impl Fn(u64) -> Result<Option<u64>, String>,
    ) -> Result<MappedData, String> {
        let mut size = 8;
        let mut current = class;
        let mut visited = BTreeSet::new();
        while let Some(record) = classes.get(&current) {
            if !visited.insert(current) || visited.len() > 256 {
                return Err("Invalid Objective-C superclass chain.".into());
            }
            let bytes = memory(record.read_only).ok_or("Unmapped Objective-C class record.")?;
            size = size.max(u32_at(bytes, 8)? as usize);
            let Some(next) = parent(current)? else {
                break;
            };
            current = next;
        }
        if visited.is_empty() {
            return Err(format!(
                "Cannot allocate unregistered Objective-C class {class:#x}."
            ));
        }
        let offset = self.allocated.next_multiple_of(16);
        self.allocated = offset
            .checked_add(size)
            .filter(|size| *size <= MAX_GUEST_OBJECT_BYTES)
            .ok_or("Guest Objective-C object allocation budget exceeded.")?;
        let address = GUEST_OBJECT_BASE + offset as u64;
        let mut bytes = vec![0; size];
        bytes[..8].copy_from_slice(&class.to_le_bytes());
        self.live.insert(address, (class, 1));
        Ok(MappedData {
            address,
            writable: true,
            bytes,
        })
    }
}

fn execute_with_path(
    image: &Executable<'_>,
    arguments: [u64; 2],
    mut host_call: impl FnMut(&str, u64) -> Result<u64, String>,
    executable: Option<&Path>,
) -> Result<u64, String> {
    let mut pc = image.entry;
    let mut registers = [0_u64; 32];
    let mut vectors = [[0_u8; 16]; 32];
    let mut sp = STACK_TOP;
    let mut stack = vec![0; STACK_SIZE];
    let mut data: Vec<_> = image
        .data
        .iter()
        .map(|segment| MappedData::new(segment, segment.address))
        .collect();
    let argument = executable
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .filter(|name| name.len() < GUEST_ARGV_SIZE - 16)
        .unwrap_or("Runner");
    let mut argv = Vec::with_capacity(17 + argument.len());
    argv.extend_from_slice(&(GUEST_ARGV + 16).to_le_bytes());
    argv.extend_from_slice(&0_u64.to_le_bytes());
    argv.extend_from_slice(argument.as_bytes());
    argv.push(0);
    data.push(MappedData {
        address: GUEST_ARGV,
        writable: false,
        bytes: argv,
    });
    data.push(MappedData {
        address: GUEST_HOME,
        writable: false,
        bytes: GUEST_HOME_PATH.to_vec(),
    });
    let mut text = vec![(image.text_base, Cow::Borrowed(image.text))];
    let mut libraries: Vec<Library> = Vec::new();
    let mut imports: BTreeMap<u64, String> = image
        .imports
        .iter()
        .map(|(&address, &name)| (address, name.to_owned()))
        .collect();
    let mut pointer_imports: BTreeMap<u64, String> = image
        .pointer_imports
        .iter()
        .map(|(&address, &name)| (address, name.to_owned()))
        .collect();
    let mut classes = BTreeMap::new();
    register_image_classes(image, image.text_base, &text, &data, &mut classes)?;
    let mut logs = Vec::new();
    let mut object_strings = BTreeMap::<u64, Vec<u8>>::new();
    let mut flags = Flags::default();
    registers[..arguments.len()].copy_from_slice(&arguments);
    registers[30] = HOST_RETURN;
    let mut binding_libraries = BTreeMap::<u64, PathBuf>::new();
    let mut objects = GuestObjects::default();
    let mut locked_mutexes = BTreeSet::new();
    let mut delegate_started = false;
    for _ in 0..MAX_STEPS {
        if pc == DELEGATE_INIT_RETURN {
            return Err(if registers[0] == 0 {
                "The guest application delegate initializer returned nil.".into()
            } else {
                "The guest application delegate initialized. The UIKit launch callback is not implemented.".into()
            });
        }
        let import = imports.get(&pc).or_else(|| {
            pointer_imports
                .get(&pc)
                .filter(|name| is_callable_pointer(name))
        });
        if let Some(name) = import {
            let guest_string =
                |address| read_guest_string(address, readable_regions(&text, &stack, &data));
            let parent_class = |class: u64| -> Result<Option<u64>, String> {
                let slot = class
                    .checked_add(8)
                    .ok_or("Objective-C superclass address overflow.")?;
                if let Some(symbol) = pointer_imports.get(&slot) {
                    return bound_export(slot, symbol, &binding_libraries, &libraries);
                }
                let bytes = guest_bytes_at(slot, readable_regions(&text, &stack, &data))
                    .ok_or("Unmapped Objective-C superclass field.")?;
                let value = u64_at(bytes, 0)?;
                Ok((value != 0).then_some(value))
            };
            registers[0] = match name.as_str() {
                "_os_log_create" => {
                    let subsystem = guest_string(registers[0])?.to_vec();
                    let category = guest_string(registers[1])?.to_vec();
                    let index = match logs.iter().position(|(saved_subsystem, saved_category)| {
                        saved_subsystem == &subsystem && saved_category == &category
                    }) {
                        Some(index) => index,
                        None if logs.len() < MAX_LOG_HANDLES => {
                            logs.push((subsystem, category));
                            logs.len() - 1
                        }
                        None => return Err("Guest logging handle limit exceeded.".into()),
                    };
                    LOG_HANDLE_BASE + index as u64 * 8
                }
                "_os_log_type_enabled" => {
                    let handle = registers[0].checked_sub(LOG_HANDLE_BASE).filter(|offset| {
                        offset.is_multiple_of(8) && offset / 8 < logs.len() as u64
                    });
                    if handle.is_none() {
                        return Err(format!("Invalid guest log handle {:#x}.", registers[0]));
                    }
                    // The compatibility runtime has no host log sink enabled.
                    0
                }
                "_bzero" | "_memset" => {
                    let address = registers[0];
                    let (fill, length) = if name == "_bzero" {
                        (0, registers[1])
                    } else {
                        (registers[1] as u8, registers[2])
                    };
                    let count = usize::try_from(length)
                        .ok()
                        .filter(|count| *count <= 1_048_576)
                        .ok_or("Guest memory fill exceeds the per-call memory budget.")?;
                    if count != 0 {
                        let end = address
                            .checked_add(length)
                            .ok_or("Guest memory fill address overflows.")?;
                        if pointer_imports
                            .range(address.saturating_sub(7)..end)
                            .next()
                            .is_some()
                        {
                            return Err(
                                "Guest memory fill intersects an indirect import slot.".into()
                            );
                        }
                        let target = if let Some(offset) =
                            guest_offset(address, STACK_BASE, stack.len(), count)
                        {
                            Some(&mut stack[offset..offset + count])
                        } else {
                            data.iter_mut().find_map(|segment| {
                                if !segment.writable {
                                    return None;
                                }
                                let offset = guest_offset(
                                    address,
                                    segment.address,
                                    segment.bytes.len(),
                                    count,
                                )?;
                                Some(&mut segment.bytes[offset..offset + count])
                            })
                        };
                        target.ok_or_else(|| format!("Guest memory fill writes outside writable memory at {address:#x}."))?.fill(fill);
                    }
                    if name == "_bzero" { 0 } else { address }
                }
                "_memcpy" | "_memmove" => {
                    let [destination, source, length] = [registers[0], registers[1], registers[2]];
                    if length == 0 {
                        destination
                    } else {
                        let count = usize::try_from(length)
                            .ok()
                            .filter(|count| *count <= 1_048_576)
                            .ok_or("Guest memory copy exceeds the per-call memory budget.")?;
                        let destination_end = destination
                            .checked_add(length)
                            .ok_or("Guest memory copy destination overflows.")?;
                        let source_end = source
                            .checked_add(length)
                            .ok_or("Guest memory copy source overflows.")?;
                        if name == "_memcpy" && destination < source_end && source < destination_end
                        {
                            return Err("Guest memcpy ranges overlap.".into());
                        }
                        for (start, end) in [(source, source_end), (destination, destination_end)] {
                            if pointer_imports
                                .range(start.saturating_sub(7)..end)
                                .next()
                                .is_some()
                            {
                                return Err(
                                    "Guest memory copy intersects an indirect import slot.".into(),
                                );
                            }
                        }
                        let regions = readable_regions(&text, &stack, &data);
                        let copied = guest_bytes_at(source, regions)
                            .and_then(|bytes| bytes.get(..count))
                            .ok_or_else(|| {
                                format!(
                                    "Guest memory copy reads outside mapped memory at {source:#x}."
                                )
                            })?
                            .to_vec();
                        let target = if let Some(offset) =
                            guest_offset(destination, STACK_BASE, stack.len(), count)
                        {
                            Some(&mut stack[offset..offset + count])
                        } else {
                            data.iter_mut().find_map(|segment| {
                                let bytes = &mut segment.bytes;
                                if !segment.writable {
                                    return None;
                                }
                                let offset =
                                    guest_offset(destination, segment.address, bytes.len(), count)?;
                                Some(&mut bytes[offset..offset + count])
                            })
                        };
                        target.ok_or_else(|| format!("Guest memory copy writes outside writable memory at {destination:#x}."))?
                            .copy_from_slice(&copied);
                        destination
                    }
                }
                "_dlsym" => {
                    let name = guest_string(registers[1])?;
                    let handle = registers[0] as i64;
                    let mut symbol = Vec::with_capacity(name.len() + 1);
                    symbol.push(b'_');
                    symbol.extend_from_slice(name);
                    let mut scopes = Vec::new();
                    match handle {
                        -2 | -5 => {
                            scopes.push((image.text_base, image.exports));
                            if handle == -2 {
                                scopes.extend(
                                    libraries
                                        .iter()
                                        .map(|lib| (lib.base, lib.exports.as_slice())),
                                );
                            }
                        }
                        _ => {
                            let library = libraries
                                .iter()
                                .find(|lib| lib.base == registers[0])
                                .ok_or_else(|| {
                                    format!("Unsupported dlsym guest handle {handle:#x}.")
                                })?;
                            scopes.push((library.base, library.exports.as_slice()));
                        }
                    }
                    let mut found = 0;
                    for (base, exports) in scopes {
                        if let Some(offset) = simulator_exports::lookup(exports, &symbol)? {
                            found = base
                                .checked_add(offset)
                                .ok_or("Mach-O export address overflow.")?;
                            if guest_bytes_at(found, readable_regions(&text, &stack, &data))
                                .is_none()
                            {
                                return Err(format!(
                                    "Mach-O export address {found:#x} is outside mapped memory."
                                ));
                            }
                            break;
                        }
                    }
                    found
                }
                "_dlopen" => {
                    if registers[0] == 0 {
                        // dlsym already recognizes the main image handle.
                        (-5_i64) as u64
                    } else {
                        let requested = std::str::from_utf8(guest_string(registers[0])?)
                            .map_err(|_| "Guest library path is not UTF-8.")?
                            .to_owned();
                        let executable =
                            executable.ok_or("Guest library lookup needs an executable path.")?;
                        let path = resolve_guest_library(executable, &image.rpaths, &requested)?;
                        let requested_path = path.clone();
                        let mut pending = vec![path];
                        while let Some(path) = pending.pop() {
                            if libraries.iter().any(|lib| lib.path == path) {
                                continue;
                            }
                            let stride = 256 * 1024 * 1024;
                            if libraries.len() >= 32 {
                                return Err(
                                    "Guest library count exceeds the simulator budget.".into()
                                );
                            }
                            let base = 0x1000_0000_0000 + libraries.len() as u64 * stride;
                            let overlaps = |address: u64, size: usize| {
                                address < base + stride
                                    && address.saturating_add(size as u64) > base
                            };
                            if text
                                .iter()
                                .any(|(address, bytes)| overlaps(*address, bytes.len()))
                                || data
                                    .iter()
                                    .any(|segment| overlaps(segment.address, segment.bytes.len()))
                            {
                                return Err(
                                    "Guest library mapping overlaps an existing image.".into()
                                );
                            }
                            let metadata =
                                fs::metadata(&path).map_err(|error| error.to_string())?;
                            if metadata.len() > MAX_DATA_BYTES as u64 {
                                return Err(format!(
                                    "Guest library exceeds the size budget: {requested}."
                                ));
                            }
                            let file = fs::read(&path).map_err(|error| {
                                format!("Could not read guest library: {error}")
                            })?;
                            let library = load_image(&file, MH_DYLIB)?;
                            let relocate = |address: u64, size: usize| -> Result<u64, String> {
                                let offset = address
                                    .checked_sub(library.text_base)
                                    .ok_or("Guest library segment precedes its image base.")?;
                                if offset
                                    .checked_add(size as u64)
                                    .is_none_or(|end| end > stride)
                                {
                                    return Err(
                                        "Guest library exceeds its virtual address allocation."
                                            .into(),
                                    );
                                }
                                Ok(base + offset)
                            };
                            let mapped_bytes: usize = data
                                .iter()
                                .map(|segment| segment.bytes.len())
                                .sum::<usize>()
                                + text.iter().map(|(_, bytes)| bytes.len()).sum::<usize>()
                                + libraries.iter().map(|lib| lib.exports.len()).sum::<usize>();
                            let new_bytes: usize = library
                                .data
                                .iter()
                                .map(|segment| segment.size)
                                .sum::<usize>()
                                + library.text.len()
                                + library.exports.len();
                            if mapped_bytes
                                .checked_add(new_bytes)
                                .is_none_or(|total| total > MAX_DATA_BYTES)
                            {
                                return Err(
                                    "Guest library mappings exceed the simulator memory budget."
                                        .into(),
                                );
                            }
                            let mut mapped = library
                                .data
                                .iter()
                                .map(|segment| {
                                    Ok(MappedData::new(
                                        segment,
                                        relocate(segment.address, segment.size)?,
                                    ))
                                })
                                .collect::<Result<Vec<_>, String>>()?;
                            apply_library_rebases(
                                &library.rebases,
                                library.text_base,
                                base,
                                &mut mapped,
                            )?;
                            text.push((
                                relocate(library.text_base, library.text.len())?,
                                Cow::Owned(library.text.to_vec()),
                            ));
                            data.extend(mapped);
                            register_image_classes(&library, base, &text, &data, &mut classes)?;
                            for (address, name) in library.imports {
                                imports.insert(relocate(address, 4)?, name.to_owned());
                            }
                            for (address, name) in library.pointer_imports {
                                pointer_imports.insert(relocate(address, 8)?, name.to_owned());
                            }
                            let mut search_paths = library.rpaths.clone();
                            search_paths.extend_from_slice(&image.rpaths);
                            let dependency_paths: Vec<_> = library
                                .dependencies
                                .iter()
                                .map(|name| {
                                    resolve_guest_library(executable, &search_paths, name).ok()
                                })
                                .collect();
                            for (address, dependency) in &library.binding_ordinals {
                                if let Some(path) = &dependency_paths[*dependency] {
                                    binding_libraries.insert(relocate(*address, 8)?, path.clone());
                                }
                            }
                            pending.extend(dependency_paths.into_iter().rev().flatten());
                            libraries.push(Library {
                                path,
                                base,
                                exports: library.exports.to_vec(),
                            });
                        }
                        libraries
                            .iter()
                            .find(|lib| lib.path == requested_path)
                            .ok_or("Requested guest library was not mapped.")?
                            .base
                    }
                }
                "_$ss11CommandLineO10unsafeArgvSpySpys4Int8VGSgGvgZ" => GUEST_ARGV,
                "_$ss11CommandLineO4argcs5Int32VvgZ" => 1,
                "_NSStringFromClass" => {
                    if registers[0] == 0 {
                        0
                    } else {
                        let class = classes.get(&registers[0]).ok_or_else(|| {
                            format!(
                                "NSStringFromClass received an unknown class at {:#x}.",
                                registers[0]
                            )
                        })?;
                        let name = simulator_strings::display_class_name(&class.name);
                        if let Some((&address, _)) = object_strings
                            .iter()
                            .find(|(_, existing)| **existing == name)
                        {
                            address
                        } else {
                            if object_strings.len() >= MAX_GUEST_STRINGS {
                                return Err("Guest Objective-C string limit exceeded.".into());
                            }
                            let address =
                                STRING_BASE + object_strings.len() as u64 * STRING_SLOT_BYTES;
                            let mut bytes = vec![0; simulator_strings::UTF8_BIAS as usize];
                            bytes.extend_from_slice(&name);
                            bytes.push(0);
                            object_strings.insert(address, name);
                            data.push(MappedData {
                                address,
                                writable: false,
                                bytes,
                            });
                            address
                        }
                    }
                }
                "_objc_retainAutoreleasedReturnValue" | "_objc_retain" | "_objc_release" => {
                    let value = registers[0];
                    if let Some((_, count)) = objects.live.get_mut(&value) {
                        if name == "_objc_release" {
                            if *count <= 1 {
                                return Err(
                                    "Guest Objective-C object destruction is not implemented."
                                        .into(),
                                );
                            }
                            *count -= 1;
                        } else {
                            *count = count
                                .checked_add(1)
                                .ok_or("Guest Objective-C reference count overflow.")?;
                        }
                    } else if value != 0 && !object_strings.contains_key(&value) {
                        return Err(format!(
                            "Unsupported Objective-C reference counting for object {value:#x}."
                        ));
                    }
                    value
                }
                "_objc_alloc" => {
                    let memory =
                        |address| guest_bytes_at(address, readable_regions(&text, &stack, &data));
                    let allocation =
                        objects.allocate(registers[0], &classes, memory, parent_class)?;
                    let address = allocation.address;
                    data.push(allocation);
                    address
                }
                "_objc_msgSend" => {
                    if registers[0] == 0 {
                        0
                    } else {
                        let (class, _) = objects.live.get(&registers[0]).ok_or_else(|| {
                            format!(
                                "Objective-C receiver {:#x} is not a live guest instance.",
                                registers[0]
                            )
                        })?;
                        let selector = guest_string(registers[1])?;
                        let memory = |address| {
                            guest_bytes_at(address, readable_regions(&text, &stack, &data))
                        };
                        let mut current = *class;
                        let mut method = None;
                        for _ in 0..256 {
                            let record = classes
                                .get(&current)
                                .ok_or("Objective-C class is not registered.")?;
                            if let Some((_, address)) =
                                guest_class_method(record, selector, memory)?
                            {
                                method = Some(address);
                                break;
                            }
                            let Some(parent) = parent_class(current)? else {
                                break;
                            };
                            current = parent;
                        }
                        pc = method.ok_or_else(|| {
                            format!(
                                "Unimplemented Objective-C selector {}.",
                                String::from_utf8_lossy(selector)
                            )
                        })?;
                        continue;
                    }
                }
                "_$sSS10FoundationE36_unconditionallyBridgeFromObjectiveCySSSo8NSStringCSgFZ" => {
                    let object = registers[0];
                    let words = if object == 0 {
                        [0, 0xe000_0000_0000_0000] // Canonical empty Swift String.
                    } else {
                        let name = object_strings.get(&object).ok_or_else(|| {
                            format!("Cannot bridge unknown NSString at {object:#x}.")
                        })?;
                        simulator_strings::immortal_string(name, object)
                    };
                    registers[1] = words[1];
                    words[0]
                }
                "_$s5UIKit17UIApplicationMainys5Int32VAD_SpySpys4Int8VGGSgSSSgAJtF" => {
                    let (address, length) = simulator_strings::utf8_location([registers[4], registers[5]])
                        .ok_or("Unsupported Swift delegate class name representation in UIApplicationMain.")?;
                    let label = guest_bytes_at(address, readable_regions(&text, &stack, &data))
                        .and_then(|bytes| bytes.get(..length))
                        .ok_or("Invalid UIApplicationMain delegate class name.")?;
                    if delegate_started {
                        return Err("Recursive UIApplicationMain call.".into());
                    }
                    let (&class_address, class) = classes
                        .iter()
                        .find(|(_, class)| {
                            simulator_strings::display_class_name(&class.name) == label
                        })
                        .ok_or_else(|| {
                            format!(
                                "UIApplicationMain delegate {} is not registered.",
                                String::from_utf8_lossy(label)
                            )
                        })?;
                    let memory =
                        |address| guest_bytes_at(address, readable_regions(&text, &stack, &data));
                    let (selector, method) = guest_class_method(class, b"init", memory)?
                        .ok_or("UIApplicationMain delegate has no guest initializer.")?;
                    let allocation =
                        objects.allocate(class_address, &classes, memory, parent_class)?;
                    registers[0] = allocation.address;
                    data.push(allocation);
                    delegate_started = true;
                    registers[1] = selector;
                    registers[30] = DELEGATE_INIT_RETURN;
                    pc = method;
                    continue;
                }
                "_objc_msgSendSuper2" => {
                    let memory =
                        |address| guest_bytes_at(address, readable_regions(&text, &stack, &data));
                    let descriptor =
                        memory(registers[0]).ok_or("Unmapped Objective-C super descriptor.")?;
                    let receiver = u64_at(descriptor, 0)?;
                    let mut class = u64_at(descriptor, 8)?;
                    let selector = guest_string(registers[1])?;
                    if selector == b"init"
                        && class
                            .checked_add(8)
                            .and_then(|slot| pointer_imports.get(&slot))
                            .is_some_and(|symbol| {
                                symbol == "_OBJC_CLASS_$_UIResponder"
                                    || symbol == "_OBJC_CLASS_$_NSObject"
                            })
                    {
                        if !objects.live.contains_key(&receiver) {
                            return Err("Objective-C superclass initialization requires a live guest object.".into());
                        }
                        registers[0] = receiver;
                        pc = registers[30];
                        continue;
                    }
                    let mut method = None;
                    for _ in 0..256 {
                        let slot = class
                            .checked_add(8)
                            .ok_or("Objective-C superclass address overflow.")?;
                        let Some(parent) = parent_class(class)? else {
                            if let Some(symbol) = pointer_imports.get(&slot) {
                                return Err(format!(
                                    "Unresolved Objective-C superclass {symbol} for selector {}.",
                                    String::from_utf8_lossy(selector)
                                ));
                            }
                            break;
                        };
                        class = parent;
                        if class == 0 {
                            break;
                        }
                        let superclass = classes
                            .get(&class)
                            .ok_or("Objective-C superclass is not registered.")?;
                        if let Some((_, entry)) = guest_class_method(superclass, selector, memory)?
                        {
                            method = Some(entry);
                            break;
                        }
                    }
                    let entry = method.ok_or_else(|| {
                        format!(
                            "No guest superclass method for selector {}.",
                            String::from_utf8_lossy(selector)
                        )
                    })?;
                    registers[0] = receiver;
                    pc = entry;
                    continue;
                }
                "_objc_opt_self" => {
                    let value = registers[0];
                    if value != 0 && !classes.contains_key(&value) {
                        return Err(format!(
                            "Unknown Objective-C class or object at {value:#x}."
                        ));
                    }
                    // Known class objects have identity semantics for this lookup.
                    value
                }
                "_swift_getObjCClassFromMetadata" => {
                    let value = registers[0];
                    if !classes.contains_key(&value) {
                        return Err(format!(
                            "Swift metadata at {value:#x} has no registered Objective-C class."
                        ));
                    }
                    value
                }
                "_objc_lookUpClass" | "_objc_getClass" => {
                    let name = guest_string(registers[0])?;
                    classes
                        .iter()
                        .find_map(|(&address, class)| (class.name == name).then_some(address))
                        .unwrap_or(0)
                }
                "_class_getName" => {
                    let value = registers[0];
                    classes
                        .get(&value)
                        .map(|class| class.name_address)
                        .ok_or_else(|| format!("Unknown Objective-C class at {value:#x}."))?
                }
                "_pthread_self" => GUEST_MAIN_THREAD,
                "_pthread_mach_thread_np" => u64::from(registers[0] == GUEST_MAIN_THREAD),
                "_pthread_equal" => u64::from(registers[0] == registers[1]),
                "_pthread_mutex_lock"
                | "_pthread_mutex_unlock"
                | "_pthread_cond_broadcast"
                | "_pthread_cond_signal" => {
                    let address = registers[0];
                    if !data.iter().any(|segment| {
                        segment.writable
                            && guest_offset(address, segment.address, segment.bytes.len(), 8)
                                .is_some()
                    }) && guest_offset(address, STACK_BASE, stack.len(), 8).is_none()
                    {
                        return Err(format!(
                            "Unmapped guest pthread synchronization object at {address:#x}."
                        ));
                    }
                    if name == "_pthread_mutex_lock" {
                        if !locked_mutexes.insert(address) {
                            return Err(format!(
                                "Guest pthread mutex {address:#x} would deadlock on its only thread."
                            ));
                        }
                    } else if name == "_pthread_mutex_unlock" && !locked_mutexes.remove(&address) {
                        return Err(format!("Guest pthread mutex {address:#x} is not locked."));
                    }
                    0
                }
                "___cxa_guard_acquire" | "___cxa_guard_release" | "___cxa_guard_abort" => {
                    let address = registers[0];
                    let guard = data
                        .iter_mut()
                        .find_map(|segment| {
                            if !segment.writable {
                                return None;
                            }
                            let offset =
                                guest_offset(address, segment.address, segment.bytes.len(), 8)?;
                            Some(&mut segment.bytes[offset..offset + 8])
                        })
                        .ok_or_else(|| {
                            format!("Invalid C++ initialization guard at {address:#x}.")
                        })?;
                    match name.as_str() {
                        "___cxa_guard_acquire" if guard[0] != 0 => 0,
                        "___cxa_guard_acquire" if guard[1] == 0 => {
                            guard[1] = 1;
                            1
                        }
                        "___cxa_guard_acquire" => {
                            return Err("Recursive C++ static initialization.".into());
                        }
                        "___cxa_guard_release" => {
                            guard[0] = 1;
                            guard[1] = 0;
                            0
                        }
                        _ => {
                            guard[1] = 0;
                            0
                        }
                    }
                }
                "_strlen" => {
                    let bytes = guest_string(registers[0]).map_err(|error| {
                        let caller =
                            guest_bytes_at(registers[29], readable_regions(&text, &stack, &data))
                                .and_then(|frame| u64_at(frame, 8).ok());
                        format!(
                            "Guest strlen called from {:#x} (saved caller {caller:#x?}): {error}",
                            registers[30]
                        )
                    })?;
                    bytes.len() as u64
                }
                "_getenv" => {
                    // Guest environment is explicit and never reads host variables.
                    if guest_string(registers[0])? == b"HOME" {
                        GUEST_HOME
                    } else {
                        0
                    }
                }
                _ => host_call(name, registers[0])?,
            };
            pc = registers[30];
            if pc == HOST_RETURN {
                return Ok(registers[0]);
            }
            continue;
        }
        let current_pc = pc;
        let instruction = text
            .iter()
            .find_map(|(base, bytes)| {
                let offset = guest_offset(pc, *base, bytes.len(), 4)?;
                offset.is_multiple_of(4).then(|| u32_at(bytes, offset))
            })
            .ok_or_else(|| format!("Invalid instruction fetch at guest address {pc:#x}."))??;
        pc += 4;
        let destination = (instruction & 31) as usize;
        let source = ((instruction >> 5) & 31) as usize;
        match instruction {
            0xd503_201f => {}
            instruction if instruction & 0xffff_fc1f == 0xd65f_0000 => {
                pc = registers[source];
                if pc == HOST_RETURN {
                    return Ok(registers[0]);
                }
            }
            // Move-wide encodings share the halfword immediate.
            instruction if instruction & 0x1f80_0000 == 0x1280_0000 => {
                let shift = ((instruction >> 21) & 3) * 16;
                if instruction >> 31 == 0 && shift >= 32 {
                    return Err(format!(
                        "Invalid 32-bit move-wide instruction at guest address {current_pc:#x}."
                    ));
                }
                if destination != 31 {
                    let immediate = u64::from((instruction >> 5) & 0xffff) << shift;
                    let value = match (instruction >> 29) & 3 {
                        0 => !immediate,                                              // MOVN
                        2 => immediate,                                               // MOVZ
                        3 => registers[destination] & !(0xffff << shift) | immediate, // MOVK
                        _ => {
                            return Err(format!(
                                "Invalid move-wide instruction at {current_pc:#x}."
                            ));
                        }
                    };
                    registers[destination] = if instruction >> 31 == 1 {
                        value
                    } else {
                        u64::from(value as u32)
                    };
                }
            }
            // BR and BLR branch through a register, optionally saving the return address.
            instruction if instruction & 0xffdf_fc1f == 0xd61f_0000 => {
                let target = registers[source];
                if instruction & (1 << 21) != 0 {
                    registers[30] = pc;
                }
                pc = target;
            }
            // Conditional select and its increment/invert/negate forms preserve flags.
            instruction if instruction & 0x3fe0_0800 == 0x1a80_0000 => {
                if destination != 31 {
                    let condition = (instruction >> 12) & 15;
                    let other = ((instruction >> 16) & 31) as usize;
                    let value = if flags.matches(condition) {
                        registers[source]
                    } else {
                        let value = registers[other];
                        match ((instruction >> 29) & 2) | ((instruction >> 10) & 1) {
                            0 => value,
                            1 => value.wrapping_add(1),
                            2 => !value,
                            _ => value.wrapping_neg(),
                        }
                    };
                    registers[destination] = if instruction >> 31 == 1 {
                        value
                    } else {
                        u64::from(value as u32)
                    };
                }
            }
            // B.cond branches according to the NZCV flags.
            instruction if instruction & 0xff00_0010 == 0x5400_0000 => {
                if flags.matches(instruction & 15) {
                    let displacement = ((((instruction >> 5) & 0x7ffff) as i32) << 13 >> 13) * 4;
                    pc = current_pc.wrapping_add_signed(i64::from(displacement));
                }
            }
            // CBZ and CBNZ test either the full register or its low 32 bits.
            instruction if instruction & 0x7e00_0000 == 0x3400_0000 => {
                let value = registers[destination];
                let zero = if instruction >> 31 == 1 {
                    value == 0
                } else {
                    value as u32 == 0
                };
                if zero == (instruction & (1 << 24) == 0) {
                    let displacement = ((((instruction >> 5) & 0x7ffff) as i32) << 13 >> 13) * 4;
                    pc = current_pc.wrapping_add_signed(i64::from(displacement));
                }
            }
            // TBZ and TBNZ test the bit selected by the split bit-number field.
            instruction if instruction & 0x7e00_0000 == 0x3600_0000 => {
                let bit = ((instruction >> 19) & 31) | ((instruction >> 26) & 32);
                let zero = registers[destination] & (1 << bit) == 0;
                if zero == (instruction & (1 << 24) == 0) {
                    let displacement = ((((instruction >> 5) & 0x3fff) as i32) << 18 >> 18) * 4;
                    pc = current_pc.wrapping_add_signed(i64::from(displacement));
                }
            }
            // B and BL share the same signed PC-relative displacement.
            instruction if instruction & 0x7c00_0000 == 0x1400_0000 => {
                let displacement = i64::from((instruction as i32) << 6 >> 4);
                if instruction >> 31 == 1 {
                    registers[30] = pc;
                }
                pc = current_pc.wrapping_add_signed(displacement);
            }
            // ADR and ADRP use a signed 21-bit immediate split across two fields.
            instruction if instruction & 0x1f00_0000 == 0x1000_0000 => {
                let immediate = ((instruction >> 5) & 0x7ffff) << 2 | ((instruction >> 29) & 3);
                let displacement = i64::from((immediate as i32) << 11 >> 11);
                if destination != 31 {
                    registers[destination] = if instruction >> 31 == 1 {
                        (current_pc & !0xfff).wrapping_add_signed(displacement << 12)
                    } else {
                        current_pc.wrapping_add_signed(displacement)
                    };
                }
            }
            // MOV register is the ORR alias with a zero first operand.
            instruction if instruction & 0x7fe0_ffe0 == 0x2a00_03e0 => {
                if destination != 31 {
                    let other = ((instruction >> 16) & 31) as usize;
                    let value = registers[other];
                    registers[destination] = if instruction >> 31 == 1 {
                        value
                    } else {
                        u64::from(value as u32)
                    };
                }
            }
            // 32/64-bit LDP/STP with signed offset or pre/post-index writeback.
            instruction
                if instruction & 0x7e00_0000 == 0x2800_0000 && instruction & 0x0180_0000 != 0 =>
            {
                let width = if instruction >> 31 == 1 { 8 } else { 4 };
                let pair_width = width * 2;
                let mode = (instruction >> 23) & 3;
                let load = instruction & (1 << 22) != 0;
                let second = ((instruction >> 10) & 31) as usize;
                let immediate = ((instruction >> 15) & 0x7f) as i8;
                let displacement = i64::from(immediate << 1 >> 1) * width as i64;
                let base = if source == 31 { sp } else { registers[source] };
                if source == 31 && !base.is_multiple_of(16) {
                    return Err(format!("Unaligned guest stack pointer {base:#x}."));
                }
                if (load && destination == second)
                    || (mode != 2 && source != 31 && [destination, second].contains(&source))
                {
                    return Err(format!(
                        "Unpredictable ARM64 register overlap at {current_pc:#x}."
                    ));
                }
                let updated = base.wrapping_add_signed(displacement);
                let address = if mode == 1 { base } else { updated };
                if pointer_imports
                    .range(
                        address.saturating_sub(7)..=address.saturating_add(pair_width as u64 - 1),
                    )
                    .next()
                    .is_some()
                {
                    return Err(format!(
                        "Guest pair access intersects an iOS pointer import at {address:#x}."
                    ));
                }
                if load {
                    let bytes = guest_bytes_at(address, readable_regions(&text, &stack, &data))
                        .and_then(|bytes| bytes.get(..pair_width))
                        .ok_or_else(|| {
                            format!("Guest pair read outside mapped memory at {address:#x}.")
                        })?;
                    let first_value = load_word(bytes, 0, width)?;
                    let second_value = load_word(bytes, width, width)?;
                    if destination != 31 {
                        registers[destination] = first_value;
                    }
                    if second != 31 {
                        registers[second] = second_value;
                    }
                } else {
                    let target = if let Some(offset) =
                        guest_offset(address, STACK_BASE, stack.len(), pair_width)
                    {
                        Some(&mut stack[offset..offset + pair_width])
                    } else {
                        data.iter_mut().find_map(|segment| {
                            if !segment.writable {
                                return None;
                            }
                            let offset = guest_offset(
                                address,
                                segment.address,
                                segment.bytes.len(),
                                pair_width,
                            )?;
                            Some(&mut segment.bytes[offset..offset + pair_width])
                        })
                    };
                    let bytes = target.ok_or_else(|| {
                        format!("Guest pair write outside writable memory at {address:#x}.")
                    })?;
                    bytes[..width].copy_from_slice(&registers[destination].to_le_bytes()[..width]);
                    bytes[width..].copy_from_slice(&registers[second].to_le_bytes()[..width]);
                }
                if mode != 2 {
                    if source == 31 {
                        sp = updated;
                    } else {
                        registers[source] = updated;
                    }
                }
            }
            // SBFM/UBFM cover shifts, extensions and bitfield extract/insert aliases.
            instruction if matches!(instruction & 0x7f80_0000, 0x1300_0000 | 0x5300_0000) => {
                let wide = instruction >> 31 == 1;
                let rotate = (instruction >> 16) & 63;
                let end = (instruction >> 10) & 63;
                let width = if wide { 64 } else { 32 };
                if end >= width || rotate >= width || ((instruction >> 22) & 1 != 0) != wide {
                    return Err(format!("Invalid ARM64 bitfield form at {current_pc:#x}."));
                }
                let (field, bits, left_shift) = if end >= rotate {
                    (registers[source] >> rotate, end - rotate + 1, 0)
                } else {
                    (registers[source], end + 1, width - rotate)
                };
                let trim = 64 - bits;
                let field = if instruction & (1 << 30) == 0 {
                    (((field << trim) as i64) >> trim) as u64
                } else {
                    (field << trim) >> trim
                };
                let value = field << left_shift;
                if destination != 31 {
                    registers[destination] = if wide { value } else { u64::from(value as u32) };
                }
            }
            // ADD/SUB register with logical or arithmetic shift.
            instruction if instruction & 0x1f20_0000 == 0x0b00_0000 => {
                let other = ((instruction >> 16) & 31) as usize;
                let wide = instruction >> 31 == 1;
                let amount = (instruction >> 10) & 63;
                if !wide && amount >= 32 {
                    return Err(format!("Invalid 32-bit ARM64 shift at {current_pc:#x}."));
                }
                let value = registers[other];
                let shifted = match ((instruction >> 22) & 3, wide) {
                    (0, _) => value << amount,
                    (1, true) => value >> amount,
                    (1, false) => u64::from((value as u32) >> amount),
                    (2, true) => ((value as i64) >> amount) as u64,
                    (2, false) => u64::from(((value as i32) >> amount) as u32),
                    _ => {
                        return Err(format!(
                            "Invalid ARM64 arithmetic shift at {current_pc:#x}."
                        ));
                    }
                };
                let set_flags = instruction & (1 << 29) != 0;
                let state = if set_flags {
                    &mut flags
                } else {
                    &mut Flags::default()
                };
                let value = state.arithmetic(
                    registers[source],
                    shifted,
                    instruction & (1 << 30) != 0,
                    wide,
                );
                if destination != 31 {
                    registers[destination] = value;
                }
            }
            // ADD/SUB immediate. Rn=31 means SP, while flag-setting Rd=31 discards the result.
            instruction if instruction & 0x1f80_0000 == 0x1100_0000 => {
                let shift = ((instruction >> 22) & 1) * 12;
                let immediate = u64::from((instruction >> 10) & 0xfff) << shift;
                let base = if source == 31 { sp } else { registers[source] };
                let set_flags = instruction & (1 << 29) != 0;
                let state = if set_flags {
                    &mut flags
                } else {
                    &mut Flags::default()
                };
                let value = state.arithmetic(
                    base,
                    immediate,
                    instruction & (1 << 30) != 0,
                    instruction >> 31 == 1,
                );
                if destination != 31 {
                    registers[destination] = value;
                } else if !set_flags {
                    sp = value;
                }
            }
            // STRB with an unsigned immediate or an unextended X-register offset.
            instruction
                if instruction & 0xffc0_0000 == 0x3900_0000
                    || instruction & 0xffe0_fc00 == 0x3820_6800 =>
            {
                let base = if source == 31 { sp } else { registers[source] };
                if source == 31 && !base.is_multiple_of(16) {
                    return Err(format!("Unaligned guest stack pointer {base:#x}."));
                }
                let offset = if instruction & (1 << 24) != 0 {
                    u64::from((instruction >> 10) & 0xfff)
                } else {
                    registers[((instruction >> 16) & 31) as usize]
                };
                let address = base.wrapping_add(offset);
                if pointer_imports
                    .range(address.saturating_sub(7)..=address)
                    .next()
                    .is_some()
                {
                    return Err(format!(
                        "Guest write to an iOS pointer import at {address:#x}."
                    ));
                }
                let cell = if let Some(offset) = guest_offset(address, STACK_BASE, stack.len(), 1) {
                    Some(&mut stack[offset])
                } else {
                    data.iter_mut().find_map(|segment| {
                        let bytes = &mut segment.bytes;
                        if !segment.writable {
                            return None;
                        }
                        let offset = guest_offset(address, segment.address, bytes.len(), 1)?;
                        Some(&mut bytes[offset])
                    })
                };
                *cell.ok_or_else(|| {
                    format!("Guest write outside writable memory at {address:#x}.")
                })? = registers[destination] as u8;
            }
            // Byte loads with unsigned scaled or signed unscaled displacement.
            instruction
                if instruction & 0xffff_fc00 == 0x38bf_c000
                    || matches!(
                        instruction & 0xffc0_0000,
                        0x3940_0000 | 0x3980_0000 | 0x39c0_0000
                    )
                    || matches!(
                        instruction & 0xffe0_0c00,
                        0x3840_0000 | 0x3880_0000 | 0x38c0_0000
                    ) =>
            {
                let base = if source == 31 { sp } else { registers[source] };
                if source == 31 && !base.is_multiple_of(16) {
                    return Err(format!("Unaligned guest stack pointer {base:#x}."));
                }
                let acquire = instruction & 0xffff_fc00 == 0x38bf_c000;
                let displacement = if acquire {
                    0
                } else if instruction & (1 << 24) != 0 {
                    i64::from((instruction >> 10) & 0xfff)
                } else {
                    let immediate = ((instruction >> 12) & 0x1ff) as i16;
                    i64::from(immediate << 7 >> 7)
                };
                let address = base.wrapping_add_signed(displacement);
                let value = guest_bytes_at(address, readable_regions(&text, &stack, &data))
                    .and_then(|bytes| bytes.first())
                    .copied()
                    .ok_or_else(|| format!("Guest read outside mapped memory at {address:#x}."))?;
                if destination != 31 {
                    registers[destination] = match if acquire { 1 } else { (instruction >> 22) & 3 }
                    {
                        1 => u64::from(value),
                        2 => (value as i8 as i64) as u64,
                        _ => u64::from(value as i8 as i32 as u32),
                    };
                }
            }
            // LDRSW loads a 32-bit word and sign-extends to 64 bits.
            instruction if instruction & 0xffc0_0000 == 0xb980_0000 => {
                let base = if source == 31 { sp } else { registers[source] };
                if source == 31 && !base.is_multiple_of(16) {
                    return Err(format!("Unaligned guest stack pointer {base:#x}."));
                }
                let address = base.wrapping_add(u64::from((instruction >> 10) & 0xfff) * 4);
                let bytes = guest_bytes_at(address, readable_regions(&text, &stack, &data))
                    .ok_or_else(|| format!("Guest read outside mapped memory at {address:#x}."))?;
                let value = u32_at(bytes, 0)? as i32;
                if destination != 31 {
                    registers[destination] = (value as i64) as u64;
                }
            }
            // MOVI Vd.2D: each immediate bit expands into one byte in both lanes.
            instruction if instruction & 0xfff8_fc00 == 0x6f00_e400 => {
                let immediate = ((instruction >> 16) & 7) << 5 | ((instruction >> 5) & 31);
                for (index, byte) in vectors[destination].iter_mut().enumerate() {
                    *byte = if immediate & (1 << (index % 8)) == 0 {
                        0
                    } else {
                        0xff
                    };
                }
            }
            // Full 128-bit SIMD register loads and stores with scaled or unscaled offsets.
            instruction
                if instruction & 0xff80_0000 == 0x3d80_0000
                    || instruction & 0xffa0_0c00 == 0x3c80_0000
                    || instruction & 0xffa0_0400 == 0x3c80_0400 =>
            {
                let base = if source == 31 { sp } else { registers[source] };
                if source == 31 && !base.is_multiple_of(16) {
                    return Err(format!("Unaligned guest stack pointer {base:#x}."));
                }
                let displacement = if instruction & (1 << 24) != 0 {
                    i64::from((instruction >> 10) & 0xfff) * 16
                } else {
                    let immediate = ((instruction >> 12) & 0x1ff) as i16;
                    i64::from(immediate << 7 >> 7)
                };
                let mode = if instruction & (1 << 24) != 0 {
                    0
                } else {
                    (instruction >> 10) & 3
                };
                let updated = base.wrapping_add_signed(displacement);
                let address = if mode == 1 { base } else { updated };
                if pointer_imports
                    .range(address.saturating_sub(7)..=address.saturating_add(15))
                    .next()
                    .is_some()
                {
                    return Err(format!(
                        "Guest SIMD access intersects an iOS pointer import at {address:#x}."
                    ));
                }
                if instruction & (1 << 22) != 0 {
                    let bytes = guest_bytes_at(address, readable_regions(&text, &stack, &data))
                        .and_then(|bytes| bytes.first_chunk::<16>())
                        .ok_or_else(|| {
                            format!("Guest SIMD read outside mapped memory at {address:#x}.")
                        })?;
                    vectors[destination] = *bytes;
                } else {
                    let target = if let Some(offset) =
                        guest_offset(address, STACK_BASE, stack.len(), 16)
                    {
                        Some(&mut stack[offset..offset + 16])
                    } else {
                        data.iter_mut().find_map(|segment| {
                            if !segment.writable {
                                return None;
                            }
                            let offset =
                                guest_offset(address, segment.address, segment.bytes.len(), 16)?;
                            Some(&mut segment.bytes[offset..offset + 16])
                        })
                    };
                    target
                        .ok_or_else(|| {
                            format!("Guest SIMD write outside writable memory at {address:#x}.")
                        })?
                        .copy_from_slice(&vectors[destination]);
                }
                if mode & 1 != 0 {
                    if source == 31 {
                        sp = updated;
                    } else {
                        registers[source] = updated;
                    }
                }
            }
            // LDADD is indivisible in the single-threaded guest.
            instruction if instruction & 0xbf20_fc00 == 0xb820_0000 => {
                let width = if instruction & (1 << 30) != 0 { 8 } else { 4 };
                let address = if source == 31 { sp } else { registers[source] };
                if !address.is_multiple_of(width as u64) {
                    return Err(format!("Unaligned ARM64 atomic access at {address:#x}."));
                }
                if pointer_imports
                    .range(address.saturating_sub(7)..=address.saturating_add(width as u64 - 1))
                    .next()
                    .is_some()
                {
                    return Err(format!(
                        "Guest atomic access intersects an iOS pointer import at {address:#x}."
                    ));
                }
                let cell =
                    if let Some(offset) = guest_offset(address, STACK_BASE, stack.len(), width) {
                        Some(&mut stack[offset..offset + width])
                    } else {
                        data.iter_mut().find_map(|segment| {
                            if !segment.writable {
                                return None;
                            }
                            let offset =
                                guest_offset(address, segment.address, segment.bytes.len(), width)?;
                            Some(&mut segment.bytes[offset..offset + width])
                        })
                    }
                    .ok_or_else(|| {
                        format!("Guest atomic access outside writable memory at {address:#x}.")
                    })?;
                let previous = load_word(cell, 0, width)?;
                let addend = registers[((instruction >> 16) & 31) as usize];
                cell.copy_from_slice(&previous.wrapping_add(addend).to_le_bytes()[..width]);
                if destination != 31 {
                    registers[destination] = previous;
                }
            }
            // 32/64-bit scaled unsigned LDR/STR and signed unscaled or indexed loads and stores.
            instruction
                if instruction & 0xbf80_0000 == 0xb900_0000
                    || instruction & 0xbfa0_0c00 == 0xb800_0000
                    || instruction & 0xbfa0_0400 == 0xb800_0400
                    || instruction & 0xbfa0_ec00 == 0xb820_6800
                    || instruction & 0xbfff_fc00 == 0xb8bf_c000
                    || matches!(instruction & 0xbfff_fc00, 0x889f_fc00 | 0x88df_fc00) =>
            {
                if source == 31 && !sp.is_multiple_of(16) {
                    return Err(format!("Unaligned guest stack pointer {sp:#x}."));
                }
                let base = if source == 31 { sp } else { registers[source] };
                let width = if instruction & (1 << 30) != 0 { 8 } else { 4 };
                let acquire = instruction & 0xbfff_fc00 == 0xb8bf_c000;
                let ordered = matches!(instruction & 0xbfff_fc00, 0x889f_fc00 | 0x88df_fc00);
                let register_offset = instruction & 0xbfa0_ec00 == 0xb820_6800;
                let displacement = if acquire || ordered {
                    0
                } else if register_offset {
                    let index = registers[((instruction >> 16) & 31) as usize];
                    if instruction & (1 << 12) == 0 {
                        index as i64
                    } else {
                        index.wrapping_mul(width as u64) as i64
                    }
                } else if instruction & (1 << 24) != 0 {
                    i64::from((instruction >> 10) & 0xfff) * width as i64
                } else {
                    let immediate = ((instruction >> 12) & 0x1ff) as i16;
                    i64::from(immediate << 7 >> 7)
                };
                let scaled = instruction & (1 << 24) != 0;
                let mode = if scaled || register_offset || acquire || ordered {
                    0
                } else {
                    (instruction >> 10) & 3
                };
                let writeback = mode & 1 != 0;
                if writeback && source != 31 && source == destination {
                    return Err(format!(
                        "Unpredictable ARM64 register overlap at {current_pc:#x}."
                    ));
                }
                let updated = base.wrapping_add_signed(displacement);
                let address = if mode == 1 { base } else { updated };
                let load = acquire || instruction & (1 << 22) != 0;
                let stack_offset = guest_offset(address, STACK_BASE, stack.len(), width);
                let data_region = data.iter_mut().find_map(|segment| {
                    let bytes = &mut segment.bytes;
                    let offset = guest_offset(address, segment.address, bytes.len(), width)?;
                    Some((offset, segment.writable, bytes))
                });
                if load {
                    let value = if let Some(name) = pointer_imports.get(&address) {
                        if width != 8 {
                            return Err(format!(
                                "Partial read of iOS pointer import at {address:#x}."
                            ));
                        }
                        match name.as_str() {
                            name if is_callable_pointer(name) => address,
                            "___stack_chk_guard" => STACK_GUARD_ADDRESS,
                            _ => {
                                return Err(format!(
                                    "Unresolved iOS pointer import {name} at {address:#x}."
                                ));
                            }
                        }
                    } else if address == STACK_GUARD_ADDRESS {
                        STACK_GUARD_VALUE
                    } else if let Some(offset) = stack_offset {
                        load_word(&stack, offset, width)?
                    } else if let Some((offset, _, bytes)) = data_region {
                        load_word(bytes, offset, width)?
                    } else {
                        let bytes = text
                            .iter()
                            .find_map(|(base, bytes)| {
                                let offset = guest_offset(address, *base, bytes.len(), width)?;
                                Some(&bytes[offset..offset + width])
                            })
                            .ok_or_else(|| {
                                format!("Guest read outside mapped memory at {address:#x}.")
                            })?;
                        load_word(bytes, 0, width)?
                    };
                    if destination != 31 {
                        registers[destination] = value;
                    }
                } else {
                    if pointer_imports
                        .range(address.saturating_sub(7)..=address.saturating_add(width as u64 - 1))
                        .next()
                        .is_some()
                    {
                        return Err(format!(
                            "Guest write to an iOS pointer import at {address:#x}."
                        ));
                    }
                    let (offset, bytes) = match (stack_offset, data_region) {
                        (Some(offset), _) => (offset, &mut stack),
                        (None, Some((offset, true, bytes))) => (offset, bytes),
                        _ => {
                            return Err(format!(
                                "Guest write outside writable memory at {address:#x}."
                            ));
                        }
                    };
                    bytes[offset..offset + width]
                        .copy_from_slice(&registers[destination].to_le_bytes()[..width]);
                }
                if writeback {
                    if source == 31 {
                        sp = updated;
                    } else {
                        registers[source] = updated;
                    }
                }
            }
            _ => {
                return Err(format!(
                    "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                ));
            }
        }
    }
    Err("Simulator instruction budget exhausted.".into())
}

fn load_word(bytes: &[u8], offset: usize, width: usize) -> Result<u64, String> {
    if width == 4 {
        u32_at(bytes, offset).map(u64::from)
    } else {
        u64_at(bytes, offset)
    }
}

fn guest_bytes_at<'a>(
    address: u64,
    regions: impl Iterator<Item = (u64, &'a [u8])>,
) -> Option<&'a [u8]> {
    regions
        .filter_map(|(base, bytes)| {
            let offset = guest_offset(address, base, bytes.len(), 1)?;
            Some(&bytes[offset..])
        })
        .next()
}

fn read_guest_string<'a>(
    address: u64,
    regions: impl Iterator<Item = (u64, &'a [u8])>,
) -> Result<&'a [u8], String> {
    let bytes = guest_bytes_at(address, regions)
        .ok_or_else(|| format!("Invalid guest string pointer {address:#x}."))?;
    let end = bytes
        .iter()
        .take(4096)
        .position(|byte| *byte == 0)
        .ok_or_else(|| format!("Unterminated guest string at {address:#x}."))?;
    Ok(&bytes[..end])
}

fn guest_offset(address: u64, base: u64, length: usize, width: usize) -> Option<usize> {
    let offset = usize::try_from(address.checked_sub(base)?).ok()?;
    (offset.checked_add(width)? <= length).then_some(offset)
}

fn range(bytes: &[u8], start: usize, length: usize) -> Result<&[u8], String> {
    bytes
        .get(start..start.saturating_add(length))
        .ok_or_else(|| {
            format!("Binary range at {start:#x} with length {length:#x} is out of bounds.")
        })
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32, String> {
    let mut word = [0; 4];
    word.copy_from_slice(range(bytes, offset, 4)?);
    Ok(u32::from_le_bytes(word))
}

fn u64_at(bytes: &[u8], offset: usize) -> Result<u64, String> {
    let mut word = [0; 8];
    word.copy_from_slice(range(bytes, offset, 8)?);
    Ok(u64::from_le_bytes(word))
}

fn usize_at(bytes: &[u8], offset: usize) -> Result<usize, String> {
    usize::try_from(u64_at(bytes, offset)?).map_err(|_| "Mach-O offset is too large.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(platform: u32, instructions: &[u32]) -> Vec<u8> {
        const ENTRY: u32 = 32 + 72 + 24 + 24;
        let mut words = vec![0xfeed_facf, CPU_TYPE_ARM64, 0, 2, 3, ENTRY - 32, 0, 0];
        words.extend([LC_SEGMENT_64, 72, 0x4554_5f5f, 0x5458, 0, 0]);
        let file_size = ENTRY + instructions.len() as u32 * 4;
        words.extend([0, 1, 4096, 0, 0, 0, file_size, 0, 5, 5, 0, 0]);
        words.extend([LC_BUILD_VERSION, 24, platform, 0, 0, 0]);
        words.extend([LC_MAIN, 24, ENTRY, 0, 0, 0]);
        words.extend_from_slice(instructions);
        words.into_iter().flat_map(u32::to_le_bytes).collect()
    }

    #[test]
    fn loads_and_runs_simulator_entry_point() {
        let image = fixture(PLATFORM_IOS_SIMULATOR, &[0x5280_0540, 0xd65f_03c0]);
        assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), 42);
    }

    #[test]
    fn saves_link_register_and_passes_data_through_stack() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0xd100_43ff, // sub sp, sp, #16
                0xf900_07fe, // str x30, [sp, #8]
                0xd280_0500, // mov x0, #40
                0xf900_03e0, // str x0, [sp]
                0x9400_0004, // bl increment
                0xf940_07fe, // ldr x30, [sp, #8]
                0x9100_43ff, // add sp, sp, #16
                0xd65f_03c0, // ret
                0xf940_03e0, // increment: ldr x0, [sp]
                0x9100_0800, // add x0, x0, #2
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), 42);
    }

    #[test]
    fn loads_the_stack_guard_and_calls_a_function_through_pointer_imports() {
        let code: Vec<_> = [
            0xa9bf_7be0_u32, // stp x0, x30, [sp, #-16]!
            0xb000_0008,     // adrp x8, 0x1000
            0xf940_0109,     // ldr x9, [x8]
            0xf940_0120,     // ldr x0, [x9]
            0xf800_03e0,     // stur x0, [sp]
            0xf840_03e0,     // ldur x0, [sp]
            0xf940_0508,     // ldr x8, [x8, #8]
            0xd63f_0100,     // blr x8
            0xf940_07fe,     // ldr x30, [sp, #8]
            0x9100_43ff,     // add sp, sp, #16
            0xd65f_03c0,     // ret
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        let mut image = Executable {
            text: &code,
            text_base: 0,
            entry: 0,
            imports: BTreeMap::new(),
            data: Vec::new(),
            exports: &[],
            rebases: Vec::new(),
            rpaths: Vec::new(),
            dependencies: Vec::new(),
            binding_ordinals: BTreeMap::new(),
            pointer_imports: BTreeMap::from([(0x1000, "___stack_chk_guard"), (0x1008, "_abs")]),
        };
        let expected = call_import("_abs", STACK_GUARD_VALUE).unwrap();
        assert_eq!(
            execute_entry(&image, [0, 0], call_import).unwrap(),
            expected
        );
        image.pointer_imports.insert(0x1008, "_unavailable");
        assert_eq!(
            execute_entry(&image, [0, 0], call_import).unwrap_err(),
            "Unresolved iOS pointer import _unavailable at 0x1008."
        );
    }

    #[test]
    fn atomic_add_returns_previous_word_and_updates_memory() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0xd100_43ff, // sub sp, sp, #16
                0x5280_00a1, // mov w1, #5
                0xb900_03e1, // str w1, [sp]
                0x5280_04a2, // mov w2, #37
                0xb8e2_03e0, // ldaddal w2, w0, [sp]
                0xb940_03e3, // ldr w3, [sp]
                0x8b03_0000, // add x0, x0, x3
                0x9100_43ff, // add sp, sp, #16
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), 47);
    }

    #[test]
    fn acquire_byte_load_zero_extends_and_signed_byte_load_sign_extends() {
        let mut code: Vec<_> = [
            0x1000_0068_u32, // adr x8, data at byte 12
            0x38bf_c100,     // ldaprb w0, [x8]
            0xd65f_03c0,     // ret
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        code.extend_from_slice(&[0x80, 0, 0, 0]);
        let run = |code: &[u8]| {
            execute(Executable {
                text: code,
                text_base: 0,
                entry: 0,
                imports: BTreeMap::new(),
                data: Vec::new(),
                pointer_imports: BTreeMap::new(),
                exports: &[],
                rebases: Vec::new(),
                rpaths: Vec::new(),
                dependencies: Vec::new(),
                binding_ordinals: BTreeMap::new(),
            })
        };
        assert_eq!(run(&code).unwrap(), 0x80);
        code[4..8].copy_from_slice(&0x3880_0100_u32.to_le_bytes()); // ldursb x0, [x8]
        assert_eq!(run(&code).unwrap(), (-128_i64) as u64);
    }

    #[test]
    fn copies_simd_lane_data_and_preserves_guest_stack_alignment() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0xd100_43ff, // sub sp, sp, #16
                0x6f07_e7e0, // movi v0.2d, #0xffffffffffffffff
                0x3d80_03e0, // str q0, [sp]
                0xf940_07e0, // ldr x0, [sp, #8]
                0x9100_43ff, // add sp, sp, #16
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), u64::MAX);
    }

    #[test]
    fn allocates_guest_objects_with_space_for_inherited_fields() {
        let mut records = [0_u8; 32];
        records[8..12].copy_from_slice(&8_u32.to_le_bytes());
        records[24..28].copy_from_slice(&32_u32.to_le_bytes());
        let classes = BTreeMap::from([
            (
                0x100,
                GuestClass {
                    name: b"Child".to_vec(),
                    name_address: 0,
                    read_only: 0,
                },
            ),
            (
                0x200,
                GuestClass {
                    name: b"Parent".to_vec(),
                    name_address: 0,
                    read_only: 16,
                },
            ),
        ]);
        let mut objects = GuestObjects::default();
        let image = objects
            .allocate(
                0x100,
                &classes,
                |address| records.get(address as usize..),
                |class| Ok((class == 0x100).then_some(0x200)),
            )
            .unwrap();
        assert_eq!(image.bytes.len(), 32);
        assert_eq!(u64_at(&image.bytes, 0).unwrap(), 0x100);
        assert_eq!(objects.live[&image.address], (0x100, 1));
    }

    #[test]
    fn compares_and_branches_using_arithmetic_flags() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0xd280_0020, // mov x0, #1
                0xf100_081f, // cmp x0, #2
                0x5400_0063, // b.lo to mov #42
                0xd280_0000, // mov x0, #0
                0xd65f_03c0, // ret
                0xd280_0540, // mov x0, #42
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), 42);
    }

    #[test]
    fn guest_environment_lookup_validates_pointers_and_returns_null() {
        let mut code: Vec<_> = [
            0xa9bf_7be0_u32, // stp x0, x30, [sp, #-16]!
            0x1000_00a0,     // adr x0, string at byte 24
            0x9400_0005,     // bl to stub at byte 28
            0xf940_07fe,     // ldr x30, [sp, #8]
            0x9100_43ff,     // add sp, sp, #16
            0xd65f_03c0,     // ret
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        code.extend_from_slice(b"ABC\0");
        let mut image = Executable {
            text: &code,
            text_base: 0,
            entry: 0,
            imports: BTreeMap::from([(28, "_getenv")]),
            data: Vec::new(),
            exports: &[],
            rebases: Vec::new(),
            rpaths: Vec::new(),
            dependencies: Vec::new(),
            binding_ordinals: BTreeMap::new(),
            pointer_imports: BTreeMap::new(),
        };
        assert_eq!(execute_entry(&image, [0, 0], call_import).unwrap(), 0);
        image.text = &code[..code.len() - 1];
        assert!(
            execute_entry(&image, [0, 0], call_import)
                .unwrap_err()
                .contains("Unterminated guest string")
        );
    }

    #[test]
    fn resolves_relative_objective_c_method_using_selector_indirection() {
        let mut memory = [0; 128];
        memory[32..40].copy_from_slice(&48_u64.to_le_bytes());
        memory[48..52].copy_from_slice(&0x8000_000c_u32.to_le_bytes());
        memory[52..56].copy_from_slice(&1_u32.to_le_bytes());
        memory[56..60].copy_from_slice(&24_i32.to_le_bytes());
        memory[64..68].copy_from_slice(&(-24_i32).to_le_bytes());
        memory[80..88].copy_from_slice(&104_u64.to_le_bytes());
        memory[104..109].copy_from_slice(b"init\0");
        let class = GuestClass {
            name: b"Fixture".to_vec(),
            name_address: 0,
            read_only: 0,
        };
        let read = |address| memory.get(address as usize..);
        assert_eq!(
            guest_class_method(&class, b"init", read).unwrap(),
            Some((104, 40))
        );
        assert_eq!(guest_class_method(&class, b"other", read).unwrap(), None);
    }

    #[test]
    fn registers_classes_from_relocated_objective_c_metadata() {
        let mut command = [0; 152];
        command[64..68].copy_from_slice(&1_u32.to_le_bytes());
        let section = &mut command[72..];
        section[..16].copy_from_slice(b"__objc_classlist");
        section[32..40].copy_from_slice(&0x1000_u64.to_le_bytes());
        section[40..48].copy_from_slice(&8_u64.to_le_bytes());
        let base = 0x8000_u64;
        let mut bytes = vec![0; 160];
        bytes[..8].copy_from_slice(&(base + 0x1010).to_le_bytes());
        bytes[48..56].copy_from_slice(&(base + 0x1041).to_le_bytes());
        bytes[88..96].copy_from_slice(&(base + 0x1080).to_le_bytes());
        bytes[128..136].copy_from_slice(b"Fixture\0");
        let file = fixture(PLATFORM_IOS_SIMULATOR, &[0xd65f_03c0]);
        let mut image = load_executable(&file).unwrap();
        image.text_base = 0;
        image.data.push(DataSegment {
            address: 0x1000,
            bytes: &[],
            size: bytes.len(),
            writable: false,
            command: &command,
        });
        let data = [MappedData {
            address: base + 0x1000,
            writable: false,
            bytes,
        }];
        let mut classes = BTreeMap::new();
        register_image_classes(&image, base, &[], &data, &mut classes).unwrap();
        assert_eq!(classes[&(base + 0x1010)].name, b"Fixture");
    }

    #[test]
    fn resolves_bundle_libraries_using_only_declared_guest_search_paths() {
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("Demo.app");
        let frameworks = bundle.join("Frameworks");
        fs::create_dir_all(&frameworks).unwrap();
        let executable = bundle.join("Runner");
        let library = frameworks.join("Helper.dylib");
        fs::write(&executable, []).unwrap();
        fs::write(&library, []).unwrap();
        fs::write(temp.path().join("Outside.dylib"), []).unwrap();
        let paths = ["@executable_path", "@executable_path/Frameworks"];
        assert_eq!(
            resolve_guest_library(&executable, &paths, "@rpath/Helper.dylib").unwrap(),
            fs::canonicalize(library).unwrap()
        );
        assert!(resolve_guest_library(&executable, &paths, "@rpath/../Outside.dylib").is_err());
        assert!(resolve_guest_library(&executable, &paths, "/usr/lib/libSystem.B.dylib").is_err());
        assert!(resolve_guest_library(&executable, &[], "@rpath/Helper.dylib").is_err());
    }

    #[test]
    fn parses_a_simulator_library_without_requiring_an_entry_point() {
        let mut image = fixture(PLATFORM_IOS_SIMULATOR, &[0xd65f_03c0]);
        image[12..16].copy_from_slice(&MH_DYLIB.to_le_bytes());
        // Turn LC_MAIN into an unrelated command while preserving the fixture layout.
        image[128..132].copy_from_slice(&0_u32.to_le_bytes());
        assert!(load_executable(&image).is_err());
        assert!(load_image(&image, MH_DYLIB).is_ok());
    }

    #[test]
    fn selects_arm64_from_a_universal_executable() {
        let slice = fixture(PLATFORM_IOS_SIMULATOR, &[0x5280_0540, 0xd65f_03c0]);
        let header = [
            0xcafe_babe_u32,
            2,
            0x0100_0007,
            0,
            48,
            0,
            0,
            CPU_TYPE_ARM64,
            0,
            48,
            slice.len() as u32,
            0,
        ];
        let mut image: Vec<_> = header.into_iter().flat_map(u32::to_be_bytes).collect();
        image.extend(slice);
        assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), 42);
        assert!(load_executable(&image[..image.len() - 1]).is_err());
    }

    #[test]
    fn restores_a_stack_pair_with_pre_and_post_indexing() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0xd280_0540, // mov x0, #42
                0xa9bf_7be0, // stp x0, x30, [sp, #-16]!
                0xd280_0000, // mov x0, #0
                0xa8c1_7be0, // ldp x0, x30, [sp], #16
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), 42);
    }

    #[test]
    fn maps_file_data_and_zero_fill_with_segment_permissions() {
        const DATA: u32 = 0x1000;
        const ENTRY: u32 = 32 + 72 + 72 + 24 + 24;
        let mut words = vec![0xfeed_facf, CPU_TYPE_ARM64, 0, 2, 4, ENTRY - 32, 0, 0];
        words.extend([LC_SEGMENT_64, 72, 0x4554_5f5f, 0x5458, 0, 0]);
        let file_end = ENTRY + 32;
        words.extend([0, 1, 4096, 0, 0, 0, file_end, 0, 5, 5, 0, 0]);
        words.extend([LC_SEGMENT_64, 72, 0x4144_5f5f, 0x4154, 0, 0]);
        words.extend([DATA, 1, 16, 0, file_end, 0, 8, 0, 3, 3, 0, 0]);
        words.extend([LC_BUILD_VERSION, 24, PLATFORM_IOS_SIMULATOR, 0, 0, 0]);
        words.extend([LC_MAIN, 24, ENTRY, 0, 0, 0]);
        words.extend([
            0xb000_0001, // adrp x1, data
            0xf940_0022, // ldr x2, [x1]
            0xf940_0423, // ldr x3, [x1, #8] (zero fill)
            0x8b03_0042, // add x2, x2, x3
            0xf900_0422, // str x2, [x1, #8]
            0xaa01_03e4, // mov x4, x1
            0xf940_0480, // ldr x0, [x4, #8]
            0xd65f_03c0, // ret
            42,
            0, // data
        ]);
        let mut image: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
        assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), 42);
        let data_permissions = 32 + 72 + 60;
        image[data_permissions] = 1;
        let error = execute(load_executable(&image).unwrap()).unwrap_err();
        assert!(
            error.starts_with("Guest write outside writable memory"),
            "{error}"
        );
    }

    #[test]
    fn rejects_access_beyond_the_initial_stack_pointer() {
        for (instruction, expected) in [
            (0xf900_03e0, "Guest write outside writable memory"),
            (0xf940_03e0, "Guest read outside mapped memory"),
        ] {
            let image = fixture(PLATFORM_IOS_SIMULATOR, &[instruction, 0xd65f_03c0]);
            let error = execute(load_executable(&image).unwrap()).unwrap_err();
            assert!(error.starts_with(expected), "{error}");
        }
    }

    #[test]
    fn rejects_device_and_truncated_images() {
        assert!(load_executable(&fixture(2, &[0xd65f_03c0])).is_err());
        let image = fixture(PLATFORM_IOS_SIMULATOR, &[0x5280_0540, 0xd65f_03c0]);
        assert!(load_executable(&image[..image.len() - 1]).is_err());
    }

    #[test]
    fn stops_infinite_branches_and_reports_unknown_instructions() {
        let code: Vec<_> = [0xd503_201fu32, 0x17ff_ffff]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        assert_eq!(
            execute(Executable {
                text: &code,
                text_base: 0,
                entry: 0,
                imports: BTreeMap::new(),
                data: Vec::new(),
                exports: &[],
                rebases: Vec::new(),
                rpaths: Vec::new(),
                dependencies: Vec::new(),
                binding_ordinals: BTreeMap::new(),
                pointer_imports: BTreeMap::new(),
            })
            .unwrap_err(),
            "Simulator instruction budget exhausted."
        );
        assert!(
            execute(Executable {
                text: &[0; 4],
                text_base: 0,
                entry: 0,
                imports: BTreeMap::new(),
                data: Vec::new(),
                exports: &[],
                rebases: Vec::new(),
                rpaths: Vec::new(),
                dependencies: Vec::new(),
                binding_ordinals: BTreeMap::new(),
                pointer_imports: BTreeMap::new(),
            })
            .unwrap_err()
            .starts_with("Unsupported ARM64 opcode")
        );
    }
}
