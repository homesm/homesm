// A rule's variables: what it remembers while it runs. Each with its kind,
// its start value and how often the rule uses it; added, changed and removed
// here, in Advanced and in Flow alike.
import './variables.css';
import { Icon } from '../kit/icons';
import { Button } from '../kit/kit';
import { t, type Key } from '../text/t';
import { removeAt, insertAt, type Node } from './doc';
import { pick } from './pick';
import { askLiteral } from './say';
import { literalText } from './home';
import { doc, edit, replace } from './state';

const KINDS = ['number', 'integer', 'boolean', 'text', 'duration', 'time_of_day'] as const;

/** How often the document uses variable `name`: reads and sets. */
export function usesOf(d: Node, name: string): number {
  const s = JSON.stringify([d.if, d.then, d.steps, d.when]);
  return (s.match(new RegExp(`"(var|variable|answer_into)":"${name}"`, 'g')) ?? []).length;
}

/** Asks for a new variable's name and kind, and adds it. */
export async function addVariable(): Promise<string | undefined> {
  const list = (doc.peek().variables as Node[]) ?? [];
  const name = await pick<string>({
    kind: 'text',
    title: t('ed.var_name'),
    value: '',
    test: (x) => (!/^[a-z][a-z0-9_]{0,31}$/.test(x) ? t('ed.var_name_rule') : list.some((v) => v.name === x) ? t('ed.var_name_taken') : null),
  });
  if (!name) return undefined;
  const type = await pick<string>({ kind: 'list', title: t('ed.var_kind'), items: KINDS.map((k) => ({ label: t(`ed.vt_${k}` as Key), data: k })) });
  if (!type) return undefined;
  const initial = type === 'boolean' ? { bool: false } : type === 'text' ? { text: '' } : type === 'duration' ? { duration: 'PT0S' } : type === 'time_of_day' ? { time_of_day: '00:00' } : { number: 0 };
  replace(insertAt(doc.peek(), ['variables'], list.length, { name, type, initial }));
  return name;
}

export function Variables() {
  const d = doc.value;
  const list = (d.variables as Node[]) ?? [];
  return (
    <div class="ecards vars">
      {list.length === 0 && <p class="muted small">{t('ed.variables_empty')}</p>}
      {list.map((v, i) => {
        const n = usesOf(d, v.name as string);
        return (
          <div class="var-row" key={v.name as string}>
            <span class="var-name">${v.name as string}</span>
            <span class="muted small">{t(`ed.vt_${v.type}` as Key)}</span>
            <button
              type="button"
              class="blank"
              onClick={() => void askLiteral(['variables', i, 'initial'], { type: v.type as string, unit: v.unit as string | undefined } as never, undefined, t('ed.var_start_title', { name: v.name as string }))}
            >
              {t('ed.var_start', { value: v.initial ? literalText(v.initial as never) : '—' })}
            </button>
            <button
              type="button"
              class="blank"
              onClick={async () => {
                const x = await pick<string>({ kind: 'text', title: t('ed.var_title'), value: (v.title as string | undefined) ?? '' });
                if (x !== undefined) edit(['variables', i, 'title'], x.trim() ? x.trim() : undefined);
              }}
            >
              {(v.title as string | undefined) ?? t('ed.var_add_title')}
            </button>
            <span class="muted small">{n ? t('ed.var_used', { count: n }) : t('ed.var_unused')}</span>
            {n === 0 && (
              <button type="button" class="icon-btn" aria-label={t('ed.var_remove')} title={t('ed.var_remove')} onClick={() => replace(removeAt(doc.peek(), ['variables'], i))}>
                <Icon name="trash" size={14} />
              </button>
            )}
          </div>
        );
      })}
      <div>
        <Button size="sm" icon="plus" onClick={() => void addVariable()}>
          {t('ed.add_variable')}
        </Button>
      </div>
    </div>
  );
}
