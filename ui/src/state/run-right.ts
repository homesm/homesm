// Who may run a rule, a routine or a scene by hand, and stop one: whoever may
// control anything in the home, a room or a single device too (`run_doc` and
// `stop_doc`, crates/homesm-core/src/automation.rs, by `Rights::widest`).
import { session } from './system';

export function mayRun(): boolean {
  const r = session.value?.rights;
  return !!r && [r.home, r.shared, ...Object.values(r.places ?? {}), ...Object.values(r.devices ?? {})].some((x) => x && x !== 'none' && x !== 'see');
}
