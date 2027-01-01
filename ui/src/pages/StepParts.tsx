// What a set-up step may show besides its text, form and choices (the module
// protocol, "Set-up conversations"): a QR code to scan, drawn by the core and
// shown as an image, a table of typed results, formatted here, and a text to
// copy, such as this machine's public key. And a
// device whose firmware is too old for its module ("Firmware too old"), in
// the UI's own words: an entry of a choice that cannot be chosen, an error
// step, the device's page.
import { useEffect, useRef, useState } from 'preact/hooks';
import { qrOf } from '../api/qr';
import type { FirmwareRequired, SetupStep, StepCopy as Copy, StepLink as Link, StepQr as Qr, StepTable as Table, TableCell as Cell } from '../api/types';
import { copyText, selectText } from '../kit/copy';
import { Icon, type IconName } from '../kit/icons';
import { Button, Pill, Spinner } from '../kit/kit';
import { errorText } from '../state/errors';
import { millis, quantity } from '../text/format';
import { t, tx, type Key } from '../text/t';
import './step.css';

type Step = SetupStep['step'];
type Status = Extract<Cell, { kind: 'status' }>['status'];

/** Schemes never made into a link, whatever a module sends. */
const UNSAFE = new Set(['javascript', 'data', 'vbscript', 'file', 'blob', 'about', 'filesystem']);

/** A QR code's text as a link, when it is an address a phone opens: https://… or an app's own scheme://…. */
export function openable(text: string): string | undefined {
  const m = /^([a-z][a-z0-9+.-]*):\/\//i.exec(text);
  return m && !UNSAFE.has(m[1]!.toLowerCase()) ? text : undefined;
}

export function StepQr({ qr }: { qr: Qr }) {
  const [url, setUrl] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    let made: string | undefined;
    setUrl(null);
    setError(null);
    qrOf(qr.text).then(
      (u) => {
        if (live) setUrl((made = u));
        else URL.revokeObjectURL(u);
      },
      (e: unknown) => live && setError(errorText(e)),
    );
    return () => {
      live = false;
      if (made) URL.revokeObjectURL(made);
    };
  }, [qr.text]);
  const link = openable(qr.text);
  return (
    <figure class="step-qr">
      <div class="step-qr-code">{url ? <img src={url} alt={qr.caption} /> : error ? <Icon name="warn" /> : <Spinner />}</div>
      <figcaption class="stack-sm">
        <span>{qr.caption}</span>
        {error && (
          <span class="muted small" role="alert">
            {error}
          </span>
        )}
        {link && (
          <a href={link} target="_blank" rel="noopener noreferrer">
            {t('flow.qr_open')}
          </a>
        )}
      </figcaption>
    </figure>
  );
}

const STATUS: Record<Status, { tone: string; icon: IconName; name: Key }> = {
  ok: { tone: 'ok', icon: 'check', name: 'flow.status.ok' },
  warning: { tone: 'warn', icon: 'warn', name: 'flow.status.warning' },
  failed: { tone: 'danger', icon: 'x', name: 'flow.status.failed' },
};

function CellView({ cell }: { cell: Cell }) {
  switch (cell.kind) {
    case 'text':
      return <>{cell.text}</>;
    case 'number':
      return <>{quantity(cell.number, cell.unit, 3)}</>;
    case 'duration':
      return <>{millis(cell.ms)}</>;
    case 'status': {
      const s = STATUS[cell.status];
      return (
        <span class={`step-status tone-${s.tone}`}>
          <Icon name={s.icon} size={14} />
          {cell.text || t(s.name)}
        </span>
      );
    }
  }
}

/** The protocol's limits, kept here too whatever a module sends. */
const COLUMNS = 8;
const ROWS = 200;

/** Columns past which a table becomes a card per row where it has no room. */
const STACK_FROM = 4;

