//! Shared zero-import `#![no_std]` primitives for `mini-daemon` WASM operator chips.
#![no_std]

/// Fixed-capacity bump allocator returning an aligned offset pointer into `base..base+cap`.
///
/// # Safety
/// Caller guarantees exclusive single-threaded execution (standard WASM linear memory model)
/// and that `base..base+cap` is valid static storage.
pub fn alloc_bump(base: usize, cap: usize, pos: &mut usize, len: i32) -> i32 {
    if len <= 0 {
        return 0;
    }
    let size = len as usize;
    let align_mask = 7usize;
    let cur = (*pos + align_mask) & !align_mask;
    let next = match cur.checked_add(size) {
        Some(v) if v <= cap => v,
        _ => return 0,
    };
    *pos = next;
    (base + cur) as i32
}

/// Bounds-checked JSON byte writer over caller-provided WASM linear memory.
pub struct OutBuf {
    ptr: *mut u8,
    cap: usize,
    pos: usize,
    overflow: bool,
}

impl OutBuf {
    pub fn new(ptr: *mut u8, cap: usize) -> Self {
        Self {
            ptr,
            cap,
            pos: 0,
            overflow: false,
        }
    }

    pub fn push_byte(&mut self, b: u8) {
        if self.pos < self.cap {
            unsafe { *self.ptr.add(self.pos) = b };
            self.pos += 1;
        } else {
            self.overflow = true;
        }
    }

    pub fn push_bytes(&mut self, s: &[u8]) {
        for &b in s {
            self.push_byte(b);
        }
    }

    pub fn push_json_escaped(&mut self, s: &[u8]) {
        for &b in s {
            match b {
                b'"' => self.push_bytes(b"\\\""),
                b'\\' => self.push_bytes(b"\\\\"),
                b'\n' => self.push_bytes(b"\\n"),
                b'\r' => self.push_bytes(b"\\r"),
                b'\t' => self.push_bytes(b"\\t"),
                0..=0x1f => self.push_byte(b' '),
                _ => self.push_byte(b),
            }
        }
    }

    pub fn len(&self) -> usize {
        self.pos
    }

    pub fn overflowed(&self) -> bool {
        self.overflow
    }
}

/// Define a zero-import `no_std` WASM panic handler trapping via `unreachable`.
#[macro_export]
macro_rules! define_wasm_panic_handler {
    () => {
        #[panic_handler]
        fn panic(_info: &core::panic::PanicInfo) -> ! {
            #[cfg(target_arch = "wasm32")]
            core::arch::wasm32::unreachable();
            #[cfg(not(target_arch = "wasm32"))]
            loop {}
        }
    };
}
