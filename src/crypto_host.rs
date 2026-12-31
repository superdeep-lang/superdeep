//! Optional freestanding crypto object. No Rust allocator or unwinder.
#![no_std]
mod sha256;
use core::{ptr, slice};
use sha256::hash;

extern "C" {
    fn malloc(n: usize) -> *mut u8;
    #[cfg(target_os = "linux")]
    fn getrandom(p: *mut u8, n: usize, flags: u32) -> isize;
    #[cfg(target_os = "linux")]
    fn __errno_location() -> *mut i32;
    #[cfg(target_os = "macos")]
    fn getentropy(p: *mut u8, n: usize) -> i32;
}

fn mac(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut pad = [0u8; 64];
    if key.len() > 64 {
        pad[..32].copy_from_slice(&hash(None, key));
    } else {
        for (b, x) in pad.iter_mut().zip(key) {
            *b = *x;
        }
    }
    for b in &mut pad {
        *b ^= 0x36;
    }
    let inner = hash(Some(&pad), data);
    for b in &mut pad {
        *b ^= 0x36 ^ 0x5c;
    }
    hash(Some(&pad), &inner)
}

fn random(out: &mut [u8]) -> bool {
    for chunk in out.chunks_mut(256) {
        #[cfg(target_os = "linux")]
        unsafe {
            let mut done = 0;
            while done < chunk.len() {
                let rc = getrandom(chunk.as_mut_ptr().add(done), chunk.len() - done, 0);
                if rc < 0 && *__errno_location() == 4 {
                    continue;
                }
                if rc <= 0 {
                    return false;
                }
                done += rc as usize;
            }
        }
        #[cfg(target_os = "macos")]
        if unsafe { getentropy(chunk.as_mut_ptr(), chunk.len()) } != 0 {
            return false;
        }
    }
    true
}

// Empty SD strings may have null storage. The caller passes live slices.
unsafe fn bytes<'a>(p: *const u8, n: usize) -> &'a [u8] {
    if n == 0 {
        &[]
    } else {
        slice::from_raw_parts(p, n)
    }
}

#[no_mangle]
pub unsafe extern "C" fn sdc_crypto(
    op: i64,
    k: *const u8,
    m: usize,
    p: *const u8,
    n: usize,
    count: i64,
    size: *mut usize,
) -> *mut u8 {
    *size = 0;
    let len = match op {
        0 | 1 => 32,
        2 if (1..=16777216).contains(&count) => count as usize,
        _ => return ptr::null_mut(),
    };
    let dest = malloc(len);
    if dest.is_null() {
        return dest;
    }
    if op == 2 {
        // Initialize storage before creating a mutable slice.
        ptr::write_bytes(dest, 0, len);
        if !random(slice::from_raw_parts_mut(dest, len)) {
            extern "C" {
                fn free(p: *mut u8);
            }
            free(dest);
            return ptr::null_mut();
        }
    } else {
        let data = bytes(p, n);
        let digest = if op == 0 {
            hash(None, data)
        } else {
            mac(bytes(k, m), data)
        };
        ptr::copy_nonoverlapping(digest.as_ptr(), dest, 32);
    }
    *size = len;
    dest
}

// Volatile reads and an opaque accumulator prevent replacement by memcmp.
#[no_mangle]
pub unsafe extern "C" fn sdc_equal(a: *const u8, n: usize, b: *const u8, m: usize) -> bool {
    if n != m {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..n {
        diff |= ptr::read_volatile(a.add(i)) ^ ptr::read_volatile(b.add(i));
    }
    core::hint::black_box(diff) == 0
}
