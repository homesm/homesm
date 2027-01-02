// The UI's small kit: buttons, fields, switches, sliders, pills and page
// parts. Native controls first (labels, focus and keyboard come with them);
// every text a component shows is passed in already translated.
import type { ComponentChildren, JSX } from 'preact';
import { useId, useRef, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { t } from '../text/t';
import { Icon, type IconName } from './icons';

export const cx = (...c: (string | false | null | undefined)[]) => c.filter(Boolean).join(' ');

type ButtonProps = Omit<JSX.HTMLAttributes<HTMLButtonElement>, 'icon' | 'size'> & {
  variant?: 'primary' | 'secondary' | 'ghost' | 'danger' | 'quiet';
  size?: 'sm' | 'md' | 'lg';
  icon?: IconName;
  block?: boolean;
  busy?: boolean;
  type?: 'button' | 'submit';
  disabled?: boolean;
};

export function Button({ variant = 'secondary', size = 'md', icon, block, busy, children, class: cls, type = 'button', disabled, ...rest }: ButtonProps) {
  return (
    <button
      type={type}
      class={cx('btn', `btn-${variant}`, size !== 'md' && `btn-${size}`, block && 'btn-block', busy && 'is-busy', cls as string)}
      disabled={disabled || busy}
      aria-busy={busy || undefined}
      {...rest}
    >
      {busy ? <span class="spinner" aria-hidden="true" /> : icon && <Icon name={icon} size={size === 'sm' ? 16 : 18} />}
      {children && <span class="btn-label">{children}</span>}
    </button>
  );
}

export function IconButton({ icon, label, size = 'md', class: cls, ...rest }: Omit<ButtonProps, 'children'> & { icon: IconName; label: string }) {
  return (
    <button type="button" class={cx('icon-btn', size !== 'md' && `icon-btn-${size}`, cls as string)} aria-label={label} title={label} {...rest}>
      <Icon name={icon} size={size === 'sm' ? 16 : 20} />
    </button>
  );
}

export function LinkButton({ href, icon, children, variant = 'secondary', size = 'md', block }: { href: string; icon?: IconName; children: ComponentChildren; variant?: ButtonProps['variant']; size?: ButtonProps['size']; block?: boolean }) {
  return (
    <Link href={href} class={cx('btn', `btn-${variant}`, size !== 'md' && `btn-${size}`, block && 'btn-block')}>
      {icon && <Icon name={icon} size={size === 'sm' ? 16 : 18} />}
      <span class="btn-label">{children}</span>
    </Link>
  );
}

interface FieldProps {
  label: ComponentChildren;
  hint?: ComponentChildren;
  error?: string | null;
  children: (id: string, describedBy: string | undefined) => ComponentChildren;
  class?: string;
  hideLabel?: boolean;
}

/** A labelled field with a hint and an error under it. */
export function Field({ label, hint, error, children, class: cls, hideLabel }: FieldProps) {
  const id = useId();
  const hid = hint ? `${id}-h` : undefined;
  const eid = error ? `${id}-e` : undefined;
  const by = [hid, eid].filter(Boolean).join(' ') || undefined;
  return (
    <div class={cx('field', error && 'has-error', cls)}>
      <label class={hideLabel ? 'visually-hidden' : 'field-label'} for={id}>
        {label}
      </label>
      {children(id, by)}
      {hint && !error && (
        <p class="field-hint" id={hid}>
          {hint}
        </p>
      )}
      {error && (
        <p class="field-error" id={eid} role="alert">
          <Icon name="warn" size={14} />
          {error}
        </p>
      )}
    </div>
  );
}

type InputProps = Omit<JSX.InputHTMLAttributes<HTMLInputElement>, 'onInput' | 'value' | 'label'> & {
  label: ComponentChildren;
  value: string;
  onValue: (v: string) => void;
  hint?: ComponentChildren;
  error?: string | null;
  type?: string;
  suffix?: ComponentChildren;
};

export function TextField({ label, value, onValue, hint, error, suffix, class: cls, ...rest }: InputProps) {
  return (
    <Field label={label} hint={hint} error={error} class={cls as string}>
      {(id, by) => (
        <div class="input-wrap">
          <input
            id={id}
            class="input"
            value={value}
            aria-invalid={error ? true : undefined}
            aria-describedby={by}
            onInput={(e) => onValue((e.target as HTMLInputElement).value)}
            {...rest}
          />
          {suffix && <span class="input-suffix">{suffix}</span>}
        </div>
      )}
    </Field>
  );
}

/** Text of several lines that a person pastes or types, such as a configuration file: a fixed-width font,
 * `rows` lines high (10 unless said), no spell checking, correction or capitals of its own, wrapping within
 * its width and scrolling inside itself, never the page. Its line ends are the value's, as typed. No native
 * `maxlength`: it counts UTF-16 units and would cut a text that a limit in characters allows. */
export function TextAreaField({ label, value, onValue, hint, error, rows = 10 }: { label: ComponentChildren; value: string; onValue: (v: string) => void; hint?: ComponentChildren; error?: string | null; rows?: number }) {
  return (
    <Field label={label} hint={hint} error={error}>
      {(id, by) => (
        <textarea
          id={id}
          class="input input-lines"
          value={value}
          rows={rows}
          spellcheck={false}
          // Safari reads the attribute; Chrome's boolean property would take the word "off" as true.
          ref={(el) => el?.setAttribute('autocorrect', 'off')}
          autocapitalize="off"
          autoComplete="off"
          aria-invalid={error ? true : undefined}
          aria-describedby={by}
          onInput={(e) => onValue((e.target as HTMLTextAreaElement).value)}
        />
      )}
    </Field>
  );
}

export function PasswordField(props: Omit<InputProps, 'type'>) {
  const [show, setShow] = useState(false);
  return (
    <TextField
      {...props}
      type={show ? 'text' : 'password'}
      suffix={
        // Named for what it shows: a password, a key or a token alike.
        <button type="button" class="input-reveal" onClick={() => setShow(!show)} aria-pressed={show} aria-label={t('common.show_typed')} title={t('common.show_typed')}>
          <Icon name={show ? 'eyeoff' : 'eye'} size={18} />
        </button>
      }
    />
  );
}

export interface Option {
  value: string;
  label: string;
  group?: string;
  disabled?: boolean;
}

/** A choice from a list; `hideLabel` keeps the label for screen readers only, where the choices say what they are ("All rooms"). */
export function SelectField({ label, value, onValue, options, hint, error, disabled, placeholder, hideLabel }: { label: ComponentChildren; value: string; onValue: (v: string) => void; options: Option[]; hint?: ComponentChildren; error?: string | null; disabled?: boolean; placeholder?: string; hideLabel?: boolean }) {
  const groups = new Map<string, Option[]>();
  for (const o of options) {
    const g = o.group ?? '';
    if (!groups.has(g)) groups.set(g, []);
    groups.get(g)!.push(o);
  }
  return (
    <Field label={label} hint={hint} error={error} hideLabel={hideLabel}>
      {(id, by) => (
        <div class="select-wrap">
          <select id={id} class="input select" value={value} disabled={disabled} aria-describedby={by} onChange={(e) => onValue((e.target as HTMLSelectElement).value)}>
            {placeholder !== undefined && (
              <option value="" disabled>
                {placeholder}
              </option>
            )}
            {[...groups].map(([g, opts]) =>
              g ? (
                <optgroup label={g} key={g}>
                  {opts.map((o) => (
                    <option value={o.value} key={o.value} disabled={o.disabled}>
                      {o.label}
                    </option>
                  ))}
                </optgroup>
              ) : (
                opts.map((o) => (
                  <option value={o.value} key={o.value} disabled={o.disabled}>
                    {o.label}
                  </option>
                ))
              ),
            )}
          </select>
          <Icon name="down" size={16} class="select-chevron" />
        </div>
      )}
    </Field>
  );
}

/** An on/off switch: a button with role="switch". */
export function Switch({ checked, onChange, label, disabled, pending, labelledBy, size }: { checked: boolean; onChange: (v: boolean) => void; label?: string; disabled?: boolean; pending?: boolean; labelledBy?: string; size?: 'sm' }) {
  return (
    <button
      type="button"
      role="switch"
      class={cx('switch', checked && 'is-on', pending && 'is-pending', size === 'sm' && 'switch-sm')}
      aria-checked={checked}
      aria-label={label}
      aria-labelledby={labelledBy}
      disabled={disabled}
      onClick={(e) => {
        e.stopPropagation();
        onChange(!checked);
      }}
    >
      <span class="switch-thumb" />
    </button>
  );
}

/** A labelled switch row: the text on one side, the switch on the other. */
export function SwitchRow({ label, hint, checked, onChange, disabled }: { label: ComponentChildren; hint?: ComponentChildren; checked: boolean; onChange: (v: boolean) => void; disabled?: boolean }) {
  const id = useId();
  return (
    <div class={cx('switch-row', !!hint && 'has-hint')}>
      <div class="switch-row-text">
        <span id={id} class="switch-row-label">
          {label}
        </span>
        {hint && <span class="switch-row-hint">{hint}</span>}
      </div>
      <Switch checked={checked} onChange={onChange} labelledBy={id} disabled={disabled} />
    </div>
  );
}

/**
 * A slider that shows its value while dragged and reports the end (`onCommit`),
 * so a lamp gets one command per gesture, not one per pixel.
 */
export function Slider({ label, value, min = 0, max = 100, step = 1, format, onCommit, disabled, class: cls, track, hideLabel }: { label: string; value: number; min?: number; max?: number; step?: number; format: (v: number) => string; onCommit: (v: number) => void; disabled?: boolean; class?: string; track?: string; hideLabel?: boolean }) {
  const [drag, setDrag] = useState<number | null>(null);
  const id = useId();
  const v = drag ?? value;
  const pct = max > min ? ((v - min) / (max - min)) * 100 : 0;
  const ref = useRef<HTMLInputElement>(null);
  return (
    <div class={cx('slider', cls)}>
      {!hideLabel && (
        <div class="slider-head">
          <label for={id} class="slider-label">
            {label}
          </label>
          <span class="slider-value num">{format(v)}</span>
        </div>
      )}
      <input
        ref={ref}
        id={id}
        type="range"
        class={cx('range', track)}
        min={min}
        max={max}
        step={step}
        value={v}
        disabled={disabled}
        aria-label={hideLabel ? label : undefined}
        aria-valuetext={format(v)}
        style={{ '--pct': `${pct}%` }}
        onInput={(e) => setDrag(Number((e.target as HTMLInputElement).value))}
        onChange={(e) => {
          const n = Number((e.target as HTMLInputElement).value);
          setDrag(null);
          onCommit(n);
        }}
        onClick={(e) => e.stopPropagation()}
      />
    </div>
  );
}

/** One of a few choices, as a row of buttons; none marked with `value` null, where none of them says what is so. */
export function Segmented<T extends string>({ value, options, onChange, label }: { value: T | null; options: { value: T; label: string; icon?: IconName }[]; onChange: (v: T) => void; label: string }) {
  return (
    <div class="segmented" role="radiogroup" aria-label={label}>
      {options.map((o) => (
        <button type="button" role="radio" aria-checked={o.value === value} class={cx('seg', o.value === value && 'is-on')} onClick={() => onChange(o.value)} key={o.value}>
          {o.icon && <Icon name={o.icon} size={16} />}
          {o.label}
        </button>
      ))}
    </div>
  );
}

export type Tone = 'ok' | 'warn' | 'danger' | 'info' | 'neutral' | 'on' | 'accent';

export function Pill({ tone = 'neutral', children, icon, title }: { tone?: Tone; children: ComponentChildren; icon?: IconName; title?: string }) {
  return (
    <span class={cx('pill', `tone-${tone}`)} title={title}>
      {icon && <Icon name={icon} size={14} />}
      {children}
    </span>
  );
}

export function Spinner({ label }: { label?: string }) {
  return <span class="spinner" role={label ? 'status' : undefined} aria-label={label} />;
}

export function Empty({ icon, title, children, action }: { icon?: IconName; title: ComponentChildren; children?: ComponentChildren; action?: ComponentChildren }) {
  return (
    <div class="empty">
      {icon && (
        <span class="empty-icon">
          <Icon name={icon} size={28} />
        </span>
      )}
      <h3 class="empty-title">{title}</h3>
      {children && <p class="empty-text">{children}</p>}
      {action && <div class="empty-action">{action}</div>}
    </div>
  );
}

export function PageHead({ title, back, actions, sub }: { title: ComponentChildren; back?: string; actions?: ComponentChildren; sub?: ComponentChildren }) {
  return (
    <header class={cx('page-head', !!actions && 'has-actions')}>
      {back && (
        <Link href={back} class="icon-btn page-back" aria-label={t('common.back')} title={t('common.back')}>
          <Icon name="back" />
        </Link>
      )}
      <div class="page-titles">
        <h1 class="page-title">{title}</h1>
        {sub && <p class="page-sub">{sub}</p>}
      </div>
      {actions && <div class="page-actions">{actions}</div>}
    </header>
  );
}

/** A card; with `titleId` its title carries that id and names the card's region, for cards alike whose buttons say the same ("Settings", "Forget"). */
export function Card({ children, class: cls, title, actions, titleId }: { children: ComponentChildren; class?: string; title?: ComponentChildren; actions?: ComponentChildren; titleId?: string }) {
  const named = !!(title && titleId);
  return (
    <section class={cx('card', cls)} aria-labelledby={named ? titleId : undefined}>
      {(title || actions) && (
        <div class="card-head">
          {title && (
            <h2 class="card-title" id={named ? titleId : undefined}>
              {title}
            </h2>
          )}
          {actions && <div class="card-actions">{actions}</div>}
        </div>
      )}
      {children}
    </section>
  );
}

/** A row in a list: an icon, a text with a line under it, and something at the end. */
export function Row({ icon, title, sub, end, href, onClick, tone }: { icon?: IconName; title: ComponentChildren; sub?: ComponentChildren; end?: ComponentChildren; href?: string; onClick?: () => void; tone?: Tone }) {
  const inner = (
    <>
      {icon && (
        <span class={cx('row-icon', tone && `tone-${tone}`)}>
          <Icon name={icon} size={18} />
        </span>
      )}
      <span class="row-text">
        <span class="row-title">{title}</span>
        {sub && <span class="row-sub">{sub}</span>}
      </span>
      {end && <span class="row-end">{end}</span>}
      {(href || onClick) && !end && <Icon name="right" size={16} class="row-chevron" />}
    </>
  );
  if (href)
    return (
      <Link href={href} class="row row-link">
        {inner}
      </Link>
    );
  if (onClick)
    return (
      <button type="button" class="row row-link" onClick={onClick}>
        {inner}
      </button>
    );
  return <div class="row">{inner}</div>;
}

/** A bar for memory and progress. */
export function Meter({ value, max, label, tone }: { value: number; max: number; label: string; tone?: Tone }) {
  const pct = max > 0 ? Math.min(100, (value / max) * 100) : 0;
  return (
    <div class={cx('meter', tone && `tone-${tone}`)} role="meter" aria-valuemin={0} aria-valuemax={max} aria-valuenow={value} aria-label={label}>
      <span class="meter-fill" style={{ inlineSize: `${pct}%` }} />
    </div>
  );
}
