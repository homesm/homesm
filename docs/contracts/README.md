# Contracts

The agreements between the parts of HomeSM. Each has a machine-readable
definition in
[`contracts/`](../../contracts/), a page here that explains it, and examples
that are checked with it.

| Contract | Between | Definition | Page |
|---|---|---|---|
| The capability catalogue, kinds and units | every part | [`contracts/capabilities/`](../../contracts/capabilities/), [`kinds.yaml`](../../contracts/kinds.yaml), [`units.yaml`](../../contracts/units.yaml) | [capabilities](capabilities.md) |
| Rules, routines, scenes and recipes | the editor, the core, the marketplace | [`rule.schema.json`](../../contracts/schemas/rule.schema.json) | [rules](rules.md) |
| The module protocol | the core and every module | [`module-protocol.schema.json`](../../contracts/schemas/module-protocol.schema.json) | [module protocol](module-protocol.md) |
| The API | the core and the UI, tools, other systems | [`openapi.yaml`](../../contracts/api/openapi.yaml) | [API](api.md) |
| Device descriptions | the marketplace, people and the protocol modules | [`device-description.schema.json`](../../contracts/schemas/device-description.schema.json) | [device descriptions](device-descriptions.md) |
| A country's holidays, compiled | `tools/holidays/` and the core | [`holidays.schema.json`](../../contracts/schemas/holidays.schema.json) | [holidays](holidays.md) |
| The manifest with its permissions, and the marketplace catalogue | authors, the marketplace's repository and the core | [`manifest.schema.json`](../../contracts/schemas/manifest.schema.json), [`catalogue.schema.json`](../../contracts/schemas/catalogue.schema.json) | [marketplace](marketplace.md) |
| Apps: an app's release | authors, the core and the marketplace's repository | [`app-release.schema.json`](../../contracts/schemas/app-release.schema.json) | [apps](apps.md) |
| Cards people make for the home screen: what a card says it is, and the interface it speaks | authors, the core, the UI and the marketplace's repository | [`card.schema.json`](../../contracts/schemas/card.schema.json) | [cards](cards.md) |
| Shared pages: a page of the home screen with blanks for the things of a home | the core, the UI and the marketplace's repository | [`page.schema.json`](../../contracts/schemas/page.schema.json) | [shared pages](pages.md) |
| The tunnel and the licence token | the home and Remote Link's relays | [`tunnel.schema.json`](../../contracts/schemas/tunnel.schema.json), [`licence-token.schema.json`](../../contracts/schemas/licence-token.schema.json) | [remote-access protocol](remote-access-protocol.md) |
| The account service's API and the signature on its calls | the home, the relays, Stripe and Remote Link's account service | [`contracts/remote-link/openapi.yaml`](../../contracts/remote-link/openapi.yaml) | [remote-access protocol, "Calls to the account service"](remote-access-protocol.md#calls-to-the-account-service) |
| The signed list of the account service's keys, and the service root's keys | Remote Link's account service, the home and the relays | [`service-keys.schema.json`](../../contracts/schemas/service-keys.schema.json), [`service-root-keys.schema.json`](../../contracts/schemas/service-root-keys.schema.json), [`contracts/keys/service-root-keys.json`](../../contracts/keys/service-root-keys.json) | [remote-access protocol, "Keys"](remote-access-protocol.md#keys) |
| The local MCP server's tools (in testing) | the core and AI assistants | [`contracts/mcp/tools.json`](../../contracts/mcp/tools.json), [`mcp-tools.schema.json`](../../contracts/schemas/mcp-tools.schema.json) | [MCP](mcp.md) |
| Update files: the channel documents and the release documents | the release tool, every home and our servers | [`channel.schema.json`](../../contracts/schemas/channel.schema.json), [`release.schema.json`](../../contracts/schemas/release.schema.json) | [update files](update-files.md) |
| The app's link: pairing, the link key, TLS and the inside layer | the core and the HomeSM app on a phone | [`openapi.yaml`](../../contracts/api/openapi.yaml) (`/phones`) and the crate `homesm-link` | [app's link](app-link.md) |
| OAuth for assistants that connect from away (in testing, offered to nobody) | the core and AI assistants' clients | [`oauth.schema.json`](../../contracts/schemas/oauth.schema.json) | [MCP, "From anywhere"](mcp.md#from-anywhere) |
| The record of changes and its versions | the core's `home.db`, the API and the UI | [`change.schema.json`](../../contracts/schemas/change.schema.json) | [API, "The record of changes"](api.md#the-record-of-changes) |
| The lock file of the subsystems | packaging, a release and each subsystem's repository | [`subsystems-lock.schema.json`](../../contracts/schemas/subsystems-lock.schema.json), [`subsystems.lock`](../../subsystems.lock) | [checks and releases, "The lock file of the subsystems"](../development/ci.md#the-lock-file-of-the-subsystems) |

