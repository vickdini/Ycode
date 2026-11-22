use std::{collections::BTreeMap, fs, path::Path, process::ExitCode};

const CPU_TYPE_ARM64: u32 = 0x0100_000c;
const PLATFORM_IOS_SIMULATOR: u32 = 7;
const LC_SYMTAB: u32 = 2;
const LC_DYSYMTAB: u32 = 0xb;
const S_SYMBOL_STUBS: u32 = 8;
const LC_SEGMENT_64: u32 = 0x19;
const LC_BUILD_VERSION: u32 = 0x32;
const LC_MAIN: u32 = 0x8000_0028;
const MAX_STEPS: u64 = 100_000;
const STACK_SIZE: usize = 64 * 1024;
const STACK_TOP: u64 = 0x7000_0000_0000;
const STACK_BASE: u64 = STACK_TOP - STACK_SIZE as u64;
const HOST_RETURN: u64 = u64::MAX;

struct Executable<'a> {
    text: &'a [u8],
    text_base: u64,
    entry: u64,
    imports: BTreeMap<u64, &'a str>,
}

pub fn run(path: &Path) -> Result<ExitCode, String> {
    let image =
        fs::read(path).map_err(|error| format!("Could not read {}: {error}", path.display()))?;
    let value = execute(load_executable(&image)?)?;
    println!("Simulator entry point returned {value}");
    Ok(ExitCode::SUCCESS)
}

fn load_executable(image: &[u8]) -> Result<Executable<'_>, String> {
    if u32_at(image, 0)? != 0xfeed_facf
        || u32_at(image, 4)? != CPU_TYPE_ARM64
        || u32_at(image, 12)? != 2
    {
        return Err("Expected a thin ARM64 Mach-O executable.".into());
    }

    let command_count = u32_at(image, 16)?;
    let command_bytes = u32_at(image, 20)? as usize;
    let commands = range(image, 32, command_bytes)?;
    let mut offset = 0;
    let mut ios_simulator = false;
    let mut entry = None;
    let mut text = None;
    let mut symbols = None;
    let mut dynamic_symbols = None;

    for _ in 0..command_count {
        let header = range(commands, offset, 8)?;
        let size = u32_at(header, 4)? as usize;
        if size < 8 || !size.is_multiple_of(8) {
            return Err("Invalid Mach-O load command size.".into());
        }
        let command = range(commands, offset, size)?;
        offset += size;
        match u32_at(header, 0)? {
            LC_BUILD_VERSION => ios_simulator = u32_at(command, 8)? == PLATFORM_IOS_SIMULATOR,
            LC_SYMTAB => symbols = Some(command),
            LC_DYSYMTAB => dynamic_symbols = Some(command),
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
            _ => {}
        }
    }
    if offset != command_bytes || !ios_simulator {
        return Err("Expected a valid Mach-O load table for the iOS simulator platform.".into());
    }
    let (text_offset, text_base, text, text_command) =
        text.ok_or("Missing Mach-O __TEXT segment.")?;
    let entry = entry
        .and_then(|entry| entry.checked_sub(text_offset))
        .filter(|offset| *offset % 4 == 0)
        .ok_or("Missing or invalid Mach-O entry point.")?;
    range(text, entry, 4)?;
    let text_end = text_base
        .checked_add(text.len() as u64)
        .ok_or("Mach-O __TEXT address overflow.")?;
    if text_base < STACK_TOP && text_end > STACK_BASE {
        return Err("Mach-O __TEXT overlaps the guest stack.".into());
    }
    Ok(Executable {
        text,
        text_base,
        entry: text_base + entry as u64,
        imports: load_imports(
            image,
            text_command,
            symbols,
            dynamic_symbols,
            text_base,
            text.len(),
        )?,
    })
}

