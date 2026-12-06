import { expect, it } from 'vitest';
import { chordEvents, parseChord, readShortcuts } from './shortcuts';
it('accepts a single chord of physical keys',()=>{expect(parseChord('Ctrl + Shift + a')).toEqual(['ControlLeft','ShiftLeft','KeyA']);expect(parseChord('7')).toEqual(['Digit7']);});
it.each(['','Ctrl','Alt+Alt+A','A+B','Ctrl+Delete+Enter','Ctrl+','toString+X','F13','Ctrl+c;whoami'])('rejects %s',s=>expect(parseChord(s)).toBeUndefined());
it('unwinds without releasing physically held modifiers',()=>{expect(chordEvents(['ControlLeft','ShiftLeft','KeyA'],new Set(['ControlLeft'])).map(x=>[x.code,x.down])).toEqual([['ShiftLeft',true],['KeyA',true],['KeyA',false],['ShiftLeft',false]]);expect(chordEvents(['KeyA'],new Set(['KeyA']))).toEqual([]);});
it('filters and caps saved settings',()=>{expect(readShortcuts('["Ctrl+X",17,"Ctrl+X","Alt+Alt+A"]')).toEqual(['Ctrl+X']);expect(readShortcuts('[')).toContain('Alt+Tab');expect(readShortcuts(JSON.stringify(Array.from({length:10},(_,i)=>'F'+(i+1))))).toHaveLength(8);});
