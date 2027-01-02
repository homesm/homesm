// Tonight's plan in words (`GET /energy/plan`, docs/contracts/api.md,
// "Tonight's plan"), for the Energy page's Tonight card and the energy home
// card's plan line: "The car charges 01:00–04:00 (cheapest)", "Best time for
// the washing machine: 12:00–15:00 (sunniest)". Times are the home's; a time
// past tonight says its day ("tomorrow 12:00–14:00"), one before 06:00 of
// the next day does not, as people say tonight. The core worked it all out:
// nothing is added up here.
import { request } from '../../api/client';
import type { EnergyPlan, EnergyPlanBest, EnergyPlanRun } from '../../api/types';
import { deviceById } from '../../home/model';
import { dayWord, formatPrefs, time } from '../../text/format';
import { t, type Key } from '../../text/t';

/** The plan's window: the next 24 hours. */
export const PLAN_HOURS = 24;

/** Reads the plan for the next 24 hours; an answer of another shape is a failed read. */
export async function readPlan(): Promise<EnergyPlan> {
  const p = await request<EnergyPlan>('GET', `/energy/plan?hours=${PLAN_HOURS}`);
  if (!p || !Array.isArray(p.runs) || !Array.isArray(p.best) || !Array.isArray(p.missing)) throw new Error('not a plan');
  return p;
}

const WHY: Record<EnergyPlanRun['why'], Key> = {
  cheapest: 'energy.plan_why_cheapest',
  sunniest: 'energy.plan_why_sunniest',
  best: 'energy.plan_why_best',
  time: 'energy.plan_why_time',
  sun: 'energy.plan_why_sun',
  calendar: 'energy.plan_why_calendar',
};

/** A best time's sentence, by kind: each language names the machine in its own grammar. */
const BEST: Record<EnergyPlanBest['kind'], Key> = {
  washer: 'energy.plan_best_washer',
  dishwasher: 'energy.plan_best_dishwasher',
  dryer: 'energy.plan_best_dryer',
};

/** The kinds whose runs say "charges". */
const CHARGES = ['ev_charger', 'car'];

/** An instant's day (yyyy-mm-dd) and hour in the home's time zone. */
function local(ms: number): { day: string; hour: number } {
  const tz = formatPrefs.value.timeZone || undefined;
  const f = new Intl.DateTimeFormat('en-CA', { timeZone: tz, year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', hourCycle: 'h23' });
  const p = Object.fromEntries(f.formatToParts(new Date(ms)).map((x) => [x.type, x.value]));
  return { day: `${p.year}-${p.month}-${p.day}`, hour: Number(p.hour) };
}

/** When, in the home's time zone: "01:00–04:00", or "at 22:00" without an end; with its day past tonight. */
export function whenText(from: string, to: string | undefined, now = Date.now()): string {
  const span = to ? `${time(from)}–${time(to)}` : t('energy.plan_at', { time: time(from) });
  const at = local(Date.parse(from));
  const days = Math.round((Date.parse(at.day) - Date.parse(local(now).day)) / 86_400_000);
  if (days <= 0 || (days === 1 && at.hour < 6)) return span;
  return `${dayWord(at.day, now)} ${span}`;
}

/** A run's line: the first device's name (the rule's when the person sees none) and what it does when, and why. */
export function runText(r: EnergyPlanRun, now = Date.now()): string {
  const first = r.devices.map((id) => deviceById.value.get(id)).find((d) => !!d);
  const key = first && CHARGES.includes(first.kind) ? 'energy.plan_charges' : 'energy.plan_runs';
  return t(key, { name: first?.name ?? r.name, when: whenText(r.at, r.until, now), why: t(WHY[r.why]) });
}

/** A best time's line. */
export function bestText(b: EnergyPlanBest, now = Date.now()): string {
  return t(BEST[b.kind], { when: whenText(b.from, b.to, now), why: t(WHY[b.why]) });
}

/** What the plan lacks, a sentence each. */
export function missingText(p: EnergyPlan): string[] {
  return p.missing.map((m) => t(m === 'price' ? 'energy.plan_no_price' : 'energy.plan_no_solar'));
}

/** When a run is over: its end, else its moment. */
const endOf = (r: EnergyPlanRun) => Date.parse(r.until ?? r.at);

/** The runs to show: those not over yet, as an answer kept a while still holds runs that are. */
export function shownRuns(p: EnergyPlan, now = Date.now()): EnergyPlanRun[] {
  return p.runs.filter((r) => endOf(r) >= now);
}

/** When what is shown changes next: the next run shown ends, or a best time begins; none with neither. */
export function nextEnd(p: EnergyPlan, now = Date.now()): number | null {
  const at = [...shownRuns(p, now).map(endOf), ...p.best.map((b) => Date.parse(b.from)).filter((x) => x >= now)];
  return at.length ? Math.min(...at) : null;
}

/** The home card's one line: the first run shown that is not left out, else the first best time; none with neither. */
export function firstLine(p: EnergyPlan, now = Date.now()): string | null {
  const run = shownRuns(p, now).find((r) => !r.skipped);
  if (run) return runText(run, now);
  return p.best[0] ? bestText(p.best[0], now) : null;
}
