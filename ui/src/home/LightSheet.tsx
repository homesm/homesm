// The sheet a light opens from its tile: on and off, brightness, white,
// colour, effects and the scenes the device keeps, with the way to its page.
import type { Device, Part } from '../api/types';
import { Dialog } from '../kit/dialog';
import { LinkButton } from '../kit/kit';
import { OnOffSwitch, OutcomeMark } from '../controls/controls';
import { PartControls } from '../controls/more';
import { has, partKind } from './model';
import { capName, partName } from '../text/names';
import { t } from '../text/t';

export function LightSheet({ device, part, onClose }: { device: Device; part: Part; onClose: () => void }) {
  const name = partName(device, part);
  return (
    <Dialog
      open
      onClose={onClose}
      title={name}
      footer={
        <LinkButton href={`/device/${device.id}`} icon="right">
          {t('tile.all_details')}
        </LinkButton>
      }
    >
      {has(part, 'onoff') && (
        <div class="switch-row">
          <span class="switch-row-label">{partKind(device, part) === 'light' ? t('control.light') : capName('onoff')}</span>
          <span class="cluster">
            <OutcomeMark device={device} part={part} />
            <OnOffSwitch device={device} part={part} label={name} />
          </span>
        </div>
      )}
      <PartControls device={device} part={part} control />
    </Dialog>
  );
}
