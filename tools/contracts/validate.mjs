#!/usr/bin/env node
// Checks HomeSM's contracts (docs/contracts/README.md):
//  1. every JSON Schema in contracts/schemas compiles;
//  2. the catalogue (capabilities, kinds, units) and every example match their
//     schema;
//  3. references between them resolve: units, kinds, capabilities and their
//     values, commands, arguments and events; routines, scenes and blanks in
//     rule documents; $refs in the OpenAPI file, and the `examples` of its
//     component schemas fit them;
//  4. the MCP server's tools: their input schemas compile, and every example
//     call names a tool and fits its input schema;
//  5. the update files (docs/contracts/update-files.md): their times are in
//     order, a channel document names what its release's record names, and every
//     file and image is HomeSM's own; the marketplace (docs/contracts/marketplace.md):
//     the catalogue's examples have manifests that fit the manifest's schema, as an
//     app release's does, and an app's files are its repository's releases;
//  6. the Remote Link contract (contracts/remote-link): the account service's API file,
//     an example for every body of a call, read closed, and every signature in the
//     examples verifies (signed calls, licence tokens, the signed services answer,
//     the signed list of keys, the tunnel's proofs); the times of every licence
//     example and token agree with each other; the service root's keys file
//     programs are built with holds no test key. ML-DSA signatures are checked
//     with a Node.js that has ML-DSA (24 or later); an older one says so.
// Example files are named <name>.<what>.json or .yaml; <what> picks the schema.
// The Remote Link contract's are named <name>.<Schema>.json after a component schema.
// Exits 1 and lists every problem if there is one.

import { readFileSync, readdirSync, statSync, existsSync } from 'node:fs';
import { join, dirname, relative, basename } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createHash, createPublicKey, verify as verifySignature } from 'node:crypto';
import Ajv2020 from 'ajv/dist/2020.js';
import addFormats from 'ajv-formats';
import yaml from 'js-yaml';

const root = join(dirname(fileURLToPath(import.meta.url)), '..', '..');
const contracts = join(root, 'contracts');
const problems = [];
const problem = (file, msg) => problems.push(`${relative(root, file).replaceAll('\\', '/')}: ${msg}`);

const load = (file) => {
  const text = readFileSync(file, 'utf8');
  return file.endsWith('.json') ? JSON.parse(text) : yaml.load(text);
};
const walkFiles = (dir) => {
  if (!existsSync(dir)) return [];
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    return statSync(path).isDirectory() ? walkFiles(path) : [path];
  });
};
const isData = (f) => /\.(json|ya?ml)$/.test(f);

// 1. Schemas.
const ajv = new Ajv2020({ allErrors: true, strict: true, strictTypes: false, strictTuples: false, strictRequired: false });
addFormats(ajv);
const schemaDir = join(contracts, 'schemas');
const schemaIds = new Map();
for (const file of walkFiles(schemaDir).filter((f) => f.endsWith('.schema.json'))) {
  try {
    const schema = load(file);
    ajv.addSchema(schema);
    schemaIds.set(basename(file, '.schema.json'), schema.$id);
  } catch (e) {
    problem(file, `cannot be read: ${e.message}`);
  }
}
const validators = new Map();
for (const [name, id] of schemaIds) {
  try {
    validators.set(name, ajv.getSchema(id));
  } catch (e) {
    problem(join(schemaDir, `${name}.schema.json`), `does not compile: ${e.message}`);
  }
}
const check = (schemaName, file, doc) => {
  const validate = validators.get(schemaName);
  if (!validate) {
    problem(file, `no schema named ${schemaName}`);
    return false;
  }
  if (validate(doc)) return true;
  for (const err of validate.errors.slice(0, 10)) {
    problem(file, `${err.instancePath || '/'} ${err.message}${err.params?.additionalProperty ? ` (${err.params.additionalProperty})` : ''}`);
  }
  return false;
};

// 2. The catalogue.
const unitsFile = join(contracts, 'units.yaml');
const kindsFile = join(contracts, 'kinds.yaml');
const unitsDoc = load(unitsFile);
const kindsDoc = load(kindsFile);
check('units', unitsFile, unitsDoc);
check('kinds', kindsFile, kindsDoc);

const quantities = new Map((unitsDoc.quantities ?? []).map((q) => [q.id, q]));
const units = new Map((unitsDoc.units ?? []).map((u) => [u.id, u]));
for (const u of units.values()) {
  if (!quantities.has(u.quantity)) problem(unitsFile, `unit ${u.id}: unknown quantity ${u.quantity}`);
}
for (const q of quantities.values()) {
  const u = units.get(q.stored);
  if (!u) problem(unitsFile, `quantity ${q.id}: stored unit ${q.stored} is not in the table`);
  else if (u.quantity !== q.id || u.factor !== 1 || u.offset !== 0)
    problem(unitsFile, `quantity ${q.id}: stored unit ${q.stored} must measure it with factor 1 and offset 0`);
}
const kinds = new Map((kindsDoc.kinds ?? []).map((k) => [k.id, k]));

// The service types of mDNS for device descriptions: a type is generic or a
// module's, never both, and one module's only; a type named by a start of a
// name is generic.
const mdnsFile = join(contracts, 'mdns-services.json');
const mdnsDoc = load(mdnsFile);
if (check('mdns-services', mdnsFile, mdnsDoc)) {
  const owner = new Map();
  for (const [module, types] of Object.entries(mdnsDoc.modules)) {
    for (const t of types) {
      if (mdnsDoc.generic.includes(t)) problem(mdnsFile, `${t} is generic and the module ${module}'s`);
      if (owner.has(t)) problem(mdnsFile, `${t} is the module ${owner.get(t)}'s and ${module}'s`);
      owner.set(t, module);
    }
  }
  // A module that finds its devices by a generic type and a name's start.
  for (const [module, list] of Object.entries(mdnsDoc.named ?? {})) {
    for (const n of list) {
      if (!mdnsDoc.generic.includes(n.service)) problem(mdnsFile, `${module}: ${n.service} is named by a start of a name, and is not generic`);
    }
  }
}

