// Ready-made rules for what people need most (tests/needs/automation-needs.md):
// a light that follows motion and goes off N minutes after the last motion,
// a message when a door stays open, everything off when the last person
// has left, the alarm armed then unless a visitor is here,
// water found, lights at sunset, keep a value between two limits, a button
// that switches a lamp, ask and wait for an answer, wake up with the home
// when a wake-up alarm rings (asked in a form first, `wake-block.tsx`); and,
// while chat is on and the person has it, chat's three (ask who does the
// next job, a word to Home does something, show who is at the door). Each
// opens in the editor with its blanks to fill; the run modes they need are
// set and never named.
import type { ComponentType } from 'preact';
import type { IconName } from '../kit/icons';
import { homePlace } from '../home/model';
import { session } from '../state/system';
import { isoDuration } from '../text/format';
import { t, type Key } from '../text/t';
import { EMPTY, type Doc, type Node } from './doc';

/** A form a ready-made rule asks first: it gives the rule it makes. `alarm`: the wake-up alarm it is opened for. */
export type BlockFormProps = { alarm?: string; onDone: (d: Doc) => void; onClose: () => void };

export interface Block {
  id: string;
  title: Key;
  text: Key;
  icon: IconName;
  make: () => Doc;
  /** The capability each empty value slot wants. */
  hints?: Record<string, string>;
  /** Offered only while chat is on and the person has it. */
  chat?: boolean;
  /** Asks in a form of its own first, loaded when opened. */
  form?: () => Promise<ComponentType<BlockFormProps>>;
}

/** A command's target: a part, or every part of a kind in a place. */
export type Target = { device: string; part: string } | { place: string; kind: string };

/**
 * What "Wake up with the home" asks: the alarm; the lights to fade up (rooms
 * or lights), over how many minutes and to what level; the blinds to open;
 * a speaker that says `hello` in the home's voice, else a chime; and the
 * thermostats set to `temperature` at the alarm's `ahead`.
 */
export interface WakeOptions {
  alarm: string;
  lights: Target[];
  minutes: number;
  level: number;
  blinds: Target[];
  speaker?: Target;
  voice?: { device: string; part: string };
  /** A siren with tones (the hub's buzzer), for a home with no voice. */
  chime?: Target;
  hello: string;
  thermostats: Target[];
  temperature: number;
}

/** A light fades at most this long in one step (`level.set_level`'s `transition`), in seconds. */
const MAX_FADE_S = 600;
/** Warm white, in kelvin, where the lights rise from. */
const WARM_KELVIN = 2700;

/**
 * "Wake up with the home" (rules.md, "Recipes"; the example
 * wake-up-with-alarm): the waking when the alarm goes from off to ringing,
 * so that a snooze does not run it again, the lights rising from warm white
 * in steps of at most 10 minutes, each waited for; the heating at
 * `time at [Alarm].ahead`; Stop ends what still runs (the mode restarts on
 * it); not held back by quiet hours.
 */
