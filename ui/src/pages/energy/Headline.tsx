// The headline (`GET /energy/headline`, docs/development/ui.md, "Energy"):
// one sentence first, today so far against a usual day of its weekday by
// this time ("€2.10 so far today, less than a usual Thursday by this time."),
// naming what used the most more when it is known; then three figures, the
// cost, the energy and always on, money beside the energy, each with an
// arrow and its change in words. Less than usual has a small leaf, "more" is
// never red, and the words carry the meaning: the arrow and the leaf are
// decoration. A chunk of its own, loaded by the Energy page's Overview and
// by the home's energy card from wide, which share its last answer: it is
// read again a minute later at the soonest, or once a new hour began. An
// energy alert active now that reached the person takes the sentence's
// place ("The Iron has been left on since 14:05."). The core works out every
// figure.
import type { ComponentChildren } from 'preact';
import { useEffect, useState } from 'preact/hooks';
import { request } from '../../api/client';
import type { EnergyHeadline } from '../../api/types';
import { deviceById } from '../../home/model';
import { Card, Pill, Spinner } from '../../kit/kit';
import { DASH, money, percent, quantity, sinceWhen } from '../../text/format';
import { session, system } from '../../state/system';
import { partName } from '../../text/names';
import { t, type Key } from '../../text/t';
import type { EnergyContext } from '../../energy/slots';

/** Within this share either way a figure is about the same (the contract's `about`). */
const ABOUT = 0.05;
const WEEK = 7 * 86400e3;
const MINUTE = 60e3;
const HOUR = 3600e3;

/** The last answer read, for whom and when. */
let last: { who: string; at: number; h: EnergyHeadline } | null = null;
const asker = () => `${session.value?.person.id ?? ''}/${system.value?.home ?? ''}`;

/** The last answer while it is fresh: read less than a minute ago, in the same hour, for the same person and home. */
function fresh(now: number): EnergyHeadline | null {
  if (!last || last.who !== asker() || now - last.at >= MINUTE || Math.floor(now / HOUR) !== Math.floor(last.at / HOUR)) return null;
  return last.h;
}

/** The read on its way, which every headline shown joins. */
let pending: { who: string; answer: Promise<EnergyHeadline> } | null = null;

/** Reads the headline, or joins the read on its way for the same person and home. */
function read(): Promise<EnergyHeadline> {
  const who = asker();
  if (pending?.who === who) return pending.answer;
  const answer = request<EnergyHeadline>('GET', '/energy/headline').then((h) => {
    // An answer not of its shape is a read that failed: never drawn, so that it cannot take the page or the card down.
    if (typeof h?.day !== 'string' || typeof h.measured_wh !== 'number') throw new Error('not an answer of the headline');
    last = { who, at: Date.now(), h };
    return h;
  });
  const mine = { who, answer };
  pending = mine;
  const done = () => {
    if (pending === mine) pending = null;
  };
  answer.then(done, done);
  return answer;
}

/** A usual day of each weekday, 1 Monday to 7 Sunday, in the form the sentence needs it. */
const USUAL_DAY: Key[] = ['energy.usual_day_1', 'energy.usual_day_2', 'energy.usual_day_3', 'energy.usual_day_4', 'energy.usual_day_5', 'energy.usual_day_6', 'energy.usual_day_7'];

type Trend = 'less' | 'about' | 'more';

/** A change as a share: less, about or more. */
const trendOf = (x: number): Trend => (Math.abs(x) <= ABOUT ? 'about' : x < 0 ? 'less' : 'more');

/** A part's name as the person knows it. */
function nameOf(device: string, part: string): string {
  const d = deviceById.value.get(device);
  const p = d?.parts.find((x) => x.id === part);
  return d && p ? partName(d, p) : (d?.name ?? device);
}

/** An energy alert that reached the person, in place of the sentence; none without one. */
export function alertLine(h: EnergyHeadline): string | null {
  const a = h.alert;
  if (!a) return null;
  const when = sinceWhen(a.since);
  if (a.kind === 'left_on' && a.cause.device && a.cause.part) return t('energy.headline_alert_left_on', { name: nameOf(a.cause.device, a.cause.part), when });
  if (a.kind === 'meter_silent') return t('energy.headline_alert_meter', { when });
  if (a.kind === 'far_above_usual') return t('energy.headline_alert_far', { when });
  if (a.kind === 'price_above') return t('energy.headline_alert_price', { when });
  return t('energy.headline_alert', { when });
}

