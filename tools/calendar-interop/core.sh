#!/bin/sh
# HomeSM's calendars both ways against the real core: `homesm core` with its
# own calsync and online processes, Radicale (its own package, pip) and nginx
# (its official image) beside it, the Python caldav library and curl replays
# of an iPhone's and DAVx5's requests against the core's /dav/, and the steps
# of core_run.py from outside. Every container is "$PREFIX-…" (PREFIX,
# default homesm-core-run) and runs with --rm; the volumes are the run's own
# and go with it. Every password is made up here, for this run.
#
#   sh tools/calendar-interop/core.sh [all|dav|sync|budget|dst]
#
# `dst` starts a core whose clock begins at 2027-03-27 17:57 UTC
# (libfaketime from Debian's own package, preloaded into the core and its
# modules), so that the summer-time change of 28 March in Europe/London
# falls inside the calendars' horizon, and waits for an all-day reminder
# across it.
#
# `budget` makes the budget family and measures what the core and calsync
# write to the disk (/proc/<pid>/io write_bytes) at rest for WINDOW seconds
# (default 1200, more than one poll of every calendar), then for as long
# again after a day's changes (50 events kept in HomeSM, 20 synced ones
# changed in Radicale), with the files' sizes, the processes' memory as an
# SMHUB reads it (/proc/<pid>/status: RssAnon, the private part; RssFile,
# the program's code; VmRSS; VmHWM, the peak) and calsync's processor time
# in its first 30 s after each start.
#
# Build first: HOMESM_TARGET=<cache> sh packaging/run.sh cargo build
# --profile dev-fast -p homesm (the binary is taken from that cache;
# HOMESM_BIN names another in it, such as an x86_64-unknown-linux-musl
# release build, whose allocator is the SMHUB's). CPUS limits the core's
# container to that many processors (0.25 is about an SMHUB's one core).
set -eu
here=$(cd "$(dirname "$0")/../.." && pwd -W 2>/dev/null || pwd)
prefix="${PREFIX:-homesm-core-run}"
cache="${HOMESM_TARGET:-homesm-target}"
bin="${HOMESM_BIN:-/target/dev-fast/homesm}"
net="$prefix-net"
what="${1:-all}"
pw="run-$(od -An -N8 -tx1 /dev/urandom | tr -d ' \n')"
export MSYS_NO_PATHCONV=1
cleanup() {
  for c in core nginx radicale; do docker stop "$prefix-$c" >/dev/null 2>&1 || true; done
  for v in data out ics; do docker volume rm "$prefix-$v" >/dev/null 2>&1 || true; done
  docker network rm "$net" >/dev/null 2>&1 || true
}
trap cleanup EXIT
docker network create "$net" >/dev/null 2>&1 || true
for v in data out ics; do docker volume create "$prefix-$v" >/dev/null; done

failed=0
drive() { # step [password]: a step that fails is counted, and the run goes on
  docker run --rm --name "$prefix-driver" --network "$net" -e PREFIX="$prefix" -v "$here/tools/calendar-interop:/t:ro" \
    -v "$prefix-out:/out" python:3-slim python -I /t/core_run.py "$1" "http://$prefix-core:8080" /out/state.json "${2:-}" \
    || failed=$((failed + 1))
}

cpus=""
[ -n "${CPUS:-}" ] && cpus="--cpus=$CPUS"
core_start() { # [fake start time]: with one, the core's clock begins there (libfaketime)
  if [ -n "${1:-}" ]; then
    docker run -d --rm --name "$prefix-core" $cpus --network "$net" -v "$cache:/target:ro" -v "$prefix-data:/data" \
      -e FAKETIME="@$1" homesm-build:4 sh -c "apt-get -qq update >/dev/null && apt-get -qq install -y libfaketime >/dev/null &&
        LD_PRELOAD=/usr/lib/x86_64-linux-gnu/faketime/libfaketime.so.1 exec $bin core --data /data --listen 0.0.0.0:8080 --updates ''" >/dev/null
  else
    docker run -d --rm --name "$prefix-core" $cpus --network "$net" -v "$cache:/target:ro" -v "$prefix-data:/data" \
      homesm-build:4 "$bin" core --data /data --listen 0.0.0.0:8080 --updates "" >/dev/null
  fi
  for _ in $(seq 1 60); do
    if docker run --rm --name "$prefix-wait" --network "$net" homesm-build:4 curl -sf -m 5 "http://$prefix-core:8080/api/v1/health" >/dev/null 2>&1; then
      return 0
    fi
    sleep 1
  done
  if [ -n "${1:-}" ]; then
    for _ in $(seq 1 120); do
      if docker run --rm --name "$prefix-wait" --network "$net" homesm-build:4 curl -sf -m 5 "http://$prefix-core:8080/api/v1/health" >/dev/null 2>&1; then
        return 0
      fi
      sleep 2
    done
  fi
  echo "the core did not start" >&2; docker logs "$prefix-core" 2>&1 | tail -30 >&2; exit 1
}

