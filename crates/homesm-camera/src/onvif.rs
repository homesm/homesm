//! ONVIF Profile S and T cameras: the device service (its clock, its
//! services, what it is, its MAC address), the media service (Media2 where
//! the camera offers it, Media otherwise) for the stream addresses, and the
//! event service: the events the camera can send, and a pull point that is
//! asked for them with a request the camera holds open until something
//! happens or a minute has passed.
//!
//! Every address a camera names is used on the host it was added with: a
//! camera behind a second network card, or one that names `0.0.0.0`, is
//! still reached.

use std::time::Duration;

use crate::soap::{self, Account, SoapError};
use crate::url::{self, Url};
use homesm_modkit::xml::{self, Item};

const DEVICE: &str = "http://www.onvif.org/ver10/device/wsdl";
const MEDIA: &str = "http://www.onvif.org/ver10/media/wsdl";
const MEDIA2: &str = "http://www.onvif.org/ver20/media/wsdl";
const EVENTS: &str = "http://www.onvif.org/ver10/events/wsdl";
const SCHEMA: &str = "http://www.onvif.org/ver10/schema";
const WSN: &str = "http://docs.oasis-open.org/wsn/b-2";

/// How long one pull waits for an event at the camera.
pub const PULL_WAIT: Duration = Duration::from_secs(60);
/// How long a pull may take in all: the wait, and the answer's way.
pub const PULL_TOTAL: Duration = Duration::from_secs(75);
/// Events read in one pull, at most.
pub const PULL_MESSAGES: usize = 32;
/// How long a subscription lasts unless renewed; it is renewed when less
/// than [`RENEW_BEFORE`] is left.
pub const SUBSCRIPTION: &str = "PT10M";
pub const RENEW_BEFORE: Duration = Duration::from_secs(180);
/// The most stream addresses kept: the main stream and a smaller one.
const STREAMS: usize = 2;
/// Profiles read from one answer.
const MAX_PROFILES: usize = 16;

/// What the camera detects, as the catalogue's `camera` names it, and its
/// doorbell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Detection {
    Motion,
    Person,
    Vehicle,
    Animal,
    /// A visitor pressed the doorbell's button.
    Doorbell,
}

impl Detection {
    /// The value of the capability `camera`; none for the doorbell, whose
    /// press is an event of its own part.
    pub fn value(self) -> Option<&'static str> {
        match self {
            Detection::Motion => Some("motion"),
            Detection::Person => Some("person"),
            Detection::Vehicle => Some("vehicle"),
            Detection::Animal => Some("animal"),
            Detection::Doorbell => None,
        }
    }
}

/// Which detection a topic is, and the data item that holds its state. A
/// topic is matched on its last two parts, without their prefixes and in
/// any case.
pub fn meaning(topic: &[&str]) -> Option<(Detection, &'static str)> {
    let n = topic.len();
    let last = topic.last()?.to_ascii_lowercase();
    let before = n
        .checked_sub(2)
        .and_then(|i| topic.get(i))
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    Some(match (before.as_str(), last.as_str()) {
        // ONVIF's own: a video source's motion alarm, the cell motion
        // detector and the motion region detector of the analytics service.
        ("videosource", "motionalarm") => (Detection::Motion, "State"),
        ("cellmotiondetector", "motion") => (Detection::Motion, "IsMotion"),
        ("motionregiondetector", "motion") => (Detection::Motion, "State"),
        // Reolink's.
        ("myruledetector", "peopledetect") => (Detection::Person, "State"),
        ("myruledetector", "vehicledetect") => (Detection::Vehicle, "State"),
        ("myruledetector", "dogcatdetect") => (Detection::Animal, "State"),
        ("myruledetector", "visitor") => (Detection::Doorbell, "State"),
        // TP-Link Tapo's.
        ("peopledetector", "people") => (Detection::Person, "IsPeople"),
        _ => return None,
    })
}

/// A topic as `tns1:RuleEngine/CellMotionDetector/Motion`, in parts without
/// prefixes.
fn topic_parts(topic: &str) -> Vec<&str> {
    topic
        .trim()
        .split('/')
        .map(|p| p.rsplit_once(':').map_or(p, |(_, n)| n))
        .filter(|p| !p.is_empty())
        .take(8)
        .collect()
}

