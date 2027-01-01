# Recorded answers

`nut/*.json` are the variables that real UPS models report to Network UPS
Tools, as Home Assistant Core's tests recorded them:
`tests/components/nut/fixtures/` of <https://github.com/home-assistant/core>
at `28b7944b`, copied unchanged. Home Assistant Core is licensed under the
Apache License, Version 2.0; so are these files.

| File | UPS |
|---|---|
| `5E650I.json`, `5E850I.json` | Eaton 5E 650i, 5E 850i |
| `BACKUPSES600M1.json` | APC Back-UPS ES 600M1 |
| `CP1350C.json`, `CP1500PFCLCD.json`, `PR3000RT2U.json` | CyberPower CP1350C, CP1500PFCLCD, PR3000RT2U |
| `DL650ELCD.json` | CyberPower DL650ELCD |
| `EATON5P1550.json` | Eaton 5P 1550 |
| `blazer_usb.json` | a UPS on NUT's `blazer_usb` driver, which names no model |
| `EATON-EPDU-G3.json` | an Eaton ePDU G3, a power distribution unit that reports no UPS status |

The volumes and disks of the unit tests in `src/synology.rs` follow the
values of Home Assistant's `tests/components/synology_dsm/common.py` (same
source and licence), with the status fields DSM adds.
