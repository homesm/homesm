// Settings: the home (name, time zone, place, temperature unit), people
// (their pages and when the home counts as empty, people/PeopleSettings.tsx),
// chat (settings/Chat.tsx, loaded when opened: turning it on for an
// administrator, and each person's own settings, saving and erasing), quiet hours (settings/QuietHours.tsx), Adaptive Lighting
// (settings/AdaptiveLighting.tsx), energy (settings/EnergySetup.tsx, for
// whoever may configure the home: its meters' roles and its prices), tokens
// for tools, signed-in devices (with the phones paired with the HomeSM
// app), the phones themselves (settings/Phones.tsx: phones with the HomeSM
// app paired to this home, and adding one at home), the marketplace (settings/Marketplace.tsx,
// for administrators), one's own second step for signing in, one's own
// language and region (settings/Region.tsx, kept per person), this
// browser's choices (notifications, a wall panel), one's menu
// and technical details (settings/Menu.tsx, kept per person), Remote
// Link (settings/RemoteLink.tsx), updates
// (HomeSM's own, settings/AppUpdate.tsx, for an administrator of the
// installation, above the firmware of devices, which shows while a module
// updates firmware or a device is too old for its module), safe mode and
// what this installation is. On a phone the
// sections are a list that opens each one. The rights editor and the second
// step are loaded when shown.
import type { JSX } from 'preact';
import { useEffect, useRef, useState } from 'preact/hooks';
import { Link, useLocation } from 'wouter-preact';
import { api, away, here } from '../api/client';
import { moving as files } from '../api/moving';
import type { Backup, InstallationHome, Right, Token } from '../api/types';
import { lazyPart } from '../kit/lazy';
import { RIGHTS } from './access';
import { copyAndSay } from '../kit/copy';
import { confirm, Dialog } from '../kit/dialog';
import { Icon, type IconName } from '../kit/icons';
import { Button, Card, Empty, IconButton, PageHead, Row, SelectField, Spinner, SwitchRow, TextField, cx } from '../kit/kit';
import { signOut, waitForRestart } from '../app';
import { devices, modules, operations, upsertOperation, useTopics } from '../state/live';
import { errorText } from '../state/errors';
import { building, demo, isAdmin, may, runs, session, setSystem, system } from '../state/system';
import { toast } from '../state/toasts';
import { bytes, date, dateTime, relative, when } from '../text/format';
import { zoneText } from '../text/zone-names';
import { t } from '../text/t';
import { BrowserNoticeSwitch } from './Notifications';
import { AiConnectionsSection } from './settings/AiConnections';
import { ChangesSection } from './settings/Changes';
import { ConnectionSection, ConnectionTools } from './Connections';
import { HomeTimeFields, useHomeTime } from './settings/HomeTime';
import { PlaceFields, usePlace, ZoneField } from './settings/Where';
import { RadarSetting, type RadarChoice } from '../radar/RadarSetting';
import { read as readRadar } from '../radar/api';
import '../styles/pages.css';
import { setPanel } from '../state/panel';
import { moreOptions, settingsHides } from '../state/menu';
import { PanelPhotos } from './settings/PanelPhotos';
import { KnownAs, KnownPanels, usePanels } from './settings/WallPanels';
import { panels as panelApi } from '../api/panels';
import { ensureScreen, pages as screenPages } from '../home/screen';

type Section = 'home' | 'people' | 'calendar' | 'chat' | 'quiet' | 'adaptive' | 'energy' | 'tokens' | 'devices' | 'signin' | 'browser' | 'region' | 'look' | 'menu' | 'phones' | 'homes' | 'connection' | 'remote_link' | 'networks' | 'marketplace' | 'backup' | 'updates' | 'safe' | 'about' | 'assistants' | 'changes' | 'technical' | 'building';
/** `inst`: the installation's, which in a building needs that installation right (runs()). */
const SECTIONS: { id: Section; icon: IconName; admin?: boolean; configure?: boolean; own?: boolean; firmware?: boolean; inst?: Right }[] = [
  { id: 'home', icon: 'home', admin: true, inst: 'administer' },
  { id: 'people', icon: 'users', admin: true },
  // For everyone: how things are shown to them.
  { id: 'region', icon: 'globe' },
  { id: 'look', icon: 'palette' },
  // For everyone: an administrator turns chat on there, and each person has their own settings, saving and erasing.
  { id: 'chat', icon: 'chat' },
  { id: 'calendar', icon: 'calendar' },
  { id: 'quiet', icon: 'moon', admin: true },
  { id: 'adaptive', icon: 'sun', configure: true },
  { id: 'energy', icon: 'meter', configure: true },
  { id: 'browser', icon: 'page' },
  { id: 'menu', icon: 'list' },
  { id: 'devices', icon: 'monitor' },
  { id: 'phones', icon: 'phone' },
  { id: 'signin', icon: 'lock' },
  { id: 'tokens', icon: 'key' },
  { id: 'assistants', icon: 'sparkles' },
  { id: 'homes', icon: 'link', own: true },
  { id: 'connection', icon: 'ethernet', configure: true, inst: 'configure' },
  { id: 'remote_link', icon: 'cloud', admin: true, own: true, inst: 'administer' },
  { id: 'networks', icon: 'layers', configure: true },
  { id: 'marketplace', icon: 'cart', admin: true, inst: 'administer' },
  { id: 'backup', icon: 'copy', admin: true, inst: 'administer' },
  { id: 'updates', icon: 'arrowup', configure: true, firmware: true, inst: 'configure' },
  { id: 'safe', icon: 'shield', admin: true, inst: 'administer' },
  { id: 'about', icon: 'info' },
  { id: 'changes', icon: 'history' },
  { id: 'technical', icon: 'chip', configure: true, inst: 'configure' },
  { id: 'building', icon: 'grid' },
];

