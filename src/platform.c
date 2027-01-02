// Native resources. A cell owns its payload until a successful take.
// Never run a user destructor while holding an internal lock.
#define _GNU_SOURCE
#define _DARWIN_C_SOURCE
#include <stdatomic.h>
#include <stdint.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>
#include <pthread.h>
#include <errno.h>
#include <stdio.h>
#include <unistd.h>
#include <fcntl.h>
#include <signal.h>
#include <termios.h>
#include <poll.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <arpa/inet.h>
#include <dirent.h>
#ifdef __APPLE__
#include <sys/attr.h>
#include <sys/random.h>
#include <sys/vnode.h>
#endif

typedef int64_t I;
typedef struct Cell {
    struct Cell *next;
    void *data;
    void (*drop)(void *);
} Cell;

static void *allocate(size_t n) {
    void *p = calloc(1, n);
    if (!p) abort();
    return p;
}
Cell *sd31_cell(void *p, void (*drop)(void *)) {
    Cell *c = allocate(sizeof *c);
    c->data = p;
    c->drop = drop;
    return c;
}
void *sd31_take(Cell *c) {
    void *p = c->data;
    free(c);
    return p;
}
static void dispose(Cell *c) {
    if (c) {
        c->drop(c->data);
        free(c);
    }
}

typedef struct { _Atomic I refs; void (*destroy)(void *); } Handle;
static void *handle(size_t n, void (*destroy)(void *)) {
    Handle *h = allocate(n);
    atomic_init(&h->refs, 1);
    h->destroy = destroy;
    return h;
}
void sd31_ref(Handle *h) {
    if (h) atomic_fetch_add_explicit(&h->refs, 1, memory_order_relaxed);
}
void sd31_drop(Handle *h) {
    if (h && atomic_fetch_sub_explicit(&h->refs, 1, memory_order_acq_rel) == 1) {
        if (h->destroy) h->destroy(h);
        free(h);
    }
}

typedef struct {
    Handle h;
    pthread_t id;
    Cell *(*run)(void *, void *);
    void *env, *table;
    bool joined;
} Thread;
static void *launch(void *p) {
    Thread *t = p;
    return t->run(t->env, t->table);
}
Cell *sd31_join(Thread *t) {
    void *result;
    if (t->joined || pthread_join(t->id, &result)) abort();
    t->joined = true;
    return result;
}
static void finish(void *p) {
    Thread *t = p;
    if (!t->joined) dispose(sd31_join(t));
}
Thread *sd31_spawn(Cell *(*run)(void *,void *), void *env, void *table) {
    Thread *t = handle(sizeof *t, finish);
    t->run = run;
    t->env = env;
    t->table = table;
    if (pthread_create(&t->id, NULL, launch, t)) abort();
    return t;
}

