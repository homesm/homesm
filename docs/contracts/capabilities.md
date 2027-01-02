# The capability catalogue

What a device can be, do and report, in one shared vocabulary. Modules
describe devices with it, the core stores and checks values with it, the UI
draws controls from it, and rules are checked against it. The files are in
[`contracts/capabilities/`](../../contracts/capabilities/), one per capability,
with [`kinds.yaml`](../../contracts/kinds.yaml) and
[`units.yaml`](../../contracts/units.yaml) beside them. Their shape is defined
in [`capability.schema.json`](../../contracts/schemas/capability.schema.json),
[`kinds.schema.json`](../../contracts/schemas/kinds.schema.json) and
[`units.schema.json`](../../contracts/schemas/units.schema.json). Why it is
built this way is in [architecture.md, "The home model"](../architecture.md#the-home-model).

## A capability

| Field | What it holds |
|---|---|
| `id` | the stable name: `onoff`, `level`, `vendor.<maker>.<name>` for a maker's own |
| `title`, `description` | English text; translations live with the UI |
| `status` | `stable` or `deprecated`; a deprecated one names its replacement and the version since when |
| `matter` | the Matter cluster whose meaning it follows: its number and name, a feature, a note on how Matter encodes it |
| `values` | what it reports: id, title, type, unit, range, step, decimals, options; how it changes (`on-change` or `periodic`); whether it is summarised as a `measurement` (mean, min, max), a `total` (sum) or a `net` register (its signed change, [below](#energy-gas-water-and-heat)); whether it is `live` only, never kept ([below](#peoples-positions)) |
| `commands` | what it accepts: id, title, the `feature` a part must list to take it (a blind's `set_tilt` needs `tilt`), typed arguments with units, ranges and whether each is required; `result`, what a confirmed outcome gives back for programs on this machine (a camera's picture address), never shown to people |
| `events` | what happens without a lasting state: a button press, with typed data |
| `features` | optional abilities a device may or may not have: fading, counting presses |
| `category` | `config` or `diagnostic`, kept out of the way on screens and in speech |
| `suggests_kinds` | the kinds a device with it often is; a suggestion, never a decision |

A device part lists the capabilities it has, the features it supports, the
optional values it reports, and its own limits inside the catalogue's (a lamp
from 2,200 K to 4,000 K).

## The rules of the catalogue

- **A published capability keeps its meaning for good.** Fields, values,
  commands and their arguments are never renamed or given another meaning. A
  change is a new capability; the old one is deprecated and keeps working.
- **Additions that change nothing** are allowed in place: a new optional
  value, a new optional argument, a new feature, a new event, a new command
  that only parts with a new feature accept (`media_playback`'s `play_url`
  with the feature `play_url`), and a new option at the end of an
  enumeration that parts report but no command takes (the thermostat's
  `defrosting`). Old modules and rules are unaffected: the core refuses a
  command for a part without the feature it needs (`422
  unsupported_command`, and a module's own check answers 1002), a command
  to a room leaves such parts out, and history keeps an option by its
  place in the list, which a new option at the end does not move.
- **Plain units, one per quantity.** Values are stored and sent in the unit the
  quantity names under `stored` in `units.yaml`: percent, °C, kelvin, lux,
  watt, watt-hour. Modules convert from protocol encodings before they send;
  the UI converts to the person's preference only when it shows a value.
- **Matter's meanings, not Matter's files.** A capability records the Matter
  cluster it corresponds to, so the Matter module and the Matter bridge map
  without loss. Matter's data-model files are not copied into this repository;
  their licence does not allow publishing them.
- **A maker's own feature** goes under `vendor.<maker>.<name>`, with values and
  commands like any other, so it still gets a generic control.
- **Every number has a unit,** every enumeration lists its options or says the
  device supplies them (`options_from_device`), and every range is stated. A
  plain count, such as a helper's number, has the unit `count`. A text's
  limit `max`, where the part gives one, is its longest length in
  characters.
- **A state that changes is something that happened.** A change of an
  enumeration or a true-or-false value that `changes: on-change` (a door
  opens, a thermostat starts heating) is kept in history and listed in the
  activity log. One reported `periodic` (a forecast's weather) is kept in
  history only: it is a reading, not an event.
- **A number kept in history says how it is summarised** (`statistics`):
  a `measurement` (a mean, a minimum and a maximum each period), a `total`
  (what it counted each period, by the rules for totals,
  [architecture](../architecture.md#totals)) or a `net` register (one that
  rises with what goes in and falls with what comes out: its signed change
  each period, by the rules for totals except their drop rules,
  [below](#energy-gas-water-and-heat)).
- **A position is live only.** A value marked `live` (where a radar sees
  someone, where a tracker or a car is on the map) may change many times a
  second and says where a person is: a module sends it at most 5 times a
  second per device and the core passes it to screens at the same pace,
  the latest of each value, and it is never kept: not in history, the
  activity log, the last values in `state.db` or a backup. No rule uses
  it; rules see where people are through the zones the core works out from
  it ([below](#peoples-positions), [below](#where-things-are)).
- **Instants, durations and times of day travel as text:** a value of type
  `instant` as an RFC 3339 time (`2026-11-07T21:30:00.000Z`), a value of type
  `duration` as an ISO 8601 duration (`PT10M`), a value of type
  `time_of_day` as a local time in the home's time zone (`07:30`, or
  `07:30:15`), in readings from modules as in the API and in commands' arguments.
  (Times of messages in the module protocol, such as a reading's `at`, are
  milliseconds: `common.schema.json#/$defs/instant`.)

## Kinds

`kinds.yaml` lists the kinds a device or a part is declared as. A kind decides
how a device is shown, grouped and named in speech. It records the Matter
device types that declare it and the capabilities such a device typically has.
A kind marked `protected` (locks, alarms, garage doors, gates) needs a
person's confirmation for commands that come from an AI client, and is marked
in rules. The home's own screens ask before such a command too; that is the
screen's part, and a command carries no mark of it: what a person or a token
may do is decided by its rights.

## The catalogue

What households own most: lights, plugs, sensors and buttons; blinds, heating, locks, fans and air quality; the home's meters of electricity, each way, and of gas, water and heat, a home battery, a solar inverter and a heat pump; media players and robot vacuums; appliances that run programs; the router, its internet line, the devices it lets on the network, access points and switches; a NAS, a UPS and a DNS filter; the gateways that connect radio networks (a network coordinator, a hub), their radios and the programs on a hub; remotes' buttons a hub has learned; the home's own helpers and lists; each home's figures of its energy as a whole; and the machine HomeSM runs on. Online services that need no device add the weather, a solar forecast, the grid's carbon intensity and how much of its electricity is fossil-free or renewable, electricity prices, radio stations, a calendar, a value from a web address, an AI model that answers questions and a voice that speaks on the home's speakers. Tools on the home network add whether a machine answers, waking it, and the speed of the home's internet.
Messages go out to places outside HomeSM: chats, channels, rooms, mailboxes and web addresses; topics on a message broker carry them both ways.

| Capability | Title | Matter cluster | Values, commands, events |
|---|---|---|---|
| `onoff` | On and off | On/Off (0x0006) | on; turn_on, turn_off, toggle |
| `level` | Brightness or level | Level Control (0x0008) | level; set_level |
| `color_temperature` | White colour temperature | Color Control (0x0300) | kelvin; set_color_temperature |
| `color` | Colour | Color Control (0x0300) | color; set_color |
| `light_effect` | Light effect | none | effect, speed; set_effect, stop_effect |
| `stored_scenes` | Scenes stored in the device | Scenes Management (0x0062) | current; recall |
| `temperature_measurement` | Temperature | Temperature Measurement (0x0402) | temperature |
| `humidity_measurement` | Humidity | Relative Humidity Measurement (0x0405) | humidity |
| `illuminance_measurement` | Light level | Illuminance Measurement (0x0400) | illuminance |
| `occupancy` | Presence in a room | Occupancy Sensing (0x0406) | occupied |
| `contact` | Open or closed | Boolean State (0x0045) | open |
| `water_leak` | Water leak | Boolean State (0x0045) | leak |
| `battery` | Battery | Power Source (0x002F) | level, low, voltage: a device's own battery; a home battery's store is `energy_storage` |
| `button` | Button | Switch (0x003B) | events: pressed, multi_pressed, long_pressed, released |
| `power_measurement` | Power | Electrical Power Measurement (0x0090) | power (W, positive into the part, below zero out of it, [below](#energy-gas-water-and-heat)), voltage, current |
| `energy_meter` | Energy | Electrical Energy Measurement (0x0091) | imported, exported (Wh, totals: the energy into the part and out of it), net (Wh, a net register: both ways in one, [below](#energy-gas-water-and-heat)) |
| `energy_storage` | Energy storage | Power Source (0x002F) of the Battery Storage device type (0x0018) | level (%), capacity (Wh, usable), state (charging, discharging, idle, full, empty, fault), reserve (%, kept for a power cut), mode (the maker's, as text): a home battery's store ([below](#energy-gas-water-and-heat)) |
| `gas_meter` | Gas meter | none | volume (L, a total), energy (Wh, a total, from a meter that counts gas in kWh), flow (L/min) |
| `water_meter` | Water meter | none | volume (L, a total), flow (L/min), temperature (°C) |
| `heat_meter` | Heat meter | none | energy (Wh, a total), power (W), volume (L, a total), supply_temperature, return_temperature (°C), flow (L/min) |
| `identify` | Identify | Identify (0x0003) | identify |
| `signal` | Signal | none | strength, quality |
| `choice` | Choice | Mode Select (0x0050) | option; choose |
| `window_covering` | Blind, curtain or shutter | Window Covering (0x0102) | position, tilt, moving; open, close, stop, set_position, set_tilt |
| `thermostat` | Thermostat | Thermostat (0x0201) | setpoint, mode, action (idle, heating, cooling, fan, drying, defrosting, preheating); set_setpoint, set_mode |
| `lock` | Lock | Door Lock (0x0101) | state; lock, unlock |
| `fan` | Fan | Fan Control (0x0202) | speed, mode; set_speed, set_mode |
| `co2_measurement`, `pm25_measurement`, `pm10_measurement`, `tvoc_measurement` | Carbon dioxide, fine particles, particles, volatile organic compounds | the concentration measurement clusters (0x040D, 0x042A, 0x042D, 0x042E) | co2 (ppm), pm25 and pm10 (µg/m³), tvoc (ppm) |
| `air_quality` | Air quality | Air Quality (0x005B) | level |
| `pressure_measurement` | Air pressure | Pressure Measurement (0x0403) | pressure (hPa) |
| `valve` | Valve | Valve Configuration and Control (0x0081) | state, level; open, close, set_level |
| `vehicle` | Car | none | charge_level, fuel_level, range (m), charging (disconnected, plugged, charging, complete, stopped, error), charge_power, charge_limit, charge_ends_at, latitude, longitude (both live, [below](#where-things-are)), locked, doors_open, windows_open, climate, inside_temperature, odometer (m), each where its source gives it; lock, unlock (feature `lock`), start_charging, stop_charging (`charging`), set_charge_limit (limit 50–100 %; `charge_limit`), climate_on, climate_off (`climate`): a car through its maker's service, an aggregator or a box in it; the kind `car` is protected |
| `ev_charger` | EV charger | Energy EVSE (0x0099) | state (available, preparing, charging, suspended_by_car, suspended_by_charger, finishing, reserved, unavailable, faulted), plugged, power (W), session_energy (Wh, the current or last session), energy (Wh, a total in statistics), current_limit (A), mode (the source's own, as the part's limit: evcc's off, now, minpv, pv), each but the state where its source gives it; start, stop; set_current_limit (6–32 A; feature `current_limit`), set_mode (`modes`), disable, enable (`availability`): a wallbox or one of its connectors, through OCPP or a charging manager; the car's charge is the car's (`vehicle`) |
| `siren` | Siren | none | active, tone; start (duration, tone), stop; feature tones |
| `alarm_panel` | Alarm system | none | state; arm, disarm; event triggered |
| `media_playback`, `volume` | Playback, volume | Media Playback (0x0506), Level Control | state, title, artist, album, art (the album art's address); play, pause, stop, next, previous, play_url (feature `play_url`); volume, muted; set_volume, mute |
| `media_library` | Media library | none | items (the entries of its top folder): a media server's music, films and pictures, browsed folder by folder through the API and played with `play_url` |
| `vacuum` | Robot vacuum | RVC Run Mode (0x0054) | state, error, fan_speed, water_level, mop_mode (each of the robot's own levels); start, pause, return_to_dock, clean_rooms (feature `rooms`), set_fan_speed, set_water_level, set_mop_mode (features of the same name) |
| `operational_state` | Appliance program | Operational State (0x0060) | state (off, idle, delayed, running, paused, action_required, finished, error), program, phase, ends_at, progress, remote_start, error; start (program; feature `remote_start`), pause (feature `pause`), resume (a program paused on the appliance too), stop (feature `stop`); events finished, alert (text): a washing machine, a dryer, a dishwasher, an oven, a coffee maker |
| `internet_connection`, `data_rate` | Internet connection, data rate | none | state (connected, connecting, disconnecting, disconnected, unconfigured), external_address · received, sent (bit/s, the average since the reading before) |
| `smoke`, `carbon_monoxide` | Smoke, carbon monoxide | Smoke CO Alarm (0x005C) | detected |
| `infrared` | Infrared button | none | send (repeat); event received: a remote's button a hub or a universal remote learned, one part per button |
| `radio_button` | Radio remote button | none | send (repeat): a 433 or 315 MHz radio remote's button a universal remote learned, one part per button |
| `number` | Number | none: a helper's, or one a device or a program offers | value (its lowest, highest and step as limits); set_value, increment, decrement (by) |
| `timer`, `flag` | Timer, true or false | none: the home's own helpers | state, ends_at, remaining; start, pause, cancel; event finished · on |
| `text` | Text | none: a helper's, or one a device or a program offers | text (its longest length as the limit `max`); set_text |
| `date_time` | Date and time | none: a helper | one of date (an instant: the start of the day), time (a time of day), at (an instant); set with the argument of the same name |
| `push_button` | Button on the screen | none: a helper's, or one a device or a program offers | last_pressed; press; event pressed |
| `counter` | Counter | none: a helper | count (its lowest, highest and step as limits); increment, decrement (by), reset |
| `figure` | Worked-out number | none: a helper's formula | value, a plain number |
| `workday` | Workday | none: a helper ([API](api.md#workdays-and-holidays)) | today, tomorrow (true or false), holiday (today's public holiday, empty on other days), next_holiday, next_holiday_on |
| `alarm` | Wake-up alarm | none: a helper ([API](api.md#a-wake-up-alarm)) | state (off, ringing, snoozed), next (the next ring), ahead (minutes before it), why (time, early_event), snoozed_until, skip_next; snooze, stop, skip (skip_next), ring: one person's alarm that follows their calendar, with nothing of its events |
| `state_time` | Time in a state | none: a helper ([API](api.md#helpers-over-a-stretch-of-time)) | time (s), share (%), count: how long a value was in some states over a stretch of time, and how often it came into them |
| `surplus` | Surplus manager | none: a helper ([API](api.md#the-surplus-manager)) | power (W, the surplus now: returned to the grid, plus the batteries' charge at or above the helper's minimum, less its margin; below zero while the home draws), active (the loads it runs) on its part `main`; reason (surplus, daily, off, held, stale) beside `onoff`'s on on each load's part `load_<n>`: the home's loads switched on its spare power, in their order |
| `list` | List | none: the home's own lists | open, due; add (text, due, due_in), mark_done (text); events item_added, item_done, item_due, each with the item's text |
| `processor`, `memory`, `storage`, `uptime` | Processor, memory, storage, running time | none | usage, load_1, load_5, load_15 · used, total, usage · free, used, total, usage · since |
| `network_link` | Network connection | none | medium (ethernet, wifi, usb, mobile, other), speed (bit/s), address |
| `network_radio` | Network radio | none | role (zigbee_coordinator, zigbee_router, zigbee_hub, thread_radio, thread_border_router, zwave_controller, other), in_use, used_by, address; event crashed: a radio chip of a gateway or a hub |
| `program` | Program | none | state (running, starting, stopping, stopped, failed), version; start, stop (feature `control`): an app or a service on a hub |
| `restart` | Restart | none | restart: a device, a radio in it or a program on it |
| `weather` | Weather | none | condition, starts, temperature, temperature_max, temperature_min, humidity, wind_speed, wind_direction, pressure, precipitation, cloud_cover, daylight: one part for now, one per hour and per day ahead |
| `rain_radar` | Rain radar | none | rain (within 2 km), distance (to the nearest rain, up to 25 km), frame (when the radar's picture was taken): a home's rain radar, kept by the core ([below](#the-rain-radar)) |
| `solar_forecast` | Solar forecast | none | power, energy, energy_remaining, peak_power, peak_at, starts: parts for now, each hour ahead, today and tomorrow |
| `carbon_intensity` | Carbon intensity | none | intensity (g/kWh) of the grid's electricity now |
| `grid_mix` | Grid mix | none | fossil_free (%, renewables and nuclear), renewable (%), each where its source gives it: the shares of the grid's electricity now, with the source named in the device's description; a share not known has no value, never 0 |
| `electricity_price` | Electricity price | none | price (in its currency per kWh, `money_per_kilowatt_hour`: what a kilowatt-hour from the grid costs the home, surcharge and VAT included), starts, currency (ISO 4217; EUR when left out), exchange_rate (what 1 EUR was in the currency, for a price converted from euros), exchange_rate_day (the European Central Bank's day of that rate; none for a typed rate): one part for now, which follows the market's quarter hours (its price that quarter's, `starts` the quarter's start; a zone that trades hours gives the hour's price for each quarter), and one per hour ahead, each the mean of its hour's quarters |
| `home_energy` | The home's energy | none | energy_today, energy_month (Wh, measured and estimated together), cost_today, cost_month (the energy's, without the standing charges, in `money`), currency, above_usual (%, may be below zero), always_on (W), always_on_estimated, meters_silent, price_now (per kWh), active_alerts, water_continuous_minutes (min); optional, where the home has the thing: capacity_peak, capacity_projected, capacity_threshold (kW), phase_load (%), solar_vs_forecast (%), budget_left, budget_projected (`money`): a home's figures as a whole, on the core's Energy device of each home ([below](#the-homes-energy-device)) |
| `calendar` | Calendar | none | event (what happens now), next_event, next_starts, today (texts; several titles joined with ", "); events started, ended, soon, each with the event's title as text and its facts; add_event (title, starts, ends or duration, all_day; event, unique, people, place, place_zone, tags, reminders, zone, notes, repeat, except, status, busy, private, copy_of; its result `event`, the id the calendar gave the new event), remove_event (title, starts; event, occurrence, scope) with the feature `write`; change_event with the feature `change`; events added, changed, removed and reminder with the feature `track`; write_failed from a synced calendar that takes writes |
| `reading` | Reading | none | one of number (a plain number), ratio, temperature, length, time, speed, pressure, power, energy, voltage, current, frequency, volume, volume_flow, mass, illuminance, concentration, mass_concentration, data, angle, irradiance, sound_level, signal (each in its quantity's stored unit), count_total, length_total, time_total, volume_total, energy_total (totals the device counts, which may also start again or go back), text: a value no other capability names, the part's label saying what it is |
| `web_value` | Value from the web | none | text (at most 255 characters), number (a plain number, none when the value is not one); fetch: a value read from an address a person gave |
| `language_model` | AI model | none | answer (the last one), model, requests_today, daily_limit, input_tokens_today, output_tokens_today; ask (prompt, max_words, tools; result answer): an AI model that answers a question in words, such as Claude, calling the tools of the MCP servers `tools` names |
| `mcp_tools` | MCP tools | none | tools (how many), names (the first 255 characters): an MCP server of the person's own whose tools an AI model may call ([online services](../modules/online.md#mcp-servers-tools-for-an-ai-model)) |
| `speech` | Speech | none | voice (the part's own, of the options its limit `voice` lists); speak (text of at most 1,000 characters, voice), whose result is the clip's address on this machine and its length: a voice that turns text into speech ([below](#speech)) |
| `target_position` | Position of someone moving | none | present, x, y (m from the sensor), speed (m/s), all four live; field (°), range (m): one part per person a radar follows ([below](#peoples-positions)) |
| `presence` | Presence of a tag | none | present; distance (m, a rough estimate from the signal); away_after (how long the module waits without hearing it before present turns false, a duration): a tag or a phone, which may be a person's source of presence ([API](api.md#people-and-presence)) |
| `location` | Where it is | none | latitude, longitude (°), accuracy (m), all three live: a tracker, a mower or the phone app on the map, which may be a person's source of presence; the core works out the zone it is in ([below](#where-things-are)) |
| `printer` | Printer | none | state (idle, printing, stopped), reasons (what needs attention, in plain words), pages (printed since it was made, where it tells) |
| `supply_level` | Supply level | the resource monitoring clusters (0x0071, 0x0072 and others) | state (ok, low, empty), level (%, the share left): a printer's ink, toner or drum, a filter |
| `tv_remote` | TV remote | Keypad Input (0x0509); Application Launcher (0x050C), Media Input (0x0507) | app, input; press (key), launch (app, feature `apps`), choose_input (input, feature `inputs`) |
| `command_line` | Command | none | exit_code, output (the last run's first 255 characters); run (input; result exit_code and output) with the feature `run`: a program on this machine the commands module runs ([commands](../modules/commands.md)) |
| `data_export` | Data export | none | state (writing, catching_up, waiting, refused), written (lines since the module started): an export of readings to a database of one's own ([InfluxDB export](../modules/influxdb.md)) |
| `web_request` | Web requests | none | last_status; request (method, path, body, content_type, headers; result status and body): a web service of the person's own that rules send requests to ([messages](../modules/messages.md#a-web-service-for-rules)) |
| `messaging` | Messages | none | send (text, title, importance, button_1 to button_3, reference, picture); events answered (button, text, by, reference) and command (text, args: what follows it, by: a command of the chat's own); features buttons, replies, pictures, commands: a chat, a channel, a room, a mailbox or a web address outside HomeSM |
| `message_topic` | Message topic | none | text (the last message), number, dropped; publish (text, retain; feature `publish`); event received (text, topic): a topic on a message broker, such as an MQTT topic |
| `radio_station` | Radio station | none | url (the stream's address), codec, bitrate (bit/s); tune: one part per station a home keeps |
| `camera` | Camera | Camera AV Stream Management (0x0551); its detections as Zone Management (0x0550) | motion, person, vehicle, animal (each where the camera reports it, true while it detects it); stream, small_stream (RTSP, RTSPS, or HTTP(S) for MJPEG or HLS, without a login); snapshot (result picture, a still picture's address on this machine) with the feature snapshot |
| `network_access` | Network access | none | allowed; allow, block: whether the router or Wi-Fi system lets a device on the home network, kept by the router |
| `network_clients` | Connected devices | none | count: the devices connected through an access point, a switch or a router now |
| `internet_line` | Internet line | none | state (up, starting, down), download_rate, upload_rate (bit/s, the speeds the line was agreed at): a router's DSL, cable or fibre line |
| `storage_health` | Disk health | none | state (healthy, attention, degraded, repairing, failed): a disk, or a volume made of disks |
| `shutdown` | Shut down | none | shut_down: a machine that stays off until its power button or Wake on LAN starts it; screens ask first |
| `ups` | Uninterruptible power supply | none | state (on_mains, on_battery, low_battery, bypass, off), runtime (s), load (%), replace_battery; events on_battery, on_mains, battery_low; its charge is `battery`, its power `power_measurement` |
| `dns_queries` | Name lookups | none | queries, blocked, blocked_share (%), response_time (s): a DNS filter's figures over its own period |
| `speed_test` | Internet speed | none | download, upload (bit/s), latency, jitter (s), running; run: a test of the home's internet against a test server |
| `reachability` | Answers on the network | none | reachable, round_trip (s), loss (%): whether a machine at an address answers an ICMP echo |
| `wake_on_lan` | Wake on LAN | none | wake: a magic packet for the machine's MAC address; confirmed only where the part also has `reachability` |

**Remotes.** A remote that sends commands to lamps (on, off, brighter,
dimmer) is described like any button: each of its buttons is a part (`on`,
`off`, `up`, `down`, or `button_1`…) with the `button` capability, and a
command it sends becomes that part's event (`pressed`, `long_pressed`,
`released`). Rules then decide what a press does; the module never passes
the remote's command on to a lamp by itself.

**Forecasts.** A value holds one reading, so a forecast is a device with one
part per stretch of time, each with the same capability: `now`, `hour_1` to
`hour_12` (the hours after the current one), `today`, `tomorrow` and `day_2`
onwards for the weather; `now`, `hour_1` to `hour_48`, `today` and
`tomorrow` for a solar forecast; `now` and `hour_1` to `hour_36` for
electricity prices. Every hour has `starts` (prices' `now` too: the start
of its quarter hour), so that "the cheapest three hours" or "the sunniest
hours" are found the same way whatever the device. A part moves on with
the clock: at each full hour `hour_1` takes the next hour's forecast, at
midnight `tomorrow` becomes `today`, and prices' `now` takes each quarter
hour's price as it begins. So a rule names what it means ("rain this hour": `now`'s
precipitation; "tomorrow's highest temperature": `tomorrow`'s
`temperature_max`), and a screen draws the hours and days in the order of
their `starts`. A part lists the optional values it has: an hour has
`temperature`, a day `temperature_max` and `temperature_min`, and the
weather's now has no `starts`. An hour the service has no figure for yet
(tomorrow's prices before they are published) has no value. Forecast values
have no statistics: summarising what was expected says nothing;
`carbon_intensity` and `grid_mix`, which are what the grid did, have them.

**Calendars.** A calendar is a device of kind `calendar` with one part,
`main`, with `calendar`: one kept in HomeSM, one synced with a person's
Google, Microsoft or CalDAV account, or one read from a link that shares it
([API](api.md#calendars)). Its values are texts: `event` the titles of what
happens now, `next_event` and `next_starts` the next to begin, `today`
the titles of the day's events; each is no value when there is nothing. An
all-day event is on from midnight to midnight. The core works every
calendar's values and its `started`, `ended`, `soon` and `reminder`
out from its index, at their exact times, for every calendar alike.

- **An event's data** carries the event's title in its `text`, as a list's
  events carry an item's text, and its facts beside it: `event` (its id in
  the calendar), `occurrence`, `starts`, `ends`, `all_day`, `place`,
  `people` (person ids separated by commas), `tags` (separated by
  commas), `busy`, `private`, `kind` (`event` or `holiday`) and `origin`
  (the rule that wrote it). Where the event is not `full` for the whole
  household, or is private, its data in the activity log, on the topics,
  in history and in the values keeps only `event`, `occurrence`, `starts`,
  `ends`, `all_day`, `busy`, `private` and `kind`: `text` is "(private
  event)", and `place`, `people`, `tags` and `origin` are left out. An
  event the core cannot place (a module's event for an occurrence it does
  not hold) is taken as private. The activity entry of a calendar command
  (`add_event`, `change_event`, `remove_event`) is kept the same way: its
  `args` keep only times and ids, and its text names no title. A rule
  reads event data at the level of the person who saved the rule
  ([API](api.md#owners-levels-and-rights)). `soon` comes the time chosen
  for the calendar before an event begins; `reminder` when one of an
  event's own reminders is due (`minutes` before it starts). A copy of a
  HomeSM event in another calendar (`copy_of`) has none of `started`,
  `ended`, `soon` and `reminder`: its original has them. An event two
  calendars hold of their own (one iCalendar UID) has them on each
  calendar's device, so a trigger on either device's event fires; a
  calendar trigger that watches both fires once for it
  ([rules](rules.md#calendars-in-rules)), and a person's views show it
  once, with the other calendar in `also_in` ([API](api.md#calendars)).
- **Feature `write`**: `add_event` puts an event in it, from `starts` to
  `ends` or for `duration` (an hour when neither is given), or over whole
  days in the calendar's time zone with `all_day`; with `people`, `place`,
  `place_zone`, `tags`, `reminders`, `zone` (its own time zone), `notes`,
  `repeat` (an RRULE), `except` (the starts of the occurrences it leaves
  out, separated by commas), `status`, `busy` and `private` as given; with
  `event`, the id it gets, so that the same add twice adds once; with
  `unique`, only when the calendar has no event of that title at that
  start, writes still on their way included ("find or add"); with
  `copy_of`, as a copy of that HomeSM event, kept in step with it, its
  `private` included. `remove_event` takes out the event of that title
  that begins at `starts`, or else the next of that title not yet over;
  with `event`, that event by its id, `title` then ignored (any text, an
  empty one included: the rule check fills it for a step that removes by
  id), and with `occurrence` and `scope` (`this`, `following`, `all`) one
  occurrence or that one and those after it. The core sends `event`,
  `occurrence`, `scope`, `unique`, `except`, `private` and `copy_of` only
  to a part that also lists `change`, and refuses them for a part with
  `write` alone (`unsupported_command`), so a module that knows only
  `write` never takes a whole series for one occurrence, nor writes a
  private event without its mark. `copy_of` is the core's own: it sends it
  for an event's "Also in", and refuses a command from a person, a rule, a
  routine or an assistant that carries it (`forbidden`).
- **Which events a command reaches.** A command matched by title (`unique`,
  `remove_event` by title, `change_event` with `find`) or by id (`event`,
  for `add_event` too) sees only the events the person behind it may
  change: the rule's saver, the assistant's person, the API's person. An
  event they see below `full`, one capped by `private`, and a meeting of a
  synced calendar are as if absent: `unique` adds beside it, and a match by
  title or id finds nothing (`not_found`, answered by the core before it
  sends anything). So a command never tells whether a title it may not see
  is there.
- **Feature `change`**: `change_event` changes the event `event`, or the
  one of the title `find` that begins at `at` (else the next of that
  title not yet over): each field given (`title`, `starts`, `ends` or
  `duration`, `all_day`, `people`, `place`, `place_zone`, `tags`,
  `reminders`, `zone`, `notes`, `repeat`, `except`, `status`, `busy`,
  `private`) replaces its own, for `occurrence` and `scope` as
  `remove_event` takes them. A
  synced calendar's module refuses a change or removal of a meeting with
  1007 (`meeting`), since a write could send mail to its attendees; a
  calendar kept in HomeSM changes a meeting like any event.
- **Feature `track`**: `added`, `changed` (`changed`: the fields that
  changed, separated by commas) and `removed` happen when the calendar's
  store takes such a change, never when an occurrence only comes into the
  stretch the index holds or leaves it: a full sync, a sign-in again, a new
  day and a calendar moved to another module fire none. A change to a copy
  of a HomeSM event is a change of the original and fires the original's
  `changed`; the copy fires nothing of its own.
- **Who declares what.** A calendar kept in HomeSM has `write`, `change`
  and `track`; a synced calendar that may be written `write` and
  `change`, and `track`; a link `track`. A Google or Microsoft calendar
  declares `write` and `change` from its linking, though its account
  allows reading only until its owner gives the permission to write: until
  then its module refuses a write (1007, `account_write_needed`) and the
  core refuses it first, from the calendar's `calendar.state`. A calendar
  its account can never write (`write` `none`: one shared with it to read
  only) declares `track` alone, as a link does. A command is `confirmed` when
  the calendar has the change; a synced calendar's write ends `stored`:
  its module holds it durably and writes it into the account when it can,
  and sends `write_failed` (`event`, `occurrence`, `op`, `reason`) when it
  gives one up after 24 hours.

**A reading.** `reading` holds what a device reports that no other
capability names: a car's range, a boiler's flow temperature, a filter's
hours left, a status word. A part has one reading; its label says what it
is, and the value it reports says what kind of quantity it is, in that
quantity's stored unit like every other value (a range of 250 km is
`length` 250,000 m, shown as 250 km). So rules compare it with units, its
history has a mean, minimum and maximum, or for a total the amount each
hour, and nothing about it differs from any other capability's value. A
module uses it only for what has no capability of its own: a room's
temperature is `temperature_measurement`, a plug's power
`power_measurement`, a gas meter's volume `gas_meter`. `volume_total` is
for a volume whose medium is not known; `energy_total` for an energy whose
medium is not known, for electricity a module never gives
`energy_meter`'s `imported`, as it is no energy drawn or counts it again
(energy given out, a battery's charge named among another device's totals,
a count of a period, a phase's share beside a total of the whole:
[modules](../development/modules.md#energy-totals)), and for heat or gas
energy that is no meter's total (a day's heat, a total that may go down).
`heat_meter`, `gas_meter` and `water_meter` are for every meter of heat,
gas or water a module reads, whether the device tells its medium (the P1
reader's M-Bus meters, Z-Wave's meter types, BTHome's gas and water) or
the module reads it from a total's device class and words (ESPHome's
sensors, the MQTT discovery format: a heat pump's "Heat pump heat
energy" beside its draw is its heat meter's). Zigbee2MQTT's heat meters
are the one exception: their heat, water, temperatures and flow are
readings. A
home battery's own part, with `energy_storage`, has its charge and
discharge as its `energy_meter`'s `imported` and `exported`
([below](#energy-gas-water-and-heat)).

**A value from the web.** `web_value` is one value read from an address
of the person's own: `text` always, `number` when the value is a number.
`fetch` reads the address now and ends `confirmed` once the value is
reported, `failed` with the reason otherwise.

**An AI model.** `language_model` is an AI model reached through a
service, Claude or Gemini with the person's own key ([online services](../modules/online.md#claude-an-ai-model)),
a device of kind `ai_model`. `ask` sends `prompt` (at most 4,000
characters) and nothing else of the home, with `max_words` when the answer
should be short; it ends `confirmed` with the answer as its result
`answer`, at most 1,000 characters, which the core gives to the rule that
asked ([the step `ask_ai`](rules.md#then-steps)), and `failed` with the
reason otherwise. It is never sent again by itself: each question costs
the person money. The answer is also the value `answer`, with the
command's cause, so a page shows it. The service bills by tokens, so the
values say what was used today, from midnight on the machine's clock:
`requests_today` (questions sent), `daily_limit` (the most it sends in a
day), and the tokens the service counted (`input_tokens_today`,
`output_tokens_today`); a question beyond the day's limit, or beyond a few
in a minute, fails at once, unsent. `model` names the model that answers.

**Appliances.** A washing machine, a dryer, a dishwasher, an oven or a
coffee maker that a maker's cloud reports (kinds `washer`, `dryer`,
`dishwasher`, `oven`, `coffee_maker`) has `operational_state` on its
part `main`. `state` is `off`, `idle` (on, no program running),
`delayed` (a program waits for the time it was set to start), `running`,
`paused`, `action_required` (it waits for someone: a door to close, salt
to be added), `finished` (the program ended and nobody has opened it since)
or `error`, with `error` saying in the maker's words what is wrong.
`program` is the program chosen or running, of the appliance's own (the
part's limit `program`, named as the maker names them: "Cotton", "Eco
50°"), `phase` the stretch of it (rinsing, drying), `ends_at` when it is
expected to end, sent again when that moves by a minute or more, and
`progress` how far it is. `remote_start` says whether the appliance allows
a start from afar now: most makers allow it only after someone pressed its
own button for it, so `start` (feature `remote_start`) fails with the
maker's reason while it is false. `finished` happens as a program ends,
`alert` when the appliance asks for something, with its words in `text`
("Rinse aid nearly empty", "Drip tray full"). Its door is a part `door`
with `contact`; a fridge's compartments are parts with
`temperature_measurement` and `contact`; a hood has `fan` and a light.

**Robot vacuums.** `vacuum`'s `state` says what the robot does and
`error` what stops it, in the maker's words ("Main brush jammed"). Its
levels are its own: `fan_speed` (quiet, balanced, turbo, max), `water_level`
(the mop's water) and `mop_mode` (how it mops), each listed in the part's
limit of the same name and set with its command. `clean_rooms` cleans the
rooms of the robot's map that `rooms` names, joined with commas
("Kitchen, Hall"), each one of the part's limit `room`. Its brushes and
filters are parts with `supply_level`, its battery `battery`.

**A TV's remote.** A television or a streaming box that is controlled over
the network has `tv_remote` beside `onoff`, `volume` and, where it reports
what plays, `media_playback`. `press` presses one of its keys: the
catalogue lists every key (`up`, `down`, `left`, `right`, `ok`, `back`,
`home`, `menu`, `info`, `guide`, `exit`, `channel_up`, `channel_down`,
`previous_channel`, `digit_0` to `digit_9`, `play`, `pause`, `play_pause`,
`stop`, `rewind`, `fast_forward`, `next`, `previous`, `record`,
`volume_up`, `volume_down`, `mute`, `power`, `input`, `red`, `green`,
`yellow`, `blue`, `subtitles`), and the part's limit `key` lists those the
device takes. A press is never confirmed by a state: the device only
acknowledges it. With the feature `apps`, `launch` opens one of the apps
in the limit `app` and the value `app` says which app is in front; with
`inputs`, `choose_input` chooses one of the inputs in the limit `input`
(an HDMI port, the TV's own tuner) and the value `input` says which one the
TV shows. Apps and inputs are named as the device names them ("Netflix",
"HDMI 1"); `app` and `input` are no value while the TV shows something
else or is off.

**Internet radio.** The radio stations a home keeps are the parts of one
device of kind `radio`, each with `radio_station`; the part's label is the
station's own name in the directory it comes from. `url` is the address of
the station's stream, which a media player with the feature `play_url`
plays: a rule sends `tune` to the station, then `media_playback`'s
`play_url` to the player with the station's `url` as its argument
([`radio-in-the-morning`](../../contracts/examples/rules/radio-in-the-morning.rule.json)).
`tune` asks the directory for the address again, which the directory
counts as someone starting to listen; it ends `confirmed` once the address
is reported, and `failed` when the directory cannot be reached, with the
address it gave before kept. `codec` (`MP3`, `AAC`) and `bitrate` are what
the directory found when it last checked the stream.

**Media libraries.** A media server on the home network (kind
`media_server`, a NAS's DLNA server) has a part with `media_library`; its
one value, `items`, is how many entries its top folder holds. Its folders
are not values: a screen browses them a page at a time
([API](api.md#a-media-library)), and an entry it plays goes to a media
player with the feature `play_url` as `media_playback`'s `play_url` with
the entry's address.

**Cameras and doorbells.** A camera (kind `camera`) or a doorbell with a
camera (kind `doorbell`) has a part `main` with `camera`, which lists the
detections the camera reports among its values: `motion` (something moves
in the picture) and, where the camera recognises them itself, `person`,
`vehicle` and `animal`. A detection is a state, true from when the camera
detects it until it no longer does, so a rule starts on its change to true
([rules](rules.md#when-triggers), `value_changes`). The doorbell's button is
a part `doorbell` of the kind `doorbell` with `button`, whose press is the
event `pressed`; a camera's spotlight is a part of the kind `light` with
`onoff` and `level`, its siren a part with `siren`. `stream` and
`small_stream` are the addresses of its main and its smaller video stream
for other programs (a player, a video recorder), without a user name or
password. A picture or a video is no value: neither travels in the module
protocol, whose frames are text. A part with the feature `snapshot` takes a
still picture on the command `snapshot`, which has no arguments: its
`result` is `picture`, the address on this machine where the module serves
the JPEG for 10 minutes ([module protocol](module-protocol.md#pictures)),
for a notification's picture ([rules](rules.md#then-steps)) and a camera's
card. One whose stills come through its maker's cloud says so with
`still_every_s`, so that a card on a wall asks for one a minute, not one
every 10 s.

`contact` and `water_leak` follow the same Matter cluster and look alike: one
true-or-false value. They are separate capabilities because they mean
different things, and the declared kind (door sensor, leak sensor) keeps the
devices apart.

**Sirens with tones.** A siren that has tones of its own (a hub's buzzer, a
siren with melodies) has the feature `tones` and lists them as the options
of its value `tone`; `start` takes one of them. A tone that repeats, such as
an alarm, sounds until stopped or for the duration; a short one, such as a
chime or a doorbell, once, or over and over for the duration when one is
given. `tone` is the tone it sounds or sounded last.

**Printers and their supplies.** A printer has `printer` on its part
`main`: `state` is `idle` (waiting for work), `printing` or `stopped` (it
cannot print until someone sees to it, or it was paused), and `reasons`
says in plain words what needs attention, also while it prints ("Paper
low"), and `pages`, where the printer tells, is how many pages it has
printed since it was made: a total, whose statistics are the pages of each
hour and day. Each supply it reports, an ink cartridge, a toner, a drum or
another unit replaced when it wears out, is a part of its own with
`supply_level`, labelled with the printer's own name for it
("Black Cartridge"). `low` is the device's own warning mark and `empty`
means used up; a supply whose share left the device cannot tell has
`state` only. Containers that fill up, such as a printer's waste ink, are
not supplies.

**Gateways and their radios.** A gateway connects radio networks to the
home network: a network coordinator such as an SLZB device, or a hub. It is
of the kind `computer`, as it runs programs of its own. Its part `main` says
how it is: `temperature_measurement` (its
chip's), `memory`, `storage`, `uptime`, `network_link` (how it is
connected: `medium`, the link's `speed`, its `address` there),
`internet_connection`, and `restart`. Each radio chip in it is a
component of the gateway: a device of its own for the modules (kind
`other`, reached `via` the gateway and `part_of` it), so that its firmware
is updated on its own ([module
protocol](module-protocol.md#firmware-updates)) and a radio that stops
answering is told apart, and shown as a part of the gateway, on its page and
in no list of its own ([API](api.md#a-device-built-into-another)). Its `network_radio` says
what its firmware makes it (`role`): a Zigbee coordinator for a program that
connects to it, a Zigbee router, a Zigbee network the gateway runs itself
(`zigbee_hub`), a Thread radio for a border router elsewhere, a Thread border
router on the gateway, a Z-Wave controller, or `other` (several at once, a
firmware of one's own, not known); whether a program uses it now (`in_use`)
and which (`used_by`, where the gateway names it); and where a program
reaches it (`address`: `tcp://192.168.1.13:6638`, or its serial port on a
hub). `crashed` says that it stopped by a fault and left a record of it for
its maker. A radio's page offers the set-up of the module that runs such a
network on it, the module that connects `zigbee` for a Zigbee coordinator
and `thread` for a Thread radio, which reaches it at that address; the
gateway's own module never opens the radio. The programs on a hub (its apps
and its services) are parts with `program`: `state` and `version`, and with
the feature `control`, `start` and `stop`. `restart` starts a device, a
radio or a program again; it is confirmed once the device shows that it
started again.

## Energy, gas, water and heat

`energy_meter` counts the electricity that went through a part since its
meter started counting, each way on its own: `imported` is energy into the
part, `exported` energy out of it, each a total in Wh whose statistics are
the energy of each hour. Power (`power_measurement`'s `power`) is positive
into the part, so a part that gives energy out has a power below zero.
Which way is in follows from the part:

| Part | `imported` | `exported` |
|---|---|---|
| Grid meter | drawn from the grid | returned to the grid |
| Solar inverter | its own draw (at night) | produced |
| Home battery | charged | discharged |
| EV charger | into the car | from the car |

- **A part that only uses energy** (a plug, a lamp's circuit) reports
  `imported` alone: `exported` is optional. A module reports `imported` and
  `exported` where the meter counts each way on its own, and `net` where
  it counts both in one register, rising with what is drawn and falling
  with what is returned; never both for one register.
- **A net register** (`net`, optional, Wh with no lower bound, statistics
  `net`: a statistics kind of its own) skips the drop rules for totals
  alone (noise, the 24-hour base move, reset, suspect): its statistics are
  its signed change in each period, a fall what it gave out. It keeps the
  rest of the rules for totals: a step whose mean power is above the
  part's limit is dropped and flagged, so a net counter that starts again
  at 0 from a large reading counts nothing; an older reading is dropped,
  a gap is spread, and a reading closes the period that ends at it. A part
  that lists `net` reports neither `imported` nor `exported`: the core
  gives them, split from `net` by each step between readings (a rise is
  imported, a fall exported), so every reader (the Energy page, history,
  rules) sees them as a meter's, and the part is labelled as split from a
  net meter wherever it is listed.
- **A part's role is the person's.** Whether a part is the home's grid
  meter, a solar inverter, a home battery, a charger, a meter of the home's
  own use or a consumer is its role, which a person sets or confirms in the
  core ([API](api.md#energy), "Roles and the device tree"); a module never
  sets it. A device that reports the other way round is turned by the
  part's `invert`, which the core applies when it reads. What a home
  used, as the Energy page shows it, is counted by the parts' roles from
  `imported` and `exported`, and from an EV charger's `energy` on a part
  without `energy_meter`.
- **A home battery** (kind `home_battery`) has `energy_storage`,
  `energy_meter` and `power_measurement` on one part. `level` is how full
  it is, with a mean, a minimum and a maximum each hour in its statistics;
  `capacity` the energy it holds when full, as much as can be used, where
  the device tells it; `state` whether it is `charging`, `discharging`,
  `idle`, `full`, `empty` or at `fault`, as the device says; `reserve`
  the level it keeps back for a power cut; `mode` its maker's own mode, in
  the device's words ("Self-consumption", "Backup"). A change of `state`
  is something that happened, as a UPS's or a charger's is: a battery at
  `fault` at night, or `empty` in a power cut, is listed in the activity
  log as well as kept in history. What charged the battery is `imported`,
  what it discharged `exported`, and its power is positive while it
  charges. A battery that
  keeps a device running (a sensor's, a remote's, a UPS's) is that
  device's `battery`, never `energy_storage`.
- **A solar inverter** (kind `solar_inverter`) has `energy_meter` and
  `power_measurement`: what it produced is `exported`, its own draw
  `imported`, and its power is below zero while it produces.
- **A grid meter** (kind `grid_meter`) is a meter on the home's connection
  to the grid: a smart meter or its reader, a clamp on the incoming cable,
  an inverter's own meter at the grid point. **A home use meter** (kind
  `home_meter`) is a meter of everything the home uses, such as an
  inverter's meter of the home's load. Each typically has
  `power_measurement` and `energy_meter`. A module gives these kinds only
  where it knows the meter is one; a meter whose place it does not know is
  a `power_meter`. From the kind the core asks whether a grid meter is the
  home's grid, and counts a home use meter as the home's use by itself
  ([API](api.md#energy), "Roles and the device tree").
- **A meter's phases** are parts of its device of their own, one a phase,
  with `power_measurement` (its `power`, and its `voltage` and `current`
  where the meter tells them), no kind of their own and no `energy_meter`:
  a phase's energy, where the meter tells it, is a `reading`
  (`energy_total`) beside its power, so the meter's whole is counted once,
  by its own part. A module that knows which phase a part measures names
  it `l1`, `l2` or `l3` (the P1 reader's, after DSMR's L1 to L3); one that
  does not names it as its source does (a Shelly Pro 3EM's `em_0_a`,
  `em_0_b` and `em_0_c`, an ESPHome meter's after its sensors,
  `voltage_l1`). The core numbers the phases of the home's grid by one
  rule and weighs each one's current against the main fuse
  ([API](api.md#energy), "Phases and the main fuse").
- **Solar inverters, batteries and hybrid inverters** are laid out alike
  by every module:
  - A **hybrid inverter** is one device of kind `solar_inverter` with a
    part per stream: `solar` (kind `solar_inverter`): what the panels
    produced, `exported`, measured on the DC side where the device tells
    it, its power below zero while it produces; `battery` (kind
    `home_battery`): `energy_storage`, `energy_meter` (charged `imported`,
    discharged `exported`) and `power_measurement`, positive while it
    charges; `grid` (kind `grid_meter`), where the device has its own meter
    at the grid point; `load` (kind `home_meter`), where it measures the
    home's use. Its AC output is never an `energy_meter`: where a module
    gives it, it is a part of its own with a `reading` (`energy_total`), so
    the battery's charge and discharge are counted once, at the battery,
    and the AC output is not added again. With the solar part on the DC
    side, the inverter's own conversion losses (about 3 to 5 % of what
    passes through it) are home use: they fall into the rest, and into what
    a load meter disagrees by ([API](api.md#energy), "Sun, battery and
    flows"). A power-only `load` (kind `home_meter`) takes the role `home`
    by its kind: a part whose module declared a kind for it (the hybrid's
    `solar` and `battery` too, power only or not) is never a meter's phase.
  - **Panel strings** (an inverter's MPPT inputs) are readings, a part of
    its own for each with a `reading` (its `power`), labelled by its
    string, and never an energy meter of their own: the `solar` part holds
    what they produced together.
  - A **micro-inverter system** (OpenDTU, Enphase) is a device of kind
    `solar_inverter` per inverter, or one device with a part per inverter,
    each with an `exported` of its own: the role `solar` sums them.
  - A **source that knows only power** (evcc's site values for the grid,
    the sun, the battery and the home) gives parts of those kinds
    (`grid_meter`, `solar_inverter`, `home_battery`, `home_meter`) with
    `power_measurement` alone: the live topic counts their power, and
    their energy is counted only through an energy-from-power helper on
    each: the helper and the part are one meter, its settings the part's
    ([API](api.md#energy), "Roles and the device tree"). Each part has its
    kind, so evcc's site values on one device are no phases of a meter:
    each follows its kind's rule.
  - An **EV charger** (kind `ev_charger`) and a **car** (kind `car`, with
    `vehicle`) stay as they are; a charger's role is `charger`.
- **Gas, water and heat** each have a capability of their own, so that a
  medium is never only a word in a label and heat is never added to
  electricity: `gas_meter` (kind `gas_meter`), `water_meter` (kind
  `water_meter`) and `heat_meter` (kind `heat_meter`; a heat pump, kind
  `heat_pump`, has it for the heat it gives on a part of its own, beside
  the part with its `power_measurement` and `energy_meter`). Each medium
  is on a part of its own, never beside `energy_meter` or another medium
  on one part, so that each part has one role in the home: a meter that
  counts more than one (a Z-Wave endpoint with an electric and a heat
  meter) gives a part for each. Volumes are in litres (a meter's m³ are 1,000 L
  each) and flows in L/min, the stored units of their quantities, which a
  module converts to from L/h or m³/h (60 L/h and 0.06 m³/h are 1 L/min);
  a flow has three decimals, so a flow a meter tells in L/h, to a tenth of
  a litre an hour, reads back in L/h as the meter told it. Heat is in Wh (3.6 MJ are 1 kWh, and 1 GJ is 1,000 MJ). Each
  total's statistics are the amount of each hour. The core pairs a heat
  pump's heat part with its own parts that count electricity for its COP;
  a heat meter of its own, on a device apart, is paired by a person
  ([API](api.md#energy), "Heat").
- **Gas as energy.** `gas_meter`'s `energy` is for a meter that counts gas
  in kWh as well; a volume is never turned into energy by a fixed factor.
  How much energy a volume of gas holds is its calorific value, in kWh/m³
  or MJ/m³ (the quantity `calorific_value`), which the gas supplier states
  on the bill and which changes from month to month.

## Lists and this machine

Two kinds of device need no module: the core keeps them itself.

- **A list** (kind `list`, module `lists`) is a shopping list, a to-do list
  or a list of chores. Its one part has the capability `list`: `open` counts
  the items not done, `due` those of them whose due date or time has come.
  `add` puts an item on the list, unless the list has one with the same text
  (in any case): one to do stays as it is, one ticked off is put back to do,
  one the list remembers comes back; `due` gives it an instant to fall due
  at, `due_in` a time from now, `quantity` how much ("2 l", at most 20
  characters). `mark_done` ticks off the oldest item to do
  with that text; `reopen` puts the last one ticked off with that text back
  to do; `remove` takes the item to do with that text off the list, else the
  last one ticked off; `clear_done` removes every item that is done. Each
  does nothing when there is nothing to do it to. `item_added`, `item_done`,
  `item_removed` and `item_due` carry the item's `text`, and the first three
  `by` when a person (`u_…`) or a wall panel (`pn_…`) did it; removing what
  is done sends no `item_removed`. On a shopping list, `trip_started` says
  someone is going shopping (`by`: the shopper, `u_…`) and `trip_ended`
  that the trip is over (`by`: who ended it, absent when it ended by
  itself, at the last item ticked off or after 3 hours). On a to-do list or
  a list of chores, an item for several people sends `item_done` for each
  share ticked off; one that repeats sends it each time and stays to do
  with its next due date, so `due`, not `open`, says whether a list's
  chores are done for now. An item due on a date falls due when that day
  begins in the home's time zone; one that falls due while the core is
  stopped does not send `item_due` later, as with a time of day in a rule.
  Items brought in from a file come as one change, with no `item_added`
  for each; the values follow.
  The items themselves, a list's kind, sections and trips and what it
  remembers are read and changed through the API's `/lists`
  ([API](api.md#lists-kept-in-homesm));
  at most 50 lists, 500 items on a list and 200 characters of text in an
  item.
- **This machine** (kind `computer`, module `machine`) is the machine HomeSM
  runs on, named after its host name. Its parts: `main` with `processor`
  (use since the last reading; the load averages on Linux), `memory` (used,
  in all and the share used; used is all of it less what programs could
  still be given) and `uptime`; `data` with `storage`, the file system that
  holds the data folder (free is what programs may still use); `homesm` with
  the core's own `memory` (resident) and `uptime`; and on Linux one part per
  thermal zone (`thermal_0`, …, named by the zone's type) with
  `temperature_measurement`. Everything is read every 60 s, on the minute,
  from `/proc` and `/sys` and the file system's figures; nothing reads more
  often, and the processor's use is worked out from the counters between two
  readings; the readings are kept in history like any. Sizes are in bytes
  (`byte`; `kilobyte` to `terabyte` are shown and written in rules). On
  Windows, macOS and Android only HomeSM's running time is read; every other
  value is `unavailable`.

## The rain radar

**A rain radar** (kind `weather`, module `radar`, no process) is a home's
rain radar for rules, kept by the core: at most one in a home, added by
someone who may configure the home ("Use in rules" on the rain radar's
page, `POST /maps/radar/device`), in the whole home, and removed as any
device. Its one part, `main`, has `rain_radar`. With each new picture of the
home's radar source ([maps](../maps.md#rain-radar)) the core reads the
pixels within 25 km of the home's place and sends `rain` (rain, snow or hail
within 2 km), `distance` (to the nearest, in whole kilometres; none, with the
quality `unknown`, when nothing is that close) and `frame` (the picture's
time). Without a place or a source, or when the source has sent no new
picture for 30 minutes, the values are `unavailable`. A home without a rain
radar device has nothing read for it.

## The home's Energy device

**The Energy device** (kind `home_energy`, module `energy`, no process) is
made by the core for every home with energy on ([API](api.md#energy-is-a-switch)),
when energy is turned on and at start, one in each, in the whole home and in
no room; it cannot be removed, only hidden. While energy is off in its home
its values are unknown, so a rule that reads them neither fires nor holds.
Its one part, `main`, has `home_energy`: the home's figures as a whole, for
rules, tiles and history, worked out from what `GET /energy` counts for the
home ([API](api.md#the-energy-device-and-ready-made-alerts)). It is never
counted in energy itself: not in `GET /energy`, the home's energy card or
any sum of parts.

- `energy_today` and `energy_month` are the home's energy since local
  midnight and since the month's first day, measured and estimated
  together: the meter of the whole home's when it has one. `cost_today` and
  `cost_month` are what that energy cost, without the standing charges, in
  the quantity `money` (stored as it is, the currency in `currency`, as a
  price's is); `unknown` without a price.
- `above_usual` is today so far against a usual day by this time (`GET
  /energy/headline`'s usual for the home as a whole), in percent (below
  zero when it is less), by the cost when there is a price, else by the
  energy; in a home with solar panels or a battery always by the energy it
  used, whatever its cost, which follows the sun as much as the home: a
  cloudy day after sunny ones is not above usual; worked out every 5 minutes, the usual's days' figures kept in
  memory for the day; `unknown` while the usual is not known or is 0.
- `always_on` is what the home draws all the time (`GET
  /energy/always-on` for the home as a whole), and `always_on_estimated`
  whether any of it is an estimate, both worked out again once a day just
  after local midnight and at start.
- `meters_silent` counts the home's meters of the whole home (the part
  marked `whole_home`) not heard from for 60 minutes, or unavailable.
- `price_now` is the price of electricity this hour as `GET /energy` prices
  it, without the standing charge, in the home's currency per kWh.
- `active_alerts` counts the home's ready-made energy alerts active now.
- `water_continuous_minutes` is how long the home's water has run, in whole
  minutes, as the live topic counts it ([API](api.md#energy), Water
  running under "Gas and water"): 0 while it does not run, `unknown` in a home with no water part.
  It is written at each change, as a count is.

These values are absent where the home has no such thing (never written;
`unknown` once the thing goes):

- `capacity_peak` is the capacity fee's kW billed for the running month,
  `capacity_projected` the running hour (the quarter hour with a basis of
  quarter hours) projected to its end, and `capacity_threshold` what it
  must stay under not to raise the bill, in kW, as `GET /energy`'s
  `capacity` gives `kw`, `projected.kw` and `threshold_kw`
  ([API](api.md#energy), "The capacity fee"); only in a home with a grid
  part whose electricity tariff has a capacity fee, worked out every minute.
- `phase_load` is the most loaded phase of the grid's current over the main
  fuse's `amps`, in percent (62 for 15.5 A on 25 A), as the live topic's
  `phases[].load` gives it; only with a main fuse and phase currents.
- `solar_vs_forecast` is what the home's solar parts produced in the last
  2 hours against their forecast, in percent ([API](api.md#energy), Solar
  against the forecast), every minute; `unknown` while that forecast is
  below 0.5 kWh; only with a solar part and a solar forecast device.
- `budget_left` and `budget_projected` are the home's budget less what the
  billing period cost so far, and where its pace leads the period's cost,
  as `GET /energy/budget` gives `budget.left` and `budget.projected`, in the
  quantity `money` (the currency in `currency`), every 5 minutes; only
  while the home has a budget.

A value is written when it moved by at least 5 % (or crossed zero, or came
from or went to `unknown`), at most every 10 s. The figures are the home's
as a whole, the household's total being everyone's business:
the device is seen by an administrator, by someone who may see the home's
grid or home part, and in a home with neither by someone who may see every
part its figures count; it is in the home and in no room, so a guest, who
sees only the rooms given, never sees it. Later figures of the home
join the same capability as optional values.

## Messages

A device of kind `message_channel` is a place outside HomeSM that messages
go to: a Telegram chat, a Slack or Teams channel, a Matrix room, a mailbox,
a web address. Its part `main` has the capability `messaging`; the
[messages module](../modules/messages.md) provides them. The hub module's text
messages are channels too, one per phone number
([hub hardware](../modules/hub.md#text-messages-through-the-lte-modem)).

- **`send`** takes the message's `text` (at most 4,000 characters), an
  optional `title` (200), its `importance` (`low`, `normal` or `high`;
  `normal` when left out), up to three buttons' labels (`button_1` to
  `button_3`, 40 characters each), a `reference` (60) that comes back
  with an answer, and, for a part with the feature `pictures`, a
  `picture` (300): the address of a still picture on this machine
  (`http://127.0.0.1:…`, a camera's `snapshot`), which the part fetches and
  attaches; a picture it cannot fetch leaves the message without it, and the
  outcome's evidence says so. Any other address is refused (1003). The outcome is `confirmed` when the service took the
  message, `failed` when it refused it or could not be reached before the
  command's deadline; a message is tried again within the deadline.
- **Features.** A part with `buttons` shows the buttons and reports which
  was pressed; one with `replies` takes an answer in words, and the number
  or the label of a button counts as pressing it. A part with neither sends
  the buttons written out after the text, in brackets (`[Yes] [No]`), and
  nothing is answered.
  One answer comes without either: a message that someone acknowledges (a
  Pushover emergency, repeated until then) reports the acknowledgement as
  `answered`, with its button when the message has one, otherwise as words
  that are none ([messages](../modules/messages.md#pushover)).
- **`answered`** reports an answer: `button` (1 to 3, or 0 for words that
  are none of the buttons), `text` (the button's label, or the words),
  `by` (who answered, as the service names them: a Telegram user's name, a
  Matrix user's id) and `reference` (the message's, or empty when the answer
  is to none). A rule waits for it with `wait_for` on the event, or starts
  on it.
- **Notifications** reach the channels each person chooses
  ([rules.md, "Then: steps"](rules.md#then-steps)): the core sends `send`
  with the notification's title, message, importance and buttons, and its
  id as the `reference`, and to a part with `pictures` the notification's
  picture when it has one; an answer naming that reference and one of its
  buttons answers the notification, as a press in the browser does.

## Message topics

A device of kind `message_topic` is a topic on a message broker that
HomeSM listens to and may publish on, such as an MQTT topic; the
described-devices module provides them
([described devices](../modules/described.md#mqtt-topics)). Its part `main`
has the capability `message_topic`. One part may listen to several topics
at once (MQTT's `+` and `#`).

- **`text`** is the last message as text, at most 1,000 characters: a
  longer one is cut there and ends with "…". **`number`** is that text as
  a number when it is one, written as JSON writes numbers (`21.5`, `-3`,
  `1e3`), and no value after a message that is not one; it has no unit
  (`count`). A part lists `number` among its values when its module reads
  it.
- **`received`** is a message that arrived while HomeSM listened: its
  `text`, as above, and its `topic`, the one it came on, which tells
  apart the topics one part listens to. A message the broker kept and
  hands to a new listener (a retained message in MQTT) sets the values and
  is no event, so that a restart starts no rules; nor is HomeSM's own
  message coming back. A rule starts on it, and its `data` can match the
  text or the topic; the rule's steps have the text as `trigger.item`
  ([rules](rules.md#reading-the-home)). A module may report `text` and
  `number` less often than `received` comes (the described-devices
  module at most once a second, the latest message), so a rule that
  needs every message starts on `received`.
- **`publish`**, on a part with the feature `publish`, sends `text` (at
  most 1,000 characters) to the part's topic. `retain` true asks the
  broker to keep the message for later listeners, false not to; left out,
  the part's own setting decides. It is `confirmed` when the part hears
  its own message back, and `sent` when it does not listen where it
  publishes.
- **`dropped`** counts the messages that came faster than the part takes
  them, since its module started; the module says its rate.
## Speech

A device of kind `voice` turns text into speech: a text-to-speech service
on the internet, such as a voice from ElevenLabs
([online services](../modules/online.md#a-voice-from-elevenlabs)). Its part
`main` has `speech`.

- **`voice`** is the voice it speaks in unless a command names another. The
  part lists the voices it has as the options of its limit `voice`, named as
  the service names them.
- **`speak`** takes `text` (1 to 1,000 characters) and an optional `voice`,
  one of those options; another is refused (1003). Its outcome is
  `confirmed` once the clip is made, with the `result` `clip`, the clip's
  address as MP3 on this machine (`http://127.0.0.1:<port>/s/<token>.mp3`),
  and `duration`, how long it plays in seconds; `failed` with the service's
  reason otherwise. The module serves the clip there for at least 10
  minutes to programs on this machine
  ([module protocol, "Speech clips"](module-protocol.md#speech-clips)). The
  rule editor does not offer `speak` as a command step: the clip is for the core,
  which plays it on the home's speakers through an address of its own
  ([rules, "Say on a speaker"](rules.md#say-on-a-speaker)).
- **A player says it** when its part has `media_playback` with the feature
  `play_url`: the core gives it the clip's address on the home network as
  `play_url`'s `url`, and its `volume`, where it has one, when the saying
  asks for a volume.

## People's positions

A sensor that follows where people are, such as a mmWave radar (an
HLK-LD2450 on an ESP32 with ESPHome, [ESPHome](../modules/esphome.md#mapping)),
has a part for each person it can follow at once, `target_1`, `target_2`
and on, each with `target_position`. Whether anyone is there at all is a
part with `occupancy`, where the sensor reports one: it is kept and used in
rules like any motion sensor's.

- **Where:** `x` and `y`, in metres from the sensor: `y` straight out, the
  way it faces, `x` across, positive to its right and negative to its left
  as seen from the sensor looking out. A floor's plan puts them in the
  room from the sensor's place on it and which way it faces (`facing`,
  [API](api.md#a-floors-plan)).
- **`present`** says whether the part follows someone now; while it does
  not, `x`, `y` and `speed` are no value. `speed` is how fast the person
  moves away from the sensor, negative towards it.
- **`field` and `range`** are the sensor's own, the same on each of its
  parts: the angle it sees across, its middle straight out, and how far it
  sees. A module reports them when it knows them (an LD2450's are 120° and
  6 m); a plan draws the field from them.
- **Live only.** `present`, `x`, `y` and `speed` are `live`. They reach the
  core at most 5 times a second from each device (the module kit holds them
  back and sends the latest of each every 200 ms at most), and each screen
  at most 5 times a second from the core, the latest of each value. They
  are never written: not to history, the activity log, the last values in
  `state.db` or a backup, so what the home keeps never says where someone
  walked. A position that cannot be had is no value, not the last one; a
  page that opens gets the positions of now.
- **Not in rules.** A rule that names a live value is refused when it is
  saved: it would start many times a second, and nothing of it is kept to
  replay. Zones are designed, not built: areas drawn on the
  plan, each a true-or-false value the core works out from the positions,
  which a rule uses like a motion sensor.
- **A sensor that reports zones only** is not a position sensor. The Aqara
  FP2 shows positions in Aqara's own app only: through HomeKit, and through
  Matter by way of an Aqara hub, it reports each of its zones as an
  occupancy sensor, and Aqara's cloud service gives no positions either.
  No route into HomeSM reports an FP2's positions, so it has no
  `target_position`; its zones are `occupancy` where a module reaches it.

## Where things are

A device that knows where it is on the map reports it on a part: a tracker
(kind `tracker`), a robot mower, a pet's collar, with `location`; a car with
its `vehicle`'s latitude and longitude.

- **`latitude` and `longitude`** in degrees, north and east positive (WGS 84,
  as GPS and maps give them); **`accuracy`**, where the source says it, the
  radius in metres within which the device is.
- **Live only,** as a radar's positions: each source sends its latest at
  most 5 times a second, the core keeps the latest of each value in memory,
  passes it to screens, and never writes it: not to history, the activity
  log, the last values in `state.db` or a backup. A place that cannot be
  had is no value. So what the home keeps never says where anyone went.
- **Zones from places.** The core works out which of the home's zones each
  such part is in (its own circle, Work, School), with a margin at the edge,
  and a part that is a person's source of presence says whether they are
  home and puts them in a zone ([API](api.md#zones-and-the-map)). Rules use
  zones, never the values.
- **On the map** for whoever may see the device; a person's source shows
  as the person.


## Adding or changing a capability

1. Write the file in `contracts/capabilities/`, named after its id.
2. Describe at least two real devices with it, as device descriptions.
3. Run the contract check (`tools/check.sh` runs it): the schema, units,
   kinds and every reference must pass.
4. Raise the catalogue's version in the core when the change is released.
