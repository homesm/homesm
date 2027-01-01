import { effect } from '@preact/signals';
import { render } from 'preact';
import { App, askAhead } from './app';
import { dark, draw, look } from './state/look';
import { preferredLanguage, setLanguage } from './text/t';
import './styles/tokens.css';
import './styles/base.css';
import './styles/kit.css';
import './styles/shell.css';
import './styles/home.css';

const root = document.getElementById('app');
// The look this browser showed last, before anything is painted; then whatever it becomes.
effect(() => draw(look.value, dark.value));
// The first load's texts are read before the first paint (in English when the
// chosen language's cannot be read), so no key shows and nothing flashes in
// another language.
void setLanguage(preferredLanguage())
  .catch(() => setLanguage('en'))
  .finally(() => {
    if (root) render(<App />, root);
  });
// Beside the texts, not after them: what the start asks the hub for.
askAhead();
