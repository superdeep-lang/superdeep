// The existing reactor owns the task tree, descriptors, deadlines and
// cancellation. A frame has a fixed address until its last child returns.
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
typedef int64_t I;
typedef uintptr_t Word;
typedef void (*Resume)(Word *);
typedef void (*Entry)(void *, void *, int, I, I);
typedef struct { I n; char bytes[]; } Text;
extern void *sda_create(uint64_t, void *, int);
extern void sda_schedule(void *), sda_finish(void *), sda_run(void), sda_join(void *, int);
extern I sda_pool(Entry, I, I, I, I), sda_result(void *);
extern void sda_io(void *, int, I, char *, I, I);
extern void *sda_buffer(void *);
extern Word sd_read_result(char *, I);
extern void sd_workers_enter(void), sd_workers_leave(void);
// A spawned void task cannot borrow a mutable parent slot or return
// a value. It pins its caller's heap. Awaited calls share the caller's
// storage because results can outlive the callee.
typedef struct { Word *head; size_t count, words, next, shared; } Heap;
typedef struct Storage {
    Heap heap;
    size_t users;
    struct Storage *parent;
} Storage;
extern void sd_task_allocator(Heap *(*)(void));
extern void sd_sweep_worker(Heap *, const Word *, size_t);
extern void sd_arena_end(Word *);
typedef struct {
    Storage *storage;
    int returned, owns_storage;
    Resume body;
    Word *result;
    void *pc;
    Word slots[];
} Frame;
_Static_assert(offsetof(Frame, slots) == offsetof(Frame, pc) + 8, "native resume ABI");
static _Thread_local Frame *current;

static Heap *local_storage(void) {
    return current ? &current->storage->heap : NULL;
}
void sd_task_collect(size_t locals) {
    Storage *s = current->storage;
    if (current->owns_storage && s->users == 1)
        sd_sweep_worker(&s->heap, current->slots, locals);
}

// A child arena pins the parent even if its launching frame has returned.
// Only the last return can release storage or drop the parent reference.
static void release(Storage *s) {
    while (s && !--s->users) {
        Storage *parent = s->parent;
        sd_arena_end(s->heap.head);
        free(s);
        s = parent;
    }
}
void sda_resume(void *p) {
    Frame *f = p;
    current = f;
    f->body(f->slots);
    current = NULL;
    if (f->returned) release(f->storage);
}
void sd_finish(Word value) {
    if (current->result) *current->result = value;
    current->returned = 1;
    sda_finish(current);
}

void sd_launch(Resume body, size_t slots, Word *result, const Word *args, size_t count) {
    if (count > slots || slots > (SIZE_MAX - sizeof(Frame))/sizeof(Word)) abort();
    Frame *f = sda_create(sizeof(Frame) + slots*sizeof(Word), current, result == NULL);
    Storage *owner = current ? current->storage : NULL;
    f->owns_storage = !owner || !result;
    if (f->owns_storage) {
        f->storage = calloc(1, sizeof(Storage));
        if (!f->storage) abort();
        f->storage->parent = owner;
        if (owner) ++owner->users;
    } else {
        f->storage = owner;
    }
    ++f->storage->users;
    f->body = body;
    f->result = result;
    if (count) memcpy(f->slots, args, count*sizeof(Word));
    sda_schedule(f);
}
Word sd_root(Resume body, size_t slots) {
    Word result = 0;
    sd_task_allocator(local_storage);
    sd_launch(body, slots, &result, NULL, 0);
    sda_run();
    sd_task_allocator(NULL);
    return result;
}
typedef struct { Resume body; size_t slots; I context; } Pool;
static void worker(void *parent, void *out, int spawn, I listener, I arg) {
    (void)parent; (void)out; (void)spawn;
    const Pool *pool = (const Pool *)arg;
    Word args[] = {(Word)listener, (Word)pool->context};
    sd_launch(pool->body, pool->slots, NULL, args, 2);
}
I sd_pool(Resume body, size_t slots, I listener, I count, I n, I context) {
    Pool pool = {body, slots, context};
    sd_workers_enter();
    I result = sda_pool(worker, listener, count, n, (I)&pool);
    sd_workers_leave();
    return result;
}
void sd_join(I cancel) { sda_join(current, (int)cancel); }
void sd_io(I op, I fd, I size, Text *data, I ms) {
    sda_io(current, (int)op, fd, data ? data->bytes : NULL, data ? data->n : size, ms);
}
I sd_result(void) { return sda_result(current); }
Word sd_received(void) {
    I n = sda_result(current);
    // No buffer was transferred on cancellation or registration failure.
    if (n < 0) return sd_read_result(NULL, -1);
    char *data = sda_buffer(current);
    Word out = sd_read_result(data, n);
    free(data);
    return out;
}