core_stop() {
  docker stop -t 20 "$prefix-core" >/dev/null 2>&1 || true
  while docker ps -q -f "name=^$prefix-core$" | grep -q .; do sleep 1; done
}

data_py() { # python run against the data volume
  docker run --rm --name "$prefix-data-edit" -v "$prefix-data:/data" -v "$prefix-out:/out" python:3-slim python -I -c "$1"
}

nginx() {
  docker run --rm -v "$prefix-ics:/ics" python:3-slim python -I -c "
open('/ics/school.ics','w').write('BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//school//x//EN\r\nBEGIN:VEVENT\r\nUID:concert@school\r\nDTSTAMP:20261101T000000Z\r\nDTSTART:20261210T170000Z\r\nDTEND:20261210T190000Z\r\nSUMMARY:School concert\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n')"
  docker run -d --rm --name "$prefix-nginx" --network "$net" -v "$prefix-ics:/usr/share/nginx/html:ro" nginx:alpine >/dev/null
  docker exec "$prefix-nginx" nginx -v
}

radicale() {
  docker run -d --rm --name "$prefix-radicale" --network "$net" python:3-slim sh -c "
    pip install -q radicale >/dev/null 2>&1 && mkdir -p /r && printf 'amy:$pw\nfam:$pw\n' > /r/users &&
    printf '[server]\nhosts = 0.0.0.0:5232\n[auth]\ntype = htpasswd\nhtpasswd_filename = /r/users\nhtpasswd_encryption = plain\n[storage]\nfilesystem_folder = /r/data\n[rights]\ntype = owner_only\n' > /r/config &&
    python -m radicale --config /r/config" >/dev/null
  for _ in $(seq 1 90); do
    if docker logs "$prefix-radicale" 2>&1 | grep -q "Radicale server ready"; then break; fi
    sleep 2
  done
  docker exec "$prefix-radicale" python -c "import radicale; print('Radicale', radicale.VERSION)"
}

pid_of() { # the process of a module in the core's container
  docker exec "$prefix-core" pgrep -f "module $1" | head -1
}

mem() { # label pid: private (RssAnon) and code (RssFile) memory, RSS and its peak
  docker exec "$prefix-core" sh -c "grep -E 'VmHWM|VmRSS|RssAnon|RssFile' /proc/$2/status | tr -s ' \t' ' ' | tr '\n' ' '" | sed "s/^/$1: /"; echo
}

cpu() { # label pid: the processor time it used since it started, and how long it has run
  docker exec "$prefix-core" sh -c "awk -v t=\$(getconf CLK_TCK) -v up=\$(cut -d' ' -f1 /proc/uptime) \
    '{ printf \"%.2f s of processor in its first %.0f s\", (\$14 + \$15) / t, up - \$22 / t }' /proc/$2/stat" | sed "s/^/$1: /"; echo
}

dav() {
  core_start
  drive setup
  login=$(data_py "import json;print(json.load(open('/out/state.json'))['login_Python'])")
  secret=$(data_py "import json;print(json.load(open('/out/state.json'))['secret_Python'])")
  ilogin=$(data_py "import json;print(json.load(open('/out/state.json'))['login_iPhone'])")
  isecret=$(data_py "import json;print(json.load(open('/out/state.json'))['secret_iPhone'])")
  echo "== the Python caldav library against the core's /dav/"
  docker run --rm --name "$prefix-pycaldav" --network "$net" -v "$here/tools/calendar-interop:/t:ro" python:3-slim \
    sh -c "pip install -q caldav >/dev/null 2>&1; pip show caldav | head -2; python -I /t/caldav_client.py http://$prefix-core:8080/dav/ $login $secret"
  echo "== curl replays of an iPhone's and DAVx5's requests against the core"
  docker run --rm --name "$prefix-replays" --network "$net" -v "$here/tools/calendar-interop:/t:ro" homesm-build:4 \
    sh /t/replays.sh "http://$prefix-core:8080" "$ilogin" "$isecret"
  echo "== feeds and the configuration profile"
  drive feeds
}

