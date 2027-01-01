// Chat's part of the API as chat's pages use it (docs/contracts/api.md,
// "Chat kept in HomeSM"), typed from the contract. The event connection's
// side of chat (the topics `chats`, `chat:<cv>` and `chat_count`, `since`,
// `resync`, `typing`) is in store.ts; this is the routes, and the person's own
// chat settings as last read or saved (`own`), which chat's pages and
// Settings › Chat share, so that a view chosen there is drawn at once. They
// are read when this part loads, before a conversation is
// drawn, and read again when the event connection opens again after a
// reading that failed; never on a draw.
import { effect, signal } from '@preact/signals';
import { ApiError, apiUrl, request } from '../api/client';
import type { components } from '../api/schema';
import type { ApiErrorCode, Operation } from '../api/types';
import { chatShown } from '../state/chat';
import { errorText } from '../state/errors';
import { connection } from '../state/live';
import { inPhoneApp } from '../state/phone-app';
import { session } from '../state/system';
import { toast } from '../state/toasts';

type S = components['schemas'];
export type ChatSettings = S['ChatSettings'];
export type ChatSettingsChange = S['ChatSettingsChange'];
export type Contact = S['ChatContact'];
export type ChatPerson = S['ChatPerson'];
export type Member = S['ChatMember'];
export type MemberRef = S['ChatMemberRef'];
export type Conversation = S['ChatConversation'];
export type ConversationNew = S['ChatConversationNew'];
export type ConversationChange = S['ChatConversationChange'];
export type MembersNew = S['ChatMembersNew'];
export type Mine = S['ChatMine'];
export type Summary = S['ChatSummary'];
export type Overview = S['ChatOverview'];
export type Count = S['ChatCount'];
export type Author = S['ChatAuthor'];
export type Part = S['ChatPart'];
export type Message = S['ChatMessage'];
export type MessageNew = S['ChatMessageNew'];
export type MessageChange = S['ChatMessageChange'];
export type MessageAnswer = S['ChatMessageAnswer'];
export type Messages = S['ChatMessages'];
export type Change = S['ChatChange'];
export type Alert = S['ChatAlert'];
export type Clear = S['ChatClear'];
export type Typing = S['ChatTyping'];
export type Read = S['ChatRead'];
export type Pins = S['ChatPins'];
export type Search = S['ChatSearch'];
export type Erase = S['ChatErase'];
export type PersonSettings = S['ChatPersonSettings'];
export type PersonSettingsChange = S['ChatPersonSettingsChange'];
export type PictureKept = { id: string; width?: number; height?: number };

/** A message's parts as the core takes them: without what only an answer holds. */
export const bare = (parts: readonly Part[] | undefined) => (parts ?? []).map(({ alt: _a, starts: _s, ends: _e, all_day: _d, on: _o, ...p }) => p);
/** What a page of messages asks: the newest, those before a place, those around a message, or what changed after a number. */
export type MessagesQuery = { before?: number; around?: string; limit?: number; since?: number; epoch?: string };

const enc = encodeURIComponent;
const cv = (id: string) => `/chat/conversations/${enc(id)}`;
const msg = (c: string, m: string) => `${cv(c)}/messages/${enc(m)}`;
const q = (params: Record<string, string | number | undefined>) => {
  const s = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) if (v !== undefined && v !== '') s.set(k, String(v));
  const out = s.toString();
  return out ? `?${out}` : '';
};

