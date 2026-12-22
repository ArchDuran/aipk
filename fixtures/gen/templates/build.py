"""Builds a competency template (templates/<id>/) from a spec (docs/v2/TEMPLATE_GUIDE.md).

    python3 -I fixtures/gen/templates/build.py fixtures/gen/templates/kubernetes.py <docs dir>

<docs dir> holds the pages as text: `<name>.txt`, first line the URL, then the text (see fetch.py).
Every quote must be a verbatim substring of its page (whitespace collapsed); otherwise nothing is
written. Claims reused from sre-senior keep their source and quote.
"""
import json, re, sys, pathlib

ROOT = pathlib.Path(__file__).resolve().parents[3]
spec_path, docs = sys.argv[1], pathlib.Path(sys.argv[2])
spec = {}
exec(compile(open(spec_path).read(), spec_path, 'exec'), spec)
M = spec['META']
T = ROOT / 'templates' / M['id']
DATE = M.get('date', '2026-12-11')

def norm(t):
    return re.sub(r'\s+', ' ', t)

_docs = {}
def page(name):
    if name not in _docs:
        txt = (docs / f'{name}.txt').read_text()
        url, body = txt.split('\n', 1)
        _docs[name] = (url.strip(), norm(body))
    return _docs[name]

# sre-senior claims and sources for REUSE
sre_claims = {}
for l in open(ROOT / 'templates/sre-senior/claims.jsonl'):
    if l.strip() and not l.startswith('//'):
        c = json.loads(l); sre_claims[c['id'][-3:]] = c
sre_sources = {}
for l in open(ROOT / 'templates/sre-senior/sources.jsonl'):
    if l.strip() and not l.startswith('//'):
        s = json.loads(l); sre_sources[s['id']] = s

ids, claims, sources, bad = {}, [], {}, 0
def cid(n):
    return f"clm_01JG7{M['prefix']}{n:0{21 - len(M['prefix'])}d}"
audit = [{'ts': f'{DATE}T12:00:00Z', 'action': 'promote', 'by': M['id'], 'reason': f'template, сверено с документацией {DATE}'}]
n = 0
for k in spec.get('REUSE', []):
    n += 1
    c = dict(sre_claims[k]); c['id'] = cid(n); c['owner'] = M['id']; c['audit'] = audit
    ids['sre' + k] = c['id']; claims.append(c)
    for r in c['sources']:
        s = sources.setdefault(r['src'], dict(sre_sources[r['src']], quotes=[]))
        if r['quote'] not in s['quotes']: s['quotes'].append(r['quote'])
for (key, typ, sev, topics, text, why, do, src, quote, anchor) in spec['C']:
    n += 1
    doc, title, lic = spec['SRC'][src]
    url, body = page(doc)
    if quote not in body:
        print('QUOTE NOT FOUND', key, '|', quote); bad += 1
    if key in ids: print('DUPLICATE KEY', key); bad += 1
    c = {'id': cid(n), 'type': typ, 'text': text}
    if typ == 'rule':
        if key not in spec.get('COND', {}): print('RULE WITHOUT CONDITION', key); bad += 1
        else: c['condition'] = spec['COND'][key]
    if why: c['why'] = why
    if do: c['do_instead'] = do
    c['topics'] = topics
    if sev: c['severity'] = sev
    c['sources'] = [{'src': src, 'quote': quote}]
    c.update({'status': 'canonical', 'visibility': 'public', 'owner': M['id']})
    if anchor: c['anchors'] = [{'kind': 'command', 'pattern': anchor}]
    c['audit'] = audit
    ids[key] = c['id']; claims.append(c)
    s = sources.setdefault(src, {'id': src, 'kind': 'document', 'title': title, 'url': url, 'license': lic, 'quotes': [], 'visibility': 'public'})
    if quote not in s['quotes']: s['quotes'].append(quote)

