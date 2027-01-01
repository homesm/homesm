"""Writes the holidays file of each country python-holidays has and nobody has
written by hand: holidays/<CC>.toml from what extract.py read
(tools/holidays/seed.sh). Each name's dates become rules (rules.py), and what
no rule says a table of dates. A file is written only when it is new or still
says that it was seeded (MARK): who corrects one takes that line out.

    python -I seed.py <extracted folder> <holidays folder> <YYYY-MM-DD> [<CC>,<CC>...]
"""
import json, sys, os, re, unicodedata, datetime
from collections import defaultdict
from concurrent.futures import ProcessPoolExecutor
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from rules import fit, simulate
from words import GROUPS, GROUPS_IN, EN_FIX, MOTHER, FATHER, PARENTS
EXT, HOLIDAYS, UPDATED = sys.argv[1:4] if len(sys.argv) > 3 else sys.exit(__doc__)
TAB = (2000, 2050)
MARK = '# Seeded from python-holidays '
US = {'US','PR','GU','AS','MP','VI','UM'}
SPECIAL = {('AU','Brisbane'):'AU-QLD:brisbane',('BR','São Paulo Capital'):'BR-SP:sao-paulo',('NZ','South Canterbury'):'NZ-CAN:south-canterbury'}
SPECIAL_NAME = {'AU-QLD:brisbane':'Brisbane','BR-SP:sao-paulo':'São Paulo (city)','NZ-CAN:south-canterbury':'South Canterbury'}
SKIPSUB = {('AU','NSW Western')}
# Subdivisions that are countries of their own here, by ISO 3166-1.
ELSEWHERE = {'CN':{'HK','MO','TW'}}
# The weekend where it is not Saturday and Sunday (CLDR's weekData, and the
# countries that changed it since).
WEEKEND = {**{c:['fri','sat'] for c in 'BH DZ EG IL IQ JO KW LY OM QA SA SD YE BD MV PS'.split()}, 'AF':['fri'],'DJ':['fri'],'SO':['fri'],'NP':['sat'],'BN':['fri','sun']}
AREA_WEEKEND = {'MY-02':['fri','sat'],'MY-03':['fri','sat'],'MY-11':['fri','sat']}
KIND = {'public':'public','bank':'bank','government':'government','school':'school','optional':'optional','optional_women':'optional','unofficial':'observance','workday':'observance','half_day':'public','de_facto':'observance'}
IDS = {"New Year's Day":'new_year',"New Year's Eve":'new_years_eve','Christmas Day':'christmas','Second Day of Christmas':'christmas_2','Labour Day':'labour_day','Pentecost':'whit_sunday','Pentecost Monday':'whit_monday','Assumption Day':'assumption','Ascension Day':'ascension',"All Saints' Day":'all_saints',"All Souls' Day":'all_souls',"Saint Stephen's Day":'st_stephen'}
DATA = json.load(open(os.path.join(HERE, 'names.json'), encoding='utf-8'))
NOTICE, CN, SUB = DATA['notices'], DATA['countries'], DATA['regions']
VERSION = open(os.path.join(EXT, 'version'), encoding='utf-8').read().strip()
ord_ = lambda s: datetime.date.fromisoformat(s).toordinal()
iso = lambda o: datetime.date.fromordinal(o).isoformat()
q = lambda s: json.dumps(s, ensure_ascii=False)

def clean(s):
    s = re.sub('[¹²³]', '', s)
    t = re.sub(r"^(provincia di |provincia del |provincia dell'|provincia della |città metropolitana di |libero consorzio comunale di |Provincia de )", '', s)
    return (t[:1].upper() + t[1:]).strip()

def lang2(l, cc):
    b = l.split('_')[0]
    return b

def short(l, code):
    """A region's name without "Province of". Where another region of the country is then called the same,
    its whole name; none when that says no more either (the English one shows instead)."""
    name = clean(SUB[code][l])
    same = any(k != code and k[:2] == code[:2] and l in v and clean(v[l]) == name for k, v in SUB.items())
    return name if not same else SUB[code][l] if name not in SUB[code][l][:len(name)] else None

def slug(s):
    s = re.sub(r"['’ʼ`]", '', s)
    s = unicodedata.normalize('NFKD', s).encode('ascii', 'ignore').decode().lower()
    s = re.sub(r'[^a-z0-9]+', '_', s).strip('_')
    if not s or not s[0].isalpha(): s = 'day_' + s
    return s[:44].rstrip('_')

