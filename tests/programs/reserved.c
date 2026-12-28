// Reserves addresses, lets the kernel use a lot of memory, then uses the addresses.
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

static char b[1 << 20];

int main(void) {
    size_t sizes[] = {64 << 20, 512 << 20};
    for (int t = 0; t < 2; t++) {
        size_t n = sizes[t], part = 32 << 20;
        char *p = mmap(0, n, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
        if (p == MAP_FAILED) return 1;
        int f = memfd_create("x", 0);
        for (int i = 0; i < 100; i++) {
            memset(b, i + 1, sizeof b);
            if (write(f, b, sizeof b) != sizeof b) return 2;
        }
        // May be refused, but then nothing may have changed.
        for (size_t at = 0; at < 4 * part && at < n; at += part)
            if (!mprotect(p + at, part, PROT_READ | PROT_WRITE)) memset(p + at, 0xee, part);
        int bad = 0;
        for (int i = 0; i < 100; i++) {
            if (pread(f, b, sizeof b, (off_t)i << 20) != sizeof b) return 3;
            for (size_t j = 0; j < sizeof b; j += 511) bad += b[j] != i + 1;
        }
        printf("%zu MB reserved: %d bad\n", n >> 20, bad);
        close(f);
        if (munmap(p, n)) return 4;
    }
}
