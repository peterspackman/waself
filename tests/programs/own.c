// A library calls its own functions through the PLT, and relies on registers that they preserve although
// the C ABI doesn't ask for it. Intel's compiler does that, in MKL.
#include <stdio.h>
#ifdef LIB
__asm__(".intel_syntax noprefix\n.text\n"
".globl saves\n.type saves, @function\nsaves: .cfi_startproc\npush rax; xor eax, eax; call inner; add rsp, 8; ret\n.cfi_endproc\n"
"inner: .cfi_startproc\npush rsi; push rcx; xor esi, esi; mov ecx, 1024; lea rax, [rsi + rcx]; pop rcx; pop rsi; ret\n.cfi_endproc\n"
".globl relies\n.type relies, @function\nrelies: .cfi_startproc\npush rbx; .cfi_def_cfa_offset 16\nlea rsi, [rdi + 8]; mov rcx, rdi\n"
"call saves@plt\nmov rbx, [rsi]; add rbx, [rcx]; add rax, rbx; pop rbx; .cfi_def_cfa_offset 8\nret\n.cfi_endproc\n"
".att_syntax\n");
#else
long relies(const long *p);
int main() {
  for (long i = 0; i < 3; i++) printf("%ld\n", relies((long[]){i * 7, 100}));
}
#endif
