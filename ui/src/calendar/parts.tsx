// How one time item is said and marked, wherever it shows (the tab, the
// agenda card, a wall panel's board): its title at the level the person
// sees it ("Busy" at `busy`, whatever else came with it), its time in the
// zone the tab shows and the region's 12 or 24 hours, with its own zone's
// beside it when it was written in another ("10:00 New York · 16:00 here"),
// until when an item of several days lasts, its colour with the colours of
// the other calendars that hold it, and never colour alone: a picture or an
// initial beside it.
import { Avatar } from '../kit/avatar';
import { Icon } from '../kit/icons';
import { cx } from '../kit/kit';
import { people } from '../state/system';
import { initials } from '../state/presence';
import { cityOf } from '../home/cards/zones';
import { calendarDay, textLocale, weekday } from '../text/format';
import { t } from '../text/t';
import type { Calendar, TimeItem } from './api';
import type { Clash } from './clash';
import { colourOf, whomOf } from './store';
import { addDays, clock, dayOf, homeZone, itemDays, weekdayOf, zone } from './time';

/** Where an item is, from `titles` up: nothing at `busy`, whatever came with it. */
export const placeOf = (it: Pick<TimeItem, 'detail' | 'place'>) => (it.detail === 'busy' ? undefined : it.place);
/** Whom an item is for, at `full` only. */
export const peopleOf = (it: Pick<TimeItem, 'detail' | 'people'>) => (it.detail === 'full' ? (it.people ?? []) : []);

/** An item's title as this person may read it, after its icon: none at `busy` (the core sends no icon there either), a holiday's name, else its own. */
export function titleOf(it: TimeItem): string {
  if (it.detail === 'busy') return t('cal.busy');
  return (it.icon ? `${it.icon} ` : '') + (it.title?.trim() || (it.kind === 'holiday' ? t('cal.holiday') : t('cal.untitled')));
}

/** A birthday's title in the app's languages: its event gets a cake where it has no icon of its own. */
const BIRTHDAY = 
  /birthday|geburtstag|rojstn|народжен|рожден ден|narozenin|narodenin|fødselsdag|bursdag|födelsedag|verjaardag|γενέθλια|cumpleaños|sünnipäev|syntymäpäiv|synttäri|anniversaire|rođendan|születésnap|szülinap|compleanno|誕生日|생일|gimtadien|dzimšanas dien|urodzin|aniversário|de naștere|วันเกิด|生日/i;
/** An item's title as the tab's views draw it: with its icon, and a cake on a birthday that has none. */
export function chipTitle(it: TimeItem): string {
  const title = titleOf(it);
  return !it.icon && it.kind === 'event' && it.detail !== 'busy' && BIRTHDAY.test(title) ? `🎂 ${title}` : title;
}

/** "09:00–10:30", "All day", "Until 14:00", "From 22:00" for one day it touches. */
export function timeText(it: Pick<TimeItem, 'starts' | 'ends' | 'all_day'>, day?: string): string {
  if (it.all_day) {
    const last = (it.ends || it.starts).slice(0, 10);
    return last > it.starts.slice(0, 10) && !day ? t('cal.days_span', { from: calendarDay(it.starts.slice(0, 10)), to: calendarDay(last) }) : t('cal.all_day');
  }
  const s = Date.parse(it.starts);
  const e = Date.parse(it.ends);
  if (day) {
    const startsBefore = dayOf(s) < day;
    const endsAfter = dayOf(e - 1) > day;
    if (startsBefore && endsAfter) return t('cal.all_day');
    if (startsBefore) return t('cal.until', { time: clock(e) });
    if (endsAfter) return t('cal.from', { time: clock(s) });
  }
  return e > s ? `${clock(s)}–${clock(e)}` : clock(s);
}

/** A timed item over several days: "Fri 18:00 – Sun 14:00". */
export const spanText = (it: TimeItem) => {
  const [a, b] = itemDays(it);
  return `${weekday(weekdayOf(a))} ${clock(it.starts)} – ${weekday(weekdayOf(b))} ${clock(it.ends)}`;
};

