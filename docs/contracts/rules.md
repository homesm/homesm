# Rules, routines, scenes and recipes

The documents the rule editor builds and the core runs. Format 1. The shape is
defined in [`contracts/schemas/rule.schema.json`](../../contracts/schemas/rule.schema.json);
examples are in [`contracts/examples/rules/`](../../contracts/examples/rules/).
What a rule is for, and how the editor shows it, is in
[architecture.md, "Automations"](../architecture.md#automations).

The schema checks the shape. The core checks the rest when a document is
saved: every id exists, types and units fit, commands exist on their targets,
limits hold. A document that fails is refused with the place marked
(`/then/2/args/level`), and nothing is stored. A document whose shape is
wrong is refused with every shape problem found, wherever the reading can go
on (a step whose `do` is unknown cannot be read further); the other checks
run once the shape is right. The editor makes the same checks while a person
builds, so a refusal is rare.

## Four documents

| `type` | What it is |
|---|---|
| `rule` | **when** something happens, **if** a condition holds, **then** do steps; with a **mode** |
| `routine` | named steps with typed parameters, run from rules, the UI and the API |
| `scene` | a remembered set of settings, applied at once |
| `recipe` | a rule with typed blanks, to share and reuse |

Every document has `format: 1`, a `type`, a stable `id` and a `name`. The name
is a label: renaming never breaks anything, because everything refers to ids.

## Ids

| Prefix | Names |
|---|---|
| `d_` | a device, assigned by the core |
| `p_` | a place: the home, a floor, a room, a zone |
| `u_` | a person |
| `g_` | a group of people, assigned by the core ([API](api.md#groups-of-people)) |
| `cv_` | a conversation of chat, assigned by the core ([API](api.md#chat-kept-in-homesm)) |
| `w_` | a webhook; its id is also its secret, at least 16 random characters, and is read as `hidden` by whoever may not change automations ([API](api.md#resources)) |
| none | rules, routines, scenes, recipes, capabilities, kinds |

A part is named by its device and the part's id within it (`main`, `left`,
`socket_2`). Ids of triggers and steps are short and unique within their
document; traces refer to them.

**A document belongs to one home** of its installation
([API](api.md#homes-of-this-installation)): the ids of rules, routines,
scenes and recipes are unique within their home, so two homes can each have
`good_night`, and a document names only its home's devices, places,
routines and scenes. Another home's device is "not found" at its place, as
a removed device is; a device moved to another home is, for the documents
of the home it left. In a building a flat's documents also name what the
common areas share with it ([API](api.md#common-areas-and-what-they-share)):
its values and events reach the flat's rules, and their commands to it act
with the grant's right. A grant withdrawn makes the device "not found" in
them, as a removed device is.

**Labels group documents in lists.** A rule, routine or scene may carry
`labels`: at most 8, each 1 to 32 characters and there once in any case
("Kitchen", "Night", "Holidays"). They change nothing in how it runs; lists
show a document under each of its labels and can show one label alone.

**Frames group steps for the eye.** A rule or routine may carry `frames`:
at most 20 named, coloured boxes the Flow view draws around steps
(`{"title": "At night", "color": "blue", "steps": ["dim", "wait", "off"]}`).
A title has 1 to 40 characters; the colour is grey, blue, green, yellow,
orange, red or purple; `steps` names 1 to 200 of the document's own steps.
Runs ignore frames. The editor takes a removed step out of its frame, and a
frame left without steps goes.

**A replaced device keeps its ids.** When a broken device is replaced by a
new one ([API](api.md#replacing-a-device)), the device keeps its `d_` id and
the new device's parts take the old part ids, so a rule, routine, scene or
recipe naming them needs no change and is not saved again: its targets,
values and events are the new hardware's. Every part of a kind in a place
still includes it, as it keeps its room and its parts their kinds. A use the
new device cannot serve (a value it does not measure, a command it does not
have, an old part nothing took the place of) is listed before the
replacement is made; afterwards the document is checked again as at every
change of the home, and one that no longer fits says so in its state, as it
would for a removed device.

## Rules

```json
{
  "format": 1, "type": "rule", "id": "hall_light_at_night",
  "name": "Hall light at night", "enabled": true,
  "mode": { "kind": "restart" },
  "when": [ ... ],
  "if": { ... },
  "then": [ ... ]
}
```

**The archive.** A rule a person keeps but does not use is archived
(`"archived": true`): it is off (`enabled` false, and a rule with both
true is refused), it does not run, not even by hand (`conflict`; a dry run
does), a `switch_rule` step does not turn it on (`archived` in its trace),
and rule health leaves it out. Archiving it stops its runs, as turning it
off does. Taking it out of the archive (the field left out) leaves it off
until it is turned on.

**Quiet hours.** During the home's quiet hours
([API, "Quiet hours"](api.md#quiet-hours)) the core sends a rule's
commands quieter on their way out (a light no brighter than the quiet
level and no cooler than warm white, a speaker no louder than the quiet
volume) and its notifications that are not important with the importance
`low`; the document stays as it is, and the run's trace says what was
changed (`operation.quiet_hours`). The same holds for the routines and
scenes it runs. What a person runs by hand is their own command and goes
as it is, with the routines it runs in turn: a scene applied, a routine
run, a rule run now, a button that runs a routine, on a notification or on
a message of chat (the run started with the cause `person`, its trace's
fact `by_hand`). The same
scene applied by a rule is held back. A rule ignores quiet hours with
`"quiet_hours": "ignore"` ("Not held back by quiet hours": a wake-up light
at 06:30), and without it when one of its triggers watches `smoke`,
`carbon_monoxide`, `water_leak`, `alarm_panel` or `siren`: a rule that
answers safety is never held back, nor anything it runs.

**Adaptive Lighting.** A rule's command to a light that follows the home's
Adaptive Lighting ([API, "Adaptive Lighting"](api.md#adaptive-lighting))
goes as any other: when it turns the light on, the core sends the light
the colour of the moment first; a colour it sets, and a level while
brightness follows, pause Adaptive Lighting for that light until the light
is turned off, as a person's would. The same holds for the routines and
scenes it runs, and for moods. The rule stays as it is.

**Room Lighting.** A rule's command to a light that a room's Room Lighting
runs ([API, "Room Lighting"](api.md#room-lighting)) is not a change by
hand: Room Lighting goes on following its sensors, and turns the light
off once the room has been empty for its off time. A rule, routine or
scene a person runs by hand (the run's fact `by_hand`) is the person's,
and holds it, as a person's own command does.

### When: triggers

A rule has one to 20 triggers; any one starts a run.

| `kind` | Fires when | Fields |
|---|---|---|
| `value_changes` | a value changes on one part, or on any part of a kind in a place; optionally from or to a given value, and stays so `for` a time | `value` (a part's value, or a group's: `place`, `kind`, `include_inner_places`, `capability`, `value`), `from`, `to`, `for` |
| `becomes_true` | an expression changes from false to true, and stays true `for` a time; this is how "crosses a limit" is written | `expr`, `for` |
| `event` | a device part sends an event: a button press, a doorbell | `target`, `capability`, `event`, `data` |
| `time` | a time of day, on some days of the week or of a day type (workdays, public holidays); or the time a value of the home holds | `at`, `days` |
| `sun` | sunrise, sunset, dawn or dusk, with an offset | `event`, `offset` |
| `presence` | a person, anyone, everyone, a visitor, or the first or the last of them arrives home or at a zone (Work, School), leaves it, falls asleep or wakes up | `who`, `which`, `change`, `place` (the home, or one of its zones) |
| `system` | the core started; a module failed or recovered; a device became unavailable or available, or left its network (`device_left`: it announced leaving, or was told to) | `event`, `module`, `device` |
| `webhook` | a request arrives at `/api/v1/webhooks/<id>` | `webhook` |
| `home_mode` | the home's mode changes: to a mode, from a mode, or any change | `from`, `to` |
| `calendar` | a calendar event: it starts or ends (with an offset), a day before or after it at a time, its reminder is due, it is added, changed or removed; a person becomes busy or free; the day's type changes ([below](#calendars-in-rules)) | `moment`, `calendars`, `offset`, `of`, `day`, `at`, `fields`, `person`, `gap`, `to`, the filters (`events`, `people`, `tags`, `place`, `all_day`, `busy`, `status`, `words`, `skip`), `catch_up` |
| `best_hours` | the best hours of a forecast begin: the cheapest hours for electricity, the sunniest, the warmest; at the start of each chosen hour, or once at the start of the chosen hours one after another | `device`, `capability`, `value`, `pick` (`lowest`, `highest`), `hours` (1 to 24), `in_a_row`, `from`, `until` |
| `message` | someone writes a message in chat that the home hears ([Chat](#chat)) | `in` (`home`, a `cv_` id, `any`), `from`, `words`, `with_picture` |

- **`for` holds the trigger back** until the condition has lasted that long.
  If it stops holding first, nothing fires. A `for` counts from when the value
  changed, as the home model keeps it, so a pending `for` survives a restart
  of the core and time spent stopped counts.
- **A group's value** ("any window in the house opens") is watched on each
  part of the kind in the place on its own, as a one-part trigger would be:
  each part counts its own `for`, so one window open for ten minutes fires
  it while another opened later is still counting. The run knows which part
  fired it (`trigger.device`, the target `{ "trigger": "part" }`). A part that
  joins the place or kind later is watched from then on. Only a trigger can
  watch a group's value; anywhere else a value names one part.
- **The best hours of a forecast** are chosen from the device's parts
  `now`, `hour_1`, `hour_2`, … (each with a `starts` instant and the value)
  in a stretch of the day that ends at `until` and begins at `from`, or a
  day before `until`. Only hours whose value is known and that are not over
  count; electricity prices for tomorrow usually come in the early
  afternoon, and the choice follows the forecast as it changes. `in_a_row`
  picks the `hours` one after another with the lowest (or highest) sum and
  fires once, at their start ("start the dishwasher at the cheapest 3 hours
  before 7:00"); without it, each of the `hours` best hours fires at its
  start, and an hour that has begun counts in the stretch, however the
  forecast changes later ("charge for the 4 cheapest hours of the night").
  An hour that had begun before the rule was saved, or before the core
  started, counts as one of them. The run's `trigger.value` is the value of
  the hour, or the mean of the hours in a row; its facts say when they
  start and end.
- **A change is a change of a reading.** A value reported again unchanged
  does not fire `value_changes`, and does not restart a `for`. A first
  reading (a value that had none) is not a change.
- **A value that becomes unknown or unavailable** does not fire `to` or
  `becomes_true`. `system` triggers are for that.
- **`becomes_true` fires when its expression goes from false to true.** While
  it has no result (a value it reads has no reading) it is neither; when it
  has one again, it fires only if it was false before. Being true already
  when the rule is saved, or when the core starts, does not fire it.
- **Presence is known at home and in its zones.** `place` is the home's
  place, or one of its zones (below). How the core knows who is home, from
  the hand and from people's phones, tags, trackers and cars, is in the
  [API](api.md#people-and-presence).
  - **Who:** `anyone` is the people who live here (residents, the role
    every person has until an administrator makes one a visitor);
    `visitors` the people who visit; a list names people of either role.
    `everyone` is the last of the residents: `everyone arrives` when the
    last one comes home, `everyone leaves` when the last one leaves; it takes
    no `which`, and the check refuses one, or `falls_asleep` or `wakes_up`
    with it. A person whose tracking is off is in none of them.
  - **Which:** `each` (the default) fires for every change of one of them;
    `first` for the first of them, when none of them was so before; `last`
    for the last of them, when then all of them are so. Only people whose
    presence is known count: one who was never seen is not waited for.
  - **Change:** `arrives`, `leaves`, `falls_asleep`, `wakes_up`. Asleep and
    awake count only people at home.
  - **For the residents as a whole** the household decides:
    `anyone`/`first`/`arrives` fires when the home stops being empty through
    an arrival, `anyone`/`last`/`leaves` and `everyone leaves` when it counts
    as empty, after its confirmation by sensors when it has one, so they
    agree with `everyone_away()`; `anyone`/`last`/`falls_asleep` when every
    resident at home is asleep; `anyone`/`first`/`wakes_up` when one of them
    wakes while everyone at home was asleep. Two people leaving together fire
    `last` once: changes are applied one at a time, and only the one that
    empties the home fires it.
  - **A first state is not a change.** A person whose presence becomes known
    (from unknown to home or away) neither arrives nor leaves, as a value's
    first reading is not a change.
  - `trigger.person` is the person whose change fired the trigger.
- **A zone** (`place` a `z_` id, [API](api.md#zones-and-the-map)): a person
  arrives at it when the latest place of their phone, tracker or car comes
  into its circle, and leaves it when that place goes out of it; the circle
  keeps a margin at its edge, and there is no leave delay. `who` and
  `which` count as for the home, among the people whose presence is known:
  `first` arrives when none of them was in the zone, `last` leaves when
  none of them is in it any more, `everyone` is the last of the residents to
  arrive or leave; the household plays no part. `falls_asleep` and
  `wakes_up` are refused with a zone, and so is a zone the home does not
  have. Coming into a zone first, after the core started or after the
  person's place was not known, is not a change.
- **The home's mode** (Home, Away, Night, Holiday;
  [API](api.md#the-homes-mode)) fires `home_mode` when it changes,
  whatever changed it: HomeSM by itself, a person by hand, a rule. `from`
  and `to` are each one of the four, and either or both may be left out
  ("when the home becomes Away", "when the home stops being on holiday").
  `trigger.value` is the mode it changed to and `trigger.previous_value`
  the one it changed from, both one of the four. A home's first mode is
  not a change. A change a rule's step made carries the run as its cause,
  so a rule that sets the mode is not started again by its own change.
- **Times are the home's.** A time of day the clocks skip fires at the same
  time after the change (02:30 becomes 03:30 summer time); a time that
  happens twice fires once, at the first. Sunrise and sunset are when the
  sun's centre is 0.833° below the horizon, dawn and dusk 6°; a `sun`
  trigger needs the home's location, and a rule without it is refused. A time
  or a sunset that passes while the core is stopped does not fire later.
  The home's time zone and location are its own where it has them, else the
  installation's ([API](api.md#a-homes-time-zone-and-location)). When they
  change, the home's documents are checked again, every time and sun
  trigger is worked out for its next moment and its timer set to it, and
  every expression that compares with a time (`becomes_true`, a run's
  `wait_until` and `wait_for`) is evaluated again at once, as when such a
  moment comes; a delay keeps its length. Another home's rules are not
  touched.
- **At the time a value holds.** A `time` trigger's `at` may be a value of
  the home instead of a written time: a time of day (a helper's alarm time)
  fires on the days at that time; an instant (the start of a holiday) fires
  once, at it, and takes no `days`. When the value changes, the trigger waits
  for the new time; while it has no reading, the trigger waits for one. Any
  other type is refused.
- **Triggers do not poll.** A value trigger is an entry in an index, a time
  trigger one timer; `becomes_true` is evaluated again only when a value it
  reads changes, and at the moments a time it compares with is reached: a
  time of day, midnight, sunrise or sunset, or the moment a comparison with
  `now` or with `unchanged_for` crosses over.
- **A trigger's expressions** (`becomes_true`, `from`, `to`, event `data`)
  read the home only: there is no run yet, so no variables and no trigger
  facts.
- **Lists and this machine are devices**
  ([capabilities](capabilities.md#lists-and-this-machine)). An item added to
  a list, ticked off, removed or falling due is an `event` of the list's
  `list` capability (`item_added`, `item_done`, `item_removed`, `item_due`)
  with the item's `text`, and with `by` when a person or a wall panel did
  it, which `data` can match and `trigger.item` (the text) gives to the
  steps; its commands add, tick off, put back and remove items and remove
  what is done. The values of
  the machine HomeSM runs on (processor, memory, free space, temperatures)
  start rules like any value: `[SMHUB/data].storage.free < 1 GB for
  10 min`.

### Causes and loops

Every command a run sends carries its cause: `rule`, `routine` or `scene`,
the document's id, and the run as `parent`. The core passes that cause on
with the change that follows. A change whose cause is a run of the same rule,
directly or through a chain of other rules and routines, does not start the
rule again: the trace records the trigger as `ignored`, with the reason. A
chain of more than 8 rules and routines is cut the same way. A change made by
a person, a device or a module always starts it. So two lamps kept in step by
one rule switch once, not back and forth.

**The home's own messages start nothing.** A message the home writes in
chat, whichever automation wrote it, starts no rule: neither the rule that
wrote it nor any other. With the chain's limit of 8, automations cannot
answer themselves or each other in a conversation.

**The person behind a run.** A run that acts on what a person said or
pressed goes only as far as that person may go:

- a run started by a `message` has the writer as its person;
- an answer or a reply in words that ends a `send_message`'s wait makes
  whoever gave it the run's person from then on; so does an answer to a
  notification's button that a `notify`'s wait takes, and the writer of
  the message a `wait_for` of a `message` takes;
- a routine's button, on a message of chat and on a notification alike,
  runs its routine with the person who pressed it as its person;
- the person goes with the run into the routines and scenes it runs, and
  into the rules that its changes start (their cause names the run), also
  after the run ended.

In such a run each command is checked when it is sent, against that person
as they are at that moment:

- **A protected kind** (a lock, an alarm panel, a garage door, a gate): any
  command, not only one that opens, is sent only when the person may give
  it by hand now: their right for protected kinds on that device, their
  hours, the home network only, their sign-in. Naming them in the rule does
  not lift this.
- **Any other command** is sent only to a device the person may control,
  unless the rule names them: in the `from` of a `message` trigger for the
  writer, in a `send_message`'s `answer_from` for whoever answered it, in a
  `notify`'s `to` for whoever answered the notification, by their own id or
  by a group they are in. Naming is the rule's author vouching for them, who
  chose whom to ask: the command is then sent as any rule's command is,
  without that person's own check. A command to a protected kind still needs
  the person's own right, as above. It holds for the run of the rule that names them and
  for the routines and scenes that run runs; a rule that the run's changes
  start checks the person's own right.
- **A command left out** is not sent: it ends `failed` with the evidence
  `not_allowed` ("not_allowed: Mia may not control Hall lamp"), the trace
  says so, and its `failed` steps and `on_failure` apply as for any failed
  command. A person who can no longer be found (removed from the home, or
  whose sign-in was taken away) counts as a person with no right. The
  confirmation after an arrival ([Then: steps](#then-steps)) applies
  besides.
- **A run's person is never lost.** What a run causes carries, in its
  cause, whether a person stood behind the run at that moment. A change
  whose cause says so starts a rule with the person the run has when the
  change arrives; a trigger's `for` keeps that person until it has lasted,
  however long. The run can no longer be found when it is neither in
  progress nor among the 256 runs that ended last (kept across a restart):
  then the rule judges its commands as from a person with no right, and it
  never runs as if nobody were behind it. After a restart a `for` that
  counts again reads the cause of the value it waits on in the same way;
  a value whose cause the core let go to keep its limit
  ([Limits](#limits)) counts as changed by a person with no right. A run
  that asked a question nobody answered has no person, and what it causes
  starts rules as any change does.

### Calendars in rules

A calendar event starts a rule, and a rule adds, changes and removes
events. Calendars are read and written through the home's one stream of
time items ([API](api.md#calendars)), at the level of the person who saved
the rule.

```json
{
  "id": "before_dentist", "kind": "calendar", "moment": "starts", "offset": "-PT2H",
  "calendars": ["d_family"], "people": ["u_mia"],
  "words": { "match": "any", "words": ["dentist", "doctor"] },
  "catch_up": { "policy": "late", "within": "PT30M" }
}
```

**Moments** (`moment`), each its own card in the editor:

| `moment` | Fires | Fields |
|---|---|---|
| `starts`, `ends` | when an event starts or ends, `offset` before (`-PT2H`) or after it: from 30 days before to 24 hours after | `offset` |
| `day` | a day before or after an event at a time of day ("the day before at 19:00", "the day after at 09:00"), which stays right across summer time | `of` (`starts`, the default, or `ends`), `day` (-30 to 1), `at` |
| `reminder` | one of the event's own reminders is due: minutes before a timed event's start; before an event of whole days, a time of a day before it on the home's clock (1740 is 2 days before at 19:00, also across a summer-time change) | |
| `added`, `changed`, `removed` | the calendar's store took that change: in HomeSM, in the account a synced calendar lives in, or from a phone; `changed` only for the `fields` named, when given | `fields` |
| `busy`, `free` | a person becomes busy or free in the calendars, free time shorter than `gap` (up to 2 hours) counted as busy | `person`, `gap` |
| `day_type` | the day's type changes ([Day types](#day-types)), the home's or a person's, `to` one type when given | `person`, `to` |

- **The index covers the moments.** The core keeps every calendar's
  occurrences from a day back to 37 days ahead; a moment later than 24
  hours after an event is not offered, and an offset of up to 30 days
  before reaches into it.
- **`added`, `changed` and `removed` come from the stores**, never from an
  occurrence that comes into the index or leaves it: a sync again, a full
  sync of an account, the new day at midnight and a calendar moved to
  another module fire nothing. A change to a copy of a HomeSM event is a
  change of the original.
- **One event, one moment.** A copy of a HomeSM event in a synced calendar
  (`copy_of`) has no moments of its own: its original has them. An event
  two of the watched calendars hold (one iCalendar UID) fires once, for
  the calendar that comes first in `GET /calendars`' order for the rule's
  saver. So a rule on the family's calendar and Amy's Google calendar, or
  on every calendar, runs once for an event in both.
- **Holiday layers** (`holidays:<area>`, the home's areas) may be named in
  `calendars` and in the `{calendars}` node: "the day before a public
  holiday at 19:00" is a `day` moment on a holiday layer. A layer holds
  the area's days; the school holidays, where the home's setting takes them in,
  are one event a period over its days on the school layer, as `GET /calendar/items` gives them:
  the layer of the school type the home names (`holidays:DE-MV:bbs`, every
  period of its school holidays, its region's too), else the region's own
  school layer (`holidays:DE-BY:school_holidays`). So "the evening before
  school holidays" is a `day` moment on `holidays:DE-MV:bbs` (`calendar
  "holidays:DE-MV:bbs" day -1 at 19:00` in the text view), or on
  `holidays:DE-BY:school_holidays` where the home names no school type,
  and the region's layer holds the public days alone. Every calendar
  the rule may read, when `calendars` is left out or the node's list is
  empty, includes the home's holiday layers. When the home's holiday setting
  changes, a rule, routine or scene that names a layer
  that went names the one that took its place, as a person's saved sets
  do: the school type's for its region's own school layer (the home names
  `DE-MV:bbs`), the region's own again when the home no longer names it,
  the new first area's for the old first. The core stores it so, with no
  change of its own in the record (undoing the areas moves it back). One
  that names a layer that went with none in its place no longer checks
  (`unknown_id`), and says so, until it is changed or the layer comes
  back.
- **Filters**, cards of their own: `calendars` (every calendar the rule may
  read when left out; at most 20), `events` (the events, by iCalendar UID,
  an action is attached to: at most 20, matched at any level, never by
  text; [Protected devices](#calendars-in-rules)), `people` (events for one of them),
  `tags` (with one of them), `place` (holding the text), `all_day` (true:
  whole days only; false: timed only), `busy`, `status` (`confirmed` and
  `tentative` when left out), `words` (in the title, in any case: `any`,
  `all` or `none` of up to 10 words), and `skip` (events made by
  `this_rule`, the default, by `any_rule`, or `none` left out).
- **Run mode.** A rule with a calendar trigger runs in `queue` when it names
  no `mode` ([Mode](#mode)), so two events at 08:00 both run.
- **Planned, not polled.** Each moment is a timer of the home's rules,
  planned again when a calendar changes; a moment whose instant has come
  before its timer's turn still runs when its calendar changes first. A
  moment that passed while the core was stopped, or in the first 2
  minutes after it started, before its calendar came in (a synced
  calendar's index comes from its module after the start), follows the
  trigger's `catch_up`: `skip`, or `late`,
  run when the core is back if that is no later than `within` after it
  (15 minutes when left out, at most 120); `late` within 15 minutes when
  `catch_up` is left out. The trace says which applied when the run is
  more than a minute late, or when it skipped (the trigger's facts'
  `catch_up`, or the ignored run's note). A moment fires
  once: a mark of the rule, the trigger, the occurrence, the moment and
  the instant planned is written durably before the run's first step and
  kept 48 hours (at most 2,000), so an event that moves fires once at its
  new time, and a restart does not run it twice.
- **Levels.** A rule reads calendar text at the level of the person who
  saved it, checked when it is saved and at each run. Every filter and
  function matches only what that person sees of an item: an item seen at
  `busy` never matches `words` (with `none` too), `place` or `tags`, and
  `people` matches only an item seen at `full`; `changed` fires only for
  `fields` the saver sees; at `titles` a run has no `event_people`,
  `event_tags` or `event_origin`, and at `busy` no title or place either.
  `calendar_has()`'s words, `events()` and a schedule helper's `tags` and
  `words` read the same way. It writes only to calendars that person may
  change. A rule nobody saved (from a recipe, say) reads home calendars at
  the level they give everyone (`levels.others`), and personal calendars
  not at all. A rule whose saver left the home reads no calendar at all:
  its calendar triggers fire nothing and its calendar steps fail
  (`calendar_steps_stopped`, in rule health too) until someone saves it
  again. The rest of a rule runs as the home's, as before. A step
  that sends text where others see or hear it (a notification to another
  person, a speaker, a message to a chat or a topic, a `send_message` into
  a conversation of the home's chat, a question to an AI
  model, a web request, and every command's argument of type `text`: a
  list's item, a printer's page, a speaker's words, a helper's text, and
  the title, place, notes and tags an `add_event` or `change_event` writes
  into a calendar) is refused (`calendar_text`) when its text holds
  what a calendar gave the run that someone it reaches may not see: the
  event that started it, `events()`, `next_event()` and `calendar_has()`,
  each at the level it needs (`titles` for a title or place, `busy` for a
  time or whether there is an event). Someone else's personal calendar's
  title or place never goes where others see or hear it, nor into another
  calendar; a home calendar
  goes to a person who sees it at that level, into a conversation only
  when every member it then has sees it so, into another calendar only
  when everyone who sees that calendar at that level sees it so too, and
  to a speaker, a group of
  recipients, a list, a printer or out of the home only when the household
  as a whole
  (`levels.others`) does; a speaker says a personal calendar only when its
  owner lets speakers say it, and out of the home goes only the saver's
  own personal calendar; holiday layers are everyone's. Which lists an
  event links follows its title, so `list_items(trigger.event_lists)`
  needs `titles` of the trigger's calendar. A list's items that
  `list_items()` read (`list_text`) go to a person only when that person
  sees the list, and to a speaker, a group of recipients, a calendar, a
  list, a printer or out of the home only when everyone who lives in the
  home sees it. It is checked when the rule is saved (for the lists a step
  names; a group of people a notification names as its people then; a
  `send_message` as for a group of recipients), and again at each
  run against the recipients it actually has then (a group's people, a
  room's speakers, `trigger.person`, a conversation's members) and what
  its texts then read (the lists of the event that started it too), where
  it fails as a step.
- **Writing.** A step adds, changes and removes events with the calendar's
  commands (`add_event`, `change_event`, `remove_event`,
  [capabilities](capabilities.md#the-catalogue)) on any calendar that takes
  them, HomeSM's own first; `unique` adds only when no event of that title
  starts then ("find or add"); a template fills a step's arguments in the
  editor. Its commands see only the events the rule's saver may change: an
  event the saver sees below `full`, one capped by `private`, and a meeting
  of a synced calendar are as if absent, so `unique` adds beside them and a
  removal by title or id finds nothing. A step that removes by `event`
  needs no title: the check fills `title`, which is then ignored. A step
  never sets `copy_of`, which is the core's own (the check refuses it).
  Lists given to a text argument of a calendar command (`event_people`,
  `event_tags`, a list of people or texts) are written in the command's
  form, ids and texts separated by commas. A synced calendar takes a
  rule's write only once its account has given the permission to write; a
  rule cannot ask for it, and rule health says so (`account_write_needed`).
- **The event that fired.** For a `calendar` trigger with a moment of an
  event (`starts`, `ends`, `day`, `reminder`, `added`, `changed`,
  `removed`), the target `{ "trigger": "part" }` is the `main` part of the
  calendar that holds the event, and `event_calendar_id` that calendar; a
  step changes or removes the event that fired with it and `event_id`
  (and `event_occurrence` for one occurrence). `busy`, `free` and
  `day_type` have no such part. The check refuses `change_event` or
  `remove_event` on `{ "trigger": "part" }` unless every calendar the
  trigger can name has the feature (`change`, `write`).
- **Loop guards.** An event a rule wrote carries the rule and its run as
  its origin: a column in HomeSM's own calendars, and in a synced
  calendar the record `calsync` keeps of what it wrote (it also writes
  Google's private extended properties or `X-HOMESM-ORIGIN`, but never
  takes an origin back from them, which anyone with access to the account
  could set). The event `added` carries the cause of the command that
  wrote it, and `changed` and `removed` the cause of that change (none for
  a person, a phone or the account), so the chain of 8 and the guard
  against a rule starting itself hold for calendars too
  ([Causes and loops](#causes-and-loops)); the moments `starts`, `ends`,
  `day`, `reminder`, `busy`, `free` and `day_type` carry no cause, and
  `skip` reads the event's origin. The echo of `calsync`'s own write fires
  nothing. Rule health warns when a rule writes into a calendar its own
  calendar trigger watches (`starts_itself`). A rule writes at most 20
  events an hour, counted by each run's root cause: the first rule of its
  chain, so the writes of a routine it runs, and of a rule a change its
  run made starts, count against it (a routine a person runs is no
  rule's). A write past that fails as a step.
- **Protected devices.** Event text never commands a device: an action
  tied to an event is set up in HomeSM, by the event's UID (a calendar
  trigger's `events`, at most 20 UIDs: only those events fire it, whatever
  their text says), and runs with the rights of the person who set it up:
  its steps on devices are commanded as the person who saved the rule, in
  that home, so a lock needs their right to command protected kinds, and
  a step they may not take fails with why (`not_allowed`); once they left
  the home its steps stop (`calendar_steps_stopped`). A run of it that has a
  person behind it ([Causes and loops](#causes-and-loops)) goes only as far
  as both that person and who set it up may: each command needs both their
  rights, and fails with why (`not_allowed`) where either lacks one. A rule with a step on a lock, a
  door or the alarm panel reads calendars only from calendars an
  administrator marked `trusted`, which are calendars kept in HomeSM, and
  from the home's holiday layers: in its triggers, its conditions and its
  functions, and in the calendars `day_type()` takes days off and vacation
  from, which then leaves the others out. A calendar's values (`event`,
  `next_event`, `next_starts`, in a condition, an expression or a value
  trigger) and a generic `event` trigger on a calendar are calendar inputs
  too. Such a rule names its
  `calendars`, in its triggers and in every `{calendars}` node (left out
  or empty is `untrusted_calendar`, since every calendar the rule may read
  can grow). Anything else is refused when it is saved
  (`untrusted_calendar`); trust is checked again at each run, and a
  calendar that lost it is left out of the run and shown in rule health
  (`calendar_untrusted`).
- **No rule reads a calendar its saver sees `hidden`:** not its values,
  not its events (`unknown_id`, as for one that is not there). A generic
  `event` trigger on a calendar filters only by what carries no text of
  the event (`event`, `occurrence`, `starts`, `ends`, `all_day`, `busy`,
  `kind`, `changed`): its words, place, people and tags are filters of the
  trigger "A calendar event", read at the saver's level (`shape`
  otherwise).
- **Trying it.** The editor lists when a rule would fire in the next 14
  days (`GET /automation/rules/{id}/moments`, or `POST
  /automation/moments` for a draft: at most 200 moments), and runs a rule
  dry with an event chosen ("Try with this event", `pretend_calendar` in
  the run's body), which writes nothing. Both read calendars at the lower
  of the levels of the rule's saver and of the person trying it.

**A schedule from a calendar.** A helper of the type `calendar_schedule`
([API](api.md#a-schedule-from-a-calendar)) follows events that match:
on while one runs, off otherwise, or with `values` a number while one runs
(`on`, and per tag in `tags`) and another while none does (`off`): "while
an event tagged `office` runs, 21 °C, else 18 °C". It is worked out again
at start and after each sync, so a home whose hub was down at 08:00 still
heats the office; it is the answer for long events and long outages,
where a moment would be missed.

**A wake-up alarm.** A helper of the type `alarm`
([API](api.md#a-wake-up-alarm)) is one person's alarm: it rings at the
weekday's time, skips the days of that person's own types it is set to
skip (by the most specific type that holds, so a public holiday on a
Monday skips), and rings earlier for their first event of the day. Rules
read its values: `state` (`off`, `ringing`, `snoozed`), `next`, `ahead`
(`next` less a number of minutes), `why`, `snoozed_until` and `skip_next`,
none of which carries anything of an event. "When the alarm begins to
ring" is `value_changes` on `state` from `off` to `ringing`, so a snooze
does not start it again; "before the alarm" is `time at [Alarm].alarm.ahead`,
an instant that fires once and waits for the next one as it changes. Its
commands are `snooze`, `stop`, `skip` (`skip_next`) and `ring`.

#### Day types

What kind of day it is, for the home or a person, the most specific
first: `vacation`, `day_off`, `public_holiday`, `half_day`,
`school_holiday`, `weekend`, `workday`. Several may hold at once:
`day_type()` gives the first of them in that order, `day_is()` tests any
one. They come from the holidays of the home's areas (or the person's own)
and the kinds that count as days off there, the workday helper's own days,
school holidays where there are data, the weekend of the first of the areas
(Saturday and Sunday unless its data say otherwise), and, for a person only, their
calendars marked `days_off` or `vacation`; the home's `vacation` is
exactly its holiday (`on_holiday()`). A day's type is a level, not an
edge: it is worked out again after every restart and every sync, and the
trigger `day_type` fires when it changes.

- **Whose calendars count.** A person's day type, and whether they are busy
  or free (the API's `/calendar/days`, the moments `busy`, `free` and
  `day_type`, and the functions `busy()`, `free_between()`, `day_type()`,
  `day_is()`, `is_workday()` and `school_day()`), are worked out only from
  the calendars the asker, or the rule's saver, sees at `busy` or above; a
  calendar marked `days_off` or `vacation` counts only when they see it at
  `titles` or above. So a rule or a page never learns from a day type what
  a calendar it may not see holds.
- **In the day pickers.** A `time` trigger's `days` takes day types beside
  the days of the week: a day counts when its weekday is listed or one of
  the listed types holds on it for the home (`["workday"]`, `["sat",
  "public_holiday"]`). A weekly schedule helper has a variant per day
  type (`variants`, at most 7, [API](api.md#workdays-and-holidays)): on a
  day one of them holds for the home, the most specific in the order
  above, its `weekly` periods replace the helper's own.

### When rules run next

A plan of the coming hours ("The car charges 01:00–04:00, cheapest", with
"Not tonight") reads when the home's rules will fire, and a person leaves
one run out without turning the rule off.

**The coming runs** (`GET /automation/next?hours=`, 1 to 48, 24 when left
out) are every moment a rule of the home that is on and checks fires at
from now to then, from the triggers that can be planned by time:

| Trigger | Its moments |
|---|---|
| `time` | each time on its days; at a value, from the value as it is now (an instant once) |
| `sun` | each sunrise, sunset, dawn or dusk with its offset, at the home's location |
| `calendar` | its moments as the preview gives them ([Calendars in rules](#calendars-in-rules)), read at the lower of the levels of the rule's saver and the asker: an event the asker does not see gives none |
| `best_hours` | the hours chosen from the forecast as it is now, which may change: with `in_a_row` one moment at their start, `until` their end; else one for each hour, `until` its end, the hours of its stretch that already fired counting as they do for the trigger |

- **Not planned:** a trigger that waits for a value, an expression, an
  event, presence, the home's mode, the system, a message or a webhook,
  and a calendar trigger's `added`, `changed` and `removed`. A rule whose
  only triggers are such has no moments.
- **A moment is when the rule fires**, not a promise that it acts: its
  condition, its `cooldown` and its mode are not evaluated. While a
  building has the home's rules paused there are none.
- **Times are the home's**, as for the triggers themselves
  ([When: triggers](#when-triggers)): a time the clocks skip comes at the
  same time after the change, one that happens twice once.
- **What each says:** the rule and its name; `at`, and `until` where the
  trigger knows it; the trigger's place in `when`, its id and kind; for
  `best_hours` its `pick` with the forecast's device, capability and value,
  so that a screen says "cheapest" or "sunniest"; the devices the rule's
  steps command, itself or through the routines and scenes it runs (its
  `command` steps' targets, every part of a kind in a place as it is now,
  the players of a `say`), of those only the ones the asker may see, at
  most 50; and `skipped` when a skip covers it. Every person of the home
  reads it, as they read its rules. The earliest come first, at most 200,
  with `more` when there were more.
- **Worked out at most every 30 seconds** for each home and asker, for
  the whole 48 hours, of which each number of hours asked is the slice,
  and again at once after a rule, a skip, a calendar, the forecast a
  `best_hours` trigger reads or the home's time changes. Where the 48
  hours hold more than 200 moments, a slice that reaches the 200th says
  `more`.

**Leaving a run out** (`POST /automation/rules/{id}/skip` with a moment's
`at`; `DELETE` with `?at=` takes back the skip that leaves out the rule's
moment nearest it within a minute, as the coming runs give them now, so a
`best_hours` run whose hours moved is taken back at its new `at`, else the
skip nearest it within a minute) needs the right a run by hand needs
(`control`). The skip names
the rule's moment of the next 48 hours nearest `at`, as the asker reads
them, within a minute (of two as near, the earlier); a time with none is
refused (`invalid`).

- **The firings within a minute of that moment** do not run, from any of
  the rule's triggers: each is kept as a trace `ignored` whose note says
  who left it out ("skipped by Amy") and whose fact `skipped_by` is their
  id. It is not a run: the rule's last run, its cooldown and its mode are
  as if it had not fired, and while a building has the home's rules paused
  the trace says that instead. The rule runs at its next moment as before.
- **A `best_hours` run left out holds for its stretch of the day,**
  wherever the forecast moves the chosen hours. With `in_a_row` the
  trigger's hours in a row in that stretch do not run, and the coming runs
  mark them `skipped` where they are chosen now. Without it the hour left
  out counts as one of the `hours`, fired: the stretch has one fewer to
  choose, so the rule runs there one time fewer, and the hour itself stays
  among the coming runs, `skipped`, with its trace at its time. The next
  stretch is chosen as ever.
- **A skip goes once its moment has passed,** a `best_hours` one once its
  stretch has ended; one whose calendar moment passed while HomeSM was
  stopped stays while that moment can still be caught up after the start,
  and leaves it out too. A skip is kept by its moment (a `best_hours` one
  by its trigger and stretch too), so changing the rule keeps it; removing
  the rule removes it, on the disk too.
- **Kept across a restart** in `state.db`, written through to the disk
  before the answer: an answer means it is on the disk, and a write that
  fails changes nothing and is answered `500 internal`. At most 20 a rule
  and 200 a home (`429 limit_reached`, `limit` `skips`); a skip already
  there answers as it is.

### If: the condition

One expression of type boolean. Left out, it is true. Evaluated once, after a
trigger fires and before the mode decides. The trace keeps its result and the
value of every part of it. A trigger whose condition does not hold is kept as
a trace with no steps; it is not a run: it is not in the activity log and does
not change the rule's last run.

### Then: steps

A list of one to 100 steps, run in order. Each has an `id`, a `do` and the
fields for it. `enabled: false` skips a step and leaves it in place.

| `do` | What it does | Fields |
|---|---|---|
| `command` | sends a command to a part, or to every part of a kind in a place | `target`, `capability`, `command`, `args`, `wait_for_outcome`, `timeout`, `retry`, `failed`, `on_failure` |
| `delay` | waits for a duration | `for` (an expression of type duration) |
| `wait_until` | waits until an expression is true, optionally for a time, at most until `timeout` | `expr`, `for`, `timeout`, `on_timeout`, `timed_out`, `reminder` |
| `wait_for` | waits for a trigger, at most until `timeout` | `trigger`, `timeout`, `on_timeout`, `timed_out`, `reminder` |
| `if` | runs the first branch whose condition holds, else `else` | `branches`, `else` |
| `repeat` | runs steps `count` times, `while` or `until` a condition holds, or `for_each` item of a list; at most `max` times and `timeout` long in all | one of these, `max`, `timeout`, `on_timeout`, `steps` |
| `parallel` | runs two to ten lists of steps, its paths, side by side; goes on when every path is done, or the first, or a number of them | `branches`, `continue_after`, `others` |
| `set` | sets a variable of this run | `variable`, `value` |
| `run_routine` | runs a routine with arguments, and waits for it unless `wait` is false | `routine`, `args`, `wait` |
| `apply_scene` | applies a scene, with a transition where devices support one | `scene`, `transition` |
| `snapshot` | remembers the current settings of some capabilities of some targets, in a variable | `targets`, `capabilities`, `into` |
| `restore` | puts back what a `snapshot` remembered | `from`, `transition` |
| `notify` | sends a notification to people, and may wait for an answer | `to`, `title`, `message`, `importance`, `actions`, `wait`, `answer_into`, `picture` |
| `say` | says a text on speakers: a voice makes a clip of it, which the players play at once; it ends when they have played it | `text`, `voice`, `voice_name`, `on`, `volume`, `retry`, `failed`, `on_failure` |
| `presence` | marks a person, or every resident at home, as home, away, asleep or awake | `person` (a person or `everyone_home`), `set` (`home`, `away`, `asleep`, `awake`) |
| `switch_rule` | turns another rule on or off, as the switch on its page does; off stops its runs | `rule`, `on` |
| `set_home_mode` | sets the home's mode, as a person does by hand: Home, Away or Night | `mode` |
| `stop_runs` | stops the runs in progress of a rule or routine, and those waiting their turn; it stays on. Naming its own rule, its other runs stop and this one goes on | `rule` or `routine` |
| `ask_ai` | asks an AI model a question with values of the home in it, waits for the answer and puts it in a text variable; the model may call the tools of the MCP servers it names | `ai`, `prompt`, `max_words`, `tools`, `into`, `timeout`, `failed`, `on_failure` |
| `web_request` | sends a web request to a web service of the person's own, waits for the answer and puts its body in a text variable | `service`, `method`, `path`, `headers`, `body`, `content_type`, `into`, `timeout`, `failed`, `on_failure` |
| `send_message` | writes a message as the home in a conversation of chat, and may wait for an answer ([Chat](#chat)) | `to` (`home`, a `cv_` id, `reply`), `text`, `mention`, `reply_to`, `picture`, `actions`, `wait`, `answer_into`, `answered_by_into`, `reply_into`, `answer_from`, `quiet`, `failed`, `on_failure` |
| `stop` | ends the run, as an error if `error` is true | `reason`, `error` |

- **Commands wait for their outcome** (`confirmed`, `sent`, `stored`,
  `failed`, `unknown`; [module protocol](module-protocol.md#commands-and-their-outcome))
  unless `wait_for_outcome` is false. `stored`, a write to a synced
  calendar that its module holds and delivers later, is a success, and the
  trace shows it; one given up after 24 hours is the calendar's event
  `write_failed`, which a rule can start from. `timeout` is at most 60 s and defaults
  to 10 s; when it passes, the outcome is `unknown`. The engine waits a second
  longer than the timeout, so that the core's own `unknown`, with its
  evidence, comes first.
- **A failed or unknown command** continues the run, which ends
  `finished_with_problems`, and is marked in the trace and the activity log.
  `on_failure: stop` ends the run as an `error` instead. `on_failure` applies
  to every step that can fail: a command, `say`, `apply_scene` and `restore` (failed
  or unknown), `ask_ai` (no answer), `web_request` (no answer, or a status
  that is not 2xx), `send_message` (it wrote nothing: `chat_off`,
  `not_member`, `limit_reached`, `failed`), `run_routine` (the routine did not
  finish), and any step whose value has no result (a delay of a missing
  value). A command's `retry`
  (`times`, 1 to 5, and a `gap` of at most 10 minutes) sends it again while
  it fails or stays unknown, each try a step of its own in the trace; then
  its `failed` steps run, and only after them `on_failure` applies. Both
  need the run to wait for the outcome. A part may have acted though
  nothing was heard of it, so a try goes only to the parts whose outcome
  was `failed` or `unknown`, never again to one that succeeded, and a
  `toggle` is sent again as what it meant: `turn_off` to a part that was on
  when the toggle was first sent, `turn_on` to any other, one whose state
  was not known among them.
- **A command to a group** (a place and a kind) goes to every part of that
  kind in the place, or in its inner places with `include_inner_places`, that
  has the capability and the feature the command needs, if it needs one (the
  room's blinds that tilt, for `set_tilt`). A part's kind is its own, or its
  device's. A step for one part without that feature is a problem of the
  check, and the core refuses the command. A device
  whose firmware is too old for its module is left out
  ([API](api.md#firmware-too-old)); a command to it alone fails with
  `firmware_too_old`. The step's outcome is the worst of the parts' outcomes
  (`failed`, then `unknown`, then `stored`, then `sent`, then `confirmed`); each part's is
  in the trace. A group with no such part is not a failure: the step's result
  is `no_parts`.
- **Protected kinds** (locks, alarms, garage doors, gates): a rule may
  command them, since a person built it, and the rule shows it: its state is
  marked `protected` when it commands a device of a protected kind, itself or
  through a routine or scene it runs. Their commands never come from a draft
  until a person approves the rule. In a run that a person's message, answer
  or button carries, they go only where that person may give them by hand
  ([Causes and loops](#causes-and-loops)).
- **Unlocking after an arrival waits for the person.** In a run whose cause
  began with an arrival (its trigger, or a rule or routine started by such a
  run), a command that unlocks a lock (`lock.unlock`), disarms an alarm panel
  (`alarm_panel.disarm`), or opens a garage door or a gate
  (`window_covering.open`, or `set_position` above 0) is sent only after the
  arriving person confirms it on a notification ("Unlock Front door?" with
  "Unlock" and "Not now"), within 2 minutes; otherwise the command ends
  `failed` with the evidence `not_confirmed`, nothing is sent, and the
  question is closed. An address
  on the Wi-Fi can be copied and a tag can be taken: an arrival is not proof
  of who stands at the door. A person without a sign-in cannot confirm: the
  check refuses a rule whose arrival trigger names only such people and that
  sends such a command. Locking and arming need no confirmation.
- **Marking presence.** `presence` sets a person's presence as the person
  would by hand, with the run as its cause; `asleep` makes the person home,
  and `away` ends sleep. `everyone_home` is every resident at home. A person
  whose tracking is off is left alone, and the step's result says so
  (`presence_off`); a step that changes nothing is `unchanged`.
- **Setting the home's mode.** `set_home_mode` chooses Home, Away or
  Night, with the run as its cause; it holds until the mode HomeSM works
  out by itself next changes ([API](api.md#the-homes-mode)). Holiday is the
  holiday, which a person sets with its days: the check refuses `holiday`
  here, and while the home is on holiday the step changes nothing (its
  result is `on_holiday`). A step that sets the mode the home has already
  is `unchanged`.
- **Every wait has a limit.** `wait_until` and `wait_for` require `timeout`;
  `on_timeout` says whether the run goes on (default) or stops (the run ends
  `stopped`). A wait's `timed_out` steps run when its limit runs out, and
  only then: the run goes on after the wait once they are done, or stops
  if `on_timeout` says so ("Wait until the door is closed, at most 10
  minutes; if not, tell me"). A wait's `reminder` (`after`, `steps`) runs
  its steps beside the wait once it has waited `after`, and the wait goes
  on waiting; a wait that ends first has no reminder, and one due after
  the limit is a problem. A `send_message`'s wait for an answer is its
  own `wait`, at most 7 days, and ends with nothing when it runs out
  ([Chat](#chat)). A `repeat`'s `timeout` limits all its passes
  together: it is looked at before each pass, a pass already running is not
  cut short, and `on_timeout` says whether the run then goes on or stops.
  Delays and timeouts are at most 7 days. A `timeout` counts
  from when the step starts waiting, not from when the run started. The
  `for` of a `wait_until` counts from when the step starts waiting, or from
  when the expression becomes true while it waits.
- **Waiting runs survive a restart.** A run waiting in a step is kept in
  `state.db` and resumes after a restart; a delay that ended while the core
  was stopped ends at start, and a command whose outcome had not come is
  `unknown`. Every run is kept at an orderly stop. Without one (a power
  cut), a run that waits, or waited, for an answer, a notification's or a
  message's, comes back with the routines it runs: it is kept when that
  wait starts, when it leaves a wait for an answer, a delay or a
  `wait_for`, and when it ends, so that it never comes back to one of
  those waits it already left, and not at all once it ended; it is not
  kept again after each command's outcome, so its commands since the last
  of those points may go again. An answer that moves it on is
  acknowledged only once that is on the disk, and a notification, with every
  copy of its question, is written as answered only after it. An answer that cannot be written is refused
  with `internal`, though the run took it and goes on: the same answer sent
  again is written then, and no run takes it twice. A stop before it is
  written brings the wait back with its question open, never a wait whose
  question was answered. Other runs and the runs waiting their turn are
  kept at an orderly stop only. A run whose document was changed
  meanwhile, or no longer checks, does not resume; its trace says so.
  Changing a document stops its runs in progress. A kept run holds no person's words: a run that resumes has no
  value for `trigger.text` or a variable that carries words, and its trace
  says so ([Traces](#traces)).
- **Waiting for a message.** A `wait_for` may wait for a `message` trigger.
  It is heard as the trigger is, only in conversations its rule's saver is
  in ([Chat](#chat)), and its writer becomes the run's person
  ([Causes and loops](#causes-and-loops)). Every `wait_for` that waits
  for a message the stored one is heard by takes it as its answer, not only
  the one that waited longest. Its words reach no step: a rule that wants
  the words of an answer asks with `send_message` and `reply_into`.
- **Variables.** `set` changes a variable the document declares (or a
  routine's parameter), with a value of its type; a value with no result
  leaves the variable with none. A path of the same run waiting in a
  `wait_until`, or a `wait_for` of `becomes_true`, that reads the variable
  looks again at once, so one path can wait for another to get to a point.
  Steps make variables of their own: a notification's `answer_into` (one of
  the step's answers), `for_each`'s `as` (an item of the list), a
  snapshot's `into`, the `into` of `ask_ai` and of `web_request` (a text),
  and a `send_message`'s `answer_into` (one of its answers: the button
  pressed), `answered_by_into` (a person: who gave the answer) and
  `reply_into` (the first reply in words, text that carries words,
  [Words stay where they were written](#words-stay-where-they-were-written)).
- **Notifications** go to signed-in browsers, to the channels each person
  chose (below) and, once there are apps, to phones. `to` is people and
  groups of people, `everyone` (the people who live here), or
  `everyone_home` (those of them known to be at home). A group (`g_`) is
  its people when the step runs, the groups inside it included, and each
  person is told once, however many times `to` names them; this holds with
  chat off too. A group that does not exist is a problem of the check, and
  removing a group checks the home's rules again. With no one to tell (an
  empty group too), the step's result is `nobody`. `actions` are up to three buttons.
  A button either runs a routine (its action id is
  `routine.<id>`) or gives an answer (its id is the answer): with `wait`, the
  run waits that long for the first answer and puts it, or nothing, in the
  variable `answer_into` ("The washing is done. Remind me later?"). Dismissing
  the notification, or pressing a routine's button, ends the wait with
  nothing. The question is one for everyone it went to: when its wait is
  over, however it ended (answered, dismissed, out of time, the run stopped,
  its rule changed or removed), the copies nobody answered are closed, with
  the answer, or as `dismissed` when there was none; the one who answered
  keeps theirs as they answered it. After a start the same: a copy whose
  wait did not come back is closed. Without `wait` each person's copy is
  their own and stays open until they answer or dismiss it. Whoever answers
  becomes the run's person from then on, and being in `to` counts as being
  named by the rule; a routine's button runs its routine with the person who
  pressed it as the run's person ([Causes and loops](#causes-and-loops)). A
  wait for an answer survives a restart like any other. Values in
  the text are written in English, with their unit's symbol; instants and
  times in the home's time zone. With chat on, each person who has chat
  sees their notifications in Chat, as its first row, Home; they stay notifications,
  with their own store, buttons, answers and wait, and chat's limits,
  keeping, mute, erasing and rights do not touch them. A notification is
  how a rule reaches a person whatever they muted in chat.
- **A notification also goes to the channels its person chose**
  ("also send my notifications to my Telegram": the API's
  `/people/{id}/channels`, kept by the core): each is a device part with the
  capability [`messaging`](capabilities.md#messages), and gets the command
  `send` with the title, the message (its first 4,000 characters), the
  importance, the buttons' labels and the notification's id as `reference`,
  with a deadline of 60 s and the run as its cause, so the activity log
  shows it like any command. A channel with the feature `buttons` or
  `replies` brings the answer back: the first answer, from the browser or
  from any channel, is the one the wait gets, and the others are ignored.
  A channel without them shows the buttons written out, and the wait times
  out as it does with no answer. What a channel was sent stays there when
  the question is closed. The step's result does not wait for the
  channels: it is `sent` once the notification exists, and a channel that
  fails shows in its own command's outcome.
  A Pushover emergency, without buttons, is the exception: acknowledging a
  message with one button answers with it
  ([messages](../modules/messages.md#pushover)).
- **A picture with a notification.** `picture` names a camera: a device's
  part with `camera` and its feature `snapshot`, or the part that fired
  (`{"trigger": "part"}`), or a recipe's blank of a part; the check refuses
  any other part, a group, and a part that fired without them. When some of
  the people's channels attach pictures (the feature `pictures`), the core
  asks the camera for one still picture, `camera.snapshot` with the run as
  its cause and a deadline of 10 s, and gives its address to those channels
  as `send`'s `picture` once it is taken; the other channels, and the
  browser, get the notification at once. Those channels wait for the
  picture at most 11 s; a picture that is not taken leaves their messages
  without it, and the camera's command in the activity log says why. The
  step's trace notes the camera ("with a picture from d_front_door main"),
  or why it has none (the part that fired has no camera); its result does
  not wait for the picture ([cameras](../modules/camera.md#pictures),
  [messages](../modules/messages.md#pictures)).
- **A message to one channel** is a command step like any other: `send` to
  the channel's part, then `wait_for` its event `answered` with the
  `reference` given (the example `garage-open-telegram`).
- **Asking an AI model.** `ask_ai` writes out `prompt`, text and values
  like a notification's message (values in English, with their unit's
  symbol), and sends it to `ai`, a device's part with
  [`language_model`](capabilities.md#the-catalogue) or a recipe's blank of
  one, as `language_model.ask`, with `max_words` (1 to 300) when the step
  gives it and the run as its cause. Only the question goes, and only when
  the step runs: no other value, no name and no list of the home's devices
  ([online services](../modules/online.md#claude-an-ai-model), where Claude
  or Gemini is asked with the person's own key). `tools` names at most 4 MCP servers
  (devices with `mcp_tools`, each once) whose tools the model may call
  before it answers; they go as `tools`, and what the model writes into a
  call goes to that server ([MCP servers](../modules/online.md#mcp-servers-tools-for-an-ai-model)).
  A device that is not there is `unknown_id`, one that is no server
  `wrong_type`; a recipe names none (`wrong_type`), as the servers are the
  home's own. The rule is saved only by a person who may control each, and
  its step fails when the person who last saved it no longer may. The run waits for the answer,
  `timeout` long (30 s unless given, at most 60 s, and the engine's second
  as for a command). A confirmed answer, at most 1,000 characters, goes into
  `into`, a text variable the step makes (or one the document declares as
  text), and the step's result is `confirmed`. No answer in time, a failed
  question, or one confirmed without an answer is a failure: the variable
  has no value, the `failed` steps run, then `on_failure` applies, as for a
  command. A question is never sent again by itself, as each one costs the
  person money: the step has no `retry`. A question that is empty, or longer
  than 4,000 characters once its values are in, fails without being sent,
  and the check refuses one whose own text is longer. Such a rule needs the
  internet. The example [`washing-weather`](../../contracts/examples/rules/washing-weather.rule.json)
  asks on weekend mornings whether the washing can hang outside and passes
  the answer on.
- **Sending a web request.** `web_request` sends a request to `service`, a
  device's part with [`web_request`](capabilities.md#the-catalogue) (a web
  service set up in the [messages module](../modules/messages.md#a-web-service-for-rules),
  which keeps its address and a secret header), or a recipe's blank of one,
  as `web_request.request` with the run as its cause. The step gives the
  `method` (`GET`, `POST`, `PUT`, `PATCH`, `DELETE`), `path` (the address
  after the service's own, text and values: `/rooms/{trigger.device}?on=1`),
  up to 8 plain `headers` (a name, and a value of text and values; `Host`,
  `Content-Type`, `Content-Length`, `Connection` and `Transfer-Encoding`
  are the module's), `body` (text and values) and `content_type`
  (`application/json` unless given). A value is written for where it goes:
  percent-encoded in the address, escaped as JSON escapes a string's text
  in a JSON body (`{"room": "{trigger.device}"}` stays JSON whatever the
  name), encoded as a form's in `application/x-www-form-urlencoded`, as it
  is in plain text; a header's value has its line breaks taken out. The
  address is at most 1,000 characters and the body 8,000 once their values
  are in; longer, the step fails without sending, and the check refuses one
  whose own text is longer. The run waits `timeout` long (10 s unless
  given, at most 60 s, and the engine's second as for a command). An answer
  of 2xx is `confirmed`, and the first 1,000 characters of its body go into
  `into` when the step names one, a text variable the step makes (or one the
  document declares as text). No answer in time, or any other status, is a
  failure: the `failed` steps run, then `on_failure` applies, as for a
  command. A request is never sent again by itself, as it may not be safe
  to send twice: the step has no `retry`. The rule names no address of its
  own: a web service is set up first, by someone who may add devices, so a
  rule reaches only the services the home has. Such a rule needs the
  internet. The example [`garden-report`](../../contracts/examples/rules/garden-report.rule.json)
  posts the living room's temperature at 21:00 and says what the service
  answered.
- **Paths side by side.** `parallel` starts its paths (`branches`) at once,
  in their order: each runs its steps until it waits, then the next one
  begins. A path is done when its last step has ended, whatever that step's
  result: a failed command that does not stop the run is the end of its step
  like any other. The run goes on with the step after `parallel` once
  `continue_after` paths are done: `1` is the first one, and it is at most
  the number of paths; left out, it is every path. A document without it
  means what it always meant.
- **The paths still running then** follow `others`: `finish`, the default,
  lets them run to their end in the background while the run goes on;
  `stop` stops them. `others` is given only with a `continue_after` below
  the number of paths, and the check refuses it otherwise. Finishing is the
  default because a path often ends what it began (the coffee machine on,
  then off once the coffee is made), and a command already sent is not
  undone: stopping such a path partway would leave its devices as the middle
  of the path left them, and no step a person wrote is skipped unless they
  chose it. Stopping is for a race whose other paths only wait ("the door
  closes, or someone answers").
- **A stopped path** ends where it is, and nothing after that runs in it.
  The step it is in ends `stopped`: a wait is abandoned (a delay,
  `wait_until`, `wait_for`, a notification's wait for an answer, whose
  answer is then ignored); a command already sent is not undone, and its
  outcome is no longer waited for; a routine it waits for is stopped with
  it, and a routine waiting in that routine's queue for it is dropped; a
  routine it started without waiting goes on. Everything the path started
  stops with it: the paths of a `parallel` inside it, those finishing in the
  background included. A path that has not begun yet runs none of its
  steps.
- **A run ends when everything it started has ended:** its own steps and
  every path finishing in the background. Until then it is in progress: the
  document's state counts it as running, and the mode treats it as a run in
  progress. With `ignore` a new trigger is dropped; with `restart` the run is
  stopped, its background paths with it, and a new one starts; with `queue`
  the new run waits until the last path has ended; with `parallel` it counts
  towards `max`. Its result counts every path, so a command that failed in a
  background path ends the run `finished_with_problems`. A routine's run ends
  the same way, so a `run_routine` that waits for it waits for its
  background paths too.
- **`stop` ends the run** wherever it is, in a path too: every path of the
  run stops, those finishing in the background included, and the run ends
  `stopped`, or `error`. So do `on_failure: stop` and `on_timeout: stop`. A
  path that should end early without ending the run puts the rest of its
  steps in an `if`.
- **A dry run waits for nothing,** so it cannot tell which path would be
  done first: it stops no path, runs every one to its end, and goes on once
  `continue_after` of them are done, in their order; the step's note says
  that it stopped none. A replay runs the paths in the period's own time and
  stops them as a live run would.
- **Routines run with their own mode.** `run_routine` starts a run of the
  routine with the arguments (a parameter left out takes its `initial`) and,
  unless `wait` is false, waits for it to end; the step's result is the
  routine's. A routine whose mode ignores the call gives `ignored`, and the
  run goes on. A routine's runs started by a run that ends, or is stopped,
  stop with it.
- **Scenes and transitions.** `apply_scene` sends every setting at once and
  waits for every outcome. A `transition` is added to each command that has a
  `transition` argument, where the part supports it (for `level`, a part
  with the `transition` feature), unless the setting names one itself.
- **Snapshot and restore** bring things back as they were: flash the lights,
  then restore them; turn the music down for the doorbell, then up again. A
  snapshot keeps the current reading of each value below, for every part of
  its targets that has one (at most 500 settings); `restore` sends one
  command per kept setting, part by part: what was on or open is turned on or
  opened first, what was off or closed is turned off or closed last, and a
  media player is played, paused or stopped last, after its volume; the
  others go in the order the snapshot lists its capabilities, and within a
  capability in the order below. A `transition` is added where the part
  supports one. Other capabilities cannot be kept, and the check says so.
- **Locks and alarms are never put back.** A snapshot cannot keep `lock` or
  `alarm_panel` (the check refuses it), and does not keep any part of a
  protected kind (a garage door, a gate): putting one back as it was could
  unlock a door, disarm the alarm or open the garage with no person deciding
  it. The trace says how many parts were left out.

| Capability | Kept value | Put back with |
|---|---|---|
| `onoff` | `on` | `turn_on` or `turn_off` |
| `level` | `level` | `set_level` (`level`) |
| `color_temperature` | `kelvin` | `set_color_temperature` (`kelvin`) |
| `color` | `color` | `set_color` (`color`) |
| `light_effect` | `effect` | `set_effect` (`effect`) |
| `stored_scenes` | `current` | `recall` (`scene`) |
| `window_covering` | `position`, `tilt` | `set_position` (`position`), `set_tilt` (`tilt`) |
| `thermostat` | `mode`, `setpoint` | `set_mode` (`mode`), `set_setpoint` (`setpoint`) |
| `fan` | `speed`, `mode` | `set_speed` (`speed`), `set_mode` (`mode`) |
| `volume` | `volume`, `muted` | `set_volume` (`volume`), `mute` (`muted`) |
| `valve` | `state`, `level` | `open` (open, opening) or `close` (closed, closing); `set_level` (`level`) |
| `number` | `value` | `set_value` (`value`) |
| `media_playback` | `state` | `play` (playing), `pause` (paused), `stop` (stopped); nothing when off |

- **Lists** take items from steps through their commands: `add` (a `text`,
  and a `due` instant or a `due_in` duration) puts an item on the list
  unless the same text is already there to do, and `mark_done` ticks off the
  oldest item to do with that text. Both end `confirmed` at once; the
  evidence says when nothing changed.
- **"The one that fired."** A target `{ "trigger": "part" }` is the device
  part whose value or event started the run, so one rule can serve many
  sensors. Only a rule's steps can use it, and only when a trigger is a
  device part, or a `calendar` trigger with a moment of an event, whose
  part is the `main` part of the event's calendar
  ([Calendars in rules](#calendars-in-rules)); each such part must have the
  capability, and the feature the command needs.

### Say on a speaker

`say` has a voice say a text on the home's speakers: "Say “Someone is at
the front door” on the kitchen speaker and every speaker in the living
room, at 40 %" (the example
[`say-at-the-door`](../../contracts/examples/rules/say-at-the-door.rule.json)).

- **The fields.** `text` is a notification's `message`: plain text and
  values, written as a notification writes them (in English, with their
  unit's symbol; an instant of today as its time, `13:04`). `voice` is a
  part with [`speech`](capabilities.md#speech) (a voice from ElevenLabs, of
  the [online module](../modules/online.md#a-voice-from-elevenlabs)), the
  part that fired, or a recipe's blank of a part; never a group.
  `voice_name` is one of the part's voices, the options of its limit
  `voice`; without it the part speaks in its own. `on` is one to eight
  players: parts with `media_playback` and its feature `play_url`, or groups
  of them (every speaker in a place); a part named twice says it once.
  `volume`, 0 to 100, is the volume they say it at.
- **The check** refuses a voice without `speech`, a group as the voice, a
  `voice_name` the part does not list, a part in `on` that does not play
  addresses, and more than 1,000 characters of written text. A group's parts
  that do not play addresses are left out when it runs, and the trace names
  them; a step left with no player ends `no_parts`.
- **How it is said.** The engine puts the values in (a text longer than
  1,000 characters then is cut there, and the trace says so) and hands the
  core the saying, which the core carries out on the one command path with
  the home's rights, the run as the cause of every command. In a run with
  a person behind it ([Causes and loops](#causes-and-loops)) each player is
  judged as a command to it is: it plays only on the players that person
  may control now, unless the rule names them; a player left out ends
  `failed` with `not_allowed` and is sent nothing, and with no player left
  no clip is made. Then:
  1. the voice makes the clip: `speech.speak` with the text and the
     `voice_name`, a deadline of 30 s. Its result is the clip's address on
     this machine and its length;
  2. the core gives the clip an address of its own on the home network for
     10 minutes, `http://<this machine>:<port>/clips/<token>.mp3`
     ([API, "Speech clips for speakers"](api.md#speech-clips-for-speakers));
  3. each player, all at once: `volume.set_volume` when `volume` is given
     (a player without a volume says it at its own, and the evidence says
     so), then `media_playback.play_url` with that address (15 s); then the
     core waits for the player to leave `playing`, at most the clip's length
     and 15 s, never more than 3 minutes, and a player that does not report
     `playing` within 10 s is waited for the clip's length; then it puts the
     volume back as it was, unless someone changed it while it spoke (it is
     left as they set it) or it was not known (it stays).
- **What played before is not resumed.** Playing the clip replaces what
  the player played (a Cast device's app, a Sonos speaker's music); it stays
  stopped after the clip. No module can resume another app's stream through
  the catalogue, and putting back `media_playback.state` would play the
  clip again, so a rule that wants music again plays it after `say`.
- **Sayings on one player take turns:** one waits for the one before it to
  end (at most 60 s, then it fails), so neither cuts the other short. The
  core carries out at most 16 sayings at once; one more fails at once.
- **The outcome.** The step waits until every player has played the clip
  and has its volume back, at most 6 minutes; then the outcome is
  `unknown`. It is the worst of the clip's and the players' outcomes, as a
  group command's, each with its evidence in the trace ("ElevenLabs spoke
  41 characters in Rachel's voice: a clip of 3.1 s, kept for 15 minutes.",
  "It played the clip (3.4 s); the volume is back at 25 %"), and the trace
  notes what was said with which voice on which players. A clip that is not
  made fails every player ("no clip to play: …"). A volume that is not put
  back does not fail the step: its evidence says so. A failure is a
  command's: `retry` says it again (the same text in the same voice is the
  same clip while the voice keeps it, so nothing is asked of the service
  again), then the `failed` steps run, then `on_failure` applies.
- **Speakers reach the clip through the core.** The core must listen on an
  address of the home network (`--listen 0.0.0.0:8080`, the default except
  on Windows, [running](../running.md#options-of-the-core)); a core that answers
  only on this machine (`127.0.0.1`, the default on Windows) fails every
  player and says why.
- **A dry run and a replay** note what would be said ("would say “Hello.”
  in House voice on Kitchen speaker at 30 %") and send nothing. A rule with
  a voice of an online service needs the internet.

### Chat

Rules take part in the home's chat
([API, "Chat kept in HomeSM"](api.md#chat-kept-in-homesm),
[architecture.md, "Chat"](../architecture.md#chat)), in which the home is a
member: a `message` trigger starts a rule from what someone says to the
home, and `send_message` writes as the home, with buttons, a picture and a
wait for an answer. The examples
[`chat-washing-who-hangs-it-up`](../../contracts/examples/rules/chat-washing-who-hangs-it-up.rule.json)
(asks and waits),
[`chat-good-night-to-home`](../../contracts/examples/rules/chat-good-night-to-home.rule.json)
(started by a message) and
[`chat-doorbell-picture`](../../contracts/examples/rules/chat-doorbell-picture.rule.json)
(a camera's picture) are whole rules.

**No expression reads chat.** A run sees the one message that started it
and the answers to what it asked: no history, no members, no counts, no
marks. A rule never edits or removes a person's message. While chat is off,
a `message` trigger hears nothing, a `send_message` ends `chat_off`, and
Rule health says so; the documents stay as they are. Such a document can
then be turned on or off, archived or deleted, and not otherwise changed: a
save that changes more is refused with `chat_off`.

**The trigger `message`.**

- `in` (required): `home` (Family, the conversation every home has once chat is on),
  a conversation's `cv_` id, of which the home must be a member, or `any`:
  any conversation the home is in and the person who last saved the rule is
  a member of, when the message is stored.
- `from`: up to 20 people (`u_`) and groups of people (`g_`: its people
  when the message is stored, groups inside it included); left out, any
  member. Naming a person here vouches for them
  ([Causes and loops](#causes-and-loops)).
- `words`: one of `contains`, `starts_with` and `equals`, with 1 to 10
  texts of 1 to 40 characters, any of which matches; left out, any words.
  The message and the texts are matched after one fold, which chat's search
  shares: lower case, accents taken off, runs of spaces as one. `contains`
  matches where a word of the message begins: "late" matches "later", not
  "plate". `starts_with` and `equals` look at the whole text without the
  mention of the home: `starts_with` is a plain beginning of the text, so
  "buy" also matches "buyer"; `equals` "good night" matches "@Home Good  night",
  not "@Home good night, all". The expression language's own `contains`,
  `starts_with` and `ends_with` keep their meaning
  ([Operations and functions](#operations-and-functions)); for a message's
  words the editor offers the trigger's matching, labelled "has the word",
  "starts with" and "is exactly".
- `with_picture`: `true`, only a message with a picture; `false`, only one
  without; left out, either.

**When it fires.** Once for a message, when the core stores it (a rule with
several `message` triggers is started by its first that matches: a trigger
that names a conversation and hears the message matches also when the
person who last saved the rule is no member there, is then ignored with
`not_member`, and the rule's later triggers are not tried; a trigger in
`any` does not match in a conversation its saver is not in), and only
when the home hears it: in a conversation set to "Home hears everything
written here", or when the message is said to the home (it mentions @Home,
or replies to one of the home's messages, however long ago that was
written). It never fires for a message by the home, whatever automation
wrote it; for a message written at a wall
panel; for an edit, a removal, a reaction, a pin or a press of a button;
for a message that a waiting step takes as its answer (a reply to a
`send_message` that waits for one, or a message a `wait_for` waits for),
which gets no mark either; for a
message that waited more than 10 minutes on the writer's device before it
arrived; or while chat is off. It is ignored, with a trace that says why,
when the person who last saved the rule is not a member of that
conversation, and beyond its pace (below). The step that stores a message
also stores that its rules are still to start: a core that stopped before
starting them starts them when it starts again, for messages stored less
than 10 minutes before it stopped by the time it last saved; the others
start nothing, and the log says how many. When the machine's clock is not
set, it starts them all and the log says so.

**Facts.** `trigger.person` is the writer. `trigger.text` is the message's
words without the mention of the home and without the home's things it
links, its first 1,000 characters: text
that carries words
([Words stay where they were written](#words-stay-where-they-were-written)).
`trigger.conversation` is `home` for Family, else the conversation's `cv_`
id, a text to compare with a conversation the rule names
(`trigger.conversation == "home"`). `words` and `with_picture` look at the
whole message.

**The step `send_message`.**

- `to`: `home` (Family); a `cv_` id, of which the home must be a member; or
  `reply`, the conversation of the message that started the run. To tell
  people each on their own, a rule uses `notify`, which each of them sees in
  their row Home.
- `text`: text and values, at most 20 parts. The engine hands the core the
  parts, not a written text. An expression that gives a number, a duration,
  an instant, a time of day or an option becomes a value of the message,
  shown in each reader's language and units; an option goes with its
  capability and its field, so that it can be translated. Text, a list and
  true or false become words; a person becomes their name, which alerts
  nobody; an expression with no result becomes "–". A message is at most
  4,000 characters and 16 KiB as stored once its values are in; a longer
  one is not stored and the step ends `failed`, and the check refuses one
  whose own text is longer.
- `mention`: `everyone` (the conversation's members), or up to 10 people
  and groups of people. It alerts those of them who are members and adds
  nobody.
- `reply_to`: `trigger`, the message that started the run, or
  `{ "step": id }`, the latest message that `send_message` step wrote in
  this run. A reply is to a message of the same conversation: the check
  refuses `reply_to: trigger` unless `to` is `reply` or the conversation
  every `message` trigger of the rule names, and a `{ "step": id }` whose
  step has another `to`. A step's message is found by its key for 8 days,
  as a person's is: a `{ "step": id }` whose message was written more than
  8 days before is written without the reply.
- `picture`: a camera, as `notify`'s ([Then: steps](#then-steps)). The core
  writes the message at once, asks the camera for a still
  (`camera.snapshot`, a deadline of 10 s, the run as its cause) and adds the
  picture once it is taken, as the camera's module gave it less its
  location and device data (its Exif and XMP blocks left out, no other
  byte changed), a JPEG of at most 2 MiB, within 11 s; else the message
  says that the camera did not answer. Members who may not see that camera
  now see "a picture from a camera you cannot see".
- `actions`: up to 3 buttons, as `notify`'s, with labels of up to 30
  characters: each gives an answer or runs a routine. A routine's button has
  the id a notification's has (`routine.<id>`), runs the routine with the
  person who pressed it as the run's person, and does not end the step's
  wait. The message shows who answered and what ("Amy: I will"). A button
  that answers needs `wait`; a routine's button needs none. Buttons the run
  waits for go when its wait ends; a message whose wait ends as it is
  written (nobody whose answer counts is a member, below) is written with
  its answers' buttons settled as "no longer asked"; a routine's button on
  a message nothing waits for works for 7 days. The buttons are kept with
  the message in the chat file; buttons whose run no longer waits for them
  (it ended, or did not survive a restart) are settled as "no longer
  asked" when one of them is pressed, and that press is refused (the API's
  `409 conflict`).
- `quiet`: `true`, the message alerts nobody. Otherwise it alerts as any
  message does, by each member's own setting; a muted conversation alerts
  nobody, whatever the message. A rule that must reach people uses
  `notify`, which no mute touches.

**The wait.** With `wait` (at most 7 days), the run waits for the first
answer, which is a button's answer or, where `reply_into` is given, a reply
in words to this message; each counts only from someone whose answer
counts: `answer_from` (people and groups of people, at most 20), or when it
is left out the people mentioned, else every member. A press from anyone
else is refused and the wait goes on; a reply in words from anyone else is
an ordinary message, which does not end the wait. A reply in words counts
only as a reply to this message, never as a message that happens to hold a
button's label. A routine's button runs its routine and does not end the
wait, and nor does removing the message. Then `answer_into` holds the
answer (an option, or a text when the document declares the variable as
text), `answered_by_into` the person who gave it, and `reply_into` the
reply's words, its first 1,000 characters, text that carries words. When
the wait runs out, they have no value. `answer_into`, `answered_by_into`
and `reply_into` need `wait`.

**A wait survives a restart.** The message names the run and the step that
wait for it, and the core finds the run from that, not from a list held in
memory. An answer given while the core was stopped is taken when it starts,
if the wait's time has not passed. A press is answered once the run that
took it is kept, so that a power cut after it never brings back the wait
it ended; one stored just before a stop that its step had not yet taken
is taken when the same person presses the same answer again. The buttons
of a wait that ended go only once that run is kept: a press refused because
it could not be ([Then: steps](#then-steps)) is answered when pressed again. A reply in
words, or a message a `wait_for` took, stays that wait's answer after a
power cut: the run keeps the messages its waits took, going on and once
it ended, and one handed to the rules again after the start starts
nothing and gets no mark.

**Without a message to reply to.** `to: reply` and `reply_to: trigger` are
refused in a routine and in a rule without a `message` trigger. In a run
that no message started (another trigger of the rule, a run now) the step
ends `no_message` and writes nothing; so does a `reply_to` of a step that
wrote nothing in this run.

**Results and failures.** The step's result is `sent`; with a wait,
`answered` (a button's answer), `replied` (a reply in words) or
`no_answer` (the wait ran out); `nobody` when the conversation has no
member but the home, and nothing is written; `nobody` too when nobody whose
answer counts is a member as the message is written, which is then written
without a wait, or later while it waits (the conversation's members
changed, or who is in a group of people it names), which ends the wait; or
`no_message`. Its failures write nothing:
`chat_off`; `not_member`, when the person who last saved the document is
not a member of the conversation, or the home is not; `limit_reached`
(pace, below); `calendar_text`, when its text holds what a calendar gave
the run that a member it has then may not see, and `list_text` for a
list's items so ([Levels](#calendars-in-rules)); and `failed` with why,
when chat could
not store the message (too long, or chat's share of the disk is full:
`storage_low`). A
failure runs the step's `failed` steps, then `on_failure` applies, and the
run ends `finished_with_problems`, or as an error with `on_failure: stop`.

**Written once.** A step that a restart makes run again never writes
twice: its message's key is the run, the step, and which pass of the step
it is in that run (a step inside a `repeat` runs many times), and chat
answers the same key with the message it already stored; the step's wait
then ends when that message's buttons stop working as stored (a message
without buttons: the wait's length after it was written), never later
from the restart. The core stores a step's message only within 8 seconds
of the step handing it over, and the step gives up on it after 10: a
message is never stored for a step that already failed.

**Their words go with them.** A message of the home that holds a person's
words (`trigger.text`, or a variable that carries words, in its text)
names that person and the message they came from. That person may remove
it, and it goes when the message it came from is removed or erased.

**Only in conversations its saver is in.** A rule or routine that names a
conversation, or may start from one (`in`, `to`, a `wait_for` of a
`message`), is saved only by a person who is a member of it, and only where
the home is a member: the core refuses it otherwise (`not_member`), as
it refuses one that runs a program of this machine the saver may not use.
`in: any` is any such conversation of the saver's, worked out when each
message is stored. This is looked at again at every run: when the person
who last saved the document is no longer a member, or the home was taken
out, its `message` trigger and `wait_for` are ignored for that
conversation, its `send_message` ends `not_member`, and Rule health shows
it until a member saves it again. Anyone who may configure can still turn
it off, archive it or delete it: a save that changes only `enabled` or
`archived` is accepted when the document's only problems are `not_member`
and `chat_off`; any other save of it is refused with them, and deleting is
never refused for them. A save that changes only `enabled` or `archived`
never changes who last saved a rule or routine, chat or not: approving an
assistant's draft by switching it on leaves it the document of the person
it was drafted for ([MCP, "Drafts"](mcp.md#drafts)). A draft is checked for
that person as a save is, and until it is approved it is not among the
automations of "Who reads this" nor in Rule health's `not_member`. The
editor offers no other conversations, and shows one the reader is not in as
"a conversation you are not in", kept by its id.

**The mark under a message said to the home.** Under a message said to the
home, everyone in the conversation sees one small mark: "Done" (with the
rule's name for people who may see rules); "Home has nothing for this", when
no rule took it (no `message` trigger fired, every one that fired was
ignored, or no condition held); "Not
allowed"; or "Came too late", for a message that waited more than 10
minutes before it arrived. The mark is set when the first run the message
started ends or first waits (a delay, a wait, a question's wait for an
answer; not a command's outcome): "Not allowed" when the person behind the
run had any of its commands left out, else "Done"; a run that leaves one
out later makes it "Not allowed", also a command that does not wait for
its outcome. A run that waited its turn and is dropped before it starts
(the rule stopped, changed or removed) sets "Home has nothing for this".
Setting it is a change of the message
with its own number, as the API's list of a conversation's changes says
([API](api.md#chat-kept-in-homesm)). It holds no words, alerts nobody and
starts nothing. A message the home hears without
its being said to it gets no mark.

**Pace.** From automations: 10 messages a minute into one conversation, 60
an hour from one rule, 300 a day in a home, and one mention of `everyone`
in a conversation in 10 minutes. A rule is started by messages at most 20
times a minute; only starts that ran or waited their turn count. Beyond
that the result is `limit_reached`: a `send_message` writes nothing, a
`message` trigger is `ignored` with the reason, and the trace and Rule
health say so. A message counts once chat stores it: one that chat
refuses, writes nothing for (`nobody`) or does not say it stored in time
gives its count back. The pace is counted in memory from the core's start,
and a routine counts as a rule.

**The check's codes.** The check names what is wrong with chat in a
document by these codes, each at its place (a JSON Pointer from the
trigger, the `wait_for`'s trigger or the step, `/when/0` or `/then/2`,
written here from there):

- `chat_off`: a `message` trigger, a `wait_for` of one or a `send_message`
  while chat is off, at the trigger or the step itself.
- `not_member`: a conversation the home is not a member of, or, when it is
  saved, one its saver is not a member of, at `/in` or `/to`.
- `words_stay`
  ([Words stay where they were written](#words-stay-where-they-were-written)):
  at the expression that carries the words where they may not go: a text's
  part (`/text/1/expr`, a notification's `/title/0/expr` and
  `/message/1/expr`, a question's `/prompt/0/expr`), a command's or a
  routine's argument (`/args/item`), a web request's part
  (`/path/0/expr`, `/headers/0/value/0/expr`, `/body/0/expr`).
- `wrong_type`: a recipe that names a conversation (`/in`, `/to`) or a
  group of people (`/from/0`, `/mention/0`, `/answer_from/0`, a notify's
  `/to/0`); a reply in another conversation (`/reply_to`); a `reply_to` of
  a step that is not a `send_message` or writes elsewhere
  (`/reply_to/step`).
- `unknown_id`: `to: reply` or `reply_to: trigger` without a message to
  reply to (`/to`, `/reply_to`); a `reply_to` of a step the document does
  not have (`/reply_to/step`); a group of people the home does not have,
  where it is named.
- `missing_argument`: a wait that nothing can end, no button that answers
  and no `reply_into` (`/wait`); a button that answers without `wait`
  (`/wait`; a routine's button needs none); `answer_into`,
  `answered_by_into` or `reply_into` without `wait`, at that field.
- `shape`: words of a trigger that are only spaces
  (`/words/contains/0`).
- `limit`: a text over 4,000 characters (`/text`).

### Words stay where they were written

A person's words in a conversation stay in it unless the conversation
allows passing them on. `trigger.text` and a `send_message`'s `reply_into`
are text whose source is a person's words in one conversation. The check
follows that source in a pass of its own, beside the types:

- **What carries words.** An expression carries words when it reads
  `trigger.text` or a variable that carries words, except inside a
  comparison or a count: anything that gives true or false, or a number
  (`contains(trigger.text, "milk")`, `length(trigger.text)`). A variable
  carries words when anything that sets it does, anywhere in the document
  (a `set`, a `for_each` over such a list, a `reply_into`).
- **Where they may go.** Words may be compared anywhere, and written only
  by a `send_message` into the very conversation they came from.
- **Everything else that takes text refuses them** (`words_stay`), among
  them: a `send_message` into any other conversation; a notification's title and message; `say`;
  `ask_ai`; a web request's path, headers and body; any argument of a
  command (a list's item, an outside channel's message, a display, a
  helper); a routine's arguments.
- **The very conversation** is one the document alone makes certain:
  `to: reply` for `trigger.text`; `to: home`, or the same `cv_` id, when
  every `message` trigger of the rule names exactly that conversation; for
  a `reply_into`, the same `to` as the step that asked. With `in: any`, or
  triggers that name different conversations, only `to: reply` takes
  `trigger.text`.
- **Not words.** The writer, the conversation and the time are not words:
  a rule may pass them on (`trigger.person`, `trigger.conversation`,
  `trigger.at`), as its saver, a member, could.

**Passing on.** Who runs a conversation may allow it with the
conversation's setting "Automations may pass on what is written here": off
from the start, shown on "Who reads this", announced in the conversation
when it changes, with the line that words passed on are no longer chat's to
erase. Where every conversation a rule's words can come from allows it,
the places above take them; a rule that can start from several
conversations passes words on only when each of them allows it, and `any`
never does. Turning the setting off checks the home's rules again, and a
rule that then passes words on does not run while it fails that check.
When the check refuses with `words_stay`, the editor names the setting and
who runs the conversation. Putting what someone wrote on a list ("@Home buy
milk") needs that setting. What a rule passes on is kept as its receiver
keeps what it is given: a list's own record of an item keeps the words a
rule put on it.

**Saved nowhere.** The engine holds a person's words in memory only, and
they leave the chat file only where a conversation allows passing on.
Wherever the engine writes anything, one formatter writes
`‹message, 27 characters›` in their place: a trace and the values of its
condition, an ignored trigger's trace, a wait's note, a dry run's and a
replay's notes, a step's note, the activity log's arguments of a command
(among them a notification's title and message as an outside channel is
told them, and a saying's text as the voice is given it, which the
channel and the voice get whole), and the runs kept across a restart
([Traces](#traces)).

### Mode

What happens when a trigger fires while a run of the same rule is in
progress. A run is in progress until everything it started has ended, its
paths finishing in the background included.

| `kind` | Then |
|---|---|
| `ignore` | the new trigger is dropped and the trace says so; the default, except for a rule with a calendar trigger, whose default is `queue` |
| `restart` | the running run is stopped and a new one starts |
| `queue` | the new run waits for the running one; at most `max` wait (default 10) |
| `parallel` | runs side by side; at most `max` at once (default 10) |

A trigger that is dropped (mode `ignore`, a full queue, `parallel` at its
most, the home's limit of runs, a loop, chat's pace, a saver who is not a
member of the conversation, a run left out by hand) is kept as a trace
with the result `ignored` and the reason in its facts (`note`); the same
reason again, in a
row, is counted in that trace (`times`) rather than filling the traces. A
dry run and running a document now (`run_now`) follow the mode too, except
that a dry run never stops or waits for another run. A rule's `cooldown`
lets its triggers start it at most once in that long ("at most once every
10 minutes"): a trigger that comes sooner after its last run started is
left out, and its trace says when it last ran. Running it now or dry is
not held back.

**Stopping runs.** A person stops a rule's or routine's runs in progress
by hand, one or all of them (`POST /automation/{type}/{id}/stop`, with
`control`); all of them also empties its queue. Another rule or routine
stops them with the step `stop_runs` ([Then: steps](#then-steps)). A routine a run
started stops with it. Each stopped run's trace ends `stopped` and says who
stopped it (`stopped_by`: the person, the rule or the routine).

## Expressions

An expression is a typed tree, stored in the document exactly as the editor
builds it. It has no loops and no side effects, and its size is limited, so
its cost is bounded. Each node is an object with one key that says what it
is.

### Types

| Type | Written as a literal |
|---|---|
| boolean | `{ "bool": true }` |
| number, with a unit or without | `{ "number": 30, "unit": "lux" }`, `{ "number": 3 }` |
| text | `{ "text": "away" }` |
| one of a fixed list | `{ "option": "heat" }`, checked against the value it is compared with |
| duration | `{ "duration": "PT5M" }` |
| time of day | `{ "time_of_day": "22:30" }` |
| colour | `{ "color": { "rgb": "#ff8800" } }` |
| person | `{ "person": "u_amy" }` |
| place where a person may be | `{ "place": "z_work" }`: the home's place or one of its zones, for `person_at` |
| list | `{ "list": [ ... ] }`, all items of one type |
| instant | no literal; from `now`, `today_at`, a trigger's time or a value's time |

A number's unit comes from the [unit table](../../contracts/units.yaml). Two
numbers can be compared or added only if their units measure the same
quantity; the core converts them (`68 °F` and `20 °C` compare correctly). A
number without a unit is a plain count and fits only other plain numbers; a
number in `count` (a helper's number) is one too. In
`add` and `sub`, a number written with a unit after the first argument is a
difference: `20 °C + 9 °F` is `25 °C`. A literal `option` is checked against
the options of what it is compared with, or is given to, when they are known:
the part's own, where it lists them (a thermostat that only heats, a fan's
modes), else the catalogue's. A value of type instant (a timer's `ends_at`)
compares with `now`, `today_at` and other instants; a value of type duration
(a timer's `remaining`) with durations; a value of type time of day (a
helper's alarm time) with times of day, and goes to `today_at`.

### Reading the home

| Node | Gives |
|---|---|
| `{ "value": { "device", "part", "capability", "value" } }` | the value, in its type and unit |
| `{ "about": "unchanged_for", "of": ... }` | how long the value has stayed as it is: a duration |
| `{ "about": "quality", "of": ... }` | `fresh`, `stale`, `unknown` or `unavailable` |
| `{ "about": "observed_at", "of": ... }` | when the value was last reported: an instant |
| `{ "history": "mean" \| "min" \| "max" \| "sum" \| "change" \| "median" \| "spread", "of": ..., "over": "PT1H" }` | a figure from the last stretch of history, in the value's unit: of the readings in it, their mean, the lowest, the highest, their sum, the last less the first, the middle one (half above it, half below), or how far they stray from their mean (the standard deviation). The readings are those history stores: of a value with statistics or that changes periodically, thinned to one every 10 seconds or at a change of 5 % ([Storage](../architecture.md#storage)) |
| `{ "count": <group>, "capability", "value", "equals" }` | how many parts of a kind in a place have a value equal to `equals` (true if left out): a number; a part with no reading is not counted |
| `{ "names": <group>, "capability", "value", "equals" }` | the names of the devices whose part matches, as `count` counts them: a list of texts, in name order, each device once ("Bedroom window, Kitchen window" in a message) |
| `{ "var": "name" }` | a variable of the rule or routine, or a routine's parameter |
| `{ "calendars": ["d_…", "holidays:GB-SCT"] }` | calendars, for the calendar functions: up to 20, devices and holiday layers, or every calendar the rule may read when the list is empty, the home's holiday layers included |
| `{ "trigger": "id" \| "at" \| "value" \| "previous_value" \| "event" \| "person" \| "device" \| "item" \| "text" \| "conversation" }` | facts about the trigger that started this run; `device` is the name of the device that fired, for messages; `item` the text an event carries: a list item's, a calendar event's title, a message on a topic; `text` the words of a chat message that started it, and `conversation` its conversation ([Chat](#chat)). Only a rule has them; a run started without a trigger has none |
| `{ "trigger": "event_id" \| "event_occurrence" \| "event_title" \| "event_starts" \| "event_ends" \| "event_all_day" \| "event_place" \| "event_calendar" \| "event_calendar_id" \| "event_people" \| "event_tags" \| "event_busy" \| "event_kind" \| "event_origin" \| "event_lists" }` | the facts of the calendar event that started the run, from a `calendar` trigger or an `event` trigger on a calendar: its id and occurrence (for a step that changes or removes it), title, start and end (instants), whether it is all day, its place, its calendar's name and id, the people it is for (a list of people), its tags (a list of texts), whether it is busy, `event` or `holiday`, the rule that wrote it, and the lists it links (a list of the lists' ids, those the person who saved the rule may see; for `list_items()`); at the level of the person who saved the rule, so at `titles` a run has no people, tags or origin, and at `busy` no title, place or lists either. `trigger.event` stays the name of the event (`started`), `trigger.item` the title |

The check knows which facts the rule's triggers give: `trigger.person` needs
a `presence` or a `message` trigger (a person), `trigger.value` a `value_changes` or a `home_mode`
(its type is the values' when they agree), `trigger.item` an `event` that carries a
`text`, `trigger.text` (text that carries words) and `trigger.conversation`
(a text) a `message` trigger, the `event_` facts a `calendar` trigger or an
`event` trigger on a calendar, and a text compared with `trigger.id` must be
one of the rule's trigger ids. The facts are the trigger's in `when`; a
`wait_for`'s trigger gives none to the steps.

**A live value is not read.** A value the catalogue marks `live` (where a
radar sees someone) is never kept and changes many times a second: a
document that names one, as a trigger, in an expression or in a `count`,
is refused when it is saved (`wrong_type`)
([capabilities](capabilities.md#peoples-positions)).

**A value with no reading.** A value whose quality is `unknown` or
`unavailable` has no value to use. A comparison or calculation that needs it
has no result; a condition with no result is false, and the trace says which
value was missing. `{ "about": "quality" }` lets a rule look at it directly.
A `stale` value is used as it is.

### Operations and functions

| `op` | Arguments | Gives |
|---|---|---|
| `eq`, `ne` | two of one type | boolean |
| `lt`, `le`, `gt`, `ge` | two numbers, durations, instants or times of day | boolean |
| `between` | value, low, high; both ends included | boolean |
| `in` | a value and a list of its type | boolean |
| `and`, `or` | two to ten booleans | boolean |
| `not` | one boolean | boolean |
| `add`, `sub` | numbers of one quantity, durations, or an instant and a duration; `sub` of two instants gives a duration | the same |
| `mul`, `div` | a number, duration or plain number and a plain number | the first's type |
| `min`, `max` | two to ten of one type | the same |
| `abs` | one number or duration | the same |
| `round` | a number and a plain number of decimals | number |
| `clamp` | value, low, high | the same |
| `contains` | a text and a text, or a list and a value of its type | boolean |
| `starts_with`, `ends_with` | two texts | boolean |
| `lower`, `upper` | a text | text |
| `length` | a text (its characters) or a list (its items) | plain number |
| `join` | a list, and the text between its items (`", "` if left out) | text |

| `fn` | Arguments | Gives |
|---|---|---|
| `now` | none | instant |
| `today_at` | a time of day | instant |
| `is_weekday` | none | boolean |
| `sun_is_up` | none | boolean |
| `anyone_home`, `everyone_away`, `everyone_home`, `everyone_asleep`, `visitors_home`, `on_holiday` | none | boolean |
| `people_home` | none | number: residents at home |
| `person_home`, `person_asleep` | a person | boolean |
| `person_at` | a person, and the home's place or one of its zones | boolean: at home, or in that zone |
| `in_time_range` | from, to (times of day); spans midnight when `from` is later | boolean |
| `random` | low, high: numbers of one quantity, or durations | a value between them, chosen once per evaluation |
| `quiet_hours` | none | boolean: the home's quiet hours are on |
| `home_mode` | none | one of `home`, `away`, `night`, `holiday`: the home's mode |
| `calendar_has` | calendars, from, to (instants), and words (a text or a list of texts; an empty one: any event) | boolean: an event in the calendars between them whose title holds one of the words, in any case |
| `next_event` | calendars | instant: when the next event in them starts; no result when none in the index |
| `events` | calendars, from, to | text: the events between them, each its time and title, for a message ("Today: 08:00 school run, 15:30 dentist") |
| `busy` | a person | boolean: the person is in an event that counts as busy now |
| `free_between` | a person, from, to | boolean: no busy event of the person's between them |
| `day_type` | an instant, and optionally a person | one of the [day types](#day-types): the day's that holds the instant, the home's or the person's |
| `day_is` | a day type, and optionally an instant (now) and a person | boolean: that type holds that day, whichever holds before it |
| `is_workday`, `school_day` | an instant, and optionally a person | boolean: that day is a workday (none of `vacation`, `day_off`, `public_holiday` and `weekend` holds), a day of school (nor `school_holiday`) |
| `public_holiday` | an instant | boolean: that day is a public holiday in the home's areas |
| `list_items` | a list (its id, or a list of ids such as `event_lists`) | text: the items to do on it in the order its page shows them, each with its quantity, for a message or a speaker ("Milk, Bread, Apples (1 kg)"); several lists each with its name first ("Shopping: Milk, Bread; Packing: Passports"). At most 50 items in all, then how many more ("+3"). Only lists of the home that the person who saved the rule may see (a rule nobody saved reads every list of the home); an evaluation that reads as nobody (a value trigger's `to`, an event's data filter, a routine's arguments given by anything but a person by hand) reads no list, and a routine's arguments a person gives by hand read the lists that person sees; no result when none is |

Text is compared in any case: `contains`, `starts_with` and `ends_with` find
"night shift" in "Night shift at 22:00". `join` writes each item as a
message would, and a list written in place for it may mix texts and values:
`join(["Living room ", <temperature>], "")` is "Living room 21.5 °C", which is
how the editor writes a text setting with values in it (a list item, a text
on a screen, a published message). Division by zero has no result, like a missing value. Times are in the home's
time zone. `and` is false when any part is false, and has no result only when
none is false and one has none; `or` the same way round. `sun_is_up` is true
between sunrise and sunset as the `sun` triggers compute them, so the two
agree; it needs the home's location, and a rule without it is refused.
`in_time_range` includes `from` and excludes `to`; equal ends make an empty
range. The presence functions read the household, which counts the
residents whose presence is known: `anyone_home` is true while one of them
is home, and while the home is still being confirmed empty; `everyone_away`
is its opposite; `everyone_home` while every one of them is home (at least
one); `everyone_asleep` while one is home and every one at home is asleep;
`people_home` is how many are home; `visitors_home` is true while a visitor
is; `on_holiday` while the home is on holiday. `quiet_hours` is true while
the home's quiet hours are on, whichever places they apply to, and false
while they are switched off; it changes at the moments they begin and end,
so `becomes_true` on it fires when they begin ("when quiet hours begin, turn
the TV down"), and changing them works it out again at once. `person_home` and
`person_asleep` of a person whose presence is not known, or whose tracking is
off, have no result. `person_at` with the home's place is `person_home`; with
a zone it is true while the person is in it and not home, false while they
are elsewhere, and has no result while their presence is not known. `today_at` and `is_weekday` change at local midnight.
`home_mode` is the home's mode now ([API](api.md#the-homes-mode)), one of
a fixed list, compared with an option (`home_mode() == away`, or `in` a
list of them); an expression that reads it is evaluated again whenever it
changes, so `becomes_true` on `home_mode() == night` fires when the home
becomes Night, as the trigger `home_mode` does.

### A helper's formula

A helper of the type `formula` ([architecture.md, "Derived
values"](../architecture.md#the-home-model)) is worked out from one
expression of this language, stored in its settings and checked when the
helper is saved, as a scene's are: no variables and no trigger. It reads
values, their quality and counts of parts, and nothing that changes with
time or presence: no functions, no history, no `unchanged_for` and no
`observed_at`. So it is worked out again when a value it reads changes, and
never in between. It gives true or false, or a number: a plain number, or a
number of a quantity, shown as the first value it reads of that quantity. It
reads at least one value.

### Limits

| Limit | Value |
|---|---|
| Documents, of all types | 1,000 |
| A document | 64 KiB |
| Nodes in one expression | 200 |
| Depth of an expression | 16 |
| Steps of one evaluation of an expression | 2,000 (a node is one, `count` one per part it looks at); then it has no result |
| Steps in one list | 100 |
| Steps inside steps | 8 deep |
| Steps run in one run | 10,000; then the run stops as an error |
| Lists of steps side by side in one run | 64, paths finishing in the background included |
| Repeats of one `repeat` | `max`, at most 1,000; 1,000 when left out |
| A delay or a timeout | 7 days |
| A command's timeout | 60 s |
| A question to an AI model | 4,000 characters with its values; its answer 1,000 characters; a wait for it of 60 s |
| A web request | an address of 1,000 characters and a body of 8,000 with their values; 8 headers; its answer 1,000 characters; a wait for it of 60 s |
| Runs in progress, whole home | 200; a trigger beyond it is ignored |
| Runs waiting in one queue | the mode's `max`, 10 when left out |
| A chain of rules and routines causing each other | 8, calendar events included |
| Runs that ended, kept to find a run's person and against loops | the last 256 of a home, kept across a restart |
| Messages a run keeps of those its waits took, so that none is heard again after a power cut | the last 8 of each run, going on and ended, kept across a restart |
| Values whose last change a person's run made, their cause kept for a `for` | 1,024, kept across a restart; one let go to keep that is judged as changed by a person with no right: the last 1,024 let go by the value, and beyond those every value that has not changed since the newest of them |
| A calendar trigger | 20 calendars, 10 people, 10 tags, 10 words of 50 characters; an offset from 30 days before to 24 hours after; a day from 30 before to 1 after; a gap of 2 hours; a catch-up of 120 minutes |
| A calendar function | 20 calendars; a range of 92 days |
| Events a rule writes | 20 an hour, its routines and the rules it starts included |
| Moments a calendar trigger has fired, remembered | 48 hours, at most 2,000 in a home; at most 4,000 waiting to be written at once |
| Calendar text a run keeps, to leave it out of its trace and for the check against sending it | 64 texts; 64 reads of calendars, and 64 since a step that sends text began |
| The preview of when a rule fires | 14 days, 200 moments; with none in them, the first within the horizon (37 days) |
| The coming runs of the home's rules | 48 hours, 200 moments, 50 devices each; worked out at most every 30 s for an asker, at most 64 kept |
| Runs left out by hand (skips) | 20 a rule, 200 a home, each until its moment has passed (a `best_hours` one until its stretch ends) |
| Settings one snapshot keeps | 500 |
| Notifications whose buttons run a routine, remembered | the last 256 |
| A confirmation of an unlock after an arrival | 2 minutes |
| Channels a person's notifications also go to | 8 |
| Traces kept | the last 20 runs of each document |
| Steps recorded in one trace | 100; later ones are counted (`steps_not_recorded`) |
| The period of one replay | 31 days |
| Runs recorded by one replay | 100; later ones are counted (`more_runs`) |
| Inputs one replay reads, and its work | 200,000 changes, events, arrivals and departures, and 10 seconds (2 in [a demo](api.md#a-demo)); then it stops there (`complete: false`) |
| Values one replay follows | 200 |
| Replays at once | one in a home |
| A `message` trigger | `from` 20 people and groups; `words` 1 to 10 texts of 1 to 40 characters |
| `trigger.text`, a `reply_into` | 1,000 characters |
| A `send_message` | `text` 20 parts, a message of 4,000 characters and 16 KiB as stored; `mention` 10 people and groups; 3 buttons, a label of 30 characters; `answer_from` 20 people and groups |
| A wait for an answer in chat | 7 days; a routine's button on a message nothing waits for works 7 days |
| Messages from automations | 10 a minute into one conversation, 60 an hour from one rule, 300 a day in a home; one mention of `everyone` in a conversation in 10 minutes |
| A rule started by messages | 20 times a minute; a message that waited more than 10 minutes before it arrived starts none |
| Messages whose rules start after a restart | those stored less than 10 minutes before the core stopped |

## The text view

The editor's text view shows the same document as text, and a person may edit
it there. It is a view, not a second format: what is saved is always the
document. Names stand for ids; the editor resolves them when the text is
read back and refuses a name that fits two things.

```text
rule "Hall light at night"  mode restart
when  [Hall motion].occupancy.occupied changes to true  #motion
      [Living room climate].temperature_measurement.temperature > 25 °C for 10 min  #hot
      at 22:30 on mon, tue
      sunset 20 min before
      everyone leaves [Home]
      event [Bedside remote/button_1].button.multi_pressed(count: 2)
      [Amy], [Hosts] writes has the word "good night", "night" to Home in [Family]  #said
if    [Hall motion].illuminance_measurement.illuminance < 30 lx and not sun_is_up()
then  command every light in [Hall]: level.set_level(level: 60 %, transition: 2 s)
      wait until [Hall motion].occupancy.occupied == false for 5 min, at most 1 h
      if trigger.id == "hot":
        notify everyone "It is {[Living room climate].temperature_measurement.temperature}" important buttons ("Fan on" -> on, "Leave it" -> off) wait 10 min into $answer
      else:
        command [Hall lamp]: onoff.turn_off, stop on failure
      repeat 3 times, at most 3:
        command [Hall lamp]: onoff.toggle
        delay 1 s
      parallel, continue after 1, stop the others:
        branch:
          command [Kettle]: onoff.turn_off
        branch:
          apply scene [Evening] over 10 s
      ask [Claude] "It is {[Living room climate].temperature_measurement.temperature} inside: open a window?" words 20 into $advice
      write in [Family] "The hall is still lit. Turn it off?" buttons ("Yes" -> yes, "No" -> no) wait 30 min into $answer by into $who
      reply "Good night." reply to trigger quiet
      snapshot [Hall lamp] (onoff, level) as $before
      restore $before over 2 s
      run routine [Good night](lights_off_after: 30 s), without waiting
      set $count = $count + 1
      stop "done" as error
```

Expressions in the text view:

```text
expr     = or
or       = and { "or" and }
and      = not { "and" not }
not      = "not" not | compare
compare  = sum [ ( "==" | "!=" | "<" | "<=" | ">" | ">=" ) sum
               | "between" sum "and" sum
               | "in" list ]
sum      = product { ( "+" | "-" ) product }
product  = unary { ( "*" | "/" ) unary }
unary    = [ "-" ] atom
atom     = literal | reference | call | "(" expr ")" | list
literal  = number [ unit ] | duration | "true" | "false" | text | time_of_day | color
reference= "[" name "]" "." capability "." value [ "." ( "quality" | "unchanged_for" | "observed_at" ) ]
         | "$" variable | "trigger." fact
call     = function "(" [ expr { "," expr } ] ")"
list     = "[" [ expr { "," expr } ] "]"
duration = number ( "ms" | "s" | "min" | "h" | "d" ) { number ( "s" | "min" | "h" | "d" ) }
target   = "[" name "]" | "every" kind "in" "[" name "]" [ "and inner places" ]
```

Each trigger and step is one line; steps that hold steps end with `:` and
their steps are indented under them. `history`, `count` and the functions are
calls: `mean([Hall climate].temperature_measurement.temperature, 1 h)`,
`count([Hall], light, onoff.on)`, `names(every contact_sensor in [Home] and inner places, contact.open)`,
`contains($title, "holiday")`, `join(names(…), " and ")`. The calendars a
calendar function reads are `calendars([Family], "holidays:GB-SCT")` (the school
holidays: `calendars("holidays:DE-MV:bbs")`, a region's own
`calendars("holidays:DE-BY:school_holidays")`), or
`calendars()` for every calendar: `events(calendars([Family]),
today_at(00:00), today_at(23:59))`, `is_workday(now(), [Amy])`, and a
list is named like a device: `list_items([Shopping])`,
`list_items(trigger.event_lists)`.

| Line | Means |
|---|---|
| `rule "Name"  mode restart  once every 10 min  not quiet  off` | the document's type and name; its run mode (with a number for `queue` and `parallel`); its `cooldown`; `not quiet` when it ignores quiet hours (`quiet_hours: ignore`); `off` when the rule is switched off |
| `about "…"`, `var $x: number = 0 "Title"`, `param $x: duration = 1 min "Title"` | description, variables, a routine's parameters |
| `when` / `if` / `then` (`steps` for a routine, `set` for a scene) | the sections; following lines belong to the section until the next |
| `<value> changes [from <expr>] [to <expr>]` | `value_changes`; a group's value is `every contact_sensor in [Home] and inner places.contact.open` |
| `<expression>` alone | `becomes_true` |
| `event <target>.<capability>.<event>[(name: expr)]` | `event` |
| `at 07:00 [on mon, tue]`, `at [Alarm time].date_time.time [on …]` | `time` |
| `sunrise`, `sunset`, `dawn`, `dusk` `[<duration> before\|after]` | `sun` |
| `anyone\|visitors\|[Amy], [Bo] arrives\|leaves\|falls asleep\|wakes up [Place]` | `presence`, `which` `each` |
| `the first\|the last person arrives\|leaves\|falls asleep\|wakes up [Place]` | `presence`, `who` `anyone` with `which` |
| `the first\|the last of visitors\|[Amy], [Bo] arrives\|leaves\|falls asleep\|wakes up [Place]` | `presence`, `visitors` or a list with `which` |
| `everyone arrives\|leaves [Place]` | `presence`, `who` `everyone` |
| `system started\|module_failed <module>\|device_unavailable [Device]\|device_left [Device]` | `system` |
| `webhook w_…` | `webhook` |
| `lowest\|highest 3 hours [in a row] of [Device].<capability>.<value> [from 22:00] until 07:00` | `best_hours` |
| `home mode changes [from home] [to night]` | `home_mode` |
| `someone\|[Amy], [Hosts] writes [has the word\|starts with\|is exactly "good night"[, "night"]] to Home in [Family]\|any [with a picture\|without a picture]` | `message`: `someone` when `from` is left out; `to Home` is left out where the conversation's home hears everything written there, and changes nothing in the document |
| `calendar [Family], "holidays:GB-SCT" <moment>[, <filter>]…`; no calendars named: every calendar the rule may read. A holiday layer is its id in quotes, the school layer the school type's (`calendar "holidays:DE-MV:bbs" day -1 at 19:00`: the evening before school holidays) or a region's own (`"holidays:DE-BY:school_holidays"`). Moments: `starts\|ends [<duration> before\|after]`, `day <n> [of ends] at 19:00` (`day -1 at 19:00`: the day before), `reminder`, `added`, `removed`, `changed [(title, starts, …)]`, `busy\|free [[Amy]] [gap <duration>]`, `day type [[Amy]] [to workday]`. Filters: `for ([Mia], [Ben])`, `tags ("swim", …)`, `place "Pool"`, `all day`, `timed`, `busy only`, `free only`, `status (confirmed, tentative)`, `words any\|all\|none ("store", …)`, `skip any rule`, `skip none`, `catch up skip`, `catch up late <duration>`, `events ("uid", …)` | `calendar`, with `moment`, `offset`, `day`, `of`, `at`, `fields`, `person`, `gap`, `to` and the filters |
| `… for <duration>`, `  #id` | a trigger's `for`; its id |
| `command <target>: <capability>.<command>[(arg: expr, …)]` with `, without waiting`, `, at most <duration>`, `, retry <n> times every <duration>`, `, stop on failure`, and `failed:` … on the lines after it | `command` |
| `delay <expr>`; `wait until <expr> [for <duration>], at most <duration>[, then stop]`; `wait for <trigger>, at most …` | the waits |
| `reminder after <duration>:` …, `timed out:` … on the lines after a wait | its `reminder` and its `timed_out` steps |
| `if <expr>:` … `else if <expr>:` … `else:` | `if` |
| `repeat <n> times\|while <expr>\|until <expr>\|for each $x in <expr>[, at most N][, at most <duration> in all[, then stop]]:` | `repeat`, its `max`, `timeout` and `on_timeout` |
| `parallel[, continue after <n>][, stop the others\|, let the others finish]:` with `branch:` lines | `parallel`, its `continue_after` and `others` |
| `set $x = <expr>`; `run routine [Name][(…)]`; `apply scene [Name] [over <d>]` | the other steps |
| `snapshot <target>, … (<capability>, …) as $x`; `restore $x [over <d>]` | put back what was |
| `notify everyone\|everyone_home\|[Amy] "message {expr}" [title "…"] [important\|quiet] [picture [Camera]\|trigger.part] [buttons ("Label" -> answer\|routine [Name], …)] [wait <d>] [into $x]` | `notify` |
| `ask [AI model] "question {expr}" [words <n>] [with tools [server] and [server]] into $x` with `, at most <duration>`, `, stop on failure`, and `failed:` … on the lines after it | `ask_ai` |
| `request [Web service] POST "/path/{expr}" [header "Name" "value {expr}"] [body "…" [as "type"]] [into $x]` with `, at most <duration>`, `, stop on failure`, and `failed:` … on the lines after it | `web_request` |
| `say <target>, …: "text {expr}" with <voice>[, voice "Name"][, volume <percent>]` with `, retry <n> times every <duration>`, `, stop on failure`, and `failed:` … on the lines after it | `say` |
| `write in [Family]\|reply "text {expr}" [mention everyone\|[Amy], …] [reply to trigger\|#step] [picture [Camera]\|trigger.part] [buttons ("Label" -> answer\|routine [Name], …)] [quiet] [wait <d>] [into $x] [by into $who] [reply into $words] [answer from [Amy], …]` with `, stop on failure`, and `failed:` … on the lines after it | `send_message`: `write in` names the conversation, `reply` is `to: reply`; `reply to #step` the message that step wrote |
| `mark [Amy]\|everyone at home home\|away\|asleep\|awake` | `presence` |
| `set home mode home\|away\|night` | `set_home_mode` |
| `turn rule [Name] on\|off` | `switch_rule` |
| `stop runs of rule [Name]`, `stop runs of routine [Name]` | `stop_runs` |
| `stop ["reason"] [as error]`; `skip ` before any step | `stop`; a step switched off |
| `note "…"` on the line before a step | its `note` |

Names in `[…]` stand for devices (`[Device/part]` for a part), places,
people, groups of people, the conversations of chat the reader is in,
routines and scenes; a name that fits two things is refused. A conversation
the reader is not in is written by its id (`cv_…`) and kept as it is. With
chat off, the editor offers nothing of chat, and a document that uses it
shows the problem `chat_off` ([Rule health](#rule-health)). `[…]` is
a list when it holds a comma or a quote, or starts with a number, `true`,
`false`, `$` or `?`. A capability may be written by a unique prefix
(`illuminance`). A bare word is an option (`candle`); `?name` is a recipe's
blank and `?_` an empty slot. The ids of steps that stay where they were are
kept, so earlier traces still point at them.

## Routines

A routine has `parameters` (typed, with titles, shown as a form in the UI)
and `steps`. Its steps read parameters as variables. A routine runs with the
same rules as a rule's steps, has a mode, and keeps traces. It is how a
button in a notification, a card on a screen or another system through the
API starts a piece of work.

## Scenes

A scene is a list of settings: a target, a capability, a command and its
arguments. Applying it sends every command at once and waits for their
outcomes; the activity log shows which parts did not follow. Applied on its
own, a scene's run has one step in its trace, `apply`. Saving the
current state of chosen parts as a scene is done in the UI, which writes the
same document.

**A mood is a scene labelled "Mood"** (in any of the UI's languages) whose
settings are all lights of one room. A room's page offers four ready-made
moods (Bright: 100 %, 4000 K; Reading: 80 %, 3500 K; Relax: 40 %, 2700 K;
Night: 5 %, 2200 K; lights that do not dim are on for the first two and off
for the others; colour temperature within each light's own limits), the
room's saved moods, and "Save as a mood", which keeps the room's lights as
they are now. A ready-made mood becomes a scene the first time someone who
may configure uses it (`relax_living_room`, "Relax · Living room"), so rules
apply it like any scene; for anyone else it is sent to the lights as it is.
A mood sets its lights' colour, so lights that follow Adaptive Lighting
keep the mood's colour until they are turned off
([API](api.md#adaptive-lighting)).

## Recipes

A recipe is a rule with blanks: `{ "blank": "lamps" }` in place of a target, a
value or an expression. Each blank is declared with a title, what it takes (a
part, a group, a value, a number with a unit, a duration, a time of day, a
person, an option) and what it must have (a capability, a kind). Using a
recipe asks for each blank in the editor and saves an ordinary rule, which
records the recipe it came from (`recipe`) and the answers it was given
(`recipe_answers`). A rule with a blank left in it is refused.

**When a recipe changes,** each rule made from it says so in its state
(`recipe_update`) when making it again with its answers would give other
triggers, condition, steps, variables, mode or cooldown: `available`, or
`needs_answers` when the recipe asks for a blank it did not have before.
Making it again (`POST /automation/recipes/{id}/use` with `update`) keeps the
rule's id, name, whether it is on, its description and its labels, and is
recorded like any change, so it can be undone. A change a person made to
the rule by hand counts as a difference too: making it again replaces it,
and the editor shows what changes first.

A recipe is checked without the home, since it names no particular device:
its shape, the catalogue, types and units, and that every blank is declared,
used, and stands where its type fits. The rule made from it is checked like
any other. Each answer is given in its blank's type: a part
`{ "device", "part" }`, a group `{ "place", "kind", "include_inner_places" }`
(the blank's `kind` when left out), a value `{ "device", "part",
"capability", "value" }` (the blank's capability, and its only value, when
left out), a number (`30`, in the blank's unit), a duration (`"PT5M"`), a
time of day (`"22:30"`), a person (`"u_amy"`) or an option (`"heat"`); the
last five may also be written as their literal. A blank left unanswered takes
its `default`.

**A recipe names no conversation of its own.** As conversations it names
only `home` and `reply`, since a home's conversations and groups of people
are its own. Recipes have no kind of blank for them: the check refuses a
recipe that holds the id of a conversation (`cv_`) or of a group of people
(`g_`).

**"Wake up with the home" is not a recipe either.** The editor offers it
as a ready-made rule that asks first, in a form of its own: the wake-up
alarm; the lights to fade up (rooms, as every light in them, or single
lights), over how many minutes (15 when not changed) and to what level
(80 %); the blinds to open; a speaker that says "Good morning, Amy" with
the home's voice (`say`), or where the home has no voice a siren with tones
that chimes (the hub's buzzer, tone `chime`); and thermostats and the
temperature they are set to before the ring. The rule it makes
([example](../../contracts/examples/rules/wake-up-with-alarm.rule.json))
restarts on each trigger and ignores quiet hours, so the lights are not
held to the quiet level: its waking runs when `state` goes from `off` to
`ringing`, the lights first set to 1 %, on and warm white (2,700 K), then
raised in steps of at most 10 minutes each (`set_level`'s `transition` is
at most `PT10M`), each waited for; the blinds and the speaker beside them;
the heating at `time at [Alarm].alarm.ahead`; and `state` going to `off`
(Stop, or the ring ending by itself) starts it again with nothing to do,
which ends what still runs. Settings › Calendar's "Wake the room too"
opens it with the person's alarm filled in.

**Chat's starting points are not recipes.** The editor offers three
ready-made rules for chat, shown while chat is on: "When a device
finishes, ask who does the next job" (the device, the question, the
answers, how long to wait, what to do with no answer); "When someone
writes a word to Home, do something" (the words, who, what to do); "Show
who is at the door" (the doorbell, its camera).

## Traces

Every run records: the trigger and its facts, the condition's result with the
value of every part of it, each step with its start, end and result, each
command's outcome and evidence, and how the run ended (`finished`,
`finished_with_problems`, `stopped`, `error`, or `ignored` for a trigger that
did not start one), with who stopped it when a person or another run did
(`stopped_by`; [Mode](#mode)). A run started by hand has the person in its
facts (`by`, `by_id`). The last 20 runs of each rule are kept in `state.db`; the
activity log keeps every run with its cause, for as long as history is kept.
A run's id is an operation id (`op_run_…`), the `parent` of the causes of
everything it does.

The shape is the API's `Trace`:

- **The trigger's facts:** when it fired, and what it gives: the device, its
  name and part, the value and the one before, the event and its data, the
  person, the time or sun event, a webhook's body (up to 1 KiB; never the
  webhook's id, which is its secret). For a message they are its writer
  (`person`), its conversation (`conversation`: `home` for Family, else its
  `cv_` id) and, in place of its words (`text`), the placeholder
  `‹message, 27 characters›` with their count; a reader who is not a
  member of that conversation sees none of them (below). A note about the run as a whole, when
  no step carries it, is the fact `note`.
- **Calendar text is never stored.** For a calendar event the trace keeps
  `calendar`, `event`, `occurrence` and the times, never the title, place,
  people or tags. A condition value or a step's note built from
  `event_title`, `event_place`, `event_people`, `event_tags`, `events()`
  or `calendar_has()` (a command's arguments, a question to an AI model, a
  web request's body, a notification's text) keeps the calendar parts as
  references (`{ "calendar_item": {"calendar", "occurrence", "field"} }`),
  filled in when someone reads the trace, at that reader's level, through
  the API and the assistants' `read_traces` alike; a part the reader may
  not see reads "(private event)", as does a text worked out from calendar
  text (`"field": "text"`) and an event no longer in the index. A note
  names the event's title and place as `{event_title}` and `{event_place}`,
  filled in the same way, and any other calendar text the run read as
  "(private event)".
- **The condition's values** are by JSON Pointer from the condition, each in
  the shape of a literal, so it keeps its type and unit
  (`{ "number": 12, "unit": "lux" }`, `{ "instant": "…Z" }`); a value with no
  reading is `{ "missing": "unavailable" }`, and a person's words are
  `{ "words": "‹message, 27 characters›" }`.
- **A step's result:** for a command, `say`, `apply_scene` and `restore`, the
  outcome (`confirmed`, `sent`, `stored`, `unknown`, `failed`), with the operation and
  each part's outcome, `sent` when it does not wait, or `no_parts`;
  `wait_until`: `held` or `timed_out`; `wait_for`: `triggered` (its facts in
  the note) or `timed_out`; `notify`: `sent`, `answered`, `no_answer` or
  `nobody`; `send_message`: `sent`, `answered`, `replied`, `no_answer`,
  `nobody` or `no_message`, or a failure (`chat_off`, `not_member`,
  `limit_reached`, `failed` with why); `web_request`: the outcome as a command's, with what was sent
  and the answer in its note, each shortened to 300 characters ("sent POST
  «/rooms/1» with «…»; answered «…»"); `ask_ai`: the outcome as a command's, with the question as sent
  and the answer in its note, each shortened to 300 characters ("asked
  «…»; answered «…»"); `if`: `branch_1`, `branch_2`, …, `else` or `no_branch`;
  `run_routine`: the routine's result, `started` when it does not wait, or
  `ignored`; `switch_rule`: `done`, `unchanged` (it was so already),
  `archived` (an archived rule is not turned on) or `not_found`; `stop_runs`: `stopped` (how many, in the note), `none_running`,
  `not_found` or `dry`; `delay`, `set`, `repeat` (how many times, in the note),
  `parallel` and `snapshot`: `done`; `stop`: `stopped` or `error`; a step that
  is turned off: `skipped`; a step that could not be carried out: `failed`,
  with why.
- **A `parallel` step's paths:** the step ends `done` when the run goes on,
  with how many paths it waited for in its note when that was not every
  one. Its `paths` list each path in order: what it was when the run went on
  (`at_continue`: `done`, `stopped`, or `running` when it went on finishing
  in the background), how it ended (`result`: `done` or `stopped`; left out
  while it still runs) and when (`ended`). A path is `stopped` when the step
  stopped it, and when the run ended while it ran; a run that ended before
  it went on gives no `at_continue`. The steps of every path are in the
  trace's list of steps, in the order they ran.
- **A person's words** are never in a trace: wherever a trace would hold
  them (the trigger's facts, the condition's values, a step's or a wait's
  note), it holds `‹message, 27 characters›`, with how many characters they
  had, and a comparison that read them keeps its result ("`contains`
  matched"). A run that resumes after a restart has no value for them, and
  its trace says so. To a reader who is not a member of the conversation now
  (a token and an AI connection are members of none), a trace whose run a
  message started, or that waited for one, marks that message's facts
  `{ "hidden": true }` and leaves them out, the trigger's keeping only when
  it fired (`at`): no writer, no conversation, no count of characters, and
  no result of a comparison that read the words beyond whether the condition
  held and which branch ran; its condition keeps its result without the
  values it read. A step's note is `{"hidden":true}` where it holds such a
  message's facts or a count of its characters, and for a `send_message`
  that writes in a conversation the reader is not in (its name, its
  message, who answered or replied there). A `send_message` records on its
  step the conversation it writes in (`conversation`: `home` for Family,
  else its `cv_` id), as soon as it knows it, also where it then writes
  nothing (chat off, a dry run); one that writes nowhere (`no_message`, a
  reply in a run no message started) records none. It is judged by that,
  whatever its document says later, and leaves it out for a reader who is
  not in it. A step of a trace kept from before steps recorded it, which
  its document names a `send_message`, is `{"hidden":true}` to every
  reader, unless it wrote nowhere. The page says "a
  message in a conversation you are not in". A command that the person
  behind a run may not give ends `failed` with the evidence `not_allowed`
  ([Causes and loops](#causes-and-loops)).

**A dry run** evaluates a rule against the live home and sends nothing; it
shows what would have happened. Its trace has `dry: true`. It reads
calendars at the lower of the levels of the rule's saver and of the person
who runs it, and so do the preview of a rule's moments and "Try with this
event" (`pretend_calendar`: the trigger's facts as that occurrence's
moment would give them). Commands and
notifications become notes (`would send level.set_level(level: 60, …) to
d_hall_light main`), waits end at once with what they would wait for, and a
routine it runs runs dry too. A question to an AI model is not sent: the
note says what it would ask (`would ask d_claude main «…»; nothing was
sent`), and its variable has no value. A run may start `from` a step, as if the
steps before it had run: it goes on after the steps that hold it (one pass
of a repeat, the rest of the run after a path), so a person can try one
part. A dry run may also be given values to read as if devices reported
them (`pretend`: "for this try, the motion sensor says occupied"), to see
the way the rule would take, and how steps end (`pretend_steps`: "for this
try, the hall lamp fails", "the wait runs out of time", "the wait reminds",
"the answer is Later"), to try the steps a rule takes then: the `failed`
steps of a command, a saying, a question to an AI model, a web request or a
`send_message` that fails (tries again are skipped) or its `on_failure`, a
wait's `timed_out` steps or its `on_timeout`, its reminder's steps beside it,
and an answer in the notification's `answer_into` variable or, for a question
to an AI model, in its `into` (nothing is sent to the model). A
`send_message` in a dry run writes nothing: its note says what it would
write, and the try may be told the answer, who gave it, or a reply in
words, which go into its `answer_into`, `answered_by_into` and
`reply_into`. A real run is
never given either. **A replay**
runs it against recorded history and lists when it would have fired
([Replay](#replay)).

## Replay

A replay runs a rule, saved or a draft from the editor, against recorded
history over a period of the past, and shows when it would have run and what
each run would have done. Nothing is sent. It runs in an engine of its own
beside the home's, so the home's own rules, runs and traces are not touched.

- **Inputs come from history, in the order they happened:** readings of
  numeric values, changes of on/off and other states, events, arrivals and
  departures, modules failing and recovering, devices becoming unavailable
  and available again. Times of day, sunrise and sunset are worked out for
  the period as they were. A condition, an expression and a wait read each
  value as it was at that moment, and `for`, waits and delays count in the
  period's own time.
- **Runs follow the mode** as live ones do: a trigger while the rule runs is
  ignored, restarts it, waits or runs alongside.
- **Commands and notifications are not sent.** Each such step ends at once
  with the result `dry` and what it would have sent in its note, as in a dry
  run: a command, a scene applied, settings restored, a notification, a
  question to an AI model, a message in chat. A
  routine the rule runs is replayed with it.
- **The rule as given:** a draft is checked like a rule being saved, and is
  not stored; a rule that is off is replayed as if it were on. Routines and
  scenes are as they are now, and so are devices, places and people.
- **The answer** (the API's `Replay`) lists the runs oldest first, each a
  trace with `replay: true`. A trigger that fired while the condition did not
  hold is a trace without steps, with the value of every part of the
  condition. A run still going at the end of the period ends there as
  `running`, and a path of it still finishing in the background has no
  `result`.

What history cannot tell is part of the answer (`history`):

- **Values not recorded.** Texts, instants and times of day are not kept in
  history, and a value may have no reading in the period or before it. Such a
  value has no reading in the replay, so a comparison with it has no result
  and a condition that needs it does not hold; the answer lists it
  (`not_recorded`).
- **Statistics only.** Readings, changes and events are kept as long as
  history is (10 days by default); before that only the hourly statistics of
  numeric values remain. Over such a stretch a numeric value takes its hourly
  mean at the start of each hour, so a change shorter than an hour is not
  seen, and states, events and arrivals are not known. The answer says where
  readings begin (`kept_from`) and which values were read from statistics,
  up to when (`statistics_only`).
- **What history never holds** (`cannot_tell`, for the rules that use it):
  requests to webhooks, so a webhook trigger never fires; messages of chat,
  which are not history, so a `message` trigger never fires and a
  `wait_for` of one waits until its limit; answers to
  notifications and to messages, which are not sent, so a step that waits
  for one goes on at once without an answer; and the effects of the rule's own commands: a lamp
  it would have turned on stays as it was recorded.
- **Causes.** A change is read without the cause behind it, so a change the
  rule itself made at the time starts it like any other.

## Rule health

`GET /automation/health` says what needs a look in a home's rules and
routines, so a person does not have to open each one. The Automations page
shows it at the top when something does. For each rule or routine:

- **It no longer checks** (`broken`): a device, place or routine it names
  was removed, and it does not run until it is fixed.
- **Runs that ended in an error** (`errors`), of the runs the core keeps,
  with the latest one's reason and a link to its story; the reason is null
  where its trace hides that note from the reader ([Traces](#traces): a
  `send_message`'s in a conversation they are not in, and a token is in
  none); runs that **finished with problems** (`problems_in_runs`), such
  as a lamp that did not answer.
- **A device it names cannot be reached** (`offline`).
- **It runs very often** (`often`): 30 times or more in the last hour, which
  usually means a trigger that fires on every small change.
- **It has not run for 30 days** (`quiet`), or has never run since it was
  saved 30 days ago (`never`): an enabled rule whose trigger perhaps no
  longer comes.
- **It writes events that can start itself** (`starts_itself`): it writes into a calendar that its own calendar trigger watches.
- **A calendar it reads is cut** (`calendar_too_large`): a calendar over its limit leaves occurrences out, so some of its moments never come.
- **It writes into an account that has not allowed it** (`account_write_needed`): its owner gives the permission at the calendar's first save.
- **Its calendar steps stopped** (`calendar_steps_stopped`): the person who saved it left the home.
- **A calendar it reads is no longer trusted** (`calendar_untrusted`): a rule with a step on a lock, a door or the alarm reads a calendar that lost its `trusted` mark, which each run leaves out.
- **It fights another automation** (`fights`): two different rules,
  routines or scenes gave the same part of a device different commands
  within a minute of each other, such as one turning the hall lamp on and the
  other turning it off. One rule turning a lamp on and off, and two rules
  giving the same command, do not fight. The core notices fights as
  automations send their commands; it keeps those of the last week in
  memory, at most 200, so a restart forgets them.
- **It uses chat while chat is off** (`chat_off`): a `message` trigger, a
  `wait_for` of one or a `send_message`. Its message triggers hear nothing
  and its `send_message` ends `chat_off`; the document is not changed.
- **Its saver is not in a conversation it names** (`not_member`): the
  person who last saved it is no longer a member, or the home was taken
  out ([Chat](#chat)), until a member saves it again. An assistant's draft
  is not counted until a person approves it.
- **It reached chat's pace** (`limit_reached`): messages started it more
  than 20 times in a minute, or its `send_message` wrote nothing because
  automations had written too much ([Chat](#chat)).
- A rule that passes on a person's words from a conversation that no
  longer allows it no longer checks (`broken`, with the problem
  `words_stay`) and does not run until it is changed or the setting is on
  again ([Words stay where they were written](#words-stay-where-they-were-written)).

## Where it runs, what it needs

Every rule runs on the machine of its core (`runs_on`: this machine). A rule
needs the internet (`needs_internet: true`) when it names a device whose
values come from the internet, in a trigger, a condition, a step or a
setting: the devices of the [online services](../modules/online.md) module
(the weather, a solar forecast, the grid's carbon intensity, electricity
prices, the radio's stations, a calendar, a web value unless it is read from
an address at home (its device says `local`), an AI model) and of the
[messages](../modules/messages.md) module (a Telegram chat, a Slack or Teams
channel, a Matrix room, a mailbox, a web address; marked even when the
mail server or the address is at home) and of the [Tuya](../modules/tuya.md)
module (signed in, listed and pushed through Tuya's cloud, even while also
reached at home). So does a document that runs a routine or a scene that
does. The mark is worked out again whenever the home's devices change. Every
other rule works without the internet (`needs_internet: false`): a
notification reaches signed-in browsers at home, and phones away from home
only through Remote Link's service once there are apps; the channels its people
chose get it when the internet is there. A channel for text messages through the
LTE modem of an SMHUB needs no internet
([hub hardware](../modules/hub.md#text-messages-through-the-lte-modem)).
Chat needs no internet either: a `message` trigger and a `send_message`
work on the machine of the core, and a message reaches the people's open
pages and the phone app's connection at home, and from away wherever the
home can be reached.

A document **depends on another home** (`depends_on`: the links' ids) when
it names a device shown from a linked home, a device of the module
[`homes`](../modules/homes.md), itself or through the routines and scenes it
runs; screens mark it "Depends on Home-1", as they mark one that needs the
internet. Such a rule runs on this machine like any other, and does not
start while one of those homes cannot be reached (the module reports that
home's network as not running): its trigger is `ignored`, and the trace's
note says why ("Home-1 cannot be reached"). A routine or a scene run then
sends its commands, which fail with "Home-1 is not reachable" for the
devices of that home. The mark is worked out again whenever the home's
devices change.

## How the core runs them

The engine that runs these documents does no input or output of its own. The
core loads every stored document at start, checks them once all are loaded,
gives back the runs it kept when it stopped, and tells the engine that the
system started. From then on it passes on every change of a value (data or
quality, with the cause of the command behind it), every event, every
arrival and departure, every webhook, every command's outcome, every
answer to a notification, every message of chat the home hears, and every
answer and reply to a message of the home, each with the person who gave
it, and wakes the engine at the moment it asks for
next. After each, it carries out what the engine asks: commands, with the
cause the engine gives them and the person behind the run, whose right the
core checks on the command path; notifications; messages of the home, with
the run and the step that wrote them; and the start and end of runs for
the activity log and for the mark under a message said to the home. When it stops, it keeps the runs in progress in
`state.db`.

Calendars come in the same way. The core tells the engine who saved each
rule, so that it checks and runs it at that person's level; it answers the
engine's questions about calendars from the home's index through the one
level function, and day types from the home's holidays, the workday
helpers' own days, its holiday and the calendars marked days off or
vacation; it says when calendars change in the index (a sync, the new day,
an event moved), when day types may have changed (areas, kinds, own days,
the holiday) and when a store took a change, with the event as each
rule's saver sees it and the change's cause. A calendar trigger's fired
marks are a table of `state.db` of their own, `calendar_fired`, not
written with the history's batch: the marks of one call of the engine are
written together, in one transaction with a full sync, once the call has
let go of the core's locks and before anything its runs asked for goes
out (pruned to 48 hours and 2,000 a home at most once a minute), and read
back when the engine is made; a saved run keeps its
calendar event's references and times, and reads its text again when it
goes on. After a start, moments that passed while the core was stopped
are looked for while calendars still come in, for 2 minutes, and so are
moments of that time that passed before their calendar came in: a synced
calendar's index comes from its module shortly after the core.

## Versions

`format` is raised by a change that an older core would misunderstand. The
core converts a document of an older format when it loads it, and keeps the
original in the record of changes. A core never loads a document of a newer
format than it knows; it shows it as needing an update. A new value of a
list a document names from (a `system` trigger's `event`, such as
`device_left`) does not raise it: a core that does not know the value
refuses the document when it checks it, as it refuses any value it does
not know, and never runs it otherwise.
