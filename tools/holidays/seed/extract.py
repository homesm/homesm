"""Reads what python-holidays' public interface gives of every country, area,
category and language, 1970 to 2100: one <CC>.json each in the folder named,
for seed.py (tools/holidays/seed.sh).

    python -I extract.py <folder> [<CC>,<CC>...]

It refuses the countries of tools/holidays/left-out.json.
"""
import sys, os, re, json, inspect
from concurrent.futures import ProcessPoolExecutor
OUT = sys.argv[1]
with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'left-out.json'), encoding='utf-8') as f: LEFT_OUT = json.load(f)
refused = [cc for cc in (sys.argv[2].split(',') if len(sys.argv) > 2 else []) if cc in LEFT_OUT]
if refused: sys.exit(f"{', '.join(refused)}: not in HomeSM's holidays (tools/holidays/left-out.json)")
Y0, Y1 = 1970, 2100

def rx(label):
    a, b = label.split('%s', 1)
    return re.compile('^' + re.escape(a) + '(.*)' + re.escape(b) + '$')

def run(cc):
    import holidays
    c = getattr(holidays, cc); h = c(years=2027); t = type(h)
    base = t.default_language
    y0 = max(Y0, t.start_year); y1 = min(Y1, t.end_year)
    cats = [str(x) for x in t.supported_categories]
    subs = [None, *t.subdivisions]
    langs = [l for l in t.supported_languages] or [None]
    est = {}
    for l in langs:
        hh = c(years=2027, language=l) if l else h
        tr = hh.tr
        est[l] = [rx(tr(getattr(t, k))) for k in ('estimated_label',) if isinstance(getattr(t, k, None), str)]
        est[l] += [(rx(tr(t.observed_estimated_label)), tr(t.observed_label))] if isinstance(getattr(t, 'observed_estimated_label', None), str) else []
    sub_l = {l: (c(years=2027, language=l).tr(t.substituted_label) if l else t.substituted_label) for l in langs} if isinstance(getattr(t, 'substituted_label', None), str) else {}
    sub_rx = {l: rx(v) for l, v in sub_l.items()}
    fmt = getattr(t, 'substituted_date_format', None)
    def strip(name, l):
        for e in reversed(est[l]):
            if isinstance(e, tuple):
                m = e[0].match(name)
                if m: return e[1] % m.group(1), True
            else:
                m = e.match(name)
                if m: return m.group(1), True
        return name, False
    series = {}   # (cat, name) -> {area: {iso: est}}
    trans = {}    # name -> {lang: {candidate: count}}
    transfers = {}  # area -> {iso: name}
    work = {}
    for cat in cats:
        for s in subs:
            per = {}
            for l in langs:
                yrs = range(y0, y1 + 1) if l == base else range(max(y0, 2000), min(y1, 2050) + 1)
                if l != base and s is not None and len(subs) * len(langs) > 200:
                    yrs = range(max(y0, 2015), min(y1, 2036) + 1)
                per[l] = c(years=yrs, categories=(cat,), subdiv=s, language=l) if l else c(years=yrs, categories=(cat,), subdiv=s)
            hb = per[base]
            if cat == 'public':
                w = sorted(d.isoformat() for d in getattr(hb, 'weekend_workdays', ()) )
                work[s or ''] = w
            for d in sorted(hb):
                raw = [strip(n, base) for n in hb.get_list(d)]
                names = []
                for n, e in raw:
                    if base in sub_rx and sub_rx[base].match(n):
                        transfers.setdefault(s or '', {})[d.isoformat()] = sub_rx[base].match(n).group(1)
                    else:
                        names.append(n)
                        series.setdefault((cat, n), {}).setdefault(s or '', {})[d.isoformat()] = 1 if e else 0
                if len(raw) == 1 and names:
                    for l in langs:
                        if l == base: continue
                        if d in per[l]:
                            o = per[l].get_list(d)
                            if len(o) == 1:
                                x = strip(o[0], l)[0]
                                q = trans.setdefault(names[0], {}).setdefault(l, {}); q[x] = q.get(x, 0) + 1
                elif names:
                    for l in langs:
                        if l == base or d not in per[l]: continue
                        o = {strip(x, l)[0] for x in per[l].get_list(d)}
                        for n in names:
                            q = trans.setdefault('?' + n, {}).setdefault(l, []) 
                            if len(q) < 40: q.append(sorted(o))
    # names met only beside others: the text common to every such date, less those already placed
    out_names = {}
    allnames = {n for _, n in series}
    for n in allnames:
        got = {l: max(q, key=q.get) for l, q in trans.get(n, {}).items()}
        for l, lists in trans.get('?' + n, {}).items():
            if l in got: continue
            common = set.intersection(*map(set, lists)) if lists else set()
            placed = {max(trans[m][l], key=trans[m][l].get) for m in allnames if m != n and l in trans.get(m, {})}
            left = common - placed
            if len(left) == 1: got[l] = left.pop()
        got[base] = n
        out_names[n] = got
    doc = inspect.getdoc(t) or ''
    refs = re.findall(r'https?://[^\s>)\]]+', doc)
    al = {}
    for a, s in (t.subdivisions_aliases or {}).items(): al.setdefault(s, []).append(a)
    json.dump({
        'country': cc, 'base': base, 'langs': langs, 'start': t.start_year, 'weekend': sorted(h.weekend), 'refs': refs, 'cats': cats,
        'subs': list(t.subdivisions), 'aliases': al, 'names': out_names, 'transfers': transfers, 'work': work,
        'series': [{'cat': k[0], 'name': k[1], 'areas': v} for k, v in series.items()],
    }, open(os.path.join(OUT, cc + '.json'), 'w', encoding='utf-8'), ensure_ascii=False)
    return cc, len(series)

if __name__ == '__main__':
    import holidays
    with open(os.path.join(OUT, 'version'), 'w', encoding='utf-8') as f: f.write(holidays.__version__ + '\n')
    ccs = [cc for cc in holidays.list_supported_countries(include_aliases=False) if cc not in LEFT_OUT]
    want = sys.argv[2].split(',') if len(sys.argv) > 2 else ccs
    order = sorted(want, key=lambda cc: -(1 + len(getattr(holidays, cc).subdivisions)) * (1 + len(getattr(holidays, cc).supported_languages)))
    with ProcessPoolExecutor() as ex:
        done = list(ex.map(run, order))
    print(f'python-holidays {holidays.__version__}: {len(done)} countries, {sum(r[1] for r in done)} names')
