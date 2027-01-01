#!/bin/sh
# Walks the sign-in of an AI assistant from away (docs/contracts/mcp.md, "From
# anywhere") against the real program, with curl, on one machine:
#
#   packaging/run.sh sh tools/oauth-walk/walk.sh
#
# It starts a core with an empty data folder, sets a home up, and reaches it
# two ways: straight, as the home's network does, and through away.mjs, which
# begins every connection with a PROXY line naming a public address, as a
# visitor from the internet arrives. It then does what an assistant's client
# does: the 401 and the metadata, a registration, the page's question as a
# signed-in person, the code exchanged, an MCP call, a refresh, the refusals
# (a wrong verifier, a code used twice, a wrong resource, a code that ended,
# too many registrations) and the withdrawal. Every step says ok or FAILED;
# the script exits 1 when one failed.
#
# The program: $HOMESM, or the development build of this tree. The ports:
# $WALK_CORE_PORT (19360) and $WALK_AWAY_PORT (19361). A client that names
# itself by a document of its own is not walked here: the home would fetch
# that document from the internet.
set -eu
cd "$(dirname "$0")/../.."

core_port="${WALK_CORE_PORT:-19360}"
away_port="${WALK_AWAY_PORT:-19361}"
visitor="${WALK_VISITOR:-203.0.113.7}"
homesm="${HOMESM:-${CARGO_TARGET_DIR:-target}/debug/homesm}"
here="http://127.0.0.1:$core_port"
away="http://127.0.0.1:$away_port"
work=$(mktemp -d)
failed=0
core_pid=""
away_pid=""

stop() {
  [ -n "$away_pid" ] && kill "$away_pid" 2>/dev/null || true
  [ -n "$core_pid" ] && kill "$core_pid" 2>/dev/null || true
  [ -n "$core_pid" ] && wait "$core_pid" 2>/dev/null || true
  rm -rf "$work" 2>/dev/null || true
}
trap stop EXIT

ok() { printf 'ok      %s\n' "$1"; }
bad() {
  printf 'FAILED  %s\n' "$1"
  [ -n "${2:-}" ] && printf '        %s\n' "$2"
  failed=1
}
# check <what> <got> <wanted>
check() {
  if [ "$2" = "$3" ]; then ok "$1"; else bad "$1" "got '$2', wanted '$3'"; fi
}
# has <what> <text> <part>
has() {
  case "$2" in
    *"$3"*) ok "$1" ;;
    *) bad "$1" "'$3' is not in '$2'" ;;
  esac
}

# http <curl arguments>: the status in $status, the body in $work/body, the head in $work/head.
http() {
  status=$(curl -s -o "$work/body" -D "$work/head" -w '%{http_code}' "$@") || status=000
}
# field <a.b.c>: that field of the JSON body.
field() {
  node -e 'let v;try{v=JSON.parse(require("fs").readFileSync(process.argv[1],"utf8"))}catch{v={}}for(const k of process.argv[2].split("."))v=v==null?undefined:v[k];process.stdout.write(v===undefined?"":typeof v==="string"?v:JSON.stringify(v))' "$work/body" "$1"
}
# header <name>: that header of the answer.
header() {
  tr -d '\r' <"$work/head" | awk -v n="$1" 'BEGIN{n=tolower(n)":"} tolower($1)==n {sub(/^[^:]*: */,""); print; exit}'
}
# param <address> <name>: a parameter of an address's query.
param() {
  node -e 'process.stdout.write(new URL(process.argv[1]).searchParams.get(process.argv[2])??"")' "$1" "$2"
}
enc() { node -e 'process.stdout.write(encodeURIComponent(process.argv[1]))' "$1"; }
pkce() { node -e 'const c=require("crypto");const v=c.randomBytes(48).toString("base64url");console.log(v+" "+c.createHash("sha256").update(v).digest("base64url"))'; }

