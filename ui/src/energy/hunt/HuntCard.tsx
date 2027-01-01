// The power hunt, the parents' side (docs/development/ui.md, "Energy"; api.md, "The power hunt"): a card of the Energy
// page for an administrator or one of the home's parents. Start a mission, with a "Keep this on" switch for each device
// it would offer (a medical device, an aquarium); while it runs, the team's number now against the start, how many
// were found, who takes part, the keep-on list, and ending it early; at its end the result and the same stars for each
// child who took part, on a list of chores with rewards. The core adds everything up. The Overview's card `hunt`
// (energy/slots.tsx), a chunk of its own with its texts, loaded when the Overview first draws it; it reads the mission
// itself, needs nothing of the period, and reads it again when the Overview reads its figures after the minute its
// answer is kept for.
import { useEffect, useState } from 'preact/hooks';
import { request } from '../../api/client';
import type { components } from '../../api/schema';
import { deviceById } from '../../home/model';
import { Dialog, confirm } from '../../kit/dialog';
import { Button, Card, SelectField, Spinner, SwitchRow, TextField } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { panel } from '../../state/panel';
import { loadPeople, people, session } from '../../state/system';
import { toast } from '../../state/toasts';
import { date, list, money, quantity } from '../../text/format';
import { t } from '../../text/t';
import type { EnergyContext } from '../slots';

type S = components['schemas'];
type Mission = S['EnergyHunt'];
type Offer = S['EnergyHuntOffer'];
type HuntCardT = S['EnergyHuntCard'];

const watts = (w: number) => quantity(w, 'watt', 0);
const said = (f: { measured_watts: number; estimated_watts: number }) =>
  t(f.estimated_watts <= 0 ? 'hunt.measured' : f.measured_watts <= 0 ? 'hunt.guessed' : 'hunt.partly');
const deviceName = (id: string) => deviceById.value.get(id)?.name ?? id;

/** A device of the start with its "Keep this on" switch. */
function KeepRow({ c, kept, onChange }: { c: HuntCardT; kept: boolean; onChange: (v: boolean) => void }) {
  return <SwitchRow label={t('hunt.keep', { name: deviceName(c.device) })} hint={t('hunt.standby', { watts: watts(c.standby_watts) })} checked={kept} onChange={onChange} />;
}

/** The start sheet: the team's number now and a "Keep this on" switch for each device a start would offer; an offer that
 *  cannot be read is said, with Try again. */
