// The sheet's choices of a card someone made, from the document in its file
// (docs/contracts/cards.md): a device for each kind it is given, offered
// when a part of it has what the card needs, several where the card takes
// several; and its settings. What is as the card has it is not kept. And of
// a web page: its address.
import { useState } from 'preact/hooks';
import type { CardPart, MadeCard } from '../../api/types';
import { IconButton, SelectField, SwitchRow, TextField } from '../../kit/kit';
import { deviceName, partName } from '../../text/names';
import { t } from '../../text/t';
import type { Card, CardOf } from '../cards';
import { settingsOf } from '../cards/marketplace';
import { webAddress } from '../cards/web';
import { useMadeCards } from '../made';
import { has } from '../model';
import { shownDevices } from './values';

/** Devices of one kind on a card at most (the contract's). */
const MAX_PARTS = 20;

const key = (c: CardPart) => `${c.device}/${c.part ?? ''}`;

/** The parts that have a capability, to choose from. */
export function fitting(capability: string): { value: string; label: string; part: CardPart }[] {
  return shownDevices().flatMap((d) => {
    const parts = d.parts.filter((p) => has(p, capability));
    return parts.map((p) => ({ value: `${d.id}/${p.id}`, label: parts.length > 1 ? `${deviceName(d)} · ${partName(d, p)}` : deviceName(d), part: { device: d.id, part: p.id } }));
  });
}

/** A made card as it is added: at its own size, with the first device that fits each kind it cannot do without. */
export function newMade(c: MadeCard): Card {
  const devices = Object.fromEntries(
    (c.document.devices ?? []).flatMap((s) => {
      const first = s.optional ? undefined : fitting(s.capability)[0];
      return first ? [[s.id, [first.part]]] : [];
    }),
  );
  return { type: 'marketplace', size: c.document.sizes[0], options: { item: c.item, ...(Object.keys(devices).length ? { devices } : {}) } } as Card;
}