def toml_names(n):
    return '{ ' + ', '.join(f'{k} = {q(v)}' for k, v in n.items()) + ' }'

def cover(A, all_ids, cc, isgroup):
    """The areas and the exceptions that say a set of areas: the nearest one named decides."""
    if isgroup: return tuple(sorted(A)), ()
    up = lambda a: a.split(':')[0] if ':' in a else (cc if a != cc else None)
    yes, no, yes_all = [], [], set()
    for a in sorted(all_ids, key=lambda a: (a.count(':') * 2 + (a != cc), a)):
        p = up(a); has = p in yes_all if p else False
        if a in A and not has: yes.append(a)
        if a not in A and has: no.append(a)
        (yes_all.add if a in A else yes_all.discard)(a)
    return tuple(sorted(yes)), tuple(sorted(no))

def build(cc):
    path = f'{HOLIDAYS}/{cc}.toml'
    if os.path.exists(path) and MARK not in open(path, encoding='utf-8').read(): return cc, 'by hand', 0, 0, []
    d = json.load(open(f'{EXT}/{cc}.json', encoding='utf-8'))
    if not d['series']: return cc, 'none', 0, 0, []
    if d['base'] is None:   # no language of its own: the names are English
        d['base'] = 'en_US'; d['langs'] = ['en_US']; d['names'] = {n: {'en_US': v.get('null') or n} for n, v in d['names'].items()}
    langs = [l for l in d['langs'] if l]; base = d['base']
    log = []
    # languages: the country's first one, then its other official ones the source has
    pref = {}
    for l in langs:
        b = lang2(l, cc)
        rank = 0 if l == base else 1 if l.endswith('_' + cc) else 2 if l in ('en_GB',) and cc not in US else 3 if '_' not in l or l == 'en_US' else 4
        if b not in pref or rank < pref[b][0]: pref[b] = (rank, l)
    pick = {b: l for b, (r, l) in pref.items()}
    lang0 = lang2(base, cc)
    offl = list(dict.fromkeys(l for l in DATA['languages'].get(cc, []) if l in pick and l != lang0))
    languages = ([lang0] + offl)[:8]
    # Every name is in the country's own languages and English.
    keep = list(dict.fromkeys([lang0, *offl, 'en']))
    def names_of(n, cat_label=None):
        got = d['names'].get(n, {})
        out = {}
        for l in keep:
            v = got.get(pick.get(l, ''), None)
            if v is None and l == 'en': v = got.get('en_US') or got.get('en_GB') or next((x for k, x in got.items() if k.startswith('en')), None)
            if v: out[l] = re.sub(r'\s+', ' ', v).strip()[:200]
        if 'en' not in out:
            if n in EN_FIX: out['en'] = EN_FIX[n]
            else: out['en'] = n; log.append(f'no English: {n}')
        if cc not in US: out['en'] = out['en'].replace('Labor', 'Labour')
        if lang0 not in out: out[lang0] = n
        return out
    def area_id(s):
        if s == '': return cc
        if (cc, s) in SKIPSUB or s in ELSEWHERE.get(cc, ()): return None
        if (cc, s) in SPECIAL: return SPECIAL[(cc, s)]
        return f'{cc}-{s}' if re.fullmatch('[A-Z0-9]{1,3}', s) else None
    subs = [s for s in d['subs'] if area_id(s)]
    universe = {'': cc, **{s: area_id(s) for s in subs}}
    all_ids = set(universe.values())
    groups = {}
    # date sets by (kind, part, note, display name) and area
    ser = defaultdict(lambda: defaultdict(dict))
    # one name on one date is one day: its strongest kind
    RANK = ['bank', 'government', 'optional', 'optional_women', 'school', 'half_day', 'unofficial', 'workday', 'de_facto']
    kinds_at = {}
    for s in d['series']:
        if s['cat'] in RANK:
            for a, v in s['areas'].items():
                for k in v:
                    x = (s['name'], a, k); i = RANK.index(s['cat'])
                    if kinds_at.get(x, 99) > i: kinds_at[x] = i
    # a group all of the country shares is one group, not one for each region
    for s in d['series']:
        if s['cat'] in GROUPS and '' in s['areas']:
            base_set = s['areas']['']
            s['areas'] = {a: v for a, v in s['areas'].items() if a == '' or v != base_set}
    public = defaultdict(set)
    for s in d['series']:
        if s['cat'] == 'public':
            for a, v in s['areas'].items(): public[a].update((k, s['name']) for k in v)
    transfers = {}
    for s in d['series']:
        cat, n = s['cat'], s['name']
        en = d['names'].get(n, {}).get('en_US', n)
        m = re.search(r'\(substituted from (\d\d)/(\d\d)/(\d{4})\)', en)
        if m:
            for a, v in s['areas'].items():
                for k in v: transfers.setdefault((k, f'{m[3]}-{m[1]}-{m[2]}', n), set()).add(a)
            continue
        if cat == 'school' and re.search(r'[Bb]reak|school holidays', en): continue   # school holidays have files of their own
        kind = KIND.get(cat); group = None
        if cat in GROUPS: group = cat; kind = 'public' if cat != 'armed_forces' else 'government'
        part = None
        tm = re.search(r'\((from|until) (\d+)(am|pm)\)', en)
        if tm:
            h = int(tm[2]) % 12 + (12 if tm[3] == 'pm' else 0); part = (tm[1], f'{h:02}:00')
        elif cat == 'half_day' or 'fternoon)' in en: part = ('from', '12:00')
        if cat == 'half_day' and cc in ('CN', 'EE', 'KN'): part = None; kind = 'optional' if cc != 'EE' else 'observance'
        for a, v in s['areas'].items():
            if a not in universe: continue
            aid = universe[a]; key_area = aid
            if group:
                key_area = f"{aid}:{group.replace('_', '-')}"; groups[key_area] = (aid, group)
            for k, e in v.items():
                if cat in RANK and kinds_at[(n, a, k)] < RANK.index(cat): continue
                if cat != 'public' and (k, n) in public[a]: continue
                ser[(kind, part, cat if cat in ('optional_women',) else None, n)][key_area][ord_(k)] = e
    y0, y1 = max(1970, d['start']), 2100 if cc != 'JP' else 2099
    # partition each name's dates by the set of areas that have them
    entries = []
    names_cache = {n: names_of(n) for (_, _, _, n) in ser}
    order = sorted(ser, key=lambda k: ('observed' in names_cache[k[3]]['en'], k[0] != 'public'))
    for key in order:
        by = ser[key]; kind, part, cat, n = key
        areas = set(by); isgroup = any(a in groups for a in areas)
        sets = defaultdict(dict)
        alld = {}
        for a, v in by.items():
            for o, e in v.items(): alld.setdefault(o, [set(), 0]); alld[o][0].add(a); alld[o][1] |= e
        for o, (A, e) in alld.items(): sets[cover(A, all_ids, cc, isgroup)][o] = e
        for A, dates in sets.items():
            for r in fit(dates, y0, y1, *TAB): entries.append((key, A, r))
    # the same rule in several area sets is one day
    merged = {}
    for key, A, r in entries:
        k = (key, r['rule'], r['since'], r['until'], tuple(sorted((y, o) for y, o in r['dates'].items())), tuple(r['estimated']))
        if r['rule'] == 'table' and not r['dates']: continue
        merged.setdefault((k, A[0] == (cc,) or bool(A[1]), A if A[0] == (cc,) or A[1] else None), [set(), set()]); m_ = merged[(k, A[0] == (cc,) or bool(A[1]), A if A[0] == (cc,) or A[1] else None)]; m_[0].update(A[0]); m_[1].update(A[1])
    ids = set()
    days = []
    for ((key, rule, since, until, dates, est), _, _), (A, X) in merged.items():
        kind, part, cat, n = key; nm = dict(names_cache[n])
        if part: nm = {l: re.sub(r'\s*[(（][^()（）]*[)）]$', '', v) or v for l, v in nm.items()}
        en = nm['en']
        root = IDS.get(en) or slug(en)
        if len(A) == 1 and next(iter(A)) != cc and not next(iter(A)) in groups: root = slug(next(iter(A)).split(':')[0].split('-')[1]) + '_' + root if not next(iter(A)).split('-')[1][0].isdigit() else 'r' + next(iter(A)).split(':')[0].split('-')[1].lower() + '_' + root
        root = root[:44]
        i, k = root, 2
        while i in ids: i = f'{root}_{k}'; k += 1
        ids.add(i)
        t = [f'id = {q(i)}', f'rule = {q(rule)}']
        if dates: t.append('dates = { ' + ', '.join(f'{y} = {q(iso(o)[5:]) if o else "false"}' for y, o in dates) + ' }')
        if est: t.append(f'estimated = [{", ".join(map(str, est))}]')
        t.append(f'kind = {q(kind)}')
        if part: t.append(f'part = {{ {part[0]} = {q(part[1])} }}')
        if tuple(A) != (cc,): t.append(f'areas = [{", ".join(q(a) for a in sorted(A))}]')
        if X: t.append(f'except = [{", ".join(q(a) for a in sorted(X))}]')
        t.append(f'name = {toml_names(nm)}')
        if cat == 'optional_women': t.append('note = { en = "An optional day off for women." }')
        if cc == 'CN' and key[3] in names_cache and kind == 'optional': t.append('note = { en = "Half a day off for the people the day is for." }')
        # A date of a year's rule may fall in the year before or after.
        if since: t.append(f'since = {iso(min(ord_(f"{since}-01-01"), simulate(rule, since) or 10**7))}')
        if until: t.append(f'until = {iso(max(ord_(f"{until}-12-31"), simulate(rule, until) or 0))}')
        first = simulate(rule, 2027) if rule != 'table' else (dict(dates).get(2027) or 0)
        days.append((kind not in ('public',), first or 10**7, i, '\n'.join(['[[day]]', *t])))
    have_names = ' '.join(v['en'] for v in names_cache.values())
    for who, table in (('mother', MOTHER), ('father', FATHER)):
        en, tr_ = PARENTS[who]
        rule = next((k.strip() for k, v in table.items() if cc in v.split()), None)
        if not rule or en in have_names or en.replace('s Day', '') [:-1] + "s' Day" in have_names: continue
        nm = {l: (tr_[l] if l in tr_ else en) for l in keep if l in tr_ or l in ('en', lang0)}; nm['en'] = en
        if cc == 'KR': nm['en'] = "Parents' Day"
        if cc in ('IM', 'JE', 'GG', 'NG') and who == 'mother': nm['en'] = 'Mothering Sunday'
        if lang0 == 'pt' and cc != 'BR': nm['pt'] = 'Dia da Mãe' if who == 'mother' else 'Dia do Pai'
        if cc == 'CN' or cc == 'SG': nm.pop('zh', None)
        i = who + 's_day'
        if i in ids: continue
        ids.add(i)
        t = [f'id = {q(i)}', f'rule = {q(rule)}', 'kind = "observance"', f'name = {toml_names(nm)}']
        t.append(f'''source = "https://en.wikipedia.org/wiki/{'Mother' if who == 'mother' else 'Father'}%27s_Day"''')
        days.append((True, simulate(rule.split('; if easter')[0], 2027) or 0, i, '\n'.join(['[[day]]', *t])))
    days.sort(key=lambda x: (x[0], (x[1] - ord_('2027-01-01')) % 10**7, x[2]))
    # moved days
    tr = []
    work = {a: set(v) for a, v in d['work'].items()}
    used = set(); tname = {}
    for (k, frm, n), A in sorted(transfers.items()):
        if k < f'{TAB[0]}': continue
        for l in keep:
            v = d['names'].get(n, {}).get(pick.get(l, ''))
            if v and l not in tname: tname[l] = re.split(r'\s*[(（]', v)[0].strip()
        A = {universe[a] for a in A if a in universe}
        A = (cc,) if cc in A else tuple(sorted(A))
        if not A: continue
        w = frm if frm in work.get('', ()) else None
        if w: used.add(w)
        tr.append((k, w, A))
    for w in sorted(work.get('', ())):
        if w >= f'{TAB[0]}' and w not in used: tr.append((None, w, (cc,)))
    tr.sort(key=lambda x: x[0] or x[1])
    tname.setdefault('en', 'Day off'); tname['en'] = 'Day off (working day moved)'
    # areas
    def area_names(a, s):
        if a == cc:
            src = CN.get(cc, {}); out = {}
            for l in keep:
                v = src.get(pick.get(l, l)) or src.get(l)
                if v: out[l] = v
            out.setdefault('en', src.get('en', cc)); return out
        code = a.replace('-', '').lower()
        if a in SPECIAL_NAME or ':' in a: return {lang0: SPECIAL_NAME.get(a, s), 'en': SPECIAL_NAME.get(a, s)}
        src = SUB.get(code, {}); out = {l: short(l, code) for l in keep if l in src and not re.search(r':|^[A-Z]{2}-', src[l]) and short(l, code)}
        al = d['aliases'].get(s, [])
        if al: 
            if lang0 != 'en': out[lang0] = out.get(lang0) or al[0]
            out.setdefault('en', al[0])
        if 'en' not in out: out['en'] = s; log.append(f'area {a} has no name')
        return out
    ars = []
    wknd = lambda v: 'weekend = [' + ', '.join(q(x) for x in v) + ']'
    for s, a in sorted(universe.items(), key=lambda x: x[1]):
        x = [f'id = {q(a)}', f'name = {toml_names(area_names(a, s))}']
        if a in AREA_WEEKEND: x.append(wknd(AREA_WEEKEND[a]))
        if d['start'] > 1970: x.append(f"since = {d['start']}-01-01")
        ars.append('\n'.join(['[[area]]', *x]))
    usedgroups = {a for A, _ in merged.values() for a in A if a in groups}
    for g in sorted(usedgroups):
        par, cat = groups[g]; gn = GROUPS[cat]
        pn = area_names(par, par.split('-')[1] if '-' in par else '')
        nm = {'en': f"{pn['en']}: {gn}"}
        if lang0 not in nm: nm = {lang0: f"{pn.get(lang0, pn['en'])}: {GROUPS_IN[lang0][cat]}", **nm}
        x = [f'id = {q(g)}', f'name = {toml_names(nm)}', 'group = true']
        if d['start'] > 1970: x.append(f"since = {d['start']}-01-01")
        if cat == 'armed_forces': x.append('days_off = ["public", "government"]')
        ars.append('\n'.join(['[[area]]', *x]))
    trs = []
    for off, w, A in tr:
        x = ['[[transfer]]']
        if off: x.append(f'off = {off}')
        if w: x.append(f'work = {w}')
        if A != (cc,): x.append(f'areas = [{", ".join(q(a) for a in A)}]')
        trs.append('\n'.join(x))
    body = '\n\n'.join([*ars, *[x[3] for x in days], *trs])
    en = CN[cc].get('en', cc)
    refs = list(dict.fromkeys(whole(r) for r in d['refs']))
    head = [f'# The holidays of {en}, for HomeSM (docs/contracts/holidays.md).', '#',
            f'{MARK}{VERSION} (notices below) by tools/holidays/seed.sh:', '# the days its public interface gives, written as rules, the same as it gives',
            f'# from {TAB[0]} to {TAB[1]}. Whoever corrects a day here with its official source', '# takes this paragraph out: the seeding then leaves the file alone.']
    if len(refs) > 1:
        head += ['#', '# The sources it cites:', *[f'# - {r}' for r in refs[:25]]]
    head += ['', 'format = 1', f'country = "{cc}"', f'updated = {UPDATED}', f'languages = [{", ".join(q(l) for l in languages)}]', f'source = {q(source(d, cc))}']
    if cc in WEEKEND: head.append(wknd(WEEKEND[cc]))
    if any(o for o, _, _ in tr): head.append(f'transfer_name = {toml_names(tname)}')
    nots = [NOTICE['holidays'].replace('@@', VERSION)]
    if len(ars) > 1: nots.append(NOTICE['cldr'])
    head.append(f'notices = [{", ".join(q(x) for x in nots)}]')
    text = '\n'.join(head) + '\n\n' + body + '\n'
    open(path, 'w', encoding='utf-8', newline='\n').write(text)
    return cc, 'new', len(ars), len(days), log, len(text)

