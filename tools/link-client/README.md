# link-client

A phone's end of HomeSM's app link ([the contract](../../docs/contracts/app-link.md)),
for testing a home by hand. It is not shipped in a release.

Build it in the builder image, outside the workspace:

```sh
sh packaging/run.sh sh -c 'cd tools/link-client && cargo build --target-dir /target/link-client'
```

Pair: open Settings › Phones › Add a phone at home, copy the code's text
(the page shows it under the QR code), then

```sh
link-client pair 'homesm-pair:1?f=…' phone.json --name "Test phone"
```

on the home network (pairing is taken at home only). The program prints six
digits; confirm the phone on the page only when the page shows the same. Then `link-client get /api/v1/session phone.json`
makes a request as the phone, and `link-client advance phone.json` moves its
secret forward (an answer that did not arrive leaves the next secret in the
file, which the next run tries first). `--via 127.0.0.1:8443` connects to another address than the
code's (the TLS name stays the code's). `phone.json` holds the phone's secret.
