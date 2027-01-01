// Settings → AI assistants: the connections that let an AI assistant (Claude
// and others) use the home over MCP, view only or view and control, always
// with their person's own rights. On the home network a connection is made
// here and shown once with a ready configuration. From anywhere the assistant
// connects itself, once an administrator has let assistants in: the person
// gives it the home's address and signs in on the home's own page. Every
// connection is listed with its last use and withdrawn here; an
// administrator also sees and withdraws other people's.
import { useEffect, useState } from 'preact/hooks';
import { request } from '../../api/client';
import type { components } from '../../api/schema';
import type { AssistantConnection, Assistants, Token } from '../../api/types';
import { copyAndSay } from '../../kit/copy';
import { confirm, Dialog } from '../../kit/dialog';
import { Button, Card, Row, SelectField, SwitchRow, TextField } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { runs, session } from '../../state/system';
import { toast } from '../../state/toasts';
import { date, relative } from '../../text/format';
import { t } from '../../text/t';

type AssistantNew = components['schemas']['AssistantNew'];
type Made = Token & { secret: string; endpoint: string };
type Level = AssistantNew['level'];


/** The configuration for each client, with this home's address and the token. */
function snippets(made: Made) {
  const url = `${location.origin}${made.endpoint}`;
  const code = `claude mcp add --transport http homesm ${url} --header "Authorization: Bearer ${made.secret}"`;
  const desktop = JSON.stringify(
    {
      mcpServers: {
        homesm: {
          command: 'npx',
          args: ['-y', 'mcp-remote', url, ...(location.protocol === 'http:' ? ['--allow-http'] : []), '--header', 'Authorization:${HOMESM_AUTH}'],
          env: { HOMESM_AUTH: `Bearer ${made.secret}` },
        },
      },
    },
    null,
    2,
  );
  return { url, code, desktop };
}

function Snippet({ label, text }: { label: string; text: string }) {
  return (
    <div class="stack-sm">
      <span class="field-label">{label}</span>
      <pre class="log" tabIndex={0}>
        {text}
      </pre>
      <div>
        <Button size="sm" icon="copy" onClick={() => void copyAndSay(text)}>
          {t('common.copy')}
        </Button>
      </div>
    </div>
  );
}

function ConnectDialog({ onClose, onMade }: { onClose: () => void; onMade: () => void }) {
  const mayControl = controlsSomething();
  const [name, setName] = useState('');
  const [level, setLevel] = useState<Level>(mayControl ? 'control' : 'see');
  const [made, setMade] = useState<Made | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const make = async () => {
    setBusy(true);
    setError(null);
    try {
      const body: AssistantNew = { name: name.trim(), level };
      setMade(await request<Made>('POST', '/tokens/assistants', body));
      onMade();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  if (made) {
    const s = snippets(made);
    return (
      <Dialog open onClose={onClose} size="lg" title={t('assistants.made')} footer={<Button variant="primary" onClick={onClose}>{t('common.done')}</Button>}>
        <p>{t('assistants.shown_once')}</p>
        <div class="secret">
          <code>{made.secret}</code>
          <Button size="sm" icon="copy" onClick={() => void copyAndSay(made.secret)}>
            {t('common.copy')}
          </Button>
        </div>
        <Snippet label={t('assistants.address')} text={s.url} />
        <Snippet label={t('assistants.claude_code')} text={s.code} />
        <Snippet label={t('assistants.claude_desktop')} text={s.desktop} />
      </Dialog>
    );
  }
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('assistants.add')}
      onSubmit={() => name.trim() && void make()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!name.trim()}>
            {t('assistants.make')}
          </Button>
        </>
      }
    >
      <TextField label={t('assistants.name')} hint={t('assistants.name_hint')} value={name} onValue={setName} maxLength={60} autoFocus required />
      <SelectField
        label={t('assistants.level')}
        hint={t(level === 'control' ? 'assistants.control_hint' : 'assistants.see_hint')}
        value={level}
        onValue={(v) => setLevel(v as Level)}
        options={[
          { value: 'see', label: t('assistants.see') },
          ...(mayControl ? [{ value: 'control', label: t('assistants.control') }] : []),
        ]}
      />
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}

