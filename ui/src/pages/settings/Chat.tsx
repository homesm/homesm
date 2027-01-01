// Settings › Chat (docs/development/ui.md, "Settings › Chat" and "A person's
// own chat settings").
// A part of Settings, loaded when the section is opened,
// with its texts: only chat's api and the words of where messages are kept
// (chat/kept.tsx) come from chat's part.
//
// - For an administrator of the home: before the switch, what turning chat on
//   means, in the words of the page that turns it on (where messages are kept,
//   who can read them, that administrators cannot open conversations they are
//   not in, that from away the home must be reachable, the backups; in a flat
//   of a building, the operator and no backup) and the first line it writes
//   in Family; then the switch, the keeping times within their limits, and
//   erasing all of the home's chat behind a typed word, which says what it
//   removes, that it takes effect after 7 days, that every member is told and
//   can save theirs, that it can be taken back, and that the switch stays as it
//   is. A coming erase shows its day and "Take it back".
// - For every person, while chat is on: their own settings, which are theirs
//   alone (no administrator sees another's): how their conversations look
//   (Bubbles until they choose, or Standard, with a drawing of each), "Show
//   others when I am writing and what I have read", and which of their
//   outside channels is told of mentions and direct messages, without the
//   words.
// - For every person while the home keeps chat, on or off: "Save my
//   conversations" and "Erase my messages". With chat off the home's chat
//   settings say whether it keeps a chat file (`ChatSettings.kept`).
// - A coming erase, or the person's outside channels, that could not be read
//   is said, with Try again, never taken for none.
// With chat off nothing else of chat shows.
import { useEffect, useState } from 'preact/hooks';
import { api, ApiError } from '../../api/client';
import type { Channels } from '../../api/types';
import { confirm, Dialog } from '../../kit/dialog';
import { Button, Card, cx, Empty, SelectField, Spinner, SwitchRow, TextField } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { deviceById } from '../../home/model';
import { upsertOperation, useTopics } from '../../state/live';
import { panel } from '../../state/panel';
import { building, may, session, system } from '../../state/system';
import { toast } from '../../state/toasts';
import { date } from '../../text/format';
import { partName } from '../../text/names';
import { t } from '../../text/t';
import { chat, chatUrl, saveZip, viewIn, type ChatSettings, type Erase, type PersonSettings, type View } from '../../chat/api';
import { KeptWords } from '../../chat/kept';
import './chat-settings.css';

/** The keeping times a home has until an administrator sets others (days). */
export const KEEP_DEFAULT = { messages: 365, people_pictures: 90, home_pictures: 30 } as const;
/** The longest keeping time a home may set (days); in a building the installation's longest, which no flat exceeds. */
export const KEEP_MAX = 365;
type Keep = { messages: number; people_pictures: number; home_pictures: number };
const KEEPS = ['messages', 'people_pictures', 'home_pictures'] as const;

/** Whether keeping times are whole days within 1 and the longest. */
export const keepOk = (k: Keep, longest = KEEP_MAX) => KEEPS.every((x) => Number.isInteger(k[x]) && k[x] >= 1 && k[x] <= longest);

/** Whether a typed word confirms erasing the home's chat: the word in the reader's language, spaces and case aside. */
export const eraseConfirmed = (typed: string) => typed.trim().toLocaleLowerCase() === t('chat.set.erase_word').toLocaleLowerCase();

