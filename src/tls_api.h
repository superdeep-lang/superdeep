// Private transport ABI. Append no fields without changing the initializer version.
// One table owns every object, including the certificate store and both BIOs.
#ifndef SDEEP_TLS_API_H
#define SDEEP_TLS_API_H
#include <stddef.h>
typedef struct ssl_st SSL;
typedef struct ssl_ctx_st CTX;
typedef struct ssl_method_st METHOD;
typedef struct X509_VERIFY_PARAM_st PARAM;
typedef struct x509_store_ctx_st STORE;
#ifdef __linux__
// Linux does not have SO_NOSIGPIPE. Route only the write side of the
// OpenSSL socket through send(MSG_NOSIGNAL), including handshake alerts.
typedef struct bio_st BIO;
typedef struct bio_method_st BIO_METHOD;
#define OUTPUT_API(X) \
    X(int, BIO_get_new_index, (void)) \
    X(BIO_METHOD *, BIO_meth_new, (int, const char *)) \
    X(void, BIO_meth_free, (BIO_METHOD *)) \
    X(int, BIO_meth_set_write, (BIO_METHOD *, int (*)(BIO *, const char *, int))) \
    X(int, BIO_meth_set_ctrl, (BIO_METHOD *, long (*)(BIO *, int, long, void *))) \
    X(BIO *, BIO_new_socket, (int, int)) \
    X(BIO *, BIO_new, (const BIO_METHOD *)) \
    X(int, BIO_free, (BIO *)) \
    X(void, BIO_set_data, (BIO *, void *)) \
    X(void *, BIO_get_data, (BIO *)) \
    X(void, BIO_set_init, (BIO *, int)) \
    X(void, BIO_clear_flags, (BIO *, int)) \
    X(void, BIO_set_flags, (BIO *, int))
#define BIND_API(X) X(void, SSL_set_bio, (SSL *, BIO *, BIO *))
#define SEND_FLAGS MSG_NOSIGNAL
#else
#define OUTPUT_API(X)
#define BIND_API(X) X(int, SSL_set_fd, (SSL *, int))
#define SEND_FLAGS 0
#endif
#define CRYPTO_API(X) \
    OUTPUT_API(X) \
    X(void, ERR_clear_error, (void)) \
    X(int, X509_VERIFY_PARAM_set1_host, (PARAM *, const char *, size_t)) \
    X(int, X509_VERIFY_PARAM_set1_ip_asc, (PARAM *, const char *))
#define SSL_API(X) \
    X(const METHOD *, TLS_client_method, (void)) \
    X(const METHOD *, TLS_server_method, (void)) \
    X(CTX *, SSL_CTX_new, (const METHOD *)) \
    X(int, SSL_CTX_set_num_tickets, (CTX *, size_t)) \
    X(int, SSL_CTX_up_ref, (CTX *)) \
    X(void, SSL_CTX_free, (CTX *)) \
    X(long, SSL_CTX_ctrl, (CTX *, int, long, void *)) \
    X(void, SSL_CTX_set_verify, (CTX *, int, int (*)(int, STORE *))) \
    X(int, SSL_CTX_set_default_verify_paths, (CTX *)) \
    X(int, SSL_CTX_load_verify_locations, (CTX *, const char *, const char *)) \
    X(int, SSL_CTX_use_certificate_chain_file, (CTX *, const char *)) \
    X(void, SSL_CTX_set_default_passwd_cb, (CTX *, int (*)(char *, int, int, void *))) \
    X(int, SSL_CTX_use_PrivateKey_file, (CTX *, const char *, int)) \
    X(int, SSL_CTX_check_private_key, (const CTX *)) \
    X(SSL *, SSL_new, (CTX *)) \
    X(void, SSL_free, (SSL *)) \
    BIND_API(X) \
    X(long, SSL_ctrl, (SSL *, int, long, void *)) \
    X(PARAM *, SSL_get0_param, (SSL *)) \
    X(long, SSL_get_verify_result, (const SSL *)) \
    X(int, SSL_accept, (SSL *)) \
    X(int, SSL_connect, (SSL *)) \
    X(int, SSL_read, (SSL *, void *, int)) \
    X(int, SSL_write, (SSL *, const void *, int)) \
    X(int, SSL_get_error, (const SSL *, int)) \
    X(const char *, SSL_get_version, (const SSL *)) \
    X(int, SSL_shutdown, (SSL *))
#define DECLARE(ret, name, args) ret (*name) args;
typedef struct { SSL_API(DECLARE) CRYPTO_API(DECLARE) } SdeepTLS;
#undef DECLARE
#endif
