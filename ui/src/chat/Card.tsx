// The Chat card of the home screen (docs/development/ui.md, "The Chat card
// and a wall panel"): one
// conversation, its pins and its newest messages drawn with the pages' own
// parts, and a field to write. A chunk of chat's own part, loaded with the
// first one shown; the home screen's registry (home/Card.tsx) holds only its
// door.
//
// - It is drawn in the signed-in person's own view, Bubbles until they choose
//   or Standard (api.ts viewOf), on a wall panel too, with the lines between
//   days as on the conversation's page.
// - It shows its conversation only to a reader who is a member: to anyone
//   else, with chat off, and for a person without chat it shows nothing, not
//   even the conversation's name (while arranging, a card that says only
//   that it is a conversation). It never shows the row Home.
// - Its conversation's topic is held while it is shown, as an open
//   conversation's is (store.ts), but it does not count as open for reading:
//   it moves no read mark, so alerts for its conversation come as usual.
//   Reading is done on the conversation's own page, which its name opens. A message's "⋯"
//   (holding it, right-clicking it, Enter) opens the conversation at that
//   message, where its menu is: the card itself is for reading and writing.
// - On a wall panel it shows only on a panel the hub knows that has a PIN,
//   drawn in the panel's text size, and offers only reading, writing, and
//   changing or removing what was written at that panel in the last 5
//   minutes: no reaction, pin or button (the home's buttons are shown without
//   action), no reply, no "Who reads this", search or saving. Writing there
//   asks "Who is writing?" with the members' faces and "Someone", and sends
//   the message marked as written at that panel (`via`). It moves no read
//   mark, sends no writing mark and shows no alert or count (store.ts and
//   state/chat.ts hold none in panel mode).
//
// `ChatPick` is what the gallery offers when a Chat card is added: the
// person's conversations, Family first.
import { useEffect, useRef, useState } from 'preact/hooks';
import { Link, useLocation } from 'wouter-preact';
import { ApiError } from '../api/client';
import { Avatar } from '../kit/avatar';
import { confirm, Dialog } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button, cx, Row, Spinner } from '../kit/kit';
import type { CardProps } from '../home/cards/frame';
import type { CardSize } from '../home/cards';
import { arranging } from '../home/screen';
import { errorText } from '../state/errors';
import { connection } from '../state/live';
import { panel } from '../state/panel';
import { panelHub } from '../state/panel-hub';
import { loadPeople, session, system } from '../state/system';
import { toast } from '../state/toasts';
import { t } from '../text/t';
import { chat, viewOf, type Conversation, type Message, type Summary } from './api';
import { Items, useToday, WaitingView, type Ctx } from './Message';
import { nameOf } from './names';
import type { Via } from './queue';
import { applyAnswer, discard, open, press, sendAgain, target, waiting, type Held } from './store';
import { closeSheet, Writer, type Replying } from './Writer';
import { homeIn, KINDS, nameIn, partsLine } from './words';
import './chat.css';

/** The newest messages a card shows at each size; a Chat card is never small. */
export const CARD_FIT: Record<CardSize, number> = { small: 3, wide: 3, large: 6, full: 8 };
/** How long a message written at a wall panel may be changed or removed there (the contract's 5 minutes). */
export const PANEL_CHANGE_MS = 5 * 60_000;

/** Whether a message was written at this wall panel in the last 5 minutes, and so may be changed or removed there. */
export function panelMay(m: Message, pn: string | undefined, now: number): boolean {
  return !!pn && m.via?.panel === pn && !m.removed && m.kind === 'text' && now - Date.parse(m.at) < PANEL_CHANGE_MS;
}

/** When the next of these messages stops being changeable at this panel: the card is drawn again then. */
export function nextPanelEnd(list: Message[], pn: string | undefined, now: number): number | undefined {
  let next: number | undefined;
  for (const m of list) {
    if (!panelMay(m, pn, now)) continue;
    const end = Date.parse(m.at) + PANEL_CHANGE_MS;
    if (next === undefined || end < next) next = end;
  }
  return next;
}

export function ChatCard({ card, size }: CardProps<'chat'>) {
  const on = !!system.value?.chat && !!session.value?.chat;
  const pn = panel.value;
  // A wall panel shows a Chat card only while the hub knows it with a PIN: leaving panel mode then needs it.
  const wall = !!pn && !(pn.id && panelHub.value?.pin);
  if (!on || wall) return <Nothing />;
  return <Shown key={card.options.conversation} cv={card.options.conversation} size={size} pn={pn?.id} />;
}

/** What a card shows of a conversation it may not show: nothing, and while arranging only that it is a conversation. */
function Nothing() {
  return arranging.value ? (
    <div class="tile card chat-card is-off">
      <p class="chat-card-head">
        <Icon name="chat" size={18} />
        {t('chat.card.nothing')}
      </p>
    </div>
  ) : null;
}

