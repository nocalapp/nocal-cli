/**
 * A Commander option parser for a flag you can repeat, such as `--link` or
 * `-F`: each use adds its value to the list.
 */
export function collect(value: string, previous: string[] = []): string[] {
  return [...previous, value];
}
