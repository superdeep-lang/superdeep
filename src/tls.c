// Blocking and reactor-driven transport. OpenSSL 3 by default. A selected
// provider owns the entire TLS object graph. No provider link flags required.
#define _POSIX_C_SOURCE 200809L
#ifdef __APPLE__
#define _DARWIN_C_SOURCE
#endif
#include <arpa/inet.h>
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <netdb.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

#include "tls_api.h"
static SdeepTLS lib;
static const char *unavailable_message = "OpenSSL 3 unavailable";
static pthread_once_t once = PTHREAD_ONCE_INIT;
static int loaded;
#ifdef __linux__
#include <sys/uio.h>
// Optional on a system OpenSSL pair. The v1 AWS-LC table is unchanged.
static int (*set_bio_destroy)(BIO_METHOD *, int (*)(BIO *));
static int (*set_bio_read)(BIO_METHOD *, int (*)(BIO *, char *, int));
#endif
// Keep both handles resident for the lifetime of the published table.
// RTLD_LOCAL need not expose a dependency through its parent's handle.
static int load_pair(const char *ssl_name, const char *crypto_name, int explicit_crypto) {
    void *ssl = dlopen(ssl_name, RTLD_NOW | RTLD_LOCAL);
    if (!ssl) return 0;
    void *crypto = dlopen(crypto_name, RTLD_NOW | RTLD_LOCAL);
    if (explicit_crypto && !crypto) goto unavailable;
    // Never pass SSL-owned objects to a second copy of libcrypto.
    void *dependency = dlsym(ssl, "OPENSSL_version_major");
    if (crypto && dependency && dependency != dlsym(crypto, "OPENSSL_version_major")) {
        if (explicit_crypto) goto unavailable;
        dlclose(crypto);
        crypto = NULL;
    }
#define LOAD_SSL(ret, name, args) if (!(lib.name = dlsym(ssl, #name))) goto unavailable;
#define LOAD_CRYPTO(ret, name, args) \
    if (!(lib.name = dlsym(crypto ? crypto : ssl, #name))) goto unavailable;
    SSL_API(LOAD_SSL)
    CRYPTO_API(LOAD_CRYPTO)
#undef LOAD_SSL
#undef LOAD_CRYPTO
    unsigned (*version)(void) = dlsym(crypto ? crypto : ssl, "OPENSSL_version_major");
    if (version && version() == 3) {
#ifdef __linux__
        set_bio_destroy = dlsym(crypto ? crypto : ssl, "BIO_meth_set_destroy");
        set_bio_read = dlsym(crypto ? crypto : ssl, "BIO_meth_set_read");
#endif
        return 1;
    }
unavailable:
    if (crypto) dlclose(crypto);
    dlclose(ssl);
    return 0;
}

#ifdef __linux__
// This immutable method lives with the dynamically loaded OpenSSL table.
// Each connection owns its BIOs. The transport still owns its descriptor.
static BIO_METHOD *output_method;
static int aws_loaded;
enum { RETRY_MASK = 0x0f, RETRY_READ = 0x01 | 0x08, RETRY_WRITE = 0x02 | 0x08,
       AT_EOF = 2, PENDING = 10, FLUSH = 11, GET_FD = 105 };

// OpenSSL requests short record headers even with read-ahead enabled.
// Keep the extra wire bytes with this BIO across retries and task migration.
// The provider still parses, authenticates and decrypts every record.
typedef struct {
    int fd, eof, offset, pending;
    int wrote, group;
    unsigned char wire[2048];
} SocketBIO;
static int buffered_method;

static int destroy_input(BIO *bio) {
    free(lib.BIO_get_data(bio));
    return 1;
}

static int bio_fd(BIO *bio) {
    void *data = lib.BIO_get_data(bio);
    return buffered_method ? ((SocketBIO *)data)->fd : (int)((intptr_t)data - 1);
}

static int read_wire(SocketBIO *in, char *data, int length) {
    if (in->pending) {
        int n = length < in->pending ? length : in->pending;
        memcpy(data, in->wire + in->offset, (size_t)n);
        in->offset += n;
        in->pending -= n;
        return n;
    }
    if ((size_t)length >= sizeof in->wire) return (int)read(in->fd, data, (size_t)length);
    struct iovec vec[] = {{data, (size_t)length}, {in->wire, sizeof in->wire}};
    int n = (int)readv(in->fd, vec, 2);
    if (n <= length) return n;
    in->offset = 0;
    in->pending = n - length;
    return length;
}

static int socket_read(BIO *bio, char *data, int length) {
    lib.BIO_clear_flags(bio, RETRY_MASK);
    if (length <= 0) return 0;
    SocketBIO *in = lib.BIO_get_data(bio);
    int n = read_wire(in, data, length);
    if (n == 0) {
        in->eof = 1;
    } else if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR)) {
        int saved = errno;
        lib.BIO_set_flags(bio, RETRY_READ);
        errno = saved;
    }
    return n;
}
// On a later server flight OpenSSL can issue two ticket writes in one
// nonblocking SSL_accept. Hint only on the first write of that call.
// Never wait for a later operation, a request or an application response.
enum { SINGLE, FIRST_WRITE, NEED_PUSH };

static void begin_flight(SocketBIO *io) {
    if (io && io->wrote) io->group = FIRST_WRITE;
}

static void end_flight(SocketBIO *io) {
    if (!io) return;
    if (io->group == NEED_PUSH) {
        // Linux TCP_NODELAY pushes a partial segment even when already
        // enabled. Preserve the provider's errno for SSL_get_error.
        int saved = errno, yes = 1;
        while (setsockopt(io->fd, IPPROTO_TCP, TCP_NODELAY, &yes, sizeof yes) &&
               errno == EINTR) {}
        errno = saved;
    }
    io->group = SINGLE;
}

static int output_write(BIO *bio, const char *data, int length) {
    lib.BIO_clear_flags(bio, RETRY_MASK);
    if (length <= 0) return 0;
    SocketBIO *io = buffered_method ? lib.BIO_get_data(bio) : NULL;
    int more = io && io->group == FIRST_WRITE;
    int sent = (int)send(io ? io->fd : bio_fd(bio), data, (size_t)length,
                         MSG_NOSIGNAL | (more ? MSG_MORE : 0));
    if (sent > 0 && io) {
        io->wrote = 1;
        io->group = more ? NEED_PUSH : SINGLE;
    }
    if (sent < 0 && (errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR)) {
        int saved = errno;
        lib.BIO_set_flags(bio, RETRY_WRITE);
        errno = saved;
    }
    return sent;
}
static long output_control(BIO *bio, int cmd, long arg, void *dest) {
    (void)arg;
    if (buffered_method && (cmd == AT_EOF || cmd == PENDING)) {
        SocketBIO *in = lib.BIO_get_data(bio);
        return cmd == AT_EOF ? in->eof : in->pending;
    }
    if (cmd == FLUSH) return 1; // no user-space buffer
    if (cmd != GET_FD) return 0;
    int fd = bio_fd(bio);
    if (dest) *(int *)dest = fd;
    return fd;
}
static int init_output(void) {
    int type = lib.BIO_get_new_index();
    if (type < 0) return 0;
    BIO_METHOD *m = lib.BIO_meth_new(type | 0x0500, "Superdeep socket");
    if (!m) return 0;
    int duplex = set_bio_read && set_bio_destroy;
    if (!lib.BIO_meth_set_write(m, output_write) || !lib.BIO_meth_set_ctrl(m, output_control) ||
        (duplex && (!set_bio_read(m, socket_read) || !set_bio_destroy(m, destroy_input)))) {
        lib.BIO_meth_free(m);
        return 0;
    }
    buffered_method = duplex;
    output_method = m;
    return 1;
}
static BIO *new_output(int fd) {
    BIO *bio = lib.BIO_new(output_method);
    if (!bio) return NULL;
    if (buffered_method) {
        SocketBIO *in = malloc(sizeof *in);
        if (!in) { lib.BIO_free(bio); return NULL; }
        in->fd = fd;
        in->offset = in->pending = in->eof = 0;
        in->wrote = in->group = 0;
        lib.BIO_set_data(bio, in);
    } else {
        lib.BIO_set_data(bio, (void *)((intptr_t)fd + 1));
    }
    lib.BIO_set_init(bio, 1);
    return bio;
}
#endif

static int trace_phases;
static int64_t phase_ns(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}
static int64_t cpu_ns(void) {
    struct timespec t;
    return clock_gettime(CLOCK_THREAD_CPUTIME_ID, &t) ? 0 :
        (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}
#ifdef __linux__
// Only accept an explicit trusted adapter. Its provider symbols are hidden.
// The table is published exactly once and its shared object stays resident.
static int load_aws_lc(const char *path) {
    if (path[0] != '/') return 0;
    void *adapter = dlopen(path, RTLD_NOW | RTLD_LOCAL);
    if (!adapter) return 0;
    const SdeepTLS *(*init)(size_t) = dlsym(adapter, "sdeep_aws_lc_v1");
    const SdeepTLS *api = init ? init(sizeof lib) : NULL;
    if (api) {
#define REQUIRE_PROC(ret, name, args) if (!api->name) goto invalid;
        SSL_API(REQUIRE_PROC)
        CRYPTO_API(REQUIRE_PROC)
#undef REQUIRE_PROC
        lib = *api;
        aws_loaded = 1;
        return 1;
    }
invalid:
    dlclose(adapter);
    return 0;
}
#endif

static void load_libraries(void) {
    const char *trace = getenv("SDEEP_TLS_TRACE");
    trace_phases = trace && strcmp(trace, "1") == 0;
    const char *ssl = getenv("SDEEP_OPENSSL_LIB");
    const char *crypto = getenv("SDEEP_OPENSSL_CRYPTO_LIB");
    const char *aws = getenv("SDEEP_AWS_LC_LIB");
    if (aws) {
        unavailable_message = "AWS-LC unavailable or conflicting TLS settings";
#ifdef __linux__
        if (!ssl && !crypto && !getenv("OPENSSL_CONF")) loaded = load_aws_lc(aws);
#endif
        if (trace_phases && loaded) fprintf(stderr, "sdeep-tls provider=aws-lc\n");
        return;
    }
#ifdef __APPLE__
#define SSL_NAME "libssl.3.dylib"
#define CRYPTO_NAME "libcrypto.3.dylib"
#else
#define SSL_NAME "libssl.so.3"
#define CRYPTO_NAME "libcrypto.so.3"
#endif
    const char *pairs[][2] = {
#ifdef __APPLE__
        {"/opt/homebrew/opt/openssl@3/lib/" SSL_NAME, "/opt/homebrew/opt/openssl@3/lib/" CRYPTO_NAME},
        {"/usr/local/opt/openssl@3/lib/" SSL_NAME, "/usr/local/opt/openssl@3/lib/" CRYPTO_NAME},
#endif
        {SSL_NAME, CRYPTO_NAME},
    };
    if ((ssl && !*ssl) || (crypto && !*crypto)) return;
    if (ssl) {
        const char *slash = strrchr(ssl, '/');
        char sibling[4096];
        if (!crypto && slash) {
            size_t prefix = (size_t)(slash - ssl) + 1;
            if (prefix > sizeof sibling - sizeof CRYPTO_NAME) return;
            memcpy(sibling, ssl, prefix);
            memcpy(sibling + prefix, CRYPTO_NAME, sizeof CRYPTO_NAME);
        }
        loaded = load_pair(ssl, crypto ? crypto : slash ? sibling : CRYPTO_NAME, crypto != NULL);
        return;
    }
    for (size_t i = 0; !loaded && i < sizeof pairs / sizeof pairs[0]; ++i)
        loaded = load_pair(pairs[i][0], crypto ? crypto : pairs[i][1], crypto != NULL);
}

static void load(void) {
    load_libraries();
#ifdef __linux__
    if (loaded && !init_output()) loaded = 0;
#endif
}

// A lease serializes access to one SSL object without holding a global lock
// during I/O. Never expose pointers or reuse a closed handle.
typedef struct {
    int fd, broken, side;
    CTX *listener, *client;
    SSL *ssl;
    int64_t suspended;
#ifdef __linux__
    SocketBIO *output; // Borrowed until SSL_free under the same lease.
#endif
} Socket;
enum { N = 1024, MAX_IO = 16777216 };
// Slots with different owners can make progress independently. Only
// publication needs the serial lock. It always takes that lock first.
// Keep a generation across slot reuse, including close and cancellation.
static struct { int64_t id, token, generation; int busy; Socket sock; } slots[N];
static int64_t serial;
static pthread_mutex_t serial_lock = PTHREAD_MUTEX_INITIALIZER;
typedef struct { _Alignas(64) pthread_mutex_t mutex; } Stripe;
#define FOUR_LOCKS {PTHREAD_MUTEX_INITIALIZER}, {PTHREAD_MUTEX_INITIALIZER}, \
                   {PTHREAD_MUTEX_INITIALIZER}, {PTHREAD_MUTEX_INITIALIZER}
static Stripe stripes[] = {FOUR_LOCKS, FOUR_LOCKS, FOUR_LOCKS, FOUR_LOCKS};
#undef FOUR_LOCKS

static pthread_mutex_t *slot_lock(int i) {
    return &stripes[i % (sizeof stripes / sizeof stripes[0])].mutex;
}

static void dispose(Socket *s) {
    if (s->ssl) {
        if (!s->broken) lib.SSL_shutdown(s->ssl);
        lib.SSL_free(s->ssl);
    }
    if (s->listener) lib.SSL_CTX_free(s->listener);
    if (s->client) lib.SSL_CTX_free(s->client);
    if (s->fd >= 0) close(s->fd);
}

static char *reply(int64_t *size, char tag, const char *text) {
    size_t n = strlen(text);
    char *r = malloc(n + 1);
    if (r) { r[0] = tag; memcpy(r + 1, text, n); *size = n + 1; }
    return r;
}
#define ERR(msg) reply(size, '-', msg)
static char *number(int64_t *size, int64_t n) {
    char buf[32];
    snprintf(buf, sizeof buf, "%lld", (long long)n);
    return reply(size, '+', buf);
}

static char *publish(int64_t *size, Socket s) {
    // Avoid allocator and formatting work under the serial lock.
    // '+' and at most 19 digits plus the terminator.
    char *r = malloc(21);
    if (!r) { dispose(&s); return NULL; }
    pthread_mutex_lock(&serial_lock);
    for (int k = 0; k < N && serial < INT64_MAX; ++k) {
        int64_t id = ++serial;
        int i = id % N;
        pthread_mutex_lock(slot_lock(i));
        if (slots[i].id) {
            pthread_mutex_unlock(slot_lock(i));
            continue;
        }
        slots[i].id = id;
        slots[i].sock = s;
        pthread_mutex_unlock(slot_lock(i));
        pthread_mutex_unlock(&serial_lock);
        *size = snprintf(r, 21, "+%lld", (long long)id);
        return r;
    }
    pthread_mutex_unlock(&serial_lock);
    free(r);
    dispose(&s);
    return ERR("transport handle limit");
}

static int64_t now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (int64_t)t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

static int ready(int fd, int events, int64_t end) {
    struct pollfd p = {fd, events, 0};
    for (;;) {
        int64_t left = end - now();
        if (left <= 0) return 0;
        int rc = poll(&p, 1, (int)left);
        if (rc >= 0 || errno != EINTR) return rc > 0;
    }
}

static int configure(int fd, int duplicate) {
    // The first application write may follow the final TLS flight without
    // an intervening read. Never hold it for the peer's delayed ACK.
    int yes = 1;
    if (setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &yes, sizeof yes)) return 0;
#ifdef SO_NOSIGPIPE
    if (setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &yes, sizeof yes)) return 0;
#endif
    // F_DUPFD_CLOEXEC already installed the descriptor flag.
    return (duplicate || fcntl(fd, F_SETFD, FD_CLOEXEC) == 0) &&
           fcntl(fd, F_SETFL, O_NONBLOCK) == 0;
}

