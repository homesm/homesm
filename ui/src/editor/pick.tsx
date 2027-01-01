// The sheet every blank opens: a list of what fits (grouped, searchable when
// long; devices with their values by room or by kind in `pick-list.tsx`), or
// a number with its unit, a duration, a time, days of the week (and day
// types), several of a list, or a text. One
// host, opened with `pick(...)`, answers the chosen value.
import { signal } from '@preact/signals';
import { useState } from 'preact/hooks';
import type { Device } from '../api/types';
import { away } from '../api/client';
import { Dialog } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button, Slider, TextField } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { session } from '../state/system';
import { unitTable, isoDuration, isoSeconds, isoText, percent, weekday } from '../text/format';
import { t } from '../text/t';
import type { Choice } from './home';
import { unitLabel } from './home';
import './pick.css';

/** Another way to answer, offered under any sheet: the sheet closes and `run` asks instead. */
type More = { more?: { label: string; run: () => void } };
type Req = More & (
  /** `others`: the same choices made of another home's devices, for "Your other homes" (Multihome). */
  | { kind: 'list'; title: string; items: Choice[]; current?: unknown; empty?: string; others?: (list: Device[]) => Choice[] }
  | { kind: 'number'; title: string; value?: number; unit?: string; min?: number; max?: number; step?: number; integer?: boolean }
  | { kind: 'duration'; title: string; value?: string; negative?: boolean }
  | { kind: 'time'; title: string; value?: string }
  | { kind: 'text'; title: string; value?: string; multiline?: boolean; hint?: string; test?: (s: string) => string | null; values?: { label: string; text: string }[] }
  /** `types`: day types beside the days of the week (rules.md, "Day types"). */
  | { kind: 'days'; title: string; value?: string[]; types?: boolean }
  /** Several of a list, ticked; an empty answer only when `none` says what it means. */
  | { kind: 'many'; title: string; items: Choice[]; current?: unknown[]; none?: string });

/** The open request; `seq` tells one from the next, so that a new list starts with its own search and room. */
const open = signal<(Req & { resolve: (v: unknown) => void; seq: number }) | null>(null);
let seq = 0;

export function pick<T = unknown>(req: Req): Promise<T | undefined> {
  return new Promise((resolve) => {
    open.value = { ...req, resolve: resolve as (v: unknown) => void, seq: ++seq };
  });
}

function close(v?: unknown) {
  const o = open.peek();
  open.value = null;
  o?.resolve(v);
}

/** Whether a choice is the current one, given as `JSON.stringify(current)`. */
export const isOn = (c: Choice, cur: string) => JSON.stringify(c.data) === cur;

/** Choices as a list, grouped as they say. */
export function PlainList({ list, cur, onPick }: { list: Choice[]; cur: string; onPick: (c: Choice) => void }) {
  const groups = new Map<string, Choice[]>();
  for (const c of list) {
    const g = c.group ?? '';
    const l = groups.get(g);
    if (l) l.push(c);
    else groups.set(g, [c]);
  }
  return (
    <>
      {[...groups].map(([g, l]) => (
        <div class="pick-group" key={g}>
          {g && <h3 class="control-title">{g}</h3>}
          <div class="pick-list">
            {l.map((c, n) => (
              <button type="button" class="pick-item" aria-pressed={isOn(c, cur)} onClick={() => onPick(c)} key={n}>
                <span class="pick-label">{c.label}</span>
                {c.sub && <span class="pick-sub">{c.sub}</span>}
                {isOn(c, cur) && <Icon name="check" size={16} />}
              </button>
            ))}
          </div>
        </div>
      ))}
    </>
  );
}

/** A list of devices' parts or values: its own chunk, loaded with the first such list. */
const DeviceList = lazyPart(() => import('./pick-list').then((m) => m.DeviceList));
/** "Your other homes", folded below a list of devices: loaded only for a person with Multihome on. */
const OtherHomes = lazyPart(() => import('../pages/OtherHomes').then((m) => m.OtherHomes));

