//! A presence radar's people: two walk about the room in front of it, stand
//! for a while, leave and come back, and the radar reports where each is
//! every 200 ms while it follows anyone. The first comes within seconds of
//! the start and stays a few minutes; the second comes now and then, for a
//! shorter while. Where they walk is a room of about 4.5 by 4.5 m in front
//! of the radar, within its field of view of 120° and its range of 6 m.

use std::time::Duration;

use homesm_base::Data;
use tokio::time::Instant;

use crate::behave::{Rng, secs};
use crate::sim::SimDevice;

/// The people a radar follows at once, each a part `target_1` …
pub const TARGETS: usize = 3;
/// Its field of view and range, as an LD2450's.
pub const FIELD: f64 = 120.0;
pub const RANGE: f64 = 6.0;
/// How often it reports while it follows someone.
pub const EVERY: Duration = Duration::from_millis(200);
/// How far to each side and how far out people walk, in metres.
const HALF_WIDTH: f64 = 2.2;
const NEAR: f64 = 0.7;
const FAR: f64 = 4.3;

#[derive(Debug, Clone, Copy)]
enum Walk {
    Away {
        until: Instant,
    },
    Going {
        to: (f64, f64),
        speed: f64,
        leaving: bool,
    },
    Standing {
        until: Instant,
    },
}

#[derive(Debug, Clone)]
struct Person {
    walk: Walk,
    at: (f64, f64),
    leave_at: Instant,
    /// How long a visit lasts and how long they stay away, in seconds.
    stays: [f64; 2],
    away: [f64; 2],
}

/// The radar's people and when it last moved them.
#[derive(Debug, Clone)]
pub struct Radar {
    people: Vec<Person>,
    last: Instant,
}

/// A place to stand in the room, inside the field of view.
fn spot(rng: &mut Rng) -> (f64, f64) {
    let y = rng.range(NEAR + 0.3, FAR);
    let side = (y * 55f64.to_radians().tan()).min(HALF_WIDTH);
    (rng.range(-side, side), y)
}

/// Where someone comes in or goes out: a door at one side of the room, or
/// the far end.
fn doorway(rng: &mut Rng) -> (f64, f64) {
    match (rng.unit() * 3.0) as u32 {
        0 => (-HALF_WIDTH, rng.range(1.8, 3.6)),
        1 => (HALF_WIDTH, rng.range(1.8, 3.6)),
        _ => (rng.range(-1.2, 1.2), FAR + 0.2),
    }
}

impl Radar {
    pub fn new(now: Instant, rng: &mut Rng) -> Radar {
        let person = |first: f64, stays: [f64; 2], away: [f64; 2]| Person {
            walk: Walk::Away {
                until: now + secs(first),
            },
            at: (0.0, 0.0),
            leave_at: now,
            stays,
            away,
        };
        Radar {
            people: vec![
                person(rng.range(3.0, 8.0), [90.0, 240.0], [30.0, 90.0]),
                person(rng.range(40.0, 120.0), [30.0, 90.0], [120.0, 400.0]),
            ],
            last: now,
        }
    }

    /// When it has something to do next: in 200 ms while anyone is in the
    /// room, otherwise when the next person comes.
    pub fn next(&self) -> Instant {
        let mut next: Option<Instant> = None;
        for p in &self.people {
            let at = match p.walk {
                Walk::Away { until } => until,
                _ => self.last + EVERY,
            };
            next = Some(next.map_or(at, |n| n.min(at)));
        }
        next.unwrap_or(self.last + EVERY)
    }

    /// Nobody is there from one moment to the next: the clock was set to a
    /// time the home is empty.
    pub fn clear(&mut self, dev: &mut SimDevice, now: Instant) {
        for p in &mut self.people {
            p.walk = Walk::Away {
                until: now + Duration::from_secs(60),
            };
        }
        self.last = now;
        for v in &mut dev.values {
            match (v.capability, v.value) {
                ("target_position", "present") | ("occupancy", "occupied") => v.set(Data::Bool(false)),
                ("target_position", "x" | "y" | "speed") => v.set(Data::Null),
                _ => {}
            }
        }
    }

