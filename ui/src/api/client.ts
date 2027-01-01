// Every request to the core goes through `request`, which sends the session
// cookie and the X-Requested-With header (a page from another site cannot
// send it), and turns the API's error shape into an ApiError. The functions
// below are the API as the UI uses it; their types come from the contract.
import type { Activity, AutomationEntry, AutomationType, Backup, Catalogue, Change, Command, Device, DeviceChange, DeviceUses, EnergyUse, FirmwareSummary, FirstRun, Grant, GrantedLink, GrantNew, HelperNew, HelperSettings, HolidayCountries, HolidayLocate, Holidays, HolidaySchool, HolidaySetting, HolidaySettings, HolidaySettingView, BotCommands, HomeCard, HomeChange, HomeCode, Installation, InstallationChange, InstallationDevice, InstallationHome, InstallationPerson, MadeCard, Module, Multihome, NetworkInterface, NetworkMap, Notification, Operation, Person, PersonChange, PersonNew, Place, PlaceChange, PlaceNew, Problem, Reading, ReplaceCheck, Replaced, Replay, ReplayRequest, Right, RuleHealth, Saying, Screen, SecondStepNew, Series, Session, SetupStep, SharedPage, System, SystemSettings, Token, TokenNew, Trace } from './types';
import type { Plan } from '../plan/model';
import type { AdaptiveLight, AdaptiveLighting, AdaptiveLightingSettings, ApiErrorCode, LibraryPage, Channels, Group, GroupChange, GroupNew, Household, HouseholdChange, Menu, MenuChoice, MenuEveryone, MenuForPerson, MenuForPersonChange, MenuPreset, MenuPresetChange, MenuPresetNew, Hunches, OftenUsed, PresenceEntry, PresenceSettings, Region, RegionChoice, QuietHours, QuietHoursSettings, RoomLighting, RoomLightingRun, RoomLightingSettings } from './types';
import type { ScreenLayers } from './types';
import { lang } from '../text/t';

/** `Error.refusal`: why HomeSM's own check refused a description of an item. */
export interface Refusal {
  code: string;
  file: string;
  line?: number;
  at?: string;
  sentence?: string;
}

export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: ApiErrorCode | 'network',
    readonly field?: string,
    readonly detail?: string,
    readonly retryAfter?: number,
    readonly problems?: Problem[],
    /** With `outside_hours`: when the person's rights apply next. */
    readonly opens?: string,
    /** With `limit_reached`: the limit's name. */
    readonly limit?: string,
    /** With `item_refused`: the code of the first problem HomeSM's own check found in a description of the item, and its file; for a value the rule of how a value is written refuses, its line, field and the rule's sentence. */
    readonly refusal?: Refusal,
    /** With `conflict` on an edit of a message of chat whose words changed meanwhile: the message as it is now. */
    readonly current?: unknown,
  ) {
    super(detail ?? code);
  }
}

/** Called with the id of a change a request made that can be undone (the answer's X-Change). */
let onChange: ((id: string) => void) | undefined;
export function whenChanged(f: (id: string) => void) {
  onChange = f;
}

/** Called when a request answers 401: the session ended. */
let onUnauthorized: (() => void) | undefined;
export function whenUnauthorized(f: () => void) {
  onUnauthorized = f;
}
/** A file read without `request` (chat's saving) was answered 401: the session ended, as `request` takes it. */
export const unauthorized = () => onUnauthorized?.();

/** Called when the person may not use the home now: outside their hours, or away from its network. */
let onRefused: ((e: ApiError) => void) | undefined;
export function whenRefused(f: (e: ApiError) => void) {
  onRefused = f;
}

/** Called when a demo refuses a request (`not_in_demo`): it shows a simulated home and changes nothing. */
let onDemoRefusal: (() => void) | undefined;
export function whenDemoRefuses(f: () => void) {
  onDemoRefusal = f;
}
/** What a demo refuses, said at once by the page itself (demo/door.ts), as the core would answer it. */
export function notInDemo(): ApiError {
  onDemoRefusal?.();
  return new ApiError(403, 'not_in_demo');
}

/** A demo's door (demo/door.ts), which every request passes there: `ask` asks the core, with the body it is given. */
export type Door = (method: string, path: string, body: unknown, ask: (body: unknown) => Promise<unknown>) => Promise<unknown>;
let door: Door | undefined;
export function useDoor(f: Door | undefined) {
  door = f;
}

/** Called when a request answers `409 energy_off`: energy is off in the home (state/system.ts). */
let onEnergyOff: (() => void) | undefined;
export function whenEnergyOff(f: () => void) {
  onEnergyOff = f;
}

