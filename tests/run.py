#!/usr/bin/env python3
"""Converts programs and compares what they do with what they do on this computer.

  tests/run.py [--stress] [--lazy] [--used] [--speed] [NAME...]

Each program is run natively and as wasm; output and exit status must be the same. With --stress, the
wasm is interrupted wherever that is possible; with --lazy, all but the first program is translated
while it runs; --used is --lazy with a recording of an earlier run. --speed measures instead; run it on an idle computer.
fuzz.py compares single instructions, browser.mjs drives pages.
"""
import concurrent.futures, os, shutil, subprocess, sys, tempfile

here = os.path.dirname(os.path.abspath(__file__))
tool = os.path.join(here, '../target/release/waself')
flags = [a for a in sys.argv[1:] if a.startswith('--')]
names = [a for a in sys.argv[1:] if not a.startswith('--')]
assert set(flags) <= {'--stress', '--speed', '--lazy', '--used'}, __doc__
stress = ['--stress'] if '--stress' in flags else []
used = '--used' in flags
lazy = ['--lazy'] if used or '--lazy' in flags else []
source = lambda n: os.path.join(here, 'programs', n)

PYTHON = '''import hashlib, json, re, decimal
print(hashlib.sha256(b"x" * 1000).hexdigest(), json.dumps({"a": [1, 2.5, None]}))
print(re.sub("(a+)b", "<\\\\1>", "xaaby"), decimal.Decimal(2).sqrt(), 3 ** 200 % 1000007, sorted("hello"))
try: 1 / 0
except ZeroDivisionError as e: print(e)'''
SHELL = 'for i in 1 2 3; do echo $((i * i)); done | sort -r | tr 1 x; f() { return 5; }; f; echo $? "${BASH_VERSION%%.*}"; (exit 3); exit $?'

COMPILE = '''cd "$1"; cat > ct.c <<'X'
'''+open(source('speed.c')).read()+'''X
cat > ct.cc <<'X'
'''+open(source('exc.cpp')).read()+'''X
gcc -O2 ct.c -o ct.1; gcc -O0 ct.c -o ct.2; g++ -std=c++20 -O1 ct.cc -o ct.3; md5sum ct.1 ct.2 ct.3'''
GIT = '''export HOME="$1" GIT_CONFIG_NOSYSTEM=1; mkdir "$1/git"; cd "$1/git"
export GIT_AUTHOR_DATE="2026-01-01 00:00:00 +0000" GIT_COMMITTER_DATE="2026-01-01 00:00:00 +0000"
git init -q -b main . 2>/dev/null; git config user.name x; git config user.email x@example.com
for i in 1 2 3; do echo "line $i" >> f; git add f; git commit -qm "c $i"; done
git checkout -q -b side HEAD~1; echo z > g; git add g; git commit -qm side; git log --oneline --all --graph
git diff main side; git gc -q; git fsck; git rev-parse HEAD; git archive HEAD | tar tf - | sort'''
MODULES = '''import asyncio, bz2, ctypes, curses, decimal, hashlib, lzma, multiprocessing, sqlite3, ssl, uuid, zlib
import xml.etree.ElementTree as E
c = sqlite3.connect(":memory:"); c.execute("create table t(a, b)")
c.executemany("insert into t values(?, ?)", [(i, i * i) for i in range(1000)])
print(c.execute("select sum(b), count(*) from t where a % 3 = 1").fetchone())
d = b"hello" * 5000
print([m.decompress(m.compress(d)) == d for m in (lzma, bz2, zlib)], E.fromstring("<a><b x='1'/></a>")[0].attrib)
print([hashlib.new(n, d).hexdigest()[:8] for n in ("md5", "sha1", "sha512", "sha3_256", "blake2b", "sm3")])
async def f(): await asyncio.sleep(.01); return 7
print(asyncio.run(f()), ctypes.CDLL(None).abs(-5), ctypes.CDLL(None).toupper(97))'''

