// A list written out to a file and brought in from one (docs/contracts/api.md,
// "Lists kept in HomeSM", "Assistants, chats and files"): the hub writes the
// file, as plain text for a shopping list or as iCalendar to-dos for a to-do
// list and a list of chores, and the browser saves it; a file chosen or text
// pasted is sent whole, and the hub adds what it reads as one change, never
// twice. The list follows on its topic, so nothing here reads it again.
import { ApiError, apiUrl, request } from '../../api/client';
import type { components } from '../../api/schema';
import type { ApiErrorCode } from '../../api/types';
import { lang } from '../../text/t';
import type { List } from '../api';

export type Format = 'text' | 'ical';
export type Imported = components['schemas']['ListImported'];

/** The largest file the hub brings in (`MAX_FILE`). */
export const MAX_FILE = 512 * 1024;
/** Items it reads from one file. */
export const MAX_ITEMS = 500;

/** The format a list is written out in unless another is chosen. */
export const formatOf = (l: Pick<List, 'kind'>): Format => (l.kind === 'shopping' ? 'text' : 'ical');

const enc = encodeURIComponent;

/** The file the hub writes, as text. */
export async function exported(id: string, format: Format): Promise<string> {
  let r: Response;
  try {
    r = await fetch(apiUrl(`/lists/${enc(id)}/export?format=${format}`), {
      credentials: 'same-origin',
      headers: { 'X-Requested-With': 'homesm', 'Accept-Language': lang.peek() },
    });
  } catch {
    throw new ApiError(0, 'network');
  }
  if (!r.ok) {
    const e = ((await r.json().catch(() => null)) as { error?: { code?: string; field?: string; message?: string } } | null)?.error;
    throw new ApiError(r.status, (e?.code ?? 'internal') as ApiErrorCode, e?.field, e?.message);
  }
  return r.text();
}

/** A name for the file: the list's, without what file systems refuse. */
export const fileName = (name: string, format: Format) =>
  `${name.replace(/[\\/:*?"<>|\u0000-\u001f]+/g, ' ').trim() || 'list'}.${format === 'text' ? 'txt' : 'ics'}`;

/** Saves the list as a file through the browser's download. */
export async function download(l: Pick<List, 'id' | 'name'>, format: Format) {
  const text = await exported(l.id, format);
  const blob = new Blob([text], { type: format === 'text' ? 'text/plain;charset=utf-8' : 'text/calendar;charset=utf-8' });
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = fileName(l.name, format);
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(a.href), 10_000);
}

/** Brings in a file's text: iCalendar or plain text, as the hub reads it. */
export const bringIn = (id: string, text: string) => request<Imported>('POST', `/lists/${enc(id)}/import`, { text });