/** Holds the conversation's topic while the card shows it; not as open for reading: the card moves no read mark, so alerts for it come as usual. */
function useHeld(cv: string): Held | undefined {
  const [h, setH] = useState<Held>();
  useEffect(() => {
    const o = open(cv, false);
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

/** The time now, drawn again at `next`, exactly. */
function useNow(next: (now: number) => number | undefined): number {
  const [now, setNow] = useState(() => Date.now());
  const at = next(now);
  useEffect(() => {
    if (at === undefined) return;
    const tm = setTimeout(() => setNow(Date.now()), Math.max(0, at - Date.now()));
    return () => clearTimeout(tm);
  }, [at]);
  return now;
}

function Shown({ cv, size, pn }: { cv: string; size: CardSize; pn?: string }) {
  const held = useHeld(cv);
  void held?.tick.value;
  const me = session.value?.person.id ?? '';
  const copy = held?.copy;
  const h = copy?.header;
  const online = connection.value === 'open';
  const [, go] = useLocation();
  const [menuOf, setMenuOf] = useState<Message | undefined>();
  const [replying, setReplying] = useState<Replying | undefined>();
  const [editing, setEditing] = useState<Message | undefined>();
  const [focus, setFocus] = useState<string | undefined>();
  const [asking, setAsking] = useState<((v: Via | null) => void) | undefined>();
  /** The writing field: Reply and Edit give it the cursor in the press itself. */
  const fieldRef = useRef<HTMLTextAreaElement>(null);
  const stored = copy?.list() ?? [];
  const now = useNow((n) => (pn ? nextPanelEnd(stored, pn, n) : undefined));
  const today = useToday();

  // Not a member, out of it, refused or a kind this version does not open: nothing, not even its name.
  if (!held) return <Loading />;
  if (held.refused.value || copy?.out) return <Nothing />;
  if (!h || !copy) return <Loading />;
  if (!KINDS.has(h.kind)) return <Nothing />;

  const keys = new Set(stored.map((m) => m.client_id).filter(Boolean));
  const waits = waiting(cv).filter((w) => !keys.has(w.key));
  const fit = CARD_FIT[size];
  const shown = stored.slice(-Math.max(1, fit - Math.min(waits.length, fit - 1)));
  const gone = copy.gone;
  const name = nameOf(h, me);
  const x: Ctx = {
    cv,
    h,
    gone,
    me,
    online,
    focused: focus ?? shown.findLast((m) => m.kind === 'text' && !m.removed && !m.hidden)?.id,
    focus: setFocus,
    // At a wall panel the menu of what was written there; elsewhere the conversation's own page, at that message.
    menu: (m) => {
      if (pn) return setMenuOf(m);
      target.value = { cv, id: m.id };
      go(`/chat/${cv}`);
    },
    react: (m, emoji) => {
      if (pn) return;
      const mine = m.reactions?.find((r) => r.emoji === emoji)?.people.includes(me);
      (mine ? chat.unreact(cv, m.id, emoji) : chat.react(cv, m.id, emoji)).then(
        (a) => applyAnswer(cv, a),
        (e) => toast({ tone: 'warn', text: errorText(e) }),
      );
    },
    answer: (m, button) => void (pn || press(cv, m, button).catch((e) => toast({ tone: 'warn', text: errorText(e) }))),
    unhide: (m) => {
      if (pn) return;
      chat.unhide(cv, m.id).catch((e) => toast({ tone: 'warn', text: errorText(e) }));
    },
    ...(pn ? { still: true, menuFor: (m: Message) => panelMay(m, pn, now) } : {}),
  };

  return (
    <div class={cx('tile', 'card', 'chat-card', 'chat-scope', pn && 'is-panel')}>
      <header class="chat-card-head">
        <Icon name="chat" size={18} />
        {pn ? (
          <h2 class="chat-card-name">{name}</h2>
        ) : (
          <Link href={`/chat/${cv}`} class="chat-card-name">
            {name}
          </Link>
        )}
      </header>
      {homeIn(h) && <p class="chat-hears chat-quiet">{h.home_hears === 'everything' ? t('chat.hears.everything') : t('chat.hears.mentions')}</p>}
      {h.pins.length > 0 && (
        <ul class="chat-card-pins" aria-label={t('chat.pins')}>
          {h.pins.map((p) => (
            <li key={p.message} class="chat-pin">
              <Icon name="pin" size={14} />
              <span class="chat-pin-line">{p.line || t('chat.pin_no_words')}</span>
            </li>
          ))}
        </ul>
      )}
      {/* Written from the end (chat.css), so that the newest is in view, and stays so as pictures come. */}
      <div class="chat-card-list">
        <ol class={cx('chat-list', viewOf(me) === 'bubbles' && 'is-bubbles', h.kind === 'direct' && 'is-direct')} aria-label={t('chat.messages_of', { name })}>
          <Items
            stored={shown}
            waits={waits.slice(-Math.max(1, fit - 1))}
            x={x}
            now={today}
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
                  fieldRef.current?.focus();
                }}
              />
            )}
          />
        </ol>
      </div>
      {!stored.length && !waits.length && <p class="chat-quiet">{t('chat.no_messages')}</p>}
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
          {...(pn ? { panel: pn, who: () => new Promise<Via | null>((resolve) => setAsking(() => resolve)) } : {})}
        />
      )}
      {menuOf && pn && (
        <PanelActions
          cv={cv}
          m={menuOf}
          pn={pn}
          online={online}
          close={() => setMenuOf(undefined)}
          edit={() => {
            setReplying(undefined);
            setEditing(menuOf);
            fieldRef.current?.focus();
          }}
        />
      )}
      {asking && (
        <WhoWrites
          h={h}
          done={(v) => {
            setAsking(undefined);
            asking(v ? { panel: pn!, ...(v.as ? { as: v.as } : {}) } : null);
          }}
        />
      )}
    </div>
  );
}

