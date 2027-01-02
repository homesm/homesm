// Settings › Energy's prices (docs/contracts/api.md, "Tariffs"): the home's
// currency, and for each medium its tariffs by the day they hold from, the
// one in force marked; "Change from …" adds one from a chosen day and keeps
// the one before. A price is one for every unit, by time of day (bands that
// cover each weekday and weekend day exactly once, a gap or an overlap said
// at its place as it is typed), from a price device (with a country's VAT
// and usual surcharge from a preset, and the rate a price in another
// currency was converted at), or for energy returned a share of the import
// price; with the standing charge, the capacity fee, gas's calorific value
// and the billing day. One Save sends the whole document; what the core
// refuses shows at its field by the pointer it gives. A home other than the
// first may use the installation's prices instead. Under them, "Check
// against a bill" opens the Energy page's bill sheet (a chunk of its own,
// loaded when opened) for last month's bill.
import { Fragment } from 'preact';
import { useEffect, useRef, useState } from 'preact/hooks';
import { ApiError } from '../../../api/client';
import { has } from '../../../home/model';
import { confirm } from '../../../kit/dialog';
import { Button, Card, Pill, SelectField, Spinner, SwitchRow, TextField } from '../../../kit/kit';
import { lazyPart } from '../../../kit/lazy';
import { devices, reading, useTopics } from '../../../state/live';
import { errorText } from '../../../state/errors';
import { readSystem, system } from '../../../state/system';
import { toast } from '../../../state/toasts';
import { calendarDay, currencies, formatPrefs, money, num, percent, textLocale, timeOfDay } from '../../../text/format';
import { t } from '../../../text/t';
import { isoDay } from '../../energyParts';
import { energySetup, refusal, type EnergyPrice, type EnergyRoles, type EnergyTariff, type EnergyTariffPreset, type EnergyTariffs, type EnergyTariffsSettings, type Medium } from './api';
import { bandFault, endOf, typedEnd, type BandDays } from './bands';

const MEDIA: Medium[] = ['electricity', 'electricity_export', 'gas', 'water', 'heat'];
/** Check against a bill: the Energy page's sheet, loaded when opened. */
const BillSheet = lazyPart(() => import('../../../energy/bills/BillSheet').then((m) => m.BillSheet));
type Kind = EnergyPrice['kind'];
/** The kinds of price each medium offers (a tariff stored with another keeps it). */
const KINDS: Record<Medium, Kind[]> = {
  electricity: ['fixed', 'time_of_use', 'device'],
  electricity_export: ['fixed', 'share', 'device', 'time_of_use'],
  gas: ['fixed', 'time_of_use'],
  water: ['fixed', 'time_of_use'],
  heat: ['fixed', 'time_of_use'],
};
const UNIT: Record<Medium, string> = { electricity: 'kWh', electricity_export: 'kWh', gas: 'kWh', water: 'm³', heat: 'kWh' };
const DAYS: BandDays[] = ['every_day', 'weekdays', 'weekend'];
const PER = ['day', 'month', 'year'] as const;
const BASES = ['top3_hours_month', 'top_quarter_hour_month', 'mean_12_monthly_peaks'] as const;
const PRICE = 100_000;
/** The first home, whose prices are the installation's. */
const FIRST_HOME = 'p_home';

// ------------------------------------------------------------ what is edited

interface EBand {
  key: number;
  days: BandDays;
  from: string;
  /** As a time field holds it: "00:00" for midnight at the day's end. */
  to: string;
  per_unit: string;
}
/** A price as typed, with the fields of every kind, so that changing the kind loses nothing. */
interface EPrice {
  kind: Kind;
  per_unit: string;
  bands: EBand[];
  holidays: boolean;
  device: string;
  factor: string;
  surcharge: string;
  vat: string;
  fallback: string;
  /** In %. */
  share: string;
  /** The surcharge holds the figure a preset filled in, not one the person typed or saved. */
  presetSurcharge: boolean;
}
interface ETariff {
  key: number;
  valid_from: string | null;
  price: EPrice;
  charge: string;
  per: (typeof PER)[number];
  fee: string;
  basis: (typeof BASES)[number];
  /** What the fee is per, '' when left out (a month). */
  feePer: '' | 'month' | 'year';
  /** The least kW billed, as typed. */
  minKw: string;
  /** A stepped fee's steps: shown, not edited here, sent back as they came. */
  steps: CapacityStep[] | null;
  calorific: string;
}
type CapacityStep = NonNullable<NonNullable<EnergyTariff['capacity_fee']>['steps']>[number];
interface EMedium {
  billing_day: string;
  tariffs: ETariff[];
}
interface EDoc {
  currency: string;
  media: Record<Medium, EMedium>;
}
/** A fault at a field, by its JSON pointer into the document sent. */
interface Fault {
  at: string;
  text: string;
}

let keys = 0;
const key = () => ++keys;
const str = (n: number | undefined) => (n === undefined ? '' : String(n));