/** In a demo, what a page it has nothing to show on is for (demo/InYourHome.tsx). The Marketplace's page says it itself, where the demo brought no list. */
const InYourHome = lazyPart(() => import('../demo/InYourHome').then((m) => m.InYourHome));

/** Settings › Menu: one's own menu, and the home's menu presets for administrators. */
const MenuSection = lazyPart(() => import('./settings/Menu').then((m) => m.MenuSection));
/** The section a person sets their menu in, always listed: a preset never hides it. */
const MENU_SECTION: Section = 'menu';

/** Settings › Marketplace: what the catalogue (plain, fetched over HTTPS) lists, and what is installed from it. */
const MarketplaceSection = lazyPart(() => import('./settings/Marketplace').then((m) => m.MarketplaceSection));

/** Settings › Chat: turning it on and off, keeping and erasing; a person's own settings, saving and erasing theirs (settings/Chat.tsx, loaded with its texts when opened; chat's api comes from chat's part). */
const ChatSection = lazyPart(() => import('./settings/Chat').then((m) => m.ChatSection));
/** Settings › Language and region: how HomeSM shows things to the person, on every device of theirs. */
const RegionSection = lazyPart(() => import('./settings/Region').then((m) => m.RegionSection));
/** Settings › Look: one's own theme, accent colour and light or dark (home/Look.tsx). */
const LookSection = lazyPart(() => import('../home/Look').then((m) => m.LookSection));
/** Settings › Calendar: the person's calendar settings, the holiday areas shown, each calendar's own (calendar/Settings.tsx). */
const CalendarSection = lazyPart(() => import('../calendar/Settings').then((m) => m.CalendarSection));

/** Settings › Connection's last cards: a web server that passes visitors on to HomeSM, and the machine's own page. */
const BesideSection = lazyPart(() => import('./settings/Beside').then((m) => m.BesideSection));

/** Settings › Quiet hours: when the home's rules do things more quietly. */
const QuietHoursSection = lazyPart(() => import('./settings/QuietHours').then((m) => m.QuietHoursSection));

/** Settings › Adaptive lighting: which lights follow the sun's colour through the day. */
const AdaptiveLightingSection = lazyPart(() => import('./settings/AdaptiveLighting').then((m) => m.AdaptiveLightingSection));

/** Settings › Energy: the role questions, the meters and their roles, the prices of each medium and the home's currency. */
const EnergySetupSection = lazyPart(() => import('./settings/EnergySetup').then((m) => m.EnergySetupSection));

/** Settings › Homes: the homes on this hub, one's own Multihome, codes that add this home to someone's, the links other homes hold. */
const MultihomeSection = lazyPart(() => import('./settings/Multihome').then((m) => m.MultihomeSection));

/** Settings › Remote Link: the home's Remote Link connection, for an administrator of the installation. */
const RemoteLinkSection = lazyPart(() => import('./settings/RemoteLink').then((m) => m.RemoteLinkSection));

/** Settings › Updates: firmware updates of devices; only while a module updates firmware or a device is too old. */
const UpdatesSection = lazyPart(() => import('./firmware').then((m) => m.UpdatesSection));
/** Settings › Updates: HomeSM's own update, above the devices' firmware, for an administrator of the installation. */
const AppUpdateSection = lazyPart(() => import('./settings/AppUpdate').then((m) => m.AppUpdateSection));

/** Whether devices' firmware is shown: a module updates firmware, or a device is too old for its module. */
const hasFirmware = () => modules.value === undefined || modules.value.some((m) => m.offers?.includes('firmware')) || (devices.value ?? []).some((d) => d.firmware_required);

function UpdatesView() {
  return (
    <>
      {demo.value ? <InYourHome page="updates" /> : runs('administer') && <AppUpdateSection />}
      {hasFirmware() && <UpdatesSection />}
    </>
  );
}

