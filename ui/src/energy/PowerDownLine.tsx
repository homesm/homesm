// The power-down hour's line in the Kids view (calendar/kids.tsx, beside the
// power hunt's card; docs/development/ui.md, "The Kids view"): a chunk of its
// own with its texts, loaded when the view opens. While an hour is coming or
// runs: "Power-down hour 19:00–20:00"; once it has begun, until its result
// is out, a child who has not said so yet gets "I took part" (`POST
// /energy/power-down/join`, a 56 px target as every button of the view), and
// then the line says "Power-down hour 19:00–20:00 · I took part". A wall
// panel shows the hour alone: who takes part is said on one's own screen.
// Nothing for anyone who takes no part, while nothing is set, or when the
// read fails or its answer is not of its shape. Read when shown and every
// minute while shown.
import { useEffect, useState } from 'preact/hooks';
import { request } from '../api/client';
import type { EnergyPowerDown, EnergyPowerDownHour } from '../api/types';
import { Button } from '../kit/kit';
import { errorText } from '../state/errors';
import { loadPeople, people, session } from '../state/system';
import { toast } from '../state/toasts';
import { time } from '../text/format';
import { t } from '../text/t';

/** Read again this often while shown. */
const EVERY = 60e3;
/** The result is out this long after the end: until then a child may still say so. */
const SETTLE = 10 * 60e3;

const isPowerDown = (v: EnergyPowerDown | null | undefined): v is EnergyPowerDown => typeof v?.may_set === 'boolean' && Array.isArray(v.last);

/** The hour the line is about: the one coming or running, else one that ended whose result is not out yet. */
export function hourOf(v: EnergyPowerDown, now = Date.now()): EnergyPowerDownHour | null {
  if (v.hour && v.hour.state !== 'ended') return v.hour;
  const h = v.last[0];
  return h && h.state === 'ended' && !h.result && now < Date.parse(h.end) + SETTLE ? h : null;
}

export function PowerDownLine({ panel }: { panel: boolean }) {
  const [v, setV] = useState<EnergyPowerDown | null>(null);
  const [busy, setBusy] = useState(false);
  const read = () =>
    request<EnergyPowerDown>('GET', '/energy/power-down').then(
      (x) => setV(isPowerDown(x) ? x : null),
      () => undefined,
    );
  useEffect(() => {
    void read();
    void loadPeople();
    const timer = setInterval(() => {
      if (!document.hidden) void read();
    }, EVERY);
    return () => clearInterval(timer);
  }, []);
  const h = v && hourOf(v);
  if (!h) return null;
  const when = t('energy.pd_kids_line', { from: time(h.start), to: time(h.end) });
  const begun = h.state !== 'coming';
  // Only a child of the home says so (`child` in `GET /people`), on their own screen.
  const child = !panel && !!people.value?.find((p) => p.id === session.value?.person.id)?.child;
  const join = async () => {
    setBusy(true);
    try {
      const x = await request<EnergyPowerDown>('POST', '/energy/power-down/join', {});
      if (!isPowerDown(x)) throw new Error('not an answer of the power-down hour');
      setV(x);
    } catch (e) {
      toast({ tone: 'warn', text: t('energy.pd_kids_join_failed'), detail: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <section class="kids-card kids-pd" data-part="power-down">
      <p>
        <span aria-hidden="true">🔌</span> <strong>{h.took_part ? t('energy.pd_kids_done', { line: when }) : when}</strong>
      </p>
      {child && begun && !h.took_part && (
        <Button variant="primary" size="lg" class="kids-send" busy={busy} onClick={() => void join()}>
          {t('energy.pd_kids_took_part')}
        </Button>
      )}
    </section>
  );
}
