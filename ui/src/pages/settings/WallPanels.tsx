// Wall panels the hub knows, in Settings › This browser, for an
// administrator with more options: a browser made a panel gets a name on
// the hub and a layer of the home screen of its own; each panel starts on
// the home screen, a page, the Plan page, the Calendar tab as a family
// board (its days and whether today's chores show beside them) or the
// Energy page, shows a clock while nobody touches it (or not), with the
// home's photos behind it (PanelPhotos.tsx; or not), and may have a PIN of 4 to 8 digits that leaves
// panel mode on that browser only. Holding the lock and signing in always
// leaves it too. Its screen is arranged from the home screen's editor
// ("Edit the screen for…").
import { useEffect, useState } from 'preact/hooks';
import { panels } from '../../api/panels';
import type { Panel } from '../../api/types';
import { confirm, Dialog } from '../../kit/dialog';
import { Button, Row, SelectField, SwitchRow, TextField } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { loadPeople, people } from '../../state/system';
import { toast } from '../../state/toasts';
import { t } from '../../text/t';
import { pages as screenPages } from '../../home/screen';

/** The starts that are a page of their own, beside the home screen and `page:<id>`. */
const OWN = ['plan', 'calendar', 'energy'] as const;
const own = (v: string): v is (typeof OWN)[number] => (OWN as readonly string[]).includes(v);
/** What a panel starts on, as one choice: the home screen, the Plan page, the calendar, the Energy page, or `page:<id>`. */
const startOf = (p: Pick<Panel, 'start' | 'page'>) => (p.start === 'page' && p.page ? `page:${p.page}` : own(p.start) ? p.start : 'home');
const fromStart = (v: string): Pick<Panel, 'start'> & { page?: string | null } => (v.startsWith('page:') ? { start: 'page', page: v.slice(5) } : { start: own(v) ? v : 'home', page: null });

/** The choices of what a panel starts on. */
export function useStarts() {
  return [
    { value: 'home', label: t('panel.home') },
    { value: 'plan', label: t('panel.plan') },
    { value: 'calendar', label: t('panel.calendar') },
    { value: 'energy', label: t('panel.energy') },
    ...screenPages.value.map((p) => ({ value: `page:${p.id}`, label: p.name })),
  ];
}

/** The home's panels, read for an administrator when `on`. */
export function usePanels(on: boolean) {
  const [list, setList] = useState<Panel[] | null>(null);
  const load = () => panels.list().then(setList, () => setList([]));
  useEffect(() => {
    if (on) void load();
  }, [on]);
  return { list, load };
}

/** Which panel this browser becomes: none the hub knows, one it knows, or a new one with a name. */
export function KnownAs({ list, value, onValue, name, onName }: { list: Panel[]; value: string; onValue: (v: string) => void; name: string; onName: (v: string) => void }) {
  return (
    <div class="stack-sm">
      <SelectField
        label={t('panel.known_as')}
        value={value}
        onValue={onValue}
        hint={t('panel.known_hint')}
        options={[{ value: '', label: t('panel.known_none') }, ...list.map((p) => ({ value: p.id, label: p.name })), { value: 'new', label: t('panel.known_new') }]}
      />
      {value === 'new' && <TextField label={t('panel.name')} value={name} onValue={onName} maxLength={40} placeholder={t('panel.name_hint')} />}
    </div>
  );
}

