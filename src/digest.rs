//! SHA-256 for content identifiers, using the parameters in FIPS 180-4.
//! Inputs are complete, bounded byte strings. This does not sign or authenticate data.

#[path = "sha256.rs"]
mod sha256;
pub fn sha256(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(64);
    for x in content(bytes) {
        const DIGITS: &[u8] = b"0123456789abcdef";
        hex.push(DIGITS[(x >> 4) as usize] as char);
        hex.push(DIGITS[(x & 15) as usize] as char);
    }
    hex
}

#[test]
fn sha256_known_answers() {
    assert_eq!(
        sha256(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256(&vec![b'a'; 1_000_000]),
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
    );
}
#[test]
fn content_backends_agree() {
    let blob: Vec<_> = (0..65538).map(|i| (i * 37) as u8).collect();
    for n in [55, 64, 127, 128, 129, 2047, 2048, 2049, 65537] {
        let bytes = &blob[1..=n];
        assert_eq!(content(bytes), sha256::hash(None, bytes));
    }
}
// Large source/IR inputs dominate warm checks. Use the OS implementation
// when available and retain the same portable digest on minimal hosts.
fn content(bytes: &[u8]) -> [u8; 32] {
    if bytes.len() >= 128 {
        let mut out = [0u8; 32];
        #[cfg(target_os = "linux")]
        {
            use std::{
                ffi::{c_char, c_void},
                sync::OnceLock,
            };
            type Hash = unsafe extern "C" fn(*const u8, usize, *mut u8) -> *mut u8;
            static FAST: OnceLock<Option<Hash>> = OnceLock::new();
            #[link(name = "dl")]
            unsafe extern "C" {
                fn dlopen(name: *const c_char, flags: i32) -> *mut c_void;
                fn dlsym(lib: *mut c_void, name: *const c_char) -> *mut c_void;
            }
            // The optional libnettle.so.8 descriptor avoids the OpenSSL
            // provider startup cost in short-lived compiler invocations.
            type Init = unsafe extern "C" fn(*mut c_void);
            type Update = unsafe extern "C" fn(*mut c_void, usize, *const u8);
            type Finish = unsafe extern "C" fn(*mut c_void, usize, *mut u8);
            #[repr(C)]
            struct Descriptor {
                name: *const c_char,
                context: u32,
                digest: u32,
                block: u32,
                init: Option<Init>,
                update: Option<Update>,
                finish: Option<Finish>,
            }
            static NETTLE: OnceLock<Option<(Init, Update, Finish)>> = OnceLock::new();
            // SAFETY: nettle-meta.h exports the immutable nettle_hash
            // descriptor as data. Retain the library and copy only the
            // callbacks. Each invocation uses a fresh aligned context.
            if let Some((init, update, finish)) = NETTLE.get_or_init(|| unsafe {
                let lib = dlopen(c"libnettle.so.8".as_ptr(), 2);
                if lib.is_null() {
                    return None;
                }
                let h = dlsym(lib, c"nettle_sha256".as_ptr())
                    .cast::<Descriptor>()
                    .as_ref()?;
                if h.digest != 32 || h.block != 64 || !(1..=256).contains(&h.context) {
                    return None;
                }
                Some((h.init?, h.update?, h.finish?))
            }) {
                let mut storage = [0u128; 16];
                let ctx = storage.as_mut_ptr().cast();
                unsafe {
                    init(ctx);
                    update(ctx, bytes.len(), bytes.as_ptr());
                    finish(ctx, out.len(), out.as_mut_ptr());
                }
                return out;
            }
            if bytes.len() < 2048 {
                return sha256::hash(None, bytes);
            }
            // SAFETY: keep the provider loaded for the process lifetime.
            // SHA256 reads len bytes and writes exactly 32 into caller storage.
            if let Some(hash) = FAST.get_or_init(|| unsafe {
                let lib = dlopen(c"libcrypto.so.3".as_ptr(), 2);
                if lib.is_null() {
                    return None;
                }
                let p = dlsym(lib, c"SHA256".as_ptr());
                if p.is_null() {
                    None
                } else {
                    Some(std::mem::transmute::<*mut c_void, Hash>(p))
                }
            }) {
                if !unsafe { hash(bytes.as_ptr(), bytes.len(), out.as_mut_ptr()) }.is_null() {
                    return out;
                }
            }
        }
        #[cfg(target_os = "macos")]
        if let Ok(n) = u32::try_from(bytes.len()) {
            unsafe extern "C" {
                fn CC_SHA256(data: *const u8, len: u32, digest: *mut u8) -> *mut u8;
            }
            // SAFETY: CC_LONG length is representable and out is 32 bytes.
            if !unsafe { CC_SHA256(bytes.as_ptr(), n, out.as_mut_ptr()) }.is_null() {
                return out;
            }
        }
    }
    sha256::hash(None, bytes)
}
