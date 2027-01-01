// Paths side by side: a `parallel` step's paths, its sentence and its two
// pickers, a chunk of its own loaded when a rule first shows such a step. In
// Advanced each path is a lane with its colour, "Path 1" and its count of
// steps; the step reads "At the same time — go on when [every path is done]",
// with the first path or a number of them, and going on before every path
// "[and let the others finish / and stop the others]"; a line under the
// lanes says when the run goes on. The Simple view shows the paths as it
// always has.
import type { ComponentType } from 'preact';
import { t, type Key } from '../text/t';
import { get, set, type Node, type Path } from './doc';
import type { Choice } from './home';
import { pick } from './pick';
import type { Part } from './say';
import { doc, edit, level, replace } from './state';
import './paths.css';

/** How many paths the step waits for before the run goes on: undefined for every one. */
function goOnAfter(s: Node): number | undefined {
  const c = s.continue_after as number | undefined;
  return c && c < (s.branches as Node[][]).length ? c : undefined;
}

const FORMS = {
  blank: ['ed.go_on_all', 'ed.go_on_first', 'ed.go_on_n'],
  line: ['ed.after_paths', 'ed.after_first', 'ed.after_n'],
  add: ['ed.add_after_paths', 'ed.add_after_first', 'ed.add_after_n'],
} satisfies Record<string, Key[]>;

/** "every path is done", "the first path is done", "2 paths are done"; or the same as the line under the lanes, or its "then…". */
function goOnText(form: keyof typeof FORMS, c: number | undefined): string {
  const [all, first, n] = FORMS[form] as [Key, Key, Key];
  return c === undefined ? t(all) : c === 1 ? t(first) : t(n, { count: c });
}

/** Under the lanes, and on the "+" after them: when the run goes on. Nothing after other steps, or in the Simple view. */
export function afterPaths(s: Node | undefined, form: 'line' | 'add'): string | undefined {
  return s?.do === 'parallel' && level.value !== 'simple' ? goOnText(form, goOnAfter(s)) : undefined;
}

async function askGoOn(p: Path) {
  const s = get(doc.peek(), p) as Node;
  const items: Choice<number>[] = [];
  for (let k = 0; k < (s.branches as Node[][]).length; k++) items.push({ label: goOnText('blank', k || undefined), data: k });
  const v = await pick<number>({ kind: 'list', title: t('ed.go_on_title'), items: items as Choice[], current: goOnAfter(s) ?? 0 });
  if (v === undefined) return;
  if (v) edit([...p, 'continue_after'], v);
  // Every path: then no path is still running, and `others` goes too.
  else replace(set(set(doc.peek(), [...p, 'continue_after'], undefined), [...p, 'others'], undefined));
}

async function askOthers(p: Path) {
  const stop = (get(doc.peek(), p) as Node).others === 'stop';
  const v = await pick<string>({
    kind: 'list',
    title: t('ed.others_title'),
    items: [
      { label: t('ed.others_finish'), data: 'finish' },
      { label: t('ed.others_stop'), data: 'stop' },
    ],
    current: stop ? 'stop' : 'finish',
  });
  // Finishing is the default, and is left out.
  if (v) edit([...p, 'others'], v === 'stop' ? v : undefined);
}

/** The step's sentence: "At the same time — go on when [the first path is done] [and stop the others]". */
export function parallelParts(s: Node, p: Path): Part[] {
  if (level.value === 'simple' && p.length) return [t('ed.parallel')];
  const out: Part[] = [t('ed.go_on_when'), { text: goOnText('blank', goOnAfter(s)), go: () => askGoOn(p) }];
  if (goOnAfter(s)) out.push({ text: t(s.others === 'stop' ? 'ed.others_stop' : 'ed.others_finish'), go: () => askOthers(p) });
  return out;
}

/** The paths: lanes in Advanced, side by side where every one fits, else all stacked; sides in the Simple view. `Steps` is the cards' list of steps. */
export function Lanes({ s, p, Steps }: { s: Node; p: Path; Steps: ComponentType<{ p: Path; label?: string }> }) {
  const branches = s.branches as Node[][];
  if (level.value === 'simple')
    return (
      <div class="ecard-inner parallel">
        {branches.map((_, j) => (
          <div class="branch" key={j}>
            <p class="ecard-join">{t('ed.branch', { n: j + 1 })}</p>
            <Steps p={[...p, 'branches', j]} />
          </div>
        ))}
      </div>
    );
  return (
    <div class={'ecard-inner parallel lanes lanes-' + Math.min(branches.length, 4)}>
      <div class="lanes-grid">
        {branches.map((b, j) => (
          <div class={'lane lane-' + (j % 4)} key={j}>
            <p class="lane-head">
              <span class="lane-dot" aria-hidden="true" />
              <span class="lane-n">{t('ed.path_n', { n: j + 1 })}</span>
              {b.length > 0 && <span class="lane-name">{t('ed.path_steps', { count: b.length })}</span>}
            </p>
            <Steps p={[...p, 'branches', j]} label={t('ed.add_to_path')} />
          </div>
        ))}
      </div>
    </div>
  );
}