const caps = new Map();
for (const file of walkFiles(join(contracts, 'capabilities')).filter(isData)) {
  const doc = load(file);
  if (!check('capability', file, doc)) continue;
  if (doc.id !== basename(file).replace(/\.ya?ml$/, '')) problem(file, `id ${doc.id} does not match the file name`);
  if (caps.has(doc.id)) problem(file, `capability ${doc.id} is defined twice`);
  caps.set(doc.id, {
    file,
    doc,
    values: new Map((doc.values ?? []).map((v) => [v.id, v])),
    commands: new Map((doc.commands ?? []).map((c) => [c.id, c])),
    events: new Map((doc.events ?? []).map((e) => [e.id, e])),
  });
}
const unitOk = (file, where, unit) => {
  if (unit !== undefined && !units.has(unit)) problem(file, `${where}: unknown unit ${unit}`);
};
for (const { file, doc } of caps.values()) {
  for (const v of doc.values ?? []) unitOk(file, `value ${v.id}`, v.unit);
  for (const c of doc.commands ?? []) for (const a of c.args ?? []) unitOk(file, `command ${c.id} argument ${a.id}`, a.unit);
  for (const e of doc.events ?? []) for (const d of e.data ?? []) unitOk(file, `event ${e.id} field ${d.id}`, d.unit);
  for (const k of doc.suggests_kinds ?? []) if (!kinds.has(k)) problem(file, `suggests unknown kind ${k}`);
  if (doc.deprecated && !caps.has(doc.deprecated.use_instead))
    problem(file, `deprecated in favour of unknown capability ${doc.deprecated.use_instead}`);
  const ids = [...(doc.values ?? []), ...(doc.commands ?? []), ...(doc.events ?? [])].map((x) => x.id);
  const dup = ids.find((id, i) => ids.indexOf(id) !== i);
  if (dup) problem(file, `id ${dup} is used twice`);
}
for (const k of kinds.values()) {
  for (const c of k.typical ?? []) if (!caps.has(c) && !c.startsWith('vendor.')) problem(kindsFile, `kind ${k.id}: unknown capability ${c}`);
}

// 3. Examples.
const SCHEMA_FOR = {
  rule: 'rule', routine: 'rule', scene: 'rule', recipe: 'rule',
  message: 'module-protocol',
  device: 'device-description',
  manifest: 'manifest',
  licence: 'licence-token',
  tunnel: 'tunnel',
  call: 'mcp-call',
  change: 'change',
  lock: 'subsystems-lock',
  channel: 'channel',
  catalogue: 'catalogue',
  'app-release': 'app-release',
  release: 'release',
  'service-keys': 'service-keys',
  'service-root-keys': 'service-root-keys',
  oauth: 'oauth',
  holidays: 'holidays',
  card: 'card',
  page: 'page',
};
const examples = [];
for (const file of walkFiles(join(contracts, 'examples')).filter(isData)) {
  const what = basename(file).split('.').at(-2);
  const schema = SCHEMA_FOR[what];
  if (!schema) {
    problem(file, `name must end in .<what>.json or .yaml, with <what> one of ${Object.keys(SCHEMA_FOR).join(', ')}`);
    continue;
  }
  let doc;
  try {
    doc = load(file);
  } catch (e) {
    problem(file, `cannot be read: ${e.message}`);
    continue;
  }
  if (check(schema, file, doc)) examples.push({ file, what, doc });
}

// References to the catalogue, wherever an object names a capability.
const quantityOf = (unit) => units.get(unit)?.quantity;
const checkArgs = (file, path, spec, args, kind) => {
  const declared = new Map((spec ?? []).map((a) => [a.id, a]));
  for (const [name, value] of Object.entries(args ?? {})) {
    const a = declared.get(name);
    if (!a) {
      problem(file, `${path}: ${kind} has no argument ${name}`);
      continue;
    }
    if (value && typeof value === 'object' && 'number' in value && a.unit && value.unit && quantityOf(value.unit) !== quantityOf(a.unit))
      problem(file, `${path}/${name}: ${value.unit} does not measure the same as ${a.unit}`);
    if (value && typeof value === 'object' && 'option' in value && a.options && !a.options.includes(value.option))
      problem(file, `${path}/${name}: ${value.option} is not one of ${a.options.join(', ')}`);
  }
  for (const a of spec ?? []) if (a.required && !(a.id in (args ?? {}))) problem(file, `${path}: argument ${a.id} is required`);
};
const visit = (file, node, path, fn) => {
  if (Array.isArray(node)) node.forEach((x, i) => visit(file, x, `${path}/${i}`, fn));
  else if (node && typeof node === 'object') {
    fn(node, path);
    for (const [k, v] of Object.entries(node)) visit(file, v, `${path}/${k}`, fn);
  }
};
const checkCatalogueRefs = (file, doc) =>
  visit(file, doc, '', (node, path) => {
    if (typeof node.unit === 'string' && 'number' in node) unitOk(file, path, node.unit);
    if (typeof node.capability !== 'string' || node.capability.startsWith('vendor.')) return;
    const cap = caps.get(node.capability);
    if (!cap) {
      problem(file, `${path}: unknown capability ${node.capability}`);
      return;
    }
    if (typeof node.value === 'string' && !cap.values.has(node.value)) problem(file, `${path}: ${node.capability} has no value ${node.value}`);
    if (typeof node.command === 'string') {
      const c = cap.commands.get(node.command);
      if (!c) problem(file, `${path}: ${node.capability} has no command ${node.command}`);
      else if (node.args && !Array.isArray(node.args)) checkArgs(file, path, c.args, node.args, `command ${node.command}`);
    }
    if (typeof node.event === 'string') {
      const e = cap.events.get(node.event);
      if (!e) problem(file, `${path}: ${node.capability} has no event ${node.event}`);
      else if (node.data && !Array.isArray(node.data)) checkArgs(file, path, e.data, node.data, `event ${node.event}`);
    }
  });

