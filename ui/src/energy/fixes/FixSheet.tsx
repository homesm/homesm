// "Correct an hour" (docs/development/ui.md, "Energy", Corrections), a
// chunk of its own with its texts, loaded when the sheet is first opened
// from Electricity's day view, for whoever may configure a meter's device:
// the meter (the parts with an energy meter the person may configure, the
// grid's first), the hour (the day's ended hours that meter counted, with
// their energy, the largest first chosen), and what to do with it: mark it
// wrong (it keeps its energy and is named), set it to zero, or spread its
// energy over a stretch of hours around it (from the empty hours before it
// to its end, as first chosen), each said in one sentence. "Correct" sends
// `POST /energy/fixes`; the answer is shown as its hours before and after.
// Under it the meter's corrections of the day (`GET /energy/fixes`), each
// with "Undo" (`DELETE`). After a correction or an undo, the period is read
// again.
import { useEffect, useId, useRef, useState } from 'preact/hooks';
import { ApiError, api, request } from '../../api/client';
import type { EnergyUse } from '../../api/types';
import { has } from '../../home/model';
import { Dialog } from '../../kit/dialog';
import { Button, SelectField } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { devices } from '../../state/live';
import { loadPeople, may } from '../../state/system';
import { toast } from '../../state/toasts';
import { compare, dayName, formatPrefs, quantity, time } from '../../text/format';
import { partName } from '../../text/names';
import { t } from '../../text/t';
import { isoDay } from '../../pages/energyParts';
import { fixWords, fixesOf, type EnergyFix, type EnergyFixInput } from './words';
import './fixes.css';

const HOUR = 3600e3;
type Action = EnergyFixInput['action'];
const ACTIONS: Action[] = ['wrong', 'zero', 'spread'];

/** A meter part the person may correct, by its device and part, named as everywhere, and whether it is the home's grid part. */
export interface Meter {
  device: string;
  part: string;
  name: string;
  grid: boolean;
}

/** The parts with an energy meter the person may configure, the grid's first, then by name. */
export function metersOf(use: EnergyUse): Meter[] {
  const inGrid = (device: string, part: string) => !!use.grid?.parts.some((x) => x.device === device && x.part === part);
  return (devices.value ?? [])
    .filter((d) => d.module !== 'homes' && may('configure', { device: d.id, place: d.place }))
    .flatMap((d) => d.parts.filter((p) => has(p, 'energy_meter')).map((p) => ({ device: d.id, part: p.id, name: partName(d, p), grid: inGrid(d.id, p.id) || p.energy?.role === 'grid' })))
    .sort((a, b) => Number(b.grid) - Number(a.grid) || compare(a.name, b.name));
}

/** An hour the meter counted: its start (ms), its energy, and whether it is corrected already. */
interface Hour {
  start: number;
  wh: number | null;
  corrected: boolean;
}

/** The meter's hours of the day that have ended, from its history by the hour (`imported`, with each row's flags). */
async function hoursOf(m: Meter, from: number, to: number): Promise<Hour[]> {
  const now = Date.now();
  const s = await api.samples({ device: m.device, part: m.part, capability: 'energy_meter', value: 'imported', from: new Date(from).toISOString(), to: new Date(Math.min(to, now)).toISOString(), resolution: '1h' });
  return s.points.flatMap((p) => {
    const start = p[0];
    if (typeof start !== 'number' || start + HOUR <= from || start >= to || start + HOUR > now) return [];
    return [{ start, wh: typeof p[1] === 'number' ? p[1] : null, corrected: p.some((x) => Array.isArray(x) && x.includes('corrected')) }];
  });
}

const iso = (ms: number) => new Date(ms).toISOString();
const energy = (wh: number) => quantity(wh, 'watt_hour', 1);

