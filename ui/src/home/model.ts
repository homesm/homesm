// The home as the screens see it, derived from the live places and devices:
// floors with their rooms, the devices in each room, the new devices without
// a place, and what each device part offers. Nothing here is stored; it
// follows the live data.
import { computed } from '@preact/signals';
import type { Device, Part, Place, Reading } from '../api/types';
import { isIconName, type IconName } from '../kit/icons';
import { compare } from '../text/format';
import { devices, placeById, places } from '../state/live';
import { isRemoteDevice } from '../controls/infrared';
import { isSolarForecast, isWeather } from '../controls/weather';

const byOrder = (a: Place, b: Place) => (a.order ?? 1e9) - (b.order ?? 1e9) || compare(a.name, b.name);

export { deviceById, placeById } from '../state/live';
export const homePlace = computed(() => (places.value ?? []).find((p) => p.type === 'home'));

export const childrenOf = computed(() => {
  const m = new Map<string, Place[]>();
  for (const p of places.value ?? []) {
    if (!p.parent) continue;
    if (!m.has(p.parent)) m.set(p.parent, []);
    m.get(p.parent)!.push(p);
  }
  for (const list of m.values()) list.sort(byOrder);
  return m;
});

export interface FloorGroup {
  floor?: Place;
  rooms: Place[];
}

/** Rooms grouped by floor; rooms directly in the home come first, without a floor. */
export const floorGroups = computed<FloorGroup[]>(() => {
  const home = homePlace.value;
  if (!home) return [];
  const kids = childrenOf.value;
  const top = kids.get(home.id) ?? [];
  const out: FloorGroup[] = [];
  const loose = top.filter((p) => p.type === 'room');
  if (loose.length) out.push({ rooms: loose });
  for (const f of top.filter((p) => p.type === 'floor')) out.push({ floor: f, rooms: (kids.get(f.id) ?? []).filter((p) => p.type === 'room') });
  return out;
});

export const rooms = computed(() => (places.value ?? []).filter((p) => p.type === 'room'));

/** Devices shown in each place (hidden ones are left out, and those built
 * into another: its page shows them), sorted by name. */
export const devicesByPlace = computed(() => {
  const m = new Map<string, Device[]>();
  for (const d of devices.value ?? []) {
    if (!d.place || d.hidden || d.part_of) continue;
    if (!m.has(d.place)) m.set(d.place, []);
    m.get(d.place)!.push(d);
  }
  for (const list of m.values()) list.sort((a, b) => compare(a.name, b.name));
  return m;
});

/** Devices that have no place yet: the "New devices" area. */
// A device shown from another home is not new here: it was brought in on purpose, and has no room here.
// A person's phone or tag (Device.person) is theirs, not a room's; a phone waits to be someone's.
// A device built into another (a gateway's radio) goes where that device goes.
export const newDevices = computed(() => (devices.value ?? []).filter((d) => !d.place && !d.hidden && !d.part_of && d.module !== 'homes' && !d.shared && !d.person && d.kind !== 'phone').sort((a, b) => (b.added ?? '').localeCompare(a.added ?? '')));

/** Modules whose devices are the whole home's own, made for it: helpers, lists, calendars, the energy and the rain radar. */
const OF_THE_HOME = ['helpers', 'lists', 'calendars', 'energy', 'radar', 'homes'];

/** Things in the whole home (not services such as the weather, nor the home's own, nor what moves about, as a tag or a
 * tracker): what a home without rooms kept there, to put in rooms once it has some. */
export const toSort = computed(() => {
  const home = homePlace.value?.id;
  if (!home) return [];
  return (devices.value ?? []).filter((d) => d.place === home && !d.service && !d.hidden && !d.part_of && !d.person && !OF_THE_HOME.includes(d.module) && !['phone', 'tag', 'tracker'].includes(d.kind)).sort((a, b) => compare(a.name, b.name));
});

/** The devices built into each device (Device.part_of), sorted by name. */
export const componentsOf = computed(() => {
  const m = new Map<string, Device[]>();
  for (const d of devices.value ?? []) {
    if (!d.part_of) continue;
    if (!m.has(d.part_of)) m.set(d.part_of, []);
    m.get(d.part_of)!.push(d);
  }
  for (const list of m.values()) list.sort((a, b) => compare(a.name, b.name));
  return m;
});

/** A component's name on its device's page: without the device's name in
 * front ("SLZB-Ultima3 radio 1" in "SLZB-Ultima3" is "Radio 1"). */
export function componentName(d: Device, parent: Device): string {
  const rest = d.name.startsWith(parent.name + ' ') ? d.name.slice(parent.name.length + 1).trim() : '';
  return rest ? rest.charAt(0).toLocaleUpperCase() + rest.slice(1) : d.name;
}

