// The Energy page's Tonight card (`GET /energy/plan`, docs/contracts/api.md,
// "Tonight's plan"), a chunk of its own with its texts, loaded when the
// Overview first shows it (energy/slots.tsx, `cardPart`, which holds the
// card's height while it loads, as the card does while it reads its first
// answer): one line a run of the home's
// rules on a device that uses energy ("The car charges 01:00–04:00
// (cheapest)"), a run that has begun marked "Running now", with "Not tonight"
// for whoever may leave a run out, which is the rule's skip, and "Skipped ·
// Undo" after; "And more." when the plan has more runs than it gives; then
// the best times for the washing ("Best time for the washing machine:
// 12:00–15:00 (sunniest)"), which have nothing to skip; then what the plan
// lacks ("Not all prices for the coming hours are out yet."). Nothing in the
// window: "Nothing planned for tonight." Shown while the period holds now. A
// run whose end (or moment) has passed is not shown, and the card reads the
// plan again then, on a timer set to it; the answer is kept at most 5
// minutes, as the Overview is drawn again for each period, and forgotten and
// read again after a skip or an undo the core refused.
import { useEffect, useState } from 'preact/hooks';
import { request } from '../../api/client';
import type { EnergyPlan, EnergyPlanRun } from '../../api/types';
import { Button, Card } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { session } from '../../state/system';
import { toast } from '../../state/toasts';
import { t } from '../../text/t';
import type { EnergyContext } from '../slots';
import { bestText, missingText, nextEnd, readPlan, runText, shownRuns } from './words';

/** The card's usual height in px, held while its first answer is read, as its `CARDS` line holds it while the card loads. */
const HEIGHT = 160;
/** How long an answer is kept for the card drawn again. */
const KEEP_MS = 5 * 60_000;
/** The last answer, for one person, and when it was read. */
let kept: { who: string; made: number; plan: EnergyPlan } | null = null;
const who = () => session.peek()?.person.id ?? '';
const fresh = () => (kept && kept.who === who() && Date.now() - kept.made < KEEP_MS ? kept.plan : null);
/** Forgets the kept answer. */
export function forgetPlan() {
  kept = null;
}

const lineKey = (r: EnergyPlanRun) => `${r.rule}|${r.at}`;
const skipPath = (r: EnergyPlanRun) => `/automation/rules/${encodeURIComponent(r.rule)}/skip`;
/** A line's text and its buttons side by side, wrapping on a narrow screen. */
const LINE = { display: 'flex', flexWrap: 'wrap', alignItems: 'center', gap: 'var(--s-2)', minBlockSize: 'var(--tap)', justifyContent: 'space-between' } as const;

export function PlanCard({ ctx }: { ctx: EnergyContext }) {
  const [plan, setPlan] = useState<EnergyPlan | null | 'failed'>(fresh);
  // The lines whose skip or undo is on its way, each with its own spinner.
  const [busy, setBusy] = useState<ReadonlySet<string>>(() => new Set());
  const [, drawAgain] = useState(0);
  const keep = (p: EnergyPlan) => {
    kept = { who: who(), made: Date.now(), plan: p };
    setPlan(p);
  };
  // A read again while a plan is shown keeps it when it fails; a first read says so.
  const load = () => readPlan().then(keep, () => setPlan((p) => (p && p !== 'failed' ? p : 'failed')));
  // Read when first shown, and again when the Overview reads its figures after the answer kept is too old.
  useEffect(() => {
    if (!fresh()) void load();
  }, [ctx.use]);
  // The kept answer follows the lines marked here.
  useEffect(() => {
    if (kept && plan && plan !== 'failed') kept = { ...kept, plan };
  }, [plan]);
  // When the next run shown ends, it goes, and the plan is read again.
  const end = plan && plan !== 'failed' ? nextEnd(plan) : null;
  useEffect(() => {
    if (end === null) return;
    const timer = setTimeout(
      () => {
        drawAgain((n) => n + 1);
        void load();
      },
      Math.max(0, end - Date.now()) + 1_000,
    );
    return () => clearTimeout(timer);
  }, [end]);
  if (plan === null) return <div class="energy-loading" aria-busy="true" style={{ minBlockSize: `${HEIGHT}px` }} />;
  const title = t('energy.plan_title');
  if (plan === 'failed')
    return (
      <Card title={title}>
        <p class="cluster">
          {t('energy.plan_failed')}
          <Button
            onClick={() => {
              setPlan(null);
              void load();
            }}
          >
            {t('common.try_again')}
          </Button>
        </p>
      </Card>
    );
  const mark = (k: string, on: boolean) =>
    setBusy((b) => {
      const n = new Set(b);
      if (on) n.add(k);
      else n.delete(k);
      return n;
    });
  // "Not tonight" (`on`) and its undo: the rule's skip of that run. Each answer marks its own line
  // in the plan as it is then, so two at once do not undo each other.
  const skip = async (r: EnergyPlanRun, on: boolean) => {
    const k = lineKey(r);
    mark(k, true);
    try {
      if (on) await request('POST', skipPath(r), { at: r.at });
      else await request<void>('DELETE', `${skipPath(r)}?at=${encodeURIComponent(r.at)}`);
      setPlan((p) => (p && p !== 'failed' ? { ...p, runs: p.runs.map((x) => (lineKey(x) === k ? { ...x, skipped: on } : x)) } : p));
    } catch (e) {
      toast({ tone: 'danger', text: errorText(e) });
      // What the card shows may be out of date: read it again.
      forgetPlan();
      void load();
    } finally {
      mark(k, false);
    }
  };
  const runs = shownRuns(plan);
  const lines = runs.length + plan.best.length;
  return (
    <Card title={title} class="energy-plan">
      <div class="stack-sm">
        {lines > 0 ? (
          <ul class="list" role="list" style={{ listStyle: 'none', margin: 0, padding: 0 }}>
            {runs.map((r) => (
              <li key={lineKey(r)} class={r.skipped ? 'plan-run is-skipped' : 'plan-run'} style={LINE}>
                <span class={r.skipped ? 'muted' : undefined}>{runText(r)}</span>
                {r.running ? (
                  <span class="muted">{t('energy.plan_running')}</span>
                ) : r.skipped ? (
                  <span class="cluster">
                    <span class="muted">{t('energy.plan_skipped')}</span>
                    {r.may_skip && (
                      <>
                        <span aria-hidden="true">·</span>
                        <Button variant="ghost" busy={busy.has(lineKey(r))} onClick={() => void skip(r, false)}>
                          {t('common.undo')}
                        </Button>
                      </>
                    )}
                  </span>
                ) : (
                  r.may_skip && (
                    <Button busy={busy.has(lineKey(r))} onClick={() => void skip(r, true)}>
                      {t('energy.plan_skip')}
                    </Button>
                  )
                )}
              </li>
            ))}
            {plan.best.map((b) => (
              <li key={b.kind} class="plan-best" style={LINE}>
                <span>{bestText(b)}</span>
              </li>
            ))}
          </ul>
        ) : (
          <p>{t('energy.plan_nothing')}</p>
        )}
        {plan.more && <p class="small muted">{t('energy.plan_more')}</p>}
        {missingText(plan).map((s) => (
          <p key={s} class="small muted">
            {s}
          </p>
        ))}
      </div>
    </Card>
  );
}
