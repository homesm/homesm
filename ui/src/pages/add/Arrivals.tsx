// Devices that just arrived (a pairing window, a set-up conversation): each
// is named, put in a room, and shown on the home screen or not, right where
// it was added. "Not on the home screen" puts it in the arrangement's hidden
// tiles of its room: the person's own arrangement, or the home's when an
// administrator adds it. While energy is off in the home and one of them
// counts something for its energy (a meter, the sun, a battery, a charger),
// the offer to turn energy on, below them (energy/off.tsx).
import { useState } from 'preact/hooks';
import { api } from '../../api/client';
import type { Device, Screen } from '../../api/types';
import { Icon } from '../../kit/icons';
import { Button, SelectField, SwitchRow, TextField } from '../../kit/kit';
import { IdentifyButton, identifyPart } from '../../controls/controls';
import { createRoom } from '../../home/NewDevices';
import { deviceById, floorGroups, homePlace, deviceIcon, tilesOf } from '../../home/model';
import { loadScreen, tileId } from '../../home/screen';
import { sectionOf } from '../../home/cards';
import { emptyLayer } from '../../home/layers';
import { errorText } from '../../state/errors';
import { devices } from '../../state/live';
import { energyOn, isAdmin, may, session } from '../../state/system';
import { EnergyOffer, countsEnergy } from '../../energy/off';
import { toast } from '../../state/toasts';
import { compare } from '../../text/format';
import { kindName } from '../../text/names';
import { t } from '../../text/t';
import { lazyPart } from '../../kit/lazy';

const ReplaceDialog = lazyPart(() => import('../Replace').then((m) => m.ReplaceDialog));

/** Hides a device's cards in its place on the home screen: in the person's own layer, or the home's for an administrator. */
export async function hideOnHome(device: string, place: string) {
  const d = deviceById.peek().get(device);
  const tiles = d ? tilesOf(d) : [];
  const ids = tiles.length ? tiles.map((s) => tileId(s, tiles.length > 1)) : [device];
  const section = (d && sectionOf({ ...d, place })) || place;
  const add = (s: Screen): Screen => {
    const ch = ((s.places ??= {})[section] ??= {});
    ch.hide = [...new Set([...(ch.hide ?? []), ...ids])];
    ch.show = (ch.show ?? []).filter((x) => !ids.includes(x));
    return s;
  };
  const empty = () => emptyLayer() as Screen;
  if (isAdmin.peek()) {
    const s = await api.homeScreen().catch(empty);
    await api.putHomeScreen(add(s));
  } else {
    const me = session.peek()?.person.id;
    if (!me) return;
    const r = await api.personScreen(me).catch(() => ({ screen: empty() }));
    await api.putPersonScreen(me, add(r.screen ?? empty()));
  }
  await loadScreen();
}

const NEW = '+new';

/**
 * Where a device is in its network, in a short form worth showing, from
 * the identifiers its module gives: the end of a Zigbee or MAC address
 * ("…53:84"), a node's number, an IP address.
 */
export function shortAddress(d: Device): string | undefined {
  for (const i of d.identifiers ?? []) {
    const v = i.value.trim();
    if ((i.scheme === 'zigbee_ieee' || i.scheme === 'mac') && v) {
      const hex = v.replace(/^0x/i, '').replace(/[^0-9a-f]/gi, '').toLowerCase();
      if (hex.length >= 4) return t('arrive.address', { address: `…${hex.slice(-4, -2)}:${hex.slice(-2)}` });
    }
    if ((i.scheme === 'zwave_node' || i.scheme === 'matter_node') && v) return t('arrive.node', { node: v });
    if (i.scheme === 'ip' && v) return t('arrive.address', { address: v });
  }
  return undefined;
}

/** The product as its module names it ("TRETAKT smart plug"), else its maker, else its kind. */
export const productOf = (d: Device) => d.model || d.maker || kindName(d.kind);

