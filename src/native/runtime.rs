//! Development allocations live on the process list or a private reactor heap.
//! Loop safe points reclaim unreachable allocations without moving survivors.
#![no_std]
use core::ptr::{copy_nonoverlapping, null_mut};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

extern "C" {
    fn calloc(n: usize, s: usize) -> *mut usize;
    fn free(p: *mut usize);
    fn atexit(f: unsafe extern "C" fn()) -> i32;
    fn exit(n: i32) -> !;
    fn write(fd: i32, p: *const u8, n: usize) -> isize;
    fn memchr(b: *const u8, c: i32, n: usize) -> *const u8;
    fn strlen(s: *const u8) -> usize;
    fn open(path: *const u8, flags: i32, ...) -> i32;
    fn read(fd: i32, b: *mut u8, n: usize) -> isize;
    fn pread(fd: i32, b: *mut u8, n: usize, offset: i64) -> isize;
    fn close(fd: i32) -> i32;
    #[cfg(target_os = "macos")]
    fn __error() -> *mut i32;
    #[cfg(not(target_os = "macos"))]
    fn __errno_location() -> *mut i32;
    fn atoi(s: *const u8) -> i32;
    fn memcmp(a: *const u8, b: *const u8, n: usize) -> i32;
}
// Only the intrusive list and accounting are shared. Collection runs
// exclusively at entry safe points, after scoped workers have joined.
static LINKING: AtomicBool = AtomicBool::new(false);
fn acquire() {
    while LINKING.swap(true, Ordering::Acquire) {
        core::hint::spin_loop();
    }
}
// Matches the private Heap in tasks.c. Accounting is local to the list.
// Only the global list can be linked from multiple OS threads.
#[repr(C)]
pub struct Heap {
    head: *mut usize,
    count: usize,
    words: usize,
    next: usize,
    shared: usize,
}
const INTERVAL: usize = 1024 * 1024;
static mut GLOBAL: Heap = Heap {
    head: null_mut(),
    count: 0,
    words: 0,
    next: INTERVAL,
    shared: 0,
};
static mut TEST: bool = false;
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
#[no_mangle]
pub extern "C" fn sd_workers_enter() {
    ACTIVE.fetch_add(1, Ordering::SeqCst);
}
#[no_mangle]
pub extern "C" fn sd_workers_leave() {
    ACTIVE.fetch_sub(1, Ordering::SeqCst);
}
unsafe extern "C" fn cleanup() {
    // On a fatal worker exit another thread may still hold arena pointers.
    if ACTIVE.load(Ordering::SeqCst) != 0 {
        return;
    }
    acquire();
    sd_arena_end(GLOBAL.head);
    GLOBAL.head = null_mut();
    LINKING.store(false, Ordering::Release);
}
#[no_mangle]
pub unsafe extern "C" fn sd_init(
    argc: i32,
    argv: *const *const u8,
    tests: usize,
    entry: usize,
) -> i64 {
    if atexit(cleanup) != 0 {
        exit(1)
    }
    ENTRY = entry;
    TEST = tests != 0;
    if !TEST {
        COUNT = argc.saturating_sub(1).max(0) as usize;
        if COUNT != 0 {
            ARGS = alloc(COUNT);
            for i in 0..COUNT {
                let b = *argv.add(i + 1);
                *ARGS.add(i) = bytes(b, strlen(b)) as usize;
            }
        }
        0
    } else if argc < 2 {
        -1
    } else {
        atoi(*argv.add(1)) as i64
    }
}
unsafe fn out(fd: i32, mut p: *const u8, mut n: usize) {
    while n != 0 {
        let k = write(fd, p, n);
        if k <= 0 {
            exit(1)
        }
        n -= k as usize;
        p = p.add(k as usize)
    }
}
unsafe fn die(p: *const u8, n: usize) -> ! {
    out(2, p, n);
    if TEST {
        out(2, n.to_le_bytes().as_ptr(), 8)
    } else {
        out(2, b"\n".as_ptr(), 1)
    }
    exit(1)
}
unsafe fn fail(b: &[u8]) -> ! {
    die(b.as_ptr(), b.len())
}
#[no_mangle]
pub unsafe extern "C" fn sd_fail(p: *const usize) -> ! {
    die(p.add(1).cast(), *p)
}
#[no_mangle]
pub unsafe extern "C" fn sd_text(p: *const usize) {
    out(1, p.add(1).cast(), *p)
}
#[no_mangle]
pub unsafe extern "C" fn sd_bool(n: usize) {
    let b: &[u8] = if n == 0 { b"false" } else { b"true" };
    out(1, b.as_ptr(), b.len())
}
#[no_mangle]
pub unsafe extern "C" fn sd_number(n: i64) {
    decimal(n, false);
}
#[no_mangle]
pub unsafe extern "C" fn sd_decimal(n: i64) -> *mut usize {
    decimal(n, true)
}
unsafe fn decimal(n: i64, owned: bool) -> *mut usize {
    let mut b = [0u8; 24];
    let end = b.as_mut_ptr().add(24);
    let mut p = end;
    let mut k = n.unsigned_abs();
    loop {
        p = p.sub(1);
        *p = b'0' + (k % 10) as u8;
        k /= 10;
        if k == 0 {
            break;
        }
    }
    if n < 0 {
        p = p.sub(1);
        *p = b'-'
    }
    let len = end as usize - p as usize;
    if owned {
        bytes(p, len)
    } else {
        out(1, p, len);
        null_mut()
    }
}
#[no_mangle]
pub unsafe extern "C" fn sd_space() {
    out(1, b" ".as_ptr(), 1)
}
#[no_mangle]
pub unsafe extern "C" fn sd_line() {
    out(1, b"\n".as_ptr(), 1)
}
#[no_mangle]
pub unsafe extern "C" fn sd_compare(a: *const usize, b: *const usize) -> i64 {
    let k = memcmp(a.add(1).cast(), b.add(1).cast(), (*a).min(*b));
    if k == 0 {
        (*a as i64).wrapping_sub(*b as i64)
    } else {
        k as i64
    }
}
#[no_mangle]
pub unsafe extern "C" fn sd_math(a: i64, b: i64, op: usize) -> i64 {
    if op < 2 {
        if b == 0 || (b == -1 && a == i64::MIN) {
            fail(b"division by zero or integer overflow")
        }
        if op == 0 {
            a / b
        } else {
            a % b
        }
    } else {
        if b as usize >= 64 {
            fail(b"shift distance outside 0..63")
        }
        if op == 2 {
            a << b
        } else {
            a >> b
        }
    }
}
#[no_mangle]
pub extern "C" fn sd_mix(x: u64) -> u64 {
    let c = (x ^ (x >> 32)).wrapping_mul(11400714819323198485);
    c ^ (c >> 32)
}
#[no_mangle]
pub unsafe extern "C" fn sd_hash(p: *const usize) -> u64 {
    let mut n = *p;
    let mut h = n as u64 ^ 1469598103934665603;
    let mut b = p.add(1).cast::<u8>();
    while n >= 8 {
        h = sd_mix(h ^ b.cast::<u64>().read_unaligned());
        n -= 8;
        b = b.add(8)
    }
    while n > 0 {
        h = (h ^ *b as u64).wrapping_mul(1099511628211);
        n -= 1;
        b = b.add(1)
    }
    sd_mix(h)
}
type Local = unsafe extern "C" fn() -> *mut Heap;
// Installed before the root reactor starts any worker threads.
static mut LOCAL: Option<Local> = None;
#[no_mangle]
pub unsafe extern "C" fn sd_task_allocator(local: Option<Local>) {
    LOCAL = local;
}
// A synchronous parallel callback may create references through the
// process heap on a sibling thread. A local trace cannot follow them.
#[no_mangle]
pub unsafe extern "C" fn sd_parallel_enter() {
    if let Some(local) = LOCAL {
        let heap = local();
        if !heap.is_null() {
            (*heap).shared = 1;
        }
    }
    sd_workers_enter();
}
unsafe fn alloc(n: usize) -> *mut usize {
    if n > isize::MAX as usize / 8 - 2 {
        fail(b"allocation failed")
    }
    let p = calloc(n + 2, 8);
    if p.is_null() {
        fail(b"allocation failed")
    }
    if let Some(local) = LOCAL {
        let heap = local();
        if !heap.is_null() {
            link(&mut *heap, p, n);
            return p.add(2);
        }
    }
    acquire();
    link(&mut *core::ptr::addr_of_mut!(GLOBAL), p, n);
    LINKING.store(false, Ordering::Release);
    p.add(2)
}