/** The sentence: today so far against the usual, or when the usual will be known. */
export function sentence(h: EnergyHeadline): string {
  const amount = h.cost !== undefined && h.currency ? money(h.cost, h.currency) : quantity(h.measured_wh + h.estimated_wh, 'watt_hour', 1);
  if (!h.usual || !h.change) {
    // Nothing to compare with, ever: the person sees no part with rows of its own.
    if (!h.known_from) return t('energy.headline_alone', { amount });
    // One week or two from today: the core's `known_from` is a local date, `day` today's local midnight.
    const count = Math.max(1, Math.round((Date.parse(h.known_from) - Date.parse(h.day)) / WEEK));
    return t('energy.headline_unknown', { amount, count });
  }
  const usual = t(USUAL_DAY[h.weekday - 1]!);
  const dir = h.change.direction;
  if (dir === 'more' && h.reason) return t('energy.headline_more_reason', { amount, usual, name: nameOf(h.reason.device, h.reason.part) });
  return t(dir === 'less' ? 'energy.headline_less' : dir === 'about' ? 'energy.headline_about' : 'energy.headline_more', { amount, usual });
}

export interface Figure {
  label: string;
  value: string;
  /** The change in words, none while it is not known. */
  change: string | null;
  trend: Trend | null;
  estimated?: boolean;
}

/** A change in words: against the usual, or for always on against a week before. */
function change(x: number | null | undefined, week: boolean): Pick<Figure, 'change' | 'trend'> {
  if (x === null || x === undefined) return { change: null, trend: null };
  const trend = trendOf(x);
  const p = { percent: percent(Math.abs(x) * 100) };
  const key: Key =
    trend === 'about'
      ? week
        ? 'energy.change_week_about'
        : 'energy.change_about'
      : trend === 'less'
        ? week
          ? 'energy.change_week_less'
          : 'energy.change_less'
        : week
          ? 'energy.change_week_more'
          : 'energy.change_more';
  return { change: t(key, p), trend };
}

/** The three figures: the cost (with a price), the energy and the third (always on; a kind it does not know is left out). */
export function figures(h: EnergyHeadline): Figure[] {
  const out: Figure[] = [];
  if (h.cost !== undefined && h.currency) out.push({ label: t('energy.cost'), value: money(h.cost, h.currency), ...change(h.change?.cost, false) });
  out.push({ label: t('energy.energy'), value: quantity(h.measured_wh + h.estimated_wh, 'watt_hour', 1), ...change(h.change?.energy, false) });
  const third = h.third;
  if (third?.kind === 'always_on')
    out.push({
      label: t('energy.always_on'),
      value: third.watts === null || third.watts === undefined ? DASH : quantity(third.watts, 'watt', 0),
      estimated: !!third.estimated,
      ...change(third.change, true),
    });
  return out;
}

/** The small leaf of less than usual, in the line of its words: decoration. */
function Leaf() {
  return (
    <svg class="mark-ok" style={{ display: 'inline' }} viewBox="0 0 24 24" width="14" height="14" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
      <path d="M5 19C5 10 10 5 19 5c0 9-5 14-14 14zM5 19l8-8" />
    </svg>
  );
}

const ARROW: Record<Trend, string> = { less: '↓', about: '→', more: '↑' };

/** The sentence and the three figures. */
function Body({ h }: { h: EnergyHeadline }) {
  const alarm = alertLine(h);
  return (
    <div class="stack-sm">
      <p>
        <strong>{alarm ?? sentence(h)}</strong> {!alarm && h.change?.direction === 'less' && <Leaf />}
      </p>
      <div class="cluster" style={{ alignItems: 'start' }}>
        {figures(h).map((f) => (
          <div class="stack-sm" key={f.label}>
            <span class="small muted">{f.label}</span>
            <span class="cluster">
              <strong class="num">{f.value}</strong>
              {f.estimated && <Pill>{t('energy.estimated')}</Pill>}
            </span>
            {f.change && f.trend && (
              <span class="small">
                <span aria-hidden="true">{ARROW[f.trend]}</span> {f.change} {f.trend === 'less' && <Leaf />}
              </span>
            )}
          </div>
        ))}
      </div>
    </div>
  );
}

/**
 * Today's headline, read when shown and again whenever `again` changes, unless the last answer is fresh; a read that fails
 * keeps what is shown, and with nothing shown says so, or shows `failed` in its place (the home's energy card: its line of
 * today).
 */
export function Headline({ again, failed }: { again?: unknown; failed?: ComponentChildren }) {
  const [h, setH] = useState<EnergyHeadline | null | 'failed'>(() => fresh(Date.now()));
  useEffect(() => {
    let live = true;
    const kept = fresh(Date.now());
    if (kept) {
      setH(kept);
      return;
    }
    read().then(
      (x) => live && setH(x),
      () => live && setH((old) => (old && old !== 'failed' ? old : 'failed')),
    );
    return () => {
      live = false;
    };
  }, [again]);
  if (h === 'failed') return failed ?? <p class="small muted">{t('energy.headline_failed')}</p>;
  if (!h) return <Spinner label={t('common.loading')} />;
  return <Body h={h} />;
}

/** The Overview's first card: read again with the page's own reads, at most once a minute and as each hour begins. */
export function HeadlineCard({ ctx }: { ctx: EnergyContext }) {
  return (
    <Card title={t('energy.today')}>
      <Headline again={ctx.use} />
    </Card>
  );
}
