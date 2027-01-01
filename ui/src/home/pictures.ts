// A picture for the home's screens (`POST /screen/pictures`) or a photo for
// its wall panels (`POST /panels/photos`): made smaller on the device first
// (kit/shrink.ts), so nothing of the file's place or camera data leaves it,
// then kept once by the home and named by its id.
import { api } from '../api/client';
import { drawn, readPhoto } from '../kit/shrink';
import { t } from '../text/t';

/** Its longer side at most, in pixels: a large screen's width. */
const SIDE = 1920;
/** Its bytes at most (the contract's 512 KiB). */
const MAX = 512 * 1024;

/** A photo as it is sent, or an error that says in words why there is none. */
export async function smaller(file: Blob): Promise<Blob> {
  const img = await readPhoto(file);
  if (typeof img === 'string') throw new Error(t(img === 'too_big' ? 'picture.too_big' : 'picture.unreadable'));
  try {
    const made = await drawn(img, SIDE, MAX);
    if (!made) throw new Error(t('picture.too_big'));
    return made.blob;
  } finally {
    img.close();
  }
}

/** Sends a photo for a screen; answers its id, or throws an error that says why in words. */
export const addPicture = async (file: Blob): Promise<string> => (await api.addScreenPicture(await smaller(file))).picture;
