// A web page on a card, a chunk of its own (docs/development/ui.md, "Web
// pages on a card"). The app's page may frame only its own origin, so it
// frames /frame.html, which is HomeSM's own, has no script and may frame
// others, and the web page goes into that one. The page is held in a
// sandbox: it runs, but it cannot move HomeSM to another address nor open a
// dialog. Above it its name and a way to open it in the browser, always
// there, since many sites refuse to show inside another. What a browser
// would leave blank is said instead: an http page while HomeSM is open over
// https, HomeSM itself, and any page inside the phone app, which shows
// nothing but the home.
import { useRef } from 'preact/hooks';
import { Icon } from '../../kit/icons';
import { inPhoneApp } from '../../state/phone-app';
import { t } from '../../text/t';
import type { CardProps } from './frame';
import './web.css';

const SANDBOX = 'allow-scripts allow-same-origin allow-forms allow-popups allow-popups-to-escape-sandbox allow-presentation';

/** An address as a card takes it: http or https, https where none was typed; undefined for anything else. */
export function webAddress(typed: string): string | undefined {
  const text = typed.trim();
  if (!text || /\s/.test(text)) return undefined;
  let u: URL;
  try {
    u = new URL(/^[a-z][a-z0-9+.-]*:\/\//i.test(text) ? text : `https://${text}`);
  } catch {
    return undefined;
  }
  if ((u.protocol !== 'http:' && u.protocol !== 'https:') || u.username || u.password) return undefined;
  const host = u.hostname.replace(/\.$/, '');
  // This machine is another one for everyone who opens the home screen.
  if (host === 'localhost' || host.endsWith('.localhost') || host.startsWith('127.') || host === '0.0.0.0' || host === '[::1]' || host === '[::]' || host.startsWith('[::ffff:7f')) return undefined;
  return u.href.length <= 1024 ? u.href : undefined;
}

/** The site's name in an address, for a card without a name. */
export function siteOf(url: string): string {
  try {
    return new URL(url).hostname.replace(/^www\./, '');
  } catch {
    return url;
  }
}

/** Why a page cannot show on the card here, if it cannot. */
export function without(url: string, at: Pick<Location, 'protocol' | 'origin'> = location): 'app' | 'plain' | 'own' | undefined {
  if (inPhoneApp()) return 'app';
  try {
    const u = new URL(url);
    if (u.origin === at.origin) return 'own';
    if (u.protocol === 'http:' && at.protocol === 'https:') return 'plain';
  } catch {
    return 'own';
  }
  return undefined;
}

export function WebCard({ card }: CardProps<'web'>) {
  const { url } = card.options;
  const name = card.name || siteOf(url);
  const why = without(url);
  const frame = useRef<HTMLIFrameElement>(null);
  // The wrapper has loaded: the page goes into it.
  const fill = () => {
    const doc = frame.current?.contentDocument;
    // An element and no node: the line break behind </body> stands in the body too.
    if (!doc?.body || doc.body.firstElementChild) return;
    const f = doc.createElement('iframe');
    f.setAttribute('sandbox', SANDBOX);
    f.referrerPolicy = 'no-referrer';
    f.allow = 'fullscreen; autoplay';
    f.title = name;
    f.src = url;
    doc.body.append(f);
  };
  return (
    <div class="tile card web-card">
      <div class="web-head">
        <Icon name="globe" size={16} />
        <span class="web-name">{name}</span>
        <a class="icon-btn icon-btn-sm" href={url} target="_blank" rel="noopener noreferrer" aria-label={t('web.open', { name })} title={t('web.open', { name })}>
          <Icon name="external" size={16} />
        </a>
      </div>
      {why ? (
        <p class="web-why muted">{t(`web.without_${why}`)}</p>
      ) : (
        // Another address is another page: the wrapper is made anew.
        <iframe class="web-frame" ref={frame} key={url} src="/frame.html" title={name} loading="lazy" onLoad={fill} />
      )}
    </div>
  );
}