static int tcp(char *host, int port, int server, int64_t end) {
    struct addrinfo hint = {.ai_socktype = SOCK_STREAM}, *list;
    char service[8];
    snprintf(service, sizeof service, "%d", port);
    if (getaddrinfo(host, service, &hint, &list)) return -1;
    int fd = -1;
    for (struct addrinfo *p = list; p; p = p->ai_next) {
        fd = socket(p->ai_family, p->ai_socktype, p->ai_protocol);
        if (fd < 0) continue;
        if (configure(fd, 0)) {
            if (server) {
                int yes = 1;
                setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, sizeof yes);
                if (!bind(fd, p->ai_addr, p->ai_addrlen) && !listen(fd, 128)) break;
            } else if (now() < end) {
                if (!connect(fd, p->ai_addr, p->ai_addrlen)) break;
                int err = 0;
                socklen_t len = sizeof err;
                if (errno == EINPROGRESS && ready(fd, POLLOUT, end) &&
                    !getsockopt(fd, SOL_SOCKET, SO_ERROR, &err, &len) && !err) break;
            }
        }
        close(fd);
        fd = -1;
    }
    freeaddrinfo(list);
    return fd;
}

static int retry(Socket *s, int error, int64_t end) {
    // SSL_ERROR_WANT_READ / SSL_ERROR_WANT_WRITE
    return (error == 2 || error == 3) && ready(s->fd, error == 2 ? POLLIN : POLLOUT, end);
}