function priceEdit(p?: EnergyPrice): EPrice {
  const e: EPrice = { kind: 'fixed', per_unit: '', bands: [], holidays: false, device: '', factor: '', surcharge: '', vat: '', fallback: '', share: '', presetSurcharge: false };
  if (!p) return e;
  e.kind = p.kind;
  if (p.kind === 'fixed') e.per_unit = str(p.per_unit);
  else if (p.kind === 'time_of_use') {
    e.bands = p.bands.map((b) => ({ key: key(), days: b.days, from: b.from, to: typedEnd(b.to), per_unit: str(b.per_unit) }));
    e.holidays = !!p.holidays_as_weekend;
  } else if (p.kind === 'device') Object.assign(e, { device: p.device, factor: str(p.factor), surcharge: str(p.surcharge), vat: str(p.vat), fallback: str(p.fallback) });
  else e.share = str(Math.round(p.share * 1e6) / 1e4);
  return e;
}

function tariffEdit(x: EnergyTariff): ETariff {
  return {
    key: key(),
    valid_from: x.valid_from,
    price: priceEdit(x.price),
    charge: str(x.standing_charge?.amount),
    per: x.standing_charge?.per ?? 'day',
    fee: str(x.capacity_fee?.per_kw),
    basis: x.capacity_fee?.basis ?? 'top3_hours_month',
    feePer: x.capacity_fee?.per ?? '',
    minKw: str(x.capacity_fee?.min_kw),
    steps: x.capacity_fee?.steps ?? null,
    calorific: str(x.calorific_value),
  };
}

function editOf(x: EnergyTariffs): EDoc {
  const media = {} as Record<Medium, EMedium>;
  for (const m of MEDIA) {
    const med = x.media[m];
    media[m] = { billing_day: str(med?.billing_day), tariffs: (med?.tariffs ?? []).map(tariffEdit) };
  }
  return { currency: x.currency ?? system.peek()?.energy?.currency ?? 'EUR', media };
}

/** A number as typed: undefined when empty, null when it is none. A comma is a decimal mark. */
function parse(s: string): number | undefined | null {
  const v = s.trim();
  if (!v) return undefined;
  const n = Number(v.replace(',', '.'));
  return Number.isFinite(n) ? n : null;
}

/** What is wrong with a number typed, or null: `strict` also asks for one that is needed and empty. */
function numberFault(s: string, min: number, max: number, needed: boolean, strict: boolean, whole = false): string | null {
  const n = parse(s);
  if (n === undefined) return needed && strict ? t('esetup.required') : null;
  if (n === null || n < min || n > max || (whole && !Number.isInteger(n))) return t('esetup.number', { min: num(min), max: num(max) });
  return null;
}

const pointer = (m: Medium, i: number) => `/media/${m}/tariffs/${i}`;

/** Every fault of the document, by its field: what is typed wrong, the bands of a day as they cover it; with `strict` also what is needed and empty. */
function faultsOf(doc: EDoc, strict: boolean): Fault[] {
  const out: Fault[] = [];
  const check = (at: string, f: string | null) => void (f && out.push({ at, text: f }));
  for (const m of MEDIA) {
    const med = doc.media[m];
    check(`/media/${m}/billing_day`, numberFault(med.billing_day, 1, 31, false, strict, true));
    med.tariffs.forEach((tr, i) => {
      const b = pointer(m, i);
      const p = tr.price;
      if (p.kind === 'fixed') check(`${b}/price/per_unit`, numberFault(p.per_unit, -PRICE, PRICE, true, strict));
      if (p.kind === 'share') check(`${b}/price/share`, numberFault(p.share, 0, 150, true, strict));
      if (p.kind === 'device') {
        if (strict && !p.device) check(`${b}/price/device`, t('esetup.pick_device'));
        check(`${b}/price/factor`, numberFault(p.factor, -1000, 1000, false, strict));
        check(`${b}/price/surcharge`, numberFault(p.surcharge, -PRICE, PRICE, false, strict));
        check(`${b}/price/vat`, numberFault(p.vat, 0, 100, false, strict));
        check(`${b}/price/fallback`, numberFault(p.fallback, -PRICE, PRICE, true, strict));
      }
      if (p.kind === 'time_of_use') {
        p.bands.forEach((band, j) => check(`${b}/price/bands/${j}/per_unit`, numberFault(band.per_unit, -PRICE, PRICE, true, strict)));
        const f = bandFault(p.bands);
        if (f && 'edge' in f) check(`${b}/price/bands/${f.band}/${f.edge}`, t(f.what === 'quarter' ? 'esetup.quarter' : 'esetup.same_edges'));
        else if (f) check(f.band === undefined ? `${b}/price/bands` : `${b}/price/bands/${f.band}`, t(f.what === 'gap' ? `esetup.gap_${f.day}` : `esetup.overlap_${f.day}`, { time: timeOfDay(f.at) }));
      }
      check(`${b}/standing_charge/amount`, numberFault(tr.charge, 0, 1_000_000, false, strict));
      if (m === 'electricity' && !tr.steps) {
        // A fee's other fields need its amount per kW.
        const needed = !!tr.minKw.trim() || !!tr.feePer;
        check(`${b}/capacity_fee/per_kw`, numberFault(tr.fee, 0, 1_000_000, needed, strict));
      }
      if (m === 'electricity') check(`${b}/capacity_fee/min_kw`, numberFault(tr.minKw, 0, 100, false, strict));
      if (m === 'gas') check(`${b}/calorific_value`, numberFault(tr.calorific, 0.001, 100, false, strict));
    });
  }
  return out;
}

