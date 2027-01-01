"""The IANA time zone database as the builder image has it, for the tools that
write tables from it (gen.py, countries.py): zone.tab's zones with their
countries, tzdata.zi's zones and links, and today's name of an older one.

tzdata.zi links some older names to a zone in another country that keeps the
same time (America/Coral_Harbour, in Canada, to America/Panama). renamed.json
has today's name for each of these; ui/scripts/zone-places.mjs reads it too."""
import json, os

ROOT = "/usr/share/zoneinfo"
# Countries whose zones are known, and not in the lists to choose from.
NOT_OFFERED = {"BY", "CU", "IR", "KP", "RU", "SY"}
version = "unknown"
country = {}
zones = set()
links = {}
with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "renamed.json"), encoding="utf-8") as f:
    renamed = json.load(f)
with open(os.path.join(ROOT, "zone.tab"), encoding="utf-8") as f:
    for line in f:
        if not line.startswith("#") and line.strip():
            cc, _, zone = line.rstrip("\n").split("\t")[:3]
            country[zone] = cc
with open(os.path.join(ROOT, "tzdata.zi"), encoding="utf-8") as f:
    for line in f:
        parts = line.split()
        if line.startswith("# version"):
            version = parts[2]
        elif parts and parts[0] == "Z":
            zones.add(parts[1])
        elif parts and parts[0] == "L":
            links[parts[2]] = parts[1]


def today(name):
    """The name in zone.tab a zone has today, or None for one of no country (Etc/GMT+1, CET)."""
    name, seen = renamed.get(name, name), set()
    while name not in country and name in links and name not in seen:
        seen.add(name)
        name = links[name]
    return name if name in country else None
