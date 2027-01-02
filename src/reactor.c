// One ready queue, deadline heap and kernel event set per async entry.
// Only the scheduler reclaims frames, after the resume call has returned.
#ifdef __linux__
#define _GNU_SOURCE
#else
#define _DARWIN_C_SOURCE
#endif
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stddef.h>
#include <stdint.h>
#include <stdatomic.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>
#ifdef __APPLE__
#include <sys/event.h>
typedef struct kevent Event;
_Static_assert(sizeof(Event) == 32 && offsetof(Event, data) == 16 &&
                   offsetof(Event, udata) == 24,
               "unsupported Darwin kevent layout");
#else
#include <sys/epoll.h>
typedef struct epoll_event Event;
#endif

enum { SLEEP, ACCEPT, READ, WRITE, CONNECT, WAIT_READ, WAIT_WRITE };
enum { MAX_SOCKETS = 1024, MAX_TASKS = 65536, BATCH = 128, HANDOFFS = 15 };
typedef struct Task Task;
struct Task {
    Task *parent, *first, *prev, *next, *ready, *waiting;
    int joining, returned, cancelled;
    int op, fd, armed, handoffs;
    int64_t until, result, size, offset;
    size_t index;
    char *data;
    _Alignas(16) unsigned char frame[];
};
typedef struct {
    Task *head, *tail, **heap;
#ifdef __linux__
    Task *owed;
#endif
    size_t count, capacity, live;
    int kernel, sockets[MAX_SOCKETS], used, connecting, listener_ready;
} Loop;
static _Thread_local Loop *loop;
// The accept counter is shared only within one serve_on group. Workers
// wake the supervisor once at the threshold, then once per worker exit.
typedef void (*Entry)(void *, void *, int, int64_t, int64_t);
typedef struct {
    Entry entry;
    int id, fd, report, stop;
    int64_t context, limit, local_accepted;
    _Atomic int64_t *accepted;
} Worker;
static _Thread_local Worker *worker;
static _Thread_local int stopping;

static void notify(char byte) {
    ssize_t n;
    do
        n = write(worker->report, &byte, 1);
    while (n < 0 && errno == EINTR);
    if (n != 1)
        abort(); // the supervisor keeps the pipe open until join
}
extern void sda_resume(void *);

static void fatal(const char *why) {
    fprintf(stderr, "sdeep reactor: %s\n", why);
    exit(1);
}
static Task *task(void *p) { return (Task *)((char *)p - offsetof(Task, frame)); }
static int64_t now(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts))
        fatal("clock failed");
    return (int64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}
