// The step "Ask the AI" (`ask_ai`), loaded when one is first added or
// changed: which AI model (a part with language_model, such as Claude from
// the online services module), the question with values of the home in it,
// at most how many words the answer has, and the name the answer is kept
// under for the steps after it, and the MCP servers whose tools the model
// may call. Only what the question says leaves the home.
import { devices } from '../state/live';
import { quantity } from '../text/format';
import { t } from '../text/t';
import { toast } from '../state/toasts';
import { EMPTY, get, isEmpty, newId, type Node, type Path } from './doc';
import { allParts, partChoice, roomOf, valueChoices, type Choice } from './home';
import { pick } from './pick';
import { textParts, toTextParts } from './say';
import { doc, edit, variables } from './state';
import { printRef } from './text';

export const AI = 'language_model';
/** The longest question, with its values filled in, and the most words an answer is asked for. */
const MAX_PROMPT = 4000;
const MAX_WORDS = 300;
/** An MCP server's capability, and how many one question may use. */
export const MCP = 'mcp_tools';
const MAX_SERVERS = 4;

/** The home's MCP servers, as a picker lists them. */
export function servers(): Choice<string>[] {
  return (devices.value ?? [])
    .filter((d) => d.parts.some((p) => p.capabilities.some((c) => c.capability === MCP)))
    .map((d) => ({ label: d.name, sub: roomOf(d), data: d.id, icon: 'plug' }));
}

/** The home's AI models, as a picker lists them. */
function models() {
  return allParts((p) => p.capabilities.some((c) => c.capability === AI)).map(({ device, part }) => partChoice(device, part));
}

/** A name for the answer that no other variable has. */
function freeName(base: string): string {
  const used = new Set(variables.peek());
  let n = base;
  for (let k = 2; used.has(n); k++) n = `${base}_${k}`;
  return n;
}

/** A new step: no model yet, an empty question, its answer kept under a free name. */
export function newAskAi(): Node[] {
  return [{ id: newId(doc.peek(), 'ask'), do: 'ask_ai', ai: EMPTY, prompt: [{ text: '' }], into: freeName('answer') }];
}

/** Right after the step is added: the model (asked only when there are several), then the question. */
export async function settleAskAi(p: Path) {
  if (!(await askModel(p))) return;
  await askPrompt(p);
}

/** Which AI model answers; there is none until one is added in the online services module. */
export async function askModel(p: Path): Promise<boolean> {
  const items = models();
  if (!items.length) {
    toast({ tone: 'info', text: t('ed.ai_none') });
    return false;
  }
  const s = get(doc.peek(), p) as Node;
  const v = items.length === 1 && isEmpty(s.ai) ? items[0]!.data : await pick({ kind: 'list', title: t('ed.which_ai'), items, current: s.ai });
  if (v) edit([...p, 'ai'], v);
  return !!v;
}

/** The question, as text with values in braces. */
export async function askPrompt(p: Path) {
  const { parseExprText: pe } = await import('./parse');
  const s = get(doc.peek(), p) as Node;
  const check = (x: string) => {
    if (!x.trim()) return t('flow.required');
    if (x.length > MAX_PROMPT) return t('ed.ai_too_long', { max: quantity(MAX_PROMPT, 'count', 0) });
    const r = toTextParts(x, pe);
    return 'error' in r ? r.error : null;
  };
  const values = valueChoices(() => true).map((c) => ({ label: c.group ? `${c.group} · ${c.label}` : c.label, text: `{${printRef(c.data as Node)}}` }));
  const v = await pick<string>({ kind: 'text', title: t('ed.ai_question_title'), value: textParts(s.prompt), multiline: true, hint: t('ed.ai_question_hint'), test: check, values });
  if (v === undefined) return;
  const parts = toTextParts(v, pe);
  if (!('error' in parts)) edit([...p, 'prompt'], parts);
}

/** At most how many words, or as many as it takes. */
export async function askWords(p: Path, on: boolean) {
  if (!on) return edit([...p, 'max_words'], undefined);
  const s = get(doc.peek(), p) as Node;
  const v = await pick<Node>({ kind: 'number', title: t('ed.ai_words_title'), value: (s.max_words as number | undefined) ?? 30, min: 1, max: MAX_WORDS, integer: true });
  if (v) edit([...p, 'max_words'], v.number);
}

/** Uses, or no longer uses, the tools of one MCP server. */
export async function askTools(p: Path) {
  const items = servers();
  if (!items.length) {
    toast({ tone: 'info', text: t('ed.ai_no_servers') });
    return;
  }
  const s = get(doc.peek(), p) as Node;
  const now = (s.tools as string[] | undefined) ?? [];
  const shown = items.map((i) => (now.includes(i.data) ? { ...i, label: t('ed.ai_tools_used', { name: i.label }) } : i));
  const v = await pick<string>({ kind: 'list', title: t('ed.ai_tools_title'), items: shown });
  if (!v) return;
  if (!now.includes(v) && now.length >= MAX_SERVERS) {
    toast({ tone: 'info', text: t('ed.ai_tools_most', { count: MAX_SERVERS }) });
    return;
  }
  const next = now.includes(v) ? now.filter((x) => x !== v) : [...now, v];
  edit([...p, 'tools'], next.length ? next : undefined);
}

/** The name the answer is kept under. */
export async function askName(p: Path) {
  const s = get(doc.peek(), p) as Node;
  const v = await pick<string>({ kind: 'text', title: t('ed.variable_name'), value: s.into, test: (x) => (/^[a-z][a-z0-9_]{0,31}$/.test(x) ? null : t('ed.variable_rule')) });
  if (v) edit([...p, 'into'], v);
}

/** How long the run waits for the answer: 30 s unless chosen, at most 60 s. */
export async function askTimeout(p: Path) {
  const s = get(doc.peek(), p) as Node;
  const v = await pick<string>({ kind: 'duration', title: t('ed.ai_wait_title'), value: (s.timeout as string | undefined) ?? 'PT30S' });
  if (v) edit([...p, 'timeout'], v === 'PT30S' ? undefined : v);
}
