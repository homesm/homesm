"""HomeSM's calendars both ways, against the real core and its real modules
(`homesm core` with `calsync` and `online` as its own processes), driven
from outside as a person's browser and other programs would drive it.
Standard library only; run with `python -I`.

    python core_run.py <step> <core root> [state file]

Steps, each checked, run in this order by core.sh:

- `setup`: the home (Amy, an administrator; Ben, who controls the home), the
  home's Family calendar, Ben's own calendar with an event others see busy,
  Amy's app passwords; written to the state file.
- `feeds`: the Family calendar's feed: its address, the file, its ETag and
  304, a wrong secret, a configuration profile without the password.
- `move-prepare`: a rule and a home-screen card that name the online
  module's old calendar device (put in home.db by core.sh).
- `move-check`: after the online module handed its calendar over: the same
  device id, now calsync's, with its name, its rule and its card, its
  events read from nginx, and the entry dropped by the online module.
- `move-again`: after one more start: nothing moved twice.
- `copies`: Radicale linked through "Link a calendar"; a Family event also
  in two Radicale calendars; a change made in one copy, in Radicale, comes
  back to the original and goes on to the other copy, shown once, with no
  `added`.
- `marks`: an icon, a star and a linked list set on an event of a Radicale
  calendar: kept by the core, shown to Amy, who owns the calendar, never
  to Ben, who sees it busy, and never written into Radicale, whose object
  stays byte for byte as it was.
- `meeting`: a meeting put into Radicale is read, refused when changed
  through HomeSM, and left byte for byte as it was.
- `merge`: Radicale held still (paused by core.sh) while HomeSM changes an
  event, the same field changed in Radicale before the write goes out: the
  account's version wins, HomeSM's is kept as the other version, and the
  restore writes it back.
- `outbox-write`: a change stored while Radicale is held still (calsync is
  then killed with SIGKILL by core.sh); `outbox-check`: after calsync came
  back and Radicale with it, the change is there exactly once.
- `split`: "this and following" through the API on a weekly series in
  Radicale with an override and a date left out after the split: the old
  series ends before it with every line HomeSM does not map, the rest is a
  series of its own with both; an occurrence named in another form is
  refused (422); a range reaching past calsync's window shows what lies
  inside it; an event that ended early yesterday, more than a day ago, is
  in yesterday's items.
- `dst-reminder` (core.sh `dst`, a core whose clock starts at 2027-03-27
  17:57 UTC): "2 days before at 19:00" of an event of whole days on Monday
  29 March 2027, across the summer-time change of the 28th in
  Europe/London, comes on Saturday at 19:00 of the home's day (18:00
  UTC), not an hour early: in the rule preview's moments and as the
  notification itself.
- `family`: the budget family (5 people, 15 calendars: 12 synced, 3 kept,
  3,000 events), for the memory measurement core.sh makes.
- `changes`: a day's changes for the flash measurement core.sh makes (its
  `budget`): 50 events kept in HomeSM changed through the API (core.sh
  changes 20 synced ones in Radicale beside it).
"""

import base64
import json
import os
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

step, root = sys.argv[1], sys.argv[2].rstrip("/")
state_file = sys.argv[3] if len(sys.argv) > 3 else "/out/state.json"
API = root + "/api/v1"
fails = []


def check(what, ok, seen=""):
    print(("ok   " if ok else "FAIL ") + what + (f": {seen}" if seen else ""), flush=True)
    if not ok:
        fails.append(what)
    return ok


def load():
    try:
        with open(state_file) as f:
            return json.load(f)
    except OSError:
        return {}


def save(s):
    with open(state_file, "w") as f:
        json.dump(s, f, indent=1)


class Answer:
    def __init__(self, status, headers, body):
        self.status, self.headers, self.body = status, headers, body
        self.text = body.decode("utf-8", "replace")
        try:
            self.json = json.loads(self.text) if self.text else None
        except ValueError:
            self.json = None


def http(method, url, body=None, headers=None, cookie=None, raw=False):
    h = dict(headers or {})
    data = None
    if body is not None:
        data = body if raw else json.dumps(body).encode()
        if not raw:
            h.setdefault("content-type", "application/json")
    if cookie:
        h["cookie"] = f"homesm_session={cookie}"
        h["x-requested-with"] = "core_run"
    req = urllib.request.Request(url, data=data, method=method, headers=h)
    try:
        with urllib.request.urlopen(req, timeout=60) as r:
            return Answer(r.status, dict(r.headers), r.read())
    except urllib.error.HTTPError as e:
        return Answer(e.code, dict(e.headers), e.read())


def api(method, path, body=None, cookie=None, headers=None):
    return http(method, API + path, body, headers, cookie)


def cookie_of(a):
    c = a.headers.get("Set-Cookie") or a.headers.get("set-cookie") or ""
    return c.split(";")[0].split("=", 1)[1] if "homesm_session=" in c else None


def wait(what, fn, seconds=60):
    end = time.time() + seconds
    last = None
    while time.time() < end:
        last = fn()
        if last:
            return last
        time.sleep(1)
    check(what, False, f"not within {seconds} s")
    return None


# ------------------------------------------------------------------ Radicale


PREFIX = os.environ.get("PREFIX", "homesm-core-run")
RADICALE = f"http://{PREFIX}-radicale:5232"


