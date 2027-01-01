import { mkdirSync, writeFileSync } from 'node:fs';
import { relative } from 'node:path';
import { defineConfig, type Plugin } from 'vite';
import { csp } from './scripts/csp';
import { texts } from './scripts/texts';

// The HomeSM core that `npm run dev` and `npm run preview` forward /api and
// /ws to. Only the development tools use it.
const core = process.env.HOMESM_URL ?? 'http://127.0.0.1:8080';
const coreOrigin = new URL(core).origin;
// The core refuses writes whose Origin is another site. Through this proxy the
// browser's origin is localhost, so the forwarded request carries the core's
// own origin, as it would when the core serves the UI itself.
type ProxyServer = { on(event: string, fn: (req: { setHeader(name: string, value: string): void }) => void): void };
const sameOrigin = (proxy: ProxyServer) => {
  proxy.on('proxyReq', (req) => req.setHeader('origin', coreOrigin));
  proxy.on('proxyReqWs', (req) => req.setHeader('origin', coreOrigin));
};
const proxy = {
  // `ws` too: another home's event connection is under /api (Multihome).
  '/api': { target: core, ws: true, changeOrigin: true, configure: sameOrigin },
  '/ws': { target: core, ws: true, changeOrigin: true, configure: sameOrigin },
};

// The content security policy (scripts/csp.ts). The meta tag keeps it whoever
// serves the files.

function contentSecurityPolicy(): Plugin {
  return {
    name: 'homesm-csp',
    apply: 'build',
    transformIndexHtml: () => [
      { tag: 'meta', attrs: { 'http-equiv': 'Content-Security-Policy', content: csp }, injectTo: 'head-prepend' },
    ],
  };
}

// Which chunks hold chat's own code (src/chat/), for the size report: chat's part is measured on
// its own, and the first load must hold none of it (docs/development/ui.md, "Chat"). Written
// beside the build, never into dist/, which is what people install.
const CHAT_MODULE = /[\\/]src[\\/]chat[\\/]/;
function chatChunks(): Plugin {
  return {
    name: 'homesm-chat-chunks',
    apply: 'build',
    generateBundle(_options, bundle) {
      const chat: Record<string, string[]> = {};
      for (const c of Object.values(bundle)) {
        if (c.type !== 'chunk') continue;
        const mine = c.moduleIds.filter((id) => !id.startsWith('\0') && CHAT_MODULE.test(id)).map((id) => id.slice(id.search(CHAT_MODULE) + 1).replace(/\\/g, '/'));
        if (mine.length) chat[c.fileName] = mine;
      }
      mkdirSync('node_modules/.homesm', { recursive: true });
      writeFileSync('node_modules/.homesm/chat-chunks.json', JSON.stringify(chat, null, 1));
    },
  };
}

/**
 * Which modules of src/ each chunk holds, and the styles it brings, for the
 * size report (scripts/size-report.mjs): written beside node_modules' other
 * caches, never into dist/, so nothing more is shipped.
 */
const CHUNKS_FILE = 'node_modules/.cache/homesm/chunks.json';
function chunkModules(): Plugin {
  return {
    name: 'homesm-chunk-modules',
    apply: 'build',
    writeBundle(_options, bundle) {
      const out: Record<string, { modules: string[]; css: string[] }> = {};
      for (const c of Object.values(bundle)) {
        if (c.type !== 'chunk') continue;
        const meta = (c as { viteMetadata?: { importedCss?: Set<string> } }).viteMetadata;
        out[c.fileName] = {
          modules: c.moduleIds.filter((m) => !m.startsWith('\0')).map((m) => relative(process.cwd(), m).split('\\').join('/')),
          css: [...(meta?.importedCss ?? [])],
        };
      }
      mkdirSync('node_modules/.cache/homesm', { recursive: true });
      writeFileSync(CHUNKS_FILE, JSON.stringify(out));
    },
  };
}

export default defineConfig({
  plugins: [contentSecurityPolicy(), texts(), chatChunks(), chunkModules()],
  esbuild: { jsx: 'automatic', jsxImportSource: 'preact', legalComments: 'none' },
  build: {
    target: 'es2022',
    outDir: 'dist',
    assetsDir: 'assets',
    modulePreload: { polyfill: false },
    reportCompressedSize: false,
    sourcemap: false,
    chunkSizeWarningLimit: 400,
  },
  // The description editor reads the contract's schema from contracts/.
  server: { port: 5173, proxy, fs: { allow: ['.', '../contracts/schemas'] } },
  preview: { port: 4173, proxy },
});