function Loading() {
  return (
    <div class="tile card chat-card" aria-busy="true">
      <Spinner label={t('common.loading')} />
    </div>
  );
}

/** "Who is writing?" at a wall panel: the conversation's members' faces and "Someone". A label, not a proof. */
export function WhoWrites({ h, done }: { h: Conversation; done: (v: { as?: string } | null) => void }) {
  const people = h.people.filter((p) => !p.gone && !p.out);
  return (
    <Dialog open onClose={() => done(null)} title={t('chat.panel.who')} description={t('chat.panel.who_text')} footer={<Button onClick={() => done({})}>{t('chat.someone')}</Button>}>
      <div class="chat-who-grid">
        {people.map((p) => (
          <button type="button" class="chat-who-pick" key={p.id} onClick={() => done({ as: p.id })}>
            <Avatar id={p.id} name={p.name} colour={p.colour} picture={p.picture} size="lg" status={false} />
            <span>{p.name}</span>
          </button>
        ))}
      </div>
    </Dialog>
  );
}

/** What a wall panel offers on a message written there in the last 5 minutes: changing it and removing it, naming the panel. */
function PanelActions({ cv, m, pn, online, close, edit }: { cv: string; m: Message; pn: string; online: boolean; close: () => void; edit: () => void }) {
  const remove = async () => {
    close();
    if (!(await confirm({ title: t('chat.remove_title'), text: t('chat.remove_text'), yes: t('chat.remove'), danger: true }))) return;
    try {
      applyAnswer(cv, await chat.remove(cv, m.id, pn));
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  return (
    <Dialog open onClose={close} title={t('chat.panel.change_title')} size="sm">
      {online ? (
        <div class="list">
          <Row
            icon="pencil"
            title={t('chat.edit')}
            onClick={() => {
              closeSheet();
              close();
              edit();
            }}
          />
          <Row icon="trash" title={t('chat.remove')} onClick={() => void remove()} />
        </div>
      ) : (
        <p class="chat-quiet">{t('chat.needs_home')}</p>
      )}
    </Dialog>
  );
}

/** The conversations a Chat card may show, Family first: the person's own, as GET /chat/conversations lists them. */
export function ChatPick({ onPick }: { onPick: (cv: string) => void }) {
  const [list, setList] = useState<Summary[] | null>(null);
  const [failed, setFailed] = useState<string>();
  const me = session.value?.person.id ?? '';
  useEffect(() => {
    chat.conversations().then(
      (l) => setList(l.filter((c) => KINDS.has(c.kind))),
      (e) => setFailed(e instanceof ApiError && e.code === 'chat_off' ? t('chat.why.chat_off') : errorText(e)),
    );
  }, []);
  return (
    <div class="stack-sm">
      {/* On a wall panel, putting a conversation there is the signed-in person's choice. */}
      {panel.value && <p class="attention">{t('chat.card.panel_warning')}</p>}
      {failed ? (
        <p class="muted">{failed}</p>
      ) : !list ? (
        <Spinner label={t('common.loading')} />
      ) : list.length ? (
        <div class="list">
          {list.map((c) => (
            <Row key={c.id} icon={c.kind === 'home' ? 'home' : 'chat'} title={nameOf(c, me)} sub={c.kind === 'home' ? t('chat.card.family_first') : undefined} onClick={() => onPick(c.id)} />
          ))}
        </div>
      ) : (
        <p class="muted">{t('chat.card.none_yet')}</p>
      )}
    </div>
  );
}