// Ordinary values are scalars or allocation bases. In particular a Words
// descriptor either owns inline fields (scanned with it) or points to a
// separately allocated backing array. Only transient inout operands hold
// interior addresses. Never run this while such operands can be live.
static mut ENTRY: usize = 0;
unsafe fn link(heap: &mut Heap, p: *mut usize, n: usize) {
    *p = heap.head as usize;
    heap.head = p;
    *p.add(1) = n;
    heap.count += 1;
    heap.words += n + 2;
}

unsafe fn bucket(table: *mut usize, mask: usize, key: usize) -> *mut usize {
    let mut i = ((key >> 4).wrapping_mul(0x9e3779b97f4a7c15) >> 16) & mask;
    loop {
        let slot = table.add(i);
        if *slot == 0 || *slot == key {
            return slot;
        }
        i = (i + 1) & mask;
    }
}

#[no_mangle]
pub unsafe extern "C" fn sd_collect(roots: *const usize, count: usize, frame: usize) {
    // Recursive calls of main and test runners do not own the entry frame.
    if TEST
        || roots as usize + frame * 8 != ENTRY
        || ACTIVE.load(Ordering::SeqCst) != 0
        || GLOBAL.words < GLOBAL.next
    {
        return;
    }
    sweep(
        &mut *core::ptr::addr_of_mut!(GLOBAL),
        roots,
        count,
        INTERVAL,
    );
}

