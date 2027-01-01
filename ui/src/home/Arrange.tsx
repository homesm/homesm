// Favourites, the pages of one's own as tabs above the rooms (each with its
// icon), and a page with its cards. Changing them is the edit chunk's
// (home/edit/Edit.tsx): star a card, move it, hide it, put it on a page,
// add cards, by tapping or by dragging. Favourites take a card of any type
// at any size; while editing they have their place, with "Add a card", even
// when there are none yet, and a page's tab takes a dragged card onto that
// page.
import type { ComponentChildren } from 'preact';
import { Link } from 'wouter-preact';
import { FitRow, type FitPart } from '../kit/fit';
import { Icon, isIconName, type IconName } from '../kit/icons';
import { Empty, LinkButton, cx } from '../kit/kit';
import { devices } from '../state/live';
import { t } from '../text/t';
import { Backdrop } from './Backdrop';
import { AddCell, Cells } from './Card';
import { favouriteCards, pageCards } from './cards';
import { dragging, edit } from './editing';
import { arranging, pageOf, pages } from './screen';
import { holds } from './when';

const FAVOURITES = { favourites: true } as const;

/** Favourites, first on the home screen. */
export function Favourites() {
  void devices.value;
  const favs = favouriteCards();
  const editing = arranging.value;
  if (!favs.length && !dragging.value && !editing) return null;
  return (
    <section class={cx('room', !favs.length && 'is-drop')} aria-labelledby="favourites">
      <header class="room-head">
        <h2 class="room-name" id="favourites">
          <Icon name="star" size={18} class="inline-icon" /> {t('arrange.favourites')}
        </h2>
        {!favs.length && editing && <p class="small muted">{t('glance.favourites_empty')}</p>}
      </header>
      <div class="tiles cards" data-zone="favourites">
        <Cells cards={favs} where={FAVOURITES} />
        <AddCell where={FAVOURITES} />
      </div>
    </section>
  );
}

/** A page's icon, when it is one of the set. */
export const pageIcon = (icon: string | undefined): IconName | undefined => (isIconName(icon) ? icon : undefined);

/** The home and the person's own pages, as tabs above the rooms: those that fit and "More"; every one while arranging, where a card is dropped on them. */
export function PageTabs({ current }: { current?: string }) {
  // A page shows while its condition holds; while arranging it is there, marked.
  const list = pages.value.filter((p) => arranging.value || holds(p.when));
  if (!list.length && !arranging.value) return null;
  const E = edit.value;
  const over = dragging.value?.to;
  const tab = (id: string, href: string, icon: IconName, text: string, on: boolean, more?: { class: string; [k: string]: string | undefined }): FitPart => ({
    id,
    row: (
      <Link href={href} {...more} class={cx('chip', on && 'is-on', more?.class)} aria-current={on ? 'page' : undefined}>
        <Icon name={icon} size={16} />
        {text}
      </Link>
    ),
    more: [{ icon, text, href }],
    keep: on ? 2 : undefined,
  });
  const parts = [
    tab('home', '/', 'home', t('nav.home'), !current),
    ...list.map((p) =>
      tab(p.id, `/page/${p.id}`, p.hidden ? 'eyeoff' : (pageIcon(p.icon) ?? 'page'), p.name || t('arrange.page'), current === p.id, {
        class: cx(p.hidden && 'is-hidden', !holds(p.when) && 'is-unmet', over === `tab:${p.id}` && 'is-drop'),
        'data-zone': arranging.value ? `tab:${p.id}` : undefined,
        'data-tab': arranging.value ? '1' : undefined,
      }),
    ),
  ];
  if (arranging.value && E) parts.push({ id: '+', row: <E.NewPageChip />, more: [] });
  return (
    <nav class="page-tabs" aria-label={t('arrange.pages')}>
      <FitRow parts={parts} all={arranging.value} button="chip" />
    </nav>
  );
}

/** A page of one's own: the cards chosen for it. */
export function PageView({ params, header }: { params: { id: string }; header: ComponentChildren }) {
  void devices.value;
  const page = pageOf(params.id);
  if (!page || ((page.hidden || !holds(page.when)) && !arranging.value))
    return (
      <div class="page">
        <Empty icon="page" title={page && !page.hidden ? t('more.page_not_now') : t('page.not_found')} action={<LinkButton href="/">{t('nav.home')}</LinkButton>} />
      </div>
    );
  const where = { page: page.id };
  const cards = pageCards(page.id);
  const E = edit.value;
  return (
    <div class="page home">
      <Backdrop page={page} />
      {header}
      {arranging.value && E && <E.EditBar />}
      <PageTabs current={page.id} />
      {arranging.value && E && <E.PageTools page={page.id} />}
      {cards.length || arranging.value ? (
        <div class="tiles cards" data-zone={`page:${page.id}`}>
          <Cells cards={cards} where={where} />
          <AddCell where={where} />
        </div>
      ) : (
        <Empty icon="page" title={t('arrange.page_empty')}>
          {t('edit.page_empty_text')}
        </Empty>
      )}
    </div>
  );
}
