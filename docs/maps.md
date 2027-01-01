# Maps

HomeSM shows maps where a place matters: where the home is, picked with a pin
on a map instead of typed as latitude and longitude, or found by its address;
where the household and their things are now, with the circles of the
home's zones ([below](#people-and-places-on-the-map)); and where it rains
around the home, from a weather service's radar. The map is OpenStreetMap's,
drawn in the browser from vector tiles that the home's own machine fetches.

## Whose map

| | |
|---|---|
| The data | **OpenStreetMap**: the open map of the world its contributors keep. Every map credits "© OpenStreetMap contributors" |
| The tiles | **OpenFreeMap** by default: OpenStreetMap's data cut into vector tiles (the OpenMapTiles layout) and served free, without a key or a limit, commercial use allowed. Credited beside OpenStreetMap |
| The second source | **OpenStreetMap's own vector tiles** (`vector.openstreetmap.org`, the Shortbread layout), chosen in Settings › Home › Map when OpenFreeMap cannot be reached or stops |
| Addresses | **Photon** (`photon.komoot.io`), searched only when a person types an address and asks; Settings › Home › Map turns it off |

No map service needs an account or a key, and nothing about the home leaves
it but the tiles' coordinates and a typed address.

## Through the home's machine

The browser asks the core for tiles and addresses; the core alone talks to the
three hosts above and the rain radar's ([below](#rain-radar)), and for maps to
no other. So the browsers and phones of the home, and one away from home, never
reach a map service themselves: the service sees the home's machine, once for
every device of the home, with HomeSM's name in the `User-Agent` as
OpenStreetMap's tile policy asks.

| Route | What |
|---|---|
| `GET /maps/tiles/{source}/{z}/{x}/{y}` | a vector tile of the chosen source (the address names it, so a browser never keeps one source's tile for the other's; another source is a `conflict`), zoom 0 to 14, gzip-compressed (`application/vnd.mapbox-vector-tile`) |
| `GET /maps/search?q=` | up to 5 places for a typed address: a title and latitude and longitude |

Both answer a signed-in person, and anyone before the first run is finished, so
that the first run can show the map.

**The tile store.** Tiles are kept in `map-tiles/` in the data folder as the
service sends them, gzip-compressed: the core neither unpacks nor packs them
again (a tile that comes uncompressed is compressed once). At most 20 MiB are
kept: when a new tile would pass that, the tiles fetched longest ago are
dropped until 16 MiB remain. A tile of a town's streets is 30 to 60 KiB, one
of the world's view (zoom 2 to 4) up to 0.7 MiB: the home's area at street
level takes a few MiB, the world's view several more. A tile older than 30
days is fetched again when it is next shown, and kept as it was if the source
cannot be reached. Browsers keep tiles for 7 days (`Cache-Control: private,
max-age=604800`). At most 4 tiles are fetched at once, each at most 1 MiB as
it comes and 4 MiB unpacked (as its gzip trailer says), each in at most 10 s.

**Addresses.** One search a second for the whole installation; a second one
within the second is refused (`429`). A search answers within 5 s or fails
with the reason. Photon is asked for 10 places and the first 5 with different
titles are given, as a long street comes in several pieces. Results are not
kept.

## In the browser

The map is drawn by [Leaflet](https://leafletjs.com) and HomeSM's own
vector-tile reader and painter (`ui/src/map/`): Leaflet moves and zooms, the
painter draws each tile on a canvas from its layers, in the colours of the
light or dark theme. Places' names are in the page's language where the tile
has it, else their own; countries' names show from zoom 2 to 6 and states'
borders from zoom 6. Far out the countries' names come first; from zoom 5 the
cities' do, the weightiest first (the tile's rank, else the population), and
the countries' fill the room left. A tile carries the places just beyond its
edge, so a name across the edge is drawn by both tiles, each its part. Zooms
above 14 enlarge the zoom-14 tile. The mouse wheel scrolls the page until the
map is clicked, then zooms it. The map's code is loaded only by a page that
shows a map.

