// The types of card with their icons: the gallery's list, and the drawing of
// a page made by others.
import type { IconName } from '../../kit/icons';
import type { CardType } from '../cards';

export const TYPES: { type: CardType; icon: IconName }[] = [
  { type: 'device', icon: 'light' },
  { type: 'room', icon: 'room' },
  { type: 'group', icon: 'power' },
  { type: 'graph', icon: 'chart' },
  { type: 'gauge', icon: 'meter' },
  { type: 'forecast', icon: 'cloudsun' },
  { type: 'button', icon: 'play' },
  { type: 'media', icon: 'speaker' },
  { type: 'thermostat', icon: 'thermo' },
  { type: 'list', icon: 'list' },
  { type: 'text', icon: 'text' },
  // At a glance.
  { type: 'energy', icon: 'meter' },
  { type: 'clock', icon: 'clock' },
  { type: 'activity', icon: 'history' },
  // Lists: what is due today across them, a list of chores by person.
  { type: 'today', icon: 'calendar' },
  { type: 'chores', icon: 'sparkles' },
  { type: 'radar', icon: 'rain' },
  { type: 'map', icon: 'map' },
  // Next up in the calendars.
  { type: 'agenda', icon: 'calendar' },
  { type: 'camera', icon: 'eye' },
  { type: 'plan', icon: 'plan' },
  // Of one's own: a photo to place things on, a web page, what others made.
  { type: 'picture', icon: 'picture' },
  { type: 'web', icon: 'globe' },
  { type: 'marketplace', icon: 'cart' },
];
/** A conversation of chat: offered only where chatOffered() says. */
export const CHAT_TYPE: { type: CardType; icon: IconName }[] = [{ type: 'chat', icon: 'chat' }];
/** Types the gallery has only with "More options" on. */
export const MORE_TYPES: { type: CardType; icon: IconName }[] = [{ type: 'filter', icon: 'filter' }];

const ICONS = new Map([...TYPES, ...CHAT_TYPE, ...MORE_TYPES].map((x) => [x.type, x.icon]));
export const typeIcon = (type: CardType): IconName => ICONS.get(type) ?? 'cards';
