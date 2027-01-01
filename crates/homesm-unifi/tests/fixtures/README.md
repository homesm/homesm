# Recorded answers

These files are the answers of UniFi consoles as Home Assistant's tests record
them, from `home-assistant/core` (Apache-2.0, copyright the Home Assistant
authors), used for the device knowledge they hold:

| File | Source |
|---|---|
| `sample_camera.json`, `sample_camera_all_features.json`, `sample_light.json`, `sample_sensor.json`, `sample_nvr.json` | `tests/components/unifiprotect/fixtures/`, unchanged |
| `network_devices.json` | the switch `DEVICE_1` of `tests/components/unifi/test_switch.py`, with the `_id` the Network application also sends; the access point after it is written from the fields of `tests/components/unifi/test_sensor.py` (`system-stats`, `sys_stats`, `general_temperature`, `upgrade_to_firmware`) |

The test certificates in `../certs/` are the Cast module's, as the printer
module's tests use them.
