#ifdef __APPLE__
#define _DARWIN_C_SOURCE
#else
#define _POSIX_C_SOURCE 200809L
#endif
#include <locale.h>
#ifdef __APPLE__
#include <xlocale.h>
#endif
#include "main.h"
#include <assert.h>
#include <stddef.h>
#include <stdio.h>

#include <pthread.h>
#include <string.h>

static void check_error(const char *why) {
    assert(sdeep_last_error() && strcmp(sdeep_last_error(), why) == 0);
    assert(sdeep_increment(2) == 3 && !sdeep_last_error());
}

static void decimal_calls(void) {
    locale_t before = uselocale((locale_t)0);
    const uint8_t fast[] = "15e-1", slow[] = "1.5000000000000000000";
    assert(sdeep_decimal_probe(fast, sizeof(fast)-1, false));
    assert(sdeep_decimal_probe(slow, sizeof(slow)-1, false));
    assert(!sdeep_decimal_probe((const uint8_t *)"1,5", 3, false));
    assert(!sdeep_last_error() && uselocale((locale_t)0) == before);
    assert(!sdeep_decimal_probe(fast, sizeof(fast)-1, true));
    check_error("1.5");
    assert(uselocale((locale_t)0) == before);
}

static void *exercise(void *arg) {
    const uint8_t s[] = {42};
    assert(sdeep_guarded(s, 1, 0) == 42);
    assert(sdeep_guarded(s, 1, -1) == 0);
    check_error("requires failed");
    assert(sdeep_contract_trap(1) == 0);
    check_error("ensures failed");
    assert(sdeep_contract_trap(2) == 0);
    check_error("invariant failed");
    const int id = *(int *)arg;
    const char *errors[] = {"index out of bounds", "assertion failed", "probe 3 failed",
                            "division by zero or integer overflow"};
    assert(!sdeep_last_error());
    for (int i = 0; i < 64; ++i) {
        int mode = (i + id) % 4;
        assert(sdeep_probe(mode + 1) == 0);
        check_error(errors[mode]);
        assert(sdeep_probe(0) == 7 && !sdeep_last_error());
    }
    assert(sdeep_workers(id ? 99 : 1) == 0);
    check_error(id ? "worker 99" : "worker 1");
    assert(sdeep_workers(-2) == 0);
    assert(sdeep_last_error() && strncmp(sdeep_last_error(), "worker ", 7) == 0);
    assert(sdeep_workers(-1) == 100 && !sdeep_last_error());
    return NULL;
}

int main(void) {
    const double src[] = {-2, 3.5, 0};
    double dst[3] = {0};
    assert(sdeep_transform(src, 3, dst, 3, 2) == 3);
    assert(dst[0] == -4 && dst[1] == 7 && dst[2] == 0);
    assert(sdeep_transform(NULL, 0, NULL, 0, 1) == 0);
    uint8_t bytes[] = {65, 0, 255};
    assert(sdeep_byte_sum(bytes, 3) == 320);
    assert(sdeep_byte_sum(NULL, 0) == 0);
    assert(sdeep_test_flag(true, 255) && !sdeep_test_flag(false, 255));
    assert(sdeep_increment(-4) == -3);
    assert(sdeep_echo(UINT64_MAX) == UINT64_MAX);
    assert(sdeep_small(65535, 3, -1) == 1);
    assert(sdeep_half(3.0f) == 1.5f);
    sdeep_fill(bytes, 3);
    assert(bytes[0] == 0 && bytes[1] == 1 && bytes[2] == 2);
    assert(sdeep_transform(NULL, 1, dst, 1, 2) == 0);
    check_error("invalid or overlapping C buffer range");
    assert(sdeep_transform(dst, 2, dst+1, 2, 2) == 0);
    check_error("invalid or overlapping C buffer range");
    // Use a comma-decimal host if installed. Also test an explicit thread
    // locale, whose identity must survive successful calls and traps.
    const char *name = "de_DE.UTF-8";
    if (!setlocale(LC_NUMERIC, name)) {
        name = "fr_FR.UTF-8";
        if (!setlocale(LC_NUMERIC, name)) name = "C";
    }
    assert(strcmp(localeconv()->decimal_point, strcmp(name, "C") ? "," : ".") == 0);
    decimal_calls();
    locale_t local = newlocale(LC_NUMERIC_MASK, name, (locale_t)0);
    assert(local);
    locale_t old = uselocale(local);
    assert(old);
    decimal_calls();
    assert(uselocale(old) == local);
    freelocale(local);
    sdeep_trap_void((const uint8_t *)"parent", 6);
    int ids[] = {0,1,2,3};
    pthread_t threads[4];
    for (int i = 0; i < 4; ++i)
        assert(pthread_create(&threads[i], NULL, exercise, &ids[i]) == 0);
    for (int i = 0; i < 4; ++i) assert(pthread_join(threads[i], NULL) == 0);
    check_error("parent");
    puts("C OK");
}