export function ChatSection() {
  const on = !!system.value?.chat;
  const admin = may('administer');
  const me = session.value?.person.id ?? '';
  const [s, setS] = useState<ChatSettings | null>(null);
  const [erase, setErase] = useState<Erase | null>(null);
  /** Why a coming erase could not be read: said, not taken for none. */
  const [eraseWhy, setEraseWhy] = useState<string>();
  const [failed, setFailed] = useState<string>();
  const readErase = () => {
    // While it is read again nothing is shown as if none were coming.
    setErase(null);
    setEraseWhy(undefined);
    chat.erase().then(setErase, (e) => {
      setErase({});
      setEraseWhy(errorText(e));
    });
  };
  useEffect(() => {
    setFailed(undefined);
    chat.settings().then(setS, (e) => setFailed(errorText(e)));
    readErase();
  }, [on]);
  if (failed) return <Card title={t('settings.chat')}>{<p class="muted">{failed}</p>}</Card>;
  if (!s || !erase) return <Spinner label={t('common.loading')} />;
  const keeps = s.on || !!s.kept || !!erase.at;
  return (
    <>
      {admin && <OnOff s={s} set={setS} />}
      {admin && s.on && <KeepTimes s={s} set={setS} />}
      {s.on && me && <Mine me={me} />}
      {keeps && <Yours />}
      {eraseWhy ? (
        <Card title={t('chat.set.erase_title')}>
          <p class="attention" role="status">
            {t('chat.set.erase_unread', { why: eraseWhy })}
          </p>
          <div class="form-actions">
            <Button onClick={readErase}>{t('common.try_again')}</Button>
          </div>
        </Card>
      ) : (
        (admin ? keeps : !!erase.at) && <EraseHome erase={erase} set={setErase} admin={admin} on={s.on} />
      )}
      {!admin && !s.on && !keeps && !eraseWhy && (
        <Card>
          <Empty icon="chat" title={t('chat.why.chat_off')}>
            {t('chat.set.off_ask')}
          </Empty>
        </Card>
      )}
    </>
  );
}

