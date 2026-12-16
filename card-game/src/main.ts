import { createInterface, type Interface } from "node:readline";
import { stdin, stdout } from "node:process";
import { stripVTControlCharacters } from "node:util";
import { bold, cyan, dim, green, key, magenta, red, yellow } from "./colors.js";
import { type Card, drawCard, longName, newDeck, parseCard, sameCard, shortName, shuffle } from "./cards.js";
import { cardImage, clearImages, fitCard, imagesSupported, measureCells } from "./images.js";

const showImages = imagesSupported();
const tty = stdout.isTTY === true;

// ───────────────────────── Screen layout ─────────────────────────
//
// Every screen is described as data and painted from scratch, centred both
// ways. When the terminal is resized the current screen is simply repainted.

type Line = string | { card: Card };

interface Screen {
  /** Centred block at the top; always shown in full. */
  head: Line[];
  /** History under the head (test answers); oldest lines drop off when space runs out. */
  log?: string[];
  /** Input prompt on the last line; omitted for the final screen. */
  prompt?: string;
}

let current: Screen | null = null;
let rl: Interface;

const width = (text: string) => [...stripVTControlCharacters(text)].length;
const at = (row: number, col: number) => `\x1b[${row};${col}H`;
const leftPad = (w: number) => Math.max(0, Math.floor(((stdout.columns ?? 80) - w) / 2));

function paint(): void {
  const screen = current;
  if (!screen) return;

  // Without images, the card becomes its ASCII drawing.
  const head = screen.head.flatMap((line) =>
    typeof line === "string" || showImages ? [line] : drawCard(line.card, "").split("\n"),
  );

  if (!tty) {
    for (const line of [...head, ...(screen.log ?? [])]) if (typeof line === "string") console.log(line);
    if (screen.prompt !== undefined) {
      rl.setPrompt(screen.prompt);
      rl.prompt();
    }
    return;
  }

  const rows = stdout.rows;
  const cols = stdout.columns;
  const promptRows = screen.prompt === undefined ? 0 : 1;
  const textRows = head.filter((line) => typeof line === "string").length;
  const hasImage = head.some((line) => typeof line !== "string");

  // The image gets whatever height the text leaves, with a one-row margin.
  const image = fitCard(Math.max(3, rows - textRows - promptRows - 2), cols - 4);
  const headRows = textRows + (hasImage ? image.rows : 0);

  const logRoom = Math.max(0, rows - headRows - promptRows - 1);
  const log = logRoom > 0 ? (screen.log ?? []).slice(-logRoom) : [];

  // Log and prompt share one left edge so the answers line up; on the test
  // screen the prompt also leaves room for the typed answer.
  const typingRoom = screen.log ? 20 : 2;
  const blockWidth = Math.max(0, ...log.map(width), width(screen.prompt ?? "") + typingRoom);
  const blockPad = leftPad(blockWidth) + 1;

  let row = Math.max(1, Math.floor((rows - (headRows + log.length + promptRows)) / 2) + 1);
  let out = (showImages ? clearImages() : "") + "\x1b[2J";

  for (const line of head) {
    if (typeof line === "string") {
      out += at(row++, leftPad(width(line)) + 1) + line;
    } else {
      out += at(row, leftPad(image.cols) + 1) + cardImage(line.card, image);
      row += image.rows;
    }
  }
  for (const line of log) out += at(row++, blockPad) + line;

  out += at(row, 1);
  stdout.write(out);

  if (screen.prompt !== undefined) {
    // Readline redraws the prompt itself on edits, so the padding is part of it.
    rl.setPrompt(" ".repeat(blockPad - 1) + screen.prompt);
    rl.prompt(true);
  }
}

// Redraw to fit after the user resizes the window (debounced while dragging).
let resizeTimer: NodeJS.Timeout | undefined;
stdout.on("resize", () => {
  clearTimeout(resizeTimer);
  resizeTimer = setTimeout(paint, 50);
});

// ───────────────────────── Input ─────────────────────────

// Buffer lines ourselves: lines can arrive before we ask (piped input).
// Ctrl+D / Ctrl+C close readline, which reads as null (quit).
const pending: string[] = [];
let waiting: ((line: string | null) => void) | null = null;
let closed = false;

function setUpInput(): void {
  rl = createInterface({ input: stdin, output: stdout });
  rl.on("line", (line) => {
    if (waiting) {
      const resolve = waiting;
      waiting = null;
      resolve(line);
    } else {
      pending.push(line);
    }
  });
  rl.on("SIGINT", () => rl.close());
  rl.on("close", () => {
    closed = true;
    waiting?.(null);
    waiting = null;
  });
}

/** Shows the screen and waits for a line of input. */
function ask(screen: Screen): Promise<string | null> {
  current = screen;
  paint();
  if (pending.length > 0) return Promise.resolve(pending.shift()!);
  if (closed) return Promise.resolve(null);
  return new Promise((resolve) => {
    waiting = resolve;
  });
}

/** Shows a final screen with no prompt. */
function finish(screen: Screen): void {
  current = screen;
  paint();
  current = null;
  rl.close();
}

// ───────────────────────── Game ─────────────────────────

function progressBar(done: number, total: number): string {
  const barWidth = Math.max(10, Math.min(26, (stdout.columns ?? 80) - 24));
  const filled = Math.round((done / total) * barWidth);
  return green("█".repeat(filled)) + dim("░".repeat(barWidth - filled));
}