const routines = new Map();
const scenes = new Set();
for (const { what, doc } of examples) {
  if (what === 'routine') routines.set(doc.id, doc);
  if (what === 'scene') scenes.add(doc.id);
}
// Shared pages: each blank is used, each one used is there and of the type that belongs where it stands.
const checkPage = (file, doc) => {
  const blanks = new Map((doc.blanks ?? []).map((b) => [b.id, b]));
  const used = new Set();
  visit(file, doc.cards, '/cards', (node, path) => {
    if (typeof node.blank !== 'string') return;
    used.add(node.blank);
    const at = path.split('/').findLast((k) => ['device', 'place', 'routine', 'scene', 'devices'].includes(k)).replace('devices', 'device');
    const b = blanks.get(node.blank);
    if (!b) problem(file, `${path}: blank ${node.blank} is used but not declared`);
    else if (b.type !== at) problem(file, `${path}: blank ${node.blank} is a ${b.type}, where a ${at} belongs`);
  });
  for (const b of blanks.values()) {
    if (!used.has(b.id)) problem(file, `blank ${b.id} is declared but not used`);
    if (b.kind && !kinds.has(b.kind)) problem(file, `blank ${b.id}: unknown kind ${b.kind}`);
  }
};

for (const { file, what, doc } of examples) {
  checkCatalogueRefs(file, doc);
  if (what === 'page') checkPage(file, doc);
  if (SCHEMA_FOR[what] !== 'rule') continue;
  const ids = new Map();
  const blanksUsed = new Set();
  visit(file, doc, '', (node, path) => {
    if (typeof node.id === 'string' && (('kind' in node && !('title' in node)) || 'do' in node)) {
      if (ids.has(node.id)) problem(file, `${path}: id ${node.id} is also used at ${ids.get(node.id)}`);
      else ids.set(node.id, path);
    }
    if (typeof node.blank === 'string') blanksUsed.add(node.blank);
    if (node.do === 'run_routine') {
      const r = routines.get(node.routine);
      if (!r) problem(file, `${path}: unknown routine ${node.routine}`);
      else {
        const params = new Set((r.parameters ?? []).map((p) => p.name));
        for (const a of Object.keys(node.args ?? {})) if (!params.has(a)) problem(file, `${path}: routine ${r.id} has no parameter ${a}`);
      }
    }
    if (node.do === 'apply_scene' && !scenes.has(node.scene)) problem(file, `${path}: unknown scene ${node.scene}`);
    const isGroup = typeof node.kind === 'string' && typeof node.place === 'string' && !('id' in node);
    if (isGroup && !kinds.has(node.kind)) problem(file, `${path}: unknown kind ${node.kind}`);
  });
  if (what === 'recipe') {
    const declared = new Set(doc.blanks.map((b) => b.id));
    for (const b of blanksUsed) if (!declared.has(b)) problem(file, `blank ${b} is used but not declared`);
    for (const b of declared) if (!blanksUsed.has(b)) problem(file, `blank ${b} is declared but not used`);
    for (const b of doc.blanks) if (b.capability && !caps.has(b.capability)) problem(file, `blank ${b.id}: unknown capability ${b.capability}`);
  } else if (blanksUsed.size) problem(file, `blanks are allowed only in a recipe: ${[...blanksUsed].join(', ')}`);
}

// Device descriptions: kinds, capabilities and their parts, bindings in the
// description's own protocol, polls, settings and command arguments.
const checkDescription = (file, doc) => {
  if (!kinds.has(doc.kind)) problem(file, `unknown kind ${doc.kind}`);
  const polls = new Set((doc.polls ?? []).map((p) => p.id));
  const settings = new Set(Object.keys(doc.settings ?? {}));
  visit(file, doc.connection ?? {}, '/connection', (node, path) => {
    for (const [k, v] of Object.entries(node)) {
      if (typeof v !== 'string') continue;
      for (const m of v.matchAll(/\{([a-z][a-z0-9_]*)\}/g)) if (!settings.has(m[1])) problem(file, `${path}/${k}: no setting named ${m[1]}`);
    }
  });
  const binding = (path, b) => {
    const key = Object.keys(b)[0];
    if (key !== doc.protocol) problem(file, `${path}: a ${key} binding in a ${doc.protocol} description`);
    if (key === 'http' && b.http.poll !== undefined && !polls.has(b.http.poll)) problem(file, `${path}: no poll named ${b.http.poll}`);
    return b[key];
  };
  const args = (path, template, allowed) =>
    visit(file, template, path, (node, p) => {
      if (typeof node.$arg === 'string' && !allowed.has(node.$arg)) problem(file, `${p}: the command has no argument ${node.$arg}`);
    });
  const partIds = new Set();
  doc.parts.forEach((part, i) => {
    const pp = `/parts/${i}`;
    if (partIds.has(part.id)) problem(file, `${pp}: part ${part.id} is listed twice`);
    partIds.add(part.id);
    if (part.kind && !kinds.has(part.kind)) problem(file, `${pp}: unknown kind ${part.kind}`);
    part.capabilities.forEach((use, j) => {
      const cp = `${pp}/capabilities/${j}`;
      if (use.capability.startsWith('vendor.')) return;
      const cap = caps.get(use.capability);
      if (!cap) {
        problem(file, `${cp}: unknown capability ${use.capability}`);
        return;
      }
      const features = new Set((cap.doc.features ?? []).map((f) => f.id));
      for (const f of use.features ?? []) if (!features.has(f)) problem(file, `${cp}: ${use.capability} has no feature ${f}`);
      for (const v of Object.keys(use.limits ?? {})) if (!cap.values.has(v)) problem(file, `${cp}/limits: ${use.capability} has no value ${v}`);
      for (const [v, b] of Object.entries(use.values ?? {})) {
        if (!cap.values.has(v)) problem(file, `${cp}/values: ${use.capability} has no value ${v}`);
        binding(`${cp}/values/${v}`, b);
      }
      for (const [c, b] of Object.entries(use.commands ?? {})) {
        const command = cap.commands.get(c);
        if (!command) problem(file, `${cp}/commands: ${use.capability} has no command ${c}`);
        const w = binding(`${cp}/commands/${c}`, b);
        args(`${cp}/commands/${c}`, w, new Set((command?.args ?? []).map((a) => a.id)));
        if (doc.protocol === 'http')
          for (const m of (w.path ?? '').matchAll(/\{([a-z][a-z0-9_]*)\}/g))
            if (!(command?.args ?? []).some((a) => a.id === m[1])) problem(file, `${cp}/commands/${c}: the command has no argument ${m[1]}`);
      }
      for (const [e, b] of Object.entries(use.events ?? {})) {
        if (!cap.events.has(e)) problem(file, `${cp}/events: ${use.capability} has no event ${e}`);
        binding(`${cp}/events/${e}`, b);
      }
    });
  });
};
for (const { file, what, doc } of examples) if (what === 'device') checkDescription(file, doc);

