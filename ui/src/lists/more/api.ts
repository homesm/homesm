// More options' part of the lists' API (docs/contracts/api.md, "More
// options"): an item's steps (read with the item), its photo (a picture the
// page makes, served at its version), a list's stores, saved views, rewards
// and the claims of them, and templates, kept with a list and used to fill
// one. Each of a list's parts comes back as the list without its items, as
// the topic `list:<id>` sends it.
import { api, request } from '../../api/client';
import type { components } from '../../api/schema';
import { panel } from '../../state/panel';
import type { Item, List } from '../api';

export type Store = components['schemas']['ListStore'];
export type View = components['schemas']['ListView'];
export type Window = components['schemas']['ListWindow'];
export type Reward = components['schemas']['ListReward'];
export type Claim = components['schemas']['ListClaim'];
export type Step = components['schemas']['ListStep'];
export type Template = components['schemas']['ListTemplate'];
export type TemplateItem = components['schemas']['ListTemplateItem'];
export type TemplateSummary = components['schemas']['ListTemplateSummary'];
export type Every = components['schemas']['ListRotate']['every'];
type StoreNew = components['schemas']['ListStoresChange']['stores'][number];
type ViewNew = components['schemas']['ListViewsChange']['views'][number];
type RewardNew = components['schemas']['ListRewardsChange']['rewards'][number];
type Filled = components['schemas']['ListFilled'];
export type ItemOne = components['schemas']['ListItemOne'];

const enc = encodeURIComponent;
export const more = {
  one: (id: string, item: string) => request<ItemOne>('GET', `/lists/${enc(id)}/items/${enc(item)}`),
  photo: (id: string, item: string, picture: Blob) => api.setItemPhoto<Item>(id, item, picture),
  unphoto: (id: string, item: string) => request<Item>('DELETE', `/lists/${enc(id)}/items/${enc(item)}/photo`),
  stores: (id: string, stores: StoreNew[]) => request<List>('PUT', `/lists/${enc(id)}/stores`, { stores }),
  views: (id: string, views: ViewNew[]) => request<List>('PUT', `/lists/${enc(id)}/views`, { views }),
  rewards: (id: string, rewards: RewardNew[]) => request<List>('PUT', `/lists/${enc(id)}/rewards`, { rewards }),
  /** Asks for a reward: for the person signed in, or on a wall panel for the person chosen. */
  claim: (id: string, reward: string, who?: string) => request<List>('POST', `/lists/${enc(id)}/rewards/${enc(reward)}/claim`, who && panel.value ? { who } : {}),
  answer: (id: string, claim: string, approve: boolean) => request<List>('POST', `/lists/${enc(id)}/claims/${enc(claim)}`, { approve }),
  templates: () => request<TemplateSummary[]>('GET', '/lists/templates'),
  template: (id: string, tp: string) => request<Template>('GET', `/lists/${enc(id)}/templates/${enc(tp)}`),
  keep: (id: string, b: { name: string; items: TemplateItem[] }) => request<Template>('POST', `/lists/${enc(id)}/templates`, b),
  rename: (id: string, tp: string, b: { name: string; items: TemplateItem[] }) => request<Template>('PUT', `/lists/${enc(id)}/templates/${enc(tp)}`, b),
  drop: (id: string, tp: string) => request<void>('DELETE', `/lists/${enc(id)}/templates/${enc(tp)}`),
  fill: (id: string, b: { list?: string; template?: string; items?: TemplateItem[] }) => request<Filled>('POST', `/lists/${enc(id)}/fill`, b),
};

export const photoUrl = (list: string, it: Item) => (it.photo ? api.itemPhotoUrl(list, it.id, it.photo) : '');

/** An item as a template keeps it: what an item added from it gets. */
export function asTemplateItem(it: Item): TemplateItem {
  return {
    text: it.text,
    ...(it.quantity ? { quantity: it.quantity } : {}),
    ...(it.section ? { section: it.section } : {}),
    ...(it.tags?.length ? { tags: it.tags } : {}),
    ...(it.important ? { important: true } : {}),
    ...(it.icon ? { icon: it.icon } : {}),
    ...(it.part ? { part: it.part } : {}),
    ...(it.stars ? { stars: it.stars } : {}),
    ...(it.price !== undefined ? { price: it.price } : {}),
  };
}
