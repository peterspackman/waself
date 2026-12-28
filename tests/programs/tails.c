// Long chains of tail calls between functions that pages may get in separate modules.
#include <stdio.h>
#include <stdlib.h>

typedef unsigned long u;
typedef u step(u n, u a, void *p);
#define FAR __attribute__((noinline, noclone, aligned(4096)))

FAR u one(u n, u a, void *p);
FAR u two(u n, u a, void *p);
FAR u three(u n, u a, void *p);
step *volatile steps[] = {one, two, three, one, three, two, two, one};

FAR u one(u n, u a, void *p) { return n ? two(n - 1, a * 3 + 1, p) : a; }
FAR u two(u n, u a, void *p) { return n ? three(n - 1, a ^ a >> 7, p) : a + 1; }
FAR u three(u n, u a, void *p) { return n ? one(n - 1, a + (u)n, p) : a + 2; }

#define JUMP(name, op) FAR u name(u n, u a, void *p) { step **t = p; return n ? t[(a ^ n) & 7](n - 1, a op, p) : a; }
JUMP(red, * 5 + 1)
JUMP(green, ^ n << 3)
JUMP(blue, + (a >> 9))
step *colours[] = {red, green, blue, green, red, blue, green, blue};

FAR u deep(u n, u a, void *p) { return n ? deep(n - 1, a, p) * 3 + colours[n & 7](n & 63, a, p) : one(1000, a, p); }

int main(void) {
  for (int i = 1; i <= 5; i++) {
    u n = 700001ul * i;
    printf("%lx %lx %lx\n", steps[i](n, i, 0), colours[i](n, i, colours), deep(30000 * i, i, colours));
  }
}
