# Fixtures of the FRITZ!Box module's tests

What a FRITZ!Box answers, for the unit tests and the fake box of
`tests/e2e.rs`.

| File | What it is | Source |
|---|---|---|
| `tr64desc.xml` | TR-064's description of a FRITZ!Box 7530 AX: its services and their control addresses | the layout of AVM's published `tr64desc.xml` ("TR-064 First Steps"); the model, version and serial number from Home Assistant's recorded answers |
| `hostlist.xml` | the host list `X_AVM-DE_GetHostListPath` gives (a printer, the box, a server) | Home Assistant's recorded hosts (`MOCK_HOST_PRINTER`, `MOCK_HOST_FRITZBOX`, `MOCK_HOST_SERVER`), written in the list's XML as AVM's Hosts service describes it |
| `devicelist.xml` | AHA-HTTP's `getdevicelistinfos`: a FRITZ!DECT 200, 301, 440 and 500, a Rollotron blind, a HAN-FUN door sensor, a FRITZ!DECT 210 out of reach and a group | the elements and units of AVM's "AHA-HTTP-Interface"; the FRITZ!DECT 200's values from Home Assistant's recorded answer |

Home Assistant's recorded answers are from `tests/components/fritz/const.py`
of Home Assistant Core (<https://github.com/home-assistant/core>), Copyright
Home Assistant contributors, licensed under the Apache License, Version 2.0.
The values are device knowledge used under that licence; the files
themselves are written for this module.
