// Moving a home (docs/contracts/api.md, "Moving a home"): its package,
// bringing one in, removing one that moved to another hub, restoring one
// home, or everything, from a backup file. Only Settings › Backups and
// Settings › Homes use these, so they load with those pages.
import { ApiError, errorOf, passDoor, request } from './client';
import type { BackupHomes, HomeImport, HomeImportRun, HomeRestore, MoveAway, Operation } from './types';

const id = encodeURIComponent;

/** Sends a file as it is, and reads the answer as the API's other answers. */
const send = <T>(path: string, file: Blob, type: string) => passDoor('POST', path, () => sendFile<T>(path, file, type));
async function sendFile<T>(path: string, file: Blob, type: string): Promise<T> {
  let r: Response;
  try {
    r = await fetch(`/api/v1${path}`, { method: 'POST', credentials: 'same-origin', headers: { 'X-Requested-With': 'homesm', 'Content-Type': type }, body: file });
  } catch {
    throw new ApiError(0, 'network');
  }
  const body: unknown = await r.json().catch(() => null);
  if (!r.ok) throw errorOf(r.status, body);
  return body as T;
}

export const moving = {
  /** Where a home's package is downloaded: a home of this installation, with its history or not. */
  packageUrl: (home: string, history: boolean) => `/api/v1/homes/${id(home)}/api/package${history ? '?history=true' : ''}`,
  sendPackage: (file: Blob) => send<HomeImport>('/installation/import', file, 'application/x-ndjson'),
  importCheck: () => request<HomeImport>('GET', '/installation/import'),
  importRun: (b: HomeImportRun) => request<Operation>('POST', '/installation/import/run', b),
  withdrawImport: () => request<void>('DELETE', '/installation/import'),
  awayCheck: (home: string) => request<MoveAway>('GET', `/installation/homes/${id(home)}/move-away`),
  moveAway: (home: string) => request<Operation>('POST', `/installation/homes/${id(home)}/move-away`),
  backupHomes: (backup: string) => request<BackupHomes>('GET', `/system/backups/${id(backup)}/homes`),
  /** Restores this whole installation from a backup file; the core restarts to finish it. */
  restoreFile: (file: Blob) => send<Operation>('/system/restore', file, 'application/x-tar'),
  sendBackup: (file: Blob) => send<BackupHomes>('/system/backups/uploaded', file, 'application/x-tar'),
  restoreCheck: (backup: string, home: string) => request<HomeRestore>('GET', `/system/backups/${id(backup)}/homes/${id(home)}`),
  restoreHome: (backup: string, home: string) => request<Operation>('POST', `/system/backups/${id(backup)}/homes/${id(home)}/restore`),
};