// Manifests: the files a module runs are listed, with a build for each machine.
for (const { file, what, doc } of examples) {
  if (what !== 'manifest' || !doc.module) continue;
  const listed = new Map(doc.files.map((f) => [f.path, f]));
  const runs = doc.module.runs;
  const entry = runs.program;
  if (entry && ![...listed.keys()].some((p) => p === entry || p.endsWith(`/${entry}`) || p.startsWith(`${entry}.`)))
    problem(file, `module.runs: ${entry} is not among the files`);
  if (runs.role && doc.publisher.id !== 'homesm') problem(file, 'only HomeSM\'s own modules can be built into the executable');
  for (const c of doc.module.offers ?? []) if (!caps.has(c) && !c.startsWith('vendor.')) problem(file, `module.offers: unknown capability ${c}`);
}

// The update files (docs/contracts/update-files.md). A channel or release document
// names a platform once, and its files and its image lie where a home takes them
// from: HomeSM's one repository. A channel document's times are in order (made,
// released, issued), and its made and its image are the release example's of
// the same build.
const RELEASES = 'https://github.com/homesm/homesm/releases/download/';
const IMAGE = 'ghcr.io/homesm/homesm';
for (const { file, what, doc } of examples) {
  if (what === 'channel' || what === 'release') {
    const platforms = doc.files.map((f) => f.platform).filter((p) => p !== undefined);
    const twice = platforms.find((p, i) => platforms.indexOf(p) !== i);
    if (twice) problem(file, `platform ${twice} is listed twice`);
    for (const f of doc.files) if (!f.url.startsWith(RELEASES)) problem(file, `${f.url} is no file of a release of HomeSM's repository`);
    if (doc.image && doc.image.name !== IMAGE) problem(file, `${doc.image.name} is not HomeSM's image`);
  }
  if (what === 'channel') {
    if (!(doc.made <= doc.released && doc.released <= doc.issued)) problem(file, 'made, released and issued are not in this order');
    const release = examples.find((e) => e.what === 'release' && e.doc.version === doc.version && e.doc.build === doc.build);
    if (release && release.doc.made !== doc.made) problem(file, `made is not the made of ${basename(release.file)}`);
    if (release && JSON.stringify(release.doc.image ?? null) !== JSON.stringify(doc.image ?? null))
      problem(file, `image is not the image of ${basename(release.file)}`);
  }
}

