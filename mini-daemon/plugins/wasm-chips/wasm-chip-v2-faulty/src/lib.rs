#![no_std]

use wasm_chip_common::{alloc_bump, define_wasm_panic_handler};

const HEAP_CAP: usize = 256 * 1024;
static mut HEAP: [u8; HEAP_CAP] = [0; HEAP_CAP];
static mut HEAP_POS: usize = 0;

define_wasm_panic_handler!();

#[no_mangle]
pub extern "C" fn chip_abi_version() -> i32 {
    1
}

#[no_mangle]
pub extern "C" fn chip_alloc(len: i32) -> i32 {
    unsafe {
        alloc_bump(
            core::ptr::addr_of_mut!(HEAP) as usize,
            HEAP_CAP,
            &mut *core::ptr::addr_of_mut!(HEAP_POS),
            len,
        )
    }
}

#[no_mangle]
pub extern "C" fn chip_dealloc(_ptr: i32, _len: i32) {}

/// Intentionally faulty candidate returning `-5` to verify automatic LKG rollback.
#[no_mangle]
pub extern "C" fn chip_eval(
    _table_ptr: i32,
    _table_len: i32,
    _input_ptr: i32,
    _input_len: i32,
    _out_ptr: i32,
    _out_len: i32,
) -> i64 {
    -5
}
