// Translate word-sized development values at the typed platform boundary.
// Keep the platform object's ownership independent of arena reclamation.
#include <stdint.h>
#include <stdlib.h>
#include <stdbool.h>
#include <stdatomic.h>
#include <pthread.h>
typedef int64_t I;
typedef uintptr_t Word;
typedef struct { size_t n, cap; Word *data; } Words;
typedef struct Cell Cell;
typedef struct Handle Handle;
extern void sd_workers_enter(void), sd_workers_leave(void);
extern void sd31_drop(Handle *);
extern Cell *sd31_cell(void *, void (*)(void *)), *sd31_join(Handle *);
extern void *sd31_take(Cell *);
extern Handle *sd31_spawn(Cell *(*)(void *, void *), void *, void *), *sd31_raw(void);
extern bool sd31_event(bool), sd31_isatty(I);

typedef struct Resource {
    struct Resource *next;
    Handle *handle;
    bool thread;
} Resource;
static Resource *list;
static _Atomic size_t running;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_once_t init = PTHREAD_ONCE_INIT;
static void release(Resource *r) {
    if (!r || !r->handle) return;
    sd31_drop(r->handle);
    r->handle = NULL;
    if (r->thread) sd_workers_leave();
}
// An unconsumed join handle must finish before freeing captured resources.
static void cleanup(void) {
    // An unrecoverable error in a child can terminate the process
    // while another thread is using the ledger. Never join ourselves.
    if (atomic_load(&running)) return;
    while (list) {
        Resource *node = list;
        list = node->next;
        release(node);
        free(node);
    }
}
static void install(void) { if (atexit(cleanup)) abort(); }
static Resource *track(Handle *h, bool thread) {
    if (!h) return NULL;
    Resource *r = calloc(1, sizeof *r);
    if (!r) abort();
    r->handle = h;
    r->thread = thread;
    pthread_once(&init, install);
    pthread_mutex_lock(&lock);
    r->next = list;
    list = r;
    pthread_mutex_unlock(&lock);
    return r;
}
void sd_guard_drop(Words *value) {
    if (value) release((Resource *)value->data[0]);
}
Resource *sd_dev_raw(void) { return track(sd31_raw(), false); }
I sd_dev_event(I interrupt) { return sd31_event(interrupt != 0); }
I sd_dev_isatty(I fd) { return sd31_isatty(fd); }
Cell *sd_cell(Word value) {
    Word *p = malloc(sizeof *p);
    if (!p) abort();
    *p = value;
    return sd31_cell(p, free);
}
Word sd_pull(Cell *c) {
    Word *p = sd31_take(c);
    Word value = *p;
    free(p);
    return value;
}
typedef Cell *(*Job)(Word);
typedef struct { Job body; Word arg; } Start;
static Cell *launch(void *data, void *unused) {
    (void)unused;
    Start start = *(Start *)data;
    free(data);
    Cell *value = start.body(start.arg);
    atomic_fetch_sub(&running, 1);
    return value;
}
Resource *sd_start(Job job, Words *closure) {
    Words *env = (Words *)closure->data[1];
    Start *s = malloc(sizeof *s);
    if (!s) abort();
    *s = (Start){job, env->data[0]};
    sd_workers_enter();
    atomic_fetch_add(&running, 1);
    return track(sd31_spawn(launch, s, NULL), true);
}
Cell *sd_dev_join(Resource *r) {
    if (!r || !r->thread || !r->handle) abort();
    Cell *c = sd31_join(r->handle);
    release(r);
    return c;
}

extern Handle *sd31_channel(I);
extern bool sd31_send(Handle *, Cell *);
extern Cell *sd31_recv(Handle *, bool);
extern void sd31_close(Handle *);
Resource *sd_dev_channel(I capacity) { return track(sd31_channel(capacity), false); }
I sd_dev_send(Resource *r, Cell *cell) { return sd31_send(r->handle, cell); }
Cell *sd_dev_recv(Resource *r, I block) { return sd31_recv(r->handle, block != 0); }
void sd_dev_close(Resource *r) { sd31_close(r->handle); }

// Use the existing device, kernel and transfer implementation. Device words
// are four bytes wide, whereas the development ABI uses eight-byte homes.
typedef struct { I n; char bytes[]; } Text;
typedef union { uint32_t bits; float f; } Single;
extern Handle *sd31_gpu_open(I), *sd31_gpu_alloc(Handle *, I);
extern Handle *sd31_gpu_kernel(Handle *, const char *, I);
extern I sd31_gpu_info(Handle *, I), sd31_gpu_len(Handle *);
extern I sd31_gpu_run(Handle *, Handle *, Handle *, Handle *, I, I, I, I, float, float, float, uint32_t);
extern bool sd31_gpu_put_f32(Handle *, I, void *, I), sd31_gpu_get_f32(Handle *, I, void *, I);
extern bool sd31_gpu_put_u32(Handle *, I, void *, I), sd31_gpu_get_u32(Handle *, I, void *, I);
Resource *sd_dev_gpu_open(I kind) { return track(sd31_gpu_open(kind), false); }
I sd_dev_gpu_info(Resource *r, I field) { return sd31_gpu_info(r->handle, field); }
I sd_dev_gpu_len(Resource *r) { return sd31_gpu_len(r->handle); }
Resource *sd_dev_gpu_alloc(Resource *r, I n) { return track(sd31_gpu_alloc(r->handle, n), false); }
Resource *sd_dev_gpu_kernel(Resource *r, Text *t) {
    return track(sd31_gpu_kernel(r->handle, t->bytes, t->n), false);
}
I sd_dev_gpu_run(Resource *k, Resource *a, Resource *b, Resource *c, I n, I op, I cols, I inner,
                 Word scale, Word bias, Word quadratic, Word mask) {
    return sd31_gpu_run(k->handle, a->handle, b->handle, c->handle, n, op, cols, inner,
                        (Single){.bits=scale}.f, (Single){.bits=bias}.f,
                        (Single){.bits=quadratic}.f, (uint32_t)mask);
}
typedef bool (*Transfer)(Handle *, I, void *, I);
static I transfer(Resource *r, I off, Words *v, Transfer fn, bool read) {
    I n = sd31_gpu_len(r->handle);
    if (off < 0 || off > n || v->n > (size_t)(n-off)) return 0;
    uint32_t *data = calloc(v->n, sizeof *data);
    if (!data && v->n) return 0;
    if (!read) for (size_t i=0; i<v->n; ++i) data[i] = v->data[i];
    bool ok = fn(r->handle, off, data, v->n);
    if (read && ok) for (size_t i=0; i<v->n; ++i) v->data[i] = data[i];
    free(data);
    return ok;
}
I sd_dev_gpu_put_u32(Resource *r, I off, Words *v) { return transfer(r, off, v, sd31_gpu_put_u32, false); }
I sd_dev_gpu_get_u32(Resource *r, I off, Words **v) { return transfer(r, off, *v, sd31_gpu_get_u32, true); }
I sd_dev_gpu_put_f32(Resource *r, I off, Words *v) { return transfer(r, off, v, sd31_gpu_put_f32, false); }
I sd_dev_gpu_get_f32(Resource *r, I off, Words **v) { return transfer(r, off, *v, sd31_gpu_get_f32, true); }

#include <sys/mman.h>
extern void *sd31_map(const char *, I, I *);
extern Word sd_read_result(const char *, I);
Word sd_os_mmap(const Text *path) {
    I size = -1;
    void *addr = sd31_map(path->bytes, path->n, &size);
    Word result = sd_read_result(addr ? addr : "", size);
    if (addr) munmap(addr, size);
    return result;
}
