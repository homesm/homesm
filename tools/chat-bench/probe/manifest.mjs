// The probe's Cargo.toml (build.sh): crates/homesm's dependencies as the
// workspace gives them, with their paths made whole, and the probe's own two.
// node manifest.mjs <the repository's root>
import { readFileSync } from 'node:fs';

const root = process.argv[2];
const section = (text, name) => {
  const lines = text.split('\n');
  const at = lines.findIndex((l) => l.trim() === `[${name}]`);
  if (at < 0) throw new Error(`no [${name}]`);
  const end = lines.findIndex((l, i) => i > at && l.startsWith('['));
  return lines.slice(at + 1, end < 0 ? undefined : end).filter((l) => /^[a-z0-9_-]+(\.workspace)?\s*=/.test(l));
};
const ws = new Map(
  section(readFileSync(`${root}/Cargo.toml`, 'utf8'), 'workspace.dependencies').map((l) => {
    const i = l.indexOf('=');
    return [l.slice(0, i).trim(), l.slice(i + 1).trim().replace(/path = "crates\//, `path = "${root}/crates/`)];
  }),
);
const deps = section(readFileSync(`${root}/crates/homesm/Cargo.toml`, 'utf8'), 'dependencies').map((l) => {
  const m = /^([a-z0-9_-]+)\.workspace\s*=\s*true\s*$/.exec(l);
  if (!m) throw new Error(`a dependency the probe cannot copy: ${l}`);
  if (!ws.has(m[1])) throw new Error(`not in the workspace: ${m[1]}`);
  return `${m[1]} = ${ws.get(m[1])}`;
});
console.log(`[package]
name = "homesm-probe"
version = "0.1.0"
edition = "2024"
publish = false

[workspace]

[dependencies]
${deps.join('\n')}
nix = { version = "0.31", default-features = false, features = ["signal"] }
rusqlite = { version = "0.41", features = ["bundled"] }

# The release settings, with thin link-time optimisation: what is held does
# not depend on how the code was optimised.
[profile.release]
opt-level = "s"
lto = "thin"
codegen-units = 16
# Symbols and lines: where a block was taken is told by name.
strip = false
panic = "unwind"
debug = "line-tables-only"`);
