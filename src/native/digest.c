// Delegate to the same single implementation used by release binaries.
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>

typedef int64_t I;
typedef struct { I n; char data[]; } Text;
extern Text *sd_copy_bytes(const char *, I);
extern char *sdc_crypto(I, const char *, I, const char *, I, I, I *);
extern bool sdc_equal(const char *, I, const char *, I);

Text *sd_os_crypto(I op, const Text *a, const Text *b, I x) {
    I n = 0;
    char *raw = sdc_crypto(op, a->data, a->n, b->data, b->n, x, &n);
    if (!raw) return sd_copy_bytes("", 0);
    Text *result = sd_copy_bytes(raw, n);
    free(raw);
    return result;
}

I sd_os_ct_eq(const Text *a, const Text *b) {
    return sdc_equal(a->data, a->n, b->data, b->n);
}
