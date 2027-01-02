// A demo's own part of the page (docs/development/ui.md, "A demo"), a chunk read before the home when
// `System.demo` says that this is one (state/system.ts, `openSystem`), and never otherwise: its door
// before every request (demo/door.ts); its banner, which stays in view on every page, says what this is
// and as whom the visitor looks, changes between the home's owner and a child, answers when the demo
// refuses something, and opens the tour; and the tour (demo/Tour.tsx), loaded only when it shows.
import { effect, signal } from '@preact/signals';
import { useEffect, useRef, useState } from 'preact/hooks';
import { useDoor, whenDemoRefuses } from '../api/client';
import { tellIn } from '../api/events';
import type { System } from '../api/types';
import { Icon } from '../kit/icons';
import { openDialogs } from '../kit/dialog';
import { Button, Segmented, cx } from '../kit/kit';
import { connection } from '../state/live';
import { readSystem, session, system } from '../state/system';
import { closeToast, toasts } from '../state/toasts';
import { formatLocale, formatPrefs, unitTable } from '../text/format';
import { keptOwn } from '../text/own';
import { lang, preferredLanguage, t, useTheirWords } from '../text/t';
import { door, seeAs, visitors } from './door';
import { chosenCity, currencyIn, fahrenheitIn, homeCity } from './place';
import { setTour, tour } from './seen';
import './start.css';

export { leftToRead, readHere, withMenu, withUnits } from './door';

useDoor(door);

/** The story's words in the language shown (demo/words.ts), where the story comes in it; without them it is told in English. */
let words: import('./words').Words | undefined;
/** The home's money in the visitor's currency (demo/money.ts); without it, it is in pounds. */
let money: import('./money').Money | undefined;
let unitsFollow: (() => void) | undefined;
let regionFollow: (() => void) | undefined;
/** What is on the map in the visitor's city (demo/there.ts); without it, it is in London. */
let there: import('./there').There | undefined;
/** An answer of the core in the language the story is told in, in the visitor's currency and city. */
export const told = <T,>(answer: T): T => {
  const moved = there?.into(answer) ?? answer;
  const paid = money?.into(moved) ?? moved;
  return words?.into(paid) ?? paid;
};
/** A text or a name of the story, given in its English, as the page is told it. */
export const said = (text: string): string => words?.say(text) ?? text;
/** Whether the story is told in another language than the core has it in: what does not pass the door stays English there. */
export const translated = () => !!words;
/** Where the sun of the home at `point` is looked up: it keeps London's hours. */
export const underTheSun = <P extends { latitude: number; longitude: number }>(point: P): P => there?.from(point) ?? point;

/** How long the page waits for the story's words before it is told in English. */
const WAIT = 8000;

/**
 * Reads the story as this visitor is told it, before anything of the home is asked for: in the language shown, in
 * their city and in the currency of its country. English asks for no words, and neither does a language the story has
 * no texts in (`System.demo_texts`); a visitor who pays in what the home pays in loads nothing for its money, and one
 * from the home's own city nothing for that.
 */
export async function readStory(s: System): Promise<void> {
  unitsFollow?.();
  regionFollow?.();
  const at = s.demo_cities ? homeCity() : Promise.resolve();
  const [w, m, c] = await Promise.all([readWords(s), at.then(() => readMoney(s)), at.then(() => readThere(s))]);
  // A region chosen in Settings, or come with a language, where another currency is paid with or another unit read:
  // once more, and only once the choice is kept.
  const here = () => `${currencyIn()} ${fahrenheitIn()}`;
  const was = here();
  regionFollow = effect(() => {
    const { country } = formatPrefs.value;
    if (here() !== was) setTimeout(() => keptOwn().country === country && preferredLanguage() === lang.peek() && location.reload());
  });
  there = c?.there;
  money = m?.money;
  words = w?.words;
  if (!w && !m && !c) return;
  let way = c ? c.inTheCity(c.there, c.city, door) : door;
  if (m) {
    const { units } = m.money;
    way = m.inMoney(m.money, way);
    // The catalogue may have been read before this is known to be a demo, or comes later.
    unitsFollow = effect(() => {
      unitTable.value = units(unitTable.value);
    });
  }
  if (w) {
    way = w.inWords(w.words, way);
    useTheirWords(w.words.say);
  }
  useDoor(way);
  tellIn(told);
  if (!w && !m) return;
  const say = words?.say;
  void import('./file').then((f) => f.takeFile({ ...money?.columns, ...(say && { device_name: say }) }), () => undefined);
}

async function readWords(s: System) {
  const tag = lang.peek();
  const has = s.demo_texts;
  /** Another language is read as the page opens: once more, where the story is told in either. */
  let shown = tag;
  effect(() => {
    const now = lang.value;
    if (now === shown) return;
    const other = [shown, now].some((l) => has?.languages.includes(l));
    shown = now;
    // Once the choice is kept (`setLanguage`): where it cannot be, the page stays as it is.
    if (other) setTimeout(() => preferredLanguage() === now && location.reload());
  });
  if (!has?.languages.includes(tag)) return undefined;
  try {
    const r = await fetch(`/api/v1/demo/texts/${tag}?v=${has.version}`, { credentials: 'same-origin', signal: AbortSignal.timeout(WAIT) });
    if (!r.ok) return undefined;
    const [file, { inWords, wordsOf }] = await Promise.all([r.json(), import('./words')]);
    return { words: wordsOf(tag, file), inWords };
  } catch {
    /* it is told in English */
    return undefined;
  }
}

