// The one event connection to the core, /ws/v1/events (the protocol is in
// contracts/api/openapi.yaml, info.description). This module only keeps the
// socket alive and passes messages on; state/live.ts decides what to
// subscribe to and what the address names (a page in panel mode names its
// wall panel). A ping every 110 s finds a dead connection that the browser
// has not noticed, and keeps the core from pinging the page (it pings after
// 120 s of silence) and Remote Link from closing it (after 300 s); a closed
// one is opened again with growing pauses.
import { eventsPath, wsUrl } from './client';

export interface ServerMessage {
  type?: string;
  topic?: string;
  data?: unknown;
  error?: { code?: string; message?: string; opens?: string };
}

export type ConnectionState = 'idle' | 'connecting' | 'open' | 'closed';

export interface EventHandlers {
  open(): void;
  message(m: ServerMessage): void;
  state(s: ConnectionState): void;
  /** The socket closed before it opened: the core is down, or the session ended. */
  failed(): void;
}

/** Under the core's 120 s of silence before it pings, and Remote Link's 300 s before it closes a visitor's connection. */
export const PING_EVERY = 110_000;
const PONG_WITHIN = 10_000;
const BACKOFF_MIN = 1_000;
const BACKOFF_MAX = 15_000;

/** In a demo told in another language (demo/start.tsx): every message passes here before the page hears it. */
let told: ((m: ServerMessage) => ServerMessage) | undefined;
export function tellIn(f: typeof told) {
  told = f;
}

export class EventConnection {
  private ws: WebSocket | undefined;
  private attempt = 0;
  private retryTimer: ReturnType<typeof setTimeout> | undefined;
  private pingTimer: ReturnType<typeof setInterval> | undefined;
  private pongTimer: ReturnType<typeof setTimeout> | undefined;
  private running = false;

  constructor(
    private readonly h: EventHandlers,
    /** What the address adds to the path, asked each time it is opened. */
    private readonly query: () => string,
  ) {}

  start() {
    if (this.running) return;
    this.running = true;
    this.connect();
  }

  stop() {
    this.running = false;
    clearTimeout(this.retryTimer);
    this.clearPing();
    const ws = this.ws;
    this.ws = undefined;
    ws?.close();
    this.h.state('idle');
  }

  /** Try again at once: the browser is back online or the tab is shown. */
  kick() {
    if (!this.running || this.ws) return;
    clearTimeout(this.retryTimer);
    this.attempt = 0;
    this.connect();
  }

  get isOpen() {
    return this.ws?.readyState === WebSocket.OPEN;
  }

  send(msg: object): boolean {
    const ws = this.ws;
    if (!ws || ws.readyState !== WebSocket.OPEN) return false;
    ws.send(JSON.stringify(msg));
    return true;
  }

  private connect() {
    this.h.state('connecting');
    let opened = false;
    let ws: WebSocket;
    try {
      ws = new WebSocket(wsUrl(eventsPath + this.query()));
    } catch {
      this.scheduleRetry();
      return;
    }
    this.ws = ws;
    ws.onopen = () => {
      opened = true;
      this.attempt = 0;
      this.h.state('open');
      this.startPing();
      this.h.open();
    };
    ws.onmessage = (e) => {
      if (typeof e.data !== 'string') return;
      let m: ServerMessage;
      try {
        m = JSON.parse(e.data) as ServerMessage;
      } catch {
        return;
      }
      if (m.type === 'pong') {
        clearTimeout(this.pongTimer);
        return;
      }
      this.h.message(told ? told(m) : m);
    };
    ws.onclose = () => {
      if (this.ws !== ws) return;
      this.ws = undefined;
      this.clearPing();
      if (!this.running) return;
      this.h.state('closed');
      if (!opened) this.h.failed();
      this.scheduleRetry();
    };
  }

  private scheduleRetry() {
    const delay = Math.min(BACKOFF_MAX, BACKOFF_MIN * 2 ** this.attempt++);
    this.retryTimer = setTimeout(() => this.connect(), delay);
  }

  private startPing() {
    this.clearPing();
    this.pingTimer = setInterval(() => {
      if (!this.send({ op: 'ping' })) return;
      clearTimeout(this.pongTimer);
      this.pongTimer = setTimeout(() => this.ws?.close(), PONG_WITHIN);
    }, PING_EVERY);
  }

  private clearPing() {
    clearInterval(this.pingTimer);
    clearTimeout(this.pongTimer);
  }
}