/// One event read from a pull.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub what: Detection,
    pub state: bool,
    /// The camera's report of the state at the start of a subscription
    /// (`PropertyOperation="Initialized"`), not a change.
    pub initial: bool,
}

/// The addresses of a camera's services.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Services {
    pub media: Option<Url>,
    pub media2: Option<Url>,
    pub events: Option<Url>,
}

/// What a camera says of itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Info {
    pub manufacturer: String,
    pub model: String,
    pub firmware: String,
    pub serial: String,
    pub hardware: String,
}

/// A pull point: its address, and when it ends unless renewed (this
/// machine's clock, milliseconds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullPoint {
    pub address: Url,
    pub ends_at: i64,
}

/// A camera's ONVIF services, reached with its account.
#[derive(Debug)]
pub struct Onvif {
    pub device: Url,
    pub account: Account,
    pub services: Services,
}

fn action(ns: &str, op: &str) -> String {
    format!("{ns}/{op}")
}

impl Onvif {
    pub fn new(device: Url, user: &str, password: &str) -> Onvif {
        Onvif {
            device,
            account: Account::new(user, password),
            services: Services::default(),
        }
    }

    /// An address the camera named, on the host it was added with.
    fn here(&self, s: &str) -> Option<Url> {
        Url::parse(s).map(|u| u.on_host(&self.device.host))
    }

    async fn device_call(&self, op: &str, body: &str, auth: bool) -> Result<String, SoapError> {
        let acc = auth.then_some(&self.account);
        soap::call(
            &self.device,
            acc,
            &action(DEVICE, op),
            false,
            body,
            crate::http::TOTAL,
        )
        .await
    }

    /// Reads the camera's clock, which needs no account, and sets the
    /// account's offset from it.
    pub async fn sync_clock(&self) -> Result<(), SoapError> {
        let t = self
            .device_call(
                "GetSystemDateAndTime",
                &format!("<GetSystemDateAndTime xmlns=\"{DEVICE}\"/>"),
                false,
            )
            .await?;
        if let Some(at) = utc_time(&t) {
            self.account.set_offset(at - homesm_base::time::now_ms());
        }
        Ok(())
    }

    /// Finds the media and event services: `GetServices`, or
    /// `GetCapabilities` from a camera that has no `GetServices`.
    pub async fn find_services(&mut self) -> Result<(), SoapError> {
        let found = match self
            .device_call(
                "GetServices",
                &format!("<GetServices xmlns=\"{DEVICE}\"><IncludeCapability>false</IncludeCapability></GetServices>"),
                true,
            )
            .await
        {
            Ok(t) => services(&t),
            Err(SoapError::Refused) => return Err(SoapError::Refused),
            Err(e) if e.is_net() => return Err(e),
            Err(_) => Services::default(),
        };
        let found = if found.media.is_none() && found.media2.is_none() {
            let t = self
                .device_call(
                    "GetCapabilities",
                    &format!(
                        "<GetCapabilities xmlns=\"{DEVICE}\"><Category>All</Category></GetCapabilities>"
                    ),
                    true,
                )
                .await?;
            capabilities(&t)
        } else {
            found
        };
        self.services = Services {
            media: found.media.map(|u| u.on_host(&self.device.host)),
            media2: found.media2.map(|u| u.on_host(&self.device.host)),
            events: found.events.map(|u| u.on_host(&self.device.host)),
        };
        Ok(())
    }

    pub async fn info(&self) -> Result<Info, SoapError> {
        let t = self
            .device_call(
                "GetDeviceInformation",
                &format!("<GetDeviceInformation xmlns=\"{DEVICE}\"/>"),
                true,
            )
            .await?;
        let get = |n: &str| soap::text_in(&t, "GetDeviceInformationResponse", n).unwrap_or_default();
        Ok(Info {
            manufacturer: get("Manufacturer"),
            model: get("Model"),
            firmware: get("FirmwareVersion"),
            serial: get("SerialNumber"),
            hardware: get("HardwareId"),
        })
    }