typedef struct {
    Handle h;
    pthread_mutex_t lock;
    pthread_cond_t readable, writable;
    Cell *head, *tail;
    I count, bound;
    bool closed;
} Queue;
static void drain(void *p) {
    Queue *q = p;
    while (q->head) {
        Cell *c = q->head;
        q->head = c->next;
        dispose(c);
    }
    pthread_cond_destroy(&q->readable);
    pthread_cond_destroy(&q->writable);
    pthread_mutex_destroy(&q->lock);
}
Queue *sd31_channel(I bound) {
    Queue *q = handle(sizeof *q, drain);
    q->bound = bound;
    if (pthread_mutex_init(&q->lock, NULL) || pthread_cond_init(&q->readable, NULL) ||
        pthread_cond_init(&q->writable, NULL)) abort();
    return q;
}
void sd31_close(Queue *q) {
    pthread_mutex_lock(&q->lock);
    q->closed = true;
    pthread_cond_broadcast(&q->readable);
    pthread_cond_broadcast(&q->writable);
    pthread_mutex_unlock(&q->lock);
}
bool sd31_send(Queue *q, Cell *c) {
    pthread_mutex_lock(&q->lock);
    while (!q->closed && q->bound && q->count >= q->bound)
        pthread_cond_wait(&q->writable, &q->lock);
    bool open = !q->closed;
    if (open) {
        if (q->tail) q->tail->next = c;
        else q->head = c;
        q->tail = c;
        ++q->count;
        pthread_cond_signal(&q->readable);
    }
    pthread_mutex_unlock(&q->lock);
    if (!open) dispose(c);
    return open;
}
Cell *sd31_recv(Queue *q, bool block) {
    pthread_mutex_lock(&q->lock);
    while (block && !q->closed && !q->head)
        pthread_cond_wait(&q->readable, &q->lock);
    Cell *c = q->head;
    if (c) {
        if (!(q->head = c->next)) q->tail = NULL;
        --q->count;
        pthread_cond_signal(&q->writable);
    }
    pthread_mutex_unlock(&q->lock);
    return c;
}
// A mutex is a single-slot channel with no close operation. The scoped
// guard retains the slot and returns the (possibly changed) value on drop.
Queue *sd31_mutex(Cell *initial) {
    Queue *q = sd31_channel(1);
    sd31_send(q, initial);
    return q;
}
Cell *sd31_lock(Queue *q) {
    sd31_ref(&q->h);
    return sd31_recv(q, true);
}
void sd31_unlock(Queue *q, Cell *value) {
    sd31_send(q, value);
    sd31_drop(&q->h);
}

typedef struct { Handle h; _Atomic I value; } Atomic;
Atomic *sd31_atomic(I value) {
    Atomic *a = handle(sizeof *a, NULL);
    atomic_init(&a->value, value);
    return a;
}
I sd31_load(Atomic *a) { return atomic_load(&a->value); }
void sd31_store(Atomic *a, I n) { atomic_store(&a->value, n); }
I sd31_add(Atomic *a, I n) { return atomic_fetch_add(&a->value, n); }
bool sd31_cas(Atomic *a, I old, I n) { return atomic_compare_exchange_strong(&a->value, &old, n); }

static char *cstring(const char *p, I n) {
    if (n < 0 || n > 1048576 || memchr(p, 0, n)) return NULL;
    char *s = allocate(n + 1);
    memcpy(s, p, n);
    return s;
}

void *sd31_map(const char *p, I n, I *size) {
    *size = -1;
    char *s = cstring(p,n);
    if (!s) return NULL;
    int fd = open(s, O_RDONLY | O_CLOEXEC | O_NONBLOCK);
    free(s);
    if (fd < 0) return NULL;
    struct stat st;
    void *addr = NULL;
    if (!fstat(fd, &st) && S_ISREG(st.st_mode) && st.st_size >= 0) {
        if (!st.st_size) *size = 0;
        else {
            addr = mmap(NULL, st.st_size, PROT_READ, MAP_PRIVATE, fd, 0);
            if (addr == MAP_FAILED) addr = NULL;
            else *size = st.st_size;
        }
    }
    close(fd);
    return addr;
}

// Variable-length native replies are owned byte strings. Success starts with
// '+', followed by an operation-specific payload. No sentinel byte in data.
typedef struct { char *buf; size_t n, cap; } Output;
static void append(Output *out, const void *p, size_t n) {
    if (n > SIZE_MAX/2 - out->n) abort();
    if (out->n + n > out->cap) {
        out->cap = (out->n+n)*2;
        out->buf = realloc(out->buf, out->cap);
        if (!out->buf) abort();
    }
    memcpy(out->buf+out->n, p, n);
    out->n += n;
}
static void number(Output *out, I n) {
    char s[32];
    int len = snprintf(s, sizeof s, "%lld", (long long)n);
    append(out,s,len);
}
static void metadata(Output *out, struct stat *s) {
#ifdef __APPLE__
    struct timespec ts = s->st_mtimespec;
#else
    struct timespec ts = s->st_mtim;
#endif
    I fields[] = {s->st_size, (I)((uint64_t)ts.tv_sec*1000000000 + ts.tv_nsec), s->st_mode};
    append(out,fields,sizeof fields);
}
typedef struct { I files, bytes; } Totals;
static bool add_file(Totals *sum, off_t size) {
    if (size<0 || (I)size>INT64_MAX-sum->bytes || sum->files==INT64_MAX) return false;
    sum->files++;
    sum->bytes+=(I)size;
    return true;
}
static bool walk_at(Output *out, int parent, const char *name, const char *path, int depth, Totals *sum, void *buf);

