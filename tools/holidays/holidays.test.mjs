// The countries' holidays: the rule grammar, the check of a file, the engine,
// the folders, and the countries left out. That every file passes and is what
// the crate holds is compile.mjs --check's.

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { LEFT_OUT, compileHolidays, parseRule, readAll, repoRoot, schoolLines, vectorOf } from './holidays.mjs';
import { dayOf, daysIn, easterDay, isoOf, orthodoxEasterDay } from './engine.mjs';

const HEAD = 'format = 1\ncountry = "XX"\nupdated = 2026-11-24\nlanguages = ["en"]\nsource = "https://example.org/law"\n';
const compile = (body, options = {}) => compileHolidays(Buffer.from(HEAD + body), { country: 'XX', path: 'holidays/XX.toml', ...options });
const iso = (doc, area, y) => daysIn(doc, area, y).filter((d) => !d.work).map((d) => `${isoOf(d.date)} ${d.id}${d.off ? '' : ' worked'}`);

test('every kind of rule, compiled', () => {
  const cases = {
    '12-25': { rule: { date: [12, 25] } },
    easter: { rule: { easter: 0 } },
    'easter -2': { rule: { easter: -2 } },
    'orthodox +49': { rule: { orthodox: 49 } },
    '3rd mon in jan': { rule: { nth: [1, 1, 3] } },
    'last mon in may': { rule: { nth: [5, 1, -1] } },
    'sat >= 10-31': { rule: { on_or_after: [10, 31, 6] } },
    'mon <= 05-24': { rule: { on_or_before: [5, 24, 1] } },
    'thanksgiving +1': { rule: { after: 'thanksgiving', days: 1 } },
    table: { rule: { table: true } },
    '04-27; if sun then -1': { rule: { date: [4, 27] }, moves: [{ if: { weekdays: [0] }, then: { days: -1 } }] },
    '3rd mon in apr; if in easter -6..0 then -7; if easter +1 then +7': {
      rule: { nth: [4, 1, 3] },
      moves: [
        { if: { easter: [-6, 0] }, then: { days: -7 } },
        { if: { easter: [1, 1] }, then: { days: 7 } },
      ],
    },
    '01-01; if sat,sun then next mon': { rule: { date: [1, 1] }, moves: [{ if: { weekdays: [6, 0] }, then: { next: 1 } }] },
    '1st mon in feb; if 02-04 then -3': { rule: { nth: [2, 1, 1] }, moves: [{ if: { date: [2, 4] }, then: { days: -3 } }] },
    '05-05; every 5 years since 1945': { rule: { date: [5, 5] }, every: [5, 1945] },
    '12-26; if tue,sat then none': { rule: { date: [12, 26] }, moves: [{ if: { weekdays: [2, 6] }, then: { none: true } }] },
  };
  for (const [text, want] of Object.entries(cases)) {
    const got = parseRule(text);
    assert.deepEqual({ rule: got.rule, ...(got.moves.length ? { moves: got.moves } : {}), ...(got.every ? { every: got.every } : {}) }, want, text);
  }
  for (const bad of ['', '13-01', '02-30', 'easter+2', 'fourth mon in may', '6th mon in may', 'mon >= 13-01', 'Easter', '01-01; if moon then +1', '01-01; if sun then later', 'table; if sun then +1', '01-01; every 1 years since 2000', '01-01; if in easter 2..1 then +1']) {
    assert.throws(() => parseRule(bad), undefined, bad);
  }
});

test('Easter both ways', () => {
  const d = (s) => dayOf(s);
  assert.equal(easterDay(2026), d('2026-04-05'));
  assert.equal(easterDay(2027), d('2027-03-28'));
  assert.equal(easterDay(2030), d('2030-04-21'));
  assert.equal(orthodoxEasterDay(2026), d('2026-04-12'));
  assert.equal(orthodoxEasterDay(2027), d('2027-05-02'));
  assert.equal(orthodoxEasterDay(2024), d('2024-05-05'));
});

