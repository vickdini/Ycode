use std::{fs, path::Path, process::ExitCode};

const CPU_TYPE_ARM64: u32 = 0x0100_000c;
const PLATFORM_IOS_SIMULATOR: u32 = 7;
const LC_SEGMENT_64: u32 = 0x19;
const LC_BUILD_VERSION: u32 = 0x32;
const LC_MAIN: u32 = 0x8000_0028;
const MAX_STEPS: u64 = 100_000;

pub fn run(path: &Path) -> Result<ExitCode, String> {
    let image =
        fs::read(path).map_err(|error| format!("Could not read {}: {error}", path.display()))?;
    let (code, entry) = load_executable(&image)?;
    let value = execute(code, entry)?;
    println!("Simulator entry point returned {value}");
    Ok(ExitCode::SUCCESS)
}

fn load_executable(image: &[u8]) -> Result<(&[u8], usize), String> {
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
            LC_MAIN => entry = Some(usize_at(command, 8)?),
            LC_SEGMENT_64 if range(command, 8, 16)? == b"__TEXT\0\0\0\0\0\0\0\0\0\0" => {
                let file_offset = usize_at(command, 40)?;
                let file_size = usize_at(command, 48)?;
                if u32_at(command, 60)? & 4 == 0 {
                    return Err("Mach-O __TEXT segment lacks execute permission.".into());
                }
                text = Some((file_offset, range(image, file_offset, file_size)?));
            }
            _ => {}
        }
    }
    if offset != command_bytes || !ios_simulator {
        return Err("Expected a valid Mach-O load table for the iOS simulator platform.".into());
    }
    let (text_offset, code) = text.ok_or("Missing Mach-O __TEXT segment.")?;
    let entry = entry
        .and_then(|entry| entry.checked_sub(text_offset))
        .filter(|offset| *offset % 4 == 0)
        .ok_or("Missing or invalid Mach-O entry point.")?;
    range(code, entry, 4)?;
    Ok((code, entry))
}

fn execute(code: &[u8], mut pc: usize) -> Result<u64, String> {
    // X31 is the zero register for the instruction forms implemented here.
    let mut registers = [0_u64; 32];
    for _ in 0..MAX_STEPS {
        let instruction = u32_at(code, pc)?;
        let current_pc = pc;
        pc += 4;
        let destination = (instruction & 31) as usize;
        match instruction {
            // RET X30 returns control to the host for this freestanding entry point.
            0xd65f_03c0 => return Ok(registers[0]),
            0xd503_201f => {}
            instruction if instruction & 0x7f80_0000 == 0x5280_0000 => {
                let shift = ((instruction >> 21) & 3) * 16;
                if instruction >> 31 == 0 && shift >= 32 {
                    return Err(format!("Invalid 32-bit MOVZ at __TEXT+{current_pc:#x}."));
                }
                if destination != 31 {
                    registers[destination] = u64::from((instruction >> 5) & 0xffff) << shift;
                }
            }
            instruction if instruction & 0xfc00_0000 == 0x1400_0000 => {
                let displacement = ((instruction as i32) << 6 >> 4) as isize;
                pc = current_pc
                    .checked_add_signed(displacement)
                    .ok_or("Branch target outside Mach-O __TEXT.")?;
            }
            _ => {
                return Err(format!(
                    "Unsupported ARM64 opcode {instruction:#010x} at __TEXT+{current_pc:#x}."
                ));
            }
        }
    }
    Err("Simulator instruction budget exhausted.".into())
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

fn usize_at(bytes: &[u8], offset: usize) -> Result<usize, String> {
    let mut word = [0; 8];
    word.copy_from_slice(range(bytes, offset, 8)?);
    usize::try_from(u64::from_le_bytes(word)).map_err(|_| "Mach-O offset is too large.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(platform: u32) -> Vec<u8> {
        const ENTRY: u32 = 32 + 72 + 24 + 24;
        let mut words = vec![0xfeed_facf, CPU_TYPE_ARM64, 0, 2, 3, ENTRY - 32, 0, 0];
        words.extend([LC_SEGMENT_64, 72, 0x4554_5f5f, 0x5458, 0, 0]);
        words.extend([0, 0, 4096, 0, 0, 0, ENTRY + 8, 0, 5, 5, 0, 0]);
        words.extend([LC_BUILD_VERSION, 24, platform, 0, 0, 0]);
        words.extend([LC_MAIN, 24, ENTRY, 0, 0, 0]);
        words.extend([0x5280_0540, 0xd65f_03c0]); // mov w0, #42; ret
        words.into_iter().flat_map(u32::to_le_bytes).collect()
    }

    #[test]
    fn loads_and_runs_simulator_entry_point() {
        let image = fixture(PLATFORM_IOS_SIMULATOR);
        let (code, entry) = load_executable(&image).unwrap();
        assert_eq!(execute(code, entry).unwrap(), 42);
    }

    #[test]
    fn rejects_device_and_truncated_images() {
        assert!(load_executable(&fixture(2)).is_err());
        let image = fixture(PLATFORM_IOS_SIMULATOR);
        assert!(load_executable(&image[..image.len() - 1]).is_err());
    }

    #[test]
    fn stops_infinite_branches_and_reports_unknown_instructions() {
        let code: Vec<_> = [0xd503_201fu32, 0x17ff_ffff]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        assert_eq!(
            execute(&code, 0).unwrap_err(),
            "Simulator instruction budget exhausted."
        );
        assert!(
            execute(&[0; 4], 0)
                .unwrap_err()
                .starts_with("Unsupported ARM64 opcode")
        );
    }
}