def rad(method, path, body=b"", headers=None, password=None):
    h = {"authorization": "Basic " + base64.b64encode(f"amy:{password}".encode()).decode()}
    h.update(headers or {})
    return http(method, RADICALE + path, body if body else None, h, raw=True)


def rad_objects(path, password):
    """The objects of a Radicale calendar: their addresses and iCalendar."""
    import re
    q = (
        b'<?xml version="1.0"?><c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">'
        b"<d:prop><d:getetag/><c:calendar-data/></d:prop><c:filter><c:comp-filter name=\"VCALENDAR\"/></c:filter>"
        b"</c:calendar-query>"
    )
    a = rad("REPORT", path, q, {"depth": "1", "content-type": "application/xml"}, password)
    out = []
    for part in re.split(r"<(?:\w+:)?response>", a.text)[1:]:
        href = re.search(r"<(?:\w+:)?href>([^<]*)<", part)
        data = re.search(r"<(?:\w+:)?calendar-data[^>]*>(.*?)</(?:\w+:)?calendar-data>", part, re.S)
        if href and data:
            out.append((href.group(1), data.group(1).replace("&#13;", "\r")))
    return out


def unxml(s):
    return s.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&").replace("&quot;", '"')


# ------------------------------------------------------------------ steps


def setup():
    s = {}
    a = api("GET", "/health")
    check("the core answers", a.status == 200, str(a.status))
    a = api("POST", "/system/setup", {
        "home_name": "Calendar home", "time_zone": "Europe/London",
        "person": {"name": "Amy", "user": "amy", "password": "a long enough password"},
    })
    check("the home is set up", a.status == 200, a.text[:200])
    s["amy"] = a.json["person"]["id"]
    s["home"] = a.json.get("home", "p_home")
    s["amy_cookie"] = cookie_of(a)
    a = api("POST", "/people", {"name": "Ben", "user": "ben", "password": "another long password",
                                 "rights": {"home": "control"}}, s["amy_cookie"])
    check("Ben is added", a.status in (200, 201), a.text[:200])
    s["ben"] = a.json["id"]
    a = api("POST", "/session/sign-in", {"user": "ben", "password": "another long password", "device_name": "run"})
    s["ben_cookie"] = cookie_of(a)
    check("Ben signs in", a.status == 200 and s["ben_cookie"], a.text[:200])
    a = api("POST", "/calendars", {"name": "Family"}, s["amy_cookie"])
    check("the Family calendar", a.status == 201, a.text[:200])
    s["family"] = a.json["id"]
    a = api("POST", "/calendars", {"name": "Ben", "owner": s["ben"]}, s["ben_cookie"])
    check("Ben's own calendar", a.status == 201, a.text[:200])
    s["ben_cal"] = a.json["id"]
    a = api("POST", f"/calendars/{s['ben_cal']}/events", {
        "title": "Canary7f3q dentist", "starts": "2026-11-27T10:00:00Z", "ends": "2026-11-27T11:00:00Z",
        "notes": "Canary7f3q notes"}, s["ben_cookie"])
    check("Ben's event", a.status == 201, a.text[:200])
    for device in ("Python", "iPhone"):
        a = api("POST", f"/people/{s['amy']}/calendar-passwords", {"device": device}, s["amy_cookie"])
        check(f"Amy's app password for {device}", a.status == 201, a.text[:120])
        s[f"login_{device}"], s[f"secret_{device}"], s[f"pw_{device}"] = a.json["login"], a.json["secret"], a.json["id"]
    a = api("POST", f"/people/{s['amy']}/calendar-passwords", {"device": "x"}, s["ben_cookie"])
    check("nobody makes one for another, Ben for Amy", a.status == 403, str(a.status))
    save(s)


def feeds():
    s = load()
    a = api("POST", f"/calendars/{s['family']}/events", {
        "title": "Swimming", "starts": "2026-11-28T17:00:00Z", "ends": "2026-11-28T18:00:00Z"}, s["amy_cookie"])
    ev = a.json["id"]
    a = api("POST", f"/calendars/{s['family']}/feed", {"level": "titles"}, s["amy_cookie"], {"host": f"{PREFIX}-core:8080"})
    check("a feed is made", a.status == 201 and "/feed/" in a.json.get("url", ""), a.text[:200])
    url = a.json["url"]
    f = http("GET", url)
    tag = f.headers.get("ETag") or f.headers.get("etag")
    check("the feed is read without signing in", f.status == 200 and "SUMMARY:Swimming" in f.text, str(f.status))
    check("it names itself", "NAME:Family" in f.text and "REFRESH-INTERVAL;VALUE=DURATION:PT1H" in f.text and "COLOR:" in f.text)
    check("a strong ETag", bool(tag) and tag.startswith('"'), str(tag))
    f2 = http("GET", url, headers={"if-none-match": tag})
    check("304 while nothing changed", f2.status == 304, str(f2.status))
    api("PATCH", f"/calendars/{s['family']}/events/{ev}", {"title": "Swimming lesson"}, s["amy_cookie"])
    f3 = http("GET", url, headers={"if-none-match": tag})
    check("a change gives the file again", f3.status == 200 and "Swimming lesson" in f3.text, str(f3.status))
    bad = url.rsplit("/", 1)[0] + "/" + "a" * 26 + ".ics"
    check("a wrong secret is 404", http("GET", bad).status == 404)
    api("DELETE", f"/calendars/{s['family']}/events/{ev}", None, s["amy_cookie"])
    p = api("GET", f"/people/{s['amy']}/calendar-passwords/{s['pw_iPhone']}/profile.mobileconfig", None,
            s["amy_cookie"], {"host": f"{PREFIX}-core:8080"})
    check("a configuration profile", p.status == 200 and "com.apple.caldav.account" in p.text, str(p.status))
    check("the profile has the login and no password",
          s["login_iPhone"] in p.text and s["secret_iPhone"] not in p.text and "CalDAVPassword" not in p.text)
    save(s)


