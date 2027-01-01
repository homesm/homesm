// One message of a conversation, drawn from its parts (docs/development/
// ui.md, "Chat"): words, mentions by the name
// as it is now, a value formatted for the reader, a link only for http and
// https (opened in a new tab), a kind this version does not know by its
// `alt`; a line of the system's own kind in the reader's language; a reply
// with the first line of what it answers; "edited" with its time; a removed
// message's mark; its picture; the home's buttons with who answered what;
// the home's own things it links, as cards below its words (Links.tsx, a part
// loaded with the first of them);
// reactions; the mark of what the home did with a message said to it; and
// the faces of who has seen up to it. A message that waits on the device is
// drawn by `Waiting` below the stored ones, with its state.
//
// Each item reads, in this order, its writer, its time and its text. Its "⋯"
// opens what may be done with it; holding it, right-clicking it, and Enter
// while it has the keyboard's focus open the same. A line between days begins
// each day (Today, Yesterday, then the date), so that a message shows its time
// alone; a line of the conversation's own shows its time apart from its words.
//
// The two views (Standard and Bubbles) are one set of markup: the list
// carries the view's class (`is-bubbles`), each item what it is (`is-mine`,
// `is-home`, `is-via`, `is-run`), and chat.css draws the rest.
import { Fragment, type ComponentChildren } from 'preact';
import { useEffect, useState } from 'preact/hooks';
import { Avatar } from '../kit/avatar';
import { Icon } from '../kit/icons';
import { Button, cx } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { useLongPress } from '../home/act';
import { time, when } from '../text/format';
import { t } from '../text/t';
import type { ChatPerson, Conversation, Message, Part } from './api';
import { whyText } from './names';
import { Picture } from './Picture';
import type { Waiting as Queued } from './queue';
import { authorName, dayEnd, dayStarts, dayText, handledText, isRef, mentionText, nameIn, personIn, reactionText, sameWriter, systemLine, valueText } from './words';

/** What a message needs of its conversation. */
export interface Ctx {
  cv: string;
  h: Conversation | undefined;
  gone: ReadonlyMap<string, ChatPerson>;
  me: string;
  /** The home answers now: what needs it (reacting, answering) is offered. */
  online: boolean;
  /** The one message of the list that Tab reaches; the arrow keys move from it. */
  focused?: string;
  focus: (id: string) => void;
  menu: (m: Message) => void;
  react: (m: Message, emoji: string) => void;
  answer: (m: Message, button: string) => void;
  unhide: (m: Message) => void;
  /** A wall panel: the home's buttons and the reactions are shown without action, and nothing is offered on a waiting message but sending it again or discarding it. */
  still?: boolean;
  /** Whether a message offers its menu ("⋯", holding, right-clicking, Enter); every one when left out. */
  menuFor?: (m: Message) => boolean;
}

/** A part as words: a link only for http and https, a kind this version does not know by its `alt`. */
export function PartView({ p, x }: { p: Part; x: Pick<Ctx, 'h' | 'gone'> }) {
  switch (p.kind) {
    case 'text':
      return <>{p.text ?? p.alt ?? ''}</>;
    case 'person':
    case 'group':
    case 'everyone':
    case 'home':
      return <span class={cx('chat-mention', p.kind === 'home' && 'is-home')}>{mentionText(p, x.h, x.gone)}</span>;
    case 'value':
      return <span class="chat-value num">{valueText(p)}</span>;
    case 'link':
      return p.url && /^https?:\/\//i.test(p.url) ? (
        <a href={p.url} target="_blank" rel="noopener noreferrer nofollow">
          {p.url}
        </a>
      ) : (
        <>{p.alt ?? p.url ?? ''}</>
      );
    default:
      return <>{p.alt ?? ''}</>;
  }
}

const Links = lazyPart(() => import('./Links').then((x) => x.Links));

/** A message's words, and below them a card for each thing of the home it links; their room is kept while their part loads, so that the end of the page stays where it is. */
function Words({ parts = [], x, at }: { parts: Part[] | undefined; x: Pick<Ctx, 'h' | 'gone'>; at?: [string, string] }) {
  const refs = parts.filter(isRef);
  return (
    <>
      {parts.length > refs.length && (
        <div class="chat-words">
          {parts.map((p, i) => !isRef(p) && <PartView key={i} p={p} x={x} />)}
        </div>
      )}
      {!!refs.length && (
        <div class="chat-things" style={{ '--n': refs.length }}>
          <Links refs={refs} at={at} />
        </div>
      )}
    </>
  );
}

