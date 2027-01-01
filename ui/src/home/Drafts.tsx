// Pages an AI assistant drafted for the person (docs/contracts/mcp.md,
// "Drafts of pages"; docs/development/ui.md, "Pages an AI assistant
// drafted"): the home screen says that one waits, and a page shows it with
// its live cards, to add to one's own home screen or to delete. Adding is the
// browser's, as of any page (home/edit/ops.ts): the draft goes once the
// screen with the page is on the hub. A chunk of its own, loaded once a page
// waits.
import { signal } from '@preact/signals';
import { useEffect, useState } from 'preact/hooks';
import { Link, Redirect, useLocation } from 'wouter-preact';
import { ApiError, request } from '../api/client';
import type { PageDraft } from '../api/types';
import { confirm } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button, Empty, LinkButton } from '../kit/kit';
import { errorText } from '../state/errors';
import { devices, places, useTopics } from '../state/live';
import { panel } from '../state/panel';
import { toast } from '../state/toasts';
import { list as listed } from '../text/format';
import { t } from '../text/t';
import { pageIcon } from './Arrange';
import { Cells } from './Card';
import { placed, type Card, type Placed } from './cards';
import { useAutomations } from './cards/more';
import { forget, pageAdd, undoEdit } from './edit/ops';
import { useHomeFeeds } from './Home';
import { arranging, ensureScreen, onDrafts, pageDrafts, saveScreen, screenLoaded } from './screen';
import { holds } from './when';
import './Drafts.css';

/** The pages that wait for the person; null until they have been read. */
const waiting = signal<PageDraft[] | null>(null);

const read = () =>
  request<PageDraft[]>('GET', '/screen/drafts').then(
    (l) => {
      waiting.value = l;
      pageDrafts.value = l.length > 0;
    },
    () => undefined,
  );
/** One is gone: added, deleted, or no longer there. */
const drop = (id: string) => {
  waiting.value = (waiting.peek() ?? []).filter((d) => d.id !== id);
};
const remove = (id: string) =>
  request<void>('DELETE', `/screen/drafts/${encodeURIComponent(id)}`).then(
    () => drop(id),
    (e) => {
      if (!(e instanceof ApiError) || e.status !== 404) throw e;
      drop(id);
    },
  );

onDrafts(read);

/** Those that wait, read and followed while the component is shown. */
function useWaiting() {
  useTopics('screens');
  useEffect(() => void read(), []);
  return waiting.value;
}

/** On the home screen: each page that waits, who drafted it and why, and the way to it. */
export function HomeDrafts() {
  const list = useWaiting();
  // A wall panel is no one's own: it shows none.
  if (!list?.length || panel.value) return null;
  return (
    <section class="card page-drafts" aria-label={t('drafts.title')}>
      {list.map((d) => (
        <div class="page-draft" key={d.id}>
          <Icon name="sparkles" size={18} />
          <div class="page-draft-words">
            <b>{t('drafts.waits', { name: d.document.name })}</b>
            <span class="small">{d.why}</span>
            <span class="small muted">{t('drafts.by', { name: d.assistant })}</span>
          </div>
          <LinkButton href={`/page-draft/${d.id}`} size="sm" variant="primary">
            {t('drafts.look')}
          </LinkButton>
        </div>
      ))}
    </section>
  );
}

/** The routines and scenes that a tap on the page's cards runs. */
function runsOf(cards: Card[]) {
  const all = cards.flatMap((c) => [c.type === 'button' ? c.options : undefined, c.tap, c.hold]) as ({ routine?: string; scene?: string } | undefined)[];
  const ids = (k: 'routine' | 'scene') => [...new Set(all.flatMap((x) => (x?.[k] ? [x[k]] : [])))];
  return { routines: ids('routine'), scenes: ids('scene') };
}

