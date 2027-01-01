// A person's page (/people/{id}), for the person and administrators: their
// presence and what decided it, with the buttons that set it; how HomeSM
// knows they are home (each phone or tag with its live state, how long
// leaving takes, choosing them); whether they live here or visit; who sees
// it and whether it is followed at all; the history of the last days, as a
// band per day and as a list, which can be deleted; and how they sign in,
// their groups as a tree, with those they are in through one of theirs
// (putting them in and taking them out, for administrators), what they may
// do and which group or personal right gives each, what is given to them
// personally besides and where their notifications go; the way to their
// calendar on other devices (CalendarApps.tsx); and what they are in the Kids
// view: what the children call an adult, a child's four wishes (KidsCard.tsx).
// A chunk of its own.
import { Fragment } from 'preact';
import { useEffect, useState } from 'preact/hooks';
import { Link, useLocation } from 'wouter-preact';
import { api, request } from '../api/client';
import type { Device, Group, Person, PresenceEntry, PresenceSettings, Rights } from '../api/types';
import { Avatar } from '../kit/avatar';
import { confirm, Dialog } from '../kit/dialog';
import { Icon, type IconName } from '../kit/icons';
import { Button, Card, Empty, IconButton, LinkButton, PageHead, Pill, Row, Segmented, SelectField, SwitchRow, cx } from '../kit/kit';
import { deviceById, placeName } from '../home/model';
import { BotCommandsCard, ChannelsCard } from '../pages/channels';
import { RightsEditor } from '../pages/settings/Rights';
import { accessNotes, RIGHTS } from '../pages/access';
import { connectsOf } from '../pages/add/connect';
import { devices, modules, useTopics } from '../state/live';
import { errorText } from '../state/errors';
import { household, inHousehold, loadHousehold, maySet, usePresence } from '../state/presence';
import { building, isAdmin, loadPeople, people, session, system } from '../state/system';
import { chatOf, levelName, withWords } from './chat-rights';
import { moreOptions } from '../state/menu';
import type { ChatSettings, ScreenLayers } from '../api/types';
import { panels as panelApi } from '../api/panels';
import { toast } from '../state/toasts';
import { compare, dayName, isoSeconds, isoText, list, midnight, time, when } from '../text/format';
import { deviceName, partName } from '../text/names';
import { t } from '../text/t';
import { GiveSignInDialog, hoursOk, NameDialog, PasswordDialog } from './dialogs';
import { groupById, groupName, groupNames, groupsOfPerson, groups, loadGroups, roleOfGroups, throughOf, useGroups } from './groups';
import { GroupChecks } from './GroupTree';
import { OwnButtons } from './WhoSheet';
import { byText, holdMinutes, leavingText, roleText, sourceName, sourceState, stateText } from './words';
import { KidsNameCard, WishesCard } from './KidsCard';
import { MapCard } from './MapCard';
import { loadZones } from './whereabouts';
import '../styles/pages.css';
import '../styles/people.css';
import { lazyPart } from '../kit/lazy';

const PictureEditor = lazyPart(() => import('./PictureEditor').then((m) => m.PictureEditor));
/** One's own switches for the weekly line and the monthly letter, beside one's channels. */
const DigestSwitches = lazyPart(() => import('../pages/energy/Digest').then((m) => m.DigestSwitchesCard));

const MAX_SOURCES = 8;
const DELAYS = ['PT0S', 'PT1M', 'PT2M', 'PT5M', 'PT10M', 'PT15M', 'PT20M', 'PT30M'];
const DAYS_SHOWN = 7;

type Save = (next: PresenceSettings) => Promise<void>;

function PresenceCard({ p, s }: { p: Person; s: PresenceSettings | null }) {
  const pr = inHousehold(p.id)?.presence ?? p.presence;
  if (s && !s.tracking) return null;
  const by = byText(pr?.by, p.id, pr?.state !== 'away');
  return (
    <Card title={t('presence.presence')}>
      <p class={cx('person-state', pr?.state === 'home' && 'is-home')}>
        <strong>{stateText(pr)}</strong>
        {by && ` · ${by}`}
      </p>
      {pr?.stale && <p class="small muted">{t('presence.stale')}</p>}
      {pr?.leaving && <p class="small">{t('presence.leaving_now', { name: p.name, time: time(pr.leaving) })}</p>}
      {maySet(p.id) && <OwnButtons id={p.id} />}
    </Card>
  );
}

/** What can tell whether someone is home: a phone or a tag near, or a tracker or a car in the home's circle. */
const SOURCE_CAPS = ['presence', 'location', 'vehicle'];