// A service worker only sweeps its private allocations at a statement
// boundary with no children. Other event loops may run concurrently.
#[no_mangle]
pub unsafe extern "C" fn sd_sweep_worker(heap: &mut Heap, roots: *const usize, count: usize) {
    const BUDGET: usize = 8192; // 64 KiB plus headroom for surviving data
    if heap.shared == 0 && heap.words >= heap.next.max(BUDGET) {
        sweep(heap, roots, count, BUDGET)
    }
}

unsafe fn sweep(heap: &mut Heap, roots: *const usize, count: usize, interval: usize) {
    let cap = (heap.count * 2).next_power_of_two();
    let table = calloc(cap + heap.count, 8);
    if table.is_null() {
        return;
    }
    let queue = table.add(cap);
    let mut p = heap.head;
    while !p.is_null() {
        let key = p.add(2) as usize;
        *bucket(table, cap - 1, key) = key;
        p = *p as *mut usize;
    }
    // No candidate is dereferenced unless it is an actual allocation.
    // The high bit of the word count is available as a temporary mark.
    const MARK: usize = 1 << 63;
    let mark = |key: usize, end: &mut usize| {
        if key == 0 || *bucket(table, cap - 1, key) == 0 {
            return;
        }
        let size = (key as *mut usize).sub(1);
        if *size & MARK == 0 {
            *size |= MARK;
            *queue.add(*end) = key;
            *end += 1;
        }
    };
    let mut end = 0;
    mark(ARGS as usize, &mut end);
    for i in 0..count {
        mark(*roots.add(i), &mut end);
    }
    while end != 0 {
        end -= 1;
        let data = *queue.add(end) as *mut usize;
        for i in 0..(*data.sub(1) & !MARK) {
            mark(*data.add(i), &mut end);
        }
    }
    free(table);
    let mut kept = null_mut();
    while !heap.head.is_null() {
        let old = heap.head;
        heap.head = *old as *mut usize;
        let size = old.add(1);
        if *size & MARK == 0 {
            heap.words -= *size + 2;
            heap.count -= 1;
            free(old);
        } else {
            *size &= !MARK;
            *old = kept as usize;
            kept = old;
        }
    }
    heap.head = kept;
    heap.next = heap.words + interval.max(heap.words);
}
#[repr(C)]
pub struct Words {
    len: usize,
    cap: usize,
    ptr: *mut usize,
}
#[no_mangle]
pub unsafe extern "C" fn sd_words(n: usize) -> *mut Words {
    let p = alloc(3 + n).cast::<Words>();
    p.write(Words {
        len: n,
        cap: n,
        ptr: p.add(1).cast(),
    });
    p
}
#[no_mangle]
pub unsafe extern "C" fn sd_field(p: *mut Words, i: usize) -> *mut usize {
    (*p).ptr.add(i)
}
#[no_mangle]
pub unsafe extern "C" fn sd_index(p: *mut Words, i: usize) -> *mut usize {
    if i >= (*p).len {
        fail(b"index out of bounds")
    }
    sd_field(p, i)
}
#[no_mangle]
pub unsafe extern "C" fn sd_char(p: *const usize, i: usize) -> usize {
    if i >= *p {
        fail(b"index out of bounds")
    }
    sd_byte(p, i)
}
#[no_mangle]
pub unsafe extern "C" fn sd_byte(p: *const usize, i: usize) -> usize {
    *p.add(1).cast::<u8>().add(i) as usize
}
#[no_mangle]
pub unsafe extern "C" fn sd_push(slot: *mut *mut Words, v: usize) {
    let p = &mut **slot;
    if p.len == p.cap {
        p.cap = p.len * 2 + 4;
        let next = alloc(p.cap);
        copy_nonoverlapping(p.ptr, next, p.len);
        p.ptr = next;
    }
    *p.ptr.add(p.len) = v;
    p.len += 1
}
#[no_mangle]
pub unsafe extern "C" fn sd_replace(slot: *mut *mut Words, i: usize, v: usize) -> usize {
    sd_index(*slot, i).replace(v)
}

