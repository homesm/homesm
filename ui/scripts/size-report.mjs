// Prints the size of every file in dist/ and fails when a budget is exceeded
// (architecture.md, "The web UI"). Sizes are as on disk unless said otherwise;
// packaging also keeps a gzip copy of every file, which the core sends where the browser takes it.
// - The first load: index.html and what it loads before the home screen is
//   usable, with the first load's texts (assets/texts/<language>/main-*.json,
//   read before the first paint) in the largest language: at most 1,000 KB.
// - The rule editor: its chunk, the chunks it imports that the first load
//   does not carry, and their styles, loaded when it is first opened: reported,
//   with no budget of its own. Its texts (the part editor.rules-editor) are read
//   beside it and shown with it. The text view (its printer and parser), the ready-made rules, using a recipe,
//   a draft's note, replay, radio stations, run stories, the list of devices with their
//   values, paths side by side, a rule's variables, its run mode, cooldown and parameters,
//   the steps made of others, the step that asks an AI model and the calendar's pieces (calendar.tsx)
//   are loaded later still, when used, and are listed beside it.
// - The Flow view (its chunk, its styles, its texts) is loaded when its tab is opened, and has
//   no budget: it is listed on its own line.
// - The Calendar tab: all of the calendar's code it loads when opened, at most 60 KB
//   (architecture.md, "The web UI"; no calendar library): its chunk, the chunks it imports that the first
//   load does not carry and that hold a module of src/calendar/ (its store, time, the API and the
//   marks of its items), and their styles. What else it loads that the first load does not carry
//   (what it shares with Lists: reading what is typed, repeats in words, the pointer helper) is
//   listed beside it; the Day view's week strip (strip.tsx), the month, an event's sheet with its
//   place and time zones (where.tsx, tz.tsx), the settings, adding what was typed (add.tsx), the panel "What to show" (show.tsx) and
//   what the tab shows rarely or only when asked (more.tsx) are chunks of their own, loaded when
//   first used. The Kids view (D14) is a chunk of its own, at most 80 KB with the emoji words it
//   loads as it opens and its styles. Which modules a chunk holds the build writes to
//   node_modules/.cache/homesm/chunks.json (vite.config.ts).
// - Chat (src/chat/): the chunks that hold its modules, as the build lists them
//   (node_modules/.homesm/chat-chunks.json, vite.config.ts), and what they import that the first
//   load does not carry; loaded when chat is first used, at most
//   40 KB measured compressed as packaging sends it (gzip, level 9), its code and styles with its
//   texts (the parts `chat.*`) in the largest language. What chat uses rarely loads later still,
//   when first opened (CHAT_LATER: "Who reads this", a new conversation, what a message links, "Add to a list", saving a ZIP file, search, a picture's view), and is listed beside it, outside the 40 KB.
//   The first load may grow by at most 3 KB
//   over the figure measured before chat (FIRST_BEFORE_CHAT), and holds no module of src/chat/.
// - The menu: each person's order, the kind of screen and the phone's bar by it are
//   the shell's (app.tsx, state/menu.ts, shell/bar.ts) and may add 1.5 KB more (FIRST_MENU_GROWTH);
//   Settings › Menu stays in the lazy Settings part.
// - Energy: the names of energy each way, a home battery's store and the gas, water and heat
//   meters, with their six kinds, in every language (the first load holds every capability's and kind's
//   name, text/names.ts), and the Energy page's
//   reach (the menu item with what decides who has it and its name, the devices topic the shell holds for
//   it, the tabs' second route, the focus kept on a tab once, the period control's 44 px on a touch
//   screen), and the names of the chunks the Energy page and the home's energy card load with them (the flow
//   picture, its styles, the power now's state, the colours and text widths the picture shares with the chart)
//   in the list the first load preloads them by, and energy as a switch of each home (whether it is on, the
//   page following a `409 energy_off`, the energy card, its badge and its alerts' count only while it is on,
//   the one text said where an error would be), may add 3.95 KB more (FIRST_ENERGY_GROWTH); the Energy page,
//   the chart kit, the flow picture and the power now stay out of the first load, and so do a wall panel's
//   start on the page and the routes it lets through (shell/Panel.tsx).
// - The Energy page (n): its chunk (Energy-*.js), the chunks only it imports (that neither the first load
//   nor another chunk outside them carries, statically or loaded later), their styles, and its texts (the
//   part pages.Energy, which the chunks it holds read) in the largest language, uncompressed: at most
//   45 KB (ENERGY_BUDGET). What it shares with other pages (the flow picture, energy/Flow.tsx, Flow-*.js
//   with its styles, shared with the home's energy card; the energy colours and text widths it shares with
//   the chart, colors-*.js; the figures of an answer, energyParts-*.js; the calendar's days and times in the
//   home's zone, calendar/time.ts, time-*.js, with the days' sums it takes from lists/todo/words.ts,
//   words-*.js; the pages' styles) and its tabs and sheets that are chunks of their own, loaded when first
//   opened, each with what it imports beside it (Electricity with the chart, shared with the device pages;
//   Gas and Water with the chart and what the two share, energy/media.tsx, media-*.js, Water with the power
//   now's state too; Now with the power now's state, energy/live.tsx, live-*.js, shared with the home's
//   energy card), are listed beside it with their sizes. So are the Overview's cards that are chunks of their
//   own with their texts, loaded when the Overview first draws them through energy/quiet.tsx (ENERGY_CARDS:
//   the questions card, "Where the energy went", "What it cost", the comparison's words under the totals,
//   the Budget card, the power hunt's parents' card and Tonight; the headline, the week or month in words,
//   Always on, the alerts and the power-down hour); none of their modules may be in the page's own. So are the
//   sheets and readers those tabs and cards load when opened or needed, each a chunk of its own with its texts
//   (ENERGY_SHEETS: the bill check, opened from "What it cost" and from Settings › Energy; the correction sheet
//   and the corrected hours' words, loaded by Electricity), with each part of texts it reads by where it is
//   opened from; none of their modules may be in the first load, the page's own or the chunk of the tab or card
//   that opens it.
// - The power-down hour's line in the Kids view (energy/PowerDownLine.tsx): a chunk of its own
//   with its texts (energy.PowerDownLine), loaded when the view opens, listed with its size; never in the Kids
//   view's own code or the first load.
// - The names of energy's capabilities, kinds and values in the contract, in every language
//   (text/names.ts), may add what each measured, rounded up to 50 B, at most 3 KB in all
//   (FIRST_NAMES_GROWTH); checked beside energy's.
// - The wake-up alarm: its tile in the home screen's action tile, which loads
//   its words and buttons with a chunk of their own (controls/wake.tsx), the toast of a
//   notification answered elsewhere closed, and the names of the capability `alarm` in every
//   language, may add 1.6 KB more (FIRST_ALARM_GROWTH); its settings, the helpers' form and
//   "Wake up with the home" load later.
// - The live store and the command path: what keeps the end of a command right, and what
//   keeps their work small, may add what it measured (FIRST_LIVE_GROWTH); checked beside energy's.
// - The power hunt: a part of its own, opened from the Kids view, at most 20,000 B with its chunk,
//   the chunks only it imports, their styles and its texts in the largest language (scripts/hunt-size.mjs); the Kids
//   view holds only its card and a dynamic import, and the parents' card is an Energy Overview card of its own.
// Energy, the wake-up alarm and energy's names were each measured from the same first load
// (FIRST_BEFORE_ENERGY), so their allowances are checked together since it, and with chat's and the menu's
// since before chat.
// Texts are split by the build (scripts/texts.ts): one file per part and
// language, the part named after the module it is read with.
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';
import { gzipSync } from 'node:zlib';
import { fileURLToPath } from 'node:url';
import { HUNT, HUNT_BUDGET, huntProblems, huntSize } from './hunt-size.mjs';

