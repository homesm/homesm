// The row Home (docs/development/ui.md, "Chat"):
// the person's notifications drawn as a conversation with the home,
// at `/chat/notifications`, and its row, first on the Chat page.
//
// - Everything comes from the notifications' own state and routes
//   (state/notifications.ts): nothing of chat's store, nothing new stored,
//   held or sent. Unfiltered by home: each names its home where the person
//   may open several, as the Notifications page does.
// - Each notification is a message by the home, oldest at the top: its title,
//   its words, its time, its importance as the Notifications page shows it,
//   its buttons and the answer given; exactly what a notification holds, so
//   no picture and not who answered.
// - One with buttons not yet answered stands above the rest until it is
//   answered or dismissed (or its automation stopped waiting, which the core
//   says as an answer), and the row says how many wait.
// - Notifications from the same automation with the same words, one after
//   another, are drawn as one with how many and the last time; opening it
//   shows each. This is the drawing only.
// - Answering and dismissing are the notifications' own route, as on the
//   Notifications page; it has no writing field, and cannot be muted, left or
//   removed.
import type { ComponentChildren } from 'preact';
import { useEffect, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import type { Notification } from '../api/types';
import { Icon } from '../kit/icons';
import { Button, cx, Empty, Pill } from '../kit/kit';
import { answer, headline, loadNotifications, notifications } from '../state/notifications';
import { relative, time, when } from '../text/format';
import { t } from '../text/t';
import { HomeFace } from './Message';

/** A notification that waits for the person: buttons, not yet answered. */
export const waits = (n: Notification) => !n.answered && !!n.actions?.length;

/** The automation a notification came from, when it came from one: repeats of it are drawn as one. */
const source = (n: Notification) => (n.cause && (n.cause.by === 'rule' || n.cause.by === 'routine') && n.cause.id ? `${n.cause.by}:${n.cause.id}` : undefined);

/**
 * The page's stream, oldest first, without those that wait: notifications
 * from the same automation with the same words, one after another, as one
 * run. One with buttons is never folded into another.
 */
export function runsOf(list: readonly Notification[]): Notification[][] {
  const oldest = [...list].filter((n) => !waits(n)).sort((a, b) => a.at.localeCompare(b.at));
  const out: Notification[][] = [];
  for (const n of oldest) {
    const run = out.at(-1);
    const prev = run?.at(-1);
    const same = prev && !prev.actions?.length && !n.actions?.length && source(n) !== undefined && source(n) === source(prev) && n.title === prev.title && n.message === prev.message;
    if (run && same) run.push(n);
    else out.push([n]);
  }
  return out;
}

/** The answer given, as the Notifications page says it; dismissed says nothing. */
function answered(n: Notification) {
  if (!n.answered || n.answered === 'dismissed') return null;
  const label = n.actions?.find((a) => a.id === n.answered)?.label ?? n.answered;
  return <p class="chat-quiet">{t('notifications.answered', { answer: label })}</p>;
}

/** One notification as a message by the home. */
function Note({ n, more, dismiss = () => void answer(n) }: { n: Notification; more?: ComponentChildren; dismiss?: () => void }) {
  return (
    <li class={cx('chat-msg is-home chat-note', n.importance === 'high' && 'is-important', !n.answered && 'is-open')} data-id={n.id}>
      <span class="chat-face">
        <HomeFace />
      </span>
      <div class="chat-bubble">
        <p class="chat-by">
          <span class="chat-name">{headline(n)}</span>{' '}
          <time dateTime={n.at} title={when(n.at)}>
            {relative(n.at)}
          </time>
          {n.importance === 'high' && (
            <>
              {' '}
              <Pill tone="danger">{t('notifications.important')}</Pill>
            </>
          )}
        </p>
        {n.title && <div class="chat-words">{n.message}</div>}
        {more}
        {!n.answered ? (
          <div class="chat-button-row">
            {(n.actions ?? []).map((a) => (
              <Button key={a.id} size="sm" variant="primary" onClick={() => void answer(n, a.id)}>
                {a.label}
              </Button>
            ))}
            <Button size="sm" variant="quiet" onClick={dismiss}>
              {t('notifications.dismiss')}
            </Button>
          </div>
        ) : (
          answered(n)
        )}
      </div>
    </li>
  );
}

/** A run of the same notification: the last one, with how many and the last time; opened, each. */
function Run({ run }: { run: Notification[] }) {
  const [open, setOpen] = useState(false);
  const last = run.at(-1)!;
  if (run.length === 1) return <Note n={last} />;
  const unanswered = run.filter((n) => !n.answered);
  return (
    <>
      <Note
        n={unanswered.length ? { ...last, answered: undefined } : last}
        dismiss={() => unanswered.forEach((n) => void answer(n))}
        more={
          <Button size="sm" variant="ghost" aria-expanded={open} onClick={() => setOpen(!open)}>
            {t('chat.home.times', { count: run.length, time: time(last.at) })}
          </Button>
        }
      />
      {open && (
        <li class="chat-note-each">
          <ol class="chat-list" aria-label={t('chat.home.each')}>
            {run.map((n) => (
              <li key={n.id} class="chat-line">
                <time dateTime={n.at}>{when(n.at)}</time>
                {n.answered && n.answered !== 'dismissed' ? ` · ${t('notifications.answered', { answer: n.actions?.find((a) => a.id === n.answered)?.label ?? n.answered })}` : ''}
              </li>
            ))}
          </ol>
        </li>
      )}
    </>
  );
}

/** The row Home, first on the Chat page: the home's face, the last notification's first line, and how many wait. */
export function HomeRowLink({ now }: { now: number }) {
  const list = notifications.value ?? [];
  const last = list.reduce<Notification | undefined>((a, n) => (!a || n.at > a.at ? n : a), undefined);
  const waiting = list.filter(waits).length;
  return (
    <li>
      <Link href="/chat/notifications" class="chat-row chat-row-home">
        <span class="chat-row-faces" aria-hidden="true">
          <span class="avatar avatar-md chat-group-face">
            <Icon name="home" size={18} />
          </span>
        </span>
        <span class="chat-row-text">
          <span class="chat-row-name">{t('chat.home')}</span>
          <span class="chat-row-last">{last ? headline(last) : t('chat.home.nothing')}</span>
        </span>
        <span class="chat-row-end">
          {last && (
            <time class="chat-row-time" dateTime={last.at} title={when(last.at)}>
              {relative(last.at, now)}
            </time>
          )}
          {waiting > 0 && <span class="chat-row-waits">{t('chat.home.wait', { count: waiting })}</span>}
        </span>
      </Link>
    </li>
  );
}

/** The page of the row Home (`/chat/notifications`). */
export function HomePage() {
  useEffect(() => void loadNotifications(), []);
  const list = notifications.value;
  const waiting = (list ?? []).filter(waits).sort((a, b) => a.at.localeCompare(b.at));
  const open = (list ?? []).filter((n) => !n.answered);
  return (
    <div class="page chat-page chat-scope">
      <header class="page-head chat-head">
        <Link href="/chat" class="icon-btn page-back" aria-label={t('chat.back')} title={t('chat.back')}>
          <Icon name="back" />
        </Link>
        <div class="page-titles">
          <h1 class="page-title">{t('chat.home')}</h1>
          <p class="page-sub">{t('chat.home.about')}</p>
        </div>
        {open.length > 1 && (
          <div class="page-actions">
            <Button size="sm" variant="quiet" icon="check" onClick={() => open.forEach((n) => void answer(n))}>
              {t('notifications.dismiss_all')}
            </Button>
          </div>
        )}
      </header>
      {list === null ? (
        <div aria-busy="true" />
      ) : !list.length ? (
        <Empty icon="bell" title={t('notifications.empty_title')}>
          {t('notifications.empty_text')}
        </Empty>
      ) : (
        <>
          {waiting.length > 0 && (
            <section class="chat-home-waiting" aria-label={t('chat.home.wait', { count: waiting.length })}>
              <ol class="chat-list">
                {waiting.map((n) => (
                  <Note key={n.id} n={n} />
                ))}
              </ol>
            </section>
          )}
          <ol class="chat-list" aria-label={t('chat.home.messages')}>
            {runsOf(list).map((run) => (
              <Run key={run[0]!.id} run={run} />
            ))}
          </ol>
        </>
      )}
    </div>
  );
}
