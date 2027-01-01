#!/usr/bin/env python3
"""Runs thousands of instruction variants on this CPU and in WebAssembly, and compares registers,
memory and flags. Usage: fuzz.py [WORKDIR] [FILTER]"""
import os, re, subprocess, sys
from concurrent.futures import ThreadPoolExecutor

here = os.path.dirname(os.path.abspath(__file__))
work = sys.argv[1] if len(sys.argv) > 1 else "/tmp/waself-fuzz"
flt = sys.argv[2] if len(sys.argv) > 2 else ""
os.makedirs(work, exist_ok=True)
CF, PF, AF, ZF, SF, OF = 1, 4, 16, 64, 128, 2048
ALL = CF | PF | AF | ZF | SF | OF
T = []  # (asm, flags to compare, kind: i, s (f32), d (f64), x (x87))
def t(asm, flags=ALL, kind="i", pre=""):
    T.append((asm, flags, kind, pre))

R = {8: ["al", "bl", "cl", "dl", "r8b"], 16: ["ax", "bx", "cx", "dx", "r8w"], 32: ["eax", "ebx", "ecx", "edx", "r8d"], 64: ["rax", "rbx", "rcx", "rdx", "r8"]}
PTR = {8: "byte ptr", 16: "word ptr", 32: "dword ptr", 64: "qword ptr", 128: "xmmword ptr", 80: "tbyte ptr"}
def mem(sz, a="[rsi+8]"): return f"{PTR[sz]} {a}"
for sz in (8, 16, 32, 64):
    a, b, c, d, e = R[sz]
    imm = {8: ["1", "-1", "0x55"], 16: ["1", "-1", "0x1234"], 32: ["1", "-1", "0x12345678"], 64: ["1", "-1", "0x12345678"]}[sz]
    for op in ("add", "sub", "adc", "sbb", "and", "or", "xor", "cmp", "test"):
        f = ALL & ~AF if op in ("and", "or", "xor", "test") else ALL
        t(f"{op} {a},{b}", f); t(f"{op} {e},{a}", f); t(f"{op} {mem(sz)},{b}", f); t(f"{op} {a},{a}", f)
        if op != "test": t(f"{op} {a},{mem(sz)}", f)
        for i in imm: t(f"{op} {b},{i}", f); t(f"{op} {mem(sz, '[rsi+r14*4]')},{i}", f)
    if sz == 8:
        for op in ("add", "sub", "cmp", "and", "mov", "xchg"): t(f"{op} ah,bl", ALL & ~AF); t(f"{op} cl,dh", ALL & ~AF); t(f"{op} bh,ch", ALL & ~AF)
    for op in ("inc", "dec", "neg", "not"): t(f"{op} {a}"); t(f"{op} {mem(sz)}")
    for op in ("shl", "shr", "sar", "rol", "ror", "rcl", "rcr"):
        s = op in ("shl", "shr", "sar")
        base = ALL & ~AF if s else ALL
        t(f"{op} {a},1", base); t(f"{op} {mem(sz)},1", base)
        for n in (3, 7, sz - 1): t(f"{op} {b},{n}", base & ~OF); t(f"{op} {mem(sz)},{n}", base & ~OF)
        lim = f"and cl,{7 if sz == 8 else 15 if sz == 16 else 63}"
        t(f"{op} {a},cl", base & ~OF & (~CF if sz < 32 else -1), pre=lim); t(f"{op} {mem(sz)},cl", base & ~OF & (~CF if sz < 32 else -1), pre=lim)
    t(f"mov {a},{b}"); t(f"mov {a},{mem(sz)}"); t(f"mov {mem(sz)},{d}"); t(f"mov {c},{imm[2]}"); t(f"xchg {a},{e}"); t(f"xchg {mem(sz)},{b}")
    t(f"xadd {a},{b}"); t(f"lock xadd {mem(sz)},{b}"); t(f"xadd {a},{a}"); t(f"cmpxchg {b},{c}"); t(f"lock cmpxchg {mem(sz)},{c}")
    t(f"mov {a},{b}; cmpxchg {b},{c}")
    for op in ("mul", "imul"): t(f"{op} {b}", CF | OF); t(f"{op} {mem(sz)}", CF | OF)
    if sz > 8:
        t(f"imul {a},{b}", CF | OF); t(f"imul {a},{mem(sz)}", CF | OF); t(f"imul {a},{b},100", CF | OF); t(f"imul {c},{mem(sz)},{imm[2]}", CF | OF)
        for op in ("bsf", "bsr"): t(f"{op} {a},{b}", ZF, pre=f"or {b},0x10"); t(f"{op} {a},{mem(sz)}", ZF, pre=f"or {mem(sz)},0x10")
        t(f"popcnt {a},{b}"); t(f"popcnt {a},{mem(sz)}"); t(f"tzcnt {a},{b}", CF | ZF); t(f"lzcnt {a},{b}", CF | ZF)
        for op in ("bt", "bts", "btr", "btc"):
            t(f"{op} {a},{b}", CF); t(f"{op} {a},5", CF); t(f"{op} {mem(sz)},5", CF); t(f"{op} {mem(sz,'[rsi]')},{c}", CF, pre="and rcx,127")
        for op in ("shld", "shrd"): t(f"{op} {a},{b},5", ALL & ~AF & ~OF); t(f"{op} {a},{b},cl", ALL & ~AF & ~OF, pre=f"and cl,{15 if sz == 16 else 63}"); t(f"{op} {mem(sz)},{b},5", ALL & ~AF & ~OF)
        t(f"movbe {a},{mem(sz)}"); t(f"movbe {mem(sz)},{a}")
        t(f"lea {a},[rbx+rcx*4+17]"); t(f"lea {a},[ebx+ecx*2-5]"); t(f"lea {a},[r8*8+3]")
        for cc in "o no b ae e ne be a s ns p np l ge le g".split(): t(f"cmov{cc} {a},{b}"); t(f"cmov{cc} {a},{mem(sz)}")
        t(f"push {a}; pop {b}") if sz == 64 else 0
    t(f"cld; mov rcx,5; lea rdi,[rsi+32]; rep movs{'bwdq'[(8, 16, 32, 64).index(sz)]}"); t(f"cld; mov ecx,3; mov rdi,rsi; rep stos{'bwdq'[(8, 16, 32, 64).index(sz)]}")
    t(f"cld; mov ecx,8; mov rdi,rsi; repne scas{'bwdq'[(8, 16, 32, 64).index(sz)]}"); t(f"cld; mov ecx,4; lea rdi,[rsi+1]; repe cmps{'bwdq'[(8, 16, 32, 64).index(sz)]}")
    t(f"std; mov ecx,3; lea rdi,[rsi+40]; lea rsi,[rsi+24]; rep movs{'bwdq'[(8, 16, 32, 64).index(sz)]}; cld"); t(f"cld; mov rdi,rsi; stos{'bwdq'[(8, 16, 32, 64).index(sz)]}; lods{'bwdq'[(8, 16, 32, 64).index(sz)]}")
