// "Check against a bill" (docs/development/ui.md, "Energy"), a chunk of its
// own with its texts, loaded when the sheet is first opened from "What it
// cost" or Settings › Energy's prices. For whoever sees the home's whole
// figures: the bills kept (`GET /energy/bills`), newest last day first, each
// with its days and how far it is from what HomeSM counted, its check in
// words when chosen; for whoever may configure the home, once the list has
// answered, an electricity bill (the one medium the core checks) typed as the
// supplier printed it (its first and last day, its amount, and
// when it gives them its energy, its standing charges and a note), "Check"
// (`POST /energy/bills`), and each bill removable after a question
// (`DELETE /energy/bills/{id}`). The check is the core's: the sheet says it
// ("HomeSM counted €84.20 for 1–30 Nov; your bill says €86.00: €1.80 more
// (2.1%)."), the energy and the standing charges beside it when the bill
// gives them, and each reason the core gives in a sentence. It adds nothing
// up but the one sign of the difference it reads.
import { useEffect, useState } from 'preact/hooks';
import { ApiError, request } from '../../api/client';
import type { components } from '../../api/schema';
import { Dialog, confirm } from '../../kit/dialog';
import { Button, TextField } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { may, system } from '../../state/system';
import { toast } from '../../state/toasts';
import { dateLocale, formatLocale, formatPrefs, money, num, percent, quantity } from '../../text/format';
import { t } from '../../text/t';
import { isoDay } from '../../pages/energyParts';
import { flagLines } from '../flags';
import './bills.css';

type S = components['schemas'];
export type EnergyBill = S['EnergyBill'];
export type EnergyBillInput = S['EnergyBillInput'];
export type BillMedium = EnergyBillInput['medium'];

/** What the sheet is opened with: its first guess of the bill's days, the home's currency where known. */
export interface BillSheetProps {
  from: string;
  to: string;
  currency?: string;
  onClose: () => void;
}

/**
 * A number as typed: none when empty, null when it is no number. With both a comma and a point, the later is the
 * decimal mark and the other groups; with one of them alone, it is read as the person's locale writes numbers: its
 * grouping mark where it stands between groups of three ("1,234" is 1234 in English, 1.234 in German), else a decimal
 * mark.
 */