def move_prepare():
    s = load()
    a = api("GET", "/devices/d_school", None, s["amy_cookie"])
    check("the old calendar device of the online module", a.status == 200 and a.json["module"] == "online",
          a.text[:200])
    rule = {
        "format": 1, "type": "rule", "id": "school_starts", "name": "School starts", "enabled": True,
        "when": [{"id": "start", "kind": "calendar", "moment": "starts", "calendars": ["d_school"]}],
        "then": [{"id": "tell", "do": "notify", "to": [s["amy"]], "message": [{"text": "School"}]}],
    }
    a = api("POST", "/automation/rules", rule, s["amy_cookie"])
    check("a rule that names it", a.status == 201, a.text[:300])
    a = api("PUT", f"/people/{s['amy']}/screen", {"format": 2, "favourites": ["d_school"]}, s["amy_cookie"])
    check("a card that names it", a.status == 200, a.text[:300])
    a = api("GET", "/devices", None, s["amy_cookie"])
    s["devices_before"] = sorted(d["id"] for d in a.json)
    save(s)


def move_check():
    s = load()

    def moved():
        a = api("GET", "/devices/d_school", None, s["amy_cookie"])
        return a.json if a.status == 200 and a.json.get("module") == "calsync" else None

    d = wait("the device moved to calsync", moved, 90)
    if not d:
        return
    check("the same id, now calsync's", d["id"] == "d_school" and d["module"] == "calsync", d["module"])
    check("its name stays", d.get("name") == "School", str(d.get("name")))
    a = api("GET", "/automation/rules/school_starts", None, s["amy_cookie"])
    check("its rule stays and names it", a.status == 200 and "d_school" in a.text, a.text[:200])
    a = api("GET", f"/people/{s['amy']}/screen", None, s["amy_cookie"])
    check("its card stays", a.status == 200 and "d_school" in a.text, a.text[:200])
    a = api("GET", "/devices", None, s["amy_cookie"])
    now = sorted(x["id"] for x in a.json)
    check("no device more or less", now == s["devices_before"], f"{len(now)} vs {len(s['devices_before'])}")

    def read():
        a = api("GET", "/calendar/items?from=2026-11-24T01:00:00Z&to=2026-12-20T01:00:00Z&calendars=d_school",
                None, s["amy_cookie"])
        return a if a.status == 200 and "School concert" in a.text else None

    r = wait("its events come from the link, through calsync", read, 90)
    if r:
        check("an event of the link", "School concert" in r.text)
    a = api("GET", "/calendars/d_school", None, s["amy_cookie"])
    check("a link calendar", a.status == 200 and a.json.get("source") == "link", a.text[:200])
    check("its every from the online module", a.json.get("every") == 20, str(a.json.get("every")))
    save(s)


def move_again():
    s = load()
    a = api("GET", "/devices", None, s["amy_cookie"])
    now = sorted(x["id"] for x in a.json)
    check("nothing moved twice", now == s["devices_before"], f"{len(now)}")
    a = api("GET", "/devices/d_school", None, s["amy_cookie"])
    check("still calsync's", a.json.get("module") == "calsync")


def flow(cookie, answers):
    a = api("POST", "/modules/calsync/setup", {"flow": "link_calendar"}, cookie)
    if not check("Link a calendar starts", a.status == 200, a.text[:200]):
        return None
    fid = a.json["flow_id"]
    for ans in answers:
        a = api("POST", f"/setup/{fid}/step", {"input": ans}, cookie)
        for _ in range(60):
            if a.json and a.json.get("step", {}).get("kind") != "progress":
                break
            time.sleep(1)
            a = api("POST", f"/setup/{fid}/step", {"input": {}}, cookie)
    return a


def link_radicale(s, password):
    before = {c["id"] for c in api("GET", "/calendars", None, s["amy_cookie"]).json}
    a = flow(s["amy_cookie"], [{"choice": "caldav"},
                               {"url": RADICALE + "/", "user": "amy", "password": password},
                               {"choice": "all"}])
    check("Radicale linked", a is not None and a.json["step"]["kind"] == "done", a.text[:300] if a else "")

    def cals():
        now = [c for c in api("GET", "/calendars", None, s["amy_cookie"]).json
               if c["id"] not in before and c.get("source") == "caldav"]
        return now if len(now) >= 2 else None

    found = wait("its calendars", cals, 60) or []
    for c in found:
        api("PATCH", f"/calendars/{c['id']}", {"edit": True}, s["amy_cookie"])
    return sorted(found, key=lambda c: c["name"])


