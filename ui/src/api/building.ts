// Moving into and out of a flat (docs/contracts/api.md, "Moving in and moving
// out"): invitations and accepting one, the documents set aside on moving in,
// fixtures, the move-out and a home's own data. Only the building's pages,
// Settings › The building and the move-in page use these, so they load with
// those and not with the first page.
import { here, request } from './client';
import type { InstallationDevice, Invitation, MoveOut, MoveOutNew, Operation, Session, SetAside } from './types';

const id = encodeURIComponent;
const moveOutPath = (home?: string) => (home ? `/installation/homes/${id(home)}/move-out` : '/move-out');

export const moves = {
  invitations: (home: string) => request<Invitation[]>('GET', `/installation/homes/${id(home)}/invitations`),
  invite: (home: string, name: string) => request<Invitation>('POST', `/installation/homes/${id(home)}/invitations`, { name }),
  withdrawInvitation: (iid: string) => request<void>('DELETE', `/installation/invitations/${id(iid)}`),
  /** Accepts an invitation: with a new user name and password, or as the person signed in. */
  accept: (b: { code: string; user?: string; password?: string; device_name?: string }) => request<Session>('POST', '/invitations/accept', b, true, false, false, true),
  setAside: () => request<SetAside[]>('GET', '/set-aside'),
  takeOver: (s: SetAside) => request<void>('POST', `/set-aside/${s.type}s/${id(s.id)}`),
  deleteSetAside: (s: SetAside) => request<void>('DELETE', `/set-aside/${s.type}s/${id(s.id)}`),
  fixture: (did: string, fixture: boolean) => request<InstallationDevice>('PATCH', `/installation/devices/${id(did)}`, { fixture }),
  /** The move-out's check: a flat's for the building (`home`), or this flat's own. */
  check: (home?: string) => request<MoveOut>('GET', moveOutPath(home)),
  moveOut: (home: string | undefined, b: MoveOutNew) => request<MoveOut | Operation>('POST', moveOutPath(home), b),
  withdrawMoveOut: (home?: string) => request<void>('DELETE', moveOutPath(home)),
};

/** Where this home's own data is downloaded: the home this tab shows. */
const root = here ? `/api/v1/homes/${id(here.id)}/api` : '/api/v1';
export const exportUrl = `${root}/export`;
export const historyUrl = `${root}/export/history.csv`;
/** This home's package, with its history: to bring it into another HomeSM. */
export const packageUrl = `${root}/package?history=true`;