#[no_mangle]
pub unsafe extern "C" fn sd_detach(slot: *mut *mut Words) -> *mut Words {
    let old = *slot;
    let p = sd_words((*old).len);
    copy_nonoverlapping((*old).ptr, (*p).ptr, (*p).len);
    *slot = p;
    p
}

// Immutable byte strings use an aligned length followed by inline bytes.
// Copy process inputs once so repeated lookups do not grow the arena.
static mut ARGS: *mut usize = null_mut();
static mut COUNT: usize = 0;
unsafe fn string(n: usize) -> *mut usize {
    if n > isize::MAX as usize {
        fail(b"invalid allocation size")
    }
    let p = alloc(1 + n.div_ceil(8));
    *p = n;
    p
}
unsafe fn bytes(b: *const u8, n: usize) -> *mut usize {
    let p = string(n);
    copy_nonoverlapping(b, p.add(1).cast(), n);
    p
}
#[no_mangle]
pub unsafe extern "C" fn sd_arg_count() -> usize {
    COUNT
}
#[no_mangle]
pub unsafe extern "C" fn sd_arg(i: usize) -> usize {
    if i >= COUNT {
        fail(b"argument index out of bounds")
    }
    *ARGS.add(i)
}
#[no_mangle]
pub unsafe extern "C" fn sd_concat(a: *const usize, b: *const usize) -> *mut usize {
    let p = string(*a + *b);
    let dst = p.add(1).cast::<u8>();
    copy_nonoverlapping(a.add(1).cast(), dst, *a);
    copy_nonoverlapping(b.add(1).cast(), dst.add(*a), *b);
    p
}
#[no_mangle]
pub unsafe extern "C" fn sd_read(fd: usize) -> *mut usize {
    if fd > i32::MAX as usize {
        fail(b"I/O error")
    }
    let mut cap = 8192;
    let mut p = string(cap);
    let mut n = 0;
    loop {
        if n == cap {
            cap *= 2;
            let next = string(cap);
            copy_nonoverlapping(p.add(1), next.add(1), n / 8);
            p = next;
        }
        let k = read(fd as i32, p.add(1).cast::<u8>().add(n), cap - n);
        if k == 0 {
            *p = n;
            return p;
        }
        if k < 0 {
            if interrupted() {
                continue;
            }
            fail(b"I/O error")
        }
        n += k as usize;
    }
}
#[no_mangle]
pub unsafe extern "C" fn sd_open(path: *const usize) -> i64 {
    let n = *path;
    let b = path.add(1).cast::<u8>();
    if !memchr(b, 0, n).is_null() {
        fail(b"NUL in file path")
    }
    let name = alloc(1 + n / 8).cast::<u8>();
    copy_nonoverlapping(b, name, n);
    loop {
        let fd = open(name, 0);
        if fd >= 0 || !interrupted() {
            return fd as i64;
        }
    }
}
#[no_mangle]
pub unsafe extern "C" fn sd_close(fd: usize) {
    if fd > i32::MAX as usize {
        fail(b"I/O error")
    }
    if close(fd as i32) != 0 {
        fail(b"close failed")
    }
}
unsafe fn interrupted() -> bool {
    #[cfg(target_os = "macos")]
    {
        *__error() == 4
    }
    #[cfg(not(target_os = "macos"))]
    {
        *__errno_location() == 4
    }
}