export function FixSheet({ use, onClose, onChanged }: { use: EnergyUse; onClose: () => void; onChanged: () => void }) {
  const id = useId();
  const from = Date.parse(use.from);
  const to = Date.parse(use.to);
  const tz = formatPrefs.value.timeZone;
  const day = isoDay(from, tz);
  /** A moment as the stretch's choices name it: its time, with its weekday when it is not the day shown (`end`: the moment ends an hour). */
  const at = (ms: number, end = false) => (isoDay(end ? ms - 1 : ms, tz) === day ? time(ms) : `${dayName(ms, 'short')} ${time(ms)}`);
  const range = (ms: number) => `${at(ms)}–${at(ms + HOUR, true)}`;

  const meters = metersOf(use);
  const [meter, setMeter] = useState(meters[0]);
  const [hours, setHours] = useState<Hour[] | null>(null);
  const [hoursFailed, setHoursFailed] = useState<string | null>(null);
  const [fixes, setFixes] = useState<EnergyFix[] | null>(null);
  const [fixesFailed, setFixesFailed] = useState<string | null>(null);
  const [hour, setHour] = useState<number | null>(null);
  const [action, setAction] = useState<Action>('wrong');
  const [stretch, setStretch] = useState<{ from: number; to: number } | null>(null);
  const [faults, setFaults] = useState<{ meter?: string; hour?: string; from?: string; to?: string }>({});
  const [fault, setFault] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState<EnergyFix | null>(null);

  /** The number of the newest read: an answer of an older one (another meter's, or one read again since) is dropped. */
  const reads = useRef(0);
  /** The meter's hours and its corrections of the day, read again after each change; `keep`, the hour chosen stays. */
  const read = (m: Meter | undefined, keep: number | null = null) => {
    if (!m) return;
    const n = ++reads.current;
    const mine = () => n === reads.current;
    setHoursFailed(null);
    setFixesFailed(null);
    hoursOf(m, from, to).then(
      (list) => {
        if (!mine()) return;
        setHours(list);
        const largest = list.reduce<Hour | null>((best, h) => (h.wh !== null && (!best || h.wh > (best.wh ?? 0)) ? h : best), null);
        choose(keep !== null && list.some((h) => h.start === keep) ? keep : (largest ?? list.at(-1))?.start ?? null, list);
      },
      (e) => mine() && setHoursFailed(errorText(e)),
    );
    fixesOf(m.device, from, to, m.part).then(
      (list) => mine() && setFixes(list),
      (e) => mine() && setFixesFailed(errorText(e)),
    );
  };
  useEffect(() => {
    void loadPeople();
    read(meter);
  }, []);

  /**
   * Chooses an hour, and the stretch a spread first takes: from the first of the empty hours just before it on the day, to its
   * end; at least two hours (the core spreads over no fewer), so the hour before it where none is empty.
   */
  const choose = (start: number | null, list = hours ?? []) => {
    setHour(start);
    setFaults({});
    setFault(null);
    if (start === null) return setStretch(null);
    let first = start;
    while (first - HOUR >= from && !list.find((h) => h.start === first - HOUR)?.wh) first -= HOUR;
    setStretch({ from: first === start ? start - HOUR : first, to: start + HOUR });
  };

  // The stretch's choices: from a day before the day shown up to the hour, to the end of each ended hour from the hour's end.
  const starts: number[] = [];
  const ends: number[] = [];
  if (hour !== null) {
    for (let x = from - 24 * HOUR; x <= hour; x += HOUR) starts.push(x);
    for (let x = hour + HOUR; x <= Math.min(to, Date.now()); x += HOUR) ends.push(x);
  }

  const correct = async () => {
    if (!meter || hour === null) return;
    const body: EnergyFixInput = { device: meter.device, part: meter.part, start: iso(hour), action, ...(action === 'spread' && stretch ? { spread_from: iso(stretch.from), spread_to: iso(stretch.to) } : {}) };
    setBusy(true);
    setFaults({});
    setFault(null);
    try {
      const fix = await request<EnergyFix>('POST', '/energy/fixes', body);
      setDone(fix);
      read(meter, hour);
      onChanged();
    } catch (e) {
      const field = e instanceof ApiError && e.code === 'invalid' ? e.field : undefined;
      const why = t('efix.refused', { why: e instanceof ApiError ? (e.detail ?? e.code) : '' });
      const place = ({ '/start': 'hour', '/spread_from': 'from', '/spread_to': 'to', '/device': 'meter', '/part': 'meter' } as const)[field ?? ''];
      if (place) setFaults({ [place]: why });
      // An hour the history may still write, or one another fix holds: the core's reason (409, `conflict`).
      else setFault(t('efix.not_done', { why: e instanceof ApiError && e.status === 409 && e.detail ? e.detail : errorText(e) }));
    } finally {
      setBusy(false);
    }
  };

  const undo = async (f: EnergyFix) => {
    try {
      await request<void>('DELETE', `/energy/fixes/${encodeURIComponent(f.id)}`);
    } catch (e) {
      if (!(e instanceof ApiError && e.status === 404)) {
        toast({ tone: 'warn', text: errorText(e) });
        return;
      }
    }
    if (done?.id === f.id) setDone(null);
    read(meter, hour);
    onChanged();
  };

  const what = (f: EnergyFix) =>
    f.action === 'spread' && f.spread_from && f.spread_to
      ? t('efix.item_spread', { hour: range(Date.parse(f.start)), stretch: `${at(Date.parse(f.spread_from))}–${at(Date.parse(f.spread_to), true)}` })
      : t(f.action === 'zero' ? 'efix.item_zero' : 'efix.item_wrong', { hour: range(Date.parse(f.start)) });

  return (
    <Dialog
      open
      title={t('efix.title')}
      description={t('efix.intro')}
      onClose={onClose}
      onSubmit={() => void correct()}
      footer={
        <Button type="submit" variant="primary" busy={busy} disabled={hour === null}>
          {t('efix.correct')}
        </Button>
      }
    >
      <div class="stack-sm">
        <SelectField
          label={t('efix.meter')}
          value={meter ? `${meter.device}/${meter.part}` : ''}
          onValue={(v) => {
            const m = meters.find((x) => `${x.device}/${x.part}` === v);
            setMeter(m);
            setHours(null);
            setFixes(null);
            setDone(null);
            choose(null);
            read(m);
          }}
          options={meters.map((m) => ({ value: `${m.device}/${m.part}`, label: m.name }))}
          error={faults.meter}
        />
        {hoursFailed ? (
          <p class="small" role="alert">
            {t('efix.hours_failed', { why: hoursFailed })}{' '}
            <Button size="sm" variant="quiet" onClick={() => read(meter, hour)}>
              {t('common.try_again')}
            </Button>
          </p>
        ) : !hours ? (
          <p class="small muted">{t('common.loading')}</p>
        ) : !hours.length ? (
          <p class="small muted">{t('efix.no_hours')}</p>
        ) : (
          <SelectField
            label={t('efix.hour')}
            value={hour === null ? '' : String(hour)}
            onValue={(v) => choose(Number(v))}
            options={hours.map((h) => ({ value: String(h.start), label: [range(h.start), h.wh === null ? null : energy(h.wh), h.corrected ? t('efix.already') : null].filter(Boolean).join(' · ') }))}
            error={faults.hour}
          />
        )}
        <fieldset class="efix-actions">
          <legend class="field-label">{t('efix.action')}</legend>
          {ACTIONS.map((a) => (
            <label key={a} class="efix-action">
              <input type="radio" name={`${id}-action`} value={a} checked={action === a} onChange={() => (setAction(a), setFault(null))} />
              <span>
                <span class="efix-action-name">{t(`efix.action_${a}`)}</span>
                <span class="small muted">{t(`efix.action_${a}_hint`)}</span>
              </span>
            </label>
          ))}
        </fieldset>
        {action === 'spread' && stretch && (
          <div class="form-row">
            <SelectField label={t('efix.spread_from')} value={String(stretch.from)} onValue={(v) => setStretch((x) => x && { ...x, from: Number(v) })} options={starts.map((x) => ({ value: String(x), label: at(x) }))} error={faults.from} />
            <SelectField label={t('efix.spread_to')} value={String(stretch.to)} onValue={(v) => setStretch((x) => x && { ...x, to: Number(v) })} options={ends.map((x) => ({ value: String(x), label: at(x, true) }))} error={faults.to} />
          </div>
        )}
        {fault && (
          <p class="field-error" role="alert">
            {fault}
          </p>
        )}
      </div>
      <div role="status">
        {done && (
          <div class="stack-sm">
            <p>{t(`efix.done_${done.action}`, { count: done.hours.length })}</p>
            <table class="efix-table">
              <caption class="visually-hidden">{t('efix.before_after')}</caption>
              <thead>
                <tr>
                  <th scope="col">{t('efix.hour')}</th>
                  <th scope="col" class="num">
                    {t('efix.before')}
                  </th>
                  <th scope="col" class="num">
                    {t('efix.after')}
                  </th>
                </tr>
              </thead>
              <tbody>
                {done.hours.map((h) => (
                  <tr key={h.start}>
                    <th scope="row">{range(Date.parse(h.start))}</th>
                    <td class="num">{energy(h.wh_before)}</td>
                    <td class="num">{energy(h.wh_after)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
      <div class="stack-sm">
        <h3 class="efix-head">{t('efix.of_day')}</h3>
        {fixesFailed ? (
          <p class="small" role="alert">
            {t('efix.fixes_failed', { why: fixesFailed })}{' '}
            <Button size="sm" variant="quiet" onClick={() => read(meter, hour)}>
              {t('common.try_again')}
            </Button>
          </p>
        ) : !fixes ? (
          <p class="small muted">{t('common.loading')}</p>
        ) : !fixes.length ? (
          <p class="small muted">{t('efix.none')}</p>
        ) : (
          <ul class="efix-list">
            {fixes.map((f) => (
              <li key={f.id}>
                <span class="efix-what">
                  {what(f)}
                  <span class="small muted">{fixWords(f)}</span>
                </span>
                <Button size="sm" variant="quiet" icon="undo" onClick={() => void undo(f)}>
                  {t('common.undo')}
                </Button>
              </li>
            ))}
          </ul>
        )}
      </div>
    </Dialog>
  );
}
