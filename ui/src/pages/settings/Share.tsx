// Share: a device description under "Yours", a recipe of the home's own, a
// card of the installation's own, or a page of the home screen as the
// browser made it for others (home/edit/shared-pages.tsx), offered to the marketplace (docs/contracts/marketplace.md, "Sharing from
// the app"; docs/development/ui.md, "Share"). One dialog: what the core's
// check says, the file with its marked parts and a tick when there are any,
// and one button, which opens the marketplace's form on GitHub filled in.
// The core builds that address; this opens what it answered and nothing
// else. Loaded when first opened.
import { useEffect, useRef, useState } from 'preact/hooks';
import { request } from '../../api/client';
import type { components } from '../../api/schema';
import { Dialog } from '../../kit/dialog';
import { Icon } from '../../kit/icons';
import { Button, Spinner } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { technical } from '../../state/menu';
import { copyAndSay } from '../../kit/copy';
import { download } from '../../kit/download';
import { writtenSaid } from '../../describe/said';
import { has, t } from '../../text/t';
import './share.css';

type Answer = components['schemas']['MarketShare'];
type Place = components['schemas']['MarketSharePlace'];
export type ShareKind = components['schemas']['MarketShareRequest']['kind'];

/** A code's text in the person's language, or general words for one this app does not know. */
const codeSaid = (code: string) => (has(`share.code.${code}`) ? t(`share.code.${code}` as Parameters<typeof t>[0]) : t('share.code_unknown', { code }));

/**
 * What is said of a place: a value the rule of how a value is written refuses
 * in the rule's own sentence with its field, as the editor and the module say
 * it; anything else in its code's text.
 */
const said = (p: Place) => writtenSaid(p.sentence, p.at) || codeSaid(p.code);

/** The file the core answered for a recipe, downloaded: Export of a recipe. */
export async function exportRecipe(id: string): Promise<void> {
  const a = await request<Answer>('POST', '/marketplace/share', { kind: 'recipe', id });
  download(a.file.name, a.file.text, 'application/json');
}

/** A line's text with the parts of `places` on it marked. */
function Marked({ text, places }: { text: string; places: Place[] }) {
  const chars = Array.from(text);
  const spans = places
    .filter((p) => p.length > 0)
    .map((p) => [p.column - 1, p.column - 1 + p.length] as const)
    .sort((a, b) => a[0] - b[0]);
  const out = [];
  let at = 0;
  for (const [from, to] of spans) {
    if (from < at) continue;
    out.push(chars.slice(at, from).join(''), <mark key={from}>{chars.slice(from, to).join('')}</mark>);
    at = to;
  }
  out.push(chars.slice(at).join(''));
  return <>{out}</>;
}

/** One line of the file, with what was found on it. */
function Line({ n, text, places }: { n: number; text: string; places: Place[] }) {
  const marked = places.length > 0;
  return (
    <>
      <div class={`share-line${marked ? ' is-marked' : ''}`}>
        <span class="share-n" aria-hidden="true">
          {n}
        </span>
        <code class="share-text">{text ? <Marked text={text} places={places} /> : ' '}</code>
      </div>
      {places.map((p, i) => (
        <p class="share-says" key={i}>
          <Icon name="eye" size={14} /> {said(p)}
        </p>
      ))}
    </>
  );
}

/**
 * Whether the check found the place in the text. A place it could not find
 * stands at line 1, column 1 with length 0 (MarketSharePlace); a place with
 * length 0 elsewhere is a point the reader named, such as where a YAML
 * reader stopped.
 */
function placeKnown(place: Place): boolean {
  return place.length > 0 || place.line !== 1 || place.column !== 1;
}

/** A refusal with its place, and the line it is on when the check found one. */
function Refusal({ place, lines }: { place: Place; lines: string[] }) {
  const known = placeKnown(place);
  const line = known ? (lines[place.line - 1] ?? '') : '';
  return (
    <li class="share-refusal">
      <strong>{said(place)}</strong>
      {known && (
        <span class="muted small">
          {t('share.place', { line: place.line, column: place.column })}
          {technical.value && place.at ? ` · ${place.at}` : ''}
        </span>
      )}
      {line && (
        <code class="share-snippet">
          <Marked text={line} places={[place]} />
        </code>
      )}
    </li>
  );
}

/** What the dialog and a refusal say, and the file's type, by what is shared. */
const SAYS = {
  device_description: { title: 'share.title_description', refused: 'share.refused_text', back: 'share.back_editor', type: 'application/yaml' },
  recipe: { title: 'share.title_recipe', refused: 'share.refused_text_recipe', back: 'share.back_list', type: 'application/json' },
  card: { title: 'share.title_card', refused: 'share.refused_text_card', back: 'common.back', type: 'text/html' },
  page: { title: 'share.title_page', refused: 'share.refused_text_page', back: 'common.back', type: 'application/json' },
} as const;

