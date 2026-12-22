"""Downloads doc pages as text for build.py: python3 -I fetch.py <urls file: name url per line> <out dir>."""
import sys, re, html, urllib.request, concurrent.futures as cf
from html.parser import HTMLParser
class P(HTMLParser):
    def __init__(s): super().__init__(); s.out=[]; s.skip=0
    def handle_starttag(s,t,a):
        if t in('script','style','nav','svg'): s.skip+=1
        if t in('p','li','div','br','h1','h2','h3','h4','tr','pre','dd','dt','td'): s.out.append('\n')
    def handle_endtag(s,t):
        if t in('script','style','nav','svg') and s.skip: s.skip-=1
    def handle_data(s,d):
        if not s.skip: s.out.append(d)
def one(line):
    name,url=line.split()
    try:
        raw=urllib.request.urlopen(urllib.request.Request(url,headers={"User-Agent":"Mozilla/5.0 (docs fetch)"}),timeout=40).read().decode('utf-8','replace')
    except Exception as e: return f"FAIL {name} {e}"
    p=P(); p.feed(raw); t=''.join(p.out); t=html.unescape(t)
    t=re.sub(r'[ \t\r\f\v\xa0]+',' ',t); t=re.sub(r'\n\s*\n+','\n',t)
    open(f"{sys.argv[2]}/{name}.txt","w").write(url+"\n"+t)
    return f"OK {name} {len(t)}"
lines=[l for l in open(sys.argv[1]) if l.strip()]
with cf.ThreadPoolExecutor(8) as ex:
    for r in ex.map(one,lines): print(r)