    /// The first network interface's MAC address, if the camera tells it.
    pub async fn mac(&self) -> Option<String> {
        let t = self
            .device_call(
                "GetNetworkInterfaces",
                &format!("<GetNetworkInterfaces xmlns=\"{DEVICE}\"/>"),
                true,
            )
            .await
            .ok()?;
        soap::text_in(&t, "Info", "HwAddress").and_then(|m| crate::store::mac(&m))
    }

    /// The RTSP addresses of the first two profiles (the main stream, then
    /// a smaller one), without a login.
    pub async fn streams(&self) -> Result<Vec<String>, SoapError> {
        let (svc, ns) = match (&self.services.media2, &self.services.media) {
            (Some(m2), _) => (m2, MEDIA2),
            (None, Some(m)) => (m, MEDIA),
            (None, None) => return Ok(Vec::new()),
        };
        let t = soap::call(
            svc,
            Some(&self.account),
            &action(ns, "GetProfiles"),
            false,
            &format!("<GetProfiles xmlns=\"{ns}\"/>"),
            crate::http::TOTAL,
        )
        .await?;
        let mut out = Vec::new();
        for token in profile_tokens(&t).into_iter().take(STREAMS) {
            let body = if ns == MEDIA2 {
                format!(
                    "<GetStreamUri xmlns=\"{MEDIA2}\"><Protocol>RtspUnicast</Protocol><ProfileToken>{}</ProfileToken></GetStreamUri>",
                    xml::escape(&token)
                )
            } else {
                format!(
                    "<GetStreamUri xmlns=\"{MEDIA}\"><StreamSetup><Stream xmlns=\"{SCHEMA}\">RTP-Unicast</Stream>\
                     <Transport xmlns=\"{SCHEMA}\"><Protocol>RTSP</Protocol></Transport></StreamSetup>\
                     <ProfileToken>{}</ProfileToken></GetStreamUri>",
                    xml::escape(&token)
                )
            };
            let t = soap::call(
                svc,
                Some(&self.account),
                &action(ns, "GetStreamUri"),
                false,
                &body,
                crate::http::TOTAL,
            )
            .await?;
            if let Some(u) = soap::text_in(&t, "GetStreamUriResponse", "Uri")
                .and_then(|u| url::rtsp_without_login(&u))
                .map(|u| url::rtsp_on_host(&u, &self.device.host))
            {
                out.push(u);
            }
        }
        Ok(out)
    }

    /// The address of a still picture of the first profile (the main
    /// stream): `GetSnapshotUri` of Media2 where the camera offers it,
    /// otherwise of Media, on the host the camera was added with.
    pub async fn snapshot_uri(&self) -> Result<Url, SoapError> {
        let (svc, ns) = match (&self.services.media2, &self.services.media) {
            (Some(m2), _) => (m2, MEDIA2),
            (None, Some(m)) => (m, MEDIA),
            (None, None) => return Err(SoapError::Bad("the camera has no media service".into())),
        };
        let t = soap::call(
            svc,
            Some(&self.account),
            &action(ns, "GetProfiles"),
            false,
            &format!("<GetProfiles xmlns=\"{ns}\"/>"),
            crate::http::TOTAL,
        )
        .await?;
        let token = profile_tokens(&t)
            .into_iter()
            .next()
            .ok_or_else(|| SoapError::Bad("the camera has no media profile".into()))?;
        let body = format!(
            "<GetSnapshotUri xmlns=\"{ns}\"><ProfileToken>{}</ProfileToken></GetSnapshotUri>",
            xml::escape(&token)
        );
        let t = soap::call(
            svc,
            Some(&self.account),
            &action(ns, "GetSnapshotUri"),
            false,
            &body,
            crate::http::TOTAL,
        )
        .await?;
        soap::text_in(&t, "GetSnapshotUriResponse", "Uri")
            .and_then(|u| self.here(&u))
            .ok_or_else(|| SoapError::Bad("the camera named no address for its pictures".into()))
    }

