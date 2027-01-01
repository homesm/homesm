// The calendar's pieces of the rule editor (docs/contracts/rules.md,
// "Calendars in rules"), a chunk of its own loaded when a rule first shows a
// calendar trigger or an event step: the trigger "A calendar event" (its
// moment, the calendars it watches, and its filters as cards of their own:
// people, tags, place, whole days or timed, busy, status, words in the
// title, the events rules made, and what a moment that passed while the hub
// was off does); the steps that add, change and remove an event (HomeSM's
// own calendars first; "find or add"; filled in from an event as a
// template); when a step's event starts, said in
// words; and "When would it fire in the next 14 days" with "Try with this
// event", which runs the rule dry and writes nothing.
import { signal } from '@preact/signals';
import { useEffect, useState } from 'preact/hooks';
import { request } from '../api/client';
import type { components } from '../api/schema';
import { Button, Spinner } from '../kit/kit';
import { errorText } from '../state/errors';
import { people } from '../state/system';
import { clockDate, isoDuration, isoText, list as listOf, time, timeOfDay } from '../text/format';
import { t, type Key } from '../text/t';
import { EMPTY, fillIds, get, isEmpty, set, slug, type Node, type Path } from './doc';
import { withoutLoose } from './flowstate';
import { personName } from './home';
import { pick } from './pick';
import { askExpr, askTextWithValues, partsOfTextArg, Sentence, textShown, type Part } from './say';
import { dirty, doc, edit, replace, rules } from './state';
import { printExpr } from './text';
import './calendar.css';

type S = components['schemas'];
type Calendar = S['Calendar'];
type Moments = S['RuleMoments'];
type Moment = Moments['moments'][number];
type TimeItem = S['TimeItem'];

/** The moments of an event, which a step may change or remove it at, and which "Try with this event" plays. */
export const EVENT_MOMENTS = ['starts', 'ends', 'day', 'reminder', 'added', 'changed', 'removed'];
const MOMENTS = [...EVENT_MOMENTS, 'busy', 'free', 'day_type'];
const DAY_TYPES = ['workday', 'weekend', 'school_holiday', 'half_day', 'public_holiday', 'day_off', 'vacation'];
const FIELDS = ['title', 'starts', 'ends', 'all_day', 'place', 'people', 'tags', 'status', 'busy', 'notes', 'repeat', 'reminders'];
const STATUS = ['confirmed', 'tentative', 'cancelled'];
/** Limits of the rule schema (rules.md, "Limits"). */
const MAX_CALENDARS = 20;
const MAX_WORDS = 10;
const MAX_TAGS = 10;
const MAX_CATCH_UP = 120;
const PREVIEW_DAYS = 14;
/** How far ahead calendar triggers plan: the calendar index's horizon, in days. */
const HORIZON_DAYS = 37;

// ------------------------------------------------------------------ the calendars

/** The calendars the person sees (`GET /calendars`), read once while the editor shows a calendar piece; the sentences name them once they are in. */
let read: Promise<Calendar[]> | null = null;
const known = signal<Calendar[]>([]);
export function calendarsList(): Promise<Calendar[]> {
  read ??= request<Calendar[]>('GET', '/calendars').then(
    (l) => (known.value = l),
    () => {
      read = null;
      return [];
    },
  );
  return read;
}

/** A calendar's name; a holiday layer's as the tab says it ("Holidays · Bavaria", "School holidays · Bavaria"). */
function calName(id: string): string {
  const c = known.value.find((x) => x.id === id);
  if (!c) return id.startsWith('holidays:') ? t('cal.layer', { name: id.slice(9) }) : id;
  return c.source === 'holidays' ? t(c.school ? 'cal.school_layer' : 'cal.layer', { name: c.name }) : c.name;
}

const calsText = (ids: string[] | undefined) => (ids?.length ? listOf(ids.map(calName), 'disjunction') : t('ed.cal_every'));

const slot = (text: string, go?: () => void, empty?: boolean): Part => ({ text, go, empty });

/** The calendar triggers of the rule that fire for an event (not busy, free or the day's type). */
export const eventTriggers = () => ((doc.peek().when as Node[] | undefined) ?? []).filter((x) => x.kind === 'calendar' && EVENT_MOMENTS.includes(x.moment));

// ------------------------------------------------------------------ the trigger

/** What happens, as the moment's slot says it. */
function momentText(tr: Node): string {
  if (tr.moment === 'day') return t(tr.of === 'ends' ? 'ed.cal_m_ends' : 'ed.cal_m_starts');
  return t(`ed.cal_m_${tr.moment ?? 'starts'}` as Key);
}

/** When it fires, around the moment: "30 min before", "exactly then", "the day before, at 19:00". */
function whenSlotText(tr: Node): string {
  if (tr.moment === 'day') {
    const d = (tr.day as number | undefined) ?? -1;
    const at = timeOfDay((tr.at as string | undefined) ?? '19:00');
    return d === 0 ? t('ed.cal_day_same', { time: at }) : d === 1 ? t('ed.cal_day_after', { time: at }) : d === -1 ? t('ed.cal_day_before', { time: at }) : t('ed.cal_days_before', { count: -d, time: at });
  }
  const off = tr.offset as string | undefined;
  if (!off) return t('ed.cal_off_exact');
  return t(off.startsWith('-') ? 'ed.cal_off_before' : 'ed.cal_off_after', { time: isoText(off.replace('-', '')) });
}

/** A moment in a line of the preview: "starts · 15 min before", "the day before, at 19:00". */
function momentLine(tr: Node): string {
  if (tr.moment === 'day') return whenSlotText(tr);
  if (tr.moment === 'starts' || tr.moment === 'ends') return `${momentText(tr)} · ${whenSlotText(tr)}`;
  return momentText(tr);
}

