# The Spotify module

The module `spotify` ("Spotify") brings in what a Spotify account plays on
its Spotify Connect devices (speakers, TVs, phones, computers, the Spotify
app anywhere): play, pause, skip, the volume, the device it plays on, a
playlist to start, and shuffle; so a rule can start music. It is a role of
the HomeSM executable (`homesm module spotify`) and speaks the
[module protocol](../contracts/module-protocol.md). It offers `setup` and
`remove`, and one set-up flow, `sign_in` ("Sign in with Spotify"). Like
every module it is off until someone turns it on, under "Add a device › An
account or a service".

Everything goes through Spotify's servers, so a rule that uses the account
is marked as needing the internet
([rules.md, "Where it runs, what it needs"](../contracts/rules.md#where-it-runs-what-it-needs)).

**Premium.** Spotify lets other programs control playback only on a
Premium account. An account without it is added all the same: HomeSM shows
what plays on it, and refuses every command at once (1002, "Spotify lets
other programs control playback only on a Premium account").

## Signing in

On Spotify's own page, with OAuth 2.0's authorization code and PKCE
(RFC 7636, `S256`); HomeSM never sees the password
([writing a module](../development/modules.md#signing-in-to-a-makers-cloud)):

1. **The link.** The step links to Spotify's sign-in page
   (`https://accounts.spotify.com/authorize`, with HomeSM's client id, the
   redirect address, the scopes below, a new `state`, the code challenge
   and `show_dialog=true`, so that the person always sees what they allow
   and may change account).
2. **Back with a code.** Spotify sends the person on to HomeSM's page at
   the redirect address, which shows the code. The person pastes the code,
   or that page's whole address, into the step's one field. An address of
   another sign-in (another `state`), or one that says the person refused,
   brings the step back with what to do.
3. **The tokens.** The module trades the code and the verifier for tokens
   at `https://accounts.spotify.com/api/token`, asks Spotify who signed in
   (`GET /v1/me`), and the flow ends: the account is a device, its name at
   Spotify given to the core once as the suggested name ("Spotify (Anna)").

Signing in again with the same account renews its sign-in and keeps its
device. A device is removed in HomeSM; its refresh token is forgotten.
Spotify offers no way for a program to end a sign-in: the person removes
HomeSM's access under their Spotify account's apps.

**The scopes:** `user-read-playback-state`, `user-modify-playback-state`,
`user-read-currently-playing`, `playlist-read-private` and
`playlist-read-collaborative`. Nothing else of the account is read.

**An account is known by a hash.** A Spotify user id can be the person's
own user name, so the module keeps none: the device's id is `spotify_` and
the first 16 hexadecimal digits of the SHA-256 of the user id, its
identifier `vendor` `spotify:<the same>`.

## What HomeSM must register

- **An app** in Spotify's developer dashboard, with the Web API, its
  redirect address HomeSM's page `https://home-sm.com/signed-in/` (Spotify
  takes only HTTPS addresses, or `http://127.0.0.1` on the machine itself),
  and its client id set when HomeSM is built (`HOMESM_SPOTIFY_CLIENT_ID`;
  the same variable at run time takes precedence; `HOMESM_SPOTIFY_REDIRECT_URI`
  for another redirect address). No client secret: PKCE takes its place.
  Without a client id the flow ends at once with "Signing in is not
  available" and asks Spotify nothing.
- **Extended quota.** A new Spotify app is in development mode: only the
  accounts listed in its dashboard can sign in. For everyone to sign in,
  the project applies to Spotify for extended quota mode, which Spotify grants
  to organisations, not to individuals.
- **The page that shows the code** at the redirect address: a static page
  of HomeSM's that shows the `code` of its address, with a button to copy
  it, and says to paste it in HomeSM. It sends nothing anywhere: the code
  is useless without the verifier, which never leaves the module.

## Spotify's Web API

HTTPS through the module kit's client, one request at a time from a task
of its own, each request at most 30 s, an answer at most 512 KiB. The
access token lasts an hour and is kept in memory only; it is renewed when
a request is due and it ends within five minutes, so an account that is not
asked costs no renewal. Spotify may give a new refresh token with a renewal:
the new one is kept.

| Request | When |
|---|---|
| `POST https://accounts.spotify.com/api/token` (`authorization_code`, with `code_verifier`) | signing in |
| `POST …/api/token` (`refresh_token`) | when a request is due and the access token ends within five minutes, at most about once an hour |
| `GET /v1/me` | signing in |
| `GET /v1/me/player?additional_types=episode` | as the track that plays ends (2 s after), at most 30 s apart while something plays; every 2 minutes while nothing does; a second after each command |
| `GET /v1/me/player/devices` | every 10 minutes, and when the player names a device the list does not have |
| `GET /v1/me/playlists?limit=50` | every hour |
| `PUT /v1/me/player/play`, `…/pause`, `POST …/next`, `…/previous`, `PUT …/volume`, `…/shuffle`, `PUT /v1/me/player` (transfer), `PUT …/play` with `context_uri` | a command |

**Why it reads on a timer.** Spotify's Web API pushes nothing to other
programs, so the player is read; its reads follow what plays, so a song's
change is seen as it ends, and nothing more often than every 30 s. Spotify
limits an app's requests in a rolling 30 seconds across all its users, so
every home's module asks little. A day of four hours of music costs about
500 reads of the player, 150 of the devices and 24 of the playlists.

**Spotify's answers:** 401 renews the access token and asks once more; a
renewal Spotify refuses (`invalid_grant`: the person removed HomeSM's
access) holds the account off for six hours, its commands fail with
"Spotify ended the sign-in", and the health says to sign in with Spotify
again; 429 waits as `Retry-After` says (1 s to an hour); a failed read is
tried again after 1, 2, 5, then every 10 minutes.

## The device

One device per account: kind `media_player`, maker Spotify, model
"Spotify Connect", its description saying whether it is Premium.

| Part | Capability | Values | Commands |
|---|---|---|---|
| `main` | `media_playback` | `state` (`playing`, `paused`, `stopped` when nothing plays on any device), `title`, `artist` (an episode's show), `album`, `art` (the largest cover's `https://` address) | `play`, `pause`, `stop` (as pause), `next`, `previous` |
| `main` | `volume` | `volume` (the device that plays), `muted` (true at 0 %) | `set_volume`, `mute` (to 0 %, and back to the volume before) |
| `device` ("Spotify device") | `choice` | `option`: the Connect device it plays on | `choose`: play on that device |
| `playlist` ("Playlist") | `choice` | `option`: the playlist it plays from, when it is one of the account's | `choose`: play that playlist, on the device that plays now or Spotify's own choice |
| `shuffle` ("Shuffle") | `onoff` | `on` | `turn_on`, `turn_off`, `toggle` |

The `device` part's options are the account's Connect devices (at most 20;
devices Spotify marks as restricted are left out), the `playlist` part's
its playlists (at most 50, a second of the same name numbered "Mix (2)"),
each name at most 60 characters. They are the part's limit `option`, sent
again in an inventory update when they change. A rule that starts music
chooses a playlist (and, first, the device).

## Commands

A command is checked at once: a part, a command or an argument it does not
have is refused (1001, 1002, 1003), as is a device or a playlist not in the
part's options; any command of an account without Premium is 1002. Then it
goes to Spotify, and:

- **`confirmed`** when the player, read a second later, shows it done
  ("Spotify's player reported paused"): playing or paused, another track
  for a skip, the new volume, the chosen device, the shuffle as set;
- **`sent`** when Spotify took it (2xx) but its player did not show it
  within 10 s;
- **`failed`** with Spotify's reason: no device active ("start it on a
  device, or choose one under Spotify device"), Premium required, too many
  requests, the sign-in ended, no connection.

## Health

`ok`, with "Not signed in" while no account is; `degraded` with each
account's problem (a sign-in Spotify ended, reads that failed) and when a
file cannot be read.

## Its files

In the module's data folder, each written whole through a temporary file
and renamed into place:

- `accounts.json`, format 1: each account's device id and whether it is
  Premium. No names.
- `secrets.json`, format 1, readable and writable by the module's user only
  (mode 0600): each account's refresh token. Never logged.

`backup` copies both. A file that cannot be read leaves the module without
accounts, its health `degraded` with the reason, and the file untouched.

## Limits

| Limit | Value |
|---|---|
| Accounts | 4 |
| Requests | one at a time; 32 waiting |
| One request | 30 s; an answer at most 512 KiB |
| The player read | as a track ends, at most every 30 s while playing; every 2 minutes otherwise; 1 s after a command |
| Devices, playlists | every 10 minutes, every hour; 20 devices, 50 playlists, names of 60 characters |
| Commands waiting for their outcome | 32 per account; `sent` after 10 s |
| A failed read again | 1, 2, 5, then 10 minutes; a refused sign-in 6 hours |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| Memory cap | 32 MiB |

## How it is verified

- **Unit tests:** every command as the Web API's request (method, path,
  `device_id`, `volume_percent`, the body of a transfer and of a playlist
  played), the access token never in a request's description; the player
  read (a track with its artists, the largest cover, the playlist it plays
  from, an episode's show, nothing playing as 204, an answer that is not
  JSON); devices (a restricted one left out), playlists (one of the same
  name numbered), the account and Premium; Spotify's refusals told apart
  (401, Premium required, no active device, 429 with its default wait,
  another); the account's id a hash; the secrets never shown.
- **End to end** (`tests/e2e.rs`), the test acting as the core against a
  fake of Spotify's accounts service and Web API on this machine: the link
  with PKCE; an address of another sign-in refused, then signed in; the
  device with its kind, parts and suggested name, and an id that is not the
  user name; the short first token renewed before the first read; what
  plays, the device it plays on, and the options of devices and playlists
  in an inventory update; pause, a playlist on the device that plays, the
  volume, a skip, another device and shuffle, each confirmed by the player
  read after it; five commands refused; the refresh token in
  `secrets.json` (0600), no name in either file; the sign-in ended by
  Spotify, the command failed and the health saying so; a restart with the
  account back without a name; a second account without Premium shown and
  its commands refused; an account removed and its token forgotten; and
  without a client id signing in not offered and Spotify not asked.
- **Not verified:** anything against Spotify itself: there is no app and
  no account. The requests, the answers' shapes and the refusals' reasons
  (`PREMIUM_REQUIRED`, `NO_ACTIVE_DEVICE`) are from Spotify's Web API
  reference as of November 2026. That `PUT …/play` with a playlist plays it
  on the device given; how soon a real player shows a command done (the
  module waits up to 10 s, then says `sent`); Spotify's real rate limit for
  an app with many homes. Memory, CPU and size on a small board: nothing was
  measured.

## What it does not cover

- Playing a track, an album or a podcast by name or address, search, the
  queue, liked songs, repeat, seeking.
- Spotify Connect on the home network itself (finding speakers by mDNS
  without the cloud) and playing Spotify through HomeSM's own speakers.
- An account without Premium being controlled (Spotify does not allow it).
- Ending a sign-in at Spotify from HomeSM (Spotify has no such request).