export function StartSheet({ onClose, onStarted }: { onClose: () => void; onStarted: (m: Mission) => void }) {
  const [offer, setOffer] = useState<Offer | null | 'failed'>(null);
  const [keep, setKeep] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const read = () => request<Offer>('GET', '/energy/hunt/offer').then(setOffer, () => setOffer('failed'));
  useEffect(() => void read(), []);
  const known = offer && offer !== 'failed' && offer.baseline ? offer : null;
  const start = async () => {
    if (!known || busy) return;
    setBusy(true);
    try {
      onStarted(await request<Mission>('POST', '/energy/hunt', { keep_on: keep }));
      toast({ tone: 'ok', text: t('hunt.started') });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      title={t('hunt.start_title')}
      onClose={onClose}
      footer={
        <Button variant="primary" busy={busy} aria-disabled={!known} onClick={() => void start()}>
          {t('hunt.start')}
        </Button>
      }
    >
      {offer === null ? (
        <Spinner />
      ) : offer === 'failed' ? (
        <p class="cluster">
          {t('hunt.offer_failed')}
          <Button
            onClick={() => {
              setOffer(null);
              void read();
            }}
          >
            {t('common.try_again')}
          </Button>
        </p>
      ) : !known ? (
        <p>{t('hunt.unknown')}</p>
      ) : (
        <div class="stack-sm">
          <p>{t('hunt.start_text', { watts: watts(known.baseline!.watts), said: said(known.baseline!) })}</p>
          <p class="small muted">{t('hunt.keep_text')}</p>
          <div class="list">
            {known.cards.map((c) => (
              <KeepRow key={c.device} c={c} kept={keep.includes(c.device)} onChange={(v) => setKeep(v ? [...keep, c.device] : keep.filter((d) => d !== c.device))} />
            ))}
          </div>
        </div>
      )}
    </Dialog>
  );
}

/** The result in words, money beside the energy; kind when it is about the same. */
function resultText(m: Mission): string | null {
  const r = m.result;
  if (!r || !m.baseline) return null;
  if (Math.round(r.saved_watts) <= 0) return t('hunt.same', { watts: watts(r.watts) });
  const worth = r.saved_year_cost !== undefined && r.currency ? money(r.saved_year_cost, r.currency, 0) : quantity(r.saved_year_wh, 'watt_hour', 0);
  return t('hunt.saved', { from: watts(m.baseline.watts), to: watts(r.watts), saved: watts(r.saved_watts), worth });
}

/** Give stars: the list, of those with rewards the reader may configure, and how many each child gets. */
function GiveStars({ m, onDone }: { m: Mission; onDone: (m: Mission) => void }) {
  const lists = m.star_lists ?? [];
  const [listId, setList] = useState(lists[0]?.list ?? '');
  const [n, setN] = useState(String(m.suggested_stars ?? 1));
  const [busy, setBusy] = useState(false);
  const count = Number(n);
  const fine = Number.isInteger(count) && count >= 1 && count <= 10;
  const give = async () => {
    if (!fine || busy) return;
    setBusy(true);
    try {
      onDone(await request<Mission>('POST', '/energy/hunt/stars', { list: listId, stars: count }));
      toast({ tone: 'ok', text: t('hunt.stars_given', { count }) });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <div class="stack-sm">
      <p class="small muted">{t('hunt.stars_text')}</p>
      <div class="form-row">
        <SelectField label={t('hunt.stars_list')} value={listId} onValue={setList} options={lists.map((l) => ({ value: l.list, label: l.name }))} />
        <TextField label={t('hunt.stars_count')} type="number" min={1} max={10} value={n} onValue={setN} error={fine ? null : t('hunt.stars_range')} />
      </div>
      <Button variant="primary" busy={busy} aria-disabled={!fine} onClick={() => void give()}>
        <span aria-hidden="true">⭐</span> {t('hunt.give')}
      </Button>
    </div>
  );
}

/** How long an answer is kept for the card drawn again: a minute, as the Kids view reads the mission while it shows it. */
const KEEP_MS = 60_000;
/** The last answer, for one person, and when it was read. */
let kept: { who: string; made: number; mission: Mission } | null = null;
const who = () => session.peek()?.person.id ?? '';
const fresh = () => (kept && kept.who === who() && Date.now() - kept.made < KEEP_MS ? kept.mission : null);
/** Forgets the kept answer. */
export function forgetHunt() {
  kept = null;
}

/** The parents' card on the Energy page; nothing for anyone else, nor on a wall panel, whoever it is signed in as. */
export function HuntCard({ ctx }: { ctx?: EnergyContext }) {
  const [m, setM] = useState<Mission | null>(fresh);
  const [sheet, setSheet] = useState(false);
  const [busy, setBusy] = useState(false);
  const onWall = !!panel.value;
  const keep = (x: Mission) => {
    kept = { who: who(), made: Date.now(), mission: x };
    setM(x);
  };
  // Read when first shown, and again when the Overview reads its figures after the answer kept is too old; an answer
  // kept meanwhile (another card's) is shown.
  useEffect(() => {
    if (onWall) return;
    const k = fresh();
    if (k) setM(k);
    else request<Mission>('GET', '/energy/hunt').then(keep, () => undefined);
    // Who is hunting, by name: the people are read with the card, as usePeople() reads them.
    void loadPeople();
  }, [onWall, ctx?.use]);
  if (onWall || !m?.may_lead) return null;
  const run = async (f: () => Promise<Mission>) => {
    if (busy) return;
    setBusy(true);
    try {
      keep(await f());
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  const keepOn = (device: string, v: boolean) => {
    const now = m.keep_on ?? [];
    void run(() => request<Mission>('PUT', '/energy/hunt/keep-on', { keep_on: v ? [...now, device] : now.filter((d) => d !== device) }));
  };
  const end = async () => {
    if (await confirm({ title: t('hunt.end_title'), text: t('hunt.end_text'), yes: t('hunt.end') })) void run(() => request<Mission>('POST', '/energy/hunt/end'));
  };
  const names = (m.joined ?? []).map((id) => people.value?.find((p) => p.id === id)?.name ?? id);
  const running = m.state === 'running';
  const result = running ? null : m.ended_early ? t('hunt.early') : resultText(m);
  const startButton = (
    <Button variant="primary" onClick={() => setSheet(true)}>
      <span aria-hidden="true">⚡</span> {t(m.state === 'none' ? 'hunt.start' : 'hunt.start_again')}
    </Button>
  );
  return (
    <Card
      title={
        <>
          <span aria-hidden="true">⚡</span> {t('hunt.title')}
        </>
      }
    >
      <div class="stack-sm">
        {m.state === 'none' && <p class="small muted">{t('hunt.intro')}</p>}
        {running && m.baseline && (
          <>
            <p>{t('hunt.until', { date: date(Date.parse(m.ends ?? '') - 1) })}</p>
            <p class="num">{t('hunt.progress', { now: watts(m.now_watts ?? 0), from: watts(m.baseline.watts), said: said(m.baseline) })}</p>
            {!!m.found && <p>{t('hunt.found', { count: m.found })}</p>}
          </>
        )}
        {result && <p>{result}</p>}
        {m.state !== 'none' && <p class="small muted">{names.length ? t('hunt.who_joined', { who: list(names) }) : t('hunt.nobody')}</p>}
        {running && (
          <div class="list">
            {[...(m.cards ?? []), ...(m.kept ?? [])].map((c) => (
              <KeepRow key={c.device} c={c} kept={(m.keep_on ?? []).includes(c.device)} onChange={(v) => keepOn(c.device, v)} />
            ))}
          </div>
        )}
        {running && (
          <Button variant="ghost" busy={busy} onClick={() => void end()}>
            {t('hunt.end')}
          </Button>
        )}
        {m.stars && <p>{t('hunt.stars_given', { count: m.stars.stars })}</p>}
        {m.state === 'ended' && !m.stars && names.length > 0 && (m.star_lists?.length ? <GiveStars m={m} onDone={keep} /> : <p class="small muted">{t('hunt.no_lists')}</p>)}
        {!running && startButton}
      </div>
      {sheet && (
        <StartSheet
          onClose={() => setSheet(false)}
          onStarted={(x) => {
            keep(x);
            setSheet(false);
          }}
        />
      )}
    </Card>
  );
}