/** For a row on a day before an item's last: "until Sun, Nov 29", with its end's time for a timed one. */
export function untilText(it: TimeItem, day: string): string {
  const last = itemDays(it)[1];
  if (last <= day) return '';
  const d = new Intl.DateTimeFormat(textLocale(), { weekday: 'short', month: 'short', day: 'numeric', timeZone: 'UTC' }).format(new Date(`${last}T12:00:00Z`));
  return t('cal.lasts_until', { day: it.all_day ? d : `${d} ${clock(it.ends)}` });
}

/**
 * An item written in another zone than the tab shows, both times: "10:00 New
 * York · 16:00 here"; one with an end of its own zone (a flight), "Departs
 * 10:00 London · arrives 13:00 New York" and the arrival here when that is
 * another zone again; a time that falls on another day than the one the
 * item is shown on says its weekday ("21:00 Tue New York · 03:00 here").
 * Nothing for whole days, nor at `busy`: the zone goes with the title.
 */
export function zonesText(it: TimeItem): string {
  // A time a calendar wrote in UTC is in no zone of its own.
  const z = (it.zone && !/UTC|GMT/.test(it.zone) && it.zone) || homeZone();
  if (it.all_day || it.detail === 'busy' || (z === zone() && !it.end_zone)) return '';
  const s = it.starts;
  // A time on another day in its zone than the day it is shown on says that day: "21:00 Tue".
  const shown = dayOf(s);
  const at = (when: string, tz?: string) => {
    const d = dayOf(when, tz);
    return d === shown ? clock(when, tz) : `${clock(when, tz)} ${weekday(weekdayOf(d))}`;
  };
  const e = it.end_zone;
  if (!e) return `${at(s, z)} ${cityOf(z)} · ${t('cal.here', { time: clock(s) })}`;
  const flight = t('cal.flight', { start: at(s, z), from: cityOf(z), end: at(it.ends, e), to: cityOf(e) });
  return e === zone() ? flight : `${flight} (${t('cal.here', { time: at(it.ends) })})`;
}

/** A day of the home as a clock shows it, in the UI language: Wednesday 25 November (a date, never an instant, so no zone moves it). */
export const dayLong = (day: string) => new Intl.DateTimeFormat(textLocale(), { weekday: 'long', day: 'numeric', month: 'long', timeZone: 'UTC' }).format(new Date(`${day}T12:00:00Z`));

/** A day's heading: "Today", "Tomorrow" or the weekday, and the date. */
export function dayHeading(day: string, todayIs: string): string {
  const d = dayLong(day);
  if (day === todayIs) return t('cal.today_day', { day: d });
  if (day === addDays(todayIs, 1)) return t('cal.tomorrow_day', { day: d });
  return d;
}

/** The colours of an item: its own, then those of the other calendars that hold it. */
export function coloursOf(it: TimeItem, all: Calendar[] | null): string[] {
  const own = colourOf(it, all);
  const more = (it.also_in ?? []).map((id) => all?.find((c) => c.id === id)?.colour).filter((c): c is NonNullable<typeof c> => !!c && c !== own);
  return [own, ...new Set(more)];
}

/**
 * The mark beside an item, so that colour is never the only cue: the picture or initials of the person it is most for (its
 * first person, else its calendar's: a child's calendar is the child's, not the Host's who owns it), else its calendar's
 * initial. With people switched off, of the first one on (`face`); on paper as ever.
 */
export function ItemMark({ it, all, size = 'sm' }: { it: TimeItem; all: Calendar[] | null; size?: 'sm' | 'md' }) {
  if (it.kind === 'holiday')
    return (
      <span class="cal-mark is-holiday" aria-hidden="true">
        <Icon name="star" size={12} />
      </span>
    );
  const of = (who?: string | null) => {
    const p = people.value?.find((x) => x.id === who);
    return p ? (
      <Avatar id={p.id} name={p.name} colour={p.colour} size={size} status={false} />
    ) : (
      <span class={cx('cal-mark', `c-${colourOf(it, all)}`)} aria-hidden="true">
        {initials(all?.find((x) => x.id === it.calendar)?.name ?? '?').slice(0, 1)}
      </span>
    );
  };
  const first = of(whomOf(it, all)[0]);
  return it.face === undefined ? first : [of(it.face), <span class="cal-paper">{first}</span>];
}

/** The list sign after a title: the event links a list the person may see (the core leaves out the links of the others). */
export const ListSign = ({ it }: { it: TimeItem }) => (it.lists?.length ? <Icon name="checklist" size={12} class="cal-sign" label={t('cal.has_list')} /> : null);