/** Whether an error says the person may not use the home now, rather than that something failed. */
export const isRefusal = (e: unknown): e is ApiError => e instanceof ApiError && (e.code === 'outside_hours' || e.code === 'home_network_only');

export interface ErrorShape {
  error?: { code?: ApiErrorCode; message?: string; field?: string; retry_after_s?: number; opens?: string; limit?: string; refusal?: Refusal; current?: unknown };
  problems?: Problem[];
}

/** The other home this page shows, through this core and a link (Multihome), or none: this home.
 * Chosen on the Homes page and kept for this browser tab; every request but this home's own
 * (`own`) then goes to the other home's API, and the event connection to its events. */
export interface Away {
  id: string;
  name: string;
}
const AWAY_KEY = 'homesm.home';
/** The home this tab shows when it is not the one plain paths answer for: a linked home
 * (`l_…`) or another home of this installation (`p_…`). */
const shown: Away | null = (() => {
  try {
    const v = JSON.parse(sessionStorage.getItem(AWAY_KEY) ?? 'null') as Away | null;
    return v && /^(l_[a-z0-9]{8,40}|p_[a-z0-9_]{1,62})$/.test(v.id) ? v : null;
  } catch {
    return null;
  }
})();
/** A linked home this tab shows, through this core and a link. */
export const away: Away | null = shown && shown.id.startsWith('l_') ? shown : null;
/** Another home of this installation this tab shows: answered by this core, as the home is. */
export const here: Away | null = shown && shown.id.startsWith('p_') ? shown : null;
const OWN = '/api/v1';
const base = shown ? `${OWN}/homes/${shown.id}/api` : OWN;
/** Requests that are this core's own: a linked home's go to this core, a home of this
 * installation's to that home. */
const ownBase = here ? base : OWN;
/** An address of the API for the home this tab shows, for what is fetched as a file. */
export const apiUrl = (path: string) => `${base}${path}`;
/** The event connection's path: this home's, or the other home's through this core. */
export const eventsPath = shown ? `${OWN}/homes/${shown.id}/events` : '/ws/v1/events';

/** Opens another home, or the one plain paths answer for again (null): the page loads again in
 * it, at `path` (the home screen; the Homes page when coming back from a linked home). */
export function openHome(h: Away | null, path?: string) {
  if (h) sessionStorage.setItem(AWAY_KEY, JSON.stringify({ id: h.id, name: h.name }));
  else sessionStorage.removeItem(AWAY_KEY);
  location.assign(path ?? (h || here ? '/' : '/homes'));
}

/** `keepalive`: the browser finishes the request after the page has gone (at most 64 KiB).
 * `noUndo`: a change made on the way to something else (a module turned on for a search), which offers no "Undo" of its own. */
export function request<T>(method: string, path: string, body?: unknown, quiet401 = false, keepalive = false, noUndo = false, own = false): Promise<T> {
  return passDoor(method, path, (b) => send<T>(method, path, b, quiet401, keepalive, noUndo, own), body);
}

/** Asks the core (`ask`), in a demo through its door: every request passes here, a file sent without `request` too. */
export const passDoor = <T>(method: string, path: string, ask: (body: unknown) => Promise<T>, body?: unknown) => (door ? (door(method, path, body, ask) as Promise<T>) : ask(body));

async function send<T>(method: string, path: string, body: unknown, quiet401: boolean, keepalive: boolean, noUndo: boolean, own: boolean): Promise<T> {
  let response: Response;
  try {
    response = await fetch(`${own ? ownBase : base}${path}`, {
      method,
      keepalive,
      credentials: 'same-origin',
      headers: {
        Accept: 'application/json',
        'X-Requested-With': 'homesm',
        'Accept-Language': lang.peek(),
        ...(body === undefined ? {} : { 'Content-Type': 'application/json' }),
      },
      ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    });
  } catch {
    throw new ApiError(0, 'network');
  }
  const change = response.ok ? response.headers.get('X-Change') : null;
  if (change && !noUndo) onChange?.(change);
  if (response.status === 204) return undefined as T;
  const data: unknown = await response.json().catch(() => null);
  if (!response.ok) throw errorOf(response.status, data, quiet401);
  return data as T;
}

/** A demo's door closed behind this page: loading it again shows the door, which leads back here. Not twice within ten seconds. */
function loadAgain(now = Date.now()) {
  if (now - Number(sessionStorage.getItem('homesm.door')) < 10_000) return;
  sessionStorage.setItem('homesm.door', String(now));
  location.reload();
}

/** The error of an answer that is not ok, as every request takes it (a file sent without `request` too): a 401 ends the
 * session and a refusal of the person says why (neither with `quiet401`), and a demo's refusal and energy that is off say so. */
