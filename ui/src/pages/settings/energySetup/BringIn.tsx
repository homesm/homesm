// Settings › Energy › Bring in history (docs/contracts/api.md, "Bringing in
// history"), a chunk of its own loaded when opened: a meter's hours from
// before HomeSM counted it, from a supplier's or grid operator's CSV or Home
// Assistant's statistics. The meter (any part that counts energy, the grid
// parts first and by default, a supplier's file said to belong there; what
// it holds brought in already named), the file and the time zone of its times; then
// a preview in plain words (its hours, from
// when to when, its energy, its intervals summed into hours, the zone its
// times were read in), the columns as read, the unit, the decimal mark,
// whether times are starts or ends, its first hours, what was left out and
// why, and what is wrong with it. A wrong guess is put right beside it, each
// sending the preview again, only the newest answer shown; of a file of
// several sensors, the statistic chosen from those the answer lists, typed
// where it lists none or as many as it lists at most; a refusal stays
// beside the field it names, with the last preview's corrections, and one
// that may pass later offers Try again. Bring in only when the preview has
// no problem, nothing changed while it writes; Take them out again after a
// question naming the hours it holds, then the preview read again.
import { useEffect, useRef, useState } from 'preact/hooks';
import { ApiError, apiUrl, errorOf, passDoor, request } from '../../../api/client';
import type { components } from '../../../api/schema';
import type { PartRef } from '../../../api/types';
import { deviceById, has } from '../../../home/model';
import { confirm } from '../../../kit/dialog';
import { Button, SelectField, Spinner, TextField } from '../../../kit/kit';
import { devices } from '../../../state/live';
import { errorText } from '../../../state/errors';
import { may, system } from '../../../state/system';
import { toast } from '../../../state/toasts';
import { bytes, date, dateTime, formatPrefs, num, quantity } from '../../../text/format';
import { offered, sameZone, zoneText } from '../../../text/zone-names';
import { lang, t } from '../../../text/t';
import { refusal, type EnergyRoles } from './api';
import { refName, same } from './names';

/** One of a file's statistics, as the answer lists them with `several_statistics`: its id as `statistic` takes it, its unit as the file gives it. */
interface Offered {
  id: string;
  unit?: string;
}
type EnergyImport = components['schemas']['EnergyImport'] & { statistics?: Offered[] };
/** What a part holds brought in (`GET /energy/import`). */
type Held = components['schemas']['EnergyImported'];
type Why = EnergyImport['skipped']['lines'][number]['why'];

/** The largest file the core reads (16 MiB). */
export const MAX_BYTES = 16 * 1024 * 1024;
/** The most statistics the answer lists: a file with as many may hold more, typed then. */
const OFFERED = 100;

/** What a person put right of the preview's guesses; `column` by its number from 1 (several summed: "3|4"). */
interface Fixes {
  column?: string;
  times?: 'start' | 'end';
  unit?: 'watt_hour' | 'kilowatt_hour';
  decimal?: 'point' | 'comma';
  statistic?: string;
}

/** A meter a file may be brought in for; for an energy-from-power helper, the part whose power it counts, which names it. */
type Meter = PartRef & { counts?: PartRef };

/** The fields a refusal may name (`/column`, …), each put right where it stands; `/device` is the meter's too. */
type Place = 'part' | 'time_zone' | 'column' | 'times' | 'unit' | 'decimal' | 'statistic';
const PLACES: Place[] = ['part', 'time_zone', 'column', 'times', 'unit', 'decimal', 'statistic'];

/** What went wrong: its words, the field it names, and what Try again does where trying again may help. */
interface Fault {
  text: string;
  at?: Place;
  again?: () => void;
}

/** A file's type as the core takes it: JSON for Home Assistant's, CSV for any text. */
const typeOf = (f: File) => (/\.json$/i.test(f.name) || f.type === 'application/json' ? 'application/json' : 'text/csv');