function priceOf(p: EPrice): EnergyPrice {
  const n = (s: string) => parse(s) as number;
  if (p.kind === 'fixed') return { kind: 'fixed', per_unit: n(p.per_unit) };
  if (p.kind === 'time_of_use') return { kind: 'time_of_use', bands: p.bands.map((b) => ({ days: b.days, from: b.from, to: endOf(b.to), per_unit: n(b.per_unit) })), holidays_as_weekend: p.holidays };
  if (p.kind === 'device') return { kind: 'device', device: p.device, factor: parse(p.factor) ?? 1, surcharge: parse(p.surcharge) ?? 0, vat: parse(p.vat) ?? 0, fallback: n(p.fallback) };
  return { kind: 'share', share: Math.round(n(p.share) * 1e4) / 1e6 };
}

/** The document as `PUT /energy/tariffs` takes it: every medium with tariffs or a billing day, in the order shown. */
function bodyOf(doc: EDoc): EnergyTariffsSettings {
  const out: EnergyTariffsSettings = { currency: doc.currency, media: {} };
  for (const m of MEDIA) {
    const med = doc.media[m];
    const day = parse(med.billing_day);
    if (!med.tariffs.length && typeof day !== 'number') continue;
    out.media[m] = {
      ...(typeof day === 'number' ? { billing_day: day } : {}),
      tariffs: med.tariffs.map((tr) => {
        const charge = parse(tr.charge);
        const fee = parse(tr.fee);
        const minKw = parse(tr.minKw);
        const cal = parse(tr.calorific);
        // Exactly one of the amount per kW and the steps; the steps as they came.
        const amount = tr.steps ? { steps: tr.steps } : typeof fee === 'number' ? { per_kw: fee } : null;
        return {
          valid_from: tr.valid_from,
          price: priceOf(tr.price),
          ...(typeof charge === 'number' ? { standing_charge: { amount: charge, per: tr.per } } : {}),
          ...(m === 'electricity' && amount
            ? { capacity_fee: { ...amount, basis: tr.basis, ...(tr.feePer ? { per: tr.feePer } : {}), ...(typeof minKw === 'number' ? { min_kw: minKw } : {}) } }
            : {}),
          ...(m === 'gas' && typeof cal === 'number' ? { calorific_value: cal } : {}),
        };
      }),
    };
  }
  return out;
}

/** The tariff in force on a day: the last one from the start or from that day or before. */
const inForceOn = (tariffs: ETariff[], day: string) => tariffs.reduce((found, x, i) => (x.valid_from === null || x.valid_from <= day ? i : found), -1);

/** A tariff with nothing typed yet, a price for every unit. */
const blank = (valid_from: string | null): ETariff => ({ key: key(), valid_from, price: priceEdit(), charge: '', per: 'day', fee: '', basis: 'top3_hours_month', feePer: '', minKw: '', steps: null, calorific: '' });

/** A copy from a day, with keys of its own. */
const copyFrom = (x: ETariff, day: string): ETariff => ({ ...x, key: key(), valid_from: day, price: { ...x.price, bands: x.price.bands.map((b) => ({ ...b, key: key() })) } });

const sorted = (list: ETariff[]) => [...list].sort((a, b) => ((a.valid_from ?? '') < (b.valid_from ?? '') ? -1 : (a.valid_from ?? '') > (b.valid_from ?? '') ? 1 : 0));

// ------------------------------------------------------------ the views

/** What each field is given: the currency, the presets, the price devices, and the fault at a pointer. */
interface Ctx {
  currency: string;
  presets: EnergyTariffPreset[];
  /** The fault at a field: its own pointer, or with `deep` one inside it. */
  at: (ptr: string, deep?: boolean) => string | null;
  /** Whether a fault is inside a part of the document (a tariff, to open it). */
  within: (ptr: string) => boolean;
  /** Counts each Save that found or was answered with a fault, so that each opens the tariff it is in again. */
  tries: number;
}

/** A preset's period in words: its year, or its half ("first half of 2026"). */
function periodOf(s: string): string {
  const half = /^(\d{4})-H([12])$/.exec(s);
  return half ? t(`esetup.half_${half[2] as '1' | '2'}`, { year: half[1]! }) : s;
}