static void enqueue(Task *t) {
    t->handoffs = 0;
    t->ready = NULL;
    if (loop->tail)
        loop->tail->ready = t;
    else
        loop->head = t;
    loop->tail = t;
}
// Only a direct await can transfer the remainder of a readiness turn.
// Each transfer consumes one resume. Spawn, join, cancellation and fresh
// I/O go through the ordinary queue. Never run user code inside reclaim.
static void handoff(Task *from, Task *to) {
    int left = from->handoffs;
    from->handoffs = 0;
    if (!left || to->cancelled || !loop->head) {
        enqueue(to);
        return;
    }
    to->handoffs = left - 1;
    to->ready = loop->head;
    loop->head = to;
}
// One-based indices also mark tasks that are currently asleep or waiting for I/O.
static void put(size_t i, Task *t) {
    loop->heap[i] = t;
    t->index = i;
}
static void place(size_t i, Task *t) {
    Task **h = loop->heap;
    while (i > 1 && h[i / 2]->until > t->until) {
        put(i, h[i / 2]);
        i /= 2;
    }
    while (2 * i <= loop->count) {
        size_t j = 2 * i;
        if (j < loop->count && h[j + 1]->until < h[j]->until)
            ++j;
        if (t->until <= h[j]->until)
            break;
        put(i, h[j]);
        i = j;
    }
    put(i, t);
}
static void timer(Task *t) {
    if (loop->count == loop->capacity) {
        loop->capacity = loop->capacity ? 2 * loop->capacity : 16;
        loop->heap = realloc(loop->heap, (loop->capacity + 1) * sizeof(Task *));
        if (!loop->heap)
            fatal("timer allocation failed");
    }
    place(++loop->count, t);
}
static int watch(Task *t, int add) {
    int write_side = t->op == WAIT_WRITE || t->op == WRITE || t->op == CONNECT;
    int rc;
#ifdef __APPLE__
    Event ev;
    EV_SET(&ev, t->fd, write_side ? EVFILT_WRITE : EVFILT_READ,
           add ? EV_ADD | EV_ENABLE : EV_DELETE, 0, 0, t);
    do
        rc = kevent(loop->kernel, &ev, 1, NULL, 0, NULL);
    while (rc < 0 && errno == EINTR);
#else
    Event ev = {.events = write_side ? EPOLLOUT : EPOLLIN, .data.ptr = t};
#ifdef EPOLLEXCLUSIVE
    // Only the borrowed listener is shared across epoll sets. Other
    // registrations, including the shutdown pipe, must wake every waiter.
    if (add && worker && t->op == ACCEPT && t->fd == worker->fd)
        ev.events |= EPOLLEXCLUSIVE;
#endif
    for (;;) {
        rc = epoll_ctl(loop->kernel, add ? EPOLL_CTL_ADD : EPOLL_CTL_DEL, t->fd, &ev);
        if (rc == 0)
            break;
#ifdef EPOLLEXCLUSIVE
        if (errno == EINVAL && (ev.events & EPOLLEXCLUSIVE)) {
            ev.events &= ~EPOLLEXCLUSIVE; // kernels before 4.5
            continue;
        }
#endif
        if (errno != EINTR)
            break;
    }
#endif
    return rc;
}
static void complete(Task *t, int64_t result) {
    if (t->armed) {
        if (watch(t, 0) < 0 && errno != ENOENT && errno != EBADF)
            fatal("cannot disarm descriptor");
        t->armed = 0;
    }
    if (t->index) {
        size_t i = t->index;
        t->index = 0;
        Task *last = loop->heap[loop->count--];
        if (last != t)
            place(i, last);
    }
    if (t->op == READ && result < 0) {
        free(t->data);
        t->data = NULL;
    }
    if (t->op == CONNECT) {
        --loop->connecting;
        if (result < 0 && t->fd >= 0)
            close(t->fd);
    }
    if (result >= 0 && (t->op == ACCEPT || t->op == CONNECT))
        loop->sockets[loop->used++] = (int)result;
    t->result = result;
    enqueue(t);
#ifdef __linux__
    // A fresh turn is bounded even when it gets early dispatch.
    if (worker && !result && (t->op == WAIT_READ || t->op == WAIT_WRITE))
        t->handoffs = HANDOFFS;
#endif
}
static int configure(int fd) {
    int flags = fcntl(fd, F_GETFL);
    if (flags < 0 || (!(flags & O_NONBLOCK) && fcntl(fd, F_SETFL, flags | O_NONBLOCK) < 0))
        return -1;
    return fcntl(fd, F_SETFD, FD_CLOEXEC);
}
static int prepare(int fd) {
    if (configure(fd))
        return -1;
#ifdef __APPLE__
    int yes = 1;
    if (setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &yes, sizeof yes))
        return -1;