static int setup(Socket *s, CTX *ctx, char *name) {
    s->broken = 1;
    s->ssl = lib.SSL_new(ctx);
    if (!s->ssl) return 0;
#ifdef __linux__
    BIO *out = new_output(s->fd);
    if (!out) return 0;
    // SSL_set_bio takes one reference for identical pointers on a new SSL.
    // Older and explicitly selected adapters keep their own input BIO.
    // SSL_get_mode on this connection. SSL_CTX_get_mode can write to the
    // shared context while another worker is inside SSL_new.
    int duplex = buffered_method && set_bio_read && (lib.SSL_ctrl(s->ssl, 33, 0, NULL) & 4);
    BIO *in = duplex ? out : lib.BIO_new_socket(s->fd, 0); // BIO_NOCLOSE
    if (!in) {
        lib.BIO_free(out);
        return 0;
    }
    lib.SSL_set_bio(s->ssl, in, out);
    if (duplex) s->output = lib.BIO_get_data(out);
#else
    if (!lib.SSL_set_fd(s->ssl, s->fd)) return 0;
#endif
    if (name) {
        PARAM *param = lib.SSL_get0_param(s->ssl);
        unsigned char ip[16];
        if (!param || !*name) return 0;
        if (inet_pton(AF_INET, name, ip) == 1 || inet_pton(AF_INET6, name, ip) == 1) {
            if (!lib.X509_VERIFY_PARAM_set1_ip_asc(param, name)) return 0;
        } else {
            // SSL_set_tlsext_host_name is a macro for SSL_CTRL_SET_TLSEXT_HOSTNAME.
            if (!lib.SSL_ctrl(s->ssl, 55, 0, name) ||
                !lib.X509_VERIFY_PARAM_set1_host(param, name, 0)) return 0;
        }
    }
    return 1;
}
static int handshake(Socket *s, CTX *ctx, char *name, int64_t end) {
    if (!setup(s, ctx, name)) return 0;
    for (;;) {
        lib.ERR_clear_error();
        int rc = name ? lib.SSL_connect(s->ssl) : lib.SSL_accept(s->ssl);
        if (rc == 1) break;
        if (!retry(s, lib.SSL_get_error(s->ssl, rc), end)) return 0;
    }
    if (name && lib.SSL_get_verify_result(s->ssl) != 0) return 0;
    s->broken = 0;
    return 1;
}

