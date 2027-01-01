// The kinds of trigger and step a person can add, and how a new one starts:
// loaded when "Add a trigger" or "Add a step" is pressed.
import type { Key } from '../text/t';
import { EMPTY, newId, type Node } from './doc';
import { placeChoices } from './home';
import { doc, variables } from './state';

/** `chat`: offered only while chat is on and the person has it (editor/chat.ts). */
export const TRIGGER_KINDS: { kind: string; label: Key; advanced?: boolean; chat?: boolean }[] = [
  { kind: 'value', label: 'ed.add_trigger_value' },
  { kind: 'group_value', label: 'ed.add_trigger_group' },
  { kind: 'event', label: 'ed.add_trigger_button' },
  { kind: 'device_event', label: 'ed.add_trigger_event' },
  { kind: 'time', label: 'ed.add_trigger_time' },
  { kind: 'sun', label: 'ed.add_trigger_sun' },
  { kind: 'presence', label: 'ed.add_trigger_presence' },
  { kind: 'calendar', label: 'ed.add_trigger_calendar' },
  { kind: 'home_mode', label: 'ed.add_trigger_mode' },
  { kind: 'message', label: 'ed.add_trigger_message', chat: true },
  { kind: 'quiet', label: 'ed.add_trigger_quiet' },
  { kind: 'best_hours', label: 'ed.add_trigger_best' },
  { kind: 'system', label: 'ed.add_trigger_system', advanced: true },
  { kind: 'webhook', label: 'ed.add_trigger_webhook', advanced: true },
  { kind: 'becomes_true', label: 'ed.add_trigger_expr', advanced: true },
];