/** The room a place is in, or the place itself; and the floor above it. */
export function placePath(id: string | undefined): Place[] {
  const out: Place[] = [];
  const m = placeById.value;
  let p = id ? m.get(id) : undefined;
  while (p && p.type !== 'home') {
    out.unshift(p);
    p = p.parent ? m.get(p.parent) : undefined;
  }
  return out;
}

export function placeName(id: string | undefined): string {
  return (id && placeById.value.get(id)?.name) || '';
}

/** Every place inside a place, the place included. */
export function within(id: string): Set<string> {
  const out = new Set([id]);
  const kids = childrenOf.value;
  const walk = (p: string) => {
    for (const c of kids.get(p) ?? []) {
      out.add(c.id);
      walk(c.id);
    }
  };
  walk(id);
  return out;
}

export const has = (part: Part, cap: string) => part.capabilities.some((c) => c.capability === cap);
export const capOf = (part: Part, cap: string) => part.capabilities.find((c) => c.capability === cap);

/** Modules whose devices count no energy of their own (the menu's Energy, the Energy page, the energy card). */
export const NOT_OWN = ['helpers', 'lists', 'homes', 'energy'];

/**
 * Whether a device has a figure for the Energy page and the menu's Energy: it counts energy (a meter, a charger),
 * measures power, or switches and so could be estimated (`estimable`, pages/energyParts.ts), unless its module's
 * devices count no energy of their own; or it counts gas, water or heat (their meters, which the Gas and Water
 * tabs show). In the first load, for the menu. A device's page has its energy card by `energyCard`.
 */
export const showsEnergy = (d: Device) =>
  d.module !== 'homes' &&
  d.parts.some(
    (p) =>
      has(p, 'energy_meter') ||
      has(p, 'ev_charger') ||
      has(p, 'power_measurement') ||
      (has(p, 'onoff') && !NOT_OWN.includes(d.module)) ||
      has(p, 'gas_meter') ||
      has(p, 'water_meter') ||
      has(p, 'heat_meter'),
  );

/** The kind a part is shown as: its own, else its device's. */
export const partKind = (d: Device, p: Part) => p.kind || d.kind || 'other';

/** The kinds whose temperature and humidity are their own, not their room's air: docs/contracts/api.md, "The air of a place". */
const OWN_AIR =
  /^(fridge|oven|cooktop|hood|(dish)?washer|dryer|coffee_maker|water_heater|heat_pump|computer|nas|router|access_point|network_switch|ups|printer|media_server|dns_filter|(power|grid|home|gas|water|heat)_meter|home_battery|solar_inverter|ev_charger|car|weather)$/;
/** Whether what a part measures of temperature and humidity counts for its place. */
export const measuresAir = (d: Device, p: Part) => !OWN_AIR.test(partKind(d, p));

const KIND_ICON: Record<string, IconName> = {
  light: 'light',
  plug: 'plug',
  switch: 'switch',
  remote: 'button',
  motion_sensor: 'motion',
  contact_sensor: 'door',
  leak_sensor: 'leak',
  climate_sensor: 'thermo',
  light_sensor: 'sun',
  power_meter: 'meter',
  thermostat: 'thermo',
  helper: 'sliders',
  blind: 'blind',
  curtain: 'blind',
  shutter: 'blind',
  garage_door: 'blind',
  gate: 'blind',
  radiator_valve: 'thermo',
  air_conditioner: 'fan',
  lock: 'lock',
  fan: 'fan',
  air_purifier: 'wind',
  air_quality_sensor: 'wind',
  valve: 'valve',
  siren: 'siren',
  alarm: 'shield',
  smoke_sensor: 'smoke',
  media_player: 'speaker',
  speaker: 'speaker',
  tv: 'monitor',
  camera: 'eye',
  doorbell: 'bell',
  vacuum: 'vacuum',
  list: 'list',
  computer: 'chip',
  router: 'globe',
  weather: 'cloudsun',
  solar_forecast: 'sun',
  power_grid: 'bolt',
  tag: 'pin',
  phone: 'phone',
  car: 'car',
  tracker: 'pin',
  radio: 'speaker',
  message_topic: 'broadcast',
  calendar: 'calendar',
  web_value: 'link',
  ai_model: 'sparkles',
  voice: 'volume',
  access_point: 'wifi',
  network_switch: 'ethernet',
  nas: 'layers',
  ups: 'battery',
  dns_filter: 'filter',
  speed_test: 'chart',
};

