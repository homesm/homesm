// The power-down hour (`/energy/power-down`, docs/development/ui.md,
// "Energy"): an hour the household sets to use less than usual together,
// against a baseline of the home's own. The Overview's card (energy/slots.tsx,
// `CARDS`) shows the hour coming with its baseline ("Usually 920 Wh in this
// hour"), the hour that runs with a bar of its energy so far against the
// baseline by now and the home's power now from the live topic, "I took
// part" for a child, and the last results ("Saved 310 Wh, €0.09, 31% less
// than usual" with the leaf), never one person against another. Who may set
// one (an administrator or a parent) sets it in a small sheet (a day, a start
// and a length, with the baseline that window would have, or when it will be
// known), calls it off, and gives a saving's stars. A chunk of its own, its
// texts with it. Read when shown, every minute while an hour runs, and again
// at its start and when its result is due.
import { useEffect, useState } from 'preact/hooks';
import { request } from '../../api/client';
import type { EnergyPowerDown, EnergyPowerDownBaseline, EnergyPowerDownHour } from '../../api/types';
import { homeWatts, useEnergyLive } from '../../energy/live';
import { Dialog } from '../../kit/dialog';
import { Button, Card, Meter, Segmented, SelectField, Spinner, TextField } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { loadPeople, people, session } from '../../state/system';
import { toast } from '../../state/toasts';
import { clockDate, formatPrefs, money, percent, quantity, time } from '../../text/format';
import { t, type Key } from '../../text/t';
import { isoDay } from '../energyParts';

const MINUTE = 60e3;
/** Read again this often while an hour runs. */
const EVERY = MINUTE;
/** The result is out this long after the end. */
const SETTLE = 10 * MINUTE;
const LENGTHS = ['30', '60', '90', '120'] as const;

const energy = (wh: number) => quantity(wh, 'watt_hour', 2);
const power = (w: number) => quantity(w, 'watt', 0);
const total = (x: { measured_wh?: number; estimated_wh?: number }) => (x.measured_wh ?? 0) + (x.estimated_wh ?? 0);

/** The window with its day: "Saturday 5 December, 18:00–19:00". */
export const whenOf = (h: { start: string; end: string }) => t('energy.pd_when', { day: clockDate(h.start), from: time(h.start), to: time(h.end) });

/** What a baseline says: the usual, or why it is not known yet. */
export function baselineText(b: EnergyPowerDownBaseline): string {
  if (b.measured_wh !== undefined) return t('energy.pd_usual', { energy: energy(total(b)) });
  if (b.known_from) return t('energy.pd_known_from', { when: `${clockDate(b.known_from, 'short')} ${time(b.known_from)}` });
  return t('energy.pd_never');
}

/** A result in words, and whether the leaf goes beside it. */
export function resultText(h: EnergyPowerDownHour): { text: string; leaf: boolean } {
  const r = h.result;
  if (!r) return { text: t(h.state === 'ended' && Date.now() < Date.parse(h.end) + SETTLE ? 'energy.pd_result_soon' : 'energy.pd_no_result', { time: time(Date.parse(h.end) + SETTLE) }), leaf: false };
  const used = energy(total(r));
  if (r.direction === 'less') {
    const pct = percent(Math.abs(r.share ?? 0) * 100);
    const text =
      r.saved_cost !== undefined && r.currency
        ? t('energy.pd_saved', { energy: energy(r.saved_wh), money: money(r.saved_cost, r.currency), percent: pct })
        : t('energy.pd_saved_bare', { energy: energy(r.saved_wh), percent: pct });
    return { text, leaf: true };
  }
  if (r.direction === 'more') return { text: t('energy.pd_more', { energy: used, usual: energy(total(h.baseline)) }), leaf: false };
  return { text: t('energy.pd_about', { energy: used }), leaf: false };
}

/** The small leaf of less than usual: decoration. */
function Leaf() {
  return (
    <svg class="mark-ok" viewBox="0 0 24 24" width="14" height="14" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
      <path d="M5 19C5 10 10 5 19 5c0 9-5 14-14 14zM5 19l8-8" />
    </svg>
  );
}

