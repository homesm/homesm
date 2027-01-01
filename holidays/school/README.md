# School holidays

The school holidays of each country, `<CC>.toml`, one `[[period]]` for each
stretch of them ([the format](../../docs/contracts/holidays.md#school-periods)).

**Licence: [ODbL-1.0](https://opendatacommons.org/licenses/odbl/1-0/)**, not
the public holidays' Apache-2.0. These files, and their compiled form in
`crates/homesm-holidays/data/school/`, contain data from the
[OpenHolidays API](https://www.openholidaysapi.org), made available under the
Open Database License (ODbL) 1.0. They are a database derived from it and are
under the same licence; any rights in their contents are those of their
makers. Nothing of them is copied into the public holidays in the folder
above.

`node tools/holidays/school.mjs` builds them; nobody edits them by hand.
When and how:
[refreshing the school holidays](../../docs/contracts/holidays.md#refreshing-the-school-holidays).
