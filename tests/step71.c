// Readiness must leave a borrowed socket's file status and fd flags alone.
#include "../src/reactor.c"
#include <assert.h>

static int resumed;
static int64_t expected;

void sda_resume(void *frame) {
    assert(++resumed == 1 && sda_result(frame) == expected);
    sda_finish(frame);
}

static void check(int op, int fd, int64_t result, int cancel) {
    void *frame = sda_create(1, NULL, 0);
    resumed = 0;
    expected = result;
    sda_io(frame, op, fd, NULL, 0, result ? 5 : 2000);
    if (worker)
        assert(!loop->listener_ready);
    if (cancel)
        assert(!sda_close(fd));
    sda_run();
    assert(resumed == 1);
}

int main(void) {
    int pair[2];
    for (int mode = 0; mode < 2; mode++) {
        int flags = mode ? SOCK_NONBLOCK | SOCK_CLOEXEC : 0;
        assert(!socketpair(AF_UNIX, SOCK_STREAM | flags, 0, pair));
        int fd = pair[0], other = pair[1];
        int status = fcntl(fd, F_GETFL), desc = fcntl(fd, F_GETFD);
        assert(status >= 0 && desc >= 0);
        check(WAIT_READ, fd, -1, 0); // empty, deadline expires
        check(WAIT_WRITE, fd, 0, 0);
        assert(write(other, "a", 1) == 1);
        Worker owner = {.fd = fd};
        worker = &owner;
        check(WAIT_READ, fd, 0, 0);
        worker = NULL;
        assert(fcntl(fd, F_GETFL) == status && fcntl(fd, F_GETFD) == desc);
        char byte;
        assert(read(fd, &byte, 1) == 1 && byte == 'a');
        assert(!close(other));
        check(WAIT_READ, fd, 0, 0); // peer EOF
        assert(fcntl(fd, F_GETFL) == status && fcntl(fd, F_GETFD) == desc);
        check(WAIT_READ, fd, -1, 1); // close cancels the outstanding wait
        assert(fcntl(fd, F_GETFD) == -1 && errno == EBADF);
    }
    check(WAIT_READ, INT_MAX, -1, 0);
    check(WAIT_WRITE, -1, -1, 0);
    puts("Readiness, flags, deadlines, EOF, invalid descriptors and close passed");
}
