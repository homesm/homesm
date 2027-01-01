// A card someone made, a chunk of its own (docs/contracts/cards.md): its page
// stands in a frame whose sandbox gives it an origin of its own, so it
// reaches nothing of HomeSM's page, and the core serves it with nothing
// loaded and nothing sent. The two speak over one channel: this side hands
// it the devices the person chose for it, as they are now and in words, what
// the person set, the colours of the look, the language and the size; and
// carries out what it asks for: a command to one of those devices, only when
// the card says that it sends them, with the rights of whoever looks, asked
// about first for a protected kind; opening the page of one of them; and how
// high it wants to be at the whole width. A card that is not here, or fails,
// says so while the screen is arranged, and is not in the way otherwise.
import { useEffect, useRef, useState } from 'preact/hooks';
import { effect, useSignal } from '@preact/signals';
import { useLocation } from 'wouter-preact';
import type { CardPart, Device, MadeCard, Part } from '../../api/types';
import { api } from '../../api/client';
import { isProtected, send } from '../../controls/more';
import { unreachable, valueDef, valueText } from '../../controls/values';
import { partOutcome } from '../../state/commands';
import { reading } from '../../state/live';
import { dark, drawn } from '../../state/look';
import { capabilities, may } from '../../state/system';
import { convert, displayUnit, unitSymbol } from '../../text/format';
import { commandName, partName } from '../../text/names';
import { lang, t } from '../../text/t';
import type { CardOf, CardSize } from '../cards';
import { useMadeCards } from '../made';
import { deviceById, has, partKind, placeName, trusted } from '../model';
import { arranging } from '../screen';
import { Frame, type CardProps } from './frame';
import './made.css';

/** Commands a card may send in ten seconds, so that a mistake in it floods nothing. */
const PACE = 10;
const PACE_MS = 10_000;
/** How high a card may ask to be at the whole width, in pixels. */
const HEIGHT: [number, number] = [60, 1200];
/** How long a card waits to hear how a command ended. */
const OUTCOME_MS = 15_000;

/** The colours of the look a card draws with: tokens.css's, by their names there. */
const COLOURS = (
  '--bg --surface --surface-2 --surface-3 --border --border-strong --text --text-2 --text-3 --text-on-accent --accent --accent-hover --accent-soft --accent-text ' +
  '--ok --ok-soft --warn --warn-soft --danger --danger-soft --info --info-soft --on --on-soft --on-text --chart-1 --chart-2 --chart-3 --chart-4 --font'
).split(' ');

interface Given {
  id: string;
  device: Device;
  part: Part;
}

/** The device and part a choice names: its part, else the first that has what the card needs. */
export function givenOf(c: CardPart, capability: string): Given | undefined {
  const device = deviceById.value.get(c.device);
  const part = c.part ? device?.parts.find((p) => p.id === c.part) : device?.parts.find((p) => has(p, capability));
  return device && part ? { id: `${device.id}/${part.id}`, device, part } : undefined;
}

/** A device as a card is told of it: every value its part has, as it is and in words. */
function told({ id, device, part }: Given) {
  const values: Record<string, Record<string, unknown>> = {};
  for (const { capability } of part.capabilities) {
    for (const v of capabilities.value.get(capability)?.values ?? []) {
      const r = reading(device.id, part.id, capability, v.id).value;
      const known = trusted(r);
      const data = known ? r!.data : null;
      const unit = valueDef(capability, v.id)?.unit;
      const shown = typeof data === 'number' && unit ? displayUnit(unit, data) : undefined;
      (values[capability] ??= {})[v.id] = {
        data,
        text: known ? valueText(capability, v.id, data) : null,
        // A number as this person reads it, and its unit.
        ...(shown && unit ? { number: convert(data as number, unit, shown), unit: unitSymbol(shown) } : typeof data === 'number' ? { number: data, unit: '' } : {}),
        fresh: r?.quality === 'fresh',
        at: r?.at ?? null,
      };
    }
  }
  return {
    id,
    name: partName(device, part),
    room: placeName(device.place),
    kind: partKind(device, part) || null,
    answers: !unreachable(device),
    values,
  };
}

