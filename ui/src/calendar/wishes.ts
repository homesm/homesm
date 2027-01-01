// A child's four wishes for the Kids view (docs/contracts/api.md, "Calendars"),
// shared by the Kids view and the person's page, and loaded with them.
import { request } from '../api/client';
import { t } from '../text/t';
import { type Wish, type Wishes, type WishTo, query } from './api';

export const MAX_WISH_TEXT = 30;

/** A child's wishes until their parents choose four: the first four of the Kids view's usual ones. */
const USUAL_WISHES = [
  ['🦁', 'zoo'],
  ['🍕', 'pizza'],
  ['🎬', 'film'],
  ['🏊', 'swim'],
] as const;
/** The usual four wishes, in the reader's language. */
export const usualWishes = (): Wish[] => USUAL_WISHES.map(([icon, k]) => ({ icon, text: t(`kids.wish_${k}`) }));

const enc = encodeURIComponent;

export const wish = {
  /** A person's four wishes in the Kids view; without `wishes`, the usual four. */
  read: (person: string) => request<Wishes>('GET', `/people/${enc(person)}/wishes`),
  save: (person: string, wishes: Wish[]) => request<Wishes>('PUT', `/people/${enc(person)}/wishes`, { wishes }),
  usualAgain: (person: string) => request<void>('DELETE', `/people/${enc(person)}/wishes`),
  /** Whom a wish to a calendar would go to now, from the child `who` on a wall panel: as sending it would answer. */
  to: (calendar: string, who?: string) => request<WishTo>('GET', `/calendar/wish${query({ calendar, who })}`),
};
