import { describe, expect, it } from 'vitest';
import { nearbyIndex } from './viewState';

describe('nearbyIndex', () => {
  it('tracks the same identity when metadata changes the order', () => {
    expect(nearbyIndex([20, 30, 10], (id) => id === 10, 0)).toBe(2);
  });

  it('uses the previous position when the item was removed or merged away', () => {
    expect(nearbyIndex([20, 30, 40], (id) => id === 10, 1)).toBe(1);
    expect(nearbyIndex([20], (id) => id === 10, 4)).toBe(0);
    expect(nearbyIndex([], () => false, 4)).toBe(-1);
  });
});
