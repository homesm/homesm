// What a person or a group of people may do, as an administrator sets it:
// the right for the whole home, for rooms and for single devices (found by
// name), locks, alarms and garage doors, the hours the rights apply (a
// group's weekly hours only: dates are each person's own), and whether the
// home may be used only from its own network; while chat is on, chat's level
// and whom they may write with (people/chat-rights.tsx). Loaded with the
// person's dialog.
import { useState } from 'preact/hooks';
import type { Right, Rights, Validity } from '../../api/types';
import { IconButton, Row, Segmented, SelectField, SwitchRow, TextField } from '../../kit/kit';
import { deviceById, floorGroups, placeName } from '../../home/model';
import { devices, useTopics } from '../../state/live';
import { session, system } from '../../state/system';
import { compare } from '../../text/format';
import { t } from '../../text/t';
import { zoneText } from '../../text/zone-names';
import { RIGHTS } from '../access';
import { WeekEditor } from '../week';
import { ChatRightsRow } from '../../people/chat-rights';
import type { Group } from '../../api/types';

/** Weekly periods a person's hours may have (the core's limit). */
const MAX_PERIODS = 14;
/** Devices found by a search, at most. */
const FOUND = 8;

const rightOptions = () => RIGHTS.map((r) => ({ value: r, label: t(`right.${r}`) }));

function RightSelect({ value, onValue, label, inherit }: { value: Right | ''; onValue: (v: Right | '') => void; label: string; inherit?: boolean }) {
  return (
    <select class="input select" aria-label={label} value={value} onChange={(e) => onValue((e.target as HTMLSelectElement).value as Right | '')}>
      {inherit && <option value="">{t('people.right_as_home')}</option>}
      {RIGHTS.map((x) => (
        <option value={x} key={x}>
          {t(`right.${x}`)}
        </option>
      ))}
    </select>
  );
}

function RoomRights({ rights, onChange }: { rights: Rights; onChange: (r: Rights) => void }) {
  const rooms = floorGroups.value.flatMap((g) => [...(g.floor ? [g.floor] : []), ...g.rooms]);
  const places = rights.places ?? {};
  if (!rooms.length) return null;
  return (
    <details open={Object.keys(places).length > 0}>
      <summary>{t('people.rights_rooms')}</summary>
      <div class="rights-table">
        {rooms.map((r) => (
          <div class="rights-row" key={r.id}>
            <span class="field-label">{r.name}</span>
            <RightSelect
              inherit
              label={t('people.right_in', { room: r.name })}
              value={places[r.id] ?? ''}
              onValue={(v) => {
                const next = { ...places };
                if (v) next[r.id] = v;
                else delete next[r.id];
                onChange({ ...rights, places: next });
              }}
            />
          </div>
        ))}
      </div>
    </details>
  );
}

function DeviceRights({ rights, onChange }: { rights: Rights; onChange: (r: Rights) => void }) {
  const own = rights.devices ?? {};
  const [query, setQuery] = useState('');
  const set = (id: string, r: Right | '') => {
    const next = { ...own };
    if (r) next[id] = r;
    else delete next[id];
    onChange({ ...rights, devices: next });
  };
  const q = query.trim().toLocaleLowerCase();
  const found = q
    ? (devices.value ?? [])
        .filter((d) => !own[d.id] && (d.name.toLocaleLowerCase().includes(q) || placeName(d.place).toLocaleLowerCase().includes(q)))
        .sort((a, b) => compare(a.name, b.name))
        .slice(0, FOUND)
    : [];
  const given = Object.entries(own).sort(([a], [b]) => compare(deviceById.value.get(a)?.name ?? a, deviceById.value.get(b)?.name ?? b));
  return (
    <details open={given.length > 0}>
      <summary>{t('people.rights_devices')}</summary>
      <div class="rights-table">
        {given.map(([id, r]) => {
          const d = deviceById.value.get(id);
          const name = d?.name ?? t((session.value?.homes ?? 1) > 1 ? 'people.device_elsewhere' : 'people.device_gone');
          return (
            <div class="rights-row rights-row-device" key={id}>
              <span class="field-label">
                {name}
                {d?.place && <span class="muted small"> · {placeName(d.place)}</span>}
              </span>
              <RightSelect label={t('people.right_for', { device: name })} value={r} onValue={(v) => set(id, v || 'none')} />
              <IconButton icon="x" size="sm" label={t('people.device_remove', { device: name })} onClick={() => set(id, '')} />
            </div>
          );
        })}
        <TextField label={t('people.device_add')} hint={t('people.device_add_hint')} type="search" value={query} onValue={setQuery} autoComplete="off" />
        {found.length > 0 && (
          <div class="list">
            {found.map((d) => (
              <Row
                key={d.id}
                icon="plus"
                title={d.name}
                sub={d.place ? placeName(d.place) : t('device.no_room')}
                onClick={() => {
                  set(d.id, 'control');
                  setQuery('');
                }}
              />
            ))}
          </div>
        )}
        {q && !found.length && <p class="muted small">{t('people.device_none_found')}</p>}
      </div>
    </details>
  );
}

