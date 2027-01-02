#!/bin/sh
# Makes the certificates of the fake mail server in tests/e2e.rs: a test
# root (root.der, which the module is told to trust with --ca-file) and a
# certificate for localhost and 127.0.0.1 signed by it (server.der, its key
# server.key.der). Run from this folder with OpenSSL 3: sh make.sh (in Git
# Bash on Windows: MSYS_NO_PATHCONV=1 sh make.sh)
set -eu
days=36500
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out root.key.pem
openssl req -x509 -new -key root.key.pem -days $days -subj "/O=HomeSM tests/CN=HomeSM test root" \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" -out root.pem
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out server.key.pem
openssl pkcs8 -topk8 -nocrypt -in server.key.pem -outform DER -out server.key.der
openssl req -new -key server.key.pem -subj "/O=HomeSM tests/CN=localhost" -out server.csr
printf 'basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:localhost,IP:127.0.0.1\nsubjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid\n' > server.ext
openssl x509 -req -in server.csr -CA root.pem -CAkey root.key.pem -CAcreateserial -days $days -extfile server.ext -out server.pem
openssl x509 -in server.pem -outform DER -out server.der
openssl x509 -in root.pem -outform DER -out root.der
rm -f ./*.csr ./*.srl ./*.ext root.key.pem root.pem server.key.pem server.pem
