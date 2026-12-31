// Marshal the native array of string pointers into the reference runner's
// borrowed Slice ABI. The provider retains all process and timeout policy.
#include <stdint.h>
#include <stdlib.h>
typedef int64_t I;
typedef struct { I n; char data[]; } Text;
typedef struct { size_t len, cap; uintptr_t *ptr; } Words;
typedef struct { const char *data; I len; void *owner; } Slice;
extern Text *sd_copy_bytes(const char *, I);
extern char *sdp_run(const char *, I, const Slice *, I, I, I *, const char *, I, const Slice *, I);

static Slice *arguments(const Words *v) {
    if (!v || !v->len || v->len > 1048576) return NULL;
    Slice *s = calloc(v->len, sizeof(*s));
    if (!s) return NULL;
    for (size_t i = 0; i < v->len; ++i) {
        const Text *arg = (const Text *)v->ptr[i];
        s[i] = (Slice){arg->data, arg->n, NULL};
    }
    return s;
}
Text *sd_os_run_service(const Text *cmd, const Words *args, I ms, const Text *dir,
                        const Words *service) {
    Slice *argv = arguments(args), *svc = arguments(service);
    I n = 0;
    char *raw = NULL;
    if ((!args->len || argv) && (!service || !service->len || svc)) {
        raw = sdp_run(cmd->data, cmd->n, argv, args->len, ms, &n,
                      dir ? dir->data : NULL, dir ? dir->n : 0, svc, service ? service->len : 0);
    }
    free(argv);
    free(svc);
    if (!raw) return sd_copy_bytes("", n == -2 ? 1 : 0);
    Text *result = sd_copy_bytes(raw, n);
    free(raw);
    return result;
}

Text *sd_os_run_clean(const Text *cmd, const Words *args, I ms, const Text *dir) {
    return sd_os_run_service(cmd, args, ms, dir, NULL);
}
Text *sd_os_run(const Text *cmd, const Words *args, I ms) {
    return sd_os_run_service(cmd, args, ms, NULL, NULL);
}
