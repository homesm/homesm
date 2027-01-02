// Adding an event from the Calendar tab's typed field, loaded when the field
// is first focused (or on the first add, whichever comes first): what the
// field read as chips, each dropped back into the words with a tap; the event
// a reading makes, on its day and time with the person's length, else all day
// on the day shown, with the person's default reminder; and saving it in the
// calendar it goes to, with Undo. A word with # names a list the person
// sees ("#Shopping"), which the event links, else it is a tag; the event's
// icon is the one its title's words suggest (emoji/words.ts). A time that
// clashes with another of its people's events has a chip that says so
// ("Clashes with Piano 16:00", clash-read.ts); it never stops the add.
import { Icon } from '../kit/icons';
import { type List, lists } from '../lists/api';
import type { Kept, Reading } from '../lists/shop/read';
import { type Rule, WEEKDAYS, writeRule } from '../lists/todo/words';
import { errorText } from '../state/errors';
import { toast } from '../state/toasts';
import { dayWord, duration, list, timeOfDay, weekday } from '../text/format';
import { t } from '../text/t';
import type { Calendar, EventChange } from './api';
import { edit, isOperation } from './edit';
import type { Draft } from './CalendarTab';
import { isOff } from './clash';
import { chipText, clashesOver, spansOf, useClashes } from './clash-read';
import { setView, settings, whose } from './store';
import { addDays, instant, minutesOf, startOf, zone } from './time';
import './add.css';

/** The lists the person sees, for "#Shopping": read as the field is first used and again each time it is
 *  focused, so that a list made since (with "New list" in a sheet, on another device) is a link. */
let known: List[] = [];
export const readLists = () => lists.all().then((l) => void (known = l), () => undefined);
void readLists();
/** The emoji words, for the event's icon. */
let emoji: typeof import('../emoji/words') | null = null;
void import('../emoji/words').then((m) => void (emoji = m));

/** A list's name as a # word names it: in lower case, without spaces. */
const hashName = (s: string) => s.replace(/\s+/g, '').toLocaleLowerCase();

/** What was typed without its # words, the lists they name (3 at most) and the tags the others are. */
export function hashes(text: string, have: List[] = known): { title: string; lists: List[]; tags: string[] } {
  const found: List[] = [];
  const tags: string[] = [];
  const title = text
    .replace(/(^|\s)#([^\s#]+)/gu, (_, sp: string, w: string) => {
      const l = have.find((x) => hashName(x.name) === w.toLocaleLowerCase());
      if (l && !found.includes(l) && found.length < 3) found.push(l);
      else if (!l) tags.push(w.slice(0, 32));
      return sp;
    })
    .replace(/\s+/g, ' ')
    .trim();
  return { title: title || text.trim(), lists: found, tags: [...new Set(tags)].slice(0, 10) };
}

/** The event a reading makes: on its day and time with the person's length, else all day on the day shown. */
export function eventOf(r: Reading, day: string): EventChange {
  const minutes = r.minutes ?? settings().event_minutes ?? 60;
  const d = r.due?.day ?? day;
  const timed = !!r.due?.at;
  const starts = timed ? instant(d, minutesOf(r.due!.at!)) : 0;
  const h = hashes(r.text);
  const body: EventChange = timed ? { title: h.title, all_day: false, starts: new Date(starts).toISOString(), ends: new Date(starts + minutes * 60_000).toISOString() } : { title: h.title, all_day: true, starts: d, ends: d };
  if (h.lists.length) body.lists = h.lists.map((l) => l.id);
  if (h.tags.length) body.tags = h.tags;
  const icon = emoji?.iconFor(h.title);
  if (icon) body.icon = icon;
  if (r.people?.length) body.people = r.people.map((p) => p.id);
  if (r.repeat) {
    const rule: Rule = { freq: r.repeat.freq, every: r.repeat.every, days: r.repeat.days as Rule['days'], after: false };
    body.repeat = writeRule(rule, timed ? (x) => startOf(addDays(x, 1)) - 1000 : undefined).rule;
  }
  const remind = timed ? settings().reminder : settings().all_day_reminder;
  if (remind !== undefined && remind > 0) body.reminders = [remind];
  return body;
}

/** The sheet's draft of what was typed, for the pencil. */
export function draftOf(r: Reading, day: string, calendar: string): Draft {
  const b = eventOf(r, day);
  return { calendar, starts: b.starts!, ends: b.ends!, all_day: !!b.all_day, title: b.title, people: b.people, repeat: b.repeat ?? undefined, reminders: b.reminders ?? [], icon: b.icon ?? undefined, lists: b.lists };
}

