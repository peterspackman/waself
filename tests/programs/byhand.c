// Hand-written assembly: results in flags and argument registers, calls that preserve everything,
// functions that run into each other, MMX.
#include <stdint.h>
#include <stdio.h>
__asm__(".intel_syntax noprefix\n.text\n"
// returns whether rdi is a multiple of 8, in the zero flag
"flagged: mov rax, rdi; and eax, 7; ret\n"
".globl multiples\nmultiples: xor r8d, r8d\n1: call flagged; jne 2f; inc r8d\n2: dec rdi; jg 1b; mov eax, r8d; ret\n"
// takes the carry and gives one
"digit: adc rax, rdx; ret\n"
".globl carry\ncarry: mov rax, rdi; mov rdx, rsi; stc; call digit; setc cl; movzx ecx, cl; xor eax, ecx; ret\n"
// leaves the flags alone, which are used afterwards
"keeps: mov rdx, [rsp]; lea rax, [rax + 3]; ret\n"
".globl kept\nkept: xor eax, eax; cmp rdi, rsi; call keeps; ja 1f; lea rax, [rax + 10]\n1: cmp rsi, 5; jg 2f; call keeps; jl 2f; lea rax, [rax + 100]\n2: ret\n"
// through a table; the caller goes on with rcx and r8 to r11
".section .rodata\n.align 4\nways: .long way0 - ways, way1 - ways, way2 - ways\n.text\n"
"way0: mov eax, 5; ret\nway1: lea eax, [rdi + 1]; ret\nway2: mov eax, edi; imul eax, eax; ret\n"
".globl table\ntable: mov rcx, rdi; mov r8, rsi; mov r9d, 7; mov r10d, 11; mov r11d, 13; pcmpeqd xmm9, xmm9\n"
"lea rsi, [rip + ways]; movsxd rax, dword ptr [rsi + rdx * 4]; add rax, rsi; call rax\n"
"add rax, rcx; imul rax, r9; add rax, r8; imul rax, r10; xor rax, r11; movd edx, xmm9; add rax, rdx; ret\n"
// advances its pointers, then runs into a shared part
"both: movq mm0, [rdi]; lea rdi, [rdi + 8]; lea rsi, [rsi + 16]\nhalf: movq mm1, [rsi]; paddusb mm0, mm1; psadbw mm0, mm7; ret\n"
".globl walk\nwalk: pxor mm7, mm7; pxor mm6, mm6; mov ecx, edx\n1: call both; paddd mm6, mm0; dec ecx; jg 1b\n"
"movq mm0, [rdi]; call half; paddd mm6, mm0; movd eax, mm6; emms; ret\n"
// continues at an address in a register, with all others live
"twice: paddd xmm0, xmm0; paddd xmm5, xmm0; lea r10, [r10 + rcx]; ret\n"
"middle: call twice; add r11, 1; pxor xmm6, xmm5; jmp r8\n"
"first: lea r8, [rip + second]; call twice; jmp r8\n"
"second: paddd xmm5, xmm6; mov r9, r10; xor r9, r11; ret\n"
".globl onward\nonward: sub rsp, 8; movd xmm0, edi; movd xmm5, esi; movd xmm6, edx; xor r10d, r10d; mov r11, rdx; test ecx, ecx; je 1f\n"
"lea r8, [rip + third]; call middle; jmp 2f\n1: call first\n"
"2: paddd xmm5, xmm6; movd eax, xmm5; add rax, r9; add rax, r10; add rsp, 8; ret\n"
"fourth: lea r8, [rip + second]; call twice\nshare: paddd xmm5, xmm0; add r10, 3; jmp r8\n"
"fifth: lea r8, [rip + second]; sub rcx, 5; jmp share\n"
".globl shared\nshared: movd xmm0, edi; movd xmm5, esi; movd xmm6, edx; mov r10, rdx; mov r11, rdi; push rcx; call fourth; pop rcx; paddd xmm0, xmm5; push r9; call fifth; pop rax; add rax, r9; add rax, r10; movd ecx, xmm5; add rax, rcx; ret\n"
"third: lea r8, [rip + second]; inc rcx; jmp middle\n"
".att_syntax\n");
long onward(int a, int b, long c, long way), shared(long a, int b, long c, long d);
long multiples(long n), kept(unsigned long a, long b), carry(unsigned long a, unsigned long b), table(long a, long b, long way);
int walk(const uint8_t *a, const uint8_t *b, int n);
int main(void) {
    uint8_t a[400], b[400];
    for (int i = 0; i < 400; i++) a[i] = i * 37, b[i] = i * 11 + 5;
    for (long i = 1; i < 60; i += 9) printf("%ld %ld %ld\n", multiples(i), carry(-i, i - (i & 1)), carry(i, i));
    for (long i = 0; i < 9; i++) printf("%ld %d\n", table(i * 1000 + 3, i - 4, i % 3), walk(a, b, i + 1));
    for (long i = 0; i < 12; i++) printf("%ld %ld\n", onward(i * 77 + 1, i * 3, i ^ 5, i % 3), shared(i * 5 + 2, i, i * 9, i + 40));
    for (long i = 0; i < 20; i++) printf("%ld ", kept(i * 7 % 11, i % 8));
    puts("");
    return 0;
}