for w, n in ((64, "r"), (32, "e")):
    a, b, c, d, e = R[w]
    t(f"andn {a},{b},{c}", CF | OF | ZF | SF); t(f"bextr {a},{b},{c}", ZF | CF | OF); t(f"blsr {a},{b}", ZF | SF | CF | OF); t(f"blsi {a},{b}", ZF | SF | CF | OF); t(f"blsmsk {a},{b}", ZF | SF | CF | OF)
    t(f"bzhi {a},{b},{c}", ZF | SF | CF | OF); t(f"rorx {a},{b},13"); t(f"shlx {a},{b},{c}"); t(f"shrx {a},{b},{c}"); t(f"sarx {a},{b},{c}"); t(f"mulx {a},{b},{c}"); t(f"pdep {a},{b},{c}"); t(f"pext {a},{b},{c}")
    t(f"bswap {a}"); t(f"movnti {mem(w)},{a}"); t(f"adcx {a},{b}"); t(f"adox {a},{b}")
for d in ("ax", "eax", "rax"):
    for s in ("bl", "byte ptr [rsi+3]", "bx", "word ptr [rsi+3]"):
        if d == "ax" and ("bx" in s or "word" in s): continue
        t(f"movzx {d},{s}"); t(f"movsx {d},{s}")
t("movzx ecx,bh"); t("movsx ecx,ch"); t("movsxd rax,ebx"); t("movsxd rax,dword ptr [rsi]")
for x in ("cbw", "cwde", "cdqe", "cwd", "cdq", "cqo", "stc", "clc", "cmc", "lahf", "nop", "xlatb" if 0 else "nop"): t(x)
t("sahf"); t("mov ah,bl; sahf"); t("salc" if 0 else "nop")
t("lock cmpxchg8b qword ptr [rsi]", ALL); t("mov rax,[rsi]; mov rdx,[rsi+8]; lock cmpxchg16b xmmword ptr [rsi]")
t("xor edx,edx; or ecx,1; div ecx", 0); t("xor edx,edx; or rcx,1; div rcx", 0); t("and edx,0xff; or rcx,0x1000; div rcx", 0); t("and edx,0xff; or ecx,0x1000; div ecx", 0)
t("movsx eax,ax; cdq; or ecx,3; and ecx,0xffff; idiv ecx", 0); t("cqo; sar rax,1; or rcx,3; shr rcx,1; idiv rcx", 0, pre="or cl,4"); t("and ax,0xff; or bl,1; div bl", 0); t("movsx ax,al; and bl,0x7f; or bl,2; idiv bl", 0); t("xor edx,edx; or cx,1; div cx", 0)
t("add eax,ebx; adc ecx,edx"); t("sub rax,rbx; sbb rcx,rdx"); t("add al,bl; adc cl,dl"); t("cmp eax,ebx; sbb eax,eax"); t("cmp rax,rbx; adc rcx,0"); t("neg rax; sbb rax,rax")
t("shl eax,cl; adc edx,0", 0, pre="and cl,31"); t("add ax,bx; jc 1f; inc ecx; 1: adc dx,cx", ALL); t("test eax,eax; js 1f; not ecx; 1: cmp ecx,edx"); t("dec eax; jnz 1f; stc; 1: rcl edx,1", CF)
t("enter 32,0; mov [rbp-8],rax; mov rbx,[rbp-8]; leave"); t("pushfq; pop rax; and eax,0x8d5", 0); t("push rax; push rbx; pop rcx; pop rdx"); t("push fs; push gs; pop rcx; pop rdx"); t("push fs; pop fs"); t("push ax; push bx; pop cx; pop dx"); t("push rax; push word ptr [rsp+2]; pop word ptr [rsp+4]; pop rbx"); t("push rax; pushw 0x1234; pop cx; pop rbx"); t("push rbp; mov rbp,rsp; push ax; pop dx; leave"); t("xor eax,eax; cmp ebx,ecx; sete al; lea edx,[rax+rax]")
t("crc32 eax,bl", ALL); t("crc32 eax,ebx"); t("crc32 rax,rbx"); t("mov ecx,3; 1: add eax,ebx; loop 1b", 0); t("jrcxz 1f; inc eax; 1: nop", 0)
sse_i = "paddb paddw paddd paddq paddsb paddsw paddusb paddusw psubb psubw psubd psubq psubsb psubsw psubusb psubusw pand pandn por pxor pavgb pavgw pmaxub pmaxsw pminub pminsw pmulhw pmulhuw pmullw pmuludq pmaddwd psadbw pcmpeqb pcmpeqw pcmpeqd pcmpgtb pcmpgtw pcmpgtd punpcklbw punpcklwd punpckldq punpcklqdq punpckhbw punpckhwd punpckhdq punpckhqdq packsswb packssdw packuswb pshufb pabsb pabsw pabsd phaddw phaddd phaddsw phsubw phsubd phsubsw pmaddubsw pmulhrsw psignb psignw psignd pcmpeqq pcmpgtq packusdw pmulld pmuldq pmaxsb pmaxsd pmaxud pmaxuw pminsb pminsd pminud pminuw pmovsxbw pmovsxbd pmovsxbq pmovsxwd pmovsxwq pmovsxdq pmovzxbw pmovzxbd pmovzxbq pmovzxwd pmovzxwq pmovzxdq phminposuw aesenc aesenclast aesdec aesdeclast aesimc".split()
for op in sse_i: t(f"{op} xmm0,xmm1"); (t(f"{op} xmm2,xmmword ptr [rsi]") if "pmov" not in op else 0)
for op in ("pmovsxbw", "pmovzxwd", "pmovzxdq"): t(f"{op} xmm0,qword ptr [rsi+1]")
t("pmovzxbd xmm0,dword ptr [rsi+1]"); t("pmovsxbq xmm0,word ptr [rsi+1]")
for op in "psllw pslld psllq psrlw psrld psrlq psraw psrad".split():
    for n in (0, 1, 7, 15, 31, 63, 64): t(f"{op} xmm0,{n}")
    t(f"{op} xmm0,xmm1", pre="mov eax,ecx; and eax,31; movd xmm1,eax"); t(f"{op} xmm0,xmm1")
