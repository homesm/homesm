// Pages made by others, and one's own shared with them
// (docs/contracts/pages.md; docs/development/ui.md, "Pages made by others"):
// the list of those that are here, the choices a page asks for before it is
// added, what the marketplace says of one before it is installed, and the
// names an author gives to what others choose. What is drawn here is worked
// out in shared.ts. A part of its own, loaded when one of these is opened.
import { useEffect, useMemo, useState } from 'preact/hooks';
import { Link, useLocation } from 'wouter-preact';
import { away } from '../../api/client';
import { Dialog } from '../../kit/dialog';
import { Icon, isIconName, type IconName } from '../../kit/icons';
import { Button, SelectField, TextField } from '../../kit/kit';
import { lazyPart } from '../../kit/lazy';
import { devices, places, useTopics } from '../../state/live';
import { isAdmin } from '../../state/system';
import { list as listed } from '../../text/format';
import { t } from '../../text/t';
import { pageCards, sizeOf, type Card, type CardType } from '../cards';
import { useAutomations } from '../cards/more';
import { siteOf } from '../cards/web';
import { useMadeCards, useSharedPages } from '../made';
import { kindIcon } from '../model';
import { arranging, ensureScreen, pageOf, saveScreen, screenLoaded } from '../screen';
import { forget, idOf, pageAdd } from './ops';
import { choicesOf, draftOf, filledCards, needsCards, onlyOne, sitesOf, type Chosen, type PageDoc } from './shared';
import { typeIcon } from './types';
import './shared-pages.css';

const ShareDialog = lazyPart(() => import('../../pages/settings/Share').then((m) => m.ShareDialog));

const iconOf = (doc: PageDoc): IconName => (isIconName(doc.icon) ? doc.icon : 'page');

/** The home's routines and scenes by name. */
function useRuns() {
  const read = (l: ReturnType<typeof useAutomations>) => l?.map((x) => ({ id: x.document.id, name: x.document.name }));
  return { routines: read(useAutomations('routines')), scenes: read(useAutomations('scenes')) };
}

/** A page drawn small: its cards in their sizes, each with its type's icon, a device's card with that of the kind it asks for. */
export function PageSketch({ doc }: { doc: Pick<PageDoc, 'blanks' | 'cards'> }) {
  const icon = (c: PageDoc['cards'][number]) => {
    const kind = c.type === 'device' && doc.blanks?.find((b) => b.id === c.device?.blank)?.kind;
    return kind ? kindIcon(kind) : typeIcon(c.type as CardType);
  };
  return (
    <div class="page-sketch" aria-hidden="true">
      {doc.cards.slice(0, 24).map((c, i) => (
        <span class={`s-${sizeOf(c as unknown as Card)} t-${c.type}`} key={i}>
          <Icon name={icon(c)} size={16} />
        </span>
      ))}
    </div>
  );
}

/** What a page asks for, shows and needs, before it is installed. */
export function PageAsks({ doc }: { doc: PageDoc }) {
  const here = useMadeCards();
  return (
    <>
      <PageSketch doc={doc} />
      <ul class="stack-sm market-reach">
        {(doc.blanks ?? []).map((b) => (
          <li key={b.id}>{t('market.page.choose', { name: b.name })}</li>
        ))}
        {!doc.blanks?.length && <li>{t('market.page.asks_nothing')}</li>}
        {sitesOf(doc).map((url) => (
          <li key={url}>{t('market.page.web', { site: siteOf(url) })}</li>
        ))}
        {needsCards(doc).map((item) => {
          const card = here?.find((c) => c.item === item);
          return <li key={item}>{card ? t('market.page.card_here', { name: card.document.name }) : t('market.page.card', { name: item })}</li>;
        })}
      </ul>
      <p class="muted small">{t('market.page.held')}</p>
    </>
  );
}