export function errorOf(status: number, data: unknown, quiet401 = false): ApiError {
  const shape = (data ?? {}) as ErrorShape;
  if (status === 401 && !quiet401) onUnauthorized?.();
  if (shape.problems) return new ApiError(status, 'invalid', undefined, undefined, undefined, shape.problems);
  const e = shape.error;
  const code = e?.code ?? (status === 401 ? 'unauthorized' : status === 404 ? 'not_found' : 'internal');
  const err = new ApiError(status, code, e?.field, e?.message, e?.retry_after_s, undefined, e?.opens, e?.limit, e?.refusal, e?.current);
  if (isRefusal(err) && !quiet401) onRefused?.(err);
  if (err.code === 'not_in_demo') onDemoRefusal?.();
  if (err.code === 'demo_door') loadAgain();
  if (err.code === 'energy_off') onEnergyOff?.();
  return err;
}

const q = (params: Record<string, string | number | undefined>) => {
  const s = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) if (v !== undefined && v !== '') s.set(k, String(v));
  const out = s.toString();
  return out ? `?${out}` : '';
};
const id = encodeURIComponent;

/**
 * A period of `GET /energy`: a day, week, month, year or electricity billing cycle of the home's, or `from` to `to`; by day or by
 * month; with the period before or the same dates a year before beside it; one device's parts; what to add (`forecast` for a day).
 */
export type EnergyQuery = {
  period?: 'day' | 'week' | 'month' | 'year' | 'billing';
  at?: string;
  group?: 'day' | 'month';
  compare?: 'previous' | 'last_year';
  from?: string;
  to?: string;
  device?: string;
  /** What to add, separated by commas: `rooms`, `forecast`. */
  include?: string;
};

/** Sends a picture as the page made it (a small WebP or JPEG), or another file; answers the JSON. */
const putPicture = <T>(path: string, picture: Blob) => passDoor('PUT', path, () => sendFile<T>('PUT', path, picture));
export async function sendFile<T>(method: 'PUT' | 'POST', path: string, file: Blob): Promise<T> {
  let r: Response;
  try {
    r = await fetch(`${base}${path}`, { method, credentials: 'same-origin', headers: { 'X-Requested-With': 'homesm', 'Content-Type': file.type || 'image/webp' }, body: file });
  } catch {
    throw new ApiError(0, 'network');
  }
  const data: unknown = await r.json().catch(() => null);
  if (!r.ok) throw errorOf(r.status, data);
  return data as T;
}