export function StepTable({ table }: { table: Table }) {
  const columns = table.columns.slice(0, COLUMNS);
  const title = (c: (typeof columns)[number]) => (c.key ? tx(`flow.column.${c.key}`, c.title) : c.title);
  return (
    <div class="step-table-wrap">
      <table class={columns.length >= STACK_FROM ? 'step-table step-table-wide' : 'step-table'}>
        <thead>
          <tr>
            {columns.map((c) => (
              <th scope="col" key={c.id}>
                {title(c)}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {table.rows.slice(0, ROWS).map((row, i) => (
            <tr key={i}>
              {columns.map((c) => {
                const cell = row[c.id];
                return (
                  <td
                    key={c.id}
                    data-label={title(c)}
                    class={cell?.kind === 'number' || cell?.kind === 'duration' ? 'step-num' : undefined}
                  >
                    {cell && <CellView cell={cell} />}
                  </td>
                );
              })}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

type Entry = NonNullable<Step['choices']>[number];

/** The device an error step is about: "name (model)", or the one it has. */
function named(need: FirmwareRequired): string | undefined {
  return need.name && need.model ? `${need.name} (${need.model})` : need.name || need.model;
}

/**
 * Why a device is too old, a whole sentence each: what HomeSM needs, what
 * the device runs, what to do; then the maker's instructions, when the
 * module gives them. `on`: a device found while adding one, an error step
 * (which names the device), or the device's own page.
 */
export function TooOld({ need, on }: { need: FirmwareRequired; on: 'adding' | 'step' | 'device' }) {
  const device = on === 'step' ? named(need) : undefined;
  const page = on === 'device';
  const installed = need.installed;
  const words = [
    device ? t('firmware.needs_named', { device, version: need.version }) : t('firmware.needs', { version: need.version }),
    installed ? t(page ? 'firmware.it_runs' : 'firmware.yours_runs', { installed }) : t(page ? 'firmware.it_older' : 'firmware.yours_older'),
    t(page ? 'firmware.not_used' : 'firmware.then_add'),
  ];
  return (
    <>
      <span>{words.join(' ')}</span>
      {need.help_url && /^https:\/\//.test(need.help_url) && (
        <a class="small" href={need.help_url} target="_blank" rel="noopener noreferrer">
          {t('firmware.how_to_update')}
        </a>
      )}
    </>
  );
}

/** A device found whose firmware is too old: its name, what the module read of it and why; it cannot be chosen. */
export function TooOldEntry({ entry }: { entry: Entry }) {
  return (
    <div class="choice too-old" aria-disabled="true">
      <span class="too-old-head">
        <span class="choice-title">{entry.title}</span>
        <Pill tone="warn">{t('firmware.too_old')}</Pill>
      </span>
      {entry.text && <span class="choice-text">{entry.text}</span>}
      {entry.firmware_required && (
        <span class="too-old-words small">
          <TooOld need={entry.firmware_required} on="adding" />
        </span>
      )}
    </div>
  );
}

/** A step's link: an address the person opens in a new tab, such as a maker's sign-in page. Only https, or http on this machine. */
export function StepLink({ link }: { link: Link }) {
  if (!/^(https:\/\/\S+|http:\/\/(127\.0\.0\.1|localhost)[:/]\S*)$/i.test(link.url)) return null;
  return (
    <p class="step-link">
      <a class="btn btn-primary" href={link.url} target="_blank" rel="noopener noreferrer">
        <Icon name="link" />
        <span>{link.text}</span>
      </a>
    </p>
  );
}

/** How long Copy says "Copied" after a copy, in milliseconds. */
const COPIED_MS = 2000;

/**
 * A step's text to copy (never a secret): its caption, the text in a fixed-width box that cannot
 * be edited, and Copy. "Copied" is said on the button for a moment and to a screen reader; where
 * the browser does not allow the copy (plain http from another machine), the text is selected
 * for the person to copy by hand, and a line says so.
 */
export function StepCopy({ copy }: { copy: Copy }) {
  const box = useRef<HTMLPreElement>(null);
  const part = useRef<HTMLElement>(null);
  const [said, setSaid] = useState<'copied' | 'by_hand' | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout>>();
  useEffect(() => () => clearTimeout(timer.current), []);
  const press = async () => {
    clearTimeout(timer.current);
    if (await copyText(copy.text, part.current)) {
      setSaid('copied');
      timer.current = setTimeout(() => setSaid((s) => (s === 'copied' ? null : s)), COPIED_MS);
    } else {
      setSaid('by_hand');
      if (box.current) selectText(box.current);
    }
  };
  return (
    <figure class="step-copy" ref={part}>
      <figcaption>{copy.caption}</figcaption>
      <pre class="step-copy-text" ref={box} tabIndex={0}>
        {copy.text}
      </pre>
      <div>
        <Button size="sm" icon={said === 'copied' ? 'check' : 'copy'} onClick={() => void press()}>
          {t(said === 'copied' ? 'common.copied' : 'common.copy')}
        </Button>
      </div>
      <p class={said === 'by_hand' ? 'step-copy-note small' : 'visually-hidden'} role="status">
        {said === 'by_hand' ? t('flow.copy_by_hand') : said === 'copied' ? t('common.copied') : ''}
      </p>
    </figure>
  );
}

/** A step's link, QR code, table and text to copy, when it has them. */
export function StepParts({ step }: { step: Step }) {
  return (
    <>
      {step.link && <StepLink link={step.link} />}
      {step.qr && <StepQr qr={step.qr} />}
      {step.table && <StepTable table={step.table} />}
      {step.copy && <StepCopy copy={step.copy} key={step.copy.text} />}
    </>
  );
}
