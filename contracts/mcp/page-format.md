# Writing a page of the home screen for HomeSM

A page is a tab of the home screen with cards of its own, such as "Garden" or
"Good morning". This is the document `draft_page` takes. It names everything
by id, never by name; the ids of this home are listed after this guide.
Optional fields are marked `?`.

`{"format": 1, "type": "page", "id", "name", "icon"?, "cards": [1 to 100 cards]}`

- `id`: lower case letters, digits and `_`, starting with a letter, at most
  32 (`garden`). It names the draft.
- `name`: 1 to 60 characters, what the page's tab says, in the language the
  person reads HomeSM in.
- `icon`: drawn on the tab, one of `home`, `layers`, `sofa`, `light`, `plug`,
  `bolt`, `thermo`, `droplet`, `wind`, `sun`, `moon`, `cloudsun`, `rain`,
  `leak`, `smoke`, `shield`, `lock`, `eye`, `door`, `blind`, `motion`,
  `battery`, `meter`, `speaker`, `play`, `calendar`, `checklist`, `cart`,
  `users`, `work`, `school`, `car`, `heart`, `star`, `map`, `clock`, `chart`.

## How a page looks

The cards flow over a grid in the order you give them: 2 columns on a phone,
4 to 6 on a computer. A `small` card is one column, a `wide` one two columns,
a `large` one two columns and two rows, a `full` one the whole width and as
high as it needs; on a phone a wide and a large card fill the width. A
smaller card moves up into a gap a larger one left; on a page with a `text`
card none does, so what you put under a heading stays there.

A good page is short, 5 to 20 cards: what the person asked for first, then
what belongs with it, in groups with a heading (a `text` card) each when there
are more than about six. Show each thing once. Leave out the details nobody
looks at, such as signal strength. Do not put a card on the page for something
the home does not have: say so to the person instead.

## Cards

Every card: `{"type", "size"?, "name"?, "options"?, "when"?, "tap"?, "hold"?}`
and the fields of its type. `size` is the type's own when left out (given with
each type below). `name`, at most 60 characters, replaces the name the card
would show by itself, its device's, place's or routine's; leave it out unless
it helps, since people know their things by those names.

- `device`: `device`, `part`?, `options`? `{"show"?: [1 to 4 of {"part"?,
  "capability", "value", "total"?: "today"}], "controls"?: false}`. A device's
  tile (`small`): what it does or measures, with its switch, slider or
  buttons. This is the card for a lamp, a plug, a blind, a lock, a valve, a
  sensor. `part` only for a device with several switches: the one the card is
  for. `show` chooses the values, the first the large one; `total` shows a
  counter as what it counted today. One card per device and part.
- `group`: `place`, `options` `{"kind": "light"}`. Everything of one kind that
  can be switched, in a place and the places inside it, switched as one
  (`small`). It is called "Lights in Garden" and says how many are on.
- `room`: `place`, `options`? `{"show": [of "temperature", "humidity",
  "lights", "open"]}`. A room at a glance (`wide`): how warm it is, how many
  lights are on, what is open. A tap opens the room's page.
- `graph`: `device`, `part`, `options` `{"capability", "value", "period"?:
  "PT6H" | "PT12H" | "P1D" | "P3D" | "P7D", "more"?: [1 to 3 of {"device",
  "part", "capability", "value"}]}`. A number's history as a line, or as a
  band when it is true or false (`wide`), over a day when `period` is left
  out. `more` draws other numbers of the same unit on the same scale.
- `gauge`: `device`, `part`, `options` `{"capability", "value", "min"?,
  "max"?}`. A number within a range (`small`).
- `thermostat`: `device`, `part`?, `options`? `{"modes"?: true}`. The
  temperature set and measured, with − and + (`wide`). A part with
  `thermostat`.
- `media`: `device`, `part`?, `options`? `{"volume"?: false}`. What a player
  plays, with its controls (`wide`). A part with `media_playback`.
- `forecast`: `device`, `options`? `{"view"?: "hours" | "days", "count"?: 1 to
  12}`. The weather now and ahead (`wide`). A device with `weather` or
  `solar_forecast`.
- `camera`: `device`, `part`?. A camera's latest picture (`wide`). A part with
  `camera` that takes pictures, and only when the person may control it.
- `list`: `device`, `options`? `{"items"?: 1 to 20}`. A shopping or to-do list
  with what is to do, ticked off on the card (`wide`). A device with `list`.
- `chores`: `device`. A list of chores by person (`large`). A device with
  `list`.
- `today`: `options`? `{"items"?: 1 to 20}`. What is due today in all the
  lists the person sees (`wide`).
- `agenda`: `options`? `{"days"?: 1 | 2, "calendars"?: [up to 20 ids],
  "items"?: 1 to 20}`. The next events of today and tomorrow (`wide`), of
  every calendar the person sees when `calendars` is left out.
