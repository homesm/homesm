// The lists an event links, in its sheet, loaded with the first sheet
// that shows them: each list the person may see with what is left on it
// ("Shopping · 5 left"), opened in place, its items ticked there (Undo in
// the toast; a tick stays struck through until the list is closed), and
// "I'm going shopping" on a shopping list; "Link a list" and "New list",
// in the right kind ("Italy trip: packing" as a to-do list, "Go to the
// store: shopping"). A list is the home's, and everyone who sees the home
// reads its name: "New list" asks for the name, and offers the event's
// title in it only where the household reads that title (an event that is
// not private in a home calendar the household sees at `titles` or above).
// At most 3 links in all: the core
// counts those to lists the person may not see too, keeps them as they
// are, and refuses a fourth naming none; a list "New list" made for a link
// the core then refuses is removed again. A list opened in place takes new
// items ("Add an item"), and a link taken away has Undo. A list fewer people
// see than the event carries who sees it (`list_readers`): "Only you", "Amy
// and you", or for a guest, who learns no names, how many. "I'm going
// shopping" tells the family (`family`): everyone who lives in the home and
// sees the list hears it, each at most once an hour.
import { useEffect, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { ApiError, api } from '../api/client';
import { Icon } from '../kit/icons';
import { Button, IconButton, SelectField, TextField, cx } from '../kit/kit';
import { type Item, type List, lists, offerListUndo } from '../lists/api';
import { shop } from '../lists/shop/api';
import { errorText } from '../state/errors';
import { list as listText } from '../text/format';
import { toast } from '../state/toasts';
import { t } from '../text/t';
import type { Calendar, Event, TimeItem } from './api';
import { edit } from './edit';

/** Links one event has at most. */
export const MAX_LINKS = 3;

/** A list's kind as a picture. */
const KIND = { shopping: '🛒', todo: '📝', chores: '🧹' } as const;

/** Words of a title that make a trip ("… packing") or a shop ("… shopping"), in the app's languages. */
const TRIP = 
  /trip|travel|holiday|vacation|reise|urlaub|ferien|potovan|dopust|počitn|подорож|відпуст|поїзд|пътуван|почивка|ваканци|екскурзи|cesta|výlet|dovolen|prázdnin|rejse|ferie|ταξίδι|διακοπ|εκδρομ|viaje|vacacion|excursi|\breis|puhkus|matka|\bloma|voyage|vacances|putovan|letovan|odmor|izlet|utazás|nyaralás|kirándul|viaggi|vacanz|旅行|出張|休暇|여행|휴가|출장|kelion|atostog|ceļojum|atvaļinājum|vakantie|podróż|wakacj|urlop|wyjazd|wyciecz|viagem|férias|călători|vacanț|concedi|\bresa|semester|เที่ยว|เดินทาง|ทริป|พักร้อน|旅游|出差|度假/i;
const SHOP = 
  /shop|store|market|einkauf|laden|markt|nakup|trgovin|магазин|покуп|ринок|пазар|nákup|obchod|indkøb|innkjøp|butik|\bhandl|inköp|ψώνια|μαγαζ|σούπερ|compras|tienda|mercado|\bostu|\bpood|\bkaup(a|p)|courses|magasin|achats|kupovin|kupnj|prodavnic|dućan|bevásárl|\bspesa|negozio|買い?物|スーパー|장보기|쇼핑|마트|pirkin|parduotuv|iepirk|veikal|boodschap|winkel|zakup|sklep|cumpărătur|magazin|ซื้อของ|ช้อปปิ้ง|ตลาด|购物|买菜|超市/i;

/** Whether the household as a whole reads the event's title, so that a new list may be named after it. */
export function titleIsOpen(ev: Pick<Event, 'private'>, item: Pick<TimeItem, 'detail'>, c?: Pick<Calendar, 'owner' | 'levels'>): boolean {
  return !ev.private && item.detail === 'full' && c?.owner === 'home' && (!c.levels || c.levels.others === 'full' || c.levels.others === 'titles');
}

/** A new list's name and kind, from the event's title. */
export function newListOf(title: string): { name: string; kind: 'shopping' | 'todo' } {
  if (SHOP.test(title)) return { name: t('cal.list_new_shopping', { title }), kind: 'shopping' };
  return { name: TRIP.test(title) ? t('cal.list_new_packing', { title }) : t('cal.list_new_todo', { title }), kind: 'todo' };
}

/** Who sees a list besides the person: "Only you", "Amy and you", "You and 2 others". */
export function readersText(r: { names: string[]; others: number }): string {
  if (!r.names.length) return r.others ? t('cal.list_you_others', { count: r.others }) : t('cal.list_only_you');
  const names = r.others ? [...r.names, t('cal.list_n_more', { count: r.others })] : r.names;
  return listText([...names, t('cal.list_you')]);
}

/** One linked list: its name and what is left, and who sees it when fewer than the event; opened, its items to tick and a field to add one. */
function Linked({ list, may, readers, onUnlink }: { list: List; may: boolean; readers?: { names: string[]; others: number }; onUnlink: () => void }) {
  const [open, setOpen] = useState(false);
  const [items, setItems] = useState<Item[] | null>(null);
  const [ticked, setTicked] = useState<string[]>([]);
  const [adding, setAdding] = useState('');
  const add = () => {
    const text = adding.trim();
    if (!text) return;
    setAdding('');
    lists.addItem(list.id, { text }).then(
      (it) => setItems((x) => (x?.some((y) => y.id === it.id) ? x : [...(x ?? []), it])),
      (e) => {
        setAdding(text);
        toast({ tone: 'warn', text: errorText(e) });
      },
    );
  };
  useEffect(() => {
    if (!open) {
      // What was ticked here is done: closed, the list counts without it.
      setItems((x) => x && x.filter((i) => !ticked.includes(i.id)));
      return setTicked([]);
    }
    lists.get(list.id).then((l) => setItems((l.items ?? []).filter((x) => !x.done)), () => setItems([]));
  }, [open, list.id]);
  const tick = (it: Item) => {
    const on = !ticked.includes(it.id);
    setTicked(on ? [...ticked, it.id] : ticked.filter((x) => x !== it.id));
    lists.change(list.id, it.id, { done: on }).then(
      (r) => on && offerListUndo(list.id, t('list.ticked', { text: it.text }), r.undo, () => setTicked((x) => x.filter((y) => y !== it.id))),
      (e) => {
        setTicked((x) => x.filter((y) => y !== it.id));
        toast({ tone: 'warn', text: errorText(e) });
      },
    );
  };
  const left = items ? items.length - ticked.length : list.open;
  return (
    <li class="cal-link">
      <div class="cal-link-head">
        <button type="button" class="cal-link-name" aria-expanded={open} onClick={() => setOpen(!open)}>
          <span aria-hidden="true">{KIND[list.kind]}</span>
          <b>{list.name}</b>
          <span class="muted">· {t('cal.list_left', { count: left })}</span>
          {readers && (
            <span class="cal-link-who" title={t('cal.list_fewer')}>
              <Icon name="lock" size={12} />
              {readersText(readers)}
            </span>
          )}
          <Icon name={open ? 'up' : 'down'} size={16} />
        </button>
        {may && <IconButton icon="x" size="sm" label={t('cal.list_unlink', { name: list.name })} onClick={onUnlink} />}
      </div>
      {open && (
        <div class="cal-link-body stack-sm">
          {items === null ? (
            <span aria-busy="true" />
          ) : (
            <ul class="cal-link-items">
              {items.map((it) => (
                <li key={it.id}>
                  <label class={cx('cal-link-item', ticked.includes(it.id) && 'is-done')}>
                    <input type="checkbox" checked={ticked.includes(it.id)} onChange={() => tick(it)} />
                    <span>{it.text}</span>
                  </label>
                </li>
              ))}
              {!items.length && <li class="muted small">{list.kind === 'shopping' ? t('list.empty.shopping') : t('cal.list_empty')}</li>}
            </ul>
          )}
          <form
            class="cal-link-add"
            onSubmit={(e) => {
              e.preventDefault();
              add();
            }}
          >
            <input class="input" aria-label={t('list.add_item')} placeholder={t('list.add_item')} value={adding} maxLength={200} onInput={(e) => setAdding((e.target as HTMLInputElement).value)} />
            <IconButton icon="plus" size="sm" label={t('list.add_item')} disabled={!adding.trim()} onClick={add} />
          </form>
          <div class="cluster">
            {list.kind === 'shopping' && (
              <Button size="sm" icon="cart" onClick={() => shop.go(list.id, [], undefined, true).then(() => toast({ tone: 'ok', text: t('cal.list_shopping_family', { name: list.name }) }), (e) => toast({ tone: 'warn', text: errorText(e) }))}>
                {t('cal.list_go_shopping')}
              </Button>
            )}
            <Link class="small" href={`/lists/${encodeURIComponent(list.id)}`}>
              {t('cal.list_open')}
            </Link>
          </div>
        </div>
      )}
    </li>
  );
}

/** The lists an event links, for its sheet; `may`: the person may change the event, so links and makes lists. */
export function Links({ ev, item, c, may, onEv }: { ev: Event; item: TimeItem; c?: Calendar; may: boolean; onEv: (e: Event) => void }) {
  const [all, setAll] = useState<List[] | null>(null);
  const [pick, setPick] = useState('');
  const [busy, setBusy] = useState(false);
  /** The new list's name while it is asked for. */
  const [naming, setNaming] = useState<string | null>(null);
  useEffect(() => void lists.all().then(setAll, () => setAll([])), []);
  const linked = ev.lists ?? [];
  if (!may && !linked.length) return null;
  /** Saves the event's links; whether the core took them. */
  const save = async (next: string[]): Promise<boolean> => {
    setBusy(true);
    try {
      const r = await edit.changeEvent(item.calendar, item.event, { lists: next });
      onEv('title' in r ? (r as Event) : await edit.event(item.calendar, item.event));
      // What is left on each, as it is now.
      void lists.all().then(setAll, () => undefined);
      return true;
    } catch (e) {
      // The 3 count links the person does not see: say so plainly.
      toast({ tone: 'warn', text: e instanceof ApiError && e.code === 'invalid' && e.field === '/lists' ? t('cal.lists_full') : errorText(e) });
      return false;
    } finally {
      setBusy(false);
    }
  };
  const make = async () => {
    const name = naming?.trim();
    if (!name) return;
    setBusy(true);
    try {
      const l = await lists.add({ name, kind: newListOf(ev.title).kind });
      setNaming(null);
      setAll([...(all ?? []), l]);
      // Refused (the event has its 3 links, some the person does not see): the new list goes again, not left empty.
      if (!(await save([...linked, l.id]))) {
        setAll((x) => (x ?? []).filter((y) => y.id !== l.id));
        void api.removeDevice(l.id).catch(() => {});
      }
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  const unlink = (l: List) => {
    const was = linked;
    void save(was.filter((x) => x !== l.id)).then(
      (ok) => ok && toast({ tone: 'ok', text: t('cal.list_unlinked', { name: l.name }), actions: [{ label: t('common.undo'), run: () => void save(was) }], ttl: 8000 }),
    );
  };
  const full = linked.length >= MAX_LINKS;
  const free = (all ?? []).filter((l) => !linked.includes(l.id));
  return (
    <div class="stack-sm cal-links">
      <span class="field-label">{t('cal.lists')}</span>
      {linked.length > 0 ? (
        <ul class="cal-link-list">
          {linked.map((id) => {
            const l = all?.find((x) => x.id === id);
            return l ? <Linked key={id} list={l} may={may} readers={ev.list_readers?.[id]} onUnlink={() => unlink(l)} /> : null;
          })}
        </ul>
      ) : (
        <p class="small muted">{t('cal.lists_none')}</p>
      )}
      {may && (
        <div class="cluster">
          {free.length > 0 && !full && (
            <>
              <SelectField label={t('cal.list_link')} hideLabel value={pick} onValue={setPick} options={[{ value: '', label: t('cal.list_link') }, ...free.map((l) => ({ value: l.id, label: `${KIND[l.kind]} ${l.name}` }))]} />
              <Button size="sm" icon="link" disabled={!pick || busy} onClick={() => void save([...linked, pick]).then(() => setPick(''))}>
                {t('cal.list_link_it')}
              </Button>
            </>
          )}
          <Button size="sm" icon="plus" disabled={full || busy || naming !== null} onClick={() => setNaming(titleIsOpen(ev, item, c) ? newListOf(ev.title).name : '')}>
            {t('cal.list_new')}
          </Button>
          {full && <span class="small muted">{t('cal.lists_full')}</span>}
        </div>
      )}
      {may && naming !== null && (
        <div class="stack-sm">
          <TextField label={t('cal.list_new_name')} value={naming} onValue={setNaming} maxLength={60} hint={t('cal.list_new_hint')} autoFocus />
          <div class="cluster">
            <Button size="sm" variant="primary" disabled={!naming.trim() || busy} onClick={() => void make()}>
              {t('cal.list_make')}
            </Button>
            <Button size="sm" onClick={() => setNaming(null)}>
              {t('common.cancel')}
            </Button>
          </div>
        </div>
      )}
    </div>
  );
}
