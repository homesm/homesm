// A device's page, for administrators: who may use this device. First the
// groups whose own rights give it (each with its right, how many are in it,
// and, on pointing at it or focusing it, who they are), then each person
// with the right they have for it (from the whole home, a room around it,
// or the device itself, their group's with their own), their hours and
// whether only from the home's network. For a lock, an alarm or a garage
// door, only those with the right for them. Loaded when the page is opened
// by an administrator.
import { useEffect, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { api } from '../api/client';
import type { Device, Group, Right } from '../api/types';
import { Icon } from '../kit/icons';
import { Button, Card, Row, SelectField } from '../kit/kit';
import { errorText } from '../state/errors';
import { toast } from '../state/toasts';
import { groupName, groupNames, groupsOfPerson, groups, loadGroups, useGroups } from '../people/groups';
import { loadPeople, people } from '../state/system';
import { compare } from '../text/format';
import { t } from '../text/t';
import { accessNotes, atLeast, isProtectedDevice, mayDo, rightFor, rightIn } from './access';

/** A group that may use the device, linked to its page; who is in it shows on pointing at it or focusing it. */
function GroupRow({ g, right }: { g: Group; right: Right }) {
  const names = (g.people ?? [])
    .map((id) => (people.value ?? []).find((p) => p.id === id)?.name)
    .filter((n): n is string => !!n)
    .sort(compare);
  const pop = `who-pop-${g.id}`;
  return (
    <Link href={`/people/groups/${g.id}`} class="row row-link who-group" aria-describedby={names.length ? pop : undefined}>
      <span class="row-icon">
        <Icon name="users" size={18} />
      </span>
      <span class="row-text">
        <span class="row-title">{groupName(g)}</span>
        <span class="row-sub">{[t(`right.${right}`), names.length ? t('groups.people_count', { count: names.length }) : t('groups.nobody')].join(' · ')}</span>
      </span>
      <Icon name="right" size={16} class="row-chevron" />
      {names.length > 0 && (
        <span class="who-pop" id={pop} role="tooltip">
          <span class="who-pop-title">{t('device.who_in_group', { group: groupName(g) })}</span>
          {names.map((n) => (
            <span key={n}>{n}</span>
          ))}
        </span>
      )}
    </Link>
  );
}

/** For a program on this machine: lets a person or a group use it, as a right for this device. */
function GiveCommand({ device, given }: { device: Device; given: Set<string> }) {
  const [who, setWho] = useState('');
  const [busy, setBusy] = useState(false);
  const options = [
    ...(groups.value ?? []).filter((g) => !given.has(`g:${g.id}`)).map((g) => ({ value: `g:${g.id}`, label: groupName(g), group: t('device.who_groups') })),
    ...(people.value ?? []).filter((p) => mayDo(p) && mayDo(p)?.home !== 'administer' && !given.has(`p:${p.id}`)).map((p) => ({ value: `p:${p.id}`, label: p.name, group: t('device.who_people') })),
  ];
  const give = async () => {
    setBusy(true);
    try {
      const [k, id] = [who.slice(0, 1), who.slice(2)];
      if (k === 'g') {
        const g = (groups.value ?? []).find((x) => x.id === id)!;
        await api.patchGroup(id, { rights: { ...g.rights, devices: { ...(g.rights.devices ?? {}), [device.id]: 'control' } } } as never);
        await loadGroups();
      } else {
        const p = (people.value ?? []).find((x) => x.id === id)!;
        const own = p.rights ?? { home: 'none' as const };
        await api.patchPerson(id, { rights: { ...own, devices: { ...(own.devices ?? {}), [device.id]: 'control' } } } as never);
        await loadPeople();
      }
      setWho('');
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <div class="stack-sm">
      <p class="muted small">{t('device.command_rights')}</p>
      {options.length > 0 && (
        <div class="form-row">
          <SelectField label={t('device.command_give')} value={who} onValue={setWho} placeholder={t('ed.choose')} options={options} />
          <div>
            <Button size="sm" icon="plus" busy={busy} disabled={!who} onClick={() => void give()}>
              {t('device.command_give_button')}
            </Button>
          </div>
        </div>
      )}
    </div>
  );
}

export function WhoMayUse({ device }: { device: Device }) {
  useGroups();
  useEffect(() => {
    void loadPeople();
    void loadGroups();
  }, []);
  const locked = isProtectedDevice(device);
  const byGroup = (groups.value ?? [])
    .map((g) => ({ g, right: rightIn(g.rights, device) }))
    .filter(({ g, right }) => atLeast(right, 'control') && (!locked || g.rights.protected_kinds))
    .sort((a, b) => compare(groupName(a.g), groupName(b.g)));
  const who = (people.value ?? [])
    .map((p) => ({ p, right: rightFor(p, device) }))
    .filter(({ p, right }) => mayDo(p) && atLeast(right, 'control') && (!locked || mayDo(p)?.protected_kinds))
    .sort((a, b) => compare(a.p.name, b.p.name));
  const own = (id: string) => !!who.find((x) => x.p.id === id)?.p.rights?.devices?.[device.id];
  return (
    <Card title={t('device.who_may_use')}>
      {byGroup.length > 0 && (
        <>
          <h3 class="who-sub">{t('device.who_groups')}</h3>
          <div class="list">
            {byGroup.map(({ g, right }) => (
              <GroupRow key={g.id} g={g} right={right} />
            ))}
          </div>
          {who.length > 0 && <h3 class="who-sub">{t('device.who_people')}</h3>}
        </>
      )}
      {who.length ? (
        <div class="list">
          {who.map(({ p, right }) => {
            const gs = groupsOfPerson(p);
            return (
              <Row
                key={p.id}
                icon="user"
                title={p.name}
                href={`/people/${p.id}`}
                sub={[t(`right.${right}`), gs.length ? groupNames(gs) : null, own(p.id) ? t('device.right_own') : null, ...accessNotes(p)].filter(Boolean).join(' · ')}
              />
            );
          })}
        </div>
      ) : (
        <p class="muted">{t('device.nobody_may_use')}</p>
      )}
      {locked && <p class="muted small">{t('device.who_protected')}</p>}
      {device.module === 'commands' && <GiveCommand device={device} given={new Set([...byGroup.map((x) => `g:${x.g.id}`), ...who.map((x) => `p:${x.p.id}`)])} />}
      <p class="small">
        <Link href="/people">{t('device.change_rights')}</Link>
      </p>
    </Card>
  );
}
