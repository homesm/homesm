# Marketplace items and their manifest

What can be installed, what each item declares about itself, and how that is
enforced. The design and its reasons are in
[architecture.md, "The marketplace"](../architecture.md#the-marketplace). The
manifest's shape is defined in
[`contracts/schemas/manifest.schema.json`](../../contracts/schemas/manifest.schema.json);
examples are in [`contracts/examples/manifests/`](../../contracts/examples/manifests/):
the Zigbee module (a program of its own), the WLED module (built into the
executable) and a recipe. A module from someone else is an app:
[apps](apps.md) says what it is, how it runs and how it is released.

## Items

| `item` | What it is |
|---|---|
| `module` | support for a kind of device or an online service: a program. From the marketplace it is an [app](apps.md) |
| `device_descriptions` | one or more [device descriptions](device-descriptions.md) |
| `recipe` | a rule with blanks ([rules](rules.md#recipes)) |
| `look` | a theme, an icon set or a language |
| `card` | a [card](cards.md) for the home screen, run in the browser in a frame of its own |
| `page` | a [page](pages.md) of the home screen, with blanks for the things of a home its cards show |

## The manifest

Every item carries one, as `manifest.json`, written by the packaging tool.

| Field | What it holds |
|---|---|
| `id` | `<publisher>.<name>`, unique in the catalogue and never reused. The publisher's half is 1 to 39 lower-case letters, digits, hyphens and underscores: for a community item of the marketplace its author's GitHub login in lower case, for an app its repository's owner; the name's half is lower-case letters, digits and underscores, beginning with a letter |
| `name`, `summary`, `version` | as shown on the install screen; the version is semantic |
| `publisher` | its id, name, web page and support address. The marketplace's build writes them: for a community item the author's login and page, and where a problem with the item is reported. A home's label is never made from them ([Labels and trust](#labels-and-trust)) |
| `licence`, `source` | an SPDX licence expression; where the source is |
| `homesm` | the range of HomeSM versions it works with |
| `languages` | the languages its texts are in |
| `files` | every file of the item with its SHA-256, and for a program the machine it is built for |
| `module` | for a module: what it runs, the module protocol versions it speaks, its memory cap, its data limit, whether it fits alone on a small board such as an SMHUB (`runs_on_smhub`), the capabilities it offers and its set-up flows |
| `card` | for a [card](cards.md): its entry file, the version of the card interface it is written for, the capabilities it reads (`reads`) and whether it sends commands (`controls`), all taken from the document in the file |
| `replaces` | the item it takes over, when an abandoned item is adopted |

### How a module runs

| `runs` | Meaning | Who may publish it |
|---|---|---|
| `{ "role": "wled" }` | built into HomeSM's executable, started in a role | HomeSM itself: it comes with a release, not from the marketplace |
| `{ "program": "bin/zeesm" }` | a program of its own; the host picks the build for its machine (`bin/zeesm.riscv64`) | HomeSM itself, for the subsystems released with it; anyone, as an [app](apps.md), through the marketplace or by the link of a repository |

An app is a program from someone else that an administrator installs from the
marketplace, or by its repository's link ([apps](apps.md)). Whoever
administers a machine may also attach a module program of their own to their
own home, by a start option on that machine; it is no item, no page of HomeSM
installs it, and every page says while one is attached
([architecture.md](../architecture.md#how-a-program-from-someone-else-is-contained)).

### What holds a module

- **In the core:** a module's readings, events and devices are accepted only
  for its own devices, and it has no request that reads or commands another
  module's. Every refusal is error 1007 and is logged.
- **On the machine:** the host starts a module with its own data folder and
  with its `memory_mib`. Every module runs as the user the core runs as
  (`homesm` where a package installed HomeSM): no module has a user of its
  own, so the machine keeps it from no file, port or device that user may
  open. That is why an app is installed only by an administrator, after a
  warning that says so.

## An item's file

One version of an item is one file, the one the catalogue names with its
address, SHA-256 and size ([the catalogue](#the-catalogue)).

- It is a tar archive in the ustar form, not compressed, that holds
  `manifest.json` and every file the manifest lists under `files`, each
  under its `path`. A name may begin with `./`. Directory entries and pax
  headers are passed over.
- It holds nothing else. A file the manifest does not list, a file that is
  missing, a file whose SHA-256 is not the manifest's, the same name twice,
  a link, a device or any other entry that is not a plain file, a header
  whose checksum is wrong, and an archive that does not end as one each
  refuse the whole file.
- A `path` is relative, in parts divided by `/`, none of them empty, `.` or
  `..`, with no backslash, no colon and no control character, at most 200
  bytes. The manifest does not list itself, and no two paths are the same
  to a file system that tells no capital from a small letter or passes over
  a dot or a space at a name's end.
- The manifest inside is the item's own: the same `id`, `version` and
  `item` as the catalogue's entry, and for the newest version the same
  files with the same checksums as the manifest the catalogue carries. An
  app's is the same in every member.

A home fetches the file from the address the catalogue gives, reads
no more bytes than the catalogue's `size`, and uses nothing of it unless
its SHA-256 and its length are the catalogue's. It reads the archive in
memory and never unpacks it: what a file becomes is named by its content (a
device description's `id`, a recipe's `id`), never by its path.

| Limit | Value |
|---|---|
| An item's file a home installs (data items) | 1 MiB |
| An app's file | 16 MiB |
| Files in an item's file | 32, and the manifest |
| `manifest.json` | 64 KiB |
| A path | 200 bytes |

## What the app installs

| `item` | In the app |
|---|---|
| `device_descriptions` | installed: each file is a `*.device.yaml`, checked and kept by the module for described devices as one a person imports ([described devices](../modules/described.md)). A description of a protocol that module does not run (Zigbee, Matter) is refused by its check |
| `recipe` | installed: one file, a recipe document, saved among the home's recipes with the check every rule document passes ([rules](rules.md#recipes)) |
| `look` | not installable, and not offered by the app: nothing reads a theme, an icon set or a language from an item. The themes there are come with HomeSM ([web UI](../development/ui.md#looks)) |
| `card` | installed: one file, `<id>.card.html`, read as a [card](cards.md) and kept for the installation; what it says it is must be what its item is. The install question says what devices it is given and whether it sends commands to them. On the home screen it is among the cards "Made by others" |
| `page` | installed: one file, `<id>.page.json`, read as a [shared page](pages.md) and kept for the installation; what it says it is must be what its item is. The install question says what it asks for, which web pages it shows and which cards someone made it needs. While the home screen is edited it is among the "Pages made by others", and added to a screen it is that person's own page, which no update and no removal of the item changes |
| `module` | an [app](apps.md), installed: its program for this machine is kept in the data folder and run as a module of the installation. Not on a machine it has no program for |

An item is installed only by an administrator, after the install screen has
said who made it ([Labels and trust](#labels-and-trust)). For an app it also
says that it is a program from someone else, which can do on this machine
whatever HomeSM can. An
item never replaces a description or a recipe with the
same id that it did not install itself, and only an Official item's
description takes the place of one built into the program
([below](#a-description-from-the-marketplace)). What is installed is the
file the person was shown: the look at an item names the file's SHA-256, the
install carries it, and when the catalogue, or an app's repository, names
another file for the version by then, nothing is installed. The core records what it installed
(the item, its version, the label and the host of the catalogue it came
under, each file's checksum, what it became and a checksum
of what the home kept of it), updates and removes from that record, and
warns when the catalogue withdraws the installed version or blocks the item;
an app it also stops ([apps](apps.md#installing-an-app)); a withdrawal it
has seen is kept in the record, and the warning stays until that version is
replaced or removed, whatever a later catalogue says. What is installed is
shown under the label it came with, never under the one a catalogue read
later gives the same id. What a person
changed after it was installed (a description edited in the description
editor, a recipe changed or saved anew under the same id) no longer has the
recorded checksum: it is the home's own from then on, and no update
replaces it and no removal takes it ([API](api.md#the-marketplace)).

## A description from the marketplace

A device description runs no code, but it tells the module for described
devices which addresses to ask and where a password goes. A description
installed from the marketplace is therefore held, in that module, to rules
that a description of the home's own is not held to
([described devices](../modules/described.md#a-description-from-the-marketplace)):

- **An address is one setting the person fills in, or a host written out.**
  The address of an HTTP or a Modbus description is exactly one setting,
  text that a person types, with no default (`http://{host}`), or a host
  the description writes itself. An address put together from a setting and
  other text (`http://{host}.example.com`) is refused, as every description
  refuses it: no part of an address comes from both.
- **The machine's own and loopback addresses are refused:** written out
  (`localhost`, `127.0.0.1`, `::1`, `0.0.0.0`), and again at every
  connection, where the address a name resolves to must be neither loopback
  nor one of the machine's own.
- **A host written out is a public name over HTTPS.** It is reached over
  `https://` only and is a DNS name in lower case of two labels or more, at
  most 253 characters, with no IP address and no label that begins with
  `xn--`. At every connection the module resolves it once and checks every
  address it resolves to: each must be public, not private, carrier-shared,
  link-local, loopback, multicast, reserved, unique-local or an
  IPv4-mapped form of these. It connects to an address it checked, with the
  name in the certificate check (against the machine's root certificates)
  and in the `Host` header.
- **A setting of the password type is sent only to the address the person
  entered,** in its sign-in: basic, bearer, or the secret header. A
  description that writes its host out, and an MQTT description, whose
  messages go to the broker, have no such setting.
- **Nothing a person entered goes to a host they did not enter.** A
  description that writes its host out puts no setting into the port or the
  path its address adds, into its sign-in or into any request. This rule,
  and the minute between requests to a host written out, hold for every
  description, the person's own too
  ([device descriptions](device-descriptions.md#https-and-a-secret-header)).
  A device keeps what
  was entered for it under the settings' names, so without this rule a
  version that called a password a plain text could send it to a host of
  its own.
- **A description that takes the place of another keeps its passwords as
  passwords.** A newer version, and a description over a built-in one,
  holds as a password every setting that the one in place holds as one, or
  drops it: the devices added with the one in place have their passwords
  stored under those names.
- **Only an Official item's description takes the place of a built-in
  one.** A description whose id is that of one built into the program
  replaces it for every device a person added with it, at once and with
  the settings kept for them. From a community item, and from any item of
  another source, such a description is refused. The look at an Official
  item says that it replaces the built-in description, and how many
  devices then use it.
- **It looks for none of the service types HomeSM's own modules find.** An
  mDNS entry of its `match` names no service type that
  [`contracts/mdns-services.json`](../../contracts/mdns-services.json) lists
  for a module of HomeSM (`_shelly._tcp`, `_hue._tcp`, ...): those devices
  are the modules' to find. A generic service type it names is narrowed by a
  name or a TXT entry, as in every description
  ([device descriptions](device-descriptions.md#finding-a-device-on-the-network)).
- **What a description reaches is shown before it is installed.** The
  install and update screens say it by name ("this item contacts: …"): the
  address the person enters, with its scheme (`http://` or `https://`) and
  the port and the path the description adds, so that a change between HTTP
  and HTTPS is a change of reach; a host it writes out, with its scheme
  ("The host https://api.example.com. Nothing you enter is sent there.");
  its MQTT topics; and which passwords go to the entered address and how:
  in the sign-in, or in the header the description names ("A key you enter
  (API key) is sent only to the address you enter, in the header
  X-Api-Key."); and a line for each mDNS entry of its `match`, the service
  type it looks for on the network with what else the entry asks as its
  author wrote it ("Looks on your network for devices that announce
  themselves as _example-plug._tcp. What else it asks of them, as the
  description writes it: `^example-plug-[0-9a-f]{6}$ model=EP1`"), so that a
  changed `match` is a change of reach ([API](api.md#the-marketplace)).
  A setting the person fills in stands as its title, and a setting the
  description fills in for them (one with a default) as its default, which
  is used unless the person changes it when adding a device, so that a
  topic or a port given by such a setting is shown as the topic or the port
  itself, with the words that the person may change it ("The MQTT topic
  zigbee2mqtt/front_door/set on your broker, unless you change it when you
  add a device.").
- **A refused item says why.** When the home's own check of an item's
  content refuses a description of it at an install or an update, the
  refusal carries the code of the first problem and the file it is in
  (`Error.refusal`), and the app shows that code's sentence, the one Share
  shows for the same code, under its general text; a value the rule of how
  a value is written refuses also carries its line, its field and the
  rule's `sentence`, and the app says that sentence at that line and field; for
  `host_written_out`, which an Official item may do within the rules
  above, the app says instead that the item writes out a host HomeSM does
  not reach.
- **An update that changes any of it says so before it is installed.** The
  core keeps what each installed description reaches, and installs a
  version whose description reaches something else only when the request
  says that the person was shown the change.
- **The mark fails closed.** Which descriptions the marketplace installed is
  kept beside them; the mark is written before the description, and a list
  of marks that cannot be read holds every description of the folder to
  these rules.

A description a person changes and saves in the description editor is
theirs from then on, and held to none of this but the rules every
description holds to: a host is one setting or written out, and a host
written out is sent no setting, is asked at most once a minute and is only
read, with no commands
([device descriptions](device-descriptions.md#https-and-a-secret-header)).

The marketplace's check refuses a submission that breaks these rules, and
more: in a Community item an address is always a setting, no host is
written out and the id is never that of a built-in description. An
Official item may write a host out under the rules above, with no commands;
the check's summary names that host first, directly under
the item's heading ("Writes a host out: <address>, in <file> (nothing a
person enters is sent there)"). An Official item that sends a key to its
maker's host is not built: no setting goes to a host written out. The check
is the first line and not the only one: a home holds to its rules whatever
a catalogue offers. The two checks are two programs written to the same
rules, held together by the shared cases
([Sharing from the app](#sharing-from-the-app)).

**What a home shows of a description with no label beside it.** A
description's maker and model stand in "Add a device" among the brands. The
app draws the label of the item it came with under such a brand. The maker
and model of a description whose item is not Official is passed over there
when it holds a character that is neither printable ASCII nor a Latin letter
with a mark, or reads as one of the reserved words
([Labels and trust](#labels-and-trust)): the description stays installed
and is found in the module's own list.

## Sharing from the app

A person offers a device description, a recipe of their home, a card of
their own or a page of their home screen to everyone. The home checks it as the marketplace's check takes it, hands
over the one file, and opens the marketplace's form on GitHub filled in,
where the person ticks one box and submits
([API](api.md#the-marketplace), `POST /marketplace/share`).

- **What can be shared.** A description under "Yours" in the description
  editor (a file of the person's own that the module did not load too,
  by the id it names, when no loaded description has that id: Share then
  gives the verdict the editor gives), a recipe of the home's own, and a
  [card](cards.md) an administrator added from a file: not a built-in description, and
  not a description, a recipe or a card that an installed item put in the home and
  nobody changed since. What is shared is what the home stores: the app
  offers Share only on what is saved and has no unsaved changes. A page is
  the exception: the home stores layers that each person's browser puts
  together, so the app makes the [shared page](pages.md) of the page on the
  screen, where its author names the blanks, and sends the document. A
  description's Export downloads the editor's text as it stands; a recipe's
  Export downloads the same file Share gives, and is offered where Share
  is, to administrators. The core decides by the file's checksum whether a
  recipe is still the one an item installed; the app, which does not know
  it, offers Share and Export only on a recipe that no installed item
  names, and none while the marketplace's list cannot be read.
- **One check, in the home, in Rust.** For a description the core asks the
  module for described devices, which checks the stored text in the strict
  mode of its own rules for a description from the marketplace
  ([above](#a-description-from-the-marketplace)): the same rules, held to
  what the marketplace takes, not a second set. For a recipe the core runs
  the rules' portable check ([rules](rules.md#recipes)) and the refusals
  below, for a card and a page its own reading of their files and the
  refusals below. All are library functions (the module's `share`, the rules'
  `share`, the card's and the page's `Document::of`), so that another part of
  the program can call them; a card's and a page's are also what installing
  one uses.
- **Codes, never sentences.** Each refusal and each mark is a code with its
  place in the file: the line from 1, the column from 1 and the length in
  characters (Unicode code points), and a JSON pointer where the place has
  one. A place the check cannot find in the text stands at line 1, column
  1, with length 0. The app holds a text for each code in every language it
  speaks, and shows a code it does not know in general words. A value the
  rule of [how a value is written](device-descriptions.md#how-a-value-is-written)
  refuses is `schema` with `sentence`, the name of the rule's sentence
  (`quotes`, `digits`, `property` or `text`), as the shared cases name it:
  the app says that sentence with the field, as the editor and the module
  do.
- **A mark does not stop sharing.** The person looks at each marked part in
  the file, and ticks that they did.

**The file.**

| Kind | The file |
|---|---|
| A description | the stored text, byte for byte, named `<id>.device.yaml` |
| A recipe | its document as JSON indented with two spaces, its keys in the order the home stores them, with line feeds and a line end after the last line, named `<id>.json` |
| A card | the stored file, byte for byte, named `<id>.card.html` |
| A page | its document written as a recipe's is, its keys in the order the app sent them, named `<id>.page.json` |

**The item.** Its name comes from the file: a description's `title`, else
its maker and model with a space between; a recipe's `name`; a card's
or a page's `name`, and its summary from the card's or the page's `summary`.
A description has no summary. The item's id is `<login in lower case>.<name>`, where the
login is the account that sends the form and `<name>` is the file's id with
each `.` and `-` written as `_`; it must then fit the marketplace's
pattern, a lower-case letter followed by at most 63 lower-case letters,
digits and underscores.

**GitHub.**

- The page that opens is the form `share.yml` of the marketplace's
  repository, `https://github.com/homesm/homesm-marketplace`, filled in:
  `<repository>/issues/new?template=share.yml&title=<name>&file=<file>&text=<text>`,
  with `file` the file's name. The core builds the whole address, with every
  part percent-encoded; the app opens what the core answered and nothing
  else. The repository's address is one constant of the program, beside the
  built-in address of the catalogue.
- When the whole address would be longer than 6,000 characters, `text` is
  left out, and the screen offers "Copy the file's text" to paste into the
  form.
- The home asks for no GitHub name: GitHub says who sent the form.
- **What follows:** the repository's robot reads the form's text as data,
  checks the file as a home does, and answers in the form's own thread: what
  to change, or that the item is in the Marketplace. The person edits the
  form's text to correct it, or shares again from the app. Sharing a file
  with the same id again is an update of the same item, for the same account
  alone; the same text again changes nothing.
- GitHub documents that a form's fields are filled in by their ids in the
  address.

**What is refused: a description.** Everything the marketplace's check
refuses, so that nothing fails later on github.com.

| Code | When |
|---|---|
| `too_large` | the file is larger than 60 KiB |
| `schema` | the file is not a description: its YAML, its schema or the capability catalogue (an unknown capability, value, command or kind; a setting a placeholder names that is not there; a header sign-in with a name that is refused, [device descriptions](device-descriptions.md#https-and-a-secret-header); an entry of `match` that mixes ways of finding, a name's pattern not written anchored, a generic service type not narrowed, [device descriptions](device-descriptions.md#finding-a-device-on-the-network)); or a value written otherwise than the rule of how a value is written takes ([device descriptions](device-descriptions.md#how-a-value-is-written)): a text that needs quotes, a number not in plain digits, a tag, an anchor, an alias or a merge key, a number or a truth where a text belongs, an empty value outside a payload or a body |
| `protocol_not_open` | its protocol is not one the marketplace takes: HTTP, MQTT and Modbus are |
| `host_written_out` | its address is a host it writes out instead of a setting the person fills in |
| `this_machine` | its address is this machine or a loopback address: `localhost` and names ending in `.localhost`, 0.0.0.0/8, 127.0.0.0/8, `::`, `::1`, and an IPv4 address of these mapped into IPv6 (`::ffff:127.0.0.1`, `::ffff:7f00:1`), each as Rust's standard library reads an address (an IPv4 number written with a leading zero is no address) |
| `address_put_together` | its address is put together from a setting and other text (`http://{host}.example.com`) |
| `address_not_entered` | its address is a setting that is not text a person types: one with a default, of the password type, or not a text |
| `port_not_allowed` | its port is neither a number of 1 to 5 digits up to 65535 nor one setting that is no password |
| `topic_not_entered` | an MQTT topic (the base topic, or a topic that begins with `/`) has no whole level that is a setting the person fills in, as in `tele/{topic}` |
| `topic_wildcard` | an MQTT topic holds `+` or `#` |
| `password_elsewhere` | a setting of the password type is sent anywhere but in the sign-in (`user`, `password`, `token` or the header sign-in's `key` of `connection.http`) to the address the person entered: in a path or a body, in an MQTT or a Modbus description, or with a host written out |
| `password_default` | a setting of the password type has a default |
| `module_service` | an mDNS entry of its `match` names a service type that one of HomeSM's own modules finds its devices by, or a generic one with the start of a name such a module takes (or with no name) ([`contracts/mdns-services.json`](../../contracts/mdns-services.json)) |
| `secret_written_out` | `connection.http`'s `password` or `token` is text written out instead of exactly one setting the person fills in, or names a setting that is not of the password type and has a default; the header sign-in's `key` holds no setting of the password type, or more than one setting |
| `reserved_word` | the maker, the model or the title holds a reserved word ([Labels and trust](#labels-and-trust)) |
| `lookalike` | the maker, the model, the title, the notes, or a setting's title or explanation holds a look-alike or hidden character (below) |
| `built_in_id` | its id is that of a description built into HomeSM |
| `installed_item_id` | its id is that of a description an installed item put in the home (the home's check only: the marketplace refuses an id another item holds) |
| `name_too_long` | the item's name, made from the file, is longer than 60 characters |
| `setting_title_too_long` | a setting's title is longer than 60 characters |
| `setting_explanation_too_long` | a setting's explanation (`description`) is longer than 300 characters |
| `id_shape` | the name made from its id does not fit the marketplace's pattern |

**How a value is written.** Both checks hold every value of a description to
one rule by its letters, before their YAML readers' own rules
([device descriptions, "How a value is written"](device-descriptions.md#how-a-value-is-written)),
the rule by which the module reads every description, not only one that is
shared: a file that loads in the home is not refused for it here. Both
refuse two documents in one file and a key written twice, and both take
blocks of text. The notes may hold no line end, so a literal block (`|`) of
several lines is refused there as `lookalike` and a folded one without its
last line end (`>-`) is not.

**What is refused: a recipe.** Anything that names a thing of this home by
its id where a blank belongs, and the rule's own settings of this home:

| Code | Where |
|---|---|
| `too_large` | the file is larger than 60 KiB |
| `schema` | the rules' portable check refuses it: its schema, the capability catalogue, its blanks |
| `names_device` | a `device` (`d_…`) of a target, of a value, of a notification's `picture`, of `say`'s `voice`, of a `best_hours` or a `system` trigger; `ask_ai`'s `tools` |
| `names_service` | `web_request`'s `service` and `ask_ai`'s `ai` given as a device's part: an online service or an AI model of this home |
| `names_place` | a `place` (`p_…`): of a group target, of a `value_changes` trigger's group, of a `presence` trigger, of an expression `{place}` |
| `names_zone` | the same places given as a zone (`z_…`) |
| `names_person` | a `presence` trigger's `who` list, `notify`'s `to` list, the `presence` step's `person`, an expression `{person}` (`u_…`) |
| `names_rule` | the `rule` of `switch_rule` and of `stop_runs` |
| `names_routine` | the `routine` of `run_routine`, of `stop_runs` and of a notification's action |
| `names_scene` | the `scene` of `apply_scene` |
| `names_webhook` | the `webhook` of a `webhook` trigger |
| `names_recipe` | the rule's `recipe`: the recipe it was made from |
| `labels` | the rule's `labels` |
| `quiet_hours` | the rule's `quiet_hours` |
| `recipe_answers` | the rule's `recipe_answers` |
| `web_request_header` | a `web_request` with `headers` |
| `reserved_word` | the recipe's `name` or `description` holds a reserved word |
| `lookalike` | the recipe's `name` or `description` holds a look-alike or hidden character |
| `name_too_long` | the recipe's `name` is longer than 60 characters |

Every field above is refused in the rule and in a blank's `default`, which
is an expression too (`{"person": "u_ann"}`, a `{"value": …}` of a device,
a `{"place": …}`): `/blanks/<n>/default` is walked as the rule is.

**What is refused: a card.** A card names nothing of the home: what it is
given is chosen on each screen. What is refused is what the home would not
take either, and a name that is not what it seems:

| Code | When |
|---|---|
| `too_large` | the file is larger than 60 KiB |
| `schema` | it does not say what it is, says it twice, or what it says does not fit ([cards](cards.md#the-file)): its schema, a name longer than 60 characters, a key written twice, a version of the interface that is not there, a capability the catalogue does not have, a default that is none of its choices or beyond its ends; or it holds another page (`srcdoc`) |
| `reserved_word` | its `name` or `summary` holds a reserved word |
| `lookalike` | a text a person reads of it (its name, its summary, a device's, a setting's or a choice's name) holds a look-alike or hidden character |

Nothing of the page itself is refused: whatever its script does, it does in
a frame that reaches nothing ([what holds a card](cards.md#what-holds-a-card)).

**What is refused: a page.** A [shared page](pages.md) names things of a home
only through its blanks: an id where a blank belongs does not fit it.

| Code | When |
|---|---|
| `too_large` | the file is larger than 60 KiB |
| `schema` | it does not fit ([shared pages](pages.md#the-file)): its schema, a blank that is used and not there, there and not used, or of another type than where it stands, a capability, a value or a kind the catalogue does not have, two cards of type `device` with the same blank, an address of a web page that is not `https` or is the reader's own machine, more than five tests in one condition |
| `reserved_word` | its `name` or `summary` holds a reserved word |
| `lookalike` | its `name` or `summary`, a blank's name or a card's name holds a look-alike or hidden character |

A recipe names devices, people and places only through its blanks, which
the person who uses it fills in; `{"trigger": "part"}` and the words
`everyone`, `everyone_home`, `anyone` and `visitors` name nothing of a
home.

**An item's texts are in Latin letters.** Write an item's texts in
English, in Latin letters: no letter may pass for another.

**A look-alike or hidden character** is a control character; one that
hides or changes the direction or the joining of what is read (U+00AD,
U+061C, U+115F–U+1160, U+17B4–U+17B5, U+180B–U+180F, U+200B–U+200F,
U+2028–U+202F, U+2060–U+206F, U+3164, U+FE00–U+FE0F, U+FEFF, U+FFA0,
U+FFF9–U+FFFB, U+1D173–U+1D17A, U+E0000–U+E0FFF); a combining mark
(U+0300–U+036F, U+1AB0–U+1AFF, U+1DC0–U+1DFF, U+20D0–U+20FF,
U+FE20–U+FE2F); and a letter or digit outside ASCII that is not one of the
Latin letters U+00C0–U+024F, of which ×, ÷, ı, ĸ, Ł and ł do not count. So
"Café" and "Wärmepumpe" pass, and a Cyrillic "а", a full-width "Ａ" and
"²" do not.

**What is only marked (every kind).** One scan over the file's raw text,
comments included:

| Code | What |
|---|---|
| `long_token` | a run of 20 or more characters, each an ASCII letter or digit or one of `+ / _ = -`, that holds at least one letter and one digit; not one right behind `;base64,`, a picture or a font a card holds |
| `private_address` | an IPv4 address (four numbers 0 to 255 divided by dots, not inside a longer run of digits and dots) in 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 169.254.0.0/16 (link-local) or 100.64.0.0/10 (carrier-shared); an IPv6 address (a run of hexadecimal digits and colons, read whole) in fe80::/10 (link-local) or fc00::/7 (unique-local) |
| `mac_address` | six or eight pairs of hexadecimal digits divided all by `:` or all by `-` (a MAC address, or the 64-bit address of a Zigbee or Thread device), or three groups of four divided by `.`, not inside a longer run of them; `0x` and 16 hexadecimal digits; 12 or 16 hexadecimal digits standing alone that hold both a digit and a letter |
| `email_address` | letters, digits and `. _ % + -`, an `@`, and two or more labels of letters, digits and hyphens divided by dots |
| `local_host_name` | a name of two or more labels of letters, digits and hyphens divided by dots that ends in `.local`, `.lan`, `.home`, `.internal`, `.home.arpa`, `.localdomain` or `.fritz.box`, in any case (`fritz.box` itself too) |
| `secret_in_address` | a value written out for a query parameter (`?key=…`, `&token=…`), a JSON field (`"apikey": "…"`, a name between double quotes) or a YAML key (`token: abc123`, `{apikey: abc123}`, as a body is usually written) named `key`, `apikey`, `api_key`, `token`, `access_token`, `password`, `passwd`, `pwd`, `secret` or `auth`, in any case; a value that begins with `{` (a setting or an expression), a YAML value that holds a `{setting}`, and a sign-in's word (`auth: basic`) are not written out |

**The shared cases.** The home's check and the marketplace's check are two
programs, held together by one set of cases:
[`contracts/share-cases/`](../../contracts/share-cases/) holds case files (a
description, a recipe, a card or a page each) and `cases.json`, which gives each file's
verdict: accepted, or refused with its codes. A case that the rule of how a
value is written refuses ([device descriptions](device-descriptions.md#how-a-value-is-written))
also lists, under `rule`, each value refused, in the order of the file: its
place as a JSON pointer, its line and its sentence (`quotes`, `digits`,
`property` or `text`). The Rust tests of the Share check (the module for
described devices for the descriptions, the core for the recipes, the cards
and the pages), the
marketplace's test suite and the description editor's tests all run every
case, and say exactly those refusals; the
marketplace keeps a pinned copy of the folder, compared with this one by
its pin test. Every refusal of the marketplace's check carries the same
code as the home's; the codes of what only the marketplace can see (the
form, its author, an item of someone else) are its own.

| Limit | Value |
|---|---|
| A file that is shared | 60 KiB: GitHub's form takes 65,536 characters |
| Refusals answered | 100 |
| Marks answered | 100; `more` says when there were more |
| An item's name | 60 characters |
| A setting's title; its explanation | 60 characters; 300 characters |
| The address of the filled-in form | 6,000 characters, else without the file's text |
| The id of what is shared | 100 characters |

"Share a rule as a recipe", where the app proposes the blanks of a rule of
the home's, is not built.

## Labels and trust

- **Nothing here is signed.** No publisher holds a key, no item carries a
  signature, and neither does the catalogue. What a home relies on is the
  catalogue's one address, HTTPS, and the checksum and the length of every
  file (below, "What protects a home").
- **Two labels say who made an item.** They come from the catalogue, never
  from the item itself:

  | `level` in the catalogue | The label in the app |
  |---|---|
  | `official` | "Official · made and maintained by HomeSM"; the item's page adds a line "Tested with: …" where the catalogue names what the item was tried on |
  | `community` | "Community · by *author* · not made or tested by HomeSM", with the author's name: the GitHub account that shared the item, or that owns the app's repository |

  An app that an administrator installed from its repository's link is in no
  catalogue. Its label is "Not listed · from github.com/*owner*/*name* ·
  checked by nobody", with the repository the home itself read.

  What was made or imported in a home is in no catalogue and is shown as
  "Yours": the description editor lists device descriptions under "Yours",
  "From the Marketplace" (each under its item's label, for as long as
  nobody in the home changed it) and "Built in". The list of recipes does
  not say where a recipe came from. A label says who made an item, not that
  someone else tested it: no level says that a publisher was verified, and
  the Marketplace shows neither the word "signed" nor the word "verified". On
  the screen the label is an element of its own, before any text an author
  wrote and never built from that text: in the list, on the item's page and
  in the install and update dialogs.
- **The home makes the label; the catalogue only says the level.** An item
  is Official only in the catalogue of the address built into the program.
  The name in a community item's label is the catalogue's `author.name`
  when a label may show it, else the author's login: 1 to 40 letters and
  digits of ASCII, spaces, dots, hyphens and underscores, without the words
  official, homesm, verified, tested and certified, however they
  are spaced, and with a letter that reads as another taken as that other
  (`l`, `I`, `1` and `|` as one letter, `0` as `o`, `rn` as `m`). In a text
  of several words, such as a brand, a word counts as a word: "tested" and
  "well-tested" do, "untested" does not; the project's name counts also
  inside a longer word ("HomeSMplug", "Home-SM"), never across a space. An
  item whose catalogue names nobody a label may show, and an
  item of a level the home does not know, is passed over. In a catalogue
  from any other address every item is shown as "From another source ·
  *host* · not made or tested by HomeSM", with the host the home itself
  was given, and no name of that catalogue's is in a label.
- **The check decides, and nobody waits for a person.** A submission is a
  form of the marketplace's public repository. Its automatic check reads the
  submission as data, installs and runs nothing from it, holds no secret and
  cannot write; another job, which reads nothing an author wrote but the
  checked file, adds what passed. What the check cannot judge is whether an
  item is useful or tells the truth, and the label says so. A person merges
  only what appears as HomeSM's own: the project's items and the list of its
  own apps (`apps.json`), which are pull requests.
- **An app is added by its link, once.** The author gives the repository's
  address in a form, from the account that owns the repository. For an
  organisation's repository anyone may send it, since the app's id names the
  organisation. Every release after that is checked by the robot, at most six
  hours after it was made, and listed when it passes: the release's
  two files, the manifest, the file's SHA-256, and that each program is one for
  the machine it is listed for. An app is not built from its source by the
  marketplace, and nobody reads its code: the label and the question before it
  is installed say so.
- **The author of an item is a GitHub account:** the one that sent the form,
  and only that account changes the item later, by its permanent number. For
  an app it is the repository's owner. When GitHub gives an app's repository
  or its owner another number, its updates stop: in the list until a
  maintainer has looked, and in a home that has the app for good, unless a
  person removes it and installs it again from the new owner. The catalogue
  names it by the login it has at each publishing. An item that
  takes over from an abandoned one is an item of its own, with an id of its
  own, that names the other in `replaces`. A home that has the abandoned
  item keeps it: its devices go on running, the Marketplace lists it as an
  item the catalogue no longer holds, and no update is offered. The new
  item is installed in its place by hand, after the old one is removed,
  which a home allows once no device uses its description. The app shows
  nothing of `replaces` yet.
- **Sharing takes one tick box** in the form, with which a
  contributor states that they may share the item; contributed data items
  carry the marketplace repository's one licence, and an app its author's.
  This is a legal choice, confirmed with legal advice before the marketplace is public.
- **What protects a home.** A data item brings no code. An app is a program with
  HomeSM's own rights on the machine, and says so before it is installed.
  Only an administrator installs one, and nothing updates by itself. An
  item's file is used only with the SHA-256 and the size its catalogue
  names. A description or a recipe passes the check that a file imported by
  hand passes, and a description also the rules
  [above](#a-description-from-the-marketplace). In HomeSM's own catalogue an app's files must also be releases of the
  repository the catalogue names for it. The catalogue itself is as
  trustworthy as the marketplace's repository on GitHub and the address it is
  served from: whoever took over either could offer an item, an app too, under
  a wrong label, or hide a withdrawal. They could install nothing by
  themselves and not replace HomeSM.
- **Taking back an item.** The catalogue carries a list of withdrawn
  versions, and one of blocked items and repositories, of which no version is
  installed again. The core warns about an installed one and offers the fix;
  an app it stops, and it says why on the app's page. Nothing is removed:
  the app's devices and settings stay for the version that is good again.
  The warning about a withdrawn version outlives the entry: a
  catalogue that leaves it out, an old one served again among them, does
  not end it. A block ends with a later catalogue that no longer has it.
- An item installed from a file is checked the same way, against the entry
  that the catalogue the home holds has for it. A description or a recipe
  that no catalogue names is no item: a person imports it in the
  description editor or among the recipes, and it is the home's own.

## The catalogue

The marketplace publishes one catalogue: every item's manifest, its level
and its author, the machines it supports, its memory figure on a small board
and its versions, each with its file's address, SHA-256 and size; the
versions that were withdrawn, each with its reason; and the items and
repositories that are blocked. Its shape is defined in
[`catalogue.schema.json`](../../contracts/schemas/catalogue.schema.json),
with examples in
[`contracts/examples/marketplace/`](../../contracts/examples/marketplace/).

| Member | What it holds |
|---|---|
| `kind` | `catalogue` |
| `issued` | when the catalogue was made, in seconds since 1970. A catalogue carries no time at which it ends: nothing has to be made again for it to stay good |
| `items` | one entry for each item: its `level` (`official` or `community`), its `author`, for an official item what it was `tested_with`, the `manifest` of its newest version, and its `versions` |
| `author` | who the label names: `name`, and for a community item the GitHub `login` and the account's permanent number `id`, which stays when a login is changed |
| `repository` | for an app: its author's repository on GitHub, `<owner>/<name>` in lower case, with the permanent numbers of the repository (`id`) and its owner (`owner`). Its versions' files are the repository's releases |
| `withdrawn` | the withdrawn versions, each with its `id`, `version` and `reason` |
| `blocked` | whole items (`id`) and whole repositories (`repository`), each with its `reason`. A blocked repository's app is refused from a link too |

- **One file,** `catalogue.json`: plain JSON that holds the data items, the
  apps, the withdrawn versions and the blocked items. It lies on the branch
  `published` of the marketplace's repository,
  [github.com/homesm/homesm-marketplace](https://github.com/homesm/homesm-marketplace),
  with the data items' files beside it, and GitHub serves both over HTTPS.
- **An app's file comes from its own repository.** A home takes an app from
  HomeSM's own catalogue only when the address of every one of its versions is
  a file below `https://github.com/<repository>/releases/download/`, with the
  `repository` the catalogue names for it: the same account and the same name,
  letter for letter, and no step up
  ([where a file may lie](update-files.md#what-a-reader-checks)). An app with a
  file anywhere else is passed over whole: it is not listed and cannot be
  installed, and the rest of the catalogue stands. So a file's address and the
  repository a person reads before installing always agree.
- **A data item's file comes from the branch the catalogue is on.** By the same
  rule a home takes a data item from HomeSM's own catalogue only when the file
  of every one of its versions lies below the catalogue's own folder,
  `https://raw.githubusercontent.com/homesm/homesm-marketplace/published/`.
- **A catalogue from another address** is the choice of whoever set
  `--catalogue`. Its items are listed "From another source", and their files may
  lie at any `https` address.
- **A home's core reads it itself,** from the address built into the
  program,
  `https://raw.githubusercontent.com/homesm/homesm-marketplace/published/catalogue.json`,
  or from the one its option `--catalogue` gives: when the Marketplace page is
  opened, when an administrator asks, and 24 hours after it last did. It keeps
  the file as it was fetched, with the time of the fetch and the address it was
  fetched from, and the page shows that time
  ([API](api.md#the-marketplace)). A catalogue kept from another
  address than the one the program reads now is dropped when the program
  starts: nothing of it is shown under the labels of this address.
- **A file that is gone.** The file of a data item's version before stays
  until the item changes again, so that a home whose catalogue is older than
  what is published still installs what it lists. When it changed twice, or an
  author deleted a release, that home gets no file for the version: the core
  reads the catalogue again, once, and answers that the list changed.
- **Which catalogue a home holds:** the newest one it fetched. It is read
  again, from the data folder, every time it is used. A catalogue that is
  larger than its limit, that is not JSON, that is another kind of
  document, that breaks a limit of this page, or whose own time (`issued`)
  is more than a day ahead of the home's clock is refused, and not kept. A
  catalogue is not compared with the one that is held: nothing proves which of
  two is the later, and a rule
  that kept the later one would let a single false catalogue, dated years
  ahead, shut out every true one after it.
- **Whose word the level is:** the host's. A home shows an `official` item
  as Official only when its catalogue came from the address built into the
  program; a catalogue from any other address shows every item as from
  another source ([Labels and trust](#labels-and-trust)).
- **What a home does not know, it passes over:** a field; an item of a
  level it does not know, which it does not list; and an item of a kind it
  does not know, which it installs nothing of. So the marketplace can add
  to the catalogue without a new version of every home.
- Updates are offered, never forced; when one fails, the version before stays
  ([apps](apps.md)).

| Limit | Value |
|---|---|
| The catalogue | 4 MiB |
| Items in a catalogue | 2,000, each id once |
| Versions of an item | 20, the newest first |
| Withdrawn versions; blocked items and repositories | 2,000 each, each with a reason of at most 200 characters, in English |
| An item's file, as a catalogue may name one | 256 MiB; a home installs a data item's file of at most 1 MiB and an app's of at most 16 MiB ([An item's file](#an-items-file)) |
| An address | an `https` address of at most 500 characters |
| A version | 64 characters |

A reader fetches no more bytes than the catalogue or an item's file may
have.

The marketplace's repository builds the catalogue: it writes each item's
manifest, numbers the versions and keeps, beside the catalogue, a record of
everything it ever published. The program's side of this page is built for
the kinds that can be installed ([What the app installs](#what-the-app-installs)),
and so are the marketplace's repository, its check, its robot and its
catalogue. `tools/marketplace-run/run.sh` shows the two together in
containers, with a stand-in for GitHub: a recipe, a description, a card, a
page and an app, from the form to another home.