// Never let PEM loading fall back to an interactive passphrase prompt.
static int no_password(char *buf, int len, int writing, void *user) {
    (void)buf; (void)len; (void)writing; (void)user;
    return -1;
}

static char *start(int op, char *host, int port, char *b, char *c, int64_t end, int64_t *size) {
    int shared = op == 22 || op == 23;
    int server = op == 1 || op == 13 || shared;
    Socket s = {.fd = -1};
    CTX *ctx = NULL;
    const char *error = "TLS configuration failed";
    if (op != 7) {
        pthread_once(&once, load);
        if (!loaded) return ERR(unavailable_message);
        lib.ERR_clear_error();
        ctx = lib.SSL_CTX_new(server ? lib.TLS_server_method() : lib.TLS_client_method());
        // SSL_CTRL_SET_MIN_PROTO_VERSION, TLS1_2_VERSION
        if (!ctx || !lib.SSL_CTX_ctrl(ctx, 123, 0x0303, NULL)) goto fail;
#ifdef __linux__
        // Client and server sockets remain nonblocking through close.
        // The provider can collect nearby handshake and application records
        // in one read. Require AUTO_RETRY on OpenSSL so buffered application
        // data cannot be stranded behind control records. An older AWS-LC
        // adapter can ignore this hint.
        if (aws_loaded || (lib.SSL_CTX_ctrl(ctx, 33, 0, NULL) & 4))
            lib.SSL_CTX_ctrl(ctx, 41, 1, NULL);
#endif
        if (server) {
            if ((op == 13 || op == 23) && !lib.SSL_CTX_set_num_tickets(ctx, 0)) goto fail;
            error = "invalid TLS certificate or private key";
            lib.SSL_CTX_set_default_passwd_cb(ctx, no_password);
            if (!lib.SSL_CTX_use_certificate_chain_file(ctx, b) ||
                !lib.SSL_CTX_use_PrivateKey_file(ctx, c, 1) || !lib.SSL_CTX_check_private_key(ctx)) goto fail;
        } else {
            lib.SSL_CTX_set_verify(ctx, 1, NULL); // SSL_VERIFY_PEER
            error = "cannot load CA trust store";
            if (!(*c ? lib.SSL_CTX_load_verify_locations(ctx, c, NULL) :
                       lib.SSL_CTX_set_default_verify_paths(ctx))) goto fail;
        }
    }
    if (shared) {
        s.listener = ctx;
        return publish(size, s);
    }
    if (op == 10) {
        s.client = ctx;
        return publish(size, s);
    }
    error = "TCP listen or connect failed or timed out";
    s.fd = tcp(host, port, server, end);
    if (s.fd < 0) goto fail;
    if (server) s.listener = ctx;
    else if (ctx) {
        error = "TLS handshake, certificate or hostname verification failed or timed out";
        if (!handshake(&s, ctx, b, end)) goto fail;
        lib.SSL_CTX_free(ctx);
    }
    return publish(size, s);
fail:
    dispose(&s);
    if (ctx) lib.SSL_CTX_free(ctx);
    return ERR(error);
}

