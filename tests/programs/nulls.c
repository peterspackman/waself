// Null pointers fault in all addressing modes, and nothing else does.
#include <setjmp.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>

struct S { long a; struct S *next; double d; char c[40]; int (*f)(struct S *); };
static sigjmp_buf back;
static void handler(int sig, siginfo_t *i, void *c) {
    printf(" signal %d code %d address %ld", sig, i->si_code, (long)i->si_addr);
    siglongjmp(back, 1);
}
#define O __attribute__((noinline))
O static long get(struct S *s) { return s->a; }
O static void put(struct S *s, long v) { s->next = (void *)v; }
O static double fp(struct S *s) { return s->d * 2; }
O static int method(struct S *s) { return s->f(s); }
O static int call(int (*f)(void)) { return f() + 1; }
O static long list(struct S *s, int n) { long t = 0; for (int i = 0; i < n; i++, s = s->next) t += s->a; return t; }
O static long inner(struct S *s) { long *p = &s->next->a; long t = 0; for (int i = 0; i < 3; i++) t += p[1]; return t; }
O static int text(char *s) { int n = 0; while (*s++) n++; return n; }
O static void add(int *p) { ++*p; }
O static long deep(struct S *s, int n) { volatile long x[4] = {n}; return n ? deep(s, n - 1) + x[0] : s->a; }
O static void copy(struct S *a, struct S *b) { *a = *b; }
// Not near 0.
O static long far_index(char *base, long i) { return *(base + i); }
O static long before(long *p) { return p[-1]; }

#define TRY(what, e) do { printf("%s:", what); if (!sigsetjmp(back, 1)) { long v = (long)(e); printf(" %ld", v); } puts(""); } while (0)

int main(int argc, char **argv) {
    struct sigaction a = {.sa_sigaction = handler, .sa_flags = SA_SIGINFO};
    sigaction(SIGSEGV, &a, 0);
    struct S y = {2, 0, 1.5, "text", 0}, x = {1, &y, 2.5, "more", 0}, *volatile null = 0;
    volatile int kept = 7;
    for (int round = 0; round < 3; round++) {
        TRY("get", get(null));
        TRY("get x", get(&x));
        TRY("put", (put(null, 1), 0));
        TRY("double", fp(null));
        TRY("double x", fp(&x));
        TRY("method", method(null));
        TRY("no method", method(&x));
        TRY("call", call((void *)null));
        TRY("list", list(&x, 5));
        TRY("list of 2", list(&x, 2));
        TRY("inner", inner(&y));
        TRY("inner x", inner(&x));
        TRY("text", text((char *)null));
        TRY("text x", text(x.c));
        TRY("add", (add((int *)null), 0));
        TRY("deep", deep(null, 20));
        TRY("deep x", deep(&x, 20));
        TRY("copy from", (copy(&x, null), 0));
        TRY("copy to", (copy(null, &y), 0));
        TRY("index", far_index((char *)(long)round, (long)x.c));
        TRY("before", before(&y.a + 1));
        kept++;
    }
    printf("kept %d\n", kept);
    fflush(stdout);
    // Fatal without a handler, or if blocked or ignored.
    for (int how = 0; how < 3; how++) {
        int st;
        if (!fork()) {
            signal(SIGSEGV, how == 2 ? SIG_IGN : SIG_DFL);
            sigset_t s;
            sigemptyset(&s);
            sigaddset(&s, SIGSEGV);
            if (how == 1) sigprocmask(SIG_BLOCK, &s, 0);
            get(null);
            _exit(1);
        }
        wait(&st);
        printf("ended by %d\n", WTERMSIG(st));
    }
    return 0;
}
