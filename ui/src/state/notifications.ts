// The signed-in person's notifications: read once, then new ones arrive on
// the event connection. A new one shows as a toast with its buttons, and as a
// system notification when this tab is in the background and the person
// allowed it; one answered elsewhere (a wake-up alarm stopped on another
// device of theirs, or by itself) closes its toast here. A person who may
// open several homes here sees which home each came from ("Garden flat ·
// Leak in the kitchen").
import { computed, signal } from '@preact/signals';
import { api, here } from '../api/client';
import type { Notification } from '../api/types';
import { t } from '../text/t';
import { onNotification } from './live';
import { browserNotices } from './prefs';
import { session, system } from './system';
import { closeToast, toast } from './toasts';
import { errorText } from './errors';

export const notifications = signal<Notification[] | null>(null);
export const openCount = computed(() => (notifications.value ?? []).filter((n) => !n.answered).length);

/** The names of the homes here, by id: read when the person may open several. */
const homeNames = signal<Record<string, string>>({});

export async function loadNotifications() {
  if ((session.peek()?.homes ?? 1) > 1) {
    api.installation().then(
      (i) => (homeNames.value = Object.fromEntries(i.homes.map((h) => [h.id, h.name]))),
      () => undefined,
    );
  }
  try {
    notifications.value = await api.notifications();
  } catch {
    notifications.value = notifications.peek() ?? [];
  }
}

/** The home a notification came from, when the person may open several here. */
export function homeOf(n: Notification): string | undefined {
  if ((session.value?.homes ?? 1) < 2 || !n.home) return undefined;
  return homeNames.value[n.home];
}

/** Whether a notification came from another home than this page shows. */
export const fromElsewhere = (n: Notification) => !!n.home && n.home !== (here?.id ?? system.value?.home ?? n.home);

/** A notification's first line, with its home when the person may open several. */
export function headline(n: Notification): string {
  const text = n.title || n.message;
  const home = homeOf(n);
  return home ? t('notifications.from_home', { home, text }) : text;
}

function put(n: Notification) {
  const list = notifications.peek() ?? [];
  const i = list.findIndex((x) => x.id === n.id);
  notifications.value = i >= 0 ? list.map((x, j) => (j === i ? n : x)) : [n, ...list].slice(0, 200);
}

/** Answers a notification; a button with a link ("Open the list") opens its page too. */
export async function answer(n: Notification, action?: string) {
  const before = notifications.peek();
  put({ ...n, answered: action ?? 'dismissed' });
  const link = n.actions?.find((a) => a.id === action)?.link;
  if (link) {
    history.pushState(null, '', link);
    dispatchEvent(new PopStateEvent('popstate'));
  }
  try {
    await api.answer(n.id, action);
  } catch (e) {
    notifications.value = before;
    toast({ tone: 'warn', text: t('notifications.answer_failed'), detail: errorText(e) });
  }
}

/** The toast each notification shown here has, while it shows: the newest 200. */
const toastOf = new Map<string, number>();

onNotification((n) => {
  const known = (notifications.peek() ?? []).some((x) => x.id === n.id);
  put(n);
  if (n.answered && toastOf.has(n.id)) {
    closeToast(toastOf.get(n.id)!);
    toastOf.delete(n.id);
  }
  if (known || n.answered) return;
  const id = toast({
    tone: n.importance === 'high' ? 'danger' : 'info',
    text: headline(n),
    detail: n.title ? n.message : undefined,
    ttl: n.actions?.length || n.importance === 'high' ? 0 : 8000,
    actions: (n.actions ?? []).map((a) => ({
      label: a.label,
      run: () => {
        closeToast(id);
        toastOf.delete(n.id);
        return answer(n, a.id);
      },
    })),
  });
  toastOf.set(n.id, id);
  if (toastOf.size > 200) toastOf.delete(toastOf.keys().next().value!);
  if (browserNotices.peek() && document.hidden && 'Notification' in window && Notification.permission === 'granted') {
    try {
      // A notification of low importance (quiet hours) makes no sound.
      const sys = new window.Notification(n.title ? headline(n) : homeOf(n) ?? t('app.name'), { body: n.message, tag: n.id, icon: '/favicon.svg', silent: n.importance === 'low' });
      sys.onclick = () => {
        window.focus();
        history.pushState(null, '', '/notifications');
        dispatchEvent(new PopStateEvent('popstate'));
        sys.close();
      };
    } catch {
      /* some browsers allow notifications only from a service worker */
    }
  }
});