/** What a tap on the page runs, by the names of the routines and scenes themselves: a card may be called anything. */
function Runs({ cards }: { cards: Card[] }) {
  const names = { routines: useAutomations('routines'), scenes: useAutomations('scenes') };
  const runs = runsOf(cards);
  const said = (['routines', 'scenes'] as const).flatMap((k) => runs[k].map((id) => names[k]?.find((e) => e.document.id === id)?.document.name ?? id));
  return said.length ? <p class="small">{t('drafts.runs', { names: listed(said) })}</p> : null;
}

/** The cards of a drafted page, as the home screen draws them; a card whose device or place has gone is left out. */
const cardsOfDraft = (d: PageDraft): Placed[] =>
  placed(
    (d.document.cards as Card[]).map((card, i) => ({ id: `c_${i}`, card, hidden: false, from: 0 })),
    new Map(),
  );

/** A drafted page with its live cards, and the choice: add it or delete it. */
export function DraftPage({ params }: { params: { id: string } }) {
  const [, go] = useLocation();
  const [busy, setBusy] = useState(false);
  const list = useWaiting();
  useHomeFeeds();
  useEffect(() => ensureScreen(), []);
  // The cards are only looked at here: what is being edited is finished first.
  if (arranging.value) return <Redirect to="/" replace />;
  const d = list?.find((x) => x.id === params.id);
  if ((list && !d) || panel.value)
    return (
      <div class="page">
        <Empty icon="page" title={t('drafts.gone')} action={<LinkButton href="/">{t('nav.home')}</LinkButton>} />
      </div>
    );
  if (!d || !devices.value || !places.value) return <div class="page" aria-busy="true" />;
  const { document: doc } = d;
  const cards = cardsOfDraft(d);
  const gone = doc.cards.length - cards.length;
  const later = cards.filter((c) => !holds(c.card.when)).length;
  const add = async () => {
    setBusy(true);
    const id = pageAdd(doc.name, { icon: doc.icon, cards: cards.map((c) => c.card) });
    if (!id) return setBusy(false);
    if (!(await saveScreen(true))) {
      undoEdit();
      return setBusy(false);
    }
    forget();
    // The page is theirs now, whatever becomes of the draft.
    await remove(d.id).catch(() => undefined);
    go(`/page/${id}`, { replace: true });
  };
  const discard = async () => {
    if (!(await confirm({ title: t('automation.delete_title', { name: doc.name }), yes: t('common.delete'), danger: true }))) return;
    await remove(d.id).then(
      () => go('/', { replace: true }),
      (e) => toast({ tone: 'warn', text: errorText(e) }),
    );
  };
  return (
    <div class="page home">
      <header class="page-head">
        <Link href="/" class="icon-btn page-back" aria-label={t('common.back')}>
          <Icon name="back" />
        </Link>
        <div class="page-titles">
          <h1 class="page-title">
            <Icon name={pageIcon(doc.icon) ?? 'page'} size={22} class="inline-icon" /> {doc.name}
          </h1>
        </div>
      </header>
      <div class="notice tone-info page-drafted" role="note">
        <Icon name="sparkles" />
        <div class="notice-body">
          <strong>{t('drafts.by', { name: d.assistant })}</strong>
          <span>{d.why}</span>
          <Runs cards={doc.cards as Card[]} />
          {later > 0 && <p class="small">{t('drafts.later', { count: later })}</p>}
          {gone > 0 && <p class="small">{t('drafts.left_out', { count: gone })}</p>}
          <div class="cluster">
            <Button variant="primary" icon="plus" busy={busy} disabled={!cards.length || !screenLoaded.value} onClick={() => void add()}>
              {t('drafts.add')}
            </Button>
            <Button icon="trash" disabled={busy} onClick={() => void discard()}>
              {t('common.delete')}
            </Button>
          </div>
          <span class="small muted">{t('drafts.live')}</span>
        </div>
      </div>
      <div class="tiles cards">
        <Cells cards={cards} where={{ page: `draft:${d.id}` }} />
      </div>
    </div>
  );
}
