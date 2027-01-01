// "Why did this happen?": the words for an activity entry and for its cause
// (a person, a rule, a button, a module), shared by the device page and the
// notifications list.
import { signal } from '@preact/signals';
import { api } from '../api/client';
import type { Activity, Cause, Hardware, QuietHoursChange } from '../api/types';
import { valueDef, valueText } from '../controls/values';
import { deviceById } from '../home/model';
import { modules, places } from '../state/live';
import { people } from '../state/system';
import { capName, commandName, deviceName, eventName, modeName, moduleName, quietText, valueName } from '../text/names';
import { t, tx } from '../text/t';

/** Names of rules, routines and scenes, read once when a cause names one. */
export const automationNames = signal<ReadonlyMap<string, string>>(new Map());
let asked = false;
export function loadAutomationNames() {
  if (asked) return;
  asked = true;
  for (const type of ['rules', 'routines', 'scenes'] as const)
    api.automation(type).then(
      (list) => {
        const m = new Map(automationNames.peek());
        for (const e of list) {
          const d = e.document as unknown as { id: string; name: string };
          m.set(`${type}/${d.id}`, d.name);
        }
        automationNames.value = m;
      },
      () => undefined,
    );
}

export interface CauseText {
  text: string;
  href?: string;
}

/** The name of the AI assistant connection a command came through, as its activity entry keeps it. */
export function assistantOf(a: Activity): string | undefined {
  const d = a.data as { assistant?: string } | undefined;
  return d && typeof d === 'object' && typeof d.assistant === 'string' ? d.assistant : undefined;
}

/** A cause as an activity entry has it: in a building, one from another home is the building's. */
type AnyCause = Cause | { by: 'building' };

/** The cause's id and what led to it, when it has them (not one of the building's). */
export const causeOf = (c: AnyCause | undefined): Cause | undefined => (c && c.by !== 'building' ? c : undefined);

/** The run a rule's or routine's command came from, to open its story ("why"). */
const runQuery = (c: AnyCause) => {
  const run = 'parent' in c ? c.parent : undefined;
  return run?.startsWith('op_run_') ? `?run=${encodeURIComponent(run)}` : '';
};

export function causeText(c: AnyCause | undefined, assistant?: string): CauseText | null {
  if (!c) return null;
  if (c.by === 'building') return { text: t('cause.building') };
  const id = c.id ?? '';
  switch (c.by) {
    case 'person': {
      const p = (people.value ?? []).find((x) => x.id === id);
      const name = p?.name ?? t('cause.someone');
      // A person's command through a connection for an AI assistant (t_…).
      if (c.parent?.startsWith('t_')) return { text: assistant ? t('cause.assistant', { name: assistant, person: name }) : t('cause.assistant_unnamed', { person: name }) };
      // A calibration by switching the person started (cal_…).
      if (c.parent?.startsWith('cal_')) return { text: t('cause.calibration', { person: name }) };
      return { text: t('cause.person', { name }) };
    }
    case 'rule':
      return { text: t('cause.rule', { name: automationNames.value.get(`rules/${id}`) ?? id }), href: `/automation/rules/${id}/runs${runQuery(c)}` };
    case 'routine':
      return { text: t('cause.routine', { name: automationNames.value.get(`routines/${id}`) ?? id }), href: `/automation/routines/${id}/runs${runQuery(c)}` };
    case 'scene':
      return { text: t('cause.scene', { name: automationNames.value.get(`scenes/${id}`) ?? id }) };
    case 'module': {
      const m = (modules.value ?? []).find((x) => x.id === id);
      return { text: t('cause.module', { name: m ? moduleName(m) : id }) };
    }
    case 'device': {
      const d = deviceById.value.get(id);
      return { text: t('cause.device', { name: d ? deviceName(d) : id }), href: d ? `/device/${d.id}` : undefined };
    }
    default: {
      // A room's Room Lighting: its run opens on the room's lighting screen.
      const room = id.startsWith('room_lighting/') ? id.slice('room_lighting/'.length) : undefined;
      if (room) {
        const name = (places.value ?? []).find((p) => p.id === room)?.name ?? room;
        const run = 'parent' in c && c.parent ? `?run=${encodeURIComponent(c.parent)}` : '';
        return { text: t('cause.room_lighting', { room: name }), href: `/room/${room}/lighting${run}` };
      }
      return { text: id === 'quiet_hours' ? t('cause.quiet_hours') : id === 'adaptive_lighting' ? t('cause.adaptive_lighting') : t('cause.system') };
    }
  }
}