/** Settings › The building, in a building: who looks after it and what they see; its rules paused. */
const BuildingSection = lazyPart(() => import('./settings/Building').then((m) => m.BuildingSection));
/** Settings › Advanced › Use for a building, and back to a household. */
const UseSection = lazyPart(() => import('./settings/Building').then((m) => m.UseSection));

/** Moving a home: bringing one in, one home of a backup; loaded when opened. */
const BringInDialog = lazyPart(() => import('./settings/Moving').then((m) => m.BringInDialog));
const RestoreHomeDialog = lazyPart(() => import('./settings/Moving').then((m) => m.RestoreHomeDialog));
const RestoreFileDialog = lazyPart(() => import('./settings/Moving').then((m) => m.RestoreFileDialog));

/** Settings › Advanced: the modules, with memory, processor time, logs, and turning them on and off. */
const ModulesList = lazyPart(() => import('./Modules').then((m) => m.ModulesList));
/** Settings › Networks: the kinds of network, each opening its page. */
const NetworksSection = lazyPart(() => import('./Networks').then((m) => m.NetworksSection));

function TechnicalSection() {
  return (
    <>
      <Card title={t('modules.title')}>
        <ModulesList />
      </Card>
      {runs('administer') && !away && !here && <UseSection />}
    </>
  );
}

/** The first home, the one the first run makes: its time zone and location are the installation's. */
const FIRST_HOME = 'p_home';

/** No home: the first home's form has no time of a home's own. */
const NO_HOME: InstallationHome = { id: '', name: '', first: true, devices: 0 };

/** Settings › Home. In the first home the time zone and location are the
 * installation's; in another home they are that home's own choice (the same
 * as the first home, or its own), saved with its home, and the installation's
 * are never changed from there. */
function HomeSection() {
  const s = system.value!;
  const second = !!s.home && s.home !== FIRST_HOME;
  const [homes, setHomes] = useState<InstallationHome[] | null>(null);
  useEffect(() => {
    if (second) api.installation().then((i) => setHomes(i.homes), () => setHomes([]));
  }, [second]);
  if (second && !homes) {
    return (
      <Card title={t('settings.home')}>
        <Spinner />
      </Card>
    );
  }
  const mine = homes?.find((h) => h.id === s.home);
  return <HomeForm key={s.home ?? ''} second={second} mine={mine} first={homes?.find((h) => h.first)} />;
}

/** A price per kWh the simple form takes, as every price: −100,000 to 100,000, a negative fixed price too. */
export const priceFits = (n: number) => !Number.isNaN(n) && n >= -100_000 && n <= 100_000;

function HomeForm({ second, mine, first }: { second: boolean; mine?: InstallationHome; first?: InstallationHome }) {
  const s = system.value!;
  const [name, setName] = useState(s.name);
  const [zone, setZone] = useState(s.time_zone);
  const place = usePlace(s.location);
  // In another home than the first, its own choice; it can be made only by
  // someone who may set it (`location` is shown to them alone).
  const time = useHomeTime(mine ?? NO_HOME, first);
  const owns = second && !!mine && mine.location !== undefined;
  const [unit, setUnit] = useState<'celsius' | 'fahrenheit'>(s.units?.temperature ?? 'celsius');
  const [mapSource, setMapSource] = useState<'openfreemap' | 'openstreetmap'>(s.maps?.source ?? 'openfreemap');
  const [mapSearch, setMapSearch] = useState(s.maps?.search ?? true);
  const [radar, setRadar] = useState<RadarChoice>(s.maps?.radar ?? 'auto');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const locOk = second ? !owns || time.ok : place.ok;
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      let next = await api.patchSystem({
        name: name.trim(),
        units: { temperature: unit },
        // The installation's time zone and location: in the first home only.
        // The installation's time zone, location and maps: in the first home only.
        ...(second ? {} : { time_zone: zone, maps: { source: mapSource, search: mapSearch, radar }, ...(place.value ? { location: place.value } : {}) }),
      });
      if (owns && mine && time.changed) {
        await api.changeInstallationHome(mine.id, time.body);
        next = await api.system();
      }
      setSystem(next);
      void readRadar();
      toast({ tone: 'ok', text: t('common.saved') });
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title={t('settings.home')}>
      <form
        class="form"
        onSubmit={(e) => {
          e.preventDefault();
          if (locOk) void save();
        }}
      >
        <TextField label={t('setup.home_name')} value={name} onValue={setName} maxLength={60} required />
        {!second && <ZoneField value={zone} onValue={setZone} />}
        {second && !owns && <p class="muted small">{t(s.own_time_zone ? 'hometime.zone_here' : 'hometime.zone_shared', { zone: zoneText(s.time_zone) })}</p>}
        <SelectField
          label={t('settings.temperature')}
          value={unit}
          onValue={(v) => setUnit(v as 'celsius' | 'fahrenheit')}
          options={[
            { value: 'celsius', label: t('settings.celsius') },
            { value: 'fahrenheit', label: t('settings.fahrenheit') },
          ]}
          hint={t('settings.temperature_hint')}
        />
        {/* The prices are Settings › Energy's, listed for whoever may configure the home (in a building, the flat's). */}
        {may('configure') && (
          <p class="small muted">
            <Link href="/settings/energy">{t('settings.energy_prices')}</Link>
          </p>
        )}
        {!second && <PlaceFields place={place} zone={zone} />}
        {!second && (
          <fieldset class="stack-sm">
            <legend>{t('settings.map')}</legend>
            <SelectField
              label={t('settings.map_source')}
              value={mapSource}
              onValue={(v) => setMapSource(v === 'openstreetmap' ? 'openstreetmap' : 'openfreemap')}
              options={[
                { value: 'openfreemap', label: t('settings.map_openfreemap') },
                { value: 'openstreetmap', label: t('settings.map_openstreetmap') },
              ]}
              hint={t('settings.map_source_hint')}
            />
            <SwitchRow label={t('settings.map_search')} hint={t('settings.map_search_hint')} checked={mapSearch} onChange={setMapSearch} />
            <RadarSetting value={radar} onValue={setRadar} />
          </fieldset>
        )}
        {owns && <HomeTimeFields time={time} />}
        {error && (
          <p class="field-error" role="alert">
            {error}
          </p>
        )}
        <div class="form-actions">
          <Button type="submit" variant="primary" busy={busy} disabled={!name.trim() || !locOk}>
            {t('common.save')}
          </Button>
        </div>
      </form>
    </Card>
  );
}