/** Device parts that can tell whether this person is home, and are no one else's: phones first, then tags, then the rest, by name. */
function presenceParts(person: string): { d: Device; part: string; label: string }[] {
  const rank = (d: Device) => (d.kind === 'phone' ? 0 : d.kind === 'tag' ? 1 : 2);
  return (devices.value ?? [])
    .filter((d) => !d.person || d.person === person)
    .flatMap((d) => d.parts.filter((x) => x.capabilities.some((c) => SOURCE_CAPS.includes(c.capability))).map((x) => ({ d, part: x.id, label: partName(d, x) })))
    .sort((a, b) => rank(a.d) - rank(b.d) || compare(a.label, b.label));
}

function SourcesCard({ p, s, save, role }: { p: Person; s: PresenceSettings; save: Save; role?: string }) {
  const [adding, setAdding] = useState('');
  useTopics('modules', ...s.sources.map((x) => `values:${x.device}`));
  if (!s.tracking) return null;
  const own = session.value?.person.id === p.id;
  const chosen = new Set(s.sources.map((x) => `${x.device}/${x.part}`));
  const free = presenceParts(p.id).filter((x) => !chosen.has(`${x.d.id}/${x.part}`));
  // The ways to add one, while a module that finds them is installed: "Add a device" turns it on.
  const phones = (modules.value ?? []).some((m) => m.id === 'phones');
  const bluetooth = (modules.value ?? []).some((m) => connectsOf(m).includes('bluetooth'));
  const add = async () => {
    const [device, part] = adding.split('/');
    if (!device || !part) return;
    await save({ ...s, sources: [...s.sources, { device, part }] });
    setAdding('');
  };
  const icon = (device: string): IconName => {
    const k = deviceById.value.get(device)?.kind;
    return k === 'phone' ? 'phone' : k === 'car' ? 'car' : 'pin';
  };
  return (
    <Card title={own ? t('presence.how_knows_you') : t('presence.how_knows', { name: p.name })}>
      {s.sources.length || s.own_location ? (
        <div class="list">
          {s.own_location && (
            <div class="row source-row">
              <span class="row-icon">
                <Icon name="phone" size={18} />
              </span>
              <span class="row-text">
                <span class="row-title">{own ? t('presence.source_own') : t('presence.source_own_person', { name: p.name })}</span>
                <span class="row-sub">{t('presence.source_own_hint')}</span>
              </span>
            </div>
          )}
          {s.sources.map((x) => {
            const st = sourceState(x);
            const hold = holdMinutes(x);
            return (
              <div class="row source-row" key={`${x.device}/${x.part}`}>
                <span class={cx('row-icon', st.here && 'is-here')}>
                  <Icon name={icon(x.device)} size={18} />
                </span>
                <span class="row-text">
                  <span class="row-title">{sourceName(x)}</span>
                  <span class="row-sub">{[st.text, hold ? t('presence.source_hold', { count: hold }) : null].filter(Boolean).join(' · ')}</span>
                </span>
                <span class="row-end">
                  <IconButton size="sm" icon="x" label={t('presence.source_remove', { source: sourceName(x) })} onClick={() => void save({ ...s, sources: s.sources.filter((y) => y !== x) })} />
                </span>
              </div>
            );
          })}
        </div>
      ) : (
        <>
          <p class="muted">{p.sign_in === false ? t('presence.only_when_marked', { name: p.name }) : own ? t('presence.only_when_you_say') : t('presence.only_when_says', { name: p.name })}</p>
          {role === 'resident' && <p class="small muted">{own ? t('presence.no_source_rules_you') : t('presence.no_source_rules', { name: p.name })}</p>}
        </>
      )}
      {s.sources.length > 0 && <p class="small">{leavingText(p.name, own, s.sources, s.leave_delay)}</p>}
      {s.sources.length < MAX_SOURCES && (
        <div class="stack-sm">
          {free.length > 0 && (
            <div class="source-add">
              <SelectField label={t('presence.source_add')} value={adding} onValue={setAdding} placeholder={t('presence.source_choose')} options={free.map((x) => ({ value: `${x.d.id}/${x.part}`, label: x.label }))} />
              <Button icon="plus" disabled={!adding} onClick={() => void add()}>
                {t('common.add')}
              </Button>
            </div>
          )}
          <div class="cluster">
            {phones && (
              <LinkButton href="/add/lan" icon="phone" size="sm">
                {t('presence.add_phone')}
              </LinkButton>
            )}
            {bluetooth && (
              <LinkButton href="/add/bluetooth" icon="pin" size="sm">
                {t('presence.add_tag')}
              </LinkButton>
            )}
          </div>
          {!free.length && !phones && !bluetooth && <p class="small muted">{t('presence.no_parts')}</p>}
        </div>
      )}
      <details>
        <summary>{t('common.more')}</summary>
        <SelectField
          label={t('presence.leave_delay')}
          hint={t('presence.leave_delay_hint')}
          value={s.leave_delay}
          onValue={(v) => void save({ ...s, leave_delay: v })}
          options={(DELAYS.includes(s.leave_delay) ? DELAYS : [...DELAYS, s.leave_delay].sort((a, b) => isoSeconds(a) - isoSeconds(b))).map((d) => ({ value: d, label: isoSeconds(d) ? isoText(d, 'long') : t('presence.at_once') }))}
        />
      </details>
    </Card>
  );
}

