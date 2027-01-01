# waself

Was ELF, now wasm.

Translates x86-64 Linux binaries to WebAssembly and bundles a small Linux-compatible kernel to run them,
in a browser or in node. No source code, no CPU interpreter, no disk image.

    waself bash -p ls -p vim -o bash.html      # a web page with a terminal, in one file
    waself python3 --chimera -o python.html    # a web page that is also still a Linux executable
    waself page bash less bc -o drop.html      # a page that converts whatever you drop on it
    waself run git --version                   # convert and run with node
    waself /path/to/program -o program.wasm    # a WASI module

## Examples

These are at [waself.prs.wiki](https://waself.prs.wiki); `showcase/build.sh` writes them to `demo/`:

* **convert.html** converts the binary you drop on it, locally. It also runs programs from conda-forge
  by link: `convert.html#ripgrep --version`.
* **conda.html** is a terminal where `conda install` fetches ordinary linux-64 packages and runs them:
  NumPy, SciPy, pandas, R, gcc, ... Everything but bash is next to it, in `conda/` (`--split`).
* **ffmpeg/** converts videos with a stock static ffmpeg, including H.265 and AV1. The binary is 80 MB; the
  page fetches the 8 to 10 MB that it uses.
* **luajit/** runs Lua programs with the JIT compiler of a stock LuaJIT, and shows the x86 code that it writes
  next to the WebAssembly made from it.
* **torch/** trains small networks with PyTorch. The page starts from a snapshot taken after `import torch`.

`conda.html`, `ffmpeg/` and `torch/` need a web server (`python3 -m http.server -d demo`).

## Building

    rustup target add wasm32-unknown-unknown
    cargo build --release        # target/release/waself

`run` and the tests need node 24. Pages need a browser with wasm tail calls and SIMD; only Chromium has
been tested.

## How it works

* Each x86 function becomes one wasm function with structured control flow. Registers are locals, passed as
  parameters and results where an analysis of the whole program allows it.
* Dynamic linking is resolved ahead of time, and checked at run time.
* The kernel implements files, pipes, `fork`, `execve`, threads, signals, ptys and sockets in wasm. In pages,
  HTTP goes through `fetch`.
* The translator itself is included as wasm, for code that only appears at run time: other programs, plugins,
  compiler output. Hot code is translated a second time with direct calls.

The overall shape is inspired by Rosetta 2. [elfconv](https://github.com/yomaytk/elfconv) does a similar
job for AArch64, by way of LLVM.

## Speed

Relative to the same binary running natively (node 24, without startup):

| | |
|---|---|
| tight loops, xz | 1.0 to 1.2x |
| recursion, `malloc`, `qsort`, GNU sort | about 3x |
| Python, Perl, mawk | 3.7 to 4.3x |

The wasm is 4 to 5 times the size of the machine code. Pages are compressed; `--small` and `--lazy`
translate in the page instead, for smaller files that start later.

## Limitations

* Threads take turns on one core, and all processes share 4 GB of memory.
* Rounding modes and floating-point exceptions only work with `--exact`, which is slower.
* Writing to read-only memory and using memory after `munmap` don't fault. Null pointers do, except when
  indexed by a register.
* Code that is modified in place keeps running in its old version.
* AVX2 and FMA need `--avx`. No AVX-512, no 32-bit programs, no Node.js.
* A bare `.wasm` has no translator, so programs that generate code stop there. If one stops with "no
  translation for the code at", try `--all`.

## Development

The code was mostly written by AI coding agents, with human direction. It has not been reviewed line by
line; it relies on the tests below, which compare against native execution.

## Tests

    tests/run.py [--stress|--lazy]   real programs, natively and as wasm: same output and status
    tests/fuzz.py DIR                2332 instruction variants against the CPU
    tests/flow.py DIR                random control flow
    tests/floats.py DIR              random floating point
    node tests/far.mjs               programs fetched in parts
    node tests/disk.mjs              saved files, separate machines
    node tests/split.mjs             pages that fetch files when they are read

## License

MIT. Generated pages also contain the programs they run, whose licences apply when you publish one.
