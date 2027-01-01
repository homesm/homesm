// "Who reads this" (docs/development/ui.md, "Chat"):
// one sheet over the conversation, at its own
// path. Its members, as people (a group's name only to those who may see
// the group); whether the home is in it and what it hears; the automations
// that listen or write there, by name or how many; whether words may be
// passed on; where the messages are kept, in the words of the page that
// turns chat on. For who runs it: its name, adding and taking out members
// (with "Show earlier messages"), adding the home, and behind one labelled
// step, More, the two settings. For every member: their alerts here, mute,
// Leave (not in Family, nor a direct conversation) and Save this
// conversation. A part of its own, loaded when it is first opened.
import { useEffect, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { Avatar } from '../kit/avatar';
import { confirm, Dialog } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button, Pill, SelectField, SwitchRow, TextField } from '../kit/kit';
import { errorText } from '../state/errors';
import { toast } from '../state/toasts';
import { formatPrefs, list, when } from '../text/format';
import { t } from '../text/t';
import { chat, chatUrl, saveZip, type Contact, type Conversation, type Mine } from './api';
import { Faces } from './Faces';
import { HomeFace } from './Message';
import { KeptWords } from './kept';
import { groupName } from './names';
import { present } from './sync';
import { homeIn, mutedAt, runsIt, tomorrowMorning } from './words';
import './who.css';

const HOUR = 3600_000;

/** How the mute of a conversation reads now. */
function mutedText(muted: Mine['muted'], now: number): string {
  if (!mutedAt(muted, now)) return t('chat.mute.off');
  return muted === true ? t('chat.mute.on') : t('chat.mute.until', { when: when(muted as string) });
}

