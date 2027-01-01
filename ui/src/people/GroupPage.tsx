// A group's page (/people/groups/{id}), for administrators: where it sits
// (the groups around it, moving it inside another or to the top), what each
// level around it adds and what its people have together; who is in it,
// directly and through the groups inside it, putting someone in and taking
// them out; the groups inside it, and a new one inside; whether presence
// counts its people as living here or visiting; what it gives, with the
// person's rights editor (weekly hours only: each person's days are their
// own); renaming it, a ready-made group back to its own name; removing it,
// after which its people keep what they may do now and the groups inside it
// move up a level. A chunk of its own.
import { useEffect, useState } from 'preact/hooks';
import { Link, useLocation } from 'wouter-preact';
import { api } from '../api/client';
import type { Group, Rights } from '../api/types';
import { confirm, Dialog } from '../kit/dialog';
import { Button, Card, Empty, IconButton, LinkButton, PageHead, Segmented, SelectField, TextField, cx } from '../kit/kit';
import { Icon } from '../kit/icons';
import { RightsEditor } from '../pages/settings/Rights';
import { hoursText } from '../pages/access';
import { errorText } from '../state/errors';
import { isAdmin, loadPeople, people } from '../state/system';
import { toast } from '../state/toasts';
import { compare } from '../text/format';
import { t } from '../text/t';
import { hoursOk, NewGroupDialog } from './dialogs';
import { chainOf, depthOf, groupById, groupName, groupNames, groupsOfPerson, groups, heightOf, insideOf, loadGroups, MAX_LEVELS, peopleIn, rightsOnly, roleOfGroups, useGroups } from './groups';
import { Crumbs, InsideTree, levelClass } from './GroupTree';
import { PersonRow } from './words';
import '../styles/pages.css';
import '../styles/people.css';

