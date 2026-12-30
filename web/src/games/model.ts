import type { GameCard } from '../api/generated/GameCard';

export interface Console {
  key: string;
  name: string;
}

/** The consoles there are games for, by name, with the unsettled ones last. */
export function consoles(games: readonly GameCard[]): Console[] {
  const found = new Map(games.map((game) => [game.console, game.console_name]));
  return [...found]
    .map(([key, name]) => ({ key, name }))
    .sort((a, b) => Number(a.key === 'other') - Number(b.key === 'other') || a.name.localeCompare(b.name));
}

/** `shelf` is a console's key, "recent" or "all". */
export function view(games: readonly GameCard[], shelf: string): GameCard[] {
  if (shelf === 'recent') {
    return games.filter((g) => g.last_played !== null).sort((a, b) => b.last_played! - a.last_played!);
  }
  return shelf === 'all' ? [...games] : games.filter((g) => g.console === shelf);
}