# mcp <address> <token>: tools/list of the newest revision.
mcp() {
  http -X POST "$1/mcp/v1" -H "Authorization: Bearer $2" -H 'Content-Type: application/json' \
    -H 'Accept: application/json, text/event-stream' -H 'MCP-Protocol-Version: 2026-07-28' -H 'Mcp-Method: tools/list' \
    -d '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}'
}
# asks <client> <redirect> <challenge> <resource> <state> [decision]: the page's question, as the signed-in person from away.
asks() {
  body=$(node -e 'const [c,r,ch,res,st,d]=process.argv.slice(1);console.log(JSON.stringify({request:{response_type:"code",client_id:c,redirect_uri:r,code_challenge:ch,code_challenge_method:"S256",resource:res,scope:"see control",state:st},...(d?{decision:d}:{})}))' "$@")
  http -X POST "$away/api/v1/assistants/authorize" -b "$work/away.jar" -H 'X-Requested-With: walk' -H 'Content-Type: application/json' -d "$body"
}
# token <field=value>...: the token endpoint, from away.
token() {
  set -- "$@" --
  while [ "$1" != "--" ]; do
    set -- "$@" --data-urlencode "$1"
    shift
  done
  shift
  http -X POST "$token_endpoint" "$@"
}

[ -x "$homesm" ] || { echo "no program at $homesm: build it first (cargo build -p homesm)" >&2; exit 2; }
ui=""
[ -f ui/dist/index.html ] && ui="--ui ui/dist"
# shellcheck disable=SC2086
"$homesm" core --data "$work/data" --listen "127.0.0.1:$core_port" --updates "" $ui 2>"$work/core.log" &
core_pid=$!
for _ in $(seq 1 50); do
  curl -sf "$here/api/v1/health" >/dev/null 2>&1 && break
  sleep 0.2
done
node tools/oauth-walk/away.mjs "$away_port" "$core_port" "$visitor" &
away_pid=$!
for _ in $(seq 1 50); do
  curl -sf "$away/api/v1/health" >/dev/null 2>&1 && break
  sleep 0.2
done
echo "HomeSM at $here; from away ($visitor) at $away${ui:+; with the web UI}"

# A home, with its administrator; the password is made here and kept nowhere.
password=$(node -e 'console.log(require("crypto").randomBytes(18).toString("base64url"))')
http -X POST "$here/api/v1/system/setup" -c "$work/home.jar" -H 'X-Requested-With: walk' -H 'Content-Type: application/json' \
  -d "{\"home_name\":\"Walk home\",\"person\":{\"name\":\"Amy\",\"user\":\"amy\",\"password\":\"$password\"},\"time_zone\":\"UTC\"}"
check "a home is set up" "$status" 200

echo "-- until an administrator lets assistants in"
http "$here/.well-known/oauth-authorization-server"
check "at home there is no OAuth" "$status" 404
http "$away/.well-known/oauth-authorization-server"
check "from away there is none either" "$status" 404
mcp "$away" none
check "the MCP endpoint refuses a caller from away" "$status" 403
http -X PATCH "$here/api/v1/assistants" -b "$work/home.jar" -H 'X-Requested-With: walk' -H 'Content-Type: application/json' -d '{"away":true}'
check "an administrator lets assistants connect from away" "$status $(field away)" "200 true"
http "$here/.well-known/oauth-authorization-server"
check "at home nothing changes" "$status" 404

echo "-- what the client finds"
http -X POST "$away/mcp/v1" -H 'Content-Type: application/json' -d '{}'
check "no token: 401" "$status" 401
challenge_header=$(header www-authenticate)
has "the 401 names the resource's metadata" "$challenge_header" 'Bearer resource_metadata="'
metadata=$(printf '%s' "$challenge_header" | sed 's/.*resource_metadata="\([^"]*\)".*/\1/')
http "$metadata"
check "the resource's metadata ($metadata)" "$status" 200
resource=$(field resource)
check "it names the MCP address the client used" "$resource" "$away/mcp/v1"
issuer=$(field authorization_servers.0)
has "crawlers are told to stay out" "$(header x-robots-tag)" noindex
http "$issuer/.well-known/oauth-authorization-server"
check "the authorization server's metadata" "$status $(field issuer)" "200 $issuer"
authorize_endpoint=$(field authorization_endpoint)
token_endpoint=$(field token_endpoint)
registration_endpoint=$(field registration_endpoint)
revocation_endpoint=$(field revocation_endpoint)
check "PKCE with S256 alone" "$(field code_challenge_methods_supported)" '["S256"]'
check "public clients alone" "$(field token_endpoint_auth_methods_supported)" '["none"]'
check "clients may name themselves by a document" "$(field client_id_metadata_document_supported)" true