/** Whether the signed-in person may control anything: in the home, a place or a device. */
function controlsSomething(): boolean {
  const r = session.value?.rights;
  if (!r) return false;
  return [r.home, ...Object.values(r.places ?? {}), ...Object.values(r.devices ?? {})].some((x) => x !== 'none' && x !== 'see');
}

/** One connection: what it is called, what it may do, when it was made and last used. */
function Connection({ c, whose, onWithdraw }: { c: AssistantConnection; whose?: string; onWithdraw: (c: AssistantConnection) => void }) {
  return (
    <Row
      icon="sparkles"
      title={c.away ? t('assistants.from_anywhere', { name: c.name }) : c.name}
      sub={[
        ...(whose ? [whose] : []),
        t(c.level === 'control' ? 'assistants.control' : 'assistants.see'),
        ...(c.host ? [c.host] : []),
        t('tokens.created', { when: date(c.made) }),
        c.last_used ? t('tokens.last_used', { when: relative(c.last_used) }) : t('tokens.never_used'),
      ].join(' · ')}
      end={
        <Button size="sm" variant="quiet" onClick={() => onWithdraw(c)}>
          {t('assistants.end')}
        </Button>
      }
    />
  );
}

export function AiConnectionsSection() {
  const [all, setAll] = useState<Assistants | null>(null);
  const [adding, setAdding] = useState(false);
  const [switching, setSwitching] = useState(false);
  const load = () =>
    request<Assistants>('GET', '/assistants').then(setAll, (e) => {
      setAll({ away: false, connections: [] });
      toast({ tone: 'warn', text: errorText(e) });
    });
  useEffect(() => void load(), []);
  const withdraw = async (c: AssistantConnection) => {
    if (!(await confirm({ title: t('assistants.end_title', { name: c.name }), text: t('assistants.end_text'), yes: t('assistants.end'), danger: true }))) return;
    try {
      await request<void>('DELETE', `/assistants/${encodeURIComponent(c.id)}`);
      void load();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  const letIn = async (away: boolean) => {
    setSwitching(true);
    try {
      setAll(await request<Assistants>('PATCH', '/assistants', { away }));
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setSwitching(false);
    }
  };
  const me = session.value?.person.id;
  const mine = all?.connections.filter((c) => c.person === me) ?? [];
  const others = all?.connections.filter((c) => c.person !== me) ?? [];
  // The home's address at Remote Link; else, on a page opened from away, the address it was opened at.
  const address = all?.address ?? (session.value?.home_network === false && location.protocol === 'https:' ? `${location.origin}/mcp/v1` : undefined);
  return (
    <>
      <Card title={t('settings.assistants')}>
        <p class="muted small">{t('assistants.intro')}</p>
        {all &&
          (mine.length ? (
            <div class="list">
              {mine.map((c) => (
                <Connection key={c.id} c={c} onWithdraw={withdraw} />
              ))}
            </div>
          ) : (
            <p class="muted">{t('assistants.none')}</p>
          ))}
      </Card>
      <Card
        title={t('assistants.home_title')}
        actions={
          <Button size="sm" variant="primary" icon="plus" onClick={() => setAdding(true)}>
            {t('assistants.add')}
          </Button>
        }
      >
        <p class="muted small">{t('assistants.home_text')}</p>
      </Card>
      <Card title={t('assistants.away_title')}>
        {all &&
          (runs('administer') ? (
            <SwitchRow label={t('assistants.away_switch')} hint={t('assistants.away_hint')} checked={all.away} onChange={(v) => void letIn(v)} disabled={switching} />
          ) : (
            <p class="muted small">{t(all.away ? 'assistants.away_hint' : 'assistants.away_off')}</p>
          ))}
        {all?.away &&
          (address ? (
            <>
              <Snippet label={t('assistants.away_address')} text={address} />
              <p class="muted small">{t('assistants.away_steps')}</p>
            </>
          ) : (
            <p class="muted small">{t('assistants.away_no_address')}</p>
          ))}
      </Card>
      {others.length > 0 && (
        <Card title={t('assistants.others_title')}>
          <div class="list">
            {others.map((c) => (
              <Connection key={c.id} c={c} whose={c.person_name} onWithdraw={withdraw} />
            ))}
          </div>
        </Card>
      )}
      {adding && <ConnectDialog onClose={() => setAdding(false)} onMade={() => void load()} />}
    </>
  );
}
