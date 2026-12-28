// Changes the rounding mode but never reads exceptions: both versions of each function are used.
#include <fenv.h>
#include <math.h>
#include <setjmp.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
static unsigned long bits(double x) { unsigned long u; memcpy(&u, &x, 8); return u; }
__attribute__((noinline)) static double sum(const double *p, int n, int depth) {
    if (n == 1) return p[0] / 3;
    double a = sum(p, n / 2, depth + 1), b = sum(p + n / 2, n - n / 2, depth + 1);
    return a + b * 1.1;
}
__attribute__((noinline)) static void set(int m) { fesetround(m); }
// Within one function, with registers and flags live across the change.
__attribute__((noinline)) static double inside(double a, long n, unsigned m) {
    double r = a; unsigned old, now; long k = n;
    for (long i = 0; i < n; i++) {
        r = r * 1.1 + a / 3;
        // Constants: reading MXCSR would select the exact version from the start.
        old = 0x1f80, now = 0x1f80 | (m + i & 3) << 13;
        __asm__ volatile("ldmxcsr %0" : : "m"(now));
        r = r / 1.7 + k++; r -= a * (double)i;
        __asm__ volatile("ldmxcsr %0" : : "m"(old));
        r += 1.0 / (i + 7);
    }
    return r + k;
}
static jmp_buf jb;
__attribute__((noinline)) static void leap(int m) { fesetround(m); longjmp(jb, 1); }
static volatile double seen;
static void on(int s) { seen = 1.0 / (double)s * 3.3; fesetround(FE_UPWARD); }
int main(void) {
    static const int M[] = {FE_TONEAREST, FE_UPWARD, FE_DOWNWARD, FE_TOWARDZERO};
    double v[257]; float f[64], g[64];
    for (int i = 0; i < 257; i++) v[i] = i * 0.37 + 1;
    for (int i = 0; i < 64; i++) f[i] = i * 0.7f + 0.1f;
    signal(SIGUSR1, on);
    // Changes the mode repeatedly in the middle of a computation.
    double acc = 0.1;
    for (int r = 0; r < 40; r++) {
        set(M[r & 3]);
        acc = acc * 1.0000001 + 1.0 / (r + 3);
        for (int i = 0; i < 64; i++) g[i] = f[i] * 1.1f + f[63 - i] / 3;
        float t = 0; for (int i = 0; i < 64; i++) t += g[i];
        printf("%d %016lx %016lx %a %ld %016lx\n", r, bits(acc), bits(sum(v, 257, 0)), t, lrint(r + 0.5), bits(fma(acc, acc, -1)));
        printf(" inside %016lx\n", bits(inside(acc, r, r)));
        set(M[r & 3]);
        if (r % 5 == 0) { raise(SIGUSR1); printf(" signal %016lx, still %d, %016lx\n", bits(seen), fegetround() == M[r & 3], bits(acc / 3)); }
        if (r % 7 == 0) { volatile double k = acc; if (!setjmp(jb)) leap(M[r / 7 & 3]); printf(" leap %016lx\n", bits(k / 7)); }
    }
    set(FE_TONEAREST);
    printf("%016lx %.17g %.3f\n", bits(sum(v, 257, 0)), exp(1.5) + sin(2) + pow(1.1, 9.7), 2.0005);
}