/** A local day and a clock time in the home's time zone as an instant. */
function atLocal(day: string, hhmm: string, tz: string): number | null {
  const d = /^(\d{4})-(\d{2})-(\d{2})$/.exec(day);
  const c = /^(\d{2}):(\d{2})/.exec(hhmm);
  if (!d || !c) return null;
  const guess = Date.UTC(+d[1]!, +d[2]! - 1, +d[3]!, +c[1]!, +c[2]!);
  const wall = (at: number) => {
    const p = Object.fromEntries(
      new Intl.DateTimeFormat('en-US', { timeZone: tz || undefined, year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: 'numeric', hourCycle: 'h23' })
        .formatToParts(new Date(at))
        .map((x) => [x.type, Number(x.value)]),
    ) as Record<string, number>;
    return Date.UTC(p.year!, p.month! - 1, p.day!, p.hour!, p.minute!);
  };
  let at = guess - (wall(guess) - guess);
  at = guess - (wall(at) - at);
  return at;
}

/** The sheet that sets an hour: a day of the next 7, a start on whole 5 minutes, a length, and the baseline it would have. */
function SetSheet({ onClose, onSet }: { onClose: () => void; onSet: (x: EnergyPowerDown) => void }) {
  const tz = formatPrefs.value.timeZone;
  const now = Date.now();
  const days = Array.from({ length: 8 }, (_, i) => isoDay(now + i * 86400e3, tz));
  const [day, setDay] = useState(days[0]!);
  const [at, setAt] = useState('18:00');
  const [length, setLength] = useState<(typeof LENGTHS)[number]>('60');
  const [base, setBase] = useState<EnergyPowerDownBaseline | null | 'failed'>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const start = atLocal(day, at, tz);
  const onFive = start !== null && start % (5 * MINUTE) === 0;
  const tooSoon = start !== null && start < now + 30 * MINUTE;
  useEffect(() => {
    setBase(null);
    if (start === null || !onFive) return;
    let live = true;
    const q = new URLSearchParams({ start: new Date(start).toISOString(), minutes: length });
    request<EnergyPowerDownBaseline>('GET', `/energy/power-down/baseline?${q}`).then(
      (b) => live && setBase(b),
      () => live && setBase('failed'),
    );
    return () => {
      live = false;
    };
  }, [start, length]);
  const known = base && base !== 'failed' && base.measured_wh !== undefined;
  const save = async () => {
    if (start === null) return;
    setBusy(true);
    setError(null);
    try {
      const v = await request<EnergyPowerDown>('POST', '/energy/power-down', { start: new Date(start).toISOString(), minutes: Number(length) });
      if (!isPowerDown(v)) throw new Error('not an answer of the power-down hour');
      onSet(v);
      onClose();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('energy.pd_set_title')}
      description={t('energy.pd_intro')}
      onSubmit={() => void save()}
      footer={
        <Button type="submit" variant="primary" busy={busy} disabled={!known || tooSoon || !onFive}>
          {t('energy.pd_save')}
        </Button>
      }
    >
      <div class="stack">
        <SelectField label={t('energy.pd_day')} value={day} onValue={setDay} options={days.map((d) => ({ value: d, label: clockDate(Date.parse(`${d}T12:00:00Z`)) }))} />
        <TextField type="time" step={300} label={t('energy.pd_start')} value={at} onValue={setAt} error={!onFive ? t('energy.pd_on_five') : tooSoon ? t('energy.pd_too_soon') : null} />
        <Segmented value={length} options={LENGTHS.map((m) => ({ value: m, label: t('energy.pd_minutes', { count: Number(m) }) }))} onChange={setLength} label={t('energy.pd_length')} />
        <p class="small" aria-live="polite">
          {base === 'failed' ? t('energy.pd_failed') : base ? baselineText(base) : onFive && <Spinner label={t('common.loading')} />}
        </p>
        {error && (
          <p class="field-error" role="alert">
            {error}
          </p>
        )}
      </div>
    </Dialog>
  );
}