/** Settings › Phones: phones with the HomeSM app paired to this home, and adding one at home. */
const PhonesSection = lazyPart(() => import('./settings/Phones').then((m) => m.PhonesSection));

const TwoStep = lazyPart(() => import('./settings/TwoStep').then((m) => m.TwoStepSection));

/** Settings › People: everyone, each opening their page, and when the home counts as empty. */
const PeopleSection = lazyPart(() => import('../people/PeopleSettings').then((m) => m.PeopleSettings));

function useTokens() {
  const [list, setList] = useState<Token[] | null>(null);
  const load = () => api.tokens().then(setList, () => setList([]));
  useEffect(() => void load(), []);
  return { list, load };
}

function TokenDialog({ onClose, onMade }: { onClose: () => void; onMade: () => void }) {
  const mine = session.value?.rights.home ?? 'see';
  const [name, setName] = useState('');
  const [right, setRight] = useState<Right>(mine === 'administer' ? 'control' : mine);
  const [readAll, setReadAll] = useState(false);
  const [expires, setExpires] = useState('');
  const [secret, setSecret] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const allowed = RIGHTS.slice(0, RIGHTS.indexOf(mine) + 1);
  const make = async () => {
    setBusy(true);
    setError(null);
    try {
      const tk = await api.addToken({ name: name.trim(), rights: { home: right }, read_all: readAll, ...(expires ? { expires: new Date(`${expires}T23:59:59`).toISOString() } : {}) });
      setSecret(tk.secret);
      onMade();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  if (secret)
    return (
      <Dialog open onClose={onClose} title={t('tokens.made')} footer={<Button variant="primary" onClick={onClose}>{t('common.done')}</Button>}>
        <p>{t('tokens.shown_once')}</p>
        <div class="secret">
          <code>{secret}</code>
          <Button size="sm" icon="copy" onClick={() => void copyAndSay(secret)}>
            {t('common.copy')}
          </Button>
        </div>
      </Dialog>
    );
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('tokens.add')}
      onSubmit={() => name.trim() && void make()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!name.trim()}>
            {t('tokens.make')}
          </Button>
        </>
      }
    >
      <TextField label={t('tokens.name')} hint={t('tokens.name_hint')} value={name} onValue={setName} maxLength={60} autoFocus required />
      <SelectField label={t('people.right_home')} value={right} onValue={(v) => setRight(v as Right)} options={allowed.map((r) => ({ value: r, label: t(`right.${r}`) }))} />
      {isAdmin.value && <SwitchRow label={t('tokens.read_all')} hint={t('tokens.read_all_hint')} checked={readAll} onChange={setReadAll} />}
      <TextField label={`${t('tokens.expires')} (${t('common.optional')})`} type="date" value={expires} onValue={setExpires} />
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}

