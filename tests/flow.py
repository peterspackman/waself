#!/usr/bin/env python3
"""Random functions with tangled control flow, native and translated: do they compute the same?
Usage: flow.py DIR [FUNCTIONS [SEED [WASELF]]]"""
import os, random, subprocess, sys

out = sys.argv[1]; n = int(sys.argv[2]) if len(sys.argv) > 2 else 400; seed = int(sys.argv[3]) if len(sys.argv) > 3 else 1
tool = sys.argv[4] if len(sys.argv) > 4 else os.path.join(os.path.dirname(os.path.abspath(__file__)), "../target/release/waself")
R = random.Random(seed)
REGS = ["rax", "rbx", "rdx", "rdi", "r8", "r9", "r10", "r11", "r12", "xmm1", "xmm2"]
asm = [".intel_syntax noprefix", ".text"]; data = [".section .rodata", ".align 8"]

def step(r):
    a, b = R.choice(r), R.choice(r); k = R.randrange(1 << 30)
    if a[0] == "x": return f"movq xmm0,{b}; paddq {a},xmm0" if b[0] != "x" else f"paddq {a},{b}; psllq {b},1"
    if b[0] == "x": return f"movq rbp,{b}; add {a},rbp"
    return R.choice([f"add {a},{b}", f"xor {a},{b}", f"lea {a},[{a}+{b}*2+{k}]", f"imul {a},{b},{k | 1}", f"mov {a},{b}", f"rol {a},{k % 63 + 1}", f"mov {a},{k}", f"cmp {a},{b}; adc {a},{k}"])

for f in range(n):
    size = R.choice([3, 5, 8, 12, 20, 40, 90])
    # Few registers in some, so that others are only live here and there.
    r = R.sample(REGS, R.choice([4, 7, 11]))
    tables = [[R.randrange(size) for _ in range(R.choice([3, 9, 12, 20]))] for _ in range(R.choice([0, 1, 1, 2, 3]))]
    near = lambda i: min(size - 1, max(0, i + R.randrange(-3, 5))) if R.random() < .7 else R.randrange(size)
    asm += [f".globl f{f}; .type f{f},@function", f"f{f}: .cfi_startproc", "push rbx; push rbp; push r12; push r13; push r14; push r15", "mov r13,rsi; mov r14,rdi; mov r15d,3000"]
    asm += [f"mov {x},[rsi+{8 * i}]" if x[0] == "r" else f"movq {x},[rsi+{8 * i}]" for i, x in enumerate(REGS) if x in r]
    # Tables whose address stays in a register, as compilers keep it.
    kept = R.random() < .5 and tables
    if kept: asm.append(f"lea rsi,f{f}t0[rip]")
    for b in range(size):
        asm.append(f"f{f}b{b}: dec r15d; js f{f}end")
        asm += [step(r) for _ in range(R.randrange(4))]
        c = R.choice([x for x in r if x[0] == "r"] or ["r14"]); kind = R.random()
        if tables and kind < .45:
            t = R.randrange(len(tables)); m = len(tables[t])
            asm.append(f"mov rcx,{c}; shr rcx,{R.randrange(20)}; xor ecx,r15d; and ecx,31")
            asm.append(f"cmp ecx,{m - 1}; ja f{f}b{near(b)}")
            base = "rsi" if kept and t == 0 else "rbp"
            if base == "rbp": asm.append(f"lea rbp,f{f}t{t}[rip]")
            asm.append(f"movsxd rcx,dword ptr [{base}+rcx*4]; add rcx,{base}; jmp rcx")
        elif kind < .85:
            asm.append(f"mov rcx,{c}; xor ecx,r15d; test ecx,{1 << R.randrange(6)}; {R.choice(['je', 'jne'])} f{f}b{near(b)}")
            if R.random() < .4 or b == size - 1: asm.append(f"jmp f{f}b{near(b)}")
        else: asm.append(f"jmp f{f}b{near(b)}")
    asm.append(f"f{f}end:")
    asm += [f"mov [r13+{8 * i}],{x}" if x[0] == "r" else f"movq [r13+{8 * i}],{x}" for i, x in enumerate(REGS) if x in r]
    asm += ["pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx; ret", ".cfi_endproc", f".size f{f},.-f{f}"]
    for t, l in enumerate(tables): data += [f"f{f}t{t}: .long " + ",".join(f"f{f}b{x}-f{f}t{t}" for x in l)]
os.makedirs(out, exist_ok=True)
open(f"{out}/flow.s", "w").write("\n".join(asm + data + ['.section .note.GNU-stack,"",@progbits', ""]))
open(f"{out}/flow.c", "w").write("#include <stdio.h>\n" + "".join(f"void f{i}(long,unsigned long*);" for i in range(n)) + "void (*all[])(long,unsigned long*)={" + ",".join(f"f{i}" for i in range(n)) + """};
int main(){for(int i=0;i<sizeof all/sizeof*all;i++){unsigned long h=0;for(int k=0;k<8;k++){unsigned long r[11];for(int j=0;j<11;j++)r[j]=(j+1)*0x9e3779b97f4a7c15*(k+1);all[i](k,r);for(int j=0;j<11;j++)h=h*31+r[j];}printf("%d %lx\\n",i,h);}}""")
subprocess.run(["gcc", "-O1", f"{out}/flow.s", f"{out}/flow.c", "-o", f"{out}/flow"], check=True)
a = subprocess.run([f"{out}/flow"], capture_output=True, text=True).stdout.splitlines()
p = subprocess.run([tool, "run", f"{out}/flow"], capture_output=True, text=True); b = p.stdout.splitlines()
bad = [i for i in range(n) if i >= len(b) or a[i] != b[i]]
print(f"{n} functions with random control flow, {n - len(bad)} agree", f"(first wrong: {bad[:8]})" if bad else "", p.stderr[-300:] if len(b) < n else "")
sys.exit(bool(bad))
