// A QR code drawn by the core (`POST /qr`), for the few dialogs that show one: loaded with them.
import { ApiError, type ErrorShape } from './client';

/** The code of a text as an object URL for an image (revoke it when done). */
export async function qrOf(text: string): Promise<string> {
  let r: Response;
  try {
    r = await fetch('/api/v1/qr', {
      method: 'POST',
      credentials: 'same-origin',
      headers: { 'X-Requested-With': 'homesm', 'Content-Type': 'application/json' },
      body: JSON.stringify({ text }),
    });
  } catch {
    throw new ApiError(0, 'network');
  }
  if (!r.ok) {
    const data = (await r.json().catch(() => null)) as ErrorShape | null;
    throw new ApiError(r.status, data?.error?.code ?? 'internal', data?.error?.field, data?.error?.message);
  }
  return URL.createObjectURL(await r.blob());
}