#endif
    return 0;
}
static void step(Task *t) {
    if (t->op == WAIT_READ || t->op == WAIT_WRITE) {
        if (t->armed) complete(t, 0);
        else if (watch(t, 1) < 0) complete(t, -1);
        else {
            t->armed = 1;
            timer(t);
        }
        return;
    }
    for (;;) {
        ssize_t n;
        if (t->op == ACCEPT) {
            if (loop->used + loop->connecting >= MAX_SOCKETS)
                break;
            if (stopping && worker && t->fd == worker->fd)
                break;
            // Let an idle worker take queued connections while this one
            // has work. Level-triggered registration also observes clients
            // already in the backlog. Never defer an armed accept again.
            if (!t->armed && worker && t->fd == worker->fd && (loop->head || loop->count)) {
                if (watch(t, 1) < 0)
                    break;
                t->armed = 1;
                timer(t);
                return;
            }
#ifdef __linux__
            n = accept4(t->fd, NULL, NULL, SOCK_NONBLOCK | SOCK_CLOEXEC);
#else
            n = accept(t->fd, NULL, NULL);
            if (n >= 0 && prepare((int)n) < 0) {
                close((int)n);
                break;
            }
#endif
            if (n >= 0 && worker && t->fd == worker->fd) {
                ++worker->local_accepted;
                if (atomic_fetch_add_explicit(worker->accepted, 1, memory_order_relaxed) + 1 ==
                    worker->limit)
                    notify('a');
            }
        } else if (t->op == CONNECT) {
            int err = 0;
            socklen_t len = sizeof err;
            if (getsockopt(t->fd, SOL_SOCKET, SO_ERROR, &err, &len) < 0 || err)
                break;
            n = t->fd;
        } else if (t->op == READ) {
            n = recv(t->fd, t->data, (size_t)t->size, 0);
        } else {
#ifdef __APPLE__
            int flags = 0;
#else
            int flags = MSG_NOSIGNAL;
#endif
            n = send(t->fd, t->data + t->offset, (size_t)(t->size - t->offset), flags);
            if (n > 0) {
                t->offset += n;
                if (t->offset < t->size) {
                    if (now() >= t->until)
                        break;
                    continue;
                }
                n = t->offset;
            } else if (!n && t->size)
                break;
        }
        if (n >= 0) {
            complete(t, n);
            return;
        }
        if (errno == EINTR)
            continue;
        if (errno != EAGAIN && errno != EWOULDBLOCK)
            break;
        if (!t->armed) {
            if (watch(t, 1) < 0)
                break;
            t->armed = 1;
            timer(t);
        }
        return;
    }
    complete(t, -1);
}
// No blocking name resolution on the event thread.
static void dial(Task *t, int64_t port, const char *ip, int64_t len) {
    ++loop->connecting;
    t->fd = -1;
    if (loop->used + loop->connecting > MAX_SOCKETS || port <= 0 || port > 65535 || len <= 0 ||
        len >= INET6_ADDRSTRLEN || memchr(ip, 0, (size_t)len))
        goto bad;
    char host[INET6_ADDRSTRLEN];
    memcpy(host, ip, (size_t)len);
    host[len] = 0;
    struct sockaddr_in a = {.sin_family = AF_INET, .sin_port = htons((uint16_t)port)};
    struct sockaddr_in6 b = {.sin6_family = AF_INET6, .sin6_port = htons((uint16_t)port)};
#ifdef __APPLE__
    a.sin_len = sizeof a;
    b.sin6_len = sizeof b;
#endif
    int v4 = inet_pton(AF_INET, host, &a.sin_addr) == 1;
    if (!v4 && inet_pton(AF_INET6, host, &b.sin6_addr) != 1)
        goto bad;
    t->fd = socket(v4 ? AF_INET : AF_INET6, SOCK_STREAM, 0);
    if (t->fd < 0 || prepare(t->fd))
        goto bad;
    if (!connect(t->fd, v4 ? (struct sockaddr *)&a : (struct sockaddr *)&b,
                 v4 ? sizeof a : sizeof b)) {
        complete(t, t->fd);
        return;
    }
    if (errno != EINPROGRESS || watch(t, 1) < 0)
        goto bad;
    t->armed = 1;
    timer(t);
    return;
bad:
    complete(t, -1);
}
void sda_io(void *frame, int op, int64_t fd, char *data, int64_t size, int64_t ms) {
    Task *t = task(frame);
    t->result = -1;
    if (t->cancelled || ms < 0 || ms > 86400000 || (!ms && op != SLEEP)) {
        enqueue(t);
        return;
    }
    t->op = op;
    t->until = now() + ms * 1000000;
    t->data = NULL;
    t->size = size;
    t->offset = 0;
    if (op == SLEEP) {
        timer(t);
        return;
    }
    if (op == CONNECT) {
        dial(t, fd, data, size);
        return;
    }
    // This borrowed descriptor cannot be closed by sda_close or reused
    // during this worker's lifetime. Never cache an arbitrary caller fd.
    int listener = worker && fd == worker->fd;
    // A readiness wait never reads or writes the descriptor. In particular,
    // the TLS provider already owns a nonblocking, close-on-exec socket.
    // Preserve foreign descriptor flags and let epoll validate registration.
    int wait_only = 0;
#ifdef __linux__
    wait_only = op == WAIT_READ || op == WAIT_WRITE;
#endif
    int prepared = wait_only || (listener && loop->listener_ready);
    for (int i = 0; !prepared && i < loop->used; ++i)
        if (loop->sockets[i] == fd) {
            prepared = 1;
            break;
        }
    if (fd < 0 || fd > INT_MAX || (!prepared && prepare((int)fd) < 0)) {
        enqueue(t);
        return;
    }
    if (listener && !wait_only)
        loop->listener_ready = 1;
    // Both backends require a single owner per descriptor. EV_ADD would
    // silently replace an existing kevent with the same ident and filter.
    for (size_t i = 1; i <= loop->count; i++)
        if (loop->heap[i]->armed && loop->heap[i]->fd == fd) {
            enqueue(t);
            return;
        }
    t->fd = (int)fd;
    if (op == READ) {
        if (size <= 0 || size > 1048576 || !(t->data = malloc((size_t)size))) {
            enqueue(t);
            return;
        }
    } else if (op == WRITE) {
        t->data = data;
    }
    step(t);
}
int64_t sda_result(void *frame) { return task(frame)->result; }
void *sda_buffer(void *frame) { return task(frame)->data; }
int64_t sda_close(int64_t fd) {
    if (worker && fd == worker->fd)
        return -1; // borrowed for the lifetime of this thread
    if (fd < 0 || fd > INT_MAX)
        return -1;
    if (loop) {
        for (size_t i = 1; i <= loop->count; i++) {
            Task *t = loop->heap[i];
            if (t->armed && t->fd == fd) {
                int dialling = t->op == CONNECT;
                complete(t, -1);
                if (dialling)
                    return 0;
                break;
            }
        }
        for (int i = 0; i < loop->used; i++)
            if (loop->sockets[i] == fd) {
                loop->sockets[i] = loop->sockets[--loop->used];
                break;
            }
    }
    return close((int)fd);
}
void *sda_create(uint64_t bytes, void *parent, int spawn) {
    if (!parent) {
        if (loop)
            fatal("nested event loop");
        loop = calloc(1, sizeof(Loop));
        if (!loop)
            fatal("event loop allocation failed");
#ifdef __APPLE__
        loop->kernel = kqueue();
#else
        loop->kernel = epoll_create1(EPOLL_CLOEXEC);
#endif
        if (loop->kernel < 0 || fcntl(loop->kernel, F_SETFD, FD_CLOEXEC) < 0)
            fatal("cannot create event loop");
    }
    if (loop->live >= MAX_TASKS || bytes > SIZE_MAX - sizeof(Task))
        fatal("task limit exceeded");
    Task *t = calloc(1, sizeof(Task) + bytes);
    if (!t)
        fatal("frame allocation failed");
    ++loop->live;
    if (parent) {
        Task *p = task(parent);
        t->parent = p;
        t->cancelled = p->cancelled;
        t->next = p->first;
        if (t->next)
            t->next->prev = t;
        p->first = t;
        if (!spawn)
            p->waiting = t;
    }
    return t->frame;
}
void sda_schedule(void *frame) {
    Task *t = task(frame);
    if (t->parent && t->parent->waiting == t)
        handoff(t->parent, t);
    else
        enqueue(t);
}
void sda_join(void *frame, int cancel) {
    Task *p = task(frame);
    if (!p->first) {
        enqueue(p);
        return;
    }
    p->joining = 1;
    if (cancel) {
        // Iterative subtree walk. Wake blocked leaves through their usual
        // failure edge so all cleanup and nested joins still run.
        Task *t = p->first;
        while (t != p) {
            t->cancelled = 1;
            if (t->index)
                complete(t, -1);
            if (t->first) {
                t = t->first;
                continue;
            }
            while (t != p && !t->next)
                t = t->parent;
            if (t != p)
                t = t->next;
        }
    }
}
void sda_finish(void *frame) { task(frame)->returned = 1; }
static void reclaim(Task *t) {
    while (t && t->returned && !t->first) {
        Task *p = t->parent;
        if (p) {
            if (t->prev)
                t->prev->next = t->next;
            else
                p->first = t->next;
            if (t->next)
                t->next->prev = t->prev;
            if (p->waiting == t || (p->joining && !p->first)) {
                int awaited = p->waiting == t;
                p->waiting = NULL;
                p->joining = 0;
                if (awaited)
                    handoff(t, p);
                else
                    enqueue(p);
            }
        }
        free(t);
        --loop->live;
        t = p;
    }
}
#ifdef __linux__
// Take at most one successful readiness wake from this event batch.
// The displaced FIFO head must run before another wake can pass it.
// Resumption, cancellation and reclamation stay on their ordinary paths.
static void dispatch_ready(Task *tail) {
    if (!worker || !tail || loop->owed || loop->head->handoffs)
        return;
    Task *prev = tail;
    while (prev->ready && !prev->ready->handoffs)
        prev = prev->ready;
    Task *t = prev->ready;
    if (!t)
        return;
    prev->ready = t->ready;
    if (loop->tail == t)
        loop->tail = prev;
    loop->owed = loop->head;
    t->ready = loop->head;
    loop->head = t;
}
#endif

