#!/bin/sh
# Makes the certificates of the fake Cast devices in tests/e2e.rs and of the
# unit tests in src/tls.rs (DER files), as a Cast device makes its own:
# signed by itself, naming no address, valid for two days.
#   cast-rsa:   RSA 2048, X.509 version 3, valid 1 to 3 November 2026 (so it has
#               expired: the module does not check the dates)
#   cast-rsa-b: another RSA 2048 key and certificate, valid for two days from now
#               (a device that made itself a new one)
#   cast-ec:    EC P-256, X.509 version 3
# with each key (*.key.der, PKCS#8) and public key (*.pub.der).
# Run from this folder with OpenSSL 3.4 or later: sh make.sh (in Git Bash on
# Windows: MSYS_NO_PATHCONV=1 sh make.sh)
set -eu
cn() { openssl rand -hex 16; }
rsa() { openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -out "$1.key.pem"; }
ec() { openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$1.key.pem"; }
out() {
  openssl pkcs8 -topk8 -nocrypt -in "$1.key.pem" -outform DER -out "$1.key.der"
  openssl pkey -in "$1.key.pem" -pubout -outform DER -out "$1.pub.der"
  openssl x509 -in "$1.pem" -outform DER -out "$1.der"
}
rsa cast-rsa
openssl req -x509 -new -key cast-rsa.key.pem -subj "/CN=$(cn)" \
  -not_before 20261101000000Z -not_after 20261103000000Z -out cast-rsa.pem
out cast-rsa
rsa cast-rsa-b
openssl req -x509 -new -key cast-rsa-b.key.pem -subj "/CN=$(cn)" -days 2 -out cast-rsa-b.pem
out cast-rsa-b
ec cast-ec
openssl req -x509 -new -key cast-ec.key.pem -subj "/CN=$(cn)" -days 2 -out cast-ec.pem
out cast-ec
rm -f ./*.pem
