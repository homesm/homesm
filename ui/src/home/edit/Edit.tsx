// Editing the home screen, a chunk loaded when "Edit" is tapped: the bar on
// top (Undo, how the person's screen differs from the home's with "Use the
// home's", for everyone, Done), what the top of the screen shows (the status
// lines, and the badges in their order), moving and hiding rooms and floors,
// "Back to automatic" for a room or a page, naming, drawing and removing
// pages, dragging cards (drag.ts), and the sheets: a card's (Sheet.tsx) and
// the gallery of cards to add (Gallery.tsx). Everything is changed in the
// person's own layer (ops.ts). "More options" beside Undo is the person's
// choice, kept on the hub (moreLoad.ts): on, the bar says "Editing with
// more options", and rooms, pages and the badges get their conditions and
// a room its status line (more.tsx); off, those set up are said in a
// sentence (summary.ts). It changes only what the editor offers.
import { signal } from '@preact/signals';
import { useEffect, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { away } from '../../api/client';
import type { Place } from '../../api/types';
import { Dialog, confirm } from '../../kit/dialog';
import { Icon } from '../../kit/icons';
import { IconPick } from '../../kit/IconPick';
import { Button, IconButton, Switch, TextField, cx } from '../../kit/kit';
import { lazyPart } from '../../kit/lazy';
import { homeScreenHides, moreOptions } from '../../state/menu';
import { demo, isAdmin } from '../../state/system';
import { t } from '../../text/t';
import { cardsOf, sizeOf, type Placed, type Where } from '../cards';
import { dragging, zoneOf } from '../editing';
import { arranging, editFor, editingFor, editingOwn, finishArranging, homeShown, keptWhole, layers, ownLayout, pageOf, resetScreen, saveForEveryone, saveOnLeave, saveScreen, screenOwn, top, viewKind } from '../screen';
import { last, placeLast } from '../layers';
import { useSharedPages } from '../made';
import {
  backToAutomatic,
  belowChanges,
  canUndo,
  changedHere,
  chatCardsKept,
  differences,
  flatten,
  forget,
  isDeviceCard,
  moveToOther,
  ownPage,
  pageAdd,
  pageIcon,
  pageRemove,
  pageRename,
  pageShow,
  placeAt,
  roomHide,
  roomMove,
  setBadges,
  setStatusLines,
  undoEdit,
} from './ops';
import { BADGES, type Badge } from '../Status';
import { CardSheet } from './Sheet';
import { GlanceTools } from './glance-tools';
import { Gallery } from './Gallery';
import { draggedJustNow, startDrag } from './drag';
import { loadMore, loadReach, more, reach, setMore } from './moreLoad';
import { BackgroundDialog, backgroundAsk, LookDialog, lookAsk } from './background';
import { badgesWords, shownWords, statusWords } from './summary';
import './edit.css';

const SharedPages = lazyPart(() => import('./shared-pages').then((m) => m.SharedPages));
const SharePage = lazyPart(() => import('./shared-pages').then((m) => m.SharePage));

export { AddCard, CellEdit } from './cells';
export { moveTo } from './ops';

const nameAsk = signal<{ title: string; value: string; resolve: (v: string | null) => void } | null>(null);

/** Asks for a page's name. */
export function askName(title: string, value = ''): Promise<string | null> {
  return new Promise((resolve) => {
    nameAsk.value = { title, value, resolve };
  });
}

function NameDialog() {
  const a = nameAsk.value;
  const [v, setV] = useState<string | null>(null);
  const done = (x: string | null) => {
    a?.resolve(x);
    nameAsk.value = null;
    setV(null);
  };
  if (!a) return null;
  const value = v ?? a.value;
  return (
    <Dialog
      open
      size="sm"
      title={a.title}
      onClose={() => done(null)}
      onSubmit={() => value.trim() && done(value.trim())}
      footer={
        <>
          <Button onClick={() => done(null)}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary">
            {t('common.done')}
          </Button>
        </>
      }
    >
      <TextField label={t('arrange.page_name')} value={value} onValue={setV} maxLength={60} autoFocus placeholder={t('arrange.page_hint')} />
    </Dialog>
  );
}

/** A list's zone as where its cards are. */
const whereOf = (zone: string): Where => (zone === 'favourites' ? { favourites: true } : zone.startsWith('place:') ? { place: zone.slice(6) } : { page: zone.slice(zone.indexOf(':') + 1) });

/** Starts dragging a card: into its own list, another place's, a page's (or its tab), the favourites. */
export function dragCard(e: PointerEvent, el: HTMLElement, where: Where, placed: Placed) {
  const from = zoneOf(where);
  startDrag(e, {
    el,
    from,
    key: placed.key,
    size: sizeOf(placed.card),
    accepts: (z) =>
      z === from || z === 'favourites' || z.startsWith('page:') || (z.startsWith('tab:') && z !== `tab:${where.page ?? ''}`) || (z.startsWith('place:') && !isDeviceCard(where, placed)),
    drop: (z, index) => {
      if (z === from) {
        placeAt(where, placed.key, index);
        return;
      }
      const to = whereOf(z);
      if (z.startsWith('tab:')) {
        moveToOther(where, placed.key, to);
        return;
      }
      const keys = cardsOf(to).map((p) => p.key);
      moveToOther(where, placed.key, to, index === 0 ? null : (keys[index - 1] ?? undefined));
    },
  });
}

/** The more options of a room, a page or the badges, open in a dialog. */
const moreAsk = signal<{ place: string } | { page: string } | { badges: true } | null>(null);

function MoreDialog() {
  const a = moreAsk.value;
  const M = more.value;
  if (!a || !M) return null;
  const close = () => (moreAsk.value = null);
  if ('place' in a) return <M.PlaceMore place={a.place} onClose={close} />;
  if ('page' in a) return <M.PageMore page={a.page} onClose={close} />;
  return <M.BadgesMore onClose={close} />;
}

/** "More options": the switch beside Undo, the person's own, in every browser. */
function MoreSwitch() {
  const on = moreOptions.value;
  // A preset of theirs leaves it out: the editor offers what it offers without it.
  if (homeScreenHides('more_options')) return null;
  return (
    <span class={cx('more-switch', on && 'is-on')} title={t('edit.more_hint')}>
      <Icon name="layers" size={16} />
      <span id="more-switch-label" onClick={() => void setMore(!on)}>
        {t('edit.more')}
      </span>
      <Switch size="sm" checked={on} labelledBy="more-switch-label" onChange={(v) => void setMore(v)} />
    </span>
  );
}

/** The bar on top while editing, and the sheets it opens. */
export function EditBar() {
  // Saved when the page is hidden, closed or left while editing, so nothing is lost.
  useEffect(() => {
    const hidden = () => {
      if (document.visibilityState === 'hidden') saveOnLeave();
    };
    document.addEventListener('visibilitychange', hidden);
    addEventListener('pagehide', saveOnLeave);
    return () => {
      document.removeEventListener('visibilitychange', hidden);
      removeEventListener('pagehide', saveOnLeave);
      if (arranging.peek()) void saveScreen(true);
    };
  }, []);
  // More options on: its parts are loaded with the editor, and an
  // administrator's screens for others; off, one edits one's own again.
  const reaching = moreOptions.value && isAdmin.value;
  useEffect(() => {
    if (moreOptions.value) void loadMore().catch(() => undefined);
    if (reaching) void loadReach().catch(() => undefined);
    else if (editingFor.peek()) {
      forget();
      void editFor(null);
    }
  }, [moreOptions.value, reaching]);
  const R = reaching ? reach.value : null;
  const done = () => {
    forget();
    void finishArranging();
  };
  const n = differences();
  const title = moreOptions.value ? t('edit.title_more') : t('edit.title');
  // The home's own layer is what the others differ from.
  const home = editingFor.value?.kind === 'home';
  const differs = !editingOwn.value ? t('reach.differs', { count: n }) : t('edit.differs', { count: n });
  // Set up with more options, said in a sentence while they are off.
  const ownSaid = !moreOptions.value && ownLayout.value ? ` ${t(`reach.own_said_${viewKind.value}`)}` : '';
  return (
    <div class={cx('arrange-bar edit-bar', moreOptions.value && 'is-more')} role="region" aria-label={title}>
      <span class="grow">
        <b>{title}</b>
        <span class="small muted">
          {' '}
          {n > 0 && !home ? differs : t('edit.hint')}
          {ownSaid}
        </span>
      </span>
      <div class="cluster">
        <Button size="sm" variant="quiet" icon="back" disabled={!canUndo.value} onClick={undoEdit}>
          {t('common.undo')}
        </Button>
        <MoreSwitch />
        {(n > 0 || screenOwn.value) && !home && (
          <Button
            size="sm"
            variant="quiet"
            onClick={async () => {
              if (!(await confirm({ title: t('arrange.reset_title'), text: t('arrange.reset_text'), yes: t('arrange.reset') }))) return;
              forget();
              void resetScreen();
            }}
          >
            {t('arrange.reset')}
          </Button>
        )}
        {isAdmin.value && n > 0 && editingOwn.value && (
          <Button
            size="sm"
            onClick={() => {
              // Chat cards stay the person's own, each kind of screen's under its own kind: the rest becomes the home's.
              // Their favourites go after the home's of each layout as this save makes it.
              const layer = flatten();
              const keep = chatCardsKept(keptWhole(), (k) => homeShown(layer, k));
              forget();
              void saveForEveryone(layer, keep);
            }}
          >
            {t('arrange.everyone')}
          </Button>
        )}
        <Button size="sm" variant="primary" icon="check" onClick={done}>
          {t('common.done')}
        </Button>
      </div>
      {R && <R.ReachTools />}
      <NameDialog />
      <CardSheet />
      <Gallery />
      <MoreDialog />
      <BackgroundDialog />
      <LookDialog />
    </div>
  );
}

/** "Back to automatic" (or to the home's) for a place or a page the person changed. */
function Back({ where }: { where: Where }) {
  if (!changedHere(where)) return null;
  const label = belowChanges(where) ? t('edit.back_home') : t('edit.back_auto');
  return <IconButton icon="refresh" size="sm" label={label} title={label} onClick={() => backToAutomatic(where)} />;
}

/** What a place was given with more options, in a sentence each: when it shows, its status line. */
function PlaceSaid({ place }: { place: string }) {
  const w = placeLast(layers.value, place, 'when');
  const status = placeLast(layers.value, place, 'status');
  const said = [...(w ? [shownWords(w)] : []), ...(status ? [statusWords(status)] : [])];
  return said.length ? <span class="small muted room-said">{said.join(' ')}</span> : null;
}

/** Moving and hiding a room while editing, and taking it back to automatic; with more options, when it shows and its status line. */
export function RoomTools({ place, rooms, order, i, hidden }: { place: string; rooms?: Place[]; order?: string[]; i: number; hidden: boolean }) {
  return (
    <span class="room-tools">
      {moreOptions.value && <IconButton icon="sliders" size="sm" label={t('more.place_open')} onClick={() => void loadMore().then(() => (moreAsk.value = { place }))} />}
      {rooms && order && (
        <>
          <IconButton icon="arrowup" size="sm" label={t('arrange.room_up')} disabled={i === 0} onClick={() => roomMove(order, rooms, i, -1)} />
          <IconButton icon="arrowdown" size="sm" label={t('arrange.room_down')} disabled={i === rooms.length - 1} onClick={() => roomMove(order, rooms, i, 1)} />
          <IconButton icon={hidden ? 'eye' : 'eyeoff'} size="sm" label={hidden ? t('arrange.show_room') : t('arrange.hide_room')} onClick={() => roomHide(order, place)} />
        </>
      )}
      <Back where={{ place }} />
      {!moreOptions.value && <PlaceSaid place={place} />}
    </span>
  );
}

/** Moving a floor up or down among the floors. */
export function FloorTools({ floors, order, i }: { floors: Place[]; order: string[]; i: number }) {
  if (floors.length < 2 || i < 0) return null;
  return (
    <span class="room-tools">
      <IconButton icon="arrowup" size="sm" label={t('arrange.floor_up')} disabled={i === 0} onClick={() => roomMove(order, floors, i, -1)} />
      <IconButton icon="arrowdown" size="sm" label={t('arrange.floor_down')} disabled={i === floors.length - 1} onClick={() => roomMove(order, floors, i, 1)} />
    </span>
  );
}

const iconAsk = signal<string | null>(null);

/** A page's icon, drawn on its tab: chosen from the set. */
function IconDialog() {
  const id = iconAsk.value;
  const p = pageOf(id ?? undefined);
  if (!id || !p) return null;
  return (
    <Dialog open size="sm" title={t('arrange.page_icon')} onClose={() => (iconAsk.value = null)} footer={<Button onClick={() => (iconAsk.value = null)}>{t('common.done')}</Button>}>
      <IconPick value={p.icon} auto="page" label={t('arrange.page_icon')} autoText={t('arrange.icon_auto')} autoNow={t('arrange.icon_auto_now')} onPick={(icon) => pageIcon(id, icon)} />
    </Dialog>
  );
}

/** Renaming, drawing, sharing and removing a page while editing; one of the home's is hidden, and back to the home's. */
export function PageTools({ page }: { page: string }) {
  const [, go] = useLocation();
  const [sharing, setSharing] = useState(false);
  const p = pageOf(page);
  if (!p) return null;
  const own = ownPage(page);
  return (
    <div class="cluster">
      {p.hidden ? (
        <Button size="sm" icon="eye" onClick={() => pageShow(p.id)}>
          {t('arrange.show_page')}
        </Button>
      ) : (
        <>
          <Button
            size="sm"
            icon="pencil"
            onClick={async () => {
              const name = await askName(t('arrange.rename_page'), p.name);
              if (name) pageRename(p.id, name);
            }}
          >
            {t('arrange.rename_page')}
          </Button>
          <Button size="sm" icon="palette" onClick={() => (iconAsk.value = p.id)}>
            {t('arrange.page_icon')}
          </Button>
          <Button size="sm" icon="picture" onClick={() => (backgroundAsk.value = { page })}>
            {t('look.background')}
          </Button>
          {moreOptions.value && (
            <Button size="sm" icon="filter" onClick={() => void loadMore().then(() => (moreAsk.value = { page }))}>
              {t('more.page_when')}
            </Button>
          )}
          {isAdmin.value && !away && !demo.value && (
            <Button size="sm" icon="users" onClick={() => setSharing(true)}>
              {t('pages.share')}
            </Button>
          )}
          {!own && changedHere({ page }) && (
            <Button size="sm" variant="quiet" icon="refresh" onClick={() => backToAutomatic({ page })}>
              {t('edit.back_home')}
            </Button>
          )}
          <Button
            size="sm"
            variant="quiet"
            icon={own ? 'trash' : 'eyeoff'}
            onClick={async () => {
              if (own && !(await confirm({ title: t('arrange.remove_page', { name: p.name }), yes: t('common.remove'), danger: true }))) return;
              pageRemove(p.id);
              go('/');
            }}
          >
            {own ? t('common.remove') : t('arrange.hide_page')}
          </Button>
        </>
      )}
      <IconDialog />
      {sharing && <SharePage page={page} onClose={() => setSharing(false)} />}
      {!moreOptions.value && p.when && <p class="small muted">{shownWords(p.when)}</p>}
    </div>
  );
}

/**
 * "New page" among the page tabs; beside it the pages made by others, for an
 * administrator also while there is none, and with more options an
 * administrator's ready-made pages.
 */
export function NewPageChip() {
  const [, go] = useLocation();
  const shared = useSharedPages();
  const [open, setOpen] = useState(false);
  const R = moreOptions.value && isAdmin.value ? reach.value : null;
  return (
    <div class="new-page">
      <button
        type="button"
        class="chip"
        onClick={async () => {
          const name = await askName(t('arrange.new_page'));
          const id = name ? pageAdd(name) : undefined;
          if (id) go(`/page/${id}`);
        }}
      >
        <Icon name="plus" size={16} />
        {t('arrange.new_page')}
      </button>
      {(shared?.length || (isAdmin.value && !away && !demo.value)) && (
        <button type="button" class="chip" onClick={() => setOpen(true)} aria-haspopup="dialog">
          <Icon name="cart" size={16} />
          {t('pages.chip')}
        </button>
      )}
      {open && <SharedPages onClose={() => setOpen(false)} />}
      {R && <R.ReadyPageChip />}
    </div>
  );
}

/**
 * What the top of the home screen shows, while editing: the status lines, and
 * which badges in which order. A chosen badge is dragged to its place (held
 * on a touch screen), or moved with Alt and an arrow key.
 */
export function TopTools() {
  const lines = top.value.status_lines !== false;
  const chosen = (last(layers.value, 'badges') ?? [...BADGES]) as Badge[];
  const badgesWhen = last(layers.value, 'badges_when');
  const rest = BADGES.filter((b) => !chosen.includes(b));
  const set = (list: Badge[]) => setBadges(list, BADGES);
  const toggle = (b: Badge) => set(chosen.includes(b) ? chosen.filter((x) => x !== b) : [...chosen, b]);
  const moveBy = (b: Badge, by: number) => {
    const i = chosen.indexOf(b);
    const j = i + by;
    if (i < 0 || j < 0 || j >= chosen.length) return;
    const next = [...chosen];
    [next[i], next[j]] = [next[j]!, next[i]!];
    set(next);
  };
  // While a badge is dragged, the gap where it would go; it keeps its own chip.
  const d = dragging.value;
  const shown: (Badge | '')[] = [...chosen];
  if (d?.from === 'badges' && d.to === 'badges') {
    const others = chosen.filter((b) => b !== d.key);
    const before = others[d.index];
    shown.splice(before ? shown.indexOf(before) : shown.length, 0, '');
  }
  return (
    <section class="top-tools" aria-label={t('edit.top')}>
      <span class="small muted">{t('edit.top')}</span>
      <div class="chips">
        <button type="button" class="chip" aria-pressed={lines} onClick={() => setStatusLines(!lines)}>
          <Icon name={lines ? 'check' : 'x'} size={14} />
          {t('edit.status_lines')}
        </button>
        <GlanceTools />
        <button type="button" class="chip" onClick={() => (backgroundAsk.value = {})}>
          <Icon name="picture" size={14} />
          {t('look.background')}
        </button>
        <button type="button" class="chip" onClick={() => (lookAsk.value = true)}>
          <Icon name="palette" size={14} />
          {t('settings.look')}
        </button>
      </div>
      <div class="chips badge-order" data-zone="badges" aria-describedby="badge-hint">
        {shown.map((b) =>
          b ? (
            <button
              type="button"
              class={cx('chip', d?.key === b && d.from === 'badges' && 'is-lifted')}
              aria-pressed="true"
              key={b}
              data-key={b}
              onClick={() => !draggedJustNow() && toggle(b)}
              onKeyDown={(e) => {
                if (!e.altKey || (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight')) return;
                e.preventDefault();
                moveBy(b, e.key === 'ArrowLeft' ? -1 : 1);
              }}
              onPointerDown={(e) =>
                startDrag(e, {
                  el: e.currentTarget,
                  from: 'badges',
                  key: b,
                  size: '',
                  accepts: (z) => z === 'badges',
                  drop: (_, index) => {
                    const next = chosen.filter((x) => x !== b);
                    next.splice(index, 0, b);
                    set(next);
                  },
                })
              }
            >
              <Icon name="grip" size={14} />
              {t(`edit.badge_${b}`)}
            </button>
          ) : (
            <span class="chip chip-gap" key=" gap" aria-hidden="true" />
          ),
        )}
        {rest.map((b) => (
          <button type="button" class="chip" aria-pressed="false" key={b} onClick={() => toggle(b)}>
            <Icon name="x" size={14} />
            {t(`edit.badge_${b}`)}
          </button>
        ))}
      </div>
      <span class="visually-hidden" id="badge-hint">
        {t('edit.badges_hint')}
      </span>
      {moreOptions.value ? (
        <Button size="sm" variant="quiet" icon="filter" onClick={() => void loadMore().then(() => (moreAsk.value = { badges: true }))}>
          {t('more.badges_title')}
        </Button>
      ) : (
        badgesWhen && Object.keys(badgesWhen).length > 0 && <span class="small muted">{badgesWords(badgesWhen)}</span>
      )}
    </section>
  );
}
