// A person's wake-up alarm (docs/contracts/api.md, "A wake-up alarm"): the
// form its settings share on the helpers page and in Settings › Calendar
// (the times per weekday with Mon–Fri and Sat–Sun, what it skips, earlier
// for an early event, snooze; on the helpers page also whose it is, the
// minutes of "before the ring", how long it rings and its notification),
// the preview of its next rings from its values and the person's own day
// types, and Settings › Calendar's "Wake-up alarm", which makes or changes
// the viewer's own, tries it and opens "Wake up with the home" for it.
import { useEffect, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { api } from '../api/client';
import type { Device, HelperSettings } from '../api/types';
import { Button, Card, SelectField, SwitchRow, TextField } from '../kit/kit';
import { command, shown } from '../state/commands';
import { errorText } from '../state/errors';
import { devices, useTopics } from '../state/live';
import { loadPeople, people, session } from '../state/system';
import { toast } from '../state/toasts';
import { dayAhead, dayName, duration, time, timeOfDay, weekday } from '../text/format';
import { t, type Key } from '../text/t';
import { cal } from '../calendar/api';
import { addDays, dayOf, DAY_KEYS, type DayKey, homeZone, minuteOf, weekdayOf } from '../calendar/time';

type Times = NonNullable<HelperSettings['times']>;
type Skip = NonNullable<HelperSettings['skip']>[number];
type Early = NonNullable<HelperSettings['early']>;

/** The core's defaults (api.md): what an alarm skips, how much earlier for an early event. */
export const DEFAULT_SKIP: Skip[] = ['vacation', 'day_off', 'public_holiday'];
export const DEFAULT_EARLY: Early = { lead: 45, earliest: '05:30' };
const WEEK: DayKey[] = ['mon', 'tue', 'wed', 'thu', 'fri'];
const WEEKEND: DayKey[] = ['sat', 'sun'];
const LEADS = [15, 30, 45, 60, 90, 120];
const SNOOZES = [5, 9, 10, 15, 20, 30];
const AHEADS = [0, 15, 30, 45, 60, 90, 120];
const RING_FOR = [5, 10, 15, 30, 60, 120];

/** A new alarm for a person: Monday to Friday at 07:00, the defaults for the rest. */
export const newAlarm = (person: string): HelperSettings => ({ type: 'alarm', person, times: Object.fromEntries(WEEK.map((d) => [d, '07:00'])), skip: DEFAULT_SKIP, early: DEFAULT_EARLY, snooze: 9 });

/** Whether an alarm rings on some day of the week. */
export const ringsSometime = (s: HelperSettings) => Object.values(s.times ?? {}).some(Boolean);

/** The alarms of the home, for a person or for anyone. */
export const alarmsOf = (person?: string) => (devices.value ?? []).filter((d) => d.helper?.type === 'alarm' && (!person || d.helper.person === person));

const minutes = (list: number[], now: number | undefined) => [...new Set([...list, ...(now === undefined ? [] : [now])])].sort((a, b) => a - b).map((m) => ({ value: String(m), label: m ? duration(m * 60) : t('wake.block_nothing') }));

/** An alarm's settings; `full` adds the minutes before the ring, how long it rings and its notification, `whose` the person it is for (chosen once: it stays). */
export function AlarmForm({ s, set, full, whose }: { s: HelperSettings; set: (x: HelperSettings) => void; full?: boolean; whose?: boolean }) {
  const times: Times = s.times ?? {};
  const [quick, setQuick] = useState(times.mon ?? times.sat ?? '07:00');
  const putTimes = (x: Times) => set({ ...s, times: x });
  const fill = (days: DayKey[]) => quick && putTimes({ ...times, ...Object.fromEntries(days.map((d) => [d, quick])) });
  const skip = s.skip ?? DEFAULT_SKIP;
  const has = (...ks: Skip[]) => ks.every((k) => skip.includes(k));
  const toggle = (ks: Skip[], on: boolean) => set({ ...s, skip: on ? [...new Set([...skip, ...ks])] : skip.filter((x) => !ks.includes(x)) });
  const early = s.early === undefined ? DEFAULT_EARLY : s.early;
  useEffect(() => void (whose && loadPeople()), [whose]);
  return (
    <div class="stack-sm">
      {whose && (
        <SelectField
          label={t('wake.person')}
          value={s.person ?? ''}
          placeholder={t('ed.choose')}
          onValue={(p) => set({ ...s, person: p })}
          options={(people.value ?? []).map((p) => ({ value: p.id, label: p.name }))}
        />
      )}
      <fieldset class="stack-sm">
        <legend>{t('wake.times')}</legend>
        <div class="form-row">
          <TextField type="time" label={t('wake.quick')} value={quick} onValue={setQuick} />
          <Button size="sm" onClick={() => fill(WEEK)}>
            {t('wake.mon_fri')}
          </Button>
          <Button size="sm" onClick={() => fill(WEEKEND)}>
            {t('wake.sat_sun')}
          </Button>
        </div>
        {DAY_KEYS.map((d, i) => (
          <TextField key={d} type="time" label={weekday(i, 'long')} value={times[d] ?? ''} hint={times[d] ? undefined : t('wake.no_ring')} onValue={(v) => putTimes({ ...times, [d]: v || null })} />
        ))}
      </fieldset>
      <fieldset class="stack-sm">
        <legend>{t('wake.skips')}</legend>
        <SwitchRow label={t('wake.skip_holidays')} checked={has('public_holiday', 'day_off')} onChange={(on) => toggle(['public_holiday', 'day_off'], on)} />
        <SwitchRow label={t('wake.skip_vacation')} checked={has('vacation')} onChange={(on) => toggle(['vacation'], on)} />
        <SwitchRow label={t('wake.skip_school')} checked={has('school_holiday')} onChange={(on) => toggle(['school_holiday'], on)} />
        {full && <SwitchRow label={t('wake.skip_half')} checked={has('half_day')} onChange={(on) => toggle(['half_day'], on)} />}
      </fieldset>
      <SwitchRow label={t('wake.early')} hint={early ? t('wake.early_text', { lead: duration(early.lead * 60), earliest: timeOfDay(early.earliest) }) : undefined} checked={!!early} onChange={(on) => set({ ...s, early: on ? DEFAULT_EARLY : null })} />
      {early && (
        <div class="form-row">
          <SelectField label={t('wake.lead')} value={String(early.lead)} onValue={(v) => set({ ...s, early: { ...early, lead: Number(v) } })} options={minutes(LEADS, early.lead)} />
          <TextField type="time" label={t('wake.earliest')} value={early.earliest} onValue={(v) => v && set({ ...s, early: { ...early, earliest: v } })} />
        </div>
      )}
      <SelectField label={t('wake.snooze')} value={String(s.snooze ?? 9)} onValue={(v) => set({ ...s, snooze: Number(v) })} options={minutes(SNOOZES, s.snooze)} />
      {full && (
        <>
          <SelectField label={t('wake.ahead')} hint={t('wake.ahead_hint')} value={String(s.ahead ?? 30)} onValue={(v) => set({ ...s, ahead: Number(v) })} options={minutes(AHEADS, s.ahead)} />
          <SelectField label={t('wake.ring_for')} value={String(s.ring_for ?? 30)} onValue={(v) => set({ ...s, ring_for: Number(v) })} options={minutes(RING_FOR, s.ring_for)} />
          <SwitchRow label={t('wake.notify')} hint={t('wake.notify_hint')} checked={s.notify !== false} onChange={(on) => set({ ...s, notify: on })} />
        </>
      )}
    </div>
  );
}

type DayFacts = { date: string; day_type?: string };

/**
 * What the preview says of an alarm: its next ring and why, from its values
 * ("Next: Mon 06:45, because the first event is at 07:30"; an event's time
 * is the ring's plus `lead`, unless the ring was kept to `earliest`), and
 * each day of the coming week with a time that its person's own day type
 * skips ("Skips Thu, public holiday"). Never an event's title: the alarm has none.
 */
export function previewLines(s: HelperSettings, v: { state?: unknown; next?: unknown; why?: unknown; skip_next?: unknown }, days: DayFacts[], tz = homeZone()): string[] {
  const out: string[] = [];
  const next = typeof v.next === 'string' ? v.next : undefined;
  if (next) {
    const when = `${dayName(next, 'short')} ${time(next)}`;
    const early = s.early ?? undefined;
    const kept = !!early && minuteOf(Date.parse(next), tz) === minutesOf(early.earliest);
    if (v.skip_next === true) out.push(t('wake.next_skipping', { when }));
    else if (v.why !== 'early_event' || !early) out.push(t('wake.next', { when }));
    else if (kept) out.push(t('wake.next_early', { when }));
    else out.push(t('wake.next_event', { when, time: time(Date.parse(next) + early.lead * 60_000) }));
  } else out.push(t('wake.none'));
  const skip = s.skip ?? DEFAULT_SKIP;
  for (const d of days) {
    const key = DAY_KEYS[weekdayOf(d.date)]!;
    if (!s.times?.[key] || !d.day_type || !skip.includes(d.day_type as Skip)) continue;
    out.push(t('wake.skips_day', { day: dayAhead(d.date), type: t(`cal.daytype_${d.day_type}` as Key) }));
  }
  return out;
}

const minutesOf = (hhmm: string) => {
  const [h, m] = hhmm.split(':').map(Number);
  return (h ?? 0) * 60 + (m ?? 0);
};

/** The preview of an alarm, its person's day types read for the coming week. */
export function AlarmPreview({ device }: { device: Device }) {
  const s = device.helper ?? {};
  const part = device.parts[0]?.id ?? 'main';
  const v = (x: string) => shown(device.id, part, 'alarm', x).data;
  const [days, setDays] = useState<DayFacts[]>([]);
  const skip = (s.skip ?? DEFAULT_SKIP).join();
  useEffect(() => {
    const from = dayOf(Date.now(), homeZone());
    void cal.days(from, addDays(from, 7), undefined, s.person ? [s.person] : undefined).then(
      (r) => setDays(r.days),
      () => setDays([]),
    );
  }, [s.person, skip]);
  return (
    <ul class="stack-sm small alarm-preview" aria-live="polite">
      {previewLines(s, { state: v('state'), next: v('next'), why: v('why'), skip_next: v('skip_next') }, days).map((l) => (
        <li key={l}>{l}</li>
      ))}
    </ul>
  );
}

/** Settings › Calendar: the viewer's own wake-up alarm, made when first switched on and changed at once. */
export function WakeAlarm() {
  const [, go] = useLocation();
  const me = session.value?.person.id;
  const mine = me ? alarmsOf(me)[0] : undefined;
  useTopics('devices', mine && `values:${mine.id}`);
  const [busy, setBusy] = useState(false);
  if (!me) return null;
  const s = mine?.helper ?? newAlarm(me);
  const on = !!mine && ringsSometime(s);
  const save = async (x: HelperSettings) => {
    setBusy(true);
    try {
      const d = mine ? await api.patchHelper(mine.id, { ...x, type: undefined, person: undefined }) : await api.addHelper({ ...x, type: 'alarm', person: me, name: t('wake.title') });
      devices.value = [...(devices.peek() ?? []).filter((y) => y.id !== d.id), d];
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title={t('wake.title')}>
      <p class="muted small">{t('wake.text')}</p>
      <SwitchRow label={t('wake.on')} checked={on} disabled={busy} onChange={(x) => void save(x ? { ...s, times: ringsSometime(s) ? s.times : newAlarm(me).times } : { ...s, times: {} })} />
      {mine && on && (
        <>
          <AlarmPreview device={mine} />
          <AlarmForm s={s} set={(x) => void save(x)} />
          <div class="cluster">
            <Button size="sm" icon="bell" onClick={() => void command(mine, mine.parts[0]?.id ?? 'main', 'alarm', 'ring')}>
              {t('wake.try')}
            </Button>
            <Button size="sm" icon="sun" onClick={() => go(`/automation/rules/new?alarm=${encodeURIComponent(mine.id)}`)}>
              {t('wake.room')}
            </Button>
          </div>
        </>
      )}
    </Card>
  );
}
