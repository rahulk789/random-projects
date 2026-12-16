// Minimal ANSI styling. Disabled when output isn't a terminal or NO_COLOR is
// set; FORCE_COLOR turns it back on (e.g. when piping into `less -R`).
const enabled =
  !!process.env.FORCE_COLOR || (process.stdout.isTTY === true && !process.env.NO_COLOR);

function style(open: string): (text: string) => string {
  return (text) => (enabled ? `\x1b[${open}m${text}\x1b[0m` : text);
}

export const bold = style("1");
export const dim = style("2");
export const red = style("31");
export const green = style("32");
export const yellow = style("33");
export const cyan = style("36");
export const magenta = style("35");

// Playing-card look: white face with red or black ink.
export const redOnWhite = style("31;47");
export const blackOnWhite = style("30;47");

/** Highlights a key hint like "[Enter]" inside a prompt. */
export function key(name: string): string {
  return bold(yellow(`[${name}]`));
}