#[no_mangle]
pub unsafe extern "C" fn sd_find(s: *const usize, c: usize, from: usize) -> i64 {
    if c >= 256 || from > *s {
        return -1;
    }
    let base = s.add(1).cast::<u8>();
    let found = memchr(base.add(from), c as i32, *s - from);
    if found.is_null() {
        -1
    } else {
        found.offset_from(base) as i64
    }
}
#[no_mangle]
pub unsafe extern "C" fn sd_reserve(slot: *mut *mut Words, n: usize) {
    if n > isize::MAX as usize / 8 {
        fail(b"invalid allocation size")
    }
    let p = &mut **slot;
    if n > p.cap {
        let next = alloc(n);
        copy_nonoverlapping(p.ptr, next, p.len);
        p.ptr = next;
        p.cap = n;
    }
}

#[no_mangle]
pub unsafe extern "C" fn sd_slice(s: *const usize, lo: usize, hi: usize) -> *mut usize {
    if lo > hi || hi > *s {
        fail(b"slice out of bounds")
    }
    bytes(s.add(1).cast::<u8>().add(lo), hi - lo)
}
#[no_mangle]
pub unsafe extern "C" fn sd_find_from(s: *const usize, needle: *const usize, mut i: usize) -> i64 {
    if i > *s || *needle > *s - i {
        return -1;
    }
    if *needle == 0 {
        return i as i64;
    }
    let a = s.add(1).cast::<u8>();
    let b = needle.add(1).cast::<u8>();
    let last = *s - *needle;
    while i <= last {
        let p = memchr(a.add(i), *b as i32, last - i + 1);
        if p.is_null() {
            break;
        }
        i = p.offset_from(a) as usize;
        if memcmp(p, b, *needle) == 0 {
            return i as i64;
        }
        i += 1;
    }
    -1
}
#[no_mangle]
pub unsafe extern "C" fn sd_fill(n: usize, value: usize) -> *mut Words {
    if n > isize::MAX as usize / 8 - 4 {
        fail(b"invalid allocation size")
    }
    let p = sd_words(n);
    if value != 0 {
        for i in 0..n {
            *(*p).ptr.add(i) = value;
        }
    }
    p
}
#[no_mangle]
pub unsafe extern "C" fn sd_extend(slot: *mut *mut Words, text: *const usize) {
    let n = (*(*slot)).len;
    if *text > isize::MAX as usize / 8 - n {
        fail(b"invalid allocation size")
    }
    let total = n + *text;
    if total > (*(*slot)).cap {
        sd_reserve(slot, total.max(n * 2 + 4))
    }
    for i in 0..*text {
        *(*(*slot)).ptr.add(n + i) = sd_byte(text, i);
    }
    (*(*slot)).len = total;
}
#[no_mangle]
pub unsafe extern "C" fn sd_bytes(vec: *const Words) -> *mut usize {
    let p = string((*vec).len);
    let dst = p.add(1).cast::<u8>();
    for i in 0..(*vec).len {
        *dst.add(i) = *(*vec).ptr.add(i) as u8
    }
    p
}
#[no_mangle]
pub unsafe extern "C" fn sd_write(fd: usize, s: *const usize) {
    if fd > i32::MAX as usize {
        fail(b"I/O error")
    }
    let mut at = 0;
    while at < *s {
        let n = write(
            fd as i32,
            s.add(1).cast::<u8>().add(at),
            (*s - at).min(1048576),
        );
        if n < 0 && interrupted() {
            continue;
        }
        if n <= 0 {
            fail(b"I/O error")
        }
        at += n as usize;
    }
}
#[no_mangle]
pub unsafe extern "C" fn sd_narrow(x: u64, bits: u64) -> u64 {
    x & (u64::MAX >> (64 - bits))
}
#[no_mangle]
pub unsafe extern "C" fn sd_unsigned(x: u64, y: u64, action: usize, bits: u64) -> u64 {
    if action < 2 {
        let Some(divisor) = core::num::NonZeroU64::new(y) else {
            fail(b"division by zero or integer overflow")
        };
        return if action == 0 {
            x / divisor
        } else {
            x % divisor
        };
    }
    if matches!(action, 2 | 3) && y >= bits {
        fail(match bits {
            8 => b"shift distance outside 0..7",
            16 => b"shift distance outside 0..15",
            32 => b"shift distance outside 0..31",
            _ => b"shift distance outside 0..63",
        })
    }
    match action {
        2 => x << y,
        3 => x >> y,
        4 => (x < y) as u64,
        5 => (x <= y) as u64,
        6 => (x > y) as u64,
        _ => (x >= y) as u64,
    }
}
#[no_mangle]
pub unsafe extern "C" fn sd_uint(x: u64) {
    let p = sd_udecimal(x);
    sd_text(p)
}
#[no_mangle]
pub unsafe extern "C" fn sd_udecimal(mut x: u64) -> *mut usize {
    let mut digits = [0u8; 20];
    let mut start = 20;
    loop {
        start -= 1;
        *digits.as_mut_ptr().add(start) = b'0' + (x % 10) as u8;
        x /= 10;
        if x == 0 {
            break;
        }
    }
    bytes(digits.as_ptr().add(start), 20 - start)
}

