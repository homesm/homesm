// The power hunt (docs/development/ui.md, "The Calendar tab", the Kids view; api.md, "The power hunt"): a part of its
// own, loaded when the Kids view's Power hunt card opens it. The team's number big, measured or guessed, as phones
// charging; the round cards of the devices to hunt, each with its power now where its plug measures it and what it
// draws all the time, "Switch off" (and "Switch on") where the reader may control a plug that measures, else "Switch it
// off at the plug"; "I'm hunting" (on a wall panel, a child's picture), the team's count, "Show a grown-up", and at the
// end what the team brought it to ("Ended early, so there is no week to compare." for one ended early). The core adds
// everything up: the Kids view's card holds the mission, reads it when the hunt opens and every 60 s while either is
// shown, and the hunt reads it again when a card's values change, at most every 2 s. Never a name against a name: no one's figure, no streak, no ranking. With reduced motion
// the number changes at once. A screen reader hears the number once, at its new value, with what was found, never the
// counting, and no emoji. A chunk of its own, at most 20,000 B with its styles and texts (scripts/size-report.mjs).
import { useEffect, useRef, useState } from 'preact/hooks';
import { ApiError, request } from '../../api/client';
import type { components } from '../../api/schema';
import { deviceById } from '../../home/model';
import { Avatar } from '../../kit/avatar';
import { Dialog } from '../../kit/dialog';
import { Button, cx } from '../../kit/kit';
import { command } from '../../state/commands';
import { reading, useTopics } from '../../state/live';
import { people } from '../../state/system';
import { toast } from '../../state/toasts';
import { money, quantity } from '../../text/format';
import { partName } from '../../text/names';
import { t } from '../../text/t';
import './hunt.css';

type S = components['schemas'];
export type Mission = S['EnergyHunt'];
type Card = S['EnergyHuntCard'];

/** The mission is read again at most this often while its cards' values change. */
const EVERY_MS = 2000;
/** How long the number takes to count to its new value, where motion is allowed. */
const COUNT_MS = 600;

const still = () => typeof matchMedia === 'undefined' || typeof requestAnimationFrame === 'undefined' || matchMedia('(prefers-reduced-motion: reduce)').matches;

/** What a figure rests on, in words: measured, guessed when all of it is estimated, else partly guessed. */
export const saidOf = (f: { measured_watts: number; estimated_watts: number }) =>
  t(f.estimated_watts <= 0 ? 'hunt.measured' : f.measured_watts <= 0 ? 'hunt.guessed' : 'hunt.partly');

const watts = (w: number) => quantity(w, 'watt', 0);

/** The number as it is drawn: counting to a new value, or at once with reduced motion. */
function useCounted(to: number): number {
  const [shown, setShown] = useState(to);
  const from = useRef(to);
  useEffect(() => {
    if (still()) {
      from.current = to;
      setShown(to);
      return;
    }
    const a = from.current;
    const t0 = performance.now();
    let id = 0;
    const step = (now: number) => {
      const k = Math.min(1, (now - t0) / COUNT_MS);
      setShown(a + (to - a) * k);
      if (k < 1) id = requestAnimationFrame(step);
    };
    id = requestAnimationFrame(step);
    return () => {
      cancelAnimationFrame(id);
      from.current = to;
    };
  }, [to]);
  return shown;
}

/** A device to hunt: round, with its power now where measured and what it draws all the time. */
function CardView({ c }: { c: Card }) {
  const d = deviceById.value.get(c.device);
  const part = d?.parts.find((p) => p.id === c.part);
  const name = d && part ? partName(d, part) : (d?.name ?? '');
  const on = reading(c.device, c.part, 'onoff', 'on').value?.data;
  const off = on === undefined ? c.off : on === false;
  const now = c.measured ? reading(c.device, c.part, 'power_measurement', 'power').value?.data : undefined;
  const flip = () => d && void command(d, c.part, 'onoff', off ? 'turn_on' : 'turn_off', undefined, [{ part: c.part, capability: 'onoff', value: 'on', data: off }]);
  return (
    <li class={cx('hunt-card', c.measured && off && 'is-found')}>
      <b class="hunt-card-name">{name}</b>
      {typeof now === 'number' && <span class="hunt-card-now num">{t('hunt.now', { watts: watts(now) })}</span>}
      <span class="hunt-card-standby">{t('hunt.standby', { watts: watts(c.standby_watts) })}</span>
      {c.measured && c.control ? (
        <Button variant={off ? 'secondary' : 'primary'} onClick={flip}>
          {t(off ? 'hunt.switch_on' : 'hunt.switch_off')}
        </Button>
      ) : (
        <span class="hunt-card-plug">
          <span aria-hidden="true">🔌</span> {t('hunt.at_plug')}
        </span>
      )}
    </li>
  );
}

/** The result in words: how far the team brought it, a year's money (or energy) beside it; kind when it is the same. */
export function resultOf(m: Mission): string | null {
  const r = m.result;
  if (!r || !m.baseline) return null;
  if (Math.round(r.saved_watts) <= 0) return t('hunt.same', { watts: watts(r.watts) });
  const worth = r.saved_year_cost !== undefined && r.currency ? money(r.saved_year_cost, r.currency, 0) : quantity(r.saved_year_wh, 'watt_hour', 0);
  return t('hunt.saved', { from: watts(m.baseline.watts), to: watts(r.watts), saved: watts(r.saved_watts), worth });
}

