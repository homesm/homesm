// The writing field of a conversation (docs/development/ui.md, "Chat"):
// a textarea with a Send button always beside it.
// `@` opens the faces of the people the writer may talk with here, its
// groups, everyone and the home; one chosen is a mention by id, and a name
// typed by hand mentions nobody. A message said to the home (it mentions the
// home, or replies to one of the home's messages) shows the home's face
// before it is sent. On a keyboard Enter sends and Shift with Enter makes a
// new line; on a phone's own keyboard Enter makes a new line. The unsent text
// is kept for each conversation on the device; every message goes through the
// queue of what waits (queue.ts), so nothing is lost while the home does not
// answer. Editing a message uses the same field, and needs the home.
//
// "+" beside Send opens a sheet (AddLink.tsx, a part loaded when it is first
// pressed) that adds a picture (Attach.tsx) or links one of the home's own
// things, shown above the field until the message goes and taken away there.
// A picture, one to a message, is offered only while the home answers: a
// message with a picture never waits, it goes at once (the picture uploaded
// first, then the message that names it). Links wait with their message like
// its words. A message with either may have no words.
//
// At a wall panel (the Chat card) a new message first asks "Who is
// writing?" (`who`) and goes marked as written there (`via`); an edit names
// the panel (`panel`).
import type { RefObject } from 'preact';
import { useEffect, useId, useMemo, useRef, useState } from 'preact/hooks';
import { ApiError } from '../api/client';
import { Avatar } from '../kit/avatar';
import { openDialogs } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button, IconButton, cx } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { errorText } from '../state/errors';
import { devices } from '../state/live';
import { demo } from '../state/system';
import { toast } from '../state/toasts';
import { t } from '../text/t';
import { bare, chat, type Conversation, type Message, type Part } from './api';
import { Attached, PictureField, pictureWords, UNUSED_MS, type Pick, type Ready } from './Attach';
import { groupName } from './names';
import { newKey, PARTS_MAX, TEXT_MAX, type Via } from './queue';
import { remake } from './remake';
import { applyAnswer, drafts, write, writing, wrote } from './store';
import { HomeFace } from './Message';
import { atBefore, EVERYONE_MEMBERS_MAX, homeIn, isRef, mentionsHome, partsOf, runsIt, textOf, type Chosen } from './words';
import { present } from './sync';

const AddSheet = lazyPart(() => import('./AddLink').then((x) => x.AddSheet));
const ChosenLinks = lazyPart(() => import('./Links').then((x) => x.ChosenLinks));
/** The field in a demo, which keeps no messages. */
const ChatField = lazyPart(() => import('../demo/ChatField').then((x) => x.ChatField));

/** Faces offered after `@` at once: the rest are found by typing more of the name. */
export const FACES_SHOWN = 8;

/** What the field answers: a message being replied to, by its id or, while it waits too, by its key. */
export interface Replying {
  to?: string;
  key?: string;
  /** Who wrote it and its first line, for the bar above the field. */
  label: string;
  /** It is one of the home's messages: a reply to it is said to the home. */
  home: boolean;
}

/** A face that `@` offers. */
interface Offer {
  key: string;
  name: string;
  chosen: Chosen;
  person?: Conversation['people'][number];
  home?: boolean;
}

/**
 * Closes the sheet on top, in which a press was made, at once, inside the
 * press, so that the writing field can take the cursor in it: the page
 * outside an open sheet takes no focus, and a phone opens its keyboard only
 * for a field focused in the press itself. The sheet's own state follows
 * when it is drawn again.
 */
export const closeSheet = () => openDialogs.peek().at(-1)?.close();

/** Whether the page is used with a phone's own keyboard, where Enter makes a new line. */
const phoneKeyboard = () => typeof matchMedia === 'function' && matchMedia('(hover: none) and (pointer: coarse)').matches;