function Face({ id, x, size = 'sm' }: { id: string | undefined; x: Pick<Ctx, 'h' | 'gone'>; size?: 'sm' | 'md' }) {
  const p = personIn(x.h, x.gone, id);
  return <Avatar id={id ?? ''} name={p?.name ?? '?'} colour={p?.colour} picture={p?.picture} size={size} status={false} faded={!!p?.gone} />;
}

/** The home's face. */
export function HomeFace() {
  return (
    <span class="avatar avatar-sm chat-home-face" aria-hidden="true">
      <Icon name="home" size={14} />
    </span>
  );
}

/** Who wrote it as the reader reads it: a writer no longer here says so; one written at a wall panel names the panel and whose sign-in. */
function writer(m: Message, x: Ctx): string {
  const name = authorName(x.h, x.gone, m.author);
  if (m.via) {
    const as = m.via.as ? nameIn(x.h, x.gone, m.via.as) : t('chat.someone');
    return t('chat.via', { as, panel: m.via.panel_name, name });
  }
  return personIn(x.h, x.gone, m.author.id)?.gone ? t('chat.gone_person', { name }) : name;
}

/** Its time as shown: when it was written and when it arrived only where the two read differently, else the one. */
export function shownTime(m: Pick<Message, 'at' | 'written'>): string {
  const arrived = time(m.at);
  const written = m.written ? time(m.written) : arrived;
  return written === arrived ? arrived : t('chat.written_arrived', { written, arrived });
}

/** Its writer, then its time: in Standard one line above the words; in Bubbles the name above them where it is shown, the time small at the bubble's end (chat.css). */
function Head({ m, by }: { m: Message; by: string }) {
  return (
    <p class="chat-by">
      <span class="chat-name">{by}</span>{' '}
      <span class="chat-when">
        <time dateTime={m.at} title={when(m.at)}>
          {shownTime(m)}
        </time>
        {m.edited && (
          <span class="chat-edited" title={when(m.edited)}>
            {' · '}
            {t('chat.edited', { time: time(m.edited) })}
          </span>
        )}
      </span>
    </p>
  );
}

/** A line of the conversation's own: its words, and its time apart from them. */
function Line({ m, at, cls, children }: { m: Message; at: string; cls?: string; children: ComponentChildren }) {
  return (
    <li class={cx('chat-line', cls)} data-id={m.id}>
      <span>{children}</span>
      <time class="chat-line-time" dateTime={at} title={when(at)}>
        {time(at)}
      </time>
    </li>
  );
}

/** The line that begins a day: Today, Yesterday, then the date. */
export function DayLine({ day, now }: { day: number; now: number }) {
  return (
    <li class="chat-day">
      <span>{dayText(day, now)}</span>
    </li>
  );
}

/** The time now, drawn again exactly when the day ends in the home's time zone, so that Today then reads Yesterday. */
export function useToday(from?: number): number {
  const [now, setNow] = useState(() => from ?? Date.now());
  useEffect(() => {
    if (from !== undefined) return;
    const tm = setTimeout(() => setNow(Date.now()), Math.max(0, dayEnd(now) - Date.now()));
    return () => clearTimeout(tm);
  }, [now]);
  return now;
}

/**
 * A conversation's items in their order, for the page and the card alike:
 * the stored messages, then what waits on the device (`waits`, drawn by
 * `wait`), each day begun by its line, and each message that goes on the run
 * of one writer marked `is-run` (Bubbles shows that writer's face and name
 * once, at the run's first).
 */
export function Items({ stored, waits, x, now, seen, wait }: { stored: Message[]; waits: Queued[]; x: Ctx; now: number; seen?: Map<string, string[]>; wait: (w: Queued) => ComponentChildren }) {
  const starts = dayStarts([...stored.map((m) => Date.parse(m.at)), ...waits.map((w) => w.written)]);
  const day = (i: number) => {
    const d = starts[i];
    return d !== undefined && <DayLine day={d} now={now} />;
  };
  return (
    <>
      {stored.map((m, i) => (
        <Fragment key={m.id}>
          {day(i)}
          <MessageView m={m} x={x} seen={seen?.get(m.id)} run={starts[i] === undefined && sameWriter(stored[i - 1], m)} />
        </Fragment>
      ))}
      {waits.map((w, j) => (
        <Fragment key={w.key}>
          {day(stored.length + j)}
          {wait(w)}
        </Fragment>
      ))}
    </>
  );
}

