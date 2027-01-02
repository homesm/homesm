// A camera's latest still, as its card and the sheet it opens show it
// (docs/contracts/api.md, "A camera's still"). One feed for each camera
// looked at, shared by everything that shows it here: it asks the core while
// something of it is on the screen, when its still turns 10 s old (a minute
// for a camera behind its maker's cloud: parts.ts, `everyOf`), and at once for a new one when the camera reports something or a person asks.
// Nothing is asked for a card scrolled away, a page in the background or
// under a wall panel's clock, and a camera on a battery is never asked by
// the clock. The last still is held as an object address, taken back when a
// newer one is there or nothing shows the camera any more.
import { signal, type Signal } from '@preact/signals';
import { useEffect, useRef, useState } from 'preact/hooks';
import { ApiError, apiUrl, errorOf } from '../api/client';
import type { Activity, Device, Part } from '../api/types';
import { lastEvents, useLastEvents } from '../home/feeds';
import { has } from '../home/model';
import { reading } from '../state/live';
import { covered, panel } from '../state/panel';
import { num, relative, timeNow, when } from '../text/format';
import { t } from '../text/t';
import { everyOf, onBattery } from './parts';

/** A still younger than this is given again to who asks for a new one. */
export const SOONEST = 3_000;
/** How long "Someone rang" stands after a doorbell was pressed. */
export const RANG = 60_000;

export interface Still {
  /** Its object address. */
  url: string;
  /** When it was taken by this browser's clock, from its age. */
  at: number;
  /** When it was taken, as the core says it. */
  taken: string;
  /** Whether the camera answers now; else this is its last still. */
  answering: boolean;
}

/** Why there is no still: a camera on a battery nobody asked yet, one that does not answer, one this wall panel does not show, one that takes none. */
export type Without = 'asleep' | 'silent' | 'hidden' | 'unfit';

export interface Held {
  still?: Still;
  without?: Without;
}

/** What a refusal says of the camera; nothing for one that says nothing of it (the hub away, too many cameras asked at once). */
export function withoutOf(code: string): Without | undefined {
  if (code === 'device_unavailable' || code === 'module_unavailable') return 'silent';
  if (code === 'forbidden') return 'hidden';
  if (code === 'not_found' || code === 'unsupported_command') return 'unfit';
  return undefined;
}

/** How long to wait after an answer: until its still is as old as `every`, or that long for a camera that does not answer; a moment more, so that the core does not give the same one again. */
export const nextIn = (s: Still | undefined, now: number, every: number) => 100 + (s?.answering ? Math.min(every, Math.max(1000, s.at + every - now)) : every);

/** Whether the browser can draw the picture; read with it, so that it takes the place of the one before at once. */
async function drawable(url: string): Promise<boolean> {
  if (typeof Image !== 'function') return true;
  const img = new Image();
  img.src = url;
  return img.decode().then(
    () => true,
    () => false,
  );
}

class Feed {
  readonly held: Signal<Held> = signal({});
  /** Whether an answer is awaited. */
  readonly busy = signal(false);
  /** What shows it here, and what of that is on the screen and wants it renewed. */
  users = 0;
  private lookers = 0;
  private timer: ReturnType<typeof setTimeout> | undefined;
  /** Since when a new one is wanted: a still from before does not do. */
  private wanted: number | undefined;
  /** Asked once more for that one already. */
  private again = false;
  private stop = new AbortController();

  constructor(
    private readonly path: string,
    private readonly part: string,
    private readonly battery: boolean,
    private readonly every: number,
  ) {}

  /** Something that shows it is on the screen, until the answer is called. */
  look(): () => void {
    this.lookers++;
    if (this.lookers === 1) this.go();
    return () => {
      this.lookers--;
      if (this.lookers === 0) clearTimeout(this.timer);
    };
  }

  /** Looked at (again): asked now when there is none, or it is old; else in its time. */
  private go() {
    const s = this.held.peek().still;
    // The core gives a camera on a battery's last still and does not wake it.
    if (s && !this.battery && Date.now() - s.at < this.every) this.later(nextIn(s, Date.now(), this.every));
    else void this.ask();
  }

  private later(ms: number) {
    clearTimeout(this.timer);
    this.timer = setTimeout(() => void this.ask(), ms);
  }

  /** A new one, taken from now on: a person asks, or the camera reported something. */
  fresh() {
    // Two that show it say the same in one moment.
    if (this.wanted !== undefined && Date.now() - this.wanted < 1000) return;
    this.wanted = Date.now();
    this.again = false;
    void this.ask();
  }