const DIST = fileURLToPath(new URL('../dist/', import.meta.url));
const BUDGET = 1_000_000;
const EDITOR = 'rules-editor';
const EDITOR_PART = 'editor.rules-editor';
const CALENDAR = 'CalendarTab';
const CALENDAR_BUDGET = 60_000;
const KIDS = 'kids';
const KIDS_BUDGET = 80_000;
/** The chunks that hold modules of src/chat/, with those modules, as the build wrote them. */
const CHAT_CHUNKS = new URL('../node_modules/.homesm/chat-chunks.json', import.meta.url);
/** Chat's part, compressed with its texts in the largest language (docs/development/ui.md, "Chat"). */
const CHAT_BUDGET = 40_000;
/** What the texts of the largest of all languages (th) weigh over those of uk, the largest when the figures below were measured. */
const FIRST_LARGEST = 13_310;
/** The first load without chat, measured (291,448 code and styles + 77,496 texts in uk, the largest). */
const FIRST_BEFORE_CHAT = 368_944 + FIRST_LARGEST;
/** What chat may add to it: the events client's additions, the badge, the door to the alerts and to what waits, the menu item, the routes with their one lazy part. */
const FIRST_CHAT_GROWTH = 3_000;
/** What the menu may add, on top of chat's: the menu in each person's order, the kind of screen by the browser's width with its menu, the phone's bar by that order. */
const FIRST_MENU_GROWTH = 1_500;
/** The first load without it, measured (its texts in uk the largest), for the report. */
const FIRST_BEFORE_MENU = 371_882 + FIRST_LARGEST;
/**
 * What energy may add, on top of the menu's, each figure measured in uk, the largest, and rounded up to 50 B:
 * - 2,600: the energy capabilities' and the six kinds' names above all.
 * - 500, the Energy page's reach: the menu item, what decides who has it (home/model.ts, `showsEnergy`, which counts
 *   gas, water and heat meters' capabilities too) and `nav.energy`, the tabs' second route, the focus kept on a tab,
 *   and `.seg`'s 44 px on a touch screen.
 * - 100: the menu's Energy is there after a reload on a page that reads no devices, so the shell holds the devices
 *   topic; the modules that count no energy of their own are one list (`NOT_OWN`, home/model.ts); the focus stays on
 *   a tab only for the tablist's own move, a flag set once (`tabMove`, app.tsx), never on Back.
 * - 200: the first load preloads each lazy page's and card's chunks by name, and the Energy page and the home's
 *   energy card load the flow picture (Flow-*.js and its styles), the power now's state (live-*.js) and the colours
 *   and text widths the picture shares with the chart (colors-*.js and its styles), which the device pages' chart
 *   loads too; and the live store's `refused` the energy views read.
 * - 150: the alerts strip's energy alerts, the count the home screen reads off the home's Energy device
 *   (`active_alerts`, home/Status.tsx) to load the strip, whose own lines and texts stay in its chunk, and `energy`
 *   in `NOT_OWN`.
 * - 400, energy as a switch of each home (docs/contracts/api.md, "Energy is a switch"): whether it is on
 *   (`energyOn`, state/system.ts), the page following a request answered `409 energy_off` at once (api/client.ts),
 *   the home screen's energy card, its badge and the count of its alerts only while it is on (home/Card.tsx,
 *   home/Status.tsx), the one text said where an error would be (`error.energy_off`), and the name of the chunk that
 *   says what Energy does in its place (energy/off.tsx) in the list the first load preloads by; the topic's refusal
 *   and everything else of it load with the views that show energy.
 */