Without a pin the map opens on the time zone's own area: the zone's main
place from the IANA time zone database (`zone.tab`, with its links for the
old names browsers still offer, and `tools/tzdata/renamed.json` for those it
links to a zone in another country), at zoom 6, at zoom 5 for the zones of a
country larger than about 1.2 million km², at zoom 3 in Antarctica; the whole
world for a zone without a place. The table (`ui/src/map/zones.ts`, about
6 KB compressed, with the map's code) is written by
`ui/scripts/zone-places.mjs` from the build machine's database.

A map with people, places or a zone to show has them in view before it asks
for its first tile. A city's tile is up to half a megabyte, so none is fetched
for a view nobody sees. The page Map and the map card wait for the home's
zones and everyone's place first, for two seconds at most, and then open on
all of them.

| Where | What |
|---|---|
| The first run, Settings › Home, and Settings › Homes for a home's own place | an address search when it is on, above a map that opens on the time zone's own area; a tap or a click places the pin, a drag moves it, and a line under the map says where it is (four decimals, about ten metres); "Use this device's location" where the browser gives one (a secure page only, so not over the machine's plain address); "Remove the pin" leaves the place out; latitude and longitude behind "Type coordinates", open while they are wrong |
| The first run, once the place is set | "Show the weather here", on unless turned off: the home starts with the weather for its place (below) |
| Settings › Home › Map (administrators) | the source: OpenFreeMap or OpenStreetMap; address search on or off |
| An event's Where field and its sheet ([API](contracts/api.md#places-and-time-zones-in-events)) | addresses from the address search, after the third letter and only when it is on, below the home's zones and its places used before, with a line that says the typed words go to Photon through the home; in the sheet a small map with the place's pin and its zone's circle, loaded when the sheet opens, and "Open in maps": a `geo:` link on a phone, People › Map elsewhere (`/people/map?at=lat,lon&name=`, opened close in on a pin there); a place not on the map is searched only when a person presses "Find on the map" |

### In a demo

A demo fetches the map's tiles only from where `--demo-map` says
([running.md](running.md#what-a-demo-shows)): from OpenFreeMap, or from what hands
OpenFreeMap's tiles on from the demo's own machine, so that a public demo's
program itself reaches nothing outside it. The core fetches and keeps them as
for any home, so the service sees the demo's server and none of its visitors.
There is no address search and no rain radar either way.

Without `--demo-map` a demo fetches no tiles (`System.maps.drawn`). Its map
stands on a drawn ground (`ui/src/map/ground.ts`) in the map's own colours: calm hills, meadow and
wood, with no road and no name that would claim to be a place. The hills
belong to the place in the world, so moving and zooming keep the picture. The
people, the places and their circles are drawn over it as on any map, in the
city the visitor chose ([the visitor's city](development/ui.md#the-visitors-city)). The rain
radar's page says that a demo has no pictures.

## People and places on the map

People › Map (`/people/map`) shows, for everyone who signs in, what they may
see of where people and things are now ([API](contracts/api.md#zones-and-the-map),
[architecture.md, A56](architecture.md#the-main-decisions)):

| What | How it is drawn |
|---|---|
| The home's zones (the UI's "places": Work, School, Grandma) | circles with their names and icons above them, the home's own in the accent colour, the others dashed; for the people who live here |
| A person | their avatar at their latest place, from their own phone or a tracker or car of theirs, with a ring for how accurate it is when that is more than 25 m, faded once the place is older than 15 minutes; for those who see their presence, while they show on the map |
| A car, a tracker, a mower | its icon at its place; for those who see the device, unless it is a person's |

Beside the map on a wide screen, under it on a phone and a tablet: the people
with where they are in words ("At Work since 8:02", "Home since 17:42",
"2.3 km from home"), the things the same way, and for the signed-in person
"Share where I am from this phone" and "Show me on the map". The map first
takes in everything there is; the map button of a row flies to it, at zoom 14
or closer. Someone who may configure the home adds and changes places there:
a name, an icon, where (an address, a tap, a drag of the pin, this device's
place) and the size from four (100 m, 250 m, 1 km, 5 km; the home's 50 m to
500 m), the circle drawn as it changes; with More options, any size in
metres and the coordinates typed. A browser sends its place only on a
secure page (`https`, or the browser's own `localhost`), so over the
machine's plain local address the switch says why it cannot.

Places are never drawn as a trail: the core keeps the latest of each, in
memory. The map's code (`ui/src/map/PeopleMap.tsx`) and the page load only
when People › Map or a place's sheet is opened, with Leaflet and the
painter in their chunk; nothing of it is in the first load.

**On a home screen** the map card (`map`, `home/cards/map.tsx`) shows the same,
as whoever looks at it may see it. The map stays still: it takes in the
people, the things and the home by itself and moves only when one of them
leaves its view or it can come far closer; a zone far away does not widen it.
People at one place stand side by side (`map/beside.ts`), and a card too low
for both shows the people without the places' names. A tap opens the
page Map, but on a wall panel. Nobody on the map and no home place: a small
card that says so.

## The weather of a new home

With a place and "Show the weather here" on, the first run asks the core for
the weather (`POST /system/setup` with `weather`, its name in the person's
language). Once the home is set up, the core turns the online services module
on and adds a weather forecast from MET Norway for that place and the home's
time zone, in the first home, by the first administrator, as "Add a device"
would ([online services](modules/online.md)); the home screen's status row
shows the weather now, and its forecast is in the whole home: a service has
no room ([API](contracts/api.md#where-a-new-device-goes)). It runs after the first run's answer: a failure is logged and leaves the
home without the weather, to be added by hand. Not in safe mode.

## Rain radar

Where it rains around the home now and in the last two hours, as a coloured
layer over the map that plays as a short animation, so a person sees rain
coming; and, for rules, whether it rains at the home and how far the nearest
rain is. The pictures are a national weather service's own: the core fetches
them, keeps them a while and passes them on as they came, and the browser
draws them over the map. Nothing is decoded or drawn again on the home's
machine but the few pixels around the home a rain radar device reads.

### The sources

Each is a weather service's open data, free, without a key, its use in a
product allowed; its credit is on every map that shows it ("Source: …").

| Source | Its pictures | Every | Back | Licence and credit |
|---|---|---|---|---|
| **NOAA** (`noaa`), the US National Weather Service | NCEP's GeoServer (`opengeo.ncep.noaa.gov`), MRMS base reflectivity of the 48 states (`conus_bref_qcd`), Alaska, Hawaii, Puerto Rico and Guam, drawn for any area in Web Mercator; the newest about 3 minutes old | 2 min (one in each 5 shown) | 2 h | public domain (a work of the US government); "NOAA/NWS" is shown; nothing may suggest NOAA's endorsement ([terms](https://www.weather.gov/disclaimer)) |
| **GeoMet** (`geomet`), Environment and Climate Change Canada | MSC GeoMet's WMS (`geo.weather.gc.ca/geomet`), layer `RADAR_1KM_RRAI`: the rain of Canada's and the United States' radars at 1 km, drawn for any area in Web Mercator; the newest about 3 minutes old | 6 min | 3 h | ECCC's Data Servers End-use Licence, commercial use allowed: "Data Source: Environment and Climate Change Canada" ([licence](https://eccc-msc.github.io/open-data/licence/readme_en/)) |
| **DWD** (`dwd`), Deutscher Wetterdienst | its GeoServer's WMS (`maps.dwd.de/geoserver/dwd/wms`), layer `dwd:Niederschlagsradar`: the precipitation of the German radars at 1 km, drawn for any area in Web Mercator; beyond the radars' reach (about 150 km past Germany's borders) the picture is veiled grey with a magenta line; the newest 3 to 5 minutes after its time | 5 min | 4 days | CC BY 4.0: "Quelle: Deutscher Wetterdienst" / "Source: Deutscher Wetterdienst" ([terms](https://www.dwd.de/copyright)) |
| **ARSO** (`arso`), the Slovenian Environment Agency | INCA's analysis of the radars: the list of the last two hours (`vreme.arso.gov.si/api/1.0/inca_precip_data/`), each a transparent PNG of 800 × 600 over 44.67–47.42° N, 12.10–17.44° E in degrees of latitude and longitude, 13 to 45 KB; the newest 6 to 9 minutes after its time | 5 min | 2 h | public, its reuse allowed with the source named (the law on meteorology, ZDMHS, Art. 14): "Vir: ARSO" ([terms](https://meteo.arso.gov.si/met/en/about/)) |

### Which source a home has

Settings › Home › Map › Rain radar: **Automatic** (unless chosen), **Off**,
or, with more options, one of the sources for every home. Automatic takes,
for each home, the first area in this table that holds the home's place:

| Area | Source |
|---|---|
| Canada south of the 49th parallel: Ontario's south (42.6–45° N, 82.6–79° W), eastern Ontario and Quebec (45–49° N, 79–64° W), the Maritimes (43.3–49° N, 66.9–59.5° W), Victoria (48.2–49° N, 125–123.2° W) | GeoMet |
| The 48 states (24–49° N, 125–66.9° W), Alaska (51–72° N, 170–141° W, and its south-east to 130° W), Hawaii, Puerto Rico and Guam | NOAA |
| The rest of Canada: 41.6–84° N, 141–52° W | GeoMet |
| Slovenia and around it: 45.0–47.2° N, 12.4–17.1° E (Carinthia, Styria, Friuli, Zagreb) | ARSO |
| Germany and around it: 46.6–55.4° N, 5.4–15.4° E (with the edges of its neighbours and the Benelux) | DWD |

Either service covers both sides of the border between Canada and the United
States (NOAA's MRMS takes in Canada's radars, GeoMet the United States'), so a
home near it sees rain across it whichever it has.

**A place no source covers** (most of Europe beyond the
table) has no radar: the radar's card and
page say "There is no open rain radar for this place yet" and point to the
home's forecast where it has one, and no rain radar device can be added. A source chosen by hand for such a place shows what it
has, which may be nothing. A home without a place has no radar until it has
one.

**What the other countries offer**, and why they are not sources:

| Where | What there is | Why not |
|---|---|---|
| Europe, EUMETNET OPERA | the composite of about 165 radars as open data (CC BY 4.0): HDF5 or GeoTIFF every 5 to 15 minutes, 24 hours, 3800 × 4400 at 1 km in a Lambert projection, 1.9 to 4.4 MB a picture; not every country is in it | raw files only |
| Czechia, ČHMÚ | palette PNGs in Web Mercator every 5 minutes, 8 days (`opendata.chmi.cz`) | their licence is not written beside the data; DWD reaches Bohemia |
| Finland, FMI | a WMS (CC BY 4.0), 5 minutes, 7 days | FMI allows its WMS for evaluation only |
| Norway, Sweden, Finland: MET Norway | the Nordic composite through THREDDS (CC BY 4.0), one file a picture, 48 hours | no list of pictures and no stated limit for a product's many homes |
| The Netherlands, KNMI | an anonymous WMS (CC BY 4.0 data), with a nowcast | the service's terms are not written |
| Italy, the Civil Protection's Radar-DPC | tiles in Web Mercator, 5 minutes, 24 hours | CC BY-SA 4.0: shared alike |
| Sweden SMHI, Poland IMGW, Hungary, Croatia | pictures in their own projections, with a map, logo or legend in them, or "without any modification" | they would be drawn again |
| Denmark DMI, Ireland, the United Kingdom, France, Spain | HDF5 only, a key, an account, or a paid service | raw files or a key per home |
| Mexico, SMN | its viewer's pictures; no reproduction for gain | not allowed |
| Austria, GeoSphere Austria | open data (CC BY 4.0): one radar's volume scans (HDF5, 5.7 MB each) and INCA's nowcast as NetCDF on the Austrian grid; no pictures | raw files only; DWD reaches Vorarlberg, Tyrol and Salzburg, ARSO Carinthia and Styria; Vienna, Linz and the east have none |
| Switzerland, MeteoSwiss | open data (CC BY 4.0, "Source: MeteoSwiss"): the precipitation every 5 minutes as ODIM HDF5 on the Swiss grid (LV95, 710 × 640 at 1 km), 52 KB a picture, 14 days; no map service; nowcasts on request | raw files only; DWD's radar reaches the north |

The EU's high-value datasets (Implementing Regulation (EU) 2023/138) make
the radar of every member state open (CC BY 4.0 or CC0) since 9 June 2024,
but as HDF5 or BUFR, not pictures.

**Why no decoding on the home's machine.** Raw radar is numbers that the
core would have to unpack, project onto the map and colour: an OPERA picture
is 4.4 MB to fetch every 5 minutes (53 MB an hour) and 67 MB as numbers
(3800 × 4400 × 4 bytes), several times the core's whole memory;
a small country's is small (52 KB, 0.45 MB as numbers) but HDF5 needs the HDF5
library (C, several MB) or a young reader of our own, and a projection per
pixel from the country's own grid. A picture the service draws in Web Mercator costs
the core what a map tile costs: bytes passed on.

### Through the home's machine

| Route | What |
|---|---|
| `GET /maps/radar` | the home's radar: the setting, the source (its name, the link to its terms, how often it makes a picture), the area and its bounds, the pictures of the last two hours oldest first, and when the next is expected (`next`); without a source, why (`none`: `off`, `no_place`, `not_covered`) |
| `GET /maps/radar/{source}/{area}/{frame}` | one picture (`image/png`, `Cache-Control: private, max-age=10800`): the address names its source and area, so a browser never keeps one source's or one area's picture for another's; another source or area is a `conflict`, a time that is neither listed nor kept `not_found` |
| `POST /maps/radar/device` | adds the home's rain radar device ([below](#for-rules)) |

For a signed-in person. The **area** of a WMS source is the four tiles at
zoom 7 around the home's place (the four whose shared corner is nearest
it), one picture of 512 × 512: about 440 km across at 46° N, 360 km at 55° N,
the home at least a quarter of it from each edge. ARSO's area is its whole
picture. Leaflet stretches a picture over its bounds; drawn in Web Mercator,
a WMS picture fits exactly, and ARSO's, in degrees, is less than a pixel off
across Slovenia's 2.75° of latitude.

**The list of pictures** is the WMS layer's time dimension (its own
`GetCapabilities`, 8 to 40 KB) or ARSO's list (5 KB), read when the
newest picture known is past `next`, and at most once a minute; DWD's list
reaches 2 hours ahead with its nowcast, and only pictures up to its newest
analysis (`REFERENCE_TIME`) are listed. One picture is listed for each
5 minutes, the first of them, over the last two hours (24 at most): NOAA's
2-minute pictures are shown one in each 5 minutes, and a new reading lists
the same pictures as the last but the newest, so a browser keeps the
others.

**Pictures** are fetched when first asked for, by a browser or the rain
radar device, and kept in `map-radar/` in the data folder as they came: at
most 8 MiB, down to 6 MiB when full, the oldest first, and none older than
3 hours. An answer that is not a PNG is refused (DWD answers a time it does
not have with an XML error and status 200). Nothing is fetched while no one
looks and no rain radar device reads.

**What it costs the home's line**, measured for a home in Munich on DWD's
radar in light rain: with each new picture (every 5 minutes) the list, 40 KB
unpacked and 6.2 KB as it travels (gzip); the picture of the home's area, 7
to 9 KB; and the rain radar device's window, 0.1 to 0.6 KB. Each is a
request of its own over a new TLS connection, about 7.9 KB of handshake and
1.4 KB of headers. With the page open all the hour and a rain radar device,
that is about 0.5 MB an hour; the device alone about 0.3 MB (7 MB a day);
the page alone about 0.4 MB. Opening the radar with nothing kept fetches the
two hours' 24 pictures at once: about 0.4 MB on DWD in light rain, 0.9 MB on
ARSO with rain over most of Slovenia (37 KB a picture), NOAA's pictures with
rain are about 58 KB. A picture kept is not fetched again for 3 hours, for
any browser of the home.

### In the browser

The radar is drawn over the map with Leaflet: each picture an image layer
over its bounds, shown at once in place of the one before (no fading, which
would show two times as more rain), the next one loaded while one shows,
played oldest to newest at 2 pictures a second with a pause on the newest;
play and pause, a time line to drag to any picture, and the picture's time in
the person's format. A picture is loaded when it is first shown, so a view
that does not play fetches only the newest. The credit, "Source: Deutscher
Wetterdienst", is on the map with Leaflet's and OpenStreetMap's. The home's
own dot is drawn for those who may see its place (administrators,
`System.location`); a view without it is centred on the area, whose middle
half holds the home. The browser asks for the list again at `next`; nothing
polls. The radar's code loads only with a view that shows it.

| Where | What |
|---|---|
| The page Rain radar (`/radar`) | the radar's whole area, playing unless the person's system asks for less motion; the time line, where the pictures come from and how often, with the link to the source's terms; for someone who may configure the home, "Use in rules" (the rain radar device); for administrators, the way to the setting. Without a radar, why: off, no place, or no open radar for this place yet, with the home's forecast |
| The home screen's radar card (`radar`) | the newest picture over the map around the home, still (the map does not move under a finger), its time and the credit; play plays the two hours in the card, a tap anywhere else opens the page. Large unless chosen, wide or the whole width; without a radar, a small card that says why |
| A weather forecast's page | the radar under the forecast, around the home, when the home has one |
| People › Map (`/people/map`) | "Rain" puts the radar over the map of the household, the map stepping back to zoom 8 when it is closer, with play, pause and the time line under it; nothing of the radar is read before (`ui/src/map/radarLayer.ts` draws it on any Leaflet map) |
| The rain radar device's page | its values with their history, and the radar as on a forecast's page |

### For rules

**The rain radar device** (`rain_radar`,
[capabilities](contracts/capabilities.md#the-rain-radar)) is added with "Use
in rules" on the radar's page, one per home, in the whole home. With each new
picture of the home's source it reads the 25 km around the home's place and
sends whether it rains within 2 km (`rain`), how far the nearest rain is
(`distance`, whole kilometres, none when nothing is within 25 km) and when
the picture was taken (`frame`). For a WMS source it asks the service for a
picture of 64 × 64 pixels of the 50 × 50 km around the home (about 0.8 km a
pixel), which is read and not kept; for ARSO it reads the picture the map
shows. A pixel is rain when it is at least half opaque and coloured: grey,
white and black are not, nor DWD's magenta line where its radars' reach
ends, nor a picture's outermost 3 pixels. The PNG is read row by row as it
unpacks (`miniz_oxide`, which the core already uses for map tiles), so it
holds two rows and the unpacker's state (under 48 KiB), never the picture.

**"Coming within N minutes"** is the nearest rain's distance: showers move at
20 to 50 km/h, so "the nearest rain closer than 10 km" is rain within about
12 to 30 minutes, and a rule "when the nearest rain falls below 10 km,
close the awning" closes it ahead of the rain. The forecast's `hour_1`
precipitation ([online services](modules/online.md)) says the next hour's
amount where the home has no radar.

## Settings

`PATCH /system` with `maps`: `source` (`openfreemap`, `openstreetmap`) and
`search` (true or false); `GET /system` gives them. They are the
installation's, changed in its first home. Unset: OpenFreeMap, search on.

`maps.radar`: `auto`, `off`, or a source (`noaa`, `geomet`, `dwd`, `arso`) for
every home; the installation's, changed in its first home. Unset: `auto`.

## Limits

| Limit | Value |
|---|---|
| Tiles kept | 20 MiB, down to 16 MiB when full |
| A tile | 1 MiB as it comes, 4 MiB unpacked, 10 s to fetch |
| Tiles fetched at once | 4 |
| A tile kept before it is fetched again | 30 days |
| Address searches | 1 a second for the installation, 5 results, 5 s, a query of at most 200 characters |
| Radar pictures kept | 8 MiB, down to 6 MiB when full; none older than 3 hours |
| A radar picture | 2 MiB as it comes, 10 s to fetch; 2 fetched at once |
| A radar's list of pictures | 512 KiB, 10 s; read at most once a minute; 24 pictures, one for each 5 minutes of the last 2 hours |
| Rain radar devices | 1 a home; a 64 × 64 picture read per new picture |
