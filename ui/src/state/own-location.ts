// Where this phone is, sent while the page is open (docs/contracts/api.md,
// "Zones and the map"): only when the person lets their own phone say where
// they are (Session.own_location), only on a secure page, and only in a
// browser the person allowed to tell, so that a laptop that was never asked
// says nothing. A place goes when the phone moved 50 m or more, at most every
// 30 s, and every 5 minutes while it stays; nothing while the page is hidden.
// Loaded only for a person who lets it.
import { whereabouts } from '../people/whereabouts';
import { session } from './system';

const MOVED_M = 50;
const AT_MOST_MS = 30_000;
const AGAIN_MS = 5 * 60_000;

let watch: number | null = null;
let last: { latitude: number; longitude: number; at: number } | null = null;
let sending = false;
let listening = false;

/** Whether this browser can tell at all: a secure page with a location. */
export const canTell = () => 'geolocation' in navigator && window.isSecureContext;

function metres(a: { latitude: number; longitude: number }, b: { latitude: number; longitude: number }) {
  const r = (d: number) => (d * Math.PI) / 180;
  const h = Math.sin(r(b.latitude - a.latitude) / 2) ** 2 + Math.cos(r(a.latitude)) * Math.cos(r(b.latitude)) * Math.sin(r(b.longitude - a.longitude) / 2) ** 2;
  return 2 * 6_371_008.8 * Math.asin(Math.min(1, Math.sqrt(h)));
}

async function send(p: GeolocationPosition) {
  const me = session.peek()?.person.id;
  if (!me || !session.peek()?.own_location || sending) return;
  const here = { latitude: p.coords.latitude, longitude: p.coords.longitude };
  const now = Date.now();
  const moved = !last || metres(last, here) >= MOVED_M;
  const due = !last || now - last.at >= AGAIN_MS;
  if (!(moved || due) || (last && now - last.at < AT_MOST_MS)) return;
  sending = true;
  try {
    await whereabouts.sendLocation(me, { ...here, accuracy: Math.max(0, Math.round(p.coords.accuracy || 0)) });
    last = { ...here, at: now };
  } catch {
    /* sent again with the next place */
  } finally {
    sending = false;
  }
}

function begin() {
  if (watch !== null || document.visibilityState !== 'visible') return;
  watch = navigator.geolocation.watchPosition((p) => void send(p), () => stop(), { enableHighAccuracy: true, maximumAge: 30_000, timeout: 60_000 });
}

function stop() {
  if (watch !== null) navigator.geolocation.clearWatch(watch);
  watch = null;
}

/** Starts following this phone's place, when the browser was allowed already. */
export async function follow(): Promise<void> {
  if (!canTell() || !session.peek()?.own_location) return;
  if (!listening) {
    listening = true;
    document.addEventListener('visibilitychange', () => {
      if (document.visibilityState === 'visible' && session.peek()?.own_location) void follow();
      else stop();
    });
  }
  try {
    const st = await navigator.permissions.query({ name: 'geolocation' as PermissionName });
    if (st.state === 'granted') begin();
  } catch {
    /* without the Permissions API, the person's own button asks */
  }
}

/** Asks the browser for this phone's place, as the person's own button does: resolves whether it may tell. */
export function ask(): Promise<boolean> {
  return new Promise((resolve) => {
    if (!canTell()) return resolve(false);
    navigator.geolocation.getCurrentPosition(
      (p) => {
        last = null;
        void send(p);
        begin();
        resolve(true);
      },
      () => resolve(false),
      { enableHighAccuracy: true, maximumAge: 30_000, timeout: 30_000 },
    );
  });
}

/** Stops following: the person turned it off, or signed out. */
export function stopFollowing() {
  stop();
  last = null;
}
