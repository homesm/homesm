// Runs in brief: who or what started a run, who stopped it and how long it
// took, in words; stopping runs by hand; and the latest runs of a rule or
// routine, opened in place in the Automations list, each with its result,
// what started it, Stop while it runs and a link to its story.
import { useEffect, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { api } from '../api/client';
import type { AutomationType, Trace } from '../api/types';
import { Button, Pill, type Tone } from '../kit/kit';
import { errorText } from '../state/errors';
import { onTopic, useTopics } from '../state/live';
import { people } from '../state/system';
import { toast } from '../state/toasts';
import { dateTime, duration } from '../text/format';
import { t } from '../text/t';

export const RUN_TONE: Record<string, Tone> = { finished: 'ok', finished_with_problems: 'warn', stopped: 'neutral', error: 'danger', running: 'info', ignored: 'neutral' };

/** A rule's or routine's name by its id, when the page knows it. */
export type Named = (kind: string, id: string) => string | undefined;

const personName = (id: unknown) => (typeof id === 'string' && (people.value ?? []).find((p) => p.id === id)?.name) || t('cause.someone');

/** Who or what started a run: "By hand, Amy", "By the rule Evening", "By Bedside button", "At its time". */
export function startedBy(tr: Trace, when?: { id?: string; kind?: string }[], named?: Named): string {
  const f = (tr.trigger?.facts ?? {}) as Record<string, unknown>;
  const by = f.by as string | undefined;
  const byId = typeof f.by_id === 'string' ? f.by_id : '';
  if (by === 'person') return t('run.by_person', { name: personName(byId) });
  if (by === 'rule') return t('run.by_rule', { name: named?.('rule', byId) ?? byId });
  if (by === 'routine') return t('run.by_routine', { name: named?.('routine', byId) ?? byId });
  if (by) return t('run.by_hand');
  const kind = when?.find((w) => w.id === tr.trigger?.id)?.kind;
  // A message of chat in a conversation the reader is not in: the core keeps none of its facts (rules.md, "Traces").
  if (f.hidden === true) return t('run.by_hidden_message');
  if (typeof f.device_name === 'string') return t('run.by_device', { name: f.device_name });
  if (typeof f.person === 'string') return t('run.by_device', { name: personName(f.person) });
  if (kind === 'time' || kind === 'sun' || kind === 'best_hours') return t('run.by_time');
  if (kind === 'webhook') return t('run.by_webhook');
  return t('run.by_trigger');
}

/** Who stopped a run, when a person or another rule or routine did. */
export function stoppedBy(tr: Trace, named?: Named): string | null {
  const s = tr.stopped_by;
  if (!s) return null;
  if (s.by === 'person') return t('run.stopped_by_person', { name: personName(s.id) });
  if (s.by === 'routine') return t('run.stopped_by_routine', { name: named?.('routine', s.id ?? '') ?? s.id ?? '' });
  return t('run.stopped_by_rule', { name: named?.('rule', s.id ?? '') ?? s.id ?? '' });
}

/** How long it took, in seconds, once it ended. */
export function tookOf(tr: Trace): number | null {
  return tr.ended ? Math.max(0, (Date.parse(tr.ended) - Date.parse(tr.started)) / 1000) : null;
}

/** A run's line: what started it, how long it took, who stopped it. */
export function runLine(tr: Trace, when?: { id?: string; kind?: string }[], named?: Named): string {
  const took = tookOf(tr);
  return [startedBy(tr, when, named), took !== null ? t('run.took', { time: duration(took) }) : null, stoppedBy(tr, named)].filter(Boolean).join(' · ');
}

/** Stops one run, or every run of a rule or routine and those waiting. */
export async function stopRuns(type: AutomationType, id: string, run?: string) {
  try {
    const r = await api.stopRuns(type, id, run);
    toast({ tone: 'ok', text: r.stopped ? t('run.stopped_count', { count: r.stopped }) : t('run.step_none_running') });
  } catch (e) {
    toast({ tone: 'warn', text: errorText(e) });
  }
}

/** The latest runs of a rule or routine, in place. */
export function RecentRuns({ type, id, when, mayStop, named }: { type: AutomationType; id: string; when?: { id?: string; kind?: string }[]; mayStop: boolean; named?: Named }) {
  const [list, setList] = useState<Trace[] | null>(null);
  useTopics('rules');
  useEffect(() => {
    const load = () => api.traces(type, id).then(setList, () => setList([]));
    void load();
    let timer: ReturnType<typeof setTimeout> | undefined;
    const off = onTopic('rules', (m) => {
      if (m.type !== 'changed') return;
      clearTimeout(timer);
      timer = setTimeout(load, 500);
    });
    return () => {
      off();
      clearTimeout(timer);
    };
  }, [type, id]);
  if (list === null) return <div class="recent-runs" aria-busy="true" />;
  return (
    <div class="recent-runs">
      {!list.length ? (
        <p class="muted small">{t('run.none')}</p>
      ) : (
        <ol class="recent-list">
          {list.slice(0, 5).map((tr) => (
            <li key={tr.run} class="recent-run">
              <span class="num recent-when">{dateTime(tr.started)}</span>
              <Pill tone={RUN_TONE[tr.result] ?? 'neutral'}>{t(`result.${tr.result}`)}</Pill>
              {tr.dry && <Pill tone="info">{t('run.dry')}</Pill>}
              <span class="muted small recent-line">{runLine(tr, when, named)}</span>
              <span class="recent-actions">
                {tr.result === 'running' && mayStop && (
                  <Button size="sm" variant="quiet" icon="stop" onClick={() => void stopRuns(type, id, tr.run)}>
                    {t('run.stop')}
                  </Button>
                )}
                <Link href={`/automation/${type}/${id}/runs?run=${tr.run}`} class="small">
                  {t('run.story')}
                </Link>
              </span>
            </li>
          ))}
        </ol>
      )}
      <Link href={`/automation/${type}/${id}/runs`} class="small">
        {t('automation.all_runs')}
      </Link>
    </div>
  );
}
