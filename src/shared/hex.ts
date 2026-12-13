export function normalizeHex(text: string): string | null {
  let normalized = '';
  for (const group of text.split(',')) {
    for (const token of group.trim().split(/\s+/)) {
      const digits = token.replace(/^0x/i, '');
      if (digits.length % 2 !== 0 || !/^[0-9a-f]+$/i.test(digits)) return null;
      normalized += digits;
    }
  }
  return normalized;
}