/** Adds what was typed to a calendar, after the questions a synced calendar asks; says so with Undo. True once it is added. */
export async function addTyped(r: Reading, day: string, where: Calendar, setBusy: (on: boolean) => void): Promise<boolean> {
  // A synced event's icon, lists and people are the core's own: kept with the write and
  // attached once its module names the event.
  const body = eventOf(r, day);
  const { askThere, saving, saidSaved } = await import('./ask');
  if (!(await askThere(where))) return false;
  setBusy(true);
  const done = await saving(where, () => edit.addEvent(where.id, body));
  setBusy(false);
  if (done === null) return false;
  setView((v) => ({ ...v, last: { ...v.last, calendar: where.id } }), true);
  // The title saved, without the # words that became links and tags.
  const what = r.due ? `${body.title} · ${dayWord(r.due.day)}${r.due.at ? ` ${timeOfDay(r.due.at)}` : ''}` : (body.title ?? r.text);
  if (isOperation(done)) saidSaved(done, where, t('cal.added_to', { what, name: where.name }));
  else
    toast({
      tone: 'ok',
      text: t('cal.added_to', { what, name: where.name }),
      ttl: 8000,
      key: 'undo',
      actions: [{ label: t('common.undo'), run: () => edit.removeEvent(where.id, done.id).catch((e) => toast({ tone: 'warn', text: errorText(e) })) }],
    });
  return true;
}

/** What the field read, as chips that each drop back into the words with a tap; nothing while it read only words. `into` names the calendar it goes to, when there is a choice; a time that clashes there says so. */
export function Reads({ r, kept, onKept, into, day, where }: { r: Reading; kept: Kept; onKept: (k: Kept) => void; into?: string; day: string; where: Calendar }) {
  const h = hashes(r.text);
  // A time it read: what it clashes with for its people, else for the calendar's.
  const b = r.due?.at ? eventOf(r, day) : null;
  const s = b ? Date.parse(b.starts!) : 0;
  const e = b ? Date.parse(b.ends!) : 0;
  const who = b?.people?.length ? b.people : whose(where);
  const key = b && who.length && !isOff(where) && e - s < 86400_000 ? [s, e, b.repeat, who].join(' ') : '';
  const found = useClashes(key, () => clashesOver(spansOf(r.due!.day, minutesOf(r.due!.at!), e - s, zone(), b!.repeat), who));
  if (!r.due && !r.minutes && !r.repeat && !r.people && !h.lists.length && !h.tags.length) return null;
  const chip = (k: keyof Kept, label: string) => (
    <button type="button" class="cal-read" key={k} onClick={() => onKept({ ...kept, [k]: true })} aria-label={t('cal.read_drop', { what: label })}>
      {label}
      <Icon name="x" size={12} />
    </button>
  );
  const repeatText = r.repeat
    ? r.repeat.days.length
      ? t('cal.read_every_day', { day: list(r.repeat.days.map((d) => weekday(WEEKDAYS.indexOf(d as (typeof WEEKDAYS)[number]), 'long'))) })
      : t(`cal.read_${r.repeat.freq.toLowerCase()}` as 'cal.read_weekly', { count: r.repeat.every })
    : '';
  return (
    <div class="cal-reads" aria-live="polite">
      {r.due && chip('due', r.due.at ? `${dayWord(r.due.day)} ${timeOfDay(r.due.at)}` : dayWord(r.due.day))}
      {r.minutes && chip('minutes', duration(r.minutes * 60))}
      {r.repeat && chip('repeat', repeatText)}
      {r.people && chip('person', r.people.map((p) => p.name).join(', '))}
      {h.lists.map((l) => (
        <span class="cal-read is-list" key={l.id}>
          {`${l.kind === 'shopping' ? '🛒' : '📝'} ${l.name} · ${t('cal.list_left', { count: l.open })}`}
        </span>
      ))}
      {h.tags.map((x) => (
        <span class="cal-read is-tag" key={x}>{`# ${x}`}</span>
      ))}
      {into !== undefined && <span class="cal-read is-into">{t('cal.read_into', { name: into })}</span>}
      {found[0] && (
        <span class="cal-read is-clash">
          <Icon name="warn" size={12} />
          {chipText(found[0], r.due!.day)}
          {found.length > 1 && ` · ${t('cal.more_n', { count: found.length - 1 })}`}
        </span>
      )}
    </div>
  );
}
