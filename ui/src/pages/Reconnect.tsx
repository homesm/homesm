// A device that does not answer: why, in plain words for the way it
// connects, and one way back for every kind of device. "Reconnect" runs its
// module's reconnect conversation in the set-up dialog; the device stays the
// same, with its name, room, rules and history. Without such a
// conversation: a checklist, and "Search again" where its module adds
// devices. When its module says Reconnect does not apply (`reconnect:
// none`): the checklist alone, with neither Reconnect nor "Search again",
// which would add the same device a second time. A device its module holds back for the person (`reconnect: needed`) is
// "Waiting for you", with Reconnect and no checklist. A device whose firmware is too old for its module says so in
// its place: what HomeSM needs, what it runs, that it is not used until it
// is updated, with the update when its module offers one and the maker's
// instructions. Shown on the device's page and in the sheet a tap on its
// tile opens.
import type { ComponentChildren } from 'preact';
import { useState } from 'preact/hooks';
import type { Device, Module, ModuleFlow } from '../api/types';
import { unreachable } from '../controls/values';
import { Dialog } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button, LinkButton } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { deviceById, has } from '../home/model';
import { homeDown } from '../state/homes';
import { modules } from '../state/live';
import { may } from '../state/system';
import { dateTime } from '../text/format';
import { t } from '../text/t';
import { connectsOf, deviceNetwork, flowsFor, networkHref, pairs, ready } from './add/connect';
import { mayUpdate, startUpdate, waitingUpdate } from './firmware';
import { SetupFlow } from './SetupFlow';
import { TooOld } from './StepParts';
import './reconnect.css';

const ReplaceDialog = lazyPart(() => import('./Replace').then((m) => m.ReplaceDialog));

/** The core's own devices, and those of another home, are not reconnected here. */
const OWN = ['helpers', 'lists', 'machine', 'homes', 'energy'];
/** Ways of connecting over a radio, where distance matters. */
const RADIO = ['zigbee', 'bluetooth', 'thread', 'zwave', 'matter'];

/** Its module's reconnect conversation for it: the one for its network, or for every device. */
export function reconnectFlow(d: Device, list = modules.value ?? []): { m: Module; f: ModuleFlow } | undefined {
  if (OWN.includes(d.module)) return undefined;
  const m = list.find((x) => x.id === d.module);
  if (!m || !ready(m)) return undefined;
  const net = deviceNetwork(d, list)?.net.id ?? d.network;
  const f = (m.setup_flows ?? []).find((x) => x.purpose === 'reconnect' && (!x.networks?.length || (!!net && x.networks.includes(net))));
  return f ? { m, f } : undefined;
}

/** How it connects: its network's kind, else its module's one way of connecting. */
function howOf(d: Device): string | undefined {
  const n = deviceNetwork(d);
  if (n) return n.kind;
  const m = (modules.value ?? []).find((x) => x.id === d.module);
  const ways = m ? connectsOf(m) : [];
  return ways.length === 1 ? ways[0] : undefined;
}

const onBattery = (d: Device) => d.parts.some((p) => has(p, 'battery'));

/** Why it may not answer, in plain words for the way it connects. */
function why(d: Device): string {
  const how = howOf(d);
  if (how === 'service') return t('reach.why_service');
  if (how === 'lan') return t('reach.why_lan');
  if (onBattery(d)) return t('reach.why_battery');
  return t('reach.why_power');
}

/** What a person checks when it cannot be reconnected from here. */
function checks(d: Device): string[] {
  const how = howOf(d);
  if (how === 'service') return [t('reach.check_service')];
  const out = [onBattery(d) ? t('reach.check_battery') : t('reach.check_power')];
  if (!how || RADIO.includes(how)) out.push(t('reach.check_distance'));
  if (how === 'lan') out.push(t('reach.check_wifi'));
  out.push(t('reach.check_restart'));
  return out;
}

/** "Search again": a pairing window on its network, or its module's conversation that adds devices its way. */
function searchAgain(d: Device): { href?: string; flow?: { m: Module; f: ModuleFlow } } | undefined {
  const n = deviceNetwork(d);
  if (n && pairs(n)) return { href: `${networkHref(n)}?pair=1` };
  const m = (modules.value ?? []).find((x) => x.id === d.module);
  const how = howOf(d);
  if (!m || !ready(m) || !how) return undefined;
  const f = flowsFor(m, how, 'add')[0];
  return f ? { flow: { m, f } } : undefined;
}

/**
 * What a device that does not answer offers, as a notice: why, and
 * Reconnect, or the checklist. It stays while its conversation or the
 * replacement it leads to is open, also when the device answers again
 * meanwhile; otherwise a device that answers shows nothing (`answering`
 * says that it does, for the tile's sheet).
 */