echo "-- a client registers"
redirect="https://client.example/callback"
http -X POST "$registration_endpoint" -H 'Content-Type: application/json' -d "{\"client_name\":\"The walk\",\"redirect_uris\":[\"$redirect\"],\"token_endpoint_auth_method\":\"none\"}"
check "registered" "$status $(field token_endpoint_auth_method)" "201 none"
client=$(field client_id)
has "it has an id and no secret" "$client $(field client_secret)" "oc_"

echo "-- the page that asks"
set -- $(pkce)
verifier=$1
challenge=$2
http "$authorize_endpoint?response_type=code&client_id=$client&redirect_uri=$(enc "$redirect")&code_challenge=$challenge&code_challenge_method=S256&resource=$(enc "$resource")&state=walk-1"
if [ -n "$ui" ]; then
  check "the page is the web UI's" "$status $(header content-type)" "200 text/html; charset=utf-8"
  has "the page tells crawlers to stay out" "$(cat "$work/body")" 'name="robots" content="noindex, nofollow'
else
  check "without the web UI's files the page says so" "$status" 503
fi
http "$here/oauth/authorize?response_type=code"
check "at home there is no such page" "$status" 404
asks "$client" "$redirect" "$challenge" "$resource" walk-1
check "nobody signed in: nothing is asked" "$status" 401
http -X POST "$away/api/v1/session/sign-in" -c "$work/away.jar" -H 'X-Requested-With: walk' -H 'Content-Type: application/json' -d "{\"user\":\"amy\",\"password\":\"$password\"}"
check "the person signs in on the home's own page, from away" "$status" 200
asks "$client" "$redirect" "$challenge" "$resource" walk-1
check "the page learns who asks" "$status $(field client.name) $(field client.host) $(field levels)" '200 The walk client.example ["see","control"]'
asks "$client" "$redirect" "$challenge" "$resource" walk-1 control
went=$(field redirect)
has "the person allows it: the browser goes to the client" "$went" "$redirect?code="
check "with the client's state and the home's address" "$(param "$went" state) $(param "$went" iss)" "walk-1 $issuer"
code=$(param "$went" code)

echo "-- tokens"
token grant_type=authorization_code "code=$code" "client_id=$client" "code_verifier=$verifier" "redirect_uri=$redirect" "resource=$resource"
check "the code is exchanged" "$status $(field token_type) $(field expires_in) $(field scope)" "200 Bearer 3600 see control"
access=$(field access_token)
refresh=$(field refresh_token)
has "the answer is not to be kept by anyone between" "$(header cache-control)" no-store
mcp "$away" "$access"
check "an MCP call from away with the access token" "$status $(node -e 'process.stdout.write(String(JSON.parse(require("fs").readFileSync(process.argv[1],"utf8")).result.tools.length))' "$work/body")" "200 17"
mcp "$away" made-up
check "a token that is none: 401" "$status" 401
has "and told to sign in" "$(header www-authenticate)" 'error="invalid_token"'
http "$here/api/v1/assistants" -b "$work/home.jar"
check "Settings lists it as from away" "$(field connections.0.name) $(field connections.0.away) $(field connections.0.level) $(field connections.0.host)" "The walk true control client.example"
connection=$(field connections.0.id)
token grant_type=refresh_token "refresh_token=$refresh" "client_id=$client"
check "a refresh: new tokens" "$status" 200
access2=$(field access_token)
refresh2=$(field refresh_token)
[ "$access2" != "$access" ] && [ "$refresh2" != "$refresh" ] && ok "both are new" || bad "both are new"
token grant_type=refresh_token "refresh_token=$refresh" "client_id=$client"
check "the same request again at once: the same answer" "$status $(field access_token)" "200 $access2"
mcp "$away" "$access"
check "the access token before the refresh no longer serves" "$status" 401
mcp "$away" "$access2"
check "the new one does" "$status" 200

