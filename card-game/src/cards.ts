import { randomInt } from "node:crypto";
import { blackOnWhite, redOnWhite } from "./colors.js";

export const RANKS = ["A", "2", "3", "4", "5", "6", "7", "8", "9", "10", "J", "Q", "K"] as const;
export const SUITS = ["S", "H", "D", "C"] as const;

export type Rank = (typeof RANKS)[number];
export type Suit = (typeof SUITS)[number];

export interface Card {
  rank: Rank;
  suit: Suit;
}

const SUIT_SYMBOLS: Record<Suit, string> = { S: "♠", H: "♥", D: "♦", C: "♣" };
const SUIT_NAMES: Record<Suit, string> = { S: "Spades", H: "Hearts", D: "Diamonds", C: "Clubs" };
const RANK_NAMES: Record<Rank, string> = {
  A: "Ace", "2": "Two", "3": "Three", "4": "Four", "5": "Five", "6": "Six", "7": "Seven",
  "8": "Eight", "9": "Nine", "10": "Ten", J: "Jack", Q: "Queen", K: "King",
};

export function newDeck(): Card[] {
  return SUITS.flatMap((suit) => RANKS.map((rank) => ({ rank, suit })));
}

// Fisher-Yates with a cryptographic RNG so the order is unbiased.
export function shuffle<T>(items: T[]): T[] {
  const out = [...items];
  for (let i = out.length - 1; i > 0; i--) {
    const j = randomInt(i + 1);
    [out[i], out[j]] = [out[j], out[i]];
  }
  return out;
}

export function sameCard(a: Card, b: Card): boolean {
  return a.rank === b.rank && a.suit === b.suit;
}

function colorize(card: Card, text: string): string {
  const red = card.suit === "H" || card.suit === "D";
  return red ? redOnWhite(text) : blackOnWhite(text);
}

/** Compact card like " A♠ ", styled as a tiny white card face. */
export function shortName(card: Card): string {
  return colorize(card, ` ${card.rank}${SUIT_SYMBOLS[card.suit]} `);
}

// Card face is a 13x11 grid inside the border. Row 0 and row 10 hold the
// corner indices; pips sit in rows 1-9 in a left/centre/right column.
const FACE_WIDTH = 13;
const FACE_HEIGHT = 11;
const L = 3, C = 6, R = 9;

type Pip = [row: number, col: number];

const PIP_LAYOUTS: Partial<Record<Rank, Pip[]>> = {
  A: [[5, C]],
  "2": [[1, C], [9, C]],
  "3": [[1, C], [5, C], [9, C]],
  "4": [[1, L], [1, R], [9, L], [9, R]],
  "5": [[1, L], [1, R], [5, C], [9, L], [9, R]],
  "6": [[1, L], [1, R], [5, L], [5, R], [9, L], [9, R]],
  "7": [[1, L], [1, R], [3, C], [5, L], [5, R], [9, L], [9, R]],
  "8": [[1, L], [1, R], [3, C], [5, L], [5, R], [7, C], [9, L], [9, R]],
  "9": [[1, L], [1, R], [4, L], [4, R], [5, C], [6, L], [6, R], [9, L], [9, R]],
  "10": [[1, L], [1, R], [2, C], [4, L], [4, R], [6, L], [6, R], [8, C], [9, L], [9, R]],
};

// Each portrait is 9 rows of exactly FACE_WIDTH characters.
const PORTRAITS: Partial<Record<Rank, string[]>> = {
  K: [
    "   @  @  @   ",
    "  /\\_/^\\_/\\  ",
    "  |=======|  ",
    "  | o   o |  ",
    "  |   >   |  ",
    "  \\ \\___/ /  ",
    "  /\\vvvvv/\\  ",
    " / |vvvvv| \\ ",
    "/  | @ @ |  \\",
  ],
  Q: [
    "    .@^@.    ",
    "   (~~~~~)   ",
    "  (| o o |)  ",
    "  ((  >  ))  ",
    "  (( \\_/ ))  ",
    "  ))\\___/((  ",
    "  ( /=@=\\ )  ",
    "   /  @  \\   ",
    "  /_______\\  ",
  ],
  J: [
    "       //    ",
    "   ___//_    ",
    "  /_____@\\   ",
    "   | o o |   ",
    "   |  >  |   ",
    "   | --- |   ",
    "    \\___/    ",
    "   /|=@=|\\   ",
    "  / |   | \\  ",
  ],
};

/** Renders the full card as multi-line ASCII art. */
export function drawCard(card: Card, indent = "    "): string {
  const sym = SUIT_SYMBOLS[card.suit];
  const grid = Array.from({ length: FACE_HEIGHT }, () => Array<string>(FACE_WIDTH).fill(" "));

  const pips = PIP_LAYOUTS[card.rank];
  if (pips) {
    for (const [row, col] of pips) grid[row][col] = sym;
  } else {
    // Face cards: an ASCII portrait filling the pip area, "@" marks the suit.
    PORTRAITS[card.rank]!.forEach((line, i) => {
      grid[1 + i] = [...line.replaceAll("@", sym)];
    });
  }

  const index = `${card.rank}${sym}`;
  const top = index.padEnd(FACE_WIDTH);
  const bottom = index.padStart(FACE_WIDTH);
  const rows = [top, ...grid.slice(1, -1).map((r) => r.join("")), bottom];

  const lines = [
    `┌${"─".repeat(FACE_WIDTH + 2)}┐`,
    ...rows.map((r) => `│ ${r} │`),
    `└${"─".repeat(FACE_WIDTH + 2)}┘`,
  ];
  return lines.map((line) => indent + colorize(card, line)).join("\n");
}

export function longName(card: Card): string {
  return `${RANK_NAMES[card.rank]} of ${SUIT_NAMES[card.suit]}`;
}

const RANK_ALIASES: Record<string, Rank> = {
  a: "A", ace: "A", "1": "A",
  "2": "2", two: "2", "3": "3", three: "3", "4": "4", four: "4", "5": "5", five: "5",
  "6": "6", six: "6", "7": "7", seven: "7", "8": "8", eight: "8", "9": "9", nine: "9",
  "10": "10", t: "10", ten: "10",
  j: "J", jack: "J", q: "Q", queen: "Q", k: "K", king: "K",
};

const SUIT_ALIASES: Record<string, Suit> = {
  s: "S", spade: "S", spades: "S", "♠": "S",
  h: "H", heart: "H", hearts: "H", "♥": "H",
  d: "D", diamond: "D", diamonds: "D", "♦": "D",
  c: "C", club: "C", clubs: "C", "♣": "C",
};

/**
 * Accepts shorthand like "AS", "10h", "qd", "T c", "7♣" and long forms like
 * "queen of hearts". Returns null if the input isn't a recognisable card.
 */
export function parseCard(input: string): Card | null {
  const text = input.trim().toLowerCase().replace(/\s+of\s+/, " ");

  const long = text.match(/^(\S+)\s+(\S+)$/);
  if (long) {
    const rank = RANK_ALIASES[long[1]];
    const suit = SUIT_ALIASES[long[2]];
    if (rank && suit) return { rank, suit };
  }

  const short = text.replace(/\s+/g, "").match(/^(10|[a2-9tjqk1])(.+)$/u);
  if (short) {
    const rank = RANK_ALIASES[short[1]];
    const suit = SUIT_ALIASES[short[2]];
    if (rank && suit) return { rank, suit };
  }

  return null;
}
