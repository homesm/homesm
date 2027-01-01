// Settings › People, for administrators: everyone in the home, each opening
// their page, and adding a person; and "Before the home counts as empty":
// the motion, door and media sensors that must be quiet before the home
// counts as empty when the last resident has left, for how long, and at the
// latest when. Loaded when the section is shown.
import { useEffect, useState } from 'preact/hooks';
import type { HouseholdActivity } from '../api/types';
import { api } from '../api/client';
import { Button, Card, LinkButton, SelectField, SwitchRow } from '../kit/kit';
import { placeName } from '../home/model';
import { devices, useTopics } from '../state/live';
import { errorText } from '../state/errors';
import { household, loadHousehold, usePresence } from '../state/presence';
import { loadPeople, people, session } from '../state/system';
import { toast } from '../state/toasts';
import { compare, isoText } from '../text/format';
import { partName } from '../text/names';
import { t } from '../text/t';
import { AddPersonDialog } from './dialogs';
import { groupNames, groupsOfPerson, loadGroups, useGroups } from './groups';
import { PersonRow, roleText } from './words';
import '../styles/people.css';

const MAX_PARTS = 20;
const WINDOWS = ['PT1M', 'PT5M', 'PT10M', 'PT15M', 'PT20M', 'PT30M', 'PT45M', 'PT60M'];
const LATEST = ['PT1H', 'PT2H', 'PT3H', 'PT4H'];
const CAPS = ['occupancy', 'contact', 'media_playback'];
const DEFAULT: HouseholdActivity = { parts: [], window: 'PT10M', at_most: 'PT1H' };

function EmptyingCard() {
  usePresence();
  useTopics('devices');
  const saved = household.value?.activity ?? DEFAULT;
  const [a, setA] = useState<HouseholdActivity>(saved);
  const [busy, setBusy] = useState(false);
  useEffect(() => setA(saved), [JSON.stringify(saved)]);
  const parts = (devices.value ?? [])
    .flatMap((d) => d.parts.filter((p) => p.capabilities.some((c) => CAPS.includes(c.capability))).map((p) => ({ d, p, label: partName(d, p) })))
    .sort((x, y) => compare(placeName(x.d.place), placeName(y.d.place)) || compare(x.label, y.label));
  const on = (device: string, part: string) => a.parts.some((x) => x.device === device && x.part === part);
  const toggle = (device: string, part: string, v: boolean) =>
    setA({ ...a, parts: v ? [...a.parts, { device, part }].slice(0, MAX_PARTS) : a.parts.filter((x) => x.device !== device || x.part !== part) });
  const save = async () => {
    setBusy(true);
    try {
      household.value = await api.patchHousehold({ activity: a });
      toast({ tone: 'ok', text: t('common.saved') });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  const changed = JSON.stringify(a) !== JSON.stringify(saved);
  return (
    <Card title={t('presence.emptying_title')}>
      <p class="muted small">{t('presence.emptying_intro')}</p>
      {parts.length ? (
        <div class="list">
          {parts.map(({ d, p, label }) => (
            <SwitchRow key={`${d.id}/${p.id}`} label={label} hint={placeName(d.place) || undefined} checked={on(d.id, p.id)} disabled={!on(d.id, p.id) && a.parts.length >= MAX_PARTS} onChange={(v) => toggle(d.id, p.id, v)} />
          ))}
        </div>
      ) : (
        <p class="muted">{t('presence.emptying_no_sensors')}</p>
      )}
      {a.parts.length > 0 && (
        <div class="form-row">
          <SelectField label={t('presence.emptying_window')} value={a.window} onValue={(v) => setA({ ...a, window: v })} options={(WINDOWS.includes(a.window) ? WINDOWS : [a.window, ...WINDOWS]).map((w) => ({ value: w, label: isoText(w, 'long') }))} />
          <SelectField label={t('presence.emptying_latest')} value={a.at_most} onValue={(v) => setA({ ...a, at_most: v })} options={(LATEST.includes(a.at_most) ? LATEST : [a.at_most, ...LATEST]).map((w) => ({ value: w, label: isoText(w, 'long') }))} />
        </div>
      )}
      <p class="small">{a.parts.length ? t('presence.emptying_with', { window: isoText(a.window, 'long'), latest: isoText(a.at_most, 'long') }) : t('presence.emptying_without')}</p>
      <div class="form-actions">
        <Button variant="primary" busy={busy} disabled={!changed} onClick={() => void save()}>
          {t('common.save')}
        </Button>
      </div>
    </Card>
  );
}

export function PeopleSettings() {
  const [adding, setAdding] = useState(false);
  useGroups();
  useEffect(() => {
    void loadPeople(true);
    void loadHousehold();
    void loadGroups();
  }, []);
  const me = session.value?.person.id;
  const list = [...(people.value ?? [])].sort((a, b) => compare(a.name, b.name));
  return (
    <>
      <Card
        title={t('settings.people')}
        actions={
          <Button size="sm" variant="primary" icon="plus" onClick={() => setAdding(true)}>
            {t('people.add')}
          </Button>
        }
      >
        <div class="list">
          {list.map((p) => (
            <PersonRow key={p.id} p={{ ...p, role: p.role ?? 'resident' }} sub={[p.id === me ? t('people.you') : null, p.sign_in === false ? t('presence.no_sign_in') : p.user, groupNames(groupsOfPerson(p)) || null, roleText(p)].filter(Boolean).join(' · ')} />
          ))}
        </div>
        <div>
          <LinkButton href="/people" icon="users" size="sm">
            {t('people.open_page')}
          </LinkButton>
        </div>
        {adding && <AddPersonDialog onClose={() => setAdding(false)} />}
      </Card>
      <EmptyingCard />
    </>
  );
}