function RoleCard({ s, save, inGroups }: { s: PresenceSettings; save: Save; inGroups: Group[] }) {
  if (inGroups.length) {
    // Their groups and the groups around them: living here when any says so.
    const via = throughOf(inGroups);
    const all = [...inGroups, ...(groups.value ?? []).filter((g) => via.has(g.id))];
    return (
      <Card title={t('presence.counts_as')}>
        <p>
          <strong>{roleOfGroups(all) === 'resident' ? t('presence.lives_here') : t('presence.visits')}</strong>
        </p>
        <p class="small muted">{t('groups.role_from', { group: groupNames(all) })}</p>
      </Card>
    );
  }
  return (
    <Card title={t('presence.counts_as')}>
      <Segmented
        label={t('presence.counts_as')}
        value={s.role}
        onChange={(role) => void save({ ...s, role })}
        options={[
          { value: 'resident', label: t('presence.lives_here') },
          { value: 'visitor', label: t('presence.visits') },
        ]}
      />
      <p class="small muted">{s.role === 'resident' ? t('presence.resident_hint') : t('presence.visitor_hint')}</p>
    </Card>
  );
}

function PrivacyCard({ p, s, save }: { p: Person; s: PresenceSettings; save: Save }) {
  const own = session.value?.person.id === p.id;
  const admins = (people.value ?? []).filter((x) => (x.effective ?? x.rights)?.home === 'administer').map((x) => x.name);
  const lockedOff = !s.tracking && s.tracking_off_by === 'person' && !own;
  const whoSees = s.share === 'household' ? t(own ? 'presence.seen_by_household_you' : 'presence.seen_by_household', { admins: list(admins), name: p.name }) : t(own ? 'presence.seen_by_admins_you' : 'presence.seen_by_admins', { admins: list(admins), name: p.name });
  return (
    <Card title={t('presence.privacy')}>
      {s.tracking && (
        <SelectField
          label={own ? t('presence.share_you') : t('presence.share', { name: p.name })}
          value={s.share}
          onValue={(v) => void save({ ...s, share: v as PresenceSettings['share'] })}
          options={[
            { value: 'household', label: t('presence.share_household') },
            { value: 'administrators', label: t('presence.share_admins') },
          ]}
          hint={whoSees}
        />
      )}
      <SwitchRow
        label={own ? t('presence.track_you') : t('presence.track', { name: p.name })}
        hint={lockedOff ? t('presence.track_off_by_person', { name: p.name }) : s.tracking ? t('presence.track_on_hint') : own ? t('presence.track_off_hint_you') : t('presence.track_off_hint', { name: p.name })}
        checked={s.tracking}
        disabled={lockedOff}
        onChange={async (on) => {
          if (!on && !(await confirm({ title: own ? t('presence.track_off_title_you') : t('presence.track_off_title', { name: p.name }), text: own ? t('presence.track_off_text_you') : t('presence.track_off_text'), yes: t('presence.track_off') }))) return;
          await save({ ...s, tracking: on });
        }}
      />
    </Card>
  );
}

type Band = { state: 'home' | 'away' | 'asleep' | 'unknown'; from: number; to: number };

/** The person's states over the last days, from their changes (newest first) and their state now since `since`: not known before the first change history holds. */
function bands(changes: PresenceEntry[], now: number, start: number, current: Band['state'], since: string | undefined): Band[] {
  const after = (c: PresenceEntry['change']): Band['state'] => (c === 'arrived' || c === 'awake' ? 'home' : c === 'asleep' ? 'asleep' : 'away');
  const out: Band[] = [];
  let state: Band['state'] = 'unknown';
  let from = start;
  for (const c of [...changes].reverse()) {
    const at = Date.parse(c.at);
    if (at > from) out.push({ state, from, to: at });
    state = after(c.change);
    from = Math.max(start, at);
  }
  if (!changes.length) {
    const began = since ? Math.max(start, Date.parse(since)) : now;
    if (began > start) out.push({ state: 'unknown', from: start, to: began });
    return [...out, { state: current, from: began, to: now }];
  }
  out.push({ state, from, to: now });
  return out;
}

const CHANGE_ICON: Record<PresenceEntry['change'], IconName> = { arrived: 'home', left: 'logout', asleep: 'moon', awake: 'sun' };