static char *operate(Socket *s, int op, const char *data, int64_t count,
                     int64_t end, int64_t *size) {
    if (op == 5 || op == 9 || op == 12) {
        dispose(s);
        return reply(size, '+', "");
    }
    if (op == 6) {
        struct sockaddr_storage addr;
        socklen_t len = sizeof addr;
        if (getsockname(s->fd, (struct sockaddr *)&addr, &len)) return ERR("port unavailable");
        if (addr.ss_family == AF_INET && len >= sizeof(struct sockaddr_in))
            return number(size, ntohs(((struct sockaddr_in *)&addr)->sin_port));
        if (addr.ss_family == AF_INET6 && len >= sizeof(struct sockaddr_in6))
            return number(size, ntohs(((struct sockaddr_in6 *)&addr)->sin6_port));
        return ERR("unsupported listener address");
    }
    if (op == 2) {
        Socket peer = {.fd = -1};
        while (ready(s->fd, POLLIN, end)) {
            peer.fd = accept(s->fd, NULL, NULL);
            if (peer.fd >= 0) break;
            if (errno != EINTR && errno != EAGAIN) break;
        }
        if (peer.fd < 0) return ERR("accept failed or timed out");
        if (!configure(peer.fd, 0) || !handshake(&peer, s->listener, NULL, end)) {
            dispose(&peer);
            return ERR("TLS accept handshake failed or timed out");
        }
        return publish(size, peer);
    }
    if (op == 8) return reply(size, '+', s->ssl ? lib.SSL_get_version(s->ssl) : "TCP");
    int reading = op == 3;
    if (s->broken || count < reading || count > MAX_IO) return ERR("invalid connection or I/O size");
    char *buf = reading ? malloc(count + 1) : NULL;
    if (reading && !buf) return NULL;
    int done = 0;
    while (done < count) {
        int rc;
        if (s->ssl) {
            lib.ERR_clear_error();
            rc = reading ? lib.SSL_read(s->ssl, buf + 1, count) :
                           lib.SSL_write(s->ssl, data + done, count - done);
            if (rc <= 0) {
                int err = lib.SSL_get_error(s->ssl, rc);
                if (reading && err == 6) break; // authenticated close_notify
                if (retry(s, err, end)) continue;
                goto fail;
            }
        } else {
            rc = reading ? recv(s->fd, buf + 1, count, 0) : send(s->fd, data + done, count - done, SEND_FLAGS);
            if (rc < 0) {
                if (errno == EINTR) continue;
                if (errno == EAGAIN && ready(s->fd, reading ? POLLIN : POLLOUT, end)) continue;
                goto fail;
            }
            if (!reading && !rc) goto fail;
        }
        done += rc;
        if (reading) break;
    }
    if (!reading) return number(size, done);
    buf[0] = '+';
    *size = done + 1;
    return buf;
fail:
    free(buf);
    s->broken = 1;
    return ERR("transport I/O failed or timed out");
}