# name: compiler command or None, programs to pack, arguments
TESTS = {
    'misc': (['gcc', '-O2', source('misc.c'), '-lm'], ['dash', 'echo'], []),
    'misc-static': (['gcc', '-O2', '-static', source('misc.c'), '-lm'], ['dash', 'echo'], []),
    'misc-O0': (['gcc', '-O0', source('misc.c'), '-lm'], ['dash', 'echo'], []),
    'rounding': (['gcc', '-O2', source('rounding.c'), '-lm'], [], []),
    'rounding-static': (['gcc', '-O2', '-static', source('rounding.c'), '-lm'], [], []),
    'by-hand': (['gcc', '-O2', source('byhand.c')], [], []),
    'own-plt': (['sh', '-c', 'gcc -O2 -shared -fPIC -DLIB -o "$3.so" "$0" && gcc -O2 -o "$3" "$0" "$3.so"', source('own.c')], [], []),
    'tail-calls': (['gcc', '-O2', source('tails.c')], [], []),
    'exceptions': (['g++', '-std=c++20', '-O2', source('exc.cpp')], [], []),
    'exceptions-static': (['g++', '-std=c++20', '-O2', '-static', source('exc.cpp')], [], []),
    # Converted with --avx; the host CPU must have AVX2 and FMA.
    'avx': (['gcc', '-O1', source('avx.c')], [], []),
    'python-avx': (None, ['python3'], ['-c', PYTHON]),
    'timers': (['gcc', '-O2', source('timers.c')], [], []),
    'ptys': (['gcc', '-O2', source('ptys.c')], [], []),
    'nulls': (['gcc', '-O2', source('nulls.c')], [], []),
    'nulls-O0': (['gcc', '-O0', source('nulls.c')], [], []),
    'tables': (['gcc', '-O2', source('tables.c')], [], []),
    'tables-O0': (['gcc', '-O0', source('tables.c')], [], []),
    'resume': (['gcc', '-O2', source('resume.c')], [], []),
    'twocodes': (['gcc', '-O2', source('twocodes.c')], [], []),
    'reserved': (['gcc', '-O2', source('reserved.c')], [], []),
    'perl': (None, ['perl', 'dash', 'echo'], ['-e', open(source('text.pl')).read()]),
    'python': (None, ['python3'], ['-c', PYTHON]),
    # Compilers: their output must be identical.
    'gcc': (None, ['bash', 'gcc', 'g++', 'cat', 'md5sum'], ['-c', COMPILE, 'sh', '{dir}']),
    'git': (None, ['bash', 'git', 'tar', 'mkdir', 'sort', 'cat'], ['-c', GIT, 'sh', '{dir}']),
    'crypto': (None, ['python3'], ['-c', open(source('crypto.py')).read()]),
    'python-modules': (None, ['python3'], ['-c', MODULES]),
    'bash': (None, ['bash', 'sort', 'tr'], ['-c', SHELL]),
}
TESTS['frozen'] = None
if shutil.which('go'):
    TESTS['go'] = (['sh', '-c', 'CGO_ENABLED=0 go build -o "$3" "$0"', source('nil.go')], [], [])


def call(cmd, **k):
    env = {'PATH': '/usr/local/bin:/usr/bin:/bin', 'HOME': '/root', 'LANG': 'C.UTF-8'}
    return subprocess.run(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=100, **{'env': env, **k})


def build(d, n, compiler, programs, options=()):
    first = []
    if compiler:
        call([*compiler, '-w', '-o', f'{d}/{n}'], env=os.environ, check=True)
        first = [f'{d}/{n}']
    r = call([tool, *first, *programs, '-q', *options, '-o', f'{d}/{n}.wasm'], env=os.environ)
    assert r.returncode == 0, r.stdout.decode()
    return (first or [shutil.which(programs[0])])[0]


def wasm(d, n, args):
    # Without a run-time translator.
    return [shutil.which('node'), '--no-warnings', f'{here}/wasi.mjs', f'{d}/{n}.wasm', *args]


def special(n):
    return (['--avx'] if n.endswith('avx') else []) + (['--exact'] if n.startswith('rounding') else [])