function Reply({ m, x }: { m: Message; x: Ctx }) {
  const r = m.reply;
  if (!m.reply_to || !r) return null;
  return (
    <p class="chat-reply">
      <Icon name="undo" size={14} />
      {r.removed ? t('chat.reply_removed') : t('chat.reply_line', { name: authorName(x.h, x.gone, r.author), line: r.line ?? '' })}
    </p>
  );
}

function Buttons({ m, x }: { m: Message; x: Ctx }) {
  const answers = m.answers ?? [];
  if (!m.buttons?.length && !answers.length && !m.no_longer_asked) return null;
  const mine = answers.find((a) => a.by === x.me);
  return (
    <div class="chat-buttons">
      {!!m.buttons?.length && (
        <div class="chat-button-row">
          {m.buttons.map((b) => (
            <Button key={b.id} size="sm" variant={mine?.button === b.id ? 'primary' : 'secondary'} disabled={!x.online || x.still} aria-pressed={b.routine ? undefined : mine?.button === b.id} onClick={() => x.answer(m, b.id)}>
              {b.label}
            </Button>
          ))}
        </div>
      )}
      {answers.length > 0 && (
        <ul class="chat-answers">
          {answers.map((a, i) => (
            <li key={i}>{t('chat.answered', { name: nameIn(x.h, x.gone, a.by), label: a.label })}</li>
          ))}
        </ul>
      )}
      {m.no_longer_asked && <p class="chat-quiet">{t('chat.no_longer_asked')}</p>}
    </div>
  );
}

function Reactions({ m, x }: { m: Message; x: Ctx }) {
  if (!m.reactions?.length) return null;
  return (
    <ul class="chat-reactions" aria-label={t('chat.reactions')}>
      {m.reactions.map((r) => {
        const mine = r.people.includes(x.me);
        const label = reactionText(r.emoji, r.people.length);
        return (
          <li key={r.emoji}>
            <button
              type="button"
              class={cx('chat-reaction', mine && 'is-mine')}
              aria-pressed={mine}
              aria-label={label}
              title={r.people.map((p) => nameIn(x.h, x.gone, p)).join(', ')}
              disabled={!x.online || x.still}
              onClick={() => x.react(m, r.emoji)}
            >
              <span aria-hidden="true">{r.emoji}</span>
              <span class="num" aria-hidden="true">
                {r.people.length}
              </span>
            </button>
          </li>
        );
      })}
    </ul>
  );
}

/** A focusable item of the list, which opens the message's menu on Enter, holding and right-clicking. */
function Item({ m, x, cls, children }: { m: Message; x: Ctx; cls: string; children: ComponentChildren }) {
  const offers = !x.menuFor || x.menuFor(m);
  const menu = () => offers && x.menu(m);
  const hold = useLongPress(menu);
  return (
    <li
      class={cls}
      data-id={m.id}
      tabIndex={x.focused === m.id ? 0 : -1}
      onFocus={(e) => e.target === e.currentTarget && x.focus(m.id)}
      {...hold.handlers}
      onContextMenu={(e) => {
        if (!offers) return;
        e.preventDefault();
        menu();
      }}
      onKeyDown={(e) => {
        if (offers && e.key === 'Enter' && e.target === e.currentTarget) {
          e.preventDefault();
          menu();
        }
      }}
    >
      {children}
    </li>
  );
}

