// An event's sheet, loaded when first opened: what it is at the person's
// level, where it lives ("In Google · Amy"), the other calendars it is also
// in, its repeat, place and the weather there (forecast.tsx), people, notes
// and reminders; then what the person
// may do: change it, move it without dragging ("Move to tomorrow", "+15
// min", its date fields), remove it with Undo, bring back the other version
// HomeSM kept when both sides changed it. A meeting of a synced calendar is
// never changed here: its sheet says to change it in Google (or Outlook,
// iCloud). An event kept in HomeSM may also be in up to 5 synced calendars
// (Also in), each copy kept in step; in a trusted calendar a copy is
// written one way, and the sheet says that a change made in a copy is not
// taken back. Adding opens the same sheet with a draft. Its icon (one its
// title's words suggest, changed here), its star (counted down in the Kids
// view) and the lists it links (links.tsx) are HomeSM's own: never written
// to an account, a phone's calendar app or a feed, and the sheet says so.
// What an event clashes with is listed under its time ("Mia already has
// Piano 16:00–17:00"); a time being written says so under its fields, read
// for its people (clash-read.ts), and "Move to tomorrow" and "+15 min" say it
// in their "Moved", never stopping the save.
import { useEffect, useState } from 'preact/hooks';
import { ApiError } from '../api/client';
import { Avatar } from '../kit/avatar';
import { confirm, Dialog } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button, Pill, SelectField, Spinner, SwitchRow, TextField, cx } from '../kit/kit';
import { usePeople } from '../lists/todo/who';
import { errorText } from '../state/errors';
import { toast } from '../state/toasts';
import { WEEKDAYS } from '../lists/todo/words';
import { COLOURS } from '../state/presence';
import { people } from '../state/system';
import { calendarDay, dateTime } from '../text/format';
import { t } from '../text/t';
import { type Calendar, type Event, type EventChange, type RepeatSkip, type TimeItem, isLayer, isSynced } from './api';
import { edit, MAX_ALSO_IN, MAX_NOTES, MAX_REMINDERS, MAX_TITLE } from './edit';
import { askScope, askThere, movedText, remove, saidSaved, saving } from './ask';
import { type Clash, counts, isOff, whoOf } from './clash';
import { clashesOver, hasText, spansOf, useClashes } from './clash-read';
import { ownerName, providerOf } from './words';
import { clashWords, dayLong, peopleOf, timeText, titleOf, zonesText } from './parts';
import { remindText } from './remind';
import { RepeatEditor, readSchool, ruleWords, schoolHolidays } from './Repeat';
import { lazyPart } from '../kit/lazy';
import { addDays, clock, dayOf, hhmm, homeZone, instant, itemDays, minuteOf, minutesOf, startOf, weekdayOf } from './time';
import { ZonePicker } from './tz';
import { PlaceView, WhereField, type Place } from './where';
import { WeatherRow } from './forecast';
import { cityOf } from '../home/cards/zones';
import type { Draft } from './CalendarTab';
import { keyOf, settings, whose } from './store';
import './sheet.css';

/**
 * A timed item's day and times, its day in words by `say`: "Thursday 31 December · 15:45–16:30"; one of a day or
 * longer with both its days: "Friday 1 January 18:00 – Sunday 3 January 14:00".
 */
function dayAndTime(it: Pick<TimeItem, 'starts' | 'ends' | 'all_day'>, say: (day: string) => string = dayLong): string {
  const [first, last] = itemDays(it);
  if (Date.parse(it.ends) - Date.parse(it.starts) < 86_400_000) return `${say(first)} · ${timeText(it)}`;
  return t('cal.days_span', { from: `${say(first)} ${clock(it.starts)}`, to: `${say(last)} ${clock(it.ends)}` });
}

const Links = lazyPart(() => import('./links').then((m) => m.Links));