export function newTrigger(kind: string): Node {
  const id = newId(doc.peek(), kind === 'value' ? 'change' : kind === 'group_value' ? 'any' : kind);
  switch (kind) {
    case 'value':
    case 'group_value':
      return { id, kind: 'value_changes', value: EMPTY };
    case 'event':
      return { id, kind: 'event', target: EMPTY, capability: 'button', event: 'pressed' };
    case 'device_event':
      return { id, kind: 'event', target: EMPTY, capability: '', event: '' };
    case 'time':
      return { id, kind: 'time', at: '07:00' };
    case 'sun':
      return { id, kind: 'sun', event: 'sunset' };
    case 'presence':
      return { id, kind: 'presence', who: 'anyone', change: 'arrives', place: (doc.peek() && placeChoices()[0]?.data) || '' };
    case 'system':
      return { id, kind: 'system', event: 'started' };
    case 'home_mode':
      return { id, kind: 'home_mode', to: 'away' };
    case 'message':
      return { id: newId(doc.peek(), 'said'), kind: 'message', in: 'home' };
    case 'calendar':
      // 15 minutes before an event starts, in every calendar the rule may read (rules.md, "Calendars in rules").
      return { id, kind: 'calendar', moment: 'starts', offset: '-PT15M' };
    case 'quiet':
      return { id, kind: 'becomes_true', expr: { fn: 'quiet_hours' } };
    case 'best_hours':
      return { id, kind: 'best_hours', device: '', capability: '', value: '', pick: 'lowest', hours: 3, in_a_row: true, until: '07:00' };
    case 'webhook': {
      const r = crypto.getRandomValues(new Uint8Array(18));
      return { id, kind: 'webhook', webhook: 'w_' + [...r].map((b) => 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-'[b % 64]).join('') };
    }
    default:
      return { id, kind: 'becomes_true', expr: EMPTY };
  }
}

export const STEP_KINDS: { kind: string; label: Key; advanced?: boolean; chat?: boolean }[] = [
  { kind: 'command', label: 'ed.add_step_command' },
  { kind: 'delay', label: 'ed.add_step_delay' },
  { kind: 'wait_until', label: 'ed.add_step_wait_until' },
  { kind: 'notify', label: 'ed.add_step_notify' },
  { kind: 'send_message', label: 'ed.add_step_send_message', chat: true },
  { kind: 'say', label: 'ed.add_step_say' },
  { kind: 'presence', label: 'ed.add_step_presence' },
  { kind: 'add_event', label: 'ed.add_step_add_event' },
  { kind: 'change_event', label: 'ed.add_step_change_event' },
  { kind: 'remove_event', label: 'ed.add_step_remove_event' },
  { kind: 'set_home_mode', label: 'ed.add_step_mode' },
  { kind: 'apply_scene', label: 'ed.add_step_scene' },
  { kind: 'run_routine', label: 'ed.add_step_routine' },
  { kind: 'switch_rule', label: 'ed.add_step_switch_rule' },
  { kind: 'stop_runs', label: 'ed.add_step_stop_runs' },
  { kind: 'put_back', label: 'ed.add_step_put_back' },
  { kind: 'if', label: 'ed.add_step_if', advanced: true },
  { kind: 'repeat', label: 'ed.add_step_repeat', advanced: true },
  { kind: 'parallel', label: 'ed.add_step_parallel' },
  { kind: 'wait_for', label: 'ed.add_step_wait_for' },
  { kind: 'wait_message', label: 'ed.add_step_wait_message', chat: true },
  { kind: 'race', label: 'ed.add_step_race', advanced: true },
  { kind: 'web_request', label: 'ed.add_step_web', advanced: true },
  { kind: 'ask_ai', label: 'ed.add_step_ask_ai', advanced: true },
  { kind: 'set', label: 'ed.add_step_set', advanced: true },
  { kind: 'stop', label: 'ed.add_step_stop', advanced: true },
];

/** New steps for a kind; "put back" is a pair that wraps whatever comes between. */
export function newSteps(kind: string): Node[] {
  const id = (base: string) => newId(doc.peek(), base);
  switch (kind) {
    case 'command':
      return [{ id: id('do'), do: 'command', target: EMPTY, capability: '', command: '' }];
    case 'add_event':
      return [{ id: id('add_event'), do: 'command', target: EMPTY, capability: 'calendar', command: 'add_event', args: { title: EMPTY, starts: EMPTY } }];
    case 'change_event':
      return [{ id: id('change_event'), do: 'command', target: EMPTY, capability: 'calendar', command: 'change_event', args: {} }];
    case 'remove_event':
      return [{ id: id('remove_event'), do: 'command', target: EMPTY, capability: 'calendar', command: 'remove_event', args: { title: EMPTY } }];
    case 'delay':
      return [{ id: id('wait'), do: 'delay', for: { duration: 'PT5M' } }];
    case 'wait_until':
      return [{ id: id('wait'), do: 'wait_until', expr: { op: 'eq', args: [{ value: EMPTY }, EMPTY] }, timeout: 'PT1H' }];
    case 'wait_for':
      return [{ id: id('wait'), do: 'wait_for', trigger: { id: id('event'), kind: 'event', target: EMPTY, capability: 'button', event: 'pressed' }, timeout: 'PT1H' }];
    // A wait for a message, in Family until another conversation is chosen.
    case 'wait_message':
      return [{ id: id('wait'), do: 'wait_for', trigger: { id: id('said'), kind: 'message', in: 'home' }, timeout: 'PT1H' }];
    case 'notify':
      return [{ id: id('tell'), do: 'notify', to: 'everyone', message: [{ text: '' }] }];
    case 'send_message':
      return [{ id: id('write'), do: 'send_message', to: 'home', text: [{ text: '' }] }];
    case 'presence':
      return [{ id: id('mark'), do: 'presence', person: 'everyone_home', set: 'asleep' }];
    case 'set_home_mode':
      return [{ id: id('mode'), do: 'set_home_mode', mode: 'night' }];
    case 'apply_scene':
      return [{ id: id('scene'), do: 'apply_scene', scene: '' }];
    case 'run_routine':
      return [{ id: id('routine'), do: 'run_routine', routine: '' }];
    case 'switch_rule':
      return [{ id: id('switch'), do: 'switch_rule', rule: '', on: false }];
    case 'stop_runs':
      return [{ id: id('halt'), do: 'stop_runs', rule: '' }];
    case 'if':
      return [{ id: id('check'), do: 'if', branches: [{ when: EMPTY, then: [] }] }];
    case 'repeat':
      return [{ id: id('repeat'), do: 'repeat', count: { number: 3 }, max: 3, steps: [] }];
    case 'parallel':
      return [{ id: id('together'), do: 'parallel', branches: [[], []] }];
    case 'set':
      return [{ id: id('set'), do: 'set', variable: variables.value[0] ?? 'count', value: { number: 0 } }];
    case 'stop':
      return [{ id: id('stop'), do: 'stop' }];
    case 'put_back': {
      const into = newId(doc.peek(), 'before');
      return [
        { id: id('remember'), do: 'snapshot', targets: [EMPTY], capabilities: ['onoff', 'level'], into },
        { id: id('put_back'), do: 'restore', from: into },
      ];
    }
    default:
      return [];
  }
}