for n in (0, 1, 5, 8, 15, 16, 20): t(f"pslldq xmm0,{n}"); t(f"psrldq xmm0,{n}"); t(f"palignr xmm0,xmm1,{n}")
for n in (0, 0x1b, 0x4e, 0xe5, 0x93): 
    for op in ("pshufd", "pshuflw", "pshufhw", "shufps", "shufpd" , "pblendw", "blendps", "blendpd", "insertps"): t(f"{op} xmm0,xmm1,{n if op != 'shufpd' and op != 'blendpd' else n & 3}")
    t(f"mpsadbw xmm0,xmm1,{n & 7}"); t(f"pclmulqdq xmm0,xmm1,{n & 0x11}"); t(f"dpps xmm0,xmm1,{n}", kind="s"); t(f"dppd xmm0,xmm1,{n & 0x33}", kind="d")
t("pblendvb xmm1,xmm2,xmm0"); t("blendvps xmm1,xmm2,xmm0"); t("blendvpd xmm1,xmm2,xmm0"); t("ptest xmm0,xmm1", ZF | CF); t("pxor xmm0,xmm0; ptest xmm0,xmm1", ZF | CF)
t("pmovmskb eax,xmm0"); t("movmskps eax,xmm0"); t("movmskpd eax,xmm0"); t("lddqu xmm0,[rsi+1]"); t("movdq2q" if 0 else "nop")
for m in ("movdqa xmm0,xmm1", "movdqu xmm0,[rsi+3]", "movdqu [rsi+3],xmm1", "movaps [rsi],xmm1", "movups xmm0,[rsi+1]", "movq xmm0,xmm1", "movq xmm0,[rsi]", "movq [rsi],xmm0", "movd xmm0,eax", "movd eax,xmm0", "movq xmm0,rax", "movq rax,xmm0", "movd xmm0,dword ptr [rsi]", "movd dword ptr [rsi],xmm1", "movss xmm0,xmm1", "movss xmm0,[rsi]", "movss [rsi],xmm0", "movsd xmm0,xmm1", "movsd xmm0,[rsi]", "movsd [rsi],xmm0", "movhps xmm0,[rsi]", "movhps [rsi],xmm0", "movlps xmm0,[rsi]", "movlps [rsi],xmm0", "movhpd xmm0,[rsi]", "movlpd [rsi],xmm1", "movhlps xmm0,xmm1", "movlhps xmm0,xmm1", "movddup xmm0,xmm1", "movddup xmm0,[rsi]", "movshdup xmm0,xmm1", "movsldup xmm0,xmm1", "unpcklps xmm0,xmm1", "unpckhps xmm0,xmm1", "unpcklpd xmm0,xmm1", "unpckhpd xmm0,xmm1", "pinsrb xmm0,eax,5", "pinsrw xmm0,eax,3", "pinsrd xmm0,eax,2", "pinsrq xmm0,rax,1", "pextrb eax,xmm0,5", "pextrw eax,xmm0,3", "pextrd eax,xmm0,2", "pextrq rax,xmm0,1", "pextrw word ptr [rsi],xmm0,3", "pextrb byte ptr [rsi],xmm0,9", "extractps eax,xmm0,2", "pinsrw xmm0,word ptr [rsi],6", "pinsrd xmm0,dword ptr [rsi],1", "movntdq [rsi],xmm0", "movntps [rsi],xmm0", "andps xmm0,xmm1", "andnps xmm0,xmm1", "orps xmm0,xmm1", "xorps xmm0,xmm1", "andpd xmm0,xmmword ptr [rsi]", "xorpd xmm0,xmm1", "maskmovdqu xmm0,xmm1" if 0 else "nop"): t(m)
for s, k in (("ss", "s"), ("sd", "d"), ("ps", "s"), ("pd", "d")):
    for op in "add sub mul div min max".split():
        t(f"{op}{s} xmm0,xmm1", kind=k); t(f"{op}{s} xmm0,{PTR[{'ss': 32, 'sd': 64}.get(s, 128)]} [rsi]", kind=k)
    t(f"sqrt{s} xmm0,xmm1", kind=k); t(f"cmp{s} xmm0,xmm1,0")
    for n in range(1, 8): t(f"cmp{s} xmm0,xmm1,{n}")
    for n in range(4): t(f"round{s} xmm0,xmm1,{n}", kind=k); t(f"round{s} xmm0,xmm1,{n + 8}", kind=k)
    if s[0] == "p": t(f"hadd{s} xmm0,xmm1", kind=k); t(f"hsub{s} xmm0,xmm1", kind=k); t(f"addsub{s} xmm0,xmm1", kind=k)
    else:
        t(f"comi{s} xmm0,xmm1"); t(f"ucomi{s} xmm0,xmm1"); t(f"ucomi{s} xmm0,xmm0"); t(f"ucomi{s} xmm0,xmm1; jp 1f; mov eax,5; 1: ja 2f; mov ebx,7; 2: jb 3f; mov ecx,1; 3: nop")
        for r in ("eax", "rax"):
            t(f"cvt{s}2si {r},xmm0"); t(f"cvtt{s}2si {r},xmm0"); t(f"cvtt{s}2si {r},{PTR[32 if s == 'ss' else 64]} [rsi]")
            t(f"cvtsi2{s} xmm0,{r}", kind=k)
        t(f"cvtsi2{s} xmm0,dword ptr [rsi]", kind=k); t(f"cvtsi2{s} xmm0,qword ptr [rsi]", kind=k)
