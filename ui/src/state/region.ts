// The person's own language and region (docs/contracts/api.md, "Language and
// region"): from the session as they come in, and from the topic `region`
// when another page of theirs changes it. The browser keeps a copy for the
// next first paint (text/own.ts); the core's word wins when it arrives.
// - In a demo a visitor's choice stays in this browser alone, and a wall
//   panel keeps what its browser had when it became one: neither hears the
//   core, and neither gives it anything.
// - A language picked on the sign-in or first-run page becomes the person's
//   own when they come in, in the same visit, with none. One the browser kept
//   from before may be anyone's: it shows for whoever has none, and is saved
//   for nobody.
import { api, away } from '../api/client';
import type { Region, RegionChoice, Session } from '../api/types';
import { keepOwn, own, pickedFor, settlePicked } from '../text/own';
import { browserLanguage, knownLanguage, lang, setLanguage } from '../text/t';
import { onTopic } from './live';
import { panel } from './panel';
import { demo } from './system';

onTopic('region', (m) => {
  // Another home shown through this hub has its own idea of the person: theirs is the one here.
  if (whose && !away && !apart() && m.data && typeof m.data === 'object') heard(m.data as Region);
});

/** Whether this browser keeps to its own choice. */
const apart = () => !!demo.peek() || !!panel.peek();

/** Whose choices these are; none while they are this browser's own. */
let whose: string | undefined;
// As the menu's (state/menu.ts): the core's latest word, and over it the
// choices still on their way, in the order they were made.
let word: Region = own.peek();
const onWay: RegionChoice[] = [];
let sent = 0;
let answered = 0;

/** A person's choices with one more: a field left out stays, null takes it back. */
export function withRegion(r: Region, c: RegionChoice): Region {
  const all = { ...r, ...c };
  return Object.fromEntries(Object.entries(all).filter(([, v]) => v !== null && v !== undefined)) as Region;
}

/** The language on its way to the page. */
let turning: { to: string; done: Promise<void> } | undefined;
/** Shows and keeps them; resolves once the page is in the language. */
function show(): Promise<void> {
  keepOwn(onWay.reduce(withRegion, word), whose);
  const to = knownLanguage(own.peek().language) ?? browserLanguage();
  if (turning?.to === to) return turning.done;
  if (!turning && to === lang.peek()) return Promise.resolve();
  const mine = (turning = { to, done: setLanguage(to) });
  const end = () => void (turning === mine && (turning = undefined));
  mine.done.then(end, end);
  return mine.done;
}

function heard(said: Region) {
  word = said;
  // Its texts could not be read: the page stays in the language it is in.
  return show().catch(() => undefined);
}

/** The person came in: the page is shown their way from now on, and the language they picked on the way in becomes theirs when they have none. */
export async function takeRegion(s: Session): Promise<void> {
  if (apart()) return;
  const who = s.person.id;
  // A session that says nothing of it: nothing was chosen.
  let said = s.region ?? {};
  const language = knownLanguage(pickedFor(who));
  if (language) {
    try {
      if (!said.language) said = await api.putRegion({ language });
      settlePicked();
    } catch {
      // Not theirs yet: it shows as this browser's, and is saved when they come in next.
      settlePicked(who);
    }
  }
  whose = who;
  await heard(said);
}

/** Saves what the person chose: shown at once, and taken back if the core refuses it. */
export async function chooseRegion(c: RegionChoice): Promise<void> {
  if (apart()) {
    whose = undefined;
    word = withRegion(own.peek(), c);
    return show();
  }
  const mine = ++sent;
  onWay.push(c);
  const shown = show();
  // Refused, or its texts could not be read: whoever asked is told once.
  shown.catch(() => undefined);
  try {
    const said = await api.putRegion(c);
    if (mine > answered) {
      answered = mine;
      word = said;
    }
    await shown;
  } finally {
    onWay.splice(onWay.indexOf(c), 1);
    await show();
  }
}
