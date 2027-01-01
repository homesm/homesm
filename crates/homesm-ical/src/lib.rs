//! homesm-ical: calendars in iCalendar (RFC 5545). A calendar shared from
//! a service is read into its occurrences (`ical`); a calendar's values and
//! events at each moment come from them (`calendar`); and a calendar kept
//! in HomeSM is read in from a file and written out as one (`kept`); a
//! list's item that repeats finds its next day by the same rules
//! (`ical::next_day`), and a list of to-dos is written out and read in as
//! iCalendar's to-dos (`todo`). The online services module and the core use
//! it alike.

#[cfg(test)]
mod broken_tests;
pub mod calendar;
pub mod expand;
pub mod ical;
pub mod kept;
pub mod todo;
