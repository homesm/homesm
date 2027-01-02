# Shared pages

A page someone made for their home screen, as others put it on theirs. It
carries its cards, and no thing of the home it was made in: where a card
names a device, a room, a routine or a scene, a shared page has a **blank**
with a name, and whoever adds the page chooses what goes there.

What a shared page is, is checked against
[`page.schema.json`](../../contracts/schemas/page.schema.json); examples are
in [`contracts/examples/pages/`](../../contracts/examples/pages/). The cards
are those of [the home screen](api.md#the-home-screen).

## Share one

1. On the home screen, an administrator presses **Edit**, opens the page and
   presses **Share this page…**.
2. HomeSM lists the devices, rooms, routines and scenes its cards name. Each
   gets a name that others read beside the choice, such as "The garden's
   lights". It also says what is left out, and why.
3. HomeSM checks the page, opens the marketplace's form on GitHub filled in,
   and a robot does the rest
   ([Sharing from the app](marketplace.md#sharing-from-the-app)).

Sharing a page again under the same name makes the next version of it.

## Use one

1. An administrator installs the page from the
   [marketplace](marketplace.md). The question before it says what it asks
   for, which web pages it shows and which cards made by others it needs.
2. They are asked at once whether to add it to their own screen. Anyone who may
   edit their screen finds it under **Edit**, **Pages made by others…**. They
   choose a device, a room, a routine or a scene for
   each blank. One that is left out takes the cards that need it with it; a
   card made by others stays while one of its devices is chosen.
3. The page is then theirs, like one they made: they change it, and no later
   version of the item and no removal of it touches it.

A device is offered for a blank when one of its parts has what every card
that uses the blank needs: a player for a media card, a temperature for a graph
of one. A card of type `device` takes any device, and shows of the values it
names those the device has. Devices of the blank's kind come first. When one
alone is of that kind, or one alone fits, it is chosen already.

## The file

A JSON document of at most 60 KiB, named `<id>.page.json` when it is shared:

```json
{
  "format": 1,
  "type": "page",
  "id": "garden",
  "name": "Garden",
  "summary": "The garden's lights, and how warm it is outside.",
  "icon": "droplet",
  "blanks": [
    { "id": "lights", "type": "device", "name": "The garden's lights", "kind": "light" },
    { "id": "outside", "type": "device", "name": "A thermometer outside", "kind": "climate_sensor" }
  ],
  "cards": [
    { "type": "device", "size": "wide", "device": { "blank": "lights" } },
    {
      "type": "graph",
      "device": { "blank": "outside" },
      "options": { "capability": "temperature_measurement", "value": "temperature" }
    }
  ]
}
```

| Member | What it is |
|---|---|
| `format`, `type` | 1, `page` |
| `id` | its name in files and addresses: at most 64 small letters, digits and `_`, a letter first |
| `name`, `summary` | what a person reads: at most 60 and 200 characters on one line, in English and in Latin letters |
| `icon` | an icon of the app's, drawn on the page's tab |
| `blanks` | what whoever adds the page chooses, at most 100: each with an `id`, a `type`, a `name` of at most 60 characters a person reads beside the choice and, for a device, the `kind` it was. Each is used by a card |
| `cards` | its cards in order, 1 to 100 |

| A blank's `type` | What is chosen |
|---|---|
| `device` | a device, or one part of it |
| `place` | the home, a floor or a room |
| `routine`, `scene` | a routine or a scene of the home |

**A card** is written as on the home screen
([the card types](api.md#the-home-screen)), but for this:

- `{ "blank": "<id>" }` stands wherever a card names a thing of a home: its
  `device` and `place`, the `routine` or `scene` of a button, a tap or a
  hold, the device of a value compared in `when`, each device of a graph's
  further values and each device a card someone made is given. A blank of a
  device stands for the device and its part: no `part` is written.
- It has no `id`: it gets one where it is added.
- A room card and a group card name their place, since a page is in none.

What a page does not carry, and the app leaves out when it is shared:

| Left out | Why |
|---|---|
| A chat card | a conversation of the home |
| A picture card, and the picture behind the page | the photo stays in the home |
| A card of the home's own, added from a file | others do not have it. Shared first, and installed from the marketplace, it can be on a shared page |
| A web page with an address that is not `https`, or of the home's own network | others cannot open it |
| When a card shows, if that names a person or a group | people of the home |
| A tap or a hold that opens another page | that page is not shared with this one |
| A device's value of another part than the card's; an agenda's calendars; a floor plan's floor | things of the home. The card stays, and shows what it shows without them |
| When the page itself shows | whoever adds it says so |

## What holds a page

A page is data: it runs nothing, and nothing of it is taken as the home's
before a person chose it. What its cards show and switch goes with the rights
of whoever looks, like every other card. Two kinds of card reach further, and
both are said before the page is installed: a web page, whose address anyone
can read, is loaded from its site by the browser; and a card someone made is
only named, by its item, and shows nothing until an administrator installed
that item too, with a question of its own
([what holds a card](cards.md#what-holds-a-card)).

| Limit | Value |
|---|---|
| The file | 60 KiB |
| Pages an installation keeps | 100 |
| Cards, and blanks | 100 each |