#[no_mangle]
pub unsafe extern "C" fn sd_chunk(fd: usize, size: usize) -> *mut Words {
    if fd > i32::MAX as usize {
        fail(b"I/O error")
    }
    if size == 0 || size > isize::MAX as usize {
        fail(b"invalid allocation size")
    }
    let data = string(size);
    loop {
        let n = read(fd as i32, data.add(1).cast(), size);
        if n < 0 && interrupted() {
            continue;
        }
        return chunk_result(data, n);
    }
}

#[no_mangle]
pub unsafe extern "C" fn sd_io_error() -> ! {
    fail(b"I/O error")
}

#[no_mangle]
pub unsafe extern "C" fn sd_copy_bytes(s: *const u8, n: usize) -> *mut usize {
    bytes(s, n)
}

#[no_mangle]
pub unsafe extern "C" fn sd_read_at(fd: usize, offset: usize, size: usize) -> *mut Words {
    if fd > i32::MAX as usize {
        sd_io_error()
    }
    if size == 0 || size > isize::MAX as usize || offset > isize::MAX as usize - size {
        fail(b"invalid allocation size")
    }
    let data = string(size);
    let mut i = 0;
    while i < size {
        let n = pread(
            fd as i32,
            data.add(1).cast::<u8>().add(i),
            size - i,
            (offset + i) as i64,
        );
        if n < 0 && interrupted() {
            continue;
        }
        if n < 0 {
            return chunk_result(data, -1);
        }
        if n == 0 {
            break;
        }
        i += n as usize;
    }
    chunk_result(data, i as isize)
}

unsafe fn chunk_result(data: *mut usize, n: isize) -> *mut Words {
    // Option[str] uses the ordinary discriminant and payload in the
    // direct backend. EOF is Some(""), a failed read is None.
    let result = sd_words(2);
    *sd_field(result, 0) = (n >= 0) as usize;
    if n >= 0 {
        *data = n as usize;
        *sd_field(result, 1) = data as usize;
    }
    result
}
#[no_mangle]
pub unsafe extern "C" fn sd_os_close(fd: usize) -> i64 {
    if fd > i32::MAX as usize {
        return -1;
    }
    close(fd as i32) as i64
}

#[no_mangle]
pub unsafe extern "C" fn sd_resize(slot: *mut *mut Words, want: usize) {
    sd_reserve(slot, want);
    let p = &mut **slot;
    for i in p.len..want {
        *p.ptr.add(i) = 0;
    }
    p.len = want;
}

// Same incremental IEEE checksum for inline byte strings and word-backed
// byte buffers. This development path favors small code over table speed.
#[no_mangle]
pub unsafe extern "C" fn sd_crc(
    seed: u32,
    data: *const usize,
    lo: usize,
    hi: usize,
    text: usize,
) -> usize {
    if lo > hi || hi > *data {
        fail(b"invalid CRC32 range");
    }
    let mut crc = !seed;
    for i in lo..hi {
        let b = if text != 0 {
            sd_byte(data, i)
        } else {
            *(*data.cast::<Words>()).ptr.add(i)
        };
        crc ^= b as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ ((crc & 1).wrapping_neg() & 0xedb88320);
        }
    }
    !crc as usize
}