test('a file is checked whole, every problem with its code', () => {
  const problems = (body) => compile(body).problems.join('\n');
  assert.match(problems('[[day]]\nid = "x"\nrule = "13-40"\nkind = "public"\nname = { en = "X" }\n'), /\[holidays_rule\].*13-40 is no date/);
  assert.match(problems('[[day]]\nid = "x"\nrule = "y +1"\nkind = "public"\nname = { en = "X" }\n'), /\[holidays_reference\].*names y, which is no day/);
  assert.match(problems('[[day]]\nid = "a"\nrule = "b +1"\nkind = "public"\nname = { en = "A" }\n[[day]]\nid = "b"\nrule = "a +1"\nkind = "public"\nname = { en = "B" }\n'), /days in a circle/);
  assert.match(problems('[[day]]\nid = "x"\nrule = "01-01"\nkind = "holiday"\nname = { en = "X" }\n'), /kind is one of public/);
  assert.match(problems('[[day]]\nid = "x"\nrule = "01-01"\nkind = "public"\nname = { de = "X" }\n'), /\[holidays_name\].*no English name/);
  assert.match(problems('[[day]]\nid = "x"\nrule = "01-01"\nkind = "public"\nname = { en = "X" }\nareas = ["XX-ZZ"]\n'), /XX-ZZ is no area of this file/);
  assert.match(problems('[[day]]\nid = "x"\nrule = "01-01"\nkind = "public"\nname = { en = "X" }\ncolour = "red"\n'), /\[holidays_schema\].*colour is not one of/);
  assert.match(problems('[[area]]\nid = "XX-AB:12"\n'), /stands below XX-AB, which is not declared/);
  assert.match(problems('[[area]]\nid = "YY-AB"\n'), /\[holidays_area\]/);
  assert.match(problems('[[day]]\nid = "x"\nrule = "table"\nkind = "public"\nname = { en = "X" }\n'), /a table lists its dates/);
  assert.match(problems('[[day]]\nid = "x"\nrule = "01-01"\nkind = "public"\nname = { en = "X" }\nsince = "2020-01-01"\n'), /since is a TOML date/);
  assert.match(compile('licence = "CC-BY-SA-4.0"\n').problems.join(), /\[holidays_licence\]/);
  assert.match(compileHolidays(Buffer.from(HEAD), { country: 'YY', path: 'p' }).problems.join(), /\[holidays_country\]/);
  assert.match(compileHolidays(Buffer.from('format = 1\n[x'), { country: 'XX', path: 'p' }).problems.join(), /\[holidays_toml\]/);
  // A day with no source of its own and a file with none.
  const noSource = compileHolidays(Buffer.from('format = 1\ncountry = "XX"\nupdated = 2026-11-24\nlanguages = ["en"]\n[[day]]\nid = "x"\nrule = "01-01"\nkind = "public"\nname = { en = "X" }\n'), { country: 'XX', path: 'p' });
  assert.match(noSource.problems.join(), /\[holidays_source\]/);
  // A vector the rules do not give.
  assert.match(problems('[[day]]\nid = "x"\nrule = "01-01"\nkind = "public"\nname = { en = "X" }\n[[test]]\narea = "XX"\nyear = 2026\noff = ["01-01", "01-02"]\nsource = "https://example.org/list"\n'), /\[holidays_vector\].*none on 2026-01-02/);
});