for x in ("cvtss2sd xmm0,xmm1", "cvtps2pd xmm0,xmm1", "cvtdq2pd xmm0,xmm1"): t(x, kind="d")
for x in ("cvtsd2ss xmm0,xmm1", "cvtpd2ps xmm0,xmm1", "cvtdq2ps xmm0,xmm1"): t(x, kind="s")
for x in ("cvtps2dq xmm0,xmm1", "cvttps2dq xmm0,xmm1", "cvtpd2dq xmm0,xmm1", "cvttpd2dq xmm0,xmm1"): t(x)
for n in (0, 0x1a, 0x0c, 0x44, 0x18, 0x31, 0x58, 0x7d, 0x09, 0x46): t(f"pcmpistri xmm0,xmm1,{n}", ALL, pre="psrlw xmm1,9"); t(f"pcmpistrm xmm1,xmm2,{n}"); t(f"pcmpestri xmm0,xmm1,{n}"); t(f"pcmpestrm xmm0,xmm0,{n}")
for n in (1, 0x36): t(f"aeskeygenassist xmm0,xmm1,{n}")
def mm(asm, kind="i"): t(f"movq mm0,[rsi]; movq mm1,[rsi+8]; {asm}; movq [rsi+16],mm0; emms", kind=kind)
for op in "paddb paddw paddd paddq paddsb paddsw paddusb paddusw psubb psubw psubd psubq psubsb psubsw psubusb psubusw pand pandn por pxor pavgb pavgw pmaxub pmaxsw pminub pminsw pmulhw pmulhuw pmullw pmuludq pmaddwd psadbw pcmpeqb pcmpeqw pcmpeqd pcmpgtb pcmpgtw pcmpgtd punpcklbw punpcklwd punpckldq punpckhbw punpckhwd punpckhdq packsswb packssdw packuswb pshufb pabsb pabsw pabsd phaddw phaddd phaddsw phsubw phsubd phsubsw pmaddubsw pmulhrsw psignb psignw psignd".split():
    mm(f"{op} mm0,mm1"); mm(f"{op} mm0,{'dword' if op.startswith('punpckl') else 'qword'} ptr [rsi+9]")
for op in "psllw pslld psllq psrlw psrld psrlq psraw psrad".split():
    for n in (0, 3, 16, 33, 64): mm(f"{op} mm0,{n}")
    mm(f"{op} mm0,mm1"); mm(f"mov eax,ecx; and eax,31; movd mm1,eax; {op} mm0,mm1")
