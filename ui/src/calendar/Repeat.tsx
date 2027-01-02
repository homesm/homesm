// How an event repeats, in the event's sheet: never, every N days, weeks
// (on chosen weekdays), months or years, until a day; a rule the editor does
// not know is kept as it is. It reads and writes the rule with Lists'
// readRule and writeRule (lists/todo/words.ts), UNTIL as a UTC date-time
// for a timed event, and says it with repeatWords. An event kept in HomeSM
// may also leave out the days the home's holidays name: only workdays, not
// on public holidays, not in school holidays, worked out by the core
// against the home's holiday areas and written out as EXDATE lines.
import { signal } from '@preact/signals';
import { api } from '../api/client';
import { Button, SelectField, TextField, cx } from '../kit/kit';
import { WEEKDAYS, type Freq, type Rule, type Weekday, readRule, repeatWords, writeRule } from '../lists/todo/words';
import { weekday } from '../text/format';
import { t } from '../text/t';
import type { RepeatSkip } from './api';

/** Whether the home takes school holidays in ("Not in school holidays" is offered then); null until read. */
export const schoolHolidays = signal<boolean | null>(null);
let schoolRead: Promise<void> | null = null;
export function readSchool(): Promise<void> {
  return (schoolRead ??= api.holidaySettings().then(
    (s) => void (schoolHolidays.value = !!s.home.school),
    () => void (schoolHolidays.value = null),
  ));
}

const FREQS: Freq[] = ['DAILY', 'WEEKLY', 'MONTHLY', 'YEARLY'];
const SKIPS: RepeatSkip[] = ['workdays_only', 'skip_public_holidays', 'skip_school_holidays'];

/** A rule as a sentence: "Every Monday and Thursday", "Every 2 weeks until 3 Mar 2027". */
export const ruleWords = (rule: string | null | undefined) => (rule ? repeatWords({ rule, after_done: false }) : '');

export function RepeatEditor({
  rule,
  skip,
  onRule,
  onSkip,
  endOf,
  first,
  holidays,
  school,
}: {
  rule: string | null;
  skip: RepeatSkip | null;
  onRule: (r: string | null) => void;
  onSkip: (s: RepeatSkip | null) => void;
  /** For a timed event: the instant its last day ends, for UNTIL in UTC. */
  endOf?: (day: string) => number;
  /** The weekday the event starts on, for a weekly rule's first choice. */
  first: Weekday;
  /** Whether the holiday-aware choices are offered (an event kept in HomeSM). */
  holidays: boolean;
  /** Whether the home has school holidays installed for one of its areas; unknown while read. */
  school?: boolean | null;
}) {
  const r: Rule | null = rule ? readRule({ rule, after_done: false }) : null;
  const set = (x: Partial<Rule>) => {
    const next: Rule = { ...(r ?? { freq: 'WEEKLY', every: 1, days: [first], after: false }), ...x, own: false };
    onRule(writeRule(next, endOf).rule);
  };
  const how = !r ? 'never' : r.own ? 'own' : r.freq;
  return (
    <fieldset class="stack-sm cal-repeat">
      <legend>{t('cal.repeats')}</legend>
      <SelectField
        label={t('cal.repeats')}
        hideLabel
        value={how}
        onValue={(v) => (v === 'never' ? onRule(null) : v === 'own' ? undefined : set({ freq: v as Freq, days: v === 'WEEKLY' ? (r?.days.length ? r.days : [first]) : [] }))}
        options={[
          { value: 'never', label: t('cal.repeat_never') },
          ...FREQS.map((f) => ({ value: f, label: t(`cal.repeat_${f.toLowerCase()}` as 'cal.repeat_daily') })),
          ...(r?.own ? [{ value: 'own', label: ruleWords(rule) }] : []),
        ]}
      />
      {r && !r.own && (
        <>
          <TextField
            type="number"
            label={t(`cal.every_${r.freq.toLowerCase()}` as 'cal.every_daily')}
            value={String(r.every)}
            min={1}
            max={99}
            onValue={(v) => set({ every: Math.min(99, Math.max(1, Number(v) || 1)) })}
          />
          {r.freq === 'WEEKLY' && (
            <div class="cal-weekdays" role="group" aria-label={t('cal.on_days')}>
              {WEEKDAYS.map((d, i) => {
                // A weekly rule without its days repeats on the day the event starts.
                const days = r.days.length ? r.days : [first];
                const on = days.includes(d);
                return (
                  <Button key={d} size="sm" variant={on ? 'primary' : 'secondary'} class={cx('cal-wd', on && 'is-on')} aria-pressed={on} onClick={() => set({ days: on ? days.filter((x) => x !== d) : [...days, d] })}>
                    {weekday(i)}
                  </Button>
                );
              })}
            </div>
          )}
          <TextField type="date" label={t('cal.until_day')} value={r.until ?? ''} onValue={(v) => set({ until: v || undefined })} />
          <p class="muted small">{ruleWords(rule)}</p>
        </>
      )}
      {r && holidays && (
        <SelectField
          label={t('cal.skip')}
          value={skip ?? ''}
          onValue={(v) => onSkip((v || null) as RepeatSkip | null)}
          hint={school === false ? t('cal.skip_school_missing') : t('cal.skip_hint')}
          options={[
            { value: '', label: t('cal.skip_none') },
            // Not in school holidays skips nothing in a home that takes none in.
            ...SKIPS.map((s) => ({ value: s, label: t(`cal.skip_${s}` as 'cal.skip_workdays_only'), disabled: s === 'skip_school_holidays' && school === false && skip !== s })),
          ]}
        />
      )}
    </fieldset>
  );
}