def copies():
    s = load()
    password = sys.argv[4]
    for name in ("copies-a", "copies-b"):
        rad("MKCALENDAR", f"/amy/{name}/", password=password)
    cals = link_radicale(s, password)
    # Radicale names a calendar by its path when it has no display name.
    by = {c["name"].rsplit("/", 1)[-1]: c["id"] for c in cals}
    s["rad"] = by
    a_id, b_id = by.get("copies-a"), by.get("copies-b")
    check("two Radicale calendars", bool(a_id and b_id), str(by))
    a = api("POST", f"/calendars/{s['family']}/events", {
        "title": "Piano", "starts": "2026-11-30T16:00:00Z", "ends": "2026-11-30T17:00:00Z",
        "also_in": [a_id, b_id]}, s["amy_cookie"])
    if not check("a Family event also in both", a.status == 201, a.text[:300]):
        save(s)
        return
    ev = a.json["id"]
    s["piano"] = ev

    def copied(cal, title):
        return lambda: [o for o in rad_objects(f"/amy/{cal}/", password) if f"SUMMARY:{title}" in unxml(o[1])] or None

    ca = wait("the copy in copies-a", copied("copies-a", "Piano"), 90)
    cb = wait("the copy in copies-b", copied("copies-b", "Piano"), 90)
    if not (ca and cb):
        save(s)
        return
    check("the copy carries the original's id", "X-HOMESM-EVENT" in unxml(ca[0][1]), unxml(ca[0][1])[:300])
    # A change made in one copy, in Radicale itself.
    href, body = ca[0]
    body = unxml(body).replace("SUMMARY:Piano", "SUMMARY:Piano lesson")
    r = rad("PUT", href.replace(RADICALE, ""), body.encode(), {"content-type": "text/calendar"}, password)
    check("the copy changed in Radicale", r.status in (201, 204), str(r.status))
    sync_now(s, a_id)

    def original():
        a = api("GET", f"/calendars/{s['family']}/events/{ev}", None, s["amy_cookie"])
        return a if a.json and a.json.get("title") == "Piano lesson" else None

    o = wait("the change reached the original", original, 120)
    if o:
        check("the original keeps its copies", sorted(o.json.get("also_in", [])) == sorted([a_id, b_id]),
              str(o.json.get("also_in")))
    wait("the change went on to the other copy", copied("copies-b", "Piano lesson"), 120)
    items = api("GET", "/calendar/items?from=2026-11-30T01:00:00Z&to=2026-12-01T01:00:00Z", None, s["amy_cookie"])
    shown = [i for i in items.json.get("items", []) if i.get("title", "").startswith("Piano")]
    check("shown once", len(shown) == 1, json.dumps(shown)[:300])
    if shown:
        check("with the calendars that hold it", set(shown[0].get("also_in", [])) >= {a_id, b_id} - {shown[0]["calendar"]},
              str(shown[0].get("also_in")))
    act = api("GET", "/history/activity?limit=300", None, s["amy_cookie"])
    entries = (act.json or {}).get("entries", [])
    check("the activity log is read", act.status == 200 and bool(entries), str(act.status))
    added = [x for x in entries if x.get("what") == "event" and x.get("value") == "added"
             and x.get("device") in (a_id, b_id)]
    check("no added from a copy", not added, json.dumps(added)[:300])
    added_orig = [x for x in entries if x.get("what") == "event" and x.get("value") == "added"
                  and x.get("device") == s["family"] and (x.get("data") or {}).get("event") == ev]
    check("the original's added once, when it was made", len(added_orig) == 1, str(len(added_orig)))
    changed = [x for x in entries if x.get("what") == "event" and x.get("value") == "changed"
               and x.get("device") == s["family"] and (x.get("data") or {}).get("event") == ev]
    check("the change in the copy is the original's changed", bool(changed),
          json.dumps([(c.get("data") or {}).get("changed") for c in changed]))
    save(s)


SWIM = (
    "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//other//x//EN\r\nBEGIN:VEVENT\r\nUID:swim-1@other\r\n"
    "DTSTAMP:20261120T090000Z\r\nDTSTART:20261203T170000Z\r\nDTEND:20261203T180000Z\r\nSUMMARY:Swim training\r\n"
    "X-OTHER-PROGRAM:keep me\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
)


