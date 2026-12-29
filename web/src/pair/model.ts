/** The digits of what was typed: codes get pasted with spaces in them. */
export function cleanCode(typed: string): string {
  return typed.replace(/\D/g, '').slice(0, 6);
}

/** A starting name for this device; the owner can change it. */
export function deviceName(userAgent: string): string {
  const known: [RegExp, string][] = [
    [/iPhone/, 'iPhone'],
    [/iPad/, 'iPad'],
    [/Android.*Mobile/, 'Android phone'],
    [/Android/, 'Android tablet'],
    [/Windows/, 'Windows PC'],
    [/Macintosh/, 'Mac'],
    [/Linux/, 'Linux PC'],
  ];
  return known.find(([pattern]) => pattern.test(userAgent))?.[1] ?? 'Browser';
}

/** "123456" as "123 456", easier to read across a room. */
export function spaced(code: string): string {
  return `${code.slice(0, 3)} ${code.slice(3)}`;
}
