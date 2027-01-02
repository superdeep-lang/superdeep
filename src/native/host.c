// POSIX adapters for the development backend. Strings have
// an aligned byte count followed by inline bytes, with no NUL terminator.
#define _GNU_SOURCE
#define _DARWIN_C_SOURCE
#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <fcntl.h>
#ifdef __linux__
#include <sched.h>
#endif
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

typedef int64_t I;
typedef struct { size_t n; char data[]; } Text;
extern _Noreturn void sd_io_error(void);

static char *path(const Text *s) {
    if (s->n > INT64_MAX || memchr(s->data, 0, s->n)) return NULL;
    char *name = malloc(s->n + 1);
    if (name) {
        memcpy(name, s->data, s->n);
        name[s->n] = 0;
    }
    return name;
}

I sd_file_size(I fd) {
    if (fd < 0 || fd > INT32_MAX) sd_io_error();
    struct stat st;
    return !fstat((int)fd, &st) && S_ISREG(st.st_mode) ? st.st_size : -1;
}

I sd_os_sync(I fd) {
    if (fd < 0 || fd > INT32_MAX) return -1;
    int rc;
    do rc = fsync((int)fd); while (rc < 0 && errno == EINTR);
    return rc;
}

static I store(const Text *file, const Text *s, I append, int durable) {
    char *name = path(file);
    if (!name) return -1;
    int flags = O_WRONLY | O_CREAT | (append ? O_APPEND : durable ? O_EXCL : O_TRUNC);
    int fd;
    do fd = open(name, flags, 0666); while (fd < 0 && errno == EINTR);
    free(name);
    if (fd < 0) return -1;
    size_t done = 0;
    while (done < s->n) {
        size_t left = s->n - done;
        ssize_t n = write(fd, s->data + done, left > 1048576 ? 1048576 : left);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) break;
        done += (size_t)n;
    }
    int ok = !durable || sd_os_sync(fd) == 0;
    return close(fd) == 0 && ok && done == s->n ? (I)done : -1;
}

I sd_os_store(const Text *file, const Text *s, I append) {
    return store(file, s, append, 0);
}
I sd_os_store_sync(const Text *file, const Text *s, I append) {
    return store(file, s, append, 1);
}

I sd_os_stat(const Text *file) {
    char *name = path(file);
    if (!name) return -1;
    struct stat st;
    int rc;
    do rc = stat(name, &st); while (rc < 0 && errno == EINTR);
    free(name);
    return rc < 0 ? -1 : S_ISDIR(st.st_mode) ? 2 : S_ISREG(st.st_mode) ? 1 : 0;
}
I sd_os_mkdir(const Text *file) {
    char *name = path(file);
    if (!name) return -1;
    int rc;
    do rc = mkdir(name, 0777); while (rc < 0 && errno == EINTR);
    free(name);
    return rc;
}
I sd_os_remove(const Text *file) {
    char *name = path(file);
    if (!name) return -1;
    int rc;
    do rc = remove(name); while (rc < 0 && errno == EINTR);
    free(name);
    return rc;
}
I sd_os_rename(const Text *a, const Text *b) {
    char *from = path(a), *to = path(b);
    int rc = -1;
    if (from && to) {
        do rc = rename(from, to); while (rc < 0 && errno == EINTR);
    }
    free(from);
    free(to);
    return rc;
}

I sd_os_clock(I mono) {
    struct timespec t;
    if (clock_gettime(mono ? CLOCK_MONOTONIC : CLOCK_REALTIME, &t)) sd_io_error();
    return mono ? t.tv_sec * 1000000000LL + t.tv_nsec : t.tv_sec * 1000LL + t.tv_nsec / 1000000;
}
void sd_os_sleep(I ms) {
    struct timespec t = {ms / 1000, (ms % 1000) * 1000000};
    while (nanosleep(&t, &t)) {
        if (errno != EINTR) sd_io_error();
    }
}

// User functions pass binary64 as one raw word. Only these libc boundaries
// need the platform floating-point ABI, including the variadic format call.
#include <locale.h>
#include <math.h>
#ifdef __APPLE__
#include <xlocale.h>
#endif
extern Text *sd_copy_bytes(const char *, I);
extern void *sd_words(size_t);
extern size_t *sd_field(void *, size_t);
extern void sd_text(const Text *);

#include <pthread.h>
static pthread_once_t locale_once = PTHREAD_ONCE_INIT;
static locale_t numeric_locale;
static void init_locale(void) {
    numeric_locale = newlocale(LC_NUMERIC_MASK, "C", (locale_t)0);
}
static locale_t numeric(void) {
    pthread_once(&locale_once, init_locale);
    if (!numeric_locale) sd_io_error();
    return numeric_locale;
}