for n in (0, 1, 5, 8, 13, 16, 40): mm(f"palignr mm0,mm1,{n}"); mm(f"pshufw mm0,mm1,{n * 13 & 255}")
for op in ("pmovmskb eax,mm0", "pextrw eax,mm0,6", "pinsrw mm0,ebx,2", "pinsrw mm0,word ptr [rsi+3],7", "movd mm0,ebx", "movq mm0,rbx", "movd eax,mm1", "movq rax,mm1", "movd dword ptr [rsi+20],mm1; movq mm0,[rsi+16]", "movntq [rsi+24],mm1", "movdq2q mm0,xmm1", "movq2dq xmm0,mm1", "lea rdi,[rsi+33]; maskmovq mm0,mm1", "movq mm7,mm0; movq mm3,mm7; paddb mm0,mm3"): mm(op)
for op in ("cvtps2pi mm0,xmm1", "cvttps2pi mm0,xmm1", "cvtpd2pi mm0,xmm1", "cvttpd2pi mm0,xmm1", "cvttps2pi mm0,qword ptr [rsi+8]"): mm(op)
mm("cvtpi2ps xmm0,mm1", "s"); mm("cvtpi2pd xmm0,mm1", "d"); mm("cvtpi2ps xmm0,qword ptr [rsi+8]", "s")
t("lea rdi,[rsi+33]; maskmovdqu xmm0,xmm1")
t("fld qword ptr [rsi]; fstp st(0); movq mm1,[rsi+8]; movq mm0,mm7; movq [rsi+16],mm0; emms", kind="x"); t("movq mm0,[rsi]; movq mm1,[rsi+8]; fstp tbyte ptr [rsi+16]; fstp tbyte ptr [rsi+32]; emms", kind="x"); t("emms; fld1; fstp qword ptr [rsi]")
for op in ("cvtpi2ps", "cvtpi2pd"): t(f"fld qword ptr [rsi]; fld1; {op} xmm0,qword ptr [rsi+8]; fstp tbyte ptr [rsi+16]; fstp tbyte ptr [rsi+32]; emms", kind="x")
# ---- AVX (vector registers are compared in full)
for op in "vpaddb vpaddd vpaddq vpsubw vpand vpandn vpor vpxor vpcmpeqb vpcmpgtd vpunpcklbw vpunpckhdq vpackuswb vpshufb vpmaxub vpminud vpmulld vpmuludq vpmaddwd vpavgb vpsadbw vpsignw vphaddd".split():
    t(f"{op} xmm0,xmm1,xmm2"); t(f"{op} ymm0,ymm1,ymm2"); t(f"{op} ymm0,ymm1,ymmword ptr [rsi]")
for op in "vaddps vsubps vmulps vdivps vminps vmaxps vaddsubps vhaddps".split(): t(f"{op} ymm0,ymm1,ymm2", kind="s"); t(f"{op} xmm0,xmm1,xmm2", kind="s"); t(op.replace("ps", "pd") + " ymm0,ymm1,ymm2", kind="d")
for op in "vaddsd vsubsd vmulsd vdivsd vsqrtsd vminsd".split(): t(f"{op} xmm0,xmm1,xmm2", kind="d"); t(op[:-1] + "s xmm0,xmm1,xmm2" if 0 else "nop")
for o in ("132", "213", "231"):
    for op in ("vfmadd", "vfmsub", "vfnmadd", "vfnmsub"): t(f"{op}{o}sd xmm0,xmm1,xmm2", kind="d"); t(f"{op}{o}pd ymm0,ymm1,ymm2", kind="d"); t(f"{op}{o}ps ymm0,ymm1,ymm2", kind="s"); t(f"{op}{o}ss xmm0,xmm1,xmm2", kind="s")
    t(f"vfmaddsub{o}pd ymm0,ymm1,ymm2", kind="d")