/** Asks which moment: an event starts or ends, a day around it, its reminder, it is added, changed or removed; a person becomes busy or free; the day's type changes. */
export async function askMoment(p: Path) {
  const tr = get(doc.peek(), p) as Node;
  const v = await pick<string>({ kind: 'list', title: t('ed.cal_which_moment'), current: tr.moment, items: MOMENTS.map((m) => ({ label: t(`ed.cal_pick_${m}` as Key), data: m, group: EVENT_MOMENTS.includes(m) ? undefined : t('ed.cal_group_people') })) });
  if (!v || v === tr.moment) return;
  // What the new moment takes; the calendars and an event's filters stay.
  const keep: Node = { id: tr.id, kind: 'calendar', moment: v };
  const ev = EVENT_MOMENTS.includes(v);
  for (const k of ['calendars', 'catch_up']) if (tr[k] !== undefined && v !== 'day_type') keep[k] = tr[k];
  if (ev && EVENT_MOMENTS.includes(tr.moment)) for (const k of ['events', 'people', 'tags', 'place', 'all_day', 'busy', 'status', 'words', 'skip']) if (tr[k] !== undefined) keep[k] = tr[k];
  if ((v === 'busy' || v === 'free' || v === 'day_type') && tr.person) keep.person = tr.person;
  if (v === 'starts' || v === 'ends') keep.offset = tr.moment === 'starts' || tr.moment === 'ends' ? tr.offset : '-PT15M';
  if (v === 'day') Object.assign(keep, { of: 'starts', day: -1, at: '19:00' });
  edit(p, keep);
  if (v === 'busy' || v === 'free') await askPerson(p, true);
}

/** Before or after the moment: a list of the usual, or another time. */
async function askOffset(p: Path) {
  const tr = get(doc.peek(), p) as Node;
  const usual = ['', '-PT5M', '-PT15M', '-PT30M', '-PT1H', '-PT2H', '-P1D', 'PT15M', 'PT1H'];
  const v = await pick<string>({
    kind: 'list',
    title: t('ed.offset'),
    current: tr.offset ?? '',
    items: [...usual.map((o) => ({ label: whenSlotText({ offset: o || undefined }), data: o })), { label: t('ed.cal_offset_other'), data: 'other' }],
  });
  if (v === undefined) return;
  let off: string | undefined = v || undefined;
  if (v === 'other') {
    off = await pick<string>({ kind: 'duration', title: t('ed.offset'), value: tr.offset, negative: true });
    if (off === undefined) return;
  }
  edit([...p, 'offset'], off);
}

/** The day around the event (30 before to the day after) and the time on it. */
async function askDay(p: Path) {
  const tr = get(doc.peek(), p) as Node;
  const days = [-7, -3, -2, -1, 0, 1];
  const d = await pick<number | 'other'>({
    kind: 'list',
    title: t('ed.cal_which_day'),
    current: tr.day ?? -1,
    items: [...days.map((n) => ({ label: whenSlotText({ moment: 'day', day: n, at: tr.at }).replace(/,.*$/, ''), data: n })), { label: t('ed.cal_day_other'), data: 'other' as const }],
  });
  if (d === undefined) return;
  let day = d;
  if (d === 'other') {
    const n = await pick<Node>({ kind: 'number', title: t('ed.cal_days_before_title'), value: -(tr.day ?? -1), min: -1, max: 30, integer: true });
    if (!n) return;
    day = -n.number;
  }
  const at = await pick<string>({ kind: 'time', title: t('ed.at_time'), value: tr.at ?? '19:00' });
  if (!at) return;
  edit(p, { ...get(doc.peek(), p), day, at });
}

/** Of its start or its end, for a day around the event; else what the moment is. */
async function askOf(p: Path) {
  const tr = get(doc.peek(), p) as Node;
  if (tr.moment !== 'day') return askMoment(p);
  const v = await pick<string>({ kind: 'list', title: t('ed.cal_which_moment'), current: tr.of ?? 'starts', items: ['starts', 'ends'].map((x) => ({ label: t(`ed.cal_m_${x}` as Key), data: x })) });
  if (v) edit([...p, 'of'], v === 'starts' ? undefined : v);
}

/** The calendars it watches: every one the rule may read, or some, holiday layers among them. */
export async function askCalendars(at: Path, layers = true) {
  const all = await calendarsList();
  const items = all.filter((c) => layers || c.source !== 'holidays').map((c) => ({ label: calName(c.id), sub: c.source === 'holidays' ? undefined : c.level !== 'full' ? t(`cal.level_${c.level}` as Key) : undefined, data: c.id }));
  const v = await pick<string[]>({ kind: 'many', title: t('ed.cal_which_calendars'), items, current: (get(doc.peek(), at) as string[] | undefined) ?? [], none: t('ed.cal_every_hint') });
  if (v) edit(at, v.length ? v.slice(0, MAX_CALENDARS) : undefined);
}

/** Whose time or day: a person (busy and free need one), or the home (the day's type). */
async function askPerson(p: Path, needed = false) {
  const tr = get(doc.peek(), p) as Node;
  const items = [...(needed ? [] : [{ label: t('ed.cal_the_home'), data: '' }]), ...(people.value ?? []).map((x) => ({ label: x.name, data: x.id }))];
  const v = await pick<string>({ kind: 'list', title: t('ed.who'), items, current: tr.person ?? '' });
  if (v !== undefined) edit([...p, 'person'], v || undefined);
}

