//! Broken input never ends the module: Amazon's answers, damaged
//! (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use serde_json::{Value, json};

use crate::{api, model};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

#[test]
fn answers() {
    let seeds = [
        r#"{"devices":[{"accountName":"Kitchen €","deviceFamily":"ECHO","deviceType":"A3RMGO6LYLH7YN","serialNumber":"G090XX0011","online":true,"capabilities":["AUDIO_PLAYER","VOLUME_SETTING"],"softwareVersion":"8289"}]}"#,
        r#"{"playerInfo":{"state":"PLAYING","infoText":{"title":"Song","subText1":"Artist","subText2":""},"mainArt":{"url":"https://m.media-amazon.com/x.jpg"},"volume":{"volume":35,"muted":false}}}"#,
        r#"{"doNotDisturbDeviceStatusList":[{"deviceSerialNumber":"G090XX0011","enabled":true}]}"#,
        r#"{"deviceStates":[{"entity":{"entityId":"e1"},"capabilityStates":["{\"namespace\":\"Alexa.TemperatureSensor\",\"name\":\"temperature\",\"value\":{\"value\":21.5,\"scale\":\"CELSIUS\"}}"]}]}"#,
        r#"{"applianceId":"a1","alexaDeviceIdentifierList":[{"dmsDeviceSerialNumber":"G090XX0011"}],"capabilities":[{"interfaceName":"Alexa.LightSensor"}]}"#,
    ];
    broken::json("Amazon's answer", &seeds, 10_000, |t| {
        let Ok(v) = serde_json::from_str::<Value>(t) else {
            return;
        };
        for l in model::parse_devices(&v) {
            model::device(&l, true);
        }
        model::playing_values(&model::parse_player(&v));
        model::parse_dnd(&v);
        model::parse_states(&v);
        model::sensors(&json!({ "networkDetail": t }));
    });
}

#[test]
fn words() {
    let long = "wörd €uro ".repeat(40);
    let seeds = [
        long.as_str(),
        "https://www.amazon.com/ap/maplanding?openid.oa2.authorization_code=ANabc&x=1",
        "-1234567890",
    ];
    broken::text("a text", &seeds, 12_000, |t| {
        model::speech(t);
        model::echo_id(t);
        let _ = api::code_from(t);
        api::valid_csrf(t);
        api::country(t);
    });
}