/** One stored message, with the faces of those who have seen up to it; `run`, it goes on the run of the message before it. */
export function MessageView({ m, x, seen, run }: { m: Message; x: Ctx; seen?: string[]; run?: boolean }) {
  if (m.kind === 'system')
    return (
      <Line m={m} at={m.at}>
        {systemLine(m, x.h, x.gone)}
      </Line>
    );
  if (m.hidden)
    return (
      <li class="chat-line" data-id={m.id}>
        <span>{t('chat.hidden_for_me')}</span>{' '}
        <Button size="sm" variant="ghost" disabled={!x.online || x.still} onClick={() => x.unhide(m)}>
          {t('chat.unhide')}
        </Button>
      </li>
    );
  const by = writer(m, x);
  if (m.removed) {
    const who = m.removed.by ? authorName(x.h, x.gone, m.removed.by) : by;
    return (
      <Line m={m} at={m.removed.at} cls="is-removed">
        {m.removed.erased ? t('chat.erased') : t('chat.removed', { name: who })}
      </Line>
    );
  }
  const mine = m.author.kind === 'person' && m.author.id === x.me && !m.via;
  const handled = handledText(m);
  const known = m.kind === 'text';
  return (
    <Item m={m} x={x} cls={cx('chat-msg', mine && 'is-mine', m.author.kind === 'home' && 'is-home', !!m.via && 'is-via', run && 'is-run')}>
      <span class="chat-face">{m.author.kind === 'home' ? <HomeFace /> : <Face id={m.author.id} x={x} size="md" />}</span>
      <div class="chat-bubble">
        <Head m={m} by={by} />
        <Reply m={m} x={x} />
        {known ? <Words parts={m.parts} x={x} at={[x.cv, m.id]} /> : <div class="chat-words">{(m.parts ?? []).map((p) => p.alt ?? '').join('') || t('chat.unknown_kind')}</div>}
        {m.attachment && <Picture m={m} from={authorName(x.h, x.gone, m.author)} />}
        <Buttons m={m} x={x} />
        <Reactions m={m} x={x} />
        {(handled || mine) && (
          <p class="chat-foot">
            {handled && (
              <span class={cx('chat-handled', m.handled?.as === 'done' ? 'tone-ok' : 'tone-neutral')}>
                <HomeFace />
                {handled}
              </span>
            )}
            {mine && (
              <span class="chat-state">
                <Icon name="check" size={14} />
                {t('chat.sent')}
              </span>
            )}
          </p>
        )}
      </div>
      {(!x.menuFor || x.menuFor(m)) && (
        <button type="button" class="icon-btn chat-more" aria-label={t('chat.more_for', { name: by })} aria-haspopup="dialog" onClick={() => x.menu(m)}>
          <Icon name="more" />
        </button>
      )}
      {!!seen?.length && (
        <p class="chat-seen">
          <span class="visually-hidden">{t('chat.seen_by', { names: seen.map((p) => nameIn(x.h, x.gone, p)).join(', ') })}</span>
          <span aria-hidden="true" class="chat-seen-faces">
            {t('chat.seen')}
            {seen.map((p) => (
              <Face key={p} id={p} x={x} />
            ))}
          </span>
        </p>
      )}
    </Item>
  );
}

/** A message that waits on the device, or was not sent: below every stored one, with Send again and Discard. */
export function WaitingView({ w, x, online, again, discard, reply }: { w: Queued; x: Ctx; online: boolean; again: () => void; discard: () => void; reply: () => void }) {
  const notSent = w.state === 'not_sent';
  return (
    <li class={cx('chat-msg is-mine is-waiting', notSent && 'is-not-sent')} data-key={w.key}>
      <span class="chat-face">
        <Face id={x.me} x={x} size="md" />
      </span>
      <div class="chat-bubble">
        <p class="chat-by">
          <span class="chat-name">{nameIn(x.h, x.gone, x.me)}</span>{' '}
          <span class="chat-when">
            <time dateTime={new Date(w.written).toISOString()}>{time(w.written)}</time>
          </span>
        </p>
        {(w.reply_to || w.reply_to_key) && (
          <p class="chat-reply">
            <Icon name="undo" size={14} />
            {t('chat.reply_waiting')}
          </p>
        )}
        <Words parts={w.parts} x={x} />
        <p class="chat-foot" role={notSent ? 'alert' : undefined}>
          {notSent ? (
            <>
              <span class="chat-state tone-danger">
                <Icon name="warn" size={14} />
                {t('chat.not_sent_why', { why: whyText(w.why) })}
              </span>
              <span class="chat-state-actions">
                <Button size="sm" onClick={again}>
                  {t('chat.send_again')}
                </Button>
                <Button size="sm" variant="ghost" onClick={discard}>
                  {t('chat.discard')}
                </Button>
              </span>
            </>
          ) : (
            <>
              <span class="chat-state">
                <Icon name="clock" size={14} />
                {online ? t('chat.sending') : t('chat.waits')}
              </span>
              {/* A reply to a message that waits too names it by its key; a wall panel offers no reply. */}
              {!x.still && (
                <Button size="sm" variant="ghost" icon="undo" onClick={reply}>
                  {t('chat.reply')}
                </Button>
              )}
            </>
          )}
        </p>
      </div>
    </li>
  );
}
