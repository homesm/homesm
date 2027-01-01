// The demo's tour (docs/development/ui.md, "A demo"): about fifteen stops through the home, each a title,
// one sentence and a link into the app, ticked once visited; and "See it as", the people a visitor may
// look as. On a wide screen it stands beside the page. On a phone and a tablet the list is a sheet that
// shows on request and gives way as soon as the page is used; while a stop is shown a small card says what
// to look at and leads to the next, one line on a phone once the page is touched. It never takes the
// page's focus by itself and covers no whole screen. A chunk of its own, loaded in a demo when it shows.
import type { ComponentChildren } from 'preact';
import { useEffect, useRef, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { away, here, openHome } from '../api/client';
import { Avatar } from '../kit/avatar';
import { Icon } from '../kit/icons';
import { Button, IconButton, cx } from '../kit/kit';
import { screenKind } from '../state/menu';
import { panel, type PanelChoice } from '../state/panel';
import { loadPeople, people, session } from '../state/system';
import { t, tx } from '../text/t';
import { keepClear } from './clear';
import { seeAs, visitors, type Visitor } from './door';
import { beside, greeted, setTour, small, tour } from './seen';
import { findStops, inTurn, whoIs, type Found, type StopId, type Target } from './stops';
import './tour.css';

const title = (id: StopId, to?: Target) => (id === 'homes' ? t('tour.homes', { count: to?.count ?? 2 }) : t(`tour.${id}`));
const sentence = (id: StopId) => t(`tour.${id}_text`);

/** Words about one of the story's people, by their name; none for another's. */
const about = (what: 'sees' | 'now', name: string) => tx(`tour.${what}_${whoIs(name)}`, '');

/** A stop as the tour remembers it seen. */
const mark = (id: StopId) => `${session.value?.person.id ?? ''}/${id}`;

/** Where the wall panel a stop shows waits while the page loads again in its home. */
const PANEL = 'homesm.demo.panel';

/** Shows the wall panel, for now only: the next page load is the visitor's own again. `later`: once the page has loaded in another home. */
function showPanel(p: PanelChoice, later: boolean) {
  if (!later) return void (panel.value = p);
  try {
    sessionStorage.setItem(PANEL, JSON.stringify(p));
  } catch {
    /* storage may be off: the home screen shows instead */
  }
}

/** Shows the wall panel that waited, once. */
function showWaiting() {
  try {
    const p = JSON.parse(sessionStorage.getItem(PANEL) ?? 'null') as PanelChoice | null;
    sessionStorage.removeItem(PANEL);
    if (p) panel.value = p;
  } catch {
    /* none waited */
  }
}

/** While `on`: calls `then` when the visitor uses the page, by a touch or the wheel outside the tour. */
function usePageTouched(on: boolean, then: () => void) {
  useEffect(() => {
    if (!on) return;
    const heard = (e: Event) => !(e.target as Element | null)?.closest?.('.tour, .banner-demo') && then();
    addEventListener('pointerdown', heard, true);
    addEventListener('wheel', heard, { capture: true, passive: true });
    return () => {
      removeEventListener('pointerdown', heard, true);
      removeEventListener('wheel', heard, true);
    };
  }, [on]);
}

export function Tour() {
  const [path, go] = useLocation();
  const [found, setFound] = useState<Found | null>(null);
  const s = tour.value;
  useEffect(showWaiting, []);
  const asking = s.view !== 'hello';
  useEffect(() => {
    if (asking) void findStops().then(setFound);
  }, [asking]);
  const covers = s.view === 'stops' && !beside();
  /** The list gives way to the page. */
  const giveWay = () => setTour({ view: small(tour.peek().at) });
  const first = useRef(path);
  useEffect(() => {
    if (covers && path !== first.current) giveWay();
    first.current = path;
  }, [path]);
  usePageTouched(covers, giveWay);
  // The greeting shows once, on the first page: another page, and on a phone a touch of this one, folds it into the
  // banner's button, and so does the next visit.
  const greets = s.view === 'hello';
  const greetedAt = useRef(path);
  useEffect(() => {
    if (greets) greeted();
  }, [greets]);
  useEffect(() => {
    if (greets && path !== greetedAt.current) setTour({ view: 'closed' });
  }, [path]);
  usePageTouched(greets && screenKind.value === 'phone', () => setTour({ view: 'closed' }));
  const stops = inTurn(found);
  const now = stops.findIndex(({ id }) => id === s.at);

  /** Goes to a stop, which counts as seen; the panel gives way to a small card where it would cover the page. */
  const visit = (id: StopId) => {
    const to = found?.[id];
    if (!to) return;
    setTour({ at: id, seen: [...new Set([...tour.peek().seen, mark(id)])], view: beside() ? 'stops' : 'stop' });
    if (to.panel) showPanel({ page: '', ...(to.panel.id ? { id: to.panel.id } : {}) }, !!(here || away));
    if (to.home) {
      if (here?.id !== to.home.id) openHome(to.home, to.path);
      else go(to.path);
    } else if (here || away) openHome(null, to.path);
    else go(to.path);
  };
  const next = stops[now + 1];
  const close = () => setTour({ view: 'closed' });
  const all = () => setTour({ view: 'stops' });

  if (s.view === 'hello')
    return (
      <Small onClose={close}>
        <h2 class="tour-name">{t('tour.title')}</h2>
        <p class="tour-text">{t('tour.hello')}</p>
        <div class="tour-foot">
          <Button variant="primary" size="sm" icon="eye" onClick={all}>
            {t('tour.start')}
          </Button>
        </div>
      </Small>
    );
  // Read anew after another home was opened: the card comes with what it says, not the whole panel first.
  if (s.view !== 'stops' && !found) return null;
  const me = session.value?.person;
  if (s.view === 'as' && me)
    return (
      <Small onClose={close}>
        <div role="status">
          <h2 class="tour-name">{t('tour.as_now', { name: me.name })}</h2>
          <p class="tour-text">{about('now', me.name)}</p>
        </div>
        <div class="tour-foot">
          {next && (
            <Button variant="primary" size="sm" onClick={() => visit(next.id)}>
              {t('tour.first_named', { name: title(next.id, next.to) })}
            </Button>
          )}
          <WayBack size="sm" />
        </div>
      </Small>
    );
  const at = stops[now];
  if (s.view === 'stop' && at)
    return (
      <Small onClose={close}>
        <Step key={at.id} name={title(at.id, at.to)} count={t('tour.count', { n: now + 1, count: stops.length })} text={next ? sentence(at.id) : `${sentence(at.id)} ${t('tour.done')}`}>
          {next && (
            <Button variant="primary" size="sm" onClick={() => visit(next.id)}>
              {t('tour.next')}
            </Button>
          )}
          <IconButton icon="list" size="sm" label={t('tour.all')} onClick={all} />
        </Step>
      </Small>
    );
  return <Stops found={found} visit={visit} next={next?.id} onClose={close} />;
}

/** The stop shown now: its name, what leads on, and what to look at, which on a phone folds away while the page is used. */
function Step({ name, count, text, children }: { name: string; count: string; text: string; children: ComponentChildren }) {
  const [told, tell] = useState(true);
  const phone = screenKind.value === 'phone';
  usePageTouched(phone && told, () => tell(false));
  const words = (
    <>
      <span class="tour-stop-name">{name}</span>
      <span class="tour-count num">{count}</span>
    </>
  );
  return (
    <>
      <div class="tour-line">
        {phone ? (
          <button type="button" class="tour-words tour-tell" aria-expanded={told} onClick={() => tell(!told)}>
            {words}
          </button>
        ) : (
          <div class="tour-words">{words}</div>
        )}
        {children}
      </div>
      <div role="status">{(told || !phone) && <p class="tour-text">{text}</p>}</div>
    </>
  );
}

/** The small card: the greeting of a first visit, whom one looks as from now on, and the stop shown now. */
function Small({ onClose, children }: { onClose: () => void; children: ComponentChildren }) {
  const box = useRef<HTMLElement>(null);
  // The page keeps the card's height free below it, what it says for a moment stands above the card, and the card
  // above what stays in its place on the page (clear.ts).
  useEffect(() => {
    const root = document.documentElement;
    const el = box.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const o = new ResizeObserver(() => root.style.setProperty('--tour-h', `${el.offsetHeight}px`));
    o.observe(el);
    const free = keepClear(el);
    return () => {
      free();
      o.disconnect();
      root.style.removeProperty('--tour-h');
    };
  }, []);
  return (
    <aside class="tour tour-small" aria-label={t('tour.title')} ref={box}>
      {children}
      <IconButton icon="x" size="sm" class="tour-x" label={t('common.close')} onClick={onClose} />
    </aside>
  );
}

function Stops({ found, visit, next, onClose }: { found: Found | null; visit: (id: StopId) => void; next?: StopId; onClose: () => void }) {
  const s = tour.value;
  const stops = inTurn(found);
  const seen = stops.filter(({ id }) => s.seen.includes(mark(id))).length;
  const list = useRef<HTMLOListElement>(null);
  // The stop shown now is in view in the list, also after another home was opened.
  useEffect(() => {
    list.current?.querySelector?.('[aria-current]')?.scrollIntoView({ block: 'nearest' });
  }, [s.at, !!found]);
  return (
    <aside class="tour tour-panel" aria-label={t('tour.title')}>
      <header class="tour-head">
        <div>
          <h2 class="tour-name">{t('tour.title')}</h2>
          {found && <p class="tour-count num">{t('tour.seen', { seen, count: stops.length })}</p>}
        </div>
        <IconButton icon="x" label={t('common.close')} onClick={onClose} />
      </header>
      <div class="tour-body">
        {visitors.value.length > 1 && <SeeItAs />}
        <ol class="tour-stops" ref={list} aria-busy={!found}>
          {stops.map(({ id, icon, to }) => {
            const been = s.seen.includes(mark(id));
            return (
              <li key={id}>
                <button type="button" class={cx('tour-stop', s.at === id && 'is-on')} aria-current={s.at === id ? 'step' : undefined} onClick={() => visit(id)}>
                  <span class={cx('tour-icon', been && 'is-seen')}>
                    <Icon name={been ? 'check' : icon} size={18} />
                  </span>
                  <span class="tour-words">
                    <span class="tour-stop-name">
                      {title(id, to)}
                      {been && <span class="visually-hidden">, {t('tour.been')}</span>}
                    </span>
                    <span class="tour-stop-text">{sentence(id)}</span>
                  </span>
                </button>
              </li>
            );
          })}
        </ol>
      </div>
      <footer class="tour-foot">
        {found &&
          (next ? (
            <Button variant="primary" block onClick={() => visit(next)}>
              {t(s.at ? 'tour.next_named' : 'tour.first_named', { name: title(next, found[next]) })}
            </Button>
          ) : (
            <p class="tour-text">{t('tour.done')}</p>
          ))}
        <p class="tour-made">{t('tour.made')}</p>
      </footer>
    </aside>
  );
}

/** Back to the person a visitor comes as, while they look as another. */
function WayBack({ size }: { size?: 'sm' }) {
  const first = visitors.value[0];
  const me = session.value?.person;
  return first && me && me.id !== first.person ? (
    <Button icon="back" size={size} onClick={() => seeAs(first.person)}>
      {t('tour.as_back', { name: first.name })}
    </Button>
  ) : null;
}

/** The people a visitor may look as, the one they are now marked, what is different for them, and the way back to the first. */
function SeeItAs() {
  useEffect(() => void loadPeople(), []);
  const me = session.value?.person;
  const first = visitors.value[0]!;
  const now = me?.name ?? first.name;
  return (
    <section class="tour-as" aria-labelledby="tour-as">
      <h3 class="tour-sub" id="tour-as">
        {t('tour.as_title')}
      </h3>
      <ul class="tour-people">
        {visitors.value.map((v) => {
          const on = me?.id === v.person;
          return (
            <li key={v.person}>
              <button type="button" class={cx('tour-person', on && 'is-on')} aria-pressed={on} onClick={() => !on && seeAs(v.person)}>
                <Avatar id={v.person} name={v.name} colour={people.value?.find((p) => p.id === v.person)?.colour} status={false} />
                <span class="tour-words">
                  <span class="tour-stop-name">{v.name}</span>
                  <Sees v={v} />
                </span>
              </button>
            </li>
          );
        })}
      </ul>
      <p class="tour-text">
        {t('tour.as_now', { name: now })} {about('now', now)}
      </p>
      <WayBack />
    </section>
  );
}

/** What a person sees, in a few words. */
function Sees({ v }: { v: Visitor }) {
  const words = about('sees', v.name);
  return words ? <span class="tour-stop-text">{words}</span> : null;
}