/** The small signs after a title: a list, a star (counted down in the Kids view), a repeat, a meeting, a private event, and with `zones` another time zone. */
export function Signs({ it, zones }: { it: TimeItem; zones?: boolean }) {
  return (
    <>
      <ListSign it={it} />
      {it.star && <Icon name="star" size={12} class="cal-sign" />}
      {zones && zonesText(it) && <Icon name="globe" size={12} class="cal-sign" />}
      {it.repeats && <Icon name="refresh" size={12} class="cal-sign" />}
      {it.meeting && <Icon name="users" size={12} class="cal-sign" />}
      {it.detail === 'busy' && <Icon name="lock" size={12} class="cal-sign" />}
    </>
  );
}

/** A person's name in a clash, "Someone" for one the reader does not know. */
export const nameOf = (id: string) => people.value?.find((p) => p.id === id)?.name ?? t('cal.someone');

/** A clash in words: "Clashes with Piano, 16:00–17:00"; with an item seen at `busy`, "Mia is busy 16:00–17:00", never a title the reader may not see. */
export const clashText = (c: Clash, time = timeText(c.it)) => (c.it.detail === 'busy' ? t('cal.clash_busy', { name: nameOf(c.who), time }) : t('cal.clash_with', { what: titleOf(c.it), time }));
export const clashWords = (list: Clash[]) => list.map((c) => clashText(c)).join('; ');

/** The mark of an item's clashes, never colour alone: a warn sign whose words say them. */
export function ClashSign({ list }: { list?: Clash[] }) {
  if (!list?.length) return null;
  const w = clashWords(list);
  return (
    <span class="cal-sign cal-clash" role="img" aria-label={w} title={w}>
      <Icon name="warn" size={12} />
    </span>
  );
}

/** The colours of an item's box: its tint (`--cal-c`) and a stripe of every calendar that holds it (`--cal-stripe`, an image, as a border's edge takes one). */
export function paint(colours: string[]): Record<string, string> {
  const n = Math.max(1, colours.length);
  const stops = colours.map((c, i) => `var(--cal-${c}) ${(i / n) * 100}% ${((i + 1) / n) * 100}%`).join(', ');
  return { '--cal-c': `var(--cal-${colours[0] ?? 'slate'})`, '--cal-stripe': `linear-gradient(to bottom, ${stops || 'var(--cal-slate), var(--cal-slate)'})` };
}

/** A small label of a day's type, beside its heading: only the types that are not an ordinary day. */
export function DayType({ type }: { type?: string }) {
  if (!type || type === 'workday' || type === 'weekend') return null;
  return <span class={cx('cal-daytype', `is-${type}`)}>{t(`cal.daytype_${type}` as 'cal.daytype_vacation')}</span>;
}

/** One item as a row: its mark, its time, its title, its clashes in words and where. */
export function ItemRow({ it, all, day, onOpen, clash }: { it: TimeItem; all: Calendar[]; day?: string; onOpen: (it: TimeItem) => void; clash?: Clash[] }) {
  const colours = coloursOf(it, all);
  const until = day && untilText(it, day);
  const zones = zonesText(it);
  return (
    <li>
      <button type="button" class={cx('cal-row', it.status === 'cancelled' && 'is-cancelled', it.kind === 'holiday' && 'is-holiday')} style={paint(colours)} onClick={() => onOpen(it)}>
        <ItemMark it={it} all={all} />
        <span class="cal-row-time num">
          {timeText(it, day)
            .split('–')
            .map((p, i, a) => (
              <span key={i}>{i < a.length - 1 ? `${p}–` : p}</span>
            ))}
        </span>
        <span class="cal-row-text">
          <span class="cal-row-title">
            {chipTitle(it)}
            <Signs it={it} />
            {until && <span class="muted"> · {until}</span>}
          </span>
          {!!clash?.length && (
            <span class="cal-row-sub cal-row-clash">
              <Icon name="warn" size={12} class="cal-sign" /> {clashWords(clash)}
            </span>
          )}
          {zones && (
            <span class="cal-row-sub">
              <Icon name="globe" size={12} class="cal-sign" /> {zones}
            </span>
          )}
          {placeOf(it) && <span class="cal-row-sub">{placeOf(it)}</span>}
        </span>
      </button>
    </li>
  );
}