static int string(char *dest, size_t cap, const char *p, int64_t n) {
    if ((uint64_t)n >= cap || (n && memchr(p, 0, n))) return 0;
    if (n) memcpy(dest, p, n);
    dest[n] = 0;
    return 1;
}

// 14/15 adopt a duplicate of an async TCP fd. The original remains with
// the reactor until its owner closes it. SSL_new retains the configuration.
// 16 duplicates a listener for the lifetime of one async accept.
static char *adopt(Socket *s, int op, const char *a, int64_t al, int64_t fd, int64_t *size) {
    if (op == 16) {
        int copy = fcntl(s->fd, F_DUPFD_CLOEXEC, 0);
        if (copy < 0) return ERR("listener unavailable");
        char *r = number(size, copy);
        if (!r) close(copy);
        return r;
    }
    char name[256];
    if (fd < 0 || fd > INT32_MAX || (op == 14 && (!al || al > 253 ||
        !string(name, sizeof name, a, al) || name[0] == '.'))) return ERR("invalid TLS peer");
    Socket peer = {.fd = fcntl((int)fd, F_DUPFD_CLOEXEC, 0), .side = op};
    if (peer.fd < 0 || !configure(peer.fd, 1) || !setup(&peer, op == 14 ? s->client : s->listener,
                                                    op == 14 ? name : NULL)) {
        dispose(&peer);
        return ERR("TLS setup failed");
    }
    return publish(size, peer);
}