    /// Moves everyone on to `now` and writes where they are into the
    /// device's values; returns those that changed, the occupancy among
    /// them.
    pub fn step(&mut self, dev: &mut SimDevice, now: Instant, rng: &mut Rng) -> Vec<usize> {
        let dt = now
            .saturating_duration_since(self.last)
            .min(Duration::from_secs(1))
            .as_secs_f64();
        self.last = now;
        let mut changed = Vec::new();
        let mut anyone = false;
        // Nobody is at home: who is here goes, and nobody comes.
        if dev.near == Some(false) {
            for p in &mut self.people {
                p.keep_out(now);
            }
        }
        for (i, p) in self.people.iter_mut().enumerate() {
            let before = p.at;
            let present = p.walk(now, dt, rng);
            let part = format!("target_{}", i + 1);
            let (Some(pi), Some(xi), Some(yi), Some(si)) = (
                dev.target_idx(&part, "present"),
                dev.target_idx(&part, "x"),
                dev.target_idx(&part, "y"),
                dev.target_idx(&part, "speed"),
            ) else {
                continue;
            };
            let was = dev.values[pi].data == Data::Bool(true);
            if present {
                anyone = true;
                // Coming in is no speed: they were not seen before.
                let away = if was && dt > 0.0 {
                    (dist(p.at) - dist(before)) / dt
                } else {
                    0.0
                };
                dev.values[pi].set(Data::Bool(true));
                dev.values[xi].set_num(p.at.0);
                dev.values[yi].set_num(p.at.1);
                dev.values[si].set_num(away);
                changed.extend([pi, xi, yi, si]);
            } else if was {
                dev.values[pi].set(Data::Bool(false));
                for k in [xi, yi, si] {
                    dev.values[k].set(Data::Null);
                }
                changed.extend([pi, xi, yi, si]);
            }
        }
        if let Some(oi) = dev.idx("occupancy", "occupied")
            && dev.values[oi].data != Data::Bool(anyone)
        {
            dev.values[oi].set(Data::Bool(anyone));
            changed.push(oi);
        }
        changed
    }
}

fn dist(p: (f64, f64)) -> f64 {
    p.0.hypot(p.1)
}

impl Person {
    fn keep_out(&mut self, now: Instant) {
        match self.walk {
            Walk::Away { until } if until <= now => {
                self.walk = Walk::Away {
                    until: now + Duration::from_secs(60),
                };
            }
            Walk::Away { .. } => {}
            _ => self.leave_at = now,
        }
    }

    /// Walks on by `dt` seconds; whether the radar sees them now.
    fn walk(&mut self, now: Instant, dt: f64, rng: &mut Rng) -> bool {
        match self.walk {
            Walk::Away { until } => {
                if now < until {
                    return false;
                }
                self.at = doorway(rng);
                self.leave_at = now + secs(rng.range(self.stays[0], self.stays[1]));
                self.walk = Walk::Going {
                    to: spot(rng),
                    speed: rng.range(0.6, 1.1),
                    leaving: false,
                };
                true
            }
            Walk::Going { to, speed, leaving } => {
                let (dx, dy) = (to.0 - self.at.0, to.1 - self.at.1);
                let left = dx.hypot(dy);
                let step = speed * dt;
                if step < left {
                    self.at = (self.at.0 + dx * step / left, self.at.1 + dy * step / left);
                    return true;
                }
                self.at = to;
                if leaving {
                    self.walk = Walk::Away {
                        until: now + secs(rng.range(self.away[0], self.away[1])),
                    };
                    return false;
                }
                self.walk = Walk::Standing {
                    until: now + secs(rng.range(2.0, 8.0)),
                };
                true
            }
            Walk::Standing { until } => {
                if now >= until {
                    let leaving = now >= self.leave_at;
                    self.walk = Walk::Going {
                        to: if leaving { doorway(rng) } else { spot(rng) },
                        speed: rng.range(0.6, 1.1),
                        leaving,
                    };
                }
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn people_stay_inside_the_room_and_the_field() {
        let mut rng = Rng::new(7);
        let now = Instant::now();
        for _ in 0..500 {
            let (x, y) = spot(&mut rng);
            assert!((NEAR..=FAR).contains(&y), "{y}");
            assert!(x.abs() <= HALF_WIDTH, "{x}");
            assert!(x.atan2(y).to_degrees().abs() <= FIELD / 2.0, "{x} {y}");
            assert!(dist((x, y)) <= RANGE);
        }
        // Someone comes, walks, stands, leaves and comes back, at 1.1 m/s
        // at most while the radar sees them.
        let mut p = Radar::new(now, &mut rng).people.remove(0);
        let mut t = now + Duration::from_secs(10);
        let (mut seen, mut left, mut back) = (false, false, false);
        let mut last = p.at;
        for _ in 0..10_000 {
            t += EVERY;
            let now_seen = p.walk(t, 0.2, &mut rng);
            if seen && now_seen {
                let moved = dist((p.at.0 - last.0, p.at.1 - last.1));
                assert!(moved <= 1.1 * 0.2 + 1e-9, "{moved}");
            }
            left |= seen && !now_seen;
            back |= left && now_seen;
            seen = now_seen;
            last = p.at;
        }
        assert!(left && back, "{left} {back}");
    }
}
