# HomeSM Remote Link

Remote Link gives a home its own address on the internet, for people who do
not want to set up a way in themselves. It is one of
[several ways](README.md), is off until an administrator turns it on, and is
for testing now.

## Turning it on and off

1. An administrator opens **Settings › Remote Link** and presses **Connect
   this home**. The page shows a link and its QR code.
2. The link opens the account pages. Sign in with a code sent to your e-mail
   and confirm the home.
3. The page then shows the home's address, with a QR code for the phone. Sign
   in there as at home.

Nothing is opened on the router: the home connects outward, to port 443.
**Turn off** stops the address at once. **Remove this home from the
account**, under Details, also erases the home's keys for it.

## What it can see

- **Not the content.** The connection is encrypted between the phone or
  browser and the home, and the key of the home's certificate never leaves
  the home. Remote Link passes the encrypted connection on.
- **Not the people.** They sign in at the home. The Remote Link account opens
  no home.
- **What it does see:** which home is asked for, how much data passes, the
  internet address a connection comes from while it lasts, and the details of
  the account.
- **What rests on trust.** Remote Link gives out the homes' addresses, so a
  browser relies on it to give yours to your home only. The HomeSM app does
  not: it knows the home's own key from pairing.

## Settings

| Setting | What it does |
|---|---|
| **Through Remote Link: paired apps only** | a browser that comes through Remote Link sees one page that says so; phones paired with the home work as before |
| **From outside: post-quantum connections only** | refuses connections from outside that cannot make the post-quantum key exchange, and signs out devices that were used without it. Traffic recorded today then cannot be read later with a quantum computer |

Both are off until an administrator turns them on. The post-quantum key
exchange is used in any case where the browser can make it.

## When it stops

When Remote Link cannot be reached, or the subscription ends, only the way in
from outside stops. The home, its rules, its history and the phones at home
go on as before. The keys are in no backup, so a home restored from one is
connected again by an administrator.
