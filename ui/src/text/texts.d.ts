// The texts as the build splits them (scripts/texts.ts).
declare module 'virtual:homesm-texts' {
  /** Language codes with texts, English first. */
  export const languages: string[];
  /** The folder of the texts: <base><code>/<part>.json. */
  export const base: string;
  /** The first load's part. */
  export const main: string;
}
/** One or more texts (their keys joined by commas) in every language, each once. */
declare module 'virtual:homesm-texts/every/*' {
  const said: string[];
  export default said;
}
