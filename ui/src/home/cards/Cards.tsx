// The cards beyond a device's tile, a chunk loaded with the first one shown:
// a room at a glance, a group of one kind switched as one, a value with its
// history, a gauge, a forecast by hours or days, a routine or scene button,
// a player, a thermostat, a list and a heading or a note. Each draws itself
// at its size from the live values, with the controls the size has room
// for, and says nothing it cannot trust.
import { Icon } from '../../kit/icons';
import { OutcomeMark } from '../../controls/controls';
import { qualityText, unreachable } from '../../controls/values';
import { mediaActions, mediaText, Setpoint, thermostatText, VolumeControls } from '../../controls/more';
import { reading } from '../../state/live';
import { shown } from '../../state/commands';
import { may } from '../../state/system';
import { partName } from '../../text/names';
import { t } from '../../text/t';
import { sizeOf, type Card, type Where } from '../cards';
import { capOf, has } from '../model';
import type { TileSpec } from '../model';
import { Frame, Gone, partFor, type CardProps } from './frame';
import { GaugeCard, GraphCard } from './graph';
import { ForecastCard } from './forecast';
import { ButtonCard, GroupCard, ListCard, ModeChips, RoomCard } from './more';
import { FilterCard } from './filter';
import './cards.css';

function MediaCard({ card, size }: CardProps<'media'>) {
  const p = partFor(card, 'media_playback');
  if (!p) return <Gone name={card.name} />;
  const { device, part } = p;
  const offline = unreachable(device);
  const playing = shown(device.id, part.id, 'media_playback', 'state').data === 'playing';
  const control = may('control', { device: device.id });
  const volume = card.options?.volume !== false && has(part, 'volume') && size !== 'small';
  return (
    <Frame
      icon="speaker"
      name={card.name || partName(device, part)}
      state={offline ? t('quality.offline') : mediaText(p)}
      tone={offline ? 'is-off' : playing && 'is-active'}
      href={`/device/${device.id}`}
      corner={<OutcomeMark device={device} part={part} />}
      class="card-media"
    >
      {!offline && control && (
        <div class="card-controls">
          <div class="tile-actions">
            {mediaActions(p).map((a) => (
              <button type="button" class="tile-act" key={a.label} aria-label={a.label} title={a.label} onClick={a.run}>
                <Icon name={a.icon} size={18} />
              </button>
            ))}
          </div>
          {volume && <VolumeControls {...p} />}
        </div>
      )}
    </Frame>
  );
}

function ThermostatCard({ card, size }: CardProps<'thermostat'>) {
  const p = partFor(card, 'thermostat');
  if (!p) return <Gone name={card.name} />;
  const { device, part } = p;
  const offline = unreachable(device);
  const action = shown(device.id, part.id, 'thermostat', 'action').data;
  const measured = has(part, 'temperature_measurement') ? reading(device.id, part.id, 'temperature_measurement', 'temperature').value : undefined;
  const control = may('control', { device: device.id });
  const modes = card.options?.modes !== false && size !== 'small' && !!capOf(part, 'thermostat');
  return (
    <Frame
      icon="thermo"
      name={card.name || partName(device, part)}
      state={offline ? qualityText(measured, device) ?? t('quality.offline') : thermostatText(p) || t('value.none')}
      tone={offline ? 'is-off' : action === 'heating' ? 'is-heating' : action === 'cooling' && 'is-cooling'}
      href={`/device/${device.id}`}
      corner={<OutcomeMark device={device} part={part} />}
      class="tile-thermostat card-thermostat"
    >
      {!offline && control && (
        <div class="card-controls">
          <Setpoint {...p} big={size === 'large' || size === 'full'} />
          {modes && <ModeChips {...p} />}
        </div>
      )}
    </Frame>
  );
}

function TextCard({ card }: CardProps<'text'>) {
  const heading = card.options.style === 'heading';
  return heading ? (
    <h3 class="card-heading">{card.options.text}</h3>
  ) : (
    <div class="card-note">
      {card.name && <p class="card-note-title">{card.name}</p>}
      <p>{card.options.text}</p>
    </div>
  );
}

/** Any card but a device's tile. */
export function OtherCard({ card, spec, where }: { card: Card; spec?: TileSpec; where?: Where }) {
  void spec;
  const size = sizeOf(card);
  switch (card.type) {
    case 'room':
      return <RoomCard card={card} size={size} where={where} />;
    case 'group':
      return <GroupCard card={card} size={size} where={where} />;
    case 'graph':
      return <GraphCard card={card} size={size} />;
    case 'gauge':
      return <GaugeCard card={card} size={size} />;
    case 'forecast':
      return <ForecastCard card={card} size={size} />;
    case 'button':
      return <ButtonCard card={card} size={size} />;
    case 'media':
      return <MediaCard card={card} size={size} />;
    case 'thermostat':
      return <ThermostatCard card={card} size={size} />;
    case 'list':
      return <ListCard card={card} size={size} />;
    case 'text':
      return <TextCard card={card} size={size} />;
    case 'filter':
      return <FilterCard card={card} size={size} where={where} />;
    default:
      return <Gone name={card.name} />;
  }
}