/** The emoji words (emoji/words.ts), once loaded: what an event's title suggests. */
let words: typeof import('../emoji/words') | null = null;
const loadWords = () => import('../emoji/words').then((m) => (words = m));
/** Icons offered beside those a title suggests. */
const ICONS = ['⭐', '🎉', '🏫', '⚽', '🎹', '🏊', '🦷', '🎂', '🛒', '✈️', '👵', '🍽️'];
/** The reminders a person picks from, in minutes before. */
const REMIND = [0, 5, 10, 15, 30, 60, 120, 1440, 2880, 10080];
/** Before an event of whole days, which starts at midnight: the evening before at 18:00, 19:00 or 20:00, two days and a week before at 19:00; only times of the day, never midnight. */
const REMIND_DAY = [360, 300, 240, 1740, 8940];

/** A new event's reminders: the person's default for a timed event or for one of whole days (Settings › Calendar). */
function remindsOf(allDay: boolean): number[] {
  const m = allDay ? settings().all_day_reminder : settings().reminder;
  return m ? [m] : [];
}

interface Form {
  title: string;
  all_day: boolean;
  day: string;
  at: string;
  endDay: string;
  endAt: string;
  repeat: string | null;
  skip: RepeatSkip | null;
  place: Place;
  /** Its own zone, and its end's when that is another (a flight's): null for the home's. */
  zone: string | null;
  end_zone: string | null;
  notes: string;
  people: string[];
  reminders: number[];
  colour: string;
  status: 'confirmed' | 'tentative' | 'cancelled';
  busy: boolean;
  private: boolean;
  calendar: string;
  also_in: string[];
  icon: string;
  /** Whether the icon is still the one the title suggests: it follows the title as it is typed. */
  iconAuto: boolean;
  star: boolean;
  lists: string[];
}

export function formOf(e: Partial<Event> & Pick<Event, 'starts' | 'ends' | 'all_day'>, calendar: string): Form {
  const s = Date.parse(e.starts);
  const en = Date.parse(e.ends);
  // Its times as written, in its own zone and its end's.
  const z = e.zone || homeZone();
  const ez = e.end_zone || z;
  return {
    title: e.title ?? '',
    all_day: e.all_day,
    day: e.all_day ? e.starts.slice(0, 10) : dayOf(s, z),
    at: e.all_day ? '09:00' : hhmm(minuteOf(s, z)),
    endDay: e.all_day ? (e.ends || e.starts).slice(0, 10) : dayOf(en, ez),
    endAt: e.all_day ? '10:00' : hhmm(minuteOf(en, ez)),
    repeat: e.repeat ?? null,
    skip: e.repeat_skip ?? null,
    place: { text: e.place ?? '', point: e.place_point, zone: e.place_zone },
    zone: e.zone ?? null,
    end_zone: e.end_zone ?? null,
    notes: e.notes ?? '',
    people: e.people ?? [],
    reminders: e.reminders ?? [],
    colour: e.colour ?? '',
    status: e.status ?? 'confirmed',
    busy: e.busy ?? true,
    private: !!e.private,
    calendar,
    also_in: e.also_in ?? [],
    icon: e.icon ?? '',
    iconAuto: !e.icon,
    star: !!e.star,
    lists: e.lists ?? [],
  };
}

/** The change a form makes, as the calendar takes it: a synced event without what only HomeSM's own have. */
export function changeOf(f: Form, c: Calendar, isNew: boolean): EventChange {
  const z = f.zone || homeZone();
  const starts = f.all_day ? f.day : new Date(instant(f.day, minutesOf(f.at), z)).toISOString();
  const ends = f.all_day ? (f.endDay < f.day ? f.day : f.endDay) : new Date(Math.max(instant(f.endDay, minutesOf(f.endAt), f.end_zone || z), Date.parse(starts) + 60_000)).toISOString();
  const place = f.place.text.trim();
  const b: EventChange = {
    title: f.title.trim(),
    all_day: f.all_day,
    starts,
    ends,
    repeat: f.repeat,
    place: place || null,
    place_point: (place && f.place.point) || null,
    notes: f.notes.trim() || null,
    people: f.people,
    reminders: [...new Set(f.reminders)].slice(0, MAX_REMINDERS),
    colour: (f.colour || null) as EventChange['colour'],
    status: f.status,
    busy: f.busy,
    private: f.private,
  };
  // A synced event's zone is written only when one is chosen.
  if (f.zone || !isSynced(c)) b.zone = f.zone;
  if (!isSynced(c)) {
    b.repeat_skip = f.repeat ? f.skip : null;
    b.also_in = f.also_in.slice(0, MAX_ALSO_IN);
    // A point the address search found has no zone of its own: the core works out the circle that holds it.
    if (!place) b.place_zone = null;
    else if (f.place.zone !== undefined) b.place_zone = f.place.zone;
    b.end_zone = f.all_day ? null : f.end_zone;
  }
  // HomeSM's own, never written to an account: a new synced event's are kept with its write
  // and attached once its module names the event.
  b.icon = f.icon || null;
  b.star = f.star;
  if (isNew && f.lists.length) b.lists = f.lists;
  return b;
}