export function Unreachable({ device, children, answering }: { device: Device; children?: ComponentChildren; answering?: ComponentChildren }) {
  const [running, setRunning] = useState<'reconnect' | 'search' | null>(null);
  const [refused, setRefused] = useState(false);
  const [other, setOther] = useState<Device | null>(null);
  const d = deviceById.value.get(device.id) ?? device;
  const down = unreachable(d);
  const home = homeDown(d);
  const configure = may('configure', { device: d.id, place: d.place });
  // A device that waits for its device is paired again, or replaced: nothing to reconnect.
  const waits = !!d.waiting;
  // One too old for its module is updated: nothing to reconnect either.
  const old = d.firmware_required;
  // Its module holds it back until the person has been through Reconnect,
  // or says Reconnect does not apply to it.
  const held = d.reconnect === 'needed';
  const none = d.reconnect === 'none';
  const way = refused || home || waits || old || none ? undefined : reconnectFlow(d);
  const again = way || home || waits || old || held || none ? undefined : searchAgain(d);
  const update = old ? waitingUpdate(d) : undefined;
  const dialogs = (
    <>
      {running === 'reconnect' && way && (
        <SetupFlow
          module={way.m.id}
          flow={way.f.id}
          title={t('reach.flow_title', { name: d.name })}
          reconnect={d}
          onClose={() => setRunning(null)}
          onUnsupported={() => {
            setRunning(null);
            setRefused(true);
          }}
          onOther={(o) => {
            setRunning(null);
            setOther(o);
          }}
        />
      )}
      {running === 'search' && again?.flow && <SetupFlow module={again.flow.m.id} flow={again.flow.f.id} title={again.flow.f.title} arrivals onClose={() => setRunning(null)} />}
      {other && <ReplaceDialog old={d} with={other} onClose={() => setOther(null)} />}
    </>
  );
  // Too old for its module: why, the update when its module offers one, the maker's instructions.
  const tooOld = old && (
    <div class="notice tone-warn reach" role="status">
      <Icon name="warn" />
      <div class="notice-body">
        <strong>{t('firmware.too_old')}</strong>
        <TooOld need={old} on="device" />
        {update && mayUpdate(d) && (
          <div class="reach-act">
            <Button variant="primary" icon="arrowup" onClick={() => void startUpdate(d, update)}>
              {t('firmware.update_here')}
            </Button>
          </div>
        )}
      </div>
    </div>
  );
  const notice = down && (
    <div class="notice tone-warn reach" role="status">
      <Icon name="warn" />
      <div class="notice-body">
        <strong>{waits ? t('quality.waiting') : held ? t('reach.held_title') : d.left_at ? t('device.left_on', { when: dateTime(d.left_at) }) : home ? t('homes.not_reachable', { home }) : t('reach.title')}</strong>
        <span>{waits ? t('reach.waiting_text') : held ? t('reach.held_text') : home ? t('homes.unreachable_text') : d.left_at ? t('reach.left_text') : why(d)}</span>
        {waits ? null : way && configure ? (
          <div class="reach-act">
            <Button variant="primary" icon="refresh" onClick={() => setRunning('reconnect')}>
              {t('reach.reconnect')}
            </Button>
            <span class="muted small">{t('reach.keeps')}</span>
          </div>
        ) : held ? (
          // Held back, and no Reconnect here: who can, or why not.
          !home && (
            <>
              <span>{refused ? t('reach.refused') : !configure ? t('reach.held_ask') : t('reach.module_off')}</span>
              {/* Its module is not running: the way to the Modules page, for whoever may turn it on. */}
              {!refused && configure && may('administer') && (
                <div>
                  <LinkButton size="sm" href="/modules">
                    {t('modules.title')}
                  </LinkButton>
                </div>
              )}
            </>
          )
        ) : (
          !home && (
            <>
              {refused && <span>{t('reach.refused')}</span>}
              <span class="reach-check-title">{t('reach.check_title')}</span>
              <ul class="reach-checks">
                {checks(d).map((c) => (
                  <li key={c}>{c}</li>
                ))}
              </ul>
              <span class="muted small">{t('reach.by_itself')}</span>
              {again && may('configure') && (
                <div>
                  {again.href ? (
                    <LinkButton href={again.href} size="sm" variant="primary" icon="search">
                      {t('reach.search_again')}
                    </LinkButton>
                  ) : (
                    <Button size="sm" variant="primary" icon="search" onClick={() => setRunning('search')}>
                      {t('reach.search_again')}
                    </Button>
                  )}
                </div>
              )}
            </>
          )
        )}
        {children && <div class="cluster">{children}</div>}
      </div>
    </div>
  );
  // The dialogs keep their place whether or not the device answers, so a
  // conversation goes on when the device comes back during it.
  return (
    <>
      {down ? tooOld || notice : answering}
      {dialogs}
    </>
  );
}

/** The sheet a tap on the tile of a device that does not answer opens. */
export function ReconnectSheet({ device, onClose }: { device: Device; onClose: () => void }) {
  return (
    <Dialog
      open
      onClose={onClose}
      title={device.name}
      footer={
        <LinkButton href={`/device/${device.id}`} icon="right">
          {t('tile.all_details')}
        </LinkButton>
      }
    >
      <Unreachable
        device={device}
        answering={
          <div class="notice tone-ok" role="status">
            <Icon name="check" />
            <div class="notice-body">{t('reach.answers')}</div>
          </div>
        }
      />
    </Dialog>
  );
}