void *sd_try_float(const Text *s) {
    void *result = sd_words(2);
    char *text = path(s);
    if (!text) return result;
    char *end;
    double x = strtod_l(text, &end, numeric());
    if (end != text && end == text + s->n && isfinite(x)) {
        *sd_field(result, 0) = 1;
        memcpy(sd_field(result, 1), &x, sizeof(x));
    }
    free(text);
    return result;
}

Text *sd_float_string(uint64_t raw) {
    double x;
    memcpy(&x, &raw, sizeof(x));
    char buf[64];
    locale_t old = uselocale(numeric());
    if (!old) sd_io_error();
    int n = snprintf(buf, sizeof(buf), "%.17g", x);
    if (!uselocale(old) || n < 0 || (size_t)n >= sizeof(buf)) sd_io_error();
    return sd_copy_bytes(buf, n);
}
void sd_float_print(uint64_t raw) {
    sd_text(sd_float_string(raw));
}

static void *optional(const char *s) {
    void *result = sd_words(2);
    if (s) {
        *sd_field(result, 0) = 1;
        *sd_field(result, 1) = (uintptr_t)sd_copy_bytes(s, strlen(s));
    }
    return result;
}
void *sd_os_getenv(const Text *key) {
    char *name = path(key);
    void *result = optional(name ? getenv(name) : NULL);
    free(name);
    return result;
}
void *sd_os_cwd(void) {
    char *cwd;
    do cwd = getcwd(NULL, 0); while (!cwd && errno == EINTR);
    void *result = optional(cwd);
    free(cwd);
    return result;
}

typedef union { uint64_t bits; double value; } Number;
uint64_t sd_sqrt(uint64_t x) {
    Number n = {.bits = x};
    n.value = sqrt(n.value);
    return n.bits;
}

typedef struct { size_t len, cap; uintptr_t *ptr; } Words;
typedef void (*Body)(size_t, uintptr_t, uintptr_t *);
typedef struct {
    Body body;
    uintptr_t input, *output;
    size_t start, stop;
} Range;
static _Thread_local int inside_range;
static void *run_range(void *arg) {
    Range *r = arg;
    ++inside_range;
    for (size_t i = r->start; i < r->stop; i++)
        r->body(i, r->input, &r->output[i]);
    --inside_range;
    return NULL;
}

// Each worker borrows the input and exactly one disjoint output range.
// A failed thread creation falls back to the caller for just that range.
// CPU-bound loops cap workers to the process's available CPU set; loops that
// may perform blocking I/O or IPC retain the full configured worker count.
static _Atomic size_t cached_cpus;
static size_t available_cpus(void) {
    size_t cached = atomic_load_explicit(&cached_cpus, memory_order_acquire);
    if (cached) return cached;
    size_t cpus = 0;
#ifdef __linux__
    cpu_set_t set;
    CPU_ZERO(&set);
    if (!sched_getaffinity(0, sizeof set, &set)) {
        int n = CPU_COUNT(&set);
        if (n > 0) cpus = (size_t)n;
    }
#endif
    if (!cpus) {
        long online = sysconf(_SC_NPROCESSORS_ONLN);
        cpus = online > 0 ? (size_t)online : 1;
    }
    atomic_store_explicit(&cached_cpus, cpus, memory_order_release);
    return cpus;
}

extern void sd_parallel_enter(void), sd_workers_leave(void);
void sd_parallel(Body body, uintptr_t input, Words **out, size_t workers, I cpu_bound) {
    size_t n = (*out)->len;
    if (!n) return;
    if (inside_range || !workers) workers = 1;
    if (cpu_bound && workers > 1) {
        size_t cpus = available_cpus();
        if (workers > cpus) workers = cpus;
    }
    if (workers > n) workers = n;
    if (workers > 64) workers = 64;
    if (workers == 1) {
        Range r = {body, input, (*out)->ptr, 0, n};
        run_range(&r);
        return;
    }
    sd_parallel_enter();
    Range ranges[64];
    pthread_t threads[64];
    size_t started = 0, start = 0;
    for (size_t i = 0; i < workers; ++i) {
        size_t end = start + n/workers + (i < n%workers);
        ranges[i] = (Range){body, input, (*out)->ptr, start, end};
        if (i+1 < workers && !pthread_create(&threads[started], NULL, run_range, &ranges[i]))
            ++started;
        else run_range(&ranges[i]);
        start = end;
    }
    for (size_t i = 0; i < started; ++i)
        if (pthread_join(threads[i], NULL)) abort();
    sd_workers_leave();
}

#include <netdb.h>
#include <arpa/inet.h>
#include <sys/socket.h>

static int setup_socket(int fd) {
    if (fcntl(fd, F_SETFD, FD_CLOEXEC)) return -1;
#ifdef SO_NOSIGPIPE
    int yes = 1;
    return setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &yes, sizeof yes);
#else
    return 0;
#endif
}

