# Writing rules, routines and scenes for HomeSM

Every automation is a JSON document of format 1. A **rule**: when something
happens, if a condition holds, then do steps. A **routine**: named steps with
parameters, run from rules, notifications and the app. A **scene**: settings
sent at once. Documents name everything by id, never by name; the ids of this
home are listed after this guide. Optional fields are marked `?`.

## Documents

- Rule: `{"format": 1, "type": "rule", "id", "name", "description"?, "enabled", "archived"? (true: put away, off, does not run), "mode"?, "cooldown"?, "quiet_hours"?, "variables"?, "when": [1 to 20 triggers], "if"?: expression, "then": [1 to 100 steps]}`;
  `cooldown` (a duration) lets its triggers start it at most once in that long;
  `"quiet_hours": "ignore"` keeps the home's quiet hours from dimming its
  lights, turning its speakers down and silencing its notifications (a rule
  that watches smoke, carbon monoxide, a leak, an alarm or a siren is never
  held back).
- Routine: `{"format": 1, "type": "routine", "id", "name", "description"?, "mode"?, "parameters"?, "variables"?, "steps": [1 to 100 steps]}`
- Scene: `{"format": 1, "type": "scene", "id", "name", "settings": [1 to 200 of {"target", "capability", "command", "args"?}]}`

- Rules and routines may also have `labels` (at most 8 short texts) and
  `frames` (`[{"title", "color", "steps": [step ids]}]`, boxes the Flow view
  draws around steps; runs ignore both).
- `id`: lower case letters, digits and `_`, starting with a letter, at most
  64 (`hall_light_at_night`). `name`: 1 to 100 characters, shown to people.
  `description`: at most 1,000 characters.
- Triggers and steps each have an `id` of `a-z`, `0-9` and `_` (at most 32),
  unique within the document.
- `mode`: `{"kind": "ignore" | "restart" | "queue" | "parallel", "max"?: 1 to 10}`,
  what a trigger does while a run is in progress: `ignore` (the default)
  drops it, `restart` stops the run and starts again, `queue` waits,
  `parallel` runs beside it.
- A variable or a routine's parameter: `{"name", "type", "unit"?, "initial"?: literal, "title"?}`;
  `name` is `a-z`, `0-9` and `_`, starting with a letter; `type` is one of
  `boolean`, `number`, `integer`, `text`, `enum`, `instant`, `duration`,
  `time_of_day`, `color`, `person`, `list`. A parameter without `initial`
  must be given when the routine is run.

## Targets and values

- One part of a device: `{"device": "d_…", "part": "main"}`.
- Every part of a kind in a place: `{"place": "p_…", "kind": "light", "include_inner_places"?: true}`.
- In a rule's steps, the part whose value or event started the run: `{"trigger": "part"}`.
- A value: `{"device", "part", "capability", "value"}`, such as
  `{"device": "d_hall_motion", "part": "main", "capability": "occupancy", "value": "occupied"}`.
- In a `value_changes` trigger only, a group's value, watched on each part:
  `{"place": "p_…", "kind": "contact_sensor", "include_inner_places"?: true, "capability": "contact", "value": "open"}`.

## Triggers, a rule's `when`

Each has `id` and `kind`:

- `value_changes`: `value`, `from`?, `to`? (expressions), `for`? (a duration):
  a reading changes, optionally from or to a value, and stays so `for` a time.
  A first reading is not a change. With a group's value, any part of it fires
  the rule on its own, each with its own `for` ("any window open for 10 min").
- `becomes_true`: `expr`, `for`?: the expression goes from false to true; this
  is how crossing a limit is written.
- `event`: `target`, `capability`, `event`, `data`? (`{field: expression}`): a
  button press, a doorbell, an item added to a list.
- `time`: `at` (`"07:30"`, or a value that holds a time of day or an instant),
  `days`? (`["mon", "tue", "wed", "thu", "fri", "sat", "sun"]`, and day types:
  `vacation`, `day_off`, `public_holiday`, `half_day`, `school_holiday`,
  `weekend`, `workday`; a day counts when its weekday or one of its types is
  listed: `["workday"]` is every workday).
