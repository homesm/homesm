//! The device types the simulation knows: each one's kind, parts and
//! capabilities, and how its values behave unless the file says otherwise.

use homesm_base::{Color, Data};
use homesm_protocol::{Identifier, Limits, Part, PartCapability, Versions};
use serde::{Deserialize, Serialize};

use crate::home::{DailySpec, DeviceSpec, DrainSpec, MotionSpec, StepSpec, SunSpec, ValueSpec, WalkSpec};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceType {
    ColorLamp,
    WhiteLamp,
    DimmableLamp,
    LedStrip,
    Plug,
    MotionSensor,
    ClimateSensor,
    ContactSensor,
    LeakSensor,
    Remote,
    WallSwitch,
    LightSensor,
    PowerMeter,
    HomeBattery,
    SolarInverter,
    GridMeter,
    HomeMeter,
    GasMeter,
    WaterMeter,
    HeatMeter,
    HeatPump,
    Blind,
    Curtain,
    Shutter,
    GarageDoor,
    Gate,
    RadiatorValve,
    Thermostat,
    AirConditioner,
    DoorLock,
    CeilingFan,
    AirPurifier,
    AirQualitySensor,
    WaterValve,
    SmokeAlarm,
    Siren,
    AlarmPanel,
    Speaker,
    Tv,
    MediaPlayer,
    RobotVacuum,
    Router,
    Weather,
    SolarForecast,
    PowerGrid,
    ElectricityPrice,
    Tag,
    PresenceRadar,
    MessageChannel,
    MessageTopic,
    Radio,
    Camera,
    Doorbell,
    Printer,
    Washer,
    Dryer,
    Dishwasher,
    Oven,
    Car,
    Tracker,
    EvCharger,
    Cooktop,
    Hood,
    Fridge,
    CoffeeMaker,
    WaterHeater,
    Humidifier,
    Dehumidifier,
    Phone,
    Calendar,
    WebValue,
    AiModel,
    Voice,
    WebService,
    Command,
    DataExport,
    McpServer,
    AccessPoint,
    NetworkSwitch,
    Nas,
    Ups,
    DnsFilter,
    SpeedTest,
    MediaServer,
}

pub const ALL: [DeviceType; 84] = [
    DeviceType::ColorLamp,
    DeviceType::WhiteLamp,
    DeviceType::DimmableLamp,
    DeviceType::LedStrip,
    DeviceType::Plug,
    DeviceType::MotionSensor,
    DeviceType::ClimateSensor,
    DeviceType::ContactSensor,
    DeviceType::LeakSensor,
    DeviceType::Remote,
    DeviceType::WallSwitch,
    DeviceType::LightSensor,
    DeviceType::PowerMeter,
    DeviceType::HomeBattery,
    DeviceType::SolarInverter,
    DeviceType::GridMeter,
    DeviceType::HomeMeter,
    DeviceType::GasMeter,
    DeviceType::WaterMeter,
    DeviceType::HeatMeter,
    DeviceType::HeatPump,
    DeviceType::Blind,
    DeviceType::Curtain,
    DeviceType::Shutter,
    DeviceType::GarageDoor,
    DeviceType::Gate,
    DeviceType::RadiatorValve,
    DeviceType::Thermostat,
    DeviceType::AirConditioner,
    DeviceType::DoorLock,
    DeviceType::CeilingFan,
    DeviceType::AirPurifier,
    DeviceType::AirQualitySensor,
    DeviceType::WaterValve,
    DeviceType::SmokeAlarm,
    DeviceType::Siren,
    DeviceType::AlarmPanel,
    DeviceType::Speaker,
    DeviceType::Tv,
    DeviceType::MediaPlayer,
    DeviceType::RobotVacuum,
    DeviceType::Router,
    DeviceType::Weather,
    DeviceType::SolarForecast,
    DeviceType::PowerGrid,
    DeviceType::ElectricityPrice,
    DeviceType::Tag,
    DeviceType::PresenceRadar,
    DeviceType::MessageChannel,
    DeviceType::MessageTopic,
    DeviceType::Radio,
    DeviceType::Camera,
    DeviceType::Doorbell,
    DeviceType::Printer,
    DeviceType::Washer,
    DeviceType::Dryer,
    DeviceType::Dishwasher,
    DeviceType::Oven,
    DeviceType::Car,
    DeviceType::Tracker,
    DeviceType::EvCharger,
    DeviceType::Cooktop,
    DeviceType::Hood,
    DeviceType::Fridge,
    DeviceType::CoffeeMaker,
    DeviceType::WaterHeater,
    DeviceType::Humidifier,
    DeviceType::Dehumidifier,
    DeviceType::Phone,
    DeviceType::Calendar,
    DeviceType::WebValue,
    DeviceType::AiModel,
    DeviceType::Voice,
    DeviceType::WebService,
    DeviceType::Command,
    DeviceType::DataExport,
    DeviceType::McpServer,
    DeviceType::AccessPoint,
    DeviceType::NetworkSwitch,
    DeviceType::Nas,
    DeviceType::Ups,
    DeviceType::DnsFilter,
    DeviceType::SpeedTest,
    DeviceType::MediaServer,
];

/// The simulated voice's own voice.
pub const VOICE: &str = "Simulated";

pub const DEFAULT_EFFECTS: [&str; 8] = [
    "Solid",
    "Rainbow",
    "Candle",
    "Fire 2012",
    "Twinkle",
    "Breathe",
    "Wipe",
    "Chase",
];
pub const DEFAULT_SCENES: [&str; 4] = ["Evening", "Film night", "Party", "Night light"];
/// A simulated EV charger's modes, as evcc names them.
pub const EV_MODES: [&str; 4] = ["off", "now", "minpv", "pv"];
/// How strong a robot vacuum with a map sucks.
pub const SUCTION: [&str; 3] = ["Quiet", "Standard", "Strong"];
/// Made-up tracks for speakers and media players, and channels for a TV.
pub const DEFAULT_TRACKS: [&str; 8] = [
    "Morning Light",
    "Paper Boats",
    "Slow River",
    "Blue Hour",
    "Northern Wind",
    "Small Rooms",
    "Lantern Song",
    "City at Night",
];
pub const DEFAULT_CHANNELS: [&str; 6] = [
    "Channel 1: News",
    "Channel 2: Weather",
    "Channel 3: Nature",
    "Channel 4: Cooking",
    "Channel 5: Football",
    "Channel 6: Film",
];

/// A value a device type reports, with its default behaviour.
#[derive(Debug, Clone)]
pub struct Slot {
    pub part: String,
    pub capability: &'static str,
    pub value: &'static str,
    pub default: ValueSpec,
    pub special: Special,
}

/// Values whose behaviour follows other values of the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Special {
    None,
    /// A plug's power follows its on/off state.
    Power,
    /// A total grows from its rate: a plug's or a meter's energy from its
    /// power (into the part to `imported`, out of it to `exported`), a gas,
    /// water or heat meter's volume from its flow, heat from heat power.
    Energy,
    /// A battery's low flag follows its level.
    Low,
    /// A meter's current follows its power and voltage.
    Current,
    /// A room's temperature moves towards the setpoint while heating or
    /// cooling, and towards the room's own temperature otherwise.
    Room,
    /// What a thermostat is doing follows its mode, setpoint and the room.
    Action,
    /// Fine particles fall while an air purifier runs, and rise when it is off.
    Purify,
    /// Carbon dioxide rises while people are at home.
    Co2,
    /// Coarse particles follow the fine ones.
    Pm10,
    /// The air quality follows carbon dioxide, particles and organic compounds.
    Quality,
    /// A robot vacuum's battery drains while it cleans and charges on its dock.
    Charge,
    /// What an online service says of the hours ahead (`ahead.rs`).
    Ahead,
}

/// How a heating or cooling device keeps a room.
#[derive(Debug, Clone, Copy)]
pub struct Climate {
    pub modes: &'static [&'static str],
    pub setpoint: [f64; 2],
    pub start_setpoint: f64,
    pub start_mode: &'static str,
    /// The room's own temperature over the day, without heating or cooling.
    pub ambient: [f64; 2],
    /// How fast it heats or cools, °C an hour.
    pub rate: f64,
    pub start: f64,
}

