// Where the sun is in the sky at a place and a moment: its azimuth (degrees
// clockwise from north) and its elevation (degrees above the horizon), by the
// usual approximation of the sun's position (good to a fraction of a degree,
// far more than a plan needs). Worked out in the browser; the hub sends only
// the home's location.

const rad = Math.PI / 180;

export interface Sun {
  azimuth: number;
  elevation: number;
}

export function sunAt(date: Date, latitude: number, longitude: number): Sun {
  // Days since J2000.0.
  const d = date.getTime() / 86400000 - 10957.5;
  const g = (357.529 + 0.98560028 * d) * rad;
  const q = 280.459 + 0.98564736 * d;
  const l = (q + 1.915 * Math.sin(g) + 0.02 * Math.sin(2 * g)) * rad;
  const e = (23.439 - 0.00000036 * d) * rad;
  const ra = Math.atan2(Math.cos(e) * Math.sin(l), Math.cos(l));
  const dec = Math.asin(Math.sin(e) * Math.sin(l));
  const gmst = (18.697374558 + 24.06570982441908 * d) % 24;
  const lst = (gmst * 15 + longitude) * rad;
  const ha = lst - ra;
  const lat = latitude * rad;
  const el = Math.asin(Math.sin(lat) * Math.sin(dec) + Math.cos(lat) * Math.cos(dec) * Math.cos(ha));
  const az = Math.atan2(-Math.sin(ha), Math.tan(dec) * Math.cos(lat) - Math.sin(lat) * Math.cos(ha));
  return { azimuth: ((az / rad) % 360 + 360) % 360, elevation: el / rad };
}

/** How dark the plan is drawn, 0 by day to 1 at night, from the sun's elevation (civil twilight between). */
export function darkness(elevation: number): number {
  if (elevation >= 0) return 0;
  if (elevation <= -6) return 1;
  return -elevation / 6;
}
