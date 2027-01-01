//! Broken input never ends the module: what a device or a program puts on
//! the broker, damaged (`homesm-base/src/broken.rs`). Anybody with an
//! account of the broker may send it.

#![allow(clippy::unwrap_used)]

use homesm_base::{Color, Data};

use crate::jinja::{self, V};
use crate::template::{self, Template};
use crate::{ha, z2m};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

const TEMPLATES: &[&str] = &[
    "{{ {0: 'closed', 255: 'open'}[value_json.value] | default('unknown') }}",
    "{% if value_json.tempc is defined %}{{ value_json.tempc | round(1) }}{% endif %}",
    "{{ (float(value_json.tempc) * 9 / 5 + 32) | round(1) }}",
    "{{ iif(value_json.value > 100, 'high', 'low') }}{{ value_json['ENERGY'].Power }}",
    "{{ value_json.list | join(',') }}{{ value_json.list[-1] }}{{ 'x' in 'xyz' and 9 not in value_json.list }}",
    "{%- if value_json.value == 255 -%} full {%- elif 1 -%} € {%- else -%} not {%- endif -%}",
    "{% set t = value_json.tempc %}{{ t | round(0) | int }}{{ 7 // 2 }} {{ 7 % 3 }} {{ 2 ** 10 }} {{ -7 / 2 }}",
    "{% for i in range(0, 9, 3) %}{{ i }}{% else %}empty{% endfor %}{# a comment #}",
    "{{ value_json | tojson | from_json | length }}{{ value | replace('a', 'b') | title }}{{ none ~ [1, 2] }}",
];
const STATE: &str =
    r#"{"value":255,"tempc":21.37,"state":"ON","ENERGY":{"Power":12},"list":[1,2,3],"battery":"88"}"#;

#[test]
fn templates() {
    let json = serde_json::from_str(STATE).unwrap();
    broken::text("template", TEMPLATES, 12_000, |t| {
        let compiled = Template::compile(t);
        compiled.render(STATE, Some(&json));
        compiled.render("21.5 €", None);
        template::render_command(t, &serde_json::json!(21.5));
    });
    let short = [
        "{{ value_json.a[0]['b'] | round(2) }}",
        "{{ value | float | default('€') }}",
    ];
    broken::text("short template", &short, 12_000, |t| {
        Template::compile(t).render(STATE, Some(&json));
    });
}

#[test]
fn what_a_template_reads() {
    broken::json("state in a template", &[STATE], 1_500, |t| {
        let vars = vec![
            ("value".to_owned(), V::Str(t.to_owned())),
            (
                "value_json".to_owned(),
                V::from_json(&serde_json::from_str(t).unwrap()),
            ),
        ];
        for src in TEMPLATES {
            jinja::render(src, vars.clone());
        }
    });
}

fn colour() -> Data {
    Data::Color(Color {
        xy: Some([0.4, 0.3]),
        hs: None,
        rgb: None,
    })
}

const CONFIGS: &[&str] = &[
    r#"{"name":"Lamp","schema":"json","stat_t":"d/state","cmd_t":"d/set","sup_clrm":["color_temp","xy"],"min_mireds":150,
        "max_mireds":500,"bri_scl":254,"uniq_id":"lamp1","dev":{"ids":"esp1","name":"Desk lamp"},"avty_t":"d/state"}"#,
    r#"{"name":"Heating","mode_stat_t":"d/state","mode_cmd_t":"d/set","modes":["off","heat","auto"],"temp_stat_t":"d/state",
        "temp_cmd_t":"d/set","curr_temp_t":"d/state","act_t":"d/state","min_temp":5,"max_temp":28,"temp_step":0.5,"uniq_id":"th","dev":{"ids":"esp1"}}"#,
    r#"{"name":"Blind","cmd_t":"d/set","pos_t":"d/state","set_pos_t":"d/set","pos_open":99,"pos_clsd":0,"uniq_id":"cv","dev":{"ids":"esp1"}}"#,
    r#"{"name":"Fan","cmd_t":"d/set","stat_t":"d/state","pct_cmd_t":"d/set","pct_stat_t":"d/state","spd_rng_min":1,"spd_rng_max":10,
        "pr_modes":["auto","€"],"uniq_id":"fn","dev":{"ids":"esp1"}}"#,
    r#"{"name":"Target","cmd_t":"d/set","stat_t":"d/state","min":5,"max":35,"step":0.5,"unit_of_meas":"°C","uniq_id":"nr","dev":{"ids":"esp1"}}"#,
    r#"{"name":"Mode","cmd_t":"d/set","stat_t":"d/state","options":["auto","manual","off"],"max":8,"uniq_id":"sl","dev":{"ids":"esp1"}}"#,
    r#"{"~":"d","name":"Energy","stat_t":"~/state","dev_cla":"energy","stat_cla":"total_increasing","unit_of_meas":"kWh","evt_typ":["press"],
        "val_tpl":"{{ value_json.value }}","lrst_val_tpl":"{{ value_json.last }}","uniq_id":"en","dev":{"cns":[["mac","aa:bb"]]}}"#,
    r#"{"atype":"trigger","t":"d/state","pl":"button_1_double","type":"button_double_press","stype":"button_1","dev":{"ids":["esp1"]}}"#,
    r#"{"dev":{"ids":"esp1","name":"Plug 9"},"o":{"name":"ESPHome"},"stat_t":"d/state","cmps":{"sw":{"p":"switch","cmd_t":"d/set",
        "val_tpl":"{{ value_json.POWER }}"},"pw":{"p":"sensor","dev_cla":"power","unit_of_meas":"kW","val_tpl":"{{ value_json.Power }}"}}}"#,
];
const COMPONENTS: &[&str] = &[
    "light",
    "climate",
    "cover",
    "fan",
    "number",
    "select",
    "sensor",
    "device_automation",
    "device",
    "switch",
    "binary_sensor",
    "lock",
    "text",
    "button",
    "event",
];