/** What a command did, as a person says it ("Hob turned off"): its text (`did.<name>`). A command not here is said by its name. */
const DID: Record<string, string> = {
  'onoff.turn_on': 'on',
  'onoff.turn_off': 'off',
  'window_covering.open': 'opened',
  'window_covering.close': 'closed',
  'window_covering.stop': 'stopped',
  'valve.open': 'opened',
  'valve.close': 'closed',
  'lock.lock': 'locked',
  'lock.unlock': 'unlocked',
  'vehicle.lock': 'locked',
  'vehicle.unlock': 'unlocked',
  'vehicle.start_charging': 'charging',
  'vehicle.stop_charging': 'charging_stopped',
  'ev_charger.start': 'charging',
  'ev_charger.stop': 'charging_stopped',
  'operational_state.start': 'started',
  'operational_state.pause': 'paused',
  'operational_state.stop': 'stopped',
  'program.start': 'started',
  'program.stop': 'stopped',
  'timer.start': 'started',
  'timer.pause': 'paused',
  'vacuum.start': 'started',
  'vacuum.pause': 'paused',
  'vacuum.return_to_dock': 'to_dock',
  'media_playback.play': 'played',
  'media_playback.play_url': 'played',
  'media_playback.pause': 'paused',
  'media_playback.stop': 'stopped',
  'radio_station.tune': 'played',
  'alarm_panel.disarm': 'disarmed',
  'color.set_color': 'coloured',
  'camera.snapshot': 'pictured',
  'speech.speak': 'spoke',
  'text.set_text': 'written',
  'language_model.ask': 'asked',
  'push_button.press': 'pressed',
  'counter.increment': 'counted_up',
  'counter.decrement': 'counted_down',
  'number.increment': 'counted_up',
  'number.decrement': 'counted_down',
};

/** What happened to an item of a list or an event of a calendar, by its name ("“Swimming” starts soon"). */
const ITEM: Record<string, string> = {
  'list.item_added': 'item_added',
  'list.item_done': 'item_done',
  'list.item_removed': 'item_removed',
  'list.item_due': 'item_due',
  'calendar.added': 'item_added',
  'calendar.changed': 'item_changed',
  'calendar.removed': 'item_removed',
  'calendar.soon': 'item_soon',
  'calendar.started': 'item_started',
  'calendar.ended': 'item_ended',
};
/** The same of a command that names the item. */
const ITEM_BY: Record<string, string> = { 'list.add': 'item_added', 'list.mark_done': 'item_done', 'list.remove': 'item_removed' };

/** What the core writes in the place of a private event's title (docs/contracts/api.md, "Calendar"). */
const PRIVATE = '(private event)';

/** The values whose words say it all without their name: "Front door: Closed", "Dishwasher: Finished". */
const PLAIN = new Set(['state', 'moving', 'level', 'option', 'condition', 'charging', 'reason']);

/** What an entry says was done to or by its device, to follow the device's name; undefined for what is said by a name of its own. */
function didText(a: Activity): string | undefined {
  const cap = a.capability ?? '';
  const what = `${cap}.${a.value ?? ''}`;
  const data = a.data as { args?: Record<string, unknown>; text?: unknown; private?: boolean } | undefined;
  if (a.what === 'event') {
    const item = ITEM[what];
    return item && typeof data?.text === 'string' && data.text && !data.private && data.text !== PRIVATE ? t(`did.${item}` as 'did.item_done', { item: data.text }) : undefined;
  }
  // What failed, or got no answer, was not done: it is said by the command's name, with how it ended.
  if (a.what !== 'command' || a.outcome === 'failed' || a.outcome === 'unknown') return undefined;
  const did = DID[what];
  if (did) return t(`did.${did}` as 'did.on');
  const args = data?.args ?? {};
  if (ITEM_BY[what] && typeof args.text === 'string') return t(`did.${ITEM_BY[what]}` as 'did.item_done', { item: args.text });
  if (what === 'alarm_panel.arm') return args.mode === undefined ? undefined : t('did.set_to', { value: valueText(cap, 'state', args.mode) });
  // "Set to 60 %": what it was set to is the command's argument that is a value of the capability's.
  const set = /^(set|choose)/.test(a.value ?? '') ? Object.entries(args).find(([k]) => valueDef(cap, k)) : undefined;
  return set && t(cap === 'volume' ? 'did.set_volume' : 'did.set_to', { value: valueText(cap, set[0], set[1]) });
}

/** A changed value's words: alone where they say it all, else after its name ("Temperature: 21 °C"). */
function changeText(cap: string, value: string, data: unknown): string {
  const says = valueText(cap, value, data);
  const alone = typeof data === 'boolean' ? cap === 'workday' || (cap !== 'battery' && !!tx(`state.${cap}.${value}.${data}`, '')) : valueDef(cap, value)?.type === 'enum' && PLAIN.has(value);
  return alone ? says : t('activity.change', { what: valueName(cap, value), value: says });
}

/** Whoever ticked, added or removed a list's item, for a line whose cause is only the list itself; else the entry's own cause. */
export const whoCaused = (a: Activity): AnyCause | undefined => {
  const by = a.what === 'event' && a.capability === 'list' ? (a.data as { by?: unknown } | undefined)?.by : undefined;
  if (typeof by === 'string') return { by: 'person', id: by } as Cause;
  return causeOf(a.cause)?.by === 'device' && causeOf(a.cause)?.id === a.device ? undefined : a.cause;
};

