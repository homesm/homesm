// What may be done with one message (docs/development/ui.md, "Chat"):
// the sheet its "⋯" opens, and holding it,
// right-clicking it or Enter on it. Reply; React with the six offered or one
// from the keyboard; Edit one's own; Remove, with the words that it may
// already have been read and may remain in a backup; Remove for me on the
// home's messages; Pin, with no end, until tonight or until a day, and Take
// down; Add to a list, whose sheet is a part loaded when
// it is first opened (AddToList.tsx). What needs the home is not offered while
// it does not answer; Reply is, since a reply waits like any message.
import { signal } from '@preact/signals';
import { useEffect, useState } from 'preact/hooks';
import { request } from '../api/client';
import { confirm, Dialog } from '../kit/dialog';
import { lazyPart } from '../kit/lazy';
import { Button } from '../kit/kit';
import type { List } from '../lists/api';
import { errorText } from '../state/errors';
import { panel } from '../state/panel';
import { isAdmin, may as allowed } from '../state/system';
import { toast } from '../state/toasts';
import { t } from '../text/t';
import { chat, type ChatPerson, type Conversation, type Message } from './api';
import { applyAnswer, onPerson } from './store';
import { closeSheet } from './Writer';
import { EMOJI_MAX, isRef, OFFERED, pinDay, reactionText, runsIt } from './words';

/** Lists offered at most: a home's lists are a few; the sheet names each, and a list beyond these is reached from its own page. */
export const LISTS_MAX = 100;
/** The lists the person may add to (`GET /lists`, those they may control, as a list's page judges it, less the hidden ones, as the Lists page leaves them out); undefined until read. */
export const addable = signal<List[] | undefined>(undefined);
let listsRead: Promise<void> | undefined;
// They were judged by the rights of the person signed in: another reads them anew.
onPerson(() => void (addable.value = listsRead = undefined));
/** Reads the lists once, when a message's menu first needs them, and again with `again` (each time the sheet opens); a read that failed is tried again by the next menu. */
export function readLists(again = false): Promise<void> {
  if (listsRead && !again) return listsRead;
  // An answer that comes once another person signed in, or after a later reading, is let go.
  const r: Promise<void> = (listsRead = request<List[]>('GET', '/lists').then(
    (l) => void (listsRead === r && (addable.value = l.filter((x) => !x.hidden && allowed('control', { device: x.id, place: x.place })).slice(0, LISTS_MAX))),
  ).catch(() => void (listsRead = undefined)));
  return r;
}

const ListSheet = lazyPart(() => import('./AddToList').then((x) => x.ListSheet));

/** What the person may do with a message, their own and another's, also at a wall panel. */
export function mayDo(m: Message, h: Conversation | undefined, me: string) {
  const own = m.author.kind === 'person' && m.author.id === me;
  const text = m.kind === 'text' && !m.removed && !m.hidden;
  const home = m.author.kind === 'home';
  const runs = runsIt(h, me) && h?.kind !== 'direct';
  let remove: boolean;
  if (!text) remove = false;
  else if (home) remove = isAdmin.value || m.source?.person === me;
  // Written at a wall panel: after its 5 minutes, who runs it, or in a direct conversation the person whose sign-in the panel used.
  else if (m.via) remove = runs || (h?.kind === 'direct' && own);
  else remove = own || runs;
  return {
    reply: text,
    react: text,
    edit: text && own && !m.via && !!m.parts?.length,
    remove,
    hide: text && home,
    pin: text,
    // Its words onto a list: any message with words, the person's own, another's or the home's; never at a wall panel.
    list: text && !!m.parts?.some((p) => !isRef(p)) && !panel.value,
  };
}

