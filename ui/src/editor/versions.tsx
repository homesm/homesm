// Versions (a chunk of its own, loaded on "Versions"): the saved versions of
// a rule, routine or scene from the record of changes, and what differs
// between one of them and the one being edited, in sentences: triggers,
// conditions and steps added, removed or changed, and its settings. A
// version can be opened in the editor, to save it back.
import { useEffect, useState } from 'preact/hooks';
import { api } from '../api/client';
import type { Change } from '../api/types';
import { Button, Card, IconButton, Pill } from '../kit/kit';
import { errorText } from '../state/errors';
import { dateTime } from '../text/format';
import { t } from '../text/t';
import type { Doc, Node, Path } from './doc';
import { condParts, plain, stepParts, triggerParts } from './say';
import { replace } from './state';

type Line = { kind: 'added' | 'removed' | 'changed'; text: string; was?: string };

const LISTS = ['then', 'steps', 'else', 'timed_out', 'failed'] as const;

/** Every step with its path, by id. */
function stepsById(d: Node): Map<string, { s: Node; p: Path }> {
  const out = new Map<string, { s: Node; p: Path }>();
  const walk = (list: unknown, p: Path) => {
    if (!Array.isArray(list)) return;
    list.forEach((s: Node, i) => {
      if (!s || typeof s !== 'object') return;
      const at = [...p, i];
      if (typeof s.id === 'string') out.set(s.id, { s, p: at });
      for (const k of LISTS) walk(s[k], [...at, k]);
      walk((s.reminder as Node | undefined)?.steps, [...at, 'reminder', 'steps']);
      ((s.branches as unknown[] | undefined) ?? []).forEach((b, j) => (Array.isArray(b) ? walk(b, [...at, 'branches', j]) : walk((b as Node).then, [...at, 'branches', j, 'then'])));
    });
  };
  walk(d.then, ['then']);
  walk(d.steps, ['steps']);
  return out;
}

/** A step as it reads on its card, without the steps inside it. */
function own(s: Node): string {
  const x: Node = { ...s };
  for (const k of [...LISTS, 'branches', 'reminder']) delete x[k];
  return JSON.stringify(x);
}

const say = (f: () => string) => {
  try {
    return f();
  } catch {
    return '…';
  }
};

/** What differs from `old` to `now`, in sentences. */
export function differences(old: Node, now: Node): Line[] {
  const out: Line[] = [];
  // Settings
  const setting = (key: string, label: string, text: (v: unknown) => string) => {
    if (JSON.stringify(old[key] ?? null) !== JSON.stringify(now[key] ?? null))
      out.push({ kind: 'changed', text: `${label}: ${text(now[key])}`, was: `${label}: ${text(old[key])}` });
  };
  const plainValue = (v: unknown) => (v === undefined || v === null || v === '' ? t('versions.none') : typeof v === 'string' ? v : Array.isArray(v) ? v.join(', ') : typeof v === 'boolean' ? t(v ? 'common.on' : 'common.off') : JSON.stringify(v));
  setting('name', t('versions.name'), plainValue);
  setting('enabled', t('ed.enabled'), (v) => plainValue(v !== false));
  setting('labels', t('automation.labels'), plainValue);
  setting('description', t('ed.description'), plainValue);
  setting('mode', t('versions.mode'), plainValue);
  setting('cooldown', t('versions.cooldown'), plainValue);
  // Triggers, by id
  const trig = (d: Node) => new Map(((d.when as Node[] | undefined) ?? []).map((x, i) => [String(x.id ?? i), { x, i }]));
  const ot = trig(old);
  const nt = trig(now);
  for (const [id, { x, i }] of nt) {
    const o = ot.get(id);
    if (!o) out.push({ kind: 'added', text: say(() => plain(triggerParts(x, ['when', i]))) });
    else if (JSON.stringify(o.x) !== JSON.stringify(x)) out.push({ kind: 'changed', text: say(() => plain(triggerParts(x, ['when', i]))), was: say(() => plain(triggerParts(o.x, ['when', o.i]))) });
  }
  for (const [id, { x, i }] of ot) if (!nt.has(id)) out.push({ kind: 'removed', text: say(() => plain(triggerParts(x, ['when', i]))) });
  // Conditions, as a whole
  if (JSON.stringify(old.if ?? null) !== JSON.stringify(now.if ?? null)) {
    const c = (d: Node) => (d.if ? say(() => plain(condParts(d.if as Node, ['if']))) : t('versions.no_conditions'));
    out.push({ kind: 'changed', text: `${t('versions.conditions')}: ${c(now)}`, was: `${t('versions.conditions')}: ${c(old)}` });
  }
  // Steps, by id
  const os = stepsById(old);
  const ns = stepsById(now);
  for (const [id, { s, p }] of ns) {
    const o = os.get(id);
    if (!o) out.push({ kind: 'added', text: say(() => plain(stepParts(s, p))) });
    else if (own(o.s) !== own(s)) out.push({ kind: 'changed', text: say(() => plain(stepParts(s, p))), was: say(() => plain(stepParts(o.s, o.p))) });
  }
  for (const [id, { s, p }] of os) if (!ns.has(id)) out.push({ kind: 'removed', text: say(() => plain(stepParts(s, p))) });
  return out;
}

