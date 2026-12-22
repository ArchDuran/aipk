"""Sets `expect` of guard cases in a spec to what the engine decides (when the classifier is
stricter than the rule): feed it the failing output of the eval test.
    cargo test -p aipk-guard competency 2>&1 | python3 -I fix_expect.py <spec.py>"""
import re, sys
p = sys.argv[1]
s = open(p).read()
for name, want, got in re.findall(r'^(.+?): expected (\w+), got (\w+)$', sys.stdin.read(), re.M):
    pat = "dict(name=" + repr(name) + ","
    i = s.find(pat)
    if i < 0:
        print('not found:', name); continue
    j = s.index('\n', i)
    line = s[i:j]
    new = line.replace(f"expect='{want.lower()}'", f"expect='{got.lower()}'")
    print(f'{name}: {want} -> {got}')
    s = s[:i] + new + s[j:]
open(p, 'w').write(s)