export function typedNumber(s: string, locale = formatLocale()): number | undefined | null {
  const v = s.trim().replace(/[\s\u00a0\u202f'\u2019]/g, '');
  if (!v) return undefined;
  const comma = v.lastIndexOf(',');
  const point = v.lastIndexOf('.');
  let plain: string;
  if (comma >= 0 && point >= 0) plain = comma > point ? v.replace(/\./g, '').replace(',', '.') : v.replace(/,/g, '');
  else if (comma < 0 && point < 0) plain = v;
  else {
    const mark = comma >= 0 ? ',' : '.';
    const parts = new Intl.NumberFormat(locale).formatToParts(12345.6);
    const group = parts.find((x) => x.type === 'group')?.value;
    const decimal = parts.find((x) => x.type === 'decimal')?.value ?? '.';
    const grouped = (mark === ',' ? /^-?\d{1,3}(,\d{3})+$/ : /^-?\d{1,3}(\.\d{3})+$/).test(v);
    const pieces = v.split(mark);
    plain = mark === group && mark !== decimal && grouped ? pieces.join('') : pieces.length === 2 ? pieces.join('.') : '';
  }
  const n = /^-?\d*\.?\d+$/.test(plain) ? Number(plain) : NaN;
  return Number.isFinite(n) ? n : null;
}

/** A bill's days as the region writes a range of dates, in the calendar: "1–30 Nov", "28 Nov 2025 – 3 Jan 2026" where either is not in this year. */
export function billDays(from: string, to: string, now = Date.now()): string {
  const at = (d: string) => Date.UTC(Number(d.slice(0, 4)), Number(d.slice(5, 7)) - 1, Number(d.slice(8, 10)), 12);
  const year = isoDay(now, formatPrefs.value.timeZone).slice(0, 4);
  const o: Intl.DateTimeFormatOptions = { day: 'numeric', month: 'short', timeZone: 'UTC', ...(from.slice(0, 4) !== year || to.slice(0, 4) !== year ? { year: 'numeric' } : {}) };
  return new Intl.DateTimeFormat(dateLocale(), o).formatRange(at(from), at(to));
}

/** Money in the check's currency, else the home's; a plain figure with neither. */
const cashOf = (currency: string | undefined) => (v: number) => (currency ? money(v, currency) : num(v, 2));
/** Energy as the totals write it: from 1,000 Wh in kWh. */
const energy = (wh: number) => quantity(wh, 'watt_hour', 1);

/**
 * A difference in words, the bill's figure less HomeSM's: "€1.80 more (2.1%)", "€1.80 less", "as counted" where the two figures
 * read the same as shown (`same`); the share only when given and the bill's figure is not zero.
 */
function diffWords(d: number, say: (v: number) => string, same: boolean, share?: number, whole?: number): string {
  if (same || say(Math.abs(d)) === say(0)) return t('ebill.diff_same');
  const vars = { diff: say(Math.abs(d)), share: share === undefined || !whole ? undefined : percent(Math.abs(share), 1) };
  if (vars.share === undefined) return t(d > 0 ? 'ebill.diff_more' : 'ebill.diff_less', vars);
  return t(d > 0 ? 'ebill.diff_more_share' : 'ebill.diff_less_share', vars);
}

/** A bill's check in words: what HomeSM counted against what the bill says, its energy and standing charges beside it, and the reasons the core gives. */
export function checkWords(b: EnergyBill, home?: string): { said: string; energy?: string; fixed?: string; why: string[] } {
  const c = b.check;
  const cash = cashOf(c.currency ?? home);
  const days = billDays(b.from, b.to);
  const d = c.difference;
  const said =
    c.cost === undefined || d.cost === undefined
      ? t('ebill.no_cost', { days, amount: cash(b.amount) })
      : cash(b.amount) === cash(c.cost) || cash(Math.abs(d.cost)) === cash(0)
        ? t('ebill.counted_same', { days, counted: cash(c.cost) })
        : t('ebill.counted', { days, counted: cash(c.cost), amount: cash(b.amount), diff: diffWords(d.cost, cash, false, d.share, b.amount) });
  const kwh = (v: number) => energy(v * 1000);
  // The energy and the standing charges: as counted where both read the same as shown or the difference as nothing, else with it.
  const beside = (bill: number | undefined, diff: number | undefined, counted: string, say: (v: number) => string, same: 'ebill.energy_same' | 'ebill.fixed_same', line: 'ebill.energy_line' | 'ebill.fixed_line') =>
    bill === undefined || diff === undefined
      ? undefined
      : say(bill) === counted || say(Math.abs(diff)) === say(0)
        ? t(same, { bill: say(bill) })
        : t(line, { bill: say(bill), counted, diff: diffWords(diff, say, false) });
  const energyLine = beside(b.energy_kwh, d.energy_kwh, energy(c.wh), kwh, 'ebill.energy_same', 'ebill.energy_line');
  const fixedLine = beside(b.fixed, d.fixed, cash(c.fixed_cost ?? 0), cash, 'ebill.fixed_same', 'ebill.fixed_line');
  const why = [
    ...(c.fixed_price_hours ? [t('ebill.fixed_price_hours', { count: c.fixed_price_hours })] : []),
    ...flagLines(c.flags),
    ...(c.estimated_wh ? [t('ebill.estimated', { energy: energy(c.estimated_wh) })] : []),
    ...(c.days_without_data ? [t('ebill.days_without_data', { count: c.days_without_data })] : []),
    ...(c.days_without_tariff ? [t('ebill.days_without_tariff', { count: c.days_without_tariff })] : []),
  ];
  return { said, energy: energyLine, fixed: fixedLine, why };
}

/** A bill's check, as `checkWords` says it. */
function Check({ bill, home }: { bill: EnergyBill; home?: string }) {
  const w = checkWords(bill, home);
  return (
    <div class="stack-sm ebill-check">
      <p>{w.said}</p>
      {w.energy && <p>{w.energy}</p>}
      {w.fixed && <p>{w.fixed}</p>}
      {w.why.length > 0 && (
        <div class="stack-sm">
          <p class="small muted">{t('ebill.why')}</p>
          <ul class="small ebill-why">
            {w.why.map((line) => (
              <li key={line}>{line}</li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}

type Field = 'from' | 'to' | 'amount' | 'energy_kwh' | 'fixed' | 'note';
const FIELDS: Field[] = ['from', 'to', 'amount', 'energy_kwh', 'fixed', 'note'];
/** The newest last day first, as `GET /energy/bills` lists them. */
const byLastDay = (a: EnergyBill, b: EnergyBill) => b.to.localeCompare(a.to) || b.added.localeCompare(a.added);

export function BillSheet({ from: from0, to: to0, currency, onClose }: BillSheetProps) {
  const configure = may('configure');
  const home = currency ?? system.value?.energy?.currency;
  const today = isoDay(Date.now(), formatPrefs.value.timeZone);
  const [bills, setBills] = useState<EnergyBill[] | null>(null);
  const [listFault, setListFault] = useState<{ text: string; whole: boolean } | null>(null);
  const [form, setForm] = useState({ from: from0, to: to0, amount: '', energy_kwh: '', fixed: '', note: '' });
  const [faults, setFaults] = useState<Partial<Record<Field, string>>>({});
  const [fault, setFault] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  /** The bill whose check is said: the one just checked, or one chosen in the list. */
  const [shown, setShown] = useState<EnergyBill | null>(null);

  const load = () => {
    setListFault(null);
    request<EnergyBill[]>('GET', '/energy/bills').then(
      (list) => setBills([...list].sort(byLastDay)),
      (e) => setListFault({ text: e instanceof ApiError && e.status === 403 ? t('ebill.not_whole') : errorText(e), whole: !(e instanceof ApiError && e.status === 403) }),
    );
  };
  useEffect(load, []);

  const set = (k: keyof typeof form) => (v: string) => {
    setForm((f) => ({ ...f, [k]: v }));
    setFaults((f) => ({ ...f, [k]: undefined }));
    setFault(null);
  };
  const example = num(86.5, 2, 2);

  const check = async () => {
    const found: Partial<Record<Field, string>> = {};
    const amount = typedNumber(form.amount);
    const kwh = typedNumber(form.energy_kwh);
    const fixed = typedNumber(form.fixed);
    if (!form.from) found.from = t('ebill.need_day');
    if (!form.to) found.to = t('ebill.need_day');
    else if (form.from && form.to < form.from) found.to = t('ebill.bad_days');
    if (amount === undefined) found.amount = t('ebill.need_amount');
    else if (amount === null || Math.abs(amount) > 1e7) found.amount = t('ebill.bad_number', { example });
    if (kwh === null || (kwh !== undefined && (kwh < 0 || kwh > 1e7))) found.energy_kwh = t('ebill.bad_number', { example });
    if (fixed === null || (fixed !== undefined && (fixed < 0 || fixed > 1e7))) found.fixed = t('ebill.bad_number', { example });
    setFaults(found);
    setFault(null);
    if (Object.keys(found).length) return;
    // Electricity only: the one medium the core checks.
    const body: EnergyBillInput = {
      medium: 'electricity',
      from: form.from,
      to: form.to,
      amount: amount!,
      ...(kwh === undefined ? {} : { energy_kwh: kwh! }),
      ...(fixed === undefined ? {} : { fixed: fixed! }),
      ...(form.note.trim() ? { note: form.note.trim() } : {}),
    };
    setBusy(true);
    try {
      const bill = await request<EnergyBill>('POST', '/energy/bills', body);
      setShown(bill);
      setBills((list) => [...(list ?? []).filter((x) => x.id !== bill.id), bill].sort(byLastDay));
    } catch (e) {
      const at = e instanceof ApiError && e.code === 'invalid' ? (e.field?.replace(/^\//, '') as Field | undefined) : undefined;
      // A medium refused is said in the sheet's own words, never the core's.
      if (at === ('medium' as string)) setFault(t('ebill.electricity_only'));
      else if (at && FIELDS.includes(at)) setFaults({ [at]: t('ebill.refused', { why: e instanceof ApiError ? (e.detail ?? e.code) : '' }) });
      else setFault(e instanceof ApiError && e.status === 409 ? t('ebill.too_many') : t('ebill.not_checked', { why: errorText(e) }));
    } finally {
      setBusy(false);
    }
  };

  const remove = async (b: EnergyBill) => {
    const days = billDays(b.from, b.to);
    if (!(await confirm({ title: t('ebill.remove_q', { days }), text: t('ebill.remove_text'), yes: t('common.remove'), danger: true }))) return;
    try {
      await request<void>('DELETE', `/energy/bills/${encodeURIComponent(b.id)}`);
    } catch (e) {
      if (!(e instanceof ApiError && e.status === 404)) {
        toast({ tone: 'warn', text: errorText(e) });
        return;
      }
    }
    setBills((list) => (list ?? []).filter((x) => x.id !== b.id));
    if (shown?.id === b.id) setShown(null);
  };

  const several = new Set((bills ?? []).map((b) => b.medium)).size > 1;
  const mediumName = (m: BillMedium) => t(`esetup.medium_${m}`);
  /** Typing a bill: for configure, once the list has answered (no form before a 403), unless it said the person does not see the whole figures. */
  const typing = configure && (bills !== null || (!!listFault && listFault.whole));
  return (
    <Dialog
      open
      title={t('ebill.title')}
      description={t(typing ? 'ebill.intro' : 'ebill.intro_seen')}
      onClose={onClose}
      onSubmit={typing ? () => void check() : undefined}
      footer={
        typing && (
          <Button type="submit" variant="primary" busy={busy}>
            {t('ebill.check')}
          </Button>
        )
      }
    >
      {typing && (
        <div class="stack-sm">
          <p class="small muted">{t('ebill.electricity_only')}</p>
          <div class="form-row">
            <TextField type="date" label={t('ebill.from')} value={form.from} onValue={set('from')} max={today} error={faults.from} />
            <TextField type="date" label={t('ebill.to')} value={form.to} onValue={set('to')} max={today} error={faults.to} />
          </div>
          <TextField label={t('ebill.amount')} hint={t('ebill.amount_hint')} inputMode="decimal" value={form.amount} onValue={set('amount')} suffix={home} error={faults.amount} />
          <div class="form-row">
            <TextField label={t('ebill.energy')} inputMode="decimal" value={form.energy_kwh} onValue={set('energy_kwh')} suffix="kWh" error={faults.energy_kwh} />
            <TextField label={t('ebill.fixed')} inputMode="decimal" value={form.fixed} onValue={set('fixed')} suffix={home} error={faults.fixed} />
          </div>
          <TextField label={t('ebill.note')} value={form.note} onValue={set('note')} maxLength={200} error={faults.note} />
          {fault && (
            <p class="field-error" role="alert">
              {fault}
            </p>
          )}
        </div>
      )}
      <div role="status">{shown && <Check bill={shown} home={home} />}</div>
      <div class="stack-sm">
        <h3 class="ebill-head">{t('ebill.kept')}</h3>
        {listFault ? (
          <p class="small" role="alert">
            {listFault.text}{' '}
            {listFault.whole && (
              <Button size="sm" variant="quiet" onClick={load}>
                {t('common.try_again')}
              </Button>
            )}
          </p>
        ) : !bills ? (
          <p class="small muted">{t('common.loading')}</p>
        ) : !bills.length ? (
          <p class="small muted">{t('ebill.none')}</p>
        ) : (
          <table class="ebill-table">
            <caption class="visually-hidden">{t('ebill.kept')}</caption>
            <thead>
              <tr>
                <th scope="col">{t('ebill.col_days')}</th>
                <th scope="col" class="num">
                  {t('ebill.col_bill')}
                </th>
                <th scope="col" class="num">
                  {t('ebill.col_difference')}
                </th>
                {configure && (
                  <th scope="col">
                    <span class="visually-hidden">{t('common.remove')}</span>
                  </th>
                )}
              </tr>
            </thead>
            <tbody>
              {bills.map((b) => {
                const days = billDays(b.from, b.to);
                const cash = cashOf(b.check.currency ?? home);
                const d = b.check.difference.cost;
                const counted = b.check.cost;
                return (
                  <tr key={b.id}>
                    <th scope="row">
                      <Button size="sm" variant="quiet" aria-pressed={shown?.id === b.id} onClick={() => setShown(b)}>
                        {several ? t('ebill.medium_days', { medium: mediumName(b.medium), days }) : days}
                      </Button>
                      {b.note && <div class="small muted">{b.note}</div>}
                    </th>
                    <td class="num">{cash(b.amount)}</td>
                    <td class="num">{d === undefined || counted === undefined ? t('ebill.diff_none') : diffWords(d, cash, cash(b.amount) === cash(counted), b.check.difference.share, b.amount)}</td>
                    {configure && (
                      <td class="num">
                        <Button size="sm" variant="quiet" icon="trash" aria-label={t('ebill.remove_label', { days })} onClick={() => void remove(b)}>
                          {t('common.remove')}
                        </Button>
                      </td>
                    )}
                  </tr>
                );
              })}
            </tbody>
          </table>
        )}
      </div>
    </Dialog>
  );
}