export const chat = {
  /** The home's chat settings; `{on: false}` while chat is off. */
  settings: () => request<ChatSettings>('GET', '/chat'),
  /** Turns chat on or off and sets the keeping times (an administrator of the home). */
  setSettings: (b: ChatSettingsChange) => request<ChatSettings>('PUT', '/chat', b),
  /** The people and groups the asker may be in a conversation with. */
  people: () => request<Contact[]>('GET', '/chat/people'),
  /** The asker's conversations, as the topic `chats` sums them up. */
  conversations: () => request<Summary[]>('GET', '/chat/conversations'),
  /** Starts a direct or group conversation; a direct one found again answers it. */
  start: (b: ConversationNew) => request<Conversation>('POST', '/chat/conversations', b),
  conversation: (id: string) => request<Conversation>('GET', cv(id)),
  change: (id: string, b: ConversationChange) => request<Conversation>('PATCH', cv(id), b),
  addMembers: (id: string, b: MembersNew) => request<Conversation>('POST', `${cv(id)}/members`, b),
  /** Takes one member out: `u_…`, `g_…`, `home` or `residents`; the conversation as it is now, or nothing (`204`) when that took the asker out too, which is done as well. */
  removeMember: (id: string, member: string) => request<Conversation | undefined>('DELETE', `${cv(id)}/members${q({ member })}`),
  leave: (id: string) => request<void>('POST', `${cv(id)}/leave`),
  setMine: (id: string, b: Mine) => request<Mine>('PATCH', `${cv(id)}/mine`, b),
  messages: (id: string, query: MessagesQuery = {}) => request<Messages>('GET', `${cv(id)}/messages${q(query)}`),
  /** Writes a message; the same `client_id` again answers the one stored. */
  write: (id: string, b: MessageNew) => request<MessageAnswer>('POST', `${cv(id)}/messages`, b),
  message: (id: string, m: string) => request<MessageAnswer>('GET', msg(id, m)),
  /** Edits one's own message; refused with `conflict` and the message as it is (`ApiError.current`) when its words changed meanwhile. */
  edit: (id: string, m: string, b: MessageChange, panel?: string) => request<MessageAnswer>('PATCH', `${msg(id, m)}${q({ panel })}`, b),
  /** Removes a message for everyone; one written at a wall panel is removed there (`panel`) within its 5 minutes. */
  remove: (id: string, m: string, panel?: string) => request<MessageAnswer>('DELETE', `${msg(id, m)}${q({ panel })}`),
  react: (id: string, m: string, emoji: string) => request<MessageAnswer>('PUT', `${msg(id, m)}/reactions`, { emoji }),
  unreact: (id: string, m: string, emoji: string) => request<MessageAnswer>('DELETE', `${msg(id, m)}/reactions${q({ emoji })}`),
  /** Presses a button of a message of the home, by its id. */
  answer: (id: string, m: string, button: string, panel?: string) => request<MessageAnswer>('POST', `${msg(id, m)}/answer${q({ panel })}`, { button }),
  /** Pins a message, until `tonight`, an instant, or until taken down (no `until`). */
  pin: (id: string, m: string, until?: string) => request<Pins>('PUT', `${msg(id, m)}/pin`, until ? { until } : {}),
  unpin: (id: string, m: string) => request<Pins>('DELETE', `${msg(id, m)}/pin`),
  /** "Remove for me" of a message of the home, and bringing it back. */
  hide: (id: string, m: string) => request<void>('PUT', `${msg(id, m)}/hidden`),
  unhide: (id: string, m: string) => request<void>('DELETE', `${msg(id, m)}/hidden`),
  /** Moves the asker's read mark, with the epoch it was read in. */
  read: (id: string, seq: number, epoch: string) => request<void>('POST', `${cv(id)}/read`, { seq, epoch }),
  /** Uploads a picture and its small form, made anew by the page, before its message is written; `stop` ends it (a refusal of `network`). */
  upload: async (picture: Blob, small: Blob, stop?: AbortSignal): Promise<PictureKept> => {
    const f = new FormData();
    f.append('picture', picture);
    f.append('small', small);
    let r: Response;
    try {
      r = await fetch(apiUrl('/chat/pictures'), { method: 'POST', credentials: 'same-origin', headers: { 'X-Requested-With': 'homesm' }, body: f, signal: stop });
    } catch {
      throw new ApiError(0, 'network');
    }
    const data = (await r.json().catch(() => null)) as (PictureKept & { error?: { code?: ApiErrorCode; message?: string; field?: string; retry_after_s?: number; limit?: string } }) | null;
    const e = data?.error;
    if (!r.ok) throw new ApiError(r.status, e?.code ?? 'internal', e?.field, e?.message, e?.retry_after_s, undefined, undefined, e?.limit);
    return data as PictureKept;
  },
  /** Search of the asker's conversations; `before` the last result's place, with its conversation. */
  search: (text: string, before?: { conversation: string; place: number }) => request<Search>('GET', `/chat/search${q({ q: text, conversation: before?.conversation, before: before?.place })}`),
  /** Erases all of the asker's own messages: an operation done in steps. */
  eraseMine: () => request<Operation>('DELETE', '/chat/mine'),
  erase: () => request<Erase>('GET', '/chat/erase'),
  askErase: () => request<Erase>('POST', '/chat/erase'),
  takeEraseBack: () => request<Erase>('DELETE', '/chat/erase'),
  /** The person's own chat settings (only one's own may be read); every answer is kept in `own`, so what they set is drawn at once. */
  personSettings: (person: string) => request<PersonSettings>('GET', `/people/${enc(person)}/chat`).then(keep(person)),
  setPersonSettings: (person: string, b: PersonSettingsChange) => request<PersonSettings>('PATCH', `/people/${enc(person)}/chat`, b).then(keep(person)),
};

