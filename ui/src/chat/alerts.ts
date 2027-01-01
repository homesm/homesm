// A chat alert in a browser: shown as a notification is
// shown, a toast and, in a tab in the background whose person allowed it, a
// notification of the system; one for each conversation, a newer one taking
// the older one's place. `chat_clear` takes them down once the person read
// them on any device, is out of the conversation, or the message went.
// Inside the phone app, whose web view names itself `homesm-android/`,
// nothing is shown: the app's own notification is the alert there. Nor on a
// page in panel mode, nor while that conversation is open on its own page; a
// Chat card showing it moves no read mark, so its alerts come as usual.
// What is shown goes when the person signs out or another signs in.
import { openHome } from '../api/client';
import type { ServerMessage } from '../api/events';
import { homeOf } from '../state/notifications';
import { panel } from '../state/panel';
import { browserNotices } from '../state/prefs';
import { session } from '../state/system';
import { closeToast, toast } from '../state/toasts';
import { t } from '../text/t';
import { inPhoneApp, type Alert, type Clear } from './api';
import { homeOfPage, isOpen, onPerson } from './store';

/** Alerts shown at once: one for each conversation, and a home has at most 200. */
export const ALERTS_MAX = 200;

interface Shown {
  toast: number;
  place: number;
  epoch: string;
  sys?: Notification;
}
const shown = new Map<string, Shown>();
const keyOf = (home: string, cv: string) => `${home} ${cv}`;
onPerson(() => shown.forEach((s, k) => dismiss(k, s)));

/** A message `chat_alert` or `chat_clear` of the event connection (state/chat.ts). */
export function got(m: ServerMessage) {
  if (!m.data || panel.peek() || inPhoneApp()) return;
  if (m.type === 'chat_alert') showAlert(m.data as Alert);
  else if (m.type === 'chat_clear') clearAlert(m.data as Clear);
}

/** Opens the conversation: on this page, or in its own home. */
function go(a: Alert) {
  const path = `/chat/${a.conversation}`;
  if (a.home === homeOfPage()) {
    history.pushState(null, '', path);
    dispatchEvent(new PopStateEvent('popstate'));
  } else if (a.home === session.peek()?.home) openHome(null, path);
  else openHome({ id: a.home, name: homeOf({ home: a.home } as never) ?? '' }, path);
}

export function showAlert(a: Alert) {
  if (a.home === homeOfPage() && isOpen(a.conversation)) return;
  const key = keyOf(a.home, a.conversation);
  const before = shown.get(key);
  if (before) dismiss(key, before);
  else if (shown.size >= ALERTS_MAX) {
    const [oldest] = shown;
    if (oldest) dismiss(oldest[0], oldest[1]);
  }
  const who = a.name && a.name !== a.author_name ? t('chat.alert_title', { author: a.author_name, name: a.name }) : a.author_name;
  const home = homeOf({ home: a.home } as never);
  const title = home ? t('notifications.from_home', { home, text: who }) : who;
  const body = a.text || (a.picture_hidden ? t('chat.picture_hidden') : a.picture ? t('chat.picture') : '');
  const id = toast({
    tone: 'info',
    key: `chat-alert-${key}`,
    text: title,
    ...(body ? { detail: body } : {}),
    ttl: 8000,
    actions: [
      {
        label: t('chat.open'),
        run: () => {
          closeToast(id);
          go(a);
        },
      },
    ],
  });
  const s: Shown = { toast: id, place: a.place, epoch: a.epoch };
  if (browserNotices.peek() && document.hidden && 'Notification' in window && Notification.permission === 'granted') {
    try {
      const sys = new window.Notification(title, { body, tag: `chat-${key}`, icon: '/favicon.svg', silent: !!a.quiet });
      sys.onclick = () => {
        window.focus();
        go(a);
        sys.close();
      };
      s.sys = sys;
    } catch {
      /* some browsers allow notifications only from a service worker */
    }
  }
  shown.set(key, s);
}

function dismiss(key: string, s: Shown) {
  closeToast(s.toast);
  s.sys?.close();
  shown.delete(key);
}

/** Alerts of a conversation up to a place are settled: what is shown of them goes. */
export function clearAlert(c: Clear) {
  const key = keyOf(c.home, c.conversation);
  const s = shown.get(key);
  if (s && (c.epoch !== s.epoch || c.up_to >= s.place)) dismiss(key, s);
}
