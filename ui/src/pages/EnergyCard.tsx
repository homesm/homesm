// A device's energy on its page: what its parts used and cost today, this
// week and this month, or in a period chosen here (`GET /energy` for the
// device), estimated energy marked as such; and for a part with no meter its
// estimate, offered at its kind's typical power, set, changed or removed,
// or said to draw its power all the time (a constant estimate, also on a
// part that does not switch);
// for each part that counts energy, the role it has in the home, with the
// way to Settings › Energy for whoever may configure the home.
// A part that could draw power all the time (a router, a NAS) on a device
// with no energy card has a small collapsed entry for it.
import { useEffect, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { api } from '../api/client';
import type { Device, EnergyUse, Part } from '../api/types';
import { Button, Card, Spinner, SwitchRow, TextField } from '../kit/kit';
import { has } from '../home/model';
import { errorText } from '../state/errors';
import { may } from '../state/system';
import { toast } from '../state/toasts';
import { formatPrefs, quantity, unitSymbol } from '../text/format';
import { partName } from '../text/names';
import { t, type Key } from '../text/t';
import { Calibrate, chosenQuery, cost, estimable, isoDay, setEstimate, watts } from './energyParts';
import { energySetup, type EnergyRole, type EnergyRoles } from './settings/energySetup/api';
import { roleName } from './settings/energySetup/names';

const PERIODS = ['day', 'week', 'month'] as const;
type Period = (typeof PERIODS)[number];
const LABEL: Record<Period, Key> = { day: 'energy.today', week: 'energy.week', month: 'energy.month' };

/** One period's figure: the energy, its cost, and how much of it is estimated. */
function Figure({ label, use }: { label: string; use: EnergyUse }) {
  const total = use.measured_wh + use.estimated_wh;
  const price = cost(use, use.cost);
  return (
    <div class="stat">
      <span class="stat-label">{label}</span>
      <span class="stat-value num">{quantity(total, 'watt_hour', 0)}</span>
      {price && <span class="small muted num">{price}</span>}
      {use.estimated_wh > 0 && (
        <span class="small muted">{use.measured_wh > 0 ? t('energy.of_which_estimated', { energy: quantity(use.estimated_wh, 'watt_hour', 0) }) : t('energy.estimated')}</span>
      )}
    </div>
  );
}

/** Another period, chosen by its first and last day. */
function OtherPeriod({ device }: { device: Device }) {
  const tz = formatPrefs.value.timeZone;
  const [now] = useState(Date.now());
  const [from, setFrom] = useState(() => isoDay(now - 29 * 86400e3, tz));
  const [to, setTo] = useState(() => isoDay(now, tz));
  const [use, setUse] = useState<EnergyUse | null | 'failed'>(null);
  const query = chosenQuery(from, to, tz);
  const key = JSON.stringify(query);
  useEffect(() => {
    if (!query) return;
    let live = true;
    setUse(null);
    api.energy({ ...query, device: device.id }).then(
      (u) => live && setUse(u),
      () => live && setUse('failed'),
    );
    return () => {
      live = false;
    };
  }, [key, device.id]);
  return (
    <div class="stack-sm">
      <div class="form-row">
        <TextField type="date" label={t('energy.from')} value={from} onValue={setFrom} max={to} />
        <TextField type="date" label={t('energy.to')} value={to} onValue={setTo} min={from} error={query ? null : t('energy.bad_period')} />
      </div>
      {use === 'failed' ? <p class="muted">{t('energy.failed')}</p> : use ? <div class="module-stats"><Figure label={t('energy.chosen')} use={use} /></div> : query && <Spinner />}
    </div>
  );
}

/** A part with no meter: its estimate, or one offered at its kind's typical power; drawn all the time with the switch on (a part that does not switch is always so). */
function Estimate({ device, part, suggested, onSaved }: { device: Device; part: Part; suggested?: number; onSaved: () => void }) {
  const current = part.estimate?.watts;
  const currentOff = part.estimate?.off_watts ?? 0;
  const switches = estimable(device, part);
  const currentAlways = !!part.estimate?.constant || !switches;
  const [value, setValue] = useState(current !== undefined ? String(current) : suggested !== undefined ? String(suggested) : '');
  const [off, setOff] = useState(currentOff ? String(currentOff) : '');
  const [always, setAlways] = useState(currentAlways);
  const [busy, setBusy] = useState(false);
  useEffect(() => setValue(current !== undefined ? String(current) : suggested !== undefined ? String(suggested) : ''), [current, suggested]);
  useEffect(() => setOff(currentOff ? String(currentOff) : ''), [currentOff]);
  useEffect(() => setAlways(currentAlways), [currentAlways]);
  const isLight = (part.kind ?? device.kind) === 'light';
  const colour = isLight && has(part, 'color');
  const light = isLight && (has(part, 'level') || colour);
  const n = Number(value.replace(',', '.'));
  const ok = value.trim() !== '' && Number.isFinite(n) && n > 0 && n <= 10000;
  // What it draws while off: none unless given.
  const o = off.trim() === '' ? 0 : Number(off.replace(',', '.'));
  const offOk = always || (Number.isFinite(o) && o >= 0 && o <= 1000);
  const named = device.parts.length > 1 ? partName(device, part) : null;
  const lightHint = colour ? 'energy.estimate_hint_colour' : 'energy.estimate_hint_light';
  const save = async (w: number | null) => {
    setBusy(true);
    try {
      await setEstimate(device, part.id, w, w === null || always ? undefined : o, w !== null && always);
      toast({ tone: 'ok', text: t('common.saved') });
      onSaved();
    } catch (e) {
      toast({ tone: 'danger', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  if (!may('configure', { device: device.id, place: device.place })) {
    return current !== undefined ? (
      <p class="small muted">
        {part.estimate?.constant ? t('energy.constant_at', { watts: watts(current) }) : t(light ? 'energy.estimated_at_full' : 'energy.estimated_at', { watts: watts(current) })}
        {currentOff > 0 && ` · ${t('energy.off_at', { watts: watts(currentOff) })}`}
      </p>
    ) : null;
  }
  const label = always ? (named ? t('energy.constant_label_part', { part: named }) : t('energy.constant_label')) : named ? t('energy.estimate_label_part', { part: named }) : t('energy.estimate_label');
  const hint = always ? t('energy.constant_hint') : suggested !== undefined ? t('energy.estimate_typical', { watts: watts(suggested) }) : t(light ? lightHint : 'energy.estimate_hint');
  return (
    <form
      class="form"
      onSubmit={(e) => {
        e.preventDefault();
        if (ok && offOk) void save(n);
      }}
    >
      <p class="small muted">{current === undefined ? t('energy.estimate_none') : part.estimate?.constant ? t('energy.constant_set') : t('energy.estimate_set')}</p>
      {switches && <SwitchRow label={t('energy.constant')} hint={t('energy.constant_switch_hint')} checked={always} disabled={busy} onChange={setAlways} />}
      <TextField
        label={label}
        hint={hint}
        value={value}
        onValue={setValue}
        inputMode="decimal"
        suffix={unitSymbol('watt')}
        error={value.trim() && !ok ? t('energy.watts_range') : null}
      />
      {light && suggested !== undefined && !always && <p class="small muted">{t(lightHint)}</p>}
      {!always && (
      <details class="estimate-more" open={currentOff > 0}>
        <summary>{t('energy.estimate_more')}</summary>
        <TextField
          label={t('energy.off_label')}
          hint={t('energy.off_hint')}
          value={off}
          onValue={setOff}
          inputMode="decimal"
          placeholder="0"
          suffix={unitSymbol('watt')}
          error={!offOk ? t('energy.off_range') : null}
        />
      </details>
      )}
      <div class="form-actions">
        {current !== undefined && (
          <Button variant="quiet" disabled={busy} onClick={() => void save(null)}>
            {t('energy.estimate_remove')}
          </Button>
        )}
        <Button type="submit" variant="primary" busy={busy} disabled={!ok || !offOk || (n === current && always === !!part.estimate?.constant && (always || o === currentOff))}>
          {t('common.save')}
        </Button>
      </div>
    </form>
  );
}

/** A device with no energy card: "Draws power all the time?", collapsed, its watts saved or removed as a constant estimate of `part`. */
export function ConstantEntry({ device, part }: { device: Device; part: Part }) {
  const current = part.estimate?.constant ? part.estimate.watts : undefined;
  const [value, setValue] = useState(current !== undefined ? String(current) : '');
  const [busy, setBusy] = useState(false);
  useEffect(() => setValue(current !== undefined ? String(current) : ''), [current]);
  const n = Number(value.replace(',', '.'));
  const ok = value.trim() !== '' && Number.isFinite(n) && n > 0 && n <= 10000;
  if (!may('configure', { device: device.id, place: device.place })) {
    return current !== undefined ? <p class="small muted">{t('energy.constant_at', { watts: watts(current) })}</p> : null;
  }
  const save = async (w: number | null) => {
    setBusy(true);
    try {
      await setEstimate(device, part.id, w, undefined, w !== null);
      toast({ tone: 'ok', text: t('common.saved') });
    } catch (e) {
      toast({ tone: 'danger', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <details class="estimate-more card" open={current !== undefined}>
      <summary>{t('energy.constant_offer')}</summary>
      <form
        class="form"
        onSubmit={(e) => {
          e.preventDefault();
          if (ok) void save(n);
        }}
      >
        <p class="small muted">{current !== undefined ? t('energy.constant_at', { watts: watts(current) }) : t('energy.constant_offer_text')}</p>
        <TextField label={t('energy.constant_label')} value={value} onValue={setValue} inputMode="decimal" suffix={unitSymbol('watt')} error={value.trim() && !ok ? t('energy.watts_range') : null} />
        <div class="form-actions">
          {current !== undefined && (
            <Button variant="quiet" disabled={busy} onClick={() => void save(null)}>
              {t('common.remove')}
            </Button>
          )}
          <Button type="submit" variant="primary" busy={busy} disabled={!ok || n === current}>
            {t('common.save')}
          </Button>
        </div>
      </form>
    </details>
  );
}

/** The parts that count something for the home's energy: a meter, a charger's energy, a home battery's store, a gas, water or heat meter. */
const COUNTS = ['energy_meter', 'ev_charger', 'energy_storage', 'gas_meter', 'water_meter', 'heat_meter'];

/**
 * Each part's role in the home: for whoever may configure the home as `GET /energy/roles` gives it (with a part
 * waiting for its question, or left out), with the way to Settings › Energy; for anyone else the role a person set,
 * or the one the device's figures count it by.
 */
function Roles({ device, figures }: { device: Device; figures: EnergyUse | null }) {
  // Settings › Energy's own test (pages/Settings.tsx, SECTIONS): whoever may configure the home.
  const setup = may('configure');
  const [roles, setRoles] = useState<EnergyRoles | null>(null);
  useEffect(() => {
    if (setup) energySetup.roles().then(setRoles, () => setRoles(null));
  }, [setup, device.id]);
  const counting = device.parts.filter((p) => COUNTS.some((c) => has(p, c)));
  if (!counting.length) return null;
  const lines = counting
    .map((p) => {
      const known = roles?.parts.find((x) => x.device === device.id && x.part === p.id);
      const role: EnergyRole | undefined = known ? known.role : (p.energy?.role ?? figures?.parts.find((x) => x.part === p.id)?.role ?? undefined);
      const text = known?.excluded
        ? t('energy.role_left_out')
        : known && known.source === 'asked'
          ? t('energy.role_waiting')
          : known && known.source === 'found'
            ? t('energy.role_found')
            : role
            ? t('energy.role', { role: roleName(role) })
            : null;
      return text && { id: p.id, text: device.parts.length > 1 ? `${partName(device, p)}: ${text}` : text };
    })
    .filter((x): x is { id: string; text: string } => !!x);
  return (
    <div class="stack-sm">
      {lines.map((l) => (
        <p class="small muted" key={l.id}>
          {l.text}
        </p>
      ))}
      {setup && (
        <p class="small">
          <Link href="/settings/energy">{t('energy.role_set')}</Link>
        </p>
      )}
    </div>
  );
}

export function EnergyCard({ device }: { device: Device }) {
  const [figures, setFigures] = useState<Record<Period, EnergyUse> | null | 'failed'>(null);
  const [other, setOther] = useState(false);
  const [again, setAgain] = useState(0);
  const estimates = device.parts.map((p) => `${p.estimate?.watts ?? ''}${p.estimate?.off_watts ?? ''}${p.estimate?.constant ? 'c' : ''}${p.energy?.role ?? ''}`).join(',');
  useEffect(() => {
    let live = true;
    Promise.all(PERIODS.map((period) => api.energy({ period, device: device.id }))).then(
      ([day, week, month]) => live && setFigures({ day: day!, week: week!, month: month! }),
      () => live && setFigures('failed'),
    );
    return () => {
      live = false;
    };
  }, [device.id, estimates, again]);
  // A part that switches, and one that does not but draws its power all the time.
  const parts = device.parts.filter((p) => estimable(device, p) || !!p.estimate?.constant);
  const counted = figures && figures !== 'failed' && figures.month.parts.length > 0;
  const powerOnly = device.parts.some((p) => has(p, 'power_measurement') && !has(p, 'energy_meter'));
  return (
    <Card title={t('energy.title')} actions={<Link href="/energy">{t('energy.all')}</Link>}>
      <div class="stack">
        {figures === 'failed' ? (
          <p class="muted">{t('energy.failed')}</p>
        ) : !figures ? (
          <Spinner />
        ) : (
          <div class="module-stats">
            {PERIODS.map((p) => (
              <Figure key={p} label={t(LABEL[p])} use={figures[p]} />
            ))}
          </div>
        )}
        {figures && figures !== 'failed' && powerOnly && !counted && <p class="small muted">{t('energy.power_only')}</p>}
        {parts.map((p) => (
          <Estimate
            key={p.id}
            device={device}
            part={p}
            suggested={figures && figures !== 'failed' ? figures.day.unmetered.find((u) => u.part === p.id)?.suggested_watts : undefined}
            onSaved={() => setAgain((n) => n + 1)}
          />
        ))}
        {may('configure', { device: device.id, place: device.place }) &&
          parts.map((p) => <Calibrate key={`calibrate-${p.id}`} device={device} part={p} onSaved={() => setAgain((n) => n + 1)} />)}
        <Roles device={device} figures={figures && figures !== 'failed' ? figures.month : null} />
        {other ? (
          <OtherPeriod device={device} />
        ) : (
          <Button variant="quiet" size="sm" onClick={() => setOther(true)}>
            {t('energy.other_period')}
          </Button>
        )}
      </div>
    </Card>
  );
}
