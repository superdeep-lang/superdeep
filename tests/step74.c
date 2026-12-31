// Deterministic Linux worker ordering under contention. No elapsed-time assertions.
#include "../src/reactor.c"
#include <assert.h>

typedef struct {
    int role, remaining;
} Frame;
enum { PEER, MARKER, SPAWNED, LISTENER, JOINER };
static int advances, seen, spawned, accepted, cancelled;

static Frame *make(Frame *parent, int spawn, int role, int depth) {
    Frame *f = sda_create(sizeof *f, parent, spawn);
    f->role = role;
    f->remaining = depth;
    return f;
}

void sda_resume(void *ptr) {
    Frame *f = ptr;
    switch (f->role) {
    case PEER:
        advances++;
        if (f->remaining > 0) {
            int left = f->remaining;
            f->remaining = 0;
            if (left == 20)
                sda_schedule(make(f, 1, SPAWNED, 0));
            sda_schedule(make(f, 0, PEER, left - 1));
            return;
        }
        break;
    case MARKER:
        assert(seen == -1 && !spawned);
        seen = advances;
        break;
    case SPAWNED:
        assert(seen >= 0 && !spawned);
        spawned++;
        break;
    case LISTENER:
        assert(seen == 0 && sda_result(ptr) >= 0);
        assert(!sda_close(sda_result(ptr)));
        accepted++;
        break;
    case JOINER:
        assert(task(ptr)->cancelled && sda_result(ptr) == -1);
        assert(!task(ptr)->handoffs);
        cancelled++;
        break;
    default:
        abort();
    }
    sda_finish(ptr);
}

static void turns(int pool, int op, int depth, int expected) {
    Worker owner = {.fd = -1};
    worker = pool ? &owner : NULL;
    int pair[2];
    assert(!socketpair(AF_UNIX, SOCK_STREAM, 0, pair));
    Frame *root = make(NULL, 0, PEER, 0);
    Frame *peer = make(root, 0, PEER, depth);
    sda_io(peer, op, pair[0], NULL, 0, 5000);
    assert(write(pair[1], "x", 1) == 1);
    poll_once();
    assert(loop->head == task(peer) && !sda_result(peer));
    sda_schedule(make(root, 1, MARKER, 0));
    advances = spawned = 0;
    seen = -1;
    sda_run();
    assert(seen == expected && advances == 2*depth + 2 && spawned == (depth == 20));
    assert(!close(pair[0]) && !close(pair[1]));
    worker = NULL;
}

static void backlog(void) {
    int listener = socket(AF_INET, SOCK_STREAM, 0), client = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in addr = {.sin_family = AF_INET, .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
    socklen_t size = sizeof addr;
    assert(!bind(listener, (struct sockaddr *)&addr, size) && !listen(listener, 4));
    assert(!getsockname(listener, (struct sockaddr *)&addr, &size));
    assert(!connect(client, (struct sockaddr *)&addr, size));
    _Atomic int64_t count = 0;
    Worker owner = {.fd = listener, .accepted = &count, .limit = 2};
    worker = &owner;
    Frame *root = make(NULL, 0, LISTENER, 0);
    advances = spawned = 0;
    seen = -1;
    sda_schedule(make(root, 1, MARKER, 0));
    sda_io(root, ACCEPT, listener, NULL, 0, 5000);
    assert(task(root)->armed && count == 0);
    sda_run();
    assert(count == 1 && accepted == 1);
    assert(!close(listener) && !close(client));
    worker = NULL;
}

static void cancel(void) {
    Worker owner = {.fd = -1};
    worker = &owner;
    int pair[2];
    assert(!socketpair(AF_UNIX, SOCK_STREAM, 0, pair));
    Frame *root = make(NULL, 0, PEER, 0);
    sda_io(make(root, 1, JOINER, 0), WAIT_READ, pair[0], NULL, 0, 5000);
    sda_join(root, 1);
    sda_run();
    assert(cancelled == 1 && !close(pair[0]) && !close(pair[1]));
    worker = NULL;
}

int main(void) {
    turns(0, WAIT_READ, 3, 1); // ordinary reactor remains FIFO
    turns(1, WAIT_READ, 3, 8); // descend and return before marker
    turns(1, WAIT_WRITE, 20, HANDOFFS + 1); // marker wins at the bound
    backlog();
    cancel();
    puts("Worker handoffs, fairness bound, spawn order, backlog and cancellation passed");
}
