// Exercise the Linux epoll queue with deterministic arrivals and no timing thresholds.
#include "../src/reactor.c"
#include <assert.h>

enum { PARK, OLD, NEW, MARKER, FIRST, SECOND, FAILED };
static int fd[3][2], sequence[10], used;
static void *make(void *root, int kind) {
    int *f = sda_create(sizeof *f, root, 1);
    *f = kind;
    return f;
}

void sda_resume(void *frame) {
    int kind = *(int *)frame;
    assert(used < 10);
    sequence[used++] = kind;
    if (kind == PARK) {
        // A peer became readable during expensive work on this worker.
        assert(write(fd[0][1], "a", 1) == 1);
        *(int *)frame = NEW;
        sda_io(frame, WAIT_WRITE, fd[1][0], NULL, 0, 5000);
        return;
    }
    if (kind == FAILED)
        assert(sda_result(frame) == -1 && !task(frame)->handoffs);
    if (kind == OLD || kind == NEW || kind == FIRST || kind == SECOND)
        assert(!sda_result(frame));
    if (kind == MARKER)
        assert(!loop->owed);
    sda_finish(frame);
}

static void setup(void) {
    used = 0;
    for (int i = 0; i < 3; ++i)
        assert(!socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, fd[i]));
}

static void done(void) {
    assert(!loop);
    for (int i = 0; i < 3; ++i)
        assert(!close(fd[i][0]) && !close(fd[i][1]));
}

static void interrupt_batch(int pool) {
    setup();
    Worker owner = {.fd = -1};
    worker = pool ? &owner : NULL;
    void *root = make(NULL, PARK);
    sda_io(make(root, OLD), WAIT_READ, fd[0][0], NULL, 0, 5000);
    sda_schedule(root);
    sda_schedule(make(root, MARKER));
    sda_run();
    assert(used == 4 && sequence[0] == PARK);
    // Kernel order between simultaneous readiness events is unspecified.
    int index = pool ? 2 : 1;
    assert(sequence[index] == MARKER);
    assert(sequence[3-index] + sequence[3] == OLD + NEW);
    worker = NULL;
    done();
}

static void debt(void) {
    setup();
    Worker owner = {.fd = -1};
    worker = &owner;
    void *marker = make(NULL, MARKER), *a = make(marker, FIRST), *b = make(marker, SECOND);
    sda_schedule(marker);
    sda_io(a, WAIT_READ, fd[0][0], NULL, 0, 5000);
    sda_io(b, WAIT_READ, fd[1][0], NULL, 0, 5000);
    assert(write(fd[0][1], "a", 1) == 1);
    poll_once();
    assert(loop->head == task(a) && loop->tail == task(marker) && loop->owed == task(marker));
    assert(write(fd[1][1], "b", 1) == 1);
    poll_once();
    assert(loop->head == task(a) && loop->tail == task(b));
    sda_run();
    assert(used == 3 && sequence[0] == FIRST && sequence[1] == MARKER && sequence[2] == SECOND);
    worker = NULL;
    done();
}

static void deadline(void) {
    setup();
    Worker owner = {.fd = -1};
    worker = &owner;
    void *marker = make(NULL, MARKER), *a = make(marker, FAILED);
    sda_schedule(marker);
    sda_io(a, WAIT_READ, fd[0][0], NULL, 0, 5000);
    assert(write(fd[0][1], "x", 1) == 1);
    task(a)->until = now();
    poll_once();
    assert(loop->head == task(marker) && !loop->owed);
    sda_run();
    assert(used == 2 && sequence[0] == MARKER && sequence[1] == FAILED);
    worker = NULL;
    done();
}

int main(void) {
    interrupt_batch(0);
    interrupt_batch(1);
    debt();
    deadline();
    puts("Early poll, single bypass, FIFO restoration, ordinary loop and expiry passed");
}
