// A picture card's sheet: the picture with what stands on it, to arrange it
// there. Something is added in the middle, or beside what stands there, and
// dragged to its place, by touch or by mouse, or moved with the arrow keys;
// a tap picks it, and below the picture stand its choices: which device,
// whether it is its button or one of its values, what a button does, the
// words under it, its icon.
import { useRef, useState } from 'preact/hooks';
import type { PictureItem } from '../../api/types';
import { isIconName } from '../../kit/icons';
import { IconPick } from '../../kit/IconPick';
import { Button, SelectField, TextField, cx } from '../../kit/kit';
import { press } from '../../kit/press';
import { deviceName, partName } from '../../text/names';
import { t } from '../../text/t';
import type { Card, CardOf } from '../cards';
import { at, itemsOf, Mark, specOf, Stage } from '../cards/picture';
import { useAutomations } from '../cards/more';
import { iconOf, tilesOf } from '../model';
import { PictureButton } from '../PictureButton';
import { pages } from '../screen';
import { showable, shownDevices, valueLabel } from './values';

/** Things on one picture at most (the contract's). */
const MAX = 40;
/** How far an arrow key moves something, in percent of the picture; with Shift, further. */
const STEP = 1;

/** Where something new is put: the middle, or the first place around it that nothing stands on. */
const PLACES = [50, 30, 70, 10, 90].flatMap((y) => [50, 30, 70, 10, 90].map((x) => ({ x, y })));
const freePlace = (items: PictureItem[]) => PLACES.find((p) => !items.some((i) => Math.abs(i.x - p.x) < 15 && Math.abs(i.y - p.y) < 15)) ?? PLACES[0]!;

const inside = (x: number) => Math.round(Math.min(100, Math.max(0, x)) * 10) / 10;

export function PictureOptions({ card, set }: { card: CardOf<'picture'>; set: (c: Card, step?: string) => void }) {
  const items = itemsOf(card);
  const [picked, setPicked] = useState<number | null>(null);
  // While something is dragged, where it is now; it is saved when let go.
  const [moving, setMoving] = useState<{ i: number; x: number; y: number } | null>(null);
  const stage = useRef<HTMLDivElement | null>(null);
  const put = (next: PictureItem[], step?: string) => set({ ...card, options: { ...card.options, items: next } } as Card, step);
  const change = (i: number, it: PictureItem, step?: string) => put(items.map((x, j) => (j === i ? it : x)), step);
  const add = (it: Omit<PictureItem, 'x' | 'y'>) => {
    put([...items, { ...freePlace(items), ...it }]);
    setPicked(items.length);
  };
  const drag = (e: PointerEvent, i: number) => {
    setPicked(i);
    const box = stage.current?.getBoundingClientRect();
    if (!box?.width || !box.height) return;
    const it = items[i]!;
    // Held where it was touched, not by its middle.
    const dx = e.clientX - box.left - (it.x / 100) * box.width;
    const dy = e.clientY - box.top - (it.y / 100) * box.height;
    let last = { x: it.x, y: it.y };
    press(e, {
      now: true,
      lift: () => undefined,
      move: (px, py) => {
        const b = stage.current?.getBoundingClientRect() ?? box;
        last = { x: inside(((px - b.left - dx) / b.width) * 100), y: inside(((py - b.top - dy) / b.height) * 100) };
        setMoving({ i, ...last });
      },
      end: (drop) => {
        setMoving(null);
        if (drop && (last.x !== it.x || last.y !== it.y)) change(i, { ...it, ...last });
      },
    });
  };
  const key = (e: KeyboardEvent, i: number) => {
    const by = e.shiftKey ? STEP * 5 : STEP;
    const d = { ArrowLeft: [-by, 0], ArrowRight: [by, 0], ArrowUp: [0, -by], ArrowDown: [0, by] }[e.key];
    if (!d) return;
    e.preventDefault();
    const it = items[i]!;
    change(i, { ...it, x: inside(it.x + d[0]!), y: inside(it.y + d[1]!) }, `picture-move:${i}`);
  };
  const devices = shownDevices().filter((d) => tilesOf(d).length);
  // What is added first: a lamp that is not on the picture, else any device that is not.
  const left = devices.filter((d) => !items.some((it) => it.device === d.id));
  const next = left.find((d) => d.kind === 'light') ?? left[0] ?? devices[0];
  const now = picked !== null ? items[picked] : undefined;
  return (
    <section class="sheet-section">
      <Stage picture={card.options.picture} class="picture-stage is-editing" stageRef={stage}>
        {items.map((it, i) => (
          <button
            type="button"
            class={cx('picture-spot', picked === i && 'is-picked')}
            style={at(moving?.i === i ? { ...it, x: moving.x, y: moving.y } : it)}
            aria-pressed={picked === i}
            aria-label={t('pic.item', { name: wordOf(it) })}
            onPointerDown={(e) => drag(e, i)}
            onKeyDown={(e) => key(e, i)}
            onClick={() => setPicked(i)}
            key={i}
          >
            <span inert>
              <Mark it={it} />
            </span>
            {it.name && <span class="picture-word">{it.name}</span>}
          </button>
        ))}
      </Stage>
      <p class="small muted">{t(items.length ? 'pic.move_hint' : 'pic.add_hint')}</p>
      <div class="cluster">
        <Button size="sm" icon="plus" disabled={items.length >= MAX || !next} onClick={() => next && add({ device: next.id })}>
          {t('pic.add_device')}
        </Button>
        <AddRun full={items.length >= MAX} onAdd={add} />
        <PictureButton label={t('look.other_picture')} onPicked={(picture) => set({ ...card, options: { ...card.options, picture } })} />
      </div>
      {now && (
        <Chosen
          key={picked}
          it={now}
          onChange={(it, step) => change(picked!, it, step && `${step}:${picked}`)}
          onRemove={() => {
            put(items.filter((_, j) => j !== picked));
            setPicked(null);
          }}
        />
      )}
    </section>
  );
}

