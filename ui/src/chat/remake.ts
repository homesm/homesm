// A person's picture for a message, made anew on a canvas before anything
// leaves the device (docs/contracts/api.md, "Pictures"): the photo
// as its camera turned it, at most 1,600 px on its longer side, written again
// as WebP (JPEG where the browser writes no WebP) at a lower quality each time
// until it is at most 512 KiB; and its small form the same way, at most
// 16 KiB, which `POST /chat/pictures` takes beside it. The canvas writes only
// its own pixels, so the file's place and camera data never leave the device;
// the original bytes are read once, here, and never sent (kit/shrink.ts).
import { drawn, readPhoto, type NotMade } from '../kit/shrink';

export type { NotMade };

/** The longer side of a picture from a person, in pixels (the contract's 1,600). */
export const PICTURE_SIDE = 1600;
/** Its bytes at most (the contract's 512 KiB). */
export const PICTURE_MAX = 512 * 1024;
/** The longer side of its small form: drawn at most 20rem wide in a conversation, so 320 px stays sharp at 1× and soft at 2×, within its bytes. */
export const SMALL_SIDE = 320;
/** Its small form's bytes at most (the contract's 16 KiB). */
export const SMALL_MAX = 16 * 1024;

/** A picture made anew: the picture, its small form and the picture's size in pixels. */
export interface Made {
  picture: Blob;
  small: Blob;
  width: number;
  height: number;
}

/** Makes the picture and its small form from a file the person chose or took. */
export async function remake(file: Blob): Promise<Made | NotMade> {
  const img = await readPhoto(file);
  if (typeof img === 'string') return img;
  try {
    const big = await drawn(img, PICTURE_SIDE, PICTURE_MAX);
    const small = big && (await drawn(img, SMALL_SIDE, SMALL_MAX));
    if (!big || !small) return 'too_big';
    return { picture: big.blob, small: small.blob, width: big.width, height: big.height };
  } finally {
    img.close();
  }
}
