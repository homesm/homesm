# Holidays

A country's public holidays, its regions' and towns' own days, half days,
the days some staff have off, and its school holidays, as data: one file for
each country in [`holidays/`](../../holidays/), which anyone can correct with
a pull request. A tool compiles each file into the JSON the program reads,
defined in
[`holidays.schema.json`](../../contracts/schemas/holidays.schema.json), with
an example in
[`contracts/examples/holidays/`](../../contracts/examples/holidays/). The
program never reads the source file.

## What it covers

- **Public holidays** of 241 countries and territories for the initial
  release, a selection based on ISO 3166-1, with the regions and the groups of
  people their laws name. The files of 30, most of Europe and the United
  States, were written from the official lists. The others are
  [seeded](#seeded-files) from python-holidays, a library of holidays whose
  sources each file lists, and corrected as people find mistakes.
- **School holidays** of the 25 countries whose dates of the running school
  year are known: Andorra, Austria, Belgium, Bulgaria, Croatia, Czechia,
  Estonia, France, Germany, Hungary, Ireland, Italy, Latvia, Lithuania,
  Luxembourg, Mexico, the Netherlands, Poland, Portugal, Romania, Serbia,
  Slovakia, Slovenia, South Africa and Switzerland. A country whose dates end
  before the running school year has none, since a home would be told that
  there are no holidays.
- **What cannot be known yet** is left out or marked: a decree of a coming
  year is not in the data before it is published, and a day of a moon
  calendar in the years ahead is an estimate until its country announces it.

## Where the data lives

| Where | What |
|---|---|
| `holidays/<CC>.toml` | a country's public holidays, under Apache-2.0 |
| `holidays/school/<CC>.toml` | a country's school holidays, built from OpenHolidays, and after its last day from the country's official calendar, under `ODbL-1.0` ([the folder's page](../../holidays/school/README.md)); never mixed into the public holidays |
| `crates/homesm-holidays/data/<CC>.json`, `data/school/<CC>.json` | the same, compiled by `node tools/holidays/compile.mjs`; the crate's build packs them into the program |
| A home | what its program holds; only its choice of areas and kinds is its own |

Both are part of the program: there is nothing to install, and a correction
reaches a home with HomeSM's next version. Each compiled document says when
its data was last changed (`updated`) and which file it was made from
(`source`, the path and the file's SHA-256).

**No live service.** No home asks a holiday service anything, so no home
tells anyone its region.

## Areas

| Area | Example | What it is |
|---|---|---|
| a country, ISO 3166-1 | `GB` | its days hold in every area of it |
| a subdivision, ISO 3166-2 | `GB-SCT`, `GB-WLS`, `US-FL`, `DE-BY` | a nation, a state, a region |
| below ISO, the subdivision and the country's official code | `US-FL:12033`, `DE-BY:09761` | Escambia County, by its FIPS code; the city of Augsburg, by its official municipality key |
| a group that is not a place | `US-FL:state-offices`, `AT:protestant` | the staff of an employer, a school type, the people of a faith |

- **An area holds the days of the areas above it:** `US-FL:12033` has the
  county's own days, the state's and the country's.
- **The nearest area decides.** A day the country has may leave regions out
  (`except`): it does not hold there nor below, unless an area nearer still
  names it.
- **The weekend** is Saturday and Sunday unless the country or an area says
  otherwise (`weekend`): Friday and Saturday in Egypt, Friday in Djibouti,
  Saturday in Nepal, Friday and Saturday in Kelantan alone of Malaysia's
  states. An area without its own takes the one of the area above it.
- **Aliases** find an area by another code: HomeSM's older region codes
  (`BY`, `SCT`, `57`) and renamed ISO codes.
- **Validity.** An area may have a first and a last day (`since`, `until`);
  outside them its own days do not hold.
- **Days off by default.** An area may say which kinds count as days off in
  it when nobody set them; else the country's, else `public`. The Florida
  state offices count `government`, so a state employee's days off are the
  nine days of section 110.117.

## Kinds and days off

| Kind | What it is | Counts as a day off by default |
|---|---|---|
| `public` | a holiday by law | yes |
| `bank` | a bank holiday | where the country has no separate public list (the United Kingdom); else no |
| `government` | offices closed: federal, state or city staff (`who`) | where the area is that group |
| `school` | school holidays | no; for people the setting names |
| `optional` | off by contract or custom (Good Friday in Ireland) | no |
| `observance` | named, not off (Mother's Day) | no |
| `local` | a town's own day | as `public`, in that area |

A day of any kind with a `part` is a half day, free from that time (`from`)
or until it (`until`).

**The setting "kinds that count as days off"** is kept per home and per
person; when it is not set, the area's defaults hold. A day counts as a day
off when its kind is in the setting, it is not in a suspended period, and
for a `local` day when `public` is in the setting.

## The source file

`holidays/<CC>.toml`, in TOML 1.0. Every field is checked;
one the format does not know is refused.

```toml
format = 1
country = "GB"
updated = 2026-12-30
languages = ["en"]
days_off = ["public", "bank"]
observed = "next_workday"
observed_name = { en = "{name} (substitute day)" }
source = "https://www.gov.uk/bank-holidays"

[[area]]
id = "GB-SCT"
aliases = ["SCT"]
name = { en = "Scotland" }

[[day]]
id = "good_friday"
rule = "easter -2"
kind = "bank"
name = { en = "Good Friday" }

[[day]]
id = "spring"
rule = "last mon in may"
dates = { 2002 = "06-04", 2012 = "06-04", 2022 = "06-02" }
kind = "bank"
name = { en = "Spring bank holiday" }

[[day]]
id = "st_andrew"
rule = "11-30"
areas = ["GB-SCT"]
kind = "bank"
name = { en = "St Andrew’s Day" }
since = 2007-01-16
source = "https://www.legislation.gov.uk/asp/2007/2/enacted"

[[test]]
area = "GB-SCT"
year = 2027
off = ["01-01", "01-04", "03-26", "05-03", "05-31", "08-02", "11-30", "12-27", "12-28"]
source = "https://www.gov.uk/bank-holidays.json"
```

A place below a subdivision is an area like any other, here a county with a
day of its own:

```toml
[[area]]
id = "US-FL:12033"
name = { en = "Escambia County" }
source = "https://www.visitpensacola.com/mardigras"

[[day]]
id = "fl_shrove_tuesday"
rule = "easter -47"
kind = "observance"
areas = ["US-FL:12033"]
name = { en = "Shrove Tuesday (Mardi Gras)" }
```

### The file's own fields

| Field | What it holds |
|---|---|
| `format` | `1` |
| `country` | ISO 3166-1, the `<CC>` of the file's name |
| `updated` | the day the data was last changed; a change to the file moves it on |
| `languages` | the country's languages, the first the one a name falls back to last |
| `days_off` | the kinds that count as days off where no area says otherwise; `["public"]` when left out |
| `weekend` | the days of the week that are the weekend, one to three of `mon` to `sun`: `["fri", "sat"]`; Saturday and Sunday when left out |
| `source` | the source of every day that names none of its own |
| `notices` | notices the data's sources ask to be kept with it, such as python-holidays' MIT notice for the days taken from it |
| `observed` | how a day off on a weekend moves: a policy, or a list of `{ policy, since, until, name }` when the law changed |
| `observed_name` | the moved day's name, `{name}` standing for the day's own: `{ en = "{name} (substitute day)" }` |
| `transfer_name` | the name of a day off moved by a transfer |

### `[[area]]`

`id`, `aliases`, `name` (per language), `group` (true for a group that is
not a place), `since` and `until` (full dates), `days_off`, `weekend` and
`source`.
The country itself needs no entry; one may give it a name.

### `[[day]]`

| Field | What it holds |
|---|---|
| `id` | stable, lower-case letters, digits and underscores; once per file |
| `rule` | how its date is found (below) |
| `areas` | where it holds; the country when left out |
| `except` | areas below one of `areas` that do not have it |
| `kind` | from the table above |
| `who` | for `government`: `federal`, `state`, `city` |
| `part` | `{ from = "12:00" }` or `{ until = "12:00" }` for a half day |
| `name` | per language; English and the country's first language at least |
| `note` | a short text per language for the UI ("paid only if your contract says so") |
| `source` | an address; the file's `source` when left out |
| `since`, `until` | full dates: the day holds when its date is within them |
| `dates` | the date in a given year, which wins over the rule: `{ 2030 = "04-08" }`; `false` for none that year |
| `estimated` | the years whose date in `dates` is an estimate, not yet confirmed |
| `observed` | this day's own policy (`none` for a day that never moves) |

### Rules

A rule is a base and then, each after `;`, moves or a repeat:

| Base | Means | Example |
|---|---|---|
| `MM-DD` | a fixed date | `12-25` |
| `easter ±N` | days from Western Easter Sunday | `easter -2` |
| `orthodox ±N` | days from Orthodox Easter Sunday | `orthodox +49` |
| `<n> <weekday> in <month>` | the nth weekday of a month, `1st` to `5th` or `last` | `3rd mon in jan`, `last mon in may` |
| `<weekday> >= MM-DD` | the first such weekday on or after a date | `sat >= 10-31` |
| `<weekday> <= MM-DD` | the last such weekday on or before a date | `mon <= 05-24` |
| `<day id> ±N` | days from another day of the file, as it falls that year | `thanksgiving +1` |
| `table` | only the dates the day lists: a lunar or decreed day, each `confirmed` or `estimated` | `table` |

| After `;` | Means | Example |
|---|---|---|
| `if <weekdays> then ±N` | moves when it falls on one of the weekdays | `if sun then -1` |
| `if in easter A..B then ±N` | moves when it is within A to B days of Easter (`in orthodox` alike) | `if in easter -6..0 then -7` |
| `if easter ±N then ±M` | moves when it is that day of Easter | `if easter +1 then +7` |
| `if MM-DD then ±N` | moves when it falls on that date | `if 02-04 then -3` |
| `then next <weekday>`, `then previous <weekday>` | in place of `±N`: to the next or the previous such weekday, the day itself not counted | `if sat,sun then next mon` |
| `then none` | in place of `±N`: no day that year | `12-26; if tue,sat then none` |
| `every N years since YYYY` | only in the years N apart from that one | `every 5 years since 1945` |

Weekdays are `mon` to `sun`, months `jan` to `dec`. The moves are tried in
their order, each on the date as the ones before left it. A rule whose date
is not in its year that year (a fifth Monday that does not exist) gives no
day.

### Moves off a weekend

| Policy | Means |
|---|---|
| `none` | it stays where it falls |
| `next_workday` | a weekend day's to the next day that is neither weekend nor day off, in date order (the United Kingdom, Ireland) |
| `sat_fri_sun_mon` | Saturday's to the Friday before, Sunday's to the Monday after (the United States) |
| `sun_mon` | Sunday's to the Monday after |

The weekend here is the area's own.

A day of a kind that is a day off for someone (`public`, `bank`,
`government`, `local`) moves, unless it is suspended; an observance, an
optional day and a school day never move. The moved day is a day of its own, named by `observed_name`, of the
same kind, with the date it moved from.

### Transfers and suspended periods

```toml
[[transfer]]
off = 2026-01-02
work = 2026-01-10
source = "https://jogkodex.hu/jsz/2025_10_ngm_rendelet_5591314"

[[suspended]]
from = 2026-03-01
note = { en = "Holidays are working days until further notice.", de = "..." }
source = "https://example.org/law"
```

- **A transfer** makes a weekday a day off and a weekend day a workday, by
  decree (China, Hungary). Each side may stand alone.
- **A suspended period** keeps its days named but worked: they count as no
  day off and do not move. `kinds` limits it to some kinds; `areas` to some
  areas, the country when left out.

### School periods

A file of `holidays/school/` (`kind = "school_holidays"`, `licence = "ODbL-1.0"`)
holds `[[period]]` entries in place of days: `from` and `until` (full dates,
both counted), `areas` (a region, or a school type below it: `DE-MV:bbs`),
`kind = "school"`, `name` per language, `estimated` (true for an estimate
from a region's calendar of school weeks, where each school sets its own
holidays within it, until the school confirms it) and `source`. The file's
`ahead` is the last day its periods cover, those of OpenHolidays and those
of a ministry's calendar after them; estimated periods may go beyond it.

### Test vectors

`[[test]]` gives, for an area and a year, from the official source:

| Field | What it holds |
|---|---|
| `area`, `year`, `source` | which, and from where |
| `off` | every day off in the year, by the area's defaults, as `MM-DD`; a day that moved off a weekend counts on the day it moved to, as official lists print it |
| `half` | every half day, when there are any |
| `named` | every named day of any kind, when given |

The check fails when the engine gives other dates.

## The compiled document

What the program reads, one per country, defined in
[`holidays.schema.json`](../../contracts/schemas/holidays.schema.json).
It is the source file with every rule taken apart:

| Rule | Compiled |
|---|---|
| `12-25` | `{ "date": [12, 25] }` |
| `easter -2` | `{ "easter": -2 }` |
| `orthodox +49` | `{ "orthodox": 49 }` |
| `last mon in may` | `{ "nth": [5, 1, -1] }` |
| `sat >= 10-31` | `{ "on_or_after": [10, 31, 6] }` |
| `mon <= 05-24` | `{ "on_or_before": [5, 24, 1] }` |
| `thanksgiving +1` | `{ "after": "thanksgiving", "days": 1 }` |
| `table` | `{ "table": true }` |
| `if sun then -1` | `"moves": [{ "if": { "weekdays": [0] }, "then": { "days": -1 } }]` |
| `if in easter -6..0 then -7` | `{ "if": { "easter": [-6, 0] }, "then": { "days": -7 } }` |
| `if sat,sun then next mon` | `{ "if": { "weekdays": [6, 0] }, "then": { "next": 1 } }` |
| `if tue,sat then none` | `{ "if": { "weekdays": [2, 6] }, "then": { "none": true } }` |
| `every 5 years since 1945` | `"every": [5, 1945]` |

Weekdays are numbers, 0 Sunday to 6 Saturday, also in `weekend`. A day's `dates` become full
dates (`"2030": "2030-04-08"`, `null` for none); its `source` and an area's
become a place in the document's `sources`, which lists each address once.
`observed` is always a list. The test vectors are not in the document: the
tool writes them into `crates/homesm-holidays/tests/vectors/`, for the
crate's tests.

## How a home uses it

- **The setting** of a home, and of a person who has their own, is its
  `areas`, its `kinds` and `school`, whether the school holidays of its
  areas count and show (`GET /holidays/settings`). It is chosen in
  Settings › Calendar.
- **The home's areas.** A home has one holiday area and up to 4 more. Until
  an administrator chooses, it has one, the country of its time zone, and
  none where the time zone is no country's (`UTC`) or its country is not in
  the data. `PUT /holidays/settings/home` with `areas: []` means no
  holidays; without `areas` the home goes back to the country of its time
  zone.
- **Finding the area.** Where address search is on, the page offers one
  reverse look-up of the home's location; it runs only when the
  administrator confirms, and sends that location once to the address
  search (Photon), as a search would. The core matches the answer's state
  against the names of the country's subdivisions, and its county and town
  against the areas below that subdivision (DE-BY:09761 for the city of
  Augsburg, US-FL:12033 for Escambia County), and suggests the deepest area
  that matches; the look-up keeps nothing, and the page makes that area the
  one that counts for the home.
  It is limited with the address search, to one a second for the
  installation (`POST /holidays/settings/home/locate`).
- **School holidays** count and show where the setting has `school` true;
  it is false when left out. `GET /holidays` says under a country's `school`
  that there are some: when they were last changed (`updated`), their areas
  (`regions`) and the last day they cover (`ahead`). With `school` on, an
  area of the setting after its first may be one of those areas, such as a
  school type (DE-MV:bbs); a person's own setting holds one area, and such
  an area after it. A setting's school holidays are the periods of each of its
  areas and of the areas above it: the city of Augsburg (DE-BY:09761) takes Bavaria's, a
  school type its region's and its own. They are the day type
  `school_holiday`, and a day off for those whose kinds include `school`.
  On the calendar they are on the school layer: a school type the setting
  names (DE-MV:bbs, "Mecklenburg-Western Pomerania · Vocational Schools")
  holds every period, its region's too, and the region's layer ("Holidays ·
  Mecklenburg-Western Pomerania") the public days alone; a region the
  setting names with no school type of its own has them on a school layer
  of its own ("School holidays · Bavaria",
  `holidays:DE-BY:school_holidays`), so that its layer too holds the
  public days alone. An area of the data never has `_` in its code, so the
  school layer's name is never an area's. A calendar shows at most 10
  areas, the home's and the reader's own, so at most 20 layers with their
  school layers.
  After `ahead`, nothing is known but estimates, and the layer says so.
- **A person's own area,** such as the region they work in, and their own
  "kinds that count as days off" and `school`. Someone with an area of their
  own has their own setting's school holidays, those of that area, not the
  home's: on the calendar and in their day type.
- **The workday helper** takes the home's area unless one is set for it, and
  every day but that area's weekend unless its working days are set.
- **The day type `weekend`** is the weekend of the first area of the setting,
  the home's or the person's own.
- **The household's own days.** The workday helper's days taken off are the
  household's own days. They show on the holiday layer and can be exported
  in the source file's format, as `[[day]]` entries of `rule = "table"`.
- **Names** show in the reader's language, else in English, else in the
  country's languages in their order.
- **"Report a mistake"** opens a pre-filled issue in the person's own
  browser; the hub sends nothing by itself.
- **The holiday layer** on the calendar is a calendar of the source
  `holidays` per area, switched on or off like any other.
- **Only the home's countries are read:** the core unpacks and parses a
  country's data the first time it is asked for, and keeps it while the home
  has it in an area. The list of all countries and their areas is packed
  apart, so that showing it reads no country's days.
- **The country of a time zone** is the one the time zone database names
  first for it (`tools/tzdata/countries.py`); an older name of a zone has the
  country of today's (Europe/Kiev, Europe/Kyiv's; America/Coral_Harbour,
  America/Atikokan's: `tools/tzdata/renamed.json`).

## Checks

| Check | Where | What |
|---|---|---|
| The format and the vectors | `node tools/holidays/compile.mjs --check`, in `tools/check.sh` | every source file read, every rule parsed, every reference resolved, every vector computed and compared, every compiled document held to the schema, and the committed JSON being what the files give |
| The tool's own tests | `tools/holidays/holidays.test.mjs`, in `tools/check.sh` | the grammar, the format, the engine, and the countries that are not in the data |
| The same engine | the tests of the crate `homesm-holidays` | every vector of every country, every area's days from 1990 to 2100 and every area's school periods, the same as the tool's |
| The comparison with python-holidays | by hand, `sh tools/holidays/oracle.sh`, in an official Python image | a pinned python-holidays over every area for 2000 to 2040; every difference needs a line in `tools/holidays/allow.json` with a reason and a source |
| Official feeds | on GitHub, once a week ([`holiday-feeds.yml`](../../.github/workflows/holiday-feeds.yml)) | the built-in data against GOV.UK's `bank-holidays.json` and OPM's federal list, and the school holidays of Germany against the KMK's calendars of the 16 states (`.ics`, the general schools' dates: DE-MV:abs in Mecklenburg-Vorpommern), each difference failing the run but those its test names with their reasons; it tells the maintainers and posts nothing public |

The programs in `tools/holidays/` need Node.js 24 and the packages of
`tools/contracts` (`npm ci` there, once); the comparison and the seeding need
Docker too.

## Correcting a country's holidays

A wrong day, a missing one, a name in your language or a region's own day is
a change to one file, `holidays/<CC>.toml` (`GB.toml` for the United
Kingdom):

1. Change the file: a `[[day]]` with its `rule`, `kind`, `areas`, `name`
   (English and the country's first language at least) and a `source`, the
   official page that says so. A one-off day is `rule = "table"` with its
   date in `dates`: `dates = { 2026 = "06-15" }`.
2. Move `updated` on to the day you make the change: `updated = 2026-11-24`.
3. If you can, add a `[[test]]` with every day off of the year for the area,
   from the official list.
4. If the file's head says it was seeded, take that paragraph out.
5. Run `node tools/holidays/compile.mjs`, which checks the file and writes its
   JSON, and commit both.

Data from another dataset is copied only under a licence that allows passing
it on under Apache-2.0: names, translations and dated tables from
python-holidays (MIT) and names from Unicode CLDR (Unicode License v3), with
their notices in the file's `notices`; never anything from date-holidays (CC
BY-SA) or OpenHolidays (ODbL). Rules are written in this format, never copied
as code.

### Seeded files

`sh tools/holidays/seed.sh` reads what the python-holidays pinned in
`tools/holidays/requirements.txt` gives and writes it as rules, and as tables
of dates up to 2050 where no rule holds (the days of the moon calendars).
Regions and countries are named as in Unicode CLDR. Every name is in the
country's own languages and English. A seeded file says so in its head;
whoever corrects it takes that paragraph out, and the seeding leaves the
file alone from then on. To take in a newer python-holidays, move
the pin, run the seeding, then `node tools/holidays/compile.mjs`, then the
comparison, and read the difference.

### Refreshing the school holidays

Each autumn, when the ministries have published the new school year, and when
the weekly comparison finds a difference, a maintainer builds the files again:

```sh
for f in holidays/school/*.toml; do
  node tools/holidays/school.mjs "$(basename "$f" .toml)" --from 2026 --to 2032
done
node tools/holidays/compile.mjs
```

`--from` is the year the running school year began in, `--to` the last year
asked for. Nobody edits the files by hand.

- **After the API's last day** a country's official calendar goes on, read by
  hand from the ministry's own document into
  `tools/holidays/school-official.json`. Each period names its source. When
  the API has the periods, its own are used.
- **Where each school sets its own holidays** within its region's frame, the
  frame's periods are estimates (`estimated` in the same file names the
  region, and the periods that bind every school).
- **A new country** is the same command with its code, once its dates of the
  running school year are known.

## Limits

| What | At most |
|---|---|
| A compiled document | 1 MiB |
| Areas of a country | 2,000 |
| Days of a country | 5,000 |
| Areas of one day | 200 |
| Moves of one day | 8 |
| Explicit dates of one day | 300 |
| Transfers; suspended periods; periods | 1,000; 20; 5,000 |
| Sources of a country | 2,000 |
| Years the engine computes | 1900 to 2199 |
| A home's holiday areas | 1 and 4 more |
| The built-in data of a release, packed | 1 MiB |