const FIRST_ENERGY_GROWTH = 2_600 + 500 + 100 + 200 + 150 + 400;
/** The Energy page's own (docs/development/ui.md, "Budgets and checks"): its chunk, what only it imports, their styles and its texts in the largest language. */
const ENERGY = 'Energy';
const ENERGY_PART = 'pages.Energy';
const ENERGY_BUDGET = 45_000;
/** The Overview's cards and parts that are chunks of their own, loaded when the Overview first draws them (the comparison's words when it first draws one): listed beside the page, never in its own. */
const ENERGY_CARDS = [
  'src/energy/QuestionsCard.tsx',
  'src/energy/where.tsx',
  'src/energy/costs.tsx',
  'src/energy/compare.tsx',
  'src/pages/energy/Budget.tsx',
  'src/energy/hunt/HuntCard.tsx',
  'src/energy/plan/PlanCard.tsx',
  // The headline, the week or month in words, always on, the alerts and the power-down hour.
  'src/pages/energy/Headline.tsx',
  'src/pages/energy/Digest.tsx',
  'src/pages/energy/AlwaysOn.tsx',
  'src/pages/energy/Alerts.tsx',
  'src/pages/energy/PowerDown.tsx',
];
/** The power-down hour's line in the Kids view: a chunk of its own with its texts, loaded when the view opens, never in the Kids view's own. */
const PD_LINE = 'src/energy/PowerDownLine.tsx';
/** The sheets and readers the Energy page's tabs and cards load when opened or needed, each a chunk of its own: listed beside the page, in none of the chunks that open them. */
const ENERGY_SHEETS = ['src/energy/bills/BillSheet.tsx', 'src/energy/fixes/FixSheet.tsx', 'src/energy/fixes/hours.ts'];
/**
 * What the names of energy's capabilities, kinds and values may add beside energy's, each measured in uk, the
 * largest, and rounded up to 50 B, in the sum's order: the capability grid_mix and its values fossil_free and
 * renewable (230 B measured); energy_meter.net (53 B); the kinds grid_meter and home_meter (230 B); the capability
 * home_energy, its first eleven values and the kind home_energy, singular and plural (797 B); the capability surplus,
 * its values power, active and reason and the reason's options surplus, daily, held and stale (341 B);
 * home_energy.water_continuous_minutes (65 B); and home_energy's values capacity_peak, capacity_projected,
 * capacity_threshold, phase_load, solar_vs_forecast, budget_left and budget_projected (498 B).
 */
const FIRST_NAMES_GROWTH = 250 + 100 + 250 + 800 + 350 + 100 + 500;
/** What the wake-up alarm's tile and its capability's names may add, on top of the menu's, beside energy's. */
const FIRST_ALARM_GROWTH = 1_600;
/** What 29 languages may add, on top of the rest: their tags, which of them a browser's tag means, the years and letters of their dates, the fonts and line heights of those with letters of their own, room for long words, the region their values follow, and names for the parts and events that carry none. */
const FIRST_LANGUAGES_GROWTH = 3_800;
/** What a person's own language and region may add, on top of the rest: the browser's copy, the core's word over it, what was chosen on its way, and a chosen country's way of writing with its clock (3,105 B measured). */
const FIRST_REGION_GROWTH = 3_200;
/**
 * What the live store and the command path (state/live.ts, state/commands.ts) may add, beside energy's, measured in
 * uk, the largest, and rounded up to 50 B: an operation that ended stays ended whatever arrives after it, one that
 * ended while the connection was away ends its command, an earlier command leaves what a later one shows, the one
 * text of a disk without room (`error.storage_low`), operations that come together kept at once with a bound on
 * those that ended, and the home read over HTTP only while the connection stays away, what is shown first.
 */
const FIRST_LIVE_GROWTH = 800;
/**
 * The first load without energy and the wake-up alarm, each measured from it (295,557 code and styles + 77,614
 * texts in uk, the largest), for the checks and the report.
 */
const FIRST_BEFORE_ENERGY = 373_171 + FIRST_LARGEST;
/** Chat's parts loaded when first opened, after chat's own: their chunks, what those import that chat does not carry, and their texts (`chat.<name>`). */
const CHAT_LATER = ['Who', 'New', 'Faces', 'AddToList', 'Saving', 'Search', 'PictureView', 'Links', 'DeviceCard', 'EventCard', 'DocumentCard', 'documents', 'AddLink', 'events'];
const LATER = ['parse', 'blocks', 'recipe', 'draft', 'Replay', 'station', 'Runs', 'pick-list', 'paths', 'variables', 'rule-settings', 'more-steps', 'kinds', 'ask-ai', 'calendar'];

const walk = (dir) =>
  readdirSync(dir).flatMap((name) => {
    const p = join(dir, name);
    return statSync(p).isDirectory() ? walk(p) : [p];
  });
const files = walk(DIST).map((p) => ({ path: relative(DIST, p).split('\\').join('/'), size: statSync(p).size }));
const byPath = new Map(files.map((f) => [f.path, f]));
const sum = (list) => list.reduce((s, f) => s + f.size, 0);
const kb = (n) => `${(n / 1000).toFixed(1)} KB`;

