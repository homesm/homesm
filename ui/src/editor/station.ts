// A radio station as the address a player plays (media_playback's
// play_url), loaded when that address is asked for: the home's stations
// (the parts of the online module's radio, docs/modules/online.md) or an
// address to type. A station chosen fills the address with its `url` and
// puts the station's `tune` before the step, so that the directory gives
// the address now and counts the listen. A scene's settings are sent
// together, so a scene's player gets the address the station had before.
import { t } from '../text/t';
import { partName } from '../text/names';
import { get, newId, type Node, type Path } from './doc';
import { allParts } from './home';
import { pick } from './pick';
import { doc, edit } from './state';

/** Whether the address was answered here: a station chosen, or nothing. */
export async function askStation(p: Path, title: string): Promise<boolean> {
  const st = allParts((q) => q.capabilities.some((c) => c.capability === 'radio_station'));
  if (!st.length) return false;
  const v = await pick<Node | null>({
    kind: 'list',
    title,
    items: [...st.map(({ device, part }) => ({ label: part.name || partName(device, part), data: { device: device.id, part: part.id } })), { label: t('control.play_address'), data: null }],
  });
  if (v === null) return false;
  if (v === undefined) return true;
  edit([...p, 'args', 'url'], { value: { ...v, capability: 'radio_station', value: 'url' } });
  const at = p.slice(0, -1);
  const list = [...get(doc.peek(), at)];
  const tune = { target: v, capability: 'radio_station', command: 'tune' };
  list.splice(p[p.length - 1] as number, 0, get(doc.peek(), p).do ? { id: newId(doc.peek(), 'tune'), do: 'command', ...tune } : tune);
  edit(at, list);
  return true;
}