async function readThere(s: System) {
  const city = chosenCity();
  const home = s.demo_cities;
  if (!home || !city || (city.latitude === home.latitude && city.longitude === home.longitude)) return undefined;
  try {
    const { inTheCity, thereIn } = await import('./there');
    return { city, inTheCity, there: thereIn(city, home) };
  } catch {
    /* it stays in London */
    return undefined;
  }
}

async function readMoney(s: System) {
  const currency = currencyIn();
  const home = s.energy?.currency;
  if (!home || currency === home) return undefined;
  try {
    const { inMoney, moneyIn } = await import('./money');
    const own = moneyIn(home, currency, formatLocale());
    return own && { money: own, inMoney };
  } catch {
    /* it stays in the home's own */
    return undefined;
  }
}

/** The demo just refused something: the banner says so for a few seconds, whatever the page shows. */
const refused = signal(false);
let timer: ReturnType<typeof setTimeout> | undefined;
whenDemoRefuses(() => {
  refused.value = true;
  clearTimeout(timer);
  timer = setTimeout(() => (refused.value = false), 8000);
});
// A message at the foot that says the same again goes at once; in a dialog, which covers the banner, it stays.
effect(() => {
  const inDialog = openDialogs.value.length > 0;
  for (const x of toasts.value) if (!inDialog && x.text === t('error.not_in_demo')) closeToast(x.id);
});

/** Loads the page again in a demo that started anew: where it was, or at the home screen where that was a device, a list or a conversation of the one before. */
export const again = () => (/\/(d|cv)_/.test(location.pathname) ? location.assign('/') : location.reload());

// A demo starts itself anew at times, with other devices and lists. A page that did not see it go (a sleeping phone) finds
// out when its connection opens again: it reads the system once more, and loads again when another demo answers.
let since: string | undefined;
effect(() => {
  const now = system.value?.demo_since;
  if (since && now && now !== since) again();
  since ??= now;
});
let opened = false;
effect(() => {
  if (connection.value !== 'open') return;
  if (opened) void readSystem();
  opened = true;
});

/** Where a visitor gets a home of their own. */
const GET = 'https://home-sm.com/download/';

/** The child of the story whom a visitor may look as, the banner's Kids, and the page made for children. */
const CHILD = 'Mia';
const CHILDREN = '/calendar?view=kids';

/** The room above the banner while it stays in view (start.css). */
const GAP = 8;

export function Banner() {
  const s = system.value;
  const box = useRef<HTMLDivElement>(null);
  // What else stays at a page's top (a conversation's name, the bar while arranging) stands under it: --banner-h.
  useEffect(() => {
    const el = box.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const o = new ResizeObserver(() => document.documentElement.style.setProperty('--banner-h', `${el.offsetHeight + GAP}px`));
    o.observe(el);
    return () => {
      o.disconnect();
      document.documentElement.style.removeProperty('--banner-h');
    };
  }, [!!s?.demo]);
  if (!s?.demo) return null;
  const version = s.build.commit ? `${s.version} (${s.build.commit})` : s.version;
  const me = session.value?.person;
  const first = visitors.value[0];
  const child = visitors.value.find((v) => v.name === said(CHILD));
  const other = me && first && me.id !== first.person;
  const open = tour.value.view === 'stops';
  return (
    <div ref={box} class={cx('banner banner-demo', refused.value ? 'tone-warn' : 'tone-info')} role="status" aria-live="polite">
      <Icon name="eye" size={18} />
      <span>
        {refused.value ? t('banner.demo_off') : other ? t('banner.demo_as', { name: me.name }) : t('banner.demo')}
        {refused.value ? (
          <>
            {' '}
            <a href={GET} target="_blank" rel="noopener noreferrer">
              {t('banner.get')}
            </a>
          </>
        ) : (
          <span class="banner-version"> {t('banner.demo_version', { version })}</span>
        )}
      </span>
      {first && child && (
        <Segmented
          label={t('tour.as_title')}
          value={me?.id ?? null}
          options={[
            { value: first.person, label: first.name },
            { value: child.person, label: t('kids.view') },
          ]}
          onChange={(p) => p !== me?.id && seeAs(p, p === child.person ? CHILDREN : '/')}
        />
      )}
      <Button size="sm" aria-expanded={open} onClick={() => setTour({ view: open ? 'closed' : 'stops' })}>
        {t('banner.look_around')}
      </Button>
    </div>
  );
}

/** The tour, while it shows. */
export function TourHere() {
  const shows = tour.value.view !== 'closed';
  const [m, setM] = useState<typeof import('./Tour') | null>(null);
  useEffect(() => {
    // One that fails to load leaves the page as it is: "Look around" asks for it again.
    if (shows && !m) import('./Tour').then(setM, () => setTour({ view: 'closed' }));
  }, [shows]);
  return shows && m ? <m.Tour /> : null;
}
