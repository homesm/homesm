// A document's run mode, a rule's cooldown, whether quiet hours hold a rule
// back, and a routine's parameters, set in Advanced: loaded when first shown.
import { useLocation } from 'wouter-preact';
import { api } from '../api/client';
import { Icon } from '../kit/icons';
import { confirm } from '../kit/dialog';
import { IconButton, Pill, SelectField, SwitchRow } from '../kit/kit';
import { errorText } from '../state/errors';
import { toast } from '../state/toasts';
import { pick } from './pick';
import { compare, isoText } from '../text/format';
import { t } from '../text/t';
import type { Doc, Node } from './doc';
import { dirty, doc, edit, routines, rules, scenes, start } from './state';

/** A rule's cooldown: its triggers start it at most once in this long. */
export function CooldownChooser() {
  const cd = doc.value.cooldown as string | undefined;
  const choices = ['', 'PT1M', 'PT5M', 'PT10M', 'PT30M', 'PT1H', 'PT3H', 'PT12H', 'P1D'];
  return (
    <SelectField
      label={t('ed.cooldown')}
      hint={t('ed.cooldown_hint')}
      value={cd ?? ''}
      onValue={(v) => edit(['cooldown'], v || undefined)}
      options={[...new Set([...choices, cd ?? ''])].map((k) => ({ value: k, label: k ? isoText(k, 'long') : t('ed.cooldown_none') }))}
    />
  );
}

/** "Not held back by quiet hours": the rule's lights, speakers and notifications go as set at night too. */
export function QuietHoursChooser() {
  return (
    <SwitchRow
      label={t('ed.quiet_ignore')}
      hint={t('ed.quiet_ignore_hint')}
      checked={doc.value.quiet_hours === 'ignore'}
      onChange={(v) => edit(['quiet_hours'], v ? 'ignore' : undefined)}
    />
  );
}

export function ModeChooser() {
  const m = (doc.value.mode as Node | undefined)?.kind ?? 'ignore';
  return (
    <SelectField
      label={t('ed.mode')}
      hint={t(`ed.mode_${m}_hint` as 'ed.mode_ignore_hint')}
      value={m}
      onValue={(v) => edit(['mode'], v === 'ignore' && doc.peek().type === 'rule' ? undefined : { kind: v, ...(v === 'queue' || v === 'parallel' ? { max: 10 } : {}) })}
      options={['ignore', 'restart', 'queue', 'parallel'].map((k) => ({ value: k, label: t(`ed.mode_${k}` as 'ed.mode_ignore') }))}
    />
  );
}

export function Parameters() {
  const list = (doc.value.parameters as Node[]) ?? [];
  const add = async () => {
    const name = await pick<string>({ kind: 'text', title: t('ed.param_name'), test: (x) => (/^[a-z][a-z0-9_]{0,31}$/.test(x) ? null : t('ed.variable_rule')) });
    if (!name) return;
    const type = await pick<string>({ kind: 'list', title: t('ed.param_type'), items: ['duration', 'number', 'boolean', 'text', 'time_of_day'].map((x) => ({ label: t(`ed.type_${x}` as 'ed.type_text'), data: x })) });
    if (!type) return;
    const title = await pick<string>({ kind: 'text', title: t('ed.param_title'), value: name.replace(/_/g, ' ') });
    edit(['parameters'], [...list, { name, type, ...(title ? { title } : {}) }]);
  };
  return (
    <div class="stack-sm">
      {list.map((p, i) => (
        <div class="cluster" key={p.name}>
          <span class="said">${p.name}</span>
          <span>{p.title}</span>
          <Pill>{t(`ed.type_${p.type}` as 'ed.type_text')}</Pill>
          <IconButton icon="trash" size="sm" label={t('common.remove')} onClick={() => edit(['parameters'], list.filter((_, j) => j !== i))} />
        </div>
      ))}
      <button type="button" class="add-card" onClick={add}>
        <Icon name="plus" size={16} />
        {t('ed.add_param')}
      </button>
    </div>
  );
}

/** A document's labels: chosen from those the home's documents use, or a new one. */
export function LabelsChooser() {
  const mine = (doc.value.labels as string[] | undefined) ?? [];
  const add = async () => {
    const known = [...new Set([...rules.value, ...routines.value, ...scenes.value].flatMap((x) => (x.labels as string[] | undefined) ?? []))].filter((l) => !mine.includes(l)).sort(compare);
    const NEW = '\u0000';
    const v = known.length ? await pick<string>({ kind: 'list', title: t('ed.label_add'), items: [...known.map((l) => ({ label: l, data: l })), { label: t('ed.label_new'), data: NEW }] }) : NEW;
    if (!v) return;
    const l = v === NEW ? await pick<string>({ kind: 'text', title: t('ed.label_new'), test: (x) => (x.trim().length >= 1 && x.trim().length <= 32 ? null : t('ed.label_rule')) }) : v;
    if (l && !mine.some((m) => m.toLowerCase() === l.trim().toLowerCase())) edit(['labels'], [...mine, l.trim()]);
  };
  return (
    <div class="stack-sm">
      <h2 class="ed-section">{t('ed.labels')}</h2>
      <p class="muted small">{t('ed.labels_hint')}</p>
      <div class="cluster">
        {mine.map((l) => (
          <span class="cluster" key={l}>
            <Pill icon="hash">{l}</Pill>
            <IconButton icon="x" size="sm" label={t('common.remove')} onClick={() => edit(['labels'], mine.length > 1 ? mine.filter((x) => x !== l) : undefined)} />
          </span>
        ))}
        {mine.length < 8 && (
          <button type="button" class="add-card" onClick={add}>
            <Icon name="plus" size={16} />
            {t('ed.label_add')}
          </button>
        )}
      </div>
    </div>
  );
}

/** A rule made from a recipe that has changed: made again from it with its answers, or more answers asked for first. */
export function RecipeUpdate({ state }: { state: string }) {
  const [, go] = useLocation();
  const run = async () => {
    const d = doc.peek();
    if (state === 'needs_answers') return go(`/automation/recipes/${d.recipe}?update=${d.id}`);
    if (!(await confirm({ title: t('ed.recipe_update_title'), text: dirty.peek() ? t('ed.recipe_update_unsaved') : t('ed.recipe_update_text'), yes: t('ed.recipe_update_yes') }))) return;
    try {
      const e = await api.useRecipe(d.recipe as string, { name: d.name, id: d.id, answers: (d.recipe_answers as Record<string, unknown>) ?? {}, update: true });
      start(e.document as unknown as Doc);
      toast({ tone: 'ok', text: t('ed.recipe_updated') });
      window.location.reload();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  return (
    <button type="button" class="pill tone-accent" onClick={run}>
      {t(state === 'needs_answers' ? 'ed.recipe_changed_more' : 'ed.recipe_changed')}
    </button>
  );
}
