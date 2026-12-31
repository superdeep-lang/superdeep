// Linux OpenSSL. Verify that a pending wire prefix survives short reads,
// write-side activity and a transport half-close without crossing BIOs.
#include "../src/tls.c"
#include <assert.h>

extern int BIO_read(BIO *, void *, int);
extern int BIO_write(BIO *, const void *, int);
extern int BIO_test_flags(const BIO *, int);
extern long BIO_ctrl(BIO *, int, long, void *);

int main(void) {
    assert(!pthread_once(&once, load) && loaded && buffered_method);
    int pair[2];
    assert(!socketpair(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK, 0, pair));
    BIO *in = new_output(pair[0]);
    BIO *other = new_output(pair[1]);
    assert(in && other);
    char input[8193], output[sizeof input];
    for (size_t i = 0; i < sizeof input; ++i) input[i] = (char)(i % 251);
    assert(BIO_read(in, output, 5) < 0 && BIO_test_flags(in, RETRY_MASK) == RETRY_READ);
    assert(write(pair[1], input, sizeof input) == sizeof input);
    assert(!shutdown(pair[1], SHUT_WR));
    assert(BIO_read(in, output, 5) == 5 && !BIO_test_flags(in, RETRY_MASK));
    assert(BIO_ctrl(in, PENDING, 0, NULL) == 2048);
    assert(BIO_write(in, "ok", 2) == 2 && !BIO_ctrl(other, PENDING, 0, NULL));
    char reply[2];
    assert(BIO_read(other, reply, 2) == 2 && !memcmp(reply, "ok", 2));
    assert(BIO_read(in, output+5, 3) == 3 && BIO_ctrl(in, PENDING, 0, NULL) == 2045);
    assert(!BIO_ctrl(in, AT_EOF, 0, NULL));
    int n, done = 8;
    while (done < (int)sizeof input) {
        n = BIO_read(in, output+done, sizeof output - done);
        assert(n > 0);
        done += n;
    }
    assert(!memcmp(input, output, sizeof input));
    assert(!BIO_ctrl(in, PENDING, 0, NULL));
    assert(BIO_read(in, output, 1) == 0 && BIO_ctrl(in, AT_EOF, 0, NULL));
    assert(lib.BIO_free(in) && lib.BIO_free(other));
    assert(!close(pair[0]) && !close(pair[1]));
    puts("Bounded wire reads, pending bytes, isolation, backpressure and EOF passed");
}