static I tcp(const Text *host, I port, int server, int shared) {
    if (port < 0 || port > 65535) return -1;
    char *name = path(host);
    if (!name) return -1;
    char service[6];
    snprintf(service, sizeof service, "%d", (int)port);
    struct addrinfo hint = {.ai_socktype = SOCK_STREAM}, *list = NULL;
    int rc;
    do rc = getaddrinfo(name, service, &hint, &list); while (rc == EAI_SYSTEM && errno == EINTR);
    free(name);
    if (rc) return -1;
    int fd = -1, yes = 1;
    for (struct addrinfo *a = list; a; a = a->ai_next) {
        do {
            fd = socket(a->ai_family, SOCK_STREAM, 0);
            if (fd >= 0) {
                if (!setup_socket(fd) &&
                    (server ? (!setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, sizeof yes) &&
                               (!shared || !setsockopt(fd, SOL_SOCKET, SO_REUSEPORT, &yes, sizeof yes)) &&
                               !bind(fd, a->ai_addr, a->ai_addrlen) && !listen(fd, 128))
                            : !connect(fd, a->ai_addr, a->ai_addrlen))) break;
                int saved = errno;
                close(fd);
                fd = -1;
                errno = saved;
            }
        } while (errno == EINTR);
        if (fd >= 0) break;
    }
    freeaddrinfo(list);
    return fd;
}
I sd_os_socket(const Text *host, I port, I server) { return tcp(host, port, server != 0, 0); }
I sd_os_listen_shared(const Text *host, I port) { return tcp(host, port, 1, 1); }
I sd_os_port(I fd) {
    if (fd < 0 || fd > INT32_MAX) return -1;
    struct sockaddr_storage addr;
    socklen_t n = sizeof addr;
    int rc;
    do rc = getsockname(fd, (struct sockaddr *)&addr, &n); while (rc && errno == EINTR);
    if (rc) return -1;
    if (addr.ss_family == AF_INET) return ntohs(((struct sockaddr_in *)&addr)->sin_port);
    if (addr.ss_family == AF_INET6) return ntohs(((struct sockaddr_in6 *)&addr)->sin6_port);
    return -1;
}
I sd_os_accept(I fd) {
    if (fd < 0 || fd > INT32_MAX) return -1;
    int peer;
    do peer = accept(fd, NULL, NULL); while (peer < 0 && errno == EINTR);
    if (peer < 0 || !setup_socket(peer)) return peer;
    close(peer);
    return -1;
}
I sd_os_send(I fd, const Text *message) {
    if (fd < 0 || fd > INT32_MAX) return -1;
    size_t off = 0;
    while (off < message->n) {
#ifdef __linux__
        int flags = MSG_NOSIGNAL;
#else
        int flags = 0;
#endif
        ssize_t n = send(fd, message->data + off, message->n - off, flags);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return -1;
        off += n;
    }
    return (I)off;
}

// Never pass a floating argument through the integer-only user ABI.
typedef union { uint32_t bits; float value; } Single;
uint64_t sd_math32(I op, uint64_t a, uint64_t b, uint64_t c) {
    Single x = {.bits=a}, y = {.bits=b}, z = {.bits=c};
    switch (op) {
    case 0: x.value = sqrtf(x.value); break;
    case 1: x.value = floorf(x.value); break;
    case 2: x.value = sinf(x.value); break;
    case 3: x.value = cosf(x.value); break;
    case 4: x.value = expf(x.value); break;
    case 5: x.value = fmaf(x.value,y.value,z.value); break;
    case 6: x.value = fminf(fmaxf(x.value,y.value),z.value); break;
    case 7: return isfinite(x.value) != 0;
    default: abort();
    }
    return x.bits;
}
uint64_t sd_math64(I op, uint64_t a, uint64_t b, uint64_t c) {
    Number x = {.bits=a}, y = {.bits=b}, z = {.bits=c};
    switch (op) {
    case 0: x.value = sqrt(x.value); break;
    case 1: x.value = floor(x.value); break;
    case 2: x.value = sin(x.value); break;
    case 3: x.value = cos(x.value); break;
    case 4: x.value = exp(x.value); break;
    case 5: x.value = fma(x.value,y.value,z.value); break;
    case 6: x.value = fmin(fmax(x.value,y.value),z.value); break;
    case 7: return isfinite(x.value) != 0;
    default: abort();
    }
    return x.bits;
}
Words *sd_v_fma(Words *x, Words *y, Words *z) {
    Words *out = sd_words(8);
    for (size_t i=0; i<8; ++i)
        out->ptr[i] = sd_math32(5, x->ptr[i], y->ptr[i], z->ptr[i]);
    return out;
}
Words *sd_v_sqrt(Words *x) {
    Words *out = sd_words(8);
    for (size_t i=0; i<8; ++i) out->ptr[i] = sd_math32(0, x->ptr[i], 0, 0);
    return out;
}