#[no_mangle]
pub unsafe extern "C" fn sd_load_le64(s: *const usize, offset: usize) -> u64 {
    if offset > *s || *s - offset < 8 {
        fail(b"invalid allocation size")
    }
    u64::from_le(
        s.add(1)
            .cast::<u8>()
            .add(offset)
            .cast::<u64>()
            .read_unaligned(),
    )
}

#[no_mangle]
pub extern "C" fn sd_float_binary(a: u64, b: u64, op: usize) -> u64 {
    let x = f64::from_bits(a);
    let y = f64::from_bits(b);
    match op {
        0 => (x + y).to_bits(),
        1 => (x - y).to_bits(),
        2 => (x * y).to_bits(),
        3 => (x / y).to_bits(),
        4 => (x == y) as u64,
        5 => (x != y) as u64,
        6 => (x < y) as u64,
        7 => (x <= y) as u64,
        8 => (x > y) as u64,
        _ => (x >= y) as u64,
    }
}
#[no_mangle]
pub extern "C" fn sd_from_int(n: i64) -> u64 {
    (n as f64).to_bits()
}
#[no_mangle]
pub extern "C" fn sd_from_uint(n: u64) -> u64 {
    (n as f64).to_bits()
}
#[no_mangle]
pub unsafe extern "C" fn sd_to_int(raw: u64) -> i64 {
    let x = f64::from_bits(raw);
    if !(i64::MIN as f64..-(i64::MIN as f64)).contains(&x) {
        fail(b"float outside integer range")
    }
    x as i64
}

#[no_mangle]
pub unsafe extern "C" fn sd_copy_match(
    slot: *mut *mut Words,
    first: usize,
    end: usize,
    distance: usize,
) {
    let p = *slot;
    if distance == 0 || distance > first || first > end || end > (*p).len {
        fail(b"invalid match range")
    }
    // Back-references can overlap and consume bytes written in this loop.
    for i in first..end {
        *(*p).ptr.add(i) = *(*p).ptr.add(i - distance);
    }
}

#[no_mangle]
pub unsafe extern "C" fn sd_find_pairs(
    s: *const usize,
    from: usize,
    a: usize,
    b: usize,
    c: usize,
    d: usize,
) -> i64 {
    if (a | b | c | d) >= 256 {
        return -1;
    }
    for i in from..(*s).saturating_sub(1) {
        let x = sd_byte(s, i);
        if (x == a && sd_byte(s, i + 1) == b) || (x == c && sd_byte(s, i + 1) == d) {
            return i as i64;
        }
    }
    -1
}
#[no_mangle]
pub unsafe extern "C" fn sd_find_ranges(
    s: *const usize,
    from: usize,
    a: usize,
    b: usize,
    c: usize,
    d: usize,
) -> i64 {
    if a > b || c > d || (b | d) >= 256 {
        return -1;
    }
    for i in from..*s {
        let x = sd_byte(s, i);
        if (a..=b).contains(&x) || (c..=d).contains(&x) {
            return i as i64;
        }
    }
    -1
}

#[no_mangle]
pub unsafe extern "C" fn sd_columns(n: usize) -> *mut Words {
    let p = sd_words(n);
    for i in 0..n {
        *sd_field(p, i) = sd_words(0) as usize
    }
    p
}
#[no_mangle]
pub unsafe extern "C" fn sd_rows(p: *mut Words) -> usize {
    (*(*sd_index(p, 0) as *mut Words)).len
}
#[no_mangle]
pub unsafe extern "C" fn sd_append_row(slot: *mut *mut Words, row: *mut Words) {
    let p = *slot;
    for i in 0..(*p).len {
        sd_push(sd_field(p, i).cast(), *sd_index(row, i));
    }
}
#[no_mangle]
pub unsafe extern "C" fn sd_row(p: *mut Words, j: usize) -> *mut Words {
    let row = sd_words((*p).len);
    for i in 0..(*p).len {
        *sd_field(row, i) = *sd_index(*sd_field(p, i) as *mut Words, j);
    }
    row
}