def ref(k):
    global bad
    if k not in ids: print('UNKNOWN CLAIM KEY', k); bad += 1; return k
    return ids[k]

def q(s):  # single-quoted YAML scalar
    return "'" + s.replace("'", "''") + "'"
def dq(s):
    return json.dumps(s, ensure_ascii=False)

guards = []
for g in spec['G']:
    w = f"{{ tool: shell, command: {q(g['cmd'])}" + (f", unless: {q(g['unless'])}" if g.get('unless') else '') + ' }'
    guards.append(f"- id: {g['id']}\n  when: {w}\n  decision: {g['decision']}\n  message: {dq(g['message'])}\n"
                  f"  claims: [{', '.join(ref(k) for k in g['claims'])}]\n  severity: {g['severity']}")
gids = {g['id'] for g in spec['G']}
cases = []
for e in spec['GE']:
    s = f"- name: {dq(e['name'])}\n  cmd: {q(e['cmd'])}\n  expect: {e['expect']}"
    if e.get('guard'):
        if e['guard'] not in gids: print('UNKNOWN GUARD', e['guard']); bad += 1
        s += f"\n  guard: {e['guard']}"
    if e.get('not_guard'):
        s += f"\n  not_guard: [{', '.join(e['not_guard'])}]"
    cases.append(s)
qa = []
for (question, keys, cov) in spec['Q']:
    qa.append(f"- question: {dq(question)}\n  expect_claims: [{', '.join(ref(k) for k in keys)}]\n  expect_coverage: {cov}")
if bad:
    sys.exit(f'{bad} problem(s); nothing written')

(T / 'evals').mkdir(parents=True, exist_ok=True)
name = M['id']
(T / 'aipk.toml').write_text(f'''# Базовый сотрудник: {M['name']} (docs/v2/ARCHITECTURE.md §10). Файлы шаблона собирает
# fixtures/gen/templates/build.py из fixtures/gen/templates/{name}.py — правьте спецификацию, а не эти файлы.
[twin]
id            = "{name}"
display_name  = "{M['name']}"
kind          = "base"
version       = "1.0.0"
grade         = "{M.get('grade', 'senior')}"
competencies  = {json.dumps(M['competencies'], ensure_ascii=False)}
languages     = ["ru", "en"]
extends       = ["template:grade-{M.get('grade', 'senior')}@^1"]

[lifecycle]
status        = "draft"
''')
(T / 'topics.yaml').write_text(spec['TOPICS'].lstrip())
(T / 'persona.md').write_text(spec['PERSONA'].lstrip())
(T / 'claims.jsonl').write_text(f'// Знания шаблона {name}: каждое — с URL и дословной цитатой из официальной документации (docs/v2/TEMPLATE_GUIDE.md).\n'
                                + ''.join(json.dumps(c, ensure_ascii=False) + '\n' for c in claims))
(T / 'sources.jsonl').write_text(f'// Источники шаблона {name}: официальная документация, страницы сверены {DATE}.\n'
                                 + ''.join(json.dumps(s, ensure_ascii=False) + '\n' for s in sources.values()))
(T / 'guards.yaml').write_text(f'# Правила стража шаблона {name}. Окружений в шаблоне нет: компания и человек уточняют их своими слоями.\n'
                               '# Каждое правило ссылается на знание с цитатой из документации.\n' + '\n'.join(guards) + '\n')
(T / 'evals/guards.yaml').write_text(f'# Кейсы стража шаблона {name}: на каждое правило — срабатывает и молчит на похожей безопасной команде.\n' + '\n'.join(cases) + '\n')
(T / 'evals/qa.yaml').write_text(f'# Вопросы к шаблону {name} (§11): recall@5 по ожидаемым знаниям и вердикт покрытия.\n' + '\n'.join(qa) + '\n')
print(f'{name}: {len(claims)} claims, {len(sources)} sources, {len(guards)} guards, {len(cases)} guard cases, {len(qa)} QA')
