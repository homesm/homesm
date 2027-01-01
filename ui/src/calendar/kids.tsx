// The Kids view (docs/development/ui.md, "The Calendar tab"), loaded
// when first opened: the tab a child starts in (their Settings › Calendar
// "Start in the Kids view", on by default for a child), a wall panel's start,
// and a view anyone opens from More views. It shows the same items at the
// same levels as every view: a parent's event the child sees at `busy` is
// "Mum is busy" with her picture, and nothing more: someone is named by what
// the children call them (`kids_name`), else by their name, and someone not
// named to the reader (a visitor learns no calendar's people) is "Someone is
// busy". Big tiles, short words, each event in its person's colour,
// no edit buttons (a child changes no events; the core refuses it too):
// - a greeting under a sky that follows the home's day (sunrise, day, dusk,
//   night), with the day, the home's weather as a picture and a hint, and
//   "Read to me" (the browser's voice, or a speaker of the home the person
//   may use);
// - now and next: the event on now, big, in a ring that fills as it goes on,
//   with "a little longer" or "almost done", and "next: 🏊 Swimming in 25
//   minutes"; for each of them away from home (its own place or a zone),
//   what to take there ("Swimming: 🌧️ take an umbrella", forecast.tsx);
// - today as a winding road through the morning, the afternoon and the
//   evening: each event a stepping stone with its icon (its own, else one
//   its title's words suggest), its person's picture and its time on a clock
//   or in words ("after school"); a stone passed gets a star, the one on now
//   glows a few times and the reader's picture stands on it, and the jobs
//   done today show where they were done;
// - "sleeps until" each starred event of the next six weeks, its number big
//   and a moon a night up to two weeks (one on a wall panel);
// - the week as 7 colourful day bubbles with their icons, the weekend in its
//   own tint, a party look on holidays and a cake on birthdays;
// - today's jobs from Lists' chores, ticked here, a star flying to the
//   reader's stars, and a celebration when they are done; confetti on a
//   birthday;
// - the child's four wishes (their parents choose them in People, else the
//   usual four), sent to the people who may change the calendar ("Send to
//   Mum and Dad"), with a paper plane.
// Only transforms and opacity move, each a few times at most and never on
// its own forever (a wall panel is on all day), and nothing at all when the
// device asks for reduced motion; no sounds, no streaks, no counts of what
// is left. A chunk of its own, at most 80 KB with its styles
// (scripts/size-report.mjs); the pictures are emoji from the device's own
// font and our own SVG: nothing is loaded from outside.
import type { ComponentType } from 'preact';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks';
import { request } from '../api/client';
import type { Device } from '../api/types';
import { nowPart, fx, isWeather } from '../controls/weather';
import { Avatar } from '../kit/avatar';
import { Icon } from '../kit/icons';
import { Button, IconButton, SelectField, Segmented, cx } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { type Item, type List, lists } from '../lists/api';
import { doneToday, forToday } from '../lists/todo/words';
import { say } from '../state/commands';
import { errorText } from '../state/errors';
import { devices, useTopics } from '../state/live';
import { colourOf as personColour } from '../state/presence';
import { energyOn, may, people, session, system } from '../state/system';
import { toast } from '../state/toasts';
import { list as joined, textLocale, time, weekday } from '../text/format';
import { t } from '../text/t';
import type { components } from '../api/schema';
import type { Calendar, Items, TimeItem, Wish as WishT, WishTo } from './api';
import { usualWishes, wish as wishApi } from './wishes';
import { type Selection, colourOf as calendarColour, setView, settings, useCalendars, useItems } from './store';
import { addDays, dayOf, firstDay, minuteOf, startOf, today, weekStart } from './time';
import { AwayWeather, emojiOf, hintOf } from './forecast';
import './kids.css';

const Sheet = lazyPart(() => import('./Sheet').then((m) => m.EventSheet));
/** The power hunt, a part of its own (energy/hunt/Hunt.tsx): nothing of it is in this chunk but its card. */
const Hunt = lazyPart(() => import('../energy/hunt/Hunt').then((m) => m.HuntView));

