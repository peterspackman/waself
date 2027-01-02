"""licenses.py ENV NAMES OUT: a page with the packages that the files in the list NAMES are from, and their license texts."""
import email, glob, html, os, sys
env, names, out = sys.argv[1:]
used = {l.strip() for l in open(names)}
site = 'lib/python3.12/site-packages/'
e = html.escape
rows, texts, missing = [], [], []
def add(name, version, license, links, files):
    if not files: missing.append(name)
    rows.append(f'<tr><td><a href="#{e(name)}">{e(name)} {e(version)}</a><td>{e(license)}<td>{links}')
    texts.append(f'<h2 id="{e(name)}">{e(name)}</h2>' + ''.join(f"<pre>{e(open(p, errors='replace').read())}</pre>" for p in files))
link = lambda url, text: f'<a href="{e(url)}">{text}</a>'
add('Python', '3.12.11', 'PSF-2.0', link('https://github.com/astral-sh/python-build-standalone', 'build, with the sources and licenses of the libraries in it'), glob.glob(env + '/lib/python3.12/LICENSE.txt'))
for d in sorted(glob.glob(env + '/' + site + '*.dist-info')):
    own = {site + l.split(',')[0] for l in open(d + '/RECORD')}
    if not used & own: continue
    m = email.message_from_file(open(d + '/METADATA'))
    found = sorted(p for p in glob.glob(d + '/**', recursive=True) if os.path.isfile(p) and os.path.basename(p).lower().startswith(('licen', 'copying', 'notice')))
    kind = m['License-Expression'] or next((c.split(' :: ')[-1] for c in m.get_all('Classifier', []) if c.startswith('License')), None) or (m['License'] or '?').split('\n')[0]
    home = [u.split(', ', 1)[1] for u in m.get_all('Project-URL', []) if u.lower().split(',')[0] in ('source', 'repository', 'source code', 'github')] or [m['Home-page'] or 'https://pypi.org/project/' + m['Name']]
    add(m['Name'], m['Version'], kind[:80], link(home[0], 'source'), found)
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
<p>From PyPI and pytorch.org, for Linux. The C library is Ubuntu's: see <a href="../sources.html">the other sources</a>.</p>
<table>
{chr(10).join(rows)}
</table>
{chr(10).join(texts)}
</html>
''')
print(len(rows), 'packages; without a license text:', *missing or ['none'])