/** The faces `@` offers in a conversation: its people but the writer, its groups, everyone (where they may use it) and the home where it is a member. */
export function offers(h: Conversation, me: string): Offer[] {
  const out: Offer[] = [];
  if (homeIn(h)) out.push({ key: 'home', name: t('chat.home'), home: true, chosen: { label: `@${t('chat.home')}`, part: { kind: 'home' } } });
  for (const p of present(h)) if (p.id !== me) out.push({ key: p.id, name: p.name, person: p, chosen: { label: `@${p.name}`, part: { kind: 'person', person: p.id } } });
  // A ready-made group nobody renamed has the name null: its preset names it in the reader's words.
  for (const m of h.members) {
    const n = m.kind === 'group' ? groupName(m) : undefined;
    if (m.id && n) out.push({ key: m.id, name: n, chosen: { label: `@${n}`, part: { kind: 'group', group: m.id } } });
  }
  if (present(h).length <= EVERYONE_MEMBERS_MAX || runsIt(h, me)) out.push({ key: 'everyone', name: t('chat.everyone'), chosen: { label: `@${t('chat.everyone')}`, part: { kind: 'everyone' } } });
  return out;
}

/** The faces whose name has a word that starts with what follows `@`. */
export function matching(all: Offer[], query: string): Offer[] {
  const q = query.toLocaleLowerCase();
  return all.filter((o) => !q || o.name.toLocaleLowerCase().split(/\s+/).some((w) => w.startsWith(q))).slice(0, FACES_SHOWN);
}

interface WriterProps {
  cv: string;
  h: Conversation;
  me: string;
  online: boolean;
  replying?: Replying;
  endReply: () => void;
  editing?: Message;
  endEdit: () => void;
  epoch: string | undefined;
  /** The wall panel this page is, named on an edit. */
  panel?: string;
  /** At a wall panel: asks "Who is writing?" before a new message goes; null when the person chose nothing. */
  who?: () => Promise<Via | null>;
  /** The writing field, for the page to give it the cursor in a press (Reply, Edit). */
  fieldRef?: RefObject<HTMLTextAreaElement>;
}

export function Writer(p: WriterProps) {
  return demo.value ? <ChatField fieldRef={p.fieldRef} /> : <Field {...p} />;
}

/** "+" and the sheet it opens, where there is anything to add: a picture (`picture` opens its chooser) or one of the home's things, which goes into the message's `links`. */
export function Plus({ picture, links, setLinks, field }: { picture?: () => void; links: Part[]; setLinks: (f: (l: Part[]) => Part[]) => void; field: RefObject<HTMLTextAreaElement> }) {
  const [open, setOpen] = useState(false);
  if (!picture && !devices.value?.length) return null;
  return (
    <>
      <IconButton icon="plus" class="chat-add" label={t('chat.thing.add')} aria-haspopup="dialog" onClick={() => setOpen(true)} />
      {open && (
        <AddSheet
          picture={picture}
          taken={links}
          done={(p) => {
            setOpen(false);
            if (!p) return;
            setLinks((l) => [...l, p]);
            // After the sheet is gone, which gives the focus back to the button.
            setTimeout(() => field.current?.focus());
          }}
        />
      )}
    </>
  );
}

/** What the message links, above the field. */
export const chosenLinks = (links: Part[], setLinks: (f: (l: Part[]) => Part[]) => void) => !!links.length && <ChosenLinks refs={links} drop={(p) => setLinks((l) => l.filter((x) => x !== p))} />;

