// Exercise the transport lease without relying on network timing. A test
// double suspends the first read and completes exactly one continuation.
#include "../src/tls.c"
#include <assert.h>

struct ssl_st { int suspended; };

static int again(SSL *ssl, void *out, int len) {
    assert(len == 1);
    if (!ssl->suspended) {
        ssl->suspended = 1;
        return -1;
    }
    ssl->suspended = 0;
    *(char *)out = 'x';
    return 1;
}
static int want_read(const SSL *ssl, int rc) {
    assert(ssl->suspended && rc == -1);
    return 2;
}
static void clear(void) {}
static int shutdown_ok(SSL *ssl) { (void)ssl; return 1; }

static int64_t open_peer(void) {
    int64_t n;
    Socket peer = {.fd = -1, .ssl = calloc(1, sizeof(SSL))};
    assert(peer.ssl);
    char *reply = publish(&n, peer);
    assert(reply && n > 1 && reply[0] == '+');
    int64_t id = strtoll(reply + 1, NULL, 10);
    free(reply);
    return id;
}
static void expect(int op, int64_t id, char tag) {
    int64_t n;
    char *r = sdt_call(op, id, "", 0, "", 0, "", 0, 1, 1000, &n);
    assert(r && n > 0 && *r == tag);
    if (op == 19 && tag == '+') assert(n == 2 && r[1] == 'x');
    free(r);
}
static int64_t pause_read(int64_t id) {
    int64_t n;
    char *r = progress(19, id, "", 0, 1, &n);
    assert(r && *r == 'R' && n > 4);
    int64_t token = strtoll(strchr(r, ' ') + 1, NULL, 10);
    assert(token < 0 && -token % N == id % N);
    free(r);
    return token;
}
static void *stress(void *unused) {
    (void)unused;
    for (int j = 0; j < 512; ++j) {
        int64_t id = open_peer();
        int64_t t = pause_read(id);
        expect(5, id, '-');
        expect(20, t, '-');
        expect(19, t, '+');
        expect(19, t, '-');
        expect(5, id, '+');
        expect(5, id, '-');
    }
    return NULL;
}
static void release_peer(SSL *ssl) { free(ssl); }

static void *race(void *arg) {
    int64_t n;
    char *r = progress(19, *(int64_t *)arg, "", 0, 1, &n);
    assert(r && n && (*r == '+' || *r == '-'));
    return r;
}

int main(void) {
    lib.ERR_clear_error = clear;
    lib.SSL_read = again;
    lib.SSL_get_error = want_read;
    lib.SSL_shutdown = shutdown_ok;
    lib.SSL_free = release_peer;
    int64_t first = open_peer(), stale = pause_read(first);
    expect(21, stale, '-'); // Cancel and release, without reviving the stream.
    expect(19, first, '-');
    expect(5, first, '+');
    int64_t ids[N];
    for (int i = 0; i < N; ++i) ids[i] = open_peer();
    int64_t current = ids[N-1], token = pause_read(current);
    assert(current % N == first % N && token != stale);
    expect(19, stale, '-');
    expect(5, first, '-');
    int64_t n;
    char *limit = publish(&n, (Socket){.fd = -1});
    assert(limit && *limit == '-');
    free(limit);

    enum { THREADS = 16 };
    pthread_t threads[THREADS];
    for (int i = 0; i < THREADS; ++i)
        assert(!pthread_create(&threads[i], NULL, race, &token));
    int completed = 0;
    for (int i = 0; i < THREADS; ++i) {
        void *r;
        assert(!pthread_join(threads[i], &r));
        completed += *(char *)r == '+';
        free(r);
    }
    assert(completed == 1);
    for (int i = 0; i < N; ++i) expect(5, ids[i], '+');
    for (int i = 0; i < THREADS; ++i)
        assert(!pthread_create(&threads[i], NULL, stress, NULL));
    for (int i = 0; i < THREADS; ++i) assert(!pthread_join(threads[i], NULL));
    for (int i = 0; i < N; ++i)
        assert(!slots[i].id && !slots[i].busy && !slots[i].token);
    puts("Slot reuse, cancellation, single completion and 8192 leases across 16 threads passed");
}