echo "-- refusals"
set -- $(pkce)
verifier2=$1
challenge2=$2
asks "$client" "$redirect" "$challenge2" "$resource" walk-2 see
code=$(param "$(field redirect)" code)
token grant_type=authorization_code "code=$code" "client_id=$client" "code_verifier=$verifier"
check "a wrong verifier" "$status $(field error)" "400 invalid_grant"
token grant_type=authorization_code "code=$code" "client_id=$client" "code_verifier=$verifier2"
check "and the code went with the wrong try" "$status $(field error)" "400 invalid_grant"
asks "$client" "$redirect" "$challenge2" "$resource" walk-3 see
code=$(param "$(field redirect)" code)
token grant_type=authorization_code "code=$code" "client_id=$client" "code_verifier=$verifier2"
check "a second connection, view only" "$status $(field scope)" "200 see"
second=$(field access_token)
token grant_type=authorization_code "code=$code" "client_id=$client" "code_verifier=$verifier2"
check "its code a second time" "$status $(field error)" "400 invalid_grant"
mcp "$away" "$second"
check "which ends the connection made with it" "$status" 401
asks "$client" "$redirect" "$challenge2" "https://other.example/mcp/v1" walk-4 see
check "a wrong resource is said on the page, and the browser stays: the client registered itself" "$status $(field error.code) $(field error.field) $(field redirect)" "422 invalid /request/resource "
asks "$client" "https://evil.example/callback" "$challenge2" "$resource" walk-5 see
check "a redirect address that is not the client's is never sent on" "$status $(field error.code) $(field redirect)" "422 redirect_refused "
asks "$client" "$redirect" "$challenge2" "$resource" walk-6 deny
check "Cancel tells the client" "$(param "$(field redirect)" error)" access_denied
asks "$client" "$redirect" "$challenge2" "$resource" walk-7 see
code=$(param "$(field redirect)" code)
echo "        (waiting 61 seconds for a code to end)"
sleep 61
token grant_type=authorization_code "code=$code" "client_id=$client" "code_verifier=$verifier2"
check "a code that has ended" "$status $(field error)" "400 invalid_grant"
last=""
for _ in 1 2 3 4 5 6 7 8 9 10 11; do
  http -X POST "$registration_endpoint" -H 'Content-Type: application/json' -d '{"redirect_uris":["https://many.example/cb"]}'
  last="$status $(field error)"
done
check "an eleventh registration within a minute" "$last $(header retry-after | sed 's/[0-9][0-9]*/N/')" "429 temporarily_unavailable N"

echo "-- withdrawing"
http -X DELETE "$here/api/v1/assistants/$connection" -b "$work/home.jar" -H 'X-Requested-With: walk'
check "the person withdraws the assistant in Settings" "$status" 204
mcp "$away" "$access2"
check "its access token no longer serves" "$status" 401
token grant_type=refresh_token "refresh_token=$refresh2" "client_id=$client"
check "nor its refresh token" "$status $(field error)" "400 invalid_grant"
http -X POST "$revocation_endpoint" --data-urlencode "token=$refresh2"
check "revoking what is gone answers the same as ever" "$status" 200
http "$here/api/v1/history/activity?limit=50" -b "$work/home.jar"
has "making it is in the activity log" "$(cat "$work/body")" 'connected the AI assistant'
has "and withdrawing it" "$(cat "$work/body")" 'withdrew the AI assistant'
has "and the renewal that was answered twice" "$(cat "$work/body")" 'renewed its connection twice within 10 seconds'

echo
if [ "$failed" = 0 ]; then
  echo "The walk passed."
else
  echo "The walk FAILED; the core's last lines:"
  tail -15 "$work/core.log" || true
  exit 1
fi