for m in ("vperm2f128 ymm0,ymm1,ymm2,0x31", "vperm2i128 ymm0,ymm1,ymm2,0x20", "vperm2i128 ymm0,ymm1,ymm2,0x83", "vpermq ymm0,ymm1,0x4e", "vpermq ymm0,ymm1,0xd8", "vpermpd ymm0,ymm1,0x1b", "vpermd ymm0,ymm1,ymm2", "vpermps ymm0,ymm1,ymm2", "vpermilps ymm0,ymm1,0x1b", "vpermilpd ymm0,ymm1,5", "vpermilps ymm0,ymm1,ymm2", "vbroadcastss ymm0,xmm1", "vbroadcastsd ymm0,xmm1", "vbroadcastf128 ymm0,[rsi]", "vpbroadcastb ymm0,xmm1", "vpbroadcastw ymm0,xmm1", "vpbroadcastd ymm0,xmm1", "vpbroadcastq xmm0,xmm1", "vextracti128 xmm0,ymm1,1", "vinserti128 ymm0,ymm1,xmm2,1", "vinserti128 ymm0,ymm1,xmm2,0", "vextractf128 [rsi],ymm1,1", "vshufps ymm0,ymm1,ymm2,0x4e", "vshufpd ymm0,ymm1,ymm2,6", "vunpcklpd ymm0,ymm1,ymm2", "vpalignr ymm0,ymm1,ymm2,5", "vpslldq ymm0,ymm1,4", "vpsrlq ymm0,ymm1,9", "vpsllvd ymm0,ymm1,ymm2", "vpsrlvq ymm0,ymm1,ymm2", "vpsravd ymm0,ymm1,ymm2", "vpmovmskb eax,ymm1", "vmovmskpd eax,ymm1", "vmovmskps eax,ymm1", "vpblendd ymm0,ymm1,ymm2,0xa5", "vpblendvb ymm0,ymm1,ymm2,ymm3", "vblendvpd ymm0,ymm1,ymm2,ymm3", "vblendpd ymm0,ymm1,ymm2,5", "vptest ymm0,ymm1", "vmovdqa ymm0,ymm1", "vmovdqu ymm0,[rsi+1]", "vmovdqu [rsi+1],ymm1", "vmovddup ymm0,ymm1", "vmovq xmm0,xmm1", "vmovd xmm0,eax", "vmovss xmm0,xmm1,xmm2", "vmovsd xmm0,xmm1,xmm2", "vmovsd xmm0,[rsi]", "vpmovzxbw ymm0,xmm1", "vpmovsxdq ymm0,xmm1", "vpmaskmovd ymm0,ymm1,[rsi]", "vmaskmovpd [rsi],ymm1,ymm2", "vzeroall", "vzeroall; movsd xmm0,[rsi]; addsd xmm0,xmm0", "vcmppd ymm0,ymm1,ymm2,0x11", "vcmpps ymm0,ymm1,ymm2,0x1d", "vcmpsd xmm0,xmm1,xmm2,3", "vpsllw ymm0,ymm1,3", "vpsrad ymm0,ymm1,xmm2", "vpextrd eax,xmm1,3", "vpinsrd xmm0,xmm1,eax,2", "vpshufd ymm0,ymm1,0x1b", "vmovhpd xmm0,xmm1,[rsi]", "vcvtdq2pd ymm0,xmm1", "vcvttpd2dq xmm0,ymm1", "vroundpd ymm0,ymm1,9", "vtestpd xmm0,xmm1" if 0 else "nop"): t(m, ZF | CF if "ptest" in m else ALL)
t("vcvtps2pd ymm0,xmm1", kind="d"); t("vcvtpd2ps xmm0,ymm1", kind="s"); t("vcvtsd2ss xmm0,xmm1,xmm2", kind="s"); t("vsqrtpd ymm0,ymm1", kind="d")
t("xor eax,eax; vpcmpeqd ymm2,ymm2,ymm2; vpxor ymm3,ymm3,ymm3; vmovd xmm1,eax; vpbroadcastd ymm1,xmm1; vgatherdpd ymm0,[rsi+xmm1*8],ymm2")
# ---- x87: results are stored with 80 bits
def x(a): t(a, kind="x")
for op in "fadd fsub fsubr fmul fdiv fdivr".split(): x(f"fld qword ptr [rsi]; {op} qword ptr [rsi+8]; fstp tbyte ptr [rsi+16]"); x(f"fld qword ptr [rsi]; fld qword ptr [rsi+8]; {op}p st(1),st; fstp tbyte ptr [rsi+16]"); x(f"fld tbyte ptr [rsi]; fld tbyte ptr [rsi+16]; {op} st,st(1); fstp tbyte ptr [rsi+32]; fstp st(0)"); x(f"fild dword ptr [rsi]; {op} dword ptr [rsi+4]; fstp tbyte ptr [rsi+16]"); x(f"fld qword ptr [rsi]; {'fi' + op[1:]} dword ptr [rsi+4]; fstp tbyte ptr [rsi+16]")
for op in "fsqrt fabs fchs frndint fld1 fldpi fldz fldl2e fldl2t fldlg2 fldln2".split(): x(f"fld tbyte ptr [rsi]; {op}; fstp tbyte ptr [rsi+16]" + ("; fstp st(0)" if op.startswith("fld") else ""))
for a in ("fild qword ptr [rsi]; fstp tbyte ptr [rsi+16]", "fild word ptr [rsi]; fstp tbyte ptr [rsi+16]", "fld tbyte ptr [rsi]; fstp qword ptr [rsi+16]", "fld tbyte ptr [rsi]; fstp dword ptr [rsi+16]", "fld qword ptr [rsi]; fistp qword ptr [rsi+16]", "fld qword ptr [rsi]; fistp dword ptr [rsi+16]", "fld qword ptr [rsi]; fisttp qword ptr [rsi+16]", "fld dword ptr [rsi]; fst dword ptr [rsi+16]; fstp tbyte ptr [rsi+20]", "fld qword ptr [rsi]; fld qword ptr [rsi+8]; fxch; fstp tbyte ptr [rsi+16]; fstp tbyte ptr [rsi+32]", "fld qword ptr [rsi+8]; fild word ptr [rsi]; fscale; fstp tbyte ptr [rsi+16]; fstp st(0)", "fld qword ptr [rsi]; fxam; fstsw ax; fstp st(0); and ax,0x4700"): x(a)
for op in "fucomi fcomi".split(): x(f"fld qword ptr [rsi]; fld qword ptr [rsi+8]; {op} st,st(1); fstp st(0); fstp st(0)")
for op in "fcom fucom".split(): x(f"fld qword ptr [rsi]; fld qword ptr [rsi+8]; {op}pp; fstsw ax; and ax,0x4500; sahf")
for cc in "b e be u nb ne nbe nu".split(): x(f"fld qword ptr [rsi]; fld qword ptr [rsi+8]; cmp eax,ebx; fcmov{cc} st,st(1); fstp tbyte ptr [rsi+16]; fstp st(0)")
for op in ("fbstp", "fbld"): x(f"fild dword ptr [rsi]; fbstp [rsi+16]; fbld [rsi+16]; fstp tbyte ptr [rsi+32]")
for a in ("fld qword ptr [rsi+8]; fld qword ptr [rsi]; fprem; fstp tbyte ptr [rsi+16]; fstp st(0)", "fld qword ptr [rsi+8]; fld qword ptr [rsi]; fprem1; fstp tbyte ptr [rsi+16]; fstp st(0)", "fld tbyte ptr [rsi]; ftst; fstsw ax; and ax,0x4500; fstp st(0)", "fld qword ptr [rsi]; fistp word ptr [rsi+16]", "fld qword ptr [rsi]; fxtract; fstp tbyte ptr [rsi+16]; fstp tbyte ptr [rsi+32]"): x(a)
x("fnstcw word ptr [rsi+16]; mov ax,[rsi+16]; or ax,0xc00; mov [rsi+18],ax; fldcw [rsi+18]; fld qword ptr [rsi]; fistp dword ptr [rsi+20]; fldcw [rsi+16]"); x("fld qword ptr [rsi+8]; fld qword ptr [rsi]; fprem; fstp tbyte ptr [rsi+16]; fstp st(0)" if 0 else "fldz; fstp st(0)")