// Texts: assets/texts/<language>/<part>-<hash>.json.
const texts = new Map(); // part -> language -> file
for (const f of files) {
  const m = /^assets\/texts\/([^/]+)\/(.+)-[\w-]{8}\.json$/.exec(f.path);
  if (!m) continue;
  if (!texts.has(m[2])) texts.set(m[2], new Map());
  texts.get(m[2]).set(m[1], f);
}
const languages = [...new Set([...texts.values()].flatMap((l) => [...l.keys()]))].sort((a, b) => (a === 'en' ? -1 : b === 'en' ? 1 : a.localeCompare(b)));
const textSize = (part, lang) => texts.get(part)?.get(lang)?.size ?? 0;
/** A part's name as built, the first when a module has one per place it is imported from. */
const largestOf = (part) => [...texts.keys()].find((p) => p === part || p.startsWith(`${part}.`)) ?? part;
const largest = (part) => languages.reduce((best, l) => (textSize(part, l) > textSize(part, best) ? l : best), languages[0]);

// Code and styles: the chunks a chunk imports, and the styles named after them.
const name = (p) => p.replace(/^assets\//, '').replace(/-[\w-]{8}\.(js|css)$/, '');
const imports = (f) =>
  [...readFileSync(join(DIST, f.path), 'utf8').matchAll(/(?:from|import)\s*"\.\/([^"]+\.js)"/g)].map((m) => byPath.get(`assets/${m[1]}`)).filter(Boolean);
const withImports = (roots, skip) => {
  const out = [];
  const todo = [...roots];
  while (todo.length) {
    const f = todo.pop();
    if (out.includes(f) || skip.has(f.path)) continue;
    out.push(f);
    todo.push(...imports(f));
  }
  const names = new Set(out.map((f) => name(f.path)));
  return [...out, ...files.filter((f) => f.path.endsWith('.css') && !skip.has(f.path) && names.has(name(f.path)))];
};

const html = readFileSync(join(DIST, 'index.html'), 'utf8');
const firstLoad = new Set(['index.html']);
for (const m of html.matchAll(/<(?:script[^>]*\ssrc|link[^>]*\shref)="\/([^"]+)"/g)) firstLoad.add(m[1]);
for (const f of withImports(files.filter((x) => firstLoad.has(x.path) && x.path.endsWith('.js')), new Set())) firstLoad.add(f.path);
const missing = [...firstLoad].filter((p) => !byPath.has(p));

const chunks = (n) => files.filter((f) => name(f.path) === n && f.path.endsWith('.js'));
const editor = withImports(chunks(EDITOR), firstLoad);
const inEditor = new Set(editor.map((f) => f.path));
const later = withImports(LATER.flatMap(chunks), new Set([...firstLoad, ...inEditor]));
const inLater = new Set(later.map((f) => f.path));
const flow = withImports(chunks('flow'), new Set([...firstLoad, ...inEditor, ...inLater]));
const inFlow = new Set(flow.map((f) => f.path));
const calendarAll = withImports(chunks(CALENDAR), firstLoad);
// The calendar's own: the chunks among them that hold a module of src/calendar/, and their styles.
const CHUNKS = fileURLToPath(new URL('../node_modules/.cache/homesm/chunks.json', import.meta.url));
let held = null;
try {
  held = JSON.parse(readFileSync(CHUNKS, 'utf8'));
} catch {
  /* said below */
}
const isCalendar = (f) => held?.[f.path]?.modules.some((m) => m.startsWith('src/calendar/'));
const calendarCss = new Set(calendarAll.filter(isCalendar).flatMap((f) => held[f.path].css));
// A chunk's styles count with it also when they are named after none of the chunks (items.css, which several import).
for (const f of files) if (calendarCss.has(f.path) && !calendarAll.includes(f) && !firstLoad.has(f.path)) calendarAll.push(f);
const calendarOwn = calendarAll.filter((f) => isCalendar(f) || calendarCss.has(f.path));
// The Kids view: its chunk, the calendar's chunks it imports that the tab does not carry, the emoji words it loads
// as it opens (src/emoji/: one language's, the largest), and their styles: at most 80 KB (D14).
const isKids = (f) => held?.[f.path]?.modules.some((m) => m.startsWith('src/calendar/') || m.startsWith('src/emoji/'));
const emojiLargest = files.filter((f) => held?.[f.path]?.modules.some((m) => m.startsWith('src/emoji/words/'))).sort((a, b) => b.size - a.size).slice(0, 1);
const emojiCode = files.filter((f) => f.path.endsWith('.js') && held?.[f.path]?.modules.includes('src/emoji/words.ts'));
const kidsAll = withImports([...chunks(KIDS), ...emojiCode, ...emojiLargest], new Set([...firstLoad, ...calendarAll.map((f) => f.path)]));
const kidsCss = new Set(kidsAll.filter(isKids).flatMap((f) => held[f.path].css));
for (const f of files) if (kidsCss.has(f.path) && !kidsAll.includes(f) && !firstLoad.has(f.path) && !calendarAll.includes(f)) kidsAll.push(f);
const kidsOwn = kidsAll.filter((f) => isKids(f) || kidsCss.has(f.path));
// The power hunt: what it loads that the first load, the Calendar tab, the Kids view and the Energy page do not carry.
const huntRoots = chunks(HUNT);
const huntOthers = new Set([...firstLoad, ...[...calendarAll, ...kidsAll, ...withImports(chunks('Energy'), firstLoad)].map((f) => f.path)]);
const hunt = huntSize({ files, roots: huntRoots, others: huntOthers, withImports, held, textSize, largestOf, largest });
// The power-down hour's line: its chunk and its texts.
const pdLine = files.filter((f) => f.path.endsWith('.js') && held?.[f.path]?.modules.includes(PD_LINE));
const pdPart = largestOf('energy.PowerDownLine');
const chatMap = (() => {
  try {
    return JSON.parse(readFileSync(CHAT_CHUNKS, 'utf8'));
  } catch {
    return {};
  }
})();
const chatRoots = Object.keys(chatMap).map((p) => byPath.get(p)).filter(Boolean);
const chatLaterRoots = chatRoots.filter((f) => CHAT_LATER.includes(name(f.path)));
const chatFiles = withImports(chatRoots.filter((f) => !chatLaterRoots.includes(f)), firstLoad);
const inChat = new Set(chatFiles.map((f) => f.path));
const chatLaterFiles = withImports(chatLaterRoots, new Set([...firstLoad, ...inChat]));
const inChatLater = new Set(chatLaterFiles.map((f) => f.path));
const gz = (path) => gzipSync(readFileSync(join(DIST, path)), { level: 9 }).length;

// The Energy page: its chunk and what only it imports, statically; what it shares; its tabs and sheets loaded later.
const loadsLater = (f) => [...readFileSync(join(DIST, f.path), 'utf8').matchAll(/import\(\s*"\.\/([^"]+\.js)"\s*\)/g)].map((m) => byPath.get(`assets/${m[1]}`)).filter(Boolean);
/** Every chunk that imports a chunk, statically or when it is loaded later. */
const importers = new Map();
for (const f of files.filter((x) => x.path.endsWith('.js')))
  for (const g of [...imports(f), ...loadsLater(f)]) {
    if (!importers.has(g.path)) importers.set(g.path, new Set());
    importers.get(g.path).add(f.path);
  }
/** A chunk's own, among the chunks it imports (`js`, itself first): those only its own import, to a fixed point. */
const ownOf = (js) => {
  const mine = new Set([js[0].path]);
  for (let grew = true; grew; ) {
    grew = false;
    for (const f of js)
      if (!mine.has(f.path) && [...(importers.get(f.path) ?? [])].every((p) => mine.has(p))) {
        mine.add(f.path);
        grew = true;
      }
  }
  return mine;
};
/** The styles a chunk brings, as the build wrote them, and those named after it, but the first load's. */
const cssOf = (f) =>
  [...new Set([...(held?.[f.path]?.css ?? []), ...files.filter((c) => c.path.endsWith('.css') && name(c.path) === name(f.path)).map((c) => c.path)])].map((p) => byPath.get(p)).filter((c) => c && !firstLoad.has(c.path));
/** Whether only chunks of a set bring a style. */
const onlyIn = (css, set) =>
  Object.entries(held ?? {}).every(([js, v]) => !v.css.includes(css.path) || set.has(js)) && files.every((f) => !f.path.endsWith('.js') || name(f.path) !== name(css.path) || set.has(f.path));
/** A chunk's code and styles beyond what is carried already: its own (code and styles only it brings) and what it shares. */
function weigh(root, carried) {
  const js = withImports([root], carried).filter((f) => f.path.endsWith('.js'));
  const mine = ownOf(js);
  const css = [...new Set(js.flatMap(cssOf))].filter((c) => !carried.has(c.path));
  const own = [...js.filter((f) => mine.has(f.path)), ...css.filter((c) => onlyIn(c, mine))];
  return { js, css, own, shared: [...js, ...css].filter((f) => !own.includes(f)) };
}
const energyRoot = chunks(ENERGY)[0];
const energy = energyRoot ? weigh(energyRoot, firstLoad) : { js: [], css: [], own: [], shared: [] };
const energyLang = largest(ENERGY_PART);
const energyTexts = textSize(ENERGY_PART, energyLang);
const energyTotal = sum(energy.own) + energyTexts;
// Its tabs, sheets and cards that are chunks of their own, each with its texts (the part named after its module).
const energyCarried = new Set([...firstLoad, ...energy.js.map((f) => f.path), ...energy.css.map((c) => c.path)]);
const partOf = (f) => (held?.[f.path]?.modules ?? []).map((m) => m.replace(/^src\//, '').replace(/\.tsx?$/, '').split('/').join('.')).find((p) => texts.has(p));
const energyLater = [...new Set(energy.own.filter((f) => f.path.endsWith('.js')).flatMap(loadsLater))]
  .filter((f) => !energyCarried.has(f.path))
  .map((f) => ({ f, ...weigh(f, energyCarried), part: partOf(f) }));
const inEnergy = new Set(energy.own.map((f) => f.path));
// Its sheets and readers: beyond the page and its tabs and cards, each with every part of texts read with it.
const energyOpened = new Set([...energyCarried, ...energyLater.flatMap((x) => [...x.js, ...x.css].map((f) => f.path))]);
const inLaterOwn = new Set(energyLater.flatMap((x) => x.own.map((f) => f.path)));
const energySheets = ENERGY_SHEETS.map((m) => {
  const at = Object.entries(held ?? {}).filter(([, v]) => v.modules.includes(m)).map(([p]) => p);
  const f = at.length === 1 ? byPath.get(at[0]) : undefined;
  const base = m.replace(/^src\//, '').replace(/\.tsx?$/, '').split('/').join('.');
  const parts = [...texts.keys()].filter((p) => p === base || p.startsWith(`${base}.`));
  return { m, at, f, parts, ...(f ? weigh(f, energyOpened) : { js: [], css: [], own: [], shared: [] }) };
});
const chatLaterParts = CHAT_LATER.map((n) => `chat.${n}`);
const chatParts = [...texts.keys()].filter((p) => p.startsWith('chat.') && !chatLaterParts.includes(p));
const chatLang = languages.reduce((best, l) => (chatParts.reduce((s, p) => s + textSize(p, l), 0) > chatParts.reduce((s, p) => s + textSize(p, best), 0) ? l : best), languages[0]);
const chatCodeGz = chatFiles.reduce((s, f) => s + gz(f.path), 0);
const chatTextsGz = chatParts.reduce((s, p) => s + (texts.get(p)?.get(chatLang) ? gz(texts.get(p).get(chatLang).path) : 0), 0);
const chatLaterGz = chatLaterFiles.reduce((s, f) => s + gz(f.path), 0) + chatLaterParts.reduce((s, p) => s + (texts.get(p)?.get(chatLang) ? gz(texts.get(p).get(chatLang).path) : 0), 0);

console.log('\nUI build (uncompressed, as an SMHUB sends it):\n');
const code = files.filter((f) => !f.path.startsWith('assets/texts/'));
code.sort((a, b) => Number(firstLoad.has(b.path)) - Number(firstLoad.has(a.path)) || b.size - a.size);
for (const f of code) {
  const mark = firstLoad.has(f.path) ? '*' : inEditor.has(f.path) ? 'e' : inLater.has(f.path) ? 'l' : inFlow.has(f.path) ? 'f' : inChat.has(f.path) ? 'h' : inChatLater.has(f.path) ? 'H' : inEnergy.has(f.path) ? 'n' : ' ';
  console.log(`${mark} ${kb(f.size).padStart(10)}  ${f.path}`);
}

const firstCode = sum(files.filter((f) => firstLoad.has(f.path)));
const mainLang = largest('main');
const firstTexts = textSize('main', mainLang);
const first = firstCode + firstTexts;
const editorCode = sum(editor);
const editorLang = largest(EDITOR_PART);
const editorTexts = textSize(EDITOR_PART, editorLang);
// A module imported from more than one place may have a part per place; from
// inside the editor it reads the smallest.
const fromEditor = (n) =>
  [...texts.keys()].filter((p) => p === `editor.${n}` || p.startsWith(`editor.${n}.`)).sort((a, b) => textSize(a, editorLang) - textSize(b, editorLang))[0];
const laterTexts = LATER.reduce((s, n) => s + textSize(fromEditor(n), editorLang), 0);

console.log(`\nTexts, read beside the code they belong to (assets/texts/<language>/<part>-<hash>.json):\n`);
const parts = [...texts.keys()].sort((a, b) => (a === 'main' ? -1 : b === 'main' ? 1 : textSize(b, largest(b)) - textSize(a, largest(a))));
const width = Math.max(...parts.map((p) => p.length), 4);
console.log(`  ${'part'.padEnd(width)}${languages.map((l) => l.padStart(10)).join('')}`);
for (const p of parts) {
  const mark = p === 'main' ? '*' : p === EDITOR_PART ? 'e' : LATER.some((n) => p === fromEditor(n)) ? 'l' : ' ';
  console.log(`${mark} ${p.padEnd(width)}${languages.map((l) => kb(textSize(p, l)).padStart(10)).join('')}`);
}

console.log(`\n* first load: ${kb(firstCode)} code and styles + ${kb(firstTexts)} texts in ${mainLang}, the largest = ${kb(first)} of ${kb(BUDGET)}`);
console.log(`e rule editor: ${kb(editorCode)} code and styles, read with ${kb(editorTexts)} texts in ${editorLang}, the largest (${kb(editorCode + editorTexts)} together)`);
console.log(`l loaded later when used (text view, ready-made rules, recipes, drafts, replay, stations, run stories, devices to pick, paths side by side, variables, run settings, steps made of others, asking an AI model, the kinds to add, calendars in rules): ${kb(sum(later))} code and styles, ${kb(laterTexts)} texts in ${editorLang}`);
console.log(`f the Flow view, loaded when its tab is opened: ${kb(sum(flow))} code and styles, ${kb(textSize(fromEditor('flow'), editorLang))} texts in ${editorLang}`);
console.log(`c the Calendar tab: ${kb(sum(calendarOwn))} of the calendar's code and styles it loads when opened (${calendarOwn.map((f) => name(f.path)).join(', ')}), of ${kb(CALENDAR_BUDGET)}; ${kb(sum(calendarAll) - sum(calendarOwn))} more it loads that the first load does not carry, ${kb(textSize(largestOf('calendar.CalendarTab'), largest(largestOf('calendar.CalendarTab'))))} texts in ${largest(largestOf('calendar.CalendarTab'))}`);
console.log(`k the Kids view: ${kb(sum(kidsOwn))} of its code, the emoji words and styles it loads when opened (${kidsOwn.map((f) => name(f.path)).join(', ')}), of ${kb(KIDS_BUDGET)}`);
const sizes = (list) => list.map((f) => `${f.path.replace(/^assets\//, '')} ${kb(f.size)}`).join(', ');
console.log(`n the Energy page: ${kb(energyTotal)} (${energyTotal} B) of ${kb(ENERGY_BUDGET)}: its own code and styles ${kb(sum(energy.own))} (${sizes(energy.own)}) + ${kb(energyTexts)} texts (${ENERGY_PART}) in ${energyLang}, the largest`);
console.log(`  shared with other pages, loaded with it unless there already: ${sizes(energy.shared) || 'none'}`);
const isCard = (f) => (held?.[f.path]?.modules ?? []).some((m) => ENERGY_CARDS.includes(m));
for (const x of energyLater)
  console.log(`  its ${name(x.f.path)}, a chunk of its own loaded when ${isCard(x.f) ? 'the Overview first draws it' : 'first opened'}: ${kb(sum(x.own))} code and styles (${sizes(x.own)}) + ${kb(x.part ? textSize(x.part, largest(x.part)) : 0)} texts${x.part ? ` (${x.part}) in ${largest(x.part)}` : ''}${x.shared.length ? `, with what it shares: ${sizes(x.shared)}` : ''}`);
for (const x of energySheets.filter((y) => y.f))
  console.log(`  its ${name(x.f.path)}, a chunk of its own loaded when opened or needed: ${kb(sum(x.own))} code and styles (${sizes(x.own)}) + texts ${x.parts.map((p) => `${kb(textSize(p, largest(p)))} (${p})`).join(' or ') || 'none'} in ${x.parts.length ? largest(x.parts[0]) : energyLang}${x.shared.length ? `, with what it shares: ${sizes(x.shared)}` : ''}`);
console.log(`p the power hunt, loaded when the Kids view opens it: ${kb(hunt.code)} code and styles (${hunt.files.map((f) => name(f.path)).join(', ')}) + ${kb(hunt.texts)} texts in ${hunt.lang}, the largest = ${kb(hunt.total)} (${hunt.total} B) of ${HUNT_BUDGET} B`);
console.log(`d the power-down hour's line in the Kids view, loaded when the view opens: ${kb(sum(pdLine))} code (${pdLine.map((f) => name(f.path)).join(', ')}) + ${kb(textSize(pdPart, largest(pdPart)))} texts (${pdPart}) in ${largest(pdPart)}`);
console.log(`h chat, loaded when first used: ${kb(sum(chatFiles))} code and styles (${kb(chatCodeGz)} compressed) + ${kb(chatTextsGz)} texts in ${chatLang}, the largest, compressed = ${kb(chatCodeGz + chatTextsGz)} (${chatCodeGz + chatTextsGz} B) of ${kb(CHAT_BUDGET)}`);
console.log(`H chat's parts loaded when first opened (${CHAT_LATER.join(', ')}), outside chat's part: ${kb(sum(chatLaterFiles))} code and styles, compressed with their texts in ${chatLang} = ${kb(chatLaterGz)} (${chatLaterGz} B)`);
console.log(`* the first load grew by ${kb(first - FIRST_BEFORE_CHAT)} (${first - FIRST_BEFORE_CHAT} B) over ${kb(FIRST_BEFORE_CHAT)} before chat, of ${kb(FIRST_CHAT_GROWTH + FIRST_MENU_GROWTH + FIRST_ENERGY_GROWTH + FIRST_NAMES_GROWTH + FIRST_ALARM_GROWTH + FIRST_LANGUAGES_GROWTH + FIRST_REGION_GROWTH + FIRST_LIVE_GROWTH)} allowed (chat's ${kb(FIRST_CHAT_GROWTH)}, the menu's ${kb(FIRST_MENU_GROWTH)}, energy's ${kb(FIRST_ENERGY_GROWTH)}, energy's names ${kb(FIRST_NAMES_GROWTH)}, the wake-up alarm's ${kb(FIRST_ALARM_GROWTH)}, the languages' ${kb(FIRST_LANGUAGES_GROWTH)}, a person's own region's ${kb(FIRST_REGION_GROWTH)}, the live store's ${kb(FIRST_LIVE_GROWTH)}); the menu's order and kinds of screen: ${first - FIRST_BEFORE_MENU} B over ${kb(FIRST_BEFORE_MENU)}; energy, energy's names and the wake-up alarm: ${first - FIRST_BEFORE_ENERGY} B over ${kb(FIRST_BEFORE_ENERGY)}, of ${kb(FIRST_ENERGY_GROWTH + FIRST_NAMES_GROWTH + FIRST_ALARM_GROWTH + FIRST_LANGUAGES_GROWTH + FIRST_REGION_GROWTH + FIRST_LIVE_GROWTH)}`);
console.log(`  languages: ${languages.length}, one read at a time; ${texts.size} parts of texts`);
console.log(`  everything: ${kb(sum(files))} in ${files.length} files\n`);

let failed = false;
const fail = (s) => {
  console.error(s);
  failed = true;
};
if (missing.length) fail(`index.html refers to files that are not in dist: ${missing.join(', ')}`);
// A home is never meant to be found by a search engine (architecture.md, A58).
if (!html.includes('<meta name="robots" content="noindex, nofollow, noarchive, nosnippet, noimageindex"')) fail('index.html does not tell search engines to stay out (<meta name="robots">).');
if (!texts.has('main')) fail('No texts for the first load (assets/texts/<language>/main-*.json) were found.');
for (const [p, l] of texts) if (l.size !== languages.length) fail(`The texts ${p} are not there in every language.`);
if (first > BUDGET) fail(`The first load is ${kb(first - BUDGET)} over the budget.`);
if (!chunks(EDITOR).length) fail(`No rule editor chunk (${EDITOR}-*.js) was found.`);
if (!chatRoots.length) fail(`No chunk holds chat's code (src/chat/): ${CHAT_CHUNKS.pathname} lists none.`);
for (const n of CHAT_LATER) if (!chatLaterRoots.some((f) => name(f.path) === n)) fail(`Chat's part ${n}, loaded when first opened, has no chunk of its own: it is in chat's part or gone.`);
const chatInFirst = Object.keys(chatMap).filter((p) => firstLoad.has(p));
if (chatInFirst.length) fail(`The first load holds chat's own code (${chatInFirst.map((p) => `${p}: ${chatMap[p].join(', ')}`).join('; ')}): src/chat/ must load only when chat is used.`);
if (chatCodeGz + chatTextsGz > CHAT_BUDGET) fail(`Chat's part is ${kb(chatCodeGz + chatTextsGz - CHAT_BUDGET)} over its budget, compressed.`);
if (first > FIRST_BEFORE_ENERGY + FIRST_ENERGY_GROWTH + FIRST_NAMES_GROWTH + FIRST_ALARM_GROWTH + FIRST_LANGUAGES_GROWTH + FIRST_REGION_GROWTH + FIRST_LIVE_GROWTH) fail(`The first load grew by ${kb(first - FIRST_BEFORE_ENERGY)} since before energy and the wake-up alarm, more than their ${kb(FIRST_ENERGY_GROWTH + FIRST_NAMES_GROWTH + FIRST_ALARM_GROWTH + FIRST_LANGUAGES_GROWTH + FIRST_REGION_GROWTH + FIRST_LIVE_GROWTH)} with energy's names, the languages' and a person's own region's.`);
if (first > FIRST_BEFORE_CHAT + FIRST_CHAT_GROWTH + FIRST_MENU_GROWTH + FIRST_ENERGY_GROWTH + FIRST_NAMES_GROWTH + FIRST_ALARM_GROWTH + FIRST_LANGUAGES_GROWTH + FIRST_REGION_GROWTH + FIRST_LIVE_GROWTH) fail(`The first load grew by ${kb(first - FIRST_BEFORE_CHAT)} since before chat, more than ${kb(FIRST_CHAT_GROWTH + FIRST_MENU_GROWTH + FIRST_ENERGY_GROWTH + FIRST_NAMES_GROWTH + FIRST_ALARM_GROWTH + FIRST_LANGUAGES_GROWTH + FIRST_REGION_GROWTH + FIRST_LIVE_GROWTH)} (chat's, the menu's, energy's, energy's names, the wake-up alarm's, the languages' and a person's own region's).`);
if (FIRST_NAMES_GROWTH > 3_000) fail(`Energy's names may add at most 3.0 KB to the first load, not ${kb(FIRST_NAMES_GROWTH)}.`);
if (!texts.has(EDITOR_PART)) fail(`No texts for the rule editor (${EDITOR_PART}) were found.`);
if (!chunks(CALENDAR).length) fail(`No Calendar tab chunk (${CALENDAR}-*.js) was found.`);
if (!held) fail(`${CHUNKS} is missing: the build writes it (vite.config.ts).`);
if (sum(calendarOwn) > CALENDAR_BUDGET) fail(`The calendar's code the tab loads when opened is ${kb(sum(calendarOwn) - CALENDAR_BUDGET)} over its budget.`);
if (!chunks(KIDS).length) fail(`No Kids view chunk (${KIDS}-*.js) was found.`);
if (sum(kidsOwn) > KIDS_BUDGET) fail(`The Kids view is ${kb(sum(kidsOwn) - KIDS_BUDGET)} over its budget.`);
if (!energyRoot) fail(`No Energy page chunk (${ENERGY}-*.js) was found.`);
if (!texts.has(ENERGY_PART)) fail(`No texts for the Energy page (${ENERGY_PART}) were found.`);
if (energyTotal > ENERGY_BUDGET)
  fail(`The Energy page is ${energyTotal - ENERGY_BUDGET} B over its ${kb(ENERGY_BUDGET)}: ${[...energy.own.map((f) => `${f.path} ${f.size} B`), `its texts ${ENERGY_PART} in ${energyLang} ${energyTexts} B`].join(', ')}.`);
for (const m of ENERGY_CARDS) {
  const at = Object.entries(held ?? {}).filter(([, v]) => v.modules.includes(m)).map(([p]) => p);
  const inPage = at.filter((p) => inEnergy.has(p) || firstLoad.has(p));
  if (inPage.length) fail(`The Energy page's own code holds the Overview card ${m} (${inPage.join(', ')}): it is a chunk of its own, loaded when the Overview first draws it.`);
  else if (!energyLater.some((x) => at.includes(x.f.path) && x.part)) fail(`The Overview card ${m} is not a chunk of its own with its texts that the Energy page loads.`);
}
for (const x of energySheets) {
  const inside = x.at.filter((p) => firstLoad.has(p) || inEnergy.has(p) || inLaterOwn.has(p));
  if (inside.length) fail(`${x.m} is in the first load, the Energy page's own or a tab's or card's chunk (${inside.join(', ')}): it is a chunk of its own, loaded when opened or needed.`);
  else if (!x.f || !x.parts.length) fail(`${x.m} is not a chunk of its own with its texts.`);
}
for (const p of huntProblems(hunt, { roots: huntRoots, kids: kidsAll, held, name })) fail(p);
if (pdLine.length !== 1) fail(`The power-down hour's line (${PD_LINE}) is not in one chunk of its own: ${pdLine.map((f) => f.path).join(', ') || 'none'}.`);
else if (kidsOwn.includes(pdLine[0]) || firstLoad.has(pdLine[0].path)) fail(`The power-down hour's line is in the Kids view's own code or the first load (${pdLine[0].path}): it is a chunk of its own.`);
if (!texts.has(pdPart)) fail(`No texts for the power-down hour's line (${pdPart}) were found.`);
if (failed) process.exit(1);

