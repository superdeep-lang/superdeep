/* Replay the same zlib oracle with no Python in the instrumented process. */
#include "codec.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(int argc, char **argv) {
    assert(argc == 2);
    FILE *file = fopen(argv[1], "rb");
    assert(file);
    uint32_t length;
    int count = 0;
    while (fread(&length, sizeof length, 1, file) == 1) {
        int32_t expected;
        assert(fread(&expected, sizeof expected, 1, file) == 1);
        int gzip = fgetc(file);
        assert(gzip == 0 || gzip == 1);
        size_t n = expected < 0 ? 0 : (size_t)expected;
        uint8_t *src = malloc(length + 1), *ref = malloc(n + 1), *dst = malloc(n + 1);
        assert(src && ref && dst);
        assert(fread(src, 1, length, file) == length && fread(ref, 1, n, file) == n);
        dst[n] = 123;
        int64_t result = sdeep_decode(src, length, gzip, dst, n);
        assert(!sdeep_last_error() && expected == result);
        assert(dst[n] == 123 && memcmp(ref, dst, n) == 0);
        size_t capacity = expected < 0 ? 4096 : n;
        uint8_t *direct = malloc(capacity + 1);
        assert(direct);
        memset(direct, 0xa5, capacity + 1);
        /* Force growth from an empty vector for valid outputs. For errors,
           give the retry adapter a real buffer and check atomic failure. */
        size_t hint = expected < 0 ? capacity : 0;
        result = sdeep_decode(src, length, gzip, direct, hint);
        assert(!sdeep_last_error() && result == expected);
        for (size_t i = 0; i <= capacity; ++i) assert(direct[i] == 0xa5);
        result = sdeep_decode_into(src, length, gzip, direct, capacity);
        assert(!sdeep_last_error() && result == expected);
        assert(direct[capacity] == 0xa5 && memcmp(ref, direct, n) == 0);
        if (n && count % 41 == 0) {
            memset(direct, 0xa5, n);
            assert(sdeep_decode(src, length, gzip, direct, n - 1) == expected);
            for (size_t i = 0; i < n; ++i) assert(direct[i] == 0xa5);
            assert(sdeep_decode_into(src, length, gzip, direct, n - 1) == -1);
            assert(!sdeep_last_error() && direct[n - 1] == 0xa5);
        }
        free(direct);
        free(src);
        free(ref);
        free(dst);
        ++count;
    }
    assert(feof(file) && !ferror(file) && count >= 48855);
    fclose(file);
    printf("flate replay OK %d\n", count);
    return 0;
}
