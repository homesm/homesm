# MCP: the home for AI assistants

**In testing.** This is a local MCP server: a part of the core, on the home's
own machine, for assistants on the home network. It is built, and its tools,
its rights and its sign-in are checked with test clients; no AI assistant has
been tried against it in a home yet. What this page says of assistants from
away is built and tested in the same way, and is not offered to anyone.

How an AI assistant (Claude, Claude Desktop, Claude Code and others) uses a
home through the core's MCP server, at home and from anywhere: the endpoint,
signing in, the tools with their inputs and outputs, confirmations, drafts
of rules and of pages, causes, limits, and OAuth for assistants that connect from away.
The tools are defined in
[`contracts/mcp/tools.json`](../../contracts/mcp/tools.json) (schema
[`mcp-tools.schema.json`](../../contracts/schemas/mcp-tools.schema.json));
example calls are in [`contracts/examples/mcp/`](../../contracts/examples/mcp/),
checked against the tools' input schemas, a drafted document also against the
[rule schema](rules.md), a page against the API's `DraftedPage`. The core
serves `tools.json` as it is, and the guides to the two formats,
[`contracts/mcp/rule-format.md`](../../contracts/mcp/rule-format.md) and
[`contracts/mcp/page-format.md`](../../contracts/mcp/page-format.md), as
`read_rule_format` and `read_page_format` give them. Connections are managed through the [API](api.md)
(`POST /tokens/assistants`, `/assistants`). What the home answers for OAuth
is described by
[`oauth.schema.json`](../../contracts/schemas/oauth.schema.json), with
examples in [`contracts/examples/oauth/`](../../contracts/examples/oauth/).
Setting a client up is in
[running.md](../running.md#use-homesm-from-an-ai-assistant).

## The endpoint

- **`POST /mcp/v1`** on the core's own address, the same port as the web UI:
  `http://<machine>:8080/mcp/v1`, or `http://<machine>:8090/mcp/v1` on an
  SMHUB. The Model Context Protocol's Streamable HTTP transport with
  JSON-RPC 2.0 messages, one message per request.
- **Revisions:** `2026-07-28`, and the two before it, `2025-11-25` and
  `2025-06-18`, for clients that still open with `initialize`. A request that
  carries `io.modelcontextprotocol/protocolVersion` in its `_meta` is served
  by `2026-07-28`: on its own, with no session, and its `MCP-Protocol-Version`,
  `Mcp-Method` and `Mcp-Name` headers must match the body. An `initialize`
  request opens a session of the revision the client asked for (or
  `2025-11-25` when it asked for another); its id comes back in
  `Mcp-Session-Id`, every later request carries it, and `DELETE /mcp/v1` with
  it ends the session.
- **Answers** are JSON, except two that are streams of server-sent events:
  `subscriptions/listen`, and a confirmation asked in a 2025 session.
  `GET /mcp/v1` answers 405: there is no stream of the server's own.
- **Nearby callers, and from away only what was let in.** Requests are
  answered from the same machine and from private network addresses
  (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `169.254.0.0/16`,
  `100.64.0.0/10` which Tailscale uses, and IPv6 `fc00::/7` and
  `fe80::/10`), and from a visitor through a tunnel module's door
  (Tailscale, the WireGuard VPN) whose address, as the module names it, is
  one of the same but this machine's own: the tunnel's own network, over
  IPv4 and IPv6
  ([API, "Hours and the home network"](api.md#hours-and-the-home-network)).
  A request from one of them with an `Origin` header is
  answered only when it is the core's own address, so a web page cannot use
  the endpoint through a person's browser. From anywhere else the endpoint
  answers once an administrator has let assistants connect from away, and
  only for connections made with OAuth ([From anywhere](#from-anywhere)). A
  visitor through the door with a public address came from the internet
  through the far end of the tunnel and is from away, as is one named with
  a loopback address; OAuth is not offered through a door, so the endpoint
  refuses it with 403, as it refuses a visitor from away while assistants
  may not connect from there. Only the named address counts: a server at
  the far end that rewrites an internet visitor's source to its own tunnel
  address (port forwarding with masquerading) makes it near, and a token
  made in Settings then works for it.
- **The person's hours and network.** A connection whose person is outside
  the hours their rights apply is refused with 403 and the reason, and one
  whose person may use the home only from its network is refused from
  anywhere else, Tailscale's `100.64.0.0/10` and every visitor through a
  tunnel module's door included
  ([API, "Hours and the home network"](api.md#hours-and-the-home-network)).
  A confirmation answered after the hours ended sends nothing.
- **Nothing to turn on.** Without a connection every request is refused. The
  server opens no socket of its own and runs no task: it is part of the
  core's HTTP server.
- **Built in the core** on `axum` and `serde_json`, with no MCP library
  ([dependencies](../development/dependencies.md)).

| Method | Revisions | Answer |
|---|---|---|
| `server/discover` | 2026-07-28 | the revisions spoken, `capabilities: {tools: {}}`, `serverInfo`, [instructions](#how-the-person-reads) |
| `initialize`, `notifications/initialized`, `ping` | 2025 | the session; `202`; `{}` |
| `tools/list` | all | the tools the connection's level offers, in the order of `tools.json` |
| `tools/call` | all | a tool's result; with 2026-07-28 possibly `input_required` for a confirmation |
| `subscriptions/listen` | 2026-07-28 | acknowledged with no notifications, then ended: the tools never change while the core runs |
| other notifications | all | `202`, ignored |

Resources, prompts, completion, logging and sampling are not offered; the
rule format is a tool ([Drafts](#drafts)). Results
of 2026-07-28 carry `resultType` and `serverInfo` in `_meta`; `tools/list`
and `server/discover` carry `ttlMs` (an hour) and `cacheScope` (`private`: the
tools depend on the connection, the instructions on its person).

### How the person reads

The instructions (`server/discover`, `initialize`) end with how the
connection's person is shown things ([API](api.md#language-and-region)):
temperatures in their unit, else the home's; the clock, the country whose way
of writing numbers and dates they read, and the language, where they chose
one. The tools' answers stay as they are, English and in the API's units: the
assistant writes to the person.

## Signing in

- **A connection for an AI assistant** is a token of kind `ai_assistant`. A
  person makes one on the Settings page (**AI assistants**), or with
  `POST /api/v1/tokens/assistants`, with a name and a level: **read only**
  (`see`) or **read and control** (`control`). The secret is shown once; the
  core keeps only its SHA-256 hash, as for every token. The list shows when
  each was made and last used; ending one (`DELETE /tokens/{id}`) refuses its
  next request. At most 10 per person. A connection from away is made with
  OAuth instead ([From anywhere](#from-anywhere)): the same kind of token,
  listed and ended the same way.
- **Every request** carries `Authorization: Bearer <secret>`. The scheme's
  name is read without regard to case (`bearer`, `BEARER`), at the endpoint
  and where a refused token is told which metadata to read: the connector
  gateway reads it so and passes the header on as it came.
- **Rights are the person's own,** read at every call and narrowed to the
  level: `see` reads what the person may see; `control` also commands what the
  person may control, protected kinds only with the person's right to command
  them. A connection never configures or administers anything; the one thing
  it writes is a [draft](#drafts), which does nothing until a person approves
  it. Removing the
  person or narrowing their rights takes effect at the next call.
- **The token works only here.** The API and the event connection refuse it.
- **A connection serves the home it was made in,** in an installation of
  several homes ([API](api.md#homes-of-this-installation)): its tools read,
  command and draft in that home only, and another home's devices, places
  and documents do not exist for it.
- A read-only connection is offered only the tools of level `see`; called
  anyway, `send_command` and `run_automation` answer that the connection may
  only read.

## Tools

Every result has `structuredContent` (an object) and one text block that says
the same in readable English: names first, with ids in brackets, times in the
home's time zone. The structured content uses the API's canonical forms:
instants in UTC RFC 3339, durations in ISO 8601, values in the catalogue's
units. Ids are the core's (`d_` devices, `p_` places).

| Tool | Level | Input | Structured content |
|---|---|---|---|
| `list_places` | see | none | `places`: `{id, name, type, parent?, devices}` in the order of the tree, parents first |
| `list_devices` | see | `place?`, `kind?`, `capability?`, `name?`, `cursor?` | `devices`, at most 100, and `next_cursor` when there are more; each device `{id, name, kind, place?, place_name?, availability, hidden?, parts}`, each part `{id, name?, kind, protected?, capabilities}`, each capability `{capability, values: {<value>: {data?, unit?, quality, at}}, commands: [ids]}` |
| `describe_device` | see | `device` | `device`: as above, with `maker?` and `model?`, each value with `{title, type, unit?, min?, max?, options?}` beside its reading, each command `{id, title, args: [{id, type, required, unit?, min?, max?, options?}]}`, and the part's `last_event?` |
| `read_history` | see | `device`, `part?`, `capability`, `value`, `from?`, `to?`, `last?`, `resolution?` | `{device, part, capability, value, unit?, from, to, resolution, points, statistics, thinned?, hourly_before?}`: for numbers, points `[at, value]` (raw), `[at, mean, min, max]` or, for meters, `[at, sum]`, a statistics point followed by the words of its flags when it has any (`StatisticFlag`), and `statistics {count, min, max, mean, first, last, sum?}`; for states, `changes [at, state]` and `statistics {changes, time_in: {<state>: duration}}` |
| `read_activity` | see | `device?`, `place?`, `rule?`, `before?`, `limit?` | `entries`: the API's `Activity`, newest first, and `next_cursor` |
| `read_presence` | see | none | the API's `Household` as `GET /presence` answers the person: `occupancy`, `residents_home`, `visitors_home`, `emptying?`, `holiday?`, and `people`, each `{id, name, colour, role, presence}` |
| `read_calendar` | see | `from`, `to` (at most 92 days), `calendars?` (at most 60), `people?` (at most 20) | `items`: the API's `TimeItem` at the person's level, the earliest first, at most 200, and `more` |
| `read_list` | see | `list?`, `kind?` (`shopping`, `todo`, `chores`), `done?` | `list`: the API's `List` with its items to do (and those ticked off, with `done`), its sections on a shopping list; `lists`: every list the person sees, `{id, name, kind, default, open, due}`; without `list` or `kind`, `lists` alone |
| `list_automations` | see | `type?`, `cursor?` | `automations`: `{type, id, name, enabled, state}`, at most 100, and `next_cursor`; `state` is the API's (`last_run`, `last_result`, `running`, `broken`, `problems`, `protected`) |
| `read_automation` | see | `type`, `id` | `{type, id, document, state}`: the [rule document](rules.md) as stored, and its state; a webhook's id, which is its secret, is `hidden` but in the connection's own drafts |
| `read_traces` | see | `type`, `id`, `limit?` | `traces`: the API's `Trace`, newest first, at most 20; a message of chat keeps none of its facts (`hidden`), since an assistant is a member of no conversation |
| `send_command` | control | `device`, `part?`, `capability`, `command`, `args?` | `operation`: the API's `Operation`, as it is after at most 10 s; `device`, `part` |
| `add_event` | control | `calendar`, `title`, `starts`, `ends?` or `duration?`, `all_day?`, `people?`, `place?`, `notes?` | `operation`: the API's `Operation`, as it is after at most 10 s (`stored` for a synced calendar); `calendar`, `event` |
| `run_automation` | control | `type` (`routine` or `scene`), `id`, `args?`, `dry?` | `{type, id, run, dry}`: the run's id, for `read_traces` |
| `read_rule_format` | see | none | `{format, guide, home, capabilities, units}`: the guide to the format; the home's `time_zone`, `location` (whether it is set), `places`, `people`, `devices` (at most 200, each `{id, name, kind, place?, parts: [{id, kind, protected?, capabilities}]}`) with `devices_total`, `routines` and `scenes` (`{id, name, parameters?, draft?}`); per capability in the home its `values`, `commands` with their `args`, and `events`; the unit ids by quantity |
| `draft_automation` | control | `document`, `why` | `{type, id, name, draft, state, document}`: the stored draft; or, when the check fails, a tool error with `error.problems` |
| `read_page_format` | see | none | `{format, guide, home, capabilities}`: the guide to the format; the home's `location` and `energy` (whether each is on), `places` (`{id, name, type, parent?, plan?}`, `plan` on one whose floor plan is drawn), `devices` (at most 200, as `read_rule_format`'s) with `devices_total`, `routines` and `scenes` (`{id, name}`, no drafts); per capability in the home its `values` |
| `draft_page` | control | `document`, `why` | `{type: "page", id, name, draft, document}`: the stored draft; or, when the check fails, a tool error with `error.problems` |
| `list_drafts` | control | none | `drafts`: `{type, id, name, why, made, changed, broken, protected, problems?}` of this connection, oldest first, a page without `protected` and with its `document`; `limit`, and `pages_limit` for the pages |
| `change_draft` | control | `type`, `id`, `document`, `why?` | as `draft_automation`, or `draft_page` |
| `withdraw_draft` | control | `type`, `id` | `{type, id, withdrawn}` |

- **Which devices.** Every tool sees only what the person may see: other
  devices are not listed, and asking for one by id answers that there is no
  such device. Places and the documents of rules, routines and scenes are
  readable by every person, as in the API. The activity log lists the entries
  of the devices the person may see, as in the API; an administrator's
  connection reads every entry, but a calendar's at the levels below.
- **Calendars by level.** A calendar is a device for an assistant exactly
  when the connection's person sees it at `busy` or above and, for a
  personal calendar, its owner turned `ai` on; otherwise it does not exist
  on any tool (`list_devices`, `describe_device`, `read_history`,
  `read_activity`, `read_traces`, `read_calendar`, `send_command`),
  administrators' connections included, and `read_presence` gives the
  holiday without an event from it. What the tools give of a calendar's
  events (values, activity, traces, `read_calendar`) is at the person's
  level ([API](api.md#owners-levels-and-rights)).
- **Energy off.** The Energy device of a home with energy off
  ([API](api.md#energy-is-a-switch)) is not listed (`list_devices`), and a
  tool that names it (`describe_device`, `read_history`, `send_command`)
  answers the error `energy_off`, as every energy request there does.
- **`part`** may be left out when the device has one part.
- **`read_history`** chooses the resolution from the range when it is not
  given: raw readings up to 6 hours, 5-minute statistics up to 3 days, hourly
  beyond. 5-minute statistics asked further back than they are kept (10
  days) are the hourly rows there, from `hourly_before` on 5-minute rows
  ([API](api.md#history-and-statistics)). The readings, the changes and
  the statistics hold what is not written yet as the API's do: the
  readings and changes that wait for the next batch, each once, and the
  periods that ended and wait for it and the one that runs, each in place
  of a stored row of its period. A state (on or off, an option) has its changes only, over at most
  14 days. More than 300 points are thinned evenly (`thinned: true`); the
  statistics are worked out from every point read: `count` is the points
  read, of either length, and the mean of a measurement weighs each point
  by the time it covers, an hourly one as twelve 5-minute ones.
- **`send_command`** goes through the core's one command path, with the
  connection's rights, and checks the arguments against the catalogue there.
  It answers when the device has confirmed or the command has failed, or
  after 10 seconds with the operation still running; its outcome is in the
  activity log.
- **`run_automation`** runs as when a person runs a routine from the app; the
  person needs to control something, as in the API. A draft runs only dry.
- **`read_rule_format`** lists the people of the home as `GET /people`
  answers the connection's person: everyone for an administrator's
  connection, otherwise the person and those who share their presence with
  the household.
- **`read_list`** reads the list named by its id, else the home's default
  list of the kind (when the person may not see it, the first of that kind
  they may): "What's on the shopping list?" needs no id. Its text names the
  list first ("Shopping [d_…], the home's main shopping list: 3 to do."),
  then each item as people see it, a shopping list's in the order of its
  sections, with its quantity, its section's name, its due time in the
  home's time zone, who it is for, whether it repeats and is important, and
  the other lists. The tool's description asks the assistant to name the
  list in every answer; items are added and ticked off with `send_command`
  (`list`'s `add`, `mark_done`, `reopen`, `remove`), whose answer names the
  list too.
- **`read_calendar`** gives the time items of `/calendar/items` for the
  connection's person, at their level, over at most 92 days and at most
  200 items (`more` when the range held more). Its text names each item's
  calendar and time in the home's time zone, and its title where the
  person sees one.
- **`add_event`** is `add_event` of the calendar's capability through the
  core's one command path, with the person's rights and the checks of the
  API: a calendar the person may add to, at `full`; a synced calendar only
  once its account allows saving (`account_write_needed`). It sends no
  `copy_of`, `unique` or `event`. The event gets the person's default
  reminder (`settings.reminder` of their calendar view), as one they add
  in the Calendar tab does. At most 20 events an hour from one
  connection (`limit_reached`), beside the rules' own cap.
- **`read_presence`** reads who is home as the person sees it on the home
  screen; a person who hides from the household is counted, not named, and
  a visitor's connection sees only its person. An assistant never sets
  presence: no tool does.

**Errors of a tool** come back as its result with `isError: true`: the text
says what went wrong, and `structuredContent.error` has a `code`, a `message`
and, for an argument, `field` as a JSON Pointer. The codes are the API's, and
three of the MCP server's own: `confirmation_needed` (the client cannot ask
the person), `not_confirmed` (the person said no, or did not answer) and
`confirmation_expired` (a `requestState` that is unknown, used, older than 5
minutes or for another call). A document that fails the check is `invalid`
with `error.problems`, each `{at, code, message}` as the API's `Problems`. An
unknown tool is a JSON-RPC error `-32602`.

## Drafts

An assistant drafts rules, routines and scenes for the person, and the person
decides in HomeSM's rule editor. It also drafts [pages](#drafts-of-pages) of
the person's home screen, which they look at and add, or delete. HomeSM runs no AI service of its own for it:
the drafting is done by whatever assistant the person already uses.

- **The format.** `read_rule_format` answers a short, exact guide to the
  [rule documents](rules.md) (the documents, targets, triggers, steps,
  expressions, types and units, an example) and the home's own names and
  capabilities, so an assistant can write a document that passes. It is a
  tool, not an MCP resource: an assistant calls tools by itself when it needs
  them, while clients offer resources to the person to attach, and the answer
  holds names that change. A connection that only reads may call it too:
  `read_automation` answers documents in the same format.
- **Who may draft.** A connection that may control, of a person who may change
  automations (`configure` for the home, as the API's save needs), read at
  every call. Otherwise the drafting tools answer `forbidden`.
- **The check** is the editor's save-time check: shape, ids, types and units,
  commands, limits, and a rule's or routine's conversations, which the person
  it is drafted for must be a member of (`not_member`, [rules](rules.md#chat)).
  Calendars are read as that person reads them, when it is checked and when
  it runs ([rules, "Levels"](rules.md#calendars-in-rules)).
  A document that fails is not stored, and the answer lists
  every problem with its place in the document (`/then/0/args/level`), its
  message and what its code means in plain words, so the assistant corrects it
  and calls again. A rule's `enabled` may be left out.
- **A document that passes is stored as a draft**: as an ordinary document of
  `home.db`, a rule switched off whatever it said, with a record in the table
  `automation_draft` of the connection, its name, the person, the line on why
  (one line, at most 200 characters) and when it was drafted and changed. The
  API's `AutomationEntry` carries it as `state.draft`; the record of changes
  has `rule.drafted`, `rule.draft_changed` and `rule.withdrawn` (`routine.…`,
  `scene.…`) by the person.
- **Its id** is the assistant's, and must be new: neither a document of the
  same type with that id, nor one that another document names (a person's rule
  that runs a routine that was removed), so a draft never brings a person's
  document to life.
- **A draft does nothing.** A rule stays off: an assistant can never switch a
  draft on, and `change_draft` keeps it off. A routine or a scene runs only dry
  (`run_automation`, and the API's `/run`, answer `conflict` otherwise). No
  document but another draft may use a draft: a person's rule that runs a
  drafted routine is refused at that place (`unknown_id`), until the routine
  is approved.
- **A person decides.** The Automations page lists drafts first, with who
  drafted them, for whom and why. A draft opens in the rule editor, where the
  person changes it, tries it with a dry run, approves it (a rule switched on)
  or deletes it. Saving it in the editor (the API's `PUT`) approves it: the
  record goes, and it is the person's document from then on, which the
  assistant can no longer change or withdraw. Approving it by only switching
  it on keeps who last saved it: the person it was drafted for. Until it is
  approved, a draft that uses chat is not among the automations a
  conversation's "Who reads this" lists.
- **Changing and withdrawing.** `change_draft` replaces one of the
  connection's own drafts with a document of the same type and id, checked
  the same way; `withdraw_draft` deletes one. A draft another draft uses is
  withdrawn after that one. Ending the connection leaves its drafts for the
  person to approve or delete.
- Commands to locks, alarms, garage doors and gates in a draft are sent only
  once a person has approved it; its state is marked `protected` meanwhile, as
  any document's.

### Drafts of pages

"Make me a page for the garden": an assistant drafts a page of the
[home screen](api.md#the-home-screen), and the person adds it to their own or
deletes it.

- **The format.** `read_page_format` answers a short, exact guide to the
  document and the home's own names: its places, devices, routines and
  scenes, and each capability's values. The document is a page's cards, as a
  layer of the home screen holds them (`ScreenCard`), without their ids, in an
  envelope of its own: `{format: 1, type: "page", id, name, icon?, cards}`
  (the API's `DraftedPage`). Nothing else of the home screen can be drafted.
- **Who may draft.** A connection that may control, of anyone: each person
  arranges their own home screen ([API](api.md#the-home-screen)), and a page
  is drafted for the connection's person and for nobody else.
- **The check** holds the cards to what a layer holds, and then to the home,
  which the API leaves to the browser: every device and its part, every place,
  routine and scene is there and the person's to see; a routine or a scene is
  no draft; a part has the capability and the value a card shows, and a card
  of a type gets a device of its kind (a player, a thermostat, a list, a
  camera that takes pictures and that the person may look through); a graph's
  values are of one quantity, a gauge's is a number; a floor's plan is drawn;
  energy is on, and the home's location set, where a card needs it. A document
  that fails is not stored, and the answer lists the problems of every card
  with their places (`/cards/2/options/value`).
- **Left to the person:** a web page, a picture, a conversation of chat, a
  card someone made, an agenda's set of calendars, a condition on who is
  looking, and a tap that opens another page. An address could carry what the
  assistant read of the home to its server the moment the page is looked at;
  the others name what no tool tells an assistant.
- **A page that passes is stored as a draft**, in the table `page_draft`, with
  the connection, its name, the line on why, and when it was drafted and
  changed. Its id is the assistant's, and new among the pages that wait for
  the person. Nothing of the home has changed by it, so the record of changes
  has an entry only once the person adds the page, as for every change of
  their home screen.
- **The person decides.** Their home screen says that a page waits, who
  drafted it and why, in the app and in any browser of theirs but a wall
  panel. They look at it with its live cards, and it follows a change the
  assistant makes meanwhile. **Add** puts it on their own layer of the home
  screen, as a page they made, and the draft is gone; **Delete** deletes it.
  Cards on a page that is looked at work as any card does: what the person
  taps is the person's command, and a lock asks first.
- **Changing and withdrawing** is as for rules, while the page waits. Once it
  is added it is the person's: an assistant can neither read nor change a page
  of the home screen. Ending the connection leaves its drafts for the person;
  they go with the person, and with their home.

## Confirmations

A command to a part of a protected kind (a lock, an alarm, a garage door, a
gate; [capabilities](capabilities.md#kinds)), and running a routine or scene
that commands one, needs the person's confirmation, asked through MCP
elicitation. The person's rights are checked first: a command the person may
not send is refused without asking.

- **2026-07-28:** when the request's `clientCapabilities` include
  `elicitation` in form mode, `tools/call` answers
  `resultType: "input_required"` with one input request, `confirm`: an
  `elicitation/create` form with one boolean, `confirm`, and a message that
  names the command, the part and its place, and the connection. Its
  `requestState` is a random id the core keeps for 5 minutes, bound to the
  connection, the tool and its arguments, and used once. The client asks the
  person and repeats the call with `inputResponses` and the same
  `requestState`.
- **2025 sessions:** when the client declared `elicitation` at
  `initialize`, the answer to `tools/call` is a stream: the core sends
  `elicitation/create` on it, the client posts the person's answer, and the
  result follows on the same stream. The core waits at most 5 minutes, and
  stops waiting when the stream closes. While it waits it sends a comment
  line (`: waiting`) on the stream every 25 seconds, which a client passes
  over as server-sent events say: the stream is never silent for long, so
  nothing between the home and the client takes it for dead (the edge in
  front of the connector gateway waits 120 seconds between two pieces).
- **Only an answer of `accept` with `confirm: true`** sends the command;
  `decline`, `cancel`, `false` or no answer send nothing, and the tool says
  so.
- **A client without elicitation** gets a tool error that says the command
  needs the person's confirmation, which this client cannot ask for; the
  person can use the app.
- `dry` runs need no confirmation: they send nothing.

Whether a client shows the question to the person, rather than answering it
itself, is the client's part; Claude Code asks in an interactive session.

## Causes

A command from an AI assistant carries the cause of the person whose
connection sent it, with the connection as its `parent`:
`{"by": "person", "id": "u_amy", "parent": "t_…"}` (`common.schema.json`).
Rights, rules that react to what a person did, and the loop protection of
rules read it as the person's. The command's entry in the activity log adds
the connection's name to its data (`assistant`), and the UI shows it as "by
the AI assistant “Claude on the laptop” for Amy". The change that follows
carries the same cause. A routine or scene the assistant runs is recorded as
that routine's run, as when a person runs it from the app.

## Errors of the transport

| HTTP | JSON-RPC `code` | When |
|---|---|---|
| 400 | `-32700` | the body is not JSON |
| 400 | `-32600` | not one JSON-RPC message (batches are refused); a 2025 request without its session; an answer to nothing the core asked |
| 400 | `-32602` | a 2026-07-28 request without `protocolVersion` or `clientCapabilities` in `_meta` |
| 400 | `-32020` | `MCP-Protocol-Version`, `Mcp-Method` or `Mcp-Name` missing or different from the body |
| 400 | `-32022` | a revision the server does not speak; `data.supported` lists those it does |
| 400 | `400` | the body broke off; the connection is closed after the answer |
| 401 | `401` | no token, or not a connection for an AI assistant, or one that ended; with `WWW-Authenticate: Bearer realm="HomeSM"` at home, and from away with `WWW-Authenticate: Bearer resource_metadata="…"` ([From anywhere](#from-anywhere)) |
| 403 | `403` | from away while assistants are not let in from there; from the home's network with another `Origin`; the person is outside their hours (`data.code` `outside_hours`, with `data.opens` when they apply next) or may use the home only from its network (`data.code` `home_network_only`) |
| 404 | `-32601` | a 2026-07-28 method the server does not offer (in a 2025 session the error comes with 200) |
| 404 | `404` | a 2025 session that ended: the client starts a new one |
| 405 | | `GET`; `DELETE` without a session |
| 408 | `408` | the body stopped arriving: nothing of it came for 30 s ([API](api.md#conventions)); the connection is closed after the answer |
| 413 | `413` | the body is larger than 64 KiB, and only then |
| 429 | `429` | too many requests; `Retry-After` says when to try again |

On the home's network, `/.well-known/oauth-protected-resource`,
`/.well-known/oauth-authorization-server` and the addresses under `/oauth/`
answer 404: sign-in is by the connection's token. From away they answer as
[From anywhere](#from-anywhere) says.

## From anywhere

Claude and other assistants that run in the cloud reach this server at the
home's public address, `https://<name>.myhome-sm.com/mcp/v1`, which a
home has once it is linked to HomeSM Remote Link
([Remote Link](../remote-access/remote-link.md)), which passes the traffic and
cannot read it. The tools, rights, confirmations,
drafts, causes and limits are the ones above; what differs is how a
connection is made: with OAuth 2.1, as MCP's authorization specification
asks (revision 2026-07-28), the home being the resource server and its own
authorization server. The person signs in on the home's own page, and no
server but the home takes part in it or learns of it.

### When the home answers from away

- **A setting, off until it is turned on.** An administrator turns
  **Let assistants connect from anywhere** on under Settings › AI assistants
  (`PATCH /api/v1/assistants`). Linking the home to Remote Link does not turn
  it on, and when the home is linked no more (it left its account, or the account
  no longer knows it) it is turned off, because the address is gone; an
  administrator who lets assistants in another way (a forwarded port, a
  proxy of their own) turns it on again. It is a setting and never a
  licence check: nothing here asks about a licence
  ([A23](../architecture.md#the-main-decisions)). While it is off, a
  request from away is refused at `/mcp/v1` with 403, and every address
  below answers 404.
- **Away** is every request that is not from this machine or the home's
  network, as ["The endpoint"](#the-endpoint) lists them, and every request
  that arrived through the relay: that one is away by how it arrived
  ([API, "Hours and the home network"](api.md#hours-and-the-home-network)),
  whatever address the relay names for its visitor, which on a developer's
  PC and in a test is a private one. The address the relay named is what
  such a request is counted under for the [limits](#limits). A request
  through a tunnel module's door is judged by the address the module named,
  and counted under it: near when it is of the tunnel's own network, as
  the same address on the home's listener is; away when it is public. OAuth
  is not offered through a door: there every address below answers 404, and
  a request from away is refused at `/mcp/v1` with 403 whether assistants
  may connect from away or not.
- **Not while only paired apps are let in.** With **Through Remote Link:
  paired apps only** on ([API](api.md#remote-link)), every connection through
  the relay that is not a paired app's link gets one page with 403, whatever
  it asks for. An assistant cannot reach the home through Remote Link then,
  with a connection made earlier or with a new one.
- **At home nothing changes.** Connections are made in Settings, and every
  address below answers 404 there.
- **Only connections made with OAuth** are answered from away. A request
  without a token, and one with the token of a connection made in Settings,
  is refused there with 401 and the challenge
  [below](#what-the-home-serves): a token pasted into a client stays for
  the home's network.
- **A person whose rights are limited to the home's network** cannot sign in
  on the page from away, and a connection of theirs is refused with 403
  (`home_network_only`).
- **`Origin` is not asked about from away.** Every such request carries an
  access token, which a web page does not have, and Anthropic's
  documentation names a strict check of `Origin` as a reason why Claude's
  requests are refused.
- **A caller's user agent is not asked about** at `/mcp/v1`, the two
  metadata addresses, `/oauth/token`, `/oauth/register` and `/oauth/revoke`:
  an assistant's own servers call them, and Claude's name themselves
  `Claude-User`, a name that lists of crawlers carry. The page a browser
  opens, `/oauth/authorize`, answers 403 to a caller whose user agent names
  a crawler of the list `contracts/crawlers.txt`, which every build holds (a
  build without it fails).

### What the home serves

The home's address is `https://` and the host the request named; `http://`
only when that host is this machine itself (`127.0.0.1`, `localhost`), which
is how tests reach it. It is the `issuer`, and with `/mcp/v1` the resource.

| Address | Answer |
|---|---|
| `/mcp/v1` without a valid token | `401` with `WWW-Authenticate: Bearer resource_metadata="<home>/.well-known/oauth-protected-resource/mcp/v1"`, and `error="invalid_token"` when a token came. No `scope` is named: the person chooses the level on the page. For a token that was made for the connector gateway's address, the `resource_metadata` is the gateway's ([Through the connector gateway](#through-the-connector-gateway)) |
| `GET /.well-known/oauth-protected-resource/mcp/v1`, and the same without `/mcp/v1` | RFC 9728: `resource`, `authorization_servers` (the home's address, the one entry), `scopes_supported` (`see`, `control`), `bearer_methods_supported` (`header`), `resource_name` |
| `GET /.well-known/oauth-authorization-server` | RFC 8414: `issuer`; `authorization_endpoint`, `token_endpoint`, `registration_endpoint`, `revocation_endpoint` (the four addresses below); `response_types_supported` (`code`), `response_modes_supported` (`query`), `grant_types_supported` (`authorization_code`, `refresh_token`), `token_endpoint_auth_methods_supported` and `revocation_endpoint_auth_methods_supported` (`none`), `code_challenge_methods_supported` (`S256`), `scopes_supported`, `client_id_metadata_document_supported: true`, `authorization_response_iss_parameter_supported: true`. With a path behind it the address answers 404: the issuer has none |
| `GET /oauth/authorize` | [the page that asks](#the-page-that-asks) |
| `POST /oauth/token` | [codes and refresh tokens exchanged for tokens](#codes-and-tokens) |
| `POST /oauth/register` | [a client registered](#who-the-client-is) (RFC 7591) |
| `POST /oauth/revoke` | RFC 7009: the connection of the access or refresh token in `token` ends; `200` whether it was one or not |

### Who the client is

A client names itself in one of two ways. The home takes both, and never a
client secret: every client is a public client (`token_endpoint_auth_method`
`none`), held to PKCE.

- **A Client ID Metadata Document**
  (draft-ietf-oauth-client-id-metadata-document): the `client_id` is an
  `https` address with a path, on a host with a name, without a user name, a
  fragment or a `.` or `..` in its path. The home fetches it when the page
  of a signed-in person asks, and at no other time: one `GET` with
  `Accept: application/json`, no redirect followed, only to public addresses
  (every address the name has must be one), the certificate checked against
  the machine's root certificates, 5 seconds, at most 5 KiB; at most 6 a
  minute for one person, and 4 at one time for the home, beyond which the
  page's question answers `limit_reached` (429, with `retry_after_s`), or,
  for the 4 at one time, the last good copy serves where one is kept. The
  document is
  a JSON object whose `client_id` is that address exactly, with a
  `client_name` and `redirect_uris`, without a `client_secret`, and with
  `token_endpoint_auth_method` `none` or left out. A copy is kept for as
  long as its `Cache-Control: max-age` says, at least 5 minutes and at most
  a day; when the document cannot be fetched again, the last good copy
  serves until it is 30 days old, so that a host that refuses the home for
  a while ends no sign-in.
- **Dynamic Client Registration** (RFC 7591): `POST /oauth/register` with
  `redirect_uris` (1 to 10) and, optionally, `client_name` and `client_uri`;
  other fields are passed over. The answer (`201`) gives a `client_id`
  (`oc_…`), no secret, and what the home made of the request:
  `token_endpoint_auth_method` `none`, `grant_types` `authorization_code`
  and `refresh_token`, `response_types` `code`. A request that cannot be
  taken answers `400` with `invalid_redirect_uri` or
  `invalid_client_metadata`, and one whose body stopped arriving `400`
  with `invalid_request` ([Codes and tokens](#codes-and-tokens)). The home
  keeps at most 50 registered clients.
  One that no signed-in person's page asked about for 30 days is forgotten.
  When a new one would pass the limit, one goes: first one that no
  signed-in person's page ever asked about, the oldest of them; then the
  one a page asked about longest ago; never one that has a connection.
  Anyone on the internet can register, so registrations by strangers
  displace each other and not the clients people use. When every one of the
  50 has a connection, a registration answers `503` with
  `temporarily_unavailable`. A connection outlives its client's
  registration.
- **Redirect addresses** are `https`, or `http` to the client's own machine
  (`localhost`, `127.0.0.1`, `[::1]`), without a fragment. An authorization
  request's `redirect_uri` must be one of the client's exactly; for the
  client's own machine the port may differ (RFC 8252, 7.3), with `localhost`
  as well.
- **A client's name** is what it says of itself, at most 60 characters. The
  page shows beside it the host that vouches for it: the host of its
  document, or, for a registered client, of its redirect address. A
  document's name is its host's word. A registered client's name is nobody's
  but its own: the page puts the host into its heading beside the name and
  says that the assistant gave itself the name and the home cannot check
  it.

### What Claude's connector does today

As Anthropic's documentation for connectors says (read on 13 November 2026;
the two client documents were fetched that day), and what the home does
with it:

| | Claude on the web, in the desktop app, on the phone and in Cowork | Claude Code |
|---|---|---|
| Where its requests come from | Anthropic's servers, `160.79.104.0/21`, over IPv4 only, to a name whose every address is public; developers' logs show the user agent `Claude-User` | the person's own computer |
| How it names itself | with the client document `https://claude.ai/oauth/mcp-oauth-client-metadata` (`client_name` "Claude", `token_endpoint_auth_method` `none`), which it chooses when the server's metadata has `client_id_metadata_document_supported: true` and `none` among `token_endpoint_auth_methods_supported`, as the home's has; when the person chooses **Register automatically** instead, by Dynamic Client Registration, a new client at each new connection | with the client document `https://claude.ai/oauth/claude-code-client-metadata` (`client_name` "Claude Code") |
| Redirect address | `https://claude.ai/api/mcp/auth_callback` | `http://localhost:<port>/callback`, on a port chosen anew each time; its document names `http://localhost/callback` and `http://127.0.0.1/callback` |
| What it sends | `code_challenge_method=S256` always; `resource`, the MCP address with its path, lower-case scheme and host, no trailing slash, at the page and at the token endpoint; as `scope` what the 401 names, else `scopes_supported` of the resource metadata | the same |
| Tokens | requests as `application/x-www-form-urlencoded`, without a client secret; a refresh on a 401 and up to five minutes before the expiry; a refresh token that no longer serves must answer `invalid_grant`, and a new one comes in the answer that ends the old | the same |
| What it needs | status `401` with `resource_metadata`; `resource` equal to the address the person pasted; the first entry of `authorization_servers`; the metadata, a registration and a token within 10 seconds, a refresh within 30 | the same, and a redirect address matched whatever its port |

A person adds the home in Claude under **Customize › Connectors › Add ›
Add custom connector**, with the address of `/mcp/v1` as Settings › AI
assistants shows it, and **Use Claude's published identity**.

### The page that asks

`GET /oauth/authorize` with the request's parameters (`response_type=code`,
`client_id`, `redirect_uri`, `code_challenge`, `code_challenge_method=S256`,
`resource` and, optionally, `scope` and `state`) answers the web UI's page,
to anyone, and reads and keeps nothing of the request: the home asks nothing
of the internet and remembers nothing until a person has signed in. The
page then:

1. signs the person in as at home, their second step included; a browser
   that is signed in already goes on;
2. gives the request to the core (`POST /api/v1/assistants/authorize`,
   [API](api.md#ai-assistants)), which checks it and reads who the client
   is;
3. shows the client's name with the host that vouches for it, where the
   browser goes afterwards, a warning when that is a program on the
   person's own computer, the lines on protected kinds and on what the
   assistant's provider receives, and two buttons: **View only** (`see`) and
   **View and control** (`control`; for a person who may control something,
   when the request's `scope` does not leave it out). Nothing is chosen in
   advance. **Cancel** answers the client `access_denied`;
4. sends the browser to the client's redirect address with `code`, the
   request's `state`, and `iss`, the home's address (RFC 9207); **Cancel**
   goes there as `error`, `error_description`, `state` and `iss`. A request
   made through the connector gateway is answered without `iss`
   ([Through the connector gateway](#through-the-connector-gateway)).

- **A request whose client or redirect address is wrong is never sent on:**
  the page says so and stays.
- **Other faults** are OAuth's errors: `unsupported_response_type`;
  `invalid_request` (no `code_challenge`, another method than `S256`, a
  parameter too long); `invalid_scope`; `invalid_target` (a `resource` that
  is neither this home's MCP address nor, for a home that has a name at
  Remote Link, the connector gateway's). For a client known by its own document
  they go to its redirect address at once, as `error`, `error_description`,
  `state` and `iss`. For a client that registered itself the page says what
  is wrong and stays (`invalid`, with the parameter as `field`): anyone can
  register a client with any redirect address, and a link to this page must
  send nobody on to a stranger's site without a click.
- **`scope`** is `see`, `control`, both, or left out, which is both. Values
  the home does not know are passed over; a `scope` of such values alone is
  `invalid_scope`. What is granted is the person's choice: `see`, or
  `see control`. A connection's level is changed by withdrawing it and
  connecting again.
- **`resource`** may be left out and is then the home's MCP address; an
  upper-case scheme or host and a named default port are read as the same
  address.
- **The page is a page of the home**: the same headers for crawlers and
  frames, no referrer to the client's site, and nothing loaded from
  elsewhere. A home whose web UI is not installed answers `503`.

### Codes and tokens

- **A code** lives 60 seconds and is used once: by the client it was made
  for, with the verifier of its challenge, with its `redirect_uri` when the
  request names one, and with its `resource` when the request names one. A
  code that comes a second time ends the connection made with it, also when
  it comes while the first request is still being answered.
- **`POST /oauth/token`** takes `application/x-www-form-urlencoded`:
  `grant_type=authorization_code` with `code`, `client_id` and
  `code_verifier`; or `grant_type=refresh_token` with `refresh_token` (and
  `client_id`, which must be the connection's when it is named; a `scope`
  no wider than what was granted). It answers `access_token`, `token_type`
  `Bearer`, `expires_in` (3600), `refresh_token` and `scope`, with
  `Cache-Control: no-store`; or, with status 400, OAuth's errors as JSON
  (`error`, `error_description`): `invalid_request`, `invalid_grant`,
  `invalid_client`, `unsupported_grant_type`, `invalid_scope`,
  `invalid_target`. A refresh whose new tokens the home could not keep
  answers `503` with `temporarily_unavailable` and changes nothing: the
  client tries again with the refresh token it has. A body of the token,
  revocation or registration address that stopped arriving (nothing of it
  for 30 s) answers as their RFCs answer a request that cannot be taken
  (RFC 6749 §5.2, RFC 7009 §2.2.1, RFC 7591 §3.2.2): `400` with
  `invalid_request`, its `error_description` saying that the request's
  body stopped arriving; the connection is closed after the answer.
- **An access token** lives an hour. A connection has one at a time: a
  refresh ends the one before it.
- **A refresh token** lives 30 days from its last use and is replaced at
  every use. One that was replaced and comes again ends the connection
  (`invalid_grant`): the home cannot tell a thief from the client. For 10
  seconds after it was replaced it answers the same new tokens again
  instead, kept in memory for those seconds only: the same request sent
  twice at once, or an answer lost on the way and asked for again at once,
  is no theft. Whoever holds a copy of a refresh token and presents it in
  those seconds receives the tokens too and ends nothing, so each renewal
  that was answered twice is an entry of the activity log ("renewed its
  connection twice within 10 seconds"), where the person sees it.
- **What is kept.** A connection is a token of kind `ai_assistant` whose
  secrets are kept as SHA-256 hashes: of its access token, of its refresh
  token, and of the part that every refresh token of the connection
  carries, by which a replaced one is known for what it is. It counts among
  its person's 10 connections, is listed under **Settings › AI assistants**
  as "<client>, from anywhere", and is withdrawn there
  (`DELETE /api/v1/assistants/{id}`), with `DELETE /tokens/{id}`, or by the
  client at `/oauth/revoke`. Making and withdrawing one is in the activity
  log.
- **The home's name in front.** Each code and token starts with the home's
  name at Remote Link and a dot (`k7f2q9.`), which is how the connector
  gateway finds the home. The name is the one Remote Link holds while
  the home is connected (its state is `connected` or `grace`,
  [API](api.md#remote-link)); a home that has no name then makes them
  without. An access token and a refresh token made for the connector
  gateway's address carry `g.` after the name (`k7f2q9.g.`). Codes and
  tokens are to be passed on as they are and never read; only the home
  that made one reads how it is written.
- **For this home only.** Codes and tokens are made for this home's MCP
  server and kept by this home alone, so a token of any other server is
  never valid here.

### Through the connector gateway

A listing in an assistant's directory has one address for every home. For
HomeSM Remote Link that is `https://mcp.home-sm.com/mcp/v1`, the connector
gateway. HomeSM is in no directory, so nobody uses it. Its metadata names the
gateway as resource and authorization server; its `/authorize` asks which
home and sends the browser on to that home's `/oauth/authorize` with the
client's parameters; the home sends the code to the client's redirect address
with its name in front; the gateway's `/token`, `/revoke` and every MCP
request go to the home named at the start of the code or token, to its
`/oauth/token`, `/oauth/revoke` and `/mcp/v1`, unchanged, and the answer
comes back unchanged. The gateway stores and logs no token, no request and no
answer.

A request the gateway passes on arrives at the home like any other from
away: through the relay, with the home's own name as its host, and nothing
in it says that the gateway sent it. What the home does differently follows
from the `resource` a connection was asked for:

- **The gateway's address** is `https://mcp.home-sm.com`, or the one the
  home was started with (`--gateway`, `HOMESM_GATEWAY`;
  [running](../running.md#options-of-the-core)): `https://` and a host,
  without a path. The listing's address, which a client names as
  `resource`, is that address and `/mcp/v1`.
- **Two resources.** A home that has a name at Remote Link takes two values
  of `resource` at the page that asks and at `/oauth/token`: its own MCP
  address, and the listing's address, read like its own (an upper-case
  scheme or host and a named default port are the same address). A home
  without a name takes its own alone: the gateway finds a home by its
  name. A code and a connection keep the resource they were made for, and
  `/oauth/token` refuses a request that names the other (`invalid_target`).
- **`g.` after the name.** The access tokens and refresh tokens of a
  connection made for the listing's address are written `<name>.g.` and
  the rest. By it the home knows which address a client called with a
  token it no longer keeps anything of.
- **No `iss`.** What the page sends to the client's redirect address (the
  code, a fault, **Cancel**) carries no `iss` when the request's `resource`
  is the listing's address. The client compares an `iss` with the issuer
  of the metadata it read, which is the gateway's, and that metadata does
  not say that `iss` is sent (RFC 9207).
- **The gateway's challenge.** When `/mcp/v1` answers 401 to a token
  written `<name>.g.`, the `resource_metadata` of its `WWW-Authenticate` is
  the gateway's,
  `https://mcp.home-sm.com/.well-known/oauth-protected-resource/mcp/v1`:
  the home's own metadata describes another resource than the one the
  client called, and a client that read it would find that it does not
  match. A request without a token never reaches a home through the
  gateway, which answers it itself.
- **At `/mcp/v1`** a home serves a connection made for either resource,
  whichever way the request came: it cannot tell the two ways apart.
- **Who the client is.** Through the gateway a client names itself with a
  Client ID Metadata Document, which passes through like every other
  parameter and which the home fetches. The gateway registers no client.
  No directory's own client id is built into a home: HomeSM is listed in
  no directory.

- **Tools for a directory.** Every tool in `tools.json` already carries a
  title and the hints `readOnlyHint` and `destructiveHint`, as a directory
  listing asks.
- **Confirmations** are asked through elicitation where the client offers
  it, as at home; where it does not, a command to a protected kind answers
  `confirmation_needed` and the person uses the app.

## In a demo

In front of a demo stands [a door](api.md#the-door), which an AI assistant
cannot pass: without a browser's pass `/mcp/v1` is answered `403` with the
code `demo_door`. What follows holds for a request with a pass, and for a
demo without a door (`--demo-open`).

A core started with `--demo` ([API](api.md#a-demo)) answers the MCP server
without a token: every request is the same guest, the demo home's first
resident. `tools/list` offers every tool, as for a connection that reads and
controls. A tool whose definition marks it as reading (`readOnlyHint`) runs.
Every other tool (`send_command`, `add_event`, `run_automation`,
`draft_automation`, `draft_page`, `change_draft`, `withdraw_draft`) answers a
result with `isError` true and the code `not_in_demo`, before anything is
sent, asked or stored. All visitors are one connection, so its limits are theirs together:
the 120 requests a minute, and the 8 sessions of the 2025 revisions, where a
ninth ends the least recently used one, which may be another visitor's, whose
client then starts a new one. The rule on the caller's address
([The endpoint](#the-endpoint)) stays as it is.

## Limits

| What | Limit |
|---|---|
| A request's body | 64 KiB |
| Requests | 120 a minute for each connection |
| Connections | 10 per person |
| Sessions (2025 revisions) | 8 per connection and 64 in all; one unused for an hour ends, and the least recently used ends when a new one would pass the limit |
| Confirmations waiting | 2026-07-28: 8 per connection and 64 in all, the oldest dropped first; 2025: one per session; each lasts 5 minutes and is used once |
| Answers | 100 devices, 100 automations, 100 activity entries, 20 runs and 300 history points at a time; `read_rule_format` and `read_page_format` name 200 devices each; `read_list` a list's 500 items; `read_calendar` 200 items over at most 92 days, of at most 60 calendars and 20 people |
| Events an assistant adds | 20 an hour for each connection |
| Drafts of rules, routines and scenes | 20 per connection; they count among the home's 1,000 documents |
| Drafts of pages | 10 waiting for a person in a home, whichever connection drafted them; 100 cards on a page |
| A draft's document | 32 KiB; a page's 16 KiB |
| A draft's line on why | 200 characters |
| Calls that draft, change or withdraw | 10 a minute for each connection, within its 120 requests |
| History | raw readings over at most 1 day, 5-minute statistics 14 days, hourly statistics 366 days, changes of a state 14 days; statistics from at most 10,000 readings |
| A command's outcome | waited for at most 10 s |
| Texts from the server | English: the assistant speaks the person's language |
| A code (OAuth) | 60 seconds, used once; 5 waiting for each person and 64 in all, the oldest dropped first |
| An access token | 1 hour; one for each connection |
| A refresh token | 30 days from its last use; replaced at every use; the same answer again for 10 seconds, said in the activity log once for each renewal |
| Registered clients | 50; one not asked about by a signed-in person's page for 30 days is forgotten; when a new one would pass the limit, first one never asked about goes (the oldest), then the one asked about longest ago, never one that has a connection: when every one has, a registration answers 503 |
| A registration | a body of 16 KiB; 10 redirect addresses of 2,000 characters each and 4,000 together; a name of 60 characters; 10 a minute for each address and 30 a minute in all, beyond which it answers 429 with `Retry-After` |
| Client documents | fetched within 5 seconds, 5 KiB, no redirect; 6 a minute for each person and 4 at one time in all; 10 redirect addresses of 4,000 characters together; 20 kept, each for 5 minutes to a day, and for 30 days while it cannot be fetched again; when a new one would pass the limit the one unused longest goes, one without a connection first |
| An authorization request | `client_id`, `redirect_uri`, `resource` and `state` of 2,000 characters each; `code_challenge` of 43 to 128; `scope` of 200 |
| Requests to `/oauth/token` and `/oauth/revoke` | a body of 16 KiB; 60 a minute for each address, beyond which they answer 429 with `Retry-After` |
| Addresses counted | An IPv4 address by itself, an IPv6 address as its network of 64 bits, which is one sender's. 1,024 in a minute, for the token, revocation and registration endpoints together with the people whose client documents are fetched. While 1,024 are counted, a request to the token or revocation endpoint from a further address is answered without being counted (it costs a hash and a lookup, and the secrets have 258 bits), so that a sender with many addresses cannot keep assistants from renewing; a registration from a further address, which would write, answers 429 until the next minute; a person's fetches of client documents are not counted, and the 4 at one time hold |
