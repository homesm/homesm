# The web UI

How the web UI in `ui/` is built: its parts, how it gets its data, how it
says things, the rule editor, and how it is checked. How it fits the system
is in [architecture.md, "The web UI"](../architecture.md#2-the-web-ui); every
request it makes is in [`contracts/api/openapi.yaml`](../../contracts/api/openapi.yaml).

## What every page must be

It is for households, not hobbyists: people who have never used a smart-home
system and will not read a manual, mostly on a phone, often with one hand.

- **Plain words.** No ids, no protocol names, no "entities", no YAML. A
  device is called what the person called it; a state is said as a person
  would say it ("open", "on, 60 %", "no answer").
- **Live.** What is shown is current, and changes as the home changes, with
  no reload. A command shows that it was sent, then whether the device
  followed: confirmed, sent without confirmation, failed, no answer.
- **Honest about trust.** A value that is old, unknown or from a device that
  cannot be reached looks different, and says since when.
- **Fast on a small board.** The first load is within its
  [budget](#budgets-and-checks); what is used rarely is loaded when it is
  opened. No icon font, no UI framework beyond Preact, nothing from the
  internet.
- **Accessible.** WCAG 2.2 AA: contrast, focus, screen readers, keyboard on a
  desktop, targets large enough for a thumb. Light and dark. Tapping always
  works; dragging is never the only way.
- **One control per capability,** the same everywhere: a lamp's tile is the
  same whether it is Zigbee, WLED or Matter.

## Stack

Preact, TypeScript (strict), Vite, `@preact/signals` for state and
`wouter-preact` for page addresses, Leaflet for maps, loaded only by a page
that shows one ([dependencies](dependencies.md)). Plain CSS with design
tokens; no other package reaches the browser. Icons are inline SVG
paths of our own (`src/kit/icons.tsx`), dialogs are the native `<dialog>`,
graphs are SVG drawn by our own code, formats come from `Intl`. Nothing is
loaded from the internet: no fonts, no CDN, no remote language files. The
built page carries a strict content security policy (`ui/scripts/csp.ts`,
written into `index.html` by `vite.config.ts`): everything from the page's own
origin, images also from `data:` and `blob:`, no plugins.

**The content security policy's requirement.** `connect-src 'self'` and
`frame-src 'self'` are a requirement, not a default: the Android app loads
the page through its link's proxy on the phone's loopback address
([app's link](../contracts/app-link.md#the-page-on-the-phone)), and these two
keep the page from connecting to or framing any other port or address there,
where the WebView would send the same host's cookies, the app's among them.
`tests/csp.test.mjs` fails if either is loosened, if `default-src` is not
`'self'`, if any directive takes a wildcard or a whole scheme (images aside),
or if the build stops writing the policy. A web page on a card and a card
someone made keep within it: both stand in a frame of the page's own origin
([below](#web-pages-on-a-card)).

## Files

| Path | Holds |
|---|---|
| `src/main.tsx` | reads the first load's texts in the person's language before the first paint, then renders; meanwhile what the start needs is asked for ([The start](#data)) |
| `src/app.tsx` | the shell: first run, sign-in, navigation (sidebar on a desktop, folded to icons or open, bottom bar on a phone, each without what the person's menu leaves out), routes (each one also in the core's list `web::PAGES`, since the core answers `404` at every other path; a test of the core compares the two), banners (a demo, safe mode, a program of the administrator's own attached, reconnecting), the restart after a restore. The mark of an attached program (`System.developer_mode`, `shell/DeveloperMark.tsx`) cannot be closed and is also drawn on the pages outside the shell: a wall panel, the page that asks about an AI assistant, which reads `System` again when a person signs in there (`readSystem` in `state/system.ts`), and the page right after the first run (`shell/WhatNext.tsx`). Such a module is drawn as [a program of the administrator's own](#a-program-of-the-administrators-own). In a demo (`System.demo`) its banner stays in view and says that this is a demo, that nothing changed is kept, and the version and build; when the core refuses a request with `not_in_demo` (`whenDemoRefuses` in `client.ts`), the banner says for five seconds that this is turned off, whatever the page itself shows, so every control stays where it is and answers |
| `src/state/menu.ts` | the person's menu from `GET /menu` and the topic `menu`: the kind of this screen by the browser's width and the menu it shows, the person's order, what the main menu and Settings leave out, folding, the main menu's items for Settings › Menu, and the person's two choices kept with it, "More options" in the home screen's editor (`moreOptions`) and "Show technical details" (`technical`) |
| `src/api/` | `client.ts` (every request, with the session cookie and `X-Requested-With`; the error shape becomes `ApiError`), `events.ts` (the one WebSocket), `types.ts` (names for the generated types), `schema.d.ts` (generated, `npm run gen:api`) |
| `src/state/` | `live.ts` (the live store), `commands.ts` (the one command path), `system.ts` (system, session, catalogue, people, rights), `presence.ts` (who is home: the household from the topic `presence`, setting one's own presence, avatars' initials and colours), `notifications.ts`, `toasts.ts`, `prefs.ts`, `errors.ts` |
| `src/text/` | `t.ts` (translation, reading the texts), `en.ts` (English, the source of the keys), `locales/*.json` (other languages), `format.ts` (every displayed value), `names.ts` (names of capabilities, values, commands, kinds) |
| `src/kit/` | buttons, fields, switches, sliders, pills, cards, rows, dialogs, avatars (`avatar.tsx`), the lazy page loader, icons, pressing and holding to drag (`press.ts`: the home screen's editor and the Calendar tab drag on it), the width of a line of words estimated from its letters and words wrapped to a width (`textWidth.ts`: a chart's ticks, the flow picture's labels), a file of rows made in the page for "Save as CSV" (`csv.ts`, a chunk loaded when a file is first asked for), a row that shows what fits with the rest behind "More" (`fit.tsx`, [Look](#look)) and its menu (`menu.tsx`, a chunk loaded when "More" is first needed) |
| `src/controls/` | one control per capability: lights, switches and choices (`controls.tsx`); blinds, thermostats, locks, fans, valves, sirens, alarm panels, media, volume, vacuums, numbers and timers (`more.tsx`); the words for every value and the air quality levels (`values.tsx`); a TV's remote (`remote.tsx`), the radio station picker (`radio.tsx`) and a wake-up alarm's words and buttons (`wake.tsx`, for its tile and its device page), each a chunk of its own |
| `src/home/` | the home model derived from places and devices (`model.ts`), the home screen and a room, tiles, what a device's card shows of its values (`shows.ts`), what a tile says of its device (`says.ts`), when a card is shown (`when.ts`), the status lines and badges (`Status.tsx`), the home's mode (`Mode.tsx`) and who is home at the top (`People.tsx`), hunches (`Hunches.tsx`, a chunk), the control sheet, new devices, the home's live feeds, the person's arrangement (`screen.ts`), its cards (`cards.ts`, `Card.tsx`), favourites and pages (`Arrange.tsx`); the card types beyond a device's tile (`cards/`, a chunk), a value's graph (`ValueSheet.tsx`, a chunk loaded with the first tap on a value), the devices a status item counts (`DevicesSheet.tsx`, likewise) and editing (`edit/`, a chunk loaded with "Edit") |
| `src/people/` | the people's screens, each a chunk of its own: the sheet "Who is home" (`WhoSheet.tsx`), the People page (`PeoplePage.tsx`), a person's page (`PersonPage.tsx`) with what they are in the Kids view (`KidsCard.tsx`), their calendar on other devices (`CalendarApps.tsx`), a group's page (`GroupPage.tsx`), Settings › People (`PeopleSettings.tsx`), adding a person, making a group (at the top or inside another) and changing a name, a colour, a sign-in or a password (`dialogs.tsx`), the groups from the topic `groups` with their names, rights in words and where each sits among the others (`groups.ts`), the groups as a tree, their paths and a person's groups as a tree of boxes (`GroupTree.tsx`), what they say about presence (`words.tsx`), and the map (People › Map, `MapPage.tsx` with `map/PeopleMap.tsx`), a place's sheet (`ZoneSheet.tsx`), a person's place on the map (`MapCard.tsx`) and the zones and the topic `map` (`whereabouts.ts`); a browser's own place is sent by `state/own-location.ts`, loaded only for a person who lets their phone say where they are |
| `src/shell/` | first run (`FirstRun.tsx`, a chunk loaded when a home without a person is opened), "what next", sign-in, the choice of a language before either (`LanguagePicker.tsx`), toasts, the wall panel (`Panel.tsx`, a chunk loaded only in that mode, with the Energy page's drift against burn-in, `drift.ts`), the home switcher of Multihome (`HomeBar.tsx`), the phone's bar by the person's order or their rights (`bar.ts`) |
| `src/pages/` | device, rooms and floors, the channels a person's notifications also go to (`channels.tsx`), devices (`DevicesList.tsx`), the lists by kind and a list's page (`Lists.tsx`), networks by kind in Settings › Networks, a kind's networks and a network's page (`Networks.tsx`), how this machine connects (`Connections.tsx`), "Add a device" (`add/`: the ways of connecting and what modules say of them in `connect.ts`, the pages of each way in `AddDevice.tsx`, a pairing window in `Pairing.tsx`, devices that arrived in `Arrivals.tsx`), set-up conversations (`SetupFlow.tsx`; above every form step of the Commands module, HomeSM's own notice `commands.runs_as` says that its programs run as HomeSM's own user, which can read and change HomeSM's data folder), the technical page of modules (`Modules.tsx`), helpers (`helpers.tsx`), automation lists, notifications (with the channels outside HomeSM they also go to), settings, energy (the Energy page's shell `Energy.tsx`, a device's energy card `EnergyCard.tsx`, what they share in `energyParts.ts`, the Overview's Always on card `energy/AlwaysOn.tsx`, the week or month in words `energy/Digest.tsx`, the power-down hour `energy/PowerDown.tsx`, its alerts card `energy/Alerts.tsx` with "Make it a rule" in `energy/rules.ts`, and the Rooms tab `energy/Rooms.tsx`, each plugged into `src/energy/slots.tsx`; Settings › Energy in `settings/EnergySetup.tsx` with `settings/energySetup/`), the charts ([Charts](#charts): `Chart.tsx`, what they share in `chartKit.ts`) |
| `src/energy/` | the energy views of their own: the Energy page's registry of tabs and Overview cards (`slots.tsx`), its periods (`periods.ts`), the comparison's words under the totals (`compare.tsx`, a chunk of its own) and the compared period's name (`than.ts`, shared with Electricity), its Overview cards (`overview.tsx`, with the ranked list's two orders in `rank.ts` and its switch in `RankOrder.tsx`; where the energy went, `where.tsx`; what it cost, `costs.tsx` with `costs.css`, the statistics flags' sentences it shares with the bill check in `flags.ts`, and the bill check, `bills/BillSheet.tsx` with `bills.css`, a chunk of its own opened from it and from Settings › Energy; the questions card, `QuestionsCard.tsx`; tonight's plan, `plan/PlanCard.tsx`, with the home card's plan line, `plan/PlanLine.tsx`, and the words they share, `plan/words.ts`; each a chunk of its own through `quiet.tsx`), its Electricity tab (`Electricity.tsx`, with `electricity.css` and the day's power profile, `profile.tsx`; the correction sheet, `fixes/FixSheet.tsx` with `fixes.css`, and the corrected hours' words, `fixes/hours.ts`, each a chunk of its own, sharing a fix's words and the fixes' read in `fixes/words.ts`), its Gas and Water tabs (`Gas.tsx`, `Water.tsx`, with what they share in `media.tsx` and `media.css`) and Now tab (`Now.tsx`), each a chunk of its own, the power now's state (`live.tsx`, a chunk shared by Now, Water and the home's energy card), with its styles (`energy.css`) ([Energy](#energy)); the flow picture (`Flow.tsx`, [The flow picture](#the-flow-picture)), drawn from the data a page gives it: the Overview, Now and the home's energy card show it; the power hunt (`hunt/Hunt.tsx`, `hunt/hunt.css`, a chunk of its own opened from the Kids view, at most 20,000 B with its texts) and its parents' card on the Overview (`hunt/HuntCard.tsx`, a chunk of its own); the power-down hour's line beside the hunt in the Kids view (`PowerDownLine.tsx`, a chunk of its own with its texts) |
| `src/lists/` | the lists' part of the API with merging items by their position and the Undo that confirms a tick or a removal (`api.ts`), a list's items on its page and its device's (`ListPanel.tsx`, with `lists.css`), adding a list and a list's settings (`dialogs.tsx`, a chunk of their own); `shop/`, a chunk of its own: the shopping view (`ShopView.tsx`), the add field every list can use (`AddField.tsx`), reading what is typed and the starter words (`read.ts`, `words/<language>.ts`, each its own chunk), the sections' icons (`icons.tsx`), the sheets of sections and of "I'm going shopping" (`sheets.tsx`, loaded when opened), with `shop.css`; `todo/`: the view of a to-do list and a list of chores (`TodoView.tsx`, a chunk loaded with the first such list) and an item's sheet there (`ItemSheet.tsx`), Today and Mine (`Today.tsx`, with the topic `lists` in `store.ts`), the people of an item, "Who did it?" and the celebration (`who.tsx`), due dates in words, repeats in sentences and the day's sums (`words.ts`), with `todo.css`; `out/`: import and export (`Files.tsx`, a chunk loaded when the list's settings or its sheet open, with `out.css`; `api.ts`) |
| `src/calendar/` | [the Calendar tab](#the-calendar-tab): the calendars' part of the API: what the views read (`api.ts`), one event and every change (`edit.ts`) and a child's wishes (`wishes.ts`), each of the two loaded with what uses it, never with the tab; the calendars, the person's view kept on the hub, a range's items and the topic `calendar` (`store.ts`), what a press on a person or a calendar makes of what shows (`choice.ts`, loaded when the row's people are first pointed at), days and times in the home's zone or the device's (`time.ts`), how an item is said and marked, both times of another zone and until when it lasts (`parts.tsx`, `items.css`), the clashes among the items shown (`clash.ts`), the tab and one calendar's page (`CalendarTab.tsx`, a chunk of its own: with the calendar's modules it imports and their styles, all the calendar's code the tab loads when opened, at most 60 KB), Upcoming and the time grid with its bars of several days (`views.tsx`), the Day view's week strip (`strip.tsx`, a chunk loaded with the Day view), the month (`month.tsx`, a chunk loaded with the Month view), an event's place: the Where field, the small map, Open in maps and Find on the map (`where.tsx`, `where.css`), finding a time zone by its city (`tz.tsx`), how a reminder is said (`remind.ts`), each loaded with the sheet or the settings, the weather at an event's place, shared by the sheet, the agenda card and the Kids view and loaded with them, never with the tab (`forecast.tsx`), the questions a change asks and saving where an event lives, a dragged event's new time too (`ask.tsx`), what the typed field read, the event it makes and saving it with Undo (`add.tsx`, a chunk loaded when the field is first focused), what a new or changed time clashes with, read for its people, and the occurrences of its repeat (`clash-read.ts`, loaded with the sheet and the typed field), an event's sheet and its repeat editor (`Sheet.tsx`, `Repeat.tsx`, a chunk loaded when first opened), what the tab shows rarely or only when asked: adding a calendar, More views, what a synced calendar needs, when synced calendars were read with Sync now, the chip of times where the person is, the pages with no calendar or one no longer there, what stands in place of the typed field for a person who may add to no calendar, a child's wish made an event (`more.tsx`, likewise), the panel "What to show" with saving and managing the person's views of it (`show.tsx`, `show.css`, likewise), the lists an event links (`links.tsx`, loaded with the first sheet that shows them), the Kids view (`kids.tsx`, `kids.css`, a chunk of its own: with the emoji words it loads as it opens and its styles at most 80 KB), Settings › Calendar and a calendar's own settings (`Settings.tsx`), a wall panel's family board (`Board.tsx`, a chunk of its own); the agenda card is `home/cards/agenda.tsx` with `agenda.css`; an emoji from a text's words is `src/emoji/words.ts` (a chunk loaded when first used, with the words of the languages read, `src/emoji/words/<tag>.ts`), and a list's events on its page `lists/events.tsx` |
| `src/chat/` | Chat's pages, a part of their own ([Chat](#chat)): the Chat page with the row Home (`HomeRow.tsx`) and search (`Search.tsx`, loaded when its field is first used), a conversation (`Conversation.tsx`, its messages `Message.tsx`, the writing field `Writer.tsx`, pictures `Picture.tsx` with the view of one whole `PictureView.tsx`, loaded when a picture is first opened, `Attach.tsx`, `remake.ts`, the home's own things a message links `Links.tsx`, a device's card `DeviceCard.tsx`, an event's `EventCard.tsx` and that of a routine, a scene or an automation `DocumentCard.tsx`, the sheet of "+" `AddLink.tsx` with the events to choose from `events.ts`, each loaded when first needed, a message's menu `Actions.tsx` with "Add to a list" `AddToList.tsx`, loaded when first opened), saving a ZIP file (`Saving.ts`, loaded when first asked for), "Who reads this" (`Who.tsx`), New conversation (`New.tsx`), each loaded when first opened, with the faces both choose from (`Faces.tsx`), the Chat card and a wall panel's writing (`Card.tsx`); its copy of each conversation (`store.ts`, `sync.ts`), what waits on the device (`queue.ts`) and its routes (`api.ts`). Settings › Chat and a person's chat settings are `pages/settings/Chat.tsx`, loaded with Settings; chat's rights are `people/chat-rights.tsx`; chat in the rule editor is `editor/chat.ts` and `editor/chat-steps.ts`. The first load carries only the menu's badge from the topic `chat_count` and the door to chat's part (`state/chat.ts`) |
| `src/demo/` | what only a demo shows ([A demo](#a-demo)), each a chunk loaded there alone: its banner and door (`start.tsx`, `door.ts`, `kept.ts`), the tour (`Tour.tsx`, `stops.ts`, `seen.ts`, `clear.ts`), the story's words in another language (`words.ts`), what follows the visitor's city and country (`place.ts`, `there.ts`, `money.ts`, `file.ts`), chat's writing field (`ChatField.tsx`) and what stands on a page a demo has nothing for (`InYourHome.tsx`) |
| `src/editor/` | the rule editor (its own chunk), its calendar pieces (`calendar.tsx`, a chunk loaded when a rule first shows a calendar trigger or an event step) and run stories (`Runs.tsx`, a chunk loaded with the first story shown or the runs page) |
| `src/describe/` | the description editor (its own chunk): the list and the page (`DescriptionsPage.tsx`), the form (`form.tsx`), the text view's YAML reader and writer (`yaml.ts`), the check as one types (`check.ts`), the described-devices module's `describe` conversation (`flow.ts`) |
| `src/styles/` | tokens, base, kit, shell, home; `pages.css` for the pages loaded later |
| `scripts/` | `texts.ts` (the build's split of the texts), `size-report.mjs` (budgets), `check-locale.mjs` (languages), `fit.mjs` (words that do not fit), `pack.mjs` (the built UI as a package holds it) |

The first load carries the shell, sign-in and the home screen
with a device's card, with their texts. Every other page is loaded when
first opened (`kit/lazy.tsx`), and so are the rule editor, the other cards,
editing the home screen and the sheets that are not shown at once (a TV's
remote); each reads its own texts as it loads. One that fails to load says
so: a page with Load again, a part of a page (a card, a sheet, the editor's
parts) with Try again, which asks for it once more.

## Data

**The start.** As the page opens, while its texts are read, it asks the hub
for everything the start needs side by side (`askAhead` in `app.tsx`):
`System`, the session, the catalogue and the menu. Once the session is
there the event connection opens, and the home shows when the catalogue and
the menu are there too: over Remote Link each round trip saved is a wait
less. An answer the start has no use for is dropped without a word: with no
home yet the first run shows, with nobody signed in the sign-in page, for a
person refused now the sign-in page with why, and a hub that does not answer
is asked for all of it anew. A home shown in place of this one (a linked
home, another of the installation) asks nothing ahead: this home's own
session comes first, since it may no longer be theirs to open.
`tests/start.test.mjs` and `tests/start-away.test.mjs` start each of them,
a wall panel and a demo too.

**One event connection.** `api/events.ts` keeps `/ws/v1/events` open: a ping
every 110 s, under the core's 120 s of silence before it pings and Remote
Link's 300 s before it closes a visitor's connection, a closed connection
opened again after 1, 2, 4 … 15 s. The store
in `state/live.ts` subscribes per topic: a page names the topics it shows
(`useTopics('devices', 'values:d_x')`); the first user subscribes, later ones
share, and the topic is left 10 s after the last user leaves. `state` replaces
a resource, `changed` updates it, `reload` subscribes everything again, and a
`reload` that names a topic (chat's `chats`, `chat_count` or `chat:<cv>`)
subscribes that topic alone again; a topic the page itself loads anew while
the core still holds it (a conversation of another epoch) is left (`unsub`)
and subscribed again, since the core passes over a subscription to a topic
it holds. A tab hidden for a minute leaves its value topics and takes
the current state again when shown. A page in panel mode opens the
connection as the wall panel it is, `?panel=pn_…`, or `?panel=` with no id
where the hub does not know the panel, and opens it anew at once when panel
mode is turned on or off.

**One signal per value.** Readings are kept as a signal per
device/part/capability/value, so a change re-renders only what shows that
value. A summary of many values (a place's status line, a room's card) reads
them in a component of its own, never in the section or page around it: a
component that reads a value is drawn again with all it holds. What such a
summary counts is looked up once for its list of devices (`scan` in
`home/Status.tsx`), and the alerts read only the values that can be an alert,
not every reading that arrives. A device that
changes makes the lists of cards anew, and `Cells` (`home/Card.tsx`) gives a
card that came out as it was the very object it had, so its cell is left
alone. `tests/redraws.test.mjs`
counts what is drawn again on the home screen. A room's section off the
screen is neither laid out nor painted (`content-visibility` on
`.room.is-lazy`, `styles/home.css`), but found by the page's search, the Tab
key and a screen reader; while editing every one is drawn. A text or a list
counted from now ("3 minutes ago", what is still to come today) takes the
time from `timeNow` (`text/format.ts`, as `relative` and `when` do), which
draws it again every half minute: no other change does. The home subscribes to `values:all` for an administrator, otherwise to
the home's place, otherwise room by room.

**If the connection does not open,** the store reads devices, places, modules
and every device's values once over HTTP, those on the screen first, so the
home still shows; nothing is polled. A home that is shown already waits 4 s
for the connection first, and the first state the connection brings ends the
reading: what it brings is newer. Of the operations that ended the store keeps
the last 500, and all that go on.

**The command path** (`state/commands.ts`): a command shows its effect at once
(an optimistic value), is sent, and is settled by the device: a reading that
agrees ends the optimistic value; the operation's end (on the event
connection, or asked once after 12 s) gives the outcome. Each part keeps a
small mark of its last outcome for a few seconds: sending, done, sent without
confirmation, failed, no answer. A failure is said once, with the device's
name. The optimistic values and the outcomes are a signal each, as the
readings are, so a command redraws the tile it acts on and what counts it.

**What could not be read is not empty.** A setting whose read failed is said
to be unread, with why and Try again (`Unread` in `kit/unread.tsx`), and
nothing on the page can change it until it is read: shown as empty, the
next change would save that emptiness over what the hub keeps (a person's
channels and chat commands, a to-do item's note and steps). `useRead` there
reads something for a person, a country or whatever else the page names, and
passes over an answer to what was asked before (`tests/unread.test.mjs`).

**Undo after a change.** An answer that made a change which can be undone
names it in `X-Change` (`api/client.ts`); `state/undo.ts` puts "Undo" on
the page's own confirming toast, or on a toast of its own when the page shows
none, for eight seconds, one at a time. Undoing answers with the undo's own
change, so the toast that says "Undone" offers to undo that. Settings ›
History (`pages/settings/Changes.tsx`) lists the record of changes in pages
of 50, with who made each one, and undoes one after asking; undoing an
addition says that it removes what was added.

**The marketplace** (`pages/settings/Marketplace.tsx`, a chunk of its own,
loaded when Settings › Marketplace or an item's page is first opened, with
its texts). The page reads `GET /marketplace` and nothing from the internet:
the core fetches the catalogue ([API](../contracts/api.md#the-marketplace)).
The section lists the items with a choice by kind and of what is installed
and a search over their names and summaries (filled from `?q=` when "Add a
device" hands a search on). "All" leaves out the holidays that are not
installed, one item for each of some 250 countries: they are under
"Holidays", and a search under "All" finds them too. The section says when the list was last fetched, and says in
words why there is no list (the catalogue's host not reached, a host that
answered without a list, a list refused; [a demo](#a-demo) without one says
what the page is for) and that a list from another address than HomeSM's own
shows nothing as Official; "Read again" asks the core to fetch it now. Under
it stand "Add from link", where the machine runs apps, "Share your app", the
address the core gives (`share_app_address`), and "Cards of your own"
(`settings/OwnCards.tsx`): a starter card to download, "Add a card from a
file", and the cards added so, each with Share and Remove
([cards](../contracts/cards.md#make-one)). An item's page is
`/settings/marketplace/<publisher>/<name>`: an id's dot would make the
address look like a file's.

An item's label (`ItemLabel`) is an element of its own, made of HomeSM's
words in the person's language. It stands before every text an author
wrote: in the list above the item's name, on the item's page before its
name (the page's own title is "Marketplace", not the item's name), and in
the install and update questions, whose titles hold no name either. The one
thing in a label that is not HomeSM's is the author's name of a community
item, which the core allowed for a label, or the repository of an app from
a link ("Not listed · from github.com/octo-cat/desk-plug · checked by
nobody"); it stands in a `bdi` element of its own. An official item's page adds "Tested with: …" when the catalogue
says it. What is installed is shown as what it was: when the label an item
was installed under (`installed.label`, with its host or its author) is not
the one the list gives the item now, the list marks it "Installed under
another label" and the item's page draws that label beside the words that
say so. The description editor draws the installed label too.

Install and Update open one question (`InstallDialog`). Before the first
community item it shows a short notice once: once in this browser
(`localStorage`), and not in a home that has such an item already. Then it
asks the core what the version contacts (`POST …/preview`) and shows it in
plain sentences, one per line of a description's `reach`; a recipe says
that it contacts nothing by itself; a card says which devices it asks for,
whether it can switch them, and that it sees nothing else of the home and
sends nothing anywhere. For a version that changes what the
item contacts, the question shows what the installed version contacts
beside it, with a warning, and the install carries `confirm_reach`. A
description that takes the place of one built into HomeSM, and one that
devices use already, says so under what it contacts, with how many devices
then run with it. "This item contacts" stands only above those lines: a
refusal of the look or of the install stands alone: after "Nothing was
installed" the question says neither what installing does nor which version it replaces, and Install cannot be pressed
again for an item refused. The install carries the `sha256` the look answered, so
that the file installed is the file shown; an update goes the same way.
When the core answers that the list moved (`catalogue_changed`,
`item_changed`), the page reads the list again and says to open the item
again. The
button stays off until the core has answered. Remove asks too. An installed
version that the catalogue withdrew shows a warning with the reason and the
version to go to. An item of a kind the app cannot use is not offered. The
page's own words for the marketplace's errors are `market.error.*`; when
the home's own check refused a description of the item (`Error.refusal`),
a shorter general line says that HomeSM's own check did not accept a
description in it, that nothing was installed and that its author can
change it, and the sentence Share shows for its code follows on a line of
its own, with the item's file ("In plug.device.yaml: The address is put
together from a setting and other text. …"); a value the rule of how a
value is written refuses is said in the rule's sentence with its field and
line, as the editor says it ("In counter.device.yaml, line 4: model: a text
belongs here: put the value in quotes."). With technical details on it also shows the
catalogue's address, the time it says it was made, the core's own message
and the files an item installed. A reach line says what is used: "The host
https://api.example.com. Nothing you enter is sent there." for a host a
description writes out, "A key you enter (API key) is sent only to the
address you enter, in the header X-Api-Key." for a key in a header, "Looks
on your network for devices that announce themselves as
_example-plug._tcp." for what a description looks for, followed, when the
line carries one, by its `detail` as code (the name's pattern and the TXT
entries as the author wrote them). Every line ends with a full stop, and a
long host, service type or pattern breaks anywhere rather than run past
the dialog.

**Apps** (items of the kind `module`, [apps](../contracts/apps.md)) are
listed, installed, updated and removed on the same pages, with these
differences:

- **The question** says in one warning that it is a program from someone
  else that HomeSM did not make or test, or that nobody checked for one
  from a link, that it can do on this machine whatever HomeSM itself can, and
  to install it only when its maker is trusted. An Official one carries no
  warning. The notice shown once before the first community item does not come
  up for an app, since its own warning stands in every question.
- **"Add from link"** (`LinkDialog`) takes the address of a GitHub
  repository, shows the app in the same question and installs it with
  `POST /marketplace/link/install`. An address of an app in the list, and
  one whose newest version is installed, opens the item's page. What is
  wrong with an address is said under its field.
- **"Check for a new version"** stands on the page of an app from a link:
  the same look, then the question, or "You have the newest version."
- **What went wrong is one plain sentence** on the item's page, with the
  catalogue's reason under it: blocked, withdrawn and stopped, a new owner
  of its repository; and why an app cannot be installed (this machine,
  its versions). The errors of an app have words of their
  own (`market.app_error.*`) before the general ones.
- **On the Modules page** an app's row begins with its label
  (`Module.app`, drawn by `OwnProgram`), stands before HomeSM's own
  modules, and leads to its page in the marketplace. A stopped one shows
  "Stopped" and why, and its switch cannot be turned on. In a sentence it
  is named »App “Desk plug”« (`moduleName`).
- **"Add a device"** draws the label before an app's brands and before
  what it found, and never turns an app on: that is done at its switch.

Its page links to its author, its repository, its source when that is
another address, and where a problem is reported, as every item's page
does (`rel="noopener noreferrer"`, in a new tab).

"Add a device" lists the maker and model of the home's own descriptions
and of every installed description among the brands, since the core adds
them to the module's. One of the home's own carries the label "Yours"
(`describe.own_one`, from `own_brands`); an installed one is an author's text, so the label of the
item it came with is drawn before it (`market_brands`), as the label of a
program of one's own is: HomeSM's label before any text an author wrote. Choosing either
opens the form of that description, not the module's whole list. Its brand
list offers the Marketplace to administrators, with what was typed into
the brand search.

**Rights** decide what is offered: `may('control', {place, device})` hides
controls a person cannot use; the core checks again.

**Signing in and a person's rights.** The sign-in page asks for the second
step's code when the core answers `second_step_needed`, and takes a
recovery code instead on request. When the core refuses the person
(`outside_hours`, `home_network_only`), on a request, on the event
connection (`refused`) or when the page loads, the shell goes back to the
sign-in page and says why and when the hours open again; the session is
kept for then. When another person signs in than the one the page showed,
there or to leave a wall panel, the page loads again (`anotherPerson` in
`app.tsx`): the screen, the menu and the lists it keeps in memory are the
other's, and a change would save them over the new person's own
(`tests/sign-out.test.mjs`). What a page offers goes by the right the core
would find (`levelAt` in `state/system.ts`, `tests/rights.test.mjs`):
`may('control')` asks for the right for the home alone, `may('control', { device })`
and `{ place }` for the widest along the places around it, and `mayRun()` for
the widest anywhere (`state/run-right.ts`), which running or stopping a rule, routine or scene by
hand needs. It decides only what is offered: what is allowed stays the core's
decision, which judges a calendar, a wake-up alarm, a person's own phone and
the home's Energy device more finely (`right_of` in
`crates/homesm-core/src/model.rs`). A person's page edits rights with `pages/settings/Rights.tsx`
(the whole home, rooms, single devices found by name, locks, the hours with
the week editor of `pages/week.tsx`, which the schedule helper shares, and
the home network only), and a group's page a group's with the same editor,
whose hours are weekly only; Settings › Signing in is the person's own second
step (`pages/settings/TwoStep.tsx`: the password, the QR code of the
`otpauth://` address drawn by the core, the first code, the recovery codes
once). A device's page shows administrators who may use it
(`pages/WhoMayUse.tsx`): first the groups whose own rights give it, each
with its right and how many are in it, linked to its page, and who is in it
when pointed at or focused; then each person with their right, their groups
and their hours, linked to their page. Each is a chunk loaded when shown
(`lazyPart` in `kit/lazy.tsx`); `pages/access.ts` says hours in words
("Tuesdays 9:00–12:00") and works out the right a person or a group has
for a device as the core does.

## Saying things

- **Every text through `t()`.** Keys are typed from `en.ts`; a missing key
  fails the type check and the build. Plural forms follow
  `Intl.PluralRules`; a form that says "one" in a word, without `{count}`
  ("One person"), is said of 1 alone, though French counts 0 with it and
  Croatian 21. Names from the catalogue (capabilities, values,
  commands, events, kinds, options) have keys of their own and fall back to
  the catalogue's English title, so a new capability shows at once.
- **Languages** are named by [their tags](../contracts/api.md#languages),
  and one is [added](#adding-a-language) with its files alone. The person's
  choice is kept in the browser; the default is the first of
  `navigator.languages` that means a language the app has
  (`knownLanguage`). Lists of them name each in itself, English first.
  Changing it reads every part of the texts shown so far in the new language
  and needs no reload. Each language speaks to the person in one register in
  every text: as to a friend where that is how an app speaks there (German
  "du", Italian "tu"), else politely (French "vous"). Where it would give the
  person's past tense a gender, the text writes both or says it without the
  person. A test holds the languages that speak as to a friend to it.
- **Texts are read with the code that uses them.** Each language has one
  source (`en.ts`, `locales/<code>.json`); new keys are added there, and the
  build splits them (`scripts/texts.ts`). It reads which keys each module
  names and follows the imports from `index.html`, then writes for every
  language `assets/texts/<code>/<part>-<hash>.json`: `main`, every key the
  first load names, and every key no module of `src/` names (a module that
  nothing imports, such as a view built before the page that shows it, is
  read for the keys it names, which then go to no part until something
  imports it); and a part for each module
  loaded later, named after it (`editor.rules-editor`, `pages.Settings`), with
  the keys it and what it imports name that are neither in `main` nor read
  already wherever it is imported from (a module imported from more than one
  place may have a part per place, `editor.Runs.2`). A text a language lacks is
  English's. `main` is read before the first paint; every `import()` of a
  module of `src/` is built as `withTexts(import(…), part)` (`text/t.ts`),
  which reads the part in the shown language beside the code and resolves once
  both are in, so `t()` answers at once and a page never shows a key. A module
  that compares with English words imports `en.ts` itself and gets only the
  keys it names outside `t()` (`home/NewDevices.tsx`, for the rooms modules
  suggest). `npm run dev` reads every text with the first load.
- **What a module must do for that:** write each key it uses, or the fixed
  beginning of keys it makes at run time, in quotes in its own code
  (`t('ed.add_step')`, ``t(`ed.mode_${m}`)``, `'helper.type_' + x`); call
  `t()`, `tx()` and `has()` only inside functions, never at a module's top
  level (that runs before the texts are in, and would not follow a change of
  language); name the module of an `import()` in quotes. The build fails on a
  key `en.ts` does not have, a key made at run time without its fixed
  beginning, `t()` at a module's top level and an `import()` of a module named
  at run time. Nothing else is configured: a new page's keys go to its part by
  themselves.
- **Longer words have room.** Another language's words are up to twice as
  long as English's, and are not cut off for it: a text wraps, what stands
  beside a title goes below it, a name of one long word breaks where its
  language breaks words (`hyphens`), and only a list's line ends in "…". Chinese,
  Japanese and Thai have no spaces and break where the browser finds their
  words, or `wrapText` (`kit/textWidth.ts`) in a picture; Korean breaks at
  its spaces only. Each of the four names its own system fonts
  (`styles/tokens.css`), since the same character is drawn one way in Japan
  and another in China, and Thai's lines are higher. `node scripts/fit.mjs
  <address>` draws the pages of a running core in Edge or Chrome, in the
  languages and at the widths it is given, and lists each text that is cut,
  sticks out of its box or lies over another.
- **Every value through `text/format.ts`:** numbers, dates and the clock as the
  person's region writes them (`region()`), words in the UI language. The region
  is the one the person chose ([the person's own way](#the-persons-own-way)),
  else the browser's. A
  browser that says American English, as many computers do without having been
  asked, or names no region, says nothing of where a person is who reads
  another language here: the region is that language's own then (`de` Germany,
  `pt` Brazil, `sr-Latn` Serbia). A browser of de-CH stays Swiss and one of
  en-GB British, and an English page in a German browser keeps German numbers.
  `formatLocale()` writes numbers and dates in figures, `dateLocale()` the time
  and a date that names its month or day, `textLocale()` words. Times are in the
  home's time zone. A time zone is shown, listed and compared by today's name
  (`text/zone-names.ts`), since a browser may list it by an old one (Chrome:
  Europe/Kiev for Europe/Kyiv); a home's is saved as the browser names it, which
  every browser and the core know. Temperatures are in the person's unit, else
  the home's, units from the catalogue's table (`quantity()`), durations from
  ISO 8601. Readings are shown with one decimal at most (volts and amperes with their own). Energy and power read
  in kWh and kW from 1,000 Wh and 1,000 W, with two decimals below 10 and one
  from 10, a trailing zero dropped: "850 W", "1.6 kWh", "6.64 kWh", "12.3
  kWh". A number a person typed (a rule's threshold, a command's argument)
  reads with every decimal it has in its own unit and in any unit that only
  moves its decimal point (a power of ten with no offset), so the rule's
  sentence states what it holds: 1,999 W reads "1.999 kW", never "2 kW";
  0.08125 /kWh "8.125 c/kWh"; 1,550,000 bit/s "1.55 Mb/s"; 0.0125 s
  "12.5 ms" (`quantity(…, exact)`). Converted to a unit that changes its
  digits, it reads as a reading in that unit does, with two decimals in a
  rule's sentence: 70 °F in a °C home is "21.11 °C", 21.3 °C in a °F home
  "70.34 °F".
- **Values that cannot be trusted** say since when ("Last heard 5 minutes
  ago"). **"No answer"** is said of a device that does not answer, never of
  one value (`unreachable` in `controls/values.tsx`): the device is offline,
  left its network, is of another home that cannot be reached, or is not
  known to its module while the module and the device's network run. Its
  tile looks calmer (dashed, grey) and says "No answer, last heard …"
  ("… a moment ago" within 45 s, where a language's word for now would not
  read). Where
  the app says such a device's state in words (`offlineText`: the device
  page's pill, the home's tile, the lists of devices) it is, in this order,
  the other home's "not reachable", "Waiting for its device", "Firmware too
  old", "Waiting for you" for a device its module holds back for the person
  (`Device.reconnect` `needed`), "Left the network" and "No answer"; the
  lists of Connections and Networks keep "No answer". The device page's
  pill is never wrapped: on a screen narrower than 600 px it stands on one
  line under the device's name, from the page's edge to the star at its
  end, and the name, which breaks between words, takes the width up to the
  edge; from 600 px the pill stands beside the name and gives way to it, the
  name keeping at least 11em. A state longer than the pill's room (a long
  home's name) ends in an ellipsis, with the whole text as its title.
  A
  value that cannot be read while its device answers says "Cannot be read
  now". A device that is back after a power cut shows its last known state,
  what it said before it went away, and a state its tile shows (on or off,
  a position, a setpoint, an option) says "Not confirmed yet" below it until
  the device reports; the device page says it beside the switch. A device
  that left its network (`Device.left_at`) looks like one that does not
  answer and says "Left the network", its tile outlined in the warning
  colour with a dot in its corner. A device whose firmware is too old for
  its module (`Device.firmware_required`) looks the same and says
  "Firmware too old" in place of its values, on its page, its tiles and in
  lists; its switches and sliders are off.
- **Copying a text** goes through one helper (`kit/copy.ts`): the clipboard
  where the browser offers it, else a selected field inside the open
  dialog. A copy the browser did not allow says "Your browser did not allow
  copying." once (a toast of its own key), never the home's failure. A text
  the home makes first (a list's export) is copied within the press: the
  clipboard's write starts at once and takes the text when it comes, as
  browsers ask (Safari always); where that is refused, the text stands in a
  field to copy by hand, from the same one export, and Remote Link shows its
  whole address. A set-up step's text to copy (`StepCopy` in
  `pages/StepParts.tsx`) stands in a fixed-width box that cannot be edited
  and wraps within the page; its Copy says "Copied" on the button for two
  seconds and in a status line a screen reader reads, and where the copy is
  refused it selects the box's text (`selectText`) and says so in that line
  instead of a toast. While a modal dialog is open the toasts stand in the
  topmost one (`openDialogs` of `kit/dialog.tsx`), since it keeps the page
  outside it inert: there they are read out and can be pressed, at the top
  of the screen, clear of the dialog's buttons; else they stand in the
  page. They are one live region, moved, so a toast is announced once. Copy
  is shown wherever there is something to
  copy. The one exception is the rule
  editor's Ctrl+C, which keeps the steps in the editor and writes them to
  the system's clipboard as far as the browser lets it, in silence.

### Adding a language

A language is its files, each named by its tag; nothing lists them.

| File | What it holds |
|---|---|
| `ui/src/text/locales/<tag>.json` | every text of the app, with English's keys and placeholders and the language's plural forms (`npm run check:locale`) |
| `ui/src/lists/shop/words/<tag>.ts` | the words a list's and the calendar's add field reads: days, units, "every", the shop's sections |
| `ui/src/lists/more/templates/<tag>.ts` | the ready-made lists |
| `ui/src/emoji/words/<tag>.ts` | the beginnings of words that suggest an event's emoji |
| `ui/src/home/cards/cities/<tag>.json` | the cities of time zones, made by `tools/cities/gen.mjs` |
| `crates/homesm-words/words/<tag>.json` | what the core says itself, and the icon on a Windows PC |

The core needs its plural rule (`crates/homesm-words/src/tags.rs`), and both
`ui/tests/languages.test.mjs` and the crate's tests fail until the app and
the core have the same languages, each complete. A tag that must mean
another one (`no` means `nb`) is added to `knownLanguage` (`text/t.ts`) and
`known_in` (`tags.rs`), with a line in `crates/homesm-words/tests/tags.json`.
A demo's story has [texts of its own](#a-demo-told-in-another-language).

Where HomeSM is installed, a language of the app is one file,
`assets/texts/<tag>.pack`, some 290 KB (`scripts/pack.mjs`, which
`packaging/` runs): as the 170 small files the build writes, it would take
three times that on a disk of 4 KB blocks. The core sends each text out of
it, compressed as it is, or unpacked to a browser that takes no gzip.

### The person's own way

Settings › Language and region (`pages/settings/Region.tsx`) holds how HomeSM
shows things to one person: the language, °C or °F, the region dates and numbers
are written as in, 24 or 12 hours, the first day of the week. The core keeps it
with the person ([API](../contracts/api.md#language-and-region)), so it is the
same on every device they are signed in on.

- **The first choice of each leaves it to what is around them** and says what
  that is: "As the browser: English", "As the home: Degrees Celsius (°C)", "As
  the region: 24 hours".
- **The time zone and the currency are the home's.** Rules run by the home's
  clock; the page says so in one line, with the way to Settings › Home for
  whoever may change it.
- **One place decides.** `own` (`text/own.ts`) is what was chosen. The language
  goes through `setLanguage`, everything else through `formatPrefs`
  (`state/system.ts`), which the format module reads: no page asks whose choice
  it was. A country that has no way of writing in the UI language gives its
  numbers, its dates in figures and its clock, never its words: a French page
  with the United States reads "12,345.6", "12/30/26" and "9:05 PM", and
  "30 déc. 2026". The core writes by the same rule
  (`crates/homesm-words/src/regions.rs`), and `COUNTRIES` lists the countries it
  knows.
- **The first paint is theirs.** The browser keeps a copy with whose it is
  (`homesm.region`); the session brings the core's word, which wins, before the
  home is drawn (`takeRegion` in `state/region.ts`, waited for by `enter`). A
  choice shows at once and is taken back if the core refuses it; the topic
  `region` brings one made on another device.
- **A language picked on the way in** (the first run, the sign-in page) is
  kept as `homesm.lang` and becomes the person's own when they come in, in the
  same visit (`homesm.picked` in the tab's `sessionStorage`), with none; one who
  has theirs keeps it. A `homesm.lang` from any other visit may be anyone's: it
  is saved for nobody and stays the browser's language, which "As the browser"
  names, for whoever has none of their own. Nobody takes over what another
  person chose in the same browser.
- **A demo and a wall panel keep to their browser.** A demo's visitor is nobody
  the core knows: their choice stays in the browser, the language where the
  demo's door reads it. A wall panel shows what its browser had when it became
  one, the home's unit whoever it is signed in as, and the first day of the week
  that person chose, from the session.
- **While another home is shown** (Multihome), the person's way is that of their
  own home.

`tests/region.test.mjs` holds these.

## Look

Tokens in `styles/tokens.css` follow the SMHUB's own UI (its green,
system fonts, an 8 px grid); a person's look changes the colours among them
([Looks](#looks)); light and dark are `data-mode` on the page, which follows
`prefers-color-scheme` unless the look says otherwise;
motion is short and off for reduced motion. Phone first: the layout works from
360 px, dialogs rise as bottom sheets below 600 px and give the focus back to
what opened them, also one the page draws only while it is open (`Dialog`
closes it before it leaves the page, `tests/dialog.test.mjs`), targets are at least
44 px (`--tap`; a segmented choice's from 36 px with a mouse, 44 px on a
touch screen, `@media (pointer: coarse)`).

**A row of tabs or tools never scrolls sideways** (`FitRow`,
`kit/fit.tsx`): it measures itself (`ResizeObserver`) before it is first
painted and again when its width, its words or the size of the text change,
shows the parts that fit on one line, each whole, in their order, and puts
the others behind "More", a menu with their icons and words. The tab a
person is on always shows (`keep: 2`). The parts out of sight stay in the
page, unseen, to be measured. "More" stands beside the parts, outside a
`tablist`, whose tabs say their place among all of them (`aria-posinset`,
`aria-setsize`); Enter, Space and the arrow down open it, in the menu the
arrow keys, Home and End move, Escape closes and gives the focus back, Tab
goes on from the button. A line of the menu is 44 px high. The row stands
as the first page's tabs above the rooms (`PageTabs`, `home/Arrange.tsx`),
which while the screen is arranged show every page, on as many lines as
they need, so that a card can be dropped on each, and as Automation's tabs,
closer to each other on a phone.

From 900 px a sidebar replaces the bottom bar. Its foot has the
person's own page and "Fold the menu": folded, the sidebar is 72 px of
icons, each named when pointed at, with a badge on its corner, and
"Unfold the menu" opens it again; the button saves the person's choice
(`PUT /menu`), so the menu starts as it was left, in every browser. The
shell reads the menu with the catalogue before the first screen and draws
the menu of this kind of screen (`state/menu.ts`): by the browser's width,
following a resize, a phone below 600 px, a tablet below 1,024 px, a
computer from 1,024 px; the kind's own menu when the person gave it one,
else the menu of every screen. The kind picks only the items and their
order: the layouts stay, the bottom bar below 900 px and the sidebar from
900 px. Neither lists an item the person hides there or administrators
leave out (`Menu.left_out`; Settings always shows); a hidden page's address
still opens it. The items come in the person's order: one the order does
not name stands right after the item before it in the standard order
(`NAV` in `app.tsx`), first when it is first there, and an id the page does
not know is passed over. The bottom bar (below 900 px: a phone, and a
tablet narrower than 900 px) draws this screen's menu and holds at most
five places (`shell/bar.ts`): every item of it while there are five or
fewer; with more, the first four in the person's order for this kind of
screen (the kind's own, or every screen's while the kind has none), or,
with no order of theirs, four by their rights, drawn in the menu's order:
Home, Lists, Calendar and Notifications for a person who may not configure
the home; Home, Lists, Notifications and Automation for one who may (those
the menu shows, else the next ones); and More, a sheet with every other
item the menu shows, in the menu's order, its badge the sum of theirs, so
that no item is out of reach below 900 px. For a person who has chat,
in a home with chat on, the menu item `chat` stands in the place of
Notifications, in the sidebar and on the bottom bar, in either set, Chat
where Notifications stood, in the menu's order, and More; its badge counts
conversations with unread, mentions and notifications whose buttons still
wait, and `/notifications` leads to the row Home ([Chat](#chat)); the switch
for notices of this browser and the outside channels a person's
notifications also go to stay on Settings and on the person's own page.
With chat off, or for a person whose chat is `none`, Notifications is where
it was, with its own badge.
**Show technical details** (ids, module messages, the evidence of each
command, a rule opening at the advanced level) is the person's own, in
Settings › Menu, kept with their menu by the core so that it follows them
to every browser; the home screen never reads it.

### Looks

Settings › Look, for everyone, and "Look" while the home screen is edited:
a theme, each shown as a small picture of the app in its colours, light, dark
or as the device is set, and an accent colour, one of eight or any. It holds
for the whole app at once and follows the person to every browser.

- **Whose it is.** A look is a part of a layer of the home screen
  (`Screen.look`, [API](../contracts/api.md#looks-and-background-pictures)).
  In Settings a person changes their own. It is no arrangement: "Your screen
  differs from the home's" does not count it, and "Use the home's" keeps it.
  An administrator makes the look they see everyone's with "Use this look for
  everyone", which writes it to the home's layer; whoever chose their own
  keeps it.
- **The first paint** (`state/look.ts`, in the first load) has the look
  shown last in this browser, with its colours (`homesm.look` in the
  browser's storage). When the layers are read, theirs is shown.
- **The colours** (`state/look-colours.ts`, a chunk of 4 KB, loaded only
  with another theme or accent than HomeSM's own, and where they are chosen).
  A theme is an accent and the tint of the greys, which keep their lightness.
  An accent of one's own gives its hue and strength; its lightness is moved
  until it, and the text on it, reach 4.5:1. `tests/look.test.mjs` checks
  every theme, light and dark, with accents of every hue. What has a meaning
  (good, warning, danger, on, a chart's lines, a person's or a calendar's
  colour) is the same in every theme.
- **In styles** use the tokens, never a colour of HomeSM's green written
  out; what is drawn with colours read from the tokens (a card someone made)
  is told of others by `onLook`.
- **The theme Night** is dark whatever the device says, with a black
  background, for screens that light each point by itself.

**A background picture** (`home/Backdrop.tsx`) stands behind the home
screen, a room's page and a page of one's own; a page can have its own or
none. "Background" while editing chooses it (`home/edit/background.tsx`),
with how strongly the page's colour covers it (0 to 90 percent, 35 at first)
and whether it is out of focus. Cards keep their own background; headings
and what else is written on the page itself take the strongest text colour
and a halo of the page's colour, so that they can be read on any photo. The
page makes the photo smaller before it sends it (`kit/shrink.ts`), so that
nothing of where it was taken leaves the browser.

## The home screen

Rooms are grouped by floor (`home/model.ts`). Each room, and each page of
one's own, is a grid of cards (`home/cards.ts`): 2 columns on a phone, as
many columns of at least 150 px (180 px from 900 px) as fit on a wider
screen, so 4 to 6 on a desktop. A card is small (1×1), wide (2×1), large
(2×2) or the whole width, and the grid flows (`grid-auto-flow: dense`): a
smaller card fills a gap a larger one left, so nobody arranges around gaps.
Where a grid holds a text card the cards stand in their order and leave the
gaps, so that none moves up past a heading or a note and out of its group.
A wide card is the whole width on a phone and two of 4 to 6 columns on a
desktop, so a card measures the width it really has: each cell is a size container
(`@container card`), and what fits in it is worked out by CSS from that
width, not from a table per size.
Without an arrangement every device has its automatic card: a forecast
(wide) for a weather or solar forecast, a thermostat (wide) for a part with
`thermostat`, a choice's tile wide, and a tile for the rest, as below. A
device's tiles come from its capabilities, the first that applies deciding:

| Part has | Tile |
|---|---|
| `thermostat` | the setpoint with − and + (steps from the part's limits, sent once the person stops tapping), the measured temperature and what it is doing |
| `onoff` | a switch: one tap switches, a long press or the arrow opens the device; `level` (or a fan's speed) adds a slider; colour, white, effects, scenes in the device, fan, media and volume open the control sheet; media shows what plays, a purifier how good the air is |
| `choice` | its options as chips |

**Long rows of chips** (`kit/chips.tsx`): a device's options (effects,
stored scenes, modes, choices) show the first four and the one that is on,
with "See all 180"; open, a row of more than ten gets a search field above
it, and "Show fewer" closes it. Short fixed rows (the days of a week) are
always whole.
| `window_covering` | how far it is open (or opening, closing), with open, stop and close |
| `lock`, `valve` | its state; a tap locks or unlocks, opens or closes |
| `alarm_panel`, `siren` | its state; a tap opens the sheet (arm at home, away, night; disarm; sound for a time; stop) |
| `media_playback`, `vacuum` | its state with previous, play or pause, next; start, pause, back to the dock |
| `timer`, `number` | a live countdown with start, pause, cancel; the value with − and + |
| sensor values | its main value large and one more (below); smoke and carbon monoxide only when detected (else one calm line); air quality as a level |
| `button` | its last press (from the activity log) |
| `infrared` on every part (a remote that was learned) | one tile for the device, whatever its kind: its first two buttons to send, the rest in a sheet of send buttons; a send says "Sent" and never claims the device followed, because infrared gives no answer |
| `list` | how many items are to do, and how many are due (marked); a tap opens the list |
| `processor` (the machine HomeSM runs on) | the processor's use, and the memory's |
| `weather` or `solar_forecast` (a forecast from an online service) | one tile for the device: the weather's picture (the moon instead of the sun at night), the temperature now, the weather in words and today's highest and lowest; for solar panels the power expected now and the energy expected today. The device's page (`controls/weather.tsx`, `pages/Forecast.tsx`) shows the weather now with the wind's direction as an arrow, the next 12 hours and the next 7 days, or the panels now, their hours with sun, today and tomorrow, or an electricity price now and in the hours ahead, and where the data comes from. **The hours** stand on one line, as many as fit (at least six on a phone 360 px wide, by the width of their words, `perLine`), and "All hours" opens the rest below in lines of as many and closes them again; closer to each other where that shows every hour on the line. The first hour of another day has the day's name above it. A price's hours say their currency once, above them; the cheapest are marked, and a line says when they are and what they cost ("Cheapest: Friday 2:00 AM–4:00 AM, £0.1351/kWh"), unless every hour costs the same. Forecast values get no history graph |
| `tv_remote` beside `onoff` (a TV) | the switch tile; its remote button opens the control sheet with the TV's remote, loaded when first shown: the keys the TV takes laid out as on its own remote (arrows around OK, volume and channel rockers, playback, the colour keys, the digits folded away), then its apps and inputs as chips with the one in front marked. A key press says nothing of what the TV did: a TV gives no answer to a key |
| `operational_state`, `ev_charger`, `vehicle`, `energy_storage`, `home_energy`, `surplus`, `grid_mix`, `workday`, `storage`, `state_time` and the water, gas and heat meters | a sensor tile with what it does, holds or has counted; a helper that meters a day, week or month shows its own count, a meter today's part of its total |
| none of these | its kind, such as "Tracker"; a tap opens the device |
| `camera` (a camera or a doorbell) | a sensor tile with what the camera detects: motion, and a person where it recognises one; a camera with a spotlight shows the spotlight's switch tile instead. The device's page lists every detection, the stream addresses for other programs, and the spotlight, siren and doorbell as parts. Its latest picture is a card of its own, `camera` (below, "A camera's picture") |
| `language_model` (an AI model, such as Claude) | a sensor tile with its last answer. The device's page has **Try a question** (`controls/ai.tsx`, its own chunk, loaded when the page first shows one): the question typed goes as `ask` with the person as its cause, the page waits for its outcome (at most 65 s, then asks how it went) and shows the answer, the part's value `answer` reported just before, or why there is none; below it what was used today, from the part's values. It says that only the question leaves the home and that its service bills it |

**Radio on a player.** A player whose `media_playback` has the feature
`play_url` has **Radio** in its controls, which loads the station picker
(`controls/radio.tsx`, its own chunk of 5.6 KB): every station the person
may control (the parts with `radio_station`, of the online module's radio
or of any device), each played with one tap: `tune` to the station on the
command path, its end awaited (at most 10 s), then `play_url` to the player
with the station's `url`, the one the directory gave before when `tune`
failed. For someone who may configure the home it also searches
radio-browser.info through the online module's `radio` conversation (a
name, a country and a language from lists named by the browser's
`Intl.DisplayNames`, the language sent as its English name, and a tag),
keeps a station found and plays it with one tap, and removes a station
through `radio_remove`. No logo is shown: the UI loads nothing from the
internet.

Commands to a part of a protected kind (locks, alarms, garage doors, gates)
ask for confirmation, and disarming always does. Air quality is said in
words: carbon dioxide good below 800 ppm, fair to 1000, moderate to 1500,
poor above; fine particles and particles by the WHO guideline and interim
targets; volatile compounds by the usual indoor bands; `air_quality` as the
device says. A device with several switchable parts gets a tile per part. A
remote-controlled device's page lists its buttons with Send and Rename (the
part's name), and starts its module's "learn" and "forget" conversations for
more buttons or fewer; its activity names the button ("Power sent", "Power
seen from the remote"). A room offers group control per kind when it has two or more
("Lights: 2 of 3 on", which turns them all off, or on when none is; "Blinds:
1 of 2 open", which closes them all, or opens them when none is open). A
floor's heading has the same for everything on the floor, its rooms
included (the place's command with `include_inner_places`). Devices without a place wait at the top with the
room their module suggests; one tap puts them there and creates the room
when it does not exist. A service (`Device.service`) and any device of a
home without rooms offer "Keep for the whole home" instead, and in a home
without rooms the card keeps them all with one tap; the room chooser starts
with "The whole home". Few wait there: the core puts services, and every
device of a home without rooms, in the whole home as they appear
([API](../contracts/api.md#where-a-new-device-goes)). A person's phone or tag (`Device.person`) and a
phone not yet anyone's are not among them: they belong to a person, not to
a room. Nor is a device built into another (`Device.part_of`, a gateway's
radio): it goes where its device goes, and only its device's page lists it.

**The whole home** (devices whose place is the home itself) is a section
after the rooms, "Whole home". In a home without rooms it is the home
screen itself, with no heading. When the home has rooms and the whole home
holds things, its heading offers "Put in rooms", a sheet
of those devices with the room each suggests and the room chooser; services,
helpers, lists, calendars, the energy and the radar belong to the whole home, and
phones, tags and trackers to no room, so none of them counts
(`SortSheet` in `home/NewDevices.tsx`). Naming a home's first room, in the
chooser or on the Rooms page, offers the same sheet once in a message,
counting the devices that stay in the whole home: those that suggest the
new room go to it by themselves.

**Status lines** (`home/Status.tsx`). Under each room's heading, and for
the whole home under its name, a short summary built from the devices'
capabilities and kinds: "22 °C · 2 lights on · Balcony door open". It
takes at most four items, the most pressing first: water and smoke found,
the average temperature, the lights on, doors and windows open, locks
unlocked, players playing, the average humidity; an item about one device
names it. The two averages are of what measures the place's air
(`measuresAir` in `home/model.ts`, by kind: not a fridge, a server or a
meter; [the API](../contracts/api.md#the-air-of-a-place) lists them). With "More options" a room, a floor or the whole home chooses
its own: which of the eight, in which order (still four at most, each
when it has something to say), or none (`places.<id>.status`); the whole
home's choice is the top line's too. Each item is a button that opens a small sheet of the devices it
counts, each with what it says now and the way to its page
(`home/DevicesSheet.tsx`, a chunk loaded with the first tap); the lights'
sheet has a switch on each light, for someone who may control it, and
"Turn all off" (the place's command, rooms inside it included). The sheet
keeps the lights it opened with, so one turned off there stays to be turned
on again, and its title counts those on now.

**Badges** at the top, after the home's status line, in the order the
arrangement keeps: the home's mode, Home, Away, Night or Holiday, with a
dot when a person or a rule chose it (below); who is home with the person's own "I'm home", "I'm
away" or "Asleep" ([below](#people-and-presence)), the alarm's state for each alarm panel (a link to it), the weather
now (its picture and temperature, a link to the forecast) and the way to
energy. A badge with nothing to say is not shown. While editing, "At the
top" turns the status lines on or off and each badge on or off
(`Screen.status_lines`, `Screen.badges`), the alerts strip among them,
each change a step of Undo.

**The alerts strip** (`home/Status.tsx` in the first load says whether
anything is wrong; `home/Alerts.tsx`, a chunk of 4.4 KB, draws it), above
the home's status line and only while something is wrong. An **Alert**
(red) for an alarm going off, water, smoke or carbon monoxide found; a
**Warning** (amber) for a device that does not answer once it has not
been heard for 10 minutes, with since when it was last heard ("Hall
sensor does not answer · since 14:02"; a timer set to the moment it
reaches 10 minutes, so nothing polls), a device that left its network
(since when), low batteries, modules that stopped (an app the home stopped
because the marketplace withdrew or blocks it among them), and, for someone who
may configure the home, rules and routines that keep failing (rule
health, `/automation/health`: one that no longer checks, or most of
whose last runs, two at least, ended in an error or with problems; read
when the strip is
shown and again, at most once a minute, when a run ends in an error, a
failing one runs again or a document is saved, from the topic `rules`),
and the home's ready-made energy alerts active now that reach the person
("Iron left on", "A meter of the whole home is not heard", "Electricity
above your price"): the first load reads only how many are active off the
home's Energy device (`home_energy.active_alerts`), and the strip reads
which (`GET /energy/alerts`) when that count changes, each opening the
Energy page. Alerts come first. Each item opens what it is about: one device's page, a
sheet of several (as a status line's item does), the modules, the stopped app's
page in the marketplace, the rule's runs (or the rule, when it no longer checks), or the rules. A screen
reader hears its level before it ("Warning: …").

**Cards** ([the API, "The home screen"](../contracts/api.md#the-home-screen)).
A device's card is its tile (`home/Tile.tsx`), with the card's name, the
values it shows and its controls or not (then a tap opens the device).

**What a device's card shows** (`home/shows.ts`): up to four values of any
of the device's parts, the card's own choice or, without one, its tile's by
kind. The first is the main value. On a card of readings (a sensor, the
machine) it is large, with its label small above it; the others are small,
each with its label ("Memory 61 %"), on one line on a small or wide card,
named one under the other on a large one. On a card with a state of its
own (a switch, a blind) they all come under the state, the first first.
Every value has its label except where its words or the card say what it
is: a state said in words ("Open", "Leak"), the opening of a contact
sensor, the motion of a motion sensor, a light's brightness, a
thermostat's temperature. A label is the value's short name
(`value_short.*`: "Processor", "Memory", "Space", "CO₂"), else the
catalogue's title, through `t()`; two values of one short name use their
full names ("Memory use", "Memory in use"). A total (energy used) can be
shown as what it counted today: the hours of history since midnight in the
home's time zone (`/history/samples`, `1h`), read once when it is first
shown and again after midnight, and moved on by the live reading in
between ("Energy today 1.2 kWh"). When nothing is chosen:

| Device | Main value | One more |
|---|---|---|
| this machine (`computer`) | the processor's use | the memory's use (or the memory in use) |
| a sensor with several values | the first of: smoke, carbon monoxide, water, contact, occupancy, a camera's motion and person, carbon dioxide, fine particles, air quality, temperature, humidity, light, power, energy | the next of them, smoke and carbon monoxide left out: temperature and humidity; occupancy and light; power and the energy used today |
| a switch that measures power (a plug) | power, under its state | |
| a forecast | the weather or the solar forecast, as its own tile | |
| anything else | its state alone | |

**A value's graph.** Each value with a history is a button of its own,
outside the card's main button: a tap opens a small sheet
(`home/ValueSheet.tsx`, a chunk of 2 KB loaded with the first tap) with the
value now and its last 24 hours or 7 days, drawn by the chart of a
device's page ([Charts](#charts)): readings
for a day and hourly summaries for a week, a total as what it counted each
hour, a state that switches as a band. "All details" opens the device.

Every other type is in the chunk `home/cards/` (12 KB and 6 KB of styles),
but energy, the clock and what happened, each a chunk of its own (energy
3.0 KB, the clock 2.1 KB and 2.3 KB of time zone sums it shares with its
sheet, where each zone's main place is, 14.4 KB, only once a clock shows
another place than the home, what happened 1.8 KB with the words of
`pages/causes.ts`, and 1.7 KB of styles they share; the Today and chores
cards 4.1 KB, with 7.4 KB of code and 6.8 KB of styles they share with the
lists' pages), each loaded with the
first such card shown, its cell keeping its size meanwhile:

| Type | Shows |
|---|---|
| room | its own icon where it has one; the room's average temperature and humidity (of its air, as its status line has them), the lights on (with "Turn all off") and the windows and doors open, from its devices; a tap opens the room |
| group | the parts of one kind in a place and the places inside it, "2 of 3 on", one tap for all (`/places/{id}/command`), a slider when some can be dimmed |
| graph | a value now, and its history for 6 or 12 hours, a day, 3 days or a week as a line (or a band for on and off) in SVG, read once from `/history/samples` (raw up to a day, 5-minute statistics for 3 days, hourly for a week) and then moved on by the live value, never asked again; as long as its card is wide, and 150 px tall on a large or a whole-width card. With more values (up to 4, numbers of one unit) a line each on one scale, in colours of their own (`--chart-1` to `--chart-4`), each named under it with its value now; a value of another unit is left out |
| gauge | a number on an arc between ends: the card's, the device's limits, usual ones for carbon dioxide, particles, temperature, light, pressure and power, the catalogue's, else 0 to 100; the arc fills a small card, stands beside the words on a wide one and grows with a large one |
| forecast | the weather now with the next hours or days side by side under it (each day its highest over its lowest), as many as the card's width holds: slots of at least 50 px, counted by the strip's own width (`@container slots`), so 2 or 3 on a card of one column and up to 12 (`count`'s limit) at the whole width, in two even rows on a large card; the slots past the width are left out, for a screen reader too. The hours of a wide card have the next days under them where a taller neighbour leaves room for them, which adds nothing to the card's height. A solar forecast's power now, and from wide its energy today and tomorrow |
| button | runs a routine or a scene (`/automation/{type}/{id}/run`), asking first when it commands a protected kind, and says "Started" |
| media | what plays, previous, play or pause, next, and the volume where it fits |
| thermostat | the setpoint with − and +, what it measures and does, and its modes where they fit |
| list | the items to do in their order, ticked off on the card (with Undo), and how many more: the count and the next item on a small card, 3 on a wide one, 7 on a large one and every one (up to 20) at the whole width, which is as high as it needs; from wide up, for someone who may, the list's add field, small (loaded when the card first shows it); it follows the topic `list:<id>` while shown |
| today | what is due today and overdue across the lists the person sees, Important first, with its icon and, when late, its day: how many and the next on a small card, 3 on a wide one, 7 on a large one, up to 20 at the whole width; ticked off on the card (on a wall panel, asking who did it), with Undo; it follows the topic `lists` and reads it again at midnight |
| chores | one list of chores for today: each person it is for, their avatar and how many of theirs are done (a tick when all are), then the chores still to do (from wide), large to tap, an item for several people with each person's share; on a wall panel a tick asks who did it, and a person's last chore of the day is celebrated; it follows the topic `list:<id>` while shown |
| text | a heading, or a note with its title |
| energy | the power now, live, of a device (its part, or all its parts that measure power, each signed as it measures it) or of the home (what it uses now, from the live topic `energy`, `energy/live.tsx`: its `home`, else what its parts draw, measured and estimated together, never parts added up on the card; "Not known" where that is below zero, as the core gives it while a source of the home's energy is not counted yet, with the line "A source of energy is not counted yet." and, for someone who may configure the home, "Set it up" to Settings › Energy), with "0.8 kW to the grid" under it while the home returns energy (`grid.w` below zero), and greyed while the grid's value is the last known (`stale`), "Last value, no reading for a while" said beside it for a screen reader (the topic marks no home part's value so); from wide, today's energy and cost: a device's from its answer's last day, with the day's share of the fixed charges, and the home's as the live topic's `today` gives them (`home_wh`, `cost`), else as `GET /energy` gives them for the day (its energy and its `cost`, as the Energy page's "Today"), the home's energy "Not known" below zero (`home_wh`, or the day's `measured_wh` with `home` in the answer), as the pictures say it; from large, the home's flow picture of now under it (the same `Flow` as Now's, fitted to about 240 px, its words at no less than 80 % of their size, no tap of its own) and each of the last 24 hours as bars, the hour now marked: with the home's grid (`grid` in the answer), as Electricity's, above zero what was drawn from the grid, produced by the sun and discharged from the battery and below it what charged the battery and was returned to the grid, each in its colour, else what was measured and estimated together; each hour's energy (with the grid, each stream by name with its amount as given) in a list a screen reader reads in their place; at full size, the home's card adds tonight's plan line ("Tonight · The car charges 01:00–04:00 (cheapest)": the plan's first run not left out and not over, else its first best time, and nothing when it has neither or cannot be read), a chunk of its own (`energy/plan/PlanLine.tsx`) loaded when first shown, read again as each hour begins or when a run it says ends, whichever comes first. A device's today and the hours are one `/energy` of the last 24 hours (`hours`), the home's today one `/energy` of the day, each read when it is shown and again when the next hour begins, by a timer set to it; a tap opens the Energy page or the device. With nothing that measures power (for the home, no device of its own that does, a home battery aside), today's energy is its figure |
| clock | the time large and the date under it ("Tue 11 Nov" on a small card, "Tuesday 11 November" from wide), the time as the person's region writes it and the names in the UI language, moved on by a timer set to the next whole minute (second, with seconds). Its places (`options.zones`, up to 8: the home's own zone or any the browser knows) show the first large and the others beside it, each with its label of one's own ("LDN:") or its city (a zone some browsers list by an old name shown by today's, Kolkata), its time, the sun or the moon by the sun at the zone's main place (the home's location for the home), and, unless turned off, its day when it is not the home's ("tomorrow", `Intl.RelativeTimeFormat`) and how far ahead or behind ("+8 h"). Its sheet lists the places with a label field each, up, down and remove, and "Add a place", which finds a city among `Intl.supportedValuesOf('timeZone')` by its zone's name and, in the UI's language, by its city (Wien, Dunaj, Київ: CLDR's exemplar cities) and by big cities in a zone (München and Edinburgh find London's and London's, and keep their name as the label), without minding case or accents (`zone-find.ts`, with a table of names a language, `cities/<lang>.json` made by `tools/cities/gen.mjs`, loaded when a place is first searched for; the calendar's zone pickers use it too); the date, seconds and the differences are more options |
| what happened | the last entries of the activity log (`/history/activity`, the topic `activity` while shown, a new one on top), in its place and the places inside it or in the whole home, rule runs, sign-ins and what comes and goes by itself (motion, what a camera sees, a phone's presence) left out: each with its time, what it was ("Hall lamp turned on") and, from wide, who or what did it; a tap opens the device. 1 entry on a small card, 3 on a wide one, 7 on a large one, 10 at the whole width |
| filter | the tiles of the devices of a kind, in a place and the places inside it, in a state: on, open (doors, windows, blinds, valves), not answering, a battery under a level (20 % unless chosen) or any; on the screen it is those tiles, each at the card's size, in name order, 60 at most, filled from the live values as devices come and go and change (`home/cards/filter.tsx`, a chunk of 2.3 KB loaded with the first one), and nothing while none fits; while editing it is one card that says what it shows and how many fit now |
| chat | one conversation the person is a member of, placed only by a member and offered only in the signed-in person's own layer, large from the start and never small: its pinned notes and its newest messages, and a field to write; to anyone who is not a member nothing, not even its name, and never the row Home. On a wall panel it is drawn in the panel's text size and offers only reading, writing, and changing or removing what was written there in the last 5 minutes ([Chat](#chat)). It follows the topic `chat:<cv>` while shown |
| camera | a camera's latest still over the whole card, its name and how old the still is at the bottom ("8 s ago", "Now"), and at the top what the camera reports while it does: "Person", "Car", "Animal", "Movement" (the first of these that holds), or "Someone rang" for a minute after its doorbell was pressed. A tap opens it large (below, "A camera's picture") |
| floor plan | one floor as on the Plan page without its devices' icons: rooms, walls, doors, windows, furniture and the daylight, its lamps as round buttons, a dot for each person a room sensor follows, what is wrong marked in its room; above it the floor's name and one line on it, below it the floors to choose from when several are drawn, side by side where they all fit on one line, else in a select (below, "A floor's card") |
| rain radar | the newest picture of the home's rain radar over the map around it, still, with its time and the source's credit, and play, which plays the last two hours in the card; a tap elsewhere opens the page Rain radar (`/radar`). A chunk of its own (1.5 KB) with the radar's parts (`radar/`, 6.8 KB) and the map's (Leaflet), loaded with the first one shown; the radar is read once for every view that shows it and again when its next picture is due ([maps](../maps.md#rain-radar)). Without a radar, a small card that says why |
| map | where the household and their things are now, as the person may see them, over the map with the home's zones, still ([maps](../maps.md#people-and-places-on-the-map)); the screen reader hears who is where. A tap opens the page Map. A chunk of its own with the map's (Leaflet), loaded with the first one shown; it follows the topic `map`, and draws a place faded when it turns 15 minutes old |

**A camera's picture** (`camera/`, `home/cards/camera.tsx`: a chunk of its
own, 12 KB with its styles). The still comes from the core ([API](../contracts/api.md#a-cameras-still)),
never from the camera. One feed for each camera looked at
(`camera/still.ts`) is shared by its cards and the sheet:

- It is asked for while a card is on the screen: in the view
  (`IntersectionObserver`), on a page that shows (`visibilityState`) and not
  under a wall panel's clock (`state/panel.ts`, `covered`). Then again when
  the still is 10 s old, or as old as the camera's module says for one
  behind its maker's cloud (`still_every_s`, 60 s for Ring), by one timer
  for each camera, and at once, for a
  new one, when the camera reports something new or its doorbell is
  pressed; when the core gives one again from before that, once more 3 s
  after it was taken. Nothing is asked for a card nobody looks at.
- A camera on a battery is asked by no timer: when it is seen again the core
  gives its last still, and "Tap for a picture" stands where there is none.
  A tap, a ring and a detection while someone looks ask for a new one.
- A camera that does not answer keeps its last still, in grey, with "Not
  answering · picture from 12:41"; one with none says so under its icon. On
  a wall panel a camera its own screen does not show says that. A camera of
  another home says that its pictures stay there, and the gallery does not
  offer it. One the person may not look through (`mayLook` in
  `camera/parts.ts`: the right to control it) has no card and leaves no gap;
  while the screen is arranged it is one line.
- The still is held as an object address, taken back when a newer one is
  drawn or nothing shows the camera; nothing of it is stored.
- **The sheet** (`camera/Sheet.tsx`): the picture whole, its age, "New
  picture", and below it the other cameras the person may look through (16 at most),
  each read once as the sheet opens; a tap makes one the large one, which
  alone is renewed. On a wall panel those the panel's screen does not show
  are left out.
- A screen reader reads the card as one button: the camera's name, what it
  reports, the still's age. The age moves on each second while it is under a
  minute, then each half minute, and is no live region.

**Sizes that change something** (`home/edit/sizes.tsx`). Every card is
drawn bigger on a bigger size, so a card's sheet offers only the sizes that
draw its type differently as well; a card kept at another size is drawn
at it and its sheet shows that size too, to be changed:

| Type | Sizes offered | What changes |
|---|---|---|
| device | all four; a weather or solar forecast shown as a tile, small (shown as a forecast it has the four) | from large, its values named one under the other |
| room, group, media | small, wide | from wide, the room's lines, the group's slider, the volume |
| gauge, thermostat | small, wide, large | wide: the arc beside the words, the modes; large: a bigger arc, a big setpoint |
| graph, forecast, list | all four (a solar forecast small and wide) | its height and length, its hours or days, its items |
| button | small | |
| text | the whole width | |
| energy, activity | all four | energy: wide today, large the last 24 hours; what happened: its entries |
| clock | small, wide, large; with other places, the whole width too | wide: the day's whole name, or the places beside the time; large: bigger, the places under it; the whole width: the places in a row; a small card shows two places |
| filter | all four, each of its tiles' | as a device's tile |
| rain radar, map | wide, large, the whole width | the map's size |
| floor plan | large, the whole width | the floor's size: its lamps need room to be touched |
| web page | wide, large, the whole width | the page's size |
| picture | large, the whole width | the picture's size: what stands on it needs room to be touched |
| made by others | those its document names | what its maker draws at each |
| camera | all four | the picture's size: at the whole width 16 to 9, 480 px high at most; on a narrow card its age stands under its name |

**Rows of a card** (`home/cards/rows.tsx`): next up, what is due today,
chores, a list and what happened show at least the rows of their size and,
where a taller neighbour leaves the card more room, as many as fit into it,
up to 20, then "6 more" for the rest (what happened has no end to count). A
card that names a number ("Items shown") shows no more than that. The grid
gives the height and the rows follow it, never the other way round: the
further rows are in a box of the room that is left (`.card-further`:
`contain: size`, `flex: 1 1 0`), which adds nothing to the card's height but
the line "6 more"; they are measured before the page is painted, and again
when the box changes its size. On a phone a card has its natural height and
shows the rows of its size.

**A floor's card** (`home/cards/plan.tsx`: a chunk of its own, 8 KB with its
styles, with the floor's drawing it shares with the Plan page, 41 KB):

- **The drawing** is the Plan page's own (`plan/Floor.tsx`: rooms, areas,
  sunlight, furniture, walls, doors and windows, the dark of the night, the
  lights' glow), cut to what is drawn of the house (`bounds` and `fitted` in
  `plan/model.ts`), so that it fills the card. At night the rooms darken,
  not the card. A lamp whose reach the plan does not say glows 3 m, always
  within its room. Texts, compass, rooms' names and other devices are the
  page's alone.
- **A lamp** is a button of 20 px that a finger reaches within 44: a tap on
  the drawing switches the nearest lamp within 22 px as a tile does (at once,
  asking where its kind asks, undone when it fails), and a tap on anything
  else opens the Plan page on that floor. A lamp that does not answer is
  dashed, and a tap says what to do, as its tile does.
- **Its line** (`plan/says.ts`): what is wrong first ("Water: Kitchen"),
  then the lights on, of every lamp of the floor, drawn or not, and the
  rooms where someone is, by an occupancy or a people sensor, never who.
  Wrong are smoke, carbon monoxide, water, and a door or a window open while
  an alarm panel of the home is armed, counting down or going off. Each is
  marked in red in its room, where its sensor or its door is on the plan,
  else in the room's middle.
- **Which floor** (`plan/floors.ts`): the one its sheet names, or the one
  looked at last, kept in the browser and shared with the Plan page. On a
  card with a floor of its own, a floor picked below shows until the card is
  drawn anew. The plans are read once for every card that shows one, again
  when the home's places change (a plan saved elsewhere sends them), and let
  go when none is shown.
- **Who sees what** is the Plan page's: a room or a device the person may
  not see is not on it, a floor not theirs has no card and leaves no gap.
  With no floor drawn it says so, and leads whoever may draw one to the Plan
  page; the gallery says the same in its place.
- The line, each lamp, each glow and each dot read their own values, so a
  value that changes draws those again and not the floor
  (`tests/plan-card.test.mjs` counts them). One timer a minute moves the
  daylight of every drawing.
- A keyboard and a screen reader have the floor's name with its line as a
  button that opens the page, then the lamps as a list of switches, each with
  its name and its room, then the floors; the drawing is hidden from them. On
  a wall panel the Plan page opens over the panel's own screen, as a device
  does.

### Web pages on a card

The card `web` (`home/cards/web.tsx`, a chunk of 1.8 KB) shows a web page.
The app's page may frame only its own origin (the content security policy's
requirement, above), so it frames `/frame.html`: a page of HomeSM's without a
script, whose own policy may frame `http` and `https`. The web page goes into
that one, in a sandbox: it runs, may open a window of its own, and cannot
move HomeSM to another address or open a dialog. It is told nothing, not even
the home's address (`referrerpolicy`). `/frame.html` is the only file of the
UI that may be framed, and only by the app itself.

Above the page stand the card's name, else the site's, and a button that
opens it in the browser, always: many sites refuse to be shown inside another
page, and no browser says so to the page around it. The sheet says that too.
What would stay blank is said instead: an `http` page while HomeSM is open
over `https`, a page of HomeSM itself, and any page inside the phone app,
whose link reaches nothing but the home.

### Pictures with devices on them

The card `picture` (`home/cards/picture.tsx`, a chunk of 1.8 KB and 2.4 KB of
styles): a photo of a room, a drawing of the garden, a plan of one's own. What
stands on it is placed by its middle in percent of the picture, so it stays
where it was put at every size: a device as a round button, which is its tile
(its state's colour, what a tap does, held to open it, its name and state for
a screen reader); a value in words, live; a button that opens a page or runs
a routine or a scene. A device the person may not see is not there.

Its sheet has the picture itself to arrange on (`edit/options-picture.tsx`):
what is added stands in the middle, or at the first free place around it, and
is dragged to its place, by touch or mouse, or moved with the arrow keys
(1 percent, 5 with Shift); a tap picks it, and its choices stand below. A
device that is gone is marked there, to be taken off.

### Cards people made

The card `marketplace` shows a [card someone made](../contracts/cards.md)
(`home/cards/marketplace.tsx`, a chunk of 5.5 KB): its page in a sandboxed
frame, one channel to it (`MessageChannel`), the state sent whole when
something of it changes, once for each picture the browser draws at most, and
its commands sent by the one command path. The gallery lists the cards that are
here under "Made by others", and the sheet (`edit/options-made.tsx`) asks for
the devices and settings its document names. The script a card starts with is
the core's (`crates/homesm-core/src/cards/card.js`). A card that fails, or is
gone, says so only while the screen is arranged.

### Pages made by others

A [shared page](../contracts/pages.md) is installed from the marketplace and
becomes a page of one's own when it is added. All of it is in
`home/edit/shared-pages.tsx`, loaded when one of its dialogs is opened; what it
draws is worked out in `home/edit/shared.ts`, without the page.

- **Adding one.** While the screen is edited, "Pages made by others…" stands
  beside "New page" when there is one, and for an administrator at home always,
  with the way to the marketplace. The marketplace asks the same right after
  an install, and has "Add it to my home screen" on the item's page: outside
  editing the page goes to the person's own screen and is saved at once, once
  their screen was read. Each blank is one choice, by the name its author gave
  it: what its cards can show, the devices of the blank's kind first and the
  others under "Others that fit". It is chosen already when one alone is of the
  kind, or one alone fits. "Leave it out" takes the cards that need the blank
  with it.
- **Sharing one.** "Share this page…" among the page's tools, for an
  administrator at home. The dialog has the page's name, what it is for, a name
  for each blank, which begins as the home's own name for it, and the words on
  its cards; names take Latin letters. It lists what is left out in one
  sentence a kind. "Check the page" goes on to the Share dialog of every item
  (`settings/Share.tsx`), which sends the page's document instead of an id.
- **Before it is installed** the question draws the page small, its cards in
  their sizes with their types' icons, and says what one chooses, the sites it
  loads web pages from, and the cards of others it needs.

### Pages an AI assistant drafted

A person's AI assistant may [draft a page](../contracts/mcp.md#drafts-of-pages)
for them. All of it is in `home/Drafts.tsx`, a chunk of its own, loaded once a
page waits: `GET /people/{id}/screen` says so at the start (`drafts`), and the
topic `screens` with the owner `drafts:<person>` afterwards.

- **On the home screen** a card under the badges names each page that waits,
  why the assistant made it and which assistant it was, with "Look at it". It
  is the person's own: a wall panel and the Kids view show none, and while the
  screen is edited it is away.
- **The page `/page-draft/:id`** draws the cards as the home screen does, live:
  what is tapped happens. Above them stand the assistant's name and why, the
  routines and scenes a tap runs, by their own names, since a card may be
  called anything; how many cards show only at certain times and not now; and
  how many are left out because their device or room has gone.
- **"Add to my home screen"** puts the page on the person's own screen as
  "New page" does (`pageAdd`, `home/edit/ops.ts`), saves it, deletes the draft
  and opens the page. When it cannot be saved the screen stays as it was and
  the draft waits on. **"Delete"** asks once.

**A card shown only when …** (`home/when.ts`, in the first load): a card
can carry a condition, chosen in its sheet under "Show it": always, while
someone is home or nobody is, everyone at home is asleep, a visitor is
here or the home is on holiday (the household, `state/presence.ts`; for a
visitor, who does not see it, such a card is not shown), after sunset until
sunrise or in daylight, or while a value of a device is above or below a
number, or is a state (on or off, open or closed, a word of its list).
With "More options" (below) a condition is all of or any of several
tests, one group inside another at most and 5 tests in all, and more
tests: the time of day and the days of the week (the home's time zone; a
time across midnight counts as the day it began), the home's mode, the
person looking or a group they are in (`Session.groups`), and the screen:
a phone (narrower than 600 px), a wide screen or a wall panel. The same
conditions show and hide a room's or a floor's section, a page (its tab
too) and each badge. It is worked out in the browser from the live
values; the sun's state comes with the system (`System.sun`), which is
read again at the next sunrise or sunset by a timer set to that moment,
and the time conditions shown are looked at again by one timer set to the
next moment one of them changes (an hour at most, which also catches a
change of summer time), so nothing polls. A card whose condition does not
hold is left out of the grid; while editing it is there, faded, with a
filter mark instead of the pencil, and its sheet says that it is not
shown now; a room or a page whose condition does not hold is faded while
editing. Without the home's location the sun's conditions hold; a value
that is not known does not.

**What a tap and a hold do** (`home/act.ts`, in the first load): a card
may say what a tap and a hold (550 ms, let go when the finger moves) do
in place of its own: switch (its own: a tile switches its device, or does
what its tile does; another card opens what it shows), open the device
(a room card: the room), open a page of one's own, or run a routine or a
scene, which asks first when it commands a protected kind and says
"Started". A tile honours them on its main button, a card in a frame on
its own; a group, a button, a text, a clock, what happened (each
entry its own button), a rain radar (play, and the page), a map, a web page, a
picture (what stands on it) and a card someone made keep their own
tap or have none. A filter card's
tiles take its tap and hold.

**Layers** (`home/layers.ts`, `home/screen.ts`, in the first load). What a
person sees is merged in their browser from the generated screen (every
device's automatic card in its place, by name), the home's layer, the layer
of the group whose screen they follow and their own, as the API says
([the home screen](../contracts/api.md#the-home-screen)): one answer
(`/people/{id}/screen`) brings their layer and those below it. A wall panel
the core knows shows the generated screen, the home's layer and its own
(`/panels/{id}/screen`), whoever is signed in there. Each layer is read as
the kind of screen shows it: its layout for a phone, a wide screen or a
wall panel where it has one (`Screen.screens`), else the rest of it. A
device's own card in its place is named by the device (`d_x`, or
`d_x/<part>` for a device with a card per part); a change of its look, its
size or its values changes that card, and hiding it hides the device's
card. A card a layer adds keeps its own id wherever it moves. A device
that comes takes its place by name among the cards nobody moved, as a new
lamp does; a move whose card it follows has gone is passed over, and the
card stays in its automatic place. Favourites show a device with its own
card from its place, and cards of their own, of any type at any size.

**Editing** (`home/editing.ts`, `home/edit/`, a chunk of 60 KB and 6 KB of
styles, loaded when "Edit" is tapped). Phone first, by tapping:

- Every card becomes one button with a pencil that opens its **sheet**: the
  card as it will look, its size as small pictures of the grid (the sizes
  that draw its type differently, above), "Show
  as" for a device that can be a forecast, a player, a thermostat or a
  list as well as a tile, what it shows (a device card's values in order,
  the first marked as the main one, each moved earlier or later or taken
  off, and below them every value of every part of the device, grouped by
  part, each with its reading now, to tick, a total also as what it counted
  today; without a choice of its own the card's usual values are listed,
  and "Back to the usual values" returns to them; a room's four lines; a group's kind; a graph's value
  and how far back; a gauge's value and ends; a forecast's hours or days and
  how many, and a list's number of items, each with how many its size has
  room for (a forecast's from the width its card has on the screen behind
  the sheet) and, when that is fewer than asked for or than there are, the
  size with room for more ("Make it large"); a routine or scene; a heading,
  or a note and its title; an energy card's device or the whole home;
  what happened where, and how many entries), when it is shown, its name
  on the screen,
  earlier and later, a star, **Move to…** (another room or floor, a page,
  the favourites: a device's card goes to a page or the favourites only,
  as it is in its device's room), **Duplicate** (any card but a device's
  tile, the copy right after it), the pages it is on, and hide (a device's
  own card, or a card of the home's) or remove (a card of one's own). It
  ends with **More options for this card**, which turns the bar's switch
  on and scrolls to the card's extra group.
- **Favourites** while editing have their place even when there are none
  ("Star a card, or add one here"), with "Add a card": a card of any type,
  at any size, with all its options; a device added there is starred,
  shown with its card from its place, and its sheet says so ("Shown as it
  is in the living room"); a change to it there (its size, its values,
  when it is shown) makes it a card of its own among the favourites.
- "Add a card", last in every grid, opens the **gallery**: suggestions for
  that room first, each drawn as the card it adds, at the size it is added
  at ("Lights in the living room", "Living room at a glance", "Temperature
  graph", forecasts, lists, the home's energy off a room, routines and
  scenes), then every type with
  what it is for; a type asks for what to show (a device, a value, a room
  and kind, a routine). A card
  for a device of the room that already has its own card changes that
  card's look instead of showing the device twice; "A device" in a room
  brings back a hidden one. The new card's sheet opens.
- Every change shows at once, on the screen and in the sheet's preview, and
  is a step of the bar's **Undo** (50 steps; typing into one field is one
  step). **Done** saves; the answer's `X-Change` puts "Undo" on the toast,
  which undoes the whole edit through the record of changes, and an undone
  screen is read again (`whenUndone` in `state/undo.ts`). Leaving or hiding
  the page while editing saves with a request the browser finishes after
  the page has gone (`keepalive`).
- **Dragging** (`home/edit/drag.ts`, pointer events, no library): a finger
  holds a card for 350 ms to pick it up, so that a scroll, a slider or a tap
  never starts a drag; a mouse picks it up by moving with its button down.
  The card lifted leaves a faint cell and a copy follows the pointer; the
  grid under it opens a gap where it would go, the window scrolls near its
  top and bottom, and letting go puts it there: in its own grid, in another
  room's (not a device's card), among the favourites (shown as a place to
  drop it on while a card is dragged), on a page or onto a page's tab.
  Escape, or a touch the browser takes back, drops nothing. Earlier and
  Later in the sheet stay for keyboards and screen readers.
- Rooms move up and down and hide, and so do floors; "Back to automatic"
  beside a room drops the person's changes there ("Back to the home's" when
  the home's layer arranges it), and on a page of the home's its changes to
  that page. Pages are added, renamed, given an icon from the set (drawn on
  their tab) and removed; a page of the home's is hidden for the person and
  can be shown again. "At the top" turns the status lines on or off and
  each badge, and the badges chosen are dragged into their order (or moved
  with Alt and an arrow key); it turns the rooms as cards and "Often used
  now" on or off. A room's own page has "Edit" too. Outside editing that page
  says the room's name once, as its title, with the status line under it, and
  its cards follow without a heading.
- **More options** (`home/edit/moreLoad.ts`), a switch beside Undo, off
  until the person turns it on, and theirs in every browser (kept with
  their menu, `Menu.more_options`). On, the bar says "Editing with more
  options", and the editor offers more (`home/edit/more.tsx`, a chunk of
  15 KB loaded when it is on): at the end of each card's sheet a group
  with when it shows (its conditions as rows: what each tests, all of or
  any of them, a group of them inside, "Add a condition", whether it holds
  now), what a tap and a hold do, a filter card's kind, place and state
  with how many fit now and **Make it fixed** (its tiles of now become
  device cards of their own where it was, one step of Undo), and a
  graph's other values (up to 3, of its unit); "Devices that fit" (the
  filter card) in the gallery, with ready ones for the place: lights on,
  open, low batteries, not answering, each kind there; beside each room a
  button for when it shows and its status line; a page's "When it shows";
  and "When the badges show" at the top. It changes only what the editor
  offers: never what the screen shows, never what anyone may do.
- **Screens for others** (`home/edit/reach.tsx` with `reach.css`, a chunk of
  6 KB loaded with more options for an administrator), a row of the bar:
  - **For: …** ("Edit the screen for…"): one's own, everyone's (the home's
    layer), a person, a group or a wall panel the core knows. The screen
    then shows and edits that one's layers (`editingFor` in
    `home/screen.ts`), the bar says how it differs from the home's, and
    Done saves it and goes back to one's own; turning more options off does
    too. A wall panel's is edited as a wall panel sees it.
  - **Copy from…**: another's layout (the home's, a person's, a group's, a
    panel's own layer, for this kind of screen) in place of the edited one,
    one step of Undo.
  - **Its own layout on phones** (on wide screens, on wall panels): the
    edited layer gets a layout of its own for this kind of screen, a copy
    of the rest as it is now, and changes made here go into it; pressed
    again (asked first), the kind shows the same as the others again.
  - **A ready-made page…** beside "New page": a page of filter cards that
    fill themselves, with its icon: each floor (a card per kind of device
    on it), security (what is open, then locks, alarms, sirens, smoke and
    water, cameras, doorbells, garage doors and gates, the kinds the home
    has), energy (the home's energy card at the whole width, plugs that are
    on, meters, chargers, the grid), batteries (low ones, then devices that
    do not answer). No headings between them: the grid fills gaps with
    smaller cards, so a heading would not stay above its tiles. One step
    of Undo; changed afterwards like any page.
- **The group a person follows**, on their page for an administrator, once
  a group has a screen or with more options (`people/PersonPage.tsx`):
  "Follows the screen of": the first of their groups with a screen of its
  own, one of their groups, or none, the home's
  (`PUT /people/{id}/screen/group`, `api/panels.ts`).
- **Menu presets** (Settings › Menu) may hide "Edit" (on the home screen,
  a page and a room) and "More options" (the switch; the editor then
  offers what it offers without it) for the groups and people they are
  given to (`Menu.not_shown.home_screen`, `homeScreenHides` in
  `state/menu.ts`). Nothing is refused: it only hides. Off,
  everything set up with it is said in a sentence where it is
  (`home/edit/summary.ts`): "Shown on weekdays from 7:00 to 9:00 and on a
  wall panel.", "A tap opens Bedtime and a hold runs Good night.", "Its
  status line: …", and a change made without the switch keeps it.
- Every change goes into the edited layer, the person's own unless an
  administrator chose another's (below), and keeps only what differs from
  the layers below (`home/edit/ops.ts`): a card changed by its id, the cards
  added, the fewest moves that give the order shown, what is hidden or shown
  again; so a room keeps arranging itself where the person did not move
  anything, and their screen keeps following the home's. Where the layer
  has a layout of its own for this kind of screen, the change goes into
  that layout; while "More options" is off the bar says so in a sentence
  ("Phones have a layout of their own here."). The bar says when
  it differs ("Your screen differs from the home's in 3 places"), with "Use
  the home's", which drops the person's layer; an administrator can make
  the home's and their own everyone's (`/system/screen`, as one layer). A
  device's page has a star too.

**Often used now** (`home/Often.tsx`, a chunk of 1.7 KB): when a layer
turns it on (`Screen.often_used`), a row after the favourites of the
devices the person uses most at this part of the day (morning from 06:00,
afternoon from 12:00, evening from 18:00, night from 22:00, in the home's
time zone), as the core works them out each night
(`/people/{id}/often-used`, read once a page load); each with its card
from its place, at small size, the favourites left out, up to 4 on a
phone and 6 on a wider screen. The row moves on to the next part of the
day by a timer set to it, and is not shown while editing or on a wall
panel. When no layer says, and once the person has 14 days of activity,
it is offered once ("Show what you use most at this time of day?"), and
the answer, yes or no, is kept in their own layer at once (`home/Offers.tsx`,
a chunk of 1 KB loaded only to offer). It is the person's own choice: "Use
the home's" and "Use for everyone" keep it.

**Rooms as cards** (`home/Glance.tsx`, `Screen.room_cards`): each floor's
rooms as room cards, wide, each opening its room's page, in place of the
rooms' sections; a floor's own devices, "Whole home" and the favourites stay
as they are. While editing each card has its room's tools under it (up,
down, hide, back to automatic), and a tap opens the room's page, editing
there. A home of more than 12 rooms that no layer has chosen for is
offered it once ("Your home has 15 rooms. Show them as cards?"); nothing
switches it but a person, in the offer or in "At the top".

**A device's own icon** (`Device.icon`): its settings on its page, and a
device card's sheet for a person who may configure it, show the icon in
use with "Change icon", which opens a grid of the icons that can stand for a
device (`kit/IconPick.tsx` with `icon-pick.css`, loaded with those chunks),
its kind's first, and closes with a pick: an icon is chosen once. The sheet
saves the choice at once, as the device's setting, with an "Undo" toast;
the page with its other settings. The icon is the device's everywhere it
shows (`deviceIcon`, `iconOf` in `home/model.ts`): its tiles and cards, its
page, the list of devices, a network's devices, new devices and devices
that arrive. A name this UI's set does not have shows the kind's.

**A wall panel** (`state/panel.ts` in the first load, `shell/Panel.tsx`
and `panel.css` a chunk loaded only in that mode). A browser becomes a
panel for a tablet on a wall from Settings › This browser ("Make this a
wall panel", with the page it shows: the home screen or a page of one's
own) or by opening the address with `?panel` or `?panel=<page id>`; the
choice is kept in the browser (`localStorage`), and the address cannot
turn it off. An administrator with more options may also make it a panel
the core knows ([the API](../contracts/api.md#wall-panels)): "Known to the
hub as" one of the home's panels or a new one with a name
(`pages/settings/WallPanels.tsx`, with the home's panels below it, each
with its name, what it starts on, its clock, its PIN and Remove); the
browser keeps its id. Such a panel shows its own layer over the home's,
starts where the core says (the home screen, a page, the Plan page, the
Calendar tab as a family board, or the Energy page), and
reads itself and its layers again when the topic `screens` names it or the
home's layer. The shell shows that page alone: no sidebar, bottom bar
or banners; nothing that leads away from it (editing, "Add a device", new
devices, page tabs, the arrows and links to a device's or a room's page,
drawing the plan); cards of at least 200 px and 136 px high, text a size
larger, icons of 48 px. A card whose tap or hold opens a device, a room or
a page opens it over the panel's screen in a dialog, closed by Back or a
tap outside it, and the energy card's tap opens the Energy page so
([Energy](#energy)); the panel's own page is just shown. The first touch asks
for full screen (a browser allows it only on a touch), and the Screen
Wake Lock keeps the screen on while the page is shown. Once nobody has
touched it for two minutes, the time and the date show large over it
(unless the core's entry for the panel has its clock off), moved on at each
whole minute. **Photos** (`shell/photos.tsx`): when the home has some
([the API](../contracts/api.md#wall-panels)), they show then one after
another, 30 s each, in a shuffled order, and the clock is small in a corner,
another every 10 minutes against burn-in, never the lock's. The next one is
loaded and decoded before it fades in, so that at most two are drawn; one of
nearly the screen's shape fills it (at least three quarters of it still
show), any other shows whole over itself out of focus; one that does not load
is passed over, and with none the clock is large. For a person who asks for
less motion they change without a fade. The core's entry for a panel may have
them off. Administrators choose them in Settings › This browser, "Photos on
wall panels" (`pages/settings/PanelPhotos.tsx`): several at once, each made
smaller on their device first (`home/pictures.ts`). Between sunset and sunrise (`System.sun`) the screen is
dimmed by an overlay, and the clock is a faint red on black, without photos; a tap on either brings the
screen back (at night for a minute) and does nothing else. The way out is
the lock in the corner, held for two seconds, then the panel's PIN when it
has one, typed on large keys, which leaves panel mode and signs no one in
(a wrong one says so; five in a row and it waits a minute), or someone
signing in, which always works: the sign-in form in a dialog (`SignIn`
with `bare`), whose session replaces the panel's. A wrong password leaves
the panel as it was.

## Adding devices

**Navigation.** "Devices" (every device, found by name, each with its room
and how it is connected) and "Networks" are in the sidebar
for people who may configure the home; on a phone "Devices" is in the
bottom bar and "Networks" one tap from it. The technical page of modules
is Settings › Advanced, a chunk loaded when shown (`pages/Modules.tsx`): how
each module runs, for when something does not work. A search above the
list finds a module by each word of its name, the makers and services it
connects, the ways it connects and what its row says. One row each, those
that are on first: what it connects as an icon, its name, what it is doing
(its `detail`, else its devices; while off, the makers and services it
connects, on one line that may be cut), its memory, its state and, for
administrators, on and off. A `detail` is shown as the module or the core
sends it, in English. On a phone a long state takes two lines before the
name is squeezed. Opening a row puts that line, whole, at the top of what
opens, at the row's full width, where a long word such as a socket's path
breaks anywhere, so that a long health text is read to its end; and it
shows its figures (memory against its limit, processor time, restarts in
10 minutes, devices, running since, the version in the advanced view), its
networks and radios one per line with their state, its
last lines, a pairing window, Restart, and the conversations offered
nowhere else: one that adds devices is on "Add a device", one that
reconnects a device on its page, and one that sets up a kind of network or
its channel on Networks, which the row links to ("Bluetooth in Networks");
those of Tailscale, WireGuard VPN and Dynamic DNS are on Settings ›
Connection, which their rows link to ("Set up in Settings › Connection"),
and their rows, switches and messages name them as their cards there do,
in the person's language ("Dynamisches DNS"), not by the core's English
name.

**The Plan page** (`/plan`, `plan/PlanPage.tsx`, a chunk of its own, in
the main menu for everyone) shows each floor drawn from above, with a tab
for each floor and one for rooms on no floor; a link names a floor and a
network to draw on it (`/plan?floor=…&net=…`). It is an SVG in centimetres
(`plan/Canvas.tsx`, over the floor's drawing in `plan/Floor.tsx`, which a
floor's card shows too; `plan/model.ts`, `plan/shapes.tsx`): rooms as tinted
shapes with their names (`plan/names.ts`: in the room, near its middle, clear of
the devices' signs, the texts and each other; one that finds no place there is
left out, the largest rooms served first, and comes with zooming in), hatched areas nobody walks on (a stairwell, a shaft), walls, any corner
rounded, furniture from above, doors, passages and windows cut into the
walls, texts anywhere, turned and in three sizes, and the devices where they are, a light's glow over the floor around it in its own
colour and brightness (as far as its `glow`: small, around it, wide or the
whole room, never through the room's walls), lit in a light's own colour
when on, with what a sensor measures, dashed when they do not answer. From
afar (more than 3 cm to a pixel, as a whole floor on a phone) the devices are
small and their values wait until one zooms in. A door
swings, slides or rolls up; a window may have a roller shutter outside or
curtains inside, drawn across it or gathered at its sides. Each may
follow two devices: a contact sensor draws it open or closed (open in amber,
closed in green, the leaf or the panes turning, the panel sliding, smoothly),
and a roller door's or a covering's motor (a blind, a shutter, a curtain
motor) how far it is closed; a door may also have a lock, a padlock on its
latch side, green locked, amber unlocked, red jammed. Without a sensor a
door is drawn open and a window closed. A skylight (a piece of furniture)
may follow a contact sensor or its blind. With the plan's north set (in the
editor, by 15°) and the home's location, the sun shines in: a beam through
each window and glass door that faces it, in its real direction, longer as
it is lower, fading into the room and kept within it, none where a wall
stands between (a door onto a landing, a window behind the garage), from
`plan/sun.ts` (the sun's place from the time and location) and
`plan/light.tsx`; the compass in the corner shows north and the sun on its
ring. From dusk to dawn the plan darkens (by the sun's height, else by
`System.sun`), and lights that are on glow over it. The card of a radio (a
coordinator, or the SMHUB or SLZB device that has one) or of a device on a
Zigbee, Z-Wave, Thread or Bluetooth network offers "Show its network"
(`plan/network.tsx`): a line from the network's radio to each of its devices
on this floor, green, amber or red by the signal the device last reported
(`signal`: its quality, else its strength, judged by the kind of network:
Wi-Fi good from −60 dBm and fair from −72, Z-Wave from −75 and −88, the
others from −70 and −85), dotted with "n/a" for one that reports none,
dashed and "disconnected" for one that does not answer, the others dimmed,
with how many are on this floor and elsewhere. A network whose radio is no
device of its own (a USB stick, the machine's Bluetooth) starts at the
machine that runs HomeSM when it is placed; one whose radio is reached at an
address and not placed, or not on this floor, shows each device's signal by
it. A device that reports a signal and is on no module's network offers
"Show the Wi-Fi signals": the same for every such device, each line from the
network hub (router or access point) nearest to it on the plan. The lines
say which network and how good the last hop, not the mesh's routes. A
network whose module reads its map (`map`) has "Read who hears whom" in
the bar for someone who may configure the home (`POST
/modules/{id}/networks/{network}/map`): once read, the plan draws who hears
whom instead, a line for each pair on this floor coloured by the worse of
their link qualities, from the radio to the routers and on to the devices
they serve, and the bar says when the map was read, with "Read again"
(the Plan page follows the topic `modules` for it). A sensor that follows
people (`target_position`, such as an LD2450 radar) draws its field of view
faintly, as wide and as far as it sees and within its room, and each person
it follows as a dot that eases to where they are (at most five times a
second) with a trail of the last 3 s that fades; a person outside every room
drawn on the plan is not shown, since a radar sees through thin walls and
what they reflect (`plan/people.tsx`, `styles/plan-people.css`). The trail
is the page's alone: nothing of it is kept. A tap switches a device; a
long press, or a tap on a device without on and off, opens its card over the
plan (`plan/DeviceCard.tsx`): its room, its switch, what it reports most,
"See more" for every value with when, and "Open the device" for its page; dragging or two
fingers move the view, the wheel or a pinch zooms, a button fits it, and
one beside it draws the devices big or small (kept in this browser,
`planIcons` in `state/prefs.ts`). A floor's plan is fitted to the screen
when the floor is opened and once more when its plan has been read, unless
the view was moved meanwhile; a later change of the plan leaves the view.
People who may configure the home edit it: Select (move rooms, walls,
devices; drag a chosen shape's corners; slide a door along its wall;
Delete; a sensor that follows people turned by 15° or 90° the way it faces,
`facing`, with its field drawn stronger and a line that way), Room (a
rectangle dragged for the room chosen, any shape after),
Wall (corner by corner, straight unless Shift, its length shown; Enter or a
double click ends it, Escape stops; inner 10 cm or outer 25 cm), Door and
Window (a click on a wall; wider, narrower, turned the other way; how a door
opens, or a passage with no door; a window's covering and its side; the
sensor it shows, the motor that moves it and a door's lock, from the floor's), Furniture (a piece chosen from its pictures,
the printer, the network hub (a switch, a router, an access point), the mailbox, a bicycle and a motorbike among them, and
clicked into place, then moved, turned by 15° or 90°, made wider or deeper),
Text (a click places it; its words, size and turn beside), Hatched area (a
rectangle dragged, then its corners), and a corner of the room, wall or
hatched area chosen rounded, or every corner the same. A click alone leaves
no undo step. The grid
follows the zoom, 10 cm close up and coarser further out, and corners snap
to it and to other corners. Devices not on the plan yet are listed beside
it, to drag on (a device is on its own floor's plan only: moved to a room of another floor, it leaves the old plan and waits in the new one's list); Undo and Redo (also Ctrl+Z, Ctrl+Y) cover the editing. The
plan is kept by the core (`GET` and `PUT /places/{id}/plan`), saved a
moment after each change and at once on Done or another floor, "Saved on
the hub" said beside the hint; another page's save is read again while
not editing. A floor is drawn on, and said to be empty, only once its own plan
has arrived; one that could not be read says so, with "Try again". A drawing
not saved when its floor was left is sent again with the next, and shown there
before what the hub has (`tests/plan-floors.test.mjs`).

**The Rooms page** (`/places`, `pages/Places.tsx`) shows a card for the
rooms on no floor and one for each floor, in the order the home screen
follows: each room with how many devices it has, and for people who may
configure the home, up and down, renaming (with its floor), and removing an
empty room. A room is moved by dragging its grip, with a mouse, a pen or a
finger (pointer events: touch screens have no drag and drop of their own),
onto a floor and between its rooms: the room dragged fades, the floor under
the pointer is outlined, a line shows where it lands, its name follows
the pointer, the page scrolls near the window's edges, and Escape stops.
Rooms move one at a time; with a keyboard, the arrows put a room in order
and its dialog puts it on another floor. A move is one message ("Kitchen
moved to 1st floor", "Kitchen is on no floor now", "New order saved") with
one Undo that puts back every order it changed; its changes offer no Undo
of their own (`patchPlace` with `noUndo`).

**The Devices page** (`pages/DevicesList.tsx`) shows them by room (at
first: those without a room on top, as they wait for one), by type, in one
list by name, or as tiles; the choice is kept in the browser
(`homesm.devices.view`). A device built into another (a gateway's radio) is
left out unless a search finds it: its device's page lists it under "Built
in", with what it runs as, whether it answers and an update waiting, and
its own page names the device it is in and offers no room. The home's
"do not answer" counts it only while its device answers.

**"Add a device"** (`/add`, `pages/add/`, chunks loaded when opened) asks
"How does it connect?" with a card per way, each with examples: Zigbee,
Bluetooth, Wi-Fi or cable, an infrared remote (only where a module offers
it), an account or a service, something of the home's own. A card is shown
when a module connects that way (`Module.connects`); the cards are a table
in `AddDevice.tsx`, so Thread, Matter and Z-Wave are a row each when a
module connects them. Choosing a way turns on its modules for an
administrator when none runs (without an "Undo" toast: the person did not
ask for a module), and says otherwise that someone who manages the home can
turn it on. The word "module" is not used.

- **Zigbee** (`/add/zigbee`): without a Zigbee network, "Set up your Zigbee
  network" runs the module's conversation whose `purpose` is `network`,
  and its last step leads on to adding a device. With one network, a
  pairing window opens at once (`POST /modules/{id}/pairing` with the
  network): a countdown of three minutes, "Stop looking", and each device
  as it joins (`Device.network`, added since the window opened by the
  core's clock). With several, "Which Zigbee network?" comes first: a card
  per network with its radio, how many devices are on it and its channel;
  the window opens on the one chosen, and "Another network" goes back to
  the choice. Any way of connecting whose networks pair asks the same
  ("Which … network?").
- **Bluetooth** (`/add/bluetooth`): while no radio of a Bluetooth network
  is `running`, what listens is chosen first: the radios with their state
  and the conversations whose `purpose` is `network` (the Bluetooth
  proxies); then "What is heard nearby", the conversation that adds. A
  module with several Bluetooth networks has that card once per network
  that lists the conversation, started for it.
- **Wi-Fi or cable** (`/add/lan`): every adding conversation of the
  modules of the home network is started at once (for an administrator, the
  modules that are off are turned on for it, and turned off again when they
  found nothing and hold no device). Each answers, as the module protocol
  says, with a choice of what it found and "Enter an address"; the UI
  waits for the pushed step (at most 20 s), groups what was found under
  "Found on your home network" by each entry's `group` when it carries one
  (for described devices, the maker of the description that matched) and
  by the module's first brand otherwise, a heading for each module (so a
  description's maker never stands under another module's heading of the
  same name), marks what is added already (a choice whose id is a device's
  `module_device`) and adds one by going on with that conversation and its
  choice. An entry that carries `description` shows that description's
  label before its title, as a brand shows it: "Yours" for one of the
  module's `own_brands`, the item's label with its author for one of its
  `market_brands`, none for a built-in one; the module's text is the
  address and the announced name in quotes. A label in a row is as wide as
  its text. A device found whose firmware is too old (`firmware_required` on
  its entry) is listed under its brand with what the module read of it,
  marked "Firmware too old", and the UI's words below it, without "Add".
  "Not listed? Choose the brand" lists every brand of every such module,
  with a search, and starts that module's conversation; a description
  picked there (the home's own, or one from the marketplace) is answered
  at the module's search step, past what it found: the module opens that
  description's form, with the address the search found for it when it
  found a device of it not added yet. When that module is off, or is not
  working, a person who does not manage the home is told so by the brand
  picked; for a description it is the module that is off, so it is named
  by the module's name.
- **An infrared remote, an account or a service, something of the home's
  own**: the conversations of the modules that connect that way (a module
  that is off is listed with its brands, to turn on), and for the home's
  own also helpers and lists.

**Each device that arrives** (in a pairing window, at the end of a
conversation) is named, put in a room (or a new one, or the whole home) and shown on the home
screen or not, right there (`Arrivals.tsx`). "No" puts the device in the
arrangement's hidden tiles of its room: the person's own arrangement, or
the home's when an administrator adds it. Its card says what it is, so
that identical devices can be told apart: the product as the module names
it (`Device.model`, "TRETAKT smart plug"), and in small print where it is
in its network, when an identifier gives a short form worth showing (the
end of a Zigbee or MAC address, "Address …53:84"; a node's number; an IP
address), and the maker's model code (`model_id`, "E22x4"). The name it
starts with is the core's (" 2", " 3" for the second and third of a
name). A device with the capability `identify` has "Identify" there and
on its page (for a person who may control it): it blinks or beeps for
8 seconds (`identify` with `duration` PT8S), and the button says "Look
for it…" meanwhile.

**Replacing a device** (`pages/Replace.tsx`, a chunk with its own texts,
loaded when first opened) is one dialog from two places, for a person who
may configure both devices: "Replace this device…" in a device's settings,
and "Replace it with a new one" where its page says it left its network,
offer the other devices newest first, with "Same kind" marked; "Put it in
its place" at the end of a reconnect conversation that a different device
answered has both chosen; "Is it
replacing a device?" on a new device's arrival card offers the devices that
do not answer first, then those of its kind. A device of the core's own (a
helper, a list, this machine) is not offered. The dialog then shows the
check (`GET /devices/{id}/replace/check`): the new device, the warnings
(other kinds, other ways of connecting, a device added before today), the
mapping of parts when either has several (a select per old part, its
capabilities beside each part, "Nothing" for none), a line that says how
many uses keep working, and every use grouped by what uses it ("Rule “Hall
light at night”", "The home screen", "What Amy may use"), each with where
("When", "Then", "Card", "Favourite") and what it needs, marked ✓ or ✗ with
why in plain words ("Power — the new one does not measure it"). A new device
in use already is said, with what uses it, and "Replace" is off. Afterwards
the toast says "Hall relay now uses the new device." and "2 rules, 1 scene
and 2 cards keep working. 1 rule uses Power, which the new device does not
measure.", with what the modules could not do, and "Undo". The device's
graph marks the day with a dashed line ("Replaced"), and says below it
"Replaced on 8 Nov 2026: TRETAKT smart plug → Shelly Plus 1"; its page says
so under "About this device", and the activity has "Replaced: … → …".

**Updates of HomeSM** (`pages/settings/AppUpdate.tsx`, a chunk with its own
texts, loaded when Settings › Updates is first opened) is the first card of
Settings › Updates, above the devices' firmware, for an administrator of the
installation, for whom the section is always listed
([API](../contracts/api.md#updates-of-homesm-itself)). Opening it looks for
a new version (`POST /system/update/check`), unless that is turned off
(`automatic`); every change after that arrives
on the topic `update`, which the shell follows for such a person, in the
signal `update` (`state/live.ts`). HomeSM only tells of a new version: a
person installs it.

- **The card** says "Version 1.0.0 is installed.", or when an update put it
  there "Version 1.0.0 was installed 2 days ago.", and when HomeSM last
  looked, and has "Look for updates now". A version is named with its commit
  only where the number alone does not tell builds apart: beside another
  build of the same number, or with technical details on.
- **A version on offer** reads "Version 1.1.0 is available", with when it
  was released, its size, "What is new" and "Full release notes", which
  opens their page in a new tab. What is new (`available.changes`) is the
  release's own text, in English, shown as text and never as markup: a line
  that begins with "- " is a point of a list, any other a paragraph, and
  after about ten lines the rest waits behind "Show more".
- **"Update"** asks once, in a dialog that stands on its own: "Update HomeSM
  to version 1.1.0? Downloads 34 MB and takes about 2 minutes. At the end
  HomeSM restarts, and the app is away for a moment.", with "Update" and
  "Not now". The size and the minutes are the core's (`bytes`, `minutes`). The
  button is there where HomeSM installs its own updates (`installs_itself`).
  In the Android app "Download" takes its place, which opens the new file's
  address (`available.download`), with the line that Android asks before it
  installs it. A developer's build (`installed_as` `unknown`) only tells.
- **While it installs**, "Downloading version 1.1.0…" with a bar and "12 MB
  of 34 MB", then "Unpacking", "Backing up your home", "Restarting": the
  page then waits for HomeSM as after a restore (`waitForRestart`) and
  loads again with the new version's own files.
- **An update that failed** stays on the card: that the version was not
  installed and nothing changed, why, in a sentence for each `reason`, and
  the core's own words with technical details on. The version is offered
  again below it.
- **Why nothing can be offered** (`problem`): HomeSM was started with
  updates turned off, it could not look just now, or the list of releases
  did not pass its checks.
- **The channel**: Stable, Beta or Development, each with a sentence.
- **"Look for new versions automatically"**: whether HomeSM looks once a day
  and when this page is opened, which it says while it is on. With it off,
  "HomeSM is up to date." is said
  only within a day of the last look; after that the card says just when
  HomeSM last looked.
- **The notice.** While a version is on offer and none is being installed,
  an administrator of the installation sees "Version 1.1.0 of HomeSM is
  available." on every page but this one, with "Show", which opens Settings
  › Updates, and a cross, "Later", which puts that build's notice away in
  this browser (`homesm.update.later`). An update that failed comes first,
  as a warning: "Version 1.1.0 of HomeSM could not be installed. Nothing
  changed." It stays until Settings › Updates has shown it in this browser,
  or its cross closes it (`homesm.update.seen`, the update's time).

**Firmware updates** (`pages/firmware.tsx`, a chunk with its own texts)
appear only where a module updates firmware: a device with
`Device.firmware` has a Firmware card on its page, for everyone who sees
it, and Settings › Updates is listed while a module offers `firmware` or
a device is too old for its module, and always for an administrator of the
installation, who finds HomeSM's own update there
([API](../contracts/api.md#firmware-updates)).

- **The card** says "Installed: 1.2.3" and when updates were last looked
  for, with "Look for an update" for a person who may configure the
  device. An update found reads "Version 1.3.0 is available", the maker's
  words and a link to their page when given, then what installing it
  means, a sentence a line: how long it takes ("It takes about 25
  seconds", or "It can take a while"); for a battery device that sleeps,
  that it updates when it next wakes up, which can take hours; that the
  device restarts at the end and cannot be used for a moment; to keep it
  switched on (`keep_powered`); that it may leave its network and have to
  be added again (`may_unpair`); and the download's size. "Update to
  1.3.0" asks once more with the same sentences. A device of a protected
  kind says that only someone who may use locks and alarms can update it.
- **While it runs**, everyone who sees the device sees "Updating to 1.3.0"
  with "Waiting for the device to wake up", "Getting ready", "Sending the
  new firmware: 45 %" and a bar, or "Installing it; the device restarts",
  and that the page may be left. The person who started it (and an
  administrator) may stop it until it installs; then the core's `409` says
  "The device is installing the update now and cannot stop."
- **The result** stays on the card: "Updated to 1.3.0 (today, 14:05).",
  or "The update to 1.1.0 did not work. The device still runs 1.0.4." with
  the module's words in small print and the offer again, or that it was
  stopped, or that it is not known whether it worked. The device's
  activity has "Firmware updated to 1.3.0" and the other ends, and
  "Firmware is now 1.4.0" for one changed outside HomeSM.
- **Settings › Updates** says what updates are and that HomeSM looks once a
  day, when it last looked and when it looks next, has "Look for updates
  now" (configure for the home), and lists the devices being updated, with
  their progress, then those with an update ("1.2.3 → 1.3.0", each with
  "Update", and a link to its page), then how many others are up to date;
  "Every device is up to date" when none has one, and before anything was
  looked for, how many devices can be updated. A device that waits says
  "waiting for it to wake up". Beside them, under "Firmware too old", the
  devices too old for their module (`FirmwareSummary.too_old`), each with
  its room and link, and "Update it here" when its module found an update,
  else "How to update it". The device list marks a device "Update" or
  "Updating".

**While a pairing window is open on a network,** the devices the network
already had are listed live as they leave it or join it again: "Left the
network: Desk lamp" when its `left_at` falls in the window, "Joined
again: Desk lamp" when its `joined_at` does, or, from a module that gives
neither, when it stopped answering and answers again. Each shows its room,
and one that joined again has "Identify"; neither has a name or room
form. The changes come from the `devices` topic as each one arrives
(`onTopic`), so a short leave and join is not missed.

**A device that does not answer** (`pages/Reconnect.tsx`, with its own
styles; part of the device page's chunk, and a chunk of its own from a
tile) is helped back the same way whatever it is. Its page, and the sheet a
tap on its tile opens (a switch or a tile with a state of its own, where a
tap would act), say "No answer" and why in plain words for the way it
connects: "It may have lost power, or be out of range." (a mains device on
a radio), "It may have a flat battery, or be out of range." (one with a
battery), "It may have lost power, or be off the Wi-Fi." (the home
network), "The service may not answer, or its sign-in may have ended." (a
service). A device that left its network says "Left the network on 8 Nov,
14:03" and "It announced leaving, or was reset."; its header says "Left the
network" in place of "No answer". Then, for a person who may configure it:

- **Waiting for you**, in place of "No answer" and why, when its module
  holds it back for the person (`Device.reconnect` `needed`: something
  about how it is reached changed, such as the certificate a device over
  HTTPS shows): "HomeSM has stopped asking this device, because something
  about how it is reached changed. Reconnect says what changed and asks you
  what to do.", with **Reconnect** and no checklist. Where Reconnect is not
  there, a line says why: to a person who may not change devices, "Someone
  who may change devices in this home can reconnect it."; when its module
  is not running, "Its module is not running."; when the module refused
  the conversation, that it does not apply.
- **Reconnect**, the primary button, when its module offers a reconnect
  conversation for it (`Module.setup_flows` with the purpose `reconnect`,
  for its network) and does not say it does not apply
  (`Device.reconnect` `none`): the conversation runs in the set-up dialog
  (`SetupFlow` with `reconnect`, started with `POST
  /devices/{id}/reconnect`), "It stays the same device, with its name,
  room, rules and history" below the button. While the module waits, the
  dialog shows what the module says to do and "Waiting for it…"; a wait that
  ends without the device offers the module's "Open again" and "Stop". At
  the end: "“Kettle” is back", or, when another device answered, "A
  different device answered" with "“Simulated plug” answered instead of
  “Kettle”. If it is the new one, put it in its place …" and **Put it in its
  place**, which opens "Replace this device" with both devices chosen. The
  dialog stays open when the device comes back during it; the page then
  shows the device as it is, and the sheet "It answers again."
- **Without such a conversation**, or when the module refuses this device
  (`unsupported_command`, also for a device it no longer knows), what to
  check: power (or the batteries), the distance to its network's radio (for
  a radio), the Wi-Fi (for the home network), switching it off and on;
  "Once it can be reached, it answers by itself."; and **Search again**
  where its module adds devices: a pairing window on its network (the network's page,
  `?pair=1`), or the module's conversation that adds devices its way.
- **When Reconnect does not apply** (`Device.reconnect` `none`: MQTT
  topics, a serial line), the same text and checklist, with neither
  Reconnect nor "Search again": searching would add the same device a
  second time.
- "Replace it with a new one" and "Remove it", on its page.

The activity lists "Reconnected" (by the person who did it), "Left the
network" and "Joined the network again" (`network` entries), and the rule
editor offers "a device leaves its network" (`system` `device_left`).
Reconnect conversations are not offered in "Add a device" or on the
modules' technical page: they are started from the device.

**Networks** (`/networks`, `pages/Networks.tsx`) come in two layers, so
that a home with several networks of a kind stays short. The first is a
card per kind of network HomeSM runs, in this order: Zigbee, Z-Wave,
Thread, Matter, Bluetooth, for each kind some module connects
(`Module.connects`, modules that are off included, as `GET /modules` lists
them) or has a network of (`Module.networks` with a `type`, or of a module
that connects one kind of radio network alone).

- **A kind with networks** says how many this home has and how many of the
  home's devices are on them ("2 networks · 6 devices"), one state for
  them all ("Working"; "1 is stopped"; "Needs attention" when one does not
  work; "Starting"), and, when one is shared with other homes, "Shared with
  2 other homes" or "Shared with every home". It opens the kind's page.
- **A kind with none** says "Not set up yet" and, for a person who may set
  one up, a button in the kind's words that fills the card's width under
  its text, its label wrapping where a language's words are long ("Set up
  a Zigbee network", "Set up a Z-Wave network", "Set up a Thread network",
  "Set up Matter", "Start listening for Bluetooth devices"). It starts the
  module's conversation whose `purpose` is `network` at once, turning the
  kind's modules on first when none runs, for a person who turns modules
  on and off (as "Add a device" does), and its end offers "Add a device"
  (Thread's leads to Matter's). Nothing points at "Add a device" while a
  kind has no network: a network is not a device.
- **A person who may not set networks up** (who may not configure the
  home, or a flat's people in a building) sees only the kinds that have
  networks; with none, "Nothing is set up yet" and that whoever manages the
  home can set networks up.
- **Only the devices' networks.** How this machine itself connects to the
  home's network is not a network of devices: it is Settings › Connection.

**A kind's page** (`/networks/<kind>`) says in one sentence what the kind
is for ("Zigbee is a radio network for small devices such as sensors,
buttons, plugs and bulbs, which talk to HomeSM without your Wi-Fi."), has
"Add a device" for that kind at its head, and this home's networks of the
kind as cards: "Zigbee · SMHUB radio 1 · Working · 23 devices · channel
20", and, for one shared with other homes, "Shared with Garden flat (3
devices) and Flat 5 (1 device)": the homes the person sees, each with its
devices on the network where `devices_by_home` gives them, "1 other home"
for those `other_homes` counts, or "Shared with every home". Then, for a
person who may configure the home, "Set up another Zigbee network": the
module's conversation whose `purpose` is `network`, started without a
network, leading on to adding a device (not for Bluetooth, whose
conversation chooses what listens to its one network). In an installation
of several homes, a network set up in a home is that home's alone (the
core gives it, [API](../contracts/api.md#the-homes-a-network-serves)).

A network's page (`/networks/<module>/<network>`), whose back goes to its
kind's page, shows its state, its radios or listeners, each with "Where is
this radio?" for a person who may configure the home (in a building, for a
network the home uses alone, or for the building's administrators; the
room picker devices use, "A new room…" included; `PATCH
/modules/{id}/networks/{network}/radios/{radio}`, with an "Undo"), "It
uses radio channel 20." with "Find the best channel" beside it while the
network runs, when it lists a conversation whose `purpose` is `channel`,
which runs in the set-up dialog for that network, the homes it is shared
with, and "Restart" and "Stop" while it runs or does not work and "Start"
while it is stopped (`POST /modules/{id}/networks/{network}/stop`,
`/start`, `/restart`), for a person who turns modules on and off, or who
configures the home that uses the network alone, whenever its module's
program is connected (`running`, `degraded` and `failing`: a module whose
only radio cannot be reached is `failing`, and that is when its network
needs "Restart"); "Stop" asks first, saying that its devices stop working
until it is started and that its radio is then free; the pressed button
says "Stopping…", "Starting…" or "Restarting…" until the module reports
the end, the others wait, and a failure shows the module's words. Then
"Add a device" while it is not stopped (a pairing window, or the
conversations that add), its settings (the other conversations it lists:
settings, the radio, removing it), "Back up now" for a network the home's
backups keep (an administrator), **"Which homes use this network?"** in
an installation of more than one home, for a person who turns modules on
and off: "Only this home", "Every home" (also homes added later) or
"Chosen homes", a switch per home with this home always among them, each
choice saved at once (`PATCH /modules/{id}/networks/{network}` with
`homes`, with an "Undo"; a home that has devices on it keeps it, and the
page says so), and its devices. Every conversation it starts is for that
network (`POST /modules/{id}/setup` with its `network`). A device's page
says which network it is on, with a link to
it: the network's name and its radio ("Zigbee network · SMHUB radio 1").

A radio's room follows its name wherever the radio is named, on the
network's card and page: "SMHUB radio 1 · Living room · 23 devices ·
channel 20".

**A network's name** is the module's `title` (with its kind before it
when the title does not say it, "Zigbee · Garden"), and is unique: when
another network of the same kind has that name too, its radio follows it,
on its card, its page, the choice of network and the list of devices
("Zigbee network · SMHUB radio 1" beside "Zigbee network · SLZB-Ultima3
radio 1"). Its card then leaves the radio out of the line below.

**Settings › Connection** ("How this hub connects", "How this computer
connects" off an SMHUB, by `System.machine.model`; `pages/Connections.tsx`,
`GET /system/interfaces`, asked for when shown; for people who may configure
the home) lists each cable port, Wi-Fi adapter and mobile-data modem the
core finds, "Cable (Ethernet) · Connected · 192.168.1.72 · 100 Mbit/s",
"Wi-Fi · Connected · Home · Signal good" (good from −65 dBm, fair from −75
dBm, weak below), "Mobile data (4G) · Connected · 10.64.12.7", or why it is
not connected: no cable plugged in, not joined to a Wi-Fi network, not
connected to a mobile network, turned off; with two of a kind, the system's name follows ("Cable (Ethernet)
· enp3s0"). A connection's page (`/settings/connection/<name>`) shows its
state, the Wi-Fi network and its signal or the speed, its IPv4 and IPv6
addresses, its hardware address, its name on the machine, one line saying
that it is changed in the machine's own network settings (on an SMHUB, the
hub's own web page), and the Wi-Fi or cable devices: those of the modules
that connect over the home's network, each linked to its page. The former
addresses `/networks/machine` and `/networks/machine/<name>` lead there.
Last on the page, for administrators of the installation (`BesideSection`,
`pages/settings/Beside.tsx`): **Behind another web server**, a switch, and
**This machine’s own page**, a name and a port or address
([API](../contracts/api.md#behind-a-web-server)). What was given when HomeSM
was started is shown and cannot be changed. The page that is set stands after
the menu's items, in the sidebar and under More on a phone, and opens in a tab
of its own (`shell/OwnPage.tsx`, loaded only where a page is set); not through Remote Link, a tunnel
or the phone's app, nor for another home.
Below them come the connection tools (`ConnectionTools`, `TOOLS` in
`pages/Connections.tsx`): a card for each of **Tailscale** (module
`tailscale`, network `tailnet`, the machine on a tailnet), **WireGuard
VPN** (`wireguard`, network `tunnel`, a tunnel to the person's own
WireGuard server) and **Dynamic DNS** (`ddns`, network `name`, a name kept
pointing at the home's internet address), in that order, each only when
the core lists its module (its program installed). Every card is drawn
alike: the title, its state, a sentence of what it is for, a row with a
plain icon of the UI's own (a globe, a tunnel's mouth, a signpost; never a
product's logo), the network's `detail` as its line and the module's
switch for administrators, the conversations the network offers now in the
module's order, and a line saying whom it is for, linking to Settings ›
Advanced for its memory, messages and restart. A conversation's button
and its dialog's title are the UI's own words in the person's language
(`conn.flow.<module>.<id>`): Tailscale's Connect to a tailnet, Change what
this machine offers on the tailnet, Disconnect from the tailnet; WireGuard
VPN's Set up, Change the settings, Show this machine’s public key, Forget
the settings and keys; Dynamic DNS's Set up, Settings, Update now, Forget.
A conversation the UI has no words for is named by the module's title. The
`connect` conversation is the only one ever drawn as the main button, by
each tool's rule (`Tool.leads` in `TOOLS`). Tailscale's Connect to a
tailnet is the main button while its tailnet does not run (waiting for
someone to sign the machine in, logged out, the sign-in refused): once it
has a node its module offers all three conversations in every state, so
they tell nothing of this. WireGuard VPN's and Dynamic DNS's Set up is the
main button while the network offers no `settings` conversation: nothing
set up, a WireGuard key made here before its form was taken, settings that
cannot be read, or a key or token missing (none after a restore from
another machine, this machine's own given for other settings, such as a
Dynamic DNS token given for another name or user name at the same
provider, a WireGuard pre-shared key kept for another server, a key or a
Dynamic DNS secret whose file cannot be read). While the settings cannot
be read or a key or token is missing, each of the two modules offers Set
up and Forget alone, and Set up replaces settings that cannot be read.
Otherwise the tool has no main button, whether its network runs or
failed (a WireGuard server that stopped answering, a provider's refusal),
and its line says what to do. The conversation runs in the dialog of
`pages/SetupFlow.tsx` (loaded when one is started) with `stay`: its end
has one main button, Close, and leaves the person on the page. The
network's line is the module's own words, in English, as the core passes
them on: the UI does not translate a module's state. The card's title
names its region and describes each of its buttons (`Card`'s `titleId`,
`aria-describedby`), so that a screen reader says which tool a "Settings"
or "Forget" belongs to. The state is Off; while it runs, Connected or Not
connected (Dynamic DNS: Up to date or Not in use) by whether its network
runs, or the network's own state when it failed or starts; and a module
that does not run says why: its state ("Stopped after failures", "Needs an
update") with the core's reason as the line. Off, the line says "Turn it
on, then “Connect to a tailnet”" (Tailscale, naming the button by the words
it carries in the person's language) or "Turn it on, then set it up here"
to an administrator, and "An administrator turns it on" to others. Someone
who may configure the home but not administer it has the conversations and
no switch; someone who may not change settings sees the state alone. A
setup form says "(optional)" once, even when a module's own title says it
already.

**Settings › Remote Link** (`pages/settings/RemoteLink.tsx` with `remote-link.css`,
a chunk loaded with its texts when the section is first opened; for an
administrator of the installation, and not while a linked home is shown) is
the home's Remote Link connection ([API, "Remote
Link"](../contracts/api.md#remote-link)). Its card shows one state at a
time, the state's headline as its title, a sentence and what the person can
do:

- **not linked**: what remote access gives, that it is paid and that
  everything at home stays free, and **Connect this home**
  (`POST /remote-link/link`); above it, why the home is not linked when the last
  link ran out or the account service no longer knows the home;
- **linking**: the link as text, a link that opens in a tab of its own, with
  Copy; its QR code; the
  link code, which the account pages show too; when the link ends; **Open
  the link** and **Cancel** (`DELETE /remote-link/link`);
- **connecting** and **getting the certificate**: a sentence each, the
  address the home will have, and a line that the home tries again when an
  order of the certificate failed;
- **on**: the address with Copy and its QR code for the phone, until when
  the licence is paid, **Manage payment** (the account pages, in a tab of
  their own) and **Turn off** (`PATCH /remote-link`);
- **a payment that failed**: until when remote access keeps working,
  **Update payment**, the address and its QR code;
- **ended**: that the home works as always at home, and **Renew**;
- **turned off**: **Turn on**;
- **not connected**: the reason in a sentence (no internet, the service not
  answering, a licence token the home does not accept, the relays out of
  reach, the home refused, a version too old), and that the home works as
  always at home.

What the relays told the home (fair use near or reached, a newer HomeSM
needed soon) and what the home tells of itself (the licence could not be
renewed for two days) is a notice at the top of the card: `notices` of the
state, each with a text of its own. **Details**, a fold on
every state of a linked home, has the relays with the tunnel to each and a
relay's reason in words, the certificate's end and when it renews, when the
licence token ends, the hub key's fingerprint, the data used this month
against the fair use as a bar, since when the account service has not
answered, and **Remove this home from the account** (`POST /remote-link/leave`),
which asks first and says that the licence stays with the account and is
still paid for. On a page that is itself open at the home's public address,
turning off and removing ask first and say that the page stops answering.
Below the state, on every state, linked or not, the switch **From
outside: post-quantum connections only** (`PATCH /remote-link` with
`post_quantum_only`), with the lines "Browsers that cannot make a
post-quantum connection are refused. Current versions of the large
browsers are expected to make one. HomeSM has not tested them. A password typed over a connection that was not post-quantum
protected may have been recorded. Change it after turning this on."
Turned on from a page whose own connection is not post-quantum
(`Session.post_quantum` false), it asks first: "You are connected without
post-quantum protection. Turning this on signs you out here." The lists of
signed-in devices and of tokens say of each one used from outside
"Post-quantum protected: every connection from outside so far" or "Used
from outside on a connection that was not post-quantum protected".
Below it the switch **Through Remote Link: paired apps only** (`PATCH
/remote-link` with `paired_apps_only`), with the line "A browser that comes
through Remote Link sees only a short page, and browsers connected that way
now are closed; the HomeSM app on a paired phone works as before. Tailscale
and WireGuard are not affected. A browser trusts any public certificate; a
paired app trusts only this home."

**Settings › Phones** (`pages/settings/Phones.tsx`, loaded when first
opened), for everyone: phones with the HomeSM app paired to this home, not
the presence module's phones on the Wi-Fi, as its first line says. It lists
the person's own phones (name, model, when paired, when last seen), each
with **Remove**, which asks first. **Add a phone** shows only where the
page is on the home network (`Session.home_network`); elsewhere the line
"You can add a phone at home, on your home network". Adding shows "Pair a
phone only on your own home network", the code as a QR code drawn by the
core (`POST /qr`) and as text with Copy, and until when it works; when a
phone has used it, "{name} ({model}) wants to be paired with this home as
you", "Does your phone show 123 456?" with the comparison code, the line
"Pair it only if the numbers are the same. If they differ, or the phone says
the code was already used, refuse it and start again.", **Same numbers: pair
this phone** and **Refuse**; when a second device tried the code, "Another
device used this code, so pairing stopped. Start again, and check who is on
your home network." with **Start again** and **Close**; **Stop** ends a pairing no
phone has used. The list and the pairing are the topic `phones`, the whole
of it each time; nothing is asked on a timer. Settings › Signed-in devices
lists the paired phones too, each with **Remove**. On a page whose session
came over the app's link (`Session.linked`), **Sign out** is offered
nowhere, since it would change nothing; in its place under Signed-in
devices one line says "This phone is paired with the home. It is removed in
Settings › Phones." (`tests/sign-out.test.mjs`).

The state is the topic `remote_link`, the whole of it each time, kept in a signal
of the page's module. The page reads `GET /remote-link` once when it opens and
when its tab is shown again (a person back from the account pages), which
is what makes the core ask the account service, at most once a minute; it
sets no timer. The answer to a request never replaces what the event
connection said after the request left. A QR code is drawn by the core
(`POST /qr`) and shown as a picture, as a set-up step's is: no package
draws it. An address is made a link only when it begins with `http://` or
`https://`. When the account service cannot be reached
(`service_unavailable`), the page says so in its own words, with the time
to wait when the service names one.

**Helpers** (`pages/helpers.tsx`, loaded when used): a switch, a choice, a number (lowest,
highest, step, start), a timer (how long), a text (its longest length), a
date, a time of day or both, a button, a counter (lowest, highest, step,
start), a weekly schedule (periods of days and hours, shown as a week of
bars, with hours of its own on days of a type: vacation, days off, public
holidays, half days, school holidays, weekends or workdays, each its own
week, empty for a day it stays off), a schedule from a calendar (the
calendars it follows, ticked; the tags and the words in the title of the
events that count; on while one runs, or a number then and another while
none does, with its unit and a number per tag), a wake-up alarm (whose it
is, chosen once; the time of each weekday with one time for Mon–Fri or
Sat–Sun; what it skips; earlier for early events, how long before and not
before when; snooze, the minutes before the ring, how long it rings and its
notification: `pages/alarm.tsx`, which its device page also shows the
preview of), a group (its kind, then a switch for each part of that kind), and
values worked out from others: sum, average, lowest and highest (only values
of one quantity are offered once the first is chosen), above or below a limit
(with a margin), energy from a power value, a meter that starts again each
hour, day, week, month or year, and a formula, written as in the rule
editor's text view and read back by its parser (the form loads the editor's
chunk, so the editor stays one chunk); and a constant load, for something
HomeSM cannot see that draws power all the time (a fridge), with its watts,
shown on its page as "Draws 40 W all the time (estimated)" beside its energy
card. A helper's page shows its settings
with the form to change them (`PATCH /devices/{id}/helper`; a field that was
set and is now empty is sent as `null`). On the home screen a text, a date
and a counter are tiles with their value (a counter with − and +), a button
is a tile that presses on a tap, a worked-out number is a sensor's tile, and
a group is the tile of its kind, with its kind's icon. A wake-up alarm's
tile, an action tile, says its next ring and why ("Mon 06:45 · early
event", "one skipped"), or "Ringing" and "Snoozed until 07:09" in words,
with Skip next (Ring next once skipped), and Snooze and Stop while it
rings; its device page has the same. The first load carries only the tile
and the capability's names, at most 1.6 KB more than the 373,171 B before
them (it is 1,592 B more; `FIRST_ALARM_GROWTH` in
`scripts/size-report.mjs`): its words and buttons come with
`controls/wake.tsx`, loaded with the first one shown. A notification answered elsewhere (an alarm stopped on
another device, or by itself) closes its toast. A conversation is drawn step by step:
a form from the JSON Schema subset of the module protocol, a choice (answered
as `{"choice": id}`), progress (the next step arrives on the event connection
as `{"type":"setup"}` when the module moves on, such as after a press; a step
pushed while an answer is on its way wins over that answer's progress step;
after a minute without one the person may ask again), done and error (Back
answers `{}`, as the module expects). A string field is a line, a hidden
one for `format` `password`, and for `multiline` a text area
(`TextAreaField` in `kit/kit.tsx`, class `input-lines`): 10 lines high in
the fixed-width font, without spell checking, correction or capitals of its
own, wrapping within its width (a long key breaks anywhere) and scrolling
inside itself, so that on a phone 360 px wide the page never scrolls
sideways. Its line ends are sent as typed. Once the module has the answer
(a step came back), the text and every `password` value are cleared from
the form and kept nowhere: the same form again (with the module's problem)
and the form after Back from an error step show them empty, so a secret's
eye cannot show it again. An answer that did not reach the module (no
connection, the core refused it) leaves them in place, with the error, to
be sent again. A
string's `minLength` and `maxLength` are counted in Unicode characters
(code points), as the protocol counts them, and no field carries the
browser's `maxlength`, which counts UTF-16 units and would cut a text with
characters beyond the first plane. The form is checked in the UI's own
words alone (`noValidate`): a field left empty, a number outside its
`minimum` and `maximum` ("At most 60."), a text too short or too long; a
limit is written as the person's region writes numbers ("At most 4,096
characters."), as a module's hint writes it. A `password` field's eye is
named for what it shows, "Show what is typed", since keys and tokens use
it as passwords do. A conversation's end offers Close and, as its main
button, what comes next: the caller's next thing to do (`next`), "See your
devices", or, for a page that started it and keeps the person there
(`stay`), Close alone as the main button.

**A device whose firmware is too old for its module**
([API](../contracts/api.md#firmware-too-old)) is said in the UI's words,
built from `firmware_required` (`TooOld` in `pages/StepParts.tsx`), a
whole sentence each: what HomeSM needs, what the device runs, what to do.
An entry of a choice reads "HomeSM works with this device from firmware
v3.4.5 on. Your device runs v2.7.6. Update its firmware, then add it
again.", below its name and what the module read of it, with the mark
"Firmware too old" and "How to update it" (the maker's page, `help_url`)
when given; it cannot be chosen, and a conversation started from a device
(`pick`) does not choose it by itself. An error step with it shows
"Firmware too old" and "HomeSM works with SLZB-kitchen (SLZB-06M) from
firmware v3.4.5 on. …" (the name and the model, or the one it has) in
place of the module's title and text. A device in the home that is too
old has, on its page and in the sheet a tap on its tile opens (in place of
"No answer"), "Firmware too old", "HomeSM works with this device from
firmware v3.4.5 on. It runs v2.7.6. HomeSM does not use it until its
firmware is updated.", "Update it here" when its module found an update
for it (`Device.firmware.update`; it opens that update), and "How to
update it". A command refused with `firmware_too_old` says "This device's
firmware is too old for HomeSM. Update it first."

**The description editor** (`src/describe/`, at `/add/descriptions`) is
where a person describes an HTTP, MQTT or Modbus device of their own. "Add
a device" and the page of modules open it for the described-devices module's
`describe` conversation, also while that module is degraded (a file of
its own that does not load is fixed there). It lists the person's own
descriptions, files that were not loaded with why, and the built-in ones
to start from, each with the devices that use it (`Device.description`);
it starts a new one or imports a file. The editor has a form for the
common parts (the device, what is asked when it is added, the connection,
the HTTP requests on a timer, the parts with their capabilities and each
value's, command's and event's binding, conversions and the words a device
uses) and a text view of the whole YAML; the form edits the document and
writes the text again (comments go then), the text view keeps what is
typed. Every change is checked at once: the YAML (`yaml.ts`, our own
reader of the subset descriptions use, which refuses several documents
with their line and keeps each value's text as written, with its style
and its place), then the rule of
[how a value is written](../contracts/device-descriptions.md#how-a-value-is-written)
on that text (`written.ts`), before the reader's own reading of a value:
a tag, an anchor, an alias or a merge key, a text that needs quotes and a
number not in plain digits or hex are refused at their line with the field
and the rule's sentence, and where the schema wants only a text, a number,
a truth and any other value the rule refuses with "a text belongs here: put
the value in quotes", so the editor, the
module's check and Share give one verdict on one file; then
[`device-description.schema.json`](../../contracts/schemas/device-description.schema.json)
itself, built into the chunk, then the catalogue and the references the
schema cannot check, every problem with its place. Trying, saving and
removing go through the module's conversation (`flow.ts`, which reuses the
conversation the list was read from, as the module keeps at most eight):
the try's report is the module's text, its device ids shown as names,
its commands named from the catalogue; a change that would stop devices
is confirmed first. Export downloads the text; nothing else leaves the
browser but what Share hands over. The editor's heading is the
description's maker and model; for a saved one whose maker or model cannot
be read as text, its file's name, never "A new description". Under "From
the Marketplace" the page says that changing one makes it the person's
own: "the marketplace's limits on where it may reach then no longer hold
for it. The rules every description keeps still do."

**Share** (`src/pages/settings/Share.tsx` with `share.css`, its own chunk, loaded when opened)
offers a description under "Yours" that is saved with no unsaved changes
(a file of the person's own that the module did not load too, by the id its
saved text names, when no loaded description has that id: `shareTarget` in
`describe/flow.ts`), a recipe of the home's own (one no installed item put in the home), in
the list of recipes, and a card of one's own, in Settings › Marketplace, to the marketplace
([marketplace](../contracts/marketplace.md#sharing-from-the-app)). It is one
dialog. It asks the check once (`POST /marketplace/share`). When something is refused it shows each refusal with
its text and its place, and "Back to the editor" (a place the check could
not find in the text shows no line, and the JSON pointer shows with
technical details only). Otherwise it shows the file with line numbers,
each marked part highlighted on its line and its mark's text under the
line, with the tick "I looked at each marked part" when there is one, and
under it the one button "Open GitHub", the address the core answered,
opened in a new tab; the smaller "Copy the file's text" and "Download the
file"; and one line that says what happens there: sign in, tick one box and
send the form, and a robot checks it and publishes it by itself. The
buttons work once each marked part was looked at. The app asks for no
GitHub name. When the address carries no text, the dialog says to copy the
text first and paste it there; where the browser gives no clipboard (a
home reached over plain HTTP) the text is copied through a selected field
inside the dialog, and when that fails "Your browser did not allow
copying." is said and the text is shown in a box to select and copy by
hand. A value
the rule of how a value is written refuses (`sentence`) is said in the
rule's sentence with its field, the editor's words, in place of the text
of `schema`. A code the
app has no text for is shown in general words with its place. Share in the
editor while there are unsaved changes says to save first. A recipe's
Export, in the list of recipes, downloads the file Share gives; Share and
Export show on no recipe while the marketplace's list cannot be read, and
Share's text for a refused recipe says to change it where it was made.

**Lists** are added there too, and from Lists, with a kind (shopping, to-do,
chores, each with its icon), a name that follows the kind until one is
typed, and a room (the whole home at first). The Lists page
(`pages/Lists.tsx`) starts with **Today** (what is due today or overdue
across every list) and **Mine** (what is for the person, shown when there
is any), five of each and "Show all", each item with its list, its due
date in words and Important first, ticked off there; then the lists by
kind, each with what is to do and due, the home's main list of a kind
first and marked when the kind has more than one. Both follow the topic
`lists` (`lists/todo/store.ts`: `GET /lists/today` once, again at the
home's midnight, and the browser sorts each item that changes into Today
and Mine), so a kind changed in another browser shows at once. A list's page shows its kind and room under its name, and for
someone who may configure it, its settings (`lists/dialogs.tsx`): its kind,
"Make it the home's main shopping list" (or a line saying it is), import and
export, and its name, room and removal on the device's page; for anyone else
a button opens import and export alone (`lists/out/Files.tsx`). Export
downloads the list as a file the core writes, as text for a shopping list
and as calendar to-dos (.ics) for a to-do list or chores, the other format
beside it, and copies it as text for a message; import (for someone who may
change the list) takes a file chosen or items pasted, one a line, and a toast
says how many were added, came back, were on the list already or were left
out; the items arrive on the list's topic. Its items (`lists/ListPanel.tsx`,
also on the device's page) are the items to do in their order, with their
due date or time (marked once it has come) and, when someone else added it,
that person's avatar (a wall panel's or a rule's sign), and below them the
ones done, the last ticked off first, each with who ticked it off and when,
small. Add an item (a date, and a time if wanted): the field suggests what
the list remembers (a `datalist`, read once when the field is first used),
and a text the list has ticked off comes back to do ("Milk is back on the
list"). A shopping list has its own view (`lists/shop/ShopView.tsx`,
chosen by ListPanel): "I'm going shopping" (a sheet with the household's
people to tell, ticked; then a banner, "You're shopping" with "I'm back",
or "Amy is shopping" for everyone else), Sections, the add field, the items
to do under their sections in the list's order (each with its icon on its
colour; a section with nothing in it not shown, items in none under Other
at the end), each with its quantity on the right, whom it is for and who
added it; the grip moves an item within its section or, dragged, into
another; the item's sheet has its text, its quantity with − and + (for a
count: a quantity that starts with a whole number below 100), its section,
whom it is for and its due date. Sections (`lists/shop/sheets.tsx`): each
with its name (the usual ones in the reader's language until renamed), an
icon and a colour from a grid, up and down, remove; never two of one name,
said under the row; "Use the usual sections". The add field
(`lists/shop/AddField.tsx`) is one field: as the person types it offers the
items on the list that match (from the beginning of a word, without
accents), then those ticked off, then what the list remembers, each with
its quantity and section; Enter adds what is typed, a tap or the arrow
keys and Enter take an offer, which brings it back. It reads (`read.ts`) a
number with a unit first or last as the quantity ("2 kg flour", "milk 2
l", "3×"; on a shopping list only), today, tomorrow, the day after, a weekday, a date as the region
writes it ("22.11.", "11/22") and a time ("17:00", "5 pm", "17 Uhr") as the
due date or time, and "@Amy" as the person it is for, each as a chip with
×, which keeps those words in the text; on a shopping list a chip says the
section it goes to (where the household put it before, else the starter
words of the person's language, `words/<language>.ts`, a few KB each and
loaded when the field is first used, else Other) and changes it. Tick it off, tap it to change its text or due date or to remove it
(its sheet says who added it and ticked it off, and when), move it by its
grip (dragged with a mouse, a pen or a finger on pointer events, or with
the arrow keys, Home and End), and remove everything that is done. A tick,
a removal and "Remove what is done" are confirmed with Undo, which asks the
core to take it back. On a wall panel the core knows, what is added and ticked
off is the panel's. The page reads the list once and then follows the topic
`list:<id>`. A to-do list and a list of chores have their own view
(`lists/todo/TodoView.tsx`), with the same add field ("@Mia" says whom
it is for): in a to-do list, what is Important first,
marked by a flag and a bar as well as its colour, each item with its due
date in words in the person's language ("Today", "Friday", "3 days ago",
"16 Nov 2026", with its time; late ones marked with a sign and a colour),
how it repeats in a sentence ("Every Monday and Thursday", "2 weeks after
it was done"), who it is for (an avatar) and a sign for a note. A list of
chores shows today's chores (to do and due by today or without a date, and
those done today) by part of the day, morning, afternoon, evening, then any
time, large to tap, each with its icon or emoji; the later ones folded
under "Later"; above them each person's progress through their chores of
the day ("2 of 3", a bar, "All done"), and when a tick finishes someone's
chores of the day, a short celebration ("All done for today, Mia!", a
burst that stays still for those who ask for less motion). An item for
several people shows each person's avatar, a share each ticks off. A
repeating item ticked off stays in its place, ticked, with its next time
("Next: Tomorrow"), and Undo puts its date back. On a wall panel, a tick
of a chore asks "Who did it?" with the household's avatars, those it is
for first, or "Someone else". Tapping an item opens its sheet
(`lists/todo/ItemSheet.tsx`): its text, its emoji (chores: a row to tap,
or one's own), its due date and time with Today and Tomorrow, how it
repeats (every day, week on chosen days, month or year, every so many, or
so long after it was done, said in a sentence; a repeat by the calendar
without a date starts today or on its next weekday), who it is for
(anyone, one person, each of them, with the household's avatars), its part
of the day (chores), Important, and its note, read from the core when the
sheet opens, whose addresses are listed as links that open in a new tab.
Only what changed is sent.
**More options** on lists (`lists/more/`) is the person's own switch of
A52, the home screen editor's: "More options" under a list's page for
whoever may change its items, and in its settings with a sentence of what
the list has set up ("Set up with more options: 2 stores."). What it set
up is drawn for everyone, on or off (`more/marks.tsx`, with the views):
an item's steps ("1 of 3"), stars, tags, whose turn it is ("Amy this
week, then Bo"), its photo small beside it (a tap shows it large) and its
price on the right; a list's saved views as tabs above its items ("All",
then each); on a shopping list a chip with the store whose order the
sections follow (chosen there, else the trip's) and the running total
("Still to buy", during a trip "In the cart: €3.59 of €27.86", in the
home's currency of its price of energy, else as a plain amount, in the
person's number format); on a to-do list, items kept out of sight until
nearer their date under "Not shown yet"; on a list of chores the stars
and the rewards asked for as the core sends them to the reader (each
person's and every request, with Yes and Not now, for someone who may
configure the list; else "Your stars" and the reader's own requests, with
Take back), then the rewards, two by two, with "Ask for it" once the
reader's stars are there. A wall panel shows no one's stars and no
requests, whoever it is signed in as: only the rewards, whose "Ask for
it" asks "Who asks for …?" with one picture for each child of the home the
panel's person sees, as the wishes card picks them, with no counts and
none greyed out (left out when the home has no child), and a refusal is
said in words, without numbers. "Ask for it", Yes, Not now and Take back
are 44 px targets on a touch screen and on a wall panel. An item's Simple sheet ends with a sentence
of what More options set on it and "More options for this item", which
turns the switch on and brings the group into view. While the switch is
on, its parts load (`more/parts.tsx`, a chunk of their own with their
texts): the item sheet's group, which adds only what changed in it to the
sheet's change (steps with their ticks, read when it opens; tags as
words with # or spaces; "Show it only from N days before its date" on a
to-do list; stars on chores; people taking turns, in the order picked,
each time, day, week or month, said in a sentence; a price on a shopping
list; a photo made in the person picture's editor, square, taken with the
back camera, `PUT` as it made it); a bar above the items with Saved
views, Stores (shopping), Rewards (chores, for someone who may configure
the list) and Templates, each a sheet: views by whom, tags and when due;
stores, each with the list's sections in its order moved up and down;
rewards with their stars and an emoji; templates kept with the list,
those of the household's other lists and a few the UI brings in the
person's language (`more/templates/<language>.ts`: packing for a trip, a
week's cleaning, a party), each added to the list in one tap, and "Keep
what is on the list as a template". Adding a list offers a template to
start from, and "I'm going shopping" a store when the list has some. The
add field reads "#garden" as a tag while the switch is on (`more/tags.tsx`),
a chip that can be dropped like the others.
**The machine HomeSM runs on** is a device like any
other: its page shows the processor, memory, space, temperatures and
running time with their graphs, sizes in kB, MB and GB; Settings › About
links to it. **Settings › About** also says which HomeSM this is: its
version, when it was built and the commit it was built from (`System.build`;
"a developer's build" when the tree had changes not committed), and what it
runs on in plain words ("Windows, 64-bit PC", "Linux on RISC-V"), with the
machine's name where it has one of its own. `packaging/run.sh`, and
`packaging/macos.sh` on a Mac, pass the commit into every build, and the
program's crate (`crates/homesm/build.rs`) keeps it with the time and hands
both to the core as the program starts. Its line "Remote Link" is the licence as the home's Remote Link
connection last learnt it (`System.licence`, which follows the topic `system` and is answered to
a person who is signed in): None, Trial,
Active, Ending soon or Ended, "paid until" the end of the paid period while
that is ahead, and below it the home's public address as a link while the
home is linked; for whoever runs the installation the state leads to
Settings › Remote Link. At its foot, under the line on open source, are links
to HomeSM's own places, the ones in the footer of home-sm.com (`FOLLOW`):
GitHub, YouTube, Facebook, Instagram, X, Telegram and WhatsApp. **The person
who is signed in** is at the foot of the menu, their badge and name, a link to
their own page.

## A program of the administrator's own

A developer module (`Module.developer`;
[running](../running.md#a-program-of-your-own-as-a-module)) is the one
module nobody checked, and the app holds to three rules for it.

- **Its label stands before every word the program wrote.** "Your own
  program, checked by nobody" is an element of its own
  (`pages/OwnProgram.tsx`), HomeSM's words and never built from the
  program's: before its name on the Modules page; before the title of a
  set-up conversation and above every step of one (`mark` of the dialog,
  `pages/SetupFlow.tsx`); in "Add a device" before a name people look for,
  before what its search found, which stands apart from a maker's devices
  that HomeSM found, before a network or a radio it reports and before
  what it says of its state; on a network's card and page under
  Settings › Networks, and before its network's name on a device's page. A
  conversation that sets up a network of a kind
  HomeSM has itself is offered as a card under the label, with the title
  the program gave it; HomeSM's own button and sentence ("Set up the
  Zigbee network") are for its own module alone.
- **HomeSM's own sentences name it by its id.** Where the app says a
  module's name in a sentence of its own, the Home screen's alert for a
  module that stopped, the activity log's "by …" and the rule editor's
  "when a module fails", it says "Your own program (`<id>`)"
  (`moduleName` in `text/names.ts`).
- **Only its own switch turns it on.** "Add a device" and Settings ›
  Networks turn on the modules a way of connecting needs, for an
  administrator; never this one (`mayTurnOn`, `toTurnOn` and `turnOn` in
  `pages/add/connect.ts`, the search of the home network in
  `pages/add/search.ts`). Where a way's only module is such a program that
  is off, the page says that it is off and leads an administrator to its
  row.
- **A program that is away is waited for, not alerted.** Its row on the
  Modules page shows the pill "Waiting for your program" in the tone of
  information (`STATE_TONE` in `pages/Modules.tsx`) and why, in the
  app's words from `Module.waiting` ("Your program is not running: there
  is no socket at {path}.", "... nothing answers at {path}.", "Your
  program closed the connection.", then "HomeSM looks again in {n} s.",
  or "HomeSM looks again every minute." once the pause is a minute;
  `waitingText` in `pages/OwnProgram.tsx`), never the core's English
  `detail`; the Home screen's alerts leave `waiting` out
  (`home/Status.tsx`); and "Add a device" says so on every way such a
  program of it connects, beside the modules of the way that run, under
  its label, in the same words, with no alert (`Away` and `AwayNotices` in
  `pages/add/AddDevice.tsx`). Its brands in "Not listed? Choose the brand"
  carry the same pill and words and open nothing.

## A demo

`System.demo` says that the page shows a demo
([API](../contracts/api.md#a-demo)): a simulated home anyone may open. The
app then reads one more chunk before the home (`demo/start.tsx`), and a home
of one's own never does. Seven rules hold there.

- **Whoever only looks changes nothing.** Every request passes the demo's
  door (`demo/door.ts`, `useDoor` in `api/client.ts`). What the page sends by
  itself (this browser's place, the calendar's watch) is not sent; what a
  visitor arranges for themselves (the calendar's view, the menu, their home
  screen, the temperature's unit) and how far they read a conversation is
  kept in the browser tab (`demo/kept.ts`), apart for each home; a command, a
  scene and the rule editor's checks go to the core, which lets some of them
  pass; every other change is refused by the page at once, with no wait and
  nothing sent. A new request the page sends by itself needs its place in
  the door, or a visitor who only looks is told of a refusal.
- **A refusal is said once, where it helps.** The control shows its value
  again with "Turned off in the demo", and the banner says so for eight
  seconds with the way to a home of one's own. A message at the foot with the
  same words is left out, but in a dialog, which covers the banner, it stays.
  Chat's field may be written in and links the home's things
  (`demo/ChatField.tsx`); from the first letter or link a line says that the
  demo keeps no messages, and Send is refused like any other change. A picture
  is not offered.
- **A page with nothing to show says what it is for.** Updates, Backups,
  Connection, Remote Link and Phones show the feature in a sentence and three
  points, and one line that it is not part of the demo
  (`demo/InYourHome.tsx`); Modules and "Add a device" show what a home of
  one's own connects.
- **The Marketplace is the page itself**, with the list the demo's story
  brought (`state` `ready`); only a demo without one (`state` `demo`) says
  what the page is for. Install, "Add from link", Share and "Read again" are
  there and refused like every other change. What leads out of the demo is
  not: "Share your app", and the page of an author, who is invented. No app
  from a link is installed there, so "Check for a new version" never shows.
- **The banner stays in view on every page**, `--banner-h` high with its gap,
  and what else stays at a page's top stands under it. It names the version
  and, while the visitor looks as someone else, whom. Where the story has the
  child Mia among the people to look as, a switch in it changes between the
  first person and her ("Eva | Kids"), on every page and both ways: Kids opens
  the calendar's view for children, Eva the home screen. It stays while the
  banner says that something is turned off.
- **A demo that starts itself anew takes its visitors along.** The page says
  "The demo starts anew, a moment please", asks `/health` once a second and
  loads again when it answers (`waitForRestart` in `app.tsx`): at the start
  when the answer is `service_unavailable`, and on an open page when its
  connection does not open and the session is answered with a 502, 503 or
  504. A request with no answer at all is the visitor's own network and only
  tried again. A page that slept through it reads `System` when its
  connection opens again, and loads again when `demo_since` is another; one
  that showed a device, a list or a conversation goes to the home screen, as
  the new home has others.

- **A demo's door** ([API](../contracts/api.md#the-door)) shows a page of the
  core's own, not one of the app. An open page whose pass has ended (after 12
  hours, or when the demo started again) meets the code `demo_door` at its
  next request (`errorOf` in `api/client.ts`) and loads itself again, once:
  the door then opens the demo at the same address. A page that meets it
  again within ten seconds of that says that the home does not answer.

**The tour** (`demo/Tour.tsx`) is opened by "Look around" in the banner, and
greets by itself with a small card on the first page of the first visit
(`localStorage`): one tap, another page, and on a phone a touch of the page
close it, and the banner's button stays. At the foot of the open tour a quiet
line says that the people are invented and the pictures made with AI. Each stop is a title, a sentence and a link into the app,
ticked once visited; Next leads to the next one, in the home where it is. A
stop's target is found by what stays the same between two demos: a rule's id,
a device's id within the simulated module, a list's kind, a home's name
(`demo/stops.ts`). Names come in the language the story is told in, the
flat's and the people's too, so they are compared with `said()` of their
English (`demo/start.tsx`), never with the English itself. A stop whose
target is not there, or that the person looked as may not open, is left out,
so the tour fits the small built-in home and one made from a story. From 1200 px it stands beside the page; below that the list
is a sheet that gives way as soon as the page is used, and the stop shown now a
small card, one line on a phone once the page is touched. A small card lies
over nothing that keeps its place on the page, such as Send in a conversation or
Save in the rule editor: it stands above it (`demo/clear.ts`), and on a phone it
is away while something is written.

**See it as** offers the people of `System.demo_visitors`: the cookie
`homesm_demo_as` names one, so each browser has its own, the page opens anew on
the home screen, and the tour says what is different for that person and leads
back to the first one. The banner's switch does the same for the child
(`seeAs` in `demo/door.ts`). The tour's panel stays open where it stands beside
the page; else a small card says what is different, and nothing on the way back
to the first person.

### A demo told in another language

A demo is one home for all its visitors, told in English. Where the story comes
in the language shown (`System.demo_texts`,
[API](../contracts/api.md#a-demo-told-in-another-language)), the page puts its
words in place as they come in, and no page, store or dialog knows of it.

- **What loads it.** Before the first answer reaches a store, `readStory`
  (`demo/start.tsx`) asks for the language's texts, and only when they are
  there reads one more chunk, `demo/words.ts`. In a home that is no demo, in
  English, in a language the story does not have, and when the texts cannot be
  read within eight seconds, that chunk is never loaded and the page shows what
  the core says.
- **Where the words go in.** The demo's door gets a wrapper (`inWords`), the
  event connection a function that every message passes (`tellIn` in
  `api/events.ts`), and `tx()` another for the title of an option the app has
  no text of its own for (`useTheirWords` in `text/t.ts`). The three answers
  that were asked for before (the system, the session, the menu) pass `told()`;
  the same three asked for later, when a start is tried again, come through the
  door and are not told twice.
- **By field, not by look.** `SAID`, `LISTS` and `VALUES` in `demo/words.ts`
  name the fields that hold words for people. A new field of that kind in the
  API needs its place there, or its text stays English in a demo; an id, an
  option, a code or an address is never touched, and neither is a name a rule
  calls something by, or a word it compares.
- **Whole, or not at all.** A text is looked up whole; then as one the home puts
  together while it runs (`{device} is still open.`), the longest first, each
  blank looked up in turn, amounts with the language's decimal sign and days
  with its months; then as names in a row; then sentence by sentence. One part
  without a translation leaves all of it English.
- **What is sent is English.** The wrapper puts the English back into every body
  before the door sees it, so a rule that was only opened goes to its check to
  the letter as the core has it, and what the tab keeps is English too. Two
  English texts with one translation are told apart by the document they came
  in. What a visitor writes stays as written.
- **What does not pass the door is not offered** where the story is told in
  another language (`translated()` in `demo/start.tsx`): the core has its
  messages in English and would find nothing of what is typed in Chat's
  search, and writes a list and a calendar out in English. The file of hours is
  turned in the page (`demo/file.ts`).
- **Another language** loads the page once more, once the browser keeps the
  choice, and only where the story is told in the old or the new one.
- **A text that is added to the story**, or changed there, is shown in English
  until every file of `demo/texts` has it. The core's tests keep the files
  alike, with the same texts and the same blanks; that one is missing in all of
  them only the page shows.

`tests/demo-words.test.mjs` proves the first point before anything else;
`tests/demo-translated.test.mjs` opens the tour with the story's own texts.

### The visitor's city

Where the demo has a list of cities (`System.demo_cities`,
[API](../contracts/api.md#the-visitors-city)), it is set in London until the
visitor chooses their own on the door's page, which asks for it where it asks
for a password; in the app nothing changes it. A chosen one is kept in this
browser as `homesm.demo.city` and never sent with a request. Without one
`homeCity` in `demo/place.ts` asks for the home's own, for its country. What
follows the city (`demo/there.ts`):

- **The map.** Every point of an answer or an event within six degrees of the
  story's home, the zones, the people, the car, an event's place and the home's
  own location, is moved by the way from London to the city, and stays as far
  from the home as it is. What needs the sun asks `sunPlace()`
  (`state/system.ts`), which gives the point before it was moved: the clock is
  London's, and day and night go with it.
- **The public holidays.** In another country the home's layer of public
  holidays, its days' types and Settings › Calendar show the country's own, read
  from the core (`GET /holidays/{country}`) and named in the language shown; the
  whole country's, since the list of cities knows no regions. The layer keeps
  its id, so what is shown and hidden stays. The school's and the family's days
  stay, and so does what the core works out from the British ones: an event
  that skips public holidays skips those.
- **Money and temperatures**, by its country (below).

A visitor from the story's own city loads none of it. It stands next to the core,
before the money and the words. The answer to the system's form is made of what
the page shows, so it is not moved again. `tests/demo-city.test.mjs`.

### The visitor's country

A demo shows its home's money and temperatures as they are used where the
visitor is; the core knows nothing of it. `country()` in `demo/place.ts` is the
one place that says where: the region the visitor chose in Settings › Language and
region, else the country of the visitor's city, else the region numbers are
written as in (`region()`, "Every value through `text/format.ts`"). Where a region
chosen on that page pays with other money or reads another unit, the page is read
once more. The clock stays the home's own: school begins at ten to nine and the
cameras show night when London has it.

- **Money** (`demo/money.ts`). The home pays in pounds. Where another currency is
  paid with, every answer and every event shows its amounts and prices in that
  one, at a round figure for a pound (`POUND`): a story's bill, not a rate of
  exchange. A price a kilowatt-hour keeps as many digits as a tariff there has, an
  amount someone typed the currency's own coins (none in yen, won and forints).
  What is money goes by the contract's names, by the values' units and by a
  rule's number with a unit of money; an object that names another currency than
  the home's keeps it. A new field that is money needs its place in `MONEY`, or
  it stays in pounds. What a visitor types goes back in pounds, and what only
  came and goes back is the very figure it was. Where nobody counts in
  hundredths, a price reads in the whole unit ("0.43 zł/kWh"): the table of
  units has another sign and factor for it.
- **Temperatures** are in °F where it is read (`fahrenheitIn`), until the
  visitor chooses in Settings.
- **The file of hours** (`GET /energy/export`) is a link of the page, so its
  click is taken (`demo/file.ts`): its money and its devices' names are the
  page's.
- A visitor in Britain loads none of these chunks. The money stands before the
  words: a sentence of the home's has its amount turned first, then its words.

`tests/demo-money.test.mjs` opens the demo as visitors of six countries.

## The Calendar tab

The tab (`/calendar`) shows one stream of time items from every calendar
the person sees ([API](../contracts/api.md#calendars)): calendars kept in
HomeSM, synced ones and holiday layers, each item at the person's level. It
is drawn by HomeSM's own code, with no calendar library.

- **Views.** Upcoming (what is coming, day by day; the phone's default and
  the screen reader's view, read 14 days at a time and up to 92 with "Show
  more"), Day with its week strip, Week (the default on a tablet and a
  computer) and Month (a chunk of its own; its density follows its width:
  dots, then bars, then titles); under More options 3 to 14 days, a work
  week (the person's working days, else Monday to Friday), week numbers
  (ISO 8601), a second time zone beside the hours and print. The view, its
  date and the set are in the address (`?view=week&date=2026-11-25&set=family`),
  so a link opens the same; `/calendar/<id>` is one calendar's page, with
  its settings, which a calendar device's page links to.
- **Coming back.** The last view and set are kept with the person's view
  on the hub (`PUT /calendar/view`, at most once a minute), so they come
  back on every device; the tab opens on today unless its address names a
  day, wherever the person browsed to before. While the hub's view could not be
  read, the defaults show and are never saved: a change made then waits until
  it is read, again before the save, and is made on what the hub has. A
  default view the person chose for a size of screen (a phone below 600 px,
  a tablet below 1,024 px, a computer) wins over the last one; with
  neither, a phone opens Upcoming and a larger screen Week.
- **Switching.** What shows is one question on one line, which never
  scrolls sideways: the view chosen (Family, Me, or the person's own), the
  people calendars belong to, each a face with the first name, and the
  button "Calendars" with up to five dots in the colours of the calendars
  shown, and "7 of 9" once some are hidden. A tap on a person hides or
  shows that person's events and changes nobody else; a hidden one has a
  dashed edge, a grey face and a crossed-out eye. The row measures itself (`fitRow` in `CalendarTab.tsx`,
  a `ResizeObserver` on the row and on a line nobody sees that holds its
  parts at their widest): all the names, or, where they do not all fit,
  every person by the face alone, with the name as its tooltip and for a
  screen reader; and a last "+3" for whom there is no room, which opens
  the panel. Below 600 px the people may have a line of their own under
  the view and the button: two lines at most. The choice of view is left
  out while there is only one and nothing is changed; a choice made by hand
  is "Custom" there, until a view is chosen again.
- **What to show.** The button opens a panel (`show.tsx`, a chunk loaded
  when the button is pointed at or focused): under the button from 600 px,
  where the browser places it by the button (CSS anchor positioning) and
  the window is at least 560 px high, else in the middle; on a phone a
  sheet from below. It stays open while the calendar behind follows each
  switch, and scrolls only downwards. It lists the people, the calendars
  and the holidays, a switch on each line, and the whole line is its
  target. A calendar that is one person's alone stands under that person
  and not a second time; one named after them is "Calendar" there.
  "Only this" shows one calendar alone (on hover or focus with a mouse,
  always on touch). A calendar that needs something says so in words. Its
  foot has "Show everything" and "Save as a view" while they do something,
  and "Manage views", where views are renamed, removed and added. Saving
  makes a new view, which is the one shown then, or writes into the one it
  began from. Escape closes the panel, and the focus is on the button
  again.
- **Hidden people** (`choice.ts`, `isHidden` in `store.ts`). An event goes
  when everyone it is for is hidden: Leo's alone with Leo, one for Leo and
  Mia once both are. It is for the people it names; one that names nobody
  is for the person whose calendar holds it, so a hidden person's own
  calendars go with them, and in a calendar of the home or of several
  people for nobody, so it stays: such a calendar goes by its own switch
  alone. A person is on while not hidden and while some calendar that shows
  may hold their events; switched on where none does ("Me" with Mia
  beside), their calendars show and their events wherever they stand. The
  same press again takes any press back. The face beside an event is that
  of the first of its people who is on (`face`): with Leo off, his football
  with Mark has Mark's. Its sheet names everybody, and on paper, which has
  no row to say who is off, it has its first person's. With every switch off nothing
  shows: a line in the calendar says "Nothing is chosen to show." with
  "Show everything" beside it, a wall panel's board and an agenda card say
  the same words, and nothing calls the time free or a day empty: the Day
  view's free stretches and the Kids view's cards of the day and the week
  go. `useItems` leaves the events out, for the
  tab, its Kids view, print, a wall panel's board and an agenda card alike,
  and clashes are looked for among what shows.
- **Views of a person** (`sets` in the contract) are kept on the hub, at
  most 20, with the people they hide (`without`) and whether everything is
  switched off (`nothing`). One that names no calendar and no person shows every calendar,
  those added later too. A person the reader is not told of (a visitor
  learns nobody of the home) has no face in the row, nor on an event's
  sheet; their calendars stand in the panel by their own names. A wall
  panel shows the views of the person it is signed in as.
- **Time and region.** Days and times are the home's zone; a person who
  chose "When I am away, show times where I am" (`times_where_i_am`) sees
  them in the device's zone while it is another than the home's, with a
  chip that says so ("Times in Lisbon · Show home time") and switches back.
  An event written in another zone shows both times ("10:00 New York ·
  16:00 here", a globe beside its title in the grid), and one whose end is
  in a zone of its own (a flight) "Departs 10:00 London · arrives 13:00 New
  York", with the arrival here when that is another zone again; at `busy`
  neither. A day lasts from its midnight to the next (23 or 25 hours when
  summer time begins or ends), and a time summer time skips is the one an
  hour later.
  The first day of the week is the person's choice, else the region's
  (`Intl.Locale`'s `getWeekInfo()`, else `weekInfo`, else a short list of
  regions that start on Sunday or Saturday); 12 or 24 hours too
  ([the person's own way](#the-persons-own-way)). In a narrow column of the time grid an event's title comes first,
  wrapped by whole words: a short event drops its time below 140 px, any
  event below 90 px, and below 64 px its picture gives way too.
- **Several days.** An event over several days, of whole days or of 24
  hours or more, is one bar across its days in the time grid's all-day row
  (a timed one beginning and ending at its hours, "Fri 18:00 – Sun 14:00"),
  with an arrow where it goes on past the days shown; in the month one bar
  in a lane of its own in each week, cut with an arrow at the week's edge,
  a thin line on a phone where a one-day event is a dot; and once in
  Upcoming, on the first day shown it is on, "until Sun, Nov 29".
- **Colour.** Colour is never the only cue: each item has its person's picture
  or initials beside it, else its calendar's initial; an item that is in
  several calendars has a stripe of each colour. Calendar colours are the
  twelve of people, each with a lighter variant in dark mode. An item is a
  soft tint of its calendar's colour with its words in a deeper tone of it
  (4.5:1 or more on the tint); Upcoming's rows are lightly tinted too.
- **Look.** The bar's title is large, in the Month view the month's name
  big with its year beside it. Today's column has a tinted head with a line
  under it and its date in a round badge, the line of now runs under the
  events (none reads as struck out) with a dot at its start over them, and
  today's cell of the month a ring. A public holiday's day is
  tinted (a school holiday's and a vacation's in another tint) in the week,
  the day and the month, with its kind in words under the date, and a dot
  in its colour in their place in a column of 72 px or less, the words
  still there for a screen reader; a birthday's event without an icon of its own
  shows a cake where the views draw it, its title unchanged; on a phone's
  month an item with an icon shows it where others have a dot. A day with
  nothing says "A free day", and Upcoming with nothing says so under a sky.
  Changing the date or the view moves the body in for 200 ms (a later date
  from the end, an earlier one from the start, another view from below),
  transform and opacity only and none for reduced motion, without drawing
  it anew, so the month's keyboard focus stays. Events, people, rows, cells
  and the week strip have their hover and focus states.
- **Adding.** One typed field reads "Swimming @Amy Fri 17:00 weekly 1 h"
  with Lists' reading in its calendar mode (`lists/shop/read.ts`): people,
  a day (also as people shorten it), a time, how it repeats (`weekly`,
  `every 2 weeks`, `every Monday`) and how long it lasts, each a chip that
  a tap drops back into the words, in every language of the app. Enter adds it to the person's default calendar, else the one
  they used last (`last.calendar`, kept on the hub), with "Undo", which
  names the title saved (without the `#` words); the pencil opens the
  sheet with the draft, and the field is empty again once the sheet has
  saved it. A tap on empty time in the time grid opens the sheet at the
  half hour tapped (anywhere from 2:00 to 2:30 is 2:00), as long as the
  person's "A new event lasts"; dragging over empty time chooses its start
  and end in steps of 15 minutes. A mouse shows "+ 2:00 PM" on the half
  hour under it, and the new event's time stays marked in the grid while
  its sheet is open. A person with no calendar they may add to is offered
  one kept in HomeSM first ("An event needs a calendar to live in"): the
  home's for a person who may configure the home, else their own; once it
  is made, the sheet opens in it at the time tapped, and a set that leaves
  it out shows it for now. The line that says there is no calendar to add
  to has "Add a calendar" beside it.
- **Changing.** In the time grid an event the person may move is dragged
  to another time or day and by its lower edge to last longer or shorter,
  in steps of 15 minutes, on the shared pointer helper (a finger holds it
  for 350 ms first). Without dragging, the sheet has its date and time
  fields, "Move to tomorrow" and "+15 min". An occurrence of a repeating
  event asks "this one, this and following, or all"; an event of a synced
  calendar asks first "This event is stored in Amy's Google calendar. Save
  the change there too?", unless the person ticked "Don't ask again for
  this calendar" (`save_without_asking`). A save the account has not
  allowed (`account_write_needed`) starts the account's permission
  conversation (`POST /calendars/{id}/allow-write`) for the calendar's
  owner and saves again once it ends; anyone else is told that the owner
  has to allow it. A change taken by `calsync` (`202`) says that the
  account takes it when it can. Removing says what was removed, with
  "Undo": in a calendar kept in HomeSM the core's own (`POST
  /calendars/{id}/undo`), which brings the same event back, its UID and
  copies too; in a synced calendar the event is written again (the dates
  it left out, its rule, or the whole event).
- **Clashes.** Two events clash when they share a person and their times
  overlap; one ending as the other starts does not. The tab works them out
  in the browser from the items the person was given (`clash.ts`), so an
  event they may not see never makes a mark or a word. An item's people
  are those it is for (at `full`), else those its calendar and the other
  calendars that hold it are for; a calendar of the home that names nobody
  is nobody's. Only busy time counts: an event, not cancelled, declined or
  shown as free, timed and shorter than 24 hours, in no calendar marked
  days off or vacation; tentative counts. An event never clashes with
  itself, its copies or its other occurrences. A clash is a warn sign with
  words, never colour alone: "Clashes with Piano, 16:00–17:00", and for an
  item seen at `busy` "Mia is busy 16:00–17:00", never its title. It
  stands after an event's signs in the time grid (in the event's corner,
  which the narrowest column keeps, and in its label), under an Upcoming
  row's title, on the month's chip (beside the date where the month draws
  dots, and in the day's words: "3 events, 1 clash") and in the event's
  sheet, which lists them ("Mia already has Piano 16:00–17:00"); the family
  board shows none. Adding or moving says so and never stops the save. The
  sheet of a new or changed event reads its people's items (else its
  calendar's) for its time, so that calendars the set hides count too, and
  says under the time rows what it clashes with; a repeating one checks its
  occurrences in the next 8 weeks when its rule is one the repeat editor
  writes (daily, weekly on days, monthly on its day, yearly, with an
  interval, a count and an end), any other at its first
  (`clash-read.ts`). The typed field adds a chip, "Clashes with Piano
  16:00". While an event is dragged, or a new one's time is chosen in the
  grid, that time takes a warn style when it overlaps an item of the same
  person's on screen; "Moved" after a drop, "Move to tomorrow" and "+15
  min" adds "Clashes with …".
- **The event's sheet** says where the event lives ("In Google · Amy"),
  the other calendars that hold it (Also in; a HomeSM event's copies are
  chosen there, up to 5, and stopping one asks; in a trusted calendar the
  sheet says that a change made in a copy is not taken back), its repeat,
  place, people, notes and reminders, as far as the person's level gives
  them: at `busy` an item is "Busy" with its time alone, whatever else came
  with it. A meeting of a synced calendar has no buttons: it says to change
  it in Google (or Outlook, iCloud). An event both sides changed offers to
  bring back the version HomeSM kept. Its place shows with the zone it lies in, on a small map of
  the map's own tiles (loaded when the sheet opens) with "Open in maps": on
  a phone its own maps app, by Apple's `maps:` on an iPhone or iPad (whose
  Safari does nothing with `geo:`) and a `geo:` link on others, HomeSM's own Map elsewhere
  (`/people/map?at=lat,lon&name=`: a pin there, and a card "From the
  calendar" with the place's name and where it is, without the sentence
  that nothing is on the map), never an outside map
  site. A place not on the map (a synced event's address nobody knows) is
  looked up only when a person who may change the event presses "Find on
  the map", which asks the address search and keeps the point they choose.
  Under Where comes the weather there over the event's time (`GET
  /calendar/forecast`, `forecast.tsx`): its picture, the temperatures, the
  rain where there is some and what to take, "🌧️ 9–12° · 4 mm · take an
  umbrella", led by "Weather at home" where the place is the home's (the
  event has no place, or one in the home's own circle). It is asked only
  for an event seen at `titles` or above that has not ended and starts
  within 9 days, each answer kept in memory for 30 minutes; an event
  outside that, or an answer that fails, has no row.
  The form's Where field suggests the home's place and zones (each by its
  name and size: a zone is a circle, which has no address of its own),
  the places this home used before (`GET /calendar/places`; each by its
  text alone, never the event that used it, whose title may be another
  calendar's; one that is a zone by its own name shows only as the zone) and, only with address
  search on, addresses from it after the third letter, saying that the
  typed words then go to Photon through the home. Under More options, the
  event's time zone and, for a flight, the zone its end is in, each found
  by its city as the clock of places finds one (by the city's name in the
  UI's language too, as the clock card's row says), with the offset on the
  event's day; the times in the form are in those zones and say so. The repeat editor reads and writes
  the rule with Lists' `readRule` and `writeRule` (UNTIL a UTC date-time
  for a timed event) and offers the holiday-aware choices of an event kept
  in HomeSM.
- **Icons, stars and lists.** An event's icon is drawn before its title
  wherever it shows; the sheet suggests one from the title's words as it is
  typed (`emoji/words.ts`: about 170 things, in the UI's language; the
  browser's other languages and English are read the first time a title has
  no word of it), and changes it at once in the sheet's head, where the
  icon stands before the title with a pencil on it. The star
  ("Count down in the Kids view") shows as a sign after the title. The
  sheet lists the lists the event links that the person may see, with
  what is left on each; one opens in place, its items ticked there (Undo
  in the toast; a tick stays struck through until the list is closed)
  and new ones added there ("Add an item"; an empty shopping list says
  "Nothing to buy yet."), and a shopping list has "I'm going shopping",
  which starts the trip and tells the family: everyone who lives in the
  home and sees the list gets "Amy is going shopping: add what you need"
  with "Open the list", each at most once an hour (`family`). A list fewer
  people see than the event carries who sees it beside its name, from the
  core (`list_readers`): "Only you", "Amy and you", for a guest only how
  many ("You and 2 others"). An event that links a list the person sees
  has the list sign after its title in Upcoming, Day, Week, Month (where
  titles show) and on the agenda card, kept when the title is cut; a
  link taken away has Undo. "Link a list" and "New
  list" (which asks for the list's name, saying that everyone who sees the
  home reads it, and offers one after the event, "Italy trip: packing" as
  a to-do list or "Go to the store: shopping", only where the household
  reads the event's title) stop at 3, which the core counts with links
  the person does not see, and say so plainly; a list "New list" made for
  a link the core then refuses is removed again, never left empty in
  Lists. A line says that the icon,
  star and lists stay in HomeSM. In the typed field `#Shopping` links the
  list of that name (typed without its spaces; the lists are read again
  each time the field is focused, so a list made since counts), and a
  `#` word that names no list is a tag; both show as chips, with the icon
  the title suggests. A list's page says which events link it ("For: 🛒
  Go to the store, Fri 17:00"), each opening its day with the event's
  sheet (`/calendar?view=day&date=…&open=<occurrence>&calendar=`). A calendar's tile on the home screen
  says what is on now and next at the person's own level, as the agenda
  card does; the values keep the household's text.
- **The Kids view** is the whole tab for a child of the home whose Settings ›
  Calendar has "Start in the Kids view" (on by default for a child), with
  "All views" at its foot, and a wall panel's start. Anyone else opens it
  from More views and keeps the tab's rows above it: the head, the view
  switch (with Kids in it), the row of people and the Calendars button, which choose
  what it shows, and the typed field; its own day bubbles and arrows move
  it, so the row's own days and arrows are not shown. Big, round and warm
  cards with targets of at least 56 px, the system's rounded font where it
  has one, short words and text of at least 4.5:1 on its background, each
  event tinted in its person's colour (else its calendar's): a greeting
  under a sky that follows the home's day (a sunrise in the morning, blue
  by day, dusk in the evening, night with stars and a moon; by the home's
  sunrise and sunset, `System.sun`, where it has a location, else by the
  clock; CSS of our own, a dark variant of each) with the day, the home's
  weather as a picture with a hint ("take a jacket"; rain or thunder an
  umbrella, snow or sleet boots, below 12 °C a jacket, above 26 °C water,
  else a nice day, `forecast.tsx`'s, as the sheet says it) and "Read to me" (the
  browser's voice, or a speaker of the home the person may use, `POST
  /devices/{id}/say`); now and next, the event on now big in a ring of its
  person's colour that fills as it goes, with "just started", "a little
  longer" or "almost done" ("next: 🏊 Swimming in 25 minutes"), and for
  either of them away from home (the weather's `place` is the event's own
  or a zone) what to take there, "Swimming: 🌧️ take an umbrella"; today as a
  winding road (our own SVG, drawn under the stops where they stand)
  through the morning, afternoon and evening, each a signpost, each event
  a stepping stone with its icon (its own, else one its title suggests,
  else a plain calendar page 📅, never the star a countdown has), its
  person's picture and its time on a clock or in words ("at breakfast
  time" from 7 to 8, "after school" on a day with school, the person's setting), on both sides of the road on a tablet and on one
  on a phone and a wall panel: a stone passed has a star and the road
  behind it is golden, the one on now glows four times and rests with the
  reader's picture standing on it (on a wall panel the picture of whose it
  is), the reader stands between two stones while nothing is on, a part
  with nothing in it says so, and a job done today shows where it was
  done; right below what is on now, "sleeps until" each starred event of
  the next six weeks under a night sky, the number of sleeps big ("3 sleeps until") and a moon a
  sleep up to two weeks (one on a wall panel), past them the number
  alone; the week as 7
  day bubbles, a hue a weekday and the weekend sunny, with each day's
  icons (up to four, then "+n"; two on a wall panel), today ringed (a tap
  on one shows that day's path, and "Today" brings today's back), headed
  "This week", "Next week", then the week's dates (up to four weeks on); a party
  badge and stripes on holidays, a cake on a birthday and "No school" on a
  weekday of a school break; today's jobs from Lists' chores, ticked there
  with their stars, a star flying to the reader's stars with a small burst
  as one is ticked, and a celebration when they are done; confetti on a
  birthday, saying whose ("Happy birthday, Mia!" for the reader's own,
  "It's Leo's birthday!" for an event for one person, else its title);
  and the child's four wishes, big coloured picture tiles, the
  chosen one bouncing, a paper plane flying in with the answer, picture
  buttons that an administrator or the child's parents choose in People ›
  the child (`GET /people/{id}/wishes`, read as the view opens; until
  chosen, the usual four: 🦁 Zoo, 🍕 Pizza night, 🎬 Film, 🏊 Swimming,
  in the reader's language), sent to whoever may change the calendar
  (`POST /calendar/wish`), the Send button saying to whom with their
  pictures ("Send to Mum and Dad", `GET /calendar/wish`) where the core
  names every one of them and the reader knows them all, else "Send my
  wish", whose notification's
  "Make it an event" opens `/calendar/wish` with the new event's sheet
  filled in (the wish's title, icon and star, for the child, on the next
  Saturday at 10:00: the parent then chooses the day, who comes and where,
  since a free weekend day of everyone is a guess the sheet need not
  make); a wish nobody makes into an event stays as it was, with nothing
  sent back to the child, so that a no puts no pressure on anyone; the card says who got it ("Amy and Ben got your wish") where
  the core names every one of them and the reader knows them all, else "Your wish is sent",
  in a line that is on the page from the start, empty until then, so that a screen reader
  says it, and Send is never disabled (it does nothing until a wish is chosen) so that a
  keyboard keeps its place; on a wall panel it
  first asks "Who wishes?" with a picture for each child of the home the
  panel's person sees (`child` in `GET /people`), the row wrapping and a long name ending
  in "…" inside its chip, and then offers that
  child's four (the usual four before a child is picked). Wherever it
  names someone, the view says what the children call them (`kids_name`:
  "Mum is busy", "Mum and Dad got your wish") and else their name, and
  greets the reader by their own name; a picture without a photo shows
  the initial of the real name, so that Mum (Amy, "A") and Mia ("M")
  differ by more than their colour. The view is drawn once its items and
  the jobs are both read, so that nothing jumps, and follows the clock
  once a minute, as the minute turns. A parent's event the child sees at
  `busy` is "Mum is busy" with her picture and nothing more; a tile opens the event's sheet, which
  has no edit buttons for a child. Only transform and opacity move, each a
  few times at most and none on its own forever (a wall panel is on all
  day), with no sounds, and nothing moves when the device asks for reduced
  motion; there are no streaks and no counts of what is left. A long word
  (a German compound) wraps inside its card, which never grows past the
  screen. On a wall
  panel it fits 1280 × 800 in three columns, larger to read from across a
  kitchen, with the time large and the greeting beside it as a block of
  its own, a line between them: each column fills the height under the
  greeting, and the week stays in sight. There the day is its three parts
  side by side, morning, afternoon and evening, each in its tint with
  small stones in a column, so that a normal day shows whole at once.
  The parts, "Sleeps until" and the jobs show only the items that fit them
  whole, never half of one, with "+2 more", which shows the next ones in
  their turn (a part starts with what is on now or next); a wish's name
  stays inside its tile. A panel lower than 760 px (a small wall tablet of
  1024 × 600) has no room for that: its page scrolls, in two columns, now,
  sleeps, jobs and wishes on the left and the day and the week on the right. A busy
  time is named after the people the calendars name (`GET /people` gives
  their names and pictures to whoever lives in the home and sees those
  calendars, to the home's administrators, and to a wall panel's person);
  a visitor, who learns none of them, reads "Someone is busy". "Read to me" on a speaker of the home says the day as the
  core lets a speaker say it (`GET /calendar/items?speaker=true`); with the
  device's own voice it says what the person sees.
- **The power-down hour's line** (`energy/PowerDownLine.tsx`,
  [API](../contracts/api.md#the-power-down-hour)), right under the power
  hunt's card, a part of its own with its texts loaded as the view opens
  (nothing while it loads or when it cannot be loaded): while an hour is
  coming or runs, "Power-down hour 19:00–20:00"; once it has begun and until
  its result is out, a child of the home who has not said so yet gets "I
  took part" (`POST /energy/power-down/join`, 56 px as every button of the
  view), and then the line says "Power-down hour 19:00–20:00 · I took part".
  A wall panel shows the hour alone. Nothing for whoever takes no part, while
  none is set, or when its answer is not of its shape; read as the view
  opens and every minute while shown.
- **The power hunt** (`energy/hunt/Hunt.tsx`,
  [API](../contracts/api.md#the-power-hunt)): the Kids view has a "Power
  hunt" card, on its own screen under now and the jobs and on a wall panel
  in the third column, while a mission runs or has ended and waits for the
  stars of those who took part (`GET /energy/hunt`, read as the view
  opens, when the hunt opens and closes, and every minute while the card
  or the hunt is shown, paused while the page is hidden and read at once
  when it is shown again, so that a card put on the keep-on list loses its
  switch and an ended mission shows as ended); its "Let's go" loads the hunt, a part
  of its own: nothing of it but the card and a dynamic import is in the
  Kids view's chunk. The hunt is a sheet: "Things that are always on"
  with the team's number big, "measured", "guessed" (all of it estimated)
  or "partly guessed", "like 9 phones charging all day long", and "2
  found!"; round cards of the devices to hunt, each with its name, its
  power now where its plug measures it, what it draws all the time and
  "Switch off" ("Switch on" once off) where the reader may control a plug
  that measures, else "Switch it off at the plug" (an estimate, which its
  switch does not take away), a found one ringed in green; the team's
  count ("3 hunters"), never a name; "I'm hunting" for a child on their
  own screen ("You're hunting!" once in), and on a wall panel "Who is
  hunting?" with a picture for each child of the home; "Show a grown-up",
  which posts the team's numbers in the Home chat, at most once an hour
  ("Sent already. Try again in a while."); and at the end "The team
  brought always-on from 84 W to 61 W: 23 W less, about €50 a year.", or
  "About the same as last week: 84 W. Thank you for hunting!", and for
  one ended early "Ended early, so there is no week to compare.". It listens
  to `values:<device>` of its cards and reads the mission again when a
  switch changes, at most every 2 s, adding nothing up itself; the number
  counts to its new value in 0.6 s, at once with reduced motion. A screen
  reader hears the number once, at its new value with what was found
  ("61 W · 2 found!"), from a visually hidden live line, never the
  counting, and the emoji before the texts are hidden from it. Targets
  are 56 px, as the Kids view's.
- **Live.** The page follows the topic `calendar` and reads again only a
  range that changed in a calendar it shows, and the calendars when their
  list changed. While a person touches the tab it sends `POST
  /calendar/watch` for the synced calendars on screen, at most once a
  minute; it says when the oldest of them was read, offers "Sync now" and
  says which needs a new sign-in, is too large or is stale.
- **Settings › Calendar** holds the person's own (first day of the week,
  week numbers, the view each size of screen opens with, working hours
  shaded, a new event's length, reminder and calendar, the reminder of an
  event of whole days (offered only at a time of the day: the evening
  before at 18:00, 19:00 or 20:00, two days or a week before at 19:00; one
  of whole days before says it comes at midnight), where reminders come
  from, cancelled events and meetings the account declined, "When I am
  away, show times where I am", a second zone found by its city,
  starting in the Kids view and its times on a clock or in words); their
  wake-up alarm (`pages/alarm.tsx`, loaded when shown): on or off, made when
  first switched on (Monday to Friday at 07:00) and changed at once, its
  times, what it skips (holidays and days off, vacation, school holidays),
  earlier for early events, snooze, a preview ("Next: Mon 06:45, because
  the first event is at 07:30" from the alarm's values, the event's time
  being the ring's and the lead unless the ring was kept to its earliest;
  "Skips Thu, Public holiday" from the person's own day types of the coming
  week), "Try it" (the command `ring`) and "Wake the room too"; the
  holidays (below), what others see of a new
  personal calendar (for those who may configure the home) and each
  calendar's own settings, each shown to whoever may set it.
- **Holidays** (`Holidays.tsx`, what it keeps in `holiday-areas.ts`) are on
  the same page. The home's card has a row an area, the one that counts for
  the home first, up to 5; a tap opens it: its region, where its school
  holidays need an area of their own (the north of the Netherlands), this
  year's days and the coming school holidays, "Use for the home" and
  "Remove". "Add a country" is a list with a search that finds a name with
  or without its accents; a tap adds the country and asks for its region. A
  switch takes school holidays in, shown where one of the areas has them.
  "Days that count as days off" opens the kinds, and the household's own days
  can be downloaded. Each change is saved at once, and who may not administer the
  home sees the rows alone. A home with no country says so and offers "Add a
  country". Below it everybody sets an area of their own.
- **Calendars' names and colours.** A holiday layer is named by its area in
  the person's language ("Holidays · Bavaria", the core giving the area's
  name), a region's own school layer (`school`) as "School holidays ·
  Bavaria", in the tab and in the rule editor, never by its code; a calendar with no colour chosen is drawn in a
  colour of its own from the twelve, the same each time (by its id). A set
  that names a layer the home no longer has is read again from the hub,
  which moved it to the layer of the new area.
- **Calendar on other devices** (Settings › People › a person,
  `/people/<id>/calendar-apps`, a chunk of its own; for the person and
  administrators): what works on which phone and program, said plainly
  (iPhone, iPad and Mac with the profile; Android with DAVx5, which puts the
  calendars into the phone's own calendar; Thunderbird and other CalDAV
  programs; Google Calendar and Outlook on the web only through a feed;
  synced calendars not given out again; whether the address reaches the
  home from away, which Remote Link decides, and that an iPhone may refuse
  the hub's own address); the person's app passwords, made only by the
  person, the secret and the login shown once in a dialog with the address
  and the profile to download, listed with when each was made and last
  used and revoked by the person or an administrator; the steps for an
  iPhone, a Mac, DAVx5 (with the address as a QR code the core draws) and
  Thunderbird, with the address the profile names (`GET /calendar/dav`);
  and on the person's own page the feeds of the calendars kept in HomeSM
  they may make one for (their own, and the home's for an administrator):
  made at a level, the address shown once to copy, made again (the old one
  stops) or stopped. On a wide screen the steps stand beside the rest; on
  a narrow one (a phone set up on itself) they come right after the app
  passwords, and the feeds last. Settings › Calendar links to it.
- **The agenda card** shows next up, today and tomorrow, today's holiday
  first, in the card's calendars, a set or every calendar, each item within
  the forecast's reach ending with the weather at its place, its picture
  and highest temperature (the picture alone on a small card; nothing for
  an item at `busy`, which is never asked); a tap opens the tab. **A wall panel can start on the calendar**: a family board of today
  and up to 6 days after it, large, with today's chores from Lists beside
  them, which nobody touching for two minutes brings back to today, or the
  Kids view. Settings › Wall panels names the person of its own a panel is
  signed in as, whom the pickers of whom an event is for leave out.

## The rule editor

`src/editor/`, loaded when first opened.

- **The document is the state.** `state.ts` holds the rule, routine or scene
  being edited; every change is a copy with one place set (`doc.ts`), kept
  for "undo". An empty slot is the blank `{"blank": "fill_in"}`, which the
  core reports as `blank_left`; the editor will not save while one is left.
- **Sentences** (`say.tsx`): every trigger, condition and step is said as a
  sentence of words and blanks; each blank opens a picker (`pick.tsx`) that
  offers only what fits there (`home.ts`): values of the right type,
  devices that have the capability, groups of a kind in a place, units of the
  value's quantity, the device's own limits and options. Ready-made rules
  name the capability a slot wants; filling one slot fills the others of the
  same role (the sensor of the trigger and of the wait, the lamps that go on
  and off).
- **Choosing a device or a value** ("Which device and value?", "Which
  device?"; `pick-list.tsx`, a chunk loaded with the first such list; menus
  and options stay in `pick.tsx`): every device is listed once, under its room
  (rooms in the home's order, by floor), with everything that can be chosen
  of it as chips right under its name: on or off and its main reading first,
  then its other values part by part (a part's name above its own), and last
  and quieter the values of capabilities the catalogue keeps out of the way
  (`category`: the battery, the signal, the network link, a program). A
  device with one choice is one row. Values can be listed by kind instead
  ("On or off", "Motion", "Doors and windows", "Temperature" …: the everyday
  kinds first, the others by name, the technical ones last), each with the
  devices that have it. Above a list of more than ten: the search (each word
  is looked for in the device's name, its room, its part, the value and its
  kind; focused at once only with a mouse, so that a phone's keyboard stays
  down), the switch between devices and kinds (for values), and the room
  filter (all rooms, a room, or a floor of several rooms as a whole); they
  stay in sight while the list scrolls. The current choice is marked and
  scrolled into sight. Choices that are not one device's (all lights in a
  place, the device that started it, a time "as written") are listed apart,
  before or after the devices as the blank gives them; a group shows in a
  room's list when it is the room or around it. The answer is the same as
  from any list: the chosen choice's data.
- **Cards** (`cards.tsx`) carry the sentences, a menu (move, copy, skip,
  remove, and options per kind such as "only after it lasts a while", "change
  gradually", "ask with buttons and wait for the answer") and the cards
  inside them (branches, repeats, steps side by side).
- **Paths side by side** (`paths.tsx`, a chunk of its own loaded when a rule
  first shows such a step) are advanced: the simple level does not offer
  them, and a rule that has them opens advanced. Each path is a lane in a colour
  of its own, headed "Path 1" with its count of steps, with its cards and
  "Add to this path". The lanes stand side by side where each gets about
  250 px, else all are stacked, never two beside and one below; stacked in a
  narrow editor (a phone) they are slim, so the cards inside keep their
  width. The step reads "At the same time — go on when [every path is
  done]", whose blank also offers the first path or a number of them; going
  on before every path, a second blank says what the others do ("and let
  the others finish", "and stop the others"). A line under the lanes says
  when the run goes on ("When the first path is done"). A run's story says
  of each path whether it was done, stopped when the run went on, or
  finished in the background, and when.
- **Levels:** simple (when, only if, then; the common triggers, conditions and
  steps), advanced (every step, the run mode, variables, parameters, step
  options) and text. A document that uses advanced things opens advanced.
- **Checking:** 0.7 s after a change the document is sent to
  `/automation/check`; each problem is shown on the card whose place is the
  longest prefix of the problem's JSON Pointer.
- **Ready-made rules** (`blocks.ts`): light follows motion (restart mode,
  never named), a door left open (for ten minutes), everything off when the
  last person has left, the alarm armed then unless a visitor is here, water found, lights at sunset, a button switches a lamp, keep a
  value between two limits, ask before switching off, and "Wake up with the
  home", which asks in a form of its own first (`wake-block.tsx`, loaded
  when opened: the alarm, the lights or rooms, minutes and level, the blinds,
  the speaker or the hub's chime, the thermostats and their temperature)
  and opens the rule it makes (`wakeRule`); opened with `?alarm=` the form
  comes at once with that alarm. "Put things back as they
  were" is a step (a snapshot before, a restore at the end), "any of / all of"
  a condition group, "for N minutes" a card option.
- **Presence** in rules: "When [someone] [arrives home]", where the first
  blank is someone, the first person, the last person, everyone, a visitor,
  the first or the last visitor, or one person, and the second arrives home,
  leaves home, goes to sleep or wakes up (only arrives and leaves for
  everyone); the conditions someone is home, nobody is home, everyone is
  home, everyone at home is asleep, a visitor is here or not, the home is on
  holiday or not, and a person home, away or asleep; the step "Mark [Amy]
  as [home]" (or everyone at home, as away, asleep or awake). A command that
  unlocks, disarms or opens a gate in a rule an arrival starts says that
  the person who arrives is asked first.
- **Calendars in rules** (`calendar.tsx`, a chunk loaded when a rule first
  shows a calendar trigger or an event step): the trigger "A calendar
  event" reads "When an event in [Mia] [starts] [15 min before]", its
  moment picked from a list (an event starts or ends, a day around it at a
  time, its own reminder, it is added, changed or removed; someone becomes
  busy or free; the day's type changes), its calendars ticked in a list
  (none: every calendar the rule may read, the holiday layers too); its
  filters are cards inside its own, added from its menu and each taken
  away by its ×: people, tags, words in the title (one of, all of, none
  of), place, whole days or timed, busy or free, status, which events
  rules made to leave out, and what a moment missed while the hub was off
  does. The steps "Add an event to a calendar", "Change an event" and
  "Remove an event" read "Add [“Pack the swim bag: ‹the event's title›”]
  to [Family] [starting 10 min before the event that started the rule
  starts]": a writable calendar (HomeSM's own first), or for a change or a
  removal the event that started the rule in its own calendar, or one found
  by its title; a start said in words (when the rule runs, a while from
  now, today or tomorrow at a time, at or around the start or end of the
  event that started the rule, or a calculation); the menu adds "only if it
  is not there yet" (find or add), "fill in from an event" (an event of the
  month before or the two after as the template: its title, length or
  whole day, place, people and tags), its length or end, all day, people,
  place, tags, reminders, notes and private. A text may hold the event's
  title, place, calendar, start and end. A time trigger's day picker offers
  day types beside the weekdays ("on Sat and public holidays"). Under the
  triggers, "When would it fire in the next 14 days?" lists the moments by
  day (a draft's too, `POST /automation/moments`), and when none falls in
  them, the first one within the index's 37 days (`next`: the evening
  before school holidays weeks away), and on a saved rule
  each moment of an event has "Try with this event": a dry run as at that
  moment (`pretend_calendar`), whose story shows above the buttons; a rule
  that fires on events added, changed or removed tries one picked from the
  next 37 days. The editor checks a draft as saving it would: with the
  asker's calendars.
- **Lists** in rules: "Add to [Shopping] the item [“Milk”]", "Tick off on
  [Shopping] the item […]", "Put back to do on [Chores] the item […]",
  "Remove from [Shopping] the item […]", "Remove what is done on
  [Shopping]", and in a message `‹the item›` for the item whose
  event started the run (`trigger.item`).
- **Chat** in rules ([rules.md, "Chat"](../contracts/rules.md#chat)): with chat off the
  editor shows nothing of chat, in the cards, the Flow view's palette and
  the text view alike. With it on, the trigger reads "When [someone] writes
  [has the word …] to Home in [Family]", "to Home" left out when the
  conversation's home hears everything; its words are matched as "has the
  word", "starts with" or "is exactly". The step reads "Write in [Family]:
  …", beside "Send a notification", with its mention, its reply, a camera's
  picture, up to 3 buttons (an answer or a routine), "quiet", and "ask with
  buttons and wait for the answer" with what goes into which variable. Names
  in `[…]` there also stand for groups of people and for conversations the
  reader is in; a conversation the reader is not in shows as "a
  conversation you are not in", kept by its id, and no other conversation
  is offered. When the conversations could not be read, their names show
  as not read (never as "a conversation you are not in"), nothing is
  offered as if there were none, and a note above the document says so
  with **Read them again**. When the check refuses words with
  `words_stay`, the card names the setting "Automations may pass on what
  is written here" and who runs the conversation. In the text view the
  trigger `message` and the step `send_message` are written as
  [rules.md, "Chat"](../contracts/rules.md#chat) gives them, `someone`,
  `#step` and `trigger.part` included, with a failure's lines as for other
  steps; a `send_message` line takes no option but ", stop on failure". A
  wait for a message is made in the list editor and the Flow view as well
  ("Wait for a message", among the waits, while chat is on). **Try it
  with…** may be told the answer, who
  gave it, or a reply in words; a `send_message` in a dry run or a replay
  writes nothing, and a replay never starts from a message. Three
  ready-made rules in the editor, shown while chat is on, open the
  subject, each built as its example in `contracts/examples/rules/` with
  the home's Family and the reader as who writes: "When a device finishes,
  ask who does the next job"
  (the device, the question, the answers, how long to wait, what to do with
  no answer); "When someone writes a word to Home, do something" (the
  words, who, what to do, and the example's lock with its device left to
  choose); "Show who is at the door" (the doorbell, its
  camera). Their answer ids are the examples' in every language; the
  buttons' words are the reader's. A recipe names only `home` and `reply`
  as conversations; an id of a conversation or of a group of people in a
  recipe is refused.
  The editor's chat is `editor/chat.ts`, with the editor, and its pickers
  `editor/chat-steps.ts`, loaded when one is first used. It reads the
  reader's conversations once each time the editor opens, from the
  overview alone (`GET /chat/conversations`, at most 200): their names,
  whether the home is in each, what it hears there and whether words may be
  passed on. Who runs a conversation is read from its header only when a
  `words_stay` problem names it, each once, 4 at a time; until then the
  words say "whoever runs it".
  People and groups are picked from one list in which a tap adds a name or
  takes it off again ("Chosen: tap again to take it off"), within the
  step's limit. A button that gives an answer gets its answer's id from the
  Latin letters and digits of its words, from the first letter ("In an
  hour" → `in_an_hour`, "30 min" → `min`); words without a Latin letter
  give `answer`, `answer_2`; unique in the step. With chat off,
  a rule that uses chat keeps its Save for turning it on or off only, and a
  note says that until chat is on it can only be turned on or off, archived
  or deleted. The check's codes a `send_message` shares with other steps
  (`wrong_type`, `unknown_id`, `missing_argument`) are said there in chat's
  own words, `wrong_type` by the place the check gives: on `/reply_to` (or
  `/to`) a reply goes into the conversation of the message it answers, on
  `/reply_to/step` the step it answers writes no message there, and in a
  recipe, on a conversation or a group of people named (`/to`, `/in`,
  `/mention`, `/from`, `/answer_from`), that a recipe names only Family or
  the conversation a message was written in; `unknown_id` that there is no
  message to reply to, `missing_argument` that nothing can end this wait.
- **Radio stations in rules:** "Play an address" is offered only for a part
  with the feature `play_url`; its address can be one of the home's
  stations (`station.ts`, a chunk loaded when asked), which fills it with
  the station's `url` and puts "Tune in" to the station before the step (in
  a scene, a setting before it).
- **Every capability** reaches the editor through the catalogue: a value of
  any type can start a rule or be compared, a command of any capability can
  be a step with its arguments typed from the catalogue and the device's
  limits; "something happens on a device" covers a button, a timer finishing
  and an alarm going off. Infrared reads "Send [Volume up] on Living room TV
  [3 times]" (buttons chosen by device) and "When [Living room TV: Power] seen
  from the remote"; in the text view a button is `[Device/Button]`. A step that
  commands a protected kind says so in
  its sentence, and lists mark documents that do (`state.protected`).
- **Recipes** open with their blanks listed by title and the rule shown below
  with the answers in place; "Make my rule" sends `/automation/recipes/{id}/use`
  (loaded only when a recipe is opened).
- **Scenes** list their settings as command cards; "Remember how a device is
  now" writes settings from the device's current values.
- **A dry run** sends `run` with `dry: true` for the saved document and shows
  the run's story; a run's story (`Runs.tsx`) says what started it (and the
  value it saw), the condition and its values, each step with its outcome and
  evidence, and how the run ended. A message of chat in a conversation the
  reader is not in, whose facts and step notes the core hides (`hidden`),
  reads as "a message in a conversation you are not in", there, in the
  run's line in the lists and on the Flow view's past runs.
- **A replay** ("Try on past days", `Replay.tsx`, a chunk of its own loaded
  when first asked for) sends the rule as it is in the editor, saved or not,
  to `/automation/replay` for the last day, three days or week, and lists the
  runs it would have made, each with its story; a step that would have sent
  something says so, a trigger whose condition did not hold is marked, and
  what history could not tell is said below the list.
- **Try it with…** (`try-with.tsx`, loaded when first opened) is a dry run
  in which steps end as the person picks: a command fails, a wait runs out
  of time or reminds, a notification is answered with one of its buttons
  (`pretend_steps`), device values read as typed (`pretend`), and, for a
  rule that reads the home's mode, the mode picked (`pretend_home_mode`);
  the Flow view's "Pretend values" has the same pick. Nothing is sent and
  nothing really fails; the run's story shows the lanes taken.
- **Versions** (`versions.tsx`, loaded on "Versions"): the saved versions of
  a rule, routine or scene from the record of changes, newest first, who
  saved each; picking one says in sentences what changed since (triggers,
  conditions and steps added, removed or changed, with what they were, and
  the settings), and "Open this version" puts it in the editor to save it
  back.
- **Values in a text** ("value pills"): a message and every text setting (a
  list item, a text on a screen, a published message) can hold values: the
  item an event brought, the rule's variables, any device value, inserted
  from a list and shown as pills while typing. A text setting with values is
  written as `join([words, value, …], "")`; on its card the values read as
  ‹Living climate: Temperature›. "A text contains words" is a condition of
  its own: "‹the item› [contains / does not contain / starts with / ends
  with] “milk”".

### The Flow view

The same rule as a flow of nodes and wires (`flow.tsx` and `flow.css`, a
chunk of their own loaded when the "Flow" tab is first opened; `links.ts`
and `flow-extras.tsx` come with it). Every change is an ordinary change of
the document, with undo and redo, and the cards and the text view show it
at once.

- **Reading it:** the triggers and the condition on the left (on a phone, at
  the top), then the steps; a check opens one wire per option, steps side
  by side fork and join, a repeat is a box around its steps with its count
  in a run. A step that is off is faded, a problem marks its node and the
  "Ready / N to fix" button lists them with a fix for each.
- **The palette:** found by words (each kind of step has other words to be
  found by: wait finds "pause", "delay", "timeout"), in groups a person can
  close: **In this rule** (the devices the rule already uses: a step for one
  of them asks only what to do), the recently used kinds, devices, people,
  waiting, logic, and **Ready-made pieces**: a few steps that often go
  together (on, then off after a while; wait for it or tell me; ask, then
  act on the answer; try again, then tell me; remind me until it is done).
  A kind is dragged onto a wire or a "+", or tapped to go after the chosen
  step; a double-click on empty canvas asks for a kind there.
- **Wiring:** a node's handle draws a wire to another node; wires can be
  cut, and steps left without a wire stay as loose chains beside the flow
  until they are wired or removed; joints and splits move with their steps.
  Several nodes are chosen with a box drawn with Shift held (or the
  choosing tool); copy, cut and paste work across rules (the system's
  clipboard carries the steps as JSON too).
- **Notes and frames:** a step's note is shown beside its node; a **frame**
  is a named, coloured box around steps that belong together ("At night"),
  kept in the rule as `frames` ([rules](../contracts/rules.md)); a step is
  put in a frame, a new one or none from its panel, where the frame's name
  and colour change too. A removed step leaves its frame, and an empty frame
  goes.
- **The tools** stand over the canvas. On a wide one they all show, on as
  many lines as they need. On a canvas narrower than 620 px, a phone's, they
  are a row that never scrolls sideways ([Look](#look)): "N to fix", without
  which a rule does not run, and "Try it now", what a person comes to the
  flow for after each change, always show, and so does Select while it is on
  and the button that clears pretended outcomes. Where there is room come
  "Ready", which the page's head says too, then Undo and Redo, then the
  others; the rest is behind "More" with its words. Undo, Redo and the zoom
  leave that menu open for the next press.
- **Trying it:** "Try it now" plays a dry run on the flow step by step;
  "Try from here" starts at the chosen step; "Pretend values" reads device
  values as typed; a step's panel sets how it ends "for the next try" (it
  fails, the time runs out, it reminds, an answer), and a button over the
  flow counts the pretended outcomes and clears them.
- **Past runs:** the core's last runs of the rule, one at a time, laid on the
  flow: how often each step ran ("×3"), how it ended, where the run waits,
  options not taken faded. On a repeat, its panel picks the pass to show
  ("Pass 2 of 5"), and the steps inside show how that pass went. A step's
  note that the core hides (`{"hidden":true}`) reads as "a message in a
  conversation you are not in" (`hiddenNote` in `editor/chat.ts`).

### The text view

The same document as text (`print.ts` writes it, `parse.ts` reads it back,
and both are loaded only then; `text.ts` writes the expressions, which the
sentences show too), in the syntax defined in
[rules.md, "The text view"](../contracts/rules.md#the-text-view): one line per
trigger and step, names in `[…]` for ids, expressions as written there.

The field is as tall as its text and nothing in it scrolls sideways: a long
line wraps and goes on further in than any line of the text begins
(`wrapIndent`, `text-indent … hanging each-line`), so that the steps keep
their shape, and what is copied is the text without those breaks. It is an
element with `contenteditable="plaintext-only"` and the role of a text box,
not a `<textarea>`, in which Chromium sets every line further in; a browser
that does not know `each-line` wraps its lines without the indent. One that
refuses `plaintext-only` when it is set on an element (`takesPlain`) gets a
`<textarea>`, which wraps without the indent too and scrolls up and down past
30 lines where the browser cannot make it as tall as its text. The field
is written only when the rule changed elsewhere (Undo, another view), so
while a person types their caret and the browser's own undo stay
(`tests/rule-text-view.test.mjs`).

## Automations and rooms

- **Runs** (`pages/runsBrief.tsx`): a rule's or routine's row in the
  Automations list opens its latest 5 runs in place (the clock button), each
  with when it started, how it ended, what started it ("By hand, Amy", "By the
  rule Evening", "By Bedside button", "At its time"), how long it took, who
  stopped it, Stop while it runs, and a link to its story; "All its runs"
  opens the runs page. While it runs the row has "Running" and a stop
  button for all its runs, asked first ("The rule stays on"). The runs page
  (`editor/Runs.tsx`) says the same in each run's line, with Stop on a run in
  progress, and the end of a story says who stopped it.
- **The archive:** a rule's row has Archive beside Delete; an archived rule
  is off, has no switch and is listed under "Archived: 2 rules", collapsed
  under the others, with "Take out of the archive" (it comes back off) and
  Delete. Its page in the editor says it is in the archive and offers no
  switch.
- **Labels** (`pages/labels.tsx`): above the list of rules, routines or
  scenes, a row of the labels in use, each with how many it has, "All" and
  "No label", to show one label alone (the choice kept in the browser);
  with none yet, a line on what labels are for. For someone who may
  configure the home, each row has a label button, opening its labels to
  remove one, add one in use or a new one, and the row of labels ends with
  "New label": its name, then the documents to put it on. The same limits
  as the editor's: at most 8 on a document, each 1 to 32 characters.
- **The step "Stop a rule's runs"** (`stop_runs`): "stop the runs of the
  rule Light show", its blank offering every rule and routine; in the text
  view `stop runs of rule [Light show]`.

- **Needs a look** (`pages/health.tsx`, loaded on "Show"): the Automations
  page asks `/automation/health` and, when a rule or routine has something
  to look at, says how many above the list; "Show" lists each with its issues
  in sentences, each linked to where it is fixed: it no longer checks, runs
  that ended in an error (with the reason, linked to that run), runs that
  finished with problems, a device it names that cannot be reached, it runs
  very often, it has not run for 30 days, and it fights another automation
  over a device.
- **Used in** on a device's page: every rule, routine, scene, screen and
  helper that names the device or one of its parts, linked, with how many
  places within each.
- **Why** on a device's activity: a change a rule or routine made links to
  the story of the run that made it (`?run=` on the runs page opens it).
- **What happened** on a device's page shows the latest 5 entries and
  "Show more"; open, every entry read so far, "Older" for the next 50 and
  "Show fewer". With more than 10 open, it filters by day and by who or what
  did it, from the entries it already has: nothing more is asked of the
  core.
- **An activity line's words** (`pages/causes.ts`, for the device's page and
  the activity card) are a person's: a command says what it did, with what
  it was set to ("Hob turned off", "Counter light set to 50 %"), by its text
  `did.<name>`, and one without such a text its name; one that failed or got
  no answer was not done, so it says what was asked and how it ended. A
  value whose words say it all stands without its name ("Front door:
  Closed"). A list's item and a calendar's event are named, but a private
  one, with who ticked it off as the cause.
- **Moods** (`home/moods.tsx`, loaded on a room's page when it has lights):
  Bright, Reading, Relax and Night for the room's lights, the room's own
  saved moods, and "Save as a mood" ([rules](../contracts/rules.md#scenes)).
- **A room's lighting** (`home/roomLighting.tsx`, loaded on a room's page
  when it has lights): "Lights follow the sun's colour", a switch for the
  room's Adaptive Lighting for those who may configure the home (a room
  that follows through its floor says so and is changed in Settings), and
  "Lights by the sensors", what the room's Room Lighting does now ("No one ·
  lights on · Evening · off at 20:15") with the way to its screen.
- **A light's controls** (`controls/adaptive.tsx`, with the light's other
  controls in its sheet and on its page): "Follows the sun's colour", a
  switch for those who may configure the home, with what it is given now or
  why it is paused (its colour, its brightness or both set by hand), and
  "Follow again" for those who may control it. `state/adaptive.ts` keeps
  the home's Adaptive Lighting from the topic `adaptive_lighting`.
- **Room Lighting** (`pages/RoomLighting.tsx`, `/room/<id>/lighting`, a
  chunk loaded when shown): the room's state with "Follow the sensors
  again" while it is held; its lights (those of the room, the others folded
  under "lights in other rooms"), its sensors, each turning the lights on
  or keeping them on while someone's here, the periods of the day with a
  level or "Stay off", the minutes until off and of the hold, a light
  sensor and its limit; Save and Remove; and "What it did", each run in one
  line with why ("Turned on at 60 % (Evening): someone at Hall motion
  sensor · 8 lx is below 30 lx"), the one a light's history opened
  (`?run=`) scrolled to. The Automations page has a Lighting tab: each
  room's, its state and last run, "Set up for a room", and the way to
  Settings › Adaptive lighting. A light's history names Room Lighting as the
  cause and opens the run. `state/roomLighting.ts` keeps them from the
  topic `room_lighting`; `home/roomLightingText.ts` words a state and a run.

## People and presence

Who is home, as the core works it out and lets each person see it
([API, "People and presence"](../contracts/api.md#people-and-presence)).
`state/presence.ts` keeps the household from the topic `presence`, the
whole object each time, which every screen below reads; setting one's own
presence shows at once and is put back if the core refuses.

- **Avatars** (`kit/avatar.tsx`), wherever a person shows: their own
  picture in a thin ring, so that a white background keeps its edge, or
  their initials in their colour (letters only: the first letter of the
  first and the last word that hold one, in any script, so "Nina
  (babysitter)" is "NB"; a name without a letter shows "?"; `initials` in
  `state/presence.ts`); visitors outlined; someone not at home
  faded where a list says so, the dot staying as it is. Whose picture it is
  comes from `GET /people`; in chat, for someone the asker sees only there
  (a guest sees nobody in `GET /people`), from the `picture` chat gives with
  its people (`Avatar`'s `picture`). Where the asker may
  know it (themselves, or anyone for an administrator), a dot at the bottom
  says whether the person uses HomeSM now (`Person.active.now`): green, or
  a hollow grey ring, with "Active now" or "Last active 2 hours ago" as its
  tooltip. The core says it only when asked, so for administrators the app
  reads the people again each minute while the page is shown
  (`useActiveFollowed` in `state/presence.ts`). On a person's page the
  pencil for their picture sits at the top, clear of the dot.
- **On the home screen** (`home/People.tsx`, in the first load): a pill
  with the avatars of up to four residents at home (initials in the
  person's colour, `kit/avatar.tsx`), "+2" for more, visitors outlined
  after them, and what the household is: "Amy and Bo are home", "Nobody is
  home", "Everyone is asleep", "Everyone has left: the home counts as
  empty at 18:20 unless there is movement", "On holiday until Sunday". A
  person who shows their presence only to administrators is counted, not
  named ("Amy and one other are home"). A visitor sees no pill, only their
  own chip. The chip says "I'm home", "I'm away" or "Asleep" and changes
  with one tap ("Asleep" to "I'm up"); it is not there while the person's
  tracking is off. Once in a session, a person marked away who uses HomeSM
  from the home network (`Session.home_network`) is asked "You're marked
  away. Are you home?", unless they marked themselves away in it; never in
  a demo.
- **The sheet "Who is home"** (`people/WhoSheet.tsx`, loaded with the
  first tap on the pill): the residents at home, asleep, away and not known,
  each with since when, and for the person and administrators why someone is
  not known (their phone, not seen since Tuesday); the visitors; the
  person's own buttons (I'm home, I'm away, Going to sleep, I'm up); for
  people who may configure the home, starting a holiday (a last day, an
  optional first day, whether it ends when someone comes home) or ending
  it; and the way to the People page.
- **The People page** (`/people`, `people/PeoplePage.tsx`; in the
  navigation of a desktop, and from the sheet and Settings › People): a card
  per person the asker may see with the avatar, the name, the state ("Home
  since 17:42", "Away since 8:10", "Not known"), the role ("Lives here",
  "Visits · Tuesdays 9:00–12:00", "Not tracked"), and for administrators
  "Active now" or "Last active 2 hours ago" and what needs attention (a
  phone not seen for days, a presence that changed often in the last hour).
  Having no phone or tag is the usual start, not a problem on every card:
  the person's page says it ("How HomeSM knows Amy is home": only when Amy
  says so, and for someone who lives here that rules for the last person
  leaving may then run while they are still home). An administrator adds a person there, with a sign-in and
  rights or without (a child, a grandparent), a colour and a group; and
  sees the groups (`people/GroupTree.tsx`), by their names in the viewer's
  language for the ready-made ones (Hosts, Young ones, Inner circle,
  Guests) until renamed: as a tree, each group under the one it sits in,
  with a line from it, a colour for each of the four levels and a clock for
  set hours, those at the top open at first, each opened and closed and
  all at once ("Open all", "Close all"), or from A to Z with the path of
  groups around each ("Guests › Weekend guests"); a search over their names
  keeps the groups around what it finds, so that the path shows, and marks
  what matched. Each row says how many are in it, directly or through a
  group inside, how many groups are inside, what it gives in a few words
  ("Use · no locks", "2 rooms · no locks · home network only"; "adds …"
  inside another) and the first four faces; it opens the group's page. The
  search, the buttons and A–Z show from five groups on. A new group (a
  name and Lives here or Visits) opens its page.
- **A group's page** (`/people/groups/{id}`, `people/GroupPage.tsx`, for
  administrators): under the name, the path of groups around it, each a
  link, and Back goes to the group around it; for a group inside another,
  "What they may do": each level from the outermost, "From Guests", "From
  Weekend guests", "This group adds", with what each gives in a few words
  and its hours or home network only, then "Together" from
  `Group.effective`, as the core works it out; who is in it directly,
  taking someone out of it and putting someone in besides their other
  groups (one in other groups says which), and below "Through the groups
  inside" those in a group inside it, each saying through which; the
  groups inside it as a small tree, and "Add a group inside" (a new group
  that starts with the hours and the home network only that hold there,
  and counting its people as they count there) until the fourth level;
  "Counts as" Lives here or Visits, for everyone in it (living here when any
  of their groups, or a group around one, says so, which the card says when
  a group around it lives here); where it sits: inside which group, and
  "Move it inside" with every group it may go into (never itself or a group
  inside it, four levels at most with the groups inside it, each by its
  path) or the top; what it gives, with the person's editor
  (`pages/settings/Rights.tsx` with `group`: weekly hours only, each
  person's days being their own), titled "What Weekend guests adds" inside
  another, and for Guests without rooms a note to choose the rooms they
  share; renaming it, a ready-made group back to its own name; removing it
  (never Hosts), after which its people keep what they may do now, those
  in it directly go into the group around it and the groups inside it move
  up a level, as the question before says.
- **A person's page** (`/people/{id}`, `people/PersonPage.tsx`, for the
  person and administrators): their avatar, which opens the picture editor
  for them (`people/PictureEditor.tsx`, a chunk of its own: choose or take a
  photo, drag to move it in the round frame, scroll, pinch or a slider to
  zoom, turn it a quarter, brightness, contrast and colour, all on a canvas
  in the browser with `ctx.filter` or the same by arithmetic where a
  browser has no canvas filters; it sends 256 × 256 WebP or JPEG, and
  "Remove the picture" brings the initials back); under the name, the groups they are in (each a
  link to its group for administrators, who also see "No group") and how they
  count ("Hosts · Lives here"); the presence and what decided it ("Home since
  17:42 · Amy's iPhone on the home network"), a leave being confirmed, and
  the buttons; how HomeSM knows: each phone or tag with its live state from
  its values ("on the home network now", "last heard 8:10") and how long it
  takes to say someone has gone (a phone 10 minutes, a tag 2), how long
  leaving takes with the leave delay, choosing another from the home's
  devices with `presence` that are no one else's (`Device.person`; phones
  and tags first), "Add a phone on the Wi-Fi" (the add way `lan`, while the
  module `phones` is installed) and "Add a Bluetooth tag", or "Only when Amy
  says so"; "Counts as away after" under More; "Counts as" Lives here or
  Visits (administrators); privacy: who sees it, by name, and following it
  at all (an administrator cannot turn it on again once the person turned it
  off, and the page says so); the last seven days as a band per day (home,
  away, asleep) and the latest changes with what decided each, and deleting
  them; signing in (user name, password, the second step and signed-in
  devices, giving a sign-in to a person without one); their groups ("Bob is
  in Pool and sauna. Through them, also in Guests, Weekend guests"): for
  administrators the home's groups as a tree with a box each and a link to
  its page, what it gives in a few words beside it, so that ticking one
  puts them in it besides the others and clearing it takes them out of
  that one (what was given personally stays); the groups around one of
  theirs are ticked "through Pool and sauna" and cannot be changed there,
  and the branches with one of theirs start open; for the person, the
  groups they are in; "What Bob may do, and why", for the person and
  administrators: the whole home, each room and each device given more
  than the whole home, and the locks, each with the widest right and every
  group, or "given personally", that gives it ("from Weekend guests (through
  Pool and sauna)"), then one line for what they are given in the other homes
  of the installation, whose rooms and devices have no names here, and the
  hours and the home network only that hold; what
  is given to the person personally besides their groups
  (`pages/settings/Rights.tsx`; "Counts as" then says their groups' and
  cannot be changed here); where their notifications go
  (`pages/channels.tsx`); and "In the Kids view" (`people/KidsCard.tsx`):
  for an adult, what the children call them ("Mum", at most 30
  characters, the name as its placeholder), for the person and
  administrators, the hint saying "The Kids view says “Mum is busy”.
  Everywhere else says Amy."; for a child, "What Mia can wish for", for
  an administrator or one of her parents (the core says who: `writable`):
  four rows of a picture and a few words (30 characters), the usual four
  until chosen, a picture following the words as they are typed (the
  emoji words of the Kids view) until one is typed, and "The usual four"
  to go back. The header names the groups, each linked for
  administrators. Who may use a device, the role line and the hours read
  what the person may do with their groups (`Person.effective`).
- **Settings › People** (`people/PeopleSettings.tsx`, administrators):
  everyone, each opening their page, adding a person, and "Before the home
  counts as empty": the motion, door and media sensors that must be quiet
  (at most 20), for how long (1–60 minutes) and at the latest after (1–4
  hours).
- **Settings › Menu** (`pages/settings/Menu.tsx`, for everyone, a chunk
  loaded when shown, all of it in the lazy Settings part; never hidden by a
  preset): "Your menu": "The menu starts" Open or Folded; then "Menu for",
  a segmented choice of Every screen, Computer, Tablet and Phone, opening
  on Every screen, the kind of this browser marked "this screen". Every
  screen shows the list. A kind without a menu of its own says so in a
  sentence ("Phones show the menu of every screen.") with "Give phones
  their own menu", which starts it as a copy of every screen's, and below
  them every screen's list, which can be changed there, with the hint that
  a change there changes the menu of every screen; a kind with its own
  shows its list and "Show the menu of every screen here", which drops its
  own after a confirmation. The list has a row for each item the person
  may use, in the menu's order: a grip to drag (pressed and held on touch,
  as Lists' and Rooms' grips are, `kit/press.ts`; the arrow keys on it
  move the row, Home and End to the first and the last place), Move up and
  Move down, the icon and name, and a switch, Settings' on and disabled.
  Every move sends the whole order, with every main menu id in it: an item
  the list does not show (one the person may not use here, or one left
  out) goes along with the row before it, those before the first row
  staying first. After Move up or Move down the focus stays on that row's
  button, or goes to its other one where the row reached an end and the
  button turned off; after a key on the grip it stays on the grip; and
  every move is said to a screen reader ("Home: place 3 of 10"). The items
  administrators leave out follow, switched off and not movable, each with
  its reason: "Hidden for everyone", "Hidden for you by an administrator",
  "Hidden by Simple". "Standard order", while the list has an order of the
  person's, puts the shown items back in the standard order. Only while
  Phone is picked (the phone's own menu, or every screen's while it has
  none; never for Tablet) and more than five items show, the list says
  where More begins: with an order of the person's in that list, a line
  "Under More" after the fourth item shown, as the phone's bar holds the
  first four of it; without one, the sentence "Until you change the order,
  a phone's bar holds four places chosen by what you may do, and the rest
  are under More." Then "For you, in every browser", with "Show technical
  details" (`technical`), kept with their menu. For administrators, "Who
  sees what", above "Menu presets": a picker of Everyone and each person of
  the home. Both list the items this home can have, by the home alone and
  never by anyone's session or rights, the administrator's own included
  (`inHome` in `NAV`, apart from `when`, which reads the person's own
  session): Homes always, as Multihome is each person's own switch;
  Notifications always, as anyone whose chat is none keeps it while chat
  is on; Chat only while chat is on in the home; Building only in a
  building; every other item always. An administrator decides for each
  person whatever they may do. Everyone: a
  switch for each item (Settings on and disabled), with the hint "Off
  leaves it out of everyone's menu, administrators too; turn it on for one
  person below." (`PUT /menu/everyone`). A person: a switch for each item,
  on when it is in their menu, with where that comes from ("As for
  everyone", "Hidden by Simple", "Turned on for Amy", "Turned off for
  Amy"); a change that makes an item what everyone's setting and the
  presets give takes it out of both of the person's lists, any other puts
  it in `shown` or `hidden` (`PUT /menu/people/{person}`); "Back to
  everyone's settings" empties both. A person's switches show only while
  the settings read are that person's, so none of them changes the one
  picked before, and while the presets and the groups are known, which
  tell which presets hold for them; one picked who leaves the home gives
  way to Everyone. "Menu presets": each with what it
  hides and to whom it is given ("hides 2 menu items · 1 Settings section ·
  given to Guests and Bob"), opening a dialog with its name, boxes for
  every main menu item, the Settings sections and the home screen's tools
  ("Edit", "More options") it hides, and boxes for the groups (each with
  the path of groups around it) and people it is given to, and "Remove this
  preset", whose confirmation says that what it hid shows again for its
  groups and people unless everyone's setting, another preset or an
  administrator's setting for one of them leaves it out. What the two
  cards read and could not, everyone's settings, a person's, the presets,
  the groups or the people, is said in the card with why and Try again,
  which reads that one again, and is never taken for none; the list of
  switches is busy while what it needs is on its way, and a Try again is
  busy while the read it started runs. A person's switches wait for the
  presets and the groups, everyone's for neither; without the people the
  picker offers Everyone alone.
  "Menu presets" says the presets in place of its list,
  "New preset" still there, and says to whom a preset is given only once
  the names of its groups and people are known, never "given to nobody
  yet" for want of them; the preset's dialog says the groups or the people
  in place of their boxes. Only the newest read of the presets counts. The
  groups and the people that could not be read stand as none for the
  pages that only name them (`groupsUnread` in `people/groups.ts`,
  `peopleUnread` in `state/system.ts`), and the next page that needs them
  reads them again. A change that fails is said in a toast, the switch as
  it was. Settings' list
  leaves out the sections the person's presets hide; their addresses still
  open them.
- **Settings › Quiet hours** (`pages/settings/QuietHours.tsx`,
  administrators, a chunk loaded when shown): a switch with whether they
  are on now and until when; from and until, with "Ends the next day" when
  they run past midnight; the days they start on as chips (none: every
  day); the whole home or chosen rooms; lights no brighter than, warm
  light, speakers no louder than, notifications arrive silently, and "At
  the start, dim what is on and turn speakers down"; and that sirens,
  alarms and rules for smoke, leaks and alarms always work in full. The
  rule editor's run settings in Advanced have "Not held back by quiet
  hours"; a condition "it is quiet hours" and a trigger "When quiet hours
  begin" or "end" are offered with the others. A run's story and a
  device's history say what quiet hours changed ("Dimmed for quiet hours:
  100 % → 20 %"), and a notification of low importance makes no sound in
  the browser.
- **Settings › Adaptive lighting** (`pages/settings/AdaptiveLighting.tsx`,
  those who may configure the home, a chunk loaded when shown): the colour
  and level of this moment and when they next change, or that the home
  needs its location; the rooms as chips, single lights added from a list
  of those that can follow, the lights left out with "Include"; the warmest
  and coolest colour on the white's slider, "Dim through the evening" and
  its lowest level; each light that follows now, with what it is given or
  its pause and "Follow again"; and that quiet hours keep it warm and low.
- **Hunches** (`home/Hunches.tsx`, a chunk loaded once there is one, with
  `state/hunches.ts` following the topic `hunches`), for a person who may
  configure the home: on the home screen after the favourites and the often
  used, before the floors, the first two and "N more hunches" (what needs
  attention stands on top), and above the rules on Automations all of
  them with "Look now" and turning them off. Each card says what HomeSM
  noticed and how often ("It is usually off by 23:10: 9 of 10 evenings"),
  with "Turn it off" for a light still on, "Make it a rule" (the rule
  editor opens with the rule named in the person's language, ready to
  save; saving it answers the hunch), "Not now" and "Never for this one".
- **The home's mode** (`home/Mode.tsx` on the home screen, its sheet
  `people/ModeSheet.tsx` a chunk loaded with the first tap): the four
  modes as large choices, two by two on a phone, the home's one marked;
  under them why it is so ("Nobody who lives here is home", "Chosen by
  Amy, 21:10" with until when that holds, and what the mode would be by
  itself). A person who may control the home chooses Home, Away or Night;
  Holiday opens the holiday's dialog, and on holiday another mode asks
  "End the holiday?" first, both for a person who may configure the home.
  That person also has "HomeSM changes it by itself": Away when nobody is
  home, Night during quiet hours, Night when everyone is asleep. The rule
  editor offers a trigger "When the home's mode changes from … to …", a
  condition "the home's mode is (not) …" and a step "Set the home's mode
  to …" (Home, Away, Night), in the Flow view's palette with the people's
  steps; the text view writes them `home mode changes from home to away`,
  `home_mode() == away` and `set home mode night`. The history says "The
  home's mode became Night".

## Chat

The talk of a home's people, in which the home takes part
([architecture.md, "Chat"](../architecture.md#chat),
[API](../contracts/api.md#chat-kept-in-homesm)). Its pages are `src/chat/`,
a part of their own, loaded when Chat, a Chat card or the gallery's Chat
card is first used: at most 40 KB, measured compressed (gzip, level 9)
with its texts in the largest language; it measures 37.0 KB
(36,950 B: 30.8 KB code and styles, 6.2 KB texts). What chat uses rarely
loads later still, when first opened, and is measured beside it: "Who
reads this" (`chat/Who.tsx`) and "New conversation" (`chat/New.tsx`), with
the faces to choose from that both show (`chat/Faces.tsx`), "Add to
a list" (`chat/AddToList.tsx`), saving a ZIP file (`chat/Saving.ts`),
search (`chat/Search.tsx`, when its field is first used: until then the
Chat page draws the field alone, which keeps what is typed and hands it
over), the view of a picture whole (`chat/PictureView.tsx`), the cards of
the home's own things a message links (`chat/Links.tsx`, with the first of
them; `chat/DeviceCard.tsx`, `chat/EventCard.tsx` and
`chat/DocumentCard.tsx`, with the first of their kind) and the sheet of "+" (`chat/AddLink.tsx`, with the picker of the
editors, `editor/pick.tsx`, and the events to choose from, `chat/events.ts`),
41,853 B together, compressed with their texts.
Settings › Chat (`pages/settings/Chat.tsx`) loads with Settings and its
own texts, and chat in the rule editor with the editor, so neither is in
chat's part. The
first load holds only what chat needs before its part is loaded: the
events client's additions, the menu item with its badge (`state/chat.ts`,
from the topic `chat_count`), the door to the alerts and to what waits on
the device, and the routes with their one lazy part; at most 3 KB more
than the 368,944 B of the build without chat (it is 2,938 B more), and
nothing of chat's own code in `src/chat/`. The build's plugin
`homesm-chat-chunks` (`vite.config.ts`) writes which chunks hold modules of
`src/chat/` to `node_modules/.homesm/chat-chunks.json`; the size report
measures those chunks, what they import that the first load does not
carry, their styles and the text parts named `chat.*`, apart from the
parts loaded when first opened (`CHAT_LATER` in
`scripts/size-report.mjs`, each with its chunk and its texts
`chat.<module>`), which it lists on a line of their own; it fails when one
of chat's chunks is in the first load, or when a part loaded later has no
chunk of its own. The badge counts the conversations
with unread, the mentions, and the notifications with buttons that still
wait in the row Home, which the page has from the notifications' own
routes. With chat off nothing of it shows anywhere but
Settings › Chat. No library for an editor, emoji or pictures is added: the
writing field is a `textarea`, emoji are the keyboard's, and pictures are
made anew on a canvas, as a person's picture is.

- **The Chat page** (`/chat`) follows the topic `chats` and lists **Home**
  first, then **Family**, then the others by their last message, each with
  its name (or its members' first names), the faces of up to 4 members,
  its last message's first line, its unread number (up to 99, then
  "99+") and a mark for mentions; a muted one is drawn quieter. A kind the
  page does not know is listed with its name and does not open.
  **New conversation** asks only "With whom?" and shows the people and
  groups the person may talk with as faces (`GET /chat/people`): one person
  opens the direct conversation with them, new or found again; two or more
  make a group, named after them until someone names it. The home is not
  offered there; it is added on "Who reads this". Its button reads "Start"
  until someone is chosen, then "Talk with Bob" or "Start with 2". Someone
  whose chat is `invited` sees New conversation only with the home's
  administrators.
- **The row Home** (`/chat/notifications`) is the person's notifications
  drawn as a conversation: each notification a message by the home, drawn
  with what a notification holds, its title, words, buttons and its
  answer, by their times with the oldest at the top, read from the
  notifications' own routes and live message, never from chat's. A notification's picture and who answered
  are not drawn. For a person who has chat, `/notifications` leads here. A
  notification with buttons not yet answered stands above the rest until
  it is answered, dismissed or its automation stopped waiting, and the row
  on the Chat page says how many wait ("2 wait for you"). One is dismissed
  as on the Notifications page. Notifications
  from the same automation with the same words, one after another, are
  drawn as one with how many and the last time ("4 times, last 18:42"),
  and opening it shows each. The row cannot be muted, left or removed, and
  has no writing field. A tap on a phone's notification of the home opens
  it. With chat off, and for a person whose chat is `none`, the
  Notifications page is as it is, in its place in the menu.
- **A conversation** (`/chat/<cv>`) reads its newest messages from the
  topic `chat:<cv>` and older ones a page of 50 at a time as the person
  scrolls up (when the top of the list comes into view; a button there does
  the same for a keyboard), in the order of their places. While earlier
  pages are read the page lets go of its newest end rather than of what is
  read, and when the person comes back to the end it asks with `since` from
  the newest message it holds (or loads the newest anew when more is missing
  than it holds); a message not yet stored is
  shown below all stored ones and takes its place once stored. Its name and
  Back stay at the top while the messages scroll, with a little space under
  them and a hairline in the page's border colour at the head's foot, so
  that messages scrolling under it never seem to touch it; "is writing"
  with the writing field stays at its foot above the bar, at the foot of
  the page on a PC, however short the conversation: the page fills the
  height the shell leaves it, and its messages take the room above the
  field, the newest just above it. Opening it, a new
  message while the person reads the newest, the person's view when it
  comes after the page was first drawn, and the foot growing while the
  person is at the end (lines typed, the faces after `@`), go to the
  page's very end, where the list ends above the field, so that the newest
  shows whole. A
  line begins each day (Today, Yesterday, then the date in the reader's
  language, with its year when it is more than 300 days back; days are the
  home's time zone's, and the page draws Today as Yesterday exactly at
  midnight), so that a message shows its time alone; a line of the
  conversation's own (the first message, who joined, a removed message)
  shows its time on a line of its own, apart from its words. At its top:
  its name, its pins (each with its end, if any: Pin offers no end, "until
  tonight", which is midnight in the home's time zone, or a date) and,
  where the home is a
  member, what it hears ("Home hears only messages with @Home and replies to
  Home", or "Home hears everything written here"). Below: the messages, a
  writing field, a Send button always beside it and a "+" that opens a
  small sheet: a picture or photo first (camera or gallery, one picture a
  message), then the home's own things to link
  (below). Each message shows its writer's face
  and name, its time, "edited" with the time of the last edit, its reply's
  first line as it is now ("a removed message" when it was removed), its
  picture ("picture no longer kept" where the keeping time took it, which
  the core answers with `410`; a camera's still says that it is coming, that
  the camera did not answer, or that it is one the reader may not see), its reactions with their counts, and, for
  the home's messages, its buttons with who answered and what ("Amy: I
  will"; buttons nothing waits for any more read "no longer asked": a press
  that finds its step no longer waiting is answered with the message as it
  is now, which takes its place, a routine's button still shown beside it
  and working), and
  under a
  message said to the home the home's mark: "Done" (with the rule's name
  for people who may see rules), "Home has nothing for this", "Not allowed"
  or "Came too late". A message written at a wall panel reads "Mum, at the
  Kitchen panel, on Dad's sign-in". A message that waited on the device
  reads "written 14:00, arrived 14:35", and shows one time where both read
  the same; the page says how long a message waited (`waited`) only for one
  written while the home could not be reached, not sent at its first try,
  or first sent a second or more after it was written (behind another, or
  after the page was closed), never for one sent at once. Each message has
  a visible "⋯" that offers Reply, React (👍 ❤️ 😂 😮 😢 🙏, and the
  keyboard's), Edit, Pin, on the home's messages Remove for me, Add to a
  list (below), and Remove,
  last, set apart and quiet, as the interface's other menus have their
  danger action; holding the message, right-clicking it, or Enter on a
  message that has the keyboard's focus opens the same. Reply and Edit put
  the cursor in the writing field, so that what is typed next goes there.
  Removing says that a removed message may already have been read, and may
  remain in a backup made before. `@` opens the faces of the people the
  writer may talk with here, its groups, Everyone (in a conversation of at
  most 20 people, or to who runs it; written as a name is, with a capital, in
  each language) and @Home; a message said to the home shows
  the home's face in the field before it is sent. On a keyboard Enter sends
  and Shift with Enter makes a new line; on a phone's own keyboard Enter
  makes a new line. A message being sent, sent, or not sent shows which;
  one not sent offers Send again and Discard. Unsent text is kept for each
  conversation on the device, and what is written while the connection is
  lost waits in the browser's local storage, text only (at most 100
  messages for 7 days), and goes in order when the home answers again; a
  picture is offered only while the home answers, and meanwhile editing,
  removing, reacting, pinning and answering are not offered. A picture is
  made on the device (`chat/remake.ts`, sharing `kit/encode.ts` with a
  person's picture): WebP, or JPEG where the browser writes no WebP, at
  lower quality each time until it fits, with its small form at 320 px;
  the file's own bytes never leave the device. It is uploaded with Stop
  and then written as a message with the same key on every try; a refusal
  is said in words (`too_large` by its code, and by `413` from whatever
  stands in front of the hub). Words typed while a picture is sent stay in
  the field to be sent next; only the words sent with it go (all of the
  field stays when those were changed meanwhile). A picture
  message is written at once, never queued, so it may reach the hub before
  text written earlier that still waits; the written times show the order.
  A shown picture is fetched with the session into an
  object address only while it is in or near the view, and let go when it
  leaves it or the message goes. A tap shows it whole in a view of the
  page itself, with its writer, its time and Save (no Save at a wall
  panel); Escape, a tap outside and Back close it, and focus returns. It
  never opens a new tab; links to web addresses do. No answer, a fault of the hub and "too
  many" are not refusals: the same message goes again with the same key,
  and nothing after it goes first; any other refusal leaves it "not sent",
  the rest go on, and a waiting reply to it is held as "not sent" too.
  Nothing leaves the queue unseen. "Amy is writing…" shows under the
  messages, and "Seen" with the faces of those who read up to a message, in
  conversations of at most 20 members. A direct conversation whose other
  person was removed from the home is named by them (`gone`, by the name
  the chat file keeps), on its page and in its row, and so is one whose
  other person is out of it while of the home (`out`, by their name now,
  their messages and the lines of their leaving and coming back under that
  name, not marked as no longer here); either counts nowhere: not in the
  number of its people, the writing marks, Seen, Everyone, `@` or "Who
  reads this" (`present` in `chat/sync.ts`). A person who
  is out of the
  conversation sees "You are no longer in Trip", and the page drops its copy
  and what waited there. A page told to load again (`reset`) loads the
  conversation anew and shows what its person wrote that the home no longer
  has as "not sent" (a restore), but nothing written before the newest
  page's first message: after the home's chat was erased, a conversation
  starts anew with its first line, and one that is no more says "You are no
  longer in Trip". A removed message's mark carries its key to its writer,
  so a removed one is never taken for not sent.
- **Two views**, each person's own choice on Settings › Chat
  (`ChatPersonSettings.view`): **Bubbles**, which a person has until they
  choose, each message as wide as its words, its bubble at most about 75 %
  of the column, the person's own on the right in the tint their messages
  have, without face and name, the others' on the left with face and name
  (no name in a direct conversation; a run of messages by one writer,
  written the same way, shows them once, at its first message, and the line
  of a message written at a wall panel always shows), the home's on the left
  with its face, the time small at the end of the bubble and the `⋯` beside
  it; and **Standard**, one choice away, each message a row across the
  column with its writer's face, name and time. The lines between days and
  the conversation's own lines stand in the middle in both. Both are one set
  of markup: the list carries the view's class (`is-bubbles`) and each
  message what it is (`is-mine`, `is-home`, `is-via`, `is-run`), and
  `chat.css` draws the rest, so replies, reactions, buttons, pictures,
  marks, the menu and what a screen reader reads are the same (a name not
  drawn is still read). The view comes with the person's chat settings, read
  when chat's part loads, before a conversation is drawn, once for each
  person signed in, and again when the event connection opens again after a
  reading that failed, never on a draw (`own` and `viewOf` in `chat/api.ts`,
  which keep the last answer of `GET` and `PATCH /people/{id}/chat`, whose
  `view` is left out for Bubbles); until it comes, and where the person
  chose none, they have Bubbles. A choice on Settings › Chat is drawn at
  once, and the notice that someone else set the person's password comes
  from the same reading. The Chat card and a wall panel draw the signed-in
  person's, by the same rule. The row Home keeps its own drawing.
- **Add to a list** in a message's menu, before Remove, turns what a
  message says into items of one of the home's lists, through the lists'
  own routes: `GET /lists`, and `POST /lists/{id}/items` with only the
  item's `text`, so each is added as if typed on the list (never twice, and
  what the list remembers of quantity and section applies). It is offered
  on any message with words that is not removed, the person's own,
  another's or the home's, never on a line of the conversation's own or a
  picture without words, only while the home answers, never at a wall
  panel, and only when the person may change a list (the right to control
  it, as a list's page judges it) that is not hidden (`List.hidden`, left
  out as the Lists page leaves it out). The lists are read once, when a menu
  first needs them, and again each time the sheet opens; when that leaves
  none to add to, the sheet says so. The sheet
  (`chat/AddToList.tsx`, a part loaded when it is first opened) holds the
  message's words as plain text, a mention as the name, a value as the
  reader sees it, a link as its address, in a field the person can change;
  the lists they may add to by name with their kind's icon, the one chosen
  last on this device (kept for each home and person) already chosen, else
  one of the home's main lists; and "Add to Shopping". Each line that is not empty is an
  item of at most 200 characters, at most 20 at once, added one after
  another; a line too long ("“…” is longer than 200 characters") or too
  many lines are said before anything is added, never cut. A toast names
  the list and opens it; a refusal is said in the lists' own words, what
  was added stays added, and the field keeps the lines that were not.
  Nothing is written into the conversation and the item keeps no link to
  the message. What a message links (next) is left out, and a message that
  only links has nothing to add.
- **The home's own things in a message.** A message links up to 5 of them,
  its parts `ref` ([API](../contracts/api.md#chat-kept-in-homesm)), and may
  hold nothing else. Below its words each is a card (`chat/Links.tsx`, a
  part loaded with the first of them; the message keeps the cards' room
  meanwhile, so that the end of the page stays where it is) with the
  thing's icon, its name, how it stands now and an arrow, and a press opens
  the thing where the interface shows it. A list has its kind's icon and
  how many are left ("14 left", else "Nothing to do"), and opens at
  `/lists/<id>`. A device says what its tile on the home screen says
  (`home/says.ts`, which both use) and has the tile's switch where the tile
  has one and the reader may use it; one linked by a part is that part, and
  it opens at `/device/<id>`. An event has the day ("Yesterday", "Today"
  and "Tomorrow" by that name, else its weekday and date) and the time, in
  the reader's clock format and in the home's zone or the device's as the
  Calendar tab has them, and opens the event's sheet of the Calendar tab
  over the conversation. A room has its icon and its name and opens at
  `/room/<id>`. A routine and a scene have the button that starts them for
  who may run one (`mayRun`), as a button on the home screen does, which
  asks first when it commands a protected kind; an automation, which only
  people who may see rules are told of, says whether it is on, and an
  archived one is off. All three open as from the Automation page: the
  editor for who may change them, else their runs. Name and state of a
  list, a device and a room are the page's own (`deviceById`, `reading` of
  the topics `devices` and `values:<id>`, `placeById`, the lists' kinds from
  the Lists page's store), never the message's, so that a card changes with
  the thing and is what this reader may see. Those of the others are the
  message's, as the core made them for this reader, and the message is read
  again when the topic `calendar` names the event's calendar, when the topic
  `rules` says that the document was saved or removed (followed for an
  automation's card, whose reader sees rules), and when it is drawn again
  more than a minute after it was read last. One the reader does not
  see, or that is gone, is a quiet line, "A list you cannot see", that leads
  nowhere and names nothing. A thing of a kind the page does not know shows its `alt`.
  "+" beside the writing field (`chat/AddLink.tsx`) offers "Picture or
  photo" first, where a picture may be added now, and then only the kinds
  the person has any of; without either there is no "+". The sheet opens
  once the rooms, the routines, the scenes and the automations are read,
  0.3 s after the press at the latest, so that no row comes in under a
  finger. A kind opens the
  editors' own picker (`editor/pick.tsx`) with those the person sees, less
  the hidden ones: devices by their rooms, one of several switches by each
  of them; events by their days, from yesterday on for 60 days, less those
  the person sees only as busy; rooms by their floors; routines, scenes and,
  for people who may see rules, automations by name, less an assistant's
  drafts and archived ones. What is chosen stands above the field, each with its
  own ×, and goes with the message: without words, at a wall panel and
  while the home cannot be reached too, where it waits with its message. An
  edit opens with the links the message has; one its writer no longer sees
  goes with the edit.
- **"Who reads this"** (from the conversation's name) is one sheet over
  the conversation, at the conversation's own path: its
  members, as people (a group's name only to those who may see the group);
  whether the home is in it and what it hears; the automations that listen
  or write there, by name for people who may see rules, else how many
  ("2 automations"); whether words may be passed on; and where the messages
  are kept, in the words of the page that turns chat on. For who runs it,
  adding and taking out members (with "Show earlier messages" when adding
  by hand, which writes "Earlier messages were shown to Bob"), adding the home (a line says who added it, and who took it out), and its name; the two settings, what the home
  hears and "Automations may pass on what is written here" (with the line
  that words passed on are no longer chat's to erase), sit behind one
  labelled step, "More". Who may not be added says why: "Bob was not
  added: Bob and Ted may not talk", with where an administrator changes
  that, or that the conversation has its 100 people; so does who could not
  be added when one of its groups or the residents grew, and, in Family,
  who is left out ("Left out: Leo and Mia"), each by the name the header
  gives them (`ChatNotAdded.name`, `left_out`), for who runs it; after
  adding, the answer's list (the request's and the header's together)
  until the header's number moves on, then the header's own again. For
  every member: their alerts here (everything, only mentions and
  replies to them, or nothing), mute for an hour, until tomorrow morning
  (07:00 in the home's time zone, worked out by the page) or until turned
  back on, Leave (not in Family) and Save this conversation (below, at
  Settings › Chat).
- **The Chat card and a wall panel.** The card (`chat/Card.tsx`, in chat's
  part; home screen, above) is placed only by a member, and is offered only
  in the layer this browser edits for itself: the signed-in person's own,
  or on a wall panel the hub knows that has a PIN, the panel's own; its
  conversation is picked from the person's own, Family first. "Use for
  everyone" leaves Chat cards out of the home's layer: they stay in the
  person's own, in their places and pages and among the favourites after
  everyone's (as many of those as leave room within the 50), those of a
  kind of screen's own layout under that kind (`screens.<kind>`). It is large from the start and never small,
  and shows the newest 3 messages when wide, 6 when large and 8 when full,
  which scroll in the height that size gives them, or in what a taller card
  beside it leaves, the newest in view. To whoever is not in its
  conversation, has no chat or is in a home with chat off it is not there,
  without a word or a gap; while the page is arranged one line says that it
  shows only to the conversation's members.
  Its `⋯` opens the conversation at that message; the card itself moves no
  read mark, and so does not count as its conversation open: alerts for it
  come as usual. It is
  drawn in the signed-in person's view, with the lines between days, also
  on a wall panel. In panel mode it
  is offered only on a panel the
  hub knows that has a PIN, and the step that puts it there says "Whoever
  leaves panel mode here can read all of your conversations." There it is
  drawn in the panel's text size and offers only reading, writing, and
  changing or removing what was written at that panel in the last 5
  minutes: no reaction, pin or button (the home's buttons are shown
  without action), no change of other messages, members or settings, no
  "Who reads this", search or saving, and the page sends none of these. It
  shows no overview, alert or count of the signed-in person's chat, moves
  no read mark, sends no writing mark and clears no notification. Writing
  there asks "Who is writing?", with the conversation's members' faces and
  "Someone", and sends the message marked as written at that panel. After
  its 5 minutes such a message is removed only by who runs the
  conversation, or in a direct conversation by the person whose sign-in
  the panel uses. A camera's still is shown there only when that camera's
  card is on the screen the panel shows: when the panel's own layer or the
  home's layer saved for everyone names it, each by its layout for a wall
  panel, less what the panel's layer, or the home's layer itself, hides;
  where neither is saved, every camera its sign-in may see. A still the
  picture routes refuse there is shown as a picture from a camera it cannot
  see.
- **Alerts and a hidden tab.** In a browser the page shows a chat alert as
  it shows a notification, unless its conversation is open on its own page
  in a tab that is shown. Inside the phone app it does not: the app's own
  notification is the alert there. A person's alerts have no setting of
  their own for showing the words (on the phone's lock screen they are
  hidden already), and their quiet times are the home's quiet hours.
  In a hidden tab the page keeps the
  overview (`chats`) and the count (`chat_count`) and lets go of open
  conversations, which come back with `since` when the tab is shown again.
  The page knows it runs inside the phone app by `homesm-android/` in its
  user agent, which the app's web view adds. The app depends on two keys
  the page keeps in the browser: it reads `homesm.panel` in `localStorage`
  (the wall panel, `state/panel.ts`) and shows no chat alert under a
  panel, and it removes `homesm.home` from `sessionStorage` (the home the
  tab shows, `api/client.ts`) before it opens a tapped alert's
  conversation, which then opens in the session's home. Either key is
  changed only together with the app. A file the page makes itself (a
  `blob:` link with `download`) is saved by the app up to 4 MiB, one at a
  time with one more waiting; a larger file is a link to the hub, as chat's
  saving is, which the app downloads as it comes.
- **The page's own pace.** A read mark goes at most once in 2 seconds for a
  conversation, a writing mark at most once in 3. What waits on the device
  goes again after a fault of the hub after 2 seconds, doubling up to 60;
  after "too many", after the time the core said; after no answer, when the
  event connection opens again. A sign-in that ended, the person's hours
  and the home network only hold it until the event connection opens again
  once the person may use the home: each home and person has a queue of
  their own, so another person signing in on that browser never sends it.
  What the page holds of chat in memory (the copies of conversations, the
  overview, alerts and the count) is the signed-in person's and goes at
  sign-out or when another person signs in; the answer to a sending made
  before that is dropped, never applied to the new person's. A message the
  home answers `not_member` is being out of its conversation, as being out
  is: what waited there and its unsent text go, and the person is told. A
  reply whose message is not there (refused and discarded, or not in a chat
  file restored since) waits again and goes as a message of its own.
  It goes also when chat's pages were not opened since the page loaded: the
  first load opens the door to chat's part when the connection opens and
  this home's and person's queue holds a message that waits; not in panel
  mode, where chat's part loads only for a Chat card the panel shows.
- **Search** (on the Chat page) covers the conversations the person is in,
  a word or the start of one, newest first, 50 results a page, and says
  how far back it looked. Its results stand by conversation, each with its
  writer (named as the answer names its writers, `ChatSearch.people`; one
  no longer here by the name their messages stay under, "no longer
  here"), its time and the words around the find; a tap opens the
  conversation at that message, with the page around it. One search runs at
  a time; one the core answers `limit_reached` (`chat_search`) goes again
  after its `retry_after_s`.
- **Settings › Chat** (`pages/settings/Chat.tsx`, loaded with Settings and
  its own texts; the words of where messages are kept are `chat/kept.tsx`,
  shared with "Who reads this"). For an administrator of the
  home, before the switch, what turning it on means: where messages are
  kept; that whoever holds the hub or can make its backups can read them,
  and that an administrator can set a person's password; that
  administrators cannot open conversations they are not in; that from away
  chat needs the home to be reachable (Remote Link or a VPN); and that a
  backup holds the messages. In a flat of a building it names the
  building's operator as the one who runs the hub, and says that a flat's
  chat has no backup. Then the switch, on and off, and the keeping times
  (messages 365 days, pictures from people 90 and from automations 30 at
  first; in a building at most the installation's longest), with the line
  that a shorter time takes away what was written before only after 7
  days, while members can save theirs. Turning it on writes the home's
  first message in Family, which alerts nobody: "This is the chat of the
  people who live here. Write @Home to ask the home something; it hears
  nothing else. Messages stay on the hub at home. Whoever holds the hub or
  its backups can read them; administrators cannot open conversations they
  are not in." Turning it off says that the messages stay kept, closed. "Erase all of the home's chat" says that it
  takes effect after 7 days, that every member is told at once and can
  save theirs, and that it can be taken back until then; a coming erase is
  shown with its day and "Take it back", and one that could not be read is
  said, with Try again, never taken for none. For each person, while the
  home keeps a chat file, with chat on or off (with chat off the home's
  chat settings say so, `ChatSettings.kept`): "Save my conversations" (one ZIP
  file of every conversation they are in, with its messages as data and as
  text, and its pictures) and "Erase my messages" (all at once, with the
  home's messages that hold their words). Saving, all or one conversation,
  is never offered at a wall panel. It is a part loaded when first asked
  for (`chat/Saving.ts`): the file is read with the session and handed to
  the browser as a download once it is whole, a toast saying how much has
  come, its pieces joining the file in the browser's own store as they
  come (at most 8 MiB of them held loose in the page); while the hub makes
  another saving (`limit_reached`, `chat_export`)
  it says so and asks again after the time the hub gave, at most 6 times,
  then offers Try again; a saving that stops before its file is whole is
  said as failed and hands nothing over, a sign-in that ended (`401`) leads
  to signing in as every request does, and any other refusal is said in
  words. Inside the phone app (`homesm-android/` in the user agent) both
  are a plain navigation to the file in place of this, with no download
  attribute: the app takes it from the page's navigation, streams it to
  disk and says the hub's refusal in its own words. Undoing a turn-on,
  from History, turns chat off and keeps the messages. Restoring a backup brings chat
  back only where the home has none or its chat was erased first, and the
  restore page says that messages removed since the backup come back with
  it; restoring one home says what becomes of its chat as the check gives
  it (`HomeRestore.chat`): it stays as it is here, without whoever the
  restored home no longer has or its rights forbid; it comes back from the
  backup, with the messages removed since; or none comes back. Moving a home
  away while it keeps chat says that chat does not move and is erased first,
  and does not offer the run.
- **A person's own chat settings** are on Settings › Chat
  (`PATCH /people/{id}/chat`) and are the person's alone: "How your
  conversations look", Bubbles first and chosen until they choose, then
  Standard, each with a small drawing of itself made of styles alone and a
  line saying what it is, the same on every device of theirs (choosing one
  sends `bubbles` or `standard`); "Show
  others when I am writing and what I have read", on at first, with the
  line under it "When this is off, you do not see this of others either.";
  and which of their outside channels is told of mentions and direct
  messages, off at first, with the line that it says only who wrote where,
  never the words; a failed reading of their outside channels is said,
  with Try again, never taken for none.
- **The first time** a person opens Chat they are told the same, in the
  same words, as the page that turns it on says, and it stays on "Who reads
  this". That they were told is remembered on the device, for each person
  and home: on another device, or after its storage is cleared, they are
  told again. When someone else set the person's password or turned off their
  second step, Chat says so at their next sign-in, with who and when.
- **Rights.** The rights editor (`pages/settings/Rights.tsx`) has a row for
  chat, for a group and for a person's own rights: its level
  (`Rights.chat.level`: full, invited or none) and "May write with" (the
  groups of `Rights.chat.with`). On a ready-made group, `Rights.chat` left
  out is the core's default for that group, and an empty object means that
  the group sets nothing. The row says that a person's chat is stopped by
  taking them out of the groups that give it, or by setting those to none. The page of Young ones, and of any group whose chat names
  whom its people may write with, says it in words ("Children may write
  with Hosts, Inner circle and Young ones, and with the home's
  administrators"); a `with` that names a removed group shows that. What
  a person may do shows their chat level and who gives it; where nobody set
  one (`Person.effective.chat.level` left out) it shows Full for someone who
  lives here and When added for anyone else, as chat's own check gives
  them, and says that it is not set.
  Removing a person, while chat is on or while it is off in a home that
  keeps a chat file (`ChatSettings.kept`; also when that cannot be read,
  since Stay is the default), and always in a household of more than one
  home (`Session.homes`), where the choice holds in every home, asks
  whether their messages stay or go, and says that a removal at once
  leaves the person no time to save theirs.
- **Accessibility:** a conversation is a list whose items read writer, time
  and text; new messages arrive in a polite live region, writing marks in
  none; reactions are read as a count with their name; a picture has a
  text ("Picture from Amy, 18:42"; a camera's still one the reader may not
  see reads "a picture from a camera you cannot see"); targets of 44 px;
  text readable at 200 % zoom; contrast as WCAG 2.2 AA; reduced motion
  respected; everything by keyboard.
- **Texts:** every text in every language, through `t()`, each language with one word for each thing (`tests/chat-texts.test.mjs`):
  in German, for example, Chat, Unterhaltung, Familie, Zuhause (the home's
  name in a conversation, so `@Zuhause`), erwähnen, stumm, anheften, Gesehen,
  "schreibt…".
  Notifications, people, groups, automations, rules and routines keep the
  words the rest of the app uses. The words an
  automation's author wrote are shown as written; its values in each
  reader's language and units, through `text/format.ts`. A mention, a
  group and a value are drawn from what the core gives each reader, never
  from what the writer's client wrote.
- **Sizes**, as the core holds them: a message of 4,000 characters, 20 mentions, 12 different reactions, 5 pins,
  a group's name of 40 characters, 100 members in a group conversation; a
  picture made anew at most 1,600 px on its longer side and 512 KiB, with a
  small form of at most 16 KiB; a page of history of 50.

## Several homes

**Homes on this hub** ([API, "Homes of this installation"](../contracts/api.md#homes-of-this-installation))
add to the UI only when there is more than one:

- **One home: nothing.** No switcher, no Homes tab, no picker of homes; an
  administrator finds **Settings → Homes → Homes on this hub** with **Add
  another home** (`pages/settings/HomesHere.tsx`, in the Homes section's
  chunk), which with several homes also lists them to open, rename and
  remove. A home that keeps chat is not removed (`409`, field `/chat`),
  and the page says why: its chat is erased first, on its Settings › Chat,
  which leaves its members 7 days to save theirs; the Building page says
  the same of a flat.
- **A tab shows one home.** Opening another home of this installation keeps
  it for the browser tab (`sessionStorage`, as a linked home) and loads the
  page again with every request at `/api/v1/homes/{p_…}/api` and the event
  connection at `/api/v1/homes/{p_…}/events` (`api/client.ts`, `here`);
  the person is themselves there, so every page works as at home, the
  settings included. The home plain paths answer for is `Session.home`; a
  home the person can no longer open gives way to it at start.
- **The switcher** (`shell/HomeBar.tsx`) shows when the person may open
  more than one home here (`Session.homes`), or uses Multihome: the shown
  home's name, and a list of the homes here (with their devices) and the
  linked ones. The Homes tab stays Multihome's.
- **Adding a device** asks **Which home is it for?** above the ways and
  each way's page (`pages/add/WhichHome.tsx`); choosing another home opens
  the same page in it, so the pairing window or conversation is that home's.
- **Moving a device:** **Move to another home** on its page, for an
  administrator (`pages/MoveHome.tsx`, a chunk).
- **A home's time zone and location:** **Time zone** on a home other than
  the first in Homes on this hub, for anyone who may configure that home,
  as the API allows (`pages/settings/HomeTime.tsx`, a chunk, with the zone
  and location controls of Settings → Home, `pages/settings/Where.tsx`):
  "The same as Linden House (Europe/London)", naming the first home, whose
  are the installation's (the screens never say "installation"), or **Its
  own**, a zone and a location, the location left empty to keep the first
  home's. Someone who is no administrator sees in Homes on this hub only
  the homes and the button. A home's row names its own zone. **Settings →
  Home** of the first home changes the installation's zone and location;
  of any other home it offers the same choice for that home and saves it
  with `PATCH /installation/homes/{id}`, never with `PATCH /system`. A page
  formats its home's times in that home's zone (`System.time_zone`, read
  again on the topic `system`). A row's buttons wrap before its title is
  squeezed.
- **Notifications** of a person who may open several homes here say which
  home they came from ("Garden flat · Leak in the kitchen"), in the list, the
  toast and the system notification (`state/notifications.ts`, the names
  read once from `/installation`); one from another home than the page
  shows names its cause only when that is a person: a rule or a device of
  another home has no name here.

Multihome ([API, "Several homes"](../contracts/api.md#several-homes)) adds
to the UI only for a person who turned it on, and only what they use:

- **Nothing for anyone else.** A person who has not turned it on sees one
  thing of it, the switch in **Settings → Homes**; there, an
  administrator also makes the codes that add this home to someone's
  Multihome and sees the homes that may open it. No tab, switcher, picker
  section or mark appears for them. A device someone showed here from
  another home is this home's device for everyone: shown everywhere with
  its home ("Hall lamp · Home-1", `deviceName` and `partName` in
  `text/names.ts`), with a small home badge on its tile
  (`home/fromHome.tsx`), grouped by its home rather than a room ("From
  Home-1", folded after the rooms, `home/OtherHomeSections.tsx`; a group of
  the list of devices), never among the new devices to place, and "Home-1
  not reachable" when so; a rule that uses it is marked "Depends on
  Home-1". The modules topic, which names the homes, is read while there
  are such devices.
- **The Homes tab** (`pages/Homes.tsx`, a chunk) is first in the menu with
  Multihome on: a card per home, this one first, the other homes of this
  installation, then the linked ones, and "Add a home". The page
  is above every home: the sidebar names the person's homes, not one of
  them, and no switcher is shown on it. A card's address, its link and
  "Remove this link" are in its details, behind "…".
- **Opening a home** keeps this page and switches what it talks to: the
  chosen home is kept for the browser tab (`sessionStorage`), the page loads
  again, and every request but this home's own (sign-in, the switch, the
  Homes page) goes to `/api/v1/homes/{id}/api`, the event connection to
  `/api/v1/homes/{id}/events` (`api/client.ts`). The other home's session
  carries the link's narrowed rights, so the pages show what the link may
  do as they do for any person. The switcher above every page
  (`shell/HomeBar.tsx`) says which home this is and lists the others (from
  the Homes chunk). A home that cannot be opened shows why and the way back.
- **Pickers:** a list of devices in the rule editor (triggers, conditions,
  steps, scenes' settings, a recipe's blanks) and the card gallery's cards
  of a device or a value can end with a folded **Your other homes**, given
  the same choices built from another home's devices (`others` of `pick()`,
  `choicesFor` with a list); it is a chunk of its own (`pages/OtherHomes.tsx`),
  loaded only for a person with Multihome on and shown only with homes
  linked. Picking one asks "Show Home-1's Hall switch in this home?", shows
  it through the core and answers the device here.
- The settings section (`pages/settings/Multihome.tsx`) is a chunk; the
  first load carries the switcher and the badge, about 5 KB with their texts.

A building ([API, "A building"](../contracts/api.md#a-building)) adds to
the UI only once it is chosen:

- **Choosing it:** the first run's small link "Setting up a building with
  several flats?" names the building instead of the home
  (`shell/FirstRun.tsx`), and **Settings → Advanced → Use for a building**
  asks of each home whether it is a flat or the common areas
  (`pages/settings/Building.tsx`, `UseSection`, a chunk). There a building's
  administrator with `administer` also uses it as a household again while
  it holds one home. A household sees nothing else of it.
- **Building** in the sidebar, for the building's administrators
  (`Session.installation`; `pages/Building.tsx`, a chunk): the homes with
  their kind, lived in or vacant, members, devices and a pause of their
  rules, **Add a home**, **Open** for the common areas and a vacant flat,
  **Pause rules** and **Resume the rules**, removing a vacant home; what the
  common areas share with each flat, with **Share a device** and **Stop
  sharing** (a place is shared through the API); every
  device as hardware with its home, a flat's with **Stays with the flat**;
  a flat's devices and values against its limits, with **Limits** to raise
  them; **Time zone** on every home but the first, for those with
  `configure`, as in Homes on this hub;
  the people who sign in, with their homes and who runs the building. On a
  phone it is one tap from **Settings → The building**.
- **Moving in and out** ([API, "Moving in and moving out"](../contracts/api.md#moving-in-and-moving-out)):
  **Move in…** on a flat makes an invitation with the resident's name and
  shows its code and a QR code of `/move-in?code=…` once, with those
  waiting and **Withdraw**; **Move out…** on a flat that is lived in opens
  the check (`pages/MoveOut.tsx`, shared with Settings): who leaves and
  whether they keep a sign-in here, what goes (a flat that keeps chat is
  told that its chat is erased with its pictures, and that its members are
  told and can save theirs until then, `MoveOut.chat`), each device's fate
  (a device whose module is not running is marked, to be reset by hand),
  **Now** or
  **At a time**, and the move-out that waits with **Withdraw**. The move-in
  page (`shell/MoveIn.tsx`, a chunk) takes the code with a new user name
  and password in place of the sign-in page, or the code alone for someone
  signed in already. The moves' requests are in `api/building.ts`, loaded
  with these pages and not with the first page.
- **What the common areas share** shows in the flat as its devices do,
  folded after the rooms under the common areas' name
  (`home/OtherHomeSections.tsx`), never among the new devices to place.
  Its activity on its page is the flat's own commands to it, and a cause
  from another home of the building reads "by the building"
  (`pages/causes.ts`).
- **Settings → The building** (`BuildingSection`), in a building: what the
  building's administrators see of this home, a pause of its rules with
  who paused them and, for its administrators, **Resume the rules**; in a
  flat, for its administrators, **Found when you moved in** (the documents
  set aside, **Take over** or delete), **The flat's data** (the export and
  its readings as CSV, downloaded by the browser) and **Moving out…**, where
  the residents may leave their own devices to the flat.
- **Adding a device in a flat** offers a flat's people only the
  conversations that prove they hold what they add (`possession`,
  `pages/add/connect.ts`); the building's administrators see them all.
- **A limit reached** is said by its name (`Error.limit`, `state/errors.ts`):
  a flat at its devices or values, too many pages of the building open, a
  network busy with the building's commands ("Try again in a moment.").
- **What is the installation's** follows the installation right: the
  sections Home, Remote Link, Backups, Updates, Safe mode and Advanced show as the
  installation right allows (`runs()` in `state/system.ts`), and Homes on
  this hub is the Building page's.

## AI assistants

Two places, for the core's local MCP server, which is
[in testing](../README.md#where-it-stands)
([MCP](../contracts/mcp.md), [API, "AI assistants"](../contracts/api.md#ai-assistants)).

**Settings → AI assistants** (`pages/settings/AiConnections.tsx`, with
Settings' chunk), from `GET /assistants`:

- **The person's connections**, each with what it may do (**View only** or
  **View and control**), when it was made and last used and **Withdraw**,
  which asks once. One made from away is listed as "Claude, from anywhere",
  with the host that vouches for the client.
- **On the home network**: **Connect an assistant** makes a connection with
  a token, shown once with the configuration for Claude Code and Claude
  Desktop.
- **From anywhere**: for an administrator the switch **Let assistants
  connect from anywhere** (`PATCH /assistants`), for everyone else the
  sentence that says how it is set. While it is on, the **Address for the
  assistant** with **Copy** and the steps in Claude: the address the core
  names (the home's address at Remote Link) or, on a page opened from away
  over `https`, the address the page was opened at; a home that has neither
  says that it gets one when it is linked to Remote Link.
- **Other people's assistants**, for an administrator, each with its
  person's name and **Withdraw**.

**The page that asks** (`pages/AssistantConsent.tsx`, a chunk of its own) is
what `/oauth/authorize` draws, where an assistant that connects from away
sends the browser. `app.tsx` shows it in place of the sign-in page and of
the shell, so it works for a browser that is not signed in:

- **Not signed in**: the home's name, "Sign in to connect an AI assistant to
  this home." and the sign-in form, with the second step as at home.
- **Signed in**: the page gives the parameters it was opened with to the
  core (`POST /assistants/authorize`) and shows who asks: "Connect Claude to
  your home?", the host the client comes from, where the browser goes
  afterwards (a warning when that is a program on the person's own
  computer). A client that registered itself (`known_by` `registration`)
  chose its own name: its heading carries the host beside the name
  ("Connect Claude (client.example) to your home?"), and a warning says
  that the assistant gave itself the name and the home cannot check it.
  Under either come the lines that it asks before it commands a lock, an
  alarm, a garage door or a gate, that what it reads goes to the company
  that runs the assistant, and that it can be withdrawn. Then two buttons of the same weight, **View
  only** and **View and control** (the second only when the core offers it),
  each with its line, and **Cancel**. Nothing is chosen in advance.
- **A choice** asks the core again with the decision and sends the browser
  to the address it answers (`location.assign`, since the page's content
  security policy lets no form leave the home). An answer that already names
  an address, for a request the client is to be told about, is followed at
  once; the core gives one only for a client known by its own document.
- **A request the core does not take** (a client it does not know or cannot
  read, a redirect address that is not the client's, a fault in the request
  of a client that registered itself, ten connections already, too many
  tries, assistants not let in) is said in the page's own words, with
  **Open your home**; the browser is sent nowhere.

The page loads nothing before it is opened: the first load carries only the
check of the address in `app.tsx`.

## Charts

Every chart is one component, `pages/Chart.tsx` with its styles `chart.css`
(a chunk of 14.9 KB and 3.7 KB of styles, loaded with the first page that draws
one); what charts share is in `pages/chartKit.ts`, with no chart library. It
draws in SVG at the width it is shown:

- **A history** from `/history/samples`: a measured value as a line, with the
  band between its lowest and highest when the core sends statistics; a state
  that switches as a band; a total's statistics as bars.
- **Bars by period:** each bar stands over its own period, an hour, a day (23
  or 25 hours on the days the clocks change) or a month, from its start to its
  end in the home's time zone (`periodEnd`, `periodsOf`). The chart's time
  always holds every bar's whole period, so the period still running (today
  on the Energy page, the hour now on a device's page) is drawn inside it. One
  series or several, stacked in the order given: values above zero upward
  from the zero line, each on the one before it, values below zero downward
  from it; nothing (null or 0) takes no room. Each series has its name and
  its colour: a colour of the flow picture (`grid`, `sun`, `battery`, `car`,
  `home`, `rest`, `estimated`, `gas`, `water`, `energy/colors.css`; gas
  never red), so an energy series is
  the colour it has in the picture, or `--chart-1` to `--chart-4`. A series
  marked `below` holds amounts drawn under the zero line (energy charged or
  returned), read out and listed as they are, never signed; one marked
  `hatched` (an estimate) is filled by an SVG pattern of stripes in its
  colour, and its swatch in the legend is striped too; one with `say` gives
  its value in words for the readout (a signed power: "500 W returned").
- **Areas** (`areas`): the same periods and stacks drawn as shapes, each
  period's value flat over it and the periods one after the other joined
  while they stand on the same side of zero: a day's power in 5-minute
  slots, as many as the answer gives.
- **Lines over them** (`lines`, each over periods of its own, so an hour's
  forecast lies over 5-minute slots, never stacked with the series):
  `dashed` (the home's use), `faint` (a forecast) or `band` (a hatched band
  from zero up to its value, an estimated share). Over areas a line runs flat
  over each of its periods, joined to the next; over bars it is a short mark
  across each bar. The readout and the table name
  each line's value at a period by its step that holds the period's middle.
- **A legend** above a chart of more than one series or line gives each one's
  colour and name, in the order given, a line's swatch a stroke of its kind.
- **The value axis** names its unit above its numbers, the unit its largest
  value is shown in (`displayUnit`: kWh from 1,000 Wh, the person's
  temperature unit), and its numbers are round in that unit. Each value
  (the table, what a screen reader is told) is written in its unit with
  the chart's `decimals`, or by its `format` where a view writes its
  figures its own way (the Gas and Water tabs' litres).
- **The time axis** follows the home's clock (`homeZone` and the calendar's
  zone sums, `calendar/time.ts`), never the browser's offset: every 1, 3, 6 or
  12 hours at those hours, every day, second day, week or second week at
  midnight (a week from the region's first day, the second weeks the same
  whatever the range), every 1, 3, 6 or 12 months on the first, the finest
  step that leaves 90 px between ticks (56 px for days), or the one finer
  than a step that would name fewer than two, with a tick more than room was
  counted for. Second weeks are a step only for a range of a month at most
  (31 days and an hour): a longer one is named by its months. So a month of
  day bars is always named by its days, never by one "Nov": every week where
  its weeks' ticks stand 56 px apart (a 360 px phone's), else every second
  week (a 320 px phone's month reads "1 Sun, 15 Sun, 29 Sun"); a 30-day
  month takes every week from a 240 px plot, a longer one or one with a
  clock change from a little wider, February from about 224 px.
  On the days
  the clocks change, 06:00 stands 7 or 5 hours after midnight, and an hour
  the clocks skip has no tick. A tick of day or month bars names its day or month
  under its middle, those with no bar too. A tick's words stand centred under
  it, moved in at the chart's edges only as far as they must to stay whole
  (`tickX`, with the width of the words estimated from their letters,
  `kit/textWidth.ts`): the last tick, at the right edge, is never cut.
- **A pointer or the arrow keys** show a moment: the readout, read out as it
  changes, names the period ("Nov 25, 2026" or "Nov 25, 2026, 2:00 PM–3:00
  PM", as the region writes dates) and each series' value ("Drawn 2 kWh and
  Returned -500 Wh"), then a period's own words where the bars give them
  (`notes`: an hour corrected by hand, "… · Corrected on Dec 3 by Amy"). The
  first key pressed reads the last period with a value in
  any series or line but a faint one (a forecast, which runs on with what is
  expected) itself, so a day's power, empty after now, starts at now; each
  next one moves a period.
- **"Show as a table"** under every chart opens the same values as a table,
  for a screen reader and for reading exact figures: a row per period or
  reading (the latest 1,000 at most, which it says), a column per series and
  line, and with `notes` a last column "Note" of words, or the average,
  lowest and highest of statistics; a chart given
  `asTable` lists those bars in place of what it draws (a day's power by the
  hour). "Hide the table" closes it.
- **"Save as CSV"** beside it makes the table's rows a file in the page,
  with no call to the core (`kit/csv.ts`, a chunk loaded when a file is
  first asked for): the rows the table shows (the latest 1,000 at most),
  each period or moment first as the table writes it, in the home's zone,
  then each value as a number with a dot decimal and no group separators,
  in the unit its heading names ("Drawn (Wh)", "Value (°F)": the person's
  temperature unit, energy in Wh and power in W however the table shows
  them), a state's words and a note as they are, an empty field for none.
  Comma-separated, a field holding a comma, a quote or a line end quoted
  with its quotes doubled (RFC 4180), each line ended by CR LF, in UTF-8
  with a byte order mark, so that a spreadsheet opens it in the right
  characters; a text that begins with `=`, `+`, `-`, `@` or a tab begins
  with an apostrophe, so that a spreadsheet keeps it a text. Its name says
  what it holds and which period: the words the page gives (`file`,
  `energy-hours`) or the label's, then the day (`2026-11-28`), the
  calendar month (`2026-11`), the year (`2026`) or the first and last day
  (`2026-11-23_2026-11-29`), in the home's zone. Both buttons are 44 px
  targets. A wall panel offers no file, also under a chart opened over it
  (a value's sheet, a device's page); a writer that does not load, or a
  file the browser does not make, says "This could not be loaded."

The Energy page's Electricity tab and a device's history are drawn by it. The home
screen's energy card draws its 24 hours itself, as bars a screen reader
skips (with the home's grid above and below zero by stream, as
Electricity's), with a list of each hour's energy that it reads in their
place.

### The flow picture

`energy/Flow.tsx` draws where the energy went from the data it is given and
fetches nothing (`FlowData`: power now in W or energy over a period in Wh;
the grid drawn and returned, with its low-carbon share; the sun; the battery
charged and discharged, its level and its losses; the car charged and what
it gave back; what the house used, the car's charging included, and where
it came from; up to three rooms or devices; the flows
between the grid, the sun and the battery and from each into the house,
never to the car; gas, water and heat). The Energy page's Overview ("Where
the energy went") and Now show it, and so does the home's energy card from
large ([Energy](#energy)). It is HomeSM's own picture:

- **A house in the middle,** its outline a ring split by where the house's
  energy came from (the sun, the battery, the grid). Gas, water and heat are
  tiles beside the picture, joined to no line, a tile with what its value
  leaves out under it where the data gives that (gas's `note`).
- **The top row is always the grid (left), the sun (centre, over the house)
  and the battery (right),** those the data has: the three that both give
  and take, one node each, in the same places whatever they did more of.
  Lines between them run along that row, never round the house: straight
  between neighbours when the line's number fits between them, else in an
  arc above the row, one lane each, those over the sun above those between
  neighbours. Every line into the house enters its roof from the top row.
  The battery's losses are a small node up on the battery's right, never off
  the house; the row keeps room for them: where it is narrow, the battery
  alone stands nearer the sun, so the grid keeps its third. Each node keeps
  the room its longest word needs ("розряджено", "низьковуглецевої",
  "Batterie"), so a word of the top row is not split while the row has room
  for them: where the thirds leave less, a node moves along the row only as
  far as that takes, the three in their order, the grid inside the left edge
  and the battery left of its losses' room. Only where the whole row is too
  narrow for all three (a 320 px phone in a language of long words, with the
  battery's losses and the grid's low-carbon share) does the row's longest
  word give way: its node keeps the room of its next-longest word, or as
  little less than it had as the row needs, and so on, so a word breaks only
  when it is at least as long as every word of the row kept whole
  ("nizkooglji-" over "čno", "Omrežje" and "prevzeto" whole). The top row's
  words stay whole from 296 px in every language the UI has, and from 256 px
  in English and German; in every language, no label of the picture leaves
  it or touches another at any width.
- **Under the house** stand the car first (its charging is part of the
  house's use, a line from the house; what it gave back is one line from it
  up into the house's floor), then the rooms or devices and a grey dashed
  "Everything else", each with the room its longest word needs and the rest of
  the row shared alike. What leaves the house adds up to what it used:
  "Everything else" is all the house used that the picture does not draw on its
  own, the devices past the third as much as what no device counted. It is the
  picture's one sum, what the house used less the car's charging and the items,
  done where it is drawn (`layoutFlow`), so that it holds in all three places.
  There is none when less than half a Wh or W is left, when the devices counted
  more than the house used, nor when what the house used is not known. No item
  is inside another or holds the car's charging. Where one row is too narrow
  for their words (a
  phone, long names), every other one stands a level lower, under the upper
  ones' labels, so that each label may spread under its neighbours' places
  and keep its words whole; only a word longer than a good part of the
  picture still breaks, with a hyphen. Their lines leave the floor in the
  order of what they reach and all come down to the upper ones' tops, so
  none crosses another; a line to a lower one then drops straight between
  the upper ones' labels.
- **A node only for what the data has:** with the house, the grid, the items
  and the rest, the picture is grid → house → items and everything else.
- **Each line** carries its number and an arrowhead, so its direction shows
  when the lines stand still, and has one of three weights (at least half of
  the largest flow, at least 15 % of it, less), so a small flow stays
  visible.
- **No label touches another or a node:** a node's name and values stand
  under it, wrapped at spaces to the room it has, never wider than the
  picture leaves it on either side of its node and never cut with "…" (a
  word longer than a whole line breaks at its own hyphen first, else between
  letters with a hyphen at the end of each piece but its last, its last line
  never one letter alone where the line before it can give it one and keep
  two: `wrapText` in `kit/textWidth.ts`; the picture's rooms are wide enough
  that no label has a letter alone); a line's number
  stands at its middle, and where it would touch another label or a node,
  the smaller flow's number moves along its own line, the largest first
  keeping their middles; the losses' number stands above the losses. Two
  arcs on either side of the sun share a lane only while their numbers stand
  clear of each other. Where a number finds no free place anywhere on its
  line, the gap the line crosses (above the row, from the row to the roof,
  from the floor to what stands under it) grows and everything is placed
  again, so the picture grows taller rather than let two labels touch.
  Widths are estimated from the letters (`kit/textWidth.ts`), so a layout is
  the same in the tests as in the browser.
- **A stale node** (the grid, the sun, the battery, the car, an item) and its
  lines are grey, with the last value and "last known". The grid's
  low-carbon share (`lowCarbon`, 0 to 1) is a green arc on its node as long
  as its share of the circle, and one value under it: the share with its
  kind and its device's name, and over a period the hours with energy drawn
  and no share ("62% fossil-free · Electricity Maps · 3 hours without a
  share", `lowCarbonOf`), "62% low-carbon" where its kind is not given. An
  item whose value is estimated, and its line, are in the estimated
  colour.
- **The lines move,** a dash running along each as along the Flow view's lit
  wire, only when the data says so (now, today), and stand still when the
  person asks for less motion (`prefers-reduced-motion`; the rule in
  `styles/base.css` stops the animation too).
- **Its look:** placed by SVG attributes and styles set from code, with no
  `<style>` block; colours from tokens of their own in both themes
  (`--flow-grid`, `--flow-sun`, `--flow-estimated` and the others in
  `energy/colors.css`, loaded with the picture and with every chart, whose
  energy series take them, rather than in `styles/tokens.css`, which every
  page loads first). Gas is never red.
- **Its width:** from 560 px, the tiles beside the picture; below that (a
  phone's 360 px), one column, the tiles under the picture. The picture's
  rows are the same at every width, but for what stands under the house,
  which takes two levels where one row is too narrow for its words.
- **What it says:** the picture's label is built from its values ("The house
  used 6.6 kWh: 4.3 kWh from the sun and 2.3 kWh from the grid. Grid: 2.3
  kWh drawn."), and a hidden list gives every value: the top row and the
  losses, the house, what is under it, each line ("Sun to House: 4.3 kWh.",
  "House to Car: 3 kWh."), each tile. Numbers are formatted as everywhere in
  the UI; water in whole litres, from 1,000 L in m³ with up to two decimals
  ("420 L", "1.5 m³"); gas in m³ whatever the amount, as its meter and its bill
  count it, with up to three decimals below 1 m³ and up to two from there ("0
  m³", "0.222 m³", "7.2 m³"), so that its figure keeps its unit as it grows;
  and gas's energy in Wh, from 1,000 Wh in kWh ("500 Wh", "47 kWh"); each as
  the Overview's table and the Gas and Water tabs write it (`volume` and
  `gasVolume` in `pages/energyParts.ts`). The texts are in every language.
- **A tap:** given `onNode`, each node, the house and each tile that
  `tappable(id)` allows (every one when it is left out) is a button (Enter
  and Space too) that calls it with the node's id (`grid`, `sun`,
  `battery`, `car`, `home`, `rest`, `losses`, an item's id, `gas`, `water`,
  `heat`); the others are drawn alike, but are no button, and are hidden
  from screen readers (`aria-hidden`), as the hidden list reads every
  value.
- **Fitted to a height:** given `height` (px) or `screen` (a share of the
  window's height, read again whenever its width changes, as when a wall
  panel is turned), the picture is laid out at the width that, scaled to the
  width it has, makes it about that tall (`fitFlow`): narrower to grow,
  wider to shrink, its words scaled with it and never below 80 % of their
  size, as its height changes little with its width. Its viewBox keeps the
  layout, so no label moves against another.

## Energy

The figures come from the core (`GET /energy`,
[API](../contracts/api.md#energy)); the UI adds nothing up itself but the
one difference a comparison says in words (below, "The comparison"), since
the core gives the compared period's answer apart.

- **Energy off** (`System.energy_on`, `energyOn` in `state/system.ts`,
  [API](../contracts/api.md#energy-is-a-switch)): energy is a switch of each
  home, off until an administrator turns it on. While it is off nothing
  reads `/energy` or holds the topic `energy`. The Energy page is one card
  that says what Energy does (`energy/off.tsx`), with Turn on for an
  administrator of the home (`PATCH /system` with `energy_on`) and, for
  anyone else, that an administrator can turn it on; Settings › Energy shows
  the same card, and the switch with a line on what off means once it is on
  (turning it off asks first). The home screen's energy card, its badge and
  its alerts' count, the gallery's energy card, the Kids view's power hunt
  and power-down line and the digest's switches are not shown; a device that
  counts something for the home's energy, and the home's Energy device,
  show the card in place of their energy card; the rule editor's device
  picker says the Energy device's figures are off, and a rule that reads them
  says why it does not fire (`AutomationEntry.state.energy_off`, or the rule
  being built). Devices that just arrived and count something for the home's
  energy (a meter, a plug that measures power, a battery, a charger, gas,
  water, heat, a forecast, a price) offer to turn it on, a tap away, never by
  themselves. A request answered `409 energy_off` anywhere, or the topic
  refused so, turns the page off at once, and where an error would be shown
  it says that energy is off in the home.

- **The Energy page** (`/energy`, `pages/Energy.tsx`, a chunk of its own)
  is the page shell: its title, the period, then its tabs, a tablist
  (`role="tablist"`, each tab a `role="tab"` with `aria-selected`,
  `aria-controls` and an id, the panel a `role="tabpanel"` named by the tab
  shown): one tab in the Tab order, the one shown; the arrow keys move to
  the next or the one before and show it, round from the last to the first,
  Home and End to the first and the last, the focus with them. Each tab has
  its own route: the Overview `/energy`, the others `/energy/<id>`
  (Electricity `/energy/electricity`, Rooms `/energy/rooms`, Gas
  `/energy/gas`, Water `/energy/water`, Now `/energy/now`; `/energy` and
  `/energy/:tab` in the core's `web::PAGES`, as every route is); a route of
  a tab the page does not list shows the Overview at `/energy`. The shell keeps
  the focus on the tab for the tablist's own move (`tabMove` in `app.tsx`,
  set by the tablist just before it moves and taken once), where any other
  move, Back and Forward too, moves it to the page and scrolls the page to
  its top. A tab that has nothing
  to show is not listed, and the tablist shows only with two tabs or more.
  Wider than the page, as five tabs are on a 360 px phone, the tablist
  scrolls (`.energy-tabs` in `energy/energy.css`, the page's own: the
  kit's `.tabs` has no fade, and Automation's tabs none to scroll,
  [Look](#look)), reaching into the page's
  margins, where it fades, so a tab cut at an edge shows that more are
  there; the tab shown is scrolled into view (`scrollIntoView`) with 48 px
  on its far side, where the next one shows cut and faded; each tab is
  44 px high.
  What a tab shows for is the home's, whatever the period, so the last
  answer decides it, the one before while another period is read; before
  the first answer is in, only the tabs that always show and the one the
  route names are listed, so that no tab appears and goes again.
- **The period**: Today, This week (Monday to Sunday), This month, This
  year (asked by month, `group=month`), Bill (the electricity billing
  cycle, `period=billing`) and a chosen period (two dates, first and last
  day), in the home's time zone (`energy/periods.ts`). ‹ shows the period
  before (`at` of `GET /energy`, the noon of a day in it), and › the one
  after, offered only for a period before now and never past the one
  holding now; a period before now is named beside them ("Monday, November
  23", "Week of Nov 16", "October 2026", "2025", with the year where it is
  not this one), a line a screen reader reads out as it changes
  (`aria-live="polite"`). A choice is marked only while it names what is shown:
  on a day, week, month or year before now none is marked, the line says which
  it is, ‹ and › go on by its kind, and a press on Today (This week, This
  month, This year) comes back to the one holding now; Bill and a chosen period
  name any of theirs and stay marked. Another choice of period starts from the
  one holding now; the period, the chosen dates and the comparison stay as the
  tab changes.
- **The billing cycle** (Bill) is offered while the home has tariffs
  (`GET /system`'s `energy`, which the shell reads for every page, the same
  test as the price line of the totals), with no read of its own; a page
  that shows Bill when the tariffs are taken away shows the month. The cycle
  is the core's, from the home's billing day (the 1st when unset): the UI
  names it always, the one holding now too, by the dates of its answer, its
  `from` and the day before its `to` ("Nov 15 – Dec 14", with the years where
  either day is not in this one; a billing day of the 31st gives "Jan 31 –
  Feb 27", then "Feb 28 – Mar 30"), and steps by them: ‹ asks for the day
  before the cycle's start, › for the day it ends on, which starts the
  next; › comes back to the cycle holding now (no `at`) when the next one
  starts where the cycle holding now starts, as the last answer whose cycle
  held now said (the one asked with no `at`, or any other), while that
  cycle still holds now. Once it has ended (a cycle began while an earlier
  one was shown), › asks for each next cycle by its day, and a cycle so
  asked that holds now is asked again as the one holding now. While the
  cycle's answer is read, ‹ and › keep their place in the Tab order and the
  focus, marked `aria-disabled`, and a press is passed over.
- **The comparison**: beside ‹ and ›, a choice of "No comparison",
  "Compare with the period before" and "Compare with last year" (`compare`
  of `GET /energy`, `previous` or `last_year`, for every period, a chosen
  one too), kept for the person on this device (local storage under
  `homesm.energy.compare.<person>`, read when the page opens; where storage
  refuses, the choice lasts while the page is open). The core gives the
  compared period's answer apart (`compare`), cut at the same moment while
  the period runs ([API](../contracts/api.md#energy), "Comparing"); the
  page subtracts the compared figure from the one shown, each as the totals
  write it (money with its currency's decimals, energy in Wh or in kWh with
  two decimals below 10 kWh and one from 10), one of the two sums the UI
  does (the other is the flow picture's everything else), and
  says the difference in words under each of the totals, with the compared
  figure: "€1.10 less than the same time last week (€13.50)", "200 Wh more
  than the day before (3 kWh)", "No change from a year before (€1.20)"
  exactly where both read the same amount. So €1.2351 against €1.2349
  reads "€0.01 more" (€1.24 and €1.23 on the screen), and 12.3 kWh against
  1.23 kWh "11.07 kWh more". The compared period is named by what
  was chosen and whether it is cut: while the period runs, "the same time
  yesterday", "… last week", "… last month", "… last year", "… in the last
  billing cycle", "… in the period before" and "the same time a year
  before"; once it has ended, "the day before", "the week before", "the
  month before", "the year before", "the billing cycle before", "the period
  before" and "a year before". Never a percentage. Under the totals, while
  the period runs, where the compared one is cut ("Compared up to the same
  moment: 8:00 AM on Monday, November 23.", its `cut`); when the two have a
  different number of days and the compared one counts whole (an ended
  month against a shorter one, or a cut past the compared period's end),
  "The period compared has 30 days, this one 31." (plural forms); for a
  chosen period, whose period before is as many hours, the hours, shown
  only when they differ: "The period compared has 168 hours, this one
  167." (the same dates a year before, with no clock change in them). The
  difference of costs is said only when neither answer has hours no tariff
  priced (`unpriced_hours`, the hours with energy before the home's first
  tariff, which cost nothing); otherwise the line under the cost says how
  many: "The period compared had no price for 8 hours, so the costs are
  not compared." (or "This period had no price for …" when only the period
  shown has them). A cost the compared answer lacks or gives in another
  currency says nothing; an energy the totals read as "Not known" (the
  home's use below zero: `measured_wh` below zero with `home` in the
  answer, the totals' energy figure saying "Not known" as the pictures do),
  in either answer, says nothing; an answer with no `compare` says nothing
  at all.
  The words are a chunk of their own with their texts
  (`energy/compare.tsx`), loaded when a comparison is first drawn; the
  compared period's name (`energy/than.ts`) is shared with Electricity,
  which draws the compared period as a faint mark over each bar (below).
- **Read again**: while the period holds now, the page reads it again when
  the home's next local hour begins (in the home's time zone, so at :30 UTC
  in a zone of half hours; a timer set to it, 5 s after the hour) and when
  it is shown again after a local hour began since the last read
  (`visibilitychange`), one at a time: a page woken after its hour,
  whose timer and `visibilitychange` come together, reads once (neither
  starts a read while one is on its way or within 5 s of the last; a read
  with no answer for 30 s has ended, so the next may start, and its late
  answer is dropped); a period wholly past is never read again.
  The figures stay on screen while it reads, with no loading block; a read
  that fails keeps them with "As of 14:05: the figures could not be read
  again." (with the day too, "As of Nov 24, 2026, 11:59 PM: …", when they
  were read on another day than today in the home) and Try again. A first read that fails says so, with Try again.
- **The registry** (`energy/slots.tsx`) is where a tab or an Overview card
  is added, with a few lines and a component of its own: `TABS`, in their
  order, each an `EnergyTab` (`id`, the last part of its route, `/energy/<id>`;
  `label`, a text key; `icon`; `shows(use)`, whether it is listed for the
  answer, always when left out; `panel`, listed on a wall panel too, for a
  route the panel lets through; `now`, a tab of the power now, with no
  period above it, given only `{ wall }` (`NowContext`) and drawn whatever
  the period's answer does: never waiting on it and never with its loading
  block or its errors; `component`, a `lazyPart` chunk of its own where it
  is large, as Electricity, Gas, Water and Now are), and `CARDS`, the
  Overview's, each an
  `OverviewCard` (`id`; `order`, the lowest first, in steps of 10 so that a
  card goes between two; `shows(ctx)`; `component`, for a card the page's
  own chunk does not carry a chunk of its own with its texts, below). Every
  tab and card is
  given one `EnergyContext`, `ctx`: `use`, the answer of `GET /energy` for
  the period shown (the one before while it is read again); `period`;
  `query`, what was asked; `current`, whether the period holds now;
  `reload()`, which reads it again with the figures kept on screen; and
  `wall`, whether the page is a wall panel's own (one that starts on it,
  not one shown over another screen). A
  component draws its own `Card`, or nothing when it has nothing to say;
  its texts go into the language files as everywhere.
- **The headline** (`pages/energy/Headline.tsx`, a chunk of its own, `GET
  /energy/headline`): the Overview's first card (`headline`, order 4, while
  the period shown holds today), read when shown and again with the page's
  own reads, and on the home's energy card from wide in place of its
  "Today" line, so that today's amount is said once (the line comes back
  when the headline cannot be read; below wide, and on a device's card, the
  card says today as before; the home's reads its 24 hours only from
  large), read when shown and again in each new hour. The two share the last answer and
  a read on its way: it is read again a minute later at the soonest, or as
  a new hour begins, never on each change of period. One
  sentence first, money when there is a price, else energy: "€2.10 so far
  today, less than a usual Thursday by this time." ("about a usual
  Thursday", "more than a usual Thursday by this time, mostly Dryer." with
  the part the core names), or while the usual is not known "€2.10 so far
  today. The usual is known after a week." (or after 2 weeks, from the
  core's `known_from`; with none, nothing is compared: "€2.10 so far
  today."). The part named is said to have caused the rise, its name the
  subject so that no language needs its case ("am meisten dazu beigetragen
  hat Dryer"). A usual day of each weekday is a text of its own in
  the form each language's sentence needs ("an einem üblichen Donnerstag",
  "v običajno sredo", "у звичайну середу"), never a weekday's name put into
  a sentence, and the weeks take their plural forms. Then three figures,
  the cost beside the energy and always on, each with an arrow and its
  change in words ("13% less", "About usual", "8% less than a week ago"),
  about within 5 % either way, "Estimated" on an always-on figure that is
  partly so, none while the usual is not known; a third figure of a kind it
  does not know is left out. Less has a small leaf (in the `ok` colour)
  beside the sentence and each figure that is less; more is never red; the
  arrow and the leaf are hidden from a screen reader, the words carry the
  meaning. An answer not of its shape is taken as a read that failed (so are
  always on's and the alerts'), never drawn. Being its own chunk, loaded by `import()` from both, keeps the
  first load's list of what the Energy page and the cards load with them as
  it was; it has no stylesheet of its own.
- **A card as a chunk of its own**: the page's own chunk holds the shell,
  the tabs, the period control with the comparison's choice and the cards
  `totals` (its comparison's words aside, `energy/compare.tsx`, loaded by
  `quietPart` when a comparison is first drawn), `ranked` and
  `unmetered` within its 45 KB; any other card of the Overview is a
  chunk of its own, loaded when first shown, plugged in with one `CARDS`
  line through `energy/quiet.tsx`: `quietPart(load)` for a card that may
  have nothing to say, which shows nothing while it loads and nothing if it
  cannot be loaded (tried again the next time it is drawn), as the
  questions card and the budget card (`pages/energy/Budget.tsx`); `cardPart(load, { height, wall, failed })` for a card
  that always shows, as "Where the energy went" and "What it cost", which
  holds a quiet block of the card's usual height in px while it loads (on
  a wall panel that starts on the page, `wall`, when given, the share of
  the screen's height the card takes there: the flow picture's 0.6), so
  that the cards below do not move, and says the card's own failure line
  (`failed`, a text key; "This could not be loaded.", `app.part_failed`,
  where the card has none of its own) with Try again if it cannot be
  loaded. A card drawn while another copy of it loads is drawn as soon as
  the chunk is in:

  ```tsx
  { id: 'questions', order: 5, shows: () => may('configure'), component: quietPart(() => import('./QuestionsCard').then((m) => m.QuestionsCard)) },
  { id: 'where', order: 12, component: cardPart(() => import('./where').then((m) => m.WhereCard), { height: 380, wall: 0.6, failed: 'app.part_failed' }) },
  { id: 'example', order: 40, component: cardPart(() => import('./Example').then((m) => m.ExampleCard), { height: 160, failed: 'energy.example_failed' }) },
  ```

  A card's texts go in its own part: the keys its chunk names are read with
  it in the language shown, and only the failure line's key, written in the
  `CARDS` line, is read with the page. The size report lists each such card
  beside the Energy page with its code, what it shares and its texts in the
  largest language.
  The Overview's cards stand in this order: the headline (4, `cardPart`),
  the questions (5), the week or month in words (6, `cardPart`), the totals
  (10), where it went (12), what it cost (15), the budget (17), what costs
  the most (20), Always on (22, `cardPart`), tonight's plan (25), the devices
  with no meter (30), the alerts (35, `cardPart`), the power-down hour (37,
  `quietPart`: nothing for whoever takes no part) and the power hunt (40).
  Each card that reads an answer of its own takes one not of its shape as a
  read that failed and says so in its place, so that one card never takes
  the Overview down.
- **The questions card** (card `questions` 5, after the headline, `energy/QuestionsCard.tsx`,
  a chunk of its own loaded by `energy/quiet.tsx`'s `quietPart`, which shows
  nothing while it loads and nothing when it cannot be loaded): for whoever may configure
  the home, the role
  questions waiting (`GET /energy/roles`), each as Settings › Energy asks it,
  with Yes and Not this one and a way to Settings › Energy; an answer reads
  the figures again, and with no question waiting it shows nothing. The
  Overview's cards are drawn again for each period read, so the roles are
  read once a minute at most (an answer here or in Settings › Energy is taken
  at once). Anyone else does not load it.
- **The week or the month in words** (`pages/energy/Digest.tsx`, a chunk of
  its own with its texts, `GET /energy/digest`): the Overview's card
  `digest` (order 6, for a week or a month shown), "This week in words" or
  "This month in words", the person's own facts as the core gives them: the
  line first, money beside energy against the usual ("€14.20 (52 kWh), 8%
  less than usual." with the headline's leaf; "about usual"; the figures
  alone while the usual is not known, saying so), then the days on holiday
  or away (plural forms), the sun's share when the core gives one, a month
  against the same month last year, each reason ("Dryer used 12 kWh more
  than usual (€3.10)."), always on with its largest part, and the month's
  suggestion; a key it does not know is left out. Under them the person's
  own two switches, the weekly line and the monthly letter (`GET` and `PUT
  /energy/digest/mine`, one tap each, put back with a toast when the core
  refuses), which also stand alone beside one's channels on the
  Notifications page and on one's own person page (`DigestSwitchesCard`,
  for whoever sees a device with an energy figure). The answer of a period
  that has ended is kept for the session, one that runs for its hour. The
  line's and the letter's "Show me" open `/energy?period=week&day=2026-11-16`
  (or `month`): the page reads the period from the address
  (`energy/periods.ts`, `fromSearch`; never one after now), when it opens and
  when the address changes while it is open, so the card stands under the
  headline's place on that week or month.
- **The power-down hour** (`pages/energy/PowerDown.tsx`, a chunk of its own
  with its texts, `/energy/power-down`): the Overview's card `power_down`
  (order 7, while the period shown holds now), the household's hour of
  using less than usual together. The coming hour with its day and time
  ("Coming: Saturday 5 December, 18:00–19:00") and its baseline ("Usually
  920 Wh in this hour.", or "Not known yet: enough days of readings from …");
  the hour that runs with a bar of its energy so far against the baseline
  by now ("310 Wh so far, usually 460 Wh by now.", a `meter` a screen reader
  reads) and the home's power now from the live topic `energy`, as the
  home screen's energy card shows it (`energy/live.tsx`), against the
  baseline's mean ("Power now 640 W, usually about 920 W."); "I took part"
  for a child of the home alone (`child` in `GET /people`), then "You took
  part. Thank you!" and how many children took part (plural forms); the
  last results, the newest first ("Saved 310 Wh, €0.09, 32% less than
  usual." with the headline's leaf; a rise or about the same with thanks,
  never blame; "The result comes at 19:10." in its first 10 minutes). Who
  may set one (`may_set`) has "Set a power-down hour" while none is coming,
  a sheet of a day of the next 7, a start (on whole 5 minutes, at least 30
  minutes ahead, said under the field) and a length (30, 60, 90 or 120
  minutes) that reads the baseline its window would have (`GET
  /energy/power-down/baseline`) and sets it, and "Call it off" on the
  coming one; the setter of a saving gives its stars (a list with rewards
  and how many each, the suggestion first). Read when shown, every minute
  while an hour runs, at its start and when its result is due; a failed
  read says so with Try again. Nothing is drawn for a reader who may not
  set one while nothing is set or kept. No stylesheet of its own.
- **Overview** (cards `totals` 10, `where` 12, `costs` 15, `budget` 17,
  `ranked` 20, `unmetered` 30; `energy/overview.tsx`, `where.tsx`,
  `costs.tsx`): for the period, the cost and the energy at the top (with a
  comparison, each with its difference under it, above; under the cost what
  it holds beside electricity, "with water and the standing charge"; on
  today left out where it would only say the headline's two figures again), the
  flow picture of where it went, what it cost as a table with the energy
  measured and estimated apart under it ("Measured 12.3 kWh, estimated
  2.1 kWh"), the monthly budget and energy goal (below), what costs the
  most (below) with each part's share of the first as a bar and
  "Estimated" on estimated parts, and the devices with no meter, each
  with its kind's typical power and one button to accept it (for those
  who may configure the device; with no typical power, "Set on its page"
  to its page, for them too), and nothing more for anyone else. A part's row leads to its device, or for a part
  counted by an energy-from-power helper to the device whose power it
  counts, only when the person sees that device; else the row leads
  nowhere. A part or device the person does not see (not among the devices
  read) is named "A device" wherever the page names it (the ranked list,
  the flow pictures and Now, What it cost's lines, the gas and water
  meters), never by its id. With no price, "Set the price" leads to Settings › Energy for
  whoever may configure the home (in a building, a flat's own); anyone else
  reads "No price of electricity is set, so no cost is shown." With the home's
  figures (a grid or home part, `grid` and `home` of the answer), the
  energy and cost are the home's ("Counted by Mains meter, which measures
  the whole home; the devices below are shares of it"), and "Everything
  else" stands among the parts of what costs the most: the home's use
  beyond the devices, when it is above zero. Under the table, one short
  line each, only when it
  applies: the devices counted more than the home used (`rest` below zero:
  "The devices counted 1.2 kWh more than Mains meter."); a price device in
  another currency was not used ("Prices from Electricity price are in EUR
  and the home’s price is in GBP, so the home’s fixed price was used.");
  hours took the fixed price, when there was no refusal ("3 hours had no
  price from Electricity price; the home’s fixed price was used."); and for
  each word of the answer's `flags`, a sentence with its number of hours
  ("2 hours hold energy spread across a gap.", "1 hour has a reading that
  went back and was not counted."). A cost below zero shows with its minus
  sign, as money does everywhere, and its bar empty.
- **"Where the energy went"** (`where`, `energy/where.tsx`, a chunk of its
  own with its texts and the flow picture's, loaded when the Overview first
  draws it, its place held at 380 px, 60 % of the screen's height on a wall
  panel that starts on the page): the flow picture of the period in Wh, from the answer alone: the grid from
  `grid.drawn_wh` and `grid.returned_wh`, and no grid node without `grid`;
  the grid's low-carbon share from `grid.low_carbon` (its arc `share` ÷ 100,
  under the node "62% fossil-free" or "62% renewable" by its `kind`, the
  name of its device, `source`, for someone who sees that device, and
  "3 hours without a share" while `hours_missing` is above zero), nothing of
  it where the answer has none, never 0 %;
  the sun from `solar.produced_wh` with `solar`; the battery from
  `battery.charged_wh` and `discharged_wh`, its level at the period's end
  (`level_end`) and its losses (`losses_wh`) where the answer gives them, as
  a small node off the battery (the core gives losses for a day or longer);
  the car for a home with one charger part (`chargers`: what went into it,
  `wh`, a line from the house, and what came back, `returned_wh`, a line up
  into it), while two chargers or more stay items; the house from `home.wh`
  (without `home`, the period's measured and estimated energy, as the
  figures at the top), "Not known" below zero with the line Now says ("A
  source of energy is not counted yet.", and for someone who may configure
  the home "Set it up" to Settings › Energy). The house's sources, its ring
  and the lines between the grid, the sun and the battery are the answer's
  `flows`, each pair as given (`grid` to `battery` is a battery charged
  from the grid, at night say). The UI splits nothing: an answer with no
  flows draws from the grid what `grid` drew only in a home with no sun and
  no battery, where all of it is the house's, and otherwise no line into the
  house and none between them. The three largest top-level parts of `parts` by energy
  are its items, none whose parent is among the parts (its energy is inside
  its parent's), none of the grid, home, sun, battery, gas, water or heat,
  nor the charger that is the car or a circuit it hangs on (the circuit's
  energy holds the car's; what else hangs on it may be an item). Everything
  else is the picture's own sum ([The flow picture](#the-flow-picture)): the
  answer's `rest` and every part that is no item, where the ranked list, which
  names every part, has the `rest` alone (below zero the line under the table
  says why). Gas and
  water are tiles beside it, joined to no line: gas from `media.gas`, its
  energy where the answer says how it is known (`wh` with its `wh_source`:
  `gasEnergy` in `pages/energyParts.ts`), else its volume, so a period with no
  gas reads "0 m³", never "0 Wh"; water from `media.water`, its volume; each
  written as "What it cost" writes it
  ("500 Wh", "47 kWh" or "4.2 m³" of gas, "420 L" of water), and under gas's
  energy the
  hours it leaves out, as the table says them. The rooms take the items'
  place once the answer is asked with `include=rooms`. Its lines move only
  for Today while it holds now. A tap on the grid, the sun or the battery
  opens Electricity, on the gas or the water tile its tab, on the car its
  charger's page, on an item its device's page (for a part an
  energy-from-power helper counts, the device whose power it counts, as
  what costs the most leads), for a device the person sees; nothing else is
  a button, nor the grid, the sun, the battery and the tiles on a wall
  panel, which lets none of those tabs through. A home with nothing
  counted in the period, gas and water included, shows no picture.
- **"What it cost"** (`costs`, `energy/costs.tsx`, a chunk of its own with
  its texts and its styles, `costs.css`, loaded when the Overview first
  draws it, its place held at 300 px): a `<table>` with a
  caption ("Energy and cost by source"), header cells (`th scope="col"`:
  Source, Energy, Cost; `th scope="row"` for each row) and its numbers to
  the right (`num`), each row only when the answer has it: drawn from the
  grid (`grid.drawn_wh`, `grid.cost`), returned to the grid when something
  was (`grid.returned_wh`, and `grid.credit` as a credit with its minus sign,
  "−€0.42", or above zero at a negative export price), the energy used
  with no grid (`home.wh` or the measured and estimated energy, with
  `energy_cost`), the sun used at home (`solar.used_wh`, straight away and
  through the battery) with the money it saved in the cost's place ("Saved
  €0.80", `solar.saved`), which is never taken off the net total, the
  battery's energy to the home (`battery.to_home_wh`), energy only, since
  what it held was paid for when it was drawn, the battery's losses
  (`losses_wh`, for a day or longer as the core gives them) with their cost
  beside it in the cost's place, muted ("of which losses €0.02",
  `losses_cost`), since it is inside what was drawn and never a cost of its
  own, gas (`media.gas`: its energy, else its volume, as its tile, with its
  `cost`; where
  hours with gas had no energy, `hours_without_wh`, under its energy what
  that leaves out, "of 4.2 m³, 3 hours without energy", and under its
  volume "3 hours without energy" where its cost leaves them out,
  `cost_missing`), water (`media.water`: its volume, with its `cost`), the
  fixed charges ("Fixed charges for 30 days", `fixed_cost` and
  `days_charged`; beside a gas or water row, electricity's: "Electricity
  standing charge (30 days)"), each medium's standing charges on a row of
  its own ("Gas standing charge", "Water standing charge", its
  `fixed_cost`) and the net total (`cost`, as the answer gives it, which
  holds them all and may be below zero) at its foot. With a volume among
  its rows, the middle column is "Amount" (energy or volume) in place of
  "Energy". Without a price it is "What it used", the energy and volumes
  alone. Its rows are a list (`COST_ROWS`, each an `id`, an `order` and the
  row it gives for the answer, or none: drawn 10, returned 20, used 30, the
  sun 40, the battery 50, its losses 55, gas 60, water 70, fixed charges
  80, gas's standing charges 82, water's 84, net 90); "Check against a
  bill" stands under it (below), for whoever sees the home's whole figures.
- **Check against a bill** (`energy/bills/BillSheet.tsx`, a chunk of its own
  with its texts and styles, loaded when the sheet is first opened, under
  "What it cost" and from Settings › Energy's prices; [API](../contracts/api.md#energy),
  "Checking a bill"): for whoever sees the home's whole figures, as a bill
  is kept for: someone the answer gives the home's figures (`home`, from a
  grid or home part they see), or in a home without them an administrator;
  anyone else has no button. The core's check is said in words, the UI
  adding nothing up: "HomeSM counted €84.20 for Nov 1 – 30; your bill says
  €86.00: €1.80 more (2.1%)." (`check.cost`, the bill's `amount`, the
  difference `difference.cost` with its sign as more or less, and its
  `share` in % only when given and the bill's amount is not 0), "…, as your
  bill says." where the two read the same as shown, and without a cost
  "HomeSM has no price for Nov 1 – 30, so your bill’s €86.00 cannot be
  compared."; the bill's days as the region writes a range of dates, with
  the years where either day is not in this one. Beside it, when the bill
  gives them, the energy ("Energy: your bill says 312 kWh, HomeSM counted
  301.2 kWh: 10.8 kWh more.") and the standing charges, each "as HomeSM
  counted" where they read the same; under "What may explain a difference:"
  a sentence for each reason the check gives, with plural forms: the hours
  that took the fixed price, a sentence per statistics flag as "What it
  cost" says them (`energy/flags.ts`, shared by the two chunks), "Estimates
  hold 4.1 kWh.", the days with no figures and the days before the first
  price. The bills kept (`GET /energy/bills`, newest last day first) are a
  table of their days (a button that says that bill's check), the bill's
  amount and its difference ("€1.80 more (2.1%)", "as counted", "no
  price"), with the medium before the days when the home's bills have more
  than one, and a bill's note under its days. For whoever may configure the
  home, once the list has answered (nothing to type flashes before a
  `403`), the bill to type: an electricity bill, the one medium the core
  checks ("HomeSM checks electricity bills.", no choice of medium; a medium
  the core refuses is said in those words, never the core's), its first
  and last day (the period shown, its last day no later
  than today; from Settings › Energy last month), its amount in the home's
  currency (VAT included, below zero for a credit), and optionally its
  energy in kWh, its standing charges and a note of 200 characters; a
  number typed with both a comma and a point takes the later as its
  decimal mark, and with one of them alone is read as the person's locale
  writes numbers: its grouping mark where it stands between groups of three
  ("1,234" is 1,234 in English, 1.234 in German), else a decimal mark. "Check" (`POST /energy/bills`) checks the fields first
  ("Type the bill’s amount.", "The last day is before the first.", "Type a
  number, such as 86.50."), a field the core refuses is said under it
  ("Not accepted: …"), a home's 500 bills under the form; the answer is said
  in a status region and taken into the list. Each bill has Remove (`DELETE
  /energy/bills/{id}`), after a question naming its days ("Remove the bill
  for Oct 1 – 31?"). Someone the core refuses the bills (`403`) reads "Bills
  are kept for whoever sees the whole home’s figures." and nothing to type.
- **What costs the most** (`ranked`; the orders in `energy/rank.ts`, the
  switch in `energy/RankOrder.tsx`): with a currency, a Cost | Energy
  switch orders the list by what was paid, the first choice, or by the
  energy used, the title saying which ("What uses the most"); the choice
  is kept in the browser where it keeps anything, and lasts while the page
  is open where it does not. Sorting orders what the core sent and adds
  nothing up: by cost, a tie goes to what it would have cost at the grid's
  price once the parts carry it (`cost_at_grid_price`), then to the
  energy; by energy, to the cost, then to the grid's price; then the
  core's order. The grid's price counts only when every row carries it, so
  that each order is one whatever the order the rows come in, and the line
  never calls a tie a difference. When the first
  place differs between the two orders, a line under the switch says so
  ("Dryer costs the most; Heat pump uses the most energy."); when only the
  order below differs, "By energy the order is different." (shown by
  cost), or "By cost the order is different." (shown by energy). Without a
  currency the list is by energy, with no switch and no line. "Save as
  CSV" under it ([Charts](#charts)), but on a wall panel, makes the list
  as shown a file,
  `energy-parts-2026-11-28.csv`: each row's name, its energy in Wh,
  whether it was estimated (Yes or No), and with a price its cost and
  currency. Beside it, and like it not on a wall panel, "All hours as
  CSV", a 44 px link to the core's file of every counted part's energy
  hour by hour (`GET /energy/export`, [API](../contracts/api.md#energy),
  "All hours as CSV") for the period shown: its `period` and `at`, or a
  chosen period's `from` and `to`, as `GET /energy` was asked (the
  comparison, a year's months and the forecast stay the page's own), at
  the API's address of the home shown (`apiUrl`), the path every read of
  the page takes, through Remote Link and the dev server's proxy too. A
  plain link with `download`: the browser fetches it with the session
  cookie as it does the page's reads, streams it to a file named by the
  core (`Content-Disposition`) and holds nothing in the page.
- **Now** (`/energy/now`, `energy/Now.tsx`, a chunk of its own with its
  texts, listed on a wall panel too, with no period above it): the power now
  from the live topic `energy` ([API](../contracts/api.md#energy), "Live")
  alone, as `energy/live.tsx` keeps it; the period's answer is neither waited
  for nor shown on it. The flow picture in W, its lines moving: the grid
  from `grid.w` (drawn above zero, returned below) with its low-carbon
  share now from `grid.low_carbon` as the Overview draws the period's, with
  no hours, and nothing of it while it is null (not known now), the sun from
  `solar.w`,
  the battery from `battery.w` as the contract signs it from the home's side
  (discharging above zero, charging below) with its level as a number ("at
  64%"), the car for a home with one charger part (`chargers`: into the car
  above zero, a line from the house, from it below, a line up into it),
  while two chargers or more stay items; the house from `home.w` (without
  it, `measured_w` and `estimated_w` together; "Not known" below zero, with
  the line "A source of energy is not counted yet." and, for someone who
  may configure the home, "Set it up" to Settings › Energy), its sources and
  its ring from `home.from`, and the lines between the grid, the sun and the
  battery from `flows`, each pair as the topic gives it, never split here
  (with neither, as while the sun produces or a battery charges or
  discharges, from the grid what it draws only in a home with no sun and
  no battery, otherwise no line into the house and none between them); the
  first three of `devices` but the car's charger, a circuit it hangs on and a
  part inside another that draws now (the topic gives no tree, so by
  `energy.parent` of the devices' own settings); everything else the picture's
  own sum, `unknown_w` and every device that is no item; a stale node greyed
  with its last value; a tap goes
  where the Overview's does. Under it, "What draws power now": `devices`
  the most first, each with its watts, "Estimated" on an estimate, greyed
  with "Last known value" when stale, "Charging the car" on a charger's
  row, leading to its device's page for a device the person sees, and
  "Everything else" last from `unknown_w` above zero. Then, with `phases`,
  "What the grid carries per phase": a row and a bar per phase ("Phase 1"),
  its watts drawn or returned as signed from the home's side ("900 W
  returned") and its current and voltage where measured ("4.1 A · 231 V"),
  each bar against the largest phase, with no percentage. Above
  them "As of
  14:05:03" from `at`, and for someone who may configure the home, while
  `questions` is above zero, "1 meter waits for its role" (plural forms),
  leading to Settings › Energy, where the questions are answered. When the
  topic is refused, or nothing came within 10 s of
  asking for it, a line says "No live values are coming in right now.";
  until then the place of the figures is held, so the page is never blank.
- **The power now's state** (`energy/live.tsx`, a chunk of its own shared by
  Now, Water and the home's energy card, never in the first load): a signal fed by
  `onTopic('energy', …)` with each `state` and `changed` message (the whole
  object each time), held through `useEnergyLive()` while a view shows it
  (`useTopics('energy')`); `quiet` when the store says the topic was refused
  or no message came within 10 s where one was to come (nothing came yet,
  or the store had let the topic go, so the core sends its state again);
  until it comes the last one is not shown. A view that takes the topic
  while another holds it has the last message, which is current.
  `liveFlow(live)` makes the picture of now (`liveCar(live)`, the one
  charger that is the car) and `homeWatts(live)` the home's power, null (not
  known) below zero, and `SourceMissing` the line said then.
- **Electricity** (`energy/Electricity.tsx`, a chunk of its own with its
  texts and styles, `electricity.css`, loaded when the tab is first opened,
  with the chart): bars of an hour each for a period of at most 48 hours
  (the answer's `hours`: today, a day before it, two chosen days), of a
  month each for a year (`months`, each from its `start` to its `end` as the
  answer cuts it, the month running inside the chart to its end), else of
  a day each (a week, a month, a billing cycle, a longer chosen period),
  each over its own period, the one still running inside the chart; the
  value axis names its unit and the time axis follows the home's clock
  ([Charts](#charts)).
  With `grid` in the answer, each bar stands above zero for what was drawn
  from the grid, produced by the sun and discharged from the battery, and
  below it for what charged the battery and was returned to the grid
  (`drawn_wh`, `produced_wh`, `discharged_wh`, `charged_wh`, `returned_wh`
  of each hour or day, as the contract's `home_wh` says), each in its colour
  (`grid`, `sun`, `battery`), drawn always and each other one when it holds
  energy in the period, the readout and the table naming each with its
  amount as given; without `grid`, what was measured and what was estimated
  stacked on each bar, the estimate hatched in the `estimated` colour, with
  a legend ("Measured", "Estimated"), or one series with no legend when the
  period has no estimate (`electricityBars`). Over the hour bars of a day,
  a faint mark per hour the morning's solar forecast covered, at its
  energy (`forecast.hours`), each over its own hour's bar. With a
  comparison ([above](#energy), "The comparison"), the period compared as a
  faint dotted mark over each bar in the neutral `rest` colour, its own
  hours, days or months laid over the period's by place (`laidOver`): an
  hour by its day and its local clock time, the hour a clock change
  repeats by its order (across the 25-hour day 03:00 meets 03:00, and the
  second 02:00 meets nothing on a day of 24 hours), a day by its date
  counted from the period's first day (the day nearest its start: the
  hours before a chosen period may start an hour off midnight), a month by
  its month (day 1 over day 1, Monday over Monday, January over January).
  A bar with no partner has no mark, and a compared row with none is not
  drawn, so a compared period longer than the one shown has marks over the
  periods shown only. The mark is what it drew from the grid with `grid`
  (`drawn_wh`, the bars' lowest series), else what it measured
  (`measured_wh`), named "Drawn from the grid (the same time last week)"
  or "Measured (the day before)" in the legend, the readout and the table;
  where none of the compared rows has it (a grid added since, so no
  `drawn_wh` before it), it is left out, in the legend and the table too.
  "Save as CSV" names its file by the bars and the
  period: `energy-hours-2026-11-28.csv`, `energy-days-2026-11.csv`,
  `energy-months-2026.csv`.
  - **The forecast line** (for a day, today or a day before by ‹): the day's
    `GET /energy` is asked with `include=forecast` (`queryOf`, only for a
    day: the core refuses it for a longer period), and over the bars a line
    sets it against what the sun gave, "Forecast this morning: 14.2 kWh, so
    far 9.8 kWh." (`forecast.wh` and `solar.produced_wh`; a day before,
    "Forecast that morning: 14.2 kWh; the sun gave 13.1 kWh."), or why there
    is none: "No solar forecast in this home." (`no_device`), "No forecast
    was taken this morning." (`not_taken`; that morning, for a day before),
    "This morning's forecast is taken from 06:00, once the forecast has
    today's figures." (`not_yet`, which may come after 06:00 too). A home with no
    solar part has no line for `no_device`, and the others for a forecast
    device of its own.
  - **The power profile** (`energy/profile.tsx`, in the tab's chunk; for a
    day): `GET /energy/profile?day=` for the period's day, read again with
    each new answer of it (today's, as each hour begins), and today's also 5
    minutes after each read ended while the card is shown and the page is
    visible, at once when the page is shown again after them, one read at a
    time (a read with no answer for 30 s has ended: the next may start, its
    late answer dropped); a read again that fails keeps the profile shown
    with "As of …" and Try again, as the page keeps its figures; drawn as
    areas of power
    ([Charts](#charts)), drawn by the answer's own `slots` of `slot_minutes`
    from `start` (276, 288 or 300), in the home's time zone, every slot from
    `as_of` on empty: above zero what the grid, the sun and the battery gave
    the home, below it what was returned to the grid and charged into the
    battery, each stream one series signed as the answer signs it (from the
    home's side), the readout naming the grid's and the battery's way ("Grid
    500 W returned", "Battery 800 W charging"); the home's use a dashed line
    and the estimated parts' power a hatched band from zero inside it (the
    contract's share of the home's use, never on top of it); the forecast a
    faint line, each hour's expected energy as that hour's mean power. "Show
    as a table" gives the day by the hour from the day's own `hours` (each
    hour that has ended by `as_of`, its energies as its mean powers, drawn
    and returned, discharged and charged apart as the answer gives them,
    with the forecast's hour), never averaged in the UI; "Save as CSV"
    names its file `energy-power-2026-11-28.csv`. While it is first read the
    card holds its place; an answer that fails says "The power through the
    day could not be read."; a home with no stream the person may have
    shows no profile.
  - **Sun and battery** (with `solar` or `battery`): self-sufficiency, the
    same "as an inverter app counts it" (`self_sufficiency_gross`) and
    self-consumption (`ratios`), each with an (i), a 44 px target on a touch
    screen, that shows its formula in one line under it, in the contract's terms ("The sun used at home,
    straight away and through the battery by its share from the sun, ÷ the
    home's use."); the sun's produced, used at home (straight away and
    through the battery), used straight away, charging the battery and
    returned, and what it saved ("Saved €0.80", with the line that it is
    shown beside the cost, never taken off it); the battery's charged,
    discharged, its levels at the start and the end, and its losses
    ("150 Wh, approximate · €0.02"), each only as the answer gives it.
  - **CO₂ from electricity** (with `co2`): the period's CO₂ (`g`, in g, from
    1,000 g in kg), beside it the grid's low-carbon share where the answer
    has one (`grid.low_carbon`, "Fossil-free share" or "Renewable share" by
    its `kind`, in whole percent), the hours with energy drawn and no carbon intensity
    (`hours_missing`, plural forms) and the device the intensity comes from
    (`source`); for a day or a week, the cleaner hours: each of the source's
    hours that has begun (`GET /history/samples` of its `carbon_intensity`
    at `1h`) at its own time, cut to the period (`stripHours`: the history's
    whole hours, which in a zone whose offset is not whole hours, Asia/Kolkata
    say, fall between the home's, so the day's first half hour is the end of
    the hour before), coloured by its mean intensity in three bands of the
    period's own hours with an intensity, by rank (`cleanerBands`: the third
    with the least, the middle third, the third with the most; all the middle
    when they are all the same; an hour with none left empty), the cleaner
    green, the middle and the dirtier neutrals, darker in turn in both themes
    and each at 3:1 or more against the card, never red; the strip as wide as
    the card's box whenever it is drawn; with a legend and, for a screen
    reader, a list of each band's runs of hours ("Cleaner: 00:00–03:00"; for
    a week "Mon 10:00–12:00", and a run into the next day "Mon 22:00 to Tue
    06:00"). Read again with each new answer; one that fails keeps the strip
    with "As of …", and a first read that fails says "The hours’ carbon
    intensity could not be read.".
  - **Corrections** ([API](../contracts/api.md#energy), "Correcting an
    hour"): an hour bar a person corrected says so after its values in the
    readout and in the table's "Note" column: "Corrected on Dec 3 by Amy", or
    for an hour marked wrong "Marked wrong on Dec 3 by Amy" (the fix's `at`
    in the home's zone, its `by` by the person's name, left out where no
    person made it or the name is not known), from the newest fix that
    changed the hour. The fixes are asked only when the answer counts
    corrected hours (`flags.corrected`), by `energy/fixes/hours.ts`, a chunk
    of its own: `GET /energy/fixes` for each device the figures come from
    (with the home's figures its grid, home, solar, battery and charger parts,
    else the parts counted), seven days wider on each side than the period,
    the farthest a spread reaches from its own hour; a device whose fixes
    cannot be read says nothing. On a day, whoever may configure the device
    of a part with an energy meter has "Correct an hour" under the bars (a
    44 px target on a touch screen), which opens the correction sheet (`energy/fixes/FixSheet.tsx`, a chunk of
    its own with its texts and styles): the meter (the parts with an energy
    meter the person may configure, the grid's first, then by name), the
    hour (each of the day's ended hours the meter counted, from its history
    by the hour, `GET /history/samples` of `energy_meter`'s `imported` at
    `1h`, with its energy and "corrected" where it is already; the largest
    first chosen), and what to do, each with one sentence: "Mark as wrong"
    (it keeps its energy and is marked wrong wherever it shows, so a bill
    check names it), "Set to zero" (its energy becomes 0) or "Spread" (its
    energy shared evenly over the hours chosen, each of the others keeping its
    own), with
    the stretch's first hour (from a day before the day shown up to the
    hour; first chosen, the first of the empty hours just before it on the
    day, or the hour before it where none is, so that the stretch holds at
    least two hours, as the core asks) and its end (from the hour's end to the end of the last ended
    hour). "Correct" sends `POST /energy/fixes` (`spread_from` and
    `spread_to` with a spread); the answer is said in a status region ("The
    hour is marked wrong.", "Its energy is spread over 4 hours.") with its
    hours before and after as a table; what the core refuses is said at the
    field its pointer names (the hour for `/start`), and an hour it may not
    correct yet (one the history may still write) or one another fix holds
    (`409`) under the form with the core's reason ("Not corrected: …").
    Under it the
    meter's corrections that touch the day ("3:00 AM–4:00 AM: spread over
    12:00 AM–4:00 AM", with its words under it), each with "Undo" (`DELETE
    /energy/fixes/{id}`). After a correction or an undo the meter's hours,
    its corrections and the period are read again; only the newest read's
    answers are taken, so an answer for a meter chosen before, or of an
    older read, coming last is dropped. The Overview's lines
    under "What it cost" count the corrected hours with the other flags
    ("2 hours were corrected by hand.").
- **Gas and Water** (`/energy/gas`, `energy/Gas.tsx`; `/energy/water`,
  `energy/Water.tsx`; each a chunk of its own with its texts, loaded when
  the tab is first opened, with the chart and what the two share,
  `energy/media.tsx`): each tab is listed only while the answer has its
  medium (`media.gas`, `media.water`: the home has a meter of it the
  person may see), and the period above it works as for Electricity. From
  the medium's figures alone, as given:
  - **All together:** the period's volume (`volume_l`: water's in litres, m³
    from 1,000 L, "740 L", gas's always in m³, "0.222 m³"), for gas its energy
    (`wh`, none in a period with no gas), the cost
    (`cost`) and the standing charges apart ("Standing charge",
    `fixed_cost`), each with a price only, and gas's CO₂ equivalent
    (`co2_g`, in g, from 1,000 g in kg, as Electricity's CO₂) with the line
    "CO₂ from the gas’s energy, at the UK government’s factor for natural
    gas.". How gas's energy is known, in a line: "Energy from the meter’s
    own kWh." (`wh_source` `meter`), or "Energy from the volume at 11.2 kWh
    per m³ (the calorific value)." (`calorific_value`), the calorific
    values of the gas tariffs in force on the period's days that have
    begun (`GET /energy/tariffs`, read once while the tab shows, each value
    once: "at 11.2 and 11.4 kWh per m³"; without them, "through the gas
    tariff’s calorific value"). The hours with gas and no energy
    (`hours_without_wh`): "3 hours have gas and no energy, so their energy
    and CO₂ are left out.", with "cost" among them when a price met them
    (`cost_missing`), and for someone who may configure the home "Set the
    calorific value" to Settings › Energy.
  - **Water running** (Water, while the period holds now): "Running
    now: 4 L/min for 35 min" (or "Running now: 5 L/min" in its first
    minute) from the live topic's `water` (`useEnergyLive`, held while the
    tab shows a period that holds now). Until the topic gives `water`
    while the tab shows, the answer's `running`, which is read again only
    as each hour begins, with the time it was true, the answer's `as_of`:
    "Running at 14:05: 6.5 L/min for 4 min" (none without `as_of`); once
    the topic gives `water`, running or not, it alone decides, a message
    without `water` included. Nothing while it does not run (the topic's
    `water` without `since`, or no `running`).
  - "Change against usual" stands under these once the usual is there.
  - **The bars** (`mediumBars`), "Gas per hour", "Water per day": an hour
    each with the medium's `hours`, a month each with its `months` (each
    over its own start and end), else a day each, in the medium's colour
    (`gas`, `water`); gas in kWh where it has an energy (a step with gas and
    no energy has no bar), else in m³; water in litres, the value axis in L or,
    from 1,000 L, in m³; each value written as the tab's figures write it
    ("0.222 m³" of gas; "312 L", "1.5 m³" of water). "Save as CSV" names its
    file by the medium
    and the bars: `gas-hours-2026-11-28.csv`, `water-days-2026-11.csv`.
  - **Meters:** every part of the medium (`parts`), the most volume first,
    each with its volume (gas's energy under its name where it has one),
    leading to its device for a device the person sees; under a part the
    parts whose parent it is, indented, then its rest ("The rest of Water
    meter", `rest_l`, signed: "what it counted beyond the meters under it",
    or below zero "A little below zero: the meters were read at different
    moments." (`timing`) or "The meters under it counted more than it: they
    disagree." (`meters_disagree`)). The meters are a list (`role="list"`),
    and what stands under a meter a list in its own item, so that a screen
    reader says the nesting as the indent shows it.
- **The menu's Energy** (`NAV` in `app.tsx`, id `energy`, right after Plan,
  icon `meter`) shows for anyone who sees a device with a figure for the
  page: one that counts energy, measures power or could be estimated, or
  a gas, water or heat meter (`showsEnergy` in `home/model.ts`, which the
  first load carries, so that nothing of the Energy page's code is in it);
  without one the page says "Nothing counts energy yet", only once the
  devices have answered. The shell holds the devices
  topic on every page (`useTopics` in `Shell`), so the item is there from
  the first screen, also on a page that reads no devices. The menu's order,
  presets and the phone's bar take it by its id; the phone's bar by rights
  keeps it under More. Who sees what and the presets list it in every home.
- **A wall panel** may start on the Energy page with its Overview (`start`
  `energy`, offered in Settings › This browser as "The Energy page"). Every
  panel lets `/energy` and `/energy/now` through: the energy card's tap
  shows the Energy page over the panel's screen, as a card opens a device
  there, or as the panel's own page on one that starts on it; any other
  address goes back to what the panel shows. On a panel the page lists only
  the tabs marked `panel`: the Overview and Now. On a panel that starts on
  the page, the flow picture of the Overview and of Now takes about 60 % of
  the screen's height (`screen` 0.6), its words as large as that makes
  them. Against burn-in,
  the page's content moves by a few pixels every 10 minutes while a panel
  shows it, its own page or over another (`shell/drift.ts`, in a box of
  its own, `.panel-drift`, through which the panel's rules reach the
  page): through 8
  places within 4 px of where it stands, so that nothing leaves the
  screen's edge, one for each 10 minutes of the clock, so that a page
  opened again goes on from there. It is a `transform` set from code (the
  content security policy allows styles set from code, not a `<style>`
  block), with a 2 s ease, and with none for a person who asks for less
  motion (`prefers-reduced-motion`), for whom it still moves: a shift
  every 10 minutes is no movement. Off a panel it never moves; leaving the
  page puts the content back.
- **The Budget card** (`pages/energy/Budget.tsx`, the Overview's card
  `budget`, after "What it cost", a chunk of its own with its texts
  loaded by `energy/quiet.tsx`) shows the home's monthly budget and energy goal
  ([API](../contracts/api.md#goals-and-budgets)): "€46 of €80 so far, 12
  days left · at this pace €74" over a bar whose values a screen reader
  reads in words, then "On track" with the leaf, or "At this pace €92, over
  by €12" in the warning tone, never red; the goal the same in kWh; the
  formula in one line under an (i); and "Tell me when it will pass", the
  person's own alert. Someone who may configure the home sets both in a
  small sheet (money and kWh, either left empty for none, "Remove both");
  with neither set they are offered "Set a monthly budget", and anyone
  else sees nothing. A wall panel shows the figures alone, whoever it is
  signed in as: no alert, no Change and no offer. The sheet reads numbers
  as the person does ("1,000" is a thousand in the United Kingdom, "1,5"
  one and a half in Germany)
  and says in words how to write one it could read two ways. A failed
  read says so with Try again, never as no budget; the answer is kept for
  the hour it was read in, as the Overview is drawn again for each period,
  and read again when the Overview reads its figures in a later hour; a
  read again that fails leaves the budget shown while its month holds,
  never past it.
- **The Tonight card** (`energy/plan/PlanCard.tsx`, the Overview's card
  after what costs the most, shown while the period holds now; a chunk of
  its own with its texts, `energy.plan.PlanCard`, loaded when first shown
  through the registry's `cardPart`, which holds a block of the card's
  160 px while it loads, as the card does while it reads its first answer,
  and says "Tonight’s plan could not be loaded." with Try again when it
  cannot be loaded) says tonight's plan
  ([API](../contracts/api.md#tonights-plan)) a line each: a run by its
  device's name, the rule's where the person sees none ("The car charges
  01:00–04:00 (cheapest)", "Boiler runs at 03:30 (set time)"), with "Not
  tonight" for whoever may leave it out, which sends the rule's skip with
  the run's `at`, and then "Skipped · Undo", whose undo sends the
  line's `at` as it is then; a run that has begun is marked "Running
  now" and cannot be left out; "And more." when the plan has more runs
  than it gives; then each best time ("Best
  time for the washing machine: 12:00–15:00 (sunniest)"), which has
  nothing to skip; then a sentence for each forecast that is missing ("Not
  all prices for the coming hours are out yet."). With nothing in the
  window: "Nothing planned for tonight." Times are the home's, and a time
  past tonight says its day ("tomorrow 12:00–14:00"), one before 06:00 of
  the next day does not. A run whose end (or moment) has passed is not
  shown, and the card reads the plan again then, on a timer set to it, and
  when a best time begins. The answer is kept at most 5 minutes, and read
  again when the Overview reads its figures after that; a skip or an undo
  the core refuses is said, and the plan is forgotten and read again. Two
  at once each mark their own line, with a spinner of their own. A failed
  first read says so with Try again. "Make it a rule" is not offered: no
  ready-made recipe starts a machine at its best hours.
- **A device's page** has an energy card (`pages/EnergyCard.tsx`, loaded
  with it) for a device that counts energy (a meter, an EV charger),
  measures power or could be estimated (`energyCard` in
  `pages/energyParts.ts`: what `showsEnergy` counts but gas, water and
  heat, so a gas, water or heat meter alone has none): today, this week and this month
  with their cost, how much is estimated, another period on request, and
  for each part with no meter its estimate (watts when on, at full
  brightness for a light that dims and at white for a colour light, which
  counts at its colour too), offered at its kind's typical power, saved, changed or removed; under More, what it
  draws while off (a computer, a television on standby), empty for most
  devices and opened by itself once given. A device
  that measures power only says that an "Energy from power" helper counts
  it. Each part that counts something (an energy meter, a charger's
  energy, a home battery's store, a gas, water or heat meter) names its
  role ("Counted as: Grid meter."): for someone who may configure the home
  as `GET /energy/roles` gives it, a part waiting for its question ("Not
  counted yet: it waits for an answer in Settings › Energy."), a second
  meter beside the home's own, or one left out said so, with "Set its role
  in Settings › Energy" (the section's own right, configure of the home);
  for anyone else the
  role a person set, or the one the device's figures count it by. For
  someone who may configure the device, in a home whose meter of its power
  the core names, a part that can take an estimate offers "Measure it by
  switching" (`energy/Calibrate.tsx`, a chunk of its own,
  [API](../contracts/api.md#calibration-by-switching)), with the part's
  name on a device with several ("Measure Strip · Left by switching"):
  first what will happen, with Start and Cancel; then the step it is at
  with Stop, read again every 2 s; then the result with "Use 46 W", or why
  there is none in words of its own. A part found off whose switch back
  was not heard says "Check {name}: it may still be on." ("off" for one
  found on) in the warning tone; "as it was" is said only of a job that
  stopped. A job the core no longer knows (a restart) ends on screen as
  interrupted, with the offer again; reads that fail go on until 30 s
  after the job's end, then say so with Try again; a Stop that fails is
  said, with Stop again. A start refused while one runs says whether it is
  another part of this device or another device, from the home's list of
  jobs; an error that is not a refusal is said as errors are.
- **Always on** (`pages/energy/AlwaysOn.tsx`, an Overview card of
  `energy/slots.tsx`'s `CARDS` right after what costs the most, before
  tonight's plan and the devices with no meter, a chunk of its own loaded when first shown (`lazyPart`),
  its texts with it, `GET /energy/always-on`; it does not depend on the
  period, so its answer is kept for the hour and the devices it was read
  with, and another period does not read it again): one
  sentence with money beside the
  energy ("84 W always on, about €184 a year"), and under it where the
  figure comes from: "From the mains meter’s quietest moments" (its power),
  "…quietest night hours" (a meter of energy only), "From your devices’ own
  figures", with "(estimated)" when all of it is estimated and "measured
  52 W, estimated 32 W" when mixed, and how many days it rests on when
  fewer than 7. Then the largest parts, each with how its figure was got,
  "Estimated" on estimates and a bar, and with a meter "Not explained by a
  device: 31 W" (or, below zero, that the devices say more than the meter).
  Nothing known yet is said in words.
- **Drawn all the time:** a device's estimate has the switch "Draws this
  power all the time" (`constant`), which hides the power when off while it
  is on; on the energy card a part with a constant estimate that does not
  switch is shown with it and has no switch, and a load helper has the
  energy card. A device with no energy card (it neither measures nor
  switches, a router or a NAS) whose part could take one gets a small
  collapsed entry instead, "Draws power all the time?", with the watts, Save
  and Remove, open once set, on its first such part; not on a device with a
  `battery` part, which draws nothing from the mains. What costs the most
  names a constant part "Draws 12 W all the time (estimated)".
- **Rooms** (`/energy/rooms`, `pages/energy/Rooms.tsx`, a tab of
  `energy/slots.tsx`'s `TABS` loaded when first opened, listed when the
  answer has counted parts, not on a wall panel): it reads the period shown
  again with its rooms (`include=rooms`), the page's own read as it is, and
  again when the page reads it again. Each place under the place it is in,
  the most costly first at each level, "Not in a room" last, with its
  energy, measured and estimated apart, and its cost; a row opens to its
  parts, and a room given to someone else says how many it does not name
  ("2 more not named"), as the Overview's ranked list does for its own.
- **Alerts** (`pages/energy/Alerts.tsx`, an Overview card of
  `energy/slots.tsx`'s `CARDS` after the devices with no meter (order 35), a chunk of its own
  with its texts (`pages.energy.Alerts`), loaded when the card is first shown, shown
  while the person sees the home's Energy device, `GET /energy/alerts`):
  what fired and is not answered yet, then each ready-made alert with its
  switch, its limits in words ("More than 50 W for over 180 min") and who it
  reaches ("Protective: everyone who lives here", "Nudge: only who turns it
  on", or the people chosen). A protective alert's switch, limits and
  people are for someone who may configure the home, and the switch keeps
  the limits and people as they are; a nudge's switch is anyone's for
  themselves (`PUT /energy/alerts/{id}/mine`), and one that needs a price
  ("Price above a level") opens "Your limit" first and sends it with the
  switch; an administrator's "Limits and people" is the home's, for a nudge
  too: its people and limits (`{on, people, limits}`), never the
  administrator's own switch. "Far above usual" says its percent and that
  it is checked from 10:00; "Water running" says "Running for more than 30
  min". "Watch a device left
  on" picks among the parts that measure power or switch with an estimate
  (never the Energy device, a helper or a list). **Make it a rule**
  (`pages/energy/rules.ts`, a chunk of its own: the alerts card imports it,
  the Always on card loads it when the button is pressed), for someone who
  may configure the home, on
  each alert and on the Always on card, opens the rule editor with an
  ordinary rule of the same check and a notify step, as a hunch does
  (`fromHunch` with no hunch to answer): a part left on by its power above
  its watts for its minutes, or switched on for its minutes; the Energy
  device's `meters_silent` above 0 for its minutes; `above_usual` at least
  its percent; `price_now` above the person's price; `water_continuous_minutes`
  above its minutes (water running, 30 at first); always on above a
  fifth more than today's figure, rounded up to 10 W. A protective alert's
  rule tells the people it reaches now (`reaches`, never everyone, which
  holds Young ones), a nudge's the person. A notification's "Make it a
  rule" opens `/energy?rule=<id>`, where the card, once read, opens the
  editor with that alert's rule in that address's place, so Back does not
  open it again.
- **The Energy device's page** shows its values as any device's: today's
  and the month's energy and cost, above usual, always on, the meters not
  heard, the price now and the active alerts. It offers no Remove, Replace,
  Move to another home or room (`stays`, `replaceable` in
  `pages/Device.tsx`), and a rain radar's none of the last three.
- **The headline's alert:** an energy alert active now that reached the
  person (`EnergyHeadline.alert`) takes the sentence's place ("Alert since
  14:05: Iron left on."), with no leaf (`alertLine`,
  `pages/energy/Headline.tsx`).
- **The power hunt's card** (the Overview's card `hunt`, order 40,
  `energy/hunt/HuntCard.tsx`, a chunk of its own with its texts loaded by
  `energy/quiet.tsx`), for an administrator or one of the home's parents only
  (`may_lead`), never on a wall panel, whoever it is signed in as: "Start
  a power hunt" opens a sheet with the team's number
  now ("Always on now: 46 W (partly guessed).") and a "Keep this on"
  switch for each device it would offer (`GET /energy/hunt/offer`), for a
  medical device, an aquarium or a freezer on a plug, or, when the offer
  cannot be read, says so with Try again; while it runs, until
  when, the number now against the start, how many were found, who is
  hunting by name (the people are read with the card), the same switches
  (`PUT /energy/hunt/keep-on`) and "End
  it now" (asked first: "It ends without a result; stars can still be
  given."); at its end the result as the Kids view says it
  and "Give stars": the list, of the home's lists of chores with rewards
  the reader may configure, and the stars each, 1 to 10, offered at one
  for every 5 W saved, at least 1; then "3 stars for each child who took
  part". It adds nothing up. The mission is kept a minute, as the Kids
  view reads it, and read again when the Overview reads its figures after
  that.
- **Settings › Energy** (`pages/settings/EnergySetup.tsx` with
  `pages/settings/energySetup/`, a chunk of its own loaded when the section
  is shown) is listed for whoever may configure the home, as its calls ask
  (`GET /energy/roles` and the roles' changes, `PUT /energy/tariffs`); its
  address takes anyone else back to Settings. Settings › Home has no price:
  a line there ("The prices of energy are set in Settings › Energy.") leads
  here. In this order:
  - **Waiting for your answer:** each question of `GET /energy/roles`, one
    a device and role asked, as one sentence under the device's name ("This
    looks like your home’s grid meter. Count it as the grid?"; the parts it
    covers named when there are several), with Yes and Not this one (Yes
    and No for a meter replaced), sent with the device and the role asked
    (`POST /energy/roles/answer`; `energySetup/Questions.tsx`, which the
    Overview's card shares). A question answered elsewhere meanwhile (`409`)
    is read again, so it leaves the list. Every read and change of the roles
    is taken in the order it was sent: one that answers after a newer one
    gives the newer one's roles, so a switch never goes back.
  - **Meters and roles:** every part by its role (grid, home use, solar,
    home batteries, EV chargers, consumers, gas, water, heat), each with its
    device's and part's name, where its role came from ("Chosen", "By its
    kind", "Answered"), what it is counted inside, the part a helper counts,
    a replacement ("replaces Old meter since …", "replaced on …"), and the
    marks "Split from a net meter" and "The other way"; opened, its role
    from those it fits only (`fits`), what it is counted inside (nothing, or
    a part of the same role, or for a charger a consumer part too),
    "Counts the other way" and "Leave it out", each sent as it is
    changed (`PATCH /devices/{id}`, `parts.<part>.energy`; a role whose
    parent cannot hold it takes the parent away with it), and what the core
    refuses said at the field changed ("Not accepted: a cycle: …"); a change
    on a part whose device the page has not read yet sends nothing and says
    "Not changed: its device is not read yet. Try again in a moment." An
    energy-from-power helper and the part it counts are one row, the
    helper's, and are set on the part. A meter's phases (`source: phase`)
    are named under it ("Its phases: Phase 1 and Phase 2"), with no row and
    no role of their own. With several grid parts, "Phases counted apart"
    (`PATCH /energy/roles`) with what it means.
  - **Found, not used:** the parts waiting for their question or for a
    role (a second grid or home meter beside the home's own, "Another grid
    meter beside the home’s: counted nowhere until you give it a role."),
    each with "Use as …" for every role it fits and "Leave it out"
    (`excluded`, counted nowhere by choice: a second grid meter's expected
    answer), and those left out by choice with "Count it again" (a refusal
    read out under it).
  - **Replace a meter:** the old meter (a part counted, not replaced
    already) and the new one (a part its role fits), what moves to the new
    one (its role, what it is counted inside and whether it counts the other
    way) and that the old one keeps its history (`POST
    /energy/roles/replace`).
  - **Bring in history** (`energySetup/BringIn.tsx`, a chunk of its own
    loaded when "Bring in a file…" is pressed): a meter's hours from before
    HomeSM counted it, from a supplier's or grid operator's CSV or asmart-home system's statistics (`POST /energy/import`, [API](../contracts/api.md#bringing-in-history)).
    The meter (every part with an energy meter the person may configure,
    whatever its role, the grid parts first and the first of them chosen; a
    part an energy-from-power helper counts is offered as the helper's part,
    the one with the meter, and named by the meter it counts, "Mains meter
    (energy from power)"; under it, "A file from the supplier or grid
    operator belongs on the grid meter.", and what the chosen meter holds
    brought in, read with `GET /energy/import` when it is chosen and after a
    file is brought in or taken out: "It holds 8,760 hours brought in, from
    Jan 1, 2025 to Dec 31, 2025."), the file ("Choose a file…", `.csv`,
    `.tsv`, `.txt`, `.json`, named beside the button once chosen and sent as
    it is with `Content-Type: text/csv`, or `application/json` for JSON; the
    file field is emptied after each pick, so that the same file chosen again
    is read again, and a pick cancelled keeps the file; one over 16 MiB is
    refused before it is sent, "This file is 18 MB: HomeSM reads files of at
    most 16 MiB."), and the time zone of its times (the home's, left out of
    the request, by default; then UTC; then every zone the browser knows; for
    a smart-home system's statistics, that a file naming its own zone is read in
    it unless a zone other than the home's is chosen). The preview
    (`preview=true`), read again for each of them and each guess put right,
    only the newest answer shown (a file picked, too large or not, leaves any
    answer still coming for the one before unseen): in words what it holds
    ("8,760 hours from Jan 1, 2025 to Dec 31, 2025, 3,412 kWh; quarter hours
    summed into hours", "counted from meter readings"), said once as it
    comes in a short status line ("Read: 8,760 hours …"), the kind of file,
    the zone its times were read in ("Its times without an offset were read
    in Europe/London.", or that they carry their offset or are in UTC), the
    columns as read with their use, the registers counted and left out, its
    first hours as a small table (an hour not written says why), what was
    left out by kind with plural forms ("2 lines could not be read or were
    refused.") and the first lines by their number and why ("Line 14: its
    time could not be read"), and the `problem` in words. Beside it, a choice
    for each guess: the energy's column (from `header`, sent by its number,
    `column=3`; a header the file repeats named with its number, "Wert
    (column 3)"), whether times are starts or ends, Wh or kWh (with whether
    the file named the unit), point or comma, and for a smart-home system's
    statistics the one to read (`statistic`): a file of several sensors
    (`several_statistics`) offers those the answer lists (`statistics`, each
    with its unit, "sensor.grid_import (kWh)"), kept while it is the file
    chosen, and beside a list of 100, as many as the answer gives, a field to
    type another; else it is typed. Each sends the preview again
    with it. A refusal leaves the last preview and its choices on the page:
    one that names a field (`/column`, `/statistic`, `/time_zone`, `/part`,
    …) is said under it ("Not accepted: …"), where another choice sends the
    preview again; any other is said under the time zone, with Try again
    where it may pass later (another file being read, "Another file is being
    brought in; try again in a moment.", `409 in_use`; the network; the
    hub). A 401 and a refusal of the person's hours or network are taken as
    every request takes them (`errorOf` in `api/client.ts`). "Bring in"
    (`preview=false`) only when the preview has no problem and hours to
    write; while it writes, the meter, the file, the time zone and every
    choice wait; then "8,760 hours brought in: they are marked “brought in”
    wherever they show." "Take them out again" (`DELETE /energy/import`),
    offered unless the core says the meter holds no hours brought in, asks
    first, naming the part and the hours it holds as `GET /energy/import`
    says them ("The 8,760 hours brought in, from … to …, go; …"), or those
    of a file brought in here where that read has not answered; then the
    preview and what the meter holds are read again, so the hours taken out
    can be brought in again.
  - **Prices** (`energySetup/Tariffs.tsx`): the home's currency; in a home
    other than the first, whether it uses the installation's prices, and
    "Use the installation's" for one with its own (`DELETE
    /energy/tariffs`, after a question). Electricity and the electricity
    returned to the grid always; gas, water and heat where the home has a
    part of that role or prices for it. Each medium's tariffs by the day
    they hold from ("From the start", "From Nov 15, 2026"), the one in force
    marked "In force", the later ones "Next", the earlier ones "Ended" and
    closed when shown; after that the person opens and closes each, and a
    fault landing in one, or a Save that finds one there, opens it once
    (nothing on the page closes it, so typing in it keeps it open), each
    heading a 44 px target; "Change from…" adds one from a chosen day, a copy of the tariff
    in force that day, and keeps the earlier one, so a change in the middle
    of a month counts as it was billed (a day that has one already is
    refused at the field). A price is one price, by time of day, from a
    price device hour by hour (electricity and the electricity returned), or
    for energy returned a share of the price drawn, in %. By time of day:
    bands, each a group named by its number ("Band 2", so a screen reader
    says "Band 2, From"), of every day, Monday to Friday or Saturday and Sunday, from and to
    on quarter hours (midnight at the day's end is 00:00, sent as `24:00`),
    one that runs past midnight said so, and public holidays at the
    weekend's prices; as the bands are typed the editor says the first gap
    or overlap at its place ("A weekday’s 06:00 is in no band." under the
    bands, "… is in two bands." at the band) and an edge off a quarter hour
    at its field. A device price names its device (one with
    `electricity_price` on its part `now`), its factor, surcharge and VAT,
    and its price for the hours it gives none; a country preset (`GET
    /energy/tariffs/presets`) fills the factor 1, the VAT and the usual
    surcharge, and says its day and its sources, each linked: the VAT's, and
    the surcharge's parts with the period each average is for ("network
    charges, 2025", "taxes and levies, first half of 2026" for `2026-H1`),
    to be checked against the bill. Where the country publishes no average,
    or one in another currency than the home's, a surcharge another preset
    filled in is emptied (never another country's figure; one the person
    typed or saved stays) and the line says to type it from the bill. An
    empty surcharge says "0 when left empty." beside it. Under the device, the
    rate its prices were
    converted at, read from its part `now` as the price device's page reads
    it ("Converted at 7.4737 DKK per euro, the European Central Bank’s rate
    of Nov 26, 2026.", the rate's own day whatever the home's time zone, or
    "as typed in its set-up"); with no rate and none
    typed, that its hours take the price for when it gives none; with
    prices in another currency than the home's, that they are not used;
    nothing until the part's currency is read and fresh (no currency is
    assumed).
    Then the standing charge per day, month or year (not for energy
    returned), the capacity fee (electricity: its amount per kW, what it is
    of, whether it is per month or per year, and the least kW billed; a
    stepped fee's steps listed as "A stepped capacity fee, set through the
    API: up to 2 kW: €83.00; …", not edited here and sent back as they came;
    every field the stored fee holds is sent back on Save), the
    calorific value (gas) and the day bills start (not for energy returned).
    One Save sends the whole document (`PUT /energy/tariffs`): a number out
    of its range, one needed and empty, or a band's fault stops it with
    "Not saved: …" and the fault at its field, and what the core refuses
    shows at the field its JSON pointer names; a fault in a tariff is named
    with it ("Not saved: … (Electricity, the price from the start)"), and an
    ended tariff holding one opens. On a touch screen the section's buttons
    are 44 px targets, the questions' on the Overview too. Saved, the system's summary
    is read again, so the Energy page's "Set the price" follows. Under Save,
    "Check against a bill" opens the Energy page's bill sheet (above, "Check
    against a bill") for last month's bill.
  - **Not on this page:** the main fuse, which the API holds
    (`EnergySettings.main_fuse`), and a home battery's usable capacity from
    its own history.

## Budgets and checks

`npm run build` runs the type check, the language check, the build (which
splits the texts and checks the keys, above) and `scripts/size-report.mjs`.
It lists every file, and the texts as a table of parts and languages, and
fails when:

- the first load (shell, home screen, styles) with the first load's texts
  (`main`) in the largest language is over 1,000 KB as the machine sends it
  (uncompressed);
- the Calendar tab's own code (its chunk, the calendar's chunks it imports
  that the first load does not carry, and their styles) is over 60 KB, or
  the Kids view's (its chunk, the emoji words it loads as it opens, and
  their styles) over 80 KB: the room goes to how they look, the Kids view's
  above all;
- the Energy page's own is over 45 KB: its chunk (`Energy-*.js`), the
  chunks only it imports (those that neither the first load nor any chunk
  outside them carries, statically or loaded later), their styles, and its
  texts (`pages.Energy`, the flow picture's among them) in the largest
  language, uncompressed as the hub sends it (23.9 KB, 23,948 B: 17.3 KB of
  code and styles and 6.6 KB of texts). What it shares with
  other pages (`energyParts-*.js`; the calendar's days and times in the
  home's zone, `calendar/time.ts` in `time-*.js`, with the days' sums it
  takes from `lists/todo/words.ts` in `words-*.js`; the pages' styles) and
  its tabs and the Overview's cards that are chunks of their own
  (Electricity, 15.6 KB of code and styles with 7.0 KB of texts, and the
  chart it shares with the device pages, 14.9 KB and 3.7 KB of styles; Gas,
  2.1 KB with 3.2 KB of texts, and Water, 1.3 KB with 1.6 KB of texts, each
  with the chart and what the two share, `media-*.js`, 2.2 KB with 0.1 KB
  of styles, Water with the power now's state too; Now,
  2.8 KB with 3.1 KB of texts, and the power now's state it shares with the
  home's energy card, `live-*.js`, 2.1 KB; the questions card, 0.5 KB with
  1.5 KB of texts, and the questions and the set-up's words it shares with
  Settings › Energy, 2.7 KB with their styles; "Where the energy went",
  3.0 KB with 2.1 KB of texts, and "What it cost", 6.1 KB with its styles
  and 10.2 KB of texts (the lines under its table among them, each with its
  plural forms), with the statistics flags' sentences it shares with the
  bill check, `flags-*.js`, 0.6 KB, the Budget card, 6.1 KB with 2.1 KB of texts, the power
  hunt's parents' card, 5.0 KB with 3.2 KB, and the Tonight card, 2.7 KB
  with 1.3 KB of texts, and its words, 2.0 KB, which it shares with the
  home card's plan line, the six loaded when the
  Overview first draws them, and the comparison's words
  under the totals, 2.0 KB with 3.3 KB of texts, loaded when it first draws
  one, with the compared period's name it shares with Electricity,
  `than-*.js`, 0.3 KB (`ENERGY_CARDS`); the flow
  picture that Where the energy went and Now share with the home's energy
  card, `Flow-*.js`, 17.5 KB with 3.1 KB of styles, with the energy colours
  and text widths it shares with the chart, `colors-*.js`; the CSV writer,
  1.3 KB, loaded when a file is first asked for), and the sheets and
  readers those load when opened or needed (`ENERGY_SHEETS`: the bill
  check, 8.5 KB with its styles and 4.7 KB of texts opened from "What it
  cost", 11.9 KB from Settings › Energy, where the flags' sentences come
  with it; the correction sheet, 7.4 KB with its styles and 2.6 KB of texts;
  the corrected hours' words, 0.7 KB with 0.3 KB of texts; the two sharing
  a fix's words, `words-*.js`, 0.9 KB) are listed on their own
  lines beside it with their sizes; a failing check names each file and the
  texts with its bytes, and the check fails when the page's own code holds
  a card of `ENERGY_CARDS` or one is not a chunk of its own with its texts,
  or when a module of `ENERGY_SHEETS` is in the first load, the page's own
  or the chunk of a tab or card, or is not a chunk of its own with its
  texts;
- the power hunt (its chunk, the chunks only it imports, their styles and
  its texts, `energy.hunt.Hunt`, in the largest language;
  `scripts/hunt-size.mjs`) is over 20,000 B, naming each file and the
  texts, or the Kids view's chunks hold a module of `src/energy/hunt/`;
- the rule editor's chunk is missing, or its texts are;
- the built page does not tell search engines to stay out, in its
  `<meta name="robots">` ([architecture.md, "Security"](../architecture.md#security)).

Chat's pages (`src/chat/`) are reported as a part of their own, at most
40 KB measured compressed (gzip, level 9) with their texts in the largest
language (37.0 KB); what chat uses rarely and loads when first opened ("Add
to a list") is reported on a line of its own, outside the 40 KB. A check
proves that nothing of chat's own code is in the first load ([Chat](#chat)).

**What each part may add to the first load** has an allowance of its own, in
bytes, measured from the build without that part, in the largest language.
The script holds the figures with what each covers; the report prints what
is used of them:

| Part | Allowance |
|---|---|
| chat (`FIRST_CHAT_GROWTH`) | 3.0 KB |
| the menu in each person's order (`FIRST_MENU_GROWTH`) | 1.5 KB |
| energy: the menu's item with who has it, the chunks' names, the switch of each home (`FIRST_ENERGY_GROWTH`) | 3.95 KB |
| the names of energy's capabilities, kinds and values, in every language (`FIRST_NAMES_GROWTH`) | 2.35 KB, at most 3.0 KB |
| the wake-up alarm's tile and names (`FIRST_ALARM_GROWTH`) | 1.6 KB |
| the app's 29 languages: their tags, dates and fonts, room for long words, the region their values follow, and names for the parts and events that carry none (`FIRST_LANGUAGES_GROWTH`) | 3.8 KB |
| a person's own language and region: the browser's copy, the core's word over it, a chosen country's way of writing (`FIRST_REGION_GROWTH`) | 3.2 KB |
| the live store and the command path: a command's end kept right, and little work with many operations or a connection that comes and goes (`FIRST_LIVE_GROWTH`) | 0.8 KB |

The build without a part is taken with the texts of the largest of all 29
languages, Thai (`FIRST_LARGEST`).

The Energy page, the chart kit, the flow picture, the power now, a
wall panel's start on the page and the routes it lets through, Settings ›
Energy and the Overview's questions card load only when used.

The rule editor's chunk with its styles, and every chunk it imports that the
first load does not carry, is reported with its texts (`editor.rules-editor`)
read beside it; it has no budget of its own, since it loads only when opened.
The text-view parser, the ready-made rules, using a recipe, a draft's note, the
replay, the home's radio stations as a player's address, run stories, the list
of devices with their values, the pickers of the step that asks an AI model,
and the other parts used rarely are separate chunks loaded when first used,
and are listed beside it with their texts.

`tools/check.sh` runs the build. In a browser on a PC the UI is run with
`npm run dev` (port 5173), which forwards `/api` and `/ws` to the core named
by `HOMESM_URL` (default `http://127.0.0.1:8080`).
