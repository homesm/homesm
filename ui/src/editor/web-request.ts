// The step "Send a web request" (`web_request`), loaded when one is first
// added or changed: which web service (a part with web_request, set up in
// the messages module with its address and secret header), the method, the
// address after the service's own, headers, the body with values of the
// home in it and its type, and the name the answer is kept under.
import { t } from '../text/t';
import { toast } from '../state/toasts';
import { EMPTY, get, isEmpty, newId, type Node, type Path } from './doc';
import { allParts, partChoice, valueChoices } from './home';
import { pick } from './pick';
import { textParts, toTextParts } from './say';
import { doc, edit, variables } from './state';
import { printRef } from './text';

export const WEB = 'web_request';
export const METHODS = ['GET', 'POST', 'PUT', 'PATCH', 'DELETE'] as const;
const TYPES = ['application/json', 'text/plain', 'application/x-www-form-urlencoded'] as const;

function services() {
  return allParts((p) => p.capabilities.some((c) => c.capability === WEB)).map(({ device, part }) => partChoice(device, part));
}

function freeName(base: string): string {
  const used = new Set(variables.peek());
  let n = base;
  for (let k = 2; used.has(n); k++) n = `${base}_${k}`;
  return n;
}

/** A new step: no service yet, a POST with an empty body, its answer kept under a free name. */
export function newWebRequest(): Node[] {
  return [{ id: newId(doc.peek(), 'request'), do: 'web_request', service: EMPTY, method: 'POST', path: [{ text: '/' }], body: [{ text: '{}' }], into: freeName('reply') }];
}

/** Right after the step is added: the service, the method, the address and the body. */
export async function settleWebRequest(p: Path) {
  if (!(await askService(p))) return;
  await askMethod(p);
  await askPath(p);
  const s = get(doc.peek(), p) as Node;
  if (s.method !== 'GET' && s.method !== 'DELETE') await askBody(p);
}

export async function askService(p: Path): Promise<boolean> {
  const items = services();
  if (!items.length) {
    toast({ tone: 'info', text: t('ed.web_none') });
    return false;
  }
  const s = get(doc.peek(), p) as Node;
  const v = items.length === 1 && isEmpty(s.service) ? items[0]!.data : await pick({ kind: 'list', title: t('ed.which_web'), items, current: s.service });
  if (v) edit([...p, 'service'], v);
  return !!v;
}

export async function askMethod(p: Path) {
  const s = get(doc.peek(), p) as Node;
  const v = await pick<string>({ kind: 'list', title: t('ed.web_method'), items: METHODS.map((m) => ({ label: m, data: m })), current: s.method });
  if (!v) return;
  edit([...p, 'method'], v);
  if (v === 'GET' || v === 'DELETE') edit([...p, 'body'], undefined);
}

/** Text with values in braces, as text parts; `title` and `hint` say what it is. */
async function askText(p: Path, field: string, title: string, hint: string, value: string, required: boolean) {
  const { parseExprText: pe } = await import('./parse');
  const check = (x: string) => {
    if (required && !x.trim()) return t('flow.required');
    const r = toTextParts(x, pe);
    return 'error' in r ? r.error : null;
  };
  const values = valueChoices(() => true).map((c) => ({ label: c.group ? `${c.group} · ${c.label}` : c.label, text: `{${printRef(c.data as Node)}}` }));
  const v = await pick<string>({ kind: 'text', title, value, multiline: field === 'body', hint, test: check, values });
  if (v === undefined) return;
  if (!v.trim() && !required) return edit([...p, field], undefined);
  const parts = toTextParts(v, pe);
  if (!('error' in parts)) edit([...p, field], parts);
}

export async function askPath(p: Path) {
  const s = get(doc.peek(), p) as Node;
  await askText(p, 'path', t('ed.web_path_title'), t('ed.web_path_hint'), textParts(s.path) || '/', false);
}

export async function askBody(p: Path) {
  const s = get(doc.peek(), p) as Node;
  await askText(p, 'body', t('ed.web_body_title'), t('ed.web_body_hint'), textParts(s.body), false);
}

export async function askType(p: Path) {
  const s = get(doc.peek(), p) as Node;
  const v = await pick<string>({ kind: 'list', title: t('ed.web_type'), items: TYPES.map((x) => ({ label: t(`ed.web_type_${x.split('/')[1]!.replace(/[^a-z]/g, '_')}` as never), data: x })), current: s.content_type ?? TYPES[0] });
  if (v) edit([...p, 'content_type'], v === TYPES[0] ? undefined : v);
}

/** A header: its name, then its value with values in braces. */
export async function askHeader(p: Path, i?: number) {
  const s = get(doc.peek(), p) as Node;
  const list = ((s.headers as Node[] | undefined) ?? []).slice();
  const old = i === undefined ? undefined : list[i];
  const name = await pick<string>({ kind: 'text', title: t('ed.web_header_name'), value: old?.name ?? '', test: (x) => (/^[A-Za-z0-9-]{1,64}$/.test(x) && !['host', 'content-type', 'content-length', 'connection', 'transfer-encoding'].includes(x.toLowerCase()) ? null : t('ed.web_header_rule')) });
  if (!name) return;
  const { parseExprText: pe } = await import('./parse');
  const value = await pick<string>({ kind: 'text', title: t('ed.web_header_value'), value: old ? textParts(old.value) : '', test: (x) => (x.trim() ? (('error' in toTextParts(x, pe)) ? t('flow.required') : null) : t('flow.required')) });
  if (!value) return;
  const parts = toTextParts(value, pe);
  if ('error' in parts) return;
  const h = { name, value: parts };
  if (i === undefined) list.push(h);
  else list[i] = h;
  edit([...p, 'headers'], list);
}

export function dropHeaders(p: Path) {
  edit([...p, 'headers'], undefined);
}

export async function askName(p: Path, on: boolean) {
  if (!on) return edit([...p, 'into'], undefined);
  const s = get(doc.peek(), p) as Node;
  const v = await pick<string>({ kind: 'text', title: t('ed.variable_name'), value: s.into ?? freeName('reply'), test: (x) => (/^[a-z][a-z0-9_]{0,31}$/.test(x) ? null : t('ed.variable_rule')) });
  if (v) edit([...p, 'into'], v);
}

/** How long the run waits for the answer: 10 s unless chosen, at most 60 s. */
export async function askTimeout(p: Path) {
  const s = get(doc.peek(), p) as Node;
  const v = await pick<string>({ kind: 'duration', title: t('ed.web_wait_title'), value: (s.timeout as string | undefined) ?? 'PT10S' });
  if (v) edit([...p, 'timeout'], v === 'PT10S' ? undefined : v);
}
