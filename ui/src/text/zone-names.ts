// What a time zone is called. A browser lists some zones by the first name
// they had (Chrome: Europe/Kiev, Asia/Calcutta), which the IANA time zone
// database keeps only as links to today's. People read and find a zone by
// today's name; a home's is saved as the browser names it, since every browser
// and the core know the old names, and a browser may not know a new one. Kept
// apart from format.ts, which is in the first load: what shows a zone loads
// later.

/** Today's names of the zones browsers still list by an old one: every name of V8's list that the database's `zone.tab` does not have. */
const RENAMED: Record<string, string> = {
  'Europe/Kiev': 'Europe/Kyiv',
  'Asia/Calcutta': 'Asia/Kolkata',
  'Asia/Saigon': 'Asia/Ho_Chi_Minh',
  'Asia/Katmandu': 'Asia/Kathmandu',
  'Asia/Rangoon': 'Asia/Yangon',
  'America/Godthab': 'America/Nuuk',
  'America/Coral_Harbour': 'America/Atikokan',
  'Atlantic/Faeroe': 'Atlantic/Faroe',
  'Pacific/Ponape': 'Pacific/Pohnpei',
  'Pacific/Truk': 'Pacific/Chuuk',
  'Pacific/Enderbury': 'Pacific/Kanton',
  'Africa/Asmera': 'Africa/Asmara',
  'America/Buenos_Aires': 'America/Argentina/Buenos_Aires',
  'America/Catamarca': 'America/Argentina/Catamarca',
  'America/Cordoba': 'America/Argentina/Cordoba',
  'America/Jujuy': 'America/Argentina/Jujuy',
  'America/Mendoza': 'America/Argentina/Mendoza',
  'America/Indianapolis': 'America/Indiana/Indianapolis',
  'America/Louisville': 'America/Kentucky/Louisville',
};

/** A zone by today's name. */
export const nameOf = (zone: string) => RENAMED[zone] ?? zone;

/** A zone's name as people read it: Europe/Kiev, "Europe/Kyiv"; America/New_York, "America/New York". */
export const zoneText = (zone: string) => nameOf(zone).replace(/_/g, ' ');

/** Whether two names are the same zone's, one of them perhaps its old one. */
export const sameZone = (a: string, b: string) => nameOf(a) === nameOf(b);

/** Zones that are known, and shown where one is saved, but not in the lists to choose from (the core's list is `NOT_OFFERED` in crates/homesm-base/src/tzdata.rs). */
const NOT_OFFERED = new Set([
  ...['Anadyr', 'Barnaul', 'Chita', 'Irkutsk', 'Kamchatka', 'Khandyga', 'Krasnoyarsk', 'Magadan', 'Novokuznetsk', 'Novosibirsk', 'Omsk', 'Sakhalin', 'Srednekolymsk', 'Tomsk', 'Ust-Nera', 'Vladivostok', 'Yakutsk', 'Yekaterinburg', 'Pyongyang', 'Damascus', 'Tehran'].map((c) => `Asia/${c}`),
  ...['Astrakhan', 'Kaliningrad', 'Kirov', 'Moscow', 'Samara', 'Saratov', 'Ulyanovsk', 'Volgograd', 'Minsk'].map((c) => `Europe/${c}`),
  'America/Havana',
]);

/** Of these zones those offered to choose from, each once, in the order of today's names. */
export const offered = (zones: string[]) =>
  [...new Map(zones.map((z) => [nameOf(z), z])).entries()]
    .filter(([n]) => !NOT_OFFERED.has(n))
    .sort(([a], [b]) => (a < b ? -1 : 1))
    .map(([, z]) => z);