def marks():
    s = load()
    password = sys.argv[4]
    a_id = s["rad"]["copies-a"]
    r = rad("PUT", "/amy/copies-a/swim-1.ics", SWIM.encode(), {"content-type": "text/calendar"}, password)
    check("an event put into Radicale", r.status in (201, 204), str(r.status))
    before = rad("GET", "/amy/copies-a/swim-1.ics", password=password)
    sync_now(s, a_id)
    q = f"/calendar/items?from=2026-12-03T01:00:00Z&to=2026-12-04T01:00:00Z&calendars={a_id}"

    def seen():
        a = api("GET", q, None, s["amy_cookie"])
        it = [i for i in (a.json or {}).get("items", []) if i.get("title") == "Swim training"]
        return it[0] if it else None

    it = wait("the Radicale event in HomeSM", seen, 120)
    if not it:
        return
    a = api("POST", "/lists", {"name": "Swim bag", "kind": "todo"}, s["amy_cookie"])
    check("a list for it", a.status == 201, a.text[:200])
    lst = a.json["id"]
    a = api("PATCH", f"/calendars/{a_id}/events/{it['event']}", {"icon": "\U0001F3CA", "star": True, "lists": [lst]},
            s["amy_cookie"])
    check("icon, star and list set on the synced event", a.status == 200, a.text[:300])
    a = api("GET", q, None, s["amy_cookie"])
    mine = [i for i in (a.json or {}).get("items", []) if i.get("title") == "Swim training"]
    check("Amy sees them", bool(mine) and mine[0].get("icon") == "\U0001F3CA" and mine[0].get("star") is True
          and mine[0].get("lists") == [lst], json.dumps(mine)[:300])
    a = api("GET", q, None, s["ben_cookie"])
    his = (a.json or {}).get("items", [])
    check("Ben, who sees Amy's calendar busy, sees none of them",
          a.status == 200 and all(i.get("detail") == "busy" and "icon" not in i and not i.get("star") and not i.get("lists")
                                  for i in his) and lst not in a.text, a.text[:300])
    time.sleep(3)
    after = rad("GET", "/amy/copies-a/swim-1.ics", password=password)
    check("nothing of them written into Radicale: its object as it was", after.body == before.body,
          after.text[:400])
    save(s)


def dst_reminder():
    s = load()
    zone = api("GET", "/system", None, s["amy_cookie"])
    check("the home's zone", (zone.json or {}).get("time_zone") == "Europe/London", zone.text[:200])
    now = api("GET", "/health")
    check("the core's clock runs on 27 March 2027", "27 Mar 2027" in (now.headers.get("Date") or now.headers.get("date") or ""),
          str(now.headers.get("Date") or now.headers.get("date")))
    a = api("POST", f"/calendars/{s['family']}/events", {
        "title": "Grandma's birthday", "all_day": True, "starts": "2027-03-29", "ends": "2027-03-29",
        "reminders": [1740]}, s["amy_cookie"])
    check("an event of whole days on Monday 29 March with 2 days before at 19:00", a.status == 201, a.text[:300])
    rule = {
        "format": 1, "type": "rule", "id": "birthday_reminder", "name": "Birthday reminder", "enabled": True,
        "when": [{"id": "r", "kind": "calendar", "moment": "reminder", "calendars": [s["family"]]}],
        "then": [{"id": "tell", "do": "notify", "to": [s["amy"]], "message": [{"text": "reminder"}]}],
    }
    m = api("POST", "/automation/moments", {"document": rule, "days": 3}, s["amy_cookie"])
    ats = [x["at"] for x in (m.json or {}).get("moments", [])]
    check("the rule preview's moment: Saturday 19:00 in London, 18:00 UTC",
          m.status == 200 and any(x.startswith("2027-03-27T18:00:00") for x in ats), m.text[:300])

    def came():
        n = api("GET", "/notifications", None, s["amy_cookie"])
        got = [x for x in (n.json or []) if "Grandma" in x.get("message", "")]
        return got[0] if got else None

    n = wait("the reminder comes", came, 330)
    if n:
        at = n["at"].replace("Z", "+00:00")
        from datetime import datetime
        off = (datetime.fromisoformat(at) - datetime.fromisoformat("2027-03-27T19:00:00+00:00")).total_seconds()
        check("it came at Saturday 19:00 of the home's day (18:00 UTC, within a minute), not an hour early",
              abs(off) < 60, n["at"])
    save(s)


MEETING = (
    "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//other//x//EN\r\nBEGIN:VEVENT\r\nUID:meeting-1@other\r\n"
    "DTSTAMP:20261120T090000Z\r\nDTSTART:20261201T100000Z\r\nDTEND:20261201T110000Z\r\nSUMMARY:Board meeting\r\n"
    "ORGANIZER:mailto:boss@example.org\r\nATTENDEE;PARTSTAT=ACCEPTED:mailto:amy@example.org\r\n"
    "X-OTHER-PROGRAM:keep me\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
)


def meeting():
    s = load()
    password = sys.argv[4]
    a_id = s["rad"]["copies-a"]
    r = rad("PUT", "/amy/copies-a/meeting-1.ics", MEETING.encode(), {"content-type": "text/calendar"}, password)
    check("a meeting put into Radicale", r.status in (201, 204), str(r.status))
    before = rad("GET", "/amy/copies-a/meeting-1.ics", password=password)
    sync_now(s, a_id)

    def seen():
        a = api("GET", f"/calendar/items?from=2026-12-01T01:00:00Z&to=2026-12-02T01:00:00Z&calendars={a_id}",
                None, s["amy_cookie"])
        it = [i for i in (a.json or {}).get("items", []) if i.get("title") == "Board meeting"]
        return it or None

    it = wait("the meeting is read", seen, 120)
    if not it:
        return
    check("a meeting, nothing to do with it", it[0].get("meeting") is True and it[0].get("can") == [], json.dumps(it[0]))
    a = api("PATCH", f"/calendars/{a_id}/events/{it[0]['event']}", {"title": "Mine now"}, s["amy_cookie"])
    check("a change is refused as a meeting", a.status == 409 and a.json["error"]["code"] == "meeting", a.text[:200])
    a = api("DELETE", f"/calendars/{a_id}/events/{it[0]['event']}", None, s["amy_cookie"])
    check("a removal too", a.status == 409, a.text[:200])
    time.sleep(3)
    after = rad("GET", "/amy/copies-a/meeting-1.ics", password=password)
    check("the meeting is byte for byte as it was", after.body == before.body
          and (after.headers.get("ETag") == before.headers.get("ETag")), after.headers.get("ETag"))


