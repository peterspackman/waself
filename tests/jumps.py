#!/usr/bin/env python3
"""Classifies the indirect jumps that no table was found for. Usage: jumps.py MAPFILE (from --map)"""
import subprocess, collections, re, sys
im = []; j = []
for l in open(sys.argv[1]):
    a, p = l.split(); a = int(a, 16)
    if p == "jump": j.append(a)
    else: im.append((a, p))
im.sort(); by = collections.defaultdict(list)
for x in j:
    b, f = [i for i in im if i[0] <= x][-1]; by[f].append(x - b)
pat = collections.Counter(); ex = {}
for f, l in by.items():
    d = subprocess.run(["objdump", "-d", "-Mintel", "--no-show-raw-insn", f], capture_output=True, text=True).stdout.splitlines()
    idx = {}
    for i, s in enumerate(d):
        m = re.match(r"\s*([0-9a-f]+):\t(.*)", s)
        if m: idx[int(m[1], 16)] = i
    for x in l:
        if x not in idx: continue
        i = idx[x]; t = d[i].split("\t")[1]; ctx = d[max(0, i - 14):i + 1]
        kind = "mem" if "[" in t else "reg"
        if kind == "reg" and any("movsxd" in c and "*4" in c for c in ctx): kind = "TABLE4"
        if kind == "reg" and any("*8]" in c or "*8+" in c for c in ctx): kind = "TABLE8"
        if kind == "mem" and "*8" in t: kind = "TABLE8"
        k = (f.rsplit("/")[-1], kind); pat[k] += 1; ex.setdefault(k, []).append("\n".join(ctx))
for k, v in sorted(pat.items()): print(*k, v)
n = 0
for k, v in ex.items():
    if "TABLE" in k[1]:
        for e in v[:: max(1, len(v) // 3)][:3] if len(sys.argv) < 4 or sys.argv[3] in k[0] else []:
            n += 1
            if n <= int(sys.argv[2]): print("--", *k); print(e)
