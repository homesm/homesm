// Devices: every device of the home, found by name, by room (the first
// view), by type, in one list or as tiles, each with its room and how it is
// connected, a mark when a firmware update is waiting or runs, and the way
// to add one. The view is kept in this browser. A device built into another
// (a gateway's radio) is on that one's page; a search finds it.
import { signal } from '@preact/signals';
import { useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import type { Device } from '../api/types';
import { Icon } from '../kit/icons';
import { Card, Empty, LinkButton, PageHead, Pill, Segmented, TextField } from '../kit/kit';
import { deviceIcon } from '../home/model';
import { placeWords } from './placeWords';
import { devices, useTopics } from '../state/live';
import { may } from '../state/system';
import { compare } from '../text/format';
import { deviceName, kindName } from '../text/names';
import { OTHER_HOMES, homeName } from '../state/homes';
import { offlineText, unreachable } from '../controls/values';
import { t } from '../text/t';
import { deviceNetwork, howName, netName, wayOf } from './add/connect';
import { UpdateMark } from './firmware';
import '../styles/pages.css';

/** How a device is connected, in words: its network, or its module's way. */
export function connectedBy(d: Device): string | undefined {
  const n = deviceNetwork(d);
  if (n) return netName(n);
  const how = wayOf(d);
  return how && howName(how);
}

type View = 'room' | 'kind' | 'list' | 'tiles';
const VIEWS: View[] = ['room', 'kind', 'list', 'tiles'];
const VIEW_KEY = 'homesm.devices.view';

function readView(): View {
  try {
    const v = localStorage.getItem(VIEW_KEY);
    return VIEWS.includes(v as View) ? (v as View) : 'room';
  } catch {
    return 'room';
  }
}

/** The view last chosen in this browser; by room at first. */
const view = signal<View>(readView());

function setView(v: View) {
  view.value = v;
  try {
    localStorage.setItem(VIEW_KEY, v);
  } catch {
    /* storage may be off */
  }
}

interface Shown {
  d: Device;
  /** Its floor and room, the whole home, or the home it is shown from; empty without a room. */
  room: string;
}

function DeviceRow({ d, sub }: { d: Device; sub: string }) {
  return (
    <Link href={`/device/${d.id}`} class="row row-link">
      <span class="row-icon">
        <Icon name={deviceIcon(d)} size={18} />
      </span>
      <span class="row-text">
        <span class="row-title">{deviceName(d)}</span>
        {sub && <span class="row-sub">{sub}</span>}
      </span>
      <UpdateMark device={d} />
      {unreachable(d) && <Pill tone="warn">{offlineText(d)}</Pill>}
      <Icon name="right" size={16} class="row-chevron" />
    </Link>
  );
}

function subOf({ d, room }: Shown, withRoom: boolean): string {
  return [withRoom && (room || t('device.no_room')), d.module !== OTHER_HOMES && connectedBy(d)].filter(Boolean).join(' · ');
}

/** Groups in their order: those without a room first, as they wait for one. */
function grouped(list: Shown[], by: (s: Shown) => string): [string, Shown[]][] {
  const m = new Map<string, Shown[]>();
  for (const s of list) {
    const k = by(s);
    if (!m.has(k)) m.set(k, []);
    m.get(k)!.push(s);
  }
  return [...m.entries()].sort((a, b) => (a[0] === '' ? -1 : b[0] === '' ? 1 : compare(a[0], b[0])));
}

function Groups({ groups, withRoom, empty }: { groups: [string, Shown[]][]; withRoom: boolean; empty: string }) {
  return (
    <div class="device-groups">
      {groups.map(([name, items]) => (
        <section class="device-group" key={name}>
          <h2 class="device-group-title">
            {name || empty}
            <span class="device-group-count">{items.length}</span>
          </h2>
          <div class="list">
            {items.map((s) => (
              <DeviceRow d={s.d} sub={subOf(s, withRoom)} key={s.d.id} />
            ))}
          </div>
        </section>
      ))}
    </div>
  );
}

function Tiles({ list }: { list: Shown[] }) {
  return (
    <div class="device-tiles">
      {list.map(({ d, room }) => (
        <Link href={`/device/${d.id}`} class={`device-tile${unreachable(d) ? ' is-off' : ''}`} key={d.id}>
          <span class="row-icon">
            <Icon name={deviceIcon(d)} size={20} />
          </span>
          <span class="device-tile-name">{deviceName(d)}</span>
          <span class="device-tile-sub">{room || t('device.no_room')}</span>
          <span class="device-tile-marks">
            <UpdateMark device={d} />
            {unreachable(d) && <Pill tone="warn">{offlineText(d)}</Pill>}
          </span>
        </Link>
      ))}
    </div>
  );
}

export function DevicesPage() {
  useTopics('devices', 'places', 'modules');
  const [q, setQ] = useState('');
  const list = devices.value;
  const wanted = q.trim().toLocaleLowerCase();
  const v = view.value;
  const shown: Shown[] = (list ?? [])
    // A device built into another is on that one's page; a search finds it.
    .filter((d) => (wanted ? deviceName(d).toLocaleLowerCase().includes(wanted) : !d.part_of))
    // A device shown from another home is grouped by that home: it has no room here.
    .map((d) => ({ d, room: d.module === OTHER_HOMES ? t('homes.from', { home: homeName(d.network) }) : placeWords(d.place) }))
    .sort((a, b) => compare(deviceName(a.d), deviceName(b.d)));
  return (
    <div class="page">
      <PageHead
        title={t('devices.title')}
        actions={
          <>
            <LinkButton href="/settings/networks" icon="layers" size="sm">
              {t('nav.networks')}
            </LinkButton>
            {may('configure') && (
              <LinkButton href="/add" icon="plus" variant="primary" size="sm">
                {t('add.title')}
              </LinkButton>
            )}
          </>
        }
      />
      {!list ? (
        <div aria-busy="true" />
      ) : !list.length ? (
        <Empty icon="plug" title={t('devices.none')} action={may('configure') && <LinkButton href="/add">{t('add.title')}</LinkButton>} />
      ) : (
        <Card>
          <div class="devices-tools">
            <TextField label={t('devices.find')} value={q} onValue={setQ} type="search" />
            <Segmented
              label={t('devices.show')}
              value={v}
              options={[
                { value: 'room', label: t('devices.by_room'), icon: 'room' },
                { value: 'kind', label: t('devices.by_kind'), icon: 'layers' },
                { value: 'list', label: t('devices.as_list'), icon: 'list' },
                { value: 'tiles', label: t('devices.as_tiles'), icon: 'grid' },
              ]}
              onChange={setView}
            />
          </div>
          {!shown.length ? (
            <p class="muted small">{t('devices.no_match')}</p>
          ) : v === 'room' ? (
            <Groups groups={grouped(shown, (s) => s.room)} withRoom={false} empty={t('device.no_room')} />
          ) : v === 'kind' ? (
            <Groups groups={grouped(shown, (s) => kindName(s.d.kind || 'other', true))} withRoom empty={kindName('other', true)} />
          ) : v === 'tiles' ? (
            <Tiles list={shown} />
          ) : (
            <div class="list">
              {shown.map((s) => (
                <DeviceRow d={s.d} sub={subOf(s, true)} key={s.d.id} />
              ))}
            </div>
          )}
        </Card>
      )}
    </div>
  );
}
