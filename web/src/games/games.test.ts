import { describe, expect, it } from 'vitest';
import type { GameCard } from '../api/generated/GameCard';
import { consoles, view } from './model';

const game = (id: number, console: string, name: string, last_played: number | null = null): GameCard => ({
  id, title: `G${id}`, sort_title: `g${id}`, detail: null, console, console_name: name, added_at: 0, last_played,
});
const games = [game(1, 'other', 'Other'), game(2, 'snes', 'Super Nintendo', 5), game(3, 'gba', 'Game Boy Advance', 9), game(4, 'snes', 'Super Nintendo')];

describe('games', () => {
  it('lists each console once, unsettled games last', () => {
    expect(consoles(games).map((c) => c.key)).toEqual(['gba', 'snes', 'other']);
  });

  it('shows a console, everything, or the latest played first', () => {
    expect(view(games, 'snes').map((g) => g.id)).toEqual([2, 4]);
    expect(view(games, 'all')).toHaveLength(4);
    expect(view(games, 'recent').map((g) => g.id)).toEqual([3, 2]);
  });
});