move() {
  echo "== the move: the online module's calendar device, a rule and a card that name it"
  home=$(data_py "import json;print(json.load(open('/out/state.json')).get('home','p_home'))")
  core_stop
  data_py "
import json, sqlite3, time
c = sqlite3.connect('/data/home.db')
home = c.execute(\"SELECT id FROM place WHERE parent IS NULL AND type = 'home' LIMIT 1\").fetchone()[0]
info = {'device': 'calendar_7hd2ma', 'identifiers': [{'scheme': 'vendor', 'value': 'online:calendar_7hd2ma'}],
        'maker': 'school.example', 'model': 'Calendar from a shared link', 'kind': 'calendar', 'service': True,
        'availability': 'online', 'parts': [{'part': 'main', 'capabilities': [{'capability': 'calendar'}]}]}
c.execute('INSERT INTO device (id, module, module_device, name, kind, place, hidden, added, info, parts, home) VALUES (?,?,?,?,?,?,?,?,?,?,?)',
          ('d_school', 'online', 'calendar_7hd2ma', 'School', 'calendar', None, 0, int(time.time()*1000), json.dumps(info), '{}', home))
c.execute(\"INSERT INTO module (id, enabled, added) VALUES ('online', 1, ?) ON CONFLICT(id) DO UPDATE SET enabled = 1\", (int(time.time()*1000),))
c.commit()
print('the old device put in home.db, in', home)"
  core_start
  drive move-prepare
  core_stop
  data_py "
import json, os
os.makedirs('/data/modules/online', exist_ok=True)
p = '/data/modules/online/services.json'
doc = json.load(open(p)) if os.path.exists(p) else {'format': 1, 'services': []}
doc['services'].append({'id': 'calendar_7hd2ma', 'service': 'calendar', 'url': 'http://$prefix-nginx/school.ics',
                        'time_zone': 'Europe/London', 'every': 20, 'soon': 30})
json.dump(doc, open(p, 'w'))
print('the online module keeps the calendar of an earlier release')"
  core_start
  drive move-check
  data_py "
import json
doc = json.load(open('/data/modules/online/services.json'))
left = [s['id'] for s in doc['services'] if s.get('service') in ('calendar', 'google_calendar')]
print(('ok   ' if not left else 'FAIL ') + 'the online module dropped the calendar it handed over: ' + str(left))"
  core_stop
  core_start
  drive move-again
  echo "nginx's answers:"; docker logs "$prefix-nginx" 2>&1 | grep school.ics | awk '{print $9}' | sort | uniq -c
}

copies() {
  echo "== Also in: a Family event in two Radicale calendars, kept in step"
  drive copies "$pw"
  echo "== an icon, a star and a list on a synced event: the core's own, never in Radicale"
  drive marks "$pw"
  echo "== a meeting left untouched"
  drive meeting "$pw"
  echo "== the merge, and the other version restored"
  drive merge-write "$pw"
  docker network disconnect "$net" "$prefix-radicale"
  drive merge-change "$pw"
  docker network connect "$net" "$prefix-radicale"
  drive merge-clash "$pw"
  drive merge-check "$pw"
  echo "== the outbox survives kill -9"
  docker network disconnect "$net" "$prefix-radicale"
  drive outbox-write "$pw"
  cs=$(pid_of calsync)
  echo "calsync is process $cs; killed with SIGKILL"
  docker exec "$prefix-core" kill -9 "$cs"
  sleep 5
  echo "calsync again: $(pid_of calsync)"
  docker network connect "$net" "$prefix-radicale"
  drive outbox-check "$pw"
  echo "== this and following, occurrences of another form, the window's edges"
  drive split "$pw"
}

family() {
  echo "== the budget family: 12 synced calendars of 200 events, 3 kept with 200 each, 5 people"
  docker run --rm --name "$prefix-fill" --network "$net" python:3-slim python -I -c "
import base64, urllib.request
auth = 'Basic ' + base64.b64encode(b'fam:$pw').decode()
def req(m, p, body=None, ct=None):
    h = {'authorization': auth}
    if ct: h['content-type'] = ct
    r = urllib.request.Request('http://$prefix-radicale:5232' + p, data=body, method=m, headers=h)
    try:
        return urllib.request.urlopen(r, timeout=30).status
    except urllib.error.HTTPError as e:
        return e.code
n = 0
for c in range(12):
    req('MKCALENDAR', f'/fam/cal{c:02d}/')
    for k in range(200):
        day, hour = 1 + k % 28, 6 + (k // 28) % 14
        ics = (f'BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//fill//x//EN\r\nBEGIN:VEVENT\r\nUID:c{c}-e{k}@fill\r\n'
               f'DTSTAMP:20261120T000000Z\r\nDTSTART:202612{day:02d}T{hour:02d}0000Z\r\nDTEND:202612{day:02d}T{hour:02d}3000Z\r\n'
               f'SUMMARY:Synced event {c}-{k}\r\nDESCRIPTION:' + 'y' * 80 + '\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n')
        n += req('PUT', f'/fam/cal{c:02d}/e{k}.ics', ics.encode(), 'text/calendar') in (201, 204)
print(n, 'events put into 12 Radicale calendars')"
  core_stop
  core_start
  sleep 30
  c=$(docker exec "$prefix-core" pgrep -f "$bin core" | head -1)
  mem "the core started, before the family" "$c"
  mem "calsync started, before the family" "$(pid_of calsync)"
  drive family "$pw"
  sleep 30
  mem "the core once the family was made through the API" "$c"
  mem "calsync with the family's 12 synced calendars and the run's others" "$(pid_of calsync)"
  core_stop
  core_start
  sleep 30
  c=$(docker exec "$prefix-core" pgrep -f "$bin core" | head -1)
  mem "the core started again, with the family" "$c"
  mem "calsync started again, with the family's 12 synced calendars and the run's others" "$(pid_of calsync)"
  cpu "the core started again" "$c"
  cpu "calsync started again" "$(pid_of calsync)"
}

written() { # pid: bytes it wrote to the disk so far
  docker exec "$prefix-core" sh -c "awk '/^write_bytes/ {print \$2}' /proc/$1/io"
}

files() { # the size of home.db, state.db, history.db and calsync's store, WAL files with them
  docker exec "$prefix-core" sh -c 'du -cb /data/*.db* /data/modules/calsync/private/* 2>/dev/null | tail -1 | cut -f1'
}

budget() {
  window="${WINDOW:-1200}"
  c=$(docker exec "$prefix-core" pgrep -f "$bin core" | head -1)
  s=$(pid_of calsync)
  echo "== flash: the core is process $c, calsync $s; files $(files) bytes"
  c0=$(written "$c"); s0=$(written "$s")
  sleep "$window"
  c1=$(written "$c"); s1=$(written "$s")
  echo "at rest for $window s: the core wrote $((c1 - c0)) bytes, calsync $((s1 - s0)); files $(files) bytes"
  echo "  a day at that rate: the core $(((c1 - c0) * 86400 / window)) bytes, calsync $(((s1 - s0) * 86400 / window))"
  docker run --rm --name "$prefix-change" --network "$net" python:3-slim python -I -c "
import base64, urllib.request
auth = 'Basic ' + base64.b64encode(b'fam:$pw').decode()
n = 0
for k in range(20):
    ics = (f'BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//fill//x//EN\r\nBEGIN:VEVENT\r\nUID:c0-e{k}@fill\r\n'
           f'DTSTAMP:20261125T000000Z\r\nDTSTART:20261215T{8 + k % 10:02d}0000Z\r\nDTEND:20261215T{8 + k % 10:02d}3000Z\r\n'
           f'SUMMARY:Synced event moved {k}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n')
    r = urllib.request.Request('http://$prefix-radicale:5232/fam/cal00/e{}.ics'.format(k), data=ics.encode(), method='PUT',
                               headers={'authorization': auth, 'content-type': 'text/calendar'})
    n += urllib.request.urlopen(r, timeout=30).status in (201, 204)
print(n, 'synced events changed in Radicale')"
  drive changes
  sleep "$window"
  c2=$(written "$c"); s2=$(written "$s")
  echo "for $window s after a day's changes: the core wrote $((c2 - c1)) bytes, calsync $((s2 - s1)); files $(files) bytes"
  echo "  a day (at rest for 24 h, with those changes once): the core $(((c1 - c0) * 86400 / window + (c2 - c1) - (c1 - c0))) bytes, calsync $(((s1 - s0) * 86400 / window + (s2 - s1) - (s1 - s0)))"
  mem "the core with the family, after the day's changes" "$c"
  mem "calsync with the family, after the day's changes" "$s"
}

case "$what" in
  dav) dav ;;
  sync) nginx; radicale; core_start; drive setup; copies; family ;;
  budget) radicale; core_start; drive setup; family; budget ;;
  dst) core_start "2027-03-27 17:57:00"; drive setup; echo "== an all-day reminder across summer time"; drive dst-reminder ;;
  all)
    nginx; radicale
    dav; move; copies; family
    ;;
  *) echo "all, dav, sync, budget or dst" >&2; exit 2 ;;
esac
echo "steps failed: $failed"
[ "$failed" -eq 0 ]
