// Wall panels the hub knows, the photos the home's panels show, and the group whose screen a person follows:
// asked only by the pages that need them (the panel itself, Settings ›
// This browser, a person's page, the editor's screens for others), so that
// the first load does not carry them.
import { passDoor, request, sendFile } from './client';
import type { Panel, PanelChange, PanelNew, PanelPhoto, PanelPhotos, ScreenFollows } from './types';

const id = encodeURIComponent;

export const panels = {
  list: () => request<Panel[]>('GET', '/panels'),
  one: (pid: string) => request<Panel>('GET', `/panels/${id(pid)}`),
  add: (p: PanelNew) => request<Panel>('POST', '/panels', p),
  patch: (pid: string, p: PanelChange) => request<Panel>('PATCH', `/panels/${id(pid)}`, p),
  remove: (pid: string) => request<void>('DELETE', `/panels/${id(pid)}`),
  setPin: (pid: string, pin: string) => request<void>('PUT', `/panels/${id(pid)}/pin`, { pin }),
  dropPin: (pid: string) => request<void>('DELETE', `/panels/${id(pid)}/pin`),
  /** Whether a PIN leaves the panel: resolves when it does. */
  leave: (pid: string, pin: string) => request<void>('POST', `/panels/${id(pid)}/leave`, { pin }),
  /** The photos the home's panels show while nobody touches them. */
  photos: () => request<PanelPhotos>('GET', '/panels/photos'),
  addPhoto: (photo: Blob) => passDoor('POST', '/panels/photos', () => sendFile<PanelPhoto>('POST', '/panels/photos', photo)),
  removePhoto: (photo: string) => request<void>('DELETE', `/panels/photos/${id(photo)}`),
  /** The group whose screen a person follows: one of theirs, `home` for none, null for the first of theirs with a layer. */
  follow: (pid: string, group: string | null) => request<ScreenFollows>('PUT', `/people/${id(pid)}/screen/group`, { group }),
};