function ListPick({ req }: { req: Extract<Req, { kind: 'list' }> }) {
  const [q, setQ] = useState('');
  const cur = JSON.stringify(req.current);
  const low = q.toLocaleLowerCase();
  const items = q ? req.items.filter((c) => `${c.label} ${c.sub ?? ''} ${c.group ?? ''}`.toLocaleLowerCase().includes(low)) : req.items;
  return (
    <>
      {req.items.some((c) => c.of) ? (
        <DeviceList items={req.items} cur={cur} onPick={close} />
      ) : (
        <>
          {/* A touch screen keeps its keyboard down until the search is tapped. */}
          {req.items.length > 10 && <TextField label={t('common.search')} value={q} onValue={setQ} type="search" autoFocus={matchMedia('(pointer: fine)').matches} />}
          {!items.length && <p class="muted">{req.empty ?? t('ed.nothing_fits')}</p>}
          <PlainList list={items} cur={cur} onPick={(c) => close(c.data)} />
        </>
      )}
      {req.others && session.value?.multihome && !away && <OtherHomes build={req.others} onPick={close} />}
    </>
  );
}

function NumberPick({ req }: { req: Extract<Req, { kind: 'number' }> }) {
  const quantity = req.unit ? unitTable.value[req.unit]?.quantity : undefined;
  const units = quantity ? Object.entries(unitTable.value).filter(([, u]) => u.quantity === quantity).map(([id]) => id) : [];
  const [v, setV] = useState(req.value !== undefined ? String(req.value) : '');
  const [unit, setUnit] = useState(req.unit);
  const n = Number(v.replace(',', '.'));
  const ok = v !== '' && !Number.isNaN(n) && (!req.integer || Number.isInteger(n));
  const pct = unit === 'percent';
  return (
    <form
      class="form"
      onSubmit={(e) => {
        e.preventDefault();
        if (ok) close({ number: n, ...(unit ? { unit } : {}) });
      }}
    >
      {pct ? (
        <Slider label={req.title} value={ok ? n : 50} min={req.min ?? 0} max={req.max ?? 100} format={(x) => percent(x)} onCommit={(x) => setV(String(x))} />
      ) : null}
      <div class="form-row">
        <TextField label={t('ed.number')} value={v} onValue={setV} inputMode="decimal" autoFocus={!pct} />
        {units.length > 1 && (
          <div class="field">
            <label class="field-label" for="pick-unit">
              {t('ed.unit')}
            </label>
            <select id="pick-unit" class="input select" value={unit} onChange={(e) => setUnit((e.target as HTMLSelectElement).value)}>
              {units.map((u) => (
                <option value={u} key={u}>
                  {unitLabel(u)}
                </option>
              ))}
            </select>
          </div>
        )}
        {units.length <= 1 && unit && <p class="pick-unit">{unitLabel(unit)}</p>}
      </div>
      <div class="form-actions">
        <Button type="submit" variant="primary" disabled={!ok}>
          {t('common.done')}
        </Button>
      </div>
    </form>
  );
}

const QUICK = [10, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200];
const UNITS: [string, number][] = [
  ['second', 1],
  ['minute', 60],
  ['hour', 3600],
  ['day', 86400],
];

function DurationPick({ req }: { req: Extract<Req, { kind: 'duration' }> }) {
  const cur = isoSeconds(req.value);
  const start = Number.isNaN(cur) ? 300 : Math.abs(cur);
  const best = [...UNITS].reverse().find(([, s]) => start % s === 0 && start >= s) ?? UNITS[0]!;
  const [n, setN] = useState(String(start / best[1]));
  const [u, setU] = useState(best[1]);
  const [neg, setNeg] = useState(!Number.isNaN(cur) && cur < 0);
  const secs = Number(n.replace(',', '.')) * u;
  const ok = n !== '' && !Number.isNaN(secs) && secs >= 0 && secs <= 7 * 86400;
  const done = (s: number) => close(isoDuration(neg ? -s : s));
  return (
    <form
      class="form"
      onSubmit={(e) => {
        e.preventDefault();
        if (ok) done(secs);
      }}
    >
      {req.negative && (
        <div class="segmented" role="radiogroup">
          <button type="button" role="radio" class={`seg ${!neg ? 'is-on' : ''}`} aria-checked={!neg} onClick={() => setNeg(false)}>
            {t('ed.after')}
          </button>
          <button type="button" role="radio" class={`seg ${neg ? 'is-on' : ''}`} aria-checked={neg} onClick={() => setNeg(true)}>
            {t('ed.before')}
          </button>
        </div>
      )}
      <div class="chips">
        {QUICK.map((s) => (
          <button type="button" class="chip" key={s} aria-pressed={s === start} onClick={() => done(s)}>
            {unitText(s)}
          </button>
        ))}
      </div>
      <div class="form-row">
        <TextField label={t('ed.how_long')} value={n} onValue={setN} inputMode="decimal" />
        <div class="field">
          <label class="field-label" for="pick-dunit">
            {t('ed.unit')}
          </label>
          <select id="pick-dunit" class="input select" value={u} onChange={(e) => setU(Number((e.target as HTMLSelectElement).value))}>
            {UNITS.map(([name, s]) => (
              <option value={s} key={s}>
                {t(`ed.unit_${name}` as 'ed.unit_second')}
              </option>
            ))}
          </select>
        </div>
      </div>
      <div class="form-actions">
        <Button type="submit" variant="primary" disabled={!ok}>
          {t('common.done')}
        </Button>
      </div>
    </form>
  );
}