impl DeviceType {
    pub fn id(self) -> &'static str {
        match self {
            DeviceType::ColorLamp => "color_lamp",
            DeviceType::WhiteLamp => "white_lamp",
            DeviceType::DimmableLamp => "dimmable_lamp",
            DeviceType::LedStrip => "led_strip",
            DeviceType::Plug => "plug",
            DeviceType::MotionSensor => "motion_sensor",
            DeviceType::ClimateSensor => "climate_sensor",
            DeviceType::ContactSensor => "contact_sensor",
            DeviceType::LeakSensor => "leak_sensor",
            DeviceType::Remote => "remote",
            DeviceType::WallSwitch => "wall_switch",
            DeviceType::LightSensor => "light_sensor",
            DeviceType::PowerMeter => "power_meter",
            DeviceType::HomeBattery => "home_battery",
            DeviceType::SolarInverter => "solar_inverter",
            DeviceType::GridMeter => "grid_meter",
            DeviceType::HomeMeter => "home_meter",
            DeviceType::GasMeter => "gas_meter",
            DeviceType::WaterMeter => "water_meter",
            DeviceType::HeatMeter => "heat_meter",
            DeviceType::HeatPump => "heat_pump",
            DeviceType::Blind => "blind",
            DeviceType::Curtain => "curtain",
            DeviceType::Shutter => "shutter",
            DeviceType::GarageDoor => "garage_door",
            DeviceType::Gate => "gate",
            DeviceType::RadiatorValve => "radiator_valve",
            DeviceType::Thermostat => "thermostat",
            DeviceType::AirConditioner => "air_conditioner",
            DeviceType::DoorLock => "door_lock",
            DeviceType::CeilingFan => "ceiling_fan",
            DeviceType::AirPurifier => "air_purifier",
            DeviceType::AirQualitySensor => "air_quality_sensor",
            DeviceType::WaterValve => "water_valve",
            DeviceType::SmokeAlarm => "smoke_alarm",
            DeviceType::Siren => "siren",
            DeviceType::AlarmPanel => "alarm_panel",
            DeviceType::Speaker => "speaker",
            DeviceType::Tv => "tv",
            DeviceType::MediaPlayer => "media_player",
            DeviceType::RobotVacuum => "robot_vacuum",
            DeviceType::Router => "router",
            DeviceType::Weather => "weather",
            DeviceType::SolarForecast => "solar_forecast",
            DeviceType::PowerGrid => "power_grid",
            DeviceType::ElectricityPrice => "electricity_price",
            DeviceType::Tag => "tag",
            DeviceType::PresenceRadar => "presence_radar",
            DeviceType::MessageChannel => "message_channel",
            DeviceType::MessageTopic => "message_topic",
            DeviceType::Radio => "radio",
            DeviceType::Camera => "camera",
            DeviceType::Doorbell => "doorbell",
            DeviceType::Printer => "printer",
            DeviceType::Washer => "washer",
            DeviceType::Dryer => "dryer",
            DeviceType::Dishwasher => "dishwasher",
            DeviceType::Oven => "oven",
            DeviceType::Car => "car",
            DeviceType::Tracker => "tracker",
            DeviceType::EvCharger => "ev_charger",
            DeviceType::Cooktop => "cooktop",
            DeviceType::Hood => "hood",
            DeviceType::Fridge => "fridge",
            DeviceType::CoffeeMaker => "coffee_maker",
            DeviceType::WaterHeater => "water_heater",
            DeviceType::Humidifier => "humidifier",
            DeviceType::Dehumidifier => "dehumidifier",
            DeviceType::Phone => "phone",
            DeviceType::Calendar => "calendar",
            DeviceType::WebValue => "web_value",
            DeviceType::AiModel => "ai_model",
            DeviceType::Voice => "voice",
            DeviceType::WebService => "web_service",
            DeviceType::Command => "command",
            DeviceType::DataExport => "data_export",
            DeviceType::McpServer => "mcp_server",
            DeviceType::AccessPoint => "access_point",
            DeviceType::NetworkSwitch => "network_switch",
            DeviceType::Nas => "nas",
            DeviceType::Ups => "ups",
            DeviceType::DnsFilter => "dns_filter",
            DeviceType::SpeedTest => "speed_test",
            DeviceType::MediaServer => "media_server",
        }
    }

    pub fn parse(id: &str) -> Option<DeviceType> {
        ALL.into_iter().find(|t| t.id() == id)
    }

    pub fn title(self) -> &'static str {
        match self {
            DeviceType::ColorLamp => "Colour lamp",
            DeviceType::WhiteLamp => "White lamp",
            DeviceType::DimmableLamp => "Dimmable lamp",
            DeviceType::LedStrip => "LED strip",
            DeviceType::Plug => "Plug",
            DeviceType::MotionSensor => "Motion sensor",
            DeviceType::ClimateSensor => "Temperature and humidity sensor",
            DeviceType::ContactSensor => "Door or window sensor",
            DeviceType::LeakSensor => "Water leak sensor",
            DeviceType::Remote => "Remote",
            DeviceType::WallSwitch => "Wall switch",
            DeviceType::LightSensor => "Light sensor",
            DeviceType::PowerMeter => "Energy meter",
            DeviceType::HomeBattery => "Home battery",
            DeviceType::SolarInverter => "Solar inverter",
            DeviceType::GridMeter => "Grid meter",
            DeviceType::HomeMeter => "Home use meter",
            DeviceType::GasMeter => "Gas meter",
            DeviceType::WaterMeter => "Water meter",
            DeviceType::HeatMeter => "Heat meter",
            DeviceType::HeatPump => "Heat pump",
            DeviceType::Blind => "Blind",
            DeviceType::Curtain => "Curtain",
            DeviceType::Shutter => "Roller shutter",
            DeviceType::GarageDoor => "Garage door",
            DeviceType::Gate => "Gate",
            DeviceType::RadiatorValve => "Radiator valve",
            DeviceType::Thermostat => "Thermostat",
            DeviceType::AirConditioner => "Air conditioner",
            DeviceType::DoorLock => "Door lock",
            DeviceType::CeilingFan => "Ceiling fan",
            DeviceType::AirPurifier => "Air purifier",
            DeviceType::AirQualitySensor => "Air quality sensor",
            DeviceType::WaterValve => "Water valve",
            DeviceType::SmokeAlarm => "Smoke alarm",
            DeviceType::Siren => "Siren",
            DeviceType::AlarmPanel => "Alarm panel",
            DeviceType::Speaker => "Speaker",
            DeviceType::Tv => "TV",
            DeviceType::MediaPlayer => "Media player",
            DeviceType::RobotVacuum => "Robot vacuum",
            DeviceType::Router => "Router",
            DeviceType::Weather => "Weather",
            DeviceType::SolarForecast => "Solar forecast",
            DeviceType::PowerGrid => "Electricity grid",
            DeviceType::ElectricityPrice => "Electricity price",
            DeviceType::Tag => "Tag",
            DeviceType::PresenceRadar => "Presence radar",
            DeviceType::MessageChannel => "Message channel",
            DeviceType::MessageTopic => "Message topic",
            DeviceType::Radio => "Internet radio",
            DeviceType::Camera => "Camera",
            DeviceType::Doorbell => "Doorbell",
            DeviceType::Printer => "Printer",
            DeviceType::Washer => "Washing machine",
            DeviceType::Dryer => "Tumble dryer",
            DeviceType::Dishwasher => "Dishwasher",
            DeviceType::Oven => "Oven",
            DeviceType::Car => "Car",
            DeviceType::Tracker => "Tracker",
            DeviceType::EvCharger => "EV charger",
            DeviceType::Cooktop => "Hob",
            DeviceType::Hood => "Cooker hood",
            DeviceType::Fridge => "Fridge",
            DeviceType::CoffeeMaker => "Coffee maker",
            DeviceType::WaterHeater => "Water heater",
            DeviceType::Humidifier => "Humidifier",
            DeviceType::Dehumidifier => "Dehumidifier",
            DeviceType::Phone => "Phone",
            DeviceType::Calendar => "Calendar",
            DeviceType::WebValue => "Value from the web",
            DeviceType::AiModel => "AI model",
            DeviceType::Voice => "Voice",
            DeviceType::WebService => "Web service",
            DeviceType::Command => "Command",
            DeviceType::DataExport => "Data export",
            DeviceType::McpServer => "MCP server",
            DeviceType::AccessPoint => "Access point",
            DeviceType::NetworkSwitch => "Network switch",
            DeviceType::Nas => "NAS",
            DeviceType::Ups => "UPS",
            DeviceType::DnsFilter => "DNS filter",
            DeviceType::SpeedTest => "Internet speed test",
            DeviceType::MediaServer => "Media server",
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            DeviceType::ColorLamp => "On and off, brightness, colour, and white from 2,200 to 6,500 K",
            DeviceType::WhiteLamp => "On and off, brightness, and white from 2,200 to 4,000 K",
            DeviceType::DimmableLamp => "On and off, and brightness",
            DeviceType::LedStrip => "On and off, brightness, colour, effects and stored scenes",
            DeviceType::Plug => "On and off, with power and energy",
            DeviceType::MotionSensor => "Motion a few times an hour, light level and battery",
            DeviceType::ClimateSensor => "Temperature over the day, humidity and battery",
            DeviceType::ContactSensor => "Open or closed, and battery",
            DeviceType::LeakSensor => "Water detected or not, and battery",
            DeviceType::Remote => "Two buttons that can be pressed, pressed twice or held",
            DeviceType::WallSwitch => "A switch with a relay: on and off, and presses of its button",
            DeviceType::LightSensor => "Light level that follows the sun, and battery",
            DeviceType::PowerMeter => "Power, voltage, current and energy of a circuit",
            DeviceType::HomeBattery => "A battery of 10 kWh resting at 60 %, keeping 20 % for a power cut",
            DeviceType::SolarInverter => {
                "Producing 0.1 to 3.5 kW, a power below zero, and counting what it gave out"
            }
            DeviceType::GridMeter => {
                "The home's connection: drawing up to 4 kW or returning up to 2 kW, counted each way"
            }
            DeviceType::HomeMeter => "Everything the home uses: 150 W to 3.5 kW, and its energy",
            DeviceType::GasMeter => {
                "A boiler's gas: 20 L a minute for a quarter of each hour, counted in litres"
            }
            DeviceType::WaterMeter => "Water at 6 L a minute for five minutes every hour, counted in litres",
            DeviceType::HeatMeter => {
                "District heating: 0.5 to 8 kW, its flow and its supply and return temperatures"
            }
            DeviceType::HeatPump => {
                "Heats a room towards its setpoint; the electricity it uses and the heat it gives"
            }
            DeviceType::Blind => "Opens, closes and tilts its slats, 10 s from closed to open",
            DeviceType::Curtain => "Opens and closes, 12.5 s from closed to open",
            DeviceType::Shutter => "Opens and closes, 20 s from closed to open",
            DeviceType::GarageDoor => "Opens and closes, 20 s from closed to open",
            DeviceType::Gate => "Opens and closes, 25 s from closed to open",
            DeviceType::RadiatorValve => "Heats a room towards its setpoint; battery",
            DeviceType::Thermostat => "Heats or cools a room towards its setpoint, with humidity",
            DeviceType::AirConditioner => "Cools, heats, dries or only blows, with fan speeds",
            DeviceType::DoorLock => "Locks and unlocks; can jam; battery",
            DeviceType::CeilingFan => "On and off, speed, and normal, natural or sleep mode",
            DeviceType::AirPurifier => "Fine particles fall while it runs; speed and modes",
            DeviceType::AirQualitySensor => {
                "Carbon dioxide that rises while people are home, particles, organic compounds, \
                 temperature, humidity and pressure"
            }
            DeviceType::WaterValve => "Opens and closes the water in 5 s",
            DeviceType::SmokeAlarm => "Smoke and carbon monoxide, and battery",
            DeviceType::Siren => "Sounds for a time, or until stopped",
            DeviceType::AlarmPanel => "Arms after an exit delay, disarms, and can go off",
            DeviceType::Speaker => "Plays, pauses and skips tracks; volume and mute",
            DeviceType::Tv => "On and off, channels, volume and mute",
            DeviceType::MediaPlayer => "On and off, plays tracks; volume and mute",
            DeviceType::RobotVacuum => "Cleans for a few minutes, returns and docks; battery",
            DeviceType::Router => "Connected to the internet, with its address and data rates that wander",
            DeviceType::Weather => {
                "The weather now: it changes every quarter hour; temperature over the day, wind, humidity, pressure"
            }
            DeviceType::SolarForecast => "The power solar panels are expected to give now, following the sun",
            DeviceType::PowerGrid => {
                "The carbon intensity of the grid's electricity, wandering from 80 to 450 g/kWh"
            }
            DeviceType::ElectricityPrice => {
                "The price of each hour to the end of tomorrow, cheap at night and at noon"
            }
            DeviceType::Tag => "Near, with a rough distance that wanders, and battery",
            DeviceType::PresenceRadar => {
                "Follows up to three people in a room, where each one is, as they walk about, stand, leave and come back"
            }
            DeviceType::MessageChannel => {
                "A chat that shows messages with their buttons; a simulated person presses the first button"
            }
            DeviceType::MessageTopic => {
                "A topic a garage door publishes its state on; what is published to it becomes its message"
            }
            DeviceType::Radio => "One radio station's stream, for a player that plays addresses",
            DeviceType::Camera => "Motion a few times an hour, a person when asked, and its stream addresses",
            DeviceType::Doorbell => "A camera's motion and person, and a button to press",
            DeviceType::Printer => "Idle, with a toner that is getting low",
            DeviceType::Washer => "Runs programs: idle, a start from afar, pause and stop",
            DeviceType::Dryer => "Runs programs: idle, a start from afar, pause and stop",
            DeviceType::Dishwasher => "Runs programs: idle, a start from afar, pause and stop",
            DeviceType::Oven => "Runs programs and reports its temperature",
            DeviceType::Car => {
                "An electric car: its charge and range, charging at home, its place, locks and climate; every command answered at once"
            }
            DeviceType::Tracker => {
                "A GPS tracker: its place wanders around the home, to about 10 m, and its battery drains"
            }
            DeviceType::EvCharger => {
                "A wallbox with a car plugged in: starting, stopping, its current limit, its modes and service, each answered at once"
            }
            DeviceType::Cooktop => "On and off",
            DeviceType::Hood => "On and off",
            DeviceType::Fridge => "Temperature and its door",
            DeviceType::CoffeeMaker => "Makes drinks as programs, started from afar",
            DeviceType::WaterHeater => "On and off, and the water temperature",
            DeviceType::Humidifier => "On and off, and the room humidity",
            DeviceType::Dehumidifier => "On and off, and the room humidity",
            DeviceType::Phone => "At home, then away for a while and back again",
            DeviceType::Calendar => "Today's one event, all day, and nothing after it",
            DeviceType::WebValue => "A number read from an address, read again when asked",
            DeviceType::AiModel => {
                "Answers a question at once with a made-up answer, and counts the day's questions"
            }
            DeviceType::Voice => "Speaks a text as a clip of silence, in one of two voices",
            DeviceType::WebService => "Answers each web request at once with what it was sent",
            DeviceType::Command => "Runs at once: exit code 0, and the input it was given as its output",
            DeviceType::DataExport => "An export that writes: its state, and the lines it wrote",
            DeviceType::McpServer => "An MCP server with two tools; the simulated AI model calls none",
            DeviceType::AccessPoint => {
                "A dozen phones and laptops on its Wi-Fi, and a busy processor now and then"
            }
            DeviceType::NetworkSwitch => {
                "Nine machines on its ports and the power it gives them over Ethernet"
            }
            DeviceType::Nas => "Two fifths full, healthy, a little warm",
            DeviceType::Ups => "On mains power, a fifth loaded, its battery full",
            DeviceType::DnsFilter => "Blocks about one name lookup in eight",
            DeviceType::SpeedTest => "A line of 94 Mbit/s down and 38 up",
            DeviceType::MediaServer => {
                "A media library of a few folders of music and a picture, to browse and play"
            }
        }
    }

    /// Whether a device of this type sleeps between reports, as battery
    /// sensors, remotes, valves and locks do: a firmware update waits for
    /// it to wake up.
    pub fn sleeps(self) -> bool {
        matches!(
            self,
            DeviceType::MotionSensor
                | DeviceType::ClimateSensor
                | DeviceType::ContactSensor
                | DeviceType::LeakSensor
                | DeviceType::Remote
                | DeviceType::LightSensor
                | DeviceType::RadiatorValve
                | DeviceType::DoorLock
                | DeviceType::SmokeAlarm
                | DeviceType::Tag
        )
    }

    pub fn kind(self) -> &'static str {
        match self {
            DeviceType::ColorLamp
            | DeviceType::WhiteLamp
            | DeviceType::DimmableLamp
            | DeviceType::LedStrip => "light",
            DeviceType::Plug => "plug",
            DeviceType::MotionSensor => "motion_sensor",
            DeviceType::ClimateSensor => "climate_sensor",
            DeviceType::ContactSensor => "contact_sensor",
            DeviceType::LeakSensor => "leak_sensor",
            DeviceType::Remote => "remote",
            DeviceType::WallSwitch => "switch",
            DeviceType::LightSensor => "light_sensor",
            DeviceType::PowerMeter => "power_meter",
            DeviceType::HomeBattery => "home_battery",
            DeviceType::SolarInverter => "solar_inverter",
            DeviceType::GridMeter => "grid_meter",
            DeviceType::HomeMeter => "home_meter",
            DeviceType::GasMeter => "gas_meter",
            DeviceType::WaterMeter => "water_meter",
            DeviceType::HeatMeter => "heat_meter",
            DeviceType::HeatPump => "heat_pump",
            DeviceType::Blind => "blind",
            DeviceType::Curtain => "curtain",
            DeviceType::Shutter => "shutter",
            DeviceType::GarageDoor => "garage_door",
            DeviceType::Gate => "gate",
            DeviceType::RadiatorValve => "radiator_valve",
            DeviceType::Thermostat => "thermostat",
            DeviceType::AirConditioner => "air_conditioner",
            DeviceType::DoorLock => "lock",
            DeviceType::CeilingFan => "fan",
            DeviceType::AirPurifier => "air_purifier",
            DeviceType::AirQualitySensor => "air_quality_sensor",
            DeviceType::WaterValve => "valve",
            DeviceType::SmokeAlarm => "smoke_sensor",
            DeviceType::Siren => "siren",
            DeviceType::AlarmPanel => "alarm",
            DeviceType::Speaker => "speaker",
            DeviceType::Tv => "tv",
            DeviceType::MediaPlayer => "media_player",
            DeviceType::RobotVacuum => "vacuum",
            DeviceType::Router => "router",
            DeviceType::Weather => "weather",
            DeviceType::SolarForecast => "solar_forecast",
            DeviceType::PowerGrid | DeviceType::ElectricityPrice => "power_grid",
            DeviceType::Tag => "tag",
            DeviceType::PresenceRadar => "motion_sensor",
            DeviceType::MessageChannel => "message_channel",
            DeviceType::MessageTopic => "message_topic",
            DeviceType::Radio => "radio",
            DeviceType::Camera => "camera",
            DeviceType::Doorbell => "doorbell",
            DeviceType::Printer => "printer",
            DeviceType::Washer => "washer",
            DeviceType::Dryer => "dryer",
            DeviceType::Dishwasher => "dishwasher",
            DeviceType::Oven => "oven",
            DeviceType::Car => "car",
            DeviceType::Tracker => "tracker",
            DeviceType::EvCharger => "ev_charger",
            DeviceType::Cooktop => "cooktop",
            DeviceType::Hood => "hood",
            DeviceType::Fridge => "fridge",
            DeviceType::CoffeeMaker => "coffee_maker",
            DeviceType::WaterHeater => "water_heater",
            DeviceType::Humidifier => "humidifier",
            DeviceType::Dehumidifier => "dehumidifier",
            DeviceType::Phone => "phone",
            DeviceType::Calendar => "calendar",
            DeviceType::WebValue => "web_value",
            DeviceType::AiModel => "ai_model",
            DeviceType::Voice => "voice",
            DeviceType::WebService => "web_service",
            DeviceType::Command => "command",
            DeviceType::DataExport => "data_export",
            DeviceType::McpServer => "mcp_server",
            DeviceType::AccessPoint => "access_point",
            DeviceType::NetworkSwitch => "network_switch",
            DeviceType::Nas => "nas",
            DeviceType::Ups => "ups",
            DeviceType::DnsFilter => "dns_filter",
            DeviceType::SpeedTest => "speed_test",
            DeviceType::MediaServer => "media_server",
        }
    }

    /// Its title inside a sentence: small letters, but for a word written in
    /// capitals (TV, NAS, UPS, DNS).
    pub fn title_in_text(self) -> String {
        self.title()
            .split(' ')
            .map(|w| {
                if w.len() > 1 && w.chars().all(|c| c.is_ascii_uppercase()) {
                    w.to_owned()
                } else {
                    w.to_lowercase()
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn model(self) -> String {
        let t = self.title_in_text();
        match self {
            DeviceType::ClimateSensor => "Simulated climate sensor".into(),
            DeviceType::ContactSensor => "Simulated door sensor".into(),
            DeviceType::LeakSensor => "Simulated leak sensor".into(),
            DeviceType::Shutter => "Simulated shutter".into(),
            DeviceType::LedStrip => "Simulated LED strip".into(),
            _ => format!("Simulated {t}"),
        }
    }

    pub fn is_light(self) -> bool {
        self.kind() == "light"
    }

    pub fn has_battery(self) -> bool {
        matches!(
            self,
            DeviceType::Tracker
                | DeviceType::MotionSensor
                | DeviceType::ClimateSensor
                | DeviceType::ContactSensor
                | DeviceType::LeakSensor
                | DeviceType::Remote
                | DeviceType::LightSensor
                | DeviceType::RadiatorValve
                | DeviceType::DoorLock
                | DeviceType::SmokeAlarm
                | DeviceType::RobotVacuum
                | DeviceType::Tag
        )
    }

    /// Whether it has an on/off of its own.
    pub fn has_onoff(self) -> bool {
        self.is_light()
            || matches!(
                self,
                DeviceType::Plug
                    | DeviceType::WallSwitch
                    | DeviceType::AirConditioner
                    | DeviceType::CeilingFan
                    | DeviceType::AirPurifier
                    | DeviceType::Tv
                    | DeviceType::MediaPlayer
                    | DeviceType::DnsFilter
                    | DeviceType::Cooktop
                    | DeviceType::Hood
                    | DeviceType::WaterHeater
                    | DeviceType::Humidifier
                    | DeviceType::Dehumidifier
            )
    }

    /// The default white range of a lamp with colour temperature.
    pub fn kelvin(self) -> Option<[f64; 2]> {
        match self {
            DeviceType::ColorLamp => Some([2200.0, 6500.0]),
            DeviceType::WhiteLamp => Some([2200.0, 4000.0]),
            _ => None,
        }
    }

    /// Seconds from closed to open, for a covering or a valve.
    pub fn travel_s(self) -> Option<f64> {
        match self {
            DeviceType::Blind => Some(10.0),
            DeviceType::Curtain => Some(12.5),
            DeviceType::Shutter | DeviceType::GarageDoor => Some(20.0),
            DeviceType::Gate => Some(25.0),
            DeviceType::WaterValve => Some(5.0),
            _ => None,
        }
    }

    pub fn is_covering(self) -> bool {
        matches!(
            self,
            DeviceType::Blind
                | DeviceType::Curtain
                | DeviceType::Shutter
                | DeviceType::GarageDoor
                | DeviceType::Gate
        )
    }

    pub fn is_media(self) -> bool {
        matches!(
            self,
            DeviceType::Speaker | DeviceType::Tv | DeviceType::MediaPlayer
        )
    }

    pub fn climate(self) -> Option<Climate> {
        match self {
            DeviceType::RadiatorValve => Some(Climate {
                modes: &["off", "heat"],
                setpoint: [5.0, 30.0],
                start_setpoint: 21.0,
                start_mode: "heat",
                ambient: [16.0, 18.5],
                rate: 3.0,
                start: 19.0,
            }),
            DeviceType::Thermostat => Some(Climate {
                modes: &["off", "heat", "cool", "auto"],
                setpoint: [5.0, 30.0],
                start_setpoint: 21.0,
                start_mode: "heat",
                ambient: [17.0, 20.0],
                rate: 2.0,
                start: 19.5,
            }),
            DeviceType::HeatPump => Some(Climate {
                modes: &["off", "heat", "cool", "auto"],
                setpoint: [5.0, 30.0],
                start_setpoint: 21.0,
                start_mode: "heat",
                ambient: [16.5, 19.5],
                rate: 1.5,
                start: 19.0,
            }),
            DeviceType::AirConditioner => Some(Climate {
                modes: &["off", "cool", "heat", "auto", "fan_only", "dry"],
                setpoint: [16.0, 30.0],
                start_setpoint: 24.0,
                start_mode: "cool",
                ambient: [24.0, 28.5],
                rate: 3.0,
                start: 26.0,
            }),
            _ => None,
        }
    }

    /// The fan modes of a device with a fan.
    pub fn fan_modes(self) -> Option<&'static [&'static str]> {
        match self {
            DeviceType::AirConditioner => Some(&["auto", "low", "medium", "high"]),
            DeviceType::CeilingFan => Some(&["normal", "natural", "sleep"]),
            DeviceType::AirPurifier => Some(&["auto", "sleep", "manual"]),
            _ => None,
        }
    }

    /// The answer delay a device of this type has unless the file says.
    pub fn delay_ms(self) -> u64 {
        match self {
            DeviceType::DoorLock => 1200,
            _ => 150,
        }
    }
}

pub fn buttons(spec: &DeviceSpec) -> u8 {
    spec.buttons.unwrap_or(2).clamp(1, 4)
}

fn names(list: &Option<Vec<String>>, default: &[&str]) -> Vec<String> {
    list.clone()
        .unwrap_or_else(|| default.iter().map(|s| (*s).to_owned()).collect())
}

pub fn effects(spec: &DeviceSpec) -> Vec<String> {
    names(&spec.effects, &DEFAULT_EFFECTS)
}

pub fn scenes(spec: &DeviceSpec) -> Vec<String> {
    names(&spec.scenes, &DEFAULT_SCENES)
}

/// A media device's tracks, or a TV's channels.
pub fn titles(spec: &DeviceSpec) -> Vec<String> {
    if let Some(songs) = &spec.songs {
        songs.iter().map(|s| s.title.clone()).collect()
    } else if spec.ty == DeviceType::Tv {
        names(&spec.titles, &DEFAULT_CHANNELS)
    } else {
        names(&spec.titles, &DEFAULT_TRACKS)
    }
}

pub fn travel_s(spec: &DeviceSpec) -> f64 {
    spec.travel_s.or(spec.ty.travel_s()).unwrap_or(10.0)
}

fn options(list: &[&str]) -> Limits {
    Limits::new().options(list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
}

/// The parts of a device, as the protocol describes them.
pub fn parts(spec: &DeviceSpec) -> Vec<Part> {
    let ty = spec.ty;
    let mut main = Vec::new();
    if ty.has_onoff() {
        main.push(PartCapability::new("onoff"));
    }
    if ty.is_light() {
        main.push(PartCapability::new("level").with_features(&["transition"]));
    }
    if matches!(ty, DeviceType::ColorLamp | DeviceType::LedStrip) {
        main.push(PartCapability::new("color"));
    }
    if let Some(default) = ty.kelvin() {
        let [lo, hi] = spec.kelvin.unwrap_or(default);
        main.push(PartCapability::new("color_temperature").with_limit("kelvin", Limits::range(lo, hi)));
    }
    if ty == DeviceType::LedStrip {
        main.push(
            PartCapability::new("light_effect")
                .with_values(&["speed"])
                .with_limit("effect", Limits::new().options(effects(spec))),
        );
        main.push(
            PartCapability::new("stored_scenes")
                .with_values(&["current"])
                .with_limit("current", Limits::new().options(scenes(spec))),
        );
    }
    // Lamps show themselves, and so does every device on a Zigbee network.
    if matches!(
        ty,
        DeviceType::ColorLamp | DeviceType::WhiteLamp | DeviceType::DimmableLamp
    ) || on_zigbee(spec)
    {
        main.push(PartCapability::new("identify"));
    }
    if tells_signal(spec) {
        main.push(PartCapability::new("signal").with_values(&["strength", "quality"]));
    }
    if ty.is_covering() {
        let c = if ty == DeviceType::Blind {
            PartCapability::new("window_covering")
                .with_features(&["position", "tilt"])
                .with_values(&["position", "tilt", "moving"])
        } else {
            PartCapability::new("window_covering")
                .with_features(&["position"])
                .with_values(&["position", "moving"])
        };
        main.push(c);
    }
    if let Some(c) = ty.climate() {
        main.push(
            PartCapability::new("thermostat")
                .with_values(&["action"])
                .with_limit(
                    "setpoint",
                    Limits::new().min(c.setpoint[0]).max(c.setpoint[1]).step(0.5),
                )
                .with_limit("mode", options(c.modes)),
        );
    }
    if let Some(modes) = ty.fan_modes() {
        main.push(
            PartCapability::new("fan")
                .with_values(&["mode"])
                .with_limit("mode", options(modes)),
        );
    }
    if ty.is_media() {
        let shows: &[&str] = if spec.songs.is_some() {
            &["title", "artist", "album"]
        } else {
            &["title"]
        };
        main.push(
            PartCapability::new("media_playback")
                .with_values(shows)
                .with_features(&["play_url"]),
        );
        main.push(PartCapability::new("volume").with_values(&["muted"]));
    }
    match ty {
        DeviceType::Plug => {
            main.push(PartCapability::new("power_measurement"));
            main.push(PartCapability::new("energy_meter"));
        }
        DeviceType::MotionSensor => {
            main.push(PartCapability::new("occupancy"));
            main.push(PartCapability::new("illuminance_measurement"));
        }
        DeviceType::ClimateSensor => {
            main.push(PartCapability::new("temperature_measurement"));
            main.push(PartCapability::new("humidity_measurement"));
        }
        DeviceType::ContactSensor => main.push(PartCapability::new("contact")),
        DeviceType::LeakSensor => main.push(PartCapability::new("water_leak")),
        DeviceType::LightSensor => main.push(PartCapability::new("illuminance_measurement")),
        DeviceType::PowerMeter => {
            main.push(PartCapability::new("power_measurement").with_values(&["voltage", "current"]));
            main.push(PartCapability::new("energy_meter"));
        }
        // Energy each way: a battery's charge and discharge, an inverter's own
        // draw and what it produced.
        DeviceType::HomeBattery => {
            main.push(PartCapability::new("energy_storage").with_values(&["capacity", "reserve", "mode"]));
            main.push(PartCapability::new("energy_meter").with_values(&["exported"]));
            main.push(PartCapability::new("power_measurement"));
        }
        DeviceType::SolarInverter => {
            main.push(PartCapability::new("energy_meter").with_values(&["exported"]));
            main.push(PartCapability::new("power_measurement"));
        }
        // The home's connection to the grid, each way, and a meter of what
        // the home uses.
        DeviceType::GridMeter => {
            main.push(PartCapability::new("power_measurement"));
            main.push(PartCapability::new("energy_meter").with_values(&["exported"]));
        }
        DeviceType::HomeMeter => {
            main.push(PartCapability::new("power_measurement"));
            main.push(PartCapability::new("energy_meter"));
        }
        DeviceType::GasMeter => main.push(PartCapability::new("gas_meter").with_values(&["flow"])),
        DeviceType::WaterMeter => {
            main.push(PartCapability::new("water_meter").with_values(&["flow", "temperature"]))
        }
        DeviceType::HeatMeter => main.push(PartCapability::new("heat_meter").with_values(&[
            "power",
            "volume",
            "supply_temperature",
            "return_temperature",
            "flow",
        ])),
        DeviceType::HeatPump => {
            main.push(PartCapability::new("temperature_measurement"));
            main.push(PartCapability::new("power_measurement"));
            main.push(PartCapability::new("energy_meter"));
            main.push(PartCapability::new("heat_meter").with_values(&["power"]));
        }
        DeviceType::RadiatorValve | DeviceType::AirConditioner => {
            main.push(PartCapability::new("temperature_measurement"));
        }
        DeviceType::Thermostat => {
            main.push(PartCapability::new("temperature_measurement"));
            main.push(PartCapability::new("humidity_measurement"));
        }
        DeviceType::DoorLock => main.push(PartCapability::new("lock")),
        DeviceType::AirPurifier => {
            main.push(PartCapability::new("pm25_measurement"));
            main.push(PartCapability::new("air_quality"));
        }
        DeviceType::AirQualitySensor => {
            for c in [
                "co2_measurement",
                "pm25_measurement",
                "pm10_measurement",
                "tvoc_measurement",
                "air_quality",
                "temperature_measurement",
                "humidity_measurement",
                "pressure_measurement",
            ] {
                main.push(PartCapability::new(c));
            }
        }
        DeviceType::WaterValve => main.push(PartCapability::new("valve").with_values(&["level"])),
        DeviceType::SmokeAlarm => {
            main.push(PartCapability::new("smoke"));
            main.push(PartCapability::new("carbon_monoxide"));
        }
        DeviceType::Siren => main.push(PartCapability::new("siren")),
        DeviceType::AlarmPanel => main.push(PartCapability::new("alarm_panel")),
        DeviceType::RobotVacuum => main.push(match &spec.rooms {
            // It has a map: it cleans rooms by name, as strong as it is told.
            Some(rooms) => PartCapability::new("vacuum")
                .with_features(&["rooms", "fan_speed"])
                .with_values(&["fan_speed"])
                .with_limit("room", Limits::new().options(rooms.clone()))
                .with_limit("fan_speed", options(&SUCTION)),
            None => PartCapability::new("vacuum"),
        }),
        DeviceType::Router => {
            main.push(PartCapability::new("internet_connection").with_values(&["external_address"]));
            main.push(PartCapability::new("data_rate"));
        }
        // An online service's present only: no hours or days ahead.
        DeviceType::Weather => main.push(PartCapability::new("weather").with_values(&[
            "temperature",
            "humidity",
            "wind_speed",
            "wind_direction",
            "pressure",
            "precipitation",
            "cloud_cover",
        ])),
        DeviceType::SolarForecast => main.push(PartCapability::new("solar_forecast").with_values(&["power"])),
        DeviceType::Phone => {
            main.push(PartCapability::new("presence"));
            // Someone has it with them: it tells where.
            if spec.who.is_some() {
                main.push(PartCapability::new("location").with_values(&["accuracy"]));
            }
        }
        DeviceType::PowerGrid => {
            main.push(PartCapability::new("carbon_intensity"));
            if spec.led {
                main.push(PartCapability::new("grid_mix").with_values(&["fossil_free", "renewable"]));
            }
        }
        DeviceType::Tag => main.push(PartCapability::new("presence").with_values(&["distance"])),
        DeviceType::PresenceRadar => main.push(PartCapability::new("occupancy")),
        DeviceType::MessageChannel => main.push(PartCapability::new("messaging").with_features(&["buttons"])),
        DeviceType::MessageTopic => {
            main.push(PartCapability::new("message_topic").with_features(&["publish"]))
        }
        DeviceType::Radio => {
            main.push(PartCapability::new("radio_station").with_values(&["codec", "bitrate"]))
        }
        // Both take the one fixed still (crate::stills).
        DeviceType::Camera => main.push(
            PartCapability::new("camera")
                .with_values(&["motion", "person", "stream", "small_stream"])
                .with_features(&["snapshot"]),
        ),
        DeviceType::Doorbell => main.push(
            PartCapability::new("camera")
                .with_values(&["motion", "person", "stream"])
                .with_features(&["snapshot"]),
        ),
        DeviceType::Printer => {
            main.push(PartCapability::new("printer"));
            main.push(PartCapability::new("supply_level").with_values(&["level"]));
        }
        DeviceType::Washer
        | DeviceType::Dryer
        | DeviceType::Dishwasher
        | DeviceType::Oven
        | DeviceType::CoffeeMaker => {
            main.push(
                PartCapability::new("operational_state")
                    .with_features(&["remote_start", "pause", "stop"])
                    .with_values(if spec.led {
                        &["program", "phase", "ends_at", "progress", "remote_start"]
                    } else {
                        &["program", "ends_at", "remote_start"]
                    })
                    .with_limit("program", Limits::new().options(programs(ty))),
            );
            if ty == DeviceType::Oven {
                main.push(PartCapability::new("temperature_measurement"));
            }
        }
        DeviceType::Fridge => {
            main.push(PartCapability::new("temperature_measurement"));
            main.push(PartCapability::new("contact"));
        }
        DeviceType::Tracker => main.push(PartCapability::new("location").with_values(&["accuracy"])),
        DeviceType::Car => main.push(
            PartCapability::new("vehicle")
                .with_features(&["lock", "charging", "charge_limit", "climate"])
                .with_values(&[
                    "charge_level",
                    "range",
                    "charging",
                    "charge_power",
                    "charge_limit",
                    "latitude",
                    "longitude",
                    "locked",
                    "doors_open",
                    "windows_open",
                    "climate",
                    "inside_temperature",
                    "odometer",
                ]),
        ),
        DeviceType::EvCharger => main.push(
            PartCapability::new("ev_charger")
                .with_features(&["current_limit", "modes", "availability"])
                .with_values(&[
                    "plugged",
                    "power",
                    "session_energy",
                    "energy",
                    "current_limit",
                    "mode",
                ])
                .with_limit("current_limit", Limits::range(6.0, 16.0))
                .with_limit("mode", options(&EV_MODES)),
        ),
        DeviceType::WaterHeater => main.push(PartCapability::new("temperature_measurement")),
        DeviceType::Humidifier | DeviceType::Dehumidifier => {
            main.push(PartCapability::new("humidity_measurement"))
        }
        DeviceType::Calendar => main.push(PartCapability::new("calendar")),
        DeviceType::WebValue => main.push(PartCapability::new("web_value")),
        DeviceType::AiModel => main.push(PartCapability::new("language_model")),
        DeviceType::WebService => main.push(PartCapability::new("web_request")),
        DeviceType::Command => main.push(PartCapability::new("command_line").with_features(&["run"])),
        DeviceType::DataExport => main.push(PartCapability::new("data_export")),
        DeviceType::McpServer => main.push(PartCapability::new("mcp_tools")),
        DeviceType::AccessPoint => {
            main.push(PartCapability::new("network_clients"));
            main.push(PartCapability::new("processor"));
        }
        DeviceType::NetworkSwitch => {
            main.push(PartCapability::new("network_clients"));
            main.push(PartCapability::new("power_measurement"));
        }
        DeviceType::Nas => {
            main.push(PartCapability::new("storage").with_values(&["used", "total", "usage"]));
            main.push(PartCapability::new("storage_health"));
            main.push(PartCapability::new("processor"));
            main.push(PartCapability::new("memory").with_values(&["total", "usage"]));
            main.push(PartCapability::new("temperature_measurement"));
        }
        DeviceType::Ups => {
            main.push(PartCapability::new("ups").with_values(&["runtime", "load"]));
            main.push(PartCapability::new("battery").with_values(&["level"]));
            main.push(PartCapability::new("power_measurement"));
        }
        DeviceType::DnsFilter => {
            main.push(PartCapability::new("dns_queries").with_values(&["blocked_share", "response_time"]))
        }
        DeviceType::SpeedTest => main.push(PartCapability::new("speed_test").with_values(&["jitter"])),
        DeviceType::Voice => main.push(PartCapability::new("speech").with_limit(
            "voice",
            Limits::new().options(vec![VOICE.to_owned(), "Slow simulated".to_owned()]),
        )),
        DeviceType::MediaServer => main.push(PartCapability::new("media_library")),
        _ => {}
    }
    if spec.led && meters_itself(ty) {
        main.push(PartCapability::new("power_measurement"));
        main.push(PartCapability::new("energy_meter"));
    }
    let button = || PartCapability::new("button").with_features(&["multi_press", "long_press"]);
    let n = buttons(spec);
    if (ty == DeviceType::Remote && n == 1) || ty == DeviceType::WallSwitch {
        main.push(button());
    }
    if ty.has_battery() {
        main.push(PartCapability::new("battery").with_values(&["level", "low"]));
    }
    if let Some((capability, parts)) = ahead(spec) {
        return parts
            .into_iter()
            .map(|(part, label)| {
                let values = ahead_values(ty, &part);
                Part::new(part, vec![PartCapability::new(capability).with_values(values)]).label(label)
            })
            .collect();
    }
    let mut parts = vec![Part::new("main", main).label(spec.label.clone())];
    // A doorbell's button is a part of its own, as the camera module reports one.
    if ty == DeviceType::Doorbell {
        parts.push(Part::new("doorbell", vec![PartCapability::new("button")]).kind("doorbell"));
    }
    if ty == DeviceType::Remote && n > 1 {
        for i in 1..=n {
            parts.push(Part::new(format!("button_{i}"), vec![button()]).label(format!("Button {i}")));
        }
    }
    // A radar's people, one part each.
    if ty == DeviceType::PresenceRadar {
        for i in 1..=crate::radar::TARGETS {
            parts.push(
                Part::new(
                    format!("target_{i}"),
                    vec![PartCapability::new("target_position").with_values(&["speed", "field", "range"])],
                )
                .label(format!("Target {i}")),
            );
        }
    }
    parts
}

/// Whether a household's machine tells what it uses.
fn meters_itself(ty: DeviceType) -> bool {
    matches!(
        ty,
        DeviceType::Washer
            | DeviceType::Dryer
            | DeviceType::Dishwasher
            | DeviceType::CoffeeMaker
            | DeviceType::Fridge
            | DeviceType::Cooktop
            | DeviceType::Tv
    )
}

/// The capability and the parts of a device that looks ahead; weather and
/// the sun do so in a household only.
fn ahead(spec: &DeviceSpec) -> Option<(&'static str, Vec<(String, String)>)> {
    match spec.ty {
        DeviceType::ElectricityPrice => Some((
            "electricity_price",
            crate::ahead::hour_parts(crate::ahead::PRICE_HOURS),
        )),
        DeviceType::Weather if spec.led => Some(("weather", crate::ahead::weather_parts())),
        DeviceType::SolarForecast if spec.led => Some(("solar_forecast", crate::ahead::sun_parts())),
        _ => None,
    }
}

/// The optional values each of those parts has.
fn ahead_values(ty: DeviceType, part: &str) -> &'static [&'static str] {
    match (ty, part) {
        (DeviceType::Weather, "now") => &[
            "temperature",
            "humidity",
            "wind_speed",
            "wind_direction",
            "pressure",
            "precipitation",
            "cloud_cover",
            "daylight",
        ],
        (DeviceType::Weather, p) if p.starts_with("hour_") => {
            &["starts", "temperature", "precipitation", "wind_speed", "daylight"]
        }
        (DeviceType::Weather, _) => &[
            "starts",
            "temperature_max",
            "temperature_min",
            "precipitation",
            "wind_speed",
        ],
        (DeviceType::SolarForecast, "now") => &["power"],
        (DeviceType::SolarForecast, "today") => &["energy", "energy_remaining", "peak_power", "peak_at"],
        (DeviceType::SolarForecast, "tomorrow") => &["energy", "peak_power", "peak_at"],
        (DeviceType::SolarForecast, _) => &["starts", "power"],
        _ => &["starts", "currency"],
    }
}

/// A number from 0 to 1 that is the same for the same text, for starting
/// values that differ between devices but stay across restarts.
pub fn spread(text: &str) -> f64 {
    let mut h: u32 = 2_166_136_261;
    for b in text.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(16_777_619);
    }
    (h % 10_000) as f64 / 10_000.0
}

/// The programs a simulated appliance offers, as its maker names them.
fn programs(ty: DeviceType) -> Vec<String> {
    let p: &[&str] = match ty {
        DeviceType::Washer => &["Cotton", "Eco 40-60", "Quick 15'"],
        DeviceType::Dryer => &["Cotton", "Synthetics", "Wool"],
        DeviceType::Dishwasher => &["Eco 50°", "Auto", "Quick 45°"],
        DeviceType::Oven => &["Hot air", "Top and bottom heat", "Grill"],
        DeviceType::CoffeeMaker => &["Espresso", "Coffee", "Cappuccino"],
        _ => &[],
    };
    p.iter().map(|s| (*s).to_owned()).collect()
}

fn held(start: Data, report_s: f64) -> ValueSpec {
    ValueSpec {
        start: Some(start),
        report_s: Some(report_s),
        ..Default::default()
    }
}

fn text(s: &str) -> Data {
    Data::Text(s.into())
}

fn every(report_s: f64) -> ValueSpec {
    ValueSpec {
        report_s: Some(report_s),
        ..Default::default()
    }
}

fn walk(min: f64, max: f64, step: f64, start: f64, report_s: f64) -> ValueSpec {
    ValueSpec {
        walk: Some(WalkSpec { min, max, step }),
        start: Some(Data::Number(start)),
        report_s: Some(report_s),
        ..Default::default()
    }
}

/// A total that starts at `start` and grows from its rate (`Special::Energy`).
fn grows(start: f64, report_s: f64) -> ValueSpec {
    held(Data::Number(start), report_s)
}

/// A number that moves to the next of `values` every `every_s` seconds.
fn stepping(values: &[f64], every_s: f64, report_s: f64) -> ValueSpec {
    ValueSpec {
        step: Some(StepSpec {
            values: values.iter().map(|n| Data::Number(*n)).collect(),
            every_s,
        }),
        report_s: Some(report_s),
        ..Default::default()
    }
}

/// The values of a device that looks ahead: every value of `capability`
/// each of its parts has.
fn ahead_slots(capability: &'static str, parts: Vec<Part>) -> Vec<Slot> {
    let Some(cap) = homesm_base::catalogue::Catalogue::get().capability(capability) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for p in parts {
        for pc in p.capabilities.iter().filter(|c| c.capability == capability) {
            for v in cap
                .values
                .iter()
                .filter(|v| !v.optional || pc.values.contains(&v.id))
            {
                out.push(Slot {
                    part: p.part.clone(),
                    capability,
                    value: v.id.as_str(),
                    default: every(0.0),
                    special: Special::Ahead,
                });
            }
        }
    }
    out
}

/// The values a device reports, with their default behaviours.
pub fn slots(spec: &DeviceSpec, id: &str) -> Vec<Slot> {
    let ty = spec.ty;
    if let Some((capability, _)) = ahead(spec) {
        return ahead_slots(capability, parts(spec));
    }
    let mut out = Vec::new();
    let mut add = |capability: &'static str, value: &'static str, default: ValueSpec, special: Special| {
        out.push(Slot {
            part: "main".into(),
            capability,
            value,
            default,
            special,
        });
    };
    if ty.has_onoff() {
        add("onoff", "on", held(Data::Bool(false), 0.0), Special::None);
    }
    if tells_signal(spec) {
        // As the network's map has it, and never quite still.
        let quality = (f64::from(crate::networks::heard(id)) / 2.55).round();
        let strength = (-94.0 + quality * 0.52).round();
        add(
            "signal",
            "strength",
            walk(strength - 3.0, strength + 3.0, 1.0, strength, SIGNAL_S),
            Special::None,
        );
        add(
            "signal",
            "quality",
            walk(
                (quality - 5.0).max(0.0),
                (quality + 5.0).min(100.0),
                2.0,
                quality,
                SIGNAL_S,
            ),
            Special::None,
        );
    }
    if ty.is_light() {
        let level = if ty == DeviceType::LedStrip { 60.0 } else { 80.0 };
        add("level", "level", held(Data::Number(level), 0.0), Special::None);
    }
    match ty {
        DeviceType::ColorLamp => add(
            "color",
            "color",
            held(
                Data::Color(Color {
                    xy: None,
                    hs: Some([35.0, 80.0]),
                    rgb: None,
                }),
                0.0,
            ),
            Special::None,
        ),
        DeviceType::LedStrip => add(
            "color",
            "color",
            held(Data::Color(Color::rgb(255, 122, 48)), 0.0),
            Special::None,
        ),
        _ => {}
    }
    if ty.kelvin().is_some() {
        add(
            "color_temperature",
            "kelvin",
            held(Data::Number(2700.0), 0.0),
            Special::None,
        );
    }
    if ty == DeviceType::LedStrip {
        let first = effects(spec).into_iter().next().unwrap_or_else(|| "Solid".into());
        add(
            "light_effect",
            "effect",
            held(Data::Text(first), 0.0),
            Special::None,
        );
        add(
            "light_effect",
            "speed",
            held(Data::Number(50.0), 0.0),
            Special::None,
        );
        add("stored_scenes", "current", held(Data::Null, 0.0), Special::None);
    }
    if ty.is_covering() {
        let open = !matches!(ty, DeviceType::GarageDoor | DeviceType::Gate);
        let start = if open { 100.0 } else { 0.0 };
        add(
            "window_covering",
            "position",
            held(Data::Number(start), 0.0),
            Special::None,
        );
        if ty == DeviceType::Blind {
            add(
                "window_covering",
                "tilt",
                held(Data::Number(50.0), 0.0),
                Special::None,
            );
        }
        add(
            "window_covering",
            "moving",
            held(text("stopped"), 0.0),
            Special::None,
        );
    }
    if let Some(c) = ty.climate() {
        add(
            "thermostat",
            "setpoint",
            held(Data::Number(c.start_setpoint), 0.0),
            Special::None,
        );
        add("thermostat", "mode", held(text(c.start_mode), 0.0), Special::None);
        add("thermostat", "action", every(0.0), Special::Action);
        add(
            "temperature_measurement",
            "temperature",
            ValueSpec {
                start: Some(Data::Number(c.start)),
                report_s: Some(60.0),
                ..Default::default()
            },
            Special::Room,
        );
    }
    if let Some(modes) = ty.fan_modes() {
        let speed = if ty == DeviceType::AirPurifier { 40.0 } else { 50.0 };
        add("fan", "speed", held(Data::Number(speed), 0.0), Special::None);
        add("fan", "mode", held(text(modes[0]), 0.0), Special::None);
    }
    if ty.is_media() {
        let state = if ty == DeviceType::Speaker {
            "stopped"
        } else {
            "off"
        };
        add("media_playback", "state", held(text(state), 0.0), Special::None);
        add("media_playback", "title", held(Data::Null, 0.0), Special::None);
        if spec.songs.is_some() {
            add("media_playback", "artist", held(Data::Null, 0.0), Special::None);
            add("media_playback", "album", held(Data::Null, 0.0), Special::None);
        }
        let volume = if ty == DeviceType::Tv { 20.0 } else { 30.0 };
        add("volume", "volume", held(Data::Number(volume), 0.0), Special::None);
        add("volume", "muted", held(Data::Bool(false), 0.0), Special::None);
    }
    match ty {
        DeviceType::Plug => {
            add("power_measurement", "power", every(30.0), Special::Power);
            let start = (1000.0 + 49_000.0 * spread(id)).round();
            add(
                "energy_meter",
                "imported",
                ValueSpec {
                    start: Some(Data::Number(start)),
                    report_s: Some(60.0),
                    ..Default::default()
                },
                Special::Energy,
            );
        }
        DeviceType::MotionSensor => {
            add(
                "occupancy",
                "occupied",
                ValueSpec {
                    start: Some(Data::Bool(false)),
                    motion: Some(MotionSpec {
                        per_hour: 4.0,
                        hold_s: Some([60.0, 120.0]),
                    }),
                    report_s: Some(0.0),
                    ..Default::default()
                },
                Special::None,
            );
            add(
                "illuminance_measurement",
                "illuminance",
                ValueSpec {
                    sun: Some(SunSpec { max: 250.0 }),
                    report_s: Some(120.0),
                    ..Default::default()
                },
                Special::None,
            );
        }
        DeviceType::ClimateSensor => {
            add(
                "temperature_measurement",
                "temperature",
                ValueSpec {
                    daily: Some(DailySpec {
                        min: 20.0,
                        max: 23.0,
                        peak_hour: Some(15.0),
                    }),
                    report_s: Some(60.0),
                    ..Default::default()
                },
                Special::None,
            );
            add(
                "humidity_measurement",
                "humidity",
                walk(35.0, 55.0, 0.3, (40.0 + 10.0 * spread(id)).round(), 60.0),
                Special::None,
            );
        }
        DeviceType::Thermostat => {
            add(
                "humidity_measurement",
                "humidity",
                walk(35.0, 55.0, 0.3, (40.0 + 10.0 * spread(id)).round(), 60.0),
                Special::None,
            );
        }
        DeviceType::ContactSensor => {
            add("contact", "open", held(Data::Bool(false), 3000.0), Special::None);
        }
        DeviceType::LeakSensor => {
            add(
                "water_leak",
                "leak",
                held(Data::Bool(false), 3000.0),
                Special::None,
            );
        }
        DeviceType::LightSensor => {
            add(
                "illuminance_measurement",
                "illuminance",
                ValueSpec {
                    sun: Some(SunSpec { max: 2000.0 }),
                    report_s: Some(60.0),
                    ..Default::default()
                },
                Special::None,
            );
        }
        DeviceType::PowerMeter => {
            add(
                "power_measurement",
                "power",
                walk(120.0, 3500.0, 150.0, 400.0, 10.0),
                Special::None,
            );
            add(
                "power_measurement",
                "voltage",
                walk(226.0, 236.0, 0.5, 230.0, 10.0),
                Special::None,
            );
            add("power_measurement", "current", every(10.0), Special::Current);
            let start = (100_000.0 + 900_000.0 * spread(id)).round();
            add(
                "energy_meter",
                "imported",
                ValueSpec {
                    start: Some(Data::Number(start)),
                    report_s: Some(60.0),
                    ..Default::default()
                },
                Special::Energy,
            );
        }
        DeviceType::HomeBattery => {
            add(
                "energy_storage",
                "level",
                held(Data::Number(60.0), 600.0),
                Special::None,
            );
            add(
                "energy_storage",
                "state",
                held(text("idle"), 600.0),
                Special::None,
            );
            add(
                "energy_storage",
                "capacity",
                held(Data::Number(10_000.0), 0.0),
                Special::None,
            );
            add(
                "energy_storage",
                "reserve",
                held(Data::Number(20.0), 0.0),
                Special::None,
            );
            add(
                "energy_storage",
                "mode",
                held(text("Self-consumption"), 0.0),
                Special::None,
            );
            add(
                "power_measurement",
                "power",
                held(Data::Number(0.0), 60.0),
                Special::None,
            );
            add(
                "energy_meter",
                "imported",
                grows(2_150_000.0, 60.0),
                Special::Energy,
            );
            add(
                "energy_meter",
                "exported",
                grows(1_930_000.0, 60.0),
                Special::Energy,
            );
        }
        // Positive power is power into the part: an inverter that produces
        // has a power below zero, and what it produced is energy given out.
        DeviceType::SolarInverter => {
            add(
                "power_measurement",
                "power",
                walk(-3500.0, -100.0, 150.0, -1500.0, 10.0),
                Special::None,
            );
            add("energy_meter", "imported", grows(12_000.0, 60.0), Special::Energy);
            let start = (4_000_000.0 + 2_000_000.0 * spread(id)).round();
            add("energy_meter", "exported", grows(start, 60.0), Special::Energy);
        }
        // Power into the part is drawn from the grid; below zero it is
        // returned, and counted as energy given out.
        DeviceType::GridMeter => {
            add(
                "power_measurement",
                "power",
                walk(-2000.0, 4000.0, 200.0, 600.0, 10.0),
                Special::None,
            );
            let start = (2_000_000.0 + 3_000_000.0 * spread(id)).round();
            add("energy_meter", "imported", grows(start, 60.0), Special::Energy);
            let start = (500_000.0 + 1_000_000.0 * spread(id)).round();
            add("energy_meter", "exported", grows(start, 60.0), Special::Energy);
        }
        DeviceType::HomeMeter => {
            add(
                "power_measurement",
                "power",
                walk(150.0, 3500.0, 150.0, 500.0, 10.0),
                Special::None,
            );
            let start = (3_000_000.0 + 3_000_000.0 * spread(id)).round();
            add("energy_meter", "imported", grows(start, 60.0), Special::Energy);
        }
        DeviceType::GasMeter => {
            let start = (3_000_000.0 + 2_000_000.0 * spread(id)).round();
            add("gas_meter", "volume", grows(start, 300.0), Special::Energy);
            add(
                "gas_meter",
                "flow",
                stepping(&[20.0, 0.0, 0.0, 0.0], 900.0, 60.0),
                Special::None,
            );
        }
        DeviceType::WaterMeter => {
            let start = (200_000.0 + 300_000.0 * spread(id)).round();
            add("water_meter", "volume", grows(start, 60.0), Special::Energy);
            let mut flow = [0.0; 12];
            flow[0] = 6.0;
            add("water_meter", "flow", stepping(&flow, 300.0, 60.0), Special::None);
            add(
                "water_meter",
                "temperature",
                walk(9.0, 13.0, 0.1, 11.0, 600.0),
                Special::None,
            );
        }
        DeviceType::HeatMeter => {
            add(
                "heat_meter",
                "energy",
                grows(18_400_000.0, 300.0),
                Special::Energy,
            );
            add(
                "heat_meter",
                "power",
                walk(500.0, 8000.0, 250.0, 3000.0, 30.0),
                Special::None,
            );
            add("heat_meter", "volume", grows(1_250_000.0, 300.0), Special::Energy);
            add(
                "heat_meter",
                "supply_temperature",
                walk(55.0, 70.0, 0.3, 62.0, 60.0),
                Special::None,
            );
            add(
                "heat_meter",
                "return_temperature",
                walk(35.0, 45.0, 0.3, 40.0, 60.0),
                Special::None,
            );
            add(
                "heat_meter",
                "flow",
                walk(2.0, 25.0, 0.5, 9.0, 30.0),
                Special::None,
            );
        }
        DeviceType::HeatPump => {
            add(
                "power_measurement",
                "power",
                walk(300.0, 2500.0, 100.0, 900.0, 10.0),
                Special::None,
            );
            add(
                "energy_meter",
                "imported",
                grows(3_400_000.0, 60.0),
                Special::Energy,
            );
            add(
                "heat_meter",
                "power",
                walk(1000.0, 8000.0, 300.0, 3200.0, 10.0),
                Special::None,
            );
            add("heat_meter", "energy", grows(11_900_000.0, 60.0), Special::Energy);
        }
        DeviceType::DoorLock => add("lock", "state", held(text("locked"), 3600.0), Special::None),
        DeviceType::AirPurifier => {
            add(
                "pm25_measurement",
                "pm25",
                ValueSpec {
                    start: Some(Data::Number(18.0)),
                    report_s: Some(60.0),
                    ..Default::default()
                },
                Special::Purify,
            );
            add("air_quality", "level", every(0.0), Special::Quality);
        }
        DeviceType::AirQualitySensor => {
            add(
                "co2_measurement",
                "co2",
                ValueSpec {
                    start: Some(Data::Number(600.0)),
                    report_s: Some(60.0),
                    ..Default::default()
                },
                Special::Co2,
            );
            add(
                "pm25_measurement",
                "pm25",
                walk(3.0, 30.0, 1.5, 8.0, 60.0),
                Special::None,
            );
            add("pm10_measurement", "pm10", every(60.0), Special::Pm10);
            add(
                "tvoc_measurement",
                "tvoc",
                walk(0.05, 0.8, 0.03, 0.2, 60.0),
                Special::None,
            );
            add("air_quality", "level", every(0.0), Special::Quality);
            add(
                "temperature_measurement",
                "temperature",
                ValueSpec {
                    daily: Some(DailySpec {
                        min: 19.5,
                        max: 22.5,
                        peak_hour: Some(16.0),
                    }),
                    report_s: Some(60.0),
                    ..Default::default()
                },
                Special::None,
            );
            add(
                "humidity_measurement",
                "humidity",
                walk(35.0, 60.0, 0.3, (42.0 + 8.0 * spread(id)).round(), 60.0),
                Special::None,
            );
            add(
                "pressure_measurement",
                "pressure",
                walk(1005.0, 1025.0, 0.2, 1013.0, 300.0),
                Special::None,
            );
        }
        DeviceType::WaterValve => {
            add("valve", "state", held(text("open"), 3600.0), Special::None);
            add("valve", "level", held(Data::Number(100.0), 0.0), Special::None);
        }
        DeviceType::SmokeAlarm => {
            add(
                "smoke",
                "detected",
                held(Data::Bool(false), 3000.0),
                Special::None,
            );
            add(
                "carbon_monoxide",
                "detected",
                held(Data::Bool(false), 3000.0),
                Special::None,
            );
        }
        DeviceType::Siren => add("siren", "active", held(Data::Bool(false), 0.0), Special::None),
        DeviceType::AlarmPanel => add("alarm_panel", "state", held(text("disarmed"), 0.0), Special::None),
        DeviceType::RobotVacuum => {
            add("vacuum", "state", held(text("docked"), 0.0), Special::None);
            if spec.rooms.is_some() {
                add("vacuum", "fan_speed", held(text(SUCTION[1]), 0.0), Special::None);
            }
        }
        DeviceType::Router => {
            add(
                "internet_connection",
                "state",
                held(text("connected"), 0.0),
                Special::None,
            );
            add(
                "internet_connection",
                "external_address",
                held(text("203.0.113.24"), 0.0),
                Special::None,
            );
            add(
                "data_rate",
                "received",
                walk(200_000.0, 90_000_000.0, 4_000_000.0, 12_000_000.0, 15.0),
                Special::None,
            );
            add(
                "data_rate",
                "sent",
                walk(50_000.0, 20_000_000.0, 1_000_000.0, 1_500_000.0, 15.0),
                Special::None,
            );
        }
        DeviceType::Weather => {
            add(
                "weather",
                "condition",
                ValueSpec {
                    step: Some(StepSpec {
                        values: [
                            "partly_cloudy",
                            "cloudy",
                            "light_rain",
                            "cloudy",
                            "mostly_clear",
                            "clear",
                        ]
                        .map(text)
                        .to_vec(),
                        every_s: 900.0,
                    }),
                    ..Default::default()
                },
                Special::None,
            );
            add(
                "weather",
                "temperature",
                ValueSpec {
                    daily: Some(DailySpec {
                        min: 6.0,
                        max: 15.0,
                        peak_hour: Some(15.0),
                    }),
                    report_s: Some(600.0),
                    ..Default::default()
                },
                Special::None,
            );
            add(
                "weather",
                "humidity",
                walk(45.0, 95.0, 2.0, 70.0, 600.0),
                Special::None,
            );
            add(
                "weather",
                "wind_speed",
                walk(0.0, 12.0, 0.8, 3.0, 600.0),
                Special::None,
            );
            add(
                "weather",
                "wind_direction",
                walk(0.0, 360.0, 15.0, 225.0, 600.0),
                Special::None,
            );
            add(
                "weather",
                "pressure",
                walk(1000.0, 1028.0, 0.3, 1015.0, 600.0),
                Special::None,
            );
            add(
                "weather",
                "precipitation",
                held(Data::Number(0.0), 600.0),
                Special::None,
            );
            add(
                "weather",
                "cloud_cover",
                walk(0.0, 100.0, 8.0, 50.0, 600.0),
                Special::None,
            );
        }
        DeviceType::SolarForecast => add(
            "solar_forecast",
            "power",
            ValueSpec {
                sun: Some(SunSpec { max: 3500.0 }),
                report_s: Some(600.0),
                ..Default::default()
            },
            Special::None,
        ),
        DeviceType::PowerGrid => {
            add(
                "carbon_intensity",
                "intensity",
                walk(80.0, 450.0, 15.0, 250.0, 900.0),
                Special::None,
            );
            if spec.led {
                add("grid_mix", "fossil_free", every(0.0), Special::None);
                add("grid_mix", "renewable", every(0.0), Special::None);
            }
        }
        DeviceType::Radio => {
            add(
                "radio_station",
                "url",
                held(text("http://radio.example.org/stream.mp3"), 0.0),
                Special::None,
            );
            add("radio_station", "codec", held(text("MP3"), 0.0), Special::None);
            add(
                "radio_station",
                "bitrate",
                held(Data::Number(128_000.0), 0.0),
                Special::None,
            );
        }
        DeviceType::PresenceRadar => {
            add(
                "occupancy",
                "occupied",
                held(Data::Bool(false), 0.0),
                Special::None,
            );
        }
        DeviceType::Tag => {
            add(
                "presence",
                "present",
                held(Data::Bool(true), 600.0),
                Special::None,
            );
            add(
                "presence",
                "distance",
                walk(0.5, 12.0, 0.4, (1.0 + 4.0 * spread(id)).round(), 30.0),
                Special::None,
            );
        }
        DeviceType::Camera | DeviceType::Doorbell => {
            add(
                "camera",
                "motion",
                ValueSpec {
                    start: Some(Data::Bool(false)),
                    motion: Some(MotionSpec {
                        per_hour: 6.0,
                        hold_s: Some([20.0, 60.0]),
                    }),
                    report_s: Some(0.0),
                    ..Default::default()
                },
                Special::None,
            );
            add("camera", "person", held(Data::Bool(false), 0.0), Special::None);
            add(
                "camera",
                "stream",
                held(text("rtsp://192.0.2.20:554/main"), 0.0),
                Special::None,
            );
            if ty == DeviceType::Camera {
                add(
                    "camera",
                    "small_stream",
                    held(text("rtsp://192.0.2.20:554/sub"), 0.0),
                    Special::None,
                );
            }
        }
        DeviceType::Washer
        | DeviceType::Dryer
        | DeviceType::Dishwasher
        | DeviceType::Oven
        | DeviceType::CoffeeMaker => {
            add(
                "operational_state",
                "state",
                held(text("idle"), 0.0),
                Special::None,
            );
            let first = programs(ty).into_iter().next().unwrap_or_default();
            add(
                "operational_state",
                "program",
                held(text(&first), 0.0),
                Special::None,
            );
            add(
                "operational_state",
                "remote_start",
                held(Data::Bool(true), 0.0),
                Special::None,
            );
            if spec.led {
                for v in ["phase", "ends_at", "progress"] {
                    add("operational_state", v, held(Data::Null, 0.0), Special::None);
                }
            }
            if ty == DeviceType::Oven {
                add(
                    "temperature_measurement",
                    "temperature",
                    walk(20.0, 24.0, 0.2, 21.0, 300.0),
                    Special::None,
                );
            }
        }
        DeviceType::Fridge => {
            add(
                "temperature_measurement",
                "temperature",
                walk(3.0, 6.0, 0.1, 4.0, 300.0),
                Special::None,
            );
            add("contact", "open", held(Data::Bool(false), 0.0), Special::None);
        }
        DeviceType::Car => {
            add(
                "vehicle",
                "charge_level",
                walk(55.0, 80.0, 0.5, 64.0, 60.0),
                Special::None,
            );
            add(
                "vehicle",
                "range",
                walk(250_000.0, 360_000.0, 2_000.0, 298_000.0, 60.0),
                Special::None,
            );
            add("vehicle", "charging", held(text("plugged"), 0.0), Special::None);
            add(
                "vehicle",
                "charge_power",
                held(Data::Number(0.0), 0.0),
                Special::None,
            );
            add(
                "vehicle",
                "charge_limit",
                held(Data::Number(80.0), 0.0),
                Special::None,
            );
            add(
                "vehicle",
                "latitude",
                held(Data::Number(51.51108), 0.0),
                Special::None,
            );
            add(
                "vehicle",
                "longitude",
                held(Data::Number(-0.13487), 0.0),
                Special::None,
            );
            add("vehicle", "locked", held(Data::Bool(true), 0.0), Special::None);
            add(
                "vehicle",
                "doors_open",
                held(Data::Bool(false), 0.0),
                Special::None,
            );
            add(
                "vehicle",
                "windows_open",
                held(Data::Bool(false), 0.0),
                Special::None,
            );
            add("vehicle", "climate", held(Data::Bool(false), 0.0), Special::None);
            add(
                "vehicle",
                "inside_temperature",
                walk(8.0, 14.0, 0.2, 11.0, 300.0),
                Special::None,
            );
            add(
                "vehicle",
                "odometer",
                held(Data::Number(48_215_000.0), 0.0),
                Special::None,
            );
        }
        DeviceType::Tracker if spec.who.is_some() => {
            for (v, d) in [
                ("latitude", Data::Null),
                ("longitude", Data::Null),
                ("accuracy", Data::Number(12.0)),
            ] {
                add("location", v, held(d, 0.0), Special::None);
            }
        }
        DeviceType::Tracker => {
            let (lat, lon) = (
                51.5111 + 0.004 * (spread(id) - 0.5),
                -0.1349 + 0.006 * (spread(id) - 0.5),
            );
            add(
                "location",
                "latitude",
                walk(lat - 0.01, lat + 0.01, 0.0004, lat, 30.0),
                Special::None,
            );
            add(
                "location",
                "longitude",
                walk(lon - 0.015, lon + 0.015, 0.0006, lon, 30.0),
                Special::None,
            );
            add(
                "location",
                "accuracy",
                walk(5.0, 25.0, 2.0, 10.0, 30.0),
                Special::None,
            );
        }
        DeviceType::EvCharger => {
            for (v, d) in [
                ("state", text("suspended_by_charger")),
                ("plugged", Data::Bool(true)),
                ("power", Data::Number(0.0)),
                ("session_energy", Data::Number(0.0)),
                ("energy", Data::Number(1_234_000.0)),
                ("current_limit", Data::Number(16.0)),
                ("mode", text("pv")),
            ] {
                add("ev_charger", v, held(d, 0.0), Special::None);
            }
        }
        DeviceType::WaterHeater => add(
            "temperature_measurement",
            "temperature",
            walk(45.0, 60.0, 0.5, 52.0, 300.0),
            Special::None,
        ),
        DeviceType::Humidifier => add(
            "humidity_measurement",
            "humidity",
            walk(35.0, 50.0, 0.5, 42.0, 300.0),
            Special::None,
        ),
        DeviceType::Dehumidifier => add(
            "humidity_measurement",
            "humidity",
            walk(50.0, 65.0, 0.5, 58.0, 300.0),
            Special::None,
        ),
        DeviceType::Printer => {
            add("printer", "state", held(text("idle"), 60.0), Special::None);
            add("printer", "reasons", held(text("Toner low"), 60.0), Special::None);
            add("supply_level", "state", held(text("low"), 60.0), Special::None);
            add(
                "supply_level",
                "level",
                held(Data::Number((5.0 + 5.0 * spread(id)).round()), 60.0),
                Special::None,
            );
        }
        // A garage door's state, open for 10 minutes every hour.
        DeviceType::MessageTopic => add(
            "message_topic",
            "text",
            ValueSpec {
                start: Some(text("closed")),
                step: Some(StepSpec {
                    values: vec![
                        text("closed"),
                        text("closed"),
                        text("closed"),
                        text("closed"),
                        text("closed"),
                        text("open"),
                    ],
                    every_s: 600.0,
                }),
                report_s: Some(0.0),
                ..Default::default()
            },
            Special::None,
        ),
        DeviceType::Calendar => {
            add(
                "calendar",
                "event",
                held(text("Working from home"), 3600.0),
                Special::None,
            );
            add("calendar", "next_event", held(Data::Null, 3600.0), Special::None);
            add("calendar", "next_starts", held(Data::Null, 3600.0), Special::None);
            add(
                "calendar",
                "today",
                held(text("Working from home"), 3600.0),
                Special::None,
            );
        }
        DeviceType::WebService => {
            add(
                "web_request",
                "last_status",
                held(Data::Null, 3600.0),
                Special::None,
            );
        }
        DeviceType::Command => {
            add(
                "command_line",
                "exit_code",
                held(Data::Null, 3600.0),
                Special::None,
            );
            add("command_line", "output", held(Data::Null, 3600.0), Special::None);
        }
        DeviceType::DataExport => {
            add(
                "data_export",
                "state",
                held(text("writing"), 3600.0),
                Special::None,
            );
            add(
                "data_export",
                "written",
                held(Data::Number(0.0), 3600.0),
                Special::None,
            );
        }
        DeviceType::McpServer => {
            add(
                "mcp_tools",
                "tools",
                held(Data::Number(2.0), 3600.0),
                Special::None,
            );
            add(
                "mcp_tools",
                "names",
                held(text("get_forecast, list_files"), 3600.0),
                Special::None,
            );
        }
        DeviceType::AiModel => {
            add(
                "language_model",
                "answer",
                held(Data::Null, 3600.0),
                Special::None,
            );
            add(
                "language_model",
                "model",
                held(text("simulated"), 3600.0),
                Special::None,
            );
            for (value, n) in [
                ("requests_today", 0.0),
                ("daily_limit", 50.0),
                ("input_tokens_today", 0.0),
                ("output_tokens_today", 0.0),
            ] {
                add(
                    "language_model",
                    value,
                    held(Data::Number(n), 3600.0),
                    Special::None,
                );
            }
        }
        DeviceType::Voice => add("speech", "voice", held(text(VOICE), 3600.0), Special::None),
        DeviceType::AccessPoint => {
            add(
                "network_clients",
                "count",
                walk(6.0, 20.0, 1.0, 12.0, 120.0),
                Special::None,
            );
            add(
                "processor",
                "usage",
                walk(2.0, 40.0, 2.0, 8.0, 60.0),
                Special::None,
            );
        }
        DeviceType::NetworkSwitch => {
            add(
                "network_clients",
                "count",
                held(Data::Number(9.0), 600.0),
                Special::None,
            );
            add(
                "power_measurement",
                "power",
                walk(10.0, 60.0, 1.0, 24.0, 60.0),
                Special::None,
            );
        }
        DeviceType::Nas => {
            add(
                "storage",
                "free",
                held(Data::Number(4.8e12), 600.0),
                Special::None,
            );
            add(
                "storage",
                "used",
                held(Data::Number(3.2e12), 600.0),
                Special::None,
            );
            add("storage", "total", held(Data::Number(8.0e12), 0.0), Special::None);
            add("storage", "usage", held(Data::Number(40.0), 600.0), Special::None);
            add(
                "storage_health",
                "state",
                held(text("healthy"), 0.0),
                Special::None,
            );
            add(
                "processor",
                "usage",
                walk(1.0, 30.0, 2.0, 5.0, 60.0),
                Special::None,
            );
            add("memory", "used", held(Data::Number(1.4e9), 60.0), Special::None);
            add("memory", "total", held(Data::Number(4.0e9), 0.0), Special::None);
            add("memory", "usage", held(Data::Number(35.0), 60.0), Special::None);
            add(
                "temperature_measurement",
                "temperature",
                walk(35.0, 48.0, 0.3, 41.0, 60.0),
                Special::None,
            );
        }
        DeviceType::Ups => {
            add("ups", "state", held(text("on_mains"), 0.0), Special::None);
            add(
                "ups",
                "runtime",
                walk(1500.0, 2400.0, 10.0, 1900.0, 60.0),
                Special::None,
            );
            add("ups", "load", walk(10.0, 40.0, 1.0, 22.0, 60.0), Special::None);
            add(
                "battery",
                "level",
                held(Data::Number(100.0), 600.0),
                Special::None,
            );
            add(
                "power_measurement",
                "power",
                walk(60.0, 180.0, 2.0, 110.0, 60.0),
                Special::None,
            );
        }
        DeviceType::DnsFilter => {
            add(
                "dns_queries",
                "queries",
                held(Data::Number(18_500.0), 300.0),
                Special::None,
            );
            add(
                "dns_queries",
                "blocked",
                held(Data::Number(2_400.0), 300.0),
                Special::None,
            );
            add(
                "dns_queries",
                "blocked_share",
                held(Data::Number(13.0), 300.0),
                Special::None,
            );
            add(
                "dns_queries",
                "response_time",
                held(Data::Number(0.012), 300.0),
                Special::None,
            );
        }
        DeviceType::SpeedTest => {
            add(
                "speed_test",
                "download",
                held(Data::Number(94_000_000.0), 3600.0),
                Special::None,
            );
            add(
                "speed_test",
                "upload",
                held(Data::Number(38_000_000.0), 3600.0),
                Special::None,
            );
            add(
                "speed_test",
                "latency",
                held(Data::Number(0.014), 3600.0),
                Special::None,
            );
            add(
                "speed_test",
                "jitter",
                held(Data::Number(0.002), 3600.0),
                Special::None,
            );
        }
        DeviceType::MediaServer => add(
            "media_library",
            "items",
            held(Data::Number(2.0), 3600.0),
            Special::None,
        ),
        DeviceType::WebValue => {
            add("web_value", "text", held(text("21.5"), 3600.0), Special::None);
            add(
                "web_value",
                "number",
                held(Data::Number(21.5), 3600.0),
                Special::None,
            );
        }
        // With someone of a household: where they are.
        DeviceType::Phone if spec.who.is_some() => {
            add("presence", "present", held(Data::Bool(true), 0.0), Special::None);
            for (v, d) in [
                ("latitude", Data::Null),
                ("longitude", Data::Null),
                ("accuracy", Data::Number(12.0)),
            ] {
                add("location", v, held(d, 0.0), Special::None);
            }
        }
        // At home for 45 minutes, then away for 15, round and round.
        DeviceType::Phone => add(
            "presence",
            "present",
            ValueSpec {
                start: Some(Data::Bool(true)),
                step: Some(StepSpec {
                    values: vec![
                        Data::Bool(true),
                        Data::Bool(true),
                        Data::Bool(true),
                        Data::Bool(false),
                    ],
                    every_s: 900.0,
                }),
                report_s: Some(0.0),
                ..Default::default()
            },
            Special::None,
        ),
        _ => {}
    }
    if spec.led && meters_itself(ty) {
        add(
            "power_measurement",
            "power",
            held(Data::Number(0.0), 0.0),
            Special::None,
        );
        let start = (5_000.0 + 45_000.0 * spread(id)).round();
        add(
            "energy_meter",
            "imported",
            held(Data::Number(start), 0.0),
            Special::None,
        );
    }
    if ty == DeviceType::RobotVacuum {
        add(
            "battery",
            "level",
            ValueSpec {
                start: Some(Data::Number(100.0)),
                report_s: Some(60.0),
                ..Default::default()
            },
            Special::Charge,
        );
        add("battery", "low", every(0.0), Special::Low);
    } else if ty.has_battery() {
        let start = (60.0 + 40.0 * spread(&format!("{id}/battery"))).round();
        add(
            "battery",
            "level",
            ValueSpec {
                drain: Some(DrainSpec { per_day: 0.05 }),
                start: Some(Data::Number(start)),
                report_s: Some(3600.0),
                ..Default::default()
            },
            Special::None,
        );
        add("battery", "low", every(0.0), Special::Low);
    }
    // A radar's people: where each is comes from its walk (radar.rs), and
    // its field of view and range are the radar's own.
    if ty == DeviceType::PresenceRadar {
        for i in 1..=crate::radar::TARGETS {
            for (value, start) in [
                ("present", Data::Bool(false)),
                ("x", Data::Null),
                ("y", Data::Null),
                ("speed", Data::Null),
                ("field", Data::Number(crate::radar::FIELD)),
                ("range", Data::Number(crate::radar::RANGE)),
            ] {
                out.push(Slot {
                    part: format!("target_{i}"),
                    capability: "target_position",
                    value,
                    default: held(start, 0.0),
                    special: Special::None,
                });
            }
        }
    }
    out
}

/// The name a device says of itself where no part carries it: one that looks
/// ahead has a part for each time, named "Now" and "In 1 hour", and the core
/// would call it by the first.
pub fn own_name(spec: &DeviceSpec) -> Option<String> {
    ahead(spec)?;
    Some(spec.label.clone().unwrap_or_else(|| spec.ty.model()))
}

/// How often a device in a household says how well it is heard, in seconds.
const SIGNAL_S: f64 = 1200.0;

/// Whether a device says how well it is heard: one on a radio network, in a
/// household.
fn tells_signal(spec: &DeviceSpec) -> bool {
    spec.led && spec.network.as_deref().is_some_and(crate::networks::is_radio_way)
}

/// Whether the device is on one of the simulated Zigbee networks.
pub fn on_zigbee(spec: &DeviceSpec) -> bool {
    spec.network.as_deref().is_some_and(crate::networks::is_zigbee)
}

/// The device's identifiers: the simulation's own, and on a Zigbee network
/// an IEEE address made from its id, the same on every start.
pub fn identifiers(spec: &DeviceSpec, id: &str) -> Vec<Identifier> {
    let mut out = vec![Identifier::new("vendor", format!("homesm.sim:{id}"))];
    if on_zigbee(spec) {
        let mut h: u32 = 2_166_136_261;
        for b in id.bytes() {
            h ^= u32::from(b);
            h = h.wrapping_mul(16_777_619);
        }
        let [a, b, c, d] = h.to_be_bytes();
        out.push(Identifier::new(
            "zigbee_ieee",
            format!("00:12:4b:00:{a:02x}:{b:02x}:{c:02x}:{d:02x}"),
        ));
    }
    out
}

pub fn versions() -> Versions {
    Versions::new().software(env!("CARGO_PKG_VERSION"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use homesm_base::catalogue::{Catalogue, ValueType};

    /// Every type is described with the catalogue's capabilities, kinds and
    /// stored units; every value it reports is a value of its part, every
    /// required value is reported, and enumerations start within their
    /// options.
    #[test]
    fn every_type_keeps_the_catalogue() {
        let cat = Catalogue::get();
        let mut kinds = std::collections::HashSet::new();
        for ty in ALL {
            let spec = DeviceSpec::new(ty, "x", "X", None);
            assert!(cat.kind(ty.kind()).is_some(), "{ty:?}");
            kinds.insert(ty.kind());
            let parts = parts(&spec);
            let slots = slots(&spec, "x");
            for part in &parts {
                assert!(!part.capabilities.is_empty());
                for pc in &part.capabilities {
                    let cap = cat.capability(&pc.capability).unwrap();
                    for v in &pc.values {
                        assert!(cap.value(v).unwrap().optional, "{ty:?} {v}");
                    }
                    for (k, l) in &pc.limits {
                        let def = cap.value(k).unwrap_or_else(|| panic!("{ty:?} limit {k}"));
                        if let (Some(o), false) = (&l.options, def.options.is_empty()) {
                            assert!(o.iter().all(|x| def.options.contains(x)), "{ty:?} {k}");
                        }
                    }
                    for def in cap.values.iter().filter(|d| !d.optional) {
                        assert!(
                            slots.iter().any(|s| s.capability == cap.id && s.value == def.id),
                            "{ty:?}: {}.{} is never reported",
                            cap.id,
                            def.id
                        );
                    }
                }
            }
            for slot in &slots {
                let part = parts.iter().find(|p| p.part == slot.part).unwrap();
                let pc = part
                    .capabilities
                    .iter()
                    .find(|c| c.capability == slot.capability)
                    .unwrap_or_else(|| panic!("{ty:?}: {} is not on {}", slot.capability, slot.part));
                let def = cat
                    .capability(slot.capability)
                    .unwrap()
                    .value(slot.value)
                    .unwrap();
                if def.optional {
                    assert!(pc.values.iter().any(|v| v == slot.value), "{ty:?} {}", slot.value);
                }
                if let Some(unit) = &def.unit {
                    assert_eq!(cat.units.stored_unit(unit), Some(unit.as_str()));
                }
                if def.kind == ValueType::Enum
                    && let Some(Data::Text(t)) = &slot.default.start
                {
                    let from_part = pc.limits.get(slot.value).and_then(|l| l.options.clone());
                    let options = from_part.unwrap_or_else(|| def.options.clone());
                    assert!(
                        options.contains(t),
                        "{ty:?}: {t} is not an option of {}",
                        slot.value
                    );
                }
            }
        }
        // A type for every kind a device can be declared as, but the kinds of
        // what the core keeps for itself: helpers, lists, the machine it runs
        // on, and each home's Energy device (`home_energy`), which only the
        // core makes, one for each home, from what it counts itself.
        for k in &cat.kinds {
            if !["helper", "list", "computer", "other", "home_energy"].contains(&k.id.as_str()) {
                assert!(kinds.contains(k.id.as_str()), "no simulated {}", k.id);
            }
        }
    }

    #[test]
    fn remotes_have_a_part_per_button() {
        let mut spec = DeviceSpec::new(DeviceType::Remote, "r", "R", None);
        let p = parts(&spec);
        assert_eq!(
            p.iter().map(|p| p.part.as_str()).collect::<Vec<_>>(),
            ["main", "button_1", "button_2"]
        );
        spec.buttons = Some(1);
        let p = parts(&spec);
        assert_eq!(p.len(), 1);
        assert!(p[0].capabilities.iter().any(|c| c.capability == "button"));
    }

    #[test]
    fn spread_is_stable() {
        assert_eq!(spread("hall"), spread("hall"));
        assert!((0.0..1.0).contains(&spread("kitchen")));
    }
}