/** What a person chose of a card, with what it is until they do. */
export function settingsOf(made: MadeCard, card: CardOf<'marketplace'>): Record<string, unknown> {
  const own = (card.options.settings ?? {}) as Record<string, unknown>;
  return Object.fromEntries(
    (made.document.settings ?? []).map((s) => {
      const v = own[s.id];
      const fits =
        s.type === 'switch'
          ? typeof v === 'boolean'
          : s.type === 'number'
            ? typeof v === 'number' && (s.min === undefined || v >= s.min) && (s.max === undefined || v <= s.max)
            : s.type === 'choice'
              ? s.choices?.some((c) => c.id === v)
              : s.type === 'colour'
                ? typeof v === 'string' && /^#[0-9a-f]{6}$/.test(v)
                : typeof v === 'string';
      return [s.id, fits ? v : s.default];
    }),
  );
}

export function MadeCardView({ card, size }: CardProps<'marketplace'>) {
  const list = useMadeCards();
  const made = list?.find((c) => c.item === card.options.item);
  if (!made) {
    // Read and not there: removed, or its publisher is gone.
    if (list && arranging.value) return <Frame icon="cart" name={card.name || t('edit.type_marketplace')} state={t('made.gone')} tone="is-off" />;
    // Its place is kept until the cards are read; one that is gone leaves none (made.css).
    return list ? null : <span />;
  }
  return <Made made={made} card={card} size={size} key={made.address} />;
}

