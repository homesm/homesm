"""Measures, on a core with the simulated demo home, the time from a button
press reported by the simulated remote to the rule's command: the trace's
trigger time (when the module saw the press) to the command step's start.
Usage: python tools/rule-latency.py http://<core>:8080 user password"""
import json, sys, time, urllib.request, http.cookiejar, statistics

base, user, pw = sys.argv[1].rstrip('/') + '/api/v1', sys.argv[2], sys.argv[3]
jar = http.cookiejar.CookieJar()
op = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(jar))

def call(method, path, body=None):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(base + path, data=data, method=method,
                                 headers={'Content-Type': 'application/json', 'X-Requested-With': 'homesm'})
    try:
        with op.open(req, timeout=20) as r:
            t = r.read()
            return json.loads(t) if t else None
    except urllib.error.HTTPError as e:
        return json.loads(e.read() or b'null')

def ms(s):
    # 2026-11-07T00:14:33.562Z
    import datetime
    return datetime.datetime.strptime(s, '%Y-%m-%dT%H:%M:%S.%fZ').replace(tzinfo=datetime.timezone.utc).timestamp() * 1000

call('POST', '/session/sign-in', {'user': user, 'password': pw})
devs = call('GET', '/devices')
remote = next(d for d in devs if d['name'] == 'Bedside remote')
lamp = next(d for d in devs if d['name'] == 'Hall lamp')
part = next(p['id'] for p in remote['parts'] if any(c['capability'] == 'button' for c in p['capabilities']))
rule = {
    'format': 1, 'type': 'rule', 'id': 'latency_button', 'name': 'Latency: button toggles the hall lamp', 'enabled': True,
    'mode': {'kind': 'queue', 'max': 10},
    'when': [{'id': 'press', 'kind': 'event', 'target': {'device': remote['id'], 'part': part}, 'capability': 'button', 'event': 'pressed'}],
    'then': [{'id': 'toggle', 'do': 'command', 'target': {'device': lamp['id'], 'part': 'main'}, 'capability': 'onoff', 'command': 'toggle'}],
}
call('DELETE', '/automation/rules/latency_button')
r = call('POST', '/automation/rules', rule)
if not r or 'document' not in r:
    print('rule refused:', json.dumps(r)[:600]); sys.exit(1)
for i in range(12):
    f = call('POST', '/modules/sim/setup', {'flow': 'event'})
    fid = f['flow_id']
    ch = next(c['id'] for c in f['step']['choices'] if c['title'] == 'Bedside remote')
    s = call('POST', f'/setup/{fid}/step', {'input': {'choice': ch}})
    press = next((c['id'] for c in s['step'].get('choices', []) if 'press' in c['title'].lower() and part.replace('_', ' ') in (c['title'] + c['id']).lower().replace('_', ' ')), None)
    press = press or next(c['id'] for c in s['step']['choices'] if 'press' in c['id'])
    call('POST', f'/setup/{fid}/step', {'input': {'choice': press}})
    time.sleep(0.8)
acts = call('GET', f"/history/activity?device={remote['id']}&limit=50")['entries']
presses = sorted(ms(a['at']) for a in acts if a['what'] == 'event' and a.get('value') == 'pressed')[-12:]
ops = call('GET', '/operations')
starts = sorted(ms(o['started']) for o in ops if o['kind'] == 'command' and (o.get('cause') or {}).get('id') == 'latency_button')[-12:]
d = []
for pt in presses:
    later = [x for x in starts if x >= pt]
    if later:
        d.append(later[0] - pt)
d.sort()
print(f'{len(d)} presses; module report to the rule command starting in the core, ms: median {statistics.median(d):.1f}, min {d[0]:.1f}, max {d[-1]:.1f}' if d else 'nothing paired')
call('DELETE', '/automation/rules/latency_button')