    /// A still picture from its address: the JPEG, with HTTP digest
    /// authentication where the camera asks for it. A camera that asks for
    /// its password in the clear (HTTP Basic) gets none.
    pub async fn snapshot(&self, uri: &Url) -> Result<bytes::Bytes, SoapError> {
        let call = crate::http::Call {
            method: "GET",
            url: uri,
            expect: None,
            headers: Vec::new(),
            body: bytes::Bytes::new(),
            limit: homesm_modkit::pictures::MAX_PICTURE,
            total: crate::http::TOTAL,
        };
        let a = crate::http::with_login(&call, &self.account.login)
            .await
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::InvalidData {
                    SoapError::Bad(format!(
                        "the picture is larger than {} MiB",
                        homesm_modkit::pictures::MAX_PICTURE >> 20
                    ))
                } else {
                    SoapError::Net(e)
                }
            })?;
        match a.status {
            200 if homesm_modkit::pictures::is_jpeg(&a.body) => Ok(a.body),
            200 => Err(SoapError::Bad("the camera answered no JPEG picture".into())),
            401 if a.asks_basic() => {
                Err(SoapError::Bad(
                    "the camera asks for its password in the clear (HTTP Basic) for its pictures, which is not sent"
                        .into(),
                ))
            }
            401 => Err(SoapError::Refused),
            s => Err(SoapError::Bad(format!("the camera's picture: HTTP {s}"))),
        }
    }

    /// The detections among the events the camera says it can send.
    pub async fn detections(&self) -> Result<Vec<Detection>, SoapError> {
        let Some(ev) = &self.services.events else {
            return Ok(Vec::new());
        };
        let t = soap::call(
            ev,
            Some(&self.account),
            &format!("{EVENTS}/EventPortType/GetEventPropertiesRequest"),
            false,
            &format!("<GetEventProperties xmlns=\"{EVENTS}\"/>"),
            crate::http::TOTAL,
        )
        .await?;
        Ok(topic_set(&t))
    }

    pub async fn subscribe(&self) -> Result<PullPoint, SoapError> {
        let ev = self
            .services
            .events
            .as_ref()
            .ok_or_else(|| SoapError::Bad("the camera has no event service".into()))?;
        let t = soap::call(
            ev,
            Some(&self.account),
            &format!("{EVENTS}/EventPortType/CreatePullPointSubscriptionRequest"),
            false,
            &format!(
                "<CreatePullPointSubscription xmlns=\"{EVENTS}\"><InitialTerminationTime>{SUBSCRIPTION}</InitialTerminationTime></CreatePullPointSubscription>"
            ),
            crate::http::TOTAL,
        )
        .await?;
        let address = soap::text_in(&t, "SubscriptionReference", "Address")
            .and_then(|a| self.here(&a))
            .ok_or_else(|| SoapError::Bad("the camera gave no address for its pull point".into()))?;
        Ok(PullPoint {
            address,
            ends_at: ends_at(&t),
        })
    }

    /// Waits at the camera for events, at most [`PULL_WAIT`]. The answer
    /// also says when the subscription ends.
    pub async fn pull(&self, p: &mut PullPoint) -> Result<Vec<Notice>, SoapError> {
        let secs = PULL_WAIT.as_secs();
        let t = soap::call(
            &p.address,
            Some(&self.account),
            &format!("{EVENTS}/PullPointSubscription/PullMessagesRequest"),
            true,
            &format!(
                "<PullMessages xmlns=\"{EVENTS}\"><Timeout>PT{secs}S</Timeout><MessageLimit>{PULL_MESSAGES}</MessageLimit></PullMessages>"
            ),
            PULL_TOTAL,
        )
        .await?;
        if has_times(&t) {
            p.ends_at = ends_at(&t);
        }
        Ok(notices(&t))
    }

    pub async fn renew(&self, p: &mut PullPoint) -> Result<(), SoapError> {
        let t = soap::call(
            &p.address,
            Some(&self.account),
            "http://docs.oasis-open.org/wsn/bw-2/SubscriptionManager/RenewRequest",
            true,
            &format!("<Renew xmlns=\"{WSN}\"><TerminationTime>{SUBSCRIPTION}</TerminationTime></Renew>"),
            crate::http::TOTAL,
        )
        .await?;
        p.ends_at = if has_times(&t) {
            ends_at(&t)
        } else {
            homesm_base::time::now_ms() + 600_000
        };
        Ok(())
    }

    pub async fn unsubscribe(&self, p: &PullPoint) {
        let r = soap::call(
            &p.address,
            Some(&self.account),
            "http://docs.oasis-open.org/wsn/bw-2/SubscriptionManager/UnsubscribeRequest",
            true,
            &format!("<Unsubscribe xmlns=\"{WSN}\"/>"),
            Duration::from_secs(3),
        )
        .await;
        if let Err(e) = r {
            tracing::debug!("unsubscribing from {}: {e}", self.device.host);
        }
    }
}

