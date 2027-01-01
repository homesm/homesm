// The Energy page's Always on card (`GET /energy/always-on`): what the home
// draws all the time, with what that costs over a year, money beside the
// energy; where the figure comes from (the home's meter's quietest moments or
// night hours, or the devices' own figures, estimated or measured and
// estimated apart); then the largest parts, each with its bar, estimates
// marked as the page marks them, how many it does not name (a room given to
// someone else), and with the home's meter what no device explains. The core
// works out every figure; nothing is added up here. An Overview card
// (energy/slots.tsx, `CARDS`), a chunk of its own loaded when first shown,
// its texts with it. It does not depend on the period, so the answer is kept
// for the hour and the devices it was read with, and another period, which
// draws the Overview anew, reads it no more. "Make it a rule", for someone who
// may configure the home, opens the rule editor with a rule over the home's
// Energy device's always on (rules.ts, a chunk of its own loaded when pressed).
import { useEffect, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { request } from '../../api/client';
import type { EnergyAlwaysOn } from '../../api/types';
import type { EnergyContext } from '../../energy/slots';
import { deviceById } from '../../home/model';
import { Button, Card, Meter, Pill, Row } from '../../kit/kit';
import { money } from '../../text/format';
import { partName } from '../../text/names';
import { devices } from '../../state/live';
import { may, session } from '../../state/system';
import { t, type Key } from '../../text/t';
import { watts } from '../energyParts';

const HOUR = 3600_000;
/** The last answer, the hour it was read in and the devices it was read with. */
let kept: { hour: number; devices: unknown; answer: EnergyAlwaysOn } | null = null;
/** The answer kept, while it is of this hour and of these devices. */
const fresh = () => (kept && kept.hour === Math.floor(Date.now() / HOUR) && kept.devices === devices.peek() ? kept.answer : null);

type How = EnergyAlwaysOn['parts'][number]['how'];

/** How each part's figure was got, in words. */
const HOW: Record<How, Key> = {
  power: 'energy.always_on_how_power',
  quiet_hours: 'energy.always_on_how_quiet_hours',
  off_watts: 'energy.always_on_how_off_watts',
  constant: 'energy.always_on_how_constant',
};

/** The card's sentence and the lines under it: "84 W always on, about €190 a year", where the figure comes from, and how many days it rests on when fewer than 7; null when nothing is known. */
export function alwaysOnText(a: EnergyAlwaysOn): { headline: string; source: string; days: string | null } | null {
  if (a.watts === null) return null;
  const w = watts(a.watts);
  const headline = a.year_cost !== undefined && a.currency ? t('energy.always_on_year', { watts: w, money: money(a.year_cost, a.currency, 0) }) : t('energy.always_on_watts', { watts: w });
  const from = t(a.source === 'meter' ? (a.method === 'quiet_hours' ? 'energy.always_on_from_quiet' : 'energy.always_on_from_power') : 'energy.always_on_from_parts');
  const source =
    a.source === 'parts' && a.estimated_watts > 0
      ? a.measured_watts > 0
        ? t('energy.always_on_split', { from, measured: watts(a.measured_watts), estimated: watts(a.estimated_watts) })
        : t('energy.always_on_estimated', { from })
      : from;
  const days = a.days > 0 && a.days < 7 ? t('energy.always_on_days', { count: a.days }) : null;
  return { headline, source, days };
}

/** The largest parts with a bar each, then what no device explains. */
function Parts({ a }: { a: EnergyAlwaysOn }) {
  const rest = a.source === 'meter' && a.rest_watts !== undefined ? a.rest_watts : undefined;
  const top = Math.max(...a.parts.map((p) => p.watts), rest ?? 0, 0);
  return (
    <div class="list">
      {a.parts.map((p) => {
        const d = deviceById.value.get(p.device);
        const part = d?.parts.find((x) => x.id === p.part);
        const name = d && part ? partName(d, part) : (d?.name ?? p.device);
        return (
          <div class="stack-sm" key={`${p.device}/${p.part}`}>
            <Row
              href={`/device/${p.device}`}
              title={name}
              sub={t(HOW[p.how])}
              end={
                <span class="cluster">
                  {p.estimated && <Pill>{t('energy.estimated')}</Pill>}
                  <span class="num">{watts(p.watts)}</span>
                </span>
              }
            />
            <Meter value={p.watts} max={top} label={name} />
          </div>
        );
      })}
      {rest !== undefined && rest > 0 && (
        <div class="stack-sm">
          <Row title={t('energy.always_on_rest', { watts: watts(rest) })} sub={t('energy.always_on_rest_sub')} />
          <Meter value={rest} max={top} label={t('energy.always_on_rest', { watts: watts(rest) })} />
        </div>
      )}
      {rest !== undefined && rest < 0 && <p class="small muted">{t('energy.always_on_over', { watts: watts(-rest) })}</p>}
      {a.hidden_parts > 0 && <p class="small muted">{t('energy.not_named', { count: a.hidden_parts })}</p>}
    </div>
  );
}

export function AlwaysOn() {
  const [a, setA] = useState<EnergyAlwaysOn | null | 'failed'>(fresh);
  useEffect(() => {
    if (fresh()) return;
    let live = true;
    const read = { hour: Math.floor(Date.now() / HOUR), devices: devices.peek() };
    request<EnergyAlwaysOn>('GET', '/energy/always-on')
      .then((x) => {
        // An answer not of its shape is a read that failed: never drawn, so that it cannot take the page down.
        if (!Array.isArray(x?.parts)) throw new Error('not an answer of always on');
        return x;
      })
      .then(
        (x) => {
          kept = { ...read, answer: x };
          if (live) setA(x);
        },
        () => live && setA('failed'),
      );
    return () => {
      live = false;
    };
  }, []);
  const text = a && a !== 'failed' ? alwaysOnText(a) : null;
  return (
    <Card title={t('energy.always_on')}>
      {a === 'failed' ? (
        <p class="muted">{t('energy.always_on_failed')}</p>
      ) : !a ? (
        <div class="chart-loading" aria-busy="true" />
      ) : !text ? (
        <p class="muted">{t('energy.always_on_none')}</p>
      ) : (
        <div class="stack-sm">
          <p>
            <strong>{text.headline}</strong>
          </p>
          <p class="small muted">{text.source}</p>
          {text.days && <p class="small muted">{text.days}</p>}
          <Parts a={a} />
          <MakeRule watts={a.watts} />
        </div>
      )}
    </Card>
  );
}

/** "Make it a rule": tell me when always on rises a fifth above today's figure, over the home's Energy device. */
function MakeRule({ watts }: { watts: number | null }) {
  const [, go] = useLocation();
  const energy = (devices.value ?? []).find((d) => d.module === 'energy');
  if (!energy || watts === null || !may('configure')) return null;
  return (
    <div class="cluster">
      <Button size="sm" variant="quiet" icon="bolt" onClick={() => void import('./rules').then((r) => r.openRule(r.alwaysOnRule(energy.id, session.value?.person.id ?? '', watts), go))}>
        {t('energy.alert_rule')}
      </Button>
    </div>
  );
}

/** The Overview's card: the period does not change it. */
export function AlwaysOnCard(_: { ctx: EnergyContext }) {
  return <AlwaysOn />;
}
