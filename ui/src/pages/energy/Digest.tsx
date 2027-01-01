// The digest (`GET /energy/digest`, docs/development/ui.md, "Energy"): a week
// or a month in words, the person's own figures as the core works them out.
// Money beside the energy against the usual for the period, "about usual"
// within 5 %, the leaf beside less (decoration, as the headline's), the days
// the home was away, a month also against the same month last year, the two
// parts that changed it the most, always on with its largest part and the
// month's one suggestion; and the person's own switches for the weekly line
// and the monthly letter. The Overview's card "This week in words" / "This
// month in words" for a week or a month shown (energy/slots.tsx, `CARDS`), where
// the line's and the letter's "Show me" open the page; and the switches alone
// where a person sets their notifications. A chunk of its own, its texts with
// it. An answer of a period that has ended is kept for the session, one that
// runs for the hour.
import { useEffect, useState } from 'preact/hooks';
import { request } from '../../api/client';
import type { EnergyDigest, EnergyDigestMine } from '../../api/types';
import type { EnergyContext } from '../../energy/slots';
import { deviceById, showsEnergy } from '../../home/model';
import { Card, Spinner, SwitchRow } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { devices } from '../../state/live';
import { energyOn, session, system } from '../../state/system';
import { toast } from '../../state/toasts';
import { money, percent, quantity } from '../../text/format';
import { partName } from '../../text/names';
import { t, type Key } from '../../text/t';

const HOUR = 3600e3;
/** Answers kept, at most. */
const KEPT = 12;

/** Answers read, by who asked and what: one of a period that has ended for good, one that runs for its hour. */
const kept = new Map<string, { hour: number; d: EnergyDigest }>();
const asker = () => `${session.value?.person.id ?? ''}/${system.value?.home ?? ''}`;

function freshOf(key: string): EnergyDigest | null {
  const x = kept.get(key);
  if (!x) return null;
  return x.d.as_of === x.d.to || x.hour === Math.floor(Date.now() / HOUR) ? x.d : null;
}

/** A part's name as the person knows it. */
function nameOf(device: string, part: string): string {
  const d = deviceById.value.get(device);
  const p = d?.parts.find((x) => x.id === part);
  return d && p ? partName(d, p) : (d?.name ?? device);
}

const energy = (wh: number) => quantity(wh, 'watt_hour', 1);
const power = (w: number) => quantity(w, 'watt', w < 10 && w % 1 ? 1 : 0);
/** A share as a whole percentage, without its sign. */
const share = (x: number) => percent(Math.abs(x) * 100);

type Change = NonNullable<EnergyDigest['change']>;

/** The share a change's direction was told by: the cost's when it has one, else the energy's. */
const toldBy = (c: Change) => (typeof c.cost === 'number' ? c.cost : c.energy);

/** The digest in words: its first line and the lines under it. */
export function digestText(d: EnergyDigest): { line: string; less: boolean; lines: string[] } {
  const amount = d.cost !== undefined && d.currency ? t('energy.digest_amount', { money: money(d.cost, d.currency), energy: energy(d.measured_wh + d.estimated_wh) }) : energy(d.measured_wh + d.estimated_wh);
  const c = d.change;
  const by = c ? toldBy(c) : null;
  const line = !c
    ? amount
    : c.direction === 'about'
      ? t('energy.digest_about', { amount })
      : c.direction === 'more' && (by === null || by === undefined)
        ? t('energy.digest_more_bare', { amount })
        : t(c.direction === 'less' ? 'energy.digest_less' : 'energy.digest_more', { amount, percent: share(by ?? 0) });
  const lines: string[] = [];
  if (d.away_days > 0) lines.push(t(d.period === 'week' ? 'energy.digest_away_week' : 'energy.digest_away_month', { count: d.away_days }));
  if (!d.usual) lines.push(t('energy.digest_no_usual'));
  if (d.sun_share !== undefined) lines.push(t('energy.digest_sun', { percent: percent(d.sun_share * 100) }));
  const ly = d.last_year;
  if (ly) {
    const x = toldBy(ly.change);
    const key: Key = ly.change.direction === 'about' ? 'energy.digest_year_about' : ly.change.direction === 'less' ? 'energy.digest_year_less' : 'energy.digest_year_more';
    // Last year is given only when it counted energy, so its change has a share.
    lines.push(t(key, { percent: share(x ?? 0) }));
  }
  for (const r of d.reasons ?? []) {
    const change = r.wh - r.usual_wh;
    const args = { name: nameOf(r.device, r.part), energy: energy(Math.abs(change)) };
    lines.push(
      r.cost_change !== undefined && d.currency
        ? t(change < 0 ? 'energy.digest_reason_less_money' : 'energy.digest_reason_more_money', { ...args, money: money(Math.abs(r.cost_change), d.currency) })
        : t(change < 0 ? 'energy.digest_reason_less' : 'energy.digest_reason_more', args),
    );
  }
  // An answer short of a field (an older core) says what it has.
  const a: EnergyDigest['always_on'] = d.always_on ?? { watts: null, estimated: false };
  if (a.watts !== null && a.watts !== undefined) {
    const s = a.year_cost !== undefined && d.currency ? t('energy.digest_always_on_year', { watts: power(a.watts), money: money(a.year_cost, d.currency, 0) }) : t('energy.digest_always_on', { watts: power(a.watts) });
    lines.push(a.part ? t('energy.digest_always_on_part', { text: s, name: nameOf(a.part.device, a.part.part), watts: power(a.part.watts) }) : s);
  }
  const g = d.suggestion;
  if (g && (g.key === 'off_power' || g.key === 'always_on')) {
    const year = g.year_cost !== undefined && d.currency ? money(g.year_cost, d.currency) : energy(g.year_wh);
    lines.push(t(g.key === 'off_power' ? 'energy.digest_off_power' : 'energy.digest_always_part', { name: nameOf(g.device, g.part), watts: power(g.watts), year }));
  }
  return { line, less: c?.direction === 'less', lines };
}