/** `POST /energy/import` with the file as it is, its type said; the answer, or the API's error, a 401 and a refusal of the person taken as every request takes them. */
const send = (query: URLSearchParams, file: File) => passDoor('POST', '/energy/import', () => sendFile(query, file));
async function sendFile(query: URLSearchParams, file: File): Promise<EnergyImport> {
  let r: Response;
  try {
    r = await fetch(apiUrl(`/energy/import?${query}`), {
      method: 'POST',
      credentials: 'same-origin',
      headers: { 'X-Requested-With': 'homesm', 'Accept-Language': lang.peek(), 'Content-Type': typeOf(file) },
      body: file,
    });
  } catch {
    throw new ApiError(0, 'network');
  }
  const data: unknown = await r.json().catch(() => null);
  if (!r.ok) throw errorOf(r.status, data);
  return data as EnergyImport;
}

/** What a refusal of the file says, the field it names, and Try again where it may pass later: another file being read, the network, the hub. */
function faultOf(e: unknown, again: () => void): Fault {
  const field = e instanceof ApiError && e.code === 'invalid' ? e.field?.slice(1) : undefined;
  const at = field === 'device' ? 'part' : PLACES.find((p) => p === field);
  const text = e instanceof ApiError && e.code === 'in_use' ? t('ehist.in_use') : e instanceof ApiError && e.status === 413 ? t('ehist.too_large_sent') : refusal(e);
  const retry = !(e instanceof ApiError) || e.code === 'in_use' || e.status === 0 || e.status === 429 || e.status >= 500;
  return { text, at, ...(retry ? { again } : {}) };
}

/**
 * The meters a file may be brought in for, those the person may configure: every part with an energy meter, whatever
 * its role, the grid parts first; an energy-from-power helper's part named by the part it counts (that part, which
 * counts no energy itself, not offered).
 */
function metersOf(roles: EnergyRoles | null): Meter[] {
  const parts = roles?.parts ?? [];
  const roleOf = (r: PartRef) => parts.find((p) => same(p, r));
  const grid = (r: PartRef) => {
    const p = roleOf(r);
    return !!p && p.role === 'grid' && !p.excluded && p.source !== 'asked';
  };
  const listed: Meter[] = (devices.value ?? [])
    .filter((d) => d.module !== 'homes')
    .flatMap((d) => d.parts.filter((p) => has(p, 'energy_meter')).map((p) => ({ device: d.id, part: p.id })))
    .filter((r) => !parts.some((x) => x.counts && same(x.counts, r) && !same(x, r)))
    .map((r) => {
      const counts = roleOf(r)?.counts;
      return counts ? { ...r, counts } : r;
    })
    .filter((r) => may('configure', { device: r.device, place: deviceById.value.get(r.device)?.place }));
  const first = (m: Meter) => grid(m) || (!!m.counts && grid(m.counts));
  return [...listed.filter(first), ...listed.filter((m) => !first(m))];
}

/** A meter's name; an energy-from-power helper's by the part it counts ("Mains meter (energy from power)"). */
const meterName = (m: Meter) => (m.counts ? t('ehist.meter_helper', { name: refName(m.counts) }) : refName(m));

/** The time zones a file's times may be in: the home's, then UTC (which V8's list lacks), then every one offered of those the browser knows, by today's names, asked here so that the first load gives nothing more for it. */
function zones(home: string): string[] {
  let known: string[] = [];
  try {
    known = offered(Intl.supportedValuesOf('timeZone')).filter((z) => !sameZone(z, home));
  } catch {
    // An older browser: the home's and UTC.
  }
  return [...new Set([home, 'UTC', ...known])].filter(Boolean);
}

/** A column by its number from 1: its header, with the number where another column has the same header ("Wert (column 3)"), or its number alone. */
function columnName(x: EnergyImport, index: number, name = x.header?.[index - 1] ?? ''): string {
  if (!name) return t('ehist.column_number', { n: String(index) });
  const names = x.header ?? x.columns?.map((c) => c.name) ?? [];
  return names.filter((h) => h === name).length > 1 ? t('ehist.column_named', { name, n: String(index) }) : name;
}

const KEY = (r: PartRef) => JSON.stringify([r.device, r.part]);
/** A number of hours or lines as a text says it: its plural form by the number, the number as the language writes it ("8,760"). */
const many = (v: number) => ({ count: v, n: num(v) });
const SKIPPED = ['stored', 'out_of_range', 'unreadable', 'resets', 'gaps', 'other'] as const;

