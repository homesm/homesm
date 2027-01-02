// The shopping list's part of the API (docs/contracts/api.md, "A shopping
// list"): an item's quantity, section and whom it is for come with the item;
// a list's sections are set as a whole (PUT /lists/{id}/sections), the trip
// to the shops started and ended (/lists/{id}/trip). Both come back on the
// topic `list:<id>` as the list without its items.
import { request } from '../../api/client';
import type { components } from '../../api/schema';
import { panel } from '../../state/panel';
import { t } from '../../text/t';
import type { Item, List } from '../api';

export type Section = components['schemas']['ListSection'];
export type SectionIcon = components['schemas']['ListSectionIcon'];
export type Trip = components['schemas']['ListTrip'];
export type SectionNew = components['schemas']['ListSectionsChange']['sections'][number];
type ItemNew = components['schemas']['ListItemNew'];

const enc = encodeURIComponent;
export const shop = {
  /** Adds an item with its quantity, section and people; on a wall panel the hub knows, as the panel's. */
  add: (id: string, b: ItemNew) => request<Item>('POST', `/lists/${enc(id)}/items`, { ...b, ...(panel.value?.id ? { by: panel.value.id } : {}) }),
  sections: (id: string, sections: SectionNew[]) => request<List>('PUT', `/lists/${enc(id)}/sections`, { sections }),
  /** Starts a trip; with a store (More options), the list follows its order; with `family` (an event's "I'm going shopping"), everyone who lives in the home and sees the list hears of it. */
  go: (id: string, tell: string[], store?: string, family?: boolean) => request<List>('POST', `/lists/${enc(id)}/trip`, { tell, ...(store ? { store } : {}), ...(family ? { family } : {}) }),
  back: (id: string) => request<List>('DELETE', `/lists/${enc(id)}/trip`),
};

/** The usual sections, as the core gives a list that has not changed them. */
export const USUAL = ['produce', 'bakery', 'meat', 'dairy', 'frozen', 'pantry', 'sweets', 'drinks', 'household', 'care', 'baby', 'pets'] as const;
export type Usual = (typeof USUAL)[number];
export const isUsual = (id: string): id is Usual => (USUAL as readonly string[]).includes(id);
const LOOK: Record<Usual, [SectionIcon, Section['color']]> = {
  produce: ['produce', 'green'],
  bakery: ['bread', 'amber'],
  meat: ['meat', 'red'],
  dairy: ['milk', 'blue'],
  frozen: ['snow', 'teal'],
  pantry: ['jar', 'orange'],
  sweets: ['candy', 'brown'],
  drinks: ['bottle', 'indigo'],
  household: ['spray', 'violet'],
  care: ['pump', 'slate'],
  baby: ['baby', 'pink'],
  pets: ['paw', 'olive'],
};
/** The usual sections with their icons and colours, as the core gives them. */
export const usualSections = (): Section[] => USUAL.map((id) => ({ id, icon: LOOK[id][0], color: LOOK[id][1] }));

/** A section's name: its own, else the usual one's in the reader's language. */
export const sectionName = (s: Pick<Section, 'id' | 'name'>) => s.name || (isUsual(s.id) ? t(`shop.section.${s.id}`) : s.id);

export const ICONS: SectionIcon[] = ['produce', 'bread', 'meat', 'fish', 'milk', 'egg', 'snow', 'jar', 'candy', 'bottle', 'coffee', 'wine', 'spray', 'pump', 'baby', 'paw', 'flower', 'gift', 'tag', 'cart'];
export const COLOURS = ['green', 'teal', 'blue', 'indigo', 'violet', 'pink', 'red', 'orange', 'amber', 'olive', 'brown', 'slate'] as const;
