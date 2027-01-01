// Weekly periods of days and hours: a schedule helper's, and the hours a
// person's rights apply. A week of bars to see them, and an editor that adds
// and removes periods. A period whose end is before its start runs past
// midnight; 24:00 is the end of a day.
import { useState } from 'preact/hooks';
import { Button, IconButton, TextField } from '../kit/kit';
import { weekday } from '../text/format';
import { t } from '../text/t';

export type Day = 'mon' | 'tue' | 'wed' | 'thu' | 'fri' | 'sat' | 'sun';
export interface Period {
  days: Day[];
  from: string;
  to: string;
}

export const DAYS: Day[] = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'];

export function WeekView({ periods }: { periods: Period[] }) {
  const mins = (s: string) => {
    const [h, m] = s.split(':').map(Number);
    return (h ?? 0) * 60 + (m ?? 0);
  };
  const spans = (day: Day) => {
    const out: [number, number][] = [];
    const prev = DAYS[(DAYS.indexOf(day) + 6) % 7]!;
    for (const p of periods) {
      const a = mins(p.from);
      const b = mins(p.to);
      if (p.days.includes(day)) out.push(b > a ? [a, b] : [a, 1440]);
      if (b <= a && b > 0 && p.days.includes(prev)) out.push([0, b]);
    }
    return out;
  };
  return (
    <div class="week" aria-hidden="true">
      {DAYS.map((d, i) => (
        <div class="week-row" key={d}>
          <span class="week-day">{weekday(i)}</span>
          <span class="week-bar">
            {spans(d).map(([a, b], j) => (
              <span class="week-on" key={j} style={{ insetInlineStart: `${(a / 1440) * 100}%`, inlineSize: `${((b - a) / 1440) * 100}%` }} />
            ))}
          </span>
        </div>
      ))}
    </div>
  );
}

/** `days`: the days a new period starts with (Monday to Friday, else). */
export function WeekEditor<P extends Period>({ value, onChange, max, days: first }: { value: P[]; onChange: (v: P[]) => void; max?: number; days?: Day[] }) {
  const [days, setDays] = useState<Day[]>(first ?? ['mon', 'tue', 'wed', 'thu', 'fri']);
  const [from, setFrom] = useState('07:00');
  const [to, setTo] = useState('22:00');
  const flip = (d: Day) => setDays(days.includes(d) ? days.filter((x) => x !== d) : DAYS.filter((x) => x === d || days.includes(x)));
  const full = max !== undefined && value.length >= max;
  return (
    <div class="stack-sm">
      <WeekView periods={value} />
      {value.map((p, n) => (
        <div class="cluster" key={n}>
          <span class="grow">
            {p.days.map((d) => weekday(DAYS.indexOf(d))).join(', ')}: {p.from}–{p.to}
          </span>
          <IconButton icon="x" size="sm" label={t('common.remove')} onClick={() => onChange(value.filter((_, j) => j !== n))} />
        </div>
      ))}
      {!full && (
        <fieldset class="stack-sm period-new">
          <legend>{t('helper.add_period')}</legend>
          <div class="chips">
            {DAYS.map((d, i) => (
              <button type="button" class="chip" aria-pressed={days.includes(d)} key={d} onClick={() => flip(d)}>
                {weekday(i)}
              </button>
            ))}
          </div>
          <div class="form-row">
            <TextField label={t('ed.from')} type="time" value={from} onValue={setFrom} />
            <TextField label={t('ed.time_to')} type="time" value={to} onValue={setTo} hint={to < from ? t('helper.past_midnight') : undefined} />
          </div>
          <div>
            <Button size="sm" icon="plus" disabled={!days.length || from === to || !from || !to} onClick={() => onChange([...value, { days, from, to: to === '00:00' ? '24:00' : to } as P])}>
              {t('helper.add_period')}
            </Button>
          </div>
        </fieldset>
      )}
    </div>
  );
}
