// Linux. Check the kernel hint and the immediate push on a lone write.
#include "../src/tls.c"
#include <assert.h>

extern int BIO_write(BIO *, const void *, int);

int main(void) {
    assert(!pthread_once(&once, load) && loaded && buffered_method);
    int listener = tcp("127.0.0.1", 0, 1, now()+1000);
    struct sockaddr_in addr;
    socklen_t len = sizeof addr;
    assert(listener >= 0 && !getsockname(listener, (struct sockaddr *)&addr, &len));
    int client = tcp("127.0.0.1", ntohs(addr.sin_port), 0, now()+1000);
    int server = accept(listener, NULL, NULL);
    assert(client >= 0 && server >= 0 && configure(server, 0));
    BIO *bio = new_output(server);
    assert(bio);
    SocketBIO *io = lib.BIO_get_data(bio);
    begin_flight(io);
    assert(BIO_write(bio, "a", 1) == 1 && io->group == SINGLE);
    end_flight(io);
    char b[4];
    assert(read(client, b, 1) == 1 && *b == 'a');
    begin_flight(io);
    assert(BIO_write(bio, "b", 1) == 1 && io->group == NEED_PUSH);
    assert(BIO_write(bio, "c", 1) == 1 && io->group == SINGLE);
    end_flight(io);
    assert(read(client, b, 2) == 2 && !memcmp(b, "bc", 2));
    begin_flight(io);
    assert(BIO_write(bio, "d", 1) == 1 && io->group == NEED_PUSH);
    errno = EAGAIN;
    end_flight(io);
    assert(errno == EAGAIN && io->group == SINGLE);
    assert(read(client, b, 1) == 1 && *b == 'd');
    begin_flight(io);
    end_flight(io);
    assert(io->group == SINGLE);
    // Unrelated application writes and a later close have no outstanding hint.
    assert(BIO_write(bio, "e", 1) == 1 && io->group == SINGLE);
    assert(read(client, b, 1) == 1 && *b == 'e');
    assert(lib.BIO_free(bio));
    assert(!close(client) && !close(server) && !close(listener));
    puts("Linux single, paired and empty handshake flights and errno preservation passed");
}
