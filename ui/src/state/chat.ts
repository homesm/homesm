// Chat in the first load (docs/development/ui.md, "Chat"): only whether it
// shows for this person, the menu's badge from the topic `chat_count`, and
// the door to chat's own part (src/chat/), which loads when it is first
// used: the Chat page, or a chat alert to show. Imported once by app.tsx.
// - Whether chat is on is `System.chat`, which the topic `system` carries
//   again when it changes; whether this person has chat is `Session.chat`,
//   read again whenever the topic `menu` carries the menu again (state/menu.ts).
// - The badge counts the conversations with unread, the mentions, and the
//   notifications with buttons that still wait in the row Home.
// - The topic `chat_count` is held while chat shows, never in panel mode.
// - A chat alert, and what settles alerts, load chat's part, which shows the
//   alert as a notification is shown (chat/alerts.ts).
// - What waits on the device to be sent goes when the home answers, also when
//   chat's pages were not opened since the page loaded: when the event
//   connection opens and this home's and person's queue holds a message that
//   waits, chat's part is loaded, and it sends them (chat/store.ts). Not in
//   panel mode: a wall panel loads chat's part only for a Chat card it shows.
import { computed, effect, signal } from '@preact/signals';
import type { ServerMessage } from '../api/events';
import { away, here } from '../api/client';
import type { components } from '../api/schema';
import { acquire, connection, onKind, onTopic } from './live';
import { notifications } from './notifications';
import { panel } from './panel';
import { demo, session, system } from './system';

/** Chat is on in this home and this person has it. */
export const chatShown = computed(() => !!system.value?.chat && !!session.value?.chat);
/** The topic `chat_count`: conversations with unread, and mentions. */
export const chatCount = signal<components['schemas']['ChatCount'] | undefined>(undefined);
/** What is counted: what the core says, in a demo without what was read in this tab. */
const counted = computed(() => demo.value?.leftToRead(chatCount.value) ?? chatCount.value);
/** The menu's badge for Chat. */
export const chatBadge = computed(() => (chatShown.value ? (counted.value?.unread ?? 0) + (counted.value?.mentions ?? 0) + (notifications.value ?? []).filter((n) => !n.answered && n.actions?.length).length : 0));

onTopic('chat_count', (m) => (chatCount.value = m.data as never));

effect(() => (chatShown.value && !panel.value ? acquire('chat_count') : void (chatCount.value = undefined)));

// An alert, or what settles alerts, loads chat's part, which decides what to show (chat/alerts.ts).
const toPart = (m: ServerMessage) => void import('../chat/alerts').then((a) => a.got(m), () => 0);
onKind('chat_alert', toPart);
onKind('chat_clear', toPart);

/** Where chat keeps something of this home and person on the device: `homesm.chat.<what>.<home>.<person>`. */
export const chatKey = (what: string) => `homesm.chat.${what}.${((here ?? away)?.id ?? system.peek()?.home) || 'home'}.${session.peek()?.person.id ?? ''}`;

// The home answers and something waits on the device: chat's part sends it.
effect(() => {
  if (connection.value !== 'open' || !chatShown.value || panel.value) return;
  try {
    if (localStorage.getItem(chatKey('waiting'))?.includes('"state":"waiting"')) void import('../chat/store');
  } catch {
    /* storage may be off: nothing waits */
  }
});
