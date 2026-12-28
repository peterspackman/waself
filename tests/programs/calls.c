// Calls through pointers: monomorphic, polymorphic and megamorphic; arguments in all kinds of
// registers, recursion, and calls that don't return normally.
#include <setjmp.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
typedef double (*op)(double, double, long, const char *);
#define OP(n, e) static __attribute__((noinline)) double n(double a, double b, long k, const char *s) { return e; }
OP(add, a + b * k) OP(sub, a - b + s[0]) OP(mul, a * b / (k + 1)) OP(last, k)
OP(len, a + strlen(s)) OP(neg, -a) OP(big, a > 1e9 ? a / 1e9 : a * 1.5) OP(rnd, (long)(a * 7) % 1000 + b)
static op ops[] = { add, sub, mul, last, len, neg, big, rnd };
static jmp_buf out;
static __attribute__((noinline)) long jump(long n) { if (n % 5000 == 4999) longjmp(out, 1); return n; }
static __attribute__((noinline)) long keep(long n) { return n ^ 3; }
struct node { long (*eval)(struct node *); struct node *l, *r; long v; };
static long leaf(struct node *n) { return n->v; }
static long sum(struct node *n) { return n->l->eval(n->l) + n->r->eval(n->r); }
static long dif(struct node *n) { return n->l->eval(n->l) * 3 - n->r->eval(n->r); }
static struct node *grow(int d, unsigned *s) {
    struct node *n = calloc(1, sizeof *n);
    *s = *s * 1103515245 + 12345;
    if (!d) return n->eval = leaf, n->v = *s >> 20, n;
    n->eval = *s >> 16 & 1 ? sum : dif;
    n->l = grow(d - 1, s); n->r = grow(d - 1, s);
    return n;
}
static int compare(const void *a, const void *b) { int x = *(const int *)a, y = *(const int *)b; return (x > y) - (x < y); }
static int back(const void *a, const void *b) { return compare(b, a); }
int main(int argc, char **argv) {
    int many = argc > 1 ? atoi(argv[1]) : 200000;
    double x = 1;
    op same = ops[argc - 1 & 7];
    for (int i = 0; i < many; i++) x = same(x, .5, i & 3, "same") * .75;
    printf("%.17g\n", x);
    for (int i = 0; i < many; i++) { x = ops[i % 3](x, 1.25, i & 7, "few") * .5; if (i % 50000 == 0) printf("%.17g\n", x); }
    for (int i = 0; i < many; i++) { x = ops[(i * 2654435761u) >> 29](x, 3, i & 15, "many"); if (!(x < 1e15 && x > -1e15)) x = i; }
    printf("%.17g\n", x);
    volatile long at = 0, all = 0;
    long (*volatile f)(long) = jump;
    if (setjmp(out)) { all += 1000000; f = at / 5000 % 2 ? keep : jump; at++; }
    while (at < many) { all += f(at); at++; }
    printf("%ld\n", all);
    unsigned s = 7;
    struct node *t = grow(14, &s);
    long v = 0;
    for (int i = 0; i < 20; i++) v = v * 31 + t->eval(t);
    printf("%ld\n", v);
    static int a[50000];
    for (int i = 0; i < 50000; i++) a[i] = (i * 2654435761u) >> 8;
    for (int k = 0; k < 4; k++) { qsort(a, 50000, sizeof *a, k % 2 ? back : compare); printf("%d %d\n", a[0], a[777]); }
    return 0;
}
