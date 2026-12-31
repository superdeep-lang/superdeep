// POSIX subprocess boundary. Nothing in the child allocates application
// storage. Set up argv and all pipe flags before crossing fork.
#define _POSIX_C_SOURCE 200809L
#ifdef __APPLE__
#define _DARWIN_C_SOURCE
#endif
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#ifdef __linux__
#include <sys/prctl.h>
#endif
#include <time.h>
#include <unistd.h>

typedef struct { const char *data; int64_t len; void *owner; } Slice;
typedef struct { char *data; size_t len, cap; } Buffer;
enum { LIMIT = 16 * 1024 * 1024 };

static int64_t now_ms(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (int64_t)t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

static void drop(int *fd) {
    if (*fd >= 0) close(*fd);
    *fd = -1;
}

static int channel(int *p) {
    if (pipe(p)) return -1;
    for (int i = 0; i < 2; ++i) {
        // Never alias the dup2 destinations, even with stdout closed.
        if (p[i] < 3) {
            int high = fcntl(p[i], F_DUPFD, 3);
            if (high < 0) return -1;
            close(p[i]);
            p[i] = high;
        }
        if (fcntl(p[i], F_SETFD, FD_CLOEXEC)) return -1;
    }
    return fcntl(p[0], F_SETFL, O_NONBLOCK);
}

static int append(Buffer *b, const char *data, size_t n) {
    if (b->len + n > LIMIT) return -1;
    if (b->len + n > b->cap) {
        size_t cap = b->cap ? b->cap * 2 : 16384;
        char *grown = realloc(b->data, cap);
        if (!grown) return -1;
        b->data = grown;
        b->cap = cap;
    }
    memcpy(b->data + b->len, data, n);
    b->len += n;
    return 0;
}

// A separate guardian owns the service group. Only the adapter side gets
// the ordinary capture pipes. The lease closes on any parent exit and is
// close-on-exec so a hung adapter cannot keep the service alive.
static pid_t supervise(const char *dir, int input, const Slice *args, int64_t n,
                       int64_t timeout, int *lease) {
    if (!dir || input < 0 || n < 1 || n > 256 || args[0].len < 1 ||
        args[0].data[0] != '/' || timeout <= 0 || timeout > INT32_MAX) return -1;
    char *argv[257] = {0};
    char home[4096], tmp[4096];
    int pipefd[2] = {-1, -1};
    pid_t guardian = -1;
    if (strlen(dir) > sizeof home - 16) return -1;
    strcpy(home, "HOME=");
    strcat(home, dir);
    strcpy(tmp, "TMPDIR=");
    strcat(tmp, dir);
    char *env[] = {home, tmp, "PATH=/usr/bin:/bin", "LANG=C", NULL};
    for (int64_t i = 0; i < n; ++i) {
        if (args[i].len < 0 || memchr(args[i].data, 0, args[i].len)) goto out;
        argv[i] = strndup(args[i].data, args[i].len);
        if (!argv[i]) goto out;
    }
    if (channel(pipefd)) goto out;
    guardian = fork();
    if (!guardian) {
        close(pipefd[1]);
        if (setpgid(0, 0) || chdir(dir)) _exit(1);
        // Never keep the coordinator's stdout/stderr open through the lease.
        int log = open("service.log", O_CREAT | O_EXCL | O_WRONLY, 0600);
        if (log < 0 || dup2(input, 0) < 0 || dup2(log, 1) < 0 || dup2(log, 2) < 0) _exit(1);
        if (log > 2) close(log);
        if (input > 2) close(input);
#ifdef __linux__
        // Reap orphaned workers even in containers whose init never waits.
        if (prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0)) _exit(1);
#endif
        pid_t child = fork();
        if (child < 0) _exit(1);
        if (!child) {
            if (!setpgid(0, 0)) execve(argv[0], argv, env);
            _exit(127);
        }
        setpgid(child, child);
        struct pollfd watch = {pipefd[0], POLLIN, 0};
        int64_t until = now_ms() + timeout;
        for (;;) {
            int64_t left = until - now_ms();
            if (left <= 0 || poll(&watch, 1, (int)left) >= 0 || errno != EINTR) break;
        }
        // The unreaped direct child's PID cannot be reused in this interval.
        kill(-child, SIGTERM);
        poll(NULL, 0, 80);
        kill(-child, SIGKILL);
        kill(child, SIGKILL);
        while (waitpid(child, NULL, 0) < 0 && errno == EINTR) {}
#ifdef __linux__
        until = now_ms() + 1500;
        while (now_ms() < until) {
            pid_t worker = waitpid(-1, NULL, WNOHANG);
            if (worker < 0 && errno == ECHILD) break;
            if (!worker) poll(NULL, 0, 10);
        }
#endif
        _exit(0);
    }
    if (guardian > 0) {
        *lease = pipefd[1];
        pipefd[1] = -1;
    }
out:
    drop(&pipefd[0]);
    drop(&pipefd[1]);
    for (int64_t i = 0; i < n; ++i) free(argv[i]);
    return guardian;
}

