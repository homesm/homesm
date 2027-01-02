// A run's story (a chunk of its own, loaded with the first story shown or the
// runs page): what started it, which conditions held and with which
// values, what each step did and how each device answered, and how it ended.
// A message of chat in a conversation the reader is not in, whose facts and
// notes the core hides (`hidden`), reads as "a message in a conversation you
// are not in". The runs page of a rule that does not fire while energy is
// off in the home says so (`state.energy_off`).
import { useEffect, useState } from 'preact/hooks';
import { api } from '../api/client';
import type { AutomationType, Trace } from '../api/types';
import { Icon } from '../kit/icons';
import { Button, Empty, LinkButton, PageHead, Pill, type Tone } from '../kit/kit';
import { valueText } from '../controls/values';
import { errorText } from '../state/errors';
import { onTopic, useTopics } from '../state/live';
import { dateTime, duration, time } from '../text/format';
import { t, tx } from '../text/t';
import type { Doc, Node } from './doc';
import { literalText, refName } from './home';
import { modeName, quietText, valueName } from '../text/names';
import { technical } from '../state/menu';
import { condKind, condParts, plain, stepParts, stepResult, triggerParts } from './say';
import { loadKnown, routines, rules } from './state';
import { printExpr } from './text';
import { convName, hiddenNote, whoName } from './chat';
import './editor.css';
import { runLine, stopRuns, stoppedBy, type Named } from '../pages/runsBrief';

/** A rule's or routine's name, as the editor knows them. */
const named: Named = (kind, id) => (kind === 'routine' ? routines.value : rules.value).find((x) => x.id === id)?.name;
import { mayRun } from '../state/run-right';
import { energyOn } from '../state/system';
import './runs.css';

const TONE: Record<string, Tone> = { finished: 'ok', finished_with_problems: 'warn', stopped: 'neutral', error: 'danger', running: 'info', ignored: 'neutral' };
const OUT_TONE: Record<string, Tone> = { confirmed: 'ok', sent: 'neutral', stored: 'neutral', failed: 'warn', unknown: 'warn', done: 'ok' };

function findStep(list: Node[] | undefined, id: string): Node | undefined {
  for (const s of list ?? []) {
    if (s.id === id) return s;
    const inner =
      findStep(s.steps, id) ??
      findStep(s.else, id) ??
      findStep(s.timed_out, id) ??
      findStep(s.reminder?.steps, id) ??
      findStep(s.failed, id) ??
      (s.branches as (Node | Node[])[] | undefined)?.map((b) => findStep(Array.isArray(b) ? b : b.then, id)).find(Boolean);
    if (inner) return inner;
  }
  return undefined;
}

/** What a condition's part had when the run looked, as the trace keeps it: a literal as the rule writes one, or a plain value. */
function had(v: unknown, ref?: Node): string {
  if (v === null || v === undefined) return t('run.no_value');
  if (typeof v !== 'object') return ref ? valueText(ref.capability, ref.value, v) : typeof v === 'boolean' ? t(v ? 'run.held' : 'run.not_held') : String(v);
  const x = v as Node;
  // A person's words are never in a trace: the core writes their placeholder, ‹message, 27 characters›.
  if (typeof x.words === 'string') return x.words;
  if ('missing' in x) return t('run.no_value');
  return typeof x.instant === 'string' ? dateTime(x.instant) : literalText(x as never, undefined, ref?.capability, ref?.value);
}
const yesNo = (v: unknown): boolean | undefined => (typeof v === 'boolean' ? v : typeof (v as Node | null)?.bool === 'boolean' ? (v as Node).bool : undefined);
/** A part that says the same in every run: a number, a time, an option. */
const constant = (e: Node) => !e.op && !e.fn && !e.value && !e.trigger && !e.about && !e.var;

/**
 * The condition as the run saw it: each of its tests in the editor's words, whether it held and, where that does not say it,
 * the value it had; what the core did not look at is left out.
 */
function condLines(e: Node | undefined, values: Record<string, unknown>, ptr = ''): string[] {
  if (!e || constant(e)) return [];
  const v = values[ptr];
  const a = (e.args ?? []) as Node[];
  const held = yesNo(v);
  const kind = condKind(e);
  // All of, any of, and the opposite of what has no words of its own: their parts say it.
  if (v === undefined || (held !== undefined && (kind === 'group' || (kind === 'expr' && e.op === 'not')))) return a.flatMap((x, i) => condLines(x, values, `${ptr}/args/${i}`));
  if (held === undefined || (!e.op && !e.fn)) return [`${e.value?.capability ? refName(e.value) : printExpr(e)}: ${had(v, e.value)}`];
  const seen = values[`${ptr}/args/0`];
  const was = e.op && a[0] && !constant(a[0]) && seen !== undefined && yesNo(a[0].value ? undefined : seen) === undefined && !(held && e.op === 'eq') ? ` (${a[0].fn === 'home_mode' && (seen as Node)?.option ? modeName((seen as Node).option) : had(seen, a[0].value)})` : '';
  return [`${plain(condParts(e, []))}: ${t(held ? 'run.held' : 'run.not_held')}${was}`];
}