/** What one occurrence of a repeating event keeps of its own (the core refuses the rest for `scope=this`), for kept and synced calendars alike. */
const OCCURRENCE = ['title', 'starts', 'ends', 'place', 'status', 'notes'] as const;
export const occurrenceOf = (b: EventChange): EventChange => Object.fromEntries(OCCURRENCE.filter((k) => b[k] !== undefined).map((k) => [k, b[k]])) as EventChange;

/** Where an event lives, in words: "In Google · Amy", "In Family"; a linked calendar by its name ("In School · the home"). */
function livesIn(c: Calendar | undefined): string {
  if (!c) return '';
  if (c.source === 'link') return `${t('cal.in', { name: c.name })} · ${ownerName(c)}`;
  return isSynced(c) ? t('cal.lives_in', { where: providerOf(c), who: ownerName(c) }) : t('cal.in', { name: c.name });
}

/** An event's icon: those its title suggests and a few of every day's, or one's own emoji. */
function IconPick({ title, icon, onIcon }: { title: string; icon: string; onIcon: (i: string) => void }) {
  const [, ready] = useState(!!words);
  useEffect(() => void (words || loadWords().then(() => ready(true))), []);
  const offered = [...new Set([...(words?.iconsFor(title) ?? []), ...ICONS])].slice(0, 12);
  return (
    <div class="field">
      <span class="field-label">{t('cal.icon')}</span>
      <div class="cal-icons" role="group" aria-label={t('cal.icon')}>
        {offered.map((x) => (
          <button type="button" key={x} class={cx('cal-icon-pick', icon === x && 'is-on')} aria-pressed={icon === x} onClick={() => onIcon(icon === x ? '' : x)}>
            {x}
          </button>
        ))}
        <input class="input cal-icon-own" aria-label={t('cal.icon_own')} placeholder={t('cal.icon_own')} value={offered.includes(icon) ? '' : icon} maxLength={16} onInput={(e) => onIcon((e.target as HTMLInputElement).value.replace(/\s/g, '').slice(0, 16))} />
      </div>
      <span class="field-hint">{t('cal.icon_hint')}</span>
    </div>
  );
}

/** What a time clashes with, one line each, the first 3 and how many more. */
function ClashNote({ list, day, role }: { list: Clash[]; day: string; role?: 'note' }) {
  return (
    <div class="cal-note is-clash" role={role}>
      <Icon name="warn" size={16} />
      <ul>
        {list.slice(0, 3).map((c) => (
          <li key={keyOf(c.it)}>{hasText(c, day)}</li>
        ))}
        {list.length > 3 && <li>{t('cal.more_n', { count: list.length - 3 })}</li>}
      </ul>
    </div>
  );
}