/// The UTC time in a `GetSystemDateAndTime` answer, in milliseconds.
pub fn utc_time(body: &str) -> Option<i64> {
    let mut n: [Option<i64>; 6] = [None; 6];
    let mut inside = false;
    let _ = xml::walk(body, |path, item| {
        match item {
            Item::Open(_) if path.last().is_some_and(|p| p == "UTCDateTime") => inside = true,
            Item::Close if path.last().is_some_and(|p| p == "UTCDateTime") => inside = false,
            Item::Text(t) if inside => {
                let i = match path.last().map(String::as_str) {
                    Some("Year") => 0,
                    Some("Month") => 1,
                    Some("Day") => 2,
                    Some("Hour") => 3,
                    Some("Minute") => 4,
                    Some("Second") => 5,
                    _ => return true,
                };
                n[i] = t.trim().parse().ok();
            }
            _ => {}
        }
        true
    });
    let [Some(y), Some(mo), Some(d), Some(h), Some(mi), Some(s)] = n else {
        return None;
    };
    if !(1970..=9999).contains(&y)
        || !(1..=12).contains(&mo)
        || !(1..=31).contains(&d)
        || !(0..=23).contains(&h)
        || !(0..=59).contains(&mi)
        || !(0..=60).contains(&s)
    {
        return None;
    }
    let days = homesm_base::time::days_from_civil(y, mo as u32, d as u32);
    Some(((days * 24 + h) * 60 + mi) * 60_000 + s * 1000)
}

/// The services in a `GetServices` answer, by namespace.
pub fn services(body: &str) -> Services {
    let mut out = Services::default();
    let mut ns = String::new();
    let mut addr = String::new();
    let _ = xml::walk(body, |path, item| {
        match item {
            Item::Open(_) if path.last().is_some_and(|p| p == "Service") => {
                ns.clear();
                addr.clear();
            }
            Item::Text(t) if path.len() >= 2 && path[path.len() - 2] == "Service" => {
                match path[path.len() - 1].as_str() {
                    "Namespace" => ns = t.trim().to_owned(),
                    "XAddr" => addr = t.trim().to_owned(),
                    _ => {}
                }
            }
            Item::Close if path.last().is_some_and(|p| p == "Service") => {
                let u = Url::parse(&addr);
                match ns.as_str() {
                    MEDIA => out.media = out.media.take().or(u),
                    MEDIA2 => out.media2 = out.media2.take().or(u),
                    EVENTS => out.events = out.events.take().or(u),
                    _ => {}
                }
            }
            _ => {}
        }
        true
    });
    out
}

/// The media and event services in a `GetCapabilities` answer.
pub fn capabilities(body: &str) -> Services {
    let mut out = Services::default();
    let _ = xml::walk(body, |path, item| {
        if let Item::Text(t) = item
            && path.last().is_some_and(|p| p == "XAddr")
            && path.len() >= 2
        {
            match path[path.len() - 2].as_str() {
                "Media" => out.media = out.media.take().or_else(|| Url::parse(t)),
                "Events" => out.events = out.events.take().or_else(|| Url::parse(t)),
                _ => {}
            }
        }
        true
    });
    out
}

/// The tokens of the profiles in a `GetProfiles` answer, in order.
pub fn profile_tokens(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let _ = xml::walk(body, |path, item| {
        if let Item::Open(e) = item
            && path.last().is_some_and(|p| p == "Profiles")
            && let Some(t) = xml::attr(e, "token")
            && out.len() < MAX_PROFILES
        {
            out.push(xml::cut(&t, 64));
        }
        true
    });
    out
}

/// The detections a camera's topic set (`GetEventProperties`) holds.
pub fn topic_set(body: &str) -> Vec<Detection> {
    let mut out: Vec<Detection> = Vec::new();
    let _ = xml::walk(body, |path, item| {
        if let Item::Open(_) = item
            && let Some(i) = path.iter().position(|p| p == "TopicSet")
        {
            let parts: Vec<&str> = path[i + 1..].iter().map(String::as_str).collect();
            if let Some((d, _)) = meaning(&parts)
                && !out.contains(&d)
            {
                out.push(d);
            }
        }
        true
    });
    out.sort();
    out
}