// An app is a program of its own, one file for each machine (docs/contracts/apps.md).
const appManifest = (file, manifest) => {
  if (manifest.item !== 'module') return;
  const program = manifest.module.runs.program;
  if (program === undefined) return problem(file, 'a module of the marketplace is an app: module.runs names its program');
  const built = manifest.files.filter((f) => f.target);
  if (!built.length) problem(file, 'no file is the program for a machine (target)');
  for (const f of built) if (f.path !== `${program}.${f.target.split('-')[0]}`) problem(file, `${f.path} is not ${program} for ${f.target}`);
  if (new Set(built.map((f) => f.target)).size !== built.length) problem(file, 'a machine has two programs');
};
// The marketplace catalogue (docs/contracts/marketplace.md, "The catalogue"):
// it names an item once; each item's manifest
// fits the manifest's schema and is its first version's; a community item's
// id begins with its author's login in lower case, and an official item's
// manifest names no author's login.
for (const { file, what, doc } of examples) {
  if (what !== 'catalogue') continue;
  const ids = new Set();
  doc.items.forEach((item, i) => {
    const at = `${file} (items/${i}/manifest)`;
    if (!check('manifest', at, item.manifest)) return;
    if (ids.has(item.manifest.id)) problem(file, `item ${item.manifest.id} is listed twice`);
    ids.add(item.manifest.id);
    const [first] = item.versions;
    if (first.version !== item.manifest.version || first.homesm !== item.manifest.homesm)
      problem(file, `item ${item.manifest.id}: the first version is not the manifest's`);
    const versions = item.versions.map((v) => v.version);
    const twice = versions.find((v, j) => versions.indexOf(v) !== j);
    if (twice) problem(file, `item ${item.manifest.id}: version ${twice} is listed twice`);
    const first_half = item.manifest.id.split('.')[0];
    if (first_half !== item.manifest.publisher.id) problem(file, `item ${item.manifest.id}: the id does not begin with its publisher's id`);
    if (item.level === 'community' && first_half === item.author.login.toLowerCase() && item.author.name !== item.author.login)
      problem(file, `item ${item.manifest.id}: the author's shown name is not the login`);
    if (item.level === 'official' && item.author.login !== undefined) problem(file, `item ${item.manifest.id}: an official item names no login`);
    // An app names its author's repository, its files are that repository's
    // releases, and no other item names one.
    if ((item.manifest.item === 'module') !== (item.repository !== undefined)) problem(file, `item ${item.manifest.id}: an app names its repository, and nothing else does`);
    if (item.repository) {
      for (const v of item.versions)
        if (v.url !== `https://github.com/${item.repository.name}/releases/download/v${v.version}/homesm-app.tar`) problem(file, `item ${item.manifest.id}: version ${v.version} is not a release of its repository`);
    }
    appManifest(at, item.manifest);
  });
}
for (const { file, what, doc } of examples) {
  if (what === 'app-release' && check('manifest', `${file} (manifest)`, doc.manifest)) appManifest(file, doc.manifest);
}
// 4. The API file: it parses, and every $ref resolves.
const apiFile = join(contracts, 'api', 'openapi.yaml');
/** The check of a page an AI assistant drafts, for the example calls below. */
let draftedPage;
if (existsSync(apiFile)) {
  const api = load(apiFile);
  if (!/^3\.1\./.test(String(api.openapi))) problem(apiFile, `openapi must be 3.1.x, not ${api.openapi}`);
  const pointer = (doc, ptr) =>
    ptr
      .split('/')
      .slice(1)
      .map((p) => p.replaceAll('~1', '/').replaceAll('~0', '~'))
      .reduce((o, k) => (o && typeof o === 'object' ? o[k] : undefined), doc);
  const external = new Map();
  visit(apiFile, api, '', (node, path) => {
    if (typeof node.$ref !== 'string') return;
    const [target, frag = ''] = node.$ref.split('#');
    let doc = api;
    if (target) {
      const file = join(dirname(apiFile), target);
      if (!existsSync(file)) {
        problem(apiFile, `${path}: $ref to missing file ${target}`);
        return;
      }
      if (!external.has(file)) external.set(file, load(file));
      doc = external.get(file);
    }
    if (frag && pointer(doc, frag) === undefined) problem(apiFile, `${path}: $ref ${node.$ref} does not resolve`);
  });
  // A component schema's `examples` fit the schema.
  const loose = new Ajv2020({ allErrors: true, strict: false });
  addFormats(loose);
  for (const file of walkFiles(schemaDir).filter((f) => f.endsWith('.schema.json'))) loose.addSchema(load(file));
  const absolute = (v) => {
    if (Array.isArray(v)) return v.map(absolute);
    if (!v || typeof v !== 'object') return v;
    const o = {};
    for (const [k, x] of Object.entries(v)) {
      if (k === '$ref' && typeof x === 'string') o[k] = x.startsWith('#/') ? `openapi${x}` : x.replace(/^\.\.\/schemas\/(.*)$/, 'https://home-sm.com/contracts/$1');
      else if (k !== 'examples') o[k] = absolute(x);
    }
    return o;
  };
  loose.addSchema({ $id: 'openapi', components: absolute(api.components ?? {}) });
  draftedPage = loose.getSchema('openapi#/components/schemas/DraftedPage');
  for (const [name, s] of Object.entries(api.components?.schemas ?? {})) {
    if (!Array.isArray(s?.examples)) continue;
    const validate = loose.getSchema(`openapi#/components/schemas/${name}`);
    s.examples.forEach((ex, i) => {
      if (!validate(ex)) problem(apiFile, `components/schemas/${name}/examples/${i}: ${loose.errorsText(validate.errors, { dataVar: 'example' })}`);
    });
  }
} else problem(apiFile, 'is missing');

// 5. The MCP server's tools (docs/contracts/mcp.md): tools.json fits its
// schema, names are unique, every input schema compiles, and every example
// call names a tool and fits its input schema.
const toolsFile = join(contracts, 'mcp', 'tools.json');
let toolCount = 0;
if (existsSync(toolsFile)) {
  const doc = load(toolsFile);
  if (check('mcp-tools', toolsFile, doc)) {
    const inputs = new Ajv2020({ allErrors: true, strict: true, strictTypes: false });
    addFormats(inputs);
    const byName = new Map();
    for (const tool of doc.tools) {
      if (byName.has(tool.name)) problem(toolsFile, `tool ${tool.name} is listed twice`);
      for (const r of tool.inputSchema.required ?? [])
        if (!(r in tool.inputSchema.properties)) problem(toolsFile, `${tool.name}: required ${r} is not among the properties`);
      try {
        byName.set(tool.name, inputs.compile(tool.inputSchema));
      } catch (e) {
        problem(toolsFile, `${tool.name}: inputSchema does not compile: ${e.message}`);
      }
    }
    toolCount = byName.size;
    for (const { file, what, doc: call } of examples) {
      if (what !== 'call') continue;
      const validate = byName.get(call.name);
      if (!validate) problem(file, `no tool named ${call.name}`);
      else if (!validate(call.arguments))
        for (const err of validate.errors.slice(0, 10)) problem(file, `arguments${err.instancePath} ${err.message}`);
      const drafted = call.arguments?.document;
      if (!drafted || typeof drafted !== 'object') continue;
      // A drafted page is a page of the API's; any other drafted document is a
      // rule document, in which a rule's `enabled` may be left out.
      if (drafted.type === 'page') {
        if (draftedPage && !draftedPage(drafted)) problem(file, `arguments/document: ${ajv.errorsText(draftedPage.errors, { dataVar: 'page' })}`);
      } else if (['draft_automation', 'change_draft'].includes(call.name))
        check('rule', `${file} (arguments/document)`, drafted.type === 'rule' ? { enabled: false, ...drafted } : drafted);
    }
  }
} else problem(toolsFile, 'is missing');

// 6. The lock file of the subsystems (docs/development/ci.md): the one at the
// repository's root fits its schema.
const lockFile = join(root, 'subsystems.lock');
if (existsSync(lockFile)) {
  try {
    check('subsystems-lock', lockFile, JSON.parse(readFileSync(lockFile, 'utf8')));
  } catch (e) {
    problem(lockFile, `cannot be read: ${e.message}`);
  }
} else problem(lockFile, 'is missing');