function Field({
  cv,
  h,
  me,
  online,
  replying,
  endReply,
  editing,
  endEdit,
  epoch,
  panel,
  who,
  fieldRef,
}: WriterProps) {
  const id = useId();
  const own = useRef<HTMLTextAreaElement>(null);
  const field = fieldRef ?? own;
  const [text, setText] = useState(() => drafts().get(cv));
  /** The field's words now, for what ends after an await: words typed while a picture is sent are not the ones sent. */
  const textNow = useRef(text);
  textNow.current = text;
  const [chosen, setChosen] = useState<Chosen[]>([]);
  const [at, setAt] = useState<{ from: number; query: string } | undefined>();
  const [active, setActive] = useState(0);
  const [busy, setBusy] = useState(false);
  const [pic, setPic] = useState<Pick | undefined>();
  /** Counts the pictures chosen: one made after another was chosen, or after the field showed another conversation, is let go. */
  const chosenPic = useRef(0);
  /** The upload going now, if any. */
  const upload = useRef<AbortController | undefined>(undefined);
  const ready = pic && 'made' in pic ? pic : undefined;
  /** The things of the home the message links, in the order chosen. */
  const [links, setLinks] = useState<Part[]>([]);
  const file = useRef<HTMLInputElement>(null);
  const draftBeforeEdit = useRef<{ text: string; links: Part[] } | undefined>(undefined);
  const all = useMemo(() => offers(h, me), [h, me]);
  const faces = at ? matching(all, at.query) : [];
  const parts = [...partsOf(text.trim(), chosen), ...links];
  /** The picture is on its way: nothing more is added to its message. */
  const going = pic?.state === 'uploading' || pic?.state === 'writing';
  const picture = !editing && online && !going && pic?.state !== 'making';
  const toHome = mentionsHome(parts) || !!replying?.home;

  // Another conversation: its own unsent text.
  useEffect(() => {
    setText(drafts().get(cv));
    setChosen([]);
    setLinks([]);
    setAt(undefined);
    chosenPic.current++;
    setPic(undefined);
    // An upload still going for the conversation before, or for a field that goes, is stopped: its message is not written.
    return () => upload.current?.abort();
  }, [cv]);

  // An edit puts the message's words into the field, and gives back what was there when it ends: also when Reply
  // or another Edit is chosen meanwhile, which keeps the draft from before the first.
  useEffect(() => {
    if (!editing) {
      if (draftBeforeEdit.current !== undefined) stopEdit();
      return;
    }
    draftBeforeEdit.current ??= { text, links };
    const label = (p: Part) => (p.kind === 'home' ? `@${t('chat.home')}` : p.kind === 'everyone' ? `@${t('chat.everyone')}` : p.kind === 'person' ? `@${h.people.find((x) => x.id === p.person)?.name ?? p.alt?.replace(/^@/, '') ?? ''}` : (p.alt ?? ''));
    const was = textOf(editing.parts, label);
    setText(was.text);
    setChosen(was.chosen);
    // One its writer no longer sees has no id here: it goes with the edit.
    setLinks((editing.parts ?? []).filter((p) => isRef(p) && p.id));
    field.current?.focus();
    // Only when another message is edited.
  }, [editing?.id]);

  useEffect(() => {
    if (replying) field.current?.focus();
  }, [replying?.to, replying?.key]);

  const change = (v: string, caret: number) => {
    setText(v);
    if (!editing) drafts().set(cv, v);
    if (v) writing(cv);
    const a = atBefore(v, caret);
    setAt(a);
    setActive(0);
  };

  const pick = (o: Offer) => {
    if (!at) return;
    const el = field.current;
    const caret = el?.selectionStart ?? text.length;
    const v = `${text.slice(0, at.from)}${o.chosen.label} ${text.slice(caret)}`;
    setChosen((c) => (c.some((x) => x.label === o.chosen.label) ? c : [...c, o.chosen]));
    setAt(undefined);
    setText(v);
    if (!editing) drafts().set(cv, v);
    const to = at.from + o.chosen.label.length + 1;
    // After the field shows the new text: the caret after the mention.
    setTimeout(() => {
      el?.focus();
      el?.setSelectionRange?.(to, to);
    });
  };

  /** A file chosen or taken: made anew on the device, then shown to be sent. */
  const choosePicture = async (f: File) => {
    const n = ++chosenPic.current;
    setPic({ state: 'making' });
    const made = await remake(f);
    if (n !== chosenPic.current) return;
    setPic(typeof made === 'string' ? { state: 'failed', why: t(`chat.pic.${made}`) } : { state: 'ready', made, url: URL.createObjectURL(made.picture), key: newKey() });
  };

  const endMessage = () => {
    setText('');
    setChosen([]);
    setLinks([]);
    drafts().delete(cv);
    endReply();
    field.current?.focus();
  };

  /** Sends a message with its picture: the picture first (unless the core still keeps it from a try before), then the message, with the same key every try. */
  async function sendPicture(p: Ready, via: Via | undefined) {
    const words = parts.reduce((n, x) => n + (x.text ? [...x.text].length : 0), 0);
    if (parts.length > PARTS_MAX || words > TEXT_MAX) {
      toast({ tone: 'warn', text: t('chat.cannot_long') });
      return;
    }
    const n = chosenPic.current;
    const sent = text;
    const stop = new AbortController();
    let kept = p.kept && Date.now() - p.kept.at < UNUSED_MS ? p.kept : undefined;
    try {
      if (!kept) {
        setPic({ ...p, state: 'uploading', stop, why: undefined });
        upload.current = stop;
        try {
          const k = await chat.upload(p.made.picture, p.made.small, stop.signal);
          kept = { id: k.id, at: Date.now() };
        } finally {
          if (upload.current === stop) upload.current = undefined;
        }
      }
      if (n !== chosenPic.current) return;
      setPic({ ...p, kept, state: 'writing', stop: undefined, why: undefined });
      const a = await chat.write(cv, {
        client_id: p.key,
        parts: bare(parts),
        picture: kept.id,
        ...(replying?.to ? { reply_to: replying.to } : {}),
        ...(replying?.key ? { reply_to_key: replying.key } : {}),
        ...(via ? { via } : {}),
      });
      wrote(cv, a);
      if (n !== chosenPic.current) return;
      setPic(undefined);
      // Words typed meanwhile stay in the field, to send next; the words sent go (the whole field stays when they were changed).
      const now = textNow.current;
      if (now === sent) endMessage();
      else {
        const rest = now.startsWith(sent) ? now.slice(sent.length).trimStart() : now;
        setText(rest);
        setLinks([]);
        drafts().set(cv, rest);
        endReply();
      }
    } catch (e) {
      if (n !== chosenPic.current) return;
      // Stopped: the picture stays, to send or take away. A message the core refused for what it is goes with a new key and a new upload.
      const anew = e instanceof ApiError && (e.code === 'invalid' || e.code === 'not_found' || e.code === 'conflict');
      setPic({ ...p, state: 'ready', stop: undefined, ...(anew ? { key: newKey(), kept: undefined } : { kept }), why: stop.signal.aborted ? undefined : pictureWords(e) });
    }
  }

  const stopEdit = () => {
    setText(draftBeforeEdit.current?.text ?? drafts().get(cv));
    setChosen([]);
    setLinks(draftBeforeEdit.current?.links ?? []);
    draftBeforeEdit.current = undefined;
    endEdit();
  };

  async function send() {
    if (busy || (pic && pic.state !== 'ready' && pic.state !== 'failed')) return;
    if (!editing && ready) {
      if (!online) {
        setPic({ ...ready, why: t('chat.pic.needs_home') });
        return;
      }
      let via: Via | undefined;
      if (who) {
        const chosen = await who();
        if (!chosen) return;
        via = chosen;
      }
      await sendPicture(ready, via);
      return;
    }
    if (!parts.length) return;
    if (editing) {
      if (!online) return;
      setBusy(true);
      try {
        applyAnswer(cv, await chat.edit(cv, editing.id, { parts: bare(parts), wording: editing.wording ?? editing.place }, panel));
        stopEdit();
      } catch (e) {
        // Its words changed meanwhile: the message as it is now is shown, and the field keeps what was written.
        if (e instanceof ApiError && e.code === 'conflict' && e.current && epoch) {
          applyAnswer(cv, { epoch, message: e.current as Message });
          toast({ tone: 'warn', text: t('chat.edit_conflict') });
        } else toast({ tone: 'warn', text: errorText(e) });
      } finally {
        setBusy(false);
      }
      return;
    }
    let via: Via | undefined;
    if (who) {
      const chosen = await who();
      if (!chosen) return;
      via = chosen;
    }
    const w = write(cv, parts, replying || via ? { ...(replying?.to ? { to: replying.to } : {}), ...(replying?.key ? { key: replying.key } : {}), ...(via ? { via } : {}) } : undefined);
    if (typeof w === 'string') {
      toast({ tone: 'warn', text: t(`chat.cannot_${w}`) });
      return;
    }
    endMessage();
  }

  const onKey = (e: KeyboardEvent) => {
    if (e.isComposing) return;
    if (faces.length) {
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        setActive((i) => (i + (e.key === 'ArrowDown' ? 1 : faces.length - 1)) % faces.length);
        return;
      }
      if (e.key === 'Enter' || e.key === 'Tab') {
        e.preventDefault();
        const o = faces[active];
        if (o) pick(o);
        return;
      }
      if (e.key === 'Escape') {
        e.preventDefault();
        setAt(undefined);
        return;
      }
    }
    if (e.key === 'Escape' && (editing || replying)) {
      e.preventDefault();
      if (editing) stopEdit();
      else endReply();
      return;
    }
    if (e.key === 'Enter' && !e.shiftKey && !phoneKeyboard()) {
      e.preventDefault();
      void send();
    }
  };

  const listId = `${id}-faces`;
  return (
    <div class="chat-writer">
      {(replying || editing) && (
        <div class="chat-writer-bar">
          <Icon name={editing ? 'pencil' : 'undo'} size={16} />
          <span class="chat-writer-what">{editing ? t('chat.editing') : t('chat.replying', { line: replying!.label })}</span>
          <IconButton icon="x" size="sm" label={editing ? t('chat.edit_cancel') : t('chat.reply_cancel')} onClick={editing ? stopEdit : endReply} />
        </div>
      )}
      {editing && !online && <p class="chat-quiet">{t('chat.needs_home')}</p>}
      {pic && !editing && (
        <Attached
          p={pic}
          drop={() => {
            chosenPic.current++;
            setPic(undefined);
          }}
        />
      )}
      {chosenLinks(links, setLinks)}
      {faces.length > 0 && (
        <ul class="chat-faces" id={listId} role="listbox" aria-label={t('chat.faces')}>
          {faces.map((o, i) => (
            <li
              key={o.key}
              id={`${listId}-${i}`}
              role="option"
              aria-selected={i === active}
              class={cx('chat-face-option', i === active && 'is-on')}
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => pick(o)}
            >
              {o.home ? <HomeFace /> : o.person ? <Avatar id={o.person.id} name={o.name} colour={o.person.colour} picture={o.person.picture} size="sm" status={false} /> : <Icon name="users" size={18} />}
              <span class="chat-face-name">{o.name}</span>
            </li>
          ))}
        </ul>
      )}
      <div class="chat-writer-row">
        {toHome && (
          <span class="chat-to-home" title={t('chat.to_home')}>
            <HomeFace />
            <span class="visually-hidden">{t('chat.to_home')}</span>
          </span>
        )}
        <label class="visually-hidden" for={`${id}-text`}>
          {t('chat.write_label')}
        </label>
        <textarea
          ref={field}
          id={`${id}-text`}
          class="chat-text"
          rows={1}
          maxLength={16_000}
          value={text}
          placeholder={t('chat.write')}
          enterkeyhint={phoneKeyboard() ? 'enter' : 'send'}
          aria-autocomplete="list"
          aria-controls={faces.length ? listId : undefined}
          aria-expanded={faces.length > 0}
          aria-activedescendant={faces.length ? `${listId}-${active}` : undefined}
          onInput={(e) => {
            const el = e.currentTarget;
            change(el.value, el.selectionStart ?? el.value.length);
          }}
          onKeyDown={onKey}
          onBlur={() => setAt(undefined)}
        />
        <PictureField input={file} chosen={(f) => void choosePicture(f)} />
        {!going && <Plus picture={picture ? () => file.current?.click() : undefined} links={links} setLinks={setLinks} field={field} />}
        <Button
          variant="primary"
          icon={editing ? 'check' : 'right'}
          busy={busy || going}
          aria-disabled={editing ? !parts.length || !online : !parts.length && !ready}
          onClick={() => void send()}
        >
          {editing ? t('chat.save') : t('chat.send')}
        </Button>
      </div>
    </div>
  );
}
