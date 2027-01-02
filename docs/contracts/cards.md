# Cards someone made

A card someone made is one HTML file that draws what HomeSM gives it. A
person puts it on the home screen like any other card, chooses which of the
home's devices it is given, and sets what it lets them set. It comes from the
[marketplace](marketplace.md), or an administrator adds the file: to use a
card of their own, or to try one before sharing it.

What a card is, is checked against
[`card.schema.json`](../../contracts/schemas/card.schema.json); examples are
in [`contracts/examples/cards/`](../../contracts/examples/cards/). The routes
are in [the API](api.md#cards-people-made).

## Make one

1. In HomeSM, open Settings › Marketplace and press **Get a starter card**.
   It is a working card with a comment at every part.
2. Change it in any text editor. An AI assistant can write one from this page
   alone: give it this page's address and say what the card should show.
3. In the same place press **Add a card from a file** and choose it. On the
   home screen: Edit, Add a card, Made by others. Adding a changed file again
   puts it in place of the one before, and every screen that shows it draws
   the new one at once.
4. When it is good, press **Share** beside it. HomeSM checks it, opens the
   marketplace's form on GitHub filled in, and a robot does the rest.

Nothing is built and nothing installed: no Node, no compiler, no account but
GitHub's to share it.

## The file

One HTML page of at most 60 KiB, in UTF-8, named `<id>.card.html` when it is
shared. It holds its script, its styles and its pictures itself: nothing is
loaded.

It holds no other page: a file with the word `srcdoc` in it is refused, and
`document.write`, `eval`, a script given as an address (`javascript:`) and
workers do not work in a card. `innerHTML`, event handlers and scripts of its
own do.

It says what it is in a JSON document, which stands between these two, written
exactly so and once:

```html
<script type="application/json" id="card">
{
  "format": 1,
  "interface": 1,
  "id": "big_dial",
  "name": "Big dial",
  "summary": "One temperature on a large dial.",
  "sizes": ["wide", "large"],
  "devices": [{ "id": "value", "name": "What it shows", "capability": "temperature_measurement" }],
  "settings": [{ "id": "colour", "name": "Colour of the dial", "type": "colour", "default": "#1769b5" }]
}
</script>
```

| Member | What it is |
|---|---|
| `format` | 1 |
| `interface` | the version of the interface below that the card is written for: 1 |
| `id` | its name in files and addresses: at most 64 small letters, digits and `_`, a letter first. A card with the same id takes the place of the one before |
| `name`, `summary` | what a person reads: at most 60 and 200 characters on one line, in English and in Latin letters for a shared one |
| `sizes` | the sizes it is drawn at, one to four of `small`, `wide`, `large` and `full` (the whole width, as high as the card asks). It is added at the first |
| `devices` | what it is given, at most 8: each with an `id`, a `name` a person reads beside the choice, and the `capability` a device needs to be offered ([capabilities](capabilities.md)). `many`: several are chosen, at most 20. `optional`: the card works without one |
| `controls` | `true` when it sends commands to those devices. Without it, none is taken from the card. It is said before the card is installed |
| `settings` | what a person sets besides, at most 12: each with an `id`, a `name`, a `type` and a `default` |

A setting's `type` is `text` (at most 200 characters), `number` (with `min`
and `max` when they are given), `switch` (`true` or `false`), `choice` (one of
`choices`, 1 to 20, each with an `id` and a `name`) or `colour` (`#rrggbb` in
small letters).

The version of a shared card is the marketplace's: it counts one up with every
change that is shared.

## The interface

HomeSM puts an object `homesm` into the page before anything of the card's
runs.

```js
homesm.show((state) => {
  const room = state.devices.value;
  document.querySelector('#now').textContent = room?.values.temperature_measurement.temperature.text ?? '—';
});
```

| | |
|---|---|
| `homesm.show(draw)` | calls `draw(state)` with everything there is to draw: once it is there, and again whenever some of it changes, at most once for each picture the browser draws |
| `homesm.command(device, capability, command, args)` | sends a command to a device the card was given: `homesm.command(lamp, 'level', 'set_level', { level: 40 })`. Returns a promise: kept when the device did it, broken with an `Error` that says why not |
| `homesm.open(device)` | opens HomeSM's page of a device it was given |
| `homesm.height(pixels)` | how high the card needs to be at the size `full`: 60 to 1,200 |
| `homesm.interface` | 1 |

