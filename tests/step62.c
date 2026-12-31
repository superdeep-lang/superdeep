// Linux-only transport checks. The test links libcrypto to exercise the
// same public BIO_write path used by OpenSSL. Superdeep loads it at runtime.
#include "../src/tls.c"
#include <assert.h>
#include <signal.h>

extern int BIO_write(BIO *, const void *, int);
extern int BIO_test_flags(const BIO *, int);
extern long BIO_ctrl(BIO *, int, long, void *);

int main(void) {
    sigset_t mask, pending;
    sigemptyset(&mask);
    sigaddset(&mask, SIGPIPE);
    assert(signal(SIGPIPE, SIG_DFL) != SIG_ERR);
    assert(!pthread_sigmask(SIG_UNBLOCK, &mask, NULL));
#ifdef TEST_AWS_LC
    // Exercise the same output callbacks with the statically linked test provider.
    extern const SdeepTLS *sdeep_aws_lc_v1(size_t);
    assert(!sdeep_aws_lc_v1(sizeof lib - 1));
    lib = *sdeep_aws_lc_v1(sizeof lib);
    assert(init_output());
#else
    assert(!pthread_once(&once, load) && loaded);
#endif
    int fds[2];
    assert(!socketpair(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK, 0, fds));
    BIO *bio = new_output(fds[0]);
    assert(bio);
    int got = -1;
    assert(BIO_ctrl(bio, 105, 0, &got) == fds[0] && got == fds[0]);
    assert(BIO_ctrl(bio, 11, 0, NULL) == 1);
    char buf[16384] = {0};
    size_t sent = 0;
    int rc;
    while ((rc = BIO_write(bio, buf, sizeof buf)) > 0) sent += rc;
    assert(sent && rc == -1 && errno == EAGAIN);
    assert(BIO_test_flags(bio, 0x0f) == (0x02 | 0x08));
    size_t drained = 0;
    while ((rc = read(fds[1], buf, sizeof buf)) > 0) drained += rc;
    assert(sent == drained);
    assert(BIO_write(bio, "!", 1) == 1);
    assert(!BIO_test_flags(bio, 0x0f));
    assert(read(fds[1], buf, sizeof buf) == 1 && buf[0] == '!');
    assert(!close(fds[1]));
    // The default disposition would terminate the process on an ordinary write.
    assert(BIO_write(bio, "?", 1) == -1 && errno == EPIPE);
    assert(!BIO_test_flags(bio, 0x0f));
    assert(!pthread_sigmask(SIG_BLOCK, &mask, NULL));
    assert(!raise(SIGPIPE));
    assert(BIO_write(bio, "?", 1) == -1 && errno == EPIPE);
    assert(!sigpending(&pending) && sigismember(&pending, SIGPIPE));
    assert(lib.BIO_free(bio));
    assert(!close(fds[0])); // BIO does not own the socket
    puts("Linux BIO retry, backpressure, SIGPIPE and descriptor ownership passed");
}
