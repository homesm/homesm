// An AI model's page (a part with language_model, such as Claude from the
// online services module), loaded when the page first shows one: a box to
// try a question, its answer, and what was used today. The question goes
// on the one command path as `ask`, with the person as its cause; the
// answer is the part's value `answer`, which comes just before the outcome.
// Only the question leaves the home, and each one is billed to the
// account of the model's key. MCP servers the person sees may be ticked:
// the model may then call their tools before it answers (the core refuses
// a server the person may not control).
import { useEffect, useState } from 'preact/hooks';
import { api } from '../api/client';
import type { Device, Operation, Part } from '../api/types';
import { Button, SwitchRow } from '../kit/kit';
import { shown } from '../state/commands';
import { errorText } from '../state/errors';
import { devices, onOperation, upsertOperation } from '../state/live';
import { quantity } from '../text/format';
import { t } from '../text/t';

interface P {
  device: Device;
  part: Part;
}

const CAP = 'language_model';
const MCP = 'mcp_tools';
const MAX = 4000;
/** MCP servers one question may use. */
const MAX_SERVERS = 4;
/** The longest the page waits for an answer before it asks how the question went. */
const WAIT_MS = 65_000;
const FINAL = new Set(['confirmed', 'sent', 'failed', 'unknown', 'cancelled', 'done']);

interface Asked {
  op: string;
  at: number;
  state: string;
  error?: string;
}

export function AiBox({ device, part }: P) {
  const [q, setQ] = useState('');
  const [asked, setAsked] = useState<Asked | null>(null);
  const [tools, setTools] = useState<string[]>([]);
  const servers = (devices.value ?? []).filter((d) => d.module === device.module && d.parts.some((p) => p.capabilities.some((c) => c.capability === MCP)));
  const toggle = (id: string, on: boolean) => setTools((now) => (on ? [...now.filter((x) => x !== id), id].slice(0, MAX_SERVERS) : now.filter((x) => x !== id)));
  const val = (v: string) => shown(device.id, part.id, CAP, v);
  const num = (v: string) => {
    const x = val(v).data;
    return typeof x === 'number' ? quantity(x, 'count', 0) : '–';
  };

  // The outcome of the question asked, as the event connection brings it.
  useEffect(() => {
    if (!asked || FINAL.has(asked.state)) return;
    const end = (op: Operation) => setAsked((a) => (a && a.op === op.id ? { ...a, state: op.state, error: op.error ?? op.evidence ?? undefined } : a));
    const off = onOperation((op) => {
      if (op.id === asked.op && FINAL.has(op.state)) end(op);
    });
    const timer = setTimeout(async () => {
      try {
        const op = await api.operation(asked.op);
        upsertOperation(op);
        end(FINAL.has(op.state) ? op : { ...op, state: 'unknown' });
      } catch {
        setAsked((a) => (a ? { ...a, state: 'unknown' } : a));
      }
    }, WAIT_MS);
    return () => {
      off();
      clearTimeout(timer);
    };
  }, [asked?.op, asked?.state]);

  const ask = async () => {
    const prompt = q.trim();
    if (!prompt) return;
    const at = Date.now();
    setAsked({ op: '', at, state: 'sending' });
    try {
      const used = tools.filter((id) => servers.some((s) => s.id === id));
      const args: Record<string, unknown> = used.length ? { prompt, tools: used.join(',') } : { prompt };
      const op = upsertOperation(await api.command(device.id, { part: part.id, capability: CAP, command: 'ask', args }));
      setAsked({ op: op.id, at, state: op.state, error: op.error ?? undefined });
    } catch (e) {
      setAsked({ op: '', at, state: 'failed', error: errorText(e) });
    }
  };

  const waiting = !!asked && !FINAL.has(asked.state);
  const answer = val('answer').reading;
  const fresh = asked?.state === 'confirmed' && answer && Date.parse(answer.at) >= asked.at - 1000 && typeof answer.data === 'string';
  const model = val('model').data;
  return (
    <div class="stack-sm">
      <div class="field">
        <label class="field-label" for={`ai-q-${device.id}`}>
          {t('ai.try')}
        </label>
        <textarea id={`ai-q-${device.id}`} class="input" rows={3} maxLength={MAX} value={q} onInput={(e) => setQ((e.target as HTMLTextAreaElement).value)} />
        <p class="field-hint">{t('ai.try_hint')}</p>
      </div>
      {servers.length > 0 && (
        <div class="field">
          <span class="field-label">{t('ai.tools')}</span>
          {servers.map((s) => (
            <SwitchRow key={s.id} label={s.name} checked={tools.includes(s.id)} disabled={!tools.includes(s.id) && tools.length >= MAX_SERVERS} onChange={(on) => toggle(s.id, on)} />
          ))}
          <p class="field-hint">{t('ai.tools_hint')}</p>
        </div>
      )}
      <div class="action-row">
        <Button icon="sparkles" size="sm" variant="primary" disabled={!q.trim() || waiting} onClick={() => void ask()}>
          {waiting ? t('ai.asking') : t('command.language_model.ask')}
        </Button>
      </div>
      {asked && !waiting && (
        <p class={asked.state === 'confirmed' ? 'control-state' : 'muted'} role="status">
          {asked.state === 'confirmed' ? (fresh ? (answer.data as string) : t('ai.answered')) : t('ai.no_answer', { why: asked.error ?? t('ai.no_reason') })}
        </p>
      )}
      <p class="muted small">
        {t('ai.usage', { requests: num('requests_today'), limit: num('daily_limit'), input: num('input_tokens_today'), output: num('output_tokens_today') })}
        {typeof model === 'string' && model ? ` · ${model}` : ''}
      </p>
    </div>
  );
}
