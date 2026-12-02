/** A Markdown file imported as its text (tsup's `text` loader; a plugin in vitest.config.ts). */
declare module "*.md" {
  const text: string;
  export default text;
}
