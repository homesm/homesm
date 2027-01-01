// A camera's card, a chunk of its own loaded with the first one shown
// (docs/development/ui.md, "Cards"): its latest still over the whole card,
// its name and the still's age at the bottom, and what the camera reports
// ("Person", "Someone rang") at the top. The picture is renewed while the
// card is on the screen (camera/still.ts). A tap opens it large
// (camera/Sheet.tsx). A camera that does not answer keeps its last still, in
// grey, with its time; one with no still says why, calmly, under its icon.
import { useContext, useRef, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import type { Device, Part } from '../../api/types';
import { CameraSheet } from '../../camera/Sheet';
import { cameraPart, keepsPictures, mayLook, takesStills } from '../../camera/parts';
import { Age, useOnScreen, useReports, useStill } from '../../camera/still';
import { Icon } from '../../kit/icons';
import { cx } from '../../kit/kit';
import { partName } from '../../text/names';
import { t } from '../../text/t';
import { act, ActsOf, useLongPress } from '../act';
import { deviceIcon, deviceById } from '../model';
import { Frame, Gone, type CardProps } from './frame';
import '../../camera/camera.css';

export function CameraCard({ card }: CardProps<'camera'>) {
  const device = deviceById.value.get(card.device ?? '');
  // Drawn only while the screen is arranged (cards.ts): one who may not look through the camera gets no card and no gap.
  if (!device || !mayLook(device.id)) return <Gone name={card.name} text={t('camera.gone')} />;
  const name = card.name || device.name;
  // A camera of another home: its pictures stay there.
  if (keepsPictures(device)) return <Frame icon={deviceIcon(device)} name={name} state={t('camera.elsewhere')} tone="is-off" href={`/device/${device.id}`} />;
  const part = cameraPart(device, card.part);
  if (!part) return <Frame icon={deviceIcon(device)} name={name} state={t('camera.takes_none')} tone="is-off" href={`/device/${device.id}`} />;
  return <Camera device={device} part={part} name={card.name || (takesStills(device).length > 1 ? partName(device, part) : device.name)} key={`${device.id}/${part.id}`} />;
}

function Camera({ device, part, name }: { device: Device; part: Part; name: string }) {
  const [, go] = useLocation();
  const acts = useContext(ActsOf);
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const looking = useOnScreen(box);
  const { held, fresh } = useStill(device, part, looking);
  const says = useReports(device, part, () => looking && fresh());
  const { still, without } = held;
  const page = acts.open ?? `/device/${device.id}`;
  const lp = useLongPress(() => act(acts.hold, () => go(page), go, page));
  const tap = () => {
    if (acts.hold && lp.fired.current) return;
    act(acts.tap, () => setOpen(true), go, page);
  };
  return (
    <div class={cx('tile', 'card', still ? 'camera-card' : 'tile-sensor', still && !still.answering && 'is-grey', without && 'is-off')} ref={box}>
      {still ? (
        <button type="button" class="camera-open" {...(acts.hold ? lp.handlers : {})} onClick={tap}>
          <img class="camera-picture" src={still.url} alt="" draggable={false} />
          <span class="camera-foot">
            <span class="camera-name">{name}</span>
            {says && <span class="visually-hidden">{t(`camera.says_${says}`)}</span>}
            <span class="camera-age num">
              <Age still={still} />
            </span>
          </span>
        </button>
      ) : (
        <button type="button" class="tile-main" aria-busy={!without} {...(acts.hold ? lp.handlers : {})} onClick={tap}>
          <span class="tile-icon">
            <Icon name={deviceIcon(device)} size={22} />
          </span>
          <span class="tile-name">{name}</span>
          <span class="tile-state">{t(`camera.without_${without ?? 'coming'}`)}</span>
          {says && <span class="visually-hidden">{t(`camera.says_${says}`)}</span>}
        </button>
      )}
      {says && (
        <span class="camera-says" aria-hidden="true">
          {t(`camera.says_${says}`)}
        </span>
      )}
      {open && <CameraSheet device={device} part={part} onClose={() => setOpen(false)} />}
    </div>
  );
}
