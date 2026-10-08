import { describe, expect, it } from 'vitest';
import { parseKey, stripKey } from './controlkey';

const KEY = '0123456789abcdef'.repeat(4);

describe('parseKey', () => {
  it('reads the key from a viewer link', () => {
    expect(parseKey(`http://192.168.1.10:7800/#ck=${KEY}`)).toBe(KEY);
    expect(parseKey(`https://share.example.com/view?stats#x=1&ck=${KEY}`)).toBe(KEY);
  });

  it('accepts a bare key, any case, with whitespace', () => {
    expect(parseKey(`  ${KEY.toUpperCase()}\n`)).toBe(KEY);
  });

  it('rejects anything else', () => {
    expect(parseKey('http://192.168.1.10:7800/')).toBeUndefined();
    expect(parseKey(`http://h/#ck=${KEY.slice(1)}`)).toBeUndefined();
    expect(parseKey(`http://h/#ck=${KEY}0`)).toBeUndefined();
    expect(parseKey(`http://h/#ck=${'g'.repeat(64)}`)).toBeUndefined();
    expect(parseKey(`http://h/?ck=${KEY}`)).toBeUndefined();
    expect(parseKey('')).toBeUndefined();
  });
});

describe('stripKey', () => {
  it('removes only the key', () => {
    expect(stripKey(`#ck=${KEY}`)).toBe('');
    expect(stripKey(`#a=1&ck=${KEY}`)).toBe('#a=1');
    expect(stripKey('')).toBe('');
  });
});