/** What the trigger saw, in words: the value it changed to and from. */
function Facts({ facts }: { facts: Node | undefined }) {
  if (!facts) return null;
  // A message of a conversation the reader is not in keeps none of its facts but when (rules.md, "Traces").
  if (facts.hidden === true) return <span class="story-facts">{t('run.message_hidden')}</span>;
  const words = (v: unknown) => (v && typeof v === 'object' && facts.capability ? literalText(v as never, undefined, facts.capability, facts.value_id) : String(v));
  const out: string[] = [];
  if (facts.value !== undefined && facts.capability) out.push(`${valueName(facts.capability, facts.value_id ?? '')}: ${words(facts.value)}`);
  if (facts.previous_value !== undefined && facts.capability) out.push(t('run.before', { value: words(facts.previous_value) }));
  // A message: who wrote, where, and in place of its words their placeholder, as the core wrote it.
  if (typeof facts.conversation === 'string')
    out.push(t('run.message_facts', { who: typeof facts.person === 'string' ? whoName(facts.person) : t('ed.msg_someone'), conversation: convName(facts.conversation), words: typeof facts.text === 'string' ? facts.text : '' }).trim());
  if (technical.value) out.push(...Object.entries(facts).filter(([k]) => !['value', 'previous_value', 'text'].includes(k)).map(([k, v]) => `${k}: ${typeof v === 'object' ? JSON.stringify(v) : String(v)}`));
  return out.length ? <span class="story-facts">{out.join(' · ')}</span> : null;
}

/** A step's note that holds what chat keeps from a reader outside its conversation (editor/chat.ts, shared with the Flow view). */
export { hiddenNote };

type TracePath = NonNullable<Trace['steps'][number]['paths']>[number];

/** A path of a parallel step: what it was when the run went on, and how it ended. */
function pathText(x: TracePath, n: number): string {
  const at = x.ended ? time(x.ended, true) : '';
  if (x.at_continue === 'running') return x.result === 'done' ? t('run.path_background_done', { n, time: at }) : x.result === 'stopped' ? t('run.path_background_stopped', { n, time: at }) : t('run.path_background', { n });
  if (x.at_continue === 'stopped') return t('run.path_stopped_on', { n });
  return x.result === 'done' ? t('run.path_done', { n }) : x.result === 'stopped' ? t('run.path_stopped', { n }) : t('run.path_running', { n });
}

export interface StoryProps {
  trace: Trace;
  doc: Doc;
}

export function Story({ trace, doc }: StoryProps) {
  const tr = ((doc.when as Node[]) ?? []).find((x) => x.id === trace.trigger?.id);
  const steps = (doc.then ?? doc.steps) as Node[] | undefined;
  const cond = trace.condition;
  const took = trace.ended ? (Date.parse(trace.ended) - Date.parse(trace.started)) / 1000 : null;
  return (
    <ol class="story">
      <li>
        <span class="story-icon">
          <Icon name="bolt" size={16} />
        </span>
        <div>
          <b>{t('run.started', { time: time(trace.started, true) })}</b>{' '}
          {tr ? plain(triggerParts(tr, [])) : trace.trigger?.id ? t('run.trigger', { id: trace.trigger.id }) : t('run.by_hand')}
          <Facts facts={trace.trigger?.facts as Node | undefined} />
        </div>
      </li>
      {cond && (
        <li>
          <span class="story-icon">
            <Icon name="filter" size={16} />
          </span>
          <div>
            <b>{cond.result === true ? t('run.cond_held') : cond.result === false ? t('run.cond_failed') : t('run.cond_unknown')}</b>
            {cond.values && (
              <ul class="story-values">
                {condLines(doc.if as Node, cond.values).map((x, i) => (
                  <li key={i}>{x}</li>
                ))}
              </ul>
            )}
          </div>
        </li>
      )}
      {trace.steps.map((s, i) => {
        const node = findStep(steps, s.id);
        const op = s.operation;
        return (
          <li key={i}>
            <span class="story-icon">
              <Icon name={op ? 'power' : 'right'} size={16} />
            </span>
            <div>
              <span class="story-time num">{time(s.started, true)}</span> {node ? plain(stepParts(node, [])) : s.id}{' '}
              {s.result && <Pill tone={OUT_TONE[s.result] ?? TONE[s.result] ?? 'neutral'}>{stepResult(s.result)}</Pill>}
              {op && op.state && op.state !== s.result && <Pill tone={OUT_TONE[op.state] ?? 'neutral'}>{tx(`outcome.${op.state}`, op.state)}</Pill>}
              {op?.evidence && <span class="story-facts">{op.evidence}</span>}
              {op?.quiet_hours && <span class="story-facts">{quietText(op.quiet_hours)}</span>}
              {op?.parts && op.parts.some((x) => x.state !== 'confirmed') && <span class="story-facts">{t('outcome.group_parts', { count: op.parts.filter((x) => x.state !== 'confirmed').length })}</span>}
              {s.paths?.length ? <span class="story-facts">{s.paths.map((x, j) => pathText(x, j + 1)).join(' · ')}</span> : null}
              {hiddenNote(s.note) ? <span class="story-facts">{t('run.message_hidden')}</span> : s.note && technical.value && <span class="story-facts">{s.note}</span>}
            </div>
          </li>
        );
      })}
      <li>
        <span class="story-icon">
          <Icon name={trace.result === 'finished' ? 'check' : trace.result === 'running' ? 'clock' : 'warn'} size={16} />
        </span>
        <div>
          <b>{t(`result.${trace.result}`)}</b>
          {took !== null && ` · ${t('run.took', { time: duration(took) })}`}
          {stoppedBy(trace, named) && ` · ${stoppedBy(trace, named)}`}
        </div>
      </li>
    </ol>
  );
}