/** The power-down hour's line (energy/PowerDownLine.tsx), a part of its own with its texts: nothing while it loads, nothing when it cannot be loaded. */
function PowerDownLine({ panel }: { panel: boolean }) {
  const [Line, setLine] = useState<ComponentType<{ panel: boolean }> | null>(null);
  useEffect(() => {
    let live = true;
    import('../energy/PowerDownLine').then(
      (m) => live && setLine(() => m.PowerDownLine),
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, []);
  return Line ? <Line panel={panel} /> : null;
}
type HuntMission = components['schemas']['EnergyHunt'];

/** Starred events counted down this far ahead, in days. */
const SLEEPS_AHEAD = 42;
/** Moons drawn for the nights until a starred event, one a night, beside its number; past them, the number alone.
 *  Fewer on a wall panel, where a card shows only the items that fit it whole. */
const MOONS = 14;
const PANEL_MOONS = 7;
/** Starred events counted down at once. */
const SLEEPS_SHOWN = 3;
/** Icons a day's bubble shows, then "+n": fewer on a wall panel, where the road takes the height. */
const BUBBLE_ICONS = 4;
const PANEL_ICONS = 2;
/** The minute a day's afternoon and evening begin. */
const AFTERNOON = 12 * 60;
const EVENING = 18 * 60;
/** "Next: in 25 minutes" within this many minutes, else its time. */
const SOON_MIN = 120;

/** The emoji suggested for titles, once the words are loaded (emoji/words.ts). */
let suggest: ((text: string) => string | undefined) | null = null;

/** Whether the device asks for less motion. */
const still = () => typeof matchMedia !== 'undefined' && matchMedia('(prefers-reduced-motion: reduce)').matches;

/** An event's icon: its own, a holiday's, else one its title's words suggest, else a plain calendar page (a star is the
 *  sign of a starred event, counted down, so it never stands in for an icon). */
function iconOf(it: TimeItem): string {
  if (it.detail === 'busy') return '';
  if (it.icon) return it.icon;
  if (it.kind === 'holiday') return it.holiday?.holiday_kind === 'school' ? '🎒' : '🎉';
  return suggest?.(it.title ?? '') ?? '📅';
}

/** Whose an item is most: its first person, the person its calendar is for, else its owner. */
function whoseOf(it: TimeItem, all: Calendar[]): string | undefined {
  const c = all.find((x) => x.id === it.calendar);
  return it.people?.[0] ?? c?.people?.[0] ?? (c?.owner && c.owner !== 'home' ? c.owner : undefined);
}

/** An item's colour, as a style: its person's, else its calendar's (`--kc`, each with a lighter one in dark mode). */
function toneOf(it: TimeItem, all: Calendar[]): Record<string, string> {
  const who = whoseOf(it, all);
  const p = who ? people.value?.find((x) => x.id === who) : undefined;
  return { '--kc': `var(--k-${p ? personColour(p) : calendarColour(it, all)})` };
}

/** Who someone is in the Kids view: what the children call them ("Mum"), else their name; empty when not named to the reader. */
const nameOf = (id?: string) => {
  const p = id ? people.value?.find((x) => x.id === id) : undefined;
  return p?.kids_name || p?.name || '';
};

/** A busy block: "Amy is busy", with no title. */
const busyText = (it: TimeItem, all: Calendar[]) => t('kids.busy', { name: nameOf(whoseOf(it, all)) || t('kids.someone') });

/** An item's words as a child reads them: its title, or whose busy time it is. */
const titleOf = (it: TimeItem, all: Calendar[]) => (it.detail === 'busy' ? busyText(it, all) : it.title?.trim() || (it.kind === 'holiday' ? t('cal.holiday') : t('cal.untitled')));

/** A time in words for small children: "after breakfast", "after school". */
function inWords(minute: number, school: boolean): string {
  const k =
    minute < 7 * 60
      ? 'early'
      : minute < 8 * 60
        ? 'breakfast'
        : minute < AFTERNOON
          ? 'morning'
          : minute < 13 * 60
            ? 'lunch'
            : minute < 14 * 60
              ? 'after_lunch'
              : minute < EVENING
                ? school
                  ? 'after_school'
                  : 'afternoon'
                : minute < 19 * 60 + 30
                  ? 'evening'
                  : 'bedtime';
  return t(`kids.when_${k}` as 'kids.when_early');
}

/** Nights from today to a day: how many sleeps until it. */
const sleeps = (day: string, from: string) => Math.round((Date.parse(`${day}T12:00:00Z`) - Date.parse(`${from}T12:00:00Z`)) / 86_400_000);
/** The day an item starts on in the zone shown: a whole day's date, a timed one's local day (not its UTC date). */
const dayStarts = (it: TimeItem) => (it.all_day ? it.starts.slice(0, 10) : dayOf(Date.parse(it.starts)));

export type Sky = 'dawn' | 'day' | 'dusk' | 'night';
/**
 * The sky over the greeting at a minute of the home's day: by the home's sunrise and sunset where it has a location
 * (`System.sun`), the morning sun as a sunrise, the last hour of light and the evening after it as dusk; else by the clock.
 */
function skyAt(minute: number, sun?: { up: boolean; changes?: string }, now = Date.now()): Sky {
  if (sun) {
    const left = sun.changes ? (Date.parse(sun.changes) - now) / 60_000 : Infinity;
    if (sun.up) return left <= 75 ? 'dusk' : minute < 10 * 60 ? 'dawn' : 'day';
    return left <= 60 ? 'dawn' : minute >= 12 * 60 && minute < 20 * 60 ? 'dusk' : 'night';
  }
  return minute < 6 * 60 || minute >= 21 * 60 ? 'night' : minute < 9 * 60 ? 'dawn' : minute < 17 * 60 ? 'day' : 'dusk';
}

/** How far on the event on now is, in words: "just started", "a little longer", "almost done". */
function howFar(part: number, left: number): string {
  if (left < 10 * 60_000 || part >= 0.85) return t('kids.almost_done');
  return part < 0.2 ? t('kids.just_started') : t('kids.a_while');
}

/** The home's weather now: its picture, temperature and a hint, from the first weather service the home has. */
function weather(): { icon: string; temp?: number; hint: string } | null {
  const d = (devices.value ?? []).find(isWeather);
  if (!d) return null;
  const part = nowPart(d, 'weather');
  const temp = fx(d, part, 'weather', 'temperature') as number | undefined;
  const cond = String(fx(d, part, 'weather', 'condition') ?? '');
  return { icon: emojiOf(cond, fx(d, part, 'weather', 'daylight')), temp, hint: hintOf({ condition: cond, temperature_min: temp, temperature_max: temp }) };
}

/** The voices of the home a person may use, each with a player: for "Read to me" on a speaker. */
function speakers(): { value: string; label: string; voice: Device; part: string; on: { device: string; part: string } }[] {
  const all = devices.value ?? [];
  const player = all.flatMap((d) => d.parts.filter((p) => p.capabilities.some((c) => c.capability === 'media_playback' && !!c.features?.includes('play_url')) && may('control', { device: d.id })).map((p) => ({ d, p })));
  const out = [];
  for (const v of all)
    for (const p of v.parts)
      if (p.capabilities.some((c) => c.capability === 'speech') && may('control', { device: v.id }))
        for (const pl of player) out.push({ value: `${v.id} ${pl.d.id} ${pl.p.id}`, label: pl.d.name, voice: v, part: p.id, on: { device: pl.d.id, part: pl.p.id } });
  return out;
}

/** A star that flies from a job to the reader's stars, a small burst where it lands; only transforms and opacity move. */
function flyStar(from: Element, to: Element, landed: () => void) {
  const a = from.getBoundingClientRect();
  const b = to.getBoundingClientRect();
  const star = bit('kids-flying', '⭐', a.left + a.width / 2, a.top + a.height / 2);
  const dx = b.left + b.width / 2 - (a.left + a.width / 2);
  const dy = b.top + b.height / 2 - (a.top + a.height / 2);
  const go = star.animate(
    [
      { transform: 'translate(0, 0) scale(1) rotate(0)', opacity: 1 },
      { transform: `translate(${dx * 0.4}px, ${dy * 0.4 - 110}px) scale(2.2) rotate(160deg)`, opacity: 1, offset: 0.5 },
      { transform: `translate(${dx}px, ${dy}px) scale(0.7) rotate(360deg)`, opacity: 0.9 },
    ],
    { duration: 950, easing: 'cubic-bezier(.45,0,.25,1)' },
  );
  go.onfinish = () => {
    star.remove();
    burst(to);
    landed();
  };
}

/** A few sparks out of an element, once. */
function burst(at: Element) {
  const r = at.getBoundingClientRect();
  for (let i = 0; i < 10; i++) {
    const s = bit('kids-spark', i % 2 ? '✨' : '⭐', r.left + r.width / 2, r.top + r.height / 2);
    const a = (i / 10) * 2 * Math.PI;
    const d = 38 + (i % 3) * 14;
    s.animate(
      [
        { transform: 'translate(0, 0) scale(0.3)', opacity: 1 },
        { transform: `translate(${Math.cos(a) * d}px, ${Math.sin(a) * d}px) scale(1)`, opacity: 0 },
      ],
      { duration: 700, easing: 'cubic-bezier(.2,.8,.2,1)' },
    ).onfinish = () => s.remove();
  }
}

/** A loose picture over the page, centred on a point. */
function bit(cls: string, text: string, x: number, y: number): HTMLElement {
  const s = document.createElement('span');
  s.className = cls;
  s.textContent = text;
  s.setAttribute('aria-hidden', 'true');
  s.style.left = `${x}px`;
  s.style.top = `${y}px`;
  document.body.appendChild(s);
  return s;
}

/** Whether this browser can fly a star: it measures and animates elements, and the device allows motion. */
const canFly = () => !still() && typeof Element !== 'undefined' && typeof Element.prototype.animate === 'function';

/** A paper plane of our own, for a wish sent. */
const Plane = ({ class: cls }: { class?: string }) => (
  <svg class={cx('kids-plane', cls)} viewBox="0 0 48 48" aria-hidden="true">
    <path d="M45 4 3 21l14 6z" class="kids-plane-a" />
    <path d="M45 4 17 27l9 15z" class="kids-plane-b" />
    <path d="m17 27 2 12 7 3z" class="kids-plane-c" />
  </svg>
);

/** The ring of the event on now: how much of it has gone, in its person's colour. */
function Ring({ part, icon }: { part: number; icon: string }) {
  const r = 44;
  const len = 2 * Math.PI * r;
  return (
    <span class="kids-ring">
      <svg viewBox="0 0 100 100" aria-hidden="true">
        <circle cx="50" cy="50" r={r} class="kids-ring-track" />
        <circle cx="50" cy="50" r={r} class="kids-ring-fill" style={{ strokeDasharray: len, strokeDashoffset: len * (1 - Math.min(1, Math.max(0, part))) }} />
      </svg>
      <span class="kids-ring-icon" aria-hidden="true">
        {icon}
      </span>
    </span>
  );
}

/**
 * On a wall panel, the items of a card that fit it whole, since a half one looks broken: measured with all of them drawn,
 * again when the card's size or the number of items changes (the card itself may come only with its items), and one
 * fewer while the last one shown does not fit (the head may grow with "+n more" in it). The others wait behind "+n more",
 * which shows the next ones in their turn, starting with those that hold the item `focus` (a part of the day: what is on
 * now). Anywhere else every item shows.
 */
function useFit(on: boolean, count: number, focus = -1) {
  const card = useRef<HTMLElement>(null);
  const [fit, setFit] = useState<number | null>(null);
  const [page, setPage] = useState(0);
  /** The card's size when it was measured. */
  const at = useRef('');
  useEffect(() => {
    setFit(null);
    setPage(0);
  }, [on, count]);
  useLayoutEffect(() => {
    const el = card.current;
    if (!on || !el || typeof el.getBoundingClientRect !== 'function' || typeof el.querySelectorAll !== 'function') return;
    const box = el.getBoundingClientRect();
    const end = box.bottom - parseFloat(getComputedStyle(el).paddingBottom || '0') + 0.5;
    const items = [...el.querySelectorAll('[data-fit]')];
    if (fit === null) {
      at.current = `${Math.round(box.width)}x${Math.round(box.height)}`;
      setFit(Math.max(1, items.filter((n) => n.getBoundingClientRect().bottom <= end).length));
    } else if (fit > 1 && fit < count && items.some((n) => n.getBoundingClientRect().bottom > end)) setFit(fit - 1);
  });
  useEffect(() => {
    const el = card.current;
    if (!on || !el || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(() => {
      const b = el.getBoundingClientRect();
      if (at.current && `${Math.round(b.width)}x${Math.round(b.height)}` !== at.current) {
        at.current = '';
        setFit(null);
      }
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [on, count > 0]);
  const n = on && fit !== null && fit < count ? fit : count;
  const pages = Math.max(1, Math.ceil(count / n));
  const from = ((page + (focus > 0 ? Math.floor(focus / n) : 0)) % pages) * n;
  return {
    card,
    shown: (i: number) => i >= from && i < from + n,
    more:
      n < count ? (
        <button type="button" class="kids-more" onClick={() => setPage((p) => p + 1)}>
          {t('kids.more', { count: count - Math.min(n, count - from) })}
        </button>
      ) : null,
  };
}

/** Today's jobs from Lists' chores, for the person (on a wall panel, everyone's), read once for the card and the road. */
function useJobs(me?: string) {
  const [mine, setMine] = useState<{ list: List; items: Item[] }[] | null>(null);
  const read = () =>
    lists
      .all()
      .then((ls) => Promise.all(ls.filter((l) => l.kind === 'chores').map((l) => lists.get(l.id))))
      .then((ls) => setMine(ls.map((list) => ({ list, items: (list.items ?? []).filter((it) => forToday(it) && (!me || !it.for?.length || it.for.includes(me))) }))))
      .catch(() => setMine([]));
  useEffect(() => void read(), [me]);
  return { mine, setMine, read };
}
type Jobs = ReturnType<typeof useJobs>;

/** Today's jobs, ticked here with their stars: a star flies to the reader's stars, and a celebration when all are done. */
function JobsCard({ jobs, me, panel, onAllDone }: { jobs: Jobs; me?: string; panel: boolean; onAllDone: () => void }) {
  const { mine, setMine, read } = jobs;
  const count = useRef<HTMLSpanElement>(null);
  /** The stars shown while one flies: those before it, so that the new count comes with it. */
  const [hold, setHold] = useState<number | null>(null);
  const [pop, setPop] = useState(0);
  const all = (mine ?? []).flatMap((m) => m.items.map((it) => ({ list: m.list, it })));
  // A panel with no room for all shows first those with one still to do.
  const fits = useFit(
    panel,
    all.length,
    all.findIndex(({ it }) => !(it.done || doneToday(it))),
  );
  if (!mine?.some((m) => m.items.length)) return null;
  const stars = me ? mine.reduce((n, m) => n + (m.list.stars?.[me] ?? 0), 0) : 0;
  const tick = (l: List, it: Item, on: boolean, from: Element | null) => {
    const was = mine;
    const next = mine.map((m) => (m.list.id !== l.id ? m : { ...m, items: m.items.map((x) => (x.id === it.id ? { ...x, done: on && !x.repeat, done_at: on ? new Date().toISOString() : undefined } : x)) }));
    setMine(next);
    if (on && it.stars && from && canFly()) {
      if (me && count.current) {
        setHold(stars);
        flyStar(from, count.current, () => {
          setHold(null);
          setPop((n) => n + 1);
        });
      } else burst(from);
    }
    // A chore for one person is theirs, also when ticked on a wall panel.
    lists.change(l.id, it.id, { done: on, ...(it.for?.length === 1 ? { who: it.for[0] } : {}) }).then(
      () => {
        if (on && next.every((m) => m.items.every((x) => doneToday(x) || x.done))) onAllDone();
        void read();
      },
      (e) => {
        setMine(was);
        setHold(null);
        toast({ tone: 'warn', text: errorText(e) });
      },
    );
  };
  const shown = hold ?? stars;
  return (
    <section class="kids-card kids-jobs" data-part="jobs" ref={fits.card}>
      <h2 class="kids-h">
        <span>
          <span aria-hidden="true">🧹</span> {t('kids.jobs')}
        </span>
        {fits.more}
        {me && (
          <span key={pop} ref={count} class={cx('kids-stars', pop > 0 && 'is-pop')}>
            <span aria-hidden="true">⭐</span>
            {shown > 0 && (
              <b class="num" aria-hidden="true">
                {shown}
              </b>
            )}
            {/* Words a screen reader says, the picture and the number being hidden from it. */}
            <span class="visually-hidden">{t('kids.stars', { count: shown })}</span>
          </span>
        )}
      </h2>
      <ul class="kids-job-list">
        {all.map(({ list, it }, i) => {
          if (!fits.shown(i)) return null;
          const done = doneToday(it) || it.done;
          return (
            <li key={it.id} data-fit>
              <button type="button" class={cx('kids-job', done && 'is-done')} aria-pressed={done} onClick={(e) => tick(list, it, !done, (e.currentTarget as Element).querySelector?.('.kids-job-stars') ?? null)}>
                <span class="kids-job-box" aria-hidden="true">
                  {done && <Icon name="check" size={26} />}
                </span>
                <span class="kids-job-icon" aria-hidden="true">
                  {it.icon ?? suggest?.(it.text) ?? '🧹'}
                </span>
                <span class="grow">{it.text}</span>
                {!!it.stars && (
                  <span class="kids-job-stars">
                    <span aria-hidden="true">⭐ {it.stars}</span>
                    <span class="visually-hidden">{t('kids.stars', { count: it.stars })}</span>
                  </span>
                )}
              </button>
            </li>
          );
        })}
      </ul>
    </section>
  );
}

/** Wishes: the child's four, a big picture tile each, sent to the people who may change the calendar; what came of it said
 *  with what the children call them where the core names them, and a paper plane. On a wall panel the card first asks which
 *  child wishes, one picture each, and then offers that child's four. */
function Wish({ calendar, panel, me }: { calendar?: Calendar; panel: boolean; me: string }) {
  const [pick, setPick] = useState<number | null>(null);
  const [who, setWho] = useState<string | null>(null);
  const [sent, setSent] = useState<{ count: number; to?: string[]; others?: number; what: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const [wishes, setWishes] = useState<WishT[]>(usualWishes);
  /** Whom a wish would go to now, for the Send button. */
  const [goesTo, setGoesTo] = useState<WishTo | null>(null);
  // Whose four: the child picked on a panel, else the person's own; a parent chose them, else the usual four.
  const whose = panel ? who : me;
  useEffect(() => {
    let live = true;
    setGoesTo(null);
    if (calendar)
      void wishApi.to(calendar.id, panel ? (who ?? undefined) : undefined).then(
        (r) => live && setGoesTo(r),
        () => undefined,
      );
    return () => void (live = false);
  }, [calendar?.id, panel, who]);
  useEffect(() => {
    let live = true;
    setPick(null);
    setWishes(usualWishes());
    if (whose && people.value?.find((p) => p.id === whose)?.child)
      void wishApi.read(whose).then(
        (r) => live && r.wishes && setWishes(r.wishes),
        () => undefined,
      );
    return () => void (live = false);
  }, [whose]);
  if (!calendar) return null;
  const kids = panel ? (people.value ?? []).filter((p) => p.child) : [];
  const to = toWhom(goesTo);
  const send = async () => {
    const w = pick === null ? undefined : wishes[pick];
    if (!w || busy) return;
    setBusy(true);
    try {
      const r = await request<{ count: number; to?: string[]; others?: number }>('POST', '/calendar/wish', { calendar: calendar.id, title: w.text, icon: w.icon, ...(who ? { who } : {}) });
      setSent({ count: r.count, to: r.to, others: r.others, what: `${w.icon} ${w.text}` });
      setPick(null);
      setWho(null);
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <section class="kids-card kids-wish" data-part="wish">
      <h2 class="kids-h">
        <span>
          <span aria-hidden="true">💭</span> {t('kids.wish')}
        </span>
      </h2>
      {kids.length > 0 && (
        <div class="kids-wishers" role="group" aria-label={t('kids.wish_who')}>
          <span class="kids-label">{t('kids.wish_who')}</span>
          {kids.map((p) => (
            <button type="button" key={p.id} class={cx('kids-wisher', who === p.id && 'is-on')} aria-pressed={who === p.id} onClick={() => setWho(who === p.id ? null : p.id)}>
              <Avatar id={p.id} name={p.name} colour={p.colour} status={false} />
              <span class="kids-wisher-name">{p.name}</span>
            </button>
          ))}
        </div>
      )}
      <div class="kids-wishes" role="group" aria-label={t('kids.wish')}>
        {wishes.map((w, i) => (
          <button type="button" key={i} class={cx('kids-wish-pick', pick === i && 'is-on')} aria-pressed={pick === i} onClick={() => setPick(pick === i ? null : i)}>
            <span class="kids-wish-icon" aria-hidden="true">
              {w.icon}
            </span>
            <span class="kids-wish-name">{w.text}</span>
            {pick === i && <Icon name="check" size={20} class="kids-wish-tick" />}
          </button>
        ))}
      </div>
      {/* Never disabled, so that a keyboard keeps its place on it after sending: without a wish chosen, or while one goes, it does nothing. */}
      <Button variant="primary" size="lg" class="kids-send" aria-disabled={pick === null || busy} aria-busy={busy || undefined} onClick={() => void send()}>
        {to ? (
          <span class="kids-send-who" aria-hidden="true">
            {(goesTo?.to ?? []).slice(0, 3).map((id) => {
              const p = people.value?.find((x) => x.id === id);
              return p ? <Avatar key={id} id={id} name={p.name} colour={p.colour} size="sm" status={false} /> : null;
            })}
          </span>
        ) : (
          <Plane />
        )}
        {to ? t('kids.wish_send_to', { who: to }) : t('kids.wish_send')}
      </Button>
      {/* There from the start and empty until a wish is sent, so that a screen reader says what comes into it. */}
      <p class="kids-said" role="status">
        {sent && (
          <>
            <Plane class="is-flying" />
            <span>{saidOf(sent)}</span>
          </>
        )}
      </p>
    </section>
  );
}

/** Whether the Kids view shows the power hunt's card: while a mission runs, or when it ended and waits for the stars of
 *  those who took part. */
export const huntShows = (m: HuntMission | null): m is HuntMission =>
  !!m && (m.state === 'running' || (m.state === 'ended' && !m.stars && (m.team ?? 0) > 0));

/** How often the power hunt's card and the hunt read the mission again while shown. */
const HUNT_EVERY_MS = 60_000;

/** Calls `f` every `ms` while the page is shown, none while it is hidden, and once when it is shown again after `ms`
 *  passed, as the app's other timers do. */
function useEvery(ms: number, f: () => void) {
  const fn = useRef(f);
  fn.current = f;
  useEffect(() => {
    let last = Date.now();
    const go = () => {
      if (document.hidden) return;
      last = Date.now();
      fn.current();
    };
    const timer = setInterval(go, ms);
    const shownAgain = () => {
      if (!document.hidden && Date.now() - last >= ms) go();
    };
    document.addEventListener('visibilitychange', shownAgain);
    return () => {
      clearInterval(timer);
      document.removeEventListener('visibilitychange', shownAgain);
    };
  }, [ms]);
}

/** The power hunt's card, which holds the mission for the hunt it opens: read as the card is drawn, when the
 *  hunt opens and closes, and every 60 s while either is shown (paused while the page is hidden), so that a card put on
 *  the keep-on list loses its switch and an ended mission shows as ended; the hunt reads it on its cards' changes. */
export function HuntEntry({ panel }: { panel: boolean }) {
  const [m, setM] = useState<HuntMission | null>(null);
  const [open, setOpen] = useState(false);
  const read = () => request<HuntMission>('GET', '/energy/hunt').then(setM, () => undefined);
  useEffect(() => void read(), []);
  useEvery(HUNT_EVERY_MS, () => void read());
  if (!m) return null;
  if (!huntShows(m)) return open ? <Hunt panel={panel} mission={m} onMission={setM} onClose={() => setOpen(false)} /> : null;
  return (
    <section class="kids-card kids-hunt" data-part="hunt">
      <h2 class="kids-h">
        <span>
          <span aria-hidden="true">⚡</span> {t('kids.hunt')}
        </span>
      </h2>
      <p>{t(m.state === 'running' ? 'kids.hunt_on' : 'kids.hunt_done')}</p>
      <Button
        variant="primary"
        size="lg"
        class="kids-send"
        onClick={() => {
          setOpen(true);
          void read();
        }}
      >
        {t('kids.hunt_go')}
      </Button>
      {open && (
        <Hunt
          panel={panel}
          mission={m}
          onMission={setM}
          onClose={() => {
            setOpen(false);
            void read();
          }}
        />
      )}
    </section>
  );
}

/** Who a wish goes to, by what the children call them ("Mum and Dad"), only where the core named each of them and the
 *  reader knows them all. */
function toWhom(to: WishTo | null): string | null {
  const names = (to?.to ?? []).map(nameOf).filter((n) => !!n);
  return to && to.count > 0 && names.length === to.count ? joined(names) : null;
}

/** What came of a wish, in the words of its reader: who got it where the reader knows them all; else that it is sent. */
function saidOf(sent: WishTo & { what: string }): string {
  if (!sent.count) return t('kids.wish_nobody');
  const who = toWhom(sent);
  return who ? t('kids.wish_sent', { who, what: sent.what, count: sent.count }) : t('kids.wish_sent_some', { what: sent.what });
}

/** "3 sleeps until", its number big, wherever the language puts it ("noch 3-mal schlafen bis"). */
function SleepsUntil({ n }: { n: number }) {
  const words = t('kids.sleeps_until', { count: n });
  const num = String(n);
  const at = words.indexOf(num);
  if (at < 0) return <span>{words}</span>;
  return (
    <span>
      {words.slice(0, at)}
      <b class="kids-sleep-n num">{num}</b>
      {words.slice(at + num.length)}
    </span>
  );
}

/** Confetti for a moment, once: a birthday, every job done. None with reduced motion. */
function Confetti({ text }: { text: string }) {
  const colours = ['#ff5d8f', '#ffc23d', '#4aa3ff', '#3fc98a', '#b07cff', '#ff8a3d'];
  return (
    <div class="kids-confetti" role="status">
      {!still() && (
        <span class="kids-confetti-bits" aria-hidden="true">
          {Array.from({ length: 42 }, (_, i) => {
            const style = { left: `${(i * 37 + 11) % 100}%`, '--d': `${(i % 7) * 0.09}s`, '--x': `${((i * 53) % 160) - 80}px`, '--r': `${((i * 97) % 720) - 360}deg`, '--t': `${2.2 + (i % 5) * 0.35}s` };
            return i % 3 ? (
              <i key={i} class="is-paper" style={{ ...style, '--kc': colours[i % colours.length]! }} />
            ) : (
              <i key={i} style={style}>
                {['🎉', '⭐', '🎈', '✨', '🎊'][i % 5]}
              </i>
            );
          })}
        </span>
      )}
      <span class="kids-confetti-text">{text}</span>
    </div>
  );
}

/** One stop of the road: a part's signpost, an event's stepping stone, or a job done today. */
type Stop = { sign: 'morning' | 'afternoon' | 'evening'; icon: string; empty: boolean } | { it: TimeItem; mark?: 'done' | 'now' | 'next' } | { job: Item; at: number };

/** A smooth line through points, curving between them as a road does. */
function roadLine(p: { x: number; y: number }[]): string {
  const r = (n: number) => Math.round(n * 10) / 10;
  return p.map((q, i) => (i === 0 ? `M${r(q.x)} ${r(q.y)}` : `C${r(p[i - 1]!.x)} ${r((p[i - 1]!.y + q.y) / 2)} ${r(q.x)} ${r((p[i - 1]!.y + q.y) / 2)} ${r(q.x)} ${r(q.y)}`)).join('');
}

/** The road drawn under the stops: measured from where they stand, again whenever its box changes size. */
function useRoad(wrap: { current: HTMLElement | null }, deps: unknown[]) {
  const [geo, setGeo] = useState<{ w: number; h: number; all: string; done: string; here?: { x: number; y: number } } | null>(null);
  const measure = () => {
    const el = wrap.current;
    if (!el || typeof el.getBoundingClientRect !== 'function' || typeof el.querySelectorAll !== 'function') return;
    const box = el.getBoundingClientRect();
    const pts = [...el.querySelectorAll<HTMLElement>('[data-road]')].map((n) => {
      const r = n.getBoundingClientRect();
      return { x: r.left - box.left + r.width / 2, y: r.top - box.top + r.height / 2, k: n.dataset.road ?? '' };
    });
    if (pts.length < 2) return setGeo(null);
    const now = pts.findIndex((p) => p.k === 'now');
    const last = pts.map((p) => p.k).lastIndexOf('past');
    const next = pts.findIndex((p, i) => i > last && (p.k === 'next' || p.k === 'later'));
    let here: { x: number; y: number } | undefined;
    let done: { x: number; y: number }[] = pts.slice(0, Math.max(now, last) + 1);
    // With nothing on now, the reader stands on the road between what was and what comes next.
    if (now < 0 && pts.some((p) => p.k === 'past' || p.k === 'next' || p.k === 'later')) {
      const a = pts[last] ?? pts[Math.max(0, next - 1)]!;
      const b = next >= 0 ? pts[next]! : { x: a.x, y: a.y + 56 };
      here = { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 };
      done = last >= 0 ? [...done, here] : [];
    }
    const g = { w: Math.round(box.width), h: Math.round(box.height), all: roadLine(pts), done: done.length > 1 ? roadLine(done) : '', here };
    setGeo((was) => (JSON.stringify(was) === JSON.stringify(g) ? was : g));
  };
  useLayoutEffect(measure);
  useEffect(() => {
    const el = wrap.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(() => measure());
    ro.observe(el);
    return () => ro.disconnect();
  }, deps);
  return geo;
}

/** The Kids view: for a child the whole tab; on a wall panel its start (`panel`); for anyone from More views, under the
 *  tab's rows, whose chips choose what it shows (`sel`). */
export function KidsView({ all, onAll, panel, sel }: { all: Calendar[]; onAll?: () => void; panel?: boolean; sel?: Selection }) {
  const me = session.value?.person.id ?? '';
  // The reader is greeted by their own name.
  const myName = people.value?.find((p) => p.id === me)?.name || session.value?.person.name || '';
  const todayIs = today();
  const [clock, setClock] = useState(Date.now());
  const [ready, setReady] = useState(!!suggest);
  const [open, setOpen] = useState<TimeItem | null>(null);
  const [weekAt, setWeekAt] = useState(0);
  /** The day the path shows: today, or a day bubble tapped. */
  const [pathDay, setPathDay] = useState<string | null>(null);
  const [party, setParty] = useState<string | null>(null);
  const [voice, setVoice] = useState('');
  const first = firstDay();
  const weekFrom = weekStart(todayIs, first);
  const read = useItems(startOf(weekFrom), startOf(addDays(todayIs, SLEEPS_AHEAD)), sel ?? { calendars: [], people: [] });
  // The home's devices and the weather's readings, also when the tab opens straight here (a child's tablet, a panel).
  const sky = (devices.value ?? []).find(isWeather);
  useTopics('devices', sky && `values:${sky.id}`);
  const words = (settings().kids_times ?? (settings().kids ? 'words' : 'clock')) === 'words';
  const jobs = useJobs(panel ? undefined : me);
  useEffect(() => {
    if (!suggest) void import('../emoji/words').then((m) => ((suggest = m.iconFor), setReady(true)));
    // The ring, now and next, the sky and a panel's clock follow the clock: once a minute, just after the minute turns,
    // so that the clock never shows the minute before. Each wait is worked out again, so none drifts.
    let tick: ReturnType<typeof setTimeout>;
    const next = () => {
      tick = setTimeout(
        () => {
          setClock(Date.now());
          next();
        },
        60_000 - (Date.now() % 60_000) + 50,
      );
    };
    next();
    return () => clearTimeout(tick);
  }, []);
  const items = useMemo(() => (read.items ?? []).filter((it) => it.status !== 'cancelled' && !it.declined), [read.items]);
  const on = (day: string) => items.filter((it) => (it.all_day ? it.starts.slice(0, 10) <= day && (it.ends || it.starts).slice(0, 10) >= day : dayOf(Date.parse(it.starts)) === day));
  const todays = on(todayIs);
  const timedOn = (day: string) =>
    on(day)
      .filter((it) => !it.all_day && it.kind === 'event')
      .sort((a, b) => Date.parse(a.starts) - Date.parse(b.starts));
  const timed = timedOn(todayIs);
  const shownDay = pathDay ?? todayIs;
  const pathItems = shownDay === todayIs ? timed : timedOn(shownDay);
  const mine = (it: TimeItem) => it.detail !== 'busy';
  const now = timed.find((it) => mine(it) && Date.parse(it.starts) <= clock && clock < Date.parse(it.ends));
  const next = timed.find((it) => mine(it) && Date.parse(it.starts) > clock);
  const busyNow = timed.filter((it) => !mine(it) && Date.parse(it.starts) <= clock && clock < Date.parse(it.ends));
  /** Whether a day is a school day for the words of its times ("after school"): school in it, and no school holidays. */
  const schoolOn = (list: TimeItem[]) => list.some((it) => iconOf(it) === '🏫') && !list.some((it) => it.holiday?.holiday_kind === 'school');
  const school = schoolOn(todays);
  const schoolShown = shownDay === todayIs ? school : schoolOn(on(shownDay));
  // A birthday today: the reader's own ("Happy birthday, Mia!"), else whose it is ("It's Leo's birthday!"), else its title.
  const cake = todays.find((it) => mine(it) && iconOf(it) === '🎂');
  const cakeFor = cake?.people?.length === 1 ? cake.people[0] : undefined;
  const birthday = !cake
    ? ''
    : !panel && cakeFor === me
      ? t('kids.birthday_mine', { name: myName })
      : cakeFor && nameOf(cakeFor)
        ? t('kids.birthday_of', { name: nameOf(cakeFor) })
        : t('kids.birthday_today', { what: titleOf(cake, all) });
  useEffect(() => {
    if (birthday && ready) setParty(birthday);
  }, [birthday, ready]);
  useEffect(() => {
    if (!party) return;
    const x = setTimeout(() => setParty(null), 5000);
    return () => clearTimeout(x);
  }, [party]);
  const starred = items
    .filter((it) => it.star && mine(it) && dayStarts(it) >= todayIs)
    .filter((it, i, l) => l.findIndex((x) => x.event === it.event) === i)
    .slice(0, SLEEPS_SHOWN);
  const sleepsFit = useFit(!!panel, starred.length);
  const target = all.find((c) => c.source === 'homesm' && c.owner === 'home') ?? all.find((c) => c.source === 'homesm');
  const w = weather();
  const minutes = (at: string) => Math.max(1, Math.round((Date.parse(at) - clock) / 60_000));
  const whenNext = (it: TimeItem) => (minutes(it.starts) <= SOON_MIN ? t('kids.in_minutes', { count: minutes(it.starts) }) : words ? inWords(minuteOf(Date.parse(it.starts)), school) : time(Date.parse(it.starts)));
  const minute = minuteOf(clock);
  const heaven = skyAt(minute, system.value?.sun, clock);

  /** The day read aloud: "Today: school, then swimming at 17:00." */
  const sayText = (list: TimeItem[]) => {
    const parts = list.filter(mine).map((it) => (words ? `${it.title ?? ''} ${inWords(minuteOf(Date.parse(it.starts)), school)}` : t('kids.say_at', { what: it.title ?? '', time: time(Date.parse(it.starts)) })));
    return parts.length ? t('kids.say_today', { list: parts.join(t('kids.say_then')) }) : t('kids.say_free');
  };
  const speak = async () => {
    const s = speakers().find((x) => x.value === voice);
    if (s) {
      // Everyone in the room hears a speaker: the day as the core lets a speaker say it (no personal calendar
      // unless its owner allows it, a home calendar only as the household sees it, nothing private).
      const q = new URLSearchParams({ from: new Date(startOf(todayIs)).toISOString(), to: new Date(startOf(addDays(todayIs, 1))).toISOString(), layers: 'events', speaker: 'true' });
      const heard = await request<Items>('GET', `/calendar/items?${q}`).then(
        (r) => r.items.filter((it) => !it.all_day && it.status !== 'cancelled' && !it.declined && dayOf(Date.parse(it.starts)) === todayIs),
        () => null,
      );
      if (heard) void say(s.voice, { part: s.part, text: sayText(heard), on: [s.on] });
      return;
    }
    const text = sayText(timed);
    if (typeof speechSynthesis === 'undefined') return;
    speechSynthesis.cancel();
    const u = new SpeechSynthesisUtterance(text);
    u.lang = textLocale().replace(/-u-.*/, '');
    speechSynthesis.speak(u);
  };
  const voices = speakers();
  const avatarOf = (id: string, size?: 'sm' | 'md' | 'lg', cls?: string) => {
    const p = people.value?.find((x) => x.id === id);
    // Initials from the real name ("A" for Amy), so that Mum and Mia differ by more than colour; the words say "Mum".
    return p ? <Avatar key={id} id={id} name={p.name} colour={p.colour} size={size} status={false} class={cls} /> : null;
  };

  const greet = (
    <section class="kids-card kids-hello" data-sky={heaven} data-part="hello">
      <span class="kids-sky" aria-hidden="true">
        <i class="kids-sun" />
        <i class="kids-cloud" />
        <i class="kids-cloud is-small" />
      </span>
      {panel ? <span class="kids-clock num">{time(clock)}</span> : <Avatar id={me} name={myName} colour={people.value?.find((p) => p.id === me)?.colour} size="lg" status={false} />}
      <span class="kids-hello-text">
        <b>{panel ? t('kids.hello_all') : t('kids.hello', { name: myName })}</b>
        <span>{t('kids.today_is', { day: new Intl.DateTimeFormat(textLocale(), { weekday: 'long', day: 'numeric', month: 'long', timeZone: 'UTC' }).format(new Date(`${todayIs}T12:00:00Z`)) })}</span>
      </span>
      <span class="kids-hello-acts">
        {w && (
          <span class="kids-weather">
            <span aria-hidden="true">{w.icon}</span>
            {w.temp !== undefined && <b class="num">{Math.round(w.temp)}°</b>}
            <span>{w.hint}</span>
          </span>
        )}
        {voices.length > 0 && <SelectField label={t('kids.read_on')} hideLabel value={voice} onValue={setVoice} options={[{ value: '', label: t('kids.read_here') }, ...voices.map((v) => ({ value: v.value, label: v.label }))]} />}
        <Button variant="primary" size="lg" icon="volume" class="kids-read" onClick={() => void speak()}>
          {t('kids.read')}
        </Button>
      </span>
    </section>
  );

  const part = now ? (clock - Date.parse(now.starts)) / (Date.parse(now.ends) - Date.parse(now.starts)) : 0;
  const nowCard = (
    <section class="kids-card kids-now" data-part="now" style={now ? toneOf(now, all) : undefined}>
      {now ? (
        <div class="kids-now-main">
          <Ring part={part} icon={iconOf(now)} />
          <span class="kids-now-text">
            <span class="kids-label">{t('kids.now')}</span>
            <b class="kids-now-title">{titleOf(now, all)}</b>
            <span class="kids-now-left">
              <span aria-hidden="true">⏳</span> {howFar(part, Date.parse(now.ends) - clock)}
            </span>
            {!words && <span class="kids-now-until">{t('kids.until', { time: time(Date.parse(now.ends)) })}</span>}
            <span class="kids-now-who">{(now.people ?? []).map((id) => avatarOf(id, 'md'))}</span>
          </span>
        </div>
      ) : (
        <div class="kids-now-main is-free">
          <Ring part={next ? 1 - minutes(next.starts) / SOON_MIN : 0} icon="🌈" />
          <span class="kids-now-text">
            <span class="kids-label">{t('kids.now')}</span>
            <b class="kids-now-title">{t('kids.free')}</b>
          </span>
        </div>
      )}
      {busyNow.map((it) => (
        <p class="kids-busy-now" key={it.occurrence}>
          {avatarOf(whoseOf(it, all) ?? '', 'sm')}
          {t('kids.busy_now', { name: nameOf(whoseOf(it, all)) || t('kids.someone') })}
        </p>
      ))}
      {next && (
        <button type="button" class="kids-next" style={toneOf(next, all)} onClick={() => setOpen(next)}>
          <span class="kids-label">{t('kids.next')}</span>
          <span class="kids-next-icon" aria-hidden="true">
            {iconOf(next)}
          </span>
          <b>{titleOf(next, all)}</b>
          <span>{whenNext(next)}</span>
        </button>
      )}
      {now && <AwayWeather it={now} title={titleOf(now, all)} />}
      {next && <AwayWeather it={next} title={titleOf(next, all)} />}
    </section>
  );

  // The road: each part's signpost, then its stones in time, the jobs done today where they were done.
  const doneJobs = shownDay === todayIs ? (jobs.mine ?? []).flatMap((m) => m.items.filter((x) => x.done_at && (doneToday(x) || x.done)).map((job) => ({ job, at: Date.parse(job.done_at!) }))) : [];
  const parts: ['morning' | 'afternoon' | 'evening', string, number, number][] = [
    ['morning', '🌅', 0, AFTERNOON],
    ['afternoon', '☀️', AFTERNOON, EVENING],
    ['evening', '🌙', EVENING, 24 * 60],
  ];
  const stops: Stop[] = [];
  for (const [k, icon, from, to] of parts) {
    const inPart = (m: number) => m >= from && m < to;
    const here: Stop[] = [
      ...pathItems.filter((it) => inPart(minuteOf(Date.parse(it.starts)))).map((it): Stop => ({ it, mark: it === now ? 'now' : it === next ? 'next' : shownDay === todayIs && Date.parse(it.ends) <= clock ? 'done' : undefined })),
      ...doneJobs.filter((j) => inPart(minuteOf(j.at))),
    ].sort((a, b) => ('it' in a ? Date.parse(a.it.starts) : 'job' in a ? a.at : 0) - ('it' in b ? Date.parse(b.it.starts) : 'job' in b ? b.at : 0));
    stops.push({ sign: k, icon, empty: !here.length }, ...here);
  }
  // Where each stop stands on a wide road: two columns, each stop a row below the one before, on the other side.
  let row = 1;
  let side = 1;
  const free = [1, 1];
  const placed = stops.map((s) => {
    if ('sign' in s) {
      const r = Math.max(row, ...free);
      row = r + (s.empty ? 2 : 1);
      free[0] = free[1] = row;
      return { row: r, col: 0 };
    }
    const r = Math.max(row, free[side - 1]!);
    free[side - 1] = r + 2;
    row = r + 1;
    const col = side;
    side = 3 - side;
    return { row: r, col };
  });
  // A wall panel shows the day as its three parts side by side, each a column of stops: whole ones only, what is on now
  // first, and "+n more" for the rest.
  const groups = parts.map(([k, icon]) => {
    const at = stops.findIndex((x) => 'sign' in x && x.sign === k);
    const list: { s: Stop; i: number }[] = [];
    for (let j = at + 1; j < stops.length && !('sign' in stops[j]!); j++) list.push({ s: stops[j]!, i: j });
    const focus = list.findIndex(({ s: x }) => 'it' in x && x.mark === 'now');
    return { k, icon, list, focus: focus >= 0 ? focus : list.findIndex(({ s: x }) => 'it' in x && x.mark === 'next') };
  });
  const fitMorning = useFit(!!panel, groups[0]!.list.length, groups[0]!.focus);
  const fitAfternoon = useFit(!!panel, groups[1]!.list.length, groups[1]!.focus);
  const fitEvening = useFit(!!panel, groups[2]!.list.length, groups[2]!.focus);
  const partFits = [fitMorning, fitAfternoon, fitEvening];
  const walker = panel ? (now?.people?.[0] ?? (now && whoseOf(now, all))) : me;
  const road = useRef<HTMLDivElement>(null);
  const geo = useRoad(road, [shownDay]);
  useEffect(() => {
    // On a wall panel the path scrolls in its card: it shows what is on now or next.
    if (!panel || shownDay !== todayIs) return;
    const card = road.current?.parentElement;
    const at = road.current?.querySelector?.('[data-road="now"], [data-road="next"]');
    if (!card || !at || card.scrollHeight <= card.clientHeight) return;
    card.scrollTop += at.getBoundingClientRect().top - card.getBoundingClientRect().top - card.clientHeight / 3;
  }, [panel, shownDay, now?.occurrence, next?.occurrence, !!geo]);

  /** A stop as a list item: a job done today, or an event's stepping stone; `at` places it on the road. */
  const stopItem = (s: Stop, at: Record<string, string | number>, side: number, fit?: boolean) => {
    if ('sign' in s) return null;
    if ('job' in s)
      return (
        <li key={s.job.id} class={cx('kids-stop', 'is-job', 'is-done', side === 1 ? 'is-left' : 'is-right')} style={at} data-fit={fit || undefined}>
          <span class="kids-stop-in">
            <span class="kids-stone" data-road="past" aria-hidden="true">
              {s.job.icon ?? suggest?.(s.job.text) ?? '🧹'}
              <span class="kids-stone-star">⭐</span>
            </span>
            <span class="kids-stop-text">
              <b>{s.job.text}</b>
              <span>{words ? inWords(minuteOf(s.at), schoolShown) : time(s.at)}</span>
            </span>
          </span>
        </li>
      );
    const it = s.it;
    const busy = it.detail === 'busy';
    const who = whoseOf(it, all);
    const p = people.value?.find((x) => x.id === who);
    const when = words ? inWords(minuteOf(Date.parse(it.starts)), schoolShown) : time(Date.parse(it.starts));
    const onRoad = s.mark === 'done' ? 'past' : (s.mark ?? (shownDay === todayIs ? 'later' : 'stop'));
    return (
      <li key={it.occurrence} class={cx('kids-stop', s.mark && `is-${s.mark}`, busy && 'is-busy', side === 1 ? 'is-left' : 'is-right')} style={{ ...at, ...toneOf(it, all) }} data-fit={fit || undefined}>
        <button type="button" class="kids-stop-in" onClick={() => setOpen(it)}>
          <span class="kids-stone" data-road={onRoad}>
            {busy && p ? <Avatar id={p.id} name={p.name} colour={p.colour} status={false} class="kids-stone-face" /> : <span aria-hidden="true">{busy ? '👤' : iconOf(it)}</span>}
            {!busy && p && <Avatar id={p.id} name={p.name} colour={p.colour} size="sm" status={false} class="kids-stone-who" />}
            {s.mark === 'done' && (
              <span class="kids-stone-star" aria-hidden="true">
                ⭐
              </span>
            )}
            {s.mark === 'now' && walker && <span class="kids-walker">{avatarOf(walker, 'md')}</span>}
          </span>
          <span class="kids-stop-text">
            {s.mark && s.mark !== 'done' && <span class="kids-stop-mark">{t(`kids.${s.mark}` as 'kids.now')}</span>}
            <b>{titleOf(it, all)}</b>
            <span>
              {!words && <Icon name="clock" size={16} />}
              {it.all_day ? t('cal.all_day') : when}
            </span>
            {s.mark === 'done' && <span class="visually-hidden">{t('kids.done')}</span>}
          </span>
        </button>
      </li>
    );
  };

  /** A wall panel's day: morning, afternoon and evening side by side, each with only the stops that fit it whole. */
  const panelDay = (
    <div class="kids-parts">
      {groups.map((g, n) => {
        const fit = partFits[n]!;
        return (
          <section key={g.k} class={cx('kids-part', `is-${g.k}`)} aria-label={t(`kids.part_${g.k}` as 'kids.part_morning')}>
            <h3 class="kids-part-h">
              <span aria-hidden="true">{g.icon}</span> {t(`kids.part_${g.k}` as 'kids.part_morning')}
            </h3>
            {g.list.length ? (
              <ol class="kids-part-stops" ref={fit.card as unknown as { current: HTMLOListElement | null }}>
                {g.list.map(({ s }, j) => (fit.shown(j) ? stopItem(s, {}, 2, true) : null))}
              </ol>
            ) : (
              <p class="kids-road-empty">{t('kids.nothing')}</p>
            )}
            {fit.more}
          </section>
        );
      })}
    </div>
  );

  const path = (
    <section class="kids-card kids-path" data-part="path">
      <div class="kids-h">
        <h2>{shownDay === todayIs ? t('kids.today') : new Intl.DateTimeFormat(textLocale(), { weekday: 'long', day: 'numeric', month: 'long', timeZone: 'UTC' }).format(new Date(`${shownDay}T12:00:00Z`))}</h2>
        {shownDay !== todayIs && (
          <Button size="sm" onClick={() => setPathDay(null)}>
            {t('cal.today')}
          </Button>
        )}
        <Segmented
          label={t('kids.times')}
          value={words ? 'words' : 'clock'}
          options={[
            { value: 'clock', label: t('kids.times_clock'), icon: 'clock' },
            { value: 'words', label: t('kids.times_words') },
          ]}
          onChange={(v) => setView((x) => ({ ...x, settings: { ...x.settings, kids_times: v } }))}
        />
      </div>
      {panel ? (
        panelDay
      ) : (
        <div class="kids-road-scroll">
          <div class="kids-road-wrap" ref={road}>
            {geo && (
              <svg class="kids-road-line" width={geo.w} height={geo.h} viewBox={`0 0 ${geo.w} ${geo.h}`} aria-hidden="true">
                <path d={geo.all} class="kids-road-bed" />
                {geo.done && <path d={geo.done} class="kids-road-done" />}
                <path d={geo.all} class="kids-road-dots" />
              </svg>
            )}
            <ol class="kids-road">
              {stops.map((s, i) => {
                const at = { '--row': placed[i]!.row, '--col': placed[i]!.col, '--wave': [0, 1, 2, 1][i % 4]! };
                if ('sign' in s)
                  return [
                    <li key={s.sign} class={cx('kids-sign', `is-${s.sign}`)} style={at}>
                      <h3 data-road="sign">
                        <span aria-hidden="true">{s.icon}</span> {t(`kids.part_${s.sign}` as 'kids.part_morning')}
                      </h3>
                    </li>,
                    s.empty && (
                      <li key={`${s.sign}-empty`} class="kids-road-empty" style={{ '--row': placed[i]!.row + 1 }}>
                        {t('kids.nothing')}
                      </li>
                    ),
                  ];
                return stopItem(s, at, placed[i]!.col);
              })}
            </ol>
            {geo?.here && shownDay === todayIs && walker && (
              <span class="kids-walker is-free" style={{ left: `${geo.here.x}px`, top: `${geo.here.y}px` }} aria-hidden="true">
                {avatarOf(walker, 'md')}
              </span>
            )}
          </div>
        </div>
      )}
    </section>
  );

  const sleepsCard = starred.length > 0 && (
    <section class="kids-card kids-sleeps" data-part="sleeps" ref={sleepsFit.card}>
      <span class="kids-stars-sky" aria-hidden="true" />
      <h2 class="kids-h">
        <span>
          <span aria-hidden="true">🌙</span> {t('kids.sleeps')}
        </span>
        {sleepsFit.more}
      </h2>
      {starred.map((it, i) => {
        if (!sleepsFit.shown(i)) return null;
        const n = sleeps(dayStarts(it), todayIs);
        return (
          <button type="button" key={it.event} class="kids-sleep" data-fit onClick={() => setOpen(it)}>
            <span class="kids-sleep-icon" aria-hidden="true">
              {iconOf(it)}
            </span>
            <span class="kids-sleep-text">
              {n === 0 ? <b class="kids-sleep-today">{t('kids.today_bang')}</b> : <SleepsUntil n={n} />}
              <b>{it.title}</b>
              {n > 0 && n <= (panel ? PANEL_MOONS : MOONS) && (
                <span class="kids-moons" aria-hidden="true">
                  {Array.from({ length: n }, (_, i) => (
                    <i key={i}>🌙</i>
                  ))}
                </span>
              )}
            </span>
          </button>
        );
      })}
    </section>
  );

  const from = addDays(weekFrom, weekAt * 7);
  const most = panel ? PANEL_ICONS : BUBBLE_ICONS;
  const week = (
    <section class="kids-card kids-week" data-part="week">
      <div class="kids-h">
        <h2>
          <span aria-hidden="true">🗓️</span>{' '}
          {weekAt === 0
            ? t('kids.week')
            : weekAt === 1
              ? t('kids.next_week')
              : new Intl.DateTimeFormat(textLocale(), { day: 'numeric', month: 'short', timeZone: 'UTC' }).formatRange(new Date(`${from}T12:00:00Z`), new Date(`${addDays(from, 6)}T12:00:00Z`))}
        </h2>
        <span class="cluster">
          <IconButton icon="left" label={t('cal.earlier')} disabled={weekAt <= 0} onClick={() => setWeekAt(weekAt - 1)} />
          <IconButton icon="right" label={t('cal.later')} disabled={weekAt >= 4} onClick={() => setWeekAt(weekAt + 1)} />
        </span>
      </div>
      <div class="kids-days">
        {Array.from({ length: 7 }, (_, i) => addDays(from, i)).map((d) => {
          const these = on(d).filter(mine);
          const holiday = these.find((it) => it.kind === 'holiday');
          const noSchool = holiday?.holiday?.holiday_kind === 'school';
          const wd = (new Date(`${d}T12:00:00Z`).getUTCDay() + 6) % 7;
          const icons = [...new Set(these.map(iconOf))];
          const cake = icons.includes('🎂');
          return (
            // A tap shows that day's path.
            <button
              type="button"
              key={d}
              aria-pressed={d === shownDay}
              onClick={() => setPathDay(d === todayIs ? null : d)}
              class={cx(
                'kids-day',
                `is-wd${wd}`,
                wd >= 5 && 'is-weekend',
                d === todayIs && 'is-today',
                d === shownDay && 'is-shown',
                d < todayIs && 'is-past',
                holiday && !noSchool && 'is-party',
                noSchool && wd < 5 && 'is-break',
                cake && 'is-birthday',
              )}
            >
              {(cake || (holiday && !noSchool)) && (
                <span class="kids-day-badge" aria-hidden="true">
                  {cake ? '🎂' : '🎉'}
                </span>
              )}
              <span class={cx('kids-day-name', d === todayIs && t('cal.today').length > 8 && 'is-long')}>{d === todayIs ? t('cal.today') : weekday(wd, 'short')}</span>
              <b class="num">{Number(d.slice(8))}</b>
              <span class="kids-day-icons" aria-label={these.map((it) => titleOf(it, all)).join(', ')}>
                {icons.slice(0, most).map((x) => (
                  <i key={x}>{x}</i>
                ))}
                {icons.length > most && <small class="num">+{icons.length - most}</small>}
              </span>
              {noSchool && wd < 5 && <span class="kids-day-tag">{t('kids.no_school')}</span>}
            </button>
          );
        })}
      </div>
    </section>
  );

  const jobsCard = <JobsCard jobs={jobs} me={panel ? undefined : me} panel={!!panel} onAllDone={() => setParty(t('kids.all_done', { name: panel ? '' : myName }))} />;
  const onWall = !!panel || !!people.value?.find((p) => p.id === me)?.panel;
  const wish = <Wish calendar={target} me={me} panel={onWall} />;
  const hunt = (
    <>
      {/* The power hunt and the power-down hour only while energy is on in the home: they read nothing while it is off. */}
      {energyOn.value && <HuntEntry panel={onWall} />}
      {energyOn.value && <PowerDownLine panel={onWall} />}
    </>
  );
  return (
    <div class={cx('page', 'kids-page', panel && 'is-panel', still() && 'is-still')}>
      {greet}
      {/* Until the jobs are read too, so that Now does not jump from the whole width to half of it. */}
      {read.items === null || jobs.mine === null ? (
        <div aria-busy="true" />
      ) : panel ? (
        <div class="kids-columns">
          <div class="stack">
            {nowCard}
            {sleepsCard}
          </div>
          <div class="stack">
            {path}
            {week}
          </div>
          <div class="stack">
            {jobsCard}
            {hunt}
            {wish}
          </div>
        </div>
      ) : (
        <>
          <div class="kids-two">
            <div class="stack">
              {nowCard}
              {sleepsCard}
            </div>
            <div class="stack">
              {jobsCard}
              {hunt}
            </div>
          </div>
          {path}
          {week}
          {wish}
        </>
      )}
      {onAll && (
        <p class="kids-all">
          <button type="button" class="link" onClick={onAll}>
            {t('kids.all_views')}
          </button>
        </p>
      )}
      {party && <Confetti text={party} />}
      {open && <Sheet item={open} all={all} onClose={() => setOpen(null)} />}
    </div>
  );
}

/** A wall panel's start on the Kids view (Settings › Wall panels): at the level of the person it is signed in as. */
export function KidsPanel() {
  const { all, view } = useCalendars();
  if (!all || !view) return <div class="page" aria-busy="true" />;
  return <KidsView all={all} panel />;
}

export { dayStarts, iconOf, inWords, skyAt, sleeps, titleOf as kidsTitle };
