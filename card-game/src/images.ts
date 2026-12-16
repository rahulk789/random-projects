import { readFileSync } from "node:fs";
import { stdin, stdout } from "node:process";
import type { Card } from "./cards.js";

// Real card images via the kitty graphics protocol (kitty, Ghostty, WezTerm).
// CARD_IMAGES=0 forces the ASCII cards, CARD_IMAGES=1 forces images.

const ASSETS = new URL("../assets/cards/", import.meta.url);
const ESC = "\x1b";
const ASPECT = 420 / 610; // card image width / height in pixels

// Pixel size of one terminal cell; measured at startup, assumes 1:2 otherwise.
let cell = { w: 10, h: 20 };

export function imagesSupported(): boolean {
  const flag = process.env.CARD_IMAGES;
  if (flag === "0") return false;
  if (flag === "1") return true;
  if (!stdout.isTTY || process.env.TMUX) return false;
  return (
    process.env.TERM === "xterm-kitty" ||
    !!process.env.KITTY_WINDOW_ID ||
    process.env.TERM_PROGRAM === "ghostty" ||
    process.env.TERM_PROGRAM === "WezTerm"
  );
}

/**
 * Asks the terminal for its cell size in pixels (CSI 16 t) so images can be
 * sized to an exact number of rows and columns. Must run before readline owns
 * stdin, otherwise the reply would be read as typed input.
 */
export async function measureCells(): Promise<void> {
  if (!stdin.isTTY || !stdout.isTTY) return;

  stdin.setRawMode(true);
  stdin.resume();
  const reply = await new Promise<string>((resolve) => {
    let buf = "";
    const finish = () => {
      clearTimeout(timer);
      stdin.off("data", onData);
      resolve(buf);
    };
    const onData = (data: Buffer) => {
      buf += data.toString();
      if (/\x1b\[6;\d+;\d+t/.test(buf)) finish();
    };
    const timer = setTimeout(finish, 300);
    stdin.on("data", onData);
    stdout.write(`${ESC}[16t`);
  });
  stdin.setRawMode(false);
  stdin.pause();

  const match = reply.match(/\x1b\[6;(\d+);(\d+)t/);
  if (match && +match[1] > 0 && +match[2] > 0) cell = { h: +match[1], w: +match[2] };
}

/** Largest card size, in cells, that fits within the given box. */
export function fitCard(maxRows: number, maxCols: number): { rows: number; cols: number } {
  let rows = Math.max(1, Math.min(maxRows, 40));
  let cols = Math.round((rows * cell.h * ASPECT) / cell.w);
  if (cols > maxCols) {
    cols = Math.max(1, maxCols);
    rows = Math.max(1, Math.floor((cols * cell.w) / (ASPECT * cell.h)));
  }
  return { rows, cols };
}

/**
 * Escape sequence that draws the card image at the cursor, scaled to the
 * given cell box. q=2 stops the terminal replying on stdin, which would
 * otherwise show up as typed input.
 */
export function cardImage(card: Card, size: { rows: number; cols: number }): string {
  const png = readFileSync(new URL(`${card.rank}${card.suit}.png`, ASSETS)).toString("base64");
  const chunks = png.match(/.{1,4096}/g) ?? [];

  return chunks
    .map((chunk, i) => {
      const more = i < chunks.length - 1 ? 1 : 0;
      const keys = i === 0 ? `a=T,f=100,q=2,C=1,c=${size.cols},r=${size.rows},m=${more}` : `m=${more}`;
      return `${ESC}_G${keys};${chunk}${ESC}\\`;
    })
    .join("");
}

/** Escape sequence that removes every image from the screen. */
export function clearImages(): string {
  return `${ESC}_Ga=d,d=A,q=2${ESC}\\`;
}