/** A device price's line about its currency: the rate it was converted at and its day, or why HomeSM does not use it (docs/modules/online.md, "Electricity prices"). */
export function Converted({ device, home }: { device: string; home: string }) {
  useTopics(device && `values:${device}`);
  const d = devices.value?.find((x) => x.id === device);
  if (!d) return null;
  const of = (v: string) => {
    const r = reading(d.id, 'now', 'electricity_price', v).value;
    return r && (r.quality === 'fresh' || r.quality === 'stale') && r.data !== null ? r.data : undefined;
  };
  // Nothing is said until the part's currency is read fresh: no currency is assumed.
  const said = reading(d.id, 'now', 'electricity_price', 'currency').value;
  if (!said || said.quality !== 'fresh' || typeof said.data !== 'string') return null;
  const currency = said.data;
  const rate = of('exchange_rate');
  const day = of('exchange_rate_day');
  let line: string | null = null;
  if (currency !== home) line = t('esetup.refused_currency', { device: d.name, currency, home });
  else if (currency !== 'EUR' && typeof rate === 'number')
    line = typeof day === 'string' ? t('esetup.rate_ecb', { rate: num(rate, 6), currency, day: calendarDay(day) }) : t('esetup.rate_typed', { rate: num(rate, 6), currency });
  else if (currency !== 'EUR') line = t('esetup.no_rate', { currency });
  return line ? <p class="small muted energy-converted">{line}</p> : null;
}

/** A country's VAT and usual surcharge, filled into a device price, with their day and source. */
function Preset({ ctx, onFill }: { ctx: Ctx; onFill: (p: EnergyTariffPreset) => void }) {
  const [zone, setZone] = useState('');
  const p = ctx.presets.find((x) => x.zone === zone);
  const region = (c: string) => {
    try {
      return new Intl.DisplayNames([textLocale()], { type: 'region' }).of(c) ?? c;
    } catch {
      return c;
    }
  };
  if (!ctx.presets.length) return null;
  const other = p && p.currency !== ctx.currency;
  // Why the surcharge was not filled in, where it was so: the person types theirs from their bill.
  const why = !p ? null : p.surcharge === null ? t('esetup.preset_no_surcharge') : other ? t('esetup.preset_currency', { currency: p.currency, home: ctx.currency }) : null;
  const link = (href: string, text: string) => (
    <a href={href} target="_blank" rel="noopener noreferrer">
      {text}
    </a>
  );
  return (
    <div class="stack-sm">
      <SelectField
        label={t('esetup.preset')}
        value={zone}
        placeholder={t('esetup.preset_pick')}
        onValue={(z) => {
          setZone(z);
          const x = ctx.presets.find((y) => y.zone === z);
          if (x) onFill(x);
        }}
        options={ctx.presets.map((x) => ({ value: x.zone, label: `${region(x.country)} (${x.zone})` }))}
      />
      {p && (
        <p class="small muted">
          {p.surcharge === null || other
            ? t('esetup.preset_vat', { vat: percent(p.vat, 1), country: region(p.country), day: calendarDay(p.as_of) })
            : t('esetup.preset_said', { vat: percent(p.vat, 1), surcharge: money(p.surcharge, p.currency, 4), country: region(p.country), day: calendarDay(p.as_of) })}
          {why && ` ${why}`} {t('esetup.preset_check')} {t('esetup.preset_sources')} {link(p.source, t('esetup.source_vat'))}
          {/* The surcharge's own sources, each with the period its average is for. */}
          {!why &&
            p.components.map((c) => (
              <Fragment key={c.name}>
                {', '}
                {link(c.source, t(c.name === 'network' ? 'esetup.source_network' : 'esetup.source_taxes', { period: periodOf(c.period) }))}
              </Fragment>
            ))}
        </p>
      )}
    </div>
  );
}

/** A time-of-use price's bands. */
function Bands({ p, base, unit, ctx, set }: { p: EPrice; base: string; unit: string; ctx: Ctx; set: (x: Partial<EPrice>) => void }) {
  const bp = `${base}/price/bands`;
  const setBand = (j: number, x: Partial<EBand>) => set({ bands: p.bands.map((b, i) => (i === j ? { ...b, ...x } : b)) });
  const add = () => set({ bands: [...p.bands, { key: key(), days: 'every_day', from: p.bands.at(-1)?.to ?? '00:00', to: '00:00', per_unit: '' }] });
  return (
    <fieldset class="stack-sm">
      <legend>{t('esetup.bands')}</legend>
      {p.bands.map((b, j) => {
        const across = b.to !== '00:00' && b.to < b.from;
        return (
          <fieldset class="energy-band stack-sm" key={b.key}>
            {/* The band's number names its fields for a screen reader: "Band 2, From". */}
            <legend>{t('esetup.band_n', { n: j + 1 })}</legend>
            <div class="form-row">
              <SelectField label={t('esetup.band_days')} value={b.days} onValue={(v) => setBand(j, { days: v as BandDays })} options={DAYS.map((d) => ({ value: d, label: t(`esetup.days_${d}`) }))} />
              <TextField type="time" step={900} label={t('esetup.band_from')} value={b.from} onValue={(from) => setBand(j, { from })} error={ctx.at(`${bp}/${j}/from`, true)} />
              <TextField
                type="time"
                step={900}
                label={t('esetup.band_to')}
                value={b.to}
                onValue={(to) => setBand(j, { to })}
                hint={b.to === '00:00' ? t('esetup.to_midnight') : across ? t('esetup.next_day') : undefined}
                error={ctx.at(`${bp}/${j}/to`, true)}
              />
              <TextField label={t('esetup.per_unit', { unit })} inputMode="decimal" value={b.per_unit} onValue={(per_unit) => setBand(j, { per_unit })} suffix={`${ctx.currency}/${unit}`} error={ctx.at(`${bp}/${j}/per_unit`, true)} />
            </div>
            {ctx.at(`${bp}/${j}`) && (
              <p class="field-error" role="alert">
                {ctx.at(`${bp}/${j}`)}
              </p>
            )}
            {p.bands.length > 1 && (
              <div>
                <Button size="sm" variant="quiet" icon="trash" onClick={() => set({ bands: p.bands.filter((_, i) => i !== j) })}>
                  {t('esetup.remove_band')}
                </Button>
              </div>
            )}
          </fieldset>
        );
      })}
      {ctx.at(bp) && (
        <p class="field-error" role="alert">
          {ctx.at(bp)}
        </p>
      )}
      <div>
        <Button size="sm" icon="plus" disabled={p.bands.length >= 24} onClick={add}>
          {t('esetup.add_band')}
        </Button>
      </div>
      <SwitchRow label={t('esetup.holidays')} hint={t('esetup.holidays_hint')} checked={p.holidays} onChange={(holidays) => set({ holidays })} />
    </fieldset>
  );
}