function Made({ made, card, size }: { made: MadeCard; card: CardOf<'marketplace'>; size: CardSize }) {
  const [, go] = useLocation();
  const frame = useRef<HTMLIFrameElement>(null);
  const port = useRef<MessagePort | null>(null);
  const [height, setHeight] = useState<number>();
  const [failed, setFailed] = useState('');
  const doc = made.document;
  const chosen = (card.options.devices ?? {}) as Record<string, CardPart[]>;
  // What the card may speak of: the devices chosen for it, and no other.
  const given = () => new Map((doc.devices ?? []).flatMap((s) => (chosen[s.id] ?? []).flatMap((c) => givenOf(c, s.capability) ?? [])).map((g) => [g.id, g]));
  const missing = (doc.devices ?? []).filter((s) => !s.optional && !(chosen[s.id] ?? []).some((c) => givenOf(c, s.capability)));

  const state = () => {
    const css = getComputedStyle(document.documentElement);
    return {
      colours: Object.fromEntries(COLOURS.map((k) => [k, css.getPropertyValue(k).trim()])),
      dark: dark.value,
      language: lang.value,
      direction: document.documentElement.dir === 'rtl' ? 'rtl' : 'ltr',
      size,
      name: card.name || doc.name,
      settings: settingsOf(made, card),
      devices: Object.fromEntries(
        (doc.devices ?? []).map((s) => {
          const all = (chosen[s.id] ?? []).flatMap((c) => givenOf(c, s.capability) ?? []).map(told);
          return [s.id, s.many ? all : (all[0] ?? null)];
        }),
      ),
    };
  };
  // The newest of both, for the handlers that live as long as the frame.
  const now = useRef({ state, given });
  now.current = { state, given };
  // What is no signal, the card's options and size, as one: a device chosen while the card shows is followed from then on.
  const asked = useSignal('');
  const own = JSON.stringify([card, size]);
  useEffect(() => void (asked.value = own), [own]);

  const sent = useRef<number[]>([]);
  const answer = (m: { say?: string; id?: number; device?: string; capability?: string; command?: string; args?: Record<string, unknown>; px?: number; text?: string } | null) => {
    if (!m || typeof m !== 'object') return;
    const g = typeof m.device === 'string' ? now.current.given().get(m.device) : undefined;
    if (m.say === 'open') {
      if (g) go(`/device/${g.device.id}`);
    } else if (m.say === 'height') {
      if (size === 'full' && Number.isFinite(m.px)) setHeight(Math.round(Math.min(HEIGHT[1], Math.max(HEIGHT[0], m.px!))));
    } else if (m.say === 'failed') setFailed(String(m.text ?? '').slice(0, 300));
    else if (m.say === 'command') {
      const done = (error?: string) => port.current?.postMessage({ say: 'done', id: m.id, ...(error ? { error } : {}) });
      const at = Date.now();
      sent.current = sent.current.filter((x) => at - x < PACE_MS);
      const cap = String(m.capability);
      const cmd = String(m.command);
      if (!doc.controls) return done('The card does not say that it sends commands (controls).');
      if (!g) return done('This device was not chosen for the card.');
      if (!has(g.part, cap) || !capabilities.peek().get(cap)?.commands?.some((c) => c.id === cmd)) return done(`The device has no command ${cap}.${cmd}.`);
      if (!may('control', { device: g.device.id })) return done('This person may not control the device.');
      if (sent.current.length >= PACE) return done('Too many commands at once.');
      sent.current.push(at);
      void carryOut(g, cap, cmd, m.args).then(done);
    }
  };
  const answers = useRef(answer);
  answers.current = answer;

  // The card's page says that it is here: it gets its end of a channel, and everything there is.
  useEffect(() => {
    let stop: (() => void) | undefined;
    const hear = (e: MessageEvent) => {
      if (!frame.current || e.source !== frame.current.contentWindow || (e.data as { homesm?: number } | null)?.homesm !== 1) return;
      stop?.();
      const ch = new MessageChannel();
      port.current = ch.port1;
      ch.port1.onmessage = (x) => answers.current(x.data);
      // Its origin is no one's, so no other can be named; the window is the frame's own.
      frame.current.contentWindow!.postMessage({ homesm: 1 }, '*', [ch.port2]);
      let due = 0;
      const post = () => {
        due = 0;
        ch.port1.postMessage({ say: 'state', state: now.current.state() });
      };
      // Every signal the state reads brings it anew, once a frame at most.
      const off = effect(() => {
        void drawn.value;
        void asked.value;
        now.current.state();
        if (!due) due = requestAnimationFrame(post);
      });
      stop = () => {
        off();
        cancelAnimationFrame(due);
        ch.port1.close();
        port.current = null;
      };
    };
    addEventListener('message', hear);
    return () => {
      removeEventListener('message', hear);
      stop?.();
    };
  }, []);

  return (
    <div class="tile card made-card" style={size === 'full' && height ? { minBlockSize: `${height}px` } : undefined}>
      <iframe class="made-frame" ref={frame} src={api.madeCardUrl(made)} sandbox="allow-scripts" title={card.name || doc.name} loading="lazy" />
      {arranging.value && (failed || missing.length > 0) && (
        <p class="made-says small">{missing.length ? t('made.choose', { name: missing[0]!.name }) : t('made.failed', { why: failed })}</p>
      )}
    </div>
  );
}

/** Sends a card's command as any other of the person's; answers how it ended, nothing when it was done. */
async function carryOut(g: Given, capability: string, command: string, args: unknown): Promise<string | undefined> {
  const key = [g.device.id, g.part.id] as const;
  const before = partOutcome(...key);
  const protects = isProtected(g);
  await send(g, capability, command, commandName(capability, command), args && typeof args === 'object' && !Array.isArray(args) ? (args as Record<string, unknown>) : undefined);
  // Asked, and the person said no: nothing was sent.
  if (protects && partOutcome(...key) === before) return 'The person did not confirm it.';
  return new Promise((end) => {
    let off = () => {};
    const timer = setTimeout(() => finish('It is not known whether the device did it.'), OUTCOME_MS);
    const finish = (error?: string) => {
      clearTimeout(timer);
      queueMicrotask(() => off());
      end(error);
    };
    off = effect(() => {
      const o = partOutcome(...key);
      if (!o || o === before || o.state === 'sending') return;
      if (o.state === 'confirmed' || o.state === 'sent') finish();
      else finish(o.state === 'demo' ? 'Commands are turned off in this demo.' : o.state === 'failed' ? 'The device did not do it.' : 'It is not known whether the device did it.');
    });
  });
}