/// A device announced in Home Assistant's way, with what its topics say
/// and what is sent to it.
#[test]
fn announced_devices() {
    let mut nth = 0;
    broken::json("discovery config", CONFIGS, 9_000, |t| {
        nth += 1;
        let mut c = ha::Configs::default();
        for k in [nth, nth / 9] {
            let component = COMPONENTS[k % COMPONENTS.len()];
            c.config(
                &format!("homeassistant/{component}/node/o{k}/config"),
                t.as_bytes(),
            );
        }
        for entities in c.devices().values() {
            let p = ha::plan(entities);
            let p = ha::replan(entities, &p);
            ha::about(entities);
            p.topics();
            p.command_topics();
            let mut held = std::collections::HashMap::new();
            for payload in [STATE, "ON", "-1e308", "99", "0.4,0.3", "offline", ""] {
                ha::seen_held(&p, "d/state", payload.as_bytes(), &mut held);
            }
            for cmd in &p.commands {
                for d in [
                    Data::Bool(true),
                    Data::Number(50.0),
                    Data::Number(f64::MAX),
                    Data::Text("auto".into()),
                    colour(),
                ] {
                    ha::payload(cmd, &d);
                }
            }
        }
    });
    broken::text(
        "discovery topic",
        &[
            "homeassistant/sensor/node/object/config",
            "homeassistant/device/a€/config",
        ],
        20_000,
        |t| {
            let e = ha::entities(t, br#"{"name":"x","uniq_id":"y"}"#).unwrap_or_default();
            for e in &e {
                ha::key_of(t, e).map(|k| ha::device_id(&k));
            }
        },
    );
}

#[test]
fn what_an_announced_device_says() {
    let mut c = ha::Configs::default();
    for (i, t) in CONFIGS.iter().enumerate() {
        c.config(
            &format!("homeassistant/{}/node/o{i}/config", COMPONENTS[i]),
            t.as_bytes(),
        );
    }
    let plans: Vec<_> = c.devices().values().map(|e| ha::plan(e)).collect();
    assert!(plans.iter().map(|p| p.binds.len()).sum::<usize>() > 10);
    let mut held = std::collections::HashMap::new();
    let seeds = [
        r#"{"state":"ON","brightness":128,"color_temp":370,"color":{"x":0.4,"y":0.3},"value":12.5,"POWER":"ON","Power":42.5}"#,
        "21.5",
        "0.4,0.3",
        "button_1_double",
    ];
    broken::text("device's state", &seeds, 4_000, |t| {
        for p in &plans {
            ha::seen_held(p, "d/state", t.as_bytes(), &mut held);
        }
    });
}

/// Zigbee2MQTT's list of devices, and what they say.
#[test]
fn zigbee2mqtt() {
    let seeds = broken::samples(include_str!("z2m.rs"), "exposes");
    let devices = r#"{"ieee_address":"0x00158d0001a2b3c4","type":"EndDevice","friendly_name":"Bad €","supported":true,"interview_completed":true,"definition":null}"#;
    let state = serde_json::json!({"state": "ON", "brightness": 128, "color_temp": 370, "color": {"x": 0.4, "y": 0.3},
        "battery": 88, "temperature": 21.5, "linkquality": 120, "contact": false, "action": "button_1_double", "position": 40});
    let state = state.as_object().unwrap();
    broken::json("Zigbee2MQTT's exposes", &seeds, 9_000, |t| {
        let Ok(def) = serde_json::from_str::<z2m::Definition>(t) else {
            return;
        };
        let p = z2m::plan(&def);
        z2m::seen(&p.binds, state);
        for b in &p.binds {
            for d in [
                Data::Bool(true),
                Data::Number(50.0),
                Data::Number(-1e308),
                Data::Text("auto".into()),
                colour(),
            ] {
                z2m::write(&b.conv, &d);
            }
        }
    });
    let plans: Vec<_> = seeds
        .iter()
        .map(|s| z2m::plan(&serde_json::from_str(s).unwrap()))
        .collect();
    let text = serde_json::to_string(state).unwrap();
    broken::json("Zigbee2MQTT device's state", &[text.as_str()], 5_000, |t| {
        if let Ok(serde_json::Value::Object(state)) = serde_json::from_str(t) {
            for p in &plans {
                z2m::seen(&p.binds, &state);
            }
        }
    });
    broken::json("Zigbee2MQTT's device", &[devices], 10_000, |t| {
        if let Ok(d) = serde_json::from_str::<z2m::Z2mDevice>(t) {
            z2m::offerable(&d);
            z2m::device_id(&d.ieee_address);
            z2m::ieee_identifier(&d.ieee_address);
        }
    });
}
