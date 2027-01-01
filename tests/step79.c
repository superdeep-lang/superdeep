// Linux. Exercise the transport through the provider's public BIO API.
#include "../src/tls.c"
#include <assert.h>

extern BIO *SSL_get_rbio(const SSL *);
extern BIO *SSL_get_wbio(const SSL *);
extern int BIO_read(BIO *, void *, int);
extern int BIO_write(BIO *, const void *, int);
extern int BIO_test_flags(const BIO *, int);
extern long BIO_ctrl(BIO *, int, long, void *);

// After publication, even a mode query must not control the shared context.
static long unexpected_control(CTX *ctx, int op, long value, void *arg) {
    (void)ctx; (void)op; (void)value; (void)arg;
    abort();
}

static void exercise(int shared, int clear_retry) {
    int pair[2];
    assert(!socketpair(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK, 0, pair));
    CTX *ctx = lib.SSL_CTX_new(lib.TLS_server_method());
    Socket peer = {.fd = pair[0]};
    assert(ctx);
    if (clear_retry) lib.SSL_CTX_ctrl(ctx, 78, 4, NULL); // Clear SSL_MODE_AUTO_RETRY.
    long (*control)(CTX *, int, long, void *) = lib.SSL_CTX_ctrl;
    lib.SSL_CTX_ctrl = unexpected_control;
    assert(setup(&peer, ctx, NULL));
    lib.SSL_CTX_ctrl = control;
    lib.SSL_CTX_free(ctx);
    BIO *in = SSL_get_rbio(peer.ssl), *out = SSL_get_wbio(peer.ssl);
    assert(in && out && ((in == out) == shared));
    int fd;
    assert(BIO_ctrl(in, GET_FD, 0, &fd) == pair[0] && fd == pair[0]);
    char b[16384] = {0};
    assert(!BIO_ctrl(in, AT_EOF, 0, NULL));
    assert(BIO_read(in, b, 1) == -1 && errno == EAGAIN);
    assert(BIO_test_flags(in, RETRY_MASK) == RETRY_READ);
    assert(BIO_write(out, "!", 1) == 1);
    assert(!BIO_test_flags(out, RETRY_MASK));
    assert(read(pair[1], b, 1) == 1 && *b == '!');
    int n;
    size_t bytes = 0;
    while ((n = BIO_write(out, b, sizeof b)) > 0) bytes += n;
    assert(bytes && n == -1 && errno == EAGAIN);
    assert(BIO_test_flags(out, RETRY_MASK) == RETRY_WRITE);
    assert(write(pair[1], "abc", 3) == 3);
    assert(BIO_read(in, b, 2) == 2 && !memcmp(b, "ab", 2));
    assert(!BIO_test_flags(in, RETRY_MASK));
    assert(BIO_read(in, b, 2) == 1 && *b == 'c');
    size_t drained = 0;
    while ((n = read(pair[1], b, sizeof b)) > 0) drained += n;
    assert(drained == bytes);
    assert(!shutdown(pair[1], SHUT_WR));
    assert(BIO_read(in, b, 1) == 0 && !BIO_test_flags(in, RETRY_MASK));
    if (shared) assert(BIO_ctrl(in, AT_EOF, 0, NULL));
    assert(BIO_write(out, "?", 1) == 1 && read(pair[1], b, 1) == 1 && *b == '?');
    assert(BIO_ctrl(out, GET_FD, 0, &fd) == pair[0] && fd == pair[0]);
    lib.SSL_free(peer.ssl);
    assert(!close(pair[0]) && !close(pair[1]));
}

int main(void) {
    assert(!pthread_once(&once, load) && loaded && set_bio_read);
    exercise(1, 0);
    exercise(0, 1);
    // Force the two-object setup path on the same test process.
    set_bio_read = NULL;
    exercise(0, 0);
    puts("Duplex and separate BIO ownership, retry direction and half-close passed");
}