export function wakeRule(o: WakeOptions): Doc {
  const state = { device: o.alarm, part: 'main', capability: 'alarm', value: 'state' };
  const cmd = (id: string, target: Target, capability: string, command: string, args?: Node): Node => ({ id, do: 'command', target, capability, command, ...(args ? { args } : {}) });
  const each = (prefix: string, list: Target[], f: (id: string, x: Target) => Node) => list.map((x, i) => f(`${prefix}_${i + 1}`, x));
  const steps = Math.max(1, Math.ceil((o.minutes * 60) / MAX_FADE_S));
  const step = isoDuration(Math.round((o.minutes * 60) / steps));
  const lights: Node[] = o.lights.length
    ? [
        ...each('low', o.lights, (id, x) => cmd(id, x, 'level', 'set_level', { level: { number: 1, unit: 'percent' } })),
        ...each('on', o.lights, (id, x) => cmd(id, x, 'onoff', 'turn_on')),
        ...each('warm', o.lights, (id, x) => cmd(id, x, 'color_temperature', 'set_color_temperature', { kelvin: { number: WARM_KELVIN, unit: 'kelvin' } })),
        ...Array.from({ length: steps }, (_, k) => [
          ...each(`rise_${k + 1}`, o.lights, (id, x) => cmd(id, x, 'level', 'set_level', { level: { number: Math.round((o.level * (k + 1)) / steps), unit: 'percent' }, transition: { duration: step } })),
          { id: `wait_${k + 1}`, do: 'delay', for: { duration: step } },
        ]).flat(),
      ]
    : [];
  const blinds = each('open', o.blinds, (id, x) => cmd(id, x, 'window_covering', 'open'));
  const speaker: Node[] = o.speaker && o.voice ? [{ id: 'hello', do: 'say', text: [{ text: o.hello }], voice: o.voice, on: [o.speaker] }] : o.chime ? [cmd('chime', o.chime, 'siren', 'start', { tone: { option: 'chime' } })] : [];
  const paths = [lights, blinds, speaker].filter((p) => p.length);
  const waking = paths.length > 1 ? [{ id: 'together', do: 'parallel', branches: paths }] : (paths[0] ?? []);
  const heat = each('heat', o.thermostats, (id, x) => cmd(id, x, 'thermostat', 'set_setpoint', { setpoint: { number: o.temperature, unit: 'celsius' } }));
  const on = (id: string) => ({ op: 'eq', args: [{ trigger: 'id' }, { text: id }] });
  return rule('block.wake_alarm', {
    mode: { kind: 'restart' },
    quiet_hours: 'ignore',
    when: [
      { id: 'waking', kind: 'value_changes', value: state, from: { option: 'off' }, to: { option: 'ringing' } },
      { id: 'stopped', kind: 'value_changes', value: state, to: { option: 'off' } },
      ...(heat.length ? [{ id: 'heating', kind: 'time', at: { ...state, value: 'ahead' } }] : []),
    ],
    then: [{ id: 'which', do: 'if', branches: [...(heat.length ? [{ when: on('heating'), then: heat }] : []), { when: on('waking'), then: waking }] }],
  });
}

const rule = (name: Key, body: Node): Doc => ({ format: 1, type: 'rule', id: '', name: t(name), enabled: true, ...body }) as Doc;
const home = () => homePlace.peek()?.id ?? 'p_home';
/** The person who opens the gallery: a ready-made chat rule names them as the one who writes. */
const me = () => session.peek()?.person.id;

/** A text with values in it, as a message's parts: "{who}, the washing is still waiting." with `who` an expression. */
export function partsOf(text: string, values: Record<string, Node>): Node[] {
  const out: Node[] = [];
  let last = 0;
  for (const m of text.matchAll(/\{(\w+)\}/g)) {
    const v = values[m[1]!];
    if (!v) continue;
    if (m.index! > last) out.push({ text: text.slice(last, m.index) });
    out.push({ expr: v });
    last = m.index! + m[0].length;
  }
  if (last < text.length || !out.length) out.push({ text: text.slice(last) });
  return out;
}

/** The lights of the home that are on, as a value of a message. */
const lightsOn = () => ({ count: { place: home(), kind: 'light', include_inner_places: true }, capability: 'onoff', value: 'on' });

/**
 * The three ready-made rules of chat, built as the
 * contract's examples are (contracts/examples/rules/chat-*.rule.json) with
 * the home's own: Family as the conversation, the reader as who writes, and
 * blanks for the devices and routines, and the examples' answer ids in every
 * language (the buttons' words are the reader's). Never recipe documents: a
 * recipe names no conversation and no group of people.
 */