export function WhoReads({ h, me, close, now = Date.now() }: { h: Conversation; me: string; close: () => void; now?: number }) {
  const [, go] = useLocation();
  const runs = runsIt(h, me);
  const [mine, setMine] = useState<Mine>(h.mine);
  const [more, setMore] = useState(false);
  const [adding, setAdding] = useState(false);
  const [name, setName] = useState(h.name ?? '');
  // Who a request just did not add, with the header's number then: the header's own list shows again once it moves on.
  const [notAdded, setNotAdded] = useState<Conversation>();
  const groups = h.members.filter((m) => m.kind === 'group');
  const home = homeIn(h);
  const residents = h.members.some((m) => m.kind === 'residents');
  // Who was not added or was left out is no member: the header names them; with whom they may not talk is a member.
  const nameOfPerson = (id: string | undefined) => h.people.find((p) => p.id === id)?.name ?? t('chat.someone');

  async function run<T>(f: () => Promise<T>): Promise<T | undefined> {
    try {
      return await f();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
      return undefined;
    }
  }
  const setOwn = async (b: Mine) => {
    const a = await run(() => chat.setMine(h.id, b));
    if (a) setMine(a);
  };
  const change = (b: Parameters<typeof chat.change>[1]) => run(() => chat.change(h.id, b));
  const takeOut = async (member: string, who: string) => {
    if (!(await confirm({ title: t('chat.take_out_title', { name: who }), yes: t('chat.take_out'), danger: true }))) return;
    await run(() => chat.removeMember(h.id, member));
  };
  const leave = async () => {
    if (!(await confirm({ title: t('chat.leave_title'), text: t('chat.leave_text'), yes: t('chat.leave'), danger: true }))) return;
    try {
      await chat.leave(h.id);
      close();
      go('/chat');
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  const added = (c: Conversation | undefined) => {
    if (!c) return;
    setNotAdded(c);
    setAdding(false);
  };

  return (
    <Dialog open onClose={close} title={t('chat.who_reads')} size="md">
      <section class="chat-who" aria-label={t('chat.members')}>
        <h3 class="chat-who-title">{t('chat.members')}</h3>
        <ul class="chat-who-list">
          {home && (
            <li class="chat-who-row">
              <HomeFace />
              <span class="chat-who-name">{t('chat.home')}</span>
              {runs && h.kind !== 'home' && (
                <Button size="sm" variant="ghost" onClick={() => void takeOut('home', t('chat.home'))}>
                  {t('chat.take_out')}
                </Button>
              )}
            </li>
          )}
          {residents && (
            <li class="chat-who-row">
              <Icon name="users" size={18} />
              <span class="chat-who-name">{t('chat.residents')}</span>
            </li>
          )}
          {groups.map((g) => (
            <li class="chat-who-row" key={g.id}>
              <Icon name="users" size={18} />
              <span class="chat-who-name">{groupName(g) ?? t('chat.a_group')}</span>
              {runs && g.id && (
                <Button size="sm" variant="ghost" onClick={() => void takeOut(g.id!, groupName(g) ?? '')}>
                  {t('chat.take_out')}
                </Button>
              )}
            </li>
          ))}
          {present(h).map((p) => (
            <li class="chat-who-row" key={p.id}>
              <Avatar id={p.id} name={p.name} colour={p.colour} picture={p.picture} size="sm" status={false} />
              <span class="chat-who-name">
                {p.id === me ? t('chat.you', { name: p.name }) : p.name}
                {p.through && <span class="chat-quiet"> · {t('chat.through', { group: groupName(groups.find((g) => g.id === p.through)) ?? t('chat.a_group') })}</span>}
              </span>
              {p.admin && <Pill tone="info">{t('chat.runs_it')}</Pill>}
              {runs && p.id !== me && !p.through && h.kind !== 'direct' && (
                <Button size="sm" variant="ghost" onClick={() => void takeOut(p.id, p.name)}>
                  {t('chat.take_out')}
                </Button>
              )}
            </li>
          ))}
        </ul>
        {runs && !!h.left_out?.length && <p class="chat-quiet">{t('chat.left_out', { names: list(h.left_out.map((p) => p.name)) })}</p>}
        {/* Those a request just did not add, with those the header names (who could not be added when a group or the residents grew). */}
        {runs &&
          (notAdded && notAdded.seq >= h.seq ? notAdded : h).not_added?.map((n) => (
            <p class="chat-quiet tone-warn" key={n.person} role="status">
              {n.with ? `${t('chat.not_added', { name: n.name, other: nameOfPerson(n.with) })} ${t('chat.not_added_where')}` : t('chat.not_added_full', { name: n.name })}
            </p>
          ))}
        {runs && h.kind !== 'direct' && (
          <div class="chat-who-add">
            <Button size="sm" icon="plus" onClick={() => setAdding(true)}>
              {t('chat.add_members')}
            </Button>
            {!home && (
              <Button size="sm" icon="home" onClick={() => void run(() => chat.addMembers(h.id, { members: [{ kind: 'home' }] })).then((c) => added(c))}>
                {t('chat.add_home')}
              </Button>
            )}
          </div>
        )}
      </section>

      <section class="chat-who">
        <h3 class="chat-who-title">{t('chat.home')}</h3>
        <p>{home ? (h.home_hears === 'everything' ? t('chat.hears.everything') : t('chat.hears.mentions')) : t('chat.hears.not_member')}</p>
        <h3 class="chat-who-title">{t('chat.automations')}</h3>
        <p>
          {h.automations?.documents?.length
            ? list(h.automations.documents.map((d) => d.name))
            : t('chat.automations_count', { count: h.automations?.count ?? 0 })}
        </p>
        <p>{h.pass_on ? t('chat.pass_on.yes') : t('chat.pass_on.no')}</p>
        <h3 class="chat-who-title">{t('chat.kept.title')}</h3>
        <KeptWords />
      </section>

      {runs && h.kind !== 'direct' && (
        <section class="chat-who">
          <form
            class="chat-who-name-form"
            onSubmit={(e) => {
              e.preventDefault();
              void change({ name: name.trim() || null });
            }}
          >
            <TextField label={t('chat.name')} value={name} maxLength={40} onValue={setName} hint={h.kind === 'home' ? t('chat.name_family_hint') : t('chat.name_hint')} />
            <Button type="submit" size="sm">
              {t('chat.save')}
            </Button>
          </form>
          <Button variant="ghost" icon={more ? 'up' : 'down'} aria-expanded={more} onClick={() => setMore(!more)}>
            {t('chat.more')}
          </Button>
          {more && (
            <div class="chat-who-more">
              {home && (
                <SelectField
                  label={t('chat.hears.label')}
                  value={h.home_hears ?? 'mentions'}
                  onValue={(v) => void change({ home_hears: v as 'mentions' | 'everything' })}
                  options={[
                    { value: 'mentions', label: t('chat.hears.mentions') },
                    { value: 'everything', label: t('chat.hears.everything') },
                  ]}
                />
              )}
              <SwitchRow label={t('chat.pass_on.label')} hint={t('chat.pass_on.hint')} checked={!!h.pass_on} onChange={(v) => void change({ pass_on: v })} />
            </div>
          )}
        </section>
      )}

      <section class="chat-who">
        <h3 class="chat-who-title">{t('chat.yours')}</h3>
        <SelectField
          label={t('chat.alerts.label')}
          value={mine.alerts ?? 'all'}
          onValue={(v) => void setOwn({ alerts: v as 'all' | 'mentions' | 'none' })}
          options={[
            { value: 'all', label: t('chat.alerts.all') },
            { value: 'mentions', label: t('chat.alerts.mentions') },
            { value: 'none', label: t('chat.alerts.none') },
          ]}
        />
        <p class="chat-quiet" role="status">
          {mutedText(mine.muted, now)}
        </p>
        <div class="chat-who-add">
          {mutedAt(mine.muted, now) ? (
            <Button size="sm" onClick={() => void setOwn({ muted: false })}>
              {t('chat.mute.end')}
            </Button>
          ) : (
            <>
              <Button size="sm" onClick={() => void setOwn({ muted: new Date(now + HOUR).toISOString() })}>
                {t('chat.mute.hour')}
              </Button>
              <Button size="sm" onClick={() => void setOwn({ muted: new Date(tomorrowMorning(now, formatPrefs.value.timeZone)).toISOString() })}>
                {t('chat.mute.morning')}
              </Button>
              <Button size="sm" onClick={() => void setOwn({ muted: true })}>
                {t('chat.mute.always')}
              </Button>
            </>
          )}
        </div>
        <div class="chat-who-add">
          <Button size="sm" icon="archive" onClick={() => saveZip(chatUrl.export(h.id))}>
            {t('chat.save_conversation')}
          </Button>
          {h.kind === 'group' && (
            <Button size="sm" variant="danger" onClick={() => void leave()}>
              {t('chat.leave')}
            </Button>
          )}
        </div>
      </section>
      {adding && <AddMembers h={h} close={() => setAdding(false)} done={added} />}
    </Dialog>
  );
}

/** Adding people and groups, for who runs it, with "Show earlier messages". */
function AddMembers({ h, close, done }: { h: Conversation; close: () => void; done: (c: Conversation | undefined) => void }) {
  const [contacts, setContacts] = useState<Contact[] | undefined>();
  const [picked, setPicked] = useState<string[]>([]);
  const [earlier, setEarlier] = useState(false);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    chat.people().then(setContacts, (e) => {
      toast({ tone: 'warn', text: errorText(e) });
      close();
    });
  }, []);
  const there = new Set([...h.people.map((p) => p.id), ...h.members.map((m) => m.id).filter(Boolean)]);
  const offered = (contacts ?? []).filter((c) => !there.has(c.id));
  const add = async () => {
    setBusy(true);
    try {
      const them = offered.filter((c) => picked.includes(c.id));
      done(await chat.addMembers(h.id, { members: them.map((c) => ({ kind: c.kind, id: c.id })), earlier }));
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={close}
      title={t('chat.add_members')}
      size="sm"
      footer={
        <>
          <Button onClick={close}>{t('common.cancel')}</Button>
          <Button variant="primary" busy={busy} disabled={!picked.length} onClick={() => void add()}>
            {t('chat.add')}
          </Button>
        </>
      }
    >
      <Faces contacts={offered} picked={picked} setPicked={setPicked} loading={!contacts} />
      <SwitchRow label={t('chat.earlier')} hint={t('chat.earlier_hint')} checked={earlier} onChange={setEarlier} />
    </Dialog>
  );
}