`device` is a device of the state, or its `id`.

**`state`**

| Member | What it is |
|---|---|
| `devices` | what was chosen, by the `id` in the document: a device, or `null` when none is chosen or it is gone; with `many` a list, which may be empty |
| `settings` | what is set, by `id`: the default until a person chooses |
| `size` | `small`, `wide`, `large` or `full` |
| `name` | the card's name on this screen: the person's own, else the document's |
| `language`, `direction` | the person's language (`en`, `pt-BR`) and `ltr` or `rtl`. They are also set on the page (`lang`, `dir`) |
| `dark` | whether the look is dark |
| `colours` | the look's colours, which are also set on the page as CSS variables (below) |

**A device**

| Member | What it is |
|---|---|
| `id` | names it in a command |
| `name`, `room` | as the home calls them; `room` is empty for a device in none |
| `kind` | what it is (`light`, `plug`, ...), or `null` |
| `answers` | whether it can be reached now |
| `values` | every value it has, by capability and value: `values.onoff.on`, `values.temperature_measurement.temperature` |

**A value**

| Member | What it is |
|---|---|
| `data` | the value as the capability catalogue defines it: a number in its unit there, true or false, a text; `null` when nothing is known |
| `text` | the same in words, in the person's language and units: "21.5 °C", "On"; `null` when nothing is known |
| `number`, `unit` | of a number: the same as the person reads it (70.7 and "°F"), to draw a scale with |
| `fresh` | whether it is current. An old one is still shown, and best drawn paler |
| `at` | when it was measured (ISO 8601), or `null` |

Use `text` wherever a value is written: it is right in every language and for
every unit.

**Colours.** The page's background is clear, so the card stands on HomeSM's
own tile. These variables follow the person's look, light or dark: `--text`,
`--text-2`, `--text-3`, `--surface`, `--surface-2`, `--surface-3`, `--bg`,
`--border`, `--border-strong`, `--accent`, `--accent-hover`, `--accent-soft`,
`--accent-text`, `--text-on-accent`, `--ok`, `--ok-soft`, `--warn`,
`--warn-soft`, `--danger`, `--danger-soft`, `--info`, `--info-soft`, `--on`,
`--on-soft`, `--on-text` (something that is on), `--chart-1` to `--chart-4`,
and `--font`.

**What stays.** What this page says of interface 1 stays as it is; more may be
added to it. A change that would break a card gets the next number, and cards
of the number before go on being shown.

## What holds a card

A card is a program from someone else that runs in the browser of everyone who
sees the screen, so the browser holds it, not a promise:

- **It has an origin of its own.** Its frame is sandboxed, and so is its page
  wherever its address is opened (`sandbox allow-scripts`). It reads no
  cookie, no storage and nothing of the page around it.
- **It reaches nothing.** The page is served with a policy that lets it load
  nothing and send nothing (`default-src 'none'`): no server, no other
  address of the home, no font and no picture from elsewhere. HomeSM's page
  lets the frame go to no other site. A call from browser to browser
  (WebRTC), which browsers do not hold to such a policy, is taken from the
  card before its script runs, and the browser's Trusted Types keep it from
  making itself a page that has it. A browser too old for Trusted Types
  lacks this last lock.
- **It is told what was chosen for it.** The devices a person chose, their
  names and rooms, and what is set. No other device, no person, no place of
  the home on a map.
- **It switches only what was chosen for it,** and only when its document says
  `controls`. A command goes with the rights of whoever touched it: a guest
  who may only look switches nothing. A lock, a door or an alarm asks the
  person first, in HomeSM's own words. More than 10 commands in ten seconds
  are refused.
- **It cannot stand in the way.** One that fails, or is not there any more,
  shows nothing; while the screen is arranged it says so.

What it can do is look like something it is not inside its own tile, or
switch the lamps it was given when nobody asked. The label says who made it.

| Limit | Value |
|---|---|
| The file | 60 KiB |
| Cards an installation keeps, its own and the marketplace's | 100 |
| Devices it is given | 8 kinds, 20 of a kind |
| Settings | 12; a text 200 characters |
| Commands | 10 in ten seconds; an answer after at most 15 seconds |
| Its height at the whole width | 60 to 1,200 pixels |
