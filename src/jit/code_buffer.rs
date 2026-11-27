//! Executable memory for translated blocks.
//!
//! The buffer is one reservation that stays executable and is never writable
//! at the same time, except on macOS arm64, where `MAP_JIT` pages switch
//! between writable and executable per thread. Code is appended until the
//! buffer fills; the translator then discards every block and starts over.

use std::ptr::NonNull;

pub(super) struct CodeBuffer {
    base: NonNull<u8>,
    size: usize,
    used: usize,
}

const PAGE: usize = 16 * 1024;

impl CodeBuffer {
    pub(super) fn new(size: usize) -> Option<Self> {
        let size = size.next_multiple_of(PAGE);
        let base = NonNull::new(os::reserve(size)?)?;
        Some(Self {
            base,
            size,
            used: 0,
        })
    }

    /// Discards every block in the buffer.
    pub(super) fn reset(&mut self) {
        self.used = 0;
    }

    pub(super) fn used(&self) -> usize {
        self.used
    }

    /// The code so far and its address, for `YCODE_JIT_DUMP`.
    pub(super) fn contents(&self) -> (usize, &[u8]) {
        (self.base.as_ptr() as usize, unsafe {
            std::slice::from_raw_parts(self.base.as_ptr(), self.used)
        })
    }

    /// Copies `code` into the buffer and returns its executable address, or
    /// `None` when the buffer is full.
    pub(super) fn append(&mut self, code: &[u8]) -> Option<*const u8> {
        let start = self.used.next_multiple_of(16);
        let end = start.checked_add(code.len())?;
        if end > self.size {
            return None;
        }
        // Only whole pages change protection; earlier blocks on the first
        // page stay intact because they are copied back unchanged.
        let page_start = start / PAGE * PAGE;
        let page_end = end.next_multiple_of(PAGE);
        unsafe {
            let pages = self.base.as_ptr().add(page_start);
            os::make_writable(pages, page_end - page_start);
            let block = self.base.as_ptr().add(start);
            std::ptr::copy_nonoverlapping(code.as_ptr(), block, code.len());
            os::make_executable(pages, page_end - page_start, block, code.len());
        }
        self.used = end;
        Some(unsafe { self.base.as_ptr().add(start) })
    }
}

impl Drop for CodeBuffer {
    fn drop(&mut self) {
        unsafe { os::release(self.base.as_ptr(), self.size) };
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod os {
    unsafe extern "C" {
        fn sys_icache_invalidate(start: *mut libc::c_void, len: usize);
    }

    pub(super) fn reserve(size: usize) -> Option<*mut u8> {
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
                libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_JIT,
                -1,
                0,
            )
        };
        (ptr != libc::MAP_FAILED).then_some(ptr.cast())
    }

    pub(super) unsafe fn make_writable(_pages: *mut u8, _len: usize) {
        unsafe { libc::pthread_jit_write_protect_np(0) };
    }

    /// Only the new code needs its instruction cache lines invalidated;
    /// the rest of its pages did not change.
    pub(super) unsafe fn make_executable(_pages: *mut u8, _len: usize, code: *mut u8, size: usize) {
        unsafe {
            libc::pthread_jit_write_protect_np(1);
            sys_icache_invalidate(code.cast(), size);
        }
    }

    pub(super) unsafe fn release(base: *mut u8, size: usize) {
        unsafe { libc::munmap(base.cast(), size) };
    }
}

#[cfg(all(unix, not(all(target_os = "macos", target_arch = "aarch64"))))]
mod os {
    pub(super) fn reserve(size: usize) -> Option<*mut u8> {
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_READ | libc::PROT_EXEC,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            )
        };
        (ptr != libc::MAP_FAILED).then_some(ptr.cast())
    }

    pub(super) unsafe fn make_writable(pages: *mut u8, len: usize) {
        let result =
            unsafe { libc::mprotect(pages.cast(), len, libc::PROT_READ | libc::PROT_WRITE) };
        assert_eq!(result, 0, "mprotect failed on JIT code pages");
    }

    pub(super) unsafe fn make_executable(pages: *mut u8, len: usize, _code: *mut u8, _size: usize) {
        let result =
            unsafe { libc::mprotect(pages.cast(), len, libc::PROT_READ | libc::PROT_EXEC) };
        assert_eq!(result, 0, "mprotect failed on JIT code pages");
        // x86-64 keeps instruction fetch coherent with stores. Other
        // architectures would need an instruction cache flush here.
        #[cfg(not(target_arch = "x86_64"))]
        compile_error!("Flush the instruction cache for this architecture.");
    }

    pub(super) unsafe fn release(base: *mut u8, size: usize) {
        unsafe { libc::munmap(base.cast(), size) };
    }
}

#[cfg(windows)]
mod os {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // The buffer stays writable and executable: switching its protection
    // for every installed block took two system calls each, about 2% of a
    // Flutter app's startup on Windows.
    pub(super) fn reserve(size: usize) -> Option<*mut u8> {
        let ptr = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                size,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_EXECUTE_READWRITE,
            )
        };
        (!ptr.is_null()).then_some(ptr.cast())
    }

    pub(super) unsafe fn make_writable(_pages: *mut u8, _len: usize) {}

    pub(super) unsafe fn make_executable(_pages: *mut u8, _len: usize, code: *mut u8, size: usize) {
        unsafe {
            FlushInstructionCache(GetCurrentProcess(), code.cast(), size);
        }
    }

    pub(super) unsafe fn release(base: *mut u8, _size: usize) {
        unsafe { VirtualFree(base.cast(), 0, MEM_RELEASE) };
    }
}