/** The small leaf of less than usual: decoration. */
function Leaf() {
  return (
    <svg class="mark-ok" viewBox="0 0 24 24" width="14" height="14" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
      <path d="M5 19C5 10 10 5 19 5c0 9-5 14-14 14zM5 19l8-8" />
    </svg>
  );
}

/** Whether an answer is one's switches. */
const isMine = (x: EnergyDigestMine | null | undefined): x is EnergyDigestMine => typeof x?.weekly === 'boolean' && typeof x.monthly === 'boolean';

/** The person's own switches, read when shown; each turned in one tap. */
function Switches() {
  const [mine, setMine] = useState<EnergyDigestMine | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    let live = true;
    request<EnergyDigestMine>('GET', '/energy/digest/mine').then(
      (x) => live && isMine(x) && setMine(x),
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, []);
  if (!mine) return null;
  const turn = async (k: keyof EnergyDigestMine, on: boolean) => {
    const before = mine;
    setMine({ ...mine, [k]: on });
    setBusy(true);
    try {
      const x = await request<EnergyDigestMine>('PUT', '/energy/digest/mine', { [k]: on });
      if (!isMine(x)) throw new Error('not an answer of the switches');
      setMine(x);
    } catch (e) {
      setMine(before);
      toast({ tone: 'warn', text: t('energy.digest_switch_failed'), detail: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <div class="list">
      <SwitchRow label={t('energy.digest_weekly')} hint={t('energy.digest_weekly_hint')} checked={mine.weekly} onChange={(on) => void turn('weekly', on)} disabled={busy} />
      <SwitchRow label={t('energy.digest_monthly')} hint={t('energy.digest_monthly_hint')} checked={mine.monthly} onChange={(on) => void turn('monthly', on)} disabled={busy} />
    </div>
  );
}

/** A week or a month in words, read for the period shown (`at` in it; the one that runs when left out). */
export function Digest({ period, at }: { period: 'week' | 'month'; at?: string }) {
  const key = `${asker()}|${period}|${at ?? ''}`;
  const [d, setD] = useState<EnergyDigest | null | 'failed'>(() => freshOf(key));
  useEffect(() => {
    const was = freshOf(key);
    if (was) {
      setD(was);
      return;
    }
    setD(null);
    let live = true;
    const q = new URLSearchParams({ period, at: at ?? new Date(Date.now()).toISOString() });
    request<EnergyDigest>('GET', `/energy/digest?${q}`).then(
      (x) => {
        // An answer not of its shape is a read that failed: never drawn, nor kept.
        if (typeof x?.period !== 'string' || typeof x.measured_wh !== 'number' || !Array.isArray(x.reasons)) {
          if (live) setD('failed');
          return;
        }
        if (kept.size >= KEPT) kept.delete(kept.keys().next().value!);
        kept.set(key, { hour: Math.floor(Date.now() / HOUR), d: x });
        if (live) setD(x);
      },
      () => live && setD('failed'),
    );
    return () => {
      live = false;
    };
  }, [key]);
  const text = d && d !== 'failed' ? digestText(d) : null;
  return (
    <div class="stack-sm">
      {d === 'failed' ? (
        <p class="small muted">{t('energy.digest_failed')}</p>
      ) : !text ? (
        <Spinner label={t('common.loading')} />
      ) : (
        <>
          <p>
            <strong>{text.line}</strong> {text.less && <Leaf />}
          </p>
          {text.lines.length > 0 && (
            <ul class="list-plain stack-sm">
              {text.lines.map((s) => (
                <li key={s}>{s}</li>
              ))}
            </ul>
          )}
        </>
      )}
      <Switches />
    </div>
  );
}

/** The Overview's card for a week or a month shown: the period in words, then one's own switches. */
export function DigestCard({ ctx }: { ctx: EnergyContext }) {
  const period = ctx.period === 'month' ? 'month' : 'week';
  return (
    <Card title={t(period === 'month' ? 'energy.digest_month_title' : 'energy.digest_week_title')}>
      <Digest period={period} at={ctx.query.at} />
    </Card>
  );
}

/** The switches alone, where a person sets their notifications: for whoever sees a device with an energy figure, while energy is on. */
export function DigestSwitchesCard() {
  if (!energyOn.value || !(devices.value ?? []).some(showsEnergy)) return null;
  return (
    <Card title={t('energy.digest_title')}>
      <Switches />
    </Card>
  );
}
