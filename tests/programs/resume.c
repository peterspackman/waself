// Interruptions while flags are live around a loop, and in hand-written functions with results in
// unusual registers.
#include <stdio.h>
long sorted(long (*v)[2], long n);
double many(long n, double x), large(long n, double x);
asm(".intel_syntax noprefix\n.text\n"
// The branch back to 2 needs the flags of the comparison after the call.
".globl sorted\n.type sorted,@function\nsorted:\n"
"push rbx\n push r12\n push r13\n mov rbx, rdi\n mov r13, rsi\n mov r12d, 1\n jmp 3f\n"
"2: jg 8f\n add r12, 1\n add rbx, 16\n cmp r12, r13\n je 7f\n"
"3: mov rdi, rbx\n lea rsi, [rbx+16]\n call order\n test eax, eax\n jne 2b\n"
"mov rax, r12\n jmp 9f\n7: mov rax, -1\n jmp 9f\n8: mov rax, -2\n"
"9: pop r13\n pop r12\n pop rbx\n ret\n.size sorted,.-sorted\n"
// Two results in xmm9 and xmm10, after a loop with calls.
".type spread,@function\nspread:\n"
"movapd xmm9, xmm0\n movapd xmm10, xmm0\n"
"1: call step\n addsd xmm9, xmm0\n subsd xmm10, xmm9\n dec rdi\n jnz 1b\n ret\n.size spread,.-spread\n"
".type step,@function\nstep:\n mulsd xmm0, xmm0\n sqrtsd xmm0, xmm0\n ret\n.size step,.-step\n"
".globl many\n.type many,@function\nmany:\n"
"sub rsp, 8\n call spread\n movapd xmm0, xmm9\n mulsd xmm0, xmm10\n add rsp, 8\n ret\n.size many,.-many\n"
// The same, large enough to be split.
".type wide,@function\nwide:\n movapd xmm9, xmm0\n movapd xmm10, xmm0\n"
".rept 3000\n test edi, 5\n jz 1f\n addsd xmm9, xmm0\n1: subsd xmm10, xmm9\n inc edi\n .endr\n ret\n.size wide,.-wide\n"
".globl large\n.type large,@function\nlarge:\n"
"sub rsp, 8\n call wide\n movapd xmm0, xmm9\n mulsd xmm0, xmm10\n add rsp, 8\n ret\n.size large,.-large\n"
".att_syntax\n");
// No loop, so that this isn't where it is interrupted.
__attribute__((noinline)) int order(const long *a, const long *b) { return *a < *b ? -1 : *a > *b; }
int main(void) {
  static long v[200][2];
  for (int i = 0; i < 200; i++) v[i][0] = i * 7;
  for (int n = 2; n <= 200; n++) printf("%ld ", sorted(v, n));
  v[90][0] = v[89][0]; printf("%ld ", sorted(v, 200));
  v[50][0] = 0; printf("%ld\n", sorted(v, 200));
  for (int n = 1; n < 40; n++) printf("%g ", many(n, n * 0.5));
  for (int n = 1; n < 9; n++) printf("%g ", large(n, n * 0.5));
  puts("");
}