/** One tariff of a medium: when it holds, its price by kind, and its charges. */
function TariffEditor({ m, i, tr, state, ctx, set, remove }: { m: Medium; i: number; tr: ETariff; state: 'ended' | 'now' | 'next'; ctx: Ctx; set: (x: Partial<ETariff>) => void; remove: () => void }) {
  const base = pointer(m, i);
  const unit = UNIT[m];
  const p = tr.price;
  const setPrice = (x: Partial<EPrice>) => set({ price: { ...p, ...x } });
  const kinds = KINDS[m].includes(p.kind) ? KINDS[m] : [...KINDS[m], p.kind];
  const priceDevices = (devices.value ?? []).filter((d) => d.parts.some((x) => x.id === 'now' && has(x, 'electricity_price')));
  const kind = (k: Kind) => {
    // A new kind starts from what the price was: one band over the whole day, the device's fallback at the fixed price.
    const x: Partial<EPrice> = { kind: k };
    if (k === 'time_of_use' && !p.bands.length) x.bands = [{ key: key(), days: 'every_day', from: '00:00', to: '00:00', per_unit: p.per_unit }];
    if (k === 'device' && !p.device) Object.assign(x, { device: priceDevices[0]?.id ?? '', fallback: p.fallback || p.per_unit });
    setPrice(x);
  };
  const perUnit = `${ctx.currency}/${unit}`;
  const head = tr.valid_from === null ? t('esetup.from_start') : t('esetup.from_day', { day: calendarDay(tr.valid_from) });
  // Open when first shown unless ended; from then on the person opens and closes it. The prop never changes, so
  // nothing here closes it: a fault landing inside it, and each Save that finds one there, opens it once.
  const box = useRef<HTMLDetailsElement>(null);
  const [opened] = useState(state !== 'ended');
  const inside = ctx.within(base);
  useEffect(() => {
    if (inside && box.current) box.current.open = true;
  }, [inside, ctx.tries]);
  return (
    <details ref={box} class="energy-tariff" open={opened}>
      <summary class="cluster">
        <span class="energy-tariff-head">{head}</span>
        {state === 'now' && <Pill tone="ok">{t('esetup.in_force')}</Pill>}
        {state === 'next' && <Pill tone="info">{t('esetup.coming')}</Pill>}
        {state === 'ended' && <Pill>{t('esetup.ended')}</Pill>}
      </summary>
      <div class="stack-sm energy-tariff-body">
        {ctx.at(`${base}/valid_from`, true) && (
          <p class="field-error" role="alert">
            {ctx.at(`${base}/valid_from`, true)}
          </p>
        )}
        <SelectField label={t('esetup.kind')} value={p.kind} onValue={(k) => kind(k as Kind)} options={kinds.map((k) => ({ value: k, label: t(`esetup.kind_${k}`) }))} error={ctx.at(`${base}/price`) ?? ctx.at(`${base}/price/kind`)} />
        {p.kind === 'fixed' && <TextField label={t('esetup.per_unit', { unit })} inputMode="decimal" value={p.per_unit} onValue={(per_unit) => setPrice({ per_unit })} suffix={perUnit} error={ctx.at(`${base}/price/per_unit`, true)} />}
        {p.kind === 'share' && <TextField label={t('esetup.share')} hint={t('esetup.share_hint')} inputMode="decimal" value={p.share} onValue={(share) => setPrice({ share })} suffix="%" error={ctx.at(`${base}/price/share`, true)} />}
        {p.kind === 'time_of_use' && <Bands p={p} base={base} unit={unit} ctx={ctx} set={setPrice} />}
        {p.kind === 'device' && (
          <div class="stack-sm">
            {priceDevices.length ? (
              <SelectField
                label={t('esetup.device')}
                value={p.device}
                placeholder={t('esetup.choose')}
                onValue={(device) => setPrice({ device })}
                options={[...priceDevices.map((d) => ({ value: d.id, label: d.name })), ...(p.device && !priceDevices.some((d) => d.id === p.device) ? [{ value: p.device, label: p.device }] : [])]}
                error={ctx.at(`${base}/price/device`, true)}
              />
            ) : (
              <p class={ctx.at(`${base}/price/device`, true) ? 'field-error' : 'small muted'}>{t('esetup.no_device')}</p>
            )}
            {p.device && <Converted device={p.device} home={ctx.currency} />}
            {/* A preset's surcharge, or none where it publishes none (or in another currency): never another country's
                figure. It empties only a figure another preset filled in, never one the person typed or saved. */}
            <Preset
              ctx={ctx}
              onFill={(x) =>
                setPrice({
                  factor: '1',
                  vat: String(x.vat),
                  ...(x.surcharge !== null && x.currency === ctx.currency ? { surcharge: String(x.surcharge), presetSurcharge: true } : p.presetSurcharge ? { surcharge: '', presetSurcharge: false } : {}),
                })
              }
            />
            <p class="small muted">{t('esetup.formula')}</p>
            <div class="form-row">
              <TextField label={t('esetup.factor')} hint={t('esetup.factor_hint')} inputMode="decimal" placeholder="1" value={p.factor} onValue={(factor) => setPrice({ factor })} error={ctx.at(`${base}/price/factor`, true)} />
              <TextField
                label={t('esetup.surcharge', { unit })}
                hint={p.surcharge.trim() ? t('esetup.surcharge_hint') : `${t('esetup.surcharge_hint')} ${t('esetup.zero_when_empty')}`}
                inputMode="decimal"
                placeholder="0"
                value={p.surcharge}
                onValue={(surcharge) => setPrice({ surcharge, presetSurcharge: false })}
                suffix={perUnit}
                error={ctx.at(`${base}/price/surcharge`, true)}
              />
              <TextField label={t('esetup.vat')} inputMode="decimal" placeholder="0" value={p.vat} onValue={(vat) => setPrice({ vat })} suffix="%" error={ctx.at(`${base}/price/vat`, true)} />
            </div>
            <TextField label={t('esetup.fallback', { unit })} hint={t('esetup.fallback_hint')} inputMode="decimal" value={p.fallback} onValue={(fallback) => setPrice({ fallback })} suffix={perUnit} error={ctx.at(`${base}/price/fallback`, true)} />
          </div>
        )}
        {(m !== 'electricity_export' || tr.charge) && (
          <div class="form-row">
            <TextField label={t('esetup.standing')} hint={t('esetup.standing_hint')} inputMode="decimal" value={tr.charge} onValue={(charge) => set({ charge })} suffix={ctx.currency} error={ctx.at(`${base}/standing_charge`, true)} />
            <SelectField label={t('esetup.per')} value={tr.per} onValue={(v) => set({ per: v as ETariff['per'] })} options={PER.map((x) => ({ value: x, label: t(`esetup.per_${x}`) }))} />
          </div>
        )}
        {m === 'electricity' && <CapacityFee tr={tr} base={base} ctx={ctx} set={set} />}
        {m === 'gas' && <TextField label={t('esetup.calorific')} hint={t('esetup.calorific_hint')} inputMode="decimal" value={tr.calorific} onValue={(calorific) => set({ calorific })} suffix="kWh/m³" error={ctx.at(`${base}/calorific_value`, true)} />}
        <div>
          <Button size="sm" variant="quiet" icon="trash" onClick={remove}>
            {t('esetup.remove_tariff')}
          </Button>
        </div>
      </div>
    </details>
  );
}

