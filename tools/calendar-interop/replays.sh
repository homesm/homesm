#!/bin/sh
# Requests as an iPhone's Calendar and Android's DAVx5 send them, replayed
# with curl against a CalDAV server, each answer checked for what the client
# reads in it. The bodies follow what the clients' public documents and the
# RFCs they cite show (sabre.io's notes on iOS, DAVx5's technical
# information, RFC 4791, RFC 6578, RFC 6764); none is copied from a capture.
#
#   sh replays.sh <server root, e.g. http://host:8100> <login> <password>
set -eu
root="$1"; login="$2"; password="$3"
fails=0
ask() { # method path depth body expect...
  m="$1"; p="$2"; d="$3"; b="$4"; shift 4
  out=$(curl -s -u "$login:$password" -X "$m" -H "Depth: $d" -H 'Content-Type: application/xml; charset=utf-8' \
    --data-binary "$b" -w '\nHTTP %{http_code}' "$root$p")
  for want in "$@"; do
    if printf '%s' "$out" | grep -q -- "$want"; then echo "ok   $m $p: $want"; else echo "FAIL $m $p: $want"; fails=$((fails+1)); printf '%s\n' "$out" | head -c 1500; echo; fi
  done
}

# RFC 6764: the well-known address leads to the root.
code=$(curl -s -o /dev/null -w '%{http_code} %{redirect_url}' "$root/.well-known/caldav")
case "$code" in 30[1278]*"/dav/"*) echo "ok   well-known: $code";; *) echo "FAIL well-known: $code"; fails=$((fails+1));; esac

# iOS: who is signed in, asked of the root, with Apple's and CalendarServer's properties.
ios_root='<?xml version="1.0" encoding="UTF-8"?>
<A:propfind xmlns:A="DAV:"><A:prop><A:current-user-principal/><A:principal-URL/><A:resourcetype/></A:prop></A:propfind>'
ask PROPFIND /dav/ 0 "$ios_root" "current-user-principal" "/dav/principals/$login/" "HTTP 207"

# iOS: the principal's calendar home and what it may do.
ios_principal='<?xml version="1.0" encoding="UTF-8"?>
<A:propfind xmlns:A="DAV:" xmlns:B="urn:ietf:params:xml:ns:caldav" xmlns:C="http://calendarserver.org/ns/">
<A:prop><B:calendar-home-set/><B:calendar-user-address-set/><A:current-user-principal/><A:displayname/>
<C:dropbox-home-URL/><C:email-address-set/><C:notification-URL/><A:principal-collection-set/>
<A:principal-URL/><A:resource-id/><B:schedule-inbox-URL/><B:schedule-outbox-URL/><A:supported-report-set/></A:prop></A:propfind>'
ask PROPFIND "/dav/principals/$login/" 0 "$ios_principal" "/dav/calendars/$login/" "404 Not Found" "HTTP 207"

# iOS: the home at depth 1, the calendars with their colour, order, ctag and sync token.
ios_home='<?xml version="1.0" encoding="UTF-8"?>
<A:propfind xmlns:A="DAV:" xmlns:B="urn:ietf:params:xml:ns:caldav" xmlns:C="http://calendarserver.org/ns/" xmlns:D="http://apple.com/ns/ical/">
<A:prop><A:add-member/><D:calendar-color/><D:calendar-order/><B:calendar-description/><C:getctag/>
<A:current-user-privilege-set/><A:displayname/><A:resourcetype/><B:supported-calendar-component-set/>
<A:sync-token/><A:owner/></A:prop></A:propfind>'
ask PROPFIND "/dav/calendars/$login/" 1 "$ios_home" "<c:calendar/>" "calendar-color" "getctag" "write-content" "<c:comp name=\"VEVENT\"/>" "HTTP 207"

# DAVx5: the same discovery in its own words, then a sync of one calendar.
davx5_find='<?xml version="1.0" encoding="UTF-8"?>
<propfind xmlns="DAV:" xmlns:CAL="urn:ietf:params:xml:ns:caldav"><prop><current-user-principal/><CAL:calendar-home-set/></prop></propfind>'
ask PROPFIND /dav/ 0 "$davx5_find" "current-user-principal" "HTTP 207"
cal=$(curl -s -u "$login:$password" -X PROPFIND -H 'Depth: 1' --data-binary "$ios_home" "$root/dav/calendars/$login/" \
  | tr '<' '\n' | grep -o "d:href>/dav/calendars/$login/[^<]*" | sed 's/d:href>//' | sed -n 2p)
echo "     calendar: $cal"
davx5_sync='<?xml version="1.0" encoding="UTF-8"?>
<sync-collection xmlns="DAV:"><sync-token/><sync-level>1</sync-level><prop><getetag/></prop></sync-collection>'
ask REPORT "$cal" 1 "$davx5_sync" "<d:sync-token>" "HTTP 207"
davx5_old='<?xml version="1.0" encoding="UTF-8"?>
<sync-collection xmlns="DAV:"><sync-token>http://home-sm.com/ns/sync/full-0</sync-token><sync-level>1</sync-level><prop><getetag/></prop></sync-collection>'
ask REPORT "$cal" 1 "$davx5_old" "valid-sync-token" "HTTP 403"
davx5_query='<?xml version="1.0" encoding="UTF-8"?>
<CAL:calendar-query xmlns="DAV:" xmlns:CAL="urn:ietf:params:xml:ns:caldav"><prop><getetag/></prop>
<CAL:filter><CAL:comp-filter name="VCALENDAR"><CAL:comp-filter name="VEVENT"><CAL:time-range start="20261101T000000Z"/></CAL:comp-filter></CAL:comp-filter></CAL:filter></CAL:calendar-query>'
ask REPORT "$cal" 1 "$davx5_query" "HTTP 207"
ask PROPFIND "/dav/calendars/$login/" infinity "$ios_home" "propfind-finite-depth" "HTTP 403"

echo "done: $fails failed"
[ "$fails" -eq 0 ]
