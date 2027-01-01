// What a picture made anew on a canvas is sent as: WebP, or JPEG where the
// browser writes no WebP (it then gives PNG for the type it does not know),
// at the first of the qualities that keeps it within its bytes. A canvas
// writes only its own pixels: nothing of the original file's place or camera
// data is in what it gives. Shared by a person's picture (people/
// PictureEditor.tsx) and the photos made smaller for chat and the home screen
// (shrink.ts), all loaded later, never with the first load.

/** The canvas as a WebP or JPEG of at most `max` bytes, trying each quality in turn; null when none is small enough or the canvas gives nothing. */
export async function encodeUnder(c: HTMLCanvasElement, max: number, qualities: readonly number[]): Promise<Blob | null> {
  const as = (type: string, q: number) => new Promise<Blob | null>((ok) => c.toBlob(ok, type, q));
  for (const q of qualities) {
    let b = await as('image/webp', q);
    if (!b || b.type !== 'image/webp') b = await as('image/jpeg', q);
    if (b && b.size <= max) return b;
  }
  return null;
}