export function HuntView({ panel, mission: m, onMission, onClose }: { panel: boolean; mission: Mission; onMission: (m: Mission) => void; onClose: () => void }) {
  const [busy, setBusy] = useState(false);
  const running = m.state === 'running';
  const cards = m.cards ?? [];
  useTopics(...(running ? cards.map((c) => `values:${c.device}`) : []));
  // What the cards' switches say now: when it changes, the core's number is read again, at most every 2 s.
  // A new set of cards (a read of the mission) is no change of a card.
  const stamp = cards.map((c) => `${c.device}/${c.part}=${String(reading(c.device, c.part, 'onoff', 'on').value?.data)}`).join();
  const set = cards.map((c) => `${c.device}/${c.part}`).join();
  const last = useRef(Date.now());
  const seen = useRef({ stamp, set });
  useEffect(() => {
    const was = seen.current;
    seen.current = { stamp, set };
    if (!running || was.stamp === stamp || was.set !== set) return;
    const id = setTimeout(
      () => {
        last.current = Date.now();
        request<Mission>('GET', '/energy/hunt').then(onMission, () => undefined);
      },
      Math.max(0, last.current + EVERY_MS - Date.now()),
    );
    return () => clearTimeout(id);
  }, [stamp, running]);
  const big = running ? (m.now_watts ?? 0) : (m.result?.watts ?? m.baseline?.watts ?? 0);
  const phones = running ? m.phones : (m.result ?? m.baseline)?.phones;
  const shown = useCounted(big);
  const act = async (f: () => Promise<Mission>, ok?: string) => {
    if (busy) return;
    setBusy(true);
    try {
      onMission(await f());
      if (ok) toast({ tone: 'ok', text: ok });
    } catch (e) {
      const code = e instanceof ApiError ? e.code : '';
      toast({ tone: 'warn', text: t(code === 'limit_reached' ? 'hunt.shown_already' : code === 'chat_off' ? 'hunt.no_chat' : 'hunt.failed') });
    } finally {
      setBusy(false);
    }
  };
  const join = (who?: string) => act(() => request<Mission>('POST', '/energy/hunt/join', who ? { who } : {}), t('hunt.joined'));
  const children = panel ? (people.value ?? []).filter((p) => p.child) : [];
  const result = running ? null : m.ended_early ? t('hunt.early') : resultOf(m);
  const found = running && !!m.found ? t('hunt.found', { count: m.found }) : null;
  return (
    <Dialog
      open
      title={
        <>
          <span aria-hidden="true">⚡</span> {t('hunt.title')}
        </>
      }
      onClose={onClose}
      size="lg"
    >
      <div class="hunt">
        <section class="hunt-big">
          <span class="hunt-label">{t('hunt.always_on')}</span>
          {/* The number counts to its new value on screen; a screen reader hears it once, at that value, with what was found. */}
          <b class="hunt-num num" aria-hidden="true">
            {watts(shown)}
          </b>
          <span class="visually-hidden" aria-live="polite">
            {found ? `${watts(big)} · ${found}` : watts(big)}
          </span>
          {m.baseline && <span class="hunt-said">{saidOf(running ? m.baseline : (m.result ?? m.baseline))}</span>}
          {!!phones && <span class="hunt-phones">{t('hunt.phones', { count: phones })}</span>}
          {found && (
            <span class="hunt-found" aria-hidden="true">
              ✨ {found}
            </span>
          )}
        </section>
        {result && (
          <p class="hunt-result">
            <span aria-hidden="true">🏆</span> {result}
          </p>
        )}
        {running && cards.length > 0 && (
          <ul class="hunt-cards" aria-label={t('hunt.cards')}>
            {cards.map((c) => (
              <CardView key={`${c.device}/${c.part}`} c={c} />
            ))}
          </ul>
        )}
        <p class="hunt-team">
          <span aria-hidden="true">🧑‍🤝‍🧑</span> {t('hunt.team', { count: m.team ?? 0 })}
        </p>
        {running && !panel && !m.hunting && (
          <Button variant="primary" size="lg" busy={busy} onClick={() => void join()}>
            {t('hunt.join')}
          </Button>
        )}
        {running && !panel && m.hunting && (
          <p class="hunt-in">
            <span aria-hidden="true">✅</span> {t('hunt.in')}
          </p>
        )}
        {running && children.length > 0 && (
          <div class="hunt-kids" role="group" aria-label={t('hunt.who')}>
            <span class="kids-label">{t('hunt.who')}</span>
            {children.map((p) => (
              <button type="button" key={p.id} class="kids-wisher" onClick={() => void join(p.id)}>
                <Avatar id={p.id} name={p.name} colour={p.colour} status={false} />
                <span class="kids-wisher-name">{p.name}</span>
              </button>
            ))}
          </div>
        )}
        <Button size="lg" busy={busy} onClick={() => void act(() => request<Mission>('POST', '/energy/hunt/show'), t('hunt.shown'))}>
          <span aria-hidden="true">💬</span> {t('hunt.show')}
        </Button>
      </div>
    </Dialog>
  );
}
