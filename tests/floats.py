#!/usr/bin/env python3
"""Random functions that compute with doubles and floats, against this computer.

  tests/floats.py DIR [FUNCTIONS [SEED]]

Each is compiled in several ways, and run with ordinary and special numbers. Results must be the same to
the bit, except for the sign and the rest of a NaN. With --exact, a third of the runs change the way of
rounding, and there is another program that asks for the exception flags, which must be the same too.
"""
import concurrent.futures, os, random, shutil, subprocess, sys

here = os.path.dirname(os.path.abspath(__file__))
tool = os.path.join(here, '../target/release/waself')
d, count, seed = sys.argv[1], int((sys.argv[2:] or [40])[0]), int((sys.argv[3:] or [1])[0])
WAYS = [['-O1'], ['-O2'], ['-O3'], ['-O2', '-msse4.1'], ['-O3', '-mavx2', '-mfma'], ['-O0'], ['-O2', '-ffast-math', '-fno-finite-math-only', '-mno-daz-ftz']]


def function(r, k):
    """C code with doubles x0..x5, floats f0..f2, longs n0..n2, an array and a loop or two."""
    X, F, N = [f'x{i}' for i in range(6)], [f'f{i}' for i in range(3)], [f'n{i}' for i in range(3)]

    def ex(depth):
        c = r.random()
        if depth <= 0 or c < .2:
            return r.choice(X + X + X + ['a[i & 7]', 'a[(i + 3) & 7]', 'c.v', '%r' % r.choice([0.5, 1.0, -2.0, 3.25, 0.0, -0.0, 1e-300, 1e300, 1e-160])])
        a = ex(depth - 1)
        if c < .62: return f'({a} {r.choice("+-*/+-*")} {ex(depth - 1)})'
        if c < .67: return f'fabs({a})'
        if c < .72: return f'-({a})'
        if c < .76: return f'sqrt(fabs({a}))'
        if c < .80: return f'(double)(float)({a})'
        if c < .84: return f'(double){r.choice(F)}'
        if c < .87: return f'(double){r.choice(N)}'
        if c < .90: return f'floor({a})'
        if c < .94: return f'({a} {r.choice("< > <= >= == !=".split())} {ex(0)} ? {ex(0)} : {ex(depth - 1)})'
        if c < .96: return f'same({a})'
        if c < .975: return f'two({a}, {ex(0)})'
        if c < .98: return f'turn({a})'
        return f'bits({a})'

    def stmt(depth):
        c = r.random()
        if c < .55: return f'{r.choice(X)} = {ex(3)};'
        if c < .65: return f'a[{r.choice(["i & 7", "(i * 3) & 7", "n0 & 7"])}] {r.choice(["=", "+="])} {ex(2)};'
        if c < .72: return f'{r.choice(F)} = {r.choice(["(float)" + ex(1), f"{r.choice(F)} {r.choice("+-*/")} {r.choice(F)}", f"sqrtf(fabsf({r.choice(F)}))"])};'
        if c < .78:
            x = r.choice(X)
            return f'if (fabs({x}) < 1e9) {r.choice(N)} += (long){x};'
        if c < .82: return f'c.v = {ex(2)}; c.w = c.v {r.choice("+*")} c.w;'
        if c < .87: return f'{r.choice(X)} = {r.choice(X)};'
        if depth and c < .94: return f'if ({ex(1)} {r.choice("< > <= >= == !=".split())} {ex(1)}) {{ {stmt(0)} {stmt(0)} }} else {{ {stmt(0)} }}'
        if depth: return f'for (int j = 0; j < {r.randint(2, 6)}; j++) {{ {" ".join(stmt(0) for _ in range(r.randint(1, 4)))} }}'
        return f'{r.choice(X)} {r.choice("+-*")}= {r.choice(X)};'

    body = '\n        '.join(stmt(1) for _ in range(r.randint(3, 9)))
    return f'''
N double t{k}(double *a, double x0, double x1, double x2, float f0, long n0, int m) {{
    double x3 = x0 {r.choice("+-*")} 0.75, x4 = {r.choice(["0", "x1", "a[1]", "-x2"])}, x5 = {r.choice(["1", "a[2]", "x0"])};
    float f1 = f0 * 1.5f, f2 = 2;
    long n1 = n0 * 3, n2 = 1;
    struct {{ double v, w; }} c = {{x2, x1}};
    for (int i = 0; i < m; i++) {{
        {body}
    }}
    a[0] = x0; a[1] = x1; a[2] = x2; a[3] = x3; a[4] = f0 + f1; a[5] = f2; a[6] = n0 ^ n1 ^ n2; a[7] = c.w;
    return x4 {r.choice("+-")} x5;
}}'''


