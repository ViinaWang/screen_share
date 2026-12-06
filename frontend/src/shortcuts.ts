/** A shortcut is one simultaneous chord, never a macro or typed command. */
export const modifiers = ['ControlLeft','AltLeft','ShiftLeft','MetaLeft'] as const;
const modNames: Record<string, string> = { Ctrl:'ControlLeft', Alt:'AltLeft', Shift:'ShiftLeft', Meta:'MetaLeft' };
const keys = /^(?:Key[A-Z]|Digit\d|F(?:[1-9]|1[0-2])|Arrow(?:Up|Down|Left|Right)|Home|End|PageUp|PageDown|Tab|Escape|Backspace|Delete|Insert|Enter|Space)$/;
export function parseChord(raw: string): string[] | undefined {
  if (raw.length > 64) return;
  const bits = raw.trim().split('+').map(s => s.trim());
  if (!bits.length || bits.length > 5) return;
  const end = bits.pop()!;
  const key = /^[a-z]$/i.test(end) ? 'Key' + end.toUpperCase() : /^\d$/.test(end) ? 'Digit' + end : end;
  if (!keys.test(key)) return;
  const mods = bits.map(b => Object.hasOwn(modNames,b) ? modNames[b] : '');
  if (mods.some(v=>!v) || new Set(mods).size !== mods.length) return;
  return [...mods, key];
}
export function readShortcuts(raw: string | null): string[] {
  try {
    const v: unknown = JSON.parse(raw ?? 'null');
    if (Array.isArray(v)) return [...new Set(v.filter((s): s is string => typeof s === 'string' && !!parseChord(s)))].slice(0,8);
  } catch { /* old/malformed state */ }
  return ['Ctrl+C','Ctrl+V','Alt+Tab'];
}
export function chordEvents(codes: readonly string[], held: ReadonlySet<string>) {
  const key = codes.at(-1);
  if (!key || held.has(key)) return [];
  const fresh = codes.filter(code=>!held.has(code));
  return [...fresh.map(code=>({k:'key' as const,code,down:true})),
    ...fresh.reverse().map(code=>({k:'key' as const,code,down:false}))];
}