export function VersionsCard({ kind, id, current, onClose }: { kind: string; id: string; current: Doc; onClose: () => void }) {
  const [list, setList] = useState<Change[] | null>(null);
  const [error, setError] = useState('');
  const [picked, setPicked] = useState<Change | null>(null);
  const [loading, setLoading] = useState('');
  // The list names the changes; a change's versions come with it alone.
  const pick = (c: Change) => {
    if (picked?.id === c.id) return setPicked(null);
    setLoading(c.id);
    api.change(c.id).then(
      (full) => (setPicked(full), setLoading('')),
      (e) => (setError(errorText(e)), setLoading('')),
    );
  };
  useEffect(() => {
    api.changes({ subject: id, limit: 50 }).then(
      (p) => setList(p.entries.filter((c) => c.subject.kind === kind && !c.what.endsWith('.removed'))),
      (e) => {
        setList([]);
        setError(errorText(e));
      },
    );
  }, [kind, id]);
  const lines = picked?.after ? differences(picked.after as unknown as Node, current as unknown as Node) : [];
  return (
    <Card title={t('versions.title')} actions={<IconButton icon="x" size="sm" label={t('common.close')} onClick={onClose} />}>
      {error && <p class="field-error">{error}</p>}
      {list === null ? (
        <div aria-busy="true" />
      ) : !list.length ? (
        <p class="muted small">{t('versions.none_kept')}</p>
      ) : (
        <div class="stack-sm">
          <p class="muted small">{t('versions.intro')}</p>
          <ol class="versions">
            {list.map((c, i) => (
              <li key={c.id}>
                <button type="button" class="chip" aria-pressed={picked?.id === c.id} aria-busy={loading === c.id || undefined} onClick={() => pick(c)}>
                  <span class="num">{dateTime(c.at)}</span>
                  {c.by_name && <span class="muted"> · {c.by_name}</span>}
                  {i === 0 && <span class="muted"> · {t('versions.latest')}</span>}
                </button>
              </li>
            ))}
          </ol>
          {picked && !picked.after && <p class="muted small">{t('versions.not_kept')}</p>}
          {picked?.after && (
            <div class="stack-sm">
              {!lines.length ? (
                <p class="muted small">{t('versions.same')}</p>
              ) : (
                <>
                  <p class="small">{t('versions.since', { when: dateTime(picked.at) })}</p>
                  <ul class="version-diff">
                    {lines.map((l, n) => (
                      <li key={n}>
                        <Pill tone={l.kind === 'added' ? 'ok' : l.kind === 'removed' ? 'danger' : 'info'}>{t(`versions.${l.kind}` as 'versions.added')}</Pill> {l.text}
                        {l.was && <div class="muted small">{t('versions.was', { text: l.was })}</div>}
                      </li>
                    ))}
                  </ul>
                </>
              )}
              <div>
                <Button size="sm" icon="history" onClick={() => (replace(picked.after as unknown as Doc), onClose())}>
                  {t('versions.open')}
                </Button>
              </div>
            </div>
          )}
        </div>
      )}
    </Card>
  );
}