def source(r, exact, flags):
    return f'''#include <fenv.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#define N __attribute__((noinline))
N static double same(double x) {{ return x; }}
N static double two(double a, double b) {{ return a * 0.5 + b; }}
static int way, turns;
static const int ways[] = {{FE_TONEAREST, FE_UPWARD, FE_DOWNWARD, FE_TOWARDZERO}};
N static double turn(double x) {{ if (turns) fesetround(ways[++way & 3]); return x; }}
static inline double bits(double x) {{ uint64_t u; memcpy(&u, &x, 8); u ^= 1ull << 52; memcpy(&x, &u, 8); return x; }}
{''.join(function(r, k) for k in range(count))}
static double (*const all[])(double *, double, double, double, float, long, int) = {{{', '.join(f't{k}' for k in range(count))}}};
static const double special[] = {{0.0, -0.0, 1.0, -1.5, 3e5, 1e-310, 5e-324, 2.2250738585072014e-308, 1.7e308, -1e200, 1e-200, INFINITY, -INFINITY, NAN, 0.1, 7.0}};
static uint64_t show(double x) {{ uint64_t u; memcpy(&u, &x, 8); return x != x ? 0x7ff8dead : u; }}
int main(void) {{
    uint32_t s = 1;
    for (int k = 0; k < {count}; k++)
        for (int t = 0; t < 60; t++) {{
            double v[11];
            for (int i = 0; i < 11; i++) {{ s = s * 1103515245 + 12345; int z = s >> 16 & 0x7fff; v[i] = t < 20 || z % 9 ? (z - 16000) / 128.0 : special[z >> 5 & 15]; }}
            {'feclearexcept(FE_ALL_EXCEPT);' if flags else ''}
            turns = {int(exact)} && t >= 40;
            fesetround(ways[way = turns ? t & 3 : 0]);
            volatile double q = all[k](v, v[8], v[9], v[10], (float)v[3], s >> 20, t % 13 + 1);
            fesetround(FE_TONEAREST);
            uint64_t h = show(q);
            for (int i = 0; i < 8; i++) h = h * 1000003 ^ show(v[i]);
            printf("t%d %d %016llx %016llx{' %x' if flags else ''}\\n", k, t, (unsigned long long)show(q), (unsigned long long)h{', fetestexcept(FE_ALL_EXCEPT & ~FE_INEXACT)' if flags else ''});
        }}
}}
'''


def one(job):
    way, exact, flags = job
    name = f'{d}/f{WAYS.index(way)}{"e" * exact}{"x" * flags}'
    with open(name + '.c', 'w') as f:
        f.write(source(random.Random(f'{seed} {way} {flags}'), exact, flags))
    subprocess.run(['gcc', *way, '-w', '-fno-math-errno', *(['-frounding-math', '-ftrapping-math'] if flags else []), '-o', name, name + '.c', '-lm'], check=True)
    want = subprocess.run([name], stdout=subprocess.PIPE).stdout.decode().split('\n')
    avx = (['--avx'] if '-mavx2' in way else []) + ['--exact'] * exact
    subprocess.run([os.environ.get('TOOL', tool), os.path.abspath(name), *avx, '-q', '-o', name + '.wasm'], check=True)
    got = subprocess.run([shutil.which('node'), '--no-warnings', here + '/wasi.mjs', name + '.wasm'], stdout=subprocess.PIPE, stderr=subprocess.STDOUT).stdout.decode(errors='replace').split('\n')
    bad = [(a, b) for a, b in zip(want, got) if a != b] or ([('lines', len(want), len(got), got[-3:])] if len(want) != len(got) else [])
    return ' '.join(way) + ', exact' * exact + ', flags' * flags, len(want) - 1, bad


os.makedirs(d, exist_ok=True)
wrong = 0
with concurrent.futures.ThreadPoolExecutor(7) as pool:
    for name, n, bad in pool.map(one, [(w, *k) for w in WAYS for k in ((False, False), (True, False), (True, True))]):
        wrong += bool(bad)
        print(f'{name:70} {n} results, ' + (f'{len(bad)} differ in {len({b[0].split()[0] for b in bad})} functions, such as {bad[0]}' if bad else 'the same'))
sys.exit(wrong > 0)