/** How a person's conversations are drawn: `standard` or `bubbles`. */
export type View = NonNullable<PersonSettings['view']>;
/** The signed-in person's own chat settings as last read or saved, by any page of chat or Settings › Chat. */
export const own = signal<{ id: string; s: PersonSettings } | undefined>(undefined);
/** The person whose settings were read, or are being read: each once while the page is loaded, and again only after a reading that failed. */
let asked = '';
let failed = false;
function keep(id: string) {
  return (s: PersonSettings) => {
    asked = id;
    failed = false;
    own.value = { id, s };
    return s;
  };
}

// Read when this part loads, for whoever is signed in with chat; after a failed reading, again when the event connection opens again.
let wasOpen = false;
effect(() => {
  const me = chatShown.value ? session.value?.person.id : undefined;
  const opened = connection.value === 'open';
  const reopened = opened && !wasOpen;
  wasOpen = opened;
  if (!me || (asked === me && !(failed && reopened))) return;
  asked = me;
  failed = false;
  chat.personSettings(me).catch(() => {
    if (asked === me) failed = true;
  });
});

/** The view a person's chat settings give: what they chose, else Bubbles, which they have until they choose. */
export const viewIn = (s?: PersonSettings): View => s?.view ?? 'bubbles';
/** The person's view, from their chat settings read when chat's part loaded: Bubbles until they come and where they chose none. */
export const viewOf = (me: string): View => viewIn(own.value?.id === me ? own.value.s : undefined);

/**
 * Addresses of what is fetched as a file: a picture, its small form, a saved
 * conversation or all of them (ZIP). A page in panel mode names its panel on
 * every route the contract gives `panel` (editing, removing, a button's
 * answer, a picture and its small form): a camera's still then shows only
 * when that camera's card is on the screen the panel shows.
 */
export const chatUrl = {
  picture: (cp: string, panel?: string) => apiUrl(`/chat/pictures/${enc(cp)}${q({ panel })}`),
  small: (cp: string, panel?: string) => apiUrl(`/chat/pictures/${enc(cp)}/small${q({ panel })}`),
  export: (id: string) => apiUrl(`${cv(id)}/export`),
  exportAll: () => apiUrl('/chat/export'),
};

export { inPhoneApp };

/**
 * Saves a conversation or all of the person's own as one ZIP file, saying how
 * it goes; the part that does it (Saving.ts) loads when first asked for.
 * Inside the phone app it is a plain navigation to the file, with no
 * download attribute, so that the app takes it from the page's navigation,
 * streams it to disk and says a refusal in its own words.
 */
export function saveZip(url: string) {
  if (!inPhoneApp()) return void import('./Saving').then((s) => s.save(url), (e) => toast({ tone: 'warn', text: errorText(e) }));
  const a = document.createElement('a');
  a.href = url;
  a.click();
}
