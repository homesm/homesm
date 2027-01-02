// The Energy page's Budget card (`GET /energy/budget`, docs/contracts/api.md,
// "Goals and budgets"): the home's budget in money and its goal in energy
// for the month, each with what is spent so far against it as a bar, the
// days left and where the pace leads, as the core works them out from the
// person's own figures. On track shows the leaf; over shows the warning
// tone, never red. The formula is one line under an (i); "Tell me when it
// will pass" is the person's own alert. Someone who may configure the home
// sets or changes both in a small sheet; with neither set they are offered
// "Set a monthly budget", and anyone else sees nothing. A wall panel shows
// the figures only: no alert switch, no Change, no offer. Its tones are inline
// styles of the kit's colours, so it brings no stylesheet. The Overview's card
// `budget` (energy/slots.tsx), a chunk of its own with its texts, loaded when
// the Overview first draws it; read again when the Overview reads its figures
// after the hour the answer was kept for.
import { useEffect, useState } from 'preact/hooks';
import { apiUrl, request } from '../../api/client';
import type { EnergyBudget, EnergyBudgetLine } from '../../api/types';
import type { EnergyContext } from '../../energy/slots';
import { Dialog } from '../../kit/dialog';
import { Button, Card, IconButton, Row, SwitchRow, TextField, cx } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { panel } from '../../state/panel';
import { may, session } from '../../state/system';
import { toast } from '../../state/toasts';
import { formatLocale, money, quantity } from '../../text/format';
import { t, type Key } from '../../text/t';

const PATH = '/energy/budget';
/** The highest budget and goal the core takes: 1,000,000 in money, 1,000,000 kWh. */
const MAX = 1_000_000;

/** Money as the card shows it: whole from 10 on, as a bill rounds a month. */
function cash(amount: number, currency: string): string {
  return money(amount, currency, Math.abs(amount) >= 10 ? 0 : undefined);
}

/** What a line of the card says: the sum so far with the days left and the pace, and how the pace stands. */
export interface LineText {
  sum: string;
  /** "On track", "At this pace EUR 92, over by EUR 12", "Over by EUR 3 already", or none without a pace. */
  state: string | null;
  over: boolean;
  /** The bar's text for a screen reader: "EUR 46 of EUR 80". */
  valuetext: string;
}

/** A budget's line (money, in `currency`) or a goal's (energy, in watt-hours), as the card says it. */
export function lineText(line: EnergyBudgetLine, daysLeft: number, currency: string | null): LineText | null {
  const show = (x: number) => (currency === null ? quantity(x, 'watt_hour', 0) : cash(x, currency));
  if (line.spent === null) return null;
  const spent = show(line.spent);
  const limit = show(line.limit);
  const so = t('energy.budget_spent', { spent, limit, count: daysLeft });
  const sum = line.projected === null ? so : `${so} · ${t('energy.budget_pace', { projected: show(line.projected) })}`;
  let state: string | null = null;
  let over = false;
  if (line.projected !== null && line.on_track) state = t('energy.budget_on_track');
  else if (line.projected !== null) {
    over = true;
    state = t('energy.budget_over', { projected: show(line.projected), over: show(line.projected - line.limit) });
  } else if (line.spent > line.limit) {
    over = true;
    state = t('energy.budget_passed', { over: show(line.spent - line.limit) });
  }
  return { sum, state, over, valuetext: t('energy.budget_of', { spent, limit }) };
}

/** The leaf of "less than usual" and "on track" (Decision 16): drawn here, so the first load carries no new icon. */
function Leaf() {
  return (
    <svg viewBox="0 0 24 24" width={18} height={18} fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">
      <path d="M5 19c0-8 5-14 14-14 0 9-6 14-14 14zM5 19l7-7" />
    </svg>
  );
}

/** One line: its title, the sum, the bar with its values in words, and how the pace stands. */
function Line({ title, text, line }: { title: string; text: LineText; line: EnergyBudgetLine }) {
  const value = Math.max(0, line.spent ?? 0);
  const pct = line.limit > 0 ? Math.min(100, (value / line.limit) * 100) : 0;
  return (
    <div class="stack-sm">
      <span class="stat-label">{title}</span>
      <p class="num">{text.sum}</p>
      <div class={cx('meter', text.over && 'tone-warn')} role="meter" aria-valuemin={0} aria-valuemax={line.limit} aria-valuenow={value} aria-valuetext={text.valuetext} aria-label={title}>
        <span class="meter-fill" style={{ inlineSize: `${pct}%` }} />
      </div>
      {text.state && (
        <p class={cx('cluster', 'budget-state', text.over ? 'is-over' : 'is-ok')} style={{ color: text.over ? 'var(--warn-text)' : 'var(--ok-text)', fontWeight: 'var(--fw-semibold)' }}>
          {!text.over && <Leaf />}
          {text.state}
        </p>
      )}
    </div>
  );
}

