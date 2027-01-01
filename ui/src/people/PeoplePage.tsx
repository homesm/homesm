// The People page (/people): a card for each person the asker may see, with
// their avatar, name, whether they are home and since when, and their role;
// for administrators also whether they use HomeSM now and what needs
// attention (a phone not seen for days, a presence that comes and goes; a
// person with no phone or tag is said on their own page, not here). An
// administrator adds people here, with a sign-in or without, and sees the
// home's groups of people as a tree of groups inside groups or from A to Z
// (GroupTree.tsx), each opening its page; a new group is made there. A chunk
// of its own.
import { useEffect, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import type { Person, PresenceSettings } from '../api/types';
import { Avatar } from '../kit/avatar';
import { Icon } from '../kit/icons';
import { Button, Card, Empty, LinkButton, PageHead, Pill, cx } from '../kit/kit';
import { useTopics } from '../state/live';
import { household, inHousehold, loadHousehold, mayOpen, usePresence } from '../state/presence';
import { isAdmin, loadPeople, people, session } from '../state/system';
import { compare } from '../text/format';
import { t } from '../text/t';
import { AddPersonDialog } from './dialogs';
import { groupNames, groupsOfPerson, loadGroups, useGroups } from './groups';
import { GroupsCard } from './GroupTree';
import { activeText, daysUnseen, roleText, sourceName, stateText, useSettings } from './words';
import { loadZones } from './whereabouts';
import '../styles/pages.css';
import '../styles/people.css';

/** What needs an administrator's attention about a person, in plain words.
 * Having no phone or tag is not among them: it is the usual start, said on
 * the person's page (SourcesCard). */
export function attentionOf(p: Person, s: PresenceSettings | undefined): string[] {
  if (!s || !s.tracking || s.role === 'visitor') return [];
  const out: string[] = [];
  for (const src of s.sources) {
    const days = daysUnseen(src);
    if (days >= 2) out.push(t('presence.source_unseen', { source: sourceName(src), count: days }));
  }
  if (inHousehold(p.id)?.presence?.unsteady ?? p.presence?.unsteady) out.push(t('presence.unsteady', { name: p.name }));
  return out;
}

function PersonCard({ p, settings }: { p: Person; settings?: PresenceSettings }) {
  const pr = inHousehold(p.id)?.presence ?? p.presence;
  const role = p.role ?? inHousehold(p.id)?.role;
  const me = session.value?.person.id === p.id;
  const tracked = p.tracking !== false && !!pr;
  const admin = isAdmin.value;
  const active = admin || me ? activeText(p) : null;
  // Administrators see everyone's group; anyone else their own.
  const inGroups = admin || me ? groupsOfPerson(p) : [];
  const notes = admin ? attentionOf(p, settings) : [];
  const body = (
    <>
      <div class="person-head">
        <Avatar id={p.id} name={p.name} colour={p.colour} size="lg" outline={role === 'visitor'} faded={tracked && pr?.state !== 'home'} />
        <div class="person-titles">
          <span class="person-name">
            {p.name} {me && <Pill tone="accent">{t('people.you')}</Pill>}
          </span>
          {tracked && <span class={cx('person-state', pr?.state === 'home' && 'is-home')}>{stateText(pr)}</span>}
          <span class="small muted">{[inGroups.length ? groupNames(inGroups) : null, role || p.tracking !== undefined ? roleText({ ...p, role }) : null, active].filter(Boolean).join(' · ')}</span>
        </div>
      </div>
      {notes.map((n) => (
        <p class="attention" key={n}>
          <Icon name="warn" size={16} />
          <span>{n}</span>
        </p>
      ))}
    </>
  );
  return mayOpen(p.id) ? (
    <Link href={`/people/${p.id}`} class="card person-card">
      {body}
    </Link>
  ) : (
    <div class="card person-card">{body}</div>
  );
}

export function PeoplePage() {
  usePresence();
  useTopics('devices');
  useGroups();
  const [adding, setAdding] = useState(false);
  useEffect(() => {
    void loadPeople(true);
    void loadHousehold();
    void loadGroups();
    void loadZones();
  }, []);
  void household.value;
  const list = [...(people.value ?? [])].sort((a, b) => (a.id === session.value?.person.id ? -1 : b.id === session.value?.person.id ? 1 : compare(a.name, b.name)));
  const settings = useSettings(isAdmin.value ? list.map((p) => p.id) : []);
  return (
    <div class="page">
      <PageHead
        title={t('people.title')}
        sub={t('people.intro')}
        actions={
          <>
            <LinkButton href="/people/map" size="sm" icon="map">
              {t('onmap.open')}
            </LinkButton>
            {isAdmin.value && (
              <Button size="sm" variant="primary" icon="plus" onClick={() => setAdding(true)}>
                {t('people.add')}
              </Button>
            )}
          </>
        }
      />
      {people.value && !list.length ? (
        <Card>
          <Empty icon="users" title={t('people.none')} />
        </Card>
      ) : (
        <div class="people-grid">
          {list.map((p) => (
            <PersonCard key={p.id} p={p} settings={settings.get(p.id)} />
          ))}
        </div>
      )}
      {isAdmin.value && <GroupsCard />}
      {adding && <AddPersonDialog onClose={() => setAdding(false)} />}
    </div>
  );
}
