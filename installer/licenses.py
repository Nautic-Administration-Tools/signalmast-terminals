"""Writes THIRD-PARTY-LICENSES.txt: the licenses of everything in the Windows programs."""
import collections, json, pathlib, re, subprocess

out = subprocess.check_output(['cargo', 'metadata', '--locked', '--format-version', '1',
                               '--filter-platform', 'x86_64-pc-windows-msvc'])
meta = json.loads(out)
packages = {p['id']: p for p in meta['packages']}
nodes = {n['id']: n for n in meta['resolve']['nodes']}
seen, todo = set(), list(meta['workspace_members'])
while todo:
    i = todo.pop()
    if i in seen:
        continue
    seen.add(i)
    for d in nodes[i]['deps']:
        if any(k['kind'] is None for k in d['dep_kinds']):
            todo.append(d['pkg'])
used = sorted((packages[i] for i in seen if packages[i]['source']), key=lambda p: (p['name'], p['version']))
texts, none = collections.defaultdict(list), []
for p in used:
    folder, name = pathlib.Path(p['manifest_path']).parent, f"{p['name']} {p['version']}"
    files = [f for f in folder.rglob('*') if f.is_file()
             and re.match(r'(licen[cs]e|copying|notice|unlicense|ofl|ufl)', f.name, re.I)
             and f.suffix.lower() in ('', '.txt', '.md', '.mit', '.apache', '.zlib') or f.match('fonts/*.txt')]
    for f in files:
        text = f.read_text('utf8', 'replace').replace('\r\n', '\n').strip()
        if name not in texts[text]:
            texts[text].append(name)
    if not files:
        none.append(f"{name}: {p['license']}, {p['repository']}")
line = '\n' + '=' * 78 + '\n'
parts = ['Signalmast Terminals contains these programs and fonts of others.\n\n'
         + '\n'.join(f"{p['name']} {p['version']}  ({p['license']})" for p in used)
         + '\n\nThe console host of Microsoft has its license in ConPTY-LICENSE.txt.']
if none:
    parts.append('These packages name their license but do not contain its text:\n\n' + '\n'.join(none))
parts += [', '.join(names) + '\n\n' + text for text, names in sorted(texts.items(), key=lambda t: t[1])]
pathlib.Path('THIRD-PARTY-LICENSES.txt').write_text(line.join(parts) + '\n', 'utf8', newline='\n')
print(len(used), 'packages,', len(texts), 'texts,', len(none), 'without a text')