/** One device that arrived: its name, its room, and whether the home screen shows it. */
export function ArrivalRow({ device }: { device: Device }) {
  const [name, setName] = useState(device.name);
  const [room, setRoom] = useState(device.place ?? '');
  const [newRoom, setNewRoom] = useState('');
  const [show, setShow] = useState(true);
  const [busy, setBusy] = useState(false);
  const [saved, setSaved] = useState<string | null>(null);
  const [replacing, setReplacing] = useState(false);
  const sub = productOf(device);
  const small = [shortAddress(device), device.model_id && device.model_id !== device.model ? device.model_id : undefined].filter(Boolean).join(' · ');
  const identify = identifyPart(device);
  const home = homePlace.value;
  const options = [
    ...(home ? [{ value: home.id, label: t('device.whole_home') }] : []),
    ...floorGroups.value.flatMap((g) =>
      [...g.rooms].sort((a, b) => compare(a.name, b.name)).map((r) => ({ value: r.id, label: g.floor ? `${r.name} (${g.floor.name})` : r.name })),
    ),
    { value: NEW, label: t('arrive.new_room') },
  ];
  const save = async () => {
    setBusy(true);
    try {
      let place = room && room !== NEW ? room : undefined;
      if (room === NEW && newRoom.trim()) place = (await createRoom(newRoom.trim())).id;
      const change = { ...(name.trim() && name.trim() !== device.name ? { name: name.trim() } : {}), ...(place && place !== device.place ? { place } : {}) };
      const d = Object.keys(change).length ? await api.patchDevice(device.id, change) : device;
      devices.value = (devices.peek() ?? []).map((x) => (x.id === d.id ? d : x));
      const where = place ?? homePlace.peek()?.id;
      if (!show && where) await hideOnHome(device.id, where);
      const roomName = options.find((o) => o.value === place)?.label ?? (room === NEW ? newRoom.trim() : '');
      const whole = !!place && place === home?.id;
      setSaved(show ? (whole ? t('arrive.saved_whole') : roomName ? t('arrive.saved_room', { room: roomName }) : t('arrive.saved')) : t('arrive.saved_hidden'));
    } catch (e) {
      toast({ tone: 'warn', text: t('arrive.save_failed', { name: device.name }), detail: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  if (!may('configure', { device: device.id, place: device.place })) return null;
  return (
    <li class="arrival">
      <div class="arrival-head">
        <span class="row-icon tone-accent">
          <Icon name={deviceIcon(device)} size={18} />
        </span>
        <span class="row-text">
          <span class="row-title">{saved ? name.trim() || device.name : t('arrive.new')}</span>
          <span class="row-sub">{saved ?? sub}</span>
          {!saved && small && <span class="row-sub small muted">{small}</span>}
        </span>
        {identify && may('control', { device: device.id }) && <IdentifyButton device={device} part={identify} />}
        {saved && <Icon name="check" class="tone-ok" />}
      </div>
      {!saved && (
        <form
          class="arrival-form"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          <TextField label={t('arrive.name')} value={name} onValue={setName} maxLength={60} />
          <SelectField label={t('arrive.room')} value={room} onValue={setRoom} options={options} placeholder={t('arrive.no_room')} />
          {room === NEW && <TextField label={t('arrive.room_name')} value={newRoom} onValue={setNewRoom} maxLength={60} placeholder={t('new.new_room_hint')} />}
          <SwitchRow label={t('arrive.show')} hint={show ? t('arrive.show_yes') : t('arrive.show_no')} checked={show} onChange={setShow} />
          <div class="cluster">
            <Button type="submit" variant="primary" icon="check" busy={busy} disabled={!name.trim() || (room === NEW && !newRoom.trim())}>
              {t('common.save')}
            </Button>
            <Button variant="quiet" icon="refresh" onClick={() => setReplacing(true)}>
              {t('arrive.replaces')}
            </Button>
          </div>
        </form>
      )}
      {replacing && <ReplaceDialog with={device} onClose={() => setReplacing(false)} />}
    </li>
  );
}

/** Whether a device arrived: not among those known before, and added since a time of the core's clock. */
export function arrived(d: Device, known?: ReadonlySet<string>, since?: string): boolean {
  if (known?.has(d.id)) return false;
  return !since || (!!d.added && Date.parse(d.added) >= Date.parse(since) - 1000);
}

/** The devices of a module that were not there before, each to name and place. */
export function Arrivals({ module, known, since, network }: { module: string; known?: ReadonlySet<string>; since?: string; network?: (d: Device) => boolean }) {
  const list = (devices.value ?? []).filter((d) => d.module === module && arrived(d, known, since) && (!network || network(d)));
  if (!list.length) return null;
  return (
    <section class="stack-sm" aria-live="polite">
      <h3 class="control-title">{t('arrive.title', { count: list.length })}</h3>
      <ul class="list arrivals">
        {list.map((d) => (
          <ArrivalRow device={d} key={d.id} />
        ))}
      </ul>
      {!energyOn.value && list.some(countsEnergy) && <EnergyOffer />}
    </section>
  );
}
