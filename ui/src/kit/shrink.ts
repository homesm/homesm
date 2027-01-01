// A photo made smaller on a canvas before it leaves the device: as its
// camera turned it, at most so many pixels on its longer side, on white (a
// PNG's clear parts stay light in a JPEG), and within so many bytes
// (encode.ts). A canvas writes only its own pixels, so nothing of the file's
// place or camera data goes along. Shared by chat's pictures (chat/remake.ts)
// and the pictures of the home screen (home/pictures.ts), both loaded later.
import { encodeUnder } from './encode';

/** The qualities tried in turn, best first, until the picture is within its bytes. */
export const QUALITIES = [0.86, 0.78, 0.7, 0.6, 0.5, 0.4, 0.3] as const;
/** A file larger than this is not read at all: no photo of a phone comes near it, and reading more would hold it whole in memory. */
export const FILE_MAX = 64 * 1024 * 1024;

/** Why a file gave no picture: it is no picture this browser can read, or it stays too big at every quality. */
export type NotMade = 'unreadable' | 'too_big';

/** The size a picture of `w` × `h` is drawn at so that its longer side is at most `side`; never larger than it is. */
export function fit(w: number, h: number, side: number): { width: number; height: number } {
  const k = Math.min(1, side / Math.max(w, h));
  return { width: Math.max(1, Math.round(w * k)), height: Math.max(1, Math.round(h * k)) };
}

/** Reads a photo, turned as its camera says; close it when done with it. */
export async function readPhoto(file: Blob): Promise<ImageBitmap | NotMade> {
  if (!file.size) return 'unreadable';
  if (file.size > FILE_MAX) return 'too_big';
  try {
    const img = await createImageBitmap(file, { imageOrientation: 'from-image' });
    if (img.width && img.height) return img;
    img.close();
  } catch {
    /* no picture this browser reads */
  }
  return 'unreadable';
}

/** The photo drawn anew at most `side` px on its longer side, written within `max` bytes. */
export async function drawn(img: ImageBitmap, side: number, max: number): Promise<{ blob: Blob; width: number; height: number } | null> {
  const { width, height } = fit(img.width, img.height, side);
  const c = document.createElement('canvas');
  c.width = width;
  c.height = height;
  const ctx = c.getContext('2d');
  if (!ctx) return null;
  ctx.fillStyle = '#fff';
  ctx.fillRect(0, 0, width, height);
  ctx.drawImage(img, 0, 0, width, height);
  const blob = await encodeUnder(c, max, QUALITIES);
  // The canvas lets its pixels go at once.
  c.width = 0;
  c.height = 0;
  return blob && { blob, width, height };
}
