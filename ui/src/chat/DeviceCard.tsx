// A device a message links, as a card below its words (Links.tsx): its icon
// and name, what its tile says of it now (home/says.ts), and the tile's
// switch where it has one the reader may use. Pressing it opens the device.
// A part of its own, loaded with the first such card.
import type { ComponentChildren } from 'preact';
import type { Device } from '../api/types';
import { OnOffSwitch } from '../controls/controls';
import { useNow } from '../controls/more';
import { deviceIcon, has, iconOf, tileKind, tilesOf, type TileSpec } from '../home/model';
import { tileText, useWake } from '../home/says';
import { Row } from '../kit/kit';
import { shown } from '../state/commands';
import { deviceById, devices, useTopics } from '../state/live';
import { may } from '../state/system';
import { deviceName, kindName, partName } from '../text/names';
import type { Part } from './api';

/** The tile that stands for what is linked: the part's, or the device's when it has one alone. */
function tileOf(d: Device, part: string | undefined): TileSpec | undefined {
  const own = part && d.parts.find((p) => p.id === part);
  if (own) return { key: `${d.id}/${own.id}`, device: d, part: own, kind: tileKind(own) };
  const all = tilesOf(d);
  return all.length === 1 ? all[0] : undefined;
}

function Says({ s, name }: { s: TileSpec; name: string }) {
  const { device, part, kind } = s;
  const now = useNow(kind === 'timer' && shown(device.id, part.id, 'timer', 'state').data === 'running');
  const alarm = useWake(kind === 'wakeup');
  return (
    <div class="chat-device">
      <Row icon={iconOf(device, part)} title={name} sub={tileText(s, now, alarm)} href={`/device/${encodeURIComponent(device.id)}`} />
      {kind === 'switch' && has(part, 'onoff') && may('control', { device: device.id, place: device.place ?? undefined }) && <OnOffSwitch device={device} part={part} label={name} />}
    </div>
  );
}

/** `gone` stands in its place when the reader does not see the device, or a part it has no more. */
export function DeviceCard({ p, gone }: { p: Part; gone: ComponentChildren }) {
  useTopics('devices', p.id && `values:${p.id}`);
  if (!devices.value) return null;
  const d = deviceById.value.get(p.id ?? '');
  if (!d || (p.part && !d.parts.some((x) => x.id === p.part))) return <>{gone}</>;
  const s = tileOf(d, p.part);
  const name = s && p.part ? partName(d, s.part) : deviceName(d);
  return s ? <Says key={s.key} s={s} name={name} /> : <Row icon={deviceIcon(d)} title={name} sub={kindName(d.kind)} href={`/device/${encodeURIComponent(d.id)}`} />;
}