avx = "avx2" in open("/proc/cpuinfo").read()
T = [x for x in dict.fromkeys(T) if flt in x[0] and (avx or "ymm" not in x[0])]
asm = [".intel_syntax noprefix", ".text"]
conds = "o b e s p be l le".split()
# Memory operands of single-element loads and stores.
for n in (0, 0x10, 0x2a, 0x68, 0xf5): t(f"insertps xmm0,dword ptr [rsi+4],{n}"); t(f"vinsertps xmm0,xmm1,dword ptr [rsi+4],{n}")
for op, sz, n in (("pinsrb", 8, 11), ("pinsrw", 16, 5), ("pinsrd", 32, 2), ("pinsrq", 64, 1)): t(f"{op} xmm0,{mem(sz)},{n}"); t(f"v{op} xmm0,xmm1,{mem(sz)},{n}")
for op, sz, n in (("pextrb", 8, 11), ("pextrw", 16, 5), ("pextrd", 32, 2), ("pextrq", 64, 1), ("extractps", 32, 3)): t(f"{op} {mem(sz)},xmm1,{n}"); t(f"v{op} {mem(sz)},xmm1,{n}")
for op in ("movlps", "movhps", "movlpd", "movhpd"): t(f"{op} xmm0,{mem(64)}"); t(f"{op} {mem(64)},xmm1"); t(f"v{op} xmm0,xmm1,{mem(64)}"); t(f"v{op} {mem(64)},xmm1")
for x in ("bw", "bd", "bq", "wd", "wq", "dq"):
    for s in "sz": sz = 64 // {"bw": 1, "bd": 2, "bq": 4, "wd": 1, "wq": 2, "dq": 1}[x]; t(f"pmov{s}x{x} xmm0,{mem(sz)}"); t(f"vpmov{s}x{x} ymm0,xmm1"); t(f"vpmov{s}x{x} ymm0,{PTR[sz * 2] if sz < 64 else PTR[128]} [rsi]")
for r, p in (("xmm", 128), ("ymm", 256)):
    for op in ("vmaskmovps", "vmaskmovpd", "vpmaskmovd", "vpmaskmovq"): t(f"{op} {r}0,{r}1,[rsi]"); t(f"{op} [rsi],{r}1,{r}0")