/** Whether hours were asked for but say nothing yet. */
export function hoursEmpty(v: Validity | undefined): boolean {
  return !!v && !v.from && !v.until && !(v.weekly ?? []).length;
}

function Hours({ rights, onChange, group }: { rights: Rights; onChange: (r: Rights) => void; group?: boolean }) {
  const v = rights.valid;
  const set = (next: Validity | undefined) => {
    const r: Rights = { ...rights };
    if (next) r.valid = next;
    else delete r.valid;
    onChange(r);
  };
  const field = (k: 'from' | 'until', value: string) => {
    const next: Validity = { ...(v ?? {}) };
    if (value) next[k] = value;
    else delete next[k];
    set(next);
  };
  const backwards = !!v?.from && !!v.until && v.until < v.from;
  return (
    <fieldset class="stack-sm">
      <legend>{t('access.when')}</legend>
      <Segmented
        label={t('access.when')}
        value={v ? 'set' : 'always'}
        onChange={(x) => set(x === 'set' ? (v ?? {}) : undefined)}
        options={[
          { value: 'always', label: t('access.always') },
          { value: 'set', label: t('access.set_times') },
        ]}
      />
      {v && (
        <>
          <p class="muted small">{t('access.set_times_hint', { zone: zoneText(system.value?.time_zone ?? '') })}</p>
          {group ? (
            <p class="muted small">{t('groups.hours_hint')}</p>
          ) : (
            <div class="form-row">
              <TextField label={t('access.first_day')} type="date" value={v.from ?? ''} onValue={(x) => field('from', x)} />
              <TextField label={t('access.last_day')} type="date" value={v.until ?? ''} onValue={(x) => field('until', x)} error={backwards ? t('access.last_before_first') : null} />
            </div>
          )}
          <WeekEditor
            max={MAX_PERIODS}
            value={v.weekly ?? []}
            onChange={(w) => {
              const next: Validity = { ...v };
              if (w.length) next.weekly = w;
              else delete next.weekly;
              set(next);
            }}
          />
          {hoursEmpty(v) && <p class="field-error">{t('access.say_when')}</p>}
        </>
      )}
    </fieldset>
  );
}

/** `group`: a group's rights, whose hours are weekly only; `preset` a ready-made group's; `name` whose rights they are, for chat's words. */
export function RightsEditor({ rights, onChange, group, preset, name }: { rights: Rights; onChange: (r: Rights) => void; group?: boolean; preset?: Group['preset']; name?: string }) {
  useTopics('devices', 'places');
  return (
    <>
      <fieldset class="stack-sm">
        <legend>{t('people.rights')}</legend>
        <SelectField label={t('people.right_home')} hint={t(`right.${rights.home}.hint`)} value={rights.home} onValue={(v) => onChange({ ...rights, home: v as Right })} options={rightOptions()} />
        {rights.home !== 'administer' && <RoomRights rights={rights} onChange={onChange} />}
        {rights.home !== 'administer' && <DeviceRights rights={rights} onChange={onChange} />}
        <SwitchRow
          label={t('people.protected')}
          hint={rights.valid ? t('access.protected_in_hours') : t('people.protected_hint')}
          checked={!!rights.protected_kinds}
          onChange={(v) => onChange({ ...rights, protected_kinds: v })}
        />
      </fieldset>
      <ChatRightsRow rights={rights} onChange={onChange} group={group} preset={preset ?? undefined} name={name} />
      <Hours rights={rights} onChange={onChange} group={group} />
      <SwitchRow label={t('access.home_only')} hint={t('access.home_only_hint')} checked={!!rights.home_network_only} onChange={(v) => onChange({ ...rights, home_network_only: v })} />
    </>
  );
}