/** What an activity entry says happened, in plain words, with its device's name before it where asked. */
export function activityText(a: Activity, withDevice = false): string {
  const did = didText(a);
  if (did !== undefined) {
    const d = withDevice && a.device ? deviceById.value.get(a.device) : undefined;
    const quiet = quietText((a.data as { quiet_hours?: QuietHoursChange } | undefined)?.quiet_hours);
    const s = d ? t(a.what === 'event' || `${a.capability}.${a.value}` in ITEM_BY ? 'activity.of_device' : 'activity.device_did', { device: deviceName(d), what: did }) : did.charAt(0).toLocaleUpperCase() + did.slice(1);
    return quiet ? `${s} · ${quiet}` : s;
  }
  const cap = a.capability ?? '';
  const dd = withDevice && a.device ? deviceById.value.get(a.device) : undefined;
  const dev = dd ? deviceName(dd) : undefined;
  let s: string;
  switch (a.what) {
    case 'command':
      if (cap === 'infrared' || cap === 'radio_button') {
        const d = a.device ? deviceById.value.get(a.device) : undefined;
        const p = d?.parts.find((x) => x.id === a.part);
        s = t('activity.ir_sent', { button: p?.name || a.part || '' });
      } else s = t('activity.command', { what: commandName(cap, a.value ?? '') });
      {
        // What the home's quiet hours changed of it on its way out.
        const q = quietText((a.data as { quiet_hours?: QuietHoursChange } | undefined)?.quiet_hours);
        if (q) s = `${s} · ${q}`;
      }
      break;
    case 'change':
      s = changeText(cap, a.value ?? '', a.data);
      break;
    case 'event':
      if (cap === 'infrared' || cap === 'radio_button') {
        const d = a.device ? deviceById.value.get(a.device) : undefined;
        const p = d?.parts.find((x) => x.id === a.part);
        s = t('activity.ir_received', { button: p?.name || a.part || '' });
      } else s = eventName(cap || 'button', a.value ?? '', a.data);
      break;
    case 'availability':
      s = a.data === 'online' || a.data === true ? t('activity.online') : t('activity.offline');
      break;
    case 'network':
      s = a.data === 'left' ? t('activity.left') : t('activity.joined');
      break;
    case 'rule_run':
      s = t('activity.rule_run');
      break;
    case 'firmware': {
      const d = a.data as { state?: string; version?: string } | undefined;
      const version = d?.version ?? a.value ?? '';
      s =
        d?.state === 'done'
          ? t('activity.firmware_done', { version })
          : d?.state === 'failed'
            ? t('activity.firmware_failed', { version })
            : d?.state === 'cancelled'
              ? t('activity.firmware_cancelled', { version })
              : d?.state === 'changed'
                ? t('activity.firmware_changed', { version })
                : t('activity.firmware_unknown', { version });
      break;
    }
    case 'reconnected':
      s = t('activity.reconnected');
      break;
    case 'replaced': {
      const d = a.data as { before?: Hardware; after?: Hardware } | undefined;
      const name = (h?: Hardware) => h?.model || h?.maker || h?.module_device || '';
      s = t('activity.replaced', { before: name(d?.before), after: name(d?.after) });
      break;
    }
    case 'person': {
      // A person's presence: who, and what changed; other entries (signing in) keep their text.
      const d = a.data as { person?: string; home?: boolean; asleep?: boolean } | undefined;
      const name = (people.value ?? []).find((x) => x.id === (d?.person ?? causeOf(a.cause)?.id))?.name;
      if (d && name && typeof d.home === 'boolean') s = t(d.home ? 'activity.person_arrived' : 'activity.person_left', { name });
      else if (d && name && typeof d.asleep === 'boolean') s = t(d.asleep ? 'activity.person_asleep' : 'activity.person_awake', { name });
      else s = a.text ?? '';
      break;
    }
    case 'presence': {
      const d = a.data as { occupancy?: string; holiday?: boolean; home_mode?: string } | undefined;
      if (d?.home_mode) s = t('activity.home_mode', { mode: modeName(d.home_mode) });
      else if (d?.occupancy === 'nobody_home') s = t('activity.home_empty');
      else if (d?.occupancy === 'everyone_asleep') s = t('activity.home_asleep');
      else if (d?.occupancy === 'someone_home') s = t('activity.home_occupied');
      else if (typeof d?.holiday === 'boolean') s = t(d.holiday ? 'activity.holiday_on' : 'activity.holiday_off');
      else s = a.text ?? '';
      break;
    }
    default:
      s = a.text ?? capName(cap);
  }
  return dev ? t('activity.of_device', { device: dev, what: s }) : s;
}

/** The evidence a command's outcome rests on, as the module said it. */
export function evidenceOf(a: Activity): string | undefined {
  const d = a.data as { evidence?: string } | undefined;
  return d && typeof d === 'object' && typeof d.evidence === 'string' ? d.evidence : undefined;
}
