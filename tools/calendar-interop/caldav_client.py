"""HomeSM's CalDAV server, driven by a client that is not HomeSM's own: the
Python `caldav` library (python-caldav, Apache-2.0 / GPL), as a phone or a
desktop program would use it.

    python caldav_client.py <server root> <login> <password>

What it does, each step checked:
- discovery from the root: the principal, the calendar home, the calendars;
- an event saved, read back, found by its time;
- a sync token taken, the event changed, the change found by the token;
- the event removed, and the removal found by the token;
- a calendar served below `full` refuses a write.
Exits 0 when every step held, 1 otherwise, printing what it saw.
"""

import sys
from datetime import datetime, timedelta, timezone

import caldav
from caldav.lib import error

url, login, password = sys.argv[1:4]
fails = []


def check(what, ok, seen=""):
    print(("ok   " if ok else "FAIL ") + what + (f": {seen}" if seen else ""))
    if not ok:
        fails.append(what)


client = caldav.DAVClient(url=url, username=login, password=password)
principal = client.principal()
check("the principal", principal is not None, str(principal.url))
cals = principal.calendars()
names = sorted(c.get_display_name() for c in cals)
# HomeSM's own server also lists the home's holiday layers, read-only.
check("Family and Ben among the calendars", {"Ben", "Family"} <= set(names), str(names))
family = next(c for c in cals if c.get_display_name() == "Family")
ben = next(c for c in cals if c.get_display_name() == "Ben")

start = datetime(2026, 11, 26, 15, 0, tzinfo=timezone.utc)
ics = (
    "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//interop//python-caldav//EN\r\n"
    "BEGIN:VEVENT\r\nUID:py-dentist@interop\r\nDTSTAMP:20261124T080000Z\r\n"
    "DTSTART:20261126T150000Z\r\nDTEND:20261126T160000Z\r\nSUMMARY:Dentist\r\n"
    "X-HOMESM-ORIGIN:rule;id=made_up\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
)
saved = family.save_event(ics)
check("an event saved", saved is not None, str(saved.url))

found = family.search(start=start - timedelta(hours=1), end=start + timedelta(hours=3), event=True)
check("found by its time", len(found) == 1, str([f.url for f in found]))
data = found[0].data if found else ""
check("read back with its title", "SUMMARY:Dentist" in data)
check("the origin mark a client sent is not kept", "X-HOMESM-ORIGIN" not in data)

first = family.objects_by_sync_token(load_objects=False)
token = first.sync_token
check("a sync token", bool(token), str(token))

event = family.event_by_uid("py-dentist@interop")
event.data = event.data.replace("SUMMARY:Dentist", "SUMMARY:Dentist moved")
event.save()
changed = family.objects_by_sync_token(sync_token=token, load_objects=True)
titles = [o.data for o in changed]
check("the change found by the token", any("Dentist moved" in t for t in titles), str(len(titles)))
token = changed.sync_token

event = family.event_by_uid("py-dentist@interop")
event.delete()
gone = family.objects_by_sync_token(sync_token=token, load_objects=False)
check("the removal found by the token", len(list(gone)) >= 1, str([str(o.url) for o in gone]))
check("no event left", family.events() == [], str(family.events()))

try:
    ben.save_event(ics.replace("py-dentist", "py-ben"))
    check("a calendar served below full refuses a write", False, "it was written")
except (error.PutError, error.AuthorizationError, error.DAVError) as e:
    check("a calendar served below full refuses a write", True, type(e).__name__)

print("done:", "all held" if not fails else f"{len(fails)} failed")
sys.exit(1 if fails else 0)