/** The pages made by others that are here, to add one to the screen being edited. */
export function SharedPages({ onClose }: { onClose: () => void }) {
  const [, go] = useLocation();
  const pages = useSharedPages();
  const [using, setUsing] = useState<string | null>(null);
  if (using)
    return (
      <UsePage
        item={using}
        onClose={() => setUsing(null)}
        onAdded={(id) => {
          onClose();
          go(`/page/${id}`);
        }}
      />
    );
  return (
    <Dialog open title={t('pages.title')} description={pages?.length ? t('pages.text') : undefined} onClose={onClose} footer={<Button onClick={onClose}>{t('common.cancel')}</Button>}>
      {!pages ? (
        <p class="muted">{t('common.loading')}</p>
      ) : (
        <div class="shared-list">
          {pages.map((p) => (
            <button type="button" class="shared-page" key={p.item} onClick={() => setUsing(p.item)}>
              <PageSketch doc={p.document} />
              <span class="shared-page-words">
                <span class="shared-page-name">
                  <Icon name={iconOf(p.document)} size={18} /> {p.document.name}
                </span>
                {p.document.summary && <span class="small">{p.document.summary}</span>}
                <span class="small muted">{t('made.from', { publisher: p.item.split('.')[0]! })}</span>
              </span>
            </button>
          ))}
        </div>
      )}
      {isAdmin.value && !away && pages && (
        <p class="muted small">
          {!pages.length && `${t('pages.none')} `}
          <Link href="/settings/marketplace" onClick={onClose}>
            {t('made.to_marketplace')}
          </Link>
        </p>
      )}
    </Dialog>
  );
}

/** Asks what a page shows in this home, then adds it: to the screen being edited, or outside editing to one's own, saved at once. */
export function UsePage({ item, onClose, onAdded }: { item: string; onClose: () => void; onAdded: (id: string) => void }) {
  const doc = useSharedPages()?.find((p) => p.item === item)?.document;
  const made = useMadeCards();
  const { routines, scenes } = useRuns();
  const [chosen, setChosen] = useState<Chosen>({});
  // The choices are the home's things, which the page this is opened on may not show.
  useTopics('devices', 'places');
  // The page is added to the screen as it is kept, so that is read first.
  useEffect(() => ensureScreen(), []);
  if (!doc || !devices.value || !places.value)
    return (
      <Dialog open size="sm" title={t('pages.title')} onClose={onClose}>
        <p class="muted">{t('common.loading')}</p>
      </Dialog>
    );
  const home = { routines: routines ?? [], scenes: scenes ?? [], made: made ?? [] };
  const asks = (doc.blanks ?? []).map((b) => {
    const all = choicesOf(doc, b, home);
    return { b, all, value: chosen[b.id] ?? onlyOne(all) ?? '' };
  });
  const cards = filledCards(doc, Object.fromEntries(asks.map((a) => [a.b.id, a.value])));
  const missing = made ? needsCards(doc).filter((x) => !made.some((c) => c.item === x)) : [];
  const add = () => {
    if (!cards.length || !screenLoaded.peek()) return;
    const id = pageAdd(doc.name, { icon: isIconName(doc.icon) ? doc.icon : undefined, cards });
    if (!id) return;
    if (!arranging.peek()) {
      forget();
      void saveScreen(true);
    }
    onAdded(id);
  };
  return (
    <Dialog
      open
      title={t('pages.use_title', { name: doc.name })}
      description={asks.length ? t('pages.use_text') : undefined}
      onClose={onClose}
      onSubmit={add}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" disabled={!cards.length || !screenLoaded.value}>
            {t('pages.add')}
          </Button>
        </>
      }
    >
      <PageSketch doc={doc} />
      {asks.map(({ b, all, value }) => {
        const same = all.some((c) => c.same);
        return (
          <SelectField
            key={b.id}
            label={b.name}
            value={value}
            disabled={!all.length}
            hint={all.length ? undefined : t('pages.nothing_fits')}
            options={[{ value: '', label: t('pages.leave_out') }, ...all.map((c) => ({ value: c.value, label: c.label, ...(same && !c.same ? { group: t('pages.others') } : {}) }))]}
            onValue={(v) => setChosen({ ...chosen, [b.id]: v })}
          />
        );
      })}
      {missing.length > 0 && (
        <div class="notice tone-info" role="note">
          <Icon name="info" />
          <div class="notice-body">{t('pages.needs', { names: listed(missing) })}</div>
        </div>
      )}
      {!cards.length && <p class="muted small">{t('pages.choose_one')}</p>}
    </Dialog>
  );
}

/** Whether a text is in Latin letters, as what the marketplace shows is (docs/contracts/marketplace.md): the core's check has the last word. */
const latin = (text: string) => ![...text].some((c) => /[\p{L}\p{M}\p{N}]/u.test(c) && !/[\u0020-\u007e\u00c0-\u024f]/.test(c));