/** A PIN of 4 to 8 digits, shown as it is typed. */
function PinDialog({ panel, onClose }: { panel: Panel; onClose: (changed: boolean) => void }) {
  const [pin, setPin] = useState('');
  const [busy, setBusy] = useState(false);
  const ok = /^[0-9]{4,8}$/.test(pin);
  const save = async () => {
    if (!ok) return;
    setBusy(true);
    try {
      await panels.setPin(panel.id, pin);
      toast({ tone: 'ok', text: t('panel.pin_set', { name: panel.name }) });
      onClose(true);
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      size="sm"
      title={t('panel.pin_title', { name: panel.name })}
      description={t('panel.pin_intro')}
      onClose={() => onClose(false)}
      onSubmit={() => void save()}
      footer={
        <>
          <Button onClick={() => onClose(false)}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" disabled={!ok} busy={busy}>
            {t('common.save')}
          </Button>
        </>
      }
    >
      <TextField
        label={t('panel.pin')}
        value={pin}
        onValue={(v) => setPin(v.replace(/[^0-9]/g, '').slice(0, 8))}
        inputMode="numeric"
        autoComplete="off"
        autoFocus
        hint={t('panel.pin_hint')}
      />
    </Dialog>
  );
}

/** One panel the hub knows: its name, what it starts on, its clock, its PIN; removed with its screen. */
function PanelRow({ p, reload }: { p: Panel; reload: () => void }) {
  const starts = useStarts();
  const [open, setOpen] = useState(false);
  const [name, setName] = useState(p.name);
  const [pinning, setPinning] = useState(false);
  const patch = async (c: Parameters<typeof panels.patch>[1]) => {
    try {
      await panels.patch(p.id, c);
      reload();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  const sub = [starts.find((s) => s.value === startOf(p))?.label ?? t('panel.home'), p.pin ? t('panel.has_pin') : t('panel.no_pin')].join(' · ');
  return (
    <div class="stack-sm">
      <Row icon="monitor" title={p.name} sub={sub} onClick={() => setOpen(!open)} />
      {open && (
        <div class="stack-sm panel-known">
          <TextField label={t('panel.name')} value={name} onValue={setName} maxLength={40} onBlur={() => name.trim() && name !== p.name && void patch({ name: name.trim() })} />
          <SelectField label={t('panel.starts_on')} value={startOf(p)} onValue={(v) => void patch(fromStart(v))} options={starts} />
          <SelectField label={t('panel.person')} hint={t('panel.person_hint')} value={p.person ?? ''} onValue={(v) => void patch({ person: v || null })} options={[{ value: '', label: t('panel.person_none') }, ...(people.value ?? []).map((x) => ({ value: x.id, label: x.name }))]} />
          {p.start === 'calendar' && (
            <>
              <SelectField label={t('panel.calendar_view')} value={p.calendar?.view ?? 'board'} onValue={(v) => void patch({ calendar: { ...p.calendar, view: v as 'board' | 'kids' } })} options={[{ value: 'board', label: t('panel.calendar_board') }, { value: 'kids', label: t('kids.view') }]} />
              <SelectField label={t('panel.board_days')} value={String(p.calendar?.days ?? 7)} onValue={(v) => void patch({ calendar: { ...p.calendar, days: Number(v) } })} options={[1, 2, 3, 4, 5, 6, 7].map((n) => ({ value: String(n), label: t('panel.board_n_days', { count: n }) }))} />
              <SwitchRow label={t('panel.board_chores')} checked={p.calendar?.chores ?? true} onChange={(v) => void patch({ calendar: { ...p.calendar, chores: v } })} />
              <SwitchRow label={t('panel.board_reminders')} checked={p.calendar?.reminders ?? false} onChange={(v) => void patch({ calendar: { ...p.calendar, reminders: v } })} />
              <p class="muted small">{t('panel.board_person')}</p>
            </>
          )}
          <SwitchRow label={t('panel.clock')} hint={t('panel.clock_hint')} checked={p.clock} onChange={(v) => void patch({ clock: v })} />
          {p.clock && <SwitchRow label={t('panel.photos')} hint={t('panel.photos_hint')} checked={p.photos} onChange={(v) => void patch({ photos: v })} />}
          <div class="cluster">
            <Button size="sm" icon="key" onClick={() => setPinning(true)}>
              {p.pin ? t('panel.pin_change') : t('panel.pin_add')}
            </Button>
            {p.pin && (
              <Button
                size="sm"
                variant="quiet"
                onClick={async () => {
                  try {
                    await panels.dropPin(p.id);
                    reload();
                  } catch (e) {
                    toast({ tone: 'warn', text: errorText(e) });
                  }
                }}
              >
                {t('panel.pin_remove')}
              </Button>
            )}
            <Button
              size="sm"
              variant="quiet"
              icon="trash"
              onClick={async () => {
                if (!(await confirm({ title: t('panel.remove_title', { name: p.name }), text: t('panel.remove_text'), yes: t('common.remove'), danger: true }))) return;
                try {
                  await panels.remove(p.id);
                  reload();
                } catch (e) {
                  toast({ tone: 'warn', text: errorText(e) });
                }
              }}
            >
              {t('common.remove')}
            </Button>
          </div>
        </div>
      )}
      {pinning && (
        <PinDialog
          panel={p}
          onClose={(changed) => {
            setPinning(false);
            if (changed) reload();
          }}
        />
      )}
    </div>
  );
}

/** The panels the hub knows, each to change or remove. */
export function KnownPanels({ list, reload }: { list: Panel[]; reload: () => void }) {
  // The people a panel may be signed in as.
  useEffect(() => void loadPeople(), []);
  if (!list.length) return null;
  return (
    <div class="stack-sm">
      <h4 class="control-title">{t('panel.known_title')}</h4>
      {list.map((p) => (
        <PanelRow p={p} reload={reload} key={`${p.id}:${p.name}:${p.start}:${p.page ?? ''}:${JSON.stringify(p.calendar ?? {})}:${p.clock}:${p.photos}:${p.pin}:${p.person ?? ''}`} />
      ))}
    </div>
  );
}

export { startOf, fromStart };
