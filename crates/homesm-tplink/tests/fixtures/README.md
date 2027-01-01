# Fixtures of the TP-Link module's tests

What Kasa devices answer to `system.get_sysinfo` (and their meters), for the
unit tests and the fake devices of `tests/e2e.rs`.

| File | What it is | Source |
|---|---|---|
| `hs110.json` | a Kasa HS110 plug with its energy meter | Home Assistant's recorded answer `tests/components/tplink/fixtures/tplink-diagnostics-data-plug-hs110.json` |
| `kl130.json` | a Kasa KL130 colour bulb | Home Assistant's recorded answer `tests/components/tplink/fixtures/tplink-diagnostics-data-bulb-kl130.json` |
| `hs300.json` | a Kasa HS300 power strip with six outlets and their meters | written for this module in the layout of the answers above |
| `hs220.json` | a Kasa HS220 dimmer | written for this module in the layout of the answers above |

Home Assistant's recorded answers are from Home Assistant Core
(<https://github.com/home-assistant/core>) at commit `28b7944b`, Copyright
Home Assistant contributors, licensed under the Apache License, Version 2.0.