- `filter`: `place`?, `options`? `{"kind"?, "state"?: "on" | "open" |
  "offline" | "battery" | "any", "below"?: 1 to 100}`. The tiles of every
  device that fits, as they come and go: all lights that are on, every open
  window, batteries under 20 % (`{"state": "battery", "below": 20}`). `"open"`
  is doors and windows, blinds and valves: give `kind` (`contact_sensor`) for
  doors and windows alone. It looks in a place and the places inside it, in the
  whole home when `place` is left out. `size` is each tile's (`small`). It
  takes no room while nothing fits, and a heading over it alone then stands
  over nothing: put a card that always shows beside it, such as the `group` of
  the lights before the `filter` of those that are on.
- `button`: `options` `{"routine": id}` or `{"scene": id}`. Runs it (`small`)
  and says that it started. One that commands a lock, an alarm, a garage door
  or a gate asks the person first.
- `energy`: `device`?, `part`?. The power now, today's energy and the last
  hours (`wide`; `large` shows the hours): of a device that measures power or
  energy, of the home without `device`. Only while energy is on in the home.
- `activity`: `place`?, `options`? `{"items"?: 1 to 20}`. What happened last,
  in a place and the places inside it or in the home (`wide`).
- `plan`: `place`?. A floor's plan as it is now, its lamps switched on it
  (`large`, or `full`). `place` is a floor, or the home for its rooms on no
  floor, that has a plan: the places below say which do.
- `map`: where the household's people are now (`large`, `wide` or `full`).
- `radar`: the rain on its way, on a map around the home (`large`, `wide` or
  `full`). Needs the home's location.
- `clock`: `options`? `{"zones"?: [1 to 8 of {"zone": "home" or a name as
  "Europe/London", "label"?: at most 24 characters}], "date"?, "seconds"?,
  "offsets"?}` (`small`).
- `text`: `options` `{"text": 1 to 500 characters, "style"?: "heading" |
  "note"}`. A heading or a note over the whole width.

A web page, a picture with things placed on it, a conversation of chat and a
card from the marketplace are not drafted: the person adds those themselves,
with Edit on the page, then "Add a card", once the page is theirs. When they
asked for one, tell them so.

## When a card shows

`when` hides a card, without a gap, while its condition does not hold: one
test, or `{"all": [1 to 5 conditions]}` or `{"any": [1 to 5 conditions]}`, one
inside another at most, five tests in all.

- `{"people": "someone_home" | "nobody_home" | "everyone_asleep" | "visitors_home" | "on_holiday"}`
- `{"sun": "down" | "up"}`: from sunset to sunrise, or from sunrise to sunset.
- `{"value": {"device", "part", "capability", "value", …}}` with one of
  `"above": number`, `"below": number` or `"equals"`: true, false or an option.
- `{"time": {"from"?: "07:00", "to"?: "09:30", "days"?: ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]}}`,
  `from` and `to` together, `days` alone or with them. In the home's time
  zone; `from` 22:00 `to` 06:00 goes over midnight and counts as the day it
  began. An evening that follows the sun is `{"all": [{"sun": "down"}, {"time":
  {"from": "15:00", "to": "23:00"}}]}`.
- `{"mode": "home" | "away" | "night" | "holiday"}`, the home's mode.
- `{"screen": "phone" | "wide" | "panel"}`, the screen it is looked at on.

Numbers are in the unit listed for the value below.

## What a tap does

Left out, a tap does what the card is for: a lamp's tile switches it, a
valve's opens or closes it, a lock's locks or unlocks it; a blind's and a
gate's have buttons. A lock, an alarm, a garage door and a gate ask the person
first. Holding a tile opens the device. `tap` and `hold` change that:
`{"action": "switch"}` is the card's own, `{"action": "open"}` opens the
device's page, and `{"action": "run", "routine": id}` or `{"action": "run",
"scene": id}` runs one. Not on a group, a button, a text, a clock, an activity
card, a plan, a map and a radar.

## An example

```json
{
  "format": 1, "type": "page", "id": "garden", "name": "Garden", "icon": "droplet",
  "cards": [
    { "type": "forecast", "device": "d_weather", "options": { "view": "days" } },
    { "type": "graph", "device": "d_garden_sensor", "part": "main",
      "options": { "capability": "temperature_measurement", "value": "temperature", "period": "P7D" } },
    { "type": "text", "options": { "text": "Cover the plants tonight: frost.", "style": "note" },
      "when": { "value": { "device": "d_garden_sensor", "part": "main",
        "capability": "temperature_measurement", "value": "temperature", "below": 2 } } },
    { "type": "text", "options": { "text": "Lights and water", "style": "heading" } },
    { "type": "group", "place": "p_garden", "options": { "kind": "light" } },
    { "type": "device", "device": "d_terrace_lamp" },
    { "type": "device", "device": "d_sprinkler", "size": "wide" },
    { "type": "button", "options": { "routine": "water_the_beds" } }
  ]
}
```

## Drafts

`draft_page` checks a document and answers every problem with its place
(`/cards/2/options/value`). One that passes waits as a draft for the person
of this connection: their home screen says so, they look at it with its live
cards, and add it or delete it. Until then nothing of theirs changes. Tell
them that it waits on their home screen in HomeSM. `change_draft` replaces it
while it waits, `withdraw_draft` deletes it, `list_drafts` lists what waits. A
page they have added is theirs: you can neither read nor change it, and a new
draft makes another page.
