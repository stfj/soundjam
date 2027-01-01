// The macOS libcurl socket hook checks the address of each connection attempt,
// including IPv6 and fallback addresses. A separate DNS preflight would race.
#pragma once
#include <arpa/inet.h>
#include <curl/curl.h>
#include <stdbool.h>
#include <stdint.h>

static inline bool sj_public_ipv4(uint32_t address) {
    const uint8_t *p = (const uint8_t *)&address; // network byte order
    switch (p[0]) {
        case 0: case 10: case 127: return false;
        case 100: return p[1] < 64 || p[1] > 127;
        case 169: return p[1] != 254;
        case 172: return p[1] < 16 || p[1] > 31;
        case 192: return p[1] != 168 && !(p[1] == 0 && (p[2] == 0 || p[2] == 2)) &&
                         !(p[1] == 88 && p[2] == 99);
        case 198: return p[1] != 18 && p[1] != 19 && !(p[1] == 51 && p[2] == 100);
        case 203: return !(p[1] == 0 && p[2] == 113);
        default: return p[0] < 224;
    }
}

static inline bool sj_public_ipv6(struct in6_addr address) {
    const uint8_t *p = address.s6_addr;
    // Global unicast only. Exclude protocol assignments, documentation
    // ranges and transition tunnels, including IPv4-mapped addresses.
    return (p[0] & 0xe0) == 0x20 &&
        !(p[0] == 0x20 && p[1] == 1 && (p[2] < 2 || (p[2] == 0x0d && p[3] == 0xb8))) &&
        !(p[0] == 0x20 && p[1] == 2) &&
        !(p[0] == 0x3f && p[1] == 0xff && p[2] < 16);
}

static inline curl_socket_t sj_open_public(void *context, curlsocktype purpose,
                                          struct curl_sockaddr *endpoint) {
    const struct sockaddr *addr = &endpoint->addr;
    if (purpose == CURLSOCKTYPE_IPCXN &&
        ((addr->sa_family == AF_INET && sj_public_ipv4(((const struct sockaddr_in *)addr)->sin_addr.s_addr)) ||
         (addr->sa_family == AF_INET6 && sj_public_ipv6(((const struct sockaddr_in6 *)addr)->sin6_addr)))) {
        return socket(endpoint->family, endpoint->socktype, endpoint->protocol);
    }
    *(bool *)context = true;
    return CURL_SOCKET_BAD;
}

// Swift can't call the variadic curl_easy_setopt directly. One fresh handle
// per request, with normal certificate and hostname checks and no redirects.
static inline long sj_fetch(CURL *curl, const char *url, struct curl_slist *headers,
                            const void *post, size_t length, curl_write_callback receive, void *data) {
    bool blocked = false;
    long status = 0;
    if (curl_easy_setopt(curl, CURLOPT_URL, url) ||
        curl_easy_setopt(curl, CURLOPT_PROTOCOLS_STR, "https") ||
        curl_easy_setopt(curl, CURLOPT_PROXY, "") ||
        curl_easy_setopt(curl, CURLOPT_NOSIGNAL, 1L) ||
        curl_easy_setopt(curl, CURLOPT_CONNECTTIMEOUT, 10L) ||
        curl_easy_setopt(curl, CURLOPT_TIMEOUT, 20L) ||
        curl_easy_setopt(curl, CURLOPT_OPENSOCKETFUNCTION, sj_open_public) ||
        curl_easy_setopt(curl, CURLOPT_OPENSOCKETDATA, &blocked) ||
        curl_easy_setopt(curl, CURLOPT_HTTPHEADER, headers) ||
        curl_easy_setopt(curl, CURLOPT_WRITEFUNCTION, receive) ||
        curl_easy_setopt(curl, CURLOPT_WRITEDATA, data)) return 0;
    if (post && (curl_easy_setopt(curl, CURLOPT_POSTFIELDSIZE, (long)length) ||
                 curl_easy_setopt(curl, CURLOPT_POSTFIELDS, post))) return 0;
    if (curl_easy_perform(curl) != CURLE_OK) return blocked ? -1 : 0;
    if (curl_easy_getinfo(curl, CURLINFO_RESPONSE_CODE, &status)) return 0;
    return status;
}

static inline const char *sj_header(CURL *curl, const char *name) {
    struct curl_header *header;
    return curl_easy_header(curl, name, 0, CURLH_HEADER, -1, &header) == CURLHE_OK ? header->value : NULL;
}