/** What something on the picture is called: its words, its device, or what it does. */
function wordOf(it: PictureItem): string {
  if (it.name) return it.name;
  const spec = specOf(it);
  if (spec) return deviceName(spec.device);
  return it.device ? t('cards.gone') : t(it.tap?.action === 'page' ? 'pic.opens_page' : 'pic.runs');
}

type Run = { value: string; label: string; group: string };
/** Everything a button on a picture can do: the pages, the routines and the scenes. */
function useRuns(): Run[] {
  const routines = useAutomations('routines') ?? [];
  const scenes = useAutomations('scenes') ?? [];
  return [
    ...routines.map((r) => ({ value: `routine:${r.document.id}`, label: r.document.name, group: t('edit.routines') })),
    ...scenes.map((s) => ({ value: `scene:${s.document.id}`, label: s.document.name, group: t('edit.scenes') })),
    ...pages.value.filter((p) => !p.hidden).map((p) => ({ value: `page:${p.id}`, label: p.name || t('arrange.page'), group: t('arrange.pages') })),
  ];
}
function tapOf(v: string): PictureItem['tap'] {
  const at = v.indexOf(':');
  const [k, id] = [v.slice(0, at), v.slice(at + 1)];
  return k === 'page' ? { action: 'page', page: id } : k === 'scene' ? { action: 'run', scene: id } : { action: 'run', routine: id };
}

function AddRun({ full, onAdd }: { full: boolean; onAdd: (it: Omit<PictureItem, 'x' | 'y'>) => void }) {
  const runs = useRuns();
  return (
    <Button size="sm" icon="plus" disabled={full || !runs.length} onClick={() => onAdd({ name: runs[0]!.label.slice(0, 60), tap: tapOf(runs[0]!.value) })}>
      {t('pic.add_button')}
    </Button>
  );
}

/** The choices of the one picked. */
function Chosen({ it, onChange, onRemove }: { it: PictureItem; onChange: (it: PictureItem, step?: string) => void; onRemove: () => void }) {
  const runs = useRuns();
  const spec = specOf(it);
  const without = (...keys: (keyof PictureItem)[]) => Object.fromEntries(Object.entries(it).filter(([k]) => !keys.includes(k as keyof PictureItem))) as unknown as PictureItem;
  // A device with several tiles is chosen tile by tile.
  const tiles = shownDevices().flatMap((d) => tilesOf(d).map((s, _, all) => ({ value: all.length > 1 ? `${d.id}/${s.part.id}` : d.id, label: all.length > 1 ? `${deviceName(d)} · ${partName(d, s.part)}` : deviceName(d) })));
  const mine = spec && tiles.find((x) => x.value === `${spec.device.id}/${spec.part.id}` || x.value === spec.device.id);
  const values = spec ? showable(spec.device, spec.part) : [];
  const run = it.tap?.action === 'page' ? `page:${it.tap.page}` : it.tap?.scene ? `scene:${it.tap.scene}` : `routine:${it.tap?.routine ?? ''}`;
  return (
    <div class="picture-chosen stack-sm">
      <h3 class="control-title">{wordOf(it)}</h3>
      {it.device !== undefined ? (
        <>
          <SelectField
            label={t('edit.device')}
            value={mine?.value ?? ''}
            placeholder={mine ? undefined : t('cards.gone')}
            options={tiles}
            onValue={(v) => {
              const [device, part] = v.split('/');
              onChange({ ...without('part', 'capability', 'value', 'icon'), device: device!, ...(part ? { part } : {}) });
            }}
          />
          {spec && values.length > 0 && (
            <SelectField
              label={t('pic.show_as')}
              value={it.capability ? `${it.part ?? spec.part.id}|${it.capability}|${it.value}` : ''}
              options={[{ value: '', label: t('pic.as_button') }, ...values.map((v) => ({ value: `${v.part ?? spec.part.id}|${v.capability}|${v.value}`, label: valueLabel(spec.device, v), group: t('pic.as_value') }))]}
              onValue={(v) => {
                if (!v) return onChange(without('capability', 'value', ...(tilesOf(spec.device).length > 1 ? [] : (['part'] as const))));
                const [part, capability, value] = v.split('|');
                onChange({ ...without('icon'), part: part!, capability: capability!, value: value! });
              }}
            />
          )}
        </>
      ) : (
        <SelectField label={t('pic.does')} value={run} options={runs} onValue={(v) => onChange({ ...it, tap: tapOf(v) })} />
      )}
      <TextField label={t('pic.words')} value={it.name ?? ''} maxLength={60} onValue={(v) => onChange(v.trim() ? { ...it, name: v } : without('name'), 'picture-name')} />
      {!it.capability && (
        <IconPick
          value={it.icon ?? ''}
          auto={spec ? iconOf(spec.device, spec.part) : it.tap?.action === 'page' ? 'page' : 'play'}
          label={t('icon.change')}
          onPick={(icon) => onChange(isIconName(icon) ? { ...it, icon } : without('icon'))}
        />
      )}
      <div class="cluster">
        <Button size="sm" variant="quiet" icon="trash" onClick={onRemove}>
          {t('pic.take_off')}
        </Button>
      </div>
    </div>
  );
}
