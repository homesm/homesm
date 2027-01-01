// Where a device is, in words, for the device pages and lists.
import { homePlace, placePath } from '../home/model';
import { t } from '../text/t';

/** Its floor and room, or the whole home; nothing while it has no place. */
export const placeWords = (id: string | undefined): string => (id && id === homePlace.value?.id ? t('device.whole_home') : placePath(id).map((p) => p.name).join(' › '));