/** Shares a page of the screen: names for what others choose, what is left out, then the core's check and the marketplace's form. */
export function SharePage({ page, onClose }: { page: string; onClose: () => void }) {
  const { routines, scenes } = useRuns();
  const p = pageOf(page);
  const draft = useMemo(
    () =>
      // A name not read yet is its id until it is.
      draftOf(p ?? {}, pageCards(page), (type, id) => {
        const list = type === 'routine' ? routines : scenes;
        return list ? list.find((x) => x.id === id)?.name : id;
      }),
    [page, !routines, !scenes],
  );
  const [typed, setTyped] = useState<Record<string, string>>({});
  const [file, setFile] = useState<string | null>(null);
  if (!p) return null;
  const value = (key: string, was: string) => typed[key] ?? was;
  const field = (key: string, label: string, was: string, more: { most?: number; needed?: boolean; free?: boolean; hint?: string } = {}) => (
    <TextField
      key={key}
      label={label}
      value={value(key, was)}
      maxLength={more.most ?? 60}
      required={more.needed !== false}
      hint={more.hint}
      error={more.free || latin(value(key, was)) ? null : t('pages.latin')}
      onValue={(v) => setTyped({ ...typed, [key]: v })}
    />
  );
  /** The cards with words of their own: a name, or a heading or a note. */
  const words = draft.cards.flatMap((c, i) => {
    const text = (c.options as { text?: string } | undefined)?.text;
    return [
      ...(c.name ? [{ key: `name:${i}`, was: String(c.name), label: t(`edit.type_${c.type as CardType}`), free: false, most: 60 }] : []),
      ...(c.type === 'text' && text ? [{ key: `text:${i}`, was: text, label: t('edit.type_text'), free: true, most: 500 }] : []),
    ];
  });
  const named = [
    value('name', p.name),
    value('summary', ''),
    ...draft.blanks.map((b) => value(`blank:${b.id}`, b.name)),
    ...words.filter((w) => !w.free).map((w) => value(w.key, w.was)),
  ];
  const ready = draft.cards.length > 0 && named.every(latin) && value('name', p.name).trim() && draft.blanks.every((b) => value(`blank:${b.id}`, b.name).trim()) && words.every((w) => value(w.key, w.was).trim());
  const check = () => {
    if (!ready) return;
    const name = value('name', p.name).trim();
    const summary = value('summary', '').trim();
    setFile(
      JSON.stringify({
        format: 1,
        type: 'page',
        id: idOf(name, 64).replace(/^[^a-z]+/, '') || 'page',
        name,
        ...(summary ? { summary } : {}),
        ...(isIconName(p.icon) ? { icon: p.icon } : {}),
        ...(draft.blanks.length ? { blanks: draft.blanks.map((b) => ({ id: b.id, type: b.type, name: value(`blank:${b.id}`, b.name).trim(), ...(b.kind ? { kind: b.kind } : {}) })) } : {}),
        cards: draft.cards.map((c, i) => ({
          ...c,
          ...(c.name ? { name: value(`name:${i}`, String(c.name)).trim() } : {}),
          ...(c.type === 'text' ? { options: { ...(c.options as object), text: value(`text:${i}`, (c.options as { text: string }).text).trim() } } : {}),
        })),
      }),
    );
  };
  if (file) return <ShareDialog kind="page" document={file} onClose={onClose} onBack={() => setFile(null)} />;
  return (
    <Dialog
      open
      title={t('share.title_page')}
      description={t('pages.share_text')}
      onClose={onClose}
      onSubmit={check}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" disabled={!ready}>
            {t('pages.check')}
          </Button>
        </>
      }
    >
      {draft.cards.length > 0 ? (
        <>
          <PageSketch doc={draft as unknown as PageDoc} />
          {field('name', t('arrange.page_name'), p.name)}
          {field('summary', t('pages.summary'), '', { most: 200, needed: false })}
          {draft.blanks.length > 0 && (
            <section class="sheet-section">
              <h3 class="control-title">{t('pages.asks')}</h3>
              <p class="small muted">{t('pages.asks_hint')}</p>
              {draft.blanks.map((b) => field(`blank:${b.id}`, b.was, b.name))}
            </section>
          )}
          {words.length > 0 && (
            <section class="sheet-section">
              <h3 class="control-title">{t('pages.words')}</h3>
              {words.map((w) => field(w.key, w.label, w.was, { most: w.most, free: w.free }))}
            </section>
          )}
        </>
      ) : (
        <p>{t('pages.nothing_to_share')}</p>
      )}
      {draft.left.length > 0 && (
        <section class="sheet-section">
          <h3 class="control-title">{t('pages.left')}</h3>
          <ul class="stack-sm market-reach">
            {draft.left.map((x) => (
              <li key={x}>{t(`pages.left.${x}`)}</li>
            ))}
          </ul>
        </section>
      )}
    </Dialog>
  );
}
