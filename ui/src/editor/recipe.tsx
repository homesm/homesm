// Using a recipe: its blanks listed by title, each asked with a picker that
// offers only what fits; the rule shown below with the answers in place.
// Loaded only when a recipe is opened.
import { useEffect, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { api, ApiError } from '../api/client';
import type { Device } from '../api/types';
import { Button, Card, TextField, cx } from '../kit/kit';
import { errorText } from '../state/errors';
import { toast } from '../state/toasts';
import { isoText } from '../text/format';
import { t } from '../text/t';
import { isBlank, slug, type Doc, type Node } from './doc';
import { groupChoices, partChoices, targetName, valueChoices } from './home';
import { pick } from './pick';
import { answers, doc, problems, ruleIds } from './state';
import { RuleCards } from './EditorPage';


function blankAnswerText(b: Node, v: unknown): string {
  if (v === undefined) return t('ed.choose');
  const x = v as Node;
  if (x.place || x.device) return targetName({ device: x.device, part: x.part, place: x.place, kind: x.kind } as never) + (x.capability ? ` · ${x.capability}` : '');
  if (x.duration) return isoText(x.duration);
  if (x.number !== undefined) return `${x.number}${b.unit ? ` ${b.unit}` : ''}`;
  if (x.time_of_day) return x.time_of_day;
  return JSON.stringify(v);
}

async function askBlank(b: Node) {
  let items;
  let v: unknown;
  const cur = answers.peek()[b.id];
  switch (b.type) {
    case 'part':
      items = partChoices(b.capability);
      break;
    case 'group':
      items = [...groupChoices(b.capability).filter((g) => !b.kind || (g.data as Node).kind === b.kind), ...partChoices(b.capability)];
      break;
    case 'value':
      items = valueChoices((_, cap) => !b.capability || cap === b.capability);
      break;
    case 'number':
      v = await pick({ kind: 'number', title: b.title, unit: b.unit, value: (cur as Node)?.number ?? b.default?.number });
      break;
    case 'duration': {
      const d = await pick<string>({ kind: 'duration', title: b.title, value: (cur as Node)?.duration ?? b.default?.duration });
      if (d) v = { duration: d };
      break;
    }
    case 'time_of_day': {
      const d = await pick<string>({ kind: 'time', title: b.title, value: (cur as Node)?.time_of_day });
      if (d) v = { time_of_day: d };
      break;
    }
    default: {
      const s = await pick<string>({ kind: 'text', title: b.title });
      if (s) v = b.type === 'person' ? { person: s } : { option: s };
    }
  }
  const others =
    b.type === 'part' || b.type === 'group'
      ? (l: Device[]) => partChoices(b.capability, false, l)
      : b.type === 'value'
        ? (l: Device[]) => valueChoices((_, cap) => !b.capability || cap === b.capability, l)
        : undefined;
  if (items) v = await pick({ kind: 'list', title: b.title, items, current: cur, empty: t('ed.nothing_fits'), others });
  if (v !== undefined) answers.value = { ...answers.peek(), [b.id]: v };
}

/** The recipe's rule with the answers so far in place of its blanks. */
function filled(rule: Node, ans: Record<string, unknown>): Doc {
  const DURATION_FIELDS = new Set(['for', 'timeout', 'offset', 'transition', 'over', 'wait']);
  const walk = (x: unknown, key?: string): unknown => {
    if (Array.isArray(x)) return x.map((v) => walk(v));
    if (isBlank(x)) {
      const a = ans[x.blank] as Node | undefined;
      if (a === undefined) return x;
      return key && DURATION_FIELDS.has(key) && a.duration ? a.duration : a;
    }
    if (x && typeof x === 'object') return Object.fromEntries(Object.entries(x).map(([k, v]) => [k, walk(v, k)]));
    return x;
  };
  return walk(rule) as Doc;
}

export function RecipeUse({ recipe }: { recipe: Node }) {
  const [, go] = useLocation();
  const [name, setName] = useState(recipe.name as string);
  const [busy, setBusy] = useState(false);
  const blanks = (recipe.blanks as Node[]) ?? [];
  // Made again for a rule made from it before: its answers, and its name.
  const update = new URLSearchParams(window.location.search).get('update');
  useEffect(() => {
    const a: Record<string, unknown> = {};
    for (const b of blanks) if (b.default) a[b.id] = b.default;
    answers.value = a;
    if (update)
      void api.automationOne('rules', update).then((e) => {
        const r = e.document as unknown as Node;
        answers.value = { ...a, ...((r.recipe_answers as Record<string, unknown>) ?? {}) };
        setName(r.name as string);
      });
  }, [recipe.id, update]);
  useEffect(() => {
    doc.value = filled(recipe.rule, answers.value);
  }, [answers.value]);
  const missing = blanks.filter((b) => answers.value[b.id] === undefined);
  const save = async () => {
    setBusy(true);
    try {
      const e = await api.useRecipe(recipe.id, { name: name.trim(), id: update ?? slug(name, ruleIds.peek()), answers: answers.peek(), ...(update ? { update: true } : {}) });
      toast({ tone: 'ok', text: t('ed.saved', { name: name.trim() }) });
      go(`/automation/rules/${(e.document as unknown as Node).id}`, { replace: true });
    } catch (e) {
      if (e instanceof ApiError && e.problems) problems.value = e.problems;
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <div class="stack">
      {recipe.description && <p>{recipe.description}</p>}
      <Card title={t('ed.blanks')}>
        <div class="stack-sm">
          {blanks.map((b) => (
            <div class="blank-row" key={b.id}>
              <span>{b.title}</span>
              <button type="button" class={cx('blank', answers.value[b.id] === undefined && 'is-empty')} onClick={() => askBlank(b)}>
                {blankAnswerText(b, answers.value[b.id])}
              </button>
            </div>
          ))}
        </div>
        <TextField label={t('ed.rule_name')} value={name} onValue={setName} maxLength={60} />
        <div class="form-actions">
          <Button variant="primary" icon="check" busy={busy} disabled={!!missing.length || !name.trim()} onClick={save}>
            {missing.length ? t('ed.fill_blanks', { count: missing.length }) : t('ed.use_recipe')}
          </Button>
        </div>
      </Card>
      <h2 class="ed-section">{t('ed.preview')}</h2>
      <RuleCards />
    </div>
  );
}