static bool count_entry(Output *out, int fd, const char *child, int depth, Totals *sum, void *buf) {
    struct stat s;
    if (fstatat(fd,child,&s,AT_SYMLINK_NOFOLLOW)) return false;
    if (S_ISDIR(s.st_mode)) return walk_at(out,fd,child,NULL,depth+1,sum,buf);
    if (S_ISREG(s.st_mode)) return add_file(sum,s.st_size);
    return true;
}

static bool walk_posix(Output *out, int fd, const char *path, int depth, Totals *sum, void *buf) {
    DIR *dir = fdopendir(fd);
    if (!dir) { close(fd); return false; }
    bool ok = true;
    while (ok) {
        errno = 0;
        struct dirent *entry = readdir(dir);
        if (!entry) { ok = !errno; break; }
        const char *child = entry->d_name;
        if (!strcmp(child,".") || !strcmp(child,"..")) continue;
        if (sum) {
            ok=count_entry(out,fd,child,depth,sum,buf);
            continue;
        }
        struct stat s;
        if (fstatat(fd,child,&s,AT_SYMLINK_NOFOLLOW)) { ok=false; break; }
        char *full = NULL;
        size_t plen = strlen(path);
        if (asprintf(&full,"%s%s%s",path,(plen && path[plen-1]=='/')?"":"/",child)<0) { ok=false; break; }
        metadata(out,&s);
        append(out,full,strlen(full)+1);
        if (S_ISDIR(s.st_mode)) ok=walk_at(out,fd,child,full,depth+1,NULL,buf);
        free(full);
    }
    closedir(dir);
    return ok;
}

#ifdef __APPLE__
enum { BULK_BYTES = 65536 };

static void emit_path(Output *out, const char *path, size_t plen, const char *child, size_t clen) {
    append(out, path, plen);
    if (!plen || path[plen - 1] != '/') append(out, "/", 1);
    append(out, child, clen + 1);
}