/** The hour that runs: its energy so far against the baseline by now, and the power now against the baseline's mean. */
function Running({ h }: { h: EnergyPowerDownHour }) {
  const s = h.so_far;
  // The home's power now, the live topic's as the home's energy card shows it; none while it is not known.
  const { live } = useEnergyLive(true);
  const now = live ? (homeWatts(live) ?? undefined) : undefined;
  const mean = (total(h.baseline) * 60) / h.minutes;
  return (
    <div class="stack-sm">
      <p>
        <strong>{t('energy.pd_running', { time: time(h.end) })}</strong>
      </p>
      {s && (
        <>
          <Meter value={total(s)} max={Math.max(s.baseline_wh, total(s), 1)} label={t('energy.pd_bar')} tone={total(s) <= s.baseline_wh ? 'ok' : 'warn'} />
          <p class="small">{t('energy.pd_so_far', { energy: energy(total(s)), usual: energy(s.baseline_wh) })}</p>
        </>
      )}
      {now !== undefined && <p class="small">{t('energy.pd_power', { power: power(now), usual: power(mean) })}</p>}
    </div>
  );
}

/** Give stars: the setter's, once a saving's result is out. */
function Stars({ h, onDone }: { h: EnergyPowerDownHour; onDone: (x: EnergyPowerDown) => void }) {
  const lists = h.star_lists ?? [];
  const [list, setList] = useState(lists[0]?.list ?? '');
  const [n, setN] = useState(String(h.suggested_stars ?? 1));
  const [busy, setBusy] = useState(false);
  if (!lists.length) return null;
  const give = async () => {
    setBusy(true);
    try {
      const v = await request<EnergyPowerDown>('POST', '/energy/power-down/stars', { list, stars: Number(n) });
      if (!isPowerDown(v)) throw new Error('not an answer of the power-down hour');
      onDone(v);
    } catch (e) {
      toast({ tone: 'warn', text: t('energy.pd_stars_failed'), detail: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <div class="cluster">
      <SelectField label={t('energy.pd_stars_list')} value={list} onValue={setList} options={lists.map((l) => ({ value: l.list, label: l.name }))} />
      <SelectField label={t('energy.pd_stars_count')} value={n} onValue={setN} options={Array.from({ length: 10 }, (_, i) => ({ value: String(i + 1), label: String(i + 1) }))} />
      <Button busy={busy} onClick={() => void give()}>
        {t('energy.pd_stars')}
      </Button>
    </div>
  );
}

/** One result in the list of the last ones. */
function Result({ h }: { h: EnergyPowerDownHour }) {
  const r = resultText(h);
  return (
    <li>
      <span class="small muted">{whenOf(h)}</span>
      <br />
      {r.text} {r.leaf && <Leaf />}
      {h.team > 0 && <span class="small muted"> · {t('energy.pd_team', { count: h.team })}</span>}
      {h.stars && <span class="small muted"> · {t('energy.pd_stars_given', { count: h.stars.stars })}</span>}
    </li>
  );
}

/** Whether an answer is the power-down hours'. */
export const isPowerDown = (v: EnergyPowerDown | null | undefined): v is EnergyPowerDown => typeof v?.may_set === 'boolean' && Array.isArray(v.last);

/** The power-down hour: the one coming or running, the last results, and for who may set one the sheet. */
export function PowerDown() {
  const [x, setX] = useState<EnergyPowerDown | null | 'failed'>(null);
  const [again, setAgain] = useState(0);
  const [sheet, setSheet] = useState(false);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    let live = true;
    request<EnergyPowerDown>('GET', '/energy/power-down').then(
      (v) => {
        // An answer not of its shape is a read that failed: never drawn, so that it cannot take the Overview down.
        if (!isPowerDown(v)) throw new Error('not an answer of the power-down hour');
        if (live) setX(v);
      },
    ).catch(() => live && setX((was) => (was && was !== 'failed' ? was : 'failed')));
    return () => {
      live = false;
    };
  }, [again]);
  // Read again every minute while one runs, at its start, and when its result is due.
  const v = x && x !== 'failed' ? x : null;
  const next = (() => {
    if (!v) return null;
    const h = v.hour;
    if (h?.state === 'running') return Date.now() + EVERY;
    if (h?.state === 'coming') return Date.parse(h.start);
    const waiting = v.last.find((l) => !l.result && Date.now() < Date.parse(l.end) + SETTLE);
    return waiting ? Date.parse(waiting.end) + SETTLE + 5e3 : null;
  })();
  useEffect(() => {
    if (next === null) return;
    const timer = setTimeout(() => setAgain((n) => n + 1), Math.min(Math.max(next - Date.now(), 1e3), 3600e3));
    return () => clearTimeout(timer);
  }, [next, again]);
  const joinable = v && [v.hour, v.last[0]].find((h) => h && h.state !== 'coming' && !h.result && !(h.state === 'ended' && Date.now() >= Date.parse(h.end) + SETTLE));
  useEffect(() => {
    if (joinable) void loadPeople();
  }, [!!joinable]);
  if (x === 'failed')
    return (
      <Card title={t('energy.pd_title')}>
        <p class="small muted">
          {t('energy.pd_failed')}{' '}
          <Button size="sm" variant="quiet" onClick={() => setAgain((n) => n + 1)}>
            {t('common.try_again')}
          </Button>
        </p>
      </Card>
    );
  if (!v) return null;
  const h = v.hour;
  if (!h && !v.last.length && !v.may_set) return null;
  const me = people.value?.find((p) => p.id === session.value?.person.id);
  const act = async (method: string, path: string, failed: Key, body?: unknown) => {
    setBusy(true);
    try {
      const v = await request<EnergyPowerDown>(method, path, body);
      if (!isPowerDown(v)) throw new Error('not an answer of the power-down hour');
      setX(v);
    } catch (e) {
      toast({ tone: 'warn', text: t(failed), detail: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  const newest = v.last[0];
  return (
    <Card title={t('energy.pd_title')}>
      <div class="stack">
        {h?.state === 'coming' && (
          <div class="stack-sm">
            <p>
              <strong>{t('energy.pd_coming', { when: whenOf(h) })}</strong>
            </p>
            <p class="small">{baselineText(h.baseline)}</p>
            {v.may_set && (
              <div>
                <Button size="sm" busy={busy} onClick={() => void act('DELETE', '/energy/power-down', 'energy.pd_off_failed')}>
                  {t('energy.pd_call_off')}
                </Button>
              </div>
            )}
          </div>
        )}
        {h?.state === 'running' && <Running h={h} />}
        {joinable &&
          (joinable.took_part ? (
            <p class="small">{t('energy.pd_thanks')}</p>
          ) : (
            me?.child && (
              <Button variant="primary" busy={busy} onClick={() => void act('POST', '/energy/power-down/join', 'energy.pd_join_failed', {})}>
                {t('energy.pd_took_part')}
              </Button>
            )
          ))}
        {!!joinable && joinable.team > 0 && <p class="small muted">{t('energy.pd_team', { count: joinable.team })}</p>}
        {!h && v.may_set && (
          <div>
            <Button icon="plus" onClick={() => setSheet(true)}>
              {t('energy.pd_set')}
            </Button>
          </div>
        )}
        {v.last.length > 0 && (
          <div class="stack-sm">
            <h3 class="small muted">{t('energy.pd_last')}</h3>
            <ul class="list-plain stack-sm">
              {v.last.map((l) => (
                <Result key={l.id} h={l} />
              ))}
            </ul>
          </div>
        )}
        {newest?.suggested_stars !== undefined && !newest.stars && <Stars h={newest} onDone={setX} />}
      </div>
      {sheet && <SetSheet onClose={() => setSheet(false)} onSet={setX} />}
    </Card>
  );
}

/** The Overview's card. */
export function PowerDownCard() {
  return <PowerDown />;
}