function unitText(s: number): string {
  return isoText(isoDuration(s));
}

function TimePick({ req }: { req: Extract<Req, { kind: 'time' }> }) {
  const [v, setV] = useState(req.value ?? '07:00');
  return (
    <form
      class="form"
      onSubmit={(e) => {
        e.preventDefault();
        if (/^\d\d:\d\d$/.test(v)) close(v);
      }}
    >
      <TextField label={req.title} type="time" value={v} onValue={setV} autoFocus />
      <div class="form-actions">
        <Button type="submit" variant="primary">
          {t('common.done')}
        </Button>
      </div>
    </form>
  );
}

/** A text with {values} in it, the values shown as pills by their names. */
function Pills({ text, values }: { text: string; values: { label: string; text: string }[] }) {
  const out: (string | { label: string })[] = [];
  const re = /\{([^}]*)\}/g;
  let last = 0;
  for (let m = re.exec(text); m; m = re.exec(text)) {
    if (m.index > last) out.push(text.slice(last, m.index));
    out.push({ label: values.find((x) => x.text === m![0])?.label ?? m[1]! });
    last = m.index + m[0].length;
  }
  if (last < text.length) out.push(text.slice(last));
  return (
    <p class="pick-pills" aria-label={t('ed.reads_as')}>
      {out.map((x, i) => (typeof x === 'string' ? <span key={i}>{x}</span> : <span class="value-pill" key={i}>{x.label}</span>))}
    </p>
  );
}

function TextPick({ req }: { req: Extract<Req, { kind: 'text' }> }) {
  const [v, setV] = useState(req.value ?? '');
  const err = req.test ? req.test(v) : null;
  const withValues = !!req.values?.length;
  return (
    <form
      class="form"
      onSubmit={(e) => {
        e.preventDefault();
        if (!err) close(v);
      }}
    >
      {req.multiline || withValues ? (
        <div class="field">
          <label class="field-label" for="pick-text">
            {req.title}
          </label>
          <textarea id="pick-text" class="input" value={v} onInput={(e) => setV((e.target as HTMLTextAreaElement).value)} rows={req.multiline ? 4 : 2} autoFocus />
          {withValues && v.includes('{') && <Pills text={v} values={req.values!} />}
          {err && v && <p class="field-error">{err}</p>}
          {req.hint && <p class="field-hint">{req.hint}</p>}
          {req.values && req.values.length > 0 && (
            <select
              class="input pick-insert"
              aria-label={t('ed.insert_value')}
              value=""
              onChange={(e) => {
                const x = (e.target as HTMLSelectElement).value;
                const area = document.getElementById('pick-text') as HTMLTextAreaElement | null;
                const at = area?.selectionStart ?? v.length;
                if (x) setV(v.slice(0, at) + x + v.slice(at));
              }}
            >
              <option value="">{t('ed.insert_value')}</option>
              {req.values.map((x) => (
                <option value={x.text} key={x.text}>
                  {x.label}
                </option>
              ))}
            </select>
          )}
        </div>
      ) : (
        <TextField label={req.title} value={v} onValue={setV} hint={req.hint} error={v ? err : null} autoFocus />
      )}
      <div class="form-actions">
        <Button type="submit" variant="primary" disabled={!!err}>
          {t('common.done')}
        </Button>
      </div>
    </form>
  );
}