static bool walk_darwin(Output *out, int fd, const char *path, int depth, Totals *sum, void *buf) {
    struct attrlist al;
    memset(&al, 0, sizeof al);
    al.bitmapcount = ATTR_BIT_MAP_COUNT;
    al.commonattr = ATTR_CMN_RETURNED_ATTRS | ATTR_CMN_ERROR | ATTR_CMN_NAME | ATTR_CMN_OBJTYPE;
    if (!sum) al.commonattr |= ATTR_CMN_MODTIME | ATTR_CMN_ACCESSMASK;
    al.fileattr = ATTR_FILE_DATALENGTH;

    Output subdirs = {0};
    bool ok = true, seen_any = false;
    size_t plen = path ? strlen(path) : 0;
    for (;;) {
        int count = getattrlistbulk(fd, &al, buf, BULK_BYTES, 0);
        if (count < 0) {
            if (errno == EINTR) continue;
            if (!seen_any && (errno == ENOTSUP || errno == EOPNOTSUPP || errno == EINVAL)) {
                free(subdirs.buf);
                if (lseek(fd, 0, SEEK_SET) < 0 && errno != ESPIPE) { close(fd); return false; }
                return walk_posix(out, fd, path, depth, sum, buf);
            }
            ok = false;
            break;
        }
        if (count == 0) break;
        seen_any = true;
        char *p = buf;
        char *limit = (char *)buf + BULK_BYTES;
        for (int i = 0; i < count && ok; i++) {
            if (p + sizeof(uint32_t) > limit) { ok = false; break; }
            uint32_t entry_len = 0;
            memcpy(&entry_len, p, sizeof entry_len);
            if (entry_len < sizeof(uint32_t) + sizeof(attribute_set_t) || p + entry_len > limit) {
                ok = false;
                break;
            }
            char *entry_end = p + entry_len;
            char *f = p + sizeof(uint32_t);
            p = entry_end;

            attribute_set_t ra;
            memcpy(&ra, f, sizeof ra);
            f += sizeof ra;

            uint32_t entry_err = 0;
            if (ra.commonattr & ATTR_CMN_ERROR) {
                if (f + sizeof entry_err > entry_end) { ok = false; break; }
                memcpy(&entry_err, f, sizeof entry_err);
                f += sizeof entry_err;
            }
            if (entry_err) { ok = false; break; }

            if (!(ra.commonattr & ATTR_CMN_NAME) || f + sizeof(attrreference_t) > entry_end) {
                ok = false;
                break;
            }
            attrreference_t nr;
            memcpy(&nr, f, sizeof nr);
            char *name_base = f;
            f += sizeof nr;
            if (nr.attr_dataoffset < 0 || nr.attr_length == 0 ||
                name_base + nr.attr_dataoffset < f ||
                name_base + nr.attr_dataoffset + nr.attr_length > entry_end) {
                ok = false;
                break;
            }
            const char *child = name_base + nr.attr_dataoffset;
            if (child[nr.attr_length - 1] != '\0') { ok = false; break; }
            size_t clen = strlen(child);
            if (!strcmp(child, ".") || !strcmp(child, "..")) continue;

            fsobj_type_t otype = 0;
            bool has_type = (ra.commonattr & ATTR_CMN_OBJTYPE) != 0;
            if (has_type) {
                if (f + sizeof otype > entry_end) { ok = false; break; }
                memcpy(&otype, f, sizeof otype);
                f += sizeof otype;
            }
            struct timespec mt = {0, 0};
            bool has_mt = (ra.commonattr & ATTR_CMN_MODTIME) != 0;
            if (has_mt) {
                if (f + sizeof mt > entry_end) { ok = false; break; }
                memcpy(&mt, f, sizeof mt);
                f += sizeof mt;
            }
            uint32_t amask = 0;
            bool has_mode = (ra.commonattr & ATTR_CMN_ACCESSMASK) != 0;
            if (has_mode) {
                if (f + sizeof amask > entry_end) { ok = false; break; }
                memcpy(&amask, f, sizeof amask);
                f += sizeof amask;
            }
            off_t dlen = 0;
            bool has_size = (ra.fileattr & ATTR_FILE_DATALENGTH) != 0;
            if (has_size) {
                if (f + sizeof dlen > entry_end) { ok = false; break; }
                memcpy(&dlen, f, sizeof dlen);
                f += sizeof dlen;
            }

            if (sum) {
                if (has_type && otype == VREG && has_size) {
                    ok = add_file(sum, dlen);
                } else if (has_type && otype == VDIR) {
                    append(&subdirs, child, clen + 1);
                } else if (has_type && otype != VREG) {
                    // Symlinks and special files do not contribute to usage.
                } else {
                    struct stat s;
                    if (fstatat(fd, child, &s, AT_SYMLINK_NOFOLLOW)) { ok = false; break; }
                    if (S_ISDIR(s.st_mode)) append(&subdirs, child, clen + 1);
                    else if (S_ISREG(s.st_mode)) ok = add_file(sum, s.st_size);
                }
                continue;
            }

            if (has_type && otype == VDIR) {
                append(&subdirs, child, clen + 1);
            } else if (has_type && (otype == VREG || otype == VLNK) &&
                       has_mt && has_mode && has_size) {
                I fields[] = {(I)dlen, (I)((uint64_t)mt.tv_sec * 1000000000 + mt.tv_nsec), (I)amask};
                append(out, fields, sizeof fields);
                emit_path(out, path, plen, child, clen);
            } else {
                struct stat s;
                if (fstatat(fd, child, &s, AT_SYMLINK_NOFOLLOW)) { ok = false; break; }
                if (S_ISDIR(s.st_mode)) {
                    append(&subdirs, child, clen + 1);
                } else {
                    metadata(out, &s);
                    emit_path(out, path, plen, child, clen);
                }
            }
        }
    }

    // The bulk buffer is no longer in use for this directory; reuse it while recursing.
    for (size_t pos = 0; ok && pos < subdirs.n;) {
        const char *child = subdirs.buf + pos;
        size_t clen = strlen(child);
        pos += clen + 1;
        if (sum) {
            ok = walk_at(out, fd, child, NULL, depth + 1, sum, buf);
            continue;
        }
        struct stat s;
        if (fstatat(fd, child, &s, AT_SYMLINK_NOFOLLOW)) { ok = false; break; }
        char *full = NULL;
        if (asprintf(&full, "%s%s%s", path, (plen && path[plen - 1] == '/') ? "" : "/", child) < 0) {
            ok = false;
            break;
        }
        metadata(out, &s);
        append(out, full, strlen(full) + 1);
        if (S_ISDIR(s.st_mode)) ok = walk_at(out, fd, child, full, depth + 1, NULL, buf);
        free(full);
    }
    free(subdirs.buf);
    close(fd);
    return ok;
}
#endif