  private async ask() {
    // Asked for while an answer is on its way: the end of that one sees what is still wanted.
    if (this.busy.peek()) return;
    clearTimeout(this.timer);
    this.busy.value = true;
    const stop = this.stop.signal;
    const wanted = this.wanted;
    let wait: number | undefined;
    try {
      this.put(await this.read(wanted !== undefined, stop));
    } catch (e) {
      if (stop.aborted) return;
      const why = e instanceof ApiError ? withoutOf(e.code) : undefined;
      if (why) this.put({ without: why });
      if (e instanceof ApiError && e.retryAfter) wait = e.retryAfter * 1000;
    } finally {
      this.busy.value = false;
    }
    if (stop.aborted) return;
    const { still: s, without } = this.held.peek();
    // Pressed or reported meanwhile: asked for that one now.
    if (this.wanted !== wanted) return void this.ask();
    // The one given again was taken before what the camera reported: once more, when the core asks the camera again.
    if (wanted !== undefined && s?.answering && s.at < wanted && !this.again && this.lookers > 0) {
      this.again = true;
      return this.later(Math.max(0, s.at + SOONEST - Date.now()) + 100);
    }
    this.wanted = undefined;
    // One not shown here, or that takes none, is asked when it is looked at anew.
    if (this.lookers > 0 && !this.battery && without !== 'hidden' && without !== 'unfit') this.later(wait ?? nextIn(s, Date.now(), this.every));
  }

  private async read(fresh: boolean, stop: AbortSignal): Promise<Held> {
    const q = new URLSearchParams();
    if (this.part !== 'main') q.set('part', this.part);
    if (fresh) q.set('new', 'true');
    // A page in panel mode names its panel: only the cameras its own screen shows.
    const pn = panel.peek();
    if (pn) q.set('panel', pn.id ?? '');
    const query = q.toString();
    const r = await fetch(apiUrl(this.path + (query && `?${query}`)), { credentials: 'same-origin', headers: { 'X-Requested-With': 'homesm' }, signal: stop });
    if (r.status === 204) return { without: 'asleep' };
    if (!r.ok) throw errorOf(r.status, await r.json().catch(() => null));
    const answering = r.headers.get('X-Still-Answering') !== 'false';
    const taken = r.headers.get('X-Still-Taken') ?? '';
    const at = Date.now() - Number(r.headers.get('Age') ?? 0) * 1000;
    const body = await r.blob();
    const was = this.held.peek().still;
    // The same one given again.
    if (was && was.taken === taken) return { still: { ...was, answering } };
    const url = URL.createObjectURL(body);
    const drawn = await drawable(url);
    if (drawn && !stop.aborted) return { still: { url, at, taken, answering } };
    URL.revokeObjectURL(url);
    if (stop.aborted) throw new DOMException('gone', 'AbortError');
    // A picture this browser cannot draw is none.
    return was ? { still: { ...was, answering: false } } : { without: 'silent' };
  }

  private put(next: Held) {
    const was = this.held.peek().still;
    this.held.value = next;
    if (was && was.url !== next.still?.url) URL.revokeObjectURL(was.url);
  }

  /** Nothing shows it any more: its picture is let go. */
  end() {
    clearTimeout(this.timer);
    this.stop.abort();
    this.stop = new AbortController();
    this.wanted = undefined;
    this.put({});
  }
}

const feeds = new Map<string, Feed>();

/** The feed of a camera while something shows it; `looking` while that is on the screen. */
export function useStill(device: Device, part: Part, looking: boolean): { held: Held; busy: boolean; fresh: () => void } {
  const key = `${device.id}/${part.id}`;
  let feed = feeds.get(key);
  if (!feed) {
    feed = new Feed(`/devices/${encodeURIComponent(device.id)}/still`, part.id, onBattery(device), everyOf(part));
    feeds.set(key, feed);
  }
  const f = feed;
  useEffect(() => {
    f.users++;
    feeds.set(key, f);
    return () => {
      f.users--;
      if (f.users > 0) return;
      f.end();
      if (feeds.get(key) === f) feeds.delete(key);
    };
  }, [f]);
  useEffect(() => (looking ? f.look() : undefined), [f, looking]);
  return { held: f.held.value, busy: f.busy.value, fresh: () => f.fresh() };
}

