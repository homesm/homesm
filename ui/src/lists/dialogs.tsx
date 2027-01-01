// The sheets of the lists: adding a list (its name, kind and room, and with
// More options a template to start from; it opens under Lists) and a list's
// settings (its kind, whether it is the home's main list of its kind,
// import and export (lists/out/), the person's "More options" with a
// sentence of what they set up on the list, and a way to its name, room
// and removal).
import { useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { api } from '../api/client';
import { Dialog } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button, LinkButton, Segmented, SelectField, SwitchRow, TextField, type Option } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { floorGroups, homePlace } from '../home/model';
import { devices } from '../state/live';
import { may } from '../state/system';
import { t } from '../text/t';
import { KIND_ICON, KINDS, type Kind, type List, lists, warn } from './api';
import { MoreSwitch, listSaid, useParts } from './more/marks';
import type { Builtin } from './more/parts';

// Import and export, loaded with the settings.
const ListFiles = lazyPart(() => import('./out/Files').then((x) => x.ListFiles));

const kindOptions = () => KINDS.map((k) => ({ value: k, label: t(`lists.kind.${k}`), icon: KIND_ICON[k] }));

/** Adds a list and opens it. */
export function ListDialog({ onClose }: { onClose: () => void }) {
  const [, go] = useLocation();
  const [kind, setKind] = useState<Kind>('shopping');
  const [name, setName] = useState(t('lists.kind.shopping'));
  const [named, setNamed] = useState(false);
  const [place, setPlace] = useState(homePlace.value?.id ?? '');
  const [busy, setBusy] = useState(false);
  // A template to start from, with More options.
  const M = useParts();
  const [from, setFrom] = useState('');
  const [built, setBuilt] = useState<Builtin[]>([]);
  const rooms: Option[] = [
    // In no room it is the whole home's; in a place, whoever may configure that place adds it (`list_add`, lists.rs).
    ...(may('configure') ? [{ value: '', label: t('helper.no_room') }] : []),
    ...(homePlace.value ? [{ value: homePlace.value.id, label: t('device.whole_home') }] : []),
    ...floorGroups.value.flatMap((g) => g.rooms.map((r) => ({ value: r.id, label: r.name, group: g.floor?.name }))),
  ];
  const choose = (k: Kind) => {
    setKind(k);
    if (!named) setName(t(`lists.kind.${k}`));
  };
  const save = async () => {
    setBusy(true);
    try {
      const l = await lists.add({ name: name.trim(), kind, ...(place ? { place } : {}) });
      if (M && from) await M.fillFrom(l.id, from, built).catch(warn);
      const d = await api.device(l.id);
      devices.value = [...(devices.peek() ?? []).filter((x) => x.id !== d.id), d];
      onClose();
      go(`/lists/${encodeURIComponent(d.id)}`);
    } catch (e) {
      warn(e);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('list.new')}
      description={t('list.new_text')}
      onSubmit={() => name.trim() && void save()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!name.trim()}>
            {t('common.add')}
          </Button>
        </>
      }
    >
      <div class="field">
        <span class="field-label">{t('list.kind')}</span>
        <Segmented label={t('list.kind')} value={kind} options={kindOptions()} onChange={choose} />
      </div>
      <TextField
        label={t('device.name')}
        value={name}
        onValue={(v) => {
          setName(v);
          setNamed(true);
        }}
        maxLength={60}
        required
      />
      <SelectField label={t('device.room')} value={place} onValue={setPlace} options={rooms} />
      {M && (
        <M.StartFrom
          kind={kind}
          value={from}
          onValue={(v, b) => {
            setFrom(v);
            setBuilt(b);
          }}
        />
      )}
    </Dialog>
  );
}

/** A list's kind and whether it is the home's main list of its kind. */
export function ListSettings({ list, onClose, onDone }: { list: List; onClose: () => void; onDone: (l: List) => void }) {
  const [kind, setKind] = useState<Kind>(list.kind);
  const [main, setMain] = useState(false);
  /** Already the home's main list of the kind chosen. */
  const isMain = list.default && kind === list.kind;
  const [busy, setBusy] = useState(false);
  const save = async () => {
    setBusy(true);
    try {
      const b = { ...(kind !== list.kind ? { kind } : {}), ...(main && !isMain ? { default: true } : {}) };
      onDone(Object.keys(b).length ? await lists.set(list.id, b) : list);
      onClose();
    } catch (e) {
      warn(e);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('list.settings')}
      onSubmit={() => void save()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy}>
            {t('common.save')}
          </Button>
        </>
      }
    >
      <div class="field">
        <span class="field-label">{t('list.kind')}</span>
        <Segmented label={t('list.kind')} value={kind} options={kindOptions()} onChange={setKind} />
        <p class="field-hint">{t('list.kind_hint')}</p>
      </div>
      {isMain ? (
        <div class="field">
          <p class="list-is-main">
            <Icon name="check" size={16} />
            {t(`list.is_main.${kind}`)}
          </p>
          <p class="field-hint">{t('list.main_hint')}</p>
        </div>
      ) : (
        <SwitchRow label={t(`list.main.${kind}`)} hint={t('list.main_hint')} checked={main} onChange={setMain} />
      )}
      <ListFiles list={list} control />
      <MoreSwitch hint />
      {listSaid(list) && <p class="small muted">{listSaid(list)}</p>}
      <LinkButton href={`/device/${encodeURIComponent(list.id)}`} icon="sliders" variant="ghost" size="sm">
        {t('lists.settings')}
      </LinkButton>
    </Dialog>
  );
}