export function MadeOptions({ card, set }: { card: CardOf<'marketplace'>; set: (c: Card, step?: string) => void }) {
  const made = useMadeCards()?.find((c) => c.item === card.options.item);
  if (!made) return <p class="small muted">{t('made.gone')}</p>;
  const doc = made.document;
  const devices = (card.options.devices ?? {}) as Record<string, CardPart[]>;
  const settings = settingsOf(made, card);
  const put = (k: 'devices' | 'settings', v: Record<string, unknown>, step?: string) => {
    const { [k]: _, ...rest } = card.options as Record<string, unknown>;
    void _;
    set({ ...card, options: { ...rest, ...(Object.keys(v).length ? { [k]: v } : {}) } } as Card, step);
  };
  const choose = (slot: string, list: CardPart[]) => {
    const { [slot]: _, ...rest } = devices;
    void _;
    put('devices', list.length ? { ...rest, [slot]: list } : rest);
  };
  const setting = (id: string, v: unknown, step?: string) => {
    const { [id]: _, ...rest } = (card.options.settings ?? {}) as Record<string, unknown>;
    void _;
    put('settings', v === doc.settings?.find((s) => s.id === id)?.default ? rest : { ...rest, [id]: v }, step);
  };
  return (
    <>
      {doc.devices?.map((s) => {
        const all = fitting(s.capability);
        const mine = devices[s.id] ?? [];
        // One without its part is the first that fits.
        const at = (c: CardPart) => all.find((x) => x.value === key(c) || (!c.part && x.part.device === c.device));
        const free = all.filter((x) => !mine.some((c) => at(c) === x));
        return (
          <section class="sheet-section" key={s.id}>
            {s.many ? (
              <>
                <h3 class="control-title">{s.name}</h3>
                <ul class="shown-list">
                  {mine.map((c, i) => {
                    const name = at(c)?.label ?? t('cards.gone');
                    return (
                      <li class="shown-row" key={key(c)}>
                        <span class="grow">{name}</span>
                        <IconButton icon="up" size="sm" label={t('edit.value_up', { name })} disabled={i === 0} onClick={() => choose(s.id, mine.map((x, j) => (j === i - 1 ? c : j === i ? mine[i - 1]! : x)))} />
                        <IconButton icon="x" size="sm" label={t('edit.value_remove', { name })} onClick={() => choose(s.id, mine.filter((_, j) => j !== i))} />
                      </li>
                    );
                  })}
                </ul>
                {mine.length < MAX_PARTS && free.length > 0 && (
                  <SelectField label={t('made.add_device')} value="" placeholder={t('made.pick')} options={free} onValue={(v) => choose(s.id, [...mine, free.find((x) => x.value === v)!.part])} />
                )}
              </>
            ) : (
              <SelectField
                label={s.name}
                value={mine[0] ? (at(mine[0])?.value ?? '') : ''}
                options={[...(s.optional || !mine[0] || !at(mine[0]) ? [{ value: '', label: s.optional ? t('made.none') : t('made.pick') }] : []), ...all]}
                onValue={(v) => choose(s.id, v ? [all.find((x) => x.value === v)!.part] : [])}
              />
            )}
            {!all.length && <p class="small muted">{t('made.none_fit')}</p>}
          </section>
        );
      })}
      {doc.settings && doc.settings.length > 0 && (
        <section class="sheet-section">
          <h3 class="control-title">{t('made.settings')}</h3>
          {doc.settings.map((s) => {
            const v = settings[s.id];
            if (s.type === 'switch') return <SwitchRow key={s.id} label={s.name} checked={v === true} onChange={(x) => setting(s.id, x)} />;
            if (s.type === 'choice') return <SelectField key={s.id} label={s.name} value={String(v)} options={(s.choices ?? []).map((c) => ({ value: c.id, label: c.name }))} onValue={(x) => setting(s.id, x)} />;
            if (s.type === 'number') return <NumberSetting key={s.id} name={s.name} value={Number(v)} min={s.min} max={s.max} onSet={(x) => setting(s.id, x, `made:${s.id}`)} />;
            if (s.type === 'colour') return <TextField key={s.id} type="color" class="colour-field" label={s.name} value={String(v)} onValue={(x) => setting(s.id, x.toLowerCase(), `made:${s.id}`)} />;
            return <TextField key={s.id} label={s.name} value={String(v)} maxLength={200} onValue={(x) => setting(s.id, x, `made:${s.id}`)} />;
          })}
        </section>
      )}
      <p class="small muted">{made.own ? t('made.own') : t('made.from', { publisher: made.item.split('.')[0]! })}</p>
    </>
  );
}

/** A number, kept once what is typed fits. */
function NumberSetting({ name, value, min, max, onSet }: { name: string; value: number; min?: number; max?: number; onSet: (v: number) => void }) {
  const [typed, setTyped] = useState<string | null>(null);
  const text = typed ?? String(value);
  const n = Number(text);
  const fits = text.trim() !== '' && Number.isFinite(n) && (min === undefined || n >= min) && (max === undefined || n <= max);
  return (
    <TextField
      label={name}
      type="number"
      inputMode="decimal"
      step="any"
      min={min}
      max={max}
      value={text}
      error={fits ? null : min !== undefined && max !== undefined ? t('made.between', { min, max }) : t('made.number')}
      onValue={(v) => {
        setTyped(v);
        const x = Number(v);
        if (v.trim() !== '' && Number.isFinite(x) && (min === undefined || x >= min) && (max === undefined || x <= max)) onSet(x);
      }}
    />
  );
}

/** The address of a web page: kept once it is one. */
export function WebField({ value, onSet, autoFocus }: { value: string; onSet: (url: string) => void; autoFocus?: boolean }) {
  const [typed, setTyped] = useState<string | null>(null);
  const text = typed ?? value;
  const ok = webAddress(text);
  return (
    <TextField
      label={t('web.address')}
      type="url"
      inputMode="url"
      autoComplete="off"
      placeholder="https://"
      value={text}
      maxLength={1024}
      autoFocus={autoFocus}
      hint={t('web.address_hint')}
      error={text && !ok ? t('web.address_wrong') : null}
      onValue={(v) => {
        setTyped(v);
        const url = webAddress(v);
        if (url) onSet(url);
      }}
    />
  );
}
