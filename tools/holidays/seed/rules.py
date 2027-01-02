"""Fits a set of dates to rules of HomeSM's holidays format."""
from datetime import date, timedelta
from functools import lru_cache
WD = ['sun', 'mon', 'tue', 'wed', 'thu', 'fri', 'sat']
MON = ['jan','feb','mar','apr','may','jun','jul','aug','sep','oct','nov','dec']
MISS = 1.5
wd = lambda o: o % 7            # date.toordinal(): 7 = Sunday -> 0
D = lambda y, m, d: date(y, m, d).toordinal()

@lru_cache(None)
def easter(y):
    a=y%19;b=y//100;c=y%100;d=b//4;e=b%4;f=(b+8)//25;g=(b-f+1)//3;h=(19*a+b-d-g+15)%30;i=c//4;k=c%4
    l=(32+2*e+2*i-h-k)%7;m=(a+11*h+22*l)//451;n=h+l-7*m+114
    return D(y, n//31, n%31+1)
@lru_cache(None)
def orthodox(y):
    a=y%4;b=y%7;c=y%19;d=(19*c+15)%30;e=(2*a+4*b-d+34)%7;m=(d+e+114)//31;dd=(d+e+114)%31+1
    j=D(y,m,dd); return j + (y//100 - y//400 - 2)

def kadane(vals):
    """Best contiguous run of (year, value): (score, first index, last index), trimmed to end on positives."""
    best=(0,None,None); cur=0; s=0
    for i,v in enumerate(vals):
        if cur<=0: cur=0; s=i
        cur+=v
        if cur>best[0]+1e-9: best=(cur,s,i)
    if best[1] is None: return best
    s,e=best[1],best[2]
    while s<e and vals[s]<=0: s+=1
    return (best[0],s,e)

def simulate(text, y):
    """The date a rule text gives in a year (fixed, weekday and Easter forms), as the engine works it out."""
    parts=[p.strip() for p in text.split(';')]; f=parts[0].split()
    if f[0] in('easter','orthodox'): o=(easter if f[0]=='easter' else orthodox)(y)+(int(f[1]) if len(f)>1 else 0)
    elif len(f)==1:
        m,d=map(int,f[0].split('-'))
        try:o=D(y,m,d)
        except ValueError:return None
    elif f[1] in('>=','<='):
        m,d=map(int,f[2].split('-')); t=WD.index(f[0]); o=D(y,m,d)
        o = o+(t-wd(o))%7 if f[1]=='>=' else o-(wd(o)-t)%7
    else:
        m=MON.index(f[3])+1; t=WD.index(f[1])
        if f[0]=='last':
            o=(D(y+1,1,1) if m==12 else D(y,m+1,1))-1; o-=(wd(o)-t)%7
        else:
            o=D(y,m,1); o+=(t-wd(o))%7+7*(int(f[0][0])-1)
            if date.fromordinal(o).month!=m: return None
    for p in parts[1:]:
        if p.startswith('every'):
            _,n,_,_,s=p.split()
            if y<int(s) or (y-int(s))%int(n): return None
            continue
        c,t=p[3:].split(' then ')
        if WD[wd(o)] not in c.split(','): continue
        if t=='none': return None
        if t.startswith('next'): k=WD.index(t.split()[1]); o=o+1+(k-wd(o+1))%7
        elif t.startswith('previous'): k=WD.index(t.split()[1]); o=o-1-(wd(o-1)-k)%7
        else: o+=int(t)
    return o

def write_fixed(m, d, om):
    """The rule text of base MM-DD with a map weekday -> offset or None; None when it cannot be said."""
    md=f'{m:02}-{d:02}'
    if all(om[w]==0 for w in range(7)): return md, 0
    if all(om[w] is not None for w in range(7)):
        for t in range(7):
            if all(om[w]==(t-w)%7 for w in range(7)):
                if d in (1,8,15,22): return f"{['1st','2nd','3rd','4th'][d//7]} {WD[t]} in {MON[m-1]}", .2
                return f'{WD[t]} >= {md}', .3
            if all(om[w]==-((w-t)%7) for w in range(7)):
                last=(D(2001,m%12+1,1)-D(2001,m,1))%365
                if d==last and m!=2: return f'last {WD[t]} in {MON[m-1]}', .2
                return f'{WD[t]} <= {md}', .3
    none=[w for w in range(7) if om[w] is None]
    moves=[]
    left=[w for w in range(7) if om[w]]
    while left:
        w=left[0]; o=om[w]; same=[x for x in left if om[x]==o]
        t=(w+o)%7
        near=[x for x in left if om[x] and (om[x]>0)==(o>0) and (x+om[x])%7==t and abs(om[x])<=7]
        if len(near)>1: g,then=near,(f'next {WD[t]}' if o>0 else f'previous {WD[t]}')
        else: g,then=same,f'{o:+d}'
        moves.append((g,then)); left=[x for x in left if x not in g]
    import itertools
    head=[f"if {','.join(WD[w] for w in none)} then none"] if none else []
    for perm in itertools.permutations(moves):
        text='; '.join([md,*head,*(f"if {','.join(WD[w] for w in g)} then {t}" for g,t in perm)])
        ok=True; seen=set()
        for y in range(2001,2029):
            o=D(y,m,d); w=wd(o)
            if simulate(text,y)!=(None if om[w] is None else o+om[w]): ok=False;break
        if ok: return text, .6*len(moves)+(.6 if none else 0)
    return None, 9

def fit(dates, y0, y1, tab0=2000, tab1=2050):
    """dates: {ordinal: estimated 0/1} of one series -> list of dicts {rule, since, until, dates, estimated}."""
    left={}
    for o,e in dates.items(): left.setdefault(date.fromordinal(o).year,{})[o]=e
    out=[]
    while left:
        years=sorted(left); n=sum(len(v) for v in left.values())
        best=None
        def consider(text,cost,every=None):
            nonlocal best
            yy=range(y0,y1+1)
            vals=[]
            for y in yy:
                s=simulate(text,y)
                if s is None: vals.append(0.0 if y not in left else -0.01)
                else: vals.append(1.0 if date.fromordinal(s).year in left and s in left.get(date.fromordinal(s).year,{}) else -MISS)
            sc,s,e=kadane(vals)
            if s is None: return
            hits=sum(1 for v in vals[s:e+1] if v>0)
            sc-=cost
            if best is None or sc>best[0]+1e-9: best=(sc,text,y0+s,y0+e,hits,vals,s,e)
        # plain dates and Easters first
        c={}
        for y in years:
            for o in left[y]:
                dd=date.fromordinal(o); c[(0,dd.month,dd.day)]=c.get((0,dd.month,dd.day),0)+1
                for k,f in((1,easter),(2,orthodox)):
                    g=o-f(y)
                    if -70<=g<=70: c[(k,g,0)]=c.get((k,g,0),0)+1
        top=sorted(c.items(),key=lambda kv:-kv[1])
        for (k,a,b),cnt in [t for t in top if t[1]>=3][:12]:
            if k==0: consider(f'{a:02}-{b:02}',0)
            else: consider(('easter' if k==1 else 'orthodox')+(f' {a:+d}' if a else ''),.1)
        full = best and best[4]>=len(years) and best[0]>=len(years)-.2
        if not full and len(years)>=4 and len(c)<=400:
            bases=set()
            fixed=[t for t in top if t[0][0]==0]
            if len(fixed)<=60:
                for (k,m,d),cnt in fixed[:9]:
                    for x in range(-6,7):
                        q=date(2001,m,d if (m,d)!=(2,29) else 28)+timedelta(x); bases.add((q.month,q.day))
            ys_all=years
            for m,d in bases:
                seg=(ys_all[0],ys_all[-1]); last=None
                for _ in range(4):
                    votes=[{} for _ in range(7)]
                    for y in range(seg[0],seg[1]+1):
                        b=D(y,m,d); near=[o-b for yy in ((y,) if 7<b-D(y,1,1)<357 else (y-1,y,y+1)) for o in left.get(yy,()) if abs(o-b)<=6]
                        v=votes[wd(b)]
                        if not near: v[None]=v.get(None,0)+1
                        for x in near: v[x]=v.get(x,0)+1
                    om={}
                    for w in range(7):
                        v=votes[w]
                        om[w]=0 if not v else max(v,key=lambda x:(v[x],x==0,x is None,-abs(x or 0)))
                    if om==last: break
                    last=om
                    text,cost=write_fixed(m,d,om)
                    if text is None: break
                    consider(text,cost)
                    if best is None or best[1]!=text: break
                    seg=(best[2],best[3])
            # every N years
            if len(years)>=3:
                import math
                g=0
                for a,b in zip(years,years[1:]): g=math.gcd(g,b-a)
                if g>=2 and best is not None:
                    pass
                if g>=2:
                    for (k,a,b),cnt in top[:3]:
                        if cnt>=3 and k==0: consider(f'{a:02}-{b:02}; every {g} years since {years[0]}',.3)
                    m,d=fixed[0][0][1:]
                    for t in range(7):
                        for x in range(-6,1):
                            q=date(2001,m,d if (m,d)!=(2,29) else 28)+timedelta(x)
                            if all(any(o==simulate(f'{WD[t]} >= {q.month:02}-{q.day:02}',y) for o in left[y]) for y in years): consider(f'{WD[t]} >= {q.month:02}-{q.day:02}; every {g} years since {years[0]}',.4)
        if best is None or best[4]<4 or best[0]<3: break
        sc,text,a,b,hits,vals,s,e=best
        ds={}; est=[]
        for y in range(a,b+1):
            want=simulate(text,y)
            if want is None: continue
            wy=date.fromordinal(want).year
            if want in left.get(wy,{}):
                left[wy].pop(want)
                if not left[wy]: del left[wy]
                continue
            near=sorted((abs(o-want),o) for o in left.get(y,{}) if abs(o-want)<=15) 
            if near:
                o=near[0][1]; ee=left[y].pop(o)
                if not left[y]: del left[y]
                ds[y]=o
                if ee: est.append(y)
            else: ds[y]=None
        # open at the end when nothing speaks against it after the last hit
        open_end=all(v>=0 for v in vals[e+1:]) ; open_start=all(v>=0 for v in vals[:s])
        if b<tab0: continue
        ds={y:o for y,o in ds.items() if tab0-(0)<=y<=tab1}
        out.append({'rule':text,'since':None if open_start else a,'until':None if open_end else b,'dates':ds,'estimated':[y for y in est if y in ds]})
    # what no rule names: tables, the k-th date of each year
    rows=[]
    for y in sorted(left):
        if not tab0<=y<=tab1: continue
        for k,o in enumerate(sorted(left[y])):
            while len(rows)<=k: rows.append({'rule':'table','since':None,'until':None,'dates':{},'estimated':[]})
            rows[k]['dates'][y]=o
            if left[y][o]: rows[k]['estimated'].append(y)
    return out+rows