const CAP_ICON: Record<string, IconName> = {
  onoff: 'power',
  level: 'sun',
  color: 'palette',
  color_temperature: 'thermo',
  light_effect: 'sparkles',
  stored_scenes: 'grid',
  temperature_measurement: 'thermo',
  humidity_measurement: 'droplet',
  illuminance_measurement: 'sun',
  occupancy: 'motion',
  camera: 'eye',
  contact: 'door',
  water_leak: 'leak',
  battery: 'battery',
  button: 'button',
  power_measurement: 'bolt',
  energy_meter: 'meter',
  energy_storage: 'battery',
  vehicle: 'car',
  identify: 'wand',
  signal: 'signal',
  choice: 'sliders',
  window_covering: 'blind',
  thermostat: 'thermo',
  lock: 'lock',
  fan: 'fan',
  co2_measurement: 'wind',
  pm25_measurement: 'wind',
  pm10_measurement: 'wind',
  tvoc_measurement: 'wind',
  air_quality: 'wind',
  pressure_measurement: 'meter',
  valve: 'valve',
  siren: 'siren',
  alarm_panel: 'shield',
  media_playback: 'speaker',
  volume: 'volume',
  vacuum: 'vacuum',
  smoke: 'smoke',
  carbon_monoxide: 'smoke',
  number: 'hash',
  timer: 'clock',
  alarm: 'bell',
  flag: 'dot',
  text: 'text',
  date_time: 'history',
  push_button: 'button',
  counter: 'hash',
  figure: 'hash',
  list: 'list',
  processor: 'chip',
  memory: 'chip',
  storage: 'layers',
  uptime: 'clock',
  internet_connection: 'globe',
  data_rate: 'arrowdown',
  weather: 'cloudsun',
  solar_forecast: 'sun',
  carbon_intensity: 'bolt',
  rain_radar: 'rain',
  electricity_price: 'price',
  calendar: 'calendar',
  web_value: 'link',
  language_model: 'sparkles',
  speech: 'volume',
  presence: 'pin',
  message_topic: 'broadcast',
  network_access: 'shield',
  network_clients: 'wifi',
  internet_line: 'globe',
  storage_health: 'layers',
  shutdown: 'power',
  ups: 'battery',
  dns_queries: 'filter',
  speed_test: 'chart',
  reachability: 'signal',
  wake_on_lan: 'power',
};

export function kindIcon(kind: string | undefined, part?: Part): IconName {
  const k = KIND_ICON[kind ?? ''];
  if (k) return k;
  if (part) for (const c of part.capabilities) if (CAP_ICON[c.capability] && c.capability !== 'battery' && c.capability !== 'signal') return CAP_ICON[c.capability]!;
  return 'chip';
}

export const capIcon = (cap: string): IconName => CAP_ICON[cap] ?? 'dot';

const GROUP_KIND: Record<string, string> = { light: 'light', switch: 'plug', cover: 'blind', fan: 'fan' };

/** A device's icon: its own when a person chose one, else its kind's. */
export const deviceIcon = (d: Device): IconName => (isIconName(d.icon) ? d.icon : kindIcon(d.kind, d.parts[0]));

/** A room's icon, or a floor's: its own where it has one of the set. */
export const placeIcon = (p: Place): IconName => (isIconName(p.icon) ? p.icon : p.type === 'floor' ? 'layers' : 'room');

/** A tile's icon: the device's own; a group looks like its members; a text, date, button or counter of one's own by what it is. */
export function iconOf(d: Device, p: Part): IconName {
  if (isIconName(d.icon)) return d.icon;
  const h = d.helper;
  if (h?.of) return kindIcon(GROUP_KIND[h.of]);
  const own = h && ['text', 'date_time', 'button', 'counter', 'alarm'].includes(h.type ?? '') ? p.capabilities[0]?.capability : undefined;
  return own ? capIcon(own) : kindIcon(partKind(d, p), p);
}

/** Capabilities kept out of the way: shown on the device page under "Details". */
export const DIAGNOSTIC = new Set(['battery', 'signal', 'identify']);

/** The values a sensor tile shows, `capability.value`, most important first: one text, as the first load carries it. */
const SENSOR_VALUES = (
  'smoke.detected carbon_monoxide.detected water_leak.leak ups.state storage_health.state contact.open occupancy.occupied camera.motion camera.person ' +
  'co2_measurement.co2 pm25_measurement.pm25 air_quality.level temperature_measurement.temperature humidity_measurement.humidity ' +
  'illuminance_measurement.illuminance power_measurement.power energy_meter.imported pm10_measurement.pm10 tvoc_measurement.tvoc ' +
  'pressure_measurement.pressure flag.on figure.value processor.usage internet_connection.state internet_line.state data_rate.received ' +
  'speed_test.download speed_test.upload speed_test.latency reachability.reachable network_clients.count dns_queries.blocked_share dns_queries.queries ' +
  'ups.runtime ups.load carbon_intensity.intensity rain_radar.rain rain_radar.distance electricity_price.price calendar.event calendar.next_event ' +
  'web_value.text language_model.answer speech.voice presence.present network_access.allowed printer.state printer.reasons supply_level.state ' +
  'supply_level.level operational_state.state ev_charger.state ev_charger.power vehicle.charge_level vehicle.fuel_level vehicle.range ' +
  'energy_storage.level energy_storage.state water_meter.volume gas_meter.volume heat_meter.energy state_time.time home_energy.energy_today ' +
  'home_energy.cost_today surplus.power grid_mix.fossil_free workday.today storage.free'
)
  .split(' ')
  .map((x) => x.split('.') as [string, string]);

