// Replay: the rule being edited, saved or not, run against what the home
// recorded over a past period, sending nothing. It shows when the rule would
// have run, which conditions held, what it would have sent, and what history
// cannot tell. A chunk of its own, loaded when first asked for.
import { useState } from 'preact/hooks';
import { api, ApiError } from '../api/client';
import type { Replay, Trace, ValueRef } from '../api/types';
import { Button, Card, IconButton, Pill, Segmented } from '../kit/kit';
import { errorText } from '../state/errors';
import { dateTime } from '../text/format';
import { t } from '../text/t';
import { fillIds, type Doc } from './doc';
import { refName } from './home';
import { Story } from './Runs';
import { doc } from './state';

const DAYS = { day: 1, three_days: 3, week: 7 } as const;
type Period = keyof typeof DAYS;

/** A run whose condition held; the others are triggers that did not start one. */
const ran = (x: Trace) => x.steps.length > 0;

/** Steps that would have sent something are said so. */
const said = (x: Trace): Trace => ({ ...x, steps: x.steps.map((s) => (s.result === 'dry' ? { ...s, result: 'would' } : s)) });

const names = (refs: ValueRef[]) => refs.map((r) => refName(r as never)).join(', ');

function Notes({ r }: { r: Replay }) {
  const h = r.history;
  const notes: string[] = [];
  if (!r.complete) notes.push(t('replay.stopped', { when: dateTime(r.until) }));
  notes.push(h.kept_from ? t('replay.kept_from', { when: dateTime(h.kept_from) }) : t('replay.no_history'));
  if (h.not_recorded.length) notes.push(t('replay.not_recorded', { names: names(h.not_recorded) }));
  if (h.statistics_only.length) notes.push(t('replay.statistics_only', { names: names(h.statistics_only) }));
  for (const c of h.cannot_tell) notes.push(t(`replay.cannot_tell_${c}`));
  return (
    <ul class="story-values">
      {notes.map((n) => (
        <li key={n}>{n}</li>
      ))}
    </ul>
  );
}

export function ReplayCard({ onClose }: { onClose: () => void }) {
  const [period, setPeriod] = useState<Period>('day');
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<{ r: Replay; d: Doc } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const run = async () => {
    setBusy(true);
    setError(null);
    try {
      const d = fillIds({ ...doc.peek(), id: doc.peek().id || 'draft' });
      const to = new Date();
      const from = new Date(to.getTime() - DAYS[period] * 86_400_000);
      const r = await api.replay({ document: d as never, from: from.toISOString(), to: to.toISOString() });
      setResult({ r, d });
    } catch (e) {
      setResult(null);
      setError(e instanceof ApiError && e.problems ? t('ed.problems', { count: e.problems.length }) : errorText(e));
    } finally {
      setBusy(false);
    }
  };
  const runs = result?.r.runs ?? [];
  const held = runs.filter(ran).length;
  const failed = runs.filter((x) => !ran(x) && x.result !== 'ignored').length;
  return (
    <Card title={t('replay.title')} actions={<IconButton icon="x" size="sm" label={t('common.close')} onClick={onClose} />}>
      <div class="stack">
        <p class="muted">{t('replay.intro')}</p>
        <Segmented
          label={t('replay.period')}
          value={period}
          onChange={setPeriod}
          options={(Object.keys(DAYS) as Period[]).map((p) => ({ value: p, label: t(`replay.${p}`) }))}
        />
        <div>
          <Button icon="history" busy={busy} onClick={run}>
            {t('replay.run')}
          </Button>
        </div>
        {error && <p class="field-error">{error}</p>}
        {result && (
          <>
            <p role="status">
              <b>{held ? t('replay.would_run', { count: held }) : t('replay.never')}</b>
              {failed > 0 && ` · ${t('replay.not_held', { count: failed })}`}
              {result.r.more_runs > 0 && ` · ${t('replay.more', { count: result.r.more_runs })}`}
            </p>
            {runs.map((x) => (
              <details class="card run" key={x.run}>
                <summary>
                  <span class="num">{dateTime(x.started)}</span>{' '}
                  <Pill tone={ran(x) ? 'info' : 'neutral'}>{ran(x) ? t('replay.ran') : x.result === 'ignored' ? t('result.ignored') : t('replay.did_not_hold')}</Pill>
                </summary>
                <Story trace={said(x)} doc={result.d} />
              </details>
            ))}
            <Notes r={result.r} />
          </>
        )}
      </div>
    </Card>
  );
}