function TokenRows({ list, reload, kind }: { list: Token[]; reload: () => void; kind: Token['kind'] }) {
  const end = async (tk: Token) => {
    const title = kind === 'tool' ? t('tokens.end_title', { name: tk.name }) : kind === 'phone' ? t('phones.remove_title', { name: tk.name }) : t('tokens.sign_out_title', { name: tk.name });
    if (!(await confirm({ title, ...(kind === 'phone' ? { text: t('phones.remove_text') } : {}), yes: kind === 'phone' ? t('phones.remove') : t('tokens.end'), danger: true }))) return;
    try {
      await api.endToken(tk.id);
      reload();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  const mine = list.filter((x) => x.kind === kind);
  if (!mine.length) return kind === 'phone' ? null : <p class="muted">{kind === 'tool' ? t('tokens.none') : t('tokens.no_devices')}</p>;
  return (
    <div class="list">
      {mine.map((tk) => (
        <Row
          key={tk.id}
          icon={kind === 'tool' ? 'key' : kind === 'phone' ? 'phone' : 'monitor'}
          title={tk.name}
          sub={[
            t('tokens.created', { when: date(tk.created) }),
            tk.last_used ? t('tokens.last_used', { when: relative(tk.last_used) }) : t('tokens.never_used'),
            // Only one that was used from outside says whether it was post-quantum.
            tk.post_quantum === true ? t('tokens.post_quantum') : tk.post_quantum === false ? t('tokens.not_post_quantum') : null,
            tk.expires ? t('tokens.expires_on', { when: date(tk.expires) }) : null,
            kind === 'tool' ? t(`right.${tk.rights.home}`) : null,
          ]
            .filter(Boolean)
            .join(' · ')}
          end={
            <Button size="sm" variant="quiet" onClick={() => end(tk)}>
              {kind === 'tool' ? t('tokens.end') : kind === 'phone' ? t('phones.remove') : t('tokens.sign_out')}
            </Button>
          }
        />
      ))}
    </div>
  );
}

function TokensSection() {
  const { list, load } = useTokens();
  const [adding, setAdding] = useState(false);
  return (
    <Card
      title={t('settings.tokens')}
      actions={
        <Button size="sm" variant="primary" icon="plus" onClick={() => setAdding(true)}>
          {t('tokens.add')}
        </Button>
      }
    >
      <p class="muted small">{t('tokens.intro')}</p>
      {list && <TokenRows list={list} reload={load} kind="tool" />}
      {adding && <TokenDialog onClose={() => setAdding(false)} onMade={load} />}
    </Card>
  );
}

function DevicesSection() {
  const { list, load } = useTokens();
  return (
    <Card title={t('settings.devices')}>
      <p class="muted small">{t('tokens.devices_intro')}</p>
      {list && <TokenRows list={list} reload={load} kind="signed_in_device" />}
      {list && <TokenRows list={list} reload={load} kind="phone" />}
      <SignOut />
    </Card>
  );
}

/**
 * Sign out, offered where it has an effect. Over the app's link the session
 * is the paired phone's (`linked`): signing out would change nothing, so one
 * line says that the phone is paired and is removed in Settings › Phones.
 * Nobody signed in to a demo.
 */
export function SignOut() {
  if (demo.value) return null;
  if (session.value?.linked) return <p class="muted small">{t('settings.paired_phone')}</p>;
  return (
    <div>
      <Button icon="logout" onClick={signOut}>
        {t('settings.sign_out')}
      </Button>
    </div>
  );
}

function BrowserSection() {
  return (
    <Card title={t('settings.browser')}>
      <BrowserNoticeSwitch />
      <PanelStart />
    </Card>
  );
}

/**
 * Makes this browser a wall panel showing one page: the home screen or a
 * page of one's own. An administrator with more options may make it a
 * panel the hub knows, with a name and a screen of its own, and change the
 * home's panels; any administrator chooses the photos they show.
 */
function PanelStart() {
  const [page, setPage] = useState('');
  const [known, setKnown] = useState('');
  const [name, setName] = useState('');
  const [busy, setBusy] = useState(false);
  useEffect(() => ensureScreen(), []);
  const pages = screenPages.value;
  const address = `${location.origin}/?panel${page ? `=${page}` : ''}`;
  const hub = isAdmin.value && moreOptions.value;
  const panels = usePanels(hub);
  const start = async () => {
    void document.documentElement.requestFullscreen?.().catch(() => undefined);
    let id = known && known !== 'new' ? known : undefined;
    if (hub && known === 'new') {
      setBusy(true);
      try {
        id = (await panelApi.add({ name: name.trim(), start: page ? 'page' : 'home', ...(page ? { page } : {}) })).id;
      } catch (e) {
        toast({ tone: 'warn', text: errorText(e) });
        return;
      } finally {
        setBusy(false);
      }
    }
    setPanel({ page, ...(id ? { id } : {}) });
  };
  return (
    <div class="stack-sm">
      <h3 class="control-title">{t('panel.title')}</h3>
      <p class="small muted">{t('panel.intro')}</p>
      {hub && panels.list && <KnownAs list={panels.list} value={known} onValue={setKnown} name={name} onName={setName} />}
      {/* A panel the hub knows starts where the hub says (changed among the panels below). */}
      {(!known || known === 'new') && (
        <SelectField
          label={t('panel.page')}
          value={page}
          onValue={setPage}
          options={[{ value: '', label: t('panel.home') }, ...pages.map((p) => ({ value: p.id, label: p.name }))]}
        />
      )}
      {!known && (
        <p class="small muted">
          {t('panel.address')} <code>{address}</code>
        </p>
      )}
      <div>
        <Button icon="monitor" busy={busy} disabled={known === 'new' && !name.trim()} onClick={() => void start()}>
          {t('panel.start')}
        </Button>
      </div>
      {isAdmin.value && <PanelPhotos />}
      {hub && panels.list && <KnownPanels list={panels.list} reload={() => void panels.load()} />}
    </div>
  );
}

function BackupSection() {
  const [list, setList] = useState<Backup[] | null>(null);
  const [making, setMaking] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  // Bringing a home in, one home from a file, or one home of a kept backup (its id).
  const [moving, setMoving] = useState<string | null>(null);
  // One home of a backup is restored only where there are several.
  const several = (session.value?.homes ?? 1) > 1;
  const file = useRef<HTMLInputElement>(null);
  const load = () => api.backups().then(setList, (e) => (setList([]), setError(errorText(e))));
  useEffect(() => void load(), []);
  // The backup is ready when its operation ends.
  const op = making ? operations.value.get(making) : undefined;
  useEffect(() => {
    if (op?.ended) {
      setMaking(null);
      if (op.state === 'failed') toast({ tone: 'warn', text: t('backup.failed'), detail: op.error });
      else toast({ tone: 'ok', text: t('backup.made') });
      void load();
    }
  }, [op?.ended]);
  const make = async () => {
    try {
      const o = await api.makeBackup();
      upsertOperation(o);
      setMaking(o.id);
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  const restore = async (b: Backup) => {
    if (!(await confirm({ title: t('backup.restore_title', { when: dateTime(b.created) }), text: t('backup.restore_text'), yes: t('backup.restore'), danger: true }))) return;
    try {
      await api.restoreBackup(b.id);
      void waitForRestart();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  const restoreFile = async (f: File) => {
    if (!(await confirm({ title: t('backup.restore_file_title', { name: f.name }), text: t('backup.restore_text'), yes: t('backup.restore'), danger: true }))) return;
    try {
      await files.restoreFile(f);
      void waitForRestart();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e, true) });
    }
  };
  const remove = async (b: Backup) => {
    if (!(await confirm({ title: t('backup.delete_title', { when: dateTime(b.created) }), yes: t('common.delete'), danger: true }))) return;
    try {
      await api.deleteBackup(b.id);
      void load();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  return (
    <Card
      title={t('settings.backup')}
      actions={
        <Button size="sm" variant="primary" icon="copy" busy={!!making} onClick={make}>
          {t('backup.make')}
        </Button>
      }
    >
      <p class="muted small">{t('backup.intro')}</p>
      <p class="muted small">{t('move.whole_hint')}</p>
      {making && <p class="small" role="status">{t('backup.making', { percent: Math.round(op?.progress ?? 0) })}</p>}
      {error && <p class="field-error">{error}</p>}
      {list && !list.length && <p class="muted">{t('backup.none')}</p>}
      <div class="list">
        {(list ?? []).map((b) => (
          <Row
            key={b.id}
            icon="copy"
            title={dateTime(b.created)}
            sub={[bytes(b.bytes), b.home, b.version && `homesm ${b.version}`].filter(Boolean).join(' · ')}
            end={
              <>
                <a class="btn btn-quiet btn-sm" href={api.backupUrl(b.id)} download>
                  {t('backup.download')}
                </a>
                <Button size="sm" variant="quiet" onClick={() => restore(b)}>
                  {t('backup.restore')}
                </Button>
                {several && (
                  <Button size="sm" variant="quiet" onClick={() => setMoving(b.id)}>
                    {t('move.one_home')}
                  </Button>
                )}
                <IconButton size="sm" icon="trash" label={t('common.delete')} onClick={() => remove(b)} />
              </>
            }
          />
        ))}
      </div>
      <div>
        <input ref={file} type="file" accept=".tar,application/x-tar" hidden onChange={(e) => {
          const f = (e.target as HTMLInputElement).files?.[0];
          (e.target as HTMLInputElement).value = '';
          if (f) void restoreFile(f);
        }} />
        <Button icon="refresh" onClick={() => file.current?.click()}>
          {t('backup.from_file')}
        </Button>
        {several && <Button onClick={() => setMoving('file')}>{t('move.one_home_file')}</Button>}
        <Button icon="plus" onClick={() => setMoving('bring')}>
          {t('move.bring_in')}
        </Button>
      </div>
      {moving === 'bring' && <BringInDialog onClose={() => setMoving(null)} />}
      {moving === 'file' && <RestoreFileDialog onClose={() => setMoving(null)} />}
      {moving && moving !== 'bring' && moving !== 'file' && <RestoreHomeDialog backup={moving} onClose={() => setMoving(null)} />}
    </Card>
  );
}

function SafeSection() {
  const on = !!system.value?.safe_mode;
  const [busy, setBusy] = useState(false);
  const go = async () => {
    if (!on && !(await confirm({ title: t('settings.safe_mode_confirm'), text: t('settings.safe_mode_text'), yes: t('settings.safe_mode_start') }))) return;
    setBusy(true);
    try {
      await api.safeMode(!on);
      toast({ tone: 'info', text: on ? t('settings.safe_mode_leaving') : t('settings.safe_mode_starting') });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title={t('settings.safe_mode')}>
      <p>{t('settings.safe_mode_text')}</p>
      <div>
        <Button variant={on ? 'primary' : 'secondary'} icon="shield" busy={busy} onClick={go}>
          {on ? t('banner.leave_safe_mode') : t('settings.safe_mode_start')}
        </Button>
      </div>
    </Card>
  );
}

/** What HomeSM runs on, in plain words: the machine where it has a name of its own, and the system. */
function runsOn(m: { model?: string; target: string }): string {
  const system = {
    'x86_64-windows': t('about.system_windows'),
    'x86_64-linux-musl': t('about.system_linux_pc'),
    'riscv64-linux-musl': t('about.system_riscv'),
    'aarch64-linux-musl': t('about.system_arm'),
    'armv7-linux-musl': t('about.system_arm32'),
    'aarch64-macos': t('about.system_mac_arm'),
    'x86_64-macos': t('about.system_mac_intel'),
    'aarch64-android': t('about.system_android'),
    'armv7-android': t('about.system_android'),
  }[m.target] ?? m.target;
  const generic = !m.model || m.model === 'PC' || m.model === 'Linux';
  return generic ? system : `${m.model} · ${system}`;
}

// Where HomeSM is, for whoever wants to follow it: names and addresses, the same as in the footer
// of home-sm.com. Links alone: nothing is asked of these places before one is opened.
const FOLLOW: [string, string][] = [
  ['GitHub', 'https://github.com/homesm'],
  ['YouTube', 'https://www.youtube.com/@HomeSMofficial'],
  ['Facebook', 'https://www.facebook.com/profile.php?id=61596825753576'],
  ['Instagram', 'https://www.instagram.com/homesm.official/'],
  ['X', 'https://x.com/HomeSMofficial'],
  ['Telegram', 'https://t.me/homesmofficial'],
  ['WhatsApp', 'https://whatsapp.com/channel/0029VbDqkP7Bvvsmtigrja17'],
];

function AboutSection() {
  const s = system.value!;
  useTopics('devices');
  const machine = (devices.value ?? []).find((d) => d.module === 'machine');
  // The licence as Remote Link last learnt it (System.licence): its state, the end of what is
  // paid while that is ahead, and the home's address while it is linked. Whoever runs the
  // installation gets to Settings › Remote Link from it.
  const licence = t(`about.licence_${s.licence.state ?? 'none'}` as 'about.licence_none');
  const paid = s.licence.paid_until && Date.parse(s.licence.paid_until) > Date.now() ? s.licence.paid_until : undefined;
  const address = s.licence.address;
  return (
    <Card title={t('settings.about')}>
      <dl class="kv">
        <dt>{t('about.version')}</dt>
        <dd>homesm {s.version}</dd>
        <dt>{t('about.built')}</dt>
        <dd>{dateTime(s.build.built)}</dd>
        {s.build.commit && (
          <>
            <dt>{t('about.build')}</dt>
            <dd>
              <span class="mono">{s.build.commit}</span>
              {s.build.modified && ` · ${t('about.build_modified')}`}
            </dd>
          </>
        )}
        <dt>{t('about.machine')}</dt>
        <dd>{runsOn(s.machine)}</dd>
        {s.machine.memory_bytes !== undefined && (
          <>
            <dt>{t('about.memory')}</dt>
            <dd>{bytes(s.machine.memory_bytes)}</dd>
          </>
        )}
        {machine && (
          <>
            <dt>{t('about.machine_values')}</dt>
            <dd>
              <Link href={`/device/${machine.id}`}>{machine.name}</Link>
            </dd>
          </>
        )}
        <dt>{t('about.licence')}</dt>
        <dd>
          {runs('administer') && !away ? <Link href="/settings/remote_link">{licence}</Link> : licence}
          {paid && ` · ${t(s.licence.state === 'trial' ? 'about.until' : 'about.paid_until', { when: date(paid) })}`}
        </dd>
        {address && (
          <>
            <dt>{t('about.address')}</dt>
            <dd class="mono">
              {/^https?:\/\//i.test(address) ? (
                <a href={address} target="_blank" rel="noopener noreferrer">
                  {address}
                </a>
              ) : (
                address
              )}
            </dd>
          </>
        )}
        <dt>{t('about.signed_in')}</dt>
        <dd>
          {session.value?.person.name} ({session.value?.person.user})
          {session.value?.expires && ` · ${t('about.until', { when: when(session.value.expires) })}`}
        </dd>
      </dl>
      <p class="muted small">{t('about.open_source')}</p>
      <div class="cluster" translate={false}>
        {FOLLOW.map(([name, address]) => (
          <a key={name} class="btn btn-quiet btn-sm" href={address} target="_blank" rel="noopener noreferrer">
            {name}
          </a>
        ))}
      </div>
    </Card>
  );
}

const VIEW: Record<Section, () => JSX.Element> = {
  home: HomeSection,
  people: () => <PeopleSection />,
  chat: () => <ChatSection />,
  calendar: () => <CalendarSection />,
  quiet: () => <QuietHoursSection />,
  adaptive: () => <AdaptiveLightingSection />,
  energy: () => <EnergySetupSection />,
  tokens: TokensSection,
  devices: DevicesSection,
  phones: () => <PhonesSection />,
  signin: () => <TwoStep />,
  browser: BrowserSection,
  region: () => <RegionSection />,
  look: () => <LookSection />,
  menu: () => <MenuSection sections={SECTIONS.map((s) => ({ id: s.id, icon: s.icon }))} />,
  backup: BackupSection,
  updates: UpdatesView,
  safe: SafeSection,
  about: AboutSection,
  assistants: AiConnectionsSection,
  homes: () => <MultihomeSection />,
  connection: () => (
    <>
      <ConnectionSection />
      <ConnectionTools />
      <BesideSection />
    </>
  ),
  remote_link: () => <RemoteLinkSection />,
  networks: () => <NetworksSection />,
  marketplace: () => <MarketplaceSection />,
  changes: ChangesSection,
  technical: TechnicalSection,
  building: () => <BuildingSection />,
};

/** The sections that say in a demo what they are for: nothing of them is there, and some of it cannot even be read. */
const NOT_SHOWN: Partial<Record<Section, () => JSX.Element>> = {
  phones: () => <InYourHome page="phones" />,
  connection: () => <InYourHome page="connection" />,
  remote_link: () => <InYourHome page="remote_link" />,
  backup: () => <InYourHome page="backup" />,
};

export function SettingsPage({ params }: { params: { section?: string } }) {
  const [, go] = useLocation();
  useTopics('modules', 'devices', 'operations');
  // While another home is shown, its settings are its own: one's own Multihome is in this home's.
  // Updates are listed for an administrator of the installation (HomeSM's own update), and for
  // the others only while a module updates firmware or a device is too old for its module.
  const firmware = hasFirmware() || runs('administer');
  // In a building the installation's sections follow the installation right; a household's
  // administrator finds Building to use it for one.
  const shown = (s: (typeof SECTIONS)[number]) =>
    building.value && s.inst ? runs(s.inst) : (!s.admin || may('administer')) && (!s.configure || may('configure'));
  // A demo has no sign-in of the visitor's, and one without chat nothing of chat.
  const absent = (id: Section) => !!demo.value && (id === 'devices' || (id === 'chat' && !system.value?.chat));
  const sections = SECTIONS.filter((s) => shown(s) && !absent(s.id) && (!s.own || !away) && (!s.firmware || firmware) && (s.id !== 'building' || building.value));
  // A preset hides a section from the list; its address still opens it.
  const listed = sections.filter((s) => s.id === MENU_SECTION || !settingsHides(s.id));
  const wanted = sections.find((s) => s.id === params.section)?.id;
  const desktop = typeof matchMedia !== 'undefined' && matchMedia('(min-width: 900px)').matches;
  const current = wanted ?? (desktop ? listed[0]?.id : undefined);
  useEffect(() => {
    if (params.section && !wanted) go('/settings', { replace: true });
  }, [params.section]);
  const View = current ? ((demo.value && NOT_SHOWN[current]) ?? VIEW[current]) : null;
  return (
    <div class="page">
      <PageHead title={wanted ? t(`settings.${wanted}`) : t('nav.settings')} back={wanted && !desktop ? '/settings' : undefined} />
      <div class={cx('settings-grid', wanted && 'has-section')}>
        <nav class="card settings-nav" aria-label={t('nav.settings')}>
          {listed.map((s) => (
            <Link key={s.id} href={`/settings/${s.id}`} class={cx('row', 'row-link', current === s.id && 'is-on')} aria-current={current === s.id ? 'page' : undefined}>
              <span class="row-icon">
                <Icon name={s.icon} size={18} />
              </span>
              <span class="row-text">
                <span class="row-title">{t(`settings.${s.id}`)}</span>
              </span>
              <Icon name="right" size={16} class="row-chevron" />
            </Link>
          ))}
          {!session.value?.linked && !demo.value && (
            <button type="button" class="row row-link" onClick={signOut}>
              <span class="row-icon">
                <Icon name="logout" size={18} />
              </span>
              <span class="row-text">
                <span class="row-title">{t('settings.sign_out')}</span>
              </span>
            </button>
          )}
        </nav>
        <div class="stack">{View ? <View /> : !desktop ? null : <Empty icon="sliders" title={t('nav.settings')} />}</div>
      </div>
    </div>
  );
}