// Return a single owned block. Byte 0 is exit status, byte 1 timeout,
// bytes 2..5 the stdout length (LE), then stdout and stderr verbatim.
// A null result encodes a setup/exec, output limit or capture error.
__attribute__((visibility("hidden")))
char *sdp_run(const char *path, int64_t len, const Slice *args, int64_t count,
              int64_t timeout, int64_t *size, const char *cwd, int64_t cwd_len,
              const Slice *service, int64_t service_len) {
    int lease = -1;
    pid_t guardian = -1;
    int p[3][2] = {{-1,-1},{-1,-1},{-1,-1}};
    Buffer stream[2] = {{0},{0}};
    char *result = NULL;
    *size = -1;
    if (len <= 0 || count < 0 || timeout < 0 ||
        count > 1048576 || memchr(path, 0, len)) return NULL;
    // Explicit clean runs never search PATH, inherit stdin or copy the
    // parent environment. Do all allocation before fork.
    char *dir = NULL;
    int input = -1;
    char *const empty[] = {NULL};
    char **argv = calloc(count + 2, sizeof(char *));
    if (!argv) return NULL;
    if (cwd) {
        if (!timeout || cwd_len <= 0 || cwd[0] != '/' || path[0] != '/' ||
            memchr(cwd, 0, cwd_len)) goto done;
        dir = strndup(cwd, cwd_len);
        if (!dir) goto done;
        input = open("/dev/null", O_RDONLY);
        if (input < 0) goto done;
        if (input == 1 || input == 2) {
            int high = fcntl(input, F_DUPFD, 3);
            close(input);
            input = high;
            if (input < 0) goto done;
        }
    }
    argv[0] = strndup(path, len);
    if (!argv[0]) goto done;
    for (int64_t i = 0; i < count; ++i) {
        if (memchr(args[i].data, 0, args[i].len)) goto done;
        argv[i+1] = strndup(args[i].data, args[i].len);
        if (!argv[i+1]) goto done;
    }
    if (service_len) {
        guardian = supervise(dir, input, service, service_len, timeout, &lease);
        if (guardian < 0) goto done;
    }
    for (int i = 0; i < 3; ++i)
        if (channel(p[i])) goto done;
    int64_t start = now_ms();
    pid_t pid = fork();
    if (pid < 0) goto done;
    if (!pid) {
        if (!setpgid(0, 0) && dup2(p[0][1], 1) >= 0 && dup2(p[1][1], 2) >= 0) {
            if (!dir) {
                execvp(argv[0], argv);
            } else if (dup2(input, 0) >= 0 && !chdir(dir)) {
                if (input > 2) close(input);
                execve(argv[0], argv, empty);
            }
        }
        // The third writer closes automatically on successful exec.
        while (write(p[2][1], "!", 1) < 0 && errno == EINTR) {}
        _exit(127);
    }
    // Race the child's setpgid so even an immediate timeout can kill it.
    setpgid(pid, pid);
    for (int i = 0; i < 3; ++i) drop(&p[i][1]);
    int status = 0, timed = 0, failed = 0;
    for (;;) {
        int open_count = 0;
        struct pollfd fds[3];
        for (int i = 0; i < 3; ++i) {
            fds[i] = (struct pollfd){p[i][0], POLLIN, 0};
            open_count += p[i][0] >= 0;
        }
        if (!open_count) {
            pid_t rc = waitpid(pid, &status, timeout ? WNOHANG : 0);
            if (rc == pid) break;
            if (rc < 0) {
                if (errno == EINTR) continue;
                goto done;
            }
        }
        int wait = open_count ? -1 : 2;
        if (timeout) {
            int64_t left = timeout - (now_ms() - start);
            if (left <= 0) { timed = 1; break; }
            if (wait < 0 || left < wait) wait = left > 1000 ? 1000 : (int)left;
        }
        if (poll(fds, 3, wait) < 0) {
            if (errno == EINTR) continue;
            failed = 1;
            break;
        }
        // One chunk per ready fd. A continuous writer cannot starve
        // the other stream or prevent the next deadline check.
        for (int i = 0; i < 3; ++i) {
            if (!fds[i].revents) continue;
            char buf[16384];
            ssize_t n = read(fds[i].fd, buf, sizeof buf);
            if (n < 0 && (errno == EAGAIN || errno == EINTR)) continue;
            if (!n) drop(&p[i][0]);
            else if (n < 0 || i == 2 || append(&stream[i], buf, n)) {
                if (n > 0 && i != 2) *size = -2;
                failed = 1;
                break;
            }
        }
        if (failed) break;
    }
    if (failed || timed) {
        kill(-pid, SIGKILL);
        kill(pid, SIGKILL);
        while (waitpid(pid, &status, 0) < 0 && errno == EINTR) {}
        if (failed) goto done;
    }
    size_t n = stream[0].len;
    size_t total = 6 + n + stream[1].len;
    result = malloc(total);
    if (result) {
        *size = total;
        result[0] = WIFEXITED(status) ? WEXITSTATUS(status) : 128 + WTERMSIG(status);
        result[1] = timed;
        for (int i = 0; i < 4; ++i) result[i+2] = n >> (8*i);
        if (n) memcpy(result+6, stream[0].data, n);
        if (stream[1].len) memcpy(result+6+n, stream[1].data, stream[1].len);
    }
done:
    drop(&lease);
    if (guardian > 0) {
        int state;
        pid_t waited;
        do { waited = waitpid(guardian, &state, 0); } while (waited < 0 && errno == EINTR);
        if (waited != guardian || !WIFEXITED(state) || WEXITSTATUS(state)) {
            free(result);
            result = NULL;
        }
    }
    drop(&input);
    free(dir);
    for (int i = 0; i < 3; ++i) { drop(&p[i][0]); drop(&p[i][1]); }
    for (int64_t i = 0; i <= count; ++i) free(argv[i]);
    free(argv);
    free(stream[0].data);
    free(stream[1].data);
    return result;
}
