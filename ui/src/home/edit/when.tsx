// A card's condition in its sheet, as the simple editor offers it: always,
// or while someone is home or nobody is, everyone at home is asleep, a
// visitor is here, the home is on holiday, after sunset until sunrise or in
// daylight, or while a value of a device is above or below a number or is a
// state. A condition beyond these (more options: several tests, the time,
// the mode, who is looking, the screen) is said in one sentence instead and
// kept as it is (summary.ts); "More options" changes it (more.tsx).
import type { CardCondition, CardValue, Device } from '../../api/types';
import { optionsOf } from '../../controls/values';
import { Segmented, SelectField, TextField } from '../../kit/kit';
import { system } from '../../state/system';
import { boolText, optionName } from '../../text/names';
import { t } from '../../text/t';
import type { Card } from '../cards';
import { deviceById, placeById } from '../model';
import { holds } from '../when';
import { shownWords, simpleWhen } from './summary';
import { showable, shownDevices, valueLabel, type Val } from './values';

type People = NonNullable<CardCondition['people']>;
export const PEOPLE: People[] = ['someone_home', 'nobody_home', 'everyone_asleep', 'visitors_home', 'on_holiday'];
type Choice = 'always' | People | 'sun_down' | 'sun_up' | 'value';
const CHOICES: Choice[] = ['always', ...PEOPLE, 'sun_down', 'sun_up', 'value'];
type Test = NonNullable<CardCondition['value']>;

/** Values a condition can compare: numbers, states that switch, and words of a list. */
export const comparable = (d: Device): Val[] =>
  showable(d).filter((v) => v.capability !== 'weather' && v.capability !== 'solar_forecast' && (v.type === 'number' || v.type === 'integer' || v.type === 'boolean' || v.type === 'enum'));

const choiceOf = (w: CardCondition | undefined): Choice => (!w ? 'always' : w.people ? w.people : w.sun ? (w.sun === 'down' ? 'sun_down' : 'sun_up') : 'value');
const key = (v: CardValue) => `${v.part ?? ''}|${v.capability}|${v.value}`;

/** A first comparison for a value: above its reading now, true, or its first word. */
export function firstTest(d: Device, v: Val): CardCondition {
  const base = { device: d.id, part: v.part, capability: v.capability, value: v.value };
  if (v.type === 'boolean') return { value: { ...base, equals: true } };
  if (v.type === 'enum') {
    const part = d.parts.find((p) => p.id === v.part);
    return { value: { ...base, equals: (part && optionsOf(part, v.capability, v.value)[0]) ?? '' } };
  }
  return { value: { ...base, above: 0 } };
}

/** A first value test: of the card's own device when it has a value to compare, else of the first device that has one. */
export function firstValueTest(card?: Card): CardCondition | undefined {
  const own = card?.device ? deviceById.value.get(card.device) : undefined;
  const d = own && comparable(own).length ? own : shownDevices().find((x) => comparable(x).length);
  return d ? firstTest(d, comparable(d)[0]!) : undefined;
}

/** A value test's fields: the device, its value, and how it compares. */
export function ValueFields({ test, put }: { test: Test; put: (next: CardCondition, step?: string) => void }) {
  const d = deviceById.value.get(test.device);
  const vals = d ? comparable(d) : [];
  const v = vals.find((x) => x.part === test.part && x.capability === test.capability && x.value === test.value);
  const part = d ? d.parts.find((p) => p.id === test.part) : undefined;
  return (
    <>
      <SelectField
        label={t('edit.device')}
        value={test.device}
        options={shownDevices()
          .filter((x) => comparable(x).length > 0)
          .map((x) => ({ value: x.id, label: x.name, group: x.place ? placeById.value.get(x.place)?.name : undefined }))}
        onValue={(id) => {
          const nd = deviceById.value.get(id);
          if (nd) put(firstTest(nd, comparable(nd)[0]!));
        }}
      />
      {d && (
        <SelectField
          label={t('edit.value')}
          value={key(test)}
          options={vals.map((x) => ({ value: key(x), label: valueLabel(d, x) }))}
          onValue={(k) => {
            const nv = vals.find((x) => key(x) === k);
            if (nv) put(firstTest(d, nv));
          }}
        />
      )}
      {v && (v.type === 'number' || v.type === 'integer') && (
        <div class="sheet-pair">
          <Segmented
            label={t('edit.when_compare')}
            value={test.below !== undefined ? 'below' : 'above'}
            onChange={(how) => {
              const n = test.above ?? test.below ?? 0;
              const { above: _a, below: _b, ...rest } = test;
              put({ value: how === 'above' ? { ...rest, above: n } : { ...rest, below: n } });
            }}
            options={[
              { value: 'above', label: t('edit.when_above') },
              { value: 'below', label: t('edit.when_below') },
            ]}
          />
          <TextField
            label={t('edit.when_number')}
            type="number"
            inputMode="decimal"
            value={String(test.above ?? test.below ?? '')}
            onValue={(s) => {
              const n = Number(s);
              if (s.trim() === '' || !Number.isFinite(n)) return;
              put({ value: test.below !== undefined ? { ...test, below: n } : { ...test, above: n } }, 'when');
            }}
          />
        </div>
      )}
      {v && v.type === 'boolean' && (
        <Segmented
          label={t('edit.when_equals')}
          value={String(test.equals === true)}
          onChange={(b) => put({ value: { ...test, equals: b === 'true' } })}
          options={[
            { value: 'true', label: boolText(v.capability, v.value, true) },
            { value: 'false', label: boolText(v.capability, v.value, false) },
          ]}
        />
      )}
      {v && v.type === 'enum' && part && (
        <SelectField
          label={t('edit.when_equals')}
          value={String(test.equals ?? '')}
          options={optionsOf(part, v.capability, v.value).map((o) => ({ value: o, label: optionName(o, v.capability) }))}
          onValue={(o) => put({ value: { ...test, equals: o } })}
        />
      )}
    </>
  );
}

export function WhenPick({ card, set }: { card: Card; set: (c: Card, step?: string) => void }) {
  const w = card.when;
  const put = (next: CardCondition | undefined, step?: string) => {
    const c = { ...card, when: next } as Card;
    if (!next) delete c.when;
    set(c, step);
  };
  // Set up with more options: said in one sentence, and kept.
  if (!simpleWhen(w))
    return (
      <section class="sheet-section">
        <h3 class="control-title">{t('edit.when')}</h3>
        <p class="sheet-summary">{shownWords(w!)}</p>
        {!holds(w) && <p class="small muted">{t('edit.when_not_now')}</p>}
      </section>
    );
  const choose = (c: Choice) => {
    if (c === 'always') return put(undefined);
    if ((PEOPLE as string[]).includes(c)) return put({ people: c as People });
    if (c === 'sun_down' || c === 'sun_up') return put({ sun: c === 'sun_down' ? 'down' : 'up' });
    const first = firstValueTest(card);
    if (first) put(first);
  };
  const test = w?.value;
  return (
    <section class="sheet-section">
      <h3 class="control-title">{t('edit.when')}</h3>
      <SelectField label={<span class="visually-hidden">{t('edit.when')}</span>} value={choiceOf(w)} options={CHOICES.map((c) => ({ value: c, label: t(`edit.when_${c}`) }))} onValue={(c) => choose(c as Choice)} />
      {w?.sun && system.value?.sun === undefined && <p class="small muted">{t('edit.when_no_sun')}</p>}
      {test && <ValueFields test={test} put={put} />}
      {w && !holds(w) && <p class="small muted">{t('edit.when_not_now')}</p>}
    </section>
  );
}