- `sun`: `event` (`sunrise`, `sunset`, `dawn`, `dusk`), `offset`? (`"-PT20M"` is
  20 minutes before). Needs the home's location.
- `presence`: `who` (`"anyone"`, `"everyone"` or `["u_…"]`), `change`
  (`arrives`, `leaves`), `place` (the home's place).
- `system`: `event` (`started`, `module_failed`, `module_recovered`,
  `device_unavailable`, `device_available`, `device_left`), `module`?,
  `device`?.
- `best_hours`: `device` (a forecast with parts `now`, `hour_1`, … that give
  `starts`), `capability`, `value` (a number), `pick` (`lowest`, `highest`),
  `hours` (1 to 24), `in_a_row`?, `from`? and `until` (times of day): fires at
  the start of each of the best hours in that stretch, or once at the start of
  the best hours one after another ("the 3 cheapest hours before 07:00").
- `home_mode`: `from`?, `to`? (each `home`, `away`, `night` or `holiday`):
  the home's mode changes; neither given, any change. `trigger.value` is
  the new mode, `trigger.previous_value` the old one.
- `calendar`: `moment`, one of `starts`, `ends` (with `offset`?, from
  `"-P30D"` to `"PT24H"`: `"-PT2H"` is two hours before), `day` (`of`?:
  `starts` or `ends`, `day`: -30 to 1, `at`: a time of day; `"day": -1,
  "at": "19:00"` is the evening before), `reminder` (the event's own
  reminder), `added`, `changed` (`fields`?), `removed` (in its calendar),
  `busy`, `free` (`person`, `gap`? up to `"PT2H"`) and `day_type`
  (`person`?, `to`?: a day type); `calendars`? (up to 20 ids, `d_…` or a
  holiday layer `holidays:<area>`; every calendar the rule's saver may read
  when left out); filters `people`?, `tags`?, `place`?, `all_day`?,
  `busy`?, `status`?, `words`? (`{"match": "any" | "all" | "none", "words":
  [up to 10]}`), `skip`? (`this_rule`, the default, `any_rule`, `none`);
  `catch_up`? (`{"policy": "skip" | "late", "within"?: up to "PT120M"}`).
  It reads calendars at the level of the person who saved the rule, and a
  rule with a calendar trigger runs in `queue` unless it names a mode. A
  rule with a step on a lock, a door or the alarm names its calendars, each
  a calendar kept in HomeSM marked trusted or a holiday layer of the home.
  Write events with `command` steps on a calendar's `main` part,
  capability `calendar`: `add_event` (`title`, `starts`, `ends`? or
  `duration`?, `all_day`?, `unique`?, `people`? and `tags`? as ids and words
  separated by commas, `place`?, `notes`?), `change_event` (`event` or
  `find` with `at`, and the fields that change), `remove_event` (`event`, or
  `title` with `starts`?); `{"trigger": "part"}` with `{"trigger":
  "event_id"}` reaches the event that fired.

Durations are ISO 8601: `PT30S`, `PT5M`, `PT1H30M`, `P1D`. Delays and timeouts
are at most 7 days, a command's timeout at most 60 seconds.

## Steps, a rule's `then` and a routine's `steps`

Each has `id` and `do`; `note`? (1 to 500 characters) is a person's note on
it and changes nothing; `"enabled": false` skips a step, and `on_failure`
(`continue`, the default, or `stop`) says what a failed step does.

- `command`: `target`, `capability`, `command`, `args`? (`{argument: expression}`),
  `wait_for_outcome`? (true when left out), `timeout`?, `retry`? (`{"times": 1 to 5, "gap":
  duration}`: sent again while it fails), `failed`? (steps run when it still fails,
  before `on_failure` applies).
- `delay`: `for`, an expression of type duration (`{"duration": "PT5M"}`).
- `wait_until`: `expr`, `for`?, `timeout`, `on_timeout`? (`continue`, `stop`),
  `timed_out`? (steps run only when the limit runs out, before going on or stopping),
  `reminder`? (`{"after": duration, "steps": [steps]}`: steps run beside the wait once it
  has waited `after`; it keeps waiting).
- `wait_for`: `trigger` (as in `when`), `timeout`, `on_timeout`?, `timed_out`?, `reminder`?.
- `if`: `branches` (`[{"when": expression, "then": [steps]}]`, 1 to 10), `else`? (steps).
- `repeat`: one of `count`, `while`, `until` (expressions) or `for_each`
  (`{"items": expression, "as": name}`); `max`? (at most 1,000); `timeout`? (all
  passes together, looked at before each pass) and `on_timeout`?; `steps`.
- `parallel`: `branches`, 2 to 10 lists of steps.
- `set`: `variable`, `value`.
- `run_routine`: `routine` (its id), `args`? (`{parameter: expression}`), `wait`? (true when left out).
- `apply_scene`: `scene` (its id), `transition`? (a duration).
- `notify`: `to` (`"everyone"`, `"everyone_home"` or `["u_…"]`), `message` and
  `title`? as text parts (`[{"text": "The door is open since "}, {"expr": expression}]`),
  `importance`? (`low`, `normal`, `high`), `actions`? (up to 3 of
  `{"label", "answer"}` or `{"label", "routine"}`), `wait`? (a duration),
  `answer_into`? (a variable for the answer), `picture`? (a camera part,
  `{"device", "part"}` with `camera` and its feature `snapshot`, or
  `{"trigger": "part"}`: a still picture for the channels that attach one).
- `say`: `text` as text parts (at most 1,000 characters once the values are in),
  `voice` (a part with `speech`, `{"device", "part"}`, or `{"trigger": "part"}`),
  `voice_name`? (one of the voice's voices), `on` (1 to 8 targets: parts with
  `media_playback` and its feature `play_url`, or groups), `volume`? (0 to 100, put back
  afterwards), `retry`?, `failed`?: says the text on the players at once and waits until
  they have said it; what they played before is not resumed.
- `snapshot`: `targets`, `capabilities`, `into` (a name); `restore`: `from`,
  `transition`?. Locks and alarms cannot be kept.
- `switch_rule`: `rule` (another rule's id), `on` (true or false; off stops its runs).
- `stop_runs`: `rule` or `routine` (an id): stops its runs in progress and those waiting; naming its own rule, its other runs.
- `set_home_mode`: `mode` (`home`, `away` or `night`): sets the home's mode, as
  a person does by hand; it holds until the mode HomeSM works out by itself
  next changes. A holiday is set by a person with its days, and while the home
  is on holiday the step changes nothing.
- `ask_ai`: `ai` (an AI model's part, `{"device", "part"}` with
  `language_model`), `prompt` (text parts, as `message`: the question, at most
  4,000 characters with its values; only this goes to the AI model's service),
  `max_words`? (1 to 300), `into` (a name: the answer goes there as text, for the
  steps after it), `timeout`? (30 seconds when left out, at most 60), `failed`?
  (steps run when no answer comes, before `on_failure` applies). Each question
  costs the home's owner money: ask only where the answer is used.
- `stop`: `reason`?, `error`?.

## Expressions

An object with one key that says what it is:

- Literals: `{"bool": true}`, `{"number": 30, "unit": "lux"}`, `{"number": 3}`
  (a plain count), `{"text": "…"}`, `{"option": "heat"}` (for a value or an
  argument of type enum), `{"duration": "PT5M"}`,
  `{"time_of_day": "22:30"}`, `{"color": {"rgb": "#ff8800"}}`, `{"person": "u_…"}`,
  `{"list": [literals]}`.
- The home: `{"value": value}`; `{"about": "unchanged_for" | "quality" | "observed_at", "of": value}`;
  `{"history": "mean" | "min" | "max" | "sum" | "change", "of": value, "over": "PT1H"}`;
  `{"count": {"place", "kind"}, "capability", "value", "equals"?: expression}`;
  `{"names": {"place", "kind"}, "capability", "value", "equals"?: expression}`, the
  names of the devices that match, a list of texts.
- `{"var": "name"}`: a variable or a parameter. In a rule,
  `{"trigger": "id" | "at" | "value" | "previous_value" | "event" | "person" | "device" | "item"}`;
  with a calendar trigger also `event_id`, `event_occurrence`,
  `event_title`, `event_starts`, `event_ends`, `event_all_day`,
  `event_place`, `event_calendar` (its name), `event_calendar_id`,
  `event_people`, `event_tags`, `event_busy`, `event_kind` (`event` or
  `holiday`) and `event_origin`, as the rule's saver sees the event.
- `{"calendars": ["d_…", "holidays:GB-SCT"]}`: calendars for the calendar
  functions, up to 20; `[]` is every calendar the rule may read.
- `{"op": …, "args": [expressions]}`: `eq`, `ne`, `lt`, `le`, `gt`, `ge` (two),
  `between` (value, low, high), `in` (value, list), `and`, `or` (2 to 10),
  `not` (one), `add`, `sub`, `mul`, `div`, `min`, `max`, `abs`, `round`, `clamp`;
  on text and lists, in any case: `contains` (text, text, or list, item),
  `starts_with`, `ends_with` (two texts), `lower`, `upper` (a text), `length`
  (a text or a list), `join` (a list, and `", "` or a text to put between).
- `{"fn": …, "args"?: [expressions]}`: `now`, `today_at` (a time of day),
  `is_weekday`, `sun_is_up` (needs the location), `anyone_home`,
  `everyone_away`, `person_home` (a person), `in_time_range` (from, to: times
  of day), `random` (low, high), `quiet_hours` (while the home's quiet hours
  are on; `becomes_true` on it fires when they begin), `home_mode` (the
  home's mode: `{"op": "eq", "args": [{"fn": "home_mode"}, {"option": "away"}]}`);
  calendars: `calendar_has` (calendars, from, to, words), `next_event`
  (calendars: when the next starts), `events` (calendars, from, to: a text
  for a message, "08:00 school run, 15:30 dentist"), `busy` (a person),
  `free_between` (a person, from, to), `day_type` (an instant, a person?),
  `day_is` (a day type, an instant?, a person?), `is_workday` and
  `school_day` (an instant, a person?), `public_holiday` (an instant).

Types must fit, and units are checked: a temperature compares only with a
temperature (`20 °C` and `68 °F` compare correctly), a plain number only with
plain numbers, an option only with the options of what it is compared with.
A value with no reading gives no result, and a condition with no result is
false. An expression has at most 200 nodes, 16 deep.

## An example

```json
{
  "format": 1, "type": "rule", "id": "hall_light_at_sunset", "name": "Hall light at sunset",
  "enabled": false,
  "when": [{ "id": "sunset", "kind": "sun", "event": "sunset", "offset": "-PT15M" }],
  "if": { "fn": "anyone_home" },
  "then": [
    { "id": "on", "do": "command", "target": { "place": "p_hall", "kind": "light" },
      "capability": "level", "command": "set_level", "args": { "level": { "number": 60, "unit": "percent" } } },
    { "id": "wait", "do": "delay", "for": { "duration": "PT4H" } },
    { "id": "off", "do": "command", "target": { "place": "p_hall", "kind": "light" },
      "capability": "onoff", "command": "turn_off" }
  ]
}
```

## Drafts

`draft_automation` checks a document as the rule editor does and answers
every problem with its place (`/then/0/args/level`). A document that passes
is stored as a draft: switched off, marked with this connection and the line
on why. A person opens it in the app, tries it, and switches it on or deletes
it. Until then it does nothing: a drafted routine or scene runs only dry, and
only other drafts may use it. `change_draft` replaces a draft,
`withdraw_draft` deletes one, `list_drafts` lists them.