/** The capacity fee: its amount per kW (or a stepped fee's steps, shown as they are and kept), what it is of, what it is per and the least kW billed. */
function CapacityFee({ tr, base, ctx, set }: { tr: ETariff; base: string; ctx: Ctx; set: (x: Partial<ETariff>) => void }) {
  const at = `${base}/capacity_fee`;
  const kw = (n: number) => `${num(n)} kW`;
  const steps = tr.steps?.map((s, i, all) => {
    const amount = money(s.amount, ctx.currency);
    if (s.up_to_kw !== null) return t('esetup.step_up_to', { kw: kw(s.up_to_kw), amount });
    const below = all[i - 1]?.up_to_kw;
    return typeof below === 'number' ? t('esetup.step_above', { kw: kw(below), amount }) : amount;
  });
  return (
    <div class="stack-sm">
      {steps ? (
        <p class={ctx.at(`${at}/steps`, true) ? 'field-error' : 'small muted'}>
          {t('esetup.capacity_steps', { steps: steps.join('; ') })} {ctx.at(`${at}/steps`, true)}
        </p>
      ) : (
        <TextField label={t('esetup.capacity')} inputMode="decimal" value={tr.fee} onValue={(fee) => set({ fee })} suffix={`${ctx.currency}/kW`} error={ctx.at(`${at}/per_kw`, true) ?? ctx.at(at)} />
      )}
      <div class="form-row">
        <SelectField label={t('esetup.capacity_basis')} value={tr.basis} onValue={(v) => set({ basis: v as ETariff['basis'] })} options={BASES.map((x) => ({ value: x, label: t(`esetup.basis_${x}`) }))} error={ctx.at(`${at}/basis`)} />
        <SelectField
          label={t('esetup.capacity_per')}
          value={tr.feePer || 'month'}
          onValue={(v) => set({ feePer: v as ETariff['feePer'] })}
          options={(['month', 'year'] as const).map((x) => ({ value: x, label: t(`esetup.per_${x}`) }))}
          error={ctx.at(`${at}/per`)}
        />
        <TextField label={t('esetup.capacity_min')} hint={t('esetup.capacity_min_hint')} inputMode="decimal" value={tr.minKw} onValue={(minKw) => set({ minKw })} suffix="kW" error={ctx.at(`${at}/min_kw`)} />
      </div>
    </div>
  );
}