export function sensorValues(part: Part): [string, string][] {
  return SENSOR_VALUES.filter(([c]) => has(part, c));
}

export type TileKind = 'weather' | 'solar' | 'remote_ir' | 'switch' | 'choice' | 'thermostat' | 'cover' | 'lock' | 'alarm' | 'media' | 'vacuum' | 'valve' | 'siren' | 'timer' | 'wakeup' | 'number' | 'counter' | 'press' | 'wake' | 'text' | 'date' | 'sensor' | 'button' | 'chooser' | 'plain' | 'list';

export interface TileSpec {
  key: string;
  device: Device;
  part: Part;
  kind: TileKind;
}

/** What kind of tile a part has. */
export function tileKind(p: Part): TileKind {
  if (has(p, 'list')) return 'list';
  if (has(p, 'thermostat')) return 'thermostat';
  if (has(p, 'onoff')) return 'switch';
  if (has(p, 'choice')) return 'choice';
  // A wake-up alarm (the capability `alarm`, not an alarm panel's).
  if (has(p, 'alarm')) return 'wakeup';
  for (const [cap, kind] of [['window_covering', 'cover'], ['lock', 'lock'], ['alarm_panel', 'alarm'], ['media_playback', 'media'], ['vacuum', 'vacuum'], ['valve', 'valve'], ['siren', 'siren'], ['timer', 'timer'], ['number', 'number'], ['counter', 'counter'], ['push_button', 'press'], ['text', 'text'], ['date_time', 'date']] as const)
    if (has(p, cap)) return kind;
  // A machine that is only woken: its tile wakes it.
  if (has(p, 'wake_on_lan') && !has(p, 'reachability')) return 'wake';
  if (sensorValues(p).length) return 'sensor';
  if (has(p, 'button')) return 'button';
  if (has(p, 'light_effect') || has(p, 'stored_scenes')) return 'chooser';
  return 'plain';
}

/** The tiles of a device: one per part that can be switched, else one for the device. */
export function tilesOf(d: Device): TileSpec[] {
  if (isRemoteDevice(d)) return [{ key: `${d.id}/${d.parts[0]!.id}`, device: d, part: d.parts[0]!, kind: 'remote_ir' }];
  // A forecast is one tile, whatever its parts.
  if ((isWeather(d) || isSolarForecast(d)) && d.parts[0]) return [{ key: `${d.id}/${d.parts[0].id}`, device: d, part: d.parts[0], kind: isWeather(d) ? 'weather' : 'solar' }];
  const switchable = d.parts.filter((p) => has(p, 'onoff') && !has(p, 'thermostat'));
  if (switchable.length > 1) return switchable.map((p) => ({ key: `${d.id}/${p.id}`, device: d, part: p, kind: 'switch' }));
  const main = switchable[0] ?? d.parts.find((p) => tileKind(p) !== 'plain') ?? d.parts[0];
  if (!main) return [];
  // A remote with several buttons is one tile.
  return [{ key: `${d.id}/${main.id}`, device: d, part: main, kind: tileKind(main) }];
}

/** Whether a reading can be trusted as current. */
export const trusted = (r: Reading | undefined) => !!r && (r.quality === 'fresh' || r.quality === 'stale') && r.data !== undefined;

export interface KindGroup {
  kind: string;
  targets: { device: string; part: string }[];
}

/** Parts that can be switched in a place, grouped by kind, for "all lights off". */
/** Blinds, shutters and curtains of a list by kind, two or more of a kind. */
export function coverGroups(list: Device[]): KindGroup[] {
  const m = new Map<string, KindGroup>();
  for (const d of list)
    for (const p of d.parts) {
      if (!has(p, 'window_covering')) continue;
      const k = partKind(d, p);
      if (!m.has(k)) m.set(k, { kind: k, targets: [] });
      m.get(k)!.targets.push({ device: d.id, part: p.id });
    }
  return [...m.values()].filter((g) => g.targets.length >= 2);
}

export function switchGroups(list: Device[]): KindGroup[] {
  const m = new Map<string, KindGroup>();
  for (const d of list)
    for (const p of d.parts) {
      if (!has(p, 'onoff')) continue;
      const k = partKind(d, p);
      if (!m.has(k)) m.set(k, { kind: k, targets: [] });
      m.get(k)!.targets.push({ device: d.id, part: p.id });
    }
  return [...m.values()].filter((g) => g.targets.length >= 2);
}
