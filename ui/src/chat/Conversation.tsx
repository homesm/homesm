// A conversation (`/chat/<cv>`; docs/development/ui.md, "Chat"):
// its name, which
// opens "Who reads this", its pins, what the home hears where it is a member;
// the messages in the order of their places, a page of older ones at a time,
// those that wait on the device below every stored one; who is writing; and
// the writing field. Its topic is held while it is open (store.ts), and its
// read mark moves while it is on the screen.
//
// - The messages are a list whose items read writer, time and text; the
//   arrow keys move between them, Enter opens one's menu. New messages from
//   others are said in a polite live region; writing marks in none.
// - Its name and Back stay at the top while the messages scroll, and "is
//   writing" with the writing field at the foot above the bar; the newest is
//   shown by going to the page's very end, where the list ends above them.
//   However short it is, the page (`chat-conv`) fills the height the shell
//   leaves it, its messages just above the foot (chat.css).
// - It is drawn in the person's own view, Bubbles until they choose or
//   Standard (api.ts viewOf), which a choice on Settings › Chat changes at
//   once.
// - Being out of it says so and shows nothing of it any more.
// - Earlier messages load when the top of the list comes into view, and a
//   button there does the same for a keyboard. While earlier pages are read
//   the copy may let go of its newest end (sync.ts): the end of the list then
//   offers the newer ones, which come again when it comes into view after the
//   person scrolled, or by its button.
// - Opened at a message (a search's find): the page around it is read when
//   the copy does not hold it, and the message is shown with the focus.
import { useEffect, useMemo, useRef, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { Avatar } from '../kit/avatar';
import { Icon } from '../kit/icons';
import { Button, cx, Empty, IconButton, Spinner } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { errorText } from '../state/errors';
import { connection } from '../state/live';
import { loadPeople, session } from '../state/system';
import { toast } from '../state/toasts';
import { when } from '../text/format';
import { t } from '../text/t';
import { ApiError } from '../api/client';
import { chat, viewOf, type Message } from './api';
import { Actions } from './Actions';
import { Items, useToday, WaitingView, type Ctx } from './Message';
import { nameOf } from './names';
import { applyAnswer, around, discard, older, open, press, seen, sendAgain, target, toNewest, waiting, type Held } from './store';
import { Writer, type Replying } from './Writer';
import { present } from './sync';
import { authorName, homeIn, KINDS, MARKS_MEMBERS_MAX, nameIn, partsLine, plainText, seenUnder } from './words';

export { KINDS };
/** "Who reads this", loaded when it is first opened. */
const WhoReads = lazyPart(() => import('./Who').then((m) => m.WhoReads));
/** How close to the end of the list (px) still counts as reading the newest: new messages then scroll into view. */
const NEAR_END = 120;

/** Holds the conversation open while the page shows it. */
function useHeld(cv: string): Held | undefined {
  const [h, setH] = useState<Held>();
  useEffect(() => {
    const o = open(cv);
    setH(o.held);
    return () => {
      o.close();
      setH(undefined);
    };
  }, [cv]);
  // The faces' pictures: the people's own (state/presence.ts, pictureOf), else as chat gives them.
  useEffect(() => void loadPeople(), []);
  return h;
}

const reduced = () => typeof matchMedia === 'function' && matchMedia('(prefers-reduced-motion: reduce)').matches;

/** Calls `f` when the element comes into view, while `on`; observed anew whenever `again` changes, so that one still in view asks again. */
function useInView(ref: { current: Element | null }, on: boolean, again: unknown, f: () => void) {
  const call = useRef(f);
  call.current = f;
  useEffect(() => {
    const el = ref.current;
    if (!on || !el || typeof IntersectionObserver !== 'function') return;
    const io = new IntersectionObserver((seen) => {
      if (seen.some((x) => x.isIntersecting)) call.current();
    });
    io.observe(el);
    return () => io.disconnect();
  }, [on, again]);
}

export function ConversationPage({ cv, now: from }: { cv: string; now?: number }) {
  const held = useHeld(cv);
  const me = session.value?.person.id ?? '';
  const view = viewOf(me);
  const now = useToday(from);
  void held?.tick.value;
  const copy = held?.copy;
  const h = copy?.header;
  const online = connection.value === 'open';
  const [who, setWho] = useState(false);
  const [menuOf, setMenuOf] = useState<Message | undefined>();
  const [replying, setReplying] = useState<Replying | undefined>();
  const [editing, setEditing] = useState<Message | undefined>();
  const [focus, setFocus] = useState<string | undefined>();
  const [said, setSaid] = useState('');
  const [loadingOlder, setLoadingOlder] = useState(false);
  const lastName = useRef('');
  const announced = useRef<number | undefined>(undefined);
  const listRef = useRef<HTMLOListElement>(null);
  const endRef = useRef<HTMLDivElement>(null);
  const topRef = useRef<HTMLDivElement>(null);
  const newerRef = useRef<HTMLDivElement>(null);
  const nearEnd = useRef(true);
  /** The person scrolled since the page was opened at a message: only then does the end bring the newer ones by itself. */
  const scrolled = useRef(false);
  const olderBusy = useRef(false);
  /** The writing field: Reply and Edit give it the cursor in the press itself (a phone opens its keyboard only then). */
  const fieldRef = useRef<HTMLTextAreaElement>(null);
  const toField = () => fieldRef.current?.focus();

  const stored = copy?.list() ?? [];
  const keys = new Set(stored.map((m) => m.client_id).filter(Boolean));
  const waits = waiting(cv).filter((w) => !keys.has(w.key));
  const gone = copy?.gone ?? new Map();
  if (h) lastName.current = nameOf(h, me);
  const seenBy = useMemo(() => seenUnder(h, stored, me), [held?.tick.value, h]);
  const newest = stored.at(-1);

  const aimed = target.value?.cv === cv ? target.value.id : undefined;
  // The read mark moves while the conversation is on the screen; opened at a message, once the page around it is.
  useEffect(() => {
    if (!copy?.epoch || !newest || aimed) return;
    // Read up to what is shown: while newer ones are left, the newest drawn.
    const mark = () => {
      if (!document.hidden) seen(cv, copy.newer ? newest.place : copy.last);
    };
    mark();
    document.addEventListener('visibilitychange', mark);
    return () => document.removeEventListener('visibilitychange', mark);
  }, [cv, copy?.epoch, copy?.last, copy?.newer, newest?.place, aimed]);

  // Opened at a message: the page around it, then the message with the focus.
  useEffect(() => {
    if (!aimed || !copy?.epoch) return;
    nearEnd.current = false;
    scrolled.current = false;
    around(cv, aimed).then(
      () => {
        target.value = undefined;
        setFocus(aimed);
        // Drawn with the page around it: then scrolled to and given the focus.
        setTimeout(() => {
          const el = listRef.current?.querySelector?.<HTMLElement>(`[data-id="${aimed}"]`);
          el?.scrollIntoView?.({ block: 'center' });
          el?.focus();
        });
      },
      (e) => {
        target.value = undefined;
        toast({ tone: 'warn', text: errorText(e) });
      },
    );
  }, [aimed, copy?.epoch]);

  // New messages from others are said in the live region; the first state is not.
  useEffect(() => {
    if (!newest) return;
    const before = announced.current;
    announced.current = Math.max(before ?? 0, newest.place);
    if (before === undefined) return;
    const fresh = stored.filter((m) => m.place > before && m.kind === 'text' && !m.removed && !(m.author.kind === 'person' && m.author.id === me));
    if (fresh.length) setSaid(fresh.map((m) => `${authorName(h, gone, m.author)}: ${plainText(m, h, gone)}`).join('\n'));
  }, [newest?.place]);

  // The newest stays in view while the person reads the newest: the page goes to its very end, where the list ends above
  // the writing field and the bar (a message scrolled into view at the window's foot would be under them). At once when
  // the conversation opens, and when the person's view comes after it was first drawn (every message's height changes);
  // smoothly after.
  const opened = useRef(false);
  const drawnIn = useRef(view);
  useEffect(() => {
    const anew = !opened.current || drawnIn.current !== view;
    drawnIn.current = view;
    if (!nearEnd.current || copy?.newer || (!newest && !waits.length)) return;
    window.scrollTo?.({ top: document.documentElement.scrollHeight, behavior: anew || reduced() ? 'auto' : 'smooth' });
    if (newest) opened.current = true;
  }, [newest?.place, waits.length, view]);
  // The foot grows (lines typed, the faces after @): while the person is at the end it stays there, so the foot covers nothing.
  const footRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const foot = footRef.current;
    if (!foot || !window.ResizeObserver) return;
    const o = new ResizeObserver(() => void (nearEnd.current && !copy?.newer && window.scrollTo?.({ top: document.documentElement.scrollHeight, behavior: 'auto' })));
    o.observe(foot);
    return () => o.disconnect();
  }, [!h, copy?.newer]);
  useEffect(() => {
    const onScroll = () => {
      scrolled.current = true;
      const r = endRef.current?.getBoundingClientRect?.();
      nearEnd.current = !r || r.top < window.innerHeight + NEAR_END;
    };
    addEventListener('scroll', onScroll, { passive: true });
    return () => removeEventListener('scroll', onScroll);
  }, []);

  /** The next page of earlier messages: one at a time. */
  const showOlder = async () => {
    if (olderBusy.current) return;
    olderBusy.current = true;
    setLoadingOlder(true);
    try {
      await older(cv);
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      olderBusy.current = false;
      setLoadingOlder(false);
    }
  };
  // The top of the list in view loads the page before it; the end, after the person scrolled, the newer ones.
  useInView(topRef, !!copy?.older, stored[0]?.place, () => void showOlder());
  useInView(newerRef, !!copy?.newer, newest?.place, () => {
    if (scrolled.current) toNewest(cv);
  });

  if (!held) return <Loading />;
  if (held.refused.value)
    return (
      <div class="page">
        <Empty icon="warn" title={held.refused.value === 'chat_off' ? t('chat.why.chat_off') : errorText(new ApiError(0, held.refused.value as never))} action={<BackToChat />} />
      </div>
    );
  if (copy?.out)
    return (
      <div class="page">
        <Empty icon="info" title={t('chat.out', { name: lastName.current || t('chat.this_conversation') })} action={<BackToChat />} />
      </div>
    );
  if (!h || !copy) return <Loading />;
  if (!KINDS.has(h.kind))
    return (
      <div class="page">
        <Empty icon="info" title={nameOf(h, me) || h.kind} action={<BackToChat />}>
          {t('chat.kind_unknown')}
        </Empty>
      </div>
    );

  const x: Ctx = {
    cv,
    h,
    gone,
    me,
    online,
    focused: focus ?? stored.findLast((m) => m.kind === 'text' && !m.removed && !m.hidden)?.id,
    focus: setFocus,
    menu: (m) => setMenuOf(m),
    react: (m, emoji) => {
      const mine = m.reactions?.find((r) => r.emoji === emoji)?.people.includes(me);
      (mine ? chat.unreact(cv, m.id, emoji) : chat.react(cv, m.id, emoji)).then(
        (a) => applyAnswer(cv, a),
        (e) => toast({ tone: 'warn', text: errorText(e) }),
      );
    },
    answer: (m, button) => void press(cv, m, button).catch((e) => toast({ tone: 'warn', text: errorText(e) })),
    unhide: (m) => {
      chat.unhide(cv, m.id).catch((e) => toast({ tone: 'warn', text: errorText(e) }));
    },
  };
  const name = nameOf(h, me);
  const people = present(h).length;
  const typing = people <= MARKS_MEMBERS_MAX ? held.typing.value : [];

  const moveFocus = (e: KeyboardEvent) => {
    if (e.key !== 'ArrowUp' && e.key !== 'ArrowDown' && e.key !== 'Home' && e.key !== 'End') return;
    const items = [...(listRef.current?.querySelectorAll<HTMLElement>('li.chat-msg[data-id]') ?? [])];
    if (!items.length) return;
    const i = items.findIndex((el) => el === document.activeElement);
    const next = e.key === 'Home' ? 0 : e.key === 'End' ? items.length - 1 : Math.max(0, Math.min(items.length - 1, (i < 0 ? items.length : i) + (e.key === 'ArrowDown' ? 1 : -1)));
    const el = items[next];
    if (!el) return;
    e.preventDefault();
    setFocus(el.dataset.id);
    el.focus();
  };


  return (
    <div class="page chat-page chat-conv chat-scope">
      <header class="page-head chat-head">
        <Link href="/chat" class="icon-btn page-back" aria-label={t('chat.back')} title={t('chat.back')}>
          <Icon name="back" />
        </Link>
        <div class="page-titles">
          <h1 class="page-title">
            <button type="button" class="chat-title" aria-haspopup="dialog" onClick={() => setWho(true)}>
              {name}
              <span class="visually-hidden">{`, ${t('chat.who_reads')}`}</span>
            </button>
          </h1>
          <p class="page-sub">{t('chat.people_count', { count: people })}</p>
        </div>
        <div class="page-actions">
          <IconButton icon="users" label={t('chat.who_reads')} onClick={() => setWho(true)} />
        </div>
      </header>

      {homeIn(h) && (
        <p class="chat-hears">
          <Icon name="home" size={16} />
          {h.home_hears === 'everything' ? t('chat.hears.everything') : t('chat.hears.mentions')}
        </p>
      )}

      {h.pins.length > 0 && (
        <section class="chat-pins" aria-label={t('chat.pins')}>
          <ul>
            {h.pins.map((p) => (
              <li key={p.message} class="chat-pin">
                <Icon name="pin" size={16} />
                <button
                  type="button"
                  class="chat-pin-line"
                  onClick={() => {
                    const el = listRef.current?.querySelector<HTMLElement>(`[data-id="${p.message}"]`);
                    el?.scrollIntoView?.({ block: 'center' });
                    el?.focus();
                  }}
                >
                  {p.line || t('chat.pin_no_words')}
                </button>
                {p.until && <span class="chat-quiet">{t('chat.pin_until', { when: when(p.until) })}</span>}
                {online && <IconButton icon="x" size="sm" label={t('chat.unpin')} onClick={() => void chat.unpin(cv, p.message).catch((e) => toast({ tone: 'warn', text: errorText(e) }))} />}
              </li>
            ))}
          </ul>
        </section>
      )}

      {copy.older && (
        <div class="chat-older" ref={topRef}>
          <Button size="sm" busy={loadingOlder} onClick={() => void showOlder()}>
            {t('chat.older')}
          </Button>
        </div>
      )}

      {!stored.length && !waits.length && <p class="chat-quiet chat-empty">{t('chat.no_messages')}</p>}
      <ol class={cx('chat-list', view === 'bubbles' && 'is-bubbles', h.kind === 'direct' && 'is-direct')} ref={listRef} aria-label={t('chat.messages_of', { name })} onKeyDown={moveFocus}>
        <Items
          stored={stored}
          waits={waits}
          x={x}
          now={now}
          seen={seenBy}
          wait={(w) => (
            <WaitingView
              w={w}
              x={x}
              online={online}
              again={() => sendAgain(w.key)}
              discard={() => discard(w.key)}
              reply={() => {
                setEditing(undefined);
                setReplying({ key: w.key, label: `${nameIn(h, gone, me)}: ${partsLine(w.parts)}`, home: false });
                toField();
              }}
            />
          )}
        />
      </ol>
      {copy.newer && (
        <div class="chat-older" ref={newerRef}>
          <Button size="sm" onClick={() => toNewest(cv)}>
            {t('chat.newer')}
          </Button>
        </div>
      )}
      <div ref={endRef} />

      {/* The foot: "is writing" above the writing field, both kept above the bar while the messages scroll. */}
      <div class="chat-bottom" ref={footRef}>
        {/* Outside any live region, and read by a screen reader where the person comes to it. */}
        <p class="chat-typing">
          {typing.length > 0 && (
            <>
              {typing.slice(0, 3).map((p) => (
                <Avatar key={p} id={p} name={nameIn(h, gone, p)} colour={h.people.find((x) => x.id === p)?.colour} picture={h.people.find((x) => x.id === p)?.picture} size="sm" status={false} />
              ))}
              {typing.length === 1 ? t('chat.typing', { name: nameIn(h, gone, typing[0]) }) : t('chat.typing_more', { name: nameIn(h, gone, typing[0]), count: typing.length - 1 })}
            </>
          )}
        </p>
        <div class="visually-hidden" aria-live="polite" aria-atomic="true">
          {said}
        </div>

        {h.read_only ? (
          <p class="chat-read-only">{t('chat.read_only')}</p>
        ) : (
          <Writer
            cv={cv}
            h={h}
            me={me}
            online={online}
            epoch={copy.epoch}
            replying={replying}
            endReply={() => setReplying(undefined)}
            editing={editing}
            endEdit={() => setEditing(undefined)}
            fieldRef={fieldRef}
          />
        )}
      </div>

      {menuOf && (
        <Actions
          cv={cv}
          m={menuOf}
          h={h}
          me={me}
          gone={gone}
          online={online}
          close={() => setMenuOf(undefined)}
          reply={() => {
            const m = menuOf;
            setEditing(undefined);
            setReplying({ to: m.id, label: `${authorName(h, gone, m.author)}: ${plainText(m, h, gone).split('\n')[0]?.slice(0, 100) ?? ''}`, home: m.author.kind === 'home' });
            toField();
          }}
          edit={() => {
            setReplying(undefined);
            setEditing(menuOf);
            toField();
          }}
        />
      )}
      {who && <WhoReads h={h} me={me} close={() => setWho(false)} />}
    </div>
  );
}

function Loading() {
  return (
    <div class="page center-page" aria-busy="true">
      <Spinner label={t('common.loading')} />
    </div>
  );
}

function BackToChat() {
  return (
    <Link href="/chat" class="btn btn-secondary">
      <span class="btn-label">{t('chat.back')}</span>
    </Link>
  );
}
