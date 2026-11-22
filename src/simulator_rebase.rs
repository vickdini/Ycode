//! Legacy dyld pointer rebases from LC_DYLD_INFO.

use crate::simulator_exports::uleb;

pub fn locations(mut stream: &[u8], segments: &[(u64, u64)]) -> Result<Vec<u64>, String> {
    if stream.is_empty() {
        return Ok(Vec::new());
    }
    let mut pointer_type = false;
    let mut segment = None;
    let mut offset = 0_u64;
    let mut locations = Vec::new();
    let advance = |offset: &mut u64, delta| -> Result<(), String> {
        *offset = offset
            .checked_add(delta)
            .ok_or("Mach-O rebase offset overflow.")?;
        Ok(())
    };
    while let Some((&byte, rest)) = stream.split_first() {
        stream = rest;
        let operand = u64::from(byte & 15);
        let (count, skip) = match byte & 0xf0 {
            0x00 if byte == 0 => {
                if stream.iter().any(|byte| *byte != 0) {
                    return Err("Unexpected data after Mach-O rebase terminator.".into());
                }
                break;
            }
            0x10 if operand == 1 => {
                pointer_type = true;
                continue;
            }
            0x20 => {
                segment = Some(
                    *segments
                        .get(operand as usize)
                        .ok_or("Invalid Mach-O rebase segment.")?,
                );
                offset = uleb(&mut stream)?;
                continue;
            }
            0x30 => {
                advance(&mut offset, uleb(&mut stream)?)?;
                continue;
            }
            0x40 => {
                advance(&mut offset, operand * 8)?;
                continue;
            }
            0x50 => (operand, 0),
            0x60 => (uleb(&mut stream)?, 0),
            0x70 => (1, uleb(&mut stream)?),
            0x80 => (uleb(&mut stream)?, uleb(&mut stream)?),
            _ => {
                return Err(format!(
                    "Unsupported Mach-O rebase opcode or type {byte:#04x}."
                ));
            }
        };
        if !pointer_type {
            return Err("Mach-O rebase stream has no pointer type.".into());
        }
        let (base, size) = segment.ok_or("Mach-O rebase stream has no segment.")?;
        if count > 1_000_000 - locations.len() as u64 {
            return Err("Mach-O rebase count exceeds the simulator budget.".into());
        }
        for _ in 0..count {
            if offset.checked_add(8).is_none_or(|end| end > size) {
                return Err("Mach-O pointer rebase is outside its segment.".into());
            }
            locations.push(
                base.checked_add(offset)
                    .ok_or("Mach-O rebase address overflow.")?,
            );
            advance(&mut offset, 8)?;
            advance(&mut offset, skip)?;
        }
    }
    // Some linkers omit DONE when the final opcode meets the declared end.
    locations.sort_unstable();
    if locations.windows(2).any(|slots| slots[1] - slots[0] < 8) {
        return Err("Overlapping Mach-O pointer rebases.".into());
    }
    Ok(locations)
}

#[cfg(test)]
mod tests {
    use super::locations;

    #[test]
    fn decodes_pointer_runs_and_skips() {
        let stream = [0x11, 0x20, 8, 0x52, 0x41, 0x80, 2, 8, 0];
        assert_eq!(
            locations(&stream, &[(0x1000, 64)]).unwrap(),
            [0x1008, 0x1010, 0x1020, 0x1030]
        );
        assert!(locations(&stream, &[(0x1000, 48)]).is_err());
        assert_eq!(
            locations(&stream[..stream.len() - 1], &[(0x1000, 64)]).unwrap(),
            [0x1008, 0x1010, 0x1020, 0x1030]
        );
    }

    #[test]
    fn rejects_truncation_and_duplicate_locations() {
        assert!(locations(&[0x11, 0x20, 0x80], &[(0, 16)]).is_err());
        assert!(locations(&[0x11, 0x20, 0, 0x51, 0x20, 0, 0x51, 0], &[(0, 16)]).is_err());
    }
}