// Traverse relative to pinned directories. O_NOFOLLOW also covers replacement
// between fstatat and openat. Report partial traversal as an error.
static bool walk_at(Output *out, int parent, const char *name, const char *path, int depth, Totals *sum, void *buf) {
    if (depth > 512) return false;
    int fd = openat(parent,name,O_DIRECTORY|O_NOFOLLOW|O_RDONLY|O_CLOEXEC);
    if (fd < 0) return false;
#ifdef __APPLE__
    if (buf) return walk_darwin(out, fd, path, depth, sum, buf);
#endif
    return walk_posix(out, fd, path, depth, sum, buf);
}

static bool walk(Output *out, int parent, const char *name, const char *path, int depth, Totals *sum) {
#ifdef __APPLE__
    void *buf = malloc(BULK_BYTES);
    bool ok = walk_at(out, parent, name, path, depth, sum, buf);
    free(buf);
    return ok;
#else
    return walk_at(out, parent, name, path, depth, sum, NULL);
#endif
}
// A packed snapshot of the first level. Scan disjoint ranges of this
// buffer to avoid repeating readdir in every worker on wide roots.
static bool names(Output *out, const char *path) {
    int fd=open(path,O_DIRECTORY|O_NOFOLLOW|O_RDONLY|O_CLOEXEC);
    if (fd<0) return false;
    DIR *dir=fdopendir(fd);
    if (!dir) { close(fd); return false; }
    bool ok=true;
    for (;;) {
        errno=0;
        struct dirent *e=readdir(dir);
        if (!e) { ok=!errno; break; }
        const char *name=e->d_name;
        if (!strcmp(name,".") || !strcmp(name,"..")) continue;
        append(out,name,strlen(name)+1);
    }
    closedir(dir);
    return ok;
}

static bool scan(Output *out, const char *path, const char *data, I len, I shard, I workers) {
    if (shard<0 || shard>=workers || workers>64 || len<0 || len>INT64_MAX/64) return false;
    if (len && data[len-1]) return false;
    int fd=open(path,O_DIRECTORY|O_NOFOLLOW|O_RDONLY|O_CLOEXEC);
    if (fd<0) return false;
    Totals sum={0,0};
    bool ok=true;
#ifdef __APPLE__
    void *buf = malloc(BULK_BYTES);
#else
    void *buf = NULL;
#endif
    I pos=len*shard/workers, end=len*(shard+1)/workers;
    while (pos && pos<len && data[pos-1]) pos++;
    while (pos<end) {
        const char *child=data+pos;
        const char *stop=memchr(child,0,len-pos);
        if (!stop || stop==child || memchr(child,'/',stop-child) ||
            !strcmp(child,".") || !strcmp(child,"..")) { ok=false; break; }
        if (!count_entry(out,fd,child,0,&sum,buf)) { ok=false; break; }
        pos=stop-data+1;
    }
#ifdef __APPLE__
    free(buf);
#endif
    close(fd);
    if (!ok) return false;
    append(out,&sum.files,sizeof(I));
    append(out,&sum.bytes,sizeof(I));
    return true;
}

