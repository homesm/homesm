#!/bin/sh
# Makes the certificates of the fake bridges in tests/e2e.rs (DER files):
# a test root, an intermediate, and bridge certificates as the Hue Bridge
# presents them (C=NL, O=Philips Hue, CN=<bridge id>, no subjectAltName).
#   a: signed by the root            (a Hue Bridge v2)
#   b: signed by itself              (an older bridge)
#   c: signed by the intermediate    (a Hue Bridge Pro), sent with it
#   wrong: signed by the root, with another common name
# Run from this folder with OpenSSL 3: sh make.sh (in Git Bash on Windows:
# MSYS_NO_PATHCONV=1 sh make.sh)
set -eu
days=36500
key() { openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$1.key.pem"; openssl pkcs8 -topk8 -nocrypt -in "$1.key.pem" -outform DER -out "$1.key.der"; }
leaf_ext() { printf 'basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nsubjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid\n' > leaf.ext; }
key root
openssl req -x509 -new -key root.key.pem -days $days -subj "/C=NL/O=HomeSM tests/CN=HomeSM test root" \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" -out root.pem
key intermediate
openssl req -new -key intermediate.key.pem -subj "/C=NL/O=HomeSM tests/CN=HomeSM test intermediate" -out intermediate.csr
printf 'basicConstraints=critical,CA:TRUE,pathlen:0\nkeyUsage=critical,keyCertSign,cRLSign\nsubjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid\n' > ca.ext
openssl x509 -req -in intermediate.csr -CA root.pem -CAkey root.key.pem -CAcreateserial -days $days -extfile ca.ext -out intermediate.pem
leaf_ext
for b in a:001788fffe1a2b3c:root wrong:not-a-hue-bridge:root c:001788fffe7a8b9c:intermediate; do
  name=${b%%:*}; rest=${b#*:}; cn=${rest%%:*}; ca=${rest#*:}
  key "bridge-$name"
  openssl req -new -key "bridge-$name.key.pem" -subj "/C=NL/O=Philips Hue/CN=$cn" -out "bridge-$name.csr"
  openssl x509 -req -in "bridge-$name.csr" -CA "$ca.pem" -CAkey "$ca.key.pem" -CAcreateserial -days $days -extfile leaf.ext -out "bridge-$name.pem"
done
key bridge-b
openssl req -x509 -new -key bridge-b.key.pem -days $days -subj "/C=NL/O=Philips Hue/CN=001788fffe4d5e6f" -out bridge-b.pem
for c in root intermediate bridge-a bridge-b bridge-c bridge-wrong; do openssl x509 -in "$c.pem" -outform DER -out "$c.der"; done
rm -f ./*.pem ./*.csr ./*.srl ./*.ext root.key.der intermediate.key.der
