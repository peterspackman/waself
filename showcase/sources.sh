#!/bin/bash
# sources.sh LIST...: writes demo/sources.html and demo/licenses/ for the packed files that `--list` names.
# Needs the output of root.sh.
set -e
cd "$(dirname "$0")/.."
b=showcase/build
rm -rf demo/licenses
mkdir -p demo/licenses
cp LICENSE demo/licenses/waself.txt
cat showcase/luajit/build/*/info/licenses/* > demo/licenses/luajit.txt
for l in GPL-2 GPL-3 LGPL-2.1 LGPL-3; do cp $b/root/usr/share/common-licenses/$l demo/licenses/$l.txt; done
# Samples have no directory. Some packages have files in /lib, which is /usr/lib.
rows=$(cat "$@" | sed 's|^[^/]*$|/usr/bin/&|' | awk -F'\t' '
  NR == FNR { p = $5; if (p !~ /^\/(usr|etc)\//) p = "/usr" p; of[p] = $1 " " $2 " " $3 " " $4; next }
  $1 in of { print of[$1] }' $b/files - | sort -u | while read -r p v s sv; do
  cp "$b/root/usr/share/doc/$p/copyright" "demo/licenses/$p.txt"
  echo "<tr><td>$p $v<td><a href=\"https://launchpad.net/ubuntu/+source/$s/$sv\">$s $sv</a><td><a href=\"licenses/$p.txt\">copyright</a>"
done)
cat > demo/sources.html <<.
<!DOCTYPE html>
<html lang="en">
<meta charset="utf-8">
<title>Sources and licenses</title>
<meta name="viewport" content="width=device-width, initial-scale=1">
<style>
:root { color-scheme: light dark; }
body { max-width: 760px; margin: 48px auto; padding: 0 20px; font: 16px/1.55 system-ui, sans-serif; }
h1 { font-size: 24px; } h2 { font-size: 18px; }
table { border-collapse: collapse; font-size: 14px; } td { padding: 2px 16px 2px 0; overflow-wrap: anywhere; }
</style>
<h1>Sources and licenses</h1>
<p><a href="https://github.com/peterspackman/waself">waself</a> is under the <a href="licenses/waself.txt">MIT license</a>. The pages contain Linux programs and libraries under their own licenses, together with a WebAssembly translation made by waself.</p>
<h2>ffmpeg</h2>
<p>ffmpeg 7.1.6, built from Debian's source as a static Linux program, GPL (<a href="licenses/GPL-2.txt">version 2</a> or <a href="licenses/GPL-3.txt">later</a>). <a href="https://github.com/peterspackman/waself/releases/tag/ffmpeg-7.1.6">Program, source of everything in it, build script and copyright notices</a>.</p>
<h2>micromamba</h2>
<p>micromamba 2.10.0 <a href="https://anaconda.org/conda-forge/micromamba">from conda-forge</a>, BSD 3-Clause. <a href="https://github.com/mamba-org/mamba">Source</a>, <a href="https://github.com/conda-forge/micromamba-feedstock">build recipe</a>.</p>
<h2>LuaJIT</h2>
<p>LuaJIT 2.1.1744318430 <a href="https://anaconda.org/conda-forge/luajit">from conda-forge</a>, <a href="licenses/luajit.txt">MIT</a>. <a href="https://github.com/LuaJIT/LuaJIT">Source</a>, <a href="https://github.com/conda-forge/luajit-feedstock">build recipe</a>.</p>
<h2>PyTorch</h2>
<p>PyTorch 2.15.0, Python and what they need, from conda-forge: <a href="torch/licenses.html">packages and licenses</a>.</p>
<h2>Ubuntu packages</h2>
<p>License texts: <a href="licenses/GPL-2.txt">GPL-2</a>, <a href="licenses/GPL-3.txt">GPL-3</a>, <a href="licenses/LGPL-2.1.txt">LGPL-2.1</a>, <a href="licenses/LGPL-3.txt">LGPL-3</a>.</p>
<table>
$rows
</table>
</html>
.
