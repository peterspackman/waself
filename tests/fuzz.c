#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
struct test { const char *name; unsigned flags; char kind; };
extern const struct test tests[]; extern const int count; extern void (*tab[])(void *);
typedef struct { uint64_t gpr[6], flags, rsi; uint8_t cc[16], j[32]; uint16_t cw, sw; uint32_t pad, mxcsr, was; uint8_t v[4][32]; uint8_t mem[128]; } ctx __attribute__((aligned(32)));
static uint64_t seed;
static uint64_t rnd(void) { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; return seed * 0x2545F4914F6CDD1Dull; }
static uint64_t num(void) {
  static const uint64_t s[] = {0, 1, 2, -1, -2, 0x7f, 0x80, 0xff, 0x7fff, 0x8000, 0xffff, 0x7fffffff, 0x80000000, 0xffffffff, 0x7fffffffffffffff, 0x8000000000000000, 0x100000000, 0x5555555555555555};
  uint64_t r = rnd();
  switch (r >> 61) { case 0: case 1: return s[rnd() % 18]; case 2: return rnd() & 0xff; case 3: return (int64_t)(int32_t)rnd(); default: return rnd(); }
}
static uint32_t f32(void) {
  static const uint32_t s[] = {0, 0x80000000, 0x7f800000, 0xff800000, 0x7fc00000, 0x3f800000, 0xbf800000, 0x3f000000, 0x40200000, 0x7f800001, 0xffa12345, 0x7fc54321, 0xffc00000, 0x00400000, 0x80000fff, 0x33800000, 0x4b800000, 0x4f000000, 0xcf000000, 0x5f000000, 0x7f7fffff, 1, 0x00800000};
  uint64_t r = rnd(); if (r >> 62 == 0) return s[rnd() % (sizeof s / sizeof *s)];
  float f = ((int64_t)rnd() >> 20) * (r & 1 ? 1e-9f : 1e-13f); if (r >> 62 == 1) f = (int)(rnd() % 200) * 0.5f - 50; uint32_t u; memcpy(&u, &f, 4); return u;
}
static uint64_t f64(void) {
  static const double s[] = {0, -0.0, 1.0 / 0.0, -1.0 / 0.0, 1, -1, 0.5, 2.5, -1.5, 2147483647.0, 2147483648.0, -2147483648.0, -2147483649.0, 9223372036854775807.0, -9223372036854775808.0, 1.7976931348623157e308, 4.9e-324, 2.2250738585072014e-308};
  uint64_t r = rnd(), u; double f;
  if (r >> 62 == 0) { if (r & 3) f = s[rnd() % (sizeof s / sizeof *s)]; else { static const uint64_t n[] = {0x7ff8000000000000, 0xfff8000000000000, 0x7ff0000000000001, 0xfff4000012345678, 0x7ff8000fedcba987, 0x000fffffffffffff, 0x8000000012345678, 0x3ca0000000000000, 0x47efffffffffffff, 0x3800000000000000, 0x380fffffffffffff}; return n[rnd() % (sizeof n / sizeof *n)]; } }
  else if (r >> 62 == 1) f = (int)(rnd() % 200) * 0.5 - 50; else f = (int64_t)rnd() * (r & 1 ? 1e-9 : 1e-19);
  memcpy(&u, &f, 8); return u;
}
static void f80(uint8_t *p) { long double f; double d; uint64_t u = f64(); memcpy(&d, &u, 8); f = d; if (rnd() & 1) f *= 1.000000000000001234L; memset(p, 0, 16); memcpy(p, &f, 10); }
int main(int argc, char **argv) {
  int a = atoi(argv[1]), b = atoi(argv[2]), loud = argc > 3;
  for (int i = a; i < b; i++) {
    uint64_t h = 1469598103934665603ull; char k = tests[i].kind;
    for (int n = 0; n < 200; n++) {
      ctx c; memset(&c, 0, sizeof c); seed = 88172645463325252ull + i * 7919 + n * 104729; for (int j = 0; j < 5; j++) rnd();
      for (int j = 0; j < 6; j++) c.gpr[j] = num();
      uint64_t fl = c.flags = (rnd() & 0x8d5) | 0x202;
      for (int j = 0; j < 4; j++) for (int l = 0; l < 4; l++) { uint64_t x = k == 's' || (k == 'i' && n % 3 == 1) ? f32() | (uint64_t)f32() << 32 : k == 'd' || (k == 'i' && n % 3 == 2) ? f64() : (n & 4 ? num() : rnd()); memcpy(c.v[j] + 8 * l, &x, 8); }
      for (int j = 0; j < 16; j++) { uint64_t x = k == 's' ? f32() | (uint64_t)f32() << 32 : k == 'd' || k == 'x' ? f64() : num(); memcpy(c.mem + 8 * j, &x, 8); }
      if (k == 'x') { if (strstr(tests[i].name, "tbyte ptr [rsi];")) { f80(c.mem); f80(c.mem + 16); } if (strstr(tests[i].name, "fild") || strstr(tests[i].name, "fi")) { uint64_t x = num(); memcpy(c.mem, &x, 8); if (!strstr(tests[i].name, "dword ptr [rsi]")) { x = f64(); if (strstr(tests[i].name, "fld qword ptr [rsi];")) memcpy(c.mem, &x, 8); } else { uint32_t y = f32(); memcpy(c.mem + 4, &y, 4); } } }
      c.was = 0x1f80 | (n & 8 && !PLAIN ? (n >> 4 & 3) << 13 : 0);
      // The same for the x87 unit, which can also round to fewer bits.
      c.cw = 0x37f; if (k == 'x' && n & 8) c.cw = (c.cw & ~0x300) | (n >> 4 & 3) << 10 | (n >> 6) % 3 * 0x100 ^ 0x300;
      ctx in = c; tab[i](&c); c.sw &= 0x3d;
      // Always compared: invalid, divide by zero, overflow, underflow. In other modes, inexact too.
      c.mxcsr &= PLAIN ? 0 : c.was & 0x6000 ? 0x3d : 0x1d; c.was = 0;
      // NaN payloads aren't compared then.
      if (PLAIN && (k == 's' || k == 'd')) for (uint8_t *p = c.v[0]; p < c.mem + 128; p += k == 's' ? 4 : 8) {
        float f; double d; memcpy(&f, p, 4); memcpy(&d, p, k == 's' ? 4 : 8); if (k == 's' ? f != f : d != d) memset(p, 0xff, k == 's' ? 4 : 8);
      }
      c.flags &= tests[i].flags; if (tests[i].flags != 0x8d5) memset(c.cc, 0, 16), memset(c.j, 0, 32);
      if (!strstr(tests[i].name, "ymm")) for (int j = 0; j < 4; j++) memset(c.v[j] + 16, 0, 16);
      for (size_t j = 0; j < sizeof c; j++) h = (h ^ ((uint8_t *)&c)[j]) * 1099511628211ull;
      if (loud) {
        printf("%d", n); static const char *g[] = {"ax", "bx", "cx", "dx", "r8", "r9"};
        for (int j = 0; j < 5; j++) { printf(" %s=%lx", g[j], in.gpr[j]); if (c.gpr[j] != in.gpr[j]) printf("->%lx", c.gpr[j]); }
        printf(" round=%d except=%x cw=%x sw=%x f=%lx->%lx cc=", in.was >> 13 & 3, c.mxcsr, in.cw, c.sw, fl, c.flags); for (int j = 0; j < 16; j++) printf("%d", c.cc[j]); printf(" %d%d", c.j[0], c.j[1]);
        for (int j = 0; j < 4; j++) { uint64_t *x = (void *)in.v[j], *y = (void *)c.v[j]; if (k == 'i' && !strstr(tests[i].name, "mm")) break; printf(" v%d=%016lx_%016lx", j, x[1], x[0]); if (memcmp(x, y, 32)) printf("->%016lx_%016lx_%016lx_%016lx", y[3], y[2], y[1], y[0]); }
        for (int j = 0; j < 8; j++) { uint64_t x, y; memcpy(&x, in.mem + 8 * j, 8); memcpy(&y, c.mem + 8 * j, 8); if (x != y || (j < 2 && strstr(tests[i].name, "rsi"))) printf(" m%d=%lx->%lx", j, x, y); }
        printf("\n");
      }
    }
    if (!loud) printf("%d %016lx\n", i, h); fflush(stdout);
  }
}