def whole(r):
    r = r.rstrip('.,;')
    return r + ')' if r.count('(') > r.count(')') else r

def source(d, cc):
    refs = [whole(r) for r in d['refs'] if len(r) < 480]
    gov = [r for r in refs if re.search(r'gov|gob|gouv|parliament|legis|law|lex|gazette|just|ministr|admin|gub|go\.', re.sub(r'web\.archive\.org/web/\d+/', '', r), re.I) and 'wikipedia' not in r]
    if gov: return gov[0]
    if refs: return refs[0]
    return 'https://en.wikipedia.org/wiki/Public_holidays_in_' + CN[cc]['en'].replace(' ', '_')

if __name__ == '__main__':
    want = sys.argv[4].split(',') if len(sys.argv) > 4 else sorted(f[:2] for f in os.listdir(EXT) if re.fullmatch(r'[A-Z]{2}\.json', f))
    with ProcessPoolExecutor(10) as ex: rs = list(ex.map(build, want))
    new = [r for r in rs if r[1] == 'new']
    print(f"python-holidays {VERSION}: {len(new)} files written, {sum(r[2] for r in new)} areas, {sum(r[3] for r in new)} days; {sum(r[1] == 'by hand' for r in rs)} left as they are, written by hand; no days: {', '.join(r[0] for r in rs if r[1] == 'none')}")
    for r in rs:
        for line in r[4]: print(f'  {r[0]}: {line}')