/** Turning chat on, with what that means said before the switch, and off, with what stays and what stops. */
function OnOff({ s, set }: { s: ChatSettings; set: (s: ChatSettings) => void }) {
  const [busy, setBusy] = useState(false);
  const put = async (on: boolean) => {
    if (!on && !(await confirm({ title: t('chat.set.off_title'), text: t('chat.set.off_text'), yes: t('chat.set.off_yes') }))) return;
    setBusy(true);
    try {
      set(await chat.setSettings({ on }));
    } catch (e) {
      // A vacant flat and the common areas of a building take no chat.
      toast({ tone: 'warn', text: e instanceof ApiError && e.code === 'conflict' ? t('chat.set.cannot_here') : errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  if (!s.on)
    return (
      <Card title={t('chat.set.on_title')}>
        <p>{t('chat.set.on_intro')}</p>
        <KeptWords />
        <p class="small muted">{t('chat.set.first_line')}</p>
        <blockquote class="chat-first-line">{t('chat.line.welcome')}</blockquote>
        <div class="form-actions">
          <Button variant="primary" icon="chat" busy={busy} onClick={() => void put(true)}>
            {t('chat.set.turn_on')}
          </Button>
        </div>
      </Card>
    );
  return (
    <Card title={t('settings.chat')}>
      <SwitchRow label={t('chat.set.is_on')} hint={t('chat.set.off_hint')} checked onChange={(v) => !busy && void put(v)} disabled={busy} />
      <details>
        <summary>{t('chat.kept.title')}</summary>
        <KeptWords />
      </details>
    </Card>
  );
}

/** The home's keeping times, 1 to the longest days each; a shorter time takes away what was written before only 7 days later. */
function KeepTimes({ s, set }: { s: ChatSettings; set: (s: ChatSettings) => void }) {
  const was: Keep = s.keep ?? KEEP_DEFAULT;
  const longest = s.keep_longest ?? KEEP_MAX;
  const [k, setK] = useState<Record<(typeof KEEPS)[number], string>>({ messages: String(was.messages), people_pictures: String(was.people_pictures), home_pictures: String(was.home_pictures) });
  const [busy, setBusy] = useState(false);
  const next: Keep = { messages: Number(k.messages), people_pictures: Number(k.people_pictures), home_pictures: Number(k.home_pictures) };
  const ok = keepOk(next, longest);
  const changed = KEEPS.some((x) => next[x] !== was[x]);
  const save = async () => {
    setBusy(true);
    try {
      set(await chat.setSettings({ on: true, keep: next }));
      toast({ tone: 'ok', text: t('common.saved') });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title={t('chat.set.keep_title')}>
      <p class="small muted">{building.value ? t('chat.set.keep_building', { days: longest }) : t('chat.set.keep_hint', { days: longest })}</p>
      {KEEPS.map((x) => {
        const n = Number(k[x]);
        const bad = !Number.isInteger(n) || n < 1 || n > longest;
        return (
          <TextField
            key={x}
            label={t(`chat.set.keep_${x}`)}
            type="number"
            inputMode="numeric"
            min={1}
            max={longest}
            step={1}
            value={k[x]}
            onValue={(v) => setK({ ...k, [x]: v })}
            suffix={t('chat.set.days')}
            error={bad ? t('chat.set.keep_bad', { days: longest }) : null}
          />
        );
      })}
      <p class="small muted">{t('chat.set.keep_shorter')}</p>
      {s.keep_from && <p class="small attention">{t('chat.set.keep_from', { date: date(s.keep_from) })}</p>}
      <div class="form-actions">
        <Button variant="primary" busy={busy} disabled={!ok || !changed} onClick={() => void save()}>
          {t('common.save')}
        </Button>
      </div>
    </Card>
  );
}

/** Erasing all of the home's chat, 7 days later, behind a typed word; a coming erase with its day and "Take it back". */
function EraseHome({ erase, set, admin, on }: { erase: Erase; set: (e: Erase) => void; admin: boolean; on: boolean }) {
  const [asking, setAsking] = useState(false);
  const [typed, setTyped] = useState('');
  const [busy, setBusy] = useState(false);
  const run = async (f: () => Promise<Erase>) => {
    setBusy(true);
    try {
      set(await f());
      setAsking(false);
      setTyped('');
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  if (erase.at)
    return (
      <Card title={t('chat.set.erase_title')}>
        <p class="attention" role="status">
          {t('chat.set.erase_coming', { date: date(erase.at) })}
        </p>
        <p class="small muted">{t('chat.set.erase_save')}</p>
        {admin && (
          <div class="form-actions">
            <Button busy={busy} onClick={() => void run(chat.takeEraseBack)}>
              {t('chat.set.erase_back')}
            </Button>
          </div>
        )}
      </Card>
    );
  if (!admin) return null;
  return (
    <Card title={t('chat.set.erase_title')}>
      <p class="small muted">{t('chat.set.erase_about')}</p>
      <div class="form-actions">
        <Button variant="danger" icon="trash" onClick={() => setAsking(true)}>
          {t('chat.set.erase')}
        </Button>
      </div>
      {asking && (
        <Dialog
          open
          onClose={() => setAsking(false)}
          title={t('chat.set.erase_ask_title')}
          footer={
            <>
              <Button onClick={() => setAsking(false)}>{t('common.cancel')}</Button>
              <Button variant="danger" busy={busy} disabled={!eraseConfirmed(typed)} onClick={() => void run(chat.askErase)}>
                {t('chat.set.erase')}
              </Button>
            </>
          }
        >
          <p>{t('chat.set.erase_what')}</p>
          <p>{t('chat.set.erase_when')}</p>
          <p>{on ? t('chat.set.erase_switch_on') : t('chat.set.erase_switch_off')}</p>
          <TextField label={t('chat.set.erase_type', { word: t('chat.set.erase_word') })} value={typed} onValue={setTyped} autoComplete="off" />
        </Dialog>
      )}
    </Card>
  );
}

/** The person's own chat settings: theirs alone, read and changed only by them. */
function Mine({ me }: { me: string }) {
  useTopics('devices');
  const [p, setP] = useState<PersonSettings | null>(null);
  /** Undefined while they are read; a reading that failed is said (`channelsWhy`). */
  const [channels, setChannels] = useState<Channels['channels']>();
  const [channelsWhy, setChannelsWhy] = useState<string>();
  const readChannels = () => {
    setChannels(undefined);
    setChannelsWhy(undefined);
    api.channels(me).then(
      (c) => setChannels(c.channels),
      (e) => setChannelsWhy(errorText(e)),
    );
  };
  useEffect(() => {
    chat.personSettings(me).then(setP, (e) => toast({ tone: 'warn', text: errorText(e) }));
    readChannels();
  }, [me]);
  if (!p) return null;
  const change = async (b: Parameters<typeof chat.setPersonSettings>[1]) => {
    const before = p;
    setP({ ...p, ...b } as PersonSettings);
    try {
      setP(await chat.setPersonSettings(me, b));
    } catch (e) {
      setP(before);
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  const key = (c: { device: string; part: string } | null | undefined) => (c ? `${c.device}/${c.part}` : '');
  const label = (c: { device: string; part: string }) => {
    const d = deviceById.value.get(c.device);
    const part = d?.parts.find((x) => x.id === c.part);
    return d && part ? partName(d, part) : c.device;
  };
  return (
    <Card title={t('chat.set.mine_title')}>
      <p class="small muted">{t('chat.set.mine_hint')}</p>
      <ViewPick view={viewIn(p)} pick={(view) => void change({ view })} />
      <SwitchRow label={t('chat.set.show_marks')} hint={t('chat.set.show_marks_hint')} checked={p.show_marks} onChange={(v) => void change({ show_marks: v })} />
      {channelsWhy ? (
        <>
          <p class="attention" role="status">
            {t('chat.set.channel_unread', { why: channelsWhy })}
          </p>
          <div class="form-actions">
            <Button onClick={readChannels}>{t('common.try_again')}</Button>
          </div>
        </>
      ) : (
        channels && (
          <SelectField
            label={t('chat.set.channel')}
            hint={channels.length ? t('chat.set.channel_hint') : t('chat.set.channel_none_set')}
            value={key(p.channel)}
            disabled={!channels.length && !p.channel}
            onValue={(v) => {
              const c = channels.find((x) => key(x) === v);
              void change({ channel: c ? { device: c.device, part: c.part } : null });
            }}
            options={[{ value: '', label: t('chat.set.channel_off') }, ...channels.map((c) => ({ value: key(c), label: label(c) }))]}
          />
        )
      )}
    </Card>
  );
}

/** The views a person chooses between, Bubbles first: what they have until they choose. */
const VIEWS: readonly View[] = ['bubbles', 'standard'];

/**
 * How the person's conversations are drawn: Bubbles or Standard, each with a
 * small drawing of itself made of styles alone. Saved with their own chat
 * settings, so it holds on every device of theirs, and drawn by chat's pages
 * at once (chat/api.ts keeps what was saved).
 */
function ViewPick({ view, pick }: { view: View; pick: (v: View) => void }) {
  return (
    <fieldset class="chat-view-pick">
      <legend>{t('chat.set.view')}</legend>
      <p class="small muted">{t('chat.set.view_hint')}</p>
      <div class="chat-view-ones">
        {VIEWS.map((v) => (
          <label key={v} class={cx('chat-view-one', v === view && 'is-on')}>
            <span class={`chat-view-draw is-${v}`} aria-hidden="true">
              <span />
              <span />
              <span />
            </span>
            <span class="chat-view-name">
              <input type="radio" name="chat-view" value={v} checked={v === view} onChange={() => pick(v)} />
              {t(v === 'bubbles' ? 'chat.set.view_bubbles' : 'chat.set.view_standard')}
            </span>
            <span class="small muted">{t(v === 'bubbles' ? 'chat.set.view_bubbles_hint' : 'chat.set.view_standard_hint')}</span>
          </label>
        ))}
      </div>
    </fieldset>
  );
}

/** Saving all of the person's conversations, and erasing all of their messages: with chat on or off, while the home keeps chat. */
function Yours() {
  const [busy, setBusy] = useState(false);
  const eraseMine = async () => {
    if (!(await confirm({ title: t('chat.set.erase_mine_title'), text: t('chat.set.erase_mine_text'), yes: t('chat.set.erase_mine'), danger: true }))) return;
    setBusy(true);
    try {
      upsertOperation(await chat.eraseMine());
      toast({ tone: 'ok', text: t('chat.set.erase_mine_started') });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title={t('chat.set.yours_title')}>
      <p class="small muted">{t('chat.set.save_hint')}</p>
      <div class="form-actions">
        {/* Never at a wall panel (A55): a whole conversation's file is not taken from a wall. */}
        {!panel.value && <Button onClick={() => saveZip(chatUrl.exportAll())}>{t('chat.set.save')}</Button>}
        <Button variant="danger" busy={busy} onClick={() => void eraseMine()}>
          {t('chat.set.erase_mine')}
        </Button>
      </div>
    </Card>
  );
}