/** What the sheet sends: a budget and a goal, each null for none; or the field at fault with its text. */
export type BudgetInput = { body: { cost: number | null; energy_wh: number | null } } | { field: 'cost' | 'energy'; error: Key; example?: string };

const escaped = (c: string) => c.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/**
 * A number as the person reads them: its decimal mark, and its thousands mark only in groups of three
 * ("1,000.5" in the United States, "1.000,5" in Germany; a space groups too). None when empty; `unclear` for anything
 * that could be read two ways ("1,5" in the first, "1.5" in the second), which is refused in words, never guessed.
 */
export function readNumber(text: string, locale = formatLocale()): number | null | 'unclear' {
  const x = text.trim().replace(/[\s\u00a0\u202f']/g, '');
  if (!x) return null;
  const parts = new Intl.NumberFormat(locale).formatToParts(12345.6);
  const point = parts.find((p) => p.type === 'decimal')?.value ?? '.';
  const group = (parts.find((p) => p.type === 'group')?.value ?? '').replace(/[\s\u00a0\u202f]/g, '');
  const tail = `(${escaped(point)}\\d+)?$`;
  if (new RegExp(`^-?\\d+${tail}`).test(x)) return Number(x.replace(point, '.'));
  if (group && new RegExp(`^-?\\d{1,3}(${escaped(group)}\\d{3})+${tail}`).test(x)) return Number(x.split(group).join('').replace(point, '.'));
  return 'unclear';
}

/** Reads the sheet's two fields (money, and kWh) as the person reads numbers. */
export function readBudget(cost: string, kwh: string, locale = formatLocale()): BudgetInput {
  const c = readNumber(cost, locale);
  const e = readNumber(kwh, locale);
  const example = new Intl.NumberFormat(locale).format(1234.5);
  if (c === 'unclear') return { field: 'cost', error: 'energy.budget_bad_number', example };
  if (e === 'unclear') return { field: 'energy', error: 'energy.budget_bad_number', example };
  const bad = (n: number | null) => n !== null && !(Number.isFinite(n) && n > 0 && n <= MAX);
  if (bad(c)) return { field: 'cost', error: 'energy.budget_bad_cost' };
  if (bad(e)) return { field: 'energy', error: 'energy.budget_bad_energy' };
  if (c === null && e === null) return { field: 'cost', error: 'energy.budget_need_one' };
  return { body: { cost: c, energy_wh: e === null ? null : Math.round(e * 1000) } };
}

/** The sheet that sets the budget and the goal, or removes both. */
function Sheet({ budget, currency, onClose, onSaved }: { budget: EnergyBudget; currency: string | null; onClose: () => void; onSaved: (b: EnergyBudget | null) => void }) {
  // Shown as the person reads numbers, so that they read back as they were.
  const shown0 = (n: number) => new Intl.NumberFormat(formatLocale(), { useGrouping: false, maximumFractionDigits: 3 }).format(n);
  const [cost, setCost] = useState(budget.budget ? shown0(budget.budget.limit) : '');
  const [kwh, setKwh] = useState(budget.goal ? shown0(budget.goal.limit / 1000) : '');
  const [shown, setShown] = useState<BudgetInput | null>(null);
  const [busy, setBusy] = useState(false);
  const fault = shown && 'field' in shown ? shown : null;
  const send = async (remove: boolean) => {
    const input = readBudget(cost, kwh);
    if (!remove && 'field' in input) {
      setShown(input);
      return;
    }
    setBusy(true);
    try {
      if (remove) {
        await request<void>('DELETE', PATH);
        onSaved(null);
      } else if ('body' in input) onSaved(await request<EnergyBudget>('PUT', PATH, input.body));
      toast({ tone: 'ok', text: t('common.saved') });
      onClose();
    } catch (e) {
      toast({ tone: 'danger', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  const set = budget.budget || budget.goal;
  return (
    <Dialog
      open
      onClose={onClose}
      size="sm"
      title={t('energy.budget_sheet')}
      description={t('energy.budget_sheet_text')}
      onSubmit={() => void send(false)}
      footer={
        <>
          {set && (
            <Button variant="ghost" busy={busy} onClick={() => void send(true)}>
              {t('energy.budget_remove')}
            </Button>
          )}
          <Button type="submit" variant="primary" busy={busy}>
            {t('common.save')}
          </Button>
        </>
      }
    >
      <div class="stack">
        <TextField label={t('energy.budget_cost')} value={cost} onValue={setCost} inputMode="decimal" suffix={currency ?? undefined} error={fault?.field === 'cost' ? t(fault.error, { example: fault.example ?? '' }) : null} />
        <TextField label={t('energy.budget_energy')} value={kwh} onValue={setKwh} inputMode="decimal" suffix="kWh" error={fault?.field === 'energy' ? t(fault.error, { example: fault.example ?? '' }) : null} />
      </div>
    </Dialog>
  );
}

/**
 * The last answer, kept for the hour it was read in, for one person and home: the shell draws the Overview again
 * for each period it reads, and the budget is the month's whatever period is shown, so it is not asked again within
 * the hour; the Overview's read in a later hour (each hour begins with one while the period holds now) reads it again.
 */
let kept: { key: string; hour: number; budget: EnergyBudget } | null = null;
const hourOf = (at: number) => Math.floor(at / 3_600_000);
const keyOf = () => `${session.peek()?.person.id ?? ''}|${apiUrl(PATH)}`;
const fresh = () => (kept && kept.key === keyOf() && kept.hour === hourOf(Date.now()) ? kept.budget : null);
/** Forgets the kept answer. */
export function forgetBudget() {
  kept = null;
}

/** Whether an answer is a budget's (an answer of another shape is a failed read). */
const isBudget = (x: unknown): x is EnergyBudget => !!x && typeof (x as EnergyBudget).from === 'string' && typeof (x as EnergyBudget).days_left === 'number';

export function BudgetCard({ ctx }: { ctx?: EnergyContext }) {
  const key = keyOf();
  const [budget, setBudget] = useState<EnergyBudget | null | 'failed'>(fresh);
  const keep = (b: EnergyBudget) => {
    kept = { key, hour: hourOf(Date.now()), budget: b };
    setBudget(b);
  };
  const [sheet, setSheet] = useState(false);
  const [how, setHow] = useState(false);
  const [busy, setBusy] = useState(false);
  // A read again that fails keeps the budget shown while its month holds; a first read, or one past its month, says so.
  const failed = () => setBudget((b) => (b && b !== 'failed' && Date.now() < Date.parse(b.to) ? b : 'failed'));
  const load = () =>
    request<EnergyBudget>('GET', PATH).then(
      (b) => (isBudget(b) ? keep(b) : failed()),
      () => failed(),
    );
  // Read when first shown, and again when the Overview reads its figures after the hour the answer was kept for; an
  // answer kept meanwhile (another card's) is shown.
  useEffect(() => {
    const k = fresh();
    if (k) setBudget(k);
    else void load();
  }, [ctx?.use]);
  // A wall panel never sets a budget, nor anyone's alert, whoever it is signed in as.
  const onWall = !!panel.value;
  const configurer = may('configure') && !onWall;
  if (budget === null) return null;
  // A failed read is said, never taken for no budget.
  if (budget === 'failed')
    return (
      <Card>
        <p class="cluster">
          {t('energy.budget_failed')}
          <Button
            onClick={() => {
              setBudget(null);
              void load();
            }}
          >
            {t('common.try_again')}
          </Button>
        </p>
      </Card>
    );
  const currency = budget.currency ?? null;
  const open = sheet && <Sheet budget={budget} currency={currency} onClose={() => setSheet(false)} onSaved={(b) => (b ? keep(b) : void load())} />;
  if (!budget.budget && !budget.goal) {
    if (!configurer) return null;
    return (
      <Card>
        <Row icon="price" title={t('energy.budget_offer')} onClick={() => setSheet(true)} />
        {open}
      </Card>
    );
  }
  const alert = async (on: boolean) => {
    setBusy(true);
    try {
      keep(await request<EnergyBudget>('PUT', `${PATH}/alert`, { on }));
    } catch (e) {
      toast({ tone: 'danger', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  const cost = budget.budget && lineText(budget.budget, budget.days_left, currency ?? '');
  const energy = budget.goal && lineText(budget.goal, budget.days_left, null);
  return (
    <Card
      title={t('energy.budget')}
      actions={
        <span class="cluster">
          <IconButton icon="info" label={t('energy.budget_how')} aria-expanded={how} onClick={() => setHow(!how)} />
          {configurer && <Button onClick={() => setSheet(true)}>{t('energy.budget_change')}</Button>}
        </span>
      }
    >
      <div class="stack">
        {how && <p class="small muted">{t('energy.budget_formula')}</p>}
        {budget.budget && (cost ? <Line title={t('energy.budget_cost')} text={cost} line={budget.budget} /> : <p class="small muted">{t('energy.budget_no_cost')}</p>)}
        {budget.goal && energy && <Line title={t('energy.budget_goal')} text={energy} line={budget.goal} />}
        {budget.days_measured === 0 && <p class="small muted">{t('energy.budget_no_pace')}</p>}
        {!onWall && <SwitchRow label={t('energy.budget_alert')} checked={budget.alert} onChange={(on) => void alert(on)} disabled={busy} />}
      </div>
      {open}
    </Card>
  );
}