static bool mkdirs(char *path) {
    if (!*path) return false;
    for (char *p=path+1;;p++) {
        if (*p && *p!='/') continue;
        bool end=!*p;
        *p=0;
        struct stat s;
        if (mkdir(path,0777) && (errno!=EEXIST || stat(path,&s) || !S_ISDIR(s.st_mode))) return false;
        if (end) return true;
        *p='/';
    }
}

static pthread_mutex_t terminal = PTHREAD_MUTEX_INITIALIZER;
static struct termios saved;
static struct sigaction oldint, oldwinch;
static volatile sig_atomic_t resized, interrupted;
static bool active, registered;
static void event(int sig) {
    if (sig==SIGINT) interrupted=1;
    else resized=1;
}
static void restore(void) {
    pthread_mutex_lock(&terminal);
    if (active) {
        while (tcsetattr(0,TCSANOW,&saved)<0 && errno==EINTR) {}
        sigaction(SIGINT,&oldint,NULL);
        sigaction(SIGWINCH,&oldwinch,NULL);
        active=false;
    }
    pthread_mutex_unlock(&terminal);
}
static void restore_guard(void *p) { (void)p; restore(); }
Handle *sd31_raw(void) {
    Handle *guard = NULL;
    pthread_mutex_lock(&terminal);
    if (active || tcgetattr(0,&saved)) goto done;
    if (!registered && atexit(restore)) goto done;
    registered=true;
    struct termios raw=saved;
    cfmakeraw(&raw);
    raw.c_cc[VMIN]=1;
    raw.c_cc[VTIME]=0;
    struct sigaction action={0};
    action.sa_handler=event;
    sigemptyset(&action.sa_mask);
    resized=interrupted=0;
    if (sigaction(SIGINT,&action,&oldint)) goto done;
    if (sigaction(SIGWINCH,&action,&oldwinch)) goto undo;
    if (tcsetattr(0,TCSANOW,&raw)) {
        sigaction(SIGWINCH,&oldwinch,NULL);
        goto undo;
    }
    active=true;
    guard=handle(sizeof *guard,restore_guard);
    goto done;
undo:
    sigaction(SIGINT,&oldint,NULL);
done:
    pthread_mutex_unlock(&terminal);
    return guard;
}
bool sd31_isatty(I fd) { return fd>=0 && fd<=INT32_MAX && isatty(fd); }
bool sd31_event(bool interrupt) {
    volatile sig_atomic_t *flag=interrupt?&interrupted:&resized;
    if (!*flag) return false;
    *flag=0;
    return true;
}
static bool input(Output *out,I ms,I max) {
    if (ms<0 || ms>INT32_MAX || max<1 || max>65536) return false;
    struct pollfd p={0,POLLIN,0};
    int rc=poll(&p,1,ms);
    if (rc<=0) return !rc || errno==EINTR;
    char buf[65536];
    ssize_t n=read(0,buf,max);
    if (n<0) return errno==EAGAIN || errno==EINTR;
    append(out,buf,n);
    return true;
}
static bool address(struct sockaddr_storage *storage, const char *ip, I port, socklen_t *n) {
    if (port<0 || port>65535) return false;
    struct sockaddr_in *v4=(void *)storage;
    struct sockaddr_in6 *v6=(void *)storage;
    if (inet_pton(AF_INET,ip,&v4->sin_addr)==1) {
        v4->sin_family=AF_INET;
        v4->sin_port=htons(port);
        *n=sizeof *v4;
    } else if (inet_pton(AF_INET6,ip,&v6->sin6_addr)==1) {
        v6->sin6_family=AF_INET6;
        v6->sin6_port=htons(port);
        *n=sizeof *v6;
    } else return false;
    return true;
}
static bool socket_op(Output *out,I op,int fd,const char *path,const char *data,I len,I arg) {
    struct sockaddr_storage ss={0};
    struct sockaddr *sa=(void *)&ss;
    socklen_t n=sizeof ss;
    if (op==12) {
        char buf[65536],ip[INET6_ADDRSTRLEN];
        ssize_t got=recvfrom(fd,buf,sizeof buf,0,sa,&n);
        if (got<0 || got>arg) return false;
        struct sockaddr_in *a=(void *)sa;
        struct sockaddr_in6 *b=(void *)sa;
        bool v4=sa->sa_family==AF_INET;
        if (!inet_ntop(sa->sa_family,v4?(void *)&a->sin_addr:(void *)&b->sin6_addr,ip,sizeof ip)) return false;
        number(out,ntohs(v4?a->sin_port:b->sin6_port));
        append(out," ",1);
        append(out,ip,strlen(ip)+1);
        append(out,buf,got);
        return true;
    }
    if (op<=11) {
        if (!address(&ss,path,arg,&n)) return false;
        if (op==11) return sendto(fd,data,len,0,sa,n)==len;
    } else {
        struct sockaddr_un *un=(void *)sa;
        if (!*path || strlen(path)>=sizeof un->sun_path) return false;
        un->sun_family=AF_UNIX;
        strcpy(un->sun_path,path);
        n=sizeof *un;
    }
    int s=socket(sa->sa_family,op==10?SOCK_DGRAM:SOCK_STREAM,0);
    if (s<0) return false;
#ifdef SO_NOSIGPIPE
    int one=1;
    setsockopt(s,SOL_SOCKET,SO_NOSIGPIPE,&one,sizeof one);
#endif
    if (fcntl(s,F_SETFD,FD_CLOEXEC) || (op==14?connect(s,sa,n):bind(s,sa,n)) ||
        (op==13 && listen(s,128))) { close(s); return false; }
    number(out,s);
    return true;
}
static bool perform(Output *out,I op,I id,char *path,const char *data,I len,I arg,I extra) {
    struct stat s;
    if (op==0 || op==1) {
        if (op?lstat(path,&s):stat(path,&s)) return false;
        metadata(out,&s);
        return true;
    }
    if (op==2) {
        char buf[65536];
        ssize_t n=readlink(path,buf,sizeof buf);
        if (n<0 || n==(ssize_t)sizeof buf) return false;
        append(out,buf,n);
        return true;
    }
    if (op==3) {
        char *link=cstring(data,len);
        bool ok=link && !symlink(path,link);
        free(link);
        return ok;
    }
    if (op==4) return arg>=0 && arg<=07777 && !chmod(path,arg);
    if (op==5) return mkdirs(path);
    if (op==6) return walk(out,AT_FDCWD,path,path,0,NULL);
    if (op==15) return names(out,path);
    if (op==16) return scan(out,path,data,len,arg,extra);
    if (op==7) {
        struct winsize ws;
        if (ioctl(0,TIOCGWINSZ,&ws)<0 && ioctl(1,TIOCGWINSZ,&ws)<0) return false;
        number(out,(I)ws.ws_row*65536+ws.ws_col);
        return true;
    }
    if (op==8) return input(out,arg,extra);
    if (op==9) {
        unsigned char bytes[4];
        if (getentropy(bytes,sizeof bytes)) return false;
        append(out,bytes,4);
        return true;
    }
    if (op>=10 && op<=14 && id>=0 && id<=INT32_MAX)
        return socket_op(out,op,id,path,data,len,arg);
    return false;
}
char *sdp_call(I op,I id,const char *a,I an,const char *b,I bn,const char *c,I cn,I x,I y,I *len) {
    (void)c; (void)cn;
    Output out={0};
    append(&out,"+",1);
    char *path=cstring(a,an);
    if (!path || !perform(&out,op,id,path,b,bn,x,y)) {
        out.buf[0]='-';
        out.n=1;
    }
    free(path);
    *len=out.n;
    return out.buf;
}

#include "gpu/bridge.h"
