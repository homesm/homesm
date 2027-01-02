// The settings "More options" adds, each said in one sentence, for the
// sheets while the switch is off: when a card, a room, a page or a badge
// shows ("Shown on weekdays from 7:00 to 9:00 and on a wall panel."), what a
// tap and a hold do, a graph's other values, a room's status line. A card
// set up with more options is changed without the switch as any other, and
// keeps them (a change spreads the card it changes).
import type { CardAction, CardCondition } from '../../api/types';
import { groupName, groups } from '../../people/groups';
import { people } from '../../state/system';
import { list, num, timeOfDay, weekday } from '../../text/format';
import { modeName, partName, valueName, boolText, optionName } from '../../text/names';
import { t } from '../../text/t';
import { deviceById } from '../model';
import { pageOf } from '../screen';
import type { StatusKey } from '../Status';
import { DAYS } from '../when';

type Time = NonNullable<CardCondition['time']>;

/** Whether a condition is one the simple "Show it" offers: none, who is home, the sun, or a value. */
export const simpleWhen = (w: CardCondition | null | undefined) => !w || !!(w.people || w.sun || w.value);

const cap = (s: string) => s.charAt(0).toLocaleUpperCase() + s.slice(1);

/** "on weekdays from 7:00 to 9:00", "at the weekend", "from 22:00 to 6:00". */
export function timeWords(x: Time): string {
  const d = x.days ?? [];
  const has = (list: string[]) => d.length === list.length && list.every((v) => d.includes(v as never));
  const days = !d.length || d.length === 7 ? '' : has(['mon', 'tue', 'wed', 'thu', 'fri']) ? t('sum.weekdays') : has(['sat', 'sun']) ? t('sum.weekend') : t('sum.on_days', { days: list(DAYS.flatMap((day, i) => (d.includes(day) ? [weekday(i, 'long')] : []))) });
  const time = x.from && x.to ? t('sum.from_to', { from: timeOfDay(x.from), to: timeOfDay(x.to) }) : '';
  if (days && time) return t('sum.days_time', { days, time });
  return days || time || t('sum.every_day');
}

/** A person's or a group's name, as this person can see it. */
const personName = (id: string) => people.value?.find((p) => p.id === id)?.name ?? id;
const groupNameOf = (id: string) => {
  const g = groups.value?.find((x) => x.id === id);
  return g ? groupName(g) : id;
};

/** A condition in words, without "Shown": "while someone is home and on a wall panel". */
export function whenWords(w: CardCondition, inner = false): string {
  if (w.all || w.any) {
    const words = list((w.all ?? w.any)!.map((x) => whenWords(x, true)), w.all ? 'conjunction' : 'disjunction');
    return inner ? `(${words})` : words;
  }
  if (w.people) return t(`sum.people_${w.people}`);
  if (w.sun) return t(w.sun === 'down' ? 'sum.sun_down' : 'sum.sun_up');
  if (w.time) return timeWords(w.time);
  if (w.mode) return t('sum.mode', { mode: modeName(w.mode) });
  if (w.person) return t('sum.person', { name: personName(w.person) });
  if (w.group) return t('sum.group', { name: groupNameOf(w.group) });
  if (w.screen) return t(`sum.screen_${w.screen}`);
  const v = w.value;
  if (!v) return '';
  const d = deviceById.value.get(v.device);
  const part = d?.parts.find((p) => p.id === v.part);
  const name = `${d && part ? partName(d, part) : v.device} · ${valueName(v.capability, v.value)}`;
  if (v.above !== undefined) return t('sum.value_above', { name, number: num(v.above, 3) });
  if (v.below !== undefined) return t('sum.value_below', { name, number: num(v.below, 3) });
  const state = typeof v.equals === 'boolean' ? boolText(v.capability, v.value, v.equals) : optionName(String(v.equals ?? ''), v.capability);
  return t('sum.value_is', { name, state });
}

/** "Shown on weekdays from 7:00 to 9:00 and on a wall panel." */
export const shownWords = (w: CardCondition) => t('sum.shown', { when: whenWords(w) });

/** What an action does, in words: "opens Bedtime", "runs Good night". */
export function doesWords(a: CardAction, runName: (a: CardAction) => string, room = false): string {
  switch (a.action) {
    case 'switch':
      return t('sum.does_switch');
    case 'open':
      return t(room ? 'sum.does_open_room' : 'sum.does_open');
    case 'page':
      return t('sum.does_page', { name: pageOf(a.page)?.name || a.page || '' });
    case 'run':
      return t('sum.does_run', { name: runName(a) });
  }
}

/** "A tap opens Bedtime and a hold runs Good night."; nothing when neither is set. */
export function tapWords(tap: CardAction | undefined, hold: CardAction | undefined, runName: (a: CardAction) => string, room = false): string {
  const said = [...(tap ? [t('sum.tap', { does: doesWords(tap, runName, room) })] : []), ...(hold ? [t('sum.hold', { does: doesWords(hold, runName, room) })] : [])];
  return said.length ? `${cap(list(said))}.` : '';
}

/** "Its status line: Doors and windows open · The lights on · The temperature." */
export function statusWords(items: readonly StatusKey[]): string {
  return items.length ? t('sum.status', { items: items.map((k) => t(`edit.status_${k}`)).join(' · ') }) : t('sum.status_none');
}

/** "Weather: shown in daylight · Alerts: shown for Amy." */
export function badgesWords(map: Partial<Record<string, CardCondition>>): string {
  return Object.entries(map)
    .filter((e): e is [string, CardCondition] => !!e[1])
    .map(([b, w]) => t('sum.badge', { badge: t(`edit.badge_${b as 'mode'}`), when: whenWords(w) }))
    .join(' · ');
}