WAITS = '''import hashlib, sys, threading, time
t = time.monotonic(); d = {i: i * i for i in range(50000)}; go = threading.Event()
h = threading.Thread(target=lambda: (go.wait(), print("woke", flush=True))); h.start()
print("ready", flush=True)
for l in sys.stdin: print(l.strip(), sum(d.values()), hashlib.md5(l.encode()).hexdigest(), 0 < time.monotonic() - t < 60, flush=True)
go.set(); h.join(); sys.exit(3)'''


def frozen(d):
    """The state is saved when the program first waits for input, and two runs go on from it."""
    path = os.path.dirname(shutil.which('node')) + ':/usr/local/bin:/usr/bin:/bin'
    run = lambda *e: ['env', f'PATH={path}', *e, tool, 'run', '--lazy', 'python3', '-c', WAITS]
    say = lambda cmd: subprocess.run(cmd, input=b'one\ntwo\n', stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=100)
    want = say(['python3', '-c', WAITS])
    p = subprocess.Popen(run(f'WASELF_FREEZE={d}/state'), stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    first = p.stdout.read()
    if p.wait(100) != 0:
        return f'not saved: {first}'
    for _ in range(2):
        got = say(run(f'WASELF_THAW={d}/state'))
        if (first + got.stdout, got.returncode) != (want.stdout, want.returncode):
            return f'{want.stdout} {want.returncode}\n    {first + got.stdout} {got.returncode}'


def test(d, n):
    if n == 'frozen':
        return frozen(d)
    compiler, programs, args = TESTS[n]
    program = build(d, n, compiler, programs, stress + special(n))
    os.mkdir(f'{d}/{n}.dir')
    run = wasm
    if lazy or n == 'twocodes':
        # Translates at run time.
        options = [*stress, *special(n), *lazy, *(x for p in (programs if compiler else programs[1:]) for x in ('-p', p))]
        path = os.path.dirname(shutil.which('node')) + ':/usr/local/bin:/usr/bin:/bin'
        run = lambda d, n, args: ['env', f'PATH={path}', tool, 'run', *options, program, *args]
    at = lambda dir: [a.replace('{dir}', dir) if a == '{dir}' else a for a in args]
    if used:
        record = f'{d}/{n}.used'
        call(['env', f'PATH={path}', f'WASELF_RECORD={record}', tool, 'run', *options, program, *at('/tmp')])
        options += ['--used', record] if os.path.exists(record) else []
    want, got = call([program, *at(f'{d}/{n}.dir')]), call(run(d, n, at('/tmp')))
    if (want.stdout, want.returncode) == (got.stdout, got.returncode):
        return None
    a, b = want.stdout.decode(errors='replace').split('\n'), got.stdout.decode(errors='replace').split('\n')
    i = next((i for i, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b)))
    return f'status {want.returncode} and {got.returncode}; line {i + 1}:\n    {a[i:i + 1]}\n    {b[i:i + 1]}'


with tempfile.TemporaryDirectory() as d:
    if '--speed' in flags:
        build(d, 'speed', ['gcc', '-O2', source('speed.c')], [])
        best = [{}, {}]
        for _ in range(3):
            for b, cmd in zip(best, [[f'{d}/speed'], wasm(d, 'speed', [])]):
                for l in call(cmd).stdout.decode().split('\n'):
                    if len(w := l.split()) == 2:
                        b[w[0]] = min(b.get(w[0], 1e9), float(w[1]))
        for k, v in best[0].items():
            print(f'{k:8} {v:6.3f} s {best[1][k]:6.3f} s {best[1][k] / v:5.2f}x')
        sys.exit()
    bad = 0
    with concurrent.futures.ThreadPoolExecutor(6) as pool:
        # Too slow under --stress.
        jobs = {pool.submit(test, d, n): n for n in names or TESTS if not (stress and n == 'gcc')}
        for j in concurrent.futures.as_completed(jobs):
            r = f'{j.exception()}' if j.exception() else j.result()
            bad += r is not None
            print(f'{jobs[j]:18} {"same" if r is None else "DIFFERENT: " + r[-1500:]}', flush=True)
    sys.exit(bad > 0)
