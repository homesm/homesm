# The online services module

The module `online` ("Online services") brings in services on the internet
that need no device: the weather from MET Norway, or from OpenWeatherMap with
the person's own key, a solar forecast from
Forecast.Solar, the grid's carbon intensity and its fossil-free and
renewable shares from Electricity Maps, electricity prices and the
renewable share of the load from Energy-Charts, radio stations from
radio-browser.info, a value from
a web address of the person's own, Claude, Anthropic's AI model, and
Gemini, Google's, each with the person's own API key, and a voice from
ElevenLabs that the core plays on the home's speakers. It is a role of the HomeSM
executable (`homesm module online`) and speaks the
[module protocol](../contracts/module-protocol.md). It offers `setup`,
`remove`, `calendar_handover` ([below](#calendars-handed-over)) and
`forecast` ([below](#the-weather-at-an-events-place)), and
twelve set-up flows: `weather` ("Add a weather forecast"),
`openweathermap` ("Add the weather from OpenWeatherMap"), `solar` ("Add a
solar forecast"), `carbon` ("Add the grid's carbon
intensity"), `prices` ("Add electricity prices"), `radio` ("Add a radio
station"), `radio_remove` ("Remove a radio station"), `web_value` ("Add
a value from the web"), `ai` ("Add Claude, an AI model"), `gemini` ("Add
Gemini, an AI model"), `voice` ("Add a voice from ElevenLabs") and
`mcp_server` ("Add an MCP server", [below](#mcp-servers-tools-for-an-ai-model)). Each service a
person adds is a device; the radio stations the home keeps are the parts of
one device, `radio` ([Internet radio](#internet-radio)). Like every module
it is off until someone turns it on, under "Add a device › An account or a
service", or until the first run adds the weather for the home's place
([maps](../maps.md#the-weather-of-a-new-home)): the core then turns it on and
answers the `weather` flow itself, with the name, the place and the home's
time zone.

What it reports comes from the internet, so a rule that uses one of its
devices is marked as needing the internet
([rules.md, "Where it runs, what it needs"](../contracts/rules.md#where-it-runs-what-it-needs)),
except a web value read from an address at home: a private, loopback or
link-local address, or a name only a home network knows (one label, or
ending `.local`, `.lan`, `.home`, `.home.arpa`, `.internal`). Its device
says `local: true` ([module protocol](../contracts/module-protocol.md)).
Every device of it is a service (`service: true`): it stands in no room, and
the core puts it in the whole home
([API](../contracts/api.md#where-a-new-device-goes)).

## The place and the time zone

The module protocol gives a module neither the home's location nor its time
zone: `hello` carries the core's version, its protocol versions and the
catalogue's, and `setup.start` the language. So each set-up flow asks for
the place, as latitude and longitude the way a map shows them
(`51.5169, -0.1342`; `51,5169 -0,1342` and `51.5169° N, 0.1342° W` are read
too), and the weather flows ask for the time zone their days begin in, offering the machine's own (`TZ`, `/etc/timezone` or the zone
`/etc/localtime` links to; UTC where none is found). A later flow offers the
place given before.

A place is kept and sent rounded to three decimals, about 100 m. The carbon
flow sends it once, rounded to two decimals (about a kilometre), to find the
grid's zone, and keeps only the zone.

## How it talks to the services

- **HTTPS** through the module kit's client (`homesm_modkit::https`), with
  rustls on `aws-lc-rs` and the machine's own root certificates
  ([dependencies](../development/dependencies.md)), HTTP/1.1, one
  connection per request, closed after the answer. Every request says
  `User-Agent: homesm/<version> +https://home-sm.com`, never anyone's own
  address, and `Accept-Encoding: gzip`; gzip answers are unpacked and their
  length and CRC checked. A redirect is followed (at most three) only to
  the services' hosts, or over HTTPS to another name under the first host's
  domain (a domain of two labels at least, its own name four letters at
  least, never an address), an address a person gave otherwise only to its
  own host, and never from HTTPS to HTTP.
- **An address a person gives** (a web value's address) may lead to any
  host. It is a secret: a web address may carry a key. Such a request is
  described by its host alone, in the log, in its errors and in the health, and is never sent to the
  core.
- **One request at a time,** from a task of its own, so that the core's
  requests are answered at once. The root certificates are read when
  requests are due and let go when none is waiting.
- **Nothing polls.** The module sleeps until the next moment something is
  due: an answer that expires, a full hour or a midnight at which a
  forecast's or the prices' parts move on, the next point of a solar
  estimate.
- **A failed request** (no connection, no answer within 30 s, an answer
  that cannot be read, an error from the server) is tried again after 1, 2,
  5, 10 and 30 minutes, then every hour; the module's health is `degraded`
  and says what went wrong and when it tries again.

### The weather: MET Norway

`GET https://api.met.no/weatherapi/locationforecast/2.0/compact?lat=51.517&lon=-0.134`:
Locationforecast 2.0, `compact`, about 40 KiB (3 KiB as gzip). MET's terms
are kept:

- **Asked again exactly when the answer expires:** at `Expires`, counted
  from the answer's own `Date`, so that a wrong clock on this machine does
  not matter. An expiry of more than six hours is taken as six; an answer
  that has expired already is asked for again after ten minutes; one
  without `Expires` after an hour. The next request carries
  `If-Modified-Since` with the last `Last-Modified`; `304 Not Modified`
  keeps the forecast and gives the new expiry. The expiry is kept in
  `cache.json`, so a restart does not ask again before it.
- **429** (too many requests): the module waits as long as `Retry-After`
  says, else an hour. **403**: six hours, and the health says MET refused.
  **203** (a deprecated version): logged once, and used.
- **Coordinates** have three decimals; MET refuses five or more.

The forecast's points are hourly for about two and a half days, then six
hours apart, to about nine days. The parts are worked out from them:

| Part | From |
|---|---|
| `now` | the point of the current full hour: its temperature, humidity, wind speed and direction (where the wind comes from, 0° north), air pressure at sea level and cloud cover; the weather and the precipitation of the hour after it |
| `hour_1` … `hour_12` | the point 1 to 12 hours after `now`: when it starts, the weather and precipitation of its hour, its temperature and wind speed |
| `today`, `tomorrow`, `day_2` … `day_6` | the points of that day, from midnight to midnight in the chosen time zone: the highest and lowest temperature, the precipitation (the hours' amounts, the six-hour amounts where the forecast steps by six), the strongest wind; the weather is MET's own summary of the twelve hours from about six in the morning, else the weightiest of the day's six-hour or hourly conditions (a storm outweighs rain, rain a clear sky) |

- **Today keeps the hours that have passed,** as they were last forecast,
  so its highest temperature and its precipitation are the whole day's
  from when the module first had a forecast that day.
- **The parts move on** at every full hour and at midnight in the chosen
  time zone, from the forecast already held: `hour_1` becomes the next
  hour, `tomorrow` becomes `today`. No request is made for that.
- **Daylight** is whether the sun is up at the place (its centre higher than
  0.833° below the horizon, from HomeSM's own sun function): now at this
  moment, an hour at its middle.

MET's symbols become the catalogue's conditions; `_day`, `_night` and
`_polartwilight` are left aside, as daylight says it:

| MET symbol | Condition |
|---|---|
| `clearsky` | `clear` |
| `fair` | `mostly_clear` |
| `partlycloudy` | `partly_cloudy` |
| `cloudy` | `cloudy` |
| `fog` | `fog` |
| `lightrain`, `lightrainshowers` | `light_rain` |
| `rain`, `rainshowers` | `rain` |
| `heavyrain`, `heavyrainshowers` | `heavy_rain` |
| every kind of sleet | `sleet` |
| `lightsnow`, `lightsnowshowers` | `light_snow` |
| `snow`, `snowshowers` | `snow` |
| `heavysnow`, `heavysnowshowers` | `heavy_snow` |
| anything `…andthunder` | `thunderstorm` |

MET's data is licensed CC BY 4.0: the device's maker is "MET Norway", its
description says the data is MET Norway's, and the device page shows
"Data: MET Norway".

### The weather at an event's place

When someone opens an event, the core asks for the weather at its place
over its time ([API](../contracts/api.md#the-weather-at-an-event)) with
`weather.forecast`
([module protocol](../contracts/module-protocol.md#the-weather-at-a-place)).
The module answers it from MET Norway alone, with the same
`locationforecast/2.0/compact` request and the same reading of it as the
home's forecast, and only while it has at least one weather forecast from
MET Norway, the home's choice of MET; otherwise it refuses it (-32601).
OpenWeatherMap is never asked for it: it would spend the person's own
quota.

- **What is sent:** a point rounded to two decimals, about a kilometre
  (`?lat=51.51&lon=-0.13`), only when someone opens an event, and never a
  title, a place's text or a person: the core sends the module nothing
  else.
- **The answer:** the forecast's steps that overlap the span asked (at most
  10 days), an hour where the next point is an hour on, else six hours,
  never past the next point; each with MET's weather and precipitation of
  that hour or those six hours, and the temperature and wind at its start,
  to one decimal; and the forecast's end (`until`).
- **Kept in memory only,** by point: the steps up to 10 days ahead and
  nothing else of MET's answer, with its expiry and `Last-Modified`, at most
  32 points, the one used longest ago let go first. While a point's answer
  holds (MET's `Expires`, from its `Date`, as for the home's forecast) a
  request is answered from it and nothing is sent to MET; after it, MET is
  asked with `If-Modified-Since`, and `304` keeps the steps. Nothing of it
  is written to `cache.json` or any other file, so that it wears no flash.
- **One queue:** these requests wait in the module's one queue of requests
  with the services' own, one at a time and at most 16 waiting; a point
  already being asked for is not asked twice, and at most 16 requests wait
  for MET's answers. A request not answered within 4 s, its turn in the
  queue included, fails with 1006, within the core's 5 s; a request whose
  turn comes later than that is not sent. MET's `429` holds these requests
  back as long as `Retry-After` says (else an hour), its `403` six hours.

### The weather: OpenWeatherMap

A second weather service, with the person's own API key from
openweathermap.org (My API keys), for those who prefer OpenWeather's
forecast or already pay for it. The device is the same weather device, with
the same parts and values as MET Norway's (`now`, `hour_1` to `hour_12`,
`today`, `tomorrow`, `day_2` to `day_6`): its answer is read into the same
forecast points, and the parts, the days and daylight are worked out from
them alike. The set-up asks for the place, the time zone, the key (a
password field; letters and digits, 16 to 64) and the plan:

- **One Call API 3.0** (`one_call`, the default):
  `GET https://api.openweathermap.org/data/3.0/onecall?lat=&lon=&units=metric&exclude=minutely,alerts&appid=<key>`,
  which OpenWeather's subscription "One Call by Call" opens (1,000 calls a
  day free, then charged per call to the person's account). Each of its 48
  hours is a point: its temperature, humidity, wind speed and direction,
  pressure at sea level, cloud cover, and the hour's weather and
  precipitation (rain and snow). Beyond them each of its days gives two
  points, at 06:00 with the day's lowest temperature and its weather, and
  at 15:00 with its highest, each with half of the day's precipitation, so
  that `day_2` to `day_6` have their lowest, highest, weather and
  precipitation as MET's do.
- **The free 5-day forecast** (`free`):
  `GET https://api.openweathermap.org/data/2.5/forecast?lat=&lon=&units=metric&appid=<key>`,
  a step every three hours for five days, which a free key gets. Each step
  becomes the three hours up to its time (its precipitation is that of the
  three hours before it), the temperature drawn from the step before to
  this one and a third of its precipitation in each hour. The first step is
  the next one ahead, so the hours from the current one up to it take its
  forecast; `now` is the forecast for the current hour, not a measurement.
- **Read every 30 minutes,** on an exact timer: 48 calls a day, within One
  Call's free 1,000 and far within the free plan's limits. Coordinates go
  with three decimals.
- **The key** is a secret: kept in `services.json` only, sent only to
  OpenWeather in the address (`appid`, as it asks), so the request is
  private and described by its host alone, never logged or shown.
- **Errors:** 401 (a key OpenWeather refuses, or one without the plan
  chosen) holds it off six hours, and the health says so with OpenWeather's
  own words and to add the forecast again with a key that has the plan; 429
  waits as `Retry-After` says, else an hour; any other answer is tried
  again as every failed request is.
- **Conditions:** OpenWeather's codes become the catalogue's: 2xx and 781
  `thunderstorm`; 3xx, 500 and 520 `light_rain`; 501, 521 and 531 `rain`;
  502 to 504 and 522 `heavy_rain`; 511 and 611 to 616 `sleet`; 600 and 620
  `light_snow`; 601 and 621 `snow`; 602 and 622 `heavy_snow`; the other
  7xx (mist, haze, fog, dust) `fog`; 800 `clear`; 801 `mostly_clear`; 802
  `partly_cloudy`; 803 and 804 `cloudy`.
- **Attribution:** the device's maker is "OpenWeather", and its description
  says "weather data provided by OpenWeather", as its terms ask.

### The solar forecast: Forecast.Solar

`GET https://api.forecast.solar/estimate/<lat>/<lon>/<tilt>/<azimuth>/<kWp>?time=utc`,
the public estimate without a key: what one set of panels is expected to
produce today and tomorrow, about 3 KiB. Forecast.Solar counts the azimuth
from south (−90 east, 90 west); the form asks for the compass direction the
panels face (180 south) and the module converts.

- **Once an hour** for each set of panels. Its forecasts change at most
  every 15 minutes, and it answers one address 12 times an hour without a
  key, so the module keeps at most four sets of panels. When an answer says
  no requests are left (`X-Ratelimit-Remaining: 0`), every set waits an
  hour.
- **429:** the module waits as `Retry-After` or `X-Ratelimit-Retry-At` says,
  else an hour. **400, 404, 422** (Forecast.Solar refuses the place or the
  panels): six hours, and the health gives Forecast.Solar's own words.
- **The values:** `now`'s power is the estimate's at its latest point (the
  points are an hour apart, with sunrise and sunset), nothing between
  sunset and sunrise. `today` has the day's energy, what is still to come
  (the day's energy less what the estimate counts up to its latest point),
  and the highest power and when; `tomorrow` its energy and the highest
  power and when. Days are the panels' local days, in the time zone
  Forecast.Solar names for the place. The values move on at each point of
  the estimate and at midnight.
- **Hour by hour:** `hour_1` … `hour_48` each have `starts` and the power
  expected in that hour, the mean of the estimate's points in it (an hour
  of daylight has one, the hours of sunrise and sunset also the point at
  the sun's rising or setting, which is 0 W). An hour of today or tomorrow
  without a point is night: 0 W. An hour after tomorrow, which the
  estimate does not reach, has no value. They move on at each full hour,
  so that a rule picks "the sunniest hours" the way it picks the cheapest
  ones ([electricity prices](#electricity-prices-energy-charts)).

### The grid's carbon intensity: Electricity Maps

`GET https://api.electricitymaps.com/v3/carbon-intensity/latest?zone=BE`
with the person's own API key in the header `auth-token` (free for personal
use from app.electricitymaps.com): grams of CO₂ equivalent per kilowatt-hour
of the grid's electricity now, counted over the life of the power plants.

- **Set-up** makes one request with the place (`?lat=51.52&lon=-0.13`),
  which tries the key and finds the zone. From then on only the zone and
  the key are kept, and the zone is asked for **once an hour**.
- **401, 403** (the key is refused): six hours, and the health says to
  remove the device and add it again with a valid key. **429**: as long as
  `Retry-After` says, else an hour. **400, 404** (no figures for the zone):
  six hours.
- **The fossil-free and renewable shares:**
  `GET https://api.electricitymaps.com/v3/power-breakdown/latest?zone=BE`
  with the same key and header, right after each intensity that comes
  (the set-up's, then once an hour), and at no other time: never while
  the intensity is refused, and not at a restart, which waits for the next
  intensity (about 2 KiB). Of its answer only two figures are read:
  `fossilFreePercentage`, the share of the electricity used in the zone
  that comes from renewables and nuclear, becomes `grid_mix`'s
  `fossil_free`, and `renewablePercentage` (biomass, geothermal, hydro,
  solar and wind) its `renewable`, on the part `main` beside the intensity,
  each to whole percent. A share the answer does not give (left out,
  `null`, not a number from 0 to 100) has no value (`unknown`), never 0.
  They are `fresh` while their answer is less than three hours old,
  `stale` after.
- **A key that does not include the power breakdown** (401 or 403 to it
  while the intensity works): the device keeps its intensity, the shares
  have no value, the breakdown is asked again only with the first
  intensity after six hours, and the health says "The carbon intensity
  (carbon_…): The key does not include the power breakdown (HTTP 403);
  asked again with the first intensity after 19:00 UTC." No breakdown for
  the zone (400, 404): the same, "Electricity Maps has no power breakdown
  for this zone". **429**: with the first intensity after `Retry-After`,
  else after an hour, the shares kept. Any other failure keeps the shares
  as they were and asks again with the next intensity, the health saying
  what went wrong. A key refused for the intensity itself leaves the one
  line about the key in the health. Nothing of this changes how the
  intensity is asked or kept. The six hours are not kept over a restart:
  after one, the next intensity asks the breakdown again, once.
- **The key** is kept only in `services.json`, readable only by the
  module's user, and sent only to Electricity Maps. It is never logged and
  never shown: a request is described by its address and its header names,
  and neither the health nor a set-up step contains it.

### Electricity prices: Energy-Charts

`GET https://api.energy-charts.info/v2/price?bzn=BE&start=1794268800&end=1794441600`:
the day-ahead market's prices for a bidding zone, from Energy-Charts, run by
the Fraunhofer Institute for Solar Energy Systems ISE, without a key; from
the current hour to two days on (unix seconds), which reaches the end of
tomorrow. The answer is Energy-Charts' v2 envelope: `unit` (`EUR / MWh`),
`timezone`, `resolution` and `interval_minutes`, and `data`, records of a
`timestamp` (the start of its period, with the zone's offset) and `values`
(`day_ahead_price`), about 7 KiB a day.

- **Only the zones whose data is licensed CC BY 4.0** (from the
  Bundesnetzagentur's SMARD.de) are offered: AT, BE, CH, CZ, DE-LU, DK1,
  DK2, FR, HU, IT-North, NL, NO2, PL, SE4 and SI. Energy-Charts publishes
  the others for private and internal use only. The device's description
  and the set-up say "Data: energy-charts.info, CC BY 4.0".
- **Quarter hours and hours:** since October 2025 the day-ahead market
  trades quarter hours. `now` follows them: its price moves at each quarter
  hour to that quarter's. An hour's price (`hour_1` …) is the mean of the
  quarters the answer has in it; a quarter without a value (`null`) is left
  out of it, and `now` gives the hour's mean for that quarter. A zone that
  still trades hours (one value an hour) gives the hour's price for each of
  its quarters.
- **The currency of the bill:** the set-up asks for it, the euro by
  default, or one of the 29 other currencies the European Central Bank
  publishes a reference rate for (AUD, BRL, CAD, CHF, CNY, CZK, DKK, GBP,
  HKD, HUF, IDR, ILS, INR, ISK, JPY, KRW, MXN, MYR, NOK, NZD, PHP, PLN, RON,
  SEK, SGD, THB, TRY, USD, ZAR), offered as "Danish krone (DKK)". For another
  currency it asks how the market's euros are converted: "Automatic
  (European Central Bank)", the default, or "A rate I type", what 1 euro is
  in that currency (above 0, at most 100,000).
- **What a kilowatt-hour costs the person:** (the market's price in EUR/MWh
  ÷ 1,000 × the rate + the surcharge) × (1 + VAT ÷ 100), in the bill's
  currency per kWh to four decimals (a hundredth of a cent), the rate 1 for
  euros. The surcharge is the person's own, in the bill's currency (network
  fees, levies, taxes, the supplier's margin; 0 for the market's price
  alone; at most 2 for euros, 10,000 for another currency), and so is VAT
  (0 for none). The price may be below zero.
- **The European Central Bank's rates:**
  `GET https://www.ecb.europa.eu/stats/eurofxref/eurofxref-daily.xml`,
  without a key: the euro's reference rates of the newest working day, a
  `<Cube time='2026-11-26'>` holding a `<Cube currency='DKK' rate='7.4737'/>`
  for each currency (what 1 EUR is in it), published at about 16:00 Central
  European time on each day the ECB works. While a price service converts
  with them, the module reads them at start and on each working day after
  16:30 Central European time, again an hour later while that day's rates
  are missing (none come on Saturdays and Sundays, which it skips); after a
  failed request, after 1, 2, 5, 10, 30 and 60 minutes. It keeps the last 10 days' rates in
  `cache.json`. Each hour is converted at the newest rate published on or
  before its day in Frankfurt, so a weekend and a holiday keep the working
  day's before; rates read for a new day are sent at once for the hours of
  that day and after. A rate the person typed is used for every hour.
- **No rate yet:** with no rate of the bill's currency read yet and none
  typed, the parts have no price (`unknown`), and the module's health is
  `degraded`: "The electricity prices (prices_…): No exchange rate for DKK
  yet; …", with the reason when reading the rates failed.
- **When it is asked:** prices, once published, do not change, and
  Energy-Charts answers one address twice a minute on `/price`. Tomorrow's
  arrive in the early afternoon, Central European time. So the module asks
  at 13:00 Central European time, every 15 minutes until 15:00, then every
  hour until tomorrow's last hour is there; then not again until 13:00 the
  next day. Without a price for the current hour it asks again in an hour.
  The prices are kept in `cache.json`, so a restart asks nothing before
  that.
- **429** (too many requests): as long as `Retry-After` says, else ten
  minutes. **404** (no prices for the time asked): an hour. **400, 422**
  (Energy-Charts refuses the zone or the times): six hours, with its own
  words (`detail`) in the health.
- **The renewable share of the load:**
  `GET https://api.energy-charts.info/v2/signal?country=si`, without a key,
  once an hour, for the country of the zone (DE-LU `de`, DK1 and DK2 `dk`,
  IT-North `it`, NO2 `no`, SE4 `se`, the others their own code in small
  letters): Energy-Charts' renewable share of the country's load in
  percent (`share`, the renewables' generation over the load), from the
  day's start to the end of its forecast, by the quarter hour or by the
  hour (on 28 November 2026 by the quarter hour for AT, CZ, DE, DK, FR, HU,
  IT, NL, NO, PL and SE, by the hour for BE, CH and SI; the hourly ones come
  after the hour, without a forecast), at most 16 KiB. It becomes
  `grid_mix`'s `renewable` on the part `now`, to whole percent: the record
  that holds now, `fresh` while its answer is less than three hours old;
  where none does, the newest that began at most three hours before,
  `stale`; else no value (`unknown`), never 0. A share above 100 % (a
  country that makes more from renewables than it uses, as Italy's and
  Norway's forecasts do) counts as 100 %. An answer holds the local day
  only, so for up to an hour after midnight, until the next hourly ask,
  `now` has the day before's last share, `stale`.
- **A best guess is not used:** where Energy-Charts has no data from its
  sources it answers with a guess from historic data and says so
  (`substitute`, in the answer's `attributes`, or on a record). A record so
  marked is left out as if it were missing; an answer so marked keeps the
  shares of the answer before, none of them then `fresh`: now has the
  newest that began at most three hours before, `stale`, else no value.
- **Its licence:** the share is used only while the answer's `license`
  says CC BY 4.0, as the prices' does (all 14 countries' answers did on
  28 November 2026, "CC BY 4.0 …, attribution: energy-charts.info"); an
  answer under any other licence is not used, the shares kept are
  dropped, and it is asked again in six hours, the health saying why.
- **Its failures** follow the prices' rules: again after 1, 2, 5, 10 and 30
  minutes, then hourly; 429 as long as `Retry-After` says, else ten
  minutes; 404 an hour; 400, 422 six hours, the shares kept dropped
  (Energy-Charts answers `/signal` 20 times a minute). They never touch
  the prices: their values, their freshness, the device's availability
  and their requests stay as they are, and the health says "The
  electricity prices (prices_…): The renewable share: Energy-Charts
  answered HTTP 500; tried again at 14:05 UTC."

The parts are `now` and `hour_1` … `hour_36`, each with `price`, in the
bill's currency per kWh, `starts`, and `currency`; for a bill in another
currency than the euro also `exchange_rate`, the rate its price was
converted at, and with the European Central Bank's rates
`exchange_rate_day`, that rate's day. `now` is the current quarter hour:
its price is that quarter's and its `starts` the quarter's start, and it
moves on at each quarter hour; `hour_1` … are whole hours, each the mean
of its quarters with `starts` the start of its hour, and move on at each
full hour, from the prices held. At a quarter hour within the hour only
`now`'s values are sent again. `now` also has `grid_mix`'s `renewable`,
the renewable share above. An hour without a price (tomorrow's before
they are published) has no value (`unknown`); the device is `offline` while the current hour
has none. A published price is final, so the values stay `fresh` without a
new request.

### Calendars handed over

The module has no calendars: they are [`calsync`](calsync.md)'s. A home
whose earlier release kept a calendar from its shared link or a Google
calendar here keeps it, with its device's id, name, room, rights, rules
and cards, by a hand-over through the core
([module protocol](../contracts/module-protocol.md#calendars-handed-over)):

- The module offers `calendar_handover`. It neither reads nor announces
  the calendars it still keeps in `services.json`, and offers no set-up
  for one.
- `calendar.handover` without `drop` answers each one's device id, `kind`
  (`link`, `google`), time zone, minutes between reads, `soon`, and what
  reading it needs: the link, or Google's calendar id, refresh token, the
  client it was issued to (the device client this module signed in with,
  `HOMESM_GOOGLE_DEVICE_CLIENT_ID`; left out when it has none, and
  `calsync` takes its own device client) and whether it may write. The
  core gives them to
  `calsync` (`calendar.adopt`) and moves each device to its new hardware.
- With `drop`, sent once the move is written, the module forgets those calendars for good. A Google token it forgets is
  `calsync`'s now: nothing is given back to Google.
- Starting the set-up `calendar` or `google_calendar` of an earlier release
  says that calendars are linked with "Link a calendar".

### A value from the web

Any address of a person's own, `http` or `https`, answered with JSON or
text: a price, a level, a count. The module reads it every so often (60
minutes unless chosen, 5 minutes to a day) and keeps one value: the field a
JSON pointer (RFC 6901) names, such as `/data/0/price`, or the whole answer
as text when no pointer is given.

- **One header** may go with it, as `Name: value` (an API key,
  `Authorization: Bearer …`), by the messages module's rules for a web
  request's header: a name of letters, digits and hyphens, a value without
  line breaks; `Host`, `Content-Length`, `Content-Type`, `Connection`,
  `Transfer-Encoding`, `Accept-Encoding` and `User-Agent` cannot be set. The
  header and the address are kept as secrets, as above; an `http` address
  and its header travel unencrypted, which the form says.
- **The value:** a number is `text` as JSON writes it and `number`; a text
  is `text`, and `number` too when it is a plain number (`21.5`, `-3`,
  `1e3`; `12,5` is not); `true` or `false`, an object or a list are `text`
  only (an object or a list as compact JSON). `text` is cut at 255
  characters. `null`, a pointer the answer does not have, or an answer that
  is not JSON is an error, and the value before it stays.
- **An answer** of 2xx is used; 429 waits as `Retry-After` says; anything
  else is tried again as any failed request is.
- **`fetch`** reads the address now, within 20 s (less when the command's
  deadline is shorter), and reports `text` and `number` with the command's
  cause, then `confirmed` ("api.example.org answered"); when the address
  cannot be reached or its answer cannot be used, it ends `failed` with
  the reason. It takes no arguments (1003); another command is 1002, a
  part other than `main` 1001, a full request queue 1004.

The device has one part, `main`, with [`web_value`](../contracts/capabilities.md#the-catalogue)
(`text`, `number`). Its values are `fresh` while the address answered in
the last three hours or twice its interval, whichever is longer.

### Claude, an AI model

A rule can ask Claude, Anthropic's AI model, a question with values of the
home in it, and use the answer in the steps after it: put it in a message,
compare it, keep it (the step `ask_ai`,
[rules.md](../contracts/rules.md#then-steps)). The module asks with the
person's own Anthropic API key (from console.anthropic.com), and Anthropic
bills each question to that key's account by its length in tokens. A
question without a key of one's own, through HomeSM Remote Link, is not
built.

**What leaves the home.** Only the question a rule's step writes: its own
words and the values it puts in them, as the trace shows it. With it go the
person's standing instructions from the set-up and HomeSM's own short
instruction: "You answer one question for HomeSM, a home automation system.
Your answer is shown on a screen, sent in a message or read aloud: answer
in plain sentences, without Markdown, lists or a preamble.", and "Answer in
at most N words." when the step asks for that. No list of devices, no
names, no other value and no history is ever sent, and nothing at all
without a question. Anthropic handles what it receives under the terms of
the person's account. The key is a secret, kept like the carbon key: in
`services.json` only, sent only to Anthropic, never logged or shown.

**The request.** `POST https://api.anthropic.com/v1/messages`, Anthropic's
Messages API, with `x-api-key`, `anthropic-version: 2026-10-21` and a JSON
body: `model`, `max_tokens` 1,024, `system` (the instructions above),
`messages` (the question as the one user message) and `output_config`
`{"effort": "low"}`, so that the model thinks little and answers briefly.
It is not streamed, and no sampling setting (`temperature`) is sent, which
this API version refuses. The answer is the text of the response's `text`
blocks, joined and trimmed; the model's thinking comes in blocks of its own
and is left out. The tokens counted are `usage`'s `input_tokens` (with the
cache's two kinds, which are never used here) and `output_tokens`, which
include the thinking.

**The models** offered at set-up are Claude Haiku 5.5 (`claude-haiku-5-5`,
the default: fast, and costs least), Claude Sonnet 5.5 (`claude-sonnet-5-5`)
and Claude Opus 5.5 (`claude-opus-5-5`, the most capable). Anthropic's price
per million tokens asked and answered was, in November 2026, $0.10 and
$0.50 for Haiku 5.5, $2 and $10 for Sonnet 5.5, $4 and $20 for Opus 5.5: a
question of 150 tokens with an answer of 60 costs Haiku 5.5 less than a
hundredth of a cent, and Opus 5.5 about a fifth of a cent. A model is
changed by removing the device and adding it again.

**Bounded, as each question costs:**

- **One answer** is at most 1,024 tokens, thinking included, and is kept to
  1,000 characters. An answer cut at its tokens is used as far as it came,
  and its evidence says "The answer was cut short."; one with no text at all
  (every token spent thinking) fails.
- **Time:** the command's deadline less a second, at most 45 s; a rule's
  step waits 30 s unless it says otherwise, at most 60 s.
- **At most 5 questions in any minute,** and at most the person's daily
  limit (1 to 1,000, 50 unless chosen) from midnight on the machine's clock
  (its time zone as the weather's form finds it, else UTC). A question
  counts as it is sent, as it may cost even when no answer comes; the count
  is kept in `cache.json`, so a restart does not lift it. A question beyond
  either limit fails at once with 1008, without being sent.
- **Never sent again by itself.** A question that fails ends `failed` with
  the reason; the rule's own `failed` steps say what happens then. Errors
  that would make the next question fail too hold questions off, and each
  question meanwhile fails at once without being sent (1006; 1004 after a
  429):

| Answer | The question | Questions after it |
|---|---|---|
| 200 | answered, or failed when Claude declined (`stop_reason` `refusal`) or gave no text | asked |
| 400, 413 | failed, with Anthropic's own words | asked |
| 401 | failed: the key was refused | held off 6 hours; the health says to remove the AI model and add it again with a valid key |
| 402 | failed: the account cannot pay | held off 10 minutes; the health says so |
| 403, 404 | failed: the key may not use the model, or the account has no such model | held off 6 hours; the health says so |
| 429 | failed: too many questions | held off as `Retry-After` says (1 s to an hour), else a minute |
| 500, 529, no connection, no answer in time | failed: ask again later | asked |

- **Waiting:** at most 4 questions of one AI model wait for the module's
  one request task, which also does the other services' requests.

**`ask`** takes `prompt` (1 to 4,000 characters, trimmed) and `max_words`
(1 to 300); any other argument is 1003, another command 1002, a part other
than `main` 1001, a full queue 1004. The answer arrives as values first
(`answer` and the day's counts, with the command's cause), then the
outcome: `confirmed` with the evidence ("Claude Haiku 5.5 answered in
1.4 s (131 tokens asked, 58 answered); 4 of 50 questions today.") and the
result `answer`, which the core gives to the rule that asked and never shows
in the API.

**The device:** kind `ai_model`, maker Anthropic, model Claude, the
description naming the model and the daily limit; one part, `main`, with
[`language_model`](../contracts/capabilities.md#the-catalogue): `answer` (the
last answer), `model` (its id), `requests_today`, `daily_limit`,
`input_tokens_today` and `output_tokens_today`. It is `online`; its values
are `fresh`, sent at start from the cache, after each question, and at
midnight, when the counts start again. Set-up's first question counts as
the first of the day.

**On screen,** an AI model is a sensor tile with its last answer. Its page
has **Try a question**: a question typed there is `ask` with the person as
its cause, and the answer, or why there is none, is shown below it, with
what was used today ("4 of 50 questions today · 512 tokens asked, 236
answered"). Under the question, **Tools it may use** lists the MCP servers
of this module the person sees, each with a switch (at most 4 on): those on
go with the question as `tools`.


### Gemini, an AI model

Gemini, Google's AI model, answers the same questions as Claude, for the
same step `ask_ai`, as a device of the same kind with the same capability
and the same bounds: everything said of Claude above holds for it, with
Google in Anthropic's place. The person brings their own Gemini API key,
from Google AI Studio (aistudio.google.com); Google bills each question to
the key's project by its tokens, or counts it against the key's free
allowance where the model has one, under which Google may use what it is
sent to improve its products. The form says both.

**What leaves the home** is the same as for Claude: the rule's question,
the person's standing instructions and HomeSM's own short instruction,
nothing else. The key is kept like Claude's, in `services.json` only, sent
only to Google, never logged or shown.

**The request.** `POST https://generativelanguage.googleapis.com/v1beta/models/<model>:generateContent`,
Google's Gemini API, with the key in `x-goog-api-key` (never in the
address) and a JSON body: `systemInstruction` (the instructions),
`contents` (the question as the one user turn) and `generationConfig`
with `maxOutputTokens` 1,024 and `thinkingConfig` `{"thinkingLevel":
"LOW"}`, so that the model thinks little and answers briefly. It is not
streamed and sets no sampling (`temperature`, which these models ignore).
The answer is the text of the first candidate's parts, joined and trimmed;
parts marked `thought` are the model's thinking and are left out. The
tokens counted are `usageMetadata`'s `promptTokenCount` asked, and
`candidatesTokenCount` with `thoughtsTokenCount` answered, as Google bills
the thinking as output.

**The models** offered are Gemini 3.5 Flash-Lite (`gemini-3.5-flash-lite`,
the default: fast, and costs least), Gemini 3.8 Flash (`gemini-3.8-flash`)
and Gemini 4 Carbon (`gemini-4-carbon`, the most capable). Google's price
per million tokens asked and answered, as listed in November 2026, is $0.30
and $2.50 for 3.5 Flash-Lite, $0.75 and $3.75 for 3.8 Flash (until the end
of December 2026, then $1.50 and $7.50), and $4 and $20 for 4 Carbon; the
two Flash models have a free allowance, 4 Carbon none.

**Its answers** are read as Claude's, with Google's own reasons:

| Answer | The question | Questions after it |
|---|---|---|
| 200 | answered; cut at its tokens (`finishReason` `MAX_TOKENS`) and so marked; failed when Gemini declined (`promptFeedback.blockReason`, or no text with `SAFETY`, `RECITATION` or another reason, which the failure names) or gave no text | asked |
| 400 that says the API key is not valid, 401 | failed: the key was refused | held off 6 hours; the health says to remove the AI model and add it again with a valid key from Google AI Studio |
| 400, 413 | failed, with Google's own words | asked |
| 402 | failed: the account cannot pay | held off 10 minutes |
| 403, 404 | failed: the key may not use the model, or Google offers no such model to it | held off 6 hours; the health says so |
| 429 | failed: too many questions, or the free allowance is used up | held off as `Retry-After` says (1 s to an hour), else a minute |
| 500, 503, 504, no connection, no answer in time | failed: ask again later | asked |

**The device:** kind `ai_model`, maker Google, model Gemini, the
description naming the model and the daily limit; its values, its page
and **Try a question** are Claude's. `services.json` names the maker of a
Gemini model (`"maker": "google"`); a model kept without it is Claude.

### MCP servers: tools for an AI model

An MCP server is a server of the person's own that offers tools over the
Model Context Protocol: one for their files, their notes, a calendar or a
service they use. A question to an AI model that names MCP servers lets the
model call their tools before it answers: "What is on my shopping list?"
with a notes server, which the model answers after reading the note. The
person adds each server once; a rule's step `ask_ai` names the servers it
may use (`tools`, [rules.md](../contracts/rules.md#then-steps)), and so may
a question on the AI model's page.

**Adding one** (`mcp_server`, "Add an MCP server"): a name, the server's
MCP address (`https://` or `http://`, such as
`https://mcp.example.com/mcp` or `http://192.168.1.20:8000/mcp`), and a
header it asks for, such as `Authorization` with `Bearer` and its token (the
value a password field, kept like a key: in `mcp.json` only, sent only to
that server, never logged or shown). The step waits while a session is
opened and the tools are listed; a server that does not answer as an MCP
server, refuses the header (its status in the form's words) or offers no
tools is asked for again. Servers that need a person to sign in on a page
(MCP's OAuth) cannot be added. At most 16 servers.

**The protocol** is MCP's Streamable HTTP transport, as a client needs it
for tools: every message a JSON-RPC request POSTed to the server's one
address, with `Accept: application/json, text/event-stream`; the answer is
JSON or a short event stream that holds it. A session begins with
`initialize` (protocol version `2025-06-18`; `2025-11-25` and `2025-03-26`
are taken when the server answers with them) and the notification
`notifications/initialized`; the session id the server gives
(`Mcp-Session-Id`) and the version agreed (`MCP-Protocol-Version`) go with
every request after it. The tools come from `tools/list`, page by page (at
most 8 pages and 64 tools a server, each description cut to 1,000
characters, an input schema of at most 8 KiB, which must be an object); a
call is `tools/call` with the arguments the model wrote. A call's result is
its text content (a resource's text too; images and other content are
named, not sent), else its structured content, cut to 8,000 characters; a
tool that says it failed (`isError`) gives that to the model as a failed
result. One request to a server waits at most 20 s; one answer is at most
1 MiB.

**A question with tools** runs in a task of its own, not in the module's
one request task:

1. Each server named (at most 4) is opened and its tools listed; one that
   cannot be is left out, and the outcome's evidence says so. The model is
   offered at most 128 tools, each named for it by the server's short name
   and the tool's (`notes_read_note`).
2. The AI model's own request for the question (its key, model, standing
   instructions and limits, as above) is sent with the tools, as its maker
   takes them: Claude's `tools` (name, description, `input_schema`) and
   `tool_choice` `auto`; Gemini's `tools` with `functionDeclarations`
   (name, description, `parametersJsonSchema`) and `toolConfig`
   `{"functionCallingConfig": {"mode": "AUTO"}}`.
3. When the model asks for tools (Claude: `stop_reason` `tool_use` with
   `tool_use` blocks; Gemini: `functionCall` parts), each call goes to its
   server, and the model is asked again with its own turn as it gave it (its
   thinking and signatures with it: Claude's thinking blocks, Gemini's
   `thoughtSignature`) and the results (Claude: `tool_result`, with
   `is_error` for a failed one; Gemini: `functionResponse` with the call's
   id and name, the text as `response.result`, or `response.error` for a
   failed one). At most 6 such rounds and 16 calls in a question; after them
   it is asked once more with no tool allowed (`tool_choice` `none`, mode
   `NONE`), so that it answers. A call beyond 16, or to a tool it was not
   offered, gives it a failed result instead.
4. The last answer is read as any answer is (above), with the tokens of
   every round counted in the day's; the question counts once against the
   daily limit. The evidence names the tools used ("Tools used: notes:
   read_note.").

The whole question waits at most its command's deadline less a second, at
most 60 s; each request to the model is bounded by what is left.

**What leaves the home.** The question, as without tools, to the model's
service. What the model writes into a call goes to that MCP server, and
what the tool gives goes to the model's service, with the question and the
model's turns: a server whose tools read private things lets the model read
them. HomeSM sends nothing else to either: no list of devices and no values
but the question's.

**Who may use one.** A server is a device like any other: whoever may
control it may name it, as a right for the home, a place or the device
gives. The core checks it on the command path: a question that names a
server its asker may not control is refused (403), one that is no server
(it has no `mcp_tools`) or of another module is 422, and the module is
given its own ids for them. A rule that names one is saved only by a person
who may control it, and each time it asks, the person who last saved it
must still be allowed to, or the step fails and says why
([API](../contracts/api.md#signing-in-and-rights)). So a server that holds
one person's token is put where only they may control it, or given to them
by the device.

**The device:** kind `mcp_server`, maker the server's own name and version
as it says ("Notes 1.0"), model "MCP server", local when its address is on
this machine or the home network; one part, `main`, with
[`mcp_tools`](../contracts/capabilities.md#the-catalogue): `tools` (how
many) and `names` (their names, the first 255 characters). The tools are
listed when it is added, when the module starts and with each question that
uses it: nothing asks the server on a timer. One that cannot be reached at
start is `offline`, and the module's health says why, until a listing
succeeds. It takes no commands.
## A voice from ElevenLabs

ElevenLabs is a text-to-speech service: a voice of the person's account says
a text, in any of some thirty languages, read from the text itself. The
module keeps the person's own API key and one of the account's voices; a
voice is a device of kind `voice` with [`speech`](../contracts/capabilities.md#speech),
and the core plays what it says on the home's speakers
([rules, "Say on a speaker"](../contracts/rules.md#say-on-a-speaker)).

**Why this module.** ElevenLabs is a service on the internet with the
person's own key, like Electricity Maps: it shares this module's HTTPS
client, its one request at a time, its user agent, its files for keys and
its one right, the internet (`api.elevenlabs.io`). A module of its own
would be another process and another copy of the client.

### The requests

Every request carries the key in the header `xi-api-key`, whose value is
never logged or shown; a request is described by its address and its header
names. The key needs ElevenLabs' rights **Text to Speech** and **Voices**
(read); a key limited to fewer is refused (403) and says so.

| Request | When | What it gives |
|---|---|---|
| `GET /v2/voices?page_size=100` | at set-up, which tries the key with it, then once a day | the account's voices: the first 100 (its own, and those ElevenLabs adds), each with its id, name, kind (`premade`, `cloned`, …) and labels (gender, age, accent, description, use) |
| `POST /v1/text-to-speech/<voice id>?output_format=mp3_44100_64` with `{"text": …, "model_id": "eleven_multilingual_v2"}`, `Accept: audio/mpeg` | `speak`, unless the clip is kept already | the clip: MP3, mono, 44.1 kHz at 64 kbit/s (every plan has it; a minute is 480 KB, and speech is clear at it), in the model Eleven Multilingual v2, with the voice's own settings |

- **Errors** are ElevenLabs' `detail`: its `message`, a validation error's
  `msg`, or its text, given with the status in the operation's error or the
  health: 401 the key was refused, 402 the account has no credits left,
  403 the key may not do it, 404 the voice is not known, 400 and 422 the
  text was refused, 429 ElevenLabs is busy or the account's requests at
  once are used up, anything else as it came. None of them is tried again
  by the module: a rule's step tries again when it says so.
- **The voices read again** once a day: a voice added to the account shows
  in the device's choice of voices; one taken out of it leaves it, and a
  device whose own voice is gone says so in the health ("remove this device
  and add it again with another"). 401 and 403 wait six hours, 429 as
  `Retry-After` says (else ten minutes), any other failure is tried again as
  every service's is.

### Speaking and the clips

**`speak`** takes `text` (1 to 1,000 characters once spaces at its ends are
taken off) and an optional `voice`, one of the device's voices by its name;
another name, another argument, an empty or longer text is refused at once
(1003); another command 1002, another part 1001, a full request queue 1004.
Then:

- **The same text in the same voice,** while its clip is kept, is that clip
  again, at once and without a request: a doorbell's "Someone is at the
  door" costs its characters once. The outcome says so ("… its clip of
  2.3 s is used again, without asking ElevenLabs").
- **Otherwise ElevenLabs is asked,** within 30 s (less when the command's
  deadline is shorter). An answer that is an MP3 (an ID3 tag or an MPEG
  frame first) of at most 2 MiB is kept; its length is worked out from the
  bit rate of its first frame. The outcome is `confirmed` with the evidence
  ("ElevenLabs spoke 29 characters in Grandma Mila's voice: a clip of 2.3 s,
  kept for 15 minutes.") and the result `clip`, the clip's address on this
  machine, and `duration`; `failed` with ElevenLabs' reason otherwise.
- **The clips** are served at `http://127.0.0.1:<port>/s/<token>.mp3`
  ([module protocol, "Speech clips"](../contracts/module-protocol.md#speech-clips)):
  the port one the system gives when the first clip is kept, the token 32
  random characters. `GET` and `HEAD`, the whole clip or one byte range,
  `audio/mpeg`, `no-store`; 4 connections at once, one request each, a
  request head of 8 KiB, 60 s each. A clip is kept 15 minutes after it was
  last asked for (by `speak`), then let go on an exact timer; at most 8
  clips and 6 MiB together, the oldest let go first. Clips live in memory
  only: a restart lets them go.

The core passes a clip on to the speakers from an address of its own; the
module is never reached from the home network.

### The device

| Field | Value |
|---|---|
| id | `voice_` and 6 random characters |
| identifier | `vendor`, `online:<id>` |
| maker, model | ElevenLabs, Text to speech |
| kind | `voice` |
| description | the model, how many voices the account has, and the one it speaks in |
| parts | `main`, with `speech`; its limit `voice` lists the account's voices by name (a name used twice is numbered: "Rachel (2)") |
| suggested name | the name given in set-up, sent until the module restarts and never written |

Its value `voice` is the voice it speaks in, by the name the account gives
it now; it stays `fresh`, and the device `online`, whether or not the day's
list of voices could be read. On screen, the voice is a tile with its voice's
name; its page has **Try a sentence**: a text, a player that plays addresses
and, with several voices, which one, said through the core as a rule's step
says it ([API](../contracts/api.md#speech-clips-for-speakers)).

## Internet radio

radio-browser.info is a free directory of radio stations on the internet,
kept by its community, with a public API that needs no key. The module
finds stations in it, keeps the ones a person chooses as the home's
stations, and gives a station's stream address when someone plays it.

**Why this module.** The directory is a service on the internet that needs
no device, like the forecasts: it shares this module's HTTPS client, its
request task, its user agent and its one right, the internet. A module of
its own would carry a second copy of that code and another process.

**Why the module keeps the stations.** The rule that modules never store
names or rights is about what the home gives: the core names the device
(`suggested_name` "Radio", once), keeps each part's name when the person
renames a station, the room, and who may see and play the stations (the
rights of the device `radio`). What the module keeps is what the directory
says of each station: its uuid, its own name (the part's label, as a device
carries its own name), its stream address, format, bit rate and country. A
station is played through the module, which asks the directory for the
address now, so the list lives where it is used.

### The directory and its servers

The directory runs on several servers and asks programs not to fix one.
`all.api.radio-browser.info` names all of them, and every server's
certificate covers `*.api.radio-browser.info`, so the module looks the name
up for each request (at most eight addresses), takes the addresses in a
random order, and asks the next one when a server cannot be reached, does
not answer, or answers with a server error (5xx); the TLS name and `Host`
stay `all.api.radio-browser.info`. The directory's documentation looks each
address up in reverse only to name the servers in a list a person chooses
from, which the module does not show. Requests carry the module's user
agent, as the directory asks for one that says which program asks.

| Request | When | What it gives |
|---|---|---|
| `GET /json/stations/search?name=…&countrycode=…&language=…&tag=…&hidebroken=true&order=clickcount&reverse=true&limit=30` | a person searches in `radio` | at most 30 working stations, the ones listened to most in the last day first, about 1 KiB each |
| `GET /json/url/<stationuuid>` | the command `tune` | the stream's address now (playlists and redirects resolved by the directory), and the listen counted, as the directory asks of a program every time someone starts to play a station; it counts one listen per address and station a day |

Nothing else is asked: no request at start, none on a timer. A station's
logo (`favicon`) is not kept or shown, as the web UI loads nothing from the
internet.

### Finding and keeping a station

`radio` is a form of four fields, each optional and at least one given:
`name` (all or part of the station's name), `country` (the two-letter code,
`IE`), `language` (in English, as the directory names them: `english`)
and `tag` (`jazz`, `news`). The answer is a waiting step while the
directory is searched, then, as `setup.updated`:

- a choice of the stations found: id the station's uuid, title its name,
  text its country, languages, format and bit rate, `HLS` for a stream in
  that format, and its tags (`Ireland · english · MP3, 256 kbit/s ·
  community, culture, news`), "kept already" for one the home has; then
  "Search again" (`search`);
- the form again with "No working station matches", and what was given;
- an error step when the directory cannot be reached or answers with an
  error; answering it goes back to the form.

Choosing a station keeps it (`done`, "Radio Café added"): the device
`radio` appears with it when it is the first, otherwise gains a part.
`radio_remove` is a choice of the stations kept (id the part); the chosen
one is removed, and with the last one the device `radio`. `device.remove`
of `radio` removes every station.

### The device

| Field | Value |
|---|---|
| id | `radio` |
| identifier | `vendor`, `online:radio` |
| maker, model | radio-browser.info, Internet radio |
| kind | `radio` |
| suggested name | "Radio", sent until the module restarts and never written |
| parts | one per station: `s_` and the first 24 hexadecimal digits of its uuid (`abcdef01-2345-4678-89ab-cdef01234567` gives `s_abcdef012345467889abcdef`), so the same station is the same part on every machine; the label is the station's name |

Each part has [`radio_station`](../contracts/capabilities.md#the-catalogue):
`url`, the stream's address as the directory gave it last; `codec` and
`bitrate` where the directory knows them. The device is `online` while it
has stations; its values are sent at start from the module's file, fresh.

**`tune`** asks `/json/url/<uuid>` within 8 s (less when the command's
deadline is shorter) and reports `url` with the command's cause, then
`confirmed` ("radio-browser.info gave the stream's address and counted the
listen", and "which has changed" when it moved). When the directory cannot
be reached or no longer lists the station (404), it ends `failed` with the
reason, and the address given before stays. It takes no arguments (1003);
another command is 1002, a station the radio does not have 1001, a full
request queue 1004.

### Playing a station

A station is played on a part whose `media_playback` has the feature
`play_url` (a Sonos speaker, a DLNA renderer, a Chromecast or a Google
speaker), through the core's one command path with the rights of whoever
plays it: `tune` to the station, then `play_url` to the player with the
station's `url`. When `tune` fails, the address the directory gave before
is played. So playing needs the right `control` for the radio and for the
player; finding and removing stations is a set-up conversation, which
needs `configure` for the home.

- **On screen**, a player that plays addresses has **Radio** in its
  controls (its page and its control sheet). It opens the station picker, a
  chunk of its own loaded then: the home's stations with a play button
  each, and for someone who may configure the home, a search (name,
  country, language, kind of music; the countries and languages named in
  the person's language by the browser) whose results are played with one
  tap, which keeps the station first, and a remove button on each station.
- **In rules**, the two steps: "Tune in [Radio Café]", then "Play an
  address on [Kitchen speaker] to ‹Stream address of Radio Café›". In
  the rule editor, a step that plays an address on a player offers the
  home's stations beside an address to type, and choosing one puts the
  `tune` step before it. In the text view:

  ```text
  command [Radio/Radio Café]: radio_station.tune
  command [Kitchen speaker]: media_playback.play_url(url: [Radio/Radio Café].radio_station.url)
  ```

  The example [`radio-in-the-morning`](../../contracts/examples/rules/radio-in-the-morning.rule.json)
  plays it on weekdays at 07:00. Such a rule needs the internet. A scene
  can hold the same two settings, but sends them together, so its player
  gets the address the station had before.

## Adding a service

Each flow is one form; a value that does not fit shows the form again with
what was wrong and what was given. A form never gives a secret back (a key,
a link, a header): it is typed again.

| Flow | Fields | Then |
|---|---|---|
| `weather` | name ("Weather"), location, time zone (the zones by continent and city, each once by today's name, the machine's own chosen) | done: the device appears and its forecast arrives a moment later |
| `solar` | name ("Solar panels"), location, tilt (0 flat to 90 upright, 30 unless given), facing (compass degrees, 180 unless given), peak power in kWp (0.01 to 1,000, 5 unless given) | done, as for the weather. Panels facing two ways are two forecasts |
| `carbon` | name ("Electricity grid"), API key (a password field), location | a waiting step while the key is tried, then, as `setup.updated`, done ("Electricity Maps gives 254 g/kWh now for the zone BE.") or an error (the key was refused, no figures for this place, too many requests, no connection); from an error any answer goes back to the form |
| `prices` | name ("Electricity prices"), market zone (the 15 zones as "Belgium (BE)", the one of the machine's time zone chosen, else Germany and Luxembourg), currency of the bill (the euro and the European Central Bank's 29 currencies as "Danish krone (DKK)", or a code such as DKK; the euro unless given), converted at (for a currency other than the euro: "Automatic (European Central Bank)", the default, or "A rate I type"), your rate (with a rate typed: what 1 euro is in the bill's currency, above 0, at most 100,000; needed then, else not read), surcharge per kWh in the bill's currency (0 to 2 for euros, 0 to 10,000 for another currency, 0 unless given), VAT in % (0 to 50, 0 unless given) | a waiting step while Energy-Charts is asked, then done ("This hour a kilowatt-hour costs 0.2867 € with your surcharge and VAT (the market's price is 115 €/MWh). …"; for a bill in kroner "This hour a kilowatt-hour costs 3.5172 DKK with your surcharge and VAT (the market's price is 296.5 €/MWh, at 7.4737 DKK per euro). …", and while the European Central Bank's rate is not read yet "The market's price this hour is 115 €/MWh; the prices in DKK follow once the European Central Bank's rate is read. …") or an error; from an error any answer goes back to the form, with what was given |
| `web_value` | name ("Web value"), address (a password field, `https://` or `http://`), field (a JSON pointer, empty for the whole answer), read every (5 to 1,440 minutes, 60 unless given), header (a password field, optional) | a waiting step while the address is read, then done ("The address gave 21.5.") or an error (the address cannot be reached, answered with an error, has nothing at the field), as for the prices |
| `ai` | name ("Claude"), API key (a password field), model (the three above, Claude Haiku 5.5 chosen), standing instructions (optional, at most 500 characters, such as "Answer in one short sentence, in German."), questions a day at most (1 to 1,000, 50 unless given); the form says that only what a rule's question says is sent to Anthropic, and that each question is billed to the key's account | a waiting step while a first question ("Say in a few words that you are ready to answer this home's questions.", with the instructions and at most 12 words) tries the key and the model, then done with Claude's answer, or an error (the key was refused, the model is not offered, the account cannot pay, no connection), from which any answer goes back to the form with what was given but the key |
| `gemini` | as `ai`, for Gemini: name ("Gemini"), API key from Google AI Studio, model (the three above, Gemini 3.5 Flash-Lite chosen), standing instructions, questions a day at most; the form says that only what a rule's question says is sent to Google, that each question is billed to the key's project or counted against its free allowance, and that Google may use what a free allowance sends to improve its products | as `ai`, the first question to Gemini |
| `voice` | name ("Voice"), API key (a password field) | a waiting step while the key is tried and the voices are read, then, as `setup.updated`, a choice of the account's voices (each with its kind and labels: "premade · female · young · american") or an error (the key was refused, with ElevenLabs' reason; no voices; no connection), from which any answer goes back to the form, without the key; the voice chosen: done ("It speaks in Adam's voice unless a step names another of the 3 voices of the account. …") |

The first request of a prices, web value or voice flow is the
device's first answer, and an AI model's first question its first of the day:
its values are there as soon as it appears. A name goes to
the core once, as the device's `suggested_name`; the module does not keep
it.

## The devices

| Field | Weather | Solar forecast | Carbon intensity |
|---|---|---|---|
| id | `weather_` and 6 random characters | `solar_…` | `carbon_…` |
| identifier | `vendor`, `online:<id>` | the same | the same |
| maker, model | MET Norway (or OpenWeather), Weather forecast | Forecast.Solar, Solar production forecast | Electricity Maps, Grid carbon intensity |
| kind | `weather` | `solar_forecast` | `power_grid` |
| description | the place, and that the data is MET Norway's (CC BY 4.0) | the panels' power, direction and tilt | the zone, and that its carbon intensity and its fossil-free and renewable shares are Electricity Maps' data |
| parts | `now`, `hour_1` … `hour_12`, `today`, `tomorrow`, `day_2` … `day_6`, each with `weather` | `now`, `hour_1` … `hour_48`, `today`, `tomorrow`, each with `solar_forecast` | `main`, with `carbon_intensity` and `grid_mix` (fossil_free, renewable) |
| suggested name | the name given in set-up, sent until the module restarts and never written | the same | the same |

| Field | Electricity prices | Web value |
|---|---|---|
| id | `prices_` and 6 random characters | `web_…` |
| identifier | `vendor`, `online:<id>` | the same |
| maker, model | Energy-Charts, Electricity prices | the address's host, Value from a web address |
| kind | `power_grid` | `web_value` |
| description | the zone, the surcharge in the bill's currency and VAT, for a bill in another currency than the euro the currency and the rate ("in DKK at 7.46 DKK per euro" typed, "in DKK at the European Central Bank's daily rate"), that it has the renewable share of the zone's country's load now ("of Belgium's load"), and that the data is energy-charts.info's (CC BY 4.0) | the host, the field and how often it is read |
| parts | `now`, `hour_1` … `hour_36`, each with `electricity_price`; `now` also with `grid_mix` (renewable) | `main`, with `web_value` |
| suggested name | as above | the same |

The parts' labels are "Now", "In 1 hour" … "In 12 hours" (to 48 for a
solar forecast, 36 for prices), "Today", "Tomorrow", "In 2 days" … "In 6
days".

| Part | Values ([`weather`](../contracts/capabilities.md#the-catalogue)) |
|---|---|
| `now` | condition, temperature, humidity, wind_speed, wind_direction, pressure, precipitation (in the current hour), cloud_cover, daylight |
| `hour_1` … `hour_12` | starts, condition, temperature, precipitation (in that hour), wind_speed, daylight |
| a day | starts (its midnight), condition, temperature_max, temperature_min, precipitation (in that day), wind_speed (the strongest) |

| Part | Values (`carbon_intensity`, `grid_mix`) |
|---|---|
| `main` | intensity (g/kWh); fossil_free, renewable (%, from the power breakdown) |

| Part | Values (`solar_forecast`) |
|---|---|
| `now` | power |
| `hour_1` … `hour_48` | starts, power (the mean expected in that hour) |
| `today` | energy, energy_remaining, peak_power, peak_at |
| `tomorrow` | energy, peak_power, peak_at |

| Part | Values (`electricity_price`) |
|---|---|
| `now` | price (of the current quarter hour, in the bill's currency per kWh, with the surcharge and VAT), starts (the start of the quarter hour), currency; for a bill in another currency than the euro exchange_rate, and exchange_rate_day with the European Central Bank's rates; renewable (`grid_mix`: the renewable share of the zone's country's load now, %) |
| `hour_1` … `hour_36` | the same for each hour ahead: price (the mean of the hour's quarters), starts (the start of the hour) |

**How fresh the values are.** Values are `fresh` while the service answered
in the last three hours (a web value: or in twice its interval, if that is
longer), and `stale` after that (they are sent again at the next full hour
or point, as the forecast still says them). Prices stay `fresh`: a published
price does not change. The grid's shares and the renewable share of the
load are as fresh as their own answers (above). A part the forecast does not reach has no value
(`unknown`). A device is `offline`, its values `unavailable`, when its
forecast no longer covers the present: when the internet has been gone for
days, or the first request failed; prices when the current hour has none.
A web value and a voice stay `online` with the last answer. Of
these devices only a web value (`fetch`), an AI model (`ask`,
[above](#claude-an-ai-model)) and a voice (`speak`) take a command; the
others answer 1002. The weather's
condition and daylight change `periodic`, so their changes are kept in
history but not listed in the activity log
([capabilities](../contracts/capabilities.md#the-rules-of-the-catalogue)).

**Rules** use them like any value: "rain this hour" is `now`'s
precipitation, "rain in the next hour" adds `hour_1`'s, "tomorrow's highest
temperature" is `tomorrow`'s `temperature_max`, "the price now" is `now`'s
`price`, the current quarter hour's. Every hour of the weather, the solar forecast and the prices is a
part `hour_N` with `starts` and a number, so "the cheapest hours", "the
sunniest hours" or "the warmest hours" are picked the same way from any of
them. The examples `awning-before-rain` and
`hot-tomorrow` are in
[`contracts/examples/rules/`](../../contracts/examples/rules/).

**On screen,** a weather device is one tile: the weather's picture (the
moon instead of the sun at night), the temperature now, the weather in
words and today's highest and lowest. Its page shows now with the
precipitation, wind (with an arrow where it blows), humidity, cloud cover and
pressure, then the next 12 hours side by side and the next 7 days, and where
the data comes from. A solar forecast's tile shows the power expected now
and the energy expected today; its page now, the hours with sun, today and
tomorrow. The grid's carbon intensity is a sensor tile with a history graph.
Prices are a sensor tile with the price now, in hundredths of its currency
per kWh (cents, øre: 28.67 c/kWh; pence: 28.67 p/kWh); their page lists the price now and
of each hour ahead that has one in its currency ("DKK 3.5172/kWh"), the
rate a price in another currency was converted at with the European
Central Bank's day of it, and where the data comes from. A web value is a
sensor tile with its number, else its text, and its page has **Fetch now**
(`fetch`).

## Its files

In the module's data folder, each written whole through a temporary file and
renamed into place, readable only by the module's user:

- `services.json`, format 1: for each service its id and kind, and what it
  needs: a forecast's place and time zone; the panels' place, tilt, facing
  and peak power; the grid's zone and the API key; the price zone, the
  surcharge and VAT, and the currency of the bill with a rate the person
  typed; a web value's address, field, interval and header; an AI model's
  API key, its model, the standing instructions and the daily limit; a voice's ElevenLabs key, and the id and name of the voice
  it speaks in; the calendars of an earlier release kept only to be handed
  over ([above](#calendars-handed-over)). The keys, links, addresses and
  headers are secrets: this file is the only place they are written.
- `stations.json`, format 1: the radio stations kept, each with its uuid,
  its name, its stream address as last given, its format, bit rate and
  country. It is written when a station is added or removed and when
  `tune` gives a new address. One that cannot be read leaves the module
  without stations, its health `degraded` with the reason, and the file
  untouched.
- `mcp.json`, format 1: the MCP servers, each with its id, its address, the
  header it asks for (whose value is a secret, written nowhere else), its
  own name and version and its tools' names when last listed. One that
  cannot be read leaves the module without servers, its health `degraded`
  with the reason, and the file untouched.
- `cache.json`, format 1: each service's last answer as the module reads it
  (a forecast's points, an estimate, a figure and the grid's shares, the
  prices by the hour in EUR/MWh with each hour's four quarters (a file
  written before quarters were kept is read as hours, each quarter the
  hour's price), the renewable share of the load, a web value, a
  voice's list of voices: ids, names and what ElevenLabs says of them), when
  it was taken, and for the weather its expiry and `Last-Modified`; for an
  AI model the day counted, its questions and tokens, and the last answer;
  and the European Central Bank's last 10 days of rates. It is written when
  an answer's body changed (a new forecast, a new value, new rates, a
  question sent) and when a service is added or removed; an answer
  that comes again unchanged writes nothing, and the stamps of when answers
  were taken are written again only once one in the file is older than half
  its answer's lifetime, at most once an hour (at most 24 such writes a
  day). The grid's shares and the renewable share of the load are not
  counted as a change of an answer: they go into the file with its next
  write (an answer that changed, a service added or removed, a stamp) and
  never cause one, so an answer that comes again unchanged still writes
  nothing. A restart may therefore find older shares or none: the
  renewable share is then asked once at start, the power breakdown with
  the next intensity. After a restart the values are back at once, and no
  service is asked again before its answer expires by the stamp in the
  file.

`backup` copies them all. A `services.json` that cannot be read leaves the
module without services, its health `degraded` with the reason, and the
file untouched; a `cache.json` that cannot be read is ignored.

## Limits

| Limit | Value |
|---|---|
| Weather forecasts, solar forecasts, grids, price zones, web values, AI models, voices | 8, 4, 4, 4, 16, 4, 4 |
| Calendars of an earlier release handed over | those kept, at most 20 |
| Radio stations kept | 50 |
| Stations one search lists | 30 |
| Requests at once | 1; 16 more waiting |
| One request | 10 s to connect, 30 s in all, at most 3 redirects; a search 20 s, `tune` 8 s, a web value's set-up and `fetch` 20 s, an AI model's first question 30 s, a voice's set-up 20 s, `speak` 30 s (less when its deadline is shorter) |
| A server of radio-browser.info | at most 8 addresses tried for one request |
| An answer | MET Norway 512 KiB unpacked, Forecast.Solar 64 KiB, Electricity Maps 16 KiB (an intensity or a power breakdown), Energy-Charts 64 KiB (prices or the renewable share), a web value 256 KiB, ElevenLabs' voices 512 KiB and a clip 2 MiB; radio-browser.info's search 256 KiB, its stream address 8 KiB; the European Central Bank's rates 16 KiB |
| A station | a name of 60 characters, an address of 1,024 (`http` or `https`), tags of 100 |
| Response headers read | 9 named ones, 256 bytes each |
| A forecast kept | 240 points (MET sends about 90), and today's hours that have passed |
| An estimate kept | 200 points, 16 days |
| Prices kept | 72 hours, from the hour before now, each with its four quarters; 576 records of an answer read |
| The renewable share kept | one answer, 400 records read (two days of quarter hours are 192) |
| Exchange rates kept | the European Central Bank's last 10 days |
| A voice | 100 voices of an account (a name of 60 characters), a text of 1,000 characters; clips kept: 8 and 6 MiB together, each 15 minutes after it was last asked for; 4 connections at once to them, 60 s each |
| A web value | an address of 2,000 characters, a field of 200, a header of 1,100, a text of 255 |
| A question to an AI model | 4,000 characters, standing instructions of 500, an answer of 1,000 characters and 1,024 tokens, `max_words` 1 to 300; 5 a minute, the person's daily limit (1 to 1,000), 4 waiting for one model; the command's deadline less a second, at most 45 s; an answer of 256 KiB read; a key of 300 characters |
| An answer's expiry believed | at most 6 hours |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| The weather at events' places | 32 points kept, each its steps up to 10 days ahead (MET's about 90, at most 240), 48 bytes a step: about 140 KiB with MET's answers, at most 360 KiB; 16 requests waiting for MET, each at most 4 s |
| Memory cap | 32 MiB |

## How it is verified

- **Unit tests:** MET symbols to conditions; a forecast in MET's shape to
  every part's values at a fixed time in London (now, the hours, today's
  passed hours kept, tomorrow's precipitation from hourly amounts, a
  six-hourly day's summary and amounts, nothing beyond the forecast); the
  parts moving at the hour and at an earlier midnight (Kolkata, UTC+5:30);
  an estimate in Forecast.Solar's shape (`?time=utc`) at noon, at night and
  the next day; Electricity Maps' answer, and its power breakdown in the
  shape its API reference shows (a share left out, `null`, a text or 140
  none, never 0; 63.4 and 50.6 as 63 and 51; 401 and 403 dropping the
  shares for six hours with "The key does not include the power
  breakdown", 404 too, 429 and other failures keeping them); the shares
  alone (a new breakdown or renewable share beside answers that came again
  unchanged) writing no `cache.json`, and going with a real change; places
  as people write them;
  HTTP dates, `Expires` less `Date`, `Retry-After`; gzip with its CRC and
  size limit; a request's description without its header values; the files
  round trip, unreadable files, `services.json` readable only by its user.
- **End to end, the test acting as the core** against fakes of the three
  services on this machine (plain HTTP, the answers in the services'
  published shapes, MET's gzipped): a place that is not one asked for again;
  the weather added (its kind, maker, 20 parts, suggested name), its values
  (7.5 °C now, rain in four hours, tomorrow's highest); the request's
  address, user agent and gzip; asked again exactly at the 2 s expiry the
  fake gives, with `If-Modified-Since`, and the `304` kept; a solar
  forecast with the weather's place offered, too much power refused, its
  address and values; a wrong key refused and the right one finding a zone
  with one request and 254 g/kWh, the part's `carbon_intensity` and
  `grid_mix`, and the power breakdown asked with the same key (63 %
  fossil-free, 51 % renewable, `fresh`); only the zone and the key kept, no
  names; health; a command refused; a backup; removal; after a restart the
  devices back without names, the values back from the cache, and no
  request made.
- **The weather at an event's place, unit tests:** MET's points to steps
  (hours, the last hour before the six-hourly ones, six hours, the last
  point left out, nothing past the 10 days); an answer cut to the span;
  the point used longest ago let go first.
- **The weather at an event's place, end to end,** the test acting as the
  core against the fake MET: `forecast` offered; refused (-32601) without a
  forecast from MET Norway, and MET not asked; with one, a point's steps
  (21.3 °C now, rain in four hours, hourly then six-hourly, the forecast's
  end), the request's address with two decimals; asked again while MET's
  answer holds, nothing sent; a third decimal refused (-32602) and nothing
  sent; 32 points kept, the first used again still kept, a 33rd letting go
  of the one used longest ago, which MET is then asked for again; no file
  added to the module's folder, and none holding the forecast.
- **Internet radio, unit tests:** parts from uuids; the search form read and
  its path encoded; two stations in the shape radio-browser.info's search
  answered on 2026-11-07, one whose texts are `null`, and three it leaves
  out (no uuid, no name, not an `http` address), at most 30, names cut at
  60 characters; the stream
  address as the directory answered and as its documentation shows it
  (`"ok": "true"`), and refused answers; `stations.json` and an unknown
  format; the order of a server's addresses shuffled, nothing lost.
- **Internet radio, end to end,** the test acting as the core against a
  fake directory on `localhost`, a name with two addresses of which the fake
  listens on one: an empty search asked again; a search and its request
  (path, user agent, `Host` kept); a station kept, the device's kind, maker,
  name and part, its values; a search that finds nothing, a station kept
  already, two more kept; `tune` reporting the new address with the
  command's cause and `confirmed`, and its request; a station the directory
  no longer lists `failed`; 1001, 1002 and 1003; `stations.json` holding
  the directory's words only; health; a station removed; after a restart
  the radio back without its name, with the address last given and no
  request; the radio removed as a device.
- **Prices and web values, unit tests:** Energy-Charts' answer in
  the shape it gave on 2026-11-10 (quarter hours with the zone's
  offset) kept by the quarter beside each hour's mean, an hour with a
  quarter missing (left out, `now` the hour's mean for it), a zone that
  trades hours (each quarter the hour's price, `starts` the quarter's), an
  answer in another unit refused; `now` at 10:15 the 10:15 quarter's price,
  at 10:59 the 10:45 quarter's, moving at 10:15 and not before, the hours
  ahead the means of their quarters all hour long, only `now` sent again
  at a quarter within the hour; a cache written before quarters were kept
  read as hours; the renewable share of the load from Energy-Charts'
  recorded answers of 28 November 2026 (Germany by the quarter hour,
  another country by the hour up to 11:00: at 12:57 the 11:00 share as not now's
  own, after 14:00 none), to whole percent (43.1 as 43), a share above 100 % as 100, a
  record without one left out, an answer not licensed CC BY 4.0 or naming
  no licence not used; Energy-Charts' best guess (`substitute`) not used: a
  marked answer keeping the shares before, none `fresh` (none without
  shares before), a marked record left out; the zones' countries; the person's price with
  and without surcharge and VAT, below zero; the parts beyond the prices
  known without a value (tomorrow before it is published); when the next
  request goes (13:00 Central European time, every 15 minutes to 15:00,
  hourly after, tomorrow's 13:00 once tomorrow is there); the zones and
  the address. A bill in another currency than the euro: each hour at the
  European Central Bank's rate of its day, with the surcharge and VAT, and
  with its currency, rate and the rate's day; at the day
  before's while the day's is not out; at a typed rate, with no day; with
  no rate read, no price and the currency still said. The European Central
  Bank's daily file as recorded for 26 November 2026 (29 currencies, quotes
  of either kind; a file without rates, without a day, with a day not
  written `YYYY-MM-DD` or an error page refused; a rate below zero or a
  currency in small letters left out), and one for Friday 27 November made
  from it with one currency's rate changed: the weekend and the Monday
  before its
  rates keep Friday's, Friday's hours before Friday's rates Thursday's,
  nothing before the first day nor for a currency it does not publish; a day
  read again replaces itself, the last 10 days kept; the day in Frankfurt
  (23:30 UTC on a Friday is Saturday there). When the rates are read: at
  16:30 in Frankfurt on a working day, an hour later while the day's are
  missing, on Monday after a Friday's or over a weekend. The form's 30
  currencies, by name and by code. A web value's field by pointer
  (a number, a text that is a number, a text, true, an object, null, a
  field missing, not JSON) and the whole answer as text; its header's
  rules; the address with a key and the header never in a request's
  description.
- **Prices and web values, end to end,** the test acting as the
  core against fakes on this machine: a price zone Energy-Charts does not
  license not offered and not asked; prices added with the first request's
  answer (0.2867 € for 115 €/MWh, a 0.12 surcharge and 22 % VAT), the
  device's kind, maker, description and 37 parts (`now` with `grid_mix`),
  `now`'s price as a rule reads it, the current quarter hour's (100, 110,
  120 or 130 €/MWh) with `starts` at that quarter, the hours ahead hourly
  means, an hour after tomorrow's start without a value; the renewable
  share of Belgium's load of now's quarter, `fresh`, with one request
  to `/v2/signal?country=be`;
  the request's address and user agent; the form's currencies (30, the euro
  chosen) and "Automatic (European Central Bank)" chosen, the description's
  "0.12 €/kWh", the price's `currency` EUR, and no rates read for euros. A
  bill in another currency: a typed conversion without a rate shows the form
  again; added with the European Central Bank's rates, read from a fake
  serving the recorded file with today's day, its description (the
  surcharge and VAT, and "at the European Central Bank's daily rate"),
  its parts' four values, `now`'s price at that rate with a surcharge above
  2, its `currency`, `exchange_rate` and `exchange_rate_day`, the quarter
  hour's price; at a typed rate, the done text's words for it, no
  `exchange_rate_day`, no second request for
  the rates and the health `ok`; after a restart the price back from the
  rates in `cache.json` and the rates read again. With the rates not to be
  had (404) and none typed: the done text's "follow once the European
  Central Bank's rate is read", the price `unknown`, the `currency` the bill's and
  the health `degraded` with "No exchange rate for …" and the reason. A web
  value with a field that is
  not a pointer refused, then added with its secret header; its value;
  `fetch` reporting the next value with the command's cause and
  `confirmed`, and its request with the header; 1003 and 1002; the secrets
  in `services.json` only and no names; health; after a restart the two
  back from the cache with no request, `now`'s quarter price and share
  among them; a web value removed. A key without the power breakdown
  (403 to it): the intensity 254 g/kWh `fresh`, both shares `unknown`, the
  device online, one request to the breakdown and the health `degraded`
  with "The key does not include the power breakdown (HTTP 403); asked
  again with the first intensity after" six hours on. A key refused
  outright, from a `services.json` without a cache: the one health line
  "Electricity Maps refused the key (HTTP 401)" and no request for the
  breakdown. The expectations are taken from the instant the fake
  answered, so a run across a full hour or a quarter holds. Austria's
  renewable share failing (500): the
  prices `fresh` and online, one request for them, the share `unknown`, the
  health with "The renewable share: Energy-Charts answered HTTP 500". A solar
  forecast's 51 parts and its next hour's `starts`.
- **Claude, unit tests:** a question written as the Messages API takes it
  (the address, `x-api-key`, `anthropic-version` 2026-10-21, `model`,
  `max_tokens` 1,024, effort `low`, the system instructions with the
  person's and the word limit, no sampling setting), and neither the key
  nor the question in the request's description; answers in the API's shape
  read (a thinking block left out, the tokens counted, an answer cut at its
  tokens marked, one all thinking failed, a refusal, an answer kept to
  1,000 characters, a body that is not JSON); every error code's outcome
  and hold (401, 402, 403, 404 held off, 400 not, 429 as `Retry-After`
  says or a minute, 500 and 529 not held, no connection); the models and
  the form's choices; a day's counts starting again at midnight; the key
  never shown.
- **Gemini, unit tests:** a question written as `generateContent` takes it
  (the address with the model, `x-goog-api-key` and not the address for
  the key, `systemInstruction`, `contents`, `maxOutputTokens` 1,024,
  thinking level `LOW`, no sampling setting), and neither the key nor the
  question in the request's description; answers in the API's shape read
  (a thought part left out, the thinking's tokens counted as answered, an
  answer cut at its tokens marked, one all thinking failed, a blocked
  question and a declined answer with their reasons, an answer kept to
  1,000 characters, a body that is not JSON); every error code's outcome
  and hold (a 400 for an invalid key, 401, 403, 404 held off, another 400
  not, 429 a minute without `Retry-After`, 500, 503 and 504 not held, no
  connection); the models of each maker kept apart; a model kept without a
  maker read as Claude, Gemini written with its maker.
- **Gemini, end to end** (`tests/ai.rs`): the `gemini` form and what it
  says; a wrong key refused (Google's 400) and the form back without it;
  the right one added with one first question to a fake of the Gemini API
  (the device's maker, model and description, the request's path, header
  and body); a rule's question answered as the command's result; a 429
  held off; a restart with the model back as Gemini.
- **Claude, end to end** (`tests/ai.rs`), the test acting as the core
  against a fake of the Messages API on this machine that reads the body:
  the form and what it says leaves the home; a wrong key refused and the
  form back without it; the right one added with one first question (the
  device's kind, maker, model, part and description, the first question of
  the day, the request's headers and body); a rule's question answered as
  the command's result after the values, with the rule as their cause, and
  the request with its prompt alone; questions refused before anything is
  sent (no prompt, a blank one, 4,001 characters, 0 or 301 words, another
  argument, another part or command); a 429 failed and the next question
  refused at once until `Retry-After` has passed; a 529 failed and not held;
  a question too slow for its 2 s deadline failed within it; the sixth
  question in a minute refused; a daily limit of one refused at once; a key
  revoked: failed, the health degraded with what to do, the next question
  not sent; the key in `services.json` only, no names, nothing secret in
  the cache; after a restart the day's counts, the model and the last answer
  back, the daily limit still holding, and no request made; removal.
- **A question with an MCP server's tools, end to end** (`tests/ai.rs`),
  against a fake MCP server (a bearer token, a session id, the call's answer
  as an event stream) beside the fake Messages API: a refused header asked
  for again with its status; the server added with its kind, maker and
  tools; a question naming it answered after Claude asked for the tool,
  with the tool's text as the answer, the tools used in the evidence, the
  model's own request with `tools` and `tool_choice`, its thinking sent back
  with the `tool_result`, the call's arguments, and both rounds' tokens
  counted; a server the module does not have refused; the header's value
  in `mcp.json` only, and gone with the server. The same with Gemini
  (`tests/gemini.rs`) against a fake Gemini API: the function offered with
  `toolConfig` `AUTO` in Gemini's own request, its `functionCall` called,
  its part sent back with its `thoughtSignature` and the
  `functionResponse`, and the answer that follows. Unit tests: answers as
  JSON and as events, errors of the protocol, names for the model; Claude's
  and Gemini's offers of tools and their calls read back.
- **The real services with a person's own keys** (`tests/real_keys.rs`, run
  by hand with the keys' folder in `HOMESM_REAL_KEYS`), on 2026-11-11: Claude
  Haiku 5.5 and Gemini 3.5 Flash-Lite set up, answered, and each called a
  tool of an MCP server on this machine and answered from it; both called
  `echo` of the MCP project's reference server ("everything" 2.0.1, whose
  schemas carry `$schema`) with what they wrote; OpenWeatherMap's free
  forecast gave the current hour and tomorrow for London; One Call 3.0
  with a key that has no such subscription was refused (401), the health
  saying so in OpenWeather's words.
- **The real prices, by hand,** on 2026-11-10: with curl, Energy-Charts'
  OpenAPI description (v2.0: the envelope, the zones, CC BY 4.0 for the 15
  zones offered, 2 requests a minute on `/price`, 429 with `Retry-After`,
  404 while tomorrow's prices are not published) and two answers of
  `/v2/price` (two zones, 92 quarter hours, about 7.5 KiB, not
  gzipped, unix seconds accepted as times); then through the module (the
  ignored test `the_real_prices_answer`, from the builder over HTTPS with
  its roots): one zone at 297.88 €/MWh for the hour from 01:00, the mean of the
  four quarters curl showed, and 12 hours ahead known, 24 not yet. On
  2026-11-28: the same test between 12:15 and 12:30 UTC gave
  `now` 0.1896 €/kWh for the quarter from 12:15 UTC (the hour's mean
  0.1936) and the renewable share 27 %, `stale` (that country's figures come
  after the hour);
  with curl, Energy-Charts' OpenAPI description (`/v2/signal`: the
  renewable share of the load, `country`, 20 requests a minute; data CC BY
  4.0 unless an answer's `license` says otherwise; `/v2/ren_share_forecast`
  answered 500) and `/v2/signal` for the 14 countries of the zones, each
  CC BY 4.0 with attribution to energy-charts.info.
- **In rules** (`homesm-rules`' `tests/radio.rs`): the example rule checks
  against a home with a radio and a speaker that plays addresses, needs the
  internet, sends the volume, then `tune`, then `play_url` with the address
  `tune` reported; when `tune` fails it plays the address from before and
  the run ends `finished_with_problems`.
- **The real directory, by hand,** on 2026-11-07 from a PC
  with curl and the module's user agent: `all.api.radio-browser.info` and
  its SRV record named one server (`de1`), whose certificate covers
  `*.api.radio-browser.info`; one search (`name=radio`,
  a country), answered without gzip, 5 stations in about 5 KiB, in
  the shape the tests use; two listens counted (`/json/url/<uuid>`), which
  answer `"ok": true` as a boolean and the resolved address (a station
  listed as `…/high.m3u` gave `…/high`); a uuid it does not know answers 404
  with no body.
- **The radio in a browser,** on 2026-11-07 on a Windows 11 PC, the Windows
  test build with the simulated module's demo home (its speaker plays
  addresses): the online module turned on; on the speaker's page **Radio**
  loaded the picker, which searched the real directory through the module
  over HTTPS with the Windows certificate store (part of a name and
  a country: five stations listed); one tap kept Radio Café and played it: `tune`
  confirmed in 0.3 s ("radio-browser.info gave the stream's address and
  counted the listen"), then `play_url` confirmed by the simulated speaker,
  which then played `http://radio.example:8000/high`, both with the
  person as their cause. In the rule editor, a step that plays an address
  on the speaker offered the station, and choosing it put "Tune in" before
  it; the core's check passed the two steps, and the text view showed them
  as above. Removing the station in the picker removed the radio.
- **The rule engine:** the two example rules check against a weather
  device and are marked as needing the internet; so are a routine that reads
  the weather and the rule that runs it; a rule of the home's own devices is
  not; a recheck clears the mark when the device no longer needs it.
- **The real services, by hand,** on 2026-11-07 from the builder (Debian,
  its `ca-certificates`), through the module itself (the ignored test
  `the_real_services_answer`): one request to MET Norway and one to
  Forecast.Solar for London, over HTTPS with the system's roots and gzip;
  the values arrived (4.6 °C and partly cloudy now, up to 9.5 °C tomorrow,
  41.3 mm on the sixth day, which matches MET's six-hour amounts, 4,801 Wh
  expected today). Before that, with curl: MET's `compact` and `complete`
  (40 KiB and 64 KiB; `Expires` 16 and 31 minutes after the answer) and
  Forecast.Solar with and without `time=utc`, to confirm their shapes and
  headers (`X-Ratelimit-Limit: 12` per hour for the address).
- **On a Windows 11 PC,** the Windows test build with its web UI in a
  browser: the module turned on, a weather forecast and a solar forecast
  added through their forms (the time zone offered was UTC: on Windows
  the module finds no zone name), each fetched over HTTPS with the Windows certificate
  store; the tiles (4.6 °C, partly cloudy with the moon, today's highest and
  lowest; 0 W at night and today's 4,739 Wh) and both device pages (now,
  the next 12 hours, the next 7 days; now, today, tomorrow) shown.
- **Built** for Windows and for small RISC-V boards (musl, through
  zig); the web UI's build within its budgets. The module adds 0.96 MiB to
  the program for RISC-V (release build: 10.27 MiB with it, 9.31 MiB
  without), most of it TLS, which serves every other use of
  rustls in the program as well.
- **Not verified for the radio:** a real speaker or Chromecast playing a
  stream from the directory (none was at hand: the player was the
  simulated one); a server of the directory failing and the next one
  answering for real (the directory has one server now, and the fallback
  is tested on `localhost` only); streams in HLS or AAC on UPnP players;
  the radio on a small board, its memory and its root certificates there; the
  ignored test `the_real_directory_answers`, which was not run.
- **Not verified:** Electricity Maps for real (there is no account): its
  answer and error codes are from its public documentation; the power
  breakdown's address, its fields and their meaning from its API reference
  as search results quote it and Microsoft's connector reference for it
  (Electricity Maps' own pages refused an automated reader), and the
  address answering 401 "Invalid auth-token" without a key; which plans
  include it, and what a key without it is answered (401 or 403 is
  assumed); MET's 429, 403,
  203 and redirects, and Forecast.Solar's 429, which were never seen; a
  small board (no request was made from one; an SMHUB's root certificates
  are known from its firmware's build configuration); memory and CPU on a
  small board; the parts moving on at real hours and
  midnights over a day (tested at fixed times only).
- **Not verified for Claude:** Sonnet 5.5 and Opus 5.5 with Anthropic's
  real API, and its errors (they are from Anthropic's own documentation of
  the Messages API, as of November 2026, and are tested against a fake), so
  a real 429's `Retry-After`; prices as Anthropic lists them, which the
  module does not use; a small board asking Claude, its time and memory.
- **Not verified for Gemini:** 3.8 Flash and 4 Carbon with Google's real
  API, the thinking level `LOW` on them included, and its errors (they are
  from Google's documentation of the Gemini API as of November 2026, and
  are tested against a fake): the shape of a real refused key (Google has
  answered 400 and documents 401) and a real 429's `Retry-After`.
- **Not verified for prices and web values:** tomorrow's prices
  arriving in the afternoon and the look every 15 minutes, against the
  real service (tested at fixed times only), and its 429; a web value
  against a real service; the module on a small board with them.
- **A voice, unit tests:** the account's voices in the shape ElevenLabs'
  API reference gives for `/v2/voices` (names with control characters and
  spaces cleaned, a name used twice numbered, voices without an id or with
  an id that is not one left out, the first 100 of more and that there are
  more); its errors (the `detail` with `message`, a validation error's list,
  a text alone); the requests (the address, `output_format`, the body with
  the model, `Accept`, the key in its header and never in a request's
  description); the device and its voices, before and after they are read;
  MP3 frames and their length (64 and 128 kbit/s, MPEG-2, after an ID3
  tag); byte ranges as speakers ask for them; clips served whole, as a
  range and by `HEAD`, a range that does not fit 416, another token 404, the
  same text found again, at most 8 and 6 MiB, let go after 15 minutes; the
  key in `services.json` and never in the program's own descriptions.
- **A voice, end to end,** the test acting as the core against a fake of
  ElevenLabs on this machine that answers as its API reference shows: a key
  with a space refused at once; a wrong key refused with ElevenLabs' words
  and the form again, without the key; the right key: the voices to choose
  from, with one request (its address, its key, the user agent); the device
  (kind, maker, its voices as its limit, the suggested name, no key) and
  its voice; `speak` in another voice: its request (`POST`, the address with
  `output_format`, the body with the model, `Accept`, the key) and its
  outcome (the evidence, the clip's address and length); the clip fetched
  whole and as a range; the same text again without a request; the
  device's own voice; ElevenLabs' 402 as the reason; 1003, 1002 and 1001;
  the key in `services.json` only and the voices in `cache.json`; after a
  restart the voice back with its voices and no request; the voice removed.
- **Saying it** on speakers is verified with the rule engine's and the
  core's tests: the core against fake modules (the clip made once, each
  speaker's volume, `play_url` with the core's address, the volume back once
  it stopped, the clip passed on whole and as a range to the home network
  only) ([rules](../contracts/rules.md#say-on-a-speaker)).
- **In a browser,** on 2026-11-10: a core in the builder (Linux, a
  development build) with the simulated module's demo home and a simulated
  voice, its web UI in a browser. The voice's page showed **Try a sentence**
  with the players that play addresses and the voice's voices; saying a
  sentence on the living room speaker in another voice ended `confirmed`,
  the speaker's volume back as it was. The core gave the speaker the
  container's own address, and that address answered the clip (`audio/mpeg`,
  8,944 bytes of MP3 frames). In the rule editor a rule with `say` showed
  its sentence ("Say “Good morning. It is ‹now()›.” on Living room speaker
  and TV with House voice in Slow simulated's voice at 40% (tries once more
  after 10 sec)") and its steps for a failure; the text view printed its
  line and read an edited one back; **Say on a speaker** added a step (the
  only voice taken, the speaker and the text asked for), its menu set a
  volume, and the core's check passed it. Run for real, both steps ended
  `confirmed`, one after the other, each with its evidence and the
  speakers' volumes back.
- **Not verified for the voice:** ElevenLabs itself (there is no account:
  its paths, headers, answers and errors are from its API reference, read
  on 2026-11-10, and the fake answers as it shows), and so a real clip's
  encoding, length and the time ElevenLabs takes; a real speaker playing a
  clip through the core (a Sonos speaker, a Chromecast, a Google speaker:
  how each asks for it, `HEAD` and ranges included, and how its state
  leaves `playing` when a clip ends); the module and the core passing a
  clip on a small board, and their memory and CPU there.

## What it does not cover

- Weather warnings (MetAlerts), MET's probability of precipitation (given
  only around the Nordic countries), UV, how warm it feels, forecasts by
  the minute.
- Forecast.Solar with a key: more days, several planes in one request,
  values every 15 minutes, the horizon around the panels.
- Electricity Maps' forecasts (paid plans) and its last 24 hours.
- Energy-Charts' zones licensed for private use only, prices beyond
  tomorrow, and a tariff of the person's own (night rates, hours of the
  network fee): the surcharge is one figure.
- For web values: a request other than `GET`, more than one value of an
  answer, XML and HTML, a redirect to another host (the address it leads
  to is given instead), a login.
- For Claude and Gemini: a conversation (each question stands alone, with no earlier
  question or answer), pictures, documents, web search and tools other than
  an MCP server's; streamed
  answers; other AI services; the cost in money (the device counts tokens,
  which Anthropic's price list turns into money); a key or a limit per
  person; models beyond the three offered.
- For voices: ElevenLabs' other models and a voice's own settings (its
  stability, its speed), a language named by hand, a clip played while it
  is made (it is made whole first), pronunciation dictionaries, more than
  an account's first 100 voices, the characters left on the plan, other
  text-to-speech services, and resuming what a player played before.
- Changing a service's settings: remove it and add it again.
- For the radio: votes for stations, a station's logo, its homepage, what
  plays now (the stream's own metadata; a Sonos speaker reports it as the
  title), lists of the directory's countries, languages and tags, stations
  added to the directory, and more than one radio device.
- The home's own location and time zone: each flow asks, as the module
  protocol does not pass them.
