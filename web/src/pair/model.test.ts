import { describe, expect, it } from 'vitest';
import { cleanCode, deviceName, spaced } from './model';

describe('pairing', () => {
  it('keeps six digits of whatever was typed', () => {
    expect(cleanCode(' 123 456 ')).toBe('123456');
    expect(cleanCode('12a34567')).toBe('123456');
    expect(cleanCode('')).toBe('');
  });

  it('names common devices', () => {
    expect(deviceName('Mozilla/5.0 (iPhone; CPU iPhone OS 19_0 like Mac OS X)')).toBe('iPhone');
    expect(deviceName('Mozilla/5.0 (Linux; Android 16; Pixel 10) Mobile Safari')).toBe('Android phone');
    expect(deviceName('Mozilla/5.0 (X11; Linux aarch64)')).toBe('Linux PC');
    expect(deviceName('curl/8')).toBe('Browser');
  });

  it('spaces the code for reading', () => {
    expect(spaced('012345')).toBe('012 345');
  });
});