// 7. The Remote Link contract (docs/contracts/remote-access-protocol.md): the account
// service's API file parses and its $refs resolve; every file in
// contracts/remote-link/examples is named <name>.<Schema>.json and fits that component
// schema, read closed (an example holds only what the schema names); every body
// of a call has an example, every alternative of a body and every error code
// too; the signed requests and the licence tokens in the examples verify.
const cloudFile = join(contracts, 'remote-link', 'openapi.yaml');
let cloudCount = 0;
if (existsSync(cloudFile)) {
  const cloud = load(cloudFile);
  if (!/^3\.1\./.test(String(cloud.openapi))) problem(cloudFile, `openapi must be 3.1.x, not ${cloud.openapi}`);
  const at = (ptr) =>
    ptr
      .split('/')
      .slice(1)
      .map((p) => p.replaceAll('~1', '/').replaceAll('~0', '~'))
      .reduce((o, k) => (o && typeof o === 'object' ? o[k] : undefined), cloud);
  visit(cloudFile, cloud, '', (node, path) => {
    if (typeof node.$ref !== 'string') return;
    if (!node.$ref.startsWith('#/')) problem(cloudFile, `${path}: $ref ${node.$ref} must point into this file`);
    else if (at(node.$ref.slice(1)) === undefined) problem(cloudFile, `${path}: $ref ${node.$ref} does not resolve`);
  });
  // The schemas, closed: an object that names its properties holds no others,
  // unless it says so itself.
  const closed = (v) => {
    if (Array.isArray(v)) return v.map(closed);
    if (!v || typeof v !== 'object') return v;
    const o = {};
    for (const [k, x] of Object.entries(v)) {
      if (k === 'discriminator') continue;
      o[k] = k === '$ref' && typeof x === 'string' ? `cloud${x}` : closed(x);
    }
    if (o.properties && !('additionalProperties' in o)) o.additionalProperties = false;
    return o;
  };
  const strictly = new Ajv2020({ allErrors: true, strict: false });
  addFormats(strictly);
  const schemas = cloud.components?.schemas ?? {};
  let compiled = true;
  try {
    strictly.addSchema({ $id: 'cloud', components: { schemas: Object.fromEntries(Object.entries(schemas).map(([k, s]) => [k, closed(s)])) } });
    for (const name of Object.keys(schemas)) strictly.getSchema(`cloud#/components/schemas/${name}`);
  } catch (e) {
    compiled = false;
    problem(cloudFile, `the schemas do not compile: ${e.message}`);
  }
  const fits = (name, doc) => {
    const validate = strictly.getSchema(`cloud#/components/schemas/${name}`);
    return validate(doc) ? null : strictly.errorsText(validate.errors, { dataVar: 'example' });
  };
  // The bodies of the calls.
  const bodies = new Set();
  const body = (where, content) => {
    for (const [type, media] of Object.entries(content ?? {})) {
      const ref = media?.schema?.$ref;
      if (typeof ref !== 'string' || !ref.startsWith('#/components/schemas/')) problem(cloudFile, `${where} (${type}): the body must be a $ref to a component schema`);
      else bodies.add(ref.slice('#/components/schemas/'.length));
    }
  };
  let calls = 0;
  for (const [path, item] of Object.entries(cloud.paths ?? {})) {
    for (const [method, op] of Object.entries(item ?? {})) {
      if (!['get', 'put', 'post', 'delete', 'patch'].includes(method)) continue;
      calls++;
      const where = `${method.toUpperCase()} ${path}`;
      if (!op.operationId) problem(cloudFile, `${where}: no operationId`);
      body(`${where} request`, op.requestBody?.content);
      if (!op.responses || !Object.keys(op.responses).length) problem(cloudFile, `${where}: no responses`);
      for (const [status, r] of Object.entries(op.responses ?? {})) {
        const response = typeof r?.$ref === 'string' ? at(r.$ref.slice(1)) : r;
        if (!response?.description) problem(cloudFile, `${where} ${status}: no description`);
        body(`${where} ${status}`, response?.content);
      }
    }
  }
  // The examples.
  const cloudExamples = [];
  for (const file of compiled ? walkFiles(join(contracts, 'remote-link', 'examples')) : []) {
    const what = basename(file).split('.').at(-2);
    if (!file.endsWith('.json') || !what || !(what in schemas)) {
      problem(file, 'name must end in .<Schema>.json, with <Schema> a component schema of contracts/remote-link/openapi.yaml');
      continue;
    }
    let doc;
    try {
      doc = load(file);
    } catch (e) {
      problem(file, `cannot be read: ${e.message}`);
      continue;
    }
    const wrong = fits(what, doc);
    if (wrong) problem(file, wrong);
    else cloudExamples.push({ file, what, doc });
  }
  cloudCount = cloudExamples.length;
  for (const name of compiled ? bodies : []) {
    const mine = cloudExamples.filter((e) => e.what === name);
    if (!mine.length) problem(cloudFile, `components/schemas/${name}: a body of a call with no example in contracts/remote-link/examples`);
    for (const alt of schemas[name]?.oneOf ?? []) {
      const altName = String(alt.$ref ?? '').split('/').at(-1);
      if (altName in schemas && !mine.some((e) => !fits(altName, e.doc))) problem(cloudFile, `components/schemas/${name}: no example of ${altName}`);
    }
  }
  for (const code of schemas.Error?.properties?.error?.properties?.code?.enum ?? [])
    if (!cloudExamples.some((e) => e.what === 'Error' && e.doc.error.code === code)) problem(cloudFile, `components/schemas/Error: no example of the code ${code}`);

  // Signatures. A public key from its raw bytes in base64url: the 97-byte
  // P-384 point, or an ML-DSA key as FIPS 204 encodes it.
  const SPKI = {
    ES384: ['3076301006072a8648ce3d020106052b81040022036200', 97],
    'ML-DSA-65': ['308207b2300b0609608648016503040312038207a100', 1952],
    'ML-DSA-87': ['30820a32300b060960864801650304031303820a2100', 2592],
  };
  const publicKey = (alg, text) => {
    const [prefix, len] = SPKI[alg] ?? [];
    const raw = Buffer.from(String(text), 'base64url');
    if (!prefix || raw.length !== len) throw new Error(`not an ${alg} public key`);
    return createPublicKey({ key: Buffer.concat([Buffer.from(prefix, 'hex'), raw]), format: 'der', type: 'spki' });
  };
  let mlDsa = true;
  try {
    publicKey('ML-DSA-65', Buffer.alloc(1952).toString('base64url'));
  } catch {
    mlDsa = false;
  }
  if (!mlDsa) console.log(`Contract check: this Node.js (${process.version}) has no ML-DSA: the examples' ML-DSA signatures are not checked`);
  // Whether a signature verifies; an ML-DSA one counts as checked where Node cannot.
  const verifies = (alg, key, data, sig) => {
    if (alg === 'ES384') return verifySignature('sha384', Buffer.from(data), { key: publicKey(alg, key), dsaEncoding: 'ieee-p1363' }, sig);
    if (!mlDsa) return true;
    return verifySignature(null, Buffer.from(data), publicKey(alg, key), sig);
  };
  const sha256 = (data) => createHash('sha256').update(data).digest();
  const length = (b) => {
    const l = Buffer.alloc(4);
    l.writeUInt32BE(b.length);
    return l;
  };
  const thumbprintOf = (pair) => {
    const ec = Buffer.from(pair.ec, 'base64url');
    const ml = Buffer.from(pair.ml, 'base64url');
    return sha256(Buffer.concat([Buffer.from('homesm-key-pair-v1\n'), length(ec), ec, length(ml), ml])).toString('base64url');
  };
  for (const { file, what, doc } of cloudExamples) {
    if (what !== 'SignedRequest') continue;
    try {
      const thumbprint = thumbprintOf(doc.key.public_key);
      if (thumbprint !== doc.key.thumbprint) problem(file, `the pair's thumbprint is ${thumbprint}`);
      const h = doc.headers;
      const withBody = doc.body !== undefined;
      const components = withBody ? '("@method" "@target-uri" "content-digest" "content-type")' : '("@method" "@target-uri")';
      const input = /^sig1=(\(.*\);created=[0-9]+;keyid="([A-Za-z0-9_-]{43})";nonce="[A-Za-z0-9_-]{16,64}"), sig2=(.*)$/.exec(h['signature-input']);
      if (!input) problem(file, 'signature-input is not of the profile');
      else {
        if (input[3] !== input[1]) problem(file, 'sig1 and sig2 do not cover the same');
        if (!input[1].startsWith(`${components};`)) problem(file, `the covered components must be ${components}`);
        if (input[2] !== thumbprint) problem(file, 'keyid is not the thumbprint of the pair');
      }
      if (withBody) {
        const digest = `sha-256=:${sha256(doc.body).toString('base64')}:`;
        if (h['content-digest'] !== digest) problem(file, `content-digest must be ${digest}`);
        if (h['content-type'] !== 'application/json') problem(file, 'content-type must be application/json');
      } else if ('content-digest' in h || 'content-type' in h) problem(file, 'a request without a body has no content-digest and no content-type');
      const lines = [`"@method": ${doc.method}`, `"@target-uri": ${doc.target_uri}`];
      if (withBody) lines.push(`"content-digest": ${h['content-digest']}`, `"content-type": ${h['content-type']}`);
      lines.push(`"@signature-params": ${input?.[1]}`);
      if (lines.join('\n') !== doc.base) problem(file, 'base is not the signature base of the request');
      const sig = /^sig1=:([A-Za-z0-9+/]+={0,2}):, sig2=:([A-Za-z0-9+/]+={0,2}):$/.exec(h.signature);
      if (!sig) problem(file, 'signature is not sig1 and sig2');
      else {
        if (!verifies('ES384', doc.key.public_key.ec, doc.base, Buffer.from(sig[1], 'base64'))) problem(file, 'sig1 does not verify');
        if (!verifies('ML-DSA-65', doc.key.public_key.ml, doc.base, Buffer.from(sig[2], 'base64'))) problem(file, 'sig2 does not verify');
      }
    } catch (e) {
      problem(file, `the signature cannot be checked: ${e.message}`);
    }
  }
  // The list of keys: its payload is the plain example, and one signature of
  // each algorithm verifies by a root key of the examples.
  const rootKeys = examples.filter((e) => e.what === 'service-root-keys').flatMap((e) => e.doc.keys);
  const listed = [];
  const listIssuers = [];
  for (const { file, what, doc } of cloudExamples) {
    if (what !== 'KeyList') continue;
    try {
      const payload = Buffer.from(doc.payload, 'base64url');
      const plain = JSON.parse(payload.toString('utf8'));
      if (!check('service-keys', `${file} (payload)`, plain)) continue;
      if (!examples.some((e) => e.what === 'service-keys' && JSON.stringify(e.doc) === JSON.stringify(plain))) problem(file, 'payload is none of the service-keys examples');
      const statement = `homesm-service-keys-v1\n${createHash('sha512').update(payload).digest('hex')}\n`;
      for (const alg of ['ES384', 'ML-DSA-87']) {
        const ok = doc.signatures.some((s) => {
          const root = rootKeys.find((k) => k.kid === s.kid && k.alg === alg);
          return root && s.alg === alg && verifies(alg, root.public_key, statement, Buffer.from(s.sig, 'base64url'));
        });
        if (!ok) problem(file, `no ${alg} signature verifies by a root key of the examples`);
      }
      listed.push(...plain.keys);
      listIssuers.push(plain.iss);
    } catch (e) {
      problem(file, `the list cannot be checked: ${e.message}`);
    }
  }
  // A JWS of two signatures, by keys of the list of `use`, of type `typ`:
  // its two headers and its payload.
  const jwsOf = (file, jws, typ, use) => {
    const headers = jws.signatures.map((s) => JSON.parse(Buffer.from(s.protected, 'base64url').toString('utf8')));
    if (JSON.stringify(headers.map((h) => h.alg)) !== '["ES384","ML-DSA-87"]') problem(file, 'the signatures must be ES384 then ML-DSA-87');
    jws.signatures.forEach((s, i) => {
      const h = headers[i];
      if (h.typ !== typ) problem(file, `typ must be ${typ}`);
      const k = listed.find((k) => k.kid === h.kid && k.alg === h.alg && k.use === use);
      if (!k) problem(file, `${h.kid} is no ${use} key of the example of the list`);
      else if (!verifies(h.alg, k.public_key, `${s.protected}.${jws.payload}`, Buffer.from(s.signature, 'base64url'))) problem(file, `the ${h.alg} signature does not verify`);
      if (`${s.protected}.${jws.payload}`.length > 4096) problem(file, `what the ${h.alg} key signs is more than 4096 bytes`);
    });
    if (JSON.stringify(jws).length > 16384) problem(file, 'the document is more than 16 KiB written out');
    return { headers, payload: JSON.parse(Buffer.from(jws.payload, 'base64url').toString('utf8')) };
  };
  // What the token's schema cannot say: a token's times agree with each other
  // (exp after iat and at most 4 days after it; in grace, not after grace_until).
  const licenceRules = (file, claims) => {
    if (!(claims.exp > claims.iat)) problem(file, 'exp must be after iat');
    else if (claims.exp - claims.iat > 4 * 86400) problem(file, 'exp must be at most 4 days after iat');
    if (claims.licence.state === 'grace' && claims.exp > claims.licence.grace_until) problem(file, 'in grace, exp must not be after grace_until');
  };
  for (const { file, what, doc } of examples) if (what === 'licence') licenceRules(file, doc.claims);
  // Licence tokens in the examples: signed by licence keys of the list's example,
  // with headers and claims that fit the token's schema.
  const tokens = [
    ...cloudExamples.filter((e) => e.doc.token && typeof e.doc.token === 'object'),
    ...examples.filter((e) => e.what === 'tunnel' && e.doc.type === 'token'),
  ];
  for (const { file, doc } of tokens) {
    try {
      const { headers, payload } = jwsOf(`${file} (token)`, doc.token, 'homesm-licence+jwt', 'licence');
      if (!check('licence-token', `${file} (token)`, { headers, claims: payload })) continue;
      licenceRules(`${file} (token)`, payload);
    } catch (e) {
      problem(file, `the token cannot be checked: ${e.message}`);
    }
  }
  // The signed services answer: by answers keys, its payload the plain example.
  for (const { file, what, doc } of cloudExamples) {
    if (what !== 'SignedServices') continue;
    try {
      const { payload } = jwsOf(file, doc, 'homesm-services+jwt', 'answers');
      if (!cloudExamples.some((e) => e.what === 'ServicesClaims' && JSON.stringify(e.doc) === JSON.stringify(payload))) problem(file, 'payload is none of the ServicesClaims examples');
      const wrong = fits('ServicesClaims', payload);
      if (wrong) problem(file, wrong);
      if (!(payload.exp > payload.iat && payload.exp - payload.iat <= 6 * 3600)) problem(file, 'exp must be after iat and at most 6 hours after it');
      // The list of keys is the same issuer's; the home's host is the name
      // of the licence the answer is for; each relay's ec is its pair's.
      if (!listIssuers.every((iss) => iss === payload.iss)) problem(file, 'the list of keys names another issuer than the answer');
      const names = examples.filter((e) => e.what === 'licence' && e.doc.claims.sub === payload.sub).map((e) => e.doc.claims.name);
      if (!names.some((name) => payload.host.startsWith(`${name}.`))) problem(file, 'host is not the name of the licence under a domain');
      const pairs = [...cloudExamples, ...examples].map((e) => e.doc.public_key ?? e.doc.key).filter((k) => k && typeof k === 'object' && k.ec && k.ml);
      for (const relay of payload.relays) {
        const pair = pairs.find((k) => thumbprintOf(k) === relay.key);
        if (pair && pair.ec !== relay.ec) problem(file, `relay ${relay.id}: ec is not the P-384 half of the pair its key names`);
      }
    } catch (e) {
      problem(file, `the answer cannot be checked: ${e.message}`);
    }
  }
  // The tunnel's proofs: made for the exporter value of the examples (the bytes
  // 0 to 31), the hello's by the home and the proof's by relay a, between the two.
  const hello = examples.find((e) => e.what === 'tunnel' && e.doc.type === 'hello');
  const proof = examples.find((e) => e.what === 'tunnel' && e.doc.type === 'proof');
  if (hello && proof) {
    const exporter = Buffer.from([...Array(32).keys()]).toString('hex');
    const [home, relay] = [thumbprintOf(hello.doc.key), thumbprintOf(proof.doc.key)];
    for (const [{ file, doc }, role] of [[hello, 'home'], [proof, 'relay']]) {
      const statement = `homesm-tunnel-proof-v1\n${role}\n${home}\n${relay}\n${exporter}\n`;
      if (!verifies('ML-DSA-65', doc.key.ml, statement, Buffer.from(doc.proof, 'base64url'))) problem(file, 'the proof does not verify');
    }
  } else problem(join(contracts, 'examples', 'remote-access'), 'no example of hello or of proof');
  // The service root's keys programs are built with: no test key, no example's key.
  const rootKeysFile = join(contracts, 'keys', 'service-root-keys.json');
  if (existsSync(rootKeysFile)) {
    const doc = load(rootKeysFile);
    if (check('service-root-keys', rootKeysFile, doc)) {
      for (const k of doc.keys) {
        if (/^root-(ec|ml)-test-/.test(k.kid)) problem(rootKeysFile, `${k.kid} is a test key`);
        if (rootKeys.some((e) => e.public_key === k.public_key)) problem(rootKeysFile, `${k.kid} is an example's key`);
      }
      if (doc.keys.length && !['ES384', 'ML-DSA-87'].every((alg) => doc.keys.some((k) => k.alg === alg))) problem(rootKeysFile, 'holds keys but not of both algorithms');
    }
  } else problem(rootKeysFile, 'is missing');
  if (!calls) problem(cloudFile, 'has no calls');
} else problem(cloudFile, 'is missing');

if (problems.length) {
  console.error(`Contract check: ${problems.length} problem(s)`);
  for (const p of problems) console.error(`  ${p}`);
  process.exit(1);
}
console.log(
  `Contract check: ${validators.size} schemas, ${caps.size} capabilities, ${kinds.size} kinds, ${units.size} units, ${toolCount} MCP tools, ${examples.length} examples, ${cloudCount} Remote Link examples: OK`,
);
