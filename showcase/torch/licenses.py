"""licenses.py ENV NAMES OUT: a page with the packages that the files in the list NAMES are from, and their license texts."""
import glob, html, json, os, sys
env, names, out = sys.argv[1:]
used = {l.strip() for l in open(names)} | {'bin/python', 'bin/python3.12'}
rows, texts, missing = [], [], []
for f in sorted(glob.glob(env + '/conda-meta/*.json')):
    j = json.load(open(f))
    if not used & set(j['files']): continue
    dirs = [d for d in (j.get('extracted_package_dir'), (j.get('link') or {}).get('source')) if d and os.path.isdir(d)]
    found = sorted({p for d in dirs for p in glob.glob(glob.escape(d) + '/info/licenses/**', recursive=True) if os.path.isfile(p)})
    found += [env + '/' + f for f in j['files'] if '/licenses/' in f and os.path.isfile(env + '/' + f)]
    if not found: missing.append(j['name'])
    e = html.escape
    rows.append(f"<tr><td><a href=\"#{e(j['name'])}\">{e(j['name'])} {e(j['version'])}</a><td>{e(j.get('license') or '?')}<td><a href=\"{e(j['url'])}\">package</a><td><a href=\"https://github.com/conda-forge/{e(j['name'])}-feedstock\">recipe</a>")
    texts.append(f"<h2 id=\"{e(j['name'])}\">{e(j['name'])}</h2>" + ''.join(f"<pre>{e(open(p, errors='replace').read())}</pre>" for p in found))
open(out, 'w').write(f'''<!DOCTYPE html>
<html lang="en">
<meta charset="utf-8">
<title>PyTorch page: packages and licenses</title>
<meta name="viewport" content="width=device-width, initial-scale=1">
<style>
:root {{ color-scheme: light dark; }}
body {{ max-width: 820px; margin: 48px auto; padding: 0 20px; font: 16px/1.55 system-ui, sans-serif; }}
h1 {{ font-size: 24px; }} h2 {{ font-size: 18px; }} pre {{ font-size: 12px; white-space: pre-wrap; }}
table {{ border-collapse: collapse; font-size: 14px; }} td {{ padding: 2px 16px 2px 0; }}
</style>
<h1>Packages in the PyTorch page</h1>
<p>From conda-forge, for linux-64. Each package names its source and how it was built. The C library is Ubuntu's: see <a href="../sources.html">the other sources</a>.</p>
<table>
{chr(10).join(rows)}
</table>
{chr(10).join(texts)}
</html>
''')
print(len(rows), 'packages; without a license text:', *missing or ['none'])