fn load_imports<'a>(
    image: &'a [u8],
    text_command: &[u8],
    symbols: Option<&[u8]>,
    dynamic_symbols: Option<&[u8]>,
    text_base: u64,
    text_len: usize,
) -> Result<BTreeMap<u64, &'a str>, String> {
    let mut imports = BTreeMap::new();
    let sections = table(text_command, 72, u32_at(text_command, 64)?, 80)?;
    for section in sections.as_chunks::<80>().0 {
        if u32_at(section, 64)? & 0xff != S_SYMBOL_STUBS {
            continue;
        }
        let address = u64_at(section, 32)?;
        let length = usize_at(section, 40)?;
        let width = u32_at(section, 72)? as usize;
        if width == 0
            || !width.is_multiple_of(4)
            || !length.is_multiple_of(width)
            || !address.is_multiple_of(4)
            || guest_offset(address, text_base, text_len, length).is_none()
        {
            return Err("Invalid Mach-O symbol stubs section.".into());
        }

        let symtab = symbols.ok_or("Missing Mach-O symbol table for stubs.")?;
        let dysymtab = dynamic_symbols.ok_or("Missing Mach-O indirect symbol table for stubs.")?;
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
                return Err("Overlapping Mach-O import stubs.".into());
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

fn call_import(name: &str, argument: u64) -> Result<u64, String> {
    match name {
        // C abs uses only the low 32 bits of the argument and result registers.
        "_abs" => Ok(u64::from((argument as i32).wrapping_abs() as u32)),
        _ => Err(format!("Unsupported iOS import {name}.")),
    }
}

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

fn execute_entry(
    image: &Executable<'_>,
    arguments: [u64; 2],
    mut host_call: impl FnMut(&str, u64) -> Result<u64, String>,
) -> Result<u64, String> {
    let mut pc = image.entry;
    let mut registers = [0_u64; 32];
    let mut sp = STACK_TOP;
    let mut stack = vec![0; STACK_SIZE];
    registers[..arguments.len()].copy_from_slice(&arguments);
    registers[30] = HOST_RETURN;
    for _ in 0..MAX_STEPS {
        if let Some(name) = image.imports.get(&pc) {
            registers[0] = host_call(name, registers[0])?;
            pc = registers[30];
            if pc == HOST_RETURN {
                return Ok(registers[0]);
            }
            continue;
        }
        let current_pc = pc;
        let offset = guest_offset(pc, image.text_base, image.text.len(), 4)
            .filter(|offset| offset.is_multiple_of(4))
            .ok_or_else(|| format!("Invalid instruction fetch at guest address {pc:#x}."))?;
        let instruction = u32_at(image.text, offset)?;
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
            instruction if instruction & 0x7f80_0000 == 0x5280_0000 => {
                let shift = ((instruction >> 21) & 3) * 16;
                if instruction >> 31 == 0 && shift >= 32 {
                    return Err(format!(
                        "Invalid 32-bit MOVZ at guest address {current_pc:#x}."
                    ));
                }
                if destination != 31 {
                    registers[destination] = u64::from((instruction >> 5) & 0xffff) << shift;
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
            // 64-bit ADD (shifted-register form with no shift). X31 is zero.
            instruction if instruction & 0xffe0_fc00 == 0x8b00_0000 => {
                if destination != 31 {
                    let other = ((instruction >> 16) & 31) as usize;
                    registers[destination] = registers[source].wrapping_add(registers[other]);
                }
            }
            // 64-bit ADD/SUB immediate without flags. Register 31 denotes SP.
            instruction if instruction & 0xbf80_0000 == 0x9100_0000 => {
                let shift = ((instruction >> 22) & 1) * 12;
                let immediate = u64::from((instruction >> 10) & 0xfff) << shift;
                let base = if source == 31 { sp } else { registers[source] };
                let value = if instruction & (1 << 30) == 0 {
                    base.wrapping_add(immediate)
                } else {
                    base.wrapping_sub(immediate)
                };
                if destination == 31 {
                    sp = value;
                } else {
                    registers[destination] = value;
                }
            }
            // 64-bit LDR/STR with an unsigned, scaled immediate.
            instruction if instruction & 0xff80_0000 == 0xf900_0000 => {
                if source == 31 && !sp.is_multiple_of(16) {
                    return Err(format!("Unaligned guest stack pointer {sp:#x}."));
                }
                let base = if source == 31 { sp } else { registers[source] };
                let address = base.wrapping_add(u64::from((instruction >> 10) & 0xfff) * 8);
                let stack_offset = guest_offset(address, STACK_BASE, stack.len(), 8);
                let load = instruction & (1 << 22) != 0;
                if load {
                    let value = match stack_offset {
                        Some(offset) => u64_at(&stack, offset)?,
                        None => {
                            let offset =
                                guest_offset(address, image.text_base, image.text.len(), 8)
                                    .ok_or_else(|| {
                                        format!("Guest read outside mapped memory at {address:#x}.")
                                    })?;
                            u64_at(image.text, offset)?
                        }
                    };
                    if destination != 31 {
                        registers[destination] = value;
                    }
                } else {
                    let offset = stack_offset.ok_or_else(|| {
                        format!("Guest write outside writable memory at {address:#x}.")
                    })?;
                    stack[offset..offset + 8]
                        .copy_from_slice(&registers[destination].to_le_bytes());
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
            })
            .unwrap_err()
            .starts_with("Unsupported ARM64 opcode")
        );
    }
}