export function Actions({ cv, m, h, me, gone, online, close, reply, edit }: { cv: string; m: Message; h: Conversation | undefined; me: string; gone: ReadonlyMap<string, ChatPerson>; online: boolean; close: () => void; reply: () => void; edit: () => void }) {
  const [typed, setTyped] = useState('');
  const [day, setDay] = useState('');
  const [step, setStep] = useState<'all' | 'pin' | 'list'>('all');
  const may = mayDo(m, h, me);
  const pinned = h?.pins.some((p) => p.message === m.id);
  // Offered only when the person has a list they may add to: the lists are read when a menu first needs them.
  useEffect(() => void (may.list && online && readLists()), [online]);
  const lists = may.list && online && !!addable.value?.length;

  async function act(f: () => Promise<unknown>) {
    close();
    try {
      await f();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  }
  const react = (emoji: string) => {
    const mine = m.reactions?.find((r) => r.emoji === emoji)?.people.includes(me);
    return act(async () => applyAnswer(cv, mine ? await chat.unreact(cv, m.id, emoji) : await chat.react(cv, m.id, emoji)));
  };
  const remove = async () => {
    close();
    const ok = await confirm({ title: t('chat.remove_title'), text: t('chat.remove_text'), yes: t('chat.remove'), danger: true });
    if (!ok) return;
    try {
      applyAnswer(cv, await chat.remove(cv, m.id));
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  const pin = (until?: string) => act(() => chat.pin(cv, m.id, until));

  return (
    <Dialog open onClose={close} title={step === 'list' ? t('chat.list.add') : t('chat.actions')} size="sm">
      {step === 'list' ? (
        <ListSheet m={m} h={h} gone={gone} close={close} />
      ) : step === 'pin' ? (
        <div class="chat-actions">
          <Button block onClick={() => void pin()}>
            {t('chat.pin_no_end')}
          </Button>
          <Button block onClick={() => void pin('tonight')}>
            {t('chat.pin_tonight')}
          </Button>
          <form
            class="chat-pin-day"
            onSubmit={(e) => {
              e.preventDefault();
              const until = pinDay(day);
              if (until) void pin(until);
            }}
          >
            <label>
              <span>{t('chat.pin_until_day')}</span>
              <input type="date" class="input" value={day} onInput={(e) => setDay(e.currentTarget.value)} required />
            </label>
            <Button type="submit">{t('chat.pin')}</Button>
          </form>
        </div>
      ) : (
        <div class="chat-actions">
          {!online && <p class="chat-quiet">{t('chat.needs_home')}</p>}
          {may.reply && (
            <Button
              block
              icon="undo"
              onClick={() => {
                closeSheet();
                close();
                reply();
              }}
            >
              {t('chat.reply')}
            </Button>
          )}
          {may.react && online && (
            <fieldset class="chat-react">
              <legend>{t('chat.react')}</legend>
              <div class="chat-react-row">
                {OFFERED.map((e) => (
                  <button key={e} type="button" class="chat-react-one" aria-label={reactionText(e, 1)} onClick={() => void react(e)}>
                    {e}
                  </button>
                ))}
              </div>
              <form
                class="chat-react-typed"
                onSubmit={(e) => {
                  e.preventDefault();
                  const v = typed.trim();
                  if (v) void react(v);
                }}
              >
                <label class="visually-hidden" for={`react-${m.id}`}>
                  {t('chat.react_typed')}
                </label>
                <input id={`react-${m.id}`} class="input" value={typed} maxLength={EMOJI_MAX} placeholder={t('chat.react_typed')} onInput={(e) => setTyped(e.currentTarget.value)} />
                <Button type="submit">{t('chat.react')}</Button>
              </form>
            </fieldset>
          )}
          {may.edit && online && (
            <Button
              block
              icon="pencil"
              onClick={() => {
                closeSheet();
                close();
                edit();
              }}
            >
              {t('chat.edit')}
            </Button>
          )}
          {may.pin && online && (pinned ? <Button block icon="pin" onClick={() => void act(() => chat.unpin(cv, m.id))}>{t('chat.unpin')}</Button> : <Button block icon="pin" onClick={() => setStep('pin')}>{t('chat.pin')}</Button>)}
          {may.hide && online && (
            <Button block icon="eyeoff" onClick={() => void act(() => chat.hide(cv, m.id))}>
              {t('chat.hide')}
            </Button>
          )}
          {lists && (
            <Button block icon="checklist" onClick={() => setStep('list')}>
              {t('chat.list.add')}
            </Button>
          )}
          {/* Removing is a quiet danger action at the menu's end, as the interface's other menus have theirs. */}
          {may.remove && online && (
            <Button block variant="quiet" icon="trash" class="chat-act-danger" onClick={() => void remove()}>
              {t('chat.remove')}
            </Button>
          )}
        </div>
      )}
    </Dialog>
  );
}