/// Whether an answer says when its subscription ends.
fn has_times(body: &str) -> bool {
    soap::text_in(body, "Envelope", "TerminationTime").is_some()
}

/// When a subscription ends, on this machine's clock: the camera's
/// `TerminationTime` less its `CurrentTime`, so that the two clocks need
/// not agree. Ten minutes when the camera does not say.
pub fn ends_at(body: &str) -> i64 {
    let now = homesm_base::time::now_ms();
    let get = |n: &str| soap::text_in(body, "Envelope", n).and_then(|t| homesm_base::time::parse_rfc3339(&t));
    match (get("CurrentTime"), get("TerminationTime")) {
        (Some(c), Some(t)) if t > c => now + (t - c).min(3_600_000),
        _ => now + 600_000,
    }
}

/// The detections in a `PullMessages` answer (or a notification), in order.
/// Events of other topics are left out.
pub fn notices(body: &str) -> Vec<Notice> {
    let mut out = Vec::new();
    let mut topic = String::new();
    let mut initial = false;
    let mut items: Vec<(String, String)> = Vec::new();
    let _ = xml::walk(body, |path, item| {
        let last = path.last().map(String::as_str);
        let parent = path.len().checked_sub(2).map(|i| path[i].as_str());
        match item {
            Item::Open(_) if last == Some("NotificationMessage") => {
                topic.clear();
                initial = false;
                items.clear();
            }
            Item::Open(e) if last == Some("Message") && parent == Some("Message") => {
                initial = xml::attr(e, "PropertyOperation").is_some_and(|p| p == "Initialized");
            }
            Item::Open(e) if last == Some("SimpleItem") && parent == Some("Data") && items.len() < 8 => {
                if let (Some(n), Some(v)) = (xml::attr(e, "Name"), xml::attr(e, "Value")) {
                    items.push((xml::cut(&n, 64), xml::cut(&v, 64)));
                }
            }
            Item::Text(t) if last == Some("Topic") && topic.is_empty() => topic = xml::cut(t, 256),
            Item::Close if last == Some("NotificationMessage") => {
                if out.len() < PULL_MESSAGES
                    && let Some((what, name)) = meaning(&topic_parts(&topic))
                {
                    let named = items.iter().find(|(n, _)| n.eq_ignore_ascii_case(name));
                    let any = || items.iter().find(|(_, v)| boolean(v).is_some());
                    if let Some(state) = named.or_else(any).and_then(|(_, v)| boolean(v)) {
                        out.push(Notice { what, state, initial });
                    }
                }
            }
            _ => {}
        }
        true
    });
    out
}