test('the engine: moves, weekends, references, every N years, validity by date', () => {
  const { doc, problems } = compile(`
observed = "sat_fri_sun_mon"
observed_name = { en = "{name} (observed)" }
[[area]]
id = "XX-AB"
[[area]]
id = "XX-AB:offices"
group = true
days_off = ["government"]
[[day]]
id = "independence"
rule = "07-04"
kind = "public"
name = { en = "Independence Day" }
[[day]]
id = "thanksgiving"
rule = "4th thu in nov"
kind = "public"
name = { en = "Thanksgiving" }
[[day]]
id = "friday_after"
rule = "thanksgiving +1"
kind = "government"
areas = ["XX-AB:offices"]
name = { en = "Friday after Thanksgiving" }
[[day]]
id = "liberation"
rule = "05-05; every 5 years since 1945"
kind = "public"
name = { en = "Liberation Day" }
[[day]]
id = "old_day"
rule = "07-28"
kind = "public"
name = { en = "Old" }
until = 2023-07-29
[[day]]
id = "new_day"
rule = "07-15"
kind = "public"
name = { en = "New" }
since = 2023-07-30
[[day]]
id = "fair"
rule = "3rd mon in apr; if in easter -6..0 then -7; if easter +1 then +7"
dates = { 2031 = "04-28", 2032 = false }
estimated = [2031]
kind = "local"
part = { from = "12:00" }
areas = ["XX-AB"]
name = { en = "Fair" }
`);
  assert.deepEqual(problems, []);
  // 4 July 2026 is a Saturday: the Friday before, as a day of its own.
  const y2026 = daysIn(doc, 'XX', 2026);
  assert.ok(y2026.some((d) => d.id === 'independence.observed' && isoOf(d.date) === '2026-07-03' && d.name.en === 'Independence Day (observed)' && isoOf(d.observed_from) === '2026-07-04'));
  // A group's own default kinds: the offices count their government day,
  // not the public ones; the place counts its public ones.
  const offices = daysIn(doc, 'XX-AB:offices', 2026);
  assert.ok(offices.some((d) => d.id === 'friday_after' && isoOf(d.date) === '2026-11-27' && d.off));
  assert.ok(offices.some((d) => d.id === 'thanksgiving' && !d.off));
  assert.ok(!daysIn(doc, 'XX-AB', 2026).some((d) => d.id === 'friday_after'));
  // A setting of kinds of one's own wins over the area's defaults.
  assert.ok(daysIn(doc, 'XX-AB:offices', 2026, { kinds: ['public', 'government'] }).find((d) => d.id === 'thanksgiving').off);
  // Every five years.
  assert.ok(daysIn(doc, 'XX', 2025).some((d) => d.id === 'liberation'));
  assert.ok(!daysIn(doc, 'XX', 2026).some((d) => d.id === 'liberation'));
  // Valid from and until a day, not a year: 2023 has the old one only.
  assert.deepEqual(iso(doc, 'XX', 2023).filter((s) => / (old|new)_day/.test(s)), ['2023-07-28 old_day']);
  assert.deepEqual(iso(doc, 'XX', 2024).filter((s) => / (old|new)_day/.test(s)), ['2024-07-15 new_day']);
  // The Holy Week rule, an explicit date, a year without one, a half day.
  const fair = (y) => daysIn(doc, 'XX-AB', y).find((d) => d.id === 'fair');
  assert.equal(isoOf(fair(2030).date), '2030-04-08');
  assert.equal(isoOf(fair(2019).date), '2019-04-08');
  assert.equal(isoOf(fair(2026).date), '2026-04-20');
  assert.equal(isoOf(fair(2031).date), '2031-04-28');
  assert.equal(fair(2031).estimated, true);
  assert.equal(fair(2032), undefined);
  assert.deepEqual(fair(2026).part, { from: '12:00' });
  assert.deepEqual(vectorOf(doc, 'XX-AB', 2026).half, ['2026-04-20']);
});

test('the next workday, transfers and a suspended period', () => {
  const { doc, problems } = compile(`
observed = [{ policy = "next_workday", until = 2021-12-31 }]
observed_name = { en = "{name} (substitute day)" }
transfer_name = { en = "Day off moved" }
[[day]]
id = "christmas"
rule = "12-25"
kind = "public"
name = { en = "Christmas Day" }
[[day]]
id = "boxing"
rule = "12-26"
kind = "public"
name = { en = "Boxing Day" }
[[day]]
id = "easter"
rule = "easter"
kind = "public"
name = { en = "Easter" }
observed = "none"
[[transfer]]
off = 2021-01-08
work = 2021-01-16
[[suspended]]
from = 2022-03-24
source = "https://example.org/martial-law"
`);
  assert.deepEqual(problems, []);
  // 2021: Christmas on a Saturday, Boxing Day on a Sunday: Monday and Tuesday.
  const y2021 = daysIn(doc, 'XX', 2021);
  assert.deepEqual(y2021.filter((d) => d.id.endsWith('.observed')).map((d) => isoOf(d.date)), ['2021-12-27', '2021-12-28']);
  // Easter is a Sunday and never moves.
  assert.ok(!y2021.some((d) => d.id === 'easter.observed'));
  assert.ok(y2021.some((d) => d.id === 'transfer_20210108' && d.off));
  assert.ok(y2021.some((d) => d.id === 'work_20210116' && d.work));
  // The policy ends; then the period: named, worked, not moved.
  const y2022 = daysIn(doc, 'XX', 2022);
  assert.ok(!y2022.some((d) => d.id.endsWith('.observed')));
  assert.ok(y2022.find((d) => d.id === 'christmas').suspended);
  assert.equal(y2022.find((d) => d.id === 'christmas').off, false);
});

