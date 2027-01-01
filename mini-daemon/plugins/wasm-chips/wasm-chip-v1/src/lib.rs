#![no_std]

use core::slice;
use wasm_chip_common::{alloc_bump, define_wasm_panic_handler, OutBuf};

const HEAP_CAP: usize = 512 * 1024;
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

fn trim_ascii(mut bytes: &[u8]) -> &[u8] {
    while let Some((first, rest)) = bytes.split_first() {
        if matches!(*first, b' ' | b'\t' | b'\r' | b'\n') {
            bytes = rest;
        } else {
            break;
        }
    }
    while let Some((last, rest)) = bytes.split_last() {
        if matches!(*last, b' ' | b'\t' | b'\r' | b'\n') {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

fn find_table_value<'a>(table: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    let mut start = 0usize;
    while start <= table.len() {
        let mut end = start;
        while end < table.len() && table[end] != b'\n' {
            end += 1;
        }
        let line = trim_ascii(&table[start..end]);
        if !line.is_empty() && line[0] != b'#' {
            let mut eq = None;
            let mut i = 0;
            while i < line.len() {
                if line[i] == b'=' {
                    eq = Some(i);
                    break;
                }
                i += 1;
            }
            if let Some(pos) = eq {
                let k = trim_ascii(&line[..pos]);
                let v = trim_ascii(&line[pos + 1..]);
                if k == key {
                    return Some(v);
                }
            }
        }
        if end == table.len() {
            break;
        }
        start = end + 1;
    }
    None
}

#[no_mangle]
pub extern "C" fn chip_eval(
    table_ptr: i32,
    table_len: i32,
    input_ptr: i32,
    input_len: i32,
    out_ptr: i32,
    out_len: i32,
) -> i64 {
    if table_len < 0 || input_len < 0 || out_len <= 0 || out_ptr == 0 {
        return -1;
    }
    let table = if table_len == 0 || table_ptr == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(table_ptr as *const u8, table_len as usize) }
    };
    let input = if input_len == 0 || input_ptr == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(input_ptr as *const u8, input_len as usize) }
    };
    let key = trim_ascii(input);
    let matched = find_table_value(table, key);

    let mut out = OutBuf::new(out_ptr as *mut u8, out_len as usize);
    out.push_bytes(b"{\"ok\":true,\"chip\":\"wasm-chip-v1\",\"matched\":");
    if let Some(val) = matched {
        out.push_bytes(b"true,\"key\":\"");
        out.push_json_escaped(key);
        out.push_bytes(b"\",\"value\":\"");
        out.push_json_escaped(val);
        out.push_bytes(b"\"}");
    } else {
        out.push_bytes(b"false,\"key\":\"");
        out.push_json_escaped(key);
        out.push_bytes(b"\",\"value\":\"default\"}");
    }
    if out.overflowed() {
        return -2;
    }
    out.len() as i64
}
