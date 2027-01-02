// The person's notifications of the last seven days, newest first, with their
// buttons; whether this browser shows them as system notifications; and the
// channels outside HomeSM (Telegram, Slack, email…) they also go to.
import { useEffect } from 'preact/hooks';
import { Link } from 'wouter-preact';
import type { Notification } from '../api/types';
import { Icon } from '../kit/icons';
import { Button, Card, Empty, PageHead, Pill, SwitchRow, cx } from '../kit/kit';
import { answer, fromElsewhere, headline, loadNotifications, notifications } from '../state/notifications';
import { browserNotices } from '../state/prefs';
import { loadPeople } from '../state/system';
import { relative, when } from '../text/format';
import { t } from '../text/t';
import { causeText, loadAutomationNames } from './causes';
import { BotCommandsCard, ChannelsCard } from './channels';
import { lazyPart } from '../kit/lazy';
import '../styles/pages.css';

/** One's own switches for the weekly line and the monthly letter (energy/Digest.tsx), a chunk of the energy's. */
const DigestSwitches = lazyPart(() => import('./energy/Digest').then((m) => m.DigestSwitchesCard));

export async function askBrowserNotices(on: boolean) {
  if (!on) {
    browserNotices.value = false;
    return;
  }
  if (!('Notification' in window)) return;
  const p = Notification.permission === 'default' ? await Notification.requestPermission() : Notification.permission;
  browserNotices.value = p === 'granted';
}

export function BrowserNoticeSwitch() {
  const supported = 'Notification' in window;
  const denied = supported && Notification.permission === 'denied';
  return (
    <SwitchRow
      label={t('notifications.browser')}
      hint={!supported ? t('notifications.browser_unsupported') : denied ? t('notifications.browser_denied') : t('notifications.browser_hint')}
      checked={browserNotices.value && supported && Notification.permission === 'granted'}
      disabled={!supported || denied}
      onChange={(v) => void askBrowserNotices(v)}
    />
  );
}

function Item({ n }: { n: Notification }) {
  // What another home has (its rules, its devices) is not known here by name; people are the same in all.
  const cause = fromElsewhere(n) && n.cause?.by !== 'person' ? null : causeText(n.cause);
  const chosen = n.answered && n.answered !== 'dismissed' ? n.actions?.find((a) => a.id === n.answered)?.label ?? n.answered : null;
  return (
    <li class={cx('note', !n.answered && 'is-open')}>
      <span class={cx('row-icon', n.importance === 'high' ? 'tone-danger' : !n.answered ? 'tone-accent' : '')}>
        <Icon name={n.importance === 'high' ? 'warn' : 'bell'} size={18} />
      </span>
      <div class="note-body">
        {/* "Garden flat · Leak in the kitchen" when the person may open several homes. */}
        <span class="note-title">{headline(n)}</span>
        {n.title && <span>{n.message}</span>}
        <span class="note-meta">
          <time dateTime={n.at} title={when(n.at)}>
            {relative(n.at)}
          </time>
          {cause && (
            <>
              {' · '}
              {cause.href ? <Link href={cause.href}>{cause.text}</Link> : cause.text}
            </>
          )}
          {n.importance === 'high' && (
            <>
              {' '}
              <Pill tone="danger">{t('notifications.important')}</Pill>
            </>
          )}
        </span>
        {!n.answered ? (
          <div class="cluster">
            {(n.actions ?? []).map((a) => (
              <Button size="sm" variant="primary" key={a.id} onClick={() => answer(n, a.id)}>
                {a.label}
              </Button>
            ))}
            <Button size="sm" variant="quiet" onClick={() => answer(n)}>
              {t('notifications.dismiss')}
            </Button>
          </div>
        ) : (
          chosen && <span class="note-meta">{t('notifications.answered', { answer: chosen })}</span>
        )}
      </div>
    </li>
  );
}


export function NotificationsPage() {
  useEffect(() => {
    void loadNotifications();
    void loadPeople();
    loadAutomationNames();
  }, []);
  const list = notifications.value;
  const open = (list ?? []).filter((n) => !n.answered);
  return (
    <div class="page">
      <PageHead
        title={t('notifications.title')}
        sub={t('notifications.intro')}
        actions={
          open.length > 1 && (
            <Button size="sm" variant="quiet" icon="check" onClick={() => open.forEach((n) => void answer(n))}>
              {t('notifications.dismiss_all')}
            </Button>
          )
        }
      />
      <Card>
        <BrowserNoticeSwitch />
      </Card>
      <ChannelsCard />
      <DigestSwitches />
      <BotCommandsCard />
      {list === null ? (
        <div aria-busy="true" />
      ) : !list.length ? (
        <Empty icon="bell" title={t('notifications.empty_title')}>
          {t('notifications.empty_text')}
        </Empty>
      ) : (
        <Card>
          <ul class="list-plain">
            {list.map((n) => (
              <Item n={n} key={n.id} />
            ))}
          </ul>
        </Card>
      )}
    </div>
  );
}