/** A repository of its own with these files, read as the compiler reads ours. */
function read(t, from, files) {
  const root = mkdtempSync(join(tmpdir(), 'holidays-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  mkdirSync(join(root, 'holidays', 'school'), { recursive: true });
  for (const [name, text] of Object.entries(files)) writeFileSync(join(root, name), text);
  return readAll(from, { root });
}

test("a folder's files, compiled: named by their country, and nothing else beside them", (t) => {
  const toml = `${HEAD.replace('"XX"', '"GB"')}[[day]]\nid = "national_day"\nrule = "08-01"\nkind = "public"\nname = { en = "National Day" }\n[[test]]\narea = "GB"\nyear = 2026\noff = ["08-01"]\nsource = "https://example.org/list"\n`;
  const one = read(t, 'holidays', { 'holidays/GB.toml': toml, 'holidays/school/README.md': '' });
  assert.deepEqual(one.problems, []);
  assert.equal(one.all.length, 1);
  const { doc, tests } = one.all[0];
  assert.equal(doc.kind, 'holidays');
  assert.equal(doc.licence, 'Apache-2.0');
  assert.deepEqual(Object.keys(doc.source), ['path', 'sha256']);
  assert.equal(doc.source.path, 'holidays/GB.toml');
  assert.equal(tests.tests.length, 1);
  assert.match(read(t, 'holidays', { 'holidays/DE.toml': toml }).problems.join(), /\[holidays_country\].*country is DE/);
  assert.match(read(t, 'holidays', { 'holidays/gb.toml': toml }).problems.join(), /\[holidays_file\]/);
  assert.match(read(t, 'holidays', { 'holidays/GB.toml': toml, 'holidays/notes.txt': 'x' }).problems.join(), /\[holidays_file\] holidays\/notes.txt/);
  // What the format lets through and the schema does not.
  const long = HEAD.replace('"XX"', '"GB"').concat(`[[area]]\nid = "GB-SCT"\naliases = [${Array.from({ length: 9 }, (_, i) => `"A${i}"`).join(', ')}]\n`);
  assert.match(read(t, 'holidays', { 'holidays/GB.toml': long }).problems.join(), /\[holidays_schema\] holidays\/GB.toml, compiled: .*must NOT have more than 8 items/);
});

test('the countries left out are in no folder, and no tool makes them', (t) => {
  assert.deepEqual(LEFT_OUT, ['BY', 'CU', 'IR', 'KP', 'RU', 'SY']);
  const crate = 'crates/homesm-holidays';
  for (const dir of ['holidays', 'holidays/school', `${crate}/data`, `${crate}/data/school`, `${crate}/tests/vectors`, `${crate}/tests/vectors/school`]) {
    const names = readdirSync(join(repoRoot, dir));
    assert.ok(names.length > 20, dir);
    assert.deepEqual(names.filter((n) => LEFT_OUT.includes(n.split('.')[0])), [], dir);
  }
  const python = ['python3', 'python'].find((p) => spawnSync(p, ['--version']).status === 0);
  for (const cc of LEFT_OUT) {
    const toml = HEAD.replace('"XX"', `"${cc}"`);
    assert.match(read(t, 'holidays', { [`holidays/${cc}.toml`]: toml }).problems.join(), /is not in HomeSM's holidays/);
    assert.match(read(t, 'holidays/school', { [`holidays/school/${cc}.toml`]: toml }).problems.join(), /is not in HomeSM's holidays/);
    const school = spawnSync(process.execPath, ['tools/holidays/school.mjs', cc, '--from', '2026', '--to', '2027', '--api', 'http://127.0.0.1:9'], { cwd: repoRoot, encoding: 'utf8' });
    assert.equal(school.status, 2);
    assert.match(school.stderr, /not in HomeSM's holidays/);
    const seed = spawnSync(python, ['-I', 'tools/holidays/seed/extract.py', tmpdir(), `GB,${cc}`], { cwd: repoRoot, encoding: 'utf8' });
    assert.equal(seed.status, 1);
    assert.match(seed.stderr, new RegExp(`^${cc}: not in HomeSM's holidays`));
  }
});

test('a country and a region name their weekend, and a day leaves areas out', () => {
  const { doc, problems } = compile(`
weekend = ["fri", "sat"]
[[area]]
id = "XX-AA"
name = { en = "A" }
weekend = ["sun"]
[[area]]
id = "XX-AA:town"
name = { en = "Town" }
[[area]]
id = "XX-BB"
name = { en = "B" }
[[area]]
id = "XX:protestant"
name = { en = "Protestants" }
group = true
[[day]]
id = "good_friday"
rule = "easter -2"
kind = "public"
areas = ["XX:protestant"]
name = { en = "Good Friday" }
[[day]]
id = "easter_monday"
rule = "easter +1"
kind = "public"
except = ["XX-AA"]
name = { en = "Easter Monday" }
[[day]]
id = "town_day"
rule = "06-01"
kind = "public"
areas = ["XX", "XX-AA:town"]
except = ["XX-AA"]
name = { en = "Town Day" }
`);
  assert.deepEqual(problems, []);
  assert.deepEqual(doc.weekend, [5, 6]);
  assert.deepEqual(doc.areas.find((a) => a.id === 'XX-AA').weekend, [0]);
  assert.deepEqual(iso(doc, 'XX', 2027), ['2027-03-29 easter_monday', '2027-06-01 town_day']);
  // Not in the region left out, nor below it, unless a nearer area says so.
  assert.deepEqual(iso(doc, 'XX-AA', 2027), []);
  assert.deepEqual(iso(doc, 'XX-AA:town', 2027), ['2027-06-01 town_day']);
  assert.deepEqual(iso(doc, 'XX-BB', 2027), ['2027-03-29 easter_monday', '2027-06-01 town_day']);
  // A group of the whole country has the country's days and its own.
  assert.deepEqual(iso(doc, 'XX:protestant', 2027), ['2027-03-26 good_friday', '2027-03-29 easter_monday', '2027-06-01 town_day']);
  assert.match(compile('weekend = ["someday"]').problems.join(), /weekend/);
  const day = '[[day]]\nid = "a"\nrule = "01-01"\nkind = "public"\nname = { en = "A" }\n';
  assert.match(compile(`${day}except = ["XX-ZZ"]\n`).problems.join(), /holidays_area/);
});

test('the official school dates follow the API and name a source each', () => {
  const official = JSON.parse(readFileSync(new URL('school-official.json', import.meta.url), 'utf8'));
  const { all } = readAll('holidays/school');
  for (const [cc, c] of Object.entries(official.countries)) {
    const { doc } = all.find((x) => x.country === cc);
    assert.match(c.source, /^https:/);
    // Every period is in the file: the API's own, or this one.
    for (const p of c.periods) {
      assert.ok(p.from <= p.until && p.name.en, `${cc} ${p.from}`);
      assert.ok(p.from <= doc.ahead, `${cc} ${p.from}`);
    }
  }
});

test("a country's school holidays: periods, under ODbL, never in the public holidays' file", (t) => {
  const toml = 'format = 1\nkind = "school_holidays"\nlicence = "ODbL-1.0"\ncountry = "AT"\nupdated = 2026-11-24\nlanguages = ["de", "en"]\nsource = "https://www.openholidaysapi.org/en/"\nahead = 2027-08-20\n[[area]]\nid = "AT-9"\nname = { en = "Vienna" }\n[[area]]\nid = "AT-9:vs"\ngroup = true\nname = { en = "Primary schools" }\n[[period]]\nfrom = 2026-07-13\nuntil = 2026-08-14\nareas = ["AT-9:vs"]\nkind = "school"\nname = { de = "Sommerferien", en = "Summer holidays" }\n[[period]]\nfrom = 2026-02-02\nuntil = 2026-02-07\nareas = ["AT-9"]\nkind = "school"\nname = { en = "Winter holidays" }\nestimated = true\n';
  const one = read(t, 'holidays/school', { 'holidays/school/AT.toml': toml, 'holidays/school/README.md': '' });
  assert.deepEqual(one.problems, []);
  const { doc } = one.all[0];
  assert.equal(doc.kind, 'school_holidays');
  assert.equal(doc.licence, 'ODbL-1.0');
  assert.deepEqual(doc.periods[0], { from: '2026-07-13', until: '2026-08-14', areas: ['AT-9:vs'], kind: 'school', name: { de: 'Sommerferien', en: 'Summer holidays' }, source: 0 });
  // A school type has its region's periods too; the region not the school type's.
  assert.deepEqual(schoolLines(doc, 'AT-9:vs'), ['2026-02-02 2026-02-07 1 Winter holidays', '2026-07-13 2026-08-14 0 Summer holidays']);
  assert.deepEqual(schoolLines(doc, 'AT-9'), ['2026-02-02 2026-02-07 1 Winter holidays']);
  // ODbL data is never among the public holidays, and a school file is under ODbL.
  assert.match(read(t, 'holidays', { 'holidays/AT.toml': toml }).problems.join(), /kind is holidays.*\[holidays_licence\]/s);
  assert.match(read(t, 'holidays/school', { 'holidays/school/AT.toml': toml.replace('ODbL-1.0', 'Apache-2.0') }).problems.join(), /\[holidays_licence\]/);
});