/** A medium: its tariffs by the day they hold from, "Change from …", and its billing day. */
function MediumEditor({ m, med, today, ctx, set }: { m: Medium; med: EMedium; today: string; ctx: Ctx; set: (x: EMedium) => void }) {
  const [day, setDay] = useState<string | null>(null);
  const [dayError, setDayError] = useState<string | null>(null);
  const now = inForceOn(med.tariffs, today);
  const setTariff = (i: number, x: Partial<ETariff>) => set({ ...med, tariffs: med.tariffs.map((tr, j) => (j === i ? { ...tr, ...x } : tr)) });
  const first = () => set({ ...med, tariffs: [blank(null)] });
  const addFrom = () => {
    if (!day || !/^\d{4}-\d{2}-\d{2}$/.test(day)) return setDayError(t('esetup.day_needed'));
    if (med.tariffs.some((x) => x.valid_from === day)) return setDayError(t('esetup.day_taken'));
    const from = inForceOn(med.tariffs, day);
    const copy = from >= 0 ? copyFrom(med.tariffs[from]!, day) : blank(day);
    set({ ...med, tariffs: sorted([...med.tariffs, copy]) });
    setDay(null);
    setDayError(null);
  };
  return (
    <section class="stack-sm energy-medium" aria-labelledby={`esetup-${m}`}>
      <h3 class="control-title" id={`esetup-${m}`}>
        {t(`esetup.medium_${m}`)}
      </h3>
      {!med.tariffs.length ? (
        <p class="small muted">
          {t(m === 'electricity_export' ? 'esetup.no_credit' : 'esetup.no_tariff')}{' '}
          <Button size="sm" icon="plus" onClick={first}>
            {t('esetup.add_tariff')}
          </Button>
        </p>
      ) : (
        med.tariffs.map((tr, i) => (
          <TariffEditor
            key={tr.key}
            m={m}
            i={i}
            tr={tr}
            state={i === now ? 'now' : i > now ? 'next' : 'ended'}
            ctx={ctx}
            set={(x) => setTariff(i, x)}
            remove={() => set({ ...med, tariffs: med.tariffs.filter((_, j) => j !== i) })}
          />
        ))
      )}
      {med.tariffs.length > 0 &&
        (day === null ? (
          <div>
            <Button size="sm" icon="plus" disabled={med.tariffs.length >= 50} onClick={() => setDay(today)}>
              {t('esetup.change_from')}
            </Button>
          </div>
        ) : (
          <div class="form-row energy-change">
            <TextField type="date" label={t('esetup.change_day')} hint={t('esetup.change_hint')} value={day} onValue={(v) => (setDay(v), setDayError(null))} error={dayError} />
            <span class="cluster">
              <Button size="sm" variant="primary" onClick={addFrom}>
                {t('common.add')}
              </Button>
              <Button size="sm" variant="quiet" onClick={() => (setDay(null), setDayError(null))}>
                {t('common.cancel')}
              </Button>
            </span>
          </div>
        ))}
      {m !== 'electricity_export' || med.billing_day ? (
        <TextField label={t('esetup.billing_day')} hint={t('esetup.billing_day_hint')} inputMode="numeric" placeholder="1" value={med.billing_day} onValue={(billing_day) => set({ ...med, billing_day })} error={ctx.at(`/media/${m}/billing_day`, true)} />
      ) : null}
    </section>
  );
}