function EditForm({ f, set, c, all, isNew, item }: { f: Form; set: (x: Partial<Form>) => void; c: Calendar; all: Calendar[]; isNew: boolean; item?: TimeItem }) {
  useEffect(() => void readSchool(), []);
  // The icon follows the title as it is typed, until one is chosen.
  useEffect(() => {
    if (f.iconAuto && words) set({ icon: words.iconFor(f.title) ?? '' });
  }, [f.title, !!words]);
  // A wall panel's own person is no one an event is for.
  const folks = usePeople().filter((p) => !p.panel);
  const can = all.filter((x) => x.writable && !isLayer(x.id));
  const copies = all.filter((x) => isSynced(x) && x.writable && x.id !== c.id);
  const timed = !f.all_day;
  const endOf = timed ? (d: string) => startOf(addDays(d, 1)) - 1000 : undefined;
  const at = instant(f.day, minutesOf(f.at));
  const own = timed && (f.zone || f.end_zone);
  // What its time clashes with, for its people else its calendar's: busy time of less than a day, read for that time.
  const z = f.zone || homeZone();
  const s = instant(f.day, minutesOf(f.at), z);
  const e = instant(f.endDay, minutesOf(f.endAt), f.end_zone || z);
  const who = f.people.length ? f.people : whose(c);
  const checked = timed && f.busy && f.status !== 'cancelled' && e > s && e - s < 86400_000 && !isOff(c) && who.length > 0;
  const found = useClashes(checked ? [s, e, f.repeat, who, z].join(' ') : '', () => clashesOver(spansOf(f.day, minutesOf(f.at), e - s, z, f.repeat), who, item));
  return (
    <div class="stack-sm cal-form">
      <TextField label={t('cal.title')} value={f.title} onValue={(v) => set({ title: v })} maxLength={MAX_TITLE} required autoFocus />
      {isNew && can.length > 1 && <SelectField label={t('cal.calendar')} value={f.calendar} onValue={(v) => set({ calendar: v })} options={can.map((x) => ({ value: x.id, label: x.name }))} />}
      <SwitchRow label={t('cal.all_day')} checked={f.all_day} onChange={(v) => set({ all_day: v, ...(isNew && `${f.reminders}` === `${remindsOf(f.all_day)}` ? { reminders: remindsOf(v) } : {}) })} />
      <div class="form-row">
        <TextField type="date" label={f.all_day ? t('cal.first_day') : t('cal.starts')} value={f.day} onValue={(v) => v && set({ day: v, ...(f.endDay < v ? { endDay: v } : {}) })} />
        {timed && <TextField type="time" label={t('cal.at')} value={f.at} onValue={(v) => v && set({ at: v })} />}
      </div>
      <div class="form-row">
        <TextField type="date" label={f.all_day ? t('cal.last_day') : t('cal.ends')} value={f.endDay} min={f.day} onValue={(v) => v && set({ endDay: v })} />
        {timed && <TextField type="time" label={t('cal.at')} value={f.endAt} onValue={(v) => v && set({ endAt: v })} />}
      </div>
      {own && (
        <p class="small muted">
          {t('cal.starts_in', { city: cityOf(f.zone || homeZone()) })}
          {f.end_zone && ` · ${t('cal.ends_in', { city: cityOf(f.end_zone) })}`}
        </p>
      )}
      <div role="status" class="cal-clash-status">
        {found.length > 0 && <ClashNote list={found} day={dayOf(s)} />}
      </div>
      <RepeatEditor rule={f.repeat} skip={f.skip} onRule={(r) => set({ repeat: r })} onSkip={(s) => set({ skip: s })} endOf={endOf} first={WEEKDAYS[weekdayOf(f.day)]!} holidays={!isSynced(c)} school={schoolHolidays.value} />
      <WhereField place={f.place} onPlace={(p) => set({ place: p })} />
      <IconPick title={f.title} icon={f.icon} onIcon={(i) => set({ icon: i, iconAuto: false })} />
      <SwitchRow label={t('cal.star')} hint={t('cal.star_hint')} checked={f.star} onChange={(v) => set({ star: v })} />
      <fieldset class="stack-sm">
        <legend>{t('cal.for')}</legend>
        <div class="cluster">
          {folks.map((p) => {
            const on = f.people.includes(p.id);
            return (
              <button type="button" key={p.id} class={cx('cal-person', on && 'is-on')} aria-pressed={on} onClick={() => set({ people: on ? f.people.filter((x) => x !== p.id) : [...f.people, p.id].slice(0, 10) })}>
                <Avatar id={p.id} name={p.name} colour={p.colour} size="sm" status={false} />
                <span>{p.name}</span>
              </button>
            );
          })}
        </div>
      </fieldset>
      <label class="field">
        <span class="field-label">{t('cal.notes')}</span>
        <textarea class="input" rows={3} maxLength={MAX_NOTES} value={f.notes} onInput={(e) => set({ notes: (e.target as HTMLTextAreaElement).value })} />
      </label>
      <fieldset class="stack-sm">
        <legend>{t('cal.reminders')}</legend>
        {[...f.reminders, ...(f.reminders.length < MAX_REMINDERS ? [-1] : [])].map((m, i) => (
          <SelectField
            key={i}
            label={t('cal.reminder_n', { n: i + 1 })}
            hideLabel
            value={String(m)}
            onValue={(v) => set({ reminders: Number(v) < 0 ? f.reminders.filter((_, j) => j !== i) : i < f.reminders.length ? f.reminders.map((x, j) => (j === i ? Number(v) : x)) : [...f.reminders, Number(v)] })}
            options={[
              { value: '-1', label: i < f.reminders.length ? t('cal.remind_none') : t('cal.remind_add') },
              ...[...new Set([...(f.all_day ? REMIND_DAY : REMIND), ...(m >= 0 ? [m] : [])])].map((r) => ({ value: String(r), label: remindText(r, f.all_day) })),
            ]}
          />
        ))}
      </fieldset>
      <details>
        <summary>{t('cal.more_fields')}</summary>
        <div class="stack-sm">
          {timed && (
            <>
              <ZonePicker label={t('cal.time_zone')} value={f.zone} at={at} unset={t('cal.zone_home', { city: cityOf(homeZone()) })} onValue={(z) => set({ zone: z })} />
              {!isSynced(c) && <SwitchRow label={t('cal.end_zone')} checked={!!f.end_zone} onChange={(v) => set({ end_zone: v ? (f.zone ?? homeZone()) : null })} />}
              {f.end_zone && <ZonePicker label={t('cal.end_zone_pick')} value={f.end_zone} at={at} unset="" onValue={(z) => set({ end_zone: z })} />}
            </>
          )}
          <SelectField label={t('cal.colour')} value={f.colour} onValue={(v) => set({ colour: v })} options={[{ value: '', label: t('cal.colour_calendar') }, ...COLOURS.map((x) => ({ value: x, label: t(`colour.${x}` as 'colour.green') }))]} />
          <SelectField label={t('cal.status')} value={f.status} onValue={(v) => set({ status: v as Form['status'] })} options={(['confirmed', 'tentative', 'cancelled'] as const).map((s) => ({ value: s, label: t(`cal.status_${s}`) }))} />
          <SwitchRow label={t('cal.busy_time')} hint={t('cal.busy_time_hint')} checked={f.busy} onChange={(v) => set({ busy: v })} />
          <SwitchRow label={t('cal.private')} hint={t('cal.private_hint')} checked={f.private} onChange={(v) => set({ private: v })} />
        </div>
      </details>
      {!isSynced(c) && copies.length > 0 && (
        <fieldset class="stack-sm">
          <legend>{t('cal.also_in')}</legend>
          <p class="muted small">{t('cal.also_in_hint')}</p>
          {copies.map((x) => (
            <SwitchRow
              key={x.id}
              label={x.name}
              hint={livesIn(x)}
              checked={f.also_in.includes(x.id)}
              disabled={!f.also_in.includes(x.id) && f.also_in.length >= MAX_ALSO_IN}
              onChange={async (on) => {
                if (!on && !isNew && !(await confirm({ title: t('cal.copy_stop', { name: x.name }), text: t('cal.copy_stop_text', { name: c.name }), yes: t('cal.copy_stop_yes') }))) return;
                set({ also_in: on ? [...f.also_in, x.id] : f.also_in.filter((y) => y !== x.id) });
              }}
            />
          ))}
          {c.trusted && f.also_in.length > 0 && <p class="small muted">{t('cal.one_way')}</p>}
        </fieldset>
      )}
    </div>
  );
}