def sync_now(s, cal):
    """Sync now, once the minute since the last one has passed."""
    for _ in range(3):
        a = api("POST", f"/calendars/{cal}/sync", None, s["amy_cookie"])
        if a.status != 429:
            return check("Sync now", a.status == 204, a.text[:200])
        time.sleep(((a.json or {}).get("error", {}).get("retry_after_s") or 30) + 1)
    return check("Sync now", False, "429 three times")


def stored(s, a):
    """The operation a synced write answered ends `stored`."""
    op = (a.json or {}).get("id")

    def done():
        o = api("GET", f"/operations/{op}", None, s["amy_cookie"])
        return o.json if o.json and o.json.get("state") not in ("queued", "running") else None

    o = wait("its operation ends", done, 30)
    check("its operation ends stored", bool(o) and o.get("state") == "stored", json.dumps(o)[:200])


def merge_write():
    s = load()
    a_id = s["rad"]["copies-a"]
    password = sys.argv[4]
    r = rad("PUT", "/amy/copies-a/clash-1.ics", (
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//other//x//EN\r\nBEGIN:VEVENT\r\nUID:clash-1@other\r\n"
        "DTSTAMP:20261120T090000Z\r\nDTSTART:20261202T100000Z\r\nDTEND:20261202T110000Z\r\nSUMMARY:Gym\r\n"
        "LOCATION:Hall A\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n").encode(), {"content-type": "text/calendar"}, password)
    check("an event in Radicale", r.status in (201, 204), str(r.status))
    sync_now(s, a_id)

    def seen():
        a = api("GET", f"/calendar/items?from=2026-12-02T01:00:00Z&to=2026-12-03T01:00:00Z&calendars={a_id}",
                None, s["amy_cookie"])
        it = [i for i in (a.json or {}).get("items", []) if i.get("title") == "Gym"]
        return it or None

    it = wait("it is read", seen, 120)
    if it:
        s["gym"] = it[0]["event"]
        save(s)


def merge_change():
    """Radicale is paused: HomeSM's change waits in the outbox."""
    s = load()
    a_id = s["rad"]["copies-a"]
    a = api("PATCH", f"/calendars/{a_id}/events/{s['gym']}", {"place": "Hall B"}, s["amy_cookie"])
    check("HomeSM's change is accepted", a.status == 202, a.text[:200])
    stored(s, a)


def merge_clash():
    """Radicale is back: the same field changed there before the write goes out."""
    s = load()
    password = sys.argv[4]
    cur = rad("GET", "/amy/copies-a/clash-1.ics", password=password)
    body = cur.text.replace("LOCATION:Hall A", "LOCATION:Hall C")
    r = rad("PUT", "/amy/copies-a/clash-1.ics", body.encode(), {"content-type": "text/calendar"}, password)
    check("the account's own change", r.status in (201, 204), str(r.status))


def merge_check():
    s = load()
    a_id = s["rad"]["copies-a"]
    password = sys.argv[4]

    def other():
        a = api("GET", f"/calendars/{a_id}/events/{s['gym']}", None, s["amy_cookie"])
        return a if a.json and a.json.get("other") else None

    o = wait("the clash keeps HomeSM's version as the other one", other, 200)
    if not o:
        return
    check("the account's version won", o.json.get("place") == "Hall C", str(o.json.get("place")))
    check("HomeSM's is the other version", o.json["other"].get("place") == "Hall B", json.dumps(o.json["other"]))
    a = api("POST", f"/calendars/{a_id}/events/{s['gym']}/restore", None, s["amy_cookie"])
    check("the restore is accepted", a.status == 202, a.text[:200])

    def restored():
        r = rad("GET", "/amy/copies-a/clash-1.ics", password=password)
        return r if "LOCATION:Hall B" in r.text else None

    wait("the other version is written back to Radicale", restored, 200)


def outbox_write():
    s = load()
    a_id = s["rad"]["copies-a"]
    a = api("POST", f"/calendars/{a_id}/events", {
        "title": "Outbox test", "starts": "2026-12-03T10:00:00Z", "ends": "2026-12-03T11:00:00Z"}, s["amy_cookie"])
    check("a new event is accepted while Radicale is cut off", a.status == 202, a.text[:200])
    stored(s, a)


def outbox_check():
    password = sys.argv[4]

    def there():
        objs = [o for o in rad_objects("/amy/copies-a/", password) if "SUMMARY:Outbox test" in unxml(o[1])]
        return objs or None

    objs = wait("the stored change reached Radicale after calsync was killed", there, 240)
    if objs:
        time.sleep(70)
        objs = [o for o in rad_objects("/amy/copies-a/", password) if "SUMMARY:Outbox test" in unxml(o[1])]
        check("exactly once", len(objs) == 1, str(len(objs)))