# Negative indices, with and without most of the address in the displacement.
for d in ("vpgatherdd xmm0,[rdi+xmm1*4+8],xmm2", "vgatherdps ymm0,[rdi+ymm1*4+0x40],ymm2", "vpgatherdq ymm0,[rdi+xmm1*8+0x40],ymm2"): t(f"lea rdi,[rsi]; mov eax,-1; vmovd xmm1,eax; vpbroadcastd ymm1,xmm1; vpcmpeqd ymm2,ymm2,ymm2; vpxor ymm0,ymm0,ymm0; {d}; vpxor ymm1,ymm1,ymm1; mov edi,0")
for i, (a, fl, k, pre) in enumerate(T):
    asm += [f".globl s{i}; .type s{i},@function", f"s{i}:", "push rbx; push rbp; push r14; push r15; mov r15,rdi", "vmovdqu ymm0,[r15+128]; vmovdqu ymm1,[r15+160]; vmovdqu ymm2,[r15+192]; vmovdqu ymm3,[r15+224]" if "ymm" in a or a.startswith("v") else "movdqu xmm0,[r15+128]; movdqu xmm1,[r15+160]; movdqu xmm2,[r15+192]; movdqu xmm3,[r15+224]",
            "mov rax,[r15]; mov rbx,[r15+8]; mov rcx,[r15+16]; mov rdx,[r15+24]; mov r8,[r15+32]; mov r9,[r15+40]; lea rsi,[r15+256]; mov r14d,3; xor edi,edi; xor ebp,ebp"]
    if pre: asm.append(pre)
    asm += ["ldmxcsr [r15+124]; fldcw [r15+112]; push [r15+48]; popfq", a, "stmxcsr [r15+120]; fnstsw [r15+114]; fninit; mov [r15],rax; mov [r15+8],rbx; mov [r15+16],rcx; mov [r15+24],rdx; mov [r15+32],r8"]
    for j, c in enumerate(conds): asm.append(f"set{c} [r15+{64 + j}]; setn{c} [r15+{72 + j}]")
    asm += ["jl 8f; mov byte ptr [r15+80],1; 8: ja 9f; mov byte ptr [r15+81],1; 9:", "pushfq; pop [r15+48]; cld; mov dword ptr [rsp-8],0x1f80; ldmxcsr [rsp-8]",
            "sub rsi,r15; mov [r15+56],rsi", "vmovdqu [r15+128],ymm0; vmovdqu [r15+160],ymm1; vmovdqu [r15+192],ymm2; vmovdqu [r15+224],ymm3; vzeroupper" if "ymm" in a or a.startswith("v") else "movdqu [r15+128],xmm0; movdqu [r15+160],xmm1; movdqu [r15+192],xmm2; movdqu [r15+224],xmm3",
            "pop r15; pop r14; pop rbp; pop rbx; ret", ""]
asm += [".data", ".globl tab", "tab:"] + [f".quad s{i}" for i in range(len(T))] + ['.section .note.GNU-stack,"",@progbits']
open(f"{work}/stubs.s", "w").write("\n".join(asm) + "\n")
def esc(s): return '"' + s.replace('"', '\\"') + '"'
c = open(f"{here}/fuzz.c").read() + f"\nconst int count={len(T)};\nconst struct test tests[]={{" + ",\n".join(f"{{{esc(a)},{f},'{k}'}}" for a, f, k, _ in T) + "};\n"
open(f"{work}/fuzz.c", "w").write(c)
# PLAIN=1: without --exact.
plain = "PLAIN" in os.environ
subprocess.run(["gcc", "-O1", "-static", f"-DPLAIN={plain:d}", "-o", f"{work}/fuzz", f"{work}/fuzz.c", f"{work}/stubs.s"], check=True)
ch = os.environ.get("WASELF", f"{here}/../target/release/waself")
# HABITS=15: with relaxed SIMD. See `gen::HOST`.
subprocess.run([ch, f"{work}/fuzz", *([] if plain else ["--exact"]), *(["--habits", os.environ["HABITS"]] if "HABITS" in os.environ else []), "-q", "--names", "-o", f"{work}/fuzz.wasm"], check=True)
v = os.environ.get("VALIDATE", f"{here}/../target/release/examples/validate")
if os.path.exists(v):
    p = subprocess.run([v, f"{work}/fuzz.wasm"], capture_output=True, text=True)
    if p.returncode:
        for l in p.stdout.splitlines():
            m = re.search(r":s(\d+): ", l)
            print(l, "|", T[int(m[1])][0] if m else "")
        sys.exit("the module is not valid")
def run(args, wasm):
    cmd = ["node", "--no-warnings", f"{here}/wasi.mjs", f"{work}/fuzz.wasm"] if wasm else [f"{work}/fuzz"]
    p = subprocess.run(cmd + [str(a) for a in args], capture_output=True, text=True)
    return p.stdout.splitlines(), p.stderr, p.returncode
o, err, rc = run((0, 1), True)
if not o: sys.exit(f"the program does not start: exit {rc} {err[-1500:]}")
n = len(T); step = max(1, (n + 7) // 8); parts = [(i, min(i + step, n)) for i in range(0, n, step)]
def part(p):
    a, e, wa = run(p, False), None, []
    i = p[0]; crashes = 0
    # A crash stops one run; continue behind it.
    while i < p[1]:
        o, err, rc = run((i, p[1]), True)
        wa += o; i += len(o)
        if i < p[1]: wa.append(f"{i} crash {err.strip()[-200:]!r}"); i += 1; crashes += 1
        if crashes > 40: wa += [f"{j} crash (not tried)" for j in range(i, p[1])]; break
    return a[0], wa
bad = []
with ThreadPoolExecutor(8) as ex:
    for (p, (a, b)) in zip(parts, ex.map(part, parts)):
        for i, x, y in zip(range(*p), a, b):
            if x != y: bad.append((i, y))
print(f"{n} instruction variants, {n - len(bad)} agree")
for i, y in bad[:int(os.environ.get("SHOW", 40))]:
    print(f"\n#{i} {T[i][3]} | {T[i][0]}")
    if "crash" in y: print("  ", y); continue
    a, b = run((i, i + 1, 1), False)[0], run((i, i + 1, 1), True)[0]
    d = [(p, q) for p, q in zip(a, b) if p != q]
    print(f"   {len(d)} of {len(a)} inputs"); [print("   cpu ", p, "\n   wasm", q) for p, q in d[:2]]
sys.exit(1 if bad else 0)