fn boolean(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topics_mean_detections() {
        let m = |t: &str| meaning(&topic_parts(t));
        assert_eq!(
            m("tns1:RuleEngine/CellMotionDetector/Motion"),
            Some((Detection::Motion, "IsMotion"))
        );
        assert_eq!(
            m("tns1:VideoSource/MotionAlarm"),
            Some((Detection::Motion, "State"))
        );
        assert_eq!(
            m("tns1:RuleEngine/MyRuleDetector/PeopleDetect"),
            Some((Detection::Person, "State"))
        );
        assert_eq!(
            m("tns1:RuleEngine/MyRuleDetector/DogCatDetect"),
            Some((Detection::Animal, "State"))
        );
        assert_eq!(
            m("tns1:RuleEngine/MyRuleDetector/Visitor"),
            Some((Detection::Doorbell, "State"))
        );
        assert_eq!(
            m("tns1:RuleEngine/PeopleDetector/People"),
            Some((Detection::Person, "IsPeople"))
        );
        assert_eq!(
            m("tns1:RuleEngine/tnsx:CELLMOTIONDETECTOR/tnsx:Motion").map(|x| x.0),
            Some(Detection::Motion)
        );
        assert_eq!(m("tns1:Device/Trigger/DigitalInput"), None);
        assert_eq!(m(""), None);
    }

    #[test]
    fn the_clock_is_read() {
        let t = r#"<s:Envelope xmlns:s="x" xmlns:tt="y"><s:Body><tds:GetSystemDateAndTimeResponse xmlns:tds="z"><tds:SystemDateAndTime>
            <tt:DateTimeType>NTP</tt:DateTimeType><tt:LocalDateTime><tt:Time><tt:Hour>1</tt:Hour><tt:Minute>0</tt:Minute><tt:Second>0</tt:Second></tt:Time>
            <tt:Date><tt:Year>2026</tt:Year><tt:Month>1</tt:Month><tt:Day>1</tt:Day></tt:Date></tt:LocalDateTime>
            <tt:UTCDateTime><tt:Time><tt:Hour>21</tt:Hour><tt:Minute>30</tt:Minute><tt:Second>5</tt:Second></tt:Time>
            <tt:Date><tt:Year>2026</tt:Year><tt:Month>11</tt:Month><tt:Day>7</tt:Day></tt:Date></tt:UTCDateTime>
            </tds:SystemDateAndTime></tds:GetSystemDateAndTimeResponse></s:Body></s:Envelope>"#;
        assert_eq!(
            utc_time(t),
            homesm_base::time::parse_rfc3339("2026-11-07T21:30:05Z")
        );
        assert_eq!(utc_time("<a/>"), None);
    }

    #[test]
    fn services_and_capabilities() {
        let s = r#"<s:Envelope xmlns:s="x"><s:Body><tds:GetServicesResponse xmlns:tds="d">
            <tds:Service><tds:Namespace>http://www.onvif.org/ver10/device/wsdl</tds:Namespace><tds:XAddr>http://10.0.0.5/onvif/device_service</tds:XAddr></tds:Service>
            <tds:Service><tds:Namespace>http://www.onvif.org/ver10/media/wsdl</tds:Namespace><tds:XAddr>http://10.0.0.5/onvif/Media</tds:XAddr></tds:Service>
            <tds:Service><tds:Namespace>http://www.onvif.org/ver20/media/wsdl</tds:Namespace><tds:XAddr>http://10.0.0.5/onvif/Media2</tds:XAddr></tds:Service>
            <tds:Service><tds:Namespace>http://www.onvif.org/ver10/events/wsdl</tds:Namespace><tds:XAddr>http://10.0.0.5:8080/onvif/Events</tds:XAddr></tds:Service>
            </tds:GetServicesResponse></s:Body></s:Envelope>"#;
        let v = services(s);
        assert_eq!(v.media.unwrap().path, "/onvif/Media");
        assert_eq!(v.media2.unwrap().path, "/onvif/Media2");
        assert_eq!(v.events.unwrap().port, 8080);
        let c = r#"<s:Envelope xmlns:s="x"><s:Body><tds:GetCapabilitiesResponse xmlns:tds="d" xmlns:tt="t"><tds:Capabilities>
            <tt:Device><tt:XAddr>http://10.0.0.5/onvif/device_service</tt:XAddr></tt:Device>
            <tt:Events><tt:XAddr>http://10.0.0.5/onvif/Events</tt:XAddr><tt:WSPullPointSupport>true</tt:WSPullPointSupport></tt:Events>
            <tt:Media><tt:XAddr>http://10.0.0.5/onvif/Media</tt:XAddr></tt:Media></tds:Capabilities></tds:GetCapabilitiesResponse></s:Body></s:Envelope>"#;
        let v = capabilities(c);
        assert_eq!(v.media.unwrap().path, "/onvif/Media");
        assert_eq!(v.events.unwrap().path, "/onvif/Events");
        assert!(v.media2.is_none());
    }

    #[test]
    fn profiles_and_topic_sets() {
        let p = r#"<s:Envelope xmlns:s="x"><s:Body><trt:GetProfilesResponse xmlns:trt="m" xmlns:tt="t">
            <trt:Profiles token="Profile_1" fixed="true"><tt:Name>mainStream</tt:Name></trt:Profiles>
            <trt:Profiles token="Profile_2"><tt:Name>subStream</tt:Name></trt:Profiles></trt:GetProfilesResponse></s:Body></s:Envelope>"#;
        assert_eq!(profile_tokens(p), ["Profile_1", "Profile_2"]);
        let ts = r#"<s:Envelope xmlns:s="x"><s:Body><tev:GetEventPropertiesResponse xmlns:tev="e" xmlns:wstop="w" xmlns:tns1="o">
            <wstop:TopicSet><tns1:VideoSource><MotionAlarm wstop:topic="true"><tt:MessageDescription IsProperty="true"/></MotionAlarm></tns1:VideoSource>
            <tns1:RuleEngine><CellMotionDetector><Motion wstop:topic="true"/></CellMotionDetector>
            <MyRuleDetector><PeopleDetect wstop:topic="true"/><VehicleDetect wstop:topic="true"/><Visitor wstop:topic="true"/></MyRuleDetector></tns1:RuleEngine>
            <tns1:Device><Trigger><DigitalInput wstop:topic="true"/></Trigger></tns1:Device></wstop:TopicSet>
            </tev:GetEventPropertiesResponse></s:Body></s:Envelope>"#;
        assert_eq!(
            topic_set(ts),
            [
                Detection::Motion,
                Detection::Person,
                Detection::Vehicle,
                Detection::Doorbell
            ]
        );
    }

    #[test]
    fn notices_are_read() {
        let t = r#"<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:tev="e" xmlns:wsnt="http://docs.oasis-open.org/wsn/b-2" xmlns:tt="http://www.onvif.org/ver10/schema" xmlns:tns1="http://www.onvif.org/ver10/topics">
          <env:Body><tev:PullMessagesResponse><tev:CurrentTime>2026-11-07T21:30:00Z</tev:CurrentTime><tev:TerminationTime>2026-11-07T21:40:00Z</tev:TerminationTime>
          <wsnt:NotificationMessage><wsnt:Topic Dialect="http://www.onvif.org/ver10/tev/topicExpression/ConcreteSet">tns1:RuleEngine/CellMotionDetector/Motion</wsnt:Topic>
            <wsnt:Message><tt:Message UtcTime="2026-11-07T21:29:59Z" PropertyOperation="Initialized"><tt:Source><tt:SimpleItem Name="VideoSourceConfigurationToken" Value="VideoSourceToken"/><tt:SimpleItem Name="Rule" Value="MyMotionDetectorRule"/></tt:Source>
            <tt:Data><tt:SimpleItem Name="IsMotion" Value="false"/></tt:Data></tt:Message></wsnt:Message></wsnt:NotificationMessage>
          <wsnt:NotificationMessage><wsnt:Topic>tns1:RuleEngine/MyRuleDetector/PeopleDetect</wsnt:Topic>
            <wsnt:Message><tt:Message UtcTime="2026-11-07T21:30:00Z" PropertyOperation="Changed"><tt:Source><tt:SimpleItem Name="Source" Value="000"/></tt:Source>
            <tt:Data><tt:SimpleItem Name="State" Value="true"/></tt:Data></tt:Message></wsnt:Message></wsnt:NotificationMessage>
          <wsnt:NotificationMessage><wsnt:Topic>tns1:Device/Trigger/DigitalInput</wsnt:Topic>
            <wsnt:Message><tt:Message PropertyOperation="Changed"><tt:Data><tt:SimpleItem Name="LogicalState" Value="true"/></tt:Data></tt:Message></wsnt:Message></wsnt:NotificationMessage>
          <wsnt:NotificationMessage><wsnt:Topic>tns1:VideoSource/MotionAlarm</wsnt:Topic>
            <wsnt:Message><tt:Message PropertyOperation="Changed"><tt:Data><tt:SimpleItem Name="Other" Value="TRUE"/></tt:Data></tt:Message></wsnt:Message></wsnt:NotificationMessage>
          </tev:PullMessagesResponse></env:Body></env:Envelope>"#;
        assert_eq!(
            notices(t),
            [
                Notice {
                    what: Detection::Motion,
                    state: false,
                    initial: true
                },
                Notice {
                    what: Detection::Person,
                    state: true,
                    initial: false
                },
                Notice {
                    what: Detection::Motion,
                    state: true,
                    initial: false
                },
            ]
        );
        let now = homesm_base::time::now_ms();
        let end = ends_at(t);
        assert!((end - now - 600_000).abs() < 2_000);
        assert!(has_times(t));
        assert!(notices("<x/>").is_empty());
    }
}