// Exactly one OpenSSL operation per entry. A negative continuation token
// keeps the slot leased across suspension. Cancellation poisons the stream
// and releases the lease, so it remains possible to close the connection.
static char *progress(int op, int64_t id, const char *data, int64_t len, int64_t count, int64_t *size) {
    if (!id || id == INT64_MIN) return ERR("invalid TLS handle");
    int i = (id < 0 ? -id : id) % N;
    pthread_mutex_lock(slot_lock(i));
    Socket *s = &slots[i].sock;
    if (id < 0 ? (slots[i].token != id || (slots[i].busy != op && op != 21)) :
        (slots[i].id != id || slots[i].busy || op == 21 || !s->ssl ||
        (op <= 18 ? s->side != op - 3 : s->broken))) {
        pthread_mutex_unlock(slot_lock(i));
        return ERR("closed, busy or invalid TLS handle");
    }
    slots[i].busy = op;
    slots[i].token = 0;
    pthread_mutex_unlock(slot_lock(i));
    char *result = NULL, *buf = NULL;
    int rc = 0, wait = 0;
    int64_t provider = 0;
    int64_t started = trace_phases ? phase_ns() : 0;
    int64_t cpu = trace_phases ? cpu_ns() : 0;
    if (op == 21 || (op == 19 && (count < 1 || count > MAX_IO)) ||
        (op == 20 && len > MAX_IO)) goto failed;
    if (op == 19 && !(buf = malloc(count + 1))) goto failed;
    lib.ERR_clear_error();
    if (op == 17) rc = lib.SSL_connect(s->ssl);
    if (op == 18) {
        if (trace_phases) provider = cpu_ns();
#ifdef __linux__
        begin_flight(s->output);
#endif
        rc = lib.SSL_accept(s->ssl);
#ifdef __linux__
        end_flight(s->output);
#endif
        if (trace_phases) {
            // Preserve the socket error until SSL_get_error consumes it.
            int saved = errno;
            provider = cpu_ns() - provider;
            errno = saved;
        }
    }
    if (op == 19) rc = lib.SSL_read(s->ssl, buf + 1, count);
    if (op == 20) rc = len ? lib.SSL_write(s->ssl, data, (int)len) : 1;
    if (rc <= 0) {
        int err = lib.SSL_get_error(s->ssl, rc);
        if (err == 2 || err == 3) {
            wait = err;
            goto done;
        }
        if (op != 19 || err != 6) goto failed;
        rc = 0;
    }
    if (op == 17 && lib.SSL_get_verify_result(s->ssl) != 0) goto failed;
    if (op <= 18) { s->broken = 0; s->side = 0; }
    if (op == 19) {
        buf[0] = '+';
        *size = rc + 1;
        result = buf;
        buf = NULL;
    } else result = number(size, op == 20 && !len ? 0 : rc);
    goto done;
failed:
    s->broken = 1;
    s->side = 0;
    result = ERR("TLS handshake, verification or I/O failed");
done:
    // Include each continuation, excluding time asleep in the reactor.
    // No credentials, addresses, payloads or session keys are logged.
    if (trace_phases) {
        int64_t end = phase_ns(), used = cpu_ns() - cpu;
        fprintf(stderr, "sdeep-tls op=%d wait=%d ok=%d resumed=%d ns=%lld cpu_ns=%lld provider_ns=%lld suspended_ns=%lld\n",
                op, wait, !s->broken && !wait, id < 0, (long long)(end - started),
                (long long)used, (long long)provider, (long long)(s->suspended ? started - s->suspended : 0));
        s->suspended = wait ? phase_ns() : 0;
    }
    free(buf);
    // The lease is still exclusive here. Snapshot the descriptor and
    // prepare the reply before publishing the single-use continuation.
    int fd = s->fd;
    char *next = wait ? malloc(40) : NULL;
    int64_t token = 0;
    pthread_mutex_lock(slot_lock(i));
    if (next && slots[i].generation < INT64_MAX/N - 1) {
        token = -(++slots[i].generation*N+i);
        slots[i].token = token;
    } else {
        if (!result) s->broken = 1;
        slots[i].busy = 0;
    }
    pthread_mutex_unlock(slot_lock(i));
    if (token) {
        *size = snprintf(next, 40, "%c%d %lld", wait == 2 ? 'R' : 'W', fd, (long long)token);
        return next;
    }
    free(next);
    return result;
}

