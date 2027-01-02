// A TV's remote (tv_remote), loaded when it is first shown: the keys the TV
// takes, laid out as on its own remote, then its apps and its inputs. A key
// is sent and never claimed to have been followed: the TV gives no answer
// to a key. Apps and inputs show which one is in front.
import type { Device, Part } from '../api/types';
import { Icon, type IconName } from '../kit/icons';
import { cx } from '../kit/kit';
import { command, outcomeText, partOutcome, shown } from '../state/commands';
import { optionName } from '../text/names';
import { t } from '../text/t';
import { limitsOf } from './values';
import './remote.css';

interface P {
  device: Device;
  part: Part;
}

const ICON: Partial<Record<string, IconName>> = {
  up: 'up',
  down: 'down',
  left: 'left',
  right: 'right',
  back: 'back',
  home: 'home',
  menu: 'more',
  info: 'info',
  power: 'power',
  play: 'play',
  pause: 'pause',
  stop: 'stop',
  next: 'next',
  previous: 'prev',
  volume_up: 'plus',
  volume_down: 'minus',
  mute: 'mute',
  channel_up: 'arrowup',
  channel_down: 'arrowdown',
};

const ROWS: string[][] = [
  ['power', 'input', 'home', 'menu'],
  ['back', 'info', 'guide', 'exit'],
];
const MEDIA = ['previous', 'rewind', 'play', 'play_pause', 'pause', 'stop', 'fast_forward', 'next', 'record'];
const DIGITS = ['digit_1', 'digit_2', 'digit_3', 'digit_4', 'digit_5', 'digit_6', 'digit_7', 'digit_8', 'digit_9', 'previous_channel', 'digit_0', 'subtitles'];
const COLOURS = ['red', 'green', 'yellow', 'blue'];

export function RemotePad({ device, part }: P) {
  const keys = new Set(limitsOf(part, 'tv_remote', 'key').options ?? []);
  const apps = limitsOf(part, 'tv_remote', 'app').options ?? [];
  const inputs = limitsOf(part, 'tv_remote', 'input').options ?? [];
  const app = shown(device.id, part.id, 'tv_remote', 'app').data;
  const input = shown(device.id, part.id, 'tv_remote', 'input').data;
  const off = device.availability === 'offline';
  const press = (key: string) => void command(device, part.id, 'tv_remote', 'press', { key });
  const last = partOutcome(device.id, part.id);

  const Key = ({ k, cls }: { k: string; cls?: string }) => {
    if (!keys.has(k)) return <span class="rc-gap" aria-hidden="true" />;
    const name = optionName(k, 'tv_remote');
    const icon = ICON[k];
    return (
      <button type="button" class={cx('rc-key', cls, k.startsWith('digit_') && 'rc-digit')} aria-label={name} title={name} disabled={off} onClick={() => press(k)}>
        {icon ? <Icon name={icon} size={20} /> : <span>{name}</span>}
      </button>
    );
  };
  const row = (list: string[], cls?: string) =>
    list.some((k) => keys.has(k)) && (
      <div class={cx('rc-row', cls)} key={list[0]}>
        {list.filter((k) => keys.has(k) || cls !== 'rc-media').map((k) => (
          <Key k={k} key={k} />
        ))}
      </div>
    );

  return (
    <div class="rc">
      {ROWS.map((r) => row(r))}
      <div class="rc-middle">
        <div class="rc-rocker" role="group" aria-label={t('value.volume.volume')}>
          <Key k="volume_up" />
          <Key k="mute" />
          <Key k="volume_down" />
        </div>
        <div class="rc-pad" role="group" aria-label={t('remote.arrows')}>
          <span />
          <Key k="up" />
          <span />
          <Key k="left" />
          <Key k="ok" cls="rc-ok" />
          <Key k="right" />
          <span />
          <Key k="down" />
          <span />
        </div>
        <div class="rc-rocker" role="group" aria-label={t('remote.channel')}>
          <Key k="channel_up" />
          <span class="rc-word">{t('remote.ch')}</span>
          <Key k="channel_down" />
        </div>
      </div>
      {row(MEDIA, 'rc-media')}
      {row(COLOURS, 'rc-colours')}
      {DIGITS.some((k) => keys.has(k)) && (
        <details class="rc-more">
          <summary>{t('remote.numbers')}</summary>
          <div class="rc-digits">
            {DIGITS.map((k) => (
              <Key k={k} key={k} />
            ))}
          </div>
        </details>
      )}
      <p class="muted rc-note" role="status">
        {last?.state === 'failed' || last?.state === 'demo' ? outcomeText(last.state) : t('remote.no_answer')}
      </p>
      {apps.length > 0 && (
        <section class="rc-list">
          <h3 class="rc-title">{t('remote.apps')}</h3>
          <div class="chips">
            {apps.map((a) => (
              <button type="button" key={a} class={cx('chip', app === a && 'is-on')} aria-pressed={app === a} disabled={off} onClick={() => void command(device, part.id, 'tv_remote', 'launch', { app: a })}>
                {a}
              </button>
            ))}
          </div>
        </section>
      )}
      {inputs.length > 0 && (
        <section class="rc-list">
          <h3 class="rc-title">{t('remote.inputs')}</h3>
          <div class="chips">
            {inputs.map((i) => (
              <button type="button" key={i} class={cx('chip', input === i && 'is-on')} aria-pressed={input === i} disabled={off} onClick={() => void command(device, part.id, 'tv_remote', 'choose_input', { input: i })}>
                {i}
              </button>
            ))}
          </div>
        </section>
      )}
    </div>
  );
}
