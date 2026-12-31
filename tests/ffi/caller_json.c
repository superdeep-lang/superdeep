#include "transactions.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>

static int64_t sum(const char *s) {
    return sdeep_sum_active((const uint8_t *)s, (int64_t)strlen(s));
}
int main(void) {
    assert(sum("") == 0);
    assert(sum("{\"active\":true,\"amount\":27,\"items\":[1,true,{}]}\r\n"
               "{\"amount\":71,\"active\":false}\n"
               "{\"act\\u0069ve\":true,\"amount\":15}") == 42);
    assert(sum("{\"active\":true,\"amount\":0}\n{bad}") == -1);
    assert(sum("{\"amount\":1}") == -1);
    assert(sum("{\"active\":true,\"amount\":1.0}") == -1);
    puts("C JSON OK");
}
