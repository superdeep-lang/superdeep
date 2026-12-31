// Reuse the reference providers. Do not retain pointers into the dev arena.
#include <stdint.h>
#include <stdlib.h>

typedef int64_t I;
typedef struct { I n; char data[]; } Text;
extern Text *sd_copy_bytes(const char *, I);
#ifdef SD_TLS
#define PROVIDER sdt_call
#define WRAPPER sd_os_transport
#else
#define PROVIDER sdp_call
#define WRAPPER sd_os_platform
#endif

extern char *PROVIDER(I, I, const char *, I, const char *, I, const char *, I, I, I, I *);
Text *WRAPPER(I op, I id, const Text *a, const Text *b, const Text *c, I x, I y) {
    I n = 0;
    char *raw = PROVIDER(op, id, a->data, a->n, b->data, b->n, c->data, c->n, x, y, &n);
    if (!raw) return sd_copy_bytes("", 0);
    Text *result = sd_copy_bytes(raw, n);
    free(raw);
    return result;
}