/** `id` of what the home stores, or a page's `document`; `onBack` is where a refusal goes back to, when that is not closing. */
export function ShareDialog({ kind, id, document, onClose, onBack }: { kind: ShareKind; id?: string; document?: string; onClose: () => void; onBack?: () => void }) {
  const says = SAYS[kind];
  const [answer, setAnswer] = useState<Answer | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [looked, setLooked] = useState(false);
  /** Copying failed: the file's text is shown in a box to select and copy by hand. */
  const [byHand, setByHand] = useState(false);
  const part = useRef<HTMLDivElement>(null);

  useEffect(() => {
    request<Answer>('POST', '/marketplace/share', { kind, id, document }).then(setAnswer, (e) => setError(errorText(e)));
  }, [kind, id, document]);

  const marked = answer?.marked ?? [];
  const open = answer?.open;
  /** Nothing is refused, and each marked part was looked at. */
  const ready = !!open && (marked.length === 0 || looked);
  const lines = answer ? answer.file.text.replace(/\n$/, '').split('\n') : [];
  const byLine = new Map<number, Place[]>();
  for (const p of marked) byLine.set(p.line, [...(byLine.get(p.line) ?? []), p]);

  const copyText = async () => {
    if (!answer) return;
    setByHand(!(await copyAndSay(answer.file.text, t('share.copied'), part.current)));
  };

  return (
    <Dialog open onClose={onClose} size="lg" title={t(says.title)} description={t('share.intro')}>
      {error ? (
        <div class="notice tone-warn" role="alert">
          <Icon name="warn" />
          <div class="notice-body">{error}</div>
        </div>
      ) : !answer ? (
        <Spinner label={t('share.checking')} />
      ) : answer.refused.length > 0 ? (
        <>
          <div class="notice tone-warn" role="status">
            <Icon name="warn" />
            <div class="notice-body">
              <strong>{t('share.refused', { count: answer.refused.length })}</strong>
              <span>{t(says.refused)}</span>
            </div>
          </div>
          <ul class="share-refusals">
            {answer.refused.map((p, i) => (
              <Refusal place={p} lines={lines} key={i} />
            ))}
          </ul>
          <div>
            <Button icon="back" onClick={onBack ?? onClose}>
              {t(says.back)}
            </Button>
          </div>
        </>
      ) : (
        <>
          <p>
            {t('share.passed', { name: answer.file.name })} {marked.length > 0 ? t('share.marked', { count: marked.length }) : t('share.none_marked')}
          </p>
          {answer.more && <p class="muted small">{t('share.more_marked')}</p>}
          <div class="share-file" role="region" aria-label={answer.file.name} tabIndex={0}>
            {lines.map((text, i) => (
              <Line n={i + 1} text={text} places={byLine.get(i + 1) ?? []} key={i} />
            ))}
          </div>
          {marked.length > 0 && (
            <label class="share-tick">
              <input type="checkbox" checked={looked} onChange={(e) => setLooked((e.target as HTMLInputElement).checked)} />
              <span>{t('share.looked')}</span>
            </label>
          )}
          <div class="share-part" ref={part}>
            {open && !open.carries_text && (
              <div class="notice tone-info" role="note">
                <Icon name="info" />
                <div class="notice-body">{t('share.paste')}</div>
              </div>
            )}
            {!ready && <p class="muted small">{t('share.tick_first')}</p>}
            <div class="share-actions">
              {open && ready ? (
                <a class="btn btn-primary" href={open.address} target="_blank" rel="noopener noreferrer">
                  <Icon name="globe" size={18} />
                  <span class="btn-label">{t('share.open')}</span>
                </a>
              ) : (
                <Button variant="primary" icon="globe" disabled>
                  {t('share.open')}
                </Button>
              )}
              {/* A text that did not fit in the address is pasted by the person: then copying it is no side step. */}
              <Button variant={open && !open.carries_text ? 'secondary' : 'quiet'} size="sm" icon="copy" disabled={!ready} onClick={() => void copyText()}>
                {t('share.copy')}
              </Button>
              <Button variant="quiet" size="sm" icon="arrowdown" disabled={!ready} onClick={() => download(answer.file.name, answer.file.text, says.type)}>
                {t('share.download')}
              </Button>
            </div>
            <p class="small">{t('share.next')}</p>
            {byHand && ready && (
              <label class="share-by-hand">
                <span class="small">{t('share.copy_by_hand')}</span>
                <textarea readOnly rows={6} value={answer.file.text} spellcheck={false} onFocus={(e) => (e.currentTarget as HTMLTextAreaElement).select()} />
              </label>
            )}
          </div>
        </>
      )}
    </Dialog>
  );
}