function HistoryCard({ p }: { p: Person }) {
  const [changes, setChanges] = useState<PresenceEntry[] | null>(null);
  const [more, setMore] = useState(false);
  const pr = inHousehold(p.id)?.presence ?? p.presence;
  const load = () =>
    api.presenceHistory(p.id, { limit: 500 }).then(
      (r) => {
        setChanges(r.changes);
        setMore(!!r.more);
      },
      () => setChanges([]),
    );
  useEffect(() => void load(), [p.id, pr?.since, pr?.asleep_since]);
  const remove = async () => {
    if (!(await confirm({ title: t('presence.history_delete_title', { name: p.name }), text: t('presence.history_delete_text'), yes: t('common.delete'), danger: true }))) return;
    try {
      await api.deletePresenceHistory(p.id);
      toast({ tone: 'ok', text: t('presence.history_deleted') });
      void load();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  const now = Date.now();
  const days: number[] = [];
  for (let d = midnight(now), i = 0; i < DAYS_SHOWN; i++, d = midnight(d - 1)) days.push(d);
  const current: Band['state'] = !pr || pr.state === 'unknown' ? 'unknown' : pr.state === 'home' ? (pr.asleep ? 'asleep' : 'home') : 'away';
  const all = changes ? bands(changes, now, days[days.length - 1]!, current, pr?.since) : [];
  return (
    <Card
      title={t('presence.history')}
      actions={
        changes && changes.length > 0 && (
          <Button size="sm" variant="quiet" icon="trash" onClick={() => void remove()}>
            {t('presence.history_delete')}
          </Button>
        )
      }
    >
      {!changes ? null : !changes.length ? (
        <p class="muted">{t('presence.history_none')}</p>
      ) : (
        <>
          <div class="days" aria-label={t('presence.history_days')}>
            {days.map((start, i) => {
              const next = i === 0 ? midnight(start + 36 * 3600_000) : (days[i - 1] ?? now);
              const end = Math.min(next, now);
              const span = Math.max(1, next - start);
              const parts = all.filter((b) => b.to > start && b.from < end).map((b) => ({ ...b, from: Math.max(b.from, start), to: Math.min(b.to, end) }));
              return (
                <div class="day" key={start}>
                  <span class="muted">{i === 0 ? t('presence.today') : dayName(start, 'short')}</span>
                  <span class="day-band" role="img" aria-label={parts.map((b) => `${t(`presence.band_${b.state}`)} ${time(b.from)}–${time(b.to)}`).join(', ')}>
                    {parts.map((b) => (
                      <span key={b.from} class={`band-${b.state}`} style={{ inlineSize: `${((b.to - b.from) / span) * 100}%` }} />
                    ))}
                  </span>
                </div>
              );
            })}
          </div>
          <p class="band-key">
            <span class="k-home">{t('presence.band_home')}</span>
            <span class="k-away">{t('presence.band_away')}</span>
            <span class="k-asleep">{t('presence.band_asleep')}</span>
            <span class="k-unknown">{t('presence.band_unknown')}</span>
          </p>
          <div class="list">
            {changes.slice(0, 50).map((c) => (
              <Row key={c.at + c.change} icon={CHANGE_ICON[c.change]} title={t(`presence.change_${c.change}`)} sub={[when(c.at), byText(c.by, p.id, c.change !== 'left')].filter(Boolean).join(' · ')} />
            ))}
          </div>
          {(more || changes.length > 50) && <p class="small muted">{t('presence.history_more')}</p>}
        </>
      )}
      <p class="small muted">{t('presence.history_kept')}</p>
    </Card>
  );
}

/** For an administrator: a person's second step, which they turn off when the person lost their phone. */
function SecondStepOff({ person }: { person: Person }) {
  const [busy, setBusy] = useState(false);
  const off = async () => {
    if (!(await confirm({ title: t('twostep.admin_off_title', { name: person.name }), text: t('twostep.admin_off_text'), yes: t('twostep.turn_off'), danger: true }))) return;
    setBusy(true);
    try {
      await api.secondStepOff(person.id);
      await loadPeople(true);
      toast({ tone: 'ok', text: t('twostep.admin_turned_off', { name: person.name }) });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Row
      icon="lock"
      title={t('twostep.person_on')}
      sub={t('twostep.person_on_hint')}
      end={
        <Button size="sm" busy={busy} onClick={off}>
          {t('twostep.turn_off')}
        </Button>
      }
    />
  );
}

function SignInCard({ p }: { p: Person }) {
  const own = session.value?.person.id === p.id;
  const [dialog, setDialog] = useState<'password' | 'give' | null>(null);
  // How someone else signs in is an administrator's matter.
  if (!own && !isAdmin.value) return null;
  if (p.sign_in === false)
    return isAdmin.value ? (
      <Card title={t('people.signing_in')}>
        <p class="muted">{t('people.no_sign_in', { name: p.name })}</p>
        <div>
          <Button icon="key" onClick={() => setDialog('give')}>
            {t('people.give_sign_in', { name: p.name })}
          </Button>
        </div>
        {dialog === 'give' && <GiveSignInDialog person={p} onClose={() => setDialog(null)} />}
      </Card>
    ) : null;
  return (
    <Card title={t('people.signing_in')}>
      <div class="list">
        <Row icon="user" title={t('people.user')} sub={p.user} />
        <Row
          icon="key"
          title={t('people.password')}
          end={
            <Button size="sm" onClick={() => setDialog('password')}>
              {t('people.change_password')}
            </Button>
          }
        />
        {own ? (
          <>
            <Row icon="lock" title={t('twostep.pill')} sub={t(p.second_step_set ? 'twostep.on' : 'twostep.off')} href="/settings/signin" />
            <Row icon="monitor" title={t('settings.devices')} href="/settings/devices" />
          </>
        ) : (
          p.second_step_set && <SecondStepOff person={p} />
        )}
      </div>
      {dialog === 'password' && <PasswordDialog person={p} own={own} onClose={() => setDialog(null)} />}
    </Card>
  );
}

/** The groups a person is in: for administrators, a tree of the home's
 * groups with a box for each, those around one of theirs ticked through it;
 * for the person, which they are in. */
function GroupCard({ p, inGroups }: { p: Person; inGroups: Group[] }) {
  const own = session.value?.person.id === p.id;
  const [busy, setBusy] = useState(false);
  const via = throughOf(inGroups);
  const names = groupNames(inGroups);
  const line = inGroups.length
    ? own
      ? t('groups.in_group_you', { group: names })
      : t('groups.in_group', { name: p.name, group: names })
    : own
      ? t('groups.no_group_you')
      : t('groups.no_group', { name: p.name });
  const also = via.size ? t('groups.also_through', { groups: groupNames((groups.value ?? []).filter((g) => via.has(g.id))) }) : null;
  if (!isAdmin.value)
    return inGroups.length ? (
      <Card title={t('groups.groups')}>
        <p>
          {line} {also}
        </p>
      </Card>
    ) : null;
  const toggle = async (g: Group, on: boolean) => {
    const next = (groups.peek() ?? []).filter((x) => (x.id === g.id ? on : inGroups.some((y) => y.id === x.id))).map((x) => x.id);
    setBusy(true);
    try {
      await api.patchPerson(p.id, { groups: next });
      await Promise.all([loadGroups(true), loadPeople(true)]);
      toast({ tone: 'ok', text: on ? t('groups.moved', { name: p.name, group: groupName(g) }) : t('groups.out_of', { name: p.name, group: groupName(g) }) });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title={t('groups.groups')}>
      <p>
        {line} {also}
      </p>
      <p class="small muted">{t('groups.tree_hint')}</p>
      <GroupChecks mine={inGroups.map((g) => g.id)} via={via} set={(g, on) => void toggle(g, on)} busy={busy} />
    </Card>
  );
}

/**
 * The group whose home screen they follow, for an administrator: the one
 * chosen for them, else the first of their groups, in the home's order,
 * that has a screen of its own; or none, the home's alone. Shown once a
 * group has a screen, or with more options.
 */
function ScreenFollowCard({ p, inGroups }: { p: Person; inGroups: Group[] }) {
  const [f, setF] = useState<ScreenLayers | null>(null);
  useEffect(() => {
    void api.personScreen(p.id).then(setF, () => setF(null));
  }, [p.id, inGroups.map((g) => g.id).join()]);
  if (!f || (!f.group && !f.group_choice && !moreOptions.value)) return null;
  const via = throughOf(inGroups);
  const theirs = (groups.value ?? []).filter((g) => via.has(g.id) || inGroups.some((x) => x.id === g.id));
  const now = groupById(f.group);
  const choose = async (v: string) => {
    try {
      const r = await panelApi.follow(p.id, v || null);
      setF({ ...f, group: r.group, group_choice: r.group_choice });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  return (
    <Card title={t('follow.title')}>
      <p>{now ? t('follow.follows', { name: p.name, group: groupName(now) }) : t('follow.none', { name: p.name })}</p>
      <SelectField
        label={t('follow.choose')}
        value={f.group_choice ?? ''}
        onValue={(v) => void choose(v)}
        options={[{ value: '', label: t('follow.first') }, ...theirs.map((g) => ({ value: g.id, label: groupName(g) })), { value: 'home', label: t('follow.home') }]}
        hint={t('follow.hint')}
      />
    </Card>
  );
}

/** Where a right comes from: a group of theirs (with the group of theirs that brings them into it), or given personally. */
type Source = { group?: Group; via?: Group };

/** What the person may do and which of their groups, or what is given to them personally, gives each: the whole home, each room, each device, the locks. */
export function WhyCard({ p, inGroups }: { p: Person; inGroups: Group[] }) {
  useTopics('places');
  const own = session.value?.person.id === p.id;
  const via = throughOf(inGroups);
  const all = (groups.value ?? []).filter((g) => inGroups.some((x) => x.id === g.id) || via.has(g.id));
  const sources: { s: Source; r: Rights }[] = [...all.map((g) => ({ s: { group: g, via: via.get(g.id) }, r: g.rights })), ...(p.rights ? [{ s: {}, r: p.rights }] : [])];
  const rank = (r: string | undefined) => RIGHTS.indexOf((r ?? 'none') as (typeof RIGHTS)[number]);
  // For each thing, the widest right and everyone who gives it.
  const widest = (pick: (r: Rights) => string | undefined) => {
    let best = 0;
    let from: Source[] = [];
    for (const { s, r } of sources) {
      const v = rank(pick(r));
      if (v > best) [best, from] = [v, [s]];
      else if (v === best && v > 0) from.push(s);
    }
    return { right: RIGHTS[best] ?? 'none', from };
  };
  const rows: { key: string; icon: IconName; title: string; from: Source[]; sub?: string }[] = [];
  const home = widest((r) => r.home);
  if (home.from.length) rows.push({ key: 'home', icon: 'home', title: t('groups.why_home', { right: t(`right.${home.right}`) }), from: home.from });
  // What is not known here is another home's, in an installation of several: it has no name here.
  const elsewhere: Source[] = [];
  const known = (here: unknown, from: Source[]) => {
    if (here || (session.value?.homes ?? 1) < 2) return true;
    for (const s of from) if (!elsewhere.includes(s)) elsewhere.push(s);
    return false;
  };
  const places = new Set(sources.flatMap(({ r }) => Object.keys(r.places ?? {})));
  for (const id of places) {
    const w = widest((r) => r.places?.[id]);
    if (!known(placeName(id), w.from)) continue;
    if (w.from.length && rank(w.right) > rank(home.right)) rows.push({ key: `p:${id}`, icon: 'room', title: t('groups.why_place', { place: placeName(id) || id, right: t(`right.${w.right}`) }), from: w.from });
  }
  const devs = new Set(sources.flatMap(({ r }) => Object.keys(r.devices ?? {})));
  for (const id of devs) {
    const w = widest((r) => r.devices?.[id]);
    const d = deviceById.value.get(id);
    if (!known(d, w.from)) continue;
    if (w.from.length && rank(w.right) > rank(home.right)) rows.push({ key: `d:${id}`, icon: 'chip', title: t('groups.why_device', { device: d ? deviceName(d) : t('people.device_gone'), right: t(`right.${w.right}`) }), from: w.from });
  }
  if (elsewhere.length) rows.push({ key: 'elsewhere', icon: 'home', title: t('groups.why_elsewhere'), from: elsewhere });
  const locks = sources.filter(({ r }) => r.protected_kinds).map(({ s }) => s);
  if (locks.length && rows.length) rows.push({ key: 'locks', icon: 'lock', title: t('groups.why_protected'), from: locks });
  // Chat, while it is on: the widest level counts; where nobody set one the level is left out, and chat's own check gives full to who lives here, else invited.
  const chat = system.value?.chat ? (p.effective?.chat ?? {}) : undefined;
  if (chat) {
    const lv = chat.level ?? ((roleOfGroups(all) ?? p.role) === 'resident' ? 'full' : 'invited');
    const from = chat.level ? sources.filter(({ s, r }) => (s.group ? chatOf(r, s.group.preset ?? undefined) : r.chat)?.level === lv).map(({ s }) => s) : [];
    rows.push({ key: 'chat', icon: 'chat', title: t('groups.why_chat', { level: levelName(lv) }), from, ...(from.length ? {} : { sub: t('rights.chat.fallback') }) });
  }
  const limits = accessNotes(p);
  const who = (s: Source, i: number) => (
    <Fragment key={i}>
      {i > 0 && ', '}
      {s.group ? isAdmin.value ? <Link href={`/people/groups/${s.group.id}`}>{groupName(s.group)}</Link> : groupName(s.group) : t('groups.why_own')}
      {s.via && <span class="muted"> ({t('groups.through', { group: groupName(s.via) })})</span>}
    </Fragment>
  );
  return (
    <Card title={own ? t('groups.why_you') : t('groups.why_title', { name: p.name })}>
      {rows.length ? (
        <div class="list">
          {rows.map((x) => (
            <div key={x.key} class="row gtree-why">
              <span class="row-icon">
                <Icon name={x.icon} size={16} />
              </span>
              <span class="row-text">
                <span class="row-title">{x.title}</span>
                <span class="row-sub">
                  {x.from.length ? (
                    <>
                      {t('groups.why_from')} {x.from.map(who)}
                    </>
                  ) : (
                    x.sub
                  )}
                </span>
              </span>
            </div>
          ))}
        </div>
      ) : (
        <p class="muted">{t('groups.why_nothing')}</p>
      )}
      {limits.length > 0 && <p class="small">{t('groups.why_limits', { limits: limits.join(' · ') })}</p>}
      {chat?.with && chat.level !== 'none' && <p class="small">{withWords(chat.with, own ? t('rights.chat.you') : p.name)}</p>}
    </Card>
  );
}

/**
 * Removing a person while chat is on, or while it is off in a home that keeps
 * a chat file (`ChatSettings.kept`): whether their messages of chat stay
 * under their name, marked as no longer here, or go, as their own erasing
 * does; a removal leaves them no time to save theirs.
 */
export function RemoveDialog({ name, onClose, onRemove }: { name: string; onClose: () => void; onRemove: (m: 'stay' | 'go') => void }) {
  const [m, setM] = useState<'stay' | 'go'>('stay');
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('people.remove_title', { name })}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button
            variant="danger"
            onClick={() => {
              onClose();
              onRemove(m);
            }}
          >
            {t('common.remove')}
          </Button>
        </>
      }
    >
      <p>{t('people.remove_text')}</p>
      <Segmented
        label={t('people.remove_chat')}
        value={m}
        onChange={setM}
        options={[
          { value: 'stay', label: t('people.remove_chat_stay') },
          { value: 'go', label: t('people.remove_chat_go') },
        ]}
      />
      <p class="small muted">{m === 'stay' ? t('people.remove_chat_stay_hint') : t('people.remove_chat_go_hint')}</p>
      <p class="small attention">{t('people.remove_chat_no_time', { name })}</p>
    </Dialog>
  );
}

function RightsCard({ p, inGroups }: { p: Person; inGroups: Group[] }) {
  const [rights, setRights] = useState<Rights>(p.rights ?? { home: 'none' });
  const [busy, setBusy] = useState(false);
  useEffect(() => setRights(p.rights ?? { home: 'none' }), [p.id]);
  const changed = JSON.stringify(rights) !== JSON.stringify(p.rights);
  const save = async () => {
    setBusy(true);
    try {
      await api.patchPerson(p.id, { rights });
      await loadPeople(true);
      toast({ tone: 'ok', text: t('common.saved') });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title={inGroups.length ? t('groups.own_title', { name: p.name }) : undefined}>
      {inGroups.length > 0 && <p class="small muted">{t('groups.own_hint', { group: groupNames(inGroups) })}</p>}
      <RightsEditor rights={rights} onChange={setRights} name={p.name} />
      <div class="form-actions">
        <Button variant="primary" busy={busy} disabled={!changed || !hoursOk(rights)} onClick={() => void save()}>
          {t('common.save')}
        </Button>
      </div>
    </Card>
  );
}

/** A page of its own for each person: moving to another's leaves nothing of the one before to be shown, saved as theirs or answered late. */
export const PersonPage = ({ params }: { params: { id: string } }) => <OnePerson id={params.id} key={params.id} />;

function OnePerson({ id }: { id: string }) {
  const [, go] = useLocation();
  usePresence();
  useTopics('devices');
  useGroups();
  const [picturing, setPicturing] = useState(false);
  const [person, setPerson] = useState<Person | null>(null);
  const [missing, setMissing] = useState(false);
  const [removing, setRemoving] = useState(false);
  const [settings, setSettings] = useState<PresenceSettings | null>(null);
  const [naming, setNaming] = useState(false);
  const fromList = (people.value ?? []).find((x) => x.id === id);
  useEffect(() => {
    setMissing(false);
    void loadHousehold();
    void loadPeople(true);
    void loadZones();
    void loadGroups(true);
    api.person(id).then(setPerson, () => setMissing(true));
    // Another's are an administrator's to see.
    if (isAdmin.value || session.value?.person.id === id) api.presenceSettings(id).then(setSettings, () => setSettings(null));
  }, [id]);
  const p = fromList && person ? { ...person, ...fromList } : (fromList ?? person);
  void household.value;
  if (missing && !fromList)
    return (
      <div class="page">
        <PageHead title={t('people.title')} back="/people" />
        <Card>
          <Empty icon="user" title={t('page.not_found')} action={<LinkButton href="/people">{t('people.title')}</LinkButton>} />
        </Card>
      </div>
    );
  if (!p) return <div class="page" aria-busy="true" />;
  const own = session.value?.person.id === p.id;
  const admin = isAdmin.value;
  const save: Save = async (next) => {
    const before = settings;
    setSettings(next);
    try {
      setSettings(await api.putPresenceSettings(p.id, next));
      void loadPeople(true);
    } catch (e) {
      setSettings(before);
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  // With chat on, or off in a home that keeps a chat file, removing asks whether their messages stay or go (RemoveDialog).
  // In a household of more than one home it always asks: the choice holds in every home, and this page reads only its own (A74).
  const askRemove = async () => {
    if (system.value?.chat || (!building.value && (session.value?.homes ?? 1) > 1)) return setRemoving(true);
    // A reading that fails asks too: what stays is the default, and nothing is lost by asking.
    const kept = await request<ChatSettings>('GET', '/chat').then((c) => !!c.kept, () => true);
    if (kept) setRemoving(true);
    else void remove();
  };
  const remove = async (chatMessages?: 'stay' | 'go') => {
    if (!chatMessages && !(await confirm({ title: t('people.remove_title', { name: p.name }), text: t('people.remove_text'), yes: t('common.remove'), danger: true }))) return;
    try {
      await (chatMessages === 'go' ? request<void>('DELETE', `/people/${encodeURIComponent(p.id)}?chat_messages=go`) : api.removePerson(p.id));
      await loadPeople(true);
      go('/people');
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  const inGroups = groupsOfPerson(p);
  const via = throughOf(inGroups);
  // In groups, theirs counts in place of their own: living here when any, or one around them, says so.
  const role = roleOfGroups([...inGroups, ...(groups.value ?? []).filter((g) => via.has(g.id))]) ?? settings?.role ?? p.role;
  const roleLine = settings ? roleText({ role, tracking: settings.tracking, rights: p.rights, effective: p.effective }) : p.role ? roleText(p) : null;
  // The group they are in, first in the line under the name; administrators also see "No group".
  const groupLine = inGroups.length ? groupNames(inGroups) : admin ? t('groups.none') : null;
  return (
    <div class="page">
      <PageHead
        back="/people"
        title={
          <span class="person-head">
            {admin || own ? (
              <button type="button" class="avatar-change" onClick={() => setPicturing(true)} aria-label={t('picture.change')} title={t('picture.change')}>
                <Avatar id={p.id} name={p.name} colour={p.colour} size="lg" outline={role === 'visitor'} />
                <span class="avatar-change-mark" aria-hidden="true">
                  <Icon name="pencil" size={12} />
                </span>
              </button>
            ) : (
              <Avatar id={p.id} name={p.name} colour={p.colour} size="lg" outline={role === 'visitor'} />
            )}
            <span class="person-titles">
              <span>
                {p.name} {own && <Pill tone="accent">{t('people.you')}</Pill>}
              </span>
              {(groupLine || roleLine) && (
                <span class="small muted">
                  {inGroups.length && admin
                    ? inGroups.map((g, i) => (
                        <>
                          {i > 0 && ', '}
                          <Link href={`/people/groups/${g.id}`}>{groupName(g)}</Link>
                        </>
                      ))
                    : groupLine}
                  {groupLine && roleLine ? ' · ' : ''}
                  {roleLine}
                </span>
              )}
            </span>
          </span>
        }
        actions={
          (admin || own) && (
            <Button size="sm" variant="quiet" icon="pencil" onClick={() => setNaming(true)}>
              {t('common.edit')}
            </Button>
          )
        }
      />
      {picturing && <PictureEditor person={p.id} name={p.name} has={!!(p as { picture?: string }).picture} onClose={() => setPicturing(false)} />}
      <div class="device-grid">
        <div class="stack">
          <PresenceCard p={p} s={settings} />
          {settings && <SourcesCard p={p} s={settings} save={save} role={role} />}
          {settings && admin && <RoleCard s={settings} save={save} inGroups={inGroups} />}
          {settings && <PrivacyCard p={p} s={settings} save={save} />}
          {settings && <MapCard name={p.name} s={settings} save={save} own={own} />}
          {settings?.tracking && <HistoryCard p={p} />}
        </div>
        <div class="stack">
          <SignInCard p={p} />
          {(admin || own) && (
            <Card title={t('calapps.title')}>
              <div class="list">
                <Row icon="calendar" title={t('calapps.card')} sub={t(own ? 'calapps.card_text' : 'calapps.card_other', { name: p.name })} href={`/people/${encodeURIComponent(p.id)}/calendar-apps`} />
              </div>
            </Card>
          )}
          {(admin || own) && !p.child && !p.panel && <KidsNameCard p={p} own={own} />}
          {p.child && <WishesCard p={p} />}
          <GroupCard p={p} inGroups={inGroups} />
          {admin && <ScreenFollowCard p={p} inGroups={inGroups} />}
          {(admin || own) && p.sign_in !== false && <WhyCard p={p} inGroups={inGroups} />}
          {admin && p.sign_in !== false && <RightsCard p={p} inGroups={inGroups} />}
          {(admin || own) && <ChannelsCard person={p.id} />}
          {own && <DigestSwitches />}
          {(admin || own) && <BotCommandsCard person={p.id} />}
          {admin && !own && (
            <div>
              <Button variant="quiet" icon="trash" onClick={() => void askRemove()}>
                {t('people.remove', { name: p.name })}
              </Button>
            </div>
          )}
          <p class="small">
            <Link href="/people">{t('people.all')}</Link>
          </p>
        </div>
      </div>
      {removing && <RemoveDialog name={p.name} onClose={() => setRemoving(false)} onRemove={(m) => void remove(m)} />}
      {naming && <NameDialog person={p} onClose={() => (setNaming(false), void api.person(id).then(setPerson, () => undefined))} />}
    </div>
  );
}
