// The core's file of a period's hours (`GET /energy/export`) as a demo's visitor sees the page beside it: its
// devices' names in their language, its money in their currency. The page offers it as a link, which no door
// of requests stands before (demo/door.ts), so the click is taken here. Loaded only where one of them differs.

/** What stands in a column, by its name in the file's first line. */
export type Columns = Record<string, (cell: string) => string>;

const cell = (s: string) => (/[",\r\n]/.test(s) ? `"${s.replaceAll('"', '""')}"` : s);

/** The file with each cell of `columns` turned. */
export function turned(csv: string, columns: Columns): string {
  let names: string[] | undefined;
  // A cell is in quotes, a quote in it written twice, or has none of its own.
  return csv.replace(/(?:"(?:[^"]|"")*"|[^"\r\n])+/g, (row) => {
    const cells = [...row.matchAll(/(?:^|,)(?:"((?:[^"]|"")*)"|([^,]*))/g)].map((m) => m[1]?.replaceAll('""', '"') ?? m[2] ?? '');
    if (!names) {
      names = cells;
      return row;
    }
    return cells.map((c, i) => cell(columns[names![i]!]?.(c) ?? c)).join(',');
  });
}

/** Takes the clicks on the file's link from now on; one that fails is the browser's own, as without a demo. */
export function takeFile(columns: Columns) {
  addEventListener(
    'click',
    (e) => {
      const a = (e.target as Element | null)?.closest?.<HTMLAnchorElement>('a[href*="/energy/export?"]');
      if (!a) return;
      e.preventDefault();
      void (async () => {
        try {
          const r = await fetch(a.href, { credentials: 'same-origin' });
          if (!r.ok) throw new Error(String(r.status));
          const name = /filename="([^"]+)"/.exec(r.headers.get('content-disposition') ?? '')?.[1] ?? 'energy.csv';
          const link = Object.assign(document.createElement('a'), { href: URL.createObjectURL(new Blob([turned(await r.text(), columns)], { type: 'text/csv;charset=utf-8' })), download: name });
          link.click();
          setTimeout(() => URL.revokeObjectURL(link.href), 10_000);
        } catch {
          location.assign(a.href);
        }
      })();
    },
    { capture: true },
  );
}
