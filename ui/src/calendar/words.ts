// How a calendar is named in sentences: its provider as people know it
// ("Google", "Outlook", "iCloud"), whose it is, and whether the person may
// set its owner's things (its owner, or for a home calendar one who may
// configure it).
import { may, people, session } from '../state/system';
import { t } from '../text/t';
import type { Calendar } from './api';

/** A provider's name, as people know it. */
export function providerOf(c: Calendar | undefined): string {
  const p = c?.account?.provider ?? c?.source;
  return p === 'google' ? 'Google' : p === 'microsoft' ? 'Outlook' : p === 'icloud' ? 'iCloud' : p === 'caldav' ? 'CalDAV' : p === 'link' ? t('cal.a_link') : p === 'holidays' ? t('cal.holidays') : 'HomeSM';
}

/** Whose a calendar is, in words: the person's name, or the home's. */
export const ownerName = (c: Calendar | undefined) => (c?.owner && c.owner !== 'home' ? (people.value?.find((p) => p.id === c.owner)?.name ?? t('cause.someone')) : t('cal.the_home'));

/** Whether the person may set a calendar's owner's things: its owner, or for a home calendar one who may configure it. */
export const ownsIt = (c: Calendar | undefined) => !!c && (c.owner && c.owner !== 'home' ? c.owner === session.value?.person.id : may('configure', { device: c.id }));
