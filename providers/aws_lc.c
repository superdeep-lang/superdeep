// Optional Linux adapter. Link the pinned static AWS-LC archives privately.
// Only the versioned table initializer is visible to the host.
#include <openssl/ssl.h>
#include <openssl/err.h>
#include "../src/tls_api.h"
#if !defined(OPENSSL_IS_AWSLC) || !defined(__linux__)
#error "requires AWS-LC headers on Linux"
#endif

// Only translate the control operations used by the transport.
_Static_assert(SSL_ERROR_WANT_READ == 2 && SSL_ERROR_WANT_WRITE == 3 &&
               SSL_ERROR_ZERO_RETURN == 6, "unexpected retry ABI");
_Static_assert(BIO_FLAGS_WRITE == 2 && BIO_FLAGS_SHOULD_RETRY == 8 &&
               BIO_CTRL_FLUSH == 11 && BIO_C_GET_FD == 105, "unexpected output BIO ABI");
static long context_control(CTX *ctx, int op, long value, void *unused) {
    if (op == 41 && value == 1 && !unused) return SSL_CTX_set_read_ahead(ctx, 1);
    if (op != 123 || value != TLS1_2_VERSION || unused) return 0;
    const uint16_t groups[] = {SSL_GROUP_X25519_MLKEM768, SSL_GROUP_X25519,
        SSL_GROUP_SECP256R1, SSL_GROUP_SECP384R1, SSL_GROUP_SECP521R1};
    return SSL_CTX_set_min_proto_version(ctx, TLS1_2_VERSION) &&
           SSL_CTX_set1_group_ids(ctx, groups, sizeof groups / sizeof groups[0]) &&
           SSL_CTX_set_ciphersuites(ctx, "TLS_AES_256_GCM_SHA384:TLS_CHACHA20_POLY1305_SHA256:"
                                        "TLS_AES_128_GCM_SHA256") &&
           SSL_CTX_set_cipher_list(ctx, "ECDHE+AESGCM:ECDHE+CHACHA20") &&
           SSL_CTX_set_num_tickets(ctx, 2);
}

static long hostname(SSL *ssl, int op, long value, void *name) {
    return op == 55 && value == 0 && name && SSL_set_tlsext_host_name(ssl, name);
}

#undef SSL_ctrl
#undef SSL_CTX_ctrl
#define SSL_ctrl hostname
#define SSL_CTX_ctrl context_control
#define ENTRY(ret, name, args) name,
static const SdeepTLS api = { SSL_API(ENTRY) CRYPTO_API(ENTRY) };
__attribute__((visibility("default")))
const SdeepTLS *sdeep_aws_lc_v1(size_t bytes) {
    return bytes == sizeof api ? &api : NULL;
}
