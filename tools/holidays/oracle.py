"""The other side of the comparison with python-holidays (oracle.sh): reads
the areas to ask from the file named first (written by oracle.mjs: each area
of ours with its country and python-holidays' subdivision, or none), asks
the pinned python-holidays for every year from 2000 to 2040, and writes
the dates it gives into the file named second:

    { "version": "0.112",
      "areas": { "<our area>": { "full": { "YYYY-MM-DD": "<its name>", ... }, "half": {...} } } }

"full" are the days of the category PUBLIC, with those of the group of people
asked for, "half" of HALF_DAY where the country has it. An area or a group
python-holidays does not have is left out. Only python-holidays' public interface is used.
"""
import json
import sys
from concurrent.futures import ProcessPoolExecutor

import holidays
from holidays.constants import HALF_DAY, PUBLIC

FIRST, LAST = 2000, 2040


def ask(a):
    cls = holidays.country_holidays(a["country"]).__class__
    categories = {str(c) for c in cls.supported_categories}
    if (a.get("people") and a["people"] not in categories) or (a.get("subdiv") and a["subdiv"] not in cls.subdivisions):
        return a["area"], None
    kw = {"years": range(FIRST, LAST + 1)}
    if a.get("subdiv"):
        kw["subdiv"] = a["subdiv"]

    def days(*of):
        got = holidays.country_holidays(a["country"], categories=of, **kw)
        return {d.isoformat(): n for d, n in sorted(got.items())}

    entry = {"full": days(PUBLIC, *([a["people"]] if a.get("people") else []))}
    if HALF_DAY in cls.supported_categories:
        entry["half"] = days(HALF_DAY)
    return a["area"], entry


if __name__ == "__main__":
    with open(sys.argv[1], encoding="utf-8") as f:
        asked = json.load(f)
    with ProcessPoolExecutor() as pool:
        areas = {k: v for k, v in pool.map(ask, asked, chunksize=8) if v}
    with open(sys.argv[2], "w", encoding="utf-8") as f:
        json.dump({"version": holidays.__version__, "areas": areas}, f)
    print(f"python-holidays {holidays.__version__}: {len(areas)} areas, {FIRST} to {LAST}")
