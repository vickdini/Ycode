//! The Mach host calls apps use to read memory figures: `mach_host_self`,
//! `host_page_size`, and `host_statistics` with `HOST_VM_INFO`.
//!
//! Ycode models a device with [`PHYSICAL_MEMORY`] bytes of memory, which
//! `NSProcessInfo.physicalMemory` reports too. The guest's own memory counts
//! as active pages and the rest as free ones.

/// Memory of the simulated device.
pub const PHYSICAL_MEMORY: u64 = 4 << 30;
/// The page size Ycode reports, as `getpagesize` and `sysconf` do.
pub const PAGE_SIZE: u64 = 4096;
/// The host port `mach_host_self` returns (the task port is 1).
pub const HOST_PORT: u64 = 2;

pub const KERN_SUCCESS: u64 = 0;
pub const KERN_INVALID_ARGUMENT: u64 = 4;

/// `host_statistics(host, flavor, info, count)`: the 32-bit words written to
/// `info`, which also become the new count, for a guest using `resident`
/// bytes. `None` is `KERN_INVALID_ARGUMENT`.
pub fn host_statistics(host: u64, flavor: i32, capacity: u32, resident: u64) -> Option<Vec<u32>> {
    const HOST_VM_INFO: i32 = 2;
    /// `vm_statistics_data_t`: free, active, inactive, and wired pages, then
    /// counters, purgeable and speculative pages.
    const HOST_VM_INFO_COUNT: u32 = 15;
    /// The oldest revision of the structure, which callers may still ask for.
    const HOST_VM_INFO_REV0_COUNT: u32 = 12;
    if host != HOST_PORT || flavor != HOST_VM_INFO || capacity < HOST_VM_INFO_REV0_COUNT {
        return None;
    }
    let resident = resident.min(PHYSICAL_MEMORY);
    let mut words = vec![0_u32; capacity.min(HOST_VM_INFO_COUNT) as usize];
    words[0] = ((PHYSICAL_MEMORY - resident) / PAGE_SIZE) as u32;
    words[1] = resident.div_ceil(PAGE_SIZE) as u32;
    Some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_and_active_pages_add_up_to_physical_memory() {
        let words = host_statistics(HOST_PORT, 2, 15, 100 << 20).unwrap();
        assert_eq!(words.len(), 15);
        assert_eq!(u64::from(words[0] + words[1]) * PAGE_SIZE, PHYSICAL_MEMORY);
        assert_eq!(u64::from(words[1]) * PAGE_SIZE, 100 << 20);
        assert_eq!(host_statistics(HOST_PORT, 2, 12, 0).unwrap().len(), 12);
        assert_eq!(host_statistics(HOST_PORT, 2, 64, 0).unwrap().len(), 15);
    }

    #[test]
    fn other_hosts_flavors_and_short_buffers_are_invalid() {
        assert!(host_statistics(1, 2, 15, 0).is_none());
        assert!(host_statistics(HOST_PORT, 1, 15, 0).is_none());
        assert!(host_statistics(HOST_PORT, 2, 4, 0).is_none());
    }
}
