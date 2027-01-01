//! The cars module end to end, the test acting as the core, against fakes
//! of the makers' APIs on this machine (plain HTTP), written from each
//! maker's published documentation and answering with the answers recorded
//! in `fixtures/`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// Each maker's test uses what it needs of the shared helpers.
#![allow(dead_code)]

mod bmw;
mod common;
mod skoda;
mod tesla;
mod volvo;