static void poll_once(void) {
    int64_t clock = now();
    while (loop->count && loop->heap[1]->until <= clock) {
        Task *t = loop->heap[1];
        complete(t, t->op == SLEEP ? 0 : -1);
    }
    // A busy listener can finish every accept immediately. Still poll
    // for shutdown between batches even with no pending timer.
    if (!loop->count && (!worker || stopping || !loop->head))
        return;
    int64_t gap = loop->head ? 0 : loop->heap[1]->until - clock;
    Event events[BATCH];
#ifdef __APPLE__
    struct timespec timeout = {gap / 1000000000, gap % 1000000000};
    int n = kevent(loop->kernel, NULL, 0, events, BATCH, &timeout);
#else
    Task *tail = loop->tail;
    int n = epoll_wait(loop->kernel, events, BATCH, (int)((gap + 999999) / 1000000));
#endif
    if (n < 0 && errno != EINTR)
        fatal("event wait failed");
    // No user code runs while this batch holds pointers to frames.
    for (int i = 0; i < n; i++) {
#ifdef __APPLE__
        Task *t = events[i].udata;
#else
        Task *t = events[i].data.ptr;
#endif
        if (!t) {
            // Pipe EOF wakes workers even if they received no clients.
            stopping = 1;
            for (size_t j = 1; j <= loop->count; ++j) {
                Task *a = loop->heap[j];
                if (a->op == ACCEPT && a->fd == worker->fd) {
                    complete(a, -1);
                    break;
                }
            }
            continue;
        }
        if (t->armed) {
            if (now() >= t->until)
                complete(t, -1);
            else
                step(t);
        }
    }
#ifdef __linux__
    if (n > 0)
        dispatch_ready(tail);
#endif
}
void sda_run(void) {
    while (loop->live) {
        for (int i = 0; i < BATCH && loop->head; i++) {
            Task *t = loop->head;
            loop->head = t->ready;
            if (!loop->head)
                loop->tail = NULL;
#ifdef __linux__
            if (loop->owed == t)
                loop->owed = NULL;
#endif
            sda_resume(t->frame);
#ifdef __linux__
            // A TLS call can occupy the worker while a different peer
            // becomes readable. Check once when this task actually parks.
            int check = worker && t->armed && (t->op == WAIT_READ || t->op == WAIT_WRITE) &&
                        loop->count > 1 && loop->head && !loop->head->handoffs;
#endif
            reclaim(t);
#ifdef __linux__
            if (check)
                break;
#endif
        }
        if (!loop->head && !loop->count && loop->live)
            fatal("incomplete task tree");
        poll_once();
    }
    for (int i = 0; i < loop->used; i++)
        close(loop->sockets[i]);
    close(loop->kernel);
    free(loop->heap);
    free(loop);
    loop = NULL;
}

