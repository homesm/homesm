// A camera's picture large, opened by a tap on its card: the still renewed
// while it is looked at, its age, "New picture", and below it the other
// cameras this person may see, each with its latest still; a tap shows that
// one large. A camera on a battery is asked when it is opened and when
// "New picture" is pressed, never by the clock. On a wall panel the cameras
// its own screen does not show are left out: the core refuses them.
import { useEffect, useRef, useState } from 'preact/hooks';
import type { Device, Part } from '../api/types';
import { deviceIcon } from '../home/model';
import { Dialog } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button, cx, LinkButton } from '../kit/kit';
import { devices } from '../state/live';
import { compare } from '../text/format';
import { partName } from '../text/names';
import { t } from '../text/t';
import { cameraParts, everyOf, onBattery } from './parts';
import { Age, useOnScreen, useReports, useStill } from './still';

interface Shown {
  device: Device;
  part: Part;
}

/** Every camera of this home the person may look through, by name; at most as many as the core keeps stills of. */
function cameras(): Shown[] {
  return (devices.value ?? [])
    .filter((d) => !d.hidden)
    .sort((a, b) => compare(a.name, b.name))
    .flatMap((device) => cameraParts(device).map((part) => ({ device, part })))
    .slice(0, 16);
}

const nameOf = ({ device, part }: Shown) => (cameraParts(device).length > 1 ? partName(device, part) : device.name);
const keyOf = ({ device, part }: Shown) => `${device.id}/${part.id}`;

export function CameraSheet({ device, part, onClose }: Shown & { onClose: () => void }) {
  const [key, setKey] = useState(keyOf({ device, part }));
  const all = cameras();
  const shown = all.find((x) => keyOf(x) === key) ?? { device, part };
  return (
    <Dialog
      open
      onClose={onClose}
      size="lg"
      title={nameOf(shown)}
      footer={
        <LinkButton href={`/device/${shown.device.id}`} icon="right">
          {t('tile.all_details')}
        </LinkButton>
      }
    >
      <Large {...shown} key={keyOf(shown)} />
      {all.length > 1 && (
        <ul class="camera-others" aria-label={t('camera.others')}>
          {all.map((x) => (
            <Thumb {...x} on={keyOf(x) === keyOf(shown)} onPick={() => setKey(keyOf(x))} key={keyOf(x)} />
          ))}
        </ul>
      )}
    </Dialog>
  );
}

function Large({ device, part }: Shown) {
  const box = useRef<HTMLDivElement>(null);
  const looking = useOnScreen(box);
  const { held, busy, fresh } = useStill(device, part, looking);
  const says = useReports(device, part, () => looking && fresh());
  const battery = onBattery(device);
  // Opened by a person: a camera on a battery is asked now, for the clock never asks it.
  useEffect(() => {
    if (battery) fresh();
  }, []);
  const { still, without } = held;
  return (
    <>
      <div class="camera-line">
        <p class="muted">
          {still && (
            <span class="num">
              <Age still={still} />
            </span>
          )}
          {still?.answering !== false && without !== 'silent' && without !== 'unfit' && without !== 'hidden' && (
            <>
              {still && ' · '}
              {battery ? t('camera.on_battery') : t('camera.every', { count: everyOf(part) / 1000 })}
            </>
          )}
        </p>
        <Button variant="primary" busy={busy} disabled={without === 'unfit' || without === 'hidden'} onClick={fresh}>
          {t('camera.new')}
        </Button>
      </div>
      <div class={cx('camera-large', still && !still.answering && 'is-grey')} ref={box}>
        {still ? (
          <img class="camera-picture" src={still.url} alt={t('camera.picture_of', { name: nameOf({ device, part }) })} />
        ) : (
          <p class="camera-without" role="status">
            <Icon name={deviceIcon(device)} size={32} />
            {t(`camera.without_${busy || !without ? 'coming' : without}`)}
          </p>
        )}
        {says && <span class="camera-says">{t(`camera.says_${says}`)}</span>}
      </div>
    </>
  );
}

/** One of the cameras below: its latest still, read once as the sheet opens; it is renewed when it is the large one, or on a card. */
function Thumb({ device, part, on, onPick }: Shown & { on: boolean; onPick: () => void }) {
  const [once, setOnce] = useState(true);
  const { held } = useStill(device, part, once);
  const { still, without } = held;
  useEffect(() => {
    if (still || without) setOnce(false);
  }, [!!still, without]);
  // Not on this wall panel's screen.
  if (without === 'hidden') return null;
  return (
    <li>
      <button type="button" class={cx('camera-thumb', on && 'is-on', still && !still.answering && 'is-grey')} aria-current={on || undefined} onClick={onPick}>
        {still ? <img class="camera-picture" src={still.url} alt="" draggable={false} /> : <Icon name={deviceIcon(device)} size={22} />}
        <span class="camera-name">{nameOf({ device, part })}</span>
      </button>
    </li>
  );
}