/** The sentence of a calendar trigger. */
export function calTrigger(tr: Node, p: Path): Part[] {
  void calendarsList();
  const cals = slot(calsText(tr.calendars), () => void askCalendars([...p, 'calendars']));
  if (tr.moment === 'busy' || tr.moment === 'free') {
    const out: Part[] = [t('ed.when'), slot(tr.person ? personName(tr.person) : t('ed.choose'), () => void askPerson(p, true), !tr.person), slot(t(`ed.cal_m_${tr.moment}` as Key), () => void askMoment(p)), t('ed.cal_in_these'), cals];
    if (tr.gap)
      out.push(
        slot(t('ed.cal_gap', { time: isoText(tr.gap) }), async () => {
          const v = await pick<string>({ kind: 'duration', title: t('ed.cal_gap_title'), value: tr.gap });
          if (v !== undefined) edit([...p, 'gap'], v === 'PT0S' ? undefined : v);
        }),
      );
    return out;
  }
  if (tr.moment === 'day_type')
    return [
      t('ed.cal_daytype_when'),
      slot(tr.person ? personName(tr.person) : t('ed.cal_the_home'), () => void askPerson(p)),
      slot(t('ed.cal_m_day_type'), () => void askMoment(p)),
      slot(tr.to ? t('ed.cal_daytype_to', { type: t(`ed.days_${tr.to}` as Key) }) : t('ed.cal_daytype_any'), async () => {
        const v = await pick<string>({ kind: 'list', title: t('ed.cal_daytype_title'), current: tr.to ?? '', items: [{ label: t('ed.cal_daytype_any'), data: '' }, ...DAY_TYPES.map((d) => ({ label: t(`ed.days_${d}` as Key), data: d }))] });
        if (v !== undefined) edit([...p, 'to'], v || undefined);
      }),
    ];
  const out: Part[] = [t('ed.cal_when_event'), cals, slot(momentText(tr), () => void askOf(p))];
  if (tr.moment === 'starts' || tr.moment === 'ends') out.push(slot(whenSlotText(tr), () => void askOffset(p)));
  if (tr.moment === 'day') out.push(slot(whenSlotText(tr), () => void askDay(p)));
  if (tr.moment === 'changed') out.push(slot(tr.fields?.length ? t('ed.cal_fields', { fields: listOf((tr.fields as string[]).map((f) => t(`ed.cal_f_${f}` as Key)), 'disjunction') }) : t('ed.cal_any_change'), () => void askFields(p)));
  return out;
}

async function askFields(p: Path) {
  const tr = get(doc.peek(), p) as Node;
  const v = await pick<string[]>({ kind: 'many', title: t('ed.cal_fields_title'), items: FIELDS.map((f) => ({ label: t(`ed.cal_f_${f}` as Key), data: f })), current: tr.fields ?? [], none: t('ed.cal_any_change') });
  if (v) edit([...p, 'fields'], v.length ? v : undefined);
}

// ------------------------------------------------------------------ the trigger's filters

/** Words typed with commas between them, as a list. */
const wordsOf = (s: string, max: number, len: number) =>
  [...new Set(s.split(',').map((x) => x.trim().slice(0, len)).filter(Boolean))].slice(0, max);

/** One filter: its sentence, and how it is taken away (back to what holds without it). */
export interface Filter {
  key: string;
  parts: Part[];
  remove: () => void;
}

/** The filters a calendar trigger has, each a card of its own; an event's moments only. */
export function calFilters(tr: Node, p: Path): Filter[] {
  if (!EVENT_MOMENTS.includes(tr.moment)) return [];
  const out: Filter[] = [];
  const drop = (k: string) => () => edit([...p, k], undefined);
  if (tr.people?.length) out.push({ key: 'people', parts: [t('ed.cal_only_for'), slot(listOf((tr.people as string[]).map(personName), 'disjunction'), () => void askFilter(p, 'people'))], remove: drop('people') });
  if (tr.tags?.length) out.push({ key: 'tags', parts: [t('ed.cal_only_tagged'), slot(listOf((tr.tags as string[]).map((x) => `#${x}`), 'disjunction'), () => void askFilter(p, 'tags'))], remove: drop('tags') });
  if (tr.place) out.push({ key: 'place', parts: [t('ed.cal_only_place'), slot(t('ed.quote', { text: tr.place }), () => void askFilter(p, 'place'))], remove: drop('place') });
  if (typeof tr.all_day === 'boolean') out.push({ key: 'all_day', parts: [slot(t(tr.all_day ? 'ed.cal_whole_days' : 'ed.cal_timed'), () => edit([...p, 'all_day'], !tr.all_day))], remove: drop('all_day') });
  if (typeof tr.busy === 'boolean') out.push({ key: 'busy', parts: [slot(t(tr.busy ? 'ed.cal_busy_only' : 'ed.cal_free_only'), () => edit([...p, 'busy'], !tr.busy))], remove: drop('busy') });
  if (tr.status?.length) out.push({ key: 'status', parts: [t('ed.cal_only_status'), slot(listOf((tr.status as string[]).map((x) => t(`ed.cal_status_${x}` as Key)), 'disjunction'), () => void askFilter(p, 'status'))], remove: drop('status') });
  if (tr.words?.words?.length)
    out.push({
      key: 'words',
      parts: [
        t('ed.cal_title_has'),
        slot(t(`ed.cal_words_${tr.words.match}` as Key), () => void askFilter(p, 'match')),
        slot(listOf((tr.words.words as string[]).map((w) => t('ed.quote', { text: w })), tr.words.match === 'all' ? 'conjunction' : 'disjunction'), () => void askFilter(p, 'words')),
      ],
      remove: drop('words'),
    });
  if (tr.skip && tr.skip !== 'this_rule') out.push({ key: 'skip', parts: [slot(t(`ed.cal_skip_${tr.skip}` as Key), () => void askFilter(p, 'skip'))], remove: drop('skip') });
  if (tr.catch_up)
    out.push({
      key: 'catch_up',
      parts: [t('ed.cal_after_restart'), slot(tr.catch_up.policy === 'skip' ? t('ed.cal_catch_skip') : t('ed.cal_catch_late', { time: isoText(tr.catch_up.within ?? 'PT15M') }), () => void askFilter(p, 'catch_up'))],
      remove: drop('catch_up'),
    });
  return out;
}