/** Whether an element is on the screen of someone who may look: in the view, on a page that shows, not under a wall panel's clock. */
export function useOnScreen(ref: { current: Element | null }): boolean {
  const [inView, setInView] = useState(typeof IntersectionObserver !== 'function');
  const [shows, setShows] = useState(() => document.visibilityState !== 'hidden');
  useEffect(() => {
    const el = ref.current;
    if (!el || typeof IntersectionObserver !== 'function') return;
    const io = new IntersectionObserver((seen) => {
      const last = seen[seen.length - 1];
      if (last) setInView(last.isIntersecting);
    });
    io.observe(el);
    return () => io.disconnect();
  }, []);
  useEffect(() => {
    const f = () => setShows(document.visibilityState !== 'hidden');
    document.addEventListener('visibilitychange', f);
    return () => document.removeEventListener('visibilitychange', f);
  }, []);
  return inView && shows && !covered.value;
}

// ---- what the camera reports ----

/** What a camera's card says it reports, the most telling first. */
export const REPORTS = ['person', 'vehicle', 'animal', 'motion'] as const;
export type Report = 'rang' | (typeof REPORTS)[number];

const PRESSED = new Set(['pressed', 'multi_pressed', 'long_pressed']);

/** When a doorbell was last pressed, from its last event. */
export function rangAt(e: Activity | undefined): number | undefined {
  if (!e || e.capability !== 'button' || !PRESSED.has(e.value ?? '')) return undefined;
  const at = Date.parse(e.at);
  return Number.isNaN(at) ? undefined : at;
}

/** What is said now: a ring for a minute, else what the camera sees. */
export function reports(seen: ReadonlySet<Report>, rang: number | undefined, now: number): Report | undefined {
  if (rang !== undefined && now - rang < RANG) return 'rang';
  return REPORTS.find((x) => seen.has(x));
}

interface Reported {
  seen: ReadonlySet<Report>;
  rang?: number;
}

/** Whether something is reported now that was not before; an old press read late is no news. */
export const isNews = (was: Reported, is: Reported, now: number) => (is.rang !== undefined && is.rang > (was.rang ?? 0) && now - is.rang < RANG) || [...is.seen].some((x) => !was.seen.has(x));

/** What a camera reports now; `onNews` is called when that is something new, while it shows. */
export function useReports(device: Device, part: Part, onNews: () => void): Report | undefined {
  const rings = device.parts.some((p) => has(p, 'button'));
  useLastEvents(rings ? [device.id] : []);
  const rang = rings ? rangAt(lastEvents.value.get(device.id)) : undefined;
  const seen = new Set<Report>(
    REPORTS.filter((v) => {
      const r = reading(device.id, part.id, 'camera', v).value;
      return r?.quality === 'fresh' && r.data === true;
    }),
  );
  const [, over] = useState(0);
  const now = Date.now();
  // "Someone rang" ends by itself.
  useEffect(() => {
    if (rang === undefined || now - rang >= RANG) return;
    const tm = setTimeout(() => over((x) => x + 1), rang + RANG - now);
    return () => clearTimeout(tm);
  }, [rang]);
  const was = useRef<Reported>();
  const key = [...seen, rang ?? ''].join();
  useEffect(() => {
    const is = { seen, rang };
    // What it reported before the card was there is no news: the card asks for its picture anyway.
    const news = !!was.current && isNews(was.current, is, Date.now());
    was.current = is;
    if (news) onNews();
  }, [key]);
  return reports(seen, rang, now);
}

// ---- its age ----

let passing: ReturnType<typeof setInterval> | undefined;
/** Moves on every second, by a timer that runs only while the age of a picture under a minute old is drawn. */
const seconds: Signal<number> = signal(0, {
  watched() {
    passing = setInterval(() => seconds.value++, 1000);
  },
  unwatched() {
    clearInterval(passing);
  },
});

const MINUTE = 60_000;

/** A picture's age: "Now", "8 s ago", "3 minutes ago"; for a camera that does not answer, since when. */
export function ageText(s: Still, now: number): string {
  if (!s.answering) return t('camera.silent_from', { time: when(s.taken) });
  const age = Math.max(0, now - s.at);
  if (age < 5000) return t('camera.now');
  if (age < MINUTE) return t('camera.seconds_ago', { seconds: num(Math.floor(age / 1000)) });
  return relative(s.at, now);
}

/** {@link ageText}, moving on by itself. */
export function Age({ still }: { still: Still }) {
  if (!still.answering) return ageText(still, 0);
  if (Date.now() - still.at < MINUTE) void seconds.value;
  else timeNow();
  return ageText(still, Date.now());
}
