#include <netdb.h>
#include <string.h>
#include <unistd.h>
#include <stdio.h>
#include <stdlib.h>
static void entered(void) {
    const char *path = getenv("SUGARBUN_DNS_MARKER");
    if (path) { FILE *f = fopen(path, "w"); if (f) { fputs("entered", f); fclose(f); } }
}
#ifdef __APPLE__
static int delayed_lookup(const char *node, const char *service,
                          const struct addrinfo *hints, struct addrinfo **res) {
    if (node && strcmp(node, "sugarbun-audit.invalid") == 0) {
        entered();
        sleep(8);
        return EAI_NONAME;
    }
    return getaddrinfo(node, service, hints, res);
}
__attribute__((used)) static struct { const void *replacement; const void *original; }
interpose[] __attribute__((section("__DATA,__interpose"))) = {
    { (const void *)delayed_lookup, (const void *)getaddrinfo }
};
#else
#include <dlfcn.h>
int getaddrinfo(const char *node, const char *service,
                const struct addrinfo *hints, struct addrinfo **res) {
    if (node && strcmp(node, "sugarbun-audit.invalid") == 0) {
        entered();
        sleep(8);
        return EAI_NONAME;
    }
    int (*original)(const char *, const char *, const struct addrinfo *, struct addrinfo **) = dlsym(RTLD_NEXT, "getaddrinfo");
    return original(node, service, hints, res);
}
#endif