/** The filters that can still be added, for the card's menu. */
export function filterChoices(tr: Node): { label: Key; key: string }[] {
  if (!EVENT_MOMENTS.includes(tr.moment)) return tr.moment === 'day_type' ? [] : [{ label: 'ed.cal_add_gap', key: 'gap' }];
  const all: [string, Key][] = [
    ['people', 'ed.cal_add_people'],
    ['tags', 'ed.cal_add_tags'],
    ['words', 'ed.cal_add_words'],
    ['place', 'ed.cal_add_place'],
    ['all_day', 'ed.cal_add_all_day'],
    ['busy', 'ed.cal_add_busy'],
    ['status', 'ed.cal_add_status'],
    ['skip', 'ed.cal_add_skip'],
    ['catch_up', 'ed.cal_add_catch_up'],
  ];
  return all.filter(([k]) => tr[k] === undefined).map(([key, label]) => ({ key, label }));
}

/** Asks for one filter's value: who, which tags, which words and how they match, the place, which status, whose events to skip, what a moment missed does. */
export async function askFilter(p: Path, key: string) {
  const tr = get(doc.peek(), p) as Node;
  const at = [...p, key];
  switch (key) {
    case 'people': {
      const v = await pick<string[]>({ kind: 'many', title: t('ed.cal_add_people'), items: (people.value ?? []).map((x) => ({ label: x.name, data: x.id })), current: tr.people ?? [] });
      if (v) edit(at, v.length ? v.slice(0, 10) : undefined);
      return;
    }
    case 'tags': {
      const v = await pick<string>({ kind: 'text', title: t('ed.cal_add_tags'), value: ((tr.tags as string[] | undefined) ?? []).join(', '), hint: t('ed.cal_commas') });
      if (v !== undefined) edit(at, wordsOf(v.replace(/#/g, ''), MAX_TAGS, 32).length ? wordsOf(v.replace(/#/g, ''), MAX_TAGS, 32) : undefined);
      return;
    }
    case 'place': {
      const v = await pick<string>({ kind: 'text', title: t('ed.cal_add_place'), value: tr.place ?? '' });
      if (v !== undefined) edit(at, v.trim().slice(0, 200) || undefined);
      return;
    }
    case 'all_day':
      return edit(at, true);
    case 'busy':
      return edit(at, true);
    case 'status': {
      const v = await pick<string[]>({ kind: 'many', title: t('ed.cal_add_status'), items: STATUS.map((x) => ({ label: t(`ed.cal_status_${x}` as Key), data: x })), current: tr.status ?? ['confirmed', 'tentative'] });
      if (v) edit(at, v.length ? v : undefined);
      return;
    }
    case 'match': {
      const v = await pick<string>({ kind: 'list', title: t('ed.cal_add_words'), current: tr.words?.match, items: ['any', 'all', 'none'].map((m) => ({ label: t(`ed.cal_words_${m}` as Key), data: m })) });
      if (v) edit([...p, 'words', 'match'], v);
      return;
    }
    case 'words': {
      const v = await pick<string>({ kind: 'text', title: t('ed.cal_add_words'), value: ((tr.words?.words as string[] | undefined) ?? []).join(', '), hint: t('ed.cal_commas') });
      if (v === undefined) return;
      const words = wordsOf(v, MAX_WORDS, 50);
      edit(at, words.length ? { match: tr.words?.match ?? 'any', words } : undefined);
      return;
    }
    case 'skip': {
      const v = await pick<string>({ kind: 'list', title: t('ed.cal_add_skip'), current: tr.skip ?? 'this_rule', items: ['this_rule', 'any_rule', 'none'].map((x) => ({ label: t(`ed.cal_skip_${x}` as Key), data: x })) });
      if (v) edit(at, v === 'this_rule' ? undefined : v);
      return;
    }
    case 'catch_up': {
      const v = await pick<string>({ kind: 'list', title: t('ed.cal_after_restart'), current: tr.catch_up?.policy ?? 'late', items: [{ label: t('ed.cal_catch_skip'), data: 'skip' }, { label: t('ed.cal_catch_late_pick'), data: 'late' }] });
      if (!v) return;
      if (v === 'skip') return edit(at, { policy: 'skip' });
      const n = await pick<Node>({ kind: 'number', title: t('ed.cal_catch_within'), value: Math.round((tr.catch_up?.within ? parseInt(String(tr.catch_up.within).replace(/\D/g, ''), 10) : 15) || 15), unit: 'min', min: 1, max: MAX_CATCH_UP, integer: true });
      if (n) edit(at, { policy: 'late', within: `PT${n.number}M` });
      return;
    }
    case 'gap': {
      const v = await pick<string>({ kind: 'duration', title: t('ed.cal_gap_title'), value: tr.gap ?? 'PT15M' });
      if (v !== undefined) edit(at, v === 'PT0S' ? undefined : v);
      return;
    }
  }
}

/** The filters under a calendar trigger's sentence, each with a way to take it away. */
export function Filters({ tr, p }: { tr: Node; p: Path }) {
  const list = calFilters(tr, p);
  if (!list.length) return null;
  return (
    <div class="ecard-inner cal-filters">
      {list.map((f) => (
        <div class="cal-filter" key={f.key}>
          <span class="ecard-text">
            <Sentence parts={f.parts} />
          </span>
          <button type="button" class="icon-btn icon-btn-sm" aria-label={t('ed.cal_filter_remove')} title={t('ed.cal_filter_remove')} onClick={f.remove}>
            ×
          </button>
        </div>
      ))}
    </div>
  );
}

// ------------------------------------------------------------------ when an event starts: an instant, in words

const NOW: Node = { fn: 'now' };

/** An instant as a step's event takes it, in words: when the rule runs, in 2 h, today or tomorrow at 19:00, when the event that started the rule starts, an hour before it; else as written. */
export function whenText(e: Node | undefined): string {
  if (!e || isEmpty(e)) return t('ed.choose');
  if (e.fn === 'now') return t('ed.cal_now');
  if (e.trigger === 'event_starts') return t('ed.cal_at_start');
  if (e.trigger === 'event_ends') return t('ed.cal_at_end');
  if (e.fn === 'today_at' && e.args?.[0]?.time_of_day) return t('ed.cal_today_at', { time: timeOfDay(e.args[0].time_of_day) });
  const [a, b] = (e.args as Node[] | undefined) ?? [];
  if ((e.op === 'add' || e.op === 'sub') && b?.duration) {
    if (a?.fn === 'today_at' && e.op === 'add' && b.duration === 'P1D') return t('ed.cal_tomorrow_at', { time: timeOfDay(a.args?.[0]?.time_of_day) });
    if (a?.fn === 'now' && e.op === 'add') return t('ed.cal_in_time', { time: isoText(b.duration) });
    if (a?.trigger === 'event_starts' || a?.trigger === 'event_ends')
      return t(`ed.cal_${e.op === 'sub' ? 'before' : 'after'}_${a.trigger === 'event_starts' ? 'start' : 'end'}` as Key, { time: isoText(b.duration) });
  }
  return printExpr(e as never);
}

/** Asks when: when the rule runs, a while from now, today or tomorrow at a time, at or around the start or end of the event that started the rule, or a calculation. */
export async function askWhen(at: Path, title: string) {
  const ev = eventTriggers().length > 0;
  const items = [
    { label: t('ed.cal_now'), data: 'now' },
    { label: t('ed.cal_in_pick'), data: 'in' },
    { label: t('ed.cal_today_pick'), data: 'today' },
    { label: t('ed.cal_tomorrow_pick'), data: 'tomorrow' },
    ...(ev
      ? [
          { label: t('ed.cal_at_start'), data: 'starts', group: t('ed.cal_group_event') },
          { label: t('ed.cal_around_start'), data: 'around', group: t('ed.cal_group_event') },
          { label: t('ed.cal_at_end'), data: 'ends', group: t('ed.cal_group_event') },
        ]
      : []),
    { label: t('ed.use_calculation'), data: 'expr', group: t('ed.cal_group_more') },
  ];
  const v = await pick<string>({ kind: 'list', title, items });
  if (!v) return;
  if (v === 'now') return edit(at, NOW);
  if (v === 'starts') return edit(at, { trigger: 'event_starts' });
  if (v === 'ends') return edit(at, { trigger: 'event_ends' });
  if (v === 'expr') return askExpr(at, title);
  if (v === 'in') {
    const d = await pick<string>({ kind: 'duration', title: t('ed.cal_in_pick'), value: 'PT1H' });
    if (d) edit(at, { op: 'add', args: [NOW, { duration: d }] });
    return;
  }
  if (v === 'around') {
    const d = await pick<string>({ kind: 'duration', title: t('ed.cal_around_start'), value: '-PT1H', negative: true });
    if (!d) return;
    const neg = d.startsWith('-');
    edit(at, { op: neg ? 'sub' : 'add', args: [{ trigger: 'event_starts' }, { duration: d.replace('-', '') }] });
    return;
  }
  const time_of_day = await pick<string>({ kind: 'time', title, value: '19:00' });
  if (!time_of_day) return;
  const today = { fn: 'today_at', args: [{ time_of_day }] };
  edit(at, v === 'today' ? today : { op: 'add', args: [today, { duration: 'P1D' }] });
}

// ------------------------------------------------------------------ the steps

export const isEventStep = (s: Node) => s.do === 'command' && s.capability === 'calendar' && ['add_event', 'change_event', 'remove_event'].includes(s.command);
/** The event that started the rule, as a step changes or removes it. */
const FIRED = { event: { trigger: 'event_id' }, occurrence: { trigger: 'event_occurrence' } };
const firedArgs = (s: Node) => s.args?.event?.trigger === 'event_id';

/** The calendars a rule may write to, HomeSM's own first. */
async function writable(): Promise<Calendar[]> {
  const all = await calendarsList();
  return all.filter((c) => c.writable && c.source !== 'holidays').sort((a, b) => Number(b.source === 'homesm') - Number(a.source === 'homesm'));
}

/** Which calendar the step writes to: one the person may write to, or (to change or remove the event that started the rule) the event's own. */
async function askTarget(p: Path, fired: boolean) {
  const s = get(doc.peek(), p) as Node;
  const list = await writable();
  const items = [
    ...(fired && eventTriggers().length ? [{ label: t('ed.cal_its_calendar'), data: { trigger: 'part' } as Node }] : []),
    ...list.map((c) => ({ label: c.name, sub: c.source === 'homesm' ? undefined : c.source, data: { device: c.id, part: 'main' } as Node })),
  ];
  const v = await pick<Node>({ kind: 'list', title: t('ed.cal_which_calendar'), items, current: s.target, empty: t('ed.cal_none_writable') });
  if (v) edit([...p, 'target'], v);
  return v;
}

/** Which event a change or a removal is of: the one that started the rule, or one found by its title (and start). */
async function askWhich(p: Path) {
  const s = get(doc.peek(), p) as Node;
  const ev = eventTriggers().length > 0;
  const v = await pick<string>({
    kind: 'list',
    title: t('ed.cal_which_event'),
    items: [...(ev ? [{ label: t('ed.cal_the_event'), data: 'fired' }] : []), { label: t('ed.cal_by_title'), data: 'title' }],
    current: firedArgs(s) ? 'fired' : 'title',
  });
  if (!v) return;
  const args: Node = { ...(s.args ?? {}) };
  for (const k of ['event', 'occurrence', 'find', 'at', 'title']) if (!(s.command === 'change_event' && k === 'title')) delete args[k];
  if (v === 'fired') {
    replace(set(doc.peek(), p, { ...s, target: { trigger: 'part' }, args: { ...args, ...FIRED } }));
    return;
  }
  const key = s.command === 'change_event' ? 'find' : 'title';
  replace(set(doc.peek(), p, { ...s, target: isEmpty(s.target) || s.target?.trigger ? EMPTY : s.target, args: { ...args, [key]: EMPTY } }));
  if (!(await askTarget(p, false))) return;
  await askTextWithValues([...p, 'args', key], t('ed.cal_title_q'));
}

/** After a new event step is added: its calendar, then what the step needs. */
export async function settleEventStep(p: Path) {
  const s = get(doc.peek(), p) as Node;
  if (s.command === 'add_event') {
    if (!(await askTarget(p, false))) return;
    await askTextWithValues([...p, 'args', 'title'], t('ed.cal_title_q'));
    await askWhen([...p, 'args', 'starts'], t('ed.cal_starts_q'));
    return;
  }
  await askWhich(p);
  if (s.command === 'change_event') await askChange(p);
}

/** What a change sets: one of the event's fields at a time. */
const CHANGES = ['title', 'starts', 'ends', 'duration', 'place', 'tags', 'status', 'busy', 'all_day'];

async function askChange(p: Path) {
  const f = await pick<string>({ kind: 'list', title: t('ed.cal_what_change'), items: CHANGES.map((c) => ({ label: t(`ed.cal_f_${c}` as Key), data: c })) });
  if (f) await askArgOf(p, f);
}

/** One argument of an event step, asked in its own words. */
export async function askArgOf(p: Path, arg: string) {
  const at = [...p, 'args', arg];
  const cur = get(doc.peek(), at) as Node | undefined;
  switch (arg) {
    case 'title':
    case 'find':
    case 'place':
    case 'notes':
      return askTextWithValues(at, t(arg === 'place' ? 'ed.cal_f_place' : arg === 'notes' ? 'ed.cal_f_notes' : 'ed.cal_title_q'), arg === 'notes');
    case 'starts':
    case 'ends':
    case 'at':
      return askWhen(at, t(arg === 'ends' ? 'ed.cal_ends_q' : 'ed.cal_starts_q'));
    case 'duration': {
      const v = await pick<string>({ kind: 'duration', title: t('ed.cal_how_long'), value: cur?.duration ?? 'PT1H' });
      if (v) edit(at, { duration: v });
      return;
    }
    case 'all_day':
    case 'busy':
    case 'unique':
    case 'private': {
      const v = await pick<boolean>({ kind: 'list', title: t(`ed.cal_arg_${arg}` as Key), current: cur?.bool, items: [true, false].map((b) => ({ label: t(b ? 'common.yes' : 'common.no'), data: b })) });
      if (v !== undefined) edit(at, { bool: v });
      return;
    }
    case 'status': {
      const v = await pick<string>({ kind: 'list', title: t('ed.cal_f_status'), current: cur?.option, items: STATUS.map((x) => ({ label: t(`ed.cal_status_${x}` as Key), data: x })) });
      if (v) edit(at, { option: v });
      return;
    }
    case 'people': {
      const ev = eventTriggers().length > 0;
      const items = [...(ev ? [{ label: t('ed.cal_its_people'), data: '*' }] : []), ...(people.value ?? []).map((x) => ({ label: x.name, data: x.id }))];
      const v = await pick<string[]>({ kind: 'many', title: t('ed.cal_f_people'), items, current: cur?.trigger === 'event_people' ? ['*'] : cur?.text ? String(cur.text).split(',') : [] });
      if (!v) return;
      edit(at, v.includes('*') ? { trigger: 'event_people' } : v.length ? { text: v.join(',') } : undefined);
      return;
    }
    case 'tags': {
      const v = await pick<string>({ kind: 'text', title: t('ed.cal_f_tags'), value: cur?.text ?? '', hint: t('ed.cal_commas') });
      if (v !== undefined) edit(at, wordsOf(v.replace(/#/g, ''), MAX_TAGS, 32).length ? { text: wordsOf(v.replace(/#/g, ''), MAX_TAGS, 32).join(',') } : undefined);
      return;
    }
    case 'reminders': {
      const items = [5, 15, 30, 60, 120, 1440].map((m) => ({ label: isoText(`PT${m}M`), data: m }));
      const v = await pick<number[]>({ kind: 'many', title: t('ed.cal_f_reminders'), items, current: cur?.text ? String(cur.text).split(',').map(Number) : [] });
      if (v) edit(at, v.length ? { text: v.slice(0, 3).join(',') } : undefined);
      return;
    }
  }
}

/** A text argument as the sentence shows it: in quotes, values in angle quotes. */
const quoted = (v: Node | undefined) => {
  const parts = partsOfTextArg(v);
  return parts ? t('ed.quote', { text: textShown(parts) }) : v && !isEmpty(v) ? printExpr(v as never) : t('ed.choose');
};

/** The calendar a step writes to, in words. */
function targetText(tg: Node | undefined): string {
  if (!tg || isEmpty(tg)) return t('ed.choose');
  if (tg.trigger === 'part') return t('ed.cal_its_calendar');
  return tg.device ? calName(tg.device) : t('ed.choose');
}

/** The detail an argument adds to an event step's sentence, or none. */
function detailText(arg: string, v: Node): string | null {
  switch (arg) {
    case 'duration':
      return t('ed.cal_for', { time: isoText(v.duration) });
    case 'ends':
      return t('ed.cal_until', { when: whenText(v) });
    case 'all_day':
      return v.bool ? t('ed.cal_all_day') : null;
    case 'unique':
      return v.bool ? t('ed.cal_unique') : null;
    case 'people':
      return v.trigger === 'event_people' ? t('ed.cal_for_its_people') : t('ed.cal_for_people', { names: listOf(String(v.text ?? '').split(',').filter(Boolean).map(personName)) });
    case 'place':
      return t('ed.cal_at_place', { place: quoted(v) });
    case 'tags':
      return t('ed.cal_tagged', { tags: String(v.text ?? '').split(',').map((x) => `#${x}`).join(' ') });
    case 'reminders':
      return t('ed.cal_reminds', { times: listOf(String(v.text ?? '').split(',').map((m) => isoText(`PT${m}M`))) });
    case 'status':
      return t('ed.cal_status_is', { status: t(`ed.cal_status_${v.option}` as Key) });
    case 'busy':
      return t(v.bool ? 'ed.cal_shown_busy' : 'ed.cal_shown_free');
    case 'private':
      return v.bool ? t('ed.cal_private') : null;
    case 'notes':
      return t('ed.cal_with_notes', { text: quoted(v) });
    case 'title':
      return t('ed.cal_new_title', { title: quoted(v) });
    case 'starts':
      return t('ed.cal_moves_to', { when: whenText(v) });
    default:
      return null;
  }
}

/** The sentence of a step that adds, changes or removes an event. */
export function calStep(s: Node, p: Path): Part[] {
  void calendarsList();
  const a = (s.args ?? {}) as Node;
  const cal = slot(targetText(s.target), () => void askTarget(p, s.command !== 'add_event'), isEmpty(s.target));
  const details = (skip: string[]) =>
    Object.entries(a)
      .filter(([k, v]) => !skip.includes(k) && v !== undefined)
      .map(([k, v]) => {
        const text = detailText(k, v as Node);
        return text ? slot(text, () => void askArgOf(p, k)) : null;
      })
      .filter((x): x is Exclude<Part, string> => !!x);
  if (s.command === 'add_event')
    return [t('ed.cal_add'), slot(quoted(a.title), () => void askArgOf(p, 'title'), isEmpty(a.title)), t('ed.cal_to'), cal, slot(t('ed.cal_starting', { when: whenText(a.starts) }), () => void askArgOf(p, 'starts'), isEmpty(a.starts)), ...details(['title', 'starts', 'event'])];
  const which = firedArgs(s) ? slot(t('ed.cal_the_event'), () => void askWhich(p)) : slot(quoted(s.command === 'change_event' ? a.find : a.title), () => void askWhich(p), isEmpty(s.command === 'change_event' ? a.find : a.title));
  const where = firedArgs(s) ? [] : [t('ed.cal_in_cal'), cal];
  if (s.command === 'remove_event') {
    const out: Part[] = [t('ed.cal_remove'), which, ...where];
    if (!firedArgs(s) && a.starts) out.push(slot(t('ed.cal_starting', { when: whenText(a.starts) }), () => void askArgOf(p, 'starts')));
    return out;
  }
  const changes = details(['event', 'occurrence', 'find', 'at', 'scope']);
  return [t('ed.cal_change'), which, ...where, ...(a.at ? [slot(t('ed.cal_starting', { when: whenText(a.at) }), () => void askArgOf(p, 'at'))] : []), ...(changes.length ? changes : [slot(t('ed.cal_what_change'), () => void askChange(p), true)])];
}

/** Days around now an event to fill a step in from is taken from: a month back, two ahead. */
const TEMPLATE_BACK = 30;
const TEMPLATE_AHEAD = 60;
/** The longest an added event lasts, as the capability says (`duration` up to P30D). */
const MAX_DURATION_S = 30 * 86_400;

/** "Fill in from an event": an event of the weeks around now as the template of the one the step adds (its title, length or whole day, place, people and tags), each title once. */
async function fromTemplate(p: Path) {
  const now = Date.now();
  const q = new URLSearchParams({ from: new Date(now - TEMPLATE_BACK * 86_400_000).toISOString(), to: new Date(now + TEMPLATE_AHEAD * 86_400_000).toISOString() });
  let items: TimeItem[];
  try {
    items = (await request<S['CalendarItems']>('GET', `/calendar/items?${q}`)).items;
  } catch {
    return;
  }
  const seen = new Set<string>();
  const list = items.filter((x) => x.kind !== 'holiday' && !!x.title && !seen.has(x.title) && !!seen.add(x.title)).slice(0, 100);
  const it = await pick<TimeItem>({ kind: 'list', title: t('ed.cal_template_which'), empty: t('ed.cal_try_none'), items: list.map((x) => ({ label: x.title ?? '', sub: `${clockDate(x.starts, 'short')} · ${calName(x.calendar)}`, data: x })) });
  if (!it?.title) return;
  const s = get(doc.peek(), p) as Node;
  const args: Node = { ...(s.args ?? {}), title: { text: it.title } };
  const secs = (Date.parse(it.ends) - Date.parse(it.starts)) / 1000;
  delete args.ends;
  if (it.all_day) args.all_day = { bool: true };
  else if (secs > 0 && secs <= MAX_DURATION_S) args.duration = { duration: isoDuration(secs) };
  if (it.place) args.place = { text: it.place };
  if (it.people?.length) args.people = { text: it.people.join(',') };
  if (it.tags?.length) args.tags = { text: it.tags.join(',') };
  replace(set(doc.peek(), p, { ...s, args }));
}

/** The menu items an event step offers: the details it can still take. */
export function stepMenu(s: Node, p: Path): { label: Key; run: () => void | Promise<void> }[] {
  const a = (s.args ?? {}) as Node;
  const free = (k: string) => a[k] === undefined;
  const out: { label: Key; run: () => void | Promise<void> }[] = [];
  if (s.command === 'add_event') {
    out.push(a.unique?.bool ? { label: 'ed.cal_menu_not_unique', run: () => edit([...p, 'args', 'unique'], undefined) } : { label: 'ed.cal_menu_unique', run: () => edit([...p, 'args', 'unique'], { bool: true }) });
    out.push({ label: 'ed.cal_menu_template', run: () => fromTemplate(p) });
    for (const k of ['duration', 'ends', 'all_day', 'people', 'place', 'tags', 'reminders', 'notes', 'private']) if (free(k)) out.push({ label: `ed.cal_menu_${k}` as Key, run: () => askArgOf(p, k) });
  } else if (s.command === 'change_event') {
    out.push({ label: 'ed.cal_menu_change_more', run: () => askChange(p) });
  } else if (!firedArgs(s) && free('starts')) out.push({ label: 'ed.cal_menu_at', run: () => askArgOf(p, 'starts') });
  return out;
}

// ------------------------------------------------------------------ when it would fire, and trying it

const moments = (d: Node, saved: boolean) =>
  saved
    ? request<Moments>('GET', `/automation/rules/${encodeURIComponent(d.id)}/moments?days=${PREVIEW_DAYS}`)
    : // A draft as the editor checks it: with an id from its name, and without loose steps.
      request<Moments>('POST', '/automation/moments', { document: fillIds({ ...withoutLoose(d), id: d.id || slug(d.name, new Set()) }), days: PREVIEW_DAYS });

type PretendCalendar = { calendar: string; occurrence: string; moment: string; trigger?: string };

/** The moments a preview lists: those of its days, else the first within the horizon, so that a rule whose events are
 *  weeks apart (the evening before school holidays) still shows when it fires. */
export const momentsShown = (m: Moments | null): Moment[] => (m?.moments.length ? m.moments : m?.next ? [m.next] : []);

/** "When would it fire in the next 14 days", and "Try with this event" on each moment of an event: the rule runs dry, as at that moment, and writes nothing. */
export function MomentsCard({ onTry }: { onTry: (pc: PretendCalendar) => void }) {
  const d = doc.value;
  const [m, setM] = useState<Moments | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const saved = !dirty.value && rules.value.some((r) => r.id === d.id);
  const triggers = ((d.when as Node[] | undefined) ?? []).filter((x) => x.kind === 'calendar');
  const changes = triggers.filter((x) => x.moment === 'added' || x.moment === 'changed' || x.moment === 'removed');
  useEffect(() => void calendarsList(), []);
  // Shown again for a document that changed.
  useEffect(() => setM(null), [JSON.stringify(triggers)]);
  const show = async () => {
    setBusy(true);
    setErr(null);
    try {
      setM(await moments(d, saved));
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  const tryWith = async (tr: Node) => {
    const now = Date.now();
    // Events as far ahead as calendar triggers plan (the index's horizon).
    const q = new URLSearchParams({ from: new Date(now).toISOString(), to: new Date(now + HORIZON_DAYS * 86_400_000).toISOString() });
    if (tr.calendars?.length) q.set('calendars', (tr.calendars as string[]).join(','));
    let items: TimeItem[] = [];
    try {
      items = (await request<S['CalendarItems']>('GET', `/calendar/items?${q}`)).items;
    } catch (e) {
      return setErr(errorText(e));
    }
    const it = await pick<TimeItem>({ kind: 'list', title: t('ed.cal_try_which'), empty: t('ed.cal_try_none'), items: items.slice(0, 100).map((x) => ({ label: x.title || t('cal.busy'), sub: `${clockDate(x.starts, 'short')} ${x.all_day ? '' : time(x.starts)} · ${calName(x.calendar)}`, data: x })) });
    if (it) onTry({ calendar: it.calendar, occurrence: it.occurrence, moment: tr.moment, trigger: tr.id });
  };
  const byDay = new Map<string, Moment[]>();
  for (const x of momentsShown(m)) {
    const k = clockDate(x.at);
    byDay.set(k, [...(byDay.get(k) ?? []), x]);
  }
  return (
    <div class="cal-moments stack-sm">
      <div class="cluster">
        <Button icon="calendar" busy={busy} onClick={() => void show()}>
          {m ? t('ed.cal_moments_again') : t('ed.cal_moments')}
        </Button>
        {saved &&
          changes.map((tr) => (
            <Button key={tr.id} variant="ghost" icon="play" onClick={() => void tryWith(tr)}>
              {t('ed.cal_try_change', { moment: t(`ed.cal_m_${tr.moment}` as Key) })}
            </Button>
          ))}
      </div>
      {!saved && <p class="small muted">{t('ed.cal_try_save_first')}</p>}
      {err && <p class="field-error">{err}</p>}
      {busy && !m && <Spinner />}
      {m && !m.moments.length && <p class="small muted">{changes.length === triggers.length ? t('ed.cal_moments_changes') : m.next ? t('ed.cal_moments_next', { count: PREVIEW_DAYS }) : t('ed.cal_moments_none', { count: PREVIEW_DAYS })}</p>}
      {m && byDay.size > 0 && (
        <div class="cal-moment-days">
          {[...byDay].map(([day, list]) => (
            <section key={day}>
              <h3 class="control-title">{day}</h3>
              <ul class="cal-moment-list">
                {list.map((x, i) => {
                  const tr = triggers.find((y) => y.id === x.trigger);
                  return (
                    <li key={i} class="cal-moment">
                      <span class="cal-moment-at">{time(x.at)}</span>
                      <span class="cal-moment-what">
                        <strong>{x.title ?? (EVENT_MOMENTS.includes(x.moment) ? t('cal.busy') : '')}</strong>
                        <span class="small muted"> {tr ? momentLine(tr) : x.moment} · {calName(x.calendar)}</span>
                      </span>
                      {saved && EVENT_MOMENTS.includes(x.moment) && (
                        <Button size="sm" variant="ghost" icon="play" onClick={() => onTry({ calendar: x.calendar, occurrence: x.occurrence, moment: x.moment, trigger: x.trigger })}>
                          {t('ed.cal_try')}
                        </Button>
                      )}
                    </li>
                  );
                })}
              </ul>
            </section>
          ))}
          {m.more && <p class="small muted">{t('ed.cal_moments_more')}</p>}
        </div>
      )}
    </div>
  );
}