export function EventSheet({ item, draft, all, onClose, onSaved, clashes }: { item?: TimeItem; draft?: Draft; all: Calendar[]; onClose: () => void; onSaved?: () => void; clashes?: Clash[] }) {
  usePeople();
  const [ev, setEv] = useState<Event | null>(null);
  // 'failed' when the event could not be read; 'item' when its calendar gives no more than its time item.
  const [failed, setFailed] = useState<false | 'failed' | 'item'>(false);
  const [editing, setEditing] = useState(!!draft);
  /** The icon's picker, opened from the head. */
  const [picking, setPicking] = useState(false);
  const [f, setF] = useState<Form | null>(draft ? formOf({ ...draft, title: draft.title ?? '', repeat: draft.repeat, reminders: draft.reminders ?? remindsOf(draft.all_day) }, draft.calendar) : null);
  const [busy, setBusy] = useState(false);
  const c = all.find((x) => x.id === (f?.calendar ?? item?.calendar ?? draft?.calendar));
  useEffect(() => {
    if (!item || item.kind === 'holiday') return;
    edit.event(item.calendar, item.event).then(setEv, (e) => setFailed(e instanceof ApiError && e.code === 'unsupported_command' ? 'item' : 'failed'));
  }, [item?.calendar, item?.event]);
  const set = (x: Partial<Form>) => setF((cur) => (cur ? { ...cur, ...x } : cur));
  const isNew = !item;
  // Beyond its time, only what the person's level gives: the event's own fields at `full`.
  const full = item?.detail === 'full' && (!ev || !ev.detail || ev.detail === 'full');
  const whom = item && full ? (ev?.people ?? peopleOf(item)).flatMap((id) => people.value?.find((p) => p.id === id) ?? []) : [];
  const meetingThere = !!item?.meeting && !!c && isSynced(c);
  const can = item?.can ?? [];
  // Who may change the event sets its icon, star and lists: on a meeting too, which HomeSM never changes in its account.
  const mayMark = item?.detail === 'full' && !!c?.writable;

  const save = async () => {
    if (!f || !c || !f.title.trim() || busy) return;
    const body = changeOf(f, c, !item);
    const scope = item?.repeats ? await askScope() : undefined;
    if (item?.repeats && !scope) return;
    if (!(await askThere(c))) return;
    setBusy(true);
    const sent = scope === 'this' ? occurrenceOf(body) : body;
    const done = await saving(c, () => (item ? edit.changeEvent(item.calendar, item.event, sent, item.repeats ? item.occurrence : undefined, scope ?? undefined) : edit.addEvent(c.id, body)));
    setBusy(false);
    if (done === null) return;
    saidSaved(done, c, item ? t('cal.saved', { what: body.title ?? '' }) : t('cal.added', { what: body.title ?? '' }));
    onSaved?.();
    onClose();
  };
  /** Moves without dragging: a day later, or a quarter of an hour. */
  const shift = async (ms: number, days = 0) => {
    if (!item || !c) return;
    const scope = item.repeats ? await askScope() : undefined;
    if (item.repeats && !scope) return;
    if (!(await askThere(c))) return;
    const b: EventChange = item.all_day
      ? { starts: addDays(item.starts.slice(0, 10), days), ends: addDays((item.ends || item.starts).slice(0, 10), days) }
      : days
        ? (() => {
            // A day later at the same time of day, across summer time.
            const s = Date.parse(item.starts);
            const e = Date.parse(item.ends);
            const ns = instant(addDays(dayOf(s), days), minuteOf(s));
            return { starts: new Date(ns).toISOString(), ends: new Date(ns + (e - s)).toISOString() };
          })()
        : { starts: new Date(Date.parse(item.starts) + ms).toISOString(), ends: new Date(Date.parse(item.ends) + ms).toISOString() };
    // What the new time clashes with is read beside the save, for "Moved".
    const ns = Date.parse(b.starts!);
    const ne = Date.parse(b.ends!);
    const near = counts({ ...item, starts: b.starts!, ends: b.ends! }, all) ? clashesOver([{ s: ns, e: ne }], whoOf(item, all), item).catch(() => []) : Promise.resolve([]);
    const done = await saving(c, () => edit.changeEvent(item.calendar, item.event, b, item.repeats ? item.occurrence : undefined, scope ?? undefined));
    if (done !== null) {
      saidSaved(done, c, movedText(titleOf(item), clashWords(await near) || undefined));
      onClose();
    }
  };
  const drop = async () => {
    if (!item || !c) return;
    const scope = item.repeats ? await askScope(true) : undefined;
    if (item.repeats && !scope) return;
    if (await remove(item, c, scope ?? undefined)) onClose();
  };
  const restore = async () => {
    if (!item || !c) return;
    const done = await saving(c, () => edit.restore(item.calendar, item.event));
    if (done !== null) {
      saidSaved(done, c, t('cal.restored'));
      onClose();
    }
  };

  const title = isNew ? t('cal.event_add') : editing ? t('cal.event_change') : item ? titleOf(item) : '';
  // The event's icon before its title in the head; who may change the event changes it there (a pencil on it).
  const marked = !editing && !!item && item.kind === 'event' && item.detail !== 'busy' && !!ev;
  // The icon stands in the tile there, so not in the title as well.
  const bare = item ? titleOf({ ...item, icon: undefined }) : title;
  const head =
    marked && mayMark ? (
      <span class="cal-head">
        <button type="button" class="cal-sheet-icon" aria-label={t('cal.icon_change')} aria-expanded={picking} onClick={() => setPicking(!picking)}>
          {ev.icon || '＋'}
          <Icon name="pencil" size={12} class="cal-sheet-icon-pen" />
        </button>
        {bare}
      </span>
    ) : marked && ev.icon ? (
      <span class="cal-head">
        <span class="cal-sheet-icon" aria-hidden="true">
          {ev.icon}
        </span>
        {bare}
      </span>
    ) : (
      title
    );
  const footer =
    editing && f && c ? (
      <>
        <Button onClick={() => (isNew ? onClose() : setEditing(false))}>{t('common.cancel')}</Button>
        <Button type="submit" variant="primary" busy={busy} disabled={!f.title.trim()}>
          {isNew ? t('common.add') : isSynced(c) ? t('cal.save_in', { where: providerOf(c) }) : t('common.save')}
        </Button>
      </>
    ) : undefined;
  return (
    <Dialog open title={head} onClose={onClose} onSubmit={editing ? () => void save() : undefined} footer={footer} size="md">
      {editing && f && c ? (
        <EditForm f={f} set={set} c={c} all={all} isNew={isNew} item={item} />
      ) : item ? (
        <div class="stack-sm cal-sheet">
          <p class="cal-sheet-when">
            {item.all_day ? timeText(item) === t('cal.all_day') ? dayLong(item.starts.slice(0, 10)) : timeText(item) : dayAndTime(item)}
            {ev?.repeat && <span class="muted"> · {ruleWords(ev.repeat)}{ev.repeat_skip ? ` · ${t(`cal.skip_${ev.repeat_skip}` as 'cal.skip_workdays_only')}` : ''}</span>}
          </p>
          {zonesText(item) && (
            <p class="cluster small">
              <Icon name="globe" size={14} />
              {zonesText(item)}
            </p>
          )}
          {!!clashes?.length && <ClashNote list={clashes} day={dayOf(item.starts)} role="note" />}
          <p class="cluster small">
            <span class={cx('cal-dot', `c-${item.colour ?? c?.colour ?? 'slate'}`)} aria-hidden="true" />
            {item.kind === 'holiday' ? (c?.name ?? t('cal.holiday')) : livesIn(c)}
            {item.detail !== 'full' && <Pill tone="neutral">{t(`cal.level_${item.detail}` as 'cal.level_busy')}</Pill>}
          </p>
          {(item.also_in?.length ?? 0) > 0 && (
            <p class="small">
              {t('cal.also_in')}: {item.also_in!.map((id) => all.find((x) => x.id === id)?.name ?? '').filter(Boolean).join(', ')}
              {c?.trusted && <span class="muted"> · {t('cal.one_way')}</span>}
            </p>
          )}
          {item.holiday && <p class="small muted">{item.holiday.off ? t('cal.day_off') : t('cal.not_day_off')}</p>}
          <PlaceView item={item} ev={ev} c={c} onKept={() => edit.event(item.calendar, item.event).then(setEv, () => undefined)} />
          {item.kind === 'event' && <WeatherRow item={item} />}
          {whom.length > 0 && (
            <p class="cluster small">
              {whom.map((p) => (
                <Avatar key={p.id} id={p.id} name={p.name} colour={p.colour} size="sm" status={false} />
              ))}
              {whom.map((p) => p.name).join(', ')}
            </p>
          )}
          {item.kind === 'event' && item.detail !== 'busy' && ev && (mayMark || !!ev.lists?.length || ev.icon || ev.star) && (
            <Marks ev={ev} item={item} c={c} may={mayMark} onEv={setEv} picking={picking} setPicking={setPicking} />
          )}
          {full && ev?.notes && <p class="cal-notes">{ev.notes}</p>}
          {full && !!ev?.reminders?.length && <p class="small muted">{ev.reminders.map((m) => remindText(m, item.all_day)).join(', ')}</p>}
          {failed === 'failed' && item.kind !== 'holiday' && <p class="small muted">{t('cal.read_failed')}</p>}
          {!ev && !failed && item.kind !== 'holiday' && <Spinner />}
          {meetingThere && (
            <p class="cal-note" role="note">
              <Icon name="users" size={16} />
              {c.source === 'link' ? t('cal.meeting_change_link') : t('cal.meeting_change_there', { where: providerOf(c) })}
            </p>
          )}
          {ev?.other && can.includes('edit') && (
            <div class="cal-note" role="note">
              <span>{t('cal.other_kept', { where: providerOf(c), until: dateTime(ev.other.until) })}</span>
              <Button size="sm" onClick={() => void restore()}>
                {t('cal.restore')}
              </Button>
            </div>
          )}
          {!meetingThere && can.length > 0 && (
            <div class="cluster cal-acts">
              {can.includes('edit') && ev && (
                <Button
                  icon="pencil"
                  onClick={() => {
                    setF(formOf(ev, item.calendar));
                    setEditing(true);
                  }}
                >
                  {t('common.edit')}
                </Button>
              )}
              {can.includes('move') && (
                <>
                  <Button size="sm" onClick={() => void shift(0, 1)}>
                    {t('cal.to_tomorrow')}
                  </Button>
                  {!item.all_day && (
                    <Button size="sm" onClick={() => void shift(15 * 60_000)}>
                      {t('cal.plus_15')}
                    </Button>
                  )}
                </>
              )}
              {can.includes('remove') && (
                <Button size="sm" variant="quiet" icon="trash" onClick={() => void drop()}>
                  {t('common.remove')}
                </Button>
              )}
            </div>
          )}
          {!meetingThere && !can.length && item.kind !== 'holiday' && c && !c.writable && <p class="small muted">{t('cal.see_only')}</p>}
          {item.origin && <p class="small muted">{t('cal.made_by_rule')}</p>}
          {ev?.changed && <p class="small muted">{t('cal.changed_at', { when: dateTime(ev.changed) })}</p>}
          {item.all_day && item.ends > item.starts && <p class="small muted">{`${calendarDay(item.starts.slice(0, 10))} – ${calendarDay(item.ends.slice(0, 10))}`}</p>}
        </div>
      ) : (
        <Spinner />
      )}
      {!item && !c && <p class="field-error">{t('cal.none_writable')}</p>}
    </Dialog>
  );
}