const CHAT_BLOCKS: Block[] = [
  {
    id: 'chat_ask',
    title: 'block.chat_ask',
    text: 'block.chat_ask_text',
    icon: 'chat',
    chat: true,
    hints: { '/when/0/expr/args/0/value': 'power_measurement' },
    make: () =>
      rule('block.chat_ask', {
        when: [{ id: 'finished', kind: 'becomes_true', expr: { op: 'lt', args: [{ value: EMPTY }, { number: 5, unit: 'watt' }] }, for: 'PT3M' }],
        then: [
          {
            id: 'ask',
            do: 'send_message',
            to: 'home',
            text: [{ text: t('block.chat_ask_message') }],
            actions: [
              { label: t('block.chat_ask_mine'), answer: 'mine' },
              { label: t('block.chat_ask_later'), answer: 'later' },
            ],
            wait: 'PT30M',
            answer_into: 'answer',
            answered_by_into: 'who',
          },
          {
            id: 'which',
            do: 'if',
            branches: [
              { when: { op: 'eq', args: [{ var: 'answer' }, { option: 'mine' }] }, then: [{ id: 'thanks', do: 'send_message', to: 'home', reply_to: { step: 'ask' }, text: partsOf(t('block.chat_ask_thanks'), { who: { var: 'who' } }), quiet: true }] },
              {
                when: { op: 'eq', args: [{ var: 'answer' }, { option: 'later' }] },
                then: [
                  { id: 'hour', do: 'delay', for: { duration: 'PT1H' } },
                  { id: 'remind', do: 'send_message', to: 'home', reply_to: { step: 'ask' }, text: partsOf(t('block.chat_ask_remind'), { who: { var: 'who' } }) },
                ],
              },
            ],
            else: [{ id: 'add', do: 'command', target: EMPTY, capability: 'list', command: 'add', args: { text: { text: t('block.chat_ask_item') }, due_in: { duration: 'PT1H' } } }],
          },
        ],
      }),
  },
  {
    id: 'chat_word',
    title: 'block.chat_word',
    text: 'block.chat_word_text',
    icon: 'chat',
    chat: true,
    make: () =>
      rule('block.chat_word', {
        when: [{ id: 'said', kind: 'message', in: 'home', ...(me() ? { from: [me()] } : {}), words: { contains: [t('block.chat_word_words')] } }],
        then: [
          { id: 'night', do: 'run_routine', routine: '' },
          // The example's lock, its device left to choose as the doorbell rule leaves its own; it runs with the writer's right.
          { id: 'lock', do: 'command', target: EMPTY, capability: 'lock', command: 'lock' },
          { id: 'answer', do: 'send_message', to: 'reply', reply_to: 'trigger', text: partsOf(t('block.chat_word_reply'), { count: lightsOn() }), quiet: true },
        ],
      }),
  },
  {
    id: 'chat_door',
    title: 'block.chat_door',
    text: 'block.chat_door_text',
    icon: 'chat',
    chat: true,
    make: () =>
      rule('block.chat_door', {
        when: [{ id: 'rang', kind: 'event', target: EMPTY, capability: 'button', event: 'pressed' }],
        then: [{ id: 'show', do: 'send_message', to: 'home', text: [{ text: t('block.chat_door_message') }], picture: EMPTY, actions: [{ label: t('block.chat_door_light'), routine: '' }] }],
      }),
  },
];

