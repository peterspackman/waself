// Several kinds of jump tables, and calls through pointers with every number of arguments.
#include <stdio.h>
#include <string.h>
#include <stdarg.h>
#include <setjmp.h>
// A shared table of offsets.
long tab8(long i, long x);
asm(".intel_syntax noprefix\n.text\n.globl tab8\n.type tab8,@function\ntab8:\n"
"mov rax, rdi\n mov ecx, 3\n and eax, 15\n jmp 5f\n.p2align 4\n1: add rsi, 1\n jmp 5f\n2: add rsi, 20\n jmp 5f\n3: imul rsi, 3\n jmp 5f\n4: mov rax, rsi\n ret\n"
"5: dec rcx\n js 4b\n mov rax, rdi\n shr rdi, 1\n and eax, 15\n lea r10, [rip+tt]\n movsxd rax, dword ptr [r10+rax*4]\n add rax, r10\n jmp rax\n.size tab8,.-tab8\n"
".section .rodata\n.p2align 2\ntt: .rept 5\n .long 1b-tt, 2b-tt, 3b-tt\n .endr\n .long 1b-tt\n.text\n.att_syntax\n");
// The index comes from `mul` or an 8-bit register, after a misleading bound.
long odd8(long i, long x);
asm(".intel_syntax noprefix\n.text\n.globl odd8\n.type odd8,@function\nodd8:\n"
"movzx eax, dil\n mov rcx, rsi\n mul rcx\n and al, 15\n cmp rax, 15\n ja 9f\n lea r10, [rip+to]\n movsxd rax, dword ptr [r10+rax*4]\n add rax, r10\n jmp rax\n"
"1: mov eax, 100\n ret\n2: mov eax, 200\n ret\n9: mov eax, 900\n ret\n.size odd8,.-odd8\n"
".section .rodata\n.p2align 2\nto: .rept 8\n .long 1b-to, 2b-to\n .endr\n.text\n.att_syntax\n");
typedef long (*F)();
__attribute__((noinline)) long a0(void) { return 7; }
__attribute__((noinline)) long a1(long a) { return a * 3; }
__attribute__((noinline)) long a6(long a, long b, long c, long d, long e, long f) { return a + 2*b + 3*c + 5*d + 7*e + 11*f; }
__attribute__((noinline)) long a8(long a, long b, long c, long d, long e, long f, long g, long h) { return a6(a,b,c,d,e,f) + 13*g + 17*h; }
__attribute__((noinline)) long va(long n, ...) { va_list p; va_start(p, n); double s = 0; for (int i = 0; i < n; i++) s += i & 1 ? va_arg(p, double) : va_arg(p, long); va_end(p); return s * 4; }
static F volatile table[8] = {(F)a0, (F)a1, (F)a6, (F)a8, (F)va};
__attribute__((noinline)) long tail(F f, long a, long b) { return f(b, a, 3L, 4L, 5L, 6L, 7L, 8L); }
__attribute__((noinline)) long pass(long a, long b) { return table[2](a, b, a, b, a, b); }   // rdi stays as it is
__attribute__((noinline, naked)) long hand(void) { asm("lea 1(%rdi,%rsi),%rax; ret"); }       // reads rdi without saying
__attribute__((noinline, naked)) long tramp(void) { asm("push %rbx; mov %rdi,%rbx; xor %edi,%edi; call *%rsi; add %rbx,%rax; pop %rbx; ret"); }
static jmp_buf jb;
__attribute__((noinline)) long leap(long v) { longjmp(jb, (int)v); }
__attribute__((noinline)) long interp(const unsigned char *p, long acc) {
  static const void *const ops[] = {&&o0,&&o1,&&o2,&&o3,&&o4,&&o5,&&o6,&&o7,&&o8,&&o9,&&oa,&&ob,&&oc,&&od,&&oe,&&of};
#define N goto *ops[*p++ & 15]
  long k = 0; double d = 1; N;
o0: return acc + k + (long)(d * 1000); o1: acc += 1; N; o2: acc *= 3; N; o3: acc ^= k; N; o4: k++; N; o5: d *= 1.5; N; o6: acc = table[1](acc); N;
o7: acc += table[2](acc, k, 1L, 2L, 3L, 4L); N; o8: k += acc & 7; N; o9: d += k; N; oa: acc -= *p++; N; ob: if (acc & 1) p++; N; oc: acc = pass(acc, k); N;
od: d /= 3; N; oe: acc = -acc; N; of: acc >>= 1; N;
}
__attribute__((noinline)) long sw(const unsigned char *s, int n) { long r = 0; for (int i = 0; i < n; i++) switch (s[i] % 37) {
#define C(k) case k: r = r * 31 + k + s[(i + k) % n]; break;
 C(0)C(1)C(2)C(3)C(4)C(5)C(6)C(7)C(8)C(9)C(10)C(11)C(12) case 13: r += table[1](r); break; C(14)C(15)C(16) case 17: r ^= i; case 18: r += 5; break; C(19)C(20)C(21)C(22)C(23)C(24)C(25)C(26)C(27) case 28: return r; C(29) default: r--; } return r; }
int main(void) {
  for (long i = 0; i < 40; i++) printf("%ld %ld ", tab8(i * 0x111, i), odd8(i * 7, i)); puts("");
  for (int i = 0; i < 4; i++) printf("%ld ", table[i](1L, 2L, 3L, 4L, 5L, 6L, 7L, 8L)); printf("%ld\n", table[4](4L, 10L, 2.5, 20L, 1.25));
  for (int i = 0; i < 4; i++) printf("%ld ", tail(table[i], 10, 20)); printf("%ld %ld %ld\n", pass(3, 4), ((long (*)(long, long))hand)(5, 6), ((long (*)(long, F))tramp)(100, table[0]));
  volatile int r = setjmp(jb); if (r < 5) { ((F volatile)leap)(r + 1L); } printf("leapt %d\n", r);
  unsigned char b[400]; unsigned s = 1; for (int t = 0; t < 60; t++) { for (int i = 0; i < 400; i++) { s = s * 1103515245 + 12345; b[i] = s >> 16; } b[380] = 0; memset(b + 381, 0, 19); printf("%ld %ld ", interp(b, t), sw(b, 300 + t)); }
  puts("");
}