Types used by several contracts (ids, durations, instants, quality, colours,
causes, outcomes) are in
[`common.schema.json`](../../contracts/schemas/common.schema.json).

## How they are checked

- **The definitions and examples:** `tools/contracts/validate.mjs` compiles
  every schema, checks the catalogue and every example against its schema,
  and follows the references between them: units, kinds, capabilities and
  their values, commands, arguments and events; routines, scenes and blanks;
  bindings, polls and settings in device descriptions; files in manifests;
  the update documents, the order of their times, that they name files and an
  image of HomeSM's own repository only, and that the refused ones are
  refused; the list of the service root's keys that programs are built
  with, which holds no test key; the marketplace catalogue's examples
  with their manifests; `$ref`s in the API file; the MCP tools' input
  schemas, with example calls checked against them. An example file is named
  `<name>.<what>.json` or `.yaml`, where `<what>` (`rule`, `routine`,
  `scene`, `recipe`, `message`, `device`, `manifest`, `licence`, `tunnel`,
  `call`, `change`, `lock`, `channel`, `catalogue`, `release`,
  `service-keys`, `service-root-keys`, `oauth`, `holidays`)
  picks its schema. The examples of the Remote Link contract, in
  `contracts/remote-link/examples/`, are named `<name>.<Schema>.json` after a
  component schema of the account service's API file and are read closed:
  an example holds only what its schema names. Every body of a call, every
  alternative of a body and every error code has an example, and the
  signatures in the examples are verified: the signed requests against their
  key, the list of keys against the example of the service root's keys, the
  licence tokens and the signed services answer against that list, the
  tunnel's proofs against their pairs. The times of a licence example agree
  with each other (`exp` after `iat`, at most 4 days after it, and in grace
  not after `grace_until`). The keys that sign in these examples are test
  keys made from bytes written in the tests of the crate
  `homesm-remote-link-proto`: anyone can sign with them, and no program may
  trust them.
- **Links:** `tools/contracts/links.mjs` follows every link between the
  pages, headings included.
- **The code:** the core's API answers are tested against `openapi.yaml`;
  the UI's types are generated from it; the module protocol is tested from
  both sides with the example messages; rule documents the editor writes are
  checked with the schema in the UI's tests; the crate
  `homesm-remote-link-proto` reads every example of the tunnel, the licence
  token and the account service's API into its types, verifies their
  signatures, and is checked against a second implementation, Node.js 24, both
  ways ([the remote-access protocol](remote-access-protocol.md)).
- **Every run of `tools/check.sh`** and every CI run includes the contract
  check.

## Rules for every contract

- **Contracts first.** A change to how parts talk starts with a change here,
  checked, and only then in code.
- **Stored documents carry a format number** (`format: 1`) and protocols a
  version. A change that an older reader would misunderstand raises it; the
  reader converts older documents and refuses newer ones it does not know.
- **Additions that change nothing** (an optional field, a new message, a new
  capability) do not raise a number, and every reader ignores what it does
  not know. One exception: a line of the tunnel between a home and a relay
  is read strictly, and a field or a value its version does not have ends
  the tunnel; there a change to the messages is a new version, which the
  two agree on first
  ([remote access protocol, "The tunnel"](remote-access-protocol.md#the-tunnel)).
- **Everything is bounded:** every list, message and document has a stated
  limit.
- **Ids are stable; names are labels.** Renaming never breaks a reference.

## Formats

Contracts written by people (the catalogue, device descriptions) are YAML;
documents written by programs (rules, manifests, messages, tokens) are JSON.
YAML here follows YAML 1.2: `on`, `yes` and `no` are text, and `0x0006` is a
number.