const DAYS = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'];
/** The day types a day picker offers beside the weekdays, the most specific last (rules.md, "Day types"). */
export const DAY_TYPES = ['workday', 'weekend', 'school_holiday', 'half_day', 'public_holiday', 'day_off', 'vacation'] as const;
function DaysPick({ req }: { req: Extract<Req, { kind: 'days' }> }) {
  const [v, setV] = useState<string[]>(req.value?.length ? req.value : DAYS);
  const flip = (d: string) => setV(v.includes(d) ? v.filter((x) => x !== d) : [...v, d]);
  const week = DAYS.filter((d) => v.includes(d));
  const types = DAY_TYPES.filter((d) => v.includes(d));
  return (
    <div class="form">
      <div class="chips">
        {DAYS.map((d, i) => (
          <button type="button" class="chip" aria-pressed={v.includes(d)} key={d} onClick={() => flip(d)}>
            {weekday(i)}
          </button>
        ))}
      </div>
      {req.types && (
        <fieldset class="stack-sm">
          <legend class="small muted">{t('ed.day_types_also')}</legend>
          <div class="chips">
            {DAY_TYPES.map((d) => (
              <button type="button" class="chip" aria-pressed={v.includes(d)} key={d} onClick={() => flip(d)}>
                {t(`ed.days_${d}`)}
              </button>
            ))}
          </div>
        </fieldset>
      )}
      <div class="chips">
        <button type="button" class="chip" onClick={() => setV(DAYS.slice(0, 5))}>
          {t('ed.weekdays')}
        </button>
        <button type="button" class="chip" onClick={() => setV(['sat', 'sun'])}>
          {t('ed.weekends')}
        </button>
        <button type="button" class="chip" onClick={() => setV(DAYS)}>
          {t('ed.every_day')}
        </button>
      </div>
      <div class="form-actions">
        <Button variant="primary" disabled={!v.length} onClick={() => close(week.length === 7 ? [] : [...week, ...types])}>
          {t('common.done')}
        </Button>
      </div>
    </div>
  );
}

function ManyPick({ req }: { req: Extract<Req, { kind: 'many' }> }) {
  const [v, setV] = useState<string[]>((req.current ?? []).map((x) => JSON.stringify(x)));
  const flip = (k: string) => setV(v.includes(k) ? v.filter((x) => x !== k) : [...v, k]);
  return (
    <div class="form">
      <div class="pick-list" role="group" aria-label={req.title}>
        {req.items.map((c, n) => {
          const k = JSON.stringify(c.data);
          return (
            <button type="button" class="pick-item" aria-pressed={v.includes(k)} onClick={() => flip(k)} key={n}>
              <span class="pick-label">{c.label}</span>
              {c.sub && <span class="pick-sub">{c.sub}</span>}
              {v.includes(k) && <Icon name="check" size={16} />}
            </button>
          );
        })}
      </div>
      {/* Said whether or not something is ticked, so the list does not move under a finger. */}
      {req.none && <p class="small muted">{req.none}</p>}
      <div class="form-actions">
        <Button variant="primary" disabled={!v.length && !req.none} onClick={() => close(req.items.filter((c) => v.includes(JSON.stringify(c.data))).map((c) => c.data))}>
          {t('common.done')}
        </Button>
      </div>
    </div>
  );
}

export function PickHost() {
  const o = open.value;
  return (
    <Dialog open={!!o} onClose={() => close(undefined)} title={o?.title ?? ''} size="sm">
      {o?.kind === 'list' && <ListPick req={o} key={o.seq} />}
      {o?.kind === 'number' && <NumberPick req={o} />}
      {o?.kind === 'duration' && <DurationPick req={o} />}
      {o?.kind === 'time' && <TimePick req={o} />}
      {o?.kind === 'text' && <TextPick req={o} />}
      {o?.kind === 'days' && <DaysPick req={o} />}
      {o?.kind === 'many' && <ManyPick req={o} key={o.seq} />}
      {o?.more && (
        <div class="pick-more">
          <Button
            variant="quiet"
            onClick={() => {
              const run = o.more!.run;
              close(undefined);
              run();
            }}
          >
            {o.more.label}
          </Button>
        </div>
      )}
    </Dialog>
  );
}