// A null event payload denotes the stop pipe. No user code runs until
// the event batch is drained, even if accept and EOF arrive together.
static void *serve(void *arg) {
    worker = arg;
    worker->entry(NULL, NULL, 0, worker->fd, worker->context);
    Event ev;
#ifdef __APPLE__
    EV_SET(&ev, worker->stop, EVFILT_READ, EV_ADD | EV_ONESHOT, 0, 0, NULL);
    int failed = kevent(loop->kernel, &ev, 1, NULL, 0, NULL);
#else
    ev = (Event){.events = EPOLLIN | EPOLLONESHOT, .data.ptr = NULL};
    int failed = epoll_ctl(loop->kernel, EPOLL_CTL_ADD, worker->stop, &ev);
#endif
    if (failed)
        fatal("cannot register worker stop pipe");
    sda_run();
    notify('x');
    return NULL;
}

static int channel(int fds[2]) {
    if (pipe(fds))
        return -1;
    if (!fcntl(fds[0], F_SETFD, FD_CLOEXEC) && !fcntl(fds[1], F_SETFD, FD_CLOEXEC))
        return 0;
    close(fds[0]);
    close(fds[1]);
    return -1;
}

// Stop accepting at the requested threshold. Concurrent accepts already
// in flight may raise the returned total. The caller owns the first fd.
int64_t sda_pool(Entry entry, int64_t listener, int64_t count, int64_t n, int64_t context) {
    enum { LIMIT = 64 };
    if (worker || listener < 0 || listener > INT_MAX || n < 1 || n > LIMIT ||
        count < 1 || count > INT_MAX)
        return -1;
    struct sockaddr_storage addr;
    socklen_t len = sizeof addr;
    if (getsockname((int)listener, (struct sockaddr *)&addr, &len) ||
        (addr.ss_family != AF_INET && addr.ss_family != AF_INET6))
        return -1;
    // Duplicating a descriptor does not validate it as binding a second
    // listener did. Reject non-listeners and keep multi-worker opt-in.
#ifdef __linux__
    int listening = 0;
    len = sizeof listening;
    if (getsockopt((int)listener, SOL_SOCKET, SO_ACCEPTCONN, &listening, &len) || !listening)
        return -1;
#else
    int stype = 0;
    len = sizeof stype;
    struct sockaddr_storage peer;
    socklen_t plen = sizeof peer;
    uint16_t port = addr.ss_family == AF_INET
                        ? ((struct sockaddr_in *)&addr)->sin_port
                        : ((struct sockaddr_in6 *)&addr)->sin6_port;
    if (getsockopt((int)listener, SOL_SOCKET, SO_TYPE, &stype, &len) || stype != SOCK_STREAM ||
        !port || !getpeername((int)listener, (struct sockaddr *)&peer, &plen) || errno != ENOTCONN)
        return -1;
#endif
    int shared = 0;
    len = sizeof shared;
    if (n > 1 && (getsockopt((int)listener, SOL_SOCKET, SO_REUSEPORT, &shared, &len) || !shared))
        return -1;
    int report[2], stop[2];
    if (channel(report))
        return -1;
    if (channel(stop)) {
        close(report[0]);
        close(report[1]);
        return -1;
    }
    Worker workers[LIMIT];
    pthread_t threads[LIMIT];
    int bound = 0, started = 0, finished = 0;
    _Atomic int64_t accepted = 0;
    int reached = 0;
    for (; bound < n; ++bound) {
        int fd = (int)listener;
        if (bound) {
            // A single accept queue lets any available worker take the
            // next connection. Each loop borrows its own descriptor.
            fd = fcntl((int)listener, F_DUPFD_CLOEXEC, 0);
            if (fd < 0)
                break;
        }
        workers[bound] = (Worker){entry, bound, fd, report[1], stop[0], context, count, 0, &accepted};
    }
    if (bound == n)
        while (started < n && !pthread_create(&threads[started], NULL, serve, &workers[started]))
            ++started;
    while (finished < started) {
        if (stop[1] >= 0 && (started != n || reached || finished)) {
            close(stop[1]);
            stop[1] = -1;
        }
        char messages[256];
        ssize_t got = read(report[0], messages, sizeof messages);
        if (got < 0 && errno == EINTR)
            continue;
        if (got <= 0)
            fatal("worker report failed");
        for (ssize_t i = 0; i < got; ++i)
            if (messages[i] == 'a')
                reached = 1;
            else
                ++finished;
    }
    for (int i = 0; i < started; ++i)
        if (pthread_join(threads[i], NULL))
            fatal("worker join failed");
    for (int i = 1; i < bound; ++i)
        close(workers[i].fd);
    close(report[0]);
    close(report[1]);
    close(stop[0]);
    if (stop[1] >= 0)
        close(stop[1]);
    // Joining accounts for concurrent accepts already in flight.
    int64_t total = atomic_load_explicit(&accepted, memory_order_relaxed);
    const char *trace = getenv("SDEEP_REACTOR_TRACE");
    if (trace && *trace) {
        for (int i = 0; i < started; ++i)
            fprintf(stderr, "sdeep-reactor worker=%d accepted=%lld total=%lld\n", workers[i].id,
                    (long long)workers[i].local_accepted, (long long)total);
        fflush(stderr);
    }
    return started == n ? total : -1;
}
