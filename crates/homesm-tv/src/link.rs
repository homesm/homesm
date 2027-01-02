//! What a TV's task asks of a family's connection, and what the connection
//! reports back, the same for every family.

use crate::store::{App, Input};

/// Something to send to a TV.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// A key of the catalogue (`up`, `ok`, `digit_1`).
    Key(String),
    PowerOff,
    /// For a TV that is connected but off (in standby).
    PowerOn,
    /// LG: the volume in percent.
    SetVolume(f64),
    /// Android: this many presses of volume up (above 0) or down.
    VolumeSteps(i32),
    /// LG: mute set; Android: the mute key, sent only when it changes it.
    Mute(bool),
    Launch(App),
    Input(Input),
    Play,
    Pause,
    Stop,
}

/// What a TV said about itself.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Info {
    pub maker: Option<String>,
    pub model: Option<String>,
    pub software: Option<String>,
    pub macs: Vec<String>,
}

/// Something a TV reported.
#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    /// On (also with its screen off) or in standby.
    Power(bool),
    /// In percent.
    Volume(f64),
    /// Android: how many steps its volume has.
    VolumeSteps(u32),
    Muted(bool),
    /// The id of the app in front, none at the home screen or in standby.
    App(Option<String>),
    Apps(Vec<App>),
    Inputs(Vec<Input>),
    /// `playing`, `paused` or `stopped`.
    Media(&'static str),
    Info(Info),
    /// The TV's answer to the request with this number.
    Done(u64, Result<(), String>),
}