static char *call(int64_t op, int64_t id, const char *a, int64_t al, const char *b,
                  int64_t bl, const char *c, int64_t cl, int64_t n, int64_t ms, int64_t *size) {
    if (op == 22 || op == 23) {
        char cert[4096], key[4096];
        if (!string(cert, sizeof cert, b, bl) || !string(key, sizeof key, c, cl))
            return ERR("invalid server configuration");
        return start((int)op, NULL, 0, cert, key, 0, size);
    }
    if (op >= 17 && op <= 21) return progress(op, id, a, al, n, size);
    if (op < 0 || op > 16 || ms <= 0 || ms > INT32_MAX) return ERR("invalid operation or timeout");
    int64_t end = now() + ms;
    char host[256], name[4096], file[4096];
    if (op == 10) {
        if (!string(file, sizeof file, c, cl)) return ERR("invalid CA path");
        return start(op, NULL, 0, NULL, file, end, size);
    }
    if (op == 0 || op == 1 || op == 7 || op == 11 || op == 13) {
        if (!al || !string(host, sizeof host, a, al) || !string(name, sizeof name, b, bl) ||
            !string(file, sizeof file, c, cl) || n < (op != 1 && op != 13) || n > 65535 ||
            ((op == 0 || op == 11) && (!bl || bl > 253 || name[0] == '.'))) return ERR("invalid address or path");
        if (op != 11) return start(op, host, n, name, file, end, size);
    }
    if (id <= 0) return ERR("invalid handle");
    int i = id % N;
    pthread_mutex_lock(slot_lock(i));
    Socket *s = &slots[i].sock;
    if (slots[i].id != id || slots[i].busy || !!s->client != (op == 11 || op == 12 || op == 14) ||
        !!s->listener != (op == 2 || op == 6 || op == 9 || op == 15 || op == 16)) {
        pthread_mutex_unlock(slot_lock(i));
        return ERR("closed, busy or invalid handle");
    }
    // Handshake state belongs to each accepted peer. Pin the immutable
    // server context while the worker duplicates its own accepted fd.
    if (op == 15 && s->fd == -1) {
        Socket local = {.fd = -1, .listener = s->listener};
        int retained = lib.SSL_CTX_up_ref(local.listener);
        pthread_mutex_unlock(slot_lock(i));
        if (!retained) return ERR("server configuration unavailable");
        char *result = adopt(&local, op, a, al, n, size);
        lib.SSL_CTX_free(local.listener);
        return result;
    }
    slots[i].busy = 1;
    pthread_mutex_unlock(slot_lock(i));
    char *r;
    if (op >= 14) r = adopt(s, op, a, al, n, size);
    else if (op == 11) {
        // Only the trust configuration is shared. Every new socket gets a
        // fresh SSL, fresh peer identity checks and its own deadline.
        Socket peer = {.fd = tcp(host, (int)n, 0, end)};
        if (peer.fd < 0) r = ERR("TCP connect failed or timed out");
        else if (!handshake(&peer, s->client, name, end)) {
            dispose(&peer);
            r = ERR("TLS handshake, certificate or hostname verification failed or timed out");
        } else r = publish(size, peer);
    } else r = operate(s, op, a, op == 4 ? al : n, end, size);
    pthread_mutex_lock(slot_lock(i));
    if (op == 5 || op == 9 || op == 12) slots[i].id = 0;
    slots[i].busy = 0;
    pthread_mutex_unlock(slot_lock(i));
    return r;
}

char *sdt_call(int64_t op, int64_t id, const char *a, int64_t al, const char *b, int64_t bl,
               const char *c, int64_t cl, int64_t n, int64_t ms,
               int64_t *size) {
    *size = 0;
    // Adoption only duplicates the descriptor and constructs a fresh
    // SSL. It cannot transmit, even on cleanup of the unhandshaken peer.
    if (op == 14 || op == 15 || op == 16 || op == 22 || op == 23) {
        pthread_once(&once, load);
        int64_t start = trace_phases ? phase_ns() : 0;
        char *result = call(op, id, a, al, b, bl, c, cl, n, ms, size);
        if (start)
            fprintf(stderr, "sdeep-tls op=%lld wait=0 ok=%d ns=%lld\n",
                    (long long)op, result && result[0] == '+', (long long)(phase_ns() - start));
        return result;
    }
    return call(op, id, a, al, b, bl, c, cl, n, ms, size);
}