/** The prices of every medium the home has, in one document saved at once. */
export function TariffsCard({ roles }: { roles: EnergyRoles | null }) {
  useTopics('devices');
  const [saved, setSaved] = useState<EnergyTariffs | null>(null);
  const [doc, setDoc] = useState<EDoc | null>(null);
  const [presets, setPresets] = useState<EnergyTariffPreset[]>([]);
  const [failed, setFailed] = useState<string | null>(null);
  /** What the core refused, or what Save found before sending; cleared by the next change. */
  const [shown, setShown] = useState<Fault[]>([]);
  const [note, setNote] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  /** Each Save that found or was answered with a fault: the tariff it is in opens again, closed by hand or not. */
  const [tries, setTries] = useState(0);
  const [bill, setBill] = useState(false);
  const take = (x: EnergyTariffs) => {
    setSaved(x);
    setDoc(editOf(x));
    setShown([]);
    setNote(null);
  };
  const load = () => {
    setFailed(null);
    energySetup.tariffs().then(take, (e) => setFailed(errorText(e)));
  };
  useEffect(() => {
    load();
    energySetup.presets().then(setPresets, () => setPresets([]));
  }, []);
  if (!doc || !saved)
    return (
      <Card title={t('esetup.tariffs')}>
        {failed ? (
          <p class="field-error" role="alert">
            {failed} <Button size="sm" variant="quiet" onClick={load}>{t('common.try_again')}</Button>
          </p>
        ) : (
          <Spinner />
        )}
      </Card>
    );
  const change = (next: EDoc) => {
    setDoc(next);
    setShown([]);
    setNote(null);
  };
  const live = faultsOf(doc, false);
  const ctx: Ctx = {
    currency: doc.currency,
    presets,
    at: (ptr, deep) => [...live, ...shown].find((f) => f.at === ptr || (deep && f.at.startsWith(`${ptr}/`)))?.text ?? null,
    within: (ptr) => [...live, ...shown].some((f) => f.at.startsWith(`${ptr}/`)),
    tries,
  };
  /** "Not saved: …", naming the tariff a fault is in ("Electricity, the price from the start"). */
  const notSaved = (why: string, ptr?: string) => {
    const m = ptr ? /^\/media\/([a-z_]+)\/tariffs\/(\d+)(\/|$)/.exec(ptr) : null;
    const medium = m?.[1] as Medium | undefined;
    const tr = medium && MEDIA.includes(medium) ? doc.media[medium].tariffs[Number(m![2])] : undefined;
    if (!medium || !tr) return t('esetup.not_saved', { why });
    const tariff = tr.valid_from === null ? t('esetup.tariff_start') : t('esetup.tariff_from', { day: calendarDay(tr.valid_from) });
    return t('esetup.not_saved_at', { why, place: t('esetup.place', { medium: t(`esetup.medium_${medium}`), tariff }) });
  };
  // Electricity and its export always; gas, water and heat where the home has a part of that role, or prices for it.
  const roleSet = new Set((roles?.parts ?? []).map((p) => p.role));
  const media = MEDIA.filter((m) => m === 'electricity' || m === 'electricity_export' || roleSet.has(m) || doc.media[m].tariffs.length > 0 || !!doc.media[m].billing_day);
  const today = isoDay(Date.now(), formatPrefs.value.timeZone);
  const second = !!system.value?.home && system.value.home !== FIRST_HOME;
  const save = async () => {
    const all = faultsOf(doc, true);
    if (all.length) {
      setShown(all);
      setNote(notSaved(all[0]!.text, all[0]!.at));
      setTries((n) => n + 1);
      return;
    }
    setBusy(true);
    setShown([]);
    setNote(null);
    try {
      take(await energySetup.setTariffs(bodyOf(doc)));
      toast({ tone: 'ok', text: t('common.saved') });
      void readSystem();
    } catch (e) {
      const text = refusal(e);
      const field = e instanceof ApiError ? e.field : undefined;
      setShown(field ? [{ at: field, text }] : []);
      setNote(notSaved(text, field));
      setTries((n) => n + 1);
    } finally {
      setBusy(false);
    }
  };
  const useDefault = async () => {
    if (!(await confirm({ title: t('esetup.use_default_title'), text: t('esetup.use_default_text'), yes: t('esetup.use_default') }))) return;
    try {
      take(await energySetup.useDefault());
      void readSystem();
    } catch (e) {
      toast({ tone: 'danger', text: errorText(e) });
    }
  };
  return (
    <Card title={t('esetup.tariffs')}>
      <div class="stack">
        {second && (
          <p class="small muted">
            {t(saved.own ? 'esetup.own' : 'esetup.default')}{' '}
            {saved.own && (
              <Button size="sm" variant="quiet" onClick={() => void useDefault()}>
                {t('esetup.use_default')}
              </Button>
            )}
          </p>
        )}
        <SelectField label={t('settings.currency')} hint={t('esetup.currency_hint')} value={doc.currency} onValue={(currency) => change({ ...doc, currency })} options={currencies().map((c) => ({ value: c, label: c }))} error={ctx.at('/currency')} />
        {media.map((m) => (
          <MediumEditor key={m} m={m} med={doc.media[m]} today={today} ctx={ctx} set={(med) => change({ ...doc, media: { ...doc.media, [m]: med } })} />
        ))}
        {note && (
          <p class="field-error" role="alert">
            {note}
          </p>
        )}
        <div class="form-actions">
          <Button variant="primary" busy={busy} onClick={() => void save()}>
            {t('common.save')}
          </Button>
        </div>
        <div>
          <Button size="sm" variant="quiet" icon="price" onClick={() => setBill(true)}>
            {t('ebill.open')}
          </Button>
        </div>
        {bill && <BillSheet {...lastMonth(today)} currency={saved.currency ?? doc.currency} onClose={() => setBill(false)} />}
      </div>
    </Card>
  );
}

/** Last month's first and last day, a bill's usual days: from 2026-12-04, 2026-11-01 to 2026-11-30. */
function lastMonth(today: string): { from: string; to: string } {
  const first = new Date(`${today.slice(0, 7)}-01T12:00:00Z`);
  first.setUTCDate(0);
  const to = first.toISOString().slice(0, 10);
  return { from: `${to.slice(0, 7)}-01`, to };
}