def split():
    """'This and following' through the API on a series in Radicale: the old
    series ends before the split with what HomeSM does not map kept, the
    rest is a series of its own with its override and the date it leaves
    out; an occurrence named in another form is refused before calsync sees
    it; a range reaching past calsync's window shows what lies inside it;
    yesterday's early event is in yesterday's items (the index starts at the
    home's midnight)."""
    import datetime as dt
    s = load()
    password = sys.argv[4]
    a_id = s["rad"]["copies-a"]
    now = int(time.time())
    hour, week = 3600, 7 * 86400
    t0 = (now // hour + 26) * hour

    def utc(t):
        return time.strftime("%Y%m%dT%H%M%SZ", time.gmtime(t))

    def iso(t):
        return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(t))

    def ts(v):
        return int(dt.datetime.fromisoformat(v.replace("Z", "+00:00")).timestamp())

    def put(name, body):
        r = rad("PUT", f"/amy/copies-a/{name}", body.encode(), {"content-type": "text/calendar"}, password)
        check(f"{name} put into Radicale", r.status in (201, 204), str(r.status))

    put("choir-run.ics", (
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//other//x//EN\r\nBEGIN:VEVENT\r\nUID:choir-run@other\r\n"
        f"DTSTAMP:20261120T090000Z\r\nDTSTART:{utc(t0)}\r\nDTEND:{utc(t0 + hour)}\r\nRRULE:FREQ=WEEKLY\r\n"
        f"EXDATE:{utc(t0 + 6 * week)}\r\nSUMMARY:Choir\r\nX-OTHER-PROGRAM:keep me\r\nEND:VEVENT\r\n"
        "BEGIN:VEVENT\r\nUID:choir-run@other\r\nDTSTAMP:20261120T090000Z\r\n"
        f"RECURRENCE-ID:{utc(t0 + 5 * week)}\r\nDTSTART:{utc(t0 + 5 * week + hour)}\r\n"
        f"DTEND:{utc(t0 + 5 * week + 3 * hour)}\r\nSUMMARY:Choir concert\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"))
    # The start of the home's today (Europe/London), as the core works it
    # out; the day before starts a day earlier.
    try:
        from zoneinfo import ZoneInfo
        today = dt.datetime.now(ZoneInfo("Europe/London")).replace(hour=0, minute=0, second=0, microsecond=0)
        midnight = int(today.timestamp())
    except Exception:
        off = 3600 if time.gmtime().tm_mon in (11, 12, 1, 2) else 7200
        midnight = (now + off) // 86400 * 86400 - off
    y0 = midnight - 86400
    single = ("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//other//x//EN\r\nBEGIN:VEVENT\r\nUID:{uid}\r\n"
              "DTSTAMP:20261120T090000Z\r\nDTSTART:{a}\r\nDTEND:{b}\r\nSUMMARY:{t}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n")
    put("early-run.ics", single.format(uid="early-run@other", a=utc(y0 + 300), b=utc(y0 + 600), t="Early bins"))
    put("old-run.ics", single.format(uid="old-run@other", a=utc(now - 20 * 86400), b=utc(now - 20 * 86400 + hour),
                                     t="Old visit"))
    sync_now(s, a_id)

    def items(f, t):
        a = api("GET", f"/calendar/items?from={iso(f)}&to={iso(t)}&calendars={a_id}", None, s["amy_cookie"])
        return (a.json or {}).get("items", [])

    def on(it, k):
        return [i.get("title") for i in it if (ts(i["starts"]) - t0) // week == k and ts(i["starts"]) >= t0]

    it = wait("the series is read", lambda: (lambda x: x if on(x, 5) == ["Choir concert"] else None)(
        items(t0 - hour, t0 + 8 * week)), 120)
    if not it:
        save(s)
        return
    check("its override and the date it leaves out", on(it, 6) == [], json.dumps(on(it, 6)))
    fifth = next(i for i in it if i.get("title") == "Choir" and ts(i["starts"]) == t0 + 4 * week)
    ev, occ = fifth["event"], fifth["occurrence"]
    a = api("PATCH", f"/calendars/{a_id}/events/{ev}?occurrence={urllib.parse.quote(occ)}&scope=following",
            {"title": "Choir, new hall"}, s["amy_cookie"])
    check("this and following is taken", a.status == 202, a.text[:200])
    stored(s, a)

    def rest():
        objs = rad_objects("/amy/copies-a/", password)
        new = [unxml(o[1]) for o in objs if "Choir\\, new hall" in unxml(o[1])]
        old = [unxml(o[1]) for o in objs if "UID:choir-run@other" in unxml(o[1])]
        return (old[0], new[0]) if new and old and "UNTIL=" in old[0] else None

    got = wait("Radicale holds the old series ended and the rest", rest, 120)
    if got:
        old, new = got
        check("the old series ends before the split", f"UNTIL={utc(t0 + 4 * week - 1)}" in old, old[:600])
        check("the old series keeps what HomeSM does not map", "X-OTHER-PROGRAM:keep me" in old, old[:600])
        check("its override moved to the rest", "Choir concert" not in old and "Choir concert" in new
              and f"RECURRENCE-ID:{utc(t0 + 5 * week)}" in new, new[:800])
        check("the date it leaves out moved too", f"EXDATE:{utc(t0 + 6 * week)}" in new, new[:800])
        check("the rest starts at the split", f"DTSTART:{utc(t0 + 4 * week)}" in new, new[:800])
    sync_now(s, a_id)

    def after():
        x = items(t0 - hour, t0 + 8 * week)
        return x if on(x, 4) == ["Choir, new hall"] and on(x, 5) == ["Choir concert"] else None

    it = wait("HomeSM shows the split", after, 120)
    if it:
        check("before the split as it was", on(it, 3) == ["Choir"], json.dumps(on(it, 3)))
        check("the date left out stays out", on(it, 6) == [], json.dumps(on(it, 6)))
        check("the rest goes on", on(it, 7) == ["Choir, new hall"], json.dumps(on(it, 7)))
    # An occurrence named in another form never reaches calsync.
    for bad in (f"{ev}~202%C3%A91234", f"{ev}~2026-12-01", "someone-else~20261201"):
        a = api("PATCH", f"/calendars/{a_id}/events/{ev}?occurrence={bad}&scope=this", {"title": "x"},
                s["amy_cookie"])
        check(f"occurrence {bad} refused", a.status == 422 and (a.json or {}).get("error", {}).get("field") == "occurrence",
              a.text[:200])
    # A range reaching past calsync's window (35 days back) shows what lies
    # inside it, not nothing.
    old_items = [i.get("title") for i in items(now - 60 * 86400, now)]
    check("a range past the window shows what lies inside", "Old visit" in old_items, json.dumps(old_items)[:300])
    # The index starts at the start of yesterday at home: an event that
    # ended early yesterday, more than a day ago, is in yesterday's items.
    y_items = [i.get("title") for i in items(y0, midnight)]
    check("yesterday's early event is in yesterday's items", "Early bins" in y_items, json.dumps(y_items)[:300])
    save(s)


def family():
    """The budget family: 5 people, 3 calendars kept in HomeSM with 200
    events each, 12 synced Radicale calendars (core.sh fills them) linked."""
    s = load()
    password = sys.argv[4]
    for n in range(3, 6):
        api("POST", "/people", {"name": f"Person {n}", "user": f"person{n}", "password": "a long enough password",
                                "rights": {"home": "control"}}, s["amy_cookie"])
    kept = [s["family"], s["ben_cal"]]
    a = api("POST", "/calendars", {"name": "Chores"}, s["amy_cookie"])
    kept.append(a.json["id"])
    n = 0
    for cal in kept:
        cookie = s["ben_cookie"] if cal == s["ben_cal"] else s["amy_cookie"]
        for k in range(200):
            day = 1 + k % 28
            hour = 6 + (k // 28) % 14
            a = api("POST", f"/calendars/{cal}/events", {
                "title": f"Event {k}", "starts": f"2026-12-{day:02d}T{hour:02d}:00:00Z",
                "ends": f"2026-12-{day:02d}T{hour:02d}:30:00Z", "notes": "x" * 80}, cookie)
            n += a.status == 201
    check("600 events kept in HomeSM", n >= 600 - 3, str(n))
    before = {c["id"] for c in api("GET", "/calendars", None, s["amy_cookie"]).json}
    a = flow(s["amy_cookie"], [{"choice": "caldav"},
                               {"url": RADICALE + "/", "user": "fam", "password": password},
                               {"choice": "all"}])
    check("the 12 synced calendars linked", a is not None and a.json["step"]["kind"] == "done",
          a.text[:300] if a else "")

    def all12():
        now = [c for c in api("GET", "/calendars", None, s["amy_cookie"]).json if c["id"] not in before]
        objs = sum(c.get("events", 0) for c in now)
        return (now, objs) if len(now) >= 12 and objs >= 2400 else None

    got = wait("12 synced calendars with 2,400 events", all12, 600)
    if got:
        check("12 synced calendars with their events", True, f"{len(got[0])} calendars, {got[1]} objects")


def changes():
    """A day's changes of events kept in HomeSM: 50 titles through the API."""
    s = load()
    a = api("GET", f"/calendar/items?from=2026-12-01T01:00:00Z&to=2026-12-29T01:00:00Z&calendars={s['family']}",
            None, s["amy_cookie"])
    seen = []
    for i in a.json.get("items", []):
        if i["event"] not in seen:
            seen.append(i["event"])
    n = 0
    for ev in seen[:50]:
        b = api("PATCH", f"/calendars/{s['family']}/events/{urllib.parse.quote(ev)}", {"title": f"Changed {ev[:6]}"},
                s["amy_cookie"])
        n += b.status == 200
    check("50 events kept in HomeSM changed", n == 50, str(n))


steps = {
    "setup": setup, "feeds": feeds, "move-prepare": move_prepare, "move-check": move_check,
    "move-again": move_again, "copies": copies, "meeting": meeting, "merge-write": merge_write,
    "merge-change": merge_change, "merge-clash": merge_clash, "merge-check": merge_check,
    "outbox-write": outbox_write, "outbox-check": outbox_check, "split": split, "family": family, "changes": changes,
    "marks": marks, "dst-reminder": dst_reminder,
}
steps[step]()
print(f"{step}: " + ("all held" if not fails else f"{len(fails)} failed"), flush=True)
sys.exit(1 if fails else 0)