function NameDialog({ group, onClose }: { group: Group; onClose: () => void }) {
  const [name, setName] = useState(groupName(group));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const save = async (to: string | null) => {
    setBusy(true);
    setError(null);
    try {
      await api.patchGroup(group.id, { name: to });
      await loadGroups(true);
      onClose();
    } catch (e) {
      setError(errorText(e));
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      size="sm"
      title={t('common.rename')}
      onSubmit={() => name.trim() && void save(name.trim())}
      footer={
        <>
          {group.preset && group.name !== null && (
            <Button variant="quiet" onClick={() => void save(null)}>
              {t('groups.own_name')}
            </Button>
          )}
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!name.trim()}>
            {t('common.save')}
          </Button>
        </>
      }
    >
      <TextField label={t('people.name')} value={name} onValue={setName} maxLength={40} required autoFocus />
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}

/** What some rights limit, in words: their weekly hours and the home network only. */
function limitsOf(r: Rights): string | null {
  return [hoursText(r.valid), r.home_network_only ? t('access.home_only_short') : null].filter(Boolean).join(' · ') || null;
}

/** What each level around the group adds, outermost first, and what its people have together. */
function LayersCard({ group }: { group: Group }) {
  const chain = chainOf(group.id);
  const together = group.effective ?? group.rights;
  const limits = limitsOf(together);
  return (
    <Card title={t('groups.layers_title')}>
      <p class="muted small">{t('groups.layers_hint')}</p>
      <ol class="gtree-layers">
        {chain.map((x, i) => {
          const own = limitsOf(x.rights);
          return (
            <li key={x.id} class={cx('gtree-layer', levelClass(i), x.id === group.id && 'is-this')}>
              <span class="gtree-layer-from">{x.id === group.id ? t('groups.layer_this') : <Link href={`/people/groups/${x.id}`}>{t('groups.layer_from', { group: groupName(x) })}</Link>}</span>
              <span class="gtree-layer-what">
                {rightsOnly(x.rights)}
                {own && (
                  <span class="gtree-limit">
                    <Icon name="clock" size={12} /> {own}
                  </span>
                )}
              </span>
            </li>
          );
        })}
      </ol>
      <p class="gtree-together">
        <strong>{t('groups.together')}</strong> {rightsOnly(together)}
        {limits ? ` · ${limits}` : ''}
      </p>
      <p class="small muted">{t('groups.together_hint')}</p>
    </Card>
  );
}

/** Where the group sits: inside another group or at the top; moving it, with the groups inside it. */
function PlaceCard({ group }: { group: Group }) {
  const [busy, setBusy] = useState(false);
  const list = groups.value ?? [];
  const parent = groupById(group.parent);
  const height = heightOf(group.id);
  const inside = new Set(insideOf(group.id).map((g) => g.id));
  // Never itself or a group inside it, and four levels at most with the groups inside it.
  const options = list.filter((x) => x.id !== group.id && !inside.has(x.id) && depthOf(x.id) + 1 + height <= MAX_LEVELS);
  const move = async (to: string) => {
    setBusy(true);
    try {
      await api.patchGroup(group.id, { parent: to || null });
      await Promise.all([loadGroups(true), loadPeople(true)]);
      const name = groupName(group);
      toast({ tone: 'ok', text: to ? t('groups.moved_inside', { group: name, parent: groupName(groupById(to)) }) : t('groups.moved_top', { group: name }) });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title={t('groups.where')}>
      <p>{parent ? t('groups.sits_inside', { group: groupName(parent) }) : t('groups.at_top_long')}</p>
      <SelectField
        label={t('groups.move_inside')}
        value={group.parent ?? ''}
        disabled={busy}
        onValue={(v) => void move(v)}
        options={[
          { value: '', label: t('groups.top_option') },
          ...options.map((x) => ({ value: x.id, label: chainOf(x.id).map(groupName).join(' › ') })),
        ]}
        hint={t('groups.place_hint')}
      />
    </Card>
  );
}

/** Who is in the group: each person in it directly, taken out with a tap; those in it through a group inside; someone else put in. */
function PeopleCard({ group }: { group: Group }) {
  const [adding, setAdding] = useState('');
  const everyone = people.value ?? [];
  const { direct, through } = peopleIn(group);
  const inIt = everyone.filter((p) => direct.includes(p.id)).sort((a, b) => compare(a.name, b.name));
  const others = everyone.filter((p) => !direct.includes(p.id)).sort((a, b) => compare(a.name, b.name));
  const role = roleOfGroups(chainOf(group.id)) ?? group.role;
  // Into this group besides their others, or out of this one alone.
  const move = async (id: string, to: string | null) => {
    const who = everyone.find((p) => p.id === id);
    const name = who?.name ?? '';
    const now = who ? groupsOfPerson(who).map((g) => g.id) : [];
    const next = to ? [...new Set([...now, to])] : now.filter((g) => g !== group.id);
    try {
      await api.patchPerson(id, { groups: next });
      await Promise.all([loadGroups(true), loadPeople(true)]);
      toast({ tone: 'ok', text: to ? t('groups.moved', { name, group: groupName(group) }) : t('groups.out_of', { name, group: groupName(group) }) });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  const alsoIn = (id: string) => {
    const p = everyone.find((x) => x.id === id);
    const rest = p ? groupsOfPerson(p).filter((g) => g.id !== group.id) : [];
    return rest.length ? t('groups.also_in', { groups: groupNames(rest) }) : undefined;
  };
  return (
    <Card title={t('groups.who')}>
      {inIt.length ? (
        <div class="list">
          {inIt.map((p) => (
            <PersonRow key={p.id} p={{ ...p, role }} sub={alsoIn(p.id)} end={<IconButton size="sm" icon="x" label={t('groups.take_out', { name: p.name })} onClick={() => void move(p.id, null)} />} />
          ))}
        </div>
      ) : (
        !through.length && <p class="muted">{t('groups.nobody')}</p>
      )}
      {through.length > 0 && (
        <>
          <h3 class="gtree-sub">{t('groups.through_inner')}</h3>
          <div class="list gtree-through">
            {through.map(({ id, via }) => {
              const p = everyone.find((x) => x.id === id);
              return p ? <PersonRow key={id} p={{ ...p, role }} sub={t('groups.through', { group: groupName(via) })} faded /> : null;
            })}
          </div>
        </>
      )}
      {others.length > 0 && (
        <div class="source-add">
          <SelectField
            label={t('groups.put_in')}
            value={adding}
            onValue={setAdding}
            placeholder={t('groups.choose_person')}
            options={others.map((p) => {
              const gs = groupsOfPerson(p);
              return { value: p.id, label: gs.length ? t('groups.person_in', { name: p.name, group: groupNames(gs) }) : p.name };
            })}
          />
          <Button icon="plus" disabled={!adding} onClick={() => void move(adding, group.id).then(() => setAdding(''))}>
            {t('common.add')}
          </Button>
        </div>
      )}
      {group.preset === 'hosts' && <p class="small muted">{t('groups.hosts_stay')}</p>}
    </Card>
  );
}

/** The groups inside this one, and a new group inside it while it is not on the last level. */
function InnerCard({ group }: { group: Group }) {
  const [, go] = useLocation();
  const [making, setMaking] = useState(false);
  const name = groupName(group);
  const last = depthOf(group.id) + 1 >= MAX_LEVELS;
  const any = insideOf(group.id).length > 0;
  return (
    <Card
      title={t('groups.inner_title')}
      actions={
        !last && (
          <Button size="sm" icon="plus" onClick={() => setMaking(true)}>
            {t('groups.add_inside')}
          </Button>
        )
      }
    >
      {any ? <InsideTree id={group.id} /> : <p class="muted">{t('groups.inner_none', { group: name })}</p>}
      {last && <p class="small muted">{t('groups.too_deep')}</p>}
      {making && <NewGroupDialog parent={group} onClose={() => setMaking(false)} onMade={(g) => (setMaking(false), void loadGroups(true), go(`/people/groups/${g.id}`))} />}
    </Card>
  );
}

function RoleCard({ group }: { group: Group }) {
  const set = async (role: Group['role']) => {
    try {
      await api.patchGroup(group.id, { role });
      await loadGroups(true);
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  // A group around it that says "lives here" counts for its people too.
  const around = chainOf(group.id)
    .slice(0, -1)
    .filter((g) => g.role === 'resident');
  return (
    <Card title={t('presence.counts_as')}>
      <Segmented
        label={t('presence.counts_as')}
        value={group.role}
        onChange={(r) => void set(r)}
        options={[
          { value: 'resident', label: t('presence.lives_here') },
          { value: 'visitor', label: t('presence.visits') },
        ]}
      />
      <p class="small muted">{group.role === 'resident' ? t('presence.resident_hint') : t('presence.visitor_hint')}</p>
      {group.role === 'visitor' && around.length > 0 && <p class="small attention">{t('groups.role_around', { group: groupNames(around) })}</p>}
      <p class="small muted">{t('groups.counts_hint')}</p>
    </Card>
  );
}

function RightsCard({ group }: { group: Group }) {
  const [rights, setRights] = useState<Rights>(group.rights);
  const [busy, setBusy] = useState(false);
  useEffect(() => setRights(group.rights), [group.id, JSON.stringify(group.rights)]);
  const changed = JSON.stringify(rights) !== JSON.stringify(group.rights);
  const save = async () => {
    setBusy(true);
    try {
      await api.patchGroup(group.id, { rights });
      await Promise.all([loadGroups(true), loadPeople(true)]);
      toast({ tone: 'ok', text: t('common.saved') });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  const noRooms = group.preset === 'guests' && rights.home === 'none' && !Object.keys(rights.places ?? {}).length;
  return (
    <Card title={group.parent ? t('groups.adds_title', { group: groupName(group) }) : undefined}>
      {noRooms && <p class="attention">{t('groups.guests_rooms')}</p>}
      <RightsEditor group preset={group.preset} name={groupName(group)} rights={rights} onChange={setRights} />
      <div class="form-actions">
        <Button variant="primary" busy={busy} disabled={!changed || !hoursOk(rights)} onClick={() => void save()}>
          {t('common.save')}
        </Button>
      </div>
    </Card>
  );
}

export function GroupPage({ params }: { params: { id: string } }) {
  const [, go] = useLocation();
  useGroups();
  const [naming, setNaming] = useState(false);
  useEffect(() => {
    void loadGroups(true);
    void loadPeople(true);
  }, [params.id]);
  const group = groups.value?.find((g) => g.id === params.id);
  if (groups.value && (!group || !isAdmin.value))
    return (
      <div class="page">
        <PageHead title={t('groups.title')} back="/people" />
        <Card>
          <Empty icon="users" title={t('page.not_found')} action={<LinkButton href="/people">{t('people.title')}</LinkButton>} />
        </Card>
      </div>
    );
  if (!group) return <div class="page" aria-busy="true" />;
  const name = groupName(group);
  const parent = groupById(group.parent);
  const remove = async () => {
    const inner = insideOf(group.id).length > 0;
    const text = [t('groups.remove_text'), parent ? t('groups.remove_people_up', { group: groupName(parent) }) : null, inner ? (parent ? t('groups.remove_inner', { group: groupName(parent) }) : t('groups.remove_inner_top')) : null].filter(Boolean).join(' ');
    if (!(await confirm({ title: t('groups.remove_title', { group: name }), text, yes: t('common.remove'), danger: true }))) return;
    try {
      await api.removeGroup(group.id);
      await Promise.all([loadGroups(true), loadPeople(true)]);
      go(parent ? `/people/groups/${parent.id}` : '/people');
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  return (
    <div class="page">
      <PageHead
        back={parent ? `/people/groups/${parent.id}` : '/people'}
        title={name}
        sub={group.parent ? <Crumbs id={group.id} linkLast={false} /> : group.preset ? t(`groups.about_${group.preset}`) : undefined}
        actions={
          <Button size="sm" variant="quiet" icon="pencil" onClick={() => setNaming(true)}>
            {t('common.rename')}
          </Button>
        }
      />
      <div class="device-grid">
        <div class="stack">
          {group.parent && <LayersCard group={group} />}
          <PeopleCard group={group} />
          <InnerCard group={group} />
          <RoleCard group={group} />
          <PlaceCard group={group} />
          {group.preset !== 'hosts' && (
            <div>
              <Button variant="quiet" icon="trash" onClick={() => void remove()}>
                {t('groups.remove')}
              </Button>
            </div>
          )}
        </div>
        <div class="stack">
          <RightsCard group={group} />
        </div>
      </div>
      {naming && <NameDialog group={group} onClose={() => setNaming(false)} />}
    </div>
  );
}