export const BLOCKS: Block[] = [
  {
    id: 'motion_light',
    title: 'block.motion_light',
    text: 'block.motion_light_text',
    icon: 'motion',
    hints: { '/when/0/value': 'occupancy', '/then/1/expr/args/0/value': 'occupancy' },
    make: () =>
      rule('block.motion_light', {
        mode: { kind: 'restart' },
        when: [{ id: 'motion', kind: 'value_changes', value: EMPTY, to: { bool: true } }],
        then: [
          { id: 'on', do: 'command', target: EMPTY, capability: 'onoff', command: 'turn_on' },
          { id: 'empty', do: 'wait_until', expr: { op: 'eq', args: [{ value: EMPTY }, { bool: false }] }, for: 'PT5M', timeout: 'PT2H' },
          { id: 'off', do: 'command', target: EMPTY, capability: 'onoff', command: 'turn_off' },
        ],
      }),
  },
  {
    id: 'door_open',
    title: 'block.door_open',
    text: 'block.door_open_text',
    icon: 'door',
    hints: { '/when/0/value': 'contact' },
    make: () =>
      rule('block.door_open', {
        when: [{ id: 'open', kind: 'value_changes', value: EMPTY, to: { bool: true }, for: 'PT10M' }],
        then: [{ id: 'tell', do: 'notify', to: 'everyone', message: [{ expr: { trigger: 'device' } }, { text: t('block.door_open_message') }] }],
      }),
  },
  {
    id: 'all_left',
    title: 'block.all_left',
    text: 'block.all_left_text',
    icon: 'users',
    make: () =>
      rule('block.all_left', {
        when: [{ id: 'left', kind: 'presence', who: 'anyone', which: 'last', change: 'leaves', place: home() }],
        then: [{ id: 'off', do: 'command', target: { place: home(), kind: 'light', include_inner_places: true }, capability: 'onoff', command: 'turn_off' }],
      }),
  },
  {
    id: 'arm_away',
    title: 'block.arm_away',
    text: 'block.arm_away_text',
    icon: 'shield',
    make: () =>
      rule('block.arm_away', {
        when: [{ id: 'left', kind: 'presence', who: 'anyone', which: 'last', change: 'leaves', place: home() }],
        if: { op: 'not', args: [{ fn: 'visitors_home' }] },
        then: [{ id: 'arm', do: 'command', target: EMPTY, capability: 'alarm_panel', command: 'arm', args: { mode: { option: 'armed_away' } } }],
      }),
  },
  {
    id: 'leak',
    title: 'block.leak',
    text: 'block.leak_text',
    icon: 'leak',
    hints: { '/when/0/value': 'water_leak' },
    make: () =>
      rule('block.leak', {
        when: [{ id: 'leak', kind: 'value_changes', value: EMPTY, to: { bool: true } }],
        then: [{ id: 'tell', do: 'notify', to: 'everyone', importance: 'high', title: [{ text: t('block.leak_title') }], message: [{ text: t('block.leak_message') }, { expr: { trigger: 'device' } }, { text: '.' }] }],
      }),
  },
  {
    id: 'sunset',
    title: 'block.sunset',
    text: 'block.sunset_text',
    icon: 'sun',
    make: () =>
      rule('block.sunset', {
        when: [{ id: 'sunset', kind: 'sun', event: 'sunset', offset: '-PT15M' }],
        if: { fn: 'anyone_home' },
        then: [{ id: 'on', do: 'command', target: EMPTY, capability: 'onoff', command: 'turn_on' }],
      }),
  },
  {
    id: 'button',
    title: 'block.button',
    text: 'block.button_text',
    icon: 'button',
    make: () =>
      rule('block.button', {
        mode: { kind: 'queue', max: 3 },
        when: [{ id: 'press', kind: 'event', target: EMPTY, capability: 'button', event: 'pressed' }],
        then: [{ id: 'toggle', do: 'command', target: EMPTY, capability: 'onoff', command: 'toggle' }],
      }),
  },
  {
    id: 'keep_between',
    title: 'block.keep_between',
    text: 'block.keep_between_text',
    icon: 'thermo',
    make: () =>
      rule('block.keep_between', {
        when: [
          { id: 'low', kind: 'becomes_true', expr: { op: 'lt', args: [{ value: EMPTY }, EMPTY] } },
          { id: 'high', kind: 'becomes_true', expr: { op: 'gt', args: [{ value: EMPTY }, EMPTY] } },
        ],
        then: [
          {
            id: 'which',
            do: 'if',
            branches: [{ when: { op: 'eq', args: [{ trigger: 'id' }, { text: 'low' }] }, then: [{ id: 'on', do: 'command', target: EMPTY, capability: 'onoff', command: 'turn_on' }] }],
            else: [{ id: 'off', do: 'command', target: EMPTY, capability: 'onoff', command: 'turn_off' }],
          },
        ],
      }),
  },
  {
    id: 'ask',
    title: 'block.ask',
    text: 'block.ask_text',
    icon: 'bell',
    make: () =>
      rule('block.ask', {
        when: [{ id: 'evening', kind: 'time', at: '22:00' }],
        if: { op: 'gt', args: [{ count: { place: home(), kind: 'light', include_inner_places: true }, capability: 'onoff', value: 'on' }, { number: 0 }] },
        then: [
          { id: 'ask', do: 'notify', to: 'everyone_home', message: [{ text: t('block.ask_message') }], actions: [{ label: t('common.yes'), answer: 'yes' }, { label: t('common.no'), answer: 'no' }], wait: 'PT10M', answer_into: 'answer' },
          {
            id: 'check',
            do: 'if',
            branches: [{ when: { op: 'eq', args: [{ var: 'answer' }, { text: 'yes' }] }, then: [{ id: 'off', do: 'command', target: { place: home(), kind: 'light', include_inner_places: true }, capability: 'onoff', command: 'turn_off' }] }],
          },
        ],
      }),
  },
  {
    id: 'wake_alarm',
    title: 'block.wake_alarm',
    text: 'block.wake_alarm_text',
    icon: 'bell',
    form: () => import('./wake-block').then((m) => m.WakeBlock),
    make: () => wakeRule({ alarm: '', lights: [], minutes: 15, level: 80, blinds: [], hello: t('block.wake_alarm_hello', { name: '' }), thermostats: [], temperature: 21 }),
  },
  ...CHAT_BLOCKS,
];
