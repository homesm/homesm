// The agenda card, a chunk loaded with the first one shown: next up in the
// calendars, today and tomorrow (or today alone), with today's holiday or
// bin day first; the calendars it names, else one of the person's sets,
// else every calendar they see (`GET /calendar/items`, again when the topic
// `calendar` says so, and at the home's midnight). At the level of the
// person whose screen it is (a wall panel's person): an item they see at
// `busy` is "Busy", never its title. One event on a small card, 3 on a wide
// one, 7 on a large one, up to 20 at the whole width, and more where the card
// has room for them (rows.tsx), each with the list
// sign after its title where it links a list the person sees, then the
// weather at its place (its picture and highest temperature; the picture
// alone on a small card; nothing for an item at `busy`); a tap opens the
// Calendar tab.
import { timeNow } from '../../text/format';
import { t } from '../../text/t';
import { useDay } from '../../lists/todo/words';
import { usePeople } from '../../lists/todo/who';
import { ItemMark, ListSign, timeText, titleOf } from '../../calendar/parts';
import { isNothing, keyOf, selectionOf, useCalendars, useItems } from '../../calendar/store';
import { addDays, itemDays, startOf } from '../../calendar/time';
import { WeatherMark } from '../../calendar/forecast';
import type { CardSize } from '../cards';
import { Frame, Rows, type CardProps } from './frame';
import '../../calendar/items.css';
import './agenda.css';

const FIT: Record<CardSize, number> = { small: 1, wide: 3, large: 7, full: 20 };

export function AgendaCard({ card, size }: CardProps<'agenda'>) {
  const { all, view } = useCalendars();
  usePeople();
  const today = useDay();
  const o = card.options ?? {};
  const days = o.days ?? 2;
  const set = o.set ? view?.sets.find((s) => s.id === o.set) : undefined;
  const sel = !all || !view ? null : o.calendars?.length ? { calendars: o.calendars, people: [] } : selectionOf(set);
  const read = useItems(startOf(today), startOf(addDays(today, days)), sel);
  const now = timeNow();
  const items = (read.items ?? []).filter((it) => it.status !== 'cancelled' && !it.declined && (it.all_day || Date.parse(it.ends) > now));
  // Today's holiday and whole-day items first, then what comes, soonest first.
  const holidays = items.filter((it) => it.kind === 'holiday' && itemDays(it)[0] <= today);
  const rest = items.filter((it) => !holidays.includes(it)).sort((a, b) => Number(itemDays(a)[0] > today) - Number(itemDays(b)[0] > today) || Number(b.all_day) - Number(a.all_day) || Date.parse(a.starts) - Date.parse(b.starts));
  const fit = Math.min(o.items ?? FIT[size], FIT[size]);
  const shown = rest.slice(0, fit);
  const todays = rest.filter((it) => itemDays(it)[0] <= today).length;
  const state = read.items === null ? t('value.none') : sel && all && isNothing(sel, all) ? t('cal.none_chosen') : todays ? t('cal.n_today', { count: todays }) : t('cal.nothing_today');
  return (
    <Frame icon="calendar" name={card.name || t('edit.type_agenda')} state={state} href="/calendar" class="card-agenda">
      {(holidays.length > 0 || shown.length > 0) && size !== 'small' && (
        <Rows
          class="cal-card-items"
          items={rest}
          base={fit}
          most={o.items}
          lead={holidays.map((it) => (
            <li key={keyOf(it)} class="card-item cal-card-holiday">
              <ItemMark it={it} all={all} />
              <span class="grow">{titleOf(it)}</span>
            </li>
          ))}
          more={(count) => t('cards.more_items', { count })}
          draw={(it) => {
            const day = itemDays(it)[0] < today ? today : itemDays(it)[0];
            return (
              <li key={keyOf(it)} class="card-item">
                <ItemMark it={it} all={all} />
                <span class="cal-card-time small num">{day > today ? t('cal.tomorrow_short', { time: it.all_day ? t('cal.all_day') : timeText(it, day) }) : timeText(it, day)}</span>
                <span class="cal-card-title">{titleOf(it)}</span>
                <ListSign it={it} />
                <WeatherMark it={it} />
              </li>
            );
          }}
        />
      )}
      {size === 'small' && shown[0] && (
        <span class="card-body small cal-card-next">
          {`${timeText(shown[0], today)} ${titleOf(shown[0])}`} <WeatherMark it={shown[0]} short />
        </span>
      )}
    </Frame>
  );
}
