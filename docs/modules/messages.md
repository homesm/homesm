# The messages module

The module `messages` ("Messages") takes HomeSM's messages to people outside
the browser: to a Telegram chat, a Slack channel, a Microsoft Teams channel,
an Element (Matrix) room, a mailbox, phones through ntfy or Pushover, or any
address that takes a web request (Discord, Gotify, a service of one's own).
It is a role of the HomeSM executable (`homesm module messages`) and speaks
the [module protocol](../contracts/module-protocol.md). It offers `setup` and
`remove`, and nine set-up flows: `telegram` ("Add a Telegram chat"), `slack`
("Add a Slack channel"), `teams` ("Add a Microsoft Teams channel"), `matrix`
("Add an Element (Matrix) room"), `email` ("Add email"), `webhook` ("Add a
web request"), `web_service` ("Add a web service for rules", [below](#a-web-service-for-rules)),
`ntfy` ("Add an ntfy topic") and `pushover` ("Add Pushover").
Like every module it is off until someone turns it on, under "Add a
device › An account or a service".

Each place messages go to is a **channel**: a device of kind
`message_channel` whose part `main` has the capability
[`messaging`](../contracts/capabilities.md#messages). A rule sends to it with
the command `send`, and a person's notifications go to the channels they
chose ([rules.md, "Then: steps"](../contracts/rules.md#then-steps)). The
module knows nothing of people: which person's notifications go where is
the core's (`/people/{id}/channels`). Every channel reaches a service on the
internet, so a rule that names one is marked as needing the internet
([rules.md, "Where it runs, what it needs"](../contracts/rules.md#where-it-runs-what-it-needs)),
even when the mail server or the web address is at home.

## The services

| Service | Set-up asks for | Buttons | Answers come back | How |
|---|---|---|---|---|
| Telegram | a bot's token from BotFather; then `/start` in the chat | shown | presses and replies | Bot API: `sendMessage`; `getUpdates`, a long poll |
| Slack, as an app | a bot token (`xoxb-`), an app-level token (`xapp-`), the channel | shown | presses | Web API `chat.postMessage`; Socket Mode, a WebSocket |
| Slack, by incoming webhook | the webhook's address | written out | none | one POST |
| Microsoft Teams | the channel's Workflows webhook | written out | none | one POST with an Adaptive Card |
| Element (Matrix) | the homeserver, a bot account's access token, the room | written out, numbered | replies in words | client-server API v3: `send`; `/sync`, a long poll |
| Email | the mail server, TLS or STARTTLS, its port, the login, from and to | written out | none | SMTP submission |
| A web request | the address, POST or GET, text or JSON, a header and a secret header, the longest text | written out | none | one request |
| ntfy | the server (ntfy.sh or one's own), the topic and a reply topic (long random names offered), an access token or a user and password for a protected topic, tags | shown | presses | publishing as JSON; the reply topic's JSON stream, one held request |
| Pushover | an application's API token, the user key, the devices, whether important messages are emergencies | written out | an emergency's acknowledgement | `messages.json`; the emergency's receipt, read on an exact timer |

Every set-up checks what it was given (the token, the login, that the room
can be joined), then sends a first message, "HomeSM will send its messages
here.", so that the person sees it arrive; only then is the channel kept. A
value that does not fit shows the form again with what was wrong; a check
that fails shows an error with the service's own words, and any answer goes
back to the form. A name given goes to the core once, as the device's
`suggested_name`.

**Buttons written out** follow the text in brackets, `[Done]  [Remind me
later]`, and numbered where a reply in words answers (Matrix):
`[1] Done  [2] Remind me later`. **An important message** has its title
marked with ⚠️, the same in every language; Teams colours it, email marks it
`Importance: high`, ntfy gives it its highest priority (5) and the tag
`warning` (the ⚠️ before the title), Pushover its high priority (1) or, where
the channel says so, its emergency priority (2). **A message that matters
little** is silent on Telegram (`disable_notification`), an `m.notice` on
Matrix, `Importance: low` in email, ntfy's low priority (2) and Pushover's
low one (-1).

**A message is answered once.** The first press or matching reply is
reported as the event `answered`; later ones on the same message are not.
Telegram's and Slack's buttons are then taken off the message, Slack's
replaced by who answered; ntfy's notification goes away on the phone that
answered. A notification's answer, from the browser or from
any channel, is the one the rule's wait gets; the core ignores the others.

### Telegram

A person makes a bot with BotFather (`/newbot`) and gives its token; for a
group, they add the bot to the group. The module asks Telegram who the bot
is (`getMe`), then waits up to 10 minutes for `/start` (or `/start@<bot>` in
a group): the first chat to send it becomes the channel. Several chats with
the same bot are several channels; the bot's updates are heard once for all
of them.

- **Messages** go as HTML (the title in bold, the text escaped), without
  link previews, with an inline keyboard: one button per row, its callback
  data `<button>|<reference>` (Telegram allows 64 bytes; a longer reference
  is found from the message instead). A press is acknowledged
  (`answerCallbackQuery`) and the buttons are taken off
  (`editMessageReplyMarkup`). A reply to the message, or a message in the
  chat that is a button's number or label (in any case) while the last
  message with buttons is open and less than 24 hours old, answers too; a
  reply in other words is reported with button 0. Other messages in the
  chat are not answers.
- **Hearing the bot:** `getUpdates` with `timeout=50`, one request held open
  until there is something or 50 s have passed, then the next. Telegram
  gives a bot without a public address no other way: its other way, a
  webhook, needs an address Telegram can reach. It is the module's one long
  poll besides Matrix's, and it is not polling as HomeSM avoids it: nothing
  is asked again while the request is held, and an answer arrives the
  moment it is given. Presses made while the module was stopped are read
  when it starts (Telegram keeps updates for 24 hours); their buttons carry
  their reference, so they are reported as answers; replies in words to
  messages sent before a restart are not matched.
- **Errors:** 401 (the token was revoked) stops hearing for 6 hours and the
  health says to add the channel again; 409 (another program reads the
  bot's updates, or the bot has a webhook) is said in the health and tried
  every minute; 429 waits as `retry_after` says. A message refused (400, 403:
  the bot was removed from the group) fails at once.
- **Commands of one's own:** a message in the chat that is `/` and a word
  of lower-case letters, digits and `_` (`/lights_off`, `/lights_off@home_bot`
  in a group, in any case) is reported as the event `command` with the word,
  what follows it (`args`: the rest of the message after the bot's name,
  its lines kept, at most 1,000 characters) and who sent it; the channel has
  the feature `commands`. `/start` is the set-up's. The core runs the routine
  a person gave that word, and answers `/buy`, `/list` and `/today` itself
  ([below](#commands-of-ones-own)).
- **Bot API server:** `https://api.telegram.org`, or one of the person's own
  (Telegram's `telegram-bot-api`), over HTTPS, or HTTP on this machine only.

### Slack

Two ways, chosen in the first step:

- **A Slack app, with buttons.** The person creates an app for the
  workspace, gives the bot the scope `chat:write`, installs it, turns on
  Socket Mode with an app-level token (`connections:write`) and
  interactivity, and invites the app to the channel. The set-up checks the
  bot token (`auth.test`) and the app-level token (`apps.connections.open`),
  and sends the first message, whose answer gives the channel's id. Messages
  go as blocks: the title as a header (150 characters), the text in sections
  of at most 3,000 characters, and a block of buttons whose values are
  `<button>|<reference>`, with the whole message as plain text beside them.
  **Socket Mode** is a WebSocket the module opens to Slack, so no address of
  the home is needed: the module acknowledges every envelope at once,
  reports a press, and replaces the buttons with who answered
  (`chat.update`). When Slack asks it to (`disconnect`), when the connection
  breaks, or when nothing arrives for 3 minutes and a ping goes unanswered
  for 3 more, it connects anew. One connection serves every channel of the
  workspace. Replies in Slack's threads are not answers: they would need
  the scope to read the channel's messages.
- **An incoming webhook:** send only, the buttons written out.

### Microsoft Teams

Teams takes messages at a **Workflows webhook** (Office 365 connectors, its
older incoming webhooks, are retired): in the channel's menu, Workflows, the
template "Send webhook alerts to a channel" (or a flow with the trigger "When
a Teams webhook request is received"), whose address takes a POST. The module
sends a message with an Adaptive Card 1.4: the title (in the colour
`Attention` when important), the text, the buttons written out. Teams takes
messages of at most 28 KB and four requests a second; an answer of 2xx (202
from Power Automate) counts as taken. **Send only:** a card's button would
send its answer through the workflow to an address HomeSM would have to make
public, which a home at home does not have.

### Element (Matrix)

A bot account on any homeserver (matrix.org, or the person's own), with its
access token (Element: Settings, Help & About, Access Token), invited to the
room. The set-up finds the server's client address (`/.well-known/matrix/client`
names it; matrix.org's is `matrix-client.matrix.org`), checks the token
(`/account/whoami`), joins the room by its address or id (`/join`), reads
whether it is encrypted, and sends the first message.

- **Messages** go as `m.room.message` (`m.text`, or `m.notice` when they
  matter little) with a plain body and the same as HTML, the buttons written
  out and numbered. A **reply** to the message (`m.in_reply_to`) answers: its
  number or a button's label is that button, other words button 0; a
  message in the room that is a number or a label answers the last open
  message with buttons, as on Telegram. The bot's own messages are never
  answers.
- **Hearing the room:** `/sync` with a filter for the channels' rooms,
  their messages and their encryption, held up to 30 s, from the batch the
  last one ended at. The first sync after a start asks for the present only,
  so what was said before is not taken as an answer.
- **Encrypted rooms are refused.** End-to-end encryption needs more than
  its cryptography: keys for every device in the room, sharing them,
  keeping them across restarts, verifying devices. vodozemac, the Matrix
  project's Rust library for Olm and Megolm, adds 235,200 bytes to a
  program for RISC-V by itself (a release build for riscv64 of a small
  program that creates an account and a group session and encrypts and
  decrypts once: 319,416 bytes without it, 554,616 with it; 97 crates in
  its tree), and the client side that uses it, `matrix-sdk-crypto` 0.18.0,
  has 178 crates in its tree (`cargo tree`, 2026-11-07), close to the whole
  program's aim of 200. So the module sends only to rooms without
  encryption: a room that is encrypted is refused at set-up with how to make
  one without it (in Element, encryption is chosen when a room is created
  and cannot be turned off later), and a room encrypted later is noticed in
  the sync: its messages fail with the reason, and the health says to add
  another room.
- **Errors:** 401 (`M_UNKNOWN_TOKEN`) stops hearing for 6 hours and the
  health says so; 429 (`M_LIMIT_EXCEEDED`) waits `retry_after_ms`. The
  account leaving the room, or being put out, is noticed and said.
- **Addresses** are HTTPS, or HTTP on this machine only, because the token
  goes with every request.

### Email

The person's own mail server, as an email program uses it: **SMTP
submission** (RFC 6409) with TLS from the first byte (port 465, RFC 8314) or
STARTTLS (port 587, RFC 3207). Nothing goes unencrypted: a server that
offers no STARTTLS on the port is refused, and port 25 is not offered. The
login is AUTH PLAIN, or LOGIN where the server offers only that; none when
the user name is left empty. Send only.

- **A message** is plain text in UTF-8, in base64: the title (or the text's
  first line) as the subject, as an encoded word (RFC 2047) where it is not
  ASCII; the title, the text and the buttons written out as the body;
  `From: HomeSM <from>`, `To` the addresses, a `Message-ID` at the sender's
  domain, `Auto-Submitted: auto-generated` so that out-of-office replies do
  not answer, and `Importance` and `X-Priority` when it is important or
  matters little. The module names itself in `EHLO` with an address literal
  (`[127.0.0.1]`), which says nothing about the home.
- **Replies** of 4xx are tried again within the deadline, 5xx refused; 535
  (the login) says the user name and password were not accepted.
- **Its own client,** about 300 lines, rather than `lettre`
  ([dependencies](../development/dependencies.md)): a home sends plain
  text to a few addresses, and `lettre` would bring 69 crates in its tree
  for it.

### A web request

For anything with a webhook. **POST** with the message as plain text (the
title on the first line, the text, the buttons written out) or as JSON: the
text in the field named (`text`; `content` for Discord, `message` for
Gotify), and the title in a field of its own when one is named, else before
the text. **GET** with `{title}` and `{text}` in the address, each
percent-encoded; the address must contain `{text}`. A plain header and a
secret header (`Name: value`) go with it; `Host`, `Content-Type`,
`Content-Length`, `Connection` and `Transfer-Encoding` cannot be set. The
text is cut to the longest the address takes (100 to 4,000 characters; 2,000
for Discord). An answer of 2xx counts as taken; 429 and 5xx are tried again;
a redirect is not followed. The address may be HTTP, for a service at home:
then it and the headers travel unencrypted on the home network, which the
form says.

### A web service for rules

Not a channel: a service of the person's own that rules send their own
requests to, with the step `web_request` ([rules](../contracts/rules.md#then-steps)).
The set-up asks for its address (where every request begins:
`https://api.example.com/v1`; HTTP for a service at home, which the form
says then travels unencrypted on the home network) and a secret header
(`Authorization: Bearer …`, as a web request's is read), and keeps both
with the other secrets. Nothing is sent at set-up: a service's own address
may answer nothing useful, and a request is a rule's to make.

- **The device** is of kind `web_service`, with one part, `main`, with
  [`web_request`](../contracts/capabilities.md#the-catalogue): the value
  `last_status` (the status the service last answered) and the command
  `request` (`method`, `path`, `body`, `content_type`, `headers`; result
  `status` and `body`). It takes no message, and a channel takes no request
  (1002).
- **A request** goes to the service's address with `path` after it, without
  a second slash (`/v1/` and `/rooms` make `/v1/rooms`; a path that begins
  with `?` is a query of the address itself). A path that does not begin
  with `/` or `?`, holds a space or `..`, or is longer than 1,000
  characters is refused (1003), so a rule cannot leave the service's
  address. The plain headers come from the rule (up to 8, each `Name:
  value`, the names a web request's may have), the secret header from the
  set-up, last. A redirect is not followed.
- **The answer:** 2xx is `confirmed` with the evidence ("api.example.com
  answered 200 in 0.4 s") and the result `status` and `body` (its first
  1,000 characters, read as UTF-8; at most 64 KiB is read); any other
  status is `failed` with what the service said ("api.example.com answered
  404: no such room", 200 characters at most); no connection, or no answer
  before the deadline, is `failed` with why. A request is sent once and
  never again by itself: it may not be safe to send twice.
- **Pace:** one request at a time for each service, at most 60 a minute;
  one more in a minute fails at once without being sent. At most 20 wait.

### ntfy

ntfy pushes messages to phones and browsers that subscribe to a **topic**
in the ntfy app (Android, iOS, the web app): through ntfy.sh, its public
server, or a server of the person's own. Free on ntfy.sh, without an
account.

- **A topic is read by whoever knows its name.** On ntfy.sh, a topic nobody
  reserved is open: anyone who guesses its name reads its messages and can
  publish to it. So the form offers a long random name for the topic and
  another for the reply topic (`homesm_` and 24 random characters, 120
  random bits), new each time it is drawn; keep them, or names as hard to
  guess: a short name such as `home` is read by anyone who tries it. The
  names are shown only in the set-up form, with a QR code of the
  topic's address that opens it on the phone, so that the person subscribes
  in the app before going on; then they are kept in `secrets.json` like the
  tokens.
- **A protected topic** (a server with logins, a topic reserved on ntfy.sh)
  takes an access token (`tk_…`) or a user name and password, sent as
  `Authorization` (Bearer or Basic). With a login the server's address must
  be HTTPS, or HTTP on this machine; without one a server at home may be
  HTTP, and its messages then travel unencrypted on the home network.
- **Messages** are published as JSON to the server's root: the topic, the
  text (cut to 4,096 bytes, ntfy's longest message; a longer one would
  become an attachment), the title, the priority (2 when it matters little,
  3, 5 when it is important), the tags given at set-up (up to 5; one that is
  an emoji's short name, such as `house`, shows as the emoji), with `warning`
  first when it is important. An ntfy server keeps a message 12 hours (its
  default), for phones that were away.
- **Buttons** are ntfy's action buttons (up to three). Each is an `http`
  action that the ntfy app sends when it is tapped: a POST to the reply topic
  on the same server, whose body is the message's key and the button's
  number (`<key>|<n>`), with `clear`, so that the notification goes away
  once it is sent. The key is 16 random characters made for each message;
  an answer counts only when it names a message the channel sent and
  remembers, and only once. Who tapped is not told: `by` is `ntfy`.
- **The login never goes in a message**, so the app sends the answer
  without one. On a server with logins, everyone must therefore be allowed to
  write to the reply topic (`ntfy access everyone <reply topic>
  write-only`), and the login must be allowed to read it. The set-up checks
  both: it publishes "HomeSM checks that answers come back here." to the
  reply topic without the login, and reads the topic's latest message with
  it (`poll=1`). Where either fails, the channel is kept with its buttons
  written out, and the last step says what to allow; the channel is then
  added again. Without a login the reply topic is as open as the topic.
  Whoever reads the topic sees the reply topic's name and the keys in its
  messages, and could answer too: the same people who get the messages.
- **Hearing the answers: one held connection.** The module listens to the
  reply topics of all channels on one server with one login with one
  request, `GET /<reply topics>/json` with the login (the topics separated
  by commas). Its answer is ntfy's JSON stream (`application/x-ndjson`,
  chunked): one JSON object a line, `open` first, a `keepalive` every 45 s
  (the server's default), a `message` for each answer. The request is held
  for as long as the stream lasts and nothing is asked again while it does,
  so it is not polling; an answer arrives the moment it is published.
  ntfy's other ways to subscribe are the same held connection in another
  form (server-sent events, a WebSocket) or polling (`poll=1`).
  - A stream that sends nothing for 90 s, twice the keepalive, is taken as
    broken. When it ends or breaks it is opened again after 2 s; while it
    cannot be opened, after 5, 15, 30 and 60 s, then every 5 minutes. A
    stream that was open less than a minute counts as a failure, so a server
    or a proxy that keeps cutting it is asked less and less often. A refused
    login (401, 403) waits 6 hours and the health says so; 429 waits as the
    server asks (`Retry-After`), else as the pauses go.
  - Opened again, it asks for what the reply topics got since the server's
    time on the last line it read (`since=`), so that an answer given while
    the stream was closed is heard; ntfy keeps it 12 hours. The first
    opening after the module starts asks for nothing before it: answers to
    messages sent before a restart are not taken, as their keys are kept in
    memory only.
  - A line is at most 16 KiB. The stream is one of the 30 connections an
    ntfy server lets a visitor keep open by default.
- **Errors:** 401 and 403 (a login refused or missing) and 413 fail at once
  with ntfy's words; 429 (ntfy gives a visitor 60 requests, then one every
  5 s) is tried again after 5 s or as the server asks; 5xx and no connection
  are tried again.

### Pushover

Pushover pushes messages to the Pushover app on the person's phones,
tablets and desktops. The person, with a Pushover account, creates an
application at pushover.net (Your Applications) and gives its API token and
their user key (30 letters and digits each; a group's key works too), and,
if the messages are for some of their devices only, up to 5 devices' names.
The set-up checks them (`users/validate.json`, which also names the user's
devices), then sends the first message. The form asks whether important
messages are emergencies.

- **Messages** go to `messages.json` as JSON: the title (⚠️ when important;
  at most 250 characters), the text with the buttons written out (cut to
  1,024 characters, Pushover's longest), the devices when named, and the
  priority: -1 when it matters little (no sound), 0, and when it is
  important 1 (a sound past quiet hours) or, on a channel whose important
  messages are emergencies, 2.
- **An emergency** (priority 2) is repeated by Pushover every 60 s
  (`retry`; Pushover's least is 30 s) for 30 minutes (`expire`; its most is
  3 hours, and 50 repetitions), until someone acknowledges it in the app.
  Pushover answers it with a receipt.
- **The acknowledgement is the answer, and it is read from the receipt on
  an exact timer.** Pushover's other way to tell, a callback, is a request to
  an address it reaches from the internet, which a home does not have. So
  while an emergency waits, the module reads its receipt
  (`receipts/<receipt>.json`): 5 s after it went (Pushover asks for no more
  than one read in 5 s), 10 and 15 s after that, then every 30 s, until it
  is acknowledged, Pushover says it has expired, or 31 minutes have passed.
  It is the module's one timer that asks a service again, and the exception
  it is: an emergency is read at most 64 times in its 31 minutes, at most 16
  are read at once (the oldest is let go for a new one), and an ordinary
  message is never read. An acknowledgement answers once: with the
  message's button when it has one (`Water under the sink. [Seen]`,
  acknowledged, is answered "Seen"), and as words that are no button
  ("Acknowledged", button 0) when it has none or several, so that an
  emergency with a choice is answered in HomeSM, never by acknowledging it.
  `by` is the device it was acknowledged on.
- **An emergency answered elsewhere** (in HomeSM, on another channel) goes
  on being repeated until it is acknowledged or expires: the module is not
  told of the answer.
- **Errors:** 4xx fails at once with Pushover's words (an invalid token or
  user key, a device that is not the user's); 429 is the account's monthly
  limit reached (10,000 messages a month) and fails at once; 5xx and no
  connection are tried again after 5 s each time, as Pushover asks. The module keeps at most two
  connections to Pushover at a time, for sending and reading receipts
  together, as Pushover asks.

### Commands of one's own

A person gives words of their own to routines, in their chats that take
commands (Telegram's): `/lights_off` in the chat then runs "Lights out" as
that person would run it on its page, by hand, with their rights. The
module knows nothing of people or routines: it reports the word as the
event `command`, and the core does the rest:

- **Given on the person's page** (and on one's own Notifications page),
  under "Commands of your own in your chats": a word (lower-case letters,
  digits and `_`, 1 to 32; not `start`, `help` or `settings`), a routine
  of the chat's home, and the chat, one of the person's channels with the
  feature `commands` ([API](../contracts/api.md#resources),
  `/people/{id}/commands`; the person or an administrator). At most 20 for a
  person; a word is one person's in a chat, and another person giving it
  there is refused. They are kept in `home.db` (`channel_command`) and go
  when the chat's device or the person is removed.
- **When the chat sends one,** the core finds its person and routine and
  runs it with the person as its cause, as by hand (quiet hours leave it as
  it is, Room Lighting takes it as the person's), only while the chat is
  still one of the person's channels, the person may run routines
  (`control` somewhere) and their hours are now. The chat is told "Lights
  out: started.", or why not ("/lights_off did not run: Amy's hours are
  not now."); a word the chat has not been given, and `/help`, list the
  chat's commands. The answer goes as a message of the chat's own, in the
  activity log with the person as its cause, and the run's commands with
  the run as theirs.
- **Who sends it** is whoever is in the chat: a group chat's commands run
  as the person who gave them, whoever types them. Give them in a chat of
  one's own, or to a group whose people may all do what the routine does.
- Telegram's menu of commands (`setMyCommands`) is not set: the words are
  typed, or listed with `/help`.
- **The home's lists, in every such chat:** `/buy` and `/list` are the
  core's own words, which no routine takes. `/buy milk 2 l` adds to the
  home's default shopping list, one item for each line after the word (20
  at most), its quantity read as the add field reads it ("2 kg flour",
  "milk 2 l", "3× eggs"); a text the list has stays as it is and one ticked
  off or remembered comes back, as when it is typed in the app. `/list`
  answers what is to do on the default shopping list, or on the list named
  after it (`/list jobs`, `/list chores`): by the shop's sections on a
  shopping list, Important first on another, 30 items at most and how many
  more. The chat acts as the person whose channel it is, with their rights
  and their hours, in their language; a chat that is the channel of several
  (a family's group) may do what any of them may, adds as none of them in
  particular and answers in the home's language; one that is nobody's sees
  no list. Every answer names the list ("On Shopping: milk, 2 l"), and
  `/help` lists `/buy`, `/list` and `/today` first ([API](../contracts/api.md#lists-kept-in-homesm)).
- **Today's events, in every such chat:** `/today` is the core's own word
  too. It answers the events of the home's calendars from now to the end
  of the day, those of whole days first, as "Today: 08:00 school run,
  15:30 dentist", 20 events at most, in the person's language. A chat that
  is one person's channel reads the calendars at that person's level, so
  an event they see at `busy` reads "busy"; a chat that is the channel of
  several reads them as a group chat may: home calendars at the level they
  give everyone, nothing of a personal calendar; one that is nobody's gets
  none ([API](../contracts/api.md#calendars)).

## Sending

Each channel has a sender of its own that sends one message at a time.

| Service | Messages a minute | Apart by at least | Why |
|---|---|---|---|
| Telegram | 20 | 1 s | Telegram's limits: one a second in a chat, 20 a minute in a group |
| Slack | 20 | 1 s | `chat.postMessage` and incoming webhooks: one a second per channel |
| Microsoft Teams | 20 | 1 s | a workflow's webhook takes four requests a second |
| Matrix | 10 | 2 s | Synapse's default lets a user send 0.2 messages a second, with bursts of 10 |
| Email | 10 | 2 s | a home's mail, kept from looking like a flood |
| A web request | 20 | 1 s | Discord's webhooks take 30 a minute |
| ntfy | 12 | 1 s | ntfy.sh gives a visitor 60 requests at once, then one every 5 s (12 a minute), and 250 messages a day |
| Pushover | 20 | 1 s | an account sends 10,000 messages a month; at most two connections at a time |

- **Outcome:** `confirmed` when the service took the message (its evidence
  says so: "Telegram took the message", "the mail server took the message
  for 2 recipients"), `failed` with the reason when it refused it, when it
  could not be reached before the command's deadline, or when the channel's
  pace would send it after its deadline.
- **Tried again within the deadline:** after no connection, a server error,
  4xx from a mail server, or too many requests: after 2, 5, 10 and 20 s, or
  as long as the service asks (`Retry-After`, Telegram's `retry_after`,
  Matrix's `retry_after_ms`); Pushover after 5 s each time, ntfy's 429
  after 5 s; never after the deadline. A notification's
  message has a deadline of 60 s; a rule's command 10 s unless it gives
  another (at most 60 s); the module takes from 1 s to 10 minutes.
- **A refusal is not tried again** (a revoked token, a chat the bot was
  removed from, a room that was encrypted), and the health says what went
  wrong until the channel's next message goes.
- **Answerable messages** (with buttons or a reference, and Pushover's
  emergencies) are remembered for their answers: the last 200, of the last
  7 days, in memory only.

## Told from Chat

A person who has chat may have their mentions and direct messages in
[Chat](../architecture.md#chat) told to one of their channels, chosen in
their own chat settings and off from the start. What the core sends there
is a `send` of its own words, in the person's language, that names the
writer and the conversation and never holds what was written: "Amy wrote to
you in Family". It goes as any message of the core does, at the channel's
pace, and only after the core has checked that the person may use HomeSM
now (their hours, the home network only, their sign-in). For it the
person is judged as away, so someone held to the home network gets none.
It goes only while the person has no page or phone connected that could
have shown the message, never during quiet hours that silence the home's
notifications, and at most once in 10 minutes for a person and a
conversation. Since the line names a conversation, it is in no entry of
the activity log and its operation keeps no text. It is the way
that reaches a person away from a home without Remote Link. The module
does nothing of its own for it and knows nothing of Chat.

## Pictures

A notification with a picture ([rules.md, "Then: steps"](../contracts/rules.md#then-steps))
reaches a channel with the feature `pictures` as `send` with `picture`, the
address where the camera module serves a still picture on this machine
([module protocol](../contracts/module-protocol.md#pictures)). Only an
address of plain HTTP on `127.0.0.1` is taken (anything else is refused
with 1003), so a message can never make the module fetch something
elsewhere. The channel's sender fetches the picture once, when the message's
turn comes: a `GET` of at most 10 s and 2 MiB whose answer must be a JPEG.
The module holds one picture at a time; a message waits for its turn at
most 30 s, and at most half of what is left of its deadline. A picture that cannot be fetched, or whose turn does not come,
leaves the message without it, and its outcome's evidence says why ("Telegram
took the message, without its picture: the picture is no longer there (HTTP
404)").

| Service | How the picture goes | When the service refuses it |
|---|---|---|
| Telegram | `sendPhoto` (`multipart/form-data`, the photo `picture.jpg`) with the message as its caption, the title in bold and the buttons on it, where the caption fits Telegram's 1,024 characters; otherwise the message, then the photo alone | the message goes without it, as `sendMessage`; after a message, the photo is not tried again |
| Element (Matrix) | the message, then the picture uploaded to the homeserver's media repository (`POST /_matrix/media/v3/upload`) and sent as an `m.image` (`picture.jpg`, `image/jpeg`, its size) | the message has gone; the evidence says the picture did not |
| Email | `multipart/mixed`: the text, then the JPEG in line (`Content-Disposition: inline; filename="picture.jpg"`), each in base64 | as any message the mail server refuses |
| ntfy | the JPEG itself, `PUT` to the topic with `X-Filename: picture.jpg`, the text, title, priority, tags and buttons in `X-Message`, `X-Title`, `X-Priority`, `X-Tags` and `X-Actions` (ntfy's simple format, a label with a comma quoted), text outside ASCII in encoded words (RFC 2047); ntfy keeps an attachment 3 hours on ntfy.sh, at most 15 MB | a server without attachments: the message goes as JSON without it |
| Pushover | `attachment_base64` and `attachment_type` (`image/jpeg`) in the JSON (Pushover takes at most 5 MB) | the message goes again without it |
| Slack, Teams, a web request | not attached: the text goes alone (Slack's app would need the scope `files:write` and its upload in three steps, Teams' card 28 KB, a web request has no field for it) | |

A message with a picture is answered as one without. Its picture is held in
memory from the fetch until the message went or failed: up to about four
times its size while it goes (the picture, the body built from it, and the
copy the HTTPS client sends; base64 for email and Pushover).

## The devices

| Field | Value |
|---|---|
| id | `telegram_`, `slack_`, `teams_`, `matrix_`, `email_`, `webhook_`, `web_`, `ntfy_` or `pushover_` and 6 random characters |
| identifier | `vendor`, `messages:<id>` |
| maker, model | Telegram, Bot chat · Slack, App in a channel or Incoming webhook · Microsoft Teams, Workflows webhook · Matrix, Room · Email, SMTP submission · Web request, POST to an address or GET to an address · ntfy, Topic · Pushover, Application |
| kind | `message_channel`; a web service for rules `web_service` ([above](#a-web-service-for-rules)) |
| description | where its messages go and what comes back: "Messages go to the Telegram chat Brown family through the bot @home_bot; its buttons and replies come back." An ntfy channel's names the server, never a topic |
| parts | `main`, with `messaging`: features `buttons`, `replies` and `commands` (Telegram), `buttons` (a Slack app; ntfy with its reply topic), `replies` (Matrix), none (the others); and `pictures` for Telegram, Matrix, email, ntfy and Pushover |
| availability | online; a channel that fails says so in the module's health and in its commands' outcomes |
| suggested name | the name given in set-up, sent until the module restarts and never written |
| service | `true`: it stands in no room, and the core puts it in the whole home ([API](../contracts/api.md#where-a-new-device-goes)) |

The event `answered` carries `button` (1 to 3, 0 for words that are none),
`text` (the label, or the words), `by` (Telegram: `Amy Brown (@amy_n)`;
Slack: the user's name; Matrix: the user's id; ntfy: `ntfy`; Pushover: the
device that acknowledged) and `reference`.

## Secrets

The bot tokens, the app-level token, the access tokens, the mail password,
the webhook addresses (which are secrets too: whoever has one can post), the
web request's secret header, a web service's address and secret header, ntfy's topics (whoever knows a topic's name on
an open server reads it) and its login, and Pushover's application token and
user key are kept only in `secrets.json` in the module's data folder,
readable only by the module's user (0600), apart from everything else. They
are used only to talk to the channel's own service.

- **Never shown again:** a form's secret fields are password fields and
  never given back with a default; set-up steps, the health, device
  descriptions, the module's log and its errors never contain them. A
  request is described by its host and path and its header names, a
  request whose address carries a secret (Telegram's, a webhook's, ntfy's
  topics, Pushover's receipts with the token) by its host alone. ntfy's
  topic names are the exception during the set-up: the form shows them, and
  the topic's address in its QR code, so that the person can subscribe to it.
- **Never sent to the core,** so they are in no export of HomeSM's: not in
  the API's answers, the activity log, traces, or anything an AI assistant
  reads.
- **In backups,** as the other modules' keys are: `backup` copies the data
  folder, `secrets.json` with its permissions, into the core's backup file,
  which is protected as the data folder is
  ([architecture.md, "Rules that hold in every file"](../architecture.md#rules-that-hold-in-every-file)).
- **Sent only over TLS,** or to this machine: a Telegram Bot API server, a
  homeserver and an ntfy server with a login must be HTTPS, or HTTP on this
  machine only; Pushover's API is HTTPS. The web request's address, and an
  ntfy server without a login, are the person's choice.

## Its files

| File | Holds |
|---|---|
| `channels.json`, format 1 | each channel's id and service, and where its messages go: a chat's id and title and the bot's name, a Slack channel's id and name and the workspace, a webhook's host, a homeserver's address with the room's id and name and the bot's user id, the mail server, its port and security, the login's user name, from and to, a web request's method, body, fields, plain header, longest text and host, an ntfy server with the login's user name, the tags and whether answers come back, Pushover's devices and whether important messages are emergencies |
| `secrets.json`, format 1 | each channel's secrets, by its id |

Both are written whole through a temporary file and renamed into place, the
secrets first. A file that cannot be read leaves the module without
channels, its health `degraded` with the reason, and the file untouched.

## Limits

| Limit | Value |
|---|---|
| Channels | 32, web services included |
| A web service's requests | one at a time, at most 60 a minute, 20 waiting; an answer read up to 64 KiB, its first 1,000 characters kept; a path of 1,000 characters, a body of 8,000, 8 headers |
| Messages waiting for one channel | 20; the 21st is refused (1008) |
| A message's text | 4,000 characters (Telegram's whole message 4,096; a Slack section 3,000, its header 150; a Teams message 28 KB; a web request's as set, 100 to 4,000; ntfy's 4,096 bytes; Pushover's 1,024 characters, its title 250) |
| ntfy's tags, Pushover's devices | 5 of a channel; a tag 32 characters, a device's name 25 |
| A title, a button's label, a reference | 200, 40 and 60 characters |
| Buttons | 3 |
| Email recipients of one channel | 10 |
| Messages remembered for answers | 200, for 7 days |
| A picture | an address of 300 characters, on 127.0.0.1 over HTTP; a JPEG of 2 MiB, fetched within 10 s |
| Pictures held | 1 for the whole module, from its fetch until its message went; a message waits for its turn 30 s at most, and half of what is left of its deadline |
| An answer in words that is a reply to none | counts for the channel's last open message with buttons of the last 24 hours |
| A command's deadline | 1 s to 10 minutes; a notification's 60 s |
| Tries again within the deadline | after 2, 5, 10 and 20 s, or as the service asks |
| Telegram's long poll | held 50 s; 50 updates an answer; 64 KiB |
| Matrix's sync | held 30 s; 20 events a room; 512 KiB |
| Slack's Socket Mode | frames of 256 KiB; a ping after 3 minutes of quiet |
| ntfy's JSON stream | one for each server and login; broken after 90 s without a line; lines of 16 KiB; opened again 2 s after it ends, as a listener after a failure while it cannot be opened, and counted as a failure when it was open less than a minute |
| Pushover's emergencies | repeated every 60 s for 30 minutes; at most 16 receipts read at once, each 5, 15 and 30 s after the message and then every 30 s, for at most 31 minutes |
| Connections to Pushover | 2 at a time, for the whole module |
| A listener after a failure | tries again after 2, 5, 15, 30, 60 s, then every 5 minutes; as the service asks, from 1 s to an hour; a refused login after 6 hours |
| One request | 10 s to connect, 30 s in all (a long poll 65 s; ntfy's stream 30 s to its head, then as long as it lasts); an answer 16 to 64 KiB |
| An SMTP reply | 64 lines of 1,000 bytes, 30 s; a whole message 60 s |
| What listeners, senders and checks have for the module | 64 waiting |
| Acknowledgements of presses | 16 waiting, one at a time |
| Open set-up conversations | 8; one left alone for 30 minutes ends; Telegram's waits 10 minutes for `/start` |
| Memory cap | 32 MiB |

## How it is verified

- **Unit tests:** a message from `send`'s arguments, its limits and the
  buttons written out; replies in words matched to buttons; Telegram's
  message body (HTML, the keyboard and its callback data, a silent message)
  and its updates (`/start` in a chat and in a group, a press, a reply);
  Slack's blocks with and without buttons, a press's envelope, `hello` and
  `disconnect`; an Adaptive Card; Matrix's message content and a sync's
  reply, the bot's own message and an encryption event; the email's MIME
  (headers, the encoded subject, the base64 body) and which addresses are
  taken; the web request's JSON, text and GET forms and its headers; ntfy's
  message (priority, tags, the buttons as `http` actions with the key and
  the number, written out without a reply topic, the text cut to 4,096
  bytes, no login in it), its logins, topics and tags, and its stream's
  lines (`open`, a keepalive, an answer, a message that is none); Pushover's
  message for each importance and as an emergency (`retry`, `expire`), its
  keys and devices, its receipts (waiting, acknowledged, expired) and the
  times they are read; every set-up form drawn and read, a secret never
  given back, a token never sent over HTTP to another machine, ntfy's
  topics new and random each time, with the code that opens the topic;
  the files round trip, readable only by their user, the secrets (ntfy's
  topics among them) apart; the module kit's answer read as it arrives
  (chunked, without gzip, a part only once it was sent); a picture's
  address taken only on 127.0.0.1 over HTTP; ntfy's headers for a picture
  (encoded words of at most 45 bytes, the actions in its simple format with
  a label quoted).
- **Pictures, end to end** against a fake of the camera module's address:
  Telegram's `sendPhoto` with the caption, the parse mode, the keyboard and
  the photo as a form's parts, a text too long for a caption sent first and
  the photo after it, a picture that is gone leaving the message without it
  and saying so, an address elsewhere refused (1003); Matrix's upload and
  the `m.image` after the message; an email's `multipart/mixed` with the
  text and the JPEG, both read back; ntfy's `PUT` with the JPEG and the
  title, text (outside ASCII), priority, tags and actions in headers;
  Pushover's `attachment_base64`.
- **End to end, the test acting as the core** against fakes of each API on
  this machine (plain HTTP on 127.0.0.1, in the services' published shapes):
  - Telegram: a token that is not one asked for again, a refused one, the
    bot found and `/start` from a group; a notification's message as the
    core sends it (title, text, importance, two buttons, the notification's
    id) with its keyboard; a press answered once, acknowledged and its
    buttons taken off; a second press ignored; a message in words answering
    the last open message; other words ignored; a 429 waited out as
    Telegram asked; a refusal failing with its reason and shown in the
    health; arguments that are not ones refused; the token only in
    `secrets.json` (0600) and never in anything sent to the core; a backup
    with both files; removal taking the secret with it.
  - Slack: the app set up with both tokens; blocks with buttons; a press over
    a fake Socket Mode server, acknowledged, answered, and the message's
    buttons replaced; an incoming webhook with the buttons written out.
  - Teams: a card; a 503 tried again.
  - Matrix: an encrypted room refused; a room joined by its address; a
    message with numbered buttons; a reply answering; the room encrypted
    later closing the channel, with the health saying so.
  - A web request: JSON with the text in `content`, a plain and a secret
    header.
  - Email, against a fake mail server with a certificate of a test root
    (the module is told to trust it with `--ca-file`): TLS from the start
    and STARTTLS (nothing but `EHLO` and `STARTTLS` before TLS), the login,
    two recipients, the encoded subject and body; a wrong password refused
    at set-up.
  - ntfy, against a fake server as docs.ntfy.sh describes it (JSON
    published to the root and text to a topic, both kept; the JSON stream,
    chunked, with `open`, keepalives and `since=`; a poll; the topic and
    reading the reply topic only with the access token, the reply topic
    open for anyone to write): a token the server refuses failing at
    set-up; the welcome, the reply topic taking an answer without the login
    and read with it; the stream held open with the login, the first
    opening without `since=`; a notification's message (priority 5, the
    title, the tags with `warning`, two `http` actions to the reply topic
    with `clear`, no login in it); a tap, the test sending the action's
    request as the app does, answered once over the stream, a second tap
    ignored; the stream cut by the server, an answer given meanwhile heard
    when it was opened again after 2 s with `since=`; an answer naming no
    message ignored; the topics and the token only in `secrets.json` and
    never in anything sent to the core; removal taking them with it.
  - Pushover, against a fake API: a token Pushover refuses failing at
    set-up; the validation naming the devices, and the welcome; buttons
    written out; an important message sent as an emergency (priority 2,
    `retry` 60, `expire` 1800) whose receipt was read 5 s after it went
    (waiting: no answer) and 10 s later (acknowledged on `pixel7`): the
    answer with its one button, and no read after it; a refusal failing with
    Pushover's words; the token and the user key only in `secrets.json`.
- **Notifications through the core:** the API's contract check
  (`tools/contracts/api-check.mjs`, run by `tools/check.sh`) runs a core with
  the simulated module, adds its simulated message channel, chooses it for
  a person, refuses a lamp as a channel, and runs a rule that notifies that
  person and waits: the channel gets `send` with the notification's buttons
  and id, the simulated person presses the first button, and the rule's wait
  ends `answered`, the notification answered with the first button's answer.
  The rules' tests run the example `garage-open-telegram` (a message with
  buttons, the wait for the answer of the right reference and button), and
  `someone-at-the-door` hands the core its notification with the camera's
  part. A notification's picture through the core (`messaging.rs`, against
  fake camera and messages modules connected as a service manager's
  modules are): one `camera.snapshot` for two people, its address only to
  the channel with `pictures`, the others' messages without it; no picture
  taken when no channel attaches pictures; a camera that fails leaving the
  message without one.
- **The whole program** (`crates/homesm/tests/messages.rs`, on Linux): the
  HomeSM executable started as a core, which starts the module as a process
  of its own; the module turned on, a Telegram chat set up through the API
  against a fake Bot API, chosen for the person; a rule that notifies and
  waits: the chat gets the message with its buttons and the notification's
  id, a press in the chat ends the wait with the button's answer, and the
  activity log has the confirmed command and the answer with who gave it.
  There, on the builder (x86-64, a debug build), the module held 2.9 MiB of
  private memory with one Telegram channel listening (2,956 KiB, as the
  page of modules reads it).
- **In a browser** (the desktop app's, against a core in the builder with
  the simulated module): the Notifications page lists the simulated channel
  under "Also send them to", its switch saves the choice, and a rule's
  notification shows "Answered: Done" a moment after the simulated person
  pressed the button in the channel.
- **Built** for small RISC-V boards (musl) and checked with the workspace's
  lints; the web UI's build within its budgets. Without ntfy and Pushover the
  module adds 566,272 bytes (0.54 MiB) to the program for RISC-V: a release
  build for riscv64 is 12,968,088 bytes with it and 12,401,816 without its
  role; the core's channels and fan-out, the capability and the simulated
  channel add 57,344 bytes. ntfy and Pushover, with the module kit's answer
  read as it arrives, add 97,152 bytes: a release build for riscv64 is
  17,744,024 bytes with them and 17,646,872 without (2026-11-08).
- **Not verified:** any service for real. There are no accounts, and none
  was made: Telegram, Slack, Teams, Matrix servers and real mail servers were
  not contacted, so their answers, error codes and limits are from their
  public documentation (the Bot API, Slack's Web API and Socket Mode,
  Microsoft Learn's "Create an Incoming Webhook" of 2026-10-26, the Matrix
  client-server API v3, RFCs 3207, 4954, 5321, 6409 and 8314). In particular
  not: how often Slack pings over Socket Mode, matrix.org's well-known
  delegation and its rate limits, mail servers that offer only XOAUTH2 (not
  supported), Telegram's migration of a group to a supergroup (its new chat
  id is not followed), the card as Teams draws it. Not on a small board:
  the module's memory and CPU, and its HTTPS with the machine's root
  certificates.
  The UI's channel card was tried in English only. Pictures: Telegram's
  `sendPhoto`, Matrix's media upload, a mail client showing the JPEG in
  line, ntfy's attachment from headers (with `X-Actions` in the simple
  format) and Pushover's `attachment_base64` in a JSON body are from the
  services' documentation and were tried against fakes only.
- **Not verified for ntfy and Pushover:** ntfy.sh, an ntfy server of one's
  own and Pushover were not contacted, and no account was made: their
  answers, error bodies and limits are from docs.ntfy.sh (publishing,
  subscribing, the server's configuration) and pushover.net/api with its
  receipts page, read on 2026-11-08. In particular not: the ntfy app on a
  real phone (Android, iOS, the web app) sending a button's `http` action
  with its body and clearing the notification; the QR code's address
  opening the topic in the app; how ntfy.sh counts the held stream, and its
  250 messages a day; a reserved topic on ntfy.sh; an ntfy server behind a
  proxy that buffers or cuts the stream; whether ntfy takes `since=` with
  the server's time as the docs say; Pushover's emergency on a phone, its
  repetitions, an acknowledgement in the app and the receipt it makes;
  Pushover's answers to a revoked token or an expired receipt. None of it
  was run on a small board or in a browser: the memory and CPU of the held
  stream and of the receipts' reads were not measured, and the set-up
  forms, with ntfy's QR code, were not seen in the UI.

## What it does not cover

- End-to-end encrypted Matrix rooms (above), and Matrix rooms' threads and
  reactions as answers.
- Answers from Teams, email and web requests; Slack's thread replies.
- Files and sounds; pictures on Slack, Teams and web requests; messages
  longer than 4,000 characters.
- Changing a channel's settings: remove it and add it again.
- Messages by SMS: they go through the SMHUB's own LTE modem, a part of the
  [hub module](hub.md); and to HomeSM's phone apps, which get the home's
  notifications over their own connection to HomeSM
  ([remote access](../remote-access/README.md)).
- Who tapped an ntfy button; ntfy's e-mails and calls, and attachments
  other than a notification's picture; a Pushover emergency stopped when it
  is answered elsewhere; Pushover's callback, sounds and links.