/** An event's icon, star and lists in its sheet: the icon changed at once, the star "Count down in the Kids view", the lists it links (links.tsx), and that these stay in HomeSM. */
function Marks({ ev, item, c, may, onEv, picking, setPicking }: { ev: Event; item: TimeItem; c?: Calendar; may: boolean; onEv: (e: Event) => void; picking: boolean; setPicking: (on: boolean) => void }) {
  /** Saves a mark at once: the whole event's, never one occurrence's. */
  const put = async (b: EventChange) => {
    try {
      const r = await edit.changeEvent(item.calendar, item.event, b);
      onEv('title' in r ? (r as Event) : await edit.event(item.calendar, item.event));
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  return (
    <div class="stack-sm cal-marks">
      {(may || ev.star) && (
        <SwitchRow label={t('cal.star')} hint={t('cal.star_hint')} checked={!!ev.star} disabled={!may} onChange={(v) => void put({ star: v })} />
      )}
      {picking && (
        <IconPick
          title={ev.title}
          icon={ev.icon ?? ''}
          onIcon={(i) => {
            setPicking(false);
            void put({ icon: i || null });
          }}
        />
      )}
      <Links ev={ev} item={item} c={c} may={may} onEv={onEv} />
      {may && (
        <p class="small muted cluster">
          <Icon name="lock" size={14} />
          {t('cal.own_marks')}
        </p>
      )}
    </div>
  );
}