/** What a preview without a problem holds, in one sentence. */
function summaryOf(x: EnergyImport): string {
  if (!x.hours) return t('ehist.nothing');
  return [
    x.first && x.last ? t('ehist.summary', { ...many(x.hours), from: date(x.first), to: date(x.last), energy: quantity(x.wh, 'watt_hour', 0) }) : null,
    x.interval_minutes && x.interval_minutes < 60 ? (x.interval_minutes === 15 || x.interval_minutes === 30 ? t(`ehist.interval_${x.interval_minutes}`) : t('ehist.interval_minutes', { n: String(x.interval_minutes) })) : null,
    x.energy === 'reading' ? t('ehist.from_readings') : null,
  ]
    .filter(Boolean)
    .join('; ');
}

/** The preview in plain words, its first hours and what it left out. */
function Preview({ x }: { x: EnergyImport }) {
  return (
    <div class="stack-sm energy-import-preview">
      {x.problem ? (
        <p class="field-error" role="alert">
          {t(`ehist.problem_${x.problem}`)}
        </p>
      ) : (
        <p>{summaryOf(x)}</p>
      )}
      {x.format && <p class="small muted">{t(`ehist.format_${x.format}`)}</p>}
      {/* The zone its local times were read in, or that none was needed. */}
      {x.format && !x.problem && <p class="small muted">{x.time_zone ? t('ehist.zone_read', { zone: zoneText(x.time_zone) }) : t('ehist.zone_none')}</p>}
      {!!x.spread_hours && <p class="small muted">{t('ehist.spread', many(x.spread_hours))}</p>}
      {x.columns && x.columns.length > 0 && (
        <div class="stack-sm">
          <h4 class="control-title">{t('ehist.columns')}</h4>
          <ul class="small energy-import-columns">
            {x.columns.map((c) => (
              <li key={c.index ?? c.name}>
                {/* A JSON key has no number: its name alone. */}
                {t('ehist.column_use', { name: c.index === undefined ? c.name : columnName(x, c.index, c.name), use: t(`ehist.use_${c.use}`) })}
              </li>
            ))}
          </ul>
        </div>
      )}
      {x.registers && (
        <p class="small muted">
          {t('ehist.registers_counted', { names: x.registers.counted.join(', ') })}
          {x.registers.left_out.length > 0 && ` ${t('ehist.registers_left', { names: x.registers.left_out.join(', ') })}`}
        </p>
      )}
      {x.sample.length > 0 && (
        <table class="energy-import-sample small">
          <caption>{t('ehist.sample')}</caption>
          <thead>
            <tr>
              <th scope="col">{t('ehist.sample_hour')}</th>
              <th scope="col">{t('ehist.sample_energy')}</th>
              <th scope="col">
                <span class="visually-hidden">{t('ehist.sample_note')}</span>
              </th>
            </tr>
          </thead>
          <tbody>
            {x.sample.map((s) => (
              <tr key={s.start}>
                <td>{dateTime(s.start)}</td>
                <td class="num">{quantity(s.wh, 'watt_hour', 0)}</td>
                <td class="muted">{s.skipped ? t(`ehist.sample_${s.skipped}`) : s.spread ? t('ehist.sample_spread') : ''}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {SKIPPED.some((k) => x.skipped[k] > 0) && (
        <div class="stack-sm">
          <h4 class="control-title">{t('ehist.left_out')}</h4>
          {SKIPPED.filter((k) => x.skipped[k] > 0).map((k) => (
            <p class="small" key={k}>
              {t(`ehist.skipped_${k}`, many(x.skipped[k]))}
            </p>
          ))}
          {x.skipped.lines.length > 0 && (
            <ul class="small energy-import-lines">
              {x.skipped.lines.map((l) => (
                <li key={`${l.line}${l.why}`}>{t('ehist.line', { line: num(l.line), why: t(`ehist.why_${l.why as Why}`) })}</li>
              ))}
            </ul>
          )}
        </div>
      )}
    </div>
  );
}

export function BringIn({ roles }: { roles: EnergyRoles | null }) {
  const meters = metersOf(roles);
  const home = system.value?.time_zone || formatPrefs.value.timeZone;
  const [meter, setMeter] = useState('');
  const [file, setFile] = useState<File | null>(null);
  const [zone, setZone] = useState(home);
  const [fixes, setFixes] = useState<Fixes>({});
  const [statistic, setStatistic] = useState('');
  /** The file's statistics as the first answer that listed them gave them, kept while it is the file chosen. */
  const [offered, setOffered] = useState<Offered[]>([]);
  const [preview, setPreview] = useState<EnergyImport | null>(null);
  const [fault, setFault] = useState<Fault | null>(null);
  const [busy, setBusy] = useState<'reading' | 'writing' | 'removing' | null>(null);
  const [written, setWritten] = useState<number | null>(null);
  /** What the meter holds brought in, as the core last said; null until it has. */
  const [held, setHeld] = useState<Held | null>(null);
  /** Bumped to read what the meter holds again: after a file is written or taken out. */
  const [heldReads, setHeldReads] = useState(0);
  const heldAsked = useRef(0);
  /** Bumped to read the preview again: a file picked (the same one too), Try again, Take them out. */
  const [reads, setReads] = useState(0);
  /** Only the newest answer asked for is shown: every read, write and file cleared takes the next number. */
  const asked = useRef(0);
  const input = useRef<HTMLInputElement>(null);
  const chosen = meters.find((m) => KEY(m) === meter) ?? meters[0];
  const query = (write: boolean) => {
    const q = new URLSearchParams({ device: chosen!.device, part: chosen!.part });
    if (zone && zone !== home) q.set('time_zone', zone);
    q.set('preview', String(!write));
    for (const [k, v] of Object.entries(fixes)) if (v) q.set(k, v);
    return q;
  };
  const again = () => setReads((n) => n + 1);
  // What the chosen meter holds brought in, so that Take them out again names its hours after a reload too.
  useEffect(() => {
    if (!chosen) return;
    const n = ++heldAsked.current;
    setHeld(null);
    request<Held>('GET', `/energy/import?${new URLSearchParams({ device: chosen.device, part: chosen.part })}`).then(
      (x) => n === heldAsked.current && setHeld(x),
      () => undefined,
    );
  }, [chosen && KEY(chosen), heldReads]);
  // A file, a meter, a time zone or a guess put right: read it again. The last preview stays until the next one comes.
  useEffect(() => {
    if (!file || !chosen) return;
    const n = ++asked.current;
    setBusy('reading');
    setFault(null);
    setWritten(null);
    send(query(false), file).then(
      (x) => {
        if (n !== asked.current) return;
        setPreview(x);
        if (x.statistics?.length) setOffered(x.statistics);
        setBusy(null);
      },
      (e) => {
        if (n !== asked.current) return;
        setFault(faultOf(e, again));
        setBusy(null);
      },
    );
  }, [file, chosen && KEY(chosen), zone, JSON.stringify(fixes), reads]);
  if (!chosen) return <p class="small muted">{t('ehist.no_meter')}</p>;
  const pick = (el: HTMLInputElement) => {
    const f = el.files?.[0];
    // Emptied, so that choosing the same file again reads it again (a browser says no change otherwise).
    el.value = '';
    // A pick cancelled keeps the file there was.
    if (!f) return;
    // A preview of the file before, still coming, is not shown.
    asked.current++;
    setPreview(null);
    setFixes({});
    setStatistic('');
    setOffered([]);
    setWritten(null);
    setFault(null);
    setBusy(null);
    // The core reads at most 16 MiB: a larger file is not sent.
    if (f.size > MAX_BYTES) {
      setFile(null);
      setFault({ text: t('ehist.too_large', { size: bytes(f.size) }) });
      return;
    }
    setFile(f);
    again();
  };
  const fix = (x: Fixes) => setFixes({ ...fixes, ...x });
  const bringIn = async () => {
    if (!file || !preview || preview.problem) return;
    const n = ++asked.current;
    setBusy('writing');
    setFault(null);
    try {
      const x = await send(query(true), file);
      if (n !== asked.current) return;
      setPreview(x);
      setWritten(x.written ?? x.hours);
      setHeldReads((k) => k + 1);
    } catch (e) {
      if (n === asked.current) setFault(faultOf(e, () => void bringIn()));
    } finally {
      if (n === asked.current) setBusy(null);
    }
  };
  const takeOut = async () => {
    const name = meterName(chosen);
    // The hours it holds as the core says, else those written here, else in general.
    const text =
      held && held.hours > 0 && held.first && held.last
        ? t('ehist.remove_text_held', { ...many(held.hours), from: date(held.first), to: date(held.last) })
        : written
          ? t('ehist.remove_text_n', many(written))
          : t('ehist.remove_text');
    if (!(await confirm({ title: t('ehist.remove_title', { part: name }), text, yes: t('ehist.remove'), danger: true }))) return;
    setBusy('removing');
    try {
      const { removed } = await request<{ removed: number }>('DELETE', `/energy/import?${new URLSearchParams({ device: chosen.device, part: chosen.part })}`);
      setWritten(null);
      setHeldReads((k) => k + 1);
      toast({ tone: 'ok', text: t('ehist.removed', many(removed)) });
      // The hours taken out may be brought in again: the preview says so.
      again();
    } catch (e) {
      toast({ tone: 'danger', text: errorText(e) });
    } finally {
      setBusy(null);
    }
  };
  // Nothing is changed while a file is written or taken out, so that no newer preview is asked for meanwhile.
  const waits = busy === 'writing' || busy === 'removing';
  const statisticForm = !!preview && (preview.format === 'ha_statistics' || preview.problem === 'several_statistics');
  // The file's statistics, when the answer listed them, are a choice; one is typed where none were listed, or beside the list where it is full.
  const typed = offered.length === 0 || offered.length >= OFFERED;
  /** Whether the field a refusal names is on the page, to say it there. */
  const onPage: Record<Place, boolean> = { part: true, time_zone: true, column: !!preview?.header?.length, times: !!preview?.times, unit: !!preview?.unit, decimal: !!preview?.decimal, statistic: statisticForm };
  const at = (p: Place) => (fault?.at === p && onPage[p] ? fault.text : null);
  /** A refusal said under the file's fields: one that names no field on the page. */
  const loose = fault && !(fault.at && onPage[fault.at]) ? fault : null;
  const energyColumns = preview?.columns?.flatMap((c) => ((c.use === 'energy' || c.use === 'reading') && c.index !== undefined ? [c.index] : [])) ?? [];
  const energyColumn = energyColumns.join('|');
  // Said once each answer comes: a short line, not the whole preview (a refusal is said by its own alert).
  const said = busy === 'reading' || fault ? '' : written !== null ? t('ehist.written', many(written)) : preview && !preview.problem ? t('ehist.status_read', { summary: summaryOf(preview) }) : '';
  return (
    <div class="stack energy-import">
      <SelectField label={t('ehist.meter')} hint={t('ehist.meter_hint')} value={KEY(chosen)} onValue={(v) => (setMeter(v), setFixes({}))} options={meters.map((m) => ({ value: KEY(m), label: meterName(m) }))} disabled={meters.length < 2 || waits} error={at('part')} />
      {held && held.hours > 0 && held.first && held.last && <p class="small muted">{t('ehist.held', { ...many(held.hours), from: date(held.first), to: date(held.last) })}</p>}
      <div class="field">
        <span class="field-label" id="ehist-file">
          {t('ehist.file')}
        </span>
        <input ref={input} type="file" accept=".csv,.tsv,.txt,.json,text/csv,text/tab-separated-values,text/plain,application/json" hidden onChange={(e) => pick(e.target as HTMLInputElement)} />
        <div class="cluster">
          <Button size="sm" icon="arrowup" disabled={waits} aria-describedby="ehist-file ehist-file-hint" onClick={() => input.current?.click()}>
            {t('ehist.choose')}
          </Button>
          {file && <span class="small">{t('ehist.chosen', { name: file.name, size: bytes(file.size) })}</span>}
        </div>
        <p class="field-hint" id="ehist-file-hint">
          {t('ehist.file_hint')}
        </p>
      </div>
      <SelectField
        label={t('ehist.zone')}
        hint={t(preview?.format === 'ha_statistics' ? 'ehist.zone_hint_ha' : 'ehist.zone_hint')}
        value={zone}
        onValue={setZone}
        options={zones(home).map((z) => ({ value: z, label: zoneText(z) }))}
        disabled={waits}
        error={at('time_zone')}
      />
      {loose && (
        <p class="field-error" role="alert">
          {loose.text}{' '}
          {loose.again && (
            <Button size="sm" variant="quiet" onClick={loose.again}>
              {t('common.try_again')}
            </Button>
          )}
        </p>
      )}
      {busy === 'reading' && <Spinner label={t('ehist.reading')} />}
      <p class="visually-hidden" role="status">
        {said}
      </p>
      {preview && (
        <>
          <Preview x={preview} />
          {/* A guess put right sends the preview again with it. */}
          <div class="form-row energy-import-fixes">
            {preview.header && preview.header.length > 0 && (
              <SelectField
                label={t('ehist.column')}
                value={fixes.column ?? energyColumn}
                onValue={(column) => fix({ column })}
                options={[
                  // Several columns summed, as the core read them.
                  ...(energyColumns.length > 1 ? [{ value: energyColumn, label: energyColumns.map((i) => columnName(preview, i)).join(' + ') }] : []),
                  ...preview.header.map((h, i) => ({ value: String(i + 1), label: columnName(preview, i + 1, h) })),
                ]}
                placeholder={t('ehist.column_pick')}
                disabled={waits}
                error={at('column')}
              />
            )}
            {preview.times && <SelectField label={t('ehist.times')} value={fixes.times ?? preview.times} onValue={(v) => fix({ times: v as Fixes['times'] })} options={(['start', 'end'] as const).map((v) => ({ value: v, label: t(`ehist.times_${v}`) }))} disabled={waits} error={at('times')} />}
            {preview.unit && (
              <SelectField
                label={t('ehist.unit')}
                hint={t(preview.unit_named ? 'ehist.unit_named' : 'ehist.unit_taken')}
                value={fixes.unit ?? preview.unit}
                onValue={(v) => fix({ unit: v as Fixes['unit'] })}
                options={[
                  { value: 'watt_hour', label: 'Wh' },
                  { value: 'kilowatt_hour', label: 'kWh' },
                ]}
                disabled={waits}
                error={at('unit')}
              />
            )}
            {preview.decimal && <SelectField label={t('ehist.decimal')} value={fixes.decimal ?? preview.decimal} onValue={(v) => fix({ decimal: v as Fixes['decimal'] })} options={(['point', 'comma'] as const).map((v) => ({ value: v, label: t(`ehist.decimal_${v}`) }))} disabled={waits} error={at('decimal')} />}
          </div>
          {statisticForm && offered.length > 0 && (
            <SelectField
              label={t('ehist.statistic')}
              hint={t('ehist.statistic_list_hint')}
              value={fixes.statistic ?? preview.statistic ?? ''}
              onValue={(v) => fix({ statistic: v })}
              options={offered.map((x) => ({ value: x.id, label: x.unit ? t('ehist.statistic_unit', { statistic: x.id, unit: x.unit }) : x.id }))}
              placeholder={t('ehist.statistic_pick')}
              disabled={waits}
              error={typed ? null : at('statistic')}
            />
          )}
          {statisticForm && typed && (
            <form
              class="form-row energy-change"
              onSubmit={(e) => {
                e.preventDefault();
                if (statistic.trim()) fix({ statistic: statistic.trim() });
              }}
            >
              <TextField
                label={t(offered.length ? 'ehist.statistic_other' : 'ehist.statistic')}
                hint={offered.length ? t('ehist.statistic_more', many(OFFERED)) : preview.statistic ? t('ehist.statistic_read', { statistic: preview.statistic }) : t('ehist.statistic_hint')}
                value={statistic}
                onValue={setStatistic}
                disabled={waits}
                error={at('statistic')}
              />
              <span>
                <Button type="submit" size="sm" disabled={!statistic.trim() || waits}>
                  {t('ehist.statistic_use')}
                </Button>
              </span>
            </form>
          )}
          {written !== null ? (
            <p class="small">{t('ehist.written', many(written))}</p>
          ) : (
            !preview.problem &&
            preview.hours > 0 && (
              <div class="form-actions">
                <Button variant="primary" busy={busy === 'writing'} disabled={!!busy} onClick={() => void bringIn()}>
                  {t('ehist.bring_in')}
                </Button>
              </div>
            )
          )}
        </>
      )}
      {/* Offered unless the core said the meter holds nothing brought in. */}
      {!(held && held.hours === 0 && written === null) && (
        <div>
          <Button size="sm" variant="quiet" busy={busy === 'removing'} disabled={!!busy} onClick={() => void takeOut()}>
            {t('ehist.remove')}
          </Button>
        </div>
      )}
    </div>
  );
}
