//! homesm-ble: what Bluetooth LE sensors and beacons broadcast, read from
//! their published formats: BTHome versions 1 and 2, Xiaomi's MiBeacon,
//! iBeacon, Govee, Ruuvi and SwitchBot, encrypted ones included. It knows nothing of
//! the radio that heard an advertisement: the Bluetooth module hears them
//! through BlueZ and through ESPHome's Bluetooth proxies, and gives each one
//! to [`decode::decode`] as an [`adv::Advert`].

pub mod ad;
pub mod adv;
#[cfg(test)]
mod broken_tests;
pub mod bthome;
pub mod decode;
pub mod govee;
pub mod ibeacon;
pub mod ruuvi;
pub mod switchbot;
pub mod xiaomi;
