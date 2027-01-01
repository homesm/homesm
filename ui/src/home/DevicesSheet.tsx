// The devices a status item or an alert counts, in a small sheet: each with
// what it says now and the way to its page; the lights that are on each with
// a switch, and "Turn all off". A chunk of its own, loaded with the first tap.
// The list is the one counted when it opened, so a light turned off here stays
// in it, to be turned on again.
import { Link } from 'wouter-preact';
import type { Place } from '../api/types';
import { isOn, OnOffSwitch } from '../controls/controls';
import { offlineText, valueText } from '../controls/values';
import { Icon } from '../kit/icons';
import { Dialog } from '../kit/dialog';
import { Button } from '../kit/kit';
import { groupCommand } from '../state/commands';
import { reading } from '../state/live';
import { may } from '../state/system';
import { DASH } from '../text/format';
import { partName } from '../text/names';
import { t } from '../text/t';
import { iconOf, trusted } from './model';
import type { Counted } from './Status';

export function DevicesSheet({ title, counted, place, onClose }: { title: string; counted: Counted[]; place?: Place; onClose: () => void }) {
  const lights = counted.length > 0 && counted.every((c) => c.capability === 'onoff');
  const offAll = lights && place && may('control', { place: place.id });
  // Lights turned off here stay listed; the title counts those on now.
  const on = lights ? counted.filter((c) => isOn(c).on).length : 0;
  return (
    <Dialog
      open
      onClose={onClose}
      title={!lights ? title : on ? t('home.lights_on', { count: on }) : t('cards.lights_off')}
      footer={
        offAll ? (
          <Button
            icon="power"
            onClick={() => {
              void groupCommand(place, 'light', 'onoff', 'turn_off', counted.map((c) => ({ device: c.device.id, part: c.part.id })), { value: 'on', data: false }, undefined, true);
              onClose();
            }}
          >
            {t('home.all_off')}
          </Button>
        ) : undefined
      }
    >
      <ul class="counted-list">
        {counted.map((c) => {
          const r = c.capability ? reading(c.device.id, c.part.id, c.capability, c.value).value : undefined;
          const says = !c.capability ? (c.device.left_at ? t('quality.left') : offlineText(c.device)) : trusted(r) ? valueText(c.capability, c.value, r!.data) : DASH;
          return (
            <li key={`${c.device.id}/${c.part.id}/${c.capability}`} class="counted-item">
              <Link href={`/device/${c.device.id}`} class="counted-row" onClick={onClose}>
                <Icon name={iconOf(c.device, c.part)} size={18} />
                <span class="grow">{partName(c.device, c.part)}</span>
                {!lights && <span class="muted num small">{says}</span>}
                <Icon name="right" size={16} />
              </Link>
              {lights && may('control', { device: c.device.id, place: c.device.place ?? undefined }) && <OnOffSwitch device={c.device} part={c.part} label={partName(c.device, c.part)} />}
            </li>
          );
        })}
      </ul>
    </Dialog>
  );
}