// Only lexically borrowed buffers use this chain. Their element values
// follow normal arena ownership, so copying an element out is safe.
#[no_mangle]
pub unsafe extern "C" fn sd_arena_fill(
    head: *mut *mut usize,
    n: usize,
    value: usize,
) -> *mut Words {
    if n > isize::MAX as usize / 8 - 4 {
        fail(b"invalid allocation size")
    }
    let node = calloc(n + 4, 8);
    if node.is_null() {
        fail(b"allocation failed")
    }
    *node = *head as usize;
    *head = node;
    let p = node.add(1).cast::<Words>();
    p.write(Words {
        len: n,
        cap: n,
        ptr: node.add(4),
    });
    if value != 0 {
        for i in 0..n {
            *sd_field(p, i) = value;
        }
    }
    p
}
#[no_mangle]
pub unsafe extern "C" fn sd_arena_end(mut node: *mut usize) {
    while !node.is_null() {
        let old = node;
        node = *node as *mut usize;
        free(old)
    }
}
#[no_mangle]
pub unsafe extern "C" fn sd_read_result(data: *const u8, n: isize) -> *mut Words {
    if n < 0 {
        return chunk_result(null_mut(), -1);
    }
    chunk_result(bytes(data, n as usize), n)
}

#[no_mangle]
pub extern "C" fn sd_f32_binary(a: u32, b: u32, op: usize) -> u64 {
    let (x, y) = (f32::from_bits(a), f32::from_bits(b));
    match op {
        0 => (x + y).to_bits() as u64,
        1 => (x - y).to_bits() as u64,
        2 => (x * y).to_bits() as u64,
        3 => (x / y).to_bits() as u64,
        4 => (x == y) as u64,
        5 => (x != y) as u64,
        6 => (x < y) as u64,
        7 => (x <= y) as u64,
        8 => (x > y) as u64,
        _ => (x >= y) as u64,
    }
}
#[no_mangle]
pub extern "C" fn sd_f32_float(x: u32) -> u64 {
    (f32::from_bits(x) as f64).to_bits()
}
#[no_mangle]
pub extern "C" fn sd_f32_from_int(x: i64) -> u64 {
    (x as f32).to_bits() as u64
}
#[no_mangle]
pub extern "C" fn sd_f32_from_uint(x: u64) -> u64 {
    (x as f32).to_bits() as u64
}
#[no_mangle]
pub extern "C" fn sd_f32_from_float(x: u64) -> u64 {
    (f64::from_bits(x) as f32).to_bits() as u64
}
#[no_mangle]
pub extern "C" fn sd_ctz64(x: u64) -> u64 {
    x.trailing_zeros() as u64
}
#[no_mangle]
pub unsafe extern "C" fn sd_v_binary(x: *mut Words, y: *mut Words, op: usize) -> *mut Words {
    let out = sd_words(8);
    for i in 0..8 {
        *sd_field(out, i) =
            sd_f32_binary(*sd_field(x, i) as u32, *sd_field(y, i) as u32, op) as usize;
    }
    out
}
#[no_mangle]
pub unsafe extern "C" fn sd_v_splat(x: usize) -> *mut Words {
    sd_fill(8, x)
}
#[no_mangle]
pub unsafe extern "C" fn sd_v_neg(x: *mut Words) -> *mut Words {
    let out = sd_words(8);
    for i in 0..8 {
        *sd_field(out, i) = *sd_field(x, i) ^ 0x8000_0000;
    }
    out
}
#[no_mangle]
pub unsafe extern "C" fn sd_v_sum(x: *mut Words) -> u64 {
    let mut sum = -0.0f32;
    for i in 0..8 {
        sum += f32::from_bits(*sd_field(x, i) as u32);
    }
    sum.to_bits() as u64
}
#[no_mangle]
pub unsafe extern "C" fn sd_v_select(m: *mut Words, x: *mut Words, y: *mut Words) -> *mut Words {
    let out = sd_words(8);
    for i in 0..8 {
        *sd_field(out, i) = *sd_field(if *sd_field(m, i) != 0 { x } else { y }, i);
    }
    out
}
unsafe fn vector_window(x: *mut Words, i: usize) -> *mut usize {
    if i > (*x).len || (*x).len - i < 8 {
        fail(b"SIMD index out of bounds")
    }
    sd_field(x, i)
}
#[no_mangle]
pub unsafe extern "C" fn sd_v_load(x: *mut Words, i: usize) -> *mut Words {
    let from = vector_window(x, i);
    let out = sd_words(8);
    copy_nonoverlapping(from, (*out).ptr, 8);
    out
}
#[no_mangle]
pub unsafe extern "C" fn sd_v_store(x: *mut *mut Words, i: usize, v: *mut Words) {
    copy_nonoverlapping((*v).ptr, vector_window(*x, i), 8)
}