export function RunsPage({ params }: { params: { type: string; id: string } }) {
  const type = params.type as AutomationType;
  const [doc, setDoc] = useState<Doc | null>(null);
  /** Whether the rule does not fire while energy is off, as the core says. */
  const [energyOff, setEnergyOff] = useState(false);
  const [traces, setTraces] = useState<Trace[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  // `?run=` opens one run's story: the one a device's activity says caused it.
  const want = new URLSearchParams(location.search).get('run');
  useTopics('rules', 'devices', 'places');
  const load = () =>
    api.traces(type, params.id).then(setTraces, (e) => {
      setTraces([]);
      setError(errorText(e));
    });
  useEffect(() => {
    void loadKnown();
    api.automationOne(type, params.id).then(
      (e) => {
        setDoc(e.document as unknown as Doc);
        setEnergyOff(!!e.state?.energy_off);
      },
      (e) => setError(errorText(e)),
    );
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
  }, [type, params.id]);
  const found = !want || (traces ?? []).some((x) => x.run === want);
  useEffect(() => {
    if (want && traces?.some((x) => x.run === want)) document.getElementById(`run-${want}`)?.scrollIntoView({ block: 'start' });
  }, [want, traces === null, doc === null]);
  return (
    <div class="page">
      <PageHead
        title={doc?.name ?? t('automation.runs')}
        sub={t('run.intro')}
        back={`/automation/${type}`}
        actions={
          <LinkButton href={`/automation/${type}/${params.id}`} icon="pencil" size="sm">
            {t('common.edit')}
          </LinkButton>
        }
      />
      {error && <p class="field-error">{error}</p>}
      {energyOff && !energyOn.value && (
        <p class="muted small" role="status">
          {t('automation.energy_off')}
        </p>
      )}
      {traces === null || !doc ? (
        <div aria-busy="true" />
      ) : !traces.length ? (
        <Empty icon="history" title={t('run.none')}>
          {t('run.none_text')}
        </Empty>
      ) : (
        <div class="stack">
          {!found && <p class="muted small">{t('run.not_kept')}</p>}
          {traces.map((tr, i) => (
            <details class="card run" open={want && found ? tr.run === want : i === 0} key={tr.run} id={`run-${tr.run}`}>
              <summary>
                <span class="num">{dateTime(tr.started)}</span> <Pill tone={TONE[tr.result] ?? 'neutral'}>{t(`result.${tr.result}`)}</Pill> {tr.dry && <Pill tone="info">{t('run.dry')}</Pill>}{' '}
                <span class="muted small">{runLine(tr, doc.when as { id?: string; kind?: string }[] | undefined, named)}</span>
                {tr.result === 'running' && mayRun() && (type === 'rules' || type === 'routines') && (
                  <Button
                    size="sm"
                    variant="quiet"
                    icon="stop"
                    onClick={(e) => {
                      e.preventDefault();
                      void stopRuns(type, params.id, tr.run);
                    }}
                  >
                    {t('run.stop')}
                  </Button>
                )}
              </summary>
              <Story trace={tr} doc={doc} />
            </details>
          ))}
        </div>
      )}
    </div>
  );
}