export const api = {
  health: () => request<{ status: 'ok' | 'safe_mode' }>('GET', '/health'),
  system: () => request<System>('GET', '/system'),
  patchSystem: (s: SystemSettings) => request<System>('PATCH', '/system', s),
  mapSearch: (q: string, language: string) =>
    request<{ title: string; latitude: number; longitude: number }[]>(
      'GET',
      `/maps/search?q=${encodeURIComponent(q)}&lang=${encodeURIComponent(language)}`,
      undefined,
      true,
    ),
  setup: (f: FirstRun) => request<Session>('POST', '/system/setup', f),
  safeMode: (on: boolean) => request<Operation>('POST', '/system/safe-mode', { on }),
  backups: () => request<Backup[]>('GET', '/system/backups'),
  makeBackup: () => request<Operation>('POST', '/system/backups'),
  deleteBackup: (bid: string) => request<void>('DELETE', `/system/backups/${id(bid)}`),
  restoreBackup: (bid: string) => request<Operation>('POST', `/system/backups/${id(bid)}/restore`),
  backupUrl: (bid: string) => `/api/v1/system/backups/${id(bid)}`,
  /** A person's own picture, as the page made it (a small WebP or JPEG). */
  setPicture: (pid: string, picture: Blob) => putPicture<{ picture: string }>(`/people/${id(pid)}/picture`, picture),
  removePicture: (pid: string) => request<void>('DELETE', `/people/${id(pid)}/picture`),
  /** A list item's photo, as the page made it (lists/more/): the item as it is now. */
  setItemPhoto: <T>(list: string, item: string, picture: Blob) => putPicture<T>(`/lists/${id(list)}/items/${id(item)}/photo`, picture),
  /** The address of a list item's photo at its version. */
  itemPhotoUrl: (list: string, item: string, version: string) => `${base}/lists/${id(list)}/items/${id(item)}/photo?v=${encodeURIComponent(version)}`,
  /** A picture for the home's screens, as the page made it: its id (`Screen.background`, a picture card). */
  addScreenPicture: (picture: Blob) => passDoor('POST', '/screen/pictures', () => sendFile<{ picture: string }>('POST', '/screen/pictures', picture)),
  /** The cards people made that are here (docs/contracts/cards.md). */
  madeCards: () => request<MadeCard[]>('GET', '/cards'),
  sharedPages: () => request<SharedPage[]>('GET', '/pages'),
  /** Adds a card of the installation's own from its file, in place of the one with its id. */
  addMadeCard: (html: string) => passDoor('POST', '/cards', () => sendFile<MadeCard>('POST', '/cards', new Blob([html], { type: 'text/html' }))),
  removeMadeCard: (item: string) => request<void>('DELETE', `/cards/${id(item)}`),
  /** The address of a card's page, for the frame it is shown in. */
  madeCardUrl: (c: MadeCard) => `${base}/cards/${id(c.item)}/${id(c.address)}`,
  /** The address of a picture of the home's screens, which never changes. */
  screenPictureUrl: (picture: string) => `${base}/screen/pictures/${id(picture)}`,
  /** The address of a person's picture at its version. */
  pictureUrl: (pid: string, version: string) => `${base}/people/${id(pid)}/picture?v=${encodeURIComponent(version)}`,
  /** This machine's cable ports and Wi-Fi adapters, read by the core as it answers. */
  interfaces: () => request<NetworkInterface[]>('GET', '/system/interfaces'),

  session: () => request<Session>('GET', '/session', undefined, true),
  /** This home's own session, also while another home is shown. */
  ownSession: () => request<Session>('GET', '/session', undefined, true, false, false, true),
  signIn: (body: { user: string; password: string; code?: string; device_name?: string }) =>
    request<Session>('POST', '/session/sign-in', body, true, false, false, true),
  signOut: () => request<void>('POST', '/session/sign-out', undefined, false, false, false, true),

  people: () => request<Person[]>('GET', '/people'),
  person: (pid: string) => request<Person>('GET', `/people/${id(pid)}`),
  addPerson: (p: PersonNew) => request<Person>('POST', '/people', p),
  patchPerson: (pid: string, p: PersonChange) => request<Person>('PATCH', `/people/${id(pid)}`, p),
  removePerson: (pid: string) => request<void>('DELETE', `/people/${id(pid)}`),
  groups: () => request<Group[]>('GET', '/people/groups'),
  addGroup: (g: GroupNew) => request<Group>('POST', '/people/groups', g),
  patchGroup: (gid: string, g: GroupChange) => request<Group>('PATCH', `/people/groups/${id(gid)}`, g),
  removeGroup: (gid: string) => request<void>('DELETE', `/people/groups/${id(gid)}`),
  /** The asker's menu: what they hide, whether it starts folded, their presets and what is left out. */
  menu: (quiet401 = false) => request<Menu>('GET', '/menu', undefined, quiet401),
  putMenu: (m: MenuChoice) => request<Menu>('PUT', '/menu', m),
  /** The person's own language and region (state/region.ts): this home's own, also while another home is shown. */
  region: () => request<Region>('GET', '/region', undefined, true, false, false, true),
  putRegion: (r: RegionChoice) => request<Region>('PUT', '/region', r, false, false, false, true),
  /** What the home's menus leave out for everyone (an administrator). */
  menuEveryone: () => request<MenuEveryone>('GET', '/menu/everyone'),
  putMenuEveryone: (m: MenuEveryone) => request<MenuEveryone>('PUT', '/menu/everyone', m),
  /** What administrators turn on and off in one person's menu, with what it then leaves out (an administrator). */
  menuPerson: (person: string) => request<MenuForPerson>('GET', `/menu/people/${id(person)}`),
  putMenuPerson: (person: string, m: MenuForPersonChange) => request<MenuForPerson>('PUT', `/menu/people/${id(person)}`, m),
  menuPresets: () => request<MenuPreset[]>('GET', '/menu/presets'),
  addMenuPreset: (p: MenuPresetNew) => request<MenuPreset>('POST', '/menu/presets', p),
  patchMenuPreset: (pid: string, p: MenuPresetChange) => request<MenuPreset>('PATCH', `/menu/presets/${id(pid)}`, p),
  removeMenuPreset: (pid: string) => request<void>('DELETE', `/menu/presets/${id(pid)}`),
  /** Who is home and the household, as the core lets this person see it. */
  household: () => request<Household>('GET', '/presence'),
  patchHousehold: (c: HouseholdChange) => request<Household>('PATCH', '/presence', c),
  /** Rules suggested from the home's habits, for a person who may configure the home. */
  hunches: () => request<Hunches>('GET', '/hunches'),
  lookForHunches: () => request<Hunches>('POST', '/hunches/look'),
  setHunches: (on: boolean) => request<Hunches>('PATCH', '/hunches', { on }),
  answerHunch: (hid: string, answer: 'not_now' | 'never' | 'made') => request<void>('POST', `/hunches/${id(hid)}/answer`, { answer }),
  oftenUsed: (pid: string) => request<OftenUsed>('GET', `/people/${id(pid)}/often-used`),
  /** Chooses the home's mode by hand: Home, Away or Night. */
  setHomeMode: (mode: 'home' | 'away' | 'night') => request<Household>('PUT', '/presence/home-mode', { mode }),
  /** The home's quiet hours, whether they are on now and when that changes. */
  quietHours: () => request<QuietHours>('GET', '/quiet-hours'),
  setQuietHours: (s: QuietHoursSettings) => request<QuietHours>('PUT', '/quiet-hours', s),
  /** The home's Adaptive Lighting: its settings, the colour of the moment and each light that follows. */
  adaptiveLighting: () => request<AdaptiveLighting>('GET', '/adaptive-lighting'),
  setAdaptiveLighting: (s: AdaptiveLightingSettings) => request<AdaptiveLighting>('PUT', '/adaptive-lighting', s),
  resumeAdaptive: (device: string, part: string) => request<AdaptiveLight>('POST', '/adaptive-lighting/resume', { device, part }),
  /** Each room's Room Lighting, its state and last run. */
  roomLighting: () => request<RoomLighting[]>('GET', '/room-lighting'),
  setRoomLighting: (place: string, s: RoomLightingSettings) => request<RoomLighting>('PUT', `/room-lighting/${id(place)}`, s),
  removeRoomLighting: (place: string) => request<void>('DELETE', `/room-lighting/${id(place)}`),
  roomLightingRuns: (place: string) => request<RoomLightingRun[]>('GET', `/room-lighting/${id(place)}/runs`),
  releaseRoom: (place: string) => request<RoomLighting>('POST', `/room-lighting/${id(place)}/release`),
  presenceSettings: (pid: string) => request<PresenceSettings>('GET', `/people/${id(pid)}/presence`),
  putPresenceSettings: (pid: string, s: PresenceSettings) => request<PresenceSettings>('PUT', `/people/${id(pid)}/presence`, s),
  presenceHistory: (pid: string, p: { before?: string; limit?: number } = {}) =>
    request<{ changes: PresenceEntry[]; more?: boolean }>('GET', `/people/${id(pid)}/presence/history${q(p)}`),
  deletePresenceHistory: (pid: string) => request<void>('DELETE', `/people/${id(pid)}/presence/history`),
  secondStepStart: (pid: string, currentPassword: string) =>
    request<SecondStepNew>('POST', `/people/${id(pid)}/second-step`, { current_password: currentPassword }),
  secondStepConfirm: (pid: string, code: string) =>
    request<{ recovery_codes: string[] }>('POST', `/people/${id(pid)}/second-step/confirm`, { code }),
  /** One's own with the current password; an administrator's for someone else without. */
  secondStepOff: (pid: string, currentPassword?: string) =>
    request<void>('DELETE', `/people/${id(pid)}/second-step`, currentPassword === undefined ? undefined : { current_password: currentPassword }),

  tokens: () => request<Token[]>('GET', '/tokens'),
  addToken: (tk: TokenNew) => request<Token & { secret: string }>('POST', '/tokens', tk),
  endToken: (tid: string) => request<void>('DELETE', `/tokens/${id(tid)}`),

  places: () => request<Place[]>('GET', '/places'),
  addPlace: (p: PlaceNew) => request<Place>('POST', '/places', p),
  /** A floor's plan, or a home's without floors (an empty one until it is drawn). */
  plan: (pid: string) => request<Plan>('GET', `/places/${id(pid)}/plan`),
  putPlan: (pid: string, p: Plan) => request<Plan>('PUT', `/places/${id(pid)}/plan`, p),
  /** `noUndo`: one of several changes the page offers one "Undo" for (rooms moved together). */
  patchPlace: (pid: string, p: PlaceChange, noUndo = false) => request<Place>('PATCH', `/places/${id(pid)}`, p, false, false, noUndo),
  removePlace: (pid: string) => request<void>('DELETE', `/places/${id(pid)}`),
  placeCommand: (pid: string, body: { kind: string; capability: string; command: string; args?: Record<string, unknown>; include_inner_places?: boolean }) =>
    request<Operation>('POST', `/places/${id(pid)}/command`, body),

  devices: () => request<Device[]>('GET', '/devices'),
  addHelper: (body: HelperNew) => request<Device>('POST', '/devices/helpers', body),
  patchHelper: (did: string, s: HelperSettings) => request<Device>('PATCH', `/devices/${id(did)}/helper`, s),
  holidayCountries: () => request<HolidayCountries>('GET', '/holidays'),
  botCommands: (pid: string) => request<BotCommands>('GET', `/people/${id(pid)}/commands`),
  putBotCommands: (pid: string, b: BotCommands) => request<BotCommands>('PUT', `/people/${id(pid)}/commands`, b),
  holidays: (country: string, region?: string, year?: number, kinds?: string[]) =>
    request<Holidays>('GET', `/holidays/${id(country)}?${new URLSearchParams({ ...(region ? { region } : {}), ...(year ? { year: String(year) } : {}), ...(kinds ? { kinds: kinds.join(',') } : {}) })}`),
  holidaySettings: () => request<HolidaySettings>('GET', '/holidays/settings'),
  putHomeHolidays: (s: HolidaySetting) => request<HolidaySettingView>('PUT', '/holidays/settings/home', s),
  putMyHolidays: (s: HolidaySetting) => request<HolidaySettingView>('PUT', '/holidays/settings/me', s),
  locateHomeHolidays: () => request<HolidayLocate>('POST', '/holidays/settings/home/locate'),
  schoolHolidays: (country: string, from: string, to: string, region?: string) =>
    request<HolidaySchool>('GET', `/holidays/school/${id(country)}?${new URLSearchParams({ from, to, ...(region ? { region } : {}) })}`),
  homeScreen: () => request<Screen>('GET', '/system/screen'),
  putHomeScreen: (s: Screen) => request<Screen>('PUT', '/system/screen', s),
  personScreen: (pid: string) => request<ScreenLayers>('GET', `/people/${id(pid)}/screen`),
  putPersonScreen: (pid: string, s: Screen, keepalive = false) => request<Screen>('PUT', `/people/${id(pid)}/screen`, s, false, keepalive),
  dropPersonScreen: (pid: string) => request<void>('DELETE', `/people/${id(pid)}/screen`),
  groupScreen: (gid: string) => request<ScreenLayers>('GET', `/people/groups/${id(gid)}/screen`),
  putGroupScreen: (gid: string, s: Screen, keepalive = false) => request<Screen>('PUT', `/people/groups/${id(gid)}/screen`, s, false, keepalive),
  dropGroupScreen: (gid: string) => request<void>('DELETE', `/people/groups/${id(gid)}/screen`),
  panelScreen: (pid: string) => request<ScreenLayers>('GET', `/panels/${id(pid)}/screen`),
  putPanelScreen: (pid: string, s: Screen, keepalive = false) => request<Screen>('PUT', `/panels/${id(pid)}/screen`, s, false, keepalive),
  dropPanelScreen: (pid: string) => request<void>('DELETE', `/panels/${id(pid)}/screen`),
  device: (did: string) => request<Device>('GET', `/devices/${id(did)}`),
  patchDevice: (did: string, d: DeviceChange) => request<Device>('PATCH', `/devices/${id(did)}`, d),
  removeDevice: (did: string) => request<Operation>('DELETE', `/devices/${id(did)}`),
  /** Where a device is used: rules, routines, scenes, screens, helpers. */
  deviceUses: (did: string) => request<DeviceUses>('GET', `/devices/${id(did)}/uses`),
  /** What uses a device, and whether `other` covers it by the mapping of parts (`main:switch_0,aux:`; the proposal when left out). */
  /** What needs a look in the home's rules and routines. */
  ruleHealth: () => request<RuleHealth>('GET', '/automation/health'),
  replaceCheck: (did: string, other: string, parts?: string) =>
    request<ReplaceCheck>('GET', `/devices/${id(did)}/replace/check${q({ with: other, parts })}`),
  replaceDevice: (did: string, body: { with: string; parts?: Record<string, string> }) =>
    request<Replaced>('POST', `/devices/${id(did)}/replace`, body),
  values: (did: string) => request<Reading[]>('GET', `/devices/${id(did)}/values`),
  /** Firmware updates in the home: who updates, when it was looked, which devices have one. */
  firmware: () => request<FirmwareSummary>('GET', '/firmware'),
  checkFirmware: () => request<Operation>('POST', '/firmware/check'),
  checkDeviceFirmware: (did: string) => request<Operation>('POST', `/devices/${id(did)}/firmware/check`),
  /** Installs the update the device's module found; `version` is the one the person saw. */
  updateFirmware: (did: string, version: string) => request<Operation>('POST', `/devices/${id(did)}/firmware/update`, { version }),
  command: (did: string, c: Omit<Command, 'args' | 'timeout'> & { args?: Record<string, unknown>; timeout?: string }) =>
    request<Operation>('POST', `/devices/${id(did)}/command`, c),
  /** A voice says a text on players, as a rule's step does; the operation has the clip's part and each player's. */
  say: (did: string, s: Saying) => request<Operation>('POST', `/devices/${id(did)}/say`, s),
  /** One page of a folder of a media library (a part with media_library). */
  library: (did: string, q: { part?: string; container?: string; start?: number; count?: number }) => {
    const s = new URLSearchParams();
    for (const [k, v] of Object.entries(q)) if (v !== undefined) s.set(k, String(v));
    return request<LibraryPage>('GET', `/devices/${id(did)}/library?${s}`);
  },

  operations: () => request<Operation[]>('GET', '/operations'),
  operation: (oid: string) => request<Operation>('GET', `/operations/${id(oid)}`),
  cancelOperation: (oid: string) => request<void>('POST', `/operations/${id(oid)}/cancel`),

  modules: () => request<Module[]>('GET', '/modules'),
  patchModule: (mid: string, enabled: boolean, noUndo = false) => request<Module>('PATCH', `/modules/${id(mid)}`, { enabled }, false, false, noUndo),
  /** Puts a radio of a module's network in a room; an empty place takes it out. */
  placeRadio: (mid: string, network: string, radio: string, place: string) =>
    request<Module>('PATCH', `/modules/${id(mid)}/networks/${id(network)}/radios/${id(radio)}`, { place }),
  /** Chooses the homes a module's network serves; null for every home. */
  networkHomes: (mid: string, network: string, homes: string[] | null) => request<Module>('PATCH', `/modules/${id(mid)}/networks/${id(network)}`, { homes }),
  restartModule: (mid: string) => request<Operation>('POST', `/modules/${id(mid)}/restart`),
  /** Stops, starts or restarts one of a module's networks (`Network.control`). */
  networkControl: (mid: string, network: string, verb: 'stop' | 'start' | 'restart') => request<Operation>('POST', `/modules/${id(mid)}/networks/${id(network)}/${verb}`),
  /** Who hears whom on a network, as last read since the core started (404 before). */
  networkMap: (mid: string, network: string) => request<NetworkMap>('GET', `/modules/${id(mid)}/networks/${id(network)}/map`),
  /** Reads the network's map again: the operation is done once it is kept. */
  readNetworkMap: (mid: string, network: string) => request<Operation>('POST', `/modules/${id(mid)}/networks/${id(network)}/map`),
  pairing: (mid: string, duration = 'PT3M', network?: string) => request<Operation>('POST', `/modules/${id(mid)}/pairing`, network ? { duration, network } : { duration }),
  /** Starts a set-up conversation; for one of the module's networks when it names one. */
  reconnect: (did: string) => request<SetupStep>('POST', `/devices/${id(did)}/reconnect`),
  startSetup: (mid: string, flow: string, network?: string) => request<SetupStep>('POST', `/modules/${id(mid)}/setup`, network ? { flow, network } : { flow }),
  setupStep: (flowId: string, input: Record<string, unknown>) => request<SetupStep>('POST', `/setup/${id(flowId)}/step`, { input }),

  catalogue: () => request<Catalogue>('GET', '/catalogue'),

  automation: (type: AutomationType) => request<AutomationEntry[]>('GET', `/automation/${type}`),
  automationOne: (type: AutomationType, aid: string) => request<AutomationEntry>('GET', `/automation/${type}/${id(aid)}`),
  createAutomation: (type: AutomationType, doc: unknown) => request<AutomationEntry>('POST', `/automation/${type}`, doc),
  saveAutomation: (type: AutomationType, aid: string, doc: unknown) => request<AutomationEntry>('PUT', `/automation/${type}/${id(aid)}`, doc),
  deleteAutomation: (type: AutomationType, aid: string) => request<void>('DELETE', `/automation/${type}/${id(aid)}`),
  check: (doc: unknown) => request<{ problems: Problem[] }>('POST', '/automation/check', doc),
  run: (
    type: AutomationType,
    aid: string,
    body: {
      args?: Record<string, unknown>;
      dry?: boolean;
      from?: string;
      pretend?: { value: { device: string; part: string; capability: string; value: string }; data: unknown }[];
      pretend_steps?: { step: string; outcome: 'failed' | 'timed_out' | 'reminded' | 'answered' | 'replied'; answer?: string; by?: string; reply?: string }[];
    } = {},
  ) =>
    request<Operation>('POST', `/automation/${type}/${id(aid)}/run`, body),
  traces: (type: AutomationType, aid: string) => request<Trace[]>('GET', `/automation/${type}/${id(aid)}/traces`),
  stopRuns: (type: AutomationType, aid: string, run?: string) => request<{ stopped: number }>('POST', `/automation/${type}/${id(aid)}/stop`, run ? { run } : {}),
  useRecipe: (rid: string, body: { name: string; id?: string; answers: Record<string, unknown>; update?: boolean }) =>
    request<AutomationEntry>('POST', `/automation/recipes/${id(rid)}/use`, body),

  notifications: () => request<Notification[]>('GET', '/notifications'),
  answer: (nid: string, action?: string) => request<void>('POST', `/notifications/${id(nid)}/answer`, action ? { action } : {}),
  channels: (pid: string) => request<Channels>('GET', `/people/${id(pid)}/channels`),
  putChannels: (pid: string, c: Channels) => request<Channels>('PUT', `/people/${id(pid)}/channels`, c),

  energy: (p: EnergyQuery) => request<EnergyUse>('GET', `/energy${q(p)}`),
  samples: (p: { device: string; part: string; capability: string; value: string; from: string; to?: string; resolution?: 'raw' | '5m' | '1h' }) =>
    request<Series>('GET', `/history/samples${q(p)}`),
  activity: (p: { device?: string; place?: string; rule?: string; person?: string; before?: string; limit?: number }) =>
    request<{ entries: Activity[]; next?: string }>('GET', `/history/activity${q(p)}`),

  changes: (p: { subject?: string; before?: string; limit?: number } = {}) => request<{ entries: Change[]; next?: string }>('GET', `/changes${q(p)}`),
  change: (cid: string) => request<Change>('GET', `/changes/${id(cid)}`),
  undoChange: (cid: string) => request<Change>('POST', `/changes/${id(cid)}/undo`),
  replay: (body: ReplayRequest) => request<Replay>('POST', '/automation/replay', body),

  // Several homes: always this home's own.
  multihome: (pid: string) => request<Multihome>('GET', `/people/${id(pid)}/multihome`, undefined, false, false, false, true),
  setMultihome: (pid: string, on: boolean) => request<Multihome>('PUT', `/people/${id(pid)}/multihome`, { on }, false, false, false, true),
  homes: () => request<{ homes: HomeCard[]; limit: number }>('GET', '/homes', undefined, false, false, false, true),
  home: (hid: string) => request<HomeCard>('GET', `/homes/${id(hid)}`, undefined, false, false, false, true),
  addHome: (address: string, code: string) => request<HomeCard>('POST', '/homes', { address, code }, false, false, false, true),
  removeHome: (hid: string) => request<void>('DELETE', `/homes/${id(hid)}`, undefined, false, false, false, true),
  showDevice: (hid: string, device: string) => request<Device>('POST', `/homes/${id(hid)}/devices`, { device }, false, false, false, true),
  /** A linked home's devices, read through the link. */
  homeDevices: (hid: string) => request<Device[]>('GET', `/homes/${id(hid)}/api/devices`, undefined, false, false, false, true),
  homeCode: (person?: string) => request<HomeCode>('POST', '/homes/codes', person ? { person } : {}, false, false, false, true),
  // Homes of this installation.
  installation: () => request<Installation>('GET', '/installation'),
  addInstallationHome: (name: string, kind?: 'residence' | 'common') => request<InstallationHome>('POST', '/installation/homes', kind ? { name, kind } : { name }),
  changeInstallationHome: (hid: string, b: HomeChange) => request<InstallationHome>('PATCH', `/installation/homes/${id(hid)}`, b),
  // A building.
  useInstallation: (b: InstallationChange) => request<Installation>('PATCH', '/installation', b),
  installationPeople: () => request<InstallationPerson[]>('GET', '/installation/people'),
  setInstallationRight: (pid: string, installation: Right) => request<InstallationPerson>('PATCH', `/installation/people/${id(pid)}`, { installation }),
  installationDevices: () => request<InstallationDevice[]>('GET', '/installation/devices'),
  grants: () => request<Grant[]>('GET', '/installation/grants'),
  addGrant: (g: GrantNew) => request<Grant>('POST', '/installation/grants', g),
  removeGrant: (gid: string) => request<void>('DELETE', `/installation/grants/${id(gid)}`),
  renameInstallationHome: (hid: string, name: string) => request<InstallationHome>('PATCH', `/installation/homes/${id(hid)}`, { name }),
  removeInstallationHome: (hid: string) => request<void>('DELETE', `/installation/homes/${id(hid)}`),
  granted: () => request<GrantedLink[]>('GET', '/homes/granted', undefined, false, false, false, true),
  cutLink: (tid: string) => request<void>('DELETE', `/homes/granted/${id(tid)}`, undefined, false, false, false, true),
};

/** The event connection's address on this page's own host. */
export function wsUrl(path: string): string {
  const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
  return `${proto}//${location.host}${path}`;
}