/** Shows cards one at a time. Returns how many cards were shown before the user chose to test. */
async function study(deck: Card[]): Promise<number | null> {
  for (let i = 0; i < deck.length; i++) {
    const last = i === deck.length - 1;
    const answer = await ask({
      head: [
        `${bold(cyan(`Card ${i + 1}`))} ${dim(`of ${deck.length}`)}  ${progressBar(i + 1, deck.length)}`,
        "",
        { card: deck[i] },
        "",
        bold(longName(deck[i])),
        "",
      ],
      prompt: last
        ? `${key("Enter")} start test   ${key("q")} quit ${cyan(">")} `
        : `${key("Enter")} next   ${key("t")} test   ${key("q")} quit ${cyan(">")} `,
    });
    if (answer === null) return null;

    const choice = answer.trim().toLowerCase();
    if (choice === "q") return null;
    if (choice === "t" || last) return i + 1;
  }
  return deck.length;
}

interface Mistake {
  position: number;
  expected: Card;
  guess: Card;
}

interface Outcome {
  right: number;
  mistakes: Mistake[];
  skipped: number;
}

/** Quizzes the user on the cards in order. Returns null if input closed. */
async function test(cards: Card[]): Promise<Outcome | null> {
  const head: Line[] = [
    bold(magenta("Test time!")) + ` Recall the ${bold(String(cards.length))} card(s) you saw, in order.`,
    dim("Type cards like ") + yellow("AS  10h  qd  7c") + dim(" or ") + yellow('"queen of hearts"'),
    key("q") + dim(" ends the test early"),
    "",
  ];
  const log: string[] = [];
  const mistakes: Mistake[] = [];
  let right = 0;
  let asked = 0;

  for (let i = 0; i < cards.length; i++) {
    const label = `${cyan(`#${i + 1}`)} ${cyan(">")} `;
    let guess: Card | null = null;
    while (guess === null) {
      const answer = await ask({ head, log, prompt: label });
      if (answer === null) return null;
      if (answer.trim().toLowerCase() === "q") return { right, mistakes, skipped: cards.length - asked };
      guess = parseCard(answer);
      if (guess === null) log.push(`${label}${answer.trim()}  ${yellow("didn't recognise that, try e.g. KH, 10s")}`);
    }

    asked++;
    if (sameCard(guess, cards[i])) {
      right++;
      log.push(`${label}${shortName(guess)}  ${green(bold("✓ correct"))}`);
    } else {
      mistakes.push({ position: i + 1, expected: cards[i], guess });
      log.push(`${label}${shortName(guess)}  ${red(bold("✗ wrong"))}, it was ${shortName(cards[i])}`);
    }
  }

  return { right, mistakes, skipped: 0 };
}

type NextStep = "retry" | "study" | "new" | "quit";

/** Shows the score and asks what to do next. */
async function results({ right, mistakes, skipped }: Outcome): Promise<NextStep> {
  const wrong = mistakes.length;
  const answered = right + wrong;
  const head: Line[] = [cyan("──────── ") + bold(cyan("Results")) + cyan(" ────────"), ""];

  head.push(
    `${green("Right")} ${bold(green(String(right)))}    ${red("Wrong")} ${bold(red(String(wrong)))}` +
      (skipped > 0 ? `    ${yellow("Skipped")} ${bold(yellow(String(skipped)))}` : ""),
  );
  if (answered > 0) {
    const pct = Math.round((right / answered) * 100);
    const tint = pct >= 80 ? green : pct >= 50 ? yellow : red;
    head.push(`${cyan("Score")} ${bold(tint(`${pct}%`))} ${dim("of answered")}`);
  }

  if (mistakes.length > 0) {
    head.push("", bold(red("Mistakes")) + dim("  (your answer → correct card)"));
    // Pack mistakes into rows so even a long list fits on screen.
    const maxWidth = Math.max(20, (stdout.columns ?? 80) - 8);
    let row = "";
    for (const m of mistakes) {
      const item = `${cyan(`#${m.position}`)} ${shortName(m.guess)} → ${shortName(m.expected)}`;
      if (row && width(row) + 4 + width(item) > maxWidth) {
        head.push(row);
        row = "";
      }
      row += (row ? "    " : "") + item;
    }
    head.push(row);
  }
  head.push("");

  const prompt =
    `${key("r")} retry test   ${key("s")} study again   ${key("n")} new deck   ${key("q")} quit ${cyan(">")} `;
  const steps: Record<string, NextStep> = { r: "retry", s: "study", n: "new", q: "quit" };

  let hint: Line[] = [];
  for (;;) {
    const answer = await ask({ head: [...head, ...hint], prompt });
    if (answer === null) return "quit";
    const step = steps[answer.trim().toLowerCase()];
    if (step) return step;
    hint = [yellow("Pick r, s, n or q"), ""];
  }
}

async function main(): Promise<void> {
  if (showImages) await measureCells();
  setUpInput();

  const start = await ask({
    head: [
      `${red("♥ ♦")} ${bold(cyan("Card memory trainer"))} ${bold("♠ ♣")}`,
      "",
      "A freshly shuffled deck of 52 cards will be shown one at a time.",
      dim("Stop whenever you like and you'll be tested on the cards you've seen so far."),
      "",
    ],
    prompt: `${key("Enter")} to begin ${cyan(">")} `,
  });
  const bye = () => finish({ head: [magenta("Bye!")] });
  if (start === null) return bye();

  let deck = shuffle(newDeck());
  let seen: number | null = null;
  let step: NextStep = "study";

  for (;;) {
    if (step === "new") deck = shuffle(newDeck());
    if (step !== "retry" || seen === null) {
      seen = await study(deck);
      if (seen === null) return bye();
    }

    const outcome = await test(deck.slice(0, seen));
    if (outcome === null) return bye();

    step = await results(outcome);
    if (step === "quit") return bye();
  }
}

main();