/// Decode regular pointer bindings. The symbol remains unresolved until the runtime accesses it.
pub fn bindings<'a>(
    mut stream: &'a [u8],
    segments: &[(u64, u64)],
) -> Result<Vec<(u64, &'a str, i64)>, String> {
    let mut pointer_type = true;
    let mut segment = None;
    let mut offset = 0_u64;
    let mut symbol = None;
    let mut bindings = Vec::new();
    let mut addend = 0;
    let mut ordinal = 0_i64;
    let advance = |offset: &mut u64, delta| -> Result<(), String> {
        *offset = offset
            .checked_add_signed(delta as i64)
            .ok_or("Mach-O bind offset overflow.")?;
        Ok(())
    };
    while let Some((&byte, rest)) = stream.split_first() {
        stream = rest;
        let operand = u64::from(byte & 15);
        let (count, skip) = match byte & 0xf0 {
            0x00 if byte == 0 => {
                if stream.iter().any(|byte| *byte != 0) {
                    return Err("Unexpected data after regular Mach-O bind terminator.".into());
                }
                break;
            }
            0x10 => {
                ordinal = operand as i64;
                continue;
            }
            0x20 => {
                ordinal = i64::try_from(uleb(&mut stream)?)
                    .map_err(|_| "Mach-O library ordinal overflow.")?;
                continue;
            }
            0x30 => {
                ordinal = if operand == 0 { 0 } else { operand as i64 - 16 };
                continue;
            }
            0x40 => {
                let end = stream
                    .iter()
                    .position(|byte| *byte == 0)
                    .ok_or("Unterminated Mach-O bind symbol.")?;
                let name = std::str::from_utf8(&stream[..end])
                    .map_err(|_| "Non-UTF-8 Mach-O bind symbol.")?;
                symbol = Some(name);
                stream = &stream[end + 1..];
                continue;
            }
            0x50 => {
                pointer_type = operand == 1;
                continue;
            }
            0x60 => {
                addend = uleb(&mut stream)?;
                continue;
            }
            0x70 => {
                segment = Some(
                    *segments
                        .get(operand as usize)
                        .ok_or("Invalid Mach-O bind segment.")?,
                );
                offset = uleb(&mut stream)?;
                continue;
            }
            0x80 => {
                advance(&mut offset, uleb(&mut stream)?)?;
                continue;
            }
            0x90 => (1, 0),
            0xa0 => (1, uleb(&mut stream)?),
            0xb0 => (1, operand * 8),
            0xc0 => (uleb(&mut stream)?, uleb(&mut stream)?),
            _ => return Err(format!("Unsupported Mach-O bind opcode {byte:#04x}.")),
        };
        if !pointer_type || addend != 0 {
            return Err(
                "Mach-O bindings with non-pointer types or nonzero addends are unsupported.".into(),
            );
        }
        let symbol = symbol.ok_or("Mach-O binding has no symbol.")?;
        let (base, size) = segment.ok_or("Mach-O binding has no segment.")?;
        if count > 1_000_000 - bindings.len() as u64 {
            return Err("Mach-O binding count exceeds the simulator budget.".into());
        }
        for _ in 0..count {
            if offset.checked_add(8).is_none_or(|end| end > size) {
                return Err("Mach-O pointer binding is outside its segment.".into());
            }
            bindings.push((
                base.checked_add(offset)
                    .ok_or("Mach-O bind address overflow.")?,
                symbol,
                ordinal,
            ));
            advance(&mut offset, 8)?;
            advance(&mut offset, skip)?;
        }
    }
    Ok(bindings)
}

#[cfg(test)]
mod bind_tests {
    use super::bindings;

    #[test]
    fn decodes_backwards_pointer_bind_offsets() {
        let mut stream = vec![0x11, 0x40, b'_', b'a', 0, 0x51, 0x70, 24, 0x90, 0x80];
        stream.extend_from_slice(&[0xf0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 1]);
        stream.extend_from_slice(&[0x40, b'_', b'b', 0, 0x90, 0]);
        assert_eq!(
            bindings(&stream, &[(0x1000, 32)]).unwrap(),
            [(0x1018, "_a", 1), (0x1010, "_b", 1)]
        );
    }
}
