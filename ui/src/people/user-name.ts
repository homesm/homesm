// The user name offered for a person's name: small letters without accents, a
// dot for whatever is between them.
export function userFromName(name: string): string {
  const base = name
    .normalize('NFKD')
    .replace(/[̀-ͯ]/g, '')
    .toLowerCase()
    .replace(/[^a-z0-9._-]+/g, '.')
    .replace(/^[._-]+|[._-]+$/g, '')
    .slice(0, 32);
  return base.length >= 2 ? base : '';
}
