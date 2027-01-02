// "2 to fix" opens the list of them; each one shows where it is, in
// the Flow view or the cards. Loaded when there is something to fix.
import './tofix.css';
import { useState } from 'preact/hooks';
import { Icon } from '../kit/icons';
import { t } from '../text/t';
import { problemText } from './cards';
import { get as getAt, pointer, type Node, type Path } from './doc';
import { flowFocus, LOOSE, pathOf } from './flowstate';
import { deadLinks, looseChains, markOf, meetOf } from './links';
import { condParts, stepParts, triggerParts } from './say';
import { doc, level, owner, problems } from './state';

const sayWords = (parts: { text: string }[] | (string | { text: string })[]) =>
  (parts as (string | { text: string })[]).map((x) => (typeof x === 'string' ? x : x.text)).join(' ').replace(/\s+/g, ' ').trim();

export function ToFix({ empties }: { empties: Path[] }) {
  const [open, setOpen] = useState(false);
  const d = doc.value;
  const where = (q: Path): string => {
    for (let k = q.length; k > 0; k--) {
      const at = q.slice(0, k);
      const node = getAt(d, at) as Node | undefined;
      if (node && typeof node === 'object' && 'do' in node) return sayWords(stepParts(node, at));
      if (at[0] === 'when' && k === 2) return sayWords(triggerParts(node as Node, at));
    }
    if (q[0] === 'if') return sayWords(condParts(d.if as Node, ['if']));
    return '';
  };
  const items: { text: string; where: string; path: Path }[] = [
    ...looseChains(d).map((k) => {
      const i = Math.max(0, (((getAt(d, [LOOSE, k, 'steps']) as Node[] | undefined) ?? []).findIndex((s) => !markOf(s) && !meetOf(s))));
      return { text: t('flow.not_wired'), where: where([LOOSE, k, 'steps', i]), path: [LOOSE, k, 'steps', i] as Path };
    }),
    ...deadLinks(d).map((q) => ({ text: t('flow.link_dead'), where: where(q), path: q })),
    ...empties.map((q) => ({ text: t('flow.blank'), where: where(q), path: q })),
    // A blank the hub reports too is listed once.
    ...problems.value.filter((x) => !(x.code === 'blank_left' && empties.some((q) => pointer(q) === x.at))).map((x) => ({ text: problemText(x), where: where(pathOf(x.at)), path: pathOf(x.at) })),
  ];
  if (!items.length) return null;
  const go = (q: Path) => {
    setOpen(false);
    if (level.peek() === 'flow') flowFocus.value = q;
    else document.getElementById(`card${owner(pointer(q)).replace(/\//g, '-')}`)?.scrollIntoView({ behavior: 'smooth', block: 'center' });
  };
  return (
    <span class="tofix">
      <button type="button" class="pill tone-warn tofix-btn" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
        <Icon name="warn" size={14} />
        {t('ed.to_fix', { count: items.length })}
        <Icon name="down" size={12} />
      </button>
      {open && (
        <ul class="tofix-list" role="list">
          {items.map((x, k) => (
            <li key={k}>
              <button type="button" class="tofix-item" onClick={() => go(x.path)}>
                <span class="tofix-what">{x.text}</span>
                {x.where && <span class="tofix-where">{x.where}</span>}
              </button>
            </li>
          ))}
        </ul>
      )}
    </span>
  );
}
