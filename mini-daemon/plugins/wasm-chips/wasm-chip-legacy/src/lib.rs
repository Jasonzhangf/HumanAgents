#![no_std]

use core::slice;
use wasm_chip_common::{alloc_bump, define_wasm_panic_handler, OutBuf};

const HEAP_CAP: usize = 256 * 1024;
static mut HEAP: [u8; HEAP_CAP] = [0; HEAP_CAP];
static mut HEAP_POS: usize = 0;

define_wasm_panic_handler!();

#[no_mangle]
pub extern "C" fn ha_alloc(len: i32) -> i32 {
    unsafe {
        alloc_bump(
            core::ptr::addr_of_mut!(HEAP) as usize,
            HEAP_CAP,
            &mut *core::ptr::addr_of_mut!(HEAP_POS),
            len,
        )
    }
}

/// Legacy HumanAgent ABI: returns `((out_ptr as u64) << 32) | (out_len as u64)` as `i64`.
#[no_mangle]
pub extern "C" fn ha_eval(ptr: i32, len: i32) -> i64 {
    if len < 0 {
        return -1;
    }
    let input = if len == 0 || ptr == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(ptr as *const u8, len as usize) }
    };
    let cap = (input.len() * 2).saturating_add(64) as i32;
    let out_ptr = ha_alloc(cap);
    if out_ptr == 0 {
        return -2;
    }
    let mut out = OutBuf::new(out_ptr as *mut u8, cap as usize);
    out.push_bytes(b"{\"ok\":true,\"abi\":\"legacy_ha_v0\",\"echo\":\"");
    out.push_json_escaped(input);
    out.push_bytes(b"\"}");
    if out.overflowed() {
        return -3;
    }
    (((out_ptr as u32 as u64) << 32) | (out.len() as u32 as u64)) as i64
}
